//! Originals kept on the NAS for a while. Nothing received is deleted at once: what was archived, or was
//! already there, waits in `originali/`; what was not archived waits in `non-archiviati/`. One folder per
//! upload. Only this module deletes them: by age and, for the archived ones, when they take too much space.

use super::storage::rename_no_replace;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Longest file name on the NAS file systems, in bytes.
const MAX_NAME: usize = 255;

/// Moves an original into `folder` (same file system: a rename, no copy) under `name` made safe and unique.
pub fn keep(src: &Path, folder: &Path, name: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(folder)?;
    let safe: String = name
        .chars()
        .map(|c| {
            if c == '/' || c == '\\' || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let safe = safe.trim_start_matches('.').trim();
    let base = if safe.is_empty() { "file" } else { safe };
    let (stem, ext) = match base.rfind('.') {
        Some(i) if i > 0 && base.len() - i <= 20 => base.split_at(i),
        _ => (base, ""),
    };
    // Room for the extension and " (999)".
    let stem = cut(stem, MAX_NAME - ext.len() - 6);
    for k in 1..1000u32 {
        let name = if k == 1 {
            format!("{stem}{ext}")
        } else {
            format!("{stem} ({k}){ext}")
        };
        let dst = folder.join(name);
        match rename_no_replace(src, &dst) {
            Ok(()) => return Ok(dst),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::ErrorKind::AlreadyExists.into())
}

/// The start of `s`, at most `bytes` long, without splitting a character.
fn cut(s: &str, bytes: usize) -> &str {
    let mut end = bytes.min(s.len());
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// The folders in `dir`, with the time of their last change, latest first.
fn uploads(dir: &Path) -> Vec<(SystemTime, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<_> = entries
        .flatten()
        .filter_map(|e| {
            let m = e.metadata().ok().filter(|m| m.is_dir())?;
            Some((m.modified().ok()?, e.path()))
        })
        .collect();
    found.sort_by(|a, b| b.cmp(a));
    found
}

fn delete(folder: &Path, reason: &str) {
    match std::fs::remove_dir_all(folder) {
        Ok(()) => tracing::info!(folder = %folder.display(), reason, "kept originals deleted"),
        Err(e) => {
            tracing::warn!(folder = %folder.display(), error = %e, "could not delete kept originals")
        }
    }
}

/// Deletes the uploads in `dir` kept for more than `days`.
pub fn expire(dir: &Path, days: u32) {
    let limit = Duration::from_secs(u64::from(days) * 86_400);
    for (when, folder) in uploads(dir) {
        if when.elapsed().is_ok_and(|age| age > limit) {
            delete(&folder, "expired");
        }
    }
}

/// Archived originals take at most a tenth of the disk and give way when less than a tenth is free; the
/// oldest uploads go first. The latest one stays even if it is bigger, as long as there is room.
pub fn trim(dir: &Path, total: u64, free: u64) {
    if total == 0 {
        return; // size of the disk unknown
    }
    let uploads: Vec<(PathBuf, u64)> = uploads(dir)
        .into_iter()
        .map(|(_, folder)| {
            let files = std::fs::read_dir(&folder).into_iter().flatten().flatten();
            let size = files.filter_map(|f| f.metadata().ok()).map(|m| m.len());
            let size = size.sum();
            (folder, size)
        })
        .collect();
    let used: u64 = uploads.iter().map(|(_, size)| size).sum();
    let tenth = total / 10;
    let missing = tenth.saturating_sub(free);
    let allowed = tenth.min(used.saturating_sub(missing));
    let mut sum = 0;
    for (i, (folder, size)) in uploads.iter().enumerate() {
        sum += size;
        let latest_with_room = i == 0 && missing == 0;
        if sum > allowed && !latest_with_room {
            delete(folder, "space");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Uploads of 40, 30 and 20 bytes, from the oldest to the latest.
    fn three_uploads() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        for (name, size, days) in [("a", 40, 20), ("b", 30, 10), ("c", 20, 1)] {
            let folder = dir.path().join(name);
            std::fs::create_dir(&folder).expect("mkdir");
            std::fs::write(folder.join("x"), vec![0u8; size]).expect("write");
            let when = SystemTime::now() - Duration::from_secs(days * 86_400);
            std::fs::File::open(&folder)
                .and_then(|d| d.set_modified(when))
                .expect("mtime");
        }
        dir
    }

    fn left(dir: &Path) -> String {
        let mut v: Vec<String> = std::fs::read_dir(dir)
            .expect("dir")
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        v.sort();
        v.concat()
    }

    #[test]
    fn uploads_go_after_their_days() {
        let dir = three_uploads();
        expire(dir.path(), 15);
        assert_eq!(left(dir.path()), "bc");
        expire(dir.path(), 0);
        assert_eq!(left(dir.path()), "");
        expire(&dir.path().join("missing"), 1);
    }

    #[test]
    fn archived_originals_never_crowd_the_disk() {
        for (total, free, expected, why) in [
            (1000, 500, "abc", "90 bytes are less than a tenth"),
            (600, 300, "bc", "only 60 allowed: the oldest goes"),
            (100, 50, "c", "the latest stays even if bigger than a tenth"),
            (1000, 30, "c", "70 short of a tenth free: 70 bytes go"),
            (1000, 0, "", "no room at all"),
            (0, 0, "abc", "size of the disk unknown: nothing goes"),
        ] {
            let dir = three_uploads();
            trim(dir.path(), total, free);
            assert_eq!(left(dir.path()), expected, "{why}");
        }
    }

    #[test]
    fn kept_originals_get_safe_unique_names() {
        let dir = tempfile::tempdir().expect("tempdir");
        let kept = dir.path().join("non-archiviati").join("x");
        let long = format!("{}.HEIC", "è".repeat(200)); // 400 bytes: too long for a file name
        for (content, name) in [("1", "../IMG_1.HEIC"), ("2", "../IMG_1.HEIC"), ("3", &long)] {
            let src = dir.path().join("0001");
            std::fs::write(&src, content).expect("write");
            let dst = keep(&src, &kept, name).expect("keep");
            assert_eq!(std::fs::read(&dst).expect("read"), content.as_bytes());
            let got = dst.file_name().and_then(|n| n.to_str()).unwrap_or("");
            match content {
                "1" => assert_eq!(got, "_IMG_1.HEIC"),
                "2" => assert_eq!(got, "_IMG_1 (2).HEIC"),
                _ => assert!(
                    got.len() <= MAX_NAME && got.starts_with("èèè") && got.ends_with(".HEIC"),
                    "{got}"
                ),
            }
        }
    }
}
