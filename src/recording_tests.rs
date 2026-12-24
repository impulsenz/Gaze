//! Tests that really record. A stand-in camera on this computer sends video over HTTP (steadily, dropping out again and
//! again, or falling silent with the connection still open), and GAZE's own connection and recorder take it from there.
//! They take up to a minute and need ffmpeg, so they only run when `GAZE_TEST_RECORDING` names the ffmpeg to use (the
//! Quality checks do that, on Windows, with the one GAZE downloads for its users); each prints a line when it is done,
//! so that a skipped one is noticed.

use crate::config::{CameraConfig, HardwareConfig};
use crate::manager::RuntimeEnv;
use crate::recorder::{RecSpec, RecState, Recorder};
use crate::relay::Relay;
use crate::sync::MutexExt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

/// How the camera behaves on every connection (seconds of video before it happens).
#[derive(Clone, Copy)]
enum Camera {
    Steady,
    DropsOut(f64),
    FallsSilent(f64),
}

/// The camera's picture: two minutes, as MPEG-TS.
const LENGTH: f64 = 120.0;

/// When each connection was made, and when its video stopped.
type Seen = Arc<Mutex<Vec<(Instant, Option<Instant>)>>>;

/// Start a camera; returns its address and what it sees.
async fn camera(how: Camera, video: Arc<Vec<u8>>) -> (String, Seen) {
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/video", server.local_addr().unwrap());
    let seen = Seen::default();
    let (log, start) = (seen.clone(), Instant::now());
    tokio::spawn(async move {
        while let Ok((mut s, _)) = server.accept().await {
            let (log, video) = (log.clone(), video.clone());
            tokio::spawn(async move {
                let mut ask = [0u8; 4096];
                let _ = s.read(&mut ask).await;
                let began = Instant::now();
                let n = {
                    let mut l = log.locked();
                    l.push((began, None));
                    l.len() - 1
                };
                let mut open = s.write_all(b"HTTP/1.0 200 OK\r\nContent-Type: video/mp2t\r\n\r\n").await.is_ok();
                // From where the picture is now, at its own pace.
                let now = || (((start.elapsed().as_secs_f64() / LENGTH).min(1.0) * video.len() as f64) as usize) / 188 * 188;
                let mut sent = now();
                let sends = match how {
                    Camera::Steady => f64::MAX,
                    Camera::DropsOut(s) | Camera::FallsSilent(s) => s,
                };
                while open && began.elapsed().as_secs_f64() < sends {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    let to = now();
                    open = s.write_all(&video[sent..to]).await.is_ok();
                    sent = to;
                }
                log.locked()[n].1 = Some(Instant::now());
                if matches!(how, Camera::FallsSilent(_)) {
                    // (Until the other side gives up.)
                    while !matches!(s.read(&mut ask).await, Ok(0) | Err(_)) {}
                }
            });
        }
    });
    (url, seen)
}

struct Recorded {
    /// Seconds of video in the recordings.
    seconds: f64,
    files: usize,
    /// How many of them can't be played as they are.
    damaged: usize,
    state: RecState,
    /// Seconds of video in each connection, and until the next was made.
    connections: Vec<(f64, f64)>,
}

/// Record a camera for `secs`. `None`: not asked for.
async fn record(name: &str, how: Camera, secs: u64) -> Option<Recorded> {
    static VIDEO: tokio::sync::OnceCell<Arc<Vec<u8>>> = tokio::sync::OnceCell::const_new();
    let ffmpeg = std::env::var("GAZE_TEST_RECORDING").ok()?;
    let video = VIDEO
        .get_or_init(|| async {
            let out = tokio::process::Command::new(&ffmpeg)
                .args(["-v", "error", "-f", "lavfi", "-i", &format!("testsrc2=size=320x180:rate=10:duration={LENGTH}")])
                .args(["-c:v", "libx264", "-preset", "ultrafast", "-g", "10", "-pix_fmt", "yuv420p", "-f", "mpegts", "pipe:1"])
                .output()
                .await
                .expect("GAZE_TEST_RECORDING names no ffmpeg that runs");
            assert!(out.stdout.len() > 100_000, "no test video: {}", String::from_utf8_lossy(&out.stderr));
            Arc::new(out.stdout)
        })
        .await
        .clone();
    let dir = std::env::temp_dir().join(format!("gaze-records-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (url, seen) = camera(how, video).await;
    let cancel = CancellationToken::new();
    let relay = Relay::new(name, (name, false), "main stream", &url, "tcp", &ffmpeg, cancel.clone(), 0);
    let env = Arc::new(RuntimeEnv { ffmpeg_path: ffmpeg, segment_seconds: 10, hardware: HardwareConfig::default(), storage_dir: dir.clone() });
    let cam = CameraConfig { id: name.into(), name: name.into(), url, ..Default::default() };
    let spec = RecSpec { label: "recording", relay, dir: dir.clone(), prefix: name.into(), segment_seconds: 10 };
    let recorder = Recorder::new(cam, spec, env, cancel.clone());
    let task = tokio::spawn(recorder.clone().run());
    tokio::time::sleep(Duration::from_secs(secs)).await;
    let state = recorder.status().state;
    let seen: Vec<_> = seen.locked().clone();
    cancel.cancel();
    let _ = tokio::time::timeout(Duration::from_secs(10), task).await;
    let files = std::fs::read_dir(&dir).unwrap().flatten().filter(|f| f.file_name().to_string_lossy().ends_with(".mp4")).count();
    let damaged = crate::mp4fix::repair_recent(&dir, name, 60);
    let _ = std::fs::remove_dir_all(&dir);
    let connections = seen.windows(2).map(|w| (w[0].1.unwrap(), w)).map(|(end, w)| ((end - w[0].0).as_secs_f64(), (w[1].0 - end).as_secs_f64())).collect();
    let r = Recorded { seconds: recorder.recorded_total(), files, damaged, state, connections };
    println!("recorded for {secs} s, {name}: {:.1} s of video in {} files; connections: {:.1?}", r.seconds, r.files, r.connections);
    Some(r)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_steady_camera_is_recorded_whole() {
    let Some(r) = record("steady", Camera::Steady, 35).await else { return };
    assert!(r.connections.is_empty(), "it was connected to once");
    assert_eq!(r.state, RecState::Recording);
    assert!(r.seconds > 28.0, "{} of 35 s", r.seconds);
    assert!(r.files >= 3, "{} files of 10 s", r.files);
    assert_eq!(r.damaged, 0);
}

/// Poor Wi-Fi: the connection is lost again and again. Ever longer waits between tries cost half the footage.
#[tokio::test(flavor = "multi_thread")]
async fn a_camera_that_keeps_dropping_out_is_picked_up_at_once() {
    let Some(r) = record("drops", Camera::DropsOut(12.0), 58).await else { return };
    assert!(r.connections.len() >= 3, "{:?}", r.connections);
    assert!(r.connections.iter().all(|c| c.1 < 5.0), "waited too long: {:?}", r.connections);
    let sent: f64 = r.connections.iter().map(|c| c.0).sum();
    assert!(r.seconds > sent * 0.9, "{} of {sent} s", r.seconds);
    assert_eq!(r.damaged, 0);
}

/// Worse: it never stays for ten seconds. The connection's waits grow then, to a quarter of a minute; recording's own, up
/// to a minute, don't come on top.
#[tokio::test(flavor = "multi_thread")]
async fn a_camera_that_stays_for_seconds_is_waited_for_once() {
    let Some(r) = record("seconds", Camera::DropsOut(4.0), 74).await else { return };
    assert!(r.connections.len() >= 5 && r.connections.iter().all(|c| c.1 < 20.0), "waited too long: {:?}", r.connections);
    assert!(r.seconds > 8.0, "{} s", r.seconds);
    assert_eq!(r.damaged, 0);
}

/// The camera (or its Wi-Fi) hangs: nothing comes any more, but the connection isn't closed.
#[tokio::test(flavor = "multi_thread")]
async fn a_camera_that_falls_silent_is_connected_to_again() {
    let Some(r) = record("silent", Camera::FallsSilent(12.0), 50).await else { return };
    let first = r.connections.first().expect("never connected to again");
    assert!(first.1 < 30.0, "{first:?}");
    assert!(r.seconds > 18.0, "both parts are recorded: {}", r.seconds);
    assert_eq!(r.damaged, 0);
}
