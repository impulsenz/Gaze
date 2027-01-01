//! Uninstalling GAZE: Windows' Installed apps → GAZE → Uninstall runs
//! `GAZE.exe --uninstall`, which asks in a window of its own ([`by_windows`]:
//! no browser and no sign-in, and GAZE needn't run or even start), or
//! Settings → About → Uninstall GAZE on the page. Without questions:
//! `--uninstall --quiet`, and `--delete-footage`, `--delete-settings`,
//! `--delete-evidence`.
//!
//! The program, its shortcuts, start-up entry, Windows service, watchdog and
//! Installed-apps entry always go. The rest stays where it is, for GAZE to
//! pick up if it is installed again, unless ticked ([`What`]):
//!
//! * **footage**: each camera's recordings folder (also on other drives and
//!   in deep storage) with its alerts, and what was made from them;
//! * **settings**: the settings file and the data folder (accounts, faces,
//!   learned states, AI models …);
//! * **evidence**: the Evidence Locker. Its cases hold copies of their own.
//!
//! With all three nothing of GAZE is left on the computer.
//!
//! Nothing is deleted while GAZE runs: [`plan`] lists what goes,
//! [`start`] hands the list to a small PowerShell clean-up that waits for
//! GAZE to close, and GAZE then exits. A folder the user chose (the
//! recordings folder, deep storage) is never deleted whole: only each
//! camera's own folder in it (also of cameras that were removed), and the
//! folder itself only if that leaves it empty.

use crate::config::Config;
use crate::fsbrowse::full_path;
use anyhow::Result;
use serde::Serialize;
use std::path::{Path, PathBuf};

/// What goes besides the program.
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Deserialize)]
#[serde(default)]
pub struct What {
    pub footage: bool,
    pub settings: bool,
    pub evidence: bool,
}

impl What {
    pub fn any(&self) -> bool {
        self.footage || self.settings || self.evidence
    }
}

/// In the data folder: made from the footage, or showing it.
#[cfg_attr(not(windows), allow(dead_code))]
const FROM_FOOTAGE: [&str; 13] = ["alerts-seen.json", "boxes", "camlog", "desktop", "downloads", "heat", "heights", "hlsidx", "index", "longlapse", "synopsis", "tmp", "tracks"];

/// What uninstalling would remove (shown before anything happens).
#[derive(Debug, Clone, Serialize, Default)]
pub struct Plan {
    /// GAZE's program folder.
    pub program: String,
    /// Settings, alerts, faces, learned states… (`nvr-data`).
    pub data: String,
    /// Each camera's recordings folder (with its alerts), and in deep storage.
    pub footage: Vec<Place>,
    /// The Evidence Locker: cases, and how many items are protected.
    pub cases: usize,
    pub protected: usize,
    /// Removed in every case.
    pub service: bool,
    pub watchdog: bool,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct Place {
    pub camera: String,
    pub path: String,
}

/// The recordings folders: each camera's, in its storage folder and in deep storage.
fn camera_folders(cfg: &Config) -> Vec<(String, PathBuf)> {
    let mut out: Vec<(String, PathBuf)> = Vec::new();
    for cam in &cfg.cameras {
        let dir = cfg.camera_dir(cam);
        out.push((cam.name.clone(), dir.clone()));
        if let (Some(name), true) = (dir.file_name(), cfg.storage.archive.enabled && !cfg.storage.archive.dir.as_os_str().is_empty()) {
            out.push((format!("{} (deep storage)", cam.name), cfg.storage.archive.dir.join(name)));
        }
    }
    for r in crate::removed::all(cfg) {
        out.extend(r.deep_dir(cfg).map(|d| (format!("{} (removed, deep storage)", r.name), d)));
        out.push((format!("{} (removed)", r.name), r.dir));
    }
    out.retain(|(_, p)| p.exists());
    out.dedup_by(|a, b| a.1 == b.1);
    out
}

/// Where recordings are, whole paths: each camera's folder and the storage folders.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn footage_folders(cfg: &Config) -> Vec<PathBuf> {
    camera_folders(cfg).into_iter().map(|c| c.1).chain([cfg.storage.dir.clone(), cfg.storage.archive.dir.clone()]).filter(|p| !p.as_os_str().is_empty()).map(full_path).collect()
}

/// (No sizes: counting a few million recordings on a slow drive took so long that nobody got to uninstall.)
pub fn plan(cfg: &Config, data_dir: &Path, program: &Path) -> Plan {
    let footage: Vec<Place> = camera_folders(cfg).into_iter().map(|(camera, p)| Place { camera, path: full_path(p).display().to_string() }).collect();
    let cases = crate::cases::list();
    Plan {
        program: full_path(program).display().to_string(),
        data: full_path(data_dir).display().to_string(),
        footage,
        protected: cases.iter().flat_map(|c| &c.items).filter(|i| i.protected).count(),
        cases: cases.len(),
        service: crate::winservice::installed(),
        watchdog: crate::watchdog_ctl::installed(data_dir),
    }
}

/// What the clean-up deletes (used on Windows; tested everywhere): `remove` (each with all it holds), then
/// `if_empty` (folders, only when nothing is left in them).
#[derive(Debug, Default, PartialEq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub struct Removal {
    pub remove: Vec<PathBuf>,
    pub if_empty: Vec<PathBuf>,
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn removal(cfg: &Config, data_dir: &Path, exe: &Path, what: What) -> Removal {
    let mut r = Removal::default();
    let program = exe.parent().map(Path::to_path_buf).unwrap_or_default();
    let within = |dir: &Path| std::fs::read_dir(dir).map(|rd| rd.flatten().map(|e| e.path()).collect::<Vec<_>>()).unwrap_or_default();
    let name = |p: &Path| p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_lowercase();
    // The program and the copies an update leaves beside it.
    r.remove.push(exe.to_path_buf());
    r.remove.extend(crate::update::left_over_programs(exe));
    if what.footage {
        for (_, p) in camera_folders(cfg) {
            r.remove.push(p.clone());
            if let Some(parent) = p.parent() {
                r.if_empty.push(parent.to_path_buf());
            }
        }
        r.remove.extend(FROM_FOOTAGE.iter().map(|n| data_dir.join(n)).filter(|p| p.exists()));
        r.if_empty.push(program.join("recordings"));
    }
    if what.evidence {
        r.remove.push(data_dir.join("cases"));
    }
    if what.settings {
        // Of the data folder all but what isn't ticked. (All three: also what GAZE writes into it while it closes.)
        if what.footage && what.evidence {
            r.remove.push(data_dir.to_path_buf());
        } else {
            let stays = |n: &str| n == "cases" || (!what.footage && FROM_FOOTAGE.contains(&n));
            r.remove.extend(within(data_dir).into_iter().filter(|p| !stays(&name(p))));
        }
        // GAZE's own files beside the program: settings (and their backups), ffmpeg and go2rtc.
        r.remove.extend(within(&program).into_iter().filter(|p| name(p).starts_with("nvr.toml") || ["ffmpeg", "go2rtc"].contains(&name(p).as_str())));
    }
    if what.any() {
        r.if_empty.push(data_dir.to_path_buf());
    }
    r.if_empty.push(program);
    r.remove = r.remove.iter().map(full_path).collect();
    r.remove.sort();
    r.remove.dedup();
    r.if_empty = r.if_empty.iter().map(full_path).collect();
    r
}

/// The clean-up, run by PowerShell once GAZE has closed. Every path comes in
/// through the environment (none is written into the script).
#[cfg_attr(not(windows), allow(dead_code))]
const SCRIPT: &str = r#"
$ErrorActionPreference = 'SilentlyContinue'
try { Wait-Process -Id ([int]$env:GAZE_PID) -Timeout 90 } catch {}
Get-Process | Where-Object { $_.Path -and ($_.Path -ieq $env:GAZE_EXE) } | Stop-Process -Force
Start-Sleep -Seconds 1
if ($env:GAZE_WD -and (Test-Path -LiteralPath $env:GAZE_WD)) {
  & $env:GAZE_WD --uninstall --data $env:GAZE_DATA | Out-Null
  Get-Process | Where-Object { $_.Path -and ($_.Path -ieq $env:GAZE_WD) } | Stop-Process -Force
  Start-Sleep -Seconds 1
  Remove-Item -LiteralPath $env:GAZE_WD -Force
}
Remove-ItemProperty -Path 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -Name 'GAZE'
Remove-Item -Path 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\GAZE' -Recurse -Force
$w = New-Object -ComObject WScript.Shell
Remove-Item -LiteralPath (Join-Path ([Environment]::GetFolderPath('Programs')) 'GAZE') -Recurse -Force
foreach ($dir in @([Environment]::GetFolderPath('Desktop'), [Environment]::GetFolderPath('CommonDesktopDirectory'))) {
  if (-not $dir -or -not (Test-Path -LiteralPath $dir)) { continue }
  foreach ($l in Get-ChildItem -LiteralPath $dir -Filter *.lnk) {
    try { if ($w.CreateShortcut($l.FullName).TargetPath -ieq $env:GAZE_EXE) { Remove-Item -LiteralPath $l.FullName -Force } } catch {}
  }
}
foreach ($p in ($env:GAZE_REMOVE -split "`n")) {
  if ($p) { for ($i = 0; $i -lt 5 -and (Test-Path -LiteralPath $p); $i++) { Remove-Item -LiteralPath $p -Recurse -Force; if (Test-Path -LiteralPath $p) { Start-Sleep -Seconds 2 } } }
}
foreach ($p in ($env:GAZE_IF_EMPTY -split "`n")) {
  if ($p -and (Test-Path -LiteralPath $p) -and -not (Get-ChildItem -LiteralPath $p -Force | Select-Object -First 1)) { Remove-Item -LiteralPath $p -Force }
}
if ($env:GAZE_DONE) {
  $left = @($env:GAZE_REMOVE -split "`n" | Where-Object { $_ -and (Test-Path -LiteralPath $_) })
  if ($left.Count) { [void]$w.Popup("GAZE is uninstalled, but this could not be deleted (another program may be using it):`n`n" + (($left | Select-Object -First 10) -join "`n"), 0, 'Uninstall GAZE', 48) }
  else { [void]$w.Popup($env:GAZE_DONE, 0, 'Uninstall GAZE', 64) }
}
"#;

/// Hand the removal to the clean-up and let it wait for GAZE to close (the
/// caller then quits GAZE). The Windows service, if any, is removed first
/// (Windows asks for permission). `done`: what a message box says at the end ("": none).
#[cfg(windows)]
pub fn start(cfg: &Config, data_dir: &Path, what: What, done: &str) -> Result<()> {
    let exe = std::env::current_exe()?;
    if crate::winservice::installed() {
        match crate::winservice::elevate("--uninstall-service", true) {
            Some(0) => {}
            Some(_) => anyhow::bail!("Windows couldn't remove GAZE's service: nothing else was changed. Restart the computer and try again."),
            None => anyhow::bail!("Windows didn't give permission to remove GAZE's service: nothing was changed"),
        }
    }
    let r = removal(cfg, data_dir, &exe, what);
    let join = |v: &[PathBuf]| v.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join("\n");
    crate::load::std_cmd("powershell")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", SCRIPT])
        .env("GAZE_PID", std::process::id().to_string())
        .env("GAZE_EXE", &exe)
        .env("GAZE_DATA", data_dir)
        .env("GAZE_WD", crate::watchdog_ctl::exe_path(data_dir))
        .env("GAZE_REMOVE", join(&r.remove))
        .env("GAZE_IF_EMPTY", join(&r.if_empty))
        .env("GAZE_DONE", done)
        .current_dir(std::env::temp_dir())
        .spawn()?;
    tracing::warn!("uninstalling GAZE ({what:?})");
    Ok(())
}

#[cfg(not(windows))]
pub fn start(_cfg: &Config, _data_dir: &Path, _what: What, _done: &str) -> Result<()> {
    anyhow::bail!("uninstalling is for Windows")
}

/// The window that asks what goes too: Windows' own controls, shown by PowerShell. It prints "uninstall" and the names
/// of what was ticked, or nothing. The Evidence Locker's line is there when it has cases (`GAZE_CASES`).
#[cfg(windows)]
const WINDOW: &str = r#"
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
[System.Windows.Forms.Application]::EnableVisualStyles()
$f = New-Object System.Windows.Forms.Form
$f.Text = 'Uninstall GAZE'; $f.FormBorderStyle = 'FixedDialog'; $f.MaximizeBox = $false; $f.MinimizeBox = $false
$f.StartPosition = 'CenterScreen'; $f.TopMost = $true; $f.BackColor = 'White'
$f.Font = New-Object System.Drawing.Font('Segoe UI', 10)
try { $f.Icon = [System.Drawing.Icon]::ExtractAssociatedIcon($env:GAZE_EXE) } catch {}
$script:y = 18
function Line($text, $color, $left, $gap) {
  $l = New-Object System.Windows.Forms.Label
  $l.Text = $text; $l.ForeColor = $color; $l.AutoSize = $true; $l.MaximumSize = New-Object System.Drawing.Size((500 - $left), 0)
  $l.Location = New-Object System.Drawing.Point($left, $script:y); $f.Controls.Add($l); $script:y += $l.PreferredHeight + $gap
}
function Tick($text, $about) {
  $c = New-Object System.Windows.Forms.CheckBox
  $c.Text = $text; $c.AutoSize = $true; $c.Location = New-Object System.Drawing.Point(24, $script:y)
  $f.Controls.Add($c); $script:y += 26; Line $about 'DimGray' 42 12; $c
}
Line 'GAZE will be removed from this computer.' 'Black' 20 10
Line 'Tick what should be deleted too. What is not ticked stays, and GAZE uses it again if you install it later.' 'Black' 20 14
$all = New-Object System.Windows.Forms.CheckBox
$all.Text = 'Delete everything, to start again fresh'; $all.AutoSize = $true; $all.Location = New-Object System.Drawing.Point(24, $script:y)
$all.Font = New-Object System.Drawing.Font('Segoe UI', 10, [System.Drawing.FontStyle]::Bold)
$f.Controls.Add($all); $script:y += 34
$t = @{}
$t.footage = Tick 'Footage and alerts' "Every camera's recordings, alerts, time-lapses and downloads, on every drive. Copies in a cloud backup stay."
$t.settings = Tick 'Settings and user accounts' 'Cameras, users and passwords, known faces and vehicles, learned states, logs.'
if ($env:GAZE_CASES) { $t.evidence = Tick 'Evidence Locker' $env:GAZE_CASES }
# (Each box ticked sets $all again: what it was is kept.)
$all.Add_Click({ $on = $all.Checked; foreach ($c in $t.Values) { $c.Checked = $on } })
foreach ($c in $t.Values) { $c.Add_CheckedChanged({ $all.Checked = @($t.Values | Where-Object { -not $_.Checked }).Count -eq 0 }) }
$script:y += 6
$go = New-Object System.Windows.Forms.Button; $go.Text = 'Uninstall'; $go.DialogResult = 'OK'
$no = New-Object System.Windows.Forms.Button; $no.Text = 'Cancel'; $no.DialogResult = 'Cancel'
$x = 280
foreach ($b in $go, $no) { $b.Size = New-Object System.Drawing.Size(110, 32); $b.Location = New-Object System.Drawing.Point($x, $script:y); $b.UseVisualStyleBackColor = $true; $f.Controls.Add($b); $x += 120 }
$f.CancelButton = $no
$f.ClientSize = New-Object System.Drawing.Size(520, ($script:y + 48))
$f.Add_Shown({ $f.Activate(); $go.Focus() })
if ($f.ShowDialog() -eq 'OK') { 'uninstall ' + (($t.Keys | Where-Object { $t[$_].Checked }) -join ' ') }
"#;

/// `GAZE.exe --uninstall` (Windows' Installed apps): asks what goes, closes GAZE if it runs, and hands over to the
/// clean-up, which waits for this process to end. Returns the exit code.
#[cfg(windows)]
pub fn by_windows(settings: &Path, args: &[String]) -> i32 {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    let has = |a: &str| args.iter().any(|x| x == a);
    let quiet = has("--quiet");
    let say = |text: &str, flags: u32| -> i32 {
        if quiet {
            eprintln!("{text}");
            return IDOK;
        }
        let w = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
        let (t, c) = (w(text), w("Uninstall GAZE"));
        unsafe { MessageBoxW(std::ptr::null_mut(), t.as_ptr(), c.as_ptr(), flags | MB_SETFOREGROUND | MB_TOPMOST) }
    };
    let data = crate::launch::data_dir(settings);
    let mut cases = 0;
    let mut has_cases = true;
    let what = if quiet {
        What { footage: has("--delete-footage"), settings: has("--delete-settings"), evidence: has("--delete-evidence") }
    } else {
        // (By its folders: a case whose list can't be read is one, too.)
        has_cases = std::fs::read_dir(data.join("cases")).is_ok_and(|d| d.flatten().any(|e| e.path().is_dir()));
        if has_cases {
            crate::cases::init(&data);
            cases = crate::cases::list().len();
        }
        let about = match (has_cases, cases) {
            (false, _) => String::new(),
            (_, 0) => "The cases you saved, with their copies of the footage. Protected items too.".into(),
            (_, n) => format!("The {n} case(s) you saved, with their copies of the footage. Protected items too."),
        };
        let mut cmd = crate::load::std_cmd("powershell");
        cmd.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", WINDOW]).env("GAZE_CASES", about).env("GAZE_EXE", std::env::current_exe().unwrap_or_default());
        let out = match cmd.output() {
            Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).trim().to_string(),
            Ok(o) => {
                say(&format!("Windows can't show the uninstall window. Nothing was changed.\n\n{}", String::from_utf8_lossy(&o.stderr).trim()), MB_OK | MB_ICONERROR);
                return 1;
            }
            Err(e) => {
                say(&format!("Windows can't show the uninstall window. Nothing was changed.\n\n{e}"), MB_OK | MB_ICONERROR);
                return 1;
            }
        };
        let mut words = out.split_whitespace();
        if words.next() != Some("uninstall") {
            return 1;
        }
        let ticked: Vec<&str> = words.collect();
        What { footage: ticked.contains(&"footage"), settings: ticked.contains(&"settings"), evidence: ticked.contains(&"evidence") || (!has_cases && ticked.len() == 2) }
    };
    let read = |p: &Path| Config::load_or_create(p).ok().map(|c| c.0);
    let good = settings.with_extension("toml.good");
    let cfg = match read(settings).or_else(|| good.exists().then(|| read(&good)).flatten()) {
        Some(c) => c,
        None if what.footage => {
            say(
                &format!(
                    "GAZE's settings file can't be read, so GAZE doesn't know where your footage is. Nothing was changed.\n\nUninstall again without ticking the footage, then delete the recordings yourself.\n\n{}",
                    settings.display()
                ),
                MB_OK | MB_ICONWARNING,
            );
            return 1;
        }
        None => Config::default(),
    };
    let ticked: Vec<&str> = [(what.footage, "all footage and alerts"), (what.settings, "all settings and user accounts"), (what.evidence && has_cases, "the Evidence Locker")]
        .iter()
        .filter(|x| x.0)
        .map(|x| x.1)
        .collect();
    if what.any() && !quiet {
        let mut text = format!("This deletes {}. It can't be undone.", ticked.join(", "));
        if what.footage {
            let folders = camera_folders(&cfg);
            text += "\n\nThe recordings folders:\n";
            text += &folders.iter().take(12).map(|(_, p)| full_path(p).display().to_string()).collect::<Vec<_>>().join("\n");
            if folders.len() > 12 {
                text += &format!("\n… and {} more", folders.len() - 12);
            }
        }
        if has_cases && !what.evidence {
            text += &format!("\n\nThe Evidence Locker stays, in {}.", data.join("cases").display());
        }
        text += "\n\nUninstall GAZE and delete this? With many recordings it can take some minutes; you are told when it is done.";
        if say(&text, MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) != IDYES {
            return 1;
        }
    }
    let done = match (quiet, what.any()) {
        (true, _) => String::new(),
        (_, true) => format!("GAZE is uninstalled. Deleted: {}.", ticked.join(", ")),
        _ => "GAZE is uninstalled. Your footage and settings are still there.".into(),
    };
    if let Err(e) = start(&cfg, &data, what, &done) {
        say(&format!("{e:#}"), MB_OK | MB_ICONERROR);
        return 1;
    }
    // Close the GAZE that runs the normal way, so it finishes its recordings. (What doesn't close, the clean-up ends.)
    crate::watchdog_ctl::mark_quit(&data);
    if crate::tray::close_running() && data.exists() {
        drop(crate::launch::only_one(&data, std::time::Duration::from_secs(45)));
    }
    0
}

/// Windows' Installed apps lists GAZE, with Uninstall running `GAZE.exe --uninstall`.
#[cfg(windows)]
pub fn register(exe: &Path, settings: &Path) {
    let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\GAZE";
    let exe_s = exe.display().to_string();
    let dir = exe.parent().map(|d| d.display().to_string()).unwrap_or_default();
    // (The settings' folder too: Windows starts it in its own. "C:\" would end in \" and swallow the quote: "C:\.")
    let mut home = settings.parent().map(|p| p.display().to_string()).unwrap_or_default();
    if home.ends_with('\\') {
        home.push('.');
    }
    let uninstall = format!("\"{exe_s}\" --uninstall --dir \"{home}\" \"{}\"", settings.display());
    let values: [(&str, &str, &str); 9] = [
        ("DisplayName", "REG_SZ", "GAZE"),
        ("DisplayVersion", "REG_SZ", env!("CARGO_PKG_VERSION")),
        ("Publisher", "REG_SZ", "GAZE"),
        ("DisplayIcon", "REG_SZ", &exe_s),
        ("InstallLocation", "REG_SZ", &dir),
        ("UninstallString", "REG_SZ", &uninstall),
        ("QuietUninstallString", "REG_SZ", &format!("{uninstall} --quiet")),
        ("NoModify", "REG_DWORD", "1"),
        ("NoRepair", "REG_DWORD", "1"),
    ];
    for (name, kind, data) in values {
        let _ = crate::ran::output_blocking(crate::load::std_cmd("reg").args(["add", key, "/v", name, "/t", kind, "/d", data, "/f"]));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_not_ticked_stays_and_a_chosen_folder_never_goes_whole() {
        let base = std::env::temp_dir().join(format!("gaze-uninstall-{}", std::process::id()));
        let program = base.join("Programs").join("GAZE");
        let data = program.join("nvr-data");
        let videos = base.join("Videos");
        std::fs::create_dir_all(data.join("cases")).unwrap();
        std::fs::create_dir_all(data.join("faces")).unwrap();
        std::fs::create_dir_all(data.join("downloads")).unwrap();
        std::fs::create_dir_all(videos.join("front")).unwrap();
        std::fs::create_dir_all(program.join("go2rtc")).unwrap();
        std::fs::write(videos.join("holiday.mp4"), b"not GAZE's").unwrap();
        std::fs::write(program.join("nvr.toml"), b"").unwrap();
        let exe = program.join("GAZE.exe");
        std::fs::write(&exe, b"").unwrap();
        let mut cfg = Config::default();
        cfg.storage.dir = videos.clone();
        cfg.cameras = vec![crate::config::CameraConfig { id: "front".into(), name: "Front".into(), ..Default::default() }];

        let every = What { footage: true, settings: true, evidence: true };
        let keep = removal(&cfg, &data, &exe, What::default());
        assert_eq!(keep.remove, vec![exe.clone()], "only the program goes");
        assert!(!keep.remove.iter().any(|p| p.starts_with(&data) || p.starts_with(&videos)));

        let all = removal(&cfg, &data, &exe, What { evidence: false, ..every });
        assert!(all.remove.contains(&videos.join("front")), "the camera's own folder");
        assert!(!all.remove.contains(&videos), "never the chosen recordings folder itself: {:?}", all.remove);
        assert!(all.if_empty.contains(&videos), "it goes only if empty");
        assert!(all.remove.contains(&data.join("faces")) && !all.remove.iter().any(|p| p.starts_with(data.join("cases"))), "Evidence Locker kept unless asked");
        assert!(all.remove.contains(&program.join("nvr.toml")));
        assert!(all.remove.contains(&program.join("go2rtc")), "a program that GAZE fetched");

        let footage = removal(&cfg, &data, &exe, What { footage: true, ..What::default() });
        assert_eq!(footage.remove, vec![exe.clone(), data.join("downloads"), videos.join("front")], "only the footage and what was made from it");
        let settings = removal(&cfg, &data, &exe, What { settings: true, ..What::default() });
        assert_eq!(settings.remove, vec![exe.clone(), program.join("go2rtc"), data.join("faces"), program.join("nvr.toml")], "no footage, no evidence");
        let evidence = removal(&cfg, &data, &exe, What { evidence: true, ..What::default() });
        assert_eq!(evidence.remove, vec![exe.clone(), data.join("cases")]);

        let wipe = removal(&cfg, &data, &exe, every);
        assert!(wipe.remove.contains(&data), "with the Evidence Locker");
        let _ = std::fs::remove_dir_all(&base);
    }
}
