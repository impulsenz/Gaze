//! The watchdog's Windows parts, so it is independent of GAZE:
//!
//! - **its own Windows service** ("GazeWatchdog": starts with the computer,
//!   before anyone signs in, and Windows restarts it if it ever stops);
//! - **its own icon** in the notification area (next to the clock): status
//!   at a glance, and a menu to open GAZE, restart it, pause watching, see
//!   the log. It's the green-tick GAZE icon, not GAZE's.
//!
//! Not Windows: the same names exist and do nothing.
#![cfg_attr(not(windows), allow(dead_code, unused_variables))]

use std::path::{Path, PathBuf};

pub const SERVICE: &str = "GazeWatchdog";

/// What the icon needs from the rest of the program.
pub struct TrayCfg {
    pub data: PathBuf,
    /// The watchdog itself runs as a service: this is only the icon.
    pub companion: bool,
    /// Leave a command for the watchdog.
    pub command: fn(&Path, &str),
    /// Switch watching on or off.
    pub toggle_pause: fn(&Path),
    /// Stop the watchdog, for as long as you don't start it again.
    pub exit: fn(&Path),
    /// GAZE's web address on this computer.
    pub gaze_url: fn(&Path) -> String,
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    pub fn is_admin() -> bool {
        false
    }
    pub fn elevate_and_wait(_args: &str) -> Option<u32> {
        None
    }
    pub fn service_installed(_name: &str) -> bool {
        false
    }
    pub fn service_pid(_name: &str) -> Option<u32> {
        None
    }
    pub fn service_start(_name: &str) -> Result<(), String> {
        Err("services are for Windows".into())
    }
    pub fn service_stop(_name: &str) -> Result<(), String> {
        Err("services are for Windows".into())
    }
    pub fn program_files() -> Option<PathBuf> {
        None
    }
    pub fn service_moves_to(_cmd: &str) -> Result<(), String> {
        Err("services are for Windows".into())
    }
    pub fn remove_later(_path: &Path) {}
    pub fn only_administrators(_path: &Path) -> Result<(), String> {
        Ok(())
    }
    pub fn run_key() -> Option<String> {
        None
    }
    pub fn set_run_key(_value: Option<&str>) -> Result<(), String> {
        Ok(())
    }
    pub fn service_install(_cmd: &str) -> Result<(), String> {
        Err("The watchdog service is for Windows".into())
    }
    pub fn service_uninstall() -> Result<(), String> {
        Ok(())
    }
    pub fn run_service(_run: impl Fn() -> bool + Send + Sync + 'static, _stop: impl Fn() + Send + Sync + 'static) -> bool {
        false
    }
    pub fn tray_run(_cfg: TrayCfg) {}
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering};
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_SERVICE_ALREADY_RUNNING, HWND, LPARAM, LRESULT, NO_ERROR, POINT, WPARAM};
    use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_DELAY_UNTIL_REBOOT, MoveFileExW};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW};
    use windows_sys::Win32::System::Services::*;
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject};
    use windows_sys::Win32::UI::Shell::{
        IsUserAnAdmin, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, Shell_NotifyIconW,
        ShellExecuteExW, ShellExecuteW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    fn copy(dst: &mut [u16], s: &str) {
        let n = dst.len() - 1;
        for (d, c) in dst.iter_mut().zip(s.encode_utf16().take(n)) {
            *d = c;
        }
    }

    pub fn is_admin() -> bool {
        unsafe { IsUserAnAdmin() != 0 }
    }

    /// Run this program again as administrator (Windows asks) and wait for
    /// it: its exit code, or None when the user said no.
    pub fn elevate_and_wait(args: &str) -> Option<u32> {
        let exe = std::env::current_exe().ok()?;
        let (verb, file, params) = (w("runas"), w(&exe.to_string_lossy()), w(args));
        let mut sei: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
        sei.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        sei.fMask = SEE_MASK_NOCLOSEPROCESS;
        sei.lpVerb = verb.as_ptr();
        sei.lpFile = file.as_ptr();
        sei.lpParameters = params.as_ptr();
        sei.nShow = SW_HIDE;
        if unsafe { ShellExecuteExW(&mut sei) } == 0 {
            return None;
        }
        let mut code = 0u32;
        if !sei.hProcess.is_null() {
            unsafe {
                WaitForSingleObject(sei.hProcess, INFINITE);
                GetExitCodeProcess(sei.hProcess, &mut code);
                CloseHandle(sei.hProcess);
            }
        }
        Some(code)
    }

    // ------------------------------------------------------------ the service

    struct Handle(SC_HANDLE);
    impl Drop for Handle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CloseServiceHandle(self.0) };
            }
        }
    }

    fn manager(access: u32) -> Option<Handle> {
        let h = unsafe { OpenSCManagerW(null(), null(), access) };
        (!h.is_null()).then_some(Handle(h))
    }

    fn service(scm: &Handle, name: &str, access: u32) -> Option<Handle> {
        let n = w(name);
        let h = unsafe { OpenServiceW(scm.0, n.as_ptr(), access) };
        (!h.is_null()).then_some(Handle(h))
    }

    fn state(s: &Handle) -> u32 {
        let mut st: SERVICE_STATUS = unsafe { std::mem::zeroed() };
        unsafe { QueryServiceStatus(s.0, &mut st) };
        st.dwCurrentState
    }

    fn wait_state(s: &Handle, want: u32, max: Duration) -> bool {
        let t = Instant::now();
        while t.elapsed() < max {
            if state(s) == want {
                return true;
            }
            std::thread::sleep(Duration::from_millis(300));
        }
        false
    }

    fn open_service(name: &str, access: u32) -> Option<Handle> {
        service(&manager(SC_MANAGER_CONNECT)?, name, access)
    }

    /// Is there a Windows service of this name?
    pub fn service_installed(name: &str) -> bool {
        open_service(name, SERVICE_QUERY_STATUS).is_some()
    }

    /// The process of a service, while it runs.
    pub fn service_pid(name: &str) -> Option<u32> {
        let s = open_service(name, SERVICE_QUERY_STATUS)?;
        let mut st: SERVICE_STATUS_PROCESS = unsafe { std::mem::zeroed() };
        let mut need = 0;
        let size = std::mem::size_of::<SERVICE_STATUS_PROCESS>() as u32;
        let ok = unsafe { QueryServiceStatusEx(s.0, SC_STATUS_PROCESS_INFO, &mut st as *mut _ as *mut u8, size, &mut need) } != 0;
        (ok && st.dwProcessId != 0).then_some(st.dwProcessId)
    }

    pub fn service_start(name: &str) -> Result<(), String> {
        let why = || std::io::Error::last_os_error();
        let s = open_service(name, SERVICE_START).ok_or_else(|| why().to_string())?;
        if unsafe { StartServiceW(s.0, 0, null()) } == 0 {
            let e = why();
            if e.raw_os_error() != Some(ERROR_SERVICE_ALREADY_RUNNING as i32) {
                return Err(e.to_string());
            }
        }
        Ok(())
    }

    /// Ask a service to stop (it may still take a while).
    pub fn service_stop(name: &str) -> Result<(), String> {
        let why = || std::io::Error::last_os_error().to_string();
        let s = open_service(name, SERVICE_STOP).ok_or_else(why)?;
        let mut st: SERVICE_STATUS = unsafe { std::mem::zeroed() };
        if unsafe { ControlService(s.0, SERVICE_CONTROL_STOP, &mut st) } == 0 { Err(why()) } else { Ok(()) }
    }

    /// The Program Files folder. (From Windows' own list: what the environment says anyone could have changed.)
    pub fn program_files() -> Option<PathBuf> {
        let (k, n) = (w(r"SOFTWARE\Microsoft\Windows\CurrentVersion"), w("ProgramFilesDir"));
        let mut buf = [0u16; 1024];
        let mut len = std::mem::size_of_val(&buf) as u32;
        let r = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, k.as_ptr(), n.as_ptr(), RRF_RT_REG_SZ, null_mut(), buf.as_mut_ptr() as *mut c_void, &mut len) };
        (r == NO_ERROR).then(|| PathBuf::from(String::from_utf16_lossy(&buf[..(len as usize / 2).saturating_sub(1)]))).filter(|p| p.is_dir())
    }

    /// The watchdog's service runs `cmd` from its next start on.
    pub fn service_moves_to(cmd: &str) -> Result<(), String> {
        let why = || std::io::Error::last_os_error().to_string();
        let s = open_service(SERVICE, SERVICE_CHANGE_CONFIG).ok_or_else(why)?;
        let (cmd, same, no) = (w(cmd), SERVICE_NO_CHANGE, null());
        if unsafe { ChangeServiceConfigW(s.0, same, same, same, cmd.as_ptr(), no, null_mut(), no, no, no, no) } == 0 { Err(why()) } else { Ok(()) }
    }

    /// Only Windows and administrators may change this folder or file, and it is theirs; everyone may use it. (In Program
    /// Files a new file can belong to the user who set the service up, with every right: then their programs could change it.)
    pub fn only_administrators(path: &Path) -> Result<(), String> {
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SE_FILE_OBJECT, SetNamedSecurityInfoW};
        use windows_sys::Win32::Security::{
            DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, GetSecurityDescriptorOwner, OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
        };
        let inherit = if path.is_dir() { "OICI" } else { "" };
        let text = w(&format!("O:BAD:P(A;{inherit};FA;;;SY)(A;{inherit};FA;;;BA)(A;{inherit};0x1200a9;;;BU)"));
        let (mut sd, mut owner, mut dacl, mut there, mut usual) = (null_mut(), null_mut(), null_mut(), 0, 0);
        unsafe {
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(text.as_ptr(), 1, &mut sd, null_mut()) == 0 {
                return Err(std::io::Error::last_os_error().to_string());
            }
            let r = if GetSecurityDescriptorOwner(sd, &mut owner, &mut usual) == 0 || GetSecurityDescriptorDacl(sd, &mut there, &mut dacl, &mut usual) == 0 || dacl.is_null() {
                Err("no rights to set".to_string())
            } else {
                let what = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION;
                match SetNamedSecurityInfoW(w(&path.to_string_lossy()).as_ptr(), SE_FILE_OBJECT, what, owner, null_mut(), dacl, null()) {
                    0 => Ok(()),
                    code => Err(std::io::Error::from_raw_os_error(code as i32).to_string()),
                }
            };
            LocalFree(sd);
            r.map_err(|e| format!("the rights of {}: {e}", path.display()))
        }
    }

    /// Windows deletes it at the next start of the computer.
    pub fn remove_later(path: &Path) {
        let p = w(&path.to_string_lossy());
        unsafe { MoveFileExW(p.as_ptr(), null(), MOVEFILE_DELAY_UNTIL_REBOOT) };
    }

    // --------------------------------------------- started when someone signs in

    const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

    /// What Windows starts for this user at sign-in, if it is the watchdog.
    pub fn run_key() -> Option<String> {
        let (k, n) = (w(RUN_KEY), w(SERVICE));
        let mut buf = [0u16; 2048];
        let mut len = std::mem::size_of_val(&buf) as u32;
        let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, k.as_ptr(), n.as_ptr(), RRF_RT_REG_SZ, null_mut(), buf.as_mut_ptr() as *mut c_void, &mut len) };
        (r == NO_ERROR).then(|| String::from_utf16_lossy(&buf[..(len as usize / 2).saturating_sub(1)]))
    }

    pub fn set_run_key(value: Option<&str>) -> Result<(), String> {
        let (k, n) = (w(RUN_KEY), w(SERVICE));
        let r = match value.map(w) {
            Some(v) => unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, k.as_ptr(), n.as_ptr(), REG_SZ, v.as_ptr() as *const c_void, v.len() as u32 * 2) },
            None => match unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, k.as_ptr(), n.as_ptr()) } {
                ERROR_FILE_NOT_FOUND => NO_ERROR,
                r => r,
            },
        };
        if r == NO_ERROR { Ok(()) } else { Err(format!("Windows' start-up list couldn't be changed ({})", std::io::Error::from_raw_os_error(r as i32))) }
    }

    /// Windows starts the watchdog's service again whenever it ends without having been stopped: after 5 s, 5 s, then 1 min.
    /// (An update relies on it, `service_main`.)
    fn restarted_by_windows(s: &Handle) {
        let mut actions = [5000, 5000, 60_000].map(|ms| SC_ACTION { Type: SC_ACTION_RESTART, Delay: ms });
        let fail =
            SERVICE_FAILURE_ACTIONSW { dwResetPeriod: 86400, lpRebootMsg: null_mut(), lpCommand: null_mut(), cActions: actions.len() as u32, lpsaActions: actions.as_mut_ptr() };
        unsafe { ChangeServiceConfig2W(s.0, SERVICE_CONFIG_FAILURE_ACTIONS, &fail as *const _ as *const c_void) };
    }

    /// Create the service (automatic start, restarted by Windows if it ever
    /// stops) that runs `cmd`, and start it. Needs administrator rights.
    pub fn service_install(cmd: &str) -> Result<(), String> {
        let why = || std::io::Error::last_os_error();
        let scm = manager(SC_MANAGER_ALL_ACCESS).ok_or("no permission to set up a Windows service (run as administrator)")?;
        let (cmd, n, display) = (w(cmd), w(SERVICE), w("GAZE Watchdog"));
        let s = match service(&scm, SERVICE, SERVICE_ALL_ACCESS) {
            Some(s) => {
                // (Where the program and the data folder are now.)
                let (same, no) = (SERVICE_NO_CHANGE, null());
                if unsafe { ChangeServiceConfigW(s.0, same, SERVICE_AUTO_START, same, cmd.as_ptr(), no, null_mut(), no, no, no, no) } == 0 {
                    return Err(format!("could not change the Windows service ({})", why()));
                }
                s
            }
            None => {
                let (own, auto, normal) = (SERVICE_WIN32_OWN_PROCESS, SERVICE_AUTO_START, SERVICE_ERROR_NORMAL);
                let h =
                    unsafe { CreateServiceW(scm.0, n.as_ptr(), display.as_ptr(), SERVICE_ALL_ACCESS, own, auto, normal, cmd.as_ptr(), null(), null_mut(), null(), null(), null()) };
                if h.is_null() {
                    return Err(format!("could not create the Windows service ({})", why()));
                }
                Handle(h)
            }
        };
        let mut d = w("Keeps GAZE running: opens it again if it crashes, hangs or is closed.");
        let desc = SERVICE_DESCRIPTIONW { lpDescription: d.as_mut_ptr() };
        unsafe { ChangeServiceConfig2W(s.0, SERVICE_CONFIG_DESCRIPTION, &desc as *const _ as *const c_void) };
        restarted_by_windows(&s);
        if state(&s) != SERVICE_RUNNING && unsafe { StartServiceW(s.0, 0, null()) } == 0 {
            return Err(format!("the service was created but did not start ({})", why()));
        }
        Ok(())
    }

    pub fn service_uninstall() -> Result<(), String> {
        let Some(scm) = manager(SC_MANAGER_ALL_ACCESS) else { return Err("no permission to remove the Windows service (run as administrator)".into()) };
        let Some(s) = service(&scm, SERVICE, SERVICE_ALL_ACCESS) else { return Ok(()) };
        let mut st: SERVICE_STATUS = unsafe { std::mem::zeroed() };
        unsafe { ControlService(s.0, SERVICE_CONTROL_STOP, &mut st) };
        wait_state(&s, SERVICE_STOPPED, Duration::from_secs(30));
        if unsafe { DeleteService(s.0) } == 0 {
            return Err(format!("could not remove the Windows service ({})", std::io::Error::last_os_error()));
        }
        Ok(())
    }

    type Runner<R> = Box<dyn Fn() -> R + Send + Sync>;
    static RUN: OnceLock<(Runner<bool>, Runner<()>)> = OnceLock::new();
    static STATUS: AtomicPtr<c_void> = AtomicPtr::new(null_mut());

    fn report(state: u32, wait_ms: u32) {
        let h = STATUS.load(Ordering::SeqCst);
        if h.is_null() {
            return;
        }
        let st = SERVICE_STATUS {
            dwServiceType: SERVICE_WIN32_OWN_PROCESS,
            dwCurrentState: state,
            dwControlsAccepted: if state == SERVICE_RUNNING { SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN } else { 0 },
            dwWin32ExitCode: NO_ERROR,
            dwServiceSpecificExitCode: 0,
            dwCheckPoint: 0,
            dwWaitHint: wait_ms,
        };
        unsafe { SetServiceStatus(h, &st) };
    }

    unsafe extern "system" fn handler(control: u32, _t: u32, _d: *mut c_void, _c: *mut c_void) -> u32 {
        match control {
            SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
                report(SERVICE_STOP_PENDING, 30_000);
                if let Some((_, stop)) = RUN.get() {
                    stop();
                }
                NO_ERROR
            }
            _ => NO_ERROR,
        }
    }

    unsafe extern "system" fn service_main(_argc: u32, _argv: *mut windows_sys::core::PWSTR) {
        let n = w(SERVICE);
        let h = unsafe { RegisterServiceCtrlHandlerExW(n.as_ptr(), Some(handler), null()) };
        STATUS.store(h, Ordering::SeqCst);
        report(SERVICE_START_PENDING, 10_000);
        report(SERVICE_RUNNING, 0);
        if let Some(s) = open_service(SERVICE, SERVICE_CHANGE_CONFIG | SERVICE_START) {
            restarted_by_windows(&s);
        }
        if let Some((run, _)) = RUN.get()
            && run()
        {
            // Updated: to Windows this service has failed, so it starts it again, with the new program.
            std::process::exit(1);
        }
        report(SERVICE_STOPPED, 0);
    }

    /// Hand this process to the Windows service manager: `run` is the
    /// watchdog (returns when it has stopped: true to be started again), `stop` asks it to stop.
    pub fn run_service(run: impl Fn() -> bool + Send + Sync + 'static, stop: impl Fn() + Send + Sync + 'static) -> bool {
        let _ = RUN.set((Box::new(run), Box::new(stop)));
        let mut n = w(SERVICE);
        let table =
            [SERVICE_TABLE_ENTRYW { lpServiceName: n.as_mut_ptr(), lpServiceProc: Some(service_main) }, SERVICE_TABLE_ENTRYW { lpServiceName: null_mut(), lpServiceProc: None }];
        unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) != 0 }
    }

    // --------------------------------------------------------------- the icon

    const WM_TRAY: u32 = WM_APP + 1;
    const ID_OPEN: usize = 1;
    const ID_SETTINGS: usize = 2;
    const ID_RESTART: usize = 3;
    const ID_PAUSE: usize = 4;
    const ID_LOG: usize = 5;
    const ID_EXIT: usize = 6;
    const TIMER: usize = 1;

    static CFG: OnceLock<TrayCfg> = OnceLock::new();
    /// The icon for each state, as the status pill on GAZE's Watchdog page: green (watching), amber (starting), red (not running), grey (off).
    static ICONS: [AtomicPtr<c_void>; 4] = [AtomicPtr::new(null_mut()), AtomicPtr::new(null_mut()), AtomicPtr::new(null_mut()), AtomicPtr::new(null_mut())];
    static SHOWN: AtomicU32 = AtomicU32::new(0);
    static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

    /// What the status file says: which icon (the colours of the status pill on GAZE's page), and a line for its tip and menu.
    fn status(data: &Path) -> (usize, String) {
        let st: Option<serde_json::Value> = std::fs::read(crate::dir_of(data).join("status.json")).ok().and_then(|t| serde_json::from_slice(&t).ok());
        let fresh = |s: &serde_json::Value| s["updated"].as_i64().is_some_and(|t| crate::now_ms() - t < 20_000);
        let Some(st) = st.filter(fresh) else { return (2, "The watchdog is not running".into()) };
        let (icon, line) = match st["state"].as_str().unwrap_or("") {
            "watching" if st["consecutive_failures"] != 0 => (1, "GAZE doesn't answer: checking again"),
            "watching" => (0, "Watching GAZE — it's running and answering"),
            "starting" => (1, "Opening GAZE…"),
            "waiting" => (1, "GAZE isn't running: opening it in a moment"),
            "stopped" => (3, "GAZE was closed on purpose (left closed)"),
            "cooldown" => (2, "Too many restarts: waiting before trying again"),
            "paused" => (3, "Watching is switched off"),
            "updating" => (1, "Updating the watchdog…"),
            _ => (2, "Starting…"),
        };
        (icon, line.into())
    }

    fn icon_data(hwnd: HWND) -> NOTIFYICONDATAW {
        let mut d: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        d.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        d.hWnd = hwnd;
        d.uID = 1;
        d
    }

    /// Show how things are on the icon; `add`: put it there first.
    unsafe fn show_icon(hwnd: HWND, add: bool) {
        let Some(c) = CFG.get() else { return };
        let (kind, line) = status(&c.data);
        let mut d = icon_data(hwnd);
        d.uFlags = NIF_TIP;
        d.uCallbackMessage = WM_TRAY;
        if SHOWN.swap(kind as u32, Ordering::SeqCst) != kind as u32 || add {
            d.uFlags |= NIF_ICON;
            d.hIcon = ICONS[kind].load(Ordering::SeqCst);
        }
        if add {
            d.uFlags |= NIF_MESSAGE;
        }
        copy(&mut d.szTip, &format!("GAZE Watchdog — {line}"));
        unsafe { Shell_NotifyIconW(if add { NIM_ADD } else { NIM_MODIFY }, &d) };
    }

    fn open(target: &str) {
        let (op, t) = (w("open"), w(target));
        unsafe {
            ShellExecuteW(null_mut(), op.as_ptr(), t.as_ptr(), null(), null(), SW_SHOWNORMAL);
        }
    }

    fn ask(hwnd: HWND, text: &str, title: &str) -> bool {
        let (t, c) = (w(text), w(title));
        unsafe { MessageBoxW(hwnd, t.as_ptr(), c.as_ptr(), MB_YESNO | MB_ICONQUESTION) == IDYES }
    }

    unsafe fn menu(hwnd: HWND) {
        let Some(cfg) = CFG.get() else { return };
        let enabled = crate::load_settings(&cfg.data).enabled;
        unsafe {
            let m = CreatePopupMenu();
            let add = |id: usize, text: &str, flags: u32| {
                let t = w(text);
                AppendMenuW(m, MF_STRING | flags, id, t.as_ptr());
            };
            add(ID_OPEN, "Open GAZE", 0);
            add(ID_SETTINGS, "Watchdog settings…", 0);
            AppendMenuW(m, MF_SEPARATOR, 0, null());
            add(0, &status(&cfg.data).1, MF_GRAYED);
            add(ID_RESTART, "Restart GAZE now", 0);
            add(ID_PAUSE, "Watch GAZE (switch off to pause)", if enabled { MF_CHECKED } else { 0 });
            AppendMenuW(m, MF_SEPARATOR, 0, null());
            add(ID_LOG, "Open the watchdog log", 0);
            add(ID_EXIT, if cfg.companion { "Hide this icon" } else { "Exit the watchdog" }, 0);
            SetMenuDefaultItem(m, ID_OPEN as u32, 0);
            let mut p = POINT { x: 0, y: 0 };
            GetCursorPos(&mut p);
            // Needed so the menu closes when clicking elsewhere.
            SetForegroundWindow(hwnd);
            let id = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY, p.x, p.y, 0, hwnd, null()) as usize;
            DestroyMenu(m);
            let url = (cfg.gaze_url)(&cfg.data);
            match id {
                ID_OPEN => open(&url),
                ID_SETTINGS => open(&format!("{url}#settings/watchdog")),
                ID_RESTART => {
                    if ask(hwnd, "Close GAZE and open it again now?", "GAZE Watchdog") {
                        (cfg.command)(&cfg.data, "restart-gaze");
                    }
                }
                ID_PAUSE => (cfg.toggle_pause)(&cfg.data),
                ID_LOG => open(&crate::dir_of(&cfg.data).join("watchdog.log").to_string_lossy()),
                ID_EXIT if cfg.companion || ask(hwnd, "Stop the watchdog? GAZE is then no longer watched, and not opened again if it stops.", "GAZE Watchdog") => {
                    Shell_NotifyIconW(NIM_DELETE, &icon_data(hwnd));
                    if cfg.companion {
                        std::process::exit(0);
                    }
                    // (The watchdog writes that it stops, and ends this program.)
                    (cfg.exit)(&cfg.data);
                }
                _ => {}
            }
        }
    }

    unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        unsafe {
            match msg {
                WM_TRAY => {
                    match lp as u32 {
                        WM_LBUTTONUP => {
                            if let Some(c) = CFG.get() {
                                open(&(c.gaze_url)(&c.data));
                            }
                        }
                        WM_RBUTTONUP | WM_CONTEXTMENU => menu(hwnd),
                        _ => {}
                    }
                    0
                }
                WM_TIMER => {
                    show_icon(hwnd, false);
                    0
                }
                WM_DESTROY => {
                    Shell_NotifyIconW(NIM_DELETE, &icon_data(hwnd));
                    PostQuitMessage(0);
                    0
                }
                // Explorer restarted: put the icon back.
                m if m != 0 && m == TASKBAR_CREATED.load(Ordering::SeqCst) => {
                    show_icon(hwnd, true);
                    0
                }
                _ => DefWindowProcW(hwnd, msg, wp, lp),
            }
        }
    }

    /// Show the icon and handle it (returns when the window is closed).
    pub fn tray_run(cfg: TrayCfg) {
        if CFG.set(cfg).is_err() {
            return;
        }
        unsafe {
            let inst = GetModuleHandleW(null());
            let class = w("GAZE.watchdog.tray");
            let wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(wndproc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: inst,
                hIcon: null_mut(),
                hCursor: null_mut(),
                hbrBackground: null_mut(),
                lpszMenuName: null(),
                lpszClassName: class.as_ptr(),
            };
            RegisterClassW(&wc);
            let tc = w("TaskbarCreated");
            TASKBAR_CREATED.store(RegisterWindowMessageW(tc.as_ptr()), Ordering::SeqCst);
            let title = w("GAZE Watchdog");
            let hwnd = CreateWindowExW(0, class.as_ptr(), title.as_ptr(), 0, 0, 0, 0, 0, null_mut(), null_mut(), inst, null());
            if hwnd.is_null() {
                return;
            }
            let pngs: [&[u8]; 4] = [
                include_bytes!("../../assets/watchdog-tray-ok.png"),
                include_bytes!("../../assets/watchdog-tray-warn.png"),
                include_bytes!("../../assets/watchdog-tray-bad.png"),
                include_bytes!("../../assets/watchdog-tray-off.png"),
            ];
            let size = GetSystemMetrics(SM_CXSMICON).max(16);
            for (i, png) in pngs.iter().enumerate() {
                let icon = CreateIconFromResourceEx(png.as_ptr(), png.len() as u32, 1, 0x0003_0000, size, size, LR_DEFAULTCOLOR);
                ICONS[i].store(icon, Ordering::SeqCst);
            }
            show_icon(hwnd, true);
            SetTimer(hwnd, TIMER, 4000, None);
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

pub use imp::*;
