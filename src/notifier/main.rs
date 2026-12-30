//! GAZE Windows Notifier (`GAZE-Windows-Notifier.exe`; "GAZE Notifier"
//! before 1.1.0): GAZE's Windows notifications on
//! another computer — the one you watch from, when GAZE itself runs on a
//! computer somewhere else.
//!
//! It is downloaded from GAZE (Settings → GAZE Windows Notifier), which adds the
//! connection to the end of the program (`pack.rs`: GAZE's address and an
//! access token of the account that downloaded it). Started from the
//! download it installs itself for this Windows user
//! (`%LOCALAPPDATA%\GAZE Windows Notifier`, starting with Windows; an
//! install from before the new name is removed), then runs as an
//! icon next to the clock. Every few seconds it asks GAZE for new
//! notifications (`GET /api/desktop/alerts`, the same ones GAZE's own icon
//! shows: Settings → Notifications, the Windows column) and shows them with
//! their picture; clicking one opens that alert in the browser. It only
//! reads: it can't change anything in GAZE, and it sees only the cameras
//! the account may see. "Remove from this computer" takes the access token
//! back and uninstalls it.
//!
//! Recording never depends on it: GAZE doesn't know or care whether one runs.

#![cfg_attr(windows, windows_subsystem = "windows")]
#![cfg_attr(not(windows), allow(dead_code))]

#[path = "pack.rs"]
mod pack;

use pack::Conn;
use serde::Deserialize;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The notifier's own version (shown in its menu).
const VERSION: &str = "1.1.0";
/// Its name: shown on its icon, its messages and its notifications, and
/// the folder and start-up entry it installs as.
const NAME: &str = "GAZE Windows Notifier";
/// The name versions before 1.1.0 installed as ("GAZE Notifier").
const OLD_NAME: &str = "GAZE Notifier";
/// How often GAZE is asked for new notifications.
const EVERY: Duration = Duration::from_secs(3);

/// A notification as GAZE gives it (`desktop::Item`).
#[derive(Debug, Clone, Deserialize)]
struct Item {
    seq: u64,
    title: String,
    text: String,
    #[serde(default)]
    open: String,
    #[serde(default)]
    picture: String,
}

#[derive(Debug, Deserialize)]
struct Answer {
    top: u64,
    #[serde(default)]
    items: Vec<Item>,
    /// Windows notifications switched on in GAZE.
    #[serde(default = "yes")]
    on: bool,
}

fn yes() -> bool {
    true
}

/// One notification to show.
#[derive(Debug, Clone, Default)]
struct Toast {
    title: String,
    text: String,
    /// The page the click opens.
    open: String,
    picture: Option<Vec<u8>>,
}

/// What the icon shows and what the worker found.
#[derive(Default)]
struct Shared {
    status: String,
    toast: Option<Toast>,
    paused_until: Option<Instant>,
}

static SHARED: Mutex<Shared> = Mutex::new(Shared { status: String::new(), toast: None, paused_until: None });

fn shared() -> std::sync::MutexGuard<'static, Shared> {
    SHARED.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn local_app_data() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map_or_else(std::env::temp_dir, PathBuf::from)
}

/// Where it's installed: `%LOCALAPPDATA%\GAZE Windows Notifier`.
fn home() -> PathBuf {
    local_app_data().join(NAME)
}

fn installed_exe() -> PathBuf {
    home().join("GAZE-Windows-Notifier.exe")
}

/// Where versions before 1.1.0 were installed (`%LOCALAPPDATA%\GAZE Notifier`).
fn old_home() -> PathBuf {
    local_app_data().join(OLD_NAME)
}

/// The connection of an install from before the new name, if any.
fn load_old_conn() -> Option<Conn> {
    std::fs::read(old_home().join("connection.json")).ok().and_then(|b| serde_json::from_slice(&b).ok())
}

fn conn_file() -> PathBuf {
    home().join("connection.json")
}

fn load_conn() -> Option<Conn> {
    std::fs::read(conn_file()).ok().and_then(|b| serde_json::from_slice(&b).ok())
}

fn host_of(url: &str) -> &str {
    url.split("://").nth(1).unwrap_or(url).trim_end_matches('/')
}

fn client(conn: &Conn) -> reqwest::Result<reqwest::Client> {
    let mut b = reqwest::Client::builder()
        .user_agent(concat!("GAZE-Windows-Notifier/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30));
    if !conn.cert.trim().is_empty()
        && let Ok(c) = reqwest::Certificate::from_pem(conn.cert.as_bytes())
    {
        b = b.tls_certs_merge([c]);
    }
    b.build()
}

enum Failed {
    /// GAZE turned the token down (removed, or the account was).
    Denied,
    Other(String),
}

async fn ask(c: &reqwest::Client, conn: &Conn, after: Option<u64>) -> Result<Answer, Failed> {
    let mut url = format!("{}api/desktop/alerts", conn.url);
    if let Some(a) = after {
        url.push_str(&format!("?after={a}"));
    }
    let r = c.get(url).bearer_auth(&conn.token).send().await.map_err(|e| Failed::Other(short(&e)))?;
    match r.status().as_u16() {
        200 => r.json().await.map_err(|e| Failed::Other(short(&e))),
        401 | 403 => Err(Failed::Denied),
        n => Err(Failed::Other(format!("GAZE answered {n}"))),
    }
}

fn short(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        "no answer".into()
    } else if e.is_connect() {
        "can't connect".into()
    } else {
        e.to_string()
    }
}

/// The status line for an answer (or a failure).
fn status_line(conn: &Conn, r: &Result<bool, Failed>) -> String {
    match r {
        Ok(true) => format!("{NAME} — connected to {}", host_of(&conn.url)),
        Ok(false) => format!("{NAME} — Windows notifications are off in GAZE (Settings → Notifications)"),
        Err(Failed::Denied) => format!("{NAME} — GAZE no longer accepts this notifier: download it again"),
        Err(Failed::Other(e)) => format!("{NAME} — can't reach GAZE ({e})"),
    }
}

/// Ask GAZE every few seconds; hand what's new to the icon (`wake`).
async fn watch(conn: Conn, wake: impl Fn()) {
    let c = match client(&conn) {
        Ok(c) => c,
        Err(e) => {
            shared().status = format!("{NAME} — {e}");
            return wake();
        }
    };
    let mut seen: Option<u64> = None;
    loop {
        let r = ask(&c, &conn, seen).await;
        let line = status_line(
            &conn,
            &r.as_ref().map(|a| a.on).map_err(|e| match e {
                Failed::Denied => Failed::Denied,
                Failed::Other(s) => Failed::Other(s.clone()),
            }),
        );
        let mut changed = false;
        {
            let mut s = shared();
            if s.status != line {
                s.status = line;
                changed = true;
            }
        }
        if let Ok(a) = r {
            // GAZE started its list again (fewer than seen): from there.
            let fresh: Vec<Item> = a.items.into_iter().filter(|i| seen.is_some_and(|s| i.seq > s)).collect();
            seen = Some(a.top);
            let paused = shared().paused_until.is_some_and(|t| Instant::now() < t);
            if let Some(it) = fresh.last()
                && !paused
            {
                let picture = if it.picture.is_empty() { None } else { fetch(&c, &conn, &it.picture).await };
                let text = if fresh.len() > 1 { format!("{} (and {} more)", it.text, fresh.len() - 1) } else { it.text.clone() };
                shared().toast = Some(Toast { title: it.title.clone(), text, open: format!("{}{}", conn.url, it.open), picture });
                changed = true;
            }
        }
        if changed {
            wake();
        }
        tokio::time::sleep(EVERY).await;
    }
}

async fn fetch(c: &reqwest::Client, conn: &Conn, name: &str) -> Option<Vec<u8>> {
    let r = c.get(format!("{}api/desktop/pic/{name}", conn.url)).bearer_auth(&conn.token).send().await.ok()?;
    if !r.status().is_success() {
        return None;
    }
    r.bytes().await.ok().map(|b| b.to_vec())
}

/// "Remove from this computer": the access token back to GAZE (best effort).
async fn give_back(conn: &Conn) {
    if conn.token_id.is_empty() {
        return;
    }
    if let Ok(c) = client(conn) {
        let _ = c.delete(format!("{}api/auth/tokens/{}", conn.url, conn.token_id)).bearer_auth(&conn.token).send().await;
    }
}

fn main() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version") {
        println!("{VERSION}");
        return;
    }
    #[cfg(windows)]
    win::main();
    #[cfg(not(windows))]
    eprintln!("{NAME} is a Windows program");
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW};
    use windows_sys::Win32::UI::Shell::{
        NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_LARGE_ICON, NIIF_USER, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIN_BALLOONUSERCLICK, NOTIFYICONDATAW, Shell_NotifyIconW,
        ShellExecuteW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    const CLASS: &str = "GAZE.notifier";
    const WM_TRAY: u32 = WM_APP + 1;
    /// The worker found something: show it.
    const WM_NEWS: u32 = WM_APP + 2;
    const ID_OPEN: usize = 1;
    const ID_PAUSE: usize = 2;
    const ID_AUTOSTART: usize = 3;
    const ID_REMOVE: usize = 4;
    const ID_QUIT: usize = 5;
    const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const RUN_NAME: &str = NAME;

    static HWND_: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
    static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
    static ICON: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
    static BALLOON_ICON: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
    static CLICK: Mutex<String> = Mutex::new(String::new());
    static CONN: Mutex<Option<Conn>> = Mutex::new(None);

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    fn copy(dst: &mut [u16], s: &str) {
        let n = dst.len() - 1;
        for (d, c) in dst.iter_mut().zip(s.encode_utf16().take(n)) {
            *d = c;
        }
    }

    fn tell(text: &str) {
        let (t, c) = (w(text), w(NAME));
        unsafe {
            MessageBoxW(null_mut(), t.as_ptr(), c.as_ptr(), MB_OK | MB_ICONINFORMATION);
        }
    }

    fn ask(text: &str) -> bool {
        let (t, c) = (w(text), w(NAME));
        unsafe { MessageBoxW(null_mut(), t.as_ptr(), c.as_ptr(), MB_YESNO | MB_ICONQUESTION) == IDYES }
    }

    fn open(target: &str) {
        // Only web addresses: never a file or a program.
        if !(target.starts_with("http://") || target.starts_with("https://")) {
            return;
        }
        let (op, t) = (w("open"), w(target));
        unsafe {
            ShellExecuteW(null_mut(), op.as_ptr(), t.as_ptr(), null(), null(), SW_SHOWNORMAL);
        }
    }

    fn conn() -> Option<Conn> {
        CONN.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    // ---------- installing ----------

    fn autostart_on() -> bool {
        let (k, v) = (w(RUN_KEY), w(RUN_NAME));
        let mut len = 0u32;
        unsafe { RegGetValueW(HKEY_CURRENT_USER, k.as_ptr(), v.as_ptr(), RRF_RT_REG_SZ, null_mut(), null_mut(), &mut len) == 0 }
    }

    fn set_autostart(on: bool) {
        let (k, v) = (w(RUN_KEY), w(RUN_NAME));
        unsafe {
            if on {
                let cmd = w(&format!("\"{}\"", installed_exe().display()));
                RegSetKeyValueW(HKEY_CURRENT_USER, k.as_ptr(), v.as_ptr(), REG_SZ, cmd.as_ptr() as *const c_void, (cmd.len() * 2) as u32);
            } else {
                RegDeleteKeyValueW(HKEY_CURRENT_USER, k.as_ptr(), v.as_ptr());
            }
        }
    }

    /// A notifier already running (an older copy): asked to close.
    fn close_running() {
        let class = w(CLASS);
        for _ in 0..20 {
            let h = unsafe { FindWindowW(class.as_ptr(), null()) };
            if h.is_null() {
                return;
            }
            unsafe { PostMessageW(h, WM_CLOSE, 0, 0) };
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    /// Give an access token back to GAZE now (at most 10 seconds).
    fn give_back_now(c: &Conn) {
        if let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() {
            rt.block_on(async { tokio::time::timeout(Duration::from_secs(10), give_back(c)).await.ok() });
        }
    }

    /// An install from before the new name ("GAZE Notifier", closed by
    /// `close_running` with this one): its start-up entry, program and
    /// connection removed, so the two never run side by side. Its access
    /// token is given back unless `keep` is that connection (carried over).
    fn remove_old_install(keep: &Conn) {
        let (k, v) = (w(RUN_KEY), w(OLD_NAME));
        unsafe {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, k.as_ptr(), v.as_ptr());
        }
        let old = old_home();
        if !old.exists() {
            return;
        }
        if let Some(c) = load_old_conn()
            && c.token != keep.token
        {
            give_back_now(&c);
        }
        let _ = std::fs::remove_file(old.join("connection.json"));
        for (i, f) in ["GAZE-Notifier.exe", "GAZE-Notifier.old.exe"].iter().enumerate() {
            let p = old.join(f);
            // One still closing can't be deleted, but it can be moved out of the way.
            if p.exists() && std::fs::remove_file(&p).is_err() {
                let _ = std::fs::rename(&p, std::env::temp_dir().join(format!("GAZE-Notifier-removed-{}-{i}.exe", std::process::id())));
            }
        }
        let _ = std::fs::remove_dir(&old);
    }

    /// Started from a download: copy itself and its connection to
    /// `%LOCALAPPDATA%\GAZE Windows Notifier`, start with Windows, start that copy.
    fn install(me: &std::path::Path, conn: &Conn) -> Result<(), String> {
        let bytes = std::fs::read(me).map_err(|e| format!("can't read this program: {e}"))?;
        std::fs::create_dir_all(home()).map_err(|e| format!("can't make {}: {e}", home().display()))?;
        // Any notifier running (this one's older copy, or one from before the new name).
        close_running();
        remove_old_install(conn);
        let exe = installed_exe();
        // A copy that won't close (still starting): moved aside, which Windows allows.
        if exe.exists() && std::fs::remove_file(&exe).is_err() {
            let _ = std::fs::rename(&exe, home().join("GAZE-Windows-Notifier.old.exe"));
        }
        std::fs::write(&exe, pack::strip(&bytes)).map_err(|e| format!("can't install: {e}"))?;
        std::fs::write(conn_file(), serde_json::to_vec_pretty(conn).unwrap_or_default()).map_err(|e| format!("can't save the connection: {e}"))?;
        set_autostart(true);
        std::process::Command::new(&exe).spawn().map_err(|e| format!("installed, but it didn't start: {e}"))?;
        Ok(())
    }

    /// "Remove from this computer".
    fn uninstall() {
        if let Some(c) = conn() {
            give_back_now(&c);
        }
        set_autostart(false);
        let _ = std::fs::remove_file(conn_file());
        let _ = std::fs::remove_file(home().join("GAZE-Windows-Notifier.old.exe"));
        // The running program can't be deleted, but it can be moved out of the way (into the temporary folder).
        let _ = std::fs::rename(installed_exe(), std::env::temp_dir().join(format!("GAZE-Windows-Notifier-removed-{}.exe", std::process::id())));
        let _ = std::fs::remove_dir(home());
    }

    pub fn main() {
        let me = std::env::current_exe().unwrap_or_default();
        // (Windows paths: any letter case.)
        let from_home = me.parent().is_some_and(|p| p.as_os_str().eq_ignore_ascii_case(home().as_os_str()));
        let carried = std::fs::read(&me).ok().and_then(|b| pack::unpack(&b));
        if !from_home {
            // (A copy without a connection takes over an older install's.)
            match carried.or_else(load_conn).or_else(load_old_conn) {
                Some(c) => match install(&me, &c) {
                    Ok(()) => tell(&format!(
                        "{NAME} is installed.\n\nIts icon is next to the clock (perhaps under the ^ arrow). GAZE's notifications from {} show on this computer from now on, and it starts with Windows.\n\nWhich alerts are told is chosen in GAZE: Settings → Notifications, the Windows column. You can delete the downloaded file.",
                        host_of(&c.url)
                    )),
                    Err(e) => tell(&format!("{NAME} couldn't be installed: {e}")),
                },
                None => tell(&format!("This copy of {NAME} doesn't know which GAZE to connect to.\n\nDownload it from GAZE itself: Settings → {NAME} → Download.")),
            }
            return;
        }
        let Some(c) = load_conn().or(carried) else {
            tell(&format!("{NAME} has no connection to GAZE. Download it again from GAZE: Settings → {NAME}."));
            return;
        };
        let _ = std::fs::remove_file(home().join("GAZE-Windows-Notifier.old.exe"));
        *CONN.lock().unwrap_or_else(|e| e.into_inner()) = Some(c.clone());
        shared().status = format!("{NAME} — connecting to {}", host_of(&c.url));
        std::thread::spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
            rt.block_on(watch(c, || {
                let h = HWND_.load(Ordering::SeqCst);
                if !h.is_null() {
                    unsafe { PostMessageW(h, WM_NEWS, 0, 0) };
                }
            }));
        });
        unsafe { run() };
    }

    // ---------- the icon ----------

    fn icon_data(hwnd: HWND) -> NOTIFYICONDATAW {
        let mut d: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        d.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        d.hWnd = hwnd;
        d.uID = 1;
        d
    }

    unsafe fn add_icon(hwnd: HWND) {
        let mut d = icon_data(hwnd);
        d.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        d.uCallbackMessage = WM_TRAY;
        d.hIcon = ICON.load(Ordering::SeqCst);
        copy(&mut d.szTip, &shared().status);
        unsafe { Shell_NotifyIconW(NIM_ADD, &d) };
    }

    /// A Windows icon of a JPEG picture (the notification's picture).
    unsafe fn picture_icon(jpg: &[u8]) -> HICON {
        let mut dec = jpeg_decoder::Decoder::new(jpg);
        let Ok(px) = dec.decode() else { return null_mut() };
        let Some(info) = dec.info() else { return null_mut() };
        if info.pixel_format != jpeg_decoder::PixelFormat::RGB24 {
            return null_mut();
        }
        let (wd, ht) = (info.width as i32, info.height as i32);
        let bgra: Vec<u8> = px.as_chunks::<3>().0.iter().flat_map(|&[r, g, b]| [b, g, r, 255]).collect();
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

    /// The status in the icon's tip, and a notification if one came.
    unsafe fn show_news(hwnd: HWND) {
        let (status, toast) = {
            let mut s = shared();
            (s.status.clone(), s.toast.take())
        };
        let mut d = icon_data(hwnd);
        d.uFlags = NIF_TIP;
        copy(&mut d.szTip, &status);
        if let Some(t) = toast {
            d.uFlags |= NIF_INFO;
            copy(&mut d.szInfoTitle, &t.title);
            copy(&mut d.szInfo, &t.text);
            let icon = t.picture.as_deref().map(|p| unsafe { picture_icon(p) }).unwrap_or(null_mut());
            if !icon.is_null() {
                d.dwInfoFlags = NIIF_USER | NIIF_LARGE_ICON;
                d.hBalloonIcon = icon;
            }
            *CLICK.lock().unwrap_or_else(|e| e.into_inner()) = t.open;
            unsafe { Shell_NotifyIconW(NIM_MODIFY, &d) };
            let old = BALLOON_ICON.swap(icon, Ordering::SeqCst);
            if !old.is_null() {
                unsafe { DestroyIcon(old) };
            }
        } else {
            unsafe { Shell_NotifyIconW(NIM_MODIFY, &d) };
        }
    }

    unsafe fn menu(hwnd: HWND) {
        let c = conn();
        let paused = shared().paused_until.is_some_and(|t| Instant::now() < t);
        unsafe {
            let m = CreatePopupMenu();
            let add = |id: usize, text: &str, flags: u32| {
                let t = w(text);
                AppendMenuW(m, MF_STRING | flags, id, t.as_ptr());
            };
            let head = w(&format!("{}{}", shared().status, c.as_ref().filter(|c| !c.user.is_empty()).map(|c| format!(" (as {})", c.user)).unwrap_or_default()));
            AppendMenuW(m, MF_STRING | MF_GRAYED, 0, head.as_ptr());
            AppendMenuW(m, MF_SEPARATOR, 0, null());
            add(ID_OPEN, "Open GAZE", 0);
            add(ID_PAUSE, if paused { "Notify again now" } else { "Quiet for an hour" }, 0);
            add(ID_AUTOSTART, "Start with Windows", if autostart_on() { MF_CHECKED } else { 0 });
            AppendMenuW(m, MF_SEPARATOR, 0, null());
            add(ID_REMOVE, "Remove from this computer…", 0);
            add(ID_QUIT, &format!("Quit (version {VERSION})"), 0);
            let mut pt = POINT { x: 0, y: 0 };
            GetCursorPos(&mut pt);
            SetForegroundWindow(hwnd);
            let id = TrackPopupMenu(m, TPM_RETURNCMD | TPM_NONOTIFY, pt.x, pt.y, 0, hwnd, null()) as usize;
            DestroyMenu(m);
            match id {
                ID_OPEN => {
                    if let Some(c) = &c {
                        open(&c.url);
                    }
                }
                ID_PAUSE => {
                    shared().paused_until = if paused { None } else { Some(Instant::now() + Duration::from_secs(3600)) };
                }
                ID_AUTOSTART => set_autostart(!autostart_on()),
                ID_REMOVE => {
                    if ask(&format!(
                        "Remove {NAME} from this computer?\n\nNotifications stop here, its access to GAZE is taken back, and it no longer starts with Windows. GAZE itself isn't changed."
                    )) {
                        uninstall();
                        DestroyWindow(hwnd);
                    }
                }
                ID_QUIT => {
                    DestroyWindow(hwnd);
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
                            if let Some(c) = conn() {
                                open(&c.url);
                            }
                        }
                        WM_RBUTTONUP | WM_CONTEXTMENU => menu(hwnd),
                        NIN_BALLOONUSERCLICK => {
                            let url = std::mem::take(&mut *CLICK.lock().unwrap_or_else(|e| e.into_inner()));
                            open(&url);
                        }
                        _ => {}
                    }
                    0
                }
                WM_NEWS => {
                    show_news(hwnd);
                    0
                }
                WM_CLOSE => {
                    DestroyWindow(hwnd);
                    0
                }
                WM_DESTROY => {
                    Shell_NotifyIconW(NIM_DELETE, &icon_data(hwnd));
                    HWND_.store(null_mut(), Ordering::SeqCst);
                    PostQuitMessage(0);
                    0
                }
                m if m != 0 && m == TASKBAR_CREATED.load(Ordering::SeqCst) => {
                    add_icon(hwnd);
                    0
                }
                _ => DefWindowProcW(hwnd, msg, wp, lp),
            }
        }
    }

    unsafe fn run() {
        unsafe {
            let inst = GetModuleHandleW(null());
            let class = w(CLASS);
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
            let title = w(NAME);
            let hwnd = CreateWindowExW(0, class.as_ptr(), title.as_ptr(), 0, 0, 0, 0, 0, null_mut(), null_mut(), inst, null());
            if hwnd.is_null() {
                return;
            }
            HWND_.store(hwnd, Ordering::SeqCst);
            let png = include_bytes!("../../static/tray.png");
            let size = GetSystemMetrics(SM_CXSMICON).max(16);
            let icon = CreateIconFromResourceEx(png.as_ptr(), png.len() as u32, 1, 0x0003_0000, size, size, LR_DEFAULTCOLOR);
            ICON.store(icon, Ordering::SeqCst);
            add_icon(hwnd);
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_lines_say_what_to_do() {
        let c = Conn { url: "http://192.168.1.20:8080/".into(), ..Default::default() };
        assert_eq!(status_line(&c, &Ok(true)), "GAZE Windows Notifier — connected to 192.168.1.20:8080");
        assert!(status_line(&c, &Ok(false)).contains("off in GAZE"));
        assert!(status_line(&c, &Err(Failed::Denied)).contains("download it again"));
        // Windows cuts the icon's tip at 127 characters.
        assert!(status_line(&c, &Err(Failed::Other("can't connect".into()))).chars().count() < 128);
    }
}
