//! Videos: analysed with `ffprobe` (JSON), archived as MP4 H.264 + AAC compatible with everything.
//!
//! Order of preference (quality and metadata before speed):
//! 1. remux without re-encoding when the video already matches the archive profile;
//! 2. hardware encoding (Intel Quick Sync / VAAPI) when enabled and available;
//! 3. software encoding with exactly the 1.5.0 settings (x264 CRF 20 veryfast, tone mapping for HDR).

use super::metadata::{instant, parse_offset};
use super::process::{self, args, RunError};
use crate::config::{Acceleration, Config};
use jiff::civil::DateTime;
use jiff::tz::TimeZone;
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
    pub taken: Option<DateTime>,
    pub audio_codec: Option<String>,
    pub audio_channels: u32,
    /// Clockwise rotation needed for display (0, 90, 180, 270), from the display matrix.
    pub rotation: u32,
    /// Audio stream to use when it is not the first one (`0:<index>`), e.g. when the first is Apple
    /// spatial audio (APAC) that FFmpeg cannot decode.
    pub audio_map: Option<String>,
    /// The file has audio, but none that FFmpeg can decode: the video is archived without sound.
    pub audio_unusable: bool,
    /// Capture time in UTC when only `creation_time` was available (not Apple's local time): the
    /// worker turns it into local time with the time zone of the photos of the same upload.
    pub taken_utc: Option<jiff::Timestamp>,
    /// The exact moment of the capture, whatever the time zone (for the date of the file).
    pub taken_at: Option<jiff::Timestamp>,
}

/// Codecs FFmpeg cannot decode (Apple Positional Audio Codec of recent iPhones, unknown tracks).
fn decodable_audio(st: &Value) -> bool {
    let codec = s(st, "codec_name").to_ascii_lowercase();
    let tag = s(st, "codec_tag_string").to_ascii_lowercase();
    !(codec.is_empty() || codec == "none" || codec == "apac" || tag == "apac")
}

/// Rotation from ffprobe: `side_data_list[].rotation` (FFmpeg 5+) or the old `rotate` tag.
/// FFmpeg reports the display matrix angle counter-clockwise, so -90 means "turn 90° clockwise".
fn rotation_of(video: &Value) -> u32 {
    let from_side = video
        .get("side_data_list")
        .and_then(Value::as_array)
        .and_then(|l| {
            l.iter()
                .find_map(|d| d.get("rotation").and_then(Value::as_f64))
        });
    let from_tag = video
        .get("tags")
        .and_then(|t| t.get("rotate"))
        .and_then(Value::as_str)
        .and_then(|r| r.trim().parse::<f64>().ok())
        .map(|r| -r);
    let degrees = from_side.or(from_tag).unwrap_or(0.0);
    let clockwise = (-degrees).rem_euclid(360.0);
    match ((clockwise / 90.0).round() as u32) % 4 {
        1 => 90,
        2 => 180,
        3 => 270,
        _ => 0,
    }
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
    let audios: Vec<&Value> = streams
        .iter()
        .filter(|st| st.get("codec_type").and_then(Value::as_str) == Some("audio"))
        .collect();
    let usable = audios.iter().position(|a| decodable_audio(a));
    let audio = usable.map(|i| audios[i]);
    let audio_map = match usable {
        Some(0) | None => None,
        Some(_) => audio
            .and_then(|a| a.get("index"))
            .and_then(Value::as_u64)
            .map(|i| format!("0:{i}")),
    };
    let audio_unusable = !audios.is_empty() && usable.is_none();
    let transfer = s(video, "color_transfer");
    let format = json.get("format").cloned().unwrap_or(Value::Null);
    // FFmpeg reads still pictures as one-frame videos (`tiff_pipe`, `jpegxl_pipe`, `image2`…).
    let container = s(&format, "format_name");
    if container.ends_with("_pipe") || container == "image2" {
        return None;
    }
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
    // Apple's local capture time first, then the UTC creation time converted to local time (the NAS
    // time zone here; the worker may correct it with the photos' time zone).
    let apple_tag = tag("com.apple.quicktime.creationdate");
    let apple = apple_tag.as_deref().and_then(|d| {
        DateTime::strptime("%Y-%m-%dT%H:%M:%S", d.chars().take(19).collect::<String>()).ok()
    });
    let apple_offset = apple_tag.as_deref().and_then(|d| {
        let after = d.get(19..)?;
        parse_offset(after.trim_start_matches(|c: char| c == '.' || c.is_ascii_digit()))
    });
    let taken_utc = if apple.is_some() {
        None
    } else {
        tag("creation_time").and_then(|d| {
            let head: String = d.chars().take(19).collect();
            if head.starts_with("1970") {
                return None;
            }
            let utc = DateTime::strptime("%Y-%m-%dT%H:%M:%S", &head).ok()?;
            Some(TimeZone::UTC.to_zoned_datetime(utc).ok()?.timestamp())
        })
    };
    let taken =
        apple.or_else(|| taken_utc.map(|ts| ts.to_zoned_datetime(TimeZone::system()).datetime()));
    let taken_at = match apple {
        Some(local) => instant(local, apple_offset),
        None => taken_utc,
    };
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
        rotation: rotation_of(video),
        audio_map,
        audio_unusable,
        taken_utc,
        taken_at,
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
        && info.width.is_multiple_of(2)
        && info.height.is_multiple_of(2);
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

/// Startup test of the full GPU pipeline on a short synthetic 10-bit clip: VAAPI upload, OpenCL
/// tone mapping, `scale_vaapi` and the hardware encoder. Any failure keeps the hybrid pipeline.
pub async fn gpu_pipeline_works(cfg: &Config, enc: Encoder) -> bool {
    let cancel = CancellationToken::new();
    let mut va = OsString::from("vaapi=va:");
    va.push(cfg.video_device.as_os_str());
    let mut a: Vec<OsString> = args(["-hide_banner", "-loglevel", "error"]);
    a.extend([OsString::from("-init_hw_device"), va]);
    if enc == Encoder::Qsv {
        a.extend(args(["-init_hw_device", "qsv=qs@va"]));
    }
    a.extend(args([
        "-init_hw_device",
        "opencl=ocl@va",
        "-filter_hw_device",
        "va",
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=640x360:rate=25",
        "-t",
        "0.5",
        "-vf",
    ]));
    let tail = if enc == Encoder::Qsv {
        ",hwmap=derive_device=qsv,format=qsv"
    } else {
        ""
    };
    a.push(format!(
        "format=p010,hwupload,hwmap=derive_device=opencl,tonemap_opencl=tonemap=hable:desat=0:t=bt709:m=bt709:p=bt709:r=tv:format=nv12,hwmap=derive_device=vaapi:reverse=1,scale_vaapi=w=320:h=180:format=nv12{tail}"
    ).into());
    a.extend(args([
        "-c:v",
        if enc == Encoder::Qsv {
            "h264_qsv"
        } else {
            "h264_vaapi"
        },
        "-f",
        "null",
        "-",
    ]));
    matches!(
        process::run("ffmpeg", &a, false, &cancel, Duration::from_secs(60)).await,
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
    a.extend(input_maps(info));
    match plan {
        Plan::Remux => a.extend(args(["-c", "copy"])),
        Plan::RemuxAudio => a.extend(args([
            "-c:v", "copy", "-c:a", "aac", "-b:a", "192k", "-ac", "2",
        ])),
        Plan::Encode => {
            a.push("-vf".into());
            a.push(filters(info, cfg.video_max_side, enc).into());
            a.extend(encoder_args(cfg, enc));
        }
    }
    a.extend(tail_args(dst));
    a
}

/// Streams taken from the source: the first video and the first audio FFmpeg can decode (none when
/// the only audio is Apple spatial audio), plus the metadata.
fn input_maps(info: &VideoInfo) -> Vec<OsString> {
    let mut a = args(["-map", "0:v:0"]);
    if !info.audio_unusable {
        a.push("-map".into());
        a.push(info.audio_map.as_deref().unwrap_or("0:a:0?").into());
    }
    a.extend(args(["-map_metadata", "0"]));
    a
}

/// Encoder, colour tags and audio: the same for the hybrid and the GPU pipeline.
fn encoder_args(cfg: &Config, enc: Encoder) -> Vec<OsString> {
    let mut a: Vec<OsString> = Vec::new();
    match enc {
        Encoder::Software => {
            a.extend(args([
                "-c:v",
                "libx264",
                "-preset",
                cfg.video_preset.as_str(),
                "-crf",
                cfg.video_crf.as_str(),
                "-profile:v",
                "high",
            ]));
            if cfg.video_threads > 0 {
                a.extend(args([
                    "-threads".to_string(),
                    cfg.video_threads.to_string(),
                ]));
            }
        }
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
    a
}

/// Output size that fits `max_side` (0 = unchanged), keeps the aspect ratio and is even.
fn fit(width: u32, height: u32, max_side: u32) -> (u32, u32) {
    let (w, h) = (width.max(2) as f64, height.max(2) as f64);
    let k = if max_side > 0 && w.max(h) > max_side as f64 {
        max_side as f64 / w.max(h)
    } else {
        1.0
    };
    let even = |v: f64| ((v * k / 2.0).round() as u32).max(1) * 2;
    (even(w), even(h))
}

/// GPU filter chain: frames never leave the GPU. Rotation with `transpose_vaapi`, HDR (HLG or PQ)
/// tone mapping with `tonemap_opencl` (the Intel filters `tonemap_vaapi`/`vpp_qsv` do not handle the
/// iPhone's HLG), resize with `scale_vaapi`, then mapped to QSV for `h264_qsv`.
fn gpu_filters(info: &VideoInfo, max_side: u32, enc: Encoder) -> String {
    let mut f: Vec<String> = Vec::new();
    let (mut w, mut h) = (info.width, info.height);
    match info.rotation {
        90 => f.push("transpose_vaapi=dir=clock".into()),
        180 => f.push("transpose_vaapi=dir=reversal".into()),
        270 => f.push("transpose_vaapi=dir=cclock".into()),
        _ => {}
    }
    if info.rotation == 90 || info.rotation == 270 {
        std::mem::swap(&mut w, &mut h);
    }
    if info.hdr {
        f.push(
            "hwmap=derive_device=opencl,tonemap_opencl=tonemap=hable:desat=0:t=bt709:m=bt709:p=bt709:r=tv:format=nv12,hwmap=derive_device=vaapi:reverse=1"
                .into(),
        );
    }
    let (ow, oh) = fit(w, h, max_side);
    f.push(format!("scale_vaapi=w={ow}:h={oh}:format=nv12"));
    if enc == Encoder::Qsv {
        f.push("hwmap=derive_device=qsv,format=qsv".into());
    }
    f.join(",")
}

/// Full GPU pipeline (`VIDEO_PIPELINE=gpu`): hardware decode, filters and encode.
pub fn ffmpeg_args_gpu(
    src: &Path,
    dst: &Path,
    info: &VideoInfo,
    cfg: &Config,
    enc: Encoder,
) -> Vec<OsString> {
    let mut a: Vec<OsString> = args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y"]);
    let mut va = OsString::from("vaapi=va:");
    va.push(cfg.video_device.as_os_str());
    a.extend([OsString::from("-init_hw_device"), va]);
    if enc == Encoder::Qsv {
        a.extend(args(["-init_hw_device", "qsv=qs@va"]));
    }
    if info.hdr {
        a.extend(args([
            "-init_hw_device",
            "opencl=ocl@va",
            "-filter_hw_device",
            "ocl",
        ]));
    }
    // Rotation is done on the GPU above, so FFmpeg must not add its own (CPU) transpose.
    a.extend(args([
        "-hwaccel",
        "vaapi",
        "-hwaccel_device",
        "va",
        "-hwaccel_output_format",
        "vaapi",
        "-noautorotate",
        "-i",
    ]));
    a.push(src.into());
    a.extend(input_maps(info));
    a.push("-vf".into());
    a.push(gpu_filters(info, cfg.video_max_side, enc).into());
    a.extend(encoder_args(cfg, enc));
    a.extend(tail_args(dst));
    a
}

/// FFmpeg is stopped if its output time does not move for this long (a stuck GPU driver or a
/// pathological file must not block the queue).
pub const STALL: Duration = Duration::from_secs(600);

/// Runs ffmpeg, reporting the percentage from `-progress`.
async fn run_ffmpeg(
    a: &[OsString],
    duration: f64,
    progress: &(dyn Fn(u32) + Send + Sync),
    cancel: &CancellationToken,
) -> Result<(), RunError> {
    run_watched("ffmpeg", a, duration, progress, cancel, STALL).await
}

/// Runs a tool that writes FFmpeg `-progress` lines on stdout; killed when `out_time_us` stops
/// moving for `stall` (watchdog), on cancellation, or when it fails.
async fn run_watched(
    program: &str,
    a: &[OsString],
    duration: f64,
    progress: &(dyn Fn(u32) + Send + Sync),
    cancel: &CancellationToken,
    stall: Duration,
) -> Result<(), RunError> {
    let mut child = process::command(program, a, true)
        .spawn()
        .map_err(|e| RunError::Spawn(program.into(), e))?;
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
    let last_move = std::sync::Mutex::new(std::time::Instant::now());
    let read = async {
        if let Some(out) = stdout {
            let mut lines = tokio::io::BufReader::new(out).lines();
            let mut last_us = String::new();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Some(us) = line.strip_prefix("out_time_us=") {
                    let us = us.trim();
                    if us != last_us {
                        last_us = us.to_string();
                        if let Ok(mut t) = last_move.lock() {
                            *t = std::time::Instant::now();
                        }
                    }
                    if let (Ok(us), true) = (us.parse::<f64>(), duration > 0.0) {
                        progress(((us / 1e6 / duration) * 100.0).clamp(0.0, 99.0) as u32);
                    }
                }
            }
        }
        child.wait().await
    };
    let watchdog = async {
        let tick = (stall / 4).min(Duration::from_secs(30));
        loop {
            tokio::time::sleep(tick).await;
            let idle = last_move.lock().map(|t| t.elapsed()).unwrap_or_default();
            if idle >= stall {
                return;
            }
        }
    };
    let status = tokio::select! {
        s = read => s.map_err(|e| RunError::Failed(e.to_string()))?,
        _ = cancel.cancelled() => return Err(RunError::Cancelled),
        _ = watchdog => {
            tracing::warn!(program, seconds = stall.as_secs(), "no progress: process stopped");
            return Err(RunError::Timeout);
        }
    };
    let stderr = err_task.await.unwrap_or_default();
    if status.success() {
        Ok(())
    } else {
        Err(RunError::Failed(process::last_line(&stderr, program)))
    }
}

/// Checks a converted video before it is published: readable, H.264, within the size limit,
/// same duration as the original (within 1 s or 1%), audio kept when the original had it.
async fn check_output(
    dst: &Path,
    source: &VideoInfo,
    max_side: u32,
    cancel: &CancellationToken,
) -> Result<(), String> {
    let out = probe(dst, cancel)
        .await
        .ok_or_else(|| "video convertito illeggibile".to_string())?;
    verify(&out, source, max_side)
}

fn verify(out: &VideoInfo, source: &VideoInfo, max_side: u32) -> Result<(), String> {
    if out.codec != "h264" || out.width == 0 || out.height == 0 {
        return Err(format!("video convertito non valido ({})", out.codec));
    }
    if max_side > 0 && out.width.max(out.height) > max_side {
        return Err("video convertito più grande del previsto".into());
    }
    if source.duration > 0.0 {
        let tolerance = (source.duration * 0.01).max(1.0);
        if (out.duration - source.duration).abs() > tolerance {
            return Err(format!(
                "video convertito incompleto ({:.1} s invece di {:.1} s)",
                out.duration, source.duration
            ));
        }
    }
    if source.audio_codec.is_some() && out.audio_codec.is_none() {
        return Err("video convertito senza audio".into());
    }
    Ok(())
}

/// Archives a video at `dst`. Hardware failures fall back to software for this file.
#[allow(clippy::too_many_arguments)]
pub async fn convert(
    src: &Path,
    dst: &Path,
    info: &VideoInfo,
    cfg: &Config,
    encoder: Encoder,
    gpu_pipeline: bool,
    progress: &(dyn Fn(u32) + Send + Sync),
    cancel: &CancellationToken,
) -> Result<Plan, String> {
    let p = plan(info, cfg.video_max_side);
    let gpu = p == Plan::Encode && encoder != Encoder::Software && gpu_pipeline;
    let first = if gpu {
        ffmpeg_args_gpu(src, dst, info, cfg, encoder)
    } else {
        ffmpeg_args(src, dst, info, cfg, p, encoder)
    };
    // FFmpeg can exit with 0 and still leave a truncated or wrong file (a GPU driver hiccup): the
    // result is checked here, where the software encoder can still have a go.
    match run_checked(&first, dst, info, cfg, progress, cancel).await {
        Ok(()) => return Ok(p),
        Err(_) if cancel.is_cancelled() => return Err("interrotto".into()),
        Err(e) if p == Plan::Encode && encoder == Encoder::Software => return Err(e),
        Err(e) => {
            tracing::warn!(error = %e, ?p, gpu, encoder = encoder.name(), "falling back to software encoding")
        }
    }
    let _ = std::fs::remove_file(dst);
    let second = ffmpeg_args(src, dst, info, cfg, Plan::Encode, Encoder::Software);
    match run_checked(&second, dst, info, cfg, progress, cancel).await {
        Ok(()) => Ok(Plan::Encode),
        Err(_) if cancel.is_cancelled() => Err("interrotto".into()),
        Err(e) => Err(e),
    }
}

/// One FFmpeg run plus the check of its result.
async fn run_checked(
    a: &[OsString],
    dst: &Path,
    info: &VideoInfo,
    cfg: &Config,
    progress: &(dyn Fn(u32) + Send + Sync),
    cancel: &CancellationToken,
) -> Result<(), String> {
    run_ffmpeg(a, info.duration, progress, cancel)
        .await
        .map_err(|e| format!("video non convertito: {e}"))?;
    check_output(dst, info, cfg.video_max_side, cancel).await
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
            Some("2026-08-02T10:30:00")
        );
        let pic: Value = serde_json::from_str(
            r#"{"streams":[{"codec_type":"video","codec_name":"mjpeg","disposition":{"attached_pic":1}}],"format":{}}"#,
        )
        .expect("json");
        assert!(parse_info(&pic).is_none());
    }

    #[test]
    fn rotation_from_display_matrix() {
        let v: Value = serde_json::from_str(
            r#"{"side_data_list":[{"side_data_type":"Display Matrix","rotation":-90}]}"#,
        )
        .expect("json");
        assert_eq!(rotation_of(&v), 90);
        let v: Value =
            serde_json::from_str(r#"{"side_data_list":[{"rotation":90}]}"#).expect("json");
        assert_eq!(rotation_of(&v), 270);
        let v: Value =
            serde_json::from_str(r#"{"side_data_list":[{"rotation":180}]}"#).expect("json");
        assert_eq!(rotation_of(&v), 180);
        let v: Value = serde_json::from_str(r#"{"tags":{"rotate":"90"}}"#).expect("json");
        assert_eq!(rotation_of(&v), 90);
        let v: Value = serde_json::from_str(r#"{}"#).expect("json");
        assert_eq!(rotation_of(&v), 0);
    }

    #[test]
    fn fit_keeps_aspect_and_even_sizes() {
        assert_eq!(fit(3840, 2160, 1920), (1920, 1080));
        assert_eq!(fit(2160, 3840, 1920), (1080, 1920));
        assert_eq!(fit(1280, 720, 1920), (1280, 720));
        assert_eq!(fit(1921, 1081, 0), (1922, 1082));
        let (w, h) = fit(1440, 1080, 1000);
        assert!(w <= 1000 && w.is_multiple_of(2) && h.is_multiple_of(2));
    }

    #[test]
    fn gpu_chain() {
        let mut i = info(
            "hevc",
            "Main 10",
            "yuv420p10le",
            3840,
            2160,
            true,
            Some(("aac", 2)),
        );
        i.rotation = 90;
        let f = gpu_filters(&i, 1920, Encoder::Qsv);
        assert!(f.starts_with("transpose_vaapi=dir=clock,"));
        assert!(f.contains("tonemap_opencl=tonemap=hable"));
        assert!(f.contains("scale_vaapi=w=1080:h=1920:format=nv12"));
        assert!(f.ends_with("hwmap=derive_device=qsv,format=qsv"));
        assert!(!f.contains("vpp_qsv") && !f.contains("tonemap_vaapi"));
        let sdr = info("hevc", "Main", "yuv420p", 1920, 1080, false, None);
        assert_eq!(
            gpu_filters(&sdr, 1920, Encoder::Vaapi),
            "scale_vaapi=w=1920:h=1080:format=nv12"
        );
    }

    #[test]
    fn output_verification() {
        let mut src = info(
            "hevc",
            "Main 10",
            "yuv420p10le",
            3840,
            2160,
            true,
            Some(("aac", 2)),
        );
        src.duration = 60.0;
        let mut out = info(
            "h264",
            "High",
            "yuv420p",
            1920,
            1080,
            false,
            Some(("aac", 2)),
        );
        out.duration = 60.04;
        assert!(verify(&out, &src, 1920).is_ok());
        out.duration = 30.0;
        assert!(verify(&out, &src, 1920).is_err());
        out.duration = 60.0;
        out.audio_codec = None;
        assert!(verify(&out, &src, 1920).is_err());
        out.audio_codec = Some("aac".into());
        out.codec = "hevc".into();
        assert!(verify(&out, &src, 1920).is_err());
        out.codec = "h264".into();
        out.width = 3840;
        assert!(verify(&out, &src, 1920).is_err());
    }

    #[tokio::test]
    async fn watchdog_stops_a_stuck_process() {
        let cancel = CancellationToken::new();
        let started = std::time::Instant::now();
        let a = args(["-c", "echo out_time_us=1; echo out_time_us=1; sleep 30"]);
        let r = run_watched("sh", &a, 10.0, &|_| {}, &cancel, Duration::from_millis(800)).await;
        assert!(matches!(r, Err(RunError::Timeout)));
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[tokio::test]
    async fn watchdog_lets_a_moving_process_finish() {
        let cancel = CancellationToken::new();
        let a = args([
            "-c",
            "for i in 1 2 3 4 5 6; do echo out_time_us=$i; sleep 0.3; done",
        ]);
        let r = run_watched(
            "sh",
            &a,
            10.0,
            &|_| {},
            &cancel,
            Duration::from_millis(1000),
        )
        .await;
        assert!(r.is_ok());
    }

    #[test]
    fn capture_moment_with_every_form_of_offset() {
        for (date, moment) in [
            ("2025-07-10T10:00:00-0400", "2025-07-10T14:00:00Z"),
            ("2025-07-10T10:00:00.000-0400", "2025-07-10T14:00:00Z"),
            ("2025-07-10T10:00:00Z", "2025-07-10T10:00:00Z"),
        ] {
            let j = serde_json::json!({"streams": [{"codec_type": "video", "codec_name": "h264"}],
                "format": {"tags": {"com.apple.quicktime.creationdate": date}}});
            let at = parse_info(&j).and_then(|v| v.taken_at);
            assert_eq!(at.map(|t| t.to_string()).as_deref(), Some(moment), "{date}");
        }
    }

    #[test]
    fn spatial_audio_is_skipped() {
        let json: Value = serde_json::from_str(r#"{"streams":[
            {"index":0,"codec_type":"video","codec_name":"hevc","width":1920,"height":1080},
            {"index":1,"codec_type":"audio","codec_name":"none","codec_tag_string":"apac","channels":4},
            {"index":2,"codec_type":"audio","codec_name":"aac","channels":2}],
            "format":{"duration":"3.0","tags":{"creation_time":"2026-07-04T18:00:00Z"}}}"#).expect("json");
        let i = parse_info(&json).expect("info");
        assert_eq!(i.audio_map.as_deref(), Some("0:2"));
        assert_eq!(i.audio_codec.as_deref(), Some("aac"));
        assert!(!i.audio_unusable);
        assert!(i.taken_utc.is_some());
        let only: Value = serde_json::from_str(
            r#"{"streams":[
            {"index":0,"codec_type":"video","codec_name":"hevc","width":1920,"height":1080},
            {"index":1,"codec_type":"audio","codec_name":"apac","channels":4}],
            "format":{"duration":"3.0"}}"#,
        )
        .expect("json");
        let i = parse_info(&only).expect("info");
        assert!(i.audio_unusable && i.audio_codec.is_none());
        let maps = input_maps(&i);
        assert!(!maps.iter().any(|m| m.to_string_lossy().starts_with("0:a")));
    }

    #[test]
    fn still_pictures_are_not_videos() {
        let json = |format: &str| -> Value {
            serde_json::json!({"streams": [{"index": 0, "codec_type": "video", "codec_name": "tiff",
                "width": 100, "height": 100}], "format": {"format_name": format}})
        };
        assert!(parse_info(&json("tiff_pipe")).is_none());
        assert!(parse_info(&json("jpegxl_pipe")).is_none());
        assert!(parse_info(&json("image2")).is_none());
        assert!(parse_info(&json("gif")).is_some());
        assert!(parse_info(&json("mov,mp4,m4a,3gp,3g2,mj2")).is_some());
    }
}
