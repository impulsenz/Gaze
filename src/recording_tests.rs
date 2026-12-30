//! Tests that really record. A stand-in camera on this computer sends video and sound over HTTP (steadily, dropping out
//! again and again, falling silent with the connection still open, in an old format or in another one after a while, or
//! with sound that comes late or stops), and GAZE's own connection and recorder take it from there.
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
    /// It is set from H.264 to H.265 (which ends the connection). It has no microphone.
    IsSetToH265(f64),
    /// Its picture hangs on the first connection, and only the sound goes on.
    OnlySoundAfter(f64),
    /// It announces sound all the time, but sends some only from then on, or only up to then (since it was switched on).
    SoundFrom(f64),
    SoundUntil(f64),
    /// An old one, with MPEG-4 (part 2) or MJPEG. What kind of video it is, and how large, stands in the stream's
    /// description and not in the video.
    Old,
}

impl Camera {
    /// What it doesn't send, so many seconds after it was switched on, and after this connection was made.
    fn leaves_out(&self, packet: &[u8], on: f64, connected: f64, first: bool) -> bool {
        let (video, sound) = (packet[1] & 0x1f == 1 && packet[2] == 0, packet[1] & 0x1f == 1 && packet[2] == 1);
        match self {
            Camera::OnlySoundAfter(s) => video && first && connected > *s,
            Camera::SoundFrom(s) => sound && on < *s,
            Camera::SoundUntil(s) => sound && on > *s,
            _ => false,
        }
    }
}

/// The camera's picture and sound: two minutes.
const LENGTH: f64 = 120.0;

/// When each connection was made, and when its video stopped.
type Seen = Arc<Mutex<Vec<(Instant, Option<Instant>)>>>;

/// Start a camera (`later`: what it sends from the second connection on, if that is something else); returns its address
/// and what it sees.
async fn camera(how: Camera, video: Arc<Vec<u8>>, later: Option<Arc<Vec<u8>>>) -> (String, Seen) {
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/video", server.local_addr().unwrap());
    let seen = Seen::default();
    let (log, start) = (seen.clone(), Instant::now());
    tokio::spawn(async move {
        while let Ok((mut s, _)) = server.accept().await {
            let (log, mut video) = (log.clone(), video.clone());
            if let Some(v) = later.as_ref().filter(|_| !log.locked().is_empty()) {
                video = v.clone();
            }
            tokio::spawn(async move {
                let mut ask = [0u8; 4096];
                let _ = s.read(&mut ask).await;
                let began = Instant::now();
                // (It isn't MPEG-TS, which can be joined anywhere.)
                let start = if matches!(how, Camera::Old) { began } else { start };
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
                    Camera::DropsOut(s) | Camera::FallsSilent(s) => s,
                    Camera::IsSetToH265(s) if n == 0 => s,
                    _ => f64::MAX,
                };
                while open && began.elapsed().as_secs_f64() < sends {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    let (to, on, connected) = (now(), start.elapsed().as_secs_f64(), began.elapsed().as_secs_f64());
                    let part: Vec<_> = video[sent..to].as_chunks::<188>().0.iter().copied().filter(|p| !how.leaves_out(p, on, connected, n == 0)).collect();
                    open = s.write_all(&part.concat()).await.is_ok();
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

#[derive(Debug)]
struct Recorded {
    /// Seconds of video in the recordings, and in those of a second one that began after two thirds of the time.
    seconds: f64,
    later: f64,
    /// Seconds of sound in each file (of both, in their order).
    sound: Vec<f64>,
    files: usize,
    /// How many of them can't be played as they are.
    damaged: usize,
    /// What a player has to say against them.
    faults: Vec<String>,
    state: RecState,
    /// Seconds of video in each connection, and until the next was made.
    connections: Vec<(f64, f64)>,
    /// What GAZE takes the camera's video for at the end.
    format: String,
    /// How the video in each file is marked, in their order.
    marks: Vec<&'static str>,
}

/// Record a camera for `secs`. `None`: not asked for.
async fn record(name: &str, how: Camera, secs: u64) -> Option<Recorded> {
    static VIDEO: tokio::sync::OnceCell<Arc<Vec<u8>>> = tokio::sync::OnceCell::const_new();
    let ffmpeg = std::env::var("GAZE_TEST_RECORDING").ok()?;
    let mute = matches!(how, Camera::IsSetToH265(_));
    let make = async |coder: &str| {
        let out = tokio::process::Command::new(&ffmpeg)
            .args(["-v", "error", "-f", "lavfi", "-i", &format!("testsrc2=size=320x180:rate=10:duration={LENGTH}")])
            .args(["-f", "lavfi", "-i", &format!("sine=frequency=500:sample_rate=16000:duration={LENGTH}"), "-map", "0:v"])
            .args(if mute { &[][..] } else { &["-map", "1:a", "-c:a", "aac"] })
            .args(["-c:v", coder, "-g", "10", "-pix_fmt", "yuv420p"])
            .args(if coder == "mpeg4" { &["-f", "matroska"][..] } else { &["-preset", "ultrafast", "-f", "mpegts"] })
            .arg("pipe:1")
            .output()
            .await
            .expect("GAZE_TEST_RECORDING names no ffmpeg that runs");
        assert!(out.stdout.len() > 100_000, "no test video: {}", String::from_utf8_lossy(&out.stderr));
        Arc::new(out.stdout)
    };
    let (video, later) = match how {
        Camera::IsSetToH265(_) => (make("libx264").await, Some(make("libx265").await)),
        Camera::Old => (make("mpeg4").await, None),
        _ => (VIDEO.get_or_init(|| make("libx264")).await.clone(), None),
    };
    let dir = std::env::temp_dir().join(format!("gaze-records-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (url, seen) = camera(how, video, later).await;
    let cancel = CancellationToken::new();
    let relay = Relay::new(name, (name, false), "main stream", &url, "tcp", &ffmpeg, cancel.clone(), 0);
    let env = Arc::new(RuntimeEnv { ffmpeg_path: ffmpeg.clone(), segment_seconds: 10, hardware: HardwareConfig::default(), storage_dir: dir.clone() });
    let cam = CameraConfig { id: name.into(), name: name.into(), url, ..Default::default() };
    let dirs = [dir.clone(), dir.join("later")];
    let [recorder, second] = dirs.clone().map(|dir| {
        let spec = RecSpec { label: "recording", relay: relay.clone(), dir, prefix: name.into(), segment_seconds: 10 };
        Recorder::new(cam.clone(), spec, env.clone(), cancel.clone())
    });
    let mut tasks = vec![tokio::spawn(recorder.clone().run())];
    tokio::time::sleep(Duration::from_secs(secs * 2 / 3)).await;
    tasks.push(tokio::spawn(second.clone().run()));
    tokio::time::sleep(Duration::from_secs(secs - secs * 2 / 3)).await;
    let state = recorder.status().state;
    let seen: Vec<_> = seen.locked().clone();
    cancel.cancel();
    for task in tasks {
        let _ = tokio::time::timeout(Duration::from_secs(10), task).await;
    }
    let damaged = dirs.iter().map(|d| crate::mp4fix::repair_recent(d, name, 60)).sum();
    let of = |d: &std::path::PathBuf| {
        let mut f: Vec<_> = std::fs::read_dir(d).unwrap().flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|e| e == "mp4")).collect();
        f.sort();
        f
    };
    let files = of(&dirs[0]);
    let mark = |p: &std::path::PathBuf| {
        let video = std::fs::read(p).unwrap();
        ["avc1", "hvc1", "hev1", "mp4v"].into_iter().find(|m| video.windows(4).any(|w| w == m.as_bytes())).unwrap_or("?")
    };
    let marks = files.iter().map(mark).collect();
    let (mut sound, mut faults) = (Vec::new(), Vec::new());
    for f in files.iter().chain(&of(&dirs[1])) {
        let (seconds, words) = play(&ffmpeg, f).await;
        sound.push(seconds);
        faults.extend(words);
    }
    let _ = std::fs::remove_dir_all(&dir);
    let connections = seen.windows(2).map(|w| (w[0].1.unwrap(), w)).map(|(end, w)| ((end - w[0].0).as_secs_f64(), (w[1].0 - end).as_secs_f64())).collect();
    let format = relay.info().map(|i| i.codec).unwrap_or_default();
    let r = Recorded { seconds: recorder.recorded_total(), later: second.recorded_total(), sound, files: files.len(), damaged, faults, state, connections, format, marks };
    println!("recorded for {secs} s, {name}: {r:.1?}");
    // Whatever happens to a camera, what is there can be played.
    assert_eq!((r.damaged, r.faults.len()), (0, 0), "{r:?}");
    Some(r)
}

/// Play a recording: how much sound there is, and what is wrong with it.
async fn play(ffmpeg: &str, file: &std::path::Path) -> (f64, Option<String>) {
    let data = std::fs::read(file).unwrap();
    let find = |what: &[u8]| data.windows(what.len()).position(|w| w == what);
    let mut cmd = tokio::process::Command::new(ffmpeg);
    cmd.args(["-v", "error", "-i"]).arg(file).args(["-map", "0:v", "-f", "null", "-"]);
    let sound = find(b"mp4a");
    if sound.is_some() {
        cmd.args(["-map", "0:a", "-ac", "1", "-ar", "1000", "-f", "s16le", "pipe:1"]);
    }
    let out = cmd.output().await.unwrap();
    // (When a camera is lost, its last picture may not be whole: that is no fault of the recording.)
    let said = String::from_utf8_lossy(&out.stderr);
    let mut words: String = said.lines().filter(|l| !["[h264 @", "[hevc @", "[mpeg4 @"].iter().any(|d| l.starts_with(d))).collect();
    // Browsers want to be told in its header how the sound is encoded.
    if sound.is_some() && !find(b"esds").is_some_and(|at| data[at..at + 48].windows(4).any(|w| w == [5, 0x80, 0x80, 0x80])) {
        words += "the header doesn't say how the sound is encoded";
    }
    (out.stdout.len() as f64 / 2000.0, (!words.is_empty()).then(|| format!("{}: {words}", file.display())))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_steady_camera_is_recorded_whole() {
    let Some(r) = record("steady", Camera::Steady, 35).await else { return };
    assert!(r.connections.is_empty(), "it was connected to once");
    assert_eq!(r.state, RecState::Recording);
    assert!(r.seconds > 28.0, "{} of 35 s", r.seconds);
    assert!(r.files >= 3, "{} files of 10 s", r.files);
    assert!(r.later > 7.0 && r.sound.iter().all(|s| *s > 0.5), "{r:?}");
}

/// Poor Wi-Fi: the connection is lost again and again. Ever longer waits between tries cost half the footage.
#[tokio::test(flavor = "multi_thread")]
async fn a_camera_that_keeps_dropping_out_is_picked_up_at_once() {
    let Some(r) = record("drops", Camera::DropsOut(12.0), 58).await else { return };
    assert!(r.connections.len() >= 3, "{:?}", r.connections);
    assert!(r.connections.iter().all(|c| c.1 < 5.0), "waited too long: {:?}", r.connections);
    let sent: f64 = r.connections.iter().map(|c| c.0).sum();
    assert!(r.seconds > sent * 0.9, "{} of {sent} s", r.seconds);
}

/// Worse: it never stays for ten seconds. The connection's waits grow then, to a quarter of a minute; recording's own, up
/// to a minute, don't come on top.
#[tokio::test(flavor = "multi_thread")]
async fn a_camera_that_stays_for_seconds_is_waited_for_once() {
    let Some(r) = record("seconds", Camera::DropsOut(4.0), 74).await else { return };
    assert!(r.connections.len() >= 5 && r.connections.iter().all(|c| c.1 < 20.0), "waited too long: {:?}", r.connections);
    assert!(r.seconds > 8.0, "{} s", r.seconds);
}

/// The camera (or its Wi-Fi) hangs: nothing comes any more, but the connection isn't closed.
#[tokio::test(flavor = "multi_thread")]
async fn a_camera_that_falls_silent_is_connected_to_again() {
    // (It is the same with one that sends nothing but its sound.)
    let (silent, only_sound) = tokio::join!(record("silent", Camera::FallsSilent(12.0), 50), record("only-sound", Camera::OnlySoundAfter(12.0), 50));
    for r in [silent, only_sound].into_iter().flatten() {
        let first = r.connections.first().expect("never connected to again");
        assert!(first.0 + first.1 < 42.0, "{first:?}");
        assert!(r.seconds > 18.0, "both parts are recorded: {}", r.seconds);
    }
}

/// The camera's own settings are changed while GAZE runs. Its format has to be known anew then: live video is marked with
/// it (ffmpeg makes none with the wrong mark), and H.265 in a recording (Apple's devices play none without it).
#[tokio::test(flavor = "multi_thread")]
async fn a_camera_set_to_another_format_is_known_by_it() {
    let Some(r) = record("format", Camera::IsSetToH265(10.0), 34).await else { return };
    assert_eq!(r.state, RecState::Recording, "it records again");
    assert!(r.seconds > 24.0, "both parts are recorded: {}", r.seconds);
    assert_eq!(r.format, "hevc");
    assert_eq!((r.marks.first(), r.marks.last()), (Some(&"avc1"), Some(&"hvc1")), "{:?}", r.marks);
    assert!(!r.marks.contains(&"hev1"), "{:?}", r.marks);
}

/// An old camera, with MPEG-4: nothing of it was ever recorded ("dimensions not set").
#[tokio::test(flavor = "multi_thread")]
async fn an_old_camera_with_mpeg4_is_recorded() {
    let Some(r) = record("mpeg4", Camera::Old, 30).await else { return };
    // (The first connection only finds out that it is one.)
    assert!(r.connections.len() == 1 && r.connections[0].0 + r.connections[0].1 < 8.0, "{r:?}");
    assert!(r.seconds > 18.0 && r.later > 5.0, "{r:?}");
    assert_eq!(r.format, "mpeg4");
    assert!(r.marks.iter().all(|m| *m == "mp4v"), "{:?}", r.marks);
}

/// It sends pictures GAZE can't record (MJPEG, which old cameras are often set to). That has to be said, with what to do
/// about it, and at once.
#[tokio::test(flavor = "multi_thread")]
async fn a_camera_with_an_unusable_format_says_so() {
    if !crate::ffmpeg::for_tests() {
        return;
    }
    let mut make = tokio::process::Command::new("ffmpeg");
    make.args(["-v", "error", "-f", "lavfi", "-i", &format!("testsrc2=size=320x180:rate=10:duration={LENGTH}"), "-c:v", "mjpeg", "-f", "matroska", "pipe:1"]);
    let (url, seen) = camera(Camera::Old, Arc::new(make.output().await.unwrap().stdout), None).await;
    let relay = Relay::new("old", ("old", false), "main stream", &url, "tcp", "ffmpeg", CancellationToken::new(), 0);
    let _video = relay.subscribe();
    let e = relay.outcome(Duration::from_secs(25)).await.unwrap_err();
    assert_eq!(e, "the camera sends MJPEG video, which GAZE can't record: choose H.264 or H.265 in its own settings");
    assert_eq!(seen.locked().len(), 1);
    // The same is said where such a camera is added (Test connection), under its picture.
    let test = crate::ffmpeg::probe("ffmpeg", &url, "tcp").await;
    assert!(test.ok && test.snapshot.is_some() && test.unusable.as_ref() == Some(&e), "{test:?}");
}

/// Its microphone is switched off or hangs, though it goes on announcing sound: nothing was recorded at all.
#[tokio::test(flavor = "multi_thread")]
async fn a_camera_that_only_announces_sound_is_recorded_without() {
    let Some(r) = record("no-sound", Camera::SoundFrom(27.0), 50).await else { return };
    // Connected to with its sound, without, and with it again once it came.
    assert_eq!(r.connections.len(), 2, "{r:?}");
    assert!(r.seconds > 20.0 && r.later > 5.0, "{r:?}");
    assert!(r.sound[0] == 0.0 && r.sound.iter().sum::<f64>() > 20.0, "{r:?}");
}

/// Its microphone is switched off while it is recorded. Everything waited for the sound then, and what began later never
/// recorded anything.
#[tokio::test(flavor = "multi_thread")]
async fn a_camera_whose_sound_stops_is_recorded_with_silence() {
    let Some(r) = record("sound-stops", Camera::SoundUntil(12.0), 45).await else { return };
    assert!(r.connections.is_empty(), "it was connected to once");
    assert!(r.seconds > 37.0 && r.later > 11.0, "{r:?}");
    assert!(r.sound.iter().sum::<f64>() > (r.seconds + r.later) * 0.95, "{r:?}");
}
