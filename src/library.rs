//! Finding recordings and events for the Recordings page: filtered search,
//! multi-camera timelines, and the file pieces needed to export a time range.

use crate::clock::{DateTime, Duration as CDuration, Local, NaiveTime};
use crate::events::Event;
use crate::manager::{CameraRuntime, Manager};
use crate::storage::{self, Recording};
use crate::sync::MutexExt;
use serde::Serialize;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// Object labels with their own filter tick box; anything else is "other".
/// Objects with their own button in the Alerts filter; "Other objects"
/// is everything else.
pub const FILTER_LABELS: &[&str] = &["sound", "vehicle", "person", "car", "truck", "motorcycle", "bicycle", "dog", "cat", "package"];

#[derive(Debug, Clone, Serialize)]
pub struct Play {
    pub url: String,
    /// Seconds into the file to start at.
    pub offset: f64,
    /// Wall-clock time of the file's first frame.
    pub file_start: DateTime<Local>,
    pub kind: &'static str,
    pub name: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Item {
    /// "recording" or "event".
    pub kind: &'static str,
    pub camera: String,
    pub camera_name: String,
    pub start: DateTime<Local>,
    pub end: DateTime<Local>,
    pub size: Option<u64>,
    pub name: Option<String>,
    pub event: Option<Event>,
    pub thumb: Option<String>,
    pub play: Option<Play>,
    pub download: Option<String>,
    /// An alert whose full-quality clip is still being recorded.
    pub pending: bool,
    /// Alert already viewed.
    pub seen: bool,
    /// Alert already in the backup (Settings → Backup): its card shows ☁ as done.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub backed_up: bool,
    /// An alert's footage from the camera's light (sub) stream, for the
    /// preview played under the pointer on its card: lighter to load than
    /// the full-quality clip, which still plays when the alert is opened.
    /// None when there is none (the preview then plays `play`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview: Option<Play>,
}

pub struct Query {
    pub cameras: Vec<String>,
    pub from: DateTime<Local>,
    pub to: DateTime<Local>,
    /// Time-of-day window (may wrap past midnight).
    pub tod: Option<(NaiveTime, NaiveTime)>,
    /// "recording", "motion", "other" and object labels. Empty = everything.
    pub types: HashSet<String>,
    /// Only alerts with this known person or vehicle (by name, or one of
    /// its plates).
    pub who: Option<Who>,
    /// Only viewed (Some(true)) or only new (Some(false)) alerts.
    pub seen: Option<bool>,
    /// Only alerts the camera itself reported (Some(true), ONVIF), or only
    /// GAZE's own (Some(false)).
    pub by_camera: Option<bool>,
    /// Only these alerts (by id; empty = any): a face's or plate's alerts
    /// opened from Review faces & plates. No recordings then.
    pub events: HashSet<String>,
    pub limit: usize,
}

/// A known person or vehicle to look for.
#[derive(Debug, Clone)]
pub struct Who {
    pub name: String,
    pub plates: Vec<String>,
}

/// Was this known person or vehicle in the alert?
fn has_who(e: &Event, w: &Who) -> bool {
    e.faces.iter().any(|f| f.name.as_deref() == Some(w.name.as_str()))
        || e.plates.iter().any(|p| w.plates.iter().any(|k| crate::recog::plate_matches(k, p)))
        || e.notes.iter().any(|n| n == &format!("Recognized {}", w.name) || n.ends_with(&format!(" — {}", w.name)))
}

pub fn enc(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || "-_.".contains(c) { c.to_string() } else { format!("%{:02X}", c as u32) }).collect()
}

pub fn rec_url(cam: &str, name: &str) -> String {
    format!("media/{}/rec/{}", enc(cam), enc(name))
}

pub fn event_file_url(cam: &str, file: &str) -> String {
    format!("media/{}/events/{}", enc(cam), enc(file))
}

fn in_tod(t: DateTime<Local>, tod: Option<(NaiveTime, NaiveTime)>) -> bool {
    let Some((a, b)) = tod else { return true };
    let x = t.time();
    if a <= b { x >= a && x <= b } else { x >= a || x <= b }
}

/// Was an alert going on at some time of day inside `tod`? (Not only starting in it: an alert that
/// began a minute before the hour and went on into it is part of that hour.)
fn event_in_tod(start: DateTime<Local>, end: DateTime<Local>, tod: Option<(NaiveTime, NaiveTime)>) -> bool {
    let Some((a, _)) = tod else { return true };
    if in_tod(start, tod) || in_tod(end, tod) {
        return true;
    }
    // The window opens while the alert is on (that day or the next).
    [start.date_naive(), start.date_naive() + crate::clock::Duration::days(1)]
        .iter()
        .filter_map(|d| d.and_time(a).and_local_timezone(Local).earliest())
        .any(|w| w >= start && w <= end)
}

fn event_matches(e: &Event, types: &HashSet<String>) -> bool {
    if types.is_empty() {
        return true;
    }
    // Alerts where a face was seen or a number plate read.
    // A change on a parcel spot (or a watched area) is "Item left/taken".
    if (types.contains("face") && !e.faces.is_empty()) || (types.contains("plate") && !e.plates.is_empty()) || (types.contains("package") && !e.items.is_empty()) {
        return true;
    }
    if e.labels.is_empty() {
        return types.contains("motion");
    }
    e.labels.iter().any(|l| types.contains(&l.label) || (types.contains("other") && !FILTER_LABELS.contains(&l.label.as_str())))
}

/// Where to play footage at time `t` for a camera.
pub fn play_at(rt: &CameraRuntime, recs: &[Recording], e: Option<&Event>, t: DateTime<Local>) -> Option<Play> {
    if let Some(e) = e
        && let (Some(clip), Some(cs)) = (&e.clip, e.clip_start)
    {
        return Some(Play { url: event_file_url(&rt.cfg.id, clip), offset: 0.0, file_start: cs, kind: "clip", name: clip.clone() });
    }
    let r = recs.iter().find(|r| r.start <= t && t <= r.end + CDuration::seconds(2))?;
    let lead = if e.is_some() { 3.0 } else { 0.0 };
    Some(Play {
        url: rec_url(&rt.cfg.id, &r.name),
        offset: ((t - r.start).num_milliseconds() as f64 / 1000.0 - lead).max(0.0),
        file_start: r.start,
        kind: "recording",
        name: r.name.clone(),
    })
}

/// Sub-stream footage at an alert's start, 3 s before it as `play_at` does:
/// the light copy kept for the timeline (`tl`), else a continuous recording
/// of the sub stream. `play` is what the alert plays already: kept when it is
/// sub-stream footage itself. (`recs`: the local recordings, read only when
/// there is no light copy: footage in deep storage is not previewed.)
fn preview_at<'a>(rt: &CameraRuntime, tl: &[Recording], recs: impl FnOnce() -> &'a [Recording], e: &Event, play: Option<&Play>) -> Option<Play> {
    let t = e.start;
    let at = |r: &Recording, url: String| Play {
        url,
        offset: ((t - r.start).num_milliseconds() as f64 / 1000.0 - 3.0).max(0.0),
        file_start: r.start,
        kind: "recording",
        name: r.name.clone(),
    };
    let covers = |r: &&Recording| r.start <= t && t <= r.end + CDuration::seconds(2);
    if let Some(r) = tl.iter().find(covers) {
        return Some(at(r, format!("media/{}/tl/{}", enc(&rt.cfg.id), enc(&r.name))));
    }
    if play.is_some_and(|p| p.kind == "recording") {
        // (Already the continuous recording: if that is the sub stream, the preview is the same.)
        return None;
    }
    recs().iter().find(covers).filter(|r| recording_stream(rt, &r.name) == "sub").map(|r| at(r, rec_url(&rt.cfg.id, &r.name)))
}

/// A camera's continuous recordings, newest first. The newest file of a camera
/// that is recording right now is treated as running up to this moment (its
/// modification time lags behind while it is being written).
pub fn recordings(rt: &CameraRuntime) -> Vec<Recording> {
    let mut recs = storage::list_quick(&rt.dir);
    let live = rt.recorder.as_ref().is_some_and(|r| r.status().state == crate::recorder::RecState::Recording);
    if live && let Some(r) = recs.first_mut() {
        r.end = Local::now();
    }
    recs
}

/// The local recordings and those that moved to deep storage, newest first:
/// the list of recordings and the alerts that play from them find footage
/// wherever it is now.
pub fn recordings_all(rt: &CameraRuntime) -> Vec<Recording> {
    let mut recs = recordings(rt);
    recs.extend(storage::list_archived(&rt.dir));
    recs.sort_by(|a, b| b.start.cmp(&a.start).then(b.name.cmp(&a.name)));
    recs
}

/// The light sub-stream copy for the timeline (newest still growing).
pub fn timeline_recordings(rt: &CameraRuntime) -> Vec<Recording> {
    let mut recs = storage::list_quick(&storage::timeline_dir(&rt.dir));
    let live = rt.timeline_recorder.as_ref().is_some_and(|r| r.status().state == crate::recorder::RecState::Recording);
    if live && let Some(r) = recs.first_mut() {
        r.end = Local::now();
    }
    recs
}

/// Lists of alerts sent lately: which cameras the person may see, the list's mark, and each alert in it with a hash of
/// what was sent of it.
type Sent = (Option<Vec<String>>, String, HashMap<String, u64>);
static SENT: Mutex<VecDeque<Sent>> = Mutex::new(VecDeque::new());

/// The Alerts page asks for its list again every few seconds, and it is long: so only what is different from the one it
/// has (`mark`, from the answer before) is sent. `{"mark", "all": true, "items": [every alert]}` the first time and when
/// GAZE no longer knows that list; then `{"mark", "items": [new or changed], "gone": ["camera/id"]}`, or the mark alone.
pub fn changes<T: Serialize>(items: &[T], mark: &str, visible: &Option<Vec<String>>) -> Option<Vec<u8>> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut all = Vec::with_capacity(items.len());
    let mut whole = DefaultHasher::new();
    for i in items {
        let i = serde_json::to_value(i).ok()?;
        let (Some(camera), Some(id)) = (i["camera"].as_str(), i["event"]["id"].as_str().or(i["name"].as_str())) else { continue };
        let (key, text) = (format!("{camera}/{id}"), i.to_string());
        let mut h = DefaultHasher::new();
        text.hash(&mut h);
        (&key, h.finish()).hash(&mut whole);
        all.push((key, h.finish(), text));
    }
    let now = format!("{:016x}", whole.finish());
    let mut sent = SENT.locked();
    // (Only against a list of the same cameras: another one's alerts are not to be told, not even that they are gone.)
    let before = sent.iter().position(|(v, m, _)| m == mark && v == visible).and_then(|n| sent.remove(n));
    let list = |of: &mut dyn Iterator<Item = &str>| of.collect::<Vec<_>>().join(",");
    let body = match &before {
        Some(_) if mark == now => format!(r#"{{"mark":"{now}"}}"#),
        Some((_, _, had)) => {
            let new = list(&mut all.iter().filter(|(k, h, _)| had.get(k) != Some(h)).map(|(_, _, t)| t.as_str()));
            let have: HashSet<&String> = all.iter().map(|(k, _, _)| k).collect();
            let gone: Vec<&String> = had.keys().filter(|k| !have.contains(k)).collect();
            format!(r#"{{"mark":"{now}","items":[{new}],"gone":{}}}"#, serde_json::to_string(&gone).ok()?)
        }
        None => format!(r#"{{"mark":"{now}","all":true,"items":[{}]}}"#, list(&mut all.iter().map(|(_, _, t)| t.as_str()))),
    };
    // Both are kept: another page may still have the one before.
    sent.extend(before.filter(|b| b.1 != now));
    sent.retain(|(v, m, _)| !(*m == now && v == visible));
    sent.push_back((visible.clone(), now, all.into_iter().map(|(k, h, _)| (k, h)).collect()));
    while sent.len() > 16 {
        sent.pop_front();
    }
    Some(body.into_bytes())
}

pub fn search(mgr: &Manager, q: &Query) -> Vec<Item> {
    let mut items = Vec::new();
    let cfg = mgr.config();
    let backup = crate::cloud::place(&cfg.cloud);
    for rt in mgr.cameras() {
        if !q.cameras.is_empty() && !q.cameras.contains(&rt.cfg.id) {
            continue;
        }
        let id = &rt.cfg.id;
        // The camera's recordings: read only if needed (listing recordings,
        // or an alert without its own clip to play).
        // What is in the backup (only with one set up; read again only when it changed).
        let backed = backup.as_ref().map(|place| crate::backup::there(&cfg.camera_dir(&rt.cfg), place));
        let recs_cell: std::cell::OnceCell<Vec<Recording>> = std::cell::OnceCell::new();
        let recs = || recs_cell.get_or_init(|| recordings_all(&rt));
        let tl_cell: std::cell::OnceCell<Vec<Recording>> = std::cell::OnceCell::new();
        let tl = || tl_cell.get_or_init(|| timeline_recordings(&rt));
        let local_cell: std::cell::OnceCell<Vec<Recording>> = std::cell::OnceCell::new();
        let local = || local_cell.get_or_init(|| recordings(&rt)).as_slice();
        // Looking for someone only finds alerts.
        if q.who.is_none() && q.events.is_empty() && (q.types.is_empty() || q.types.contains("recording")) {
            for r in recs().iter().filter(|r| r.end >= q.from && r.start <= q.to && in_tod(r.start, q.tod)) {
                items.push(Item {
                    kind: "recording",
                    camera: id.clone(),
                    camera_name: rt.cfg.name.clone(),
                    start: r.start,
                    end: r.end,
                    size: Some(r.size),
                    name: Some(r.name.clone()),
                    event: None,
                    thumb: Some(format!("media/{}/thumb/{}", enc(id), enc(&r.name))),
                    play: Some(Play { url: rec_url(id, &r.name), offset: 0.0, file_start: r.start, kind: "recording", name: r.name.clone() }),
                    download: Some(format!("{}?download=1", rec_url(id, &r.name))),
                    pending: false,
                    seen: true,
                    backed_up: false,
                    preview: None,
                });
            }
        }
        for e in rt.events.between(q.from, q.to) {
            if !q.events.is_empty() && !q.events.contains(&e.id) {
                continue;
            }
            if !event_in_tod(e.start, e.end, q.tod) || !event_matches(&e, &q.types) {
                continue;
            }
            if let Some(want) = q.seen
                && mgr.seen.is_seen(&e.id, e.start) != want
            {
                continue;
            }
            if q.by_camera.is_some_and(|want| e.by_camera() != want) {
                continue;
            }
            if let Some(w) = &q.who
                && !has_who(&e, w)
            {
                continue;
            }
            let play = if e.clip.is_some() && e.clip_start.is_some() { play_at(&rt, &[], Some(&e), e.start) } else { play_at(&rt, recs(), Some(&e), e.start) };
            let preview = preview_at(&rt, tl(), local, &e, play.as_ref());
            // Its full-quality clip is still to come (saved a few seconds
            // after the activity stops); meanwhile it plays from the
            // continuous recording, if there is one.
            let pending = e.clip.is_none() && rt.cfg.record_mode.event_clips() && (Local::now() - e.end).num_seconds() < 180;
            // (Not read from the disk per alert: that made the list slow.)
            let size = None;
            items.push(Item {
                kind: "event",
                camera: id.clone(),
                camera_name: rt.cfg.name.clone(),
                start: e.start,
                end: e.end,
                size,
                name: None,
                thumb: e.thumb.as_ref().map(|t| {
                    // The picture can be replaced by a better one while the
                    // alert is in progress: versioned by when it was taken
                    // (no disk read per alert).
                    let v = e.thumb_at.map(|x| x.timestamp_millis()).unwrap_or(0);
                    format!("{}?v={v}", event_file_url(id, t))
                }),
                download: e.clip.as_ref().map(|c| format!("{}?download=1", event_file_url(id, c))),
                play,
                pending,
                seen: mgr.seen.is_seen(&e.id, e.start),
                backed_up: backed.as_ref().is_some_and(|b| crate::backup::has_alert(b, &e.id)),
                preview,
                // (Without the picture's numbers for description search: ten times the rest, and the page has no use for them.)
                event: Some(Event { meaning: e.meaning.map(|m| crate::events::Meaning { text: m.text, ..Default::default() }), ..e }),
            });
        }
    }
    items.sort_by_key(|x| std::cmp::Reverse(x.start));
    items.truncate(q.limit);
    items
}

#[derive(Debug, Clone, Serialize)]
pub struct Segment {
    pub start: DateTime<Local>,
    pub end: DateTime<Local>,
    pub url: String,
    pub name: String,
    /// "recording" (as recorded), "sub" (light copy for the timeline) or "clip".
    pub kind: &'static str,
    /// Which camera stream it is: "main" (full quality) or "sub".
    pub stream: &'static str,
    /// It has moved to deep storage (not on the local disk any more).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub archived: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct CameraTimeline {
    pub camera: String,
    pub name: String,
    pub segments: Vec<Segment>,
    pub events: Vec<Event>,
    /// Its oldest footage is being deleted to make room on the disk.
    pub pruning: bool,
    /// Deep storage is still being listed for the first time: the page asks again in a few seconds.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub deep_loading: bool,
    /// Set when only what ended after this time (ms) is listed (asked with `since`): the page puts it with what it has.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<i64>,
    /// The server's clock when this was listed (ms): the page's next `since`
    /// is counted from it, not from the browser's clock (a browser a few
    /// minutes fast asked for "what's new" too late and missed new footage).
    pub now: i64,
    /// Some recordings' streams were guessed (their picture size not read
    /// yet): the page asks for the whole timeline again shortly, as what it
    /// already has isn't sent again with a `since`.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub settling: bool,
    /// The camera's learned states changing in the window (always sent
    /// whole: a few lines), drawn as coloured marks on its line.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub states: Vec<StateMark>,
}

/// A learned state changing, for the timeline: which state, from what to
/// what, and the colour the page gives that label (its place in the list).
#[derive(Debug, Clone, Serialize)]
pub struct StateMark {
    pub at: DateTime<Local>,
    pub id: String,
    pub name: String,
    pub from: Option<String>,
    pub to: String,
    pub colour: Option<usize>,
    pub from_colour: Option<usize>,
    /// Seconds between the state's looks: it changed up to this long
    /// before the change was confirmed (the page plays from before then).
    pub every: u32,
}

/// A camera's learned-state changes between `from` and `to`, oldest first.
pub fn state_marks(store: &crate::states::StateStore, camera: &str, from: DateTime<Local>, to: DateTime<Local>) -> Vec<StateMark> {
    let mut out: Vec<StateMark> = store
        .all()
        .into_iter()
        .filter(|s| s.camera == camera)
        .flat_map(|s| {
            store.history(&s.id).into_iter().filter(|c| c.at >= from && c.at <= to).map(move |c| StateMark {
                at: c.at,
                id: s.id.clone(),
                name: s.name.clone(),
                colour: s.labels.iter().position(|l| l.name == c.to),
                from_colour: c.from.as_ref().and_then(|f| s.labels.iter().position(|l| l.name == *f)),
                from: c.from,
                to: c.to,
                every: s.interval_secs,
            })
        })
        .collect();
    out.sort_by_key(|m| m.at);
    out
}

pub fn timeline(mgr: &Manager, cameras: &[String], from: DateTime<Local>, to: DateTime<Local>) -> Vec<CameraTimeline> {
    let mut out = Vec::new();
    let cfg = mgr.config();
    for rt in mgr.cameras() {
        if !cameras.is_empty() && !cameras.contains(&rt.cfg.id) {
            continue;
        }
        let id = &rt.cfg.id;
        // Footage that moved to deep storage: still on the timeline (marked),
        // and found there when played.
        let plan = cfg.cameras.iter().find(|c| c.id == *id).and_then(|c| cfg.archive_for(c));
        storage::set_archive(&rt.dir, plan.as_ref().map(|p| p.dest.clone()));
        let archived: Vec<Recording> = if plan.is_some() { storage::list_archived(&rt.dir).into_iter().filter(|r| r.end >= from && r.start <= to).collect() } else { Vec::new() };
        let in_view: Vec<Recording> = recordings(&rt).into_iter().filter(|r| r.end >= from && r.start <= to).collect();
        // (The newest is still being written: no header yet.)
        let names: Vec<String> = in_view.iter().skip(1).map(|r| r.name.clone()).collect();
        // Picture sizes not known yet are read in the background (one
        // folder at a time): the timeline answers at once, with the
        // stream recorded now for those, corrected on its next refresh.
        // (Read before answering, the first look at a NAS took 25 s.)
        let mut settling = unknown_heights(&rt.dir, &names);
        prefetch_heights_soon(&rt.dir, names);
        let stream_of = |name: &str| recording_stream(&rt, name);
        let mut segments: Vec<Segment> = in_view
            .into_iter()
            .map(|r| Segment { start: r.start, end: r.end, url: rec_url(id, &r.name), stream: stream_of(&r.name), name: r.name, kind: "recording", archived: false })
            .collect();
        if let Some(p) = &plan {
            let dest = p.dest.clone();
            let names: Vec<String> = archived.iter().map(|r| r.name.clone()).collect();
            settling |= unknown_heights(&dest, &names);
            prefetch_heights_soon(&dest, names);
            segments.extend(archived.into_iter().map(|r| Segment {
                start: r.start,
                end: r.end,
                url: rec_url(id, &r.name),
                stream: recording_stream_in(&rt, &dest, &r.name),
                name: r.name,
                kind: "recording",
                archived: true,
            }));
        }
        segments.extend(timeline_recordings(&rt).into_iter().filter(|r| r.end >= from && r.start <= to).map(|r| Segment {
            start: r.start,
            end: r.end,
            url: format!("media/{}/tl/{}", enc(id), enc(&r.name)),
            name: r.name,
            kind: "sub",
            stream: "sub",
            archived: false,
        }));
        let events = rt.events.between(from, to);
        // (One listing of the folder, not a check per clip.)
        let have = storage::names_in_quick(rt.events.dir());
        for e in &events {
            if let (Some(clip), Some(cs)) = (&e.clip, e.clip_start)
                && have.contains(clip)
            {
                let end = e.end + CDuration::seconds(rt.cfg.detect.post_seconds as i64);
                segments.push(Segment { start: cs, end, url: event_file_url(id, clip), name: clip.clone(), kind: "clip", stream: "main", archived: false });
            }
        }
        segments.sort_by_key(|s| s.start);
        true_ends(&mut segments, |s| crate::hls::known_seconds(&segment_path(&rt.dir, s)));
        out.push(CameraTimeline {
            camera: id.clone(),
            name: rt.cfg.name.clone(),
            segments,
            events,
            pruning: crate::storage::pruning(&rt.dir),
            deep_loading: plan.is_some() && crate::storage::deep_loading(&rt.dir),
            since: None,
            now: Local::now().timestamp_millis(),
            settling,
            states: state_marks(&mgr.states, id, from, to),
        });
    }
    out
}

/// One day of the Recordings calendar: is there HD (main-stream) footage, sub-stream footage, and how many alerts.
#[derive(Debug, Clone, Default, PartialEq, Serialize, serde::Deserialize)]
pub struct CalendarDay {
    /// The day (YYYY-MM-DD, this computer's time).
    pub day: String,
    /// HD recorded full-time on this day (`HdDay::full_time`): HD kept only around alerts doesn't count.
    pub main: bool,
    pub sub: bool,
    pub alerts: usize,
}

/// The calendar's days between `from` and `to` (only days with something): from the folder lists
/// already kept (`storage::list_quick`, deep storage's index) and the picture sizes already known,
/// so it never waits for the drive. Cameras as for `timeline` (empty: all). The second value: some files' picture
/// sizes (HD or sub-stream) aren't known yet — they're read in the background, and the page asks again shortly.
pub fn calendar(mgr: &Manager, cameras: &[String], from: DateTime<Local>, to: DateTime<Local>) -> (Vec<CalendarDay>, bool) {
    let mut settling = false;
    let mut days: std::collections::BTreeMap<crate::clock::NaiveDate, CalendarDay> = std::collections::BTreeMap::new();
    let (first, last) = (from.date_naive(), to.date_naive());
    let mark_day = |days: &mut std::collections::BTreeMap<crate::clock::NaiveDate, CalendarDay>, d: crate::clock::NaiveDate, f: fn(&mut CalendarDay)| {
        f(days.entry(d).or_insert_with(|| CalendarDay { day: d.format("%Y-%m-%d").to_string(), ..Default::default() }));
    };
    for rt in mgr.cameras() {
        if !cameras.is_empty() && !cameras.contains(&rt.cfg.id) {
            continue;
        }
        // (Which stream: told by the picture size already known; deep storage's files by their own folder.)
        let deep = storage::archive_of(&rt.dir);
        let local = recordings(&rt).into_iter().map(|r| (r, rt.dir.clone()));
        let moved = deep.iter().flat_map(|d| storage::list_archived(&rt.dir).into_iter().map(move |r| (r, d.clone())));
        let mut names: std::collections::HashMap<PathBuf, Vec<String>> = std::collections::HashMap::new();
        // HD counts on a day only where it was recorded full-time (`full_time_hd`), not just around alerts.
        let mut hd: std::collections::BTreeMap<crate::clock::NaiveDate, HdDay> = std::collections::BTreeMap::new();
        for (r, dir) in local.chain(moved).filter(|(r, _)| r.end >= from && r.start <= to) {
            if recording_stream_in(&rt, &dir, &r.name) == "main" {
                for (d, a, b) in day_parts(r.start, r.end, first, last) {
                    let h = hd.entry(d).or_default();
                    h.main += (b - a).num_seconds().max(0);
                    h.first = Some(h.first.map_or(a, |f| f.min(a)));
                    h.last = Some(h.last.map_or(b, |l| l.max(b)));
                }
            } else {
                for d in days_of(r.start, r.end, first, last) {
                    mark_day(&mut days, d, |x| x.sub = true);
                }
                for (d, a, b) in day_parts(r.start, r.end, first, last) {
                    hd.entry(d).or_default().sub += (b - a).num_seconds().max(0);
                }
            }
            names.entry(dir).or_default().push(r.name);
        }
        for (dir, mut n) in names {
            // (The newest is still being written: no header yet.)
            if dir == rt.dir {
                n.retain(|x| recordings(&rt).first().is_none_or(|f| f.name != *x));
            }
            if unknown_heights(&dir, &n) {
                settling = true;
                prefetch_heights_soon(&dir, n);
            }
        }
        for r in timeline_recordings(&rt).into_iter().filter(|r| r.end >= from && r.start <= to) {
            for d in days_of(r.start, r.end, first, last) {
                mark_day(&mut days, d, |x| x.sub = true);
            }
            for (d, a, b) in day_parts(r.start, r.end, first, last) {
                hd.entry(d).or_default().sub += (b - a).num_seconds().max(0);
            }
        }
        for (d, h) in hd {
            if h.full_time() {
                mark_day(&mut days, d, |x| x.main = true);
            }
        }
        for e in rt.events.between(from, to) {
            for d in days_of(e.start, e.start, first, last) {
                mark_day(&mut days, d, |x| x.alerts += 1);
            }
        }
    }
    (days.into_values().collect(), settling)
}

/// One camera's day of recordings, for the calendar's HD mark: seconds of HD and of sub-stream footage,
/// and when that day's HD began and ended.
#[derive(Default)]
struct HdDay {
    main: i64,
    sub: i64,
    first: Option<DateTime<Local>>,
    last: Option<DateTime<Local>>,
}

impl HdDay {
    /// HD recorded full-time that day, not only around alerts: it fills at least half the stretch from its first
    /// to its last minute, and is either an hour or more, or at least half as long as the day's sub-stream footage
    /// (so the first half hour of today counts, and one alert's clip on its own does not).
    fn full_time(&self) -> bool {
        let (Some(a), Some(b)) = (self.first, self.last) else { return false };
        let span = (b - a).num_seconds().max(1);
        self.main * 2 >= span && (self.main >= 3600 || (self.sub > 0 && self.main * 2 >= self.sub))
    }
}

/// `a`..`b` cut at midnights (this computer's time): each day it touches within `first`..=`last`, with the part on that day.
fn day_parts(
    a: DateTime<Local>,
    b: DateTime<Local>,
    first: crate::clock::NaiveDate,
    last: crate::clock::NaiveDate,
) -> Vec<(crate::clock::NaiveDate, DateTime<Local>, DateTime<Local>)> {
    let midnight = |d: crate::clock::NaiveDate| d.and_hms_opt(0, 0, 0).and_then(|t| t.and_local_timezone(Local).earliest());
    days_of(a, b, first, last)
        .into_iter()
        .filter_map(|d| {
            let start = midnight(d).map_or(a, |m| m.max(a));
            let end = d.succ_opt().and_then(midnight).map_or(b, |m| m.min(b));
            (end > start).then_some((d, start, end))
        })
        .collect()
}

/// The days (this computer's time) that `a`..`b` touches, kept within `first`..=`last`: a recording
/// that runs past midnight counts on both days.
fn days_of(a: DateTime<Local>, b: DateTime<Local>, first: crate::clock::NaiveDate, last: crate::clock::NaiveDate) -> Vec<crate::clock::NaiveDate> {
    let (mut d, end) = (a.date_naive().max(first), b.max(a).date_naive().min(last));
    let mut out = Vec::new();
    while d <= end {
        out.push(d);
        let Some(n) = d.succ_opt() else { break };
        d = n;
    }
    out
}

/// A recording's end on the timeline. The listing's end is the file's
/// modified time, which can be far too late (a file copied or moved without
/// its time, e.g. to deep storage before 1.7.35): the timeline then showed
/// footage where there was none, and the page fell back to loading whole
/// files to find it (hundreds of MB). So a recording ends no later than the
/// next one of the same kind and stream starts, nor later than its length
/// from the index (`known`: seconds, when already known without a disk read).
/// Alert clips overlap by design and are left as they are.
pub fn true_ends(segs: &mut [Segment], known: impl Fn(&Segment) -> Option<f64>) {
    for i in 0..segs.len() {
        if segs[i].kind == "clip" {
            continue;
        }
        let (kind, stream, start) = (segs[i].kind, segs[i].stream, segs[i].start);
        let mut end = segs[i].end;
        if let Some(next) = segs[i + 1..].iter().find(|s| s.kind == kind && s.stream == stream && s.start > start) {
            end = end.min(next.start);
        }
        if let Some(secs) = known(&segs[i]).filter(|s| *s > 0.0) {
            // (A second of slack: the index counts whole pieces.)
            end = end.min(start + CDuration::milliseconds(((secs + 1.0) * 1000.0) as i64));
        }
        segs[i].end = end.max(start);
    }
}

/// Where a timeline segment's file is: in the camera's folder, in its
/// timeline-copy folder, or, once it has moved there, in deep storage. (The
/// continuous player used to look only in the camera's own folder, so footage
/// in deep storage gave an empty playlist and never played.)
pub fn segment_path(camera_dir: &std::path::Path, s: &Segment) -> PathBuf {
    let dir = if s.kind == "sub" { storage::timeline_dir(camera_dir) } else { camera_dir.to_path_buf() };
    if s.archived
        && let Some(deep) = storage::archive_of(&dir)
    {
        return deep.join(&s.name);
    }
    dir.join(&s.name)
}

/// Which footage an export is cut from (the user chooses in the page).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExportQuality {
    /// The main stream (HD): 24/7 recordings, and full-quality alert clips
    /// where there are none.
    Main,
    /// The sub-stream: its 24/7 recordings or the timeline's sub-stream copy.
    Sub,
    /// HD wherever there is any, the sub-stream filling the gaps.
    #[default]
    Mixed,
}

impl ExportQuality {
    pub fn parse(s: &str) -> Self {
        match s {
            "main" | "hd" => Self::Main,
            "sub" => Self::Sub,
            _ => Self::Mixed,
        }
    }
}

/// A piece of one file in an export.
#[derive(Debug, Clone)]
struct Piece {
    path: PathBuf,
    /// When the file starts.
    file_start: DateTime<Local>,
    from: DateTime<Local>,
    to: DateTime<Local>,
    main: bool,
}

/// What an export is made of: pieces of files, (path, seconds in, seconds
/// out) in time order, and whether they mix the two streams (different
/// picture sizes, so they can't simply be joined: `ffmpeg::export_mixed`).
#[derive(Debug, Default)]
pub struct ExportPlan {
    pub parts: Vec<(PathBuf, f64, f64)>,
    /// When each part begins.
    pub starts: Vec<DateTime<Local>>,
    pub mixed: bool,
    /// A main-stream file in it (its picture size is the export's when mixed).
    pub hd_file: Option<PathBuf>,
}

/// One source's files in time order, each only adding the time not already
/// covered (back-to-back alert clips overlap: each has its pre-event buffer).
fn cover(mut list: Vec<Piece>, from: DateTime<Local>, to: DateTime<Local>) -> Vec<Piece> {
    list.sort_by_key(|p| p.from);
    let mut out = Vec::new();
    let mut covered = from;
    for mut p in list {
        p.from = p.from.max(covered).max(from);
        p.to = p.to.min(to);
        if p.to > p.from {
            covered = p.to;
            out.push(p);
        }
    }
    out
}

/// `base`, with `extra` filling the times `base` doesn't cover (both in time
/// order, without overlaps).
fn fill(base: Vec<Piece>, extra: Vec<Piece>) -> Vec<Piece> {
    let mut out = base.clone();
    let mut j = 0;
    for e in extra {
        while j < base.len() && base[j].to <= e.from {
            j += 1;
        }
        let mut at = e.from;
        for b in base[j..].iter().take_while(|b| b.from < e.to) {
            if b.from > at {
                out.push(Piece { from: at, to: b.from, ..e.clone() });
            }
            at = at.max(b.to);
        }
        if at < e.to {
            out.push(Piece { from: at, ..e });
        }
    }
    out.sort_by_key(|p| p.from);
    out
}

/// Pieces of files covering `[from, to)` in the chosen quality.
pub fn export_plan(rt: &Arc<CameraRuntime>, from: DateTime<Local>, to: DateTime<Local>, quality: ExportQuality) -> ExportPlan {
    // A folder's recordings and those that moved from it to deep storage.
    let files = |dir: &std::path::Path| -> Vec<(Recording, PathBuf)> {
        storage::list(dir)
            .into_iter()
            .map(|r| (r, dir.to_path_buf()))
            .chain(storage::archive_of(dir).into_iter().flat_map(|d| storage::list(&d).into_iter().map(move |r| (r, d.clone()))))
            .filter(|(r, _)| r.end > from && r.start < to)
            .collect()
    };
    let piece = |r: &Recording, d: &std::path::Path, main: bool| Piece { path: d.join(&r.name), file_start: r.start, from: r.start, to: r.end, main };
    let (mut main, mut sub) = (Vec::new(), Vec::new());
    let recs = files(&rt.dir);
    // The picture sizes that tell the streams apart, read now if not known
    // (as the timeline does, so both agree).
    let mut by_dir: std::collections::HashMap<PathBuf, Vec<String>> = std::collections::HashMap::new();
    for (r, d) in &recs {
        by_dir.entry(d.clone()).or_default().push(r.name.clone());
    }
    for (d, names) in by_dir {
        prefetch_heights(&d, &names);
    }
    for (r, d) in recs {
        // (A recording's stream is told by its picture size: the recording
        // mode may have changed since.)
        let is_main = recording_stream_in(rt, &d, &r.name) == "main";
        if is_main { &mut main } else { &mut sub }.push(piece(&r, &d, is_main));
    }
    if quality != ExportQuality::Main {
        for (r, d) in files(&storage::timeline_dir(&rt.dir)) {
            sub.push(piece(&r, &d, false));
        }
    }
    let mut clips = Vec::new();
    if quality != ExportQuality::Sub {
        let post = crate::clock::Duration::seconds(rt.cfg.detect.post_seconds as i64 + 2);
        for e in rt.events.between(from, to) {
            let (Some(clip), Some(cs)) = (e.clip.clone(), e.clip_start) else { continue };
            let p = rt.events.dir().join(clip);
            if p.exists() {
                clips.push(Piece { path: p, file_start: cs, from: cs, to: e.end + post, main: true });
            }
        }
    }
    let hd = || fill(cover(main.clone(), from, to), cover(clips.clone(), from, to));
    let pieces = match quality {
        ExportQuality::Main => hd(),
        ExportQuality::Sub => cover(sub.clone(), from, to),
        ExportQuality::Mixed => fill(hd(), cover(sub.clone(), from, to)),
    };
    let secs = |a: DateTime<Local>, b: DateTime<Local>| (b - a).num_milliseconds() as f64 / 1000.0;
    let parts: Vec<_> = pieces.iter().map(|p| ((p.path.clone(), secs(p.file_start, p.from).max(0.0), secs(p.file_start, p.to)), p.from)).filter(|p| p.0.2 > p.0.1).collect();
    ExportPlan {
        mixed: pieces.iter().any(|p| p.main) && pieces.iter().any(|p| !p.main),
        hd_file: pieces.iter().find(|p| p.main).map(|p| p.path.clone()),
        starts: parts.iter().map(|p| p.1).collect(),
        parts: parts.into_iter().map(|p| p.0).collect(),
    }
}

/// HD where there is any (no mixing of picture sizes: those pieces that
/// can be joined as they are), for the Evidence Locker and alert videos.
pub fn export_best(rt: &Arc<CameraRuntime>, from: DateTime<Local>, to: DateTime<Local>) -> ExportPlan {
    let hd = export_plan(rt, from, to, ExportQuality::Main);
    if hd.parts.is_empty() { export_plan(rt, from, to, ExportQuality::Sub) } else { hd }
}

/// New (not yet viewed) alerts in the last week. Plain motion (nothing
/// recognised) isn't counted: it's there to look up, not to review.
/// Alerts of the last week not viewed yet, of these cameras (None: all).
pub fn unseen_count(mgr: &Manager, cameras: Option<&[String]>) -> usize {
    let from = Local::now() - CDuration::days(7);
    mgr.cameras()
        .iter()
        .filter(|rt| cameras.is_none_or(|c| c.contains(&rt.cfg.id)))
        .flat_map(|rt| rt.events.between(from, Local::now()))
        .filter(|e| !e.labels.is_empty())
        .filter(|e| !mgr.seen.is_seen(&e.id, e.start))
        .count()
}

/// Which stream a recording is ("main" or "sub"): told by its picture size
/// (the recording mode may have changed since); a file still being written
/// (no header yet) by the size of the stream recorded now, so it's told
/// apart the same way as the files before it (a camera with one small
/// stream: "sub" for all of them, not "main" for the newest).
pub fn recording_stream(rt: &CameraRuntime, name: &str) -> &'static str {
    recording_stream_in(rt, &rt.dir, name)
}

/// The same for a recording in another folder (deep storage).
pub fn recording_stream_in(rt: &CameraRuntime, dir: &std::path::Path, name: &str) -> &'static str {
    let rec_sub = rt.cfg.record_mode.continuous_stream() == Some(true);
    let now_stream = if rec_sub { "sub" } else { "main" };
    let h = |r: &crate::relay::Relay| r.info().and_then(|i| i.height);
    let (main_h, sub_h) = (h(&rt.relay_main), h(&rt.relay_sub));
    let file_h = mp4_height_cached(&dir.join(name)).or_else(|| if dir == rt.dir.as_path() { if rec_sub { sub_h } else { main_h } } else { None });
    match file_h {
        Some(fh) => match (main_h, sub_h) {
            (Some(m), Some(s)) if s < m => {
                if fh * 2 <= s + m {
                    "sub"
                } else {
                    "main"
                }
            }
            _ => {
                if fh <= 576 {
                    "sub"
                } else {
                    "main"
                }
            }
        },
        None => now_stream,
    }
}

// ---------- picture heights of recordings (main or sub-stream) ----------
//
// Told by reading each file's header. On a network drive (NAS) each read is
// a trip to the NAS, and the timeline needs every file in view: so they're
// read many at a time, and remembered on this computer (nvr-data/heights),
// so each file is only ever read once.

static HEIGHTS: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<PathBuf, u32>>> = std::sync::LazyLock::new(Default::default);
static HEIGHT_DIRS: std::sync::LazyLock<std::sync::Mutex<HashSet<PathBuf>>> = std::sync::LazyLock::new(Default::default);
static HEIGHT_STORE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

pub fn init(data_dir: &std::path::Path) {
    let _ = HEIGHT_STORE.set(data_dir.join("heights"));
}

fn heights_file(dir: &std::path::Path) -> Option<PathBuf> {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    dir.hash(&mut h);
    Some(HEIGHT_STORE.get()?.join(format!("{:016x}.json", h.finish())))
}

/// Make sure the heights of these files in `dir` are known (read now, many
/// at a time, if not remembered).
fn prefetch_heights(dir: &std::path::Path, names: &[String]) {
    // Remembered from before (once per folder).
    load_remembered_heights(dir);
    let missing: Vec<PathBuf> = {
        let c = HEIGHTS.locked();
        names.iter().map(|n| dir.join(n)).filter(|p| !c.contains_key(p)).collect()
    };
    if missing.is_empty() {
        return;
    }
    // (A few at a time for the whole server: see load::disk_slot.)
    let found: Vec<(PathBuf, u32)> = std::thread::scope(|sc| {
        let per = missing.len().div_ceil(crate::load::DISK_READERS).max(1);
        let hs: Vec<_> = missing
            .chunks(per)
            .map(|ch| {
                sc.spawn(move || {
                    ch.iter()
                        .filter_map(|p| {
                            let _t = crate::load::disk_slot();
                            mp4_height(p).map(|h| (p.clone(), h))
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        hs.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
    });
    if found.is_empty() {
        return;
    }
    let keep: std::collections::HashMap<String, u32> = {
        let mut c = HEIGHTS.locked();
        for (p, h) in found {
            c.insert(p, h);
        }
        // What's remembered for this folder: the files still there.
        names.iter().filter_map(|n| c.get(&dir.join(n)).map(|h| (n.clone(), *h))).collect()
    };
    if let Some(f) = heights_file(dir) {
        let _ = std::fs::create_dir_all(f.parent().unwrap());
        // Older entries for files out of view are kept too.
        let mut all: std::collections::HashMap<String, u32> = std::fs::read_to_string(&f).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        all.extend(keep);
        // Files deleted since (old footage): forgotten.
        all.retain(|n, _| storage::parse_start(n).is_some_and(|t| Local::now() - t < CDuration::days(400)));
        if let Ok(t) = serde_json::to_string(&all) {
            let _ = crate::sync::write(&f, t);
        }
    }
}

/// Are some of these files' picture sizes not known yet? (Their stream is
/// guessed until they are: see `recording_stream_in`.) Remembered sizes are
/// loaded first, as `prefetch_heights_soon` does.
fn unknown_heights(dir: &std::path::Path, names: &[String]) -> bool {
    load_remembered_heights(dir);
    let c = HEIGHTS.locked();
    names.iter().any(|n| !c.contains_key(&dir.join(n)))
}

/// The picture sizes remembered for a folder (once per folder).
fn load_remembered_heights(dir: &std::path::Path) {
    if HEIGHT_DIRS.locked().insert(dir.to_path_buf())
        && let Some(f) = heights_file(dir)
        && let Ok(t) = std::fs::read_to_string(&f)
        && let Ok(m) = serde_json::from_str::<std::collections::HashMap<String, u32>>(&t)
    {
        let mut c = HEIGHTS.locked();
        for (n, h) in m {
            c.insert(dir.join(n), h);
        }
    }
}

fn prefetch_heights_soon(dir: &std::path::Path, names: Vec<String>) {
    static BUSY: std::sync::LazyLock<std::sync::Mutex<HashSet<PathBuf>>> = std::sync::LazyLock::new(Default::default);
    // Remembered ones first (instant), so most are known straight away.
    load_remembered_heights(dir);
    let any = {
        let c = HEIGHTS.locked();
        names.iter().any(|n| !c.contains_key(&dir.join(n)))
    };
    if !any || !BUSY.locked().insert(dir.to_path_buf()) {
        return;
    }
    let d = dir.to_path_buf();
    std::thread::spawn(move || {
        prefetch_heights(&d, &names);
        BUSY.locked().remove(&d);
    });
}

/// The picture heights of these recordings, read where not yet known (and
/// remembered): for the data use per stream (`storage::camera_usage`).
pub fn heights_of(dir: &std::path::Path, names: &[String]) -> Vec<Option<u32>> {
    prefetch_heights(dir, names);
    names.iter().map(|n| mp4_height_cached(&dir.join(n))).collect()
}

/// Known picture height of a recording (never read here: see above).
fn mp4_height_cached(path: &std::path::Path) -> Option<u32> {
    HEIGHTS.locked().get(path).copied()
}

/// Picture height of an MP4 file from its `moov` box (wherever it is).
pub fn mp4_height(path: &std::path::Path) -> Option<u32> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let mut pos = 0u64;
    while pos + 8 <= len {
        f.seek(SeekFrom::Start(pos)).ok()?;
        let mut h = [0u8; 16];
        f.read_exact(&mut h[..8]).ok()?;
        let mut size = u32::from_be_bytes(h[0..4].try_into().ok()?) as u64;
        let mut hdr = 8u64;
        if size == 1 {
            f.read_exact(&mut h[8..16]).ok()?;
            size = u64::from_be_bytes(h[8..16].try_into().ok()?);
            hdr = 16;
        } else if size == 0 {
            size = len - pos;
        }
        if size < hdr {
            return None;
        }
        if &h[4..8] == b"moov" {
            let n = (size - hdr).min(64 << 20) as usize;
            let mut buf = vec![0; n];
            f.read_exact(&mut buf).ok()?;
            return tkhd_height(&buf);
        }
        pos += size;
    }
    None
}

/// The first track with a picture: its height (`tkhd` ends with width and
/// height as 16.16 numbers).
fn tkhd_height(b: &[u8]) -> Option<u32> {
    let mut i = 0;
    while i + 8 <= b.len() {
        let size = u32::from_be_bytes(b[i..i + 4].try_into().ok()?) as usize;
        if size < 8 || i + size > b.len() {
            return None;
        }
        let body = &b[i + 8..i + size];
        match &b[i + 4..i + 8] {
            b"trak" => {
                if let Some(h) = tkhd_height(body) {
                    return Some(h);
                }
            }
            b"tkhd" if body.len() >= 8 => {
                let h = u32::from_be_bytes(body[body.len() - 4..].try_into().ok()?) >> 16;
                if h > 0 {
                    return Some(h);
                }
            }
            _ => {}
        }
        i += size;
    }
    None
}

#[cfg(test)]
mod mp4_tests {
    #[test]
    fn reads_picture_height_from_the_header() {
        // moov > trak > tkhd, with width 1280 and height 720 at the end.
        let mut tkhd = vec![0u8; 84];
        tkhd[76..80].copy_from_slice(&(1280u32 << 16).to_be_bytes());
        tkhd[80..84].copy_from_slice(&(720u32 << 16).to_be_bytes());
        let bx = |t: &[u8], body: &[u8]| [&((body.len() + 8) as u32).to_be_bytes()[..], t, body].concat();
        let file = [bx(b"ftyp", &[0; 8]), bx(b"mdat", &[1; 32]), bx(b"moov", &bx(b"trak", &bx(b"tkhd", &tkhd)))].concat();
        let p = std::env::temp_dir().join(format!("gaze-mp4-{}.mp4", std::process::id()));
        std::fs::write(&p, file).unwrap();
        assert_eq!(super::mp4_height(&p), Some(720));
        let _ = std::fs::remove_file(&p);
    }
}

/// Space a camera's footage takes, by kind (bytes).
#[derive(Debug, Default, Clone, Serialize)]
pub struct SpaceUse {
    pub camera: String,
    pub name: String,
    /// 24/7 (and other) recordings of the main stream.
    pub main: u64,
    /// Recordings of the sub-stream, and the light timeline copies.
    pub sub: u64,
    /// Alert clips and pictures.
    pub alerts: u64,
    /// Time-lapse previews (and other thumbnails).
    pub timelapse: u64,
    /// Anything else (push-to-talk sound, notes).
    pub other: u64,
}

/// The bytes a folder holds, all the way down.
pub(crate) fn dir_size(dir: &std::path::Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(dir) else { return 0 };
    rd.flatten()
        .map(|e| match e.metadata() {
            Ok(m) if m.is_dir() => dir_size(&e.path()),
            Ok(m) => m.len(),
            Err(_) => 0,
        })
        .sum()
}

/// What a camera's folder holds, by kind.
pub fn space_use(rt: &CameraRuntime) -> SpaceUse {
    let mut u = SpaceUse { camera: rt.cfg.id.clone(), name: rt.cfg.name.clone(), ..Default::default() };
    let events = rt.events.dir().to_path_buf();
    let timeline = storage::timeline_dir(&rt.dir);
    for (dir, is_rec) in [(rt.dir.clone(), true), (timeline.clone(), false)] {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            let Ok(m) = e.metadata() else { continue };
            if m.is_dir() {
                if p == events || p == timeline {
                    continue;
                }
                let n = dir_size(&p);
                if e.file_name() == ".thumbs" {
                    u.timelapse += n
                } else {
                    u.other += n
                }
                continue;
            }
            let name = e.file_name().to_string_lossy().to_string();
            if !name.ends_with(".mp4") {
                u.other += m.len();
            } else if !is_rec || recording_stream(rt, &name) == "sub" {
                u.sub += m.len();
            } else {
                u.main += m.len();
            }
        }
    }
    if let Ok(rd) = std::fs::read_dir(&events) {
        for e in rd.flatten() {
            let Ok(m) = e.metadata() else { continue };
            if m.is_dir() {
                let n = dir_size(&e.path());
                if e.file_name() == ".thumbs" { u.timelapse += n } else { u.alerts += n }
            } else {
                u.alerts += m.len();
            }
        }
    }
    u
}

#[cfg(test)]
mod changes_tests {
    use serde_json::{Value, json};

    fn ask(items: &[Value], mark: &str, visible: &Option<Vec<String>>) -> Value {
        serde_json::from_slice(&super::changes(items, mark, visible).unwrap()).unwrap()
    }

    #[test]
    fn only_what_changed_is_sent() {
        let alert = |id: &str, seen: bool| json!({"camera": "changes-door", "event": {"id": id}, "seen": seen});
        let mut list = vec![alert("3", false), alert("2", false), alert("1", true)];
        let first = ask(&list, "", &None);
        assert!(first["all"] == true && first["items"] == json!(list), "the first time: everything");
        let m1 = first["mark"].as_str().unwrap();
        assert_eq!(ask(&list, m1, &None), json!({"mark": m1}), "nothing happened");
        // One viewed, one deleted, one new.
        list = vec![alert("4", false), alert("3", true), alert("1", true)];
        let then = ask(&list, m1, &None);
        assert_eq!(then, json!({"mark": then["mark"], "items": [alert("4", false), alert("3", true)], "gone": ["changes-door/2"]}));
        // A second page still has the first list.
        assert_eq!(ask(&list, m1, &None)["gone"], json!(["changes-door/2"]));
        assert_eq!(ask(&list, then["mark"].as_str().unwrap(), &None), json!({"mark": then["mark"]}));
        // A list GAZE doesn't know (it was restarted), and one of somebody who sees other cameras: everything again.
        assert_eq!(ask(&list, "0123", &None)["all"], true);
        let other = ask(&list, m1, &Some(vec!["changes-door".into()]));
        assert!(other["all"] == true && other["gone"].is_null());
    }
}

#[cfg(test)]
mod export_tests {
    use super::*;
    use crate::clock::TimeZone;

    fn p(name: &str, a: u32, b: u32, main: bool) -> Piece {
        let t = |m| Local.with_ymd_and_hms(2026, 12, 1, 10, m, 0).unwrap();
        Piece { path: PathBuf::from(name), file_start: t(a), from: t(a), to: t(b), main }
    }
    fn mins(v: &[Piece]) -> Vec<(String, u32, u32)> {
        v.iter().map(|x| (x.path.display().to_string(), x.from.format("%M").to_string().parse().unwrap(), x.to.format("%M").to_string().parse().unwrap())).collect()
    }

    #[test]
    fn hd_first_and_the_sub_stream_fills_only_the_gaps() {
        let t = |m| Local.with_ymd_and_hms(2026, 12, 1, 10, m, 0).unwrap();
        // HD 10:05-10:10 and 10:20-10:25; sub-stream all the way 10:00-10:30.
        let hd = cover(vec![p("hd2", 20, 25, true), p("hd1", 5, 10, true)], t(0), t(30));
        let sub = cover(vec![p("s1", 0, 15, false), p("s2", 15, 30, false)], t(0), t(30));
        let got = mins(&fill(hd, sub));
        let want = [("s1", 0, 5), ("hd1", 5, 10), ("s1", 10, 15), ("s2", 15, 20), ("hd2", 20, 25), ("s2", 25, 30)];
        assert_eq!(got, want.iter().map(|(n, a, b)| (n.to_string(), *a, *b)).collect::<Vec<_>>());
    }

    #[test]
    fn overlapping_alert_clips_add_only_new_time_and_are_cut_to_the_range() {
        let t = |m| Local.with_ymd_and_hms(2026, 12, 1, 10, m, 0).unwrap();
        let got = mins(&cover(vec![p("a", 0, 8, true), p("b", 6, 12, true), p("c", 9, 11, true)], t(2), t(10)));
        assert_eq!(got, vec![("a".into(), 2, 8), ("b".into(), 8, 10)]);
    }
}

#[cfg(test)]
mod tod_tests {
    use super::*;
    use crate::clock::TimeZone;

    #[test]
    fn an_alert_going_on_during_an_hour_is_part_of_that_hour() {
        let t = |h, m, sec| Local.with_ymd_and_hms(2026, 11, 20, h, m, sec).unwrap();
        // "17:00 to 17:59" (the end counts to the end of that minute: web.rs adds 59 s).
        let tod = Some((NaiveTime::from_hms_opt(17, 0, 0).unwrap(), NaiveTime::from_hms_opt(17, 59, 59).unwrap()));
        assert!(event_in_tod(t(17, 10, 0), t(17, 11, 0), tod), "inside it");
        assert!(event_in_tod(t(17, 59, 30), t(18, 0, 30), tod), "starts in its last minute");
        assert!(event_in_tod(t(16, 58, 0), t(17, 3, 0), tod), "began before and went on into it");
        assert!(event_in_tod(t(16, 30, 0), t(18, 30, 0), tod), "covers all of it");
        assert!(!event_in_tod(t(16, 10, 0), t(16, 40, 0), tod), "an hour before");
        assert!(!event_in_tod(t(18, 10, 0), t(18, 20, 0), tod), "an hour after");
        assert!(event_in_tod(t(3, 0, 0), t(3, 1, 0), None), "no window: everything");
    }
    #[test]
    fn a_recording_ends_where_the_next_starts_or_where_its_index_says() {
        let t = |h, m| Local.with_ymd_and_hms(2026, 12, 5, h, m, 0).unwrap();
        let seg = |kind: &'static str, stream: &'static str, a, b: DateTime<Local>, name: &str| Segment {
            start: a,
            end: b,
            url: String::new(),
            name: name.into(),
            kind,
            stream,
            archived: false,
        };
        // Every file copied at 19:00 (modified time = 19:00): the timeline
        // showed each one running to 19:00, over all the others.
        let mut v = vec![
            seg("recording", "main", t(17, 0), t(19, 0), "a"),
            seg("sub", "sub", t(17, 0), t(19, 0), "a"),
            seg("clip", "main", t(17, 2), t(17, 9), "c"),
            seg("recording", "main", t(17, 5), t(19, 0), "b"),
            seg("sub", "sub", t(17, 5), t(19, 0), "b"),
            seg("recording", "main", t(17, 10), t(19, 0), "z"),
        ];
        // "z" is indexed: 4 minutes long.
        true_ends(&mut v, |s| (s.name == "z").then_some(240.0));
        let ends: Vec<_> = v.iter().map(|s| (s.name.as_str(), s.kind, s.end)).collect();
        assert_eq!(ends[0], ("a", "recording", t(17, 5)), "up to the next recording");
        assert_eq!(ends[1], ("a", "sub", t(17, 5)), "copies by their own next copy");
        assert_eq!(ends[2], ("c", "clip", t(17, 9)), "alert clips untouched");
        assert_eq!(ends[3], ("b", "recording", t(17, 10)));
        assert_eq!(ends[5].2, t(17, 14) + CDuration::seconds(1), "the last one by its index");
        // Right times are left as they are.
        let mut ok = vec![seg("recording", "main", t(17, 0), t(17, 4), "a"), seg("recording", "main", t(17, 5), t(17, 9), "b")];
        true_ends(&mut ok, |_| None);
        assert_eq!((ok[0].end, ok[1].end), (t(17, 4), t(17, 9)));
    }
}

#[cfg(test)]
mod calendar_tests {
    use crate::clock::{Local, NaiveDate, TimeZone};

    #[test]
    fn a_recording_counts_on_each_day_it_touches_within_the_month() {
        let at = |d: u32, h: u32| Local.with_ymd_and_hms(2026, 12, d, h, 0, 0).unwrap();
        let day = |d: u32| NaiveDate::from_ymd_opt(2026, 12, d).unwrap();
        // Past midnight: both days.
        assert_eq!(super::days_of(at(3, 23), at(4, 1), day(1), day(31)), vec![day(3), day(4)]);
        // Within one day.
        assert_eq!(super::days_of(at(5, 9), at(5, 10), day(1), day(31)), vec![day(5)]);
        // Kept to the days asked for.
        assert_eq!(super::days_of(at(1, 1), at(9, 1), day(7), day(31)), vec![day(7), day(8), day(9)]);
        assert!(super::days_of(at(1, 1), at(2, 1), day(7), day(31)).is_empty());
        // An end before the start (a clock change): the start's day.
        assert_eq!(super::days_of(at(5, 9), at(5, 8), day(1), day(31)), vec![day(5)]);
    }

    #[test]
    fn hd_marks_a_day_only_when_recorded_full_time() {
        let at = |h: u32, m: u32| Local.with_ymd_and_hms(2026, 12, 5, h, m, 0).unwrap();
        let day = |h: super::HdDay| h.full_time();
        let hd = |main: i64, sub: i64, a, b| super::HdDay { main, sub, first: Some(a), last: Some(b) };
        // 24/7 HD (with or without the sub-stream).
        assert!(day(hd(86_000, 86_000, at(0, 0), at(23, 59))));
        assert!(day(hd(86_000, 0, at(0, 0), at(23, 59))));
        // The first half hour of today, HD and sub-stream both recording.
        assert!(day(hd(1_800, 1_800, at(0, 0), at(0, 30))));
        // HD only around alerts: a few minutes spread over the day, with or without sub-stream footage.
        assert!(!day(hd(1_200, 86_000, at(1, 0), at(22, 0))));
        assert!(!day(hd(1_200, 0, at(1, 0), at(22, 0))));
        // A single alert's HD clip.
        assert!(!day(hd(60, 86_000, at(9, 0), at(9, 1))));
        assert!(!day(hd(60, 0, at(9, 0), at(9, 1))));
        assert!(!day(super::HdDay::default()));
        // Cut at midnight.
        let p = super::day_parts(Local.with_ymd_and_hms(2026, 12, 4, 23, 0, 0).unwrap(), at(1, 0), at(0, 0).date_naive().pred_opt().unwrap(), at(0, 0).date_naive());
        assert_eq!(p.len(), 2);
        assert_eq!((p[0].2 - p[0].1).num_seconds(), 3600);
        assert_eq!((p[1].2 - p[1].1).num_seconds(), 3600);
    }
}
