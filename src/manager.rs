//! Owns the configuration and the running cameras. Changes made from the
//! web UI go through here: they are validated, saved to disk, and applied by
//! restarting only what is affected.

use crate::ai::AiHandle;
use crate::buffer::{self, EventBuffer};
use crate::clock::{DateTime, Local};
use crate::config::{AiConfig, CameraConfig, CloudConfig, Config, DashboardConfig, DisplayConfig, HardwareConfig, LiveConfig, StorageConfig};
use crate::detect::Detector;
use crate::events::{Event, EventStore};
use crate::live::{Live, Quality};
use crate::recorder::{RecSpec, Recorder};
use crate::relay::Relay;
use crate::storage::{self, CameraUsage};
use crate::sync::{MutexExt, RwLockExt};
use crate::sysmon::Monitor;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::info;

/// Settings shared by all cameras. Changing any of them restarts the cameras.
#[derive(Debug, Clone, PartialEq)]
pub struct RuntimeEnv {
    pub ffmpeg_path: String,
    pub segment_seconds: u64,
    pub hardware: HardwareConfig,
    pub storage_dir: PathBuf,
}

impl RuntimeEnv {
    fn from(cfg: &Config) -> Self {
        Self { ffmpeg_path: cfg.server.ffmpeg_path.clone(), segment_seconds: cfg.storage.segment_seconds, hardware: cfg.hardware.clone(), storage_dir: cfg.storage.dir.clone() }
    }
}

pub struct CameraRuntime {
    pub cfg: CameraConfig,
    pub dir: PathBuf,
    /// 24/7 recording (main or sub-stream), if the mode has one.
    pub recorder: Option<Arc<Recorder>>,
    /// Full-quality pre-event buffer recorder, in event-clip modes.
    pub buffer_recorder: Option<Arc<Recorder>>,
    /// Light sub-stream copy for the timeline (HD 24/7 cameras).
    pub timeline_recorder: Option<Arc<Recorder>>,
    pub detector: Mutex<Option<Arc<Detector>>>,
    pub live_sub: Arc<Live>,
    pub live_main: Arc<Live>,
    pub events: Arc<EventStore>,
    /// Shared camera connections (the same one twice when there is no sub-stream).
    pub relay_main: Arc<Relay>,
    pub relay_sub: Arc<Relay>,
    /// Live video for browsers (fragmented MP4), one per stream, shared by
    /// every viewer; runs only while someone watches.
    pub mux_main: Arc<crate::livemux::LiveMux>,
    pub mux_sub: Arc<crate::livemux::LiveMux>,
    cancel: CancellationToken,
    tasks: Mutex<Vec<JoinHandle<()>>>,
    /// What the mode (Home / Away / Night) has it do: `CameraConfig::mode_use`.
    pub mode_use: String,
}

/// One of a camera's jobs, started again if a fault stops it.
fn kept<F: Future<Output = ()> + Send + 'static>(camera: &str, what: &str, start: impl FnMut() -> F + Send + 'static) -> JoinHandle<()> {
    let name = format!("[{camera}] {what}");
    tokio::spawn(async move { crate::sync::keep_running(&name, start).await })
}

impl CameraRuntime {
    fn start(cfg: CameraConfig, dir: PathBuf, env: Arc<RuntimeEnv>, live: LiveConfig, ai: Arc<AiHandle>, events: Arc<EventStore>, mode_use: &str) -> Arc<Self> {
        let cancel = CancellationToken::new();
        // Private: its connections are ended before they begin, so nothing can ask the camera for a picture or sound.
        if mode_use == "private" {
            cancel.cancel();
        }
        let mut tasks = Vec::new();
        let segment = cfg.segment_seconds(env.segment_seconds);

        // One connection per camera stream, shared by everything below.
        let relay_main = Relay::new(&cfg.name, (&cfg.id, false), "main stream", &cfg.url, &cfg.rtsp_transport, &env.ffmpeg_path, cancel.clone(), cfg.rotate);
        let relay_sub = if cfg.has_sub() {
            Relay::new(&cfg.name, (&cfg.id, true), "sub-stream", &cfg.live_url, &cfg.rtsp_transport, &env.ffmpeg_path, cancel.clone(), cfg.rotate)
        } else {
            relay_main.clone()
        };

        // (`cfg.record_mode` stays as it is: what was recorded before is found by it.)
        let records = mode_use.is_empty();
        let recorder = cfg.record_mode.continuous_stream().filter(|_| records).map(|use_sub| {
            let spec = RecSpec {
                label: if use_sub && cfg.has_sub() { "recording (sub-stream)" } else { "recording" },
                relay: if use_sub { relay_sub.clone() } else { relay_main.clone() },
                dir: dir.clone(),
                prefix: cfg.id.clone(),
                segment_seconds: segment,
            };
            Recorder::new(cfg.clone(), spec, env.clone(), cancel.clone())
        });
        let (buffer_recorder, event_buffer) = if records && cfg.record_mode.event_clips() {
            let buf = EventBuffer::new(&dir, &cfg.name, &env.ffmpeg_path, cfg.detect.pre_seconds, events.clone());
            let spec =
                RecSpec { label: "event buffer", relay: relay_main.clone(), dir: buf.dir.clone(), prefix: buffer::PREFIX.into(), segment_seconds: buffer::BUFFER_SEGMENT_SECONDS };
            let (b, c) = (buf.clone(), cancel.clone());
            tasks.push(kept(&cfg.name, "alert clips", move || b.clone().run(c.clone())));
            (Some(Recorder::new(cfg.clone(), spec, env.clone(), cancel.clone())), Some(buf))
        } else {
            (None, None)
        };
        // HD 24/7: also record the sub-stream, for a timeline that opens and
        // scrubs instantly (small files the browser can play directly).
        let timeline_recorder = (records && cfg.timeline_copy && cfg.has_sub() && cfg.record_mode.continuous_stream() == Some(false)).then(|| {
            let mut c = cfg.clone();
            c.transcode = false;
            c.record_fps = 0;
            let spec =
                RecSpec { label: "timeline copy (sub-stream)", relay: relay_sub.clone(), dir: storage::timeline_dir(&dir), prefix: cfg.id.clone(), segment_seconds: segment };
            Recorder::new(c, spec, env.clone(), cancel.clone())
        });
        for r in recorder.iter().chain(buffer_recorder.iter()).chain(timeline_recorder.iter()) {
            let r = r.clone();
            tasks.push(kept(&cfg.name, r.label(), move || r.clone().run()));
        }

        let detector =
            (cfg.needs_detector()).then(|| Detector::new(cfg.clone(), env.clone(), ai, events.clone(), event_buffer, relay_sub.clone(), cfg.has_sub().then(|| relay_main.clone())));
        if let Some(d) = &detector {
            let (d, c) = (d.clone(), cancel.clone());
            tasks.push(kept(&cfg.name, "detection", move || d.clone().run(c.clone())));
        }

        // HD view: decodes the main stream only while someone has a camera open.
        let live_main = Live::new(cfg.clone(), env.clone(), live.clone(), Quality::Main, relay_main.clone(), None, cancel.clone());
        // Grid view: reuses the motion detector's frames when detection is on.
        let live_sub = Live::new(cfg.clone(), env.clone(), live, Quality::Sub, relay_sub.clone(), detector.clone(), cancel.clone());

        let mux_main = crate::livemux::LiveMux::new(relay_main.clone(), &env.ffmpeg_path);
        let mux_sub = if Arc::ptr_eq(&relay_sub, &relay_main) { mux_main.clone() } else { crate::livemux::LiveMux::new(relay_sub.clone(), &env.ffmpeg_path) };
        // The sub-stream's live repackager is started shortly after the camera, so the first Live page that opens finds
        // it running (kept for ten minutes, longer while it is watched). Not that of another GAZE's camera: that is
        // perhaps far away, on a slow connection.
        if !Arc::ptr_eq(&mux_sub, &mux_main) && cfg.remote.is_none() {
            let (m, c) = (mux_sub.clone(), cancel.clone());
            tokio::spawn(async move {
                tokio::select! {
                    _ = c.cancelled() => {}
                    _ = tokio::time::sleep(Duration::from_secs(15)) => m.warm(Duration::from_secs(600)),
                }
            });
        }
        Arc::new(Self {
            dir,
            recorder,
            buffer_recorder,
            timeline_recorder,
            detector: Mutex::new(detector),
            live_sub,
            live_main,
            events,
            relay_main,
            relay_sub,
            mux_main,
            mux_sub,
            cancel,
            tasks: Mutex::new(tasks),
            mode_use: mode_use.to_string(),
            cfg,
        })
    }

    /// Stop recording (finishing the current files), detection and live view.
    async fn stop(&self) {
        self.cancel.cancel();
        let tasks: Vec<_> = self.tasks.locked().drain(..).collect();
        let _ = tokio::time::timeout(Duration::from_secs(8), futures_util::future::join_all(tasks)).await;
    }

    pub fn detector(&self) -> Option<Arc<Detector>> {
        self.detector.locked().clone()
    }

    /// Is this alert still going on (its end not known yet)?
    pub fn in_progress(&self, e: &Event) -> bool {
        self.detector().is_some_and(|d| {
            let s = d.status();
            s.event_active && s.last_event == Some(e.start)
        })
    }

    /// What the camera sees now, for telling about one of these kinds that isn't in the alert's own picture (which shows what is surest: maybe
    /// the car it began with, and not the person who came later). None when it is there, or the alert is over.
    pub fn picture_now(&self, e: &Event, kind: impl Fn(&str) -> bool) -> Option<crate::imgutil::Frame> {
        let missing = !e.boxes.is_empty() && !e.boxes.iter().any(|b| kind(&b.label));
        if missing && self.in_progress(e) { self.detector()?.latest_frame() } else { None }
    }

    pub fn live(&self, q: Quality) -> Arc<Live> {
        match q {
            Quality::Sub => self.live_sub.clone(),
            Quality::Main => self.live_main.clone(),
        }
    }

    pub fn pause(&self) {
        for r in self.recorder.iter().chain(self.buffer_recorder.iter()).chain(self.timeline_recorder.iter()) {
            r.pause();
        }
    }

    pub fn resume(&self) {
        for r in self.recorder.iter().chain(self.buffer_recorder.iter()).chain(self.timeline_recorder.iter()) {
            r.resume();
        }
    }
}

/// Fields of the settings forms; `None` sections are left unchanged.
#[derive(Debug, Deserialize, Default)]
pub struct SettingsUpdate {
    pub server: Option<ServerUpdate>,
    /// Signing in: how long a sign-in lasts, and sign-out after no activity.
    pub sign_in: Option<SignInUpdate>,
    pub storage: Option<StorageConfig>,
    pub live: Option<LiveConfig>,
    pub display: Option<DisplayConfig>,
    pub hardware: Option<HardwareConfig>,
    pub ai: Option<AiConfig>,
    pub cloud: Option<CloudConfig>,
    pub notify: Option<crate::config::NotifyConfig>,
    pub summary: Option<crate::config::SummaryConfig>,
    pub longlapse: Option<Vec<crate::config::LongLapse>>,
    pub update: Option<crate::config::UpdateConfig>,
    pub streaming: Option<crate::config::StreamingConfig>,
    pub mqtt: Option<crate::config::MqttConfig>,
    pub share: Option<crate::config::ShareConfig>,
    pub webhooks: Option<Vec<crate::config::Webhook>>,
    pub tts: Option<crate::config::TtsConfig>,
    /// When the recordings folder changes, move existing recordings there.
    #[serde(default)]
    pub move_recordings: bool,
}

#[derive(Debug, Deserialize)]
pub struct SignInUpdate {
    pub remember_days: u32,
    pub idle_minutes: u32,
    #[serde(default = "five")]
    pub admin_idle_minutes: u32,
}

fn five() -> u32 {
    5
}

#[derive(Debug, Clone, Deserialize)]
pub struct ServerUpdate {
    pub name: String,
    pub listen: String,
    pub ffmpeg_path: String,
    #[serde(default)]
    pub https_port: Option<u16>,
    #[serde(default)]
    pub https_cert: Option<String>,
    #[serde(default)]
    pub https_key: Option<String>,
}

/// Disk space and how long recordings will fit.
#[derive(Debug, Clone, Serialize, Default)]
pub struct UsageReport {
    pub updated: Option<DateTime<Local>>,
    pub cameras: Vec<CameraUsageView>,
    pub locations: Vec<Location>,
    pub bytes_per_hour: f64,
    pub bytes_per_day: f64,
    pub used_bytes: u64,
    /// Space the recordings may use in total (limit, or disk space).
    pub capacity_bytes: Option<u64>,
    /// How many days of recordings fit at the current rate.
    pub days_capacity: Option<f64>,
    /// Days until the space is full, from now.
    pub days_until_full: Option<f64>,
    /// "max storage" or "disk space".
    pub limited_by: String,
    pub retention_days: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct CameraUsageView {
    pub name: String,
    #[serde(flatten)]
    pub usage: CameraUsage,
    pub bytes_per_day: f64,
    pub retention_days: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Location {
    pub path: PathBuf,
    pub cameras: Vec<String>,
    pub free_bytes: u64,
    pub total_bytes: u64,
    pub used_bytes: u64,
    pub bytes_per_day: f64,
    pub days_until_full: Option<f64>,
}

pub struct Manager {
    pub cfg_path: PathBuf,
    pub data_dir: PathBuf,
    config: RwLock<Config>,
    cameras: RwLock<Vec<Arc<CameraRuntime>>>,
    stores: Mutex<HashMap<String, Arc<EventStore>>>,
    edit: tokio::sync::Mutex<()>,
    pub started: Instant,
    /// The address actually bound at startup (listen changes need a restart).
    pub bound_listen: String,
    /// The https settings GAZE started with (changes need a restart).
    pub bound_https: (u16, String, String),
    pub ai: Arc<AiHandle>,
    /// Which alerts have been viewed.
    pub seen: crate::seen::Seen,
    /// User accounts and sign-in sessions.
    pub users: crate::users::Users,
    /// Faces and number plates.
    pub recog: Arc<crate::recog::Recog>,
    /// Known people and vehicles.
    pub known: crate::known::KnownStore,
    /// Learned states (garage door open / closed …), see states.rs.
    pub states: crate::states::StateStore,
    /// Your own kinds of things (`things.rs`).
    pub things: crate::states::StateStore,
    /// The floor plan and its settings (plan.rs), and the walks followed on it (tracks.rs).
    pub plan: crate::plan::PlanStore,
    pub tracks: crate::tracks::Store,
    /// Cameras the daily network scan found that aren't added yet.
    pub new_cameras: Mutex<Vec<crate::discover::Found>>,
    pub monitor: Arc<Monitor>,
    usage: Mutex<UsageReport>,
    /// Temporary stream previews for the camera editor: token → (url, transport).
    pub previews: Mutex<HashMap<String, (String, String, Instant)>>,
    /// ONVIF (PTZ) clients per camera, keeping discovered service addresses.
    pub onvif: Mutex<HashMap<String, Arc<crate::onvif::Onvif>>>,
    /// Somebody switched Home / Away / Night (`privacy_watch`).
    mode_changed: tokio::sync::Notify,
}

/// Alerts, notifications and recordings name a camera: two with one name couldn't be told apart.
fn name_is_free(cfg: &Config, cam: &CameraConfig) -> Result<()> {
    match cfg.camera_called(&cam.name, &cam.id) {
        Some(c) => bail!("another camera is already called \"{}\": give this one a different name", c.name),
        None => Ok(()),
    }
}

/// Work that goes on for every camera that wants it (listening for sounds, its own alerts, a live stream): begun when the
/// camera wants it, stopped when it doesn't any more (`forget` gets its id), begun again when its settings changed or when
/// it ended. After a failure (`failed` gets the seconds until the next try) it waits 5 s, then longer each time, up to
/// `longest`; 5 s again once it had worked for a while.
pub async fn each_camera<F: Future<Output = Result<()>> + Send + 'static>(
    mgr: Arc<Manager>,
    longest: u64,
    wants: impl Fn(&CameraConfig) -> bool,
    work: fn(Arc<Manager>, CameraConfig) -> F,
    failed: fn(&CameraConfig, &anyhow::Error, u64),
    forget: impl Fn(&str),
) {
    let mut tasks: HashMap<String, (CameraConfig, JoinHandle<()>)> = HashMap::new();
    loop {
        let want: Vec<CameraConfig> = mgr.config().cameras.into_iter().filter(|c| c.enabled && wants(c)).collect();
        tasks.retain(|id, (cam, task)| {
            let keep = want.contains(cam) && !task.is_finished();
            if !keep {
                task.abort();
                if !want.iter().any(|w| &w.id == id) {
                    forget(id);
                }
            }
            keep
        });
        for cam in want.into_iter().filter(|c| !tasks.contains_key(&c.id)).collect::<Vec<_>>() {
            let (m, c) = (mgr.clone(), cam.clone());
            let task = tokio::spawn(async move {
                let mut wait = 5;
                loop {
                    let began = Instant::now();
                    let Err(e) = work(m.clone(), c.clone()).await else { return };
                    if began.elapsed() > Duration::from_secs(300) {
                        wait = 5;
                    }
                    failed(&c, &e, wait);
                    tokio::time::sleep(Duration::from_secs(wait)).await;
                    wait = (wait * 2).min(longest);
                }
            });
            tasks.insert(cam.id.clone(), (cam, task));
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

impl Manager {
    /// The object detector loads again if it now belongs elsewhere (on the graphics card, or on the processor).
    pub fn move_models(&self) {
        if self.ai.get().misplaced() {
            self.ai.replace(self.config().ai, &self.data_dir);
        }
    }

    pub fn new(cfg_path: PathBuf, data_dir: PathBuf, config: Config) -> Arc<Self> {
        crate::infer::set_use_gpu(config.ai.device != "cpu");
        crate::tracks::set_tuning(crate::plan::PlanStore::open(&data_dir).tuning());
        crate::picturelog::configure(&config.storage);
        crate::remote::configure(&config.remotes);
        crate::users::set_sign_in_policy(config.server.remember_days, config.server.idle_minutes, config.server.admin_idle_minutes);
        let _ = std::fs::create_dir_all(data_dir.join("tmp"));
        let ai = Arc::new(AiHandle::new(config.ai.clone(), &data_dir));
        let data_dir_c = data_dir.clone();
        let m = Arc::new(Self {
            cfg_path,
            bound_listen: config.server.listen.clone(),
            bound_https: (config.server.https_port, config.server.https_cert.clone(), config.server.https_key.clone()),
            monitor: Arc::new(Monitor::new(&data_dir)),
            data_dir,
            config: RwLock::new(config.clone()),
            cameras: RwLock::new(Vec::new()),
            stores: Mutex::new(HashMap::new()),
            edit: tokio::sync::Mutex::new(()),
            started: Instant::now(),
            ai,
            seen: crate::seen::Seen::open(&data_dir_c),
            new_cameras: Mutex::new(Vec::new()),
            recog: crate::recog::Recog::new(&data_dir_c),
            known: crate::known::KnownStore::open(&data_dir_c),
            states: crate::states::StateStore::open(&data_dir_c, "states"),
            things: crate::states::StateStore::open(&data_dir_c, "things"),
            plan: crate::plan::PlanStore::open(&data_dir_c),
            tracks: crate::tracks::Store::open(&data_dir_c),
            users: {
                let u = crate::users::Users::open(&data_dir_c);
                u.migrate_legacy(&config.server.username, &config.server.password);
                u
            },
            usage: Mutex::new(UsageReport::default()),
            previews: Mutex::new(HashMap::new()),
            onvif: Mutex::new(HashMap::new()),
            mode_changed: Default::default(),
        });
        let cams: Vec<_> = config.cameras.iter().map(|c| m.start_camera(c)).collect();
        *m.cameras.writer() = cams;
        m
    }

    fn store(&self, cam: &CameraConfig, dir: &std::path::Path) -> Arc<EventStore> {
        let mut stores = self.stores.locked();
        match stores.get(&cam.id) {
            Some(s) if s.dir() == dir.join("events") => s.clone(),
            _ => {
                let s = Arc::new(EventStore::open(dir));
                stores.insert(cam.id.clone(), s.clone());
                s
            }
        }
    }

    fn start_camera(&self, cam: &CameraConfig) -> Arc<CameraRuntime> {
        let cfg = self.config();
        let dir = cfg.camera_dir(cam);
        let _ = std::fs::create_dir_all(&dir);
        let store = self.store(cam, &dir);
        // An imported camera: the other server records and detects; here
        // it's only watched live (its footage is read from there).
        let mut cam = cam.clone();
        // Privacy areas only in the modes chosen for them (Home / Away / Night).
        let mode = cfg.mode_now().to_string();
        if !cam.privacy_on_in(&mode) {
            cam.privacy.clear();
        }
        if cam.remote.is_some() {
            cam.record_mode = crate::config::RecordMode::Off;
            cam.detect.motion = false;
            cam.detect.ai = false;
            cam.sound.enabled = false;
            cam.onvif_events = false;
        }
        let does = cfg.use_now(&cam, &mode).to_string();
        cam.enabled &= does != "private";
        CameraRuntime::start(cam, dir, Arc::new(RuntimeEnv::from(&cfg)), cfg.live.clone(), self.ai.clone(), store, &does)
    }

    pub fn config(&self) -> Config {
        self.config.reader().clone()
    }

    pub fn cameras(&self) -> Vec<Arc<CameraRuntime>> {
        self.cameras.reader().clone()
    }

    pub fn camera(&self, id: &str) -> Option<Arc<CameraRuntime>> {
        self.cameras.reader().iter().find(|c| c.cfg.id == id).cloned()
    }

    pub fn event_stores(&self) -> HashMap<String, Arc<EventStore>> {
        self.stores.locked().clone()
    }

    /// Use the ffmpeg at `path` (saved in the settings).
    pub fn set_ffmpeg_path(&self, path: &str) -> Result<()> {
        let mut cfg = self.config();
        cfg.server.ffmpeg_path = path.to_string();
        self.commit(cfg)
    }

    /// Change the backup settings from the server's side (Connect / Disconnect
    /// a cloud account, a renewed sign-in), between page saves.
    pub async fn edit_cloud(&self, f: impl FnOnce(&mut CloudConfig)) -> Result<()> {
        let _g = self.edit.lock().await;
        let mut cfg = self.config();
        f(&mut cfg.cloud);
        self.commit(cfg)
    }

    /// Validate and persist a new config, then make it current.
    fn commit(&self, mut new: Config) -> Result<()> {
        if Config::safe_mode().is_some() {
            anyhow::bail!("GAZE is in safe mode because the settings file can't be read — fix it first (the banner at the top of the page)");
        }
        new.validate()?;
        crate::removed::drop_used(&mut new);
        crate::backup::begin(&self.config.reader().cloud, &mut new.cloud);
        new.save(&self.cfg_path)?;
        crate::picturelog::configure(&new.storage);
        crate::remote::configure(&new.remotes);
        let old = std::mem::replace(&mut *self.config.writer(), new.clone());
        crate::backup::saved(&old.cloud, &new.cloud);
        let changes = crate::computer::changes(&old, &new);
        if let Some(first) = changes.first() {
            let more = if changes.len() > 1 { format!(" (and {} more)", changes.len() - 1) } else { String::new() };
            info!(detail = changes.join("\n"), "settings changed: {first}{more}");
        }
        Ok(())
    }

    pub async fn add_camera(&self, mut cam: CameraConfig) -> Result<CameraConfig> {
        let _g = self.edit.lock().await;
        let mut cfg = self.config();
        cam.name = cam.name.trim().to_string();
        name_is_free(&cfg, &cam)?;
        cam.id = cfg.new_camera_id(&cam.name);
        // Its recordings go in a folder called like the camera.
        cam.folder = cfg.folder_for(&cam.name, &cam.id, &cam.storage_dir);
        cam.check_urls()?;
        cam.validate()?;
        cfg.cameras.push(cam.clone());
        self.commit(cfg)?;
        info!("added camera \"{}\"", cam.name);
        let rt = self.start_camera(&cam);
        self.cameras.writer().push(rt);
        Ok(cam)
    }

    /// Change a camera's settings: `change` gets them as they are saved now, so that nothing saved a moment ago is lost.
    pub async fn update_camera(self: &Arc<Self>, id: &str, change: impl FnOnce(&mut CameraConfig) -> Result<()> + Send, move_recordings: bool) -> Result<CameraConfig> {
        let _g = self.edit.lock().await;
        let mut cfg = self.config();
        let old_cfg = cfg.clone();
        let Some(slot) = cfg.cameras.iter_mut().find(|c| c.id == id) else { bail!("camera not found") };
        let old_cam = slot.clone();
        let mut cam = slot.clone();
        change(&mut cam)?;
        cam.id = id.to_string();
        cam.name = cam.name.trim().to_string();
        // (Two that had one name before that was refused can be saved, as long as they keep it.)
        if cam.name != old_cam.name {
            name_is_free(&old_cfg, &cam)?;
        }
        // The folder isn't for the page to change: it follows the name when the camera is renamed (if it was named after it).
        cam.folder = old_cam.folder.clone();
        // (Nor where an imported camera's footage is.)
        if cam.remote.is_none() {
            cam.remote = old_cam.remote.clone();
        }
        let mut folder_moves = false;
        let auto = old_cam.folder.is_empty() || old_cam.folder == old_cfg.folder_for(&old_cam.name, id, &old_cam.storage_dir);
        if auto && !old_cam.folder.is_empty() && old_cam.name != cam.name {
            let f = old_cfg.folder_for(&cam.name, id, &cam.storage_dir);
            if f != cam.folder && !old_cfg.camera_dir(&CameraConfig { folder: f.clone(), ..cam.clone() }).exists() {
                cam.folder = f;
                folder_moves = true;
            }
        }
        let move_recordings = move_recordings || folder_moves;
        cam.check_urls()?;
        cam.validate()?;
        *slot = cam.clone();
        self.commit(cfg.clone())?;
        info!("updated camera \"{}\"", cam.name);
        // Renamed: its folder in deep storage follows (older footage stays found).
        if folder_moves
            && let (Some(from), Some(to)) = (old_cfg.archive_for(&old_cam), cfg.archive_for(&cam))
            && from.dest != to.dest
            && from.dest.exists()
            && !to.dest.exists()
        {
            match std::fs::rename(&from.dest, &to.dest) {
                Ok(()) => info!("deep storage folder renamed to {}", to.dest.display()),
                Err(e) => tracing::warn!("couldn't rename the deep storage folder {}: {e}", from.dest.display()),
            }
        }
        // Display, live-view and PTZ options apply without interrupting recording.
        if let Some(rt) = self.camera(id)
            && !cam.needs_restart(&old_cam)
            && !move_recordings
        {
            rt.live_sub.set_view(cam.view.clone());
            rt.live_main.set_view(cam.view.clone());
            // (What it does in this mode may be another thing now.)
            self.mode_changed.notify_one();
            return Ok(cam);
        }
        // The camera carries on in its new folder at once; what it recorded
        // before follows in the background (a task with progress), and the
        // two lists of alerts are merged at the end.
        let move_from = move_recordings.then(|| (old_cfg.camera_dir(&old_cam), cfg.camera_dir(&cam))).filter(|(f, t)| f != t && f.exists());
        if let Some((from, to)) = &move_from
            && to.starts_with(from)
        {
            bail!("the new folder cannot be inside the old one");
        }
        if move_from.is_some() {
            if let Some(rt) = self.camera(id) {
                rt.stop().await;
            }
            self.stores.locked().remove(id);
        }
        self.restart_camera(&cam).await;
        if let Some((from, to)) = move_from {
            let me = self.clone();
            let (cam2, id2) = (cam.clone(), id.to_string());
            tokio::spawn(async move {
                let job = crate::jobs::start("files", format!("Moving {}'s recordings to {}", cam2.name, to.display()));
                let total = {
                    let f = from.clone();
                    tokio::task::spawn_blocking(move || crate::fsbrowse::count_files(&f)).await.unwrap_or(0)
                };
                job.total(total);
                let mut set = job.setter();
                let (f2, t2) = (from.clone(), to.clone());
                let res = tokio::task::spawn_blocking(move || {
                    let mut last = 0;
                    crate::fsbrowse::move_tree_with(&f2, &t2, &mut |r| {
                        let n = r.files + r.skipped;
                        if n > last {
                            last = n;
                            set(n);
                        }
                    })
                })
                .await;
                match res {
                    Ok(Ok(r)) => {
                        job.step(format!("{} files, {} MB", r.files, r.bytes / 1_000_000));
                        // The moved alerts and recordings show up: read afresh.
                        me.stores.locked().remove(&id2);
                        if let Some(c) = me.config().cameras.into_iter().find(|c| c.id == id2) {
                            me.restart_camera(&c).await;
                        }
                    }
                    Ok(Err(e)) => job.fail(format!("{e:#}")),
                    Err(e) => job.fail(e),
                }
            });
        }
        Ok(cam)
    }

    /// Reconnect a camera from scratch (e.g. after its stream format changed).
    pub async fn reconnect_camera(&self, id: &str) {
        if let Some(cam) = self.config().cameras.into_iter().find(|c| c.id == id) {
            info!("[{}] reconnecting (camera settings changed)", cam.name);
            self.restart_camera(&cam).await;
        }
    }

    async fn restart_camera(&self, cam: &CameraConfig) {
        if let Some(old) = self.camera(&cam.id) {
            old.stop().await;
        }
        let rt = self.start_camera(cam);
        let mut cams = self.cameras.writer();
        if let Some(slot) = cams.iter_mut().find(|c| c.cfg.id == cam.id) {
            *slot = rt;
        } else {
            cams.push(rt);
        }
    }

    /// Take a camera out. Its footage is deleted (what stays, and why, is returned) or kept as long as before: either
    /// way it stays known (removed.rs) until nothing of it is left.
    pub async fn delete_camera(&self, id: &str, delete_recordings: bool) -> Result<crate::removed::Deleted> {
        crate::camlog::forget(id);
        let _g = self.edit.lock().await;
        let mut cfg = self.config();
        let Some(i) = cfg.cameras.iter().position(|c| c.id == id) else { bail!("camera not found") };
        let cam = cfg.cameras.remove(i);
        let dir = cfg.camera_dir(&cam);
        crate::removed::note(&mut cfg, &cam, dir.clone(), delete_recordings);
        cfg.dashboard.remove_camera(id);
        cfg.notify.per_camera.remove(id);
        cfg.private.remove(id);
        cfg.mqtt.events.iter_mut().for_each(|e| e.cameras.retain(|c| c != id));
        // One of another GAZE server: not brought in again by itself.
        if let Some((server, there)) = crate::remote::from_where(&cfg, &cam).map(|(s, there)| (s.id.clone(), there))
            && let Some(r) = cfg.remotes.iter_mut().find(|r| r.id == server)
        {
            r.hidden.push(there);
        }
        self.commit(cfg)?;
        let rt = self.camera(id);
        self.cameras.writer().retain(|c| c.cfg.id != id);
        self.stores.locked().remove(id);
        if let Some(rt) = rt {
            rt.stop().await;
            rt.events.flush();
        }
        info!("deleted camera \"{}\"", cam.name);
        self.clear_removed(dir).await
    }

    /// Delete what a camera that was removed earlier left in `dir`.
    pub async fn delete_removed(&self, dir: PathBuf) -> Result<crate::removed::Deleted> {
        let _g = self.edit.lock().await;
        let mut cfg = self.config();
        // (Only a folder GAZE itself knows as one: never just any path.)
        let (c, d) = (cfg.clone(), dir.clone());
        let found = tokio::task::spawn_blocking(move || crate::removed::all(&c).into_iter().find(|r| r.dir == d)).await?;
        let r = found.context("that isn't the folder of a camera that was removed")?;
        cfg.removed.retain(|x| x.dir != dir);
        cfg.removed.push(crate::config::RemovedCamera { delete: true, ..r });
        self.commit(cfg)?;
        self.clear_removed(dir).await
    }

    /// Delete a removed camera's footage if that was asked for, and forget it when nothing is left.
    /// (The caller holds `edit`.)
    async fn clear_removed(&self, dir: PathBuf) -> Result<crate::removed::Deleted> {
        let cfg = self.config();
        let (out, gone) = tokio::task::spawn_blocking(move || {
            let mut out = crate::removed::Deleted::default();
            if let Some(r) = cfg.removed.iter().find(|r| r.delete && r.dir == dir) {
                out = crate::removed::delete_footage(&cfg, r);
                info!("{}", crate::removed::said(r, &out));
            }
            (out, crate::removed::finished(&cfg))
        })
        .await?;
        self.forget_removed(gone).await?;
        Ok(out)
    }

    /// Nothing is left of these removed cameras: what was made beside their footage goes, and their entry.
    /// (The caller holds `edit`.)
    async fn forget_removed(&self, gone: Vec<crate::config::RemovedCamera>) -> Result<()> {
        if gone.is_empty() {
            return Ok(());
        }
        let mut cfg = self.config();
        let data = self.data_dir.clone();
        let (cfg2, gone2) = (cfg.clone(), gone.clone());
        tokio::task::spawn_blocking(move || {
            for r in gone2 {
                crate::removed::sweep(&cfg2, &r, &data);
            }
        })
        .await?;
        cfg.removed.retain(|r| !gone.contains(r));
        self.commit(cfg)
    }

    pub fn onvif(&self, id: &str) -> Arc<crate::onvif::Onvif> {
        self.onvif.locked().entry(id.to_string()).or_default().clone()
    }

    /// The camera moved to a new IP address: change it in its stream URLs and
    /// PTZ address. Returns true if anything changed.
    pub async fn change_camera_host(self: &Arc<Self>, id: &str, old: &str, new: &str) -> Result<bool> {
        let Some(saved) = self.config().cameras.into_iter().find(|c| c.id == id) else { bail!("camera not found") };
        let moved = |cam: &mut CameraConfig| {
            for url in [&mut cam.url, &mut cam.live_url, &mut cam.talk_url] {
                *url = crate::address::swap_host(url, old, new);
            }
            if cam.ptz.host.trim() == old {
                cam.ptz.host = new.to_string();
            }
            Ok(())
        };
        let mut cam = saved.clone();
        moved(&mut cam)?;
        if cam == saved {
            return Ok(false);
        }
        info!("[{}] camera address changed from {old} to {new}", cam.name);
        self.update_camera(id, moved, false).await?;
        Ok(true)
    }

    /// Change the other GAZE servers, and what their cameras here know of them (their address), in one go.
    pub async fn edit_servers<T>(&self, f: impl FnOnce(&mut Config) -> Result<T>) -> Result<T> {
        let _g = self.edit.lock().await;
        let old = self.config();
        let mut cfg = old.clone();
        let out = f(&mut cfg)?;
        cfg.name_servers();
        self.apply(old, cfg, false).await?;
        Ok(out)
    }

    pub async fn update_dashboard(&self, d: DashboardConfig) -> Result<()> {
        let _g = self.edit.lock().await;
        let mut cfg = self.config();
        cfg.dashboard = d;
        self.commit(cfg)
    }

    /// Privacy areas and what a camera does in a mode (`mode_use`) follow the mode: when Home, Away or Night changes
    /// (also by itself at night), the cameras it makes a difference to start again. At once when somebody switched it.
    pub async fn privacy_watch(self: Arc<Self>) {
        let mut tick = tokio::time::interval(Duration::from_secs(5));
        loop {
            tokio::select! {
                _ = tick.tick() => {}
                _ = self.mode_changed.notified() => {}
            }
            let cfg = self.config();
            let mode = cfg.mode_now().to_string();
            let differs =
                |cfg: &Config, c: &CameraConfig| self.camera(&c.id).is_some_and(|rt| c.privacy_on_in(&mode) != !rt.cfg.privacy.is_empty() || cfg.use_now(c, &mode) != rt.mode_use);
            if !cfg.cameras.iter().any(|c| differs(&cfg, c)) {
                continue;
            }
            // (As they are saved now: a camera may have been changed or deleted while the lock was waited for.)
            let _g = self.edit.lock().await;
            let cfg = self.config();
            let mut todo: Vec<&CameraConfig> = cfg.cameras.iter().filter(|c| differs(&cfg, c)).collect();
            // Cameras that go private first.
            todo.sort_by_key(|c| cfg.use_now(c, &mode) != "private");
            for cam in &todo {
                let does = match cfg.use_now(cam, &mode) {
                    "private" => "private: not shown and not recorded",
                    "norecord" => "not recorded",
                    _ => "as always",
                };
                // (Switched by hand: said when it was, `set_private`.)
                if !cfg.private.contains_key(&cam.id) {
                    info!("[{}] {mode} mode: {does}{}", cam.name, if cam.privacy_on_in(&mode) { ", privacy areas on" } else { "" });
                }
            }
            futures_util::future::join_all(todo.into_iter().map(|cam| self.restart_camera(cam))).await;
        }
    }

    /// Switch Home / Away / Night.
    pub async fn set_mode(&self, mode: &str) -> Result<()> {
        if !crate::config::MODES.contains(&mode) {
            anyhow::bail!("unknown mode {mode:?}");
        }
        let _g = self.edit.lock().await;
        let mut cfg = self.config();
        cfg.modes.current = mode.to_string();
        self.commit(cfg)?;
        self.mode_changed.notify_one();
        Ok(())
    }

    /// Switch a camera to private (GAZE neither shows nor records it, in every mode) or back to what the mode says.
    /// Kept over a restart of GAZE. `by`: who asked, shown where the picture was.
    pub async fn set_private(&self, id: &str, on: bool, by: &str) -> Result<()> {
        let _g = self.edit.lock().await;
        let mut cfg = self.config();
        let Some(cam) = cfg.cameras.iter().find(|c| c.id == id) else { bail!("camera not found") };
        let name = cam.name.clone();
        // (Already so: who switched it, and since when, stays.)
        if on == cfg.private.contains_key(id) {
            return Ok(());
        }
        if on {
            cfg.private.insert(id.to_string(), crate::config::PrivateBy { by: by.to_string(), at: crate::clock::Local::now() });
        } else {
            cfg.private.remove(id);
        }
        self.commit(cfg)?;
        let what = if on { "switched to private: not shown and not recorded" } else { "no longer switched to private" };
        info!("[{name}] {what} ({by})");
        crate::camlog::add(id, "camera", None, &format!("{} ({by})", crate::notify::cap(what)));
        self.mode_changed.notify_one();
        Ok(())
    }

    /// Save what each mode does.
    pub async fn update_modes(&self, mut m: crate::config::ModesConfig) -> Result<()> {
        if !crate::config::MODES.contains(&m.current.as_str()) {
            anyhow::bail!("unknown mode {:?}", m.current);
        }
        m.presence.devices = m.presence.devices.iter().map(|d| d.trim().to_string()).filter(|d| !d.is_empty()).collect();
        if let Some(d) = m.presence.devices.iter().find(|d| !crate::presence::address_ok(d)) {
            anyhow::bail!("phone {d:?}: write its IP address (e.g. 192.168.1.23) or its network name");
        }
        m.presence.away_minutes = m.presence.away_minutes.clamp(1, 240);
        let _g = self.edit.lock().await;
        let mut cfg = self.config();
        cfg.modes = m;
        self.commit(cfg)
    }

    /// Apply settings. Returns true if a program restart is needed.
    pub async fn update_settings(&self, up: SettingsUpdate) -> Result<bool> {
        let _g = self.edit.lock().await;
        let old = self.config();
        let mut cfg = old.clone();
        let up_move = up.move_recordings;
        if let Some(s) = up.server {
            cfg.server.name = s.name.trim().to_string();
            cfg.server.listen = s.listen.trim().to_string();
            cfg.server.ffmpeg_path = s.ffmpeg_path.trim().to_string();
            if cfg.server.ffmpeg_path.is_empty() {
                cfg.server.ffmpeg_path = "ffmpeg".into();
            }
            if let Some(p) = s.https_port {
                cfg.server.https_port = p;
            }
            if let Some(c) = s.https_cert {
                cfg.server.https_cert = c.trim().to_string();
            }
            if let Some(k) = s.https_key {
                cfg.server.https_key = k.trim().to_string();
            }
        }
        if let Some(s) = up.sign_in {
            cfg.server.remember_days = s.remember_days.clamp(1, 365);
            cfg.server.idle_minutes = s.idle_minutes.min(24 * 60);
            cfg.server.admin_idle_minutes = s.admin_idle_minutes.min(24 * 60);
            crate::users::set_sign_in_policy(cfg.server.remember_days, cfg.server.idle_minutes, cfg.server.admin_idle_minutes);
        }
        if let Some(mut s) = up.storage {
            // The form never receives the saved password; empty means "keep".
            if s.archive.password.is_empty() {
                s.archive.password = old.storage.archive.password.clone();
            }
            cfg.storage = s;
        }
        if let Some(l) = up.live {
            cfg.live = l;
        }
        if let Some(d) = up.display {
            cfg.display = d;
        }
        if let Some(h) = up.hardware {
            cfg.hardware = h;
        }
        if let Some(a) = up.ai {
            // The form never receives the stored key; empty means "keep".
            // Saving the AI settings gives a model that stopped GAZE while
            // loading another chance.
            if let Ok(rd) = std::fs::read_dir(self.data_dir.join("models")) {
                for e in rd.flatten() {
                    if e.path().extension().is_some_and(|x| x == "loading") {
                        let _ = std::fs::remove_file(e.path());
                    }
                }
            }
            cfg.ai = a;
        }
        if let Some(u) = up.update {
            cfg.update = u;
        }
        if let Some(mut st) = up.streaming {
            if !["ffmpeg", "go2rtc"].contains(&st.engine.as_str()) {
                anyhow::bail!("streaming engine must be ffmpeg or go2rtc");
            }
            st.go2rtc_path = st.go2rtc_path.trim().to_string();
            cfg.streaming = st;
        }
        if let Some(mut n) = up.notify {
            // Empty secrets: keep the saved ones.
            if n.token.is_empty() && !n.forget_token {
                n.token = old.notify.token.clone();
            }
            n.forget_token = false;
            if n.email.password.is_empty() {
                n.email.password = old.notify.email.password.clone();
            }
            if !["starttls", "tls", "none"].contains(&n.email.security.as_str()) {
                anyhow::bail!("email security must be starttls, tls or none");
            }
            n.email.host = n.email.host.trim().to_string();
            if crate::clock::NaiveTime::parse_from_str(n.digest.time.trim(), "%H:%M").is_err() {
                anyhow::bail!("daily report time: write it as HH:MM, e.g. 08:00");
            }
            n.digest.time = n.digest.time.trim().to_string();
            cfg.notify = n;
        }
        if let Some(mut s) = up.summary {
            if crate::clock::NaiveTime::parse_from_str(s.time.trim(), "%H:%M").is_err() {
                anyhow::bail!("daily summary time: write it as HH:MM, e.g. 06:30");
            }
            s.time = s.time.trim().to_string();
            s.hours = s.hours.clamp(1, 72);
            s.seconds = s.seconds.clamp(10, 600);
            s.speed = if s.speed.is_finite() { s.speed.clamp(1.0, 6.0) } else { 2.0 };
            s.keep_days = s.keep_days.clamp(1, 365);
            crate::ai::canon_list(&mut s.objects);
            s.objects.retain(|k| crate::synopsis::SUMMARY_KINDS.contains(&k.as_str()));
            if s.objects.is_empty() {
                anyhow::bail!("daily summary: choose at least one kind of object to show");
            }
            cfg.summary = s;
        }
        if let Some(mut list) = up.longlapse {
            let mut seen = std::collections::HashSet::new();
            for (i, e) in list.iter_mut().enumerate() {
                e.time = e.time.trim().to_string();
                if crate::clock::NaiveTime::parse_from_str(&e.time, "%H:%M").is_err() {
                    anyhow::bail!("long-term time-lapse time: write it as HH:MM, e.g. 12:00");
                }
                if !cfg.cameras.iter().any(|c| c.id == e.camera) {
                    anyhow::bail!("long-term time-lapse: choose a camera");
                }
                // A new entry gets its folder name here; an existing one keeps it.
                if crate::longlapse::dir(&self.data_dir, &e.id).is_none() || !seen.insert(e.id.clone()) {
                    e.id = format!("ll-{}-{}", crate::clock::Utc::now().timestamp(), i);
                    seen.insert(e.id.clone());
                }
            }
            cfg.longlapse = list;
        }
        if let Some(mut t) = up.tts {
            t.rate = t.rate.clamp(-10, 10);
            t.volume = t.volume.clamp(10, 100);
            t.voice = t.voice.trim().chars().filter(|c| !c.is_control()).take(120).collect();
            t.phrases = t.phrases.into_iter().map(|p| p.trim().chars().take(200).collect::<String>()).filter(|p| !p.is_empty()).take(20).collect();
            t.siren_seconds = t.siren_seconds.clamp(5, 300);
            if !crate::siren::TONES.iter().any(|(k, _)| *k == t.siren_tone) {
                t.siren_tone = "wail".into();
            }
            t.siren_messages = t.siren_messages.into_iter().map(|p| p.trim().chars().take(300).collect::<String>()).filter(|p| !p.is_empty()).take(10).collect();
            cfg.tts = t;
        }
        if let Some(w) = up.webhooks {
            for h in &w {
                if !h.url.trim().is_empty() && !(h.url.trim().starts_with("http://") || h.url.trim().starts_with("https://")) {
                    anyhow::bail!("webhook \"{}\": the address must start with http:// or https://", h.name);
                }
            }
            cfg.webhooks = w;
        }
        if let Some(mut q) = up.mqtt {
            // The form never receives the saved password; empty means "keep".
            if q.password.is_empty() {
                q.password = old.mqtt.password.clone();
            }
            for e in &mut q.events {
                e.name = e.name.trim().to_string();
            }
            q.check_events()?;
            cfg.mqtt = q;
        }
        if let Some(s) = up.share {
            anyhow::ensure!(s.port >= 1024, "the port of the live video streams must be a number from 1024 to 65535");
            cfg.share = s;
        }
        if let Some(mut c) = up.cloud {
            // The form never receives the saved password; empty means "keep".
            if c.password.is_empty() {
                c.password = old.cloud.password.clone();
            }
            // Nor the cloud sign-in: it stays with its service (Connect / Disconnect change it).
            c.token = if c.service == old.cloud.service { old.cloud.token.clone() } else { String::new() };
            c.account = if c.service == old.cloud.service { old.cloud.account.clone() } else { String::new() };
            (c.since, c.since_place) = (old.cloud.since, old.cloud.since_place.clone());
            let sent = c.clone();
            c.tidy();
            cfg.cloud = c;
            crate::cloud::check_choice(&cfg, &sent)?;
        }
        if cfg.storage.dir != old.storage.dir {
            std::fs::create_dir_all(&cfg.storage.dir).with_context(|| format!("cannot create {}", cfg.storage.dir.display()))?;
            // (Footage of removed cameras moves along: see `move_camera_dirs`.)
            for r in cfg.removed.iter_mut().filter(|r| up_move && r.dir.parent() == Some(&old.storage.dir)) {
                r.dir = cfg.storage.dir.join(r.dir.file_name().unwrap_or_default());
            }
        }
        self.apply(old, cfg, up_move).await
    }

    /// Replace the whole configuration (backup import).
    pub async fn import(&self, mut new: Config, keep_login: bool) -> Result<bool> {
        let _g = self.edit.lock().await;
        let old = self.config();
        if keep_login {
            new.server.listen = old.server.listen.clone();
        }
        // Cameras that aren't in it: stopped, and remembered as removed ones (their footage stays as long as before).
        for r in &old.removed {
            if !new.removed.iter().any(|n| n.dir == r.dir) {
                new.removed.push(r.clone());
            }
        }
        for c in &old.cameras {
            if !new.cameras.iter().any(|n| n.id == c.id) {
                crate::removed::note(&mut new, c, old.camera_dir(c), false);
                if let Some(rt) = self.camera(&c.id) {
                    rt.stop().await;
                }
                self.cameras.writer().retain(|r| r.cfg.id != c.id);
            }
        }
        self.apply(old, new, false).await
    }

    /// Move recordings of cameras whose folder changed between `old` and `new`
    /// (only camera `only`, if given). Cameras are stopped first so no file is
    /// being written; the caller restarts them.
    async fn move_camera_dirs(&self, old: &Config, new: &Config, only: Option<&str>) -> Result<()> {
        let mut jobs = Vec::new();
        for cam in &new.cameras {
            if only.is_some_and(|o| o != cam.id) {
                continue;
            }
            let Some(prev) = old.cameras.iter().find(|c| c.id == cam.id) else {
                continue;
            };
            let (from, to) = (old.camera_dir(prev), new.camera_dir(cam));
            if from != to && from.exists() {
                if let Some(rt) = self.camera(&cam.id) {
                    rt.stop().await;
                }
                self.stores.locked().remove(&cam.id);
                jobs.push((from, to));
            }
        }
        // Folders of removed cameras follow the default folder. (Not the other folders there: they aren't GAZE's.)
        if only.is_none() && old.storage.dir != new.storage.dir {
            for r in crate::removed::all(old) {
                if r.dir.parent() == Some(&old.storage.dir)
                    && r.dir.is_dir()
                    && let Some(name) = r.dir.file_name()
                {
                    jobs.push((r.dir.clone(), new.storage.dir.join(name)));
                }
            }
        }
        if jobs.is_empty() {
            return Ok(());
        }
        tokio::task::spawn_blocking(move || -> Result<()> {
            for (from, to) in jobs {
                crate::fsbrowse::move_tree(&from, &to).with_context(|| format!("moving {} to {}", from.display(), to.display()))?;
            }
            Ok(())
        })
        .await?
    }

    async fn apply(&self, old: Config, cfg: Config, move_recordings: bool) -> Result<bool> {
        self.commit(cfg.clone())?;
        let moved = if move_recordings { self.move_camera_dirs(&old, &cfg, None).await } else { Ok(()) };
        crate::infer::set_use_gpu(cfg.ai.device != "cpu");
        if cfg.ai != old.ai {
            self.ai.replace(cfg.ai.clone(), &self.data_dir);
        }
        if cfg.ai.device != old.ai.device {
            crate::infer::LOOK_AGAIN.notify_one();
        }
        let env_changed = RuntimeEnv::from(&cfg) != RuntimeEnv::from(&old);
        // All at once: one after another, a save waited up to 15 s per
        // camera (each finishes writing its files first).
        let restart: Vec<&CameraConfig> = cfg.cameras.iter().filter(|cam| env_changed || old.cameras.iter().find(|c| c.id == cam.id) != Some(*cam)).collect();
        futures_util::future::join_all(restart.into_iter().map(|cam| self.restart_camera(cam))).await;
        if env_changed {
            info!("settings changed; cameras restarted");
        }
        // Live view settings (smoothness, picture size, quality) only change the
        // live pictures: applied to them as they run, recording carries on.
        if cfg.live != old.live {
            for c in self.cameras() {
                c.live_sub.set_live(cfg.live.clone());
                c.live_main.set_live(cfg.live.clone());
            }
        }
        if cfg.storage != old.storage {
            let stores = self.event_stores();
            tokio::task::spawn_blocking(move || storage::cleanup(&cfg, &stores));
        }
        moved?;
        let sv = self.config().server;
        Ok(sv.listen != self.bound_listen || (sv.https_port, sv.https_cert, sv.https_key) != self.bound_https)
    }

    pub async fn shutdown(&self) {
        let cams = self.cameras();
        futures_util::future::join_all(cams.iter().map(|c| c.stop())).await;
        // (An alert that was going on has just been given its end.)
        cams.iter().for_each(|c| c.events.flush());
    }

    pub fn usage(&self) -> UsageReport {
        self.usage.locked().clone()
    }

    fn compute_usage(cfg: &Config) -> UsageReport {
        let mut cams = Vec::new();
        for c in &cfg.cameras {
            let mut u = storage::camera_usage(&c.id, &cfg.camera_dir(c));
            storage::split_usage(&cfg.camera_dir(c), &mut u);
            cams.push(CameraUsageView {
                name: c.name.clone(),
                bytes_per_day: u.bytes_per_hour * 24.0,
                retention_days: if c.retention_days > 0 { c.retention_days } else { cfg.storage.retention_days },
                usage: u,
            });
        }
        // Group camera folders by the disk they are on.
        let mut locations: Vec<Location> = Vec::new();
        let default_root = cfg.storage.dir.clone();
        let mut disks: Vec<Option<String>> = Vec::new();
        let mut roots: Vec<(PathBuf, Vec<&CameraUsageView>)> = vec![(default_root, vec![])];
        for c in &cams {
            let parent = c.usage.dir.parent().map(|p| p.to_path_buf()).unwrap_or_default();
            match roots.iter_mut().find(|r| r.0 == parent) {
                Some(r) => r.1.push(c),
                None => roots.push((parent, vec![c])),
            }
        }
        for (path, list) in roots {
            let Some((free, total)) = crate::sysmon::disk_space(&path) else {
                continue;
            };
            let per_day: f64 = list.iter().map(|c| c.bytes_per_day).sum();
            let used: u64 = list.iter().map(|c| c.usage.used_bytes).sum();
            let room = free.saturating_sub((cfg.storage.min_free_gb * 1073741824.0) as u64);
            // Same disk as another location: merge.
            let disk = crate::sysmon::disk_id(&path);
            let same = |l: &Location, d: &Option<String>| if disk.is_some() { *d == disk } else { l.total_bytes == total && l.free_bytes.abs_diff(free) < total / 100 };
            if let Some((l, _)) = locations.iter_mut().zip(&disks).find(|(l, d)| same(l, d)) {
                l.cameras.extend(list.iter().map(|c| c.name.clone()));
                l.used_bytes += used;
                l.bytes_per_day += per_day;
                l.days_until_full = (l.bytes_per_day > 0.0).then_some(room as f64 / l.bytes_per_day);
                continue;
            }
            disks.push(disk);
            locations.push(Location {
                path,
                cameras: list.iter().map(|c| c.name.clone()).collect(),
                free_bytes: free,
                total_bytes: total,
                used_bytes: used,
                bytes_per_day: per_day,
                days_until_full: (per_day > 0.0).then_some(room as f64 / per_day),
            });
        }
        let per_hour: f64 = cams.iter().map(|c| c.usage.bytes_per_hour).sum();
        let used: u64 = cams.iter().map(|c| c.usage.used_bytes).sum();
        let disk_room: u64 = locations.iter().map(|l| l.free_bytes.saturating_sub((cfg.storage.min_free_gb * 1073741824.0) as u64)).sum();
        let (capacity, limited_by) = if cfg.storage.max_storage_gb > 0.0 {
            let limit = (cfg.storage.max_storage_gb * 1073741824.0) as u64;
            (limit.min(used + disk_room), if limit <= used + disk_room { "max storage" } else { "disk space" })
        } else {
            (used + disk_room, "disk space")
        };
        let per_day = per_hour * 24.0;
        UsageReport {
            updated: Some(Local::now()),
            bytes_per_hour: per_hour,
            bytes_per_day: per_day,
            used_bytes: used,
            capacity_bytes: Some(capacity),
            days_capacity: (per_day > 0.0).then_some(capacity as f64 / per_day),
            days_until_full: (per_day > 0.0).then_some(capacity.saturating_sub(used) as f64 / per_day),
            limited_by: limited_by.into(),
            retention_days: cfg.storage.retention_days,
            cameras: cams,
            locations,
        }
    }

    /// What was kept beside the footage goes with it (hourly): the record of
    /// each learned state's changes as long as its camera's footage
    /// (`storage::others_kept_from`), the parcel log as long as the alerts it
    /// is about. Heat maps, push-to-talk sound and floor-plan walks follow the
    /// same rule in their own loops; AI boxes and scrubbing pictures follow the
    /// footage there is.
    fn tidy_others(&self, cfg: &Config) {
        let now = Local::now();
        let from = storage::others_kept_from_all(cfg, now);
        let n = self.states.tidy_history(|cam| from.get(cam).copied());
        self.things.tidy_history(|cam| from.get(cam).copied());
        if n > 0 {
            info!("learned states: {n} logged change(s) older than the footage removed");
        }
        for c in cfg.cameras.iter().filter(|c| c.remote.is_none()) {
            let days = storage::alert_days(cfg, c);
            let cutoff = (days > 0).then(|| now - crate::clock::Duration::days(days as i64));
            let n = crate::detect::tidy_parcel_history(&cfg.camera_dir(c), cutoff, |e| {
                crate::cases::locks_event(&c.id, &e.event).is_some() || crate::cases::locks_time(&c.id, e.at, e.at).is_some()
            });
            if n > 0 {
                info!("[{}] parcel log: {n} entr{} older than the alerts removed", c.name, if n == 1 { "y" } else { "ies" });
            }
        }
    }

    /// Periodic housekeeping: retention, usage statistics, temp files.
    pub async fn housekeeping(self: Arc<Self>) {
        tokio::spawn(backfill_colors(self.clone()));
        let mut tick = tokio::time::interval(Duration::from_secs(60));
        let mut n = 0u64;
        // (When a drive is full, every camera asks for room.)
        let mut not_before = tokio::time::Instant::now();
        loop {
            let room_needed = async {
                tokio::time::sleep_until(not_before).await;
                storage::ROOM_NEEDED.notified().await;
            };
            let now = tokio::select! { _ = tick.tick() => false, _ = room_needed => true };
            let cfg = self.config();
            let stores = self.event_stores();
            let me = self.clone();
            if now {
                let clear = move || {
                    storage::cleanup(&cfg, &stores);
                    *me.usage.locked() = Self::compute_usage(&cfg);
                };
                let _ = tokio::task::spawn_blocking(clear).await;
                not_before = tokio::time::Instant::now() + Duration::from_secs(10);
                continue;
            }
            let gone = tokio::task::spawn_blocking(move || {
                let mut gone = Vec::new();
                if n.is_multiple_of(5) {
                    storage::cleanup(&cfg, &stores);
                    gone = crate::removed::finished(&cfg);
                    // Downloads kept to download again (System → Downloads): past their days or over their size.
                    let n = crate::downloads::tidy(cfg.storage.downloads_keep_days, (cfg.storage.downloads_max_gb * 1e9) as u64);
                    if n > 0 {
                        tracing::info!("Downloads: removed {n} old file(s)");
                    }
                    // Exports older than an hour.
                    if let Ok(rd) = std::fs::read_dir(me.data_dir.join("tmp")) {
                        for e in rd.flatten() {
                            let old = e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().unwrap_or_default() > Duration::from_secs(3600));
                            if old {
                                let _ = std::fs::remove_file(e.path());
                            }
                        }
                    }
                }
                *me.usage.locked() = Self::compute_usage(&cfg);
                if n % 60 == 30 {
                    me.tidy_others(&cfg);
                }
                gone
            })
            .await;
            if let Ok(gone) = gone
                && !gone.is_empty()
            {
                let _g = self.edit.lock().await;
                if let Err(e) = self.forget_removed(gone).await {
                    tracing::warn!("couldn't tidy up after a removed camera: {e:#}");
                }
            }
            self.previews.locked().retain(|_, v| v.2.elapsed() < Duration::from_secs(1800));
            n += 1;
        }
    }
}

/// Alerts saved before colours were recorded: estimate each object's colour
/// from the middle of its thumbnail (once, in the background), so a search
/// like "white car" also finds them.
async fn backfill_colors(mgr: Arc<Manager>) {
    tokio::time::sleep(Duration::from_secs(20)).await;
    let ffmpeg = mgr.config().server.ffmpeg_path.clone();
    let cutoff = Local::now() - crate::clock::Duration::days(60);
    let mut done = 0;
    for store in mgr.event_stores().into_values() {
        for mut e in store.all() {
            if e.start < cutoff || e.labels.is_empty() || e.labels.iter().any(|l| l.color.is_some()) {
                continue;
            }
            let Some(thumb) = &e.thumb else { continue };
            let (w, h) = (160u32, 90u32);
            crate::load::wait_for_cpu(70, Duration::from_secs(600)).await;
            let mut cmd = crate::load::cmd(&ffmpeg);
            crate::load::background(&mut cmd)
                .args(["-hide_banner", "-loglevel", "error", "-i"])
                .arg(store.dir().join(thumb))
                .args(["-vf", &format!("scale={w}:{h}"), "-f", "rawvideo", "-pix_fmt", "rgb24", "pipe:1"])
                .stdin(std::process::Stdio::null());
            let Ok(out) = crate::ran::output(&mut cmd, Duration::from_secs(120)).await else {
                return; // no ffmpeg
            };
            if out.stdout.len() != (w * h * 3) as usize {
                continue;
            }
            let f = crate::imgutil::Frame { width: w, height: h, rgb: Arc::new(out.stdout) };
            // Older thumbnails were cropped around the main object.
            let (x, y, bw, bh) = match e.focus {
                Some([x, y, bw, bh]) => (x, y, bw, bh),
                None => (0.3, 0.2, 0.4, 0.6),
            };
            let c = f.color_name(x, y, bw, bh).map(str::to_string);
            if let Some(first) = e.labels.first_mut() {
                first.color = c;
            }
            store.save(e);
            done += 1;
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    if done > 0 {
        info!("estimated colours for {done} earlier alert(s) (for search)");
    }
}
