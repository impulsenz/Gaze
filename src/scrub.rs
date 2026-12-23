//! Time-lapse previews for scrubbing the timeline (what shows while you drag
//! along it, and the blue line under each camera).
//!
//! The pictures are kept **per camera and per clock hour on a fixed grid**:
//! hour `h` (a multiple of 3 600 000 ms) holds slot `n` = the picture nearest
//! `h + n × interval`. Nothing depends on which recording file a moment is in,
//! so the page needs one lookup per moment (`Meta::nearest`) and the server has
//! one job: fill the grid. Pictures come from two places:
//!
//! 1. **As it records**: motion detection keeps a small picture every
//!    interval (`picturelog`); every 15 s they are put into the current hour.
//! 2. **Older footage** (before this existed, or while GAZE was off): one
//!    recording at a time, newest first, only while the computer is quiet,
//!    read from the file by ffmpeg and put into the same grid.
//!
//! Files: `<camera>/.scrub/<h>.json` (a [`Meta`]: which slots hold a picture,
//! a version for each page) and `<h>-<n>.jpg`: pages of 10 × 10 pictures. A
//! page is written under a temporary name and moved into place; the meta last,
//! so a page is only ever announced once it is complete. Recording never
//! depends on any of this.

use crate::manager::{CameraRuntime, Manager};
use crate::storage::Recording;
use crate::sync::MutexExt;
use anyhow::{Context, Result};
use chrono::Local;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const HOUR_MS: i64 = 3_600_000;
/// Pictures per row, and per page, of a page.
pub const COLS: u32 = 10;
pub const PER_PAGE: u32 = 100;

/// What an hour holds (also what the page is told).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Meta {
    /// Start of the hour, ms since 1970.
    pub h: i64,
    /// Seconds between pictures.
    pub interval: u32,
    pub tw: u32,
    pub th: u32,
    pub slots: u32,
    pub pages: u32,
    /// The recording's own picture shape (width ÷ height).
    pub aspect: f64,
    /// Slots that hold a picture, as inclusive ranges.
    pub have: Vec<[u32; 2]>,
    /// Version of each page (changes when the page is written again).
    pub pv: Vec<u64>,
}

impl Meta {
    fn new(h: i64, interval: u32, tile: (u32, u32), aspect: f64) -> Meta {
        let slots = (3600 / interval.max(1)).max(1);
        Meta { h, interval, tw: tile.0, th: tile.1, slots, pages: slots.div_ceil(PER_PAGE), aspect, have: Vec::new(), pv: vec![0; slots.div_ceil(PER_PAGE) as usize] }
    }

    /// The slot a moment falls in.
    pub fn slot_of(&self, ms: i64) -> u32 {
        (((ms - self.h).max(0) / (self.interval as i64 * 1000)) as u32).min(self.slots - 1)
    }

    pub fn has(&self, slot: u32) -> bool {
        let i = self.have.partition_point(|r| r[1] < slot);
        self.have.get(i).is_some_and(|r| r[0] <= slot)
    }

    /// The slot holding a picture nearest to `slot` (None: the hour is empty).
    pub fn nearest(&self, slot: u32) -> Option<u32> {
        let i = self.have.partition_point(|r| r[1] < slot);
        let after = self.have.get(i).map(|r| r[0].max(slot));
        let before = i.checked_sub(1).and_then(|j| self.have.get(j)).map(|r| r[1]);
        match (before, after) {
            (Some(b), Some(a)) => Some(if slot - b <= a.saturating_sub(slot) { b } else { a }),
            (b, a) => b.or(a),
        }
    }

    fn set_have(&mut self, tiles: &[Option<Arc<Vec<u8>>>]) {
        self.have.clear();
        for (i, t) in tiles.iter().enumerate() {
            if t.is_none() {
                continue;
            }
            let i = i as u32;
            match self.have.last_mut() {
                Some(r) if r[1] + 1 == i => r[1] = i,
                _ => self.have.push([i, i]),
            }
        }
    }

    #[cfg(test)]
    pub fn count(&self) -> u32 {
        self.have.iter().map(|r| r[1] - r[0] + 1).sum()
    }
}

/// Forget what was read from disk (after the pictures were removed).
pub fn forget() {
    METAS.locked().take();
    OPENS.locked().take();
}

pub fn hour_of(ms: i64) -> i64 {
    ms.div_euclid(HOUR_MS) * HOUR_MS
}

pub fn dir(camera_dir: &Path) -> PathBuf {
    camera_dir.join(".scrub")
}
fn meta_path(camera_dir: &Path, h: i64) -> PathBuf {
    dir(camera_dir).join(format!("{h}.json"))
}
pub fn page_path(camera_dir: &Path, h: i64, n: u32) -> PathBuf {
    dir(camera_dir).join(format!("{h}-{n}.jpg"))
}

// ---------- what the page asks: the hours that exist ----------

/// Hours already read (a camera's id and the hour), `None` for one found empty a moment ago.
type MetaCache = HashMap<(String, i64), (Instant, Option<Arc<Meta>>)>;
static METAS: Mutex<Option<MetaCache>> = Mutex::new(None);

fn cache_put(camera: &str, m: &Meta) {
    METAS.locked().get_or_insert_with(HashMap::new).insert((camera.to_string(), m.h), (Instant::now(), Some(Arc::new(m.clone()))));
}

/// One hour's meta (remembered: the page asks every few seconds).
pub fn meta(camera: &str, camera_dir: &Path, h: i64) -> Option<Arc<Meta>> {
    let key = (camera.to_string(), h);
    if let Some((at, m)) = METAS.locked().as_ref().and_then(|c| c.get(&key)).cloned()
        && (m.is_some() || at.elapsed() < Duration::from_secs(20))
    {
        return m;
    }
    let m = std::fs::read(meta_path(camera_dir, h)).ok().and_then(|b| serde_json::from_slice::<Meta>(&b).ok()).filter(|m| m.interval > 0 && m.slots > 0).map(Arc::new);
    let mut c = METAS.locked();
    let c = c.get_or_insert_with(HashMap::new);
    if c.len() > 20_000 {
        c.retain(|_, (t, _)| t.elapsed() < Duration::from_secs(60));
    }
    c.insert(key, (Instant::now(), m.clone()));
    m
}

/// The hours from `from` to `to` (ms) that hold pictures, oldest first.
pub fn list(camera: &str, camera_dir: &Path, from: i64, to: i64) -> Vec<Arc<Meta>> {
    let (a, b) = (hour_of(from), hour_of(to.min(from + 62 * 24 * HOUR_MS)));
    (0..=((b - a) / HOUR_MS)).filter_map(|i| meta(camera, camera_dir, a + i * HOUR_MS)).filter(|m| !m.have.is_empty()).collect()
}

// ---------- an hour being filled ----------

/// An hour's pictures, held as small JPEGs while it is being filled.
struct Open {
    meta: Meta,
    tiles: Vec<Option<Arc<Vec<u8>>>>,
    dirty: BTreeSet<u32>,
}

impl Open {
    fn new(h: i64, interval: u32, tile: (u32, u32), aspect: f64) -> Open {
        let meta = Meta::new(h, interval, tile, aspect);
        Open { tiles: vec![None; meta.slots as usize], meta, dirty: BTreeSet::new() }
    }

    /// An hour as it is on disk (so more pictures can be added to it).
    fn load(camera_dir: &Path, meta: &Meta) -> Result<Open> {
        let mut o = Open { tiles: vec![None; meta.slots as usize], meta: meta.clone(), dirty: BTreeSet::new() };
        let (tw, th) = (meta.tw, meta.th);
        for n in 0..meta.pages {
            if !meta.have.iter().any(|r| r[1] / PER_PAGE >= n && r[0] / PER_PAGE <= n) {
                continue;
            }
            let f = crate::imgutil::decode_jpeg(&std::fs::read(page_path(camera_dir, meta.h, n)).context("a page is missing")?)?;
            for k in 0..PER_PAGE {
                let slot = n * PER_PAGE + k;
                if slot >= meta.slots || !meta.has(slot) {
                    continue;
                }
                let (cx, cy) = ((k % COLS) * tw, (k / COLS) * th);
                if cx + tw > f.width || cy + th > f.height {
                    continue;
                }
                let mut rgb = Vec::with_capacity((tw * th * 3) as usize);
                for y in 0..th {
                    let s = (((cy + y) * f.width + cx) * 3) as usize;
                    rgb.extend_from_slice(&f.rgb[s..s + (tw * 3) as usize]);
                }
                o.tiles[slot as usize] = Some(Arc::new(crate::imgutil::encode_jpeg(&rgb, tw, th, 85)?));
            }
        }
        Ok(o)
    }

    /// Put a picture (a JPEG of any size) into the slot nearest `ms`. False if that slot already has one.
    fn put(&mut self, ms: i64, jpeg: &[u8]) -> bool {
        let slot = self.meta.slot_of(ms);
        if self.tiles[slot as usize].is_some() {
            return false;
        }
        let Ok(f) = crate::imgutil::decode_jpeg(jpeg) else { return false };
        let (tw, th) = (self.meta.tw, self.meta.th);
        let jpg = if (f.width, f.height) == (tw, th) {
            jpeg.to_vec()
        } else if let Ok(j) = f.resize(tw, th).jpeg(80) {
            j
        } else {
            return false;
        };
        self.tiles[slot as usize] = Some(Arc::new(jpg));
        self.dirty.insert(slot / PER_PAGE);
        true
    }

    /// Write the pages that changed, then the meta.
    fn flush(&mut self, camera: &str, camera_dir: &Path) -> Result<()> {
        if self.dirty.is_empty() {
            return Ok(());
        }
        std::fs::create_dir_all(dir(camera_dir))?;
        let (tw, th) = (self.meta.tw, self.meta.th);
        for n in std::mem::take(&mut self.dirty) {
            let first = n * PER_PAGE;
            let in_page = PER_PAGE.min(self.meta.slots - first);
            let (w, h) = (COLS * tw, in_page.div_ceil(COLS) * th);
            let mut img = vec![0u8; (w * h * 3) as usize];
            for k in 0..in_page {
                let Some(t) = &self.tiles[(first + k) as usize] else { continue };
                let Ok(f) = crate::imgutil::decode_jpeg(t) else { continue };
                if (f.width, f.height) != (tw, th) {
                    continue;
                }
                let (cx, cy) = ((k % COLS) * tw, (k / COLS) * th);
                for y in 0..th {
                    let d = (((cy + y) * w + cx) * 3) as usize;
                    let s = (y * tw * 3) as usize;
                    img[d..d + (tw * 3) as usize].copy_from_slice(&f.rgb[s..s + (tw * 3) as usize]);
                }
            }
            let jpg = crate::imgutil::encode_jpeg(&img, w, h, 70)?;
            let p = page_path(camera_dir, self.meta.h, n);
            let tmp = p.with_extension("jpg.tmp");
            std::fs::write(&tmp, jpg)?;
            std::fs::rename(&tmp, &p)?;
            let v = &mut self.meta.pv[n as usize];
            *v = (*v + 1).max(Local::now().timestamp_millis() as u64);
        }
        self.meta.set_have(&self.tiles);
        let mp = meta_path(camera_dir, self.meta.h);
        let tmp = mp.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec(&self.meta)?)?;
        std::fs::rename(&tmp, &mp)?;
        cache_put(camera, &self.meta);
        Ok(())
    }
}

/// Hours being filled (camera id, hour). Only the builder touches these.
static OPENS: Mutex<Option<HashMap<(String, i64), Open>>> = Mutex::new(None);

/// Run `f` on an hour being filled: the one in memory, or loaded from disk, or a new one.
fn with_hour<R>(camera: &str, camera_dir: &Path, h: i64, interval: u32, aspect: f64, f: impl FnOnce(&mut Open) -> R) -> R {
    let mut g = OPENS.locked();
    let opens = g.get_or_insert_with(HashMap::new);
    let o = opens.entry((camera.to_string(), h)).or_insert_with(|| match meta(camera, camera_dir, h) {
        Some(m) => Open::load(camera_dir, &m).unwrap_or_else(|_| Open::new(h, interval, crate::picturelog::tile(), aspect)),
        None => Open::new(h, interval, crate::picturelog::tile(), aspect),
    });
    f(o)
}

/// Hours long past are written out and let go of (they are loaded again if more is added).
fn release_old(now_ms: i64) {
    if let Some(o) = OPENS.locked().as_mut() {
        o.retain(|(_, h), op| *h >= hour_of(now_ms) - HOUR_MS || !op.dirty.is_empty());
    }
}

// ---------- 1. as it records ----------

/// Put the pictures motion detection kept into their hours. Returns how many were new.
fn ingest_live(camera: &str, camera_dir: &Path, interval: u32, aspect: f64, now_ms: i64) -> usize {
    let mut n = 0;
    let from = now_ms - 6 * HOUR_MS;
    for p in crate::picturelog::between(camera_dir, from, now_ms + 60_000) {
        let Some(t) = p.file_stem().and_then(|s| s.to_str()).and_then(|s| s.parse::<i64>().ok()) else { continue };
        let h = hour_of(t);
        // Cheap check first: most pictures were put in earlier.
        if meta(camera, camera_dir, h).is_some_and(|m| m.has(m.slot_of(t))) && !OPENS.locked().as_ref().is_some_and(|o| o.contains_key(&(camera.to_string(), h))) {
            continue;
        }
        let Ok(bytes) = std::fs::read(&p) else { continue };
        if with_hour(camera, camera_dir, h, interval, aspect, |o| o.put(t, &bytes)) {
            n += 1;
        }
    }
    n
}

fn flush_all(camera: &str, camera_dir: &Path) {
    let mut g = OPENS.locked();
    for ((c, _), o) in g.get_or_insert_with(HashMap::new).iter_mut() {
        if c == camera
            && let Err(e) = o.flush(camera, camera_dir)
        {
            tracing::warn!("time-lapse previews: could not save an hour ({e:#})");
        }
    }
}

// ---------- 2. older footage ----------

/// Is the footage from `start` to `end` already pictured (all but a few moments)?
fn covered(camera: &str, camera_dir: &Path, start: i64, end: i64) -> bool {
    let (mut want, mut got) = (0u32, 0u32);
    for h in (hour_of(start)..=hour_of(end)).step_by(HOUR_MS as usize) {
        let m = meta(camera, camera_dir, h);
        let step = m.as_ref().map_or(crate::picturelog::seconds(), |m| m.interval) as i64 * 1000;
        let (a, b) = (start.max(h), end.min(h + HOUR_MS));
        let mut t = a;
        while t < b {
            want += 1;
            if m.as_ref().is_some_and(|m| m.has(m.slot_of(t))) {
                got += 1;
            }
            t += step;
        }
    }
    want == 0 || got as f64 >= want as f64 * 0.9
}

/// The pictures of a sprite page file as separate tiles (RGB).
fn page_tiles(page: &Path, tw: u32, th: u32, count: usize) -> Result<Vec<Vec<u8>>> {
    let f = crate::imgutil::decode_jpeg(&std::fs::read(page)?)?;
    let mut out = Vec::new();
    for k in 0..count as u32 {
        let (cx, cy) = ((k % COLS) * tw, (k / COLS) * th);
        if cx + tw > f.width || cy + th > f.height {
            break;
        }
        let mut rgb = Vec::with_capacity((tw * th * 3) as usize);
        for y in 0..th {
            let s = (((cy + y) * f.width + cx) * 3) as usize;
            rgb.extend_from_slice(&f.rgb[s..s + (tw * 3) as usize]);
        }
        out.push(rgb);
    }
    Ok(out)
}

/// One recording file read by ffmpeg and put into its hours.
async fn fill_from_file(m: &Manager, c: &CameraRuntime, file: &Path, start_ms: i64) -> Result<usize> {
    let cfg = m.config();
    let staging = dir(&c.dir).join(format!("building-{}", c.cfg.id));
    std::fs::create_dir_all(dir(&c.dir))?;
    let hw = crate::ffmpeg::decode_args(&cfg.hardware, false);
    let info = crate::ffmpeg::sprite(&cfg.server.ffmpeg_path, file, &staging, crate::picturelog::seconds() as f64, &hw).await?;
    let (cam_id, cam_dir, interval) = (c.cfg.id.clone(), c.dir.clone(), crate::picturelog::seconds());
    let added = tokio::task::spawn_blocking(move || -> Result<usize> {
        let mut added = 0;
        let mut i = 0u32;
        let mut glitch = crate::picturelog::Glitch::default();
        for n in 0..info.pages {
            let page = PathBuf::from(format!("{}-{n:03}.jpg", staging.display()));
            let left = (info.count - n * info.per_page).min(info.per_page) as usize;
            let tiles = page_tiles(&page, info.tile_width, info.tile_height, left);
            let _ = std::fs::remove_file(&page);
            for rgb in tiles? {
                let t = start_ms + (i as f64 * info.interval * 1000.0) as i64;
                i += 1;
                // A damaged picture in the recording (green for a moment): left out, the neighbour stands in.
                if glitch.bad(&rgb) {
                    continue;
                }
                let jpg = crate::imgutil::encode_jpeg(&rgb, info.tile_width, info.tile_height, 80)?;
                if with_hour(&cam_id, &cam_dir, hour_of(t), interval, info.aspect, |o| o.put(t, &jpg)) {
                    added += 1;
                }
            }
        }
        flush_all(&cam_id, &cam_dir);
        Ok(added)
    })
    .await??;
    Ok(added)
}

/// Footage worth picturing, newest first: the light timeline copies, and the recordings of any time without one.
/// It reads folders: `footage` runs it where waiting for a drive holds up nothing else.
fn candidates(c: &CameraRuntime) -> Vec<(&'static str, Recording)> {
    // The light copies and the recordings, on the local disk and in deep storage alike: the older footage is
    // pictured too (`storage::resolve` finds a file wherever it is).
    let tl_dir = crate::storage::timeline_dir(&c.dir);
    let mut copies = crate::library::timeline_recordings(c);
    copies.extend(crate::storage::list_archived(&tl_dir));
    let alone = without_copy(&copies, crate::library::recordings_all(c));
    let mut v: Vec<(&'static str, Recording)> = copies.into_iter().map(|r| ("tl", r)).collect();
    v.extend(alone.into_iter().map(|r| ("rec", r)));
    v.sort_by_key(|(_, r)| std::cmp::Reverse(r.start));
    v
}

async fn footage(c: &Arc<CameraRuntime>) -> Vec<(&'static str, Recording)> {
    let c = c.clone();
    tokio::task::spawn_blocking(move || candidates(&c)).await.unwrap_or_default()
}

/// The recordings that no light copy spans (give or take 5 seconds at each end). Looked up, not compared one with
/// the other: 90 days of footage is some 26,000 files of each.
fn without_copy(copies: &[Recording], recs: Vec<Recording>) -> Vec<Recording> {
    // By start, each with the latest end among the copies that began no later: a recording is spanned exactly when
    // that end reaches it.
    let mut spans: Vec<_> = copies.iter().map(|t| (t.start, t.end)).collect();
    spans.sort_unstable();
    for i in 1..spans.len() {
        spans[i].1 = spans[i].1.max(spans[i - 1].1);
    }
    let slack = chrono::Duration::seconds(5);
    let spanned = |r: &Recording| {
        let began = spans.partition_point(|s| s.0 <= r.start + slack);
        began > 0 && spans[began - 1].1 >= r.end - slack
    };
    recs.into_iter().filter(|r| !spanned(r)).collect()
}

fn file_of(c: &CameraRuntime, kind: &str, name: &str) -> Result<PathBuf> {
    if kind == "tl" { crate::storage::resolve(&crate::storage::timeline_dir(&c.dir), name) } else { crate::storage::resolve(&c.dir, name) }
}

// ---------- the builder ----------

/// "Rebuild previews" (System → Tasks): look for older footage now, even if it is busy.
pub static NOW: tokio::sync::Notify = tokio::sync::Notify::const_new();
static FORCE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn rebuild_now() {
    FORCE.store(true, std::sync::atomic::Ordering::SeqCst);
    NOW.notify_one();
}

/// Runs for as long as GAZE does.
pub async fn run(m: Arc<Manager>) {
    tokio::time::sleep(Duration::from_secs(10)).await;
    // File → (tries, when, size it had): a file that gave nothing isn't tried again at once.
    let mut failed: HashMap<String, (u32, Instant, u64)> = HashMap::new();
    let mut aspects: HashMap<String, (Instant, f64)> = HashMap::new();
    let mut last_back = Instant::now() - Duration::from_secs(3600);
    let mut last_prune = Instant::now() - Duration::from_secs(3600);
    loop {
        if !crate::picturelog::enabled() {
            tokio::select! { _ = tokio::time::sleep(Duration::from_secs(60)) => {}, _ = NOW.notified() => {} }
            continue;
        }
        let force = FORCE.swap(false, std::sync::atomic::Ordering::SeqCst);
        let interval = crate::picturelog::seconds();
        let cams = m.cameras();
        // 1. As it records.
        for c in &cams {
            let asp = match aspects.get(&c.cfg.id) {
                Some((t, a)) if t.elapsed() < Duration::from_secs(1800) => *a,
                _ => {
                    let a = match footage(c).await.first() {
                        Some((k, r)) => match file_of(c, k, &r.name) {
                            Ok(p) => crate::ffmpeg::display_aspect(&m.config().server.ffmpeg_path, &p).await.unwrap_or(16.0 / 9.0),
                            Err(_) => 16.0 / 9.0,
                        },
                        None => 16.0 / 9.0,
                    };
                    aspects.insert(c.cfg.id.clone(), (Instant::now(), a));
                    a
                }
            };
            let (id, dir) = (c.cfg.id.clone(), c.dir.clone());
            let _ = tokio::task::spawn_blocking(move || {
                let now = Local::now().timestamp_millis();
                ingest_live(&id, &dir, interval, asp, now);
                flush_all(&id, &dir);
                release_old(now);
            })
            .await;
        }
        // 2. Older footage: a short batch when it is quiet (or when asked), newest first.
        if force || last_back.elapsed() >= Duration::from_secs(60) {
            last_back = Instant::now();
            let mut todo = Vec::new();
            for c in &cams {
                let cam = c.clone();
                let now = Local::now();
                let found = tokio::task::spawn_blocking(move || {
                    candidates(&cam)
                        .into_iter()
                        .filter(|(_, r)| (now - r.end).num_seconds() >= 30 && !covered(&cam.cfg.id, &cam.dir, r.start.timestamp_millis(), r.end.timestamp_millis()))
                        .collect::<Vec<_>>()
                })
                .await
                .unwrap_or_default();
                todo.extend(found.into_iter().map(|(k, r)| (c.clone(), k, r)));
            }
            todo.sort_by_key(|(_, _, r)| std::cmp::Reverse(r.start));
            todo.retain(|(c, _, r)| {
                failed
                    .get(&format!("{}/{}", c.cfg.id, r.name))
                    .is_none_or(|(n, at, size)| force || *size != r.size || (*n < 3 && at.elapsed() >= Duration::from_secs(300u64 << (n - 1).min(5))))
            });
            if !todo.is_empty() {
                let total = todo.len();
                if !force {
                    todo.truncate(40);
                }
                let j = crate::jobs::start("previews", format!("Time-lapse previews: {total} recording(s) to picture"));
                j.total(todo.len() as u64);
                for (c, kind, r) in todo {
                    j.waiting();
                    if !force {
                        crate::load::wait_for_cpu(82, Duration::from_secs(120)).await;
                        if crate::load::cpu() > 94 {
                            break;
                        }
                    }
                    j.pause_point().await;
                    if crate::vstore::watching() {
                        tokio::time::sleep(Duration::from_secs(3)).await;
                    }
                    j.step(format!("{} — {}", c.cfg.name, r.start.format("%d/%m %H:%M")));
                    let key = format!("{}/{}", c.cfg.id, r.name);
                    let res = match file_of(&c, kind, &r.name) {
                        Ok(p) => fill_from_file(&m, &c, &p, r.start.timestamp_millis()).await,
                        Err(e) => Err(e),
                    };
                    match res {
                        Ok(n) if n > 0 => {
                            failed.remove(&key);
                            j.logged(format!("{} — {}: {n} pictures", c.cfg.name, r.start.format("%d/%m %H:%M")));
                            let h = hour_of(r.start.timestamp_millis());
                            if let Some(mt) = meta(&c.cfg.id, &c.dir, h) {
                                j.preview(serde_json::json!({
                                    "url": format!("media/{}/scrub/{h}/0?v={}", c.cfg.id, mt.pv.first().copied().unwrap_or(0)),
                                    "columns": COLS, "count": mt.have.first().map_or(1, |r| (r[1] - r[0] + 1).min(PER_PAGE)),
                                    "tile": [mt.tw, mt.th], "camera": c.cfg.name, "from": r.start, "every": mt.interval,
                                }));
                            }
                        }
                        other => {
                            let tries = failed.get(&key).map_or(0, |x| x.0) + 1;
                            if let Err(e) = other {
                                tracing::debug!("time-lapse previews: {key}: {e:#}");
                            }
                            failed.insert(key, (tries, Instant::now(), r.size));
                        }
                    }
                    j.done_one();
                }
            }
            if failed.len() > 20_000 {
                failed.clear();
            }
        }
        // 3. Pictures of hours no footage remains for.
        if last_prune.elapsed() >= Duration::from_secs(3600) {
            last_prune = Instant::now();
            for c in &cams {
                let c = c.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    // Footage in deep storage keeps its pictures too, also while that drive is off.
                    if crate::storage::archive_of(&c.dir).is_some_and(|d| !d.is_dir()) {
                        return;
                    }
                    if let Some((_, oldest)) = candidates(&c).last() {
                        prune(&c.dir, hour_of(oldest.start.timestamp_millis()) - HOUR_MS);
                    }
                })
                .await;
            }
        }
        tokio::select! { _ = tokio::time::sleep(Duration::from_secs(15)) => {}, _ = NOW.notified() => {} }
    }
}

/// Remove hours before `keep_from` (the oldest footage there still is).
fn prune(camera_dir: &Path, keep_from: i64) {
    let Ok(rd) = std::fs::read_dir(dir(camera_dir)) else { return };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let Some(h) = name.split(['.', '-']).next().and_then(|s| s.parse::<i64>().ok()) else { continue };
        if h < keep_from {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// What the Recordings page is told about a camera.
pub fn describe(camera: &str, camera_dir: &Path, from: i64, to: i64) -> serde_json::Value {
    serde_json::json!({ "cols": COLS, "per_page": PER_PAGE, "hours": list(camera, camera_dir, from, to).iter().map(|m| (**m).clone()).collect::<Vec<Meta>>() })
}

// ---------- the zoomed-out level: one small page per camera per day ----------
//
// Scrubbing over days used to need a different page of pictures for almost every
// step (each hour has its own pages). For a block of 24 hours a single overview page
// holds a small picture every 15 minutes, made from the pages that already exist
// and kept beside them: one download of about 100-200 KB for the whole day.

/// Length of an overview block, and its pictures (one every 15 minutes).
pub const BLOCK_MS: i64 = 86_400_000;
pub const OV_SLOTS: u32 = 96;
const OV_STEP_MS: i64 = 900_000;
const OV_TW: u32 = 128;

/// What the page needs to draw from an overview page.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Overview {
    /// File name (in the camera's `.scrub` folder, served as `media/<id>/scrub-ov/<name>`).
    pub name: String,
    /// Per slot: 1 when the page holds a picture for that quarter hour.
    pub have: Vec<u8>,
    pub tw: u32,
    pub th: u32,
    pub aspect: f64,
}

pub fn overview_file(camera_dir: &Path, name: &str) -> Option<PathBuf> {
    let stem = name.strip_suffix(".jpg").or_else(|| name.strip_suffix(".json"))?;
    let ok = !stem.is_empty() && stem.len() < 48 && stem.chars().all(|c| c.is_ascii_digit() || c == '-');
    ok.then(|| dir(camera_dir).join(format!("ov-{name}")))
}

static OV_BUILD: Mutex<()> = Mutex::new(());

/// The overview of the 24 hours from `block` (a multiple of an hour), built if this version of it isn't on disk yet.
/// `v` identifies what it was made from (the page changes it when the hours' pages change); older versions are removed.
/// None: no pictures in these hours.
pub fn overview(camera: &str, camera_dir: &Path, block: i64, v: u64) -> Result<Option<Overview>> {
    anyhow::ensure!(block % HOUR_MS == 0, "not on the hour");
    let stem = format!("{block}-{v}");
    let (jpg, side) = (dir(camera_dir).join(format!("ov-{stem}.jpg")), dir(camera_dir).join(format!("ov-{stem}.json")));
    if let Some(o) = std::fs::read(&side).ok().and_then(|b| serde_json::from_slice::<Overview>(&b).ok())
        && jpg.is_file()
    {
        return Ok(Some(o));
    }
    // One at a time: building reads a lot of pages.
    let _one = OV_BUILD.locked();
    let metas: Vec<Option<Arc<Meta>>> = (0..BLOCK_MS / HOUR_MS).map(|i| meta(camera, camera_dir, block + i * HOUR_MS).filter(|m| !m.have.is_empty())).collect();
    let Some(first) = metas.iter().flatten().next() else { return Ok(None) };
    let aspect = if first.aspect > 0.2 { first.aspect } else { first.tw as f64 / first.th.max(1) as f64 };
    let th = (((OV_TW as f64 / aspect).round() as u32).max(2)) & !1;
    let (w, h) = (COLS * OV_TW, (OV_SLOTS / COLS + 1) * th);
    let mut sheet = vec![0u8; (w * h * 3) as usize];
    let mut have = vec![0u8; OV_SLOTS as usize];
    let mut pages: HashMap<(i64, u32), Option<crate::imgutil::Frame>> = HashMap::new();
    for j in 0..OV_SLOTS {
        let t = block + j as i64 * OV_STEP_MS;
        let Some(m) = &metas[((t - block) / HOUR_MS) as usize] else { continue };
        let s0 = m.slot_of(t);
        let Some(s) = m.nearest(s0) else { continue };
        // A picture from far away isn't a picture of this moment (a gap in the footage).
        if (s as i64 - s0 as i64).unsigned_abs() * m.interval as u64 * 1000 > 600_000 {
            continue;
        }
        let n = s / PER_PAGE;
        let page = pages.entry((m.h, n)).or_insert_with(|| std::fs::read(page_path(camera_dir, m.h, n)).ok().and_then(|b| crate::imgutil::decode_jpeg(&b).ok()));
        let Some(f) = page else { continue };
        let k = s % PER_PAGE;
        let (cx, cy) = ((k % COLS) * m.tw, (k / COLS) * m.th);
        if cx + m.tw > f.width || cy + m.th > f.height {
            continue;
        }
        let mut tile = Vec::with_capacity((m.tw * m.th * 3) as usize);
        for y in 0..m.th {
            let o = (((cy + y) * f.width + cx) * 3) as usize;
            tile.extend_from_slice(&f.rgb[o..o + (m.tw * 3) as usize]);
        }
        let small = crate::imgutil::resize_rgb(&tile, m.tw, m.th, OV_TW, th);
        let (dx, dy) = ((j % COLS) * OV_TW, (j / COLS) * th);
        for y in 0..th {
            let d = (((dy + y) * w + dx) * 3) as usize;
            let sidx = (y * OV_TW * 3) as usize;
            sheet[d..d + (OV_TW * 3) as usize].copy_from_slice(&small[sidx..sidx + (OV_TW * 3) as usize]);
        }
        have[j as usize] = 1;
    }
    if !have.contains(&1) {
        return Ok(None);
    }
    std::fs::create_dir_all(dir(camera_dir))?;
    let tmp = jpg.with_extension("jpg.tmp");
    std::fs::write(&tmp, crate::imgutil::encode_jpeg(&sheet, w, h, 72)?)?;
    std::fs::rename(&tmp, &jpg)?;
    let o = Overview { name: format!("{stem}.jpg"), have, tw: OV_TW, th, aspect };
    std::fs::write(&side, serde_json::to_vec(&o)?)?;
    // Older versions of this day are no use now.
    if let Ok(rd) = std::fs::read_dir(dir(camera_dir)) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if n.starts_with(&format!("ov-{block}-")) && !n.starts_with(&format!("ov-{stem}.")) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    Ok(Some(o))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tile_jpeg(v: u8, w: u32, h: u32) -> Vec<u8> {
        // (A picture with a gradient: not flat, so it survives like a real one.)
        let rgb: Vec<u8> = (0..w * h * 3).map(|i| v.wrapping_add((i % 50) as u8)).collect();
        crate::imgutil::encode_jpeg(&rgb, w, h, 80).unwrap()
    }

    #[test]
    fn a_recording_a_light_copy_spans_is_not_pictured_twice() {
        let at = |s: i64| chrono::DateTime::from_timestamp(1_800_000_000 + s, 0).unwrap().with_timezone(&Local);
        let rec = |a: i64, b: i64| Recording { name: format!("{a}-{b}.mp4"), size: 1, start: at(a), end: at(b) };
        let names = |v: Vec<Recording>| v.into_iter().map(|r| r.name).collect::<Vec<_>>();
        let copies = [rec(1000, 1300), rec(0, 900), rec(1300, 1310)];
        let recs = vec![rec(1005, 1295), rec(995, 1305), rec(994, 1300), rec(1000, 1306), rec(100, 200), rec(895, 1000), rec(5000, 5100)];
        assert_eq!(names(without_copy(&copies, recs)), ["994-1300.mp4", "1000-1306.mp4", "895-1000.mp4", "5000-5100.mp4"]);
        // The same answer as comparing every recording with every copy, for footage with holes and overlaps.
        let mut n = 7u64;
        let mut some = |max: i64| {
            n = n.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (n >> 33) as i64 % max
        };
        for _ in 0..50 {
            let mut list = |len: usize| (0..len).map(|_| some(20_000)).map(|a| (a, a)).collect::<Vec<_>>();
            let (mut copies, mut recs) = (list(60), list(90));
            for x in copies.iter_mut().chain(recs.iter_mut()) {
                x.1 += some(600);
            }
            let copies: Vec<Recording> = copies.into_iter().map(|(a, b)| rec(a, b)).collect();
            let recs: Vec<Recording> = recs.into_iter().map(|(a, b)| rec(a, b)).collect();
            let five = chrono::Duration::seconds(5);
            let one_by_one: Vec<Recording> = recs.iter().filter(|r| !copies.iter().any(|t| t.start <= r.start + five && t.end >= r.end - five)).cloned().collect();
            assert_eq!(names(without_copy(&copies, recs)), names(one_by_one));
        }
    }

    #[test]
    fn slots_and_the_nearest_picture() {
        let mut m = Meta::new(0, 10, (64, 36), 16.0 / 9.0);
        assert_eq!((m.slots, m.pages), (360, 4));
        assert_eq!(m.slot_of(0), 0);
        assert_eq!(m.slot_of(9_999), 0);
        assert_eq!(m.slot_of(10_000), 1);
        assert_eq!(m.slot_of(HOUR_MS + 5), 359, "never past the hour");
        assert_eq!(m.nearest(5), None);
        m.have = vec![[10, 20], [100, 100]];
        assert!(m.has(10) && m.has(20) && m.has(100) && !m.has(21) && !m.has(9));
        assert_eq!(m.nearest(15), Some(15));
        assert_eq!(m.nearest(0), Some(10), "before the first");
        assert_eq!(m.nearest(300), Some(100), "after the last");
        assert_eq!(m.nearest(25), Some(20));
        assert_eq!(m.nearest(95), Some(100));
        assert_eq!(m.nearest(60), Some(20), "a tie goes to the earlier one");
        assert_eq!(m.count(), 12);
    }

    #[test]
    fn an_hour_is_written_read_back_and_added_to() {
        let cam = std::env::temp_dir().join(format!("nvr-scrub-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&cam);
        let h = hour_of(1_700_000_000_000);
        let mut o = Open::new(h, 10, (64, 36), 16.0 / 9.0);
        // Slots 0, 1, 2 and 150 (a page further on).
        for (i, s) in [0i64, 1, 2, 150].into_iter().enumerate() {
            assert!(o.put(h + s * 10_000 + 3_000, &tile_jpeg(i as u8 * 40, 64, 36)));
        }
        assert!(!o.put(h + 3_000, &tile_jpeg(9, 64, 36)), "a slot holds the first picture");
        // A picture of another size is fitted to the grid.
        assert!(o.put(h + 200 * 10_000, &tile_jpeg(5, 100, 50)));
        o.flush("cam", &cam).unwrap();
        let m = meta("cam", &cam, h).unwrap();
        assert_eq!(m.have, vec![[0, 2], [150, 150], [200, 200]]);
        assert!(m.pv[0] > 0 && m.pv[1] > 0 && m.pv[2] > 0 && m.pv[3] == 0, "only pages with pictures are written: {:?}", m.pv);
        assert!(page_path(&cam, h, 0).is_file() && page_path(&cam, h, 1).is_file() && !page_path(&cam, h, 3).exists());
        let f = crate::imgutil::decode_jpeg(&std::fs::read(page_path(&cam, h, 0)).unwrap()).unwrap();
        assert_eq!((f.width, f.height), (640, 360), "100 pictures: 10 × 10");
        // Loaded again (after a restart) and added to: the old pictures stay.
        let from_disk = serde_json::from_slice::<Meta>(&std::fs::read(meta_path(&cam, h)).unwrap()).unwrap();
        let mut again = Open::load(&cam, &from_disk).unwrap();
        assert_eq!(again.tiles.iter().filter(|t| t.is_some()).count(), 5);
        assert!(again.put(h + 3 * 10_000, &tile_jpeg(90, 64, 36)));
        let before = m.pv[0];
        again.flush("cam", &cam).unwrap();
        let m2 = meta("cam", &cam, h).unwrap();
        assert_eq!(m2.have, vec![[0, 3], [150, 150], [200, 200]]);
        assert!(m2.pv[0] > before, "a page written again has a new version");
        assert_eq!(m2.pv[1], m.pv[1], "an untouched page keeps its version");
        // The page asks for hours in a range.
        assert_eq!(list("cam", &cam, h + 5, h + 100).len(), 1);
        assert!(list("cam", &cam, h + HOUR_MS * 3, h + HOUR_MS * 4).is_empty());
        // Hours long gone are removed.
        prune(&cam, h + HOUR_MS);
        assert!(!meta_path(&cam, h).exists() && !page_path(&cam, h, 0).exists());
        let _ = std::fs::remove_dir_all(&cam);
    }

    #[test]
    fn footage_counts_as_pictured_when_nearly_all_of_it_is() {
        let cam = std::env::temp_dir().join(format!("nvr-scrub-cov-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&cam);
        let h = hour_of(1_700_100_000_000);
        let mut o = Open::new(h, 10, (64, 36), 1.78);
        // The first 10 minutes pictured.
        for s in 0..60 {
            o.put(h + s * 10_000, &tile_jpeg(s as u8, 64, 36));
        }
        o.flush("covcam", &cam).unwrap();
        assert!(covered("covcam", &cam, h, h + 600_000 - 1));
        assert!(!covered("covcam", &cam, h, h + 1_200_000), "the next 10 minutes are not");
        assert!(!covered("covcam", &cam, h + HOUR_MS, h + HOUR_MS + 60_000), "no hour at all");
        let _ = std::fs::remove_dir_all(&cam);
    }

    #[test]
    fn an_overview_holds_a_picture_every_quarter_hour() {
        let dir = std::env::temp_dir().join(format!("gaze-ov-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let block = 20_000 * BLOCK_MS;
        // Pictures in hours 2 and 3 of the block, every 10 s.
        for hh in [2, 3] {
            let h = block + hh * HOUR_MS;
            let mut o = Open::new(h, 10, (64, 36), 16.0 / 9.0);
            for s in 0..360 {
                assert!(o.put(h + s * 10_000, &tile_jpeg(s as u8, 64, 36)));
            }
            o.flush("ovcam", &dir).unwrap();
        }
        let ov = overview("ovcam", &dir, block, 7).unwrap().expect("an overview");
        // Slots 8..16 are hours 2 and 3 (4 a hour); nothing elsewhere.
        assert_eq!(ov.have.iter().map(|x| *x as u32).sum::<u32>(), 8);
        assert!(ov.have[8..16].iter().all(|x| *x == 1) && ov.have[..8].iter().all(|x| *x == 0));
        assert_eq!((ov.tw, ov.th), (128, 72));
        assert!(dir.join(".scrub").join(format!("ov-{block}-7.jpg")).is_file());
        // The same version again reads what is there; a new version replaces it.
        assert_eq!(overview("ovcam", &dir, block, 7).unwrap().unwrap(), ov);
        overview("ovcam", &dir, block, 8).unwrap().unwrap();
        assert!(!dir.join(".scrub").join(format!("ov-{block}-7.jpg")).exists());
        // A day with nothing: none.
        assert!(overview("ovcam", &dir, block + 5 * BLOCK_MS, 1).unwrap().is_none());
        assert!(overview_file(&dir, "../x.jpg").is_none() && overview_file(&dir, "123-4.jpg").is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
