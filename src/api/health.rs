//! Page, icon, manifest and health check.

use super::Shared;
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

/// `200 ok` if the photo folder exists and is writable.
pub async fn health(State(app): State<Shared>) -> Response {
    let dir = app.cfg.photos_dir.clone();
    let ok = tokio::task::spawn_blocking(move || {
        dir.is_dir() && nix::unistd::access(&dir, nix::unistd::AccessFlags::W_OK).is_ok()
    })
    .await
    .unwrap_or(false);
    let (status, body) = if ok {
        (StatusCode::OK, "ok")
    } else {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "cartella foto non scrivibile",
        )
    };
    (status, [(header::CONTENT_TYPE, "text/plain")], body).into_response()
}
