//! Calls to the Proton Drive CLI.
//!
//! Syntax checked against the CLI (`proton-drive --help` and real runs):
//! - `fs list -j -t file DIR`: JSON array, name in `name.value`;
//! - `fs upload -f replace LOCAL... PARENT`: the remote name is the local
//!   file name, so uploads start from a file already named `{stem}.tar`;
//! - `fs download -f remove REMOTE... LOCAL_DIR`: writes `LOCAL_DIR/{name}`;
//! - `fs trash PATH` then `fs delete /trash/{name}`: `delete` alone refuses
//!   an item that is not in the trash.
//!
//! Without a conflict strategy, `upload` and `download` ask a question: the
//! `-f` options and a closed stdin keep them from ever waiting.
//!
//! `download` writes the file sequentially under its final name, so it can be
//! read while it grows (checked on a 450 MB backup).

use std::{
    path::{Path, PathBuf},
    process::Stdio,
};

use serde::Deserialize;
use tokio::{
    io::AsyncReadExt,
    process::{Child, Command},
    task::JoinHandle,
};

use crate::error::AppError;

pub struct Cli {
    bin: PathBuf,
    remote_dir: String,
}

#[derive(Deserialize)]
struct Node {
    name: NodeName,
}

/// `{"ok": true, "value": "..."}`, without `value` when the name could not be decrypted.
#[derive(Deserialize)]
struct NodeName {
    #[serde(default)]
    value: Option<String>,
}

impl Cli {
    pub fn new(bin: PathBuf, remote_dir: String) -> Self {
        let remote_dir = remote_dir.trim_end_matches('/').to_owned();
        Self { bin, remote_dir }
    }

    fn remote(&self, name: &str) -> String {
        format!("{}/{}", self.remote_dir, name)
    }

    async fn run(&self, args: &[&str]) -> Result<String, AppError> {
        tracing::debug!(?args, "proton-drive");
        let out = Command::new(&self.bin)
            .args(args)
            .stdin(Stdio::null())
            .output()
            .await?;
        if !out.status.success() {
            return Err(cli_error(&out.stdout, &out.stderr));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    async fn list_names(&self, dir: &str, kind: &str) -> Result<Vec<String>, AppError> {
        let out = self
            .run(&["filesystem", "list", "-j", "-t", kind, dir])
            .await?;
        let nodes: Vec<Node> = serde_json::from_str(&out)?;
        Ok(nodes.into_iter().filter_map(|n| n.name.value).collect())
    }

    /// Creates the remote folder if it does not exist yet.
    pub async fn ensure_dir(&self) -> Result<(), AppError> {
        let (parent, name) = self
            .remote_dir
            .rsplit_once('/')
            .filter(|(p, n)| !p.is_empty() && !n.is_empty())
            .ok_or_else(|| {
                AppError::Cli(format!("invalid PROTON_DRIVE_DIR: {}", self.remote_dir))
            })?;
        if !self
            .list_names(parent, "folder")
            .await?
            .iter()
            .any(|n| n == name)
        {
            tracing::info!(dir = %self.remote_dir, "creating the remote folder");
            self.run(&["filesystem", "create-folder", parent, name])
                .await?;
        }
        Ok(())
    }

    /// Names of the files in the remote folder.
    pub async fn list(&self) -> Result<Vec<String>, AppError> {
        self.list_names(&self.remote_dir, "file").await
    }

    /// Uploads `local`; the remote file takes the local file name.
    pub async fn upload(&self, local: &Path) -> Result<(), AppError> {
        let local = local.to_string_lossy();
        self.run(&[
            "filesystem",
            "upload",
            "-f",
            "replace",
            "-t",
            &local,
            &self.remote_dir,
        ])
        .await
        .map(drop)
    }

    /// Starts downloading `name` into the local folder `dir` (→ `dir/name`)
    /// and returns at once; the CLI is killed if the [`Download`] is dropped.
    pub fn spawn_download(&self, name: &str, dir: &Path) -> Result<Download, AppError> {
        let dir = dir.to_string_lossy();
        let args = [
            "filesystem",
            "download",
            "-f",
            "remove",
            &self.remote(name),
            &dir,
        ];
        tracing::debug!(?args, "proton-drive");
        let mut child = Command::new(&self.bin)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        // Drain both pipes so that the CLI never blocks on a full one.
        let (mut out, mut err) = (child.stdout.take(), child.stderr.take());
        let output = tokio::spawn(async move {
            let (mut o, mut e) = (Vec::new(), Vec::new());
            if let (Some(out), Some(err)) = (out.as_mut(), err.as_mut()) {
                let _ = tokio::join!(out.read_to_end(&mut o), err.read_to_end(&mut e));
            }
            (o, e)
        });
        Ok(Download { child, output })
    }

    /// Downloads `name` into the local folder `dir` (→ `dir/name`).
    pub async fn download(&self, name: &str, dir: &Path) -> Result<(), AppError> {
        let dir = dir.to_string_lossy();
        self.run(&[
            "filesystem",
            "download",
            "-f",
            "remove",
            &self.remote(name),
            &dir,
        ])
        .await
        .map(drop)
    }

    /// Moves to the trash, then deletes permanently.
    pub async fn delete(&self, name: &str) -> Result<(), AppError> {
        self.run(&["filesystem", "trash", &self.remote(name)])
            .await?;
        // The file has already left the folder: a failure here only leaves
        // it in the trash, so it is not reported to Home Assistant.
        if let Err(e) = self
            .run(&["filesystem", "delete", &format!("/trash/{name}")])
            .await
        {
            tracing::warn!(%name, error = %e, "permanent delete failed, file left in the trash");
        }
        Ok(())
    }
}

/// A running `filesystem download`; the CLI is killed when this is dropped.
pub struct Download {
    child: Child,
    output: JoinHandle<(Vec<u8>, Vec<u8>)>,
}

impl Download {
    /// `None` while the CLI runs, then its outcome.
    pub async fn poll_exit(&mut self) -> Result<Option<Result<(), AppError>>, AppError> {
        match self.child.try_wait()? {
            None => Ok(None),
            Some(status) if status.success() => Ok(Some(Ok(()))),
            Some(_) => {
                let (out, err) = (&mut self.output).await.unwrap_or_default();
                Ok(Some(Err(cli_error(&out, &err))))
            }
        }
    }
}

fn cli_error(stdout: &[u8], stderr: &[u8]) -> AppError {
    // Some errors are printed on stdout ("Node not found").
    let mut msg = String::from_utf8_lossy(stderr).trim().to_owned();
    if msg.is_empty() {
        msg = String::from_utf8_lossy(stdout).trim().to_owned();
    }
    if msg.contains("Node not found") {
        AppError::NotFound
    } else {
        AppError::Cli(msg)
    }
}
