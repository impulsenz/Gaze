//! A small home NVR: records IP cameras to disk and serves a web interface.
// Windows: no console window (GAZE lives in the system tray instead).
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod address;
mod ai;
mod archive;
mod awake;
mod boxes;
mod buffer;
mod camcheck;
mod camlog;
mod cases;
mod clip;
mod clock;
mod cloud;
mod cloudlink;
mod computer;
mod config;
mod crash;
mod describe;
mod desktop;
mod detect;
mod digest;
mod discover;
mod downloads;
mod draw;
mod events;
mod ffmpeg;
mod finalize;
mod fsbrowse;
mod ftp;
mod geo;
mod getffmpeg;
mod go2rtc;
mod health;
mod heatmap;
mod hide;
mod hls;
mod hooks;
mod identify;
mod imgutil;
mod inbox;
mod infer;
mod jobs;
mod known;
mod launch;
mod library;
mod live;
mod livemux;
mod load;
mod logfile;
mod logs;
mod longlapse;
mod mail;
mod manager;
mod models;
mod mp4fix;
mod mqtt;
mod notifier;
mod notify;
mod onvif;
mod onvif_device;
mod onvif_events;
mod overview;
mod parcel;
mod picturelog;
mod piper;
mod plan;
mod prefetch;
mod presence;
mod ptz_auto;
mod pulse;
mod ran;
mod recog;
mod recorder;
#[cfg(test)]
mod recording_tests;
mod relay;
mod remote;
mod removed;
mod report;
mod rtmp;
mod rtsp;
mod scrub;
mod secrets;
mod seen;
mod signing;
mod siren;
mod smart;
mod sound;
mod space;
mod states;
mod stationary;
mod stats;
mod storage;
mod sync;
mod synopsis;
mod sysmon;
mod talk;
mod talkmix;
mod tapo;
mod tls;
mod tracks;
mod tray;
mod tts;
mod uninstall;
mod update;
mod users;
mod vstore;
mod watchdog_ctl;
mod web;
mod whynot;
mod winlog;
mod winservice;
mod zones;

use crate::sync::MutexExt;
use anyhow::{Context, Result};

use launch::AlreadyRunning;
use tracing::{error, info, warn};

/// Set by the tray menu or the service manager: stop.
static QUIT: tokio::sync::Notify = tokio::sync::Notify::const_new();
/// What to do after stopping (a tray::Action).
static AFTER: std::sync::Mutex<Option<tray::Action>> = std::sync::Mutex::new(None);

/// Close GAZE on purpose (uninstalling): the watchdog, if any, leaves it closed.
pub fn quit_now(data_dir: &std::path::Path) {
    watchdog_ctl::mark_quit(data_dir);
    *AFTER.locked() = Some(tray::Action::Quit);
    QUIT.notify_one();
}
/// This program, as it was started (an update renames the running file).
static EXE: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

fn exe() -> std::path::PathBuf {
    EXE.get().cloned().unwrap_or_else(|| std::env::current_exe().unwrap_or_default())
}

fn runtime() -> Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_multi_thread().enable_all().build()?)
}

/// Run GAZE until it is closed.
fn run_until_closed(path: &std::path::Path, with_tray: bool) -> Result<()> {
    let rt = runtime()?;
    let res = rt.block_on(run(path, with_tray));
    // The recordings are finished and the lists saved (`run`). What is still busy in the background and can't be
    // interrupted (a model being loaded, a listing or copy on a slow network drive) gets a moment, then ends with the
    // program: copies are written under a temporary name and renamed, so that loses nothing.
    rt.shutdown_timeout(std::time::Duration::from_secs(2));
    if let Err(e) = &res {
        error!("{e:#}");
    }
    last_words();
    res
}

/// Before GAZE ends: that it closes (the next start would take it for a crash), and the log's last lines.
fn last_words() {
    crash::closed();
    logs::flush();
}

fn main() -> Result<()> {
    #[cfg(windows)]
    use winservice::Mode;
    load::running_for(); // (Counted from here.)
    let _ = EXE.set(std::env::current_exe()?);
    // An update GAZE wasn't allowed to put in place itself, with an
    // administrator's permission: `--swap-update <new> <program>`.
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--swap-update") && args.len() >= 4 {
        let ok = update::swap_in(std::path::Path::new(&args[2]), std::path::Path::new(&args[3]));
        std::process::exit(if ok.is_ok() { 0 } else { 1 });
    }
    // An update, tried by the GAZE it is about to replace: `--check [settings file]`.
    if args.get(1).map(String::as_str) == Some("--check") {
        std::process::exit(update::check_program(args.get(2).map(std::path::Path::new)));
    }
    let (mode, path, dir) = winservice::parse_args();
    if let Some(d) = &dir {
        let _ = std::env::set_current_dir(d);
    } else {
        // Started by Windows (at sign-in, from a shortcut): the working
        // folder is then e.g. C:\Windows\System32, where "recordings" and
        // the other relative paths can't go. Work in the settings' folder.
        let exe_dir = std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.to_path_buf()));
        let base = if path.is_absolute() {
            path.parent().map(|p| p.to_path_buf())
        } else if !path.exists() {
            exe_dir.filter(|d| d.join(&path).exists())
        } else {
            None
        };
        if let Some(b) = base {
            let _ = std::env::set_current_dir(b);
        }
    }
    #[cfg(windows)]
    match mode {
        Mode::Install => {
            let dir = dir.unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
            std::process::exit(winservice::install(&path, &dir));
        }
        Mode::Uninstall => std::process::exit(winservice::uninstall()),
        Mode::RestartService => std::process::exit(winservice::restart()),
        Mode::Service => {
            // After an update: the new program restarts the service.
            update::set_restart(|| {
                let _ = std::process::Command::new(exe()).arg("--restart-service").spawn();
            });
            let p = path.clone();
            let ok = winservice::run_service(
                move || {
                    if run_until_closed(&p, false).is_err() {
                        // Ending without saying "stopped" is a crash to Windows, and it starts the service again (after
                        // 5 seconds, then every minute) until what is in the way is gone.
                        std::process::exit(1);
                    }
                },
                || QUIT.notify_one(),
            );
            if !ok {
                eprintln!("--service is used by the Windows service manager; start nvr.exe without it.");
            }
            return Ok(());
        }
        Mode::Companion | Mode::Normal => {
            if mode == Mode::Normal {
                // Already running (double-clicked again, or the shortcut):
                // open it instead of complaining that the port is taken.
                // Started by Windows at sign-in (--dir): nothing to do.
                let at = launch::address_of(&path);
                // Windows' Installed apps → Uninstall: GAZE's own uninstall page (started first if need be).
                let uninstalling = args.iter().any(|a| a == "--uninstall");
                if uninstalling {
                    launch::OPEN_PAGE.get_or_init(|| "#uninstall".into());
                }
                if launch::running(at.port) {
                    if uninstalling {
                        let _ = load::std_cmd("explorer").arg(format!("{}#uninstall", at.url())).spawn();
                        return Ok(());
                    }
                    if dir.is_none() {
                        launch::open_ui(at.url(), &std::path::absolute("nvr-data").unwrap_or_default());
                    }
                    return Ok(());
                }
            }
            // GAZE runs as a service (now, or about to): just the icon.
            if mode == Mode::Companion || winservice::installed() {
                return companion(&path, mode == Mode::Companion);
            }
            // A fresh download installs itself in its own program folder.
            if launch::install_if_downloaded(dir.is_some() || path != std::path::Path::new("nvr.toml")) {
                return Ok(());
            }
            if args.iter().any(|a| a == "--open" || a == "--uninstall") {
                launch::OPEN_WHEN_READY.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
    }
    #[cfg(not(windows))]
    let _ = mode;
    tray::attach_console();
    update::set_restart(|| {
        *AFTER.locked() = Some(tray::Action::Restart);
        QUIT.notify_one();
    });
    let res = run_until_closed(&path, true);
    if let Err(e) = &res {
        // Started a second time by Windows or the watchdog (--dir): nothing to tell. By you: here is the one that runs.
        if e.is::<AlreadyRunning>() {
            let at = launch::address_of(&path);
            if dir.is_none() && launch::running(at.port) {
                launch::open_ui(at.url(), &launch::data_dir(&path));
            } else if dir.is_none() {
                tray::fatal("GAZE is already running, but its page doesn't answer. Quit it from its icon next to the clock (or restart the computer), then start it again.");
            }
            return Ok(());
        }
        tray::fatal(&format!("{e:#}"));
    }
    tray::remove();
    if res.is_ok() {
        start_next(&path)?;
    }
    res
}

/// GAZE has ended: start what comes after it (once).
fn start_next(path: &std::path::Path) -> Result<()> {
    static DONE: std::sync::Mutex<bool> = std::sync::Mutex::new(false);
    let mut done = DONE.locked();
    if std::mem::replace(&mut *done, true) {
        return Ok(());
    }
    match *AFTER.locked() {
        Some(tray::Action::Restart) => {
            std::process::Command::new(exe()).args(std::env::args_os().skip(1).filter(|a| a != "--open")).spawn()?;
        }
        Some(tray::Action::BecomeService) => {
            // The service is taking over; the icon stays for this user.
            std::process::Command::new(exe()).arg("--companion").arg(path).spawn()?;
        }
        // (The watchdog ends too, or starts GAZE again.)
        Some(tray::Action::WindowsEnds) => {}
        // Closed on purpose (Quit): the watchdog, if there is one, leaves it closed.
        _ => {
            let data = launch::data_dir(path);
            watchdog_ctl::mark_quit(&std::path::absolute(&data).unwrap_or(data));
        }
    }
    Ok(())
}

/// Windows, when GAZE runs as a service: only the tray icon for the
/// signed-in user (open GAZE, restart, turn the service off).
#[cfg(windows)]
fn companion(path: &std::path::Path, just_installed: bool) -> Result<()> {
    // Right after "Run as a Windows service": wait for it to appear.
    let t = std::time::Instant::now();
    while just_installed && !winservice::installed() && t.elapsed() < std::time::Duration::from_secs(180) {
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
    if !winservice::installed() {
        return Ok(());
    }
    let (cfg, _) = config::Config::load_or_create(path)?;
    let data = launch::data_dir(path);
    tray::start(
        tray::TrayInfo {
            recordings: std::path::absolute(&cfg.storage.dir).unwrap_or(cfg.storage.dir.clone()),
            log: std::path::absolute(data.join("nvr.log")).unwrap_or_default(),
            config: path.to_path_buf(),
            companion: true,
            data: std::path::absolute(data).unwrap_or_default(),
        },
        Box::new(|_| QUIT.notify_one()),
    );
    runtime()?.block_on(QUIT.notified());
    tray::remove();
    Ok(())
}

async fn run(path: &std::path::Path, with_tray: bool) -> Result<()> {
    let path = path.to_path_buf();
    use tracing_subscriber::Layer;
    use tracing_subscriber::filter::{FilterFn, LevelFilter};
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;
    // (The details of a line, `detail`, are for the log; in a console window they would be in the way.)
    let fields = tracing_subscriber::fmt::format::debug_fn(|w, field, value| match field.name() {
        "message" => write!(w, "{}", hide::text(&format!("{value:?}"))),
        "detail" => Ok(()),
        name => write!(w, "{name}={value:?}"),
    });
    let console = tracing_subscriber::fmt::layer().with_target(false).with_ansi(use_color()).fmt_fields(fields);
    tracing_subscriber::registry()
        .with(console.with_filter(LevelFilter::INFO))
        .with(logs::LogLayer.with_filter(FilterFn::new(logs::wanted).with_max_level_hint(LevelFilter::DEBUG)))
        .init();
    // HTTPS (cloud AI, model download) uses rustls with the ring crypto backend.
    let _ = rustls::crypto::ring::default_provider().install_default();

    // One GAZE per data folder, held until this one has ended (the one before it may still be closing).
    let data_dir = launch::data_dir(&path);
    let _only = launch::only_one(&data_dir, std::time::Duration::from_secs(20))?;
    logs::buffer().set_file(data_dir.join("nvr.log"));
    logs::catch_crashes();
    crash::begin(&data_dir);
    // A new version that keeps failing: the one before it is back in its place, and is started.
    if update::went_back(&data_dir) {
        update::restart_now();
        return Ok(());
    }
    let running = update::Running(data_dir.clone());

    // A settings file that can't be read: start in safe mode (nothing is
    // saved over it) so it can be fixed from the web page. The cameras keep
    // recording with the last good copy (refreshed at every good start and
    // save); only without one does GAZE start without cameras.
    let first_install = !path.exists();
    let good = path.with_extension("toml.good");
    let (mut cfg, needs_save) = match config::Config::load_or_create(&path) {
        Ok(x) => {
            if path.exists()
                && let Ok(b) = std::fs::read(&path)
            {
                let _ = crate::sync::write_atomic(&good, &b);
            }
            x
        }
        Err(e) => {
            let problem = format!("{e:#}");
            config::Config::set_safe_mode(problem.clone());
            match std::fs::read_to_string(&good).ok().and_then(|t| config::Config::from_toml(&t).ok()) {
                Some((c, _)) => {
                    error!("the settings file can't be used: {problem} — recording with the last good copy ({}) in safe mode (fix it on the web page)", good.display());
                    config::Config::set_safe_mode_on_good_copy();
                    (c, false)
                }
                None => {
                    error!("the settings file can't be used: {problem} — starting in safe mode without cameras (fix it on the web page)");
                    (config::Config::rescue(&std::fs::read_to_string(&path).unwrap_or_default()), false)
                }
            }
        }
    };
    std::fs::create_dir_all(&data_dir).with_context(|| format!("creating {}", data_dir.display()))?;
    if first_install {
        prefetch::mark_first_install(&data_dir);
    }
    // GAZE is running: a "closed on purpose" mark for the watchdog no longer holds.
    watchdog_ctl::clear_quit(&data_dir);
    // Before anything that may delete footage (retention) starts.
    cases::init(&data_dir);
    downloads::init(&data_dir);
    mail::init(&data_dir);
    camlog::init(&data_dir);
    if needs_save {
        cfg.save(&path)?;
        info!("wrote {}", path.display());
    }
    // A NAS that isn't there yet (the computer started before the network
    // did) mustn't stop GAZE: live view works, and recording starts by
    // itself once the folder can be reached (it keeps retrying).
    if let Err(e) = std::fs::create_dir_all(&cfg.storage.dir) {
        warn!("the recordings folder {} can't be reached right now ({e}); recording starts once it can", cfg.storage.dir.display());
    }
    let ids: Vec<String> = cfg.cameras.iter().map(|c| c.id.clone()).collect();
    storage::migrate_flat_files(&cfg.storage.dir, &ids);
    // Each camera's folder is called like the camera (0.6.91): older
    // folders named by id are renamed once, before anything records (a
    // rename on the same disk: instant). Kept as they are if that name is
    // taken or the rename fails.
    {
        let mut changed = false;
        for i in 0..cfg.cameras.len() {
            let cam = cfg.cameras[i].clone();
            if !cam.folder.is_empty() {
                continue;
            }
            let want = cfg.folder_for(&cam.name, &cam.id, &cam.storage_dir);
            let old = cfg.camera_dir(&cam);
            let new = cfg.camera_dir(&config::CameraConfig { folder: want.clone(), ..cam.clone() });
            let ok = if want == cam.id || new.exists() {
                false
            } else if old.exists() {
                match std::fs::rename(&old, &new) {
                    Ok(()) => {
                        info!("[{}] recordings folder renamed to \"{}\"", cam.name, want);
                        true
                    }
                    Err(e) => {
                        warn!("[{}] couldn't rename {} to {}: {e}", cam.name, old.display(), new.display());
                        false
                    }
                }
            } else {
                true
            };
            cfg.cameras[i].folder = if ok { want } else { cam.id.clone() };
            changed = true;
        }
        if changed {
            cfg.save(&path)?;
        }
    }
    // After a crash or power cut: cut incomplete data off the end of the
    // newest recordings so every file plays.
    let mut fixed = 0;
    for cam in &cfg.cameras {
        fixed += mp4fix::repair_dir(&cfg.camera_dir(cam), 72);
    }
    if fixed > 0 {
        warn!("repaired {fixed} recording(s) left incomplete by an unexpected stop");
    }

    let mut bench_later: Option<ffmpeg::Capabilities> = None;
    let mut caps = ffmpeg::capabilities(&cfg.server.ffmpeg_path).await;
    // Not installed: GAZE's own copy, if it has one (downloaded before).
    if caps.ffmpeg_version.is_empty()
        && let Some(own) = getffmpeg::own_ffmpeg(&data_dir)
    {
        let own = std::path::absolute(&own).unwrap_or(own).to_string_lossy().into_owned();
        let c2 = ffmpeg::capabilities(&own).await;
        if !c2.ffmpeg_version.is_empty() {
            info!("using GAZE's own ffmpeg: {own}");
            cfg.server.ffmpeg_path = own;
            cfg.save(&path)?;
            caps = c2;
        }
    }
    if caps.ffmpeg_version.is_empty() {
        getffmpeg::MISSING.store(true, std::sync::atomic::Ordering::SeqCst);
        warn!("ffmpeg not found at \"{}\" — install ffmpeg or set the path in Settings", cfg.server.ffmpeg_path);
    } else {
        info!("{}", caps.ffmpeg_version);
        // How recordings are named (UTC where this ffmpeg can): checked once,
        // before the cameras start.
        let ff = cfg.server.ffmpeg_path.clone();
        let _ = tokio::task::spawn_blocking(move || storage::utc_names(&ff)).await;
        // Video on the graphics card where possible (Settings → GPU
        // acceleration → Choose automatically).
        // The choice is measured once and remembered (it took up to a
        // minute, before the page could open): measured again only when
        // ffmpeg changes, and then after GAZE has started.
        if cfg.hardware.auto {
            match ffmpeg::auto_cached(&data_dir, &caps) {
                Some((a, e, g)) => {
                    let hw = config::HardwareConfig { hwaccel: a, encoder: e, gpu_substreams: g, ..cfg.hardware.clone() };
                    if hw != cfg.hardware {
                        cfg.hardware = hw;
                        cfg.save(&path)?;
                    }
                }
                None => bench_later = Some(caps.clone()),
            }
        }
    }
    info!("{} camera(s); recordings in {}", cfg.cameras.len(), cfg.storage.dir.display());

    // Before any camera starts: another GAZE there ends this one, another program doesn't.
    let listen = cfg.server.listen.clone();
    let (page, usual_port) = launch::page_port(&listen).await?;
    let legacy_login = !cfg.server.password.is_empty();
    let mgr = manager::Manager::new(path.clone(), data_dir, cfg);
    if legacy_login {
        // The old login is now an account: take its password out of the file.
        mgr.config().save(&path)?;
    }
    pulse::start(&mgr);
    job(&mgr, "computer facts", computer::run);
    job(&mgr, "clean-up", manager::Manager::housekeeping);
    job(&mgr, "keeping awake", awake::run);
    job(&mgr, "privacy mode", manager::Manager::privacy_watch);
    job(&mgr, "computer readings", |m| m.monitor.clone().run());
    job(&mgr, "cloud backup", cloud::run);
    job(&mgr, "shared links", cloud::sweep_shared);
    job(&mgr, "deep storage", archive::run);
    job(&mgr, "watchdog link", watchdog_ctl::run);
    #[cfg(windows)]
    if getffmpeg::MISSING.load(std::sync::atomic::Ordering::SeqCst) {
        job(&mgr, "ffmpeg download", getffmpeg::fetch_and_use);
    }
    job(&mgr, "scrubbing pictures", scrub::run);
    job(&mgr, "recording index", hls::keep_indexed);
    job(&mgr, "finished recordings", finalize::run);
    job(&mgr, "camera search", discover::daily);
    job(&mgr, "faces and plates", identify::run);
    job(&mgr, "talk", talkmix::run);
    job(&mgr, "notifications", notify::run);
    // Collected email notifications (Settings → Notifications → Email → How often).
    job(&mgr, "collected email", |m| mail::run_collected(move || m.config().notify.email));
    // Home / Away / Night: a spoken warning or the siren when a person is seen (if the mode asks).
    job(&mgr, "siren and warnings", siren::respond);
    job(&mgr, "presence", presence::run);
    if cfg!(windows) {
        // Shown by the tray icon (tray.rs).
        job(&mgr, "Windows notifications", desktop::run);
        job(&mgr, "Windows' own log", winlog::run);
    }
    job(&mgr, "health warnings", health::run);
    job(&mgr, "time-lapses", longlapse::run);
    job(&mgr, "MQTT", mqtt::run);
    job(&mgr, "learned states", states::run);
    job(&mgr, "drive health", smart::run);
    job(&mgr, "daily summary", digest::run);
    job(&mgr, "video summaries", synopsis::run);
    job(&mgr, "heat maps", heatmap::run);
    job(&mgr, "AI boxes", boxes::run);
    job(&mgr, "tracks", tracks::run);
    job(&mgr, "webhooks", hooks::run);
    job(&mgr, "cameras' own alerts", onvif_events::run);
    piper::init(&mgr.data_dir);
    library::init(&std::path::absolute(&mgr.data_dir).unwrap_or(mgr.data_dir.clone()));
    hls::init(&std::path::absolute(&mgr.data_dir).unwrap_or(mgr.data_dir.clone()));
    storage::init_index(&std::path::absolute(&mgr.data_dir).unwrap_or(mgr.data_dir.clone()));
    {
        // Saved indexes of recordings long deleted: tidied once a day.
        let keep = mgr.config().storage.retention_days.max(30) + 30;
        tokio::spawn(async move {
            loop {
                let _ = tokio::task::spawn_blocking(move || hls::tidy_store(keep)).await;
                tokio::time::sleep(std::time::Duration::from_secs(86400)).await;
            }
        });
    }
    job(&mgr, "voices", piper::keep_ready);
    job(&mgr, "AI downloads", prefetch::run);
    job(&mgr, "sounds", sound::run);
    job(&mgr, "picture search", clip::run);
    job(&mgr, "automatic tracking", ptz_auto::run);
    job(&mgr, "live streaming", rtmp::run);
    job(&mgr, "updates", update::run);
    // go2rtc, when chosen as the streaming engine (Settings → System).
    job(&mgr, "go2rtc", go2rtc::run);
    job(&mgr, "AI engine", infer::run);
    job(&mgr, "recording folders", storage::watch_roots);
    if let Some(caps) = bench_later {
        tokio::spawn(ffmpeg::auto_in_background(mgr.clone(), caps));
    }

    let https_port = mgr.config().server.https_port;
    if https_port > 0 {
        let bind = listen.rsplit_once(':').map(|(h, _)| h.to_string()).unwrap_or_else(|| "0.0.0.0".into());
        tokio::spawn(tls::serve(mgr.clone(), bind, https_port));
    }
    let port = page.local_addr()?.port();
    launch::set_address(&mgr.data_dir, |a| a.port = port);
    watchdog_ctl::keep_url(&mgr);
    if usual_port {
        info!("web interface on http://{listen} for this computer; other devices are sent to https");
    } else {
        let (m, listen) = (mgr.clone(), listen.clone());
        tokio::spawn(async move {
            // The usual port, as soon as it is free.
            let page = loop {
                tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                if let Ok(l) = tokio::net::TcpListener::bind(&listen).await {
                    break l;
                }
            };
            info!("the web interface has its usual port again ({listen})");
            launch::set_address(&m.data_dir, |a| a.port = page.local_addr().map(|a| a.port()).unwrap_or(a.port));
            watchdog_ctl::keep_url(&m);
            serve_page(page, m).await;
        });
    }
    let cfg = mgr.config();
    if with_tray {
        tray::start(
            tray::TrayInfo {
                recordings: std::path::absolute(&cfg.storage.dir).unwrap_or(cfg.storage.dir.clone()),
                log: std::path::absolute(mgr.data_dir.join("nvr.log")).unwrap_or_default(),
                config: mgr.cfg_path.clone(),
                companion: false,
                data: mgr.data_dir.clone(),
            },
            Box::new(|action| {
                *AFTER.locked() = Some(action);
                QUIT.notify_one();
            }),
        );
    }
    #[cfg(windows)]
    if with_tray {
        launch::make_shortcuts(&std::path::absolute(&mgr.data_dir).unwrap_or(mgr.data_dir.clone()));
        if let Ok(exe) = std::env::current_exe() {
            std::thread::spawn(move || uninstall::register(&exe));
        }
    }
    // Started from the shortcut: open GAZE now it's ready.
    if launch::OPEN_WHEN_READY.swap(false, std::sync::atomic::Ordering::SeqCst) {
        let (d, settings) = (mgr.data_dir.clone(), mgr.cfg_path.clone());
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(800));
            let url = launch::first_url(&settings, https_port > 0);
            match launch::OPEN_PAGE.get() {
                // A page of GAZE (the app shortcut would open the front page).
                #[cfg(windows)]
                Some(page) => {
                    let _ = load::std_cmd("explorer").arg(format!("{url}{page}")).spawn();
                }
                _ => launch::open_ui(url, &std::path::absolute(&d).unwrap_or(d.clone())),
            }
        });
    }

    tokio::select! {
        _ = async { serve_page(page, mgr.clone()).await; std::future::pending::<()>().await } => {}
        _ = shutdown_signal() => info!("shutting down"),
    }
    running.ended_well();
    // Closing must not hang: finishing the recordings takes 8 seconds at most (`shutdown`), but a drive that has stopped
    // answering could keep the rest waiting for minutes.
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(10));
        warn!("closing took too long: ended with work still running (nothing is lost: copies are made under a temporary name)");
        // (An update or a restart: the new one starts, as it would have.)
        if with_tray && let Err(e) = start_next(&path) {
            error!("GAZE couldn't be started again: {e:#}");
        }
        last_words();
        #[cfg(windows)]
        winservice::stopped();
        std::process::exit(0);
    });
    mgr.shutdown().await;
    storage::flush_index();
    Ok(())
}

/// GAZE's page on its plain (http) port, for as long as GAZE runs.
async fn serve_page(port: tokio::net::TcpListener, mgr: std::sync::Arc<manager::Manager>) {
    let app = web::router(mgr).layer(axum::middleware::from_fn(web::https_only));
    if let Err(e) = axum::serve(port, app.into_make_service_with_connect_info::<std::net::SocketAddr>()).await {
        error!("web interface: {e}");
    }
}

/// Start one of GAZE's background jobs; a fault in it doesn't end it until the next restart.
fn job<F: Future<Output = ()> + Send + 'static>(mgr: &std::sync::Arc<manager::Manager>, name: &'static str, run: impl Fn(std::sync::Arc<manager::Manager>) -> F + Send + 'static) {
    let mgr = mgr.clone();
    tokio::spawn(async move { sync::keep_running(name, move || run(mgr.clone())).await });
}

/// Colored log output only on a terminal that can show it. The Windows console
/// needs ANSI support switched on first, otherwise it prints codes like `←[2m`.
fn use_color() -> bool {
    use std::io::IsTerminal;
    if std::env::var_os("NO_COLOR").is_some() || !std::io::stdout().is_terminal() {
        return false;
    }
    #[cfg(windows)]
    return nu_ansi_term::enable_ansi_support().is_ok();
    #[cfg(not(windows))]
    true
}

async fn shutdown_signal() {
    tokio::select! {
        _ = os_signal() => {}
        _ = QUIT.notified() => {}
    }
}

async fn os_signal() {
    let _ = tokio::signal::ctrl_c().await;
}
