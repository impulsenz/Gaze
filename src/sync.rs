//! State that survives faults: locks that survive a panic elsewhere, and
//! saved files that survive a power cut.
//!
//! A `std::sync::Mutex` is "poisoned" when a thread panics while holding it,
//! and every later `.lock().unwrap()` then panics too, so one fault can bring
//! down unrelated parts (recording included). GAZE's shared state is plain
//! data that stays usable after a panic, so these helpers take the data back
//! instead of propagating the poison.
//!
//! Files: `write_atomic` replaces a file so that a power cut leaves the old
//! one or the new one, never an empty or half-written one (a write that only
//! renamed could leave an empty settings file: no camera recorded until
//! someone fixed it). `read_json` never takes a file it can't read for "no
//! data yet": it keeps a copy aside and says so in the log, so the next save
//! doesn't silently write over what the user had.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};

pub trait MutexExt<T> {
    /// Lock, ignoring poisoning.
    fn locked(&self) -> MutexGuard<'_, T>;
}

impl<T> MutexExt<T> for Mutex<T> {
    fn locked(&self) -> MutexGuard<'_, T> {
        self.lock().unwrap_or_else(|e| e.into_inner())
    }
}

pub trait RwLockExt<T> {
    /// Read-lock, ignoring poisoning.
    fn reader(&self) -> RwLockReadGuard<'_, T>;
    /// Write-lock, ignoring poisoning.
    fn writer(&self) -> RwLockWriteGuard<'_, T>;
}

impl<T> RwLockExt<T> for RwLock<T> {
    fn reader(&self) -> RwLockReadGuard<'_, T> {
        self.read().unwrap_or_else(|e| e.into_inner())
    }
    fn writer(&self) -> RwLockWriteGuard<'_, T> {
        self.write().unwrap_or_else(|e| e.into_inner())
    }
}

/// Replace `path` with `bytes`: written to `<path>.tmp`, flushed to the disk,
/// then renamed over it (on Unix the folder is flushed too, so the rename
/// itself is kept).
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    write_atomic_with(path, bytes, false)
}

/// The same, for files only the owner may read (passwords, sessions, the
/// settings with camera passwords): on Unix the file is made that way before
/// anything is written into it.
pub fn write_atomic_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    write_atomic_with(path, bytes, true)
}

fn write_atomic_with(path: &Path, bytes: &[u8], private: bool) -> std::io::Result<()> {
    use std::io::Write;
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    // A temporary file left by a crash may have other permissions: start afresh.
    let _ = std::fs::remove_file(&tmp);
    {
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create(true).truncate(true);
        #[cfg(unix)]
        if private {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        #[cfg(not(unix))]
        let _ = private;
        let mut f = o.open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)?;
    #[cfg(unix)]
    {
        let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let _ = std::fs::File::open(dir).and_then(|d| d.sync_all());
    }
    Ok(())
}

/// Read a saved JSON file. None when there is none yet; also None when it
/// can't be read or understood, but then a copy is kept next to it
/// (`<name>.unreadable-<time>`) and the log says so.
pub fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => {
            tracing::error!("{} can't be read: {e}", path.display());
            return None;
        }
    };
    match serde_json::from_slice(&bytes) {
        Ok(v) => Some(v),
        Err(e) => {
            let aside = keep_aside(path);
            tracing::error!("{} can't be understood ({e}); it was kept as {}", path.display(), aside.display());
            None
        }
    }
}

/// Copy a file that can't be used to `<name>.unreadable-<time>` (left in
/// place too: whoever saves next writes over it, and the copy stays).
pub fn keep_aside(path: &Path) -> PathBuf {
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    // Never over an earlier copy (two in the same second get -2, -3 …).
    let aside = (1..1000)
        .map(|n| {
            let mut name = path.as_os_str().to_owned();
            name.push(if n == 1 { format!(".unreadable-{stamp}") } else { format!(".unreadable-{stamp}-{n}") });
            PathBuf::from(name)
        })
        .find(|p| !p.exists())
        .unwrap_or_else(|| PathBuf::from(format!("{}.unreadable", path.display())));
    let _ = std::fs::copy(path, &aside);
    aside
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn a_replaced_file_is_whole_and_an_unreadable_one_is_kept() {
        let dir = std::env::temp_dir().join(format!("gaze-sync-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("things.json");
        assert_eq!(read_json::<Vec<u32>>(&f), None, "none yet");
        write_atomic(&f, b"[1,2]").unwrap();
        write_atomic_private(&f, b"[1,2,3]").unwrap();
        assert_eq!(read_json::<Vec<u32>>(&f), Some(vec![1, 2, 3]));
        assert!(!dir.join("things.json.tmp").exists(), "no temporary file left");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o600);
        }
        // Cut short (a power cut): not "nothing", and a copy is kept.
        std::fs::write(&f, b"[1,2,").unwrap();
        assert_eq!(read_json::<Vec<u32>>(&f), None);
        let kept: Vec<_> =
            std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).filter(|n| n.starts_with("things.json.unreadable-")).collect();
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert_eq!(std::fs::read(dir.join(&kept[0])).unwrap(), b"[1,2,");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_panic_while_locked_does_not_poison_later_callers() {
        let m = Arc::new(Mutex::new(1));
        let m2 = m.clone();
        let _ = std::thread::spawn(move || {
            let _g = m2.locked();
            panic!("boom");
        })
        .join();
        assert!(m.lock().is_err(), "the std mutex is poisoned");
        *m.locked() += 1;
        assert_eq!(*m.locked(), 2);

        let r = Arc::new(RwLock::new(1));
        let r2 = r.clone();
        let _ = std::thread::spawn(move || {
            let _g = r2.writer();
            panic!("boom");
        })
        .join();
        *r.writer() += 1;
        assert_eq!(*r.reader(), 2);
    }
}
