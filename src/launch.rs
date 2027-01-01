//! Starting GAZE like a normal Windows program: a downloaded GAZE.exe puts
//! itself in its own program folder, with Start menu and desktop shortcuts;
//! the shortcut opens GAZE (the installed app, or the browser), starting it
//! first when it isn't running, and never complains that it already is.
//!
//! One GAZE runs per data folder (`only_one`), and a web port that another
//! program uses costs the page there, never the recording (`page_port`).

use crate::sync::MutexExt;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

/// Started from the shortcut (`--open`): open GAZE once it's listening.
pub static OPEN_WHEN_READY: AtomicBool = AtomicBool::new(false);

/// Logs, statistics, accounts and AI models: next to the settings file (the whole path).
pub fn data_dir(config: &Path) -> PathBuf {
    crate::fsbrowse::full_path(config).with_file_name("nvr-data")
}

/// Why this GAZE ends at once.
#[derive(Debug)]
pub struct AlreadyRunning(pub String);

impl std::fmt::Display for AlreadyRunning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for AlreadyRunning {}

/// Two GAZEs with the same settings would record each camera twice and tidy up under each other's hands. So the one that
/// runs holds `gaze.lock` in the data folder until it has ended, however it ends (Windows lets go of it then). Waits up
/// to `wait` for one that is just closing; an error when there is another. (Without a lock if the drive has none.)
pub fn only_one(data: &Path, wait: Duration) -> Result<Option<std::fs::File>, AlreadyRunning> {
    let _ = std::fs::create_dir_all(data);
    let Ok(file) = std::fs::File::options().create(true).truncate(false).write(true).open(data.join("gaze.lock")) else { return Ok(None) };
    let began = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Some(file)),
            Err(std::fs::TryLockError::Error(_)) => return Ok(None),
            Err(std::fs::TryLockError::WouldBlock) if began.elapsed() < wait => std::thread::sleep(Duration::from_millis(250)),
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(AlreadyRunning(format!("GAZE is already running with the settings in {}", data.parent().unwrap_or(data).display())));
            }
        }
    }
}

/// Where GAZE's page answers on this computer: the plain (http) port, and the secure (https) one (0 while it has none:
/// another program uses it, or the certificate can't be used).
#[derive(Debug, Clone, Copy, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct Address {
    pub port: u16,
    pub https_port: u16,
}

impl Address {
    pub fn url(&self) -> String {
        local_url(self.port, self.https_port)
    }
}

/// This GAZE's own, once its page answers.
static ADDRESS: Mutex<Option<Address>> = Mutex::new(None);

/// The page answers there now: noted in the data folder too, for whoever opens GAZE (the tray icon, a second start).
pub fn set_address(data: &Path, change: impl FnOnce(&mut Address)) {
    let mut now = ADDRESS.locked();
    let before = *now;
    change(now.get_or_insert_default());
    if let Some(a) = now.filter(|a| a.port > 0 && before != Some(*a)) {
        let _ = crate::sync::write_atomic(&data.join("address.json"), &serde_json::to_vec(&a).unwrap_or_default());
    }
}

/// This GAZE's own page, to open now that GAZE has started: waits a moment for the secure address (`on` in the settings),
/// which comes up after the plain one (on the very first start its certificate is made first).
pub fn first_url(config: &Path, https: bool) -> String {
    let began = Instant::now();
    while https && address_of(config).https_port == 0 && crate::tls::status().error.is_none() && began.elapsed() < Duration::from_secs(15) {
        std::thread::sleep(Duration::from_millis(200));
    }
    address_of(config).url()
}

/// The plain port this GAZE really answers on (the one in its settings until that is known).
pub fn own_port(listen: &str) -> u16 {
    ADDRESS.locked().map(|a| a.port).filter(|p| *p > 0).or_else(|| listen.rsplit(':').next()?.trim().parse().ok()).unwrap_or(8080)
}

/// Where the GAZE with these settings answers: as it noted itself, else as its settings say.
pub fn address_of(config: &Path) -> Address {
    let noted = std::fs::read(data_dir(config).join("address.json")).ok().and_then(|b| serde_json::from_slice(&b).ok());
    noted.unwrap_or_else(|| Address { port: port_of(config), https_port: https_port_of(config) })
}

/// The plain (http) port: this computer's own way in (the watchdog's too), and what sends other devices to the secure
/// one. If another program has it, GAZE records all the same, with a free port that only this computer reaches: the
/// second value is then false. An error only if it is another GAZE that answers there.
pub async fn page_port(listen: &str) -> anyhow::Result<(tokio::net::TcpListener, bool)> {
    let began = Instant::now();
    let why = loop {
        match tokio::net::TcpListener::bind(listen).await {
            Ok(l) => return Ok((l, true)),
            // (A program that is just closing.)
            Err(_) if began.elapsed() < Duration::from_secs(if cfg!(test) { 0 } else { 4 }) => tokio::time::sleep(Duration::from_millis(500)).await,
            Err(e) => break e,
        }
    };
    let port = own_port(listen);
    if tokio::task::spawn_blocking(move || running(port)).await.unwrap_or(false) {
        return Err(AlreadyRunning(format!("another GAZE is running on this computer (port {port})")).into());
    }
    let own = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    tracing::warn!(
        "port {listen} can't be used ({why}): another program has it, or Windows keeps it. Cameras are recorded as usual, and the page is on its https address; on this computer it also answers on http://localhost:{} until {listen} is free",
        own.local_addr().map_or(0, |a| a.port())
    );
    Ok((own, false))
}

/// The web port from the settings file (8080 if there's none yet).
fn port_of(config: &Path) -> u16 {
    std::fs::read_to_string(config)
        .ok()
        .and_then(|t| {
            t.lines()
                .map(str::trim)
                .find(|l| l.starts_with("listen") && l.contains('='))
                .and_then(|l| l.rsplit(':').next())
                .map(|p| p.trim_matches(|c: char| !c.is_ascii_digit()).to_string())
        })
        .and_then(|p| p.parse().ok())
        .unwrap_or(8080)
}

/// The secure (https) port in a settings file: 8443 when not set (the
/// default), or set to 0 by a version from before https was always on.
fn https_port_of(config: &Path) -> u16 {
    std::fs::read_to_string(config)
        .ok()
        .and_then(|t| t.lines().map(str::trim).find(|l| l.starts_with("https_port") && l.contains('=')).and_then(|l| l.split('=').nth(1)).and_then(|p| p.trim().parse().ok()))
        .filter(|p| *p > 0)
        .unwrap_or(8443)
}

/// The address GAZE opens at on this computer: the secure (https) one
/// when it's on, else the plain one.
pub fn local_url(port: u16, https_port: u16) -> String {
    if https_port > 0 { format!("https://localhost:{https_port}/") } else { format!("http://localhost:{port}/") }
}

/// Is a GAZE already answering on this port?
pub fn running(port: u16) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut s) = TcpStream::connect_timeout(&addr, Duration::from_millis(500)) else {
        return false;
    };
    let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = s.write_all(b"GET / HTTP/1.0\r\nHost: localhost\r\n\r\n");
    let mut buf = Vec::new();
    let _ = s.take(64 * 1024).read_to_end(&mut buf);
    String::from_utf8_lossy(&buf).contains("<title>GAZE</title>")
}

/// Open GAZE for the person: the installed GAZE app when there is one,
/// otherwise the web page in the default browser.
pub fn open_ui(url: String, data_dir: &Path) {
    #[cfg(windows)]
    {
        let target = app_shortcut(data_dir).map(|p| p.display().to_string()).unwrap_or(url);
        let _ = crate::load::std_cmd("explorer").arg(target).spawn();
    }
    #[cfg(not(windows))]
    let _ = (url, data_dir);
}

/// A shortcut made by Edge or Chrome for the installed GAZE app (it starts
/// the browser with `--app-id`).
#[cfg(windows)]
fn app_shortcut(data_dir: &Path) -> Option<PathBuf> {
    let mut places: Vec<PathBuf> = Vec::new();
    if let Some(a) = std::env::var_os("APPDATA") {
        let p = PathBuf::from(a).join("Microsoft\\Windows\\Start Menu\\Programs");
        places.push(p.join("GAZE.lnk"));
        places.push(p.join("Chrome Apps\\GAZE.lnk"));
        places.push(p.join("Edge Apps\\GAZE.lnk"));
    }
    places.push(data_dir.join("gaze-app.lnk"));
    places.into_iter().find(|p| is_app_shortcut(p))
}

#[cfg_attr(not(windows), allow(dead_code))]
fn is_app_shortcut(p: &Path) -> bool {
    let Ok(b) = std::fs::read(p) else { return false };
    let wide: Vec<u8> = "--app-id".encode_utf16().flat_map(u16::to_le_bytes).collect();
    b.windows(wide.len()).any(|w| w == wide.as_slice()) || b.windows(8).any(|w| w == b"--app-id")
}

/// GAZE's own program folder: %LOCALAPPDATA%\Programs\GAZE.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn program_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Programs").join("GAZE"))
}

/// A freshly downloaded GAZE.exe (no settings next to it, e.g. in
/// Downloads) copies itself into its program folder and starts from there.
/// Returns true when this copy should stop. An existing set-up (settings
/// next to the program) stays where it is.
#[cfg(windows)]
pub fn install_if_downloaded(config_given: bool) -> bool {
    use tracing::info;
    let Ok(exe) = std::env::current_exe() else { return false };
    let Some(here) = exe.parent() else { return false };
    let Some(dest) = program_dir() else { return false };
    if config_given || here.join("nvr.toml").exists() || here.join("nvr-data").exists() {
        return false;
    }
    if same_dir(here, &dest) {
        return false;
    }
    if std::fs::create_dir_all(&dest).is_err() {
        return false;
    }
    let target = dest.join("GAZE.exe");
    let at = address_of(&dest.join("nvr.toml"));
    if dest.join("nvr.toml").exists() && running(at.port) {
        // Already installed and running: just open it.
        open_ui(at.url(), &dest.join("nvr-data"));
        return true;
    }
    // This download replaces the installed program (the same or newer).
    if std::fs::copy(&exe, &target).is_err() && !target.exists() {
        return false;
    }
    info!("installed GAZE in {}", dest.display());
    crate::load::std_cmd(&target).arg("--open").current_dir(&dest).spawn().is_ok()
}

#[cfg(windows)]
fn same_dir(a: &Path, b: &Path) -> bool {
    let n = |p: &Path| std::fs::canonicalize(p).unwrap_or(p.to_path_buf()).to_string_lossy().to_lowercase();
    n(a) == n(b)
}

/// Start menu shortcut (kept pointing at this program). On the first start
/// and the first after each update, a desktop shortcut too when the desktop
/// has none to this program. An app shortcut Edge or Chrome put on the
/// desktop under the same name is kept aside, to open the app with.
#[cfg(windows)]
pub fn make_shortcuts(data_dir: &Path) {
    // The version that last looked at the desktop.
    let flag = data_dir.join("desktop-shortcut");
    let version = env!("CARGO_PKG_VERSION");
    let desktop = std::fs::read_to_string(&flag).map(|v| v.trim() != version).unwrap_or(true);
    let data = data_dir.to_path_buf();
    std::thread::spawn(move || {
        let _ = std::fs::create_dir_all(&data);
        let ok = shortcuts(&data, if desktop { "1" } else { "0" }).is_ok_and(|o| o.status.success());
        if ok && desktop {
            let _ = std::fs::write(&flag, version);
        }
    });
}

/// Settings → About → Create a desktop shortcut: on the desktop of whoever GAZE runs as; on everyone's when it runs as
/// a service, which has no desktop of its own.
#[cfg(windows)]
pub fn desktop_shortcut(data_dir: &Path) -> anyhow::Result<()> {
    let everyone = crate::winservice::installed();
    let o = shortcuts(data_dir, if everyone { "everyone" } else { "now" })?;
    anyhow::ensure!(o.status.success(), "Windows didn't let GAZE put a shortcut on the desktop");
    Ok(())
}

#[cfg(not(windows))]
pub fn desktop_shortcut(_: &Path) -> anyhow::Result<()> {
    anyhow::bail!("there are desktop shortcuts on Windows only")
}

/// `desktop`: "0" the Start menu only, "1" the desktop too if it has none, "now" the desktop anyway, "everyone" the
/// desktop that all accounts share.
#[cfg(windows)]
fn shortcuts(data_dir: &Path, desktop: &str) -> anyhow::Result<std::process::Output> {
    let exe = std::env::current_exe()?;
    let script = r#"
$ErrorActionPreference = 'Stop'
$w = New-Object -ComObject WScript.Shell
function Make($path) {
  $s = $w.CreateShortcut($path)
  $s.TargetPath = $env:GAZE_EXE; $s.Arguments = '--open'; $s.WorkingDirectory = $env:GAZE_DIR
  $s.IconLocation = "$($env:GAZE_EXE),0"; $s.Description = 'GAZE - home cameras'; $s.Save()
}
if ($env:GAZE_DESKTOP -eq 'everyone') {
  Make (Join-Path ([Environment]::GetFolderPath('CommonDesktopDirectory')) 'GAZE.lnk')
  exit 0
}
$menu = Join-Path ([Environment]::GetFolderPath('Programs')) 'GAZE'
New-Item -ItemType Directory -Force -Path $menu | Out-Null
Make (Join-Path $menu 'GAZE.lnk')
if ($env:GAZE_DESKTOP -ne '0') {
  # Already a shortcut to this program on the desktop (any name)?
  $have = $false
  foreach ($dir in @([Environment]::GetFolderPath('Desktop'), [Environment]::GetFolderPath('CommonDesktopDirectory'))) {
    if (-not $dir -or -not (Test-Path $dir)) { continue }
    foreach ($l in Get-ChildItem -LiteralPath $dir -Filter *.lnk -ErrorAction SilentlyContinue) {
      try { if ($w.CreateShortcut($l.FullName).TargetPath -ieq $env:GAZE_EXE) { $have = $true } } catch {}
    }
  }
  if ($have -and $env:GAZE_DESKTOP -eq '1') { exit 0 }
  $d = Join-Path ([Environment]::GetFolderPath('Desktop')) 'GAZE.lnk'
  if (Test-Path $d) {
    $t = [Text.Encoding]::Unicode.GetString([IO.File]::ReadAllBytes($d))
    if ($t.Contains('--app-id')) { Copy-Item $d (Join-Path $env:GAZE_DATA 'gaze-app.lnk') -Force }
  }
  Make $d
}
"#;
    let mut cmd = crate::load::std_cmd("powershell");
    cmd.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script])
        .env("GAZE_EXE", &exe)
        .env("GAZE_DIR", exe.parent().unwrap_or(Path::new("")))
        .env("GAZE_DATA", data_dir)
        .env("GAZE_DESKTOP", desktop);
    Ok(crate::ran::output_blocking(&mut cmd)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_from_settings() {
        let d = std::env::temp_dir().join(format!("gaze-launch-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("nvr.toml");
        std::fs::write(&f, "[server]\nlisten = \"0.0.0.0:8096\"\n").unwrap();
        assert_eq!(port_of(&f), 8096);
        assert_eq!(port_of(&d.join("none.toml")), 8080);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn one_gaze_per_data_folder() {
        let d = std::env::temp_dir().join(format!("gaze-only-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let first = only_one(&d, Duration::ZERO).unwrap();
        assert!(first.is_some());
        assert!(only_one(&d, Duration::from_millis(300)).unwrap_err().to_string().contains("already running"));
        // It ends while the second one waits.
        let ends = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            drop(first);
        });
        assert!(only_one(&d, Duration::from_secs(10)).unwrap().is_some());
        ends.join().unwrap();
        let _ = std::fs::remove_dir_all(&d);
    }

    #[tokio::test]
    async fn a_port_another_program_uses_costs_only_the_page() {
        let other = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let taken = other.local_addr().unwrap();
        let (own, usual) = page_port(&taken.to_string()).await.unwrap();
        assert!(!usual && own.local_addr().unwrap().ip().is_loopback() && own.local_addr().unwrap().port() != taken.port());
        // Another GAZE there: this one is one too many.
        std::thread::spawn(move || {
            for s in other.incoming() {
                let mut s = s.unwrap();
                let _ = s.read(&mut [0u8; 512]);
                let _ = write!(s, "HTTP/1.0 200 OK\r\n\r\n<title>GAZE</title>");
            }
        });
        assert!(page_port(&taken.to_string()).await.unwrap_err().is::<AlreadyRunning>());
        // Free: that one.
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let (own, usual) = page_port(&free.to_string()).await.unwrap();
        assert!(usual && own.local_addr().unwrap() == free);
    }

    #[test]
    fn app_shortcut_needs_app_id() {
        let d = std::env::temp_dir().join(format!("gaze-lnk-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let a = d.join("a.lnk");
        let wide: Vec<u8> = "x --profile-directory=Default --app-id=abc".encode_utf16().flat_map(u16::to_le_bytes).collect();
        std::fs::write(&a, wide).unwrap();
        assert!(is_app_shortcut(&a));
        let b = d.join("b.lnk");
        std::fs::write(&b, b"GAZE.exe --open").unwrap();
        assert!(!is_app_shortcut(&b));
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[cfg(test)]
mod live_check {
    /// Answers "is GAZE running" only for a GAZE page.
    #[test]
    fn running_needs_gaze() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for (i, s) in l.incoming().enumerate() {
                use std::io::{Read, Write};
                let mut s = s.unwrap();
                let mut b = [0u8; 512];
                let _ = s.read(&mut b);
                let body = if i == 0 { "<title>GAZE</title>" } else { "<title>Other</title>" };
                let _ = write!(s, "HTTP/1.0 200 OK\r\n\r\n{body}");
            }
        });
        assert!(super::running(port));
        assert!(!super::running(port));
    }

    #[test]
    fn opens_the_secure_address_when_it_is_on() {
        assert_eq!(super::local_url(8080, 8443), "https://localhost:8443/");
        assert_eq!(super::local_url(8080, 0), "http://localhost:8080/");
        let dir = std::env::temp_dir().join(format!("gaze-launch-https-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("nvr.toml");
        std::fs::write(&f, "[server]\nlisten = \"0.0.0.0:8080\"\n").unwrap();
        assert_eq!(super::https_port_of(&f), 8443);
        std::fs::write(&f, "[server]\nhttps_port = 0\n").unwrap();
        assert_eq!(super::https_port_of(&f), 8443, "turned off before 1.0.53: https is always on now");
        std::fs::write(&f, "[server]\nhttps_port = 9443\n").unwrap();
        assert_eq!(super::https_port_of(&f), 9443);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
