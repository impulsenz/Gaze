//! How busy the computer is right now, so work can go where there is room:
//! background jobs wait while the CPU is busy, the built-in AI checks less
//! often under heavy load, and video decoding for motion detection moves
//! between the CPU and the GPU depending on which one has capacity.
//!
//! Also how GAZE starts other programs (ffmpeg, go2rtc…): `cmd` (no console
//! window) and `spawn_tied` (the program ends when GAZE ends, however it ends).

use crate::sync::MutexExt;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::Instant;

static CPU: AtomicU32 = AtomicU32::new(0);
/// GPU % + 1 (0 = unknown).
static GPU: AtomicU32 = AtomicU32::new(0);

/// Memory in use %, and what GAZE and its programs use of it (MB).
static MEMORY: (AtomicU32, AtomicU64) = (AtomicU32::new(0), AtomicU64::new(0));
/// Programs GAZE has running.
static PROGRAMS: AtomicU32 = AtomicU32::new(0);

pub fn update(cpu: f32, gpu: Option<f32>) {
    CPU.store(cpu.round() as u32, Ordering::Relaxed);
    GPU.store(gpu.map(|g| g.round() as u32 + 1).unwrap_or(0), Ordering::Relaxed);
}

pub fn update_memory(used_percent: f32, own_bytes: u64, programs: u32) {
    MEMORY.0.store(used_percent.round() as u32, Ordering::Relaxed);
    MEMORY.1.store(own_bytes >> 20, Ordering::Relaxed);
    PROGRAMS.store(programs, Ordering::Relaxed);
}

static STARTED: std::sync::LazyLock<Instant> = std::sync::LazyLock::new(Instant::now);

/// How long GAZE has been running.
pub fn running_for() -> std::time::Duration {
    STARTED.elapsed()
}

/// The computer at this moment, for the log: "computer: processor 12 %, graphics 3 %, memory 41 % (GAZE and its 9
/// programs 1.2 GB); GAZE running for 3 h 12 min".
pub fn now() -> String {
    let (busy, up) = (busy(), in_words(running_for()));
    let (mb, programs) = (MEMORY.1.load(Ordering::Relaxed), PROGRAMS.load(Ordering::Relaxed));
    let own = if mb == 0 { String::new() } else { format!(" (GAZE and its {programs} programs {:.1} GB)", mb as f64 / 1024.0) };
    format!("computer: {busy}{own}; GAZE running for {up}")
}

/// Only how busy it is: "processor 12 %, graphics 3 %, memory 41 %".
pub fn busy() -> String {
    if MEMORY.1.load(Ordering::Relaxed) == 0 {
        return "no readings yet".into();
    }
    let gpu = gpu().map_or(String::new(), |g| format!("graphics {g} %, "));
    format!("processor {} %, {gpu}memory {} %", cpu(), MEMORY.0.load(Ordering::Relaxed))
}

/// A time as one says it: "0.4 s", "2 min 5 s", "3 h 12 min", "4 days 3 h".
pub fn in_words(t: std::time::Duration) -> String {
    let s = t.as_secs();
    match s {
        0..10 => format!("{:.1} s", t.as_secs_f64()),
        10..60 => format!("{s} s"),
        60..3600 => format!("{} min {} s", s / 60, s % 60),
        3600..86_400 => format!("{} h {} min", s / 3600, s % 3600 / 60),
        _ => format!("{} day{} {} h", s / 86_400, if s < 172_800 { "" } else { "s" }, s % 86_400 / 3600),
    }
}

pub fn cpu() -> u32 {
    CPU.load(Ordering::Relaxed)
}

pub fn gpu() -> Option<u32> {
    match GPU.load(Ordering::Relaxed) {
        0 => None,
        g => Some(g - 1),
    }
}

/// Smart load balancing (Settings → GPU acceleration).
static BALANCE: AtomicBool = AtomicBool::new(true);
/// Video jobs started on the CPU because the GPU was busy.
static MOVED: AtomicU64 = AtomicU64::new(0);

pub fn set_balance(on: bool) {
    BALANCE.store(on, Ordering::Relaxed);
}

pub fn balance() -> bool {
    BALANCE.load(Ordering::Relaxed)
}

pub fn moved_to_cpu() -> u64 {
    MOVED.load(Ordering::Relaxed)
}

/// Is the GPU too busy for new video work while the CPU has room? Counts
/// (and logs) the job `what` as moved to the CPU when so.
pub fn gpu_too_busy(what: &str) -> bool {
    let busy = balance() && gpu().is_some_and(|g| g >= 85) && cpu() < 75;
    if busy {
        MOVED.fetch_add(1, Ordering::Relaxed);
        tracing::info!("load balancing: GPU at {}%, {what} runs on the CPU (CPU {}%)", gpu().unwrap_or(0), cpu());
    }
    busy
}

/// Video work moved off the GPU (see [`gpu_too_busy`]) goes back once the
/// GPU has been quiet (under 50 %) for a minute, so the CPU is free again.
/// Asked every few seconds by the job that moved.
#[derive(Default)]
pub struct BackToGpu {
    since: Option<Instant>,
}

impl BackToGpu {
    pub fn ready(&mut self, what: &str) -> bool {
        if !(balance() && gpu().is_some_and(|g| g < 50)) {
            self.since = None;
            return false;
        }
        if self.since.get_or_insert_with(Instant::now).elapsed() < std::time::Duration::from_secs(60) {
            return false;
        }
        self.since = None;
        tracing::info!("load balancing: GPU quiet ({}%), {what} moves back to the GPU", gpu().unwrap_or(0));
        true
    }
}

/// Wait (up to `max`) while the CPU is busier than `limit` %.
pub async fn wait_for_cpu(limit: u32, max: std::time::Duration) {
    let start = Instant::now();
    while cpu() > limit && start.elapsed() < max {
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    }
}

/// How much to stretch the built-in AI's check interval: 1× normally, more
/// when the processor is overloaded (the AI only adds to the backlog then).
pub fn ai_slowdown() -> f64 {
    match cpu() {
        0..=80 => 1.0,
        81..=90 => 2.0,
        _ => 4.0,
    }
}

/// Where a small (sub-stream) decoder should run.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Pick {
    Cpu,
    Gpu,
}

/// Decide CPU or GPU for decoding sub-streams. The CPU is normally cheaper
/// for small streams; the GPU takes over when the CPU is struggling and
/// the GPU has room, and gives the work back when the GPU is the busy one.
pub fn pick_decoder(current: Pick) -> Pick {
    let (c, g) = (cpu(), gpu());
    match current {
        Pick::Cpu if c >= 85 && g.is_none_or(|g| g < 60) => Pick::Gpu,
        Pick::Gpu if g.is_some_and(|g| g >= 90) && c < 60 => Pick::Cpu,
        p => p,
    }
}

/// A command that never opens a console window on Windows (GAZE runs
/// without one, so every ffmpeg would otherwise flash a black window).
pub fn cmd(program: impl AsRef<std::ffi::OsStr>) -> tokio::process::Command {
    #[allow(unused_mut)]
    let mut c = tokio::process::Command::new(program);
    #[cfg(windows)]
    c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    c
}

/// The same for programs run and waited on outside tokio.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn std_cmd(program: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    #[allow(unused_mut)]
    let mut c = std::process::Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c
}

/// Start a program that must end with GAZE: the recorders, go2rtc, live view, the AI's pictures, live streaming,
/// the voices, the readings. `kill_on_drop` ends it when GAZE closes normally; on Windows it also joins a job
/// object that Windows ends when GAZE ends any other way (a crash, Task Manager, the watchdog's restart). Left
/// running, an old recorder kept writing the same clock-aligned files beside the new one after a restart and held
/// a second connection to the camera (WP-1). What must outlive GAZE (the watchdog, the updater, the uninstaller,
/// GAZE starting itself again, a browser or folder window) is started with plain `spawn`; programs GAZE waits
/// for (`output`) end on their own.
pub trait SpawnTied {
    type Child;
    fn spawn_tied(&mut self) -> std::io::Result<Self::Child>;
}

impl SpawnTied for tokio::process::Command {
    type Child = tokio::process::Child;
    fn spawn_tied(&mut self) -> std::io::Result<tokio::process::Child> {
        let child = self.spawn()?;
        #[cfg(windows)]
        if let Some(h) = child.raw_handle() {
            tie(h);
        }
        Ok(child)
    }
}

impl SpawnTied for std::process::Command {
    type Child = std::process::Child;
    fn spawn_tied(&mut self) -> std::io::Result<std::process::Child> {
        let child = self.spawn()?;
        #[cfg(windows)]
        tie(std::os::windows::io::AsRawHandle::as_raw_handle(&child));
        Ok(child)
    }
}

/// Put a program GAZE started into GAZE's job, and into one of its own. If it can't be done the program still runs, as
/// before (recording never depends on this).
#[cfg(windows)]
fn tie(process: std::os::windows::io::RawHandle) {
    // One job for the whole of GAZE, made the first time, whose handle is never closed (nor inherited by the programs):
    // when GAZE ends, Windows closes it and ends everything in it.
    static GAZE: std::sync::OnceLock<Option<job::Job>> = std::sync::OnceLock::new();
    static WARNED: AtomicBool = AtomicBool::new(false);
    let gaze = GAZE.get_or_init(|| {
        job::Job::new().inspect_err(|e| tracing::warn!("programs GAZE starts can't be tied to it (job object: {e}): they may keep running if GAZE is ended by force")).ok()
    });
    let Some(gaze) = gaze else { return };
    let process = process as windows_sys::Win32::Foundation::HANDLE;
    if let Err(why) = gaze.add(process) {
        // (A program that has already ended can't join, and nothing is left running.)
        // SAFETY: the handle is owned by the program's Child, which the caller holds (opened by CreateProcess with full
        // access, so it can be waited on too).
        let ended = unsafe { windows_sys::Win32::System::Threading::WaitForSingleObject(process, 0) } == windows_sys::Win32::Foundation::WAIT_OBJECT_0;
        if !ended && !WARNED.swap(true, Ordering::Relaxed) {
            tracing::warn!("a program GAZE started couldn't be tied to it ({why}): it may keep running if GAZE is ended by force");
        }
        return;
    }
    job::end_with(process);
}

/// Windows' jobs: groups of programs that Windows ends together. What a program in one starts is in it too.
#[cfg(windows)]
mod job {
    use windows_sys::Win32::Foundation::{CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::{CloseThreadpoolWait, CreateThreadpoolWait, GetCurrentProcess, PTP_CALLBACK_INSTANCE, PTP_WAIT, SetThreadpoolWait};

    /// A handle this module closes. For a job: that ends every program in it.
    struct Handle(HANDLE);
    // (A handle to a kernel object: usable from any thread.)
    unsafe impl Send for Handle {}
    unsafe impl Sync for Handle {}
    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: it was opened by this module and is closed once.
            unsafe { CloseHandle(self.0) };
        }
    }

    pub struct Job(Handle);

    impl Job {
        pub fn new() -> std::io::Result<Job> {
            // SAFETY: plain Win32 calls; the limits structure lives across the call and its size is passed with it.
            unsafe {
                let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if h.is_null() {
                    return Err(std::io::Error::last_os_error());
                }
                let job = Job(Handle(h));
                let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let size = std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
                if SetInformationJobObject(h, JobObjectExtendedLimitInformation, (&raw const info).cast(), size) == 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(job)
            }
        }

        /// (`process`: a program that is held by its Child.)
        pub fn add(&self, process: HANDLE) -> std::io::Result<()> {
            // SAFETY: both handles are valid.
            if unsafe { AssignProcessToJobObject(self.0.0, process) } == 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) }
        }
    }

    /// When this program ends, however it does, what it had started itself ends too. The ffmpeg of Chocolatey and Scoop is
    /// a small program that starts the real one: ending that alone left the real one connected to the camera, and go2rtc's
    /// own ffmpegs stayed when it was started again.
    pub fn end_with(process: HANDLE) {
        /// A job of its own (inside GAZE's), closed when the program has ended; and this wait's own handle to the program.
        type Waiting = (Job, Handle);
        unsafe extern "system" fn ended(_: PTP_CALLBACK_INSTANCE, waiting: *mut core::ffi::c_void, wait: PTP_WAIT, _: u32) {
            // SAFETY: made below, for this one call.
            unsafe {
                drop(Box::from_raw(waiting.cast::<Waiting>()));
                CloseThreadpoolWait(wait);
            }
        }
        let Ok(job) = Job::new() else { return };
        // SAFETY: plain Win32 calls on valid handles. `waiting` belongs to the wait from `SetThreadpoolWait` on, and isn't
        // touched here after that. A job that is dropped before is still empty, so that ends nothing.
        unsafe {
            let (gaze, mut own) = (GetCurrentProcess(), std::ptr::null_mut());
            if DuplicateHandle(gaze, process, gaze, &mut own, 0, 0, DUPLICATE_SAME_ACCESS) == 0 {
                return;
            }
            let waiting: *mut Waiting = Box::into_raw(Box::new((job, Handle(own))));
            let wait = CreateThreadpoolWait(Some(ended), waiting.cast(), std::ptr::null());
            if wait == 0 {
                drop(Box::from_raw(waiting));
                return;
            }
            // (If it can't join, the job stays empty and ends nothing.)
            let _ = (*waiting).0.add(process);
            SetThreadpoolWait(wait, own, std::ptr::null());
        }
    }
}

/// Lower the priority of a background ffmpeg (previews, thumbnails), so it
/// never slows down recording or live view. (Recording's own stay at normal
/// priority. A step above it was measured on Windows with three videos being
/// made on four cores: no more was recorded, and a camera's first picture
/// came after 3.2 s instead of 3.6.)
pub fn background(cmd: &mut tokio::process::Command) -> &mut tokio::process::Command {
    #[cfg(windows)]
    {
        const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(BELOW_NORMAL_PRIORITY_CLASS | CREATE_NO_WINDOW);
    }
    cmd
}

/// Reading recordings' details (picture size, time-lapse ready?) from the
/// disk: a few at a time for the whole server. Many at once made a hard
/// drive jump between them, and the video being watched waited behind them
/// (on a NAS, a few at a time still hides the network's delay).
static DISK_SLOTS: std::sync::Mutex<usize> = std::sync::Mutex::new(0);
static DISK_FREE: std::sync::Condvar = std::sync::Condvar::new();
pub const DISK_READERS: usize = 3;

pub struct DiskSlot;
impl Drop for DiskSlot {
    fn drop(&mut self) {
        *DISK_SLOTS.locked() -= 1;
        DISK_FREE.notify_one();
    }
}
/// Wait for a turn to read from the disk (blocking threads only).
pub fn disk_slot() -> DiskSlot {
    let mut n = DISK_SLOTS.locked();
    while *n >= DISK_READERS {
        n = DISK_FREE.wait(n).unwrap();
    }
    *n += 1;
    DiskSlot
}

/// WP-1 on real Windows (the Quality checks run there): a program tied to GAZE ends when GAZE is ended by force.
/// The test runs this test binary again as a stand-in "GAZE" that starts two tied programs (one each way), ends that
/// stand-in by force, and checks both programs end too.
#[cfg(all(test, windows))]
mod tied_tests {
    use super::SpawnTied;
    use std::io::{BufRead, BufReader};
    use std::time::Duration;
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};

    const STAND_IN: &str = "GAZE_TIED_TEST_STAND_IN";

    /// Has the program with this id ended (within `wait`)?
    fn ended(pid: u32, wait: Duration) -> bool {
        // SAFETY: plain Win32 calls on a handle opened and closed here.
        unsafe {
            let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
            if h.is_null() {
                return true; // (gone already)
            }
            let r = WaitForSingleObject(h, wait.as_millis() as u32);
            CloseHandle(h);
            r == WAIT_OBJECT_0
        }
    }

    fn ping() -> std::process::Command {
        let mut c = super::std_cmd("ping");
        c.args(["-n", "120", "127.0.0.1"]).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null());
        c
    }

    /// The ping that this program has started.
    fn ping_of(starter: u32) -> Option<u32> {
        let mut sys = sysinfo::System::new().unwrap();
        sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
        let is = |p: &sysinfo::Process| p.parent().is_some_and(|p| p.as_u32() == starter) && p.name().to_string_lossy().to_lowercase().starts_with("ping");
        sys.processes().iter().find(|(_, p)| is(p)).map(|(pid, _)| pid.as_u32())
    }

    /// An ffmpeg that is only a starter of the real one (Chocolatey's, Scoop's): the real one ends with it, whether GAZE ends
    /// the starter or lets go of it. And one that nobody ended is left alone.
    #[tokio::test]
    async fn what_a_tied_program_started_ends_with_it() {
        let starter = || {
            let mut c = super::cmd("cmd");
            c.args(["/d", "/c", "ping -n 120 127.0.0.1 >nul"]).stdin(std::process::Stdio::null()).kill_on_drop(true);
            c.spawn_tied().unwrap()
        };
        let real = async |c: &tokio::process::Child| {
            let began = std::time::Instant::now();
            loop {
                if let Some(pid) = ping_of(c.id().unwrap()) {
                    return pid;
                }
                assert!(began.elapsed() < Duration::from_secs(20), "the starter started nothing");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        };
        let (mut a, b, c) = (starter(), starter(), starter());
        let (ra, rb, rc) = (real(&a).await, real(&b).await, real(&c).await);
        a.kill().await.unwrap();
        assert!(ended(ra, Duration::from_secs(5)), "what the program had started kept running after it was ended");
        drop(b);
        assert!(ended(rb, Duration::from_secs(5)), "what the program had started kept running after GAZE let go of it");
        assert!(!ended(rc, Duration::from_millis(500)) && !ended(c.id().unwrap(), Duration::ZERO), "a program was ended that nobody asked to end");
    }

    #[test]
    fn tied_programs_end_when_gaze_is_ended_by_force() {
        if std::env::var_os(STAND_IN).is_some() {
            // The stand-in "GAZE": two tied programs, their ids on stdout, then wait to be ended.
            let mut a = ping().spawn_tied().unwrap();
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let b = rt.block_on(async { tokio::process::Command::from(ping()).spawn_tied().unwrap() });
            println!("tied={},{}", a.id(), b.id().unwrap());
            std::thread::sleep(Duration::from_secs(120));
            // (Only if it wasn't ended: the test failed then.)
            let _ = (a.kill(), a.wait());
            return;
        }
        let exe = std::env::current_exe().unwrap();
        let mut gaze = std::process::Command::new(exe)
            .args(["load::tied_tests::tied_programs_end_when_gaze_is_ended_by_force", "--exact", "--nocapture", "--test-threads=1"])
            .env(STAND_IN, "1")
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let out = BufReader::new(gaze.stdout.take().unwrap());
        let ids: Vec<u32> = out
            .lines()
            .map_while(Result::ok)
            // (After "test <name> ... " on the same line: the harness names a test as it starts it when it runs one at a time.)
            .find_map(|l| l.split_once("tied=").map(|(_, v)| v.split(',').map(|n| n.trim().parse().unwrap()).collect()))
            .expect("the stand-in didn't start its programs");
        assert_eq!(ids.len(), 2);
        for &id in &ids {
            assert!(!ended(id, Duration::ZERO), "program {id} should still run while its GAZE does");
        }
        // Ended by force, as Task Manager or the watchdog would (TerminateProcess): nothing in the stand-in runs after this.
        gaze.kill().unwrap();
        let _ = gaze.wait();
        for &id in &ids {
            assert!(ended(id, Duration::from_secs(10)), "program {id} kept running after its GAZE was ended by force");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoder_choice() {
        update(95.0, Some(20.0));
        assert_eq!(pick_decoder(Pick::Cpu), Pick::Gpu);
        update(95.0, Some(80.0));
        assert_eq!(pick_decoder(Pick::Cpu), Pick::Cpu);
        update(40.0, Some(95.0));
        assert_eq!(pick_decoder(Pick::Gpu), Pick::Cpu);
        update(70.0, Some(40.0));
        assert_eq!(pick_decoder(Pick::Gpu), Pick::Gpu);
        update(50.0, None);
        assert_eq!(pick_decoder(Pick::Cpu), Pick::Cpu);
        // Moved off a busy GPU: back once it has been quiet for a minute.
        update(55.0, Some(70.0));
        let mut back = BackToGpu::default();
        assert!(!back.ready("test"));
        update(55.0, Some(30.0));
        assert!(!back.ready("test"), "not at once");
        back.since = Some(Instant::now() - std::time::Duration::from_secs(61));
        assert!(back.ready("test"));
        assert_eq!(ai_slowdown(), 1.0);
        // New video work: CPU when the GPU is busy and the CPU has room.
        update(40.0, Some(92.0));
        assert!(gpu_too_busy("test"));
        update(90.0, Some(92.0));
        assert!(!gpu_too_busy("test"), "both busy: stay where configured");
        update(40.0, Some(50.0));
        assert!(!gpu_too_busy("test"));
        set_balance(false);
        update(40.0, Some(99.0));
        assert!(!gpu_too_busy("test"), "balancing off");
        set_balance(true);
        update(0.0, None);
    }
}
