//! GAZE's log: what happened, and about whatever failed everything that helps to understand it on a computer nobody can
//! look at (another graphics card, camera, network or setting than the ones GAZE was made with).
//!
//! * In memory, for the Logs page: the last lines, and apart from them the last lines of the detail level (`debug!`,
//!   warnings of the libraries, what other programs said), so that many details never push out the others. What the file
//!   had before GAZE started is read back.
//! * In `nvr.log` in the data folder (`logfile.rs`).
//! * A line can carry more than itself: `warn!(detail = %text, "[camera] what failed")`, shown when the line is opened.
//!   A warning or an error also says where in GAZE it was written and how busy the computer was.
//! * Passwords and keys are taken out of every line (`hide.rs`).
//! * A line that keeps coming is written three times, then once every ten minutes with how often it came.

use crate::clock::{DateTime, Local, NaiveDateTime};
use crate::logfile::{self, LogFile};
use crate::sync::MutexExt;
use serde::Serialize;
use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tracing::field::{Field, Visit};
use tracing::{Event, Level, Metadata, Subscriber};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::Context;

/// Lines kept in memory: of the usual ones, and as many of the detail level.
const KEEP: usize = 10_000;
/// … as long as they don't take more memory than this (each).
const MAX_BYTES: usize = 12 << 20;
/// What is read back of the file at the start.
const READ_BACK: u64 = 3 << 20;
/// The longest detail of a line (its start and its end are kept).
const MAX_DETAIL: usize = 16 << 10;

#[derive(Debug, Clone, Serialize)]
pub struct LogEntry {
    /// Grows with every line, also across restarts (the time in microseconds, or one more than the line before).
    pub id: u64,
    pub time: DateTime<Local>,
    /// error, warn, info, detail
    pub level: &'static str,
    /// "event" for detections/alerts, "access" for sign-ins and accounts,
    /// "notify" for notifications sent, "system" otherwise.
    pub kind: &'static str,
    /// Camera name if the message is about one camera.
    pub camera: Option<String>,
    pub message: String,
    /// The alert it is about, "<camera id>~<alert id>" (the page links it).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alert: Option<String>,
    /// More about it, as lines.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// There is a `detail` (left out of a list of lines).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub more: bool,
    /// Where in GAZE it was written ("relay.rs:512").
    pub at: String,
}

impl LogEntry {
    fn size(&self) -> usize {
        size_of::<LogEntry>() + self.message.len() + self.detail.as_ref().map_or(0, String::len) + self.at.len() + 40
    }

    /// The same without its detail.
    fn brief(&self) -> LogEntry {
        LogEntry {
            id: self.id,
            time: self.time,
            level: self.level,
            kind: self.kind,
            camera: self.camera.clone(),
            message: self.message.clone(),
            alert: self.alert.clone(),
            detail: None,
            more: self.detail.is_some(),
            at: self.at.clone(),
        }
    }

    /// As the file has it: "2026-12-25 10:11:12.345 WARN   [Garage] …  (relay.rs:512)", its details indented under it.
    fn written(&self) -> String {
        let mut s = format!("{} {:6} {}  ({}", self.time.format("%Y-%m-%d %H:%M:%S%.3f"), self.level.to_uppercase(), self.message, self.at);
        if self.kind != "system" || self.alert.is_some() {
            let _ = write!(s, " {}", self.kind);
        }
        if let Some(a) = &self.alert {
            let _ = write!(s, " {a}");
        }
        s += ")\n";
        for l in self.detail.iter().flat_map(|d| d.lines()) {
            let _ = writeln!(s, "    {l}");
        }
        s
    }
}

/// Lines of the file, read back.
fn read_back(text: &str) -> Vec<LogEntry> {
    let mut out: Vec<LogEntry> = Vec::new();
    for line in text.lines() {
        if let Some(more) = line.strip_prefix("    ") {
            if let Some(e) = out.last_mut() {
                let d = e.detail.get_or_insert_default();
                if !d.is_empty() {
                    d.push('\n');
                }
                d.push_str(more);
            }
        } else if let Some(mut e) = read_line(line) {
            e.id = next_id(e.time, out.last().map_or(0, |x| x.id));
            out.push(e);
        }
    }
    out
}

fn read_line(line: &str) -> Option<LogEntry> {
    let (stamp, rest) = line.split_at_checked(19)?;
    let time = NaiveDateTime::parse_from_str(stamp, "%Y-%m-%d %H:%M:%S").ok()?.and_local_timezone(Local).earliest()?;
    // (Files of before 1.0.56 have no milliseconds and no place.)
    let (ms, rest) = match rest.strip_prefix('.') {
        Some(r) => (r.get(..3)?.parse().ok()?, r.get(3..)?),
        None => (0, rest),
    };
    let (word, rest) = rest.trim_start().split_once(' ')?;
    let level = ["error", "warn", "info", "detail"].into_iter().find(|l| l.eq_ignore_ascii_case(word))?;
    let rest = rest.trim_start();
    let place = rest.strip_suffix(')').and_then(|r| r.rsplit_once("  (")).filter(|(_, p)| p.contains(".rs") || !p.contains(' '));
    let (message, mut place) = place.map_or((rest, "".split(' ')), |(m, p)| (m, p.split(' ')));
    let at = place.next().unwrap_or_default().to_string();
    let kind = place.next().and_then(|k| ["event", "access", "notify"].into_iter().find(|x| *x == k)).unwrap_or("system");
    Some(LogEntry {
        id: 0,
        time: time + crate::clock::Duration::milliseconds(ms),
        level,
        kind,
        camera: camera_of(message),
        message: message.to_string(),
        alert: place.next().map(String::from),
        detail: None,
        more: false,
        at,
    })
}

/// (Fits in a number of the page: until the year 2255.)
fn next_id(time: DateTime<Local>, last: u64) -> u64 {
    (time.timestamp_millis().max(0) as u64 * 1000).max(last + 1)
}

/// "[Garage] …" is about the camera "Garage".
fn camera_of(message: &str) -> Option<String> {
    message.strip_prefix('[').and_then(|r| r.split_once(']')).map(|(name, _)| name.to_string())
}

#[derive(Default)]
struct Ring {
    list: VecDeque<LogEntry>,
    bytes: usize,
}

impl Ring {
    fn push(&mut self, e: LogEntry) {
        self.bytes += e.size();
        self.list.push_back(e);
        while self.list.len() > KEEP || self.bytes > MAX_BYTES {
            let Some(old) = self.list.pop_front() else { break };
            self.bytes -= old.size();
        }
    }
}

/// How often a line that keeps coming is written.
const TIMES: u32 = 3;
const EVERY: Duration = Duration::from_secs(600);
/// Different lines that are counted at a time.
const MOST_REPEATED: usize = 1000;

struct Repeat {
    /// Since when `shown` and `left_out` count.
    since: (Instant, DateTime<Local>),
    shown: u32,
    left_out: u32,
    /// The last one left out.
    last: Option<LogEntry>,
    last_at: Instant,
}

/// What to do with a line that came before.
enum Again {
    Show,
    /// Show it, saying that it came this often since then.
    Count(u32, DateTime<Local>),
    LeaveOut,
}

#[derive(Default)]
struct Repeats(HashMap<String, Repeat>);

impl Repeats {
    fn seen(&mut self, e: &LogEntry, now: Instant) -> Again {
        let key = format!("{}{}", e.level, alike(&e.message));
        if let Some(r) = self.0.get_mut(&key) {
            if now.duration_since(r.since.0) >= EVERY {
                let (n, since) = (r.left_out, r.since.1);
                // (Still coming: from now on only once in that time.)
                *r = Repeat { since: (now, e.time), shown: if n > 0 { TIMES } else { 1 }, left_out: 0, last: None, last_at: now };
                return if n > 0 { Again::Count(n, since) } else { Again::Show };
            }
            if r.shown < TIMES {
                r.shown += 1;
                return Again::Show;
            }
            r.left_out += 1;
            r.last = Some(e.clone());
            r.last_at = now;
            return Again::LeaveOut;
        }
        if self.0.len() < MOST_REPEATED {
            self.0.insert(key, Repeat { since: (now, e.time), shown: 1, left_out: 0, last: None, last_at: now });
        }
        Again::Show
    }

    /// Those that stopped coming: (how often left out, the last one). The ones not seen for a while are forgotten.
    fn stopped(&mut self, now: Instant) -> Vec<(u32, LogEntry)> {
        let mut out = Vec::new();
        self.0.retain(|_, r| {
            if now.duration_since(r.last_at) < EVERY || now.duration_since(r.since.0) < EVERY {
                return true;
            }
            out.extend(r.last.take().map(|e| (r.left_out, e)));
            false
        });
        out.sort_by_key(|(_, e)| e.id);
        out
    }
}

/// A line without what differs each time it comes: a program's own addresses in memory ("[hevc @ 0x55d1…]").
fn alike(message: &str) -> String {
    let mut out = String::with_capacity(message.len());
    let mut rest = message;
    while let Some(i) = rest.find("0x").into_iter().chain(rest.find("@ 0")).min() {
        let from = i + 2;
        let hex = rest[from..].bytes().take_while(u8::is_ascii_hexdigit).count();
        out.push_str(&rest[..from]);
        rest = &rest[from + if hex >= 6 { hex } else { 0 }..];
    }
    out + rest
}

#[derive(Default)]
struct Kept {
    main: Ring,
    detail: Ring,
    last_id: u64,
    repeats: Repeats,
    file: Option<LogFile>,
    /// Written before there was a file.
    early: Vec<(String, bool)>,
}

impl Kept {
    fn add(&mut self, mut e: LogEntry) {
        e.id = next_id(e.time, self.last_id);
        self.last_id = e.id;
        let (text, important) = (e.written(), e.level != "info" && e.level != "detail");
        match &self.file {
            Some(f) => f.write(text, important),
            None if self.early.len() < 1000 => self.early.push((text, important)),
            None => {}
        }
        if e.level == "detail" { self.detail.push(e) } else { self.main.push(e) }
    }
}

#[derive(Default)]
pub struct LogBuffer(Mutex<Kept>);

static LOGS: OnceLock<Arc<LogBuffer>> = OnceLock::new();

pub fn buffer() -> Arc<LogBuffer> {
    LOGS.get_or_init(Default::default).clone()
}

/// Is this another answer than the last one to `what`? (For what is asked again and again: a line only when it changes.)
pub fn changed(what: &str, answer: &str) -> bool {
    static LAST: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);
    let mut last = LAST.locked();
    let last = last.get_or_insert_default();
    if last.get(what).is_some_and(|l| l == answer) || last.len() > 5000 {
        return false;
    }
    last.insert(what.to_string(), answer.to_string());
    true
}

/// Wait (2 seconds at most) until the file has everything logged so far: before GAZE ends.
pub fn flush() {
    buffer().flush(Duration::from_secs(2));
}

/// Dropped when the line is added (or a fault came in between).
struct Done;
impl Drop for Done {
    fn drop(&mut self) {
        ADDING.set(false);
    }
}

thread_local! {
    /// This thread is adding a line just now. (A fault in the middle of that can't add another one: it would wait for
    /// itself.)
    static ADDING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// A fault in GAZE itself (a panic) goes in the log, with where it happened and how it got there: there is no window to
/// see it in.
pub fn catch_crashes() {
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |p| {
        if !ADDING.get() {
            let at = p.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
            let thread = std::thread::current();
            let detail = format!("in the thread {}\n{}", thread.name().unwrap_or("without a name"), crate::crash::calls());
            tracing::error!(detail, "a fault in GAZE at {at}: {}", p.payload_as_str().unwrap_or("(no message)"));
            // (It may be the end of the program.)
            flush();
        }
        usual(p);
    }));
}

impl LogBuffer {
    /// Write to a file as well, from now on. Its last lines (of before GAZE started) are read back. When it can't be
    /// written there, a file in the temporary folder takes its place.
    pub fn set_file(self: &Arc<Self>, path: PathBuf) {
        let before = tail(&path, READ_BACK);
        let me = Arc::downgrade(self);
        let idle = move || {
            if let Some(b) = me.upgrade() {
                b.tidy(Instant::now());
            }
        };
        let instead = std::env::temp_dir().join("GAZE-nvr.log");
        let mut why = None;
        let file = LogFile::open(path.clone(), idle.clone()).inspect_err(|e| why = Some(e.to_string())).or_else(|_| LogFile::open(instead.clone(), idle)).ok();
        {
            let mut k = self.0.locked();
            k.put_before(read_back(&before));
            for (text, important) in std::mem::take(&mut k.early) {
                if let Some(f) = &file {
                    f.write(text, important);
                }
            }
            k.file = file;
        }
        if let Some(why) = why {
            let to = self.file_path().map_or("only the Logs page has it".into(), |p| format!("it goes to {} instead", p.display()));
            tracing::warn!("the log can't be written to {}: {why}; {to}", path.display());
        }
    }

    /// When the last line before `t` was written.
    pub fn last_before(&self, t: DateTime<Local>) -> Option<DateTime<Local>> {
        let k = self.0.locked();
        [&k.main, &k.detail].into_iter().filter_map(|r| r.list.iter().rev().map(|e| e.time).find(|x| *x < t)).max()
    }

    pub fn file_path(&self) -> Option<PathBuf> {
        self.0.locked().file.as_ref().map(|f| f.path().to_path_buf())
    }

    /// The log files, the newest first.
    pub fn files(&self) -> Vec<PathBuf> {
        self.file_path().map(|p| logfile::files(&p)).unwrap_or_default()
    }

    pub fn flush(&self, longest: Duration) -> bool {
        let file = self.0.locked().file.clone();
        file.is_none_or(|f| f.flush(longest))
    }

    /// Add a line.
    fn push(&self, mut e: LogEntry) {
        if let Cow::Owned(m) = crate::hide::text(&e.message) {
            e.message = m;
        }
        if let Cow::Owned(m) = crate::oswhy::explained(&e.message) {
            e.message = m;
        }
        // One line; what comes after it is a detail.
        if let Some((first, more)) = e.message.split_once('\n') {
            let (first, more) = (first.trim_end().to_string(), more.trim_end().to_string());
            e.detail = Some(match e.detail.take() {
                Some(d) => format!("{more}\n{d}"),
                None => more,
            });
            e.message = first;
        }
        e.camera = camera_of(&e.message);
        let told = |d: String| shortened(crate::oswhy::explained(&crate::hide::text(d.trim_end())).into_owned(), MAX_DETAIL);
        e.detail = e.detail.map(told).filter(|d| !d.is_empty());
        let mut k = self.0.locked();
        // (Every alert and every sign-in counts.)
        if e.alert.is_none() && matches!(e.kind, "system" | "notify") {
            match k.repeats.seen(&e, Instant::now()) {
                Again::Show => {}
                Again::Count(n, since) => {
                    let _ = write!(e.message, " (and {n} more time{} since {})", if n == 1 { "" } else { "s" }, since.format("%H:%M:%S"));
                }
                Again::LeaveOut => return,
            }
        }
        k.add(e);
    }

    /// Say how often a line came that has stopped coming (now and then: the thread of the file).
    fn tidy(&self, now: Instant) {
        let mut k = self.0.locked();
        for (n, mut e) in k.repeats.stopped(now) {
            let _ = write!(e.message, " (came {n} more time{}, the last at {})", if n == 1 { "" } else { "s" }, e.time.format("%H:%M:%S"));
            e.time = Local::now();
            k.add(e);
        }
    }

    /// Newest-last entries matching the filters.
    pub fn query(&self, q: &LogQuery) -> Vec<LogEntry> {
        if let Some(id) = q.around {
            return self.around(id, q.seconds.unwrap_or(30).clamp(1, 600));
        }
        let text = q.q.as_deref().map(str::to_lowercase).filter(|s| !s.is_empty());
        let min = level_rank(q.level.as_deref().unwrap_or("info"));
        let since = q.minutes.map(|m| Local::now() - crate::clock::Duration::minutes(m as i64));
        let holds = |x: &LogEntry, t: &str| x.message.to_lowercase().contains(t) || x.detail.as_ref().is_some_and(|d| d.to_lowercase().contains(t));
        let wanted = |x: &&LogEntry| {
            x.id > q.after.unwrap_or(0)
                && level_rank(x.level) >= min
                && since.is_none_or(|s| x.time >= s)
                && q.kind.as_deref().is_none_or(|k| k.is_empty() || k == x.kind)
                && q.camera.as_deref().is_none_or(|c| c.is_empty() || x.camera.as_deref() == Some(c))
                && (!q.alerts_only || x.alert.is_some())
                && text.as_ref().is_none_or(|t| holds(x, t))
        };
        let limit = q.limit.unwrap_or(500).min(5000);
        let k = self.0.locked();
        let mut out: Vec<LogEntry> = k.main.list.iter().rev().filter(wanted).take(limit).map(LogEntry::brief).collect();
        if min == 0 {
            out.extend(k.detail.list.iter().rev().filter(wanted).take(limit).map(LogEntry::brief));
        }
        drop(k);
        out.sort_by_key(|e| e.id);
        let skip = out.len().saturating_sub(limit);
        out.split_off(skip)
    }

    /// Everything logged in the seconds before and after a line, with the details.
    fn around(&self, id: u64, seconds: u32) -> Vec<LogEntry> {
        let k = self.0.locked();
        let both = || k.main.list.iter().chain(k.detail.list.iter());
        let Some(at) = both().find(|e| e.id == id).map(|e| e.time) else { return Vec::new() };
        let far = crate::clock::Duration::seconds(seconds as i64);
        let mut out: Vec<LogEntry> = both().filter(|e| e.time >= at - far && e.time <= at + far).cloned().collect();
        drop(k);
        out.sort_by_key(|e| e.id);
        // (Many lines: the ones nearest to it.)
        const MOST: usize = 600;
        if out.len() > MOST {
            let i = out.iter().position(|e| e.id == id).unwrap_or(0);
            let from = i.saturating_sub(MOST / 2).min(out.len() - MOST);
            out = out.split_off(from);
            out.truncate(MOST);
        }
        out
    }

    /// Ids of errors since `since` (newest last), at most 500.
    pub fn error_ids_since(&self, since: DateTime<Local>) -> Vec<u64> {
        let k = self.0.locked();
        let mut v: Vec<u64> = k.main.list.iter().rev().take_while(|x| x.time >= since).filter(|x| x.level == "error").map(|x| x.id).take(500).collect();
        v.reverse();
        v
    }

    /// Count of warnings/errors since `since`.
    pub fn problems_since(&self, since: DateTime<Local>) -> (usize, usize) {
        let k = self.0.locked();
        let recent = k.main.list.iter().rev().take_while(|x| x.time >= since);
        let (mut w, mut er) = (0, 0);
        for x in recent {
            match x.level {
                "warn" => w += 1,
                "error" => er += 1,
                _ => {}
            }
        }
        (w, er)
    }
}

impl Kept {
    /// Lines of before GAZE started go before the ones there are.
    fn put_before(&mut self, old: Vec<LogEntry>) {
        let new: Vec<LogEntry> = std::mem::take(&mut self.main).list.into_iter().chain(std::mem::take(&mut self.detail).list).collect();
        let last = old.last().map_or(0, |e| e.id);
        for e in old {
            if e.level == "detail" { self.detail.push(e) } else { self.main.push(e) }
        }
        let mut new = new;
        new.sort_by_key(|e| e.id);
        self.last_id = self.last_id.max(last);
        for mut e in new {
            // (Only when the clock was set back.)
            if e.id <= last {
                self.last_id += 1;
                e.id = self.last_id;
            }
            if e.level == "detail" { self.detail.push(e) } else { self.main.push(e) }
        }
    }
}

/// The last `most` bytes of the log files, from the start of a line.
fn tail(path: &Path, most: u64) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let mut out = Vec::new();
    // (Just begun: the one before it as well.)
    for p in [path.to_path_buf(), path.with_extension("log.1")] {
        let left = most.saturating_sub(out.len() as u64);
        let Ok(mut f) = std::fs::File::open(&p) else { continue };
        let len = f.metadata().map(|m| m.len()).unwrap_or(0);
        let mut part = Vec::new();
        if left == 0 || f.seek(SeekFrom::Start(len.saturating_sub(left))).is_err() || f.take(left).read_to_end(&mut part).is_err() {
            break;
        }
        if len > left {
            part.drain(..part.iter().position(|b| *b == b'\n').map_or(part.len(), |i| i + 1));
        }
        part.append(&mut out);
        out = part;
        if out.len() as u64 > most / 3 {
            break;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A text that is longer than this loses its middle.
pub fn shortened(d: String, max: usize) -> String {
    if d.len() <= max {
        return d;
    }
    let head = d.floor_char_boundary(max / 3);
    let end = d.ceil_char_boundary(d.len() - max * 2 / 3);
    format!("{}\n… ({} characters left out) …\n{}", &d[..head], end - head, &d[end..])
}

fn level_rank(l: &str) -> u8 {
    match l {
        "error" => 3,
        "warn" => 2,
        "detail" => 0,
        _ => 1,
    }
}

#[derive(Debug, Default, serde::Deserialize)]
pub struct LogQuery {
    /// The least a line must be: "error", "warn", "info" (the usual) or "detail" (everything).
    pub level: Option<String>,
    pub kind: Option<String>,
    pub camera: Option<String>,
    pub q: Option<String>,
    pub after: Option<u64>,
    /// Only the last this many minutes.
    pub minutes: Option<u32>,
    /// Only lines about an alert.
    #[serde(default)]
    pub alerts_only: bool,
    pub limit: Option<usize>,
    /// Instead of all that: everything around this line (its id), with the details.
    pub around: Option<u64>,
    /// … in this many seconds before and after it.
    pub seconds: Option<u32>,
}

/// tracing layer feeding the buffer.
pub struct LogLayer;

/// GAZE's own lines, and of the libraries the warnings and errors.
pub fn wanted(meta: &Metadata<'_>) -> bool {
    *meta.level() <= if own(meta.target()) { Level::DEBUG } else { Level::WARN }
}

fn own(target: &str) -> bool {
    matches!(target, "event" | "access" | "notify" | "webhook" | "health") || target.starts_with("nvr")
}

#[derive(Default)]
struct Said {
    message: String,
    alert: Option<String>,
    detail: Option<String>,
    /// Which library, when it logs in the other of the two usual ways (the `log` crate).
    library: Option<String>,
}

impl Said {
    fn field(&mut self, name: &str, value: String) {
        match name {
            "message" => self.message.insert_str(0, &value),
            "alert" => self.alert = Some(value.trim_matches('"').to_string()).filter(|v| !v.is_empty()),
            "detail" => self.detail = Some(value).filter(|v| !v.trim().is_empty()),
            "log.target" => self.library = Some(value),
            n if n.starts_with("log.") => {}
            n => {
                let _ = write!(self.message, " {n}={value}");
            }
        }
    }
}

impl Visit for Said {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.field(field.name(), format!("{value:?}"));
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.field(field.name(), value.to_string());
    }
}

impl<S: Subscriber> Layer<S> for LogLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        if ADDING.replace(true) {
            return;
        }
        let _done = Done;
        let meta = event.metadata();
        let mut said = Said::default();
        event.record(&mut said);
        let kind = match meta.target() {
            "event" => "event",
            "access" => "access",
            "notify" | "webhook" | "health" => "notify",
            _ => "system",
        };
        let own = own(meta.target());
        let level = match *meta.level() {
            Level::ERROR if own => "error",
            Level::WARN if own => "warn",
            Level::INFO if own => "info",
            _ => "detail",
        };
        let at = if own {
            format!("{}:{}", meta.file().and_then(|f| f.rsplit(['/', '\\']).next()).unwrap_or("?"), meta.line().unwrap_or(0))
        } else {
            let from = said.library.take().unwrap_or_else(|| meta.target().to_string());
            said.message.insert_str(0, &format!("{from}: "));
            from.split("::").next().unwrap_or_default().to_string()
        };
        let mut detail = said.detail.unwrap_or_default();
        if matches!(level, "warn" | "error") {
            if !detail.is_empty() {
                detail = format!("{}\n", detail.trim_end());
            }
            detail += &crate::load::now();
        }
        buffer().push(LogEntry { id: 0, time: Local::now(), level, kind, camera: None, message: said.message, alert: said.alert, detail: Some(detail), more: false, at });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(level: &'static str, kind: &'static str, message: &str) -> LogEntry {
        LogEntry { id: 0, time: Local::now(), level, kind, camera: None, message: message.into(), alert: None, detail: None, more: false, at: "x.rs:1".into() }
    }

    #[test]
    fn filters() {
        let b = LogBuffer::default();
        b.push(line("info", "system", "[Office] recorder: recording"));
        b.push(LogEntry { detail: Some("ffmpeg said:\nno route to host".into()), ..line("warn", "system", "[Garage] ffmpeg: Connection refused") });
        b.push(LogEntry { alert: Some("office~e1".into()), ..line("info", "event", "[Office] alert: person (88%)") });
        b.push(line("detail", "system", "[Garage] ffmpeg ended"));
        let all = b.query(&LogQuery::default());
        assert_eq!(all.len(), 3, "the details only when asked for");
        let w = b.query(&LogQuery { level: Some("warn".into()), ..Default::default() });
        assert_eq!(w.len(), 1);
        assert_eq!((w[0].camera.as_deref(), w[0].more, w[0].detail.is_none()), (Some("Garage"), true, true));
        let ev = b.query(&LogQuery { kind: Some("event".into()), camera: Some("Office".into()), ..Default::default() });
        assert_eq!(ev[0].message, "[Office] alert: person (88%)");
        assert_eq!(b.query(&LogQuery { q: Some("REFUSED".into()), ..Default::default() }).len(), 1);
        assert_eq!(b.query(&LogQuery { q: Some("No route".into()), ..Default::default() }).len(), 1, "also in the details");
        assert_eq!(b.query(&LogQuery { after: Some(all[1].id), ..Default::default() }).len(), 1);
        let a = b.query(&LogQuery { alerts_only: true, ..Default::default() });
        assert_eq!((a.len(), a[0].alert.as_deref()), (1, Some("office~e1")));
        assert_eq!(b.query(&LogQuery { minutes: Some(5), ..Default::default() }).len(), 3);
        let every = b.query(&LogQuery { level: Some("detail".into()), ..Default::default() });
        assert_eq!(every.iter().map(|e| e.level).collect::<Vec<_>>(), ["info", "warn", "info", "detail"], "in the order they came");
        assert_eq!(b.query(&LogQuery { level: Some("detail".into()), limit: Some(2), ..Default::default() })[0].level, "info", "the newest ones");
        // Around the warning: all levels, with the details.
        let around = b.query(&LogQuery { around: Some(w[0].id), ..Default::default() });
        assert_eq!(around.len(), 4);
        assert_eq!(around[1].detail.as_deref(), Some("ffmpeg said:\nno route to host"));
        assert!(b.query(&LogQuery { around: Some(7), ..Default::default() }).is_empty());
        assert_eq!(b.problems_since(Local::now() - crate::clock::Duration::hours(1)), (1, 0));
    }

    #[test]
    fn takes_secrets_out_and_keeps_one_line() {
        let b = LogBuffer::default();
        b.push(LogEntry { detail: Some("GET rtsp://a:pw1@h/x".into()), ..line("warn", "system", "[Gate] rtsp://a:pw2@h/x failed\nand again: password=pw3") });
        let id = b.query(&LogQuery::default())[0].id;
        let e = b.query(&LogQuery { around: Some(id), ..Default::default() }).remove(0);
        assert_eq!(e.message, "[Gate] rtsp://a:****@h/x failed");
        assert_eq!(e.detail.as_deref(), Some("and again: password=****\nGET rtsp://a:****@h/x"));
    }

    #[test]
    fn a_long_detail_keeps_its_start_and_its_end() {
        let d = shortened(format!("first {}é last", "é".repeat(20_000)), MAX_DETAIL);
        assert!(d.starts_with("first ") && d.ends_with(" last") && d.contains("characters left out"), "{}", d.len());
        assert!(d.len() < MAX_DETAIL + 100);
        assert_eq!(shortened("short".into(), MAX_DETAIL), "short");
    }

    #[test]
    fn a_line_that_keeps_coming_is_counted() {
        let b = LogBuffer::default();
        for i in 0..10 {
            b.push(line("warn", "system", &format!("[Yard] [hevc @ 0x55d1c0{i:04x}] no frame")));
            b.push(line("info", "access", "sign-in refused for me"));
        }
        b.push(line("warn", "system", "[Gate] [hevc @ 0x55d1c00000] no frame"));
        let all = b.query(&LogQuery::default());
        assert_eq!(all.iter().filter(|e| e.message.starts_with("[Yard]")).count(), 3);
        assert_eq!(all.iter().filter(|e| e.kind == "access").count(), 10, "every sign-in");
        assert_eq!(all.iter().filter(|e| e.message.starts_with("[Gate]")).count(), 1, "another camera's");
        // Ten minutes on it is still coming: one line that says so, then nothing for ten minutes.
        let mut r = Repeats::default();
        let (t, e) = (Instant::now(), line("warn", "system", "no answer"));
        let shown = |r: &mut Repeats, secs| r.seen(&e, t + Duration::from_secs(secs));
        assert!((0..3).all(|s| matches!(shown(&mut r, s), Again::Show)));
        assert!((3..600).all(|s| matches!(shown(&mut r, s), Again::LeaveOut)));
        assert!(matches!(shown(&mut r, 600), Again::Count(597, _)));
        assert!(matches!(shown(&mut r, 601), Again::LeaveOut));
        assert!(r.stopped(t + Duration::from_secs(1190)).is_empty(), "maybe it isn't over yet");
        let over = r.stopped(t + Duration::from_secs(1201));
        assert_eq!((over.len(), over[0].0), (1, 1));
        // One that came twice in a while is always written.
        assert!((0..9).all(|n| matches!(shown(&mut r, 2000 + n * 400), Again::Show)));
        // What stopped coming is said in the log.
        b.tidy(Instant::now() + Duration::from_secs(1300));
        let last = b.query(&LogQuery { camera: Some("Yard".into()), ..Default::default() }).pop().unwrap();
        assert!(last.message.starts_with("[Yard] [hevc @ 0x55d1c00009] no frame (came 7 more times, the last at "), "{}", last.message);
    }

    #[test]
    fn compares_lines_without_addresses_in_memory() {
        assert_eq!(alike("[hevc @ 0x55d1c0a4] x"), alike("[hevc @ 0x7f00aa12] x"));
        assert_eq!(alike("[hevc @ 000002138f33ab40] x"), alike("[hevc @ 000002138f33ffff] x"));
        assert_ne!(alike("tries again in 5 s"), alike("tries again in 10 s"));
        assert_eq!(alike("code 0x1f @ 0"), "code 0x1f @ 0");
    }

    #[test]
    fn what_was_written_is_read_back() {
        let dir = std::env::temp_dir().join(format!("gaze-logs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("nvr.log");
        let b = Arc::new(LogBuffer::default());
        b.push(line("info", "system", "before there was a file"));
        b.set_file(file.clone());
        b.push(LogEntry { detail: Some("one\n\n  two".into()), ..line("warn", "system", "[Garage] ffmpeg: Connection refused (code 1)") });
        b.push(LogEntry { alert: Some("office~e1".into()), ..line("info", "event", "[Office] alert: person (88%)") });
        b.push(line("detail", "system", "a detail"));
        b.push(LogEntry { at: "rustls".into(), ..line("detail", "system", "rustls: a library's") });
        assert!(b.flush(Duration::from_secs(5)));
        let every = LogQuery { level: Some("detail".into()), ..Default::default() };
        let was = b.query(&every);
        assert_eq!(was.len(), 5);
        // The next start: the same lines with the same ids, then the new ones.
        std::fs::write(dir.join("nvr.log.1"), "2025-01-02 03:04:05 WARN  [Old] a line of an older version\nrubbish\n").unwrap();
        let c = Arc::new(LogBuffer::default());
        c.push(line("info", "system", "GAZE starts"));
        c.set_file(file.clone());
        let now = c.query(&every);
        assert_eq!(now.len(), 7);
        assert_eq!((now[0].message.as_str(), now[0].camera.as_deref(), now[0].time.year()), ("[Old] a line of an older version", Some("Old"), 2025));
        for (a, b) in was.iter().zip(&now[1..]) {
            assert_eq!((a.id, a.level, a.kind, &a.message, &a.alert, &a.at, a.more), (b.id, b.level, b.kind, &b.message, &b.alert, &b.at, b.more));
        }
        assert_eq!(c.query(&LogQuery { around: Some(now[2].id), ..Default::default() })[1].detail.as_deref(), Some("one\n\n  two"));
        assert_eq!(now[6].message, "GAZE starts");
        assert!(now.windows(2).all(|w| w[0].id < w[1].id));
        assert!(c.flush(Duration::from_secs(5)));
        assert_eq!(std::fs::read_to_string(&file).unwrap().matches("GAZE starts").count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
