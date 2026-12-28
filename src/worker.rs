//! Conversion worker: one session at a time, in the order they were queued.
//!
//! Inside a session, photos and videos can convert in parallel (`IMAGE_WORKERS`, `VIDEO_WORKERS`,
//! within the global `MAX_CONVERSIONS` budget, 1 by default) into hidden temp files, but they are *published* strictly in chronological order, and the number
//! is assigned at publish time. So parallelism never changes names or order, and a failed file never
//! leaves a gap (same numbering as 1.5.0).

use crate::app::App;
use crate::archive::deduplication::Index;
use crate::archive::{naming, originals, storage};
use crate::media::{self, metadata, video, Kind};
use crate::persistence::Fingerprint;
use crate::session::{now_secs, Mode, State};
use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// Times in a row the program may die (killed, out of memory) on an upload before giving it up.
const MAX_CRASHES: u32 = 3;

enum Failure {
    /// Shutdown in progress: the session stays queued and resumes at the next start.
    Interrupted,
    Fatal(String),
}

impl<E: std::fmt::Display> From<E> for Failure {
    fn from(e: E) -> Self {
        Failure::Fatal(e.to_string())
    }
}

struct Item {
    n: u32,
    original_name: String,
    path: PathBuf,
    kind: Kind,
    orientation: u32,
    dated: bool,
    sha256: Option<String>,
    key: (DateTime, u32, String, u32),
    /// Date given to the archived file: the capture, else the date the browser knew for the file. `None`
    /// (nothing known, or in the future because of a wrong clock) leaves the day of the archive.
    file_date: Option<SystemTime>,
}

/// The converted temporary file and the SHA-256 of its content.
type Converted = Result<(PathBuf, String), String>;

enum Action {
    /// Already in this archive, as the file with this name.
    Duplicate(String),
    /// Same content (SHA-256) as an earlier file of this upload: skipped only if that one gets archived.
    SameAs(String),
    Convert(JoinHandle<Converted>),
}

/// Where an upload is archived, and the last number taken there.
struct Destination {
    name: String,
    folder: PathBuf,
    owner: Option<(u32, u32)>,
    digits: usize,
    number: u64,
}

impl Destination {
    fn new(app: &App, name: String, files: usize) -> Self {
        let photos = &app.cfg.photos_dir;
        let number = naming::folder_contents(photos, &name)
            .map(|c| c.0)
            .unwrap_or(0);
        Self {
            folder: photos.join(&name),
            owner: storage::owner_of(photos),
            digits: (number + files as u64).to_string().len().max(3),
            number,
            name,
        }
    }

    fn temp(&self, id: &str, n: u32) -> PathBuf {
        self.folder.join(format!(".{id}_{n:04}.parziale"))
    }
}

pub async fn run(app: Arc<App>, mut queue: mpsc::UnboundedReceiver<String>) {
    loop {
        let id = tokio::select! {
            id = queue.recv() => match id { Some(id) => id, None => break },
            _ = app.cancel.cancelled() => break,
        };
        let Some(snapshot) = app.snapshot(&id) else {
            continue;
        };
        if snapshot.state != State::Queued {
            continue;
        }
        match execute(&app, &id).await {
            Err(Failure::Interrupted) => {
                app.change(&id, |s| s.crashes = 0).await;
                tracing::info!(session = %id, "interrupted by shutdown, will resume at next start");
                break;
            }
            Err(Failure::Fatal(e)) => {
                tracing::error!(session = %id, error = %e, "archive failed");
                let name = snapshot.name.clone();
                settle_originals(&app, &id);
                let kept = app
                    .snapshot(&id)
                    .and_then(|s| s.kept)
                    .map(|k| kept_line(&app, &k));
                app.update(&id, |s| {
                    s.state = State::Failed;
                    s.message = format!("Errore imprevisto: {e}");
                    if let Some(k) = &kept {
                        s.message.push('\n');
                        s.message.push_str(k);
                    }
                });
                let mut text = format!("⚠️ Archivio foto: «{name}» non completato ({e})");
                if let Some(k) = kept {
                    text.push('\n');
                    text.push_str(&k);
                }
                app.notify(&text).await;
                finish(&app, &id).await;
            }
            Ok(()) => finish(&app, &id).await,
        }
    }
}

async fn finish(app: &App, id: &str) {
    settle_originals(app, id);
    app.update(id, |s| {
        s.detail.clear();
        s.finished = Some(now_secs());
    });
    let dir = app.cfg.upload_dir.join(id);
    // Only originals count (a 1.5.0 `stato.json` or a stray `.part` does not).
    let left = app
        .snapshot(id)
        .map(|s| s.received.values().filter(|r| r.path.is_file()).count())
        .unwrap_or(0);
    if left == 0 {
        let _ = tokio::fs::remove_dir_all(&dir).await;
    } else {
        // Never delete an original that could not be moved to the kept folder.
        tracing::warn!(session = %id, files = left, folder = %dir.display(), "originals left in the upload folder");
    }
    app.save_finished(id).await;
}

/// Name in `originali/` of an original archived as `file_name`: next to each other in the same order.
fn kept_name(file_name: &str, original_name: &str) -> Option<String> {
    let stem = file_name
        .rsplit_once('.')
        .map_or(file_name, |(stem, _)| stem);
    Some(format!("{stem} - {original_name}"))
}

/// Empties the upload folder without deleting anything: the originals of what is in the archive go to
/// `originali/` (for `GIORNI_ORIGINALI`), all the others to `non-archiviati/` (for `GIORNI_NON_ARCHIVIATI`,
/// and the messages say so), each in a folder `<name> - <id>`.
pub fn settle_originals(app: &App, id: &str) {
    let Some(s) = app.snapshot(id) else { return };
    let folder = format!("{} - {}", s.name.replace(['/', '\\'], "_"), id);
    let archived = app.cfg.originals_dir().join(&folder);
    let failed = app.cfg.kept_dir().join(&folder);
    let mut moved = 0u32;
    for r in s.received.values().filter(|r| r.path.is_file()) {
        match &r.kept_name {
            Some(name) => {
                let kept = app.cfg.originals_days > 0
                    && originals::keep(&r.path, &archived, name)
                        .inspect_err(|e| tracing::warn!(file = %r.original_name, error = %e, "original not kept"))
                        .is_ok();
                if !kept {
                    let _ = std::fs::remove_file(&r.path); // it is in the archive
                }
            }
            None => match originals::keep(&r.path, &failed, &r.original_name) {
                Ok(_) => moved += 1,
                Err(e) => {
                    tracing::error!(file = %r.original_name, error = %e, "could not keep original")
                }
            },
        }
    }
    if moved > 0 {
        let _ = storage::sync_dir(&failed);
        tracing::info!(session = %id, files = moved, folder = %failed.display(), "originals not archived kept");
        app.update(id, |s| {
            let before = s.kept.as_ref().map(|k| k.0).unwrap_or(0);
            s.kept = Some((before + moved, format!("non-archiviati/{folder}")));
        });
    }
}

/// The line added to the messages when originals were kept.
pub fn kept_line(app: &App, kept: &(u32, String)) -> String {
    format!(
        "📁 Originali tenuti sul NAS: {}, in in-arrivo/{} (per {} giorni)",
        kept.0, kept.1, app.cfg.kept_days
    )
}

/// See `Item::file_date`.
fn file_date(
    captured: Option<jiff::Timestamp>,
    subsec_ms: u32,
    modified_ms: i64,
) -> Option<SystemTime> {
    let latest = SystemTime::now() + Duration::from_secs(86_400);
    let captured = captured.map(|t| t.as_millisecond() + i64::from(subsec_ms));
    [captured, Some(modified_ms).filter(|ms| *ms > 0)]
        .into_iter()
        .flatten()
        .filter_map(|ms| {
            let distance = Duration::from_millis(ms.unsigned_abs());
            if ms < 0 {
                UNIX_EPOCH.checked_sub(distance)
            } else {
                UNIX_EPOCH.checked_add(distance)
            }
        })
        .find(|date| *date <= latest)
}

fn local_from_ms(ms: i64) -> Option<DateTime> {
    if ms <= 0 {
        return None;
    }
    let ts = jiff::Timestamp::from_millisecond(ms).ok()?;
    Some(ts.to_zoned_datetime(TimeZone::system()).datetime())
}

/// Disk check, classification, dates and fingerprints for the files still to do.
async fn analyse(app: &App, id: &str) -> Result<Vec<Item>, Failure> {
    let snapshot = app
        .snapshot(id)
        .ok_or(Failure::Fatal("sessione sparita".into()))?;
    let pending: Vec<_> = snapshot
        .received
        .iter()
        .filter(|(_, r)| !r.done)
        .map(|(n, r)| (*n, r.clone()))
        .collect();
    let occupied: u64 = pending
        .iter()
        .map(|(_, r)| std::fs::metadata(&r.path).map(|m| m.len()).unwrap_or(0))
        .sum();
    if storage::free_bytes(&app.cfg.photos_dir) < occupied.saturating_mul(3) + 1024 * 1024 * 1024 {
        return Err(Failure::Fatal(
            "spazio quasi finito sul disco dell'Archivio".into(),
        ));
    }
    let mut items = Vec::with_capacity(pending.len());
    let mut offsets: Vec<Option<i32>> = Vec::new();
    for (n, r) in pending {
        if app.cancel.is_cancelled() {
            return Err(Failure::Interrupted);
        }
        let kind = media::classify(&r.path, &app.cancel).await;
        let slow = match &kind {
            Kind::Raw => true,
            Kind::Image(p) => p.tiff,
            _ => false,
        };
        let from_exiftool = if slow {
            Some(metadata::read_tiff_or_raw(&r.path, &app.cancel).await)
        } else {
            None
        };
        let path = r.path.clone();
        let (exif, sha) = tokio::task::spawn_blocking(move || {
            let exif = from_exiftool.unwrap_or_else(|| metadata::read(&path));
            let sha = storage::sha256_file(&path).ok();
            (exif, sha)
        })
        .await
        .unwrap_or_default();
        if !matches!(kind, Kind::Video(_) | Kind::Unsupported(_)) {
            offsets.push(exif.offset_minutes);
        }
        let (taken, subsec) = match &kind {
            Kind::Video(v) => (v.taken, 0),
            Kind::Unsupported(_) => (None, 0),
            _ => (exif.taken, exif.subsec_ms),
        };
        let captured = match &kind {
            Kind::Video(v) => v.taken_at,
            _ => taken.and_then(|t| metadata::instant(t, exif.offset_minutes)),
        }
        .filter(|_| !taken.is_some_and(metadata::is_placeholder));
        let file_date = file_date(captured, subsec, r.modified_ms);
        if let Some(date) = file_date {
            // The original too, for as long as it is kept.
            if let Err(e) = storage::set_file_date(&r.path, date) {
                tracing::warn!(file = %r.original_name, error = %e, "date of the original not set");
            }
        }
        let dated = taken.is_some();
        let when = taken
            .or_else(|| local_from_ms(r.modified_ms))
            .unwrap_or(DateTime::MAX);
        items.push(Item {
            n,
            original_name: r.original_name.clone(),
            path: r.path.clone(),
            orientation: exif.orientation,
            kind,
            dated,
            key: (when, subsec, r.original_name.to_lowercase(), n),
            sha256: sha.or(r.sha256.clone()),
            file_date,
        });
    }
    // Videos with only a UTC time (cameras other than the iPhone) are put in the time zone the photos
    // of this upload were taken in, so a trip abroad keeps photos and videos in the right order.
    let mut counts: HashMap<i32, usize> = HashMap::new();
    for o in offsets.iter().flatten() {
        *counts.entry(*o).or_default() += 1;
    }
    if let Some((&minutes, _)) = counts.iter().max_by_key(|(_, c)| **c) {
        if let Ok(offset) = jiff::tz::Offset::from_seconds(minutes * 60) {
            for it in items.iter_mut() {
                if let Kind::Video(v) = &it.kind {
                    if let Some(ts) = v.taken_utc {
                        it.key.0 = offset.to_datetime(ts);
                    }
                }
            }
        }
    }
    items.sort_by(|a, b| a.key.cmp(&b.key));
    Ok(items)
}

/// Our temporary files: `.<session>_<index>.<anything>` (`.parziale`, and the intermediate `.raw.tiff`
/// and `.rot.v` of a conversion interrupted by a power cut).
fn is_temp_name(name: &str) -> bool {
    let b = name.as_bytes();
    b.len() > 19
        && b[0] == b'.'
        && crate::api::is_session_id(name.get(1..13).unwrap_or(""))
        && b[13] == b'_'
        && b[14..18].iter().all(u8::is_ascii_digit)
        && b[18] == b'.'
}

/// Only one session converts at a time, so any temporary file found before starting is a leftover.
fn remove_temp_files(folder: &Path) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for e in entries.flatten() {
        if is_temp_name(&e.file_name().to_string_lossy()) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Creates or reuses the destination folder and removes leftover temporary files.
fn prepare_folder(app: &App, id: &str) -> Result<String, Failure> {
    let s = app
        .snapshot(id)
        .ok_or(Failure::Fatal("sessione sparita".into()))?;
    let photos = &app.cfg.photos_dir;
    let owner = storage::owner_of(photos);
    let name = if s.started {
        let folder = photos.join(&s.name);
        std::fs::create_dir_all(&folder)?;
        s.name.clone()
    } else {
        match naming::find_folder(photos, &s.name) {
            None => {
                std::fs::create_dir(photos.join(&s.name))?;
                storage::give_owner(&photos.join(&s.name), owner);
                s.name.clone()
            }
            Some(real)
                if s.mode != Mode::Append
                    && naming::folder_contents(photos, &real)
                        .map(|c| c.0)
                        .unwrap_or(0)
                        > 0 =>
            {
                // Someone filled it meanwhile: no error, a new folder instead.
                let free = naming::free_name(photos, &s.name);
                std::fs::create_dir(photos.join(&free))?;
                storage::give_owner(&photos.join(&free), owner);
                app.update(id, |s| s.renamed = true);
                free
            }
            Some(real) => real,
        }
    };
    if !storage::is_within(photos, &photos.join(&name)) {
        return Err(Failure::Fatal("cartella fuori dall'archivio".into()));
    }
    remove_temp_files(&photos.join(&name));
    app.update(id, |s| {
        s.folder_display = format!("{}/{}", app.cfg.display_root, name);
        s.name = name.clone();
        s.started = true;
    });
    Ok(name)
}

/// A file published just before a crash: its final name was recorded before the rename.
async fn reconcile_publishing(app: &App, id: &str, folder: &Path, archive: &str) {
    let Some(s) = app.snapshot(id) else { return };
    for (n, r) in s.received.iter().filter(|(_, r)| !r.done) {
        let Some(final_name) = r.publishing.clone() else {
            continue;
        };
        let n = *n;
        let on_disk = std::fs::metadata(folder.join(&final_name))
            .ok()
            .map(|m| m.len());
        let ours = match (on_disk, r.publishing_size) {
            (Some(len), Some(expected)) => len == expected,
            (Some(_), None) => true, // marker written by 2.0.0–2.0.2 (no size recorded)
            (None, _) => false,
        };
        if on_disk.is_some() && !ours {
            tracing::warn!(session = %id, file = %final_name, "a file with this name exists but is not ours: not counted");
        }
        if ours {
            let published = folder.join(&final_name);
            let content = tokio::task::spawn_blocking(move || storage::sha256_file(&published));
            let file = Fingerprint {
                sha256: r.sha256.clone().unwrap_or_default(),
                file_name: final_name.clone(),
                file_sha256: content.await.ok().and_then(Result::ok),
            };
            app.update(id, |s| {
                let mut kept = kept_name(&final_name, &r.original_name);
                if r.keep_original {
                    kept = None;
                    s.warnings
                        .push(format!("{}: archiviato solo in parte", r.original_name));
                }
                s.names.push(final_name.clone());
                if final_name.ends_with(".mp4") {
                    s.videos += 1;
                }
                s.close(n, kept);
            });
            if let Err(e) = app.save_published(id, archive, file).await {
                tracing::error!(error = %e, "could not record reconciled file");
            }
            tracing::info!(session = %id, file = %final_name, "reconciled a file published before the restart");
        } else {
            app.update(id, |s| {
                if let Some(r) = s.received.get_mut(&n) {
                    r.publishing = None;
                }
            });
        }
    }
    app.save(id).await;
}

/// What the archived version of a file lacks, if anything: then its original is kept as well.
fn missing_part(kind: &Kind) -> Option<String> {
    match kind {
        Kind::Video(v) if v.audio_unusable => {
            Some("audio non leggibile, archiviato senza suono".into())
        }
        Kind::Image(p) if p.frames > 1 && p.can_move => {
            Some("animazione, archiviato solo il primo fotogramma".into())
        }
        Kind::Image(p) if p.frames > 1 => Some(format!(
            "contiene {} immagini, archiviata solo la prima",
            p.frames
        )),
        _ => None,
    }
}

fn spawn_conversion(app: &Arc<App>, id: &str, item: &Item, temp: PathBuf) -> JoinHandle<Converted> {
    let app = Arc::clone(app);
    let id = id.to_string();
    let kind = item.kind.clone();
    let src = item.path.clone();
    let name = item.original_name.clone();
    let orientation = item.orientation;
    tokio::spawn(async move {
        let slots = if kind.is_video() {
            &app.video_slots
        } else {
            &app.image_slots
        };
        let _permit = tokio::select! {
            p = slots.acquire() => p.map_err(|e| e.to_string())?,
            _ = app.cancel.cancelled() => return Err("interrotto".into()),
        };
        let _global = tokio::select! {
            p = app.conversion_slots.acquire() => p.map_err(|e| e.to_string())?,
            _ = app.cancel.cancelled() => return Err("interrotto".into()),
        };
        let q = app.cfg.jpeg_quality;
        let started = std::time::Instant::now();
        let result = match &kind {
            Kind::Jpeg => tokio::fs::copy(&src, &temp)
                .await
                .map(|_| ())
                .map_err(|e| e.to_string()),
            Kind::Image(p) => {
                media::image::to_jpeg(&src, &temp, q, p.heif, orientation, &app.cancel)
                    .await
                    .map_err(|e| format!("immagine non convertita, forse rovinata: {e}"))
            }
            Kind::Raw => media::raw::to_jpeg(&src, &temp, q, &app.cancel)
                .await
                .map_err(|e| e.to_string()),
            Kind::Video(info) => {
                app.set_detail(&id, format!("video {name}: 0%"));
                let progress = {
                    let app = Arc::clone(&app);
                    let id = id.clone();
                    let name = name.clone();
                    move |pc: u32| app.set_detail(&id, format!("video {name}: {pc}%"))
                };
                video::convert(
                    &src,
                    &temp,
                    info,
                    &app.cfg,
                    app.encoder(),
                    app.gpu_pipeline(),
                    &progress,
                    &app.cancel,
                )
                .await
                .map(|plan| tracing::info!(file = %name, ?plan, "video archived"))
            }
            Kind::Unsupported(reason) => Err((*reason).to_string()),
        };
        // Check the result before it can be published; videos were already checked by `video::convert`,
        // which can still retry in software. Its content is what recognises the archived file later.
        let result = match result {
            Ok(()) => {
                let (t, s, copied) = (temp.clone(), src.clone(), matches!(kind, Kind::Jpeg));
                let video = kind.is_video();
                tokio::task::spawn_blocking(move || {
                    if !video {
                        media::check_photo(&t, &s, copied)?;
                    }
                    storage::sha256_file(&t).map_err(|e| e.to_string())
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()))
            }
            Err(e) => Err(e),
        };
        match result {
            Ok(content) => {
                if !kind.is_video() {
                    tracing::info!(file = %name, seconds = started.elapsed().as_secs_f32(), "photo converted");
                }
                Ok((temp, content))
            }
            Err(e) => {
                let _ = tokio::fs::remove_file(&temp).await;
                Err(if app.cancel.is_cancelled() {
                    "interrotto".into()
                } else {
                    e
                })
            }
        }
    })
}

async fn execute(app: &Arc<App>, id: &str) -> Result<(), Failure> {
    // Counted before starting and cleared by every file done: it only grows if the program dies here.
    let before = app
        .change(id, |s| {
            s.state = State::Converting;
            s.crashes += 1;
        })
        .await
        .ok_or(Failure::Fatal("sessione sparita".into()))?;
    if before.crashes > MAX_CRASHES {
        return Err(Failure::Fatal(format!(
            "il programma si è interrotto {MAX_CRASHES} volte di seguito su questo invio"
        )));
    }
    if before.started {
        // Before listing the files still to do, or an already published one would count as a duplicate.
        let folder = app.cfg.photos_dir.join(&before.name);
        reconcile_publishing(app, id, &folder, &before.name).await;
    }
    let items = analyse(app, id).await?;
    // Remember fingerprints: needed to reconcile a publish interrupted by a crash.
    app.update(id, |s| {
        for it in &items {
            if let (Some(r), Some(h)) = (s.received.get_mut(&it.n), &it.sha256) {
                r.sha256 = Some(h.clone());
            }
        }
    });
    let name = prepare_folder(app, id)?;
    app.save(id).await;
    let mut dest = Destination::new(app, name, items.len());
    let twins = find_twins(app, id, &dest, &items).await?;
    let actions = plan(app, id, &dest, &items, &twins);
    publish_all(app, id, &mut dest, &items, actions).await?;

    settle_originals(app, id);
    let snapshot = app
        .snapshot(id)
        .ok_or(Failure::Fatal("sessione sparita".into()))?;
    let mut message = summary_message(&snapshot);
    if let Some(k) = &snapshot.kept {
        message.push('\n');
        message.push_str(&kept_line(app, k));
    }
    tracing::info!(session = %id, message = %message.replace('\n', " | "), "done");
    app.update(id, |s| {
        s.state = State::Done;
        s.message = message.clone();
    });
    app.notify(&message).await;
    Ok(())
}

/// Which of these files are in the folder already: SHA-256 of the original → name of the archived file.
/// The first time, the JPEGs already there are learned.
async fn find_twins(
    app: &Arc<App>,
    id: &str,
    dest: &Destination,
    items: &[Item],
) -> Result<HashMap<String, String>, Failure> {
    let originals: HashSet<String> = items.iter().filter_map(|it| it.sha256.clone()).collect();
    let (app2, id2) = (Arc::clone(app), id.to_string());
    let (folder, name) = (dest.folder.clone(), dest.name.clone());
    let twins = tokio::task::spawn_blocking(move || {
        let mut index = Index::load(&app2.db, &name);
        index.learn_existing(&app2.db, &folder, &name, &|i, n| {
            app2.set_detail(&id2, format!("controllo dei file già presenti: {i} di {n}"))
        });
        let total = originals.len();
        originals
            .into_iter()
            .enumerate()
            .filter_map(|(i, h)| {
                app2.set_detail(
                    &id2,
                    format!("confronto con l'archivio: {} di {total}", i + 1),
                );
                let twin = index.twin(&folder, &h)?.to_string();
                Some((h, twin))
            })
            .collect()
    })
    .await?;
    app.set_detail(id, String::new());
    Ok(twins)
}

/// Duplicates are skipped, everything else starts converting (bounded by the slots).
fn plan(
    app: &Arc<App>,
    id: &str,
    dest: &Destination,
    items: &[Item],
    twins: &HashMap<String, String>,
) -> Vec<Action> {
    let mut seen = HashSet::new();
    items
        .iter()
        .map(|it| {
            let original = it.sha256.as_deref();
            if let Some(twin) = original.and_then(|h| twins.get(h)) {
                return Action::Duplicate(twin.clone());
            }
            match original {
                Some(h) if !seen.insert(h) => Action::SameAs(h.to_string()),
                _ => Action::Convert(spawn_conversion(app, id, it, dest.temp(id, it.n))),
            }
        })
        .collect()
}

/// Publishes strictly in chronological order. Stops only at a shutdown or if the database cannot be written.
async fn publish_all(
    app: &Arc<App>,
    id: &str,
    dest: &mut Destination,
    items: &[Item],
    actions: Vec<Action>,
) -> Result<(), Failure> {
    // Contents archived by this upload, with their names: a later copy of one of them is a duplicate.
    let mut archived: HashMap<String, String> = HashMap::new();
    let mut queue = items.iter().zip(actions);
    while let Some((it, action)) = queue.next() {
        let conversion = match action {
            Action::Convert(conversion) => conversion,
            Action::SameAs(h) if !archived.contains_key(&h) => {
                // The first copy was not archived: this one gets its own chance.
                spawn_conversion(app, id, it, dest.temp(id, it.n))
            }
            Action::Duplicate(twin) => {
                skip(app, id, it, &twin).await;
                continue;
            }
            Action::SameAs(h) => {
                skip(app, id, it, &archived[&h]).await;
                continue;
            }
        };
        let converted = conversion
            .await
            .unwrap_or_else(|e| Err(format!("errore interno: {e}")));
        if app.cancel.is_cancelled() {
            return Err(Failure::Interrupted);
        }
        let published = match converted {
            Ok((temp, content)) => publish(app, id, dest, it, &temp, content).await,
            Err(reason) => Err(reason),
        };
        match published {
            Ok(file) => {
                archived.insert(file.sha256.clone(), file.file_name.clone());
                if let Err(e) = app.save_published(id, &dest.name, file).await {
                    // Going on would archive files the database does not know about (no duplicate
                    // detection, wrong numbering after a restart).
                    tracing::error!(error = %e, "could not record published file: archive stopped");
                    for (it, action) in queue {
                        if let Action::Convert(conversion) = action {
                            conversion.abort();
                            let _ = conversion.await;
                        }
                        let _ = std::fs::remove_file(dest.temp(id, it.n));
                    }
                    return Err(Failure::Fatal(format!("database non scrivibile: {e}")));
                }
            }
            Err(reason) => {
                tracing::warn!(file = %it.original_name, %reason, "file not archived");
                app.change(id, |s| {
                    s.errors.push(format!("{}: {reason}", it.original_name));
                    s.close(it.n, None);
                })
                .await;
            }
        }
    }
    Ok(())
}

/// A file that is in the archive already, as `twin`.
async fn skip(app: &App, id: &str, it: &Item, twin: &str) {
    app.change(id, |s| {
        s.duplicates += 1;
        s.skipped.push(format!("{} = {twin}", it.original_name));
        s.close(it.n, Some(format!("saltato - {}", it.original_name)));
    })
    .await;
}

/// Gives the converted file the next free number in the folder and updates the session (in memory: the
/// caller saves it together with the fingerprint).
async fn publish(
    app: &App,
    id: &str,
    dest: &mut Destination,
    it: &Item,
    temp: &Path,
    content: String,
) -> Result<Fingerprint, String> {
    let ext = if it.kind.is_video() { "mp4" } else { "jpg" };
    let size = std::fs::metadata(temp).map(|m| m.len()).ok();
    let missing = missing_part(&it.kind);
    if let Some(date) = it.file_date {
        // Before publishing, which writes it to disk together with the file. Without it the photo is safe
        // anyway: only the date is wrong.
        if let Err(e) = storage::set_file_date(temp, date) {
            tracing::warn!(file = %it.original_name, error = %e, "file date not set");
        }
    }
    let before = dest.number;
    let file_name = loop {
        dest.number += 1;
        let name = naming::archive_file_name(&dest.name, dest.number, dest.digits, ext);
        let path = dest.folder.join(&name);
        if path.exists() {
            continue; // copied there by hand meanwhile: that number is taken
        }
        // Written before the file appears: after a crash it tells whose file that is.
        app.change(id, |s| {
            if let Some(r) = s.received.get_mut(&it.n) {
                r.publishing = Some(name.clone());
                r.publishing_size = size;
                r.keep_original = missing.is_some();
            }
        })
        .await;
        let (from, to) = (temp.to_path_buf(), path.clone());
        let result = tokio::task::spawn_blocking(move || storage::publish_no_overwrite(&from, &to))
            .await
            .unwrap_or_else(|e| Err(std::io::Error::other(e)));
        match result {
            Ok(()) => {
                storage::give_owner(&path, dest.owner);
                break name;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                let _ = std::fs::remove_file(temp);
                dest.number = before; // a failed file leaves no gap
                return Err(e.to_string());
            }
        }
    };
    app.update(id, |s| {
        s.names.push(file_name.clone());
        if it.kind.is_video() {
            s.videos += 1;
        }
        if !it.dated {
            s.undated += 1;
        }
        let kept = match &missing {
            Some(what) => {
                s.warnings.push(format!("{}: {what}", it.original_name));
                None
            }
            None => kept_name(&file_name, &it.original_name),
        };
        s.close(it.n, kept);
    });
    Ok(Fingerprint {
        sha256: it.sha256.clone().unwrap_or_default(),
        file_name,
        file_sha256: Some(content),
    })
}

/// The final message, word for word as in 1.5.0.
pub fn summary_message(s: &crate::session::Session) -> String {
    let n = s.names.len() as u32;
    let v = s.videos;
    let mut what = format!("{} foto", n.saturating_sub(v));
    if v > 0 {
        what.push_str(&format!(" e {v} video"));
    }
    let mut lines = vec![format!("📷 Archivio foto: {what} in «{}»", s.name)];
    match s.names.as_slice() {
        [] => {}
        [only] => lines.push(only.clone()),
        [first, .., last] => lines.push(format!("{first} … {last}")),
    }
    lines.push(s.folder_display.clone());
    if s.renamed {
        lines.push("La cartella era stata riempita nel frattempo: usato un nome nuovo".into());
    }
    if s.duplicates > 0 {
        let mut line = format!("{} già presenti in questo archivio: saltati", s.duplicates);
        if !s.skipped.is_empty() {
            let shown: Vec<&str> = s.skipped.iter().take(5).map(String::as_str).collect();
            line.push_str(&format!(" ({}", shown.join("; ")));
            if s.skipped.len() > shown.len() {
                line.push_str(&format!(" e altri {}", s.skipped.len() - shown.len()));
            }
            line.push(')');
        }
        lines.push(line);
    }
    if s.undated > 0 {
        lines.push(format!(
            "{} senza data di scatto (in ordine per data del file)",
            s.undated
        ));
    }
    if s.resumed {
        lines.push("Ripreso dopo un riavvio del NAS".into());
    }
    if !s.warnings.is_empty() {
        let shown: Vec<&str> = s.warnings.iter().take(5).map(String::as_str).collect();
        lines.push(format!(
            "⚠️ {} archiviati solo in parte: {}",
            s.warnings.len(),
            shown.join("; ")
        ));
    }
    if !s.errors.is_empty() {
        let shown: Vec<&str> = s.errors.iter().take(5).map(String::as_str).collect();
        lines.push(format!(
            "⚠️ {} non archiviati: {}",
            s.errors.len(),
            shown.join("; ")
        ));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{Mode, Session};

    #[test]
    fn temp_names() {
        assert!(is_temp_name(".0123456789ab_0001.parziale"));
        assert!(is_temp_name(".0123456789ab_0001.raw.tiff"));
        assert!(is_temp_name(".0123456789ab_0001.rot.v"));
        assert!(!is_temp_name("Budapest_001.jpg"));
        assert!(!is_temp_name(".DS_Store"));
        assert!(!is_temp_name(".0123456789ab_0001"));
        assert!(!is_temp_name(".àààààààààààà_0001.x"));
    }

    #[test]
    fn message_matches_1_5_0() {
        let mut s = Session::new(
            "0123456789ab".into(),
            "Budapest".into(),
            Mode::Append,
            5,
            "Archivio/Foto",
        );
        s.names = vec![
            "Budapest_007.jpg".into(),
            "Budapest_008.mp4".into(),
            "Budapest_009.jpg".into(),
        ];
        s.videos = 1;
        s.duplicates = 2;
        s.undated = 1;
        assert_eq!(
            summary_message(&s),
            "📷 Archivio foto: 2 foto e 1 video in «Budapest»\nBudapest_007.jpg … Budapest_009.jpg\nArchivio/Foto/Budapest\n\
2 già presenti in questo archivio: saltati\n1 senza data di scatto (in ordine per data del file)"
        );
        s.names.truncate(1);
        s.videos = 0;
        s.duplicates = 0;
        s.undated = 0;
        s.resumed = true;
        s.errors = vec!["a.heic: non è una foto né un video leggibile".into()];
        assert_eq!(
            summary_message(&s),
            "📷 Archivio foto: 1 foto in «Budapest»\nBudapest_007.jpg\nArchivio/Foto/Budapest\nRipreso dopo un riavvio del NAS\n\
⚠️ 1 non archiviati: a.heic: non è una foto né un video leggibile"
        );
    }
}
