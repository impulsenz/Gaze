//! AI boxes: each box followed from one AI look to the next (Live), and kept
//! with the moment of its picture so recorded video can show them too
//! (Recordings → ▢ AI boxes).
//!
//! **Following** (`Tracker`, one per camera): the boxes of each look — what
//! Live draws, see `Detector::live_boxes` — are matched with the things
//! followed so far: the same kind, overlapping where the thing was heading,
//! or else the nearest. So each thing keeps its number while it moves, and
//! two people (or cars) walking past each other keep their own boxes instead
//! of swapping them. How fast each one moves is measured over about the last
//! second, so the page can move a box on to where the thing is by the time
//! the picture shows it: the AI looks at pictures about a second old
//! (`ANALYSIS_DELAY` in detect.rs, plus the look itself; about half that while
//! the live boxes are watched, `ANALYSIS_DELAY_WATCHED`). A thing that one
//! look misses keeps its box for a moment.
//!
//! **The log**: every look's boxes, with the moment of the picture they were
//! found in, so playback draws them over the recording as Live does. None of
//! the other logs could: the heat map adds looks up into an hourly grid, an
//! alert keeps only its picture's boxes, and the floor plan's walks
//! (tracks.rs) are people only and off unless switched on. Kept in
//! `nvr-data/boxes/<camera>/<UTC day>/<UTC hour>.jsonl`, one line per look:
//! `[ms, [[number, "kind", score, x, y, w, h], …]]` (score and box in
//! thousandths), at most 5 looks a second while the same things are in view,
//! and an empty list where the boxes end. It goes with the footage: every
//! hour, days before a camera's oldest recording or alert are deleted, and
//! "Delete all footage" takes all of it.
//!
//! Recording, detection and alerts never read any of it. Lines wait in memory
//! and are written every few seconds: a failure drops lines, never delays a
//! look.

use crate::ai::Detection;
use crate::clock::{DateTime, NaiveDate, Utc};
use crate::sync::MutexExt;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

/// A thing no look has found for this long (ms) loses its number.
const FORGET_MS: i64 = 2000;
/// …and its box stays on the picture this long after the last look that found it.
const SHOW_MS: i64 = 700;
/// Speed is measured over about this much of the past (ms).
const SPEED_SPAN_MS: i64 = 1000;
/// The fastest believable speed (picture widths or heights a second): a jump
/// faster than this is the box changing shape, not the thing moving.
const MAX_SPEED: f32 = 2.0;
/// Slower than this (picture widths a second) is the box wobbling from look
/// to look, not moving: taken off every speed, so still things stay still.
const WOBBLE: f32 = 0.015;

/// One box of one look, as the page gets it.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Tracked {
    /// The thing's number: the same from look to look while it is followed.
    pub id: u32,
    pub label: String,
    pub score: f32,
    /// Where it was at `t` (fractions of the picture; x, y = top-left).
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// How fast it moves (picture widths and heights a second).
    pub vx: f32,
    pub vy: f32,
    /// The moment of the picture it was found in (ms since 1970).
    pub t: i64,
}

/// A box as Live gets it: as found, with how old its picture is (ms) when
/// it is sent (the page's clock may differ from GAZE's).
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Aged {
    #[serde(flatten)]
    pub b: Tracked,
    pub age: i64,
}

impl Tracked {
    /// Where the box would be at `t` (ms), moving on as it was.
    fn at(&self, t: i64) -> Detection {
        let s = (t - self.t) as f32 / 1000.0;
        Detection { label: String::new(), score: 0.0, x: self.x + self.vx * s, y: self.y + self.vy * s, w: self.w, h: self.h }
    }
}

struct Followed {
    now: Tracked,
    /// The middle of its box at recent looks: (ms, x, y).
    path: VecDeque<(i64, f32, f32)>,
}

/// One camera's boxes, followed from look to look.
#[derive(Default)]
pub struct Tracker {
    next: u32,
    known: Vec<Followed>,
}

/// Speed over the path (picture widths and heights a second): from its
/// oldest point to its newest, trusted less while the path is short, less
/// the wobble, and no faster than believable.
fn speed(path: &VecDeque<(i64, f32, f32)>) -> (f32, f32) {
    let (Some(a), Some(b)) = (path.front(), path.back()) else { return (0.0, 0.0) };
    let dt = (b.0 - a.0) as f32 / 1000.0;
    if dt < 0.15 {
        return (0.0, 0.0);
    }
    let trust = (dt * 1000.0 / SPEED_SPAN_MS as f32).min(1.0);
    let (vx, vy) = ((b.1 - a.1) / dt * trust, (b.2 - a.2) / dt * trust);
    let v = vx.hypot(vy);
    if !v.is_finite() || v <= WOBBLE {
        return (0.0, 0.0);
    }
    let k = (v - WOBBLE).min(MAX_SPEED) / v;
    (vx * k, vy * k)
}

impl Tracker {
    /// One look's boxes, found in the picture of moment `t` (ms): each takes
    /// the number of the thing it continues, or a new one. Gives the boxes to
    /// show: these, and things this look missed that were found a moment ago
    /// (with the moment they were found).
    pub fn update(&mut self, t: i64, found: &[Detection]) -> Vec<Tracked> {
        // Not seen for a while, or from "the future" (the clock was put back): forgotten.
        self.known.retain(|k| t - k.now.t <= FORGET_MS && k.now.t <= t);
        // Every pair that could be the same thing, best first: overlapping
        // where the thing was heading (the more the better), then near it.
        let mut pairs: Vec<(f32, usize, usize)> = Vec::new();
        for (i, k) in self.known.iter().enumerate() {
            let was = k.now.at(t);
            let kind = crate::ai::canon(&k.now.label);
            for (j, d) in found.iter().enumerate() {
                if crate::ai::canon(&d.label) != kind {
                    continue;
                }
                let overlap = crate::ai::iou(&was, d);
                let size = (((was.w * was.h).max(0.0)).sqrt() + ((d.w * d.h).max(0.0)).sqrt()) / 2.0;
                let dist = (was.x + was.w / 2.0 - d.x - d.w / 2.0).hypot(was.y + was.h / 2.0 - d.y - d.h / 2.0) / size.max(1e-3);
                let fit = if overlap > 0.05 {
                    1.0 + overlap
                } else if dist < 1.5 {
                    1.0 - dist / 1.5
                } else {
                    continue;
                };
                pairs.push((fit, i, j));
            }
        }
        pairs.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut used = vec![false; self.known.len()];
        let mut continues: Vec<Option<usize>> = vec![None; found.len()];
        for (_, i, j) in pairs {
            if !used[i] && continues[j].is_none() {
                used[i] = true;
                continues[j] = Some(i);
            }
        }
        for (d, of) in found.iter().zip(continues) {
            let mid = (d.x + d.w / 2.0, d.y + d.h / 2.0);
            let id = match of {
                Some(i) => self.known[i].now.id,
                None => {
                    self.next = self.next.wrapping_add(1);
                    self.known.push(Followed {
                        now: Tracked { id: self.next, label: String::new(), score: 0.0, x: 0.0, y: 0.0, w: 0.0, h: 0.0, vx: 0.0, vy: 0.0, t },
                        path: VecDeque::new(),
                    });
                    self.next
                }
            };
            let Some(k) = self.known.iter_mut().find(|k| k.now.id == id) else { continue };
            k.path.push_back((t, mid.0, mid.1));
            // Keep the newest point at least the span old (a second's worth of path).
            while k.path.len() > 2 && k.path.get(1).is_some_and(|p| t - p.0 >= SPEED_SPAN_MS) {
                k.path.pop_front();
            }
            let (vx, vy) = speed(&k.path);
            k.now = Tracked { id, label: d.label.clone(), score: d.score, x: d.x, y: d.y, w: d.w, h: d.h, vx, vy, t };
        }
        self.known.iter().filter(|k| t - k.now.t <= SHOW_MS).map(|k| k.now.clone()).collect()
    }
}

// ---------- the log ----------

/// Looks are written at most this often (ms) while the same things are in view.
const LOG_EVERY_MS: i64 = 200;
/// Lines held for one camera while writing fails (about 10 minutes of looks).
const MAX_WAITING: usize = 3000;
/// The most one question may ask for (ms): a quarter of an hour.
pub const MAX_SPAN_MS: i64 = 15 * 60_000;

/// Lines waiting to be written: camera → (ms, line).
type Waiting = HashMap<String, Vec<(i64, String)>>;
/// The last look logged for each camera: camera → (ms, numbers of its boxes).
type Logged = HashMap<String, (i64, Vec<u32>)>;
static WAITING: LazyLock<Mutex<Waiting>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static LAST: LazyLock<Mutex<Logged>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// One look as read back: (ms, boxes as (number, kind, score, x, y, w, h), in thousandths).
pub type Look = (i64, Vec<(u32, String, u16, u16, u16, u16, u16)>);

/// Note one look of `cam` (the picture of moment `t`) with the boxes it
/// found: those of `boxes` (`Tracker::update`) found at `t`.
pub fn log(cam: &str, t: i64, boxes: &[Tracked]) {
    let seen: Vec<&Tracked> = boxes.iter().filter(|b| b.t == t).collect();
    let ids: Vec<u32> = seen.iter().map(|b| b.id).collect();
    {
        let mut last = LAST.locked();
        let skip = match last.get(cam) {
            // Nothing there, as before: nothing to note.
            None => ids.is_empty(),
            Some((at, before)) => t <= *at || (ids.is_empty() && before.is_empty()) || (*before == ids && t - at < LOG_EVERY_MS),
        };
        if skip {
            return;
        }
        last.insert(cam.to_string(), (t, ids));
    }
    let k = |v: f32| (v.clamp(0.0, 1.0) * 1000.0).round() as u16;
    let list: Vec<serde_json::Value> = seen.iter().map(|b| serde_json::json!([b.id, b.label, k(b.score), k(b.x), k(b.y), k(b.w), k(b.h)])).collect();
    let line = serde_json::json!([t, list]).to_string();
    let mut waiting = WAITING.locked();
    let q = waiting.entry(cam.to_string()).or_default();
    if q.len() < MAX_WAITING {
        q.push((t, line));
    }
}

fn cam_dir(data: &Path, cam: &str) -> Option<PathBuf> {
    crate::storage::valid_folder(cam).then(|| data.join("boxes").join(cam))
}

fn hour_file(dir: &Path, t: i64) -> Option<PathBuf> {
    let d = DateTime::<Utc>::from_timestamp_millis(t)?;
    Some(dir.join(d.format("%Y-%m-%d").to_string()).join(format!("{}.jsonl", d.format("%H"))))
}

/// Add lines to a file, on a line of their own even after a line cut short
/// (GAZE stopped while writing).
fn append(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::{Read, Seek, SeekFrom, Write};
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut f = std::fs::OpenOptions::new().create(true).read(true).append(true).open(path)?;
    let mut torn = false;
    if f.metadata()?.len() > 0 {
        let mut b = [0u8; 1];
        f.seek(SeekFrom::End(-1))?;
        f.read_exact(&mut b)?;
        torn = b[0] != b'\n';
    }
    if torn {
        f.write_all(b"\n")?;
    }
    f.write_all(text.as_bytes())
}

/// Write the lines waiting (every few seconds).
pub fn flush(data: &Path) {
    let taken = std::mem::take(&mut *WAITING.locked());
    for (cam, lines) in taken {
        let Some(dir) = cam_dir(data, &cam) else { continue };
        let mut by_file: BTreeMap<PathBuf, String> = BTreeMap::new();
        for (t, line) in lines {
            if let Some(p) = hour_file(&dir, t) {
                let s = by_file.entry(p).or_default();
                s.push_str(&line);
                s.push('\n');
            }
        }
        for (p, text) in by_file {
            if let Err(e) = append(&p, &text) {
                tracing::debug!("AI boxes: couldn't write {}: {e}", p.display());
            }
        }
    }
}

/// The looks logged for `cam` from `from` to `to` (ms), oldest first,
/// those not written yet included.
pub fn read(data: &Path, cam: &str, from: i64, to: i64) -> Vec<Look> {
    let mut out: Vec<Look> = Vec::new();
    let Some(dir) = cam_dir(data, cam) else { return out };
    let to = to.min(from.saturating_add(MAX_SPAN_MS));
    let mut hour = from.div_euclid(3_600_000);
    while hour <= to.div_euclid(3_600_000) {
        if let Some(p) = hour_file(&dir, hour * 3_600_000)
            && let Ok(text) = std::fs::read_to_string(&p)
        {
            out.extend(text.lines().filter_map(|l| serde_json::from_str::<Look>(l).ok()).filter(|l| l.0 >= from && l.0 <= to));
        }
        hour += 1;
    }
    if let Some(q) = WAITING.locked().get(cam) {
        out.extend(q.iter().filter(|(t, _)| *t >= from && *t <= to).filter_map(|(_, l)| serde_json::from_str::<Look>(l).ok()));
    }
    out.sort_by_key(|l| l.0);
    out.dedup_by_key(|l| l.0);
    out
}

/// Delete the log's days before each camera's footage: `keep_from` gives,
/// for each camera, the moment of its oldest recording or alert (`i64::MIN`:
/// keep all of it); a camera not in it (no footage, or removed) keeps only
/// the last day.
pub fn tidy(data: &Path, keep_from: &HashMap<String, i64>, now: i64) -> usize {
    let mut gone = 0;
    let Ok(cams) = std::fs::read_dir(data.join("boxes")) else { return 0 };
    for c in cams.flatten() {
        let name = c.file_name().to_string_lossy().to_string();
        let from = keep_from.get(&name).copied().unwrap_or(now - 86_400_000);
        let Some(cut) = DateTime::<Utc>::from_timestamp_millis(from).map(|d| d.date_naive()) else { continue };
        let Ok(days) = std::fs::read_dir(c.path()) else { continue };
        for d in days.flatten() {
            let day = d.file_name().to_str().and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok());
            if day.is_some_and(|day| day < cut) && std::fs::remove_dir_all(d.path()).is_ok() {
                gone += 1;
            }
        }
    }
    gone
}

/// Forget the whole log: what is waiting and every file (Delete all footage).
pub fn clear_all(data: &Path) -> usize {
    WAITING.locked().clear();
    LAST.locked().clear();
    let n = std::fs::read_dir(data.join("boxes")).map(|rd| rd.flatten().count()).unwrap_or(0);
    let _ = std::fs::remove_dir_all(data.join("boxes"));
    n
}

/// Write the log every few seconds, and delete what has no footage left every hour.
pub async fn run(mgr: std::sync::Arc<crate::manager::Manager>) {
    let mut n = 0u32;
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        n = n.wrapping_add(1);
        let m = mgr.clone();
        let _ = tokio::task::spawn_blocking(move || {
            flush(&m.data_dir);
            if n % 720 == 1 {
                // A camera in the settings that isn't running (switched off) keeps its log as
                // it is: its footage is still there, and nothing is known of it until it runs.
                let mut keep_from: HashMap<String, i64> = m.config().cameras.iter().map(|c| (c.id.clone(), i64::MIN)).collect();
                for rt in m.cameras() {
                    keep_from.remove(&rt.cfg.id);
                    let rec = crate::library::recordings_all(&rt).last().map(|r| r.start.timestamp_millis());
                    let alert = rt.events.oldest_start().map(|t| t.timestamp_millis());
                    if let Some(t) = [rec, alert].into_iter().flatten().min() {
                        keep_from.insert(rt.cfg.id.clone(), t);
                    }
                }
                let gone = tidy(&m.data_dir, &keep_from, crate::clock::Local::now().timestamp_millis());
                if gone > 0 {
                    tracing::debug!("AI boxes: {gone} day(s) older than the footage deleted");
                }
            }
        })
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn det(label: &str, x: f32, y: f32) -> Detection {
        Detection { label: label.into(), score: 0.9, x, y, w: 0.1, h: 0.3 }
    }

    #[test]
    fn two_of_a_kind_walking_past_each_other_keep_their_own_numbers() {
        let mut tr = Tracker::default();
        // Two people walking towards and past each other (level at the 8th look),
        // 4 looks a second; the AI lists them in any order.
        let (mut ids_a, mut ids_b) = (Vec::new(), Vec::new());
        for i in 0..14 {
            let t = 1_000_000 + i * 250;
            let a = det("person", 0.1 + 0.05 * i as f32, 0.4);
            let b = det("person", 0.8 - 0.05 * i as f32, 0.42);
            let found = if i % 2 == 0 { vec![a.clone(), b.clone()] } else { vec![b.clone(), a.clone()] };
            let out = tr.update(t, &found);
            assert_eq!(out.len(), 2);
            ids_a.push(out.iter().find(|o| o.x == a.x && o.y == a.y).unwrap().id);
            ids_b.push(out.iter().find(|o| o.x == b.x && o.y == b.y).unwrap().id);
        }
        assert!(ids_a.iter().all(|&i| i == ids_a[0]), "{ids_a:?}");
        assert!(ids_b.iter().all(|&i| i == ids_b[0]), "{ids_b:?}");
        assert_ne!(ids_a[0], ids_b[0]);
    }

    #[test]
    fn speed_is_measured_and_still_things_stay_still() {
        let mut tr = Tracker::default();
        let mut last = Vec::new();
        for i in 0..9 {
            // 0.2 picture widths a second to the right; a parked car wobbling by a hair.
            let wobble = if i % 2 == 0 { 0.002 } else { -0.002 };
            last = tr.update(i * 250, &[det("person", 0.1 + 0.05 * i as f32, 0.4), det("car", 0.6 + wobble, 0.6 + wobble)]);
        }
        let p = last.iter().find(|b| b.label == "person").unwrap();
        assert!((p.vx - (0.2 - WOBBLE)).abs() < 0.01 && p.vy.abs() < 0.01, "{p:?}");
        let c = last.iter().find(|b| b.label == "car").unwrap();
        assert_eq!((c.vx, c.vy), (0.0, 0.0));
        // A new thing has no speed yet.
        let out = tr.update(9 * 250, &[det("person", 0.55, 0.4), det("car", 0.6, 0.6), det("dog", 0.3, 0.8)]);
        let d = out.iter().find(|b| b.label == "dog").unwrap();
        assert_eq!((d.vx, d.vy, d.id), (0.0, 0.0, 3));
    }

    #[test]
    fn a_missed_look_keeps_the_box_for_a_moment_and_the_number_a_little_longer() {
        let mut tr = Tracker::default();
        let first = tr.update(0, &[det("person", 0.2, 0.4)]);
        // Missed by the next look: still shown (as found at 0).
        let out = tr.update(300, &[]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].t, 0);
        // Gone from the picture after SHOW_MS…
        assert!(tr.update(SHOW_MS + 100, &[]).is_empty());
        // …but found again within FORGET_MS: the same number.
        let again = tr.update(1500, &[det("person", 0.22, 0.4)]);
        assert_eq!(again[0].id, first[0].id);
        // Away longer than FORGET_MS: a new number.
        let later = tr.update(1500 + FORGET_MS + 1, &[det("person", 0.22, 0.4)]);
        assert_ne!(later[0].id, first[0].id);
        // Another kind at the same spot is another thing; vehicle kinds are one kind.
        let mut tr = Tracker::default();
        let a = tr.update(0, &[det("car", 0.2, 0.4)])[0].id;
        let b = tr.update(250, &[det("truck", 0.21, 0.4)]);
        assert_eq!(b[0].id, a);
        let c = tr.update(500, &[det("dog", 0.21, 0.4)]);
        assert_ne!(c.iter().find(|x| x.label == "dog").unwrap().id, a);
    }

    #[test]
    fn the_log_keeps_looks_written_and_waiting_and_goes_with_the_footage() {
        let dir = std::env::temp_dir().join(format!("gaze-boxes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cam = "boxes-test-cam";
        let mut tr = Tracker::default();
        let t0 = 1_765_530_000_000i64; // 2025-12-12 09:00:00 UTC
        // Nothing seen: nothing noted.
        log(cam, t0 - 1000, &tr.update(t0 - 1000, &[]));
        // A person for 2 s at 10 looks a second: at most 5 a second are noted.
        for i in 0..20 {
            let t = t0 + i * 100;
            log(cam, t, &tr.update(t, &[det("person", 0.1 + 0.01 * i as f32, 0.4)]));
        }
        // Then nothing: one empty look marks the end, and only one.
        log(cam, t0 + 2000, &tr.update(t0 + 2000, &[]));
        log(cam, t0 + 2100, &tr.update(t0 + 2100, &[]));
        let waiting = read(&dir, cam, t0 - 5000, t0 + 5000);
        assert_eq!(waiting.len(), 11, "{waiting:?}");
        assert_eq!(waiting[0].1[0].1, "person");
        assert_eq!(waiting[0].1[0].3, 100);
        assert!(waiting.last().unwrap().1.is_empty());
        // Written: the same read back, from the hour's file.
        flush(&dir);
        assert!(WAITING.locked().get(cam).is_none());
        let file = dir.join("boxes").join(cam).join("2025-12-12").join("09.jsonl");
        assert!(file.exists());
        assert_eq!(read(&dir, cam, t0 - 5000, t0 + 5000), waiting);
        // Only the time asked for.
        assert_eq!(read(&dir, cam, t0 + 150, t0 + 1050).len(), 5);
        // A line cut short (GAZE stopped while writing) loses only itself.
        std::fs::OpenOptions::new().append(true).open(&file).and_then(|mut f| std::io::Write::write_all(&mut f, b"[1765530003000,[[9,\"per")).unwrap();
        log(cam, t0 + 3500, &tr.update(t0 + 3500, &[det("dog", 0.5, 0.5)]));
        flush(&dir);
        let all = read(&dir, cam, t0 - 5000, t0 + 5000);
        assert_eq!(all.len(), 12);
        assert_eq!(all.last().unwrap().1[0].1, "dog");
        // A camera name that isn't one safe folder is never used.
        log("../x", t0, &[Tracked { id: 1, label: "person".into(), score: 0.9, x: 0.0, y: 0.0, w: 0.1, h: 0.1, vx: 0.0, vy: 0.0, t: t0 }]);
        flush(&dir);
        assert!(!dir.join("x").exists() && !dir.join("boxes").join("..").join("x").exists());
        assert!(read(&dir, "../x", t0 - 5000, t0 + 5000).is_empty());
        // Tidy: days before the camera's oldest footage go, the rest stay; a camera without footage keeps a day.
        std::fs::create_dir_all(dir.join("boxes").join(cam).join("2025-12-10")).unwrap();
        std::fs::create_dir_all(dir.join("boxes").join("gone-cam").join("2025-12-01")).unwrap();
        std::fs::create_dir_all(dir.join("boxes").join("off-cam").join("2025-12-01")).unwrap();
        let keep = HashMap::from([(cam.to_string(), t0 - 86_400_000), ("off-cam".to_string(), i64::MIN)]);
        assert_eq!(tidy(&dir, &keep, t0), 2);
        assert!(file.exists());
        assert!(!dir.join("boxes").join(cam).join("2025-12-10").exists());
        // A camera that is switched off keeps all of it.
        assert!(dir.join("boxes").join("off-cam").join("2025-12-01").exists());
        // Delete all footage: all of it.
        assert!(clear_all(&dir) >= 1);
        assert!(!dir.join("boxes").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
