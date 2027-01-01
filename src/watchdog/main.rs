// GAZE Watchdog: keeps GAZE running.
//
// An optional, independent program that comes with GAZE. It watches GAZE and
// starts it again when it has crashed or stopped answering. It starts with
// Windows (when someone signs in, or as a Windows service), so after a restart of the
// computer it opens GAZE too. Only for GAZE.
//
// It talks to GAZE only through files in GAZE's data folder
// (`<data>/watchdog/`): GAZE's Settings → Watchdog page writes
// `settings.toml` and small command files; the watchdog writes
// `status.json` and `watchdog.log`. It has its own updates (GitHub
// releases, `GAZE-Watchdog.exe`), which GAZE can start from the browser.
//
//   gaze-watchdog --run --data <folder>          watch GAZE (what start-up runs)
//   gaze-watchdog --install --mode login|service start with Windows
//   gaze-watchdog --uninstall                    remove it from start-up
//   gaze-watchdog --status                       print what it is doing
#![cfg_attr(windows, windows_subsystem = "windows")]

mod as_user;
mod win;

#[allow(dead_code)]
#[path = "../clock.rs"]
mod clock;
mod settings;
#[path = "../signing.rs"]
mod signing;

use serde::{Deserialize, Serialize};
use settings::Settings;
use std::collections::VecDeque;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// The watchdog's own version. NOT the GAZE version: it changes only when the
/// watchdog itself is changed on purpose (raise it then, and only then), so
/// a GAZE release doesn't make every watchdog "update". Releases publish it
/// as `GAZE-Watchdog.version` next to the program.
const VERSION: &str = "1.8.0";
/// Release file holding the version of the watchdog in that release.
const VERSION_ASSET: &str = "GAZE-Watchdog.version";
/// Set by the Windows service manager's stop: the watchdog finishes.
static STOP: AtomicBool = AtomicBool::new(false);
/// Running as the Windows service (an update then lets Windows start it again).
static IS_SERVICE: AtomicBool = AtomicBool::new(false);
/// In `watchdog/`: you stopped the watchdog, so GAZE doesn't start it again (`watchdog_ctl.rs`).
const ON_PURPOSE: &str = "stopped-on-purpose";
const ASSET: &str = "GAZE-Watchdog.exe";
const DEFAULT_REPO: &str = match option_env!("GAZE_UPDATE_REPO") {
    Some(r) => r,
    None => "impulsenz/Gaze",
};

// ---------------------------------------------------------------- settings

fn dir_of(data: &Path) -> PathBuf {
    data.join("watchdog")
}

/// The watchdog's service has the rights to stop any other: it only ever touches GAZE's, whatever the settings say.
fn for_a_service(mut s: Settings) -> Settings {
    if IS_SERVICE.load(Ordering::SeqCst) {
        s.service_name = Settings::default().service_name;
    }
    s
}

/// The saved settings. None when the file can't be read: what it said then still holds, and nothing is written over it.
fn read_settings(data: &Path) -> Option<Settings> {
    match std::fs::read_to_string(dir_of(data).join("settings.toml")) {
        Ok(t) => toml::from_str::<Settings>(&t).ok().map(Settings::clamped).map(for_a_service),
        Err(e) => (e.kind() == std::io::ErrorKind::NotFound).then(Settings::default),
    }
}

fn load_settings(data: &Path) -> Settings {
    read_settings(data).unwrap_or_default()
}

fn write_settings(data: &Path, s: &Settings) {
    let dir = dir_of(data);
    let _ = std::fs::create_dir_all(&dir);
    let tmp = dir.join("settings.toml.tmp");
    if let Ok(t) = toml::to_string_pretty(s)
        && std::fs::write(&tmp, t).is_ok()
    {
        let _ = std::fs::rename(&tmp, dir.join("settings.toml"));
    }
}

/// Switch watching on or off (the icon's menu). (For a service by asking it: only it may write there then.)
fn toggle_enabled(data: &Path) {
    if !IS_SERVICE.load(Ordering::SeqCst) && win::service_pid(win::SERVICE).is_some() {
        return send_command(data, "toggle");
    }
    let Some(mut s) = read_settings(data) else { return log(data, "settings.toml can't be read: watching stays as it is") };
    s.enabled = !s.enabled;
    write_settings(data, &s);
}

/// Leave a command for the running watchdog.
fn send_command(data: &Path, cmd: &str) {
    let d = dir_of(data).join("commands");
    let _ = std::fs::create_dir_all(&d);
    let _ = std::fs::write(d.join(format!("{}-{cmd}", clock::Local::now().format("%Y%m%d%H%M%S%3f"))), cmd);
}

/// "Exit the watchdog" (the icon's menu): GAZE doesn't start it again by itself.
fn stop_on_purpose(data: &Path) {
    let _ = std::fs::write(dir_of(data).join(ON_PURPOSE), clock::Local::now().to_rfc3339());
    send_command(data, "stop");
}

/// GAZE's web address on this computer, from the address that's checked.
fn gaze_url(data: &Path) -> String {
    let u = load_settings(data).check_url;
    let port = u.split("//").nth(1).and_then(|r| r.split('/').next()).and_then(|h| h.rsplit(':').next()).and_then(|p| p.parse::<u16>().ok()).unwrap_or(8080);
    format!("http://localhost:{port}/")
}

// ------------------------------------------------------------------ status

/// What the watchdog is doing (read by GAZE).
#[derive(Debug, Clone, Serialize, Default)]
pub struct Status {
    pub version: String,
    pub pid: u32,
    pub started: i64,
    /// When this was written (unix ms): GAZE treats it as stopped when old.
    pub updated: i64,
    /// "watching", "starting", "waiting", "stopped" (GAZE was quit on
    /// purpose), "cooldown", "paused" (switched off), "updating".
    pub state: String,
    pub message: String,
    pub gaze_running: bool,
    pub gaze_pid: Option<u32>,
    pub last_check_ok: Option<bool>,
    pub last_check_at: Option<i64>,
    pub last_check_ms: Option<u64>,
    pub consecutive_failures: u32,
    pub last_restart_at: Option<i64>,
    pub last_restart_reason: String,
    pub restarts_total: u64,
    pub restarts_recent: usize,
    pub launch: String,
    /// "login", "boot" or "none".
    pub startup: String,
    pub latest: Option<String>,
    pub update_available: bool,
    pub update_checked: Option<i64>,
    pub update_error: Option<String>,
}

fn now_ms() -> i64 {
    clock::Utc::now().timestamp_millis()
}

/// (Under another name first: GAZE never reads half of it.)
fn write_json(data: &Path, name: &str, v: &(impl Serialize + ?Sized)) {
    let dir = dir_of(data);
    let _ = std::fs::create_dir_all(&dir);
    let tmp = dir.join(format!("{name}.tmp"));
    if std::fs::write(&tmp, serde_json::to_vec_pretty(v).unwrap_or_default()).is_ok() {
        let _ = std::fs::rename(&tmp, dir.join(name));
    }
}

fn write_status(data: &Path, st: &Status) {
    write_json(data, "status.json", st);
}

// ----------------------------------------------- what happened, for GAZE

/// A time the watchdog opened GAZE (`history.json`, the newest first): shown on GAZE's page, which also tells you.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
struct Opened {
    at: i64,
    why: String,
    /// When GAZE was last seen well.
    well_until: Option<i64>,
    /// When it answered again.
    back: Option<i64>,
    /// Nothing went wrong: you asked for it or closed GAZE yourself, or the computer had just started.
    expected: bool,
    /// The end of GAZE's log from before.
    log: Vec<String>,
}

const HISTORY: usize = 30;

fn read_history(data: &Path) -> Vec<Opened> {
    std::fs::read(dir_of(data).join("history.json")).ok().and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or_default()
}

fn write_history(data: &Path, h: &[Opened]) {
    write_json(data, "history.json", &h[..h.len().min(HISTORY)]);
}

/// The last lines of GAZE's log.
fn gaze_log(data: &Path) -> Vec<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut t = Vec::new();
    if let Ok(mut f) = std::fs::File::open(data.join("nvr.log")) {
        let from = f.metadata().map_or(0, |m| m.len().saturating_sub(16_384));
        let _ = f.seek(SeekFrom::Start(from)).and_then(|_| f.read_to_end(&mut t));
    }
    let t = String::from_utf8_lossy(&t);
    let all: Vec<&str> = t.lines().filter(|l| !l.trim().is_empty()).collect();
    all[all.len().saturating_sub(15)..].iter().map(|l| l.chars().take(400).collect()).collect()
}

/// What GAZE says of its recording every few seconds (`watchdog_ctl.rs`, `recording.json`).
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Recording {
    at: i64,
    /// A camera is being recorded now.
    records: bool,
    /// Seconds without any recording, while a camera is connected and should be recorded.
    nothing_for: Option<u64>,
}

const RECORDING: &str = "recording.json";

/// (None: GAZE hasn't said anything lately, as one from before 1.0.78.)
fn read_recording(data: &Path) -> Option<Recording> {
    let r: Recording = serde_json::from_slice(&std::fs::read(dir_of(data).join(RECORDING)).ok()?).ok()?;
    (now_ms() - r.at).abs().lt(&60_000).then_some(r)
}

// --------------------------------------------------------------------- log

fn log(data: &Path, msg: &str) {
    use std::io::Write;
    let dir = dir_of(data);
    let _ = std::fs::create_dir_all(&dir);
    let file = dir.join("watchdog.log");
    // Kept small: the old log is set aside at 1 MB.
    if std::fs::metadata(&file).is_ok_and(|m| m.len() > 1_000_000) {
        let _ = std::fs::rename(&file, dir.join("watchdog.log.1"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&file) {
        let _ = writeln!(f, "{}  {msg}", clock::Local::now().format("%Y-%m-%d %H:%M:%S"));
    }
}

// ----------------------------------------------------------- the decisions

/// What to do after looking at GAZE.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Nothing,
    /// GAZE isn't running: start it.
    Start(String),
    /// GAZE is running but stalled: end it and start it again.
    Restart(String),
}

/// The watchdog's memory between looks. Pure (no clock, no files) so it can
/// be tested: `now` is passed in.
#[derive(Debug, Default)]
pub struct Monitor {
    pub fails: u32,
    /// GAZE may be silent until this moment (it was just started).
    pub grace_until: Option<Instant>,
    /// When GAZE was first seen gone (it's started after `restart_delay_s`).
    pub gone_since: Option<Instant>,
    pub restarts: VecDeque<Instant>,
    pub cooldown_until: Option<Instant>,
    /// Cooldowns in a row after restarting a GAZE that runs but never answered.
    pub silent_rounds: u32,
    /// Restarts in a row because nothing was recorded, and until when there is no other.
    pub idle_rounds: u32,
    pub idle_until: Option<Instant>,
    pub state: String,
    pub message: String,
}

impl Monitor {
    pub fn recent(&mut self, s: &Settings, now: Instant) -> usize {
        let w = Duration::from_secs(s.within_minutes * 60);
        while self.restarts.front().is_some_and(|t| now.duration_since(*t) > w) {
            self.restarts.pop_front();
        }
        self.restarts.len()
    }

    /// GAZE was started (or ended and started again) now.
    pub fn started(&mut self, s: &Settings, now: Instant) {
        self.restarts.push_back(now);
        self.grace_until = Some(now + Duration::from_secs(s.startup_grace_s));
        self.fails = 0;
        self.gone_since = None;
    }

    /// One look: is its program running, did it answer, was it quit on
    /// purpose (`quit_marker`)?
    pub fn look(&mut self, s: &Settings, running: bool, answered: bool, quit_marker: bool, now: Instant) -> Action {
        if !s.enabled {
            self.state = "paused".into();
            self.message = "Watching is switched off".into();
            self.fails = 0;
            self.gone_since = None;
            return Action::Nothing;
        }
        if let Some(t) = self.cooldown_until {
            // (A GAZE that is well again is simply watched: only restarting waits.)
            if now < t && !(running && answered) {
                self.state = "cooldown".into();
                self.message = format!("Too many restarts: waiting {} more minute(s) before trying again", (t - now).as_secs().div_ceil(60));
                return Action::Nothing;
            }
            if now >= t {
                self.cooldown_until = None;
                self.restarts.clear();
            }
        }
        if running {
            self.gone_since = None;
            if answered {
                self.silent_rounds = 0;
                self.fails = 0;
                self.grace_until = None;
                self.state = "watching".into();
                self.message = "GAZE is running and answering".into();
                return Action::Nothing;
            }
            // Running but silent.
            if self.grace_until.is_some_and(|g| now < g) {
                self.state = "starting".into();
                self.message = "Waiting for GAZE to start answering".into();
                return Action::Nothing;
            }
            self.fails += 1;
            if self.fails < s.failures_before_restart {
                self.state = "watching".into();
                self.message = format!("GAZE didn't answer ({} of {})", self.fails, s.failures_before_restart);
                return Action::Nothing;
            }
            return self.act(s, now, Action::Restart(format!("GAZE stopped answering ({} checks in a row)", self.fails)));
        }
        // Not running.
        if quit_marker && s.leave_closed_on_quit {
            self.state = "stopped".into();
            self.message = "GAZE was closed on purpose (the watchdog leaves it closed)".into();
            self.gone_since = None;
            return Action::Nothing;
        }
        let since = *self.gone_since.get_or_insert(now);
        if now.duration_since(since) < Duration::from_secs(s.restart_delay_s) {
            self.state = "waiting".into();
            self.message = "GAZE isn't running: starting it in a moment".into();
            return Action::Nothing;
        }
        self.act(s, now, Action::Start("GAZE was not running".into()))
    }

    /// GAZE answers (after `look`): does it record, too? `nothing_for`: seconds in which no camera was recorded, though one
    /// is connected and should be. Restarting loses nothing then, but it doesn't help either if it is a drive or a camera:
    /// again after 15 minutes, 30, 60 … up to six hours, until something is recorded.
    fn look_at_recording(&mut self, s: &Settings, records: bool, nothing_for: Option<u64>, now: Instant) -> Action {
        if records {
            (self.idle_rounds, self.idle_until) = (0, None);
        }
        let Some(minutes) = nothing_for.map(|n| n / 60).filter(|m| s.recording_minutes > 0 && *m >= s.recording_minutes) else { return Action::Nothing };
        self.message = format!("GAZE answers, but no camera has been recorded for {minutes} minutes");
        if self.idle_until.is_some_and(|t| now < t) {
            return Action::Nothing;
        }
        self.idle_until = Some(now + Duration::from_secs(((15 << self.idle_rounds.min(8)).min(360)) * 60));
        self.idle_rounds += 1;
        Action::Restart(format!("No camera was recorded for {minutes} minutes"))
    }

    /// The restart limit: too many in a short time and it waits. A GAZE that runs but doesn't answer may well be recording
    /// (the address checked can be the wrong one), and each restart interrupts that: the wait doubles each time, up to six
    /// hours, until it answers.
    fn act(&mut self, s: &Settings, now: Instant, a: Action) -> Action {
        if self.recent(s, now) >= s.max_restarts as usize {
            let mut wait = s.cooldown_minutes;
            if matches!(a, Action::Restart(_)) {
                wait = (wait << self.silent_rounds.min(8)).min(wait.max(360));
                self.silent_rounds += 1;
            }
            self.cooldown_until = Some(now + Duration::from_secs(wait * 60));
            self.state = "cooldown".into();
            self.message = format!("{} restarts in {} minutes: waiting {wait} minutes before trying again", s.max_restarts, s.within_minutes);
            return Action::Nothing;
        }
        self.state = "starting".into();
        a
    }
}

// ---------------------------------------------------------------- processes

fn processes(which: sysinfo::ProcessesToUpdate<'_>, what: sysinfo::ProcessRefreshKind) -> Option<sysinfo::System> {
    let mut sys = sysinfo::System::new().ok()?;
    sys.refresh_processes_specifics(which, true, what);
    Some(sys)
}

/// GAZE's processes (by its program, or by its name when the path can't be read). Just updated, it runs as GAZE.old.exe
/// until it starts again. Not its icon (`--companion`), which also runs when the GAZE service doesn't.
pub fn find_gaze(exe: &str) -> Vec<sysinfo::Pid> {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, UpdateKind};
    if exe.trim().is_empty() {
        return Vec::new();
    }
    let want = Path::new(exe);
    let old = want.with_extension("old.exe").to_string_lossy().to_string();
    let name = want.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let Some(sys) = processes(ProcessesToUpdate::All, ProcessRefreshKind::nothing().with_exe(UpdateKind::Always)) else { return Vec::new() };
    let me = std::process::id();
    let found: Vec<sysinfo::Pid> = sys
        .processes()
        .values()
        .filter(|p| p.pid().as_u32() != me && p.status() != sysinfo::ProcessStatus::Zombie)
        // (Linux lists a program's threads too.)
        .filter(|p| p.thread_kind().is_none())
        .filter(|p| match p.exe().map(|e| e.to_string_lossy()) {
            Some(e) => e.eq_ignore_ascii_case(exe) || e.eq_ignore_ascii_case(&old),
            None => p.name().to_string_lossy().eq_ignore_ascii_case(&name),
        })
        .map(|p| p.pid())
        .collect();
    if found.is_empty() {
        return found;
    }
    let args = processes(ProcessesToUpdate::Some(&found), ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always));
    let icon = |p: &sysinfo::Pid| args.as_ref().and_then(|s| s.process(*p)).is_some_and(|p| p.cmd().iter().any(|a| a == "--companion"));
    found.into_iter().filter(|p| !icon(p)).collect()
}

/// GAZE's process: its service's, or else its program's.
fn gaze_pids(s: &Settings) -> Vec<sysinfo::Pid> {
    match win::service_pid(&s.service_name).filter(|_| use_service(s)) {
        Some(p) => vec![sysinfo::Pid::from_u32(p)],
        None => find_gaze(&s.gaze_exe),
    }
}

fn kill_pids(pids: &[sysinfo::Pid]) {
    let Some(sys) = processes(sysinfo::ProcessesToUpdate::Some(pids), sysinfo::ProcessRefreshKind::nothing()) else { return };
    for p in pids.iter().filter_map(|p| sys.process(*p)) {
        p.kill();
    }
}

/// A program of its own: it carries on when the watchdog ends (an update, signing out of its icon).
fn detached(cmd: &mut std::process::Command) -> &mut std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0000_0008 | 0x0000_0200); // detached, own process group
    }
    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null())
}

fn use_service(s: &Settings) -> bool {
    match s.launch.as_str() {
        "service" => cfg!(windows),
        "program" => false,
        _ => win::service_installed(&s.service_name),
    }
}

/// Who GAZE belongs to, for the watchdog's service: the user who set the watchdog up, else the owner of GAZE's data.
static USER: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();

/// Start GAZE: its service, or its program.
pub fn start_gaze(data: &Path, s: &Settings) -> Result<(), String> {
    if use_service(s) {
        return win::service_start(&s.service_name).map_err(|e| format!("starting the GAZE service failed: {e}"));
    }
    if s.gaze_exe.trim().is_empty() {
        return Err("GAZE's program isn't set (Settings → Watchdog in GAZE)".into());
    }
    let exe = Path::new(&s.gaze_exe);
    if !exe.exists() {
        return Err(format!("{} doesn't exist", s.gaze_exe));
    }
    // A service has rights that GAZE isn't to have.
    if IS_SERVICE.load(Ordering::SeqCst) {
        let user = USER.get().cloned().flatten().or_else(|| as_user::owner(data).filter(|o| as_user::is_person(o)));
        let opened = user.as_deref().map_or(Err("it isn't known whose it is".into()), |u| as_user::open(u, exe, &s.gaze_args));
        match opened {
            Ok(how) => {
                log(data, &format!("GAZE was opened {how}"));
                return Ok(());
            }
            // (It records, whatever else.)
            Err(e) => log(data, &format!("GAZE can't be opened as its user ({e}): it is opened with the watchdog's own rights, so that it records")),
        }
    }
    let mut cmd = std::process::Command::new(exe);
    detached(cmd.args(&s.gaze_args));
    if let Some(d) = exe.parent().filter(|d| d.is_dir()) {
        cmd.current_dir(d);
    }
    cmd.spawn().map(|_| ()).map_err(|e| format!("couldn't start {}: {e}", s.gaze_exe))
}

/// In `watchdog/`: GAZE closes the normal way when it finds this (`watchdog_ctl::close_when_asked`), so its recordings are
/// finished. A file, as a service can't reach the windows of who is signed in.
const CLOSE: &str = "close-gaze";

/// End GAZE: asked first, then by force after `kill_timeout_s`. An error when it is still there.
pub fn stop_gaze(data: &Path, s: &Settings) -> Result<(), String> {
    let gone = |secs: u64| {
        let until = Instant::now() + Duration::from_secs(secs);
        loop {
            if gaze_pids(s).is_empty() {
                return true;
            }
            if Instant::now() >= until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    };
    let ask = dir_of(data).join(CLOSE);
    let asked = if use_service(s) { win::service_stop(&s.service_name).is_ok() } else { std::fs::write(&ask, "").is_ok() };
    let mut ended = gone(if asked { s.kill_timeout_s } else { 0 });
    let _ = std::fs::remove_file(&ask);
    if !ended {
        log(data, &format!("GAZE didn't close within {} seconds: ending it by force", s.kill_timeout_s));
        kill_pids(&gaze_pids(s));
        ended = gone(10);
    }
    // (Closed because it was asked to: it is opened again.)
    let _ = std::fs::remove_file(quit_marker(data));
    let _ = std::fs::remove_file(dir_of(data).join(RECORDING));
    if ended { Ok(()) } else { Err("GAZE couldn't be closed: Windows doesn't let the watchdog end it".into()) }
}

// ------------------------------------------------------------ the check

/// An answer on GAZE's address.
#[derive(Debug)]
pub struct Answer {
    /// How long it took.
    pub ms: u64,
    /// It is GAZE's, and not another program's that has its port now.
    pub gaze: bool,
}

/// Does GAZE answer? Anything but a server error counts (GAZE may send you to its https address).
pub async fn check(url: &str, timeout: Duration) -> Result<Answer, String> {
    static CLIENT: std::sync::OnceLock<Result<reqwest::Client, String>> = std::sync::OnceLock::new();
    let client = CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .pool_max_idle_per_host(0) // a new connection each time: that it can be made is part of the check
                .no_proxy()
                .danger_accept_invalid_certs(true) // GAZE's own certificate, on this computer
                .user_agent(concat!("GAZE-Watchdog/", env!("CARGO_PKG_VERSION")))
                .build()
                .map_err(|e| e.to_string())
        })
        .as_ref()
        .map_err(Clone::clone)?;
    let t = Instant::now();
    match client.get(url).timeout(timeout).send().await {
        Ok(r) if r.status().is_server_error() => Err(format!("GAZE answered with an error ({})", r.status())),
        Ok(mut r) => {
            let (ms, mut text) = (t.elapsed().as_millis() as u64, Vec::new());
            while text.len() < 16_384
                && let Ok(Some(b)) = r.chunk().await
            {
                text.extend_from_slice(&b);
            }
            Ok(Answer { ms, gaze: String::from_utf8_lossy(&text).contains("\"setup_needed\"") })
        }
        Err(e) if e.is_timeout() => Err(format!("no answer within {} seconds", timeout.as_secs())),
        Err(e) => Err(format!("{e}")),
    }
}

// -------------------------------------------------------------- start-up

/// How the watchdog starts with Windows: "service" (its own Windows service, with an icon when someone signs in),
/// "login" (when someone signs in) or "none".
fn startup_state() -> &'static str {
    if win::service_installed(win::SERVICE) {
        "service"
    } else if win::run_key().is_some_and(|v| v.contains("--run")) {
        "login"
    } else {
        "none"
    }
}

/// `"<program>" <what> --data "<folder>"`. (A folder that ends in \, as D:\, would swallow the quote after it.)
fn command_line(exe: &Path, what: &str, data: &Path) -> String {
    let d = data.display().to_string();
    format!("\"{}\" {what} --data \"{d}{}\"", exe.display(), if d.ends_with('\\') { "\\" } else { "" })
}

/// The start-up task of the first versions.
fn remove_old_task() {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("schtasks").args(["/Delete", "/TN", win::SERVICE, "/F"]).creation_flags(0x0800_0000).output();
    }
}

/// Set up how the watchdog starts: "login" or "service".
fn install_startup(mode: &str, data: &Path) -> Result<String, String> {
    if !cfg!(windows) {
        return Err("The watchdog's start-up is for Windows".into());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    match mode {
        "login" => {
            remove_service(data)?;
            win::set_run_key(Some(&command_line(&exe, "--run", data)))?;
            Ok("The watchdog starts when you sign in, with its own icon next to the clock".into())
        }
        "service" => {
            as_administrator("--install-service", data, |user| install_service(&exe, data, user))?;
            // (Set up by GAZE as a service: there is nobody here to show an icon to.)
            if as_user::me().as_deref() == Some(as_user::SYSTEM) {
                return Ok("The watchdog is a Windows service, like GAZE: it starts with the computer, and Windows restarts it if it ever stops".into());
            }
            // Whoever signs in sees its icon.
            win::set_run_key(Some(&command_line(&exe, "--tray", data)))?;
            let _ = detached(std::process::Command::new(&exe).arg("--tray").arg("--data").arg(data)).spawn();
            Ok("The watchdog is a Windows service: it starts with the computer, and Windows restarts it if it ever stops".into())
        }
        _ => Err("mode must be login or service".into()),
    }
}

/// Do `f`, told whose GAZE it is; as the administrator, which Windows asks about, when this program isn't (`what` is then
/// what does it).
fn as_administrator(what: &str, data: &Path, f: impl FnOnce(Option<String>) -> Result<(), String>) -> Result<(), String> {
    let user = as_user::me().filter(|u| as_user::is_person(u));
    if win::is_admin() {
        return f(user);
    }
    let all = command_line(Path::new(""), &what_for(what, user.as_deref()), data);
    match win::elevate_and_wait(all.trim_start_matches("\"\" ")) {
        Some(0) => Ok(()),
        Some(_) => Err("Windows' service couldn't be changed (see the watchdog log)".into()),
        None => Err("Nothing was changed: Windows didn't give permission".into()),
    }
}

/// `what` with whose GAZE it is.
fn what_for(what: &str, user: Option<&str>) -> String {
    user.map_or(what.into(), |u| format!("{what} --user {u}"))
}

/// Where the service's program is: in Program Files, where only administrators can change it. (A service has full rights
/// over the computer, and in the user's own folder any program of theirs could put itself in its place.) The one in
/// `<data>/watchdog/` stays as the user's own: the icon, and what GAZE asks to set the service up or remove it.
fn home() -> Option<PathBuf> {
    win::program_files().map(|p| p.join("GAZE Watchdog").join(ASSET))
}

/// Copy the program there. (The one before may take a moment to end.)
fn put_home(exe: &Path) -> Result<PathBuf, String> {
    let home = home().ok_or("Windows doesn't say where its Program Files folder is")?;
    if let Some(d) = home.parent() {
        std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
        win::only_administrators(d)?;
    }
    for n in 1.. {
        match std::fs::copy(exe, &home) {
            Ok(_) => break,
            Err(e) if n == 20 => return Err(format!("{}: {e}", home.display())),
            Err(_) => std::thread::sleep(Duration::from_millis(500)),
        }
    }
    win::only_administrators(&home)?;
    Ok(home)
}

/// The service is gone: its program too. (As administrator.)
fn leave_home() {
    let Some(dir) = home().and_then(|h| h.parent().map(Path::to_path_buf)).filter(|d| d.exists()) else { return };
    let ours = [ASSET, "GAZE-Watchdog.old.exe", "GAZE-Watchdog.new.exe"].map(|f| dir.join(f));
    for _ in 0..20 {
        ours.iter().for_each(|f| drop(std::fs::remove_file(f)));
        if !ours.iter().any(|f| f.exists()) {
            let _ = std::fs::remove_dir(&dir);
            return;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    ours.iter().chain([&dir]).for_each(|f| win::remove_later(f));
}

/// The service starts: is its program in its place? True: it is now, and Windows is to start it from there. (Set up by
/// a version before 1.8.0, it ran from the user's folder.) And the user's own copy is the same version as this.
fn settle(data: &Path) -> bool {
    let (Ok(exe), Some(home)) = (std::env::current_exe(), home()) else { return false };
    let same = |a: &Path, b: &Path| a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy());
    if !same(&exe, &home) {
        let moved = put_home(&exe).and_then(|h| win::service_moves_to(&command_line(&h, &what_for("--service", USER.get().and_then(Option::as_deref)), data)));
        match &moved {
            Ok(()) => log(data, &format!("the service's program is now in {}", home.display())),
            Err(e) => log(data, &format!("the service's program stays where it is: {e}")),
        }
        return moved.is_ok();
    }
    let theirs = dir_of(data).join(ASSET);
    if std::fs::read(&theirs).ok() != std::fs::read(&exe).ok() {
        // (Its icon may be running: renamed aside, as in an update.)
        let old = theirs.with_file_name("GAZE-Watchdog.old.exe");
        let _ = std::fs::remove_file(&old);
        let _ = std::fs::rename(&theirs, &old);
        if let Err(e) = std::fs::copy(&exe, &theirs) {
            log(data, &format!("the icon's program stays as it is: {e}"));
            let _ = std::fs::rename(&old, &theirs);
        }
    }
    false
}

/// (Administrator) create the service and start it.
fn install_service(exe: &Path, data: &Path, user: Option<String>) -> Result<(), String> {
    // A watchdog run by hand or at sign-in is closed first: one watches at a time.
    send_command(data, "stop");
    std::thread::sleep(Duration::from_secs(2));
    drop(take_lock(&dir_of(data).join("watchdog.lock"), Duration::from_secs(15)));
    remove_old_task();
    put_home(exe).and_then(|home| win::service_install(&command_line(&home, &what_for("--service", user.as_deref()), data))).inspect_err(|e| log(data, &format!("service: {e}")))
}

fn remove_service(data: &Path) -> Result<(), String> {
    if !win::service_installed(win::SERVICE) {
        return Ok(());
    }
    as_administrator("--uninstall-service", data, |_| no_service(data))
}

/// (Administrator) remove the service, and its program.
fn no_service(data: &Path) -> Result<(), String> {
    win::service_uninstall().inspect_err(|e| log(data, &format!("service: {e}")))?;
    leave_home();
    Ok(())
}

/// (The service first: if Windows doesn't let go of it, nothing has changed.)
fn uninstall_startup(data: &Path) -> Result<(), String> {
    remove_service(data)?;
    remove_old_task();
    win::set_run_key(None)
}

// --------------------------------------------------------------- updates

fn parse_version(v: &str) -> Option<(u32, u32, u32)> {
    let mut p = v.trim().trim_start_matches('v').split('.').map(|x| x.split(['-', '+']).next().and_then(|n| n.parse::<u32>().ok()));
    Some((p.next()??, p.next().flatten().unwrap_or(0), p.next().flatten().unwrap_or(0)))
}

fn web_base() -> String {
    std::env::var("GAZE_UPDATE_WEB").unwrap_or_else(|_| "https://github.com".into())
}

fn repo() -> String {
    std::env::var("GAZE_UPDATE_REPO").unwrap_or_else(|_| DEFAULT_REPO.to_string())
}

/// The release file `name`; None when the release has none.
async fn release_file(name: &str) -> Result<Option<Vec<u8>>, String> {
    let web = web_base();
    let client = reqwest::Client::builder()
        .user_agent(concat!("GAZE-Watchdog/", env!("CARGO_PKG_VERSION")))
        .https_only(web.starts_with("https:"))
        .connect_timeout(Duration::from_secs(30))
        .timeout(Duration::from_secs(300))
        .build()
        .map_err(|e| e.to_string())?;
    let r = client.get(format!("{web}/{}/releases/latest/download/{name}", repo())).send().await.map_err(|e| format!("can't reach GitHub: {e}"))?;
    if r.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    let b = r.error_for_status().map_err(|e| e.to_string())?.bytes().await.map_err(|e| e.to_string())?;
    Ok(Some(b.to_vec()))
}

/// The version of the watchdog in the newest release (a small file next to
/// the program; the GAZE version of the release says nothing about it).
async fn latest_version() -> Result<String, String> {
    let t = release_file(VERSION_ASSET).await?.ok_or("the newest release doesn't say which watchdog it has")?;
    let v = String::from_utf8_lossy(&t).trim().trim_start_matches('v').to_string();
    parse_version(&v).map(|_| v).ok_or_else(|| "the newest release's watchdog version isn't readable".to_string())
}

fn is_newer(v: &str) -> bool {
    matches!((parse_version(v), parse_version(VERSION)), (Some(l), Some(c)) if l > c)
}

/// What looking for an update found: the newest version and, when asked for and newer, its program next to this one.
struct Found {
    latest: Result<String, String>,
    new: Option<Result<PathBuf, String>>,
}

/// Look for an update, and download it too (`fetch`). Beside the watching, which goes on meanwhile.
async fn look_for_update(fetch: bool) -> Found {
    let latest = latest_version().await;
    let new = match &latest {
        Ok(v) if fetch && is_newer(v) => Some(download(v).await),
        _ => None,
    };
    Found { latest, new }
}

/// Download the new watchdog next to this one, check it and see that it runs.
async fn download(latest: &str) -> Result<PathBuf, String> {
    if !cfg!(all(windows, target_arch = "x86_64")) {
        return Err("Updates of the watchdog are for Windows".into());
    }
    let sums = release_file(&format!("{ASSET}.sha256")).await?.ok_or_else(|| format!("no checksum for {latest}"))?;
    // Signed by GAZE's release key, when this watchdog was built with one.
    if signing::required() {
        signing::check(&sums, release_file(&format!("{ASSET}.sha256.sig")).await?.as_deref())?;
    }
    let bytes = release_file(ASSET).await?.ok_or_else(|| format!("no watchdog in release {latest}"))?;
    use sha2::Digest;
    let got: String = sha2::Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    if Some(got) != String::from_utf8_lossy(&sums).split_whitespace().next().map(str::to_lowercase) {
        return Err("the download doesn't match its checksum: nothing was changed".into());
    }
    let new = std::env::current_exe().map_err(|e| e.to_string())?.with_file_name("GAZE-Watchdog.new.exe");
    std::fs::write(&new, &bytes).map_err(|e| e.to_string())?;
    // One that doesn't start here would leave GAZE unwatched.
    let said = tokio::time::timeout(Duration::from_secs(30), tokio::process::Command::new(&new).arg("--version").kill_on_drop(true).output()).await;
    match said {
        Ok(Ok(o)) if String::from_utf8_lossy(&o.stdout).trim() == latest => Ok(new),
        other => {
            let _ = std::fs::remove_file(&new);
            Err(match other {
                Ok(Err(e)) => format!("version {latest} doesn't start on this computer ({e}): nothing was changed"),
                _ => format!("version {latest} doesn't start on this computer: nothing was changed"),
            })
        }
    }
}

/// Put the new watchdog in this one's place and have it started; this one then ends.
fn swap_in(data: &Path, new: &Path) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    // The running program is renamed aside (allowed on Windows), the new one takes its name.
    let old = exe.with_file_name("GAZE-Watchdog.old.exe");
    let _ = std::fs::remove_file(&old);
    std::fs::rename(&exe, &old).map_err(|e| format!("couldn't move the running watchdog aside: {e}"))?;
    if let Err(e) = std::fs::rename(new, &exe) {
        let _ = std::fs::rename(&old, &exe);
        return Err(format!("couldn't put the new watchdog in place: {e}"));
    }
    log(data, "updated: starting the new version");
    // (A service: Windows starts it again, `win::service_main`.)
    if !IS_SERVICE.load(Ordering::SeqCst) {
        let mut cmd = std::process::Command::new(&exe);
        cmd.arg("--run").arg("--data").arg(data).args(["--wait-pid", &std::process::id().to_string()]);
        detached(&mut cmd).spawn().map_err(|e| format!("couldn't start the new watchdog: {e}"))?;
    }
    Ok(())
}

// ----------------------------------------------------------------- the run

/// Only one watchdog (and one icon) at a time: whoever runs holds `file` until it has ended, however it ends (Windows
/// lets go of it then). Waits up to `wait` for one that is just closing.
fn take_lock(file: &Path, wait: Duration) -> Option<std::fs::File> {
    let _ = file.parent().map(std::fs::create_dir_all);
    let began = Instant::now();
    loop {
        if let Ok(f) = std::fs::File::options().create(true).truncate(false).write(true).open(file)
            && !matches!(f.try_lock(), Err(std::fs::TryLockError::WouldBlock))
        {
            return Some(f);
        }
        if began.elapsed() >= wait {
            return None;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn quit_marker(data: &Path) -> PathBuf {
    dir_of(data).join("gaze-quit")
}

/// Command files GAZE leaves in `commands/`: one word each.
fn take_commands(data: &Path) -> Vec<String> {
    let dir = dir_of(data).join("commands");
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&dir) {
        let mut files: Vec<_> = rd.flatten().map(|e| e.path()).collect();
        files.sort();
        for p in files {
            if let Ok(t) = std::fs::read_to_string(&p) {
                out.push(t.trim().to_string());
            }
            let _ = std::fs::remove_file(&p);
        }
    }
    out
}

/// Wait for `f`, and go on saying that the watchdog is there: GAZE takes one it hasn't heard of for 20 seconds for gone.
async fn beating<F: Future>(data: &Path, st: &mut Status, f: F) -> F::Output {
    tokio::pin!(f);
    loop {
        tokio::select! {
            r = &mut f => return r,
            _ = tokio::time::sleep(Duration::from_secs(3)) => {
                st.updated = now_ms();
                write_status(data, st);
            }
        }
    }
}

/// The last thing it writes: that it is gone.
fn say_stopped(data: &Path, st: &mut Status, why: &str) {
    log(data, why);
    st.state = "stopped".into();
    st.message = "The watchdog was stopped".into();
    st.updated = 0;
    write_status(data, st);
}

/// Watch GAZE until it is stopped. True: an update took its place (a service is then to be started again).
async fn run(data: PathBuf, wait: Duration) -> bool {
    let Some(_lock) = take_lock(&dir_of(&data).join("watchdog.lock"), wait) else {
        log(&data, "another watchdog is running: this one ends");
        return false;
    };
    let started = now_ms();
    log(&data, &format!("watchdog {VERSION} started"));
    // A new run: what was quit, stopped or asked for before doesn't count.
    let _ = std::fs::remove_file(quit_marker(&data));
    let _ = std::fs::remove_file(dir_of(&data).join(ON_PURPOSE));
    take_commands(&data);
    let saved = || std::fs::metadata(dir_of(&data).join("settings.toml")).and_then(|m| m.modified()).ok();
    let mut settings_mtime = saved();
    let mut settings = load_settings(&data);
    let mut mon = Monitor { state: "starting".into(), message: "Looking at GAZE".into(), ..Default::default() };
    let mut st = Status { state: mon.state.clone(), message: mon.message.clone(), version: VERSION.into(), pid: std::process::id(), started, ..Default::default() };
    let (mut last_check, mut last_status, mut last_update): (Option<Instant>, Option<Instant>, Option<Instant>) = (None, None, None);
    let over = |t: Option<Instant>, secs: u64| t.is_none_or(|t| t.elapsed() >= Duration::from_secs(secs));
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut force: Option<String> = None;
    // Looking for an update, and whether one was asked for (or is installed by itself).
    let (mut looking, mut install): (Option<tokio::task::JoinHandle<Found>>, bool) = (None, false);
    // Was its program found at the last look?
    let mut seen = false;
    // When GAZE last answered.
    let mut well: Option<i64> = None;
    loop {
        tick.tick().await;
        if STOP.load(Ordering::SeqCst) {
            say_stopped(&data, &mut st, "stopped by Windows");
            return false;
        }
        // New settings from GAZE.
        let m = saved();
        if m != settings_mtime {
            settings_mtime = m;
            match read_settings(&data) {
                Some(s) => {
                    settings = s;
                    log(&data, "settings changed");
                }
                None => log(&data, "settings.toml can't be read: the settings stay as they were"),
            }
        }
        for c in take_commands(&data) {
            match c.as_str() {
                "restart-gaze" => force = Some("restart asked for in GAZE".into()),
                "check-update" => last_update = None,
                "toggle" => toggle_enabled(&data),
                "update" => (last_update, install) = (None, true),
                "stop" => {
                    say_stopped(&data, &mut st, "stopped on request");
                    return false;
                }
                _ => {}
            }
        }
        // Updates: looked for now and then; installed when asked, or by itself if chosen.
        if looking.is_none() && over(last_update, settings.update_check_hours * 3600) {
            last_update = Some(Instant::now());
            install |= settings.auto_update;
            looking = Some(tokio::spawn(look_for_update(install)));
        }
        if let Some(l) = looking.take_if(|l| l.is_finished()) {
            install = false;
            let found = l.await.unwrap_or_else(|e| Found { latest: Err(e.to_string()), new: None });
            st.update_checked = Some(now_ms());
            st.update_error = None;
            match found.latest {
                Ok(v) => {
                    st.update_available = is_newer(&v);
                    st.latest = Some(v);
                }
                Err(e) => st.update_error = Some(e),
            }
            match found.new.map(|new| new.and_then(|new| swap_in(&data, &new))) {
                Some(Ok(())) => return true,
                Some(Err(e)) => {
                    log(&data, &format!("update failed: {e}"));
                    st.update_error = Some(e);
                }
                None => {}
            }
        }
        let due = over(last_check, settings.check_interval_s) || force.is_some();
        if due {
            last_check = Some(Instant::now());
            let pids = gaze_pids(&settings);
            let found = !pids.is_empty();
            // (Asked also when its program isn't found: a GAZE that answers runs, wherever it was opened from.)
            let asked = beating(&data, &mut st, check(&settings.check_url, Duration::from_secs(settings.timeout_s))).await;
            let running = found || asked.as_ref().is_ok_and(|a| a.gaze);
            if running != st.gaze_running || found != seen {
                log(
                    &data,
                    &format!(
                        "GAZE {}",
                        match (running, found) {
                            (true, true) => "is running",
                            (true, false) => "answers, but its program isn't found: it was opened from somewhere else than these settings say",
                            _ => "isn't running",
                        }
                    ),
                );
            }
            (st.gaze_running, seen) = (running, found);
            st.gaze_pid = pids.first().map(|p| p.as_u32());
            let answered = running && asked.is_ok();
            if running {
                match asked {
                    Ok(a) => st.last_check_ms = Some(a.ms),
                    Err(e) if mon.fails == 0 => log(&data, &format!("check failed: {e}")),
                    Err(_) => {}
                }
                st.last_check_ok = Some(answered);
                st.last_check_at = Some(now_ms());
                // GAZE is back: a quit marker from before no longer counts.
                let _ = std::fs::remove_file(quit_marker(&data));
            }
            if answered {
                well = Some(now_ms());
                let mut h = read_history(&data);
                if let Some(o) = h.first_mut().filter(|o| o.back.is_none()) {
                    o.back = well;
                    write_history(&data, &h);
                }
            }
            let (asked_for, closed) = (force.is_some(), quit_marker(&data).exists());
            let action = match force.take() {
                Some(why) if running => Action::Restart(why),
                Some(why) => Action::Start(why),
                None => match mon.look(&settings, running, answered, closed, Instant::now()) {
                    Action::Nothing if answered && settings.enabled => {
                        let r = read_recording(&data).unwrap_or_default();
                        mon.look_at_recording(&settings, r.records, r.nothing_for, Instant::now())
                    }
                    a => a,
                },
            };
            if let Action::Start(why) | Action::Restart(why) = action {
                let opened =
                    Opened { at: now_ms(), why: why.clone(), well_until: well, expected: asked_for || closed || well.is_none(), log: gaze_log(&data), ..Default::default() };
                log(&data, &format!("{} GAZE: {why}", if running { "restarting" } else { "starting" }));
                (mon.state, mon.message) = ("starting".into(), format!("Opening GAZE: {why}"));
                (st.state, st.message) = (mon.state.clone(), mon.message.clone());
                let (d, s) = (data.clone(), settings.clone());
                let done = tokio::task::spawn_blocking(move || {
                    if running {
                        stop_gaze(&d, &s)?;
                    }
                    start_gaze(&d, &s)
                });
                match beating(&data, &mut st, done).await.unwrap_or_else(|e| Err(e.to_string())) {
                    Ok(()) => {
                        mon.started(&settings, Instant::now());
                        let mut h = read_history(&data);
                        h.insert(0, opened);
                        write_history(&data, &h);
                        st.restarts_total += 1;
                        st.last_restart_at = Some(now_ms());
                        st.last_restart_reason = why;
                        mon.message = "GAZE was started: waiting for it to answer".into();
                    }
                    Err(e) => {
                        log(&data, &format!("could not start GAZE: {e}"));
                        // Tried again at the next look (counts toward the limit).
                        mon.restarts.push_back(Instant::now());
                        (mon.state, mon.message) = ("waiting".into(), e);
                    }
                }
            }
            st.startup = startup_state().into();
            st.launch = if use_service(&settings) { "service".into() } else { "program".into() };
        }
        if due || over(last_status, 3) {
            last_status = Some(Instant::now());
            st.updated = now_ms();
            (st.state, st.message) = if install && st.update_available { ("updating".into(), "Updating the watchdog".into()) } else { (mon.state.clone(), mon.message.clone()) };
            st.consecutive_failures = mon.fails;
            st.restarts_recent = mon.recent(&settings, Instant::now());
            write_status(&data, &st);
        }
    }
}

fn arg_value(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

/// The watchdog itself, on its own runtime.
fn watch(data: PathBuf, wait: Duration) -> bool {
    tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("runtime").block_on(run(data, wait))
}

/// Its icon next to the clock. `companion`: the watchdog itself is the Windows service.
fn icon(data: PathBuf, companion: bool, wait: Duration) {
    // (A second icon isn't shown. Noted in the user's own temporary folder: GAZE's may be locked.)
    let own = data.to_string_lossy().bytes().fold(0u64, |h, b| h.wrapping_mul(31).wrapping_add(b.to_ascii_lowercase().into()));
    if let Some(_lock) = take_lock(&std::env::temp_dir().join(format!("gaze-watchdog-icon-{own:x}.lock")), wait) {
        win::tray_run(win::TrayCfg { data, companion, command: send_command, toggle_pause: toggle_enabled, exit: stop_on_purpose, gaze_url });
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |a: &str| args.iter().any(|x| x == a);
    // HTTPS (update checks) uses rustls with the ring crypto backend.
    let _ = rustls::crypto::ring::default_provider().install_default();
    let data = arg_value(&args, "--data")
        .map_or_else(|| std::env::current_exe().ok().and_then(|e| e.parent().and_then(|p| p.parent()).map(Path::to_path_buf)).unwrap_or_default(), PathBuf::from);
    let user = arg_value(&args, "--user").filter(|u| as_user::is_person(u));
    let said = |r: Result<String, String>| {
        println!("{}", r.as_ref().unwrap_or_else(|e| e));
        std::process::exit(r.is_err().into());
    };
    if has("--version") {
        println!("{VERSION}");
    } else if has("--install") {
        said(install_startup(&arg_value(&args, "--mode").unwrap_or_else(|| "login".into()), &data));
    } else if has("--uninstall") {
        said(uninstall_startup(&data).map(|()| "The watchdog no longer starts with Windows".into()));
    } else if has("--status") {
        println!("{}", std::fs::read_to_string(dir_of(&data).join("status.json")).unwrap_or_else(|_| "{}".into()));
    } else if has("--install-service") {
        // (Run as administrator by --install.)
        said(std::env::current_exe().map_err(|e| e.to_string()).and_then(|exe| install_service(&exe, &data, user)).map(|()| String::new()));
    } else if has("--uninstall-service") {
        said(no_service(&data).map(|()| String::new()));
    } else if has("--service") {
        // Started by the Windows service manager.
        IS_SERVICE.store(true, Ordering::SeqCst);
        let _ = USER.set(user);
        if !win::run_service(move || settle(&data) || watch(data.clone(), Duration::from_secs(20)), || STOP.store(true, Ordering::SeqCst)) {
            println!("This is started by the Windows service manager. Use --run to run the watchdog by hand.");
        }
    } else if has("--tray") || (win::service_pid(win::SERVICE).is_some() && !has("--no-tray") && !has("--wait-pid")) {
        // (Also one that was set to start at sign-in before it became a service.)
        icon(data, true, Duration::ZERO);
    } else {
        // (Started by an update: the version before is just closing.)
        let wait = if has("--wait-pid") { Duration::from_secs(20) } else { Duration::ZERO };
        if !wait.is_zero() {
            std::thread::sleep(Duration::from_secs(2));
        }
        // Run by hand or at sign-in: the watchdog has its own icon.
        if cfg!(windows) && !has("--no-tray") {
            let d = data.clone();
            std::thread::spawn(move || icon(d, false, wait));
        }
        watch(data, wait);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s() -> Settings {
        Settings { restart_delay_s: 0, failures_before_restart: 3, startup_grace_s: 30, max_restarts: 3, within_minutes: 10, cooldown_minutes: 5, ..Default::default() }
    }

    #[test]
    fn a_stalled_gaze_is_restarted_after_enough_failed_checks() {
        let (cfg, mut m, t0) = (s(), Monitor::default(), Instant::now());
        assert_eq!(m.look(&cfg, true, true, false, t0), Action::Nothing);
        assert_eq!(m.look(&cfg, true, false, false, t0), Action::Nothing);
        assert_eq!(m.look(&cfg, true, false, false, t0), Action::Nothing);
        assert!(matches!(m.look(&cfg, true, false, false, t0), Action::Restart(_)));
        // An answer clears the count.
        let mut m = Monitor::default();
        m.look(&cfg, true, false, false, t0);
        m.look(&cfg, true, true, false, t0);
        assert_eq!(m.fails, 0);
    }

    #[test]
    fn a_gaze_that_was_just_started_may_be_silent() {
        let (cfg, mut m, t0) = (s(), Monitor::default(), Instant::now());
        m.started(&cfg, t0);
        for i in 0..10 {
            assert_eq!(m.look(&cfg, true, false, false, t0 + Duration::from_secs(i)), Action::Nothing);
        }
        // After the grace time the failures count.
        let late = t0 + Duration::from_secs(31);
        m.look(&cfg, true, false, false, late);
        m.look(&cfg, true, false, false, late);
        assert!(matches!(m.look(&cfg, true, false, false, late), Action::Restart(_)));
    }

    #[test]
    fn a_gaze_that_is_gone_is_started_after_the_delay_also_when_quit_on_purpose() {
        let mut cfg = s();
        cfg.restart_delay_s = 10;
        let (mut m, t0) = (Monitor::default(), Instant::now());
        assert_eq!(m.look(&cfg, false, false, false, t0), Action::Nothing);
        assert_eq!(m.look(&cfg, false, false, false, t0 + Duration::from_secs(5)), Action::Nothing);
        assert!(matches!(m.look(&cfg, false, false, false, t0 + Duration::from_secs(11)), Action::Start(_)));
        // Closed on purpose (Quit): opened again like any other stop …
        let mut m = Monitor::default();
        cfg.restart_delay_s = 0;
        assert!(matches!(m.look(&cfg, false, false, true, t0 + Duration::from_secs(60)), Action::Start(_)));
        // … unless it's asked to leave GAZE closed.
        let mut m = Monitor::default();
        cfg.leave_closed_on_quit = true;
        assert_eq!(m.look(&cfg, false, false, true, t0 + Duration::from_secs(60)), Action::Nothing);
        assert_eq!(m.state, "stopped");
    }

    #[test]
    fn too_many_restarts_make_it_wait() {
        let (cfg, mut m, t0) = (s(), Monitor::default(), Instant::now());
        for i in 0..3 {
            assert!(matches!(m.look(&cfg, false, false, false, t0 + Duration::from_secs(i)), Action::Start(_)));
            m.started(&cfg, t0 + Duration::from_secs(i));
        }
        assert_eq!(m.look(&cfg, false, false, false, t0 + Duration::from_secs(4)), Action::Nothing);
        assert_eq!(m.state, "cooldown");
        // After the cooldown it tries again.
        assert!(matches!(m.look(&cfg, false, false, false, t0 + Duration::from_secs(5 * 60 + 10)), Action::Start(_)));
    }

    #[test]
    fn a_gaze_that_comes_back_by_itself_is_watched_and_a_silent_one_is_left_alone_longer() {
        let (mut cfg, mut m, t0) = (s(), Monitor::default(), Instant::now());
        cfg.failures_before_restart = 1;
        let mut t = t0;
        // It runs and never answers (the address is wrong, say): 5, 10, 20 … minutes between the tries, never over six hours.
        for minutes in [5, 10, 20, 40, 80, 160, 320, 360, 360] {
            for _ in 0..3 {
                assert!(matches!(m.look(&cfg, true, false, false, t), Action::Restart(_)));
                m.started(&cfg, t);
                t += Duration::from_secs(31);
            }
            assert_eq!((m.look(&cfg, true, false, false, t), m.state.as_str()), (Action::Nothing, "cooldown"));
            assert_eq!(m.cooldown_until, Some(t + Duration::from_secs(minutes * 60)));
            t += Duration::from_secs(minutes * 60);
        }
        // Well again in the meantime: watched as usual, and the waiting starts from the beginning.
        m.cooldown_until = Some(t + Duration::from_secs(600));
        m.look(&cfg, true, true, false, t);
        assert_eq!((m.state.as_str(), m.silent_rounds), ("watching", 0));
        m.look(&cfg, true, false, false, t);
        assert_eq!(m.state, "cooldown");
    }

    #[test]
    fn a_gaze_that_records_nothing_is_restarted_ever_less_often() {
        let (mut cfg, mut m, mut t) = (s(), Monitor::default(), Instant::now());
        assert_eq!(m.look_at_recording(&cfg, false, None, t), Action::Nothing);
        assert_eq!(m.look_at_recording(&cfg, false, Some(299), t), Action::Nothing);
        for minutes in [15, 30, 60, 120, 240, 360, 360] {
            assert!(matches!(m.look_at_recording(&cfg, false, Some(300), t), Action::Restart(_)));
            t += Duration::from_secs(minutes * 60);
            assert_eq!(m.look_at_recording(&cfg, false, Some(900), t - Duration::from_secs(1)), Action::Nothing);
            assert!(m.message.contains("15 minutes"), "{}", m.message);
        }
        // It records again: a next time counts from the beginning.
        m.look_at_recording(&cfg, true, None, t);
        assert!(matches!(m.look_at_recording(&cfg, false, Some(300), t), Action::Restart(_)));
        cfg.recording_minutes = 0;
        assert_eq!(Monitor::default().look_at_recording(&cfg, false, Some(9000), t), Action::Nothing, "switched off");
    }

    #[test]
    fn what_happened_is_kept_with_the_end_of_gazes_log() {
        let d = std::env::temp_dir().join(format!("gaze-wd-history-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(dir_of(&d)).unwrap();
        assert!(gaze_log(&d).is_empty() && read_history(&d).is_empty() && read_recording(&d).is_none());
        std::fs::write(d.join("nvr.log"), (0..3000).map(|n| format!("line {n}\n")).collect::<String>()).unwrap();
        let l = gaze_log(&d);
        assert_eq!((l.len(), l[0].as_str(), l[14].as_str()), (15, "line 2985", "line 2999"));
        write_history(&d, &vec![Opened { at: 5, log: l, ..Default::default() }; 40]);
        let h = read_history(&d);
        assert_eq!((h.len(), h[0].at, h[0].log.len()), (HISTORY, 5, 15));
        for (at, known) in [(now_ms(), true), (now_ms() - 61_000, false)] {
            std::fs::write(dir_of(&d).join(RECORDING), format!("{{\"at\": {at}, \"records\": false, \"nothing_for\": 400}}")).unwrap();
            assert_eq!(read_recording(&d).and_then(|r| r.nothing_for), known.then_some(400));
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn switched_off_does_nothing() {
        let mut cfg = s();
        cfg.enabled = false;
        let mut m = Monitor::default();
        assert_eq!(m.look(&cfg, false, false, false, Instant::now()), Action::Nothing);
        assert_eq!(m.state, "paused");
    }

    #[test]
    fn settings_are_kept_within_limits_and_round_trip() {
        let bad = Settings { check_interval_s: 0, timeout_s: 9999, failures_before_restart: 0, launch: "x".into(), service_name: " ".into(), ..Default::default() }.clamped();
        assert_eq!((bad.check_interval_s, bad.timeout_s, bad.failures_before_restart, bad.launch.as_str(), bad.service_name.as_str()), (2, 120, 1, "auto", "GAZE"));
        let t = toml::to_string(&Settings::default()).unwrap();
        assert_eq!(toml::from_str::<Settings>(&t).unwrap(), Settings::default());
        // A file with only some settings still works.
        assert!(toml::from_str::<Settings>("check_interval_s = 30").unwrap().enabled);
    }

    #[test]
    fn the_icon_menu_switches_watching_and_finds_gaze() {
        let d = std::env::temp_dir().join(format!("gaze-wd3-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        assert!(load_settings(&d).enabled);
        toggle_enabled(&d);
        assert!(!load_settings(&d).enabled);
        toggle_enabled(&d);
        assert!(load_settings(&d).enabled);
        // A file that can't be read is left as it is.
        std::fs::write(dir_of(&d).join("settings.toml"), "gaze_exe = ").unwrap();
        toggle_enabled(&d);
        assert!(read_settings(&d).is_none());
        assert_eq!(std::fs::read_to_string(dir_of(&d).join("settings.toml")).unwrap(), "gaze_exe = ");
        std::fs::remove_file(dir_of(&d).join("settings.toml")).unwrap();
        let mut st = load_settings(&d);
        st.check_url = "http://127.0.0.1:9123/api/auth/state".into();
        write_settings(&d, &st);
        assert_eq!(gaze_url(&d), "http://localhost:9123/");
        send_command(&d, "restart-gaze");
        assert_eq!(take_commands(&d), vec!["restart-gaze"]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn versions_compare() {
        assert!(parse_version("v1.2.0") > parse_version("1.1.9"));
        assert!(parse_version("1.1.5") == parse_version("1.1.5"));
    }

    #[tokio::test]
    async fn the_check_tells_answers_from_silence() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            let mut n = 0;
            loop {
                let (mut sock, _) = l.accept().await.unwrap();
                n += 1;
                let mut buf = [0u8; 512];
                let _ = sock.read(&mut buf).await;
                let reply: &[u8] = match n {
                    1 => b"HTTP/1.1 200 OK\r\ncontent-length: 22\r\n\r\n{\"setup_needed\":false}",
                    2 => b"HTTP/1.1 302 Found\r\nlocation: https://x/\r\ncontent-length: 0\r\n\r\n",
                    3 => b"HTTP/1.1 500 Oops\r\ncontent-length: 0\r\n\r\n",
                    _ => {
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        b""
                    }
                };
                let _ = sock.write_all(reply).await;
            }
        });
        let url = format!("http://127.0.0.1:{port}/api/auth/state");
        assert!(check(&url, Duration::from_secs(2)).await.unwrap().gaze);
        assert!(!check(&url, Duration::from_secs(2)).await.unwrap().gaze); // a redirect is an answer, but anyone's
        assert!(check(&url, Duration::from_secs(2)).await.is_err()); // a server error isn't
        assert!(check(&url, Duration::from_secs(1)).await.unwrap_err().contains("no answer")); // silence
        assert!(check("http://127.0.0.1:1/", Duration::from_secs(1)).await.is_err()); // nothing listening
    }

    #[test]
    #[cfg(unix)]
    fn it_finds_starts_and_ends_a_program() {
        let dir = std::env::temp_dir().join(format!("gaze-wd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // A stand-in for GAZE: a copy of `sleep` with its own name.
        let exe = dir.join("fakegaze");
        std::fs::copy("/bin/sleep", &exe).unwrap();
        // Some systems' `sleep` is one program that picks what to do from its
        // own name (uutils coreutils on newer Ubuntu): under another name it
        // exits at once and can't stand in for GAZE. Then there's nothing to test.
        let mut probe = std::process::Command::new(&exe).arg("5").stderr(std::process::Stdio::null()).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let alive = probe.try_wait().unwrap().is_none();
        let _ = probe.kill();
        let _ = probe.wait();
        if !alive {
            eprintln!("skipped: this system's sleep doesn't run under another name");
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        let cfg = Settings { gaze_exe: exe.to_string_lossy().to_string(), gaze_args: vec!["30".into()], launch: "program".into(), kill_timeout_s: 2, ..Default::default() };
        assert!(find_gaze(&cfg.gaze_exe).is_empty());
        start_gaze(&dir, &cfg).unwrap();
        // (A busy computer can take a moment to show the new process.)
        for _ in 0..30 {
            if find_gaze(&cfg.gaze_exe).len() == 1 {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(find_gaze(&cfg.gaze_exe).len(), 1);
        // It doesn't listen: asked first, then ended by force, and the asking is taken back.
        std::fs::create_dir_all(dir_of(&dir)).unwrap();
        let began = Instant::now();
        assert!(stop_gaze(&dir, &cfg).is_ok() && began.elapsed() >= Duration::from_secs(2));
        assert!(find_gaze(&cfg.gaze_exe).is_empty() && !dir_of(&dir).join(CLOSE).exists());
        assert!(start_gaze(&dir, &Settings { gaze_exe: String::new(), launch: "program".into(), ..Default::default() }).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn one_watchdog_at_a_time() {
        let dir = std::env::temp_dir().join(format!("gaze-wd4-{}", std::process::id()));
        let first = take_lock(&dir.join("watchdog.lock"), Duration::ZERO);
        assert!(first.is_some() && take_lock(&dir.join("watchdog.lock"), Duration::from_millis(300)).is_none());
        assert!(take_lock(&dir.join("tray.lock"), Duration::ZERO).is_some());
        drop(first);
        assert!(take_lock(&dir.join("watchdog.lock"), Duration::ZERO).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn what_was_asked_before_it_started_does_not_count() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let dir = std::env::temp_dir().join(format!("gaze-wd5-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        write_settings(&dir, &Settings { enabled: false, launch: "program".into(), check_url: "http://127.0.0.1:1/".into(), ..Default::default() });
        stop_on_purpose(&dir);
        let it = tokio::spawn(run(dir.clone(), Duration::ZERO));
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(!it.is_finished(), "a stop from before ended it");
        assert!(!dir_of(&dir).join(ON_PURPOSE).exists());
        let status = || std::fs::read_to_string(dir_of(&dir).join("status.json")).unwrap();
        assert!(status().contains("\"paused\""));
        // Stopped by you: GAZE is told, so it doesn't start it again.
        stop_on_purpose(&dir);
        assert!(!tokio::time::timeout(Duration::from_secs(10), it).await.unwrap().unwrap());
        assert!(status().contains("\"updated\": 0") && dir_of(&dir).join(ON_PURPOSE).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_folder_that_ends_in_a_backslash_keeps_its_quotes() {
        assert_eq!(command_line(Path::new("w.exe"), "--run", Path::new("D:\\")), r#""w.exe" --run --data "D:\\""#);
        assert_eq!(command_line(Path::new("w.exe"), "--run", Path::new(r"D:\a b")), r#""w.exe" --run --data "D:\a b""#);
    }

    #[test]
    fn status_and_commands_go_through_files() {
        let dir = std::env::temp_dir().join(format!("gaze-wd2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        write_status(&dir, &Status { version: "1".into(), state: "watching".into(), ..Default::default() });
        let t = std::fs::read_to_string(dir.join("watchdog").join("status.json")).unwrap();
        assert!(t.contains("\"watching\""));
        let c = dir.join("watchdog").join("commands");
        std::fs::create_dir_all(&c).unwrap();
        std::fs::write(c.join("0001"), "restart-gaze\n").unwrap();
        std::fs::write(c.join("0002"), "check-update").unwrap();
        assert_eq!(take_commands(&dir), vec!["restart-gaze", "check-update"]);
        assert!(take_commands(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
