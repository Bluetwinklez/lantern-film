//! Who else may be saving this project file: lock files beside it and a stamp of the file.
//!
//! Two kinds of lock sit next to a project, both OS file locks that the system drops when the
//! process ends, so a crash leaves nothing stale:
//!
//! - `.<name>.lock`: held by a command-line `--save` run from before its read until it exits.
//! - `.<name>.open`: held by an editor session for as long as it has the project open.
//!
//! An editor that opens a project somebody else holds says so; it does not refuse, since a second
//! look at a project is harmless until one of them saves. The [`FileStamp`] taken at open (and after
//! every save of our own) lets the next Save notice that the file changed underneath it.

use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Most bytes of the project's file name kept in a lock's name; the rest of the 255-byte limit is
/// left for the leading dot and the suffix.
const MAX_NAME_BYTES: usize = 200;

fn sibling(project: &Path, suffix: &str) -> PathBuf {
    let name = project.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    project.with_file_name(format!(".{}.{suffix}", &name[..name.floor_char_boundary(MAX_NAME_BYTES)]))
}

/// The lock a command-line run saving `project` holds.
pub fn lock_path(project: &Path) -> PathBuf {
    sibling(project, "lock")
}

/// The lock an editor session holding `project` open keeps.
pub fn open_lock_path(project: &Path) -> PathBuf {
    sibling(project, "open")
}

/// What taking a project's open lock found.
#[derive(Debug)]
pub enum OpenLock {
    /// This process now holds the project; keep the file until the project is closed.
    Held(File),
    /// Another editor window (or a command-line save run) holds it.
    InUse,
    /// Locks cannot be had here (read-only folder, no locking on the file system): carry on.
    Unavailable,
}

fn try_lock_file(path: &Path) -> std::io::Result<Option<File>> {
    let file = File::options().create(true).truncate(false).read(true).write(true).open(path)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

/// Take the open lock of `project`, unless a command-line save run holds its run lock right now.
pub fn lock_for_open(project: &Path) -> OpenLock {
    // A run in progress is probed, never left holding: the probe lock is dropped at once.
    if lock_path(project).exists() && matches!(try_lock_file(&lock_path(project)), Ok(None)) {
        return OpenLock::InUse;
    }
    match try_lock_file(&open_lock_path(project)) {
        Ok(Some(file)) => OpenLock::Held(file),
        Ok(None) => OpenLock::InUse,
        Err(_) => OpenLock::Unavailable,
    }
}

/// Size and modification time of a project file, to tell whether it changed since we last saw it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
}

impl FileStamp {
    /// The stamp of the file at `path`, or `None` when it is not there.
    pub fn of(path: &str) -> Option<Self> {
        let meta = std::fs::metadata(path).ok()?;
        meta.is_file().then(|| Self { len: meta.len(), modified: meta.modified().ok() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lantern-film-lock-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn the_locks_sit_next_to_the_project() {
        assert_eq!(lock_path(Path::new("/a/b/p.fcproj")), Path::new("/a/b/.p.fcproj.lock"));
        assert_eq!(open_lock_path(Path::new("p.lfilm")), Path::new(".p.lfilm.open"));
    }

    #[test]
    fn a_long_project_name_still_gets_a_lock_name_the_file_system_takes() {
        for name in ["a".repeat(255), "é".repeat(127)] {
            let lock = open_lock_path(Path::new(&name));
            let lock = lock.to_str().unwrap();
            assert!(lock.len() <= 255, "{} bytes", lock.len());
            assert!(lock.ends_with(".open"));
        }
    }

    #[test]
    fn a_second_holder_finds_the_project_in_use_until_the_first_lets_go() {
        let d = dir("twice");
        let p = d.join("p.lfilm");
        std::fs::write(&p, b"x").unwrap();
        let first = lock_for_open(&p);
        assert!(matches!(first, OpenLock::Held(_)), "{first:?}");
        assert!(matches!(lock_for_open(&p), OpenLock::InUse));
        drop(first);
        assert!(matches!(lock_for_open(&p), OpenLock::Held(_)));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_save_run_in_progress_makes_the_project_in_use() {
        let d = dir("run");
        let p = d.join("p.lfilm");
        std::fs::write(&p, b"x").unwrap();
        let run = try_lock_file(&lock_path(&p)).unwrap().expect("the run takes its lock");
        assert!(matches!(lock_for_open(&p), OpenLock::InUse));
        drop(run);
        assert!(matches!(lock_for_open(&p), OpenLock::Held(_)));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn the_stamp_changes_with_the_file() {
        let d = dir("stamp");
        let p = d.join("p.lfilm");
        assert_eq!(FileStamp::of(p.to_str().unwrap()), None);
        std::fs::write(&p, b"one").unwrap();
        let first = FileStamp::of(p.to_str().unwrap()).unwrap();
        assert_eq!(FileStamp::of(p.to_str().unwrap()), Some(first));
        std::fs::write(&p, b"three").unwrap();
        assert_ne!(FileStamp::of(p.to_str().unwrap()), Some(first));
        std::fs::remove_dir_all(&d).unwrap();
    }
}
