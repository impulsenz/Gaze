//! go2rtc as the camera connection layer (Settings → Network & system →
//! Streaming engine), an option next to the built-in FFmpeg pipeline.
//!
//! With "go2rtc" chosen, GAZE runs go2rtc (github.com/AlexxIT/go2rtc, MIT)
//! as a supervised child process. go2rtc holds the one connection to each
//! camera stream and re-serves it on this computer only
//! (`rtsp://127.0.0.1:18554/<camera>_main` / `_sub`); GAZE's own relays read
//! from there, so recording, detection and live view work exactly as before.
//!
//! Recording never depends on it: each camera connection asks [`source`]
//! where to connect *at every (re)connect*, and gets the camera itself
//! whenever go2rtc isn't running and answering. Switching back to FFmpeg
//! stops go2rtc and the cameras reconnect directly.
//!
//! The FFmpeg pipeline is untouched and stays the default.

use crate::oswhy::failed;
use crate::sync::MutexExt;
use anyhow::{Context, Result, bail};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tracing::{debug, info, warn};

/// go2rtc's RTSP server and API: on this computer only.
pub const RTSP_PORT: u16 = 18554;
pub const API_PORT: u16 = 11984;
/// The go2rtc version fetched when none is installed.
const VERSION: &str = "1.9.9";

/// go2rtc is running and answering (checked every few seconds).
static HEALTHY: AtomicBool = AtomicBool::new(false);
/// What the Settings page shows.
static STATUS: Mutex<String> = Mutex::new(String::new());
/// What it last said went wrong with a stream (by its name), and when.
static TROUBLE: Mutex<BTreeMap<String, (Instant, String)>> = Mutex::new(BTreeMap::new());

pub fn healthy() -> bool {
    HEALTHY.load(Ordering::Relaxed)
}

pub fn status() -> String {
    STATUS.locked().clone()
}

/// The name of one camera stream in go2rtc.
pub fn stream_name(camera: &str, sub: bool) -> String {
    let safe: String = camera.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    format!("{safe}_{}", if sub { "sub" } else { "main" })
}

/// Where a camera stream is read from right now: through go2rtc when it's
/// chosen and running and can read that address, otherwise the camera
/// itself. A camera brought in from another GAZE (`gaze://`) is always read
/// directly: GAZE fetches it with its token (`ffmpeg::gaze_url`), and go2rtc
/// has no stream for it, so sending it there only failed (and every ten
/// minutes cost the recording a gap).
pub fn source(camera_url: &str, camera: &str, sub: bool) -> String {
    if healthy() && reads(camera_url) { format!("rtsp://127.0.0.1:{RTSP_PORT}/{}", stream_name(camera, sub)) } else { camera_url.to_string() }
}

/// Whether go2rtc can read this camera address itself.
fn reads(url: &str) -> bool {
    !source_for(url).is_empty()
}

/// go2rtc's settings for these cameras: every main and sub-stream, the RTSP
/// server and API on this computer only, nothing else listening.
pub fn yaml(cameras: &[crate::config::CameraConfig]) -> String {
    // Values quoted for YAML (camera addresses contain ':' '@' '#' …).
    let q = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
    let mut out = String::from("# Written by GAZE: changes here are replaced.\n");
    out += &format!("api:\n  listen: {}\n", q(&format!("127.0.0.1:{API_PORT}")));
    out += &format!("rtsp:\n  listen: {}\n", q(&format!("127.0.0.1:{RTSP_PORT}")));
    // No WebRTC / RTMP / SRTP servers on the network (not used yet).
    out += "webrtc:\n  listen: \"\"\nrtmp:\n  listen: \"\"\nsrtp:\n  listen: \"\"\n";
    // (To its error output, which `serve` reads: by itself this version writes to the other one.)
    out += "log:\n  level: info\n  output: stderr\n  format: text\n";
    out += "streams:\n";
    // (Only the addresses go2rtc can read: the others are read directly, see `source`.)
    for c in cameras.iter().filter(|c| c.enabled) {
        if reads(&c.url) {
            out += &format!("  {}: {}\n", stream_name(&c.id, false), q(&source_for(&c.url)));
        }
        if c.has_sub() && reads(&c.live_url) {
            out += &format!("  {}: {}\n", stream_name(&c.id, true), q(&source_for(&c.live_url)));
        }
    }
    out
}

/// A camera address as a go2rtc source. RTSP: without two-way audio
/// (`#backchannel=0`). go2rtc otherwise asks the camera for its talk-back
/// channel, which some cameras (TP-Link Tapo among them) answer badly — no
/// picture at all — and GAZE talks through cameras itself anyway.
/// Encrypted: with any certificate, as cameras make theirs themselves (go2rtc
/// calls that `rtspx://`; with `rtsps://` it takes such a one only from an
/// address that is a number, not a name).
fn source_for(url: &str) -> String {
    let u = url.trim();
    // Only streaming addresses (go2rtc also reads files and runs programs).
    if !crate::config::stream_url_ok(u) {
        return String::new();
    }
    let (scheme, rest) = u.split_once("://").unwrap_or_default();
    let scheme = match scheme.to_ascii_lowercase().as_str() {
        "rtsps" => "rtspx".into(),
        "https" => "httpx".into(),
        "rtmps" => "rtmpx".into(),
        plain => plain.to_string(),
    };
    let quiet = if scheme.starts_with("rtsp") && !rest.contains("#backchannel") { "#backchannel=0" } else { "" };
    format!("{scheme}://{rest}{quiet}")
}

/// Why it had no picture of this camera just now. (To whoever asks for the stream it only answers "404 Not Found".)
pub fn trouble(camera: &str, sub: bool) -> Option<String> {
    TROUBLE.locked().remove(&stream_name(camera, sub)).filter(|(at, _)| at.elapsed() < Duration::from_secs(20)).map(|(_, t)| t)
}

/// "[rtsp] error=\"streams: dial tcp 10.0.0.5:554: i/o timeout\" stream=front_main": (the stream, what went wrong).
fn about_a_stream(line: &str) -> Option<(&str, &str)> {
    let (_, rest) = line.split_once("error=")?;
    let (error, stream) = rest.rsplit_once(" stream=")?;
    let error = error.trim_matches('"');
    Some((stream.trim(), error.strip_prefix("streams: ").unwrap_or(error)))
}

/// What go2rtc says about one stream (its connection to the camera and any
/// error), for the log when a camera gets no picture through it.
pub async fn stream_report(camera: &str, sub: bool, secrets: &[&str]) -> Option<String> {
    let name = stream_name(camera, sub);
    let c = reqwest::Client::builder().timeout(Duration::from_secs(3)).build().ok()?;
    let v: serde_json::Value = c.get(format!("http://127.0.0.1:{API_PORT}/api/streams?src={name}")).send().await.ok()?.json().await.ok()?;
    let mut text = v.to_string();
    for s in secrets {
        text = crate::address::redact(&text, s);
    }
    Some(text.chars().take(1500).collect())
}

/// The go2rtc program: the one set in Settings, GAZE's own, or none.
fn program(set: &str, data_dir: &Path) -> Option<PathBuf> {
    if !set.trim().is_empty() {
        return Some(PathBuf::from(set.trim()));
    }
    let p = crate::getffmpeg::own_dir(data_dir).with_file_name("go2rtc").join("go2rtc.exe");
    p.exists().then_some(p)
}

/// The release file (64-bit Windows) and its SHA-256 (from the file itself;
/// the version is fixed, so a changed file means something is wrong).
const ASSET: &str = "go2rtc_win64.zip";
const ASSET_SHA256: &str = "3259a04c402cd22b39092119151140d91b7d9898591c8d94422c6f84eddf7380";

/// Download go2rtc into GAZE's own folder.
async fn fetch(data_dir: &Path, job: &Job) -> Result<PathBuf> {
    let asset = ASSET;
    let dir = crate::getffmpeg::own_dir(data_dir).with_file_name("go2rtc");
    std::fs::create_dir_all(&dir).map_err(failed("can't make", &dir))?;
    let url = format!("https://github.com/AlexxIT/go2rtc/releases/download/v{VERSION}/{asset}");
    *job.status.locked() = format!("downloading go2rtc {VERSION}…");
    info!("go2rtc: downloading {url}");
    let bytes = crate::jobs::download_client()?.get(&url).send().await?.error_for_status()?.bytes().await?;
    anyhow::ensure!(bytes.len() > 1_000_000, "the go2rtc download is incomplete");
    // Checked before anything is written, unpacked or run.
    let got = crate::jobs::sha256_hex(&bytes);
    anyhow::ensure!(got == ASSET_SHA256, "the downloaded go2rtc is not the expected file (checksum {got}); it was not used");
    let out = dir.join("go2rtc.exe");
    use std::io::Read;
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(bytes.to_vec()))?;
    let mut f = z.by_name("go2rtc.exe").context("go2rtc.exe isn't in the download")?;
    let mut b = Vec::new();
    f.read_to_end(&mut b)?;
    std::fs::write(&out, b).map_err(failed("can't write", &out))?;
    Ok(out)
}

/// One go2rtc that GAZE runs: the one that connects to the cameras (this module), and the one that offers their video on
/// the network (`share.rs`). Each has its own ports, settings file and process, so neither can disturb the other.
pub struct Job {
    /// For the log: "cameras", "streams".
    pub what: &'static str,
    /// Its settings file in GAZE's data folder.
    pub file: &'static str,
    pub rtsp_port: u16,
    pub api_port: u16,
    pub wanted: fn(&crate::config::Config) -> bool,
    pub yaml: fn(&crate::manager::Manager) -> String,
    pub healthy: &'static AtomicBool,
    pub status: &'static Mutex<String>,
    /// What goes on without it.
    pub meanwhile: &'static str,
    /// Its streams' names carry their keys: they never go into the log.
    pub secret_names: bool,
}

static CAMERAS: Job = Job {
    what: "cameras",
    file: "go2rtc.yaml",
    rtsp_port: RTSP_PORT,
    api_port: API_PORT,
    wanted: |c| c.streaming.engine == "go2rtc",
    yaml: |m| yaml(&m.config().cameras),
    healthy: &HEALTHY,
    status: &STATUS,
    meanwhile: "cameras connect directly meanwhile",
    secret_names: false,
};

/// Is go2rtc answering on its API?
async fn answering(port: u16) -> bool {
    let Ok(c) = reqwest::Client::builder().timeout(Duration::from_secs(3)).build() else { return false };
    c.get(format!("http://127.0.0.1:{port}/api")).send().await.is_ok_and(|r| r.status().is_success())
}

/// Supervise go2rtc for the life of GAZE: started when chosen, restarted
/// (with growing pauses) if it stops, given new settings when the cameras
/// change, stopped when FFmpeg is chosen again.
pub async fn run(mgr: Arc<crate::manager::Manager>) {
    keep(mgr, &CAMERAS).await;
}

/// See `run`; for either of them.
pub async fn keep(mgr: Arc<crate::manager::Manager>, job: &'static Job) {
    let mut backoff = Duration::from_secs(2);
    // (The same trouble again and again is one warning, not one every five minutes for as long as it lasts.)
    let mut warned = String::new();
    loop {
        if !(job.wanted)(&mgr.config()) {
            job.healthy.store(false, Ordering::Relaxed);
            job.status.locked().clear();
            tokio::time::sleep(Duration::from_secs(5)).await;
            continue;
        }
        let started = Instant::now();
        let res = serve(&mgr, job).await;
        // It had been running fine for a while: start again promptly.
        if started.elapsed() > Duration::from_secs(120) {
            backoff = Duration::from_secs(2);
            warned.clear();
        }
        match res {
            Ok(()) => backoff = Duration::from_secs(2),
            Err(e) => {
                let (why, wait) = (format!("{e:#}"), backoff.as_secs());
                if why == warned {
                    debug!("go2rtc ({}): the same again ({why}); trying again in {wait}s", job.what);
                } else {
                    warn!("go2rtc ({}): {why} — {}; trying again in {wait}s, then every few minutes", job.what, job.meanwhile);
                }
                *job.status.locked() = format!("not running: {why} ({})", job.meanwhile);
                warned = why;
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(300));
            }
        }
        job.healthy.store(false, Ordering::Relaxed);
    }
}

/// A line of go2rtc's log ("10:11:12.345 WRN [rtsp] error=…"): is it a warning (or worse), and the line without its time.
fn said_by_go2rtc(line: &str) -> (bool, &str) {
    let line = line.trim();
    let l = line.split_once(' ').filter(|(t, _)| t.starts_with(|c: char| c.is_ascii_digit()) && t.contains(':')).map_or(line, |(_, l)| l.trim_start());
    // (What isn't in its log's form is a fault: Go's own words when it crashes.)
    match l.split_once(' ') {
        Some(("TRC" | "DBG" | "INF", l)) => (false, l),
        Some(("WRN" | "ERR" | "FTL" | "PNC", l)) => (true, l),
        _ => (true, l),
    }
}

/// Whether a line says that go2rtc can't have one of its ports: "[rtsp] listen error=\"listen tcp 127.0.0.1:18554: bind:
/// Only one usage of each socket address … is normally permitted.\"". It runs on without it.
fn port_taken(line: &str) -> bool {
    ["[rtsp] listen error=", "[api] listen error="].iter().any(|l| line.starts_with(l))
}

/// One run of go2rtc, until it stops, its settings change or it isn't wanted any more.
async fn serve(mgr: &Arc<crate::manager::Manager>, job: &'static Job) -> Result<()> {
    let cfg = mgr.config();
    let exe = match program(&cfg.streaming.go2rtc_path, &mgr.data_dir) {
        Some(p) => p,
        None => fetch(&mgr.data_dir, job).await?,
    };
    let conf = mgr.data_dir.join(job.file);
    let text = (job.yaml)(mgr);
    std::fs::write(&conf, &text).map_err(failed("can't write", &conf))?;
    let mut cmd = crate::load::cmd(&exe);
    cmd.arg("-config").arg(&conf).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped()).kill_on_drop(true);
    let (mut child, said) = crate::ran::start(&mut cmd, job.what)?;
    // What it says goes to GAZE's log (camera passwords hidden).
    let (no_port, mut without_port) = tokio::sync::mpsc::channel::<()>(1);
    if let Some(err) = child.stderr.take() {
        let (cams, said) = (cfg.cameras.clone(), said.clone());
        tokio::spawn(async move {
            use tokio::io::AsyncBufReadExt;
            let mut lines = tokio::io::BufReader::new(err).lines();
            while let Ok(Some(l)) = lines.next_line().await {
                let l = cams.iter().fold(l, |l, c| crate::address::redact(&crate::address::redact(&l, &c.url), &c.live_url));
                let l = if job.secret_names { without_names(&l) } else { l };
                said.add(&l);
                match said_by_go2rtc(&l) {
                    (true, l) => {
                        if job.secret_names && about_a_stream(l).is_some() {
                            // (Somebody asked for a camera that is off or private just now.)
                            debug!("go2rtc: {l}");
                        } else if let Some((stream, error)) = about_a_stream(l) {
                            // (Said with the camera's name by its connection, see `trouble`.)
                            debug!("go2rtc: {l}");
                            TROUBLE.locked().insert(stream.to_string(), (Instant::now(), error.to_string()));
                        } else if port_taken(l) {
                            debug!("go2rtc: {l}");
                            let _ = no_port.send(()).await;
                        } else {
                            warn!("go2rtc: {l}");
                        }
                    }
                    (false, l) => debug!("go2rtc: {l}"),
                }
            }
        });
    }
    // (How it ended, and what it said about that.)
    let how = |ended: String| match said.first_error() {
        w if w.is_empty() => ended,
        w => format!("{ended}: {w}"),
    };
    // Ready when its API answers.
    let mut up = false;
    for _ in 0..30 {
        if answering(job.api_port).await {
            up = true;
            break;
        }
        if let Ok(Some(s)) = child.try_wait() {
            said.over(&mut child).await;
            bail!(how(format!("it {} straight away", crate::ran::ended(s))));
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    // (Every camera would be sent to whoever has the port, get no picture there, and be sent there again ten minutes
    // later, with a gap in its recording each time.)
    let taken = format!("another program on this computer has the port go2rtc needs ({} or {}): is a second go2rtc or GAZE running?", job.rtsp_port, job.api_port);
    if without_port.try_recv().is_ok() {
        let _ = child.kill().await;
        bail!(taken);
    }
    if !up {
        said.over(&mut child).await;
        bail!(how("it didn't answer within 15 s".into()));
    }
    let streams = text.split_once("\nstreams:\n").map_or(0, |(_, s)| s.lines().count());
    info!("go2rtc ({}): running ({streams} stream(s))", job.what);
    job.healthy.store(true, Ordering::Relaxed);
    *job.status.locked() = format!("running — {}", exe.display());
    let mut misses = 0;
    loop {
        tokio::select! {
            s = child.wait() => {
                job.healthy.store(false, Ordering::Relaxed);
                said.over(&mut child).await;
                bail!(how(format!("it {}", s.map_or_else(|e| e.to_string(), crate::ran::ended))));
            }
            Some(()) = without_port.recv() => {
                job.healthy.store(false, Ordering::Relaxed);
                let _ = child.kill().await;
                bail!(taken);
            }
            _ = tokio::time::sleep(Duration::from_secs(5)) => {}
        }
        if !(job.wanted)(&mgr.config()) {
            job.healthy.store(false, Ordering::Relaxed);
            info!("go2rtc ({}): switched off — stopped", job.what);
            let _ = child.kill().await;
            return Ok(());
        }
        if (job.yaml)(mgr) != text {
            info!("go2rtc ({}): cameras changed — restarting it with the new list", job.what);
            job.healthy.store(false, Ordering::Relaxed);
            let _ = child.kill().await;
            return Ok(());
        }
        // Not answering three times running: restarted.
        if answering(job.api_port).await {
            misses = 0;
        } else {
            misses += 1;
            if misses >= 3 {
                job.healthy.store(false, Ordering::Relaxed);
                said.over(&mut child).await;
                bail!(how("it stopped answering".into()));
            }
        }
    }
}

/// A line of the log without the name of the stream it is about (`Job::secret_names`).
fn without_names(line: &str) -> String {
    line.split_once(" stream=").map_or(line, |(l, _)| l).to_string() + if line.contains(" stream=") { " stream=…" } else { "" }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::CameraConfig;

    #[test]
    fn a_streams_key_stays_out_of_the_log() {
        assert_eq!(without_names("10:11:12.345 WRN [rtsp] error=\"streams: 503\" stream=front/abc123/sub"), "10:11:12.345 WRN [rtsp] error=\"streams: 503\" stream=…");
        assert_eq!(without_names("10:11:12.345 INF go2rtc version=1.9.9"), "10:11:12.345 INF go2rtc version=1.9.9");
    }

    #[test]
    fn reads_the_lines_of_its_log() {
        assert_eq!(said_by_go2rtc("10:11:12.345 WRN [rtsp] error=\"dial tcp: timeout\" stream=a_main"), (true, "[rtsp] error=\"dial tcp: timeout\" stream=a_main"));
        assert_eq!(said_by_go2rtc("10:11:12.345 INF [api] listen addr=127.0.0.1:11984"), (false, "[api] listen addr=127.0.0.1:11984"));
        assert_eq!(said_by_go2rtc("panic: runtime error: index out of range"), (true, "panic: runtime error: index out of range"));
        assert_eq!(said_by_go2rtc(""), (true, ""));
        assert_eq!(about_a_stream("[rtsp] error=\"streams: dial tcp 10.0.0.5:554: i/o timeout\" stream=a_main"), Some(("a_main", "dial tcp 10.0.0.5:554: i/o timeout")));
        assert_eq!(about_a_stream("[rtsp] error=EOF stream=a_sub"), Some(("a_sub", "EOF")));
        assert_eq!(about_a_stream("[rtsp] listen error=\"listen tcp 127.0.0.1:18554: bind: address already in use\""), None);
        assert!(port_taken(said_by_go2rtc("21:45:13.706 WRN [rtsp] listen error=\"listen tcp 127.0.0.1:18554: bind: address already in use\"").1));
        assert!(!port_taken("[rtsp] error=\"listen: dial tcp 10.0.0.5:554: i/o timeout\" stream=a_main") && !port_taken("[webrtc] listen error=x"));
    }

    #[test]
    fn settings_hold_every_stream_on_this_computer_only() {
        let mut a = CameraConfig { id: "front door".into(), name: "Front".into(), url: "rtsp://admin:p@ss#1@10.0.0.5/main".into(), ..Default::default() };
        a.live_url = "rtsp://admin:p@ss#1@10.0.0.5/sub".into();
        let mut b = CameraConfig { id: "yard".into(), name: "Yard".into(), url: "rtsp://10.0.0.6/s0".into(), ..Default::default() };
        b.enabled = true;
        let off = CameraConfig { id: "off".into(), enabled: false, url: "rtsp://10.0.0.7/x".into(), ..Default::default() };
        // (With a certificate it made itself. And one written by a phone.)
        let own = CameraConfig { id: "gate".into(), url: "rtsps://cam.local:322/s0".into(), live_url: "Rtsp://cam.local/s1".into(), ..Default::default() };
        let y = yaml(&[a, b, off, own]);
        assert!(y.contains("  gate_main: \"rtspx://cam.local:322/s0#backchannel=0\"\n  gate_sub: \"rtsp://cam.local/s1#backchannel=0\"\n"), "{y}");
        assert!(y.contains("  front_door_main: \"rtsp://admin:p@ss#1@10.0.0.5/main#backchannel=0\"\n"));
        assert!(y.contains("  front_door_sub: \"rtsp://admin:p@ss#1@10.0.0.5/sub#backchannel=0\"\n"));
        assert!(y.contains("  yard_main:"));
        assert!(!y.contains("yard_sub") && !y.contains("off_main"));
        assert!(y.contains("listen: \"127.0.0.1:18554\"") && y.contains("listen: \"127.0.0.1:11984\""));
        assert!(y.contains("webrtc:\n  listen: \"\""));
    }

    #[test]
    fn cameras_connect_directly_unless_go2rtc_is_running() {
        HEALTHY.store(false, Ordering::Relaxed);
        assert_eq!(source("rtsp://cam/main", "front", false), "rtsp://cam/main");
        HEALTHY.store(true, Ordering::Relaxed);
        assert_eq!(source("rtsp://cam/main", "front", true), "rtsp://127.0.0.1:18554/front_sub");
        // A camera from another GAZE: read directly, never through go2rtc (which has no stream for it).
        assert_eq!(source("gaze://other:8443/front?token=x", "remote", false), "gaze://other:8443/front?token=x");
        assert_eq!(source("gazes://other:8443/front?token=x", "remote", true), "gazes://other:8443/front?token=x");
        HEALTHY.store(false, Ordering::Relaxed);
    }

    #[test]
    fn cameras_from_another_gaze_are_left_out_of_go2rtc() {
        let mut c = CameraConfig { id: "remote".into(), url: "gazes://other:8443/front?token=x".into(), ..Default::default() };
        c.live_url = "gazes://other:8443/front?token=x&sub=1".into();
        let y = yaml(&[c]);
        assert!(!y.contains("remote_main") && !y.contains("remote_sub") && !y.contains("gaze"), "{y}");
    }
}

#[cfg(test)]
mod pin_tests {
    use super::*;

    /// The download's pinned checksum is a whole SHA-256.
    #[test]
    fn the_go2rtc_download_is_pinned() {
        assert!(ASSET.ends_with(".zip"));
        assert_eq!(ASSET_SHA256.len(), 64);
        assert!(ASSET_SHA256.bytes().all(|b| b.is_ascii_hexdigit()));
    }
}
