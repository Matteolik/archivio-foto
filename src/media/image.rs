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

/// `Some(is_heif)` if libvips can read the file.
pub async fn probe(path: &Path, cancel: &CancellationToken) -> Option<bool> {
    let out = run(
        "vipsheader",
        &args([
            std::ffi::OsString::from("-f"),
            "vips-loader".into(),
            path.into(),
        ]),
        false,
        cancel,
        Duration::from_secs(60),
    )
    .await
    .ok()?;
    if !out.success {
        return None;
    }
    let loader = String::from_utf8_lossy(&out.stdout);
    Some(loader.trim().starts_with("heif"))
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
                src.into(),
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
    let input = rotated.as_deref().unwrap_or(src);
    let result = run_ok(
        "vips",
        &args([
            std::ffi::OsString::from("jpegsave"),
            input.into(),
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
