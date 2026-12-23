//! Shared application state.

use crate::config::Config;
use crate::media::video::Encoder;
use crate::persistence::Db;
use crate::session::Session;
use crate::telegram::Telegram;
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, MutexGuard, RwLock};
use tokio::sync::{mpsc, Semaphore};
use tokio_util::sync::CancellationToken;

pub struct App {
    pub cfg: Config,
    pub db: Db,
    pub sessions: Mutex<HashMap<String, Session>>,
    /// (session id, file index) currently being written by an upload request.
    pub writing: Mutex<HashSet<(String, u32)>>,
    pub queue: mpsc::UnboundedSender<String>,
    pub telegram: Telegram,
    pub encoder: RwLock<Encoder>,
    /// The full GPU pipeline (`VIDEO_PIPELINE=gpu`) passed its startup test.
    pub gpu_pipeline: std::sync::atomic::AtomicBool,
    pub image_slots: Semaphore,
    pub video_slots: Semaphore,
    /// Global limit across photos and videos (memory budget).
    pub conversion_slots: Semaphore,
    pub cancel: CancellationToken,
    pub index_html: String,
    /// Serialises snapshots written to SQLite so an older snapshot never overwrites a newer one.
    pub save_lock: tokio::sync::Mutex<()>,
}

impl App {
    pub fn sessions(&self) -> MutexGuard<'_, HashMap<String, Session>> {
        // A poisoned lock only means a panic happened while holding it; the data is still usable.
        self.sessions.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn writing(&self) -> MutexGuard<'_, HashSet<(String, u32)>> {
        self.writing.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn gpu_pipeline(&self) -> bool {
        self.gpu_pipeline.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn encoder(&self) -> Encoder {
        self.encoder.read().map(|e| *e).unwrap_or(Encoder::Software)
    }

    pub fn snapshot(&self, id: &str) -> Option<Session> {
        self.sessions().get(id).cloned()
    }

    /// Applies a change to a session in memory; returns the updated copy.
    pub fn update<T>(&self, id: &str, f: impl FnOnce(&mut Session) -> T) -> Option<(T, Session)> {
        let mut map = self.sessions();
        let s = map.get_mut(id)?;
        let r = f(s);
        Some((r, s.clone()))
    }

    /// Sends a Telegram message; if it cannot be delivered now it is kept and retried for 24 hours.
    pub async fn notify(&self, text: &str) {
        if self.telegram.send(text).await {
            return;
        }
        let (db, text) = (self.db.clone(), text.to_string());
        match tokio::task::spawn_blocking(move || db.outbox_add(&text)).await {
            Ok(Ok(())) => tracing::info!("Telegram message kept, will be retried"),
            _ => tracing::error!("Telegram message lost: could not be saved"),
        }
    }

    /// Live progress line (memory only).
    pub fn set_detail(&self, id: &str, text: String) {
        if let Some(s) = self.sessions().get_mut(id) {
            s.detail = text;
        }
    }

    /// Writes the current in-memory state of a session to SQLite, off the async runtime.
    pub async fn save(&self, id: &str) {
        let _guard = self.save_lock.lock().await;
        let Some(snapshot) = self.snapshot(id) else {
            return;
        };
        let db = self.db.clone();
        match tokio::task::spawn_blocking(move || db.save_session(&snapshot)).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => tracing::error!(session = %id, error = %e, "could not save session"),
            Err(e) => tracing::error!(session = %id, error = %e, "could not save session"),
        }
    }

    /// Applies a change in memory and persists it.
    pub async fn change(&self, id: &str, f: impl FnOnce(&mut Session)) -> Option<Session> {
        let (_, snapshot) = self.update(id, f)?;
        self.save(id).await;
        Some(snapshot)
    }

    /// Persists a published file: session state and fingerprint in one transaction.
    pub async fn save_published(
        &self,
        id: &str,
        archive: &str,
        sha256: &str,
        file_name: &str,
    ) -> anyhow::Result<()> {
        let _guard = self.save_lock.lock().await;
        let snapshot = self
            .snapshot(id)
            .ok_or_else(|| anyhow::anyhow!("session gone"))?;
        let db = self.db.clone();
        let (archive, sha256, file_name) = (
            archive.to_string(),
            sha256.to_string(),
            file_name.to_string(),
        );
        tokio::task::spawn_blocking(move || {
            db.save_published(&snapshot, &archive, &sha256, &file_name)
        })
        .await?
    }

    /// Persists a finished session and adds it to the history.
    pub async fn save_finished(&self, id: &str) {
        let _guard = self.save_lock.lock().await;
        let Some(snapshot) = self.snapshot(id) else {
            return;
        };
        let db = self.db.clone();
        if let Ok(Err(e)) | Err(e) = tokio::task::spawn_blocking(move || db.add_history(&snapshot))
            .await
            .map_err(anyhow::Error::from)
        {
            tracing::error!(session = %id, error = %e, "could not save history");
        }
    }
}
