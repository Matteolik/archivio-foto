# Changelog

All versions of Archivio Foto. Numbering `MAJOR.MINOR.PATCH`: **major** for a rewrite or a change that needs
a manual step on the NAS, **minor** for new features, **patch** for fixes (Matteo's choice: 1.x for the Python
app, 2.x from the Rust rewrite). When an update needs or suggests a manual step on the NAS (compose, folders)
the version has an **Action on the NAS** section.
On every publish, GitHub Actions reads the first version below and creates the tag `vX.Y.Z`, the Release
and the image `ghcr.io/matteolik/archivio-foto:X.Y.Z` (and `:latest`). Releases exist from 1.5.0; older
versions are described only here. Each version has a one-line Italian summary (`In breve`).

## [2.0.2] – 2026-12-15

> In breve: l'invio dall'iPhone non resta più bloccato: se un pezzo non riceve risposta entro 2 minuti, la pagina
> riprova da sola e riparte da dove il NAS era arrivato.

### Fixed
- Upload could hang forever: when the connection stalled without dropping (seen on iPhone Wi-Fi with a 228-file
  upload), `fetch` waited indefinitely, so neither an error nor the automatic retry ever happened. Every request
  from the page now has a time limit (2 minutes per 8 MB chunk, 20 seconds for the other requests); on timeout the
  page asks the NAS how much arrived and resumes from there, like after a dropped connection.

## [2.0.1] – 2026-12-15

> In breve: aggiornamenti di sicurezza e manutenzione delle librerie Rust; nessun cambiamento per chi usa la pagina.

### Changed
- Rust dependencies updated (Dependabot PR #2), including jiff 1.x: two date conversions adapted to its new API.
- CI: checks (format, Clippy, tests, cargo-deny) now also run on pull requests (`controlli.yml`), so Dependabot
  updates are tested before anyone looks at them. The `rust` preview branch, its workflow and the `:rust` image are gone.
- `CLAUDE.md`: nothing is published to GitHub without Matteo's explicit OK.

## [2.0.0] – 2026-12-15

> In breve: versione 2: il programma sul NAS è stato riscritto in Rust. Pagina, nomi dei file, ordine, messaggi
> Telegram e archivi restano uguali; usa molta meno RAM da fermo e riprende tutto dopo un riavvio.

### Action on the NAS (optional, any time)
- The compose `healthcheck:` block written for 1.x (`python -c …`) keeps working through a small compatibility
  shim, so no step is required before the update. It can be removed whenever convenient: the image has its own
  healthcheck (`docker-compose.esempio.yaml` has none). Step-by-step guide in Italian: `docs/GUIDA-NAS.md`.

### Changed
- Backend rewritten from Python to Rust (Axum/Tokio). Same API, same JSON fields and status codes, same page.
- Photos are converted by libvips/libheif, RAW by LibRaw (`dcraw_emu`) with metadata copied by ExifTool,
  videos by FFmpeg/FFprobe from Debian. Each conversion runs in a separate low-priority process: a corrupted
  file can no longer take the server down.
- State in SQLite (`/in-arrivo/archivio.db`). On first start the 1.5.0 JSON files (unfinished sessions, recent
  archives, fingerprints) are imported automatically and never deleted; fingerprints and the recent list are
  still written as JSON so a rollback to 1.5.0 keeps working.
- Files are published with a crash-safe sequence (temp file, fsync, link without overwrite, then database).
- Idle RAM ~9 MB instead of ~38 MB (measured, see `docs/MIGRATION-RUST.md`).

### Added
- Videos that are already H.264 8-bit SDR within the size limit are **remuxed without re-encoding** (no quality
  loss); if only the audio is not AAC stereo, only the audio is converted.
- Optional Intel Quick Sync / VAAPI video encoding (`VIDEO_ACCELERATION=auto|qsv|vaapi|software`, default
  `software`) with automatic fallback to software; `archivio-benchmark` in the image to compare them on the NAS.
- `MAX_CONVERSIONS` (default 1), `IMAGE_WORKERS`, `VIDEO_WORKERS`, `UPLOAD_PARALLEL` (default 3).
- WebP and RAW photos now keep make, model and capture date in the JPEG.
- CI: format, Clippy, tests with real media files, cargo-deny, container test with RAM measurements, Actions
  pinned to commits, Dependabot (pull requests only, never merged automatically).

## [1.5.0] – 2026-12-14

> In breve: versioni numerate con changelog; la versione installata si vede in fondo alla pagina.

### Added
- Numbered versions with a changelog: every update has its Release on GitHub and its image.
- The installed version is shown at the bottom of the page and in the container log.

## [1.4.0] – 2026-12-14

> In breve: si toglie una foto toccando la miniatura; doppioni riconosciuti anche negli archivi vecchi.

### Added
- Tapping a thumbnail (✕) removes that file from the selection.
- Duplicates recognised in archives created before fingerprints: on the first addition the JPEGs already there
  are registered (photos born HEIC and videos are not: the original is gone).

### Maintenance
- GitHub Actions updated (checkout v7, buildx v4, login v4, build-push v7).

## [1.3.0] – 2026-12-14

> In breve: codice su GitHub e immagine pronta; invio a pezzi che riprende, doppioni saltati, ripresa dopo un riavvio.

### Action required on the NAS
- New compose: image `ghcr.io/matteolik/archivio-foto:latest` instead of `python:3.12-slim`; the `app` and `lib`
  folders are no longer needed (only `in-arrivo` stays).

### Added
- Code on GitHub, image built by GitHub Actions on every change and every Monday; the bot installs it.
- 8 MB chunked uploads that resume after a dropped connection (cellular), 3 files in parallel, screen kept on,
  time remaining.
- Upload state saved on disk: after a restart the conversion resumes where it stopped.
- Files already archived in the same folder are recognised and skipped.
- «Esiste già · N file» under the name while typing; tappable recent archives to reuse a name.

### Fixed
- Uploads are refused when less than 5 GB would remain on the apps disk.
- Folder names are case-insensitive; `CON`, `NUL` and similar are refused (Windows).
- If the folder fills up during an upload, «<name> (2)» is used instead of failing.
- The «Dopo la spunta…» text no longer stays stuck when the picker is closed (**Annulla**).
- Libraries are no longer downloaded at startup: the app starts without internet.

## [1.2.0] – 2026-12-14

> In breve: se la cartella esiste già si sceglie se aggiungere o creare «(2)».

- Existing folder: **Aggiungi a quello esistente**, **Crea un nuovo archivio «<nome> (2)»** or **Annulla**.

## [1.1.0] – 2026-12-13

> In breve: nuova grafica e trascinamento dal computer.

- New look (cream and green, dark theme, thumbnails), blue app icon.
- Drag & drop of files and folders from the computer.

## [1.0.0] – 2026-12-13

> In breve: prima versione.

- First version: photos to JPEG 92 (HEIC, RAW, PNG…), videos to MP4 H.264 compatible with everything,
  ordered by capture date, names `<name>_001.jpg`…, Telegram message.
