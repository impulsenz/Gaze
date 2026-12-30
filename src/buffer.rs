//! Pre-event buffer: full-quality video is recorded continuously into short
//! files in `<camera>/.buffer`. Files are deleted once they are older than the
//! pre-event time, unless an event needs them; then they are joined into one
//! clip (`<camera>/events/<event id>.mp4`) covering the event plus the
//! pre-/post-event time.

use crate::clock::{DateTime, Duration as CDuration, Local};
use crate::events::EventStore;
use crate::sync::MutexExt;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

/// Length of each buffer file.
pub const BUFFER_SEGMENT_SECONDS: u64 = 10;
pub const PREFIX: &str = "buf";

struct Job {
    event_id: String,
    from: DateTime<Local>,
    to: DateTime<Local>,
}

pub struct EventBuffer {
    pub dir: PathBuf,
    name: String,
    ffmpeg: String,
    pre: i64,
    store: Arc<EventStore>,
    /// Events in progress: their pre-event start must be kept.
    holds: Mutex<HashMap<String, DateTime<Local>>>,
    jobs: Mutex<Vec<Job>>,
}

#[derive(Debug, Clone)]
struct Seg {
    path: PathBuf,
    start: DateTime<Local>,
    end: DateTime<Local>,
}

impl EventBuffer {
    pub fn new(camera_dir: &Path, name: &str, ffmpeg: &str, pre_seconds: u64, store: Arc<EventStore>) -> Arc<Self> {
        Arc::new(Self {
            dir: camera_dir.join(".buffer"),
            name: name.to_string(),
            ffmpeg: ffmpeg.to_string(),
            pre: pre_seconds as i64,
            store,
            holds: Mutex::new(HashMap::new()),
            jobs: Mutex::new(Vec::new()),
        })
    }

    /// An event started: keep footage from `start - pre` on.
    pub fn hold(&self, id: &str, start: DateTime<Local>) {
        self.holds.locked().insert(id.to_string(), start);
    }

    /// An event was discarded (e.g. motion without a recognized object).
    pub fn release(&self, id: &str) {
        self.holds.locked().remove(id);
    }

    /// An event finished: build a clip from `start - pre` to `end + post`.
    pub fn finish(&self, id: &str, from: DateTime<Local>, to: DateTime<Local>) {
        self.holds.locked().remove(id);
        self.jobs.locked().push(Job { event_id: id.to_string(), from, to });
    }

    fn segments(&self) -> Vec<Seg> {
        let Ok(rd) = std::fs::read_dir(&self.dir) else {
            return vec![];
        };
        let mut v: Vec<(PathBuf, DateTime<Local>)> = rd
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                let name = p.file_name()?.to_str()?.to_string();
                name.strip_prefix(&format!("{PREFIX}_"))?;
                Some((p, crate::storage::parse_start(&name)?))
            })
            .collect();
        v.sort_by_key(|x| x.1);
        // The newest file is still being written; its end is "now".
        let n = v.len();
        (0..n).map(|i| Seg { path: v[i].0.clone(), start: v[i].1, end: if i + 1 < n { v[i + 1].1 } else { Local::now() } }).collect()
    }

    pub async fn run(self: Arc<Self>, cancel: CancellationToken) {
        let mut tick = tokio::time::interval(Duration::from_secs(3));
        loop {
            tokio::select! {
                _ = tick.tick() => self.tick(false).await,
                _ = cancel.cancelled() => {
                    // Shutting down: wait for the recorder to close its last
                    // file, then save clips for every finished event.
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    if self.jobs.locked().is_empty() {
                        return;
                    }
                    tokio::time::sleep(Duration::from_secs(6)).await;
                    self.tick(true).await;
                    return;
                }
            }
        }
    }

    /// `stopping`: the recorder has stopped, so every file is complete.
    async fn tick(&self, stopping: bool) {
        let segs = self.segments();
        let Some(newest) = segs.last() else { return };
        let writing_start = if stopping { Local::now() + CDuration::days(1) } else { newest.start };
        let complete = if stopping { segs.len() } else { segs.len() - 1 };

        // Build clips whose time range is fully written.
        let ready: Vec<Job> = {
            let mut jobs = self.jobs.locked();
            let (ready, wait): (Vec<Job>, Vec<Job>) = jobs.drain(..).partition(|j| j.to <= writing_start);
            *jobs = wait;
            ready
        };
        for job in ready {
            let parts: Vec<Seg> = segs[..complete].iter().filter(|s| s.end > job.from && s.start < job.to).cloned().collect();
            if parts.is_empty() {
                warn!("[{}] no buffered video for event {}", self.name, job.event_id);
                continue;
            }
            match self.build_clip(&job.event_id, &parts).await {
                Ok(name) => {
                    self.store.edit(&job.event_id, |e| (e.clip, e.clip_start) = (Some(name), Some(parts[0].start)));
                }
                Err(e) => warn!("[{}] could not save event clip: {e:#}", self.name),
            }
        }

        // Delete buffer files nobody needs any more.
        let now = Local::now();
        let keep_from = {
            let holds = self.holds.locked();
            let jobs = self.jobs.locked();
            let mut t = now - CDuration::seconds(self.pre + 5);
            for h in holds.values() {
                t = t.min(*h - CDuration::seconds(self.pre + 5));
            }
            for j in jobs.iter() {
                t = t.min(j.from);
            }
            t
        };
        for s in &segs[..complete] {
            if s.end < keep_from {
                let _ = std::fs::remove_file(&s.path);
            }
        }
    }

    async fn build_clip(&self, event_id: &str, parts: &[Seg]) -> anyhow::Result<String> {
        let out_dir = self.store.dir().to_path_buf();
        std::fs::create_dir_all(&out_dir).map_err(crate::oswhy::failed("can't make", &out_dir))?;
        let name = format!("{event_id}.mp4");
        // Written under a temporary name and renamed when complete, so a
        // crash or power cut never leaves a broken clip behind.
        let part = out_dir.join(format!("{event_id}{}", crate::mp4fix::PART_SUFFIX));
        let list = self.dir.join(format!("{event_id}.txt"));
        let text: String = parts.iter().map(|p| format!("file '{}'\n", crate::ffmpeg::concat_path(&p.path))).collect();
        std::fs::write(&list, text).map_err(crate::oswhy::failed("can't write", &list))?;
        let mut cmd = crate::load::cmd(&self.ffmpeg);
        cmd.args(["-hide_banner", "-loglevel", "error", "-y", "-f", "concat", "-safe", "0", "-i"])
            .arg(&list)
            .args(["-c", "copy", "-movflags", "+faststart"])
            .args(crate::ffmpeg::hevc_tag(&self.ffmpeg, &parts[0].path).await)
            .arg(&part)
            .stdin(std::process::Stdio::null());
        let made = match crate::ran::output(&mut cmd, Duration::from_secs(300)).await {
            Ok(out) if !out.status.success() => Err(anyhow::anyhow!("{}", String::from_utf8_lossy(&out.stderr).lines().next().unwrap_or("ffmpeg failed"))),
            out => out.map(drop),
        };
        // (Nothing is left of one that failed, was too slow, or couldn't be started.)
        let _ = std::fs::remove_file(&list);
        if let Err(e) = made {
            let _ = std::fs::remove_file(&part);
            return Err(e);
        }
        crate::mp4fix::commit(&part, &out_dir.join(&name)).map_err(crate::oswhy::failed("can't save", &out_dir.join(&name)))?;
        let secs = (parts[parts.len() - 1].end - parts[0].start).num_seconds();
        info!(target: "event", "[{}] saved {}s full-quality clip for event {}", self.name, secs, event_id);
        Ok(name)
    }
}
