//! Videos: analysed with `ffprobe` (JSON), archived as MP4 H.264 + AAC compatible with everything.
//!
//! Order of preference (quality and metadata before speed):
//! 1. remux without re-encoding when the video already matches the archive profile;
//! 2. hardware encoding (Intel Quick Sync / VAAPI) when enabled and available;
//! 3. software encoding with exactly the 1.5.0 settings (x264 CRF 20 veryfast, tone mapping for HDR).

use super::process::{self, args, RunError};
use crate::config::{Acceleration, Config};
use chrono::{DateTime, Local, NaiveDateTime, Utc};
use serde_json::Value;
use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;
use tokio::io::AsyncBufReadExt;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Default)]
pub struct VideoInfo {
    pub codec: String,
    pub profile: String,
    pub pix_fmt: String,
    pub width: u32,
    pub height: u32,
    pub primaries: String,
    pub hdr: bool,
    pub duration: f64,
    /// Capture time in local time (like EXIF on photos).
    pub taken: Option<NaiveDateTime>,
    pub audio_codec: Option<String>,
    pub audio_channels: u32,
}

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or("").to_string()
}

fn parse_info(json: &Value) -> Option<VideoInfo> {
    let streams = json.get("streams")?.as_array()?;
    let video = streams.iter().find(|st| {
        st.get("codec_type").and_then(Value::as_str) == Some("video")
            && st
                .get("disposition")
                .and_then(|d| d.get("attached_pic"))
                .and_then(Value::as_i64)
                .unwrap_or(0)
                == 0
    })?;
    let audio = streams
        .iter()
        .find(|st| st.get("codec_type").and_then(Value::as_str) == Some("audio"));
    let transfer = s(video, "color_transfer");
    let format = json.get("format").cloned().unwrap_or(Value::Null);
    let duration = format
        .get("duration")
        .and_then(Value::as_str)
        .and_then(|d| d.parse::<f64>().ok())
        .unwrap_or(0.0);
    let tags = format.get("tags").cloned().unwrap_or(Value::Null);
    let tag = |k: &str| -> Option<String> {
        tags.as_object().and_then(|o| {
            o.iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(k))
                .and_then(|(_, v)| v.as_str().map(str::to_string))
        })
    };
    // Apple's local capture time first, then the UTC creation time converted to local time.
    let taken = tag("com.apple.quicktime.creationdate")
        .and_then(|d| {
            NaiveDateTime::parse_from_str(
                &d.chars().take(19).collect::<String>(),
                "%Y-%m-%dT%H:%M:%S",
            )
            .ok()
        })
        .or_else(|| {
            tag("creation_time").and_then(|d| {
                let head: String = d.chars().take(19).collect();
                if head.starts_with("1970") {
                    return None;
                }
                let utc = NaiveDateTime::parse_from_str(&head, "%Y-%m-%dT%H:%M:%S").ok()?;
                let utc: DateTime<Utc> = DateTime::from_naive_utc_and_offset(utc, Utc);
                Some(utc.with_timezone(&Local).naive_local())
            })
        });
    Some(VideoInfo {
        codec: s(video, "codec_name"),
        profile: s(video, "profile"),
        pix_fmt: s(video, "pix_fmt"),
        width: video.get("width").and_then(Value::as_u64).unwrap_or(0) as u32,
        height: video.get("height").and_then(Value::as_u64).unwrap_or(0) as u32,
        hdr: transfer == "arib-std-b67" || transfer == "smpte2084",
        primaries: s(video, "color_primaries"),
        duration,
        taken,
        audio_codec: audio.map(|a| s(a, "codec_name")),
        audio_channels: audio
            .and_then(|a| a.get("channels"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32,
    })
}

/// `Some(info)` if the file contains a real video stream.
pub async fn probe(path: &Path, cancel: &CancellationToken) -> Option<VideoInfo> {
    let out = process::run(
        "ffprobe",
        &args([
            OsString::from("-v"),
            "error".into(),
            "-print_format".into(),
            "json".into(),
            "-show_format".into(),
            "-show_streams".into(),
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
    let json: Value = serde_json::from_slice(&out.stdout).ok()?;
    parse_info(&json)
}

/// How a video will be archived.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plan {
    /// Already H.264 8-bit SDR within size, with AAC stereo (or no) audio: copy the streams.
    Remux,
    /// Video can be copied, audio must become AAC stereo.
    RemuxAudio,
    /// Full conversion.
    Encode,
}

pub fn plan(info: &VideoInfo, max_side: u32) -> Plan {
    let h264 = info.codec == "h264"
        && matches!(
            info.profile.as_str(),
            "High" | "Main" | "Constrained Baseline" | "Baseline"
        )
        && matches!(info.pix_fmt.as_str(), "yuv420p" | "yuvj420p")
        && !info.hdr
        && matches!(info.primaries.as_str(), "" | "bt709" | "unknown")
        && (max_side == 0 || info.width.max(info.height) <= max_side)
        && info.width % 2 == 0
        && info.height % 2 == 0;
    if !h264 {
        return Plan::Encode;
    }
    match info.audio_codec.as_deref() {
        None => Plan::Remux,
        Some("aac") if info.audio_channels <= 2 => Plan::Remux,
        Some(_) => Plan::RemuxAudio,
    }
}

/// Hardware encoder actually usable on this machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoder {
    Software,
    Qsv,
    Vaapi,
}

impl Encoder {
    pub fn name(self) -> &'static str {
        match self {
            Encoder::Software => "software (libx264)",
            Encoder::Qsv => "Intel Quick Sync (h264_qsv)",
            Encoder::Vaapi => "VAAPI (h264_vaapi)",
        }
    }
}

async fn hw_works(enc: Encoder, device: &Path) -> bool {
    let cancel = CancellationToken::new();
    let dev = device.as_os_str().to_os_string();
    let mut a: Vec<OsString> = args(["-hide_banner", "-loglevel", "error"]);
    match enc {
        Encoder::Qsv => {
            let mut init = OsString::from("qsv=hw:");
            init.push(&dev);
            a.extend([
                OsString::from("-init_hw_device"),
                init,
                "-filter_hw_device".into(),
                "hw".into(),
            ]);
            a.extend(args([
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=320x240:rate=25",
                "-t",
                "0.5",
            ]));
            a.extend(args([
                "-vf",
                "format=nv12,hwupload=extra_hw_frames=16",
                "-c:v",
                "h264_qsv",
                "-f",
                "null",
                "-",
            ]));
        }
        Encoder::Vaapi => {
            a.extend([OsString::from("-vaapi_device"), dev]);
            a.extend(args([
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=320x240:rate=25",
                "-t",
                "0.5",
            ]));
            a.extend(args([
                "-vf",
                "format=nv12,hwupload",
                "-c:v",
                "h264_vaapi",
                "-f",
                "null",
                "-",
            ]));
        }
        Encoder::Software => return true,
    }
    matches!(
        process::run("ffmpeg", &a, false, &cancel, Duration::from_secs(30)).await,
        Ok(out) if out.success
    )
}

/// Resolves `VIDEO_ACCELERATION` to the encoder that really works, with a software fallback.
pub async fn detect_encoder(cfg: &Config) -> Encoder {
    let candidates: &[Encoder] = match cfg.video_acceleration {
        Acceleration::Software => return Encoder::Software,
        Acceleration::Qsv => &[Encoder::Qsv],
        Acceleration::Vaapi => &[Encoder::Vaapi],
        Acceleration::Auto => &[Encoder::Qsv, Encoder::Vaapi],
    };
    if !cfg.video_device.exists() {
        tracing::info!(device = %cfg.video_device.display(), "no GPU device: video in software");
        return Encoder::Software;
    }
    for &enc in candidates {
        if hw_works(enc, &cfg.video_device).await {
            tracing::info!(encoder = enc.name(), "hardware video encoding available");
            return enc;
        }
        tracing::warn!(encoder = enc.name(), "hardware encoder not usable");
    }
    Encoder::Software
}

/// Filter chain: resize to the max side, tone-map HDR to SDR bt709, even sizes, tagged bt709.
/// Identical to 1.5.0 for software; hardware encoders get nv12 frames uploaded to the GPU.
fn filters(info: &VideoInfo, max_side: u32, enc: Encoder) -> String {
    let mut f: Vec<String> = Vec::new();
    if max_side > 0 {
        f.push(format!(
            "scale=w='min(iw,{max_side})':h='min(ih,{max_side})':force_original_aspect_ratio=decrease:force_divisible_by=2"
        ));
    }
    if info.hdr {
        f.push(
            "zscale=t=linear:npl=100,format=gbrpf32le,zscale=p=bt709,tonemap=tonemap=hable:desat=0,zscale=t=bt709:m=bt709:r=tv"
                .to_string(),
        );
    }
    let pix = if enc == Encoder::Software {
        "yuv420p"
    } else {
        "nv12"
    };
    f.push(format!(
        "scale=trunc(iw/2)*2:trunc(ih/2)*2,format={pix},setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709"
    ));
    match enc {
        Encoder::Qsv => f.push("hwupload=extra_hw_frames=64".to_string()),
        Encoder::Vaapi => f.push("hwupload".to_string()),
        Encoder::Software => {}
    }
    f.join(",")
}

fn tail_args(dst: &Path) -> Vec<OsString> {
    let mut a = args([
        "-movflags",
        "+faststart+use_metadata_tags",
        "-f",
        "mp4",
        "-progress",
        "pipe:1",
        "-nostats",
    ]);
    a.push(dst.into());
    a
}

pub fn ffmpeg_args(
    src: &Path,
    dst: &Path,
    info: &VideoInfo,
    cfg: &Config,
    plan: Plan,
    enc: Encoder,
) -> Vec<OsString> {
    let mut a: Vec<OsString> = args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y"]);
    if plan == Plan::Encode {
        match enc {
            Encoder::Qsv => {
                let mut init = OsString::from("qsv=hw:");
                init.push(cfg.video_device.as_os_str());
                a.extend([
                    OsString::from("-init_hw_device"),
                    init,
                    "-filter_hw_device".into(),
                    "hw".into(),
                ]);
            }
            Encoder::Vaapi => a.extend([
                OsString::from("-vaapi_device"),
                cfg.video_device.clone().into(),
            ]),
            Encoder::Software => {}
        }
    }
    a.push("-i".into());
    a.push(src.into());
    a.extend(args([
        "-map",
        "0:v:0",
        "-map",
        "0:a:0?",
        "-map_metadata",
        "0",
    ]));
    match plan {
        Plan::Remux => a.extend(args(["-c", "copy"])),
        Plan::RemuxAudio => a.extend(args([
            "-c:v", "copy", "-c:a", "aac", "-b:a", "192k", "-ac", "2",
        ])),
        Plan::Encode => {
            a.push("-vf".into());
            a.push(filters(info, cfg.video_max_side, enc).into());
            match enc {
                Encoder::Software => a.extend(args([
                    "-c:v",
                    "libx264",
                    "-preset",
                    cfg.video_preset.as_str(),
                    "-crf",
                    cfg.video_crf.as_str(),
                    "-profile:v",
                    "high",
                ])),
                // Quality settings to be calibrated on the NAS (see docs/BENCHMARK.md).
                Encoder::Qsv => a.extend(args([
                    "-c:v",
                    "h264_qsv",
                    "-profile:v",
                    "high",
                    "-preset",
                    "medium",
                    "-global_quality",
                    std::env::var("VIDEO_QSV_QUALITY")
                        .unwrap_or_else(|_| "22".into())
                        .as_str(),
                ])),
                Encoder::Vaapi => a.extend(args([
                    "-c:v",
                    "h264_vaapi",
                    "-profile:v",
                    "high",
                    "-rc_mode",
                    "CQP",
                    "-qp",
                    std::env::var("VIDEO_VAAPI_QP")
                        .unwrap_or_else(|_| "22".into())
                        .as_str(),
                ])),
            }
            a.extend(args([
                "-color_primaries",
                "bt709",
                "-color_trc",
                "bt709",
                "-colorspace",
                "bt709",
                "-c:a",
                "aac",
                "-b:a",
                "192k",
                "-ac",
                "2",
            ]));
        }
    }
    a.extend(tail_args(dst));
    a
}

/// Runs ffmpeg, reporting the percentage from `-progress`.
async fn run_ffmpeg(
    a: &[OsString],
    duration: f64,
    progress: &(dyn Fn(u32) + Send + Sync),
    cancel: &CancellationToken,
) -> Result<(), RunError> {
    let mut child = process::command("ffmpeg", a, true)
        .spawn()
        .map_err(|e| RunError::Spawn("ffmpeg".into(), e))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let err_task = tokio::spawn(async move {
        let mut text = String::new();
        if let Some(mut e) = stderr {
            use tokio::io::AsyncReadExt;
            let _ = e.read_to_string(&mut text).await;
        }
        text
    });
    let read = async {
        if let Some(out) = stdout {
            let mut lines = tokio::io::BufReader::new(out).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Some(us) = line.strip_prefix("out_time_us=") {
                    if let (Ok(us), true) = (us.trim().parse::<f64>(), duration > 0.0) {
                        progress(((us / 1e6 / duration) * 100.0).clamp(0.0, 99.0) as u32);
                    }
                }
            }
        }
        child.wait().await
    };
    let status = tokio::select! {
        s = read => s.map_err(|e| RunError::Failed(e.to_string()))?,
        _ = cancel.cancelled() => {
            return Err(RunError::Cancelled);
        }
    };
    let stderr = err_task.await.unwrap_or_default();
    if status.success() {
        Ok(())
    } else {
        Err(RunError::Failed(process::last_line(&stderr, "ffmpeg")))
    }
}

/// Archives a video at `dst`. Hardware failures fall back to software for this file.
pub async fn convert(
    src: &Path,
    dst: &Path,
    info: &VideoInfo,
    cfg: &Config,
    encoder: Encoder,
    progress: &(dyn Fn(u32) + Send + Sync),
    cancel: &CancellationToken,
) -> Result<Plan, String> {
    let p = plan(info, cfg.video_max_side);
    let first = ffmpeg_args(src, dst, info, cfg, p, encoder);
    match run_ffmpeg(&first, info.duration, progress, cancel).await {
        Ok(()) => return Ok(p),
        Err(RunError::Cancelled) => return Err("interrotto".into()),
        Err(e) if p == Plan::Encode && encoder == Encoder::Software => {
            return Err(format!("video non convertito: {e}"));
        }
        Err(e) => {
            tracing::warn!(error = %e, ?p, encoder = encoder.name(), "falling back to software encoding")
        }
    }
    let _ = std::fs::remove_file(dst);
    let second = ffmpeg_args(src, dst, info, cfg, Plan::Encode, Encoder::Software);
    match run_ffmpeg(&second, info.duration, progress, cancel).await {
        Ok(()) => Ok(Plan::Encode),
        Err(RunError::Cancelled) => Err("interrotto".into()),
        Err(e) => Err(format!("video non convertito: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(
        codec: &str,
        profile: &str,
        pix: &str,
        w: u32,
        h: u32,
        hdr: bool,
        audio: Option<(&str, u32)>,
    ) -> VideoInfo {
        VideoInfo {
            codec: codec.into(),
            profile: profile.into(),
            pix_fmt: pix.into(),
            width: w,
            height: h,
            hdr,
            primaries: if hdr { "bt2020".into() } else { "bt709".into() },
            audio_codec: audio.map(|a| a.0.to_string()),
            audio_channels: audio.map(|a| a.1).unwrap_or(0),
            ..Default::default()
        }
    }

    #[test]
    fn plans() {
        assert_eq!(
            plan(
                &info(
                    "h264",
                    "High",
                    "yuv420p",
                    1920,
                    1080,
                    false,
                    Some(("aac", 2))
                ),
                1920
            ),
            Plan::Remux
        );
        assert_eq!(
            plan(
                &info("h264", "High", "yuv420p", 1920, 1080, false, None),
                1920
            ),
            Plan::Remux
        );
        assert_eq!(
            plan(
                &info(
                    "h264",
                    "High",
                    "yuv420p",
                    1920,
                    1080,
                    false,
                    Some(("pcm_s16le", 2))
                ),
                1920
            ),
            Plan::RemuxAudio
        );
        assert_eq!(
            plan(
                &info(
                    "h264",
                    "High",
                    "yuv420p",
                    3840,
                    2160,
                    false,
                    Some(("aac", 2))
                ),
                1920
            ),
            Plan::Encode
        );
        assert_eq!(
            plan(
                &info(
                    "h264",
                    "High",
                    "yuv420p",
                    3840,
                    2160,
                    false,
                    Some(("aac", 2))
                ),
                0
            ),
            Plan::Remux
        );
        assert_eq!(
            plan(
                &info(
                    "hevc",
                    "Main 10",
                    "yuv420p10le",
                    1920,
                    1080,
                    true,
                    Some(("aac", 2))
                ),
                1920
            ),
            Plan::Encode
        );
        assert_eq!(
            plan(
                &info(
                    "h264",
                    "High 4:4:4 Predictive",
                    "yuv444p",
                    1280,
                    720,
                    false,
                    None
                ),
                1920
            ),
            Plan::Encode
        );
        assert_eq!(
            plan(
                &info(
                    "h264",
                    "High",
                    "yuv420p",
                    1920,
                    1080,
                    false,
                    Some(("aac", 6))
                ),
                1920
            ),
            Plan::RemuxAudio
        );
    }

    #[test]
    fn software_filters_match_1_5_0() {
        let i = info("hevc", "Main 10", "yuv420p10le", 1920, 1080, true, None);
        assert_eq!(
            filters(&i, 1920, Encoder::Software),
            "scale=w='min(iw,1920)':h='min(ih,1920)':force_original_aspect_ratio=decrease:force_divisible_by=2,\
zscale=t=linear:npl=100,format=gbrpf32le,zscale=p=bt709,tonemap=tonemap=hable:desat=0,zscale=t=bt709:m=bt709:r=tv,\
scale=trunc(iw/2)*2:trunc(ih/2)*2,format=yuv420p,setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709"
        );
    }

    #[test]
    fn parses_ffprobe_json() {
        let j: Value = serde_json::from_str(
            r#"{"streams":[{"codec_type":"video","codec_name":"hevc","profile":"Main 10","pix_fmt":"yuv420p10le",
            "width":1920,"height":1080,"color_transfer":"arib-std-b67","color_primaries":"bt2020","disposition":{"attached_pic":0}},
            {"codec_type":"audio","codec_name":"aac","channels":2}],
            "format":{"duration":"3.5","tags":{"com.apple.quicktime.creationdate":"2026-08-02T10:30:00+0200","creation_time":"2026-08-02T08:30:00Z"}}}"#,
        )
        .expect("json");
        let i = parse_info(&j).expect("video");
        assert!(i.hdr);
        assert_eq!(i.duration, 3.5);
        assert_eq!(
            i.taken.map(|t| t.to_string()).as_deref(),
            Some("2026-08-02 10:30:00")
        );
        let pic: Value = serde_json::from_str(
            r#"{"streams":[{"codec_type":"video","codec_name":"mjpeg","disposition":{"attached_pic":1}}],"format":{}}"#,
        )
        .expect("json");
        assert!(parse_info(&pic).is_none());
    }
}
