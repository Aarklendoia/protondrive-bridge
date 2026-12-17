//! protondrive-bridge: a few local HTTP routes on top of the Proton Drive CLI,
//! so that the Home Assistant integration does not have to ship the binary
//! (linked to glibc, so it cannot run in Home Assistant's Alpine image).

mod api;
mod cli;
mod error;
mod naming;

use std::{collections::HashMap, net::SocketAddr, path::PathBuf, sync::Arc, sync::Mutex};

use anyhow::Context;
use tracing_subscriber::EnvFilter;

pub struct AppState {
    pub cli: cli::Cli,
    pub token: String,
    /// Metadata of the backups, by id: their content never changes once
    /// uploaded, so each `{id}.json` is downloaded once. Known limit: a
    /// `{id}.json` replaced by another client keeps its old cached value
    /// until a restart (Home Assistant never uploads an id twice).
    pub meta: Mutex<HashMap<String, serde_json::Value>>,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    let token = std::env::var("BRIDGE_TOKEN").context("BRIDGE_TOKEN is not set")?;
    anyhow::ensure!(
        token.len() >= 32,
        "BRIDGE_TOKEN must be at least 32 characters long"
    );

    let bin = PathBuf::from(env_or("PROTON_DRIVE_BIN", "/usr/local/bin/proton-drive"));
    let remote_dir = env_or("PROTON_DRIVE_DIR", "/my-files/HomeAssistant");
    let listen: SocketAddr = env_or("BRIDGE_LISTEN", "0.0.0.0:8787")
        .parse()
        .context("invalid BRIDGE_LISTEN")?;

    let state = Arc::new(AppState {
        cli: cli::Cli::new(bin, remote_dir),
        token,
        meta: Mutex::default(),
    });

    // Not fatal: without a Proton session (first start) the service still
    // starts, and its routes report the CLI error.
    if let Err(e) = state.cli.ensure_dir().await {
        tracing::warn!(error = %e, "could not check the remote folder");
    }

    let listener = tokio::net::TcpListener::bind(listen).await?;
    tracing::info!(%listen, "protondrive-bridge started");
    axum::serve(listener, api::router(state)).await?;
    Ok(())
}

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_owned())
}
