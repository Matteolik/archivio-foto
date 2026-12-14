//! HTTP API. Paths, JSON field names, status codes and headers are identical to 1.5.0, so pages
//! already open on iPhones keep working.

mod health;
mod sessions;
mod upload;

use crate::app::App;
use axum::extract::DefaultBodyLimit;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use serde_json::{json, Map, Value};
use std::sync::Arc;

pub type Shared = Arc<App>;

pub fn index_template() -> &'static str {
    health::INDEX
}

pub fn is_session_id(s: &str) -> bool {
    s.len() == 12
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn parse_file_index(s: &str) -> Option<u32> {
    (!s.is_empty() && s.len() <= 4 && s.bytes().all(|b| b.is_ascii_digit()))
        .then(|| s.parse().ok())
        .flatten()
}

/// `{"ok": true, ...}`
pub fn ok(fields: Value) -> Response {
    let mut map = Map::new();
    map.insert("ok".into(), Value::Bool(true));
    if let Value::Object(f) = fields {
        map.extend(f);
    }
    (StatusCode::OK, axum::Json(Value::Object(map))).into_response()
}

/// `{"ok": false, "errore": "...", ...}`
pub fn error(status: StatusCode, message: &str) -> Response {
    error_with(status, message, json!({}))
}

pub fn error_with(status: StatusCode, message: &str, extra: Value) -> Response {
    let mut map = Map::new();
    map.insert("ok".into(), Value::Bool(false));
    map.insert("errore".into(), Value::String(message.to_string()));
    if let Value::Object(f) = extra {
        map.extend(f);
    }
    (status, axum::Json(Value::Object(map))).into_response()
}

pub async fn not_found() -> Response {
    error(StatusCode::NOT_FOUND, "Pagina non trovata")
}

/// First value of a query parameter (like Python's `parse_qs(...)[name][0]`).
pub fn query_param(raw: Option<&str>, name: &str) -> Option<String> {
    form_urlencoded::parse(raw.unwrap_or("").as_bytes())
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.into_owned())
}

async fn no_store(response: Response) -> Response {
    let mut response = response;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

pub fn router(app: Shared) -> Router {
    Router::new()
        .route("/", get(health::index))
        .route("/index.html", get(health::index))
        .route("/icona.png", get(health::icon))
        .route("/apple-touch-icon.png", get(health::icon))
        .route("/apple-touch-icon-precomposed.png", get(health::icon))
        .route("/manifest.json", get(health::manifest))
        .route("/salute", get(health::health))
        .route("/api/controlla", get(sessions::check))
        .route("/api/stato/{id}", get(sessions::status))
        .route("/api/ultimi", get(sessions::recent))
        .route(
            "/api/sessione",
            axum::routing::post(sessions::create).layer(DefaultBodyLimit::max(100_000)),
        )
        .route("/api/archivia/{id}", axum::routing::post(sessions::archive))
        .route(
            "/api/foto/{id}/{n}",
            get(upload::position)
                .put(upload::chunk)
                .layer(DefaultBodyLimit::disable()),
        )
        .fallback(not_found)
        .method_not_allowed_fallback(not_found)
        .layer(axum::middleware::map_response(no_store))
        .with_state(app)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_and_indexes() {
        assert!(is_session_id("0123456789ab"));
        assert!(!is_session_id("0123456789AB"));
        assert!(!is_session_id("../../etc/pa"));
        assert_eq!(parse_file_index("0007"), Some(7));
        assert_eq!(parse_file_index("12345"), None);
        assert_eq!(parse_file_index("-1"), None);
        assert_eq!(
            query_param(Some("nome=Caf%C3%A9+2026&nome=x"), "nome").as_deref(),
            Some("Café 2026")
        );
    }
}
