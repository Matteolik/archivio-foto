//! `/api/controlla`, `/api/sessione`, `/api/archivia`, `/api/stato`, `/api/ultimi`.

use super::{error, ok, query_param, Shared};
use crate::archive::naming;
use crate::session::{Mode, Session, State as SessionState};
use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::{json, Value};

const INVALID_NAME: &str =
    "Nome non valido: niente / \\ : * ? \" < > |, niente CON/NUL, al massimo 80 caratteri.";

pub async fn check(State(app): State<Shared>, RawQuery(q): RawQuery) -> Response {
    let raw = query_param(q.as_deref(), "nome").unwrap_or_default();
    let Some(name) = naming::clean_name(&raw) else {
        return error(StatusCode::BAD_REQUEST, INVALID_NAME);
    };
    let photos = app.cfg.photos_dir.clone();
    let display = app.cfg.display_root.clone();
    let result = tokio::task::spawn_blocking(move || {
        let real = naming::find_folder(&photos, &name).unwrap_or(name);
        let info = naming::folder_contents(&photos, &real);
        let (last, count) = info.unwrap_or((0, 0));
        let proposal = (last > 0).then(|| naming::free_name(&photos, &real));
        json!({
            "nome": real,
            "esiste": info.is_some(),
            "ultima": last,
            "quanti": count,
            "cartella": format!("{display}/{real}"),
            "proposta": proposal,
        })
    })
    .await;
    match result {
        Ok(v) => ok(v),
        Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "Errore interno"),
    }
}

/// Python's `int(value or 0)`: integers, floats (truncated), numeric strings, booleans.
fn python_int(v: Option<&Value>) -> i64 {
    match v {
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f as i64))
            .unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse::<i64>().unwrap_or(0),
        Some(Value::Bool(b)) => i64::from(*b),
        _ => 0,
    }
}

pub async fn create(State(app): State<Shared>, body: Bytes) -> Response {
    let d: Value = serde_json::from_slice(&body)
        .ok()
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    let name = d
        .get("nome")
        .and_then(Value::as_str)
        .and_then(naming::clean_name);
    let mode = match d.get("modo").and_then(Value::as_str) {
        Some("nuova") => Some(Mode::New),
        Some("coda") => Some(Mode::Append),
        _ => None,
    };
    let total = python_int(d.get("totale"));
    let Some(name) = name else {
        return error(StatusCode::BAD_REQUEST, "Nome non valido.");
    };
    let Some(mode) = mode else {
        return error(StatusCode::BAD_REQUEST, "Modo non valido.");
    };
    if total < 1 || total > i64::from(app.cfg.max_files) {
        return error(
            StatusCode::BAD_REQUEST,
            &format!("Da 1 a {} file per volta.", app.cfg.max_files),
        );
    }
    let photos = app.cfg.photos_dir.clone();
    let (name, info) = tokio::task::spawn_blocking(move || {
        let real = naming::find_folder(&photos, &name).unwrap_or(name);
        let info = naming::folder_contents(&photos, &real);
        (real, info)
    })
    .await
    .unwrap_or_default();
    if mode == Mode::New && info.is_some_and(|(last, _)| last > 0) {
        return error(
            StatusCode::CONFLICT,
            "La cartella esiste già con delle foto: scegli «Aggiungi».",
        );
    }
    let id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
    if let Err(e) = tokio::fs::create_dir_all(app.cfg.upload_dir.join(&id)).await {
        tracing::error!(error = %e, "cannot create upload folder");
        return error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Impossibile preparare l'invio.",
        );
    }
    let session = Session::new(
        id.clone(),
        name.clone(),
        mode,
        total as u32,
        &app.cfg.display_root,
    );
    app.sessions().insert(id.clone(), session);
    app.save(&id).await;
    tracing::info!(session = %id, files = total, mode = mode.as_str(), "new upload «{name}»");
    ok(json!({ "id": id }))
}

/// Closes the upload and queues it. With `?parziale=1` it archives what has arrived and reports the
/// rest as missing; the body `{"nomi": [...]}` lists all the file names, in upload order.
pub async fn archive(
    State(app): State<Shared>,
    Path(id): Path<String>,
    RawQuery(q): RawQuery,
    body: Bytes,
) -> Response {
    let partial = query_param(q.as_deref(), "parziale").as_deref() == Some("1");
    let names: Vec<String> = serde_json::from_slice::<Value>(&body)
        .ok()
        .and_then(|v| serde_json::from_value(v.get("nomi")?.clone()).ok())
        .unwrap_or_default();
    if partial && app.writing().iter().any(|(s, _)| *s == id) {
        return error(
            StatusCode::CONFLICT,
            "Un file sta ancora arrivando: riprova tra un minuto.",
        );
    }
    let result = app.update(&id, |s| {
        if s.state != SessionState::Uploading {
            return Ok(false);
        }
        if partial {
            if s.received.is_empty() {
                return Err("Non è ancora arrivato nessun file.".into());
            }
            for n in (0..s.total).filter(|n| !s.received.contains_key(n)) {
                let name = names
                    .get(n as usize)
                    .map(|x| x.chars().take(200).collect::<String>())
                    .unwrap_or_else(|| format!("file {}", n + 1));
                s.errors.push(format!("{name}: mai arrivato al NAS"));
            }
            s.total = s.received.len() as u32;
        }
        if s.received.len() as u32 != s.total {
            return Err(format!(
                "Arrivati {} file su {}.",
                s.received.len(),
                s.total
            ));
        }
        s.state = SessionState::Queued;
        Ok(true)
    });
    match result {
        None => error(StatusCode::NOT_FOUND, "Invio non trovato."),
        Some((Err(msg), _)) => error(StatusCode::BAD_REQUEST, &msg),
        Some((Ok(queued), _)) => {
            if queued {
                app.save(&id).await;
                let _ = app.queue.send(id);
            }
            ok(json!({}))
        }
    }
}

pub async fn status(State(app): State<Shared>, Path(id): Path<String>) -> Response {
    if let Some(s) = app.snapshot(&id) {
        return ok(s.summary());
    }
    let db = app.db.clone();
    let found = tokio::task::spawn_blocking(move || db.history_entry(&id)).await;
    match found {
        Ok(Ok(Some(v))) => ok(v),
        _ => error(StatusCode::NOT_FOUND, "Invio non trovato."),
    }
}

pub async fn recent(State(app): State<Shared>) -> Response {
    let db = app.db.clone();
    let list = tokio::task::spawn_blocking(move || db.recent(5))
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();
    ok(json!({ "ultimi": list }))
}
