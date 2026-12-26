//! Cameras' clocks kept on this computer's time, for the cameras that ask for it (`CameraConfig::set_clock`), over ONVIF.
//!
//! A camera is looked at when GAZE starts, every hour, when it comes back after having been away (many forget the time
//! without power), and when this computer's own clock changes to or from daylight saving time. Its clock is set only when
//! it is off. What was found is kept for the camera's window (`status`).

use crate::clock::{DateTime, Local, Utc};
use crate::manager::Manager;
use crate::onvif::{Onvif, Target};
use crate::relay::RelayState;
use crate::sync::MutexExt;
use anyhow::{Result, bail, ensure};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tracing::{info, warn};

/// A clock this many seconds off is set.
const OFF: f64 = 2.0;
const LOOK: Duration = Duration::from_secs(15);
const EVERY: Duration = Duration::from_secs(3600);
const AGAIN: Duration = Duration::from_secs(600);
/// A camera that is back, and one whose clocks go back an hour, gets a moment to be ready.
const SETTLED: Duration = Duration::from_secs(60);

/// Where a camera (or a recorder with several) is reached.
type Place = (String, u16);

#[derive(Debug, Clone, serde::Serialize)]
pub struct Kept {
    /// Last looked at.
    pub at: DateTime<Local>,
    /// Last set, and why.
    pub set: Option<DateTime<Local>>,
    pub why: String,
    pub error: Option<String>,
    /// It keeps its own time zone, whatever it is told.
    #[serde(skip)]
    own_zone: bool,
}
static KEPT: Mutex<Option<HashMap<Place, Kept>>> = Mutex::new(None);

pub fn status(t: &Target) -> Option<Kept> {
    KEPT.locked().as_ref()?.get(&(t.host.clone(), t.port)).cloned()
}

/// A time zone in the camera's format (POSIX, which counts the other way round), without rules for daylight saving time:
/// GAZE sets it anew when that begins or ends.
fn posix(offset: i32) -> String {
    let (sign, o) = (if offset > 0 { "-" } else { "" }, offset.abs());
    match o % 3600 / 60 {
        0 => format!("UTC{sign}{}", o / 3600),
        m => format!("UTC{sign}{}:{m:02}", o / 3600),
    }
}

fn in_words(ahead: f64) -> String {
    let s = ahead.abs().round() as u64;
    let long = match s {
        0..120 => format!("{s} seconds"),
        120..7200 => format!("{} minutes", s / 60),
        7200..172_800 => format!("{} hours", s / 3600),
        _ => format!("{} days", s / 86400),
    };
    format!("it was {long} {}", if ahead < 0.0 { "behind" } else { "ahead" })
}

/// Look at a camera's clock, and set it if it's off. → why it was set, and whether it keeps its own time zone
async fn keep(onvif: &Onvif, t: &Target, zone: i32, own_zone: bool) -> Result<(Option<String>, bool)> {
    // (A computer without a battery starts in the past: not something to pass on.)
    ensure!(Utc::now().year() >= 2026, "this computer's own clock is wrong");
    let was = onvif.clock(t).await?;
    let off = was.ahead.abs() > OFF;
    let other = !own_zone && was.shown.is_some_and(|s| s != zone);
    if !off && !other {
        return Ok((None, own_zone));
    }
    if other {
        onvif.set_clock(t, &posix(zone), false).await?;
    } else {
        onvif.set_clock(t, &was.tz, was.daylight).await?;
    }
    tokio::time::sleep(LOOK / 10).await;
    let mut now = onvif.clock(t).await?;
    let stays = other && now.shown != Some(zone);
    if stays {
        // It didn't take this zone: back to its own one.
        onvif.set_clock(t, &was.tz, was.daylight).await?;
        now = onvif.clock(t).await?;
    }
    if now.ahead.abs() > OFF + 1.0 {
        bail!("the camera was told the time but didn't take it ({} now)", in_words(now.ahead).replace("it was", "it is"));
    }
    let why = match (off, other && !stays) {
        (true, _) => Some(in_words(was.ahead)),
        (_, true) => Some("it showed the time of another time zone".into()),
        _ => None,
    };
    Ok((why, own_zone || stays))
}

pub async fn run(mgr: Arc<Manager>) {
    let onvif = Arc::new(Onvif::default());
    let mut due: HashMap<Place, Instant> = HashMap::new();
    let mut away: HashSet<String> = HashSet::new();
    let mut zone = Local::now().offset();
    loop {
        let now = Instant::now();
        let zone_was = std::mem::replace(&mut zone, Local::now().offset());
        // One look at a place, however many of its cameras are recorded.
        let mut places: HashMap<Place, (Target, String, String)> = HashMap::new();
        for rt in mgr.cameras() {
            let c = &rt.cfg;
            // (A camera of another GAZE is that one's to look after.)
            if !c.enabled || !c.set_clock || crate::ffmpeg::gaze_url(&c.url).is_some() {
                away.remove(&c.id);
                continue;
            }
            let Ok(t) = Target::from(c, &c.ptz) else { continue };
            let at = (t.host.clone(), t.port);
            let st = rt.relay_main.status();
            if st.state == RelayState::Connected {
                if away.remove(&c.id) {
                    due.insert(at.clone(), now + SETTLED);
                }
            } else if st.error.is_some() {
                away.insert(c.id.clone());
            }
            places.entry(at).or_insert_with(|| (t, c.id.clone(), c.name.clone()));
        }
        due.retain(|p, _| places.contains_key(p));
        KEPT.locked().get_or_insert_default().retain(|p, _| places.contains_key(p));
        if zone != zone_was {
            due.values_mut().for_each(|d| *d = now + SETTLED);
        }
        let mut looks = tokio::task::JoinSet::new();
        for (place, (t, id, name)) in places {
            if due.get(&place).is_some_and(|d| *d > now) {
                continue;
            }
            let (onvif, before) = (onvif.clone(), status(&t));
            looks.spawn(async move {
                let r = keep(&onvif, &t, zone, before.as_ref().is_some_and(|b| b.own_zone)).await;
                (place, id, name, before, r)
            });
        }
        while let Some(done) = looks.join_next().await {
            let Ok((place, id, name, before, r)) = done else { continue };
            let at = Local::now();
            let mut k = before.unwrap_or(Kept { at, set: None, why: String::new(), error: None, own_zone: false });
            k.at = at;
            due.insert(place.clone(), Instant::now() + if r.is_ok() { EVERY } else { AGAIN });
            match r {
                Ok((why, own_zone)) => {
                    (k.error, k.own_zone) = (None, own_zone);
                    if let Some(why) = why {
                        info!("[{name}] the camera's clock was set to this computer's time: {why}");
                        crate::camlog::add(&id, "connection", None, &format!("Clock set to this computer's time: {why}"));
                        (k.set, k.why) = (Some(at), why);
                    }
                }
                Err(e) => {
                    let e = format!("{e:#}");
                    // (Once, not every ten minutes.)
                    if k.error.is_none() {
                        warn!("[{name}] the camera's clock couldn't be kept on this computer's time: {e}");
                    }
                    k.error = Some(e);
                }
            }
            KEPT.locked().get_or_insert_default().insert(place, k);
        }
        tokio::time::sleep(LOOK).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camcheck::tests::{Cam, whole};
    use std::sync::atomic::Ordering::Relaxed;

    fn at(port: u16) -> Target {
        Target { host: "127.0.0.1".into(), port, user: "admin".into(), pass: "p@ss word".into(), stream: String::new() }
    }

    #[test]
    fn time_zones_as_cameras_write_them() {
        assert_eq!([0, 36000, -18000, 34200, -12600].map(posix), ["UTC0", "UTC-10", "UTC5", "UTC-9:30", "UTC3:30"]);
        assert_eq!([-12.4, 300.0, -90_000.0].map(in_words), ["it was 12 seconds behind", "it was 5 minutes ahead", "it was 25 hours behind"]);
    }

    #[tokio::test]
    async fn sets_a_clock_only_when_it_is_off() {
        let o = Onvif::default();
        let look = async |cam: Cam, own: bool| {
            let (cam, port) = cam.on().await;
            let r = keep(&o, &at(port), 36000, own).await.unwrap();
            (r, cam)
        };
        let zone = || Mutex::new("AEST-10AEDT,M10.1.0,M4.1.0/3".to_string());
        // Right: left alone.
        let ((why, _), cam) = look(Cam { shown: 36000.into(), tz: zone(), ..whole() }, false).await;
        assert_eq!((why, cam.set.load(Relaxed)), (None, 0));
        // Three hours slow (so that the usual login counts for nothing): set, its own time zone stays.
        let ((why, _), cam) = look(Cam { clock: (-10_800).into(), shown: 36000.into(), tz: zone(), ..whole() }, false).await;
        assert_eq!(why.as_deref(), Some("it was 3 hours behind"));
        assert!(cam.clock.load(Relaxed).abs() <= 1 && cam.tz.locked().starts_with("AEST-10AEDT"));
        // The right moment in another time zone.
        let ((why, own), cam) = look(Cam { tz: Mutex::new("GMT0".into()), ..whole() }, false).await;
        assert_eq!((why.as_deref(), own, cam.tz.locked().as_str()), (Some("it showed the time of another time zone"), false, "UTC-10"));
        // One that doesn't take a time zone gets its own back, and isn't asked again.
        let ((why, own), cam) = look(Cam { tz: Mutex::new("GMT0".into()), own_zone: true, ..whole() }, false).await;
        assert_eq!((why, own, cam.tz.locked().as_str()), (None, true, "GMT0"));
        let ((why, own), cam) = look(Cam { own_zone: true, ..whole() }, true).await;
        assert_eq!((why, own, cam.set.load(Relaxed)), (None, true, 0));
    }

    #[tokio::test]
    async fn a_login_goes_on_working_once_the_clock_is_right() {
        let (cam, port) = Cam { clock: 10_800.into(), ..whole() }.on().await;
        let (o, t) = (Onvif::default(), at(port));
        o.device_info(&t).await.unwrap();
        keep(&o, &t, 0, false).await.unwrap();
        let wrong = *cam.wrong.locked();
        for _ in 0..3 {
            o.device_info(&t).await.unwrap();
        }
        assert_eq!(*cam.wrong.locked(), wrong, "no login is refused any more");
    }
}
