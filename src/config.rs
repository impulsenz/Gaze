//! Configuration stored in a TOML file (default: `nvr.toml`).
//! The web UI edits it, so it is rewritten whenever settings are saved.

use crate::address;
use crate::clock::{NaiveDateTime, NaiveTime};
use crate::sync::MutexExt;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The video decoders and encoders Windows' ffmpeg builds offer (GAZE is a
/// Windows program).
pub const HWACCELS: &[&str] = &["none", "auto", "cuda", "qsv", "d3d11va", "dxva2"];
pub const ENCODERS: &[&str] = &["auto", "libx264", "h264_nvenc", "h264_qsv", "h264_amf", "h264_mf"];
pub const AI_PROVIDERS: &[&str] = &["none", "builtin"];
pub const BUILTIN_MODELS: &[&str] = &["yolox_nano", "yolox_tiny", "yolox_s", "yolox_m", "yolox_l"];
/// Motion mask grid size: one cell per pixel motion detection looks at
/// (a 640×360 picture shrunk 4×).
pub const MASK_W: usize = 160;
pub const MASK_H: usize = 90;
/// The first, coarser mask grid (stored as 576 '0'/'1' characters).
const OLD_MASK_W: usize = 32;
const OLD_MASK_H: usize = 18;

/// Read a motion mask (true = ignore): "160x90:" followed by run lengths
/// (unmasked, masked, unmasked, …), or the old 32×18 '0'/'1' form, which is
/// scaled up. None when empty or invalid.
pub fn decode_mask(s: &str) -> Option<Vec<bool>> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if s.len() == OLD_MASK_W * OLD_MASK_H && s.chars().all(|c| c == '0' || c == '1') {
        let old: Vec<bool> = s.chars().map(|c| c == '1').collect();
        return Some(
            (0..MASK_W * MASK_H)
                .map(|i| {
                    let (x, y) = (i % MASK_W, i / MASK_W);
                    old[(y * OLD_MASK_H / MASK_H) * OLD_MASK_W + x * OLD_MASK_W / MASK_W]
                })
                .collect(),
        );
    }
    let runs = s.strip_prefix(&format!("{MASK_W}x{MASK_H}:"))?;
    let mut out = Vec::with_capacity(MASK_W * MASK_H);
    let mut on = false;
    for r in runs.split(',').filter(|r| !r.is_empty()) {
        let n: usize = r.trim().parse().ok()?;
        if out.len() + n > MASK_W * MASK_H {
            return None;
        }
        out.extend(std::iter::repeat_n(on, n));
        on = !on;
    }
    (out.len() == MASK_W * MASK_H).then_some(out)
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct RemoteServer {
    /// Stays the same when its name or address changes ("s1", "s2" …; `Config::name_servers`).
    pub id: String,
    pub name: String,
    /// Its address, e.g. https://cabin.tail1234.ts.net:8443
    pub url: String,
    /// An API token made on that server.
    pub token: String,
    /// It uses its own certificate (not a trusted one): accept it anyway.
    pub trust_own_cert: bool,
    /// Only these of its cameras (empty: all of them). Before 1.0.58; now `hidden` says which are left out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cameras: Vec<String>,
    /// Its cameras (their ids there) that are not wanted here. Any other one is a camera here by itself, also one that
    /// is added there later (`remote::keep_in_step`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hidden: Vec<String>,
}

/// Where an imported camera's footage is: that server (its address, as in
/// the list of other servers) and the camera's id there.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct RemoteSource {
    pub server: String,
    pub camera: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct Webhook {
    pub name: String,
    pub enabled: bool,
    pub url: String,
    /// Only these cameras (empty = all).
    pub cameras: Vec<String>,
    /// Only alerts with these (person, car, …, "motion"; empty = all).
    pub objects: Vec<String>,
    /// Include the alert picture (base64 JPEG).
    pub picture: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct MqttConfig {
    pub enabled: bool,
    /// The MQTT broker (e.g. Home Assistant's Mosquitto add-on).
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
    /// Start of every topic GAZE uses.
    pub prefix: String,
    /// Announce everything to Home Assistant, so it appears by itself.
    pub discovery: bool,
    /// Send learned states (garage door open / closed …) as sensors, each
    /// with a "check now" button.
    pub states: bool,
    /// Send each camera's picture about once a second.
    pub live: bool,
    /// Read number plates while the vehicle is in the picture (with `ai.plates`),
    /// not only after an alert, and send them.
    pub plates: bool,
    /// Send every phone notification to `<prefix>/notify` too, for an
    /// automation that passes it to the Home Assistant app.
    pub notify: bool,
    /// Read faces while the person is in the picture (with `ai.faces`),
    /// not only after an alert, and send who it is.
    pub faces: bool,
    /// What Home Assistant can tell GAZE about (a door opened, the alarm went off): each makes an alert.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<HomeEvent>,
}

/// Something Home Assistant tells GAZE has happened (`<prefix>/event/set`), and the cameras that then make an alert of it.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct HomeEvent {
    /// "Garage door opened": its name in Home Assistant, and what the alert says.
    pub name: String,
    pub cameras: Vec<String>,
}

/// The longest name an event may have.
pub const HOME_EVENT_NAME: usize = 60;

impl Default for MqttConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            host: String::new(),
            port: 1883,
            username: String::new(),
            password: String::new(),
            prefix: "gaze".into(),
            discovery: true,
            states: true,
            live: true,
            plates: true,
            notify: false,
            faces: true,
            events: Vec::new(),
        }
    }
}

impl MqttConfig {
    /// The event a message names, however it is written ("garage door opened", "garage_door_opened").
    pub fn event(&self, name: &str) -> Option<&HomeEvent> {
        self.events.iter().find(|e| crate::home::event_key(&e.name) == crate::home::event_key(name))
    }

    pub fn check_events(&self) -> Result<()> {
        for (i, e) in self.events.iter().enumerate() {
            if e.name.trim().is_empty() {
                bail!("give each Home Assistant event a name");
            }
            if e.name.chars().count() > HOME_EVENT_NAME || e.name.chars().any(char::is_control) {
                bail!("the event name \"{}\" is too long (at most {HOME_EVENT_NAME} characters)", e.name);
            }
            if self.events[..i].iter().any(|o| crate::home::event_key(&o.name) == crate::home::event_key(&e.name)) {
                bail!("two Home Assistant events are called \"{}\": give each its own name", e.name);
            }
        }
        Ok(())
    }
}

/// Each camera as an RTSP stream for other programs on the network (`share.rs`). Always on (a switch, `enabled`, went after
/// 1.0.73 and is passed over in older files); port 0, only in the file, turns it off.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ShareConfig {
    pub port: u16,
    /// Any program that has a camera's address may watch, without signing in. Off: only Home Assistant, from the computer
    /// where its integration is signed in to GAZE.
    pub anyone: bool,
}

impl Default for ShareConfig {
    fn default() -> Self {
        Self { port: 8554, anyone: false }
    }
}

/// Home, Away and Night (like an alarm system): each says which cameras
/// notify (phone, email, Windows). Recording and alerts carry on in every mode.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ModesConfig {
    /// "home", "away" or "night".
    pub current: String,
    /// While Home, Night comes on by itself in the night hours
    /// (Settings → Notifications → At night).
    pub auto_night: bool,
    pub home: ModeConfig,
    pub away: ModeConfig,
    pub night: ModeConfig,
    /// Home / Away by itself from who is home (`presence.rs`).
    pub presence: PresenceConfig,
}

/// Switching Home / Away by itself. Besides these phones, Home Assistant (or
/// anything else) can say who is home: MQTT `<prefix>/presence/set`, or
/// `POST /api/presence`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PresenceConfig {
    /// Phones (or other devices) on the home network, by IP address or
    /// name: one answering = someone is home. Empty = not used.
    pub devices: Vec<String>,
    /// Minutes with none answering before it counts as everyone gone
    /// (phones drop off the Wi-Fi now and then while asleep).
    pub away_minutes: u32,
}

impl Default for PresenceConfig {
    fn default() -> Self {
        Self { devices: Vec::new(), away_minutes: 15 }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ModeConfig {
    /// Phone notifications in this mode.
    pub notify: bool,
    /// The cameras that notify (empty = every camera).
    pub cameras: Vec<String>,
    /// What these cameras do by themselves when a person is seen (only those
    /// with two-way audio): "" nothing, "say" a spoken warning, "siren" the
    /// siren (`siren::RESPONSES`). Nothing in settings files from before.
    pub respond: String,
}

impl Default for ModeConfig {
    fn default() -> Self {
        Self { notify: true, cameras: Vec::new(), respond: String::new() }
    }
}

impl Default for ModesConfig {
    fn default() -> Self {
        Self {
            // Away = everything notifies, as before modes existed.
            current: "away".into(),
            auto_night: false,
            home: ModeConfig { notify: false, ..ModeConfig::default() },
            away: ModeConfig::default(),
            night: ModeConfig::default(),
            presence: PresenceConfig::default(),
        }
    }
}

pub const MODES: &[&str] = &["home", "away", "night"];

impl ModesConfig {
    /// The mode in force now (Home turns into Night at night, if set).
    pub fn effective(&self, night: bool) -> &str {
        if self.current == "home" && self.auto_night && night { "night" } else { self.current.as_str() }
    }
    pub fn mode(&self, name: &str) -> &ModeConfig {
        match name {
            "home" => &self.home,
            "night" => &self.night,
            _ => &self.away,
        }
    }
    /// Does this camera send notifications in this mode?
    pub fn notifies(&self, mode: &str, camera: &str) -> bool {
        let m = self.mode(mode);
        m.notify && (m.cameras.is_empty() || m.cameras.iter().any(|c| c == camera))
    }
}

/// Listening for sounds (camera → Audio): glass breaking, alarms, screams …
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SoundConfig {
    pub enabled: bool,
    /// What to listen for (ids from `sound::KINDS`).
    pub kinds: Vec<String>,
    /// 1 (only clear, loud sounds) … 10 (the faintest).
    pub sensitivity: u8,
}

impl Default for SoundConfig {
    fn default() -> Self {
        Self { enabled: false, kinds: ["glass", "alarm", "scream", "gunshot"].map(String::from).to_vec(), sensitivity: 6 }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct DewarpConfig {
    pub enabled: bool,
    /// The lens's field of view in degrees (180 for most fisheye cameras).
    pub lens: f32,
    /// Where to look: left/right (yaw) and up/down (pitch), in degrees.
    pub yaw: f32,
    pub pitch: f32,
    /// How wide the flat picture is, in degrees (smaller = zoomed in).
    pub width: f32,
}

impl Default for DewarpConfig {
    fn default() -> Self {
        Self { enabled: false, lens: 180.0, yaw: 0.0, pitch: 0.0, width: 100.0 }
    }
}

impl DewarpConfig {
    /// The ffmpeg filter that makes the flat picture.
    pub fn filter(&self) -> Option<String> {
        self.enabled.then(|| {
            let w = self.width.clamp(30.0, 160.0);
            format!(
                "v360=input=fisheye:output=flat:ih_fov={l}:iv_fov={l}:h_fov={w:.1}:v_fov={v:.1}:yaw={y:.1}:pitch={p:.1}:w=1920:h=1080",
                l = self.lens.clamp(120.0, 360.0),
                v = w * 9.0 / 16.0,
                y = self.yaw.clamp(-180.0, 180.0),
                p = self.pitch.clamp(-90.0, 90.0)
            )
        })
    }
}

static SAFE_MODE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
static SAFE_ON_GOOD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Places on the picture: top/middle/bottom × left/centre/right.
pub const CORNERS: &[&str] = &["tl", "tc", "tr", "ml", "mc", "mr", "bl", "bc", "br"];

/// An on-screen display position: one of the nine places, or anywhere on
/// the picture as "p:X,Y" (per cent from the left and top).
pub fn valid_position(c: &str) -> bool {
    if CORNERS.contains(&c) {
        return true;
    }
    c.strip_prefix("p:")
        .and_then(|xy| xy.split_once(','))
        .and_then(|(x, y)| Some((x.trim().parse::<f32>().ok()?, y.trim().parse::<f32>().ok()?)))
        .is_some_and(|(x, y)| (0.0..=100.0).contains(&x) && (0.0..=100.0).contains(&y))
}
/// Text to speech ("Say…" on a camera with two-way audio).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct TtsConfig {
    /// Voice name as the computer lists it; empty = its default voice.
    pub voice: String,
    /// Speed, -10 (slow) to 10 (fast); 0 = normal.
    pub rate: i32,
    /// Loudness, 10 to 100 (%). Speech is evened out first, so 100 is
    /// clear without distorting.
    pub volume: u32,
    /// Ready phrases shown under the text box.
    pub phrases: Vec<String>,
    /// A short chime before speaking, to get attention.
    pub chime: bool,
    /// Siren: how long it sounds (seconds).
    pub siren_seconds: u32,
    /// Siren: warnings spoken between the wails, in turn.
    pub siren_messages: Vec<String>,
    /// Siren: speak the warnings (off: only the alarm).
    pub siren_voice: bool,
    /// Siren: its sound, one of `siren::TONES` ("wail" in settings files from before it could be chosen).
    pub siren_tone: String,
}

impl Default for TtsConfig {
    fn default() -> Self {
        Self {
            voice: String::new(),
            rate: 0,
            volume: 100,
            phrases: vec![
                "Hello, can I help you?".into(),
                "Please leave the parcel at the door.".into(),
                "This area is under video surveillance.".into(),
                "Please leave now.".into(),
                "This is private property.".into(),
                "The police have been notified.".into(),
                "This is private property, leave immediately.".into(),
                "You're on video being recorded.".into(),
            ],
            chime: false,
            siren_seconds: 60,
            siren_messages: vec!["Warning! You are being recorded. The homeowner has been notified.".into(), "Leave the property now. The police have been notified.".into()],
            siren_voice: true,
            siren_tone: "wail".into(),
        }
    }
}

/// Longest allowed recording file ("one long file").
pub const MAX_SEGMENT_SECONDS: u64 = 86_400;

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct Config {
    /// The one-time settings changes already made by `Config::migrate` (so one isn't made again
    /// over a later choice). Absent in old files = 0.
    pub settings_version: u32,
    pub server: ServerConfig,
    pub storage: StorageConfig,
    pub live: LiveConfig,
    pub display: DisplayConfig,
    pub hardware: HardwareConfig,
    pub ai: AiConfig,
    pub cloud: CloudConfig,
    pub notify: NotifyConfig,
    pub update: UpdateConfig,
    /// How cameras are connected to: the built-in FFmpeg pipeline, or
    /// through go2rtc.
    pub streaming: StreamingConfig,
    pub dashboard: DashboardConfig,
    /// Home / Away / Night: which cameras notify (phone, email, Windows).
    pub modes: ModesConfig,
    /// MQTT (Home Assistant and other home automation).
    pub mqtt: MqttConfig,
    /// Live video for other programs on the network (Home Assistant).
    pub share: ShareConfig,
    /// Addresses each new alert is sent to (JSON).
    pub webhooks: Vec<Webhook>,
    /// Other GAZE servers whose cameras show on the Live page.
    pub remotes: Vec<RemoteServer>,
    /// The voice for "Say…" (text to speech through a camera's speaker).
    pub tts: TtsConfig,
    /// The daily summary video (synopsis.rs): which objects, and when one is made for you.
    pub summary: SummaryConfig,
    /// Long-term time-lapse (longlapse.rs): one picture a day per entry.
    pub longlapse: Vec<LongLapse>,
    pub cameras: Vec<CameraConfig>,
    /// Cameras switched to private by hand or by Home Assistant (`Manager::set_private`), by camera id: in every mode,
    /// until it is switched off again. Not in `CameraConfig`, so that no form saved later puts it back.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub private: std::collections::BTreeMap<String, PrivateBy>,
    /// Cameras taken out of the settings whose footage is still on a disk (removed.rs; kept by GAZE itself).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<RemovedCamera>,
}

/// Who switched a camera to private, and when.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PrivateBy {
    pub by: String,
    pub at: crate::clock::DateTime<crate::clock::Local>,
}

/// What is remembered of a camera that was removed, for as long as footage of it is still on a disk (removed.rs).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct RemovedCamera {
    pub id: String,
    pub name: String,
    /// Its folder, written out whole: the recordings folder can change later.
    pub dir: PathBuf,
    /// "Delete them" was chosen. (Otherwise its footage goes when its days are over, as it would have.)
    pub delete: bool,
    /// What it had chosen for itself, as in `CameraConfig`.
    pub retention_days: u64,
    pub max_storage_gb: f64,
    pub archive_mode: String,
    pub archive_after_hours: u64,
    pub archive_retention_days: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ServerConfig {
    /// Name of this NVR, shown in the header.
    pub name: String,
    /// Address and port of the plain (http) web interface (restart
    /// required). Since 1.0.53 it only answers this computer (the watchdog,
    /// a tunnel or proxy running here): other devices are sent to the https
    /// address (`web::https_only`), unless https isn't working.
    pub listen: String,
    /// The single login of versions before 0.4: read once to create the
    /// admin account, never written back (accounts live in nvr-data).
    #[serde(skip_serializing)]
    pub username: String,
    #[serde(skip_serializing)]
    pub password: String,
    pub ffmpeg_path: String,
    /// The secure (https) web interface's port: how GAZE is opened from other
    /// devices (always on since 1.0.53; an older file's 0, which turned it
    /// off, becomes 8443 in `Config::migrate`).
    pub https_port: u16,
    /// Certificate and key files (PEM). Empty: GAZE makes its own
    /// (browsers warn about it once).
    pub https_cert: String,
    pub https_key: String,
    /// A sign-in lasts this many days (also with the app closed).
    pub remember_days: u32,
    /// Sign out after this many minutes with no activity (0 = never).
    pub idle_minutes: u32,
    /// The same for administrators (0 = as everyone else): 5 minutes by
    /// default, settings files from before it included.
    pub admin_idle_minutes: u32,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            name: "GAZE".into(),
            listen: "0.0.0.0:8080".into(),
            username: String::new(),
            password: String::new(),
            ffmpeg_path: "ffmpeg".into(),
            https_port: 8443,
            https_cert: String::new(),
            https_key: String::new(),
            remember_days: 30,
            idle_minutes: 0,
            admin_idle_minutes: 5,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct StorageConfig {
    /// Keep the computer awake while a camera is set to record and it is plugged in (`awake.rs`).
    pub keep_awake: bool,
    /// Default root folder; each camera records into its own sub-folder
    /// unless the camera has its own storage folder.
    pub dir: PathBuf,
    /// Default length of each recording file in seconds.
    pub segment_seconds: u64,
    /// Delete recordings older than this (0 = keep forever).
    pub retention_days: u64,
    /// Keep alerts (their clips, pictures and the recordings they play
    /// from) this long (0 = as long as the recordings).
    pub alert_retention_days: u64,
    /// Delete the oldest recordings above this total size (0 = unlimited).
    pub max_storage_gb: f64,
    /// Delete the oldest recordings when free disk space drops below this (0 = off).
    pub min_free_gb: f64,
    /// Time-lapse previews (the pictures shown while dragging along a
    /// timeline): on or off.
    pub timelapse: bool,
    /// Time-lapse previews: seconds between pictures (5–120).
    pub timelapse_seconds: u32,
    /// Time-lapse pictures' width in pixels: 256 (Low) or 384 (High); 16:9.
    pub timelapse_width: u32,
    /// Deep storage: recordings move there after a while.
    pub archive: ArchiveConfig,
    /// Videos and Evidence Locker ZIPs made for download are kept this many
    /// days (System → Downloads) to download again, then deleted (1 or more).
    pub downloads_keep_days: u64,
    /// …and the oldest go first when they take more than this (0 = no limit).
    pub downloads_max_gb: f64,
}

/// Deep storage (a NAS or a big drive). Recordings stay on the local disk
/// for `after_hours`, then are moved (copied, checked, and only then removed
/// from the local disk) to `dir/<camera folder>/`; there they are kept for
/// `retention_days` (0 = until the size limit or for ever).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ArchiveConfig {
    pub enabled: bool,
    /// A folder on another drive or a network share (`\\NAS\cameras`).
    pub dir: PathBuf,
    /// Login for the share, if it needs one.
    pub user: String,
    pub password: String,
    /// Hours on the local disk before moving (cameras can have their own).
    pub after_hours: u64,
    /// Days kept in deep storage (0 = no age limit).
    pub retention_days: u64,
    /// Delete the oldest above this size in deep storage (0 = unlimited).
    pub max_gb: f64,
}

impl Default for ArchiveConfig {
    fn default() -> Self {
        Self { enabled: false, dir: PathBuf::new(), user: String::new(), password: String::new(), after_hours: 24, retention_days: 0, max_gb: 0.0 }
    }
}

/// What deep storage does for one camera.
#[derive(Debug, Clone, PartialEq)]
pub struct ArchivePlan {
    pub after_hours: u64,
    pub retention_days: u64,
    /// The camera's folder in deep storage.
    pub dest: PathBuf,
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            keep_awake: true,
            dir: PathBuf::from("recordings"),
            segment_seconds: 300,
            retention_days: 14,
            alert_retention_days: 0,
            max_storage_gb: 0.0,
            min_free_gb: 5.0,
            timelapse: true,
            timelapse_seconds: 10,
            timelapse_width: 256,
            archive: ArchiveConfig::default(),
            downloads_keep_days: 7,
            downloads_max_gb: 20.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct LiveConfig {
    /// Most still pictures a second in the grid (sub-stream), where a browser can't play the video itself
    /// (0 = as many as the camera sends; left out of the file then: GAZE before 1.0.70 can't read a file with 0 here,
    /// and an update that goes wrong goes back to the version before).
    #[serde(skip_serializing_if = "none")]
    pub fps: u32,
    /// Width of grid images in pixels (0 = native).
    pub width: u32,
    /// JPEG quality 2 (best) .. 31 (worst).
    pub quality: u32,
    /// The same for an opened camera (full quality).
    #[serde(skip_serializing_if = "none")]
    pub hd_fps: u32,
}

/// Without the empty ones: the page sends those for "as always", which takes the old choice away (`CameraConfig::with` merges).
fn chosen<'de, D: serde::Deserializer<'de>>(d: D) -> Result<std::collections::BTreeMap<String, String>, D::Error> {
    let mut m = std::collections::BTreeMap::<String, String>::deserialize(d)?;
    m.retain(|_, v| !v.is_empty());
    Ok(m)
}

fn none(n: &u32) -> bool {
    *n == 0
}

impl Default for LiveConfig {
    fn default() -> Self {
        Self { fps: 0, width: 960, quality: 6, hd_fps: 0 }
    }
}

/// What is drawn on top of live video.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct DisplayConfig {
    /// Tokens: YYYY YY MMMM MMM MM M DD D dddd ddd HH H hh h mm ss A a
    pub clock_format: String,
    /// The on-screen display of every camera without its own.
    pub osd: OsdConfig,
    /// Drawn into videos that leave GAZE too: alert videos downloaded, shared or sent, and ticked at first in the
    /// download window. (That makes those videos anew; recordings themselves are never touched.)
    pub osd_videos: bool,
}

impl Default for DisplayConfig {
    fn default() -> Self {
        Self { clock_format: "DD/MM/YYYY HH:mm:ss".into(), osd: OsdConfig::default(), osd_videos: false }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct HardwareConfig {
    /// Choose the GPU decoder and encoder automatically at start-up (the
    /// first that works on this computer). Off: use the choices below.
    pub auto: bool,
    /// GPU video decoding: none, auto, cuda, qsv, d3d11va, dxva2.
    pub hwaccel: String,
    /// H.264 encoder used when recordings are converted.
    pub encoder: String,
    /// Also decode the low-resolution sub-streams on the GPU. Usually not
    /// worth it: copying frames back from the GPU costs more than decoding
    /// small streams on the CPU.
    pub gpu_substreams: bool,
}

impl Default for HardwareConfig {
    fn default() -> Self {
        Self { auto: true, hwaccel: "none".into(), encoder: "auto".into(), gpu_substreams: false }
    }
}

impl HardwareConfig {
    /// The concrete encoder to use, resolving "auto" from the decoder choice.
    pub fn resolved_encoder(&self) -> &str {
        if self.encoder != "auto" {
            return &self.encoder;
        }
        match self.hwaccel.as_str() {
            "cuda" => "h264_nvenc",
            "qsv" => "h264_qsv",
            _ => "libx264",
        }
    }

    pub fn uses_gpu(&self) -> bool {
        self.hwaccel != "none" || self.resolved_encoder() != "libx264"
    }
}

/// Object recognition.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AiConfig {
    /// Object detection: "none" (off) or "builtin" (on this computer).
    pub provider: String,
    /// The object recognition model: a built-in YOLOX ("yolox_tiny" …),
    /// "custom" (the file below), "hf:owner/name" (a model on Hugging
    /// Face, see `models.rs`) or "url:https://…/model.onnx".
    pub builtin_model: String,
    /// Your own model (builtin_model "custom"): an ONNX file, its picture
    /// size and its class names, one per line (empty = the 80 COCO classes).
    pub custom_model: String,
    pub custom_size: u32,
    pub custom_labels: Vec<String>,
    /// A bigger model that double-checks what the main
    /// model found before an alert is raised ("" = off).
    pub verify_model: String,
    /// Brighten dark and infrared pictures before recognition.
    pub night_boost: bool,
    /// Where the AI runs: "gpu" (the graphics card, via DirectML) or "cpu".
    pub device: String,
    /// Look for faces in alerts and name known people.
    pub faces: bool,
    /// Read number plates of vehicles in alerts.
    pub plates: bool,
    /// Search alerts by description (CLIP: downloads 420 MB the first time).
    pub search: bool,
    /// The picture model description search uses: a CLIP model on Hugging
    /// Face ("owner/name"); "" = the recommended one (`clip::DEFAULT`).
    pub search_model: String,
    /// The picture model learned states use (as `search_model`).
    pub states_model: String,
    /// Models added by hand, offered in the lists beside the built-in ones
    /// and those found on Hugging Face.
    pub added_models: Vec<AddedModel>,
}

/// A model added by hand (Settings → AI & models).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct AddedModel {
    /// "detect" (object recognition) or "picture" (learned states,
    /// description search).
    pub kind: String,
    /// What the lists call it.
    pub name: String,
    /// A Hugging Face model ("owner/name") or, for object recognition, the
    /// web address of an .onnx file.
    pub source: String,
    /// Object recognition: the picture size and the class names (0 / empty:
    /// from the model's own settings on Hugging Face, else 640 / COCO).
    pub size: u32,
    pub labels: Vec<String>,
}

impl Default for AiConfig {
    fn default() -> Self {
        Self {
            provider: "none".into(),
            builtin_model: "yolox_tiny".into(),
            custom_model: String::new(),
            custom_size: 640,
            custom_labels: Vec::new(),
            verify_model: String::new(),
            night_boost: true,
            device: "gpu".into(),
            faces: true,
            plates: true,
            search: false,
            search_model: String::new(),
            states_model: String::new(),
            added_models: Vec::new(),
        }
    }
}

/// Updates from GitHub (Settings → About).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
#[derive(Default)]
pub struct UpdateConfig {
    /// Install new versions as soon as they're found (off: ask first).
    pub auto: bool,
    /// GitHub repository to update from ("owner/name"); empty = the one
    /// this program was built from.
    pub repo: String,
}

/// Streaming engine (Settings → Network & system): "ffmpeg" (built in, default) or
/// "go2rtc" (go2rtc holds the camera connections; see go2rtc.rs).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct StreamingConfig {
    pub engine: String,
    /// The go2rtc program; empty = GAZE's own (downloaded when needed).
    pub go2rtc_path: String,
}

impl Default for StreamingConfig {
    fn default() -> Self {
        Self { engine: "ffmpeg".into(), go2rtc_path: String::new() }
    }
}

/// Phone notifications through ntfy (https://ntfy.sh, or your own server).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct NotifyConfig {
    /// Send to the phone through ntfy (email has its own switch, `email.enabled`).
    pub enabled: bool,
    /// ntfy server, e.g. https://ntfy.sh
    pub server: String,
    /// Topic to subscribe to in the ntfy app (long and random: on the public
    /// server anyone who knows it can read it).
    pub topic: String,
    /// Access token for a protected topic / own server (optional).
    pub token: String,
    /// Sent by the page only: remove the saved `token` (an empty `token`
    /// otherwise means "keep the saved one"). Never stored.
    #[serde(skip_serializing)]
    pub forget_token: bool,
    /// Objects that notify.
    pub objects: Vec<String>,
    /// Known people and vehicles (ids from People & vehicles) that notify
    /// when recognised, even when their kind isn't in `objects`.
    pub known: Vec<String>,
    /// Cameras that notify (empty = all).
    pub cameras: Vec<String>,
    /// Minutes between notifications from one camera.
    pub gap_minutes: u32,
    /// At night: shorter gap (more watchful).
    pub night_from: String,
    pub night_to: String,
    pub night_gap_minutes: u32,
    /// Send a summary after the alert (besides the picture right away).
    pub summary: bool,
    /// Address that opens GAZE from the phone (e.g. your Tailscale name).
    pub link: String,
    /// Also tell when a camera goes offline or stops recording, and when
    /// the recordings drive is nearly full.
    pub health: bool,
    /// Also send every notification by email (works with or without ntfy).
    pub email: EmailConfig,
    /// One summary of the day, sent each morning.
    pub digest: DigestConfig,
    /// Windows notifications on this computer (from the GAZE icon by the
    /// clock) for alerts of the chosen kinds.
    /// Off in a new install (1.0.53); absent in an older file = on, as it was then.
    #[serde(default = "desktop_in_old_files")]
    pub desktop: bool,
    /// Windows notifications choose their own cameras and kinds
    /// (`desktop_kinds`) instead of following `objects` and `cameras`.
    pub desktop_own: bool,
    /// With `desktop_own`: per camera id, the kinds that show a Windows
    /// notification ("person", "vehicle", …, "sound"); a camera
    /// not listed shows none.
    pub desktop_kinds: std::collections::BTreeMap<String, Vec<String>>,
    /// Parcels (Settings → Parcels): which decisions notify, and where. On
    /// at all while "package" is in `objects`.
    pub parcels: ParcelNotify,
    /// Per camera id, the kinds each channel is told about (Settings →
    /// Notifications, one table). A camera not listed (older settings, or
    /// added since) follows `objects`, `cameras` and `desktop_own` /
    /// `desktop_kinds` (`kinds_for`); `Config::migrate` fills a row for each
    /// camera from those.
    pub per_camera: std::collections::BTreeMap<String, ChannelKinds>,
    /// Per learned state id: where a change of that state is told (Settings → Notifications → Learned states).
    /// A state not listed (older settings, or made since) follows its own `notify` switch: phone and email.
    pub states: std::collections::BTreeMap<String, Channels>,
}

/// One camera's row of the notification table: the kinds told to each
/// channel ("person", "vehicle", …, "sound", "known" for the chosen known
/// people and vehicles, `NotifyConfig::known`, and "unknown" for a person
/// whose face isn't a named one, `notify::Seen`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ChannelKinds {
    pub phone: Vec<String>,
    pub email: Vec<String>,
    pub windows: Vec<String>,
}

/// Where something is told: each channel only if it is set up on the Notifications page.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Channels {
    pub phone: bool,
    pub email: bool,
    pub windows: bool,
}

/// A notification channel (`NotifyConfig::kinds_for`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Phone,
    Email,
    Windows,
}

impl NotifyConfig {
    /// The kinds `channel` is told about for `camera`: its row of the table,
    /// else what the settings before the table said (the kinds and cameras
    /// shared by phone and email, which always included sounds and the
    /// chosen known people; Windows' own table when it had one).
    pub fn kinds_for(&self, camera: &str, channel: Channel) -> Vec<String> {
        if let Some(r) = self.per_camera.get(camera) {
            return match channel {
                Channel::Phone => r.phone.clone(),
                Channel::Email => r.email.clone(),
                Channel::Windows => r.windows.clone(),
            };
        }
        if channel == Channel::Windows && self.desktop_own {
            return self.desktop_kinds.get(camera).cloned().unwrap_or_default();
        }
        if !self.cameras.is_empty() && !self.cameras.iter().any(|c| c == camera) {
            return Vec::new();
        }
        let mut k: Vec<String> = self.objects.iter().filter(|o| *o != "package").cloned().collect();
        k.push("sound".into());
        // (Windows notifications didn't look for known people.)
        if channel != Channel::Windows {
            k.push("known".into());
        }
        k
    }

    /// The camera is told about at all, on some channel (parcels follow it).
    pub fn camera_told(&self, camera: &str) -> bool {
        [Channel::Phone, Channel::Email, Channel::Windows].iter().any(|&c| !self.kinds_for(camera, c).is_empty())
    }
}

/// How a parcel left or taken is told (`notify::parcels`): once
/// the parcel watch has decided, with the picture of the spot after.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ParcelNotify {
    /// A parcel left.
    pub left: bool,
    /// A parcel taken.
    pub taken: bool,
    /// Something left or taken that GAZE couldn't tell apart (no picture of
    /// the spot empty yet).
    pub unsure: bool,
    /// Where to: the phone (ntfy), email, Windows (each only if set up on
    /// the Notifications page).
    pub phone: bool,
    pub email: bool,
    pub windows: bool,
}

impl Default for ParcelNotify {
    fn default() -> Self {
        Self { left: true, taken: true, unsure: true, phone: true, email: true, windows: true }
    }
}

/// The daily digest (digest.rs): what happened in the last 24 hours, and what
/// needs attention, in one message through the notification channels.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct DigestConfig {
    pub enabled: bool,
    /// When to send it ("HH:MM").
    pub time: String,
    /// Also send on a day with no alerts (so silence means "quiet", not "broken").
    pub when_quiet: bool,
    /// Attach the most important alert picture.
    pub picture: bool,
}

impl Default for DigestConfig {
    fn default() -> Self {
        Self { enabled: false, time: "08:00".into(), when_quiet: true, picture: true }
    }
}

/// One long-term time-lapse (longlapse.rs): a camera and the time of day its
/// daily picture is taken.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct LongLapse {
    /// Names the folder the pictures are kept in; made when the entry is added.
    pub id: String,
    pub camera: String,
    /// HH:MM, local time.
    pub time: String,
    pub enabled: bool,
}

impl Default for LongLapse {
    fn default() -> Self {
        Self { id: String::new(), camera: String::new(), time: "12:00".into(), enabled: true }
    }
}

/// The daily summary video (synopsis.rs): a camera's day (or the last hours)
/// squeezed into a short video of the objects the AI recognised. Made on
/// request from the Alerts page, and by itself at a set time.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SummaryConfig {
    /// Make summaries by itself, every day at `time`.
    pub enabled: bool,
    /// When ("HH:MM", this computer's time).
    pub time: String,
    /// How many hours before that time it covers (1 to 72).
    pub hours: u32,
    /// Cameras to make one for (empty = all).
    pub cameras: Vec<String>,
    /// What to show, by the AI's names ("vehicle" covers car, truck, bus and
    /// motorbike). Whether or not it is alerted on or recorded.
    pub objects: Vec<String>,
    /// How long each video should be, in seconds (10 to 600).
    pub seconds: u32,
    /// Objects play at least this many times faster than they happened (1 to 6):
    /// at 2, someone's 10-second walk takes 5 s, and they share the screen with others.
    pub speed: f32,
    /// Delete summaries older than this many days (1 to 365).
    pub keep_days: u32,
}

impl Default for SummaryConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            time: "06:30".into(),
            hours: 24,
            cameras: Vec::new(),
            objects: ["person", "vehicle", "dog", "cat"].map(String::from).to_vec(),
            seconds: 60,
            speed: 2.0,
            keep_days: 30,
        }
    }
}

impl NotifyConfig {
    /// GAZE's own address for a phone, as set.
    pub fn address(&self) -> Option<String> {
        Some(self.link.trim().trim_end_matches('/')).filter(|l| !l.is_empty()).map(str::to_string)
    }

    /// Sends to the phone: switched on, with a topic.
    pub fn phone(&self) -> bool {
        self.enabled && !self.topic.trim().is_empty()
    }
}

/// Notifications by email, through any SMTP server (your provider's, Gmail
/// with an app password, or a mail relay on your network).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct EmailConfig {
    pub enabled: bool,
    pub host: String,
    pub port: u16,
    /// "starttls" (usually port 587), "tls" (usually 465) or "none" (a relay
    /// on your own network; the password is then sent unprotected).
    pub security: String,
    pub username: String,
    /// Kept in the settings file like the ntfy token; the page never gets it back.
    pub password: String,
    /// Sender address; empty = the user name.
    pub from: String,
    /// Recipients, separated by commas.
    pub to: String,
    /// Once the alert is over: a second email with the alert's HD video attached (if it is small enough to send).
    pub hd_clip: bool,
    /// Collect notifications for this many minutes and send them together in
    /// one email (0 = each at once). Warnings, tests and the daily report are
    /// never held back (`mail::collects`).
    pub collect_minutes: u32,
}

impl Default for EmailConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            host: String::new(),
            port: 587,
            security: "starttls".into(),
            username: String::new(),
            password: String::new(),
            from: String::new(),
            to: String::new(),
            hd_clip: true,
            collect_minutes: 0,
        }
    }
}

impl EmailConfig {
    pub fn recipients(&self) -> Vec<String> {
        self.to.split([',', ';']).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
    }
    pub fn ready(&self) -> bool {
        self.enabled && !self.host.trim().is_empty() && !self.recipients().is_empty()
    }
}

/// A settings file from before 1.0.53 without `notify.desktop` had Windows
/// notifications on: keep them on (a new install starts with them off).
fn desktop_in_old_files() -> bool {
    true
}

impl Default for NotifyConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            server: "https://ntfy.sh".into(),
            topic: String::new(),
            token: String::new(),
            forget_token: false,
            objects: vec!["person".into(), "vehicle".into(), "package".into()],
            known: Vec::new(),
            cameras: Vec::new(),
            gap_minutes: 5,
            night_from: "22:00".into(),
            night_to: "06:00".into(),
            night_gap_minutes: 1,
            summary: true,
            link: String::new(),
            health: true,
            email: EmailConfig::default(),
            digest: DigestConfig::default(),
            desktop: false,
            desktop_own: false,
            desktop_kinds: Default::default(),
            parcels: ParcelNotify::default(),
            per_camera: Default::default(),
            states: Default::default(),
        }
    }
}

/// Settings → Backup: a copy of alerts and recordings somewhere else (`cloud.rs`: the places, `backup.rs`: what goes there).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct CloudConfig {
    pub enabled: bool,
    /// What is copied (`BACKUP_WHAT`): "ai", the alerts the AI recognised something in; "motion", those with only motion;
    /// "recordings", what is recorded around the clock. (A settings file from before 1.0.57 has none: `Config::migrate`.)
    #[serde(default)]
    pub what: Vec<String>,
    /// Of the alerts the AI recognised something in, only those with one of these (`BACKUP_KINDS`). Empty: all.
    pub kinds: Vec<String>,
    /// "hd" (the main stream), "sd" (the sub-stream) or both. What a camera only has in the other one is copied in that.
    pub quality: Vec<String>,
    /// The cameras (their IDs). Empty: all, also those added later.
    pub cameras: Vec<String>,
    /// Also what was here already when the backup was turned on (`since`).
    pub older: bool,
    /// Copies older than this many days are deleted there again (`backup::clean`). 0: they stay for ever.
    pub keep_days: u32,
    /// GAZE's copies take up no more than this there, in GB: the oldest are deleted to make room for new ones
    /// (`backup::make_room`). 0: no limit of its own.
    pub max_gb: u32,
    /// Without `max_gb`: when the place itself is full, delete the oldest copies too, instead of stopping.
    pub make_room: bool,
    /// Copies go over the network no faster than this, in Mbit/s, all together. 0: as fast as it goes.
    pub limit_mbps: u32,
    /// When the backup was turned on, and to which place (`cloud::place`; both set by GAZE, `backup::begin`).
    pub since: Option<crate::clock::DateTime<crate::clock::Utc>>,
    pub since_place: String,
    pub rclone_path: String,
    /// Where to: a folder or network share (`D:\Backup`, `\\NAS\cameras`),
    /// a NAS over FTP (`ftp://nas.local/Cameras`) or an rclone destination
    /// (`gdrive:NVR`).
    pub remote: String,
    /// Login for the NAS (FTP, or a network share that needs one).
    pub user: String,
    pub password: String,
    /// `what` as versions up to 1.0.56 know it ("ai", "events": also the alerts with only motion, "all": also the
    /// recordings), for going back to one of them.
    pub upload: String,
    /// Straight to a cloud account instead (`cloudlink.rs`): "google",
    /// "onedrive", or empty (the folder, FTP or rclone `remote` above).
    pub service: String,
    /// The account's sign-in from "Connect" (a refresh token, sealed).
    pub token: String,
    /// Who signed in (shown in Settings).
    pub account: String,
    /// App IDs for Connect, when not built in (registered once by whoever ships GAZE).
    pub google_app_id: String,
    pub google_app_secret: String,
    pub onedrive_app_id: String,
}

/// `CloudConfig::what`.
pub const BACKUP_WHAT: &[&str] = &["ai", "motion", "recordings"];
/// `CloudConfig::kinds`: what the AI recognised ("other": anything without a name here).
pub const BACKUP_KINDS: &[&str] = &["person", "vehicle", "dog", "cat", "package", "sound", "other"];

impl CloudConfig {
    pub fn copies(&self, what: &str) -> bool {
        self.what.iter().any(|w| w == what)
    }
    /// May the oldest copies go to make room for new ones?
    pub fn makes_room(&self) -> bool {
        self.max_gb > 0 || self.make_room
    }
    pub fn in_quality(&self, q: &str) -> bool {
        self.quality.iter().any(|x| x == q)
    }

    /// The choices as the page sent them: only what GAZE knows, each once, and `upload` to match.
    pub fn tidy(&mut self) {
        let known = |v: &mut Vec<String>, all: &[&str]| *v = all.iter().filter(|a| v.iter().any(|x| x == *a)).map(|a| a.to_string()).collect();
        known(&mut self.what, BACKUP_WHAT);
        known(&mut self.kinds, BACKUP_KINDS);
        known(&mut self.quality, &["hd", "sd"]);
        self.keep_days = self.keep_days.min(3650);
        self.max_gb = self.max_gb.min(1_000_000);
        self.limit_mbps = self.limit_mbps.min(10_000);
        self.upload = if self.copies("recordings") {
            "all"
        } else if self.copies("motion") {
            "events"
        } else {
            "ai"
        }
        .into();
    }
}

impl Default for CloudConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            what: vec!["ai".into(), "motion".into()],
            kinds: Vec::new(),
            quality: vec!["hd".into()],
            cameras: Vec::new(),
            older: false,
            keep_days: 0,
            max_gb: 0,
            make_room: false,
            limit_mbps: 0,
            since: None,
            since_place: String::new(),
            rclone_path: "rclone".into(),
            remote: String::new(),
            user: String::new(),
            password: String::new(),
            upload: "events".into(),
            service: String::new(),
            token: String::new(),
            account: String::new(),
            google_app_id: String::new(),
            google_app_secret: String::new(),
            onedrive_app_id: String::new(),
        }
    }
}

/// Live dashboard layout (grid units; 12 columns).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct DashboardConfig {
    /// Layout of "All cameras" (all in one grid).
    pub tiles: Vec<Tile>,
    pub groups: Vec<CameraGroup>,
    /// How the cameras of other GAZE servers are shown there.
    #[serde(skip_serializing_if = "SitesView::is_default")]
    pub sites: SitesView,
}

/// The Live page with cameras of more than one place: this GAZE's own ("own") and those of other GAZE servers (by
/// `RemoteServer::id`), each under its own heading.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct SitesView {
    /// All cameras in one grid instead.
    pub merged: bool,
    /// The places in the order they are shown (those not in it come after, this GAZE's own first).
    pub order: Vec<String>,
    /// Each place's own layout.
    pub tiles: std::collections::BTreeMap<String, Vec<Tile>>,
}

impl SitesView {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// A named set of cameras with its own layouts.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct CameraGroup {
    pub id: String,
    pub name: String,
    pub cameras: Vec<String>,
    pub tiles: Vec<Tile>,
}

impl DashboardConfig {
    pub fn validate(&self) -> Result<()> {
        let mut ids = std::collections::HashSet::new();
        for g in &self.groups {
            if g.name.trim().is_empty() {
                bail!("every camera group needs a name");
            }
            if g.id.is_empty() || !ids.insert(&g.id) {
                bail!("camera group \"{}\" has an invalid id", g.name);
            }
        }
        let tiles = self.tiles.iter().chain(self.groups.iter().flat_map(|g| g.tiles.iter())).chain(self.sites.tiles.values().flatten());
        for t in tiles {
            if t.w == 0 || t.h == 0 || t.x + t.w > 12 || t.h > 48 || t.y > 200 {
                bail!("invalid layout tile for camera {}", t.camera);
            }
        }
        Ok(())
    }

    /// Forget a deleted camera everywhere.
    pub fn remove_camera(&mut self, id: &str) {
        self.tiles.retain(|t| t.camera != id);
        for g in &mut self.groups {
            g.cameras.retain(|c| c != id);
            g.tiles.retain(|t| t.camera != id);
        }
        for tiles in self.sites.tiles.values_mut() {
            tiles.retain(|t| t.camera != id);
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Tile {
    pub camera: String,
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum RecordMode {
    /// Full-quality stream 24/7. (`scheduled`, a mode retired in 1.2, still
    /// reads as this: a settings file must never stop recording by failing
    /// to load.)
    #[default]
    #[serde(alias = "scheduled")]
    Continuous,
    /// Sub-stream 24/7 (saves space).
    ContinuousSub,
    /// Sub-stream 24/7, plus full-quality clips around motion/alerts.
    SubPlusEvents,
    /// Full-quality stream 24/7, plus full-quality clips around alerts kept
    /// as their own files: they stay (Storage → keep alerts for) after the
    /// 24/7 footage around them is deleted to make room.
    ContinuousPlusEvents,
    /// Full-quality clips around motion/alerts only.
    Events,
    /// No recording (live view and detection only).
    Off,
}

impl RecordMode {
    /// Stream recorded around the clock, if any: (use sub-stream?).
    pub fn continuous_stream(self) -> Option<bool> {
        match self {
            RecordMode::Continuous | RecordMode::ContinuousPlusEvents => Some(false),
            RecordMode::ContinuousSub | RecordMode::SubPlusEvents => Some(true),
            RecordMode::Events | RecordMode::Off => None,
        }
    }

    /// Whether full-quality event clips with a pre-event buffer are recorded.
    pub fn event_clips(self) -> bool {
        matches!(self, RecordMode::SubPlusEvents | RecordMode::ContinuousPlusEvents | RecordMode::Events)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Schedule {
    /// Days of week, 0 = Monday .. 6 = Sunday.
    pub days: Vec<u8>,
    /// "HH:MM". If `end` <= `start` the window runs past midnight.
    pub start: String,
    pub end: String,
}

impl Default for Schedule {
    fn default() -> Self {
        Self { days: (0..7).collect(), start: "18:00".into(), end: "07:00".into() }
    }
}

impl Schedule {
    fn parse(t: &str) -> Option<NaiveTime> {
        NaiveTime::parse_from_str(t.trim(), "%H:%M").ok()
    }

    pub fn validate(&self) -> Result<()> {
        if Self::parse(&self.start).is_none() || Self::parse(&self.end).is_none() {
            bail!("schedule times must be HH:MM");
        }
        if self.days.iter().any(|d| *d > 6) {
            bail!("schedule days must be 0 (Mon) to 6 (Sun)");
        }
        Ok(())
    }

    pub fn is_active(&self, now: NaiveDateTime) -> bool {
        let (Some(start), Some(end)) = (Self::parse(&self.start), Self::parse(&self.end)) else {
            return false;
        };
        let today = now.date().weekday().num_days_from_monday() as u8;
        let yesterday = (today + 6) % 7;
        let t = now.time();
        let has = |d: u8| self.days.contains(&d);
        if start < end {
            has(today) && t >= start && t < end
        } else if start == end {
            has(today)
        } else {
            (has(today) && t >= start) || (has(yesterday) && t < end)
        }
    }
}

/// Motion detection and object recognition for one camera.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct DetectConfig {
    pub motion: bool,
    /// Motion settings (sizes are in pixels of a 640×360 picture):
    /// how different a pixel must be from the background to count as changed (1–255).
    pub min_contrast: u32,
    /// Smallest moving object that counts, in pixels.
    pub min_object_px: u32,
    /// Motion must last this long before it triggers.
    pub make_time_ms: u32,
    /// The object must move at least this far (0 = off). Ignores trees and
    /// flags swaying in place.
    pub min_travel_px: u32,
    /// Areas to ignore: 32×18 grid, row by row, '1' = ignore. Empty = none.
    pub mask: String,
    /// Run object recognition on motion.
    pub ai: bool,
    /// Objects that count as an alert, e.g. person, car, dog.
    pub objects: Vec<String>,
    /// Minimum AI confidence 0..1, for the kinds without one of their own in `confidence`.
    pub min_confidence: f32,
    /// The minimum for each kind of object ("person": 0.6). Empty in files from before 1.0.71.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub confidence: std::collections::BTreeMap<String, f32>,
    /// What starts an event: "motion" (any motion) or "objects" (only recognized objects).
    pub trigger: String,
    /// Seconds of video kept from before an event (pre-event buffer).
    pub pre_seconds: u64,
    /// Seconds kept after the last activity.
    pub post_seconds: u64,
    /// More activity within this many seconds of the last joins the same
    /// alert (one longer video instead of many short ones). The timer
    /// starts again with each new trigger. 0 = the "record after" time.
    pub join_seconds: u64,
    /// Frames per second analysed.
    pub fps: u32,
    /// Minimum seconds between AI checks for this camera.
    pub ai_interval: f64,
    /// Vehicles that stay in one place stop alerting until they move.
    pub ignore_parked: bool,
    /// Motion set off by an animal that isn't in `objects` (a cat, a
    /// dog, a bird …) doesn't make an alert. Needs object detection on.
    pub ignore_animals: bool,
    /// Ignore pets: motion set off only by a dog or a cat never makes an
    /// alert (indoor pets, the back yard), whatever "What makes an alert"
    /// says. A person (or anything else alerted on) seen with the pet still
    /// makes one. Can't be on while alerting on, or following, dogs or cats.
    #[serde(default)]
    pub ignore_pets: bool,
    /// Objects the AI finds mostly inside the areas drawn to ignore are left
    /// out too (not only motion there), whatever started the look.
    pub ai_ignores_mask: bool,
    /// Seconds without moving before something counts as parked.
    pub parked_seconds: u32,
    /// Kinds of objects that stop alerting while they stand still.
    pub parked_objects: Vec<String>,
    /// Package delivery: watch `package_mask` for parcels left or taken.
    pub packages: bool,
    /// Where parcels are left, painted on the picture: the same grid as
    /// `mask` ('1' = part of the spot).
    pub package_mask: String,
    /// Seconds something new must stay on the spot to count as delivered.
    pub package_left_seconds: u32,
    /// Seconds the spot must stay empty to count as picked up (with
    /// pictures of the spot empty taught; otherwise `package_left_seconds`).
    pub package_taken_seconds: u32,
}

impl DetectConfig {
    /// Plain motion makes an alert: chosen, or object recognition is off
    /// (then "only recognised objects" can't apply).
    pub fn alert_on_motion(&self) -> bool {
        self.trigger == "motion" || !self.ai
    }

    /// How many seconds an alert stays open after the last thing seen, in case more comes.
    pub fn kept_open(&self) -> i64 {
        self.post_seconds.max(self.join_seconds).max(3) as i64
    }
}

impl DetectConfig {
    /// How sure the AI must be of this kind of object.
    pub fn sure(&self, label: &str) -> f32 {
        self.confidence.get(label).copied().unwrap_or(self.min_confidence)
    }

    /// Something this camera watches for, and sure enough.
    pub fn wants(&self, label: &str, score: f32) -> bool {
        score >= self.sure(label) && self.objects.iter().any(|o| o == label)
    }
}

impl Default for DetectConfig {
    fn default() -> Self {
        Self {
            motion: true,
            min_contrast: 24,
            min_object_px: 300,
            make_time_ms: 500,
            min_travel_px: 0,
            mask: String::new(),
            ai: false,
            objects: vec!["person".into(), "vehicle".into()],
            min_confidence: 0.7,
            confidence: Default::default(),
            trigger: "objects".into(),
            pre_seconds: 3,
            post_seconds: 15,
            join_seconds: 120,
            fps: 5,
            ai_interval: 0.5,
            ignore_parked: true,
            ignore_animals: true,
            ignore_pets: false,
            ai_ignores_mask: true,
            parked_seconds: 60,
            parked_objects: crate::stationary::PARKING.iter().map(|s| s.to_string()).collect(),
            packages: false,
            package_mask: String::new(),
            package_left_seconds: 60,
            package_taken_seconds: 60,
        }
    }
}

/// On-screen display for one camera (overrides the global display settings).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct OsdConfig {
    /// false = use Settings → Live view & display.
    pub custom: bool,
    pub show_name: bool,
    pub name_corner: String,
    pub show_clock: bool,
    pub clock_corner: String,
    /// Empty = the global format.
    pub clock_format: String,
    /// Recording / armed / offline badge.
    pub show_status: bool,
    pub status_corner: String,
    /// What is moving right now: "motion", "person", "car" ...
    pub show_detections: bool,
    pub detections_corner: String,
    /// The camera's learned states ("Garage door: open"), live only.
    pub show_states: bool,
    pub states_corner: String,
    pub show_fps: bool,
    pub fps_corner: String,
    /// Extra text, e.g. "Driveway – north".
    pub text: String,
    pub text_corner: String,
}

impl Default for OsdConfig {
    fn default() -> Self {
        Self {
            custom: false,
            show_name: true,
            name_corner: "bl".into(),
            show_clock: true,
            clock_corner: "tl".into(),
            clock_format: String::new(),
            show_status: true,
            status_corner: "tr".into(),
            show_detections: true,
            detections_corner: "tc".into(),
            show_states: true,
            states_corner: "bc".into(),
            show_fps: false,
            fps_corner: "tl".into(),
            text: String::new(),
            text_corner: "br".into(),
        }
    }
}

/// How this camera is shown live (quick options on the Live page).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ViewConfig {
    /// Grid frame rate (0 = default from Live view settings).
    pub grid_fps: u32,
    /// Full-screen/opened frame rate (0 = default).
    pub hd_fps: u32,
}

/// Pan / tilt / zoom over ONVIF.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PtzConfig {
    pub enabled: bool,
    /// Camera address (empty = from the stream URL).
    pub host: String,
    /// ONVIF port (80 for most cameras; Reolink 8000, Tapo 2020).
    pub port: u16,
    /// Login (empty = from the stream URL).
    pub username: String,
    pub password: String,
    /// Movement speed 0.1–1.
    pub speed: f32,
    pub invert_pan: bool,
    pub invert_tilt: bool,
    /// Patrol: preset tokens visited in turn (empty = off).
    pub patrol: Vec<String>,
    /// Seconds at each patrol preset.
    pub patrol_seconds: u32,
    /// Roam between the patrol presets (None: older settings, where a
    /// non-empty patrol list meant on).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub roam: Option<bool>,
    /// Follow (auto-tracking): turn to keep what the AI finds in view.
    pub follow: bool,
    /// What to follow (empty = person).
    pub follow_objects: Vec<String>,
}

impl PtzConfig {
    /// Roaming between presets is on (and there's somewhere to go).
    pub fn roaming(&self) -> bool {
        self.roam.unwrap_or(!self.patrol.is_empty()) && !self.patrol.is_empty()
    }
}

impl Default for PtzConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            host: String::new(),
            port: 80,
            username: String::new(),
            password: String::new(),
            speed: 0.5,
            invert_pan: false,
            invert_tilt: false,
            patrol: Vec::new(),
            roam: None,
            patrol_seconds: 30,
            follow: false,
            follow_objects: Vec::new(),
        }
    }
}

/// A zone on the camera picture (see `zones.rs`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ZoneConfig {
    pub name: String,
    /// "area" (polygon) or "line" (two points).
    pub kind: String,
    /// Corners (area) or ends (line), 0..1 of the picture.
    pub points: Vec<[f32; 2]>,
    /// Objects that count here (empty = any).
    pub objects: Vec<String>,
    /// Area: alerts only for objects inside required areas.
    pub required: bool,
    /// Area: report an object staying this many seconds (0 = off).
    pub loiter_seconds: u32,
    /// Line: "any", "ab" or "ba".
    pub direction: String,
    /// Real length of the area's long side in metres (0 = off): GAZE then
    /// notes how fast things go through it.
    pub distance_m: f32,
}

impl Default for ZoneConfig {
    fn default() -> Self {
        Self { name: String::new(), kind: "area".into(), points: vec![], objects: vec![], required: false, loiter_seconds: 0, direction: "any".into(), distance_m: 0.0 }
    }
}

/// A live-streaming service's address, kept for when it is picked again
/// (camera → Stream live).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SavedStream {
    /// "youtube", "facebook", "twitch" or "other".
    pub service: String,
    pub stream_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct CameraConfig {
    /// Stable identifier, also the name of the camera's recordings folder.
    pub id: String,
    pub name: String,
    pub enabled: bool,
    /// Main (high quality) stream.
    pub url: String,
    /// Optional sub-stream (lower resolution).
    pub live_url: String,
    /// The brand chosen in the camera window ("hikvision", "tapo" …; empty =
    /// not chosen): only shown there again, it changes nothing by itself.
    pub brand: String,
    /// "tcp" (reliable, recommended) or "udp".
    pub rtsp_transport: String,
    pub record_mode: RecordMode,
    /// Only record inside the schedule.
    pub schedule_enabled: bool,
    pub schedule: Schedule,
    pub record_audio: bool,
    /// Live sound: a speaker button on the camera's live picture.
    pub live_sound: bool,
    /// Two-way audio: talk through the camera's speaker from the live view.
    pub talk: bool,
    /// RTSP address with the camera's audio back-channel (empty = main stream).
    pub talk_url: String,
    /// A short chime plays through the camera's speaker as soon as you
    /// start talking (to get the attention of whoever is there).
    pub talk_chime: bool,
    /// Re-encode recordings to H.264 (uses the GPU encoder if configured).
    pub transcode: bool,
    /// Recording frame rate (0 = camera's own; other values re-encode).
    pub record_fps: u32,
    /// Recording file length in seconds (0 = default from storage settings).
    pub segment_seconds: u64,
    /// Storage folder for this camera (empty = default folder).
    pub storage_dir: String,
    /// Name of the camera's own folder in there: its name (empty: its id,
    /// as before 0.6.91). Follows the camera's name when it's renamed.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub folder: String,
    /// A camera of another GAZE (Settings → Other GAZE servers),
    /// brought in here: its footage stays on that server and is read from
    /// there (timeline, alerts, time-lapse) as if it were on this one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote: Option<RemoteSource>,
    /// Days to keep this camera's recordings (0 = default).
    pub retention_days: u64,
    /// Space this camera may use in GB (0 = no per-camera limit).
    pub max_storage_gb: f64,
    /// When recording the main stream 24/7: also keep a light sub-stream copy
    /// for fast timeline browsing and previews.
    pub timeline_copy: bool,
    /// A fisheye (360°) camera: the live view is turned into a normal,
    /// flat picture (recordings keep the whole circle).
    pub dewarp: DewarpConfig,
    /// Listen for sounds and alert on them.
    pub sound: SoundConfig,
    /// Stream live to YouTube / Facebook / Twitch (RTMP address with the key).
    pub stream_live: bool,
    pub stream_url: String,
    /// Each service's own address (with its key), kept while another is in
    /// use, so switching YouTube ↔ Twitch brings back that service's key.
    /// `stream_url` is the one streamed to. (Field named `stream_url` so the
    /// settings file seals it like the active one: secrets.rs.)
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub stream_saved: Vec<SavedStream>,
    /// Privacy areas (x, y, w, h; 0..1 of the picture): blacked out in the
    /// live view, recordings, snapshots and alerts, and never detected in.
    pub privacy: Vec<[f32; 4]>,
    /// The modes (home, away, night) in which the privacy areas are blacked
    /// out. In the others the picture is shown whole.
    pub privacy_modes: Vec<String>,
    /// What else the camera does in a mode: mode (home, away, night) → "norecord" (seen live, not recorded) or
    /// "private" (`CameraRuntime`: GAZE doesn't connect to it at all). A mode that isn't here: as always.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    #[serde(deserialize_with = "chosen")]
    pub mode_use: std::collections::BTreeMap<String, String>,
    /// Deep storage for this camera: "" (as in the storage settings), "off"
    /// (stays on the local disk) or "custom" (the two numbers below).
    pub archive_mode: String,
    /// Custom: hours on the local disk before moving.
    pub archive_after_hours: u64,
    /// Custom: days kept in deep storage (0 = no age limit).
    pub archive_retention_days: u64,
    /// Use the camera's own detection (ONVIF events): its person / vehicle
    /// detection, line crossing, doorbell, tampering become alerts.
    pub onvif_events: bool,
    /// …and also the camera's own (plain) motion detection.
    pub onvif_motion: bool,
    /// Keep the camera's clock on this computer's time (camclock.rs).
    pub set_clock: bool,
    /// Turn the picture, degrees clockwise: 0, 90, 180 or 270.
    pub rotate: u16,
    /// Zones and lines on the picture.
    pub zones: Vec<ZoneConfig>,
    pub detect: DetectConfig,
    pub osd: OsdConfig,
    pub view: ViewConfig,
    pub ptz: PtzConfig,
}

impl Default for CameraConfig {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: "Camera".into(),
            enabled: true,
            url: String::new(),
            live_url: String::new(),
            brand: String::new(),
            rtsp_transport: "tcp".into(),
            record_mode: RecordMode::Continuous,
            schedule_enabled: false,
            schedule: Schedule::default(),
            record_audio: true,
            live_sound: true,
            talk: false,
            talk_chime: true,
            talk_url: String::new(),
            transcode: false,
            record_fps: 0,
            segment_seconds: 0,
            storage_dir: String::new(),
            folder: String::new(),
            remote: None,
            retention_days: 0,
            max_storage_gb: 0.0,
            timeline_copy: true,
            dewarp: DewarpConfig::default(),
            sound: SoundConfig::default(),
            stream_live: false,
            stream_url: String::new(),
            stream_saved: Vec::new(),
            privacy: Vec::new(),
            privacy_modes: MODES.iter().map(|m| m.to_string()).collect(),
            mode_use: Default::default(),
            archive_mode: String::new(),
            archive_after_hours: 24,
            archive_retention_days: 0,
            onvif_events: false,
            onvif_motion: false,
            set_clock: false,
            rotate: 0,
            zones: Vec::new(),
            detect: DetectConfig::default(),
            osd: OsdConfig::default(),
            view: ViewConfig::default(),
            ptz: PtzConfig::default(),
        }
    }
}

/// The parts of a camera's settings that "Copy to other cameras" can copy.
/// Nothing tied to the camera itself or its picture is among them: its
/// address, login, folder, ignore areas, zones, privacy areas, parcel spot.
pub const COPY_PARTS: [&str; 7] = ["motion", "ai", "recording", "sound", "osd", "view", "clock"];

impl CameraConfig {
    /// These settings with those that the page `sent`. What it didn't mention stays as it is: the camera window doesn't
    /// show every setting, and a page that was opened before an update doesn't know all of them.
    pub fn with(&self, sent: serde_json::Value) -> Result<CameraConfig> {
        use serde_json::Value;
        fn put(on: &mut Value, sent: Value) {
            match (on, sent) {
                (Value::Object(on), Value::Object(sent)) => sent.into_iter().for_each(|(k, v)| put(on.entry(k).or_insert(Value::Null), v)),
                (on, sent) => *on = sent,
            }
        }
        let mut all = serde_json::to_value(self)?;
        put(&mut all, sent);
        Ok(serde_json::from_value(all)?)
    }

    /// Copy the chosen parts of `from`'s settings onto this camera (see
    /// [`COPY_PARTS`]; unknown names are ignored).
    pub fn copy_parts_from(&mut self, from: &CameraConfig, parts: &[String]) {
        for p in parts {
            match p.as_str() {
                "motion" => {
                    let (d, s) = (&mut self.detect, &from.detect);
                    d.motion = s.motion;
                    d.min_contrast = s.min_contrast;
                    d.min_object_px = s.min_object_px;
                    d.make_time_ms = s.make_time_ms;
                    d.min_travel_px = s.min_travel_px;
                    d.pre_seconds = s.pre_seconds;
                    d.post_seconds = s.post_seconds;
                    d.join_seconds = s.join_seconds;
                    d.fps = s.fps;
                }
                "ai" => {
                    let (d, s) = (&mut self.detect, &from.detect);
                    d.ai = s.ai;
                    d.objects = s.objects.clone();
                    d.min_confidence = s.min_confidence;
                    d.confidence = s.confidence.clone();
                    d.trigger = s.trigger.clone();
                    d.ai_interval = s.ai_interval;
                    d.ignore_parked = s.ignore_parked;
                    d.ignore_animals = s.ignore_animals;
                    d.ignore_pets = s.ignore_pets;
                    d.ai_ignores_mask = s.ai_ignores_mask;
                    d.parked_seconds = s.parked_seconds;
                    d.parked_objects = s.parked_objects.clone();
                    self.onvif_events = from.onvif_events;
                    self.onvif_motion = from.onvif_motion;
                }
                // Not where it records (a folder change moves footage).
                "recording" => {
                    self.record_mode = from.record_mode;
                    self.schedule_enabled = from.schedule_enabled;
                    self.schedule = from.schedule.clone();
                    self.record_fps = from.record_fps;
                    self.segment_seconds = from.segment_seconds;
                    self.retention_days = from.retention_days;
                    self.max_storage_gb = from.max_storage_gb;
                    self.timeline_copy = from.timeline_copy;
                    self.transcode = from.transcode;
                    self.record_audio = from.record_audio;
                    self.archive_mode = from.archive_mode.clone();
                    self.archive_after_hours = from.archive_after_hours;
                    self.archive_retention_days = from.archive_retention_days;
                }
                "sound" => {
                    self.sound = from.sound.clone();
                    self.live_sound = from.live_sound;
                }
                "osd" => self.osd = from.osd.clone(),
                "view" => {
                    self.view.grid_fps = from.view.grid_fps;
                    self.view.hd_fps = from.view.hd_fps;
                }
                "clock" => self.set_clock = from.set_clock,
                _ => {}
            }
        }
    }

    pub fn validate(&self) -> Result<()> {
        if ![0, 90, 180, 270].contains(&self.rotate) {
            bail!("rotation must be 0, 90, 180 or 270 degrees");
        }
        for z in &self.zones {
            if z.name.trim().is_empty() {
                bail!("every zone needs a name");
            }
            let need = if z.kind == "line" { 2 } else { 3 };
            if z.points.len() < need || (z.kind == "line" && z.points.len() != 2) {
                bail!("zone \"{}\" needs {} points", z.name, if z.kind == "line" { "2" } else { "at least 3" });
            }
        }
        if self.name.trim().is_empty() {
            bail!("camera name is required");
        }
        if self.url.trim().is_empty() {
            bail!("main stream URL is required");
        }
        if !["tcp", "udp"].contains(&self.rtsp_transport.as_str()) {
            bail!("RTSP transport must be tcp or udp");
        }
        if self.record_fps > 60 {
            bail!("recording frame rate must be 0 (camera default) to 60");
        }
        if self.segment_seconds != 0 && !(1..=MAX_SEGMENT_SECONDS).contains(&self.segment_seconds) {
            bail!("file length must be between 1 second and 24 hours");
        }
        if self.max_storage_gb < 0.0 {
            bail!("storage limit cannot be negative");
        }
        let d = &self.detect;
        if d.ignore_pets {
            let pet = |l: &Vec<String>| l.iter().any(|o| crate::ai::PETS.contains(&o.as_str()));
            if pet(&d.objects) {
                bail!("“Ignore pets” can't be on while this camera alerts on dogs or cats: untick dog and cat under “Alert on”, or turn “Ignore pets” off");
            }
            if self.ptz.follow && pet(&self.ptz.follow_objects) {
                bail!("“Ignore pets” can't be on while this camera follows dogs or cats (pan / tilt / zoom tracking): stop following them, or turn “Ignore pets” off");
            }
        }
        if !(1..=255).contains(&d.min_contrast) {
            bail!("motion contrast must be 1 to 255");
        }
        if d.min_object_px > 230_400 || d.make_time_ms > 30_000 || d.min_travel_px > 640 {
            bail!("motion object size, make time or travel distance is out of range");
        }
        if !d.mask.trim().is_empty() && decode_mask(&d.mask).is_none() {
            bail!("invalid motion mask");
        }
        if d.confidence.values().chain([&d.min_confidence]).any(|c| !(0.05..=1.0).contains(c)) {
            bail!("minimum confidence must be between 5% and 100%");
        }
        if !["motion", "objects"].contains(&d.trigger.as_str()) {
            bail!("alert trigger must be motion or objects");
        }
        if d.pre_seconds > 120 || d.post_seconds > 600 {
            bail!("pre-event buffer is limited to 120 s and post-event to 600 s");
        }
        if d.join_seconds > 600 {
            bail!("joining alerts is limited to 600 s");
        }
        if d.fps == 0 || d.fps > 15 {
            bail!("detection frame rate must be 1 to 15");
        }
        if self.record_mode.event_clips() && !d.motion && !d.ai {
            bail!("this recording mode needs motion detection or object recognition turned on");
        }
        if d.ai && !d.motion {
            bail!("object recognition only runs when motion is seen: turn on motion detection");
        }
        let o = &self.osd;
        for c in [&o.name_corner, &o.clock_corner, &o.status_corner, &o.detections_corner, &o.fps_corner, &o.text_corner] {
            if !valid_position(c) {
                bail!("invalid on-screen display position {c:?}");
            }
        }
        if o.text.len() > 200 {
            bail!("on-screen text is too long");
        }
        if let Some((m, u)) = self.mode_use.iter().find(|(m, u)| !MODES.contains(&m.as_str()) || !["", "norecord", "private"].contains(&u.as_str())) {
            bail!("camera \"{}\": unknown choice {u:?} for the mode {m:?}", self.name);
        }
        if self.view.grid_fps > 30 || self.view.hd_fps > 30 {
            bail!("live view quality must be auto or main, frame rates 0–30");
        }
        if !(0.05..=1.0).contains(&self.ptz.speed) {
            bail!("PTZ speed must be between 0.05 and 1");
        }
        self.schedule.validate()
    }

    /// The stream addresses are streaming addresses (see `stream_url_ok`). The talk address may also be a Tapo
    /// camera's speaker (`talk_url_ok`).
    pub fn check_urls(&self) -> Result<()> {
        for (what, u) in [("main stream", &self.url), ("sub-stream", &self.live_url), ("talk address", &self.talk_url)] {
            if !(if what == "talk address" { stream_url_ok(u) || talk_url_ok(u) } else { camera_url_ok(u) }) {
                bail!("the {what} address must be a streaming address such as rtsp://, rtsps://, http:// or rtmp://");
            }
        }
        Ok(())
    }

    /// Whether going from `old` to `self` needs the camera restarted.
    /// Display, live-view and PTZ settings apply without a restart.
    pub fn needs_restart(&self, old: &CameraConfig) -> bool {
        let strip = |c: &CameraConfig| CameraConfig {
            osd: OsdConfig::default(),
            view: ViewConfig::default(),
            ptz: PtzConfig::default(),
            // Deep storage rules apply without reconnecting the camera.
            archive_mode: String::new(),
            // Only a label in the camera window.
            brand: String::new(),
            set_clock: false,
            // `privacy_watch` starts it again if it makes a difference now.
            mode_use: Default::default(),
            archive_after_hours: 0,
            archive_retention_days: 0,
            // Keys kept for services not in use.
            stream_saved: Vec::new(),
            ..c.clone()
        };
        strip(self) != strip(old)
    }

    /// What the camera does in this mode ("" = as always), see `mode_use`.
    pub fn use_in(&self, mode: &str) -> &str {
        self.mode_use.get(mode).map_or("", |s| s.as_str())
    }

    /// Are the privacy areas blacked out in this mode?
    pub fn privacy_on_in(&self, mode: &str) -> bool {
        !self.privacy.is_empty() && self.privacy_modes.iter().any(|m| m == mode)
    }

    /// Why a "sub-stream 24/7" recording would in fact be full size (HD), if it would: no sub-stream address (the
    /// main stream stands in), the same address as the main stream, or a sub-stream the camera sends as large as the
    /// main one (`heights`: the picture heights seen, main and sub). The recording mode doesn't say so otherwise.
    pub fn sub_recording_problem(&self, heights: (Option<u32>, Option<u32>)) -> Option<String> {
        if self.record_mode.continuous_stream() != Some(true) {
            return None;
        }
        if !self.has_sub() {
            return Some("No sub-stream address is set, so the 24/7 recording is the main stream (HD). Add the sub-stream under General.".into());
        }
        if self.live_url.trim() == self.url.trim() {
            return Some("The sub-stream address is the same as the main stream's, so the 24/7 recording is HD. Use the camera's second stream under General.".into());
        }
        match heights {
            (Some(m), Some(s)) if s >= m && s > 576 => Some(format!(
                "The camera sends its sub-stream at {s}p, as large as the main stream ({m}p), so the 24/7 recording is full size. Lower the sub-stream's resolution in the camera (its web page, or Camera control in its GAZE window)."
            )),
            _ => None,
        }
    }

    pub fn has_sub(&self) -> bool {
        !self.live_url.trim().is_empty()
    }

    /// Sub-stream URL, falling back to the main stream.
    pub fn live_url(&self) -> &str {
        if self.has_sub() { &self.live_url } else { &self.url }
    }

    /// Whether the mode and schedule call for recording right now.
    pub fn wants_recording(&self, now: NaiveDateTime) -> bool {
        self.enabled && self.record_mode != RecordMode::Off && (!self.schedule_enabled || self.schedule.is_active(now))
    }

    pub fn detection_enabled(&self) -> bool {
        self.enabled && (self.detect.motion || self.detect.ai)
    }

    /// Alerts can come from somewhere other than the picture (sounds, the
    /// camera's own detection): the detector runs for those too, with
    /// motion detection and AI off if so set.
    pub fn needs_detector(&self) -> bool {
        self.detection_enabled() || (self.enabled && ((self.sound.enabled && !self.sound.kinds.is_empty()) || self.onvif_events))
    }

    pub fn segment_seconds(&self, default: u64) -> u64 {
        if self.segment_seconds == 0 { default } else { self.segment_seconds }
    }

    /// Recordings must be re-encoded (for H.264 conversion, a lower frame
    /// rate, or privacy areas painted in).
    pub fn reencode(&self) -> bool {
        self.transcode || self.record_fps > 0 || !self.privacy.is_empty()
    }

    /// The filters for the live view: privacy areas, then dewarping.
    pub fn view_filter(&self) -> Option<String> {
        let f: Vec<String> = [self.privacy_filter(), self.dewarp.filter()].into_iter().flatten().collect();
        (!f.is_empty()).then(|| f.join(","))
    }

    /// Is the picture shown another one than the camera's own: turned, with privacy areas, or without the lens's bend?
    pub fn changes_picture(&self) -> bool {
        !self.rotate.is_multiple_of(360) || self.view_filter().is_some()
    }

    /// The ffmpeg filter that blacks out the privacy areas (None = none).
    pub fn privacy_filter(&self) -> Option<String> {
        let boxes: Vec<String> = self
            .privacy
            .iter()
            .filter(|b| b[2] > 0.0 && b[3] > 0.0)
            .map(|b| {
                format!(
                    "drawbox=x=iw*{:.4}:y=ih*{:.4}:w=iw*{:.4}:h=ih*{:.4}:color=black:t=fill",
                    b[0].clamp(0.0, 1.0),
                    b[1].clamp(0.0, 1.0),
                    b[2].clamp(0.0, 1.0),
                    b[3].clamp(0.0, 1.0)
                )
            })
            .collect();
        (!boxes.is_empty()).then(|| boxes.join(","))
    }

    /// Black out the privacy areas in an RGB picture.
    pub fn paint_privacy(&self, rgb: &mut [u8], w: u32, h: u32) {
        for b in &self.privacy {
            let x0 = ((b[0].clamp(0.0, 1.0) * w as f32) as u32).min(w);
            let y0 = ((b[1].clamp(0.0, 1.0) * h as f32) as u32).min(h);
            // (Never left of x0: a width below 0 in the settings must not stop detection.)
            let x1 = (((b[0] + b[2]).clamp(0.0, 1.0) * w as f32).ceil() as u32).clamp(x0, w);
            let y1 = (((b[1] + b[3]).clamp(0.0, 1.0) * h as f32).ceil() as u32).min(h);
            for y in y0..y1 {
                let row = (y * w * 3) as usize;
                rgb[row + (x0 * 3) as usize..row + (x1 * 3) as usize].fill(0);
            }
        }
    }
}

impl Config {
    /// The mode in force now: "home", "away" or "night".
    pub fn mode_now(&self) -> &str {
        self.modes.effective(crate::notify::is_night(&self.notify, crate::clock::Local::now()))
    }

    /// What a camera does now ("" = as always, "norecord", "private"): switched to private, else as the mode says.
    pub fn use_now<'a>(&self, cam: &'a CameraConfig, mode: &str) -> &'a str {
        if self.private.contains_key(&cam.id) { "private" } else { cam.use_in(mode) }
    }

    /// Load the config, creating a default one if missing. Returns whether
    /// the file was created or migrated (and so should be saved).
    pub fn load_or_create(path: &Path) -> Result<(Self, bool)> {
        if !path.exists() {
            return Ok((Config::default(), true));
        }
        let text = std::fs::read_to_string(path).with_context(|| format!("reading config file {}", path.display()))?;
        Self::from_toml(&text).with_context(|| format!("in {}", path.display()))
    }

    /// The settings file couldn't be read: GAZE started in safe mode with
    /// this problem, and saves nothing until it's fixed.
    pub fn safe_mode() -> Option<String> {
        SAFE_MODE.locked().clone()
    }
    pub fn set_safe_mode(problem: String) {
        *SAFE_MODE.locked() = Some(problem);
    }
    /// Safe mode started from the last good copy (`<settings>.good`), so the
    /// cameras record as they did; nothing is saved until it's fixed.
    pub fn safe_mode_on_good_copy() -> bool {
        SAFE_ON_GOOD.load(std::sync::atomic::Ordering::Relaxed)
    }
    pub fn set_safe_mode_on_good_copy() {
        SAFE_ON_GOOD.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// For safe mode: the settings that can still be read from a broken
    /// file (where the web interface listens), the rest left at defaults.
    pub fn rescue(text: &str) -> Self {
        let mut cfg = Config::default();
        // Line by line: one broken line mustn't hide the rest.
        let mut section = String::new();
        for line in text.lines() {
            let l = line.trim();
            if l.starts_with('[') {
                section = l.trim_matches(|c| c == '[' || c == ']').trim().to_string();
                continue;
            }
            if section != "server" {
                continue;
            }
            let Some((k, v)) = l.split_once('=') else { continue };
            let v = v.trim().trim_matches('"').to_string();
            match k.trim() {
                "listen" if !v.is_empty() => cfg.server.listen = v,
                "ffmpeg_path" if !v.is_empty() => cfg.server.ffmpeg_path = v.replace("\\\\", "\\"),
                "https_port" => {
                    if let Ok(p) = v.parse() {
                        cfg.server.https_port = p;
                    }
                }
                _ => {}
            }
        }
        cfg
    }

    /// Parse (and migrate) config text, e.g. from an imported backup.
    pub fn from_toml(text: &str) -> Result<(Self, bool)> {
        let text = &crate::secrets::open(text);
        crate::hide::know(crate::secrets::found(text));
        let mut cfg: Config = toml::from_str(text).context("not a valid NVR configuration")?;
        let migrated = cfg.migrate();
        cfg.validate()?;
        Ok((cfg, migrated))
    }

    /// Bring settings of an older version up to date. Only the settings: files and folders are never touched here, as this
    /// is also done to a file that is only looked at (a backup, a new version trying the settings, the log's comparison
    /// with the usual settings, which once renamed a camera's folder this way). See `name_folders`.
    pub fn migrate(&mut self) -> bool {
        // 1.0.58: other GAZE servers have an id.
        let mut changed = self.name_servers();
        // 0.5.9: object detection is off or built in (the AI servers and
        // cloud services are gone).
        if !AI_PROVIDERS.contains(&self.ai.provider.as_str()) {
            self.ai.provider = "builtin".into();
            changed = true;
        }
        // (1.0.54: `ai.accelerator` and `ai.openvino_device` are gone: the
        // graphics card runs the AI with DirectML, the only choice on
        // Windows; CUDA and OpenVINO were for Linux.)
        // 1.0.54: GAZE is a Windows program. Decoders and encoders of Linux
        // (VAAPI, Rockchip, V4L2) and macOS (VideoToolbox) aren't in Windows'
        // ffmpeg: a settings file brought from there uses the processor
        // (the automatic choice, if on, picks the graphics card again).
        if !HWACCELS.contains(&self.hardware.hwaccel.as_str()) {
            tracing::warn!("settings: the video decoder \"{}\" isn't available on Windows: using the processor", self.hardware.hwaccel);
            self.hardware.hwaccel = "none".into();
            changed = true;
        }
        if !ENCODERS.contains(&self.hardware.encoder.as_str()) {
            tracing::warn!("settings: the video encoder \"{}\" isn't available on Windows: choosing automatically", self.hardware.encoder);
            self.hardware.encoder = "auto".into();
            changed = true;
        }
        // 0.6.70: car, truck, bus and motorcycle are one "vehicle".
        {
            let v = crate::ai::canon_list;
            changed |= v(&mut self.notify.objects);
            for w in &mut self.webhooks {
                changed |= v(&mut w.objects);
            }
            for c in &mut self.cameras {
                changed |= v(&mut c.detect.objects);
                changed |= v(&mut c.detect.parked_objects);
                changed |= v(&mut c.ptz.follow_objects);
                for z in &mut c.zones {
                    changed |= v(&mut z.objects);
                }
            }
        }
        // 1.0.18: one notification table (cameras × kinds × channels), filled
        // from the kinds and cameras phone and email shared and Windows' own
        // table, so every camera is told about as before.
        if self.notify.per_camera.is_empty() && !self.cameras.is_empty() {
            let n = &self.notify;
            let rows = self
                .cameras
                .iter()
                .map(|c| {
                    let k = |ch| n.kinds_for(&c.id, ch);
                    (c.id.clone(), ChannelKinds { phone: k(Channel::Phone), email: k(Channel::Email), windows: k(Channel::Windows) })
                })
                .collect();
            self.notify.per_camera = rows;
            changed = true;
        }
        // 1.0.19: the Doorbell column of the table is gone (Unknown people
        // took its place); camera doorbell presses no longer notify.
        // 1.0.21: bicycles no longer notify (the column is gone).
        for v in self
            .notify
            .per_camera
            .values_mut()
            .flat_map(|r| [&mut r.phone, &mut r.email, &mut r.windows])
            .chain(self.notify.desktop_kinds.values_mut())
            .chain([&mut self.notify.objects])
        {
            let before = v.len();
            v.retain(|k| k != "doorbell" && k != "bicycle");
            changed |= v.len() != before;
        }
        // 1.0.21 (settings 1): the live AI badge moved from bottom left to top centre.
        if self.settings_version < 1 {
            for o in std::iter::once(&mut self.display.osd).chain(self.cameras.iter_mut().map(|c| &mut c.osd)) {
                if o.detections_corner == "bl" {
                    o.detections_corner = "tc".into();
                }
            }
            self.settings_version = 1;
            changed = true;
        }
        // 1.0.26 (settings 2): wherever it had been put, the live AI badge goes
        // to the top centre once (asked for; chosen again later, it stays).
        if self.settings_version < 2 {
            for o in std::iter::once(&mut self.display.osd).chain(self.cameras.iter_mut().map(|c| &mut c.osd)) {
                o.detections_corner = "tc".into();
            }
            self.settings_version = 2;
            changed = true;
        }
        // 1.0.70 (settings 3): still pictures come at the camera's own rate. The values GAZE itself had put there (5 in
        // the grid, 15 opened) follow; a rate somebody chose stays.
        if self.settings_version < 3 {
            if self.live.fps == 5 {
                self.live.fps = 0;
            }
            if self.live.hd_fps == 15 {
                self.live.hd_fps = 0;
            }
            self.settings_version = 3;
            changed = true;
        }
        for c in &mut self.cameras {
            // Object recognition only runs on motion now.
            if c.detect.ai && !c.detect.motion {
                c.detect.motion = true;
                changed = true;
            }
        }
        // 1.0.53: GAZE is opened on its https address only. An older file
        // could turn it off (0), or give it the plain port.
        let plain = self.server.listen.rsplit(':').next().and_then(|p| p.parse::<u16>().ok());
        if self.server.https_port == 0 || Some(self.server.https_port) == plain {
            self.server.https_port = if plain == Some(8443) { 8444 } else { 8443 };
            changed = true;
        }
        // 1.0.53: the time-lapse's quickest choice (a picture every 2 seconds)
        // and its biggest pictures (512 × 288) are gone: the nearest one left.
        if self.storage.timelapse_seconds < 5 {
            self.storage.timelapse_seconds = 5;
            changed = true;
        }
        if self.storage.timelapse_width > 384 {
            self.storage.timelapse_width = 384;
            changed = true;
        }
        // 1.0.57: what is backed up is ticked one by one. A backup that is on goes on copying everything there is.
        let c = &mut self.cloud;
        if c.what.is_empty() {
            c.what = match c.upload.as_str() {
                "ai" => &["ai"][..],
                "all" => BACKUP_WHAT,
                _ => &["ai", "motion"],
            }
            .iter()
            .map(|w| w.to_string())
            .collect();
            c.older = c.enabled;
            changed = true;
        }
        changed
    }

    /// A camera's recordings are in a folder called like the camera (0.6.91). One without a folder of its own yet records
    /// into one named after its id: that folder is renamed, once (on the same drive: instant), and kept as it is when the
    /// name is taken or it can't be renamed. Returns whether the settings changed (they are to be saved then).
    ///
    /// Only for GAZE's start, before anything records.
    pub fn name_folders(&mut self) -> bool {
        let mut changed = false;
        for i in 0..self.cameras.len() {
            let cam = self.cameras[i].clone();
            if !cam.folder.trim().is_empty() {
                continue;
            }
            let want = self.folder_for(&cam.name, &cam.id, &cam.storage_dir);
            let old = self.camera_dir(&cam);
            // (A drive or NAS that isn't there right now: what is on it can't be told. At the next start, then.)
            if !old.parent().is_some_and(Path::is_dir) {
                continue;
            }
            let new = self.camera_dir(&CameraConfig { folder: want.clone(), ..cam.clone() });
            // (On Windows "Front" is there when "front" is.)
            let named = want != cam.id
                && !new.exists()
                && (!old.exists()
                    || match std::fs::rename(&old, &new) {
                        Ok(()) => {
                            tracing::info!("[{}] recordings folder renamed to \"{want}\"", cam.name);
                            true
                        }
                        Err(e) => {
                            tracing::warn!("[{}] the recordings folder keeps its name; it can't be renamed to \"{want}\": {}", cam.name, crate::oswhy::file(&e, &old));
                            false
                        }
                    });
            self.cameras[i].folder = if named { want } else { cam.id };
            changed = true;
        }
        changed
    }

    pub fn validate(&self) -> Result<()> {
        let s = &self.storage;
        if ![256, 384].contains(&s.timelapse_width) {
            bail!("time-lapse pictures: 256 or 384 pixels wide");
        }
        if !(5..=120).contains(&s.timelapse_seconds) {
            bail!("time-lapse: one picture every 5 to 120 seconds");
        }
        if s.segment_seconds < 1 || s.segment_seconds > MAX_SEGMENT_SECONDS {
            bail!("file length must be between 1 second and 24 hours");
        }
        if s.max_storage_gb < 0.0 || s.min_free_gb < 0.0 || s.downloads_max_gb < 0.0 {
            bail!("storage limits cannot be negative");
        }
        if s.dir.as_os_str().is_empty() {
            bail!("recordings folder is required");
        }
        let l = &self.live;
        if l.fps > 30 || l.hd_fps > 30 {
            bail!("live view frame rate must be between 0 (the camera's own) and 30");
        }
        if !(2..=31).contains(&l.quality) {
            bail!("live view quality must be between 2 and 31");
        }
        if l.width > 7680 {
            bail!("live view width is too large");
        }
        let d = &self.display;
        let o = &d.osd;
        for c in [&o.name_corner, &o.clock_corner, &o.status_corner, &o.detections_corner, &o.fps_corner, &o.text_corner] {
            if !valid_position(c) {
                bail!("invalid on-screen display position {c:?}");
            }
        }
        if o.text.len() > 200 {
            bail!("on-screen text is too long");
        }
        if d.clock_format.trim().is_empty() {
            bail!("clock format cannot be empty");
        }
        if !HWACCELS.contains(&self.hardware.hwaccel.as_str()) {
            bail!("unknown hardware decoder \"{}\"", self.hardware.hwaccel);
        }
        for m in [&self.modes.home, &self.modes.away, &self.modes.night] {
            if !crate::siren::RESPONSES.contains(&m.respond.as_str()) {
                bail!("unknown answer to a person seen \"{}\" (nothing, say or siren)", m.respond);
            }
        }
        if !ENCODERS.contains(&self.hardware.encoder.as_str()) {
            bail!("unknown encoder \"{}\"", self.hardware.encoder);
        }
        let ai = &self.ai;
        if !AI_PROVIDERS.contains(&ai.provider.as_str()) {
            bail!("unknown AI provider \"{}\"", ai.provider);
        }
        if !ai.verify_model.is_empty() && !BUILTIN_MODELS.contains(&ai.verify_model.as_str()) {
            bail!("unknown AI model \"{}\" for double-checking", ai.verify_model);
        }
        if ai.builtin_model == "custom" {
            if ai.custom_model.trim().is_empty() {
                bail!("choose your model file (.onnx)");
            }
            if ![320, 416, 480, 512, 608, 640, 736, 800, 960, 1024, 1280].contains(&ai.custom_size) {
                bail!("your model's picture size must be one of 320, 416, 480, 512, 608, 640, 736, 800, 960, 1024 or 1280");
            }
        } else if let Some(id) = ai.builtin_model.strip_prefix("hf:") {
            if !crate::clip::valid_id(id) {
                bail!("“{id}” isn't a Hugging Face model name (owner/name)");
            }
        } else if let Some(u) = ai.builtin_model.strip_prefix("url:") {
            if !u.starts_with("https://") || u.contains(char::is_whitespace) {
                bail!("a model's web address must start with https://");
            }
        } else if !BUILTIN_MODELS.contains(&ai.builtin_model.as_str()) {
            bail!("unknown built-in AI model \"{}\"", ai.builtin_model);
        }
        for m in [&ai.search_model, &ai.states_model] {
            let id = m.trim().trim_start_matches("hf:");
            if !id.is_empty() && !crate::clip::valid_id(id) {
                bail!("“{id}” isn't a Hugging Face model name (owner/name)");
            }
        }
        for a in &ai.added_models {
            if !["detect", "picture"].contains(&a.kind.as_str()) {
                bail!("an added model must be for object recognition or pictures");
            }
            let hf = crate::clip::valid_id(a.source.trim());
            let url = a.kind == "detect" && a.source.starts_with("https://") && !a.source.contains(char::is_whitespace);
            if !hf && !url {
                bail!("“{}”: give a Hugging Face model (owner/name){}", a.source, if a.kind == "detect" { " or the https:// address of an .onnx file" } else { "" });
            }
        }
        // (A connected Google Drive or OneDrive has no `remote`: until 1.0.56 only a folder, a NAS or rclone could be
        // turned on.)
        if self.cloud.enabled && crate::cloudlink::Service::of(&self.cloud.service).is_none() && self.cloud.remote.trim().is_empty() {
            bail!("Backup: choose where to back up to first");
        }
        if !["ai", "events", "all"].contains(&self.cloud.upload.as_str()) {
            bail!("cloud upload must be ai, events or all");
        }
        self.dashboard.validate()?;
        let Ok(plain) = self.server.listen.parse::<std::net::SocketAddr>() else {
            bail!("listen address must look like 0.0.0.0:8080");
        };
        if self.server.https_port == 0 {
            bail!("GAZE needs its secure (https) port: it's how GAZE is opened");
        }
        if self.server.https_port == plain.port() {
            bail!("the secure (https) port must differ from {}, the plain one", plain.port());
        }
        let mut ids = std::collections::HashSet::new();
        for c in &self.cameras {
            c.validate().with_context(|| format!("camera \"{}\"", c.name))?;
            if !ids.insert(&c.id) || slug(&c.id) != c.id {
                bail!("camera \"{}\" has an invalid or duplicate id", c.name);
            }
        }
        Ok(())
    }

    /// Write the config whole (a power cut leaves the old or the new file).
    pub fn save(&self, path: &Path) -> Result<()> {
        // Safe mode: the settings file couldn't be read. It's never written
        // over (that would lose everything in it) until it's fixed.
        if Self::safe_mode().is_some() {
            return Ok(());
        }
        // Camera passwords and API keys are in here: only the owner reads it.
        // (Sealed on Windows: see secrets.rs.)
        let text = self.to_toml()?;
        crate::hide::know(crate::secrets::found(&text));
        let text = crate::secrets::seal(&text);
        crate::sync::write_atomic(path, text.as_bytes()).with_context(|| format!("replacing {}", path.display()))?;
        // What was just saved is good: the copy safe mode starts from.
        let _ = crate::sync::write_atomic(&path.with_extension("toml.good"), text.as_bytes());
        Ok(())
    }

    pub fn to_toml(&self) -> Result<String> {
        let body = toml::to_string_pretty(self).context("serializing config")?;
        Ok(format!(
            "# NVR configuration. Normally edited from the web interface (Settings).\n\
             # Restart the NVR after editing this file by hand.\n\n{body}"
        ))
    }

    /// The camera that is called this already (other than `id`). "Front door", "front  DOOR" and "Front door " are one name.
    pub fn camera_called(&self, name: &str, id: &str) -> Option<&CameraConfig> {
        let plain = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
        let name = plain(name);
        self.cameras.iter().find(|c| c.id != id && !name.is_empty() && plain(&c.name) == name)
    }

    /// This name if no camera has it, else with a number: "Garden 2".
    pub fn free_camera_name(&self, name: &str) -> String {
        (1..).map(|n| if n == 1 { name.to_string() } else { format!("{name} {n}") }).find(|n| self.camera_called(n, "").is_none()).unwrap_or_default()
    }

    /// Every other GAZE server gets an id of its own. → whether one was missing
    pub fn name_servers(&mut self) -> bool {
        let mut seen = std::collections::HashSet::new();
        let mut missing = Vec::new();
        for (i, r) in self.remotes.iter().enumerate() {
            if r.id.is_empty() || !seen.insert(r.id.clone()) {
                missing.push(i);
            }
        }
        for &i in &missing {
            let id = (1..).map(|n| format!("s{n}")).find(|id| !seen.contains(id)).unwrap_or_default();
            seen.insert(id.clone());
            self.remotes[i].id = id;
        }
        !missing.is_empty()
    }

    /// A unique, file-name-safe id derived from the camera name.
    pub fn new_camera_id(&self, name: &str) -> String {
        let base = slug(name);
        let mut id = base.clone();
        let mut n = 2;
        while self.cameras.iter().any(|c| c.id == id) {
            id = format!("{base}-{n}");
            n += 1;
        }
        id
    }

    /// Folder a camera records into.
    pub fn camera_dir(&self, cam: &CameraConfig) -> PathBuf {
        let name = if cam.folder.trim().is_empty() || !crate::storage::valid_folder(cam.folder.trim()) { cam.id.as_str() } else { cam.folder.trim() };
        if cam.storage_dir.trim().is_empty() { self.storage.dir.join(name) } else { PathBuf::from(cam.storage_dir.trim()).join(name) }
    }

    /// Does this camera's footage move to deep storage, and how?
    pub fn archive_for(&self, cam: &CameraConfig) -> Option<ArchivePlan> {
        let a = &self.storage.archive;
        if !a.enabled || a.dir.as_os_str().is_empty() || cam.archive_mode == "off" {
            return None;
        }
        let local = self.camera_dir(cam);
        let name = local.file_name()?.to_os_string();
        let (after_hours, retention_days) =
            if cam.archive_mode == "custom" { (cam.archive_after_hours.max(1), cam.archive_retention_days) } else { (a.after_hours.max(1), a.retention_days) };
        Some(ArchivePlan { after_hours, retention_days, dest: a.dir.join(name) })
    }

    /// A folder name for a camera called `name`: its name, made safe for
    /// every file system (and different from the other cameras' folders in
    /// the same place).
    pub fn folder_for(&self, name: &str, id: &str, storage_dir: &str) -> String {
        let base = folder_name(name, id);
        let taken = |n: &str| {
            self.cameras.iter().any(|c| {
                c.id != id && c.storage_dir.trim() == storage_dir.trim() && {
                    let other = if c.folder.trim().is_empty() { c.id.as_str() } else { c.folder.trim() };
                    other.eq_ignore_ascii_case(n)
                }
            })
        };
        let mut out = base.clone();
        let mut n = 2;
        while taken(&out) {
            out = format!("{base} {n}");
            n += 1;
        }
        out
    }
}

/// A camera's name as a folder can have it; its ID if nothing of it can be used.
pub fn folder_name(name: &str, id: &str) -> String {
    let mut f: String = name.chars().map(|c| if c.is_alphanumeric() || " -_.()'&".contains(c) { c } else { ' ' }).collect();
    f = f.split_whitespace().collect::<Vec<_>>().join(" ");
    let f = f.trim_matches(['.', ' ']).chars().take(60).collect::<String>();
    let reserved = ["con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "lpt1", "lpt2", "lpt3"];
    if f.is_empty() || reserved.contains(&f.to_lowercase().as_str()) || !crate::storage::valid_folder(&f) { id.to_string() } else { f }
}

pub fn slug(name: &str) -> String {
    let mut s = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            s.push(c.to_ascii_lowercase());
        } else if !s.ends_with('-') {
            s.push('-');
        }
    }
    let s = s.trim_matches('-').to_string();
    if s.is_empty() { "camera".into() } else { s }
}

/// May this be a camera's stream address? Streaming protocols only: ffmpeg
/// and go2rtc also take addresses that read files or run programs (`file:`,
/// `exec:`, `pipe:` …), which an address filled in from what a device on the
/// network says about itself must never reach. Checked when an address is
/// entered (adding or changing a camera, trying a stream), not when the
/// settings file is read, so settings made earlier always load.
pub fn stream_url_ok(url: &str) -> bool {
    let u = url.trim();
    if u.is_empty() {
        return true; // (optional addresses)
    }
    let Some((scheme, rest)) = u.split_once("://") else { return false };
    let scheme = scheme.to_ascii_lowercase();
    ["rtsp", "rtsps", "rtmp", "rtmps", "http", "https", "srt", "rtp", "udp", "tcp"].contains(&scheme.as_str())
        && !rest.is_empty()
        // go2rtc source options that run programs.
        && !rest.to_ascii_lowercase().contains("#exec")
        && !rest.chars().any(char::is_control)
}

/// … or that of a camera of another GAZE (`gaze://`, see `ffmpeg::gaze_url`), which GAZE makes itself when the user
/// brings the camera in, and reads itself (never go2rtc).
pub fn camera_url_ok(url: &str) -> bool {
    let of_a_gaze = |(http, token): (String, String)| {
        let there = address::parts(&http).is_some_and(|p| !p.host.is_empty());
        let camera = http.split("/live/").nth(1).and_then(|c| c.split('/').next()).unwrap_or_default();
        there && stream_url_ok(&http) && crate::storage::valid_component(camera) && !token.chars().any(char::is_control)
    };
    stream_url_ok(url) || crate::ffmpeg::gaze_url(url.trim()).is_some_and(of_a_gaze)
}

/// A Tapo speaker address (`tapo://admin:PASSWORD@camera`, see `tapo.rs`): only ever opened by `talk::Talk::open`,
/// which speaks Tapo's own protocol to it, never handed to ffmpeg or go2rtc.
pub fn talk_url_ok(url: &str) -> bool {
    let u = url.trim();
    crate::tapo::is_tapo(u) && u.len() > "tapo://".len() && !u.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// A backup without passwords: what stands in for a camera's password.
const PW_HOLE: &str = "PASSWORD";
/// … and for a live-streaming key (the end of the RTMP address).
const KEY_HOLE: &str = "STREAM-KEY";

impl Config {
    /// For a backup without passwords: every stored secret is taken out
    /// (camera passwords become "PASSWORD", a streaming key "STREAM-KEY").
    pub fn remove_secrets(&mut self) {
        self.server.password.clear();
        self.server.username.clear();
        self.notify.token.clear();
        self.cloud.password.clear();
        self.cloud.token.clear();
        self.mqtt.password.clear();
        for r in &mut self.remotes {
            r.token.clear();
        }
        for c in &mut self.cameras {
            for u in [&mut c.url, &mut c.live_url, &mut c.talk_url] {
                *u = address::with_passwords(u, |_, _| PW_HOLE.into());
            }
            c.ptz.password.clear();
            let hide = |u: &mut String| {
                if let Some(i) = u.trim_end_matches('/').rfind('/')
                    && !u.trim().is_empty()
                {
                    *u = format!("{}/{KEY_HOLE}", &u[..i]);
                }
            };
            hide(&mut c.stream_url);
            for s in &mut c.stream_saved {
                hide(&mut s.stream_url);
            }
        }
    }

    /// Importing a backup made without passwords: the secrets it left out
    /// are kept from the settings in use (same camera, same server), so
    /// cameras don't lose their passwords.
    pub fn keep_secrets_from(&mut self, old: &Config) {
        let keep = |new: &mut String, old: &str| {
            if new.is_empty() {
                *new = old.to_string();
            }
        };
        keep(&mut self.notify.token, &old.notify.token);
        keep(&mut self.cloud.password, &old.cloud.password);
        if self.cloud.service == old.cloud.service {
            keep(&mut self.cloud.token, &old.cloud.token);
        }
        keep(&mut self.mqtt.password, &old.mqtt.password);
        for r in &mut self.remotes {
            if let Some(o) = old.remotes.iter().find(|o| o.url.trim() == r.url.trim()) {
                keep(&mut r.token, &o.token);
            }
        }
        for c in &mut self.cameras {
            let Some(o) = old.cameras.iter().find(|o| o.id == c.id) else { continue };
            for (u, ou) in [(&mut c.url, &o.url), (&mut c.live_url, &o.live_url), (&mut c.talk_url, &o.talk_url)] {
                let known: Vec<&str> = address::passwords(ou).into_iter().map(|r| &ou[r]).collect();
                *u = address::with_passwords(u, |i, pw| if pw == PW_HOLE { known.get(i).or(known.first()).copied().unwrap_or(pw) } else { pw }.to_string());
            }
            keep(&mut c.ptz.password, &o.ptz.password);
            if c.stream_url.ends_with(&format!("/{KEY_HOLE}")) {
                c.stream_url = o.stream_url.clone();
            }
            for s in &mut c.stream_saved {
                if s.stream_url.ends_with(&format!("/{KEY_HOLE}"))
                    && let Some(os) = o.stream_saved.iter().find(|x| x.service == s.service)
                {
                    s.stream_url = os.stream_url.clone();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::NaiveDate;

    #[test]
    fn switched_to_private_counts_in_every_mode() {
        let mut c: Config = serde_json::from_str(r#"{"cameras":[{"id":"yard","name":"Yard"}]}"#).unwrap();
        assert!(c.private.is_empty() && c.mqtt.faces && c.mqtt.events.is_empty(), "an older settings file");
        assert_eq!(c.use_now(&c.cameras[0], "away"), "");
        c.private.insert("yard".into(), PrivateBy { by: "Home Assistant".into(), at: crate::clock::Local::now() });
        assert_eq!(c.use_now(&c.cameras[0], "away"), "private");
        let back: Config = serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
        assert_eq!(back.private["yard"].by, "Home Assistant");
    }

    /// The switch that was off by default is gone: an old file that says "off" doesn't keep the streams from Home Assistant.
    #[test]
    fn video_streams_are_on_whatever_an_old_file_says() {
        assert_eq!(Config::from_toml("[share]\nenabled = false\n").unwrap().0.share.port, 8554);
        assert_eq!(Config::from_toml("[share]\nenabled = true\nport = 9000\n").unwrap().0.share.port, 9000);
        assert_eq!(Config::from_toml("[share]\nport = 0\n").unwrap().0.share.port, 0);
        assert!(!Config::from_toml("[share]\nenabled = true\n").unwrap().0.share.anyone, "open only when that is asked for");
    }

    #[test]
    fn windows_notifications_start_off_but_old_files_keep_them() {
        assert!(!Config::default().notify.desktop, "a new install starts with Windows notifications off");
        let (old, _) = Config::from_toml("[notify]\nenabled = false\n").unwrap();
        assert!(old.notify.desktop, "a file from before the switch's default changed keeps them on");
        let (off, _) = Config::from_toml("[notify]\ndesktop = false\n").unwrap();
        assert!(!off.notify.desktop);
        let saved = toml::to_string(&Config::default()).unwrap();
        assert!(!Config::from_toml(&saved).unwrap().0.notify.desktop, "a new install's saved file stays off");
    }

    #[test]
    fn https_is_always_on() {
        let (off, _) = Config::from_toml("[server]\nlisten = \"0.0.0.0:8080\"\nhttps_port = 0\n").unwrap();
        assert_eq!(off.server.https_port, 8443, "turned off in an older file: on, at the usual port");
        let (same, _) = Config::from_toml("[server]\nlisten = \"0.0.0.0:8443\"\nhttps_port = 8443\n").unwrap();
        assert_eq!(same.server.https_port, 8444, "never the plain port");
        let (own, _) = Config::from_toml("[server]\nhttps_port = 9443\n").unwrap();
        assert_eq!(own.server.https_port, 9443, "a port of one's own stays");
        let mut c = Config::default();
        c.server.https_port = 0;
        assert!(c.validate().is_err(), "can't be turned off");
        c.server.https_port = 8080;
        assert!(c.validate().is_err(), "can't share the plain port");
    }

    #[test]
    fn what_is_backed_up_is_carried_over() {
        let from = |t: &str| Config::from_toml(&format!("[storage]\ndir = \"rec\"\n[cloud]\n{t}")).unwrap().0.cloud;
        for (upload, what) in [("ai", &["ai"][..]), ("events", &["ai", "motion"]), ("all", BACKUP_WHAT)] {
            let c = from(&format!("enabled = true\nremote = \"gdrive:NVR\"\nupload = \"{upload}\"\n"));
            assert_eq!((&c.what[..], c.older), (&what.iter().map(|w| w.to_string()).collect::<Vec<_>>()[..], true), "{upload}: it goes on with everything there is");
            assert_eq!((c.quality.clone(), c.kinds.len() + c.cameras.len(), c.since), (vec!["hd".to_string()], 0, None));
        }
        let off = from("enabled = false\nupload = \"ai\"\n");
        assert_eq!((off.what, off.older), (vec!["ai".to_string()], false), "turned on later, it starts then");
        // A new one, and one that has chosen already.
        assert_eq!(Config::default().cloud.what, ["ai", "motion"]);
        let c = from("enabled = true\nremote = \"gdrive:NVR\"\nwhat = [\"motion\"]\nquality = [\"sd\"]\nupload = \"all\"\n");
        assert_eq!((c.what, c.quality, c.older), (vec!["motion".to_string()], vec!["sd".to_string()], false));
        // As the page sends them: only what is known, and what an older version makes of it.
        let mut c = CloudConfig {
            what: vec!["x".into(), "motion".into(), "ai".into(), "ai".into()],
            kinds: vec!["bird".into()],
            quality: vec!["sd".into(), "4k".into(), "hd".into()],
            ..Default::default()
        };
        c.tidy();
        assert_eq!((c.what.join(" "), c.kinds.len(), c.quality.join(" "), c.upload), ("ai motion".into(), 0, "hd sd".into(), "events".into()));
    }

    #[test]
    fn the_backup_can_be_turned_on_with_every_kind_of_destination() {
        let on = |service: &str, remote: &str| {
            let mut c = Config::default();
            (c.cloud.enabled, c.cloud.service, c.cloud.remote) = (true, service.into(), remote.into());
            c.validate().map_err(|e| e.to_string())
        };
        // A connected account has no folder to give (1.0.56 asked for one: "enter an rclone destination").
        for service in ["google", "onedrive"] {
            assert_eq!(on(service, ""), Ok(()), "{service}");
            assert_eq!(on(service, "D:\\Backup"), Ok(()), "{service}, with the folder used before still in the settings");
        }
        for remote in ["D:\\Backup", "\\\\NAS\\cameras", "ftp://nas.local/Cameras", "gdrive:NVR"] {
            assert_eq!(on("", remote), Ok(()), "{remote}");
        }
        assert_eq!(on("", " "), Err("Backup: choose where to back up to first".into()));
    }

    #[test]
    fn the_removed_time_lapse_choices_move_to_the_nearest_one() {
        let (old, _) = Config::from_toml("[storage]\ndir = \"rec\"\ntimelapse_seconds = 2\ntimelapse_width = 512\n").unwrap();
        assert_eq!((old.storage.timelapse_seconds, old.storage.timelapse_width), (5, 384), "every 2 s → 5 s, 512 wide → High");
        let (kept, _) = Config::from_toml("[storage]\ndir = \"rec\"\ntimelapse_seconds = 30\ntimelapse_width = 256\n").unwrap();
        assert_eq!((kept.storage.timelapse_seconds, kept.storage.timelapse_width), (30, 256), "choices still offered stay");
        let mut c = Config::default();
        c.storage.timelapse_width = 512;
        assert!(c.validate().is_err(), "512 can't be chosen any more");
        c.storage.timelapse_width = 384;
        c.storage.timelapse_seconds = 2;
        assert!(c.validate().is_err(), "nor every 2 seconds");
    }

    #[test]
    fn the_notification_table_starts_from_the_old_choices() {
        let mut cfg = Config::default();
        for id in ["front", "back", "side"] {
            cfg.cameras.push(CameraConfig { id: id.into(), url: "rtsp://x".into(), ..Default::default() });
        }
        cfg.notify.objects = vec!["person".into(), "package".into()];
        cfg.notify.cameras = vec!["front".into(), "back".into()];
        cfg.notify.desktop_own = true;
        cfg.notify.desktop_kinds.insert("side".into(), vec!["vehicle".into()]);
        assert!(cfg.migrate());
        let r = &cfg.notify.per_camera;
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(r["front"].phone, s(&["person", "sound", "known"]), "parcels stay on the Parcels page");
        assert_eq!(r["front"].email, r["front"].phone);
        assert!(r["front"].windows.is_empty(), "Windows had its own table without this camera");
        assert!(r["side"].phone.is_empty() && r["side"].email.is_empty(), "not a chosen camera");
        assert_eq!(r["side"].windows, s(&["vehicle"]));
        assert!(!cfg.notify.camera_told("nowhere") && cfg.notify.camera_told("side"));
        // Once there, the table is what counts, and isn't filled again.
        let before = cfg.notify.per_camera.clone();
        cfg.migrate();
        assert_eq!(cfg.notify.per_camera, before);
        // The Doorbell column is gone (1.0.19).
        cfg.notify.per_camera.get_mut("front").unwrap().email.push("doorbell".into());
        assert!(cfg.migrate() && !cfg.notify.per_camera["front"].email.iter().any(|k| k == "doorbell"));
        cfg.notify.per_camera.get_mut("front").unwrap().phone.push("bicycle".into());
        cfg.notify.objects.push("bicycle".into());
        assert!(cfg.migrate() && !cfg.notify.per_camera["front"].phone.iter().any(|k| k == "bicycle") && !cfg.notify.objects.iter().any(|k| k == "bicycle"));
        // The AI badge moves to the top once; chosen again later, it stays.
        let mut m = Config { settings_version: 0, ..cfg.clone() };
        m.cameras[0].osd.detections_corner = "bl".into();
        m.migrate();
        assert_eq!((m.cameras[0].osd.detections_corner.as_str(), m.settings_version), ("tc", 3));
        // Still pictures at the camera's own rate: GAZE's old values follow, a chosen one stays, also when it is 5 later.
        let mut l = Config { settings_version: 2, ..cfg.clone() };
        (l.live.fps, l.live.hd_fps) = (5, 20);
        assert!(l.migrate());
        assert_eq!((l.live.fps, l.live.hd_fps), (0, 20));
        // Going back to the version before must work: it takes 1 to 30 only.
        let file = toml::to_string(&l.live).unwrap();
        assert!(!file.contains("\nfps") && !file.starts_with("fps") && file.contains("hd_fps = 20"), "{file}");
        assert_eq!(toml::from_str::<LiveConfig>(&file).unwrap(), l.live);
        l.live.fps = 5;
        l.migrate();
        assert_eq!(l.live.fps, 5);
        let mut m2 = Config { settings_version: 1, ..cfg.clone() };
        m2.display.osd.detections_corner = "tl".into();
        m2.migrate();
        assert_eq!(m2.display.osd.detections_corner, "tc");
        m.cameras[0].osd.detections_corner = "bl".into();
        m.migrate();
        assert_eq!(m.cameras[0].osd.detections_corner, "bl");
        // A camera added later follows the old choices until the page saves a row.
        assert_eq!(cfg.notify.kinds_for("new", Channel::Phone), Vec::<String>::new(), "cameras were chosen: not this one");
    }

    /// A settings file from a Linux or macOS GAZE (1.0.53 or older) still
    /// loads: its graphics card choices become ones Windows has, and the
    /// removed AI choices are dropped on the next save.
    #[test]
    fn linux_and_macos_settings_load_on_windows() {
        let old = "[hardware]\nhwaccel = \"vaapi\"\nencoder = \"h264_videotoolbox\"\ndevice = \"/dev/dri/renderD128\"\n\n[ai]\ndevice = \"gpu\"\naccelerator = \"openvino\"\nopenvino_device = \"GPU\"\n";
        let (cfg, migrated) = Config::from_toml(old).expect("loads");
        assert!(migrated);
        assert_eq!((cfg.hardware.hwaccel.as_str(), cfg.hardware.encoder.as_str()), ("none", "auto"));
        assert_eq!(cfg.ai.device, "gpu", "the choice of graphics card or processor stays");
        let saved = toml::to_string(&cfg).unwrap();
        assert!(!saved.contains("openvino") && !saved.contains("accelerator") && !saved.contains("renderD128"), "{saved}");
        // Windows' own choices are kept as they are.
        let (w, _) = Config::from_toml("[hardware]\nhwaccel = \"d3d11va\"\nencoder = \"h264_amf\"\n").unwrap();
        assert_eq!((w.hardware.hwaccel.as_str(), w.hardware.encoder.as_str()), ("d3d11va", "h264_amf"));
    }

    fn at(day: u32, h: u32, m: u32) -> NaiveDateTime {
        // 2026-11-02 is a Monday.
        NaiveDate::from_ymd_opt(2026, 11, day).unwrap().and_hms_opt(h, m, 0).unwrap()
    }

    #[test]
    fn what_the_page_does_not_send_stays_as_it_is() {
        let mut saved = CameraConfig { id: "a".into(), name: "Gate".into(), archive_mode: "custom".into(), archive_after_hours: 77, ..Default::default() };
        saved.detect.package_left_seconds = 44;
        saved.detect.min_contrast = 31;
        saved.privacy = vec![[0.1, 0.1, 0.25, 0.25], [0.5, 0.5, 0.1, 0.1]];
        saved.remote = Some(RemoteSource { server: "https://cabin:8443".into(), camera: "gate".into() });
        assert_eq!(saved.with(serde_json::json!({})).unwrap(), saved);
        let sent = serde_json::json!({ "name": "Drive", "retention_days": 9, "privacy": [[0.2, 0.2, 0.3, 0.3]], "detect": { "min_contrast": 20, "objects": [] }, "ptz": { "roam": true }, "of_a_newer_page": 1 });
        let mut wanted = CameraConfig { name: "Drive".into(), retention_days: 9, privacy: vec![[0.2, 0.2, 0.3, 0.3]], ..saved.clone() };
        wanted.detect.min_contrast = 20;
        wanted.detect.objects.clear();
        wanted.ptz.roam = Some(true);
        assert_eq!(saved.with(sent).unwrap(), wanted);
        assert!(saved.with(serde_json::json!({ "retention_days": "nine" })).is_err());
    }

    #[test]
    fn copying_parts_leaves_the_camera_itself_alone() {
        let mut from = CameraConfig { id: "a".into(), url: "rtsp://a/".into(), record_mode: RecordMode::Continuous, retention_days: 9, ..Default::default() };
        from.detect.min_contrast = 33;
        from.detect.mask = "painted".into();
        from.detect.objects = vec!["cat".into()];
        from.storage_dir = "D:/a".into();
        let mut to = CameraConfig { id: "b".into(), url: "rtsp://b/".into(), ..Default::default() };
        to.detect.mask = "mine".into();
        let before = to.clone();
        to.copy_parts_from(&from, &["motion".into(), "recording".into(), "nonsense".into()]);
        assert_eq!(to.detect.min_contrast, 33);
        assert_eq!(to.retention_days, 9);
        assert_eq!(to.record_mode, RecordMode::Continuous);
        // Not asked for, or never copied:
        assert_eq!(to.detect.objects, before.detect.objects);
        assert_eq!(to.detect.mask, "mine");
        assert_eq!((to.id.as_str(), to.url.as_str(), to.storage_dir.as_str()), ("b", "rtsp://b/", ""));
    }

    #[test]
    fn a_sub_stream_mode_that_would_record_hd_says_why() {
        let mut c = CameraConfig { url: "rtsp://10.0.0.5/main".into(), live_url: String::new(), record_mode: RecordMode::SubPlusEvents, ..Default::default() };
        assert!(c.sub_recording_problem((None, None)).unwrap().contains("No sub-stream address"));
        c.live_url = " rtsp://10.0.0.5/main ".into();
        assert!(c.sub_recording_problem((None, None)).unwrap().contains("same as the main"));
        c.live_url = "rtsp://10.0.0.5/sub".into();
        assert_eq!(c.sub_recording_problem((None, None)), None, "sizes not known yet");
        assert_eq!(c.sub_recording_problem((Some(1080), Some(360))), None, "a real sub-stream");
        assert!(c.sub_recording_problem((Some(1080), Some(1080))).unwrap().contains("1080p"));
        // HD modes record HD on purpose.
        c.record_mode = RecordMode::ContinuousPlusEvents;
        c.live_url.clear();
        assert_eq!(c.sub_recording_problem((None, None)), None);
    }

    #[test]
    fn motion_masks() {
        assert!(decode_mask("").is_none());
        let old: String = (0..576).map(|i| if i % 32 < 16 { '1' } else { '0' }).collect();
        let m = decode_mask(&old).unwrap();
        assert_eq!(m.len(), MASK_W * MASK_H);
        assert!(m[0] && m[79] && !m[80] && m[MASK_W * 89]);
        let m = decode_mask("160x90:10,5,14385").unwrap();
        assert!(!m[9] && m[10] && m[14] && !m[15]);
        assert!(decode_mask("160x90:10,5").is_none());
        assert!(decode_mask("160x90:99999").is_none());
        assert!(decode_mask("hello").is_none());
    }

    #[test]
    fn backup_secrets_out_and_back() {
        let mut c = Config::default();
        let mut cam = CameraConfig { id: "front".into(), ..Default::default() };
        cam.url = "rtsp://admin:s3cr:et@10.0.0.5:554/Streaming/101".into();
        cam.live_url = "rtsp://10.0.0.5/sub".into();
        cam.talk_url = "rtsp://admin:s3cr%20@10.0.0.5/user=admin_password=s3cret_channel=1_stream=0.sdp".into();
        cam.stream_url = "rtmp://a.rtmp.youtube.com/live2/abcd-efgh".into();
        cam.stream_saved = vec![SavedStream { service: "twitch".into(), stream_url: "rtmp://live.twitch.tv/app/live_tw1tch".into() }];
        cam.ptz.password = "p".into();
        c.cameras.push(cam);
        c.mqtt.password = "m".into();
        let old = c.clone();
        let mut b = c.clone();
        b.remove_secrets();
        let text = b.to_toml().unwrap();
        for s in ["s3cr", "abcd-efgh", "tw1tch", "\"m\"", "\"p\""] {
            assert!(!text.contains(s), "{s} left in the backup");
        }
        assert_eq!(b.cameras[0].url, "rtsp://admin:PASSWORD@10.0.0.5:554/Streaming/101");
        assert_eq!(b.cameras[0].live_url, "rtsp://10.0.0.5/sub");
        assert_eq!(b.cameras[0].talk_url, "rtsp://admin:PASSWORD@10.0.0.5/user=admin_password=PASSWORD_channel=1_stream=0.sdp", "also a password in the path");
        b.keep_secrets_from(&old);
        assert_eq!(b.cameras[0].url, old.cameras[0].url);
        assert_eq!(b.cameras[0].talk_url, old.cameras[0].talk_url);
        assert_eq!(b.cameras[0].stream_url, old.cameras[0].stream_url);
        assert_eq!(b.cameras[0].stream_saved, old.cameras[0].stream_saved);
        assert_eq!(b.cameras[0].ptz.password, "p");
        assert_eq!(b.mqtt.password, "m");
    }

    #[test]
    fn default_config_roundtrips() {
        let mut cfg = Config::default();
        cfg.cameras.push(CameraConfig { id: "a".into(), url: "rtsp://x".into(), ..Default::default() });
        cfg.dashboard.tiles.push(Tile { camera: "a".into(), x: 0, y: 0, w: 6, h: 4 });
        // (A camera without a row of the notification table gets one on load.)
        cfg.migrate();
        cfg.validate().unwrap();
        let (back, migrated) = Config::from_toml(&cfg.to_toml().unwrap()).unwrap();
        assert!(!migrated);
        assert_eq!(back, cfg);
    }

    #[test]
    fn other_ai_providers_become_builtin() {
        let (c, changed) = Config::from_toml("[ai]\nprovider = \"gemini\"\napi_key = \"x\"\n").unwrap();
        assert!(changed);
        assert_eq!(c.ai.provider, "builtin");
    }

    #[test]
    fn safe_mode_keeps_the_broken_file() {
        let text = "[server]\nname = \"Home\"\nlisten = \"127.0.0.1:8096\"\nthis is broken = = 3\nhttps_port = 9443\n";
        assert!(Config::from_toml(text).is_err());
        let r = Config::rescue(text);
        assert_eq!(r.server.listen, "127.0.0.1:8096");
        assert_eq!(r.server.https_port, 9443);
        let dir = std::env::temp_dir().join(format!("nvr-safe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("nvr.toml");
        std::fs::write(&path, text).unwrap();
        Config::set_safe_mode("broken".into());
        r.save(&path).unwrap();
        *SAFE_MODE.locked() = None;
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        assert!(!path.with_extension("toml.good").exists(), "a broken file is never the good copy");
        // Out of safe mode a save replaces the file whole and keeps it as
        // the good copy (what safe mode records with), both private.
        r.save(&path).unwrap();
        let saved = std::fs::read(&path).unwrap();
        assert!(Config::from_toml(std::str::from_utf8(&saved).unwrap()).is_ok());
        assert_eq!(std::fs::read(path.with_extension("toml.good")).unwrap(), saved);
        assert!(!path.with_extension("toml.tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn retired_scheduled_mode_still_loads_and_records() {
        let mut cfg = Config::default();
        cfg.cameras.push(CameraConfig { id: "a".into(), url: "rtsp://10.0.0.5/main".into(), record_mode: RecordMode::ContinuousSub, ..Default::default() });
        let text = toml::to_string(&cfg).unwrap().replace("\"continuous_sub\"", "\"scheduled\"");
        assert!(text.contains("\"scheduled\""));
        let (c, _) = Config::from_toml(&text).expect("loads");
        assert_eq!(c.cameras[0].record_mode, RecordMode::Continuous);
        // Other retired settings are simply ignored.
        let text = text.replace("[display]", "[display]\nfullscreen_corners = [\"tl\"]").replace("[tts]", "[tts]\nphrases_version = 2");
        assert!(text.contains("fullscreen_corners") && text.contains("phrases_version"));
        assert!(Config::from_toml(&text).is_ok());
    }

    #[test]
    fn new_install_has_the_ready_phrases_and_a_minute_of_siren() {
        let d = TtsConfig::default();
        assert_eq!((d.siren_seconds, d.phrases.len()), (60, 8));
    }

    #[test]
    fn older_cameras_get_a_folder_named_after_them() {
        let base = std::env::temp_dir().join(format!("gaze-folders-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("cam-1")).unwrap();
        std::fs::write(base.join("cam-1").join("a.mp4"), b"x").unwrap();
        let toml = format!(
            "[storage]\ndir = {:?}\n[[cameras]]\nid = \"cam-1\"\nname = \"Front Door\"\nurl = \"rtsp://x\"\n[[cameras]]\nid = \"cam-2\"\nname = \"Garage\"\nurl = \"rtsp://y\"\n",
            base.display().to_string()
        );
        // Reading settings (a backup, a file being checked) leaves the folders alone.
        let (mut cfg, _) = Config::from_toml(&toml).unwrap();
        assert!(base.join("cam-1").join("a.mp4").exists() && !base.join("Front Door").exists());
        // At the start it gets its name, once.
        assert!(cfg.name_folders());
        assert!(base.join("Front Door").join("a.mp4").exists() && !base.join("cam-1").exists());
        assert_eq!(cfg.camera_dir(&cfg.cameras[0]), base.join("Front Door"));
        // Nothing recorded yet: the name is all there is.
        assert_eq!(cfg.cameras[1].folder, "Garage");
        assert!(!cfg.name_folders());
        // The name is taken (on Windows also by the same folder in other letters): the folder stays, and so does the camera's use of it.
        for d in ["cam-1", "Garden"] {
            std::fs::create_dir_all(base.join(d)).unwrap();
        }
        cfg.cameras[0].folder = String::new();
        cfg.cameras[0].name = "Garden".into();
        assert!(cfg.name_folders());
        assert_eq!(cfg.cameras[0].folder, "cam-1");
        assert!(base.join("cam-1").exists());
        // The drive isn't there: nothing is decided.
        cfg.storage.dir = base.join("not-there");
        cfg.cameras[0].folder = String::new();
        assert!(!cfg.name_folders() && cfg.cameras[0].folder.is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn only_streaming_addresses_are_cameras() {
        for ok in ["rtsp://admin:x@10.0.0.5:554/s1", "RTSPS://cam/s", "http://cam/mjpeg", "rtmp://cam/live/1", "srt://cam:9000", ""] {
            assert!(stream_url_ok(ok), "{ok}");
        }
        for bad in [
            "file:///etc/passwd",
            "exec:touch /tmp/x",
            "pipe:0",
            "concat:a|b",
            "lavfi://x",
            "ffmpeg:rtsp://a#video=h264",
            "/etc/passwd",
            "rtsp://",
            "rtsp://a#exec=ls",
            "rtsp://a\nb",
            "javascript:alert(1)",
        ] {
            assert!(!stream_url_ok(bad), "{bad}");
        }
        let mut c = CameraConfig { url: "rtsp://10.0.0.5/s".into(), ..Default::default() };
        assert!(c.check_urls().is_ok());
        c.live_url = "exec:evil".into();
        assert!(c.check_urls().is_err());
        // A Tapo speaker is a talk address only (saving it said "must be a streaming address").
        c.live_url.clear();
        c.talk_url = "tapo://admin:secret@192.168.5.158".into();
        assert!(c.check_urls().is_ok());
        for bad in ["tapo://", "tapo://a\nb", "tapo://a b"] {
            c.talk_url = bad.into();
            assert!(c.check_urls().is_err(), "{bad}");
        }
        c.talk_url.clear();
        c.url = "tapo://admin:secret@192.168.5.158".into();
        assert!(c.check_urls().is_err());
        // A camera brought in from another GAZE. (Saving it said the same.)
        let of_a_gaze = "gazes://gaze:a%2Bb@cabin.ts.net:8443/front-door?q=main";
        c.url = of_a_gaze.into();
        c.live_url = of_a_gaze.replace("main", "sub");
        assert!(c.check_urls().is_ok());
        assert!(!stream_url_ok(of_a_gaze), "never for go2rtc");
        for bad in
            ["gaze://cabin", "gaze://gaze:x@/front", "gaze://gaze:x@cabin/", "gaze://gaze:x@cabin/..", "gaze://gaze:x%0d%0aCookie:1@cabin/front", "gaze://gaze:x@cab\nin/front"]
        {
            assert!(!camera_url_ok(bad), "{bad}");
        }
    }

    #[test]
    fn unique_ids() {
        let mut cfg = Config::default();
        cfg.cameras.push(CameraConfig { id: "front-door".into(), ..Default::default() });
        assert_eq!(cfg.new_camera_id("Front Door!"), "front-door-2");
        assert_eq!(slug("  %% "), "camera");
    }

    #[test]
    fn no_two_cameras_have_one_name() {
        let mut cfg = Config::default();
        for (id, name) in [("a", "Front Door"), ("b", "Garden"), ("c", "Garden 2"), ("d", "Кухня")] {
            cfg.cameras.push(CameraConfig { id: id.into(), name: name.into(), ..Default::default() });
        }
        let called = |n: &str, id: &str| cfg.camera_called(n, id).map(|c| c.id.clone());
        assert_eq!(called(" front  door ", ""), Some("a".into()));
        assert_eq!(called("КУХНЯ", ""), Some("d".into()));
        assert_eq!(called("Front Door", "a"), None, "its own name");
        assert_eq!((called("Front Door 2", ""), called("", "")), (None, None));
        assert_eq!((cfg.free_camera_name("Garden"), cfg.free_camera_name("Shed")), ("Garden 3".into(), "Shed".into()));
    }

    #[test]
    fn schedule_windows() {
        let s = Schedule { days: vec![0], start: "18:00".into(), end: "07:00".into() };
        assert!(s.is_active(at(2, 19, 0)));
        assert!(s.is_active(at(3, 6, 59)));
        assert!(!s.is_active(at(3, 7, 0)));
        assert!(!s.is_active(at(3, 19, 0)));
        let day = Schedule { days: vec![5, 6], start: "09:00".into(), end: "17:00".into() };
        assert!(day.is_active(at(7, 12, 0)));
        assert!(!day.is_active(at(6, 12, 0)));
        let all = Schedule { days: vec![1], start: "00:00".into(), end: "00:00".into() };
        assert!(all.is_active(at(3, 23, 59)));
    }

    #[test]
    fn camera_validation() {
        let mut c = CameraConfig { id: "a".into(), url: "rtsp://x".into(), ..Default::default() };
        c.validate().unwrap();
        c.record_mode = RecordMode::Events;
        c.detect.motion = false;
        assert!(c.validate().is_err());
        c.detect.motion = true;
        c.segment_seconds = 1;
        c.validate().unwrap();
        c.segment_seconds = MAX_SEGMENT_SECONDS + 1;
        assert!(c.validate().is_err());
        c.segment_seconds = MAX_SEGMENT_SECONDS;
        c.validate().unwrap();
    }

    #[test]
    fn encoder_resolution() {
        let mut hw = HardwareConfig::default();
        assert!(!hw.uses_gpu());
        hw.hwaccel = "cuda".into();
        assert_eq!(hw.resolved_encoder(), "h264_nvenc");
        hw.encoder = "libx264".into();
        assert_eq!(hw.resolved_encoder(), "libx264");
    }

    #[test]
    fn ignore_pets_and_pet_alerts_exclude_each_other() {
        let mut c = CameraConfig { id: "yard".into(), name: "Yard".into(), url: "rtsp://x".into(), ..Default::default() };
        c.detect.ignore_pets = true;
        c.detect.objects = vec!["person".into(), "vehicle".into()];
        assert!(c.validate().is_ok());
        c.detect.objects.push("dog".into());
        assert!(c.validate().unwrap_err().to_string().contains("Ignore pets"));
        c.detect.objects.pop();
        c.ptz.follow = true;
        c.ptz.follow_objects = vec!["cat".into()];
        assert!(c.validate().is_err());
        c.ptz.follow = false;
        assert!(c.validate().is_ok());
        // Old settings files (without the setting) load with it off.
        let d: DetectConfig = toml::from_str("motion = true").unwrap();
        assert!(!d.ignore_pets);
    }
}
