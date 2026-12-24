//! Chunked, resumable uploads: `PUT /api/foto/<id>/<n>?da=<offset>&totale=<size>`.
//!
//! Chunks are streamed straight to `<id>/<NNNN>.parte`; when the file is complete it becomes
//! `<id>/<NNNN>`. The offset to resume from is the size of the `.parte` file, so it survives
//! dropped connections and restarts. A whole file is never held in memory.

use super::{error, error_with, ok, parse_file_index, query_param, Shared};
use crate::archive::storage;
use crate::session::{now_secs, Received, State as SessionState};
use axum::body::Body;
use axum::extract::{Path, RawQuery, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;
use futures_util::StreamExt;
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;

/// Largest chunk accepted (the page sends 8 MB).
const MAX_CHUNK: u64 = 64 * 1024 * 1024;
/// A stalled connection is dropped after this long without data.
const IDLE: Duration = Duration::from_secs(90);

fn part_path(app: &Shared, id: &str, n: u32) -> PathBuf {
    app.cfg.upload_dir.join(id).join(format!("{n:04}.parte"))
}

fn file_size(p: &std::path::Path) -> u64 {
    std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)
}

/// How much of a file has arrived (to resume after a dropped connection).
pub async fn position(
    State(app): State<Shared>,
    Path((id, n)): Path<(String, String)>,
) -> Response {
    let (true, Some(n)) = (super::is_session_id(&id), parse_file_index(&n)) else {
        return super::not_found().await;
    };
    let Some(s) = app.snapshot(&id) else {
        return error(StatusCode::NOT_FOUND, "Invio non trovato.");
    };
    if let Some(r) = s.received.get(&n) {
        return ok(json!({ "ricevuti": r.size, "completo": true }));
    }
    ok(json!({ "ricevuti": file_size(&part_path(&app, &id, n)), "completo": false }))
}

/// Releases the per-file write lock even if the request is dropped.
struct WriteGuard {
    app: Shared,
    key: (String, u32),
}

impl Drop for WriteGuard {
    fn drop(&mut self) {
        self.app.writing().remove(&self.key);
    }
}

pub async fn chunk(
    State(app): State<Shared>,
    Path((id, n)): Path<(String, String)>,
    RawQuery(q): RawQuery,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let (true, Some(n)) = (super::is_session_id(&id), parse_file_index(&n)) else {
        return super::not_found().await;
    };
    let Some(s) = app
        .snapshot(&id)
        .filter(|s| s.state == SessionState::Uploading)
    else {
        return error(StatusCode::NOT_FOUND, "Invio non trovato o già chiuso.");
    };
    if n >= s.total {
        return error(StatusCode::BAD_REQUEST, "Numero di file fuori dall'invio.");
    }
    let parse = |v: Option<String>| -> Result<u64, ()> {
        match v {
            None => Ok(0),
            Some(v) => v.trim().parse::<u64>().map_err(|_| ()),
        }
    };
    let offset = parse(query_param(q.as_deref(), "da"));
    let size = parse(query_param(q.as_deref(), "totale"));
    let length = parse(
        headers
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string),
    );
    let (Ok(offset), Ok(size), Ok(length)) = (offset, size, length) else {
        return error(StatusCode::BAD_REQUEST, "Richiesta non valida.");
    };
    if size == 0 || size > app.cfg.max_file_bytes() {
        return error(
            StatusCode::PAYLOAD_TOO_LARGE,
            &format!("File vuoto o più grande di {} MB.", app.cfg.max_file_mb),
        );
    }
    if s.received.contains_key(&n) {
        return ok(json!({ "ricevuti": size, "completo": true }));
    }
    // A restart between the last byte and the closing of the file leaves a complete `.parte`: the page
    // asks where it was, finds everything there and sends an empty piece, which only closes the file.
    let closing = length == 0 && offset == size;
    if (length == 0 && !closing)
        || length > MAX_CHUNK
        || offset.checked_add(length).is_none_or(|end| end > size)
    {
        return error(StatusCode::BAD_REQUEST, "Pezzo non valido.");
    }
    let upload_dir = app.cfg.upload_dir.clone();
    let free = tokio::task::spawn_blocking(move || storage::free_bytes(&upload_dir))
        .await
        .unwrap_or(0);
    if free < length + app.cfg.min_free_bytes() {
        return error(
            StatusCode::INSUFFICIENT_STORAGE,
            "Spazio quasi finito sul disco delle app del NAS: invio fermato.",
        );
    }

    let part = part_path(&app, &id, n);
    let key = (id.clone(), n);
    let busy = !app.writing().insert(key.clone());
    if busy {
        // The previous request for this file is still arriving.
        return error_with(
            StatusCode::CONFLICT,
            "occupato",
            json!({ "ricevuti": file_size(&part) }),
        );
    }
    let guard = WriteGuard {
        app: Arc::clone(&app),
        key,
    };

    let already = file_size(&part);
    if offset != already {
        return error_with(
            StatusCode::CONFLICT,
            "posizione",
            json!({ "ricevuti": already }),
        );
    }
    let file = tokio::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&part)
        .await;
    let mut file = match file {
        Ok(f) => f,
        Err(e) => {
            tracing::error!(error = %e, "cannot open upload file");
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Impossibile scrivere il file.",
            );
        }
    };
    let mut remaining = length;
    let mut stream = body.into_data_stream();
    while remaining > 0 {
        match tokio::time::timeout(IDLE, stream.next()).await {
            Ok(Some(Ok(bytes))) => {
                let take = (bytes.len() as u64).min(remaining) as usize;
                if file.write_all(&bytes[..take]).await.is_err() {
                    break;
                }
                remaining -= take as u64;
            }
            // Dropped connection, error or idle timeout: what arrived stays, the page resumes from there.
            _ => break,
        }
    }
    let _ = file.flush().await;
    drop(file);
    let received = file_size(&part);
    if remaining > 0 {
        tracing::info!(session = %id, file = n, received, size, "chunk interrupted (the page resumes from here)");
        let mut r = error_with(
            StatusCode::BAD_REQUEST,
            "Caricamento interrotto.",
            json!({ "ricevuti": received }),
        );
        r.headers_mut()
            .insert(header::CONNECTION, HeaderValue::from_static("close"));
        return r;
    }
    if received > size {
        let _ = tokio::fs::remove_file(&part).await;
        return error(StatusCode::BAD_REQUEST, "Pezzo non valido.");
    }
    if received < size {
        let arrived = app
            .update(&id, |s| {
                s.last_activity = now_secs();
                s.received.len()
            })
            .map(|(n, _)| n)
            .unwrap_or(0);
        return ok(json!({ "ricevuti": received, "completo": false, "arrivati": arrived }));
    }
    let original_name = headers
        .get("x-nome-file")
        .and_then(|v| v.to_str().ok())
        .map(|v| percent_decode(v).chars().take(200).collect::<String>())
        .unwrap_or_else(|| format!("foto{n}"));
    let modified_ms = headers
        .get("x-ultima-modifica")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<i64>().ok())
        .unwrap_or(0);
    // In its own task: a connection dropped right now must not leave the file half registered.
    let closed = tokio::spawn(async move {
        let _guard = guard;
        close_file(&app, &id, n, size, original_name, modified_ms).await
    })
    .await;
    match closed {
        Ok(Ok(arrived)) => ok(json!({ "ricevuti": size, "completo": true, "arrivati": arrived })),
        Ok(Err((status, message))) => error(status, message),
        Err(_) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Impossibile salvare il file.",
        ),
    }
}

/// Turns a complete `.parte` into a received file: flush, rename, session saved. Returns how many
/// files of the upload have arrived.
async fn close_file(
    app: &Shared,
    id: &str,
    n: u32,
    size: u64,
    original_name: String,
    modified_ms: i64,
) -> Result<usize, (StatusCode, &'static str)> {
    let done = app.cfg.upload_dir.join(id).join(format!("{n:04}"));
    let (p, d) = (part_path(app, id, n), done.clone());
    let moved = tokio::task::spawn_blocking(move || {
        storage::sync_file(&p)?;
        std::fs::rename(&p, &d)
    })
    .await;
    if !matches!(moved, Ok(Ok(()))) {
        return Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            "Impossibile salvare il file.",
        ));
    }
    let updated = app.update(id, |s| {
        // Closed meanwhile with "archive what has arrived": this file was already reported missing.
        if s.state != SessionState::Uploading {
            return None;
        }
        s.last_activity = now_secs();
        let before: u64 = s.received.values().map(|r| r.size).sum();
        s.received.insert(
            n,
            Received {
                path: done.clone(),
                original_name,
                modified_ms,
                size,
                done: false,
                sha256: None,
                publishing: None,
                publishing_size: None,
                keep_original: false,
            },
        );
        Some((s.received.len(), s.total as usize, before))
    });
    let Some((Some((len, total, before)), _)) = updated else {
        let _ = tokio::fs::remove_file(&done).await;
        return Err((StatusCode::NOT_FOUND, "Invio non trovato o già chiuso."));
    };
    // One line every 100 MB per upload: if a page stops, the log shows whether data was still arriving.
    const STEP: u64 = 100 * 1024 * 1024;
    let after = before + size;
    if after / STEP > before / STEP || len == total {
        tracing::info!(session = %id, files = len, total, mb = after / (1024 * 1024), "upload progress");
    }
    app.save(id).await;
    Ok(len)
}

/// URL percent-decoding of the `X-Nome-File` header (like Python's `urllib.parse.unquote`).
fn percent_decode(v: &str) -> String {
    percent_encoding::percent_decode_str(v)
        .decode_utf8_lossy()
        .into_owned()
}

#[cfg(test)]
mod tests {
    #[test]
    fn decodes_names() {
        assert_eq!(super::percent_decode("IMG_0001.HEIC"), "IMG_0001.HEIC");
        assert_eq!(
            super::percent_decode("caff%C3%A8%20s%C3%AC.jpg"),
            "caffè sì.jpg"
        );
        assert_eq!(super::percent_decode("100%"), "100%");
        assert_eq!(super::percent_decode("a+b"), "a+b");
    }
}
