//! Duplicate detection: SHA-256 of the received original, per archive.
//!
//! A file is a duplicate only if its archived twin still exists. Archives created before
//! fingerprints existed learn their JPEGs once (JPEGs are byte-identical copies of the original;
//! photos born HEIC and videos cannot be recognised because the original is gone).

use crate::persistence::Db;
use std::collections::HashMap;
use std::path::Path;

pub struct Index {
    pub map: HashMap<String, String>,
}

impl Index {
    pub fn load(db: &Db, archive: &str) -> Self {
        Self {
            map: db.fingerprints(archive).unwrap_or_default(),
        }
    }

    /// Already archived in this folder (and the file is still there)?
    pub fn is_duplicate(&self, folder: &Path, sha256: &str) -> bool {
        self.map
            .get(sha256)
            .is_some_and(|file| folder.join(file).exists())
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
        let known: std::collections::HashSet<&String> = self.map.values().collect();
        let mut todo: Vec<String> = std::fs::read_dir(folder)
            .map(|rd| {
                rd.flatten()
                    .filter_map(|e| e.file_name().to_str().map(str::to_string))
                    .filter(|n| {
                        let lower = n.to_lowercase();
                        !n.starts_with('.')
                            && !known.contains(n)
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
        for (i, name) in todo.iter().enumerate() {
            progress(i + 1, total);
            let path = folder.join(name);
            if !path.is_file() {
                continue;
            }
            if let Ok(h) = super::storage::sha256_file(&path) {
                learned.push((h, name.clone()));
            }
        }
        for (h, name) in &learned {
            self.map.entry(h.clone()).or_insert_with(|| name.clone());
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
