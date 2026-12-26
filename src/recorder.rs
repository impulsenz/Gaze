//! Continuous/scheduled recording for one camera: supervises an ffmpeg
//! process that writes fixed-length MP4 files, restarting it if it dies or
//! stalls, and falling back from GPU to CPU if hardware encoding fails.

use crate::address::{mask_url, redact};
use crate::clock::{DateTime, Local};
use crate::config::CameraConfig;
use crate::ffmpeg;
use crate::manager::RuntimeEnv;
use crate::sync::MutexExt;
use bytes::Bytes;
use serde::Serialize;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Child;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

/// No new video for this long means the stream is considered stalled.
const STALL_TIMEOUT: Duration = Duration::from_secs(30);
/// Between tries when recording itself fails, up to `MAX_BACKOFF`. (A camera that is off or drops out is waited for by
/// its connection: `Relay::run`.)
const FIRST_BACKOFF: Duration = Duration::from_secs(2);
const MAX_BACKOFF: Duration = Duration::from_secs(60);
/// When ffmpeg says that something is wrong, it ends within this time or goes on.
const MAY_END: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RecState {
    /// Not recording because of the camera's mode/schedule or because it is paused.
    Idle,
    Connecting,
    Recording,
    Retrying,
}

#[derive(Debug, Clone, Serialize)]
pub struct RecStatus {
    pub state: RecState,
    /// Recording manually paused from the UI (until resumed or restart).
    pub paused: bool,
    /// Whether the mode/schedule currently calls for recording.
    pub scheduled: bool,
    pub since: Option<DateTime<Local>>,
    pub recorded_seconds: f64,
    pub restarts: u32,
    pub last_error: Option<String>,
    /// Description of the GPU pipeline in use, if any.
    pub gpu: Option<String>,
    /// GPU failed and recording switched to the CPU.
    pub gpu_fallback: bool,
    /// Why the GPU failed.
    pub gpu_error: Option<String>,
    /// When it last couldn't keep up with the camera, and what there was to see of it.
    #[serde(skip)]
    pub too_slow: Option<(Instant, String)>,
}

struct Inner {
    status: RecStatus,
    last_progress: Instant,
    /// Seconds of video recorded since this recorder was made (all its files).
    total: f64,
}

/// What one recorder writes.
#[derive(Clone)]
pub struct RecSpec {
    /// "continuous" or "buffer" (shown in logs).
    pub label: &'static str,
    /// Shared camera connection this recorder reads from.
    pub relay: Arc<crate::relay::Relay>,
    pub dir: std::path::PathBuf,
    /// File name prefix (files are `<prefix>_YYYY-MM-DD_HH-MM-SS.mp4`).
    pub prefix: String,
    pub segment_seconds: u64,
}

pub struct Recorder {
    cam: CameraConfig,
    spec: RecSpec,
    env: Arc<RuntimeEnv>,
    want: watch::Sender<bool>,
    paused: AtomicBool,
    use_gpu: AtomicBool,
    inner: Mutex<Inner>,
    cancel: CancellationToken,
}

impl Recorder {
    pub fn new(cam: CameraConfig, spec: RecSpec, env: Arc<RuntimeEnv>, cancel: CancellationToken) -> Arc<Self> {
        let use_gpu = cam.reencode() && env.hardware.uses_gpu();
        Arc::new(Self {
            cam,
            spec,
            env,
            want: watch::Sender::new(false),
            paused: AtomicBool::new(false),
            use_gpu: AtomicBool::new(use_gpu),
            inner: Mutex::new(Inner {
                status: RecStatus {
                    state: RecState::Idle,
                    paused: false,
                    scheduled: false,
                    since: None,
                    recorded_seconds: 0.0,
                    restarts: 0,
                    last_error: None,
                    gpu: None,
                    gpu_fallback: false,
                    gpu_error: None,
                    too_slow: None,
                },
                last_progress: Instant::now(),
                total: 0.0,
            }),
            cancel,
        })
    }

    /// What it records ("recording", "event buffer"), as the log says it.
    pub fn label(&self) -> &'static str {
        self.spec.label
    }

    /// Seconds of video recorded since the camera was started or changed.
    pub fn recorded_total(&self) -> f64 {
        self.inner.locked().total
    }

    pub fn pause(&self) {
        self.paused.store(true, Ordering::SeqCst);
        self.reevaluate();
    }

    pub fn resume(&self) {
        self.paused.store(false, Ordering::SeqCst);
        self.reevaluate();
    }

    pub fn status(&self) -> RecStatus {
        self.inner.locked().status.clone()
    }

    /// Recompute whether we should be recording right now.
    fn reevaluate(&self) {
        let scheduled = self.cam.wants_recording(Local::now().naive_local());
        let paused = self.paused.load(Ordering::SeqCst);
        self.update(|s| {
            s.scheduled = scheduled;
            s.paused = paused;
        });
        self.want.send_if_modified(|w| {
            let new = scheduled && !paused;
            let changed = *w != new;
            *w = new;
            changed
        });
    }

    fn update(&self, f: impl FnOnce(&mut RecStatus)) {
        f(&mut self.inner.locked().status);
    }

    fn set_state(&self, state: RecState) {
        self.update(|s| {
            s.state = state;
            if state != RecState::Recording {
                s.since = None;
            }
        });
    }

    fn spawn_ffmpeg(&self, use_gpu: bool) -> anyhow::Result<(Child, Arc<crate::ran::Said>, Option<String>)> {
        let cam = &self.cam;
        let env = &self.env;
        let spec = &self.spec;
        std::fs::create_dir_all(&spec.dir).map_err(crate::oswhy::failed("can't make the folder", &spec.dir))?;
        // Named in UTC where this ffmpeg can (no name repeats when the
        // clocks go back; see storage::utc_names).
        let utc = crate::storage::utc_names(&env.ffmpeg_path);
        let pattern = spec.dir.join(format!("{}_%Y-%m-%d_%H-%M-%S{}.mp4", spec.prefix, if utc { "Z" } else { "" }));

        let mut cmd = crate::load::cmd(&env.ffmpeg_path);
        if utc {
            // ffmpeg names files (and cuts them on the clock) by local time:
            // here that is UTC. Nothing else it does here reads the clock.
            cmd.env("TZ", "UTC0");
        }
        // Input comes from the shared camera connection via stdin.
        cmd.args(["-hide_banner", "-loglevel", "error", "-nostats", "-progress", "pipe:1"]);

        let mut gpu_desc = None;
        let mut out_args = vec!["-c:v".to_string(), "copy".to_string()];
        // Copied H.265 must be tagged "hvc1" or Apple devices (Safari) refuse to play it.
        if self.spec.relay.info().is_some_and(|i| i.codec == "hevc") {
            out_args.extend(["-tag:v".to_string(), "hvc1".to_string()]);
        }
        if cam.reencode() {
            let hw = &env.hardware;
            let use_gpu = use_gpu && !crate::load::gpu_too_busy(&format!("{} recording conversion", cam.name));
            let (encoder, keep) = if use_gpu {
                // Privacy boxes are drawn on frames in memory: not on the GPU.
                (hw.resolved_encoder(), ffmpeg::full_gpu_pipeline(hw) && cam.privacy.is_empty())
            } else {
                ("libx264", false)
            };
            if use_gpu {
                cmd.args(ffmpeg::decode_args(hw, keep));
                gpu_desc = Some(match hw.hwaccel.as_str() {
                    "none" => format!("{encoder} (CPU decode)"),
                    d => format!("{d} decode → {encoder}"),
                });
            }
            out_args = ffmpeg::encoder_args(encoder, keep);
            if cam.record_fps > 0 {
                out_args.extend(["-r".to_string(), cam.record_fps.to_string()]);
            }
            if let Some(f) = cam.privacy_filter() {
                out_args.extend(["-vf".to_string(), f]);
            }
        }
        cmd.args(["-fflags", "+genpts"]).args(self.spec.relay.input_args()).args(["-map", "0:v:0"]);
        if cam.record_audio {
            // Sound kept as it comes when it's AAC; otherwise (G.711, G.726 …,
            // common on cameras) made AAC — light work — so the recordings
            // stream in the browser: it can't play other sound in them, and
            // refused the whole recording ("codec" errors, black cameras).
            let aac = self.spec.relay.audio().is_some_and(|a| a.is_empty() || a.trim_start().starts_with("aac"));
            if aac {
                cmd.args(["-map", "0:a:0?", "-c:a", "copy"]);
            } else {
                cmd.args(["-map", "0:a:0?", "-c:a", "aac", "-b:a", "64k"]);
            }
        } else {
            cmd.arg("-an");
        }
        cmd.args(out_args)
            .args(["-f", "segment", "-segment_time", &spec.segment_seconds.to_string()])
            .args(["-segment_atclocktime", "1", "-segment_format", "mp4"])
            // Fragmented MP4: files stay playable even if power is lost mid-recording.
            .args(["-segment_format_options", "movflags=+frag_keyframe+empty_moov+default_base_moof"])
            .args(["-reset_timestamps", "1", "-strftime", "1"])
            .arg(pattern)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let (child, said) = crate::ran::start(&mut cmd, &format!("[{}] {}", self.cam.name, self.spec.label))?;
        Ok((child, said, gpu_desc))
    }

    /// Runs until the camera is removed or reconfigured.
    pub async fn run(self: Arc<Self>) {
        let schedule = async {
            let mut tick = tokio::time::interval(Duration::from_secs(10));
            loop {
                tick.tick().await;
                self.reevaluate();
            }
        };
        tokio::select! {
            _ = self.clone().record() => {}
            _ = schedule => {}
        }
    }

    /// Wait until the camera sends video: its beginning (a new connection starts with several seconds at once, all of
    /// them to be recorded), and the rest as it comes. `None`: recording isn't wanted any more.
    async fn camera_sends(&self, want: &mut watch::Receiver<bool>) -> Option<(Bytes, crate::relay::Video)> {
        loop {
            // (Being subscribed is what makes the connection try.)
            let mut video = self.spec.relay.subscribe();
            tokio::select! {
                d = video.recv() => if let Some(first) = d { return Some((first, video)) },
                _ = wait_until_false(want) => return None,
                _ = self.cancel.cancelled() => return None,
            }
            // It couldn't connect, or lost the camera again.
            if let Some(e) = self.spec.relay.status().error {
                self.update(|s| s.last_error = Some(e));
            }
            self.set_state(RecState::Retrying);
        }
    }

    /// Supervisor loop.
    async fn record(self: Arc<Self>) {
        self.reevaluate();
        let mut want = self.want.subscribe();
        let mut backoff = FIRST_BACKOFF;
        let mut quick_failures = 0u32;
        let tag = format!("[{}] {}", self.cam.name, self.spec.label);

        loop {
            // Wait until recording is wanted.
            while !*want.borrow_and_update() {
                self.set_state(RecState::Idle);
                tokio::select! {
                    r = want.changed() => if r.is_err() { return },
                    _ = self.cancel.cancelled() => { self.set_state(RecState::Idle); return }
                }
            }

            self.set_state(RecState::Connecting);
            let Some((first, video)) = self.camera_sends(&mut want).await else {
                if self.cancel.is_cancelled() {
                    self.set_state(RecState::Idle);
                    return;
                }
                continue;
            };
            let connection = self.spec.relay.status().connects;
            // Learn the stream's codec first (needed to tag H.265 correctly).
            if self.spec.relay.info().is_none() {
                tokio::select! {
                    _ = self.spec.relay.wait_info(Duration::from_secs(15)) => {}
                    _ = self.cancel.cancelled() => { self.set_state(RecState::Idle); return; }
                }
            }
            let use_gpu = self.use_gpu.load(Ordering::SeqCst);
            info!("{tag}: starting ({})", mask_url(self.spec.relay.url()));
            let (mut child, said, gpu_desc) = match self.spawn_ffmpeg(use_gpu) {
                Ok(c) => c,
                Err(e) => {
                    let msg = format!("failed to start ffmpeg: {e:#}");
                    warn!("{tag}: {msg}");
                    self.update(|s| s.last_error = Some(msg));
                    self.set_state(RecState::Retrying);
                    if !self.wait_or_disabled(&mut want, backoff).await {
                        return;
                    }
                    backoff = (backoff * 2).min(MAX_BACKOFF);
                    continue;
                }
            };
            // Converting on the CPU only because the GPU was busy: go back
            // to the GPU once it's quiet again.
            let moved_off_gpu = use_gpu && self.cam.reencode() && gpu_desc.is_none();
            let mut back = crate::load::BackToGpu::default();
            self.update(|s| {
                s.gpu = gpu_desc;
                s.recorded_seconds = 0.0;
            });
            // Feed the camera stream in; closing it makes ffmpeg finish its file.
            let stop_feed = CancellationToken::new();
            let (behind, mut late) = (video.behind(), 0);
            let _feeder = child.stdin.take().map(|stdin| crate::relay::feed_all(first, video, stdin, stop_feed.clone(), &said));
            self.inner.locked().last_progress = Instant::now();
            if let Some(stdout) = child.stdout.take() {
                tokio::spawn(self.clone().read_progress(stdout));
            }
            let mut errors = child.stderr.take().map(|stderr| tokio::spawn(self.clone().read_errors(stderr, said.clone())));

            let mut watchdog = tokio::time::interval(Duration::from_secs(5));
            let outcome = loop {
                tokio::select! {
                    res = child.wait() => break Exit::Died(res.map(crate::ran::ended).unwrap_or_else(|e| e.to_string())),
                    _ = wait_until_false(&mut want) => break Exit::Stopped,
                    _ = self.cancel.cancelled() => break Exit::Cancelled,
                    _ = watchdog.tick() => {
                        if self.inner.locked().last_progress.elapsed() > STALL_TIMEOUT {
                            break Exit::Stalled;
                        }
                        // Too slow: it gets no more video, and first has to write what still waits for it.
                        if let Some(how) = behind.get() {
                            late += 1;
                            if late == 2 {
                                warn!(detail = how, "{tag}: it can't keep up with the camera's video: what comes now is lost, until it has written what waits for it");
                                self.update(|s| s.too_slow = Some((Instant::now(), format!("{}: {how}", crate::relay::TOO_SLOW))));
                            }
                        }
                        if moved_off_gpu && back.ready(&format!("{} recording conversion", self.cam.name)) {
                            break Exit::BackToGpu;
                        }
                    }
                }
            };

            let stalled = matches!(outcome, Exit::Stalled);
            let mut stuck = false;
            let reason = match outcome {
                Exit::Stopped | Exit::Cancelled => {
                    info!("{tag}: stopping");
                    graceful_stop(&mut child, &stop_feed).await;
                    self.warn_of(last_words(&mut errors).await);
                    self.set_state(RecState::Idle);
                    if matches!(outcome, Exit::Cancelled) {
                        return;
                    }
                    continue;
                }
                // Finish the file cleanly and start again at once, on the GPU.
                Exit::BackToGpu => {
                    graceful_stop(&mut child, &stop_feed).await;
                    self.warn_of(last_words(&mut errors).await);
                    continue;
                }
                Exit::Died(how) => match last_words(&mut errors).await.first() {
                    Some(why) => format!("ffmpeg {how}: {why}"),
                    None => format!("ffmpeg {how}"),
                },
                Exit::Stalled => {
                    // (One that waits for a drive that hangs can't be ended.)
                    stuck = tokio::time::timeout(Duration::from_secs(5), child.kill()).await.is_err();
                    format!("its ffmpeg wrote nothing for {} s", STALL_TIMEOUT.as_secs())
                }
            };
            // It couldn't keep up with the camera?
            let slow = said.was_cut_off();
            // It recorded, or it was the camera that dropped out (its connection does the waiting then, however short it
            // was): it goes on as soon as the camera sends again. (One that hangs has another reason: when the camera is
            // gone, ffmpeg ends at once.)
            let dropped = !stalled && slow.is_none() && self.spec.relay.dropped(connection);
            // Or is it the drive? (ffmpeg's own words hardly say.)
            let place = if dropped { None } else { crate::oswhy::place(&self.spec.dir, &said.text()).await };
            if place.as_ref().is_some_and(|p| p.full) {
                crate::storage::ROOM_NEEDED.notify_one();
            }
            let place = place.map(|p| p.why);
            let reason = slow.map_or(reason, |(why, _)| why.to_string());
            let reason = place.as_ref().map_or(reason.clone(), |p| format!("{p} ({reason})"));
            // (The numbers are for the log's details, and for the page.)
            let (mut in_full, mut report) = (reason.clone(), said.report());
            if let Some((_, how)) = slow {
                in_full = format!("{reason}: {how}");
                if place.is_none() {
                    in_full = format!("{in_full}; {}", crate::oswhy::speed(&self.spec.dir).await);
                }
                report = format!("{in_full}\n{report}");
                self.update(|s| s.too_slow = Some((Instant::now(), in_full.clone())));
            }
            if dropped || self.status().recorded_seconds >= crate::relay::WORKED.as_secs_f64() {
                backoff = FIRST_BACKOFF;
            }
            if dropped {
                info!("{tag}: the camera's video ended; it goes on when that is back");
            } else {
                warn!(detail = report, "{tag}: {reason}; retrying in {}s", backoff.as_secs());
            }
            if stuck {
                warn!("{tag}: its ffmpeg can't even be ended: it waits for the drive. Recording goes on as soon as the drive answers.");
                self.set_state(RecState::Retrying);
                tokio::select! {
                    _ = child.wait() => info!("{tag}: the drive answers again"),
                    _ = self.cancel.cancelled() => { self.set_state(RecState::Idle); return }
                }
            }
            // The file it was writing may end mid-way: make it playable (during the wait; before anything writes there again).
            let repair = {
                let (dir, prefix) = (self.spec.dir.clone(), self.spec.prefix.clone());
                tokio::task::spawn_blocking(move || crate::mp4fix::repair_recent(&dir, &prefix, 30))
            };

            // GPU fallback: two failures in a row before any video was
            // recorded while using the GPU → switch this camera to the CPU.
            let reached_recording = self.status().since.is_some();
            if reached_recording {
                quick_failures = 0;
            } else if use_gpu && !dropped {
                quick_failures += 1;
                if quick_failures >= 2 {
                    self.use_gpu.store(false, Ordering::SeqCst);
                    let err = self.status().last_error.unwrap_or_default();
                    warn!("{tag}: GPU acceleration failed, switching to CPU");
                    self.update(|s| {
                        s.gpu_fallback = true;
                        s.gpu_error = Some(err);
                    });
                    backoff = FIRST_BACKOFF;
                }
            }

            self.update(|s| {
                s.restarts += 1;
                if s.last_error.is_none() || stalled || place.is_some() || slow.is_some() {
                    s.last_error = Some(place.unwrap_or(in_full));
                }
            });
            self.set_state(RecState::Retrying);
            let go_on = self.wait_or_disabled(&mut want, backoff).await;
            let _ = repair.await;
            if !go_on {
                return;
            }
            backoff = (backoff * 2).min(MAX_BACKOFF);
        }
    }

    /// Sleep for the backoff unless recording is turned off. Returns false if cancelled.
    async fn wait_or_disabled(&self, want: &mut watch::Receiver<bool>, d: Duration) -> bool {
        tokio::select! {
            _ = tokio::time::sleep(d) => true,
            _ = wait_until_false(want) => true,
            _ = self.cancel.cancelled() => { self.set_state(RecState::Idle); false }
        }
    }

    /// Parse `-progress` output. With stream copy there is no frame count, so
    /// advancing output time is the signal that video is arriving.
    async fn read_progress(self: Arc<Self>, stdout: tokio::process::ChildStdout) {
        let mut lines = BufReader::new(stdout).lines();
        let mut last_us = 0i64;
        while let Ok(Some(line)) = lines.next_line().await {
            let Some(value) = line.strip_prefix("out_time_us=") else {
                continue;
            };
            let us: i64 = value.trim().parse().unwrap_or(0);
            if us > last_us {
                let mut inner = self.inner.locked();
                inner.total += (us - last_us) as f64 / 1e6;
                last_us = us;
                inner.last_progress = Instant::now();
                let s = &mut inner.status;
                s.recorded_seconds = us as f64 / 1e6;
                if s.state == RecState::Connecting || s.state == RecState::Retrying {
                    s.state = RecState::Recording;
                    s.since = Some(Local::now());
                    s.last_error = None;
                    info!("[{}] {}: recording", self.cam.name, self.spec.label);
                }
            }
        }
    }

    /// What ffmpeg says goes into the log a moment later: when it ends right after, that is told in one warning with
    /// all of it. Returns its last words, not logged yet.
    async fn read_errors(self: Arc<Self>, stderr: tokio::process::ChildStderr, said: Arc<crate::ran::Said>) -> Vec<String> {
        let mut lines = BufReader::new(stderr).lines();
        let mut first = true;
        let mut filter = ffmpeg::StderrFilter::default();
        let (mut waiting, mut since) = (Vec::new(), Instant::now());
        loop {
            if !waiting.is_empty() && since.elapsed() >= MAY_END {
                self.warn_of(std::mem::take(&mut waiting));
            }
            let wait = if waiting.is_empty() { Duration::MAX } else { MAY_END.saturating_sub(since.elapsed()) };
            let raw = match tokio::time::timeout(wait, lines.next_line()).await {
                Ok(Ok(Some(raw))) => raw,
                Ok(_) => break,
                Err(_) => continue,
            };
            said.add(&raw);
            if let Some(s) = filter.summary(false) {
                info!("[{}] {}: {s}", self.cam.name, self.spec.label);
            }
            let Some(line) = filter.filter(&raw) else {
                continue;
            };
            // ffmpeg echoes the input URL in errors; never leak the password.
            let line = redact(&redact(&line, &self.cam.url), &self.cam.live_url);
            // The first line of a failing start names the cause; while recording,
            // the latest message is the relevant one.
            let recording = self.status().state == RecState::Recording;
            if first || recording {
                self.update(|s| s.last_error = Some(line.clone()));
            }
            first = false;
            if waiting.is_empty() {
                since = Instant::now();
            }
            waiting.push(line);
        }
        if let Some(s) = filter.summary(true) {
            info!("[{}] {}: {s}", self.cam.name, self.spec.label);
        }
        waiting
    }

    fn warn_of(&self, lines: Vec<String>) {
        for line in lines {
            warn!("[{}] ffmpeg: {line}", self.cam.name);
        }
    }
}

enum Exit {
    Died(String),
    Stalled,
    Stopped,
    Cancelled,
    BackToGpu,
}

/// What ffmpeg said right before it ended (it may still be on its way).
async fn last_words(errors: &mut Option<tokio::task::JoinHandle<Vec<String>>>) -> Vec<String> {
    let Some(errors) = errors.take() else { return Vec::new() };
    tokio::time::timeout(Duration::from_secs(1), errors).await.ok().and_then(Result::ok).unwrap_or_default()
}

/// Ask ffmpeg to quit cleanly (so the current file is finalized), then kill it.
async fn graceful_stop(child: &mut Child, stop_feed: &CancellationToken) {
    // End of input: ffmpeg writes out the rest of the file and exits.
    stop_feed.cancel();
    if tokio::time::timeout(Duration::from_secs(5), child.wait()).await.is_err() {
        let _ = child.kill().await;
    }
}

async fn wait_until_false(want: &mut watch::Receiver<bool>) {
    loop {
        if !*want.borrow_and_update() {
            return;
        }
        if want.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}
