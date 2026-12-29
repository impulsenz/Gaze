//! Streaming a camera live to YouTube, Facebook, Twitch or any RTMP server
//! (camera → General → Stream live). The camera's own video is passed
//! through when the service takes it (H.264), so it costs almost nothing;
//! sound is added (silent if the camera has none: YouTube needs a soundtrack).
//! When it must be converted (H.265, privacy areas), the graphics card set up
//! in Settings → Hardware decodes and encodes it if it can (`stream_encoder`),
//! so a stream doesn't fill the processor; failing that, the processor does.

use crate::config::CameraConfig;
use crate::manager::Manager;
use crate::sync::MutexExt;
use std::collections::{HashMap, HashSet};
use std::process::Stdio;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use tracing::{info, warn};

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct Status {
    pub live: bool,
    pub since: Option<crate::clock::DateTime<crate::clock::Local>>,
    pub error: Option<String>,
}
static STATUS: LazyLock<Mutex<HashMap<String, Status>>> = LazyLock::new(Default::default);
pub fn status(camera: &str) -> Option<Status> {
    STATUS.locked().get(camera).cloned()
}

/// Cameras whose stream stopped soon after starting on the graphics card:
/// they are converted on the processor from then on (until GAZE restarts).
static GPU_FAILED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);

/// Video options for converting the stream with `encoder` at a steady
/// bitrate (what live services want), keyframes every 2 s at 25 fps (after
/// the input). `filter`: the privacy areas, if any.
fn stream_encoder(encoder: &str, filter: Option<String>) -> Vec<String> {
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    let rate = s(&["-b:v", "3000k", "-maxrate", "3500k", "-bufsize", "6000k", "-g", "50"]);
    let mut out = match encoder {
        "h264_nvenc" => s(&["-c:v", "h264_nvenc", "-preset", "p4", "-tune", "ll", "-rc", "cbr"]),
        "h264_qsv" => s(&["-pix_fmt", "nv12", "-c:v", "h264_qsv", "-preset", "veryfast"]),
        "h264_amf" => s(&["-c:v", "h264_amf", "-usage", "lowlatency", "-rc", "cbr"]),
        "h264_mf" => s(&["-c:v", "h264_mf"]),
        _ => s(&["-c:v", "libx264", "-preset", "veryfast", "-tune", "zerolatency", "-pix_fmt", "yuv420p"]),
    };
    out.extend(rate);
    if let Some(f) = filter {
        out.extend(["-vf".to_string(), f]);
    }
    out
}

/// The address with the stream key hidden, for logs.
fn safe(url: &str) -> String {
    match url.rfind('/') {
        Some(i) if i + 1 < url.len() => format!("{}/••••", &url[..i]),
        _ => url.to_string(),
    }
}

async fn stream(mgr: &Arc<Manager>, cam: &CameraConfig) -> anyhow::Result<()> {
    let rt = mgr.camera(&cam.id).ok_or_else(|| anyhow::anyhow!("camera not running"))?;
    let relay = rt.relay_main.clone();
    // (While the camera is offline there is nothing to send. The settings changed: it starts anew with them.)
    let Some(_connected) = relay.video().await else { return Ok(()) };
    let connection = relay.status().connects;
    let info = relay.wait_info(Duration::from_secs(15)).await;
    let other = info.as_ref().is_some_and(|i| i.codec != "h264");
    let has_audio = relay.audio().is_some_and(|a| !a.is_empty());
    let cfg = mgr.config();
    let ffmpeg = cfg.server.ffmpeg_path.clone();
    // Not every service takes H.265 (and none an old camera's MPEG-4), and privacy areas must be painted in.
    let convert = other || !rt.cfg.privacy.is_empty();
    let gpu = if convert && !GPU_FAILED.locked().contains(&cam.id) { crate::ffmpeg::gpu_encoder(&ffmpeg, &cfg.hardware).await } else { None };
    let encoder = gpu.clone().unwrap_or_else(|| "libx264".into());
    let video = stream_encoder(&encoder, rt.cfg.privacy_filter());
    let mut cmd = crate::load::cmd(&ffmpeg);
    cmd.args(["-hide_banner", "-loglevel", "error", "-fflags", "+genpts"]);
    if gpu.is_some() {
        // Decoded on the graphics card too (H.265 is the heavy part to decode).
        cmd.args(crate::ffmpeg::decode_args(&cfg.hardware, false));
    }
    if convert {
        cmd.args(relay.own_angle_args());
    }
    cmd.args(relay.input_args());
    if !has_audio {
        cmd.args(["-f", "lavfi", "-i", "anullsrc=channel_layout=stereo:sample_rate=44100"]);
    }
    cmd.args(["-map", "0:v:0", "-map", if has_audio { "0:a:0" } else { "1:a:0" }]);
    if convert {
        cmd.args(&video);
    } else {
        cmd.args(["-c:v", "copy"]);
    }
    cmd.args(["-c:a", "aac", "-b:a", "128k", "-ar", "44100"]);
    if !has_audio {
        cmd.arg("-shortest");
    }
    cmd.args(["-f", "flv", cam.stream_url.trim()]).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped()).kill_on_drop(true);
    let (mut child, said) = crate::ran::start(&mut cmd, &format!("[{}] live stream", cam.name))?;
    said.listen(child.stderr.take());
    let stop = tokio_util::sync::CancellationToken::new();
    let _feed = crate::relay::feed(relay.subscribe(), child.stdin.take().unwrap(), stop.clone(), &said);
    let _stop = stop.drop_guard();
    STATUS.locked().insert(cam.id.clone(), Status { live: true, since: Some(crate::clock::Local::now()), error: None });
    info!(
        "[{}] streaming live to {}{}",
        cam.name,
        safe(&cam.stream_url),
        if !convert {
            String::new()
        } else if let Some(g) = &gpu {
            format!(" (converted on the graphics card: {g})")
        } else {
            " (converted on the processor)".into()
        }
    );
    let started = std::time::Instant::now();
    // Until it ends, or the settings change.
    let cfg_changed = async {
        loop {
            tokio::time::sleep(Duration::from_secs(3)).await;
            if mgr.config().cameras.iter().find(|c| c.id == cam.id) != Some(cam) {
                return;
            }
        }
    };
    tokio::select! {
        _ = child.wait() => {}
        _ = cfg_changed => { return Ok(()); }
    }
    said.over(&mut child).await;
    if relay.dropped(connection) {
        STATUS.locked().insert(cam.id.clone(), Status { live: false, since: None, error: Some("the camera's video ended; it goes on when that is back".into()) });
        return Ok(());
    }
    if let Some((why, _)) = said.was_cut_off() {
        anyhow::bail!("{why} (unless this computer is busy, the upload to the internet is too slow for it)");
    }
    let err = said.text();
    let last = err.lines().next_back().unwrap_or("the stream stopped").trim().to_string();
    // The graphics card gave up straight away: the processor next time.
    // (Only for the card's own errors: a wrong key or a dropped connection isn't its fault.)
    let card_error =
        ["nvenc", "qsv", "amf", "h264_mf", "cuda", "hwaccel", "hwupload", "device", "Cannot load", "encoder"].iter().any(|w| err.to_lowercase().contains(&w.to_lowercase()));
    if gpu.is_some() && card_error && started.elapsed() < Duration::from_secs(30) {
        warn!("[{}] live stream: the graphics card couldn't convert it ({last}): using the processor", cam.name);
        GPU_FAILED.locked().insert(cam.id.clone());
    }
    anyhow::bail!("{}", last.replace(cam.stream_url.trim(), &safe(&cam.stream_url)))
}

pub async fn run(mgr: Arc<Manager>) {
    let mut tasks: HashMap<String, (CameraConfig, tokio::task::JoinHandle<()>)> = HashMap::new();
    loop {
        let want: Vec<CameraConfig> = mgr.config().cameras.into_iter().filter(|c| c.enabled && c.stream_live && !c.stream_url.trim().is_empty()).collect();
        tasks.retain(|id, (c, h)| {
            let keep = want.iter().any(|w| w == c) && !h.is_finished();
            if !keep {
                h.abort();
                if !want.iter().any(|w| &w.id == id) {
                    STATUS.locked().remove(id);
                }
            }
            keep
        });
        for c in want {
            if tasks.contains_key(&c.id) {
                continue;
            }
            let (m, cam) = (mgr.clone(), c.clone());
            let h = tokio::spawn(async move {
                let mut wait = 5u64;
                loop {
                    match stream(&m, &cam).await {
                        Ok(()) => return,
                        Err(e) => {
                            warn!("[{}] live stream: {e:#} — trying again in {wait} s", cam.name);
                            STATUS.locked().insert(cam.id.clone(), Status { live: false, since: None, error: Some(format!("{e:#}")) });
                        }
                    }
                    tokio::time::sleep(Duration::from_secs(wait)).await;
                    wait = (wait * 2).min(120);
                }
            });
            tasks.insert(c.id.clone(), (c, h));
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn converting_on_the_graphics_card_keeps_a_steady_rate_and_the_privacy_areas() {
        let o = super::stream_encoder("h264_nvenc", Some("drawbox=x=0".into())).join(" ");
        assert!(o.contains("-c:v h264_nvenc") && o.contains("-b:v 3000k") && o.contains("-g 50") && o.contains("-vf drawbox=x=0"), "{o}");
        let o = super::stream_encoder("h264_qsv", None).join(" ");
        assert!(o.contains("-pix_fmt nv12 -c:v h264_qsv") && !o.contains("-vf"), "{o}");
        assert!(super::stream_encoder("libx264", None).join(" ").contains("libx264"));
    }
}
