//! Live view for one camera: a shared ffmpeg process decodes the stream
//! (optionally on the GPU) into JPEG frames. Browsers either hold an MJPEG
//! stream open or poll single frames (used by the multi-camera grid).
//! The process only runs while somebody is watching.

use crate::address::redact;
use crate::config::CameraConfig;
use crate::ffmpeg;
use crate::manager::RuntimeEnv;
use crate::sync::MutexExt;
use anyhow::{Context, Result, bail};
use bytes::{Bytes, BytesMut};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

/// Keep the stream running this long after the last polled frame.
const POLL_KEEPALIVE: Duration = Duration::from_secs(10);
/// A grid picture goes on this long after the last viewer left (its own decoder costs a little; starting one for
/// every camera each time the page opens is what took seconds). The full-quality picture stops sooner.
const LINGER_SUB: Duration = Duration::from_secs(120);
const LINGER_MAIN: Duration = Duration::from_secs(15);

pub type Frame = Option<(Instant, Bytes)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Quality {
    /// Sub-stream (falls back to the main stream), used for the grid.
    Sub,
    /// Main stream in full quality, used when a camera is opened.
    Main,
}

pub struct Live {
    cam: CameraConfig,
    relay: Arc<crate::relay::Relay>,
    /// For the sub-stream: reuse the motion detector's decoded frames
    /// instead of decoding the stream a second time.
    detector: Option<Arc<crate::detect::Detector>>,
    pub quality: Quality,
    fps: Mutex<(u32, Instant, f32)>,
    env: Arc<RuntimeEnv>,
    tx: watch::Sender<Frame>,
    running: Mutex<bool>,
    last_poll: Mutex<Instant>,
    /// When someone was last watching (the stream goes on a while after, see `LINGER_SUB`).
    last_seen: Mutex<Instant>,
    use_gpu: AtomicBool,
    cancel: CancellationToken,
    /// Per-camera live-view options; changing them restarts only the live stream.
    view: Mutex<crate::config::ViewConfig>,
    view_changed: tokio::sync::Notify,
    /// Settings → Live view & display (rate, width, picture quality): changed while it
    /// runs (`set_live`), restarting only this live stream, never recording.
    settings: Mutex<crate::config::LiveConfig>,
    /// Faster rates asked for by open camera links (Smart home → each
    /// camera's link, `?fps=`): the stream runs at the fastest while any is open.
    boosts: Mutex<Vec<(u64, u32)>>,
}

/// Highest rate a camera link may ask for.
pub const BOOST_MAX: u32 = 30;

/// Passes on at most so many pictures a second, evenly. (Counted from when each one was due, not from when the last one
/// came: pictures that come at just this rate, some a moment early, all pass. Before, 5 a second became 3.)
pub struct Pace {
    gap: Duration,
    due: Option<Instant>,
}

impl Pace {
    pub fn new(fps: f32) -> Self {
        Self { gap: Duration::from_secs_f32(1.0 / fps.clamp(0.2, BOOST_MAX as f32)), due: None }
    }

    pub fn pass(&mut self, now: Instant) -> bool {
        let due = self.due.unwrap_or(now);
        if now + self.gap / 2 < due {
            return false;
        }
        // (After a pause it doesn't make up for what it missed.)
        self.due = Some(if due + self.gap / 2 < now { now } else { due } + self.gap);
        true
    }
}

/// Keeps a faster rate while it lives (see `Live::boost`).
pub struct Boost {
    live: Arc<Live>,
    id: u64,
}

impl Drop for Boost {
    fn drop(&mut self) {
        let before = self.live.target_fps();
        self.live.boosts.locked().retain(|(i, _)| *i != self.id);
        if self.live.target_fps() != before {
            self.live.view_changed.notify_waiters();
        }
    }
}

impl Live {
    pub fn new(
        cam: CameraConfig,
        env: Arc<RuntimeEnv>,
        settings: crate::config::LiveConfig,
        quality: Quality,
        relay: Arc<crate::relay::Relay>,
        detector: Option<Arc<crate::detect::Detector>>,
        cancel: CancellationToken,
    ) -> Arc<Self> {
        // The GPU is only worth it for full-quality streams (see HardwareConfig).
        let use_gpu = env.hardware.hwaccel != "none" && (quality == Quality::Main || env.hardware.gpu_substreams);
        let cam_view = cam.view.clone();
        Arc::new(Self {
            cam,
            relay,
            detector,
            quality,
            fps: Mutex::new((0, Instant::now(), 0.0)),
            env,
            tx: watch::Sender::new(None),
            running: Mutex::new(false),
            last_poll: Mutex::new(Instant::now() - POLL_KEEPALIVE),
            last_seen: Mutex::new(Instant::now() - LINGER_SUB),
            use_gpu: AtomicBool::new(use_gpu),
            view: Mutex::new(cam_view),
            view_changed: tokio::sync::Notify::new(),
            settings: Mutex::new(settings),
            boosts: Mutex::new(Vec::new()),
            cancel,
        })
    }

    pub fn viewers(&self) -> usize {
        self.tx.receiver_count()
    }

    /// Frames per second currently produced (0 when idle).
    pub fn fps(&self) -> f32 {
        let f = self.fps.locked();
        if f.1.elapsed() > Duration::from_secs(5) { 0.0 } else { f.2 }
    }

    /// Frames per second this stream is produced at. (Set to the camera's own rate, it still runs at an easy one until
    /// somebody watches these pictures, see `boost`: a single picture, or the moment before the video plays, needs no
    /// more, and the grid's then come from motion detection without a program of their own.)
    pub fn target_fps(&self) -> u32 {
        let set = self.view_fps();
        let base = match self.quality {
            _ if set > 0 => set,
            Quality::Sub => 5,
            Quality::Main => 15,
        };
        let boost = self.boosts.locked().iter().map(|(_, f)| *f).max().unwrap_or(0);
        base.max(boost)
    }

    /// The rate chosen for this view (0 = the camera's own).
    fn view_fps(&self) -> u32 {
        let v = self.view.locked();
        match self.quality {
            Quality::Sub if v.grid_fps > 0 => v.grid_fps,
            Quality::Sub => self.settings.locked().fps,
            Quality::Main if v.hd_fps > 0 => v.hd_fps,
            Quality::Main => self.settings.locked().hd_fps,
        }
    }

    /// The rate for somebody who watches and asks for no other.
    pub fn watch_fps(&self) -> u32 {
        match self.view_fps() {
            0 => BOOST_MAX,
            n => n,
        }
    }

    /// Run at least `fps` (up to `BOOST_MAX`) while the returned guard lives:
    /// a camera link asking for smoother video than the live view uses.
    pub fn boost(self: &Arc<Self>, fps: u32) -> Boost {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let before = self.target_fps();
        self.boosts.locked().push((id, fps.clamp(1, BOOST_MAX)));
        if self.target_fps() != before {
            self.view_changed.notify_waiters();
        }
        Boost { live: self.clone(), id }
    }

    /// Apply new live-view options (restarts this stream if the rate changes).
    pub fn set_view(&self, v: crate::config::ViewConfig) {
        let before = self.target_fps();
        *self.view.locked() = v;
        if self.target_fps() != before {
            self.view_changed.notify_waiters();
        }
    }

    /// New values of Settings → Live view & display: this stream starts again with them
    /// (if any changed), the camera's recording is left alone.
    pub fn set_live(&self, l: crate::config::LiveConfig) {
        let changed = {
            let mut cur = self.settings.locked();
            let changed = *cur != l;
            *cur = l;
            changed
        };
        if changed {
            self.view_changed.notify_waiters();
        }
    }

    fn q(&self) -> &'static str {
        match self.quality {
            Quality::Sub => "sub-stream",
            Quality::Main => "HD",
        }
    }

    fn url(&self) -> &str {
        match self.quality {
            Quality::Sub => self.cam.live_url(),
            Quality::Main => &self.cam.url,
        }
    }

    fn ensure_running(self: &Arc<Self>) {
        let mut running = self.running.locked();
        if !*running && !self.cancel.is_cancelled() {
            *running = true;
            tokio::spawn(self.clone().produce());
        }
    }

    /// Subscribe to live frames (for an MJPEG stream).
    pub fn subscribe(self: &Arc<Self>) -> watch::Receiver<Frame> {
        let rx = self.tx.subscribe();
        self.ensure_running();
        rx
    }

    /// The latest frame, waiting briefly for one if the stream is just starting.
    pub async fn frame(self: &Arc<Self>) -> Result<Bytes> {
        *self.last_poll.locked() = Instant::now();
        let mut rx = self.tx.subscribe();
        self.ensure_running();
        let fresh = |f: &Frame| f.as_ref().is_some_and(|(at, _)| at.elapsed() < Duration::from_secs(3));
        let frame = tokio::time::timeout(Duration::from_secs(10), rx.wait_for(fresh)).await.context("no picture from camera yet")?.context("camera removed")?;
        frame.as_ref().map(|(_, jpg)| jpg.clone()).context("no picture from camera yet")
    }

    /// A full-resolution JPEG from the main stream, of this moment: the
    /// camera's next full picture (keyframe), not the last one it sent
    /// (that could be seconds old). Only that one frame is decoded.
    pub async fn snapshot(&self) -> Result<Bytes> {
        // (A camera that can't be reached: said at once.)
        if self.relay.offline().is_some() {
            return Err(self.relay.no_picture(None));
        }
        // Uses the shared camera connection (no extra session on the camera).
        let mut cmd = crate::load::cmd(&self.env.ffmpeg_path);
        cmd.args(["-hide_banner", "-loglevel", "error"])
            .args(self.relay.decode_input_args())
            .args(self.cam.view_filter().map(|f| vec!["-vf".to_string(), f]).unwrap_or_default())
            .args(["-frames:v", "1", "-q:v", "2", "-f", "image2pipe", "-c:v", "mjpeg", "pipe:1"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let (mut child, said) = crate::ran::start(&mut cmd, &format!("[{}] {}: a picture", self.cam.name, self.relay.label))?;
        said.listen(child.stderr.take());
        let stop = CancellationToken::new();
        let _feed = crate::relay::feed(self.relay.subscribe(), child.stdin.take().unwrap(), stop.clone(), &said);
        let mut out = Vec::new();
        let mut stdout = child.stdout.take().unwrap();
        let r = tokio::time::timeout(Duration::from_secs(25), stdout.read_to_end(&mut out)).await;
        stop.cancel();
        let why = if out.is_empty() { said.over(&mut child).await } else { None };
        let _ = child.kill().await;
        if out.is_empty() {
            return Err(self.relay.no_picture(why.or(r.is_err().then(|| "it sent none in 25 seconds".into()))));
        }
        r.context("only a part of the picture came")??;
        Ok(Bytes::from(out))
    }

    /// Until nobody wants to see it any more.
    async fn unwanted(&self) {
        while self.wanted() {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    fn wanted(&self) -> bool {
        if self.cancel.is_cancelled() {
            return false;
        }
        if self.tx.receiver_count() > 0 {
            *self.last_seen.locked() = Instant::now();
            return true;
        }
        self.last_poll.locked().elapsed() < POLL_KEEPALIVE || self.last_seen.locked().elapsed() < if self.quality == Quality::Sub { LINGER_SUB } else { LINGER_MAIN }
    }

    async fn produce(self: Arc<Self>) {
        info!("[{}] live ({}): starting", self.cam.name, self.q());
        let mut failures = 0;
        let mut own_decoder_until = Instant::now();
        loop {
            // (Nothing to show while the camera is offline.)
            tokio::select! {
                _ = self.relay.video() => {}
                () = self.unwanted() => {}
            }
            {
                let mut running = self.running.locked();
                if !self.wanted() {
                    *running = false;
                    info!("[{}] live ({}): no viewers, stopping", self.cam.name, self.q());
                    return;
                }
            }
            let (started, connection) = (Instant::now(), self.relay.status().connects);
            let use_gpu = self.use_gpu.load(Ordering::SeqCst);
            // Prefer the detector's frames; if it has none (camera starting,
            // detection restarting), decode ourselves for a minute.
            let res = match &self.detector {
                // The detector analyses a few frames per second; faster grid
                // views need their own decoder.
                // (A fisheye camera's grid picture is flattened: its own decoder.)
                Some(d) if Instant::now() >= own_decoder_until && self.target_fps() <= self.cam.detect.fps && !self.cam.dewarp.enabled => {
                    let r = self.run_from_detector(d).await;
                    if r.is_err() {
                        own_decoder_until = Instant::now() + Duration::from_secs(60);
                    }
                    r
                }
                _ => self.run_once(use_gpu).await,
            };
            match res {
                Ok(true) => failures = 0,
                // (The camera went away, as its connection says: no fault of the graphics card.)
                _ if self.relay.dropped(connection) => {}
                Ok(false) => failures += 1,
                Err(e) => {
                    warn!("[{}] live ({}): {e:#}", self.cam.name, self.q());
                    // (Nor is it that when it has given pictures for a while.)
                    let worked = self.tx.borrow().as_ref().is_some_and(|(at, _)| at.saturating_duration_since(started) > Duration::from_secs(15));
                    failures = if worked { 0 } else { failures + 1 };
                }
            }
            if use_gpu && failures >= 2 {
                warn!("[{}] live: GPU decoding failed, switching to CPU", self.cam.name);
                self.use_gpu.store(false, Ordering::SeqCst);
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(2)) => {}
                _ = self.cancel.cancelled() => {}
            }
        }
    }

    /// JPEG-encode the motion detector's frames (no extra decoding).
    async fn run_from_detector(&self, det: &Arc<crate::detect::Detector>) -> Result<bool> {
        let mut rx = det.subscribe_frames();
        // ffmpeg's -q:v scale (2 best .. 31 worst) to JPEG quality.
        let quality = (100.0 - self.settings.locked().quality as f32 * 2.5).clamp(40.0, 95.0) as u8;
        let mut got = false;
        loop {
            tokio::select! {
                r = tokio::time::timeout(Duration::from_secs(10), rx.changed()) => {
                    r.context("no frames from motion detection")?.context("motion detection stopped")?;
                }
                _ = self.cancel.cancelled() => return Ok(got),
                _ = self.view_changed.notified() => return Ok(true),
            }
            let Some(frame) = rx.borrow_and_update().clone() else {
                continue;
            };
            let jpg = tokio::task::spawn_blocking(move || frame.jpeg(quality)).await??;
            got = true;
            self.publish(Bytes::from(jpg));
            if !self.wanted() {
                return Ok(got);
            }
        }
    }

    fn publish(&self, frame: Bytes) {
        self.tx.send_replace(Some((Instant::now(), frame)));
        let mut f = self.fps.locked();
        f.0 += 1;
        let el = f.1.elapsed().as_secs_f32();
        if el >= 2.0 {
            f.2 = f.0 as f32 / el;
            f.0 = 0;
            f.1 = Instant::now();
        }
    }

    /// Decoding on the GPU right now?
    pub fn on_gpu(&self) -> bool {
        self.use_gpu.load(Ordering::SeqCst)
    }

    /// Run ffmpeg until it fails or nobody is watching. Returns whether any frame arrived.
    async fn run_once(&self, use_gpu: bool) -> Result<bool> {
        let live = self.settings.locked().clone();
        let fps = self.target_fps();
        let width = match self.quality {
            Quality::Sub => live.width,
            // Full quality, but no wider than 1920 px to keep JPEG encoding affordable.
            Quality::Main => 1920,
        };
        // Every picture the camera sends, where that is no more than wanted (choosing pictures by the clock would repeat some).
        let _ = self.relay.wait_info(Duration::from_secs(8)).await;
        let all = self.relay.info().and_then(|i| i.fps).is_some_and(|own| own <= f64::from(fps) + 0.5);
        let mut vf: Vec<String> = self.cam.view_filter().into_iter().collect();
        if !all {
            vf.push(format!("fps={fps}"));
        }
        if width > 0 {
            vf.push(format!("scale='min({width},iw)':-2"));
        }
        let vf = if vf.is_empty() { "null".to_string() } else { vf.join(",") };
        let url = self.url().to_string();
        let mut cmd = crate::load::cmd(&self.env.ffmpeg_path);
        cmd.args(["-hide_banner", "-loglevel", "error"]);
        if use_gpu {
            cmd.args(ffmpeg::decode_args(&self.env.hardware, false));
        }
        cmd.args(self.relay.decode_input_args())
            .args(["-an", "-vf", &vf, "-q:v", &live.quality.to_string()])
            .args(if all { &["-fps_mode", "passthrough"][..] } else { &[] })
            .args(ffmpeg::LIVE_JPEG)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let (mut child, said) = crate::ran::start(&mut cmd, &format!("[{}] live ({})", self.cam.name, self.q()))?;
        let mut stdout = child.stdout.take().context("no stdout")?;
        let stop_feed = CancellationToken::new();
        let _feed = crate::relay::feed(self.relay.subscribe(), child.stdin.take().context("no stdin")?, stop_feed.clone(), &said);
        let _stop_on_exit = stop_feed.drop_guard();
        if let Some(stderr) = child.stderr.take() {
            let (name, said) = (self.cam.name.clone(), said.clone());
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                let mut filter = ffmpeg::StderrFilter::default();
                while let Ok(Some(line)) = lines.next_line().await {
                    said.add(&line);
                    if let Some(msg) = filter.filter(&line) {
                        warn!("[{name}] live ffmpeg: {}", redact(&msg, &url));
                    }
                    if let Some(s) = filter.summary(false) {
                        info!("[{name}] live view: {s}");
                    }
                }
                if let Some(s) = filter.summary(true) {
                    info!("[{name}] live view: {s}");
                }
            });
        }

        let mut buf = BytesMut::with_capacity(512 * 1024);
        let mut chunk = vec![0u8; 64 * 1024];
        let mut scan_from = 0usize;
        let mut got = false;
        loop {
            let n = tokio::select! {
                r = tokio::time::timeout(Duration::from_secs(20), stdout.read(&mut chunk)) => match r {
                    Ok(n) => n?,
                    Err(_) => {
                        said.over(&mut child).await;
                        bail!("live stream stalled: no picture for 20 s")
                    }
                },
                _ = self.cancel.cancelled() => 0,
                _ = self.view_changed.notified() => {
                    let _ = child.kill().await;
                    return Ok(true);
                }
            };
            if n == 0 {
                if self.cancel.is_cancelled() {
                    return Ok(got);
                }
                bail!("{}", said.over(&mut child).await.unwrap_or_else(|| "live ffmpeg exited".into()));
            }
            buf.extend_from_slice(&chunk[..n]);

            // Split the byte stream into JPEG images (SOI 0xFFD8 .. EOI 0xFFD9).
            while let Some(frame) = next_jpeg(&mut buf, &mut scan_from) {
                got = true;
                self.publish(frame);
            }
            if buf.len() > 8 * 1024 * 1024 {
                buf.clear();
                scan_from = 0;
            }
            if !self.wanted() {
                let _ = child.kill().await;
                return Ok(got);
            }
        }
    }
}

/// Extract the next complete JPEG from `buf`, if any.
pub fn next_jpeg(buf: &mut BytesMut, scan_from: &mut usize) -> Option<Bytes> {
    let start = buf.windows(2).position(|w| w == [0xFF, 0xD8])?;
    if start > 0 {
        let _ = buf.split_to(start);
        *scan_from = 0;
    }
    let from = (*scan_from).max(2);
    if buf.len() < from + 2 {
        return None;
    }
    match buf[from..].windows(2).position(|w| w == [0xFF, 0xD9]) {
        Some(pos) => {
            let end = from + pos + 2;
            *scan_from = 0;
            Some(buf.split_to(end).freeze())
        }
        None => {
            *scan_from = buf.len() - 1;
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pictures that come at the wanted rate all pass, also when they come a little unevenly; faster ones are thinned
    /// out evenly, and a pause isn't made up for.
    #[test]
    fn paces_pictures() {
        let start = Instant::now();
        let passed = |fps: f32, at: &[u64]| {
            let mut p = Pace::new(fps);
            at.iter().filter(|ms| p.pass(start + Duration::from_millis(**ms))).count()
        };
        let uneven: Vec<u64> = (0..50).map(|i| i * 200 + [0, 30, 10, 45, 5][i as usize % 5]).collect();
        assert_eq!(passed(5.0, &uneven), 50);
        let thirty: Vec<u64> = (0..300).map(|i| i * 100 / 3).collect();
        assert!((195..=205).contains(&passed(20.0, &thirty)), "{}", passed(20.0, &thirty));
        assert!((48..=52).contains(&passed(5.0, &thirty)));
        let pause: Vec<u64> = (0..10).chain(5000..5010).collect();
        assert_eq!(passed(5.0, &pause), 2);
    }

    #[test]
    fn splits_jpegs() {
        let mut buf = BytesMut::new();
        let mut scan = 0;
        buf.extend_from_slice(&[0x00, 0xFF, 0xD8, 1, 2, 0xFF]);
        assert!(next_jpeg(&mut buf, &mut scan).is_none());
        buf.extend_from_slice(&[0xD9, 0xFF, 0xD8, 3, 0xFF, 0xD9]);
        assert_eq!(&next_jpeg(&mut buf, &mut scan).unwrap()[..], &[0xFF, 0xD8, 1, 2, 0xFF, 0xD9]);
        assert_eq!(&next_jpeg(&mut buf, &mut scan).unwrap()[..], &[0xFF, 0xD8, 3, 0xFF, 0xD9]);
        assert!(next_jpeg(&mut buf, &mut scan).is_none());
    }
}
