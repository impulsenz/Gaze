//! Windows: GAZE runs without a console window and shows an icon in the
//! system tray (next to the clock) instead.
//!
//! Left-click opens GAZE in the browser; right-click shows a menu: open,
//! recordings folder, log file, start with Windows, restart, quit.
//! It also shows GAZE's Windows notifications ("Front Door — Person
//! detected", `desktop.rs`); clicking one opens that alert.
//! When started from a terminal the log still appears there.
#![cfg_attr(not(windows), allow(dead_code))]

use std::path::PathBuf;
use std::sync::OnceLock;

pub struct TrayInfo {
    pub recordings: PathBuf,
    pub log: PathBuf,
    /// The settings file (passed again when starting with Windows).
    pub config: PathBuf,
    /// GAZE runs as a Windows service; this is only the icon.
    pub companion: bool,
    /// GAZE's data folder (`nvr-data`), for the notifications (`desktop.rs`).
    pub data: PathBuf,
}

impl TrayInfo {
    /// The web address to open now ("https://localhost:8443/").
    fn url(&self) -> String {
        crate::launch::address_of(&self.config).url()
    }
}

/// What the user chose in the tray menu.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    Quit,
    Restart,
    /// The service is being set up: stop so it can take over.
    BecomeService,
    /// Windows is shut down, or the user signs out.
    WindowsEnds,
}

type OnQuit = Box<dyn Fn(Action) + Send + Sync>;

static INFO: OnceLock<(TrayInfo, OnQuit)> = OnceLock::new();

#[cfg(windows)]
pub use win::{attach_console, close_running, fatal, remove, start};

#[cfg(not(windows))]
pub fn attach_console() {}
#[cfg(not(windows))]
pub fn start(_info: TrayInfo, _on_quit: OnQuit) {}
#[cfg(not(windows))]
pub fn remove() {}
#[cfg(not(windows))]
pub fn fatal(_msg: &str) {}

#[cfg(windows)]
mod win {
    use super::{Action, INFO, OnQuit, TrayInfo};
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering};
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject};
    use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW};
    use windows_sys::Win32::UI::Shell::{
        NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_LARGE_ICON, NIIF_USER, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIN_BALLOONUSERCLICK, NOTIFYICONDATAW, Shell_NotifyIconW,
        ShellExecuteW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    const WM_TRAY: u32 = WM_APP + 1;
    /// From `close_running`.
    const WM_QUIT_GAZE: u32 = WM_APP + 2;
    const ID_OPEN: usize = 1;
    const ID_FOLDER: usize = 2;
    const ID_LOG: usize = 3;
    const ID_AUTOSTART: usize = 4;
    const ID_RESTART: usize = 5;
    const ID_QUIT: usize = 6;
    const ID_SERVICE: usize = 7;
    const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

    static HWND_: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
    static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
    static ICON: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
    /// The picture of the notification on screen (freed when the next comes).
    static BALLOON_ICON: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
    /// The newest notification shown, and the page its click opens.
    static SEEN: Mutex<Option<u64>> = Mutex::new(None);
    static CLICK: Mutex<String> = Mutex::new(String::new());
    const TIMER_NOTIFY: usize = 1;

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    fn copy(dst: &mut [u16], s: &str) {
        let n = dst.len() - 1;
        for (d, c) in dst.iter_mut().zip(s.encode_utf16().take(n)) {
            *d = c;
        }
    }

    /// Show the log in the terminal GAZE was started from, if any.
    pub fn attach_console() {
        unsafe {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }

    /// GAZE can't start: say why in a message box (there's no console).
    pub fn fatal(msg: &str) {
        let (t, c) = (w(msg), w("GAZE could not start"));
        unsafe {
            MessageBoxW(null_mut(), t.as_ptr(), c.as_ptr(), MB_OK | MB_ICONERROR);
        }
    }

    pub fn start(info: TrayInfo, on_quit: OnQuit) {
        if INFO.set((info, on_quit)).is_err() {
            return;
        }
        // "Start with Windows" points at this program (e.g. after it became GAZE.exe).
        if autostart_on() {
            set_autostart(true);
        }
        if let Err(e) = std::thread::Builder::new().name("tray".into()).spawn(|| unsafe { run() }) {
            tracing::warn!("no icon by the clock: {e}");
        }
    }

    /// GAZE has stopped.
    static STOPPED: AtomicBool = AtomicBool::new(false);

    /// Take the icon away (GAZE has stopped).
    pub fn remove() {
        STOPPED.store(true, Ordering::SeqCst);
        let h = HWND_.load(Ordering::SeqCst);
        if !h.is_null() {
            unsafe {
                SendMessageW(h, WM_CLOSE, 0, 0);
            }
        }
    }

    /// Ask the GAZE (this same program) that runs for this user to close, as its menu's Quit does (uninstall.rs).
    /// Was there one?
    pub fn close_running() -> bool {
        let class = w("GAZE.tray");
        let (mut h, mut found) = (null_mut(), false);
        // (One may be written the short way, C:\PROGRA~1.)
        let real = |p: std::path::PathBuf| std::fs::canonicalize(&p).unwrap_or(p);
        let me = std::env::current_exe().map(real).unwrap_or_default();
        loop {
            h = unsafe { FindWindowExW(null_mut(), h, class.as_ptr(), null()) };
            if h.is_null() {
                return found;
            }
            if program_of(h).is_some_and(|p| real(p.into()) == me) {
                found |= unsafe { PostMessageW(h, WM_QUIT_GAZE, 0, 0) } != 0;
            }
        }
    }

    /// The program a window belongs to.
    fn program_of(h: HWND) -> Option<String> {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
        let (mut pid, mut buf) = (0u32, [0u16; 1024]);
        let mut len = buf.len() as u32;
        unsafe {
            GetWindowThreadProcessId(h, &mut pid);
            let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if p.is_null() {
                return None;
            }
            let ok = QueryFullProcessImageNameW(p, 0, buf.as_mut_ptr(), &mut len) != 0;
            CloseHandle(p);
            ok.then(|| String::from_utf16_lossy(&buf[..len as usize]))
        }
    }

    fn ask(hwnd: HWND, text: &str, title: &str) -> bool {
        let (t, c) = (w(text), w(title));
        unsafe { MessageBoxW(hwnd, t.as_ptr(), c.as_ptr(), MB_YESNO | MB_ICONQUESTION) == IDYES }
    }

    fn tell(hwnd: HWND, text: &str, title: &str) {
        let (t, c) = (w(text), w(title));
        unsafe {
            MessageBoxW(hwnd, t.as_ptr(), c.as_ptr(), MB_OK | MB_ICONINFORMATION);
        }
    }

    fn open(target: &str) {
        let (op, t) = (w("open"), w(target));
        // (32 and below: it didn't work.)
        if unsafe { ShellExecuteW(null_mut(), op.as_ptr(), t.as_ptr(), null(), null(), SW_SHOWNORMAL) } as usize <= 32 {
            tracing::warn!("Windows can't open {target}: {}", std::io::Error::last_os_error());
        }
    }

    fn icon_data(hwnd: HWND) -> NOTIFYICONDATAW {
        let mut d: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        d.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        d.hWnd = hwnd;
        d.uID = 1;
        d
    }

    unsafe fn add_icon(hwnd: HWND, greet: bool) {
        let mut d = icon_data(hwnd);
        d.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        d.uCallbackMessage = WM_TRAY;
        d.hIcon = ICON.load(Ordering::SeqCst);
        let companion = INFO.get().is_some_and(|(i, _)| i.companion);
        copy(&mut d.szTip, if companion { "GAZE — running as a Windows service" } else { "GAZE — recording your cameras" });
        if greet {
            d.uFlags |= NIF_INFO;
            copy(&mut d.szInfoTitle, if companion { "GAZE runs as a Windows service" } else { "GAZE is running" });
            copy(&mut d.szInfo, if companion { "It starts with the computer. Click this icon to open GAZE." } else { "Click this icon to open GAZE. Right-click for more." });
        }
        unsafe { Shell_NotifyIconW(NIM_ADD, &d) };
    }

    /// A Windows icon of a JPEG picture (the notification's picture).
    unsafe fn picture_icon(jpg: &[u8]) -> HICON {
        let Ok(f) = crate::imgutil::decode_jpeg(jpg) else { return null_mut() };
        let (wd, ht) = (f.width as i32, f.height as i32);
        // Blue, green, red, opaque: what a 32-bit bitmap holds.
        let bgra: Vec<u8> = f.rgb.chunks_exact(3).flat_map(|p| [p[2], p[1], p[0], 255]).collect();
        let mask = vec![0u8; ((wd + 15) / 16 * 2 * ht) as usize];
        unsafe {
            let color = CreateBitmap(wd, ht, 1, 32, bgra.as_ptr().cast());
            let mono = CreateBitmap(wd, ht, 1, 1, mask.as_ptr().cast());
            let ii = ICONINFO { fIcon: 1, xHotspot: 0, yHotspot: 0, hbmMask: mono, hbmColor: color };
            let icon = CreateIconIndirect(&ii);
            DeleteObject(color);
            DeleteObject(mono);
            icon
        }
    }

    /// Show what `desktop.rs` added since the last look (the newest of
    /// them, if several came at once: Windows shows one at a time).
    unsafe fn show_new(hwnd: HWND) {
        let Some((info, _)) = INFO.get() else { return };
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        let (top, new) = crate::desktop::newer(&info.data, *seen);
        *seen = Some(top);
        let Some(it) = new.last() else { return };
        let mut d = icon_data(hwnd);
        d.uFlags = NIF_INFO;
        copy(&mut d.szInfoTitle, &it.title);
        copy(&mut d.szInfo, &if new.len() > 1 { format!("{} (and {} more)", it.text, new.len() - 1) } else { it.text.clone() });
        let pic = std::fs::read(crate::desktop::dir(&info.data).join(&it.picture)).ok();
        let icon = pic.map(|p| unsafe { picture_icon(&p) }).unwrap_or(null_mut());
        if !icon.is_null() {
            d.dwInfoFlags = NIIF_USER | NIIF_LARGE_ICON;
            d.hBalloonIcon = icon;
        }
        *CLICK.lock().unwrap_or_else(|e| e.into_inner()) = format!("{}{}", info.url(), it.open);
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &d) };
        let old = BALLOON_ICON.swap(icon, Ordering::SeqCst);
        if !old.is_null() {
            unsafe { DestroyIcon(old) };
        }
    }

    fn autostart_on() -> bool {
        let (k, v) = (w(RUN_KEY), w("GAZE"));
        let mut len = 0u32;
        unsafe { RegGetValueW(HKEY_CURRENT_USER, k.as_ptr(), v.as_ptr(), RRF_RT_REG_SZ, null_mut(), null_mut(), &mut len) == 0 }
    }

    fn set_autostart(on: bool) {
        let (k, v) = (w(RUN_KEY), w("GAZE"));
        unsafe {
            if on {
                let Some((info, _)) = INFO.get() else { return };
                let exe = std::env::current_exe().unwrap_or_default();
                let cfg = std::path::absolute(&info.config).unwrap_or(info.config.clone());
                // The folder too: Windows starts it in its own system folder.
                // ("C:\\" would end in \" and swallow the quote: "C:\\.").
                let mut dir = cfg.parent().map(|p| p.display().to_string()).unwrap_or_default();
                if dir.ends_with('\\') {
                    dir.push('.');
                }
                let cmd = w(&format!("\"{}\" --dir \"{}\" \"{}\"", exe.display(), dir, cfg.display()));
                RegSetKeyValueW(HKEY_CURRENT_USER, k.as_ptr(), v.as_ptr(), REG_SZ, cmd.as_ptr() as *const c_void, (cmd.len() * 2) as u32);
            } else {
                RegDeleteKeyValueW(HKEY_CURRENT_USER, k.as_ptr(), v.as_ptr());
            }
        }
    }

    unsafe fn menu(hwnd: HWND) {
        let Some((info, on_quit)) = INFO.get() else {
            return;
        };
        unsafe {
            let m = CreatePopupMenu();
            let add = |id: usize, text: &str, flags: u32| {
                let t = w(text);
                AppendMenuW(m, MF_STRING | flags, id, t.as_ptr());
            };
            add(ID_OPEN, "Open GAZE", 0);
            AppendMenuW(m, MF_SEPARATOR, 0, null());
            add(ID_FOLDER, "Open recordings folder", 0);
            add(ID_LOG, "Open log file", 0);
            AppendMenuW(m, MF_SEPARATOR, 0, null());
            if info.companion {
                add(ID_SERVICE, "Running as a Windows service", MF_CHECKED);
                add(ID_AUTOSTART, "Show this icon when I sign in", if autostart_on() { MF_CHECKED } else { 0 });
                add(ID_RESTART, "Restart GAZE", 0);
                add(ID_QUIT, "Hide this icon", 0);
            } else {
                add(ID_SERVICE, "Run as a Windows service (starts with the computer)…", 0);
                add(ID_AUTOSTART, "Start when I sign in", if autostart_on() { MF_CHECKED } else { 0 });
                add(ID_RESTART, "Restart GAZE", 0);
                add(ID_QUIT, "Quit GAZE", 0);
            }
            SetMenuDefaultItem(m, ID_OPEN as u32, 0);
            let mut p = POINT { x: 0, y: 0 };
            GetCursorPos(&mut p);
            // Needed so the menu closes when clicking elsewhere.
            SetForegroundWindow(hwnd);
            let id = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY, p.x, p.y, 0, hwnd, null()) as usize;
            DestroyMenu(m);
            match id {
                ID_OPEN => open(&info.url()),
                ID_FOLDER => {
                    let _ = std::fs::create_dir_all(&info.recordings);
                    open(&info.recordings.to_string_lossy())
                }
                ID_LOG => open(&info.log.to_string_lossy()),
                ID_AUTOSTART => set_autostart(!autostart_on()),
                ID_SERVICE if !info.companion => {
                    if ask(
                        hwnd,
                        "Run GAZE as a Windows service?\n\nGAZE will start when the computer starts — even before anyone signs in — and keep recording after you sign out. Windows will ask for permission once.\n\nYou can turn this back into a normal program from this icon.",
                        "Run as a Windows service",
                    ) {
                        let cfg = std::path::absolute(&info.config).unwrap_or(info.config.clone());
                        let dir = std::env::current_dir().unwrap_or_default();
                        match crate::winservice::elevate(&format!("--install-service \"{}\" --dir \"{}\"", cfg.display(), dir.display()), false) {
                            Some(_) => {
                                // The icon comes back at sign-in.
                                set_autostart(true);
                                on_quit(Action::BecomeService);
                            }
                            None => tell(hwnd, "Nothing was changed: Windows didn't give permission.", "GAZE"),
                        }
                    }
                }
                ID_SERVICE => {
                    if ask(
                        hwnd,
                        "Stop running GAZE as a Windows service?\n\nGAZE will run as a normal program again: it records while someone is signed in to this computer.",
                        "GAZE",
                    ) {
                        match crate::winservice::elevate("--uninstall-service", true) {
                            Some(0) => {
                                let exe = std::env::current_exe().unwrap_or_default();
                                if let Err(e) = std::process::Command::new(&exe).arg(&info.config).spawn() {
                                    tracing::error!("GAZE can't be started as a normal program: {}", crate::oswhy::file(&e, &exe));
                                }
                                on_quit(Action::Quit);
                            }
                            Some(_) => {}
                            None => tell(hwnd, "Nothing was changed: Windows didn't give permission.", "GAZE"),
                        }
                    }
                }
                ID_RESTART if info.companion => {
                    if crate::winservice::elevate("--restart-service", true).is_none() {
                        tell(hwnd, "GAZE was not restarted: Windows didn't give permission.", "GAZE");
                    }
                }
                ID_RESTART => on_quit(Action::Restart),
                ID_QUIT if info.companion => {
                    if ask(hwnd, "Hide this icon?\n\nGAZE keeps recording in the background (it runs as a Windows service). Start nvr.exe to bring the icon back.", "GAZE") {
                        on_quit(Action::Quit);
                    }
                }
                ID_QUIT => {
                    let (t, c) = (w("Stop GAZE?\n\nCameras will not be recorded until GAZE is started again."), w("Quit GAZE"));
                    if MessageBoxW(hwnd, t.as_ptr(), c.as_ptr(), MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2) == IDYES {
                        on_quit(Action::Quit);
                    }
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
                            if let Some((info, _)) = INFO.get() {
                                open(&info.url());
                            }
                        }
                        WM_RBUTTONUP | WM_CONTEXTMENU => menu(hwnd),
                        // A notification clicked: open that alert.
                        NIN_BALLOONUSERCLICK => {
                            let url = std::mem::take(&mut *CLICK.lock().unwrap_or_else(|e| e.into_inner()));
                            if !url.is_empty() {
                                open(&url);
                            }
                        }
                        _ => {}
                    }
                    0
                }
                WM_TIMER if wp == TIMER_NOTIFY => {
                    show_new(hwnd);
                    0
                }
                WM_QUIT_GAZE => {
                    tracing::info!("GAZE closes: it is being uninstalled");
                    if let Some((_, on_quit)) = INFO.get() {
                        on_quit(Action::Quit);
                    }
                    0
                }
                WM_CLOSE => {
                    DestroyWindow(hwnd);
                    0
                }
                // Windows ends whatever is still there 5 seconds after this: the recordings are finished before.
                WM_ENDSESSION if wp != 0 => {
                    tracing::info!("{}: GAZE closes", if lp as u32 & ENDSESSION_LOGOFF != 0 { "you sign out of Windows" } else { "Windows is shutting down" });
                    if let Some((_, on_quit)) = INFO.get() {
                        on_quit(Action::WindowsEnds);
                    }
                    let asked = Instant::now();
                    while !STOPPED.load(Ordering::SeqCst) && asked.elapsed() < Duration::from_millis(4700) {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    0
                }
                WM_DESTROY => {
                    Shell_NotifyIconW(NIM_DELETE, &icon_data(hwnd));
                    HWND_.store(null_mut(), Ordering::SeqCst);
                    PostQuitMessage(0);
                    0
                }
                // Explorer restarted: put the icon back.
                m if m != 0 && m == TASKBAR_CREATED.load(Ordering::SeqCst) => {
                    add_icon(hwnd, false);
                    0
                }
                _ => DefWindowProcW(hwnd, msg, wp, lp),
            }
        }
    }

    unsafe fn run() {
        unsafe {
            let inst = GetModuleHandleW(null());
            let class = w("GAZE.tray");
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
            let title = w("GAZE");
            let hwnd = CreateWindowExW(0, class.as_ptr(), title.as_ptr(), 0, 0, 0, 0, 0, null_mut(), null_mut(), inst, null());
            if hwnd.is_null() {
                let e = std::io::Error::last_os_error();
                tracing::warn!("no icon by the clock and no notifications; GAZE also isn't told when Windows shuts down: Windows can't make its window ({e})");
                return;
            }
            HWND_.store(hwnd, Ordering::SeqCst);
            let png = include_bytes!("../static/tray.png");
            let size = GetSystemMetrics(SM_CXSMICON).max(16);
            let icon = CreateIconFromResourceEx(png.as_ptr(), png.len() as u32, 1, 0x0003_0000, size, size, LR_DEFAULTCOLOR);
            ICON.store(icon, Ordering::SeqCst);
            add_icon(hwnd, true);
            // Look for new notifications every 3 seconds.
            SetTimer(hwnd, TIMER_NOTIFY, 3000, None);
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}
