//! Building ffmpeg command lines, GPU acceleration, and capability detection.

use crate::address::redact;
use crate::config::HardwareConfig;
use crate::sync::MutexExt;
use anyhow::{Context, Result, bail};
use base64::Engine;
use serde::Serialize;
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;
use tokio::process::Command;

/// A camera of another GAZE: `gaze://gaze:TOKEN@host:port/CAMERA?q=main`
/// (`gazes://` for https) → (its HTTP stream address, the token).
pub fn gaze_url(url: &str) -> Option<(String, String)> {
    let (tls, rest) = if let Some(r) = url.strip_prefix("gazes://") { (true, r) } else { (false, url.strip_prefix("gaze://")?) };
    let (auth, hostpath) = rest.rsplit_once('@').unwrap_or(("", rest));
    let token = auth.split_once(':').map(|(_, t)| t).unwrap_or(auth);
    let token = crate::address::pct_decode(token);
    let (hostport, path) = hostpath.split_once('/')?;
    let (cam, query) = path.split_once('?').unwrap_or((path, ""));
    let q = if query.contains("q=sub") { "sub" } else { "main" };
    Some((format!("{}://{hostport}/live/{cam}/stream.mp4?q={q}", if tls { "https" } else { "http" }), token))
}

/// What that GAZE sends there: the camera's video and sound as they are, in one MP4 without an end. (In that kind of
/// MP4 ffmpeg doesn't put the sound in its form for MP4 files by itself: it gave up as soon as some came.)
pub const FOR_ANOTHER_GAZE: [&str; 15] = [
    "-map",
    "0:v:0",
    "-map",
    "0:a:0?",
    "-c",
    "copy",
    "-bsf:a",
    "aac_adtstoasc",
    "-f",
    "mp4",
    "-movflags",
    "empty_moov+default_base_moof+frag_keyframe",
    "-frag_duration",
    "500000",
    "pipe:1",
];

/// Input options for a camera address.
///
/// An encrypted connection comes with a certificate, and cameras make theirs themselves. From version 9 on ffmpeg takes
/// only those an authority vouches for: it is told to take any, as it always did. (For another GAZE the settings say
/// whether its own one will do, see `remote::way`.)
pub async fn input_args(ffmpeg: &str, url: &str, transport: &str) -> Vec<String> {
    const ANY_CERTIFICATE: [&str; 2] = ["-tls_verify", "0"];
    let mut args: Vec<String> = Vec::new();
    let mut add = |more: &[&str]| args.extend(more.iter().map(|a| a.to_string()));
    if let Some(way) = crate::remote::way(url) {
        // (Not to connect again by itself, "-reconnect": it goes on with a new MP4 then, whose clock starts at zero, and
        // squeezes all of it into no time until that is where the old one was.)
        add(&["-rw_timeout", "15000000"]);
        if way.any_certificate {
            add(&ANY_CERTIFICATE);
        }
        add(&["-headers", &format!("Authorization: Bearer {}\r\n", way.token), "-i", &way.url]);
        return args;
    }
    let url = readable(url);
    match url.split_once("://").map(|(scheme, _)| scheme) {
        Some(scheme @ ("rtsp" | "rtsps")) => {
            // (The timeout of its socket is in microseconds.)
            add(&["-rtsp_transport", if transport == "udp" { "udp" } else { "tcp" }, "-timeout", "10000000"]);
            if scheme == "rtsps" && capabilities(ffmpeg).await.rtsp_certificates {
                add(&ANY_CERTIFICATE);
            }
        }
        Some("https" | "rtmps") => add(&ANY_CERTIFICATE),
        Some(_) => {}
        // Local file: play it in real time on a loop (test mode).
        None => add(&["-re", "-stream_loop", "-1"]),
    }
    add(&["-i", &url]);
    args
}

/// The address as ffmpeg can read it: with its beginning in small letters (phones write "Rtsp://"), and a colon after a
/// user name on its own. (An empty password, as no-name cameras often have: without the colon it doesn't sign in.)
fn readable(url: &str) -> String {
    let Some(p) = crate::address::parts(url) else { return url.to_string() };
    let scheme = p.scheme.to_ascii_lowercase();
    let no_password = p.login.filter(|l| matches!(&*scheme, "rtsp" | "rtsps" | "http" | "https") && !l.is_empty() && !l.contains(':')).map(|l| format!("{l}:"));
    if scheme == p.scheme && no_password.is_none() {
        return url.to_string();
    }
    crate::address::Parts { scheme: &scheme, login: no_password.as_deref().or(p.login), ..p }.url()
}

/// Hardware decoding options (placed before `-i`).
/// `keep_on_gpu` keeps decoded frames in GPU memory for a matching GPU encoder.
pub fn decode_args(hw: &HardwareConfig, keep_on_gpu: bool) -> Vec<String> {
    let mut a: Vec<String> = Vec::new();
    match hw.hwaccel.as_str() {
        "none" | "" => return a,
        other => {
            a.push("-hwaccel".into());
            a.push(other.into());
        }
    }
    if keep_on_gpu {
        a.push("-hwaccel_output_format".into());
        a.push(hw.hwaccel.clone());
    }
    a
}

/// True when decoder and encoder are on the same GPU API so frames never leave the GPU.
pub fn full_gpu_pipeline(hw: &HardwareConfig) -> bool {
    matches!((hw.hwaccel.as_str(), hw.resolved_encoder()), ("cuda", "h264_nvenc") | ("qsv", "h264_qsv"))
}

/// Does this ffmpeg encode with this GPU encoder here? (Tried once on a tiny
/// picture, then remembered; blocking: call it off the async threads.)
pub fn encoder_works(ffmpeg: &str, encoder: &str) -> bool {
    use crate::sync::MutexExt;
    static TRIED: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, bool>>> = std::sync::LazyLock::new(Default::default);
    if let Some(r) = TRIED.locked().get(encoder) {
        return *r;
    }
    let out = encoder_args(encoder, false);
    let mut c = crate::load::std_cmd(ffmpeg);
    c.args(["-v", "error", "-nostdin"]).args(["-f", "lavfi", "-i", "color=c=black:s=256x144:r=5:d=0.6"]).args(&out).args(["-f", "null", "-"]);
    let ok = crate::ran::output_blocking(c.stdin(Stdio::null())).is_ok_and(|o| o.status.success());
    TRIED.locked().insert(encoder.to_string(), ok);
    ok
}

/// The graphics card's H.264 encoder set up in Settings → Hardware, if there
/// is one and it works here (for re-encoding: exports).
pub async fn gpu_encoder(ffmpeg: &str, hw: &HardwareConfig) -> Option<String> {
    let enc = hw.resolved_encoder().to_string();
    if enc == "libx264" {
        return None;
    }
    let (f, e) = (ffmpeg.to_string(), enc.clone());
    tokio::task::spawn_blocking(move || encoder_works(&f, &e)).await.unwrap_or(false).then_some(enc)
}

/// H.264 encoder options (after the input).
pub fn encoder_args(encoder: &str, frames_on_gpu: bool) -> Vec<String> {
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    let mut out = match encoder {
        "h264_nvenc" => s(&["-c:v", "h264_nvenc", "-preset", "p4", "-cq", "23"]),
        "h264_qsv" => {
            let mut v = s(&["-c:v", "h264_qsv", "-global_quality", "23"]);
            if !frames_on_gpu {
                v.splice(0..0, s(&["-pix_fmt", "nv12"]));
            }
            v
        }
        "h264_amf" => s(&["-c:v", "h264_amf", "-quality", "balanced", "-rc", "cqp", "-qp_i", "23", "-qp_p", "23"]),
        "h264_mf" => s(&["-c:v", "h264_mf", "-b:v", "4M"]),
        _ => s(&["-c:v", "libx264", "-preset", "veryfast", "-crf", "23", "-pix_fmt", "yuv420p"]),
    };
    // Regular keyframes so files split cleanly and seeking is fast.
    out.extend(s(&["-force_key_frames", "expr:gte(t,n_forced*2)"]));
    out
}

/// ffprobe sits next to ffmpeg.
fn ffprobe_path(ffmpeg: &str) -> String {
    match ffmpeg.rfind("ffmpeg") {
        Some(i) => format!("{}ffprobe{}", &ffmpeg[..i], &ffmpeg[i + 6..]),
        None => "ffprobe".into(),
    }
}

async fn run(cmd: &mut Command, secs: u64) -> Result<std::process::Output> {
    crate::ran::output(cmd.stdin(Stdio::null()), Duration::from_secs(secs)).await
}

/// The most useful error from ffmpeg's stderr: the first line usually names the
/// root cause ("Cannot load libcuda.so.1"); later lines are generic fallout.
pub fn first_error(stderr: &[u8]) -> String {
    // (Not a failure: ffmpeg's advice about its options, and what is only for information (`-loglevel level+info`; from
    // go2rtc: "10:11:12.345 INF [api] listen …").)
    let aside = |l: &str| l.is_empty() || l.contains("WARNING: ") || [" INF ", " DBG ", " TRC ", "[info] ", "[verbose] "].iter().any(|i| l.contains(i));
    let line = String::from_utf8_lossy(stderr).lines().map(clean_line).find(|l| !aside(l)).unwrap_or_default();
    ["[fatal] ", "[error] ", "[warning] "].iter().find_map(|t| line.strip_prefix(t)).unwrap_or(&line).to_string()
}

/// Split ffmpeg's `[hevc @ 0x55d1…] message` (Linux/macOS) or
/// `[hevc @ 000002138f33…] message` (Windows) into (context name, message).
fn context(line: &str) -> Option<(&str, &str)> {
    let l = line.trim();
    let end = l.strip_prefix('[')?.find("] ")? + 1;
    let (name, addr) = l[1..end].rsplit_once(" @ ")?;
    let hex = addr.trim_start_matches("0x");
    (!hex.is_empty() && hex.chars().all(|c| c.is_ascii_hexdigit())).then(|| (name, l[end + 2..].trim()))
}

/// All of them ("[vist#0:0/h264 @ 0x5…] [dec:h264 @ 0x5…] message"): (the last name, message).
fn contexts(line: &str) -> (&str, &str) {
    let (mut name, mut msg) = ("", line.trim());
    while let Some((n, m)) = context(msg) {
        (name, msg) = (n, m);
    }
    (name, msg)
}

/// Strip ffmpeg's `[h264_nvenc @ 0x55...] ` context prefix.
pub fn clean_line(line: &str) -> String {
    contexts(line).1.to_string()
}

/// A line written under `-loglevel level+…`: its level, and the line without it. (The level stands behind what the
/// line is about: "[rtsp @ 0x5…] [error] method DESCRIBE failed: 404 Not Found".)
pub fn level_of(line: &str) -> (&str, String) {
    let mut rest = line.trim();
    let mut about = String::new();
    while let Some((tag, after)) = rest.strip_prefix('[').and_then(|r| r.split_once("] ")) {
        if ["panic", "fatal", "error", "warning", "info", "verbose", "debug"].contains(&tag) {
            return (tag, format!("{about}{}", after.trim_start()));
        }
        about += &format!("[{tag}] ");
        rest = after;
    }
    ("info", line.trim().to_string())
}

/// Of the error lines of one attempt, keep the most telling: the camera's own answer ("method DESCRIBE failed: 453
/// Not Enough Bandwidth") over ffmpeg's summary ("Error opening input files: Server returned 4XX Client Error …"),
/// and that over the lines that only say where ("Error opening input file rtsp://…").
pub fn keep_error(kept: &mut Option<String>, line: String) {
    let weak = |l: &str| l.starts_with("Error opening input file ") || l.starts_with("Connection to ");
    let answer = line.strip_prefix("method ").and_then(|l| l.split_once(" failed: "));
    if let Some((method, answer)) = answer {
        if kept.as_deref().is_none_or(weak) {
            // (ffmpeg up to 9.1 says "404 Not Found", newer ones "404 (Not Found)".)
            let answer = match answer.trim().strip_suffix(')').and_then(|a| a.split_once(" (")) {
                Some((code, reason)) if code.parse::<u16>().is_ok() => format!("{code} {reason}"),
                _ => answer.to_string(),
            };
            *kept = Some(format!("the camera answered {} to {method}", answer.trim()));
        }
    } else if let Some(reason) = line.strip_prefix("Error opening input files: ").or(line.strip_prefix("Error opening input: ")) {
        if kept.as_deref().is_none_or(weak) {
            *kept = Some(reason.to_string());
        }
    } else if kept.is_none() {
        *kept = Some(line);
    }
}

/// For the tests that need ffmpeg: is there one, with libx264 and libx265? Without it they are skipped, but not on GitHub's
/// Windows machine, where nobody would notice.
#[cfg(test)]
pub fn for_tests() -> bool {
    static THERE: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        let all = std::process::Command::new("ffmpeg").args(["-hide_banner", "-encoders"]).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
        ["libx264", "libx265"].iter().all(|e| all.as_ref().is_ok_and(|a| a.contains(e)))
    });
    assert!(*THERE || std::env::var_os("GITHUB_ACTIONS").is_none(), "this test needs ffmpeg with libx264 and libx265");
    if !*THERE {
        eprintln!("skipped: no ffmpeg with libx264 and libx265");
    }
    *THERE
}

/// Decoders whose complaints are about individual damaged/missing frames.
/// ("NULL": a stream still being looked at when ffmpeg joins it.)
const DECODERS: &[&str] = &["h264", "hevc", "h265", "mpeg4", "mjpeg", "h263", "aac", "pcm_alaw", "pcm_mulaw", "adpcm_g726", "adpcm_g726le", "opus", "NULL"];

/// Separates useful ffmpeg messages from per-frame noise.
///
/// When a decoder joins a live stream mid-way, or a network packet is lost,
/// ffmpeg prints a warning for every affected frame ("Could not find ref with
/// POC 23", "First slice in a frame missing", "RTP: missed 3 packets"). The
/// picture recovers at the next keyframe, so these are counted and summarized
/// instead of flooding the log.
pub struct StderrFilter {
    pub decode_warnings: u64,
    lost_packets: u64,
    window: Instant,
}

impl Default for StderrFilter {
    fn default() -> Self {
        Self { decode_warnings: 0, lost_packets: 0, window: Instant::now() }
    }
}

impl StderrFilter {
    /// Returns the message if it is worth logging, or `None` for noise (counted).
    pub fn filter(&mut self, raw: &str) -> Option<String> {
        let line = raw.trim();
        if line.is_empty() {
            return None;
        }
        // ffmpeg's own de-duplication of the noise below.
        if line.starts_with("Last message repeated") {
            return None;
        }
        let (name, msg) = contexts(line);
        if let Some(rest) = msg.strip_prefix("RTP: missed ") {
            let n: u64 = rest.split_whitespace().next().and_then(|n| n.parse().ok()).unwrap_or(1);
            self.lost_packets += n;
            return None;
        }
        if DECODERS.contains(&name.strip_prefix("dec:").unwrap_or(name)) {
            self.decode_warnings += 1;
            return None;
        }
        Some(msg.to_string())
    }

    /// A one-line summary of suppressed noise: at most once a minute, or
    /// whenever `force` is set (e.g. when the process exits).
    pub fn summary(&mut self, force: bool) -> Option<String> {
        if self.decode_warnings + self.lost_packets == 0 {
            self.window = Instant::now();
            return None;
        }
        if !force && self.window.elapsed() < Duration::from_secs(60) {
            return None;
        }
        let mut parts = Vec::new();
        if self.decode_warnings > 0 {
            parts.push(format!("{} damaged/incomplete video frames", self.decode_warnings));
        }
        if self.lost_packets > 0 {
            parts.push(format!("{} lost network packets", self.lost_packets));
        }
        let msg = format!(
            "{} in the last {}s (normal when a stream starts; if it keeps happening, check the network/Wi-Fi)",
            parts.join(" and "),
            self.window.elapsed().as_secs().max(1)
        );
        *self = Self::default();
        Some(msg)
    }
}

// ---------- capability detection ----------

#[derive(Debug, Clone, Serialize, Default)]
pub struct Capabilities {
    pub ffmpeg_version: String,
    /// GPU decoders compiled into ffmpeg (not proof the hardware exists).
    pub hwaccels: Vec<String>,
    /// H.264 encoders compiled into ffmpeg.
    pub encoders: Vec<String>,
    /// Its RTSP reader can be told which certificates to take (from version 8 on; an older one takes any).
    #[serde(skip)]
    pub rtsp_certificates: bool,
}

/// What this ffmpeg can do. Asking starts it four times (a good tenth of a second), so the answer is remembered until
/// ffmpeg itself changes: another path, or a new file there. One that is found by name only (no path to look at) is
/// asked again after an hour, and one that didn't answer every time.
pub async fn capabilities(ffmpeg: &str) -> Capabilities {
    type File = Option<(std::time::SystemTime, u64)>;
    static KNOWN: std::sync::Mutex<Option<(String, File, Instant, Capabilities)>> = std::sync::Mutex::new(None);
    let file: File = std::fs::metadata(ffmpeg).ok().and_then(|m| Some((m.modified().ok()?, m.len())));
    if let Some((path, f, at, caps)) = KNOWN.locked().as_ref()
        && path == ffmpeg
        && *f == file
        && (file.is_some() || at.elapsed() < Duration::from_secs(3600))
    {
        return caps.clone();
    }
    let caps = ask_capabilities(ffmpeg).await;
    if !caps.ffmpeg_version.is_empty() {
        *KNOWN.locked() = Some((ffmpeg.to_string(), file, Instant::now(), caps.clone()));
    }
    caps
}

async fn ask_capabilities(ffmpeg: &str) -> Capabilities {
    let mut caps = Capabilities::default();
    if let Ok(o) = run(crate::load::cmd(ffmpeg).arg("-version"), 10).await {
        caps.ffmpeg_version = String::from_utf8_lossy(&o.stdout).lines().next().unwrap_or("").to_string();
    }
    if let Ok(o) = run(crate::load::cmd(ffmpeg).args(["-hide_banner", "-hwaccels"]), 10).await {
        caps.hwaccels = String::from_utf8_lossy(&o.stdout).lines().skip(1).map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
    }
    if let Ok(o) = run(crate::load::cmd(ffmpeg).args(["-hide_banner", "-encoders"]), 10).await {
        let text = String::from_utf8_lossy(&o.stdout);
        caps.encoders =
            crate::config::ENCODERS.iter().filter(|e| **e != "auto").filter(|e| text.lines().any(|l| l.split_whitespace().nth(1) == Some(**e))).map(|e| e.to_string()).collect();
    }
    if let Ok(o) = run(crate::load::cmd(ffmpeg).args(["-hide_banner", "-h", "demuxer=rtsp"]), 10).await {
        caps.rtsp_certificates = String::from_utf8_lossy(&o.stdout).contains("-tls_verify");
    }
    caps
}

#[derive(Debug, Clone, Serialize)]
pub struct TestResult {
    pub ok: bool,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct HwTest {
    pub decoder: TestResult,
    pub encoder: TestResult,
}

/// Actually try the selected GPU decoder and encoder on a generated test clip.
pub async fn test_hardware(ffmpeg: &str, hw: &HardwareConfig) -> HwTest {
    let clip = std::env::temp_dir().join(format!("nvr-hwtest-{}.mp4", std::process::id()));
    let lavfi = ["-f", "lavfi", "-i", "testsrc2=size=1280x720:rate=25", "-t", "2"];

    // Encoder.
    let encoder = hw.resolved_encoder().to_string();
    let out = encoder_args(&encoder, false);
    let enc = run(crate::load::cmd(ffmpeg).args(["-hide_banner", "-loglevel", "error", "-y"]).args(lavfi).args(&out).arg(&clip), 30).await;
    let encoder_res = match enc {
        Ok(o) if o.status.success() => TestResult { ok: true, message: format!("{encoder} works") },
        Ok(o) => TestResult { ok: false, message: format!("{encoder} failed: {}", first_error(&o.stderr)) },
        Err(e) => TestResult { ok: false, message: format!("{encoder} failed: {e:#}") },
    };

    // Decoder: needs an H.264 clip; make one on the CPU if the GPU encoder failed.
    let decoder_res = if hw.hwaccel == "none" {
        TestResult { ok: true, message: "GPU decoding is off (CPU decoding)".into() }
    } else {
        let have_clip = encoder_res.ok
            || run(crate::load::cmd(ffmpeg).args(["-hide_banner", "-loglevel", "error", "-y"]).args(lavfi).args(["-c:v", "libx264", "-preset", "ultrafast"]).arg(&clip), 30)
                .await
                .is_ok_and(|o| o.status.success());
        if !have_clip {
            TestResult { ok: false, message: "could not create a test clip (is libx264 available?)".into() }
        } else {
            let dec =
                run(crate::load::cmd(ffmpeg).args(["-hide_banner", "-loglevel", "error"]).args(decode_args(hw, false)).arg("-i").arg(&clip).args(["-f", "null", "-"]), 30).await;
            match dec {
                Ok(o) if o.status.success() => TestResult {
                    ok: true,
                    message: if hw.hwaccel == "auto" { "auto: ffmpeg will use a GPU if it finds one, otherwise the CPU".into() } else { format!("{} decoding works", hw.hwaccel) },
                },
                Ok(o) => TestResult { ok: false, message: format!("{} failed: {}", hw.hwaccel, first_error(&o.stderr)) },
                Err(e) => TestResult { ok: false, message: format!("{} failed: {e:#}", hw.hwaccel) },
            }
        }
    };
    let _ = std::fs::remove_file(&clip);
    HwTest { decoder: decoder_res, encoder: encoder_res }
}

/// The processor time (seconds, user + system) ffmpeg took for a job, from
/// `-benchmark`'s "bench: utime=…s stime=…s" line.
fn bench_cpu(stderr: &[u8]) -> Option<f64> {
    let t = String::from_utf8_lossy(stderr);
    let l = t.lines().find(|l| l.contains("bench: utime="))?;
    let num = |k: &str| l.split(k).nth(1).and_then(|r| r.split('s').next()).and_then(|v| v.trim().parse::<f64>().ok());
    Some(num("utime=")? + num("stime=").unwrap_or(0.0))
}

/// How much processor time decoding `clip` and making the small RGB
/// pictures motion detection uses (as GAZE does it) takes with decoder `hw`.
async fn decode_cost(ffmpeg: &str, hw: &HardwareConfig, clip: &std::path::Path) -> Option<f64> {
    let o = run(
        crate::load::cmd(ffmpeg).args(["-hide_banner", "-benchmark", "-loglevel", "level+info"]).args(decode_args(hw, false)).arg("-i").arg(clip).args([
            "-vf",
            "scale=640:-2,format=rgb24",
            "-f",
            "null",
            "-",
        ]),
        60,
    )
    .await
    .ok()?;
    if !o.status.success() {
        return None;
    }
    bench_cpu(&o.stderr)
}

/// The best GPU video setup on this computer, measured: every GPU decoder
/// that works decodes a full-HD and a sub-stream-sized test clip, and the
/// one that leaves the processor least busy is used (for the small
/// sub-streams only when that's really cheaper than the processor alone);
/// then the first GPU encoder that encodes. Nothing on the GPU works: the
/// processor, as before.
/// What "Choose automatically" picked, remembered with what it was measured
/// with (ffmpeg's version and abilities): measuring takes a while.
const AUTO_FILE: &str = "hardware-auto.json";
const AUTO_VERSION: u32 = 1;

fn auto_key(caps: &Capabilities) -> String {
    format!("{AUTO_VERSION}|{}|{}|{}", caps.ffmpeg_version, caps.hwaccels.join(","), caps.encoders.join(","))
}

/// The remembered choice (decoder, encoder, sub-streams on the card), if it
/// was measured with this ffmpeg.
pub fn auto_cached(data_dir: &std::path::Path, caps: &Capabilities) -> Option<(String, String, bool)> {
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(data_dir.join(AUTO_FILE)).ok()?).ok()?;
    if v["key"].as_str()? != auto_key(caps) {
        return None;
    }
    Some((v["hwaccel"].as_str()?.to_string(), v["encoder"].as_str()?.to_string(), v["gpu_substreams"].as_bool()?))
}

pub fn auto_remember(data_dir: &std::path::Path, caps: &Capabilities, hw: &HardwareConfig) {
    let v = serde_json::json!({"key": auto_key(caps), "hwaccel": hw.hwaccel, "encoder": hw.encoder, "gpu_substreams": hw.gpu_substreams});
    let _ = crate::sync::write(&data_dir.join(AUTO_FILE), v.to_string());
}

/// First start (or ffmpeg changed): measure after GAZE has started, then
/// use the result (cameras restart only if it differs).
pub async fn auto_in_background(m: std::sync::Arc<crate::manager::Manager>, caps: Capabilities) {
    // Let the cameras connect first.
    tokio::time::sleep(Duration::from_secs(20)).await;
    let job = crate::jobs::start("files", "Testing the graphics card for video (once)".to_string());
    let cfg = m.config();
    let hw = auto_hardware(&cfg.server.ffmpeg_path, &caps, &cfg.hardware).await;
    auto_remember(&m.data_dir, &caps, &hw);
    tracing::info!(
        "video: decoding on {}, converting with {}",
        if hw.hwaccel == "none" { "the processor (no GPU decoder works)".to_string() } else { format!("the GPU ({})", hw.hwaccel) },
        hw.encoder
    );
    let now = m.config();
    if now.hardware.auto && (now.hardware.hwaccel != hw.hwaccel || now.hardware.encoder != hw.encoder || now.hardware.gpu_substreams != hw.gpu_substreams) {
        let hw = HardwareConfig { hwaccel: hw.hwaccel, encoder: hw.encoder, gpu_substreams: hw.gpu_substreams, ..now.hardware.clone() };
        let up = crate::manager::SettingsUpdate { hardware: Some(hw), ..Default::default() };
        if let Err(e) = m.update_settings(up).await {
            tracing::warn!("couldn't use the graphics card choice: {e:#}");
        }
    }
    job.step("done".to_string());
}

pub async fn auto_hardware(ffmpeg: &str, caps: &Capabilities, cur: &HardwareConfig) -> HardwareConfig {
    let mut hw = HardwareConfig { hwaccel: "none".into(), encoder: "libx264".into(), gpu_substreams: false, ..cur.clone() };
    // NVIDIA's own (CUDA) first: it decodes on the card with the least
    // copying; the others are measured too.
    let decoders: &[&str] = &["cuda", "d3d11va", "qsv", "dxva2"];
    let dir = std::env::temp_dir();
    let (big, small) = (dir.join(format!("gaze-bench-hd-{}.mp4", std::process::id())), dir.join(format!("gaze-bench-sd-{}.mp4", std::process::id())));
    let make = |size: &str, out: &std::path::Path| {
        let mut c = crate::load::cmd(ffmpeg);
        c.args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i"])
            .arg(format!("testsrc2=size={size}:rate=20"))
            .args(["-t", "8", "-c:v", "libx264", "-preset", "ultrafast", "-g", "40"])
            .arg(out);
        c
    };
    let have = run(&mut make("1920x1080", &big), 60).await.is_ok_and(|o| o.status.success()) && run(&mut make("640x360", &small), 60).await.is_ok_and(|o| o.status.success());
    if have {
        let cpu_big = decode_cost(ffmpeg, &HardwareConfig { hwaccel: "none".into(), ..cur.clone() }, &big).await;
        let cpu_small = decode_cost(ffmpeg, &HardwareConfig { hwaccel: "none".into(), ..cur.clone() }, &small).await;
        let mut best: Option<(HardwareConfig, f64, Option<f64>)> = None;
        for t in candidates(caps, decoders, cur) {
            let Some(cost) = decode_cost(ffmpeg, &t, &big).await else { continue };
            tracing::info!("GPU test: {} decoding uses {:.2}s of processor time (processor alone: {:.2}s)", t.hwaccel, cost, cpu_big.unwrap_or(f64::NAN));
            if best.as_ref().is_none_or(|b| cost < b.1) {
                let sm = decode_cost(ffmpeg, &t, &small).await;
                best = Some((t, cost, sm));
            }
        }
        if let Some((t, cost, sm)) = best
            && cpu_big.is_none_or(|c| cost < c * 0.9)
        {
            hw.hwaccel = t.hwaccel;
            // Sub-streams on the card too when that's cheaper there.
            hw.gpu_substreams = matches!((sm, cpu_small), (Some(g), Some(c)) if g < c * 0.9);
            tracing::info!("GPU test: chose {} (sub-streams on the {})", hw.hwaccel, if hw.gpu_substreams { "graphics card" } else { "processor" });
        }
    } else {
        // No test clips (no libx264): the first decoder that works.
        for t in candidates(caps, decoders, cur) {
            if test_hardware(ffmpeg, &t).await.decoder.ok {
                hw.hwaccel = t.hwaccel;
                hw.gpu_substreams = true;
                break;
            }
        }
    }
    let _ = std::fs::remove_file(&big);
    let _ = std::fs::remove_file(&small);
    // Encoders, best first; each is tried before it's used.
    for e in ["h264_nvenc", "h264_amf", "h264_qsv", "h264_mf"] {
        if !caps.encoders.iter().any(|x| x == e) {
            continue;
        }
        let t = HardwareConfig { hwaccel: "none".into(), encoder: e.into(), ..hw.clone() };
        if test_hardware(ffmpeg, &t).await.encoder.ok {
            hw.encoder = e.into();
            break;
        }
    }
    hw
}

/// The decoders to try: each one this ffmpeg has.
fn candidates(caps: &Capabilities, decoders: &[&str], cur: &HardwareConfig) -> Vec<HardwareConfig> {
    decoders.iter().filter(|d| caps.hwaccels.iter().any(|h| h == *d)).map(|d| HardwareConfig { hwaccel: d.to_string(), encoder: "libx264".into(), ..cur.clone() }).collect()
}

// ---------- camera probe ----------

#[derive(Debug, Clone, Serialize, Default, PartialEq)]
pub struct StreamInfo {
    pub kind: String,
    pub codec: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<f64>,
}

impl StreamInfo {
    /// Of sound, as ffmpeg describes it ("pcm_mulaw, 8000 Hz").
    pub fn sound(a: &str) -> Self {
        StreamInfo { kind: "audio".into(), codec: a.split(',').next().unwrap_or("").into(), ..Default::default() }
    }
}

/// Output for live pictures, one JPEG after another. One encoder thread is plenty (5 ms for a full HD picture); with
/// more, ffmpeg holds back as many pictures as there are threads once several came at the same time, as they do at the
/// start (measured: up to 0.4 s behind on 4 cores).
///
/// Their input isn't read with "nobuffer": that leaves out the start of the video, its keyframe too. The first picture
/// then came with the next keyframe, seconds later, and an old camera's (MPEG-4) was grey until then.
pub const LIVE_JPEG: [&str; 7] = ["-threads", "1", "-f", "image2pipe", "-c:v", "mjpeg", "pipe:1"];

#[derive(Debug, Clone, Serialize, Default)]
pub struct ProbeResult {
    pub ok: bool,
    pub error: Option<String>,
    pub streams: Vec<StreamInfo>,
    /// Why GAZE can't use its video, if it can't (it may have a picture all the same).
    pub unusable: Option<String>,
    /// Why there is no sound, if the camera announces some.
    pub no_sound: Option<String>,
    /// JPEG preview as a data: URL.
    pub snapshot: Option<String>,
}

/// Connect to a stream and grab a preview picture; what ffmpeg says on the way tells what the stream holds. (One
/// connection: many cameras allow only two or three, and count every login.)
pub async fn probe(ffmpeg: &str, url: &str, transport: &str) -> ProbeResult {
    let mut res = ProbeResult::default();
    let mut cmd = crate::load::cmd(ffmpeg);
    cmd.args(["-hide_banner", "-nostdin", "-nostats", "-loglevel", "level+info", NO_AUTOROTATE])
        .args(input_args(ffmpeg, url, transport).await)
        .args(["-frames:v", "1", "-an", "-vf", "scale='min(640,iw)':-2", "-q:v", "4", "-f", "image2pipe", "-c:v", "mjpeg", "pipe:1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let (mut child, lines) = match crate::ran::start(&mut cmd, "looking at a camera") {
        Ok(c) => c,
        Err(e) => return ProbeResult { error: Some(format!("cannot start ffmpeg: {}", e.root_cause())), ..res },
    };
    let (Some(mut out), Some(mut err)) = (child.stdout.take(), child.stderr.take()) else { return res };
    let (mut picture, mut said) = (Vec::new(), Vec::new());
    let in_time = tokio::time::timeout(Duration::from_secs(20), async { tokio::join!(out.read_to_end(&mut picture), err.read_to_end(&mut said)) }).await.is_ok();
    let mut why = None;
    let mut filter = StderrFilter::default();
    let said = String::from_utf8_lossy(&said);
    said.lines().for_each(|l| lines.add(l));
    for line in said.lines() {
        let (level, msg) = level_of(line);
        match level {
            // (What follows is the preview picture's own stream.)
            "info" if msg.contains("Output #0") => break,
            "info" => {
                let sound = crate::relay::parse_audio_line(&msg).map(|a| StreamInfo::sound(&a));
                res.streams.extend(crate::relay::parse_stream_line(&msg).or(sound));
            }
            "error" | "fatal" | "panic" => {
                if let Some(m) = filter.filter(&msg) {
                    keep_error(&mut why, redact(&m, url));
                }
            }
            _ => {}
        }
    }
    let video = res.streams.iter().find(|s| s.kind == "video");
    if let Some(v) = video {
        res.unusable = crate::relay::cant_take(&v.codec, url).await;
    }
    if picture.is_empty() {
        let seen = video.map(|v| format!("{} {}×{}", v.codec, v.width.unwrap_or(0), v.height.unwrap_or(0)));
        let error = match (why, seen) {
            (Some(e), None) => crate::remote::in_words(url, e),
            (Some(e), Some(v)) => format!("connected ({v}), but no picture came: {e}"),
            (None, Some(v)) => format!("connected ({v}), but no picture came within 20 seconds"),
            (None, None) if in_time => "there is no picture in this stream".into(),
            (None, None) => "the camera did not answer within 20 seconds (timed out)".into(),
        };
        res.error = Some(res.unusable.clone().unwrap_or(error));
        tracing::debug!(detail = lines.report(), "{} gives no picture: {}", crate::address::mask_url(url), res.error.as_deref().unwrap_or_default());
    } else {
        res.ok = true;
        res.snapshot = Some(format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(&picture)));
        // (A format that ffmpeg has no name for.)
        if res.streams.iter().any(|s| *s == StreamInfo::sound("none")) {
            res.no_sound = Some(crate::relay::unreadable(crate::whynot::name_of("audio", url).await.as_deref().unwrap_or("an unknown format")));
        }
    }
    res
}

// ---------- recorded files ----------

/// Video codec of a media file (e.g. "h264", "hevc").
/// A recording's picture and sound in one line (for the log): codec,
/// profile, size, frame rate; sound codec, rate, channels — or "no sound".
pub async fn describe(ffmpeg: &str, file: &std::path::Path) -> String {
    let o = run(
        crate::load::cmd(ffprobe_path(ffmpeg))
            .args(["-v", "error", "-show_entries", "stream=codec_type,codec_name,codec_tag_string,profile,width,height,r_frame_rate,sample_rate,channels", "-of", "json"])
            .arg(file),
        20,
    )
    .await;
    let Ok(o) = o else { return "couldn't be read".into() };
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap_or_default();
    let streams = v["streams"].as_array().cloned().unwrap_or_default();
    let s = |x: &serde_json::Value, k: &str| x[k].as_str().map(String::from).or_else(|| x[k].as_u64().map(|n| n.to_string())).unwrap_or_default();
    let mut parts = Vec::new();
    for st in &streams {
        match st["codec_type"].as_str() {
            Some("video") => parts.push(format!(
                "picture {} ({}{}) {}×{} {} fps",
                s(st, "codec_name"),
                s(st, "codec_tag_string"),
                {
                    let p = s(st, "profile");
                    if p.is_empty() { p } else { format!(", {p}") }
                },
                s(st, "width"),
                s(st, "height"),
                s(st, "r_frame_rate").split('/').collect::<Vec<_>>().as_slice().pipe_fps()
            )),
            Some("audio") => parts.push(format!("sound {} {} Hz {} ch", s(st, "codec_name"), s(st, "sample_rate"), s(st, "channels"))),
            _ => {}
        }
    }
    if !streams.iter().any(|x| x["codec_type"] == "audio") {
        parts.push("no sound".into());
    }
    parts.join(", ")
}

trait PipeFps {
    fn pipe_fps(&self) -> String;
}
impl PipeFps for [&str] {
    fn pipe_fps(&self) -> String {
        match self {
            [n, d] => match (n.parse::<f64>(), d.parse::<f64>()) {
                (Ok(n), Ok(d)) if d > 0.0 => format!("{:.0}", n / d),
                _ => "?".into(),
            },
            _ => "?".into(),
        }
    }
}

pub async fn video_codec(ffmpeg: &str, file: &std::path::Path) -> Option<String> {
    let o =
        run(crate::load::cmd(ffprobe_path(ffmpeg)).args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=codec_name", "-of", "default=nw=1:nk=1"]).arg(file), 20)
            .await
            .ok()?;
    let c = String::from_utf8_lossy(&o.stdout).trim().to_string();
    (!c.is_empty()).then_some(c)
}

/// Extra output options so copied H.265 plays on Apple devices.
pub async fn hevc_tag(ffmpeg: &str, file: &std::path::Path) -> Vec<String> {
    if video_codec(ffmpeg, file).await.as_deref() == Some("hevc") { vec!["-tag:v".into(), "hvc1".into()] } else { vec![] }
}

/// Duration of a media file in seconds.
pub async fn duration(ffmpeg: &str, file: &std::path::Path) -> Option<f64> {
    let o = run(crate::load::cmd(ffprobe_path(ffmpeg)).args(["-v", "error", "-show_entries", "format=duration", "-of", "default=nw=1:nk=1"]).arg(file), 30).await.ok()?;
    String::from_utf8_lossy(&o.stdout).trim().parse().ok()
}

/// Width ÷ height of a recording's picture as shown (pixel shape included).
pub async fn display_aspect(ffmpeg: &str, file: &std::path::Path) -> Option<f64> {
    let o = run(
        crate::load::cmd(ffprobe_path(ffmpeg))
            .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=width,height,sample_aspect_ratio", "-of", "default=nw=1"])
            .arg(file),
        30,
    )
    .await
    .ok()?;
    let text = String::from_utf8_lossy(&o.stdout).to_string();
    let get = |k: &str| text.lines().find_map(|l| l.strip_prefix(&format!("{k}="))).map(str::trim).map(String::from);
    let (w, h): (f64, f64) = (get("width")?.parse().ok()?, get("height")?.parse().ok()?);
    let sar = get("sample_aspect_ratio")
        .and_then(|s| {
            let (a, b) = s.split_once(':')?;
            let (a, b): (f64, f64) = (a.parse().ok()?, b.parse().ok()?);
            (a > 0.0 && b > 0.0).then_some(a / b)
        })
        .unwrap_or(1.0);
    (w > 0.0 && h > 0.0).then_some(w * sar / h)
}

/// Some cameras write an angle into their video (H.264 "display orientation": how the camera hangs, by its own reckoning).
/// Browsers ignore it and show the picture as it is; ffmpeg turns the picture by it, black corners and all, so time-lapse,
/// alert and detection pictures were tilted beside a straight video. With this (before `-i`) ffmpeg leaves it alone too.
pub const NO_AUTOROTATE: &str = "-noautorotate";

/// Takes that angle out of the pictures, first in the filters of a video made anew: ffmpeg would write it into the new file.
pub const NO_ANGLE: &str = "sidedata=mode=delete:type=DISPLAYMATRIX";

/// What to say before `-i` when pictures are made from a recording: `NO_AUTOROTATE`, unless the file itself is marked as
/// turned by "Rotate picture" (`Relay::input_args`): those ffmpeg must turn, as players do.
pub async fn angle_args(file: &std::path::Path) -> Option<&'static str> {
    let file = file.to_path_buf();
    let turned = tokio::task::spawn_blocking(move || crate::hls::turned(&file)).await.ok().flatten();
    (turned == Some(false)).then_some(NO_AUTOROTATE)
}

/// A small preview image of a recording.
pub async fn thumbnail(ffmpeg: &str, file: &std::path::Path, out: &std::path::Path) -> Result<()> {
    let o = run(
        crate::load::background(&mut crate::load::cmd(ffmpeg))
            .args(["-hide_banner", "-loglevel", "error", "-y"])
            .args(angle_args(file).await)
            .args(["-ss", "1", "-i"])
            .arg(file)
            .args(["-frames:v", "1", "-vf", "scale=320:-2", "-q:v", "5", "-update", "1"])
            .arg(out),
        30,
    )
    .await?;
    if !o.status.success() || !out.exists() {
        bail!("{}", first_error(&o.stderr));
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, serde::Deserialize, PartialEq)]
pub struct SpriteInfo {
    /// Seconds between pictures.
    pub interval: f64,
    pub count: u32,
    /// Pictures per row on each page.
    pub columns: u32,
    /// Pictures per page (pages are separate images).
    pub per_page: u32,
    pub pages: u32,
    pub tile_width: u32,
    pub tile_height: u32,
    /// The recording's own picture shape (width ÷ height). Pictures are
    /// stretched to fill their tile; the page shows them in this shape, or
    /// stretched like the video where the video is stretched too.
    #[serde(default)]
    pub aspect: f64,
    pub duration: f64,
    /// Changes whenever the pictures are regenerated (cache busting).
    pub version: u64,
}

/// Preview pictures ("sprites") for scrubbing and time-lapse: pages of
/// 10×10 small pictures, saved as `<prefix>-000.jpg`, `<prefix>-001.jpg` …
///
/// `dense`: one picture per second, every frame decoded (for the light
/// sub-stream copies). Otherwise keyframes only (fast for big HD files),
/// one picture per 2 seconds. Pictures are put together here rather than
/// by ffmpeg, so the count is exact (no black filler pictures) and a
/// picture that decoded black is replaced by the previous one.
pub async fn sprite(ffmpeg: &str, file: &std::path::Path, prefix: &std::path::Path, interval: f64, hw: &[String]) -> Result<SpriteInfo> {
    // On the graphics card when one is set up (Settings → GPU acceleration);
    // the processor if that fails for this file.
    if !hw.is_empty() {
        match sprite_with(ffmpeg, file, prefix, interval, hw).await {
            Ok(i) => return Ok(i),
            Err(e) => tracing::debug!("preview on the GPU failed ({e:#}); using the processor"),
        }
    }
    sprite_with(ffmpeg, file, prefix, interval, &[]).await
}

async fn sprite_with(ffmpeg: &str, file: &std::path::Path, prefix: &std::path::Path, interval: f64, hw: &[String]) -> Result<SpriteInfo> {
    use tokio::io::AsyncReadExt;
    const COLS: u32 = SPRITE_COLUMNS;
    const PER_PAGE: u32 = SPRITE_PER_PAGE;
    let (tw, th) = crate::picturelog::tile();
    let duration = duration(ffmpeg, file).await.unwrap_or(0.0);
    // One picture every `interval` seconds (Settings → Recording & storage),
    // from keyframes only (light on the computer).
    let interval = interval.max(1.0);
    let aspect = display_aspect(ffmpeg, file).await.unwrap_or(16.0 / 9.0);
    let vf = format!("fps=1/{interval},scale={tw}:{th}");
    let mut command = crate::load::cmd(ffmpeg);
    let cmd = crate::load::background(&mut command);
    cmd.args(["-hide_banner", "-loglevel", "error"]);
    cmd.args(hw);
    cmd.args(["-skip_frame", "nokey"]);
    cmd.args(angle_args(file).await);
    cmd.arg("-i")
        .arg(file)
        .args(["-an", "-vf", &vf, "-f", "rawvideo", "-pix_fmt", "rgb24", "pipe:1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let (mut child, said) = crate::ran::start(cmd, "scrubbing pictures")?;
    said.listen(child.stderr.take());
    let mut out = child.stdout.take().context("no output")?;
    let frame_len = (tw * th * 3) as usize;
    let mut page: Vec<Vec<u8>> = Vec::new();
    let mut last: Option<Vec<u8>> = None;
    // Flat pictures at the start of the current page, waiting for a good one.
    let mut waiting: Vec<usize> = Vec::new();
    let (mut count, mut pages) = (0u32, 0u32);
    let save = |tiles: Vec<Vec<u8>>, n: u32| {
        let p = std::path::PathBuf::from(format!("{}-{n:03}.jpg", prefix.display()));
        async move { tokio::task::spawn_blocking(move || write_sprite_page(&p, &tiles, (tw, th))).await? }
    };
    let timeout = Duration::from_secs(600);
    let started = Instant::now();
    // Stopped because ffmpeg went quiet for a minute or the whole thing took too long (a slow network drive),
    // not because the recording ended: what was made is only the first part of it.
    let mut cut_short = false;
    loop {
        let mut buf = vec![0u8; frame_len];
        match tokio::time::timeout(Duration::from_secs(60), out.read_exact(&mut buf)).await {
            Ok(Ok(_)) => {}
            Ok(Err(_)) => break,
            Err(_) => {
                cut_short = true;
                break;
            }
        }
        // A picture that decoded as one flat colour (black, or the green of
        // a frame that couldn't be decoded): keep the previous one, or, at
        // the start, the next good one.
        if flat_picture(&buf) {
            match &last {
                Some(prev) => buf = prev.clone(),
                None => waiting.push(page.len()),
            }
        } else {
            for i in waiting.drain(..) {
                if let Some(t) = page.get_mut(i) {
                    t.clone_from(&buf);
                }
            }
            last = Some(buf.clone());
        }
        page.push(buf);
        count += 1;
        if page.len() as u32 == PER_PAGE {
            waiting.clear();
            save(std::mem::take(&mut page), pages).await?;
            pages += 1;
        }
        if started.elapsed() > timeout {
            cut_short = true;
            break;
        }
    }
    let why = said.over(&mut child).await;
    if !page.is_empty() {
        save(page, pages).await?;
        pages += 1;
    }
    if count == 0 {
        bail!("no pictures could be read from the recording{}", why.map(|w| format!(": {w}")).unwrap_or_default());
    }
    // Not kept as if it were complete (it would never be made again): the caller keeps the older one, or tries later.
    if cut_short && duration > 0.0 && (count as f64) * interval < duration * 0.8 {
        bail!("the preview was cut short ({count} pictures of about {}): the drive was too slow", (duration / interval).round());
    }
    let version = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    Ok(SpriteInfo {
        interval,
        count,
        columns: COLS,
        per_page: PER_PAGE,
        pages,
        tile_width: tw,
        tile_height: th,
        aspect,
        duration: if duration > 0.0 { duration } else { count as f64 * interval },
        version,
    })
}

/// Pictures per row on a time-lapse page, and per page.
pub const SPRITE_COLUMNS: u32 = 10;
pub const SPRITE_PER_PAGE: u32 = 100;

/// One time-lapse page: the pictures (RGB, `tile` size each) in rows.
fn write_sprite_page(p: &std::path::Path, tiles: &[Vec<u8>], (tw, th): (u32, u32)) -> Result<()> {
    let rows = (tiles.len() as u32).div_ceil(SPRITE_COLUMNS);
    let (w, h) = (SPRITE_COLUMNS * tw, rows * th);
    let mut img = vec![0u8; (w * h * 3) as usize];
    for (i, t) in tiles.iter().enumerate() {
        let (cx, cy) = ((i as u32 % SPRITE_COLUMNS) * tw, (i as u32 / SPRITE_COLUMNS) * th);
        for y in 0..th {
            let dst = (((cy + y) * w + cx) * 3) as usize;
            let src = (y * tw * 3) as usize;
            img[dst..dst + (tw * 3) as usize].copy_from_slice(&t[src..src + (tw * 3) as usize]);
        }
    }
    let jpg = crate::imgutil::encode_jpeg(&img, w, h, 70)?;
    let tmp = p.with_extension("jpg.tmp");
    std::fs::write(&tmp, jpg)?;
    std::fs::rename(&tmp, p)?;
    Ok(())
}

/// An RGB picture that is (nearly) one flat colour: nothing a camera
/// really shows, but what a frame that couldn't be decoded turns into.
pub fn flat_picture(rgb: &[u8]) -> bool {
    let mut sum = [0f64; 3];
    let mut sq = [0f64; 3];
    let mut n = 0f64;
    for px in rgb.chunks_exact(3).step_by(29) {
        for c in 0..3 {
            let v = px[c] as f64;
            sum[c] += v;
            sq[c] += v * v;
        }
        n += 1.0;
    }
    if n == 0.0 {
        return true;
    }
    (0..3).all(|c| sq[c] / n - (sum[c] / n).powi(2) < 9.0)
}

/// A path for an ffmpeg concat list. ffmpeg resolves relative paths in the
/// list against the list file's own folder, so always write the full path
/// (with forward slashes, and quotes escaped).
pub fn concat_path(path: &std::path::Path) -> String {
    let full = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    full.display().to_string().replace('\\', "/").replace('\'', "'\\''")
}

/// Join pieces of recordings into one MP4 as they are (no re-encoding, so
/// cuts snap to the nearest keyframe).
pub async fn export(ffmpeg: &str, parts: &[(std::path::PathBuf, f64, f64)], out: &std::path::Path) -> Result<()> {
    export_progress(ffmpeg, parts, out, None, None, None, |_| {}).await
}

/// Join pieces of recordings into one MP4, telling `progress` how many
/// seconds of video are done. With `size` the pieces are re-encoded to that
/// picture size (H.264 + AAC), so the main stream and the sub-stream can be
/// mixed: they can't simply be joined, their picture sizes differ (the
/// sub-stream is stretched to fill, as the pages show it). Re-encoding runs
/// at low priority so that it never slows recording or live view. With `osd` the camera's name and the time are drawn
/// into the picture; that re-encodes too, at the first file's size where none is given.
pub async fn export_progress(
    ffmpeg: &str,
    parts: &[(std::path::PathBuf, f64, f64)],
    out: &std::path::Path,
    mut size: Option<(u32, u32)>,
    gpu: Option<(&HardwareConfig, &str)>,
    osd: Option<&crate::osd::Osd>,
    mut progress: impl FnMut(f64),
) -> Result<()> {
    if osd.is_some()
        && size.is_none()
        && let Some(p) = parts.first()
    {
        // (Even: the encoders take no other.)
        size = Some(video_size(ffmpeg, &p.0).await.map(|(w, h)| (w & !1, h & !1)).context("the video's size can't be read")?);
    }
    // Re-encoding on the graphics card (decoding and encoding) when it's set
    // up and works; if that fails part-way (another program has the encoder,
    // a driver problem) it's done again on the processor.
    if size.is_some()
        && let Some((hw, enc)) = gpu
    {
        match export_runs(ffmpeg, parts, out, size, Some((hw, enc)), osd, &mut progress).await {
            Ok(()) => return Ok(()),
            Err(e) => tracing::warn!("export: re-encoding with {enc} failed ({e:#}); doing it on the processor instead"),
        }
    }
    export_runs(ffmpeg, parts, out, size, None, osd, &mut progress).await
}

/// What a recording file holds, as far as joining it with others goes.
#[derive(Clone, PartialEq, Debug)]
struct Kind {
    codec: String,
    width: u64,
    height: u64,
    fps: f64,
    audio: bool,
}

async fn file_kind(ffmpeg: &str, file: &std::path::Path) -> Option<Kind> {
    let o =
        run(crate::load::cmd(ffprobe_path(ffmpeg)).args(["-v", "error", "-show_entries", "stream=codec_type,codec_name,width,height,r_frame_rate", "-of", "json"]).arg(file), 30)
            .await
            .ok()?;
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).ok()?;
    let streams = v["streams"].as_array()?;
    let video = streams.iter().find(|s| s["codec_type"] == "video")?;
    Some(Kind {
        codec: video["codec_name"].as_str().unwrap_or("").into(),
        width: video["width"].as_u64().unwrap_or(0),
        height: video["height"].as_u64().unwrap_or(0),
        fps: video["r_frame_rate"].as_str().and_then(parse_rate).unwrap_or(0.0),
        audio: streams.iter().any(|s| s["codec_type"] == "audio"),
    })
}

/// Group parts into runs of the same kind of video (`group` gives each
/// part's kind).
fn runs<T: Clone, K: PartialEq + Clone>(parts: &[T], kinds: &[K]) -> Vec<(K, Vec<T>)> {
    let mut out: Vec<(K, Vec<T>)> = Vec::new();
    for (p, k) in parts.iter().zip(kinds) {
        match out.last_mut() {
            Some((lk, v)) if lk == k => v.push(p.clone()),
            _ => out.push((k.clone(), vec![p.clone()])),
        }
    }
    out
}

/// Re-encoding a mix of the main stream and the sub-stream. ffmpeg's
/// concat list assumes every file is the same kind of video: it sets the
/// decoder up from the first file and reads the rest the same way, so the
/// HD parts (another size, often another codec) came out as coloured blocks.
/// So each run of the same kind is re-encoded on its own, to the same size,
/// frame rate and sound, and the results (now all alike) are joined as
/// they are.
async fn export_runs(
    ffmpeg: &str,
    parts: &[(std::path::PathBuf, f64, f64)],
    out: &std::path::Path,
    size: Option<(u32, u32)>,
    gpu: Option<(&HardwareConfig, &str)>,
    osd: Option<&crate::osd::Osd>,
    progress: &mut impl FnMut(f64),
) -> Result<()> {
    if size.is_none() || parts.len() < 2 {
        return export_once(ffmpeg, parts, out, size, gpu, None, osd, progress).await;
    }
    let mut kinds = Vec::with_capacity(parts.len());
    for p in parts {
        // (A file that can't be read is taken as the same as the one before.)
        let k = file_kind(ffmpeg, &p.0).await.or_else(|| kinds.last().cloned()).unwrap_or(Kind { codec: String::new(), width: 0, height: 0, fps: 0.0, audio: false });
        kinds.push(k);
    }
    let groups = runs(parts, &kinds);
    let fps = kinds.iter().map(|k| k.fps).fold(0.0, f64::max).clamp(5.0, 30.0).round();
    if groups.len() == 1 {
        return export_once(ffmpeg, parts, out, size, gpu, Some((fps, groups[0].0.audio)), osd, progress).await;
    }
    let mut pieces = Vec::new();
    let (mut done, mut first) = (0.0, 0);
    let res = async {
        for (i, (kind, group)) in groups.iter().enumerate() {
            let piece = out.with_extension(format!("part{i}.mp4"));
            pieces.push(piece.clone());
            let len: f64 = group.iter().map(|p| (p.2 - p.1).max(0.0)).sum();
            let base = done;
            let osd = osd.map(|o| o.of(first, group.len()));
            export_once(ffmpeg, group, &piece, size, gpu, Some((fps, kind.audio)), osd.as_ref(), &mut |d| progress(base + d)).await?;
            done += len;
            first += group.len();
        }
        let joined: Vec<(std::path::PathBuf, f64, f64)> = pieces.iter().map(|p| (p.clone(), 0.0, 1e9)).collect();
        export_once(ffmpeg, &joined, out, None, None, None, None, &mut |_| {}).await?;
        progress(done);
        anyhow::Ok(())
    }
    .await;
    for p in &pieces {
        let _ = std::fs::remove_file(p);
    }
    res
}

#[allow(clippy::too_many_arguments)]
async fn export_once(
    ffmpeg: &str,
    parts: &[(std::path::PathBuf, f64, f64)],
    out: &std::path::Path,
    size: Option<(u32, u32)>,
    gpu: Option<(&HardwareConfig, &str)>,
    // When re-encoding: the frame rate, and whether the files have sound
    // (silence is added when they don't, so every piece has a sound track).
    alike: Option<(f64, bool)>,
    osd: Option<&crate::osd::Osd>,
    progress: &mut impl FnMut(f64),
) -> Result<()> {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let list = out.with_extension("txt");
    let mut text = String::new();
    for (path, inpoint, outpoint) in parts {
        text.push_str(&format!("file '{}'\ninpoint {inpoint:.3}\n", concat_path(path)));
        // (An end past the file's own end: to the end.)
        if *outpoint < 1e8 {
            text.push_str(&format!("outpoint {outpoint:.3}\n"));
        }
    }
    std::fs::write(&list, text)?;
    let drawn = out.with_extension("ass");
    let total: f64 = parts.iter().map(|p| (p.2 - p.1).max(0.0)).sum();
    let mut cmd = crate::load::cmd(ffmpeg);
    cmd.args(["-hide_banner", "-loglevel", "error", "-nostats", "-progress", "pipe:1", "-y"]);
    // (Decoded on the graphics card too; the pictures come back for resizing.)
    let (pre, enc_out) = match gpu {
        Some((hw, enc)) => (decode_args(hw, false), encoder_args(enc, false)),
        None => (vec![], ["-c:v", "libx264", "-preset", "veryfast", "-crf", "23", "-pix_fmt", "yuv420p"].map(String::from).to_vec()),
    };
    if size.is_some() {
        // (A piece is read from the whole picture before its start, with times below 0, and a bit past its end: `trim` leaves that out. Without
        // -copyts ffmpeg would move everything later instead, and the clock in the picture would be wrong.)
        cmd.arg("-copyts").args(&pre);
        if let Some(p) = parts.first() {
            cmd.args(angle_args(&p.0).await);
        }
    }
    cmd.args(["-f", "concat", "-safe", "0", "-i"]).arg(&list);
    let silent = matches!(alike, Some((_, false)));
    if size.is_some() && silent {
        cmd.args(["-f", "lavfi", "-i", "anullsrc=r=16000:cl=mono"]);
    }
    match size {
        Some((w, h)) => {
            crate::load::background(&mut cmd);
            // The encoder's own picture filter (VAAPI: upload to the card) goes after the resize.
            let mut vf = format!("{NO_ANGLE},trim=start=0:end={total:.3},scale={w}:{h},setsar=1");
            if let Some((fps, _)) = alike {
                vf.push_str(&format!(",fps={fps}"));
            }
            if let Some(o) = osd {
                std::fs::write(&drawn, o.subtitles(&parts.iter().map(|p| (p.2 - p.1).max(0.0)).collect::<Vec<_>>(), w, h))?;
                vf = format!("{vf},{}", crate::osd::filter(&drawn));
            }
            let mut rest = Vec::new();
            let mut it = enc_out.into_iter();
            while let Some(a) = it.next() {
                if a == "-vf" {
                    if let Some(f) = it.next() {
                        vf = format!("{vf},{f}");
                    }
                } else {
                    rest.push(a);
                }
            }
            cmd.args(["-map", "0:v:0", "-map", if silent { "1:a:0" } else { "0:a:0?" }, "-vf", &vf]).args(&rest);
            cmd.args(["-c:a", "aac", "-b:a", "96k", "-ar", "16000", "-ac", "1", "-af", &format!("atrim=start=0:end={total:.3},aresample=async=1")]);
            if silent {
                cmd.arg("-shortest");
            }
        }
        None => {
            let tag = match parts.first() {
                Some(p) => hevc_tag(ffmpeg, &p.0).await,
                None => vec![],
            };
            cmd.args(["-c", "copy", "-avoid_negative_ts", "make_zero"]).args(&tag);
        }
    }
    cmd.args(["-movflags", "+faststart"]).arg(out);
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let res = async {
        let (mut child, said) = crate::ran::start(&mut cmd, "making a video")?;
        said.listen(child.stderr.take());
        let stdout = child.stdout.take().context("no output")?;
        // Copying is quick; re-encoding takes about as long as the video on
        // a slow computer: the time limit allows for that.
        let limit = Duration::from_secs(600 + if size.is_some() { (total * 3.0) as u64 } else { 0 });
        let read = async {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(l)) = lines.next_line().await {
                if let Some(us) = l.strip_prefix("out_time_us=").and_then(|v| v.trim().parse::<i64>().ok()) {
                    progress((us as f64 / 1e6).clamp(0.0, total));
                }
            }
            child.wait().await
        };
        let in_time = tokio::time::timeout(limit, read).await;
        let why = said.over(&mut child).await;
        in_time.context("timed out")?.context("ffmpeg stopped")?;
        if let Some(why) = why {
            bail!("{why}");
        }
        progress(total);
        Ok(())
    }
    .await;
    let _ = std::fs::remove_file(&list);
    let _ = std::fs::remove_file(&drawn);
    if res.is_err() {
        let _ = std::fs::remove_file(out);
    }
    res
}

/// Make a video smaller to fit `max_bytes` (an email attachment): at most
/// 720 lines high, H.264 at the bitrate that fits its `secs`, mono AAC.
pub async fn shrink_to(ffmpeg: &str, input: &std::path::Path, out: &std::path::Path, max_bytes: u64, secs: f64) -> Result<()> {
    // 85% of the room for the video (the container and audio take the rest).
    let kbps = ((max_bytes as f64 * 8.0 * 0.85 / secs.max(1.0) / 1000.0) as u64).saturating_sub(48).clamp(150, 4000);
    let (rate, buf) = (format!("{kbps}k"), format!("{}k", kbps * 2));
    let o = run(
        crate::load::cmd(ffmpeg)
            .args(["-hide_banner", "-loglevel", "error", "-y"])
            .args(angle_args(input).await)
            .arg("-i")
            .arg(input)
            .args(["-vf", &format!("{NO_ANGLE},scale=-2:'min(720,ih)'"), "-c:v", "libx264", "-preset", "veryfast", "-b:v", &rate, "-maxrate", &rate, "-bufsize", &buf])
            .args(["-c:a", "aac", "-b:a", "48k", "-ac", "1", "-movflags", "+faststart"])
            .arg(out),
        300,
    )
    .await?;
    if !o.status.success() {
        bail!("could not make the video smaller: {}", first_error(&o.stderr));
    }
    Ok(())
}

/// A video file's first video and audio codec names, as ffprobe says them
/// ("h264", "hevc"; "aac", "pcm_alaw"); empty when there is none.
pub async fn codecs(ffmpeg: &str, file: &std::path::Path) -> (String, String) {
    let one = |kind: &'static str| {
        let (f, file) = (ffprobe_path(ffmpeg), file.to_path_buf());
        async move {
            let o = run(crate::load::cmd(f).args(["-v", "error", "-select_streams", kind, "-show_entries", "stream=codec_name", "-of", "csv=p=0"]).arg(file), 30).await.ok()?;
            Some(String::from_utf8_lossy(&o.stdout).lines().next().unwrap_or("").trim().to_string())
        }
    };
    (one("v:0").await.unwrap_or_default(), one("a:0").await.unwrap_or_default())
}

/// What a web player (Google Drive, OneDrive, a browser) needs to play a
/// video at once: H.264 picture, AAC (or no) sound, and the index at the
/// front ("faststart"). Cameras often record H.265 and G.711 sound, which
/// Google Drive spends ages "processing" or never plays.
pub fn web_plan(video: &str, audio: &str) -> WebPlan {
    let audio_ok = audio.is_empty() || audio == "aac";
    if video == "h264" { if audio_ok { WebPlan::Remux } else { WebPlan::RemuxAudio } } else { WebPlan::Encode }
}

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum WebPlan {
    /// Copy as it is, index to the front.
    Remux,
    /// Copy the picture, sound to AAC.
    RemuxAudio,
    /// Picture to H.264 (the graphics card's encoder when set up), sound to AAC.
    Encode,
}

/// A copy of `input` at `out` that plays straight away on the web
/// (`web_plan`). The original is never touched. Runs at low priority
/// (`load::cmd`); a 10-minute limit. `may_encode`: false keeps the picture
/// as it is (no copy is made when only re-encoding would help: None), for
/// 24/7 recordings, whose re-encoding would keep the processor busy.
pub async fn web_copy(ffmpeg: &str, hw: &crate::config::HardwareConfig, input: &std::path::Path, out: &std::path::Path, may_encode: bool) -> Result<Option<WebPlan>> {
    let (v, a) = codecs(ffmpeg, input).await;
    if v.is_empty() {
        bail!("no video in {}", input.display());
    }
    let mut plan = web_plan(&v, &a);
    if plan == WebPlan::Encode && !may_encode {
        if a.is_empty() || a == "aac" {
            return Ok(None);
        }
        plan = WebPlan::RemuxAudio;
    }
    let mut c = crate::load::cmd(ffmpeg);
    c.args(["-hide_banner", "-loglevel", "error", "-y"]);
    match plan {
        WebPlan::Remux => {
            c.arg("-i").arg(input).args(["-map", "0:v:0", "-map", "0:a:0?", "-c", "copy"]);
        }
        WebPlan::RemuxAudio => {
            c.arg("-i").arg(input).args(["-map", "0:v:0", "-map", "0:a:0?", "-c:v", "copy", "-c:a", "aac", "-b:a", "64k"]);
        }
        WebPlan::Encode => {
            let enc = gpu_encoder(ffmpeg, hw).await.unwrap_or_else(|| "libx264".into());
            let args = encoder_args(&enc, false);
            c.args(angle_args(input).await).arg("-i").arg(input).args(["-map", "0:v:0", "-map", "0:a:0?", "-vf", NO_ANGLE]).args(&args).args(["-c:a", "aac", "-b:a", "64k"]);
        }
    }
    c.args(["-movflags", "+faststart", "-f", "mp4"]).arg(out);
    let o = run(&mut c, 600).await?;
    if !o.status.success() {
        let _ = std::fs::remove_file(out);
        bail!("could not make a web-playable copy: {}", first_error(&o.stderr));
    }
    Ok(Some(plan))
}

/// A video file's picture size (width, height).
pub async fn video_size(ffmpeg: &str, file: &std::path::Path) -> Option<(u32, u32)> {
    let o = run(crate::load::cmd(ffprobe_path(ffmpeg)).args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=width,height", "-of", "csv=p=0:s=x"]).arg(file), 30)
        .await
        .ok()?;
    let t = String::from_utf8_lossy(&o.stdout);
    let (w, h) = t.trim().lines().next()?.split_once('x')?;
    let (w, h): (u32, u32) = (w.trim().parse().ok()?, h.trim().parse().ok()?);
    (w > 0 && h > 0).then_some((w & !1, h & !1))
}

fn parse_rate(r: &str) -> Option<f64> {
    let (n, d) = r.split_once('/')?;
    let (n, d): (f64, f64) = (n.parse().ok()?, d.parse().ok()?);
    (d > 0.0 && n > 0.0).then(|| (n / d * 100.0).round() / 100.0)
}

#[cfg(test)]
mod web_tests {
    use super::*;

    #[test]
    fn web_copies_change_only_what_a_web_player_needs() {
        assert_eq!(web_plan("h264", "aac"), WebPlan::Remux);
        assert_eq!(web_plan("h264", ""), WebPlan::Remux, "no sound");
        assert_eq!(web_plan("h264", "pcm_alaw"), WebPlan::RemuxAudio, "camera sound (G.711)");
        assert_eq!(web_plan("hevc", "aac"), WebPlan::Encode, "H.265: Google Drive can't play it at once");
    }

    /// A camera-like clip (H.265, G.711 sound) becomes H.264 + AAC with the
    /// index at the front; the original is left as it was.
    #[tokio::test]
    async fn a_camera_clip_becomes_web_playable() {
        if !for_tests() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("gaze-web-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (src, out) = (dir.join("cam.mp4"), dir.join("web.mp4"));
        // (ffmpeg writes G.711 only into the MOV kind of the format.)
        let made = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc=s=320x240:r=10:d=2", "-f", "lavfi", "-i", "sine=d=2"])
            .args(["-c:v", "libx265", "-x265-params", "log-level=error", "-tag:v", "hvc1", "-c:a", "pcm_alaw", "-f", "mov"])
            .arg(&src)
            .status()
            .is_ok_and(|s| s.success());
        assert!(made);
        let before = std::fs::read(&src).unwrap();
        let hw = crate::config::HardwareConfig::default();
        assert_eq!(web_copy("ffmpeg", &hw, &src, &out, true).await.unwrap(), Some(WebPlan::Encode));
        assert_eq!(codecs("ffmpeg", &out).await, ("h264".to_string(), "aac".to_string()));
        let o = std::fs::read(&out).unwrap();
        let (moov, mdat) = (o.windows(4).position(|w| w == b"moov").unwrap(), o.windows(4).position(|w| w == b"mdat").unwrap());
        assert!(moov < mdat, "index at the front");
        assert_eq!(std::fs::read(&src).unwrap(), before, "the original is untouched");
        // A 24/7 recording: the picture isn't re-encoded, only the sound.
        assert_eq!(web_copy("ffmpeg", &hw, &src, &out, false).await.unwrap(), Some(WebPlan::RemuxAudio));
        assert_eq!(codecs("ffmpeg", &out).await, ("hevc".to_string(), "aac".to_string()));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
pub mod gaze_tests {
    use super::*;
    use std::io::{Read, Write};
    use std::sync::Arc;

    #[tokio::test]
    async fn gives_ffmpeg_addresses_it_can_read() {
        let args = |url: &'static str| input_args("no-such-ffmpeg", url, "tcp");
        for (typed, wanted) in [
            // An empty password.
            ("rtsp://admin@10.0.0.5:554/a?x=1@2", "rtsp://admin:@10.0.0.5:554/a?x=1@2"),
            // Written by a phone.
            ("Rtsp://Admin:Pw@Cam.local/A", "rtsp://Admin:Pw@Cam.local/A"),
            ("HTTP://admin@10.0.0.5/v", "http://admin:@10.0.0.5/v"),
        ] {
            assert_eq!(args(typed).await.pop().unwrap(), wanted);
        }
        for as_it_is in ["rtsp://admin:pw@10.0.0.5/a", "rtsp://admin:@10.0.0.5/a", "rtsp://10.0.0.5/user@home", "rtmp://key@10.0.0.5/live", "http://10.0.0.5/v", "clip.mp4"] {
            assert_eq!(args(as_it_is).await.pop().unwrap(), as_it_is);
        }
        assert_eq!(args("RTSP://10.0.0.5/a").await[..2], ["-rtsp_transport", "tcp"]);
        // Only encrypted ones know the word (and only a newer RTSP reader).
        for (url, any) in [("https://10.0.0.5/v", true), ("rtmps://10.0.0.5/v", true), ("http://10.0.0.5/v", false), ("rtsps://10.0.0.5/v", false), ("rtsp://10.0.0.5/v", false)] {
            assert_eq!(args(url).await.contains(&"-tls_verify".to_string()), any, "{url}");
        }
    }

    /// What answers here speaks an encrypted connection with a certificate it made itself, as cameras do, and lets
    /// nobody in.
    pub fn with_its_own_certificate() -> u16 {
        let key = rcgen::KeyPair::generate().unwrap();
        let cert = rcgen::CertificateParams::new(vec!["camera.local".into()]).unwrap().self_signed(&key).unwrap();
        let key = rustls::pki_types::PrivateKeyDer::try_from(key.serialize_der()).unwrap();
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert.der().clone()], key)
            .unwrap();
        let config = Arc::new(config);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for mut tcp in listener.incoming().flatten() {
                let _ = tcp.set_read_timeout(Some(Duration::from_secs(5)));
                let mut tls = rustls::ServerConnection::new(config.clone()).unwrap();
                let mut camera = rustls::Stream::new(&mut tls, &mut tcp);
                let (mut asked, mut piece) = (Vec::new(), [0; 1024]);
                while !asked.ends_with(b"\r\n\r\n") {
                    match camera.read(&mut piece) {
                        Ok(n) if n > 0 => asked.extend_from_slice(&piece[..n]),
                        _ => break,
                    }
                }
                let speaks = if asked.starts_with(b"GET ") { "HTTP/1.1" } else { "RTSP/1.0" };
                let _ = write!(camera, "{speaks} 401 Unauthorized\r\nCSeq: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                tls.send_close_notify();
                let _ = tls.write_tls(&mut tcp);
            }
        });
        port
    }

    #[tokio::test]
    async fn takes_the_certificate_a_camera_made_itself() {
        if !for_tests() {
            return;
        }
        let port = with_its_own_certificate();
        for scheme in ["rtsps", "https"] {
            let said = probe("ffmpeg", &format!("{scheme}://127.0.0.1:{port}/cam"), "tcp").await.error.unwrap();
            assert!(said.contains("401"), "{scheme}: {said}");
        }
        // An ffmpeg that takes only those of an authority, unless it is told to take any (from version 9 on): what it
        // says then is understood.
        let help = run(Command::new("ffmpeg").args(["-hide_banner", "-h", "protocol=tls"]), 10).await.unwrap();
        let strict = String::from_utf8_lossy(&help.stdout).lines().any(|l| l.contains("-tls_verify") && l.contains("default true"));
        let o = run(Command::new("ffmpeg").args(["-v", "error", "-i", &format!("https://127.0.0.1:{port}/cam"), "-f", "null", "-"]), 20).await.unwrap();
        let said = String::from_utf8_lossy(&o.stderr).into_owned();
        assert_eq!(said.contains("401"), !strict, "{said}");
        assert!(!strict || crate::oswhy::explained(&said).contains("certificate"), "{said}");
    }

    #[tokio::test]
    async fn another_gaze_gets_picture_and_sound() {
        if !for_tests() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("gaze-link-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let picture = ["-f", "lavfi", "-i", "testsrc2=size=320x240:rate=15"];
        let beep = ["-f", "lavfi", "-i", "sine=frequency=440"];
        // As a camera's connection passes it on.
        let camera = ["-t", "2", "-c:v", "libx264", "-g", "15", "-c:a", "aac", "-ar", "16000", "-f", "mpegts"];
        for (sound, wanted) in [(&beep[..], "aac"), (&[], "")] {
            let (ts, mp4) = (dir.join("camera.ts"), dir.join("link.mp4"));
            let o = run(Command::new("ffmpeg").args(["-v", "error", "-y"]).args(picture).args(sound).args(camera).arg(&ts), 30).await.unwrap();
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
            let mut link = Command::new("ffmpeg");
            link.args(["-v", "error"]).args(crate::relay::pipe_input_args()).args(FOR_ANOTHER_GAZE).stdin(std::fs::File::open(&ts).unwrap());
            let o = link.output().await.unwrap();
            assert!(o.status.success() && o.stderr.is_empty(), "{}", String::from_utf8_lossy(&o.stderr));
            std::fs::write(&mp4, &o.stdout).unwrap();
            assert_eq!(codecs("ffmpeg", &mp4).await, ("h264".to_string(), wanted.to_string()));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn gaze_addresses() {
        let (u, t) = gaze_url("gaze://gaze:abc%2Bdef@192.168.1.9:8080/front?q=sub").unwrap();
        assert_eq!(u, "http://192.168.1.9:8080/live/front/stream.mp4?q=sub");
        assert_eq!(t, "abc+def");
        let (u, _) = gaze_url("gazes://gaze:x@cabin.ts.net:8443/drive").unwrap();
        assert_eq!(u, "https://cabin.ts.net:8443/live/drive/stream.mp4?q=main");
        assert!(gaze_url("rtsp://a/b").is_none());
    }
}

#[cfg(test)]
mod tests {
    /// A camera that writes an angle into its video: pictures and videos made from it are straight, as browsers show it,
    /// and a recording turned by "Rotate picture" is still turned. (Needs ffmpeg: skipped without.)
    #[tokio::test]
    async fn an_angle_in_the_video_tilts_no_picture() {
        if !for_tests() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("gaze-angle-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = |n: &str| dir.join(n).to_string_lossy().into_owned();
        let ff = |args: &[&str]| {
            let o = std::process::Command::new("ffmpeg").args(["-v", "error", "-y"]).args(args).output().unwrap();
            assert!(o.status.success(), "{args:?}: {}", String::from_utf8_lossy(&o.stderr));
        };
        let (plain, tilted, turned) = (p("plain.mp4"), p("tilted.mp4"), p("turned.mp4"));
        // (Nothing dark in it: a tilted picture has black corners. In pieces, as GAZE records.)
        let pieces = ["-movflags", "+frag_keyframe+empty_moov+default_base_moof"];
        ff(&[
            "-f",
            "lavfi",
            "-i",
            "color=white:s=320x180:r=5:d=4,drawbox=60:40:120:90:gray:fill,drawbox=200:20:80:120:0xc0c0c0:fill",
            "-c:v",
            "libx264",
            "-g",
            "5",
            "-pix_fmt",
            "yuv420p",
            pieces[0],
            pieces[1],
            &plain,
        ]);
        ff(&["-i", &plain, "-c", "copy", "-bsf:v", "h264_metadata=display_orientation=insert:rotate=57", pieces[0], pieces[1], &tilted]);
        ff(&["-display_rotation", "270", "-i", &plain, "-c", "copy", pieces[0], pieces[1], &turned]);
        for (f, t) in [(&plain, false), (&tilted, false), (&turned, true)] {
            assert_eq!(crate::hls::turned(std::path::Path::new(f)), Some(t), "{f}");
        }
        let light = |f: &crate::imgutil::Frame| f.rgb.iter().all(|&v| v > 80);
        let tilted = std::path::Path::new(&tilted);
        // (So the test is about something: ffmpeg by itself tilts it.)
        ff(&["-i", &tilted.to_string_lossy(), "-frames:v", "1", &p("own.jpg")]);
        assert!(!light(&crate::imgutil::decode_jpeg(&std::fs::read(p("own.jpg")).unwrap()).unwrap()));

        thumbnail("ffmpeg", tilted, &dir.join("t.jpg")).await.unwrap();
        assert!(light(&crate::imgutil::decode_jpeg(&std::fs::read(p("t.jpg")).unwrap()).unwrap()), "thumbnail");
        assert!(light(&crate::identify::grab("ffmpeg", tilted, 1.0).await.unwrap()), "alert picture");
        let i = sprite("ffmpeg", tilted, &dir.join("s"), 1.0, &[]).await.unwrap();
        assert!(i.count >= 2, "{i:?}");
        let page = crate::imgutil::decode_jpeg(&std::fs::read(p("s-000.jpg")).unwrap()).unwrap();
        let first: Vec<u8> = (0..i.tile_height).flat_map(|y| page.rgb[(y * page.width * 3) as usize..][..(i.tile_width * 3) as usize].to_vec()).collect();
        assert!(first.iter().all(|&v| v > 80), "time-lapse");
        // A video made anew is straight, and doesn't carry the angle on.
        let small = dir.join("small.mp4");
        shrink_to("ffmpeg", tilted, &small, 5_000_000, 4.0).await.unwrap();
        ff(&["-i", &small.to_string_lossy(), "-frames:v", "1", &p("small.jpg")]);
        assert!(light(&crate::imgutil::decode_jpeg(&std::fs::read(p("small.jpg")).unwrap()).unwrap()), "smaller video");
        // "Rotate picture" still turns.
        let f = crate::identify::grab("ffmpeg", std::path::Path::new(&turned), 1.0).await.unwrap();
        assert_eq!((f.width, f.height), (180, 320));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An export that mixes the sub-stream (small H.264 with sound) and the
    /// main stream (larger H.265, another frame rate, no sound) decodes
    /// without a single error from start to end, at full length. (Joined
    /// in one concat list, the H.265 parts came out as coloured blocks.)
    /// The camera's name and the time in a video that leaves GAZE: of pieces with a gap between them, HD and sub-stream
    /// mixed or not, in a folder whose name has signs that ffmpeg's filters use. (Needs ffmpeg: skipped without.)
    #[tokio::test]
    async fn draws_the_display_into_a_video() {
        if !for_tests() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("gaze osd it's [1], a;b {}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let make = |name: &str, size: &str| {
            let f = dir.join(name);
            let src = format!("color=gray:size={size}:rate=10:duration=6");
            assert!(std::process::Command::new("ffmpeg").args(["-v", "error", "-y", "-f", "lavfi", "-i", &src, "-c:v", "libx264", "-g", "10"]).arg(&f).status().unwrap().success());
            f
        };
        let (hd, sd) = (make("hd.mp4", "1280x720"), make("sd.mp4", "320x180"));
        let t = crate::clock::Local::now();
        let starts = vec![t, t + crate::clock::Duration::hours(1)];
        let osd = crate::osd::Osd::new(&Default::default(), &crate::config::CameraConfig { name: "It's the Gate: 100%".into(), ..Default::default() }, starts).unwrap();
        // How far the picture `secs` in, in the part x, y, w, h, is from the plain grey: (darkest, brightest).
        let look = |f: &std::path::Path, secs: &str, part: &str| {
            let o = std::process::Command::new("ffmpeg")
                .args(["-v", "error", "-ss", secs, "-i"])
                .arg(f)
                .args(["-frames:v", "1", "-vf", &format!("crop={part},format=gray"), "-f", "rawvideo", "-"])
                .output()
                .unwrap();
            assert!(!o.stdout.is_empty(), "{}", String::from_utf8_lossy(&o.stderr));
            (*o.stdout.iter().min().unwrap(), *o.stdout.iter().max().unwrap())
        };
        for (what, second, size) in [("one stream", &hd, None), ("mixed", &sd, Some((1280, 720)))] {
            let out = dir.join(format!("{what}.mp4"));
            export_progress("ffmpeg", &[(hd.clone(), 1.5, 4.0), (second.clone(), 0.0, 3.0)], &out, size, None, Some(&osd), |_| {}).await.unwrap();
            assert_eq!(video_size("ffmpeg", &out).await, Some((1280, 720)), "{what}");
            let secs = duration("ffmpeg", &out).await.unwrap();
            assert!((5.3..5.8).contains(&secs), "{what}: {secs} s");
            for at in ["0.3", "4.5"] {
                for (corner, part) in [("time", "400:60:0:0"), ("name", "400:60:0:660")] {
                    let (dark, bright) = look(&out, at, part);
                    assert!(dark < 90 && bright > 220, "{what}: no {corner} at {at} s: {dark} to {bright}");
                }
                let (dark, bright) = look(&out, at, "600:400:640:160");
                assert!(dark > 110 && bright < 145, "{what}: something drawn where nothing should be: {dark} to {bright}");
            }
        }
        assert_eq!(std::fs::read_dir(&dir).unwrap().flatten().filter(|e| e.path().extension().is_some_and(|x| x == "ass" || x == "txt")).count(), 0, "left behind");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Needs ffmpeg with libx264 and libx265 (skipped without).
    #[tokio::test]
    async fn a_mixed_export_decodes_cleanly() {
        use std::process::Command;
        let ff = |args: &[&str]| Command::new("ffmpeg").args(["-hide_banner", "-loglevel", "error", "-y"]).args(args).output();
        if !for_tests() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("nvr-mixed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (sub, main) = (dir.join("sub.mp4"), dir.join("main.mp4"));
        let s = sub.to_str().unwrap();
        assert!(
            ff(&["-f", "lavfi", "-i", "testsrc2=size=320x180:rate=15", "-f", "lavfi", "-i", "sine", "-t", "4", "-c:v", "libx264", "-g", "8", "-c:a", "aac", "-shortest", s])
                .unwrap()
                .status
                .success()
        );
        let m = main.to_str().unwrap();
        assert!(
            ff(&["-f", "lavfi", "-i", "testsrc=size=640x360:rate=25", "-t", "4", "-c:v", "libx265", "-x265-params", "log-level=error:keyint=12:min-keyint=12", m])
                .unwrap()
                .status
                .success()
        );
        let out = dir.join("out.mp4");
        let parts = vec![(sub.clone(), 0.0, 3.0), (main.clone(), 0.0, 3.0), (sub.clone(), 1.0, 4.0), (main.clone(), 1.0, 3.0)];
        super::export_progress("ffmpeg", &parts, &out, Some((640, 360)), None, None, |_| {}).await.unwrap();
        let o = out.to_str().unwrap();
        let check = Command::new("ffmpeg").args(["-hide_banner", "-v", "error", "-i", o, "-f", "null", "-"]).output().unwrap();
        assert!(check.status.success() && check.stderr.is_empty(), "decoding errors: {}", String::from_utf8_lossy(&check.stderr));
        let probe = Command::new("ffprobe").args(["-v", "error", "-show_entries", "format=duration:stream=width,height,codec_type", "-of", "csv=p=0", o]).output().unwrap();
        let t = String::from_utf8_lossy(&probe.stdout);
        assert!(t.contains("video,640,360") && t.contains("audio"), "{t}");
        let secs: f64 = t.lines().last().unwrap().trim().parse().unwrap();
        assert!((11.0..12.5).contains(&secs), "length {secs} (cuts snap back to a keyframe)");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn flat_pictures() {
        assert!(super::flat_picture(&[0, 135, 0].repeat(1000)));
        assert!(super::flat_picture(&[0u8; 3000]));
        let noisy: Vec<u8> = (0..3000u32).map(|i| (i * 7919 % 251) as u8).collect();
        assert!(!super::flat_picture(&noisy));
    }

    use super::*;

    #[test]
    fn ffprobe_next_to_ffmpeg() {
        assert_eq!(ffprobe_path("ffmpeg"), "ffprobe");
        assert_eq!(ffprobe_path("/opt/ffmpeg/bin/ffmpeg.exe"), "/opt/ffmpeg/bin/ffprobe.exe");
    }

    #[test]
    fn gpu_args() {
        let hw = HardwareConfig { hwaccel: "cuda".into(), encoder: "auto".into(), ..Default::default() };
        assert!(full_gpu_pipeline(&hw));
        assert_eq!(decode_args(&hw, true), ["-hwaccel", "cuda", "-hwaccel_output_format", "cuda"]);
        // Quick Sync takes the processor's pictures as nv12; frames already on the card go as they are.
        assert_eq!(encoder_args("h264_qsv", false)[..2], ["-pix_fmt", "nv12"]);
        assert_eq!(encoder_args("h264_qsv", true)[..2], ["-c:v", "h264_qsv"]);
        assert_eq!(parse_rate("15/1"), Some(15.0));
        assert_eq!(parse_rate("0/0"), None);
        assert_eq!(clean_line("[h264_nvenc @ 0x5560a47] Cannot load libcuda.so.1"), "Cannot load libcuda.so.1");
        assert_eq!(clean_line("[tcp] x"), "[tcp] x");
        assert_eq!(clean_line("[hevc @ 000002138f332440] First slice in a frame missing."), "First slice in a frame missing.");
    }

    #[test]
    fn only_the_decoders_this_ffmpeg_has_are_tried() {
        let caps = super::Capabilities { hwaccels: vec!["d3d11va".into(), "qsv".into()], ..Default::default() };
        let c = super::candidates(&caps, &["cuda", "d3d11va", "qsv", "dxva2"], &HardwareConfig::default());
        assert_eq!(c.iter().map(|h| h.hwaccel.as_str()).collect::<Vec<_>>(), ["d3d11va", "qsv"]);
        // Every encoder the settings offer has arguments of its own.
        for e in crate::config::ENCODERS.iter().filter(|e| **e != "auto") {
            let out = super::encoder_args(e, false);
            assert!(out.windows(2).any(|w| w[0] == "-c:v" && w[1] == *e), "{e}: {out:?}");
        }
    }

    #[test]
    fn names_the_fault_and_not_what_stands_before_it() {
        let of = |l: &[&str]| super::first_error(l.join("\n").as_bytes());
        assert_eq!(of(&["[h264_nvenc @ 0x55d0] Cannot load libnvidia-encode.so.1", "Conversion failed!"]), "Cannot load libnvidia-encode.so.1");
        let advice = "[vist#0:0/h264 @ 0x55cb] [warning] WARNING: defaulting hwaccel_output_format to qsv for compatibility with old commandlines.";
        assert_eq!(
            of(&[advice, "[info] Input #0, mov, from 'a.mp4':", "[AVHWDeviceContext @ 0x5] [error] Error creating a MFX session: -9.", "[fatal] x"]),
            "Error creating a MFX session: -9."
        );
        assert_eq!(of(&[]), "");
    }

    #[test]
    fn reads_the_level_of_a_line() {
        let of = |l: &str| level_of(l).0.to_string() + ": " + &level_of(l).1;
        assert_eq!(of("[error] Error opening input files: Input/output error"), "error: Error opening input files: Input/output error");
        // (Behind what the line is about. Taken for "info", the camera's own answer never reached the log.)
        assert_eq!(of("[rtsp @ 0x55d0] [error] method DESCRIBE failed: 404 Not Found"), "error: [rtsp @ 0x55d0] method DESCRIBE failed: 404 Not Found");
        assert_eq!(of("[in#0 @ 000001ae7039be00] [fatal] x"), "fatal: [in#0 @ 000001ae7039be00] x");
        assert_eq!(of("[info]   Stream #0:0: Video: h264 (High), yuv420p"), "info: Stream #0:0: Video: h264 (High), yuv420p");
        assert_eq!(of("Last message repeated 2 times"), "info: Last message repeated 2 times");
        assert_eq!(of("[Parsed_x @ 0x1] no level"), "info: [Parsed_x @ 0x1] no level");
    }

    /// Test connection on a file (needs ffmpeg with libx264: skipped without): what is in it, and a picture, from one run.
    #[tokio::test]
    async fn tests_a_stream_in_one_go() {
        if !for_tests() {
            return;
        }
        let clip = std::env::temp_dir().join(format!("nvr-probe-{}.mp4", std::process::id()));
        let c = clip.to_str().unwrap();
        let made = std::process::Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=1280x720:rate=10", "-f", "lavfi", "-i", "sine=sample_rate=8000", "-t", "1"])
            .args(["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-c:a", "aac", c])
            .output();
        assert!(made.is_ok_and(|o| o.status.success()));
        let r = probe("ffmpeg", c, "tcp").await;
        assert!(r.ok && r.error.is_none(), "{:?}", r.error);
        assert_eq!(
            r.streams.iter().map(|s| format!("{} {} {:?} {:?}", s.kind, s.codec, s.width, s.fps)).collect::<Vec<_>>(),
            ["video h264 Some(1280) Some(10.0)", "audio aac None None"]
        );
        assert!(r.snapshot.unwrap().len() > 5_000);
        let _ = std::fs::remove_file(&clip);
        // And why there is nothing.
        let r = probe("ffmpeg", c, "tcp").await;
        assert!(!r.ok && r.error.as_deref().is_some_and(|e| e.contains("No such file")), "{:?}", r.error);
    }

    #[test]
    fn filters_decoder_noise() {
        let mut f = StderrFilter::default();
        assert_eq!(f.filter("[hevc @ 000001ae7039be00] Could not find ref with POC 23"), None);
        assert_eq!(f.filter("[h264 @ 0x55d1c2a0] error while decoding MB 3 4"), None);
        // (Newer ones name the stream first.)
        assert_eq!(f.filter("[vist#0:0/h264 @ 0x55d1c2a0] [dec:h264 @ 0x55d1c3b0] Error submitting packet to decoder"), None);
        assert_eq!(f.filter("Last message repeated 2 times"), None);
        assert_eq!(f.filter("[rtsp @ 0x5512] RTP: missed 7 packets"), None);
        assert_eq!(
            f.filter("[tcp @ 0x5512] Connection to tcp://10.0.0.5:554 failed: Connection refused").as_deref(),
            Some("Connection to tcp://10.0.0.5:554 failed: Connection refused")
        );
        assert_eq!(f.filter("Error opening input file x.").as_deref(), Some("Error opening input file x."));
        assert!(f.summary(false).is_none()); // not a minute yet
        let s = f.summary(true).unwrap();
        assert!(s.starts_with("3 damaged/incomplete video frames and 7 lost network packets"), "{s}");
        assert!(f.summary(true).is_none());
    }
}
