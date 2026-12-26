//! SQLite persistence (sessions, history, fingerprints) and the one-time, idempotent import of
//! the JSON files written by version 1.5.0.
//!
//! The JSON files are never deleted. Fingerprints and the recent list are also mirrored back to
//! JSON so that a rollback to 1.5.0 keeps recognising duplicates.

use crate::archive::naming::casefold;
use crate::session::{LegacySession, Session};
use anyhow::Context;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;
use sha1::{Digest, Sha1};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS sessions (
    id       TEXT PRIMARY KEY,
    state    TEXT NOT NULL,
    created  REAL NOT NULL,
    data     TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS history (
    id       TEXT PRIMARY KEY,
    finished REAL NOT NULL,
    summary  TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS history_finished ON history(finished DESC);
CREATE TABLE IF NOT EXISTS archives (
    key      TEXT PRIMARY KEY,
    name     TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS fingerprints (
    archive     TEXT NOT NULL REFERENCES archives(key),
    sha256      TEXT NOT NULL,
    file_name   TEXT NOT NULL,
    file_sha256 TEXT,
    PRIMARY KEY (archive, sha256)
);
CREATE TABLE IF NOT EXISTS outbox (
    id       INTEGER PRIMARY KEY,
    created  REAL NOT NULL,
    text     TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS imports (
    source   TEXT PRIMARY KEY,
    imported REAL NOT NULL
);
"#;

/// An archived file and the original it was made from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fingerprint {
    /// SHA-256 of the original.
    pub sha256: String,
    pub file_name: String,
    /// SHA-256 of the archived file (`None` if archived before 2.0.7).
    pub file_sha256: Option<String>,
}

#[derive(Clone)]
pub struct Db {
    conn: Arc<Mutex<Connection>>,
    fingerprints_dir: PathBuf,
    recent_json: PathBuf,
}

/// File name used by 1.5.0 for an archive's fingerprints: sha1(casefold(name)).json
pub fn legacy_fingerprint_file(dir: &Path, name: &str) -> PathBuf {
    let digest = Sha1::digest(casefold(name).as_bytes());
    dir.join(format!("{}.json", hex::encode(digest)))
}

fn write_json_atomic(path: &Path, value: &Value) -> std::io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec(value).unwrap_or_default())?;
    std::fs::rename(&tmp, path)
}

impl Db {
    pub fn open(
        path: &Path,
        fingerprints_dir: PathBuf,
        recent_json: PathBuf,
    ) -> anyhow::Result<Self> {
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON; PRAGMA busy_timeout=5000;",
        )?;
        conn.execute_batch(SCHEMA)?;
        // Added in 2.0.7; older versions ignore it, so going back still works.
        let current = conn
            .prepare("SELECT 1 FROM pragma_table_info('fingerprints') WHERE name = 'file_sha256'")?
            .exists([])?;
        if !current {
            conn.execute_batch("ALTER TABLE fingerprints ADD COLUMN file_sha256 TEXT")?;
        }
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            fingerprints_dir,
            recent_json,
        })
    }

    fn with<T>(&self, f: impl FnOnce(&mut Connection) -> rusqlite::Result<T>) -> anyhow::Result<T> {
        let mut guard = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("database lock poisoned"))?;
        Ok(f(&mut guard)?)
    }

    /// True if the database accepts writes (takes and releases the write lock, changes nothing).
    pub fn writable(&self) -> bool {
        self.with(|c| c.execute_batch("BEGIN IMMEDIATE; ROLLBACK;"))
            .is_ok()
    }

    /// Drops the working data of uploads finished before `before`; their summary stays in `history`.
    pub fn forget_finished(&self, before: f64) -> anyhow::Result<usize> {
        self.with(|c| {
            c.execute(
                "DELETE FROM sessions WHERE state IN ('fatto', 'errore') AND created < ?1
                 AND id IN (SELECT id FROM history)",
                params![before],
            )
        })
    }

    /// Keeps a Telegram message that could not be delivered.
    pub fn outbox_add(&self, text: &str) -> anyhow::Result<()> {
        self.with(|c| {
            c.execute(
                "INSERT INTO outbox(created, text) VALUES (?1, ?2)",
                params![crate::session::now_secs(), text],
            )
            .map(|_| ())
        })
    }

    /// Messages still to deliver (id, text), oldest first; those older than `max_age` seconds are dropped.
    pub fn outbox_pending(&self, max_age: f64) -> anyhow::Result<Vec<(i64, String)>> {
        self.with(|c| {
            c.execute(
                "DELETE FROM outbox WHERE created < ?1",
                params![crate::session::now_secs() - max_age],
            )?;
            let mut st = c.prepare("SELECT id, text FROM outbox ORDER BY id")?;
            let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect()
        })
    }

    pub fn outbox_remove(&self, id: i64) -> anyhow::Result<()> {
        self.with(|c| {
            c.execute("DELETE FROM outbox WHERE id = ?1", params![id])
                .map(|_| ())
        })
    }

    pub fn save_session(&self, s: &Session) -> anyhow::Result<()> {
        let data = serde_json::to_string(s)?;
        self.with(|c| {
            c.execute(
                "INSERT INTO sessions(id, state, created, data) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(id) DO UPDATE SET state = excluded.state, data = excluded.data",
                params![s.id, s.state.as_str(), s.created, data],
            )
            .map(|_| ())
        })
    }

    /// Saves the session and records the fingerprint of a newly archived file atomically.
    pub fn save_published(
        &self,
        s: &Session,
        archive: &str,
        file: &Fingerprint,
    ) -> anyhow::Result<()> {
        let data = serde_json::to_string(s)?;
        let key = casefold(archive);
        self.with(|c| {
            let tx = c.transaction()?;
            tx.execute(
                "INSERT INTO archives(key, name) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET name = excluded.name",
                params![key, archive],
            )?;
            // The name belongs to this file now, whoever had it before.
            tx.execute(
                "DELETE FROM fingerprints WHERE archive = ?1 AND file_name = ?2",
                params![key, file.file_name],
            )?;
            if !file.sha256.is_empty() {
                tx.execute(
                    "INSERT INTO fingerprints(archive, sha256, file_name, file_sha256) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(archive, sha256) DO UPDATE
                     SET file_name = excluded.file_name, file_sha256 = excluded.file_sha256",
                    params![key, file.sha256, file.file_name, file.file_sha256],
                )?;
            }
            tx.execute(
                "UPDATE sessions SET state = ?2, data = ?3 WHERE id = ?1",
                params![s.id, s.state.as_str(), data],
            )?;
            tx.commit()
        })?;
        self.mirror_fingerprints(archive);
        Ok(())
    }

    /// Adds fingerprints of files that were already in the folder (never replaces existing ones).
    pub fn learn_fingerprints(&self, archive: &str, files: &[Fingerprint]) -> anyhow::Result<()> {
        let key = casefold(archive);
        self.with(|c| {
            let tx = c.transaction()?;
            tx.execute(
                "INSERT INTO archives(key, name) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET name = excluded.name",
                params![key, archive],
            )?;
            for f in files {
                tx.execute(
                    "INSERT OR IGNORE INTO fingerprints(archive, sha256, file_name, file_sha256)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![key, f.sha256, f.file_name, f.file_sha256],
                )?;
            }
            tx.commit()
        })?;
        self.mirror_fingerprints(archive);
        Ok(())
    }

    pub fn fingerprints(&self, archive: &str) -> anyhow::Result<Vec<Fingerprint>> {
        let key = casefold(archive);
        self.with(|c| {
            let mut st = c.prepare(
                "SELECT sha256, file_name, file_sha256 FROM fingerprints WHERE archive = ?1",
            )?;
            let rows = st.query_map(params![key], |r| {
                Ok(Fingerprint {
                    sha256: r.get(0)?,
                    file_name: r.get(1)?,
                    file_sha256: r.get(2)?,
                })
            })?;
            rows.collect()
        })
    }

    /// Before 2.0.7 only the name of the archived file was known: when a folder was deleted and made
    /// again, a name could end up with two originals, and nothing says which one is right. Those rows are
    /// dropped (at worst a photo is archived twice). Returns how many.
    pub fn drop_ambiguous_fingerprints(&self) -> anyhow::Result<usize> {
        const AMBIGUOUS: &str = "file_sha256 IS NULL AND (archive, file_name) IN
            (SELECT archive, file_name FROM fingerprints GROUP BY archive, file_name HAVING count(*) > 1)";
        let archives: Vec<String> = self.with(|c| {
            let mut st = c.prepare(&format!(
                "SELECT name FROM archives WHERE key IN (SELECT archive FROM fingerprints WHERE {AMBIGUOUS})"
            ))?;
            let rows = st.query_map([], |r| r.get(0))?;
            rows.collect()
        })?;
        let dropped = self.with(|c| {
            c.execute(
                &format!("DELETE FROM fingerprints WHERE {AMBIGUOUS}"),
                [],
            )
        })?;
        for name in archives {
            self.mirror_fingerprints(&name);
        }
        Ok(dropped)
    }

    /// Keeps `impronte/<sha1(casefold(name))>.json` up to date for a rollback to 1.5.0.
    fn mirror_fingerprints(&self, archive: &str) {
        let Ok(files) = self.fingerprints(archive) else {
            return;
        };
        let map: HashMap<String, String> = files
            .into_iter()
            .map(|f| (f.sha256, f.file_name))
            .collect();
        let value = serde_json::json!({ "nome": archive, "impronte": map });
        let _ = std::fs::create_dir_all(&self.fingerprints_dir);
        let path = legacy_fingerprint_file(&self.fingerprints_dir, archive);
        if let Err(e) = write_json_atomic(&path, &value) {
            tracing::warn!(error = %e, "could not mirror fingerprints to JSON");
        }
    }

    pub fn add_history(&self, s: &Session) -> anyhow::Result<()> {
        let summary = serde_json::to_string(&s.summary())?;
        let data = serde_json::to_string(s)?;
        let finished = s.finished.unwrap_or_else(crate::session::now_secs);
        self.with(|c| {
            let tx = c.transaction()?;
            tx.execute(
                "INSERT OR REPLACE INTO history(id, finished, summary) VALUES (?1, ?2, ?3)",
                params![s.id, finished, summary],
            )?;
            tx.execute(
                "UPDATE sessions SET state = ?2, data = ?3 WHERE id = ?1",
                params![s.id, s.state.as_str(), data],
            )?;
            tx.commit()
        })?;
        if let Ok(list) = self.recent(10) {
            let _ = write_json_atomic(&self.recent_json, &Value::Array(list));
        }
        Ok(())
    }

    /// Most recent finished archives, newest first.
    pub fn recent(&self, limit: u32) -> anyhow::Result<Vec<Value>> {
        let rows: Vec<String> = self.with(|c| {
            let mut st =
                c.prepare("SELECT summary FROM history ORDER BY finished DESC LIMIT ?1")?;
            let rows = st.query_map(params![limit], |r| r.get::<_, String>(0))?;
            rows.collect()
        })?;
        Ok(rows
            .iter()
            .filter_map(|r| serde_json::from_str(r).ok())
            .collect())
    }

    pub fn history_entry(&self, id: &str) -> anyhow::Result<Option<Value>> {
        let row: Option<String> = self.with(|c| {
            c.query_row(
                "SELECT summary FROM history WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()
        })?;
        Ok(row.and_then(|r| serde_json::from_str(&r).ok()))
    }

    /// Sessions still uploading, queued or converting.
    pub fn active_sessions(&self) -> anyhow::Result<Vec<Session>> {
        let rows: Vec<String> = self.with(|c| {
            let mut st = c.prepare(
                "SELECT data FROM sessions WHERE state IN ('caricamento', 'in coda', 'conversione') ORDER BY created",
            )?;
            let rows = st.query_map([], |r| r.get::<_, String>(0))?;
            rows.collect()
        })?;
        Ok(rows
            .iter()
            .filter_map(|r| serde_json::from_str(r).ok())
            .collect())
    }

    pub fn session_exists(&self, id: &str) -> anyhow::Result<bool> {
        self.with(|c| {
            c.query_row("SELECT 1 FROM sessions WHERE id = ?1", params![id], |_| {
                Ok(())
            })
            .optional()
            .map(|r| r.is_some())
        })
    }

    /// Abandoned upload: removed from the active list (history is kept).
    pub fn delete_session(&self, id: &str) -> anyhow::Result<()> {
        self.with(|c| {
            c.execute("DELETE FROM sessions WHERE id = ?1", params![id])
                .map(|_| ())
        })
    }

    fn imported(&self, source: &str) -> anyhow::Result<bool> {
        self.with(|c| {
            c.query_row(
                "SELECT 1 FROM imports WHERE source = ?1",
                params![source],
                |_| Ok(()),
            )
            .optional()
            .map(|r| r.is_some())
        })
    }

    fn mark_imported(&self, source: &str) -> anyhow::Result<()> {
        self.with(|c| {
            c.execute(
                "INSERT OR IGNORE INTO imports(source, imported) VALUES (?1, ?2)",
                params![source, crate::session::now_secs()],
            )
            .map(|_| ())
        })
    }

    /// Imports `ultimi.json`, `impronte/*.json` and `<id>/stato.json` from version 1.5.0.
    /// Safe to run on every start: each source is imported once, nothing is deleted.
    pub fn import_legacy(
        &self,
        upload_dir: &Path,
        display_root: &str,
    ) -> anyhow::Result<ImportReport> {
        let mut report = ImportReport::default();

        // Fingerprints: always merged (INSERT OR IGNORE), files written by 1.5.0 after a rollback included.
        if let Ok(entries) = std::fs::read_dir(&self.fingerprints_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("json") {
                    continue;
                }
                let Ok(bytes) = std::fs::read(&path) else {
                    continue;
                };
                let Ok(v) = serde_json::from_slice::<Value>(&bytes) else {
                    continue;
                };
                let (Some(name), Some(map)) = (
                    v.get("nome").and_then(Value::as_str),
                    v.get("impronte").and_then(Value::as_object),
                ) else {
                    continue;
                };
                let items: Vec<(String, String)> = map
                    .iter()
                    .filter_map(|(k, f)| f.as_str().map(|f| (k.clone(), f.to_string())))
                    .collect();
                let key = casefold(name);
                let before = self.fingerprints(name).map(|m| m.len()).unwrap_or(0);
                self.with(|c| {
                    let tx = c.transaction()?;
                    tx.execute(
                        "INSERT INTO archives(key, name) VALUES (?1, ?2) ON CONFLICT(key) DO NOTHING",
                        params![key, name],
                    )?;
                    for (sha, file) in &items {
                        tx.execute(
                            "INSERT OR IGNORE INTO fingerprints(archive, sha256, file_name) VALUES (?1, ?2, ?3)",
                            params![key, sha, file],
                        )?;
                    }
                    tx.commit()
                })?;
                let after = self.fingerprints(name).map(|m| m.len()).unwrap_or(0);
                report.fingerprints += after.saturating_sub(before);
            }
        }

        // Recent archives.
        if let Ok(bytes) = std::fs::read(upload_dir.join("ultimi.json")) {
            if let Ok(Value::Array(list)) = serde_json::from_slice::<Value>(&bytes) {
                for item in list {
                    let Some(id) = item.get("id").and_then(Value::as_str).map(str::to_string)
                    else {
                        continue;
                    };
                    let finished = item.get("creata").and_then(Value::as_f64).unwrap_or(0.0);
                    let summary = serde_json::to_string(&item)?;
                    let added = self.with(|c| {
                        c.execute(
                            "INSERT OR IGNORE INTO history(id, finished, summary) VALUES (?1, ?2, ?3)",
                            params![id, finished, summary],
                        )
                    })?;
                    report.history += added;
                }
            }
        }

        // Unfinished sessions.
        if let Ok(entries) = std::fs::read_dir(upload_dir) {
            for entry in entries.flatten() {
                let dir = entry.path();
                let Some(id) = dir.file_name().and_then(|n| n.to_str()).map(str::to_string) else {
                    continue;
                };
                if !crate::api::is_session_id(&id) || !dir.is_dir() {
                    continue;
                }
                let state_file = dir.join("stato.json");
                let source = format!("stato:{id}");
                if !state_file.exists() || self.imported(&source)? || self.session_exists(&id)? {
                    continue;
                }
                let parsed = std::fs::read(&state_file)
                    .ok()
                    .and_then(|b| serde_json::from_slice::<LegacySession>(&b).ok());
                if let Some(legacy) = parsed {
                    if legacy.id == id {
                        if let Some(session) = legacy.into_session(display_root) {
                            self.save_session(&session)?;
                            report.sessions += 1;
                        }
                    }
                }
                self.mark_imported(&source)?;
            }
        }
        Ok(report)
    }
}

#[derive(Debug, Default)]
pub struct ImportReport {
    pub fingerprints: usize,
    pub history: usize,
    pub sessions: usize,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::State;

    #[test]
    fn legacy_file_name_matches_python() {
        // Python: hashlib.sha1("budapest".encode()).hexdigest()
        let p = legacy_fingerprint_file(Path::new("/x"), "Budapest");
        let digest = hex::encode(Sha1::digest(b"budapest"));
        assert_eq!(
            p.file_name().and_then(|n| n.to_str()),
            Some(format!("{digest}.json").as_str())
        );
    }

    #[test]
    fn import_is_idempotent() {
        let dir = tempfile::tempdir().expect("tempdir");
        let up = dir.path();
        std::fs::create_dir_all(up.join("impronte")).expect("mkdir");
        std::fs::write(
            up.join("impronte/x.json"),
            r#"{"nome": "Budapest", "impronte": {"aa": "Budapest_001.jpg", "bb": "Budapest_002.mp4"}}"#,
        )
        .expect("write");
        std::fs::write(
            up.join("ultimi.json"),
            r#"[{"id": "0123456789ab", "nome": "Budapest", "stato": "fatto", "creata": 1.0, "nomi": [], "errori": []}]"#,
        )
        .expect("write");
        let sid = "abcdefabcdef";
        std::fs::create_dir_all(up.join(sid)).expect("mkdir");
        std::fs::write(
            up.join(sid).join("stato.json"),
            format!(
                r#"{{"id": "{sid}", "nome": "Roma", "modo": "nuova", "totale": 2, "stato": "conversione", "creata": 5.0,
                "ricevute": {{"0": {{"percorso": "/in-arrivo/{sid}/0000", "nome_file": "a.heic", "modifica": 0, "dimensione": 10, "fatto": true}},
                              "1": {{"percorso": "/in-arrivo/{sid}/0001", "nome_file": "b.heic", "modifica": 0, "dimensione": 10}}}},
                "fatte": 1, "nomi": ["Roma_001.jpg"], "errori": [], "avviata": true}}"#
            ),
        )
        .expect("write");
        let db = Db::open(
            &up.join("a.db"),
            up.join("impronte"),
            up.join("ultimi.json"),
        )
        .expect("db");
        let r1 = db.import_legacy(up, "Archivio/Foto").expect("import");
        assert_eq!((r1.fingerprints, r1.history, r1.sessions), (2, 1, 1));
        let r2 = db.import_legacy(up, "Archivio/Foto").expect("import");
        assert_eq!((r2.fingerprints, r2.history, r2.sessions), (0, 0, 0));
        assert_eq!(db.fingerprints("budapest").expect("fp").len(), 2);
        let active = db.active_sessions().expect("active");
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].state, State::Queued);
        assert!(active[0].resumed && active[0].started);
        assert!(active[0].received[&0].done && !active[0].received[&1].done);
        assert!(up.join(sid).join("stato.json").exists());
    }

    #[test]
    fn old_finished_uploads_leave_only_their_summary() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = Db::open(
            &dir.path().join("a.db"),
            dir.path().join("impronte"),
            dir.path().join("ultimi.json"),
        )
        .expect("open");
        let session = |id: &str, state: crate::session::State| {
            let mut s = Session::new(id.into(), "X".into(), crate::session::Mode::New, 1, "F");
            s.state = state;
            s
        };
        let done = session("aaaaaaaaaaaa", crate::session::State::Done);
        let open = session("bbbbbbbbbbbb", crate::session::State::Uploading);
        db.save_session(&done).expect("save");
        db.add_history(&done).expect("save");
        db.save_session(&open).expect("save");
        let later = crate::session::now_secs() + 1.0;
        assert_eq!(db.forget_finished(0.0).expect("too recent"), 0);
        assert_eq!(db.forget_finished(later).expect("forget"), 1);
        assert_eq!(db.active_sessions().expect("active").len(), 1);
        assert!(db.history_entry("aaaaaaaaaaaa").expect("history").is_some());
    }
}
