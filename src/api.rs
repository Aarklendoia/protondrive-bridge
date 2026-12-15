//! Routes HTTP.
//!
//! Chaque sauvegarde est stockée sur Proton Drive sous deux fichiers :
//! `{id}.tar` (l'archive HA) et `{id}.json` (métadonnées `AgentBackup` de HA).
//!
//! GET    /health              → 200 si le service répond
//! GET    /backups             → liste des métadonnées
//! GET    /backups/{id}/meta   → métadonnées d'une sauvegarde
//! GET    /backups/{id}        → archive (flux)
//! PUT    /backups/{id}        → envoi de l'archive (flux) ; métadonnées dans
//!                               l'en-tête `X-Backup-Metadata` (JSON en base64)
//! DELETE /backups/{id}        → suppression de l'archive et des métadonnées

use std::sync::Arc;

use axum::{
    body::Body,
    extract::{Path, Request, State},
    http::{header, HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use base64::Engine;
use futures::TryStreamExt;
use serde_json::Value;
use tokio::io::AsyncWriteExt;
use tokio_util::io::{ReaderStream, StreamReader};

use crate::{error::AppError, AppState};

type St = State<Arc<AppState>>;

pub fn router(state: Arc<AppState>) -> Router {
    let protected = Router::new()
        .route("/backups", get(list))
        .route("/backups/{id}", get(download).put(upload).delete(remove))
        .route("/backups/{id}/meta", get(meta))
        .layer(middleware::from_fn_with_state(state.clone(), auth));

    Router::new()
        .route("/health", get(|| async { "ok" }))
        .merge(protected)
        .with_state(state)
}

async fn auth(State(state): St, req: Request, next: Next) -> Response {
    let ok = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .is_some_and(|t| constant_time_eq(t.as_bytes(), state.token.as_bytes()));
    if ok {
        next.run(req).await
    } else {
        StatusCode::UNAUTHORIZED.into_response()
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Les identifiants HA sont courts et hexadécimaux ; on refuse tout le reste
/// pour ne jamais construire un chemin distant arbitraire.
fn check_id(id: &str) -> Result<(), AppError> {
    let ok = !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if ok {
        Ok(())
    } else {
        Err(AppError::BadRequest("identifiant invalide".into()))
    }
}

async fn exists(state: &AppState, name: &str) -> Result<bool, AppError> {
    Ok(state.cli.list().await?.iter().any(|n| n == name))
}

async fn read_meta(state: &AppState, id: &str) -> Result<Value, AppError> {
    let name = format!("{id}.json");
    let dir = tempfile::tempdir()?;
    state.cli.download(&name, dir.path()).await?;
    let raw = tokio::fs::read(dir.path().join(&name)).await?;
    Ok(serde_json::from_slice(&raw)?)
}

async fn list(State(state): St) -> Result<Json<Vec<Value>>, AppError> {
    // TODO : mettre la liste en cache, un téléchargement par sauvegarde coûte cher.
    let mut out = Vec::new();
    for name in state.cli.list().await? {
        if let Some(id) = name.strip_suffix(".json") {
            if check_id(id).is_ok() {
                match read_meta(&state, id).await {
                    Ok(v) => out.push(v),
                    Err(e) => tracing::warn!(%id, error = %e, "métadonnées illisibles"),
                }
            }
        }
    }
    Ok(Json(out))
}

async fn meta(State(state): St, Path(id): Path<String>) -> Result<Json<Value>, AppError> {
    check_id(&id)?;
    if !exists(&state, &format!("{id}.json")).await? {
        return Err(AppError::NotFound);
    }
    Ok(Json(read_meta(&state, &id).await?))
}

async fn download(State(state): St, Path(id): Path<String>) -> Result<Response, AppError> {
    check_id(&id)?;
    let name = format!("{id}.tar");
    if !exists(&state, &name).await? {
        return Err(AppError::NotFound);
    }
    let dir = tempfile::tempdir()?;
    state.cli.download(&name, dir.path()).await?;
    // Le fichier reste lisible après suppression du dossier (Linux).
    let file = tokio::fs::File::open(dir.path().join(&name)).await?;
    drop(dir);
    Ok((
        [(header::CONTENT_TYPE, "application/x-tar")],
        Body::from_stream(ReaderStream::new(file)),
    )
        .into_response())
}

async fn upload(
    State(state): St,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<StatusCode, AppError> {
    check_id(&id)?;
    let meta_b64 = headers
        .get("x-backup-metadata")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| AppError::BadRequest("en-tête X-Backup-Metadata manquant".into()))?;
    let meta_raw = base64::engine::general_purpose::STANDARD
        .decode(meta_b64)
        .map_err(|_| AppError::BadRequest("métadonnées : base64 invalide".into()))?;
    let _: Value = serde_json::from_slice(&meta_raw)?;

    // La CLI nomme le fichier distant d'après le fichier local : on écrit
    // donc `{id}.tar` et `{id}.json` dans un dossier temporaire.
    let dir = tempfile::tempdir()?;

    // Archive : flux → fichier temporaire → CLI
    let tar = dir.path().join(format!("{id}.tar"));
    {
        let mut reader = StreamReader::new(body.into_data_stream().map_err(std::io::Error::other));
        let mut file = tokio::fs::File::create(&tar).await?;
        tokio::io::copy(&mut reader, &mut file).await?;
        file.flush().await?;
    }
    state.cli.upload(&tar).await?;
    tokio::fs::remove_file(&tar).await?;

    // Métadonnées en dernier : une sauvegarde n'apparaît dans la liste
    // qu'une fois l'archive complète envoyée.
    let json = dir.path().join(format!("{id}.json"));
    tokio::fs::write(&json, &meta_raw).await?;
    state.cli.upload(&json).await?;

    Ok(StatusCode::CREATED)
}

async fn remove(State(state): St, Path(id): Path<String>) -> Result<StatusCode, AppError> {
    check_id(&id)?;
    let names = state.cli.list().await?;
    let mut found = false;
    // Métadonnées d'abord, pour qu'une suppression interrompue ne laisse pas
    // une entrée listée sans archive.
    for name in [format!("{id}.json"), format!("{id}.tar")] {
        if names.contains(&name) {
            state.cli.delete(&name).await?;
            found = true;
        }
    }
    if found {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(AppError::NotFound)
    }
}
