//! HTTP API. Paths, JSON field names, status codes and headers are identical to 1.5.0, so pages
//! already open on iPhones keep working.

mod health;
mod sessions;
mod upload;

use crate::app::App;
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::Next;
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

/// Host name without port, lower case (`[::1]:8080` → `::1`).
fn host_name(authority: &str) -> String {
    let a = authority.trim().to_ascii_lowercase();
    if let Some(rest) = a.strip_prefix('[') {
        return rest.split(']').next().unwrap_or("").to_string();
    }
    a.split(':').next().unwrap_or("").to_string()
}

/// Names that only mean something at home or in the tailnet. Any IP address is fine; a public name is
/// not, or a web site could point its own name at the NAS (DNS rebinding) and drive the app.
fn host_allowed(host: &str, extra: &[String]) -> bool {
    host.parse::<std::net::IpAddr>().is_ok()
        || (!host.is_empty() && !host.contains('.'))
        || [".internal", ".local", ".lan", ".home.arpa", ".ts.net"]
            .iter()
            .any(|s| host.ends_with(s))
        || extra.iter().any(|e| e == host)
}

/// The API answers only the app's own page: known host, and `Origin` (sent by browsers) equal to it.
fn request_allowed(headers: &HeaderMap, extra: &[String]) -> bool {
    let text = |h: header::HeaderName| headers.get(h).map(|v| v.to_str().unwrap_or("?"));
    let host = host_name(text(header::HOST).unwrap_or(""));
    if !host_allowed(&host, extra) {
        return false;
    }
    match text(header::ORIGIN) {
        None => true,
        Some(o) => o
            .split_once("://")
            .is_some_and(|(_, authority)| host_name(authority) == host),
    }
}

async fn same_site_only(State(app): State<Shared>, req: Request, next: Next) -> Response {
    if req.uri().path().starts_with("/api/")
        && !request_allowed(req.headers(), &app.cfg.allowed_hosts)
    {
        tracing::warn!(host = ?req.headers().get(header::HOST), origin = ?req.headers().get(header::ORIGIN), "request from another site refused");
        return error(
            StatusCode::FORBIDDEN,
            "Indirizzo non autorizzato: aggiungilo a INDIRIZZI_CONSENTITI nel compose.",
        );
    }
    next.run(req).await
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
        .layer(axum::middleware::from_fn_with_state(
            Arc::clone(&app),
            same_site_only,
        ))
        .layer(axum::middleware::map_response(no_store))
        .with_state(app)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_own_page_may_call_the_api() {
        let check = |host: &str, origin: Option<&str>| {
            let mut h = HeaderMap::new();
            h.insert(header::HOST, host.parse().expect("host"));
            if let Some(o) = origin {
                h.insert(header::ORIGIN, o.parse().expect("origin"));
            }
            request_allowed(&h, &["foto.example.org".into()])
        };
        assert!(check("foto.internal", Some("http://foto.internal")));
        assert!(check("192.168.1.12:8077", Some("http://192.168.1.12:8077")));
        assert!(check(
            "100.101.102.103:8077",
            Some("http://100.101.102.103:8077")
        ));
        assert!(check(
            "nas-casa.tail1234.ts.net",
            Some("https://nas-casa.tail1234.ts.net")
        ));
        assert!(check("[fd7a::1]:8077", Some("http://[fd7a::1]:8077")));
        assert!(check("nas:8077", None));
        assert!(check("foto.example.org", Some("https://foto.example.org")));
        assert!(!check("foto.internal", Some("http://evil.example")));
        assert!(!check("foto.internal", Some("null")));
        assert!(!check(
            "evil.example:8077",
            Some("http://evil.example:8077")
        ));
        assert!(!check("evil.example:8077", None));
    }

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
