//! Duplicate detection: SHA-256 of the received original, per archive.
//!
//! A photo is a duplicate only if the file made from it is still in the folder. Its name is not enough:
//! once a file is deleted, the same name can go to another photo, so the content is compared too.
//! Archives created before fingerprints existed learn their JPEGs once (JPEGs are byte-identical copies
//! of the original; photos born HEIC and videos cannot be recognised because the original is gone).

use super::storage::sha256_file;
use crate::persistence::{Db, Fingerprint};
use std::collections::{HashMap, HashSet};
use std::path::Path;

pub struct Index {
    by_original: HashMap<String, Fingerprint>,
}

impl Index {
    pub fn load(db: &Db, archive: &str) -> Self {
        Self::new(db.fingerprints(archive).unwrap_or_default())
    }

    fn new(files: Vec<Fingerprint>) -> Self {
        Self {
            by_original: files.into_iter().map(|f| (f.sha256.clone(), f)).collect(),
        }
    }

    /// Name of the archived file made from the original with this SHA-256, if it is still there.
    /// Blocking (reads the archived file).
    pub fn twin(&self, folder: &Path, sha256: &str) -> Option<&str> {
        let f = self.by_original.get(sha256)?;
        let path = folder.join(&f.file_name);
        let there = match &f.file_sha256 {
            Some(content) => sha256_file(&path).is_ok_and(|now| now == *content),
            // Archived before 2.0.7: only the name is known (`Db::drop_ambiguous_fingerprints`).
            None => path.is_file(),
        };
        there.then_some(f.file_name.as_str())
    }

    /// Registers the JPEGs already in the folder that have no fingerprint yet.
    /// Blocking (reads files): call from a blocking thread.
    pub fn learn_existing(
        &mut self,
        db: &Db,
        folder: &Path,
        archive: &str,
        progress: &dyn Fn(usize, usize),
    ) {
        let known: HashSet<&str> = self
            .by_original
            .values()
            .map(|f| f.file_name.as_str())
            .collect();
        let mut todo: Vec<String> = std::fs::read_dir(folder)
            .map(|rd| {
                rd.flatten()
                    .filter_map(|e| e.file_name().to_str().map(str::to_string))
                    .filter(|n| {
                        let lower = n.to_lowercase();
                        !n.starts_with('.')
                            && !known.contains(n.as_str())
                            && (lower.ends_with(".jpg") || lower.ends_with(".jpeg"))
                    })
                    .collect()
            })
            .unwrap_or_default();
        if todo.is_empty() {
            return;
        }
        todo.sort();
        let total = todo.len();
        let mut learned = Vec::new();
        for (i, name) in todo.into_iter().enumerate() {
            progress(i + 1, total);
            let path = folder.join(&name);
            if !path.is_file() {
                continue;
            }
            if let Ok(content) = sha256_file(&path) {
                learned.push(Fingerprint {
                    sha256: content.clone(),
                    file_name: name,
                    file_sha256: Some(content),
                });
            }
        }
        for f in &learned {
            self.by_original
                .entry(f.sha256.clone())
                .or_insert_with(|| f.clone());
        }
        if let Err(e) = db.learn_fingerprints(archive, &learned) {
            tracing::warn!(error = %e, "could not save learned fingerprints");
        }
        tracing::info!(
            archive,
            files = learned.len(),
            "learned fingerprints of existing files"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_twin_is_the_same_file_not_just_the_same_name() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = |n: &str| dir.path().join(n);
        let print = |original: &str, name: &str, content: Option<String>| Fingerprint {
            sha256: original.into(),
            file_name: name.into(),
            file_sha256: content,
        };
        std::fs::write(file("R_001.jpg"), b"one").expect("write");
        std::fs::write(file("R_002.jpg"), b"two").expect("write");
        let hash = |n: &str| sha256_file(&file(n)).ok();
        let index = Index::new(vec![
            print("a", "R_001.jpg", hash("R_001.jpg")),
            print("b", "R_002.jpg", hash("R_001.jpg")), // its file was replaced by another
            print("c", "R_003.jpg", hash("R_001.jpg")), // its file was deleted
            print("d", "R_002.jpg", None),              // archived by an older version
            print("e", "R_003.jpg", None),
        ]);
        let twins: Vec<Option<&str>> = ["a", "b", "c", "d", "e", "z"]
            .iter()
            .map(|s| index.twin(dir.path(), s))
            .collect();
        assert_eq!(
            twins,
            [Some("R_001.jpg"), None, None, Some("R_002.jpg"), None, None]
        );
    }
}
