//! Stream relay: exactly ONE connection to each camera stream, shared by
//! everything that needs it (recording, pre-event buffer, detection, live
//! view, snapshots).
//!
//! Many cameras (TP-Link Tapo, cheaper Hikvision/Dahua models, …) only allow
//! a couple of simultaneous RTSP sessions and answer extra ones with errors
//! such as "453 Not Enough Bandwidth" or "500 Internal Server Error". So one
//! ffmpeg process pulls the stream and re-packages it (video copied, audio
//! converted to AAC) as MPEG-TS; the NVR fans that out to local ffmpeg
//! processes through their stdin.
//!
//! The relay keeps the packets since the last keyframe, so a new consumer
//! starts with a complete picture immediately.
//!
//! What matters is the video: a camera's sound must never hold it up. ffmpeg
//! waits for the first of the sound that a camera announces, so a camera that
//! then sends none, or some that ffmpeg can't read, was never recorded: its
//! video is taken without it (`SoundPlan`). Sound that stops later is replaced
//! by silence (`silence.rs`).

use crate::address::{self, mask_url, redact};
use crate::ffmpeg::{self, StreamInfo};
use crate::ran::Said;
use crate::silence::{News, Silence};
use crate::sync::MutexExt;
use bytes::{Bytes, BytesMut};
use serde::Serialize;
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin};
use tokio::sync::{Notify, mpsc, watch};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

const TS: usize = 188;
/// Data queued for a slow consumer before it is dropped (it then restarts, and the log says that it was too slow).
const QUEUE_CHUNKS: usize = 1024;
/// Largest keyframe group kept for new consumers.
const MAX_GOP_BYTES: usize = 24 * 1024 * 1024;
/// Disconnect from the camera after nobody has needed the stream this long.
const IDLE_DISCONNECT: Duration = Duration::from_secs(20);
/// Wait before the first try after a connection ends; each failed one doubles it…
const FIRST_BACKOFF: Duration = Duration::from_secs(2);
/// …up to this long while the camera may just be restarting, and later up to `MAX_BACKOFF`.
const SOON_BACKOFF: Duration = Duration::from_secs(15);
const SOON: Duration = Duration::from_secs(600);
const MAX_BACKOFF: Duration = Duration::from_secs(60);
/// A connection that lasted this long worked: the wait starts at `FIRST_BACKOFF` again. (A camera with poor Wi-Fi that
/// drops out every minute lost half its footage to ever longer waits.)
pub const WORKED: Duration = Duration::from_secs(10);
/// A connected camera that sends no video for this long is tried again; a new connection gets longer to begin.
const SILENT: Duration = Duration::from_secs(20);
const SILENT_AT_FIRST: Duration = Duration::from_secs(45);
/// When the camera has announced its sound, the first of it has this long to come.
const SOUND_COMES: Duration = Duration::from_secs(10);
/// Sound that couldn't be taken along twice in a row: how long until the next try (each time twice as long, up to a day).
const SOUND_AGAIN: Duration = Duration::from_secs(600);
/// An older error isn't why the connection ends now.
const JUST_NOW: Duration = Duration::from_secs(15);
/// Between attempts after the camera refused the username or password.
const LOGIN_BACKOFF: Duration = Duration::from_secs(300);
/// So many failures in a row, and it is looked at more closely (whynot.rs).
const LOOK_AFTER: u32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RelayState {
    Idle,
    Connecting,
    Connected,
    Retrying,
}

#[derive(Debug, Clone, Serialize)]
pub struct RelayStatus {
    pub state: RelayState,
    pub consumers: usize,
    pub error: Option<String>,
    /// Why, in plain words, once a closer look has found out.
    pub hint: Option<String>,
    pub connects: u32,
    /// Seconds until the next connection attempt while retrying.
    pub retry_in: Option<u64>,
    /// The last connection (`connects`) that GAZE ended itself, as nobody used the video any more.
    #[serde(skip)]
    pub left: Option<u32>,
}

/// How a connection to the camera ended.
#[derive(Default)]
struct Ended {
    /// It had sent video.
    got_data: bool,
    /// What went wrong (nothing: it wasn't needed any more).
    why: Option<String>,
    /// The next one is to be made at once, another way: the reason.
    another_way: Option<&'static str>,
    /// Everything about it, for the log.
    report: String,
}

/// What ffmpeg has said about a connection so far.
#[derive(Default)]
struct Told {
    /// The error it gave last, and when.
    why: Option<(String, Instant)>,
    /// What video the camera sends, and what sound it announces (since when), as ffmpeg calls them.
    video: Option<String>,
    sound: Option<(String, Instant)>,
    /// It has come as far as its output. (For that it waits for the first of the sound.)
    output: bool,
    /// It has heard sound that isn't taken along.
    heard: bool,
}

/// What is done with a camera's sound.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Sound {
    /// It is taken along, if there is any.
    #[default]
    Taken,
    /// The camera announces some, but none came: the video is taken alone, and ffmpeg listens for it.
    Awaited,
    /// ffmpeg can't read it: the video is taken alone.
    Unreadable,
}

/// The same with how it went so far.
#[derive(Default)]
struct SoundPlan {
    now: Sound,
    /// What ffmpeg says of the sound that isn't taken along, and what the camera calls it.
    of: String,
    name: Option<String>,
    /// How often it couldn't be taken along since it last was, and when that was tried last.
    failed: u32,
    last: Option<Instant>,
    /// So many connections in a row ended by themselves before any of it came.
    early: u32,
    /// The log knows that it isn't taken along.
    said: bool,
}

impl SoundPlan {
    /// What ffmpeg is to hand on, for this.
    fn args(&self) -> Vec<&'static str> {
        let mut a = Vec::new();
        if self.now == Sound::Taken {
            // (Two channels at most: silence.rs has silence for these. And the video waits one second for the sound that
            // belongs to it, not ten.)
            a.extend(["-map", "0:a:0?", "-c:a", "aac", "-b:a", "64k", "-ar", "16000", "-af", "aformat=channel_layouts=mono|stereo"]);
            a.extend(["-max_interleave_delta", "1000000"]);
        }
        a.extend(["-f", "mpegts", "-mpegts_flags", "+resend_headers", "-muxdelay", "0", "-muxpreload", "0", "pipe:1"]);
        if self.now == Sound::Awaited {
            // (It says so once there were three seconds of sound.)
            a.extend(["-map", "0:a:0", "-af", "aresample=8000,asetnsamples=n=24000,ashowinfo", "-frames:a", "1", "-f", "null", "-"]);
        }
        a
    }

    /// To be asked while a connection lasts, and when ffmpeg has ended by itself (`ended`): is the next one to be made at
    /// once, with the sound taken otherwise? → why
    fn changes(&mut self, told: &Told, got_video: bool, ended: bool) -> Option<&'static str> {
        let announced = told.sound.as_ref();
        let (next, why) = match self.now {
            Sound::Taken if told.output => {
                (self.failed, self.early) = (0, 0);
                return None;
            }
            Sound::Taken if !ended && announced.is_some_and(|(_, at)| at.elapsed() >= SOUND_COMES) => {
                (Sound::Awaited, "none of the sound it announces has come so far, and its video can't be read without that")
            }
            Sound::Taken if ended && announced.is_some() => {
                self.early += 1;
                // (Otherwise the connection may just have been lost at that moment.)
                let cant_read = told.why.as_ref().is_some_and(|(e, _)| e.contains("ecoder") && e.contains("found"));
                if !cant_read && self.early < LOOK_AFTER {
                    return None;
                }
                (Sound::Unreadable, "its sound can't be read")
            }
            Sound::Awaited if told.heard && self.may_try_again(1) => (Sound::Taken, "its sound comes now"),
            Sound::Awaited if ended && !got_video && told.video.is_some() && announced.is_none() => (Sound::Taken, "it announces no sound any more"),
            Sound::Unreadable if announced.is_some_and(|(of, _)| *of != self.of) => (Sound::Taken, "it announces another kind of sound now"),
            _ => return None,
        };
        if self.now == Sound::Taken {
            self.failed += 1;
            self.last = Some(Instant::now());
            self.of = announced.map(|(of, _)| of.clone()).unwrap_or_default();
            (self.name, self.early, self.said) = (None, 0, false);
        }
        self.now = next;
        Some(why)
    }

    /// May it be taken along again, after it couldn't be? (`free`: so many times at once.)
    fn may_try_again(&self, free: u32) -> bool {
        self.last.is_none_or(|t| t.elapsed() >= self.wait(free))
    }

    fn wait(&self, free: u32) -> Duration {
        match self.failed.saturating_sub(free) {
            0 => Duration::ZERO,
            n => (SOUND_AGAIN * 2u32.pow((n - 1).min(8))).min(Duration::from_secs(86400)),
        }
    }

    /// Why there is no sound although the camera announces some, for its settings page and the log.
    fn why_not(&self) -> Option<String> {
        match self.now {
            Sound::Taken => None,
            Sound::Awaited => Some(format!("the camera announces sound ({}), but none comes: is its microphone switched on, in its own settings?", self.of)),
            Sound::Unreadable => Some(unreadable(self.name.as_ref().unwrap_or(&self.of))),
        }
    }
}

/// Why GAZE can't use the video at this address, if it can't: `codec` is what ffmpeg calls it. (There is no place for
/// MJPEG, VP9 or AV1 in MPEG-TS, in which it is handed on.)
pub async fn cant_take(codec: &str, url: &str) -> Option<String> {
    if ["h264", "hevc", "mpeg4", "mpeg2video", "mpeg1video"].contains(&codec) {
        return None;
    }
    // (An ffmpeg that doesn't know it either has no name for it.)
    let name = if codec == "none" { crate::whynot::name_of("video", url).await } else { Some(codec.to_uppercase()) };
    Some(format!("the camera sends {}{CANT_TAKE}: choose H.264 or H.265 in its own settings", name.as_deref().unwrap_or("another kind of")))
}
const CANT_TAKE: &str = " video, which GAZE can't record";

/// Does this error say all there is to it already? (Then a closer look finds nothing more.)
pub fn says_all(error: &str) -> bool {
    error.contains(CANT_TAKE)
}

/// What is said of sound that ffmpeg can't read.
pub fn unreadable(what: &str) -> String {
    format!("GAZE can't read the camera's sound ({what}): choose another format in its own settings, such as G.711 or AAC")
}

/// What is said of one who was too slow. (Without any numbers: the log counts a line that keeps coming if it is the same.)
pub const TOO_SLOW: &str = "it couldn't keep up with the camera's video and lost some";

/// Video for one who uses it. It ends with the camera's connection, or when they are too slow for it.
pub struct Video {
    pieces: mpsc::Receiver<Bytes>,
    behind: Arc<OnceLock<String>>,
}

impl Video {
    pub async fn recv(&mut self) -> Option<Bytes> {
        self.pieces.recv().await
    }

    /// They get no more of it because they were too slow: the circumstances.
    pub fn too_slow(&self) -> Option<&str> {
        self.behind.get().map(String::as_str)
    }

    /// To know that too while somebody else takes the video.
    pub fn behind(&self) -> Arc<OnceLock<String>> {
        self.behind.clone()
    }
}

/// One who uses the video, as seen from where it comes.
pub struct Consumer {
    to: mpsc::Sender<Bytes>,
    /// Set when they couldn't keep up.
    behind: Arc<OnceLock<String>>,
    /// When they last had (nearly) all of it, and how much came since.
    even: Instant,
    since: u64,
}

impl Consumer {
    /// `queue`: so many pieces may wait for them.
    pub fn new(queue: usize) -> (Consumer, Video) {
        let (to, pieces) = mpsc::channel(queue);
        let behind = Arc::new(OnceLock::new());
        (Consumer { to, behind: behind.clone(), even: Instant::now(), since: 0 }, Video { pieces, behind })
    }

    pub fn gone(&self) -> bool {
        self.to.is_closed()
    }

    /// No: they get no more, as they are gone or too slow.
    pub fn give(&mut self, data: &Bytes) -> bool {
        if self.to.capacity() > self.to.max_capacity() / 8 * 7 {
            (self.even, self.since) = (Instant::now(), 0);
        }
        self.since += data.len() as u64;
        let r = self.to.try_send(data.clone());
        if matches!(r, Err(mpsc::error::TrySendError::Full(_))) {
            let behind = self.even.elapsed();
            let rate = self.since as f64 / 1e6 / behind.as_secs_f64().max(0.1);
            let _ = self.behind.set(format!("{} behind at {rate:.1} MB/s; {}", crate::load::in_words(behind), crate::load::busy()));
        }
        r.is_ok()
    }
}

struct Shared {
    subs: Vec<Consumer>,
    /// PAT + PMT packets (needed first by any MPEG-TS reader).
    headers: Vec<u8>,
    /// Packets since the last video keyframe.
    gop: Vec<u8>,
    gop_ok: bool,
    connected: bool,
    last_used: Instant,
    status: RelayStatus,
}

pub struct Relay {
    pub name: String,
    pub label: &'static str,
    /// The camera's id and which of its streams (for go2rtc).
    stream: (String, bool),
    /// Connecting through go2rtc failed for this stream: straight to the
    /// camera until then.
    bypass_until: Mutex<Option<Instant>>,
    /// Failures in a row through go2rtc.
    go2rtc_fails: std::sync::atomic::AtomicU32,
    url: String,
    transport: String,
    ffmpeg: String,
    shared: Mutex<Shared>,
    wake: Notify,
    /// The camera is known to work again: don't wait any longer before the next try.
    again: Notify,
    info: watch::Sender<Option<StreamInfo>>,
    /// The camera's sound track as ffmpeg described it at the last connect:
    /// `None` before the first connect, `Some("")` when it sends no sound.
    audio: Mutex<Option<String>>,
    /// Why none is taken although it announces some.
    no_sound: Mutex<Option<String>>,
    cancel: CancellationToken,
    /// Picture rotation for this camera, degrees clockwise (0, 90, 180, 270).
    pub rotate: u16,
}

impl Relay {
    #[allow(clippy::too_many_arguments)] // built once per camera stream, from the camera's settings
    pub fn new(name: &str, stream: (&str, bool), label: &'static str, url: &str, transport: &str, ffmpeg: &str, cancel: CancellationToken, rotate: u16) -> Arc<Self> {
        let r = Arc::new(Self {
            rotate,
            name: name.into(),
            label,
            stream: (stream.0.to_string(), stream.1),
            bypass_until: Mutex::new(None),
            go2rtc_fails: std::sync::atomic::AtomicU32::new(0),
            url: url.into(),
            transport: transport.into(),
            ffmpeg: ffmpeg.into(),
            shared: Mutex::new(Shared {
                subs: Vec::new(),
                headers: Vec::new(),
                gop: Vec::new(),
                gop_ok: false,
                connected: false,
                last_used: Instant::now(),
                status: RelayStatus { state: RelayState::Idle, consumers: 0, error: None, hint: None, connects: 0, retry_in: None, left: None },
            }),
            wake: Notify::new(),
            again: Notify::new(),
            info: watch::Sender::new(None),
            audio: Mutex::new(None),
            no_sound: Mutex::new(None),
            cancel,
        });
        let me = r.clone();
        tokio::spawn(async move { crate::sync::keep_running(&format!("[{}] {}", me.name, me.label), || me.clone().run()).await });
        r
    }

    /// Where to connect now: through go2rtc when it's chosen and running,
    /// the camera itself otherwise (asked again at every reconnect).
    fn source(&self) -> String {
        if self.bypass_until.locked().is_some_and(|t| Instant::now() < t) {
            return self.url.clone();
        }
        crate::go2rtc::source(&self.url, &self.stream.0, self.stream.1)
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    /// GAZE closes, or this camera's settings were changed: what ends now ends on purpose.
    pub fn closing(&self) -> bool {
        self.cancel.is_cancelled()
    }

    pub fn status(&self) -> RelayStatus {
        let s = self.shared.locked();
        let mut st = s.status.clone();
        st.consumers = s.subs.iter().filter(|x| !x.gone()).count();
        st
    }

    /// How GAZE is to reach the camera (the setting: "tcp", "udp").
    pub fn transport(&self) -> &str {
        &self.transport
    }

    /// The camera answers again (Test connection got a picture): connect now, without waiting for the next try.
    pub fn try_again(&self) {
        if self.offline().is_some() {
            self.again.notify_one();
        }
    }

    /// Wait for the connection that is being made to come to something: the kind of video, or what went wrong.
    pub async fn outcome(&self, longest: Duration) -> Result<StreamInfo, String> {
        let until = Instant::now() + longest;
        loop {
            let s = self.status();
            match (s.state, self.info()) {
                (RelayState::Connected, Some(i)) => return Ok(i),
                (RelayState::Retrying, _) => return Err(s.error.unwrap_or_default()),
                _ if Instant::now() >= until || self.closing() => return Err(s.error.unwrap_or_else(|| "no picture from the camera yet".into())),
                _ => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
    }

    /// The sound the camera sends on this stream ("pcm_mulaw, 8000 Hz"),
    /// `Some("")` when it sends none, `None` when not connected yet.
    pub fn audio(&self) -> Option<String> {
        self.audio.locked().clone()
    }

    /// Why there is no sound, if the camera announces some.
    pub fn no_sound(&self) -> Option<String> {
        self.no_sound.locked().clone()
    }

    /// Codec, size and frame rate, once connected (and while it is offline: from the last connection).
    pub fn info(&self) -> Option<StreamInfo> {
        self.info.borrow().clone()
    }

    /// Wait (up to `timeout`) for the stream details.
    pub async fn wait_info(&self, timeout: Duration) -> Option<StreamInfo> {
        let mut rx = self.info.subscribe();
        let r = tokio::time::timeout(timeout, rx.wait_for(|i| i.is_some())).await;
        r.ok().and_then(|x| x.ok()).and_then(|x| x.clone())
    }

    /// Receive the stream as MPEG-TS. Starts the camera connection if needed.
    /// The receiver ends when the camera connection drops.
    pub fn subscribe(&self) -> Video {
        self.subscribe_with(true)
    }

    /// Wait for the camera to send video, before starting a program that has nothing to do until then. (While a camera is
    /// offline each of them would fail in turn, and say so as if that were the fault.) The connection stays as long as
    /// what is returned is kept. None: this connection is closed for good (the camera's settings changed, GAZE closes).
    pub async fn video(&self) -> Option<Video> {
        while !self.closing() {
            let mut rx = self.subscribe();
            tokio::select! {
                piece = rx.recv() => {
                    if piece.is_some() {
                        return Some(rx);
                    }
                }
                () = self.cancel.cancelled() => break,
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        None
    }

    /// The camera can't be reached just now, and why.
    pub fn offline(&self) -> Option<String> {
        let s = self.status();
        if s.state == RelayState::Retrying { s.hint.or(s.error) } else { None }
    }

    /// What a closer look at this camera has found out already, if it was for this error.
    pub fn known_reason(&self, error: &str) -> Option<String> {
        let s = self.status();
        s.hint.filter(|_| s.error.is_some_and(|e| e == error || (login_refused(&e) || e.starts_with(WRONG_LOGIN)) && login_refused(error)))
    }

    /// Whether the camera itself went away since (`connection`: `status().connects` from before). Then what was fed with
    /// its video ended without a fault of its own, such as a graphics card that can't do it. (Not when GAZE left the
    /// camera because nobody used its video any more: the last one who did was too slow for it.)
    pub fn dropped(&self, connection: u32) -> bool {
        let s = self.status();
        (s.state != RelayState::Connected || s.connects != connection) && s.left != Some(connection)
    }

    /// For somebody who wanted one picture and got none: why. (`said`: what the program said that was to make it.)
    pub fn no_picture(&self, said: Option<String>) -> anyhow::Error {
        let why = self.offline().or(self.status().error).or(said).map(|w| format!(": {}", address::redact(&w, &self.url)));
        anyhow::anyhow!("no picture from the camera{}", why.unwrap_or_default())
    }

    /// Like `subscribe`, but from this moment on: without the last few
    /// seconds kept for a quick picture (live sound would start that far
    /// behind and stay there).
    pub fn subscribe_now(&self) -> Video {
        self.subscribe_with(false)
    }

    fn subscribe_with(&self, gop: bool) -> Video {
        let (mut consumer, video) = Consumer::new(QUEUE_CHUNKS);
        let mut s = self.shared.locked();
        s.last_used = Instant::now();
        if s.connected && !s.headers.is_empty() {
            let mut start = s.headers.clone();
            if gop && s.gop_ok {
                start.extend_from_slice(&s.gop);
            }
            consumer.give(&Bytes::from(start));
        }
        s.subs.push(consumer);
        drop(s);
        self.wake.notify_one();
        video
    }

    /// End every consumer: they start again and subscribe anew (keeps their timestamps consistent).
    fn end_consumers(&self) {
        let mut s = self.shared.locked();
        s.subs.clear();
        s.connected = false;
        s.headers.clear();
        s.gop.clear();
        s.gop_ok = false;
    }

    async fn run(self: Arc<Self>) {
        let mut backoff = FIRST_BACKOFF;
        let mut last_fail: Option<Instant> = None;
        // Since when no connection has worked, and how many failed since.
        let mut failing: Option<Instant> = None;
        let mut fails = 0u32;
        let mut sound = SoundPlan::default();
        let tag = format!("[{}] {}", self.name, self.label);
        // (Started again after a fault in the middle of a connection.)
        if self.shared.locked().connected {
            self.end_consumers();
        }
        loop {
            // Wait for someone to need the stream.
            loop {
                let wanted = {
                    let mut s = self.shared.locked();
                    s.subs.retain(|x| !x.gone());
                    !s.subs.is_empty()
                };
                if wanted {
                    break;
                }
                // (After a failure everybody who needs it asks again within a second or so. It is still that it failed.)
                let failed = pause(last_fail, backoff);
                if failed.is_none() {
                    self.set_state(RelayState::Idle, None);
                }
                tokio::select! {
                    _ = self.wake.notified() => {}
                    _ = tokio::time::sleep(failed.unwrap_or(Duration::MAX)) => {}
                    _ = self.cancel.cancelled() => return,
                }
            }
            // Respect the back-off after a failure, so a camera that refuses
            // connections is not hammered.
            if let Some(wait) = pause(last_fail, backoff) {
                self.shared.locked().status.retry_in = Some(wait.as_secs() + 1);
                tokio::select! {
                    _ = tokio::time::sleep(wait) => {}
                    _ = self.again.notified() => {}
                    _ = self.cancel.cancelled() => return,
                }
            }
            self.shared.locked().status.retry_in = None;
            self.set_state(RelayState::Connecting, None);
            let via_go2rtc = self.source() != self.url;
            info!("{tag}: connecting to {}", mask_url(&self.source()));
            let started = Instant::now();
            // (What ffmpeg couldn't read it may after all, now and then.)
            if sound.now == Sound::Unreadable && sound.may_try_again(0) {
                sound.now = Sound::Taken;
            }
            let Ended { got_data, why: err, another_way, report } = self.clone().session(&mut sound).await;
            if let Some(why) = another_way.filter(|_| !self.cancel.is_cancelled()) {
                info!(detail = report, "{tag}: {why}: connecting again");
                if got_data {
                    self.end_consumers();
                }
                if sound.now == Sound::Unreadable {
                    sound.name = crate::whynot::name_of("audio", &self.url).await;
                }
                last_fail = None;
                continue;
            }
            // (It was go2rtc that answered, not the camera: what it knows says more.)
            let err = match crate::go2rtc::trouble(&self.stream.0, self.stream.1) {
                Some(t) if via_go2rtc && !got_data => err.map(|_| format!("go2rtc: {t}")),
                _ if via_go2rtc => err.map(|e| e.replacen("the camera answered", "go2rtc answered", 1)),
                _ => err.map(|e| crate::remote::in_words(&self.url, e)),
            };
            // go2rtc running but not getting this camera's picture (it can't
            // reach the camera, or the camera refuses it): after two tries,
            // straight to the camera for 10 minutes, so recording carries on.
            // (A refused login after one: cameras lock an account that is tried often.)
            if via_go2rtc && err.is_some() && !got_data {
                use std::sync::atomic::Ordering::Relaxed;
                // go2rtc's own account of this stream, in the log.
                let (cam, sub, url) = (self.stream.0.clone(), self.stream.1, self.url.clone());
                let tag2 = tag.clone();
                tokio::spawn(async move {
                    if let Some(r) = crate::go2rtc::stream_report(&cam, sub, &[&url]).await {
                        debug!(detail = r, "{tag2}: what go2rtc knows about it");
                    }
                });
                if self.go2rtc_fails.fetch_add(1, Relaxed) + 1 >= 2 || err.as_deref().is_some_and(login_refused) {
                    self.go2rtc_fails.store(0, Relaxed);
                    *self.bypass_until.locked() = Some(Instant::now() + Duration::from_secs(600));
                    warn!(detail = report, "{tag}: no picture through go2rtc ({}) — connecting straight to the camera for 10 minutes", err.unwrap_or_default());
                    backoff = FIRST_BACKOFF;
                    last_fail = None;
                    continue;
                }
            } else if got_data {
                self.go2rtc_fails.store(0, std::sync::atomic::Ordering::Relaxed);
            }
            self.end_consumers();
            if self.cancel.is_cancelled() {
                return;
            }
            match err {
                None => {
                    info!("{tag}: disconnected (not needed)");
                    let mut s = self.shared.locked();
                    s.status.left = Some(s.status.connects);
                    drop(s);
                    (last_fail, failing, fails) = (None, None, 0);
                    backoff = FIRST_BACKOFF;
                }
                Some(mut e) => {
                    fails += 1;
                    if got_data && started.elapsed() >= WORKED {
                        backoff = FIRST_BACKOFF;
                        (failing, fails) = (None, 0);
                    } else if last_fail.is_some() {
                        let long = failing.get_or_insert_with(Instant::now).elapsed() > SOON;
                        backoff = (backoff * 2).min(if long { MAX_BACKOFF } else { SOON_BACKOFF });
                    }
                    // A refused login: said plainly, and tried again only every few minutes (cameras lock
                    // the account after several wrong passwords, and quick retries keep it locked).
                    let error = e.clone();
                    if login_refused(&e) {
                        e = format!("{WRONG_LOGIN}: the camera at {} refused the login", address::host(&self.url));
                        backoff = LOGIN_BACKOFF;
                    }
                    warn!(detail = report, "{tag}: {e}; retrying in {}s", backoff.as_secs());
                    self.set_state(RelayState::Retrying, Some(e));
                    last_fail = Some(Instant::now());
                    // (Without its sound there is no video either: that isn't it.)
                    if !got_data && fails.is_multiple_of(LOOK_AFTER) {
                        sound.now = Sound::Taken;
                    }
                    if (fails >= LOOK_AFTER || login_refused(&error)) && !says_all(&error) {
                        let look = crate::whynot::look(&tag, &self.url, &self.transport, &self.ffmpeg, &error, &self.cancel).await;
                        if look.works {
                            last_fail = None;
                        }
                        self.shared.locked().status.hint = look.why;
                    }
                }
            }
        }
    }

    fn set_state(&self, state: RelayState, error: Option<String>) {
        let mut s = self.shared.locked();
        s.status.state = state;
        if error.is_some() || state == RelayState::Connected {
            (s.status.error, s.status.hint) = (error, None);
        }
    }

    /// One camera connection.
    async fn session(self: Arc<Self>, sound: &mut SoundPlan) -> Ended {
        // (Through go2rtc or straight to the camera: see source().)
        let src = self.source();
        let mut cmd = crate::load::cmd(&self.ffmpeg);
        // (MPEG-4, of old cameras: how large its picture is often stands only in the stream's description. Nobody can read
        // the video without that, so it is put into it.)
        let mpeg4 = self.info().is_some_and(|i| i.codec == "mpeg4");
        cmd.args(["-hide_banner", "-nostdin", "-nostats", "-loglevel", "level+info", "-fflags", "+genpts"])
            .args(ffmpeg::input_args(&self.ffmpeg, &src, &self.transport).await)
            .args(["-map", "0:v:0", "-c:v", "copy"])
            .args(if mpeg4 { &["-bsf:v", "dump_extra"][..] } else { &[] })
            .args(sound.args())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let started = Instant::now();
        let (mut child, said) = match crate::ran::start(&mut cmd, &format!("[{}] {}", self.name, self.label)) {
            Ok(c) => c,
            Err(e) => return Ended { why: Some(format!("cannot start ffmpeg: {}", e.root_cause())), ..Default::default() },
        };
        let tag = format!("[{}] {}", self.name, self.label);
        let mut stdout = child.stdout.take().unwrap();
        let told = Arc::new(Mutex::new(Told::default()));
        let (known, mut is_known) = tokio::sync::oneshot::channel();
        let taken = sound.now == Sound::Taken;
        let mut reader = child.stderr.take().map(|stderr| tokio::spawn(self.clone().read_stderr(stderr, told.clone(), said.clone(), known, taken)));

        let (mut parser, mut silence) = (TsParser::default(), Silence::default());
        let mut buf = BytesMut::with_capacity(256 * 1024);
        let mut chunk = vec![0u8; 64 * 1024];
        let mut got = false;
        // What came, how long it took to begin, and whether ffmpeg ended by itself.
        let (mut bytes, mut first, mut by_itself) = (0u64, None, false);
        let from_network = !["://127.", "://localhost", "@127.", "@localhost"].iter().any(|h| self.url.contains(h));
        let mut another_way = None;
        // When the camera last sent video, and when anything at all. (Looked at with every idle check: a time limit on the
        // read itself would start anew each time the idle check comes in between.)
        let (mut last, mut last_of_all) = (Instant::now(), Instant::now());
        let mut idle_check = tokio::time::interval(Duration::from_secs(2));
        let result: Option<String> = loop {
            tokio::select! {
                r = stdout.read(&mut chunk) => {
                    let n = match r {
                        Err(e) => break Some(e.to_string()),
                        Ok(0) => {
                            // (ffmpeg's last words may still be on their way.)
                            if let Some(r) = reader.take() {
                                let _ = tokio::time::timeout(Duration::from_secs(1), r).await;
                            }
                            by_itself = true;
                            let mut told = told.locked();
                            another_way = sound.changes(&told, got, true);
                            let last = told.why.take().filter(|(_, at)| at.elapsed() <= JUST_NOW);
                            break Some(last.map_or_else(|| "camera closed the stream".into(), |(e, _)| e));
                        }
                        Ok(n) => n,
                    };
                    last_of_all = Instant::now();
                    bytes += n as u64;
                    if from_network {
                        crate::sysmon::RECEIVED.fetch_add(n as u64, std::sync::atomic::Ordering::Relaxed);
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    // Resynchronise if needed, then forward whole packets.
                    while !buf.is_empty() && buf[0] != 0x47 {
                        let _ = buf.split_to(1);
                    }
                    // (What comes before the first of the video is left out, its sound: a recording would begin with that,
                    // and show everything after it too late.)
                    if !got && !parser.skip_to_video(&mut buf) {
                        continue;
                    }
                    let whole = buf.len() / TS * TS;
                    if whole == 0 {
                        continue;
                    }
                    let data = silence.fill(parser.video_pid, parser.sound_pid, buf.split_to(whole));
                    if !got {
                        // (ffmpeg says what kind of video it is before it hands on the first of it. Whoever takes the
                        // video needs to know that: recordings and live video are marked with it.)
                        let _ = tokio::time::timeout(Duration::from_secs(1), &mut is_known).await;
                        if !mpeg4 && told.locked().video.as_deref() == Some("mpeg4") {
                            another_way = Some("it is MPEG-4, and what is needed to read that has to be put into its video");
                            break None;
                        }
                        got = true;
                        let mut s = self.shared.locked();
                        s.connected = true;
                        s.status.connects += 1;
                        drop(s);
                        self.set_state(RelayState::Connected, None);
                        let after = started.elapsed();
                        first = Some(after);
                        info!(detail = said.text(), "{tag}: connected (video after {})", crate::load::in_words(after));
                        let why_not = sound.why_not();
                        if let Some(w) = why_not.as_ref().filter(|_| !std::mem::replace(&mut sound.said, true)) {
                            warn!("{tag}: {w} (Its video is recorded without sound{})", if sound.now == Sound::Awaited { ", until some comes" } else { "" });
                        }
                        *self.no_sound.locked() = why_not;
                    }
                    if self.forward(&mut parser, data) {
                        last = Instant::now();
                    }
                }
                _ = idle_check.tick() => {
                    let video = told.locked().video.clone();
                    if let Some(v) = video
                        && let Some(why) = cant_take(&v, &self.url).await
                    {
                        break Some(why);
                    }
                    let silent = if got { SILENT } else { SILENT_AT_FIRST };
                    if last.elapsed() > silent {
                        let only_sound = last_of_all.elapsed() < silent;
                        break Some(format!("no {} from camera for {} s", if only_sound { "video (only sound)" } else { "data" }, silent.as_secs()));
                    }
                    another_way = sound.changes(&told.locked(), got, false);
                    // go2rtc started or stopped.
                    if self.source() != src {
                        another_way = Some("the way to it is another one now (go2rtc)");
                    }
                    if another_way.is_some() {
                        break None;
                    }
                    match silence.news() {
                        Some(News::Stopped) => warn!("{tag}: the camera's sound has stopped, its video goes on: silence takes its place"),
                        Some(News::IsBack(after)) => info!("{tag}: the camera's sound is back, after {}", crate::load::in_words(after)),
                        None => {}
                    }
                    let mut s = self.shared.locked();
                    s.subs.retain(|x| !x.gone());
                    if !s.subs.is_empty() {
                        s.last_used = Instant::now();
                    } else if s.last_used.elapsed() > IDLE_DISCONNECT {
                        break None;
                    }
                }
                _ = self.cancel.cancelled() => break None,
            }
        };
        let ended = if by_itself { said.end(&mut child).await } else { None };
        let _ = child.kill().await;
        let mut report = format!("{} ({}{})\n", mask_url(&src), self.transport.to_uppercase(), if src == self.url { "" } else { ", through go2rtc" });
        report += &match first {
            Some(first) => format!(
                "video after {}, then {:.1} MB in {}, the last of it {} before the end\n",
                crate::load::in_words(first),
                bytes as f64 / 1e6,
                crate::load::in_words(started.elapsed().saturating_sub(first)),
                crate::load::in_words(last.elapsed())
            ),
            None => format!("no video came within {}\n", crate::load::in_words(started.elapsed())),
        };
        if let Some(i) = self.info() {
            report += &format!(
                "{} {}×{} {} fps; sound: {}\n",
                i.codec,
                i.width.unwrap_or(0),
                i.height.unwrap_or(0),
                i.fps.unwrap_or(0.0),
                self.audio().filter(|a| !a.is_empty()).unwrap_or_else(|| "none".into())
            );
        }
        report += &format!("ffmpeg {}, {}", ended.map_or_else(|| "was stopped by GAZE".into(), crate::ran::ended), said.report());
        Ended { got_data: got, why: result, another_way, report }
    }

    /// What kind of video the camera sends: looked at with every connection, as the camera's own settings may have been
    /// changed since the last one.
    fn it_sends(&self, mut now: StreamInfo) {
        let was = self.info();
        let words = |i: &StreamInfo| format!("{} {}×{}", i.codec, i.width.unwrap_or(0), i.height.unwrap_or(0));
        let tag = format!("[{}] {}", self.name, self.label);
        match &was {
            None => info!("{tag}: {} {} fps", words(&now), now.fps.unwrap_or(0.0)),
            // (Not every camera says its picture's size every time.)
            Some(w) if w.codec == now.codec && now.width.is_none() => now = w.clone(),
            Some(w) if words(w) != words(&now) => info!("{tag}: the camera now sends {} (before: {}): its own settings were changed", words(&now), words(w)),
            Some(_) => {}
        }
        if was.as_ref() != Some(&now) {
            self.info.send_replace(Some(now));
        }
    }

    /// → whether there was video in it
    fn forward(&self, parser: &mut TsParser, data: Bytes) -> bool {
        let mut s = self.shared.locked();
        let mut video = false;
        for pkt in data.chunks_exact(TS) {
            let kind = parser.packet(pkt);
            video |= kind.is_video();
            match kind {
                Kind::Header => {
                    // Keep the latest PAT/PMT.
                    if parser.pat_and_pmt_known() {
                        s.headers = parser.headers();
                    }
                }
                Kind::Keyframe => {
                    s.gop.clear();
                    s.gop_ok = true;
                }
                Kind::Video | Kind::Other => {}
            }
            if s.gop_ok {
                if s.gop.len() + TS > MAX_GOP_BYTES {
                    s.gop.clear();
                    s.gop_ok = false;
                } else {
                    s.gop.extend_from_slice(pkt);
                }
            }
        }
        // Slow consumers are dropped (they restart) rather than delaying everyone.
        s.subs.retain_mut(|x| x.give(&data));
        video
    }

    /// `known` is told once ffmpeg has said all about what the camera sends. (`taken`: its sound is taken along.)
    async fn read_stderr(self: Arc<Self>, stderr: tokio::process::ChildStderr, told: Arc<Mutex<Told>>, all: Arc<Said>, known: tokio::sync::oneshot::Sender<()>, taken: bool) {
        let mut lines = BufReader::new(stderr).lines();
        let mut filter = ffmpeg::StderrFilter::default();
        let mut known = Some(known);
        let mut in_input = true;
        let mut said: Vec<String> = Vec::new();
        while let Ok(Some(line)) = lines.next_line().await {
            all.add(&line);
            let (level, msg) = ffmpeg::level_of(&line);
            if level == "info" || level == "verbose" {
                let mut told = told.locked();
                if msg.contains("Output #0") {
                    if in_input {
                        let sound = told.sound.as_ref().map(|s| s.0.clone());
                        if sound.is_none() {
                            info!("[{}] {}: the camera sends no sound", self.name, self.label);
                        }
                        *self.audio.locked() = Some(sound.filter(|_| taken).unwrap_or_default());
                    }
                    in_input = false;
                    told.output = true;
                    if let Some(k) = known.take() {
                        let _ = k.send(());
                    }
                } else if in_input
                    && told.sound.is_none()
                    && let Some(a) = parse_audio_line(&msg)
                {
                    if taken {
                        info!("[{}] {}: sound {a}", self.name, self.label);
                    }
                    told.sound = Some((a, Instant::now()));
                } else if in_input
                    && told.video.is_none()
                    && let Some(i) = parse_stream_line(&msg)
                {
                    told.video = Some(i.codec.clone());
                    self.it_sends(i);
                } else if msg.contains("ashowinfo") {
                    told.heard = true;
                }
                continue;
            }
            if let Some(m) = filter.filter(&msg) {
                let m = redact(&m, &self.url);
                // Each kind of line once per connection (some come with every packet), a warning about one part of the
                // stream ("[rtsp @ 0x5…] max delay reached") only in the detail. (Before the video comes: all of it is
                // in the account of how the connection went.)
                let kind: String = m.chars().filter(|c| !c.is_ascii_digit()).collect();
                if !self.shared.locked().connected {
                } else if level == "warning" && msg.starts_with('[') {
                    debug!("[{}] {} ffmpeg: {m}", self.name, self.label);
                } else if said.len() < 20 && !said.contains(&kind) {
                    warn!("[{}] {} ffmpeg: {m}", self.name, self.label);
                    said.push(kind);
                }
                if level != "warning" {
                    let mut told = told.locked();
                    let mut kept = told.why.take().filter(|(_, at)| at.elapsed() <= JUST_NOW).map(|(e, _)| e);
                    ffmpeg::keep_error(&mut kept, m);
                    told.why = kept.map(|e| (e, Instant::now()));
                }
            }
            if let Some(sm) = filter.summary(false) {
                info!("[{}] {}: {sm}", self.name, self.label);
            }
        }
    }
}

/// "Stream #0:1: Audio: pcm_mulaw, 8000 Hz, mono, s16, 64 kb/s" →
/// "pcm_mulaw, 8000 Hz".
pub fn parse_audio_line(line: &str) -> Option<String> {
    let rest = line.trim().strip_prefix("Stream #")?;
    let a = rest.split_once("Audio: ")?.1;
    let mut parts = a.split(',').map(str::trim);
    let codec = parts.next()?.split(' ').next()?.to_string();
    Some(match parts.next() {
        Some(hz) if hz.ends_with("Hz") => format!("{codec}, {hz}"),
        _ => codec,
    })
}

/// Parse ffmpeg's "Stream #0:0: Video: hevc (Main), yuvj420p(pc), 2560x1440, 15 fps, ..." line.
pub fn parse_stream_line(line: &str) -> Option<StreamInfo> {
    let rest = line.trim().strip_prefix("Stream #")?;
    let v = rest.split_once("Video: ")?.1;
    let codec = v.split([' ', ',']).next()?.to_string();
    let size = v.split([',', ' ']).find_map(|t| {
        let (w, h) = t.split_once('x')?;
        Some((w.parse::<u32>().ok()?, h.parse::<u32>().ok()?))
    });
    let fps = v.split(',').find_map(|t| t.trim().strip_suffix(" fps")?.trim().parse::<f64>().ok());
    Some(StreamInfo { kind: "video".into(), codec, width: size.map(|s| s.0), height: size.map(|s| s.1), fps })
}

// ---------- minimal MPEG-TS parsing ----------

#[derive(Default)]
struct TsParser {
    pmt_pid: Option<u16>,
    video_pid: Option<u16>,
    sound_pid: Option<u16>,
    pat: Vec<u8>,
    pmt: Vec<u8>,
}

enum Kind {
    Header,
    /// The first of a keyframe.
    Keyframe,
    Video,
    Other,
}

impl Kind {
    fn is_video(&self) -> bool {
        matches!(self, Kind::Keyframe | Kind::Video)
    }
}

impl TsParser {
    /// Leaves out what comes before the first of the video (but for the tables right before it). → whether there is any
    fn skip_to_video(&mut self, buf: &mut BytesMut) -> bool {
        let mut from = 0;
        for (i, p) in buf.chunks_exact(TS).enumerate() {
            match self.packet(p) {
                Kind::Keyframe | Kind::Video => {
                    let _ = buf.split_to(from * TS);
                    return true;
                }
                Kind::Header => {}
                Kind::Other => from = i + 1,
            }
        }
        let _ = buf.split_to(from * TS);
        false
    }

    fn pat_and_pmt_known(&self) -> bool {
        !self.pat.is_empty() && !self.pmt.is_empty()
    }

    fn headers(&self) -> Vec<u8> {
        [self.pat.as_slice(), self.pmt.as_slice()].concat()
    }

    fn packet(&mut self, p: &[u8]) -> Kind {
        let pid = (((p[1] & 0x1f) as u16) << 8) | p[2] as u16;
        let pusi = p[1] & 0x40 != 0;
        let afc = (p[3] >> 4) & 3;
        let mut payload = 4;
        let mut random_access = false;
        if afc & 2 != 0 {
            let af_len = p[4] as usize;
            if af_len > 0 && 5 < TS {
                random_access = p[5] & 0x40 != 0;
            }
            payload = 5 + af_len;
        }
        if afc & 1 == 0 || payload >= TS {
            return Kind::Other;
        }
        let body = &p[payload..];
        if pid == 0 && pusi {
            self.pat = p.to_vec();
            if let Some(pmt) = parse_pat(body) {
                self.pmt_pid = Some(pmt);
            }
            return Kind::Header;
        }
        if Some(pid) == self.pmt_pid && pusi {
            self.pmt = p.to_vec();
            (self.video_pid, self.sound_pid) = parse_pmt(body).unwrap_or_default();
            return Kind::Header;
        }
        if Some(pid) == self.video_pid {
            return if pusi && random_access { Kind::Keyframe } else { Kind::Video };
        }
        Kind::Other
    }
}

/// How long still until the next try.
fn pause(last_fail: Option<Instant>, backoff: Duration) -> Option<Duration> {
    last_fail.map(|t| backoff.saturating_sub(t.elapsed())).filter(|w| !w.is_zero())
}

const WRONG_LOGIN: &str = "wrong username or password";

/// Did the camera refuse the username or password? (The last two are go2rtc's words.)
fn login_refused(e: &str) -> bool {
    ["401", "Unauthorized", "wrong user/pass", "user/pass not provided"].iter().any(|w| e.contains(w))
}

/// PMT PID of the first program.
fn parse_pat(body: &[u8]) -> Option<u16> {
    let ptr = *body.first()? as usize;
    let s = body.get(1 + ptr..)?;
    let len = (((*s.get(1)? as usize) & 0x0f) << 8) | *s.get(2)? as usize;
    let end = (3 + len).saturating_sub(4).min(s.len());
    let mut i = 8;
    while i + 4 <= end {
        let program = ((s[i] as u16) << 8) | s[i + 1] as u16;
        let pid = (((s[i + 2] & 0x1f) as u16) << 8) | s[i + 3] as u16;
        if program != 0 {
            return Some(pid);
        }
        i += 4;
    }
    None
}

/// PIDs of the first video stream (H.264, H.265, MPEG-4, MJPEG …) and of the first with sound (AAC, as GAZE makes it).
fn parse_pmt(body: &[u8]) -> Option<(Option<u16>, Option<u16>)> {
    let ptr = *body.first()? as usize;
    let s = body.get(1 + ptr..)?;
    let len = (((*s.get(1)? as usize) & 0x0f) << 8) | *s.get(2)? as usize;
    let end = (3 + len).saturating_sub(4).min(s.len());
    let info_len = (((*s.get(10)? as usize) & 0x0f) << 8) | *s.get(11)? as usize;
    let mut i = 12 + info_len;
    let (mut video, mut sound) = (None, None);
    while i + 5 <= end {
        let stream_type = s[i];
        let pid = (((s[i + 1] & 0x1f) as u16) << 8) | s[i + 2] as u16;
        let es_len = (((s[i + 3] as usize) & 0x0f) << 8) | s[i + 4] as usize;
        match stream_type {
            0x01 | 0x02 | 0x10 | 0x1b | 0x24 | 0x42 | 0xd1 => video = video.or(Some(pid)),
            0x0f => sound = sound.or(Some(pid)),
            _ => {}
        }
        i += 5 + es_len;
    }
    Some((video, sound))
}

// ---------- consumers ----------

impl Relay {
    /// Input arguments for a consumer of this relay: the stream from stdin,
    /// with the camera's rotation. Decoding consumers get upright pictures
    /// (ffmpeg rotates them); copying recorders store a rotation flag that
    /// players and browsers follow, without re-encoding.
    pub fn input_args(&self) -> Vec<String> {
        let mut a = Vec::new();
        if !self.rotate.is_multiple_of(360) {
            // ffmpeg counts anticlockwise.
            a.extend(["-display_rotation".to_string(), ((360 - self.rotate % 360) % 360).to_string()]);
        }
        a.extend(pipe_input_args());
        a
    }

    /// Input arguments for an ffmpeg that *decodes* this relay into
    /// pictures (motion detection and so the time-lapse, alert pictures,
    /// snapshots): damaged frames are dropped, not passed on. ffmpeg's H.264
    /// decoder otherwise outputs a frame with lost packets (green or magenta
    /// smears until the next keyframe); other viewers such as Blue Iris drop
    /// them. Never for copying (recording): this is a decoder setting.
    pub fn decode_input_args(&self) -> Vec<String> {
        let mut a: Vec<String> = DISCARD_DAMAGED.map(String::from).to_vec();
        a.extend(self.own_angle_args());
        a.extend(self.input_args());
        a
    }

    /// For an ffmpeg that decodes this relay: an angle the camera writes into
    /// its video is left alone (see `ffmpeg::NO_AUTOROTATE`), only "Rotate
    /// picture" turns it.
    pub fn own_angle_args(&self) -> Option<String> {
        self.rotate.is_multiple_of(360).then(|| ffmpeg::NO_AUTOROTATE.to_string())
    }

    /// Picture size after rotation.
    pub fn rotated(&self, w: u32, h: u32) -> (u32, u32) {
        if self.rotate % 180 == 90 { (h, w) } else { (w, h) }
    }
}

/// Drop damaged input (`discardcorrupt`: data the demuxer marked broken)
/// and the frames decoded from it (`-output_corrupt`), and give each frame
/// out as soon as it is decoded (`low_delay`). See
/// [`Relay::decode_input_args`].
///
/// `low_delay` turns off the decoder's frame threads, which hold back one
/// frame per thread: on a 4-core computer about 0.3 s at 15 frames a second
/// (measured), more with more cores. The AI then looked at pictures that much
/// older than it thought, and its boxes trailed what they follow, in Live and
/// in recordings. Slice threads still share the work.
pub const DISCARD_DAMAGED: [&str; 4] = ["-fflags", "+discardcorrupt", "-flags", "+low_delay-output_corrupt"];

/// Input arguments for an ffmpeg process that reads a relay from stdin.
/// The relay starts each consumer with the stream headers and a keyframe,
/// so a short analysis is enough (ffmpeg's default waits 5 s).
pub fn pipe_input_args() -> Vec<String> {
    ["-analyzeduration", "1500000", "-probesize", "4000000", "-f", "mpegts", "-i", "pipe:0"].map(String::from).to_vec()
}

/// ffmpeg input from a relay pipe for live sound: as little buffering and
/// probing as possible.
pub fn pipe_input_args_low_delay() -> Vec<String> {
    ["-fflags", "nobuffer", "-flags", "low_delay", "-analyzeduration", "300000", "-probesize", "200000", "-f", "mpegts", "-i", "pipe:0"].map(String::from).to_vec()
}

/// Feed the camera's video into a program's input until either side stops, for something live: once it is too slow, it
/// has no use for what still waits for it. Closing its input (also when `stop` fires) makes ffmpeg end the usual way.
pub fn feed(video: Video, stdin: ChildStdin, stop: CancellationToken, said: &Arc<Said>) -> tokio::task::JoinHandle<()> {
    feed_input(Bytes::new(), video, stdin, stop, said, true)
}

/// The same for what is kept, with what was received already: if it is too slow, it still gets all that waits for it.
pub fn feed_all(first: Bytes, video: Video, stdin: ChildStdin, stop: CancellationToken, said: &Arc<Said>) -> tokio::task::JoinHandle<()> {
    feed_input(first, video, stdin, stop, said, false)
}

fn feed_input(first: Bytes, mut video: Video, mut stdin: ChildStdin, stop: CancellationToken, said: &Arc<Said>, live: bool) -> tokio::task::JoinHandle<()> {
    let said = said.clone();
    tokio::spawn(async move {
        if stdin.write_all(&first).await.is_err() {
            return;
        }
        loop {
            tokio::select! {
                d = video.recv() => {
                    let d = d.filter(|_| !live || video.too_slow().is_none());
                    let Some(d) = d else {
                        if let Some(how) = video.too_slow() {
                            said.cut_off(TOO_SLOW, how);
                        }
                        break;
                    };
                    if stdin.write_all(&d).await.is_err() {
                        break;
                    }
                }
                _ = stop.cancelled() => break,
            }
        }
        let _ = stdin.shutdown().await;
    })
}

/// One RGB frame (scaled to `w`×`h`) of this moment. A new viewer of a
/// relay first gets the last few seconds at once (from the latest keyframe):
/// those frames come in a burst and are skipped; the first one that comes
/// at the camera's own pace is now. (At most a few seconds.)
pub async fn grab_rgb_live(relay: &Relay, ffmpeg: &str, w: u32, h: u32) -> anyhow::Result<Vec<u8>> {
    let (mut child, said) = start_grab(relay, ffmpeg, 400, w, h)?;
    let stop = CancellationToken::new();
    let _feed = feed(relay.subscribe(), child.stdin.take().unwrap(), stop.clone(), &said);
    let mut stdout = child.stdout.take().unwrap();
    let len = (w * h * 3) as usize;
    let (mut frame, mut got) = (vec![0u8; len], false);
    let started = std::time::Instant::now();
    let r: anyhow::Result<()> = async {
        loop {
            let t = std::time::Instant::now();
            let left = Duration::from_secs(8).saturating_sub(started.elapsed());
            match tokio::time::timeout(left.max(Duration::from_millis(50)), stdout.read_exact(&mut frame)).await {
                Ok(Ok(_)) => {
                    // At the camera's pace (not the burst): this is now.
                    if got && t.elapsed() > Duration::from_millis(25) {
                        return Ok(());
                    }
                    got = true;
                }
                Ok(Err(e)) => return if got { Ok(()) } else { Err(e.into()) },
                Err(_) => return if got { Ok(()) } else { anyhow::bail!("it sent none in 8 seconds") },
            }
            if started.elapsed() > Duration::from_secs(8) {
                return Ok(());
            }
        }
    }
    .await;
    stop.cancel();
    let why = if r.is_err() { said.over(&mut child).await } else { None };
    let _ = child.kill().await;
    r.map_err(|e| relay.no_picture(why.or(Some(format!("{e:#}")))))?;
    Ok(frame)
}

/// Start an ffmpeg that turns a relay's video into so many RGB frames.
fn start_grab(relay: &Relay, ffmpeg: &str, frames: u32, w: u32, h: u32) -> anyhow::Result<(Child, Arc<Said>)> {
    grab_with(relay, &["-frames:v", &frames.to_string(), "-vf", &format!("scale={w}:{h}")], crate::load::cmd(ffmpeg))
}

fn grab_with(relay: &Relay, args: &[&str], mut cmd: tokio::process::Command) -> anyhow::Result<(Child, Arc<Said>)> {
    cmd.args(["-hide_banner", "-loglevel", "error"])
        .args(relay.decode_input_args())
        .args(args)
        .args(["-pix_fmt", "rgb24", "-f", "rawvideo", "pipe:1"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let (mut child, said) = crate::ran::start(&mut cmd, &format!("[{}] {}: a picture", relay.name, relay.label))?;
    said.listen(child.stderr.take());
    Ok((child, said))
}

/// A relay's pictures, a few a second, for as long as this is kept (inplate.rs).
pub struct Pictures {
    latest: tokio::sync::watch::Receiver<Option<crate::imgutil::Frame>>,
    _child: Child,
    _stop: tokio_util::sync::DropGuard,
}

impl Pictures {
    /// `per_second` pictures, at most `widest` wide. The first is that of the latest keyframe: up to a few seconds old.
    pub async fn start(relay: &Relay, ffmpeg: &str, per_second: u32, widest: u32) -> anyhow::Result<Self> {
        let _connect = relay.subscribe();
        let info = relay.wait_info(Duration::from_secs(10)).await;
        let (sw, sh) = info.and_then(|i| Some((i.width?, i.height?))).map(|(w, h)| relay.rotated(w, h)).ok_or_else(|| anyhow::anyhow!("its picture size is not known"))?;
        let w = sw.clamp(2, widest) & !1;
        let h = ((w as f32 * sh as f32 / sw.max(1) as f32).round() as u32).max(2) & !1;
        let mut cmd = crate::load::cmd(ffmpeg);
        crate::load::background(&mut cmd);
        let (mut child, said) = grab_with(relay, &["-vf", &format!("fps={per_second},scale={w}:{h}")], cmd)?;
        let stop = CancellationToken::new();
        let _feed = feed(relay.subscribe(), child.stdin.take().unwrap(), stop.clone(), &said);
        let mut out = child.stdout.take().unwrap();
        let (tx, latest) = tokio::sync::watch::channel(None);
        // (Read on while the last one is looked at, so the next is never an old one.)
        tokio::spawn(async move {
            loop {
                let mut rgb = vec![0u8; (w * h * 3) as usize];
                if out.read_exact(&mut rgb).await.is_err() || tx.send(Some(crate::imgutil::Frame { width: w, height: h, rgb: Arc::new(rgb) })).is_err() {
                    return;
                }
            }
        });
        Ok(Self { latest, _child: child, _stop: stop.drop_guard() })
    }

    /// The newest picture not given yet, waiting for it if need be.
    pub async fn next(&mut self) -> anyhow::Result<crate::imgutil::Frame> {
        match tokio::time::timeout(Duration::from_secs(15), self.latest.changed()).await {
            Ok(Ok(())) => self.latest.borrow_and_update().clone().ok_or_else(|| anyhow::anyhow!("no picture")),
            Ok(Err(_)) => anyhow::bail!("its video ended"),
            Err(_) => anyhow::bail!("no picture for 15 seconds"),
        }
    }
}

/// Grab one RGB frame (scaled to `w`×`h`) from a relay.
pub async fn grab_rgb(relay: &Relay, ffmpeg: &str, w: u32, h: u32) -> anyhow::Result<Vec<u8>> {
    let (mut child, said) = start_grab(relay, ffmpeg, 1, w, h)?;
    let stop = CancellationToken::new();
    let _feed = feed(relay.subscribe(), child.stdin.take().unwrap(), stop.clone(), &said);
    let mut out = Vec::new();
    let mut stdout = child.stdout.take().unwrap();
    let r = tokio::time::timeout(Duration::from_secs(25), stdout.read_to_end(&mut out)).await;
    stop.cancel();
    let whole = out.len() >= (w * h * 3) as usize;
    let why = if whole { None } else { said.over(&mut child).await };
    let _ = child.kill().await;
    if !whole {
        return Err(relay.no_picture(why.or(r.is_err().then(|| "it sent none in 25 seconds".into()))));
    }
    out.truncate((w * h * 3) as usize);
    Ok(out)
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn who_is_too_slow_gets_no_more_and_learns_why() {
        let piece = super::Bytes::from(vec![0u8; 1000]);
        let ((mut quick, mut all), (mut slow, mut late)) = (super::Consumer::new(8), super::Consumer::new(8));
        for i in 0..20 {
            assert!(quick.give(&piece) && all.recv().await.is_some());
            // (After the first "no" it isn't asked again.)
            assert!(i > 8 || slow.give(&piece) == (i < 8), "{i}");
        }
        assert_eq!(all.too_slow(), None);
        let how = late.too_slow().unwrap().to_string();
        assert!(how.starts_with("0.0 s behind at 0.1 MB/s; "), "{how}");
        // What waited for it still comes, and then nothing more.
        drop(slow);
        for _ in 0..8 {
            assert!(late.recv().await.is_some());
        }
        assert!(late.recv().await.is_none());
        // One that has gone away is not slow.
        let (mut c, video) = super::Consumer::new(8);
        drop(video);
        assert!(!c.give(&piece) && c.behind.get().is_none());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn only_what_is_kept_gets_all_that_waits_for_it() {
        // (More than fits in the pipe, for a program that doesn't look at first.)
        const PIECE: usize = 200_000;
        for live in [true, false] {
            let (mut consumer, video) = super::Consumer::new(8);
            let mut cmd = tokio::process::Command::new("sh");
            cmd.args(["-c", "sleep 1; wc -c"]).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped());
            let (mut child, said) = crate::ran::start(&mut cmd, "test").unwrap();
            let (stdin, stop) = (child.stdin.take().unwrap(), super::CancellationToken::new());
            let _feed = if live { super::feed(video, stdin, stop, &said) } else { super::feed_all(super::Bytes::new(), video, stdin, stop, &said) };
            let piece = super::Bytes::from(vec![0u8; PIECE]);
            assert!(consumer.give(&piece));
            // (It has taken that one, and waits.)
            while consumer.to.capacity() < 8 {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            while consumer.give(&piece) {}
            drop(consumer);
            let mut out = String::new();
            tokio::io::AsyncReadExt::read_to_string(&mut child.stdout.take().unwrap(), &mut out).await.unwrap();
            assert_eq!(out.trim().parse::<usize>().unwrap(), if live { 1 } else { 9 } * PIECE);
            assert_eq!(said.over(&mut child).await.as_deref(), Some(super::TOO_SLOW));
        }
    }

    /// (With two stand-ins for ffmpeg: one gets no answer from the camera, the other takes its time with the video.)
    #[cfg(unix)]
    #[tokio::test]
    async fn a_recording_that_is_too_slow_does_not_blame_the_camera() {
        use crate::recorder::{RecSpec, RecState, Recorder};
        use std::os::unix::fs::PermissionsExt;
        use std::time::Duration;
        use tracing_subscriber::layer::SubscriberExt;
        // (What it says goes in the log. This holds for this test's thread alone, on which all of it runs.)
        let _log = tracing::subscriber::set_default(tracing_subscriber::registry().with(crate::logs::LogLayer));
        let dir = std::env::temp_dir().join(format!("gaze-too-slow-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let program = |name: &str, script: &str| {
            let p = dir.join(name);
            std::fs::write(&p, format!("#!/bin/sh\n{script}\n")).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            p.to_string_lossy().into_owned()
        };
        let cancel = tokio_util::sync::CancellationToken::new();
        let relay = super::Relay::new("t", ("t", false), "main stream", "rtsp://127.0.0.1:1/x", "tcp", &program("waits", "exec sleep 60"), cancel.clone(), 0);
        let env = crate::manager::RuntimeEnv {
            ffmpeg_path: program("slow", "echo out_time_us=1000000; sleep 1; exec cat >/dev/null"),
            segment_seconds: 10,
            hardware: Default::default(),
            storage_dir: dir.clone(),
        };
        let cam = crate::config::CameraConfig { id: "t".into(), name: "Slow".into(), url: "rtsp://127.0.0.1:1/x".into(), ..Default::default() };
        let spec = RecSpec { label: "recording", relay: relay.clone(), dir: dir.clone(), prefix: "t".into(), segment_seconds: 10 };
        let recorder = Recorder::new(cam, spec, env.into(), cancel.clone());
        tokio::spawn(recorder.clone().run());
        let until = async |done: &dyn Fn() -> bool| {
            for _ in 0..500 {
                if done() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            panic!("not within 10 s: {:?}", recorder.status());
        };
        let video = super::Bytes::from([&[0x47u8][..], &[0; super::TS - 1]].concat().repeat(7));
        let mut parser = super::TsParser::default();
        relay.it_sends(super::StreamInfo { codec: "h264".into(), ..Default::default() });
        // The first of it starts the recording…
        until(&|| relay.status().consumers == 1).await;
        relay.forward(&mut parser, video.clone());
        until(&|| recorder.status().state == RecState::Recording).await;
        // …then more comes than it takes, and may wait for it.
        for _ in 0..super::QUEUE_CHUNKS + 200 {
            relay.forward(&mut parser, video.clone());
        }
        assert_eq!(relay.status().consumers, 0);
        until(&|| recorder.status().state == RecState::Retrying).await;
        let s = recorder.status();
        let why = s.too_slow.unwrap().1;
        assert!(why.starts_with(&format!("{}: ", super::TOO_SLOW)) && why.contains(" behind at ") && why.contains("; its drive takes ") && why.ends_with(" MB/s"), "{why}");
        let lines = crate::logs::buffer().query(&crate::logs::LogQuery { camera: Some("Slow".into()), ..Default::default() });
        let said: Vec<_> = lines.iter().map(|l| (l.level, l.message.as_str())).filter(|(_, m)| m.starts_with("[Slow] recording: ")).collect();
        assert!(said.contains(&("warn", &format!("[Slow] recording: {}; retrying in 2s", super::TOO_SLOW))), "{said:#?}");
        assert!(!said.iter().any(|(_, m)| m.contains("the camera's video ended")), "{said:#?}");
        assert_eq!(s.last_error, Some(why));
        cancel.cancel();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_refused_login_is_said_plainly() {
        let mut kept = None;
        ffmpeg::keep_error(&mut kept, "Error opening input file rtsp://admin:****@192.168.1.51:554/Streaming/Channels/101.".into());
        ffmpeg::keep_error(&mut kept, "Error opening input files: Server returned 401 Unauthorized (authorization failed)".into());
        assert_eq!(kept.as_deref(), Some("Server returned 401 Unauthorized (authorization failed)"));
        assert!(super::login_refused(kept.as_deref().unwrap()));
        // The camera's own answer counts most, and a real first error stays.
        let mut kept = None;
        ffmpeg::keep_error(&mut kept, "Connection to tcp://192.168.1.51:554?timeout=0 failed: Connection refused".into());
        ffmpeg::keep_error(&mut kept, "method DESCRIBE failed: 401 Unauthorized".into());
        ffmpeg::keep_error(&mut kept, "Error opening input files: Server returned 401 Unauthorized (authorization failed)".into());
        assert_eq!(kept.as_deref(), Some("the camera answered 401 Unauthorized to DESCRIBE"));
        // The same from every ffmpeg.
        for (said, is) in [("404 (Stream Not Found)", "404 Stream Not Found"), ("453 ()", "453"), ("404 Not Found (channel 3)", "404 Not Found (channel 3)")] {
            let mut kept = None;
            ffmpeg::keep_error(&mut kept, format!("method SETUP failed: {said}"));
            assert_eq!(kept, Some(format!("the camera answered {is} to SETUP")));
        }
        assert!(super::login_refused(kept.as_deref().unwrap()));
        let mut kept = Some("Connection timed out".to_string());
        ffmpeg::keep_error(&mut kept, "Error opening input files: End of file".into());
        assert_eq!(kept.as_deref(), Some("Connection timed out"));
    }

    use super::*;

    /// Test connection for a camera that is set up: what is known is told at once, and it counts for the same fault only.
    #[tokio::test]
    async fn tells_what_a_connection_came_to() {
        let r = Relay::new("t", ("t", false), "main stream", "rtsp://127.0.0.1:1/x", "tcp", "no-such-ffmpeg", CancellationToken::new(), 0);
        let i = |codec: &str, width: Option<u32>| StreamInfo { kind: "video".into(), codec: codec.into(), width, height: width.map(|w| w * 9 / 16), fps: Some(15.0) };
        r.it_sends(i("h264", Some(1280)));
        assert_eq!(r.outcome(Duration::ZERO).await, Err("no picture from the camera yet".into()), "that was the last connection");
        r.set_state(RelayState::Connected, None);
        assert_eq!(r.outcome(Duration::ZERO).await, Ok(i("h264", Some(1280))));
        // The size stays known when the camera leaves it out; another format or size is taken over.
        r.it_sends(i("h264", None));
        assert_eq!(r.info(), Some(i("h264", Some(1280))));
        r.it_sends(i("hevc", None));
        assert_eq!(r.info(), Some(i("hevc", None)));
        r.set_state(RelayState::Retrying, Some("wrong username or password: the camera at 127.0.0.1 refused the login".into()));
        r.shared.locked().status.hint = Some("why".into());
        assert!(r.outcome(Duration::from_secs(9)).await.unwrap_err().starts_with("wrong username"));
        assert_eq!(r.known_reason("the camera answered 401 Unauthorized to DESCRIBE").as_deref(), Some("why"));
        assert_eq!(r.known_reason("Connection refused"), None, "something else is wrong now");
    }

    /// ffmpeg's words about a camera that announces this sound since so many seconds.
    fn told(sound: &str, secs: u64) -> Told {
        Told { video: Some("h264".into()), sound: Some((sound.into(), Instant::now() - Duration::from_secs(secs))), ..Default::default() }
    }

    #[test]
    fn sound_that_never_comes_is_waited_for_beside_the_video() {
        let mut plan = SoundPlan::default();
        assert!(plan.args().contains(&"0:a:0?") && plan.why_not().is_none());
        // A camera without any, and one whose sound still has time to come.
        assert_eq!(plan.changes(&Told { video: Some("h264".into()), ..Default::default() }, false, false), None);
        assert_eq!(plan.changes(&told("aac, 16000 Hz", 5), false, false), None);
        // None came: the video alone, and ffmpeg listens.
        assert!(plan.changes(&told("aac, 16000 Hz", 11), false, false).unwrap().starts_with("none of the sound"));
        assert_eq!(plan.now, Sound::Awaited);
        assert!(!plan.args().contains(&"0:a:0?") && plan.args().contains(&"0:a:0"));
        assert!(plan.why_not().unwrap().starts_with("the camera announces sound (aac, 16000 Hz), but none comes"));
        assert_eq!(plan.changes(&told("aac, 16000 Hz", 300), true, false), None);
        // The camera drops out: nothing changes. Some comes: it is taken along.
        assert_eq!(plan.changes(&told("aac, 16000 Hz", 300), true, true), None);
        let comes = Told { heard: true, ..told("aac, 16000 Hz", 300) };
        assert_eq!(plan.changes(&comes, true, false), Some("its sound comes now"));
        assert_eq!(plan.now, Sound::Taken);
        // It was only a little: not at once again, and each time later.
        assert!(plan.changes(&told("aac, 16000 Hz", 11), false, false).is_some());
        assert_eq!(plan.changes(&comes, true, false), None);
        let waits: Vec<_> = [2, 3, 4, 9, 40].map(|failed| SoundPlan { failed, ..Default::default() }.wait(1).as_secs()).into();
        assert_eq!(waits, [600, 1200, 2400, 76800, 86400]);
        // It stays when it comes, and all is forgotten.
        plan.now = Sound::Taken;
        assert_eq!(plan.changes(&Told { output: true, ..told("aac, 16000 Hz", 60) }, true, false), None);
        assert_eq!((plan.failed, plan.wait(0)), (0, Duration::ZERO));
        // Its sound was switched off, so there is nothing to listen for, and ffmpeg ends.
        plan.now = Sound::Awaited;
        assert_eq!(plan.changes(&Told { video: Some("h264".into()), ..Default::default() }, false, true), Some("it announces no sound any more"));
        assert_eq!(plan.now, Sound::Taken);
    }

    #[test]
    fn sound_that_cant_be_read_is_left_out() {
        let mut plan = SoundPlan::default();
        let mut t = told("none, 16000 Hz", 1);
        t.why = Some(("Decoding requested, but no decoder found for: none".into(), Instant::now()));
        assert_eq!(plan.changes(&t, false, true), Some("its sound can't be read"));
        assert_eq!(plan.now, Sound::Unreadable);
        assert!(!plan.args().iter().any(|a| a.starts_with("0:a")));
        plan.name = Some("G7221".into());
        assert!(plan.why_not().unwrap().starts_with("GAZE can't read the camera's sound (G7221)"));
        assert!(plan.changes(&t, true, true).is_none() && !plan.may_try_again(0));
        // Another kind was chosen in the camera.
        assert_eq!(plan.changes(&told("pcm_alaw, 8000 Hz", 1), true, false), Some("it announces another kind of sound now"));
        assert_eq!(plan.now, Sound::Taken);
        // ffmpeg ended before there was anything, for another reason: that may be the camera. Three times in a row it isn't.
        let mut t = told("pcm_alaw, 8000 Hz", 1);
        t.why = Some(("Connection reset by peer".into(), Instant::now()));
        assert!(plan.changes(&t, false, true).is_none() && plan.changes(&t, false, true).is_none());
        assert!(plan.changes(&t, false, true).is_some() && plan.now == Sound::Unreadable);
    }

    #[test]
    fn nothing_is_handed_on_before_the_video() {
        let packet = |pid: u16, body: &[u8]| {
            let mut p = vec![0xffu8; TS];
            p[..4].copy_from_slice(&[0x47, 0x40 | (pid >> 8) as u8, pid as u8, 0x10]);
            p[4..4 + body.len()].copy_from_slice(body);
            p
        };
        let pat = packet(0, &[0, 0, 0xb0, 13, 0, 1, 0xc1, 0, 0, 0, 1, 0xf0, 0, 0, 0, 0, 0]);
        let pmt = packet(0x1000, &[0, 2, 0xb0, 23, 0, 1, 0xc1, 0, 0, 0xe1, 0, 0xf0, 0, 0x0f, 0xe1, 1, 0xf0, 0, 0x1b, 0xe1, 0, 0xf0, 0, 0, 0, 0, 0]);
        let (sound, video) = (packet(0x101, &[0, 0, 1]), packet(0x100, &[0, 0, 1]));
        let mut parser = TsParser::default();
        let mut buf = BytesMut::from(&[&pat[..], &pmt, &sound, &sound].concat()[..]);
        assert!(!parser.skip_to_video(&mut buf) && buf.is_empty());
        assert_eq!((parser.video_pid, parser.sound_pid), (Some(0x100), Some(0x101)));
        // (The tables come once more right before it, and the rest of a packet stays.)
        buf.extend_from_slice(&[&sound[..], &pat, &pmt].concat());
        assert!(!parser.skip_to_video(&mut buf) && buf.len() == 2 * TS);
        buf.extend_from_slice(&[&video[..], &sound, &video[..100]].concat());
        assert!(parser.skip_to_video(&mut buf));
        assert_eq!(buf[..], [&pat[..], &pmt, &video, &sound, &video[..100]].concat()[..]);
    }

    #[test]
    fn parses_stream_lines() {
        assert_eq!(parse_audio_line("  Stream #0:1: Audio: pcm_mulaw, 8000 Hz, mono, s16, 64 kb/s").as_deref(), Some("pcm_mulaw, 8000 Hz"));
        assert_eq!(parse_audio_line("Stream #0:1(und): Audio: aac (LC) (mp4a / 0x6134706D), 16000 Hz, mono").as_deref(), Some("aac, 16000 Hz"));
        assert!(parse_audio_line("Stream #0:0: Video: h264").is_none());
        let i = parse_stream_line("  Stream #0:0: Video: hevc (Main), yuvj420p(pc, bt709), 2560x1440, 15 fps, 15 tbr, 90k tbn").unwrap();
        assert_eq!(i.codec, "hevc");
        assert_eq!((i.width, i.height), (Some(2560), Some(1440)));
        assert_eq!(i.fps, Some(15.0));
        let i = parse_stream_line("Stream #0:0[0x1](und): Video: h264 (High) (avc1 / 0x31637661), yuv420p(progressive), 1280x720 [SAR 1:1 DAR 16:9], 1323 kb/s, 15 fps, 15 tbr")
            .unwrap();
        assert_eq!(i.codec, "h264");
        assert_eq!(i.width, Some(1280));
        assert!(parse_stream_line("Stream #0:1: Audio: aac").is_none());
    }
}
