# Changelog

All versions of Archivio Foto. Numbering `MAJOR.MINOR.PATCH`: **major** for a rewrite or a change that needs
a manual step on the NAS, **minor** for new features, **patch** for fixes (Matteo's choice: 1.x for the Python
app, 2.x from the Rust rewrite). When an update needs or suggests a manual step on the NAS (compose, folders)
the version has an **Action on the NAS** section.
On every publish, GitHub Actions reads the first version below and creates the tag `vX.Y.Z`, the Release
and the image `ghcr.io/matteolik/archivio-foto:X.Y.Z` (and `:latest`). Releases exist from 1.5.0; older
versions are described only here. Each version has a one-line Italian summary (`In breve`).

## [2.1.0] – 2026-12-28

> In breve: i file sul NAS hanno la data dello scatto (o, se manca, quella del file), non più quella dell'invio: da Windows e Mac si ordinano per data
> come gli originali. Vale per i file archiviati da questa versione in poi.

### Added
- **Archived files have the date of the original** (modification time) instead of the day of the archive: the capture
  date (EXIF; `creationdate` or `creation_time` of videos), or the date the browser knows for the file when there is
  none. The capture time zone is honoured when the file has it, otherwise it is the one of the NAS. Dates more than a
  day in the future or typical of a camera with its clock reset (1 January 1980…) are ignored. Linux cannot set a
  creation time, but Samba derives it from this one, so Windows shows the same date in both columns (checked with
  Samba 4.19, not with the one of UGOS). The originals kept in `/in-arrivo` get it too; their 30 days still count from
  the upload.

### Fixed
- RAW files with the capture date outside the Exif block (some DNG, Kodak DCR) lost it in the JPEG.

### Notes
- The numbers in the names follow the local time of each photo, the date of the file is the exact moment: for a trip
  in another time zone, mixing a phone and a camera, the two orders can differ.
- Files archived by earlier versions are not touched: they keep the day of the archive as file date. Their capture date
  is inside the photo, as always.

## [2.0.7] – 2026-12-26

> In breve: una foto non viene più scambiata per un doppione quando il suo nome è passato a un'altra; RAW non
> leggibili, PDF e file con più immagini vengono segnalati e l'originale resta sul NAS; gli originali di tutto quello
> che è stato archiviato restano 30 giorni prima di essere cancellati. L'invio da rete cellulare fa metà delle attese.

### Fixed
- **Photos skipped as "già presenti" although they were not in the archive** (since 1.3.0). A duplicate was recognised
  by the name of the file made from it: after deleting a folder on the NAS (or its last photos) that name could go to
  another photo, and the first one was skipped and its upload deleted. Now the content of the archived file is
  compared too (`file_sha256`, new column in `fingerprints`; 2.0.6 ignores it, so going back works). Fingerprints of
  older versions where one name has two originals are dropped at startup: at worst a photo is archived twice.
- **A RAW that LibRaw cannot develop was archived as its small preview** (160×120 with real DNGs marked as JPEG XL,
  the compression iPhone 16 Pro and later can use for ProRAW). It is now reported and its original kept.
- **Of a file with several pictures only the first was archived, without a word** (multi-page TIFF, HEIC bursts and
  spatial photos): the message now says so and the original is kept. PDFs are no longer turned into a picture of their
  first page.
- **A TIFF or DNG bigger than the memory of the container killed the program, which started again on the same upload
  and died again, forever.** The whole file went through memory just to read its date. ExifTool reads TIFF and RAW
  metadata now: with a 600 MB TIFF the program peaks at 18 MB instead of 588, and a 2 GB one is archived inside
  `mem_limit: 1536m`. As a safety net, an upload on which the program dies 3 times in a row without finishing a file is
  given up: its originals go to `non-archiviati/` and Telegram says so.
- Canon CR3 photos were taken for videos and never archived; LibRaw develops them now.
- RAW files that are not TIFFs (Olympus, Fujifilm, Panasonic, Canon CR3) and DNGs with the date outside the Exif block
  were "senza data" and ended up after all the others.
- Page: dropping folders, one file the computer could not read silently left out everything after it.
- A file copied by hand into the folder during an archive, with the next number, made all the following ones fail; the
  number is now skipped.
- An original with a name longer than 255 bytes could not be moved to `non-archiviati/`; a folder name within 80
  characters but too long in bytes (emoji) was accepted and failed after the upload. It is refused at once now.

### Added
- **Originals of archived and skipped files are kept for 30 days** (`GIORNI_ORIGINALI`, 0 = delete at once) in
  `/in-arrivo/originali/<name> - <id>/`, named after the archived file (`Roma_001 - IMG_1234.HEIC`). They take at most a
  tenth of the disk and leave a tenth free: the oldest uploads go first. This is a way back if a conversion or a skipped
  file turns out wrong, not a second archive.
- The message and the page name the skipped files and what they match (`IMG_1234.HEIC = Roma_001.jpg`; `saltati` in the
  API). When nothing was new the page says «Erano già in archivio» instead of «Archiviate», and «Nessun file archiviato»
  when every file failed.
- `tests/tools/page_test.py`: the page driven in a real browser against the real program.

### Changed
- Page: a photo of a new upload takes one request instead of two (it asked the NAS how much of each file had arrived,
  even when nothing could have). With a 60 ms round trip, 60 photos wait 4.2 s instead of 8.0. Resumed uploads still ask.
- The number of pictures and the type of a file come from a single `vipsheader` call.

## [2.0.6] – 2026-12-24

> In breve: «Ultimi archivi» è un menu a tendina. Se un file non si può archiviare per intero (audio, animazione) o è
> rovinato, l'originale resta sul NAS e te lo dice; le GIF animate diventano video.

### Changed
- Page: the recent archives list is collapsed by default (native `<details>`); choosing an archive closes it again.
- Animated GIFs are archived as MP4 instead of a still JPEG of their first frame.
- Dependencies: tokio 1.55.0 (Dependabot PR #6).

### Fixed
- **Files archived with a loss, silently, and their original deleted:**
  - a video whose only sound track cannot be decoded (Apple spatial audio) was archived mute (since 2.0.4). It still
    is, but the original goes to `non-archiviati/` and the message says so (`avvisi` in the API); the same for
    animated WebP, of which only the first frame can be archived;
  - a truncated or damaged PNG was archived as good, because libvips carries on after read errors. All pictures are
    now read with `fail-on=truncated`: a damaged one is reported and its original kept. libheif does not report
    altered HEIC data, so that case cannot be detected.
- A picture libvips cannot read but FFmpeg can (some TIFFs, JPEG XL) became a one-frame MP4; now it is reported and kept.
- Working data of finished uploads stayed in the database forever; it is dropped after 12 hours (summaries stay).

### Added
- CI runs the image with reduced privileges too (`container_hardened.sh`).

## [2.0.5] – 2026-12-23

> In breve: un invio lasciato a metà non si perde più in silenzio, un file problematico non blocca più tutti gli altri,
> un video convertito male viene rifatto col processore, e i messaggi Telegram non recapitati vengono ritentati.

### Fixed
- **Uploads left half-way were deleted after 48 hours, complete originals included, without a word.** They now go to
  `non-archiviati/` and Telegram says how many and where. The 48 hours (`ORE_RIPRESA`) count from the last piece
  received, not from the start of the upload.
- **One bad file blocked the whole upload.** Files over `MAX_FILE_MB` are left out when chosen, with a notice; when an
  upload stops, "Archivia quelli arrivati" archives what is on the NAS and lists the rest by name
  (`POST /api/archivia/{id}?parziale=1`).
- **A converted video that FFmpeg reported as fine but failed our check was discarded** without trying software
  encoding. The check is now part of the conversion, so every hardware or copy failure falls back to software.
- A restart between the last byte of a file and its closing made that file impossible to complete (400 on the empty
  piece). The file is now closed, in a task that a dropped connection cannot interrupt.
- Intermediate files of a conversion cut by a power loss (`.raw.tiff`, `.rot.v`) stayed hidden in the archive.
- After a crash during publishing the file was also counted as "già presente" in the final message.
- Half-received `.parte` files in orphan folders were kept as if they were originals.
- Page: an upload no longer on the NAS left a screen without buttons; a NAS not answering for a while made the page
  forget the upload; one unstable upload kept later ones at one file at a time.
- Dependabot: reqwest 0.13 (not wanted, see 2.0.3) made the whole Rust group fail, so no update was proposed.

### Added
- Telegram messages that cannot be delivered are saved and retried every 5 minutes for 24 hours, also after a restart.
- The API answers only its own page: `Origin` must match the host, and the host must be an IP address, a local name or
  one listed in `INDIRIZZI_CONSENTITI` (against cross-site requests and DNS rebinding).
- `/salute` also checks that the database is writable and that the SSD has `MIN_LIBERO_GB` free.

## [2.0.4] – 2026-12-19

> In breve: dall'iPhone gli invii grandi non dovrebbero più bloccarsi intorno ai 750 MB: un file alla volta, miniature
> tolte dalla memoria durante l'invio, e il NAS scrive nel log a che punto è arrivato ogni invio. Un invio interrotto
> si può riprendere per 48 ore invece di 12.

### Fixed
- Large uploads from the iPhone stopped around 750 MB without any error, both in Safari and from the Home Screen
  icon, while the same upload from a computer worked; the page itself froze, so even the 2-minute retry of 2.0.2
  never ran. Most likely cause: Safari's per-page memory limit. Changes:
  - on iPhone/iPad the page uploads one file at a time (computers keep `UPLOAD_PARALLEL`, default 3);
  - after 2 connection errors any device drops to one file at a time until the end of the upload;
  - the 11 thumbnails (each decoded photo takes tens of MB) are removed and their memory released when the upload
    starts.

- An upload left half-way could be resumed for 12 hours only; it is now kept for 48 hours (the half-sent files take
  some GB on the SSD meanwhile).
- Upload folders of finished 1.5.0 sessions were never removed by the hourly cleanup (the old `stato.json` counted
  as an original); only complete originals (`0007`, …) count now.

- Videos whose first audio track is Apple spatial audio (APAC, recent iPhones), which FFmpeg cannot decode, could
  fail to convert. The first audio track FFmpeg can decode is used instead; with none, the video is archived without
  sound instead of failing.
- Videos from cameras other than the iPhone carry only a UTC time, which was converted to Italian time: on a trip
  abroad they were sorted hours away from the photos. They now take the time zone of the photos of the same upload
  (the most common EXIF `OffsetTimeOriginal`).

- The Monday rebuild reused the cached apt layer while the Debian base image was unchanged, so security updates of
  FFmpeg, libvips and the other tools could arrive weeks late. The scheduled rebuild now runs without cache.

### Added
- Monthly check (`intel-opencl.yml`) of the Intel OpenCL runtime pinned in the Dockerfile, which Dependabot cannot
  see: when Intel publishes a newer release it opens an issue; the update stays manual (versions, SHA-256, tests).
- Log line `upload progress` every 100 MB received per upload (and when the last file arrives), and `chunk
  interrupted` when a chunk stops half-way: if a page stops again, the log shows whether data was still arriving.

## [2.0.3] – 2026-12-15

> In breve: i file che non si riescono ad archiviare non si perdono più (restano sul NAS per 30 giorni), FFmpeg
> bloccato non ferma più la coda, ogni file convertito viene controllato prima di finire in archivio, un invio
> interrotto si riprende riscegliendo le stesse foto, e i video possono passare tutti dalla GPU (da provare).
> Numero 2.0.3 per scelta di Matteo, anche se contiene funzioni nuove.

### Action on the NAS (optional)
- After installing, nothing is required. To move videos entirely to the GPU, first run the colour check
  (`archivio-benchmark`, see `docs/BENCHMARK.md` and `docs/GUIDA-NAS.md`), then add `VIDEO_PIPELINE=gpu` to the
  compose and recreate the Project.

### Fixed
- **Originals were deleted when they could not be archived**: a failed conversion, or an archive stopped by an
  error (for example the archive disk almost full), removed the uploaded files at the end. They are now moved, with
  their original names, to `/in-arrivo/non-archiviati/<name> - <id>/` and deleted after `GIORNI_NON_ARCHIVIATI` days
  (30). The page and Telegram say how many and where. Leftover upload folders found at startup are kept the same way
  (`recuperati - <id>`) instead of being deleted; finished uploads still holding files are never deleted.
- **A copy of a failed file was skipped as a duplicate**: when the same content was sent twice in one upload and the
  first copy failed, the second was counted as "already archived". It is now converted in its own right.
- **A stuck FFmpeg blocked the whole queue**: videos had no time limit. A watchdog now stops FFmpeg when its output
  time does not move for 10 minutes; the file falls back to software (or is reported and kept).
- **Converted files were published without a check**. Videos: readable, H.264, within `VIDEO_MAX_LATO`, same
  duration as the original (1 s or 1%), audio kept. Photos: complete JPEG (start and end markers), orientation
  upright; copied JPEGs must have the original's size. A failed check means "not archived" (original kept).
- **Database write failure after publishing**: it was only logged and the archive went on. The archive now stops
  (the file just published stays), pending conversions are stopped and their temp files removed, the remaining
  originals are kept.
- Publishing without hard links now uses an atomic `renameat2(RENAME_NOREPLACE)` instead of check-then-rename.
- Crash recovery also checks the size of a file found under the name being published, not only that it exists.
- Folder sync errors after publishing are logged instead of ignored.
- Page: a double tap on Archivia could create two uploads; the button is now disabled while starting.
- Page: when iOS no longer gives access to the chosen photos (long time in background) the page said "Load failed"
  after 15 retries; it now detects it and asks to choose the photos again.
- `rust-version` was 1.80 but the dependencies need 1.89.

### Added
- **Resume an interrupted upload**: the page remembers the list of files (name and size). After a reload, a closed
  tab or lost file access it says "N of M already on the NAS", the user chooses the same photos again and only the
  missing ones are sent (`/api/stato` now also returns `arrivati`).
- **Full GPU video pipeline** (`VIDEO_PIPELINE=gpu`, default `hybrid`): VAAPI decode, rotation with `transpose_vaapi`,
  HDR→SDR with `tonemap_opencl` (handles the iPhone's HLG; `tonemap_vaapi` and `vpp_qsv` do not), `scale_vaapi`,
  `h264_qsv`. Tested at startup; per-file fallback to software. The image now contains Intel's OpenCL runtime
  (official .deb files pinned by SHA-256, not packaged in Debian trixie).
- `archivio-benchmark`: software / hybrid / GPU timings and, for HDR, a colour check (CPU vs GPU tone mapping, both
  x264 CRF 12) with a side-by-side video next to the source.
- `VIDEO_THREADS` (x264 threads, 0 = automatic), `GIORNI_NON_ARCHIVIATI` (30).
- CI publishes exactly the image that passed the container test (no second build), and also tags it
  `:X.Y.Z-YYYYMMDD`, a tag that never moves, for exact rollbacks (`:X.Y.Z` is rebuilt every Monday).

### Not done
- reqwest 0.13: its `rustls` feature pulls in aws-lc (C build with cmake); the lean alternative needs a manual crypto
  provider. Stays on 0.12 (no known issues) until there is a reason.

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
