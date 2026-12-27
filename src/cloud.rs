//! The places a backup can go to (what goes there, and when: `backup.rs`):
//! - **a folder or network share**: a folder synced by a cloud app (Google
//!   Drive, OneDrive or Dropbox for desktop), another drive, or a NAS's
//!   shared folder (`\\NAS\cameras`, with its login if it needs one);
//! - **a NAS over FTP** (`ftp://nas.local/Cameras`), built in;
//! - **Google Drive or OneDrive directly** (`cloudlink.rs`: "Connect", a
//!   sign-in code entered on any phone), nothing to install;
//! - **rclone** (Google Drive, OneDrive, Dropbox, S3, Backblaze B2, … — anything
//!   rclone supports), no sync app needed.
//!
//! `send` puts a file there as `<the camera's name>/<its name in the camera's folder>` (`camera_folder`), an alert's as
//! `<the camera's name>/<the day>/<its name>`.
//! Share's copies for a video too big for email go there too (`share_file`).

use crate::cloudlink::Service;
use crate::config::{CameraConfig, CloudConfig, Config};
use crate::manager::Manager;
use crate::oswhy::failed;
use crate::sync::MutexExt;
use anyhow::{Context, Result, bail};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tracing::{debug, info, warn};

async fn rclone(cfg: &CloudConfig, args: &[&str], secs: u64) -> Result<String> {
    let mut cmd = crate::load::cmd(&cfg.rclone_path);
    let out = crate::ran::output(cmd.args(args).stdin(std::process::Stdio::null()), Duration::from_secs(secs)).await.map_err(|e| match e.downcast_ref::<std::io::Error>() {
        Some(e) => no_rclone(e),
        None => anyhow::anyhow!("rclone: {e}"),
    })?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        bail!("{}", err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("rclone failed").trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn no_rclone(e: &std::io::Error) -> anyhow::Error {
    anyhow::anyhow!("cannot run rclone ({e}); install it from rclone.org")
}

/// Copy a file with rclone, which says every second how far it has got. (No time limit: a big recording over a slow
/// line takes hours; rclone itself gives up when nothing moves.)
async fn rclone_copy(cfg: &CloudConfig, src: &Path, dest: &str) -> Result<()> {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let mut cmd = crate::load::cmd(&cfg.rclone_path);
    if limit(cfg) > 0 {
        // (In KiB a second. Alerts and recordings are copied side by side, each by an rclone of its own.)
        cmd.arg("--bwlimit").arg(format!("{}k", limit(cfg) / 1024 / if cfg.copies("recordings") { 2 } else { 1 }));
    }
    cmd.args(["copyto", "--use-json-log", "--stats", "1s", "--stats-log-level", "NOTICE"]).arg(src).arg(dest);
    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped()).kill_on_drop(true);
    let (mut child, said) = crate::ran::start(&mut cmd, "backup").map_err(|e| e.downcast_ref::<std::io::Error>().map(no_rclone).unwrap_or(e))?;
    let size = std::fs::metadata(src).map(|m| m.len()).unwrap_or(0);
    let mut sent = Meter::of(0, size, true);
    let mut wrong = String::new();
    let mut lines = BufReader::new(child.stderr.take().context("rclone says nothing")?).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let v: serde_json::Value = serde_json::from_str(&line).unwrap_or_default();
        if let Some(bytes) = v["stats"]["bytes"].as_u64() {
            sent.at_least(bytes);
            continue;
        }
        said.add(&line);
        if matches!(v["level"].as_str(), Some("error" | "critical" | "fatal")) || v.is_null() {
            wrong = v["msg"].as_str().unwrap_or(&line).trim().to_string();
        }
    }
    let status = child.wait().await?;
    if !status.success() {
        said.log_end(status);
        let low = wrong.to_ascii_lowercase();
        if low.contains("quota") && low.contains("exceeded") && !low.contains("rate") || low.contains("insufficient storage") || low.contains("no space left") {
            return Err(Full(wrong).into());
        }
        bail!("rclone: {}", if wrong.is_empty() { "failed".into() } else { wrong });
    }
    sent.at_least(size);
    Ok(())
}

/// The place has no room for the file: nothing gets there until some is made.
#[derive(Debug)]
pub struct Full(pub String);

impl std::fmt::Display for Full {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "no room is left there ({})", self.0)
    }
}
impl std::error::Error for Full {}

/// Bytes sent over the network to a backup since GAZE started (System \u{2192} the network graph).
pub static SENT: AtomicU64 = AtomicU64::new(0);

/// How far what is being sent has got (`backup.rs`, the page's ☁): the files' bytes (`total`, `base` for those already
/// sent) and the file being sent (`cur` of its bytes; `done` of `size` sent, which for Google Drive / OneDrive may be a
/// playable copy of a different size).
#[derive(Default)]
pub struct Sending {
    pub total: AtomicU64,
    pub base: AtomicU64,
    pub cur: AtomicU64,
    done: AtomicU64,
    size: AtomicU64,
}

impl Sending {
    /// The next file, of so many bytes.
    pub fn file(&self, size: u64) {
        self.at(0, 0);
        self.cur.store(size, Ordering::Relaxed);
    }
    /// It is there.
    pub fn file_done(&self) {
        self.base.fetch_add(self.cur.swap(0, Ordering::Relaxed), Ordering::Relaxed);
        self.at(0, 0);
    }
    fn at(&self, done: u64, size: u64) {
        self.size.store(size, Ordering::Relaxed);
        self.done.store(done, Ordering::Relaxed);
    }
    /// Bytes sent so far, of `total`.
    pub fn sent(&self) -> u64 {
        let (d, n) = (self.done.load(Ordering::Relaxed), self.size.load(Ordering::Relaxed));
        let part = if n == 0 { 0 } else { (self.cur.load(Ordering::Relaxed) as f64 * d.min(n) as f64 / n as f64) as u64 };
        (self.base.load(Ordering::Relaxed) + part).min(self.total.load(Ordering::Relaxed))
    }
}

tokio::task_local! {
    /// What the files sent by this task are counted in.
    pub static SENDING: Arc<Sending>;
}

/// No more bytes a second than this go to a backup over the network, all copies together (`CloudConfig::limit_mbps`; 0:
/// no limit).
static LIMIT: AtomicU64 = AtomicU64::new(0);

/// `CloudConfig::limit_mbps` in bytes a second.
fn limit(cfg: &CloudConfig) -> u64 {
    cfg.limit_mbps as u64 * 125_000
}

/// So slow that a big piece might not arrive in the time a request may take.
pub fn slow() -> bool {
    (1..250_000).contains(&LIMIT.load(Ordering::Relaxed))
}

/// With a limit: when the next `n` bytes may go (None: now).
fn turn(n: usize) -> Option<std::time::Instant> {
    static NEXT: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    let limit = LIMIT.load(Ordering::Relaxed);
    if limit == 0 {
        return None;
    }
    let now = std::time::Instant::now();
    let mut next = NEXT.locked();
    let at = next.map_or(now, |t| t.max(now));
    *next = Some(at + Duration::from_secs_f64(n as f64 / limit as f64));
    (at > now).then_some(at)
}

/// Counts a file's bytes as they leave: for the progress shown and, over the network, for the network graph. Made in
/// the task that sends, usable anywhere.
pub struct Meter {
    progress: Option<Arc<Sending>>,
    at: u64,
    size: u64,
    network: bool,
    /// Whoever wanted the file no longer does (`send` was dropped; for a copy in a thread, which goes on by itself).
    stop: Arc<AtomicBool>,
}

struct StopWhenDropped(Arc<AtomicBool>);
impl Drop for StopWhenDropped {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

impl Meter {
    /// A file of `size` bytes, sent from `at` on.
    pub fn of(at: u64, size: u64, network: bool) -> Meter {
        Meter { progress: SENDING.try_with(|p| p.clone()).ok(), at, size, network, stop: Arc::default() }
    }
    /// So many bytes go now, or at the time returned (`limit_mbps`; what is shared by hand isn't held back).
    #[must_use]
    pub fn more(&mut self, n: usize) -> Option<std::time::Instant> {
        self.count(n);
        if self.network && self.progress.is_some() { turn(n) } else { None }
    }
    /// `more` in a thread: waits.
    fn more_here(&mut self, n: usize) -> Result<()> {
        let at = self.more(n);
        loop {
            anyhow::ensure!(!self.stop.load(Ordering::Relaxed), "no longer wanted");
            let Some(left) = at.and_then(|t| t.checked_duration_since(std::time::Instant::now())).filter(|d| !d.is_zero()) else { return Ok(()) };
            std::thread::sleep(left.min(Duration::from_millis(200)));
        }
    }
    fn count(&mut self, n: usize) {
        self.at += n as u64;
        if let Some(p) = &self.progress {
            p.at(self.at, self.size);
        }
        if self.network {
            SENT.fetch_add(n as u64, Ordering::Relaxed);
        }
    }
    fn at_least(&mut self, at: u64) {
        self.count(at.saturating_sub(self.at) as usize);
    }
}

/// A folder on this computer (synced by a cloud app) rather than an rclone remote.
pub fn is_local(remote: &str) -> bool {
    let r = remote.trim();
    r.starts_with('/') || r.starts_with("\\\\") || (r.len() > 2 && r.as_bytes()[1] == b':' && (r.as_bytes()[2] == b'\\' || r.as_bytes()[2] == b'/'))
}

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

/// `copy_local`, counted.
fn copy_local_with(src: &Path, dest: &Path, mut sent: Option<Meter>) -> Result<()> {
    // (Each step says which file and what it was doing: a bare "file not found" told nobody which.)
    if let Some(p) = dest.parent() {
        std::fs::create_dir_all(p).map_err(failed("can't make the folder", p))?;
    }
    let tmp = dest.with_extension(format!("{}.partial", dest.extension().and_then(|e| e.to_str()).unwrap_or("")));
    let res = (|| -> Result<()> {
        let want = sha256_file(src).map_err(failed("reading", src))?;
        let size = std::fs::metadata(src).map_err(failed("reading", src))?.len();
        {
            let mut from = std::io::BufReader::with_capacity(1 << 20, std::fs::File::open(src).map_err(failed("reading", src))?);
            let mut to = std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(&tmp).map_err(failed("writing", &tmp))?);
            use std::io::{Read, Write};
            let copying = || format!("copying {} to {}", src.display(), tmp.display());
            let mut buf = vec![0u8; 1 << 20];
            loop {
                let n = from.read(&mut buf).with_context(copying)?;
                if n == 0 {
                    break;
                }
                if let Some(s) = &mut sent {
                    s.more_here(n)?;
                }
                to.write_all(&buf[..n]).with_context(copying)?;
            }
            to.flush().map_err(failed("writing", &tmp))?;
            // The copy has the original's time: it says when the recording ended (a copy made later would say when it
            // was moved, and the timeline would think the recording lasted until then).
            if let Ok(t) = std::fs::metadata(src).and_then(|m| m.modified()) {
                let _ = to.get_ref().set_modified(t);
            }
            to.get_ref().sync_all().map_err(failed("writing", &tmp))?;
        }
        let checking = || format!("checking the copy {}", tmp.display());
        let got_size = std::fs::metadata(&tmp).with_context(checking)?.len();
        anyhow::ensure!(got_size == size, "the copy of {} is {got_size} bytes, the original {size}", src.display());
        anyhow::ensure!(sha256_file(&tmp).with_context(checking)? == want, "the copy of {} doesn't match the original (checksum)", src.display());
        std::fs::rename(&tmp, dest).map_err(failed("putting the copy in its place,", dest))?;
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

/// Settings \u{2192} Backup \u{2192} Test: a small file is saved there and deleted again. Says what it found.
pub async fn test(mgr: &Manager, cfg: &CloudConfig) -> Result<String> {
    let mut said = try_place(mgr, cfg).await?;
    if let Some(free) = room(mgr, cfg).await {
        said += &format!(". {} free", crate::computer::gb(free));
        if free < LEAST_ROOM {
            said += ": too little, nothing more is copied there until there is more";
        }
    }
    let dir = PathBuf::from(cfg.remote.trim());
    if folder(cfg).is_some() && !crate::storage::is_network_path(&dir) {
        let disk = |d: &Path| crate::sysmon::disk_id(d);
        if disk(&dir).is_some_and(|d| Some(d) == disk(&mgr.config().storage.dir)) {
            said += ". This folder is on the same drive as the recordings: the copies take room from them, and a broken drive takes both. It makes sense only if an app (such as Google Drive for desktop) uploads the folder";
        }
    }
    Ok(said)
}

async fn try_place(mgr: &Manager, cfg: &CloudConfig) -> Result<String> {
    if let Some(s) = Service::of(&cfg.service) {
        return crate::cloudlink::test(mgr, cfg, s).await;
    }
    let remote = cfg.remote.trim();
    if crate::ftp::is_ftp(remote) {
        let t = crate::ftp::parse(remote).ok_or_else(|| anyhow::anyhow!("enter the NAS like ftp://192.168.1.20/Cameras"))?;
        crate::ftp::test(&t, &cfg.user, &cfg.password).await?;
        return Ok(format!("Connected to {} \u{2014} GAZE can save in {}", t.host, if t.folder.is_empty() { "/".to_string() } else { format!("/{}", t.folder) }));
    }
    if let Some(dir) = folder(cfg) {
        connect_share(cfg).await;
        check_folder(&mgr.config(), &dir)?;
        std::fs::create_dir_all(&dir).map_err(failed("can't use", &dir))?;
        let probe = dir.join(".gaze-test");
        std::fs::write(&probe, b"ok").map_err(failed("can't write in", &dir))?;
        let _ = std::fs::remove_file(probe);
        return Ok(format!("GAZE can save in {}", dir.display()));
    }
    if remote.is_empty() {
        bail!("choose where to back up to first");
    }
    rclone(cfg, &["version"], 20).await?;
    rclone(cfg, &["mkdir", remote], 60).await?;
    let probe = mgr.data_dir.join("backup-test.txt");
    std::fs::write(&probe, "GAZE made this file to see whether it can save here. It can be deleted.\n").map_err(failed("writing", &probe))?;
    let there = beside(remote, "GAZE test.txt");
    let r = rclone_copy(cfg, &probe, &there).await;
    let _ = std::fs::remove_file(&probe);
    r?;
    if let Err(e) = rclone(cfg, &["deletefile", &there], 60).await {
        debug!("rclone: the test file couldn't be deleted ({e:#})");
    }
    Ok(format!("GAZE can save in {remote}"))
}

/// With less room than this nothing more is copied. (Google counts Gmail in: at 0 the account gets no mail any more.)
pub const LEAST_ROOM: u64 = 500_000_000;

/// The room at a place, in bytes, as far as it tells.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Space {
    pub free: Option<u64>,
    pub used: Option<u64>,
    pub total: Option<u64>,
}

/// What a place said last, and when; None: it couldn't be asked.
struct Asked {
    place: String,
    at: Instant,
    said: Option<Space>,
}
static ASKED: std::sync::Mutex<Option<Asked>> = std::sync::Mutex::new(None);

/// Room left there, in bytes, where that can be told.
pub async fn room(mgr: &Manager, cfg: &CloudConfig) -> Option<u64> {
    let said = ask_space(mgr, cfg).await.inspect_err(|e| debug!("backup: the free space there isn't known: {e:#}")).ok();
    if let Some(place) = place(cfg) {
        *ASKED.locked() = Some(Asked { place, at: Instant::now(), said });
    }
    said?.free
}

async fn ask_space(mgr: &Manager, cfg: &CloudConfig) -> Result<Space> {
    if let Some(s) = Service::of(&cfg.service) {
        return crate::cloudlink::space(mgr, cfg, s).await;
    }
    if let Some(dir) = folder(cfg) {
        let (free, total) = tokio::task::spawn_blocking(move || crate::sysmon::disk_space(&dir)).await?.context("the folder can't be reached")?;
        return Ok(Space { free: Some(free), used: Some(total.saturating_sub(free)), total: Some(total) });
    }
    if crate::ftp::is_ftp(&cfg.remote) {
        return Ok(Space::default());
    }
    let said: serde_json::Value = serde_json::from_str(&rclone(cfg, &["about", "--json", cfg.remote.trim()], 60).await?)?;
    Ok(Space { free: said["free"].as_u64(), used: said["used"].as_u64(), total: said["total"].as_u64() })
}

/// The room at the place as it was last told, for the page: asked again in the background after 5 minutes (one that
/// didn't answer after one), never waited for. None: not asked yet; Some(None): it can't be asked.
pub fn space_known(mgr: &Arc<Manager>, cfg: &CloudConfig) -> Option<Option<Space>> {
    static ASKING: AtomicBool = AtomicBool::new(false);
    let here = place(cfg)?;
    let (known, due) = match &*ASKED.locked() {
        Some(a) if a.place == here => (Some(a.said), a.at.elapsed() > Duration::from_secs(if a.said.is_some() { 300 } else { 60 })),
        _ => (None, true),
    };
    if due && !ASKING.swap(true, Ordering::SeqCst) {
        let (mgr, cfg) = (mgr.clone(), cfg.clone());
        tokio::spawn(async move {
            // (Also if this fails badly: asked again next time.)
            struct Done;
            impl Drop for Done {
                fn drop(&mut self) {
                    ASKING.store(false, Ordering::SeqCst);
                }
            }
            let _done = Done;
            room(&mgr, &cfg).await;
        });
    }
    known
}

/// The folder backups go to, when it is one on this computer or a network share.
pub fn folder(cfg: &CloudConfig) -> Option<PathBuf> {
    (Service::of(&cfg.service).is_none() && is_local(&cfg.remote)).then(|| PathBuf::from(cfg.remote.trim()))
}

/// Refuse a backup folder in which the copies would be taken for recordings, and tidied away like them: the recordings
/// folder, a camera's own, deep storage, or a folder in one of them.
pub fn check_folder(cfg: &Config, dir: &Path) -> Result<()> {
    let real = |p: &Path| {
        // (A folder that isn't there yet: by the nearest one above it that is. Windows writes the path of one that is there
        // as `\\?\C:\…`, which no plain path begins with.)
        let p = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
        let p = p.ancestors().find_map(|a| Some(std::fs::canonicalize(a).ok()?.join(p.strip_prefix(a).ok()?))).unwrap_or(p);
        PathBuf::from(if cfg!(windows) { p.to_string_lossy().to_lowercase() } else { p.to_string_lossy().into_owned() })
    };
    let to = real(dir);
    let mut ours = vec![(cfg.storage.dir.clone(), "the recordings folder")];
    ours.extend(cfg.cameras.iter().map(|c| (cfg.camera_dir(c), "a camera's recordings folder")));
    if !cfg.storage.archive.dir.as_os_str().is_empty() {
        ours.push((cfg.storage.archive.dir.clone(), "the deep storage folder"));
    }
    for (d, what) in &ours {
        let d = real(d);
        // (Copies go in a folder for each camera.)
        if to.starts_with(&d) || cfg.cameras.iter().any(|c| d.starts_with(real(&dir.join(&c.id))) || d.starts_with(real(&dir.join(camera_folder(cfg, c))))) {
            bail!("Backup: {} is {what}, or inside it. GAZE deletes old files there; choose another folder", dir.display());
        }
    }
    Ok(())
}

/// Refuse choices of the page that would back nothing up, or into the recordings. (Only when they are saved: a settings
/// file with them still loads.)
pub fn check_choice(cfg: &Config, sent: &CloudConfig) -> Result<()> {
    let c = &cfg.cloud;
    if c.what.is_empty() {
        bail!("Backup: tick at least one thing to back up");
    }
    if c.kinds.is_empty() && !sent.kinds.is_empty() && c.copies("ai") {
        bail!("Backup: tick at least one kind of alert the AI recognised, or untick them all together");
    }
    if c.quality.is_empty() {
        bail!("Backup: tick HD, SD or both");
    }
    if !c.cameras.is_empty() && !cfg.cameras.iter().any(|x| c.cameras.contains(&x.id)) {
        bail!("Backup: tick at least one camera");
    }
    match folder(c) {
        Some(d) => check_folder(cfg, &d),
        None => Ok(()),
    }
}

/// Which place this is, as a short text without the address: what is there is remembered for each place on its own
/// (`backup.rs`). None: no place is set up, or its account isn't connected.
pub fn place(cfg: &CloudConfig) -> Option<String> {
    let remote = cfg.remote.trim().trim_end_matches(['/', '\\']);
    let (kind, whose) = match Service::of(&cfg.service) {
        Some(_) if cfg.token.is_empty() => return None,
        Some(s) => (s.key(), cfg.account.trim().to_lowercase()),
        None if remote.is_empty() => return None,
        None => match crate::ftp::parse(remote) {
            Some(t) => ("ftp", format!("{}:{}/{}", t.host.to_lowercase(), t.port, t.folder)),
            None if is_local(remote) => ("folder", remote.replace('/', "\\").to_lowercase()),
            None => ("rclone", remote.to_string()),
        },
    };
    Some(format!("{kind} {}", &crate::jobs::sha256_hex(whose.as_bytes())[..12]))
}

/// Why there is no `place`.
pub fn no_place(cfg: &CloudConfig) -> anyhow::Error {
    match Service::of(&cfg.service) {
        Some(s) => anyhow::anyhow!("{} isn't connected: press Connect in Settings \u{2192} Backup", s.name()),
        None => anyhow::anyhow!("no backup destination: set one up in Settings \u{2192} Backup (cloud / NAS)"),
    }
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
    if let Some(s) = Service::of(&cfg.service) {
        let (place, link, id) = crate::cloudlink::share(mgr, cfg, s, src, &format!("{SHARED_FOLDER}/{name}")).await?;
        remember_share(&shared_file(mgr), s.key(), &id, crate::clock::Utc::now());
        return Ok((place, link));
    }
    let remote = cfg.remote.trim();
    if remote.is_empty() {
        return Err(no_place(cfg));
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
    let dest = beside(remote, &format!("{SHARED_FOLDER}/{name}"));
    rclone(cfg, &["copyto", &src.to_string_lossy(), &dest], 1800).await?;
    remember_share(&shared_file(mgr), "rclone", &dest, crate::clock::Utc::now());
    let link = rclone(cfg, &["link", &dest], 60).await.ok().map(|l| l.trim().to_string()).filter(|l| l.starts_with("http"));
    info!("shared {name} to {dest}");
    Ok((dest, link))
}

/// `rel` in an rclone remote ("gdrive:", "gdrive:NVR").
fn beside(remote: &str, rel: &str) -> String {
    if remote.ends_with([':', '/']) { format!("{remote}{rel}") } else { format!("{remote}/{rel}") }
}

/// A backup destination is set up (Google Drive / OneDrive connected, or a folder, NAS or rclone remote).
pub fn has_destination(cfg: &CloudConfig) -> bool {
    Service::of(&cfg.service).is_some() || !cfg.remote.trim().is_empty()
}

/// Before files are sent: sign in to a NAS's share that needs it.
pub async fn ready(cfg: &CloudConfig) {
    if folder(cfg).is_some() {
        connect_share(cfg).await;
    }
}

/// The folder for a camera's copies: its name, as far as a folder can have it. (Two cameras never share one, nor does one
/// get a folder that is named by another's ID, where copies made before 1.0.58 are.)
pub fn camera_folder(cfg: &Config, cam: &CameraConfig) -> String {
    let named = |c: &CameraConfig| crate::config::folder_name(&c.name, &c.id);
    let own = named(cam);
    let is = |n: &str| n.to_lowercase() == own.to_lowercase();
    if is(SHARED_FOLDER) || cfg.cameras.iter().any(|c| c.id != cam.id && (is(&named(c)) || is(&c.id))) { format!("{own} ({})", cam.id) } else { own }
}

/// One finished file to the backup destination, as `<cam_folder>/<rel>`. How big it is there (a copy made to play in the
/// browser has another size).
pub async fn send(mgr: &Manager, cfg: &CloudConfig, cam_folder: &str, path: &Path, rel: &str) -> Result<u64> {
    let to = format!("{cam_folder}/{rel}");
    let size = tokio::fs::metadata(path).await?.len();
    let remote = cfg.remote.trim();
    LIMIT.store(limit(cfg), Ordering::Relaxed);
    if let Some(s) = Service::of(&cfg.service) {
        return crate::cloudlink::upload(mgr, cfg, s, path, &to).await;
    } else if crate::ftp::is_ftp(remote) {
        let t = crate::ftp::parse(remote).context("the FTP address isn't valid")?;
        crate::ftp::upload(&t, &cfg.user, &cfg.password, path, &to).await?;
    } else if let Some(dir) = folder(cfg) {
        let (src, dest) = (path.to_path_buf(), dir.join(cam_folder).join(rel));
        let sent = Meter::of(0, size, crate::storage::is_network_path(&dir));
        let _stop = StopWhenDropped(sent.stop.clone());
        tokio::task::spawn_blocking(move || copy_local_with(&src, &dest, Some(sent))).await??;
    } else {
        rclone_copy(cfg, path, &beside(remote, &to)).await?;
    }
    Ok(size)
}

/// How big the files in these folders there are, by their path ("Front Door/2026-12-27/ev-1.mp4"). Others may be among
/// them; a folder that isn't there has none.
pub async fn sizes(mgr: &Manager, cfg: &CloudConfig, dirs: Vec<String>) -> Result<HashMap<String, u64>> {
    let remote = cfg.remote.trim();
    if dirs.is_empty() {
        return Ok(HashMap::new());
    }
    if let Some(s) = Service::of(&cfg.service) {
        crate::cloudlink::sizes(mgr, cfg, s, &dirs).await
    } else if crate::ftp::is_ftp(remote) {
        let t = crate::ftp::parse(remote).context("the FTP address isn't valid")?;
        crate::ftp::sizes(&t, &cfg.user, &cfg.password, &dirs).await
    } else if let Some(root) = folder(cfg) {
        tokio::task::spawn_blocking(move || sizes_local(&root, &dirs)).await?
    } else {
        let said = rclone(cfg, &["lsf", "-R", "--files-only", "--format", "sp", "--separator", "|", remote], 1800).await?;
        Ok(said.lines().filter_map(|l| l.split_once('|')).filter_map(|(n, p)| Some((p.to_string(), n.parse().ok()?))).collect())
    }
}

fn sizes_local(root: &Path, dirs: &[String]) -> Result<HashMap<String, u64>> {
    anyhow::ensure!(root.is_dir(), "the folder {} can't be reached", root.display());
    let mut out = HashMap::new();
    for d in dirs {
        let at = root.join(d);
        let files = match std::fs::read_dir(&at) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            r => r.map_err(failed("reading the folder", &at))?,
        };
        for f in files {
            let f = f.map_err(failed("reading the folder", &at))?;
            if let Some(m) = f.metadata().ok().filter(|m| m.is_file()) {
                out.insert(format!("{d}/{}", f.file_name().to_string_lossy()), m.len());
            }
        }
    }
    Ok(out)
}

/// Delete copies GAZE put there (`backup.rs` has the list), by the names `send` gave them. One that is already gone counts
/// as done.
pub async fn remove(mgr: &Manager, cfg: &CloudConfig, cam_folder: &str, rels: &[String]) -> Result<()> {
    let remote = cfg.remote.trim();
    if let Some(s) = Service::of(&cfg.service) {
        for r in rels {
            crate::cloudlink::remove(mgr, cfg, s, &format!("{cam_folder}/{r}")).await?;
        }
        Ok(())
    } else if crate::ftp::is_ftp(remote) {
        let t = crate::ftp::parse(remote).context("the FTP address isn't valid")?;
        crate::ftp::remove(&t, &cfg.user, &cfg.password, cam_folder, rels).await
    } else if let Some(dir) = folder(cfg) {
        let (cam_folder, rels) = (cam_folder.to_string(), rels.to_vec());
        tokio::task::spawn_blocking(move || remove_local(&dir, &cam_folder, &rels)).await?
    } else {
        let list = crate::backup::work_file(mgr)?;
        std::fs::write(&list.0, rels.join("\n") + "\n").map_err(failed("writing", &list.0))?;
        rclone(cfg, &["delete", "--files-from-raw", &list.0.to_string_lossy(), &beside(remote, cam_folder)], 1800).await.map(|_| ())
    }
}

fn remove_local(dir: &Path, cam_folder: &str, rels: &[String]) -> Result<()> {
    // (A drive that isn't connected has none of the files either: that doesn't mean they are gone.)
    anyhow::ensure!(dir.is_dir(), "the folder {} can't be reached", dir.display());
    for r in rels {
        let p = dir.join(cam_folder).join(r);
        if let Err(e) = std::fs::remove_file(&p)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return Err(failed("deleting", &p)(e));
        }
    }
    // The folder of a day goes with its last file. (This only ever removes an empty one.)
    if cam_folder.contains('/') {
        let _ = std::fs::remove_dir(dir.join(cam_folder));
    }
    Ok(())
}

/// Where backups go, in words.
pub fn destination_name(cfg: &CloudConfig) -> String {
    match Service::of(&cfg.service) {
        Some(Service::Google) => format!("Google Drive \u{203a} {}", crate::cloudlink::TOP),
        Some(Service::OneDrive) => "OneDrive \u{203a} Apps \u{203a} GAZE".into(),
        None => cfg.remote.trim().to_string(),
    }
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
            let svc = Service::of(&s.how).context("unknown service")?;
            anyhow::ensure!(Service::of(&cfg.service) == Some(svc), "{} is no longer connected", svc.name());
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
    fn local_or_rclone() {
        assert!(is_local(r"C:\Users\me\Google Drive\GAZE"));
        assert!(is_local("D:/Backups"));
        assert!(is_local(r"\\NAS\cameras"));
        assert!(is_local("/home/me/Dropbox"));
        assert!(!is_local("gdrive:NVR"));
        assert!(!is_local("b2:bucket/cams"));
    }

    #[test]
    fn a_place_is_told_from_the_others() {
        let of = |remote: &str| place(&CloudConfig { remote: remote.into(), ..Default::default() });
        assert_eq!(of(" "), None);
        assert_eq!(of("ftp://NAS.local/Cameras"), of("ftp://nas.local:21/Cameras/"));
        assert_ne!(of("ftp://nas.local/Cameras"), of("ftp://nas.local/Other"));
        assert_eq!(of(r"D:\Backup"), of("d:/backup/"), "Windows' folders");
        assert_ne!(of("gdrive:NVR"), of("gdrive:nvr"));
        let account = |a: &str, token: &str| place(&CloudConfig { service: "google".into(), account: a.into(), token: token.into(), ..Default::default() });
        assert_eq!(account("a@b.c", ""), None, "not connected");
        assert_eq!(account("a@b.c", "t"), account("A@b.c", "another"));
        assert_ne!(account("a@b.c", "t"), account("d@b.c", "t"));
        assert!(!account("a@b.c", "t").unwrap().contains('@'), "the address isn't in it");
    }

    #[test]
    fn choices_that_would_back_nothing_up_are_refused() {
        let root = std::env::temp_dir().join(format!("nvr-choice-{}", std::process::id()));
        let mut cfg = Config::default();
        cfg.storage.dir = root.join("rec");
        cfg.storage.archive.dir = root.join("deep");
        cfg.cameras.push(crate::config::CameraConfig { id: "front".into(), storage_dir: root.join("own").display().to_string(), ..Default::default() });
        let try_it = |change: &dyn Fn(&mut CloudConfig)| {
            let mut c = CloudConfig { enabled: true, remote: root.join("copies").display().to_string(), ..Default::default() };
            change(&mut c);
            let sent = c.clone();
            c.tidy();
            check_choice(&Config { cloud: c, ..cfg.clone() }, &sent).map_err(|e| e.to_string())
        };
        assert_eq!(try_it(&|_| {}), Ok(()));
        assert_eq!(try_it(&|c| c.kinds = vec!["person".into()]), Ok(()));
        assert!(try_it(&|c| c.what.clear()).unwrap_err().contains("at least one thing"));
        assert!(try_it(&|c| c.kinds = vec!["none".into()]).unwrap_err().contains("at least one kind"));
        assert_eq!(try_it(&|c| (c.what, c.kinds) = (vec!["motion".into()], vec!["none".into()])), Ok(()));
        assert!(try_it(&|c| c.quality.clear()).unwrap_err().contains("HD, SD"));
        assert_eq!(try_it(&|c| c.cameras = vec!["front".into(), "gone".into()]), Ok(()));
        assert!(try_it(&|c| c.cameras = vec!["none".into()]).unwrap_err().contains("one camera"));
        // Copies among the recordings would be taken for some, and tidied away.
        let into = |dir: PathBuf| try_it(&move |c: &mut CloudConfig| c.remote = dir.display().to_string());
        for (dir, what) in [("rec", "recordings folder"), ("rec/copies", "recordings folder"), ("deep/x", "deep storage"), ("own", "camera's")] {
            assert!(into(root.join(dir)).unwrap_err().contains(what), "{dir}");
        }
        // The same with the recordings there already, and the folder for the copies not yet.
        std::fs::create_dir_all(root.join("rec")).unwrap();
        assert!(into(root.join("rec")).unwrap_err().contains("recordings folder"));
        assert!(into(root.join("rec").join("new").join("copies")).unwrap_err().contains("recordings folder"));
        assert_eq!(into(root.join("rec-copies")), Ok(()));
        assert_eq!(into(root.clone()), Ok(()), "beside them is fine: the copies go in a folder for each camera");
        assert_eq!(try_it(&|c| (c.service, c.remote) = ("google".into(), cfg.storage.dir.display().to_string())), Ok(()), "an account, with a folder used before");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn how_far_it_has_got() {
        let s = Sending::default();
        s.total.store(300, Ordering::Relaxed);
        s.file(100);
        s.at(100, 200); // (A copy of another size is sent.)
        assert_eq!(s.sent(), 50);
        s.file_done();
        s.file(200);
        assert_eq!(s.sent(), 100);
        s.at(200, 200);
        s.file_done();
        assert_eq!(s.sent(), 300);
    }

    #[test]
    fn a_camera_has_a_folder_with_its_name() {
        let mut cfg = Config::default();
        for (id, name) in [
            ("cam1", "Front Door"),
            ("cam2", "Yard / Gate: 2."),
            ("cam3", "yard gate 2"),
            ("porch", "Garage"),
            ("cam5", "Porch"),
            ("cam6", "con"),
            ("cam7", "Höfli"),
            ("cam8", "GAZE shared"),
            ("cam9", " "),
        ] {
            cfg.cameras.push(CameraConfig { id: id.into(), name: name.into(), ..Default::default() });
        }
        let names: Vec<String> = cfg.cameras.iter().map(|c| camera_folder(&cfg, c)).collect();
        assert_eq!(names, ["Front Door", "Yard Gate 2 (cam2)", "yard gate 2 (cam3)", "Garage", "Porch (cam5)", "cam6", "Höfli", "GAZE shared (cam8)", "cam9"]);
    }

    /// (The only test that sets a limit: it is one for all.)
    #[test]
    fn no_faster_than_the_limit() {
        let cfg = CloudConfig { limit_mbps: 8, ..Default::default() };
        assert_eq!(limit(&cfg), 1_000_000);
        assert!(turn(5_000_000).is_none(), "no limit");
        LIMIT.store(limit(&cfg), Ordering::Relaxed);
        let from = std::time::Instant::now();
        assert!(turn(500_000).is_none(), "the first goes at once");
        let ahead = |t: Option<std::time::Instant>| t.unwrap().duration_since(from).as_secs_f64();
        assert!((0.5..0.6).contains(&ahead(turn(250_000))));
        assert!((0.75..0.85).contains(&ahead(turn(1))), "one after the other, whoever sends them");
        LIMIT.store(0, Ordering::Relaxed);
    }

    #[test]
    fn only_the_copies_named_are_deleted() {
        let dir = std::env::temp_dir().join(format!("gaze-remove-{}", std::process::id()));
        let at = dir.join("front").join("events");
        std::fs::create_dir_all(&at).unwrap();
        for f in ["a.jpg", "b.jpg"] {
            std::fs::write(at.join(f), "x").unwrap();
        }
        let names = ["events/a.jpg".to_string(), "events/gone.jpg".to_string()];
        remove_local(&dir, "front", &names).unwrap();
        assert!(!at.join("a.jpg").exists() && at.join("b.jpg").exists());
        // The folder of a day goes when it is empty, not before.
        let day = dir.join("front").join("2026-12-27");
        std::fs::create_dir_all(&day).unwrap();
        for f in ["a.mp4", "b.mp4"] {
            std::fs::write(day.join(f), "x").unwrap();
        }
        remove_local(&dir, "front/2026-12-27", &["a.mp4".to_string()]).unwrap();
        assert!(day.join("b.mp4").exists());
        remove_local(&dir, "front/2026-12-27", &["b.mp4".to_string()]).unwrap();
        assert!(!day.exists() && at.exists());
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(remove_local(&dir, "front", &names).is_err(), "a drive that isn't there doesn't count as cleaned");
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
