//! How GAZE ended, when it wasn't closed: nobody saw it, and what it had in memory is gone.
//!
//! * A fault in GAZE's own code (a panic) costs that one job; it goes into the log with the calls that led to it
//!   (`logs::catch_crashes`).
//! * A crash (in a graphics driver, the AI engine, GAZE itself) is the end of the whole program. What happened and where
//!   is written to `crash.txt` in the last moment, and logged at the next start.
//! * Ended by force, a power cut, a blue screen: nothing can be written then. But `running.json` is still there at the
//!   next start: it is made at every start, touched every minute, and removed when GAZE closes.
//!
//! Where: "nvwgf2umx.dll+0x1a2b3c", a part of the program and how far into it. With the symbols of a release
//! (`docs/LOGS.md`) the places in GAZE itself become lines of its code.

use crate::clock::{DateTime, Local};
use crate::sync::MutexExt;
use serde::{Deserialize, Serialize};
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use tracing::{error, warn};

/// This GAZE's `running.json`.
static NOTE: Mutex<Option<PathBuf>> = Mutex::new(None);
/// When GAZE last ran (and logged something) before this start.
static LAST_RAN: OnceLock<DateTime<Local>> = OnceLock::new();

pub fn last_ran() -> Option<DateTime<Local>> {
    LAST_RAN.get().copied()
}

#[derive(Debug, Serialize, Deserialize)]
struct Note {
    version: String,
    pid: u32,
    started: DateTime<Local>,
}

fn note_file(data: &Path) -> PathBuf {
    data.join("running.json")
}

fn crash_file(data: &Path) -> PathBuf {
    data.join("crash.txt")
}

/// GAZE starts: say how the one before ended, if it wasn't closed, and be ready to do the same for this one.
pub fn begin(data: &Path) {
    let start = Local::now() - crate::clock::Duration::from_std(crate::load::running_for()).unwrap_or_default();
    if let Some(last) = crate::logs::buffer().last_before(start) {
        let _ = LAST_RAN.set(last);
    }
    let booted = sysinfo::System::boot_time().ok().and_then(|t| DateTime::from_timestamp(t as i64, 0)).map(|t| t.with_timezone(&Local));
    match how_it_ended(data, booted) {
        Some((what, Some(record))) => error!(detail = record, "{what}"),
        Some((what, None)) => warn!("{what}"),
        None => {}
    }
    let note = note_file(data);
    let now = Note { version: env!("CARGO_PKG_VERSION").into(), pid: std::process::id(), started: Local::now() };
    match crate::sync::write_atomic(&note, &serde_json::to_vec(&now).unwrap_or_default()) {
        Ok(()) => *NOTE.locked() = Some(note),
        Err(e) => warn!("couldn't note that GAZE is running: {e}"),
    }
    #[cfg(windows)]
    if let Err(e) = win::be_ready(&crash_file(data)) {
        warn!("a crash of GAZE couldn't be written down: {e}");
    }
}

/// GAZE is still running (said every minute).
pub fn alive() {
    if let Some(note) = &*NOTE.locked() {
        let _ = std::fs::File::options().write(true).open(note).and_then(|f| f.set_modified(std::time::SystemTime::now()));
    }
}

/// GAZE closes, for whatever reason it knows itself.
pub fn closed() {
    if let Some(note) = NOTE.locked().take() {
        let _ = std::fs::remove_file(note);
    }
}

/// What to say about the GAZE before this one, if it wasn't closed; and what it wrote itself, if it crashed.
fn how_it_ended(data: &Path, booted: Option<DateTime<Local>>) -> Option<(String, Option<String>)> {
    let record = std::fs::read(crash_file(data)).map(|b| String::from_utf8_lossy(&b).trim().to_string()).unwrap_or_default();
    let note = std::fs::read(note_file(data)).ok();
    // (Its last sign of life: the crash itself, or up to a minute before the end.)
    let last = if record.is_empty() { note_file(data) } else { crash_file(data) };
    let seen: DateTime<Local> = std::fs::metadata(last).and_then(|m| m.modified()).ok().filter(|_| note.is_some() || !record.is_empty())?.into();
    let until = seen.format("%Y-%m-%d %H:%M");
    let ran = match note.and_then(|n| serde_json::from_slice::<Note>(&n).ok()) {
        Some(n) => {
            let long = (seen - n.started).to_std().unwrap_or_default();
            let long = if long.as_secs() < 60 { "less than a minute".into() } else { crate::load::in_words(long) };
            format!("GAZE {}, started {}, had run for {long}, until about {until}", n.version, n.started.format("%Y-%m-%d %H:%M"))
        }
        None => format!("it ran until about {until}"),
    };
    if let Some(what) = record.lines().next() {
        return Some((format!("GAZE crashed the last time ({ran}): {what}"), Some(record)));
    }
    let how = if booted.is_some_and(|b| b > seen) {
        "the computer has started again since: a power cut, a blue screen, or Windows didn't wait for GAZE when it shut down"
    } else {
        "something ended it (Task Manager, the watchdog, an antivirus, Windows itself), or it crashed without a trace"
    };
    Some((format!("GAZE wasn't closed the last time ({ran}): {how}"), None))
}

/// What the kinds of crash mean, in plain words.
#[cfg_attr(not(windows), allow(dead_code))]
fn kind(code: u32) -> &'static str {
    match code {
        0xC000_0005 => "it used memory that isn't there",
        0xC000_0006 => "a file it was using couldn't be read any more (the drive, or the network)",
        0xC000_001D => "the processor doesn't know an instruction (too old for this build)",
        0xC000_00FD => "too deep a recursion",
        0xC000_0094 | 0xC000_0095 => "a calculation that has no result",
        0xC000_0374 => "its memory was damaged",
        0xC000_0409 => "it stopped itself after a fault",
        0xE06D_7363 => "a fault in a C++ part that nothing dealt with",
        0xC06D_007E => "a DLL is missing",
        0xC06D_007F => "a DLL is of another version",
        0x8000_0003 => "it stopped itself (a breakpoint)",
        _ => "a crash",
    }
}

/// The calls that led here, the last one first: for a fault in GAZE's own code.
pub fn calls() -> String {
    #[cfg(windows)]
    {
        let mut out = String::from("the calls that led to it, the last one first:");
        win::know_own_place();
        win::for_each_call(|place| {
            let _ = write!(out, "\n  {place}");
        });
        out
    }
    #[cfg(not(windows))]
    {
        // (Of the lines "12: nvr::relay::…" and "at src/relay.rs:12", those about GAZE.)
        let all = std::backtrace::Backtrace::force_capture().to_string();
        let own = all.lines().map(str::trim).filter(|l| l.contains("nvr::") || l.starts_with("at ./src")).take(60);
        own.fold("the calls that led to it, the last one first:".into(), |mut out, l| {
            let _ = write!(out, "\n  {l}");
            out
        })
    }
}

#[cfg(windows)]
mod win {
    //! What Windows calls in the last moment (`crashed`) must not ask for memory or wait for anything: the crash may
    //! have been in the middle of just that. So the file is open already, the text is made in a buffer on the stack,
    //! and the names of the program's parts are read from the parts themselves.

    use std::ffi::c_void;
    use std::fmt::{Display, Formatter, Write as _};
    use std::fs::File;
    use std::io::Write as _;
    use std::path::Path;
    use std::ptr::null_mut;
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
    use std::time::Duration;
    use windows_sys::Win32::System::Diagnostics::Debug::{
        EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS, EXCEPTION_RECORD, RtlCaptureStackBackTrace, RtlPcToFileHeader, SetUnhandledExceptionFilter,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;

    static FILE: OnceLock<File> = OnceLock::new();
    /// Where this program itself begins in memory.
    static OWN: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
    const CALLS: usize = 62;

    pub fn be_ready(file: &Path) -> std::io::Result<()> {
        let f = File::create(file)?;
        let _ = FILE.set(f);
        know_own_place();
        // SAFETY: a plain Win32 call; `crashed` lives as long as the program.
        unsafe { SetUnhandledExceptionFilter(Some(crashed)) };
        Ok(())
    }

    /// (Asked beforehand: in a crash it could wait for a lock.)
    pub fn know_own_place() {
        // SAFETY: a plain Win32 call: no name stands for this program itself.
        OWN.store(unsafe { GetModuleHandleW(std::ptr::null()) }, Ordering::Relaxed);
    }

    unsafe extern "system" fn crashed(info: *const EXCEPTION_POINTERS) -> i32 {
        static BUSY: AtomicBool = AtomicBool::new(false);
        // (Another thread that crashes too waits, so that the first one can finish.)
        if BUSY.swap(true, Ordering::SeqCst) {
            std::thread::sleep(Duration::from_secs(3));
            return EXCEPTION_CONTINUE_SEARCH;
        }
        if let Some(mut file) = FILE.get() {
            // The most important first: should the rest fail, this is on the drive.
            // SAFETY: Windows gives valid pointers for as long as this function runs.
            if let Some(r) = unsafe { info.as_ref().and_then(|i| i.ExceptionRecord.as_ref()) } {
                let mut t = Text { bytes: [0; 512], len: 0 };
                let _ = writeln!(t, "{} (0x{:08X}{}) at {}", super::kind(r.ExceptionCode as u32), r.ExceptionCode, More(r), Place(r.ExceptionAddress));
                let _ = file.write_all(&t.bytes[..t.len]);
            }
            let mut t = Text { bytes: [0; 512], len: 0 };
            let _ = write!(t, "GAZE {}, after running for {} s\nthe calls that led to it, the last one first:\n", env!("CARGO_PKG_VERSION"), crate::load::running_for().as_secs());
            let _ = file.write_all(&t.bytes[..t.len]);
            for_each_call(|place| {
                let mut t = Text { bytes: [0; 512], len: 0 };
                let _ = writeln!(t, "  {place}");
                let _ = file.write_all(&t.bytes[..t.len]);
            });
            let _ = file.sync_data();
            // An instruction this processor doesn't know: which one?
            if let Some(r) = unsafe { info.as_ref().and_then(|i| i.ExceptionRecord.as_ref()) }.filter(|r| r.ExceptionCode as u32 == 0xC000_001D) {
                let mut t = Text { bytes: [0; 512], len: 0 };
                // SAFETY: the processor has just read it there; code has more after it than the longest instruction.
                let code = unsafe { std::slice::from_raw_parts(r.ExceptionAddress.cast::<u8>(), 12) };
                let _ = writeln!(t, "the instruction: {code:02x?}");
                let _ = file.write_all(&t.bytes[..t.len]);
            }
        }
        // (The other threads go on for this moment: the log's puts its last lines into the file.)
        std::thread::sleep(Duration::from_millis(500));
        EXCEPTION_CONTINUE_SEARCH
    }

    /// Text in a fixed place (what doesn't fit is left out).
    struct Text {
        bytes: [u8; 512],
        len: usize,
    }

    impl std::fmt::Write for Text {
        fn write_str(&mut self, s: &str) -> std::fmt::Result {
            let n = s.len().min(self.bytes.len() - self.len);
            self.bytes[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
            self.len += n;
            Ok(())
        }
    }

    /// What else Windows says about a crash: the memory it was about, and the error of the drive.
    struct More<'a>(&'a EXCEPTION_RECORD);

    impl Display for More<'_> {
        fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
            let r = self.0;
            let known = &r.ExceptionInformation[..(r.NumberParameters as usize).min(r.ExceptionInformation.len())];
            match (r.ExceptionCode as u32, known) {
                (0xC000_0005 | 0xC000_0006, [how, at, more @ ..]) => {
                    write!(
                        f,
                        ", {} 0x{at:x}",
                        if *how == 0 {
                            "reading"
                        } else if *how == 1 {
                            "writing"
                        } else {
                            "running"
                        }
                    )?;
                    match more.first() {
                        Some(status) => write!(f, ", error 0x{status:08X}"),
                        None => Ok(()),
                    }
                }
                _ => Ok(()),
            }
        }
    }

    /// A place in the program: "nvr.exe+0x1a2b3c".
    pub struct Place(pub *const c_void);

    impl Display for Place {
        fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
            let mut base = null_mut();
            // SAFETY: asks where the part begins that holds this address (null: none does). It takes no lock that the
            // handling of the crash hasn't already taken and given back.
            unsafe { RtlPcToFileHeader(self.0, &mut base) };
            if base.is_null() {
                return write!(f, "{:p}", self.0);
            }
            if base == OWN.load(Ordering::Relaxed) {
                f.write_str("nvr.exe")?;
            } else {
                // SAFETY: `base` is where a loaded part begins.
                match unsafe { own_name(base.cast()) } {
                    Some(name) => name.iter().try_for_each(|b| f.write_char(*b as char))?,
                    None => f.write_str("(a part without a name)")?,
                }
            }
            write!(f, "+0x{:x}", self.0 as usize - base as usize)
        }
    }

    /// The name a loaded DLL gives itself (in the list of what it offers).
    /// SAFETY: `base` must be where a loaded part begins.
    unsafe fn own_name(base: *const u8) -> Option<&'static [u8]> {
        // SAFETY: within the headers and the size the part itself states.
        unsafe {
            let u32_at = |at: usize| base.add(at).cast::<u32>().read_unaligned() as usize;
            let head = u32_at(0x3C);
            // "PE", then 20 bytes about the file, then the 64-bit kind of the rest (0x20B).
            if u32_at(head) != 0x4550 || base.add(head + 24).cast::<u16>().read_unaligned() != 0x20B {
                return None;
            }
            let (whole, lists) = (u32_at(head + 24 + 56), u32_at(head + 24 + 108));
            let offers = if lists > 0 { u32_at(head + 24 + 112) } else { 0 };
            if offers == 0 || offers + 16 > whole {
                return None;
            }
            let name = u32_at(offers + 12);
            if name == 0 || name + 64 > whole {
                return None;
            }
            let bytes = std::slice::from_raw_parts(base.add(name), 64);
            let len = bytes.iter().position(|b| *b == 0)?;
            (len > 0 && bytes[..len].iter().all(u8::is_ascii_graphic)).then_some(&bytes[..len])
        }
    }

    pub fn for_each_call(mut each: impl FnMut(Place)) {
        let mut calls = [null_mut::<c_void>(); CALLS];
        // SAFETY: the buffer has room for as many as are asked for.
        let n = unsafe { RtlCaptureStackBackTrace(1, CALLS as u32, calls.as_mut_ptr(), null_mut()) };
        calls[..n as usize].iter().for_each(|c| each(Place(*c)));
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows_sys::Win32::System::LibraryLoader::GetProcAddress;

        #[test]
        fn a_place_has_the_name_of_its_part() {
            let kernel: Vec<u16> = "kernel32.dll".encode_utf16().chain(Some(0)).collect();
            // SAFETY: a DLL every program has loaded, and a function of it.
            let sleep = unsafe { GetProcAddress(GetModuleHandleW(kernel.as_ptr()), c"Sleep".as_ptr().cast()) }.unwrap();
            let place = Place(sleep as *const c_void).to_string().to_lowercase();
            assert!(place.starts_with("kernel32.dll+0x") && place.len() > 16, "{place}");
            assert_eq!(Place(std::ptr::without_provenance(8)).to_string(), "0x8");
            assert!(crate::crash::calls().lines().count() > 3, "{}", crate::crash::calls());
        }

        /// On real Windows (the Quality checks run there): this test, run once more as a program of its own, crashes, and
        /// what it wrote is there afterwards.
        #[test]
        fn a_crash_leaves_a_record() {
            const STAND_IN: &str = "GAZE_CRASH_TEST_STAND_IN";
            if let Some(dir) = std::env::var_os(STAND_IN) {
                crate::crash::begin(Path::new(&dir));
                // SAFETY: none: this is the crash.
                unsafe { std::ptr::without_provenance_mut::<u32>(16).write_volatile(1) };
                return;
            }
            let dir = std::env::temp_dir().join(format!("gaze-crash-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let r = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["crash::win::tests::a_crash_leaves_a_record", "--exact", "--nocapture", "--test-threads=1"])
                .env(STAND_IN, &dir)
                .output()
                .unwrap();
            assert_eq!(r.status.code(), Some(0xC000_0005u32 as i32), "{r:?}");
            let (what, record) = super::super::how_it_ended(&dir, None).expect("no trace of it");
            assert!(what.contains("it used memory that isn't there (0xC0000005, writing 0x10) at nvr.exe+0x"), "{what}");
            assert!(record.unwrap().lines().filter(|l| l.contains("nvr.exe+0x")).count() > 3, "{what}");
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    #[test]
    fn says_how_the_last_one_ended() {
        let dir = std::env::temp_dir().join(format!("gaze-ended-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(how_it_ended(&dir, None), None, "the first start, or closed the last time");
        let started = Local::now() - crate::clock::Duration::hours(5);
        let note = Note { version: "1.2.3".into(), pid: 7, started };
        std::fs::write(note_file(&dir), serde_json::to_vec(&note).unwrap()).unwrap();
        let seen = SystemTime::now() - Duration::from_secs(3600);
        std::fs::File::options().write(true).open(note_file(&dir)).unwrap().set_modified(seen).unwrap();
        let (what, record) = how_it_ended(&dir, Some(Local::now() - crate::clock::Duration::hours(20))).unwrap();
        assert!(
            what.starts_with("GAZE wasn't closed the last time (GAZE 1.2.3, started ") && what.contains("had run for 4 h 0 min") && what.contains("something ended it"),
            "{what}"
        );
        assert_eq!(record, None);
        let (what, _) = how_it_ended(&dir, Some(Local::now())).unwrap();
        assert!(what.contains("the computer has started again since: a power cut"), "{what}");
        std::fs::write(crash_file(&dir), "it used memory that isn't there (0xC0000005, reading 0x0) at nvwgf2umx.dll+0x12\nGAZE 1.2.3\n").unwrap();
        let (what, record) = how_it_ended(&dir, None).unwrap();
        assert!(what.starts_with("GAZE crashed the last time (GAZE 1.2.3") && what.ends_with("at nvwgf2umx.dll+0x12"), "{what}");
        assert!(record.unwrap().ends_with("GAZE 1.2.3"));
        // A note that can't be read says at least until when it ran.
        std::fs::write(note_file(&dir), "").unwrap();
        std::fs::remove_file(crash_file(&dir)).unwrap();
        assert!(how_it_ended(&dir, None).unwrap().0.contains("(it ran until about "));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn tells_the_calls_of_a_fault() {
        assert!(calls().contains(if cfg!(windows) { "nvr" } else { "tells_the_calls_of_a_fault" }), "{}", calls());
    }
}
