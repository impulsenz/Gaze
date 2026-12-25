//! Files made for download — videos from Recordings (`POST /api/export`),
//! Evidence Locker ZIPs and long-term time-lapse videos — kept in
//! `<data>/downloads/` so they can be downloaded again from System →
//! Downloads, not just once.
//!
//! Each is made in the background (a task in System → Tasks); the list shows
//! it while it's being made, then offers the file. Files go after
//! `storage.downloads_keep_days`, and the oldest go first when all of them
//! together are over `storage.downloads_max_gb` ([`tidy`], from the
//! housekeeping loop). The list is `downloads.json` beside the files.
//!
//! Who sees what: an account sees the downloads it made (administrators see
//! everyone's), and never one with footage from a camera it may not see.
//! Deleting one still being made cancels the task making it ([`Download::job`]);
//! it then stays in the list as cancelled.

use crate::clock::{DateTime, Local};
use crate::sync::MutexExt;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Download {
    pub id: String,
    /// "video" (from Recordings), "evidence" (an Evidence Locker ZIP) or
    /// "timelapse" (a long-term time-lapse video).
    pub kind: String,
    /// What it is, for the list ("Front Door, 14:02:10 to 14:03:00").
    pub title: String,
    /// The name it downloads as.
    pub name: String,
    /// The stored file, in the downloads folder.
    file: String,
    /// The cameras whose footage is in it.
    pub cameras: Vec<String>,
    /// The account that asked for it ("" with sign-in off).
    pub by: String,
    pub made: DateTime<Local>,
    pub size: u64,
    /// "making", "ready" or "failed".
    pub state: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
    /// It's ready, but something that should be in it isn't: what, and why.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub missing: String,
    /// While making: how far (seconds of video, or files), of how much.
    #[serde(default)]
    pub done: f64,
    #[serde(default)]
    pub total: f64,
    /// What it's doing now ("Converting 2 videos…").
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub step: String,
    /// The task making it (System → Tasks), so that cancelling it here
    /// cancels that (0: none).
    #[serde(default)]
    pub job: u64,
}

struct Store {
    dir: PathBuf,
    list: Vec<Download>,
}

static STORE: Mutex<Option<Store>> = Mutex::new(None);
const INDEX: &str = "downloads.json";
static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

/// Load the list (at start-up). Anything left half-made by a stop is marked failed and its file removed.
pub fn init(data_dir: &Path) {
    let dir = data_dir.join("downloads");
    let _ = std::fs::create_dir_all(&dir);
    let mut list: Vec<Download> = crate::sync::read_json(&dir.join(INDEX)).unwrap_or_default();
    for d in list.iter_mut().filter(|d| d.state == "making") {
        d.state = "failed".into();
        d.error = "GAZE stopped while this was being made: make it again".into();
        let _ = std::fs::remove_file(dir.join(&d.file));
    }
    let s = Store { dir, list };
    save(&s);
    *STORE.locked() = Some(s);
}

fn save(s: &Store) {
    if let Ok(b) = serde_json::to_vec_pretty(&s.list) {
        let _ = crate::sync::write_atomic(&s.dir.join(INDEX), &b);
    }
}

fn with<T>(f: impl FnOnce(&mut Store) -> T) -> Option<T> {
    STORE.locked().as_mut().map(f)
}

/// Start a new one: its id and the path to write the file to.
pub fn begin(kind: &str, title: String, name: String, cameras: Vec<String>, by: String) -> Result<(String, PathBuf)> {
    with(|s| {
        let id = format!("{}-{}", Local::now().format("%Y%m%d%H%M%S%3f"), SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        let ext = Path::new(&name).extension().and_then(|e| e.to_str()).unwrap_or("bin").to_string();
        let file = format!("{id}.{ext}");
        let path = s.dir.join(&file);
        s.list.push(Download {
            id: id.clone(),
            kind: kind.into(),
            title,
            name,
            file,
            cameras,
            by,
            made: Local::now(),
            size: 0,
            state: "making".into(),
            error: String::new(),
            missing: String::new(),
            done: 0.0,
            total: 0.0,
            step: String::new(),
            job: 0,
        });
        save(s);
        (id, path)
    })
    .ok_or_else(|| anyhow::anyhow!("downloads are not ready yet"))
}

/// How far it is (not saved to disk: a stop marks it failed anyway).
pub fn progress(id: &str, done: f64, total: f64) {
    with(|s| {
        if let Some(d) = s.list.iter_mut().find(|d| d.id == id) {
            d.done = done;
            d.total = total;
        }
    });
}

/// The task making it (see [`Download::job`]).
pub fn set_job(id: &str, job: u64) {
    with(|s| {
        if let Some(d) = s.list.iter_mut().find(|d| d.id == id) {
            d.job = job;
        }
    });
}

pub fn step(id: &str, what: impl Into<String>) {
    let w = what.into();
    with(|s| {
        if let Some(d) = s.list.iter_mut().find(|d| d.id == id) {
            d.step = w;
        }
    });
}

/// What should be in it and couldn't be added (see [`Download::missing`]).
pub fn set_missing(id: &str, what: String) {
    with(|s| {
        if let Some(d) = s.list.iter_mut().find(|d| d.id == id) {
            d.missing = what;
        }
    });
}

/// It's made, or it failed or was cancelled (its partial file is removed, with
/// the pieces made beside it: see [`tidy`]).
pub fn finish(id: &str, res: std::result::Result<(), String>) {
    with(|s| {
        let dir = s.dir.clone();
        if let Some(d) = s.list.iter_mut().find(|d| d.id == id) {
            let path = dir.join(&d.file);
            match res {
                Ok(()) => {
                    d.state = "ready".into();
                    d.size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                    d.done = d.total;
                }
                Err(e) => {
                    d.state = "failed".into();
                    d.error = e;
                    let _ = std::fs::remove_file(&path);
                    let stem = Path::new(&d.file).with_extension("").to_string_lossy().to_string() + ".";
                    if let Ok(rd) = std::fs::read_dir(&dir) {
                        for e in rd.flatten().filter(|e| e.file_name().to_string_lossy().starts_with(&stem)) {
                            let _ = std::fs::remove_file(e.path());
                        }
                    }
                }
            }
            d.step.clear();
        }
        save(s);
    });
}

/// May this account see (and download, delete) it? Its own, or everyone's for an administrator; never footage
/// from a camera it can't see (`visible`: None = every camera).
pub fn may_see(d: &Download, user: &str, admin: bool, visible: Option<&[String]>) -> bool {
    (admin || d.by == user) && visible.is_none_or(|v| d.cameras.iter().all(|c| v.contains(c)))
}

/// Everything, newest first.
pub fn list() -> Vec<Download> {
    let mut l = with(|s| s.list.clone()).unwrap_or_default();
    l.reverse();
    l
}

/// One, with the path of its file.
pub fn get(id: &str) -> Option<(Download, PathBuf)> {
    with(|s| s.list.iter().find(|d| d.id == id).map(|d| (d.clone(), s.dir.join(&d.file)))).flatten()
}

/// Delete one (one being made can't be: it finishes first).
pub fn remove(id: &str) -> Result<()> {
    with(|s| {
        let Some(i) = s.list.iter().position(|d| d.id == id) else { anyhow::bail!("no such download") };
        if s.list[i].state == "making" {
            anyhow::bail!("it is still being made: delete it once it's ready");
        }
        let d = s.list.remove(i);
        let _ = std::fs::remove_file(s.dir.join(&d.file));
        save(s);
        Ok(())
    })
    .unwrap_or_else(|| anyhow::bail!("downloads are not ready yet"))
}

/// Remove what's older than `keep_days` (failed ones after a day), then the oldest until all together fit in
/// `max_bytes` (0 = no limit), and stray files the list doesn't know. Returns how many were removed.
pub fn tidy(keep_days: u64, max_bytes: u64) -> usize {
    with(|s| {
        let now = Local::now();
        let before = s.list.len();
        let keep = crate::clock::Duration::days(keep_days.max(1) as i64);
        let dir = s.dir.clone();
        s.list.retain(|d| {
            let age = now - d.made;
            let go = match d.state.as_str() {
                "making" => false,
                "failed" => age > crate::clock::Duration::days(1),
                _ => age > keep,
            };
            if go {
                let _ = std::fs::remove_file(dir.join(&d.file));
            }
            !go
        });
        if max_bytes > 0 {
            let mut total: u64 = s.list.iter().map(|d| d.size).sum();
            while total > max_bytes {
                let Some(i) = s.list.iter().position(|d| d.state == "ready") else { break };
                let d = s.list.remove(i);
                total = total.saturating_sub(d.size);
                let _ = std::fs::remove_file(dir.join(&d.file));
            }
        }
        // A video being made also writes its pieces and ffmpeg's lists beside
        // it ("<name>.part0.mp4", "<name>.part0.txt", "<name>.txt"): they are
        // its own until it is done. (Removing them mid-way made a long export
        // that mixes HD and sub-stream fail: "Impossible to open … .part0.mp4".)
        let making: Vec<String> = s.list.iter().filter(|d| d.state == "making").map(|d| Path::new(&d.file).with_extension("").to_string_lossy().to_string() + ".").collect();
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for e in rd.flatten() {
                let n = e.file_name().to_string_lossy().to_string();
                if !n.starts_with("downloads.json") && !s.list.iter().any(|d| d.file == n) && !making.iter().any(|m| n.starts_with(m.as_str())) {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
        let removed = before - s.list.len();
        if removed > 0 {
            save(s);
        }
        removed
    })
    .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kept_listed_tidied_and_private() {
        let dir = std::env::temp_dir().join(format!("gaze-dl-{}", std::process::id()));
        init(&dir);
        let (a, pa) = begin("video", "A".into(), "a.mp4".into(), vec!["front".into()], "ann".into()).unwrap();
        std::fs::write(&pa, vec![0u8; 1000]).unwrap();
        progress(&a, 5.0, 10.0);
        assert_eq!(get(&a).unwrap().0.state, "making");
        assert!(remove(&a).is_err(), "one being made can't be deleted");
        finish(&a, Ok(()));
        let (b, pb) = begin("evidence", "B".into(), "b.zip".into(), vec!["garage".into()], "bob".into()).unwrap();
        std::fs::write(&pb, b"partial").unwrap();
        // (A cancelled or failed video leaves pieces beside it: they go too.)
        let bits = [pb.with_extension("part0.mp4"), pb.with_extension("txt")];
        for f in &bits {
            std::fs::write(f, b"x").unwrap();
        }
        set_job(&b, 7);
        assert_eq!(get(&b).unwrap().0.job, 7);
        finish(&b, Err("disk full".into()));
        assert!(!pb.exists(), "a failed one's file is removed");
        assert!(bits.iter().all(|f| !f.exists()), "the pieces made beside it are removed");
        let d = get(&a).unwrap().0;
        assert_eq!((d.state.as_str(), d.size), ("ready", 1000));
        // Ann sees hers; Bob doesn't; an admin limited to the garage doesn't.
        let front = ["front".to_string()];
        let garage = ["garage".to_string()];
        assert!(may_see(&d, "ann", false, Some(&front)));
        assert!(!may_see(&d, "bob", false, None));
        assert!(!may_see(&d, "boss", true, Some(&garage)));
        assert!(may_see(&d, "boss", true, None));
        // A stray file goes; the size limit removes the oldest ready one.
        std::fs::write(dir.join("downloads").join("stray.mp4"), b"x").unwrap();
        assert_eq!(tidy(7, 0), 0);
        assert!(!dir.join("downloads").join("stray.mp4").exists());
        assert_eq!(tidy(7, 500), 1);
        assert!(get(&a).is_none() && !pa.exists());
        // The pieces of a video being made stay until it is done.
        let (m, pm) = begin("video", "M".into(), "m.mp4".into(), vec![], String::new()).unwrap();
        let piece = pm.with_extension("part0.mp4");
        let list = pm.with_extension("txt");
        std::fs::write(&piece, b"x").unwrap();
        std::fs::write(&list, b"x").unwrap();
        tidy(7, 0);
        assert!(piece.exists() && list.exists(), "a piece of a video being made was removed");
        std::fs::remove_file(&piece).unwrap();
        std::fs::remove_file(&list).unwrap();
        std::fs::write(&pm, b"done").unwrap();
        finish(&m, Ok(()));
        // Restarted mid-way: marked failed.
        let (c, _) = begin("video", "C".into(), "c.mp4".into(), vec![], String::new()).unwrap();
        init(&dir);
        assert_eq!(get(&c).unwrap().0.state, "failed");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
