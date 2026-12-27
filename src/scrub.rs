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
//! so a page is only ever announced once it is complete. For moving over many
//! hours or days there are overview sheets beside them (see "the zoomed-out
//! levels" below). Recording never depends on any of this.

use crate::clock::Local;
use crate::manager::{CameraRuntime, Manager};
use crate::storage::Recording;
use crate::sync::MutexExt;
use anyhow::{Context, Result};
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

/// The recordings that no light copy spans (give or take 5 seconds at each end).
fn without_copy(copies: &[Recording], recs: Vec<Recording>) -> Vec<Recording> {
    let copies = crate::storage::Spans::of(copies.iter().map(|t| (t.start, t.end)));
    let slack = crate::clock::Duration::seconds(5);
    recs.into_iter().filter(|r| !copies.any(r.start + slack, r.end - slack)).collect()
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
    // (The first look a minute after the start.)
    let mut last_ov = Instant::now() - Duration::from_secs(540);
    let (mut ov_todo, mut ov_done) = (Vec::new(), HashMap::new());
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
        // 3. The overview sheets of the days that are complete, or got another hour.
        if ov_todo.is_empty() && last_ov.elapsed() >= Duration::from_secs(600) {
            last_ov = Instant::now();
            let list: Vec<(String, PathBuf)> = cams.iter().map(|c| (c.cfg.id.clone(), c.dir.clone())).collect();
            let known = std::mem::take(&mut ov_done);
            (ov_todo, ov_done) = tokio::task::spawn_blocking(move || (days_to_make(&list, &known), known)).await.unwrap_or_default();
        }
        if !ov_todo.is_empty() {
            let (mut todo, mut done) = (std::mem::take(&mut ov_todo), std::mem::take(&mut ov_done));
            (ov_todo, ov_done) = tokio::task::spawn_blocking(move || {
                make_overviews(&mut todo, &mut done);
                (todo, done)
            })
            .await
            .unwrap_or_default();
        }
        // 4. Pictures of hours no footage remains for.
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
        let part = |i: usize| name.split(['.', '-']).nth(i).and_then(|s| s.parse::<i64>().ok());
        // (An overview: `ov-<step>-<start>-<version>`. Before 1.0.65 they were small, without the step: not used any more.)
        let old = match part(0) {
            Some(h) => h < keep_from,
            None if name.starts_with("ov-") => part(1).is_some_and(|s| !OV_STEPS.iter().any(|x| *x as i64 == s) || part(2).is_some_and(|b| b + block_ms(s as u32) <= keep_from)),
            None => false,
        };
        if old {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// What the Recordings page is told about a camera: the hours with pictures, and the version of each overview sheet
/// that can be had for them (`ov`: step in seconds → [start, version]).
pub fn describe(camera: &str, camera_dir: &Path, from: i64, to: i64) -> serde_json::Value {
    let hours = list(camera, camera_dir, from, to);
    let mut ov = serde_json::Map::new();
    for step in OV_STEPS {
        let blocks: BTreeSet<i64> = hours.iter().map(|m| block_of(m.h, step)).collect();
        let have: Vec<(i64, u64)> = blocks.into_iter().map(|b| (b, overview_version(camera, camera_dir, step, b))).filter(|(_, v)| *v > 0).collect();
        ov.insert(step.to_string(), serde_json::json!(have));
    }
    serde_json::json!({ "cols": COLS, "per_page": PER_PAGE, "hours": hours.iter().map(|m| (**m).clone()).collect::<Vec<Meta>>(), "ov": ov })
}

// ---------- the zoomed-out levels: overview sheets ----------
//
// Moving over many hours or days would need another page of pictures at almost every step (each hour has its own).
// An overview sheet holds 96 pictures further apart, in the same size: one every 2½ minutes (a sheet covers 4 hours)
// or every 15 minutes (a whole day). The first are made from the hours' pages, the days from those. They are made in
// the background while it is quiet (`make_overviews`), or when the page asks for one that isn't there yet.

/// Seconds between the pictures of a sheet, the finest first.
pub const OV_STEPS: [u32; 2] = [150, 900];
pub const OV_SLOTS: u32 = 96;
const OV_TW: u32 = 256;

/// How long a sheet is (ms), and where the one with moment `ms` starts.
const fn block_ms(step: u32) -> i64 {
    step as i64 * 1000 * OV_SLOTS as i64
}
fn block_of(ms: i64, step: u32) -> i64 {
    ms.div_euclid(block_ms(step)) * block_ms(step)
}

/// What the page needs to draw from an overview sheet.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Overview {
    /// File name (in the camera's `.scrub` folder with `ov-` before it, served as `media/<id>/scrub-ov/<name>`).
    pub name: String,
    /// Per slot: 1 when the sheet holds a picture for it.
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

/// The hours of a sheet that hold pictures. The hour being recorded is left out: it changes all the time.
fn hours_of(camera: &str, camera_dir: &Path, step: u32, block: i64) -> Vec<Arc<Meta>> {
    let now = hour_of(Local::now().timestamp_millis());
    list(camera, camera_dir, block, block + block_ms(step) - 1).into_iter().filter(|m| m.h < now).collect()
}

/// What a sheet would be made from now, as a number that changes with it (0: nothing).
pub fn overview_version(camera: &str, camera_dir: &Path, step: u32, block: i64) -> u64 {
    let hours = hours_of(camera, camera_dir, step, block);
    if hours.is_empty() {
        return 0;
    }
    // (Kept below 2^53: the page reads it as a number.)
    hours.iter().fold(7u64, |v, m| m.pv.iter().fold(v * 31 + (m.h / HOUR_MS) as u64, |v, p| (v * 31 + p % 1_000_003) % 1_000_000_000_000)) + 1
}

/// A sheet being put together.
struct Sheet {
    rgb: Vec<u8>,
    th: u32,
    aspect: f64,
    have: Vec<u8>,
}

impl Sheet {
    const W: u32 = COLS * OV_TW;

    fn new(aspect: f64) -> Sheet {
        let th = (((OV_TW as f64 / aspect).round() as u32).max(2)) & !1;
        Sheet { rgb: vec![0; (Self::W * OV_SLOTS.div_ceil(COLS) * th * 3) as usize], th, aspect, have: vec![0; OV_SLOTS as usize] }
    }

    /// Put picture `k` (each `tw` × `th`) of a page into slot `j`.
    fn put(&mut self, j: u32, page: &crate::imgutil::Frame, k: u32, tw: u32, th: u32) {
        let (cx, cy) = ((k % COLS) * tw, (k / COLS) * th);
        if cx + tw > page.width || cy + th > page.height {
            return;
        }
        let mut tile = Vec::with_capacity((tw * th * 3) as usize);
        for y in 0..th {
            let o = (((cy + y) * page.width + cx) * 3) as usize;
            tile.extend_from_slice(&page.rgb[o..o + (tw * 3) as usize]);
        }
        if (tw, th) != (OV_TW, self.th) {
            tile = crate::imgutil::resize_rgb(&tile, tw, th, OV_TW, self.th);
        }
        let row = (OV_TW * 3) as usize;
        let (dx, dy) = ((j % COLS) * OV_TW, (j / COLS) * self.th);
        for y in 0..self.th {
            let d = (((dy + y) * Self::W + dx) * 3) as usize;
            let s = y as usize * row;
            self.rgb[d..d + row].copy_from_slice(&tile[s..s + row]);
        }
        self.have[j as usize] = 1;
    }
}

/// The same sheet isn't made twice at once, and at most three are (each reads a number of pages).
static OV_BUILD: [Mutex<()>; 3] = [const { Mutex::new(()) }; 3];

/// The overview sheet from `block` on, made if there is none of what its hours hold now; older versions are removed.
/// None: no pictures in these hours.
pub fn overview(camera: &str, camera_dir: &Path, step: u32, block: i64) -> Result<Option<Overview>> {
    anyhow::ensure!(OV_STEPS.contains(&step) && block_of(block, step) == block, "no such sheet");
    let v = overview_version(camera, camera_dir, step, block);
    if v == 0 {
        return Ok(None);
    }
    let stem = format!("{step}-{block}-{v}");
    let (jpg, side) = (dir(camera_dir).join(format!("ov-{stem}.jpg")), dir(camera_dir).join(format!("ov-{stem}.json")));
    let made = || std::fs::read(&side).ok().and_then(|b| serde_json::from_slice::<Overview>(&b).ok()).filter(|_| jpg.is_file());
    if let Some(o) = made() {
        return Ok(Some(o));
    }
    // (The day is made from its finer sheets: those first, before it takes its own turn.)
    let finer = OV_STEPS[0];
    let parts: Vec<(i64, Overview)> = if step == finer {
        Vec::new()
    } else {
        (block..block + block_ms(step)).step_by(block_ms(finer) as usize).filter_map(|b| overview(camera, camera_dir, finer, b).ok().flatten().map(|o| (b, o))).collect()
    };
    let turn = camera.bytes().map(i64::from).sum::<i64>() + block / block_ms(step);
    let _one = OV_BUILD[turn.rem_euclid(OV_BUILD.len() as i64) as usize].locked();
    if let Some(o) = made() {
        return Ok(Some(o));
    }
    let slot_at = |j: u32| block + j as i64 * step as i64 * 1000;
    let read = |p: PathBuf| std::fs::read(p).ok().and_then(|b| crate::imgutil::decode_jpeg(&b).ok());
    let sheet = if step == finer {
        let hours = hours_of(camera, camera_dir, step, block);
        let Some(first) = hours.first() else { return Ok(None) };
        let mut sheet = Sheet::new(if first.aspect > 0.2 { first.aspect } else { first.tw as f64 / first.th.max(1) as f64 });
        // (The slots are in the order of the pages: one page is kept at a time.)
        let mut page: Option<((i64, u32), Option<crate::imgutil::Frame>)> = None;
        for j in 0..OV_SLOTS {
            let t = slot_at(j);
            let Some(m) = hours.iter().find(|m| m.h == hour_of(t)) else { continue };
            let s0 = m.slot_of(t);
            // A picture from further away than the next slot isn't a picture of this moment (a gap in the footage).
            let Some(s) = m.nearest(s0).filter(|s| s.abs_diff(s0) * m.interval <= step) else { continue };
            let key = (m.h, s / PER_PAGE);
            if page.as_ref().is_none_or(|(k, _)| *k != key) {
                page = Some((key, read(page_path(camera_dir, key.0, key.1))));
            }
            if let Some((_, Some(f))) = &page {
                sheet.put(j, f, s % PER_PAGE, m.tw, m.th);
            }
        }
        sheet
    } else {
        let Some((_, first)) = parts.first() else { return Ok(None) };
        let mut sheet = Sheet::new(first.aspect);
        let every = step / finer;
        for (b, o) in &parts {
            let Some(f) = overview_file(camera_dir, &o.name).and_then(read) else { continue };
            for j in (0..OV_SLOTS).filter(|j| block_of(slot_at(*j), finer) == *b) {
                // The picture of that moment, else the nearest within half a slot.
                let k0 = ((slot_at(j) - b) / (finer as i64 * 1000)) as u32;
                let near = (0..=every / 2).flat_map(|d| [k0.checked_add(d), k0.checked_sub(d)]).flatten().find(|k| o.have.get(*k as usize) == Some(&1));
                if let Some(k) = near {
                    sheet.put(j, &f, k, o.tw, o.th);
                }
            }
        }
        sheet
    };
    if !sheet.have.contains(&1) {
        return Ok(None);
    }
    let tmp = jpg.with_extension("jpg.tmp");
    std::fs::write(&tmp, crate::imgutil::encode_jpeg(&sheet.rgb, Sheet::W, sheet.rgb.len() as u32 / 3 / Sheet::W, 72)?)?;
    std::fs::rename(&tmp, &jpg)?;
    let o = Overview { name: format!("{stem}.jpg"), have: sheet.have, tw: OV_TW, th: sheet.th, aspect: sheet.aspect };
    let tmp = side.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec(&o)?)?;
    std::fs::rename(&tmp, &side)?;
    // Older versions of this sheet are no use now.
    if let Ok(rd) = std::fs::read_dir(dir(camera_dir)) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if n.starts_with(&format!("ov-{step}-{block}-")) && !n.starts_with(&format!("ov-{stem}.")) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    Ok(Some(o))
}

/// Days whose sheets are to be made, the newest first (`done`: what was made or found, by its version). A day that
/// got pictures in the last few minutes waits: older footage is still being pictured.
fn days_to_make(cams: &[(String, PathBuf)], done: &HashMap<(String, i64), u64>) -> Vec<(String, PathBuf, i64, u64)> {
    let step = OV_STEPS[1];
    let now = Local::now().timestamp_millis();
    let mut out = Vec::new();
    for i in 0..OV_DAYS {
        let block = block_of(now, step) - i * block_ms(step);
        for (id, dir) in cams {
            let v = overview_version(id, dir, step, block);
            let fresh = || hours_of(id, dir, step, block).iter().flat_map(|m| m.pv.iter()).any(|p| *p as i64 > now - 600_000);
            if v > 0 && done.get(&(id.clone(), block)) != Some(&v) && !fresh() {
                out.push((id.clone(), dir.clone(), block, v));
            }
        }
    }
    out
}
/// Older days are made when someone looks at them.
const OV_DAYS: i64 = 31;

/// Make some of those sheets: a few seconds' worth, only while the computer is quiet and nobody watches recordings.
fn make_overviews(todo: &mut Vec<(String, PathBuf, i64, u64)>, done: &mut HashMap<(String, i64), u64>) {
    let start = Instant::now();
    while !todo.is_empty() && start.elapsed() < Duration::from_secs(4) && crate::load::cpu() <= 82 && !crate::vstore::watching() {
        let (id, dir, block, v) = todo.remove(0);
        if let Err(e) = overview(&id, &dir, OV_STEPS[1], block) {
            tracing::debug!("time-lapse previews: {id}: no overview ({e:#})");
        }
        done.insert((id, block), v);
    }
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
        let at = |s: i64| crate::clock::DateTime::from_timestamp(1_800_000_000 + s, 0).unwrap().with_timezone(&Local);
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
            let five = crate::clock::Duration::seconds(5);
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
    fn overviews_hold_pictures_further_apart() {
        let dir = std::env::temp_dir().join(format!("gaze-ov-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let day = 20_000 * block_ms(900);
        let fill = |h: i64, slots: std::ops::Range<i64>| {
            let mut o = Open::new(h, 10, (64, 36), 16.0 / 9.0);
            for s in slots {
                assert!(o.put(h + s * 10_000, &tile_jpeg(s as u8, 64, 36)));
            }
            o.flush("ovcam", &dir).unwrap();
        };
        let ones = |o: &Overview| o.have.iter().enumerate().filter(|(_, x)| **x == 1).map(|(i, _)| i).collect::<Vec<_>>();
        // Pictures in hours 2 and 3 of the day, every 10 s; of hour 5 only the first 20 minutes.
        fill(day + 2 * HOUR_MS, 0..360);
        fill(day + 3 * HOUR_MS, 0..360);
        fill(day + 5 * HOUR_MS, 0..120);
        // A sheet of 4 hours: a picture every 2½ minutes, 24 an hour; hours 2 and 3 are its second half.
        let fine = overview("ovcam", &dir, 150, day).unwrap().expect("4 hours");
        assert_eq!(ones(&fine), (48..96).collect::<Vec<_>>());
        assert_eq!((fine.tw, fine.th), (256, 144));
        let next = overview("ovcam", &dir, 150, day + block_ms(150)).unwrap().expect("the next 4 hours");
        assert_eq!(ones(&next), (24..33).collect::<Vec<_>>(), "nothing past the 20 minutes but the slot they end in");
        // The day: a picture every 15 minutes, 4 an hour.
        let ov = overview("ovcam", &dir, 900, day).unwrap().expect("a day");
        assert_eq!(ones(&ov), [8, 9, 10, 11, 12, 13, 14, 15, 20, 21]);
        // The page is told the versions there are, whichever part of the day it asks about, and the files carry them.
        let d = describe("ovcam", &dir, day + 3 * HOUR_MS, day + 4 * HOUR_MS - 1);
        let v = overview_version("ovcam", &dir, 900, day);
        assert_eq!(d["ov"]["900"], serde_json::json!([[day, v]]));
        assert_eq!(ov.name, format!("900-{day}-{v}.jpg"));
        assert!(dir.join(".scrub").join(format!("ov-{}", ov.name)).is_file());
        // The right picture is in its place: slot 8 is the first of hour 2, slot 9 that of 15 minutes on.
        let f = crate::imgutil::decode_jpeg(&std::fs::read(overview_file(&dir, &ov.name).unwrap()).unwrap()).unwrap();
        let at = |j: u32| f.rgb[((((j / 10) * 144 + 72) * f.width + (j % 10) * 256 + 4) * 3) as usize] as i32;
        assert!((at(9) - at(8) - 90).abs() < 12, "{} {}", at(8), at(9));
        // Asked again: what is there. Another hour: a new version, the older one goes.
        assert_eq!(overview("ovcam", &dir, 900, day).unwrap().unwrap(), ov);
        fill(day + 9 * HOUR_MS, 0..360);
        let newer = overview("ovcam", &dir, 900, day).unwrap().unwrap();
        // (Its four, and the start of the next hour from the pictures just before it.)
        assert_eq!(ones(&newer).len(), 15);
        assert!(newer.name != ov.name && !overview_file(&dir, &ov.name).unwrap().exists());
        // A day with nothing: none. Not the start of a sheet: refused.
        assert!(overview("ovcam", &dir, 900, day + 5 * block_ms(900)).unwrap().is_none());
        assert!(overview("ovcam", &dir, 900, day + HOUR_MS).is_err() && overview("ovcam", &dir, 7, day).is_err());
        assert!(overview_file(&dir, "../x.jpg").is_none() && overview_file(&dir, "123-4.jpg").is_some());
        // They go with the footage; those of older versions of GAZE always.
        std::fs::write(dir.join(".scrub").join(format!("ov-{day}-5.jpg")), "x").unwrap();
        prune(&dir, day + 6 * HOUR_MS);
        let left = |n: &str| overview_file(&dir, n).unwrap().exists();
        assert!(left(&newer.name) && !left(&fine.name) && !left(&format!("{day}-5.jpg")));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
