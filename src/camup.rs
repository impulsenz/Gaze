//! Since when a camera itself has been on, for Home Assistant (mqtt.rs, "Time online"): not how long GAZE has had its
//! picture. ONVIF cameras tell when they last started as an event with a state (`tns1:Monitoring/OperatingTime/LastReboot`),
//! which whoever begins to listen is sent at once. So GAZE listens for a moment when it starts, hourly, and when the camera
//! was away; where it listens all the time already (`CameraConfig::onvif_events`) it is told there. Not every camera
//! tells: nothing is guessed then. Asked only while MQTT is on.

use crate::clock::{DateTime, Duration as Span, Utc};
use crate::config::CameraConfig;
use crate::manager::Manager;
use crate::onvif::{Onvif, Target};
use crate::onvif_events::Client;
use crate::relay::RelayState;
use crate::sync::MutexExt;
use anyhow::Result;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tracing::{debug, info};

const EVERY: Duration = Duration::from_secs(3600);
/// A camera that is back gets a moment to start its services.
const SETTLED: Duration = Duration::from_secs(60);

static SINCE: Mutex<Option<HashMap<String, DateTime<Utc>>>> = Mutex::new(None);

/// When this camera last started, if it says.
pub fn since(camera: &str) -> Option<DateTime<Utc>> {
    SINCE.locked().as_ref()?.get(camera).copied()
}

/// A camera told when it last started, by its own clock, which is `ahead` seconds ahead.
pub fn told(cam: &CameraConfig, at: DateTime<Utc>, ahead: f64) {
    // (A clock a little off isn't worth correcting for. One that shows the local time as UTC is hours off.)
    let at = if ahead.abs() > 60.0 { at - Span::seconds(ahead as i64) } else { at };
    // Started before it knew the time (many begin in 1970 or 2000), or later than now: not known.
    if at.year() < 2020 || at > Utc::now() + Span::seconds(60) {
        return;
    }
    let mut all = SINCE.locked();
    let all = all.get_or_insert_default();
    // (Some work it out from how long they have been on, a second different each time.)
    if all.get(&cam.id).is_none_or(|was| (was.timestamp() - at.timestamp()).abs() > 60) {
        info!("[{}] the camera says it last started at {}", cam.name, at.to_rfc3339());
        all.insert(cam.id.clone(), at);
    }
}

/// Listen for a moment, only for this.
async fn ask(t: &Target) -> Result<Option<DateTime<Utc>>> {
    let c = Client::new(t.clone())?;
    let addr = c.subscribe().await?;
    let mut found = None;
    // (All its states come at once, on some cameras in several answers.)
    for _ in 0..4 {
        match c.pull(&addr, 2).await {
            Ok(xml) => found = crate::onvif_events::last_start(&xml),
            Err(_) => break,
        }
        if found.is_some() {
            break;
        }
    }
    c.unsubscribe(&addr).await;
    Ok(found)
}

async fn watch(mgr: Arc<Manager>, cam: CameraConfig) -> Result<()> {
    // (Another GAZE's camera is behind that one.)
    let (Ok(t), None) = (Target::from(&cam, &cam.ptz), crate::ffmpeg::gaze_url(&cam.url)) else { return std::future::pending().await };
    let (onvif, mut due, mut away) = (Onvif::default(), Instant::now(), false);
    loop {
        if let Some(rt) = mgr.camera(&cam.id) {
            let st = rt.relay_main.status();
            if st.state != RelayState::Connected {
                away |= st.error.is_some();
            } else if std::mem::take(&mut away) {
                due = Instant::now() + SETTLED;
            }
        }
        if Instant::now() >= due && !away {
            due = Instant::now() + EVERY;
            if !crate::onvif_events::status(&cam.id).is_some_and(|s| s.connected) {
                match ask(&t).await {
                    Ok(Some(at)) => told(&cam, at, onvif.clock(&t).await.map_or(0.0, |c| c.ahead)),
                    Ok(None) => debug!("[{}] the camera doesn't say when it last started", cam.name),
                    Err(e) => debug!("[{}] asked when it last started: {e:#}", cam.name),
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

pub async fn run(mgr: Arc<Manager>) {
    let m = mgr.clone();
    crate::manager::each_camera(
        mgr,
        300,
        |_| m.config().mqtt.enabled,
        watch,
        |_, _, _| {},
        |id| {
            SINCE.locked().as_mut().map(|s| s.remove(id));
        },
    )
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camcheck::tests::whole;

    #[tokio::test]
    async fn a_camera_tells_when_it_started() {
        let (_cam, port) = whole().on().await;
        let t = Target { host: "127.0.0.1".into(), port, user: "admin".into(), pass: "p@ss word".into(), stream: String::new() };
        let at = ask(&t).await.unwrap().unwrap();
        assert_eq!(at.to_rfc3339(), "2026-11-05T06:07:08+00:00");
        let cam = |id: &str| CameraConfig { id: id.into(), ..Default::default() };
        told(&cam("up-a"), at, 0.4);
        told(&cam("up-a"), at + Span::seconds(3), 0.0);
        assert_eq!(since("up-a"), Some(at), "a few seconds different is the same start");
        // Its clock shows the local time, 13 hours ahead.
        let now = Utc::now();
        told(&cam("up-b"), now + Span::hours(12), 13.0 * 3600.0);
        assert_eq!(since("up-b"), Some(now - Span::hours(1)));
        told(&cam("up-c"), DateTime::parse_from_rfc3339("1970-01-01T00:00:09Z").unwrap().with_timezone(&Utc), 0.0);
        told(&cam("up-c"), now + Span::hours(2), 0.0);
        assert_eq!(since("up-c"), None, "not a time it can have started");
    }
}
