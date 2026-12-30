//! State that survives faults: locks that survive a panic elsewhere, jobs
//! that start again after one, and saved files that survive a power cut.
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
use std::time::{Duration, Instant};

pub trait MutexExt<T> {
    /// Lock, ignoring poisoning.
    fn locked(&self) -> MutexGuard<'_, T>;
}

impl<T> MutexExt<T> for Mutex<T> {
    fn locked(&self) -> MutexGuard<'_, T> {
        self.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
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
        self.read().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    fn writer(&self) -> RwLockWriteGuard<'_, T> {
        self.write().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Run a job that is there for as long as GAZE (or a camera) is: a fault in it (a panic: `logs::catch_crashes` puts it in
/// the log) costs a few seconds of that job, not all of it until the next restart. Ends when the job itself ends.
pub async fn keep_running<F: Future<Output = ()>>(name: &str, mut start: impl FnMut() -> F) {
    use futures_util::FutureExt;
    let first = if cfg!(test) { Duration::from_millis(10) } else { Duration::from_secs(2) };
    let mut wait = first;
    loop {
        let began = Instant::now();
        if std::panic::AssertUnwindSafe(start()).catch_unwind().await.is_ok() {
            return;
        }
        if began.elapsed() > Duration::from_secs(600) {
            wait = first;
        }
        tracing::error!("{name}: stopped by a fault in GAZE (see the line before); starts again in {} s", wait.as_secs());
        tokio::time::sleep(wait).await;
        // (Longer each time while it keeps happening.)
        wait = (wait * 2).min(Duration::from_secs(300));
    }
}

/// Replace `path` with `bytes`: written to `<path>.tmp`, flushed to the disk,
/// then renamed over it. (The log says when that can't be done: see `told`.)
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    told(path, write_beside(path, bytes).and_then(|tmp| put_in_place(&tmp, path)))
}

/// The same without the care: for what can be made again.
pub fn write(path: &Path, bytes: impl AsRef<[u8]>) -> std::io::Result<()> {
    told(path, std::fs::write(path, bytes))
}

/// Add to the end of a file.
pub fn append(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    told(path, std::fs::OpenOptions::new().create(true).append(true).open(path).and_then(|mut f| f.write_all(bytes)))
}

/// The log says why a file can't be saved (once, when that begins), and when it can be again. On a full drive that is
/// nearly every file: then only the first ones are warnings.
fn told(path: &Path, r: std::io::Result<()>) -> std::io::Result<()> {
    static FAILING: Mutex<std::collections::BTreeMap<PathBuf, Instant>> = Mutex::new(std::collections::BTreeMap::new());
    const MOST: usize = 8;
    let mut failing = FAILING.locked();
    let Err(e) = &r else {
        let again = failing.remove(path).is_some();
        drop(failing);
        if again {
            tracing::info!("{} can be saved again", path.display());
        }
        return r;
    };
    // (One that isn't tried again, such as a picture, is forgotten after a while.)
    failing.retain(|_, tried| tried.elapsed() < Duration::from_secs(3600));
    let new = !failing.contains_key(path);
    let warn = new && failing.len() < MOST;
    if warn || !new {
        failing.insert(path.to_path_buf(), Instant::now());
    }
    drop(failing);
    let why = crate::oswhy::file(e, path);
    if warn {
        tracing::warn!("{} can't be saved: {why}", path.display());
    } else {
        tracing::debug!("{} can't be saved: {why}", path.display());
    }
    r
}

/// `<path>.tmp`: what is about to replace `path`.
pub fn beside(path: &Path) -> PathBuf {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    PathBuf::from(tmp)
}

/// Write `<path>.tmp`, whole and flushed to the disk (nothing is left of it when that fails: a full disk).
pub fn write_beside(path: &Path, bytes: &[u8]) -> std::io::Result<PathBuf> {
    use std::io::Write;
    let tmp = beside(path);
    // A temporary file left by a crash: start afresh.
    let _ = std::fs::remove_file(&tmp);
    let write = || {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()
    };
    match write() {
        Ok(()) => Ok(tmp),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

/// Rename `tmp` over `path`. Tried for half a second: on Windows another program (a virus scanner) can hold the old
/// file for a moment.
pub fn put_in_place(tmp: &Path, path: &Path) -> std::io::Result<()> {
    for _ in 0..5 {
        if std::fs::rename(tmp, path).is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    std::fs::rename(tmp, path)
}

/// Read a saved JSON file. None when there is none yet; also None when it
/// can't be read or understood, but then a copy is kept next to it
/// (`<name>.unreadable-<time>`) and the log says so.
pub fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => {
            tracing::error!("{} can't be read: {}", path.display(), crate::oswhy::file(&e, path));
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
    let stamp = crate::clock::Local::now().format("%Y%m%d-%H%M%S").to_string();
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
        write_atomic(&f, b"[1,2,3]").unwrap();
        assert_eq!(read_json::<Vec<u32>>(&f), Some(vec![1, 2, 3]));
        assert!(!dir.join("things.json.tmp").exists(), "no temporary file left");
        // Cut short (a power cut): not "nothing", and a copy is kept.
        std::fs::write(&f, b"[1,2,").unwrap();
        assert_eq!(read_json::<Vec<u32>>(&f), None);
        let kept: Vec<_> =
            std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).filter(|n| n.starts_with("things.json.unreadable-")).collect();
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert_eq!(std::fs::read(dir.join(&kept[0])).unwrap(), b"[1,2,");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_job_goes_on_after_a_crash_and_ends_when_it_is_done() {
        let runs = Arc::new(Mutex::new(0));
        let r = runs.clone();
        keep_running("test", move || {
            let r = r.clone();
            async move {
                *r.locked() += 1;
                tokio::task::yield_now().await;
                if *r.locked() < 3 {
                    panic!("a fault");
                }
            }
        })
        .await;
        assert_eq!(*runs.locked(), 3);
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
