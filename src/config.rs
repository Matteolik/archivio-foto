//! Configuration from environment variables.
//!
//! Variable names are part of the contract with the compose file on the NAS and must not change.

use std::path::PathBuf;
use std::str::FromStr;

/// Hardware video acceleration mode (`VIDEO_ACCELERATION`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Acceleration {
    Auto,
    Qsv,
    Vaapi,
    Software,
}

impl FromStr for Acceleration {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "qsv" => Ok(Self::Qsv),
            "vaapi" => Ok(Self::Vaapi),
            "software" | "" => Ok(Self::Software),
            other => Err(format!("unknown VIDEO_ACCELERATION value: {other}")),
        }
    }
}

/// Where decoding, HDR tone mapping and resizing happen when a hardware encoder is in use (`VIDEO_PIPELINE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pipeline {
    /// Decode and filters on the CPU, only encoding on the GPU (2.0.0 behaviour).
    Hybrid,
    /// Decode, tone mapping (OpenCL), resize and encode on the GPU; CPU only as fallback.
    Gpu,
}

impl FromStr for Pipeline {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "hybrid" | "ibrida" | "" => Ok(Self::Hybrid),
            "gpu" => Ok(Self::Gpu),
            other => Err(format!("unknown VIDEO_PIPELINE value: {other}")),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Config {
    /// Final archive (`CARTELLA_FOTO`, default `/foto`).
    pub photos_dir: PathBuf,
    /// Incoming uploads and state (`CARTELLA_ARRIVO`, default `/in-arrivo`).
    pub upload_dir: PathBuf,
    /// SQLite database (`DATABASE_PATH`, default `<upload_dir>/archivio.db`).
    pub database_path: PathBuf,
    /// How the archive path appears in messages (`NOME_MOSTRATO`).
    pub display_root: String,
    pub port: u16,
    pub jpeg_quality: u8,
    pub max_file_mb: u64,
    pub max_files: u32,
    pub min_free_gb: f64,
    pub video_crf: String,
    pub video_preset: String,
    pub video_max_side: u32,
    pub video_acceleration: Acceleration,
    pub video_device: PathBuf,
    pub video_pipeline: Pipeline,
    /// Encoder threads for libx264 (`VIDEO_THREADS`, 0 = FFmpeg decides).
    pub video_threads: u32,
    /// Originals that could not be archived are kept this many days (`GIORNI_NON_ARCHIVIATI`).
    pub kept_days: u32,
    /// Originals already archived are kept this many days, 0 = deleted at once (`GIORNI_ORIGINALI`).
    pub originals_days: u32,
    /// An upload left half-way can be resumed for this long after its last activity (`ORE_RIPRESA`).
    pub resume_hours: f64,
    /// Extra host names the page may be opened from (`INDIRIZZI_CONSENTITI`, comma separated).
    pub allowed_hosts: Vec<String>,
    pub video_workers: usize,
    pub image_workers: usize,
    /// Conversions running at the same time, photos and videos together (`MAX_CONVERSIONS`).
    pub max_conversions: usize,
    pub upload_parallel: u32,
    pub telegram_token: String,
    pub telegram_chat_id: String,
    pub telegram_api: String,
    pub version: String,
}

fn var(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_string())
}

fn parse<T: FromStr>(name: &str, default: T) -> anyhow::Result<T> {
    match std::env::var(name) {
        Ok(v) if !v.trim().is_empty() => v
            .trim()
            .parse()
            .map_err(|_| anyhow::anyhow!("invalid value for {name}: {v}")),
        _ => Ok(default),
    }
}

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        let upload_dir = PathBuf::from(var("CARTELLA_ARRIVO", "/in-arrivo"));
        let database_path = std::env::var("DATABASE_PATH")
            .map(PathBuf::from)
            .unwrap_or_else(|_| upload_dir.join("archivio.db"));
        let quality: u8 = parse("QUALITA_JPEG", 92)?;
        Ok(Self {
            photos_dir: PathBuf::from(var("CARTELLA_FOTO", "/foto")),
            upload_dir,
            database_path,
            display_root: var("NOME_MOSTRATO", "Archivio/Foto"),
            port: parse("PORTA", 8080)?,
            jpeg_quality: quality.clamp(1, 100),
            max_file_mb: parse("MAX_FILE_MB", 4096)?,
            max_files: parse("MAX_FOTO", 500)?,
            min_free_gb: parse("MIN_LIBERO_GB", 5.0)?,
            video_crf: var("VIDEO_CRF", "20"),
            video_preset: var("VIDEO_PRESET", "veryfast"),
            video_max_side: parse("VIDEO_MAX_LATO", 1920)?,
            video_acceleration: parse("VIDEO_ACCELERATION", Acceleration::Software)
                .map_err(|e| anyhow::anyhow!(e))?,
            video_device: PathBuf::from(var("VIDEO_DEVICE", "/dev/dri/renderD128")),
            video_pipeline: parse("VIDEO_PIPELINE", Pipeline::Hybrid)
                .map_err(|e| anyhow::anyhow!(e))?,
            video_threads: parse::<u32>("VIDEO_THREADS", 0)?.min(16),
            kept_days: parse::<u32>("GIORNI_NON_ARCHIVIATI", 30)?.max(1),
            originals_days: parse("GIORNI_ORIGINALI", 30)?,
            resume_hours: parse::<f64>("ORE_RIPRESA", 48.0)?.max(0.0),
            allowed_hosts: var("INDIRIZZI_CONSENTITI", "")
                .split(',')
                .map(|h| h.trim().to_ascii_lowercase())
                .filter(|h| !h.is_empty())
                .collect(),
            video_workers: parse::<usize>("VIDEO_WORKERS", 1)?.max(1),
            image_workers: parse::<usize>("IMAGE_WORKERS", 1)?.max(1),
            // Measured: a 48 MP HEIC (~530 MB) and a 4K HDR video (~660 MB) together peak at ~900 MB,
            // so by default they run one after the other like in 1.5.0.
            max_conversions: parse::<usize>("MAX_CONVERSIONS", 1)?.max(1),
            upload_parallel: parse::<u32>("UPLOAD_PARALLEL", 3)?.clamp(1, 8),
            telegram_token: var("TELEGRAM_TOKEN", "").trim().to_string(),
            telegram_chat_id: var("TELEGRAM_CHAT_ID", "").trim().to_string(),
            telegram_api: var("TELEGRAM_API_URL", "https://api.telegram.org"),
            version: var("VERSIONE", "dev"),
        })
    }

    /// Telegram is active only with a real token and chat id (placeholders are ignored).
    pub fn telegram_enabled(&self) -> bool {
        !self.telegram_token.is_empty()
            && !self.telegram_chat_id.is_empty()
            && !self.telegram_token.contains("INCOLLA")
    }

    pub fn max_file_bytes(&self) -> u64 {
        self.max_file_mb.saturating_mul(1024 * 1024)
    }

    pub fn min_free_bytes(&self) -> u64 {
        (self.min_free_gb.max(0.0) * 1024.0 * 1024.0 * 1024.0) as u64
    }

    pub fn fingerprints_dir(&self) -> PathBuf {
        self.upload_dir.join("impronte")
    }

    /// Originals that were not archived (failed conversion or stopped archive), one folder per upload.
    pub fn kept_dir(&self) -> PathBuf {
        self.upload_dir.join("non-archiviati")
    }

    /// Originals of what was archived, or was already there: a way back if something looks wrong later.
    pub fn originals_dir(&self) -> PathBuf {
        self.upload_dir.join("originali")
    }

    pub fn recent_json(&self) -> PathBuf {
        self.upload_dir.join("ultimi.json")
    }
}
