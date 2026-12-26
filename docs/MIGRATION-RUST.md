# Migration from Python (1.5.0) to Rust (2.0.0)

Version 2.0.0 (the major number marks the rewrite). This document records what changed, why, what was measured and what is still open. The step-by-step NAS procedure
for Matteo is in Italian in [`GUIDA-NAS.md`](GUIDA-NAS.md); hardware video benchmarks in [`BENCHMARK.md`](BENCHMARK.md).

## Decisions

| Area | Choice | Why | Rejected |
|---|---|---|---|
| HTTP | Axum 0.8 + Tokio | mature, small, streaming bodies | Actix (heavier), hyper alone (more code) |
| Photos | libvips CLI (`vips jpegsave`, `vips autorot`) with libheif | keeps EXIF, GPS and ICC by default, flattens alpha, first frame of animations, low memory; HEIF rotation handled like pillow-heif (container transform applied, EXIF orientation reset to 1) | `image` crate (no HEIC, EXIF/ICC handling to write ourselves), libvips Rust bindings (version coupling with Debian's libvips) |
| RAW / DNG / ProRAW | LibRaw `dcraw_emu` (`-w -o 1`, 8 bit) → libvips → ExifTool copies Make/Model/dates/ExifIFD/GPS, no MakerNote, orientation 1 | same pixels as rawpy in 1.5.0 (verified: identical channel means on the test DNG) | `rawloader`/`imagepipe` (pure Rust, weaker ProRAW support), `rsraw` (builds LibRaw from source) |
| Video | FFprobe JSON + FFmpeg, exactly the 1.5.0 filter chain and x264 settings | no codecs in Rust; FFprobe JSON instead of parsing FFmpeg's text output | — |
| EXIF dates | `kamadak-exif` | pure Rust, reads JPEG/HEIF/PNG/WebP/TIFF-based RAW | `exiftool` per file (Perl start-up per photo) |
| Processes | every media tool runs as a separate process with `ionice -c2 -n7 nice -n 10`, arguments as a vector (no shell), killed on shutdown/timeout | a corrupted file can crash a decoder but never the server; memory is returned when the process ends | in-process decoding |
| Persistence | SQLite via `rusqlite` (bundled SQLite 3.54) in WAL mode, `synchronous=FULL` | single writer, no compile-time DB checks needed, simple; bundled SQLite avoids distro version drift | SQLx (async pool not needed for one writer, heavier build) |
| Dates/time | `jiff` | `chrono` is flagged unmaintained (RUSTSEC-2026-0543) | `chrono`, `time` |
| Telegram | `reqwest` + rustls | no OpenSSL in the image; the token is never logged (`without_url`) | — |
| Runtime image | `debian:trixie-slim` + Debian packages | security updates with the base image; Debian's FFmpeg has libx264, zscale (libzimg), tonemap, QSV and VAAPI | static FFmpeg builds (no distro security updates) |
| Hardware video | optional, `VIDEO_ACCELERATION` (`software` by default) | quality first: HW encoders need calibration on the real N100 | always-on HW |

`deny.toml` + `cargo-deny` check advisories, licences and sources in CI; cargo-deny already caught the bundled SQLite
CVE in rusqlite 0.37 and the unmaintained `chrono` during development.

## Behaviour differences from 1.5.0

Everything the page and the NAS rely on is unchanged: API paths, JSON fields, status codes, error texts, headers,
file names, numbering, chronological order, Telegram texts, volumes, environment variables, port, icon.

Intentional differences:
1. **Videos that already match** (H.264 High/Main/Baseline 8-bit 4:2:0, SDR bt709, within `VIDEO_MAX_LATO`, even
   size) are **remuxed** (`-c copy`, faststart, metadata kept) instead of re-encoded; if only the audio is not AAC
   stereo, only the audio is converted. 1.5.0 always re-encoded.
2. **More metadata kept**: WebP and RAW conversions now keep Make/Model/DateTimeOriginal (1.5.0 dropped them).
3. **Originals of failed files** stay until the session closes (1.5.0 deleted them right away). The session folder
   is still removed at the end, as before.
4. **Parallel conversion is possible** (`MAX_CONVERSIONS`, default 1 = same as 1.5.0). Files are converted into
   hidden temp files (`.<session>_<n>.parziale`) and **published strictly in chronological order**, with the number
   assigned at publish time, so names never depend on which conversion finishes first.
5. **Publishing never overwrites**: hard link + unlink (fails if the name exists) instead of `os.replace`.
6. **History**: `/api/stato/<id>` answers for every finished session in the database (1.5.0 only for the last 10).
7. **Logs** are in English (user-facing texts stay Italian).
8. Unknown HTTP methods on existing paths answer `404 {"ok": false, "errore": "Pagina non trovata"}` like 1.5.0;
   a JSON body over 100 kB on `/api/sessione` gets `413` (1.5.0 treated it as `{}` and answered `400`).

Unchanged on purpose (1.5.0 compatibility): a DNG whose `DateTimeOriginal` sits in IFD0 instead of the EXIF IFD is
treated as undated (1.5.0 did the same); HEIC files are never rotated from EXIF (libheif applies the container
transform), JPEG/MPO are copied byte for byte.

## Data compatibility

- First start: `/in-arrivo/<id>/stato.json` (unfinished sessions, in any state), `ultimi.json` and `impronte/*.json`
  are imported into `/in-arrivo/archivio.db`. The import is idempotent (each source once, `INSERT OR IGNORE`),
  survives a restart half-way, and **deletes nothing**. Fingerprint files are matched by the `nome` field inside
  them, not by the file name (Python's `casefold` hashing is reproduced only for writing).
- While running, fingerprints (`impronte/<sha1(casefold(name))>.json`) and `ultimi.json` are **mirrored back** in the
  1.5.0 format, so a rollback keeps recognising duplicates and shows the recent list.
- Rollback to 1.5.0: it ignores `archivio.db`; sessions that were in progress under Rust are not visible to 1.5.0
  (roll back when nothing is uploading). Rolling forward again re-imports what 1.5.0 wrote meanwhile.
- Tested: Python 1.5.0 killed mid-conversion → Rust resumed and finished the same session with correct numbering;
  a half-finished 1.5.0 upload resumed from its byte offset under Rust; duplicates from a 1.5.0 archive recognised;
  then 1.5.0 started again on the same folders and recognised a duplicate archived by Rust.

## Crash safety

Order for every file: convert to a hidden temp file → `fsync` → record the final name in the session (`publishing`)
→ hard link to the final name (never overwrites) → remove temp → mark done + fingerprint in one SQLite transaction →
delete the original. On restart, a recorded `publishing` name that exists on disk is adopted, otherwise the file is
converted again; leftover `.parziale` files are deleted. Tested with `kill -9` during uploads and during an HDR video
conversion (`tests/integration.rs`).

## Measurements

Measured, not estimated. "RAM" is the sum of the server and its child processes (RSS).

### This development machine (2 cores, x86-64, not the NAS)

| | 1.5.0 Python | 2.0.0 Rust |
|---|---|---|
| RAM idle | 37.8 MB | 8.5 MB |
| RAM after a job | 50–65 MB | 14–18 MB |
| 48 MP HEIC (47 MB file): peak RAM / time | 566 MB / 6.7 s | 534 MB / 8.1 s |
| 4K HDR HEVC video → Full HD: peak RAM / time | 702 MB / 7.5 s | 659 MB / 7.7 s |
| 5 files (48 MP HEIC, 4K HDR, HEIC, DNG, H.264 clip), serial: peak / time | 712 MB / 14.8 s | 664 MB / 15.7 s |
| same 5 files, `MAX_CONVERSIONS=2` | — | 904 MB / 12.7 s |
| JPEG output of the same inputs | — | pixel-identical (mean abs. difference 0.00), same size |

Conclusions: the big gain is idle memory (the app sits idle almost all the time). Conversion speed and peak memory
are about the same, because the work is done by the same native libraries in both versions; Rust is slightly slower
on a 48 MP HEIC here (libvips through libheif) and slightly faster overall with two conversions in parallel, which is
why `MAX_CONVERSIONS` stays at 1 (the parallel peak is ~900 MB on a NAS already at ~89% RAM at peaks).
Upload speed is limited by the network, not the server (both stream to disk); not measured on localhost.

### GitHub Actions runner (amd64), container with `--memory 1536m`

Same 9 fixtures (JPEG, 2 HEIC, PNG, GIF, WebP, DNG, 1080p HDR HEVC video, H.264 clip), measured by
`tests/tools/container_smoke.sh` with `docker stats` (run 49428270408):

| | 1.5.0 Python | 2.0.0 Rust |
|---|---|---|
| Image size | 150 MB | 274 MB |
| RAM idle (`docker stats`) | 25.6 MiB | 2.1 MiB |
| RAM peak while archiving | 466 MiB | 544 MiB |
| Conversion time | 2.7 s | 3.8 s |
| Hardware encoders available | none | h264_qsv, h264_vaapi |
| Result | 7 photos, 2 videos, same names | 7 photos, 2 videos, same names |

Honest reading: on small batches Rust is about 1 s slower (each file goes through separate tools: `vipsheader`,
`raw-identify`, `ffprobe`, `exiftool` start-up for RAW) and its peak is ~80 MiB higher here (Debian's FFmpeg/libvips
instead of the static FFmpeg and Pillow of 1.5.0). The image is ~120 MB bigger because Debian's FFmpeg brings many
codec libraries and the Intel media drivers. Idle memory, crash isolation, resumable state, remux without
re-encoding and the hardware encoders are the concrete gains.

### On the NAS

Not measured yet (no DXP2800 during development). Procedure in `BENCHMARK.md`.

## Known limitations

- Hardware video encoding (QSV/VAAPI) is implemented and auto-detected with software fallback, but **untested on the
  N100**: quality settings (`VIDEO_QSV_QUALITY` 22, `VIDEO_VAAPI_QP` 22) are starting points to calibrate with
  `archivio-benchmark`. Default stays `software`.
- The `linux/arm64` image is built only on demand (emulated, non-blocking); the NAS is amd64.
- The image is larger than a minimal one because Debian's FFmpeg pulls many codec libraries; accepted for distro
  security updates.
- Weekly rebuild: it brings Debian security updates without human review. It is published only if every check and
  the container test pass. Stopping it would leave security fixes behind; keeping it is the recommended trade-off.
- RAW→JPEG and HDR/4K→SDR Full HD lose information by design; originals are not kept (Matteo's choice; since
  2.0.7 they stay for 30 days as a way back).
