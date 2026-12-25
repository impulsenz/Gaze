//! The log file `nvr.log`, and the ones before it: `nvr.log.1` (the newest) to `nvr.log.5`, 10 MB each.
//!
//! A thread of its own writes it, so a slow or full drive never holds up what logs (recording). Lines wait in a queue;
//! what doesn't fit in it is counted, and the count is written. A file that can't be written is tried again every half
//! minute. After a warning or an error the lines are put on the drive for real (`sync_data`), at most every five
//! seconds: they are what is needed after a power cut or a blue screen.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError, sync_channel};
use std::time::{Duration, Instant};

const MAX_FILE: u64 = 10 * 1024 * 1024;
/// Files kept besides the one being written.
const OLD_FILES: usize = 5;
/// Lines that may wait.
const QUEUE: usize = 4096;
const TRY_AGAIN: Duration = Duration::from_secs(30);
const SYNC_EVERY: Duration = Duration::from_secs(5);
/// How often `idle` is asked for lines.
const IDLE: Duration = Duration::from_secs(20);

enum Job {
    /// A line (or several, each ending with a line break); `important`: on the drive soon.
    Lines {
        text: String,
        important: bool,
    },
    Flush(SyncSender<()>),
}

#[derive(Clone)]
pub struct LogFile {
    path: PathBuf,
    queue: SyncSender<Job>,
    lost: Arc<AtomicU64>,
}

impl LogFile {
    /// Write to `path` from now on. `idle` is called now and then by the writing thread.
    pub fn open(path: PathBuf, idle: impl Fn() + Send + 'static) -> std::io::Result<LogFile> {
        Self::with_size(path, MAX_FILE, idle)
    }

    fn with_size(path: PathBuf, max: u64, idle: impl Fn() + Send + 'static) -> std::io::Result<LogFile> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let file = append(&path)?;
        let (queue, jobs) = sync_channel(QUEUE);
        let lost = Arc::new(AtomicU64::new(0));
        let size = file.metadata().map(|m| m.len()).unwrap_or(0);
        let mut w = Writer { path: path.clone(), max, size, file: Some(file), missed: 0, why: String::new(), retry: Instant::now(), rotate_at: max };
        let l = lost.clone();
        std::thread::Builder::new().name("log file".into()).spawn(move || w.run(&jobs, &l, &idle))?;
        Ok(LogFile { path, queue, lost })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Hand over a line (never waits).
    pub fn write(&self, text: String, important: bool) {
        if let Err(TrySendError::Full(_)) = self.queue.try_send(Job::Lines { text, important }) {
            self.lost.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Wait (at most `longest`) until everything handed over so far is in the file.
    pub fn flush(&self, longest: Duration) -> bool {
        let (done, wait) = sync_channel(1);
        let until = Instant::now() + longest;
        let mut job = Job::Flush(done);
        loop {
            match self.queue.try_send(job) {
                Ok(()) => return wait.recv_timeout(until.saturating_duration_since(Instant::now())).is_ok(),
                Err(TrySendError::Full(j)) if Instant::now() < until => {
                    job = j;
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => return false,
            }
        }
    }
}

/// `nvr.log` → `nvr.log.<n>`.
fn older(path: &Path, n: usize) -> PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(format!(".{n}"));
    PathBuf::from(p)
}

/// The log files that are there, the newest first.
pub fn files(path: &Path) -> Vec<PathBuf> {
    std::iter::once(path.to_path_buf()).chain((1..=OLD_FILES).map(|n| older(path, n))).filter(|p| p.exists()).collect()
}

fn append(path: &Path) -> std::io::Result<File> {
    OpenOptions::new().create(true).append(true).open(path)
}

struct Writer {
    path: PathBuf,
    max: u64,
    size: u64,
    /// None: it couldn't be written (`why`); tried again at `retry`.
    file: Option<File>,
    missed: u64,
    why: String,
    retry: Instant,
    /// The size at which the next file is started (later than `max` when that didn't work: another program has it open).
    rotate_at: u64,
}

impl Writer {
    fn run(&mut self, jobs: &Receiver<Job>, lost: &AtomicU64, idle: &dyn Fn()) {
        let mut synced = Instant::now();
        let mut unsynced = false;
        let mut idled = Instant::now();
        loop {
            let wait = if unsynced { SYNC_EVERY.saturating_sub(synced.elapsed()) } else { IDLE };
            let mut next = match jobs.recv_timeout(wait) {
                Ok(j) => Some(j),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            };
            // Everything that waits, in one go.
            let mut text = String::new();
            let mut lines = 0;
            let mut asked = Vec::new();
            while let Some(j) = next {
                match j {
                    Job::Lines { text: t, important } => {
                        text += &t;
                        lines += 1;
                        unsynced |= important;
                    }
                    Job::Flush(done) => asked.push(done),
                }
                next = if text.len() < 1 << 20 { jobs.try_recv().ok() } else { None };
            }
            let left_out = lost.swap(0, Ordering::Relaxed);
            if left_out > 0 {
                text += &note(&format!("{left_out} line(s) left out of this file here: they came faster than the drive could write them"));
            }
            if !text.is_empty() {
                self.write(&text, lines);
            }
            if unsynced && (synced.elapsed() >= SYNC_EVERY || !asked.is_empty()) {
                if let Some(f) = &self.file {
                    let _ = f.sync_data();
                }
                (synced, unsynced) = (Instant::now(), false);
            }
            for done in asked {
                let _ = done.try_send(());
            }
            if idled.elapsed() >= IDLE {
                idled = Instant::now();
                idle();
            }
        }
    }

    fn write(&mut self, text: &str, lines: u64) {
        if self.file.is_none() && Instant::now() >= self.retry {
            match append(&self.path) {
                Ok(mut f) => {
                    let said = note(&format!("{} line(s) are missing here: this file couldn't be written ({})", self.missed, self.why));
                    if f.write_all(said.as_bytes()).is_ok() {
                        self.size = f.metadata().map(|m| m.len()).unwrap_or(0);
                        self.missed = 0;
                        self.file = Some(f);
                    }
                }
                Err(e) => self.why = e.to_string(),
            }
        }
        let Some(f) = self.file.as_mut() else {
            self.missed += lines;
            if Instant::now() >= self.retry {
                self.retry = Instant::now() + TRY_AGAIN;
            }
            return;
        };
        if let Err(e) = f.write_all(text.as_bytes()) {
            self.why = e.to_string();
            self.missed += lines;
            self.file = None;
            self.retry = Instant::now() + TRY_AGAIN;
            return;
        }
        self.size += text.len() as u64;
        if self.size >= self.rotate_at {
            self.next_file();
        }
    }

    /// `nvr.log` becomes `nvr.log.1` (that one `.2` …) and a new one is started.
    fn next_file(&mut self) {
        for n in (1..OLD_FILES).rev() {
            let from = older(&self.path, n);
            if from.exists() {
                let _ = std::fs::rename(&from, older(&self.path, n + 1));
            }
        }
        let new = std::fs::rename(&self.path, older(&self.path, 1)).and_then(|()| append(&self.path));
        match new {
            Ok(f) => {
                self.file = Some(f);
                self.size = 0;
                self.rotate_at = self.max;
            }
            // (Held by another program: go on in this one for a while.)
            Err(_) => self.rotate_at = self.size + self.max / 10,
        }
    }
}

/// A line this module writes itself.
fn note(text: &str) -> String {
    format!("{} WARN   {text}  (logfile.rs)\n", crate::clock::Local::now().format("%Y-%m-%d %H:%M:%S%.3f"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gaze-logfile-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("nvr.log")
    }

    #[test]
    fn keeps_a_few_files() {
        let p = place("files");
        let f = LogFile::with_size(p.clone(), 1000, || {}).unwrap();
        for i in 0..200 {
            f.write(format!("line {i:04} {}\n", "x".repeat(89)), i % 50 == 0);
            // (One at a time: what waits is written in one go.)
            assert!(f.flush(Duration::from_secs(5)));
        }
        let all = files(&p);
        assert_eq!(all.len(), 1 + OLD_FILES, "{all:?}");
        assert_eq!(all[1], p.with_file_name("nvr.log.1"));
        let text: String = all.iter().rev().map(|p| std::fs::read_to_string(p).unwrap()).collect();
        let lines: Vec<&str> = text.lines().map(|l| &l[..9]).collect();
        assert_eq!(lines.last(), Some(&"line 0199"));
        assert_eq!(lines.len(), 50, "five full files and an empty one");
        assert_eq!(lines[0], "line 0150");
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn says_what_is_missing_when_the_file_could_not_be_written() {
        let p = place("missing");
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        let mut w = Writer { path: p.clone(), max: 1000, size: 0, file: None, missed: 0, why: "the drive is full".into(), retry: Instant::now() + TRY_AGAIN, rotate_at: 1000 };
        w.write("one\ntwo\n", 2);
        assert!(!p.exists(), "not tried again at once");
        w.retry = Instant::now();
        w.write("three\n", 1);
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains(" WARN   2 line(s) are missing here: this file couldn't be written (the drive is full)") && text.ends_with("\nthree\n"), "{text}");
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn never_waits_for_the_drive() {
        let p = place("busy");
        let f = LogFile::with_size(p.clone(), MAX_FILE, || {}).unwrap();
        let t = Instant::now();
        for i in 0..50_000 {
            f.write(format!("line {i}\n"), false);
        }
        assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
        assert!(f.flush(Duration::from_secs(10)));
        let text = std::fs::read_to_string(&p).unwrap();
        let there = text.lines().filter(|l| l.starts_with("line ")).count();
        let said: u64 = text.lines().filter_map(|l| l.split_once(" WARN   ")?.1.split_once(" line(s) left out")?.0.parse::<u64>().ok()).sum();
        assert_eq!(there as u64 + said, 50_000, "written or counted");
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }
}
