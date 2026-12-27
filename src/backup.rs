//! The backup: copies of alerts and recordings to the place chosen in Settings → Backup. `cloud.rs` knows the places
//! and puts a file there; this decides what goes there, in which order, and what happens when that fails.
//!
//! * **What** (`CloudConfig`, the ticks on the page): alerts the AI recognised something in (only some kinds, if
//!   wanted), alerts with only motion, what is recorded around the clock; in HD, SD or both (what a camera only has in
//!   the other one is copied in that); of all cameras or some; from when the backup was turned on (`begin`), or also
//!   what was there before.
//! * **In which order** (`run`): what isn't there yet, newest first; alerts and recordings side by side, so an alert
//!   never waits for a big recording. The list is made anew every half a minute, so a new alert doesn't wait behind a
//!   backlog either. An alert is copied when it is over.
//! * **An alert's video** (`footage`): its clip, or cut from the recordings of a camera that records around the clock. Only
//!   an alert without any video is there as its picture.
//! * **Where**: `<camera>/<the day it happened>/` (`day_folder`); before 1.0.61 `<camera>/events/`, and those stay there.
//! * **What is there** (`there`, `mark`): a list in each camera's folder, for each place on its own.
//! * **When it fails**: the next one is tried at once. When that fails too, it is the place (a NAS that is off, no
//!   Internet, no room left): it is tried again after 1, 2, 4 … 30 minutes, for as long as it takes. A file that keeps
//!   failing while others get there is left until GAZE starts again. Nothing counts as copied until it really is.
//! * **How long it stays** (`clean`): for ever, or `keep_days`. Then what is older isn't copied, and what is on the list
//!   and older is deleted there: only ever what GAZE put there itself, never an alert that was backed up by hand (☁) or
//!   footage held in an Evidence Locker case.
//!
//! * **How much room it takes** (`make_room`): as much as there is, or `max_gb`. With that, or with `make_room` ticked for
//!   a place that is full, the oldest copies are deleted before a new one is sent, by the same rules as `clean`. What is
//!   older than what went (`CUT`) isn't copied again.
//!
//! ☁ on an alert (`start`) copies that one now, whatever is ticked. Recording never depends on any of this.

use crate::clock::{DateTime, Duration as CDuration, Local, NaiveDateTime, TimeZone, Utc};
use crate::cloud::{self, Full, SENDING, Sending};
use crate::config::{BACKUP_KINDS, CameraConfig, CloudConfig, Config};
use crate::events::{Event, EventStore};
use crate::library::ExportQuality;
use crate::manager::{CameraRuntime, Manager};
use crate::storage::{self, Recording};
use crate::sync::MutexExt;
use anyhow::{Result, bail};
use serde::Serialize;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use tracing::{debug, info, warn};

/// So many tries for a file that fails while others get there.
const TRIES: u32 = 5;

// ---------- what is there ----------

/// What is in the backup of a camera, in its folder. For each place a heading ("# google 1a2b…"), under it in which folder
/// there the files after it are ("@ Front Door/2026-12-27", see `name_in`; none: in one with the camera's ID, as before 1.0.58) and a line for each
/// file ("events/ev-1.jpg"); "+hd ev-1": of this alert nothing more is to be copied in HD; "*ev-1": it was
/// copied by hand, and stays. Lines only go when the clean-up deleted the copy (`forget`). (Before 1.0.57: the files
/// alone, whatever the place.)
const LIST: &str = ".cloud-uploaded";

/// What is in the backup of a camera at one place: the lines of its list, each with its folder there.
#[derive(Debug, Clone, PartialEq)]
pub struct There {
    lines: HashMap<String, usize>,
    /// (The first is the one with the camera's ID, as "".)
    folders: Vec<String>,
}

impl Default for There {
    fn default() -> There {
        There { lines: HashMap::new(), folders: vec![String::new()] }
    }
}

impl There {
    fn contains(&self, line: &str) -> bool {
        self.lines.contains_key(line)
    }
    fn folder(&mut self, name: &str) -> usize {
        self.folders.iter().position(|f| f == name).unwrap_or_else(|| {
            self.folders.push(name.to_string());
            self.folders.len() - 1
        })
    }
    fn folder_of<'a>(&'a self, line: &str, cam_id: &'a str) -> &'a str {
        Some(self.folders[self.lines.get(line).copied().unwrap_or(0)].as_str()).filter(|f| !f.is_empty()).unwrap_or(cam_id)
    }
}

struct List {
    place: String,
    /// The file as it was when it was read or added to: moving a camera's folder may change it too.
    file: (Option<SystemTime>, u64),
    have: Arc<There>,
    /// Its last heading is this place's, with this folder (of `There::folders`): lines can be added as they are.
    open: Option<usize>,
}

static LISTS: Mutex<Option<HashMap<PathBuf, List>>> = Mutex::new(None);

fn stamp(file: &Path) -> (Option<SystemTime>, u64) {
    std::fs::metadata(file).map(|m| (m.modified().ok(), m.len())).unwrap_or_default()
}

/// "Nothing more to copy of this alert in this quality."
fn whole(quality: &str, event_id: &str) -> String {
    format!("+{quality} {event_id}")
}

/// The lines of one place, and whether the last heading is its (`List::open`). Lines above any heading are `old`.
fn lines_of<'a>(text: &'a str, place: &str) -> (There, Option<usize>, Vec<&'a str>) {
    let (mut have, mut old, mut under, mut folder) = (There::default(), Vec::new(), None, 0);
    for l in text.lines().filter(|l| !l.is_empty()) {
        match (l.strip_prefix("# "), under) {
            (Some(p), _) => (under, folder) = (Some(p), 0),
            (None, None) => old.push(l),
            (None, Some(p)) if p == place => match l.strip_prefix("@ ") {
                Some(f) => folder = have.folder(f),
                None => drop(have.lines.insert(l.to_string(), folder)),
            },
            _ => {}
        }
    }
    (have, (under == Some(place)).then_some(folder), old)
}

/// Which alert a file in the events folder is of ("ev-20261224-140210-123-hd.jpg": "ev-20261224-140210-123").
fn alert_of(file: &str) -> &str {
    let stem = file.rsplit_once('.').map_or(file, |(s, _)| s);
    stem.match_indices('-').nth(3).map_or(stem, |(i, _)| &stem[..i])
}

/// The list of an older version, for the place in use now. Its alerts are done as they are, except those whose clip
/// (`has`) wasn't copied yet: the update mustn't send weeks of videos for alerts of which only the picture was wanted.
fn as_it_was(place: &str, old: &[&str], has: impl Fn(&str) -> bool) -> String {
    let mut out = format!("# {place}\n{}\n", old.join("\n"));
    let copied: HashSet<&str> = old.iter().copied().collect();
    let mut alerts = HashSet::new();
    for id in old.iter().filter_map(|l| l.strip_prefix("events/")).map(alert_of) {
        let clip = format!("events/{id}.mp4");
        if alerts.insert(id) && (copied.contains(clip.as_str()) || !has(&clip)) {
            out += &whole("hd", id);
            out.push('\n');
        }
    }
    out
}

fn with_list<R>(dir: &Path, place: &str, f: impl FnOnce(&mut List, &Path) -> R) -> R {
    let file = dir.join(LIST);
    let mut lists = LISTS.locked();
    let lists = lists.get_or_insert_with(HashMap::new);
    if !lists.get(dir).is_some_and(|l| l.place == place && l.file == stamp(&file)) {
        let mut text = std::fs::read_to_string(&file).unwrap_or_default();
        let (_, _, old) = lines_of(&text, place);
        if !old.is_empty() {
            let from = text.find("\n# ").map_or(text.len(), |i| i + 1);
            text = as_it_was(place, &old, |f| dir.join(f).exists()) + &text[from..];
            let _ = crate::sync::write_atomic(&file, text.as_bytes());
        }
        let (have, open, _) = lines_of(&text, place);
        lists.insert(dir.to_path_buf(), List { place: place.into(), file: stamp(&file), have: Arc::new(have), open });
    }
    f(lists.get_mut(dir).expect("just put there"), &file)
}

/// What is in the backup of the camera with this folder. (The page asks for it with every list of alerts.)
pub fn there(dir: &Path, place: &str) -> Arc<There> {
    with_list(dir, place, |l, _| l.have.clone())
}

/// The folder there for an alert's files: one for each day, in the camera's.
fn day_folder(cfg: &Config, cam: &CameraConfig, e: &Event) -> String {
    format!("{}/{}", cloud::camera_folder(cfg, cam), e.start.format("%Y-%m-%d"))
}

/// What a file on the list is called in its folder there: in one for a day ("Front Door/2026-12-27") without "events/".
fn name_in<'a>(folder: &str, line: &'a str) -> &'a str {
    line.strip_prefix("events/").filter(|_| folder.contains('/')).unwrap_or(line)
}

/// Remember what is there now: files in this folder there ("": these lines are about no file).
fn mark(dir: &Path, place: &str, folder: &str, lines: &[String]) {
    with_list(dir, place, |l, file| {
        let mut text = if l.open.is_some() { String::new() } else { format!("# {place}\n") };
        let have = Arc::make_mut(&mut l.have);
        let mut now = l.open.unwrap_or(0);
        for x in lines {
            if !have.contains(x) {
                if !folder.is_empty() && have.folders[now] != folder {
                    now = have.folder(folder);
                    text += &format!("@ {folder}\n");
                }
                have.lines.insert(x.clone(), now);
                text += x;
                text.push('\n');
            }
        }
        // (Not saved? Then it is known until the next start, and copied once more after that.)
        if !text.is_empty() && crate::sync::append(file, text.as_bytes()).is_ok() {
            l.open = Some(now);
            l.file = stamp(file);
        }
    });
}

/// These are no longer there.
fn forget(dir: &Path, place: &str, gone: &HashSet<String>) -> Result<()> {
    with_list(dir, place, |l, file| {
        let text = std::fs::read_to_string(file).map_err(crate::oswhy::failed("reading", file))?;
        let (mut out, mut here) = (String::with_capacity(text.len()), false);
        for x in text.lines() {
            if let Some(p) = x.strip_prefix("# ") {
                here = p == place;
            }
            if !(here && gone.contains(x)) {
                out += x;
                out.push('\n');
            }
        }
        crate::sync::write_atomic(file, out.as_bytes()).map_err(crate::oswhy::failed("writing", file))?;
        Arc::make_mut(&mut l.have).lines.retain(|x, _| !gone.contains(x));
        l.file = stamp(file);
        Ok(())
    })
}

/// An alert is in the backup (✓ on its ☁).
pub fn has_alert(there: &There, event_id: &str) -> bool {
    ["hd", "sd"].iter().any(|q| there.contains(&whole(q, event_id)))
}

// ---------- what goes there ----------

/// The backup was turned on, or goes to another place now: from this moment on. (Disconnecting the same account and
/// connecting it again isn't a new beginning: nothing is lost in between.) Called whenever the settings are saved.
pub fn begin(was: &CloudConfig, now: &mut CloudConfig) {
    let Some(place) = cloud::place(now).filter(|_| now.enabled) else { return };
    if !was.enabled || now.since.is_none() || now.since_place != place {
        now.since = Some(Utc::now());
        now.since_place = place;
    }
}

/// Settings were saved: if they say something new about the backup, what is under way is broken off and goes on with
/// them. (Not when only the sign-in's own key is new: the service renews it now and then.)
pub fn saved(was: &CloudConfig, now: &CloudConfig) {
    let plain = |c: &CloudConfig| CloudConfig { token: if c.token.is_empty() { "" } else { "yes" }.into(), ..c.clone() };
    if plain(was) != plain(now) {
        SAVED.fetch_add(1, Ordering::Relaxed);
        wake();
    }
}

/// What the AI recognised, as the page's ticks name it.
fn kind(label: &str) -> &str {
    let l = crate::ai::canon(label);
    if BACKUP_KINDS.contains(&l) { l } else { "other" }
}

/// Is this alert one of the ticked kind?
fn fits(c: &CloudConfig, e: &Event) -> bool {
    // (Something left or taken at a parcel spot is a package, whatever else was recognised.)
    let package = !e.items.is_empty();
    if e.labels.is_empty() && !package {
        return c.copies("motion");
    }
    let wanted = |k: &str| c.kinds.is_empty() || c.kinds.iter().any(|x| x == k);
    c.copies("ai") && (e.labels.iter().any(|l| wanted(kind(&l.label))) || package && wanted("package"))
}

/// Something to copy.
#[derive(Debug, Clone, PartialEq)]
struct Item {
    camera: String,
    what: What,
    /// When it happened: the newest goes first.
    at: DateTime<Local>,
}

#[derive(Debug, Clone, PartialEq)]
enum What {
    /// An alert that is over.
    Alert { id: String },
    /// A recording, by its name in the camera's folder.
    Recording { rel: String, size: u64 },
}

impl Item {
    fn key(&self) -> String {
        match &self.what {
            What::Alert { id } => format!("{}/{id}", self.camera),
            What::Recording { rel, .. } => format!("{}/{rel}", self.camera),
        }
    }

    /// For the log: "[Front Door] the alert of 14:02".
    fn in_words(&self, camera: &str) -> String {
        let when = crate::notify::clock(self.at);
        match &self.what {
            What::Alert { .. } => format!("[{camera}] the alert of {when}"),
            What::Recording { rel, .. } => format!("[{camera}] the recording of {when} ({rel})"),
        }
    }
}

/// The cameras that are backed up.
fn cameras(cfg: &Config) -> impl Iterator<Item = &CameraConfig> {
    let only = &cfg.cloud.cameras;
    cfg.cameras.iter().filter(move |c| only.is_empty() || only.contains(&c.id))
}

fn from_when(c: &CloudConfig) -> Option<DateTime<Local>> {
    c.since.filter(|_| !c.older).map(|t| t.with_timezone(&Local))
}

/// What is from before this isn't kept there, so it isn't copied either.
fn kept_from(c: &CloudConfig, place: &str, now: DateTime<Local>) -> Option<DateTime<Local>> {
    let days = (c.keep_days > 0).then(|| now - CDuration::days(c.keep_days as i64));
    days.max(cut(c, place).map(|t| t + CDuration::seconds(1)))
}

/// The alerts that aren't there yet. `going_on`: when the alert of a camera began that is still going on.
fn alerts_to_copy(cfg: &Config, place: &str, stores: &HashMap<String, Arc<EventStore>>, going_on: &HashMap<String, DateTime<Local>>, now: DateTime<Local>) -> Vec<Item> {
    let (c, from, kept) = (&cfg.cloud, from_when(&cfg.cloud), kept_from(&cfg.cloud, place, now));
    let mut out = Vec::new();
    for cam in cameras(cfg) {
        let Some(store) = stores.get(&cam.id) else { continue };
        let have = there(&cfg.camera_dir(cam), place);
        out.extend(store.pick(|e| {
            // (Most are done: that is asked first.)
            let todo = !c.quality.iter().all(|q| have.contains(&whole(q, &e.id)))
                && from.is_none_or(|f| e.end >= f)
                && kept.is_none_or(|k| began(e) >= k)
                && fits(c, e)
                && over(e, cam, going_on.get(&cam.id) == Some(&e.start), now);
            todo.then(|| Item { camera: cam.id.clone(), what: What::Alert { id: e.id.clone() }, at: e.start })
        }));
    }
    out
}

/// Is all of an alert there that will come: its last picture, its clip or the recording of its end?
fn over(e: &Event, cam: &CameraConfig, going_on: bool, now: DateTime<Local>) -> bool {
    let since = (now - e.end).num_seconds();
    let clip_comes = cam.record_mode.event_clips() && e.clip.is_none() && since < 180;
    !going_on && !clip_comes && since >= cam.detect.post_seconds as i64 + 10 && (!e.hd_checking || since > 600)
}

/// The recordings that aren't there yet.
fn recordings_to_copy(cfg: &Config, place: &str, now: DateTime<Local>) -> Vec<Item> {
    let (c, from, kept) = (&cfg.cloud, from_when(&cfg.cloud), kept_from(&cfg.cloud, place, now));
    let mut out = Vec::new();
    if !c.copies("recordings") {
        return out;
    }
    for cam in cameras(cfg) {
        let dir = cfg.camera_dir(cam);
        let have = there(&dir, place);
        let mut add = |of: Vec<Recording>, folder: &str| {
            for (i, r) in of.into_iter().enumerate() {
                // The newest may still be written to (one that nothing was added to for so long isn't).
                let quiet = (now - r.end).num_seconds();
                if quiet < if i == 0 { 600 } else { 30 } || r.size == 0 || from.is_some_and(|f| r.end < f) || kept.is_some_and(|k| r.start < k) {
                    continue;
                }
                let rel = format!("{folder}{}", r.name);
                if !have.contains(&rel) {
                    out.push(Item { camera: cam.id.clone(), what: What::Recording { rel, size: r.size }, at: r.start });
                }
            }
        };
        // A camera recorded in HD around the clock also keeps a light copy in SD, for the timeline.
        let sd_only = cam.record_mode.continuous_stream() == Some(true);
        let light = if sd_only { Vec::new() } else { storage::list(&storage::timeline_dir(&dir)) };
        if sd_only || c.in_quality("hd") || light.is_empty() {
            add(storage::list(&dir), "");
        }
        if c.in_quality("sd") {
            add(light, "timeline/");
        }
    }
    out
}

/// What failed: how often, and how often while others got there (then it is the thing itself, not the place).
type Failures = HashMap<String, (u32, u32)>;

/// In the order they are copied: what failed before last; else the newest first.
fn sort(items: &mut [Item], failures: &Failures) {
    items.sort_by_cached_key(|i| (failures.get(&i.key()).map_or(0, |f| f.0), std::cmp::Reverse(i.at)));
}

// ---------- copying one alert ----------

/// The folder for videos made to be sent, tidied: what a GAZE that was stopped in the middle left there goes after a day.
pub fn work_dir(mgr: &Manager) -> Result<PathBuf> {
    let dir = mgr.data_dir.join("cloud-web");
    std::fs::create_dir_all(&dir).map_err(crate::oswhy::failed("can't make the folder", &dir))?;
    for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
        if e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().unwrap_or_default() > Duration::from_secs(86_400)) {
            let _ = std::fs::remove_file(e.path());
        }
    }
    Ok(dir)
}

/// A name for a video in the work folder that nothing else uses.
pub fn work_file(mgr: &Manager) -> Result<Made> {
    static N: AtomicU64 = AtomicU64::new(0);
    Ok(Made(work_dir(mgr)?.join(format!("{}-{}.mp4", std::process::id(), N.fetch_add(1, Ordering::Relaxed)))))
}

/// A file made to be sent: it goes when this is dropped.
pub struct Made(pub PathBuf);

impl Drop for Made {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// It is the file itself, not the place: it can't be read, or no video can be made of it.
#[derive(Debug)]
struct Broken(String);

impl std::fmt::Display for Broken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Broken {}

/// An alert's pictures. (Not the faces: they are cut out of them.)
fn pictures(e: &Event) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for n in e.files() {
        if n.ends_with(".jpg") && !names.contains(&n) && !e.faces.iter().any(|f| f.file == n) {
            names.push(n);
        }
    }
    names
}

/// An alert's video in one quality.
enum Footage {
    None,
    /// The recording of its end isn't there yet.
    NotYet,
    Clip(PathBuf),
    /// To be cut from these recordings: (file, seconds in, seconds out).
    Parts(Vec<(PathBuf, f64, f64)>),
}

/// Find an alert's video. (Reads folders: not for an async thread.)
fn footage(rt: &Arc<CameraRuntime>, e: &Event, hd: bool, segment: u64, now: DateTime<Local>) -> Footage {
    if hd && let Some(clip) = e.clip.as_ref().map(|c| rt.events.dir().join(c)).filter(|p| p.is_file()) {
        return Footage::Clip(clip);
    }
    let d = &rt.cfg.detect;
    let (from, to) = (e.start - CDuration::seconds(d.pre_seconds as i64), (e.end + CDuration::seconds(d.post_seconds as i64)).min(now));
    let parts = crate::library::export_plan(rt, from, to, if hd { ExportQuality::Main } else { ExportQuality::Sub }).parts;
    let have: f64 = parts.iter().map(|p| (p.2 - p.1).max(0.0)).sum();
    // Is the recording of its end still to come? (A file that is being written may show that late.)
    let files = match (rt.cfg.record_mode.continuous_stream(), hd) {
        (Some(false), true) | (Some(true), false) => Some(rt.dir.clone()),
        (Some(false), false) => Some(storage::timeline_dir(&rt.dir)),
        _ => None,
    };
    let comes = (now - e.end).num_seconds() < 2 * segment as i64 + 300 && files.is_some_and(|d| storage::list(&d).first().is_some_and(|r| r.end < to));
    match have / ((to - from).num_milliseconds() as f64 / 1000.0).max(1.0) {
        h if h >= 0.8 => Footage::Parts(parts),
        _ if comes => Footage::NotYet,
        h if h > 0.0 => Footage::Parts(parts),
        _ => Footage::None,
    }
}

/// What became of an alert.
#[derive(Debug, PartialEq)]
enum Copied {
    /// All of it is there; so many files were sent just now.
    Whole(usize),
    /// Its video isn't there yet.
    Later,
    /// It was deleted meanwhile.
    Gone,
}

struct ToSend {
    rel: String,
    path: PathBuf,
    size: u64,
    /// (Made for this.)
    _made: Option<Made>,
}

impl ToSend {
    fn of(rel: String, path: PathBuf, made: Option<Made>) -> Option<ToSend> {
        let size = std::fs::metadata(&path).ok().filter(|m| m.is_file() && m.len() > 0)?.len();
        Some(ToSend { rel, path, size, _made: made })
    }
}

/// Copy an alert: its video in the ticked qualities, or in the other one if there is none; its pictures only if there is no
/// video at all. What is there already isn't sent again.
async fn copy_alert(mgr: &Manager, cfg: &Config, cam: &CameraConfig, id: &str, place: &str) -> Result<Copied> {
    let Some(store) = mgr.event_stores().get(&cam.id).cloned() else { return Ok(Copied::Gone) };
    let Some(e) = store.get(id) else { return Ok(Copied::Gone) };
    let dir = cfg.camera_dir(cam);
    let have = there(&dir, place);
    let mut todo: Vec<ToSend> = Vec::new();
    // (A camera that is switched off isn't running: then only the clip it has.)
    let (mut later, mut wrong) = (false, None);
    let videos = ["", "-sd"].map(|q| format!("events/{id}{q}.mp4"));
    if let Some(rt) = mgr.camera(&cam.id) {
        let names = [("hd", format!("events/{id}.mp4")), ("sd", format!("events/{id}-sd.mp4"))];
        let (ticked, others): (Vec<_>, Vec<_>) = names.into_iter().partition(|(q, _)| cfg.cloud.in_quality(q));
        for group in [ticked, others] {
            let mut any = false;
            for (q, rel) in group {
                if have.contains(&rel) {
                    any = true;
                    continue;
                }
                let (rt, e, hd, segment) = (rt.clone(), e.clone(), q == "hd", cam.segment_seconds(cfg.storage.segment_seconds));
                match tokio::task::spawn_blocking(move || footage(&rt, &e, hd, segment, Local::now())).await? {
                    Footage::None => continue,
                    Footage::NotYet => later = true,
                    Footage::Clip(p) => todo.extend(ToSend::of(rel, p, None)),
                    Footage::Parts(parts) => {
                        crate::load::wait_for_cpu(90, Duration::from_secs(30)).await;
                        let out = work_file(mgr)?;
                        match crate::ffmpeg::export_progress(&cfg.server.ffmpeg_path, &parts, &out.0, None, None, None, |_| {}).await {
                            Ok(()) => todo.extend(ToSend::of(rel, out.0.clone(), Some(out))),
                            Err(e) => wrong = Some(anyhow::Error::new(Broken(format!("its video couldn't be cut from the recordings: {e:#}")))),
                        }
                    }
                }
                any = true;
            }
            if any {
                break;
            }
        }
    } else if let Some(clip) = &e.clip {
        let rel = format!("events/{id}.mp4");
        if !have.contains(&rel) {
            todo.extend(ToSend::of(rel, store.dir().join(clip), None));
        }
    }
    if todo.is_empty() && !later && !videos.iter().any(|v| have.contains(v)) {
        for n in pictures(&e) {
            let rel = format!("events/{n}");
            if !have.contains(&rel) {
                todo.extend(ToSend::of(rel, store.dir().join(n), None));
            }
        }
    }
    let _ = SENDING.try_with(|p| p.total.store(todo.iter().map(|t| t.size).sum(), Ordering::Relaxed));
    let (sent, folder) = (todo.len(), day_folder(cfg, cam, &e));
    // (One that was asked for by hand is copied however old it is.)
    let at = (!have.contains(&by_hand(id))).then_some(began(&e));
    for t in todo {
        send(mgr, cfg, place, &folder, &t, at).await?;
        mark(&dir, place, &folder, std::slice::from_ref(&t.rel));
    }
    if let Some(e) = wrong {
        return Err(e);
    }
    if later {
        return Ok(Copied::Later);
    }
    mark(&dir, place, "", &cfg.cloud.quality.iter().map(|q| whole(q, id)).collect::<Vec<_>>());
    Ok(Copied::Whole(sent))
}

/// Send one file, counted, once there is room for it. `at`: when it happened (None: it was asked for by hand).
async fn send(mgr: &Manager, cfg: &Config, place: &str, folder: &str, t: &ToSend, at: Option<DateTime<Local>>) -> Result<()> {
    let (path, name) = (&t.path, name_in(folder, &t.rel));
    let _ = SENDING.try_with(|p| p.file(t.size));
    if cfg.cloud.makes_room() {
        make_room(mgr, cfg, place, Need { size: t.size, at, refused: false }).await?;
    }
    let mut res = cloud::send(mgr, &cfg.cloud, folder, path, name).await;
    // The place is full, although nothing said so before.
    if let Err(e) = &res
        && e.is::<Full>()
        && cfg.cloud.makes_room()
        && make_room(mgr, cfg, place, Need { size: t.size, at, refused: true }).await? > 0
    {
        let _ = SENDING.try_with(|p| p.file(t.size));
        res = cloud::send(mgr, &cfg.cloud, folder, path, name).await;
    }
    let there = match res {
        Ok(n) => n,
        Err(e) => return Err(why_not(path, e).await?),
    };
    with_room(|r| {
        r.in_vain = false;
        r.free = r.free.map(|f| f.saturating_sub(there));
        if let Some(s) = &mut r.sizes {
            s.insert(format!("{folder}/{name}"), there);
        }
    });
    let _ = SENDING.try_with(|p| p.file_done());
    Ok(())
}

/// Why a file didn't get there: is it the file, or the place?
async fn why_not(path: &Path, e: anyhow::Error) -> Result<anyhow::Error> {
    let p = path.to_path_buf();
    let read = tokio::task::spawn_blocking(move || std::fs::File::open(&p).and_then(|mut f| std::io::copy(&mut f, &mut std::io::sink()))).await?;
    Ok(match read {
        Err(why) => anyhow::Error::new(Broken(format!("{} can't be read: {}", path.display(), crate::oswhy::file(&why, path)))),
        Ok(_) => e,
    })
}

/// What is being copied just now: ☁ and the backup by itself never send the same alert at once.
static IN_HAND: Mutex<Option<HashSet<String>>> = Mutex::new(None);

struct Hold(String);

impl Hold {
    fn on(key: &str) -> Option<Hold> {
        IN_HAND.locked().get_or_insert_with(HashSet::new).insert(key.to_string()).then(|| Hold(key.to_string()))
    }
}
impl Drop for Hold {
    fn drop(&mut self) {
        if let Some(h) = IN_HAND.locked().as_mut() {
            h.remove(&self.0);
        }
    }
}

// ---------- by itself ----------

/// How the backup is doing, for the page.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Status {
    /// "off", "connect" (no account is connected), "idle" (everything is there), "working", "paused" (in Tasks), or
    /// "failing" (it is tried again at `next_try`).
    pub state: &'static str,
    pub place: String,
    /// Still to be copied.
    pub alerts: usize,
    pub recordings: usize,
    /// (The recordings' bytes.)
    pub bytes: u64,
    /// When something last got there.
    pub last: Option<DateTime<Local>>,
    pub error: String,
    pub failing_since: Option<DateTime<Local>>,
    pub next_try: Option<DateTime<Local>>,
    /// Left until the next start because they failed again and again, and why (the last one).
    pub given_up: usize,
    pub given_up_why: String,
    /// No room is left there.
    pub full: bool,
    /// Room left there, where that is known.
    pub free: Option<u64>,
    /// How much GAZE's copies take up there, where that is counted (`max_gb`).
    pub used: Option<u64>,
    /// Why old copies couldn't be deleted, the last time.
    pub clean_error: String,
}

/// The two that work side by side.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Alerts,
    Recordings,
}

impl Kind {
    /// How often it is looked for something new. (Recordings: thousands of files, perhaps on a NAS.)
    fn look(self) -> Duration {
        Duration::from_secs(if self == Kind::Alerts { 10 } else { 60 })
    }
    /// A list is worked on this long, then it is made anew.
    fn round(self) -> Duration {
        Duration::from_secs(if self == Kind::Alerts { 30 } else { 300 })
    }
}

static STATUS: Mutex<Option<[Status; 2]>> = Mutex::new(None);
static WAKE: tokio::sync::Notify = tokio::sync::Notify::const_new();
/// How often other choices were saved.
static SAVED: AtomicU64 = AtomicU64::new(0);

pub fn status() -> Status {
    let Some([a, r]) = STATUS.locked().clone() else { return Status { state: "off", ..Default::default() } };
    let rank = |s: &Status| ["off", "idle", "paused", "working", "connect", "failing"].iter().position(|x| *x == s.state);
    let (lead, other) = if rank(&r) > rank(&a) { (r, a) } else { (a, r) };
    Status {
        alerts: lead.alerts + other.alerts,
        recordings: lead.recordings + other.recordings,
        bytes: lead.bytes + other.bytes,
        last: lead.last.max(other.last),
        given_up: lead.given_up + other.given_up,
        given_up_why: if lead.given_up_why.is_empty() { other.given_up_why } else { lead.given_up_why },
        free: lead.free.or(other.free),
        used: with_room(|r| r.used()),
        clean_error: CLEAN_ERROR.locked().clone(),
        ..lead
    }
}

/// The place works (again), or something else changed: go on now rather than at the next look or try.
pub fn wake() {
    WAKE.notify_waiters();
}

/// How fast it goes: bytes handled over the last seconds.
#[derive(Default)]
struct Pace(VecDeque<(Instant, u64)>);

impl Pace {
    fn at(&mut self, bytes: u64) -> u64 {
        let now = Instant::now();
        self.0.push_back((now, bytes));
        while self.0.len() > 2 && now - self.0[1].0 > Duration::from_secs(5) {
            self.0.pop_front();
        }
        let (t, b) = self.0[0];
        (bytes.saturating_sub(b) as f64 / (now - t).as_secs_f64().max(0.5)) as u64
    }
}

/// What is to be copied: the next ones in order, and how many there are in all.
#[derive(Default)]
struct Todo {
    next: Vec<Item>,
    waiting: usize,
    bytes: u64,
}

struct Worker {
    kind: Kind,
    /// The choices it works with (`SAVED`).
    saved: u64,
    failures: Failures,
    /// Looked at too soon: not before then again.
    later: HashMap<String, Instant>,
    /// The last one that failed, and how many different ones did one after the other.
    failed: Option<String>,
    in_a_row: u32,
    /// How often the place was left alone since, and until when.
    rests: u32,
    rest_until: Option<Instant>,
    room_at: Option<Instant>,
    job: Option<crate::jobs::Job>,
    done: u64,
    bytes: u64,
    pace: Pace,
    last_error: String,
    lists_read: bool,
}

pub async fn run(mgr: Arc<Manager>) {
    load_cut(&mgr.data_dir);
    tokio::join!(Worker::new(Kind::Alerts, 0).run(&mgr), Worker::new(Kind::Recordings, 0).run(&mgr), clean_now_and_then(&mgr));
}

impl Worker {
    fn new(kind: Kind, saved: u64) -> Worker {
        Worker {
            kind,
            saved,
            failures: HashMap::new(),
            later: HashMap::new(),
            failed: None,
            in_a_row: 0,
            rests: 0,
            rest_until: None,
            room_at: None,
            job: None,
            done: 0,
            bytes: 0,
            pace: Pace::default(),
            last_error: String::new(),
            lists_read: false,
        }
    }

    async fn run(mut self, mgr: &Arc<Manager>) {
        loop {
            // (Asked for before the look: what happens during it isn't missed.)
            let woken = WAKE.notified();
            if !self.round(mgr).await && tokio::time::timeout(self.kind.look(), woken).await.is_ok() {
                self.rest_until = None;
            }
        }
    }

    fn say(&self, f: impl FnOnce(&mut Status)) {
        let mut both = STATUS.locked();
        f(&mut both.get_or_insert_with(|| [(); 2].map(|_| Status { state: "off", ..Default::default() }))[self.kind as usize]);
    }

    /// Look for what is to be copied and work on it for a while. True: there is more to do now.
    async fn round(&mut self, mgr: &Arc<Manager>) -> bool {
        // (Read in this order: what is saved in between is noticed below.)
        let saved = SAVED.load(Ordering::Relaxed);
        let cfg = Arc::new(mgr.config());
        let c = &cfg.cloud;
        let name = cloud::destination_name(c);
        if saved != self.saved {
            *self = Worker::new(self.kind, saved);
            self.say(|s| *s = Status { state: "off", last: s.last, ..Default::default() });
        }
        self.say(|s| s.place.clone_from(&name));
        let place = cloud::place(c);
        // (The lists of a version that didn't tell places apart are for the one in use now.)
        if let Some(p) = place.clone().filter(|_| !std::mem::replace(&mut self.lists_read, true)) {
            let dirs: Vec<PathBuf> = cfg.cameras.iter().map(|cam| cfg.camera_dir(cam)).collect();
            let _ = tokio::task::spawn_blocking(move || dirs.iter().for_each(|d| drop(there(d, &p)))).await;
        }
        let Some(place) = place.filter(|_| c.enabled) else {
            self.say(|s| s.state = if c.enabled && cloud::has_destination(c) { "connect" } else { "off" });
            return false;
        };
        let todo = match self.look(mgr, &cfg, &place).await {
            Ok(t) => t,
            Err(e) => {
                warn!("backup: {e:#}");
                return false;
            }
        };
        let mut next = todo.next;
        let resting = self.rest_until.is_some_and(|t| t > Instant::now());
        self.say(|s| {
            match self.kind {
                Kind::Alerts => s.alerts = todo.waiting,
                Kind::Recordings => (s.recordings, s.bytes) = (todo.waiting, todo.bytes),
            }
            s.given_up = self.failures.values().filter(|f| f.1 >= TRIES).count();
            if next.is_empty() && todo.waiting == 0 {
                (s.state, s.error, s.failing_since, s.next_try, s.full) = ("idle", String::new(), None, None, false);
            } else if !resting {
                s.state = "working";
            }
        });
        if todo.waiting == 0 {
            (self.job, self.done) = (None, 0);
        } else {
            let title = if self.kind == Kind::Alerts { format!("Backup to {name}") } else { format!("Backup of the 24/7 recordings to {name}") };
            self.job.get_or_insert_with(|| crate::jobs::start("cloud", title)).total(self.done + todo.waiting as u64);
        }
        if crate::jobs::is_paused("cloud") {
            self.say(|s| s.state = "paused");
            if let Some(j) = &self.job {
                j.pause_point().await;
            }
            return todo.waiting > 0;
        }
        if resting {
            // If only one thing failed, it may not be the place: what is new is tried all the same.
            next.retain(|i| self.in_a_row < 2 && !self.failures.contains_key(&i.key()));
        }
        if next.is_empty() {
            return false;
        }
        cloud::ready(c).await;
        if self.room_at.is_none_or(|t| t.elapsed() > Duration::from_secs(300)) {
            let free = cloud::room(mgr, c).await;
            self.say(|s| s.free = free);
            with_room(|r| r.free = free);
            if let Some(f) = free.filter(|f| *f < cloud::LEAST_ROOM && !c.makes_room()) {
                self.failed(&name, "", Full(format!("{}; GAZE stops before it is quite full", crate::computer::gb(f))).into());
                self.rest();
                return false;
            }
            self.room_at = Some(Instant::now());
        }
        let until = Instant::now() + self.kind.round();
        let (all, mut did) = (next.len(), false);
        for (n, i) in next.into_iter().enumerate() {
            if did && Instant::now() > until {
                break;
            }
            let Some(cam) = cfg.cameras.iter().find(|x| x.id == i.camera) else { continue };
            let id = if let What::Alert { id } = &i.what { id } else { "" };
            // (☁ has it just now.)
            let Some(_hold) = Hold::on(&format!("{}/{id}", i.camera)) else { continue };
            did = true;
            if let Some(j) = &self.job {
                j.step(format!("{}, {}", cam.name, crate::notify::clock(i.at)));
            }
            let sending = Arc::new(Sending::default());
            let work = SENDING.scope(sending.clone(), copy(mgr, &cfg, cam, &i, &place));
            tokio::pin!(work);
            let mut tick = tokio::time::interval(Duration::from_millis(500));
            let res = loop {
                tokio::select! {
                    r = &mut work => break r,
                    _ = tick.tick() => {
                        let sent = sending.sent();
                        let rate = self.pace.at(self.bytes + sent);
                        if let Some(j) = &self.job {
                            j.transfer(sent, sending.total.load(Ordering::Relaxed), rate);
                        }
                        // Something else was chosen: go on with that.
                        if SAVED.load(Ordering::Relaxed) != self.saved {
                            return true;
                        }
                    }
                }
            };
            self.bytes += sending.sent();
            let (key, what) = (i.key(), i.in_words(&cam.name));
            if sending.base.load(Ordering::Relaxed) > 0 {
                self.worked(&name);
            }
            match res {
                Ok(Copied::Whole(files)) => {
                    self.failures.remove(&key);
                    self.done += 1;
                    if let Some(j) = &self.job {
                        j.done_one();
                    }
                    self.say(|s| {
                        let left = if self.kind == Kind::Alerts { &mut s.alerts } else { &mut s.recordings };
                        *left = left.saturating_sub(1);
                    });
                    if files > 0 {
                        info!("backup: {what} is in {name}");
                    }
                }
                Ok(Copied::Later) => drop(self.later.insert(key, Instant::now() + Duration::from_secs(20))),
                // (A list of recordings may still have it for a while.)
                Ok(Copied::Gone) => drop(self.later.insert(key, Instant::now() + Duration::from_secs(120))),
                // (There is only room for newer ones: the next list is without it.)
                Err(e) if e.is::<NotKept>() => {}
                Err(e) => {
                    let own = e.is::<Broken>();
                    self.failed(&what, &key, e);
                    // The next one is tried at once: is it this one, or the place? (Without a next one it may be either.)
                    if !own && (self.in_a_row >= 2 || n + 1 == all) {
                        self.rest();
                        return false;
                    }
                }
            }
        }
        did
    }

    /// The list of what is to be copied.
    async fn look(&mut self, mgr: &Arc<Manager>, cfg: &Arc<Config>, place: &str) -> Result<Todo> {
        self.later.retain(|_, t| *t > Instant::now());
        let detecting = mgr.cameras().into_iter().filter_map(|rt| Some((rt.cfg.id.clone(), rt.detector()?.status())));
        let going_on: HashMap<String, DateTime<Local>> = detecting.filter_map(|(id, s)| Some((id, s.last_event.filter(|_| s.event_active)?))).collect();
        let (stores, cfg, place, kind) = (mgr.event_stores(), cfg.clone(), place.to_string(), self.kind);
        let (failures, later) = (self.failures.clone(), self.later.clone());
        let todo = tokio::task::spawn_blocking(move || {
            let now = Local::now();
            let mut all = match kind {
                Kind::Alerts => alerts_to_copy(&cfg, &place, &stores, &going_on, now),
                Kind::Recordings => recordings_to_copy(&cfg, &place, now),
            };
            all.retain(|i| failures.get(&i.key()).is_none_or(|f| f.1 < TRIES));
            let (waiting, bytes) = all.iter().fold((0, 0), |(n, b), i| (n + 1, b + if let What::Recording { size, .. } = i.what { size } else { 0 }));
            all.retain(|i| !later.contains_key(&i.key()));
            sort(&mut all, &failures);
            all.truncate(500);
            Todo { next: all, waiting, bytes }
        });
        Ok(todo.await?)
    }

    /// Something got there: the place is fine.
    fn worked(&mut self, name: &str) {
        // (If only one thing had failed before, it is that thing.)
        if let Some(key) = self.failed.take().filter(|_| self.in_a_row == 1) {
            self.its_own_fault(&key);
        }
        (self.in_a_row, self.rests, self.rest_until) = (0, 0, None);
        if !std::mem::take(&mut self.last_error).is_empty() {
            info!("backup: {name} takes files again");
        }
        if let Some(j) = &self.job {
            j.problem("");
        }
        self.say(|s| {
            (s.state, s.error, s.failing_since, s.next_try, s.full) = ("working", String::new(), None, None, false);
            s.last = Some(Local::now());
        });
    }

    /// Something didn't get there.
    fn failed(&mut self, what: &str, key: &str, e: anyhow::Error) {
        let msg = crate::oswhy::explained(&format!("{e:#}")).into_owned();
        if msg != self.last_error {
            warn!("backup: {what}: {msg}");
            self.last_error.clone_from(&msg);
        }
        self.say(|s| s.error = msg);
        if e.is::<Full>() {
            self.room_at = None;
            self.in_a_row = 2;
            self.say(|s| s.full = true);
            return;
        }
        self.failures.entry(key.to_string()).or_default().0 += 1;
        if e.is::<Broken>() {
            self.its_own_fault(key);
        } else if self.failed.as_deref() != Some(key) {
            (self.failed, self.in_a_row) = (Some(key.to_string()), self.in_a_row + 1);
        }
    }

    /// This one fails while the place is fine: it is tried again after 2, 4, 8, 16 minutes, then no more.
    fn its_own_fault(&mut self, key: &str) {
        let n = &mut self.failures.entry(key.to_string()).or_default().1;
        *n += 1;
        self.later.insert(key.to_string(), Instant::now() + Duration::from_secs(60 << (*n).min(4)));
        if *n == TRIES {
            let why = self.last_error.clone();
            warn!("backup: {key} is left out until GAZE starts again, it failed {TRIES} times: {why}");
            self.say(|s| (s.given_up, s.given_up_why) = (s.given_up + 1, why));
        }
    }

    /// Leave the place alone for a while: 1, 2, 4 … 30 minutes.
    fn rest(&mut self) {
        self.rests += 1;
        let wait = Duration::from_secs((60u64 << (self.rests - 1).min(5)).min(1800));
        self.rest_until = Some(Instant::now() + wait);
        let next = Local::now() + CDuration::seconds(wait.as_secs() as i64);
        debug!("backup: next try in {}", crate::load::in_words(wait));
        if let Some(j) = &self.job {
            j.later(&self.last_error, next);
        }
        self.say(|s| {
            (s.state, s.next_try) = ("failing", Some(next));
            s.failing_since.get_or_insert(Local::now());
        });
    }
}

/// Copy one thing.
async fn copy(mgr: &Manager, cfg: &Config, cam: &CameraConfig, i: &Item, place: &str) -> Result<Copied> {
    let (rel, path) = match &i.what {
        What::Alert { id } => return copy_alert(mgr, cfg, cam, id, place).await,
        What::Recording { rel, .. } => (rel.clone(), cfg.camera_dir(cam).join(rel)),
    };
    // (Tidied away meanwhile, or moved to deep storage.)
    let Some(t) = ToSend::of(rel, path, None) else { return Ok(Copied::Gone) };
    let _ = SENDING.try_with(|p| p.total.store(t.size, Ordering::Relaxed));
    let folder = cloud::camera_folder(cfg, cam);
    send(mgr, cfg, place, &folder, &t, Some(i.at)).await?;
    let dir = cfg.camera_dir(cam);
    mark(&dir, place, &folder, &[t.rel]);
    Ok(Copied::Whole(1))
}

// ---------- old copies ----------

/// So many deletes (of up to 25 files) that fail one after the other: the place itself is the trouble.
const GIVE_UP_AFTER: u32 = 3;

static CLEAN_ERROR: Mutex<String> = Mutex::new(String::new());

/// A name of one folder or file. (The list is a file on this computer: nothing in it may lead out of the backup's folder.)
fn plain(p: &str) -> bool {
    !p.is_empty() && !p.starts_with('.') && !p.chars().any(|c| "/\\:*?\"<>|".contains(c) || c.is_control())
}

/// When a file on the list is from, by its name. None: it can't be told (then it stays).
fn when(rel: &str) -> Option<DateTime<Local>> {
    if !rel.split('/').all(plain) {
        return None;
    }
    match rel.strip_prefix("events/") {
        Some(f) => alert_time(alert_of(f)),
        None => storage::parse_start(rel.rsplit('/').next()?),
    }
}

/// When an alert began, by its ID ("ev-20261224-140210-123").
fn alert_time(id: &str) -> Option<DateTime<Local>> {
    let naive = NaiveDateTime::parse_from_str(id.strip_prefix("ev-")?.get(..15)?, "%Y%m%d-%H%M%S").ok()?;
    Local.from_local_datetime(&naive).earliest()
}

/// The same for an alert in GAZE's own list: by its ID too, so that what went to make room is as old here as it was there.
fn began(e: &Event) -> DateTime<Local> {
    alert_time(&e.id).unwrap_or(e.start)
}

/// What of a camera is there for too long: lines of its list, the oldest first. (A day is added to `keep_days`: names have
/// the time of this computer's clock, which may have been set to another time zone since.)
fn too_old(have: &There, keep_days: u32, now: DateTime<Local>) -> Vec<String> {
    let before = now - CDuration::days(keep_days as i64 + 1);
    let time = |l: &str| match l.strip_prefix(['+', '*']) {
        Some(x) => alert_time(x.rsplit(' ').next()?),
        None => when(l),
    };
    let mut old: Vec<_> = have.lines.keys().filter(|l| !l.starts_with('*')).filter_map(|l| Some((time(l)?, l.clone()))).filter(|(t, _)| *t < before).collect();
    old.sort();
    old.into_iter().map(|(_, l)| l).collect()
}

/// This one stays however old it is: backed up by hand, or in an Evidence Locker case.
fn stays(cam: &str, have: &There, line: &str) -> bool {
    if !have.folder_of(line, cam).split('/').all(plain) {
        return true;
    }
    let id = line.strip_prefix("events/").map(alert_of).or_else(|| line.strip_prefix('+')?.rsplit(' ').next());
    let case = |t: Option<DateTime<Local>>| t.is_some_and(|t| crate::cases::locks_time(cam, t, t + CDuration::hours(1)).is_some());
    match id {
        Some(id) => have.contains(&by_hand(id)) || crate::cases::locks_event(cam, id).is_some() || case(alert_time(id)),
        None => case(when(line)),
    }
}

/// "This alert was backed up by hand."
fn by_hand(id: &str) -> String {
    format!("*{id}")
}

/// Every hour, and when something else was chosen: delete what is there for longer than wanted.
async fn clean_now_and_then(mgr: &Arc<Manager>) {
    let mut saved = SAVED.load(Ordering::Relaxed);
    let mut next = Instant::now() + Duration::from_secs(300);
    loop {
        let woken = WAKE.notified();
        if SAVED.load(Ordering::Relaxed) == saved && Instant::now() < next {
            let _ = tokio::time::timeout_at(next.into(), woken).await;
            continue;
        }
        saved = SAVED.load(Ordering::Relaxed);
        next = Instant::now() + Duration::from_secs(3600);
        let cfg = Arc::new(mgr.config());
        let mut deleted = 0;
        let mut res = clean(mgr, &cfg, saved, &mut deleted).await;
        if deleted > 0 {
            info!("backup: deleted {deleted} files older than {} days from {}", cfg.cloud.keep_days, cloud::destination_name(&cfg.cloud));
            // (There may be room again.)
            if status().full {
                wake();
            }
        }
        if res.is_ok() {
            res = within_limit(mgr, &cfg, saved).await;
        }
        let why = res.err().map(|e| crate::oswhy::explained(&format!("{e:#}")).into_owned()).unwrap_or_default();
        let was = std::mem::replace(&mut *CLEAN_ERROR.locked(), why.clone());
        if !why.is_empty() && why != was {
            warn!("backup: old copies couldn't be deleted from {}: {why}; tried again in an hour", cloud::destination_name(&cfg.cloud));
        }
    }
}

async fn clean(mgr: &Manager, cfg: &Arc<Config>, saved: u64, deleted: &mut usize) -> Result<()> {
    let c = &cfg.cloud;
    let Some(place) = cloud::place(c).filter(|_| c.enabled && c.keep_days > 0 && !crate::jobs::is_paused("cloud")) else { return Ok(()) };
    // (The recordings may have been moved to the backup's folder since it was chosen.)
    if let Some(d) = cloud::folder(c) {
        let cfg = cfg.clone();
        tokio::task::spawn_blocking(move || cloud::check_folder(&cfg, &d)).await??;
    }
    let mut ready = false;
    // What went wrong first, and how many times on end: one file that can't be deleted doesn't keep the others there, but
    // a place that can't be reached isn't asked for each.
    let (mut wrong, mut on_end) = (None, 0);
    for cam in &cfg.cameras {
        let dir = cfg.camera_dir(cam);
        let (d, p, keep) = (dir.clone(), place.clone(), c.keep_days);
        let old = tokio::task::spawn_blocking(move || too_old(&there(&d, &p), keep, Local::now())).await?;
        if !old.is_empty() && !std::mem::replace(&mut ready, true) {
            cloud::ready(c).await;
        }
        // (The list is written anew after some hundred, not after each.)
        for some in old.chunks(500) {
            let mut gone = HashSet::new();
            for few in some.chunks(25) {
                // Something else was chosen: not one more.
                if SAVED.load(Ordering::Relaxed) != saved || on_end >= GIVE_UP_AFTER {
                    break;
                }
                let have = there(&dir, &place);
                let lines: Vec<String> = few.iter().filter(|l| !stays(&cam.id, &have, l)).cloned().collect();
                if lines.is_empty() {
                    continue;
                }
                match take_away(mgr, c, &cam.id, &have, &lines, deleted).await {
                    Ok(()) => (on_end, _) = (0, gone.extend(lines)),
                    Err(e) => (on_end, wrong) = (on_end + 1, wrong.or(Some(e))),
                }
            }
            if !gone.is_empty() {
                let (d, p) = (dir.clone(), place.clone());
                tokio::task::spawn_blocking(move || forget(&d, &p, &gone)).await??;
            }
            if SAVED.load(Ordering::Relaxed) != saved {
                return Ok(());
            }
            if on_end >= GIVE_UP_AFTER {
                return wrong.map_or(Ok(()), Err);
            }
        }
    }
    wrong.map_or(Ok(()), Err)
}

/// Delete the files of these lines there.
async fn take_away(mgr: &Manager, c: &CloudConfig, cam: &str, have: &There, lines: &[String], deleted: &mut usize) -> Result<()> {
    let mut files: HashMap<&str, Vec<String>> = HashMap::new();
    for l in lines.iter().filter(|l| !l.starts_with('+')) {
        let folder = have.folder_of(l, cam);
        files.entry(folder).or_default().push(name_in(folder, l).to_string());
    }
    for (folder, files) in files {
        cloud::remove(mgr, c, folder, &files).await?;
        *deleted += files.len();
        with_room(|r| {
            let gone: u64 = files.iter().filter_map(|f| r.sizes.as_mut()?.remove(&format!("{folder}/{f}"))).sum();
            r.free = r.free.map(|f| f + gone);
        });
    }
    Ok(())
}

// ---------- room for new ones ----------

/// What is known about the room there.
#[derive(Default)]
struct Room {
    /// For which place, and which choices (`SAVED`).
    of: (String, u64),
    /// GAZE's copies and their sizes, by their path there, and when the place was asked for them.
    sizes: Option<HashMap<String, u64>>,
    asked: Option<Instant>,
    /// Room left there, where that is known.
    free: Option<u64>,
    /// Copies were deleted because the place was full, and nothing got there since: not one more goes for that. (Its bin may
    /// hold what was deleted, or something else fills it.)
    in_vain: bool,
}

impl Room {
    fn used(&self) -> Option<u64> {
        self.sizes.as_ref().map(|s| s.values().sum())
    }
}

static ROOM: Mutex<Option<Room>> = Mutex::new(None);

fn with_room<R>(f: impl FnOnce(&mut Room) -> R) -> R {
    f(ROOM.locked().get_or_insert_with(Room::default))
}

/// Up to when copies were deleted to make room: what is as old isn't copied again. For the place and the limit it was for.
#[derive(Debug, Clone, PartialEq, Serialize, serde::Deserialize)]
struct Cut {
    place: String,
    max_gb: u32,
    before: DateTime<Local>,
}

static CUT: Mutex<Option<Cut>> = Mutex::new(None);
const CUT_FILE: &str = "backup-room.json";

fn load_cut(data: &Path) {
    *CUT.locked() = std::fs::read(data.join(CUT_FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok());
}

fn cut(c: &CloudConfig, place: &str) -> Option<DateTime<Local>> {
    CUT.locked().as_ref().filter(|x| c.makes_room() && x.place == place && x.max_gb == c.max_gb).map(|x| x.before)
}

fn set_cut(data: &Path, c: &CloudConfig, place: &str, before: DateTime<Local>) -> Result<()> {
    if cut(c, place).is_some_and(|t| t >= before) {
        return Ok(());
    }
    let new = Cut { place: place.into(), max_gb: c.max_gb, before };
    let file = data.join(CUT_FILE);
    crate::sync::write_atomic(&file, &serde_json::to_vec(&new)?).map_err(crate::oswhy::failed("writing", &file))?;
    *CUT.locked() = Some(new);
    Ok(())
}

/// It is older than everything there is room for.
#[derive(Debug)]
struct NotKept;

impl std::fmt::Display for NotKept {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("there is only room for newer ones")
    }
}
impl std::error::Error for NotKept {}

/// What room is needed for.
#[derive(Clone, Copy)]
struct Need {
    size: u64,
    /// When it happened: only older copies go for it. (None: all may.)
    at: Option<DateTime<Local>>,
    /// The place said that it is full.
    refused: bool,
}

/// One thing that may go: an alert with all its files, or a recording.
struct Old {
    at: DateTime<Local>,
    cam: usize,
    size: u64,
    lines: Vec<String>,
}

/// All that may be deleted at this place, the oldest first.
fn may_go(dirs: &[(String, PathBuf)], place: &str, sizes: &HashMap<String, u64>) -> Vec<Old> {
    let mut out = Vec::new();
    for (n, (cam, dir)) in dirs.iter().enumerate() {
        let have = there(dir, place);
        let mut of: HashMap<&str, Old> = HashMap::new();
        for l in have.lines.keys().filter(|l| !l.starts_with(['+', '*'])) {
            let Some(at) = when(l) else { continue };
            let key = l.strip_prefix("events/").map_or(l.as_str(), alert_of);
            let folder = have.folder_of(l, cam);
            let size = sizes.get(&format!("{folder}/{}", name_in(folder, l))).copied().unwrap_or(0);
            let old = of.entry(key).or_insert_with(|| Old { at, cam: n, size: 0, lines: Vec::new() });
            old.size += size;
            old.lines.push(l.clone());
        }
        for (key, mut old) in of {
            // (An alert that is being copied just now isn't one to delete.)
            let in_hand = IN_HAND.locked().as_ref().is_some_and(|h| h.contains(&format!("{cam}/{key}")));
            if old.size > 0 && !in_hand && !old.lines.iter().any(|l| stays(cam, &have, l)) {
                old.lines.extend(["hd", "sd"].map(|q| whole(q, key)).into_iter().filter(|l| have.contains(l)));
                out.push(old);
            }
        }
    }
    out.sort_by_key(|o| o.at);
    out
}

/// How many bytes have to go: (for the limit, because the place is full).
fn too_much(c: &CloudConfig, r: &Room, need: Need) -> (u64, u64) {
    let limit = if c.max_gb > 0 { (r.used().unwrap_or(0) + need.size).saturating_sub((c.max_gb as u64) << 30) } else { 0 };
    let full = match r.free {
        _ if need.refused => need.size + cloud::LEAST_ROOM,
        Some(f) if need.size > 0 => (need.size + cloud::LEAST_ROOM).saturating_sub(f),
        _ => 0,
    };
    (limit, full)
}

/// So much goes at once, so that what is to be copied doesn't wait for all of it.
const STEP: u64 = 200_000_000;

/// Which of these (`may_go`) go for it: the oldest, until it is enough. None: there is only room for newer ones, or for what
/// stays.
fn chosen(old: Vec<Old>, need: Need, least: u64, goal: u64) -> Option<Vec<Old>> {
    let older = |o: &Old| need.at.is_none_or(|t| o.at < t);
    if old.iter().filter(|o| older(o)).map(|o| o.size).sum::<u64>() < least {
        return None;
    }
    let mut sum = 0;
    let more = |o: &Old| {
        let go = older(o) && sum < goal;
        sum += o.size;
        go
    };
    Some(old.into_iter().take_while(more).collect())
}

/// Delete the oldest copies, if there is no room for something new. How many bytes went.
async fn make_room(mgr: &Manager, cfg: &Config, place: &str, need: Need) -> Result<u64> {
    static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one = ONE.lock().await;
    let (c, saved) = (&cfg.cloud, SAVED.load(Ordering::Relaxed));
    with_room(|r| {
        if r.of != (place.to_string(), saved) {
            *r = Room { of: (place.to_string(), saved), free: r.free.filter(|_| r.of.0 == place || r.of.0.is_empty()), ..Default::default() };
        }
    });
    if need.at.zip(cut(c, place)).is_some_and(|(at, cut)| at <= cut) {
        return Err(NotKept.into());
    }
    let limit = (c.max_gb as u64) << 30;
    if limit > 0 && need.size > limit {
        return Err(Broken(format!("it is bigger than all the room the backup may use ({} GB)", c.max_gb)).into());
    }
    let dirs: Vec<(String, PathBuf)> = cfg.cameras.iter().map(|cam| (cam.id.clone(), cfg.camera_dir(cam))).collect();
    // Without a limit of its own nothing needs to be counted until the place is full.
    if limit == 0 && with_room(|r| too_much(c, r, need).1) == 0 {
        return Ok(0);
    }
    if with_room(|r| r.sizes.is_none() || r.asked.is_none_or(|t| t.elapsed() > Duration::from_secs(86_400))) {
        let sizes = count(mgr, c, place, &dirs).await.map_err(|e| e.context("GAZE can't tell how much its copies take up there"))?;
        with_room(|r| (r.sizes, r.asked) = (Some(sizes), Some(Instant::now())));
    }
    let ((for_limit, for_full), in_vain) = with_room(|r| (too_much(c, r, need), r.in_vain));
    if for_full > 0 && in_vain {
        return Err(Full("GAZE deleted its oldest copies, and it is still full: empty its recycle bin, or see what else fills it".into()).into());
    }
    let least = for_limit.max(for_full);
    if least == 0 {
        return Ok(0);
    }
    // A little more than needed, so it isn't done anew for each file. Far over the limit (it was just set): step by step.
    let goal = for_full.max((for_limit + limit / 50).min(2 * need.size + STEP));
    let (d, p, sizes) = (dirs.clone(), place.to_string(), with_room(|r| r.sizes.clone().unwrap_or_default()));
    let (go, newer) = tokio::task::spawn_blocking(move || {
        let old = may_go(&d, &p, &sizes);
        let any = !old.is_empty();
        (chosen(old, need, least.min(goal), goal), any)
    })
    .await?;
    let Some(go) = go else {
        if let Some(at) = need.at.filter(|_| newer) {
            set_cut(&mgr.data_dir, c, place, at)?;
            return Err(NotKept.into());
        }
        let why = if limit > 0 { format!("GAZE may use {} GB there", c.max_gb) } else { "it is full".into() };
        return Err(Full(format!("{why}, and what is left of its copies stays: backed up by hand, or in an Evidence Locker case")).into());
    };
    let Some(last) = go.last().map(|o| o.at) else { return Ok(0) };
    // (First: what goes isn't copied again, also when GAZE is stopped in the middle of this.)
    set_cut(&mgr.data_dir, c, place, last)?;
    if for_full > 0 {
        with_room(|r| r.in_vain = true);
    }
    let (from, mut deleted, mut bytes) = (go[0].at, 0, 0);
    let mut res = Ok(());
    // (In order; those of one camera that follow each other are deleted together.)
    for some in go.chunk_by(|a, b| a.cam == b.cam).flat_map(|x| x.chunks(25)) {
        if SAVED.load(Ordering::Relaxed) != saved {
            break;
        }
        let (cam, dir) = &dirs[some[0].cam];
        let lines: Vec<String> = some.iter().flat_map(|o| o.lines.iter().cloned()).collect();
        res = take_away(mgr, c, cam, &there(dir, place), &lines, &mut deleted).await;
        if res.is_err() {
            break;
        }
        bytes += some.iter().map(|o| o.size).sum::<u64>();
        let (d, p) = (dir.clone(), place.to_string());
        tokio::task::spawn_blocking(move || forget(&d, &p, &lines.into_iter().collect())).await??;
    }
    if deleted > 0 {
        let day = |t: DateTime<Local>| t.format("%Y-%m-%d %H:%M");
        info!("backup: deleted the {deleted} oldest files ({}, {} to {}) from {} to make room", crate::computer::gb(bytes), day(from), day(last), cloud::destination_name(c));
    }
    res.map_err(|e| e.context("old copies couldn't be deleted to make room"))?;
    Ok(bytes)
}

/// Ask the place how big GAZE's copies are.
async fn count(mgr: &Manager, c: &CloudConfig, place: &str, dirs: &[(String, PathBuf)]) -> Result<HashMap<String, u64>> {
    let (d, p) = (dirs.to_vec(), place.to_string());
    let listed: HashSet<String> = tokio::task::spawn_blocking(move || {
        let path = |have: &There, cam: &str, l: &str| Some(have.folder_of(l, cam)).filter(|f| f.split('/').all(plain)).map(|f| format!("{f}/{}", name_in(f, l)));
        d.iter()
            .flat_map(|(cam, dir)| {
                let have = there(dir, &p);
                have.lines.keys().filter(|l| !l.starts_with(['+', '*'])).filter_map(|l| path(&have, cam, l)).collect::<Vec<_>>()
            })
            .collect()
    })
    .await?;
    let folders: HashSet<&str> = listed.iter().filter_map(|f| f.rsplit_once('/')).map(|(d, _)| d).collect();
    let mut sizes = cloud::sizes(mgr, c, folders.into_iter().map(str::to_string).collect()).await?;
    // (Only GAZE's own: other files may be in the same folders.)
    sizes.retain(|f, _| listed.contains(f));
    Ok(sizes)
}

/// Every hour, and when a limit was chosen: what is over it goes.
async fn within_limit(mgr: &Manager, cfg: &Arc<Config>, saved: u64) -> Result<()> {
    let c = &cfg.cloud;
    let Some(place) = cloud::place(c).filter(|_| c.enabled && c.max_gb > 0) else { return Ok(()) };
    cloud::ready(c).await;
    while SAVED.load(Ordering::Relaxed) == saved && !crate::jobs::is_paused("cloud") {
        if make_room(mgr, cfg, &place, Need { size: 0, at: None, refused: false }).await? == 0 {
            break;
        }
    }
    Ok(())
}

// ---------- ☁ on an alert ----------

/// An event ID as it is used in file names: nothing that could leave the events folder.
fn event_id_ok(id: &str) -> bool {
    !id.is_empty() && id.len() <= 100 && !id.starts_with('.') && id.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

/// A ☁ backup of one alert, as the page sees it (`/api/cameras/{id}/events/{eid}/backup`).
#[derive(Debug, Clone, Serialize, Default)]
pub struct OneState {
    /// "running", "done" or "failed".
    pub state: &'static str,
    /// Bytes sent of all the alert's files to send.
    pub done: u64,
    pub total: u64,
    /// How far it is can't be told (its video is still to come): the page shows it's working.
    pub unknown: bool,
    pub message: String,
    #[serde(skip)]
    finished: Option<Instant>,
}

static ONES: Mutex<Option<HashMap<String, OneState>>> = Mutex::new(None);

fn with_ones<R>(f: impl FnOnce(&mut HashMap<String, OneState>) -> R) -> R {
    let mut g = ONES.locked();
    let m = g.get_or_insert_with(HashMap::new);
    // Finished ones are kept 10 minutes, for a page that looks late.
    m.retain(|_, b| b.finished.is_none_or(|t| t.elapsed() < Duration::from_secs(600)));
    f(m)
}

/// The latest ☁ backup of this alert, if one ran in the last minutes.
pub fn state_of(cam_id: &str, event_id: &str) -> Option<OneState> {
    with_ones(|m| m.get(&format!("{cam_id}/{event_id}")).cloned())
}

/// Back an alert up now, in the background (☁ on the alert's card and in an opened alert), whatever the backup by itself
/// copies, or if it is off. Its progress is `state_of`, and Tasks shows it too.
pub fn start(mgr: Arc<Manager>, cam: CameraConfig, event_id: String) -> Result<()> {
    if !event_id_ok(&event_id) {
        bail!("not an alert");
    }
    let cfg = mgr.config();
    let Some(place) = cloud::place(&cfg.cloud) else { return Err(cloud::no_place(&cfg.cloud)) };
    let key = format!("{}/{event_id}", cam.id);
    let fresh = with_ones(|m| {
        let running = m.get(&key).is_some_and(|b| b.state == "running");
        if !running {
            m.insert(key.clone(), OneState { state: "running", ..Default::default() });
        }
        !running
    });
    if !fresh {
        return Ok(()); // (already going: the page follows that one)
    }
    tokio::spawn(async move {
        let job = crate::jobs::start("cloud", format!("Backing up an alert \u{2014} {}", cam.name));
        let res = one(&mgr, &cfg, &cam, &event_id, &place, &key, &job).await;
        let name = cloud::destination_name(&cfg.cloud);
        with_ones(|m| {
            let Some(b) = m.get_mut(&key) else { return };
            b.finished = Some(Instant::now());
            (b.state, b.message) = match &res {
                Ok(0) => ("done", format!("Already backed up \u{2014} {name}")),
                Ok(_) => ("done", format!("Backed up to {name}")),
                Err(e) => ("failed", format!("{e:#}")),
            };
            if res.is_ok() {
                b.done = b.total;
            }
        });
        match res {
            Ok(n) => {
                if n > 0 {
                    info!("[{}] backup: an alert is in {name} (\u{2601})", cam.name);
                }
                wake(); // (The place works.)
            }
            Err(e) => job.fail(format!("{e:#}")),
        }
    });
    Ok(())
}

/// Copy one alert, waiting for its video as long as it takes. How many files were sent.
async fn one(mgr: &Arc<Manager>, cfg: &Config, cam: &CameraConfig, id: &str, place: &str, key: &str, job: &crate::jobs::Job) -> Result<usize> {
    let from = Instant::now();
    let mut sent = 0;
    mark(&cfg.camera_dir(cam), place, "", &[by_hand(id)]);
    cloud::ready(&cfg.cloud).await;
    loop {
        // (The backup by itself has it just now.)
        let Some(_hold) = Hold::on(key) else {
            anyhow::ensure!(from.elapsed() < Duration::from_secs(3600), "it is still being copied");
            tokio::time::sleep(Duration::from_secs(1)).await;
            continue;
        };
        let going_on = mgr.camera(&cam.id).zip(mgr.event_stores().get(&cam.id).and_then(|s| s.get(id))).is_some_and(|(rt, e)| !over(&e, cam, rt.in_progress(&e), Local::now()));
        job.step(if going_on { "waiting for the end of the alert" } else { "its video" });
        let sending = Arc::new(Sending::default());
        let work = SENDING.scope(sending.clone(), async { if going_on { Ok(Copied::Later) } else { copy_alert(mgr, cfg, cam, id, place).await } });
        tokio::pin!(work);
        // Every quarter second while it runs: how far it has got.
        let mut tick = tokio::time::interval(Duration::from_millis(250));
        let got = loop {
            tokio::select! {
                r = &mut work => break r?,
                _ = tick.tick() => {
                    let (done, total) = (sending.sent(), sending.total.load(Ordering::Relaxed));
                    job.bytes(done, total);
                    with_ones(|m| if let Some(b) = m.get_mut(key) { (b.done, b.total, b.unknown) = (done, total, total == 0) });
                }
            }
        };
        match got {
            Copied::Whole(n) => return Ok(sent + n),
            Copied::Gone => bail!("this alert was deleted"),
            Copied::Later => {
                sent += (sending.sent() > 0) as usize;
                anyhow::ensure!(from.elapsed() < Duration::from_secs(3600), "its video never came");
                with_ones(|m| {
                    if let Some(b) = m.get_mut(key) {
                        b.unknown = true
                    }
                });
            }
        }
        drop(_hold);
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("nvr-backup-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("events")).unwrap();
        dir
    }

    /// An alert with its picture and clip, ended so many seconds ago.
    fn alert(id: &str, ended: i64, labels: &[&str]) -> Event {
        let end = Local::now() - CDuration::seconds(ended);
        let labels: Vec<_> = labels.iter().map(|l| json!({"label": l, "score": 0.9})).collect();
        let e = json!({"id": id, "camera": "front", "start": end - CDuration::seconds(30), "end": end, "labels": labels, "motion": true, "thumb": format!("{id}.jpg"), "clip": format!("{id}.mp4")});
        serde_json::from_value(e).unwrap()
    }

    fn text(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn each_place_has_its_own_list() {
        let dir = folder("places");
        let file = dir.join(LIST);
        mark(&dir, "google 1", "", &text(&["events/a.jpg", "+hd a"]));
        mark(&dir, "google 1", "", &text(&["events/a.jpg", "events/b.jpg"]));
        assert!(has_alert(&there(&dir, "google 1"), "a") && !has_alert(&there(&dir, "google 1"), "b"));
        assert!(there(&dir, "nas 2").lines.is_empty(), "another place has nothing yet");
        mark(&dir, "nas 2", "", &text(&["events/z.jpg"]));
        mark(&dir, "google 1", "", &text(&["+sd b"]));
        let want = "# google 1\nevents/a.jpg\n+hd a\nevents/b.jpg\n# nas 2\nevents/z.jpg\n# google 1\n+sd b\n";
        assert_eq!(std::fs::read_to_string(&file).unwrap(), want);
        assert_eq!((there(&dir, "google 1").lines.len(), there(&dir, "nas 2").lines.len()), (4, 1));
        // The camera's folder was moved: the list there was added to this one.
        crate::sync::append(&file, b"# nas 2\nevents/y.jpg\n").unwrap();
        assert_eq!(there(&dir, "nas 2").lines.len(), 2);
        mark(&dir, "google 1", "", &text(&["events/c.jpg"]));
        assert_eq!((there(&dir, "google 1").lines.len(), there(&dir, "nas 2").lines.len()), (5, 2), "under its own heading again");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 1.0.56 and before: the files alone. They are in the place used now, and nothing of what was done is sent again.
    #[test]
    fn a_list_of_an_older_version_is_taken_over() {
        let dir = folder("older");
        let (with_clip, picture, waiting) = ("ev-20261224-140210-123", "ev-20261225-100000-000", "ev-20261226-090000-000");
        let old = format!("events/{with_clip}.jpg\nevents/{with_clip}.mp4\nevents/{picture}-hd.jpg\nevents/{picture}-face0-0.jpg\nevents/{waiting}.jpg\nfront_1.mp4\n");
        std::fs::write(dir.join(LIST), &old).unwrap();
        // (This one's clip was still to be copied.)
        std::fs::write(dir.join("events").join(format!("{waiting}.mp4")), b"x").unwrap();
        let have = there(&dir, "google 1");
        assert!(has_alert(&have, with_clip) && has_alert(&have, picture) && !has_alert(&have, waiting));
        assert!(have.contains("front_1.mp4") && have.contains(&format!("events/{waiting}.jpg")));
        assert!(std::fs::read_to_string(dir.join(LIST)).unwrap().starts_with(&format!("# google 1\n{old}+hd ")));
        assert!(there(&dir, "nas 2").lines.is_empty(), "a place chosen later starts anew");
        assert_eq!(there(&dir, "google 1"), have);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn old_copies_are_told_by_their_names_and_forgotten() {
        let now = Local::now();
        let id = |days: i64| format!("ev-{}-123", (now - CDuration::days(days)).format("%Y%m%d-%H%M%S"));
        let rec = |days: i64| format!("front_{}Z.mp4", (now - CDuration::days(days)).with_timezone(&Utc).format("%Y-%m-%d_%H-%M-%S"));
        let (old, by, new) = (id(40), id(50), id(30));
        let lines = [
            format!("events/{old}.jpg"),
            format!("events/{old}-face0-0.jpg"),
            whole("hd", &old),
            format!("events/{by}.mp4"),
            whole("hd", &by),
            by_hand(&by),
            format!("events/{new}.mp4"),
            whole("sd", &new),
            rec(40),
            format!("timeline/{}", rec(41)),
            rec(30),
            // What can't be told, or leads out of the folder, stays.
            "events/holiday.jpg".to_string(),
            format!("../{}", rec(60)),
            format!("events/../../{old}.jpg"),
            format!("..\\{}", rec(60)),
        ];
        let dir = folder("clean");
        mark(&dir, "ftp a", "", &lines);
        mark(&dir, "ftp b", "", &lines[..3]);
        let have = there(&dir, "ftp a");
        let mut due = too_old(&have, 30, now);
        assert!(due[0].contains(&by), "the oldest first");
        due.retain(|l| !stays("clean-test", &have, l));
        due.sort();
        let mut want = vec![lines[0].clone(), lines[1].clone(), lines[2].clone(), lines[8].clone(), lines[9].clone()];
        want.sort();
        assert_eq!(due, want);
        forget(&dir, "ftp a", &due.into_iter().collect()).unwrap();
        for _ in 0..2 {
            let have = there(&dir, "ftp a");
            assert_eq!(have.lines.len(), lines.len() - 5);
            assert!(!has_alert(&have, &old) && has_alert(&have, &by) && has_alert(&have, &new));
            assert!(has_alert(&there(&dir, "ftp b"), &old), "another place has its own list");
            // (And once more as it is read from the disk.)
            LISTS.locked().as_mut().unwrap().remove(&dir);
        }
        // More goes on the end, under the right heading.
        mark(&dir, "ftp a", "", &text(&["events/x.jpg"]));
        LISTS.locked().as_mut().unwrap().remove(&dir);
        assert!(there(&dir, "ftp a").contains("events/x.jpg") && !there(&dir, "ftp b").contains("events/x.jpg"));
        // Each file is where it was put: the camera had another name then.
        mark(&dir, "ftp a", "Front Door", &text(&["events/y.jpg", "events/x.jpg"]));
        mark(&dir, "ftp a", "", &text(&["+hd y"]));
        mark(&dir, "ftp b", "Front Door", &text(&["events/y.jpg"]));
        mark(&dir, "ftp a", "Porch", &text(&["events/z.jpg"]));
        mark(&dir, "ftp a", "Porch", &text(&["events/z2.jpg"]));
        for _ in 0..2 {
            let have = there(&dir, "ftp a");
            let at = |l: &str| have.folder_of(l, "cam1").to_string();
            assert_eq!([at("events/x.jpg"), at("events/y.jpg"), at("events/z.jpg"), at("events/z2.jpg")], ["cam1", "Front Door", "Porch", "Porch"]);
            LISTS.locked().as_mut().unwrap().remove(&dir);
        }
        let written = std::fs::read_to_string(dir.join(LIST)).unwrap();
        assert!(written.ends_with("# ftp a\n@ Porch\nevents/z.jpg\nevents/z2.jpg\n"), "{written}");
        // An alert is in the folder of its day, and can be deleted there; those from before are in "events".
        let line = format!("events/{old}.mp4");
        mark(&dir, "nas", "Porch/2026-12-27", std::slice::from_ref(&line));
        let have = there(&dir, "nas");
        let at = have.folder_of(&line, "cam1");
        assert_eq!((at, name_in(at, &line)), ("Porch/2026-12-27", format!("{old}.mp4").as_str()));
        assert_eq!(name_in("Porch", &line), line);
        assert!(!stays("clean-test", &have, &line) && too_old(&have, 30, now) == [line.clone()]);
        mark(&dir, "nas 2", "Porch/../..", std::slice::from_ref(&line));
        assert!(stays("clean-test", &there(&dir, "nas 2"), &line), "never out of the backup's folder");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn it_begins_when_turned_on_or_sent_elsewhere() {
        let on = CloudConfig { enabled: true, remote: "ftp://nas/A".into(), ..Default::default() };
        let mut now = CloudConfig { enabled: false, ..on.clone() };
        begin(&CloudConfig::default(), &mut now);
        assert_eq!(now.since, None, "off");
        let off = now.clone();
        let mut now = on.clone();
        begin(&off, &mut now);
        let first = now.since.expect("turned on");
        // Other ticks: it goes on as it was.
        let was = now.clone();
        now.what = vec!["ai".into()];
        begin(&was, &mut now);
        assert_eq!(now.since, Some(first));
        // Another place; and off for a while.
        std::thread::sleep(Duration::from_millis(5));
        let was = now.clone();
        now.remote = "ftp://nas/B".into();
        begin(&was, &mut now);
        let second = now.since.unwrap();
        assert!(second > first);
        std::thread::sleep(Duration::from_millis(5));
        let (off, mut now) = (CloudConfig { enabled: false, ..now.clone() }, now);
        begin(&off, &mut now);
        assert!(now.since.unwrap() > second);
        // An account that is disconnected and connected again: nothing is lost in between.
        let was = CloudConfig { enabled: true, service: "google".into(), account: "a@b.c".into(), token: "t".into(), ..Default::default() };
        let mut now = was.clone();
        begin(&CloudConfig::default(), &mut now);
        let (since, was) = (now.since, now.clone());
        now.token.clear();
        begin(&was, &mut now);
        let was = now.clone();
        now.token = "another".into();
        begin(&was, &mut now);
        assert!(since.is_some() && now.since == since);
    }

    #[test]
    fn the_ticks_choose_the_alerts() {
        let mut cfg = Config::default();
        let root = folder("choose");
        cfg.storage.dir = root.clone();
        cfg.cloud.remote = "ftp://nas/A".into();
        for id in ["front", "back"] {
            cfg.cameras.push(CameraConfig { id: id.into(), name: id.into(), url: "x".into(), record_mode: crate::config::RecordMode::Events, ..Default::default() });
        }
        let stores: HashMap<String, Arc<EventStore>> = cfg.cameras.iter().map(|c| (c.id.clone(), Arc::new(EventStore::open(&cfg.camera_dir(c))))).collect();
        for e in [
            alert("person", 1000, &["person"]),
            alert("truck", 2000, &["truck"]),
            alert("motion", 3000, &[]),
            alert("kite", 4000, &["kite"]),
            alert("old", 90_000, &["person", "dog"]),
        ] {
            stores["front"].save_detected(e);
        }
        stores["back"].save_detected(alert("other camera", 1500, &["person"]));
        let place = cloud::place(&cfg.cloud).unwrap();
        let ids = |cfg: &Config| -> Vec<String> {
            let mut all = alerts_to_copy(cfg, &place, &stores, &HashMap::new(), Local::now());
            sort(&mut all, &Failures::new());
            all.iter().map(|i| i.key().split_once('/').unwrap().1.to_string()).collect()
        };
        assert_eq!(ids(&cfg), ["person", "other camera", "truck", "motion", "kite", "old"], "the newest first, whatever the camera");
        cfg.cloud.cameras = vec!["front".into()];
        cfg.cloud.what = vec!["ai".into()];
        assert_eq!(ids(&cfg), ["person", "truck", "kite", "old"]);
        cfg.cloud.kinds = vec!["vehicle".into(), "dog".into()];
        assert_eq!(ids(&cfg), ["truck", "old"], "a truck is a vehicle");
        cfg.cloud.kinds = vec!["other".into()];
        assert_eq!(ids(&cfg), ["kite"]);
        cfg.cloud.what = vec!["motion".into(), "recordings".into()];
        assert_eq!(ids(&cfg), ["motion"]);
        // From when it was turned on; or also what was there.
        (cfg.cloud.what, cfg.cloud.kinds) = (vec!["ai".into()], vec![]);
        cfg.cloud.since = Some(Utc::now() - CDuration::hours(1));
        assert_eq!(ids(&cfg), ["person", "truck"]);
        cfg.cloud.older = true;
        assert_eq!(ids(&cfg).len(), 4);
        // What wouldn't be kept there isn't copied.
        cfg.cloud.keep_days = 1;
        assert_eq!(ids(&cfg), ["person", "truck", "kite"]);
        cfg.cloud.keep_days = 2;
        assert_eq!(ids(&cfg).len(), 4);
        cfg.cloud.keep_days = 0;
        // What is there isn't copied again, but in another quality.
        mark(&cfg.camera_dir(&cfg.cameras[0]), &place, "", &text(&["+hd person", "events/person.jpg", "+hd old", "events/old.jpg"]));
        assert_eq!(ids(&cfg), ["truck", "kite"]);
        cfg.cloud.quality = vec!["hd".into(), "sd".into()];
        assert_eq!(ids(&cfg).len(), 4);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_oldest_go_to_make_room() {
        let (dir, now) = (folder("room"), Local::now());
        let id = |days: i64| format!("ev-{}-123", (now - CDuration::days(days)).format("%Y%m%d-%H%M%S"));
        let rec = format!("front_{}Z.mp4", (now - CDuration::days(4)).with_timezone(&Utc).format("%Y-%m-%d_%H-%M-%S"));
        let (a, b, by, c) = (id(5), id(3), id(9), id(1));
        let mut sizes = HashMap::new();
        for (i, files) in [(&a, vec![".mp4", "-sd.mp4"]), (&b, vec![".mp4"]), (&by, vec![".mp4"]), (&c, vec![".mp4"])] {
            let day = format!("Front/{}", &i[3..11]);
            for f in files {
                mark(&dir, "nas", &day, &[format!("events/{i}{f}")]);
                sizes.insert(format!("{day}/{i}{f}"), 100);
            }
            mark(&dir, "nas", "", &[whole("hd", i)]);
        }
        mark(&dir, "nas", "", &[by_hand(&by)]);
        mark(&dir, "nas", "Front", &[rec.clone(), "holiday.mp4".into()]);
        sizes.extend([(format!("Front/{rec}"), 50), ("Front/holiday.mp4".to_string(), 9999)]);
        let old = || may_go(&[("room-test".into(), dir.clone())], "nas", &sizes);
        assert_eq!(old().iter().map(|o| o.size).collect::<Vec<_>>(), [200, 50, 100, 100], "the oldest first, HD and SD together; not one backed up by hand");
        assert!(old()[0].lines.contains(&whole("hd", &a)));
        let need = |days: Option<i64>| Need { size: 10, at: days.map(|d| now - CDuration::days(d)), refused: false };
        let n = |need, least, goal| chosen(old(), need, least, goal).map(|v| v.len());
        assert_eq!([n(need(None), 1, 1), n(need(None), 201, 201), n(need(None), 201, 260)], [Some(1), Some(2), Some(3)]);
        assert_eq!(n(need(None), 451, 451), None, "what stays isn't enough");
        // For something of two days ago only older copies go; for one older than all of them none does.
        assert_eq!([n(need(Some(2)), 300, 1000), n(need(Some(2)), 400, 1000), n(need(Some(6)), 1, 1)], [Some(3), None, None]);

        // The limit, and a place that is full.
        let gb = 1u64 << 30;
        let mut c = CloudConfig { max_gb: 1, ..Default::default() };
        let mut r = Room { sizes: Some(HashMap::from([("x".into(), gb - 5)])), ..Default::default() };
        assert_eq!(too_much(&c, &r, need(None)), (5, 0));
        r.free = Some(cloud::LEAST_ROOM + 4);
        assert_eq!(too_much(&c, &r, need(None)), (5, 6));
        (c.max_gb, c.make_room) = (0, true);
        assert_eq!(too_much(&c, &r, need(None)), (0, 6));
        assert_eq!(too_much(&c, &r, Need { refused: true, ..need(None) }).1, 10 + cloud::LEAST_ROOM);
        // What went isn't copied again: at this place and with this limit, also after a restart.
        let at = now - CDuration::days(3);
        assert_eq!(kept_from(&c, "room nas", now), None);
        set_cut(&dir, &c, "room nas", at).unwrap();
        set_cut(&dir, &c, "room nas", at - CDuration::days(1)).unwrap();
        load_cut(&dir);
        assert_eq!(cut(&c, "room nas"), Some(at));
        assert_eq!(kept_from(&c, "room nas", now), Some(at + CDuration::seconds(1)));
        c.keep_days = 1;
        assert_eq!(kept_from(&c, "room nas", now), Some(now - CDuration::days(1)));
        assert_eq!(cut(&c, "another"), None);
        (c.max_gb, c.make_room) = (50, false);
        assert_eq!(cut(&c, "room nas"), None, "more room: older ones may go there again");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_alert_is_copied_when_it_is_over() {
        let cam = CameraConfig { id: "front".into(), record_mode: crate::config::RecordMode::SubPlusEvents, ..Default::default() };
        let now = Local::now();
        let e = alert("a", 40, &["person"]);
        assert!(over(&e, &cam, false, now) && !over(&e, &cam, true, now));
        assert!(!over(&alert("a", 5, &["person"]), &cam, false, now), "the recording after it is still being written");
        // Its clip comes a moment later; one that doesn't come isn't waited for for ever.
        let bare = |ended| Event { clip: None, ..alert("a", ended, &["person"]) };
        assert!(!over(&bare(40), &cam, false, now) && over(&bare(200), &cam, false, now));
        let no_clips = CameraConfig { record_mode: crate::config::RecordMode::Continuous, ..cam.clone() };
        assert!(over(&bare(40), &no_clips, false, now));
        let checked = |ended| Event { hd_checking: true, ..alert("a", ended, &["person"]) };
        assert!(!over(&checked(40), &cam, false, now) && over(&checked(700), &cam, false, now));
    }

    /// 24/7: only finished files, HD and SD as ticked, and of a camera that has no SD copy what it has.
    #[test]
    fn the_recordings_in_the_ticked_quality() {
        let root = folder("recordings");
        let mut cfg = Config::default();
        cfg.storage.dir = root.clone();
        cfg.cloud.what = vec!["recordings".into()];
        let now = Local::now();
        let record = |dir: &Path, id: &str, ended: i64| {
            std::fs::create_dir_all(dir).unwrap();
            let end = (now - CDuration::minutes(ended)).with_timezone(&Utc);
            let f = dir.join(format!("{id}_{}Z.mp4", (end - CDuration::minutes(5)).format("%Y-%m-%d_%H-%M-%S")));
            std::fs::write(&f, b"x").unwrap();
            std::fs::File::options().write(true).open(&f).unwrap().set_modified(end.into()).unwrap();
        };
        for (id, mode) in [("hd", crate::config::RecordMode::Continuous), ("sd", crate::config::RecordMode::ContinuousSub), ("bare", crate::config::RecordMode::Continuous)] {
            let cam = CameraConfig { id: id.into(), name: id.into(), url: "x".into(), record_mode: mode, ..Default::default() };
            let dir = cfg.camera_dir(&cam);
            for ended in [2, 7, 12] {
                record(&dir, id, ended);
                if id == "hd" {
                    record(&dir.join("timeline"), id, ended);
                }
            }
            cfg.cameras.push(cam);
        }
        let of = |cfg: &Config| {
            let all = recordings_to_copy(cfg, "nas", now);
            let n =
                |cam: &str, light: bool| all.iter().filter(|i| i.camera == cam && matches!(&i.what, What::Recording { rel, .. } if rel.starts_with("timeline/") == light)).count();
            [n("hd", false), n("hd", true), n("sd", false), n("bare", false)]
        };
        assert_eq!(of(&cfg), [2, 0, 2, 2], "not the newest: it may still be written to");
        cfg.cloud.quality = vec!["sd".into()];
        assert_eq!(of(&cfg), [0, 2, 2, 2]);
        cfg.cloud.quality = vec!["hd".into(), "sd".into()];
        assert_eq!(of(&cfg), [2, 2, 2, 2]);
        cfg.cloud.since = Some((now - CDuration::minutes(10)).with_timezone(&Utc));
        assert_eq!(of(&cfg), [1, 1, 1, 1], "since it was turned on");
        cfg.cloud.cameras = vec!["sd".into()];
        assert_eq!(of(&cfg), [0, 0, 1, 0]);
        cfg.cloud.what = vec!["ai".into()];
        assert_eq!(of(&cfg), [0, 0, 0, 0]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_file_alone_or_the_place() {
        let no = || anyhow::anyhow!("no answer");
        let mut w = Worker::new(Kind::Alerts, 0);
        // One fails and the next one gets there, again and again: it is the file. In the end it is left.
        for n in 1..=TRIES {
            w.failed("a", "front/a", no());
            assert_eq!(w.in_a_row, 1);
            w.worked("NAS");
            assert_eq!(w.failures["front/a"], (n, n));
            assert!(w.later["front/a"] > Instant::now() + Duration::from_secs(100), "not at once again");
        }
        // The NAS is off for days: nothing is given up because of that, however often it is tried.
        for _ in 0..50 {
            for key in ["front/b", "front/c"] {
                w.failed(key, key, no());
            }
            assert!(w.in_a_row >= 2);
            w.rest();
        }
        let wait = w.rest_until.unwrap() - Instant::now();
        assert!(wait > Duration::from_secs(1700) && wait <= Duration::from_secs(1800), "{wait:?}");
        w.worked("NAS");
        assert_eq!((w.failures["front/b"].1, w.failures["front/c"].1), (0, 0));
        assert!(w.rest_until.is_none() && w.in_a_row == 0);
        // Only one is waiting, and it fails: it may be either. It isn't given up while nothing else gets there.
        for _ in 0..20 {
            w.failed("d", "front/d", no());
            w.rest();
        }
        assert_eq!((w.in_a_row, w.failures["front/d"].1), (1, 0));
        // It can't be read: that is no reason to leave the place alone.
        let mut w = Worker::new(Kind::Alerts, 0);
        w.failed("e", "front/e", Broken("can't be read".into()).into());
        assert_eq!((w.in_a_row, w.failures["front/e"]), (0, (1, 1)));
        // What failed goes behind the others.
        let item = |id: &str, ago| Item { camera: "front".into(), what: What::Alert { id: id.into() }, at: Local::now() - CDuration::seconds(ago) };
        let mut all = [item("f", 30), item("e", 10), item("g", 20)];
        sort(&mut all, &w.failures);
        assert_eq!(all.iter().map(Item::key).collect::<Vec<_>>(), ["front/g", "front/f", "front/e"]);
    }

    #[test]
    fn alert_ids_stay_in_the_events_folder() {
        assert!(event_id_ok("ev-20261224-140210-123"));
        for bad in ["", "../config", "a/b", "a\\b", ".hidden", "x:y"] {
            assert!(!event_id_ok(bad), "{bad}");
        }
        assert_eq!(alert_of("ev-20261224-140210-123-hd.jpg"), "ev-20261224-140210-123");
        assert_eq!(alert_of("ev-20261224-140210-123.mp4"), "ev-20261224-140210-123");
    }
}
