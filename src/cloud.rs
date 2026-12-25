//! Optional backup of recordings, three ways:
//! - **a folder or network share**: a folder synced by a cloud app (Google
//!   Drive, OneDrive or Dropbox for desktop), another drive, or a NAS's
//!   shared folder (`\\NAS\cameras`, with its login if it needs one);
//! - **a NAS over FTP** (`ftp://nas.local/Cameras`), built in;
//! - **Google Drive or OneDrive directly** (`cloudlink.rs`: "Connect", a
//!   sign-in code entered on any phone), nothing to install;
//! - **rclone** (Google Drive, OneDrive, Dropbox, S3, Backblaze B2, … — anything
//!   rclone supports), no sync app needed.
//!
//! Finished files are copied to `<remote>/<camera id>/...`. Uploaded files are
//! remembered in `<camera folder>/.cloud-uploaded`.

use crate::config::CloudConfig;
use crate::manager::Manager;
use crate::sync::MutexExt;
use anyhow::{Context, Result, bail};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tracing::{info, warn};

async fn rclone(cfg: &CloudConfig, args: &[&str], secs: u64) -> Result<String> {
    let mut cmd = crate::load::cmd(&cfg.rclone_path);
    let out = crate::ran::output(cmd.args(args).stdin(std::process::Stdio::null()), Duration::from_secs(secs)).await.map_err(|e| match e.downcast_ref::<std::io::Error>() {
        Some(e) => anyhow::anyhow!("cannot run rclone ({e}); install it from rclone.org"),
        None => anyhow::anyhow!("rclone: {e}"),
    })?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        bail!("{}", err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("rclone failed").trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// A folder on this computer (synced by a cloud app) rather than an rclone remote.
pub fn is_local(remote: &str) -> bool {
    let r = remote.trim();
    r.starts_with('/') || r.starts_with("\\\\") || (r.len() > 2 && r.as_bytes()[1] == b':' && (r.as_bytes()[2] == b'\\' || r.as_bytes()[2] == b'/'))
}

/// How backups are going (shown in Settings).
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct CloudStatus {
    pub last_upload: Option<crate::clock::DateTime<crate::clock::Local>>,
    pub uploaded: u64,
    pub waiting: usize,
    pub last_error: Option<String>,
}

pub static STATUS: std::sync::Mutex<CloudStatus> = std::sync::Mutex::new(CloudStatus { last_upload: None, uploaded: 0, waiting: 0, last_error: None });

/// rclone accounts set up with `rclone config`.
pub async fn remotes(cfg: &CloudConfig) -> Result<Vec<String>> {
    let out = rclone(cfg, &["listremotes"], 20).await?;
    Ok(out.lines().map(|l| l.trim().trim_end_matches(':').to_string()).filter(|l| !l.is_empty()).collect())
}

/// Copy one file into a synced folder or NAS share: written under a
/// temporary name (`.partial`), flushed to the disk, checked — same size
/// and the same SHA-256 as the original, read back from the destination —
/// and only then renamed to its real name. A copy that doesn't match is
/// removed and the upload fails (it's tried again later); the original is
/// never touched.
pub fn copy_local(src: &Path, dest: &Path) -> Result<()> {
    copy_local_with(src, dest, None)
}

/// `copy_local`, saying how far it has got (☁ on an alert).
fn copy_local_with(src: &Path, dest: &Path, progress: Option<&Sending>) -> Result<()> {
    // (Each step says which file and what it was doing: a bare "file not found" told nobody which.)
    if let Some(p) = dest.parent() {
        std::fs::create_dir_all(p).with_context(|| format!("can't make the folder {}", p.display()))?;
    }
    let tmp = dest.with_extension(format!("{}.partial", dest.extension().and_then(|e| e.to_str()).unwrap_or("")));
    let res = (|| -> Result<()> {
        let reading = || format!("reading {}", src.display());
        let want = sha256_file(src).with_context(reading)?;
        let size = std::fs::metadata(src).with_context(reading)?.len();
        {
            let mut from = std::io::BufReader::with_capacity(1 << 20, std::fs::File::open(src).with_context(reading)?);
            let mut to = std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(&tmp).with_context(|| format!("writing {}", tmp.display()))?);
            use std::io::{Read, Write};
            let copying = || format!("copying {} to {}", src.display(), tmp.display());
            let (mut buf, mut got) = (vec![0u8; 1 << 20], 0u64);
            loop {
                let n = from.read(&mut buf).with_context(copying)?;
                if n == 0 {
                    break;
                }
                to.write_all(&buf[..n]).with_context(copying)?;
                got += n as u64;
                if let Some(p) = progress {
                    sending_to(p, got, size);
                }
            }
            to.flush().with_context(|| format!("writing {}", tmp.display()))?;
            // The copy has the original's time: it says when the recording ended (a copy made later would say when it
            // was moved, and the timeline would think the recording lasted until then).
            if let Ok(t) = std::fs::metadata(src).and_then(|m| m.modified()) {
                let _ = to.get_ref().set_modified(t);
            }
            to.get_ref().sync_all().with_context(|| format!("writing {}", tmp.display()))?;
        }
        let checking = || format!("checking the copy {}", tmp.display());
        let got_size = std::fs::metadata(&tmp).with_context(checking)?.len();
        anyhow::ensure!(got_size == size, "the copy of {} is {got_size} bytes, the original {size}", src.display());
        anyhow::ensure!(sha256_file(&tmp).with_context(checking)? == want, "the copy of {} doesn't match the original (checksum)", src.display());
        std::fs::rename(&tmp, dest).with_context(|| format!("renaming {} to {}", tmp.display(), dest.display()))?;
        Ok(())
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

use crate::jobs::sha256_raw as sha256_file;

/// A NAS's shared folder that needs a login: connect to it (Windows), so
/// copies there work, also when GAZE runs as a service.
#[cfg(windows)]
async fn connect_share(cfg: &CloudConfig) {
    connect_share_to(&cfg.remote, &cfg.user, &cfg.password).await;
}
#[cfg(windows)]
pub async fn connect_share_to(remote: &str, user: &str, password: &str) {
    let r = remote.trim();
    if !r.starts_with("\\\\") || user.trim().is_empty() {
        return;
    }
    // \\server\share
    let share: String = r.split('\\').filter(|p| !p.is_empty()).take(2).collect::<Vec<_>>().join("\\");
    let share = format!("\\\\{share}");
    // (Its command line isn't logged: the password is in it.)
    match crate::load::cmd("net").args(["use", &share, password, &format!("/user:{}", user.trim()), "/persistent:no"]).stdin(std::process::Stdio::null()).output().await {
        Ok(o) if !o.status.success() => {
            let said = String::from_utf8_lossy(&o.stderr).trim().to_string();
            tracing::debug!(detail = said, "signing in to {share} as {}: Windows' net use {}", user.trim(), crate::ran::ended(o.status));
        }
        Err(e) => tracing::debug!("signing in to {share}: Windows' net use couldn't be started: {e}"),
        _ => {}
    }
}
#[cfg(not(windows))]
async fn connect_share(_cfg: &CloudConfig) {}
#[cfg(not(windows))]
pub async fn connect_share_to(_remote: &str, _user: &str, _password: &str) {}

/// Check that the destination is reachable.
pub async fn test(mgr: &Manager, cfg: &CloudConfig) -> Result<String> {
    if let Some(s) = crate::cloudlink::Service::of(&cfg.service) {
        return crate::cloudlink::test(mgr, cfg, s).await;
    }
    if crate::ftp::is_ftp(&cfg.remote) {
        let t = crate::ftp::parse(&cfg.remote).ok_or_else(|| anyhow::anyhow!("enter the NAS like ftp://192.168.1.20/Cameras"))?;
        crate::ftp::test(&t, &cfg.user, &cfg.password).await?;
        return Ok(format!("Connected to {} — GAZE can save in {}", t.host, if t.folder.is_empty() { "/".to_string() } else { format!("/{}", t.folder) }));
    }
    if is_local(&cfg.remote) {
        connect_share(cfg).await;
        let dir = PathBuf::from(cfg.remote.trim());
        std::fs::create_dir_all(&dir).map_err(|e| anyhow::anyhow!("can't use {}: {e}", dir.display()))?;
        let probe = dir.join(".gaze-test");
        std::fs::write(&probe, b"ok").map_err(|e| anyhow::anyhow!("can't write in {}: {e}", dir.display()))?;
        let _ = std::fs::remove_file(probe);
        return Ok(format!("{} is ready — your sync app uploads what GAZE copies there", dir.display()));
    }
    let version = rclone(cfg, &["version"], 20).await?;
    let remote = cfg.remote.trim();
    if remote.is_empty() {
        bail!("enter a destination such as gdrive:NVR");
    }
    rclone(cfg, &["mkdir", remote], 60).await?;
    rclone(cfg, &["lsd", remote], 60).await?;
    Ok(format!("{} — {remote} is reachable", version.lines().next().unwrap_or("rclone").trim()))
}

/// The folder in the backup destination that shared files go into.
pub const SHARED_FOLDER: &str = "GAZE shared";

/// Share → a video too big for email: put it in the backup destination's
/// `SHARED_FOLDER`, deleted again after `SHARE_HOURS` (`sweep_shared`). Returns where it went and, with rclone (Google Drive,
/// OneDrive, Dropbox…), a link anyone who has it can open (`rclone link`).
/// Recording never depends on this.
pub async fn share_file(mgr: &Manager, cfg: &CloudConfig, name: &str, src: &Path) -> Result<(String, Option<String>)> {
    let name: String = name.chars().map(|c| if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() { ' ' } else { c }).collect();
    let name = name.trim().trim_start_matches('.').to_string();
    if name.is_empty() || !name.ends_with(".mp4") {
        bail!("not a video file name");
    }
    if let Some(s) = crate::cloudlink::Service::of(&cfg.service) {
        let (place, link, id) = crate::cloudlink::share(mgr, cfg, s, src, &format!("{SHARED_FOLDER}/{name}")).await?;
        remember_share(&shared_file(mgr), s.key(), &id, crate::clock::Utc::now());
        return Ok((place, link));
    }
    let remote = cfg.remote.trim();
    if remote.is_empty() {
        bail!("no backup destination: set one up in Settings → Backup (cloud / NAS)");
    }
    if crate::ftp::is_ftp(remote) {
        bail!("an FTP NAS can't give a link to share: use Google Drive, OneDrive or Dropbox (through rclone or their sync app) in Settings → Backup");
    }
    if is_local(remote) {
        connect_share(cfg).await;
        let dir = PathBuf::from(remote).join(SHARED_FOLDER);
        std::fs::create_dir_all(&dir).with_context(|| format!("can't use {}", dir.display()))?;
        let path = dir.join(&name);
        std::fs::copy(src, &path).with_context(|| format!("can't write {}", path.display()))?;
        remember_share(&shared_file(mgr), "local", &path.display().to_string(), crate::clock::Utc::now());
        return Ok((path.display().to_string(), None));
    }
    let dest = if remote.ends_with(':') || remote.ends_with('/') { format!("{remote}{SHARED_FOLDER}/{name}") } else { format!("{remote}/{SHARED_FOLDER}/{name}") };
    rclone(cfg, &["copyto", &src.to_string_lossy(), &dest], 1800).await?;
    remember_share(&shared_file(mgr), "rclone", &dest, crate::clock::Utc::now());
    let link = rclone(cfg, &["link", &dest], 60).await.ok().map(|l| l.trim().to_string()).filter(|l| l.starts_with("http"));
    info!("shared {name} to {dest}");
    Ok((dest, link))
}

/// A backup destination is set up (Google Drive / OneDrive connected, or a folder, NAS or rclone remote).
pub fn has_destination(cfg: &CloudConfig) -> bool {
    crate::cloudlink::Service::of(&cfg.service).is_some() || !cfg.remote.trim().is_empty()
}

/// One finished file to the backup destination, as `<camera id>/<rel>`.
async fn send(mgr: &Manager, cfg: &CloudConfig, cam_id: &str, path: &Path, rel: &str) -> Result<()> {
    let remote = cfg.remote.trim().trim_end_matches('/').to_string();
    if let Some(s) = crate::cloudlink::Service::of(&cfg.service) {
        crate::cloudlink::upload(mgr, cfg, s, path, &format!("{cam_id}/{rel}")).await
    } else if crate::ftp::is_ftp(&remote) {
        match crate::ftp::parse(&remote) {
            Some(t) => crate::ftp::upload(&t, &cfg.user, &cfg.password, path, &format!("{cam_id}/{rel}")).await,
            None => Err(anyhow::anyhow!("the FTP address isn't valid")),
        }
    } else if is_local(&remote) {
        let dest = PathBuf::from(&remote).join(cam_id).join(rel);
        let (p, h) = (path.to_path_buf(), sending_handle());
        tokio::task::spawn_blocking(move || copy_local_with(&p, &dest, h.as_deref())).await.map_err(anyhow::Error::from).and_then(|r| r)
    } else {
        let dest = format!("{remote}/{cam_id}/{rel}");
        rclone(cfg, &["copyto", &path.display().to_string(), &dest], 3600).await.map(|_| ())
    }
}

/// Where backups go, in words.
fn destination_name(cfg: &CloudConfig) -> String {
    match crate::cloudlink::Service::of(&cfg.service) {
        Some(crate::cloudlink::Service::Google) => format!("Google Drive \u{203a} {}", crate::cloudlink::TOP),
        Some(crate::cloudlink::Service::OneDrive) => "OneDrive \u{203a} Apps \u{203a} GAZE".into(),
        None => cfg.remote.trim().to_string(),
    }
}

/// An event ID as it is used in file names: nothing that could leave the events folder.
fn event_id_ok(id: &str) -> bool {
    !id.is_empty() && id.len() <= 100 && !id.starts_with('.') && id.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

/// An alert's "Back up" button: its clip and picture to the backup
/// destination now, whatever the automatic backup is set to send (or if it
/// is switched off). Files already copied are not sent again; what is sent
/// is remembered like the automatic backup's. Returns (sent, already there,
/// where).
pub async fn backup_event(mgr: &Manager, cfg: &crate::config::Config, cam: &crate::config::CameraConfig, event_id: &str) -> Result<(usize, usize, String)> {
    if !event_id_ok(event_id) {
        bail!("not an alert");
    }
    if !has_destination(&cfg.cloud) {
        bail!("no backup destination: set one up in Settings \u{2192} Backup (cloud / NAS)");
    }
    if crate::cloudlink::Service::of(&cfg.cloud.service).is_none() && is_local(cfg.cloud.remote.trim()) {
        connect_share(&cfg.cloud).await;
    }
    let dir = cfg.camera_dir(cam);
    let done = uploaded_list(&dir);
    let (mut sent, mut already) = (0, 0);
    let todo = |ext: &str| {
        let rel = format!("events/{event_id}.{ext}");
        let size = std::fs::metadata(dir.join(&rel)).ok().filter(|m| m.is_file()).map(|m| m.len());
        (rel, size)
    };
    // (For ☁'s progress: the bytes of what is still to send.)
    let total: u64 = ["mp4", "jpg"].iter().map(|e| todo(e)).filter(|(rel, _)| !done.contains(rel)).filter_map(|(_, s)| s).sum();
    let _ = SENDING.try_with(|p| p.total.store(total, Ordering::Relaxed));
    for ext in ["mp4", "jpg"] {
        let (rel, size) = todo(ext);
        let path = dir.join(&rel);
        let Some(size) = size else { continue };
        if done.contains(&rel) {
            already += 1;
            continue;
        }
        let _ = SENDING.try_with(|p| {
            p.cur.store(size, Ordering::Relaxed);
            sending_to(p, 0, 0);
        });
        send(mgr, &cfg.cloud, &cam.id, &path, &rel).await?;
        let _ = SENDING.try_with(|p| {
            p.base.fetch_add(size, Ordering::Relaxed);
            p.cur.store(0, Ordering::Relaxed);
            sending_to(p, 0, 0);
        });
        mark_uploaded(&dir, &rel);
        info!("[{}] cloud: backed up {rel} (Back up button)", cam.name);
        sent += 1;
    }
    if sent + already == 0 {
        bail!("this alert has no clip or picture saved");
    }
    Ok((sent, already, destination_name(&cfg.cloud)))
}

/// How long a shared copy stays in the backup destination's shared folder.
pub const SHARE_HOURS: i64 = 24;

/// A copy put in the shared folder (`share_file`), to delete after `SHARE_HOURS`.
/// `how`: "google" / "onedrive" (`what` = the file's ID), "rclone" (the
/// remote path) or "local" (the file's path). Only files listed here are
/// ever deleted, so a backup is never touched.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
struct Shared {
    at: crate::clock::DateTime<crate::clock::Utc>,
    how: String,
    what: String,
}

static SHARED_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn shared_file(mgr: &Manager) -> PathBuf {
    mgr.data_dir.join("cloud-shared.json")
}

fn shared_load(path: &Path) -> Vec<Shared> {
    crate::sync::read_json(path).unwrap_or_default()
}

fn shared_save(path: &Path, list: &[Shared]) {
    if let Ok(b) = serde_json::to_vec_pretty(list) {
        let _ = crate::sync::write_atomic(path, &b);
    }
}

/// Remember a shared copy; sharing the same file again starts its 24 hours anew.
fn remember_share(path: &Path, how: &str, what: &str, now: crate::clock::DateTime<crate::clock::Utc>) {
    let _g = SHARED_LOCK.locked();
    let mut list = shared_load(path);
    list.retain(|s| !(s.how == how && s.what == what));
    list.push(Shared { at: now, how: how.into(), what: what.into() });
    shared_save(path, &list);
}

/// Shared copies due to go: older than `SHARE_HOURS`.
fn shared_due(list: &[Shared], now: crate::clock::DateTime<crate::clock::Utc>) -> Vec<Shared> {
    list.iter().filter(|s| now - s.at >= crate::clock::Duration::hours(SHARE_HOURS)).cloned().collect()
}

async fn delete_shared(mgr: &Manager, cfg: &CloudConfig, s: &Shared) -> Result<()> {
    match s.how.as_str() {
        "google" | "onedrive" => {
            let svc = crate::cloudlink::Service::of(&s.how).context("unknown service")?;
            anyhow::ensure!(crate::cloudlink::Service::of(&cfg.service) == Some(svc), "{} is no longer connected", svc.name());
            crate::cloudlink::delete(mgr, cfg, svc, &s.what).await
        }
        "rclone" => rclone(cfg, &["deletefile", &s.what], 120).await.map(|_| ()),
        "local" => delete_local_shared(Path::new(&s.what)),
        _ => Ok(()),
    }
}

/// A shared copy in a folder: only ever one in the shared folder.
fn delete_local_shared(p: &Path) -> Result<()> {
    anyhow::ensure!(p.parent().and_then(|d| d.file_name()).is_some_and(|n| n == SHARED_FOLDER), "not in the shared folder");
    match std::fs::remove_file(p) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

/// Every ten minutes: delete shared copies older than `SHARE_HOURS`. One that
/// can't be deleted is tried again; after a week it is forgotten (and left).
/// Recording never depends on this.
pub async fn sweep_shared(mgr: Arc<Manager>) {
    let mut tick = tokio::time::interval(Duration::from_secs(600));
    loop {
        tick.tick().await;
        let path = shared_file(&mgr);
        let now = crate::clock::Utc::now();
        let due = {
            let _g = SHARED_LOCK.locked();
            shared_due(&shared_load(&path), now)
        };
        if due.is_empty() {
            continue;
        }
        let cfg = mgr.config();
        let mut gone = Vec::new();
        for s in due {
            match delete_shared(&mgr, &cfg.cloud, &s).await {
                Ok(()) => {
                    info!("cloud: deleted a shared copy after {SHARE_HOURS} hours ({} {})", s.how, s.what);
                    gone.push(s);
                }
                Err(e) if now - s.at > crate::clock::Duration::days(7) => {
                    warn!("cloud: couldn't delete a shared copy ({} {}): {e:#} — no longer trying; delete it by hand", s.how, s.what);
                    gone.push(s);
                }
                Err(e) => warn!("cloud: couldn't delete a shared copy yet ({} {}): {e:#}", s.how, s.what),
            }
        }
        let _g = SHARED_LOCK.locked();
        let mut list = shared_load(&path);
        list.retain(|s| !gone.contains(s));
        shared_save(&path, &list);
    }
}

/// A camera's list of what is in the backup, read again only when the file
/// changed: the alert list asks every few seconds (`backed_up`).
pub fn uploaded_cached(dir: &Path) -> Arc<HashSet<String>> {
    type Cached = HashMap<PathBuf, (Option<std::time::SystemTime>, u64, Arc<HashSet<String>>)>;
    static CACHE: Mutex<Option<Cached>> = Mutex::new(None);
    let file = dir.join(".cloud-uploaded");
    let meta = std::fs::metadata(&file).ok();
    let key = (meta.as_ref().and_then(|m| m.modified().ok()), meta.as_ref().map(|m| m.len()).unwrap_or(0));
    let mut g = CACHE.locked();
    let c = g.get_or_insert_with(HashMap::new);
    if let Some((t, n, set)) = c.get(dir)
        && (*t, *n) == key
    {
        return set.clone();
    }
    let set = Arc::new(uploaded_list(dir));
    c.insert(dir.to_path_buf(), (key.0, key.1, set.clone()));
    set
}

/// An alert is in the backup: its clip (or, without one, its picture).
pub fn alert_backed_up(done: &HashSet<String>, event_id: &str, has_clip: bool) -> bool {
    done.contains(&format!("events/{event_id}.{}", if has_clip { "mp4" } else { "jpg" }))
}

/// How far a ☁ backup of one alert has got (`start_backup`): the alert's
/// files' bytes (`total`, `base` for those already sent) and the file being
/// sent (`cur` of its bytes; `done` of `size` sent, which for Google Drive /
/// OneDrive may be a playable copy of a different size).
#[derive(Default)]
pub struct Sending {
    total: AtomicU64,
    base: AtomicU64,
    cur: AtomicU64,
    done: AtomicU64,
    size: AtomicU64,
}

impl Sending {
    /// Bytes of the alert's files sent so far.
    fn sent(&self) -> u64 {
        let (d, n) = (self.done.load(Ordering::Relaxed), self.size.load(Ordering::Relaxed));
        let part = if n == 0 { 0 } else { (self.cur.load(Ordering::Relaxed) as f64 * d.min(n) as f64 / n as f64) as u64 };
        (self.base.load(Ordering::Relaxed) + part).min(self.total.load(Ordering::Relaxed))
    }
}

tokio::task_local! {
    static SENDING: Arc<Sending>;
}

/// The upload loops say how far the file being sent has got (nothing
/// happens outside a ☁ backup of one alert).
pub fn sending(done: u64, size: u64) {
    let _ = SENDING.try_with(|p| sending_to(p, done, size));
}

fn sending_to(p: &Sending, done: u64, size: u64) {
    p.size.store(size, Ordering::Relaxed);
    p.done.store(done, Ordering::Relaxed);
}

/// A ☁ backup of one alert is watching this upload (smaller pieces, so its fill moves).
pub fn watched() -> bool {
    SENDING.try_with(|_| ()).is_ok()
}

/// The same, for work moved to another thread (`spawn_blocking`).
fn sending_handle() -> Option<Arc<Sending>> {
    SENDING.try_with(|p| p.clone()).ok()
}

/// A ☁ backup of one alert, as the page sees it (`/api/cameras/{id}/events/{eid}/backup`).
#[derive(Debug, Clone, Serialize, Default)]
pub struct BackupState {
    /// "running", "done" or "failed".
    pub state: &'static str,
    /// Bytes sent of all the alert's files to send.
    pub done: u64,
    pub total: u64,
    /// The way it's sent reports no progress (rclone): the page shows it's working.
    pub unknown: bool,
    pub message: String,
    #[serde(skip)]
    finished: Option<std::time::Instant>,
}

static BACKUPS: Mutex<Option<HashMap<String, BackupState>>> = Mutex::new(None);

fn with_backups<R>(f: impl FnOnce(&mut HashMap<String, BackupState>) -> R) -> R {
    let mut g = BACKUPS.locked();
    let m = g.get_or_insert_with(HashMap::new);
    // Finished ones are kept 10 minutes, for a page that looks late.
    m.retain(|_, b| b.finished.is_none_or(|t| t.elapsed() < Duration::from_secs(600)));
    f(m)
}

/// The latest ☁ backup of this alert, if one ran in the last minutes.
pub fn backup_state(cam_id: &str, event_id: &str) -> Option<BackupState> {
    with_backups(|m| m.get(&format!("{cam_id}/{event_id}")).cloned())
}

/// Back an alert up now, in the background (☁ on the alert's card and in an
/// opened alert): its progress is `backup_state`, and Tasks shows it too.
pub fn start_backup(mgr: Arc<Manager>, cam: crate::config::CameraConfig, event_id: String) -> Result<()> {
    let cfg = mgr.config();
    if !event_id_ok(&event_id) {
        bail!("not an alert");
    }
    if !has_destination(&cfg.cloud) {
        bail!("no backup destination: set one up in Settings \u{2192} Backup (cloud / NAS)");
    }
    let key = format!("{}/{event_id}", cam.id);
    let remote = cfg.cloud.remote.trim();
    let unknown = crate::cloudlink::Service::of(&cfg.cloud.service).is_none() && !crate::ftp::is_ftp(remote) && !is_local(remote);
    let fresh = with_backups(|m| {
        if m.get(&key).is_some_and(|b| b.state == "running") {
            return false;
        }
        m.insert(key.clone(), BackupState { state: "running", unknown, ..Default::default() });
        true
    });
    if !fresh {
        return Ok(()); // (already going: the page follows that one)
    }
    tokio::spawn(async move {
        let cfg = mgr.config();
        let job = crate::jobs::start("cloud", format!("Backing up an alert \u{2014} {}", cam.name));
        job.step("clip and picture");
        let sending = Arc::new(Sending::default());
        let work = SENDING.scope(sending.clone(), backup_event(&mgr, &cfg, &cam, &event_id));
        tokio::pin!(work);
        // Every quarter second while it runs: how far it has got.
        let mut tick = tokio::time::interval(Duration::from_millis(250));
        let res = loop {
            tokio::select! {
                r = &mut work => break r,
                _ = tick.tick() => {
                    let (done, total) = (sending.sent(), sending.total.load(Ordering::Relaxed));
                    job.bytes(done, total);
                    with_backups(|m| if let Some(b) = m.get_mut(&key) { (b.done, b.total) = (done, total); });
                }
            }
        };
        with_backups(|m| {
            if let Some(b) = m.get_mut(&key) {
                b.finished = Some(std::time::Instant::now());
                match &res {
                    Ok((sent, _, place)) => {
                        b.state = "done";
                        b.total = sending.total.load(Ordering::Relaxed);
                        b.done = b.total;
                        b.message = if *sent == 0 { format!("Already backed up \u{2014} {place}") } else { format!("Backed up to {place}") };
                    }
                    Err(e) => {
                        b.state = "failed";
                        b.message = format!("{e:#}");
                    }
                }
            }
        });
        if let Err(e) = res {
            job.fail(format!("{e:#}"));
        }
    });
    Ok(())
}

fn uploaded_list(dir: &Path) -> HashSet<String> {
    std::fs::read_to_string(dir.join(".cloud-uploaded")).map(|t| t.lines().map(String::from).collect()).unwrap_or_default()
}

fn mark_uploaded(dir: &Path, rel: &str) {
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join(".cloud-uploaded")) {
        let _ = writeln!(f, "{rel}");
    }
}

/// Files ready to upload: (path, relative name).
/// `mode`: "ai" = only alerts confirmed by object recognition, "events" =
/// every alert, "all" = alerts plus all continuous recordings.
fn pending(dir: &Path, mode: &str, store: Option<&crate::events::EventStore>, done: &HashSet<String>) -> Vec<(PathBuf, String)> {
    let all = mode == "all";
    // Event files are named after their event: "<event id>.mp4" / ".jpg".
    let verified = |name: &str| {
        let id = name.rsplit_once('.').map(|x| x.0).unwrap_or(name);
        store.and_then(|s| s.get(id)).is_some_and(|e| !e.labels.is_empty())
    };
    let mut out = Vec::new();
    let settled = |p: &Path| p.metadata().and_then(|m| m.modified()).map(|t| t.elapsed().unwrap_or_default() > Duration::from_secs(30)).unwrap_or(false);
    if let Ok(rd) = std::fs::read_dir(dir.join("events")) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let rel = format!("events/{name}");
            if (name.ends_with(".mp4") || name.ends_with(".jpg")) && !done.contains(&rel) && settled(&e.path()) && (mode != "ai" || verified(&name)) {
                out.push((e.path(), rel));
            }
        }
    }
    if all {
        let recs = crate::storage::list(dir);
        // Skip the newest file: it may still be recording.
        for r in recs.iter().skip(1) {
            let p = dir.join(&r.name);
            if !done.contains(&r.name) && settled(&p) {
                out.push((p, r.name.clone()));
            }
        }
    }
    out
}

pub async fn run(mgr: Arc<Manager>) {
    let mut tick = tokio::time::interval(Duration::from_secs(60));
    let mut last_error = String::new();
    // After a failure (NAS off, network down): wait longer each time — 1, 2,
    // 4 … up to 30 minutes — instead of trying every minute; back to normal
    // after a copy works. Recording carries on locally meanwhile, and
    // nothing is marked as copied until it really is.
    let mut fails: u32 = 0;
    let mut next_try = tokio::time::Instant::now();
    loop {
        tick.tick().await;
        let cfg = mgr.config();
        if !cfg.cloud.enabled {
            fails = 0;
            continue;
        }
        if tokio::time::Instant::now() < next_try {
            continue;
        }
        if !has_destination(&cfg.cloud) {
            continue;
        }
        if crate::cloudlink::Service::of(&cfg.cloud.service).is_none() && is_local(cfg.cloud.remote.trim()) {
            connect_share(&cfg.cloud).await;
        }
        let stores = mgr.event_stores();
        for cam in &cfg.cameras {
            let dir = cfg.camera_dir(cam);
            let done = uploaded_list(&dir);
            let store = stores.get(&cam.id).map(|s| s.as_ref());
            let todo = pending(&dir, &cfg.cloud.upload, store, &done);
            STATUS.locked().waiting = todo.len();
            let sizes: Vec<u64> = todo.iter().map(|(p, _)| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)).collect();
            let total_bytes: u64 = sizes.iter().sum();
            let n_files = todo.len();
            let mut bytes_done = 0u64;
            let began = std::time::Instant::now();
            let job = (!todo.is_empty()).then(|| {
                let j = crate::jobs::start("cloud", format!("Cloud backup — {}", cam.name));
                j.total(todo.len() as u64);
                j.transfer(0, total_bytes, 0);
                j
            });
            for (i, (path, rel)) in todo.into_iter().enumerate() {
                if let Some(j) = &job {
                    j.pause_point().await;
                    j.step(format!("{rel} (file {} of {n_files})", i + 1));
                }
                let res = send(&mgr, &cfg.cloud, &cam.id, &path, &rel).await;
                match res {
                    Ok(()) => {
                        fails = 0;
                        mark_uploaded(&dir, &rel);
                        bytes_done += sizes[i];
                        if let Some(j) = &job {
                            j.done_one();
                            let secs = began.elapsed().as_secs_f64().max(0.001);
                            j.transfer(bytes_done, total_bytes, (bytes_done as f64 / secs) as u64);
                        }
                        info!("[{}] cloud: uploaded {rel}", cam.name);
                        last_error.clear();
                        let mut st = STATUS.locked();
                        st.last_upload = Some(crate::clock::Local::now());
                        st.uploaded += 1;
                        st.waiting = st.waiting.saturating_sub(1);
                        st.last_error = None;
                    }
                    Err(e) => {
                        let msg = format!("{e:#}");
                        if msg != last_error {
                            warn!("[{}] cloud upload failed: {msg}", cam.name);
                            last_error = msg.clone();
                        }
                        if let Some(j) = &job {
                            j.fail(&msg);
                        }
                        STATUS.locked().last_error = Some(msg);
                        fails += 1;
                        let wait = Duration::from_secs((60u64 << (fails - 1).min(5)).min(1800));
                        next_try = tokio::time::Instant::now() + wait;
                        if fails > 1 {
                            warn!("cloud backup: failed {fails} times in a row — next try in {} min", wait.as_secs() / 60);
                        }
                        break;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_copies_go_after_a_day_and_only_those() {
        let path = std::env::temp_dir().join(format!("nvr-shared-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let now = crate::clock::Utc::now();
        remember_share(&path, "google", "old", now - crate::clock::Duration::hours(25));
        remember_share(&path, "google", "new", now - crate::clock::Duration::hours(2));
        remember_share(&path, "local", "/x/GAZE shared/a.mp4", now - crate::clock::Duration::hours(30));
        let due: Vec<String> = shared_due(&shared_load(&path), now).into_iter().map(|s| s.what).collect();
        assert_eq!(due, ["old", "/x/GAZE shared/a.mp4"]);
        // Shared again: its day starts anew, listed once.
        remember_share(&path, "google", "old", now);
        let list = shared_load(&path);
        assert_eq!(list.iter().filter(|s| s.what == "old").count(), 1);
        assert_eq!(shared_due(&list, now).len(), 1);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn only_the_shared_folder_is_cleared_locally() {
        let dir = std::env::temp_dir().join(format!("nvr-shared-dir-{}", std::process::id()));
        let backup = dir.join("cam").join("events");
        let shared = dir.join(SHARED_FOLDER);
        std::fs::create_dir_all(&backup).unwrap();
        std::fs::create_dir_all(&shared).unwrap();
        let kept = backup.join("ev.mp4");
        let gone = shared.join("ev.mp4");
        std::fs::write(&kept, b"x").unwrap();
        std::fs::write(&gone, b"x").unwrap();
        assert!(delete_local_shared(&kept).is_err());
        assert!(kept.exists(), "a backup is never deleted");
        delete_local_shared(&gone).unwrap();
        assert!(!gone.exists());
        delete_local_shared(&gone).unwrap(); // already gone: done
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn alert_ids_stay_in_the_events_folder() {
        assert!(event_id_ok("ev-20261212-101500-ab12"));
        for bad in ["", "../x", "a/b", "a\\b", ".hidden", "a b"] {
            assert!(!event_id_ok(bad), "{bad}");
        }
    }

    #[test]
    fn local_or_rclone() {
        assert!(is_local(r"C:\Users\me\Google Drive\GAZE"));
        assert!(is_local("D:/Backups"));
        assert!(is_local(r"\\NAS\cameras"));
        assert!(is_local("/home/me/Dropbox"));
        assert!(!is_local("gdrive:NVR"));
        assert!(!is_local("b2:bucket/cams"));
    }
    use crate::events::{Event, EventStore, Label};

    #[test]
    fn ai_mode_uploads_only_recognized_alerts() {
        let dir = std::env::temp_dir().join(format!("nvr-cloud-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = EventStore::open(&dir);
        let now = crate::clock::Local::now();
        let ev = |id: &str, labels: Vec<Label>| Event {
            id: id.into(),
            camera: "c".into(),
            start: now,
            end: now,
            labels,
            motion: true,
            thumb: Some(format!("{id}.jpg")),
            clip: Some(format!("{id}.mp4")),
            clip_start: None,
            focus: None,
            boxes: Vec::new(),
            notes: Vec::new(),
            thumb_at: None,
            faces: Vec::new(),
            plates: Vec::new(),
            identified: false,
            items: Vec::new(),
            notified: 0,
            suspicious: String::new(),
            hd_checking: false,
            from_camera: false,
            hd_snap: None,
            meaning: None,
            seen: String::new(),
        };
        store.save_detected(ev("ev-person", vec![Label { label: "person".into(), score: 0.9, color: None, hd: None, first: None, last: None }]));
        store.save_detected(ev("ev-motion", vec![]));
        for f in ["ev-person.jpg", "ev-person.mp4", "ev-motion.jpg", "ev-motion.mp4"] {
            let p = dir.join("events").join(f);
            std::fs::write(&p, b"x").unwrap();
            let old = std::time::SystemTime::now() - Duration::from_secs(120);
            std::fs::File::options().write(true).open(&p).unwrap().set_modified(old).unwrap();
        }
        store.flush();
        let mut ai: Vec<String> = pending(&dir, "ai", Some(&store), &HashSet::new()).into_iter().map(|x| x.1).collect();
        ai.sort();
        assert_eq!(ai, ["events/ev-person.jpg", "events/ev-person.mp4"]);
        assert_eq!(pending(&dir, "events", Some(&store), &HashSet::new()).len(), 4);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn copies_are_checked_before_they_count() {
        let dir = std::env::temp_dir().join(format!("gaze-copy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("a.mp4");
        let data: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&src, &data).unwrap();
        let dest = dir.join("nas").join("cam").join("a.mp4");
        copy_local(&src, &dest).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), data);
        assert!(!dest.with_extension("mp4.partial").exists());
        assert_eq!(sha256_file(&src).unwrap(), sha256_file(&dest).unwrap());
        // A missing original: nothing left behind.
        assert!(copy_local(&dir.join("gone.mp4"), &dir.join("nas").join("gone.mp4")).is_err());
        assert!(!dir.join("nas").join("gone.mp4").exists() && !dir.join("nas").join("gone.mp4.partial").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
