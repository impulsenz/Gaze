//! The watchdog's settings (`<data>/watchdog/settings.toml`): what there is, the defaults and the limits. Shared by the
//! watchdog, which goes by them, and GAZE (`watchdog_ctl.rs`, `#[path]`), which writes them.

use serde::{Deserialize, Serialize};

/// What the watchdog does (edited in GAZE: Settings → Watchdog).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// Watching on or off (off: it stays running but does nothing).
    pub enabled: bool,
    /// GAZE's program.
    pub gaze_exe: String,
    /// What GAZE is started with (its settings file and folder).
    pub gaze_args: Vec<String>,
    /// "auto" (the Windows service when GAZE is one), "program" or "service".
    pub launch: String,
    pub service_name: String,
    /// An address GAZE answers on.
    pub check_url: String,
    /// Keep `check_url` in step with GAZE's own web address (GAZE does that).
    pub auto_url: bool,
    pub check_interval_s: u64,
    pub timeout_s: u64,
    /// Checks in a row that must fail before GAZE counts as stalled.
    pub failures_before_restart: u32,
    /// GAZE answers, but no camera has been recorded for this long although one should be: it is restarted (0: it isn't).
    pub recording_minutes: u64,
    /// After starting GAZE: how long it may take to answer.
    pub startup_grace_s: u64,
    /// Wait this long before starting a GAZE that has gone.
    pub restart_delay_s: u64,
    /// Leave GAZE closed after it was closed on purpose (Quit). Off: GAZE
    /// is opened again whenever it isn't running, however it stopped.
    pub leave_closed_on_quit: bool,
    /// No more than this many restarts in `within_minutes` …
    pub max_restarts: u32,
    pub within_minutes: u64,
    /// … then wait this long before trying again.
    pub cooldown_minutes: u64,
    /// How long GAZE may take to close before it's ended by force.
    pub kill_timeout_s: u64,
    /// Install new watchdog versions by itself.
    pub auto_update: bool,
    pub update_check_hours: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: true,
            gaze_exe: String::new(),
            gaze_args: Vec::new(),
            launch: "auto".into(),
            service_name: "GAZE".into(),
            check_url: "http://127.0.0.1:8080/api/auth/state".into(),
            auto_url: true,
            check_interval_s: 10,
            timeout_s: 8,
            failures_before_restart: 3,
            recording_minutes: 5,
            startup_grace_s: 120,
            restart_delay_s: 10,
            leave_closed_on_quit: false,
            max_restarts: 5,
            within_minutes: 15,
            cooldown_minutes: 10,
            kill_timeout_s: 20,
            auto_update: false,
            update_check_hours: 12,
        }
    }
}

impl Settings {
    /// Numbers kept within sensible limits.
    pub fn clamped(mut self) -> Self {
        self.check_interval_s = self.check_interval_s.clamp(2, 3600);
        self.timeout_s = self.timeout_s.clamp(1, 120);
        self.failures_before_restart = self.failures_before_restart.clamp(1, 100);
        self.recording_minutes = self.recording_minutes.min(1440);
        self.startup_grace_s = self.startup_grace_s.clamp(10, 3600);
        self.restart_delay_s = self.restart_delay_s.clamp(0, 600);
        self.max_restarts = self.max_restarts.clamp(1, 100);
        self.within_minutes = self.within_minutes.clamp(1, 1440);
        self.cooldown_minutes = self.cooldown_minutes.clamp(1, 1440);
        self.kill_timeout_s = self.kill_timeout_s.clamp(1, 300);
        self.update_check_hours = self.update_check_hours.clamp(1, 720);
        if !["auto", "program", "service"].contains(&self.launch.as_str()) {
            self.launch = "auto".into();
        }
        if self.service_name.trim().is_empty() {
            self.service_name = "GAZE".into();
        }
        self
    }
}
