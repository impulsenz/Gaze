//! Moving cameras on their own (camera → Pan / tilt / zoom):
//! - Roam: visit chosen presets in turn, staying a set time at each (0 =
//!   straight on to the next); paused for a while after someone steers by
//!   hand.
//! - Follow: when the AI finds a person (or another chosen kind) off-centre,
//!   nudge the camera towards it; when it's gone, carry on roaming, or go
//!   back (first roam preset, or the camera's home position).
//!
//! While the camera moves itself, its movement isn't counted as motion.
//!
//! Also the moves asked for by hand, on the page or by Home Assistant (mqtt.rs), and what is known of each camera's
//! presets.

use crate::config::CameraConfig;
use crate::manager::Manager;
use crate::onvif::{Preset, Target};
use crate::sync::MutexExt;
use anyhow::{Context, Result};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};
use tracing::{info, warn};

/// Someone steered this camera by hand: leave it alone for a while.
const HANDS_OFF: Duration = Duration::from_secs(120);
static MANUAL: LazyLock<Mutex<HashMap<String, Instant>>> = LazyLock::new(Default::default);

pub fn manual(camera: &str) {
    MANUAL.locked().insert(camera.to_string(), Instant::now());
}

/// The camera is moving by itself (roaming, following) or has only just
/// stopped: its own movement isn't motion in the picture.
static SETTLE: LazyLock<Mutex<HashMap<String, Instant>>> = LazyLock::new(Default::default);
/// After a move ends, the picture settles for this long.
const SETTLE_AFTER: Duration = Duration::from_millis(1500);

pub fn settling(camera: &str) -> bool {
    SETTLE.locked().get(camera).is_some_and(|t| Instant::now() < *t)
}

fn settle_until(camera: &str, t: Instant) {
    SETTLE.locked().insert(camera.to_string(), t);
}

/// The roaming / tracking settings were changed: start afresh, now.
pub fn reset(camera: &str) {
    MANUAL.locked().remove(camera);
    RESET.locked().push(camera.to_string());
}
static RESET: LazyLock<Mutex<Vec<String>>> = LazyLock::new(Default::default);

/// A camera that can be moved, and how to reach it.
pub fn movable(mgr: &Manager, id: &str) -> Result<(CameraConfig, Target)> {
    let cam = mgr.config().cameras.into_iter().find(|c| c.id == id).context("camera not found")?;
    if !cam.ptz.enabled {
        anyhow::bail!("PTZ is not turned on for this camera (camera settings → Camera control)");
    }
    let t = Target::from(&cam, &cam.ptz)?;
    Ok((cam, t))
}

/// What is known of a camera's presets without asking it.
#[derive(Default, Clone)]
pub struct Known {
    pub presets: Vec<Preset>,
    /// The token of the preset it was last sent to ("" once it was moved away from there).
    pub at: String,
    pub asked: Option<Instant>,
    /// Counts the moves: only the latest one's stop counts.
    pub moves: u64,
}
static KNOWN: LazyLock<Mutex<HashMap<String, Known>>> = LazyLock::new(Default::default);
const ASK_PRESETS: Duration = Duration::from_secs(600);

fn known_mut<T>(camera: &str, f: impl FnOnce(&mut Known) -> T) -> T {
    f(KNOWN.locked().entry(camera.to_string()).or_default())
}

pub fn known(camera: &str) -> Known {
    KNOWN.locked().get(camera).cloned().unwrap_or_default()
}

/// A camera's presets, asked now.
pub async fn presets(mgr: &Manager, id: &str) -> Result<Vec<Preset>> {
    known_mut(id, |k| k.asked = Some(Instant::now()));
    let (_, t) = movable(mgr, id)?;
    let v = mgr.onvif(id).presets(&t).await?;
    known_mut(id, |k| k.presets = v.clone());
    Ok(v)
}

/// Keep `known` up to date (for Home Assistant): asked in the background every ten minutes.
pub fn keep_known(mgr: &Arc<Manager>, id: &str) {
    if known(id).asked.is_none_or(|t| t.elapsed() > ASK_PRESETS) {
        let (mgr, id) = (mgr.clone(), id.to_string());
        known_mut(&id, |k| k.asked = Some(Instant::now()));
        tokio::spawn(async move {
            if let Err(e) = presets(&mgr, &id).await {
                tracing::debug!("[{id}] its presets couldn't be read: {e:#}");
            }
        });
    }
}

/// Start moving (speeds from -1 to 1, of the camera's own speed setting) until `stop`.
pub async fn turn(mgr: &Manager, id: &str, pan: f32, tilt: f32, zoom: f32) -> Result<u64> {
    manual(id);
    let (cam, t) = movable(mgr, id)?;
    let n = known_mut(id, |k| {
        k.at.clear();
        k.moves += 1;
        k.moves
    });
    let p = &cam.ptz;
    let (sx, sy) = (if p.invert_pan { -1.0 } else { 1.0 }, if p.invert_tilt { -1.0 } else { 1.0 });
    mgr.onvif(id).move_continuous(&t, pan * p.speed * sx, tilt * p.speed * sy, zoom * p.speed).await?;
    Ok(n)
}

pub async fn stop(mgr: &Manager, id: &str) -> Result<()> {
    mgr.onvif(id).stop(&movable(mgr, id)?.1).await
}

pub async fn goto(mgr: &Manager, id: &str, token: &str) -> Result<()> {
    manual(id);
    let (_, t) = movable(mgr, id)?;
    known_mut(id, |k| k.moves += 1);
    mgr.onvif(id).goto_preset(&t, token).await?;
    known_mut(id, |k| k.at = token.to_string());
    Ok(())
}

/// What Home Assistant can ask of a camera's movement.
#[derive(Debug, PartialEq)]
pub enum Ask {
    /// Pan, tilt, zoom (-1 to 1) for so many seconds, then stop.
    Step(f32, f32, f32, f32),
    Stop,
    Home,
    /// A preset by its name or token.
    Preset(String),
    Roam(bool),
    Follow(bool),
}

/// The longest a single step moves.
const STEP_MAX: f32 = 10.0;

/// A word (`left`, `zoom_in`, `stop`, `home`, `roam_on` …), `{"preset": "Gate"}`, or `{"pan": 0.5, "tilt": 0, "zoom": 0,
/// "seconds": 2}`.
pub fn parse(text: &str) -> Option<Ask> {
    let text = text.trim();
    let step = |p, t, z| Some(Ask::Step(p, t, z, 0.5));
    match text.to_ascii_lowercase().as_str() {
        "left" => return step(-1.0, 0.0, 0.0),
        "right" => return step(1.0, 0.0, 0.0),
        "up" => return step(0.0, 1.0, 0.0),
        "down" => return step(0.0, -1.0, 0.0),
        "zoom_in" => return step(0.0, 0.0, 1.0),
        "zoom_out" => return step(0.0, 0.0, -1.0),
        "stop" => return Some(Ask::Stop),
        "home" => return Some(Ask::Home),
        "roam_on" => return Some(Ask::Roam(true)),
        "roam_off" => return Some(Ask::Roam(false)),
        "follow_on" => return Some(Ask::Follow(true)),
        "follow_off" => return Some(Ask::Follow(false)),
        _ => {}
    }
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    if let Some(p) = v.get("preset") {
        let name = p.as_str().map_or_else(|| p.to_string(), String::from);
        return (!name.trim().is_empty()).then_some(Ask::Preset(name));
    }
    let n = |k: &str| v.get(k).and_then(serde_json::Value::as_f64).unwrap_or(0.0) as f32;
    let (pan, tilt, zoom) = (n("pan").clamp(-1.0, 1.0), n("tilt").clamp(-1.0, 1.0), n("zoom").clamp(-1.0, 1.0));
    let seconds = v.get("seconds").and_then(serde_json::Value::as_f64).unwrap_or(0.5) as f32;
    ((pan, tilt, zoom) != (0.0, 0.0, 0.0)).then_some(Ask::Step(pan, tilt, zoom, seconds.clamp(0.1, STEP_MAX)))
}

/// Do what Home Assistant asked. The camera's own movement isn't counted as motion.
pub async fn ask(mgr: &Arc<Manager>, id: &str, what: Ask) -> Result<()> {
    match what {
        Ask::Step(pan, tilt, zoom, seconds) => {
            let time = Duration::from_secs_f32(seconds);
            settle_until(id, Instant::now() + time + SETTLE_AFTER);
            let n = turn(mgr, id, pan, tilt, zoom).await?;
            tokio::time::sleep(time).await;
            // (Another move has taken over: that one stops it.)
            if known(id).moves == n {
                stop(mgr, id).await?;
                settle_until(id, Instant::now() + SETTLE_AFTER);
            }
        }
        Ask::Stop => {
            manual(id);
            known_mut(id, |k| k.moves += 1);
            stop(mgr, id).await?;
        }
        Ask::Home => {
            manual(id);
            let (_, t) = movable(mgr, id)?;
            known_mut(id, |k| {
                k.at.clear();
                k.moves += 1;
            });
            settle_until(id, Instant::now() + Duration::from_secs(6));
            mgr.onvif(id).home(&t).await?;
        }
        Ask::Preset(name) => {
            let find = |v: &[Preset]| v.iter().find(|p| p.name.trim().eq_ignore_ascii_case(name.trim())).or(v.iter().find(|p| p.token == name)).map(|p| p.token.clone());
            // (One saved a moment ago isn't known yet: ask the camera.)
            let token = match find(&known(id).presets) {
                Some(t) => t,
                None => find(&presets(mgr, id).await?).with_context(|| format!("it has no preset {name:?}"))?,
            };
            settle_until(id, Instant::now() + Duration::from_secs(6));
            goto(mgr, id, &token).await?;
        }
        Ask::Roam(_) | Ask::Follow(_) => {
            let (cam, _) = movable(mgr, id)?;
            if what == Ask::Roam(true) && cam.ptz.patrol.len() < 2 {
                anyhow::bail!("choose at least two presets to roam between first (the camera's presets on the Live page)");
            }
            mgr.update_camera(
                id,
                |c| {
                    match what {
                        Ask::Roam(on) => c.ptz.roam = Some(on),
                        Ask::Follow(on) => c.ptz.follow = on,
                        _ => {}
                    }
                    Ok(())
                },
                false,
            )
            .await?;
            reset(id);
        }
    }
    Ok(())
}

#[derive(Default)]
struct State {
    next: usize,
    /// When to move to the next preset (None: now).
    next_at: Option<Instant>,
    /// A move to a preset is under way, since then.
    moving_since: Option<Instant>,
    following: bool,
    last_seen: Option<Instant>,
    last_nudge: Option<Instant>,
}

/// How to nudge towards a box (x, y, w, h, 0..1): pan and tilt speeds
/// (-1..1), or None when it's near enough the middle.
pub fn nudge(b: (f32, f32, f32, f32)) -> Option<(f32, f32)> {
    let (cx, cy) = (b.0 + b.2 / 2.0, b.1 + b.3 / 2.0);
    let (dx, dy) = (cx - 0.5, cy - 0.45);
    let pan = if dx.abs() > 0.12 { (dx * 2.0).clamp(-1.0, 1.0) } else { 0.0 };
    // Down in the picture is down for the camera: tilt is the other way.
    let tilt = if dy.abs() > 0.18 { (-dy * 2.0).clamp(-1.0, 1.0) } else { 0.0 };
    (pan != 0.0 || tilt != 0.0).then_some((pan, tilt))
}

pub async fn run(mgr: Arc<Manager>) {
    let mut states: HashMap<String, State> = HashMap::new();
    loop {
        tokio::time::sleep(Duration::from_millis(400)).await;
        for c in std::mem::take(&mut *RESET.locked()) {
            states.remove(&c);
        }
        let cfg = mgr.config();
        for cam in cfg.cameras.iter().filter(|c| c.enabled && c.ptz.enabled && (c.ptz.follow || c.ptz.roaming())) {
            // (Private in this mode: it stays as it is.)
            if mgr.camera(&cam.id).is_some_and(|rt| rt.mode_use == "private") {
                continue;
            }
            let st = states.entry(cam.id.clone()).or_default();
            let p = &cam.ptz;
            let stay = Duration::from_secs(p.patrol_seconds as u64);
            if MANUAL.locked().get(&cam.id).is_some_and(|t| t.elapsed() < HANDS_OFF) {
                st.next_at = Some(Instant::now() + stay);
                st.moving_since = None;
                continue;
            }
            let t = match Target::from(cam, &cam.ptz) {
                Ok(t) => t,
                Err(e) => {
                    if crate::logs::changed(&format!("moving {} by itself", cam.id), &format!("{e:#}")) {
                        warn!("[{}] GAZE can't move this camera by itself: {e:#}", cam.name);
                    }
                    continue;
                }
            };
            let onvif = mgr.onvif(&cam.id);
            let det = mgr.camera(&cam.id).and_then(|r| r.detector()).map(|d| d.status());
            // Follow: a person (or what's chosen) found by the AI takes over
            // from roaming until it's gone.
            if p.follow
                && let Some(d) = &det
            {
                let kinds: Vec<String> = if p.follow_objects.is_empty() { vec!["person".into()] } else { p.follow_objects.clone() };
                let target = d
                    .seen_at
                    .filter(|t| t.elapsed() < Duration::from_secs(2))
                    .and_then(|_| d.seen_now.iter().filter(|b| kinds.contains(&b.label)).max_by(|a, b| (a.w * a.h).total_cmp(&(b.w * b.h))));
                if let Some(b) = target {
                    st.last_seen = Some(Instant::now());
                    if !st.following {
                        st.following = true;
                        st.moving_since = None;
                        known_mut(&cam.id, |k| k.at.clear());
                        // Stop where it is (a roam move may be under way).
                        let _ = onvif.stop(&t).await;
                        info!("[{}] following a {}", cam.name, b.label);
                    }
                    // One nudge, then let the AI look again.
                    if st.last_nudge.is_none_or(|n| n.elapsed() > Duration::from_millis(1300))
                        && let Some((pan, tilt)) = nudge((b.x, b.y, b.w, b.h))
                    {
                        st.last_nudge = Some(Instant::now());
                        settle_until(&cam.id, Instant::now() + Duration::from_millis(350) + SETTLE_AFTER);
                        let (sx, sy) = (if p.invert_pan { -1.0 } else { 1.0 }, if p.invert_tilt { -1.0 } else { 1.0 });
                        if let Err(e) = onvif.move_continuous(&t, pan * p.speed * sx, tilt * p.speed * sy, 0.0).await {
                            warn!("[{}] follow: {e:#}", cam.name);
                        }
                        tokio::time::sleep(Duration::from_millis(350)).await;
                        if let Err(e) = onvif.stop(&t).await {
                            warn!("[{}] follow: the camera couldn't be told to stop: {e:#}", cam.name);
                        }
                    }
                    continue;
                }
                if st.following && st.last_seen.is_some_and(|t| t.elapsed() > Duration::from_secs(8)) {
                    st.following = false;
                    info!("[{}] nobody to follow any more: going back", cam.name);
                    if p.roaming() {
                        // Carry on roaming, from the next preset.
                        st.next_at = None;
                    } else {
                        settle_until(&cam.id, Instant::now() + Duration::from_secs(6));
                        let back = match p.patrol.first() {
                            Some(tok) => onvif.goto_preset(&t, tok).await,
                            None => onvif.home(&t).await,
                        };
                        if let Err(e) = back {
                            warn!("[{}] going back: {e:#}", cam.name);
                        }
                    }
                }
                if st.following {
                    continue;
                }
            }
            if !p.roaming() {
                continue;
            }
            // A move under way: wait until the camera's there (it says so,
            // or after a few seconds when it doesn't), then stay.
            if let Some(since) = st.moving_since {
                let arrived = match onvif.moving(&t).await {
                    Some(m) => !m && since.elapsed() > Duration::from_millis(600),
                    None => since.elapsed() > Duration::from_secs(4),
                } || since.elapsed() > Duration::from_secs(20);
                if !arrived {
                    settle_until(&cam.id, Instant::now() + SETTLE_AFTER);
                    continue;
                }
                st.moving_since = None;
                st.next_at = Some(Instant::now() + stay);
                settle_until(&cam.id, Instant::now() + SETTLE_AFTER);
            }
            if st.next_at.is_none_or(|n| Instant::now() >= n) {
                let tok = &p.patrol[st.next % p.patrol.len()];
                settle_until(&cam.id, Instant::now() + Duration::from_secs(20));
                if let Err(e) = onvif.goto_preset(&t, tok).await {
                    warn!("[{}] roaming: {e:#}", cam.name);
                    st.next_at = Some(Instant::now() + Duration::from_secs(10));
                    settle_until(&cam.id, Instant::now());
                } else {
                    known_mut(&cam.id, |k| k.at = tok.clone());
                    st.moving_since = Some(Instant::now());
                }
                st.next = (st.next + 1) % p.patrol.len();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_home_assistant_asks() {
        assert_eq!(parse(" Left "), Some(Ask::Step(-1.0, 0.0, 0.0, 0.5)));
        assert_eq!(parse("zoom_in"), Some(Ask::Step(0.0, 0.0, 1.0, 0.5)));
        assert_eq!(parse(r#"{"preset": "Gate"}"#), Some(Ask::Preset("Gate".into())));
        assert_eq!(parse(r#"{"preset": 3}"#), Some(Ask::Preset("3".into())));
        assert_eq!(parse(r#"{"pan": 5, "seconds": 600}"#), Some(Ask::Step(1.0, 0.0, 0.0, STEP_MAX)));
        assert_eq!(parse("roam_off"), Some(Ask::Roam(false)));
        for bad in ["", "sideways", "{}", r#"{"pan": 0}"#, r#"{"preset": ""}"#, "7"] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn nudges_towards_whats_off_centre() {
        assert_eq!(nudge((0.4, 0.3, 0.2, 0.3)), None); // in the middle
        let (pan, tilt) = nudge((0.8, 0.3, 0.15, 0.3)).unwrap(); // to the right
        assert!(pan > 0.5 && tilt == 0.0);
        let (pan, tilt) = nudge((0.1, 0.7, 0.1, 0.25)).unwrap(); // bottom left
        assert!(pan < 0.0 && tilt < 0.0);
    }
}
