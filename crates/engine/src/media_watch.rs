// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
//! Settings ▸ Media ▸ Automatically refresh growing files: media files that change on disk while
//! the project is open are read again, whether they are still being written (a recording, an
//! ingest) or were replaced (a render from Lantern Effect or After Effects written over the file a
//! clip uses).
//!
//! Each file media item's file is compared by size and modification time with what it was when
//! last seen. The desktop app takes the stamps every *Refresh growing files every* seconds and as
//! soon as its window comes back to the front, on a worker thread so a file on a slow network share
//! never holds up the interface ([`Session::start_media_scan`], [`Session::poll_media_scan`]); the
//! worker also lists the files, which in a project of thousands of clips is a few milliseconds the
//! interface would otherwise spend on it. `media.refreshChanged` takes them on the spot (CLI,
//! agents).
//!
//! Refreshing opens the file again: the item gets the file's new [`MediaInfo`] (a longer
//! duration, another frame size) and identity (so relinking compares against the new file), the
//! media pool swaps in the new source (the old one still indexes the file as it was), and the
//! view is refreshed without an undo step or modifying a clean project ([`Session::bump_view`]):
//! the file changed, not the edit. A file seen for the first time is only remembered; one that
//! can't be opened (still being written) is tried again once it changes again, not on every look.
//!
//! [`MediaInfo`]: lantern_film_media::MediaInfo

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, PoisonError};

use lantern_film_media::{MediaInfo, SharedSource};
use lantern_film_project::{ItemId, ItemKind, MediaIdentity, MediaRef, Project};
use serde_json::{Value, json};

use crate::{MediaPool, Result, Session};

/// A file's size and modification time (nanoseconds since 1970).
pub type Stamp = (u64, u128);

/// A pending media scan, published by the worker once stamps and sources are ready.
pub type MediaScan = Arc<Mutex<Option<Result<MediaScanResult>>>>;

pub struct MediaScanResult {
    revision: u64,
    timebase: String,
    stamps: HashMap<String, Stamp>,
    sources: BTreeMap<String, RefreshedSource>,
}

#[derive(Clone)]
struct RefreshedSource {
    info: MediaInfo,
    identity: Option<MediaIdentity>,
    source: SharedSource,
}

#[cfg(not(target_arch = "wasm32"))]
fn stamp(path: &str) -> Option<Stamp> {
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some((meta.len(), modified.as_nanos()))
}

#[cfg(target_arch = "wasm32")]
fn stamp(_: &str) -> Option<Stamp> {
    None
}

/// The files of `p`'s file media items (made-offline ones aside): each item's path → the file the
/// media pool opens for it. Paths the pool does not follow ([`MediaPool::follow`]) are left out.
pub fn media_files(p: &Project, pool: &MediaPool) -> BTreeMap<String, String> {
    let paths: BTreeSet<&str> = p
        .items
        .values()
        .filter_map(|i| match &i.kind {
            ItemKind::Media(m) if !m.offline => match &m.media {
                MediaRef::File { path } => Some(path.as_str()),
                _ => None,
            },
            _ => None,
        })
        .collect();
    paths.into_iter().filter_map(|path| pool.follow(path).ok().map(|file| (path.to_owned(), file))).collect()
}

/// Whether `p` has a file media item to watch (made-offline ones aside). Stops at the first one.
pub fn has_media_files(p: &Project) -> bool {
    p.items.values().any(|i| matches!(&i.kind, ItemKind::Media(m) if !m.offline && matches!(m.media, MediaRef::File { .. })))
}

/// `media.refreshChanged`: stamp the project's media files now and read the changed ones again.
pub(crate) fn refresh_changed(s: &mut Session, _: &Value) -> Result<Value> {
    s.media_scan = None;
    let scan = scan_media(&s.project, &s.media, &*s.services, &s.media_stamps, s.revision, s.prefs.media.indeterminate_timebase.clone());
    Ok(s.apply_media_scan(scan))
}

fn scan_media(
    project: &Project,
    pool: &MediaPool,
    services: &dyn crate::Services,
    before: &HashMap<String, Stamp>,
    revision: u64,
    timebase: String,
) -> MediaScanResult {
    let mut stamps = HashMap::new();
    let mut sources = BTreeMap::new();
    let mut disk_stamps = HashMap::new();
    let mut opened = HashMap::new();
    for (path, file) in media_files(project, pool) {
        let current = *disk_stamps.entry(file.clone()).or_insert_with(|| stamp(&file));
        let old = before.get(&path).copied();
        if let Some(next) = current.or(old) {
            stamps.insert(path.clone(), next);
        }
        if let (Some(old), Some(current)) = (old, current)
            && old != current
        {
            let fresh = opened.entry(file.clone()).or_insert_with(|| {
                let source = pool.open_file(&file, services).ok()?;
                let mut info = source.info().clone();
                if info.kind == lantern_film_media::MediaKind::Still
                    && let Some(video) = info.video.as_mut()
                {
                    video.frame_rate = crate::settings::timebase_rate(&timebase);
                }
                let identity = crate::relink::identity_of(services, &file).ok();
                Some(RefreshedSource { info, identity, source })
            });
            if let Some(fresh) = fresh {
                sources.insert(path, fresh.clone());
            }
        }
    }
    MediaScanResult { revision, timebase, stamps, sources }
}

impl Session {
    /// Start stamping and reopening changed files on a worker thread.
    pub fn start_media_scan(&mut self) {
        self.start_media_scan_with_wake(|| {});
    }

    /// Wake the host once the worker has finished, including on failure.
    pub fn start_media_scan_with_wake(&mut self, wake: impl FnOnce() + Send + 'static) {
        #[cfg(target_arch = "wasm32")]
        let _ = wake;
        #[cfg(not(target_arch = "wasm32"))]
        {
            if self.media_scan.is_some() || !has_media_files(&self.project) {
                return;
            }
            let (project, pool, services) = (self.project.clone(), self.media.clone(), self.services.clone());
            let (revision, timebase, before) = (self.revision, self.prefs.media.indeterminate_timebase.clone(), self.media_stamps.clone());
            let slot: MediaScan = Arc::default();
            let out = slot.clone();
            let spawned = std::thread::Builder::new().name("media-watch".into()).spawn(move || {
                let scan = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| scan_media(&project, &pool, &*services, &before, revision, timebase)))
                    .map_err(|_| crate::EngineError::Other("Media refresh worker stopped unexpectedly".into()));
                *out.lock().unwrap_or_else(PoisonError::into_inner) = Some(scan);
                wake();
            });
            if spawned.is_ok() {
                self.media_scan = Some(slot);
            }
        }
    }

    /// Apply a finished look (`None` while there is none, or it is still running).
    pub fn poll_media_scan(&mut self) -> Option<Result<Value>> {
        let scan = self.media_scan.as_ref()?.lock().unwrap_or_else(PoisonError::into_inner).take()?;
        self.media_scan = None;
        let scan = match scan {
            Ok(scan) => scan,
            Err(error) => return Some(Err(error)),
        };
        if scan.revision != self.revision || scan.timebase != self.prefs.media.indeterminate_timebase {
            return Some(Ok(json!({"refreshed": []})));
        }
        Some(Ok(self.apply_media_scan(scan)))
    }

    fn apply_media_scan(&mut self, scan: MediaScanResult) -> Value {
        self.media_stamps = scan.stamps;
        if scan.sources.is_empty() {
            return json!({"refreshed": []});
        }
        let mut refreshed: Vec<ItemId> = Vec::new();
        for (id, item) in &mut Arc::make_mut(&mut self.project).items {
            let Some(media) = item.as_media_mut().filter(|m| !m.offline) else { continue };
            let MediaRef::File { path } = &media.media else { continue };
            let Some(fresh) = scan.sources.get(path) else { continue };
            media.info = fresh.info.clone();
            if let Some(identity) = &fresh.identity {
                media.identity = Some(identity.clone());
            }
            self.media.insert_file(*id, path, fresh.source.clone());
            refreshed.push(*id);
        }
        if !refreshed.is_empty() {
            self.bump_view();
        }
        json!({"refreshed": refreshed.iter().map(|i| i.0).collect::<Vec<_>>()})
    }
}
