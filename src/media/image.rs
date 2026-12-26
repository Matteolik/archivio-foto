//! Photos through libvips (`vips`, `vipsheader`): HEIC/HEIF/AVIF, PNG, WebP, TIFF, GIF, BMP… → JPEG.
//!
//! libvips keeps EXIF (including GPS and dates) and the ICC profile when saving, flattens alpha on
//! the given background, and loads only the first frame of animations. For HEIF, libheif already
//! applies the container rotation and libvips resets the EXIF orientation to 1 (same result as 1.5.0).

use super::process::{args, run, run_ok, RunError};
use std::path::Path;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

const TIMEOUT: Duration = Duration::from_secs(600);

/// What libvips says about a picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Picture {
    /// HEIC/HEIF/AVIF: libheif already turns it upright.
    pub heif: bool,
    /// GIF or WebP: more than one frame means an animation, not several pictures.
    pub can_move: bool,
    /// Pictures in the file (frames, pages, a burst); only the first can be archived.
    pub frames: u32,
    pub tiff: bool,
}

/// `None` if libvips cannot read the file.
pub async fn probe(path: &Path, cancel: &CancellationToken) -> Option<Picture> {
    let a = args([std::ffi::OsString::from("-a"), path.into()]);
    let out = run("vipsheader", &a, false, cancel, Duration::from_secs(60))
        .await
        .ok()?;
    out.success
        .then(|| parse_header(&String::from_utf8_lossy(&out.stdout)))
}

fn parse_header(text: &str) -> Picture {
    let field = |name: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(name)?.strip_prefix(": "))
            .unwrap_or("")
    };
    let loader = field("vips-loader");
    Picture {
        heif: loader.starts_with("heif"),
        can_move: loader.starts_with("gif") || loader.starts_with("webp"),
        frames: field("n-pages").trim().parse().unwrap_or(1),
        tiff: loader.starts_with("tiff"),
    }
}

/// Without this option libvips carries on after a read error and fills the rest of the picture with
/// nothing: a damaged file would be archived as good and its original deleted.
fn strict(path: &Path) -> std::ffi::OsString {
    let mut s = path.as_os_str().to_os_string();
    s.push("[fail-on=truncated]");
    s
}

/// Converts any picture libvips can read to JPEG at `dst` (the temp file).
pub async fn to_jpeg(
    src: &Path,
    dst: &Path,
    quality: u8,
    heif: bool,
    orientation: u32,
    cancel: &CancellationToken,
) -> Result<(), RunError> {
    let q = quality.to_string();
    // Non-HEIF files with an EXIF rotation are rotated first (like Pillow's exif_transpose).
    let rotated = if !heif && (2..=8).contains(&orientation) {
        let tmp = dst.with_extension("rot.v");
        run_ok(
            "vips",
            &args([
                std::ffi::OsString::from("autorot"),
                strict(src),
                tmp.clone().into(),
            ]),
            cancel,
            TIMEOUT,
        )
        .await?;
        Some(tmp)
    } else {
        None
    };
    let input = match &rotated {
        Some(tmp) => tmp.clone().into_os_string(),
        None => strict(src),
    };
    let result = run_ok(
        "vips",
        &args([
            std::ffi::OsString::from("jpegsave"),
            input,
            dst.into(),
            "--Q".into(),
            q.into(),
            "--background".into(),
            "255".into(),
            // 4:2:0 chroma like Pillow in 1.5.0 (libvips turns it off at Q >= 90).
            "--subsample-mode".into(),
            "on".into(),
        ]),
        cancel,
        TIMEOUT,
    )
    .await;
    if let Some(tmp) = rotated {
        let _ = std::fs::remove_file(tmp);
    }
    result.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_fields() {
        let heic =
            "x: 4032x3024 uchar, 3 bands, srgb, heifload\nwidth: 4032\nvips-loader: heifload\n\
                    exif-ifd0-Model: iPhone (n-pages: 9)\nn-pages: 1\nheif-primary: 0\n";
        let picture = |heif, can_move, frames| Picture {
            heif,
            can_move,
            frames,
            tiff: false,
        };
        assert_eq!(parse_header(heic), picture(true, false, 1));
        assert_eq!(
            parse_header("vips-loader: webpload\nn-pages: 12\n"),
            picture(false, true, 12)
        );
        assert_eq!(
            parse_header("vips-loader: pngload\n"),
            picture(false, false, 1)
        );
        assert!(parse_header("vips-loader: tiffload\n").tiff);
    }
}
