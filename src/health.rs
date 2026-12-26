//! Health warnings (Settings → Notifications → Warn me when something's
//! wrong): a camera that went offline (and when it's back), one that keeps
//! dropping out, recording that stopped, the recordings drive running out of
//! space, and a backup that hasn't worked for hours. In the log, and to wherever notifications go
//! (`notify::warn_about`), once per problem, so a dead camera doesn't go
//! unnoticed for days.

use crate::manager::Manager;
use crate::notify::{Message, warn_about};
use crate::recorder::RecState;
use crate::relay::RelayState;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The time of day an `Instant` was, for a notification ("14:02"); `now` is the same moment as `Local::now()`.
fn wall(now: Instant, at: Instant) -> String {
    crate::notify::clock(crate::clock::Local::now() - crate::clock::Duration::from_std(now.saturating_duration_since(at)).unwrap_or_default())
}

/// Offline this long before telling (cameras drop for a moment now and then).
const OFFLINE_AFTER: Duration = Duration::from_secs(120);
/// Not recording this long while it should be.
const NOT_RECORDING_AFTER: Duration = Duration::from_secs(180);
/// The disk warning at most this often.
const DISK_EVERY: Duration = Duration::from_secs(12 * 3600);
/// The backup hasn't worked for this long (a NAS or an internet line is off for an hour now and then; nothing is lost).
const BACKUP_AFTER: crate::clock::Duration = crate::clock::Duration::hours(3);
/// How often the cameras are looked at.
const LOOK: Duration = Duration::from_secs(30);

#[derive(Default)]
struct Watch {
    /// Since when the problem has been seen, and whether it was told.
    since: Option<Instant>,
    told: bool,
}

/// How much of the last hour a camera's recording has, of the time it should have been recorded. (Outages that were
/// told aren't in it: this is for the camera that drops out for a minute again and again, never long enough to count
/// as offline.)
#[derive(Default)]
struct LastHour {
    /// For each look: how long recording was wanted, and how much of it there is (seconds).
    looks: VecDeque<(f64, f64)>,
    /// The recorder's total and restarts, and when they were read.
    before: Option<(Instant, f64)>,
    told: bool,
}

impl LastHour {
    /// One more look. `total`: what the recorder has recorded so far; `None` while recording isn't wanted, or its
    /// failure is told already. A camera that starts to drop out: the part of the hour that was recorded.
    fn look(&mut self, now: Instant, total: Option<f64>) -> Option<f64> {
        let before = self.before.take();
        self.before = total.map(|t| (now, t));
        if let (Some((then, was)), Some(is)) = (before, total)
            && is >= was
        {
            let wanted = (now - then).as_secs_f64();
            self.looks.push_back((wanted, (is - was).min(wanted)));
        }
        let mut sum = self.looks.iter().fold((0.0, 0.0), |s, l| (s.0 + l.0, s.1 + l.1));
        while sum.0 > 3600.0
            && let Some(l) = self.looks.pop_front()
        {
            sum = (sum.0 - l.0, sum.1 - l.1);
        }
        let part = sum.1 / sum.0.max(1.0);
        // (Half an hour is needed to say anything.)
        if !self.told && sum.0 >= 1800.0 && part < 0.8 {
            self.told = true;
            return Some(part);
        }
        // Fine again: a next time is told again.
        if sum.0 >= 3000.0 && part >= 0.95 {
            self.told = false;
        }
        None
    }
}

/// The backup: told when it hasn't worked for hours (at once when the place is full: that doesn't pass by itself), and
/// when it works again.
fn backup_news(told: &mut bool, s: &crate::backup::Status, now: crate::clock::DateTime<crate::clock::Local>) -> Option<Message<'static>> {
    match s.failing_since {
        Some(since) if !*told && (s.full || now - since >= BACKUP_AFTER) => {
            *told = true;
            let n = s.alerts + s.recordings;
            let wait = if n == 1 { "1 copy is waiting".into() } else { format!("{n} copies are waiting") };
            Some(message(
                "The backup doesn't work".into(),
                format!(
                    "Nothing has been copied to {} since {}: {}. {wait}. GAZE keeps trying; the recordings on this computer are fine (Settings → Backup (cloud / NAS)).",
                    s.place,
                    crate::notify::clock(since),
                    s.error
                ),
                "warning,cloud",
                4,
            ))
        }
        // (Turned off, or another place was chosen: nothing to say.)
        None if *told && matches!(s.state, "working" | "idle") => {
            *told = false;
            Some(message("The backup works again".into(), format!("Copies go to {} again since {}.", s.place, crate::notify::clock(now)), "white_check_mark,cloud", 3))
        }
        None => {
            *told &= s.state == "paused";
            None
        }
        _ => None,
    }
}

fn mins(d: Duration) -> String {
    let m = (d.as_secs() + 30) / 60;
    if m < 60 { format!("{m} min") } else { format!("{} h {} min", m / 60, m % 60) }
}

fn message(title: String, body: String, tags: &'static str, priority: u8) -> Message<'static> {
    Message { title, body, tags, priority, click: None, picture: None, actions: None, clip: None }
}

/// Much of the last hour is missing. `too_slow`: when its recording last couldn't keep up, and what there was to see of
/// it (then the camera is fine).
fn much_is_missing(name: &str, part: f64, now: Instant, too_slow: Option<(Instant, String)>) -> Message<'static> {
    let (title, why, tags) = match too_slow.filter(|(at, _)| now.duration_since(*at) < Duration::from_secs(3600)) {
        Some((_, why)) => ("loses recordings", format!("this computer or its recordings drive is too slow for this camera. The last time, {why}."), "warning,floppy_disk"),
        None => ("keeps dropping out", "the connection to this camera is lost again and again. Check its Wi-Fi or network cable, and its power supply.".into(), "warning,camera"),
    };
    message(format!("{name} {title}"), format!("Only {:.0}% of the last hour was recorded: {why}", part * 100.0), tags, 4)
}

/// A recordings drive with less free space than is to be kept free (or under
/// 2 GB, but never asking for more than a tenth of the drive).
pub fn drive_low(min_free_gb: f64, l: &crate::manager::Location) -> bool {
    let keep = (min_free_gb * 1e9) as u64;
    l.total_bytes > 0 && l.free_bytes < keep.max(2_000_000_000).min(l.total_bytes / 10).max(500_000_000)
}

pub async fn run(mgr: Arc<Manager>) {
    let mut offline: HashMap<String, Watch> = HashMap::new();
    let mut not_rec: HashMap<String, Watch> = HashMap::new();
    let mut hours: HashMap<String, LastHour> = HashMap::new();
    let mut disk_told: Option<Instant> = None;
    let mut backup_told = false;
    tokio::time::sleep(Duration::from_secs(60)).await;
    loop {
        tokio::time::sleep(LOOK).await;
        let cfg = mgr.config();
        let now = Instant::now();
        // The camera's ID ("" for the drive), and what to say.
        let mut out: Vec<(String, Message)> = Vec::new();
        for rt in mgr.cameras() {
            let c = &rt.cfg;
            if !c.enabled {
                offline.remove(&c.id);
                not_rec.remove(&c.id);
                hours.remove(&c.id);
                continue;
            }
            // Offline: the camera connection keeps failing.
            let st = rt.relay_main.status();
            // Not connected, and the last try failed (between tries the
            // connection is idle or connecting, and keeps the error).
            let down = st.state != RelayState::Connected && st.error.is_some();
            let w = offline.entry(c.id.clone()).or_default();
            if down {
                let since = *w.since.get_or_insert(now);
                if !w.told && now - since >= OFFLINE_AFTER {
                    w.told = true;
                    let why = st.error.clone().unwrap_or_else(|| "no answer".into());
                    // (What a closer look has found out: whynot.rs.)
                    let (reason, advice) = st.hint.map_or((String::new(), " Check its power and network."), |h| (format!(": {h}"), ""));
                    out.push((
                        c.id.clone(),
                        message(
                            format!("{} is offline", c.name),
                            format!("Offline since {}. GAZE can't reach this camera ({why}){reason}. Nothing is being recorded from it.{advice}", wall(now, since)),
                            "warning,camera",
                            4,
                        ),
                    ));
                }
            } else if st.state == RelayState::Connected
                && let Some(since) = w.since.take()
                && std::mem::take(&mut w.told)
            {
                out.push((
                    c.id.clone(),
                    message(format!("{} is back online", c.name), format!("Back at {}, after {} offline.", wall(now, now), mins(now - since)), "white_check_mark,camera", 3),
                ));
            }
            let offline_told = w.told;
            // Not recording while it should be (and the camera itself is fine).
            let rec = rt.recorder.as_ref().map(|r| (r.status(), r.recorded_total()));
            let wanted = rec.as_ref().is_some_and(|(s, _)| s.scheduled && !s.paused);
            let w = not_rec.entry(c.id.clone()).or_default();
            if !down && wanted && rec.as_ref().is_some_and(|(s, _)| matches!(s.state, RecState::Retrying | RecState::Connecting)) {
                let since = *w.since.get_or_insert(now);
                if !w.told && now - since >= NOT_RECORDING_AFTER {
                    w.told = true;
                    let why = rec.as_ref().and_then(|(s, _)| s.last_error.clone()).unwrap_or_else(|| "it keeps restarting".into());
                    out.push((
                        c.id.clone(),
                        message(
                            format!("{} stopped recording", c.name),
                            format!("Since {}: the camera is connected, but its recording keeps failing: {why}", wall(now, since)),
                            "warning,red_circle",
                            4,
                        ),
                    ));
                }
            } else if w.since.take().is_some() && std::mem::take(&mut w.told) {
                out.push((c.id.clone(), message(format!("{} is recording again", c.name), format!("Recording again since {}.", wall(now, now)), "white_check_mark,red_circle", 3)));
            }
            // Dropping out again and again.
            let rec = rec.filter(|_| wanted && !offline_told && !w.told);
            if let Some(part) = hours.entry(c.id.clone()).or_default().look(now, rec.as_ref().map(|(_, total)| *total)) {
                out.push((c.id.clone(), much_is_missing(&c.name, part, now, rec.and_then(|(s, _)| s.too_slow))));
            }
        }
        // The recordings drive: free space below what's to be kept free (the
        // oldest recordings can't be cleared fast enough), or under 2 GB.
        let usage = mgr.usage();
        let low: Vec<_> = usage.locations.iter().filter(|l| drive_low(cfg.storage.min_free_gb, l)).collect();
        if low.is_empty() {
            disk_told = None;
        } else if disk_told.is_none_or(|t| now - t >= DISK_EVERY) {
            disk_told = Some(now);
            let l = low[0];
            out.push((
                String::new(),
                message(
                    "Recordings drive nearly full".into(),
                    format!(
                        "{} has {:.1} GB free of {:.0} GB. GAZE deletes the oldest recordings to make room; if the drive is also used for other files, free some space or set a smaller Maximum storage (Settings → Recording & storage).",
                        l.path.display(),
                        l.free_bytes as f64 / 1e9,
                        l.total_bytes as f64 / 1e9
                    ),
                    "warning,floppy_disk",
                    4,
                ),
            ));
        }
        out.extend(backup_news(&mut backup_told, &crate::backup::status(), crate::clock::Local::now()).map(|m| (String::new(), m)));
        for (camera, m) in out {
            warn_about(&mgr, &camera, if camera.is_empty() { "#system" } else { "#live" }, m).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Looks every 30 s at a camera that records `on` seconds of every `cycle`, for `minutes`.
    fn watch(h: &mut LastHour, from: Instant, minutes: u32, on: f64, cycle: f64, total: &mut f64) -> Vec<f64> {
        (0..minutes * 2)
            .filter_map(|i| {
                *total += 30.0 * on / cycle;
                h.look(from + LOOK * (i + 1), Some(*total))
            })
            .collect()
    }

    #[test]
    fn a_camera_that_keeps_dropping_out_is_told_once() {
        let (mut h, mut total) = (LastHour::default(), 0.0);
        let t = Instant::now();
        let hour = Duration::from_secs(3600);
        // A drop now and then is normal.
        assert!(watch(&mut h, t, 120, 57.0, 60.0, &mut total).is_empty());
        // Half of it is missing: told once (when that is under 80% of the hour), not every half minute.
        let told = watch(&mut h, t + hour * 2, 180, 30.0, 60.0, &mut total);
        assert_eq!(told.len(), 1);
        assert!(told[0] < 0.8 && told[0] > 0.75, "{told:?}");
        // Fine for a while, then the same again: told again.
        assert!(watch(&mut h, t + hour * 5, 120, 60.0, 60.0, &mut total).is_empty());
        assert_eq!(watch(&mut h, t + hour * 7, 120, 20.0, 60.0, &mut total).len(), 1);
    }

    #[test]
    fn a_computer_that_is_too_slow_is_not_the_cameras_fault() {
        let now = Instant::now() + Duration::from_secs(7200);
        let m = much_is_missing("Yard", 0.4, now, None);
        assert_eq!(m.title, "Yard keeps dropping out");
        assert!(m.body.starts_with("Only 40% of the last hour was recorded: the connection to this camera is lost"), "{}", m.body);
        let slow = |ago: u64| Some((now - Duration::from_secs(ago), "it couldn't keep up".to_string()));
        let m = much_is_missing("Yard", 0.4, now, slow(60));
        assert_eq!(m.title, "Yard loses recordings");
        assert!(m.body.contains("its recordings drive is too slow for this camera. The last time, it couldn't keep up."), "{}", m.body);
        assert_eq!(much_is_missing("Yard", 0.4, now, slow(4000)).title, "Yard keeps dropping out", "that was long ago");
    }

    #[test]
    fn a_backup_that_fails_for_hours_is_told_once() {
        let now = crate::clock::Local::now();
        let failing = |hours: i64, full: bool| crate::backup::Status {
            state: "failing",
            place: "Google Drive".into(),
            alerts: 2,
            error: "no answer".into(),
            failing_since: Some(now - crate::clock::Duration::hours(hours)),
            full,
            ..Default::default()
        };
        let fine = crate::backup::Status { state: "idle", ..Default::default() };
        let mut told = false;
        assert!(backup_news(&mut told, &failing(1, false), now).is_none(), "an hour is nothing");
        assert!(backup_news(&mut told, &fine, now).is_none());
        let m = backup_news(&mut told, &failing(4, false), now).unwrap();
        assert!(m.body.contains("Google Drive") && m.body.contains("no answer. 2 copies are waiting"), "{}", m.body);
        assert!(backup_news(&mut told, &failing(5, false), now).is_none(), "once");
        assert_eq!(backup_news(&mut told, &fine, now).unwrap().title, "The backup works again");
        assert!(backup_news(&mut told, &failing(0, true), now).is_some(), "a full account doesn't pass by itself");
        // Turned off: nothing works again.
        assert!(backup_news(&mut told, &crate::backup::Status { state: "off", ..Default::default() }, now).is_none() && !told);
    }

    #[test]
    fn time_without_recording_wanted_does_not_count() {
        let mut h = LastHour::default();
        let t = Instant::now();
        // Recording is off, or an outage that was told: nothing to say about it.
        assert!((0..240).all(|i| h.look(t + LOOK * i, None).is_none()));
        // The camera's settings were changed: its recorder starts from zero.
        assert!(h.look(t + LOOK * 241, Some(5000.0)).is_none());
        assert!(h.look(t + LOOK * 242, Some(10.0)).is_none());
        assert!(h.looks.is_empty());
    }
}
