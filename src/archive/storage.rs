//! Filesystem helpers: free space, ownership, hashing, safe publishing.

use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::Path;

/// Free bytes available to unprivileged users (same as Python's `shutil.disk_usage().free`).
#[allow(clippy::unnecessary_cast)] // field types differ between platforms
pub fn free_bytes(path: &Path) -> u64 {
    match nix::sys::statvfs::statvfs(path) {
        Ok(s) => (s.blocks_available() as u64).saturating_mul(s.fragment_size() as u64),
        Err(_) => 0,
    }
}

/// (uid, gid) of a path.
pub fn owner_of(path: &Path) -> Option<(u32, u32)> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).ok().map(|m| (m.uid(), m.gid()))
}

/// New files take the owner of the photos folder, so they can be managed over SMB.
pub fn give_owner(path: &Path, owner: Option<(u32, u32)>) {
    if let Some((uid, gid)) = owner {
        if nix::unistd::geteuid().is_root() {
            if let Err(e) = std::os::unix::fs::chown(path, Some(uid), Some(gid)) {
                tracing::warn!(path = %path.display(), error = %e, "chown failed");
            }
        }
    }
}

/// SHA-256 of a file, streamed in 1 MiB blocks.
pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Flushes a file to disk.
pub fn sync_file(path: &Path) -> std::io::Result<()> {
    std::fs::File::open(path)?.sync_all()
}

/// Flushes a directory entry (after a link or rename).
pub fn sync_dir(path: &Path) -> std::io::Result<()> {
    std::fs::File::open(path)?.sync_all()
}

/// Renames `from` to `to`, failing if `to` exists (atomic `RENAME_NOREPLACE`, no check-then-rename race).
pub fn rename_no_replace(from: &Path, to: &Path) -> std::io::Result<()> {
    use nix::fcntl::{renameat2, RenameFlags, AT_FDCWD};
    renameat2(AT_FDCWD, from, AT_FDCWD, to, RenameFlags::RENAME_NOREPLACE)
        .map_err(|e| std::io::Error::from_raw_os_error(e as i32))
}

/// Publishes `temp` as `final_path` without ever overwriting an existing file.
/// Uses a hard link + unlink so an existing destination makes it fail instead of being replaced.
pub fn publish_no_overwrite(temp: &Path, final_path: &Path) -> std::io::Result<()> {
    sync_file(temp)?;
    match std::fs::hard_link(temp, final_path) {
        Ok(()) => std::fs::remove_file(temp)?,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Err(e),
        // Filesystems without hard links: atomic rename that refuses an existing destination.
        Err(_) => rename_no_replace(temp, final_path)?,
    }
    if let Some(parent) = final_path.parent() {
        if let Err(e) = sync_dir(parent) {
            // The file is published; only its durability after a power cut is in doubt.
            tracing::warn!(folder = %parent.display(), error = %e, "folder sync failed");
        }
    }
    Ok(())
}

/// Moves an original that was not archived into `kept_dir` (same filesystem: a rename, no copy),
/// under its original name made safe; never overwrites. Returns the new path.
pub fn keep_original(
    src: &Path,
    kept_dir: &Path,
    original_name: &str,
) -> std::io::Result<std::path::PathBuf> {
    std::fs::create_dir_all(kept_dir)?;
    let safe: String = original_name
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
        Some(i) if i > 0 => (&base[..i], &base[i..]),
        _ => (base, ""),
    };
    for k in 1..1000u32 {
        let name = if k == 1 {
            format!("{stem}{ext}")
        } else {
            format!("{stem} ({k}){ext}")
        };
        let dst = kept_dir.join(name);
        match rename_no_replace(src, &dst) {
            Ok(()) => {
                let _ = sync_dir(kept_dir);
                return Ok(dst);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists))
}

/// True if `path` is inside `root` (no symlink escapes). Both must exist.
pub fn is_within(root: &Path, path: &Path) -> bool {
    match (root.canonicalize(), path.canonicalize()) {
        (Ok(r), Ok(p)) => p.starts_with(r),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publish_never_overwrites() {
        let dir = tempfile::tempdir().expect("tempdir");
        let a = dir.path().join("a.parziale");
        let b = dir.path().join("b.jpg");
        std::fs::write(&a, b"new").expect("write");
        std::fs::write(&b, b"old").expect("write");
        assert!(publish_no_overwrite(&a, &b).is_err());
        assert_eq!(std::fs::read(&b).expect("read"), b"old");
        std::fs::remove_file(&b).expect("rm");
        publish_no_overwrite(&a, &b).expect("publish");
        assert_eq!(std::fs::read(&b).expect("read"), b"new");
        assert!(!a.exists());
    }

    #[test]
    fn rename_never_overwrites() {
        let dir = tempfile::tempdir().expect("tempdir");
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        std::fs::write(&a, b"new").expect("write");
        std::fs::write(&b, b"old").expect("write");
        let e = rename_no_replace(&a, &b).expect_err("must refuse");
        assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&b).expect("read"), b"old");
        assert!(a.exists());
    }

    #[test]
    fn kept_originals_get_safe_unique_names() {
        let dir = tempfile::tempdir().expect("tempdir");
        let kept = dir.path().join("non-archiviati").join("x");
        for content in [b"1", b"2"] {
            let src = dir.path().join("0001");
            std::fs::write(&src, content).expect("write");
            keep_original(&src, &kept, "../IMG_1.HEIC").expect("keep");
        }
        assert_eq!(
            std::fs::read(kept.join("_IMG_1.HEIC")).expect("first"),
            b"1"
        );
        assert_eq!(
            std::fs::read(kept.join("_IMG_1 (2).HEIC")).expect("second"),
            b"2"
        );
    }

    #[test]
    fn sha256_is_hex() {
        let dir = tempfile::tempdir().expect("tempdir");
        let a = dir.path().join("a");
        std::fs::write(&a, b"abc").expect("write");
        assert_eq!(
            sha256_file(&a).expect("hash"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
