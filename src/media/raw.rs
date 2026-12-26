//! Camera RAW, DNG and Apple ProRAW: developed with LibRaw (`dcraw_emu`, camera white balance,
//! sRGB, 8 bit, like rawpy's defaults in 1.5.0), saved as JPEG by libvips, then the essential EXIF
//! (make, model, dates, exposure, GPS; no MakerNote; orientation 1) is copied with ExifTool.

use super::process::{args, run, run_ok, RunError};
use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

const TIMEOUT: Duration = Duration::from_secs(600);

/// True if LibRaw recognises the file.
pub async fn is_raw(path: &Path, cancel: &CancellationToken) -> bool {
    match run(
        "raw-identify",
        &args([path]),
        false,
        cancel,
        Duration::from_secs(60),
    )
    .await
    {
        Ok(out) => {
            let text = String::from_utf8_lossy(&out.stdout);
            out.success && text.contains(" is a ") && !text.contains("Cannot decode")
        }
        Err(_) => false,
    }
}

/// A TIFF-based file LibRaw cannot develop, but that is a RAW all the same: a DNG, or a file whose first
/// picture says it is only a reduced copy of another. libvips would open that small preview.
pub async fn starts_with_preview(path: &Path, cancel: &CancellationToken) -> bool {
    let a = args([
        OsString::from("-j"),
        "-n".into(),
        "-IFD0:SubfileType".into(),
        "-IFD0:DNGVersion".into(),
        path.into(),
    ]);
    let Ok(out) = run("exiftool", &a, false, cancel, Duration::from_secs(60)).await else {
        return false;
    };
    let info: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
    let reduced = info[0]["SubfileType"].as_u64().unwrap_or(0) & 1 == 1;
    reduced || !info[0]["DNGVersion"].is_null()
}

pub async fn to_jpeg(
    src: &Path,
    dst: &Path,
    quality: u8,
    cancel: &CancellationToken,
) -> Result<(), RunError> {
    let tiff = dst.with_extension("raw.tiff");
    let developed = run_ok(
        "dcraw_emu",
        &args([
            OsString::from("-w"),
            "-o".into(),
            "1".into(),
            "-T".into(),
            "-Z".into(),
            tiff.clone().into(),
            src.into(),
        ]),
        cancel,
        TIMEOUT,
    )
    .await;
    if let Err(e) = developed {
        let _ = std::fs::remove_file(&tiff);
        return Err(e);
    }
    let saved = run_ok(
        "vips",
        &args([
            OsString::from("jpegsave"),
            tiff.clone().into(),
            dst.into(),
            "--Q".into(),
            quality.to_string().into(),
            "--subsample-mode".into(),
            "on".into(),
            // LibRaw's TIFF carries an approximate sRGB profile: the JPEG stays untagged sRGB like 1.5.0.
            "--keep".into(),
            "none".into(),
        ]),
        cancel,
        TIMEOUT,
    )
    .await;
    let _ = std::fs::remove_file(&tiff);
    saved?;
    // Metadata copy is best effort: the photo itself is already safe.
    let copied = run(
        "exiftool",
        &args([
            OsString::from("-q"),
            "-q".into(),
            "-overwrite_original".into(),
            "-TagsFromFile".into(),
            src.into(),
            "-IFD0:Make".into(),
            "-IFD0:Model".into(),
            "-IFD0:Software".into(),
            "-IFD0:ModifyDate".into(),
            "-IFD0:Artist".into(),
            "-IFD0:Copyright".into(),
            "-ExifIFD:all".into(),
            "-GPS:all".into(),
            "--MakerNotes".into(),
            "-IFD0:Orientation#=1".into(),
            dst.into(),
        ]),
        true,
        cancel,
        Duration::from_secs(120),
    )
    .await;
    match copied {
        Ok(out) if !out.success => {
            tracing::warn!(stderr = %out.stderr.trim(), "exiftool could not copy RAW metadata")
        }
        Err(e) => tracing::warn!(error = %e, "exiftool could not copy RAW metadata"),
        _ => {}
    }
    Ok(())
}
