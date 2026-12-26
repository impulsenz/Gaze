//! What GAZE runs on and how it is set up, for whoever reads the log of a computer they can't look at: which Windows,
//! which graphics card with which driver, which drives, what protects the computer. When something fails on one computer
//! and not on another, the reason is usually here.
//!
//! In the log at every start (`run`: one line, all of it behind it) and in the report (`report.rs`). What Windows knows
//! about itself is read from its registry: that needs no rights, takes no time and works where PowerShell is blocked.

use crate::config::{CameraConfig, Config};
use crate::manager::Manager;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;
use tracing::info;

/// (What it is, what it says)
type Facts = Vec<(&'static str, String)>;

/// Runs once, at the start.
pub async fn run(mgr: Arc<Manager>) {
    let (short, all) = (short(), facts(&mgr).await);
    info!(detail = all, "GAZE {} runs on {short}", env!("CARGO_PKG_VERSION"));
    let set = settings(&mgr.config());
    match set.len() {
        0 => info!("all settings are the usual ones"),
        n => info!(detail = set.join("\n"), "{n} setting{} not the usual one{}", if n == 1 { " is" } else { "s are" }, if n == 1 { "" } else { "s" }),
    }
}

/// "7.9 GB", "128 GB".
pub fn gb(bytes: u64) -> String {
    let gb = bytes as f64 / 1e9;
    if gb < 10.0 { format!("{gb:.1} GB") } else { format!("{gb:.0} GB") }
}

/// How much the computer has, and how much its page file holds.
fn memory() -> (u64, u64) {
    let all = sysinfo::RefreshKind::nothing().with_memory(sysinfo::MemoryRefreshKind::everything());
    sysinfo::System::new_with_specifics(all).map_or((0, 0), |s| (s.total_memory(), s.total_swap()))
}

/// The computer in a few words.
fn short() -> String {
    let mut parts = own::short();
    parts.push(format!("{} memory", gb(memory().0)));
    parts.join(", ")
}

/// All of it, a line each.
pub async fn facts(mgr: &Manager) -> String {
    let cfg = mgr.config();
    let caps = crate::ffmpeg::capabilities(&cfg.server.ffmpeg_path).await;
    let list = |l: &[String]| if l.is_empty() { "none".to_string() } else { l.join(", ") };
    let mut all: Facts = vec![("GAZE", format!("{} in {}, running for {}", env!("CARGO_PKG_VERSION"), own_file(), crate::load::in_words(crate::load::running_for())))];
    // (Asks the registry and the drives: not on a thread that others wait for.)
    all.extend(tokio::task::spawn_blocking(|| own::facts().into_iter().chain(common()).collect::<Facts>()).await.unwrap_or_default());
    let hw = &cfg.hardware;
    all.push(("ffmpeg", format!("{} ({})", caps.ffmpeg_version, cfg.server.ffmpeg_path)));
    all.push(("ffmpeg can use", format!("to decode: {}; to encode: {}", list(&caps.hwaccels), list(&caps.encoders))));
    let how = if hw.auto { "chosen by GAZE" } else { "set by hand" };
    all.push(("video work", format!("decoding {}, encoding {}, {how}", hw.hwaccel, hw.encoder)));
    all.push(("AI", crate::infer::status()));
    let go2rtc = match (cfg.streaming.engine.as_str(), crate::go2rtc::status()) {
        ("go2rtc", s) if s.is_empty() => "chosen; it is being started".into(),
        ("go2rtc", s) => s,
        _ => "not used".into(),
    };
    all.push(("go2rtc", go2rtc));
    for (what, dir) in [("data", mgr.data_dir.as_path()), ("recordings", &cfg.storage.dir), ("deep storage", &cfg.storage.archive.dir)] {
        if !dir.as_os_str().is_empty() {
            all.push((what, place(dir)));
        }
    }
    let mut out = String::new();
    for (what, says) in all {
        let _ = writeln!(out, "{what}: {}", says.trim());
    }
    out + &crate::load::now()
}

fn own_file() -> String {
    std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default()
}

/// A folder, and what kind of place it is.
fn place(dir: &Path) -> String {
    let full = std::path::absolute(dir).unwrap_or(dir.to_path_buf());
    let kind = if crate::storage::is_network_path(&full) {
        " (on the network)"
    } else if full.to_string_lossy().contains("OneDrive") {
        " (in OneDrive, which copies it to the internet)"
    } else {
        ""
    };
    format!("{}{kind}", full.display())
}

/// What is asked the same way everywhere: memory, drives, networks.
fn common() -> Facts {
    let mut out: Facts = Vec::new();
    let (memory, page_file) = memory();
    out.push(("memory", format!("{}, page file {}", gb(memory), gb(page_file))));
    let mut has: Vec<&str> = Vec::new();
    let mut lacks: Vec<&str> = Vec::new();
    #[cfg(target_arch = "x86_64")]
    for (name, there) in [
        ("SSE4.2", is_x86_feature_detected!("sse4.2")),
        ("AVX", is_x86_feature_detected!("avx")),
        ("AVX2", is_x86_feature_detected!("avx2")),
        ("FMA", is_x86_feature_detected!("fma")),
    ] {
        if there { has.push(name) } else { lacks.push(name) }
    }
    let cores = std::thread::available_parallelism().map_or(0, |n| n.get());
    let lacks = if lacks.is_empty() { String::new() } else { format!(", but not {}", lacks.join(", ")) };
    out.push(("processor", format!("{cores} threads for GAZE; it knows {}{lacks}", has.join(", "))));
    if let Ok(disks) = sysinfo::Disks::new_with_refreshed_list() {
        for d in &disks {
            let (name, fs) = (d.name().to_string_lossy(), d.file_system().to_string_lossy());
            let removable = if d.is_removable() { ", removable" } else { "" };
            out.push(("drive", format!("{} {name} {}, {fs}{removable}, {} free of {}", d.mount_point().display(), d.kind(), gb(d.available_space()), gb(d.total_space()))));
        }
    }
    for i in if_addrs::get_if_addrs().unwrap_or_default() {
        if let if_addrs::IfAddr::V4(a) = &i.addr
            && !a.is_loopback()
        {
            out.push(("network", format!("{} {}/{}", i.name, a.ip, a.prefixlen)));
        }
    }
    out
}

#[cfg(windows)]
mod own {
    //! What Windows knows.
    use super::{Facts, gb};
    use reg::{keys, number, text};
    use std::path::Path;

    const WINDOWS: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    const CONTROL: &str = r"SYSTEM\CurrentControlSet\Control";

    /// What the registry says there, if anything.
    fn said(key: &str, name: &str) -> String {
        text(key, name).map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).unwrap_or("not known".into())
    }

    fn windows() -> String {
        let get = |n: &str| text(WINDOWS, n).unwrap_or_default();
        let build: u32 = get("CurrentBuild").parse().unwrap_or(0);
        // (Windows 11 still calls itself 10 in there.)
        let name = if build >= 22000 { get("ProductName").replace("Windows 10", "Windows 11") } else { get("ProductName") };
        let version = text(WINDOWS, "DisplayVersion").or_else(|| text(WINDOWS, "ReleaseId")).map_or(String::new(), |v| format!(" {v}"));
        format!("{name}{version} ({build}.{})", number(WINDOWS, "UBR").unwrap_or(0))
    }

    /// "32.0.15.6094" is what NVIDIA calls 560.94.
    pub(super) fn known_as(maker: &str, version: &str) -> String {
        let digits: String = version.chars().filter(char::is_ascii_digit).collect();
        match digits.len().checked_sub(5) {
            Some(i) if maker.contains("NVIDIA") => format!("{version} = {}.{}", &digits[i..i + 3], &digits[i + 3..]),
            _ => version.to_string(),
        }
    }

    fn graphics() -> Vec<String> {
        let class = format!(r"{CONTROL}\Class\{{4d36e968-e325-11ce-bfc1-08002be10318}}");
        let card = |k: String| {
            let key = format!(r"{class}\{k}");
            let get = |n: &str| text(&key, n).unwrap_or_default();
            let name = text(&key, "DriverDesc")?;
            let memory = number(&key, "HardwareInformation.qwMemorySize").map_or(String::new(), |m| format!(", {} memory", gb(m)));
            Some(format!("{name}, driver {} of {}{memory}", known_as(&get("ProviderName"), &get("DriverVersion")), get("DriverDate")))
        };
        // ("0000", "0001", …; the others are settings.)
        keys(&class).into_iter().filter(|k| k.bytes().all(|b| b.is_ascii_digit())).filter_map(card).collect()
    }

    pub fn short() -> Vec<String> {
        let cpu = text(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0", "ProcessorNameString").unwrap_or_default();
        let mut out = vec![windows(), cpu.trim().to_string()];
        out.extend(graphics());
        out
    }

    pub fn facts() -> Facts {
        let mut out: Facts = Vec::new();
        let on = |n: Option<u64>| match n {
            Some(0) => "off",
            Some(_) => "on",
            None => "not set",
        };
        let edition = said(WINDOWS, "EditionID");
        let bare = if edition.ends_with('N') { " (an edition without Microsoft's media parts)" } else { "" };
        out.push(("Windows", format!("{}, edition {edition}{bare}", windows())));
        let up = sysinfo::System::uptime().map(|s| crate::load::in_words(std::time::Duration::from_secs(s))).unwrap_or_default();
        out.push(("on since", format!("{up} (fast startup: {})", on(number(&format!(r"{CONTROL}\Session Manager\Power"), "HiberbootEnabled")))));
        let bios = |(before, n): (&str, &str)| text(r"HARDWARE\DESCRIPTION\System\BIOS", n).filter(|t| !t.trim().is_empty()).map(|t| format!("{before}{}", t.trim()));
        let parts = [("", "SystemManufacturer"), ("", "SystemProductName"), ("BIOS of ", "BIOSVendor"), ("version ", "BIOSVersion"), ("from ", "BIOSReleaseDate")];
        let machine = parts.into_iter().filter_map(bios).collect::<Vec<_>>().join(", ");
        let machine = if machine.is_empty() { "not known".into() } else { machine };
        let low = machine.to_lowercase();
        let made_up = ["virtual", "vmware", "qemu", "kvm", "xen", "parallels", "proxmox", "bochs", "innotek", "google compute", "amazon ec2"].iter().any(|v| low.contains(v));
        out.push(("computer", machine + if made_up { " (a virtual machine)" } else { "" }));
        let cpu = r"HARDWARE\DESCRIPTION\System\CentralProcessor\0";
        // (GAZE is made for x64: on an ARM computer Windows translates it.)
        let kind = said(&format!(r"{CONTROL}\Session Manager\Environment"), "PROCESSOR_ARCHITECTURE");
        out.push(("processor", format!("{}, {} MHz, {kind}", said(cpu, "ProcessorNameString"), number(cpu, "~MHz").unwrap_or(0))));
        out.extend(graphics().into_iter().map(|g| ("graphics card", g)));
        out.push(("graphics cards' own scheduling", on(number(&format!(r"{CONTROL}\GraphicsDrivers"), "HwSchMode").map(|m| m - 1)).to_string()));
        // What the drivers and Windows bring for video and the AI.
        let folder = std::env::var("SystemRoot").unwrap_or(r"C:\Windows".into()) + r"\System32\";
        let parts = [
            ("NVIDIA encoder", "nvEncodeAPI64.dll"),
            ("NVIDIA decoder", "nvcuvid.dll"),
            ("AMD encoder", "amfrt64.dll"),
            ("Intel Quick Sync", "libmfxhw64.dll"),
            ("Intel oneVPL", "libmfx64-gen.dll"),
            ("Media Foundation", "mfplat.dll"),
            ("DirectML", "DirectML.dll"),
            ("Direct3D 12", "d3d12.dll"),
            ("Visual C++ runtime", "msvcp140.dll"),
            ("Visual C++ runtime (new part)", "vcruntime140_1.dll"),
        ];
        let (there, missing): (Vec<_>, Vec<_>) = parts.into_iter().partition(|(_, f)| Path::new(&format!("{folder}{f}")).exists());
        let names = |l: Vec<(&str, &str)>| if l.is_empty() { "none".to_string() } else { l.into_iter().map(|(n, _)| n).collect::<Vec<_>>().join(", ") };
        out.push(("parts for video and AI", format!("there: {}; not there: {}", names(there), names(missing))));
        out.push(("runs as", runs_as()));
        out.push(("power", power()));
        let zone = format!(r"{CONTROL}\TimeZoneInformation");
        let clock = said(r"SYSTEM\CurrentControlSet\Services\W32Time\Parameters", "Type");
        out.push(("clock", format!("{} ({}), set by itself: {clock}", said(&zone, "TimeZoneKeyName"), crate::pulse::utc(crate::clock::Local::now().offset()))));
        out.push((
            "letters",
            format!("code page {}, long paths {}", said(&format!(r"{CONTROL}\Nls\CodePage"), "ACP"), on(number(&format!(r"{CONTROL}\FileSystem"), "LongPathsEnabled"))),
        ));
        let cards = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\NetworkCards";
        out.extend(keys(cards).into_iter().filter_map(|k| Some(("network card", text(&format!(r"{cards}\{k}"), "Description")?))));
        // What may keep GAZE from writing or running something.
        let av = r"SOFTWARE\Microsoft\Security Center\Provider\Av";
        let names: Vec<String> = keys(av).into_iter().filter_map(|k| text(&format!(r"{av}\{k}"), "DISPLAYNAME")).collect();
        let guard = r"SOFTWARE\Microsoft\Windows Defender\Windows Defender Exploit Guard\Controlled Folder Access";
        out.push((
            "protection",
            format!(
                "antivirus: {}; Controlled folder access {}; Smart App Control {}; memory integrity {}",
                if names.is_empty() { "not known".to_string() } else { names.join(", ") },
                on(number(guard, "EnableControlledFolderAccess")),
                match number(&format!(r"{CONTROL}\CI\Policy"), "VerifiedAndReputablePolicyState") {
                    Some(1) => "on",
                    Some(2) => "is still deciding",
                    _ => "off",
                },
                on(number(&format!(r"{CONTROL}\DeviceGuard\Scenarios\HypervisorEnforcedCodeIntegrity"), "Enabled")),
            ),
        ));
        out
    }

    fn runs_as() -> String {
        use windows_sys::Win32::UI::Shell::IsUserAnAdmin;
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_REMOTESESSION};
        // SAFETY: both only ask.
        let (admin, remote) = unsafe { (IsUserAnAdmin() != 0, GetSystemMetrics(SM_REMOTESESSION) != 0) };
        let how = if std::env::args().any(|a| a == "--service") { "a Windows service" } else { "a program" };
        format!("{how}, {} administrator rights{}", if admin { "with" } else { "without" }, if remote { ", in a Remote Desktop session" } else { "" })
    }

    fn power() -> String {
        use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
        let mut s = SYSTEM_POWER_STATUS::default();
        // SAFETY: writes into `s`.
        let known = unsafe { GetSystemPowerStatus(&mut s) } != 0;
        let from = match (known, s.ACLineStatus, s.BatteryFlag) {
            (true, 0, _) => format!("on battery ({} %)", s.BatteryLifePercent),
            // (128: it has no battery.)
            (true, _, f) if f & 128 == 0 => format!("plugged in, with a battery ({} %)", s.BatteryLifePercent),
            _ => "plugged in".to_string(),
        };
        let plan = said(r"SYSTEM\CurrentControlSet\Control\Power\User\PowerSchemes", "ActivePowerScheme");
        let plan = match plan.split('-').next().unwrap_or_default() {
            "381b4222" => "balanced".to_string(),
            "8c5e7fda" => "high performance".into(),
            "a1841308" => "power saver".into(),
            "e9a42b02" => "best performance".into(),
            _ => plan,
        };
        format!("{from}; power plan: {plan}")
    }

    mod reg {
        //! Reads what stands for the whole computer (HKEY_LOCAL_MACHINE).
        use std::ptr::{null, null_mut};
        use windows_sys::Win32::System::Registry::{
            HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_DWORD, REG_QWORD, RRF_RT_ANY, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW,
        };

        fn w(s: &str) -> Vec<u16> {
            s.encode_utf16().chain(Some(0)).collect()
        }

        pub fn text(key: &str, name: &str) -> Option<String> {
            let (k, n) = (w(key), w(name));
            let mut buf = [0u16; 1024];
            let mut len = size_of_val(&buf) as u32;
            // SAFETY: writes at most `len` bytes into `buf`.
            let r = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, k.as_ptr(), n.as_ptr(), RRF_RT_REG_SZ, null_mut(), buf.as_mut_ptr().cast(), &mut len) };
            (r == 0).then(|| String::from_utf16_lossy(&buf[..(len as usize / 2).saturating_sub(1)]))
        }

        pub fn number(key: &str, name: &str) -> Option<u64> {
            let (k, n) = (w(key), w(name));
            let (mut v, mut len, mut kind) = (0u64, 8u32, 0u32);
            // SAFETY: writes at most 8 bytes into `v`.
            let r = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, k.as_ptr(), n.as_ptr(), RRF_RT_ANY, &mut kind, (&raw mut v).cast(), &mut len) };
            // (Some drivers write a number as bytes.)
            (r == 0 && (kind == REG_DWORD || kind == REG_QWORD || len == 4 || len == 8)).then_some(v)
        }

        /// The names of the keys in a key.
        pub fn keys(key: &str) -> Vec<String> {
            let k = w(key);
            let mut h: HKEY = null_mut();
            let mut out = Vec::new();
            // SAFETY: the key is open while it is asked; each name is written into `name`, at most `len` letters.
            unsafe {
                if RegOpenKeyExW(HKEY_LOCAL_MACHINE, k.as_ptr(), 0, KEY_READ, &mut h) != 0 {
                    return out;
                }
                loop {
                    let mut name = [0u16; 256];
                    let mut len = name.len() as u32;
                    if RegEnumKeyExW(h, out.len() as u32, name.as_mut_ptr(), &mut len, null(), null_mut(), null_mut(), null_mut()) != 0 {
                        break;
                    }
                    out.push(String::from_utf16_lossy(&name[..len as usize]));
                }
                RegCloseKey(h);
            }
            out
        }
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn windows_tells_about_itself() {
            println!("{:?}", super::short());
            let all = super::facts();
            all.iter().for_each(|(a, b)| println!("{a}: {b}"));
            let get = |n: &str| all.iter().find(|(a, _)| *a == n).map(|(_, b)| b.clone()).unwrap_or_default();
            assert!(get("Windows").contains("Windows"), "{all:?}");
            assert!(get("processor").contains("AMD64"), "{all:?}");
            assert!(get("clock").contains("UTC"), "{all:?}");
            assert!(super::windows().starts_with("Windows"), "{}", super::windows());
        }

        #[test]
        fn says_nvidia_versions_as_nvidia_does() {
            assert_eq!(super::known_as("NVIDIA", "32.0.15.6094"), "32.0.15.6094 = 560.94");
            assert_eq!(super::known_as("Advanced Micro Devices, Inc.", "32.0.12033.1030"), "32.0.12033.1030");
        }
    }
}

#[cfg(not(windows))]
mod own {
    //! (The builds that run the tests during development.)
    pub fn short() -> Vec<String> {
        vec![sysinfo::System::long_os_version().unwrap_or_default()]
    }

    pub fn facts() -> super::Facts {
        short().into_iter().map(|s| ("system", s)).collect()
    }
}

// ---------- the settings ----------

/// Every setting by its place ("storage.retention_days", "cameras[Garage].url"): as it is, and as it may be shown.
type Places = BTreeMap<String, (String, String)>;

fn places(cfg: &impl serde::Serialize, start: &str) -> Places {
    let mut out = Places::new();
    if let Ok(toml::Value::Table(t)) = toml::Value::try_from(cfg) {
        table(&t, start, false, &mut out);
    }
    out
}

fn table(t: &toml::Table, start: &str, hooks: bool, out: &mut Places) {
    for (key, v) in t {
        let place = if start.is_empty() { key.clone() } else { format!("{start}.{key}") };
        value(key, v, &place, hooks || key == "webhooks", out);
    }
}

fn value(key: &str, v: &toml::Value, place: &str, hooks: bool, out: &mut Places) {
    match v {
        toml::Value::Table(t) => table(t, place, hooks, out),
        toml::Value::Array(items) if items.iter().any(|i| i.is_table()) => {
            for (n, item) in items.iter().enumerate() {
                let name = ["name", "id"].iter().find_map(|k| item.get(k)?.as_str()).map_or(n.to_string(), String::from);
                value(key, item, &format!("{place}[{name}]"), hooks, out);
            }
        }
        toml::Value::String(s) => {
            out.insert(place.to_string(), (s.clone(), crate::secrets::shown(key, s, hooks)));
        }
        other => {
            let all = other.to_string();
            out.insert(place.to_string(), (all.clone(), crate::secrets::shown_list(key, all, other.as_array().map_or(0, Vec::len))));
        }
    }
}

/// The settings that aren't what they are when nobody changes them, without what is secret in them.
pub fn settings(cfg: &Config) -> Vec<String> {
    // (With what GAZE itself fills in for these cameras.)
    let cameras = cfg.cameras.iter().map(|c| CameraConfig { id: c.id.clone(), ..Default::default() }).collect();
    let mut usual = Config { cameras, ..Default::default() };
    usual.migrate();
    usual.settings_version = cfg.settings_version;
    let usual = places(&usual, "");
    let usual_camera = places(&CameraConfig::default(), "");
    let differs = |(place, (value, _)): &(String, (String, String))| {
        let of_camera = place.strip_prefix("cameras[").and_then(|p| p.split_once("].")).and_then(|(_, p)| usual_camera.get(p));
        of_camera.or(usual.get(place)).map_or(!value.is_empty() && value != "[]", |(u, _)| u != value)
    };
    places(cfg, "").into_iter().filter(differs).map(|(place, (_, shown))| format!("{place} = {shown}")).collect()
}

/// What was changed in the settings, for the log: "storage.retention_days: 14 → 30".
pub fn changes(old: &Config, new: &Config) -> Vec<String> {
    let (old, new) = (places(old, ""), places(new, ""));
    // (The sign-in of a cloud account renews itself every hour.)
    let own = |p: &&String| *p != "cloud.token";
    let mut out = Vec::new();
    for (place, (now, shown)) in new.iter().filter(|(p, _)| own(p)) {
        match old.get(place) {
            Some((before, _)) if before == now => {}
            Some((_, before)) if before == shown => out.push(format!("{place}: changed")),
            Some((_, before)) => out.push(format!("{place}: {before} → {shown}")),
            None if now.is_empty() || now == "[]" => {}
            None => out.push(format!("{place}: {shown}")),
        }
    }
    out.extend(old.keys().filter(own).filter(|p| !new.contains_key(*p)).map(|p| format!("{p}: removed")));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_settings_without_their_secrets() {
        let mut cfg = Config::default();
        assert_eq!(settings(&cfg), Vec::<String>::new());
        cfg.storage.retention_days += 7;
        cfg.notify.topic = "my-secret-topic".into();
        cfg.notify.email.to = "someone@example.com".into();
        cfg.notify.known = vec!["Alice".into(), "Bob".into()];
        cfg.webhooks = vec![crate::config::Webhook { name: "home".into(), url: "https://ha.local:8123/api/webhook/abcdef123456".into(), ..Default::default() }];
        cfg.cameras = vec![CameraConfig { id: "g".into(), name: "Garage".into(), url: "rtsp://admin:hunter22@10.0.0.5:554/live".into(), ..Default::default() }];
        cfg.migrate();
        let all = settings(&cfg).join("\n");
        assert!(!all.contains("per_camera"), "what GAZE fills in for every camera: {all}");
        assert!(all.contains(&format!("storage.retention_days = {}", cfg.storage.retention_days)), "{all}");
        assert!(all.contains("cameras[Garage].url = rtsp://admin:****@10.0.0.5:554/live"), "{all}");
        assert!(all.contains("webhooks[home].url = https://ha.local:8123/****"), "{all}");
        assert!(all.contains("notify.email.to = s…@example.com"), "{all}");
        for secret in ["hunter22", "my-secret-topic", "someone@", "abcdef123456", "Alice"] {
            assert!(!all.contains(secret), "{secret} in {all}");
        }
    }

    #[test]
    fn looking_at_the_settings_changes_nothing() {
        // A camera that records into the folder named after its id ("front"; "Front" is the same folder on Windows):
        // comparing it with an unnamed camera once gave that folder the unnamed one's name.
        let dir = std::env::temp_dir().join(format!("gaze-usual-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("front")).unwrap();
        let mut cfg = Config { cameras: vec![CameraConfig { id: "front".into(), name: "Front".into(), folder: "front".into(), ..Default::default() }], ..Default::default() };
        cfg.storage.dir = dir.clone();
        assert!(settings(&cfg).iter().any(|s| s == "cameras[Front].name = Front"));
        let mut copy = Config { cameras: vec![CameraConfig { id: "front".into(), ..Default::default() }], ..cfg.clone() };
        copy.migrate();
        let there: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(there, ["front"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn says_what_was_changed() {
        let garage = CameraConfig { id: "g".into(), name: "Garage".into(), url: "rtsp://admin:hunter22@10.0.0.5:554/live".into(), ..Default::default() };
        let mut old = Config { cameras: vec![garage], ..Default::default() };
        old.cloud.token = "{\"access_token\":\"0123456789abcdef\"}".into();
        let mut new = old.clone();
        new.cloud.token = "{\"access_token\":\"fedcba9876543210\"}".into();
        assert_eq!(changes(&old, &new), Vec::<String>::new());
        new.storage.retention_days = 99;
        new.cameras[0].url = "rtsp://admin:hunter23@10.0.0.5:554/live".into();
        let said = changes(&old, &new);
        assert_eq!(said, [String::from("cameras[Garage].url: changed"), format!("storage.retention_days: {} → 99", old.storage.retention_days)]);
        new.cameras.clear();
        assert!(changes(&old, &new).contains(&"cameras[Garage].url: removed".to_string()));
    }

    #[test]
    fn facts_of_this_computer() {
        let all = common();
        assert!(all.iter().any(|(n, v)| *n == "memory" && v.contains("GB")), "{all:?}");
        assert!(!short().is_empty());
        assert!(place(Path::new("/data/OneDrive/x")).ends_with("(in OneDrive, which copies it to the internet)"));
    }
}
