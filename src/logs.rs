//! In-app log: every log message is kept in memory (for the Logs page) and
//! appended to `nvr.log` in the data folder (rotated at 10 MB).

use crate::clock::{DateTime, Local};
use crate::sync::MutexExt;
use serde::Serialize;
use std::collections::VecDeque;
use std::fmt::Write as _;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::Context;

const KEEP: usize = 10_000;
const MAX_FILE: u64 = 10 * 1024 * 1024;

#[derive(Debug, Clone, Serialize)]
pub struct LogEntry {
    pub id: u64,
    pub time: DateTime<Local>,
    /// error, warn, info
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
}

pub struct LogBuffer {
    entries: Mutex<VecDeque<LogEntry>>,
    next_id: AtomicU64,
    file: Mutex<Option<(PathBuf, std::fs::File)>>,
}

static LOGS: OnceLock<Arc<LogBuffer>> = OnceLock::new();

pub fn buffer() -> Arc<LogBuffer> {
    LOGS.get_or_init(|| Arc::new(LogBuffer { entries: Mutex::new(VecDeque::new()), next_id: AtomicU64::new(1), file: Mutex::new(None) })).clone()
}

/// A fault in GAZE itself (a panic) goes in the log, with where it happened: there is no window to see it in.
pub fn catch_crashes() {
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |p| {
        let at = p.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
        tracing::error!("a fault in GAZE at {at}: {}", p.payload_as_str().unwrap_or("(no message)"));
        usual(p);
    }));
}

impl LogBuffer {
    /// Start writing to a log file as well.
    pub fn set_file(&self, path: PathBuf) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            *self.file.locked() = Some((path, f));
        }
    }

    pub fn file_path(&self) -> Option<PathBuf> {
        self.file.locked().as_ref().map(|(p, _)| p.clone())
    }

    fn push(&self, level: &'static str, kind: &'static str, message: String, alert: Option<String>) {
        let camera = message.strip_prefix('[').and_then(|r| r.split_once(']')).map(|(name, _)| name.to_string());
        let entry = LogEntry { id: self.next_id.fetch_add(1, Ordering::SeqCst), time: Local::now(), level, kind, camera, message, alert };
        if let Some((path, file)) = self.file.locked().as_mut() {
            let _ = writeln!(file, "{} {:5} {}", entry.time.format("%Y-%m-%d %H:%M:%S"), level.to_uppercase(), entry.message);
            if file.metadata().map(|m| m.len() > MAX_FILE).unwrap_or(false) {
                let old = path.with_extension("log.1");
                let _ = std::fs::rename(&*path, old);
                if let Ok(f) = std::fs::OpenOptions::new().create(true).append(true).open(&*path) {
                    *file = f;
                }
            }
        }
        let mut e = self.entries.locked();
        e.push_back(entry);
        while e.len() > KEEP {
            e.pop_front();
        }
    }

    /// Newest-last entries matching the filters.
    pub fn query(&self, q: &LogQuery) -> Vec<LogEntry> {
        let text = q.q.as_deref().map(str::to_lowercase).filter(|s| !s.is_empty());
        let min = level_rank(q.level.as_deref().unwrap_or("info"));
        let e = self.entries.locked();
        let mut out: Vec<LogEntry> = e
            .iter()
            .rev()
            .filter(|x| x.id > q.after.unwrap_or(0))
            .take_while(|x| q.minutes.is_none_or(|m| x.time >= Local::now() - crate::clock::Duration::minutes(m as i64)))
            .filter(|x| level_rank(x.level) >= min)
            .filter(|x| q.kind.as_deref().is_none_or(|k| k.is_empty() || k == x.kind))
            .filter(|x| q.camera.as_deref().is_none_or(|c| c.is_empty() || x.camera.as_deref() == Some(c)))
            .filter(|x| !q.alerts_only || x.alert.is_some())
            .filter(|x| text.as_ref().is_none_or(|t| x.message.to_lowercase().contains(t)))
            .take(q.limit.unwrap_or(500).min(5000))
            .cloned()
            .collect();
        out.reverse();
        out
    }

    /// Ids of errors since `since` (newest last), at most 500.
    pub fn error_ids_since(&self, since: DateTime<Local>) -> Vec<u64> {
        let e = self.entries.locked();
        let mut v: Vec<u64> = e.iter().rev().take_while(|x| x.time >= since).filter(|x| x.level == "error").map(|x| x.id).take(500).collect();
        v.reverse();
        v
    }

    /// Count of warnings/errors since `since`.
    pub fn problems_since(&self, since: DateTime<Local>) -> (usize, usize) {
        let e = self.entries.locked();
        let recent = e.iter().rev().take_while(|x| x.time >= since);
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

fn level_rank(l: &str) -> u8 {
    match l {
        "error" => 3,
        "warn" => 2,
        _ => 1,
    }
}

#[derive(Debug, Default, serde::Deserialize)]
pub struct LogQuery {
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
}

/// tracing layer feeding the buffer.
pub struct LogLayer;

struct MessageVisitor(String, Option<String>);

impl Visit for MessageVisitor {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "alert" {
            let v = format!("{value:?}");
            self.1 = Some(v.trim_matches('"').to_string()).filter(|v| !v.is_empty());
        } else if field.name() == "message" {
            let _ = write!(self.0, "{value:?}");
        } else {
            let _ = write!(self.0, " {}={value:?}", field.name());
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "alert" {
            self.1 = Some(value.to_string()).filter(|v| !v.is_empty());
        } else if field.name() == "message" {
            self.0.push_str(value);
        } else {
            let _ = write!(self.0, " {}={value}", field.name());
        }
    }
}

impl<S: Subscriber> Layer<S> for LogLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let meta = event.metadata();
        // Only our own messages (not library internals).
        let kind = match meta.target() {
            "event" => "event",
            "access" => "access",
            "notify" | "webhook" | "health" => "notify",
            t if t.starts_with("nvr") => "system",
            _ => return,
        };
        let level = match *meta.level() {
            Level::ERROR => "error",
            Level::WARN => "warn",
            Level::INFO => "info",
            _ => return,
        };
        let mut v = MessageVisitor(String::new(), None);
        event.record(&mut v);
        buffer().push(level, kind, v.0, v.1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters() {
        let b = LogBuffer { entries: Mutex::new(VecDeque::new()), next_id: AtomicU64::new(1), file: Mutex::new(None) };
        b.push("info", "system", "[Office] recorder: recording".into(), None);
        b.push("warn", "system", "[Garage] ffmpeg: Connection refused".into(), None);
        b.push("info", "event", "[Office] alert: person (88%)".into(), Some("office~e1".into()));
        assert_eq!(b.query(&LogQuery::default()).len(), 3);
        let w = b.query(&LogQuery { level: Some("warn".into()), ..Default::default() });
        assert_eq!(w.len(), 1);
        assert_eq!(w[0].camera.as_deref(), Some("Garage"));
        let ev = b.query(&LogQuery { kind: Some("event".into()), camera: Some("Office".into()), ..Default::default() });
        assert_eq!(ev[0].message, "[Office] alert: person (88%)");
        assert_eq!(b.query(&LogQuery { q: Some("REFUSED".into()), ..Default::default() }).len(), 1);
        assert_eq!(b.query(&LogQuery { after: Some(2), ..Default::default() }).len(), 1);
        let a = b.query(&LogQuery { alerts_only: true, ..Default::default() });
        assert_eq!((a.len(), a[0].alert.as_deref()), (1, Some("office~e1")));
        assert_eq!(b.query(&LogQuery { minutes: Some(5), ..Default::default() }).len(), 3);
    }
}
