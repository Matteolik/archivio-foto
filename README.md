# Archivio Foto

A small self-hosted web app for a home NAS: from an iPhone (page added to the Home Screen) or a computer you pick a
folder name and photos/videos, and the NAS archives them in `Archivio/Foto/<name>/`:

- ordered by capture date and renamed `<name>_001.jpg`, `<name>_002.mp4`, …, with that date as the date of the file;
- photos as JPEG (HEIC/HEIF/AVIF, RAW/DNG/Apple ProRAW, PNG, WebP, TIFF, GIF, BMP converted; JPEG copied byte for
  byte) keeping EXIF, GPS, capture date and colour profile, with the right orientation;
- videos as MP4 H.264 + AAC that play everywhere (HDR tone-mapped to SDR, at most Full HD by default); videos that
  already match are remuxed without re-encoding;
- existing folder: add to it (files already archived there are skipped and named) or create «<name> (2)»;
- chunked uploads that resume after a dropped connection (fine on cellular), 3 files in parallel, screen kept on;
- if the container restarts, uploads and conversions resume where they stopped;
- a Telegram message when done.

Converting RAW to JPEG and HDR/4K video to SDR Full HD loses information by design: only the converted files are
kept (Matteo's choice). The originals stay on the NAS for 30 days, as a way back if something looks wrong.

## How it runs
One container, one Rust binary (Axum/Tokio) plus libvips, libheif, LibRaw, ExifTool and FFmpeg from Debian. State
in SQLite under `/in-arrivo`. No login: meant for the home network and Tailscale only.

On every new version in `CHANGELOG.md` pushed to `main`, GitHub Actions tests everything and publishes
`ghcr.io/matteolik/archivio-foto:X.Y.Z` and `:latest`; on the NAS Diun sees the new image and the bot installs it.

The compose file for the NAS is `docker-compose.esempio.yaml`. Telegram token and chat ID go only there, on the NAS,
never in this repository.

## Configuration (environment)
| Variable | Default | Meaning |
|---|---|---|
| `QUALITA_JPEG` | 92 | JPEG quality |
| `VIDEO_MAX_LATO` | 1920 | longest video side; 0 = original |
| `VIDEO_ACCELERATION` | software | `auto`, `qsv`, `vaapi` or `software` (needs `/dev/dri/renderD128`) |
| `MAX_CONVERSIONS` | 1 | conversions at the same time (photos + videos) |
| `IMAGE_WORKERS` / `VIDEO_WORKERS` | 1 / 1 | per-type limits inside `MAX_CONVERSIONS` |
| `UPLOAD_PARALLEL` | 3 | files the page uploads in parallel |
| `VIDEO_PIPELINE` | hybrid | `hybrid` (CPU decode and filters, GPU encode) or `gpu` (decode, OpenCL tone mapping, resize and encode on the GPU; tested at startup, CPU fallback per file) |
| `VIDEO_THREADS` | 0 | x264 threads (0 = FFmpeg decides) |
| `GIORNI_NON_ARCHIVIATI` | 30 | days the originals that could not be archived are kept in `/in-arrivo/non-archiviati/` |
| `GIORNI_ORIGINALI` | 30 | days the originals of archived and skipped files are kept in `/in-arrivo/originali/`; 0 = delete at once. At most a tenth of the disk, oldest first |
| `ORE_RIPRESA` | 48 | hours after its last piece during which an interrupted upload can be resumed; then what arrived is kept in `non-archiviati/` |
| `INDIRIZZI_CONSENTITI` | | extra host names (comma separated) the page may be opened from; IP addresses, single names, `.internal`, `.local`, `.lan`, `.home.arpa` and `.ts.net` always work |
| `MAX_FILE_MB` / `MAX_FOTO` | 4096 / 500 | per-file size and files per upload |
| `MIN_LIBERO_GB` | 5 | free space to keep on the `/in-arrivo` disk |
| `TELEGRAM_TOKEN` / `TELEGRAM_CHAT_ID` | – | notifications (optional) |
| `DATABASE_PATH` | `/in-arrivo/archivio.db` | SQLite file |

Developer notes: `CLAUDE.md`. Migration from the Python version: `docs/MIGRATION-RUST.md`; step-by-step NAS guide
(Italian): `docs/GUIDA-NAS.md`.
