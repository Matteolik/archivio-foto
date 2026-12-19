//! Capture date and orientation from EXIF (kamadak-exif reads JPEG, HEIF, PNG, WebP and TIFF-based RAW).

use jiff::civil::DateTime;
use std::path::Path;

#[derive(Debug, Clone, Copy, Default)]
pub struct ExifInfo {
    /// DateTimeOriginal, else DateTimeDigitized, else DateTime.
    pub taken: Option<DateTime>,
    /// SubSecTimeOriginal as milliseconds (first 3 digits, like 1.5.0).
    pub subsec_ms: u32,
    /// EXIF orientation (1 if absent).
    pub orientation: u32,
    /// OffsetTimeOriginal (e.g. `-04:00`) in minutes: the time zone the photo was taken in.
    pub offset_minutes: Option<i32>,
}

/// `+02:00` / `-0400` → minutes east of UTC.
pub fn parse_offset(s: &str) -> Option<i32> {
    let s = s.trim();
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
    info.offset_minutes = data
        .get_field(exif::Tag::OffsetTimeOriginal, exif::In::PRIMARY)
        .and_then(ascii)
        .and_then(|o| parse_offset(&o));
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

#[cfg(test)]
mod tests {
    #[test]
    fn offsets() {
        assert_eq!(super::parse_offset("+02:00"), Some(120));
        assert_eq!(super::parse_offset("-04:00"), Some(-240));
        assert_eq!(super::parse_offset("-0930"), Some(-570));
        assert_eq!(super::parse_offset("02:00"), None);
        assert_eq!(super::parse_offset(""), None);
    }
}
