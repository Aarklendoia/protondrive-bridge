//! Appels à la CLI Proton Drive.
//!
//! Syntaxe vérifiée sur la CLI (`proton-drive --help` et essais réels) :
//! - `fs list -j -t file DIR` : tableau JSON, nom dans `name.value` ;
//! - `fs upload -f replace LOCAL... PARENT` : le nom distant est celui du
//!   fichier local, on envoie donc depuis un fichier déjà nommé `{id}.tar` ;
//! - `fs download -f remove REMOTE... DOSSIER_LOCAL` : écrit `DOSSIER/{nom}` ;
//! - `fs trash PATH` puis `fs delete /trash/{nom}` : `delete` seul refuse
//!   un élément qui n'est pas dans la corbeille.
//!
//! Sans stratégie de conflit, `upload` et `download` posent une question :
//! les options `-f` et un stdin fermé évitent tout blocage.

use std::{
    path::{Path, PathBuf},
    process::Stdio,
};

use serde::Deserialize;
use tokio::process::Command;

use crate::error::AppError;

pub struct Cli {
    bin: PathBuf,
    remote_dir: String,
}

#[derive(Deserialize)]
struct Node {
    name: NodeName,
}

/// `{"ok": true, "value": "..."}`, sans `value` si le nom n'a pas pu être déchiffré.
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
            // Certaines erreurs arrivent sur stdout (« Node not found »).
            let mut msg = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            if msg.is_empty() {
                msg = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            }
            return Err(AppError::Cli(msg));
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

    /// Crée le dossier distant s'il n'existe pas encore.
    pub async fn ensure_dir(&self) -> Result<(), AppError> {
        let (parent, name) = self
            .remote_dir
            .rsplit_once('/')
            .filter(|(p, n)| !p.is_empty() && !n.is_empty())
            .ok_or_else(|| {
                AppError::Cli(format!("PROTON_DRIVE_DIR invalide : {}", self.remote_dir))
            })?;
        if !self
            .list_names(parent, "folder")
            .await?
            .iter()
            .any(|n| n == name)
        {
            tracing::info!(dir = %self.remote_dir, "création du dossier distant");
            self.run(&["filesystem", "create-folder", parent, name])
                .await?;
        }
        Ok(())
    }

    /// Noms des fichiers présents dans le dossier distant.
    pub async fn list(&self) -> Result<Vec<String>, AppError> {
        self.list_names(&self.remote_dir, "file").await
    }

    /// Envoie `local` ; le fichier distant prend le nom du fichier local.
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

    /// Télécharge `name` dans le dossier local `dir` (→ `dir/name`).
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

    /// Met à la corbeille puis supprime définitivement.
    pub async fn delete(&self, name: &str) -> Result<(), AppError> {
        self.run(&["filesystem", "trash", &self.remote(name)])
            .await?;
        // Le fichier a déjà quitté le dossier : un échec ici le laisse
        // seulement dans la corbeille, on ne le remonte pas à HA.
        if let Err(e) = self
            .run(&["filesystem", "delete", &format!("/trash/{name}")])
            .await
        {
            tracing::warn!(%name, error = %e, "suppression définitive impossible, fichier laissé dans la corbeille");
        }
        Ok(())
    }
}
