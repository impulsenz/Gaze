//! Why Windows refused something, in words that help from afar: a file that can't be written, a folder that can't be
//! reached, a program that can't be started.
//!
//! The error itself is short, and in the language of that computer ("Der angegebene Netzwerkname ist nicht mehr
//! verfügbar. (os error 64)"). So the log and the page's answers say what its number means (`explained`: one place for
//! every message there is). What is behind it (another program has the file, the drive was unplugged) is different on
//! every computer: where a file or folder is at hand, that is looked up there and then (`file`).

use std::borrow::Cow;
use std::fmt::Display;
use std::io::{Error, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// A text with what the numbers of Windows' errors in it mean: "(os error 64: the connection … was lost)", and from
/// ffmpeg's encrypted connections, which Windows makes: "Creating security context failed (0x80090325: …)".
pub fn explained(text: &str) -> Cow<'_, str> {
    if cfg!(windows) { with_meanings(text) } else { text.into() }
}

/// An error with all its reasons, `explained`. (Each once: some errors say their reason themselves, and "{:#}" would then say it twice.)
pub fn whole(e: &anyhow::Error) -> String {
    let mut out = String::new();
    for why in e.chain().map(|e| e.to_string()) {
        if !out.ends_with(&why) {
            out += if out.is_empty() { "" } else { ": " };
            out += &why;
        }
    }
    explained(&out).into_owned()
}

fn with_meanings(text: &str) -> Cow<'_, str> {
    let (mut out, mut done) = (String::new(), 0);
    for (i, _) in text.match_indices('(') {
        let rest = &text[i + 1..];
        let number = &rest[..rest.find(')').unwrap_or(0)];
        let known = match number.strip_prefix("0x") {
            Some(hex) => u32::from_str_radix(hex, 16).ok().and_then(encrypted),
            None => number.strip_prefix("os error ").and_then(|n| n.parse().ok()).and_then(meaning),
        };
        if let Some(m) = known {
            let end = i + 1 + number.len();
            out.push_str(&text[done..end]);
            out.push_str(": ");
            out.push_str(m);
            done = end;
        }
    }
    if out.is_empty() { text.into() } else { (out + &text[done..]).into() }
}

/// An error in a step with a file or folder, with what this computer tells about that.
pub fn file(e: &Error, path: &Path) -> String {
    let text = e.to_string();
    let known = explained(&text);
    match about(e, path) {
        Some(more) => format!("{known} ({more})"),
        None => known.into_owned(),
    }
}

/// For `map_err`: "couldn't write C:\…: …".
pub fn failed(what: impl Display, path: &Path) -> impl FnOnce(Error) -> anyhow::Error {
    move |e| anyhow::anyhow!("{what} {}: {}", path.display(), file(&e, path))
}

/// Can GAZE save something in this folder?
pub fn writable(dir: &Path) -> std::io::Result<()> {
    let probe = dir.join(".nvr-write-test");
    let r = std::fs::write(&probe, b"ok");
    let _ = std::fs::remove_file(&probe);
    r
}

/// How fast this folder's drive takes something just now: "its drive takes 43 MB/s". (Of a recording that couldn't keep
/// up: is it the drive, or the computer?)
pub async fn speed(dir: &Path) -> String {
    const SIZE: usize = 4_000_000;
    const LONGEST: Duration = Duration::from_secs(3);
    // (One at a time, or they would measure each other. And a drive that is too slow for all cameras has enough to do:
    // what was found for one of them holds for the others, whose folders are next to it.)
    static LAST: tokio::sync::Mutex<Option<(PathBuf, Instant, String)>> = tokio::sync::Mutex::const_new(None);
    let place = dir.parent().unwrap_or(dir);
    let mut last = LAST.lock().await;
    if let Some((_, _, said)) = last.as_ref().filter(|(p, at, _)| p == place && at.elapsed() < Duration::from_secs(60)) {
        return said.clone();
    }
    let probe = dir.join(".nvr-write-test");
    let write = move || {
        use std::io::Write;
        // (Not zeros: a compressed folder makes nothing of them.)
        let mut n = 0x9E37_79B9u32;
        let data: Vec<u8> = std::iter::repeat_with(|| {
            n = n.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (n >> 24) as u8
        })
        .take(SIZE)
        .collect();
        let started = Instant::now();
        // (On the drive for real, not only in Windows' memory.)
        let r = std::fs::File::create(&probe).and_then(|mut f| f.write_all(&data).and_then(|()| f.sync_data()));
        let took = started.elapsed();
        let _ = std::fs::remove_file(&probe);
        r.map(|()| SIZE as f64 / 1e6 / took.as_secs_f64())
    };
    let said = match tokio::time::timeout(LONGEST, tokio::task::spawn_blocking(write)).await {
        Ok(Ok(Ok(rate))) => format!("its drive takes {rate:.1} MB/s"),
        Err(_) => format!("its drive takes less than {:.1} MB/s", SIZE as f64 / 1e6 / LONGEST.as_secs_f64()),
        // (That goes for this folder alone.)
        Ok(Ok(Err(e))) => return format!("its drive takes nothing: {}", explained(&e.to_string())),
        Ok(Err(e)) => return format!("its drive couldn't be measured: {e}"),
    };
    *last = Some((place.into(), Instant::now(), said.clone()));
    said
}

/// What is wrong with a folder.
#[derive(Debug, PartialEq)]
pub struct Fault {
    pub why: String,
    /// Its drive is full.
    pub full: bool,
}

/// A program broke off that was writing into this folder: is it the folder's fault, or that of its drive? `said`: the
/// program's own words. (On Windows it only says "Invalid argument" for most of what can happen to a drive.)
pub async fn place(dir: &Path, said: &str) -> Option<Fault> {
    // (On a drive that hangs a look may never end: not one more with every try.)
    static LOOKS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(8);
    let (d, no_space) = (dir.to_path_buf(), said.contains("No space left on device"));
    let look = async {
        let one = LOOKS.acquire().await;
        tokio::task::spawn_blocking(move || {
            let _one = one;
            look_at(&d, no_space)
        })
        .await
    };
    match tokio::time::timeout(Duration::from_secs(3), look).await {
        Ok(found) => found.ok().flatten(),
        Err(_) => Some(Fault { why: format!("{} gives no answer: its drive is asleep or failing, or the network is down", dir.display()), full: false }),
    }
}

fn look_at(dir: &Path, no_space: bool) -> Option<Fault> {
    let (free, total) = crate::sysmon::disk_space(dir).unwrap_or((0, 0));
    let room = if total > 0 { format!(", {:.1} GB free of {:.0} GB", free as f64 / 1e9, total as f64 / 1e9) } else { String::new() };
    let fault = |why: String, full: bool| Some(Fault { why, full });
    if total > 0 && free < 20_000_000 || no_space && free < 1_000_000_000 {
        return fault(format!("the drive is full: {}{room}", dir.display()), true);
    }
    if no_space {
        return fault(format!("{} takes no more{room}: is a limit (quota) set there?", dir.display()), false);
    }
    // (Asked about a file in it: then a folder that is gone is said to be.)
    let e = writable(dir).err()?;
    fault(format!("GAZE can't save in {}: {}", dir.display(), file(&e, &dir.join("a file"))), false)
}

fn about(e: &Error, path: &Path) -> Option<String> {
    match e.kind() {
        // Which part of the way there is missing: the file, a folder, or the whole drive?
        ErrorKind::NotFound | ErrorKind::NotADirectory => {
            let gone = path.ancestors().take_while(|p| !p.as_os_str().is_empty() && !p.exists()).last()?;
            Some(if gone.parent().is_none() {
                format!("{} isn't there at all: is the drive connected, and does it still have this letter?", gone.display())
            } else if gone == path {
                "the folder it should be in is there".into()
            } else {
                format!("the folder {} isn't there", gone.display())
            })
        }
        ErrorKind::StorageFull | ErrorKind::QuotaExceeded => {
            let (free, total) = crate::sysmon::disk_space(path)?;
            Some(format!("{:.1} GB of {:.0} GB are free there", free as f64 / 1e9, total as f64 / 1e9))
        }
        ErrorKind::InvalidFilename => Some(format!("it has {} letters", path.as_os_str().len())),
        // Access denied (also when another file is to take the place of one that a program has open), or in use.
        _ if matches!(e.raw_os_error(), Some(5 | 32 | 33 | 1224)) => {
            let users = users(path);
            if !users.is_empty() {
                return Some(format!("in use by {}", users.join(", ")));
            }
            let read_only = std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().readonly());
            read_only.then(|| "the file is marked as read-only".into())
        }
        _ => None,
    }
}

/// The programs that have this file open: "OneDrive (process 4711)".
#[cfg(not(windows))]
fn users(_: &Path) -> Vec<String> {
    Vec::new()
}

#[cfg(windows)]
fn users(path: &Path) -> Vec<String> {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null;
    use windows_sys::Win32::System::RestartManager::{CCH_RM_SESSION_KEY, RM_PROCESS_INFO, RmEndSession, RmGetList, RmRegisterResources, RmStartSession};
    let Ok(path) = std::path::absolute(path) else { return Vec::new() };
    let name: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut found = vec![RM_PROCESS_INFO::default(); 32];
    let (mut needed, mut n, mut reasons) = (0, found.len() as u32, 0);
    let mut session = 0;
    let mut key = [0u16; CCH_RM_SESSION_KEY as usize + 1];
    // SAFETY: plain Win32 calls on buffers that live as long as they do, of the length that is given with them. (The
    // Restart Manager is what an installer asks before it replaces a file. It is only asked here, never told to act.)
    let told = unsafe {
        if RmStartSession(&mut session, 0, key.as_mut_ptr()) != 0 {
            return Vec::new();
        }
        let told = RmRegisterResources(session, 1, &name.as_ptr(), 0, null(), 0, null()) == 0 && RmGetList(session, &mut needed, &mut n, found.as_mut_ptr(), &mut reasons) == 0;
        RmEndSession(session);
        told
    };
    let one = |p: &RM_PROCESS_INFO| {
        let end = p.strAppName.iter().position(|c| *c == 0).unwrap_or(p.strAppName.len());
        let (name, pid) = (String::from_utf16_lossy(&p.strAppName[..end]), p.Process.dwProcessId);
        if pid == std::process::id() { "GAZE itself".into() } else { format!("{name} (process {pid})") }
    };
    if told { found.iter().take(n as usize).map(one).collect() } else { Vec::new() }
}

/// What the number of an error means, where the words Windows has for it don't help ("The specified network name is no
/// longer available"). From 10000 on: of its network.
pub fn meaning(code: i32) -> Option<&'static str> {
    Some(match code {
        8 | 14 | 1450 | 1455 => "Windows has no memory left: too many programs, or its paging file is too small or on a full drive",
        19 => "the drive is write-protected",
        21 => "the drive isn't ready: it is still starting, or empty",
        23 | 27 | 31 | 483 | 1117 => "the drive reports a fault: it, its cable or its case may be failing",
        32 | 33 => "another program is using it",
        39 | 112 => "the drive is full",
        53 | 1231 | 1232 => "that computer or NAS can't be reached: it is off, or the network is down",
        55 | 433 | 1006 | 1167 => "the drive was unplugged, or switched itself off",
        58 | 59 | 64 | 240 | 1236 => "the connection to that computer or NAS was lost",
        65 | 86 | 1326 | 1327 | 1328 | 1331 | 1385 | 1907 | 1909 => "that computer or NAS doesn't accept the user name and password Windows signs in with",
        67 => "that computer or NAS has no shared folder of this name",
        71 => "that computer lets no more others in at once",
        121 => "the drive or the network gave no answer in time",
        123 => "Windows doesn't allow a character in this name",
        126 | 127 | 14001 => "a DLL it needs is missing, or of another version",
        193 | 216 => "it isn't a program for this Windows, or it is damaged",
        206 => "Windows doesn't allow a path as long as this",
        225 | 226 => "an antivirus stopped it: it takes this file for dangerous",
        362 | 363 | 389 | 395 | 404 => "it lies in a folder that is copied to the internet (OneDrive or another), and that program doesn't give it out",
        740 | 1314 => "it needs administrator rights",
        1005 | 1392 | 1393 => "what is stored on the drive is damaged: check the drive (chkdsk)",
        1219 => "Windows is signed in to that computer or NAS under another name already",
        1222 => "this computer has no network",
        1260 => "a policy of this computer forbids it",
        1272 => "Windows doesn't let anybody into a shared folder without a name and password: give the folder an account on that computer or NAS",
        4551 => "Smart App Control or a policy of this computer doesn't let it run",
        10013 => "not allowed: a firewall or an antivirus, or Windows keeps this port for something else (Hyper-V, Docker)",
        10048 => "another program uses this port",
        10049 => "this computer doesn't have that address, or it isn't possible",
        10050 | 10051 | 10065 => "there is no way to that address: this computer has no network, or it is another one",
        10053 | 10054 => "the other end, or something in between, ended the connection",
        10055 => "Windows has no room or no ports left for more connections",
        10060 => "no answer in time: it is off, its address changed, or a firewall is in between",
        10061 => "the device answered, but nothing listens on that port",
        11001 | 11004 => "there is nothing by that name: a typing mistake, or the DNS server doesn't know it",
        11002 | 11003 => "the DNS server (often the router) didn't answer",
        _ => return None,
    })
}

/// Why no encrypted connection came about (SEC_E_…, CRYPT_E_… and CERT_E_…).
fn encrypted(code: u32) -> Option<&'static str> {
    Some(match code {
        0x8009_0325 | 0x800B_0109 => "its certificate is one it made itself: no authority this computer trusts vouches for it",
        0x8009_0322 | 0x800B_010F => "its certificate is for another name",
        0x8009_0327 => "something is wrong with its certificate",
        0x8009_0328 | 0x800B_0101 => "its certificate has run out, or the clock of this computer is wrong",
        0x8009_2010 => "its certificate was withdrawn",
        0x8009_2012 | 0x8009_2013 => {
            "Windows couldn't find out whether its certificate was withdrawn: this computer has no way to the internet, or the certificate doesn't say where to ask"
        }
        0x8009_0331 => "it knows only old kinds of encryption that this Windows doesn't use any more",
        0x8009_0308 | 0x8009_0326 => "what answers there isn't an encrypted connection: the port may be the one without encryption",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn measures_what_a_drive_takes() {
        let drive = std::env::temp_dir().join(format!("gaze-speed-{}", std::process::id()));
        let dir = drive.join("a");
        std::fs::create_dir_all(&dir).unwrap();
        let said = speed(&dir).await;
        let rate: f64 = said.strip_prefix("its drive takes ").and_then(|r| r.strip_suffix(" MB/s")).and_then(|r| r.parse().ok()).unwrap_or_else(|| panic!("{said}"));
        assert!(rate > 0.0, "{said}");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "nothing is left there");
        assert_eq!(speed(&drive.join("b")).await, said, "the folder next to it is on the same drive");
        std::fs::remove_dir_all(&drive).unwrap();
        let nowhere = speed(&drive.join("not").join("there")).await;
        assert!(nowhere.starts_with("its drive takes nothing: "), "{nowhere}");
        assert_eq!(speed(&drive.join("b")).await, said, "that goes for its folder alone");
    }

    #[test]
    fn says_what_is_missing() {
        let dir = std::env::temp_dir().join(format!("gaze-oswhy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let why = |p: &Path| file(&std::fs::read(p).unwrap_err(), p);
        assert!(why(&dir.join("a.txt")).ends_with("(the folder it should be in is there)"));
        let far = dir.join("b").join("c").join("a.txt");
        assert!(why(&far).ends_with(&format!("(the folder {} isn't there)", dir.join("b").display())), "{}", why(&far));
        let said = failed("couldn't read", &far)(std::fs::read(&far).unwrap_err()).to_string();
        assert!(said.starts_with(&format!("couldn't read {}: ", far.display())), "{said}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn looks_at_the_place_itself() {
        let dir = std::env::temp_dir().join(format!("gaze-place-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(place(&dir, "Conversion failed!").await, None, "nothing is wrong with it");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "it leaves nothing there");
        let Fault { why, full } = place(&dir, "[out#0/segment @ 0x55] Error muxing a packet: No space left on device").await.unwrap();
        assert!(if full { why.starts_with("the drive is full: ") } else { why.contains(" takes no more, ") }, "{why}");
        std::fs::remove_dir_all(&dir).unwrap();
        let Fault { why, full } = place(&dir, "Invalid argument").await.unwrap();
        assert!(!full && why.starts_with(&format!("GAZE can't save in {}: ", dir.display())) && why.contains("isn't there"), "{why}");
    }

    #[test]
    fn says_every_reason_once() {
        use anyhow::Context;
        /// It says its reason itself, and gives it as its source too.
        #[derive(Debug)]
        struct Refused(Error);
        impl std::fmt::Display for Refused {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "refused: {}", self.0)
            }
        }
        impl std::error::Error for Refused {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                Some(&self.0)
            }
        }
        let e = Err::<(), _>(Refused(Error::other("busy"))).context("sending").unwrap_err();
        assert_eq!((format!("{e:#}"), whole(&e)), ("sending: refused: busy: busy".into(), "sending: refused: busy".into()));
        assert_eq!(whole(&anyhow::anyhow!("a").context("b").context("c")), "c: b: a");
    }

    #[test]
    fn knows_what_the_numbers_mean() {
        assert!(meaning(1272).unwrap().contains("account"));
        assert_eq!(meaning(112), Some("the drive is full"));
        assert_eq!(meaning(5), None, "the words of Windows say it");
        let said = with_meanings("a.txt: Le lecteur est protégé. (os error 19); again (os error 5), (os error 19)");
        let what = "the drive is write-protected";
        assert_eq!(said, format!("a.txt: Le lecteur est protégé. (os error 19: {what}); again (os error 5), (os error 19: {what})"));
        assert_eq!(with_meanings(&said), said, "once is enough");
        assert_eq!((with_meanings("all is well"), with_meanings("(os error 99999999999)")), ("all is well".into(), "(os error 99999999999)".into()));
        // (As ffmpeg says it.)
        let said = with_meanings("Creating security context failed (0x80090325)");
        assert!(said.starts_with("Creating security context failed (0x80090325: its certificate is one it made itself") && said.ends_with(')'), "{said}");
        assert_eq!(with_meanings(&said), said, "once is enough");
        for as_it_is in ["(0x7f3a)", "(0x", "((os error 5)", "no end (os error 19", "é(ü)"] {
            assert!(matches!(with_meanings(as_it_is), Cow::Borrowed(t) if t == as_it_is));
        }
    }

    #[cfg(windows)]
    #[test]
    fn says_who_has_the_file() {
        use std::os::windows::fs::OpenOptionsExt;
        let path = std::env::temp_dir().join(format!("gaze-in-use-{}.txt", std::process::id()));
        // (Nobody else may open it meanwhile.)
        let held = std::fs::File::options().write(true).create(true).truncate(true).share_mode(0).open(&path).unwrap();
        let said = file(&std::fs::read(&path).unwrap_err(), &path);
        assert!(said.ends_with("(os error 32: another program is using it) (in use by GAZE itself)"), "{said}");
        // (Nor put another file in its place.)
        let said = file(&crate::sync::write_atomic(&path, b"x").unwrap_err(), &path);
        assert!(said.ends_with("(in use by GAZE itself)"), "{said}");
        drop(held);
        std::fs::remove_file(&path).unwrap();
        let gone = Path::new("Q:\\not\\there.txt");
        let said = file(&std::fs::read(gone).unwrap_err(), gone);
        assert!(said.contains("Q:\\ isn't there at all"), "{said}");
    }
}
