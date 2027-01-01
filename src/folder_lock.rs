//! While GAZE is a Windows service it has full rights over the computer. Its programs and settings lie in an ordinary
//! folder, where any program of yours could change them and so get those rights. So the service locks that folder: only
//! Windows and administrators may change what is in it; whoever could read it still can. Turned back into a normal
//! program, everyone gets their rights back (`unlock`, by `--uninstall-service`).
//!
//! - Recordings in the folder keep the rights they had.
//! - Anyone who had rights there may leave commands for the watchdog (its icon does).
//! - A folder that also holds things that aren't GAZE's (Downloads, say) isn't locked: the log says so.
//! - What the rights were is kept in `gaze-locked.json` beside the program.
//!
//! Rights are handled as Windows writes them down (SDDL): "D:PAI(A;OICI;FA;;;SY)…", one bracket per entry: kind; flags;
//! rights; …; whom.
#![cfg_attr(not(windows), allow(dead_code))]

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const KEPT: &str = "gaze-locked.json";
/// Reading and running.
const READ: &str = "0x1200a9";
/// The same, and adding files.
const ADD: &str = "0x1200ab";

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Kept {
    /// It was locked to the end.
    done: bool,
    folders: Vec<Folder>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Folder {
    path: PathBuf,
    /// Its rights before.
    was: String,
    /// Recordings: they keep their rights.
    footage: bool,
}

// ------------------------------------------------------------------ rights

/// The entries of a list of rights, and whether it takes none over from the folder above.
fn entries(sddl: &str) -> (bool, Vec<Vec<&str>>) {
    let list = sddl.strip_prefix("D:").unwrap_or(sddl);
    let head = list.split('(').next().unwrap_or("");
    let mut out = Vec::new();
    let (mut deep, mut from) = (0, 0);
    for (i, c) in list.char_indices() {
        match c {
            '(' => {
                deep += 1;
                if deep == 1 {
                    from = i + 1;
                }
            }
            ')' => {
                deep -= 1;
                if deep == 0 {
                    out.push(list[from..i].split(';').collect());
                }
            }
            _ => {}
        }
    }
    (head.replace("AI", "").replace("AR", "").contains('P'), out)
}

/// An entry's flags, two letters each, without the one that says it came from the folder above.
fn flags(e: &[&str]) -> String {
    let f = e.get(1).copied().unwrap_or("").as_bytes();
    f.chunks(2).filter(|c| *c != b"ID").map(String::from_utf8_lossy).collect()
}

fn came_from_above(e: &[&str]) -> bool {
    e.get(1).is_some_and(|f| f.as_bytes().chunks(2).any(|c| c == b"ID"))
}

fn written(e: &[&str]) -> String {
    let mut e: Vec<&str> = e.to_vec();
    let f = flags(&e);
    if e.len() > 1 {
        e[1] = &f;
    }
    format!("({})", e.join(";"))
}

/// Windows, administrators, and who stands for "whoever made or owns it".
fn special(e: &[&str]) -> bool {
    e.get(5).is_none_or(|who| ["SY", "BA", "CO", "CG", "OW", "S-1-5-18", "S-1-5-32-544", "S-1-3-0", "S-1-3-1", "S-1-3-4"].contains(who))
}

/// Locked: Windows and administrators may do everything, everyone else who had rights may read and run. Who owns a file
/// could otherwise give themselves back what is taken here ("OW").
fn locked_rights(was: &str) -> String {
    let others = entries(was).1.into_iter().filter(|e| e.first() == Some(&"A") && !special(e));
    let others: String = others.map(|e| format!("(A;{};{READ};;;{})", flags(&e), e[5])).collect();
    format!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;{READ};;;OW){others}")
}

/// The same rights as now, whatever happens to the folder above.
fn own_rights(was: &str) -> String {
    format!("D:P{}", entries(was).1.iter().map(|e| written(e)).collect::<String>())
}

/// What everyone else who had rights gets for the watchdog's commands, beside what comes from the folder above.
fn command_rights(was: &str) -> String {
    let mut who: Vec<&str> = entries(was).1.into_iter().filter(|e| e.first() == Some(&"A") && !special(e)).map(|e| e[5]).collect();
    who.sort();
    who.dedup();
    format!("D:{}", who.iter().map(|w| format!("(A;;{ADD};;;{w})")).collect::<String>())
}

/// Back to how it was: its own entries; what came from the folder above, Windows adds again.
fn old_rights(was: &str) -> String {
    let (alone, all) = entries(was);
    format!("D:{}{}", if alone { "P" } else { "" }, all.iter().filter(|e| alone || !came_from_above(e)).map(|e| written(e)).collect::<String>())
}

// ----------------------------------------------------------------- folders

/// What is in the folder that isn't GAZE's.
fn strangers(dir: &Path, exe: &Path, footage: &[PathBuf]) -> Vec<String> {
    let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let own = |p: &Path| {
        let n = name(p);
        p == exe
            || n.starts_with("gaze")
            || n.starts_with(".gaze")
            || n.starts_with("nvr")
            || ["ffmpeg", "go2rtc", "recordings", "desktop.ini"].contains(&n.as_str())
            || footage.iter().any(|f| f.starts_with(p))
    };
    let Ok(rd) = std::fs::read_dir(dir) else { return vec!["(it can't be read)".into()] };
    rd.flatten().map(|e| e.path()).filter(|p| !own(p)).map(|p| p.file_name().unwrap_or_default().to_string_lossy().into_owned()).collect()
}

/// The recordings folders inside `dir`, each once and without those inside another.
fn footage_in(dir: &Path, footage: &[PathBuf]) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = footage.iter().filter(|f| f.starts_with(dir) && *f != dir && f.is_dir()).cloned().collect();
    v.sort();
    v.dedup();
    let all = v.clone();
    v.retain(|f| !all.iter().any(|o| f != o && f.starts_with(o)));
    v
}

pub fn locked(exe: &Path) -> bool {
    exe.with_file_name(KEPT).exists()
}

#[cfg(windows)]
pub use win::*;

#[cfg(windows)]
mod win {
    use super::*;
    use std::ptr::{null, null_mut};
    use tracing::{info, warn};
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW, SE_FILE_OBJECT, SetNamedSecurityInfoW,
    };
    use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, PROTECTED_DACL_SECURITY_INFORMATION, UNPROTECTED_DACL_SECURITY_INFORMATION};

    fn w(s: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        s.as_ref().encode_wide().chain(Some(0)).collect()
    }

    fn why(code: u32) -> String {
        std::io::Error::from_raw_os_error(code as i32).to_string()
    }

    fn rights(path: &Path) -> Result<String, String> {
        let p = w(path);
        let (mut sd, mut text, mut len) = (null_mut(), null_mut(), 0u32);
        unsafe {
            let r = GetNamedSecurityInfoW(p.as_ptr(), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, null_mut(), null_mut(), null_mut(), null_mut(), &mut sd);
            if r != 0 {
                return Err(why(r));
            }
            let ok = ConvertSecurityDescriptorToStringSecurityDescriptorW(sd, 1, DACL_SECURITY_INFORMATION, &mut text, &mut len) != 0;
            let e = std::io::Error::last_os_error();
            LocalFree(sd);
            if !ok {
                return Err(e.to_string());
            }
            let n = (0..len as usize).take_while(|i| *text.add(*i) != 0).count();
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(text, n));
            LocalFree(text as _);
            Ok(s)
        }
    }

    /// (Windows passes them on to everything inside.)
    fn set_rights(path: &Path, sddl: &str) -> Result<(), String> {
        let (p, s) = (w(path), w(sddl));
        let (mut sd, mut dacl, mut there, mut usual) = (null_mut(), null_mut(), 0, 0);
        let above = if entries(sddl).0 { PROTECTED_DACL_SECURITY_INFORMATION } else { UNPROTECTED_DACL_SECURITY_INFORMATION };
        unsafe {
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(s.as_ptr(), 1, &mut sd, null_mut()) == 0 {
                return Err(std::io::Error::last_os_error().to_string());
            }
            // (Without a list everyone may do everything.)
            let r = if GetSecurityDescriptorDacl(sd, &mut there, &mut dacl, &mut usual) == 0 || there == 0 || dacl.is_null() {
                Err("no rights to set".to_string())
            } else {
                match SetNamedSecurityInfoW(p.as_ptr(), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION | above, null_mut(), null_mut(), dacl, null()) {
                    0 => Ok(()),
                    r => Err(why(r)),
                }
            };
            LocalFree(sd);
            r
        }
    }

    fn keep(file: &Path, k: &Kept) -> std::io::Result<()> {
        crate::sync::write_atomic(file, &serde_json::to_vec_pretty(k).unwrap_or_default())
    }

    fn kept(file: &Path) -> Option<Kept> {
        serde_json::from_slice(&std::fs::read(file).ok()?).ok()
    }

    /// (The service, once.) With many files in the data folder it takes a while: on its own thread.
    pub fn lock(exe: &Path, settings: &Path, footage: &[PathBuf]) {
        let file = exe.with_file_name(KEPT);
        let mut k = kept(&file).unwrap_or_default();
        if k.done {
            return;
        }
        if k.folders.is_empty() {
            let mut dirs: Vec<&Path> = [exe.parent(), settings.parent()].into_iter().flatten().collect();
            dirs.dedup();
            for d in &dirs {
                let others = strangers(d, exe, footage);
                if d.parent().is_none() || !others.is_empty() {
                    warn!(
                        "GAZE runs as a Windows service, but its folder {} can't be protected against other programs of this computer: it also holds what isn't GAZE's ({}). \
                         Move that elsewhere, then restart GAZE",
                        d.display(),
                        others.iter().take(5).cloned().collect::<Vec<_>>().join(", ")
                    );
                    return;
                }
            }
            let recordings = dirs.iter().flat_map(|d| footage_in(d, footage)).map(|p| (p, true));
            for (path, footage) in recordings.collect::<Vec<_>>().into_iter().chain(dirs.iter().map(|d| (d.to_path_buf(), false))) {
                match rights(&path) {
                    Ok(was) => k.folders.push(Folder { path, was, footage }),
                    Err(e) => return warn!("GAZE's folder can't be protected: {}: {e}", path.display()),
                }
            }
            // (Kept before anything changes.)
            if let Err(e) = keep(&file, &k) {
                return warn!("GAZE's folder can't be protected: {}: {e}", file.display());
            }
        }
        let began = std::time::Instant::now();
        for f in &k.folders {
            if let Err(e) = set_rights(&f.path, &if f.footage { own_rights(&f.was) } else { locked_rights(&f.was) }) {
                return warn!("GAZE's folder can't be protected: {}: {e}", f.path.display());
            }
        }
        let commands = crate::watchdog_ctl::dir(&crate::launch::data_dir(settings)).join("commands");
        let _ = std::fs::create_dir_all(&commands);
        if let Some(f) = k.folders.iter().rfind(|f| !f.footage)
            && let Err(e) = set_rights(&commands, &command_rights(&f.was))
        {
            warn!("the watchdog's icon can't leave commands: {e}");
        }
        k.done = true;
        if let Err(e) = keep(&file, &k) {
            warn!("{}: {e}", file.display());
        }
        info!("GAZE runs as a Windows service: only administrators can change its program and settings now ({:.1} s)", began.elapsed().as_secs_f32());
    }

    /// Give everyone their rights back. (As administrator; the service is gone.)
    pub fn unlock(exe: &Path) -> Result<(), String> {
        let file = exe.with_file_name(KEPT);
        let Some(k) = kept(&file) else { return Ok(()) };
        // (The commands' folder first: it then follows the folder above again.)
        for f in k.folders.iter().rev() {
            if !f.footage {
                let _ = set_rights(&f.path.join("nvr-data").join("watchdog").join("commands"), "D:");
            }
            if f.path.exists() {
                set_rights(&f.path, &old_rights(&f.was)).map_err(|e| format!("{}: {e}", f.path.display()))?;
            }
        }
        std::fs::remove_file(&file).map_err(|e| format!("{}: {e}", file.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: &str = "S-1-5-21-1-2-3-1001";

    #[test]
    fn rights_are_taken_and_given_back() {
        // A folder in the user's own: everything comes from the folder above.
        let was = format!("D:AI(A;OICIID;FA;;;SY)(A;OICIID;FA;;;BA)(A;OICIID;FA;;;{ME})");
        assert_eq!(locked_rights(&was), format!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;OW)(A;OICI;0x1200a9;;;{ME})"));
        assert_eq!(own_rights(&was), format!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;{ME})"));
        assert_eq!(command_rights(&was), format!("D:(A;;0x1200ab;;;{ME})"));
        assert_eq!(old_rights(&was), "D:");
        // One in C:\: others may read, whoever is signed in may change; and one that someone set up by hand.
        let was = "D:PAI(D;;WD;;;BU)(A;OICI;0x1200a9;;;BU)(A;;0x1301bf;;;AU)(A;OICIIO;SDGXGWGR;;;AU)(A;OICIIO;FA;;;CO)";
        let l = locked_rights(was);
        assert!(l.ends_with("(A;OICI;0x1200a9;;;BU)(A;;0x1200a9;;;AU)(A;OICIIO;0x1200a9;;;AU)") && !l.contains("CO"), "{l}");
        assert_eq!(command_rights(was), "D:(A;;0x1200ab;;;AU)(A;;0x1200ab;;;BU)");
        assert_eq!(old_rights(was), was.replace("PAI", "P"));
        assert_eq!(entries("D:AI").1.len(), 0);
        assert!(!entries("D:AI").0 && entries("D:P").0);
        // (An entry with a condition has brackets of its own.)
        assert_eq!(entries("D:(XA;;FX;;;WD;(@User.x==(1)))(A;;FA;;;SY)").1.len(), 2);
    }

    #[test]
    fn only_gazes_own_folder_is_locked_and_its_recordings_are_not() {
        let d = std::env::temp_dir().join(format!("gaze-lock-{}", std::process::id()));
        let exe = d.join("GAZE.exe");
        for f in ["nvr-data/thumbs", "go2rtc", "video/front", "video/back"] {
            std::fs::create_dir_all(d.join(f)).unwrap();
        }
        for f in ["GAZE.exe", "GAZE.old.exe", "nvr.toml", "nvr.toml.good"] {
            std::fs::write(d.join(f), "").unwrap();
        }
        let footage = [d.join("video/front"), d.join("video"), d.join("video/back"), d.join("gone"), PathBuf::from("/elsewhere"), d.clone()];
        assert_eq!(strangers(&d, &exe, &footage), Vec::<String>::new());
        assert_eq!(footage_in(&d, &footage), [d.join("video")]);
        assert_eq!(footage_in(&d, &footage[..1]), [d.join("video/front")]);
        std::fs::write(d.join("holiday.jpg"), "").unwrap();
        assert_eq!(strangers(&d, &exe, &footage), ["holiday.jpg"]);
        assert!(!locked(&exe));
        std::fs::remove_dir_all(&d).unwrap();
    }
}
