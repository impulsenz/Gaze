//! Keeps the computer awake while cameras are recorded (Settings → Recording & storage → Keep this computer awake).
//!
//! Windows puts a computer to sleep after a while without anyone at it, whatever is running. Nothing is recorded then,
//! and nobody notices until they look for the footage. While a camera is set to record and the computer is plugged in,
//! GAZE asks Windows not to (a "power request": `powercfg /requests` lists it). The screen still goes dark, and the
//! power button, the lid and Start → Sleep do what they always do. On battery nothing is asked: it would run flat.

use crate::config::{Config, RecordMode};
use crate::manager::Manager;
use std::sync::Arc;
use std::time::Duration;
use tracing::{info, warn};

/// (Outside a camera's schedule too: nothing would wake the computer when the schedule begins.)
fn wanted(cfg: &Config) -> bool {
    cfg.storage.keep_awake && cfg.cameras.iter().any(|c| c.enabled && c.record_mode != RecordMode::Off)
}

/// Runs for as long as GAZE does.
pub async fn run(mgr: Arc<Manager>) {
    let mut awake = false;
    let mut refused = false;
    loop {
        let want = wanted(&mgr.config()) && plugged_in();
        if want != awake && !refused {
            if ask(want) {
                awake = want;
                info!("{}", if want { "Windows is asked not to put this computer to sleep while cameras are recorded" } else { "Windows may put this computer to sleep again" });
            } else {
                refused = true;
                warn!(
                    "Windows didn't take GAZE's request to stay awake ({}): set it never to sleep under Settings → System → Power, or recording stops when it does",
                    std::io::Error::last_os_error()
                );
            }
        }
        tokio::time::sleep(Duration::from_secs(20)).await;
    }
}

/// Ask Windows to stay awake, or take that back. (Windows forgets it when GAZE ends.)
#[cfg(windows)]
fn ask(awake: bool) -> bool {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Power::{PowerClearRequest, PowerCreateRequest, PowerRequestSystemRequired, PowerSetRequest};
    use windows_sys::Win32::System::Threading::{POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT};
    static REQUEST: std::sync::OnceLock<isize> = std::sync::OnceLock::new();
    let request = *REQUEST.get_or_init(|| {
        let mut why: Vec<u16> = "GAZE is recording cameras".encode_utf16().chain(Some(0)).collect();
        let mut c = REASON_CONTEXT { Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING, ..Default::default() };
        c.Reason.SimpleReasonString = why.as_mut_ptr();
        unsafe { PowerCreateRequest(&c) as isize }
    });
    if request == INVALID_HANDLE_VALUE as isize || request == 0 {
        return false;
    }
    let set = if awake { PowerSetRequest } else { PowerClearRequest };
    unsafe { set(request as _, PowerRequestSystemRequired) != 0 }
}

/// False on battery only (a desktop computer can answer "unknown").
#[cfg(windows)]
fn plugged_in() -> bool {
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    let mut s = SYSTEM_POWER_STATUS::default();
    (unsafe { GetSystemPowerStatus(&mut s) }) == 0 || s.ACLineStatus != 0
}

#[cfg(not(windows))]
fn ask(_awake: bool) -> bool {
    true
}

#[cfg(not(windows))]
fn plugged_in() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::CameraConfig;

    #[test]
    fn only_while_a_camera_is_set_to_record() {
        let mut cfg = Config::default();
        assert!(!wanted(&cfg), "no cameras");
        cfg.cameras.push(CameraConfig { id: "a".into(), record_mode: RecordMode::Off, ..Default::default() });
        assert!(!wanted(&cfg), "watched live only");
        cfg.cameras.push(CameraConfig { id: "b".into(), ..Default::default() });
        assert!(wanted(&cfg));
        cfg.cameras[1].enabled = false;
        assert!(!wanted(&cfg));
        cfg.cameras[1].enabled = true;
        cfg.storage.keep_awake = false;
        assert!(!wanted(&cfg));
        // On in settings files from before it.
        assert!(Config::from_toml("[storage]\nretention_days = 3\n").unwrap().0.storage.keep_awake);
    }

    /// Windows takes the request (on the Windows test computers).
    #[test]
    fn windows_takes_the_request() {
        assert!(ask(true) && ask(false));
        let _ = plugged_in();
    }
}
