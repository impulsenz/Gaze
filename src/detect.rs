//! Motion detection and object recognition for one camera.
//!
//! An ffmpeg process decodes the sub-stream at a few frames per second into
//! raw RGB. Motion is found by comparing each frame with a slowly updated
//! background. On motion, frames are sent to the AI (at most every
//! `ai_interval` seconds). Activity is grouped into events, saved with a
//! thumbnail, and (in event-recording modes) turned into full-quality clips.

use crate::address::redact;
use crate::ai::{AiError, AiHandle, Detection};
use crate::buffer::EventBuffer;
use crate::clock::{DateTime, Duration as CDuration, Local};
use crate::config::CameraConfig;
use crate::events::{Event, EventStore, Label, SeenBox};
use crate::ffmpeg;
use crate::imgutil::Frame;
use crate::manager::RuntimeEnv;
use crate::sync::MutexExt;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

/// Events longer than this are split.
const MAX_EVENT_SECONDS: i64 = 600;
const ANALYSIS_WIDTH: u32 = 640;
/// How long a frame waits before analysis, so late damage reports still apply.
const ANALYSIS_DELAY: Duration = Duration::from_millis(700);
/// The same while someone watches the live AI boxes (`watched`): their boxes are this much fresher, so they
/// keep up with people walking. A damage report later than this is missed for those frames; the colour-cast
/// check (`tint`) still catches most broken frames at once. Recording is not affected either way.
const ANALYSIS_DELAY_WATCHED: Duration = Duration::from_millis(300);
/// What was heard or told (`Detector::external`) makes an alert only if the camera's video comes within this time.
const EXTERNAL_WITHIN: Duration = Duration::from_secs(30);
/// How long the detector waits for an alert's picture to be written before it goes on without it.
const PICTURE_WAIT: Duration = Duration::from_secs(5);

/// Write a picture into `dir`, on a thread where waiting for the drive holds up nothing else (the detector's own runs
/// the page too). Under a temporary name first, so a browser never reads half of one. False when it couldn't be
/// written, or not in time (`PICTURE_WAIT`: a drive that hangs doesn't stop detection).
async fn write_picture(dir: std::path::PathBuf, name: String, pic: Frame) -> bool {
    let job = tokio::task::spawn_blocking(move || -> Result<()> {
        std::fs::create_dir_all(&dir)?;
        let tmp = dir.join(format!("{name}.tmp"));
        std::fs::write(&tmp, pic.jpeg(85)?)?;
        Ok(std::fs::rename(&tmp, dir.join(&name))?)
    });
    matches!(tokio::time::timeout(PICTURE_WAIT, job).await, Ok(Ok(Ok(()))))
}

/// Spots broken frames. Damaged H.264/H.265 frames keep most of their
/// brightness but get wrong colours (green, pink, smeared colour blocks):
/// across most of the picture the colour changes while the brightness
/// hardly does. A real object changes brightness too and covers only part
/// of the picture. Day/night switches are accepted after a while.
#[derive(Default)]
pub struct TintCheck {
    /// Per cell: (brightness, red-green, blue-green), slowly updated.
    cells: Vec<[f32; 3]>,
    odd_frames: u32,
}

const TINT_COLS: usize = 16;
const TINT_ROWS: usize = 9;

impl TintCheck {
    fn measure(f: &Frame) -> Vec<[f32; 3]> {
        let (w, h) = (f.width as usize, f.height as usize);
        let mut out = vec![[0f32; 3]; TINT_COLS * TINT_ROWS];
        let mut n = vec![0u32; TINT_COLS * TINT_ROWS];
        for y in (0..h).step_by(3) {
            let cy = y * TINT_ROWS / h.max(1);
            for x in (0..w).step_by(3) {
                let i = (y * w + x) * 3;
                let (r, g, b) = (f.rgb[i] as f32, f.rgb[i + 1] as f32, f.rgb[i + 2] as f32);
                let c = cy * TINT_COLS + x * TINT_COLS / w.max(1);
                out[c][0] += 0.3 * r + 0.59 * g + 0.11 * b;
                out[c][1] += r - g;
                out[c][2] += b - g;
                n[c] += 1;
            }
        }
        for (o, k) in out.iter_mut().zip(n) {
            let k = k.max(1) as f32;
            o.iter_mut().for_each(|v| *v /= k);
        }
        out
    }

    /// True if this frame looks broken.
    pub fn check(&mut self, f: &Frame) -> bool {
        if f.width < 16 || f.height < 9 {
            return false;
        }
        let now = Self::measure(f);
        if self.cells.len() != now.len() {
            self.cells = now;
            return false;
        }
        let odd = self
            .cells
            .iter()
            .zip(&now)
            .filter(|(b, c)| {
                let dl = (c[0] - b[0]).abs();
                let dc = ((c[1] - b[1]).powi(2) + (c[2] - b[2]).powi(2)).sqrt();
                dc > 22.0 && dc > dl * 1.2
            })
            .count();
        if odd * 100 >= now.len() * 55 {
            self.odd_frames += 1;
            // Still "odd" after ~10 s: the scene really changed (e.g. the
            // camera switched between night and colour mode).
            if self.odd_frames > 50 {
                self.cells = now;
                self.odd_frames = 0;
            }
            return true;
        }
        self.odd_frames = 0;
        for (b, c) in self.cells.iter_mut().zip(&now) {
            for k in 0..3 {
                b[k] = b[k] * 0.95 + c[k] * 0.05;
            }
        }
        false
    }
}

#[cfg(test)]
mod tint_tests {
    use super::*;

    fn frame(f: impl Fn(usize, usize) -> [u8; 3]) -> Frame {
        let (w, h) = (160usize, 90usize);
        let mut rgb = Vec::with_capacity(w * h * 3);
        for y in 0..h {
            for x in 0..w {
                rgb.extend(f(x, y));
            }
        }
        Frame { width: w as u32, height: h as u32, rgb: Arc::new(rgb) }
    }

    #[test]
    fn broken_colours_but_not_a_red_van() {
        // A grey driveway with a white wall.
        let scene = |x: usize, y: usize| {
            if y < 30 { [230, 230, 230] } else { [110 + (x % 7) as u8, 110, 112] }
        };
        let mut t = TintCheck::default();
        for _ in 0..5 {
            assert!(!t.check(&frame(scene)));
        }
        // A red van covering the left 40%: a real object.
        assert!(!t.check(&frame(|x, y| if x < 64 && y > 20 { [200, 40, 35] } else { scene(x, y) })));
        // Same brightness, colours wrong everywhere (pink / green): broken.
        assert!(t.check(&frame(|x, y| {
            let [r, g, b] = scene(x, y);
            [r.saturating_add(25), g.saturating_sub(30), b.saturating_add(25)]
        })));
        // The normal picture again is fine.
        assert!(!t.check(&frame(scene)));
    }
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct DetectStatus {
    pub running: bool,
    /// Motion right now.
    pub motion: bool,
    /// When something last moved, as GAZE or the camera itself saw it.
    #[serde(skip)]
    pub moved_at: Option<Instant>,
    /// Share of the picture that changed, 0..1.
    pub motion_level: f32,
    /// Moving objects at least the minimum size, right now.
    pub objects: Vec<MotionObject>,
    /// Size of the biggest moving area right now (pixels of 640×360).
    pub biggest_px: u32,
    /// Biggest object in the last few seconds (easier to read than the live value).
    pub peak_px: u32,
    /// Objects seen in the event in progress.
    pub active_labels: Vec<Label>,
    /// What the AI's latest look found, if that was in the last few seconds (the live badge: only
    /// while it is on screen). Filled by `Detector::status`.
    pub on_screen: Vec<String>,
    pub event_active: bool,
    /// What is in the picture now, moving or not, and how many (inview.rs; for home.rs). Filled by `Detector::status`.
    pub in_view: std::collections::BTreeMap<String, usize>,
    pub last_event: Option<DateTime<Local>>,
    /// What the AI found in its latest look (for PTZ follow), and when.
    #[serde(skip)]
    pub seen_now: Vec<SeenBox>,
    #[serde(skip)]
    pub seen_at: Option<Instant>,
    pub ai_error: Option<String>,
    pub error: Option<String>,
    pub fps: f32,
    /// Parked vehicles being ignored ("car", …).
    pub parked: Vec<String>,
    /// Decoding the camera's pictures on the GPU right now.
    pub gpu_decoding: bool,
}

/// What the parcel watch is doing (Settings → Parcels, shown like a learned state's status).
#[derive(Debug, Clone, Default, Serialize)]
pub struct PackageWatch {
    /// A visit is going on: the spot is checked once it's over.
    pub visit: bool,
    /// The spot looked different after the visit: checked again then, to see the change stays.
    pub waiting_until: Option<DateTime<Local>>,
    /// The last decision after a visit that reached the spot.
    pub last: Option<PackageDecision>,
    /// Since when a parcel is on the spot (the watch remembers one left).
    pub present_since: Option<DateTime<Local>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PackageDecision {
    pub at: DateTime<Local>,
    /// What GAZE decided, in words ("Parcel left in the package spot", "A person or animal is still there"…).
    pub text: String,
    /// A parcel there after it: yes (left), no (taken), or unknown (nothing changed, or it couldn't tell).
    pub parcel: Option<bool>,
    /// The alert of the visit (its "after" picture goes with the notification).
    pub event: String,
}

/// The parcel log (Settings → Parcels → History): every decision after a visit, kept
/// `PARCEL_HISTORY_DAYS` in the camera's folder.
pub const PARCEL_LOG: &str = "parcel-history.jsonl";
pub const PARCEL_HISTORY_DAYS: i64 = 90;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParcelEntry {
    pub at: DateTime<Local>,
    pub text: String,
    /// A parcel on the spot after it: yes, no, or unknown (a visit that changed nothing known).
    pub parcel: Option<bool>,
    pub event: String,
    /// The spot after the visit (an alert file), when the spot changed.
    #[serde(default)]
    pub pic: String,
    /// How it was decided (Settings → Parcels → History → Why), absent before 1.0.21.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<ParcelWhy>,
}

/// The measurements behind a parcel decision, to tune the spot and its settings by.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ParcelWhy {
    /// The watched spot (zone) it is about.
    pub zone: String,
    /// What the AI saw in the alert ("person", "dog"…).
    pub seen: Vec<String>,
    /// How long the visit lasted, in seconds.
    pub visit_secs: i64,
    /// A person or animal was still on the spot when it ended.
    pub living: bool,
    /// How different the spot looks after the visit than before it, 0–1 (none when not measured).
    pub change: Option<f32>,
    /// The difference that counts as something left or taken.
    pub limit: f32,
    /// The change was still there a minute later (none when not checked).
    pub stayed: Option<bool>,
    /// Pictures of the spot empty that GAZE was shown.
    pub taught: usize,
    /// The spot looked like one of those before / after the visit (none when none taught).
    pub empty_before: Option<bool>,
    pub empty_after: Option<bool>,
    /// How sure the picture model was that the spot showed a parcel before /
    /// after the visit, 0–1 (none when it didn't look: no change, or the model
    /// not downloaded). Neither sure: light or shadows, no parcel.
    pub ai_before: Option<f32>,
    pub ai_after: Option<f32>,
}

/// The logged decisions, oldest first.
pub fn parcel_history(camera_dir: &std::path::Path) -> Vec<ParcelEntry> {
    let Ok(text) = std::fs::read_to_string(camera_dir.join(PARCEL_LOG)) else { return Vec::new() };
    text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

/// Held while a camera's parcel log is rewritten (logging and tidying).
static PARCEL_LOG_LOCK: Mutex<()> = Mutex::new(());

/// Log a decision, dropping what is older than `PARCEL_HISTORY_DAYS`.
pub fn record_parcel(camera_dir: &std::path::Path, e: ParcelEntry) -> Result<()> {
    let cutoff = e.at - CDuration::days(PARCEL_HISTORY_DAYS);
    let _one = PARCEL_LOG_LOCK.locked();
    let mut all: Vec<ParcelEntry> = parcel_history(camera_dir).into_iter().filter(|x| x.at >= cutoff).collect();
    all.push(e);
    let text: String = all.iter().filter_map(|x| serde_json::to_string(x).ok()).map(|l| l + "\n").collect();
    crate::sync::write_atomic(&camera_dir.join(PARCEL_LOG), text.as_bytes())?;
    Ok(())
}

/// Drop the decisions logged before `cutoff` (None: only those older than
/// `PARCEL_HISTORY_DAYS`), except those `keep` holds on to (an alert an
/// Evidence Locker case holds). The log follows the alerts it is about: their
/// pictures go with them. Returns how many went.
pub fn tidy_parcel_history(camera_dir: &std::path::Path, cutoff: Option<DateTime<Local>>, keep: impl Fn(&ParcelEntry) -> bool) -> usize {
    let floor = Local::now() - CDuration::days(PARCEL_HISTORY_DAYS);
    let cutoff = cutoff.map_or(floor, |c| c.max(floor));
    let _one = PARCEL_LOG_LOCK.locked();
    let file = camera_dir.join(PARCEL_LOG);
    let Ok(text) = std::fs::read_to_string(&file) else { return 0 };
    let (old, rest): (Vec<ParcelEntry>, Vec<ParcelEntry>) = text.lines().filter_map(|l| serde_json::from_str(l).ok()).partition(|e: &ParcelEntry| e.at < cutoff && !keep(e));
    if old.is_empty() {
        return 0;
    }
    let done = if rest.is_empty() {
        std::fs::remove_file(&file)
    } else {
        let text: String = rest.iter().filter_map(|x| serde_json::to_string(x).ok()).map(|l| l + "\n").collect();
        crate::sync::write_atomic(&file, text.as_bytes())
    };
    if done.is_err() {
        return 0;
    }
    let events = camera_dir.join("events");
    for f in old.iter().filter_map(parcel_pictures).flatten() {
        let _ = std::fs::remove_file(events.join(f));
    }
    old.len()
}

/// The spot pictures that only a decision's log line keeps, after and before (in the camera's alerts folder): a
/// decision with no alert (`parcel_verdict`: parcel-<time>-after.jpg). They go with the line. An alert's own parcel
/// pictures go with the alert (`Event::files`). A line naming anything else (a damaged or altered log) names none.
pub fn parcel_pictures(e: &ParcelEntry) -> Option<[String; 2]> {
    if !e.event.is_empty() || !e.pic.starts_with("parcel-") || e.pic.contains(['/', '\\']) {
        return None;
    }
    let stem = e.pic.strip_suffix("-after.jpg")?;
    Some([e.pic.clone(), format!("{stem}-before.jpg")])
}

pub struct Detector {
    cam: CameraConfig,
    env: Arc<RuntimeEnv>,
    ai: Arc<AiHandle>,
    store: Arc<EventStore>,
    buffer: Option<Arc<EventBuffer>>,
    status: Mutex<DetectStatus>,
    package: Mutex<PackageWatch>,
    latest: Mutex<Option<Frame>>,
    latest_at: Mutex<Option<Instant>>,
    /// Analysed frames, also used for the live grid (saves a second decode).
    frames: tokio::sync::watch::Sender<Option<Frame>>,
    /// (width, height) of the sub-stream, if known.
    relay: Arc<crate::relay::Relay>,
    /// Follows objects through the camera's zones.
    zones: Mutex<crate::zones::ZoneWatch>,
    /// The parcel watch (parcel.rs): the package spot, a parcel on it or not.
    spot: Mutex<crate::parcel::Spot>,
    /// The AI's last look found a person or animal on the package spot:
    /// (when, a person).
    spot_living: Mutex<Option<(Instant, bool)>>,
    /// When the quiet spot was last looked at.
    spot_last: Mutex<Instant>,
    /// The taught empty pictures' signatures, and when they were read.
    spot_empties: Mutex<Option<(Instant, Vec<Vec<f32>>)>>,
    /// What is in the picture now, also standing still (for Home Assistant).
    in_view: Mutex<crate::inview::InView>,
    /// The number plates there now (inplate.rs).
    pub plates: Mutex<crate::inplate::Plates>,
    /// Who is there now, by face (inface.rs).
    pub faces: Mutex<crate::inface::Faces>,
    /// Parked vehicles (no alerts until they move).
    parked: Mutex<crate::stationary::Stationary>,
    /// The full-quality stream, for checking what the AI found (none when
    /// the camera has no separate sub-stream: it's already the same).
    relay_main: Option<Arc<crate::relay::Relay>>,
    /// What the camera itself reported (ONVIF events), or a sound heard:
    /// (label, note, reported by the camera), to start or extend an alert on
    /// the next analysed frame.
    external: Mutex<Vec<(String, String, bool, Instant)>>,
    /// When someone last looked at the live boxes (`live_boxes`): while they
    /// do, the AI also looks when nothing moves, so the boxes stay on people
    /// standing still.
    watched: Mutex<Option<Instant>>,
    /// The AI's boxes followed from look to look (stable numbers, speed: boxes.rs).
    tracker: Mutex<crate::boxes::Tracker>,
    /// The boxes of the last look as Live draws them (`live_boxes`).
    live: Mutex<Vec<crate::boxes::Tracked>>,
}

/// How long a sighting keeps the AI looking at every analysed frame
/// (following), and how long one look at the live boxes counts as watching.
const FOLLOW_SECS: u64 = 3;

/// What an AI look is for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Look {
    /// Something moves (or the camera follows people): alerts and all else.
    Motion,
    /// Nothing moves, someone watches the live boxes (`live_boxes`): it changes no alert.
    Boxes,
    /// Nothing moves: only what is in the picture (inview.rs). No alert, no boxes, no badge.
    Quiet,
}

/// What set off an alert that has nothing to see (a sound, or something Home Assistant told of), to write on
/// its picture: "Heard: smoke or fire alarm", "Garage door opened".
pub fn caption_for(e: &Event) -> Option<String> {
    let told = e.told_events();
    if !told.is_empty() {
        return Some(told.join(" - "));
    }
    if !e.labels.iter().any(|l| l.label == "sound") {
        return None;
    }
    let heard: Vec<&str> = e.notes.iter().filter_map(|n| n.strip_prefix("Heard: ")).collect();
    (!heard.is_empty()).then(|| format!("Heard: {}", heard.join(" - ")))
}

/// `f` with `text` written across the middle, big enough to read on a
/// thumbnail (the bottom is covered by the alert card's own captions).
pub fn captioned(f: &Frame, text: &str) -> Frame {
    let mut px = (*f.rgb).clone();
    let mut scale = ((f.width / 200) as i32).clamp(2, 6);
    // Smaller for a long text, to fit across.
    while scale > 1 && crate::draw::text_width(text, scale) + 8 * scale > f.width as i32 {
        scale -= 1;
    }
    let (tw, th) = (crate::draw::text_width(text, scale) + 4 * scale, 11 * scale);
    let x = ((f.width as i32 - tw) / 2).max(0);
    let y = (f.height as i32 - th) / 2;
    crate::draw::caption(&mut px, f.width, f.height, x, y, text, scale);
    Frame { width: f.width, height: f.height, rgb: Arc::new(px) }
}

/// A full-quality picture of this moment (at most 1920 px wide).
pub async fn hd_frame(relay: &crate::relay::Relay, ffmpeg: &str) -> Result<Frame> {
    let _connect = relay.subscribe();
    let info = relay.wait_info(Duration::from_secs(10)).await;
    let (sw, sh) = info.and_then(|i| Some((i.width?, i.height?))).map(|(w, h)| relay.rotated(w, h)).ok_or_else(|| anyhow::anyhow!("main stream size not known"))?;
    let w = sw.clamp(2, 1920) & !1;
    let h = ((w as f32 * sh as f32 / sw.max(1) as f32).round() as u32).max(2) & !1;
    let rgb = crate::relay::grab_rgb_live(relay, ffmpeg, w, h).await?;
    Ok(Frame { width: w, height: h, rgb: Arc::new(rgb) })
}

struct Active {
    event: Event,
    last_activity: DateTime<Local>,
    qualified: bool,
    /// When the motion of this event began, and how many times the AI has
    /// looked since (for "ignore animals": motion only alerts once the AI
    /// has had a look).
    began: Instant,
    ai_looks: u32,
    /// The AI saw an animal that isn't watched for (a cat, a dog …) at some
    /// point during this event.
    animal_seen: bool,
    /// Score of the AI detection in the thumbnail (0 = motion picture, -1 = none).
    thumb_score: f32,
    thumb_at: Instant,
    /// Largest motion seen, for picking the motion thumbnail.
    motion_best: f32,
    /// Recent recognitions (to settle one label per object).
    seen: Vec<(Detection, Instant)>,
}

/// Pictures of the package spot with nothing on it (taught in Settings →
/// Parcels), in a folder of the camera.
pub const EMPTY_SPOT_DIR: &str = "package-empty";
pub const EMPTY_SPOT_MAX: usize = 12;
/// A spot this alike one of those pictures counts as empty.
const EMPTY_ALIKE: f32 = crate::parcel::EMPTY_ALIKE;
/// How long what the AI last saw counts as on screen (the AI looks every second or two while something moves).
const ON_SCREEN_SECS: u64 = 4;
/// Where the parcel watch remembers a parcel on the spot (camera folder).
pub const PARCEL_STATE: &str = "parcel-state.json";

/// Is this person, pet or animal: something that comes and goes (or sits
/// down for a while) and is never a parcel.
fn is_living(label: &str) -> bool {
    label == "person" || crate::ai::ANIMALS.contains(&label)
}

impl Detector {
    pub fn new(
        cam: CameraConfig,
        env: Arc<RuntimeEnv>,
        ai: Arc<AiHandle>,
        store: Arc<EventStore>,
        buffer: Option<Arc<EventBuffer>>,
        relay: Arc<crate::relay::Relay>,
        relay_main: Option<Arc<crate::relay::Relay>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            cam,
            env,
            ai,
            store: store.clone(),
            buffer,
            status: Mutex::new(DetectStatus::default()),
            package: Mutex::new(PackageWatch::default()),
            latest: Mutex::new(None),
            latest_at: Mutex::new(None),
            frames: tokio::sync::watch::Sender::new(None),
            relay,
            zones: Mutex::new(crate::zones::ZoneWatch::default()),
            spot: Mutex::new(crate::parcel::Spot::open(store.dir().parent().map(|d| d.join(PARCEL_STATE)))),
            spot_living: Mutex::new(None),
            spot_last: Mutex::new(Instant::now()),
            spot_empties: Mutex::new(None),
            parked: Mutex::new(crate::stationary::Stationary::open(Some(store.dir().join("parked.json")))),
            relay_main,
            external: Mutex::new(Vec::new()),
            watched: Mutex::new(None),
            tracker: Mutex::new(crate::boxes::Tracker::default()),
            live: Mutex::new(Vec::new()),
            in_view: Mutex::new(crate::inview::InView::default()),
            plates: Mutex::new(crate::inplate::Plates::default()),
            faces: Mutex::new(crate::inface::Faces::default()),
        })
    }

    /// The camera itself detected something (its own motion, person or
    /// vehicle detection, a doorbell press; `by_camera`), or GAZE heard a
    /// sound: an alert, as if GAZE had seen it.
    pub fn external(&self, label: &str, note: &str, by_camera: bool) {
        let mut q = self.external.locked();
        if q.len() < 20 {
            q.push((label.to_string(), note.to_string(), by_camera, Instant::now()));
        }
    }

    /// Is there video to make an alert of now?
    pub fn sees(&self) -> bool {
        self.latest_at.locked().is_some_and(|t| t.elapsed() < Duration::from_secs(10))
    }

    /// What the AI sees on the picture right now (the boxes of its last look,
    /// if recent), for drawing on the live picture: each with its number and
    /// speed (boxes.rs) and how old its picture is, so the page can move it
    /// on to where the thing is now. Marks the camera as watched (see
    /// `watched`).
    pub fn live_boxes(&self) -> Vec<crate::boxes::Aged> {
        *self.watched.locked() = Some(Instant::now());
        if !self.status.locked().seen_at.is_some_and(|t| t.elapsed() < Duration::from_millis(2500)) {
            return Vec::new();
        }
        let now = Local::now().timestamp_millis();
        self.live.locked().iter().map(|b| crate::boxes::Aged { age: (now - b.t).max(0), b: b.clone() }).collect()
    }

    /// Does someone look at the boxes on Live now?
    pub fn watched(&self) -> bool {
        self.watched.locked().is_some_and(|t| t.elapsed() < Duration::from_secs(FOLLOW_SECS))
    }

    pub fn status(&self) -> DetectStatus {
        let mut s = self.status.locked().clone();
        s.in_view = self.in_view.locked().there(Instant::now());
        if s.seen_at.is_some_and(|t| t.elapsed() < Duration::from_secs(ON_SCREEN_SECS)) {
            for b in &s.seen_now {
                if !s.on_screen.contains(&b.label) {
                    s.on_screen.push(b.label.clone());
                }
            }
        }
        s
    }

    /// Frames as they are analysed (RGB, about 640 px wide).
    pub fn subscribe_frames(&self) -> tokio::sync::watch::Receiver<Option<Frame>> {
        self.frames.subscribe()
    }

    /// The most recent analysed frame.
    pub fn latest_frame(&self) -> Option<Frame> {
        self.latest.locked().clone()
    }

    /// Analysis size: 640 px wide, keeping the sub-stream's shape. Comes once the camera sends video (a decoder started
    /// before that only says that nothing comes).
    async fn frame_size(&self) -> (u32, u32) {
        // (Kept until the size is known.)
        let _video = self.relay.video().await;
        let info = self.relay.wait_info(Duration::from_secs(30)).await;
        let size = info.as_ref().and_then(|i| Some((i.width?, i.height?))).map(|(w, h)| self.relay.rotated(w, h));
        // (The camera doesn't say how large its picture is: wide, as nearly all are, rather than a picture of 16×8.)
        let (sw, sh) = size.unwrap_or_else(|| {
            let kind = info.as_ref().map_or("no video yet", |i| &i.codec);
            warn!("[{}] detection: the size of the camera's picture isn't known ({kind}): taken for 16:9", self.cam.name);
            (ANALYSIS_WIDTH, ANALYSIS_WIDTH * 9 / 16)
        });
        let w = ANALYSIS_WIDTH.min(sw.max(2)) & !1;
        let h = (((w as f32 * sh as f32 / sw.max(1) as f32).round() as u32).max(2)) & !1;
        (w, h)
    }

    pub async fn run(self: Arc<Self>, cancel: CancellationToken) {
        // Sub-streams are small: the CPU decodes them more cheaply than the
        // GPU (plus copying frames back), unless the test at start-up found otherwise.
        let mut use_gpu = self.env.hardware.hwaccel != "none" && self.env.hardware.gpu_substreams;
        let mut failures = 0;
        let mut active: Option<Active> = None;
        loop {
            // (While the camera is offline there is nothing to do.)
            tokio::select! {
                _ = self.relay.video() => {}
                _ = cancel.cancelled() => {}
            }
            let (started, connection, pictures) = (Instant::now(), self.relay.status().connects, self.frames.subscribe());
            let res = self.clone().run_once(use_gpu, &cancel, &mut active).await;
            if cancel.is_cancelled() {
                if let Some(a) = active.take() {
                    self.finish(a);
                }
                self.status.locked().running = false;
                return;
            }
            // (Did the camera go away? Its connection says why, and looks for it again.)
            let dropped = self.relay.dropped(connection);
            if let Err(e) = res {
                let msg = redact(&format!("{e:#}"), self.cam.live_url());
                if dropped {
                    debug!("[{}] detection: {msg}", self.cam.name);
                } else {
                    warn!("[{}] detection: {msg}", self.cam.name);
                }
                self.status.locked().error = Some(msg);
            }
            self.status.locked().running = false;
            // (A graphics card that hangs says nothing, and gives no picture.)
            if !dropped && (started.elapsed() < Duration::from_secs(15) || !pictures.has_changed().unwrap_or(true)) {
                failures += 1;
                if use_gpu && failures >= 2 {
                    warn!("[{}] detection: GPU decoding failed, using CPU", self.cam.name);
                    use_gpu = false;
                }
            } else {
                failures = 0;
            }
            let wait = Duration::from_secs((2u64 << failures.min(5)).min(60));
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = cancel.cancelled() => {}
            }
        }
    }

    async fn run_once(self: Arc<Self>, use_gpu: bool, cancel: &CancellationToken, active: &mut Option<Active>) -> Result<()> {
        self.status.locked().gpu_decoding = use_gpu;
        let d = &self.cam.detect;
        let (w, h) = tokio::select! {
            size = self.frame_size() => size,
            // (A camera that doesn't answer: closing GAZE, or saving the camera's settings, doesn't wait for it.)
            _ = cancel.cancelled() => return Ok(()),
        };
        let url = self.cam.live_url().to_string();
        let mut cmd = crate::load::cmd(&self.env.ffmpeg_path);
        // Warnings too: damaged-frame reports are often only warnings.
        cmd.args(["-hide_banner", "-loglevel", "warning"]);
        if use_gpu {
            cmd.args(ffmpeg::decode_args(&self.env.hardware, false));
        }
        cmd.args(self.relay.decode_input_args())
            .args(["-an", "-vf", &format!("fps={},scale={w}:{h}", d.fps), "-pix_fmt", "rgb24", "-f", "rawvideo", "pipe:1"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let (mut child, said) = crate::ran::start(&mut cmd, &format!("[{}] detection", self.cam.name))?;
        let mut stdout = child.stdout.take().context("no stdout")?;
        let stop_feed = CancellationToken::new();
        let _feed = crate::relay::feed(self.relay.subscribe(), child.stdin.take().context("no stdin")?, stop_feed.clone(), &said);
        let _stop_on_exit = stop_feed.drop_guard();
        // When the decoder reports a damaged frame (lost packets), frames
        // are smeared until the next keyframe: don't use them.
        let damaged_at: Arc<Mutex<Option<Instant>>> = Arc::new(Mutex::new(None));
        if let Some(stderr) = child.stderr.take() {
            let (name, said) = (self.cam.name.clone(), said.clone());
            let damaged = damaged_at.clone();
            let ending = cancel.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                let mut filter = ffmpeg::StderrFilter::default();
                while let Ok(Some(line)) = lines.next_line().await {
                    said.add(&line);
                    // Lost or corrupt stream data: the next frames are broken.
                    let l = line.to_ascii_lowercase();
                    if l.contains("[mpegts") || l.contains("corrupt") || l.contains("concealing") {
                        *damaged.locked() = Some(Instant::now());
                        continue;
                    }
                    if l.contains("deprecated") {
                        continue;
                    }
                    let before = filter.decode_warnings;
                    // (Being stopped, it complains that nobody reads its pictures any more.)
                    if let Some(msg) = filter.filter(&line).filter(|_| !ending.is_cancelled()) {
                        warn!("[{name}] detection ffmpeg: {}", redact(&msg, &url));
                    }
                    if filter.decode_warnings > before {
                        *damaged.locked() = Some(Instant::now());
                    }
                }
            });
        }
        {
            let mut s = self.status.locked();
            s.running = true;
            s.error = None;
        }
        info!("[{}] detection: started ({}×{} at {} fps)", self.cam.name, w, h, d.fps);

        let frame_len = (w * h * 3) as usize;
        let mut motion = MotionDetector::new(w, h, MotionSettings::from(d));
        let mut peak_at = Instant::now();
        // (The frame, the moment it shows (ms), what the AI found, what the look was for.)
        let (ai_tx, mut ai_rx) = mpsc::channel::<(Frame, i64, Result<Vec<Detection>, AiError>, Look)>(4);
        let mut ai_busy = false;
        let mut last_ai = Instant::now() - Duration::from_secs(3600);
        let mut last_quiet = last_ai;
        let mut fps_count = 0u32;
        let mut fps_since = Instant::now();
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        let mut pending: std::collections::VecDeque<(Frame, Instant)> = Default::default();
        let mut tint = TintCheck::default();
        let (mut last_pic, mut last_prune): (Option<i64>, Instant) = (None, Instant::now() - Duration::from_secs(3600));
        let mut was_settling = false;

        // The other branches of the select below interrupt the read: see FrameReader.
        let mut reader = FrameReader::new(frame_len);
        let mut frame_started = Instant::now();
        loop {
            let mut buf;
            tokio::select! {
                r = tokio::time::timeout(Duration::from_secs(20).saturating_sub(frame_started.elapsed()), reader.read_from(&mut stdout)) => {
                    match r {
                        Ok(Ok(Some(b))) => buf = b,
                        Ok(Ok(None)) => continue,
                        Ok(Err(e)) => match said.over(&mut child).await {
                            Some(why) => bail!("detection stream ended: {why}"),
                            None => return Err(e).context("detection stream ended"),
                        },
                        Err(_) => {
                            said.over(&mut child).await;
                            bail!("no video for 20s")
                        }
                    }
                    frame_started = Instant::now();
                }
                Some((frame, shot_ms, res, look)) = ai_rx.recv() => {
                    ai_busy = false;
                    self.handle_ai(frame, shot_ms, res, look, active).await;
                    continue;
                }
                _ = tick.tick() => {
                    self.check_end(active);
                    continue;
                }
                _ = cancel.cancelled() => {
                    let _ = child.kill().await;
                    return Ok(());
                }
            }
            // Privacy areas: blacked out before anything sees the frame (the
            // grid, motion, the AI, alert pictures, the time-lapse).
            if !self.cam.privacy.is_empty() {
                self.cam.paint_privacy(&mut buf, w, h);
            }
            let frame = Frame { width: w, height: h, rgb: Arc::new(buf) };
            // The live grid gets every frame right away.
            *self.latest.locked() = Some(frame.clone());
            *self.latest_at.locked() = Some(Instant::now());
            self.frames.send_replace(Some(frame.clone()));
            // A sudden colour cast (typically green) is a broken frame even
            // when the decoder said nothing.
            if tint.check(&frame) {
                *damaged_at.locked() = Some(Instant::now());
            }
            pending.push_back((frame, Instant::now()));
            fps_count += 1;
            if fps_since.elapsed() >= Duration::from_secs(5) {
                self.status.locked().fps = fps_count as f32 / fps_since.elapsed().as_secs_f32();
                fps_count = 0;
                fps_since = Instant::now();
            }

            // Frames are analysed a moment after they arrive: the decoder
            // reports damage on a separate channel, sometimes after the
            // broken frame itself has come out.
            let delay = if self.watched() { ANALYSIS_DELAY_WATCHED } else { ANALYSIS_DELAY };
            while let Some((frame, at)) = pending.pop_front_if(|(_, at)| at.elapsed() >= delay) {
                let damaged = damaged_at.locked().is_some_and(|t| t + Duration::from_millis(1500) >= at);
                if damaged {
                    // Keep the event alive but don't learn from or save broken
                    // frames; start the motion background afresh afterwards.
                    motion.restart();
                    continue;
                }
                // The time-lapse: one picture per interval, as it's recorded
                // (see picturelog).
                let shot = Local::now() - CDuration::from_std(at.elapsed()).unwrap_or_default();
                let step = crate::picturelog::seconds() as i64 * 1000;
                let slot = shot.timestamp_millis() / step;
                if last_pic != Some(slot) {
                    last_pic = Some(slot);
                    if let Some(cam_dir) = self.store.dir().parent().map(|p| p.to_path_buf()) {
                        let f = frame.clone();
                        let prune = last_prune.elapsed() > Duration::from_secs(600);
                        if prune {
                            last_prune = Instant::now();
                        }
                        tokio::task::spawn_blocking(move || {
                            let _ = crate::picturelog::save(&cam_dir, shot, &f);
                            if prune {
                                crate::picturelog::prune(&cam_dir);
                            }
                        });
                    }
                }
                let m = motion.feed(&frame.rgb);
                // The camera turning itself (roaming, following) changes the
                // whole picture: that isn't motion. Afterwards the motion
                // background starts afresh. The AI still looks meanwhile
                // when the camera follows people.
                let settling = self.cam.ptz.enabled && crate::ptz_auto::settling(&self.cam.id);
                if was_settling && !settling {
                    motion.restart();
                }
                was_settling = settling;
                let look_anyway = settling && self.cam.ptz.follow;
                let moving = d.motion && !settling && m.as_ref().is_some_and(|m| m.moving);
                // Where things move, for the Heat map page: all of it, however it is set up to alert.
                if !settling && let Some(m) = m.as_ref().filter(|m| !m.raw.is_empty()) {
                    crate::heatmap::motion(&self.cam.id, Local::now().timestamp_millis(), &m.raw);
                }
                {
                    let mut s = self.status.locked();
                    s.motion = moving;
                    if moving {
                        s.moved_at = Some(Instant::now());
                    }
                    s.motion_level = m.as_ref().map_or(0.0, |m| m.fraction);
                    s.objects = m.as_ref().map(|m| m.objects.clone()).unwrap_or_default();
                    s.biggest_px = m.as_ref().map_or(0, |m| m.biggest);
                    if peak_at.elapsed() > Duration::from_secs(3) {
                        s.peak_px = 0;
                    }
                    if s.biggest_px >= s.peak_px {
                        s.peak_px = s.biggest_px;
                        peak_at = Instant::now();
                    }
                }
                let now = Local::now();
                if moving && let Some(o) = m.as_ref().and_then(|m| m.objects.first()) {
                    // Thumbnail around the biggest moving object.
                    self.on_motion(active, now, &frame, (o.x, o.y, o.w, o.h), o.size as f32).await;
                }
                // The parcel watch: anything moving on the package spot counts as a visit
                // (all motion, whatever its size or travel: a courier's arm counts).
                let near: &[MotionObject] = if settling { &[] } else { m.as_ref().map(|m| &m.objects[..]).unwrap_or(&[]) };
                self.parcel_step(&frame, near, settling, active);

                // What the camera itself reported.
                let ext = std::mem::take(&mut *self.external.locked());
                for (label, note, by_camera, at) in ext {
                    // (Its video was gone meanwhile: an alert now would say the wrong time.)
                    if at.elapsed() > EXTERNAL_WITHIN {
                        warn!("[{}] no alert for “{note}”: the camera sent no video when it happened", self.cam.name);
                        continue;
                    }
                    // (Only the camera's own motion detection counts as
                    // motion; a sound or a doorbell press doesn't.)
                    if label == "motion" && (active.is_none() || active.as_ref().is_some_and(|a| a.thumb_score < 0.0)) {
                        self.on_motion(active, now, &frame, (0.0, 0.0, 1.0, 1.0), 0.0).await;
                    }
                    if label == "motion" {
                        self.status.locked().moved_at = Some(Instant::now());
                    }
                    let a = active.get_or_insert_with(|| self.new_event(now));
                    a.last_activity = now;
                    if by_camera {
                        a.event.from_camera = true;
                    }
                    match a.event.labels.iter_mut().find(|l| l.label == label) {
                        Some(l) => l.last = Some(now),
                        None if label != "motion" => a.event.labels.push(Label { label: label.clone(), score: 1.0, color: None, first: Some(now), last: Some(now) }),
                        None => {}
                    }
                    if !note.is_empty() && !a.event.notes.contains(&note) {
                        a.event.notes.push(note.clone());
                    }
                    // A picture of the moment, saying what set it off: for a
                    // sound (replacing a plain motion picture; something the
                    // AI recognized stays the picture), or anything else
                    // the camera reported when there's no picture yet.
                    if a.thumb_score < 0.0 || (matches!(label.as_str(), "sound" | "event") && a.thumb_score < 0.01) {
                        let text = caption_for(&a.event).unwrap_or_else(|| if note.is_empty() { label.clone() } else { note.clone() });
                        let pic = captioned(&frame.fit(1280), &text);
                        self.save_thumb(a, &pic, (0.0, 0.0, 1.0, 1.0), 0.0, vec![]).await;
                        a.thumb_score = 0.01;
                    }
                    if !a.qualified {
                        a.qualified = true;
                        info!(target: "event", "[{}] {}", self.cam.name, if note.is_empty() { "the camera detected motion" } else { &note });
                    }
                    self.store.save_detected(a.event.clone());
                    self.mark_active(a);
                }

                // Object recognition only while motion is happening: no motion,
                // nothing is sent to the AI.
                // Following: while something watched for was seen in the last
                // few seconds, or someone watches the live boxes, the AI looks
                // at every analysed frame it can (not every `ai_interval`), so
                // people are followed closely and more of each visit is seen.
                // Watched but nothing moving: it still looks (for the boxes
                // only, at most once a second while nobody is in view), so a
                // person standing still keeps their box; such looks change no
                // alert.
                let ai = self.ai.get();
                let watched = self.watched();
                let seen_recently = {
                    let s = self.status.locked();
                    !s.seen_now.is_empty() && s.seen_at.is_some_and(|t| t.elapsed() < Duration::from_secs(FOLLOW_SECS))
                };
                let boxes_only = !(moving || look_anyway);
                let every = if seen_recently || watched { d.ai_interval.min(1.0 / d.fps.max(1) as f64) } else { d.ai_interval };
                let every = if boxes_only && !seen_recently { every.max(1.0) } else { every };
                let wanted = (!boxes_only || watched) && last_ai.elapsed().as_secs_f64() >= every * crate::load::ai_slowdown();
                // Nothing moving and nobody watching: a quiet look now and then, so Home Assistant
                // knows of a parked car or someone standing still (inview.rs). Only while Home Assistant is told.
                let quiet = !wanted && boxes_only && !settling && crate::home::on() && {
                    let due = self.in_view.locked().due(&d.parked_objects).as_secs_f64().max(1.0);
                    last_ai.elapsed().min(last_quiet.elapsed()).as_secs_f64() >= due * crate::load::ai_slowdown()
                };
                if d.ai && ai.enabled() && !ai_busy && (wanted || quiet) {
                    ai_busy = true;
                    let look = if quiet {
                        last_quiet = Instant::now();
                        Look::Quiet
                    } else {
                        last_ai = Instant::now();
                        if boxes_only { Look::Boxes } else { Look::Motion }
                    };
                    let tx = ai_tx.clone();
                    let f = frame.clone();
                    // Where the motion is, for a closer look if the whole
                    // picture shows nothing (small or far-away objects).
                    let near = m.as_ref().and_then(|m| m.objects.first()).map(|o| (o.x, o.y, o.w, o.h));
                    let want = d.clone();
                    let shot_ms = shot.timestamp_millis();
                    tokio::spawn(async move {
                        let mut res = ai.detect(&f).await;
                        if let Ok(dets) = &mut res
                            && !dets.iter().any(|x| want.wants(&x.label, x.score))
                            && let Some((crop, [ox, oy, sw, sh])) = near.and_then(|n| zoom_on(&f, n))
                            && let Ok(more) = ai.detect(&crop).await
                        {
                            dets.extend(more.into_iter().map(|x| Detection { x: ox + x.x * sw, y: oy + x.y * sh, w: x.w * sw, h: x.h * sh, ..x }));
                        }
                        let _ = tx.send((f, shot_ms, res, look)).await;
                    });
                }
            }
            self.check_end(active);
        }
    }

    fn new_event(&self, now: DateTime<Local>) -> Active {
        let id = format!("ev-{}", now.format("%Y%m%d-%H%M%S-%3f"));
        if let Some(b) = &self.buffer {
            b.hold(&id, now);
        }
        Active {
            event: Event {
                id,
                camera: self.cam.id.clone(),
                start: now,
                end: now,
                labels: vec![],
                motion: false,
                thumb: None,
                clip: None,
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
                from_camera: false,
                hd_snap: None,
                meaning: None,
                named: Vec::new(),
                seen: String::new(),
            },
            last_activity: now,
            qualified: false,
            began: Instant::now(),
            ai_looks: 0,
            animal_seen: false,
            thumb_score: -1.0,
            thumb_at: Instant::now() - Duration::from_secs(10),
            motion_best: 0.0,
            seen: Vec::new(),
        }
    }

    async fn on_motion(&self, active: &mut Option<Active>, now: DateTime<Local>, frame: &Frame, bbox: (f32, f32, f32, f32), fraction: f32) {
        let a = active.get_or_insert_with(|| self.new_event(now));
        a.event.motion = true;
        // With "objects" as the trigger, motion only keeps a pending event open.
        a.last_activity = now;
        // Until the AI recognizes something, the thumbnail is the frame with
        // the most motion so far.
        if a.thumb_score <= 0.0 && fraction > a.motion_best * 1.2 && a.thumb_at.elapsed() > Duration::from_millis(800) {
            a.motion_best = fraction;
            let (x, y, w, h) = bbox;
            let boxes = vec![SeenBox { label: "motion".into(), score: 0.0, x, y, w, h }];
            self.save_thumb(a, frame, bbox, 0.0, boxes).await;
        }
        // "Check motion with AI first": the AI looks at the frames of the
        // motion (at least twice, or up to 4 s in case it's busy) before it
        // becomes an alert; motion with an animal that isn't watched for
        // never does (and is dropped when it ends, see finish()).
        let d = &self.cam.detect;
        // (Ignore pets works the same way, for dogs and cats.)
        let wait_for_ai =
            (d.ignore_animals || d.ignore_pets) && d.ai && self.ai.get().enabled() && (a.animal_seen || (a.ai_looks < 2 && a.began.elapsed() < Duration::from_secs(4)));
        if d.alert_on_motion() && !a.qualified && !wait_for_ai {
            a.qualified = true;
            info!(target: "event", "[{}] motion detected", self.cam.name);
            self.store.save_detected(a.event.clone());
            self.mark_active(a);
        }
    }

    /// One AI look's results, for the picture of moment `shot_ms` (ms).
    async fn handle_ai(&self, frame: Frame, shot_ms: i64, res: Result<Vec<Detection>, AiError>, look: Look, active: &mut Option<Active>) {
        let d = &self.cam.detect;
        let dets = match res {
            Ok(d) if look != Look::Motion => {
                self.status.locked().ai_error = None;
                d
            }
            Ok(d) => {
                self.status.locked().ai_error = None;
                // Following people on the floor plan (tracks.rs): hands over what
                // was found and nothing more; a no-op unless it is switched on.
                crate::tracks::observe(&self.cam.id, Local::now().timestamp_millis(), &frame, &d);
                // And for the Heat map page: everything the AI recognised, wanted or not.
                crate::heatmap::objects(&self.cam.id, Local::now().timestamp_millis(), &d);
                d
            }
            Err(e) => {
                let msg = e.to_string();
                let mut s = self.status.locked();
                if s.ai_error.as_deref() != Some(&msg) {
                    warn!("[{}] AI: {msg}", self.cam.name);
                }
                s.ai_error = Some(msg);
                return;
            }
        };
        // The same object recognized as two things: keep the more confident
        // one (before choosing which objects alert, so a cat that also
        // looks a bit like a person counts as a cat).
        let mut best = crate::ai::best_per_object(dets);
        // The areas drawn to ignore count for the AI too (not only for
        // motion): whatever started this look, something mostly inside
        // them is left out.
        if d.ai_ignores_mask
            && let Some(mask) = ignore_mask(d)
        {
            best.retain(|x| {
                let keep = masked_share(&mask, x) <= 0.5;
                if !keep {
                    tracing::debug!("[{}] {} in an ignored area: left out", self.cam.name, x.label);
                }
                keep
            });
        }
        {
            let found: Vec<(&str, f32)> =
                best.iter().filter(|x| d.objects.contains(&x.label) && crate::zones::counts(&self.cam.zones, x)).map(|x| (x.label.as_str(), x.score)).collect();
            self.in_view.locked().look(Instant::now(), &found, |l| d.sure(l));
        }
        if look == Look::Quiet {
            return;
        }
        let mut hits: Vec<Detection> = best.iter().filter(|x| d.wants(&x.label, x.score)).cloned().collect();
        {
            let mut s = self.status.locked();
            s.seen_now = hits.iter().map(|x| SeenBox { label: x.label.clone(), score: x.score, x: x.x, y: x.y, w: x.w, h: x.h }).collect();
            s.seen_at = Some(Instant::now());
        }
        // The same boxes, followed from look to look (each thing keeps its
        // number) for Live, and logged for recorded video (boxes.rs).
        let shown = self.tracker.locked().update(shot_ms, &hits);
        crate::boxes::log(&self.cam.id, shot_ms, &shown);
        *self.live.locked() = shown.clone();
        // The parcel watch: a person or animal on the package spot (any look, boxes-only ones too).
        if let Some(z) = self.watched_areas().first() {
            let on: Vec<&Detection> = best.iter().filter(|x| x.score >= 0.4 && is_living(&x.label) && z.reaches(x.x, x.y, x.w, x.h)).collect();
            if !on.is_empty() {
                *self.spot_living.locked() = Some((Instant::now(), on.iter().any(|x| x.label == "person")));
            }
        }
        if look == Look::Boxes {
            return;
        }
        // For "ignore animals": what this look found.
        if let Some(a) = active.as_mut() {
            a.ai_looks += 1;
            let animal = best.iter().any(|x| {
                let l = x.label.as_str();
                x.score >= d.sure(l).min(0.4)
                    && ((d.ignore_animals && crate::ai::ANIMALS.contains(&l)) || (d.ignore_pets && crate::ai::PETS.contains(&l)))
                    && !d.objects.contains(&x.label)
            });
            if animal && !a.animal_seen {
                a.animal_seen = true;
                tracing::debug!("[{}] an animal that isn't watched for is moving: no motion alert", self.cam.name);
            }
        }
        // Parked vehicles don't alert until they move.
        if d.ignore_parked && !d.parked_objects.is_empty() {
            // Tracked from every sighting (from 30%), not only those strong
            // enough to alert: a parked car that comes and goes around the
            // minimum confidence would otherwise be forgotten and alert again.
            let kinds = &d.parked_objects;
            let mut others: Vec<Detection> = hits.into_iter().filter(|h| !kinds.contains(&h.label)).collect();
            let candidates: Vec<Detection> = best.iter().filter(|x| x.score >= 0.3 && kinds.contains(&x.label)).cloned().collect();
            let (keep, notes) = self.parked.locked().filter(candidates, kinds, Duration::from_secs(d.parked_seconds.max(10) as u64));
            others.extend(keep.into_iter().filter(|x| d.wants(&x.label, x.score)));
            hits = others;
            let parked = self.parked.locked().parked();
            self.status.locked().parked = parked;
            for n in notes {
                info!(target: "event", "[{}] {n}", self.cam.name);
                if let Some(a) = active.as_mut()
                    && !a.event.notes.contains(&n)
                {
                    a.event.notes.push(n);
                }
            }
        }
        // ...and across the pictures of this alert.
        if let Some(a) = active.as_mut() {
            a.seen.retain(|(_, t)| t.elapsed() < Duration::from_secs(15));
            hits.retain(|h| !a.seen.iter().any(|(s, _)| s.label != h.label && s.score > h.score && crate::ai::same_object(s, h)));
            for h in &hits {
                // A more confident answer for something already labelled
                // differently: that earlier label was wrong.
                let wrong: Vec<String> =
                    a.seen.iter().filter(|(s, _)| s.label != h.label && s.score < h.score && crate::ai::same_object(s, h)).map(|(s, _)| s.label.clone()).collect();
                for w in wrong {
                    let elsewhere = a.seen.iter().any(|(s, _)| s.label == w && !crate::ai::same_object(s, h));
                    if !elsewhere {
                        a.event.labels.retain(|l| l.label != w);
                    }
                    a.seen.retain(|(s, _)| !(s.label == w && crate::ai::same_object(s, h)));
                }
            }
        }
        // Zones: required areas, crossings, loitering.
        let mut zone_notes = Vec::new();
        if !self.cam.zones.is_empty() {
            let r = self.zones.locked().check(&self.cam.zones, hits);
            hits = r.keep;
            zone_notes = r.notes;
        }
        let Some(best) = hits.iter().max_by(|x, y| x.score.total_cmp(&y.score)) else { return };
        let now = Local::now();
        let a = active.get_or_insert_with(|| self.new_event(now));
        let mut changed = !a.qualified;
        for n in zone_notes {
            if !a.event.notes.contains(&n) {
                info!(target: "event", "[{}] {n}", self.cam.name);
                a.event.notes.push(n);
                changed = true;
            }
        }
        for h in &hits {
            a.seen.push((h.clone(), Instant::now()));
        }
        a.last_activity = now;
        // Your own things among them ("Rex", "the courier's van"): looked at elsewhere (things.rs).
        let of_alert = |b: &&crate::boxes::Tracked| b.t == shot_ms && hits.iter().any(|h| h.label == b.label && (h.x, h.y, h.w, h.h) == (b.x, b.y, b.w, b.h));
        crate::things::observe(&self.cam.id, &a.event.id, &frame, shown.iter().filter(of_alert));
        let mut new_labels = Vec::new();
        let mut new_person = false;
        for h in &hits {
            // The object's colour, measured from the pixels in its box.
            let color = frame.color_name(h.x, h.y, h.w, h.h).map(str::to_string);
            match a.event.labels.iter_mut().find(|l| l.label == h.label) {
                Some(l) => {
                    if h.score > l.score + 0.05 {
                        changed = true;
                    }
                    l.first.get_or_insert(now);
                    l.last = Some(now);
                    if h.score > l.score || l.color.is_none() {
                        l.color = color.or(l.color.take());
                    }
                    l.score = l.score.max(h.score);
                }
                None => {
                    a.event.labels.push(Label { label: h.label.clone(), score: h.score, color, first: Some(now), last: Some(now) });
                    new_labels.push(format!("{} {:.0}%", h.label, h.score * 100.0));
                    new_person |= h.label == "person";
                    changed = true;
                }
            }
        }
        a.event.labels.sort_by(|x, y| y.score.total_cmp(&x.score));
        // AI pictures always win over motion pictures; then the most confident one.
        if best.score > a.thumb_score + 0.05 && (a.thumb_score <= 0.0 || a.thumb_at.elapsed() > Duration::from_secs(1)) {
            let boxes = hits.iter().map(|h| SeenBox { label: h.label.clone(), score: h.score, x: h.x, y: h.y, w: h.w, h: h.h }).collect();
            self.save_thumb(a, &frame, (best.x, best.y, best.w, best.h), best.score, boxes).await;
            changed = true;
        }
        if !new_labels.is_empty() {
            info!(target: "event", alert = %a.event.key(), "[{}] alert: {}", self.cam.name, new_labels.join(", "));
        }
        // A person, first seen on the sub-stream, on a camera that keeps no
        // full-quality video of this moment: one HD picture is kept for
        // face recognition (identify.rs uses it instead of the small frame).
        let hd_video_kept = self.cam.record_mode.continuous_stream() == Some(false) || self.cam.record_mode.event_clips();
        if new_person
            && !hd_video_kept
            && a.event.hd_snap.is_none()
            && let Some(relay) = self.relay_main.clone()
        {
            let name = format!("{}-hdface.jpg", a.event.id);
            let (path, ffmpeg, cam) = (self.store.dir().join(&name), self.env.ffmpeg_path.clone(), self.cam.name.clone());
            a.event.hd_snap = Some(name);
            changed = true;
            tokio::spawn(async move {
                let saved = match hd_frame(&relay, &ffmpeg).await {
                    Ok(f) => tokio::task::spawn_blocking(move || f.jpeg(92).and_then(|j| Ok(crate::sync::write(&path, j)?))).await.map_err(Into::into).and_then(|r| r),
                    Err(e) => Err(e),
                };
                if let Err(e) = saved {
                    tracing::debug!("[{cam}] HD face picture not saved: {e:#}");
                }
            });
        }
        a.qualified = true;
        // Only write when something changed (the final state is saved when the event ends).
        if changed {
            self.store.save_detected(a.event.clone());
        }
        self.mark_active(a);
    }

    async fn save_thumb(&self, a: &mut Active, frame: &Frame, (x, y, w, h): (f32, f32, f32, f32), score: f32, boxes: Vec<SeenBox>) {
        // The whole picture; for a recognized object the page zooms into
        // `focus` (the card keeps its size).
        let name = format!("{}.jpg", a.event.id);
        if write_picture(self.store.dir().to_path_buf(), name.clone(), frame.fit(640)).await {
            a.event.thumb = Some(name);
            a.event.focus = (score > 0.0).then_some([x, y, w, h]);
            // The picture is from a moment ago (analysis delay, AI time).
            a.event.thumb_at = Some(Local::now() - CDuration::milliseconds(1200));
            a.event.boxes = boxes;
            // What it shows, in words (kinds, colours, night or day).
            a.event.seen = crate::describe::describe(&a.event, frame, "").text;
            a.thumb_score = score;
            a.thumb_at = Instant::now();
        }
    }

    fn mark_active(&self, a: &Active) {
        let mut s = self.status.locked();
        s.event_active = true;
        s.active_labels = a.event.labels.clone();
        s.last_event = Some(a.event.start);
    }

    /// End the event when activity has stopped for the post-event time.
    fn check_end(&self, active: &mut Option<Active>) {
        let now = Local::now();
        // Kept open while more activity comes within the join time: one
        // alert and one video, however many times it triggers.
        let open = self.cam.detect.kept_open();
        if let Some(a) = active.take_if(|a| (now - a.last_activity).num_seconds() >= open || (now - a.event.start).num_seconds() > MAX_EVENT_SECONDS) {
            self.finish(a);
        }
    }

    /// How sure the picture model is that the spot shows a parcel in each of
    /// these pictures of it (before, after); None when it can't look (not
    /// downloaded yet). Takes a moment: only when the spot changed.
    fn parcel_chances(&self, before: &Frame, after: &Frame) -> Option<(f32, f32)> {
        let ai = self.ai.get();
        let sharp = crate::clip::id_of(&ai.cfg.states_model);
        // What this spot learned from your answers, once it is good enough.
        if let Some(dir) = self.store.dir().parent()
            && let Some(c) = crate::spot::chances(ai.models_dir(), &sharp, dir, &self.cam.detect.package_mask, [before, after])
        {
            return Some(c);
        }
        let clip = crate::clip::model_now(ai.models_dir(), &sharp)?;
        let look = |f: &Frame| clip.parcel_chance(f).map_err(|e| warn!("[{}] parcel check: {e:#}", self.cam.name)).ok();
        Some((look(before)?, look(after)?))
    }

    /// How the spot looks in each picture taught as "empty" (none taught: none).
    fn empty_spot_signatures(&self, z: &Watched) -> Vec<Vec<f32>> {
        let Some(dir) = self.store.dir().parent().map(|p| p.join(EMPTY_SPOT_DIR)) else { return Vec::new() };
        empty_signatures_in(&dir, z)
    }

    /// The parcel watch's state (a visit going on, waiting, a parcel there, the last decision).
    pub fn package_watch(&self) -> PackageWatch {
        let mut w = self.package.locked().clone();
        let d = &self.cam.detect;
        let spot = self.spot.locked();
        w.visit = spot.visiting();
        w.waiting_until = spot.deciding_at(hold_secs(d.package_left_seconds), hold_secs(d.package_taken_seconds));
        w.present_since = spot.present_since();
        w
    }

    /// The package spot as it looks now, if it is calm and empty: nobody there, no parcel, as it has looked for a while.
    pub fn calm_empty_spot(&self) -> Option<Frame> {
        let w = self.package_watch();
        if w.visit || w.waiting_until.is_some() || w.present_since.is_some() {
            return None;
        }
        let (z, f) = (self.watched_areas().into_iter().next()?, self.latest_frame()?);
        let usual = self.spot.locked().looks_usual(&z.signature(&f));
        usual.then(|| z.context(&f))
    }

    /// The spot is empty now (a picture of it empty was just taught).
    pub fn parcel_reset(&self) {
        self.spot.locked().reset();
        *self.spot_empties.locked() = None;
    }

    /// One analysed frame for the parcel watch (parcel.rs): is the spot being
    /// visited, and once quiet, what changed?
    fn parcel_step(&self, frame: &Frame, moving: &[MotionObject], settling: bool, active: &mut Option<Active>) {
        let Some(z) = self.watched_areas().into_iter().next() else { return };
        let living = self.spot_living.locked().filter(|(t, _)| t.elapsed() < Duration::from_secs(ON_SCREEN_SECS));
        let busy = settling || living.is_some() || moving.iter().any(|o| z.reaches(o.x, o.y, o.w, o.h));
        // Quiet: looked at twice a second at most.
        if !busy {
            let mut last = self.spot_last.locked();
            if last.elapsed() < Duration::from_millis(500) {
                return;
            }
            *last = Instant::now();
        }
        let labels: Vec<String> = active.as_ref().map(|a| a.event.labels.iter().map(|l| l.label.clone()).filter(|l| l != "package").collect()).unwrap_or_default();
        let event = active.as_ref().map(|a| a.event.id.clone());
        let empties = if busy { Vec::new() } else { self.empty_spot_signatures_cached(&z) };
        let d = &self.cam.detect;
        let verdict = self.spot.locked().step(
            Instant::now(),
            || crate::parcel::Look { sig: z.signature(frame), pic: z.context(frame) },
            crate::parcel::Seen { busy, person: living.is_some_and(|(_, p)| p), labels: &labels, event: event.as_deref() },
            hold_secs(d.package_left_seconds),
            hold_secs(d.package_taken_seconds),
            &empties,
            // (The picture model takes a moment: other work on this thread moves to another one.)
            &mut |b, a| tokio::task::block_in_place(|| self.parcel_chances(b, a)),
        );
        if let Some(v) = verdict {
            tokio::task::block_in_place(|| self.parcel_verdict(v, active));
        }
    }

    /// The taught empty pictures' signatures, read again once a minute.
    fn empty_spot_signatures_cached(&self, z: &Watched) -> Vec<Vec<f32>> {
        let mut c = self.spot_empties.locked();
        if let Some((at, v)) = c.as_ref()
            && at.elapsed() < Duration::from_secs(60)
        {
            return v.clone();
        }
        let v = self.empty_spot_signatures(z);
        *c = Some((Instant::now(), v.clone()));
        v
    }

    /// A parcel decision: logged (Settings → Parcels → History), told (`notify::parcels`), and added to the alert of the visit with the spot's pictures.
    fn parcel_verdict(&self, v: crate::parcel::Verdict, active: &mut Option<Active>) {
        info!(target: "event", "[{}] parcels: {}", self.cam.name, v.text);
        let at = Local::now();
        let event = v.event.clone().unwrap_or_default();
        let mut pic = String::new();
        let mut item = None;
        if let Some((before, after)) = &v.pictures {
            let stem = if event.is_empty() { format!("parcel-{}", at.format("%Y%m%d-%H%M%S")) } else { format!("{event}-parcel-{}", at.format("%H%M%S")) };
            let (bn, an) = (format!("{stem}-before.jpg"), format!("{stem}-after.jpg"));
            let dir = self.store.dir();
            if let (Ok(b), Ok(a)) = (before.jpeg(85), after.jpeg(85))
                && crate::sync::write(&dir.join(&bn), b).is_ok()
                && crate::sync::write(&dir.join(&an), a).is_ok()
            {
                pic = an.clone();
                item = Some(crate::events::ItemChange { zone: "the package spot".into(), before: bn, after: an, checked: false });
            }
        }
        if let Some(dir) = self.store.dir().parent()
            && let Err(e) = record_parcel(dir, ParcelEntry { at, text: v.text.clone(), parcel: v.parcel, event: event.clone(), pic, why: Some(v.why.clone()) })
        {
            warn!("[{}] parcel decision not logged: {e:#}", self.cam.name);
        }
        self.package.locked().last = Some(PackageDecision { at, text: v.text.clone(), parcel: v.parcel, event: event.clone() });
        // Only a change goes on the alert (left / taken / unsure).
        let Some(item) = item else { return };
        let add = |e: &mut Event| {
            e.items.push(item.clone());
            if !e.notes.contains(&v.text) {
                e.notes.push(v.text.clone());
            }
            if !e.labels.iter().any(|l| l.label == "package") {
                e.labels.push(Label { label: "package".into(), score: 1.0, color: None, first: None, last: None });
            }
        };
        match active.as_mut().filter(|a| a.event.id == event && a.qualified) {
            Some(a) => {
                add(&mut a.event);
                self.store.save_detected(a.event.clone());
            }
            None => {
                self.store.edit(&event, add);
            }
        }
    }

    fn finish(&self, mut a: Active) {
        {
            let mut s = self.status.locked();
            s.event_active = false;
            s.active_labels.clear();
        }
        let d = &self.cam.detect;
        // Motion that turned out to be a cat (or another animal that isn't
        // watched for), with nothing watched for seen: not kept as an alert.
        // (A person or anything else alerted on, seen with it, keeps the
        // alert: it then has labels.)
        if (d.ignore_animals || d.ignore_pets) && a.animal_seen && a.event.labels.is_empty() && a.event.items.is_empty() && a.qualified {
            info!(target: "event", "[{}] motion was an animal that isn't watched for: alert dropped", self.cam.name);
            self.store.delete(&a.event.id);
            a.qualified = false;
        }
        if !a.qualified {
            if let Some(b) = &self.buffer {
                b.release(&a.event.id);
            }
            if let Some(t) = &a.event.thumb {
                let _ = std::fs::remove_file(self.store.dir().join(t));
            }
            return;
        }
        a.event.end = a.last_activity.max(a.event.start + CDuration::seconds(1));
        self.store.save_detected(a.event.clone());
        if let Some(b) = &self.buffer {
            b.finish(&a.event.id, a.event.start - CDuration::seconds(d.pre_seconds as i64), a.event.end + CDuration::seconds(d.post_seconds as i64));
        }
    }
}

/// How the spot looks in each picture of it empty kept in this folder.
fn empty_signatures_in(dir: &std::path::Path, z: &Watched) -> Vec<Vec<f32>> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    rd.flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".jpg"))
        .take(EMPTY_SPOT_MAX)
        .filter_map(|e| std::fs::read(e.path()).ok())
        .filter_map(|b| crate::imgutil::decode_jpeg(&b).ok())
        .map(|f| z.signature(&f))
        .collect()
}

/// Cut the spot from the pictures taught as empty (whole camera pictures in `from`), for learning from, to
/// `to/taught-….jpg`; those of pictures taken away go.
pub fn cut_empty_pictures(d: &crate::config::DetectConfig, from: &std::path::Path, to: &std::path::Path) {
    let Some(cells) = crate::config::decode_mask(&d.package_mask).filter(|m| m.iter().any(|x| *x)) else { return };
    let z = Watched { cells };
    let names = |dir: &std::path::Path| -> Vec<String> {
        std::fs::read_dir(dir).map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.ends_with(".jpg")).collect()).unwrap_or_default()
    };
    let (have, made) = (names(from), names(to));
    for old in made.iter().filter(|n| n.strip_prefix("taught-").is_some_and(|n| !have.iter().any(|h| h == n))) {
        let _ = std::fs::remove_file(to.join(old));
    }
    for n in have.iter().filter(|n| !made.contains(&format!("taught-{n}"))) {
        let cut = || -> Result<()> {
            let f = crate::imgutil::decode_jpeg(&std::fs::read(from.join(n))?)?;
            Ok(crate::sync::write(&to.join(format!("taught-{n}")), z.context(&f).fit(crate::states::THUMB).jpeg(85)?)?)
        };
        if let Err(e) = cut() {
            tracing::debug!("parcels: {n}: {e:#}");
        }
    }
}

/// The package spot as it looks now (Settings → Parcels): "empty" (like a picture taught as empty), "something"
/// (like none of them), or "unknown" (none taught), how far it is from the nearest empty picture (0..1; below
/// `EMPTY_ALIKE` counts as empty), how many are taught, and the picture of just the spot. None: no spot painted.
/// The hold times of Settings → Parcels, kept to 5 s … 30 min.
fn hold_secs(s: u32) -> Duration {
    Duration::from_secs(s.clamp(5, 1800) as u64)
}

pub fn package_spot_now(d: &crate::config::DetectConfig, camera_dir: &std::path::Path, frame: &Frame) -> Option<(&'static str, Option<f32>, usize, Frame)> {
    let cells = crate::config::decode_mask(&d.package_mask).filter(|m| m.iter().any(|x| *x))?;
    let z = Watched { cells };
    let empties = empty_signatures_in(&camera_dir.join(EMPTY_SPOT_DIR), &z);
    let sig = z.signature(frame);
    let nearest = empties.iter().map(|e| crate::zones::area_change(e, &sig)).fold(None, |m: Option<f32>, c| Some(m.map_or(c, |m| m.min(c))));
    let verdict = match nearest {
        None => "unknown",
        Some(c) if c < EMPTY_ALIKE => "empty",
        Some(_) => "something",
    };
    Some((verdict, nearest, empties.len(), z.picture(frame)))
}

/// The threshold `package_spot_now`'s distance is held to.
pub const EMPTY_SPOT_ALIKE: f32 = EMPTY_ALIKE;

/// The package spot (camera → AI): cells painted on the picture, the same
/// grid as the ignore areas.
struct Watched {
    cells: Vec<bool>,
}

impl Watched {
    fn cell(p: [f32; 2]) -> usize {
        use crate::config::{MASK_H, MASK_W};
        let x = ((p[0].clamp(0.0, 1.0) * MASK_W as f32) as usize).min(MASK_W - 1);
        let y = ((p[1].clamp(0.0, 1.0) * MASK_H as f32) as usize).min(MASK_H - 1);
        y * MASK_W + x
    }
    fn contains(&self, p: [f32; 2]) -> bool {
        self.cells[Self::cell(p)]
    }
    /// Its box (x0, y0, x1, y1), 0..1 of the picture.
    fn bounds(&self) -> (f32, f32, f32, f32) {
        use crate::config::{MASK_H, MASK_W};
        let (mut x0, mut y0, mut x1, mut y1) = (1f32, 1f32, 0f32, 0f32);
        for (i, _) in self.cells.iter().enumerate().filter(|(_, v)| **v) {
            let (cx, cy) = ((i % MASK_W) as f32, (i / MASK_W) as f32);
            x0 = x0.min(cx / MASK_W as f32);
            y0 = y0.min(cy / MASK_H as f32);
            x1 = x1.max((cx + 1.0) / MASK_W as f32);
            y1 = y1.max((cy + 1.0) / MASK_H as f32);
        }
        (x0, y0, x1.max(x0), y1.max(y0))
    }
    /// Does an object's box (with a little margin) reach the area?
    fn reaches(&self, x: f32, y: f32, w: f32, h: f32) -> bool {
        let (mx, my) = (w * 0.1, h * 0.1);
        let (x0, y0, x1, y1) = (x - mx, y - my, x + w + mx, y + h + my);
        (0..=12).any(|i| (0..=12).any(|j| self.contains([x0 + (x1 - x0) * i as f32 / 12.0, y0 + (y1 - y0) * j as f32 / 12.0])))
    }
    /// The spot with some of its surroundings, as it looks (not blacked out):
    /// what the picture model judges, and the alert's before / after.
    fn context(&self, f: &Frame) -> Frame {
        let (x0, y0, x1, y1) = self.bounds();
        let (mx, my) = ((x1 - x0) * 0.2, (y1 - y0) * 0.2);
        let (x0, y0, x1, y1) = ((x0 - mx).max(0.0), (y0 - my).max(0.0), (x1 + mx).min(1.0), (y1 + my).min(1.0));
        let (fw, fh) = (f.width as f32, f.height as f32);
        let (px, py) = ((x0 * fw).floor(), (y0 * fh).floor());
        crate::recog::crop(f, px, py, ((x1 * fw).ceil() - px).max(2.0), ((y1 * fh).ceil() - py).max(2.0)).fit(640)
    }
    /// What the area looks like, for comparing before and after.
    fn signature(&self, f: &Frame) -> Vec<f32> {
        crate::zones::area_signature_by(f, self.bounds(), |p| self.contains(p))
    }
    /// The picture of the area for the alert: just the painted spot (the
    /// rest blacked out).
    fn picture(&self, f: &Frame) -> Frame {
        let (x0, y0, x1, y1) = self.bounds();
        let (fw, fh) = (f.width as f32, f.height as f32);
        let (px, py) = ((x0 * fw).floor(), (y0 * fh).floor());
        let crop = crate::recog::crop(f, px, py, (x1.min(1.0) * fw).ceil() - px, (y1.min(1.0) * fh).ceil() - py);
        let mut rgb = (*crop.rgb).clone();
        for yy in 0..crop.height {
            for xx in 0..crop.width {
                let p = [(px + xx as f32 + 0.5) / fw, (py + yy as f32 + 0.5) / fh];
                if !self.contains(p) {
                    let i = ((yy * crop.width + xx) * 3) as usize;
                    rgb[i..i + 3].copy_from_slice(&[0, 0, 0]);
                }
            }
        }
        let crop = Frame { width: crop.width, height: crop.height, rgb: Arc::new(rgb) };
        crop.fit(640)
    }
}

impl Detector {
    /// The package spot (camera → AI), if painted.
    fn watched_areas(&self) -> Vec<Watched> {
        let d = &self.cam.detect;
        let mut v: Vec<Watched> = Vec::new();
        if d.packages
            && let Some(cells) = crate::config::decode_mask(&d.package_mask).filter(|m| m.iter().any(|x| *x))
        {
            v.push(Watched { cells });
        }
        v
    }
}

/// The areas drawn to ignore, if any.
pub fn ignore_mask(d: &crate::config::DetectConfig) -> Option<Vec<bool>> {
    if !d.ai_ignores_mask {
        return None;
    }
    crate::config::decode_mask(&d.mask).filter(|m| m.iter().any(|x| *x))
}

/// How much of a detection's box lies in the areas drawn to ignore (0..1).
pub fn masked_share(mask: &[bool], x: &Detection) -> f32 {
    use crate::config::{MASK_H, MASK_W};
    let cells = |a: f32, b: f32, n: usize| {
        let a = ((a.clamp(0.0, 1.0) * n as f32).floor() as usize).min(n - 1);
        let b = ((b.clamp(0.0, 1.0) * n as f32).ceil() as usize).clamp(a + 1, n);
        a..b
    };
    let (cx, cy) = (cells(x.x, x.x + x.w, MASK_W), cells(x.y, x.y + x.h, MASK_H));
    let (mut all, mut ignored) = (0u32, 0u32);
    for gy in cy {
        for gx in cx.clone() {
            all += 1;
            ignored += mask[gy * MASK_W + gx] as u32;
        }
    }
    if all == 0 { 0.0 } else { ignored as f32 / all as f32 }
}

/// A closer view around a small moving area (normalized box), as a
/// square about three times its size, and where that view sits in the
/// picture (normalized x, y, width, height). None when the moving area is
/// already big enough for the AI to see well.
fn zoom_on(f: &Frame, (x, y, w, h): (f32, f32, f32, f32)) -> Option<(Frame, [f32; 4])> {
    let (fw, fh) = (f.width as f32, f.height as f32);
    let (bw, bh) = (w * fw, h * fh);
    let short = fw.min(fh);
    if bw.max(bh) > short * 0.45 {
        return None;
    }
    let side = (bw.max(bh) * 3.0).clamp(short * 0.35, short);
    let cx = (x + w / 2.0) * fw;
    let cy = (y + h / 2.0) * fh;
    let x0 = (cx - side / 2.0).clamp(0.0, fw - side);
    let y0 = (cy - side / 2.0).clamp(0.0, fh - side);
    let crop = crate::recog::crop(f, x0, y0, side, side);
    Some((crop.clone(), [x0 / fw, y0 / fh, crop.width as f32 / fw, crop.height as f32 / fh]))
}

/// A moving object found in a frame.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct MotionObject {
    /// Box, normalized 0..1.
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// Size in pixels of a 640×360 picture.
    pub size: u32,
}

pub struct MotionResult {
    /// Motion that passes size, make time and travel: triggers alerts.
    pub moving: bool,
    /// Objects at least the minimum size, biggest first.
    pub objects: Vec<MotionObject>,
    /// Size of the biggest changed area (even below the minimum).
    pub biggest: u32,
    /// Share of the picture that changed, 0..1.
    pub fraction: f32,
    /// The moving areas as they are before the ignore areas apply (for the
    /// heat map: where motion is, including where it is ignored).
    pub raw: Vec<MotionObject>,
}

#[derive(Clone)]
pub struct MotionSettings {
    pub min_contrast: f32,
    pub min_object_px: u32,
    pub make_time: Duration,
    pub min_travel_px: f32,
    /// MASK_W × MASK_H, true = ignore.
    pub mask: Option<Vec<bool>>,
}

impl MotionSettings {
    pub fn from(d: &crate::config::DetectConfig) -> Self {
        let mask = crate::config::decode_mask(&d.mask).filter(|m| m.iter().any(|x| *x));
        Self {
            min_contrast: d.min_contrast as f32,
            min_object_px: d.min_object_px,
            make_time: Duration::from_millis(d.make_time_ms as u64),
            min_travel_px: d.min_travel_px as f32,
            mask,
        }
    }
}

/// Motion detection on a 4× downscaled grey image:
/// pixels that differ from a slowly updated background by more than the
/// minimum contrast are grouped into connected objects; objects smaller than
/// the minimum size are ignored; motion must last the make time (and,
/// optionally, the object must travel) before it triggers.
pub struct MotionDetector {
    w: usize,
    h: usize,
    src_w: usize,
    bg: Vec<f32>,
    frames: u32,
    s: MotionSettings,
    /// Pixels of a 640-wide picture per grid cell.
    cell_px: f32,
    ignore: Vec<bool>,
    /// Some of the picture is an ignore area.
    masked: bool,
    since: Option<Instant>,
    start: (f32, f32),
    gap: u32,
    triggered: bool,
}

impl MotionDetector {
    pub fn new(src_w: u32, src_h: u32, s: MotionSettings) -> Self {
        let (w, h) = ((src_w / 4).max(1) as usize, (src_h / 4).max(1) as usize);
        let ignore = match &s.mask {
            Some(m) => (0..w * h)
                .map(|i| {
                    let (x, y) = (i % w, i / w);
                    let mx = x * crate::config::MASK_W / w;
                    let my = y * crate::config::MASK_H / h;
                    m[my * crate::config::MASK_W + mx]
                })
                .collect(),
            None => vec![false; w * h],
        };
        let scale = 640.0 / w as f32;
        let masked = ignore.iter().any(|x| *x);
        Self { masked, w, h, src_w: src_w as usize, bg: vec![0.0; w * h], frames: 0, s, cell_px: scale * scale, ignore, since: None, start: (0.0, 0.0), gap: 0, triggered: false }
    }

    fn grey(&self, rgb: &[u8]) -> Vec<f32> {
        let mut g = vec![0.0f32; self.w * self.h];
        for y in 0..self.h {
            for x in 0..self.w {
                let mut sum = 0.0;
                for dy in 0..4 {
                    for dx in 0..4 {
                        let i = ((y * 4 + dy) * self.src_w + x * 4 + dx) * 3;
                        sum += 0.299 * rgb[i] as f32 + 0.587 * rgb[i + 1] as f32 + 0.114 * rgb[i + 2] as f32;
                    }
                }
                g[y * self.w + x] = sum / 16.0;
            }
        }
        g
    }

    /// Forget the background (after broken frames).
    pub fn restart(&mut self) {
        self.frames = 0;
        self.reset();
    }

    pub fn feed(&mut self, rgb: &[u8]) -> Option<MotionResult> {
        self.feed_at(rgb, Instant::now())
    }

    pub fn feed_at(&mut self, rgb: &[u8], now: Instant) -> Option<MotionResult> {
        let g = self.grey(rgb);
        self.frames += 1;
        if self.frames == 1 {
            self.bg = g;
            return None;
        }
        let (w, h) = (self.w, self.h);
        let mut changed = vec![false; w * h];
        // (With ignore areas, also what changed there: for the heat map.)
        let mut changed_all = if self.masked { vec![false; w * h] } else { Vec::new() };
        let mut n = 0usize;
        for i in 0..w * h {
            let diff = (g[i] - self.bg[i]).abs() > self.s.min_contrast;
            if self.masked {
                changed_all[i] = diff;
            }
            if !self.ignore[i] && diff {
                changed[i] = true;
                n += 1;
            }
        }
        let fraction = n as f32 / (w * h) as f32;
        // Whole-picture changes (lights, IR switching, camera moved): relearn.
        if fraction > 0.65 {
            self.bg = g;
            self.reset();
            return Some(MotionResult { moving: false, objects: vec![], biggest: 0, fraction, raw: vec![] });
        }
        let alpha = if self.frames < 10 { 0.5 } else { 0.1 };
        for (b, v) in self.bg.iter_mut().zip(g.iter()) {
            *b += (v - *b) * alpha;
        }
        if self.frames < 10 {
            return None;
        }

        let mut objects = self.objects(&changed);
        objects.sort_by_key(|x| std::cmp::Reverse(x.size));
        let biggest = objects.first().map_or(0, |o| o.size);
        objects.retain(|o| o.size >= self.s.min_object_px.max(1));
        let raw = if self.masked {
            let mut r = self.objects(&changed_all);
            r.retain(|o| o.size >= self.s.min_object_px.max(1));
            r
        } else {
            objects.clone()
        };

        // Make time and travel.
        if let Some(o) = objects.first() {
            let c = (o.x + o.w / 2.0, o.y + o.h / 2.0);
            self.gap = 0;
            let since = *self.since.get_or_insert_with(|| {
                self.start = c;
                now
            });
            let lasted = now.duration_since(since) >= self.s.make_time;
            let (dx, dy) = ((c.0 - self.start.0) * 640.0, (c.1 - self.start.1) * 640.0 * h as f32 / w as f32);
            let travelled = self.s.min_travel_px <= 0.0 || (dx * dx + dy * dy).sqrt() >= self.s.min_travel_px;
            if lasted && travelled {
                self.triggered = true;
            }
        } else {
            // Allow a couple of frames without objects (e.g. passing behind a post).
            self.gap += 1;
            if self.gap > 2 {
                self.reset();
            }
        }
        Some(MotionResult { moving: self.triggered && !objects.is_empty(), objects, biggest, fraction, raw })
    }

    fn reset(&mut self) {
        self.since = None;
        self.triggered = false;
        self.gap = 0;
    }

    /// Connected groups of changed cells. Cells are joined across one-cell
    /// gaps so a person split by a fence still counts as one object.
    fn objects(&self, changed: &[bool]) -> Vec<MotionObject> {
        let (w, h) = (self.w, self.h);
        let mut grown = vec![false; w * h];
        for y in 0..h {
            for x in 0..w {
                if changed[y * w + x] {
                    for yy in y.saturating_sub(1)..(y + 2).min(h) {
                        for xx in x.saturating_sub(1)..(x + 2).min(w) {
                            grown[yy * w + xx] = true;
                        }
                    }
                }
            }
        }
        let mut seen = vec![false; w * h];
        let mut out = Vec::new();
        let mut stack = Vec::new();
        for start in 0..w * h {
            if !grown[start] || seen[start] {
                continue;
            }
            let (mut x0, mut y0, mut x1, mut y1, mut count) = (w, h, 0, 0, 0u32);
            seen[start] = true;
            stack.push(start);
            while let Some(i) = stack.pop() {
                let (x, y) = (i % w, i / w);
                if changed[i] {
                    count += 1;
                    x0 = x0.min(x);
                    y0 = y0.min(y);
                    x1 = x1.max(x);
                    y1 = y1.max(y);
                }
                let mut push = |j: usize| {
                    if grown[j] && !seen[j] {
                        seen[j] = true;
                        stack.push(j);
                    }
                };
                if x > 0 {
                    push(i - 1);
                }
                if x + 1 < w {
                    push(i + 1);
                }
                if y > 0 {
                    push(i - w);
                }
                if y + 1 < h {
                    push(i + w);
                }
            }
            if count > 0 {
                out.push(MotionObject {
                    x: x0 as f32 / w as f32,
                    y: y0 as f32 / h as f32,
                    w: (x1 - x0 + 1) as f32 / w as f32,
                    h: (y1 - y0 + 1) as f32 / h as f32,
                    size: (count as f32 * self.cell_px) as u32,
                });
            }
        }
        out
    }
}

/// Reads fixed-size raw pictures from ffmpeg. Safe to interrupt (a branch
/// of `tokio::select!`): what was read of a picture is kept for the next
/// call. An interrupted `read_exact` loses it, and every later picture then
/// starts at the wrong byte: shifted, wrapped round, its colours swapped,
/// until the stream restarts.
struct FrameReader {
    buf: Vec<u8>,
    filled: usize,
}

impl FrameReader {
    fn new(len: usize) -> Self {
        Self { buf: vec![0u8; len], filled: 0 }
    }

    /// Read what has arrived: the picture once it's complete, else `None`.
    async fn read_from<R: tokio::io::AsyncRead + Unpin>(&mut self, r: &mut R) -> std::io::Result<Option<Vec<u8>>> {
        let n = r.read(&mut self.buf[self.filled..]).await?;
        if n == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        self.filled += n;
        if self.filled < self.buf.len() {
            return Ok(None);
        }
        self.filled = 0;
        let len = self.buf.len();
        Ok(Some(std::mem::replace(&mut self.buf, vec![0u8; len])))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_parcel_log_follows_its_alerts() {
        let d = std::env::temp_dir().join(format!("gaze-parcellog-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let now = Local::now();
        let entry = |days: i64, event: &str| ParcelEntry {
            at: now - CDuration::days(days),
            text: "Parcel left".into(),
            parcel: Some(true),
            event: event.into(),
            pic: String::new(),
            why: None,
        };
        for (days, ev) in [(20, "old"), (12, "held"), (3, "new")] {
            record_parcel(&d, entry(days, ev)).unwrap();
        }
        let events = || parcel_history(&d).into_iter().map(|e| e.event).collect::<Vec<_>>();
        // Alerts kept 7 days: the older entries go, except one whose alert a case holds.
        assert_eq!(tidy_parcel_history(&d, Some(now - CDuration::days(7)), |e| e.event == "held"), 1);
        assert_eq!(events(), ["held", "new"]);
        // No limit: only past `PARCEL_HISTORY_DAYS`.
        assert_eq!(tidy_parcel_history(&d, None, |_| false), 0);
        // Delete all footage: everything but what a case holds, then the file itself.
        assert_eq!(tidy_parcel_history(&d, Some(now + CDuration::days(1)), |e| e.event == "held"), 1);
        assert_eq!(events(), ["held"]);
        assert_eq!(tidy_parcel_history(&d, Some(now + CDuration::days(1)), |_| false), 1);
        assert!(!d.join(PARCEL_LOG).exists());
        // A decision with no alert: its spot pictures go with its line; an alert's own pictures stay (they go with it).
        let ev = d.join("events");
        std::fs::create_dir_all(&ev).unwrap();
        for f in ["parcel-20261101-101010-before.jpg", "parcel-20261101-101010-after.jpg", "ev-1-parcel-101010-after.jpg", "keep.jpg"] {
            std::fs::write(ev.join(f), b"x").unwrap();
        }
        let pic = |days: i64, event: &str, pic: &str| ParcelEntry { pic: pic.into(), ..entry(days, event) };
        record_parcel(&d, pic(20, "", "parcel-20261101-101010-after.jpg")).unwrap();
        record_parcel(&d, pic(20, "ev-1", "ev-1-parcel-101010-after.jpg")).unwrap();
        // (A line naming a file elsewhere, from a damaged or altered log, is not followed.)
        std::fs::create_dir_all(ev.join("parcel-1")).unwrap();
        std::fs::write(d.join("outside-after.jpg"), b"x").unwrap();
        record_parcel(&d, pic(20, "", "parcel-1/../../outside-after.jpg")).unwrap();
        assert_eq!(tidy_parcel_history(&d, Some(now - CDuration::days(7)), |_| false), 3);
        let mut left: Vec<String> = std::fs::read_dir(&ev).unwrap().map(|f| f.unwrap().file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        assert_eq!(left, ["ev-1-parcel-101010-after.jpg", "keep.jpg", "parcel-1"]);
        assert!(d.join("outside-after.jpg").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Pictures arrive in pieces while other work interrupts the read (as the
    /// AI results and the timer do): every picture must still start at its
    /// first byte.
    #[tokio::test]
    async fn pictures_stay_aligned_when_reading_is_interrupted() {
        const LEN: usize = 3000;
        let (mut tx, mut rx) = tokio::io::duplex(64 * 1024);
        tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            for n in 0..20u8 {
                let pic = vec![n; LEN];
                for piece in pic.chunks(700) {
                    tx.write_all(piece).await.unwrap();
                    tokio::time::sleep(Duration::from_millis(3)).await;
                }
            }
        });
        let mut reader = FrameReader::new(LEN);
        let mut tick = tokio::time::interval(Duration::from_millis(1));
        let (mut got, mut interrupted) = (0u8, 0);
        while got < 20 {
            tokio::select! {
                r = reader.read_from(&mut rx) => {
                    if let Some(pic) = r.unwrap() {
                        assert!(pic.iter().all(|&b| b == got), "picture {got} starts at the wrong byte");
                        got += 1;
                    }
                }
                _ = tick.tick() => interrupted += 1,
            }
        }
        assert!(interrupted > 20, "the test must interrupt reads ({interrupted})");
    }

    #[test]
    fn shadows_are_no_parcel() {
        // Measured on a real false alert (sun and shadows on a deck), and a
        // plain box drawn on the same spot.
        use crate::parcel::{ai_no, ai_yes};
        assert!(!ai_yes(0.06, 0.06) && ai_no(0.06, 0.06));
        assert!(ai_yes(0.06, 0.18) && !ai_no(0.06, 0.18));
        assert!(!ai_yes(0.30, 0.36));
        assert!(ai_yes(0.7, 0.8));
    }

    fn frame(w: u32, h: u32, square: Option<(u32, u32, u32)>) -> Vec<u8> {
        let mut v = vec![60u8; (w * h * 3) as usize];
        if let Some((sx, sy, size)) = square {
            for y in sy..sy + size {
                for x in sx..sx + size {
                    let i = ((y * w + x) * 3) as usize;
                    v[i..i + 3].copy_from_slice(&[250, 250, 250]);
                }
            }
        }
        v
    }

    fn settings(min_object_px: u32, make_ms: u64, travel: f32) -> MotionSettings {
        MotionSettings { min_contrast: 24.0, min_object_px, make_time: Duration::from_millis(make_ms), min_travel_px: travel, mask: None }
    }

    #[test]
    fn measures_object_size_and_ignores_small_ones() {
        // 640×360 picture: a 40×40 square is 1600 px.
        let mut m = MotionDetector::new(640, 360, settings(1000, 0, 0.0));
        let t = Instant::now();
        for i in 0..12 {
            m.feed_at(&frame(640, 360, None), t + Duration::from_millis(i * 200));
        }
        let r = m.feed_at(&frame(640, 360, Some((100, 100, 40))), t + Duration::from_secs(3)).unwrap();
        assert!(r.moving);
        assert_eq!(r.objects.len(), 1);
        assert!((1400..=1800).contains(&r.objects[0].size), "size {}", r.objects[0].size);
        assert!((r.objects[0].x - 100.0 / 640.0).abs() < 0.02);
        // An 8×8 speck (64 px) is reported as the biggest change but is not an object.
        let mut m = MotionDetector::new(640, 360, settings(1000, 0, 0.0));
        for i in 0..12 {
            m.feed_at(&frame(640, 360, None), t + Duration::from_millis(i * 200));
        }
        let r = m.feed_at(&frame(640, 360, Some((300, 200, 8))), t + Duration::from_secs(3)).unwrap();
        assert!(!r.moving && r.objects.is_empty() && r.biggest > 0);
    }

    #[test]
    fn make_time_and_travel() {
        let mut m = MotionDetector::new(640, 360, settings(500, 1000, 100.0));
        let t = Instant::now();
        for i in 0..12 {
            m.feed_at(&frame(640, 360, None), t + Duration::from_millis(i * 200));
        }
        let t = t + Duration::from_secs(3);
        // Object appears and moves 30 px per 200 ms.
        let mut first_trigger = None;
        for i in 0..12u32 {
            let r = m.feed_at(&frame(640, 360, Some((50 + i * 30, 100, 40))), t + Duration::from_millis(i as u64 * 200)).unwrap();
            if r.moving && first_trigger.is_none() {
                first_trigger = Some(i);
            }
        }
        // Needs ≥1 s (frame 5) and ≥100 px travel (frame 4): first at frame 5.
        assert_eq!(first_trigger, Some(5));
    }

    #[test]
    fn only_activity_at_the_package_spot_counts() {
        // The doorstep: bottom-left corner of the picture.
        use crate::config::{MASK_H, MASK_W};
        let cells = (0..MASK_W * MASK_H)
            .map(|i| {
                let (x, y) = ((i % MASK_W) as f32 / MASK_W as f32, (i / MASK_W) as f32 / MASK_H as f32);
                (0.05..0.3).contains(&x) && (0.7..0.95).contains(&y)
            })
            .collect();
        let spot = Watched { cells };
        assert!(spot.reaches(0.1, 0.4, 0.15, 0.45)); // someone at the door
        assert!(spot.reaches(0.0, 0.0, 1.0, 1.0)); // covers it all
        assert!(!spot.reaches(0.6, 0.1, 0.2, 0.3)); // a tree, top right
        assert!(!spot.reaches(0.32, 0.2, 0.1, 0.3)); // close, but above and beside
    }

    #[test]
    fn zooms_on_small_motion_only() {
        let f = Frame { width: 640, height: 360, rgb: Arc::new(vec![0; 640 * 360 * 3]) };
        let (c, [x, y, w, h]) = zoom_on(&f, (0.9, 0.9, 0.05, 0.08)).unwrap();
        assert!(c.width >= 126 && c.width == c.height);
        assert!(x + w <= 1.0001 && y + h <= 1.0001 && x > 0.5 && y > 0.3);
        assert!(zoom_on(&f, (0.1, 0.1, 0.6, 0.6)).is_none());
    }

    #[test]
    fn painted_package_spot_compares_only_itself() {
        use crate::config::{MASK_H, MASK_W};
        // A spot painted at the bottom left (x 10–30 %, y 70–90 %).
        let mut cells = vec![false; MASK_W * MASK_H];
        for y in (MASK_H * 7 / 10)..(MASK_H * 9 / 10) {
            for x in (MASK_W / 10)..(MASK_W * 3 / 10) {
                cells[y * MASK_W + x] = true;
            }
        }
        let spot = Watched { cells };
        let frame = |parcel: bool, beside: bool| {
            let (w, h) = (320u32, 180u32);
            let mut rgb = vec![90u8; (w * h * 3) as usize];
            for y in 0..h {
                for x in 0..w {
                    let (fx, fy) = (x as f32 / w as f32, y as f32 / h as f32);
                    let on = (parcel && (0.15..0.25).contains(&fx) && (0.75..0.85).contains(&fy)) || (beside && (0.4..0.6).contains(&fx) && (0.75..0.85).contains(&fy));
                    if on {
                        let i = ((y * w + x) * 3) as usize;
                        rgb[i..i + 3].copy_from_slice(&[200, 150, 90]);
                    }
                }
            }
            Frame { width: w, height: h, rgb: Arc::new(rgb) }
        };
        let before = spot.signature(&frame(false, false));
        assert!(crate::zones::area_change(&before, &spot.signature(&frame(true, false))) > 0.15); // parcel left
        assert!(crate::zones::area_change(&before, &spot.signature(&frame(false, true))) < 0.01); // next to it: not compared
        assert!(spot.reaches(0.12, 0.5, 0.1, 0.3)); // someone at the spot
        assert!(!spot.reaches(0.6, 0.1, 0.2, 0.3)); // elsewhere
        // The alert's picture: exactly the spot, nothing around it.
        let pic = spot.picture(&frame(false, true));
        assert!((pic.width as f32 / pic.height as f32 - (0.2 * 320.0) / (0.2 * 180.0)).abs() < 0.2);
    }

    #[test]
    fn parcel_decisions_are_logged_and_old_ones_dropped() {
        let d = std::env::temp_dir().join(format!("gaze-parcels-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let e =
            |days: i64, parcel: Option<bool>| ParcelEntry { at: Local::now() - CDuration::days(days), text: "x".into(), parcel, event: "e".into(), pic: String::new(), why: None };
        record_parcel(&d, e(100, Some(true))).unwrap();
        record_parcel(&d, e(1, Some(true))).unwrap();
        record_parcel(&d, e(0, Some(false))).unwrap();
        let h = parcel_history(&d);
        assert_eq!(h.iter().map(|x| x.parcel).collect::<Vec<_>>(), [Some(true), Some(false)], "older than 90 days dropped");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_package_status_tells_an_empty_spot_from_a_parcel() {
        use crate::config::{MASK_H, MASK_W};
        // The spot (x 10–30 %, y 70–90 %) as the settings keep it: run lengths, off first.
        let mut cells = vec![false; MASK_W * MASK_H];
        for y in (MASK_H * 7 / 10)..(MASK_H * 9 / 10) {
            for x in (MASK_W / 10)..(MASK_W * 3 / 10) {
                cells[y * MASK_W + x] = true;
            }
        }
        let (mut runs, mut cur, mut n) = (Vec::new(), false, 0);
        for c in &cells {
            if *c != cur {
                runs.push(n.to_string());
                cur = *c;
                n = 0;
            }
            n += 1;
        }
        runs.push(n.to_string());
        let d = crate::config::DetectConfig { packages: true, package_mask: format!("{MASK_W}x{MASK_H}:{}", runs.join(",")), ..Default::default() };
        let frame = |parcel: bool| {
            let (w, h) = (320u32, 180u32);
            let mut rgb = vec![90u8; (w * h * 3) as usize];
            for y in 0..h {
                for x in 0..w {
                    let (fx, fy) = (x as f32 / w as f32, y as f32 / h as f32);
                    if parcel && (0.13..0.27).contains(&fx) && (0.73..0.87).contains(&fy) {
                        let i = ((y * w + x) * 3) as usize;
                        rgb[i..i + 3].copy_from_slice(&[200, 150, 90]);
                    }
                }
            }
            Frame { width: w, height: h, rgb: Arc::new(rgb) }
        };
        let dir = std::env::temp_dir().join(format!("gaze-pkgst-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // Nothing taught: it can't tell.
        let (v, dist, taught, pic) = package_spot_now(&d, &dir, &frame(true)).unwrap();
        assert_eq!((v, dist, taught), ("unknown", None, 0));
        assert!(pic.width > 0);
        // A picture of it empty taught.
        std::fs::create_dir_all(dir.join(EMPTY_SPOT_DIR)).unwrap();
        std::fs::write(dir.join(EMPTY_SPOT_DIR).join("empty-1.jpg"), frame(false).jpeg(90).unwrap()).unwrap();
        assert_eq!(package_spot_now(&d, &dir, &frame(false)).unwrap().0, "empty");
        let (v, dist, taught, _) = package_spot_now(&d, &dir, &frame(true)).unwrap();
        assert_eq!((v, taught), ("something", 1));
        assert!(dist.unwrap() >= EMPTY_SPOT_ALIKE);
        // No spot painted: no status.
        assert!(package_spot_now(&crate::config::DetectConfig::default(), &dir, &frame(true)).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ai_leaves_out_what_is_in_ignored_areas() {
        use crate::config::{MASK_H, MASK_W};
        let mut mask = vec![false; MASK_W * MASK_H];
        for y in 0..MASK_H / 2 {
            for x in 0..MASK_W {
                mask[y * MASK_W + x] = true; // ignore the top half
            }
        }
        let det = |y: f32| Detection { label: "car".into(), score: 0.9, x: 0.4, y, w: 0.2, h: 0.2 };
        assert!(masked_share(&mask, &det(0.1)) > 0.99); // in the trees
        assert!(masked_share(&mask, &det(0.7)) < 0.01); // on the drive
        assert!(masked_share(&mask, &det(0.4)) <= 0.5); // half in: kept
    }

    #[test]
    fn the_heat_map_sees_motion_in_ignored_areas_but_alerts_do_not() {
        let mut mask = vec![false; crate::config::MASK_W * crate::config::MASK_H];
        for y in 0..crate::config::MASK_H {
            for x in 0..crate::config::MASK_W / 2 {
                mask[y * crate::config::MASK_W + x] = true; // ignore the left half
            }
        }
        let mut s = settings(500, 0, 0.0);
        s.mask = Some(mask);
        let mut m = MotionDetector::new(640, 360, s);
        let t = Instant::now();
        for i in 0..12 {
            m.feed_at(&frame(640, 360, None), t + Duration::from_millis(i * 200));
        }
        // Something moves in the ignored left half: no alert and no object, but the heat map has it.
        let r = m.feed_at(&frame(640, 360, Some((100, 100, 60))), t + Duration::from_secs(3)).unwrap();
        assert!(!r.moving && r.objects.is_empty());
        assert_eq!(r.raw.len(), 1, "the heat map should still see it");
        assert!(r.raw[0].x < 0.25);
        // Outside the ignored area both agree.
        let r = m.feed_at(&frame(640, 360, Some((450, 100, 60))), t + Duration::from_secs(4)).unwrap();
        assert_eq!(r.objects.len(), 1);
        assert!(r.raw.iter().any(|o| o.x > 0.6));
    }

    #[test]
    fn mask_and_light_changes() {
        let mut mask = vec![false; crate::config::MASK_W * crate::config::MASK_H];
        for y in 0..crate::config::MASK_H {
            for x in 0..crate::config::MASK_W / 2 {
                mask[y * crate::config::MASK_W + x] = true; // ignore the left half
            }
        }
        let mut s = settings(500, 0, 0.0);
        s.mask = Some(mask);
        let mut m = MotionDetector::new(640, 360, s);
        let t = Instant::now();
        for i in 0..12 {
            m.feed_at(&frame(640, 360, None), t + Duration::from_millis(i * 200));
        }
        assert!(!m.feed_at(&frame(640, 360, Some((100, 100, 60))), t + Duration::from_secs(3)).unwrap().moving);
        assert!(m.feed_at(&frame(640, 360, Some((450, 100, 60))), t + Duration::from_secs(4)).unwrap().moving);
        // Whole picture brightens (lights on): no motion.
        let mut m = MotionDetector::new(640, 360, settings(500, 0, 0.0));
        for i in 0..12 {
            m.feed_at(&frame(640, 360, None), t + Duration::from_millis(i * 200));
        }
        let bright = vec![200u8; 640 * 360 * 3];
        assert!(!m.feed_at(&bright, t + Duration::from_secs(3)).unwrap().moving);
    }
}
