# Rules for this repository (Archivio Foto)

Archivio Foto is our own app (Matteo's and Claude's) running on Matteo's NAS (UGREEN DXP2800, UGOS, Intel N100,
8 GB RAM). Diun announces every new `ghcr.io/matteolik/archivio-foto:latest` on Telegram and Matteo installs it with one tap
(TheoBot, since 15/12/2026; no automatic updates), so **whatever reaches `main` reaches the real photos**. The image ships `/usr/local/bin/python`, a shim that only
answers the 1.x compose healthcheck (`scripts/python-healthcheck-compat`); the NAS compose dropped that block on 15/12/2026, the shim stays for older composes.

## Language (about 90% English, 10% Italian)
- **English:** code, identifiers, comments, logs, commits, PRs, `README.md`, this file, technical docs, workflows,
  `CHANGELOG.md` entries.
- **Italian, only where it helps Matteo understand or use the app:** everything the user sees (web page, Telegram
  messages), the `> In breve: …` line under each changelog version, `docs/GUIDA-NAS.md`.
- **Must stay Italian (contract with the NAS and with pages already open on iPhones):** API paths, JSON field names,
  headers `X-Nome-File` / `X-Ultima-Modifica`, environment variables (`QUALITA_JPEG`, `VIDEO_MAX_LATO`, `MAX_FILE_MB`,
  `MAX_FOTO`, `MIN_LIBERO_GB`, `ORE_RIPRESA`, `GIORNI_ORIGINALI`, `INDIRIZZI_CONSENTITI`, `CARTELLA_FOTO`, `CARTELLA_ARRIVO`, `PORTA`, `VERSIONE`, `TELEGRAM_*`), volume paths
  `/foto` and `/in-arrivo`, the on-disk JSON in `/in-arrivo`, the JavaScript in `static/index.html`.

## Versions and publishing (Matteo's choice)
- **Every published change is a version.** In the same commit add at the top of `CHANGELOG.md` a section
  `## [X.Y.Z] – YYYY-MM-DD` with a `> In breve:` line. 2.x since the Rust rewrite (Matteo's choice): minor =
  features, patch = fixes, major only for a rewrite or a required manual step; if a step on the NAS is needed or
  suggested, add an "Action on the NAS" section. Then push to `main`.
- GitHub Actions (`immagine.yml`) reads the version from the changelog, runs all checks and a container test, and
  publishes `:X.Y.Z` + `:latest`, the tag `vX.Y.Z` and the Release (automation approved by Matteo on 14/12/2026).
  If the version already exists it stops. Tags are never created from here (pushing tags from Claude is refused).
- **Ask Matteo before anything reaches GitHub** (his rule, 15/12/2026): pushes to any branch, merges, versions,
  deleting branches or images. Prepare and test locally, describe what will be published, wait for his explicit OK.
- Bigger work happens on a branch with a pull request (`controlli.yml` runs the checks on PRs and publishes
  nothing), merged only with Matteo's OK.
- Dependabot only opens PRs: never auto-merge; updates reach `main` only with tests and a new version.
- No credentials anywhere: Telegram token and chat ID exist only in the compose file on the NAS.

## Architecture
- `src/main.rs` startup (config, SQLite + import of 1.5.0 JSON, resume, worker, cleanup, graceful SIGTERM),
  `archivio-foto health` subcommand for the Docker healthcheck.
- `src/api/` HTTP (Axum): `sessions.rs` (`/api/controlla`, `/api/sessione`, `/api/archivia`, `/api/stato`,
  `/api/ultimi`), `upload.rs` (chunked resumable `PUT/GET /api/foto/{id}/{n}`), `health.rs` (page, icon, manifest,
  `/salute`). Responses must stay byte-compatible in meaning with 1.5.0.
- `src/worker.rs` one session at a time: classify → date → SHA-256 → sort → prepare folder → convert (bounded by
  `MAX_CONVERSIONS`, `IMAGE_WORKERS`, `VIDEO_WORKERS`) → check the output → give it the date of the original → publish strictly in order, numbering at
  publish time. **The worker never deletes an original**: archived and duplicate ones go to `/in-arrivo/originali/`
  (`GIORNI_ORIGINALI`), anything else to `/in-arrivo/non-archiviati/` (`GIORNI_NON_ARCHIVIATI`); only
  `src/archive/originals.rs` deletes them, by age and space. In doubt, archive: a photo twice is harmless, a lost one is not.
- `src/media/` external tools only, as low-priority processes: `image.rs` (libvips), `raw.rs` (LibRaw `dcraw_emu` +
  ExifTool), `video.rs` (FFprobe JSON, remux/HW/software plans, FFmpeg), `metadata.rs` (EXIF: kamadak-exif, but ExifTool for
  TIFF and RAW: a whole file must never go through the memory of the program),
  `process.rs` (spawn, cancel, timeout).
- `src/archive/` naming rules (NFC, case-insensitive folders, Windows names, `(2)`), storage (free space, chown,
  hashing, publish without overwrite), deduplication (per-archive SHA-256 of originals, checked against the content of
  the archived file: a name alone proves nothing), originals (kept for a while).
- `src/persistence.rs` SQLite (sessions, history, fingerprints) + idempotent import of 1.5.0 JSON + JSON mirror of
  fingerprints/recent list for rollback.
- `static/` page, icon (blue `#20588c`, Matteo's choice), manifest — embedded in the binary.

## Build, test, measure
- Needs on the PATH: `vips`, `vipsheader`, `raw-identify`, `dcraw_emu`, `exiftool`, `ffmpeg`, `ffprobe`
  (Debian/Ubuntu: `libvips-tools libheif-plugin-libde265 libraw-bin libimage-exiftool-perl ffmpeg`).
- `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test --release`
  (integration tests in `tests/integration.rs` run the real binary on temp folders with `tests/fixtures/`).
- Run locally: `CARTELLA_FOTO=/tmp/f CARTELLA_ARRIVO=/tmp/a PORTA=8098 MIN_LIBERO_GB=0 target/release/archivio-foto`,
  then drive `static/index.html` with Playwright for UI changes.
- Page test: `python3 tests/tools/page_test.py target/release/archivio-foto [chromium|webkit]` (needs Playwright; not in
  CI yet). Add a test there for every change of the page.
- Container test + RAM measurements: `bash tests/tools/container_smoke.sh <image> <version>` (also run by CI).
- Compare outputs with another build: `python3 tests/tools/compare_outputs.py <dirA> <dirB>` (test-only Python).
- Video benchmark on the NAS: `archivio-benchmark <video>` inside the container (see `docs/BENCHMARK.md`).

## Outside this repository
- Project notes live in the claude.ai Project "Self Hosting": `claude/progetti/archivio-foto.md` (scheda) and one line
  in `claude/novita.md` for every change.
