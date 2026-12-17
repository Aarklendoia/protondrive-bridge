//! HTTP routes.
//!
//! Each backup is stored on Proton Drive as two files: `{stem}.tar` (the Home
//! Assistant archive) and `{stem}.json` (Home Assistant's `AgentBackup`
//! metadata); see [`crate::naming`] for the stem.
//!
//! GET    /health              → 200 when the service answers
//! GET    /auth                → 204 when the token is valid; never calls the
//!                               CLI, so it answers while Proton is down
//! GET    /backups             → list of metadata
//! GET    /backups/{id}/meta   → metadata of one backup
//! GET    /backups/{id}        → archive (stream)
//! PUT    /backups/{id}        → archive upload (stream); metadata in the
//!                               `X-Backup-Metadata` header (base64 JSON)
//! DELETE /backups/{id}        → deletes the archive and its metadata

use std::{sync::Arc, time::Duration};

use axum::body::Bytes;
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
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::mpsc,
};
use tokio_util::io::StreamReader;

use crate::{cli::Download, error::AppError, naming, AppState};

type St = State<Arc<AppState>>;

pub fn router(state: Arc<AppState>) -> Router {
    let protected = Router::new()
        .route("/auth", get(|| async { StatusCode::NO_CONTENT }))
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

/// Home Assistant backup ids are short and hexadecimal; anything else is
/// refused, so that no arbitrary remote path is ever built.
fn check_id(id: &str) -> Result<(), AppError> {
    let ok = !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if ok {
        Ok(())
    } else {
        Err(AppError::BadRequest("invalid id".into()))
    }
}

/// Remote name of the `ext` file of backup `id`.
async fn find(state: &AppState, id: &str, ext: &str) -> Result<String, AppError> {
    let names = state.cli.list().await?;
    let name = naming::find(&names, id, ext).next().cloned();
    name.ok_or(AppError::NotFound)
}

async fn read_meta(state: &AppState, id: &str, name: &str) -> Result<Value, AppError> {
    let dir = tempfile::tempdir()?;
    state.cli.download(name, dir.path()).await?;
    let raw = tokio::fs::read(dir.path().join(name)).await?;
    let meta: Value = serde_json::from_slice(&raw)?;
    remember(state, id, meta.clone());
    Ok(meta)
}

fn cached(state: &AppState, id: &str) -> Option<Value> {
    state.meta.lock().unwrap().get(id).cloned()
}

fn remember(state: &AppState, id: &str, meta: Value) {
    state.meta.lock().unwrap().insert(id.to_owned(), meta);
}

fn forget(state: &AppState, id: &str) {
    state.meta.lock().unwrap().remove(id);
}

/// The remote folder is listed on every call, so that backups added or
/// removed elsewhere show up; only the metadata not seen yet is downloaded.
async fn list(State(state): St) -> Result<Json<Vec<Value>>, AppError> {
    let names = state.cli.list().await?;
    let mut files: Vec<(&str, &String)> = Vec::new();
    for name in &names {
        let Some(id) = name.strip_suffix(".json").map(naming::id_of) else {
            continue;
        };
        // An id under two names (old and new naming) is listed once.
        if check_id(id).is_ok() && !files.iter().any(|(i, _)| *i == id) {
            files.push((id, name));
        }
    }
    state
        .meta
        .lock()
        .unwrap()
        .retain(|id, _| files.iter().any(|(i, _)| i == id));

    let mut out = Vec::new();
    for (id, name) in files {
        let meta = match cached(&state, id) {
            Some(meta) => meta,
            None => match read_meta(&state, id, name).await {
                Ok(meta) => meta,
                Err(e) => {
                    tracing::warn!(%id, error = %e, "unreadable metadata");
                    continue;
                }
            },
        };
        out.push(meta);
    }
    Ok(Json(out))
}

async fn meta(State(state): St, Path(id): Path<String>) -> Result<Json<Value>, AppError> {
    check_id(&id)?;
    if let Some(meta) = cached(&state, &id) {
        return Ok(Json(meta));
    }
    let name = find(&state, &id, "json").await?;
    Ok(Json(read_meta(&state, &id, &name).await?))
}

async fn download(State(state): St, Path(id): Path<String>) -> Result<Response, AppError> {
    check_id(&id)?;
    let name = find(&state, &id, "tar").await?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(&name);
    let mut dl = state.cli.spawn_download(&name, dir.path())?;

    // Answer as soon as the CLI creates the file, not once the whole archive
    // is downloaded: a reverse proxy in front of Home Assistant would time out
    // (a 450 MB backup takes about 30 s). A missing backup fails before that.
    let mut done = false;
    let file = loop {
        if !done {
            if let Some(result) = dl.poll_exit().await? {
                result?;
                done = true;
            }
        }
        match tokio::fs::File::open(&path).await {
            Ok(file) => break file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !done => {
                tokio::time::sleep(POLL).await;
            }
            Err(e) => return Err(e.into()),
        }
    };

    let (tx, rx) = mpsc::channel(8);
    tokio::spawn(follow(dl, done, dir, file, tx));
    let body = futures::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });
    Ok((
        [(header::CONTENT_TYPE, "application/x-tar")],
        Body::from_stream(body),
    )
        .into_response())
}

const POLL: Duration = Duration::from_millis(200);
const CHUNK: usize = 256 * 1024;

/// Sends `file` while the CLI writes it, until the CLI has exited and the
/// whole file is read. A CLI failure aborts the response, so that Home
/// Assistant never takes a truncated archive for a complete one.
async fn follow(
    mut dl: Download,
    mut done: bool,
    _dir: TempDir,
    mut file: tokio::fs::File,
    tx: mpsc::Sender<std::io::Result<Bytes>>,
) {
    let mut buf = vec![0; CHUNK];
    loop {
        let n = match file.read(&mut buf).await {
            Ok(n) => n,
            Err(e) => {
                let _ = tx.send(Err(e)).await;
                return;
            }
        };
        if n > 0 {
            if tx
                .send(Ok(Bytes::copy_from_slice(&buf[..n])))
                .await
                .is_err()
            {
                // Client gone: dropping `dl` kills the CLI.
                return;
            }
            continue;
        }
        if done {
            return;
        }
        match dl.poll_exit().await {
            Ok(None) => tokio::time::sleep(POLL).await,
            // Exited: read what is left, then stop at the next end of file.
            Ok(Some(Ok(()))) => done = true,
            Ok(Some(Err(e))) | Err(e) => {
                tracing::warn!(error = %e, "download failed");
                let _ = tx.send(Err(std::io::Error::other(e.to_string()))).await;
                return;
            }
        }
    }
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
        .ok_or_else(|| AppError::BadRequest("missing X-Backup-Metadata header".into()))?;
    let meta_raw = base64::engine::general_purpose::STANDARD
        .decode(meta_b64)
        .map_err(|_| AppError::BadRequest("metadata: invalid base64".into()))?;
    let meta: Value = serde_json::from_slice(&meta_raw)?;

    // The CLI names the remote file after the local one, so `{stem}.tar` and
    // `{stem}.json` are written to a temporary folder.
    let stem = naming::stem(&id, &meta);
    let dir = tempfile::tempdir()?;

    // Archive: stream → temporary file → CLI
    let tar = dir.path().join(format!("{stem}.tar"));
    {
        let mut reader = StreamReader::new(body.into_data_stream().map_err(std::io::Error::other));
        let mut file = tokio::fs::File::create(&tar).await?;
        tokio::io::copy(&mut reader, &mut file).await?;
        file.flush().await?;
    }
    state.cli.upload(&tar).await?;
    tokio::fs::remove_file(&tar).await?;

    // Metadata last: a backup is only listed once its whole archive is
    // uploaded.
    let json = dir.path().join(format!("{stem}.json"));
    tokio::fs::write(&json, &meta_raw).await?;
    state.cli.upload(&json).await?;
    remember(&state, &id, meta);

    Ok(StatusCode::CREATED)
}

async fn remove(State(state): St, Path(id): Path<String>) -> Result<StatusCode, AppError> {
    check_id(&id)?;
    forget(&state, &id);
    let names = state.cli.list().await?;
    let mut found = false;
    // Metadata first, so that an interrupted delete never leaves a listed
    // backup without its archive.
    for ext in ["json", "tar"] {
        for name in naming::find(&names, &id, ext) {
            state.cli.delete(name).await?;
            found = true;
        }
    }
    // Again: a `list` or `meta` call running during the delete may have
    // cached the metadata back.
    forget(&state, &id);
    if found {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(AppError::NotFound)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use axum::http::Request;
    use tower::ServiceExt;

    use super::*;

    const TOKEN: &str = "0123456789abcdef0123456789abcdef";

    fn app() -> Router {
        router(Arc::new(AppState {
            // A CLI that does not exist: `/auth` must answer without it.
            cli: crate::cli::Cli::new(PathBuf::from("/nonexistent/proton-drive"), "/x".into()),
            token: TOKEN.into(),
            meta: Default::default(),
        }))
    }

    async fn get_status(path: &str, token: Option<&str>) -> StatusCode {
        let mut req = Request::get(path);
        if let Some(t) = token {
            req = req.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        let resp = app()
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap();
        resp.status()
    }

    #[tokio::test]
    async fn auth_accepts_the_token_without_the_cli() {
        assert_eq!(
            get_status("/auth", Some(TOKEN)).await,
            StatusCode::NO_CONTENT
        );
    }

    #[tokio::test]
    async fn auth_rejects_a_wrong_or_missing_token() {
        assert_eq!(
            get_status("/auth", Some("wrong")).await,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(get_status("/auth", None).await, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn health_needs_no_token() {
        assert_eq!(get_status("/health", None).await, StatusCode::OK);
    }
}
