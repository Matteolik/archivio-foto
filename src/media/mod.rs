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
// One Kind per file, a few hundred at most: the size of the video variant does not matter.
#[allow(clippy::large_enum_variant)]
pub enum Kind {
    /// JPEG or MPO: archived byte for byte.
    Jpeg,
    /// Any other picture libvips can read (HEIC/HEIF/AVIF, PNG, WebP, TIFF, GIF, BMP…).
    Image {
        heif: bool,
        /// Animated: only the first frame can be archived, so the original is kept too.
        animated: bool,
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
        // A picture never becomes a video, even if FFmpeg could make a one-frame clip of it, except
        // animated GIFs. Animated WebP is not decoded by FFmpeg: first frame, original kept.
        Hint::Picture => {
            let gif = m.starts_with(b"GIF8");
            let animated = (gif || m.starts_with(b"RIFF")) && image::frames(path, cancel).await > 1;
            if gif && animated {
                if let Some(v) = video::probe(path, cancel).await {
                    return Kind::Video(v);
                }
            }
            picture(path, animated, cancel).await
        }
        Hint::Movie => match video::probe(path, cancel).await {
            Some(v) => Kind::Video(v),
            None => picture(path, false, cancel).await,
        },
        Hint::Tiff => {
            if raw::is_raw(path, cancel).await {
                return Kind::Raw;
            }
            picture(path, false, cancel).await
        }
        Hint::Unknown => {
            if raw::is_raw(path, cancel).await {
                return Kind::Raw;
            }
            match picture(path, false, cancel).await {
                Kind::Unknown => match video::probe(path, cancel).await {
                    Some(v) => Kind::Video(v),
                    None => Kind::Unknown,
                },
                k => k,
            }
        }
    }
}

async fn picture(path: &Path, animated: bool, cancel: &CancellationToken) -> Kind {
    match image::probe(path, cancel).await {
        Some(heif) => Kind::Image { heif, animated },
        None => Kind::Unknown,
    }
}

/// Checks a photo before it is published. A copied JPEG must be as long as the original; a
/// converted one must start and end like a complete JPEG (a truncated write fails here) and must not
/// carry an orientation other than "upright" (the pixels are already rotated).
pub fn check_photo(converted: &Path, original: &Path, copied: bool) -> Result<(), String> {
    use std::io::{Read, Seek, SeekFrom};
    let len = std::fs::metadata(converted)
        .map(|m| m.len())
        .map_err(|e| format!("foto convertita illeggibile: {e}"))?;
    if copied {
        let original_len = std::fs::metadata(original).map(|m| m.len()).unwrap_or(0);
        return if len == original_len && len > 0 {
            Ok(())
        } else {
            Err("copia della foto incompleta".into())
        };
    }
    let mut f = std::fs::File::open(converted).map_err(|e| e.to_string())?;
    let mut head = [0u8; 2];
    let mut tail = [0u8; 2];
    let complete = len >= 4
        && f.read_exact(&mut head).is_ok()
        && f.seek(SeekFrom::End(-2)).is_ok()
        && f.read_exact(&mut tail).is_ok()
        && head == [0xFF, 0xD8]
        && tail == [0xFF, 0xD9];
    if !complete {
        return Err("foto convertita incompleta".into());
    }
    if metadata::read(converted).orientation > 1 {
        return Err("foto convertita con orientamento sbagliato".into());
    }
    Ok(())
}

#[cfg(test)]
mod check_tests {
    use super::check_photo;

    #[test]
    fn photo_checks() {
        let dir = tempfile::tempdir().expect("tempdir");
        let good = dir.path().join("ok.jpg");
        std::fs::write(&good, [0xFF, 0xD8, 0x00, 0x00, 0xFF, 0xD9]).expect("write");
        assert!(check_photo(&good, &good, false).is_ok());
        let cut = dir.path().join("cut.jpg");
        std::fs::write(&cut, [0xFF, 0xD8, 0x00, 0x00, 0x12, 0x34]).expect("write");
        assert!(check_photo(&cut, &cut, false).is_err());
        let original = dir.path().join("orig.jpg");
        std::fs::write(&original, [1u8; 10]).expect("write");
        let copy = dir.path().join("copy.jpg");
        std::fs::write(&copy, [1u8; 9]).expect("write");
        assert!(check_photo(&copy, &original, true).is_err());
        std::fs::write(&copy, [1u8; 10]).expect("write");
        assert!(check_photo(&copy, &original, true).is_ok());
    }
}
