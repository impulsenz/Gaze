//! The number plates in a camera's picture now: read while the vehicle is
//! there, for the AI boxes on Live and for Home Assistant (`home.rs`).
//! (`identify.rs` reads an alert's plates once the alert is over.)
//!
//! The picture detection works on is too small to read a plate in, so while a
//! vehicle is in it (and someone looks at the boxes, or Home Assistant is told) pictures
//! of the full-quality stream are read: `A_SECOND` while the vehicles change
//! or move, one now and then (`due`) while they stand still. The AI finds the
//! vehicles in each, and `recog.rs` the plate on each vehicle. A plate stays
//! with its vehicle: it is kept as a place on the vehicle's box, so on Live it
//! follows the box, and is gone when the vehicle is, or once it can't be read
//! for `UNREAD` pictures. Of several readings the most frequent is shown.
//!
//! The same pictures are looked at for the faces of the people there (inface.rs).
//!
//! Nothing here is saved, and recording and alerts don't use it.

use crate::ai::Detection;
use crate::boxes::Aged;
use crate::detect::Detector;
use crate::imgutil::Frame;
use crate::manager::{CameraRuntime, Manager};
use crate::recog::plate_matches;
use crate::sync::MutexExt;
use std::sync::Arc;
use std::time::{Duration, Instant};

const A_SECOND: u32 = 2;
/// Vehicles count as moving this long after they were last seen to change.
const SETTLED: Duration = Duration::from_secs(8);
/// Pictures in a row without the vehicle, or with its plate not readable, that end a plate.
const MISSED: u32 = 2;
const UNREAD: u32 = 6;
/// The most vehicles read in one picture (the largest).
const VEHICLES: usize = 6;
/// The widest picture asked for.
const WIDEST: u32 = 2560;
/// Cameras read at the same time.
const CAMERAS: usize = 4;
/// Boxes of plates are numbered from here, after their vehicle's.
const BOX_IDS: u32 = 1 << 30;

struct Plate {
    /// Its vehicle: the number of its box on Live, and where it was last (x, y, w, h of the picture).
    id: Option<u32>,
    at: [f32; 4],
    /// Where on the vehicle's box the plate is.
    on: [f32; 4],
    reads: Vec<(String, u32)>,
    /// The last reading, when it was another plate altogether.
    other: Option<String>,
    missed: u32,
    unread: u32,
}

impl Plate {
    fn text(&self) -> &str {
        self.reads.iter().max_by_key(|r| r.1).map(|r| r.0.as_str()).unwrap_or_default()
    }

    fn is(&self, text: &str) -> bool {
        self.reads.iter().any(|r| plate_matches(&r.0, text))
    }

    fn read(&mut self, text: &str) {
        self.unread = 0;
        if !self.is(text) {
            // Once is a misreading, twice another vehicle in the same place.
            if self.other.as_deref().is_some_and(|o| plate_matches(o, text)) {
                (self.reads, self.other) = (vec![(text.into(), 2)], None);
            } else {
                self.other = Some(text.into());
            }
            return;
        }
        self.other = None;
        match self.reads.iter_mut().find(|r| r.0 == text) {
            Some(r) => r.1 += 1,
            None => self.reads.push((text.into(), 1)),
        }
        if self.reads.iter().any(|r| r.1 > 20) {
            self.reads.iter_mut().for_each(|r| r.1 /= 2);
        }
    }
}

/// A vehicle found in a picture, and its plate if it could be read: the text and its place on the vehicle.
type Found = (Detection, Option<(String, [f32; 4])>);

/// One camera's plates.
#[derive(Default)]
pub struct Plates {
    plates: Vec<Plate>,
    /// The vehicles of the last picture, and when they last changed.
    vehicles: Vec<Detection>,
    changed: Option<Instant>,
    looked: Option<Instant>,
    /// How many vehicles detection saw at the last picture.
    count: usize,
    reading: bool,
}

fn det(at: [f32; 4]) -> Detection {
    Detection { label: String::new(), score: 0.0, x: at[0], y: at[1], w: at[2], h: at[3] }
}

/// The one overlapping most, by at least `least`.
fn nearest<'a>(at: &Detection, all: impl Iterator<Item = (usize, &'a Detection)>, least: f32) -> Option<usize> {
    all.map(|(i, d)| (i, crate::ai::iou(&at.rect(), &d.rect()))).filter(|x| x.1 >= least).max_by(|a, b| a.1.total_cmp(&b.1)).map(|x| x.0)
}

impl Plates {
    /// Is another picture due? `count`: vehicles detection sees now.
    fn due(&self, now: Instant, count: usize, motion: bool) -> bool {
        let every = match () {
            _ if count != self.count || self.moving(now) => 0,
            _ if motion => 5,
            _ => 60,
        };
        self.looked.is_none_or(|t| now.duration_since(t) >= Duration::from_secs(every))
    }

    fn moving(&self, now: Instant) -> bool {
        self.changed.is_some_and(|t| now.duration_since(t) < SETTLED)
    }

    /// What one picture shows.
    fn saw(&mut self, now: Instant, count: usize, found: Vec<Found>) {
        (self.looked, self.count) = (Some(now), count);
        let same = found.len() == self.vehicles.len() && found.iter().all(|(v, _)| nearest(v, self.vehicles.iter().enumerate(), 0.9).is_some());
        if !same {
            self.changed = Some(now);
        }
        self.vehicles = found.iter().map(|(v, _)| v.clone()).collect();
        // The same plate first, wherever it is now; then what is in the same place.
        let mut of: Vec<Option<usize>> = found.iter().map(|_| None).collect();
        let mut taken = vec![false; self.plates.len()];
        for by_text in [true, false] {
            for (i, (v, read)) in found.iter().enumerate() {
                if of[i].is_some() {
                    continue;
                }
                let free = self.plates.iter().enumerate().filter(|(k, _)| !taken[*k]);
                let k = if by_text {
                    read.as_ref().and_then(|(t, _)| free.filter(|(_, p)| p.is(t)).map(|(k, _)| k).next())
                } else {
                    let places: Vec<(usize, Detection)> = free.map(|(k, p)| (k, det(p.at))).collect();
                    nearest(v, places.iter().map(|(k, d)| (*k, d)), 0.3)
                };
                if let Some(k) = k {
                    (of[i], taken[k]) = (Some(k), true);
                }
            }
        }
        for (k, p) in self.plates.iter_mut().enumerate() {
            p.missed = if taken[k] { 0 } else { p.missed + 1 };
        }
        for ((v, read), k) in found.into_iter().zip(of) {
            let at = v.rect();
            match (k, read) {
                (Some(k), Some((text, on))) => {
                    let p = &mut self.plates[k];
                    (p.at, p.on) = (at, on);
                    p.read(&text);
                }
                (Some(k), None) => {
                    let p = &mut self.plates[k];
                    (p.at, p.unread) = (at, p.unread + 1);
                }
                (None, Some((text, on))) => self.plates.push(Plate { id: None, at, on, reads: vec![(text, 1)], other: None, missed: 0, unread: 0 }),
                (None, None) => {}
            }
        }
        self.plates.retain(|p| p.missed < MISSED && p.unread < UNREAD);
    }

    /// The plates there are now.
    pub fn now(&self) -> Vec<String> {
        self.plates.iter().map(|p| p.text().to_string()).collect()
    }

    /// The boxes of the plates, on the vehicles among Live's `boxes`: (box, plate).
    pub fn on_boxes(&mut self, boxes: &[Aged]) -> Vec<(Aged, String)> {
        let vehicles: Vec<&Aged> = boxes.iter().filter(|b| crate::ai::canon(&b.b.label) == "vehicle").collect();
        let places: Vec<Detection> = vehicles.iter().map(|b| b.b.at(b.b.t + b.age)).collect();
        let mut taken = vec![false; vehicles.len()];
        let mut out = Vec::new();
        for p in &mut self.plates {
            let known = vehicles.iter().position(|b| Some(b.b.id) == p.id);
            let free = places.iter().enumerate().filter(|(i, _)| !taken[*i]);
            let Some(i) = known.or_else(|| nearest(&det(p.at), free, 0.3)).filter(|i| !taken[*i]) else { continue };
            taken[i] = true;
            let v = vehicles[i];
            (p.id, p.at) = (Some(v.b.id), [places[i].x, places[i].y, places[i].w, places[i].h]);
            let mut b = v.clone();
            b.b.id = BOX_IDS + v.b.id % BOX_IDS;
            b.b.label = "plate".into();
            (b.b.x, b.b.y, b.b.w, b.b.h) = (v.b.x + p.on[0] * v.b.w, v.b.y + p.on[1] * v.b.h, p.on[2] * v.b.w, p.on[3] * v.b.h);
            out.push((b, p.text().to_string()));
        }
        out
    }
}

/// Are plates read on this camera at all (Settings → People & vehicles, and the AI looks for vehicles)?
pub fn reads(cfg: &crate::config::Config, cam: &crate::config::CameraConfig) -> bool {
    cfg.ai.plates && cam.detect.ai && cam.detect.objects.iter().any(|o| o == "vehicle")
}

/// Runs for as long as GAZE does.
pub async fn run(mgr: Arc<Manager>) {
    let turns = Arc::new(tokio::sync::Semaphore::new(CAMERAS));
    loop {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let cfg = mgr.config();
        for rt in mgr.cameras() {
            let Some(d) = rt.detector() else { continue };
            let want = Want::now(&cfg, &rt.cfg, &d);
            if !d.plates.locked().reading {
                if want.vehicles == 0 && d.plates.locked().looked.is_some() {
                    *d.plates.locked() = Plates::default();
                }
                if want.people == 0 {
                    d.faces.locked().gone();
                }
            }
            let (now, motion) = (Instant::now(), d.status().motion);
            let due = (want.vehicles > 0 && d.plates.locked().due(now, want.vehicles, motion)) || (want.people > 0 && d.faces.locked().due(now, want.people, motion));
            if !due || d.plates.locked().reading {
                continue;
            }
            let Ok(turn) = turns.clone().try_acquire_owned() else { break };
            d.plates.locked().reading = true;
            let mgr = mgr.clone();
            tokio::spawn(async move {
                if let Err(e) = read(&mgr, &rt, &d).await {
                    tracing::debug!("[{}] number plates now: {e:#}", rt.cfg.name);
                    // (Not again at once.)
                    let mut p = d.plates.locked();
                    (p.looked, p.changed, p.count) = (Some(Instant::now()), None, there(&d, "vehicle"));
                    d.faces.locked().failed(Instant::now(), there(&d, "person"));
                }
                d.plates.locked().reading = false;
                drop(turn);
            });
        }
    }
}

fn there(d: &Detector, what: &str) -> usize {
    d.status().in_view.get(what).copied().unwrap_or(0)
}

/// How many vehicles and people there are to look at (0 when nobody wants to know).
struct Want {
    vehicles: usize,
    people: usize,
}

impl Want {
    fn now(cfg: &crate::config::Config, cam: &crate::config::CameraConfig, d: &Detector) -> Self {
        let vehicles = if (crate::home::plates(cfg) || d.watched()) && reads(cfg, cam) { there(d, "vehicle") } else { 0 };
        let people = if crate::home::faces(cfg) && crate::inface::reads(cfg, cam) { there(d, "person") } else { 0 };
        Self { vehicles, people }
    }
}

/// Reads pictures until the vehicles stand still, or are gone, and the people were looked at long enough.
async fn read(mgr: &Manager, rt: &CameraRuntime, d: &Detector) -> anyhow::Result<()> {
    let mut video = crate::relay::Pictures::start(&rt.relay_main, &mgr.config().server.ffmpeg_path, A_SECOND, WIDEST).await?;
    loop {
        let mut f = video.next().await?;
        rt.cfg.paint_privacy(&mut Arc::make_mut(&mut f.rgb)[..], f.width, f.height);
        let mask = crate::detect::ignore_mask(&rt.cfg.detect);
        let mut all = crate::ai::best_per_object(mgr.ai.get().detect(&f).await.map_err(|e| anyhow::anyhow!("{e}"))?);
        all.retain(|v| crate::zones::counts(&rt.cfg.zones, v) && mask.as_ref().is_none_or(|m| crate::detect::masked_share(m, v) <= 0.5));
        let want = Want::now(&mgr.config(), &rt.cfg, d);
        let mut more = false;
        if want.people > 0 {
            let seen = crate::inface::look(mgr, &all, &f).await?;
            let mut faces = d.faces.locked();
            faces.saw(Instant::now(), want.people, seen);
            more |= faces.looking(Instant::now());
        }
        if want.vehicles > 0 || d.plates.locked().looked.is_some() {
            let found = look(mgr, all, &f).await?;
            let mut p = d.plates.locked();
            p.saw(Instant::now(), want.vehicles, found);
            more |= want.vehicles > 0 && p.moving(Instant::now());
        }
        if !more {
            return Ok(());
        }
    }
}

/// The vehicles among what a picture shows, and their plates.
async fn look(mgr: &Manager, mut all: Vec<Detection>, f: &Frame) -> anyhow::Result<Vec<Found>> {
    all.retain(|v| crate::ai::canon(&v.label) == "vehicle");
    all.sort_by(|a, b| (b.w * b.h).total_cmp(&(a.w * a.h)));
    all.truncate(VEHICLES);
    let (fw, fh) = (f.width as f32, f.height as f32);
    let mut out = Vec::new();
    for v in all {
        let car = crate::recog::crop(f, v.x * fw, v.y * fh, v.w * fw, v.h * fh);
        let plate = mgr.recog.plates(&car).await?.into_iter().max_by(|a, b| a.at[2].total_cmp(&b.at[2]));
        out.push((v, plate.map(|p| (p.text, p.at))));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn car(x: f32, plate: Option<&str>) -> Found {
        (Detection { label: "vehicle".into(), score: 0.9, x, y: 0.5, w: 0.2, h: 0.2 }, plate.map(|t| (t.to_string(), [0.4, 0.7, 0.2, 0.1])))
    }

    #[test]
    fn a_plate_stays_with_its_vehicle_until_it_is_gone() {
        let (mut p, t) = (Plates::default(), Instant::now());
        p.saw(t, 2, vec![car(0.1, Some("ABC123")), car(0.6, None)]);
        assert_eq!(p.now(), ["ABC123"]);
        // One character misread, one picture not readable, moved on a long way: still that one.
        p.saw(t, 2, vec![car(0.1, Some("ABC123")), car(0.6, None)]);
        p.saw(t, 2, vec![car(0.35, Some("A8C123")), car(0.6, None)]);
        p.saw(t, 2, vec![car(0.35, None), car(0.6, Some("XYZ789"))]);
        assert_eq!(p.now(), ["ABC123", "XYZ789"]);
        p.saw(t, 1, vec![car(0.6, Some("XYZ789"))]);
        p.saw(t, 1, vec![car(0.6, Some("XYZ789"))]);
        assert_eq!(p.now(), ["XYZ789"]);
        // Another vehicle in its place: from the second reading.
        p.saw(t, 1, vec![car(0.6, Some("LMN456"))]);
        assert_eq!(p.now(), ["XYZ789"]);
        p.saw(t, 1, vec![car(0.6, Some("LMN456"))]);
        assert_eq!(p.now(), ["LMN456"]);
        for _ in 0..UNREAD {
            p.saw(t, 1, vec![car(0.6, None)]);
        }
        assert!(p.now().is_empty());
    }

    #[test]
    fn standing_still_is_read_seldom_and_a_change_at_once() {
        let (mut p, t) = (Plates::default(), Instant::now());
        assert!(p.due(t, 1, false));
        p.saw(t, 1, vec![car(0.1, None)]);
        assert!(p.moving(t) && p.due(t, 1, false));
        let later = t + Duration::from_secs(9);
        p.saw(later, 1, vec![car(0.1, None)]);
        assert!(!p.moving(later) && !p.due(later + Duration::from_secs(30), 1, false));
        assert!(p.due(later + Duration::from_secs(6), 1, true) && p.due(later + Duration::from_secs(1), 2, false));
    }

    #[test]
    fn its_box_follows_the_vehicles_box() {
        let mut p = Plates::default();
        p.saw(Instant::now(), 1, vec![car(0.1, Some("ABC123"))]);
        let live = |id, label: &str, x| Aged { b: crate::boxes::Tracked { id, label: label.into(), score: 0.9, x, y: 0.5, w: 0.2, h: 0.2, vx: 0.0, vy: 0.0, t: 0 }, age: 0 };
        let b = p.on_boxes(&[live(3, "person", 0.1), live(4, "vehicle", 0.12), live(5, "vehicle", 0.7)]);
        assert!(b.len() == 1 && b[0].0.b.label == "plate" && b[0].1 == "ABC123" && (b[0].0.b.x - 0.2).abs() < 1e-4, "{b:?}");
        // Far away by now, but the same box.
        let b = p.on_boxes(&[live(4, "vehicle", 0.6)]);
        assert!((b[0].0.b.x - 0.68).abs() < 1e-4);
        assert!(p.on_boxes(&[]).is_empty());
    }
}
