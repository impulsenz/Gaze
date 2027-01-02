//! Motion/AI events for one camera, stored as JSON lines in
//! `<camera folder>/events/events.jsonl` next to their thumbnails and clips.

use crate::clock::{DateTime, Local};
use crate::sync::{MutexExt, RwLockExt};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Label {
    pub label: String,
    pub score: f32,
    /// Main colour of the object ("red", "white"...), for search.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// When the AI first and last saw it in this alert (markers on the
    /// alert's video). Absent in alerts made before 1.0.5.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first: Option<DateTime<Local>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<DateTime<Local>>,
}

/// Begins the note of an alert of something Home Assistant told of (`MqttConfig::events`); its label is "event".
pub const TOLD_EVENT: &str = "Home Assistant: ";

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
    /// What the phone and email were told about it (`notify::TOLD` …: the phone's in the lower half, the email's in the upper).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub notified: u8,
    /// Why this looked suspicious (old alerts only: nothing says so any more).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub suspicious: String,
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
    /// The names of your own things recognised in it (`things.rs`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub named: Vec<crate::things::Named>,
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
    /// GAZE's own AI never gives (sounds and
    /// packages, GAZE's own, also get 1, and what Home Assistant told of).
    pub fn by_camera(&self) -> bool {
        self.from_camera || self.labels.iter().any(|l| l.score >= 1.0 && !matches!(l.label.as_str(), "sound" | "package" | "event"))
    }

    /// What Home Assistant told of in it ("Garage door opened").
    pub fn told_events(&self) -> Vec<&str> {
        self.notes.iter().filter_map(|n| n.strip_prefix(TOLD_EVENT)).collect()
    }

    /// When the first of these kinds was seen in it: maybe minutes after it began, with a car or with motion only.
    pub fn first_seen(&self, kind: impl Fn(&str) -> bool) -> Option<DateTime<Local>> {
        self.labels.iter().filter(|l| kind(&l.label)).map(|l| self.since(l)).min()
    }

    /// Since when this was seen in it.
    pub fn since(&self, l: &Label) -> DateTime<Local> {
        l.first.unwrap_or(self.start)
    }

    /// "<camera>~<alert id>": its name in links to it, and in the log.
    pub fn key(&self) -> String {
        format!("{}~{}", self.camera, self.id)
    }

    #[cfg(test)]
    pub fn has_label(&self, l: &str) -> bool {
        self.labels.iter().any(|x| x.label == l)
    }
}

/// What was told about each alert (to a webhook, as a Windows notification …), for longer than they are `recent`: up to what came into view
/// then. (Not when it was told: a clock set back meanwhile would make that old news again.)
#[derive(Default)]
pub struct Told(HashMap<String, DateTime<Local>>);

impl Told {
    pub fn up_to(&self, key: &str) -> Option<DateTime<Local>> {
        self.0.get(key).copied()
    }

    /// False: something was told about it already.
    pub fn add(&mut self, key: String, up_to: DateTime<Local>) -> bool {
        let now = Local::now();
        self.0.retain(|_, at| now - *at < crate::clock::Duration::hours(1));
        self.0.insert(key, up_to).is_none()
    }
}

/// How soon a list that couldn't be read or saved is tried again.
const RETRY: Duration = if cfg!(test) { Duration::from_millis(100) } else { Duration::from_secs(30) };

/// A camera's alerts: in memory, and saved in its folder by a thread of their own, in order (a slow or stalled network
/// drive then never holds up detection or the web page). What couldn't be saved is saved later. A list that couldn't
/// be read is never written over: it is read when the drive is back, and joined with what came in since.
pub struct EventStore {
    shared: Arc<Shared>,
    writer: Mutex<Sender<WriteOp>>,
}

struct Shared {
    dir: PathBuf,
    events: RwLock<Vec<Event>>,
    /// Alerts deleted since the list was last written whole: their lines in the file no longer count. (Locked after
    /// `events`.)
    gone: Mutex<HashSet<String>>,
    /// The list on the disk was read.
    read: AtomicBool,
}

enum WriteOp {
    /// An alert was added or changed: its line.
    Line(String),
    /// Alerts were deleted: the list is written again without them.
    All,
    Flush(Sender<()>),
}

/// The disk's side of a list of alerts.
struct Writer {
    shared: Arc<Shared>,
    /// How long the file was when this store last read or wrote it.
    len: u64,
    /// The list in memory isn't what is on the disk: to be written whole.
    due: bool,
    /// When the disk last failed.
    failed: Option<Instant>,
}

impl Writer {
    fn run(mut self, ops: Receiver<WriteOp>) {
        self.settle(RETRY);
        loop {
            let waiting = self.due || !self.shared.read.load(Ordering::Acquire);
            match if waiting { ops.recv_timeout(RETRY) } else { ops.recv().map_err(|_| RecvTimeoutError::Disconnected) } {
                Ok(WriteOp::Line(line)) => self.due = waiting || self.append(&line).is_err(),
                Ok(WriteOp::All) => self.due = true,
                Ok(WriteOp::Flush(done)) => {
                    self.settle(RETRY / 10);
                    let _ = done.send(());
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return self.settle(RETRY / 10),
            }
            self.settle(RETRY);
        }
    }

    /// Read what wasn't read and save what wasn't saved yet; not if the disk failed less than `pause` ago.
    fn settle(&mut self, pause: Duration) {
        if (!self.due && self.shared.read.load(Ordering::Acquire)) || self.failed.is_some_and(|t| t.elapsed() < pause) {
            return;
        }
        let saved = self.save();
        let dir = self.shared.dir.display();
        match saved {
            Ok(()) if self.failed.is_some() => {
                tracing::info!("the list of alerts in {dir} is read and saved again");
                self.failed = None;
            }
            Ok(()) => {}
            Err(e) => {
                if self.failed.is_none() {
                    tracing::warn!("the list of alerts in {dir} can't be read or saved now ({e}): new alerts are kept in memory, and it is tried again until it works");
                }
                self.failed = Some(Instant::now());
            }
        }
    }

    fn append(&mut self, line: &str) -> std::io::Result<()> {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().append(true).create(self.len == 0).open(self.shared.file())?;
        if f.metadata()?.len() != self.len {
            // (Cut off, or something else wrote to it: read first, see `save`.)
            return Err(std::io::Error::other("the list was changed"));
        }
        f.write_all(format!("{line}\n").as_bytes())?;
        f.sync_data()?;
        self.len += line.len() as u64 + 1;
        Ok(())
    }

    fn save(&mut self) -> std::io::Result<()> {
        // (Only inside the camera's folder: that not being there means its drive is off, or it was moved.)
        if !self.shared.dir.is_dir() {
            std::fs::create_dir(&self.shared.dir)?;
        }
        let path = self.shared.file();
        let now = std::fs::metadata(&path).map(|m| m.len()).or_else(|e| if e.kind() == ErrorKind::NotFound { Ok(0) } else { Err(e) })?;
        if !self.shared.read.load(Ordering::Acquire) || now != self.len {
            self.take_in()?;
        }
        if !self.due {
            return Ok(());
        }
        let (text, gone) = self.shared.text();
        if let Err(e) = write_list(&path, &text) {
            self.shared.gone.locked().extend(gone);
            return Err(e);
        }
        (self.len, self.due) = (text.len() as u64, false);
        Ok(())
    }

    /// Read the file and take in the alerts this store doesn't have (one it has is newer; a deleted one stays deleted).
    fn take_in(&mut self) -> std::io::Result<()> {
        let list = read_list(&self.shared.dir)?;
        let mut ev = self.shared.events.writer();
        let new: Vec<Event> = {
            let (have, gone): (HashSet<&str>, _) = (ev.iter().map(|e| e.id.as_str()).collect(), self.shared.gone.locked());
            list.events.into_iter().filter(|e| !have.contains(e.id.as_str()) && !gone.contains(&e.id)).collect()
        };
        ev.extend(new);
        ev.sort_by_key(|e| e.start);
        self.len = list.len;
        self.due |= list.untidy;
        self.shared.read.store(true, Ordering::Release);
        Ok(())
    }
}

impl Shared {
    fn file(&self) -> PathBuf {
        self.dir.join("events.jsonl")
    }

    /// The whole list as it is saved, and the deleted alerts that aren't in it any more.
    fn text(&self) -> (String, HashSet<String>) {
        let ev = self.events.reader();
        let gone = std::mem::take(&mut *self.gone.locked());
        (ev.iter().filter_map(|e| serde_json::to_string(e).ok()).map(|l| l + "\n").collect(), gone)
    }
}

/// Write the whole list: as a new file that then takes the old one's place, so that whatever goes wrong (a full disk, a
/// power cut) leaves one of the two whole.
fn write_list(path: &Path, text: &str) -> std::io::Result<()> {
    let new = crate::sync::write_beside(path, text.as_bytes())?;
    if crate::sync::put_in_place(&new, path).is_err() {
        // Another program holds the old file open: written over where it is. The new file stays until that is done (the
        // next start takes it in).
        std::fs::write(path, text)?;
        std::fs::File::options().write(true).open(path)?.sync_all()?;
        let _ = std::fs::remove_file(&new);
    }
    Ok(())
}

/// A list of alerts as read from the disk.
struct List {
    events: Vec<Event>,
    /// The file's length.
    len: u64,
    /// It should be written again: damaged lines, alerts without pictures, a new file that didn't get to its place.
    untidy: bool,
}

/// The alerts in a file, oldest line first (one alert can have several: the last counts), and how many lines are
/// damaged: those are left out, not the whole list. (A last line that was cut off isn't damage: GAZE, or the computer,
/// stopped while it was being written.)
fn parse(bytes: &[u8]) -> (Vec<Event>, usize) {
    let (mut events, mut damaged) = (Vec::new(), 0);
    let mut lines = bytes.split(|b| *b == b'\n').peekable();
    while let Some(line) = lines.next() {
        match serde_json::from_slice(line) {
            Ok(e) => events.push(e),
            Err(_) if lines.peek().is_none() || line.iter().all(u8::is_ascii_whitespace) => {}
            Err(_) => damaged += 1,
        }
    }
    (events, damaged)
}

/// Read a list. An error: it can't be read now (never taken for an empty list). No file yet, in a folder that is there:
/// a new, empty one.
fn read_list(dir: &Path) -> std::io::Result<List> {
    let path = dir.join("events.jsonl");
    let read = |p: &Path| match std::fs::read(p) {
        Err(e) if e.kind() == ErrorKind::NotFound && dir.is_dir() => Ok(Vec::new()),
        r => r,
    };
    let bytes = read(&path)?;
    let (mut lines, damaged) = parse(&bytes);
    if damaged > 0 {
        let aside = crate::sync::keep_aside(&path);
        tracing::error!("{damaged} line(s) in {} are damaged and left out; the file as it was is kept as {}", path.display(), aside.display());
    }
    // A new list that didn't get to its place (see `write_list`): the older lines, then the file's own.
    let left = read(&crate::sync::beside(&path)).unwrap_or_default();
    let mut untidy = damaged > 0 || !left.is_empty() || bytes.last().is_some_and(|b| *b != b'\n');
    if !left.is_empty() {
        lines.splice(0..0, parse(&left).0);
    }
    // Later lines replace earlier ones with the same id (updates).
    let last: HashMap<String, usize> = lines.iter().enumerate().map(|(i, e)| (e.id.clone(), i)).collect();
    let mut i = 0;
    lines.retain(|e| {
        i += 1;
        last[&e.id] == i - 1
    });
    let mut events = lines;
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
    // read whole right now, nothing is left out.)
    let names = std::fs::read_dir(dir).and_then(|rd| rd.map(|e| e.map(|e| e.file_name())).collect::<std::io::Result<HashSet<_>>>());
    if let Ok(files) = names {
        let before = events.len();
        let has = |f: &Option<String>| f.as_ref().is_some_and(|f| files.contains(std::ffi::OsStr::new(f)));
        events.retain(|e| e.thumb.is_none() || has(&e.thumb) || has(&e.clip));
        untidy |= events.len() != before;
    }
    Ok(List { events, len: bytes.len() as u64, untidy })
}

impl Drop for EventStore {
    fn drop(&mut self) {
        self.flush();
    }
}

impl EventStore {
    pub fn open(camera_dir: &Path) -> Self {
        let dir = camera_dir.join("events");
        // (Pictures and clips are saved straight into it.)
        let _ = std::fs::create_dir_all(&dir);
        let shared = Arc::new(Shared { dir, events: Default::default(), gone: Default::default(), read: AtomicBool::new(false) });
        let mut w = Writer { shared: shared.clone(), len: 0, due: false, failed: None };
        if let Err(e) = w.take_in() {
            tracing::warn!("the list of alerts in {} can't be read now ({e}): it is tried again until it can", shared.dir.display());
            w.failed = Some(Instant::now());
        }
        let (tx, rx) = channel();
        let _ = std::thread::Builder::new().name("alerts-writer".into()).spawn(move || w.run(rx));
        Self { shared, writer: Mutex::new(tx) }
    }

    /// Has the list on the disk been read? (Until then there can be more alerts than this store knows.)
    pub fn complete(&self) -> bool {
        self.shared.read.load(Ordering::Acquire)
    }

    /// Wait until everything saved so far is on the disk.
    pub fn flush(&self) {
        let (tx, rx) = channel();
        if self.writer.locked().send(WriteOp::Flush(tx)).is_ok() {
            let _ = rx.recv_timeout(Duration::from_secs(30));
        }
    }

    pub fn dir(&self) -> &Path {
        &self.shared.dir
    }

    fn append_line(&self, e: &Event) {
        if let Ok(line) = serde_json::to_string(e) {
            let _ = self.writer.locked().send(WriteOp::Line(line));
        }
    }

    /// Save from the detector, which keeps its own copy of the alert in
    /// progress: what background jobs added meanwhile (notifications sent,
    /// descriptions, faces) is kept.
    pub fn save_detected(&self, mut e: Event) {
        if let Some(old) = self.get(&e.id) {
            e.notified = old.notified;
            if e.faces.is_empty() {
                e.faces = old.faces;
            }
            if e.plates.is_empty() {
                e.plates = old.plates;
            }
            if e.named.is_empty() {
                e.named = old.named;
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
        let mut ev = self.shared.events.writer();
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
        let mut ev = self.shared.events.writer();
        if let Some(slot) = ev.iter_mut().find(|x| x.id == e.id) {
            self.append_line(&e);
            *slot = e;
        }
    }

    /// Change something of an alert as it is now, and save it. (Not `get`, change and `save`: what others changed in
    /// between would be lost.) It holds up everything else that is done with alerts: no slow work in `f`.
    pub fn edit<T>(&self, id: &str, f: impl FnOnce(&mut Event) -> T) -> Option<T> {
        let mut ev = self.shared.events.writer();
        let slot = ev.iter_mut().find(|x| x.id == id)?;
        let r = f(slot);
        self.append_line(slot);
        Some(r)
    }

    /// Store an alert's meaning (description search) without touching the
    /// rest of it (the alert may be changing meanwhile).
    pub fn set_meaning(&self, id: &str, m: Meaning) {
        self.edit(id, |e| e.meaning = Some(m));
    }

    pub fn get(&self, id: &str) -> Option<Event> {
        self.shared.events.reader().iter().find(|e| e.id == id).cloned()
    }

    pub fn between(&self, from: DateTime<Local>, to: DateTime<Local>) -> Vec<Event> {
        self.shared.events.reader().iter().filter(|e| e.end >= from && e.start <= to).cloned().collect()
    }

    /// The alerts going on, and those that ended in the last 20 minutes: where notifications, webhooks, the siren … look for news. (Not only
    /// those that began just now: an alert is up to 10 minutes old, from motion only, when a person comes into view. Until it is over its
    /// start stands for its end.)
    pub fn recent(&self) -> Vec<Event> {
        let now = Local::now();
        self.between(now - crate::clock::Duration::minutes(20), now)
    }

    /// What `f` makes of each event, for those it wants (nothing else copied). It holds up saving events: no slow work.
    pub fn pick<T>(&self, f: impl Fn(&Event) -> Option<T>) -> Vec<T> {
        self.shared.events.reader().iter().filter_map(f).collect()
    }

    /// How many events in this time match `f` (nothing copied).
    pub fn count_between(&self, from: DateTime<Local>, to: DateTime<Local>, f: impl Fn(&Event) -> bool) -> usize {
        self.shared.events.reader().iter().filter(|e| e.end >= from && e.start <= to && f(e)).count()
    }

    pub fn all(&self) -> Vec<Event> {
        self.shared.events.reader().clone()
    }

    /// When the oldest alert began (nothing copied).
    pub fn oldest_start(&self) -> Option<DateTime<Local>> {
        self.shared.events.reader().iter().map(|e| e.start).min()
    }

    /// Delete events (and their files, `Event::files`) that match `remove`, then compact the file.
    pub fn remove_where(&self, remove: impl Fn(&Event) -> bool) -> usize {
        let mut files: Vec<String> = Vec::new();
        let removed = {
            let mut ev = self.shared.events.writer();
            let mut gone = self.shared.gone.locked();
            let before = ev.len();
            ev.retain(|e| {
                let go = remove(e);
                if go {
                    files.extend(e.files());
                    gone.insert(e.id.clone());
                }
                !go
            });
            before - ev.len()
        };
        if removed > 0 {
            let _ = self.writer.locked().send(WriteOp::All);
        }
        // (The files go after: the list isn't held while the disk works.)
        if !files.is_empty() {
            crate::vstore::close_all();
        }
        for f in files {
            let _ = std::fs::remove_file(self.shared.dir.join(f));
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
    fn what_several_change_at_once_is_all_kept() {
        let dir = std::env::temp_dir().join(format!("nvr-ev-edit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let s = EventStore::open(&dir);
        let e: Event = serde_json::from_value(serde_json::json!({"id": "e", "camera": "c", "start": Local::now(), "end": Local::now()})).unwrap();
        s.save_detected(e);
        std::thread::scope(|t| {
            for k in 0..4 {
                let s = &s;
                t.spawn(move || (0..50).for_each(|i| assert!(s.edit("e", |e| e.notes.push(format!("{k}-{i}"))).is_some())));
            }
            t.spawn(|| s.edit("e", |e| e.notified = 9));
        });
        assert_eq!(s.edit("not there", |_| ()), None);
        s.flush();
        let e = EventStore::open(&dir).get("e").unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!((e.notes.len(), e.notified), (200, 9));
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
            named: Vec::new(),
            identified: false,
            items: Vec::new(),
            notified: 0,
            suspicious: String::new(),
            from_camera: false,
            hd_snap: None,
            meaning: None,
            seen: String::new(),
        };
        s.save_detected(e.clone());
        e.labels.push(Label { label: "person".into(), score: 0.9, color: None, first: None, last: None });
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

    fn alert(id: &str, minute: u32) -> Event {
        let t = format!("2026-12-06T10:{minute:02}:00Z");
        serde_json::from_value(serde_json::json!({"id": id, "camera": "c", "start": t, "end": t})).unwrap()
    }

    fn ids(s: &EventStore) -> Vec<String> {
        s.all().into_iter().map(|e| e.id).collect()
    }

    /// Until `f` holds (up to 5 s: the list is tried again every 100 ms in tests).
    fn soon(what: &str, f: impl Fn() -> bool) {
        for _ in 0..250 {
            if f() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("{what}");
    }

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gaze-alerts-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// One damaged line used to empty the whole list, and the next deletion then saved it empty.
    #[test]
    fn a_damaged_line_costs_that_line_not_the_list() {
        let dir = folder("damaged");
        let list = dir.join("events").join("events.jsonl");
        std::fs::create_dir_all(list.parent().unwrap()).unwrap();
        let line = |id: &str, m| serde_json::to_vec(&alert(id, m)).unwrap();
        // The second line isn't text any more, a stretch of zeros follows, and the last was cut off by a power cut.
        let cut = &line("e4", 4)[..30];
        let bytes = [&line("e1", 1)[..], b"\n{\"id\": \"e2\xff\xfe\n", &[0u8; 64][..], b"\n", &line("e3", 3), b"\n", cut].concat();
        std::fs::write(&list, &bytes).unwrap();
        let s = EventStore::open(&dir);
        assert_eq!(ids(&s), ["e1", "e3"]);
        s.save_detected(alert("e5", 5));
        s.remove_where(|e| e.id == "e1");
        drop(s);
        assert_eq!(ids(&EventStore::open(&dir)), ["e3", "e5"]);
        // The file as it was is kept beside it, once.
        let aside: Vec<_> = std::fs::read_dir(list.parent().unwrap()).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().contains("unreadable")).collect();
        assert_eq!(aside.len(), 1);
        assert_eq!(std::fs::read(aside[0].path()).unwrap(), bytes);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The drive is off when GAZE starts, or goes off while it runs: nothing is written over, nothing is lost.
    #[test]
    fn a_drive_that_is_off_costs_no_alerts() {
        let root = folder("off");
        let (dir, away) = (root.join("cam"), root.join("away"));
        let s = EventStore::open(&dir);
        for (id, m) in [("old1", 1), ("old2", 2)] {
            s.save_detected(alert(id, m));
        }
        drop(s);
        // Off at the start (the list can't be read, and its folder can't be made): not taken for an empty list.
        std::fs::rename(&dir, &away).unwrap();
        std::fs::write(&dir, b"").unwrap();
        let s = EventStore::open(&dir);
        assert!(!s.complete() && ids(&s).is_empty());
        s.save_detected(alert("new1", 3));
        s.save_detected(alert("gone", 4));
        s.delete("gone");
        s.flush();
        std::fs::remove_file(&dir).unwrap();
        std::fs::rename(&away, &dir).unwrap();
        soon("the list is read when the drive is back", || s.complete());
        assert_eq!(ids(&s), ["old1", "old2", "new1"]);
        // Off again while running: what comes in is saved later, and what is deleted meanwhile stays deleted.
        s.flush();
        std::fs::rename(&dir, &away).unwrap();
        s.save_detected(alert("new2", 5));
        s.delete("old1");
        s.flush();
        assert!(!dir.exists(), "no new folder where the drive should be");
        std::fs::rename(&away, &dir).unwrap();
        let saved = || read_list(&dir.join("events")).unwrap().events.into_iter().map(|e| e.id).collect::<Vec<_>>();
        soon("saved when the drive is back", || saved() == ["old2", "new1", "new2"]);
        drop(s);
        assert_eq!(ids(&EventStore::open(&dir)), ["old2", "new1", "new2"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Lines something else put in the file are taken in, not written over; a new list that didn't get to its place
    /// (GAZE stopped just then) is used.
    #[test]
    fn what_is_in_the_file_is_never_written_over_unread() {
        let dir = folder("others");
        let s = EventStore::open(&dir);
        s.save_detected(alert("a", 1));
        s.save_detected(alert("b", 2));
        s.flush();
        let list = dir.join("events").join("events.jsonl");
        let more = [std::fs::read(&list).unwrap(), serde_json::to_vec(&alert("theirs", 3)).unwrap()].concat();
        std::fs::write(&list, more).unwrap();
        s.delete("a");
        s.flush();
        assert_eq!(ids(&s), ["b", "theirs"]);
        drop(s);
        assert_eq!(ids(&EventStore::open(&dir)), ["b", "theirs"]);
        // Stopped while the old file was being written over: half of it, and the new one still beside it.
        let whole = std::fs::read(&list).unwrap();
        std::fs::write(crate::sync::beside(&list), &whole).unwrap();
        std::fs::write(&list, &whole[..whole.len() / 3]).unwrap();
        let s = EventStore::open(&dir);
        assert_eq!(ids(&s), ["b", "theirs"]);
        s.flush();
        assert!(!crate::sync::beside(&list).exists());
        assert_eq!(std::fs::read(&list).unwrap(), whole);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Measurement for docs/TECH-DEBT.md (M-3): `cargo test --release bench_between -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn bench_between() {
        let dir = std::env::temp_dir().join(format!("nvr-evb-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("events")).unwrap();
        let t0 = DateTime::parse_from_rfc3339("2026-01-01T00:00:00+00:00").unwrap().with_timezone(&Local);
        let mut text = String::new();
        for i in 0..100_000i64 {
            let st = t0 + crate::clock::Duration::seconds(i * 30);
            let line = serde_json::json!({"id": format!("e{i}"), "camera": "c", "start": st, "end": st + crate::clock::Duration::seconds(10),
                "labels": [{"label": "person", "score": 0.9}], "notes": ["Person in Porch"], "boxes": []});
            text.push_str(&line.to_string());
            text.push('\n');
        }
        std::fs::write(dir.join("events/events.jsonl"), text).unwrap();
        let t = Instant::now();
        let s = EventStore::open(&dir);
        println!("open (100k events): {:?}", t.elapsed());
        let day = t0 + crate::clock::Duration::days(20);
        let t = Instant::now();
        let n: usize = (0..20).map(|_| s.between(day, day + crate::clock::Duration::days(1)).len()).sum();
        println!("between (one day, {} hits) x20: {:?} per call", n / 20, t.elapsed() / 20);
        let t = Instant::now();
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
