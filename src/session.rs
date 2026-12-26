//! Upload/archive session model.
//!
//! The JSON shapes exposed by the API (`riassunto`) keep the Italian field names used by the
//! frontend and by version 1.5.0.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum State {
    #[serde(rename = "caricamento")]
    Uploading,
    #[serde(rename = "in coda")]
    Queued,
    #[serde(rename = "conversione")]
    Converting,
    #[serde(rename = "fatto")]
    Done,
    #[serde(rename = "errore")]
    Failed,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Uploading => "caricamento",
            State::Queued => "in coda",
            State::Converting => "conversione",
            State::Done => "fatto",
            State::Failed => "errore",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    /// New archive (`"nuova"`).
    #[serde(rename = "nuova")]
    New,
    /// Append to an existing archive (`"coda"`).
    #[serde(rename = "coda")]
    Append,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::New => "nuova",
            Mode::Append => "coda",
        }
    }
}

/// A fully received file waiting to be archived.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Received {
    pub path: PathBuf,
    pub original_name: String,
    /// `lastModified` from the browser, in milliseconds (0 if unknown).
    pub modified_ms: i64,
    pub size: u64,
    #[serde(default)]
    pub done: bool,
    /// SHA-256 of the original, computed before conversion.
    #[serde(default)]
    pub sha256: Option<String>,
    /// Final file name while it is being published (crash-safe reconciliation).
    #[serde(default)]
    pub publishing: Option<String>,
    /// Size of the converted file being published: after a crash, a file with that name counts as
    /// ours only if the size matches too.
    #[serde(default)]
    pub publishing_size: Option<u64>,
    /// The archived version lacks something (sound, animation): the original counts as not archived.
    #[serde(default)]
    pub keep_original: bool,
    /// Set once the file is safe in the archive (or was already there): the name of its original in
    /// `originali/`. Without it the original goes to `non-archiviati/`.
    #[serde(default)]
    pub kept_name: Option<String>,
}

impl Received {
    pub fn new(path: PathBuf, original_name: String, modified_ms: i64, size: u64) -> Self {
        Self {
            path,
            original_name,
            modified_ms,
            size,
            done: false,
            sha256: None,
            publishing: None,
            publishing_size: None,
            keep_original: false,
            kept_name: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub name: String,
    pub mode: Mode,
    pub total: u32,
    pub received: BTreeMap<u32, Received>,
    pub state: State,
    /// Files processed (`fatte`).
    pub processed: u32,
    /// Archived file names (`nomi`).
    pub names: Vec<String>,
    /// Per-file errors (`errori`).
    pub errors: Vec<String>,
    /// Files archived with something missing, original kept (`avvisi`).
    #[serde(default)]
    pub warnings: Vec<String>,
    /// Files without a capture date (`senza_data`).
    pub undated: u32,
    pub videos: u32,
    pub duplicates: u32,
    /// The files behind that number, `IMG_1.HEIC = Roma_001.jpg` (`saltati`).
    #[serde(default)]
    pub skipped: Vec<String>,
    /// Live progress line (`dettaglio`), not persisted meaningfully.
    #[serde(default)]
    pub detail: String,
    /// Folder as shown in messages (`cartella`).
    pub folder_display: String,
    pub message: String,
    /// Creation time, seconds since the epoch (`creata`).
    pub created: f64,
    /// Last time a piece of a file arrived (0 = never, or saved before 2.0.5).
    #[serde(default)]
    pub last_activity: f64,
    /// The destination folder was prepared (`avviata`).
    #[serde(default)]
    pub started: bool,
    /// The folder filled up meanwhile and a new name was used (`rinominata`).
    #[serde(default)]
    pub renamed: bool,
    /// Resumed after a restart (`ripresa`).
    #[serde(default)]
    pub resumed: bool,
    /// Archive attempts since the last file done (see `worker::MAX_CRASHES`).
    #[serde(default)]
    pub crashes: u32,
    #[serde(default)]
    pub finished: Option<f64>,
    /// Originals that were not archived and were kept on the NAS (`non_archiviati`): count and folder.
    #[serde(default)]
    pub kept: Option<(u32, String)>,
}

pub fn now_secs() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

impl Session {
    pub fn new(id: String, name: String, mode: Mode, total: u32, display_root: &str) -> Self {
        Self {
            folder_display: format!("{display_root}/{name}"),
            id,
            name,
            mode,
            total,
            received: BTreeMap::new(),
            state: State::Uploading,
            processed: 0,
            names: Vec::new(),
            errors: Vec::new(),
            warnings: Vec::new(),
            undated: 0,
            videos: 0,
            duplicates: 0,
            skipped: Vec::new(),
            detail: String::new(),
            message: String::new(),
            created: now_secs(),
            last_activity: 0.0,
            started: false,
            renamed: false,
            kept: None,
            resumed: false,
            crashes: 0,
            finished: None,
        }
    }

    /// Marks a file as processed, whatever happened to it.
    pub fn close(&mut self, n: u32, kept_name: Option<String>) {
        self.processed += 1;
        self.crashes = 0;
        self.detail.clear();
        if let Some(r) = self.received.get_mut(&n) {
            r.done = true;
            r.publishing = None;
            r.publishing_size = None;
            r.kept_name = kept_name;
        }
    }

    /// Summary returned by `/api/stato` and `/api/ultimi` (same keys as 1.5.0).
    pub fn summary(&self) -> Value {
        json!({
            "id": self.id,
            "nome": self.name,
            "modo": self.mode.as_str(),
            "stato": self.state.as_str(),
            "totale": self.total,
            "arrivati": self.received.len(),
            "fatte": self.processed,
            "nomi": self.names,
            "doppioni": self.duplicates,
            "saltati": self.skipped,
            "errori": self.errors,
            "avvisi": self.warnings,
            "senza_data": self.undated,
            "cartella": self.folder_display,
            "messaggio": self.message,
            "creata": self.created,
            "video": self.videos,
            "dettaglio": self.detail,
        })
    }
}

/// `stato.json` written by version 1.5.0 (Python), for the one-time migration.
#[derive(Debug, Deserialize)]
pub struct LegacySession {
    pub id: String,
    pub nome: String,
    pub modo: String,
    pub totale: u32,
    #[serde(default)]
    pub ricevute: BTreeMap<String, LegacyReceived>,
    pub stato: String,
    #[serde(default)]
    pub fatte: u32,
    #[serde(default)]
    pub nomi: Vec<String>,
    #[serde(default)]
    pub errori: Vec<String>,
    #[serde(default)]
    pub senza_data: u32,
    #[serde(default)]
    pub video: u32,
    #[serde(default)]
    pub doppioni: u32,
    #[serde(default)]
    pub cartella: String,
    #[serde(default)]
    pub messaggio: String,
    #[serde(default)]
    pub creata: f64,
    #[serde(default)]
    pub avviata: bool,
    #[serde(default)]
    pub rinominata: bool,
}

#[derive(Debug, Deserialize)]
pub struct LegacyReceived {
    pub percorso: String,
    #[serde(default)]
    pub nome_file: String,
    #[serde(default)]
    pub modifica: i64,
    #[serde(default)]
    pub dimensione: u64,
    #[serde(default)]
    pub fatto: bool,
}

impl LegacySession {
    /// Converts to the new model. Returns `None` for states that need no import.
    pub fn into_session(self, display_root: &str) -> Option<Session> {
        let state = match self.stato.as_str() {
            "caricamento" => State::Uploading,
            "in coda" | "conversione" => State::Queued,
            _ => return None,
        };
        let mode = if self.modo == "coda" {
            Mode::Append
        } else {
            Mode::New
        };
        let mut received = BTreeMap::new();
        for (k, r) in self.ricevute {
            let Ok(n) = k.parse::<u32>() else { continue };
            let path = PathBuf::from(r.percorso);
            let mut file = Received::new(path, r.nome_file, r.modifica, r.dimensione);
            file.done = r.fatto;
            received.insert(n, file);
        }
        let folder_display = if self.cartella.is_empty() {
            format!("{display_root}/{}", self.nome)
        } else {
            self.cartella
        };
        Some(Session {
            id: self.id,
            name: self.nome,
            mode,
            total: self.totale,
            received,
            state,
            processed: self.fatte,
            names: self.nomi,
            errors: self.errori,
            warnings: Vec::new(),
            undated: self.senza_data,
            videos: self.video,
            duplicates: self.doppioni,
            skipped: Vec::new(),
            detail: String::new(),
            folder_display,
            message: self.messaggio,
            created: self.creata,
            started: self.avviata,
            renamed: self.rinominata,
            last_activity: 0.0,
            resumed: state == State::Queued,
            crashes: 0,
            finished: None,
            kept: None,
        })
    }
}
