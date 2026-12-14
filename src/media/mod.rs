//! Media handling. All decoding/encoding runs in external, well-tested tools (libvips, LibRaw,
//! ExifTool, FFmpeg) as separate low-priority processes: a corrupted file can crash a decoder but
//! never the server, and memory is returned to the system when the process ends.

pub mod image;
pub mod metadata;
pub mod process;
pub mod raw;
pub mod video;

use std::path::Path;
use tokio_util::sync::CancellationToken;

pub use video::VideoInfo;

/// What a received file is.
#[derive(Debug, Clone)]
pub enum Kind {
    /// JPEG or MPO: archived byte for byte.
    Jpeg,
    /// Any other picture libvips can read (HEIC/HEIF/AVIF, PNG, WebP, TIFF, GIF, BMP…).
    Image {
        heif: bool,
    },
    /// Camera RAW / DNG / Apple ProRAW, developed with LibRaw.
    Raw,
    Video(VideoInfo),
    /// Not a readable photo or video.
    Unknown,
}

impl Kind {
    pub fn is_video(&self) -> bool {
        matches!(self, Kind::Video(_))
    }
}

/// Message used by 1.5.0 for files that are neither photos nor videos.
pub const NOT_MEDIA: &str = "non è una foto né un video leggibile";

fn magic(path: &Path) -> Vec<u8> {
    use std::io::Read;
    let mut buf = vec![0u8; 32];
    match std::fs::File::open(path).and_then(|mut f| f.read(&mut buf)) {
        Ok(n) => {
            buf.truncate(n);
            buf
        }
        Err(_) => Vec::new(),
    }
}

enum Hint {
    Jpeg,
    Picture,
    Tiff,
    Movie,
    Unknown,
}

fn hint(m: &[u8]) -> Hint {
    if m.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Hint::Jpeg;
    }
    if m.starts_with(b"II*\0") || m.starts_with(b"MM\0*") {
        return Hint::Tiff;
    }
    if m.starts_with(b"\x89PNG") || m.starts_with(b"GIF8") || m.starts_with(b"BM") {
        return Hint::Picture;
    }
    if m.len() >= 12 && &m[0..4] == b"RIFF" && &m[8..12] == b"WEBP" {
        return Hint::Picture;
    }
    if m.len() >= 12 && &m[4..8] == b"ftyp" {
        let brand = &m[8..12];
        return match brand {
            b"heic" | b"heix" | b"heim" | b"heis" | b"hevc" | b"hevx" | b"mif1" | b"msf1"
            | b"avif" | b"avis" => Hint::Picture,
            _ => Hint::Movie,
        };
    }
    Hint::Unknown
}

/// Classifies a received file, trying the most likely tool first.
pub async fn classify(path: &Path, cancel: &CancellationToken) -> Kind {
    let m = magic(path);
    match hint(&m) {
        Hint::Jpeg => Kind::Jpeg,
        Hint::Picture => match image::probe(path, cancel).await {
            Some(heif) => Kind::Image { heif },
            None => match video::probe(path, cancel).await {
                Some(v) => Kind::Video(v),
                None => Kind::Unknown,
            },
        },
        Hint::Movie => match video::probe(path, cancel).await {
            Some(v) => Kind::Video(v),
            None => match image::probe(path, cancel).await {
                Some(heif) => Kind::Image { heif },
                None => Kind::Unknown,
            },
        },
        Hint::Tiff | Hint::Unknown => {
            if raw::is_raw(path, cancel).await {
                return Kind::Raw;
            }
            if let Some(heif) = image::probe(path, cancel).await {
                return Kind::Image { heif };
            }
            match video::probe(path, cancel).await {
                Some(v) => Kind::Video(v),
                None => Kind::Unknown,
            }
        }
    }
}
