//! The optional GAZE Watchdog (`GAZE-Watchdog.exe`, its own program):
//! installed, set up, watched and updated from Settings → Watchdog.
//!
//! GAZE and the watchdog only talk through files in `<data>/watchdog/`:
//! GAZE writes `settings.toml` and one-word command files in `commands/`;
//! the watchdog writes `status.json` and `watchdog.log`, and its program
//! lives there too. GAZE leaves a `gaze-quit` marker when it's closed on
//! purpose, so the watchdog doesn't open it again against your wish.

use crate::manager::Manager;
use crate::sync::MutexExt;
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

const ASSET: &str = "GAZE-Watchdog.exe";

#[path = "watchdog/settings.rs"]
mod settings;
use settings::Settings;

pub fn dir(data: &Path) -> PathBuf {
    data.join("watchdog")
}

pub fn exe_path(data: &Path) -> PathBuf {
    dir(data).join(ASSET)
}

/// GAZE was closed on purpose (Quit): the watchdog leaves it closed.
pub fn mark_quit(data: &Path) {
    if exe_path(data).exists() {
        let _ = std::fs::create_dir_all(dir(data));
        let _ = std::fs::write(dir(data).join("gaze-quit"), crate::clock::Local::now().to_rfc3339());
    }
}

/// GAZE started: no longer "quit", nor asked to close.
pub fn clear_quit(data: &Path) {
    let _ = std::fs::remove_file(dir(data).join("gaze-quit"));
    let _ = std::fs::remove_file(dir(data).join(CLOSE));
}

/// The watchdog leaves this when GAZE is to close: then the recordings are finished first, which ending it by force doesn't do.
const CLOSE: &str = "close-gaze";

pub async fn close_when_asked(mgr: Arc<Manager>) {
    let ask = dir(&mgr.data_dir).join(CLOSE);
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    loop {
        tick.tick().await;
        if tokio::fs::remove_file(&ask).await.is_ok() {
            tracing::info!("the watchdog restarts GAZE: GAZE closes");
            crate::quit_now(&mgr.data_dir);
            return std::future::pending().await;
        }
    }
}

pub fn installed(data: &Path) -> bool {
    exe_path(data).exists()
}

fn status(data: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(dir(data).join("status.json")).ok()?).ok()
}

/// A time the watchdog opened GAZE (`history.json`, the newest first; written by `watchdog/main.rs`).
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Opened {
    at: i64,
    pub why: String,
    well_until: Option<i64>,
    back: Option<i64>,
    expected: bool,
    log: Vec<String>,
}

impl Opened {
    fn when(ms: i64) -> crate::clock::DateTime<crate::clock::Local> {
        crate::clock::DateTime::from_timestamp_millis(ms).unwrap_or_else(crate::clock::Utc::now).with_timezone(&crate::clock::Local)
    }

    pub fn opened(&self) -> crate::clock::DateTime<crate::clock::Local> {
        Self::when(self.at)
    }
}

fn history(data: &Path) -> Vec<Opened> {
    std::fs::read(dir(data).join("history.json")).ok().and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or_default()
}

/// The last time the watchdog had to open GAZE again, for Home Assistant.
pub fn last_rescue(data: &Path) -> Option<Opened> {
    history(data).into_iter().find(|o| !o.expected)
}

/// What to tell you of the times the watchdog had to open GAZE again since `told`, and the newest of them. (Once GAZE is
/// back; what is older than a day is no news.)
fn news(h: &[Opened], told: i64, now: i64) -> Option<(crate::notify::Message<'static>, i64)> {
    let day = now - 86_400_000;
    let real = |o: &&Opened| !o.expected && o.at > day;
    let last = h.iter().filter(real).find(|o| o.at > told && o.back.is_some())?;
    let clock = |ms: i64| crate::notify::clock(Opened::when(ms));
    let gone = last.well_until.map_or(String::new(), |t| format!("GAZE was last well at {}. ", clock(t)));
    let times = h.iter().filter(real).count();
    let often = if times > 1 { format!(" That is {times} times in the last day.") } else { String::new() };
    let body = format!("{gone}{}, so the watchdog opened it again; it is back since {}.{often} Settings → Watchdog shows more.", last.why, clock(last.back?));
    Some((crate::notify::Message { priority: 4, ..crate::notify::Message::new("The watchdog had to restart GAZE".into(), body, "warning") }, last.at))
}

/// Tell you, once.
async fn tell_news(mgr: &Manager) {
    let file = dir(&mgr.data_dir).join("told");
    let told = std::fs::read_to_string(&file).ok().and_then(|t| t.trim().parse().ok()).unwrap_or(0);
    let Some((m, at)) = news(&history(&mgr.data_dir), told, crate::clock::Utc::now().timestamp_millis()) else { return };
    // (Noted first: one that can't be noted would be told every few seconds.)
    if std::fs::write(&file, at.to_string()).is_ok() {
        crate::notify::warn_about(mgr, "", "#settings/watchdog", m).await;
    }
}

/// Is anything being recorded? For the watchdog, every few seconds (`recording.json`).
#[derive(Default)]
struct Recording {
    /// Each camera that should be recorded, and can be: its seconds recorded so far.
    was: std::collections::HashMap<String, f64>,
    /// Since when none of them gets on.
    still: Option<std::time::Instant>,
}

impl Recording {
    /// One look at the cameras: does any get on, and for how long has none?
    fn look(&mut self, is: std::collections::HashMap<String, f64>, now: std::time::Instant) -> (bool, Option<u64>) {
        let gets_on = is.iter().any(|(id, t)| self.was.get(id).is_some_and(|w| t != w));
        if gets_on || is.is_empty() {
            self.still = None;
        } else {
            self.still.get_or_insert(now);
        }
        self.was = is;
        (gets_on, self.still.map(|t| (now - t).as_secs()))
    }

    fn say(&mut self, mgr: &Manager) {
        use crate::relay::RelayState::Connected;
        let recorded = |rt: &Arc<crate::manager::CameraRuntime>| {
            let r = rt.recorder.as_ref().filter(|r| rt.cfg.enabled && rt.relay_main.status().state == Connected && { r.status().scheduled && !r.status().paused })?;
            Some((rt.cfg.id.clone(), r.recorded_total()))
        };
        let (records, nothing_for) = self.look(mgr.cameras().iter().filter_map(recorded).collect(), std::time::Instant::now());
        let v = json!({"at": crate::clock::Utc::now().timestamp_millis(), "records": records, "nothing_for": nothing_for});
        let _ = crate::sync::write_atomic(&dir(&mgr.data_dir).join("recording.json"), v.to_string().as_bytes());
    }
}

/// Is the watchdog running? (its status was written in the last 20 seconds)
fn alive(st: &Option<Value>) -> bool {
    st.as_ref().and_then(|s| s["updated"].as_i64()).is_some_and(|t| crate::clock::Utc::now().timestamp_millis() - t < 20_000)
}

/// What the watchdog checks: GAZE's own page on this computer.
fn check_url(port: u16) -> String {
    format!("http://127.0.0.1:{port}/api/auth/state")
}

/// Is `saved` no longer where GAZE is? It was moved or installed anew in another folder: the watchdog looked for a program that
/// isn't there, said that GAZE isn't running, and couldn't have started it. (A program of another name that is there was
/// chosen by hand.)
fn moved(saved: &str, now: &Path) -> bool {
    let old = Path::new(saved);
    let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().to_lowercase());
    // (After an update the running program is called GAZE.old.exe until it starts again.)
    !now.to_string_lossy().contains(".old") && !saved.eq_ignore_ascii_case(&now.to_string_lossy()) && (!old.exists() || name(old) == name(now))
}

/// Keep what the watchdog goes by up to date: the address it checks (it is another program's port when GAZE couldn't have its
/// usual one), and where GAZE's program is.
pub fn keep_settings(mgr: &Manager) {
    let data = &mgr.data_dir;
    if !installed(data) {
        return;
    }
    let was = read_settings(data, mgr);
    let mut s = was.clone();
    if s.auto_url {
        s.check_url = check_url(crate::launch::own_port(&mgr.config().server.listen));
    }
    if let Ok(exe) = std::env::current_exe()
        && moved(&s.gaze_exe, &exe)
    {
        tracing::info!("watchdog: GAZE is at {} now (it looked for it at {})", exe.display(), s.gaze_exe);
        s.gaze_exe = exe.to_string_lossy().into();
    }
    if s != was
        && let Err(e) = write_settings(data, &s)
    {
        tracing::warn!("watchdog: its settings can't be saved: {e:#}");
    }
}

/// Settings for a new install.
fn defaults(mgr: &Manager) -> Settings {
    let text = |p: &Path| p.to_string_lossy().to_string();
    let cwd = std::env::current_dir().unwrap_or_default();
    Settings {
        gaze_exe: text(&std::env::current_exe().unwrap_or_default()),
        gaze_args: vec![text(&mgr.cfg_path), "--dir".into(), text(&cwd)],
        check_url: check_url(crate::launch::own_port(&mgr.config().server.listen)),
        ..Default::default()
    }
}

/// `over` put over `base`, setting by setting (what isn't one is left out).
fn merged(base: &Settings, over: &Value) -> Result<Settings> {
    let mut v = serde_json::to_value(base)?;
    let (Some(m), Some(o)) = (v.as_object_mut(), over.as_object()) else { bail!("settings expected") };
    m.extend(o.iter().map(|(k, x)| (k.clone(), x.clone())));
    Ok(serde_json::from_value::<Settings>(v).context("a setting has the wrong kind of value")?.clamped())
}

/// The saved settings, and the defaults for what they don't say.
fn read_settings(data: &Path, mgr: &Manager) -> Settings {
    let base = defaults(mgr);
    let saved = std::fs::read_to_string(dir(data).join("settings.toml")).ok().and_then(|t| toml::from_str::<Value>(&t).ok());
    saved.and_then(|v| merged(&base, &v).ok()).unwrap_or(base)
}

fn write_settings(data: &Path, s: &Settings) -> Result<()> {
    std::fs::create_dir_all(dir(data))?;
    crate::sync::write_atomic(&dir(data).join("settings.toml"), toml::to_string_pretty(s)?.as_bytes())?;
    Ok(())
}

/// Save settings from the browser.
pub fn save_settings(data: &Path, mgr: &Manager, input: &Value) -> Result<()> {
    write_settings(data, &checked(&read_settings(data, mgr), &defaults(mgr), input)?)
}

/// `now` with the browser's changes, if they may be made there. What the watchdog starts isn't up to a browser: whoever got
/// hold of an administrator's sign-in could have it run any program on this computer. It is this GAZE, or what
/// `settings.toml` says.
fn checked(now: &Settings, this: &Settings, input: &Value) -> Result<Settings> {
    let new = merged(now, input)?;
    if (new.gaze_exe != now.gaze_exe && new.gaze_exe != this.gaze_exe) || (new.gaze_args != now.gaze_args && new.gaze_args != this.gaze_args) {
        bail!("another program than this GAZE can only be set in the watchdog's settings.toml, on the computer itself");
    }
    if new.service_name != now.service_name && new.service_name != this.service_name {
        bail!("another service than GAZE's can only be set in the watchdog's settings.toml, on the computer itself");
    }
    // (With an address that can't answer, it would restart GAZE again and again.)
    if !reqwest::Url::parse(&new.check_url).is_ok_and(|u| ["http", "https"].contains(&u.scheme()) && u.has_host()) {
        bail!("the address checked must be a web address, such as {}", this.check_url);
    }
    Ok(new)
}

/// A command for the watchdog (`restart-gaze`, `check-update`, `update`, `stop`).
pub fn command(data: &Path, cmd: &str) -> Result<()> {
    if !["restart-gaze", "check-update", "update", "stop"].contains(&cmd) {
        bail!("unknown command");
    }
    let d = dir(data).join("commands");
    std::fs::create_dir_all(&d)?;
    std::fs::write(d.join(format!("{}-{cmd}", crate::clock::Local::now().format("%Y%m%d%H%M%S%3f"))), cmd)?;
    // Stopped by you: GAZE doesn't start it again by itself (until you start it).
    if cmd == "stop" {
        let _ = std::fs::write(dir(data).join("stopped-on-purpose"), crate::clock::Local::now().to_rfc3339());
        tracing::info!("watchdog: stopped on request (GAZE won't start it again until you do)");
    }
    Ok(())
}

/// The last lines of the watchdog's log (of its last 32 KB: the page asks every few seconds).
fn log_tail(data: &Path, lines: usize) -> Vec<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut t = Vec::new();
    if let Ok(mut f) = std::fs::File::open(dir(data).join("watchdog.log")) {
        let from = f.metadata().map_or(0, |m| m.len().saturating_sub(32_768));
        let _ = f.seek(SeekFrom::Start(from)).and_then(|_| f.read_to_end(&mut t));
    }
    let t = String::from_utf8_lossy(&t);
    let all: Vec<&str> = t.lines().collect();
    all[all.len().saturating_sub(lines)..].iter().map(|s| s.to_string()).collect()
}

/// Ask a running watchdog to stop, and wait until it has (at most half a minute).
async fn stop_and_wait(data: &Path) {
    if !alive(&status(data)) {
        return;
    }
    let _ = command(data, "stop");
    for _ in 0..60 {
        tokio::time::sleep(Duration::from_millis(500)).await;
        if !alive(&status(data)) {
            // (It writes that it is gone just before it is.)
            return tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }
}

/// "Don't ask me again": the page stops offering to install the watchdog.
pub fn dont_ask(data: &Path) {
    let _ = std::fs::write(data.join("watchdog-dont-ask"), crate::clock::Local::now().to_rfc3339());
    tracing::info!("watchdog: the offer to install it won't be shown again (Settings → Watchdog still installs it)");
}

/// What GAZE knows about keeping the watchdog running, for the title bar and the log.
#[derive(Default)]
struct Auto {
    /// When the watchdog was last seen running, and when it was first noticed missing.
    down_since: Option<std::time::Instant>,
    /// Attempts to start it since it went down, the last one, and why it failed.
    attempts: u32,
    last_try: Option<std::time::Instant>,
    error: Option<String>,
}
static AUTO: std::sync::Mutex<Auto> = std::sync::Mutex::new(Auto { down_since: None, attempts: 0, last_try: None, error: None });

/// For the title bar: is the watchdog installed, and running? (read from its status file at most every 2 s)
pub fn summary(data: &Path) -> Value {
    static CACHE: std::sync::Mutex<Option<(std::time::Instant, Value)>> = std::sync::Mutex::new(None);
    if let Some((at, v)) = CACHE.locked().as_ref()
        && at.elapsed() < Duration::from_secs(2)
    {
        return v.clone();
    }
    let on_purpose = dir(data).join("stopped-on-purpose").exists();
    let installed = installed(data);
    let ask_install = !installed && !data.join("watchdog-dont-ask").exists();
    let st = status(data);
    let running = installed && alive(&st);
    let a = AUTO.locked();
    let v = json!({
        "installed": installed,
        // The page offers to install it (a box with Install / No, and "don't ask me again").
        "ask_install": ask_install,
        "running": running,
        // Its own state (watching, starting …): the title bar shows it like the Watchdog page does.
        "status": st,
        "stopped_on_purpose": on_purpose,
        "down_seconds": (!running).then(|| a.down_since.map(|t| t.elapsed().as_secs())).flatten(),
        "attempts": a.attempts,
        "error": a.error,
    });
    drop(a);
    *CACHE.locked() = Some((std::time::Instant::now(), v.clone()));
    v
}

/// Everything Settings → Watchdog shows.
pub fn overview(data: &Path, mgr: &Manager) -> Value {
    let st = status(data);
    let mut settings = read_settings(data, mgr);
    // (What a new install would use, for the "reset" button.)
    let defaults = defaults(mgr);
    if !installed(data) {
        settings = defaults.clone();
    }
    json!({
        "installed": installed(data),
        "running": alive(&st),
        "exe": exe_path(data),
        "status": st,
        "settings": settings,
        "defaults": defaults,
        "gaze_version": env!("CARGO_PKG_VERSION"),
        "log": log_tail(data, 80),
        "history": history(data),
    })
}

fn client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .user_agent(concat!("GAZE-updater/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(30))
        .timeout(Duration::from_secs(300))
        .build()?)
}

/// The watchdog's program from the newest release, checked against its
/// checksum, put in `<data>/watchdog/`.
async fn download(data: &Path, repo: &str) -> Result<()> {
    if !cfg!(all(windows, target_arch = "x86_64")) {
        bail!("the watchdog is for Windows");
    }
    let web = std::env::var("GAZE_UPDATE_WEB").unwrap_or_else(|_| "https://github.com".into());
    let base = format!("{web}/{repo}/releases/latest/download/{ASSET}");
    let c = client()?;
    let want = crate::update::checksum(&c, &format!("{base}.sha256")).await?;
    let bytes = c.get(&base).send().await?.error_for_status().context("the newest release has no watchdog yet")?.bytes().await?;
    use sha2::Digest;
    let got: String = sha2::Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    if got != want {
        bail!("the download doesn't match its checksum: nothing was installed");
    }
    std::fs::create_dir_all(dir(data))?;
    let tmp = dir(data).join("GAZE-Watchdog.download");
    std::fs::write(&tmp, &bytes)?;
    let exe = exe_path(data);
    // A running copy is moved aside (allowed on Windows) and deleted later.
    if exe.exists() {
        let old = dir(data).join("GAZE-Watchdog.old.exe");
        let _ = std::fs::remove_file(&old);
        std::fs::rename(&exe, &old).context("the running watchdog couldn't be replaced: stop it first")?;
    }
    std::fs::rename(&tmp, &exe)?;
    Ok(())
}

/// Run the watchdog program with these arguments and read what it says. (Long enough to answer Windows, which asks for
/// administrator rights when its service is set up or removed.)
async fn run_exe(exe: &Path, args: &[&str]) -> Result<String> {
    let out = crate::ran::output(crate::load::cmd(exe).args(args).stdin(std::process::Stdio::null()), Duration::from_secs(180)).await.context("the watchdog didn't answer")?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if out.status.success() { Ok(text) } else { bail!("{}", if text.is_empty() { "it failed".to_string() } else { text }) }
}

/// Start the watchdog now (detached: it carries on when GAZE closes).
pub fn start(data: &Path) -> Result<()> {
    let _ = std::fs::remove_file(dir(data).join("stopped-on-purpose"));
    let exe = exe_path(data);
    if !exe.exists() {
        bail!("the watchdog isn't installed");
    }
    // Its own Windows service: started through Windows.
    if status(data).is_some_and(|s| s["startup"] == "service") && cfg!(windows) {
        let o = crate::ran::output_blocking(crate::load::std_cmd("sc").args(["start", "GazeWatchdog"])).context("couldn't start the service")?;
        if !o.status.success() && o.status.code() != Some(1056) {
            bail!("the watchdog service didn't start: {}", String::from_utf8_lossy(&o.stdout).trim());
        }
        return Ok(());
    }
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("--run").arg("--data").arg(data).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0000_0008 | 0x0000_0200);
    }
    cmd.spawn().context("couldn't start the watchdog")?;
    Ok(())
}

/// Download the watchdog, set it up and start it. `mode`: "login" (starts
/// when someone signs in) or "service" (starts with the computer; needs
/// administrator rights).
pub async fn install(mgr: &Manager, mode: &str) -> Result<String> {
    if !["login", "service"].contains(&mode) {
        bail!("choose how the watchdog starts");
    }
    // (A service can't set up what starts when you sign in, and its folder is locked: the watchdog is then one, too.)
    let mode = if crate::winservice::installed() { "service" } else { mode };
    let data = &mgr.data_dir;
    let repo = crate::update::repo(&mgr.config().update);
    // A running one is stopped first.
    stop_and_wait(data).await;
    download(data, &repo).await?;
    if !dir(data).join("settings.toml").exists() {
        write_settings(data, &defaults(mgr))?;
    }
    let msg = run_exe(&exe_path(data), &["--install", "--mode", mode, "--data", &data.to_string_lossy()]).await?;
    if mode == "login" {
        start(data)?;
    }
    tracing::info!("watchdog installed ({mode})");
    Ok(msg)
}

/// Take the watchdog out of Windows' start-up and stop it (its settings stay).
pub async fn uninstall(mgr: &Manager) -> Result<()> {
    let data = &mgr.data_dir;
    if exe_path(data).exists() {
        // (If Windows keeps its service, the watchdog stays: a service without its program would run whatever is put there.)
        run_exe(&exe_path(data), &["--uninstall", "--data", &data.to_string_lossy()]).await.context("the watchdog wasn't removed")?;
    }
    stop_and_wait(data).await;
    for f in ["GAZE-Watchdog.exe", "GAZE-Watchdog.old.exe", "GAZE-Watchdog.new.exe", "status.json", "recording.json", "stopped-on-purpose"] {
        let _ = std::fs::remove_file(dir(data).join(f));
    }
    let _ = std::fs::remove_dir_all(dir(data).join("commands"));
    if installed(data) {
        bail!("the watchdog no longer starts with Windows, but its program couldn't be deleted: {}", exe_path(data).display());
    }
    tracing::info!("watchdog removed");
    Ok(())
}

/// Keeps the watchdog's address for GAZE (and GAZE's program) up to date
/// when GAZE's web port changes, and tidies after an update.
pub async fn run(mgr: Arc<Manager>) {
    let mut tick = tokio::time::interval(Duration::from_secs(15));
    let mut n = 0u64;
    let mut was_running: Option<bool> = None;
    let mut recording = Recording::default();
    loop {
        tick.tick().await;
        n += 1;
        let data = &mgr.data_dir;
        if !installed(data) {
            was_running = None;
            *AUTO.locked() = Auto::default();
            continue;
        }
        recording.say(&mgr);
        tell_news(&mgr).await;
        // Is it running? Said in the log when that changes, and started again when it isn't (unless you stopped it).
        let running = alive(&status(data));
        let on_purpose = dir(data).join("stopped-on-purpose").exists();
        {
            let mut a = AUTO.locked();
            if running {
                if was_running == Some(false) {
                    tracing::info!(
                        "watchdog: running again{}",
                        if a.attempts > 0 { format!(" (after {} attempt{} to start it)", a.attempts, if a.attempts == 1 { "" } else { "s" }) } else { String::new() }
                    );
                }
                *a = Auto::default();
            } else if was_running != Some(false) || a.down_since.is_none() {
                a.down_since.get_or_insert_with(std::time::Instant::now);
                if was_running == Some(true) {
                    tracing::warn!("watchdog: it has stopped — no sign of life from it for 20 seconds{}", if on_purpose { " (stopped on request)" } else { "" });
                } else if was_running.is_none() {
                    tracing::warn!("watchdog: it isn't running{}", if on_purpose { " (stopped on request)" } else { "" });
                }
            }
        }
        was_running = Some(running);
        if !running && !on_purpose {
            // After a minute without it, and then at most every 2 minutes (three tries; then only the title bar's button).
            let try_now = {
                let a = AUTO.locked();
                a.down_since.is_some_and(|t| t.elapsed() >= Duration::from_secs(45)) && a.attempts < 3 && a.last_try.is_none_or(|t| t.elapsed() >= Duration::from_secs(120))
            };
            if try_now {
                let attempt = {
                    let mut a = AUTO.locked();
                    a.attempts += 1;
                    a.last_try = Some(std::time::Instant::now());
                    a.attempts
                };
                tracing::warn!("watchdog: not running — GAZE is starting it (attempt {attempt} of 3)");
                match start(data) {
                    Ok(()) => {
                        AUTO.locked().error = None;
                        tracing::info!("watchdog: start requested — waiting for it to report in");
                    }
                    Err(e) => {
                        AUTO.locked().error = Some(format!("{e:#}"));
                        tracing::warn!(
                            "watchdog: could not start it: {e:#}{}",
                            if attempt >= 3 { " — GAZE won't try again by itself; click the Watchdog button at the top to start it" } else { "" }
                        );
                    }
                }
            }
        }
        // Once a minute: keep its address for GAZE up to date, and tidy after an update.
        if n % 4 != 1 {
            continue;
        }
        let _ = std::fs::remove_file(dir(data).join("GAZE-Watchdog.old.exe"));
        keep_settings(&mgr);
        // GAZE is a service, so its folder is locked (`folder_lock.rs`): a watchdog that starts when you sign in can't work in it.
        if crate::winservice::installed() && status(data).is_some_and(|s| s["startup"] == "login") {
            match run_exe(&exe_path(data), &["--install", "--mode", "service", "--data", &data.to_string_lossy()]).await {
                Ok(_) => tracing::info!("the watchdog is a Windows service now, like GAZE"),
                Err(e) => tracing::warn!("the watchdog couldn't be made a Windows service, like GAZE: {e:#}"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_follows_the_web_port() {
        let url = |listen: &str| check_url(crate::launch::own_port(listen));
        assert_eq!(url("0.0.0.0:8080"), "http://127.0.0.1:8080/api/auth/state");
        assert_eq!(url("[::]:9000"), "http://127.0.0.1:9000/api/auth/state");
        assert_eq!(url("nonsense"), "http://127.0.0.1:8080/api/auth/state");
    }

    #[test]
    fn the_watchdog_learns_that_gaze_moved() {
        let d = std::env::temp_dir().join(format!("gaze-moved-{}", std::process::id()));
        std::fs::create_dir_all(d.join("new")).unwrap();
        let (old, new, mine) = (d.join("GAZE.exe"), d.join("new").join("GAZE.exe"), d.join("start-gaze.cmd"));
        [&old, &new, &mine].iter().for_each(|f| std::fs::write(f, b"x").unwrap());
        assert!(moved(&old.to_string_lossy(), &new) && moved("", &new) && moved(&d.join("gone.exe").to_string_lossy(), &new));
        assert!(!moved(&new.to_string_lossy(), &new) && !moved(&new.to_string_lossy().to_uppercase(), &new));
        assert!(!moved(&mine.to_string_lossy(), &new), "one chosen by hand");
        assert!(!moved(&new.to_string_lossy(), &d.join("new").join("GAZE.old.exe")), "just updated");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn you_are_told_once_that_gaze_had_to_be_opened_again() {
        let now = crate::clock::Utc::now().timestamp_millis();
        let o = |ago_min: i64, expected: bool| Opened {
            at: now - ago_min * 60_000,
            why: "GAZE was not running".into(),
            well_until: Some(now - 600_000),
            back: Some(now),
            expected,
            ..Default::default()
        };
        assert!(news(&[o(1, true)], 0, now).is_none(), "asked for");
        assert!(news(&[Opened { back: None, ..o(1, false) }], 0, now).is_none(), "not back yet");
        assert!(news(&[o(1500, false)], 0, now).is_none(), "yesterday's");
        let (m, at) = news(&[o(1, false)], 0, now).unwrap();
        assert!(m.body.starts_with("GAZE was last well at ") && m.body.contains(". GAZE was not running, so the watchdog") && !m.body.contains("times"), "{}", m.body);
        assert!(news(&[o(1, false)], at, now).is_none(), "once");
        let h = [o(0, true), o(1, false), o(60, false), o(1500, false)];
        assert!(news(&h, now - 3_600_000, now).unwrap().0.body.contains("That is 2 times in the last day."));
    }

    #[test]
    fn whether_anything_is_recorded() {
        let (mut r, t) = (Recording::default(), std::time::Instant::now());
        let cams = |a: f64, b: f64| std::collections::HashMap::from([("a".to_string(), a), ("b".to_string(), b)]);
        let s = Duration::from_secs;
        assert_eq!(r.look(cams(0.0, 0.0), t), (false, Some(0)));
        assert_eq!(r.look(cams(0.0, 0.0), t + s(90)), (false, Some(90)));
        // One of them is enough; then none again; then none that should be.
        assert_eq!(r.look(cams(0.0, 9.0), t + s(100)), (true, None));
        assert_eq!(r.look(cams(0.0, 9.0), t + s(115)), (false, Some(0)));
        assert_eq!(r.look(Default::default(), t + s(130)), (false, None));
    }

    #[test]
    fn a_browser_does_not_choose_what_the_watchdog_runs() {
        let this = Settings { gaze_exe: r"C:\GAZE\GAZE.exe".into(), gaze_args: vec!["nvr.toml".into()], ..Default::default() };
        // (Set by hand in its file: kept.)
        let now = Settings { gaze_exe: r"C:\mine\start.cmd".into(), service_name: "MyGaze".into(), ..this.clone() };
        let ok = |v: Value| checked(&now, &this, &v);
        let s = ok(json!({"check_interval_s": 30, "enabled": false, "nonsense": 1})).unwrap();
        assert_eq!((s.check_interval_s, s.enabled, s.gaze_exe.as_str(), s.service_name.as_str()), (30, false, r"C:\mine\start.cmd", "MyGaze"));
        assert_eq!(ok(json!({"gaze_exe": this.gaze_exe, "service_name": "GAZE"})).unwrap(), this);
        for bad in [
            json!({"gaze_exe": "cmd.exe"}),
            json!({"gaze_args": ["/c", "calc"]}),
            json!({"service_name": "Spooler"}),
            json!({"check_url": ""}),
            json!({"check_url": "file:///c:/x"}),
            json!({"timeout_s": "8"}),
            json!({"timeout_s": -1}),
            json!([1]),
        ] {
            assert!(ok(bad.clone()).is_err(), "{bad}");
        }
        assert_eq!(ok(json!({"check_interval_s": 0})).unwrap().check_interval_s, 2, "kept within its limits");
    }

    #[test]
    fn quit_marker_only_when_installed() {
        let d = std::env::temp_dir().join(format!("gaze-wdc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        mark_quit(&d);
        assert!(!dir(&d).join("gaze-quit").exists());
        std::fs::create_dir_all(dir(&d)).unwrap();
        std::fs::write(exe_path(&d), b"x").unwrap();
        mark_quit(&d);
        assert!(dir(&d).join("gaze-quit").exists());
        clear_quit(&d);
        assert!(!dir(&d).join("gaze-quit").exists());
        command(&d, "restart-gaze").unwrap();
        assert!(command(&d, "rm -rf").is_err());
        assert_eq!(std::fs::read_dir(dir(&d).join("commands")).unwrap().count(), 1);
        std::fs::write(dir(&d).join("watchdog.log"), (0..5000).map(|n| format!("line {n}\n")).collect::<String>()).unwrap();
        assert_eq!(log_tail(&d, 2), ["line 4998", "line 4999"]);
        let _ = std::fs::remove_dir_all(&d);
    }
}
