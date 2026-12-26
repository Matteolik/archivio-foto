//! Folder and file naming rules (identical to version 1.5.0).

use regex::Regex;
use std::path::Path;
use std::sync::OnceLock;
use unicode_normalization::UnicodeNormalization;

const FORBIDDEN: &[char] = &['/', '\\', ':', '*', '?', '"', '<', '>', '|'];
const MAX_NAME_CHARS: usize = 80;
/// File systems allow 255 bytes: room for ` (2)`, `_0001.jpg` and the folder of the originals.
const MAX_NAME_BYTES: usize = 230;

fn is_windows_reserved(upper: &str) -> bool {
    matches!(upper, "CON" | "PRN" | "AUX" | "NUL")
        || ((upper.starts_with("COM") || upper.starts_with("LPT"))
            && upper.len() == 4
            && matches!(upper.as_bytes()[3], b'1'..=b'9'))
}

fn whitespace() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\s+").expect("static regex"))
}

/// NFC string.
pub fn nfc(s: &str) -> String {
    s.nfc().collect()
}

/// Unicode full case folding (same as Python's `str.casefold()`).
pub fn casefold(s: &str) -> String {
    caseless::default_case_fold_str(s)
}

/// Validates and normalises a folder name. `None` if it is not acceptable.
pub fn clean_name(raw: &str) -> Option<String> {
    let s = nfc(raw);
    let s = whitespace().replace_all(&s, " ");
    let s = s.trim().trim_end_matches('.').trim().to_string();
    if s.is_empty()
        || s.chars().count() > MAX_NAME_CHARS
        || s.len() > MAX_NAME_BYTES
        || s.starts_with('.')
    {
        return None;
    }
    if s.chars().any(|c| FORBIDDEN.contains(&c) || (c as u32) < 32) {
        return None;
    }
    let first = s.split('.').next().unwrap_or("").trim().to_uppercase();
    if is_windows_reserved(&first) {
        return None;
    }
    Some(s)
}

/// Real name of an existing folder, ignoring case. `None` if there is none.
pub fn find_folder(photos_dir: &Path, name: &str) -> Option<String> {
    if photos_dir.join(name).is_dir() {
        return Some(name.to_string());
    }
    let wanted = casefold(name);
    let entries = std::fs::read_dir(photos_dir).ok()?;
    for entry in entries.flatten() {
        let Some(file_name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if casefold(&nfc(&file_name)) == wanted && entry.path().is_dir() {
            return Some(file_name);
        }
    }
    None
}

/// Folder contents: (highest `<name>_NNN.jpg/.mp4` number, number of files). `None` if missing.
pub fn folder_contents(photos_dir: &Path, name: &str) -> Option<(u64, u64)> {
    let folder = photos_dir.join(name);
    if !folder.is_dir() {
        return None;
    }
    let pattern = format!(r"(?i)^{}_([0-9]+)\.(jpe?g|mp4)$", regex::escape(&nfc(name)));
    let re = Regex::new(&pattern).ok()?;
    let mut highest = 0u64;
    let mut count = 0u64;
    for entry in std::fs::read_dir(&folder).ok()?.flatten() {
        let Some(file_name) = entry.file_name().to_str().map(nfc) else {
            continue;
        };
        if file_name.starts_with('.') || file_name.ends_with(".parziale") {
            continue;
        }
        count += 1;
        if let Some(n) = re
            .captures(&file_name)
            .and_then(|c| c.get(1))
            .and_then(|m| m.as_str().parse::<u64>().ok())
        {
            highest = highest.max(n);
        }
    }
    Some((highest, count))
}

/// First free name for a new archive with the same name: `<name> (2)`, `<name> (3)`, …
pub fn free_name(photos_dir: &Path, name: &str) -> String {
    let mut i = 2u32;
    loop {
        let suffix = format!(" ({i})");
        let keep = MAX_NAME_CHARS.saturating_sub(suffix.chars().count());
        let base: String = name.chars().take(keep).collect();
        let candidate = format!("{}{}", base.trim_end(), suffix);
        if find_folder(photos_dir, &candidate).is_none() {
            return candidate;
        }
        i += 1;
    }
}

/// `<name>_007.jpg` with at least 3 digits.
pub fn archive_file_name(name: &str, number: u64, digits: usize, extension: &str) -> String {
    format!("{name}_{number:0digits$}.{extension}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_cleaned_like_python() {
        assert_eq!(
            clean_name("  Budapest   2026.. ").as_deref(),
            Some("Budapest 2026")
        );
        assert_eq!(clean_name("Cafe\u{301}").as_deref(), Some("Café"));
        assert!(clean_name("").is_none());
        assert!(clean_name(".nascosta").is_none());
        assert!(clean_name("a/b").is_none());
        assert!(clean_name("a:b").is_none());
        assert!(clean_name("tab\there").is_some()); // whitespace is collapsed first
        assert!(clean_name("CON").is_none());
        assert!(clean_name("nul.txt").is_none());
        assert!(clean_name("com3").is_none());
        assert!(clean_name("COM0").is_some());
        assert!(clean_name("Console").is_some());
        assert!(clean_name(&"x".repeat(80)).is_some());
        assert!(clean_name(&"x".repeat(81)).is_none());
        assert!(clean_name(&"è".repeat(80)).is_some());
        // 80 characters can still be too many bytes for a file name.
        assert!(clean_name(&"😀".repeat(50)).is_some());
        assert!(clean_name(&"😀".repeat(80)).is_none());
    }

    #[test]
    fn casefold_matches_python() {
        assert_eq!(casefold("Straße"), "strasse");
        assert_eq!(casefold("BUDAPEST"), "budapest");
    }

    #[test]
    fn folders_numbers_and_free_names() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        std::fs::create_dir(root.join("Budapest")).expect("mkdir");
        for f in [
            "Budapest_001.jpg",
            "Budapest_012.MP4",
            "altro.jpg",
            ".nascosto",
            "x.parziale",
        ] {
            std::fs::write(root.join("Budapest").join(f), b"x").expect("write");
        }
        assert_eq!(find_folder(root, "budapest").as_deref(), Some("Budapest"));
        assert_eq!(find_folder(root, "Praga"), None);
        assert_eq!(folder_contents(root, "Budapest"), Some((12, 3)));
        assert_eq!(free_name(root, "Budapest"), "Budapest (2)");
        std::fs::create_dir(root.join("budapest (2)")).expect("mkdir");
        assert_eq!(free_name(root, "Budapest"), "Budapest (3)");
        let long = "y".repeat(80);
        assert_eq!(free_name(root, &long).chars().count(), 80);
        assert_eq!(archive_file_name("Roma", 7, 3, "jpg"), "Roma_007.jpg");
        assert_eq!(archive_file_name("Roma", 1234, 4, "mp4"), "Roma_1234.mp4");
    }
}
