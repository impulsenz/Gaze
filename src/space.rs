//! Insights → Storage (`GET /api/storage`, `POST /api/storage/delete`, for
//! administrators): what GAZE keeps, where, since when — and deleting it.
//!
//! [`overview`] counts each camera's footage on this computer by kind: its
//! HD recordings; its sub-stream recordings with the timeline's light copy;
//! its alerts (their pictures and clips, on the alert's day); what deep
//! storage holds; the previews made from the footage; what is kept beside
//! it (heat maps, AI boxes, the record of learned-state changes, push-to-talk
//! sound, the parcel log); and pictures and clips in its alerts folder that
//! no alert names any more (left by older versions). With them, the bytes of
//! footage per day it is from, GAZE's own data (downloads, long-term
//! time-lapses, summaries, Evidence Locker cases, AI and voice models,
//! learned states, the rest) and the disks all this is on. It reads the
//! kept folder lists (`storage::list`), and [`cached`] keeps the answer for
//! a few minutes.
//!
//! [`delete`] removes the kinds chosen of one, several or every camera — all
//! of it, or what ended before a time — or, with `dry_run`, only says what it
//! would remove. It never deletes what an Evidence Locker case holds
//! (`cases::locks_*`), a file being written (changed in the last 20 s), an
//! alert still going on, or anything that isn't footage or made from it
//! (settings, cameras, people, learned states and their examples). Downloads
//! are deleted one by one with their own route (`/api/downloads/{id}`).

use crate::config::{CameraConfig, Config};
use crate::manager::{CameraRuntime, Manager};
use crate::storage::{self, Recording};
use crate::sync::MutexExt;
use anyhow::{Result, bail};
use chrono::{DateTime, Local, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

/// Bytes, how many (recordings, alerts, files) and since when.
#[derive(Debug, Default, Clone, Serialize, PartialEq)]
pub struct Part {
    pub bytes: u64,
    pub count: u64,
    pub oldest: Option<DateTime<Local>>,
}

impl Part {
    fn add(&mut self, bytes: u64, at: Option<DateTime<Local>>) {
        self.bytes += bytes;
        self.count += 1;
        if let Some(t) = at
            && self.oldest.is_none_or(|o| t < o)
        {
            self.oldest = Some(t);
        }
    }
}

/// The kinds of footage counted per day: HD, sub-stream, alerts, deep storage.
const HD: usize = 0;
const SUB: usize = 1;
const ALERTS: usize = 2;
const DEEP: usize = 3;

/// One camera's footage on this computer.
#[derive(Debug, Clone, Serialize)]
pub struct CameraSpace {
    pub id: String,
    pub name: String,
    /// Its folder, and its folder in deep storage.
    pub dir: PathBuf,
    pub deep_dir: Option<PathBuf>,
    /// Full-quality recordings.
    pub main: Part,
    /// Sub-stream recordings and the timeline's light copy.
    pub sub: Part,
    /// Alerts (count: how many): their pictures and clips, and the list.
    pub alerts: Part,
    /// Recordings moved to deep storage.
    pub deep: Part,
    /// Previews made from the footage (scrubbing, time-lapse): made again when needed.
    pub previews: Part,
    /// Kept beside the footage, and as long: heat maps, AI boxes, the record of
    /// learned-state changes, push-to-talk sound, the parcel log.
    pub beside: Part,
    /// Pictures and clips in the alerts folder that no alert names.
    pub leftover: Part,
    /// Its other files (the parcel spot and the pictures of it empty that it
    /// was shown, files being written): not deleted here.
    pub rest: Part,
    /// Bytes of footage by the day it is from: "2026-12-14" → [HD, sub-stream, alerts, deep storage].
    pub days: BTreeMap<String, [u64; 4]>,
    /// How many days its footage is kept (None: until the room is needed), and its alerts.
    pub keep_days: Option<u64>,
    pub alert_days: u64,
    /// Deep storage is set up for it but can't be reached now.
    pub deep_unreachable: bool,
    /// (Of `beside`: what is in GAZE's data folder, for the disks.)
    #[serde(skip)]
    beside_data: u64,
}

/// A part of GAZE's own data folder.
#[derive(Debug, Clone, Serialize)]
pub struct DataPart {
    /// "downloads", "longlapse", "summaries", "cases", "models", "programs" (the AI runtime and ffmpeg, downloaded
    /// when needed), "cache" (indexes and working files, made again when needed), "states" or "other".
    pub key: &'static str,
    pub bytes: u64,
    pub count: u64,
    pub oldest: Option<DateTime<Local>>,
    /// Its parts (each long-term time-lapse): folder name, bytes, files.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<(String, u64, u64)>,
}

/// A disk GAZE keeps something on.
#[derive(Debug, Clone, Serialize)]
pub struct Disk {
    /// The first of GAZE's folders found on it.
    pub path: PathBuf,
    pub total: u64,
    pub free: u64,
    /// On another computer (a NAS share).
    pub network: bool,
    /// What GAZE keeps there: "recordings:<camera>", "deep:<camera>", "data".
    pub holds: Vec<String>,
    /// How much of it GAZE's files take.
    pub gaze: u64,
    /// (Which disk it is: `disk_id`.)
    #[serde(skip)]
    id: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Overview {
    pub updated: DateTime<Local>,
    pub cameras: Vec<CameraSpace>,
    pub data: Vec<DataPart>,
    pub disks: Vec<Disk>,
    pub data_dir: PathBuf,
}

/// A picture or clip no alert names is a left-over once it's this old (an
/// alert's picture can be written just before the alert is saved).
const LEFTOVER_AGE: Duration = Duration::from_secs(3600);

fn put(days: &mut BTreeMap<String, [u64; 4]>, t: DateTime<Local>, kind: usize, bytes: u64) {
    if bytes > 0 {
        days.entry(t.format("%Y-%m-%d").to_string()).or_default()[kind] += bytes;
    }
}

/// The files directly in a folder (name → size, last change) and the size of each folder in it.
type Files = HashMap<String, (u64, SystemTime)>;
fn read_folder(dir: &Path) -> (Files, Vec<(String, u64)>) {
    let (mut files, mut dirs) = (HashMap::new(), Vec::new());
    let Ok(rd) = std::fs::read_dir(dir) else { return (files, dirs) };
    for e in rd.flatten() {
        let Ok(md) = e.metadata() else { continue };
        let name = e.file_name().to_string_lossy().to_string();
        if md.is_dir() {
            dirs.push((name, crate::library::dir_size(&e.path())));
        } else {
            files.insert(name, (md.len(), md.modified().unwrap_or(SystemTime::UNIX_EPOCH)));
        }
    }
    (files, dirs)
}

/// Every picture or clip name any line of the alerts list mentions (also
/// earlier versions of an alert, and lines this version can't read), and the
/// pictures of the parcel decisions logged: never left-overs. None when
/// either list can't be read (nothing is a left-over then).
fn names_in_log(ev_dir: &Path) -> Option<HashSet<String>> {
    let mut names = names_in(&std::fs::read_to_string(ev_dir.join("events.jsonl")).ok()?);
    // A decision made without an alert keeps its two pictures here; the log names the one after the visit.
    let parcels = ev_dir.parent()?.join(crate::detect::PARCEL_LOG);
    if parcels.exists() {
        for n in names_in(&std::fs::read_to_string(parcels).ok()?) {
            if let Some(stem) = n.strip_suffix("-after.jpg") {
                names.insert(format!("{stem}-before.jpg"));
            }
            names.insert(n);
        }
    }
    Some(names)
}

fn names_in(text: &str) -> HashSet<String> {
    text.split(['"', '\n', '\r']).filter(|s| media(s)).map(str::to_string).collect()
}

fn media(name: &str) -> bool {
    name.ends_with(".jpg") || name.ends_with(".mp4")
}

/// The left-overs among the files of an alerts folder: pictures and clips
/// that no alert (`named`) and no line of the list names, unchanged for an
/// hour (name, size, last change). None when the list can't be read.
fn leftovers_in(files: &Files, named: &HashSet<String>, logged: Option<&HashSet<String>>, settled: SystemTime) -> Option<Vec<(String, u64, SystemTime)>> {
    let logged = logged?;
    let mut v: Vec<_> = files.iter().filter(|(n, (_, t))| media(n) && *t < settled && !named.contains(*n) && !logged.contains(*n)).map(|(n, (s, t))| (n.clone(), *s, *t)).collect();
    v.sort();
    Some(v)
}

/// A camera's folder in deep storage: where its plan says, or — deep storage
/// switched off for it since — where its footage would have gone.
fn deep_dest(cfg: &Config, cam: &CameraConfig) -> Option<PathBuf> {
    match cfg.archive_for(cam) {
        Some(plan) => Some(plan.dest),
        None if !cfg.storage.archive.dir.as_os_str().is_empty() => cfg.camera_dir(cam).file_name().map(|n| cfg.storage.archive.dir.join(n)),
        None => None,
    }
}

fn deep_root_ok(cfg: &Config) -> bool {
    !cfg.storage.archive.dir.as_os_str().is_empty() && std::fs::read_dir(&cfg.storage.archive.dir).is_ok()
}

/// A learned state's record of changes: its log and the pictures of the changes (`h-<time>.jpg`).
fn history_bytes(state_dir: &Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(state_dir) else { return 0 };
    rd.flatten()
        .filter(|e| {
            let n = e.file_name().to_string_lossy().to_string();
            n == "history.jsonl" || (n.starts_with("h-") && n.ends_with(".jpg"))
        })
        .filter_map(|e| e.metadata().ok())
        .map(|m| m.len())
        .sum()
}

fn camera_space(cfg: &Config, rt: &CameraRuntime, data_dir: &Path, states: &[crate::states::State], deep_ok: bool) -> CameraSpace {
    let id = rt.cfg.id.clone();
    let mut s = CameraSpace {
        id: id.clone(),
        name: rt.cfg.name.clone(),
        dir: rt.dir.clone(),
        deep_dir: None,
        main: Part::default(),
        sub: Part::default(),
        alerts: Part::default(),
        deep: Part::default(),
        previews: Part::default(),
        beside: Part::default(),
        leftover: Part::default(),
        rest: Part::default(),
        days: BTreeMap::new(),
        keep_days: storage::footage_days(cfg, &rt.cfg),
        alert_days: storage::alert_days(cfg, &rt.cfg),
        deep_unreachable: false,
        beside_data: 0,
    };
    // Recordings: HD or sub-stream, and the timeline's copy.
    for r in storage::list(&rt.dir) {
        if crate::library::recording_stream(rt, &r.name) == "sub" {
            s.sub.add(r.size, Some(r.start));
            put(&mut s.days, r.start, SUB, r.size);
        } else {
            s.main.add(r.size, Some(r.start));
            put(&mut s.days, r.start, HD, r.size);
        }
    }
    let timeline = storage::timeline_dir(&rt.dir);
    for r in storage::list(&timeline) {
        s.sub.add(r.size, Some(r.start));
        put(&mut s.days, r.start, SUB, r.size);
    }
    // What else is in its folder: previews, push-to-talk sound, the parcel log, the parcel spot and the like.
    let ev_dir = rt.events.dir().to_path_buf();
    let (files, dirs) = read_folder(&rt.dir);
    let (talk, scrub) = (crate::talkmix::talk_dir(&rt.dir), crate::scrub::dir(&rt.dir));
    for (name, n) in dirs {
        let p = rt.dir.join(&name);
        if p == timeline || p == ev_dir {
            // (Counted below.)
        } else if name == ".thumbs" || p == scrub {
            s.previews.bytes += n;
        } else if p == talk {
            s.beside.bytes += n;
        } else {
            s.rest.bytes += n;
        }
    }
    for (name, (n, _)) in &files {
        if name == crate::detect::PARCEL_LOG {
            s.beside.bytes += n;
        } else if !name.ends_with(".mp4") {
            s.rest.bytes += n;
        }
    }
    s.previews.bytes += crate::library::dir_size(&timeline.join(".thumbs"));
    // Alerts: each alert's files, on its day. What's left in the folder is the list itself, files of alerts being
    // made, and left-overs.
    let (mut files, dirs) = read_folder(&ev_dir);
    for (name, n) in dirs {
        if name == ".thumbs" { s.previews.bytes += n } else { s.rest.bytes += n }
    }
    let mut named = HashSet::new();
    for e in rt.events.all() {
        let mut bytes = 0;
        for f in e.files() {
            if let Some((n, _)) = files.get(&f) {
                bytes += n;
            }
            named.insert(f);
        }
        s.alerts.add(bytes, Some(e.start));
        put(&mut s.days, e.start, ALERTS, bytes);
    }
    let logged = names_in_log(&ev_dir);
    let left = leftovers_in(&files, &named, logged.as_ref(), SystemTime::now() - LEFTOVER_AGE).unwrap_or_default();
    for (name, n, t) in left {
        files.remove(&name);
        s.leftover.add(n, Some(t.into()));
    }
    s.alerts.bytes += files.iter().filter(|(n, _)| !named.contains(*n)).map(|(_, (b, _))| b).sum::<u64>();
    // Deep storage (its folder list as last read: a network drive isn't asked again here).
    if let Some(dest) = deep_dest(cfg, &rt.cfg) {
        let planned = cfg.archive_for(&rt.cfg).is_some();
        if deep_ok && (planned || dest.is_dir()) {
            let mut recs = storage::list(&dest);
            storage::trim_ends(&mut recs);
            for r in recs {
                s.deep.add(r.size, Some(r.start));
                put(&mut s.days, r.start, DEEP, r.size);
            }
            s.deep_dir = Some(dest);
        } else if planned {
            s.deep_unreachable = true;
            s.deep_dir = Some(dest);
        }
    }
    // Kept beside the footage in GAZE's data folder: heat maps, AI boxes, the record of learned-state changes.
    let mut data =
        if storage::valid_folder(&id) { crate::library::dir_size(&data_dir.join("heat").join(&id)) + crate::library::dir_size(&data_dir.join("boxes").join(&id)) } else { 0 };
    for st in states.iter().filter(|st| st.camera == id) {
        data += history_bytes(&data_dir.join("states").join(&st.id));
    }
    s.beside.bytes += data;
    s.beside_data = data;
    s
}

/// GAZE's own data folder, by part (what is counted with the cameras left out).
fn data_parts(data_dir: &Path, cfg: &Config, skip: &[PathBuf], history: u64) -> Vec<DataPart> {
    let part = |key| DataPart { key, bytes: 0, count: 0, oldest: None, items: Vec::new() };
    let mut parts: Vec<DataPart> = ["downloads", "longlapse", "summaries", "cases", "models", "programs", "cache", "states", "other"].into_iter().map(part).collect();
    let abs = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let skip: Vec<PathBuf> = skip.iter().map(|p| abs(p)).collect();
    let Ok(rd) = std::fs::read_dir(data_dir) else { return parts };
    for e in rd.flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        let key = match name.as_str() {
            "downloads" => "downloads",
            "longlapse" => "longlapse",
            "synopsis" => "summaries",
            "cases" => "cases",
            "models" | "voices" => "models",
            "runtime" | "ffmpeg" => "programs",
            "index" | "hlsidx" | "heights" | "tmp" => "cache",
            "states" => "states",
            // Counted with each camera.
            "heat" | "boxes" => continue,
            _ => "other",
        };
        let Ok(md) = e.metadata() else { continue };
        let bytes = if md.is_dir() {
            // (A recordings folder inside the data folder is counted with its cameras.)
            let here = abs(&p);
            if skip.iter().any(|s| s.starts_with(&here)) {
                continue;
            }
            crate::library::dir_size(&p)
        } else {
            md.len()
        };
        if let Some(x) = parts.iter_mut().find(|x| x.key == key) {
            x.bytes += bytes;
        }
    }
    for x in &mut parts {
        match x.key {
            "states" => x.bytes = x.bytes.saturating_sub(history),
            "downloads" => {
                let l = crate::downloads::list();
                x.count = l.len() as u64;
                x.oldest = l.iter().map(|d| d.made).min();
            }
            "longlapse" => {
                x.count = cfg.longlapse.len() as u64;
                if let Ok(rd) = std::fs::read_dir(data_dir.join("longlapse")) {
                    x.items = rd
                        .flatten()
                        .filter(|e| e.path().is_dir())
                        .map(|e| {
                            let files = walk_count(&e.path());
                            (e.file_name().to_string_lossy().to_string(), crate::library::dir_size(&e.path()), files)
                        })
                        .collect();
                    x.items.sort();
                }
            }
            "cases" => x.count = std::fs::read_dir(data_dir.join("cases")).map(|rd| rd.flatten().filter(|e| e.path().is_dir()).count() as u64).unwrap_or(0),
            "summaries" => x.count = walk_count(&data_dir.join("synopsis")),
            _ => {}
        }
    }
    parts
}

/// How many files a folder holds (all the way down).
fn walk_count(dir: &Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(dir) else { return 0 };
    rd.flatten().map(|e| if e.path().is_dir() { walk_count(&e.path()) } else { 1 }).sum()
}

/// Which disk a folder is on (its nearest folder that exists, as `sysmon::disk_space` measures): the device on
/// Linux and macOS; on Windows the drive or network share its path starts with (a mapped drive letter and the
/// share's own path count as two). None when it can't be told.
fn disk_id(path: &Path) -> Option<String> {
    let p = path.ancestors().find(|a| !a.as_os_str().is_empty() && a.exists())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(p).ok().map(|m| m.dev().to_string())
    }
    #[cfg(windows)]
    {
        match std::path::absolute(p).ok()?.components().next()? {
            std::path::Component::Prefix(x) => Some(x.as_os_str().to_string_lossy().to_lowercase()),
            _ => None,
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = p;
        None
    }
}

/// The disks these folders are on (a folder: where, what, bytes): one disk per device (`disk_id`), or where that
/// can't be told, the same size with about the same room.
fn disks(entries: Vec<(PathBuf, String, u64)>) -> Vec<Disk> {
    let mut out: Vec<Disk> = Vec::new();
    for (path, what, bytes) in entries {
        let Some((free, total)) = crate::sysmon::disk_space(&path) else { continue };
        let id = disk_id(&path);
        let same = |d: &Disk| match (&d.id, &id) {
            (Some(a), Some(b)) => a == b,
            _ => d.total == total && d.free.abs_diff(free) <= total / 100,
        };
        match out.iter_mut().find(|d| same(d)) {
            Some(d) => {
                d.holds.push(what);
                d.gaze += bytes;
            }
            None => out.push(Disk { network: storage::is_network_path(&path), path, total, free, holds: vec![what], gaze: bytes, id }),
        }
    }
    out
}

/// What GAZE keeps, where and since when (see the module notes).
pub fn overview(m: &Manager) -> Overview {
    let cfg = m.config();
    let deep_ok = deep_root_ok(&cfg);
    let states = m.states.all();
    let cameras: Vec<CameraSpace> = m.cameras().iter().filter(|c| c.cfg.remote.is_none()).map(|rt| camera_space(&cfg, rt, &m.data_dir, &states, deep_ok)).collect();
    let history: u64 = states.iter().map(|st| history_bytes(&m.data_dir.join("states").join(&st.id))).sum();
    let skip: Vec<PathBuf> =
        cameras.iter().map(|c| c.dir.clone()).chain([cfg.storage.dir.clone(), cfg.storage.archive.dir.clone()]).filter(|p| !p.as_os_str().is_empty()).collect();
    let data = data_parts(&m.data_dir, &cfg, &skip, history);
    let mut entries = Vec::new();
    for c in &cameras {
        let here = c.main.bytes + c.sub.bytes + c.alerts.bytes + c.previews.bytes + c.leftover.bytes + c.rest.bytes + c.beside.bytes.saturating_sub(c.beside_data);
        entries.push((c.dir.clone(), format!("recordings:{}", c.id), here));
        if let Some(d) = &c.deep_dir
            && !c.deep_unreachable
        {
            entries.push((d.clone(), format!("deep:{}", c.id), c.deep.bytes));
        }
    }
    entries.push((m.data_dir.clone(), "data".to_string(), data.iter().map(|d| d.bytes).sum::<u64>() + cameras.iter().map(|c| c.beside_data).sum::<u64>()));
    Overview { updated: Local::now(), disks: disks(entries), cameras, data, data_dir: m.data_dir.clone() }
}

static CACHE: std::sync::Mutex<Option<(Instant, Arc<Overview>)>> = std::sync::Mutex::new(None);

/// `overview`, counted again when older than 3 minutes or when asked (`fresh`).
pub fn cached(m: &Manager, fresh: bool) -> Arc<Overview> {
    if !fresh && let Some((_, o)) = CACHE.locked().as_ref().filter(|(t, _)| t.elapsed() < Duration::from_secs(180)) {
        return o.clone();
    }
    let o = Arc::new(overview(m));
    *CACHE.locked() = Some((Instant::now(), o.clone()));
    o
}

/// What to delete.
#[derive(Debug, Deserialize)]
pub struct Ask {
    /// Cameras (empty: every camera on this computer).
    #[serde(default)]
    pub cameras: Vec<String>,
    /// Of `KINDS`.
    #[serde(default)]
    pub kinds: Vec<String>,
    /// Only what ended before this (None: all of it).
    #[serde(default)]
    pub before: Option<DateTime<Local>>,
    /// Only say what would go.
    #[serde(default)]
    pub dry_run: bool,
}

/// HD recordings, sub-stream recordings (with the timeline's copy), alerts,
/// deep storage, what is kept beside the footage, left-over alert files.
pub const KINDS: [&str; 6] = ["main", "sub", "alerts", "deep", "beside", "leftover"];

/// What went (or would go), and what stayed.
#[derive(Debug, Default, Serialize, PartialEq)]
pub struct Outcome {
    pub files: u64,
    pub bytes: u64,
    pub alerts: u64,
    /// Kept: an Evidence Locker case holds them (recordings, alerts, learned-state changes).
    pub locked: u64,
    /// Kept: being written now (a recording, an alert still going on).
    pub open: u64,
    /// Cameras whose deep storage couldn't be reached: its footage stays.
    pub unreachable: Vec<String>,
}

/// A folder's recordings (newest first), each with where it ends: at the
/// latest where the next one starts (a file's last change can come later).
fn with_ends(recs: &[Recording]) -> Vec<(&Recording, DateTime<Local>)> {
    recs.iter().enumerate().map(|(i, r)| (r, if i == 0 { r.end } else { r.end.min(recs[i - 1].start).max(r.start) })).collect()
}

/// Changed in the last 20 s: being written (Windows can't delete an open file, and a recording must not lose its end).
fn busy(p: &Path) -> bool {
    std::fs::metadata(p).and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().unwrap_or_default() < Duration::from_secs(20))
}

/// One recording, unless a case holds it or it's being written.
fn take_recording(dir: &Path, r: &Recording, end: DateTime<Local>, cam: &str, dry: bool, out: &mut Outcome) -> bool {
    if crate::cases::locks_time(cam, r.start, end).is_some() {
        out.locked += 1;
        return false;
    }
    if busy(&dir.join(&r.name)) {
        out.open += 1;
        return false;
    }
    if dry || storage::delete_recording(dir, &r.name).is_ok() {
        out.files += 1;
        out.bytes += r.size;
        return true;
    }
    false
}

/// Day files ("YYYY-MM-DD" + `ext`, or folders) in `dir` from before `day` (all with None).
fn day_items(dir: &Path, ext: &str, day: Option<NaiveDate>) -> Vec<(PathBuf, u64)> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    rd.flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let d = NaiveDate::parse_from_str(name.strip_suffix(ext)?, "%Y-%m-%d").ok()?;
            day.is_none_or(|c| d < c).then(|| {
                let p = e.path();
                let n = if p.is_dir() { crate::library::dir_size(&p) } else { e.metadata().map(|m| m.len()).unwrap_or(0) };
                (p, n)
            })
        })
        .collect()
}

/// The parcel log's lines from before `cutoff` (older than its days in any case) that no case holds, with the spot
/// pictures only they keep (`detect::parcel_pictures`): counted, and taken off unless `dry`.
fn take_parcels(rt: &CameraRuntime, cutoff: DateTime<Local>, held: impl Fn(&crate::detect::ParcelEntry) -> bool, dry: bool, out: &mut Outcome) {
    let upto = cutoff.max(Local::now() - chrono::Duration::days(crate::detect::PARCEL_HISTORY_DAYS));
    let old: Vec<_> = crate::detect::parcel_history(&rt.dir).into_iter().filter(|p| p.at < upto && !held(p)).collect();
    if old.is_empty() {
        return;
    }
    for f in old.iter().filter_map(crate::detect::parcel_pictures).flatten() {
        if let Ok(md) = std::fs::metadata(rt.events.dir().join(f)) {
            out.files += 1;
            out.bytes += md.len();
        }
    }
    out.bytes += old.iter().filter_map(|p| serde_json::to_string(p).ok()).map(|l| l.len() as u64 + 1).sum::<u64>();
    if !dry {
        crate::detect::tidy_parcel_history(&rt.dir, Some(cutoff), held);
    }
}

static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Delete what `ask` chooses (see the module notes), or only count it.
pub fn delete(m: &Manager, ask: &Ask) -> Result<Outcome> {
    let kinds: HashSet<&str> = ask.kinds.iter().map(String::as_str).filter(|k| KINDS.contains(k)).collect();
    if kinds.is_empty() {
        bail!("choose what to delete");
    }
    let cams: Vec<Arc<CameraRuntime>> = m.cameras().into_iter().filter(|c| c.cfg.remote.is_none() && (ask.cameras.is_empty() || ask.cameras.contains(&c.cfg.id))).collect();
    if cams.is_empty() {
        bail!("no such camera");
    }
    let _one = (!ask.dry_run).then(|| ONE.locked());
    let (cfg, now, dry, before) = (m.config(), Local::now(), ask.dry_run, ask.before);
    let ended = |end: DateTime<Local>| before.is_none_or(|b| end <= b);
    // (A time after which nothing is kept: everything.)
    let cutoff = before.unwrap_or(now + chrono::Duration::days(1));
    let deep_ok = kinds.contains("deep") && deep_root_ok(&cfg);
    let mut out = Outcome::default();
    let mut deep_gone = false;
    for rt in &cams {
        let id = rt.cfg.id.as_str();
        // A parcel decision about an alert, or at a time, that an Evidence Locker case holds.
        let held = |p: &crate::detect::ParcelEntry| crate::cases::locks_event(id, &p.event).is_some() || crate::cases::locks_time(id, p.at, p.at).is_some();
        // (The parcel log is gone through once: with the alerts, or else with what is kept beside the footage.)
        let mut parcels_done = false;
        // Recordings: the camera's folder (HD and sub-stream) and the timeline's copy (sub-stream).
        for (dir, timeline) in [(rt.dir.clone(), false), (storage::timeline_dir(&rt.dir), true)] {
            if !kinds.contains("sub") && (timeline || !kinds.contains("main")) {
                continue;
            }
            let recs = storage::list(&dir);
            for (r, end) in with_ends(&recs) {
                let kind = if timeline || crate::library::recording_stream(rt, &r.name) == "sub" { "sub" } else { "main" };
                if kinds.contains(kind) && ended(end) {
                    take_recording(&dir, r, end, id, dry, &mut out);
                }
            }
        }
        // Alerts (their pictures and clips go with them), and the parcel log about them.
        if kinds.contains("alerts") {
            let ev_dir = rt.events.dir().to_path_buf();
            let mut chosen = HashSet::new();
            for e in rt.events.all() {
                if !ended(e.end) {
                    continue;
                }
                if crate::cases::locks_event(id, &e.id).is_some() || crate::cases::locks_time(id, e.start, e.end).is_some() {
                    out.locked += 1;
                    continue;
                }
                // Still going on: the detector would save it again.
                if now - e.end < chrono::Duration::seconds(90) {
                    out.open += 1;
                    continue;
                }
                out.alerts += 1;
                for f in e.files() {
                    if let Ok(md) = std::fs::metadata(ev_dir.join(&f)) {
                        out.files += 1;
                        out.bytes += md.len();
                    }
                }
                chosen.insert(e.id.clone());
            }
            if !chosen.is_empty() {
                if !dry {
                    rt.events.remove_where(|e| chosen.contains(&e.id));
                }
                take_parcels(rt, cutoff, held, dry, &mut out);
                parcels_done = true;
            }
        }
        // Deep storage.
        if kinds.contains("deep")
            && let Some(dest) = deep_dest(&cfg, &rt.cfg)
        {
            if !deep_ok {
                if cfg.archive_for(&rt.cfg).is_some() {
                    out.unreachable.push(rt.cfg.name.clone());
                }
            } else if dest.is_dir() {
                let mut recs = if dry { storage::list(&dest) } else { storage::list_fresh(&dest) };
                storage::trim_ends(&mut recs);
                // (The newest file there ends where the footage on this computer begins, at the latest: one copied by
                // an older version carries the time of the copy.)
                if let (Some(newest), Some(from)) = (recs.first_mut(), storage::list(&rt.dir).last().map(|r| r.start)) {
                    newest.end = newest.end.min(from).max(newest.start);
                }
                for r in recs.iter().filter(|r| ended(r.end)) {
                    // Still on this computer too: being moved there now (it's taken off here once its copy is
                    // checked), or not taken off yet. Its copy there stays until it is.
                    if rt.dir.join(&r.name).exists() {
                        out.open += 1;
                    } else if take_recording(&dest, r, r.end, id, dry, &mut out) && !dry {
                        deep_gone = true;
                    }
                }
            }
        }
        // Kept beside the footage: heat maps (a file a day), AI boxes (a folder a UTC day), the record of
        // learned-state changes, push-to-talk sound, the parcel log.
        if kinds.contains("beside") {
            let mut items = Vec::new();
            if storage::valid_folder(id) {
                items.extend(day_items(&m.data_dir.join("heat").join(id), ".json", before.map(|b| b.date_naive())));
                items.extend(day_items(&m.data_dir.join("boxes").join(id), "", before.map(|b| b.with_timezone(&Utc).date_naive())));
            }
            if let Ok(rd) = std::fs::read_dir(crate::talkmix::talk_dir(&rt.dir)) {
                for e in rd.flatten() {
                    let Ok(md) = e.metadata() else { continue };
                    if md.is_file() && md.modified().is_ok_and(|t| ended(t.into()) && t.elapsed().unwrap_or_default() > Duration::from_secs(20)) {
                        items.push((e.path(), md.len()));
                    }
                }
            }
            for (p, n) in items {
                let gone = dry || if p.is_dir() { std::fs::remove_dir_all(&p).is_ok() } else { std::fs::remove_file(&p).is_ok() };
                if gone {
                    out.files += 1;
                    out.bytes += n;
                }
            }
            // (Both logs drop what is older than their days anyway.)
            let size = |p: &Path| std::fs::metadata(p).map(|md| md.len()).unwrap_or(0);
            let states: Vec<_> = m.states.all().into_iter().filter(|st| st.camera == id).collect();
            let upto = cutoff.max(now - chrono::Duration::days(crate::states::HISTORY_DAYS));
            for st in &states {
                let dir = m.data_dir.join("states").join(&st.id);
                for c in m.states.history(&st.id).iter().filter(|c| c.at < upto) {
                    if crate::cases::locks_time(id, c.at, c.at).is_some() {
                        out.locked += 1;
                    } else if !c.pic.is_empty() {
                        out.files += 1;
                        if dry {
                            out.bytes += size(&dir.join(&c.pic));
                        }
                    }
                }
            }
            if !dry {
                let was: u64 = states.iter().map(|st| history_bytes(&m.data_dir.join("states").join(&st.id))).sum();
                m.states.tidy_history(|cam| (cam == id).then_some(cutoff));
                let left: u64 = states.iter().map(|st| history_bytes(&m.data_dir.join("states").join(&st.id))).sum();
                out.bytes += was.saturating_sub(left);
            }
            if !parcels_done {
                take_parcels(rt, cutoff, held, dry, &mut out);
            }
        }
        // Pictures and clips no alert names.
        if kinds.contains("leftover") {
            let ev_dir = rt.events.dir().to_path_buf();
            let named: HashSet<String> = rt.events.all().iter().flat_map(|e| e.files()).collect();
            let (files, _) = read_folder(&ev_dir);
            for (name, n, t) in leftovers_in(&files, &named, names_in_log(&ev_dir).as_ref(), SystemTime::now() - LEFTOVER_AGE).unwrap_or_default() {
                if ended(t.into()) && (dry || std::fs::remove_file(ev_dir.join(&name)).is_ok()) {
                    out.files += 1;
                    out.bytes += n;
                }
            }
        }
    }
    if !dry {
        storage::flush_pending_thumbs();
        if deep_gone {
            storage::forget_index();
        }
        *CACHE.locked() = None;
        let names: Vec<&str> = cams.iter().map(|c| c.cfg.name.as_str()).collect();
        let mut kinds: Vec<&str> = kinds.into_iter().collect();
        kinds.sort();
        let size = if out.bytes < 1_000_000 { format!("{:.1} KB", out.bytes as f64 / 1e3) } else { format!("{:.1} MB", out.bytes as f64 / 1e6) };
        tracing::warn!(
            "deleted from Insights → Storage: {} file(s), {size}, {} alert(s) of {} ({}{}); kept {} held by Evidence Locker cases, {} being written",
            out.files,
            out.alerts,
            names.join(", "),
            kinds.join(", "),
            before.map(|b| format!(", what ended before {}", b.format("%Y-%m-%d %H:%M"))).unwrap_or_default(),
            out.locked,
            out.open
        );
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_on_one_disk_are_one_disk() {
        let d = std::env::temp_dir().join(format!("gaze-space-disks-{}", std::process::id()));
        std::fs::create_dir_all(d.join("a")).unwrap();
        let v = disks(vec![(d.join("a"), "recordings:a".into(), 10), (d.join("b/not-made-yet"), "deep:b".into(), 20)]);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].holds, ["recordings:a", "deep:b"]);
        assert_eq!(v[0].gaze, 30);
        assert!(v[0].id.is_some());
        let _ = std::fs::remove_dir_all(&d);
    }
    use chrono::TimeZone;

    #[test]
    fn every_picture_or_clip_the_list_mentions_is_found_also_in_lines_that_cant_be_read() {
        let text = "{\"id\":\"a\",\"thumb\":\"a-hd.jpg\",\"clip\":\"a.mp4\"}\n{\"id\":\"b\",\"labels\":[\"person\"],\"thumb\":\"b.jpg\",\"faces\":[{\"file\":\"b-face0.jpg\"}]}\nnot json \"c.jpg\n{\"id\":\"d\",\"thumb\":\"d.jpg\",\"cl";
        let got = names_in(text);
        for n in ["a-hd.jpg", "a.mp4", "b.jpg", "b-face0.jpg", "c.jpg", "d.jpg"] {
            assert!(got.contains(n), "{n}");
        }
        assert!(!got.contains("id") && !got.contains("thumb"));
    }

    #[test]
    fn left_overs_are_old_pictures_and_clips_nothing_names() {
        let old = SystemTime::now() - Duration::from_secs(7200);
        let new = SystemTime::now();
        let files: Files = [("a.jpg", old), ("b.jpg", old), ("c.mp4", old), ("d.jpg", new), ("events.jsonl", old), ("parked.json", old), ("e.jpg", old)]
            .into_iter()
            .map(|(n, t)| (n.to_string(), (10, t)))
            .collect();
        let named: HashSet<String> = ["a.jpg".to_string()].into();
        let logged: HashSet<String> = ["e.jpg".to_string()].into();
        let settled = SystemTime::now() - LEFTOVER_AGE;
        let got: Vec<String> = leftovers_in(&files, &named, Some(&logged), settled).unwrap().into_iter().map(|x| x.0).collect();
        // a: an alert's; d: too new (an alert being saved); e: an earlier version of an alert names it; not media.
        assert_eq!(got, vec!["b.jpg", "c.mp4"]);
        // The list couldn't be read: nothing is a left-over.
        assert!(leftovers_in(&files, &named, None, settled).is_none());
    }

    #[test]
    fn a_recording_ends_where_the_next_begins() {
        let t = |h, m| Local.with_ymd_and_hms(2026, 12, 14, h, m, 0).unwrap();
        let rec = |name: &str, s, e| Recording { name: name.into(), size: 1, start: s, end: e };
        // Newest first; the middle one was last changed long after the newest began.
        let recs = vec![rec("c", t(12, 0), t(12, 30)), rec("b", t(11, 0), t(13, 0)), rec("a", t(10, 0), t(11, 0))];
        let ends: Vec<_> = with_ends(&recs).into_iter().map(|(r, e)| (r.name.clone(), e)).collect();
        assert_eq!(ends, vec![("c".into(), t(12, 30)), ("b".into(), t(12, 0)), ("a".into(), t(11, 0))]);
    }

    #[test]
    fn day_files_before_a_day_are_chosen() {
        let dir = std::env::temp_dir().join(format!("gaze-space-days-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("2026-12-13")).unwrap();
        std::fs::write(dir.join("2026-12-13").join("10.jsonl"), b"12345").unwrap();
        for n in ["2026-12-12.json", "2026-12-14.json", "notes.json"] {
            std::fs::write(dir.join(n), b"abc").unwrap();
        }
        let day = NaiveDate::from_ymd_opt(2026, 12, 14);
        let mut files: Vec<(String, u64)> = day_items(&dir, ".json", day).into_iter().map(|(p, n)| (p.file_name().unwrap().to_string_lossy().to_string(), n)).collect();
        files.sort();
        assert_eq!(files, vec![("2026-12-12.json".to_string(), 3)]);
        let folders: Vec<(String, u64)> = day_items(&dir, "", day).into_iter().map(|(p, n)| (p.file_name().unwrap().to_string_lossy().to_string(), n)).collect();
        assert_eq!(folders, vec![("2026-12-13".to_string(), 5)]);
        assert_eq!(day_items(&dir, ".json", None).len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parts_add_up_and_keep_the_oldest() {
        let t = |d| Local.with_ymd_and_hms(2026, 12, d, 9, 0, 0).unwrap();
        let mut p = Part::default();
        p.add(5, Some(t(12)));
        p.add(7, Some(t(10)));
        p.add(1, None);
        assert_eq!(p, Part { bytes: 13, count: 3, oldest: Some(t(10)) });
        let mut days = BTreeMap::new();
        put(&mut days, t(12), HD, 5);
        put(&mut days, t(12), DEEP, 2);
        put(&mut days, t(13), ALERTS, 0);
        assert_eq!(days.len(), 1);
        assert_eq!(days["2026-12-12"], [5, 0, 0, 2]);
    }
}
