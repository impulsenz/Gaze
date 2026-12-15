//! Motion/AI events for one camera, stored as JSON lines in
//! `<camera folder>/events/events.jsonl` next to their thumbnails and clips.

use crate::sync::{MutexExt, RwLockExt};
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::RwLock;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Label {
    pub label: String,
    pub score: f32,
    /// Main colour of the object ("red", "white"...), for search.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Checked in a full-quality picture: confirmed (true) or not (false).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hd: Option<bool>,
    /// When the AI first and last saw it in this alert (markers on the
    /// alert's video). Absent in alerts made before 1.0.5.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first: Option<DateTime<Local>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<DateTime<Local>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Event {
    pub id: String,
    pub camera: String,
    pub start: DateTime<Local>,
    pub end: DateTime<Local>,
    /// Recognized objects (best score per label).
    #[serde(default)]
    pub labels: Vec<Label>,
    /// Motion was detected.
    #[serde(default)]
    pub motion: bool,
    /// Thumbnail file name in the events folder.
    #[serde(default)]
    pub thumb: Option<String>,
    /// Full-quality clip file name in the events folder (event-recording modes).
    #[serde(default)]
    pub clip: Option<String>,
    /// Wall-clock time of the clip's first frame.
    #[serde(default)]
    pub clip_start: Option<DateTime<Local>>,
    /// Area of the thumbnail to zoom into (x, y, w, h as 0..1 of the picture):
    /// the recognized object. The thumbnail itself is the whole picture.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus: Option<[f32; 4]>,
    /// What was detected in the thumbnail, with boxes (0..1 of the
    /// picture), so the alert can be reviewed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub boxes: Vec<SeenBox>,
    /// Zone happenings ("Person in Porch", "Car crossed Gate (A→B)").
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// When the alert picture was taken (to find the same moment in HD).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumb_at: Option<DateTime<Local>>,
    /// Faces found in the alert (in full quality).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub faces: Vec<FaceSeen>,
    /// Number plates read.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plates: Vec<String>,
    /// Faces and plates have been looked for.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub identified: bool,
    /// Areas where something was left or taken (checked for packages).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<ItemChange>,
    /// Phone notifications sent: 1 = picture, 2 = picture and summary.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub notified: u8,
    /// Why this looks suspicious (empty = not suspicious).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub suspicious: String,
    /// What the AI found is being checked in a full-quality picture
    /// (notifications wait for it).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hd_checking: bool,
    /// The camera itself reported it (its own detection, over ONVIF).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_camera: bool,
    /// A full-quality (HD) picture taken when a person was first seen, for
    /// face recognition when no full-quality video of the alert is kept
    /// (cameras recording only their sub-stream). File in the events folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hd_snap: Option<String>,
    /// What the alert picture shows, in words ("A white truck, a person in
    /// red in daylight"): made when the picture is saved (`describe.rs`),
    /// whether or not description search is on.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub seen: String,
    /// What the alert picture shows, as CLIP numbers (description search).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meaning: Option<Meaning>,
}

/// An alert picture's meaning for description search.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Meaning {
    /// The picture it's of (a newer picture is looked at again).
    pub thumb: String,
    /// 512 numbers, packed: the picture's middle (as the picture model sees it).
    pub v: String,
    /// How it was made: 2 adds close-ups and words; older ones are made again.
    #[serde(default)]
    pub ver: u32,
    /// Close-ups of each thing found (or the two sides of the picture, which
    /// the picture's middle leaves out), as numbers like `v`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<MeaningPart>,
    /// What the alert shows, as words (see `describe.rs`) and as a sentence.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub words: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    /// The picture model that made the numbers ("" = the recommended one,
    /// `clip::DEFAULT`): numbers from another model are made again.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
}

/// A close-up of one thing in an alert picture.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct MeaningPart {
    pub label: String,
    pub v: String,
}

/// Version of `Meaning` the code makes now.
pub const MEANING_VERSION: u32 = 2;

/// An alert's kinds with every vehicle kind as one "vehicle".
fn canon_labels(e: &mut Event) {
    if !e.labels.iter().any(|l| crate::ai::canon(&l.label) != l.label) && !e.boxes.iter().any(|b| crate::ai::canon(&b.label) != b.label) {
        return;
    }
    let mut out: Vec<Label> = Vec::new();
    for mut l in std::mem::take(&mut e.labels) {
        l.label = crate::ai::canon(&l.label).to_string();
        match out.iter_mut().find(|o| o.label == l.label) {
            Some(o) => {
                // One "vehicle": seen from the first sighting of any kind to the last.
                let first = [o.first, l.first].into_iter().flatten().min();
                let last = [o.last, l.last].into_iter().flatten().max();
                if o.score < l.score {
                    *o = l;
                }
                o.first = first;
                o.last = last;
            }
            None => out.push(l),
        }
    }
    e.labels = out;
    for b in &mut e.boxes {
        b.label = crate::ai::canon(&b.label).to_string();
    }
}

fn is_zero(n: &u8) -> bool {
    *n == 0
}

/// Something left or taken in a watched area during an alert.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ItemChange {
    pub zone: String,
    /// Pictures of the area before and after (in the events folder).
    pub before: String,
    pub after: String,
    /// Looked at by the smart search model.
    #[serde(default)]
    pub checked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FaceSeen {
    /// Picture of the face (in the events folder).
    pub file: String,
    /// Faceprint, packed.
    pub print: String,
    /// Who it is, if known.
    #[serde(default)]
    pub name: Option<String>,
    /// Someone said who it is (named, corrected or confirmed): its print
    /// is in that person's profile.
    #[serde(default)]
    pub confirmed: bool,
    /// "Unknown — discard": someone said they don't know who this is (or it
    /// is a bad picture). It's left out of the Check faces list and no
    /// longer makes an "unknown face" note.
    #[serde(default)]
    pub ignored: bool,
    /// How good a look at the face its picture is (0..1, `recog::face_quality`):
    /// sure, big enough, facing the camera. 0 = not known (before 1.0.31).
    #[serde(default)]
    pub quality: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SeenBox {
    pub label: String,
    pub score: f32,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Event {
    /// The files that are this alert's own, in its camera's alerts folder:
    /// its picture, clip and HD picture, its faces and the parcel spot's
    /// pictures. They go when the alert goes (`EventStore::remove_where`).
    pub fn files(&self) -> Vec<String> {
        let mut f: Vec<String> = [&self.thumb, &self.clip, &self.hd_snap].into_iter().flatten().cloned().collect();
        f.extend(self.faces.iter().map(|x| x.file.clone()));
        f.extend(self.items.iter().flat_map(|i| [i.before.clone(), i.after.clone()]));
        // Only names in the folder itself.
        f.retain(|n| !n.is_empty() && n != "." && n != ".." && !n.contains(['/', '\\']));
        f
    }

    /// Reported by the camera itself (ONVIF). Alerts saved before this was
    /// marked: what the camera reports is given a score of exactly 1, which
    /// GAZE's own AI never gives, and isn't checked in HD (sounds and
    /// packages, GAZE's own, also get 1).
    pub fn by_camera(&self) -> bool {
        self.from_camera || self.labels.iter().any(|l| l.score >= 1.0 && l.hd.is_none() && !matches!(l.label.as_str(), "sound" | "package"))
    }

    #[cfg(test)]
    pub fn has_label(&self, l: &str) -> bool {
        self.labels.iter().any(|x| x.label == l)
    }
}

pub struct EventStore {
    dir: PathBuf,
    events: RwLock<Vec<Event>>,
    /// Writes to the disk happen on their own thread, in order: a slow or
    /// stalled network drive (NAS) then never holds up detection or the
    /// web page, which only touch the list in memory.
    writer: std::sync::Mutex<std::sync::mpsc::Sender<WriteOp>>,
}

enum WriteOp {
    Line(String),
    All(String),
    Flush(std::sync::mpsc::Sender<()>),
}

fn writer_thread(dir: PathBuf, rx: std::sync::mpsc::Receiver<WriteOp>) {
    for w in rx {
        match w {
            WriteOp::Line(l) => append_to(&dir, &l),
            WriteOp::All(t) => rewrite_to(&dir, &t),
            WriteOp::Flush(done) => {
                let _ = done.send(());
            }
        }
    }
}

/// Write the whole list of alerts again (after removing some). Written to a
/// new file that replaces the old one; if that can't be done (on Windows
/// the old file may be held open for a moment by another program), written
/// over the old file directly, so a deletion is never undone at the next
/// start.
fn rewrite_to(dir: &Path, text: &str) {
    let path = dir.join("events.jsonl");
    let tmp = dir.join("events.jsonl.tmp");
    let swapped = std::fs::write(&tmp, text).is_ok() && std::fs::File::open(&tmp).and_then(|f| f.sync_all()).is_ok() && std::fs::rename(&tmp, &path).is_ok();
    if !swapped {
        let _ = std::fs::remove_file(&tmp);
        for _ in 0..5 {
            if std::fs::write(&path, text).is_ok() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        tracing::warn!("couldn't save the list of alerts in {}", dir.display());
    }
}

fn append_to(dir: &Path, line: &str) {
    let _ = std::fs::create_dir_all(dir);
    let path = dir.join("events.jsonl");
    // If the last write was cut off by a crash or power cut, start on a
    // new line so this event is not glued to the broken one (broken lines
    // are skipped when loading).
    let torn = std::fs::File::open(&path)
        .and_then(|mut f| {
            use std::io::{Read, Seek, SeekFrom};
            if f.seek(SeekFrom::End(0))? == 0 {
                return Ok(false);
            }
            f.seek(SeekFrom::End(-1))?;
            let mut b = [0u8; 1];
            f.read_exact(&mut b)?;
            Ok(b[0] != b'\n')
        })
        .unwrap_or(false);
    match std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        Ok(mut f) => {
            use std::io::Write as _;
            let nl = if torn { "\n" } else { "" };
            let _ = writeln!(f, "{nl}{line}");
            let _ = f.sync_data();
        }
        Err(e) => tracing::warn!("couldn't save an alert in {}: {e}", dir.display()),
    }
}

impl Drop for EventStore {
    fn drop(&mut self) {
        self.flush();
    }
}

impl EventStore {
    pub fn open(camera_dir: &Path) -> Self {
        let dir = camera_dir.join("events");
        let mut events: Vec<Event> =
            std::fs::read_to_string(dir.join("events.jsonl")).map(|t| t.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()).unwrap_or_default();
        // Later lines replace earlier ones with the same id (updates).
        let mut seen = std::collections::HashMap::new();
        for (i, e) in events.iter().enumerate() {
            seen.insert(e.id.clone(), i);
        }
        let mut idx: Vec<usize> = seen.into_values().collect();
        idx.sort();
        events = idx.into_iter().map(|i| events[i].clone()).collect();
        events.sort_by_key(|e| e.start);
        // Alerts from before car, truck, bus and motorcycle were one
        // "vehicle": shown and found as vehicles (the best score kept).
        for e in &mut events {
            canon_labels(e);
        }
        // Alerts whose picture and clip are both gone (deleted, while the
        // list of alerts couldn't be rewritten): left out, and the list
        // tidied.
        // (One listing of the folder, not a check per file: on a network
        // drive each check is a trip to the NAS. If the folder can't be
        // read right now, nothing is left out.)
        let before = events.len();
        if let Ok(rd) = std::fs::read_dir(&dir) {
            let files: std::collections::HashSet<String> = rd.flatten().filter_map(|e| e.file_name().into_string().ok()).collect();
            if !files.is_empty() {
                events.retain(|e| {
                    let has = |f: &Option<String>| f.as_ref().is_some_and(|f| files.contains(f));
                    e.thumb.is_none() || has(&e.thumb) || has(&e.clip)
                });
            }
        }
        // (Pictures and clips are saved straight into it.)
        let _ = std::fs::create_dir_all(&dir);
        let (tx, rx) = std::sync::mpsc::channel();
        {
            let d = dir.clone();
            let _ = std::thread::Builder::new().name("alerts-writer".into()).spawn(move || writer_thread(d, rx));
        }
        let store = Self { dir, events: RwLock::new(events), writer: std::sync::Mutex::new(tx) };
        if store.events.reader().len() != before {
            store.rewrite(&store.events.reader());
        }
        store
    }

    fn rewrite(&self, ev: &[Event]) {
        let text: String = ev.iter().filter_map(|e| serde_json::to_string(e).ok()).map(|l| l + "\n").collect();
        let _ = self.writer.locked().send(WriteOp::All(text));
    }

    /// Wait until everything saved so far is on the disk.
    pub fn flush(&self) {
        let (tx, rx) = std::sync::mpsc::channel();
        if self.writer.locked().send(WriteOp::Flush(tx)).is_ok() {
            let _ = rx.recv_timeout(std::time::Duration::from_secs(30));
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn append_line(&self, e: &Event) {
        if let Ok(line) = serde_json::to_string(e) {
            let _ = self.writer.locked().send(WriteOp::Line(line));
        }
    }

    /// Add or update an event.
    /// Save from the detector, which keeps its own copy of the alert in
    /// progress: what background jobs added meanwhile (notifications sent,
    /// descriptions, faces) is kept.
    pub fn save_detected(&self, mut e: Event) {
        if let Some(old) = self.get(&e.id) {
            e.notified = e.notified.max(old.notified);
            if e.suspicious.is_empty() {
                e.suspicious = old.suspicious;
            }
            if e.faces.is_empty() {
                e.faces = old.faces;
            }
            if e.plates.is_empty() {
                e.plates = old.plates;
            }
            e.identified |= old.identified;
            if e.meaning.is_none() {
                e.meaning = old.meaning;
            }
            for n in old.notes {
                if !e.notes.contains(&n) {
                    e.notes.push(n);
                }
            }
            // A picture already made from the saved recording stays, unless
            // detection has since chosen a better moment (that one is then
            // made from the recording again).
            if old.thumb.as_deref().is_some_and(|t| t.ends_with("-hd.jpg")) && e.thumb != old.thumb && e.thumb_at == old.thumb_at {
                e.thumb = old.thumb;
            }
        }
        self.insert_or_update(e);
    }

    /// Add a new event, or update it.
    fn insert_or_update(&self, e: Event) {
        let mut ev = self.events.writer();
        self.append_line(&e);
        if let Some(slot) = ev.iter_mut().find(|x| x.id == e.id) {
            *slot = e;
        } else {
            ev.push(e);
            ev.sort_by_key(|e| e.start);
        }
    }

    /// Update an event that's still there. Background jobs (faces, clips,
    /// notifications, pictures) work on a copy for a while: if the event
    /// was deleted meanwhile (one alert, or "Delete footage"), their save
    /// mustn't bring it back. New events come from the detector
    /// (`save_detected`).
    pub fn save(&self, e: Event) {
        let mut ev = self.events.writer();
        if let Some(slot) = ev.iter_mut().find(|x| x.id == e.id) {
            self.append_line(&e);
            *slot = e;
        }
    }

    /// Store an alert's meaning (description search) without touching the
    /// rest of it (the alert may be changing meanwhile).
    pub fn set_meaning(&self, id: &str, m: Meaning) {
        let mut ev = self.events.writer();
        if let Some(slot) = ev.iter_mut().find(|x| x.id == id) {
            slot.meaning = Some(m);
            self.append_line(slot);
        }
    }

    pub fn get(&self, id: &str) -> Option<Event> {
        self.events.reader().iter().find(|e| e.id == id).cloned()
    }

    pub fn between(&self, from: DateTime<Local>, to: DateTime<Local>) -> Vec<Event> {
        self.events.reader().iter().filter(|e| e.end >= from && e.start <= to).cloned().collect()
    }

    /// How many events in this time match `f` (nothing copied).
    pub fn count_between(&self, from: DateTime<Local>, to: DateTime<Local>, f: impl Fn(&Event) -> bool) -> usize {
        self.events.reader().iter().filter(|e| e.end >= from && e.start <= to && f(e)).count()
    }

    pub fn all(&self) -> Vec<Event> {
        self.events.reader().clone()
    }

    /// When the oldest alert began (nothing copied).
    pub fn oldest_start(&self) -> Option<DateTime<Local>> {
        self.events.reader().iter().map(|e| e.start).min()
    }

    /// Delete events (and their files, `Event::files`) that match `remove`, then compact the file.
    pub fn remove_where(&self, remove: impl Fn(&Event) -> bool) -> usize {
        let mut gone: Vec<String> = Vec::new();
        let removed = {
            let mut ev = self.events.writer();
            let before = ev.len();
            ev.retain(|e| {
                if remove(e) {
                    gone.extend(e.files());
                    false
                } else {
                    true
                }
            });
            let removed = before - ev.len();
            if removed > 0 {
                self.rewrite(&ev);
            }
            removed
        };
        // (The files go after: the list isn't held while the disk works.)
        if !gone.is_empty() {
            crate::vstore::close_all();
        }
        for f in gone {
            let _ = std::fs::remove_file(self.dir.join(f));
        }
        removed
    }

    /// Delete a single event and its files.
    pub fn delete(&self, id: &str) -> bool {
        self.remove_where(|e| e.id == id) > 0
    }
}

/// How many alerts of each kind came in per hour (System → Recording per
/// camera): all alerts, motion only (nothing recognized), vehicles and
/// people.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct Activity {
    pub alerts: f32,
    pub motion: f32,
    pub vehicles: f32,
    pub people: f32,
}

pub fn activity_per_hour(events: &[Event], hours: f32) -> Activity {
    let h = hours.max(1.0 / 60.0);
    let has = |e: &Event, what: &[&str]| e.labels.iter().any(|l| what.contains(&l.label.as_str()));
    let count = |f: &dyn Fn(&Event) -> bool| events.iter().filter(|e| f(e)).count() as f32 / h;
    Activity {
        alerts: count(&|_| true),
        motion: count(&|e| e.labels.is_empty()),
        vehicles: count(&|e| has(e, &["vehicle", "car", "truck", "bus", "motorcycle"])),
        people: count(&|e| has(e, &["person"])),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn which_alerts_the_camera_reported() {
        let ev = |v: serde_json::Value| serde_json::from_value::<Event>(v).unwrap();
        let base = serde_json::json!({"id": "e", "camera": "c", "start": "2026-12-06T10:00:00Z", "end": "2026-12-06T10:00:10Z"});
        let with = |k: &str, v: serde_json::Value| {
            let mut b = base.clone();
            b[k] = v;
            ev(b)
        };
        assert!(!ev(base.clone()).by_camera());
        assert!(with("from_camera", true.into()).by_camera());
        // Before the mark: the camera's own report has a score of exactly 1.
        assert!(with("labels", serde_json::json!([{"label": "person", "score": 1.0}])).by_camera());
        assert!(!with("labels", serde_json::json!([{"label": "person", "score": 0.91}])).by_camera());
        // GAZE's own sounds and packages also have 1.
        assert!(!with("labels", serde_json::json!([{"label": "sound", "score": 1.0}])).by_camera());
        assert!(!with("labels", serde_json::json!([{"label": "package", "score": 1.0}])).by_camera());
    }

    #[test]
    fn save_update_reload_remove() {
        let dir = std::env::temp_dir().join(format!("nvr-ev-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let s = EventStore::open(&dir);
        let now = Local::now();
        let mut e = Event {
            id: "e1".into(),
            camera: "cam".into(),
            start: now,
            end: now,
            labels: vec![],
            motion: true,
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
            hd_checking: false,
            from_camera: false,
            hd_snap: None,
            meaning: None,
            seen: String::new(),
        };
        s.save_detected(e.clone());
        e.labels.push(Label { label: "person".into(), score: 0.9, color: None, hd: None, first: None, last: None });
        s.save(e.clone());
        s.flush();
        let s2 = EventStore::open(&dir);
        assert_eq!(s2.all().len(), 1);
        assert!(s2.get("e1").unwrap().has_label("person"));
        assert_eq!(s2.remove_where(|e| e.has_label("person")), 1);
        // An alert whose picture was deleted is dropped when loading; one
        // with its picture is kept.
        let mut a = e.clone();
        a.id = "kept".into();
        a.thumb = Some("kept.jpg".into());
        let mut b = e.clone();
        b.id = "gone".into();
        b.thumb = Some("gone.jpg".into());
        std::fs::write(s2.dir().join("kept.jpg"), b"jpg").unwrap();
        s2.save_detected(a);
        s2.save_detected(b);
        s2.flush();
        let s3 = EventStore::open(&dir);
        assert!(s3.get("kept").is_some() && s3.get("gone").is_none());
        // Its faces and the parcel spot's pictures go with it; other files stay.
        let mut k = s3.get("kept").unwrap();
        k.faces.push(FaceSeen { file: "kept-face0-0.jpg".into(), print: String::new(), name: None, confirmed: false, ignored: false, quality: 0.0 });
        k.items.push(ItemChange { zone: "Porch".into(), before: "kept-parcel-before.jpg".into(), after: "kept-parcel-after.jpg".into(), checked: false });
        k.hd_snap = Some("../outside.jpg".into());
        s3.save(k);
        for f in ["kept-face0-0.jpg", "kept-parcel-before.jpg", "kept-parcel-after.jpg", "other.jpg"] {
            std::fs::write(s3.dir().join(f), b"jpg").unwrap();
        }
        std::fs::write(dir.join("outside.jpg"), b"jpg").unwrap();
        assert_eq!(s3.remove_where(|x| x.id == "kept"), 1);
        for f in ["kept.jpg", "kept-face0-0.jpg", "kept-parcel-before.jpg", "kept-parcel-after.jpg"] {
            assert!(!s3.dir().join(f).exists(), "{f} should go with its alert");
        }
        assert!(s3.dir().join("other.jpg").exists() && dir.join("outside.jpg").exists(), "only the alert's own files, only in its folder");
        s3.flush();
        // A background job saving its copy afterwards doesn't bring it back.
        s2.save(e.clone());
        assert!(s2.get("e1").is_none());
        s2.flush();
        assert_eq!(EventStore::open(&dir).all().len(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Measurement for docs/TECH-DEBT.md (M-3): `cargo test --release bench_between -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn bench_between() {
        let dir = std::env::temp_dir().join(format!("nvr-evb-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("events")).unwrap();
        let t0 = chrono::DateTime::parse_from_rfc3339("2026-01-01T00:00:00+00:00").unwrap().with_timezone(&Local);
        let mut text = String::new();
        for i in 0..100_000i64 {
            let st = t0 + chrono::Duration::seconds(i * 30);
            let line = serde_json::json!({"id": format!("e{i}"), "camera": "c", "start": st, "end": st + chrono::Duration::seconds(10),
                "labels": [{"label": "person", "score": 0.9}], "notes": ["Person in Porch"], "boxes": []});
            text.push_str(&line.to_string());
            text.push('\n');
        }
        std::fs::write(dir.join("events/events.jsonl"), text).unwrap();
        let t = std::time::Instant::now();
        let s = EventStore::open(&dir);
        println!("open (100k events): {:?}", t.elapsed());
        let day = t0 + chrono::Duration::days(20);
        let t = std::time::Instant::now();
        let n: usize = (0..20).map(|_| s.between(day, day + chrono::Duration::days(1)).len()).sum();
        println!("between (one day, {} hits) x20: {:?} per call", n / 20, t.elapsed() / 20);
        let t = std::time::Instant::now();
        let _ = s.all();
        println!("all(): {:?}", t.elapsed());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn counts_alerts_per_hour_by_kind() {
        let mk = |labels: &[&str]| -> Event {
            let labels: Vec<_> = labels.iter().map(|l| serde_json::json!({"label": l, "score": 0.9})).collect();
            serde_json::from_value(serde_json::json!({"id": "x", "camera": "c", "start": "2026-01-01T00:00:00+00:00",
                "end": "2026-01-01T00:01:00+00:00", "labels": labels}))
            .unwrap()
        };
        let ev = [mk(&[]), mk(&[]), mk(&["person"]), mk(&["person", "vehicle"]), mk(&["dog"]), mk(&["vehicle"])];
        let a = activity_per_hour(&ev, 2.0);
        assert_eq!(a, Activity { alerts: 3.0, motion: 1.0, vehicles: 1.0, people: 1.0 });
    }
}
