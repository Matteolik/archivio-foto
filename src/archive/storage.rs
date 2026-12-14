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

/// Flushes a directory entry (after a rename).
pub fn sync_dir(path: &Path) {
    if let Ok(d) = std::fs::File::open(path) {
        let _ = d.sync_all();
    }
}

/// Publishes `temp` as `final_path` without ever overwriting an existing file.
/// Uses a hard link + unlink so an existing destination makes it fail instead of being replaced.
pub fn publish_no_overwrite(temp: &Path, final_path: &Path) -> std::io::Result<()> {
    sync_file(temp)?;
    match std::fs::hard_link(temp, final_path) {
        Ok(()) => std::fs::remove_file(temp)?,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Err(e),
        Err(_) => {
            // Filesystems without hard links: check, then rename (single worker, so no race).
            if final_path.exists() {
                return Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists));
            }
            std::fs::rename(temp, final_path)?;
        }
    }
    if let Some(parent) = final_path.parent() {
        sync_dir(parent);
    }
    Ok(())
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
