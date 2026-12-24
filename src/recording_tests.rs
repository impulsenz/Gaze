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

/// How long a program has the processor before the next one gets it (ms): two threads on one core, each waiting for its
/// turn to come round again.
#[cfg(windows)]
fn turn() -> f64 {
    use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadAffinityMask};
    let one = || {
        unsafe { SetThreadAffinityMask(GetCurrentThread(), 1) };
        let (began, mut last, mut waits) = (Instant::now(), Instant::now(), Vec::new());
        while began.elapsed() < Duration::from_secs(4) {
            let now = Instant::now();
            let waited = (now - last).as_secs_f64() * 1000.0;
            if waited > 5.0 {
                waits.push(waited);
            }
            last = now;
        }
        waits
    };
    let mut waits = std::thread::scope(|s| {
        let (a, b) = (s.spawn(one), s.spawn(one));
        [a.join().unwrap(), b.join().unwrap()].concat()
    });
    waits.sort_by(f64::total_cmp);
    waits.get(waits.len() / 2).copied().unwrap_or(0.0)
}

/// A measurement, not a check (run by hand: Quality with "measure" on). While three videos are being made, how long does
/// a camera that comes (back) take until its pictures arrive: with recording's ffmpeg programs at the same priority as
/// those that make the videos, and a step ahead? By turns, so that nothing else explains the difference.
#[test]
#[ignore]
fn how_soon_a_camera_is_back_on_a_busy_computer() {
    let Ok(ffmpeg) = std::env::var("GAZE_TEST_RECORDING") else { return };
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, NORMAL_PRIORITY_CLASS, SetPriorityClass};
        SetPriorityClass(GetCurrentProcess(), NORMAL_PRIORITY_CLASS);
    }
    #[cfg(windows)]
    println!("a program's turn on the processor lasts {:.0} ms here", turn());
    const SECS: f64 = 30.0;
    const LATE: [f64; 5] = [12.0, 14.5, 17.0, 19.5, 22.0];
    // A 1080p camera: 15 pictures a second, about 4 Mbit/s.
    let mut c = std::process::Command::new(&ffmpeg);
    c.args(["-v", "error", "-f", "lavfi", "-i", &format!("testsrc2=size=1920x1080:rate=15:duration={}", SECS + 6.0), "-c:v", "libx264", "-preset", "ultrafast"]);
    let made = c.args("-bf 0 -g 30 -b:v 4M -maxrate 4M -bufsize 4M -pix_fmt yuv420p -f mpegts pipe:1".split(' ')).output().unwrap();
    let video = Arc::new(made.stdout);
    let sent = pictures(&video);
    assert!(sent.len() > 300, "no test video: {}", String::from_utf8_lossy(&made.stderr));
    let mut took = [Vec::new(), Vec::new()];
    for _ in 0..8 {
        // (Not about priority any more: which step is slow when a camera takes 9 s instead of 4?)
        let first = 0;
        crate::load::FIRST.store(first as u32, std::sync::atomic::Ordering::Relaxed);
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        let one = |name: String, secs: f64| rt.spawn(late(name, ffmpeg.clone(), video.clone(), sent.clone(), secs));
        let began = Instant::now();
        let six: Vec<_> = (0..6).map(|i| one(format!("c{i}"), SECS)).collect();
        std::thread::sleep(Duration::from_secs(8));
        let others: Vec<_> = (0..3)
            .map(|_| {
                let mut c = std::process::Command::new(&ffmpeg);
                c.args("-v quiet -f lavfi -i testsrc2=size=1920x1080:rate=30 -c:v libx264 -preset medium -f null -".split(' ')).stdin(std::process::Stdio::null());
                #[cfg(windows)]
                std::os::windows::process::CommandExt::creation_flags(&mut c, 0x20);
                c.spawn().unwrap()
            })
            .collect();
        let mut back = Vec::new();
        for (i, at) in LATE.iter().enumerate() {
            std::thread::sleep(Duration::from_secs_f64(*at).saturating_sub(began.elapsed()));
            back.push(one(format!("late{i}"), SECS - at));
        }
        #[cfg(windows)]
        {
            let ask = "(Get-Process ffmpeg | Group-Object PriorityClass | ForEach-Object { \"$($_.Count) $($_.Name)\" }) -join ', '";
            let o = crate::load::std_cmd("powershell").args(["-NoProfile", "-Command", ask]).output().unwrap();
            println!("  ffmpeg programs: {}", String::from_utf8_lossy(&o.stdout).trim());
        }
        let got = |v: Vec<tokio::task::JoinHandle<Late>>| v.into_iter().map(|t| rt.block_on(t).unwrap()).collect::<Vec<_>>();
        let (six, back) = (got(six), got(back));
        drop(rt);
        for mut o in others {
            let _ = o.kill();
            let _ = o.wait();
        }
        let secs = |v: Vec<f64>| v.iter().map(|x| format!("{x:.1}")).collect::<Vec<_>>().join(" ");
        println!(
            "{}: the first picture after {} s; the six recorded {} of {SECS} s, {} and {} pictures of them came",
            ["as before", "ffmpeg first"][first],
            secs(back.iter().map(|x| x.first).collect()),
            secs(six.iter().map(|x| x.recorded).collect()),
            six.iter().map(|x| x.came).min().unwrap(),
            six.iter().map(|x| x.came).max().unwrap(),
        );
        println!(
            "    of the five: asked for {} s after the start, first video out of ffmpeg after {} s; connections {:?}",
            secs(back.iter().map(|x| x.asked).collect()),
            secs(back.iter().map(|x| x.first).collect()),
            back.iter().map(|x| x.connections).collect::<Vec<_>>(),
        );
        took[first].extend(back.iter().map(|x| if x.first.is_nan() { f64::INFINITY } else { x.first }));
    }
    for (how, mut t) in ["as before", "ffmpeg first"].into_iter().zip(took).filter(|x| !x.1.is_empty()) {
        t.sort_by(f64::total_cmp);
        println!("RESULT {how}: {} times, half of them within {:.1} s, the quickest {:.1}, the slowest {:.1}", t.len(), t[t.len() / 2], t[0], t[t.len() - 1]);
    }
}

#[allow(dead_code)]
struct Late {
    /// When each picture was sent, and how late it got through GAZE (ms).
    late: Vec<(Instant, f64)>,
    /// When the first one came (seconds).
    first: f64,
    came: usize,
    sent: usize,
    recorded: f64,
    connections: usize,
    /// When ffmpeg asked the camera for its video (seconds).
    asked: f64,
}

/// When each picture starts in an MPEG-TS video: its time (90 kHz) and place.
fn pictures(ts: &[u8]) -> Vec<(u64, usize)> {
    ts.chunks_exact(188)
        .enumerate()
        .filter_map(|(i, p)| {
            // A packet that starts a picture's data, after any extra header fields.
            let at = if p[3] & 0x20 != 0 { 5 + p[4] as usize } else { 4 };
            let d = p.get(at..at + 14).filter(|d| p[1] & 0x40 != 0 && d[..3] == [0, 0, 1] && d[3] & 0xf0 == 0xe0 && d[7] & 0x80 != 0)?;
            let n = |i: usize| d[i] as u64;
            Some(((n(9) >> 1 & 7) << 30 | n(10) << 22 | (n(11) >> 1) << 15 | n(12) << 7 | n(13) >> 1, i * 188))
        })
        .collect()
}

/// One camera recorded for `secs`.
async fn late(name: String, ffmpeg: String, video: Arc<Vec<u8>>, pics: Vec<(u64, usize)>, secs: f64) -> Late {
    // The camera is another device: its thread goes before everything on this computer.
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/video", server.local_addr().unwrap());
    let log: Arc<Mutex<Vec<(usize, Instant)>>> = Arc::default();
    let connections = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (l, c, length) = (log.clone(), connections.clone(), secs + 6.0);
    let asked: Arc<Mutex<Option<Instant>>> = Arc::default();
    let when = asked.clone();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        #[cfg(windows)]
        unsafe {
            use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL};
            SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
        }
        let (mut s, _) = server.accept().unwrap();
        c.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let _ = s.read(&mut [0u8; 4096]);
        *when.locked() = Some(Instant::now());
        let _ = s.write_all(b"HTTP/1.0 200 OK\r\nContent-Type: video/mp2t\r\n\r\n");
        let (start, mut at) = (Instant::now(), 0);
        while at < video.len() {
            std::thread::sleep(Duration::from_millis(10));
            let to = (((start.elapsed().as_secs_f64() / length).min(1.0) * video.len() as f64) as usize) / 188 * 188;
            if s.write_all(&video[at..to]).is_err() {
                break;
            }
            at = to;
            l.locked().push((at, Instant::now()));
        }
        // (A second connection is only counted.)
        while server.accept().is_ok() {
            c.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    });
    let dir = std::env::temp_dir().join(format!("gaze-late-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let cancel = CancellationToken::new();
    let relay = Relay::new(&name, (&name, false), "main stream", &url, "tcp", &ffmpeg, cancel.clone(), 0);
    let env = Arc::new(RuntimeEnv { ffmpeg_path: ffmpeg, segment_seconds: 10, hardware: HardwareConfig::default(), storage_dir: dir.clone() });
    let cam = CameraConfig { id: name.clone(), name: name.clone(), url, ..Default::default() };
    let recorder = Recorder::new(cam, RecSpec { label: "recording", relay: relay.clone(), dir: dir.clone(), prefix: name, segment_seconds: 10 }, env, cancel.clone());
    let task = tokio::spawn(recorder.clone().run());
    let mut rx = relay.subscribe();
    let mut came: Vec<(u64, Instant)> = Vec::new();
    let began = Instant::now();
    let end = tokio::time::Instant::now() + Duration::from_secs_f64(secs);
    while let Ok(Some(d)) = tokio::time::timeout_at(end, rx.recv()).await {
        let now = Instant::now();
        came.extend(pictures(&d).into_iter().map(|(t, _)| (t, now)));
    }
    let recorded = recorder.recorded_total();
    cancel.cancel();
    let _ = tokio::time::timeout(Duration::from_secs(20), task).await;
    let _ = std::fs::remove_dir_all(&dir);
    let log = log.locked().clone();
    // A picture is complete once the next one has begun.
    let ms = came
        .iter()
        .filter_map(|(t, at)| {
            let i = pics.iter().position(|p| p.0 - pics[0].0 == t - came[0].0)?;
            let whole = pics.get(i + 1)?.1 + 188;
            let sent = log.iter().find(|x| x.0 >= whole)?.1;
            Some((sent, at.saturating_duration_since(sent).as_secs_f64() * 1000.0))
        })
        .collect();
    Late {
        late: ms,
        first: came.first().map_or(f64::NAN, |c| (c.1 - began).as_secs_f64()),
        came: came.len(),
        sent: log.last().map_or(0, |l| pics.iter().filter(|p| p.1 < l.0).count()),
        recorded,
        connections: connections.load(std::sync::atomic::Ordering::Relaxed),
        asked: asked.locked().map_or(f64::NAN, |a| (a - began).as_secs_f64()),
    }
}
