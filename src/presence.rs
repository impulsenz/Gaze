//! Home / Away by itself, from who is home.
//!
//! Two kinds of source say whether anyone is home:
//! * **phones on the home network** (`modes.presence.devices`): every 30 s
//!   GAZE knocks on each one (a TCP connection attempt; an answer, even
//!   "refused", means it is there). One answering = someone is home; none
//!   for `away_minutes` = everyone gone. Phones drop off the Wi-Fi now and
//!   then while asleep, hence the wait.
//! * **anything else** — Home Assistant over MQTT (`<prefix>/presence/set`:
//!   "home" / "not_home", "on" / "off"…), or `POST /api/presence`.
//!
//! Each source only acts when its answer **changes** (`Edges`): someone
//! arrives while it is Away → Home; everyone leaves while it is Home or
//! Night → Away. So a mode picked by hand stays until the next arrival or
//! departure. Recording never depends on any of this.

use crate::manager::Manager;
use crate::sync::MutexExt;
use chrono::{DateTime, Local};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tracing::{info, warn};

/// The port knocked on: Apple's sync port (open on iPhones); other phones
/// answer "refused", which counts just as well.
const PORT: u16 = 62078;

/// What each source last said (to act on changes only).
static LAST: Mutex<Option<HashMap<String, bool>>> = Mutex::new(None);
/// When each phone last answered (for the page).
static SEEN: Mutex<Option<HashMap<String, DateTime<Local>>>> = Mutex::new(None);

/// An IP address or a plain network name (no scheme, port or spaces).
pub fn address_ok(s: &str) -> bool {
    let ip = s.parse::<std::net::IpAddr>().is_ok();
    let name = s.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-') && s.chars().any(|c| c.is_ascii_alphanumeric()) && !s.starts_with('-');
    !s.is_empty() && s.len() <= 100 && (ip || name)
}

/// "home" / "not_home" and the like: Some(true) = someone is home.
pub fn parse(word: &str) -> Option<bool> {
    match word.trim().to_ascii_lowercase().as_str() {
        "home" | "on" | "true" | "1" | "yes" | "present" | "arrived" => Some(true),
        "not_home" | "away" | "off" | "false" | "0" | "no" | "absent" | "left" => Some(false),
        _ => None,
    }
}

/// The mode to switch to when presence becomes `home`, given the mode now.
pub fn switch_to(current: &str, home: bool) -> Option<&'static str> {
    match (home, current) {
        (true, "away") => Some("home"),
        (false, "home" | "night") => Some("away"),
        _ => None,
    }
}

/// A source says whether anyone is home: switch, if that's a change for
/// this source and calls for another mode.
pub async fn report(mgr: &Manager, source: &str, home: bool) {
    {
        let mut last = LAST.locked();
        let map = last.get_or_insert_with(HashMap::new);
        if map.insert(source.to_string(), home) == Some(home) {
            return;
        }
    }
    let current = mgr.config().modes.current;
    if let Some(m) = switch_to(&current, home) {
        match mgr.set_mode(m).await {
            Ok(()) => info!("mode: {m} ({source}: {})", if home { "someone is home" } else { "everyone has left" }),
            Err(e) => warn!("mode: {e:#}"),
        }
    }
}

/// What the page shows: each phone and when it last answered, and what
/// each source last said.
pub fn status(mgr: &Manager) -> serde_json::Value {
    let seen = SEEN.locked().clone().unwrap_or_default();
    let last = LAST.locked().clone().unwrap_or_default();
    let devices: Vec<_> = mgr.config().modes.presence.devices.iter().map(|d| serde_json::json!({"device": d, "seen": seen.get(d)})).collect();
    serde_json::json!({"devices": devices, "sources": last})
}

/// Does the device answer? (Connected, or refused: it is there.) Phones that
/// drop the connection silently get a ping too.
async fn answers(device: &str) -> bool {
    let addr = format!("{device}:{PORT}");
    let tcp = match tokio::time::timeout(Duration::from_secs(2), tokio::net::TcpStream::connect(addr)).await {
        Ok(Ok(_)) => true,
        Ok(Err(e)) => e.kind() == std::io::ErrorKind::ConnectionRefused,
        Err(_) => false,
    };
    tcp || pings(device).await
}

/// One ping (the system's own `ping`, no shell; `address_ok` keeps out options).
/// A reply carries "ttl=": Windows' exit code is 0 for "unreachable" too.
async fn pings(device: &str) -> bool {
    if !address_ok(device) {
        return false;
    }
    let mut c = crate::load::cmd("ping");
    #[cfg(windows)]
    c.args(["-n", "1", "-w", "1500", device]);
    #[cfg(not(windows))]
    c.args(["-c", "1", "-W", "2", device]);
    c.stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null()).kill_on_drop(true);
    match tokio::time::timeout(Duration::from_secs(4), c.output()).await {
        Ok(Ok(o)) => String::from_utf8_lossy(&o.stdout).to_ascii_lowercase().contains("ttl="),
        _ => false,
    }
}

/// Watches the phones, for as long as GAZE runs.
pub async fn run(mgr: Arc<Manager>) {
    let started = Local::now();
    loop {
        tokio::time::sleep(Duration::from_secs(30)).await;
        let p = mgr.config().modes.presence;
        if p.devices.is_empty() {
            continue;
        }
        let now = Local::now();
        for d in &p.devices {
            if answers(d).await {
                SEEN.locked().get_or_insert_with(HashMap::new).insert(d.clone(), now);
            }
        }
        let seen = SEEN.locked().clone().unwrap_or_default();
        let wait = chrono::Duration::minutes(p.away_minutes as i64);
        let home = p.devices.iter().any(|d| seen.get(d).is_some_and(|t| now - *t < wait));
        // Just started: "nobody" only once they've had the whole wait to answer.
        if !home && now - started < wait {
            continue;
        }
        report(&mgr, "phones", home).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arriving_and_leaving_switch_between_home_and_away_only() {
        assert_eq!(switch_to("away", true), Some("home"));
        assert_eq!(switch_to("home", false), Some("away"));
        assert_eq!(switch_to("night", false), Some("away"));
        assert_eq!(switch_to("night", true), None, "Night chosen while home stays");
        assert_eq!(switch_to("home", true), None);
        assert_eq!(switch_to("away", false), None);
    }

    #[test]
    fn home_assistant_words_are_understood() {
        assert_eq!(parse("home"), Some(true));
        assert_eq!(parse(" not_home "), Some(false));
        assert_eq!(parse("ON"), Some(true));
        assert_eq!(parse("Work"), None, "a zone name isn't home or away");
    }

    #[test]
    fn only_addresses_and_names() {
        assert!(address_ok("192.168.1.23") && address_ok("fe80::1") && address_ok("pixel-7.lan"));
        assert!(!address_ok("http://x") && !address_ok("a b") && !address_ok("x:80") && !address_ok("") && !address_ok("-x"));
    }
}
