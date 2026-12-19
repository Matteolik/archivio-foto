//! Archivio Foto: photos and videos from the iPhone to the NAS.
//!
//! `archivio-foto` runs the server; `archivio-foto health` checks a running server (Docker healthcheck).

mod api;
mod app;
mod archive;
mod config;
mod media;
mod persistence;
mod session;
mod telegram;
mod worker;

use crate::app::App;
use crate::config::Config;
use crate::media::video::{self, Encoder};
use crate::persistence::Db;
use crate::session::State;
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;
use tokio::sync::{mpsc, Semaphore};
use tokio_util::sync::CancellationToken;

/// `archivio-foto health`: exit 0 if `/salute` answers 200.
fn health_check() -> i32 {
    let port: u16 = std::env::var("PORTA")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(8080);
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut stream) = std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(5)) else {
        return 1;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    if stream
        .write_all(b"GET /salute HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .is_err()
    {
        return 1;
    }
    let mut buf = [0u8; 64];
    match stream.read(&mut buf) {
        Ok(n) if String::from_utf8_lossy(&buf[..n]).starts_with("HTTP/1.1 200") => 0,
        _ => 1,
    }
}

async fn shutdown_signal(cancel: CancellationToken) {
    use tokio::signal::unix::{signal, SignalKind};
    let mut term = match signal(SignalKind::terminate()) {
        Ok(s) => s,
        Err(_) => return,
    };
    tokio::select! {
        _ = term.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
    tracing::info!("shutting down: no new chunks, conversions stop and resume at next start");
    cancel.cancel();
}

/// True if the folder still holds complete originals (named by their index, e.g. `0007`); a 1.5.0
/// `stato.json` or a `.part` does not count.
fn has_files(dir: &std::path::Path) -> bool {
    std::fs::read_dir(dir)
        .map(|d| {
            d.flatten().any(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                e.path().is_file() && !name.is_empty() && name.chars().all(|c| c.is_ascii_digit())
            })
        })
        .unwrap_or(false)
}

/// An upload left half-way can be resumed (choosing the same photos again) for this long.
const RESUME_WINDOW_HOURS: f64 = 48.0;
/// Finished sessions are forgotten from memory after this long (they stay in the database).
const FINISHED_MEMORY_HOURS: f64 = 12.0;

/// Kept originals older than `GIORNI_NON_ARCHIVIATI` are deleted (one folder per upload).
fn expire_kept(cfg: &Config) {
    let limit = Duration::from_secs(u64::from(cfg.kept_days) * 86_400);
    let Ok(entries) = std::fs::read_dir(cfg.kept_dir()) else {
        return;
    };
    for e in entries.flatten() {
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > limit);
        if old && e.path().is_dir() {
            match std::fs::remove_dir_all(e.path()) {
                Ok(()) => {
                    tracing::info!(folder = %e.path().display(), "kept originals expired and deleted")
                }
                Err(err) => {
                    tracing::warn!(folder = %e.path().display(), error = %err, "could not delete kept originals")
                }
            }
        }
    }
}

/// Removes abandoned uploads after 48 hours, forgets finished sessions kept in memory and deletes
/// kept originals past their time.
async fn cleanup(app: Arc<App>) {
    loop {
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(3600)) => {}
            _ = app.cancel.cancelled() => return,
        }
        {
            let cfg = app.cfg.clone();
            let _ = tokio::task::spawn_blocking(move || expire_kept(&cfg)).await;
        }
        let now = session::now_secs();
        let old: Vec<(String, State)> = app
            .sessions()
            .values()
            .filter(|s| match s.state {
                State::Uploading => s.created < now - RESUME_WINDOW_HOURS * 3600.0,
                State::Done | State::Failed => s.created < now - FINISHED_MEMORY_HOURS * 3600.0,
                _ => false,
            })
            .map(|s| (s.id.clone(), s.state))
            .collect();
        for (id, state) in old {
            let dir = app.cfg.upload_dir.join(&id);
            if state == State::Uploading || !has_files(&dir) {
                let _ = tokio::fs::remove_dir_all(&dir).await;
            }
            app.sessions().remove(&id);
            if state == State::Uploading {
                let db = app.db.clone();
                let id2 = id.clone();
                let _ = tokio::task::spawn_blocking(move || db.delete_session(&id2)).await;
                tracing::info!(session = %id, "abandoned upload removed");
            }
        }
    }
}

async fn serve() -> anyhow::Result<()> {
    let cfg = Config::from_env()?;
    std::fs::create_dir_all(&cfg.upload_dir)?;
    std::fs::create_dir_all(cfg.fingerprints_dir())?;
    if let Some(parent) = cfg.database_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let db = Db::open(
        &cfg.database_path,
        cfg.fingerprints_dir(),
        cfg.recent_json(),
    )?;
    let report = db.import_legacy(&cfg.upload_dir, &cfg.display_root)?;
    if report.fingerprints + report.history + report.sessions > 0 {
        tracing::info!(
            fingerprints = report.fingerprints,
            history = report.history,
            sessions = report.sessions,
            "imported data from version 1.5.0"
        );
    }

    // Active sessions: uploads stay available, interrupted conversions are queued again.
    let mut sessions = HashMap::new();
    let mut resume = Vec::new();
    for mut s in db.active_sessions()? {
        if s.state != State::Uploading {
            s.state = State::Queued;
            s.resumed = true;
            db.save_session(&s)?;
            resume.push((s.created, s.id.clone(), s.name.clone()));
        }
        sessions.insert(s.id.clone(), s);
    }
    // Leftover upload folders that belong to no session.
    for entry in std::fs::read_dir(&cfg.upload_dir)?.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if api::is_session_id(&name) && entry.path().is_dir() && !sessions.contains_key(&name) {
            // Complete files (not `.part`) are originals: keep them instead of deleting them.
            let dest = cfg.kept_dir().join(format!("recuperati - {name}"));
            let mut keep_dir = false;
            for f in std::fs::read_dir(entry.path())?.flatten() {
                let fname = f.file_name().to_string_lossy().to_string();
                if f.path().is_file() && !fname.ends_with(".part") {
                    if let Err(e) = archive::storage::keep_original(&f.path(), &dest, &fname) {
                        tracing::error!(file = %f.path().display(), error = %e, "could not keep original");
                        keep_dir = true;
                    }
                }
            }
            if !keep_dir {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }

    let index_html = api_index(&cfg);
    let (tx, rx) = mpsc::unbounded_channel();
    let cancel = CancellationToken::new();
    let app = Arc::new(App {
        telegram: telegram::Telegram::new(&cfg),
        image_slots: Semaphore::new(cfg.image_workers),
        video_slots: Semaphore::new(cfg.video_workers),
        conversion_slots: Semaphore::new(cfg.max_conversions),
        cfg,
        db,
        sessions: Mutex::new(sessions),
        writing: Mutex::new(HashSet::new()),
        queue: tx,
        encoder: RwLock::new(Encoder::Software),
        gpu_pipeline: std::sync::atomic::AtomicBool::new(false),
        cancel: cancel.clone(),
        index_html,
        save_lock: tokio::sync::Mutex::new(()),
    });
    resume.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (_, id, name) in resume {
        tracing::info!(session = %id, "resuming «{name}» after a restart");
        let _ = app.queue.send(id);
    }

    // Hardware video encoder detection (software until proven otherwise).
    {
        let app = Arc::clone(&app);
        tokio::spawn(async move {
            let enc = video::detect_encoder(&app.cfg).await;
            if let Ok(mut e) = app.encoder.write() {
                *e = enc;
            }
            tracing::info!(encoder = enc.name(), "video encoder");
            if app.cfg.video_pipeline == config::Pipeline::Gpu {
                let ok = enc != Encoder::Software && video::gpu_pipeline_works(&app.cfg, enc).await;
                app.gpu_pipeline
                    .store(ok, std::sync::atomic::Ordering::Relaxed);
                if ok {
                    tracing::info!("video pipeline: GPU (decode, tone mapping, resize and encode)");
                } else {
                    tracing::warn!(
                        "video pipeline: GPU requested but not usable here, hybrid instead"
                    );
                }
            }
        });
    }

    let worker = tokio::spawn(worker::run(Arc::clone(&app), rx));
    tokio::spawn(cleanup(Arc::clone(&app)));

    let addr = std::net::SocketAddr::from(([0, 0, 0, 0], app.cfg.port));
    let listener = tokio::net::TcpListener::bind(addr).await?;
    tracing::info!(
        version = %app.cfg.version,
        port = app.cfg.port,
        photos = %app.cfg.photos_dir.display(),
        telegram = if app.telegram.enabled() { "on" } else { "off" },
        "Archivio Foto listening"
    );
    let router = api::router(Arc::clone(&app));
    let graceful = {
        let c = cancel.clone();
        async move { c.cancelled().await }
    };
    tokio::spawn(shutdown_signal(cancel.clone()));
    let server = axum::serve(listener, router).with_graceful_shutdown(graceful);
    // Docker sends SIGKILL after 10 s: give in-flight requests at most 5 s.
    tokio::select! {
        r = server => r?,
        _ = async { cancel.cancelled().await; tokio::time::sleep(Duration::from_secs(5)).await } => {}
    }
    let _ = tokio::time::timeout(Duration::from_secs(3), worker).await;
    tracing::info!("stopped");
    Ok(())
}

fn api_index(cfg: &Config) -> String {
    api::index_template()
        .replace("{{VERSIONE}}", &cfg.version)
        .replace("{{UPLOAD_PARALLEL}}", &cfg.upload_parallel.to_string())
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("health") {
        std::process::exit(health_check());
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_ansi(false)
        .init();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(8)
        .enable_all()
        .build();
    let result = match runtime {
        Ok(rt) => rt.block_on(serve()),
        Err(e) => Err(e.into()),
    };
    if let Err(e) = result {
        tracing::error!(error = %e, "fatal error");
        std::process::exit(1);
    }
}
