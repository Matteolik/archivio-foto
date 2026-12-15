//! Conversion worker: one session at a time, in the order they were queued.
//!
//! Inside a session, photos and videos can convert in parallel (`IMAGE_WORKERS`, `VIDEO_WORKERS`,
//! within the global `MAX_CONVERSIONS` budget, 1 by default) into hidden temp files, but they are *published* strictly in chronological order, and the number
//! is assigned at publish time. So parallelism never changes names or order, and a failed file never
//! leaves a gap (same numbering as 1.5.0).

use crate::app::App;
use crate::archive::deduplication::Index;
use crate::archive::naming;
use crate::archive::storage;
use crate::media::{self, metadata, video, Kind};
use crate::session::{now_secs, Mode, State};
use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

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
}

type Converted = Result<PathBuf, String>;

enum Action {
    Duplicate,
    Convert(JoinHandle<Converted>),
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
                tracing::info!(session = %id, "interrupted by shutdown, will resume at next start");
                break;
            }
            Err(Failure::Fatal(e)) => {
                tracing::error!(session = %id, error = %e, "archive failed");
                let name = snapshot.name.clone();
                app.update(&id, |s| {
                    s.state = State::Failed;
                    s.message = format!("Errore imprevisto: {e}");
                });
                app.telegram
                    .send(&format!("⚠️ Archivio foto: «{name}» non completato ({e})"))
                    .await;
                finish(&app, &id).await;
            }
            Ok(()) => finish(&app, &id).await,
        }
    }
}

async fn finish(app: &App, id: &str) {
    app.update(id, |s| {
        s.detail.clear();
        s.finished = Some(now_secs());
    });
    let dir = app.cfg.upload_dir.join(id);
    let _ = tokio::fs::remove_dir_all(&dir).await;
    app.save_finished(id).await;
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
    for (n, r) in pending {
        if app.cancel.is_cancelled() {
            return Err(Failure::Interrupted);
        }
        let kind = media::classify(&r.path, &app.cancel).await;
        let path = r.path.clone();
        let (exif, sha) = tokio::task::spawn_blocking(move || {
            let exif = metadata::read(&path);
            let sha = storage::sha256_file(&path).ok();
            (exif, sha)
        })
        .await
        .unwrap_or_default();
        let (taken, subsec) = match &kind {
            Kind::Video(v) => (v.taken, 0),
            Kind::Unknown => (None, 0),
            _ => (exif.taken, exif.subsec_ms),
        };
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
        });
    }
    items.sort_by(|a, b| a.key.cmp(&b.key));
    Ok(items)
}

/// Creates or reuses the destination folder. After a restart, removes half-written temp files.
fn prepare_folder(app: &App, id: &str) -> Result<String, Failure> {
    let s = app
        .snapshot(id)
        .ok_or(Failure::Fatal("sessione sparita".into()))?;
    let photos = &app.cfg.photos_dir;
    let owner = storage::owner_of(photos);
    let name = if s.started {
        let folder = photos.join(&s.name);
        std::fs::create_dir_all(&folder)?;
        for e in std::fs::read_dir(&folder)?.flatten() {
            if e.file_name().to_string_lossy().ends_with(".parziale") {
                let _ = std::fs::remove_file(e.path());
            }
        }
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
        if folder.join(&final_name).exists() {
            let sha = r.sha256.clone().unwrap_or_default();
            app.update(id, |s| {
                s.names.push(final_name.clone());
                s.processed += 1;
                if final_name.ends_with(".mp4") {
                    s.videos += 1;
                }
                if let Some(r) = s.received.get_mut(&n) {
                    r.done = true;
                    r.publishing = None;
                }
            });
            if let Err(e) = app.save_published(id, archive, &sha, &final_name).await {
                tracing::error!(error = %e, "could not record reconciled file");
            }
            let _ = std::fs::remove_file(&r.path);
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
            Kind::Image { heif } => {
                media::image::to_jpeg(&src, &temp, q, *heif, orientation, &app.cancel)
                    .await
                    .map_err(|e| e.to_string())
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
                    &progress,
                    &app.cancel,
                )
                .await
                .map(|plan| tracing::info!(file = %name, ?plan, "video archived"))
            }
            Kind::Unknown => Err(media::NOT_MEDIA.to_string()),
        };
        if !kind.is_video() && result.is_ok() {
            tracing::info!(file = %name, seconds = started.elapsed().as_secs_f32(), "photo converted");
        }
        if let Err(e) = result {
            let _ = tokio::fs::remove_file(&temp).await;
            return Err(if app.cancel.is_cancelled() {
                "interrotto".into()
            } else {
                e
            });
        }
        Ok(temp)
    })
}

async fn execute(app: &Arc<App>, id: &str) -> Result<(), Failure> {
    app.change(id, |s| s.state = State::Converting).await;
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
    let folder = app.cfg.photos_dir.join(&name);
    reconcile_publishing(app, id, &folder, &name).await;

    // Fingerprints of this archive (learning the JPEGs already there the first time).
    let index = {
        let db = app.db.clone();
        let folder = folder.clone();
        let name = name.clone();
        let app2 = Arc::clone(app);
        let id2 = id.to_string();
        tokio::task::spawn_blocking(move || {
            let mut index = Index::load(&db, &name);
            index.learn_existing(&db, &folder, &name, &|i, n| {
                app2.set_detail(&id2, format!("controllo dei file già presenti: {i} di {n}"))
            });
            index
        })
        .await?
    };
    app.set_detail(id, String::new());

    let highest = naming::folder_contents(&app.cfg.photos_dir, &name)
        .map(|c| c.0)
        .unwrap_or(0);
    let digits = std::cmp::max(3, (highest + items.len() as u64).to_string().len());

    // Plan: duplicates are skipped, everything else starts converting (bounded by the slots).
    let mut seen = std::collections::HashSet::new();
    let mut actions = Vec::with_capacity(items.len());
    for it in &items {
        let dup = it
            .sha256
            .as_ref()
            .is_some_and(|h| index.is_duplicate(&folder, h) || seen.contains(h));
        if let Some(h) = &it.sha256 {
            seen.insert(h.clone());
        }
        if dup {
            actions.push(Action::Duplicate);
        } else {
            let temp = folder.join(format!(".{}_{:04}.parziale", id, it.n));
            actions.push(Action::Convert(spawn_conversion(app, id, it, temp)));
        }
    }

    // Publish strictly in chronological order.
    let owner = storage::owner_of(&app.cfg.photos_dir);
    let mut number = highest;
    for (it, action) in items.iter().zip(actions) {
        match action {
            Action::Duplicate => {
                app.update(id, |s| s.duplicates += 1);
            }
            Action::Convert(handle) => {
                let converted = handle
                    .await
                    .unwrap_or_else(|e| Err(format!("errore interno: {e}")));
                if app.cancel.is_cancelled() {
                    return Err(Failure::Interrupted);
                }
                match converted {
                    Err(reason) => {
                        tracing::warn!(file = %it.original_name, %reason, "file skipped");
                        app.update(id, |s| {
                            s.errors.push(format!("{}: {}", it.original_name, reason))
                        });
                    }
                    Ok(temp) => {
                        let ext = if it.kind.is_video() { "mp4" } else { "jpg" };
                        let final_name = naming::archive_file_name(&name, number + 1, digits, ext);
                        let final_path = folder.join(&final_name);
                        if final_path.exists() {
                            let _ = std::fs::remove_file(&temp);
                            app.update(id, |s| {
                                s.errors.push(format!(
                                    "{}: esiste gia' un file con questo nome",
                                    it.original_name
                                ))
                            });
                        } else {
                            app.change(id, |s| {
                                if let Some(r) = s.received.get_mut(&it.n) {
                                    r.publishing = Some(final_name.clone());
                                }
                            })
                            .await;
                            let (t, f) = (temp.clone(), final_path.clone());
                            let published = tokio::task::spawn_blocking(move || {
                                storage::publish_no_overwrite(&t, &f)
                            })
                            .await;
                            match published {
                                Ok(Ok(())) => {
                                    number += 1;
                                    storage::give_owner(&final_path, owner);
                                    app.update(id, |s| {
                                        s.names.push(final_name.clone());
                                        if it.kind.is_video() {
                                            s.videos += 1;
                                        }
                                        if !it.dated {
                                            s.undated += 1;
                                        }
                                        s.processed += 1;
                                        s.detail.clear();
                                        if let Some(r) = s.received.get_mut(&it.n) {
                                            r.done = true;
                                            r.publishing = None;
                                        }
                                    });
                                    let sha = it.sha256.clone().unwrap_or_default();
                                    if let Err(e) =
                                        app.save_published(id, &name, &sha, &final_name).await
                                    {
                                        tracing::error!(error = %e, "could not record published file");
                                    }
                                    let _ = std::fs::remove_file(&it.path);
                                    continue;
                                }
                                Ok(Err(e)) => {
                                    let _ = std::fs::remove_file(&temp);
                                    app.update(id, |s| {
                                        s.errors.push(format!("{}: {}", it.original_name, e))
                                    });
                                }
                                Err(e) => {
                                    app.update(id, |s| {
                                        s.errors.push(format!("{}: {}", it.original_name, e))
                                    });
                                }
                            }
                            app.update(id, |s| {
                                if let Some(r) = s.received.get_mut(&it.n) {
                                    r.publishing = None;
                                }
                            });
                        }
                    }
                }
            }
        }
        app.change(id, |s| {
            s.processed += 1;
            s.detail.clear();
            if let Some(r) = s.received.get_mut(&it.n) {
                r.done = true;
            }
        })
        .await;
    }

    let snapshot = app
        .snapshot(id)
        .ok_or(Failure::Fatal("sessione sparita".into()))?;
    let message = summary_message(&snapshot);
    tracing::info!(session = %id, message = %message.replace('\n', " | "), "done");
    app.update(id, |s| {
        s.state = State::Done;
        s.message = message.clone();
    });
    app.telegram.send(&message).await;
    Ok(())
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
        lines.push(format!(
            "{} già presenti in questo archivio: saltati",
            s.duplicates
        ));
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
