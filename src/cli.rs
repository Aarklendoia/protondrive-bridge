//! Appels à la CLI Proton Drive.
//!
//! TODO : la syntaxe exacte des sous-commandes n'a pas été vérifiée.
//! Tout est regroupé ici pour n'avoir qu'un seul endroit à ajuster
//! d'après `proton-drive --help` (et d'après le script du timer systemd actuel).

use std::path::{Path, PathBuf};

use tokio::process::Command;

use crate::error::AppError;

pub struct Cli {
    bin: PathBuf,
    remote_dir: String,
}

impl Cli {
    pub fn new(bin: PathBuf, remote_dir: String) -> Self {
        Self { bin, remote_dir }
    }

    fn remote(&self, name: &str) -> String {
        format!("{}/{}", self.remote_dir.trim_end_matches('/'), name)
    }

    async fn run(&self, args: &[&str]) -> Result<String, AppError> {
        tracing::debug!(?args, "proton-drive");
        let out = Command::new(&self.bin).args(args).output().await?;
        if !out.status.success() {
            return Err(AppError::Cli(String::from_utf8_lossy(&out.stderr).trim().to_owned()));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// Noms des fichiers présents dans le dossier distant.
    pub async fn list(&self) -> Result<Vec<String>, AppError> {
        // TODO vérifier : sous-commande et format de sortie (une entrée par ligne ?)
        let out = self.run(&["ls", &self.remote_dir]).await?;
        Ok(out.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_owned).collect())
    }

    pub async fn upload(&self, local: &Path, name: &str) -> Result<(), AppError> {
        // TODO vérifier : sous-commande et ordre des arguments
        let local = local.to_string_lossy();
        self.run(&["upload", &local, &self.remote(name)]).await.map(drop)
    }

    pub async fn download(&self, name: &str, local: &Path) -> Result<(), AppError> {
        // TODO vérifier : sous-commande et ordre des arguments
        let local = local.to_string_lossy();
        self.run(&["download", &self.remote(name), &local]).await.map(drop)
    }

    pub async fn delete(&self, name: &str) -> Result<(), AppError> {
        // TODO vérifier : suppression définitive ou mise à la corbeille ?
        self.run(&["rm", &self.remote(name)]).await.map(drop)
    }
}
