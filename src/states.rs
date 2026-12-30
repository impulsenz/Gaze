//! Learned states: teach GAZE to tell what a camera sees apart, from a few
//! examples you show it. "Garage door: open / closed", "Bin: out / in",
//! "Gate", "Porch light", "Car in the driveway".
//!
//! You choose a camera and (optionally) the piece of the picture that
//! matters, then press *Add example* while the scene is in each state. GAZE
//! turns each example into CLIP numbers (`clip.rs`, the model description
//! search already uses: no training, nothing leaves this computer) and, every
//! few seconds, compares the camera's current picture with the examples:
//! the closest label wins. A change must be seen twice in a row before it
//! counts, so a passing shadow doesn't flip it.
//! Changing what a state was taught (examples, labels, the area) can change
//! its answer though the scene didn't: the next clear answer after that is a
//! quiet new start (`teaching`), not logged or told.
//!
//! The result is shown on the page, sent to MQTT (so Home Assistant gets a
//! sensor) and, if asked, notified when it changes. It never touches
//! recording, detection or alerts. Kept in `nvr-data/states.json`, example
//! pictures in `nvr-data/states/<id>/`.
//!
//! Each confirmed change is logged (`history.jsonl` in the state's folder,
//! with a small picture of the area, `h-<time>.jpg`), so the page can draw a
//! timeline of the state (`StateStore::history`) and mark the changes on the
//! recordings' timelines (◆). The log goes with the footage: kept as long as
//! the camera's recordings (`storage::others_kept_from`, at most
//! `HISTORY_DAYS`), and emptied by Delete all footage; the states themselves
//! and their examples stay (`StateStore::tidy_history`).

use crate::clock::{DateTime, Local};
use crate::sync::{MutexExt, RwLockExt};
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

/// Examples kept per label (more adds little and costs time).
pub const MAX_EXAMPLES: usize = 20;
/// A label needs at least this much resemblance to count at all.
const MIN_SCORE: f32 = 0.5;
/// How much closer the best label must be than the runner-up. CLIP pictures
/// of the same scene are all very similar, so this is small.
const MIN_MARGIN: f32 = 0.01;
/// Examples of a label this close to its best match count with it; the
/// rest (pictures of the same state in other light, say) are left out.
const NEAR: f32 = 0.03;
/// Days of changes kept in a state's log at most (less when the camera's
/// footage is kept for less: `StateStore::tidy_history`).
pub const HISTORY_DAYS: i64 = 90;
/// Width of the area picture kept with each change.
const HISTORY_PIC: u32 = 240;

/// One confirmed change of a state (a line of `history.jsonl`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Change {
    pub at: DateTime<Local>,
    /// The state before (None: not known, e.g. the first look ever).
    #[serde(default)]
    pub from: Option<String>,
    pub to: String,
    /// The area's picture when it changed (file in the state's folder), or "".
    #[serde(default)]
    pub pic: String,
}

/// Readings in a row that must agree before the state changes.
const CONFIRM: u8 = 2;
/// The picture model looks at 224 × 224 pixels. An area that would be
/// smaller than this in the 640-px analysis picture is cut from the main
/// stream instead, so a small detail (a bin, a light) stays sharp.
const SHARP_PX: f32 = 224.0;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Example {
    /// CLIP numbers, f32 little-endian, base64.
    pub v: String,
    /// Picture file name in the state's folder.
    pub thumb: String,
    /// The picture model that made `v` ("" = the recommended one, see
    /// `clip::tag`): another model's numbers are made again from `thumb`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub m: String,
    /// The whole camera picture the example was taken from (full quality,
    /// `<t>.full.jpg`), so a new area can be cut from it; "" for examples
    /// taken before GAZE kept it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub full: String,
}

/// `Example.m` of an example cut to a new area: its numbers are made again
/// (`renew_examples`) before it counts.
const RECUT: &str = "!area";

/// The smallest picture (shorter side, pixels) an old example may be cut
/// down to when there is no whole picture to cut it from.
const MIN_CUT_PX: u32 = 48;

/// Where `new` lies in a picture of `old` (both fractions of the camera's
/// picture; None = all of it), or None if it doesn't lie inside it.
fn inside(old: Option<[f32; 4]>, new: Option<[f32; 4]>) -> Option<[f32; 4]> {
    let [nx, ny, nw, nh] = new.unwrap_or([0.0, 0.0, 1.0, 1.0]);
    let [ox, oy, ow, oh] = old.unwrap_or([0.0, 0.0, 1.0, 1.0]);
    let e = 0.002;
    if nx + e < ox || ny + e < oy || nx + nw > ox + ow + e || ny + nh > oy + oh + e {
        return None;
    }
    Some([((nx - ox) / ow).max(0.0), ((ny - oy) / oh).max(0.0), (nw / ow).min(1.0), (nh / oh).min(1.0)])
}

/// What changing the area does to the examples: how many are cut to the new
/// area, and how many can't be (taken before GAZE kept whole pictures, and
/// the new area isn't inside the old one, or too small in its picture).
#[derive(Debug, Clone, Copy, Default, Serialize, PartialEq)]
pub struct Recut {
    pub kept: usize,
    pub lost: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LabelSet {
    pub name: String,
    #[serde(default)]
    pub examples: Vec<Example>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct State {
    pub id: String,
    pub camera: String,
    pub name: String,
    /// The piece of the picture that matters: x, y, width, height as 0..1.
    /// When painted (`mask`), the painted shape's bounding box.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<[f32; 4]>,
    /// The painted area (a motion-mask style grid, `config::decode_mask`):
    /// inside `region`, what isn't painted is greyed out before the picture
    /// model looks. "" = all of `region` (and states made before painting).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mask: String,
    /// Seconds between looks.
    #[serde(default = "default_interval")]
    pub interval_secs: u32,
    /// Notify when it changes from one known state to another.
    #[serde(default)]
    pub notify: bool,
    #[serde(default)]
    pub labels: Vec<LabelSet>,
}

fn default_interval() -> u32 {
    10
}

impl State {
    /// Needs two labels with examples to tell anything apart.
    pub fn ready(&self) -> bool {
        self.labels.iter().filter(|l| !l.examples.is_empty()).count() >= 2
    }
}

/// What the latest looks say.
#[derive(Debug, Clone, Serialize, Default)]
pub struct Current {
    /// The confirmed state (None: not known yet).
    pub label: Option<String>,
    /// How close the best label was (0..1) at the last look.
    pub score: f32,
    pub since: Option<DateTime<Local>>,
    pub checked: Option<DateTime<Local>>,
    /// Why there is no answer, when there isn't.
    pub note: String,
    /// How long the last look took (picture + model), in milliseconds.
    pub took_ms: u32,
    /// The last look used the main stream's full-quality picture.
    pub hd: bool,
}

pub struct StateStore {
    file: PathBuf,
    pub dir: PathBuf,
    items: RwLock<Vec<State>>,
    current: Mutex<HashMap<String, Current>>,
    /// States someone asked to check now (page, Home Assistant).
    asked: Mutex<std::collections::HashSet<String>>,
    wake: tokio::sync::Notify,
    /// Goes up whenever a state's answer changes: sent with the page's
    /// status, so the page asks for the states again at once.
    changes: std::sync::atomic::AtomicU64,
    /// Held while a change log is rewritten (a change logged while it is
    /// tidied would otherwise be lost).
    history_lock: Mutex<()>,
}

pub fn pack(v: &[f32]) -> String {
    use base64::Engine;
    let b: Vec<u8> = v.iter().flat_map(|x| x.to_le_bytes()).collect();
    base64::engine::general_purpose::STANDARD.encode(b)
}

pub fn unpack(s: &str) -> Vec<f32> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.decode(s).map(|b| b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()).unwrap_or_default()
}

fn cosine(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let (mut d, mut na, mut nb) = (0f32, 0f32, 0f32);
    for (x, y) in a.iter().zip(b) {
        d += x * y;
        na += x * x;
        nb += y * y;
    }
    d / (na.sqrt() * nb.sqrt()).max(1e-6)
}

// ---------- the decision ----------

#[derive(Debug, Clone, PartialEq)]
pub struct Verdict {
    pub label: Option<String>,
    pub score: f32,
    pub margin: f32,
}

/// Compare one picture's numbers with every label's examples. A label's
/// score is the mean of its closest (up to three) examples, so one odd
/// example can't decide on its own and a label with many examples isn't
/// favoured over one with few.
pub fn classify(labels: &[(String, Vec<Vec<f32>>)], v: &[f32]) -> Verdict {
    let mut scored: Vec<(&str, f32)> = labels
        .iter()
        .filter(|(_, ex)| !ex.is_empty())
        .map(|(name, ex)| {
            let mut s: Vec<f32> = ex.iter().map(|e| cosine(e, v)).collect();
            s.sort_by(|a, b| b.total_cmp(a));
            // The closest example, averaged only with the others that look
            // about as alike (up to 3): a state taught by day and at night
            // is scored by the pictures of the light it's in now, not
            // pulled down by the rest.
            let top: Vec<f32> = s.iter().take(3).copied().take_while(|x| s[0] - x <= NEAR).collect();
            (name.as_str(), top.iter().sum::<f32>() / top.len() as f32)
        })
        .collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1));
    match scored.as_slice() {
        [] | [_] => Verdict { label: None, score: 0.0, margin: 0.0 },
        [best, second, ..] => {
            let margin = best.1 - second.1;
            let ok = best.1 >= MIN_SCORE && margin >= MIN_MARGIN;
            Verdict { label: ok.then(|| best.0.to_string()), score: best.1, margin }
        }
    }
}

/// What a state's answer depends on besides the picture: its area, its
/// labels and their examples (and the picture model they were made with).
/// When this changes, the answer may change though the scene didn't.
fn teaching(s: &State) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.region.map(|r| r.map(f32::to_bits)).hash(&mut h);
    s.mask.hash(&mut h);
    for l in &s.labels {
        l.name.hash(&mut h);
        for e in &l.examples {
            (&e.thumb, &e.m).hash(&mut h);
        }
    }
    h.finish()
}

/// A change counts once it has been seen `CONFIRM` times in a row.
#[derive(Debug, Default)]
pub struct Debounce {
    pending: Option<(String, u8)>,
}

impl Debounce {
    /// A change has been seen but not yet confirmed.
    pub fn pending(&self) -> bool {
        self.pending.is_some()
    }

    /// Feed one look. Returns the label to switch to, when it's time.
    pub fn feed(&mut self, current: Option<&str>, seen: Option<&str>) -> Option<String> {
        match seen {
            // Undecided looks change nothing and cancel a half-way change.
            None => {
                self.pending = None;
                None
            }
            Some(l) if Some(l) == current => {
                self.pending = None;
                None
            }
            Some(l) => {
                let n = match &self.pending {
                    Some((p, n)) if p == l => n + 1,
                    _ => 1,
                };
                if n >= CONFIRM {
                    self.pending = None;
                    Some(l.to_string())
                } else {
                    self.pending = Some((l.to_string(), n));
                    None
                }
            }
        }
    }
}

// ---------- the store ----------

/// What the page gets (no numbers).
#[derive(Debug, Clone, Serialize)]
pub struct StateInfo {
    pub id: String,
    pub camera: String,
    pub name: String,
    pub region: Option<[f32; 4]>,
    pub mask: String,
    pub interval_secs: u32,
    pub notify: bool,
    pub ready: bool,
    pub labels: Vec<LabelInfo>,
    pub current: Current,
}

#[derive(Debug, Clone, Serialize)]
pub struct LabelInfo {
    pub name: String,
    /// Example picture file names.
    pub examples: Vec<String>,
}

fn clean(s: &str, what: &str) -> Result<String> {
    let s = s.trim();
    if s.is_empty() || s.chars().count() > 40 || s.chars().any(|c| c.is_control()) {
        bail!("{what}: 1 to 40 characters");
    }
    Ok(s.to_string())
}

/// A painted area: its cells and its bounding box (None when nothing is
/// painted).
fn painted(mask: &str) -> Result<Option<(Vec<bool>, [f32; 4])>> {
    use crate::config::{MASK_H, MASK_W};
    if mask.trim().is_empty() {
        return Ok(None);
    }
    let cells = crate::config::decode_mask(mask).ok_or_else(|| anyhow::anyhow!("the painted area can't be read"))?;
    let on: Vec<(usize, usize)> = (0..cells.len()).filter(|&i| cells[i]).map(|i| (i % MASK_W, i / MASK_W)).collect();
    if on.is_empty() {
        return Ok(None);
    }
    let (x0, x1) = (on.iter().map(|p| p.0).min().unwrap_or(0), on.iter().map(|p| p.0).max().unwrap_or(0));
    let (y0, y1) = (on.iter().map(|p| p.1).min().unwrap_or(0), on.iter().map(|p| p.1).max().unwrap_or(0));
    // (At least a little: the area must be something the model can see.)
    let (w, h) = (((x1 - x0 + 1).max(4)) as f32 / MASK_W as f32, ((y1 - y0 + 1).max(3)) as f32 / MASK_H as f32);
    let (x, y) = ((x0 as f32 / MASK_W as f32).min(1.0 - w), (y0 as f32 / MASK_H as f32).min(1.0 - h));
    Ok(Some((cells, [x, y, w, h])))
}

/// `f`, a picture of `region` of the camera's picture: what isn't painted
/// in `cells` greyed out (so only the painted shape counts).
fn grey_outside(f: &crate::imgutil::Frame, region: [f32; 4], cells: &[bool]) -> crate::imgutil::Frame {
    use crate::config::{MASK_H, MASK_W};
    let [rx, ry, rw, rh] = region;
    let mut rgb = f.rgb.as_ref().clone();
    for py in 0..f.height as usize {
        let cy = (((ry + (py as f32 + 0.5) / f.height as f32 * rh) * MASK_H as f32) as usize).min(MASK_H - 1);
        for px in 0..f.width as usize {
            let cx = (((rx + (px as f32 + 0.5) / f.width as f32 * rw) * MASK_W as f32) as usize).min(MASK_W - 1);
            if !cells[cy * MASK_W + cx] {
                let i = (py * f.width as usize + px) * 3;
                rgb[i..i + 3].copy_from_slice(&[128, 128, 128]);
            }
        }
    }
    crate::imgutil::Frame { width: f.width, height: f.height, rgb: Arc::new(rgb) }
}

/// The state's area as given: a painted mask (its box becomes the region)
/// or a region (box) alone.
fn area_ok(region: Option<[f32; 4]>, mask: &str) -> Result<(Option<[f32; 4]>, String)> {
    match painted(mask)? {
        Some((_, b)) => Ok((Some(b), mask.trim().to_string())),
        None => Ok((region_ok(region)?, String::new())),
    }
}

fn region_ok(r: Option<[f32; 4]>) -> Result<Option<[f32; 4]>> {
    let Some([x, y, w, h]) = r else { return Ok(None) };
    if [x, y, w, h].iter().any(|v| !v.is_finite()) || x < 0.0 || y < 0.0 || w < 0.02 || h < 0.02 || x + w > 1.001 || y + h > 1.001 {
        bail!("the area must lie inside the picture");
    }
    Ok(Some([x, y, w, h]))
}

impl StateStore {
    pub fn open(data_dir: &Path) -> Self {
        let file = data_dir.join("states.json");
        let items = crate::sync::read_json(&file).unwrap_or_default();
        Self {
            file,
            dir: data_dir.join("states"),
            items: RwLock::new(items),
            current: Mutex::new(HashMap::new()),
            asked: Mutex::new(Default::default()),
            wake: tokio::sync::Notify::new(),
            changes: Default::default(),
            history_lock: Mutex::new(()),
        }
    }

    fn save(&self) -> Result<()> {
        let b = serde_json::to_vec_pretty(&*self.items.reader())?;
        crate::sync::write_atomic(&self.file, &b)?;
        Ok(())
    }

    /// For a backup: `states.json` and every example picture, as
    /// `states/<id>/<file>`.
    pub fn export(&self) -> (Vec<u8>, Vec<(String, Vec<u8>)>) {
        let items = self.all();
        let mut pictures = Vec::new();
        for s in &items {
            for e in s.labels.iter().flat_map(|l| &l.examples) {
                for f in [&e.thumb, &e.full].into_iter().filter(|f| !f.is_empty()) {
                    if let Ok(b) = std::fs::read(self.dir.join(&s.id).join(f)) {
                        pictures.push((format!("states/{}/{}", s.id, f), b));
                    }
                }
            }
        }
        (serde_json::to_vec_pretty(&items).unwrap_or_default(), pictures)
    }

    /// From a backup: states in it replace those with the same id here
    /// (others here are kept); `picture(id, file)` gives an example
    /// picture's bytes. An example whose picture is missing keeps working
    /// (it is the numbers that count) but shows no picture. Returns how
    /// many were brought in.
    pub fn import(&self, json: &[u8], picture: impl Fn(&str, &str) -> Option<Vec<u8>>) -> Result<usize> {
        let incoming: Vec<State> = serde_json::from_slice(json)?;
        let ok = |s: &str| !s.is_empty() && s.len() <= 80 && !s.contains(['/', '\\', ':']) && !s.starts_with('.');
        let mut n = 0;
        {
            let mut items = self.items.writer();
            for s in incoming {
                if !ok(&s.id) || !s.labels.iter().flat_map(|l| &l.examples).all(|e| ok(&e.thumb) && (e.full.is_empty() || ok(&e.full))) {
                    continue;
                }
                let dir = self.dir.join(&s.id);
                std::fs::create_dir_all(&dir)?;
                for e in s.labels.iter().flat_map(|l| &l.examples) {
                    for f in [&e.thumb, &e.full].into_iter().filter(|f| !f.is_empty()) {
                        if let Some(b) = picture(&s.id, f) {
                            std::fs::write(dir.join(f), b)?;
                        }
                    }
                }
                self.current.locked().remove(&s.id);
                items.retain(|x| x.id != s.id);
                items.push(s);
                n += 1;
            }
        }
        self.save()?;
        Ok(n)
    }

    pub fn all(&self) -> Vec<State> {
        self.items.reader().clone()
    }

    pub fn get(&self, id: &str) -> Option<State> {
        self.items.reader().iter().find(|s| s.id == id).cloned()
    }

    pub fn info(&self, s: &State) -> StateInfo {
        StateInfo {
            id: s.id.clone(),
            camera: s.camera.clone(),
            name: s.name.clone(),
            region: s.region,
            mask: s.mask.clone(),
            interval_secs: s.interval_secs,
            notify: s.notify,
            ready: s.ready(),
            labels: s.labels.iter().map(|l| LabelInfo { name: l.name.clone(), examples: l.examples.iter().map(|e| e.thumb.clone()).collect() }).collect(),
            current: self.current.locked().get(&s.id).cloned().unwrap_or_default(),
        }
    }

    pub fn current(&self, id: &str) -> Current {
        self.current.locked().get(id).cloned().unwrap_or_default()
    }

    pub fn create(&self, camera: &str, name: &str, region: Option<[f32; 4]>, interval_secs: u32, notify: bool, labels: &[String]) -> Result<String> {
        let name = clean(name, "name")?;
        let mut ls: Vec<LabelSet> = Vec::new();
        for l in labels {
            let l = clean(l, "state name")?;
            if ls.iter().any(|x| x.name.eq_ignore_ascii_case(&l)) {
                bail!("two states are called \"{l}\"");
            }
            ls.push(LabelSet { name: l, examples: Vec::new() });
        }
        if self.items.reader().len() >= 50 {
            bail!("at most 50 learned states");
        }
        use rand_core::RngCore;
        let mut b = [0u8; 6];
        rand_core::OsRng.fill_bytes(&mut b);
        let id: String = b.iter().map(|x| format!("{x:02x}")).collect();
        let s = State {
            id: id.clone(),
            camera: camera.to_string(),
            name,
            region: region_ok(region)?,
            mask: String::new(),
            interval_secs: interval_secs.clamp(2, 3600),
            notify,
            labels: ls,
        };
        self.items.writer().push(s);
        self.save()?;
        Ok(id)
    }

    /// An example's picture of `new` (None = the whole camera picture): cut
    /// from the whole picture kept with it, else from its own picture of
    /// `old` when `new` lies inside that and stays big enough.
    /// `old_mask` / `new_mask`: the painted areas ("" = all of the region).
    fn cut(&self, id: &str, e: &Example, (old, old_mask): (Option<[f32; 4]>, &str), (new, new_mask): (Option<[f32; 4]>, &str)) -> Option<crate::imgutil::Frame> {
        let dir = self.dir.join(id);
        let read = |f: &str| crate::imgutil::decode_jpeg(&std::fs::read(dir.join(f)).ok()?).ok();
        let shape = |f: crate::imgutil::Frame| match (painted(new_mask).ok().flatten(), new) {
            (Some((cells, _)), Some(r)) => grey_outside(&f, r, &cells),
            _ => f,
        };
        if !e.full.is_empty()
            && let Some(f) = read(&e.full)
        {
            return Some(shape(match new {
                Some([x, y, w, h]) => f.crop(x, y, w, h),
                None => f,
            }));
        }
        // From the example's own picture: only what it showed (inside the
        // old box, and painted then if it was painted).
        let [x, y, w, h] = inside(old, new)?;
        if let (Some((was, _)), Some((now, _))) = (painted(old_mask).ok().flatten(), painted(new_mask).ok().flatten())
            && now.iter().zip(&was).any(|(n, w)| *n && !*w)
        {
            return None;
        }
        let c = read(&e.thumb)?.crop(x, y, w, h);
        (c.width.min(c.height) >= MIN_CUT_PX).then(|| shape(c))
    }

    /// Changing the area to `new`: what would happen to the examples
    /// (nothing is changed).
    pub fn recut_preview(&self, id: &str, new: Option<[f32; 4]>, mask: &str) -> Result<Recut> {
        let s = self.get(id).ok_or_else(|| anyhow::anyhow!("no such state"))?;
        let (new, mask) = area_ok(new, mask)?;
        if s.region == new && s.mask == mask {
            return Ok(Recut::default());
        }
        let mut r = Recut::default();
        for e in s.labels.iter().flat_map(|l| &l.examples) {
            if self.cut(id, e, (s.region, &s.mask), (new, &mask)).is_some() {
                r.kept += 1;
            } else {
                r.lost += 1;
            }
        }
        Ok(r)
    }

    /// Change a state's settings. A changed area cuts each example's
    /// picture to the new area (`cut`) and has its numbers made again;
    /// an example that can't be cut is removed (the page asks first, from
    /// `recut_preview`).
    pub fn update(&self, id: &str, name: &str, region: Option<[f32; 4]>, mask: &str, interval_secs: u32, notify: bool) -> Result<Recut> {
        let name = clean(name, "name")?;
        let (region, mask) = area_ok(region, mask)?;
        let before = self.get(id).ok_or_else(|| anyhow::anyhow!("no such state"))?;
        let mut done = Recut::default();
        // New pictures first (written under new names), then the change.
        let mut cuts: HashMap<String, String> = HashMap::new();
        let moved = before.region != region || before.mask != mask;
        if moved {
            let d = self.dir.join(id);
            let mut n = Local::now().timestamp_millis();
            for e in before.labels.iter().flat_map(|l| &l.examples) {
                let Some(f) = self.cut(id, e, (before.region, &before.mask), (region, &mask)) else { continue };
                let file = loop {
                    n += 1;
                    let f = format!("{n}.jpg");
                    if !d.join(&f).exists() {
                        break f;
                    }
                };
                std::fs::write(d.join(&file), f.fit(240).jpeg(80)?)?;
                cuts.insert(e.thumb.clone(), file);
            }
        }
        let mut gone: Vec<String> = Vec::new();
        {
            let mut it = self.items.writer();
            let s = it.iter_mut().find(|s| s.id == id).ok_or_else(|| anyhow::anyhow!("no such state"))?;
            s.name = name;
            s.interval_secs = interval_secs.clamp(2, 3600);
            s.notify = notify;
            if moved {
                s.region = region;
                s.mask = mask;
                for l in &mut s.labels {
                    l.examples.retain_mut(|e| match cuts.get(&e.thumb) {
                        Some(new) => {
                            gone.push(std::mem::replace(&mut e.thumb, new.clone()));
                            e.m = RECUT.to_string();
                            done.kept += 1;
                            true
                        }
                        None => {
                            gone.push(e.thumb.clone());
                            gone.extend((!e.full.is_empty()).then(|| e.full.clone()));
                            done.lost += 1;
                            false
                        }
                    });
                }
            }
        }
        self.current.locked().remove(id);
        self.save()?;
        // (Only once the new list is saved: the old pictures of the area.)
        for f in gone {
            if !f.contains(['/', '\\']) && !f.contains("..") {
                let _ = std::fs::remove_file(self.dir.join(id).join(f));
            }
        }
        if done != Recut::default() {
            tracing::info!("learned states: {}: area changed, {} example(s) cut to it, {} removed", before.name, done.kept, done.lost);
        }
        Ok(done)
    }

    pub fn delete(&self, id: &str) -> Result<()> {
        self.items.writer().retain(|s| s.id != id);
        self.current.locked().remove(id);
        let _ = std::fs::remove_dir_all(self.dir.join(id));
        self.save()
    }

    /// Add an example to a label (created if new).
    /// `whole`: the whole camera picture it was taken from (kept so the
    /// area can be changed later without losing the example).
    pub fn add_example(&self, id: &str, label: &str, v: &[f32], jpeg: &[u8], whole: Option<&[u8]>, model: &str) -> Result<()> {
        let label = clean(label, "state name")?;
        let file = {
            let mut it = self.items.writer();
            let s = it.iter_mut().find(|s| s.id == id).ok_or_else(|| anyhow::anyhow!("no such state"))?;
            let pos = match s.labels.iter().position(|l| l.name.eq_ignore_ascii_case(&label)) {
                Some(p) => p,
                None => {
                    if s.labels.len() >= 8 {
                        bail!("at most 8 states per item");
                    }
                    s.labels.push(LabelSet { name: label.clone(), examples: Vec::new() });
                    s.labels.len() - 1
                }
            };
            if s.labels[pos].examples.len() >= MAX_EXAMPLES {
                bail!("{} examples already: remove one first", MAX_EXAMPLES);
            }
            // (Unique in the state: two added in the same millisecond.)
            let mut t = Local::now().timestamp_millis();
            while s.labels.iter().flat_map(|l| &l.examples).any(|e| e.thumb == format!("{t}.jpg")) {
                t += 1;
            }
            let file = format!("{t}.jpg");
            let full = if whole.is_some() { format!("{t}.full.jpg") } else { String::new() };
            let l = &mut s.labels[pos];
            l.examples.push(Example { v: pack(v), thumb: file.clone(), m: model.to_string(), full: full.clone() });
            (file, full)
        };
        let (file, full) = file;
        let d = self.dir.join(id);
        std::fs::create_dir_all(&d)?;
        std::fs::write(d.join(&file), jpeg)?;
        if let Some(w) = whole {
            std::fs::write(d.join(&full), w)?;
        }
        self.current.locked().remove(id);
        self.save()
    }

    /// Examples whose numbers another picture model made (the setting was
    /// changed): made again with `clip` from their pictures. The state as it
    /// is now, if anything changed.
    pub async fn renew_examples(&self, id: &str, model: &str, clip: &Arc<crate::clip::Clip>) -> Result<Option<State>> {
        let Some(s) = self.get(id) else { return Ok(None) };
        let old: Vec<Example> = s.labels.iter().flat_map(|l| &l.examples).filter(|e| e.m != model).cloned().collect();
        if old.is_empty() {
            return Ok(None);
        }
        let (dir, c, st) = (self.dir.join(id), clip.clone(), s.clone());
        let made = tokio::task::spawn_blocking(move || -> Vec<(String, Vec<f32>)> {
            let read = |f: &str| crate::imgutil::decode_jpeg(&std::fs::read(dir.join(f)).ok()?).ok();
            old.into_iter()
                .filter_map(|e| {
                    // The area cut from the whole picture (as a new example
                    // would be), else the example's own picture.
                    let f = (!e.full.is_empty()).then(|| read(&e.full)).flatten().map(|w| piece(&st, &w)).or_else(|| read(&e.thumb))?;
                    Some((e.thumb, c.region(&f).ok()?))
                })
                .collect()
        })
        .await?;
        if made.is_empty() {
            return Ok(None);
        }
        {
            let mut it = self.items.writer();
            let Some(s) = it.iter_mut().find(|s| s.id == id) else { return Ok(None) };
            for e in s.labels.iter_mut().flat_map(|l| l.examples.iter_mut()) {
                if let Some((_, v)) = made.iter().find(|(t, _)| *t == e.thumb) {
                    e.v = pack(v);
                    e.m = model.to_string();
                }
            }
            // (A picture that can't be read any more: its example is kept but
            // doesn't count while this model is chosen — see `run`.)
        }
        tracing::info!("learned states: {} example(s) made again with the new picture model", made.len());
        self.current.locked().remove(id);
        self.save()?;
        Ok(self.get(id))
    }

    pub fn remove_example(&self, id: &str, thumb: &str) -> Result<()> {
        let mut files = vec![thumb.to_string()];
        {
            let mut it = self.items.writer();
            let s = it.iter_mut().find(|s| s.id == id).ok_or_else(|| anyhow::anyhow!("no such state"))?;
            for l in &mut s.labels {
                l.examples.retain(|e| {
                    if e.thumb == thumb && !e.full.is_empty() {
                        files.push(e.full.clone());
                    }
                    e.thumb != thumb
                });
            }
            s.labels.retain(|l| !l.examples.is_empty());
        }
        // (The names are file names we made: never a path.)
        for f in files {
            if !f.contains(['/', '\\']) && !f.contains("..") {
                let _ = std::fs::remove_file(self.dir.join(id).join(f));
            }
        }
        self.current.locked().remove(id);
        self.save()
    }

    /// An example picture's path (only a file the state lists).
    pub fn example_path(&self, id: &str, thumb: &str) -> Option<PathBuf> {
        let s = self.get(id)?;
        s.labels.iter().any(|l| l.examples.iter().any(|e| e.thumb == thumb)).then(|| self.dir.join(id).join(thumb))
    }

    fn history_file(&self, id: &str) -> PathBuf {
        self.dir.join(id).join("history.jsonl")
    }

    /// The logged changes, oldest first (all kept: `HISTORY_DAYS`).
    pub fn history(&self, id: &str) -> Vec<Change> {
        let Ok(text) = std::fs::read_to_string(self.history_file(id)) else { return Vec::new() };
        text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
    }

    /// Log a change (with the area's picture), dropping what is older than
    /// `HISTORY_DAYS` and its pictures.
    pub fn record_change(&self, id: &str, c: Change, pic: Option<&[u8]>) -> Result<()> {
        if self.get(id).is_none() {
            bail!("no such state");
        }
        let dir = self.dir.join(id);
        std::fs::create_dir_all(&dir)?;
        // (Before the picture is written: a tidy meanwhile would take it for one no line names.)
        let _one = self.history_lock.locked();
        let mut c = c;
        if let Some(jpg) = pic {
            let name = format!("h-{}.jpg", c.at.timestamp_millis());
            std::fs::write(dir.join(&name), jpg)?;
            c.pic = name;
        }
        let cutoff = c.at - crate::clock::Duration::days(HISTORY_DAYS);
        let mut all = self.history(id);
        let (old, mut keep): (Vec<Change>, Vec<Change>) = all.drain(..).partition(|x| x.at < cutoff);
        for x in old.iter().filter(|x| !x.pic.is_empty()) {
            let _ = std::fs::remove_file(dir.join(&x.pic));
        }
        keep.push(c);
        let text: String = keep.iter().filter_map(|x| serde_json::to_string(x).ok()).map(|l| l + "\n").collect();
        crate::sync::write_atomic(&self.history_file(id), text.as_bytes())?;
        Ok(())
    }

    /// Drop the logged changes from before `from(camera)` (None keeps them;
    /// never more than `HISTORY_DAYS`), with their pictures, and pictures no
    /// line names any more. Changes at a time an Evidence Locker case holds
    /// stay. The states and their examples are left as they are. Returns how
    /// many changes went.
    pub fn tidy_history(&self, from: impl Fn(&str) -> Option<DateTime<Local>>) -> usize {
        let floor = Local::now() - crate::clock::Duration::days(HISTORY_DAYS);
        let mut gone = 0;
        for st in self.all() {
            let cutoff = from(&st.camera).map_or(floor, |f| f.max(floor));
            let _one = self.history_lock.locked();
            let file = self.history_file(&st.id);
            let all: Vec<Change> = match std::fs::read_to_string(&file) {
                Ok(text) => text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect(),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
                // Can't be read just now: it and its pictures are left alone.
                Err(_) => continue,
            };
            let (old, keep): (Vec<Change>, Vec<Change>) = all.into_iter().partition(|c| c.at < cutoff && crate::cases::locks_time(&st.camera, c.at, c.at).is_none());
            let dir = self.dir.join(&st.id);
            if !old.is_empty() {
                let written = if keep.is_empty() {
                    match std::fs::remove_file(&file) {
                        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                        _ => Ok(()),
                    }
                } else {
                    let text: String = keep.iter().filter_map(|x| serde_json::to_string(x).ok()).map(|l| l + "\n").collect();
                    crate::sync::write_atomic(&file, text.as_bytes())
                };
                if let Err(e) = written {
                    tracing::warn!("learned state {}: couldn't tidy its log of changes: {e}", st.name);
                    continue;
                }
                gone += old.len();
            }
            // The pictures of the changes that went, and any no line names (left by an interrupted write).
            let named: std::collections::HashSet<&str> = keep.iter().map(|c| c.pic.as_str()).collect();
            if let Ok(rd) = std::fs::read_dir(&dir) {
                for e in rd.flatten() {
                    let name = e.file_name().to_string_lossy().to_string();
                    let is_change_pic = name.strip_prefix("h-").and_then(|s| s.strip_suffix(".jpg")).is_some_and(|t| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit()));
                    if is_change_pic && !named.contains(name.as_str()) {
                        let _ = std::fs::remove_file(e.path());
                    }
                }
            }
        }
        gone
    }

    /// A change's picture (only a file named in the log).
    pub fn history_pic(&self, id: &str, pic: &str) -> Option<PathBuf> {
        (!pic.is_empty() && self.history(id).iter().any(|c| c.pic == pic)).then(|| self.dir.join(id).join(pic))
    }

    /// After a start (or a new state's first change), what was last logged
    /// stands until a look says otherwise: a restart at night, when the
    /// pictures are too dark to be sure, no longer leaves the state (and its
    /// history) unknown until morning.
    pub fn carry_on_from_history(&self) {
        for st in self.all() {
            if self.current(&st.id).label.is_some() {
                continue;
            }
            if let Some(l) = self.history(&st.id).pop() {
                let mut cur = self.current(&st.id);
                cur.label = Some(l.to);
                cur.since = Some(l.at);
                self.set_current(&st.id, cur);
            }
        }
    }

    fn set_current(&self, id: &str, c: Current) {
        let old = self.current.locked().insert(id.to_string(), c.clone());
        if old.is_none_or(|o| o.label != c.label || o.note != c.note) {
            self.changes.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// How many times an answer has changed (see `changes`).
    pub fn changes(&self) -> u64 {
        self.changes.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Look at this state now, without waiting for its interval; a clear
    /// answer counts straight away (no second look).
    pub fn check_now(&self, id: &str) {
        self.asked.locked().insert(id.to_string());
        self.wake.notify_one();
    }

    fn take_asked(&self) -> std::collections::HashSet<String> {
        std::mem::take(&mut *self.asked.locked())
    }
}

// ---------- the background look ----------

/// The piece of a frame a state looks at.
pub fn piece(s: &State, f: &crate::imgutil::Frame) -> crate::imgutil::Frame {
    match s.region {
        Some(r @ [x, y, w, h]) => {
            let c = f.crop(x, y, w, h);
            match painted(&s.mask).ok().flatten() {
                Some((cells, _)) => grey_outside(&c, r, &cells),
                None => c,
            }
        }
        None => f.clone(),
    }
}

/// A camera's picture right now: the one detection is looking at, or
/// (detection off) a fresh grab from the shared camera connection.
pub async fn current_frame(mgr: &crate::manager::Manager, rt: &crate::manager::CameraRuntime) -> Result<crate::imgutil::Frame> {
    if let Some(f) = rt.detector().and_then(|d| d.latest_frame()) {
        return Ok(f);
    }
    let ffmpeg = mgr.config().server.ffmpeg_path;
    let (w, h) = (640u32, 360u32);
    let rgb = crate::relay::grab_rgb(&rt.relay_sub, &ffmpeg, w, h).await?;
    Ok(crate::imgutil::Frame { width: w, height: h, rgb: Arc::new(rgb) })
}

/// The camera's picture at a moment of its recording (an example taken from the footage: Learned
/// states → ＋ From recordings): from the recording GAZE keeps (full quality when it records that,
/// deep storage included), else from the timeline's sub-stream copy.
pub async fn picture_at(mgr: &crate::manager::Manager, rt: &crate::manager::CameraRuntime, at: DateTime<Local>) -> Result<crate::imgutil::Frame> {
    let ffmpeg = mgr.config().server.ffmpeg_path;
    let mut why = None;
    for (path, off) in footage_at(rt, at, false)? {
        match crate::identify::grab(&ffmpeg, &path, off).await {
            Ok(f) => return Ok(f),
            Err(e) => why = Some(e),
        }
    }
    bail!("couldn't take the picture from the recording: {:#}", why.unwrap_or_else(|| anyhow::anyhow!("no file")))
}

/// The same moment as a JPEG at most `max_w` wide, made by ffmpeg in one go
/// (the "From recordings" pop-up). `quick`: from the timeline's sub-stream
/// copy first (a fraction of the decoding on a 4K camera: for moving
/// through the footage; the example itself is still taken by `picture_at`).
pub async fn picture_jpeg_at(mgr: &crate::manager::Manager, rt: &crate::manager::CameraRuntime, at: DateTime<Local>, quick: bool, max_w: u32) -> Result<Vec<u8>> {
    let ffmpeg = mgr.config().server.ffmpeg_path;
    let mut why = None;
    for (path, off) in footage_at(rt, at, quick)? {
        match crate::identify::grab_jpeg(&ffmpeg, &path, off, max_w).await {
            Ok(j) => return Ok(j),
            Err(e) => why = Some(e),
        }
    }
    bail!("couldn't take the picture from the recording: {:#}", why.unwrap_or_else(|| anyhow::anyhow!("no file")))
}

/// The files with this camera's footage at `at`, each with the seconds into
/// it, to try in turn: the recording GAZE keeps (deep storage included), then
/// the timeline's sub-stream copy; `sub_first`: the copy first.
fn footage_at(rt: &crate::manager::CameraRuntime, at: DateTime<Local>, sub_first: bool) -> Result<Vec<(std::path::PathBuf, f64)>> {
    let tl = crate::storage::timeline_dir(&rt.dir);
    let mut sources = [(rt.dir.clone(), crate::library::recordings_all(rt)), (tl, crate::library::timeline_recordings(rt))];
    if sub_first {
        sources.reverse();
    }
    let (mut found, mut why) = (Vec::new(), None);
    for (dir, recs) in sources {
        let Some(r) = recs.iter().find(|r| r.start <= at && at <= r.end) else { continue };
        match crate::storage::resolve(&dir, &r.name) {
            Ok(path) => found.push((path, (at - r.start).num_milliseconds() as f64 / 1000.0)),
            Err(e) => why = Some(e),
        }
    }
    match (found.is_empty(), why) {
        (false, _) => Ok(found),
        (true, Some(e)) => bail!("couldn't take the picture from the recording: {e:#}"),
        (true, None) => bail!("no recording of this camera at that moment"),
    }
}

/// Whether the state's area, cut from a picture this size, would be too
/// small for the model to see well (see `SHARP_PX`).
pub fn wants_hd(s: &State, w: u32, h: u32) -> bool {
    match s.region {
        Some([_, _, rw, rh]) => (rw * w as f32).min(rh * h as f32) < SHARP_PX,
        None => false,
    }
}

/// The picture a state is judged on (examples and checks alike): the
/// analysis picture, or the main stream's when the area is small and the
/// camera has a separate sub-stream. Returns whether it is the main stream's.
pub async fn picture(mgr: &crate::manager::Manager, rt: &crate::manager::CameraRuntime, s: &State) -> Result<(crate::imgutil::Frame, bool)> {
    let f = current_frame(mgr, rt).await?;
    Ok(sharpen(mgr, rt, s, f).await)
}

/// The main stream's picture instead of `f` when the state needs it (and
/// `f` when that can't be had).
async fn sharpen(mgr: &crate::manager::Manager, rt: &crate::manager::CameraRuntime, s: &State, f: crate::imgutil::Frame) -> (crate::imgutil::Frame, bool) {
    if rt.cfg.has_sub() && wants_hd(s, f.width, f.height) {
        let ffmpeg = mgr.config().server.ffmpeg_path;
        match crate::detect::hd_frame(&rt.relay_main, &ffmpeg).await {
            Ok(hd) => return (hd, true),
            Err(e) => tracing::debug!("learned states: {}: main stream picture: {e:#}", s.name),
        }
    }
    (f, false)
}

/// Runs for as long as GAZE does; idle (and the 420 MB model untouched)
/// until a state has two labels with examples.
pub async fn run(mgr: Arc<crate::manager::Manager>) {
    tokio::time::sleep(Duration::from_secs(30)).await;
    let mut last: HashMap<String, Instant> = HashMap::new();
    let mut debounce: HashMap<String, Debounce> = HashMap::new();
    // What each state was taught at its last look (`teaching`), and the
    // states taught something new since: their next clear answer is a new
    // starting point, not a change in the scene (not logged or told).
    let mut taught: HashMap<String, u64> = HashMap::new();
    let mut retaught: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut failing: std::collections::HashSet<String> = std::collections::HashSet::new();
    loop {
        mgr.states.carry_on_from_history();
        let asked = mgr.states.take_asked();
        let todo: Vec<State> = mgr.states.all().into_iter().filter(|s| s.ready()).collect();
        if todo.is_empty() {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(10)) => {}
                _ = mgr.states.wake.notified() => {}
            }
            continue;
        }
        let models = mgr.data_dir.join("models");
        let model_id = crate::clip::id_of(&mgr.config().ai.states_model);
        let clip = match crate::clip::model(&models, &model_id).await {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!("learned states: {e:#}");
                for s in &todo {
                    mgr.states.set_current(&s.id, Current { note: format!("the picture model isn't ready: {e:#}"), ..Default::default() });
                }
                tokio::time::sleep(Duration::from_secs(120)).await;
                continue;
            }
        };
        // One full-quality picture per camera per round, shared by its states.
        let mut hd_frames: HashMap<String, crate::imgutil::Frame> = HashMap::new();
        for s in todo {
            let now_asked = asked.contains(&s.id);
            // A change seen once is looked at again on the next round (2 s),
            // not after a whole interval: changes show in seconds.
            let half_way = debounce.get(&s.id).is_some_and(|d| d.pending());
            if !now_asked && !half_way && last.get(&s.id).is_some_and(|t| t.elapsed() < Duration::from_secs(s.interval_secs as u64)) {
                continue;
            }
            last.insert(s.id.clone(), Instant::now());
            let Some(rt) = mgr.camera(&s.camera) else {
                mgr.states.set_current(&s.id, Current { note: "this camera was removed".into(), ..Default::default() });
                continue;
            };
            if !now_asked {
                crate::load::wait_for_cpu(85, Duration::from_secs(60)).await;
            }
            let started = Instant::now();
            let got = match current_frame(&mgr, &rt).await {
                Ok(f) => match hd_frames.get(&s.camera) {
                    Some(h) if rt.cfg.has_sub() && wants_hd(&s, f.width, f.height) => Ok((h.clone(), true)),
                    _ => Ok(sharpen(&mgr, &rt, &s, f).await),
                },
                Err(e) => Err(e),
            };
            let (frame, hd) = match got {
                Ok(x) => x,
                Err(e) => {
                    let prev = mgr.states.current(&s.id);
                    mgr.states.set_current(&s.id, Current { note: format!("no picture from the camera: {e:#}"), checked: Some(Local::now()), ..prev });
                    continue;
                }
            };
            if hd {
                hd_frames.insert(s.camera.clone(), frame.clone());
            }
            // (Kept for the notification's picture, if the state changes.)
            let shot = frame.clone();
            // Examples another picture model made numbers of: made again from their pictures.
            let s = match mgr.states.renew_examples(&s.id, &crate::clip::tag(&model_id), &clip).await {
                Ok(Some(n)) => n,
                Ok(None) => s,
                Err(e) => {
                    tracing::warn!("learned states: {}: {e:#}", s.name);
                    s
                }
            };
            let tag = crate::clip::tag(&model_id);
            let labels: Vec<(String, Vec<Vec<f32>>)> =
                s.labels.iter().map(|l| (l.name.clone(), l.examples.iter().filter(|e| e.m == tag).map(|e| unpack(&e.v)).collect())).collect();
            let (c2, s2) = (clip.clone(), s.clone());
            let verdict = tokio::task::spawn_blocking(move || -> Result<Verdict> {
                let v = c2.region(&piece(&s2, &frame))?;
                Ok(classify(&labels, &v))
            })
            .await;
            let verdict = match verdict {
                Ok(Ok(v)) => v,
                Ok(Err(e)) => {
                    if failing.insert(s.id.clone()) {
                        tracing::warn!("learned state \"{}\": the picture can't be looked at: {e:#}", s.name);
                    }
                    continue;
                }
                Err(_) => continue,
            };
            if failing.remove(&s.id) {
                tracing::info!("learned state \"{}\": looked at again", s.name);
            }
            let prev = mgr.states.current(&s.id);
            let now = Local::now();
            let d = debounce.entry(s.id.clone()).or_default();
            let t = teaching(&s);
            if taught.insert(s.id.clone(), t).is_some_and(|old| old != t) {
                retaught.insert(s.id.clone());
            }
            let fresh_start = verdict.label.is_some() && retaught.contains(&s.id);
            if fresh_start {
                retaught.remove(&s.id);
            }
            let switch = if fresh_start {
                // Examples or the area changed: the answer may differ though
                // nothing in the scene did. It is taken as it is now, quietly.
                *d = Debounce::default();
                if verdict.label != prev.label {
                    tracing::info!("learned states: {}: now {} (examples or area changed; not a change in the scene)", s.name, verdict.label.as_deref().unwrap_or(""));
                    let mut cur = Current { label: verdict.label.clone(), score: verdict.score, checked: Some(now), since: Some(now), note: String::new(), hd, ..prev.clone() };
                    cur.took_ms = started.elapsed().as_millis().min(u32::MAX as u128) as u32;
                    mgr.states.set_current(&s.id, cur);
                    continue;
                }
                None
            } else if now_asked && verdict.label.is_some() && verdict.label != prev.label {
                // Asked for: a clear answer counts at once.
                *d = Debounce::default();
                verdict.label.clone()
            } else {
                d.feed(prev.label.as_deref(), verdict.label.as_deref())
            };
            let took_ms = started.elapsed().as_millis().min(u32::MAX as u128) as u32;
            let mut cur = Current { score: verdict.score, checked: Some(now), note: String::new(), took_ms, hd, ..prev.clone() };
            if verdict.label.is_none() {
                cur.note = "not sure which it is".into();
            }
            if let Some(new) = switch {
                cur.label = Some(new.clone());
                cur.since = Some(now);
                // The log: GAZE just started and it is as it was last
                // logged → no change (and "since" is that time); otherwise
                // a change, with the area's picture.
                let last = mgr.states.history(&s.id).pop();
                match last {
                    Some(l) if prev.label.is_none() && l.to == new => cur.since = Some(l.at),
                    _ => {
                        let (s2, shot2) = (s.clone(), shot.clone());
                        let pic = tokio::task::spawn_blocking(move || piece(&s2, &shot2).fit(HISTORY_PIC).jpeg(80).ok()).await.ok().flatten();
                        let from = prev.label.clone().or(last.map(|l| l.to));
                        if let Err(e) = mgr.states.record_change(&s.id, Change { at: now, from, to: new.clone(), pic: String::new() }, pic.as_deref()) {
                            tracing::warn!("learned states: {}: change not logged: {e:#}", s.name);
                        }
                    }
                }
                // Shown first (the page, Home Assistant), told after: sending
                // a notification with its picture can take seconds.
                mgr.states.set_current(&s.id, cur.clone());
                if let Some(old) = prev.label.clone()
                    && channels_for(&mgr.config().notify, &s) != crate::config::Channels::default()
                {
                    tracing::info!("learned states: {} / {}: {old} → {new}", rt.cfg.name, s.name);
                    let (m2, cam, s2) = (mgr.clone(), rt.cfg.name.clone(), s.clone());
                    tokio::spawn(async move { notify_change(&m2, &cam, &s2, &old, &new, shot).await });
                }
            }
            mgr.states.set_current(&s.id, cur);
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(2)) => {}
            _ = mgr.states.wake.notified() => {}
        }
    }
}

/// Where a change of this state is told: Settings → Notifications (`notify.states`), or, for a state not listed
/// there yet, its own switch (phone and email, as before).
pub fn channels_for(n: &crate::config::NotifyConfig, s: &State) -> crate::config::Channels {
    n.states.get(&s.id).copied().unwrap_or(crate::config::Channels { phone: s.notify, email: s.notify, windows: false })
}

async fn notify_change(mgr: &crate::manager::Manager, camera: &str, s: &State, old: &str, new: &str, shot: crate::imgutil::Frame) {
    let cfg = mgr.config().notify;
    let to = channels_for(&cfg, s);
    let (phone, email, windows) = (to.phone && crate::notify::to_phone(&cfg), to.email && cfg.email.ready(), to.windows && cfg.desktop);
    if !phone && !email && !windows {
        return;
    }
    let (s2, new2) = (s.clone(), new.to_string());
    let picture = tokio::task::spawn_blocking(move || change_picture(&s2, &new2, &shot)).await.ok().flatten();
    // (When it changed: now, as a change is told as soon as it is confirmed.)
    let at = crate::notify::clock(Local::now());
    let msg = crate::notify::Message {
        title: format!("{camera}: {} is now {new}", s.name),
        body: format!("{} changed from {old} to {new} at {at}.", s.name),
        tags: "eyes",
        priority: 3,
        click: (!cfg.link.trim().is_empty()).then(|| cfg.link.trim().to_string()),
        picture,
        actions: None,
        clip: None,
    };
    if windows {
        // (The notification's title is the camera's name already.)
        crate::desktop::tell(&mgr.data_dir, &s.camera, camera, &format!("{} is now {new} at {at}", s.name), "#settings/states", msg.picture.as_deref());
    }
    if (phone || email)
        && let Err(e) = crate::notify::send_some(&cfg, msg, phone, email).await
    {
        tracing::warn!("learned states: notification: {e:#}");
    }
}

/// The picture sent with a change: the camera's whole picture (the one the
/// change was seen in, full quality when that was used), with a box around
/// the state's area labelled "Garage door: open".
fn change_picture(s: &State, new: &str, f: &crate::imgutil::Frame) -> Option<Vec<u8>> {
    let label = format!("{}: {new}", s.name);
    let out = match s.region {
        Some([x, y, w, h]) => crate::draw::boxes(f, &[crate::draw::Mark { x, y, w, h, label: &label }]),
        None => f.clone(),
    };
    out.fit(1280).jpeg(85).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn teaching_changes_with_examples_and_area_but_not_with_other_settings() {
        let ex = |t: &str| Example { v: String::new(), thumb: t.into(), m: String::new(), full: String::new() };
        let s = State {
            id: "a".into(),
            camera: "front".into(),
            name: "Door".into(),
            region: Some([0.1, 0.1, 0.5, 0.5]),
            mask: String::new(),
            interval_secs: 10,
            notify: false,
            labels: vec![LabelSet { name: "open".into(), examples: vec![ex("1.jpg")] }, LabelSet { name: "closed".into(), examples: vec![ex("2.jpg")] }],
        };
        let t = super::teaching(&s);
        let mut other = s.clone();
        (other.name, other.interval_secs, other.notify) = ("Garage".into(), 30, true);
        assert_eq!(super::teaching(&other), t, "name, interval and notifying don't change the answer");
        let mut more = s.clone();
        more.labels[0].examples.push(ex("3.jpg"));
        assert_ne!(super::teaching(&more), t, "an example added");
        let mut fewer = s.clone();
        fewer.labels[1].examples.clear();
        assert_ne!(super::teaching(&fewer), t, "an example removed");
        let mut area = s.clone();
        area.region = Some([0.2, 0.1, 0.5, 0.5]);
        assert_ne!(super::teaching(&area), t, "the area moved");
        let mut remade = s.clone();
        remade.labels[0].examples[0].m = "other-model".into();
        assert_ne!(super::teaching(&remade), t, "examples made again by another model");
    }

    #[test]
    fn changes_are_logged_and_old_ones_dropped() {
        let d = std::env::temp_dir().join(format!("gaze-sthist-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let st = StateStore::open(&d);
        let id = st.create("front", "Garage door", None, 10, false, &["open".into(), "closed".into()]).unwrap();
        let now = Local::now();
        let ch = |days: i64, from: Option<&str>, to: &str| Change { at: now - crate::clock::Duration::days(days), from: from.map(String::from), to: to.into(), pic: String::new() };
        st.record_change(&id, ch(100, None, "open"), Some(b"old")).unwrap();
        let old_pic = st.history(&id)[0].pic.clone();
        assert!(st.history_pic(&id, &old_pic).is_some());
        st.record_change(&id, ch(2, Some("open"), "closed"), Some(b"jpg")).unwrap();
        st.record_change(&id, ch(0, Some("closed"), "open"), None).unwrap();
        let h = st.history(&id);
        assert_eq!(h.iter().map(|c| c.to.as_str()).collect::<Vec<_>>(), ["closed", "open"], "older than 90 days dropped");
        assert!(!d.join("states").join(&id).join(&old_pic).exists(), "with its picture");
        assert!(st.history_pic(&id, &h[0].pic).is_some() && st.history_pic(&id, "../states.json").is_none() && st.history_pic(&id, "").is_none());
        assert!(st.record_change("nope", ch(0, None, "open"), None).is_err());
        // Restarted (nothing known yet): the last logged state stands, from when it was logged.
        assert!(st.current(&id).label.is_none());
        st.carry_on_from_history();
        let c = st.current(&id);
        assert_eq!((c.label.as_deref(), c.since), (Some("open"), Some(h[1].at)));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_log_of_changes_goes_with_the_footage_and_the_states_stay() {
        let d = std::env::temp_dir().join(format!("gaze-sttidy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let st = StateStore::open(&d);
        let door = st.create("front", "Garage door", None, 10, false, &["open".into(), "closed".into()]).unwrap();
        let gate = st.create("back", "Gate", None, 10, false, &["open".into()]).unwrap();
        let now = Local::now();
        let ch = |days: i64, to: &str| Change { at: now - crate::clock::Duration::days(days), from: Some("x".into()), to: to.into(), pic: String::new() };
        st.record_change(&door, ch(10, "open"), Some(b"jpg")).unwrap();
        st.record_change(&door, ch(2, "closed"), Some(b"jpg")).unwrap();
        st.record_change(&gate, ch(10, "open"), None).unwrap();
        let dir = st.dir.join(&door);
        // An example picture (named by a number) and a change picture no line names (an interrupted write).
        std::fs::write(dir.join("1700000000000.jpg"), b"example").unwrap();
        std::fs::write(dir.join("h-123.jpg"), b"orphan").unwrap();
        let pics = || {
            let mut v: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).filter(|n| n.ends_with(".jpg")).collect();
            v.sort();
            v
        };
        assert_eq!(pics().len(), 4);

        // The front camera keeps 5 days of footage, the back one has no limit (None): only the front's old change goes.
        let gone = st.tidy_history(|cam| (cam == "front").then(|| now - crate::clock::Duration::days(5)));
        assert_eq!(gone, 1);
        assert_eq!(st.history(&door).iter().map(|c| c.to.as_str()).collect::<Vec<_>>(), ["closed"]);
        assert_eq!(st.history(&gate).len(), 1);
        let kept_pic = st.history(&door)[0].pic.clone();
        assert_eq!(pics(), ["1700000000000.jpg".to_string(), kept_pic], "the old change's picture and the orphan went; the example stayed");

        // Delete all footage: every change goes, the states and their examples stay.
        let gone = st.tidy_history(|_| Some(now + crate::clock::Duration::days(1)));
        assert_eq!(gone, 2);
        assert!(st.history(&door).is_empty() && st.history(&gate).is_empty());
        assert!(!st.history_file(&door).exists());
        assert_eq!(pics(), ["1700000000000.jpg"]);
        assert!(st.get(&door).is_some() && st.get(&gate).is_some());
        // A change logged afterwards is kept as usual.
        st.record_change(&door, ch(0, "open"), None).unwrap();
        assert_eq!(st.history(&door).len(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_timeline_gets_a_cameras_changes_in_its_window() {
        let d = std::env::temp_dir().join(format!("gaze-stmarks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let st = StateStore::open(&d);
        let door = st.create("front", "Garage door", None, 10, false, &["open".into(), "closed".into()]).unwrap();
        let other = st.create("back", "Gate", None, 10, false, &["open".into()]).unwrap();
        let now = Local::now();
        let ch = |h: i64, to: &str| Change { at: now - crate::clock::Duration::hours(h), from: Some("x".into()), to: to.into(), pic: String::new() };
        st.record_change(&door, ch(30, "open"), None).unwrap();
        st.record_change(&door, ch(2, "closed"), None).unwrap();
        st.record_change(&door, ch(1, "ajar"), None).unwrap();
        st.record_change(&other, ch(1, "open"), None).unwrap();
        let m = crate::library::state_marks(&st, "front", now - crate::clock::Duration::hours(24), now);
        assert_eq!(m.iter().map(|x| (x.to.as_str(), x.colour)).collect::<Vec<_>>(), [("closed", Some(1)), ("ajar", None)], "only this camera's, in the window, coloured by label");
        assert_eq!(m[0].name, "Garage door");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_change_is_sent_with_the_picture_and_the_area_marked() {
        let f = crate::imgutil::Frame { width: 1920, height: 1080, rgb: Arc::new(vec![90; 1920 * 1080 * 3]) };
        let s = State {
            id: "a".into(),
            camera: "c".into(),
            name: "Garage door".into(),
            region: Some([0.2, 0.2, 0.3, 0.3]),
            mask: String::new(),
            interval_secs: 10,
            notify: true,
            labels: vec![],
        };
        let jpg = change_picture(&s, "open", &f).unwrap();
        let back = crate::imgutil::decode_jpeg(&jpg).unwrap();
        // The whole picture (made smaller to send), with the box drawn on it.
        assert_eq!((back.width, back.height), (1280, 720));
        assert!(back.rgb.iter().any(|&v| v.abs_diff(90) > 40));
        // No area: the picture as it is.
        let plain = crate::imgutil::decode_jpeg(&change_picture(&State { region: None, ..s }, "open", &f).unwrap()).unwrap();
        assert!(plain.rgb.iter().all(|&v| v.abs_diff(90) < 12));
    }

    /// A unit vector at an angle in a plane: similar angles = similar pictures.
    fn at(deg: f32) -> Vec<f32> {
        let r = deg.to_radians();
        vec![r.cos(), r.sin(), 0.0, 0.0]
    }

    fn labels() -> Vec<(String, Vec<Vec<f32>>)> {
        vec![("open".into(), vec![at(0.0), at(4.0), at(-3.0)]), ("closed".into(), vec![at(30.0), at(34.0)])]
    }

    #[test]
    fn the_closest_label_wins_and_unsure_is_none() {
        assert_eq!(classify(&labels(), &at(2.0)).label.as_deref(), Some("open"));
        assert_eq!(classify(&labels(), &at(31.0)).label.as_deref(), Some("closed"));
        // Right between the two: not sure.
        let v = classify(&labels(), &at(16.5));
        assert!(v.label.is_none(), "{v:?}");
        // One label alone can't tell anything apart.
        assert!(classify(&labels()[..1], &at(0.0)).label.is_none());
        // A picture resembling nothing.
        let far = vec![0.0, 0.0, 1.0, 0.0];
        assert!(classify(&labels(), &far).label.is_none());
    }

    /// A state taught with day pictures and one night picture, the other
    /// state mostly at night: the one night picture counts fully at night,
    /// instead of being averaged with day pictures that don't look alike.
    #[test]
    fn every_kind_of_picture_of_a_state_counts() {
        let l = vec![("open".to_string(), vec![at(0.0), at(2.0), at(4.0), at(60.0)]), ("closed".to_string(), vec![at(30.0), at(80.0), at(82.0), at(84.0)])];
        assert_eq!(classify(&l, &at(61.0)).label.as_deref(), Some("open"), "open, at night");
        assert_eq!(classify(&l, &at(81.0)).label.as_deref(), Some("closed"), "closed, at night");
        assert_eq!(classify(&l, &at(1.0)).label.as_deref(), Some("open"), "open, by day");
        assert_eq!(classify(&l, &at(29.0)).label.as_deref(), Some("closed"), "closed, by day");
    }

    #[test]
    fn one_odd_example_cannot_decide_alone() {
        let mut l = labels();
        // A wrong "closed" example that looks like "open".
        l[1].1.push(at(1.0));
        // Too close to call: undecided, which changes nothing.
        for deg in [-3.0, 0.0, 1.0, 2.0, 4.0] {
            assert_ne!(classify(&l, &at(deg)).label.as_deref(), Some("closed"), "{deg}");
        }
        // Clearly closed is still closed.
        assert_eq!(classify(&l, &at(32.0)).label.as_deref(), Some("closed"));
    }

    #[test]
    fn a_change_must_be_seen_twice_in_a_row() {
        let mut d = Debounce::default();
        assert_eq!(d.feed(Some("open"), Some("open")), None);
        assert_eq!(d.feed(Some("open"), Some("closed")), None);
        // A flicker back cancels it.
        assert_eq!(d.feed(Some("open"), Some("open")), None);
        assert_eq!(d.feed(Some("open"), Some("closed")), None);
        assert_eq!(d.feed(Some("open"), Some("closed")), Some("closed".into()));
        // Unsure looks change nothing and reset the count.
        assert_eq!(d.feed(Some("closed"), Some("open")), None);
        assert_eq!(d.feed(Some("closed"), None), None);
        assert_eq!(d.feed(Some("closed"), Some("open")), None);
        // The very first answer also needs two looks.
        let mut d = Debounce::default();
        assert_eq!(d.feed(None, Some("open")), None);
        assert_eq!(d.feed(None, Some("open")), Some("open".into()));
    }

    #[test]
    fn a_small_area_is_cut_from_the_full_quality_picture() {
        let mut s = State { id: "a".into(), camera: "c".into(), name: "Bin".into(), region: None, mask: String::new(), interval_secs: 10, notify: false, labels: vec![] };
        assert!(!wants_hd(&s, 640, 360), "the whole picture is plenty");
        s.region = Some([0.1, 0.1, 0.5, 0.7]);
        assert!(!wants_hd(&s, 640, 360), "320 × 252 px");
        s.region = Some([0.1, 0.1, 0.2, 0.2]);
        assert!(wants_hd(&s, 640, 360), "128 × 72 px");
        s.region = Some([0.1, 0.1, 0.3, 0.3]);
        assert!(!wants_hd(&s, 1920, 1080), "576 × 324 px");
    }

    #[test]
    fn numbers_survive_packing_exactly() {
        let v: Vec<f32> = (0..512).map(|i| (i as f32 * 0.37).sin() / 23.0).collect();
        assert_eq!(unpack(&pack(&v)), v);
    }

    #[test]
    fn a_backup_brings_states_and_their_pictures_back() {
        let base = std::env::temp_dir().join(format!("nvr-states-bk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (a, b) = (base.join("a"), base.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let from = StateStore::open(&a);
        let id = from.create("garage", "Door", None, 10, false, &["open".into(), "shut".into()]).unwrap();
        from.add_example(&id, "open", &at(0.0), b"jpeg-1", None, "").unwrap();
        from.add_example(&id, "shut", &at(90.0), b"jpeg-2", None, "").unwrap();
        let (json, pics) = from.export();
        assert_eq!(pics.len(), 2);
        let to = StateStore::open(&b);
        let got = to.import(&json, |id, f| pics.iter().find(|p| p.0 == format!("states/{id}/{f}")).map(|p| p.1.clone())).unwrap();
        assert_eq!(got, 1);
        let s = to.get(&id).unwrap();
        assert!(s.ready());
        let thumb = &s.labels[0].examples[0].thumb;
        assert_eq!(std::fs::read(to.example_path(&id, thumb).unwrap()).unwrap(), b"jpeg-1");
        // Opened again (after a restart): still there.
        assert!(StateStore::open(&b).get(&id).is_some());
        // A name that is a path is refused.
        let bad = json.clone();
        let bad = String::from_utf8(bad).unwrap().replace(&id, "../evil");
        assert_eq!(to.import(bad.as_bytes(), |_, _| None).unwrap(), 0);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A painted area: its box is the region, and what isn't painted is
    /// greyed out in what the model sees (pictures checked and examples).
    #[test]
    fn a_painted_area_counts_only_what_is_painted() {
        use crate::config::{MASK_H, MASK_W};
        let dir = std::env::temp_dir().join(format!("nvr-states-paint-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let st = StateStore::open(&dir);
        let id = st.create("cam", "Bin", None, 10, false, &["out".into(), "in".into()]).unwrap();
        // An L shape: columns 40..80 of rows 20..30, and rows 30..60 of columns 40..50.
        let mut cells = vec![false; MASK_W * MASK_H];
        for y in 20..60 {
            for x in 40..80 {
                cells[y * MASK_W + x] = y < 30 || x < 50;
            }
        }
        let runs = {
            let (mut out, mut cur, mut n) = (Vec::new(), false, 0);
            for &v in &cells {
                if v == cur {
                    n += 1;
                } else {
                    out.push(n.to_string());
                    cur = v;
                    n = 1;
                }
            }
            out.push(n.to_string());
            format!("{MASK_W}x{MASK_H}:{}", out.join(","))
        };
        st.update(&id, "Bin", None, &runs, 10, false).unwrap();
        let s = st.get(&id).unwrap();
        let [x, y, w, h] = s.region.unwrap();
        assert!((x - 0.25).abs() < 1e-3 && (y - 20.0 / 90.0).abs() < 1e-3 && (w - 0.25).abs() < 1e-3 && (h - 40.0 / 90.0).abs() < 1e-3, "{:?}", s.region);
        // A white camera picture: inside the L stays white, the rest of the box goes grey.
        let f = crate::imgutil::Frame { width: 640, height: 360, rgb: Arc::new(vec![255; 640 * 360 * 3]) };
        let p = piece(&s, &f);
        let px = |fx: f32, fy: f32| p.rgb[((fy * p.height as f32) as usize * p.width as usize + (fx * p.width as f32) as usize) * 3];
        assert_eq!(px(0.1, 0.1), 255, "painted");
        assert_eq!(px(0.9, 0.9), 128, "not painted: greyed out");
        // Nothing painted: no area (the whole picture).
        st.update(&id, "Bin", None, "", 10, false).unwrap();
        assert_eq!(st.get(&id).unwrap().region, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A new area: examples are cut to it from the whole picture kept with
    /// them, or from their own picture when the new area lies inside the
    /// old one; their numbers are made again; only the rest go.
    #[test]
    fn a_new_area_cuts_the_examples_instead_of_dropping_them() {
        let dir = std::env::temp_dir().join(format!("nvr-states-cut-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let s = StateStore::open(&dir);
        let id = s.create("cam", "Door", Some([0.0, 0.0, 0.5, 0.5]), 10, false, &["open".into(), "shut".into()]).unwrap();
        let whole = scene(true, 1.0, 1);
        let jpg = |f: &crate::imgutil::Frame| f.jpeg(90).unwrap();
        let piece = whole.crop(0.0, 0.0, 0.5, 0.5);
        // With the whole picture; an old one without (its picture 320×180);
        // an old one whose picture is small.
        s.add_example(&id, "open", &at(0.0), &jpg(&piece.fit(240)), Some(&jpg(&whole)), "").unwrap();
        s.add_example(&id, "shut", &at(90.0), &jpg(&piece.resize(320, 180)), None, "").unwrap();
        s.add_example(&id, "shut", &at(45.0), &jpg(&piece.resize(80, 45)), None, "").unwrap();
        let old: Vec<String> = s.get(&id).unwrap().labels.iter().flat_map(|l| &l.examples).map(|e| e.thumb.clone()).collect();
        // Outside the old area: only the one with the whole picture can be cut.
        assert_eq!(s.recut_preview(&id, Some([0.5, 0.5, 0.5, 0.5]), "").unwrap(), Recut { kept: 1, lost: 2 });
        // Inside it (a quarter of the old area): the 320×180 one too (160×90),
        // not the 80×45 one (40×22, too small to see anything in).
        let r = s.update(&id, "Door", Some([0.0, 0.0, 0.25, 0.25]), "", 10, false).unwrap();
        assert_eq!(r, Recut { kept: 2, lost: 1 });
        let st = s.get(&id).unwrap();
        assert_eq!(st.region, Some([0.0, 0.0, 0.25, 0.25]));
        let ex: Vec<&Example> = st.labels.iter().flat_map(|l| &l.examples).collect();
        assert_eq!(ex.len(), 2);
        assert!(ex.iter().all(|e| e.m == RECUT && !old.contains(&e.thumb)), "new pictures, numbers to be made again");
        let cut = crate::imgutil::decode_jpeg(&std::fs::read(s.example_path(&id, &ex[0].thumb).unwrap()).unwrap()).unwrap();
        assert!(cut.width > 100, "cut from the whole picture, not the small one: {}", cut.width);
        // The old pictures are gone; the whole picture is kept.
        assert!(old.iter().all(|t| !dir.join("states").join(&id).join(t).exists()));
        assert!(dir.join("states").join(&id).join(&ex[0].full).exists());
        // Removing the example removes its whole picture too.
        s.remove_example(&id, &ex[0].thumb.clone()).unwrap();
        assert!(!dir.join("states").join(&id).join(&ex[0].full).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn store_keeps_examples_and_forgets_them_when_the_area_moves() {
        let dir = std::env::temp_dir().join(format!("nvr-states-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let s = StateStore::open(&dir);
        let id = s.create("cam", "Garage door", None, 10, false, &["open".into(), "closed".into()]).unwrap();
        assert!(s.create("cam", " ", None, 10, false, &[]).is_err());
        assert!(s.create("cam", "x", None, 10, false, &["a".into(), "A".into()]).is_err());
        assert!(s.create("cam", "x", Some([0.9, 0.9, 0.5, 0.5]), 10, false, &[]).is_err());
        s.add_example(&id, "open", &at(0.0), b"jpg", None, "").unwrap();
        assert!(!s.get(&id).unwrap().ready());
        s.add_example(&id, "closed", &at(30.0), b"jpg", None, "").unwrap();
        assert!(s.get(&id).unwrap().ready());
        // Survives a restart.
        let again = StateStore::open(&dir);
        assert_eq!(again.get(&id).unwrap().labels.len(), 2);
        let thumb = again.get(&id).unwrap().labels[0].examples[0].thumb.clone();
        assert!(again.example_path(&id, &thumb).unwrap().exists());
        assert!(again.example_path(&id, "../../etc/passwd").is_none());
        // Moving the area: these "pictures" can't be read, so nothing can be
        // cut from them and they go (the page asks first).
        assert_eq!(again.recut_preview(&id, Some([0.1, 0.1, 0.5, 0.5]), "").unwrap(), Recut { kept: 0, lost: 2 });
        assert_eq!(again.update(&id, "Garage door", Some([0.1, 0.1, 0.5, 0.5]), "", 10, false).unwrap(), Recut { kept: 0, lost: 2 });
        assert!(again.get(&id).unwrap().labels.iter().all(|l| l.examples.is_empty()));
        again.delete(&id).unwrap();
        assert!(again.all().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A synthetic garage: a wall with a door that is shut (light slatted
    /// panel) or open (dark inside), under other light and a little noise.
    fn scene(open: bool, light: f32, seed: u32) -> crate::imgutil::Frame {
        let (w, h) = (640u32, 360u32);
        let mut rgb = vec![0u8; (w * h * 3) as usize];
        let mut n = seed.wrapping_mul(2_654_435_761).wrapping_add(1);
        for y in 0..h {
            for x in 0..w {
                let in_door = (192..448).contains(&x) && (100..340).contains(&y);
                let base: f32 = if !in_door {
                    110.0 + (x as f32 / w as f32) * 30.0
                } else if open {
                    25.0
                } else if (y / 20) % 2 == 0 {
                    200.0
                } else {
                    170.0
                };
                n = n.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = ((n >> 24) as f32 - 128.0) / 128.0 * 6.0;
                let v = ((base * light + noise).clamp(0.0, 255.0)) as u8;
                let i = ((y * w + x) * 3) as usize;
                rgb[i] = v;
                rgb[i + 1] = v;
                rgb[i + 2] = (v as f32 * 0.95) as u8;
            }
        }
        crate::imgutil::Frame { width: w, height: h, rgb: Arc::new(rgb) }
    }

    /// With the real picture model (NVR_TEST_MODELS, as below): examples
    /// another model made are made again from their pictures, and one whose
    /// picture is gone is kept but left out.
    #[tokio::test]
    async fn a_new_picture_model_makes_the_examples_again() {
        let Ok(dir) = std::env::var("NVR_TEST_MODELS") else { return };
        let _ = rustls::crypto::ring::default_provider().install_default();
        let clip = crate::clip::model(Path::new(&dir), crate::clip::DEFAULT).await.unwrap();
        let base = std::env::temp_dir().join(format!("nvr-states-renew-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let st = StateStore::open(&base);
        let id = st.create("garage", "Door", None, 10, false, &["open".into(), "shut".into()]).unwrap();
        let (open, shut) = (scene(true, 1.0, 1), scene(false, 1.0, 2));
        // Made by "another model": 3 numbers that don't fit this one.
        st.add_example(&id, "open", &[1.0, 0.0, 0.0], &open.jpeg(90).unwrap(), None, "someone/other-clip").unwrap();
        st.add_example(&id, "shut", &[0.0, 1.0, 0.0], &shut.jpeg(90).unwrap(), None, "someone/other-clip").unwrap();
        st.add_example(&id, "shut", &[0.0, 0.0, 1.0], b"not a picture", None, "someone/other-clip").unwrap();
        let s = st.renew_examples(&id, "", &clip).await.unwrap().expect("made again");
        let ex: Vec<&Example> = s.labels.iter().flat_map(|l| &l.examples).collect();
        assert_eq!(ex.len(), 3, "nothing is dropped");
        assert_eq!(ex.iter().filter(|e| e.m.is_empty() && unpack(&e.v).len() == 512).count(), 2);
        // The new numbers tell the two apart.
        let labels: Vec<(String, Vec<Vec<f32>>)> =
            s.labels.iter().map(|l| (l.name.clone(), l.examples.iter().filter(|e| e.m.is_empty()).map(|e| unpack(&e.v)).collect())).collect();
        assert_eq!(classify(&labels, &clip.region(&scene(true, 0.9, 3)).unwrap()).label.as_deref(), Some("open"));
        // Nothing more to do (the unreadable one isn't tried as new work).
        assert!(st.renew_examples(&id, "", &clip).await.unwrap().is_none());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// With the real picture model (NVR_TEST_MODELS = a folder that has, or
    /// may download, the description-search models): examples taken in
    /// ordinary light still tell open from shut in dimmer and brighter light.
    #[tokio::test]
    async fn real_model_tells_a_door_open_from_shut() {
        let Ok(dir) = std::env::var("NVR_TEST_MODELS") else { return };
        let _ = rustls::crypto::ring::default_provider().install_default();
        let clip = crate::clip::model(Path::new(&dir), crate::clip::DEFAULT).await.unwrap();
        let embed = |f: &crate::imgutil::Frame| clip.region(f).unwrap();
        let mut labels = vec![("open".to_string(), vec![]), ("closed".to_string(), vec![])];
        for (i, light) in [0.9f32, 1.0, 1.1].into_iter().enumerate() {
            labels[0].1.push(embed(&scene(true, light, i as u32)));
            labels[1].1.push(embed(&scene(false, light, 10 + i as u32)));
        }
        let (mut worst_margin, mut wrong) = (f32::MAX, 0);
        for (i, light) in [0.7f32, 0.8, 0.95, 1.05, 1.2, 1.35].into_iter().enumerate() {
            for open in [true, false] {
                let v = classify(&labels, &embed(&scene(open, light, 100 + i as u32)));
                let want = if open { "open" } else { "closed" };
                eprintln!("light {light}: {want} -> {:?} (score {:.3}, margin {:.3})", v.label, v.score, v.margin);
                if v.label.as_deref() != Some(want) {
                    wrong += 1;
                }
                worst_margin = worst_margin.min(v.margin);
            }
        }
        eprintln!("worst margin {worst_margin:.3}");
        assert_eq!(wrong, 0, "wrong or unsure answers");
    }

    /// With the real picture model: a state taught mostly by day with one
    /// night picture (and the other the other way round) is still told
    /// right at night and by day: every example counts, not only the
    /// majority's light.
    #[tokio::test]
    async fn real_model_uses_the_one_night_picture_too() {
        let Ok(dir) = std::env::var("NVR_TEST_MODELS") else { return };
        let _ = rustls::crypto::ring::default_provider().install_default();
        let clip = crate::clip::model(Path::new(&dir), crate::clip::DEFAULT).await.unwrap();
        let embed = |f: &crate::imgutil::Frame| clip.region(f).unwrap();
        let mut labels = vec![("open".to_string(), vec![]), ("closed".to_string(), vec![])];
        for (i, light) in [1.0f32, 1.05, 1.1, 0.3].into_iter().enumerate() {
            labels[0].1.push(embed(&scene(true, light, i as u32)));
        }
        for (i, light) in [0.3f32, 0.32, 0.35, 1.0].into_iter().enumerate() {
            labels[1].1.push(embed(&scene(false, light, 10 + i as u32)));
        }
        let mut wrong = 0;
        for (i, light) in [0.27f32, 0.31, 0.34, 0.97, 1.03, 1.08].into_iter().enumerate() {
            for open in [true, false] {
                let v = classify(&labels, &embed(&scene(open, light, 200 + i as u32)));
                let want = if open { "open" } else { "closed" };
                eprintln!("light {light}: {want} -> {:?} (score {:.3}, margin {:.3})", v.label, v.score, v.margin);
                if v.label.as_deref() != Some(want) {
                    wrong += 1;
                }
            }
        }
        assert_eq!(wrong, 0, "wrong or unsure answers");
    }
}
