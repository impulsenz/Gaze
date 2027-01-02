//! Learned states: teach GAZE to tell what a camera sees apart, from
//! pictures you sort. "Garage door: open / closed", "Bin: out / in",
//! "Gate", "Porch light", "Car in the driveway".
//!
//! You choose a camera, (optionally) the piece of the picture that matters,
//! and the states it can be in. GAZE finds pictures of it in the recordings,
//! at all hours of the day, and keeps the ones it is unsure of from then on;
//! you say which is which, and it trains a small network on them, on this
//! computer (`learning.rs`, `teach.rs`). Every few seconds the camera's
//! picture is then looked at: an answer counts when it is sure enough
//! (`teach::SURE`), and a change when `CONFIRM` looks in a row say the same,
//! so a passing shadow doesn't flip it.
//! After you changed its examples the answer can change though the scene
//! didn't: the next sure answer is then a quiet new start, not logged or told.
//!
//! The same store holds your own kinds of things ("my dog", "the courier's
//! van": `things.rs`), which are learned in the same way from alerts.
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

mod learning;
pub use learning::{Kept, Learning, Recent, SAME, TRUSTED, collect, learn};

use crate::clock::{DateTime, Local};
use crate::sync::{MutexExt, RwLockExt};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

/// Examples you sorted, at most, for each label.
pub const MAX_EXAMPLES: usize = 60;
/// Width and height an example's picture is kept in, at most, and the whole picture beside it.
pub const THUMB: u32 = 240;
pub const WHOLE: u32 = 1280;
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
const CONFIRM: u8 = 3;
/// The picture model looks at 224 × 224 pixels. An area that would be
/// smaller than this in the 640-px analysis picture is cut from the main
/// stream instead, so a small detail (a bin, a light) stays sharp.
const SHARP_PX: f32 = 224.0;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Example {
    /// Picture file name in the state's folder.
    pub thumb: String,
    /// The whole camera picture the example was taken from (`<t>.full.jpg`),
    /// so a new area can be cut from it; "" when there is none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub full: String,
    /// GAZE sorted it by itself (`StateStore::add_auto`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto: bool,
    /// What GAZE before 1.0.80 compared with. Still written, as it was or as
    /// "to be made again": going back to such a version then keeps working.
    #[serde(default)]
    v: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    m: String,
}

/// `Example.m` of an example without the old numbers.
const NO_NUMBERS: &str = "!area";
/// (It was deleted meanwhile, on another page.)
const UNKNOWN: &str = "no such state";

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
    /// Your own kind of thing (`things.rs`): the kind of object it tells apart ("dog"), as `ai::canon` names it;
    /// "" for a learned state.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub object: String,
    /// The cameras it is for (things; none = all).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cameras: Vec<String>,
    /// The names nobody wants to be told about (things).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quiet: Vec<String>,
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
    /// How sure the last look was (0..1).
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
    name: &'static str,
    file: PathBuf,
    pub dir: PathBuf,
    items: RwLock<Vec<State>>,
    current: Mutex<HashMap<String, Current>>,
    /// States someone asked to check now (page, Home Assistant).
    asked: Mutex<std::collections::HashSet<String>>,
    wake: tokio::sync::Notify,
    /// What each has learned (`learning.rs`).
    taught: Mutex<HashMap<String, learning::Taught>>,
    /// Held while the list of pictures waiting to be sorted changes.
    recent_lock: Mutex<()>,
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
    base64::engine::general_purpose::STANDARD.decode(s).map(|b| b.as_chunks().0.iter().map(|c| f32::from_le_bytes(*c)).collect()).unwrap_or_default()
}

// ---------- the decision ----------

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
    pub object: String,
    pub cameras: Vec<String>,
    pub quiet: Vec<String>,
    pub labels: Vec<LabelInfo>,
    pub current: Current,
    pub learning: Learning,
    /// How many pictures wait to be sorted.
    pub recent: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct LabelInfo {
    pub name: String,
    /// Example picture file names.
    pub examples: Vec<String>,
    /// Those of them that GAZE sorted by itself.
    pub auto: Vec<String>,
}

fn clean(s: &str, what: &str) -> Result<String> {
    let s = s.trim();
    if s.is_empty() || s.chars().count() > 40 || s.chars().any(char::is_control) {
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

/// The names as given, each once.
fn names_ok(labels: &[String]) -> Result<Vec<LabelSet>> {
    let mut ls: Vec<LabelSet> = Vec::new();
    for l in labels {
        let l = clean(l, "state name")?;
        if ls.iter().any(|x| x.name.eq_ignore_ascii_case(&l)) {
            bail!("two states are called \"{l}\"");
        }
        ls.push(LabelSet { name: l, examples: Vec::new() });
    }
    if ls.len() > crate::teach::MAX_NAMES {
        bail!("at most {} states per item", crate::teach::MAX_NAMES);
    }
    Ok(ls)
}

fn region_ok(r: Option<[f32; 4]>) -> Result<Option<[f32; 4]>> {
    let Some([x, y, w, h]) = r else { return Ok(None) };
    if [x, y, w, h].iter().any(|v| !v.is_finite()) || x < 0.0 || y < 0.0 || w < 0.02 || h < 0.02 || x + w > 1.001 || y + h > 1.001 {
        bail!("the area must lie inside the picture");
    }
    Ok(Some([x, y, w, h]))
}

impl StateStore {
    /// `name`: "states", or "things" for your own kinds of things.
    pub fn open(data_dir: &Path, name: &'static str) -> Self {
        let file = data_dir.join(format!("{name}.json"));
        let items = crate::sync::read_json(&file).unwrap_or_default();
        Self {
            name,
            file,
            dir: data_dir.join(name),
            items: RwLock::new(items),
            current: Mutex::new(HashMap::new()),
            asked: Mutex::new(Default::default()),
            wake: tokio::sync::Notify::new(),
            taught: Default::default(),
            recent_lock: Mutex::new(()),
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
    /// `states/<id>/<file>` (what was learned is learned again from them).
    pub fn export(&self) -> (Vec<u8>, Vec<(String, Vec<u8>)>) {
        let items = self.all();
        let mut pictures = Vec::new();
        for s in &items {
            for e in s.labels.iter().flat_map(|l| &l.examples) {
                for f in [&e.thumb, &e.full].into_iter().filter(|f| !f.is_empty()) {
                    if let Ok(b) = std::fs::read(self.dir.join(&s.id).join(f)) {
                        pictures.push((format!("{}/{}/{}", self.name, s.id, f), b));
                    }
                }
            }
        }
        (serde_json::to_vec_pretty(&items).unwrap_or_default(), pictures)
    }

    /// From a backup: states in it replace those with the same id here
    /// (others here are kept); `picture(id, file)` gives an example
    /// picture's bytes. Returns how many were brought in.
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
                self.unlearn(&s.id);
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
            object: s.object.clone(),
            cameras: s.cameras.clone(),
            quiet: s.quiet.clone(),
            labels: s
                .labels
                .iter()
                .map(|l| LabelInfo {
                    name: l.name.clone(),
                    examples: l.examples.iter().map(|e| e.thumb.clone()).collect(),
                    auto: l.examples.iter().filter(|e| e.auto).map(|e| e.thumb.clone()).collect(),
                })
                .collect(),
            current: self.current.locked().get(&s.id).cloned().unwrap_or_default(),
            learning: self.learning(s),
            recent: self.recent(&s.id).len(),
        }
    }

    pub fn current(&self, id: &str) -> Current {
        self.current.locked().get(id).cloned().unwrap_or_default()
    }

    pub fn create(&self, camera: &str, name: &str, region: Option<[f32; 4]>, interval_secs: u32, notify: bool, labels: &[String]) -> Result<String> {
        self.insert(State {
            id: String::new(),
            camera: camera.to_string(),
            name: clean(name, "name")?,
            region: region_ok(region)?,
            mask: String::new(),
            object: String::new(),
            cameras: Vec::new(),
            quiet: Vec::new(),
            interval_secs: interval_secs.clamp(2, 3600),
            notify,
            labels: names_ok(labels)?,
        })
    }

    /// Your own kind of thing: `names` among the objects of kind `object`, and everything else (`things::OTHER`).
    pub fn create_thing(&self, object: &str, cameras: Vec<String>, name: &str, names: &[String]) -> Result<String> {
        if !crate::things::KINDS.contains(&object) {
            bail!("unknown kind of object");
        }
        let mut names: Vec<String> = names.iter().filter(|n| !n.trim().eq_ignore_ascii_case(crate::things::OTHER)).cloned().collect();
        names.push(crate::things::OTHER.to_string());
        self.insert(State {
            id: String::new(),
            camera: String::new(),
            name: clean(name, "name")?,
            region: None,
            mask: String::new(),
            object: object.to_string(),
            cameras,
            quiet: Vec::new(),
            interval_secs: default_interval(),
            notify: false,
            labels: names_ok(&names)?,
        })
    }

    /// Change a thing's settings.
    pub fn update_thing(&self, id: &str, name: &str, cameras: Vec<String>, quiet: Vec<String>) -> Result<()> {
        let name = clean(name, "name")?;
        {
            let mut it = self.items.writer();
            let s = it.iter_mut().find(|s| s.id == id).context(UNKNOWN)?;
            s.quiet = quiet.into_iter().filter(|q| q != crate::things::OTHER && s.labels.iter().any(|l| l.name == *q)).collect();
            (s.name, s.cameras) = (name, cameras);
        }
        self.save()
    }

    fn insert(&self, mut s: State) -> Result<String> {
        if self.items.reader().len() >= 50 {
            bail!("at most 50 {}", if s.object.is_empty() { "learned states" } else { "kinds of things" });
        }
        use rand_core::RngCore;
        let mut b = [0u8; 6];
        rand_core::OsRng.fill_bytes(&mut b);
        s.id = b.iter().map(|x| format!("{x:02x}")).collect();
        let id = s.id.clone();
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
        let s = self.get(id).context(UNKNOWN)?;
        let (new, mask) = area_ok(new, mask)?;
        if s.region == new && s.mask == mask {
            return Ok(Recut::default());
        }
        let mut r = Recut::default();
        for e in s.labels.iter().flat_map(|l| &l.examples).filter(|e| !e.auto) {
            if self.cut(id, e, (s.region, &s.mask), (new, &mask)).is_some() {
                r.kept += 1;
            } else {
                r.lost += 1;
            }
        }
        Ok(r)
    }

    /// Change a state's settings. A changed area cuts each example's
    /// picture to the new area (`cut`) and starts learning afresh;
    /// an example that can't be cut is removed (the page asks first, from
    /// `recut_preview`), and the pictures waiting to be sorted go.
    pub fn update(&self, id: &str, name: &str, region: Option<[f32; 4]>, mask: &str, interval_secs: u32, notify: bool) -> Result<Recut> {
        let name = clean(name, "name")?;
        let (region, mask) = area_ok(region, mask)?;
        let before = self.get(id).context(UNKNOWN)?;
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
                std::fs::write(d.join(&file), f.fit(THUMB).jpeg(85)?)?;
                cuts.insert(e.thumb.clone(), file);
            }
        }
        let mut gone: Vec<String> = Vec::new();
        {
            let mut it = self.items.writer();
            let s = it.iter_mut().find(|s| s.id == id).context(UNKNOWN)?;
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
                            (e.v, e.m) = (String::new(), NO_NUMBERS.to_string());
                            done.kept += !e.auto as usize;
                            true
                        }
                        None => {
                            gone.push(e.thumb.clone());
                            gone.extend((!e.full.is_empty()).then(|| e.full.clone()));
                            done.lost += !e.auto as usize;
                            false
                        }
                    });
                }
            }
        }
        self.save()?;
        if moved {
            self.current.locked().remove(id);
            self.unlearn(id);
            self.retain_recent(id, |_| false)?;
        }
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
        self.taught.locked().remove(id);
        let _ = std::fs::remove_dir_all(self.dir.join(id));
        self.save()
    }

    /// Add an example to a label (created if new).
    /// `whole`: the whole camera picture it was taken from (kept so the
    /// area can be changed later without losing the example).
    /// `auto`: GAZE sorted it by itself.
    pub fn add_example(&self, id: &str, label: &str, jpeg: &[u8], whole: Option<&[u8]>, auto: bool) -> Result<()> {
        let label = clean(label, "state name")?;
        let file = {
            let mut it = self.items.writer();
            let s = it.iter_mut().find(|s| s.id == id).context(UNKNOWN)?;
            let pos = match s.labels.iter().position(|l| l.name.eq_ignore_ascii_case(&label)) {
                Some(p) => p,
                None => {
                    if s.labels.len() >= crate::teach::MAX_NAMES {
                        bail!("at most {} states per item", crate::teach::MAX_NAMES);
                    }
                    s.labels.push(LabelSet { name: label.clone(), examples: Vec::new() });
                    s.labels.len() - 1
                }
            };
            if !auto && s.labels[pos].examples.iter().filter(|e| !e.auto).count() >= MAX_EXAMPLES {
                bail!("\"{}\" has {MAX_EXAMPLES} examples already: remove some first", s.labels[pos].name);
            }
            // (Unique in the state: two added in the same millisecond.)
            let mut t = Local::now().timestamp_millis();
            while s.labels.iter().flat_map(|l| &l.examples).any(|e| e.thumb == format!("{t}.jpg")) {
                t += 1;
            }
            let file = format!("{t}.jpg");
            let full = if whole.is_some() { format!("{t}.full.jpg") } else { String::new() };
            let l = &mut s.labels[pos];
            l.examples.push(Example { thumb: file.clone(), full: full.clone(), auto, v: String::new(), m: NO_NUMBERS.to_string() });
            (file, full)
        };
        let (file, full) = file;
        let d = self.dir.join(id);
        std::fs::create_dir_all(&d)?;
        std::fs::write(d.join(&file), jpeg)?;
        if let Some(w) = whole {
            std::fs::write(d.join(&full), w)?;
        }
        self.touched(id);
        self.save()
    }

    pub fn remove_example(&self, id: &str, thumb: &str) -> Result<()> {
        self.take_example(id, thumb, true)
    }

    /// (`last`: a name whose last picture this was goes too, unless only two names would be fewer, or it is "something else".)
    fn take_example(&self, id: &str, thumb: &str, last: bool) -> Result<()> {
        let mut files = vec![thumb.to_string()];
        {
            let mut it = self.items.writer();
            let s = it.iter_mut().find(|s| s.id == id).context(UNKNOWN)?;
            let i = s.labels.iter().position(|l| l.examples.iter().any(|e| e.thumb == thumb)).context("that picture is gone")?;
            let l = &mut s.labels[i];
            files.extend(l.examples.iter().filter(|e| e.thumb == thumb && !e.full.is_empty()).map(|e| e.full.clone()));
            l.examples.retain(|e| e.thumb != thumb);
            if last && l.examples.is_empty() && l.name != crate::things::OTHER && s.labels.len() > 2 {
                let l = s.labels.remove(i);
                s.quiet.retain(|q| *q != l.name);
            }
        }
        // (The names are file names we made: never a path.)
        for f in files {
            if !f.contains(['/', '\\']) && !f.contains("..") {
                let _ = std::fs::remove_file(self.dir.join(id).join(f));
            }
        }
        self.touched(id);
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
            bail!(UNKNOWN);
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
        let (old, mut keep): (Vec<Change>, Vec<Change>) = self.history(id).into_iter().partition(|x| x.at < cutoff);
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
            // (So do the pictures waiting to be sorted.)
            let old = self.retain_recent(&st.id, |r| r.at >= from(if r.camera.is_empty() { &st.camera } else { &r.camera }).map_or(floor, |f| f.max(floor)));
            if let Err(e) = old {
                tracing::warn!("\"{}\": couldn't tidy its pictures waiting to be sorted: {e:#}", st.name);
            }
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
            self.bump();
        }
    }

    /// The page should ask again.
    fn bump(&self) {
        self.changes.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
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
    picture_from(mgr, rt, at, false).await
}

/// (`sub_first`: from the timeline's sub-stream copy when there is one.)
async fn picture_from(mgr: &crate::manager::Manager, rt: &crate::manager::CameraRuntime, at: DateTime<Local>, sub_first: bool) -> Result<crate::imgutil::Frame> {
    let ffmpeg = mgr.config().server.ffmpeg_path;
    let mut why = None;
    for (path, off) in footage_at(rt, at, sub_first)? {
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
fn footage_at(rt: &crate::manager::CameraRuntime, at: DateTime<Local>, sub_first: bool) -> Result<Vec<(PathBuf, f64)>> {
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

/// Unsure looks are learned from by GAZE itself only if the state was sure the same before and after, this far apart at most.
const DOUBT: Duration = Duration::from_secs(15 * 60);
/// Without examples yet, a picture to sort is looked for this often.
const GATHER: Duration = Duration::from_secs(120);

/// What the looks at a state are doing (`run`).
#[derive(Default)]
struct Watch {
    last: Option<Instant>,
    debounce: Debounce,
    /// What the person taught it, at its last look (`teach::Model::mine`), and whether that changed since: its next
    /// sure answer is then a new starting point, not a change in the scene (not logged or told).
    mine: Option<u64>,
    retaught: bool,
    failing: bool,
    /// The last sure look (when, and which state), and the least sure one since.
    sure: Option<(Instant, String)>,
    doubt: Option<(crate::teach::Said, Vec<u8>)>,
    learned_own: Option<Instant>,
}

/// Runs for as long as GAZE does; idle until there is a state.
pub async fn run(mgr: Arc<crate::manager::Manager>) {
    use crate::teach::{Eyes, LIGHT_EYE, SURE};
    tokio::time::sleep(Duration::from_secs(30)).await;
    let models = mgr.data_dir.join("models");
    let mut watches: HashMap<String, Watch> = HashMap::new();
    let mut kept = Kept::default();
    loop {
        mgr.states.carry_on_from_history();
        let asked = mgr.states.take_asked();
        let todo = mgr.states.all();
        if todo.is_empty() {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(10)) => {}
                _ = mgr.states.wake.notified() => {}
            }
            continue;
        }
        watches.retain(|id, _| todo.iter().any(|s| s.id == *id));
        // One full-quality picture per camera per round, shared by its states.
        let mut hd_frames: HashMap<String, crate::imgutil::Frame> = HashMap::new();
        let mut eyes: Option<Eyes> = None;
        for s in todo {
            let model = mgr.states.model(&s.id);
            let w = watches.entry(s.id.clone()).or_default();
            let now_asked = asked.contains(&s.id);
            // A change seen once is looked at again at once, not after a whole interval: changes show in seconds.
            let every = if model.is_some() { Duration::from_secs(s.interval_secs as u64) } else { GATHER };
            if !now_asked && !w.debounce.pending() && w.last.is_some_and(|t| t.elapsed() < every) {
                continue;
            }
            w.last = Some(Instant::now());
            let Some(rt) = mgr.camera(&s.camera) else {
                mgr.states.set_current(&s.id, Current { note: "this camera was removed".into(), ..Default::default() });
                continue;
            };
            if !now_asked {
                crate::load::wait_for_cpu(85, Duration::from_secs(60)).await;
            }
            let started = Instant::now();
            // The picture models: the sharp one only when something sees with it.
            let sharp = model.as_ref().filter(|m| m.sharp()).map(|_| crate::clip::id_of(&mgr.config().ai.states_model));
            if eyes.as_ref().is_none_or(|e| model.as_ref().is_some_and(|m| !e.fits(m))) {
                match Eyes::open(&models, sharp.as_deref()).await {
                    Ok(e) => eyes = Some(e),
                    Err(e) => {
                        let prev = mgr.states.current(&s.id);
                        mgr.states.set_current(&s.id, Current { note: format!("the picture model isn't ready: {e:#}"), ..prev });
                        continue;
                    }
                }
            }
            let Some(eyes) = eyes.clone() else { continue };
            // (Learned with a picture model that is gone: it learns again, `learning.rs`.)
            let model = model.filter(|m| eyes.fits(m));
            let got = match current_frame(&mgr, &rt).await {
                Ok(f) => match hd_frames.get(&s.camera) {
                    Some(h) if rt.cfg.has_sub() && wants_hd(&s, f.width, f.height) => Ok((h.clone(), true)),
                    _ => Ok(sharpen(&mgr, &rt, &s, f).await),
                },
                Err(e) => Err(e),
            };
            let prev = mgr.states.current(&s.id);
            let (frame, hd) = match got {
                Ok(x) => x,
                Err(e) => {
                    mgr.states.set_current(&s.id, Current { note: format!("no picture from the camera: {e:#}"), checked: Some(Local::now()), ..prev });
                    continue;
                }
            };
            if hd {
                hd_frames.insert(s.camera.clone(), frame.clone());
            }
            // (Kept for the notification's picture, if the state changes.)
            let shot = frame.clone();
            let (s2, m2) = (s.clone(), model.clone());
            let said = tokio::task::spawn_blocking(move || -> Result<(crate::teach::Said, Vec<u8>)> {
                let p = piece(&s2, &frame).fit(THUMB);
                let said = match &m2 {
                    Some(m) => m.say(&eyes, &p)?,
                    None => crate::teach::Said { name: String::new(), score: 0.0, look: eyes.look(LIGHT_EYE, &p)? },
                };
                Ok((said, p.jpeg(85)?))
            })
            .await;
            let (said, jpeg) = match said {
                Ok(Ok(v)) => v,
                Ok(Err(e)) => {
                    if !std::mem::replace(&mut w.failing, true) {
                        tracing::warn!("learned state \"{}\": the picture can't be looked at: {e:#}", s.name);
                    }
                    continue;
                }
                Err(_) => continue,
            };
            if std::mem::take(&mut w.failing) {
                tracing::info!("learned state \"{}\": looked at again", s.name);
            }
            let now = Local::now();
            let sure = said.score >= SURE;
            // A picture to sort: nothing learned yet, unsure, or something else than it was.
            if (!sure || prev.label.as_deref() != Some(&said.name)) && kept.is_new(&s.id, &said.look) {
                let whole = shot.clone();
                let whole = tokio::task::spawn_blocking(move || whole.fit(WHOLE).jpeg(80).ok()).await.ok().flatten();
                let r = Recent { file: String::new(), full: String::new(), at: now, camera: s.camera.clone(), event: String::new(), name: said.name.clone(), score: said.score };
                if let Err(e) = mgr.states.add_recent(&s.id, r, &jpeg, whole.as_deref()) {
                    tracing::debug!("learned states: {}: picture not kept: {e:#}", s.name);
                }
                mgr.states.bump();
            }
            let Some(model) = model else {
                let note = if s.ready() { "learning from your pictures…" } else { "" };
                mgr.states.set_current(&s.id, Current { score: 0.0, checked: Some(now), note: note.into(), hd, ..prev });
                continue;
            };
            learn_from_doubt(&mgr, &s, &model, w, &said, jpeg);
            let d = &mut w.debounce;
            if w.mine.replace(model.mine).is_some_and(|old| old != model.mine) {
                w.retaught = true;
            }
            let took = || started.elapsed().as_millis().min(u32::MAX as u128) as u32;
            let answer = sure.then(|| said.name.clone());
            let switch = if answer.is_some() && std::mem::take(&mut w.retaught) {
                // Taught anew: the answer may differ though nothing in the scene did. It is taken as it is now, quietly.
                *d = Debounce::default();
                if answer != prev.label {
                    tracing::info!("learned states: {}: now {} (taught anew; not a change in the scene)", s.name, said.name);
                    let cur = Current { label: answer, score: said.score, checked: Some(now), since: Some(now), note: String::new(), took_ms: took(), hd };
                    mgr.states.set_current(&s.id, cur);
                    continue;
                }
                None
            } else if now_asked && answer.is_some() && answer != prev.label {
                // Asked for: a clear answer counts at once.
                *d = Debounce::default();
                answer.clone()
            } else {
                d.feed(prev.label.as_deref(), answer.as_deref())
            };
            let mut cur = Current { score: said.score, checked: Some(now), note: String::new(), took_ms: took(), hd, ..prev.clone() };
            if !sure {
                cur.note = format!("not sure now: looks {:.0}% like {}", said.score * 100.0, said.name);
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
        // (A change seen once: half a second later again.)
        let pause = Duration::from_millis(if watches.values().any(|w| w.debounce.pending()) { 500 } else { 2000 });
        tokio::select! {
            _ = tokio::time::sleep(pause) => {}
            _ = mgr.states.wake.notified() => {}
        }
    }
}

/// Learn from an unsure look by itself: the state was sure, and the same, shortly before and after it, so that is what the
/// picture shows. One picture in half an hour at most, and only once it is right about what the person sorted.
fn learn_from_doubt(mgr: &crate::manager::Manager, s: &State, model: &crate::teach::Model, w: &mut Watch, said: &crate::teach::Said, jpeg: Vec<u8>) {
    if said.score < crate::teach::SURE {
        if w.doubt.as_ref().is_none_or(|d| said.score < d.0.score) {
            w.doubt = Some((said.clone(), jpeg));
        }
        return;
    }
    let before = w.sure.replace((Instant::now(), said.name.clone()));
    let (Some((at, was)), Some((guess, jpeg))) = (before, w.doubt.take()) else { return };
    // (It must have looked most like that then, too: the door may have been open for a moment.)
    if was == said.name
        && was == guess.name
        && at.elapsed() <= DOUBT
        && model.right.is_some_and(|r| r >= TRUSTED)
        && w.learned_own.is_none_or(|t| t.elapsed() > Duration::from_secs(1800))
    {
        w.learned_own = Some(Instant::now());
        match mgr.states.add_auto(&s.id, &was, &jpeg) {
            Ok(()) => tracing::info!("learned states: {}: an unsure look was {was}: learned from", s.name),
            Err(e) => tracing::debug!("learned states: {}: {e:#}", s.name),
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
    let (title, body) = (format!("{camera}: {} is now {new}", s.name), format!("{} changed from {old} to {new} at {at}.", s.name));
    let msg = crate::notify::Message { click: cfg.address(), picture, ..crate::notify::Message::new(title, body, "eyes") };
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
    fn changes_are_logged_and_old_ones_dropped() {
        let d = std::env::temp_dir().join(format!("gaze-sthist-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let st = StateStore::open(&d, "states");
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
        let st = StateStore::open(&d, "states");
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
        let st = StateStore::open(&d, "states");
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
        let s = State { name: "Garage door".into(), region: Some([0.2, 0.2, 0.3, 0.3]), ..bin() };
        let jpg = change_picture(&s, "open", &f).unwrap();
        let back = crate::imgutil::decode_jpeg(&jpg).unwrap();
        // The whole picture (made smaller to send), with the box drawn on it.
        assert_eq!((back.width, back.height), (1280, 720));
        assert!(back.rgb.iter().any(|&v| v.abs_diff(90) > 40));
        // No area: the picture as it is.
        let plain = crate::imgutil::decode_jpeg(&change_picture(&State { region: None, ..s }, "open", &f).unwrap()).unwrap();
        assert!(plain.rgb.iter().all(|&v| v.abs_diff(90) < 12));
    }

    fn bin() -> State {
        serde_json::from_str(r#"{"id": "a", "camera": "c", "name": "Bin"}"#).unwrap()
    }

    #[test]
    fn a_change_must_be_seen_three_times_in_a_row() {
        let mut d = Debounce::default();
        assert_eq!(d.feed(Some("open"), Some("open")), None);
        assert_eq!(d.feed(Some("open"), Some("closed")), None);
        // A flicker back cancels it.
        assert_eq!(d.feed(Some("open"), Some("open")), None);
        assert_eq!(d.feed(Some("open"), Some("closed")), None);
        assert_eq!(d.feed(Some("open"), Some("closed")), None);
        assert_eq!(d.feed(Some("open"), Some("closed")), Some("closed".into()));
        // Unsure looks change nothing and reset the count.
        assert_eq!(d.feed(Some("closed"), Some("open")), None);
        assert_eq!(d.feed(Some("closed"), None), None);
        assert_eq!(d.feed(Some("closed"), Some("open")), None);
        // The very first answer also needs three looks.
        let mut d = Debounce::default();
        assert_eq!(d.feed(None, Some("open")), None);
        assert_eq!(d.feed(None, Some("open")), None);
        assert_eq!(d.feed(None, Some("open")), Some("open".into()));
    }

    #[test]
    fn a_small_area_is_cut_from_the_full_quality_picture() {
        let mut s = State { region: None, ..bin() };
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
        let from = StateStore::open(&a, "states");
        let id = from.create("garage", "Door", None, 10, false, &["open".into(), "shut".into()]).unwrap();
        from.add_example(&id, "open", b"jpeg-1", None, false).unwrap();
        from.add_example(&id, "shut", b"jpeg-2", None, false).unwrap();
        let (json, pics) = from.export();
        assert_eq!(pics.len(), 2);
        let to = StateStore::open(&b, "states");
        let got = to.import(&json, |id, f| pics.iter().find(|p| p.0 == format!("states/{id}/{f}")).map(|p| p.1.clone())).unwrap();
        assert_eq!(got, 1);
        let s = to.get(&id).unwrap();
        assert!(s.ready());
        let thumb = &s.labels[0].examples[0].thumb;
        assert_eq!(std::fs::read(to.example_path(&id, thumb).unwrap()).unwrap(), b"jpeg-1");
        // Opened again (after a restart): still there.
        assert!(StateStore::open(&b, "states").get(&id).is_some());
        // A name that is a path is refused.
        let bad = json;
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
        let st = StateStore::open(&dir, "states");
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
        let s = StateStore::open(&dir, "states");
        let id = s.create("cam", "Door", Some([0.0, 0.0, 0.5, 0.5]), 10, false, &["open".into(), "shut".into()]).unwrap();
        let whole = scene(true, 1.0, 1);
        let jpg = |f: &crate::imgutil::Frame| f.jpeg(90).unwrap();
        let piece = whole.crop(0.0, 0.0, 0.5, 0.5);
        // With the whole picture; an old one without (its picture 320×180);
        // an old one whose picture is small.
        s.add_example(&id, "open", &jpg(&piece.fit(240)), Some(&jpg(&whole)), false).unwrap();
        s.add_example(&id, "shut", &jpg(&piece.resize(320, 180)), None, false).unwrap();
        s.add_example(&id, "shut", &jpg(&piece.resize(80, 45)), None, false).unwrap();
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
        assert!(ex.iter().all(|e| e.m == NO_NUMBERS && !old.contains(&e.thumb)), "new pictures");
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
        let s = StateStore::open(&dir, "states");
        let id = s.create("cam", "Garage door", None, 10, false, &["open".into(), "closed".into()]).unwrap();
        assert!(s.create("cam", " ", None, 10, false, &[]).is_err());
        assert!(s.create("cam", "x", None, 10, false, &["a".into(), "A".into()]).is_err());
        assert!(s.create("cam", "x", Some([0.9, 0.9, 0.5, 0.5]), 10, false, &[]).is_err());
        s.add_example(&id, "open", b"jpg", None, false).unwrap();
        assert!(!s.get(&id).unwrap().ready());
        s.add_example(&id, "closed", b"jpg", None, false).unwrap();
        assert!(s.get(&id).unwrap().ready());
        // Survives a restart.
        let again = StateStore::open(&dir, "states");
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
}
