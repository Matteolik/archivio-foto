//! Capture date and orientation from EXIF: kamadak-exif for JPEG, HEIF, PNG and WebP; ExifTool for TIFF and
//! RAW, because kamadak-exif reads a whole TIFF into memory (a file bigger than the memory of the container
//! would kill the program) and does not know the RAW formats that are not TIFFs.

use super::process::{args, run};
use jiff::civil::DateTime;
use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, Default)]
pub struct ExifInfo {
    /// DateTimeOriginal, else DateTimeDigitized, else DateTime.
    pub taken: Option<DateTime>,
    /// SubSecTimeOriginal as milliseconds (first 3 digits, like 1.5.0).
    pub subsec_ms: u32,
    /// EXIF orientation (1 if absent).
    pub orientation: u32,
    /// Offset (e.g. `-04:00`) that goes with `taken`, in minutes: the time zone the photo was taken in.
    pub offset_minutes: Option<i32>,
    /// The first picture of the file is only a small preview of the real one, as in camera RAW files
    /// (known only from `read_tiff_or_raw`).
    pub starts_with_preview: bool,
}

/// `+02:00` / `-0400` / `Z` → minutes east of UTC.
pub fn parse_offset(s: &str) -> Option<i32> {
    let s = s.trim();
    if s == "Z" {
        return Some(0);
    }
    let (sign, rest) = match s.chars().next()? {
        '+' => (1, &s[1..]),
        '-' => (-1, &s[1..]),
        _ => return None,
    };
    let digits: String = rest.chars().filter(char::is_ascii_digit).collect();
    if digits.len() != 4 {
        return None;
    }
    let h: i32 = digits[..2].parse().ok()?;
    let m: i32 = digits[2..].parse().ok()?;
    (h <= 14 && m < 60).then_some(sign * (h * 60 + m))
}

/// Not the date of a picture: the clock of the camera was reset (first day of the epochs in use), or nonsense.
pub fn is_placeholder(date: DateTime) -> bool {
    date.year() < 1900
        || (matches!(date.year(), 1904 | 1970 | 1980) && date.month() == 1 && date.day() == 1)
}

/// The moment of a local capture time: in the time zone it was taken in if known, else in the NAS one.
pub fn instant(local: DateTime, offset_minutes: Option<i32>) -> Option<jiff::Timestamp> {
    match offset_minutes.and_then(|m| jiff::tz::Offset::from_seconds(m * 60).ok()) {
        Some(offset) => offset.to_timestamp(local).ok(),
        None => Some(
            jiff::tz::TimeZone::system()
                .to_zoned_datetime(local)
                .ok()?
                .timestamp(),
        ),
    }
}

fn ascii(field: &exif::Field) -> Option<String> {
    match &field.value {
        exif::Value::Ascii(v) => v
            .first()
            .map(|b| String::from_utf8_lossy(b).trim().to_string()),
        _ => None,
    }
}

fn parse_date(s: &str) -> Option<DateTime> {
    let s: String = s.chars().take(19).collect();
    DateTime::strptime("%Y:%m:%d %H:%M:%S", &s).ok()
}

fn millis(subsec: &str) -> u32 {
    let padded: String = format!("{subsec:0<3}").chars().take(3).collect();
    padded.parse().unwrap_or(0)
}

/// TIFF and camera RAW. Errors give an empty result.
pub async fn read_tiff_or_raw(path: &Path, cancel: &CancellationToken) -> ExifInfo {
    let a = args(
        [
            "-j",
            "-n",
            "-EXIF:DateTimeOriginal",
            "-EXIF:CreateDate",
            "-IFD0:ModifyDate",
            "-EXIF:SubSecTimeOriginal",
            "-EXIF:OffsetTimeOriginal",
            "-EXIF:OffsetTimeDigitized",
            "-EXIF:OffsetTime",
            "-IFD0:Orientation",
            "-IFD0:SubfileType",
            "-IFD0:DNGVersion",
        ]
        .map(OsString::from)
        .into_iter()
        .chain([path.into()]),
    );
    match run("exiftool", &a, false, cancel, Duration::from_secs(60)).await {
        Ok(out) => from_exiftool(&out.stdout),
        Err(_) => from_exiftool(b""),
    }
}

fn from_exiftool(json: &[u8]) -> ExifInfo {
    let parsed: serde_json::Value = serde_json::from_slice(json).unwrap_or_default();
    let field = |name: &str| &parsed[0][name];
    let text = |name: &str| match field(name) {
        serde_json::Value::String(s) => Some(s.trim().to_string()),
        serde_json::Value::Number(n) => Some(n.to_string()),
        _ => None,
    };
    let date = |name: &str, offset: &str| {
        let taken = text(name).and_then(|s| parse_date(&s))?;
        Some((taken, text(offset).and_then(|o| parse_offset(&o))))
    };
    let (taken, offset_minutes) = date("DateTimeOriginal", "OffsetTimeOriginal")
        .or_else(|| date("CreateDate", "OffsetTimeDigitized"))
        .or_else(|| date("ModifyDate", "OffsetTime"))
        .unzip();
    ExifInfo {
        taken,
        subsec_ms: text("SubSecTimeOriginal").map_or(0, |s| millis(&s)),
        orientation: field("Orientation").as_u64().unwrap_or(1) as u32,
        offset_minutes: offset_minutes.flatten(),
        starts_with_preview: field("SubfileType").as_u64().unwrap_or(0) & 1 == 1
            || !field("DNGVersion").is_null(),
    }
}

/// JPEG, HEIF, PNG, WebP. Never panics on malformed data (errors give an empty result).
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
    let text = |tag: exif::Tag| data.get_field(tag, exif::In::PRIMARY).and_then(ascii);
    let get = |date: exif::Tag, offset: exif::Tag| {
        let taken = text(date).and_then(|s| parse_date(&s))?;
        Some((taken, text(offset).and_then(|o| parse_offset(&o))))
    };
    let (taken, offset) = get(exif::Tag::DateTimeOriginal, exif::Tag::OffsetTimeOriginal)
        .or_else(|| get(exif::Tag::DateTimeDigitized, exif::Tag::OffsetTimeDigitized))
        .or_else(|| get(exif::Tag::DateTime, exif::Tag::OffsetTime))
        .unzip();
    info.taken = taken;
    info.offset_minutes = offset.flatten();
    if let Some(sub) = data
        .get_field(exif::Tag::SubSecTimeOriginal, exif::In::PRIMARY)
        .and_then(ascii)
    {
        info.subsec_ms = millis(&sub);
    }
    if let Some(o) = data
        .get_field(exif::Tag::Orientation, exif::In::PRIMARY)
        .and_then(|f| f.value.get_uint(0))
    {
        info.orientation = o;
    }
    info
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exiftool_fields() {
        let raw = r#"[{"SourceFile": "x", "DateTimeOriginal": "2026:08:02 08:00:00", "ModifyDate": "2026:09:01 00:00:00",
            "SubSecTimeOriginal": "04", "OffsetTimeOriginal": "-04:00", "Orientation": 6, "SubfileType": 1}]"#;
        let info = from_exiftool(raw.as_bytes());
        assert_eq!(info.taken, parse_date("2026:08:02 08:00:00"));
        assert_eq!((info.subsec_ms, info.orientation), (40, 6));
        assert_eq!(info.offset_minutes, Some(-240));
        assert!(info.starts_with_preview);
        assert!(from_exiftool(br#"[{"DNGVersion": "1 7 1 0"}]"#).starts_with_preview);
        let none = from_exiftool(b"not json");
        assert_eq!((none.taken, none.orientation), (None, 1));
        assert!(!none.starts_with_preview);
        assert_eq!(
            from_exiftool(br#"[{"SubSecTimeOriginal": 7}]"#).subsec_ms,
            700
        );
    }

    #[test]
    fn offsets() {
        assert_eq!(super::parse_offset("+02:00"), Some(120));
        assert_eq!(super::parse_offset("-04:00"), Some(-240));
        assert_eq!(super::parse_offset("-0930"), Some(-570));
        assert_eq!(super::parse_offset("Z"), Some(0));
        assert_eq!(super::parse_offset("02:00"), None);
        assert_eq!(super::parse_offset(""), None);
    }

    #[test]
    fn moments() {
        let local = parse_date("2026:08:02 10:00:00").expect("date");
        let at = |offset| instant(local, offset).map(|t| t.to_string());
        assert_eq!(at(Some(-240)).as_deref(), Some("2026-08-02T14:00:00Z"));
        assert_eq!(at(Some(120)).as_deref(), Some("2026-08-02T08:00:00Z"));
        assert!(at(None).is_some());
    }
}
