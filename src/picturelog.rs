//! The time-lapse, made as the camera records.
//!
//! Motion detection decodes each camera's sub-stream a few times a second
//! all day. One of those pictures every time-lapse interval is kept here
//! (small JPEGs named by the time they show) for a few hours, and scrub.rs
//! puts them into each hour's pages: no second decode of the recording.
//! Footage from before (or from a camera without motion detection) is read
//! from the file by scrub.rs instead.

use crate::clock::{DateTime, Local};
use crate::imgutil::Frame;
use anyhow::Result;
use std::path::{Path, PathBuf};
use std::time::Duration;

use std::sync::atomic::{AtomicU32, Ordering};

/// The time-lapse settings (Settings → Recording & storage), read by each
/// camera's motion detection as it goes: changed without restarting them.
static ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
static SECONDS: AtomicU32 = AtomicU32::new(10);
static WIDTH: AtomicU32 = AtomicU32::new(256);

pub fn configure(s: &crate::config::StorageConfig) {
    ON.store(s.timelapse, Ordering::Relaxed);
    SECONDS.store(s.timelapse_seconds.max(1), Ordering::Relaxed);
    WIDTH.store(s.timelapse_width, Ordering::Relaxed);
}

/// Time-lapse previews are on (Settings → Recording & storage): when off,
/// nothing is kept, made or served.
pub fn enabled() -> bool {
    ON.load(Ordering::Relaxed)
}

/// Seconds between time-lapse pictures.
pub fn seconds() -> u32 {
    SECONDS.load(Ordering::Relaxed).max(1)
}

/// Size of a time-lapse picture (16:9; bigger is sharper).
pub fn tile() -> (u32, u32) {
    let w = WIDTH.load(Ordering::Relaxed).clamp(128, 1024) & !1;
    (w, (w * 9 / 16) & !1)
}
/// Pictures are kept this long (a recording's pages are made well before).
const KEEP: Duration = Duration::from_secs(6 * 3600);

pub fn dir(camera_dir: &Path) -> PathBuf {
    camera_dir.join(".thumbs").join("live")
}

/// Keep a picture taken at `t`.
pub fn save(camera_dir: &Path, t: DateTime<Local>, f: &Frame) -> Result<()> {
    if !enabled() {
        return Ok(());
    }
    let (tw, th) = tile();
    let small = crate::imgutil::resize_rgb(&f.rgb, f.width, f.height, tw, th);
    // One flat colour (a frame that couldn't be decoded): not kept (the
    // pages use the picture before it).
    if crate::ffmpeg::flat_picture(&small) {
        return Ok(());
    }
    // A damaged picture (green or magenta for a moment): left out too.
    if GLITCHES.lock().unwrap_or_else(|e| e.into_inner()).entry(camera_dir.to_path_buf()).or_default().bad(&small) {
        return Ok(());
    }
    let d = dir(camera_dir);
    std::fs::create_dir_all(&d)?;
    let jpg = crate::imgutil::encode_jpeg(&small, tw, th, 80)?;
    let p = d.join(format!("{}.jpg", t.timestamp_millis()));
    let tmp = p.with_extension("tmp");
    std::fs::write(&tmp, jpg)?;
    std::fs::rename(&tmp, &p)?;
    Ok(())
}

/// Catches the damaged pictures a camera sometimes sends (a lost piece of the stream: the whole picture turns green or
/// magenta for a moment, then is normal again). Each picture is compared with the last good one of the same camera: a
/// sudden strong green cast is a glitch, not the scene. If it stays for a while (the scene really changed) it is accepted.
#[derive(Debug, Default, Clone)]
pub struct Glitch {
    prev: Option<(f32, f32)>,
    rejected: u32,
}

/// Pictures in a row that can be left out before the new look is believed (about a minute at the usual interval).
const GLITCH_RUN: u32 = 6;

impl Glitch {
    /// (green over the average of red and blue, share of clearly green pixels) of an RGB picture.
    fn cast(rgb: &[u8]) -> (f32, f32) {
        let (mut r, mut g, mut b, mut n, mut green) = (0u64, 0u64, 0u64, 0u64, 0u64);
        for p in rgb.chunks_exact(3).step_by(5) {
            let (pr, pg, pb) = (p[0] as i32, p[1] as i32, p[2] as i32);
            r += pr as u64;
            g += pg as u64;
            b += pb as u64;
            n += 1;
            if pg > pr + 12 && pg > pb + 12 {
                green += 1;
            }
        }
        if n == 0 {
            return (1.0, 0.0);
        }
        let rb = ((r + b) as f32 / 2.0).max(1.0);
        (g as f32 / rb, green as f32 / n as f32)
    }

    /// Is this picture a glitch (leave it out)? Call for each picture in time order.
    pub fn bad(&mut self, rgb: &[u8]) -> bool {
        let now = Self::cast(rgb);
        let glitch = self.prev.is_some_and(|p| now.0 - p.0 > 0.22 && now.1 - p.1 > 0.25);
        if glitch && self.rejected < GLITCH_RUN {
            self.rejected += 1;
            return true;
        }
        self.rejected = 0;
        self.prev = Some(now);
        false
    }
}

static GLITCHES: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<PathBuf, Glitch>>> = std::sync::LazyLock::new(Default::default);

/// Remove pictures older than a few hours.
pub fn prune(camera_dir: &Path) {
    let cutoff = Local::now().timestamp_millis() - KEEP.as_millis() as i64;
    for (t, p) in list(camera_dir) {
        if t < cutoff {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// The kept pictures: (time in ms, file), oldest first.
/// The kept pictures from `from` to `to` (milliseconds), oldest first.
pub fn between(camera_dir: &Path, from: i64, to: i64) -> Vec<PathBuf> {
    list(camera_dir).into_iter().filter(|(t, _)| *t >= from && *t <= to).map(|(_, p)| p).collect()
}

fn list(camera_dir: &Path) -> Vec<(i64, PathBuf)> {
    let Ok(rd) = std::fs::read_dir(dir(camera_dir)) else { return Vec::new() };
    let mut v: Vec<(i64, PathBuf)> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            Some((name.strip_suffix(".jpg")?.parse().ok()?, e.path()))
        })
        .collect();
    v.sort_by_key(|x| x.0);
    v
}

#[cfg(test)]
mod glitch_tests {
    use super::*;

    fn scene(r: u8, g: u8, b: u8) -> Vec<u8> {
        (0..64 * 36).flat_map(|_| [r, g, b]).collect()
    }

    #[test]
    fn a_picture_that_turns_green_for_a_moment_is_left_out() {
        let mut g = Glitch::default();
        let normal = scene(150, 140, 130);
        let green = scene(110, 190, 110);
        assert!(!g.bad(&normal), "the first picture is accepted");
        assert!(!g.bad(&scene(155, 145, 132)), "ordinary change is fine");
        assert!(g.bad(&green), "a sudden strong green cast is a glitch");
        assert!(g.bad(&green));
        assert!(!g.bad(&normal), "and then it is normal again");
        // A scene that really turns green (stays so) is believed after a few pictures.
        let mut g = Glitch::default();
        assert!(!g.bad(&normal));
        let mut left_out = 0;
        while g.bad(&green) {
            left_out += 1;
        }
        assert_eq!(left_out, GLITCH_RUN);
        assert!(!g.bad(&green));
        // A grey (night) picture and a green garden that was always so are never touched.
        let mut g = Glitch::default();
        assert!(!g.bad(&scene(128, 128, 128)) && !g.bad(&scene(120, 120, 120)));
        let mut g = Glitch::default();
        assert!(!g.bad(&green) && !g.bad(&green));
    }
}
