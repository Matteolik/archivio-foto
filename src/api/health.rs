//! Page, icon, manifest and health check.

use super::Shared;
use crate::archive::storage;
use axum::extract::State;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};

pub static ICON: &[u8] = include_bytes!("../../static/icona.png");
pub static MANIFEST: &[u8] = include_bytes!("../../static/manifest.json");
pub static INDEX: &str = include_str!("../../static/index.html");

pub async fn index(State(app): State<Shared>) -> Response {
    (
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        app.index_html.clone(),
    )
        .into_response()
}

pub async fn icon() -> Response {
    ([(header::CONTENT_TYPE, "image/png")], ICON).into_response()
}

pub async fn manifest() -> Response {
    (
        [(header::CONTENT_TYPE, "application/manifest+json")],
        MANIFEST,
    )
        .into_response()
}

/// `200 ok` if photos can be archived: photo folder writable, database writable, and enough free
/// space on the SSD to accept uploads (`MIN_LIBERO_GB`).
pub async fn health(State(app): State<Shared>) -> Response {
    let problem = tokio::task::spawn_blocking(move || {
        let photos = &app.cfg.photos_dir;
        if !photos.is_dir() || nix::unistd::access(photos, nix::unistd::AccessFlags::W_OK).is_err()
        {
            Some("cartella foto non scrivibile")
        } else if !app.db.writable() {
            Some("database non scrivibile")
        } else if storage::free_bytes(&app.cfg.upload_dir) < app.cfg.min_free_bytes() {
            Some("spazio quasi finito sul disco delle app")
        } else {
            None
        }
    })
    .await
    .unwrap_or(Some("controllo non riuscito"));
    let (status, body) = match problem {
        None => (StatusCode::OK, "ok"),
        Some(p) => (StatusCode::SERVICE_UNAVAILABLE, p),
    };
    (
        status,
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        body,
    )
        .into_response()
}
