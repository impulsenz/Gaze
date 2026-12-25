//! Does everything go on? Every few seconds a thread of its own looks whether it got its turn, whether GAZE's jobs get
//! theirs, and whether the computer's clock goes on as before. What doesn't is in the log: a computer that slept, a
//! virtual machine that stood still, jobs that had to wait for one another, a clock that was put right (recordings are
//! named by it).
//!
//! It also says every minute that GAZE is running (`crash.rs`), and notes every quarter of an hour how the computer and
//! GAZE are doing (detail level): what grows until it fails is seen there.

use crate::load::in_words;
use crate::manager::Manager;
use crate::relay::RelayState;
use std::sync::mpsc::{RecvTimeoutError, sync_channel};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant, SystemTime};
use tracing::{debug, error, info, warn};

const EVERY: Duration = Duration::from_secs(5);
/// Later than it should be by this much is worth a line; for the clock, being off by this much.
const LATE: Duration = Duration::from_secs(4);
const OFF: Duration = Duration::from_secs(2);
/// GAZE's jobs haven't had a turn for this long: it hangs.
const HANGS: Duration = Duration::from_secs(30);
const READINGS: Duration = Duration::from_secs(900);

pub fn start(mgr: &Arc<Manager>) {
    let (jobs, mgr) = (tokio::runtime::Handle::current(), Arc::downgrade(mgr));
    if let Err(e) = std::thread::Builder::new().name("pulse".into()).spawn(move || run(&jobs, &mgr)) {
        warn!("GAZE can't look after itself: {e}");
    }
}

fn run(jobs: &tokio::runtime::Handle, mgr: &Weak<Manager>) {
    let (mut said, mut read) = (Instant::now(), Instant::now());
    loop {
        let before = Look::now();
        std::thread::sleep(EVERY);
        for (warning, line) in before.until(&Look::now()) {
            if warning { warn!("{line}") } else { info!("{line}") }
        }
        if said.elapsed() >= Duration::from_secs(60) {
            said = Instant::now();
            crate::crash::alive();
        }
        if !jobs_go_on(jobs) {
            return;
        }
        if read.elapsed() >= READINGS {
            read = Instant::now();
            let Some(mgr) = mgr.upgrade() else { return };
            debug!("{}", readings(jobs, &mgr));
        }
    }
}

/// Have GAZE's jobs had a turn? Waits until they do. (No: GAZE is closing.)
fn jobs_go_on(jobs: &tokio::runtime::Handle) -> bool {
    let (turn, had) = sync_channel(1);
    let asked = Instant::now();
    jobs.spawn(async move { turn.send(()) });
    loop {
        match had.recv_timeout(HANGS) {
            Ok(()) => break,
            Err(RecvTimeoutError::Disconnected) => return false,
            Err(RecvTimeoutError::Timeout) => {
                error!("GAZE hangs: none of its jobs has had a turn for {}", in_words(asked.elapsed()));
                crate::logs::flush();
            }
        }
    }
    if asked.elapsed() > LATE {
        warn!("GAZE's jobs had to wait for {}: one of them held up all the others, or the computer is far too busy", in_words(asked.elapsed()));
    }
    true
}

/// The clocks at one moment.
struct Look {
    at: Instant,
    /// Time during which the computer didn't sleep.
    awake: Duration,
    clock: SystemTime,
    /// The time zone's difference to UTC, in seconds.
    zone: i32,
}

impl Look {
    fn now() -> Look {
        Look { at: Instant::now(), awake: awake(), clock: SystemTime::now(), zone: crate::clock::Local::now().offset() }
    }

    /// What happened between this look and one that should be `EVERY` later: (is that a warning, what to say).
    fn until(&self, now: &Look) -> Vec<(bool, String)> {
        let mut out = Vec::new();
        let passed = now.at - self.at;
        let late = passed.saturating_sub(EVERY);
        if late > LATE {
            let slept = passed.saturating_sub(now.awake.saturating_sub(self.awake));
            out.push((
                true,
                if slept > LATE {
                    format!("this computer was asleep for {}: nothing was recorded", in_words(slept))
                } else {
                    format!("this computer stood still for {}: GAZE got no turn (far too busy, or a virtual machine that was paused)", in_words(late))
                },
            ));
        }
        let should = self.clock + passed;
        let (off, way) = match now.clock.duration_since(should) {
            Ok(ahead) => (ahead, "forward"),
            Err(e) => (e.duration(), "back"),
        };
        if off > OFF {
            out.push((true, format!("this computer's clock was put {way} by {}: recordings and alerts have their times from it", in_words(off))));
        }
        if now.zone != self.zone {
            out.push((false, format!("the time here is now {} (it was {})", utc(now.zone), utc(self.zone))));
        }
        out
    }
}

/// "UTC+5:30"
pub fn utc(zone: i32) -> String {
    let minutes = zone.unsigned_abs() / 60;
    format!("UTC{}{}:{:02}", if zone < 0 { '-' } else { '+' }, minutes / 60, minutes % 60)
}

/// How long this computer has been running, without the time it slept.
fn awake() -> Duration {
    #[cfg(windows)]
    {
        let mut t = 0u64;
        // SAFETY: writes the time into `t`.
        unsafe { windows_sys::Win32::System::WindowsProgramming::QueryUnbiasedInterruptTime(&mut t) };
        Duration::from_nanos(t.saturating_mul(100))
    }
    #[cfg(not(windows))]
    crate::load::running_for()
}

/// How the computer and GAZE are doing: "4 cameras, 3 connected, 3 recording; computer: processor 12 %, …".
pub fn readings(jobs: &tokio::runtime::Handle, mgr: &Manager) -> String {
    let cams = mgr.cameras();
    let on = cams.iter().filter(|c| c.relay_main.status().state == RelayState::Connected).count();
    let rec = cams.iter().filter(|c| c.recorder.as_ref().is_some_and(|r| r.status().state == crate::recorder::RecState::Recording)).count();
    let mut s = format!("{} cameras, {on} connected, {rec} recording; {}", cams.len(), crate::load::now());
    if let Some(n) = handles() {
        s += &format!("; {n} handles");
    }
    s + &format!("; {} jobs", jobs.metrics().num_alive_tasks())
}

/// What Windows keeps open for GAZE (files, connections, programs …).
fn handles() -> Option<u32> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};
        let mut n = 0;
        // SAFETY: asks about this program itself; the number is written into `n`.
        (unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut n) } != 0).then_some(n)
    }
    #[cfg(not(windows))]
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notices_sleep_and_clocks() {
        let s = Duration::from_secs;
        let first = Look { at: Instant::now(), awake: s(1000), clock: SystemTime::UNIX_EPOCH + s(1_000_000), zone: 3600 };
        let look = |passed: u64, awake: u64, clock: u64, zone: i32| {
            let later = Look { at: first.at + s(passed), awake: first.awake + s(awake), clock: first.clock + s(clock), zone };
            first.until(&later).into_iter().map(|(_, l)| l).collect::<Vec<_>>().join(" / ")
        };
        assert_eq!(look(5, 5, 5, 3600), "");
        assert_eq!(look(8, 8, 8, 3600), "", "a little late is nothing");
        assert!(look(3605, 5, 3605, 3600).starts_with("this computer was asleep for 1 h 0 min"));
        assert!(look(25, 25, 25, 3600).starts_with("this computer stood still for 20 s"));
        assert!(look(5, 5, 125, 3600).starts_with("this computer's clock was put forward by 2 min 0 s"));
        let back = Look { clock: first.clock - s(60), at: first.at + s(5), awake: first.awake + s(5), zone: 7200 };
        let said = first.until(&back);
        assert!(said[0].1.contains("put back by 1 min 5 s") && said[0].0);
        assert_eq!(said[1], (false, "the time here is now UTC+2:00 (it was UTC+1:00)".into()));
        assert_eq!((utc(19800), utc(-12600), utc(0)), ("UTC+5:30".into(), "UTC-3:30".into(), "UTC+0:00".into()));
        assert!(Look::now().awake <= Look::now().awake);
    }

    #[test]
    fn notices_that_gaze_closes() {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).build().unwrap();
        let jobs = rt.handle().clone();
        assert!(jobs_go_on(&jobs));
        rt.shutdown_timeout(Duration::from_secs(1));
        assert!(!jobs_go_on(&jobs));
    }
}
