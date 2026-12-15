//! protondrive-bridge : expose en local quelques routes HTTP au-dessus de la CLI
//! Proton Drive, pour que l'intégration Home Assistant n'ait pas à embarquer
//! le binaire (lié à la glibc, incompatible avec l'image Alpine de HA).

mod api;
mod cli;
mod error;

use std::{net::SocketAddr, path::PathBuf, sync::Arc};

use anyhow::Context;
use tracing_subscriber::EnvFilter;

pub struct AppState {
    pub cli: cli::Cli,
    pub token: String,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    let token = std::env::var("BRIDGE_TOKEN").context("BRIDGE_TOKEN manquant")?;
    anyhow::ensure!(
        token.len() >= 32,
        "BRIDGE_TOKEN doit faire au moins 32 caractères"
    );

    let bin = PathBuf::from(env_or("PROTON_DRIVE_BIN", "/usr/local/bin/proton-drive"));
    let remote_dir = env_or("PROTON_DRIVE_DIR", "/my-files/HomeAssistant");
    let listen: SocketAddr = env_or("BRIDGE_LISTEN", "0.0.0.0:8787")
        .parse()
        .context("BRIDGE_LISTEN invalide")?;

    let state = Arc::new(AppState {
        cli: cli::Cli::new(bin, remote_dir),
        token,
    });

    // Non bloquant : sans session Proton (premier lancement), le service
    // démarre quand même et /health permet de le constater.
    if let Err(e) = state.cli.ensure_dir().await {
        tracing::warn!(error = %e, "dossier distant non vérifié");
    }

    let listener = tokio::net::TcpListener::bind(listen).await?;
    tracing::info!(%listen, "protondrive-bridge démarré");
    axum::serve(listener, api::router(state)).await?;
    Ok(())
}

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_owned())
}
