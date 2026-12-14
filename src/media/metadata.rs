//! Capture date and orientation from EXIF (kamadak-exif reads JPEG, HEIF, PNG, WebP and TIFF-based RAW).

use chrono::NaiveDateTime;
use std::path::Path;

#[derive(Debug, Clone, Copy, Default)]
pub struct ExifInfo {
    /// DateTimeOriginal, else DateTimeDigitized, else DateTime.
    pub taken: Option<NaiveDateTime>,
    /// SubSecTimeOriginal as milliseconds (first 3 digits, like 1.5.0).
    pub subsec_ms: u32,
    /// EXIF orientation (1 if absent).
    pub orientation: u32,
}

fn ascii(field: &exif::Field) -> Option<String> {
    match &field.value {
        exif::Value::Ascii(v) => v
            .first()
            .map(|b| String::from_utf8_lossy(b).trim().to_string()),
        _ => None,
    }
}

fn parse_date(s: &str) -> Option<NaiveDateTime> {
    let s: String = s.chars().take(19).collect();
    NaiveDateTime::parse_from_str(&s, "%Y:%m:%d %H:%M:%S").ok()
}

/// Reads EXIF; never panics on malformed data (errors give an empty result).
pub fn read(path: &Path) -> ExifInfo {
    let mut info = ExifInfo {
        orientation: 1,
        ..Default::default()
    };
    let Ok(file) = std::fs::File::open(path) else {
        return info;
    };
    let mut reader = std::io::BufReader::new(file);
    let Ok(data) = exif::Reader::new().read_from_container(&mut reader) else {
        return info;
    };
    let get = |tag: exif::Tag| {
        data.get_field(tag, exif::In::PRIMARY)
            .and_then(ascii)
            .and_then(|s| parse_date(&s))
    };
    info.taken = get(exif::Tag::DateTimeOriginal)
        .or_else(|| get(exif::Tag::DateTimeDigitized))
        .or_else(|| get(exif::Tag::DateTime));
    if let Some(sub) = data
        .get_field(exif::Tag::SubSecTimeOriginal, exif::In::PRIMARY)
        .and_then(ascii)
    {
        let padded: String = format!("{sub:0<3}").chars().take(3).collect();
        info.subsec_ms = padded.parse().unwrap_or(0);
    }
    if let Some(o) = data
        .get_field(exif::Tag::Orientation, exif::In::PRIMARY)
        .and_then(|f| f.value.get_uint(0))
    {
        info.orientation = o;
    }
    info
}
