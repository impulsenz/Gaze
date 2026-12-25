//! Uninstalling GAZE (Settings → About → Uninstall GAZE, or Windows'
//! Installed apps → GAZE → Uninstall, which runs `GAZE.exe --uninstall` and
//! opens that page). Two ways:
//!
//! * **keep** (the default): the program, its shortcuts, start-up entry,
//!   Windows service, watchdog and Installed-apps entry go; settings,
//!   recordings, alerts and the Evidence Locker stay where they are, so
//!   GAZE picks them up again if it is installed later;
//! * **everything**: as well, the data folder (settings, alerts, faces,
//!   learned states…), each camera's recordings folder (also on other drives
//!   and in deep storage) and, only when asked for separately, the Evidence
//!   Locker.
//!
//! Nothing is deleted while GAZE runs: [`plan`] lists what goes,
//! [`start`] hands the list to a small PowerShell clean-up that waits for
//! GAZE to close, and GAZE then exits. A folder the user chose (the
//! recordings folder, deep storage) is never deleted whole: only each
//! camera's own folder in it (also of cameras that were removed), and the
//! folder itself only if that leaves it empty.

use crate::config::Config;
use anyhow::Result;
use serde::Serialize;
use std::path::{Path, PathBuf};

/// What uninstalling would remove (shown before anything happens).
#[derive(Debug, Clone, Serialize, Default)]
pub struct Plan {
    /// GAZE's program folder.
    pub program: String,
    /// Settings, alerts, faces, learned states… (`nvr-data`).
    pub data: String,
    pub data_bytes: u64,
    /// Each camera's recordings folder (with its alerts), and in deep storage.
    pub footage: Vec<Place>,
    pub footage_bytes: u64,
    /// The Evidence Locker: cases, and how many items are protected.
    pub cases: usize,
    pub protected: usize,
    pub evidence_bytes: u64,
    /// Removed in every case.
    pub service: bool,
    pub watchdog: bool,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct Place {
    pub camera: String,
    pub path: String,
    pub bytes: u64,
}

/// How much is in a folder (0 when it isn't there).
fn size_of(p: &Path) -> u64 {
    let Ok(m) = std::fs::symlink_metadata(p) else { return 0 };
    if !m.is_dir() {
        return m.len();
    }
    std::fs::read_dir(p).map(|rd| rd.flatten().map(|e| size_of(&e.path())).sum()).unwrap_or(0)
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

pub fn plan(cfg: &Config, data_dir: &Path, program: &Path) -> Plan {
    let abs = |p: &Path| std::path::absolute(p).unwrap_or(p.to_path_buf());
    let footage: Vec<Place> = camera_folders(cfg).into_iter().map(|(camera, p)| Place { camera, bytes: size_of(&p), path: abs(&p).display().to_string() }).collect();
    let cases = crate::cases::list();
    let evidence_bytes = size_of(&data_dir.join("cases"));
    Plan {
        program: abs(program).display().to_string(),
        data: abs(data_dir).display().to_string(),
        data_bytes: size_of(data_dir).saturating_sub(evidence_bytes),
        footage_bytes: footage.iter().map(|f| f.bytes).sum(),
        footage,
        protected: cases.iter().flat_map(|c| &c.items).filter(|i| i.protected).count(),
        cases: cases.len(),
        evidence_bytes,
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

/// `everything`: also data and recordings; `evidence`: also the Evidence
/// Locker (only with `everything`).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn removal(cfg: &Config, data_dir: &Path, exe: &Path, everything: bool, evidence: bool) -> Removal {
    let mut r = Removal::default();
    let program = exe.parent().map(Path::to_path_buf).unwrap_or_default();
    // The program and the copies an update leaves beside it.
    r.remove.push(exe.to_path_buf());
    r.remove.extend(crate::update::left_over_programs(exe));
    if everything {
        for (_, p) in camera_folders(cfg) {
            r.remove.push(p.clone());
            if let Some(parent) = p.parent() {
                r.if_empty.push(parent.to_path_buf());
            }
        }
        // The data folder: all of it, or all but the Evidence Locker.
        if evidence {
            r.remove.push(data_dir.to_path_buf());
        } else if let Ok(rd) = std::fs::read_dir(data_dir) {
            r.remove.extend(rd.flatten().map(|e| e.path()).filter(|p| p.file_name().is_none_or(|n| n != "cases")));
        }
        // GAZE's own files beside the program: settings (and their backups) and ffmpeg.
        if let Ok(rd) = std::fs::read_dir(&program) {
            for p in rd.flatten().map(|e| e.path()) {
                let n = p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_lowercase();
                if n.starts_with("nvr.toml") || n == "ffmpeg" {
                    r.remove.push(p);
                }
            }
        }
        r.if_empty.push(data_dir.to_path_buf());
        r.if_empty.push(program.join("recordings"));
    }
    r.if_empty.push(program);
    let abs = |p: &PathBuf| std::path::absolute(p).unwrap_or(p.clone());
    r.remove = r.remove.iter().map(abs).collect();
    r.remove.sort();
    r.remove.dedup();
    r.if_empty = r.if_empty.iter().map(abs).collect();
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
"#;

/// Hand the removal to the clean-up and let it wait for GAZE to close (the
/// caller then quits GAZE). The Windows service, if any, is removed first
/// (Windows asks for permission).
#[cfg(windows)]
pub fn start(cfg: &Config, data_dir: &Path, everything: bool, evidence: bool) -> Result<()> {
    let exe = std::env::current_exe()?;
    let data = std::path::absolute(data_dir).unwrap_or(data_dir.to_path_buf());
    if crate::winservice::installed() && crate::winservice::elevate("--uninstall-service", true).is_none() {
        anyhow::bail!("Windows didn't give permission to remove GAZE's service: nothing was changed");
    }
    let r = removal(cfg, &data, &exe, everything, evidence);
    let join = |v: &[PathBuf]| v.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join("\n");
    crate::load::std_cmd("powershell")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-WindowStyle", "Hidden", "-Command", SCRIPT])
        .env("GAZE_PID", std::process::id().to_string())
        .env("GAZE_EXE", &exe)
        .env("GAZE_DATA", &data)
        .env("GAZE_WD", crate::watchdog_ctl::exe_path(&data))
        .env("GAZE_REMOVE", join(&r.remove))
        .env("GAZE_IF_EMPTY", join(&r.if_empty))
        .current_dir(std::env::temp_dir())
        .spawn()?;
    tracing::warn!(
        "uninstalling GAZE ({})",
        if everything { if evidence { "everything" } else { "everything but the Evidence Locker" } } else { "keeping recordings and settings" }
    );
    Ok(())
}

#[cfg(not(windows))]
pub fn start(_cfg: &Config, _data_dir: &Path, _everything: bool, _evidence: bool) -> Result<()> {
    anyhow::bail!("uninstalling is for Windows")
}

/// Windows' Installed apps lists GAZE, with Uninstall running `GAZE.exe --uninstall`.
#[cfg(windows)]
pub fn register(exe: &Path) {
    let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\GAZE";
    let exe_s = exe.display().to_string();
    let dir = exe.parent().map(|d| d.display().to_string()).unwrap_or_default();
    let uninstall = format!("\"{exe_s}\" --uninstall");
    let values: [(&str, &str, &str); 8] = [
        ("DisplayName", "REG_SZ", "GAZE"),
        ("DisplayVersion", "REG_SZ", env!("CARGO_PKG_VERSION")),
        ("Publisher", "REG_SZ", "GAZE"),
        ("DisplayIcon", "REG_SZ", &exe_s),
        ("InstallLocation", "REG_SZ", &dir),
        ("UninstallString", "REG_SZ", &uninstall),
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
    fn keeping_removes_only_the_program_and_everything_never_a_chosen_folder_whole() {
        let base = std::env::temp_dir().join(format!("gaze-uninstall-{}", std::process::id()));
        let program = base.join("Programs").join("GAZE");
        let data = program.join("nvr-data");
        let videos = base.join("Videos");
        std::fs::create_dir_all(data.join("cases")).unwrap();
        std::fs::create_dir_all(data.join("faces")).unwrap();
        std::fs::create_dir_all(videos.join("front")).unwrap();
        std::fs::write(videos.join("holiday.mp4"), b"not GAZE's").unwrap();
        std::fs::write(program.join("nvr.toml"), b"").unwrap();
        let exe = program.join("GAZE.exe");
        std::fs::write(&exe, b"").unwrap();
        let mut cfg = Config::default();
        cfg.storage.dir = videos.clone();
        cfg.cameras = vec![crate::config::CameraConfig { id: "front".into(), name: "Front".into(), ..Default::default() }];

        let keep = removal(&cfg, &data, &exe, false, false);
        assert_eq!(keep.remove, vec![exe.clone()], "only the program goes");
        assert!(!keep.remove.iter().any(|p| p.starts_with(&data) || p.starts_with(&videos)));

        let all = removal(&cfg, &data, &exe, true, false);
        assert!(all.remove.contains(&videos.join("front")), "the camera's own folder");
        assert!(!all.remove.contains(&videos), "never the chosen recordings folder itself: {:?}", all.remove);
        assert!(all.if_empty.contains(&videos), "it goes only if empty");
        assert!(all.remove.contains(&data.join("faces")) && !all.remove.iter().any(|p| p.starts_with(data.join("cases"))), "Evidence Locker kept unless asked");
        assert!(all.remove.contains(&program.join("nvr.toml")));

        let wipe = removal(&cfg, &data, &exe, true, true);
        assert!(wipe.remove.contains(&data), "with the Evidence Locker");
        let _ = std::fs::remove_dir_all(&base);
    }
}
