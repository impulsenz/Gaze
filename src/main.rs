//! A small home NVR: records IP cameras to disk and serves a web interface.
// Windows: no console window (GAZE lives in the system tray instead).
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod ai;
mod archive;
mod boxes;
mod buffer;
mod camlog;
mod cases;
mod clip;
mod cloud;
mod cloudlink;
mod config;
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
mod recog;
mod recorder;
mod relay;
mod remote;
mod rtmp;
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
mod winservice;
mod zones;

use crate::sync::MutexExt;
use anyhow::{Context, Result};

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

fn main() -> Result<()> {
    #[cfg(windows)]
    use winservice::Mode;
    let _ = EXE.set(std::env::current_exe()?);
    // An update GAZE wasn't allowed to put in place itself, with an
    // administrator's permission: `--swap-update <new> <program>`.
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--swap-update") && args.len() >= 4 {
        let ok = update::swap_in(std::path::Path::new(&args[2]), std::path::Path::new(&args[3]));
        std::process::exit(if ok.is_ok() { 0 } else { 1 });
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
            let listen = config::Config::load_or_create(&path).map(|(c, _)| c.server.listen).unwrap_or_default();
            let dir = dir.unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
            std::process::exit(winservice::install(&path, &dir, &listen));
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
                    if let Ok(rt) = runtime() {
                        let _ = rt.block_on(run(&p, false));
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
                let port = launch::port_of(&path);
                // Windows' Installed apps → Uninstall: GAZE's own uninstall page (started first if need be).
                let uninstalling = args.iter().any(|a| a == "--uninstall");
                if uninstalling {
                    launch::OPEN_PAGE.get_or_init(|| "#uninstall".into());
                }
                if launch::running(port) {
                    if uninstalling {
                        let url = launch::local_url(port, launch::https_port_of(&path));
                        let _ = load::std_cmd("explorer").arg(format!("{url}#uninstall")).spawn();
                        return Ok(());
                    }
                    if dir.is_none() {
                        let url = launch::local_url(port, launch::https_port_of(&path));
                        launch::open_ui(url, &std::path::absolute("nvr-data").unwrap_or_default());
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
    let res = runtime()?.block_on(run(&path, true));
    if let Err(e) = &res {
        error!("{e:#}");
        tray::fatal(&format!("{e:#}"));
    }
    tray::remove();
    let exe = exe();
    match *AFTER.locked() {
        Some(tray::Action::Restart) if res.is_ok() => {
            // Unix: replace this process (same process for systemd & co).
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt;
                let e = std::process::Command::new(&exe).args(std::env::args_os().skip(1)).exec();
                return Err(e.into());
            }
            #[cfg(not(unix))]
            std::process::Command::new(exe).args(std::env::args_os().skip(1).filter(|a| a != "--open")).spawn()?;
        }
        Some(tray::Action::BecomeService) => {
            // The service is taking over; the icon stays for this user.
            std::process::Command::new(exe).arg("--companion").arg(&path).spawn()?;
        }
        _ => {
            // Closed on purpose (Quit): the watchdog, if there is one, leaves it closed.
            if res.is_ok() {
                let data = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(std::path::Path::new(".")).join("nvr-data");
                watchdog_ctl::mark_quit(&std::path::absolute(&data).unwrap_or(data));
            }
        }
    }
    res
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
    let base = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(std::path::Path::new("."));
    let port = cfg.server.listen.rsplit(':').next().unwrap_or("8080").to_string();
    tray::start(
        tray::TrayInfo {
            url: launch::local_url(port.parse().unwrap_or(8080), cfg.server.https_port),
            recordings: std::path::absolute(&cfg.storage.dir).unwrap_or(cfg.storage.dir.clone()),
            log: std::path::absolute(base.join("nvr-data").join("nvr.log")).unwrap_or_default(),
            config: path.to_path_buf(),
            companion: true,
            data: std::path::absolute(base.join("nvr-data")).unwrap_or_default(),
        },
        Box::new(|_| QUIT.notify_one()),
    );
    runtime()?.block_on(QUIT.notified());
    tray::remove();
    Ok(())
}

async fn run(path: &std::path::Path, with_tray: bool) -> Result<()> {
    let path = path.to_path_buf();
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;
    tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer().with_target(false).with_ansi(use_color()))
        .with(tracing_subscriber::filter::LevelFilter::INFO)
        .with(logs::LogLayer)
        .init();
    // HTTPS (cloud AI, model download) uses rustls with the ring crypto backend.
    let _ = rustls::crypto::ring::default_provider().install_default();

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
                let _ = crate::sync::write_atomic_private(&good, &b);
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
    config::private_file(&path);
    // Logs, statistics and AI models live next to the config file.
    let data_dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(std::path::Path::new(".")).join("nvr-data");
    std::fs::create_dir_all(&data_dir).with_context(|| format!("creating {}", data_dir.display()))?;
    if first_install {
        prefetch::mark_first_install(&data_dir);
    }
    // GAZE is running: a "closed on purpose" mark for the watchdog no longer holds.
    watchdog_ctl::clear_quit(&data_dir);
    logs::buffer().set_file(data_dir.join("nvr.log"));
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

    let listen = cfg.server.listen.clone();
    let legacy_login = !cfg.server.password.is_empty();
    let mgr = manager::Manager::new(path.clone(), data_dir, cfg);
    if legacy_login {
        // The old login is now an account: take its password out of the file.
        mgr.config().save(&path)?;
    }
    remove_smart_search_files(&mgr);
    tokio::spawn(mgr.clone().housekeeping());
    tokio::spawn(mgr.clone().privacy_watch());
    tokio::spawn(mgr.monitor.clone().run());
    tokio::spawn(cloud::run(mgr.clone()));
    tokio::spawn(cloud::sweep_shared(mgr.clone()));
    tokio::spawn(archive::run(mgr.clone()));
    tokio::spawn(watchdog_ctl::run(mgr.clone()));
    #[cfg(windows)]
    if getffmpeg::MISSING.load(std::sync::atomic::Ordering::SeqCst) {
        tokio::spawn(getffmpeg::fetch_and_use(mgr.clone()));
    }
    tokio::spawn(scrub::run(mgr.clone()));
    tokio::spawn(hls::keep_indexed(mgr.clone()));
    tokio::spawn(finalize::run(mgr.clone()));
    tokio::spawn(discover::daily(mgr.clone()));
    tokio::spawn(identify::run(mgr.clone()));
    tokio::spawn(talkmix::run(mgr.clone()));
    tokio::spawn(notify::run(mgr.clone()));
    {
        // Collected email notifications (Settings → Notifications → Email → How often).
        let m = mgr.clone();
        tokio::spawn(mail::run_collected(move || m.config().notify.email));
    }
    // Home / Away / Night: a spoken warning or the siren when a person is seen (if the mode asks).
    tokio::spawn(siren::respond(mgr.clone()));
    tokio::spawn(presence::run(mgr.clone()));
    // Windows notifications, shown by the tray icon (tray.rs).
    if cfg!(windows) {
        tokio::spawn(desktop::run(mgr.clone()));
    }
    tokio::spawn(health::run(mgr.clone()));
    tokio::spawn(longlapse::run(mgr.clone()));
    tokio::spawn(mqtt::run(mgr.clone()));
    tokio::spawn(states::run(mgr.clone()));
    tokio::spawn(smart::run(mgr.clone()));
    tokio::spawn(digest::run(mgr.clone()));
    tokio::spawn(synopsis::run(mgr.clone()));
    tokio::spawn(heatmap::run(mgr.clone()));
    tokio::spawn(boxes::run(mgr.clone()));
    tokio::spawn(tracks::run(mgr.clone()));
    tokio::spawn(hooks::run(mgr.clone()));
    tokio::spawn(onvif_events::run(mgr.clone()));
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
    tokio::spawn(piper::keep_ready(mgr.clone()));
    tokio::spawn(prefetch::run(mgr.clone()));
    tokio::spawn(sound::run(mgr.clone()));
    tokio::spawn(clip::run(mgr.clone()));
    tokio::spawn(ptz_auto::run(mgr.clone()));
    tokio::spawn(rtmp::run(mgr.clone()));
    tokio::spawn(update::run(mgr.clone()));
    // go2rtc, when chosen as the streaming engine (Settings → System).
    tokio::spawn(go2rtc::run(mgr.clone()));
    tokio::spawn(infer::run(mgr.clone()));
    tokio::spawn(storage::watch_roots(mgr.clone()));
    if let Some(caps) = bench_later {
        tokio::spawn(ffmpeg::auto_in_background(mgr.clone(), caps));
    }

    let https_port = mgr.config().server.https_port;
    if https_port > 0 {
        let bind = listen.rsplit_once(':').map(|(h, _)| h.to_string()).unwrap_or_else(|| "0.0.0.0".into());
        tokio::spawn(tls::serve(mgr.clone(), bind, https_port));
    }
    let listener = tokio::net::TcpListener::bind(&listen)
        .await
        .with_context(|| format!("can't use {listen} for the web interface — is GAZE already running? (change [server] listen in the settings file to use another port)"))?;
    info!("web interface on http://{listen} for this computer; other devices are sent to https");
    let port = listen.rsplit(':').next().unwrap_or("8080");
    let cfg = mgr.config();
    if with_tray {
        tray::start(
            tray::TrayInfo {
                url: launch::local_url(port.parse().unwrap_or(8080), cfg.server.https_port),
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
        let url = launch::local_url(port.parse().unwrap_or(8080), mgr.config().server.https_port);
        let d = mgr.data_dir.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(800));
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
        res = axum::serve(listener, web::router(mgr.clone()).layer(axum::middleware::from_fn(web::https_only)).into_make_service_with_connect_info::<std::net::SocketAddr>()) => {
            if let Err(e) = res { error!("server error: {e}"); }
        }
        _ = shutdown_signal() => info!("shutting down"),
    }
    // Closing must not hang: whatever is still busy in the background (a long listing or copy on a slow network drive
    // that nothing can interrupt) would keep the program open for minutes while the runtime waits for it. Copies are
    // written under a temporary name and renamed, recordings are finished above, so ending after a few seconds loses nothing.
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_secs(6));
        warn!("closing took too long: ended with work still running (nothing is lost: copies are made under a temporary name)");
        std::process::exit(0);
    });
    mgr.shutdown().await;
    storage::flush_index();
    Ok(())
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
    let ctrl_c = tokio::signal::ctrl_c();
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("install SIGTERM handler");
        tokio::select! {
            _ = ctrl_c => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    let _ = ctrl_c.await;
}

/// Smart search (descriptions) was removed in 0.5.7: delete its models
/// (600 MB to 1.7 GB) and search indexes.
fn remove_smart_search_files(mgr: &manager::Manager) {
    let mut freed = 0u64;
    let mut remove = |p: std::path::PathBuf| {
        let size = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
        if std::fs::remove_file(&p).is_ok() {
            freed += size;
        }
    };
    if let Ok(rd) = std::fs::read_dir(mgr.data_dir.join("models")) {
        for e in rd.flatten() {
            if e.file_name().to_string_lossy().starts_with("clip-") {
                remove(e.path());
            }
        }
    }
    for c in mgr.cameras() {
        if let Ok(rd) = std::fs::read_dir(c.events.dir()) {
            for e in rd.flatten() {
                let n = e.file_name().to_string_lossy().to_string();
                if n.starts_with("smart") && n.ends_with(".jsonl") {
                    remove(e.path());
                }
            }
        }
    }
    if freed > 0 {
        tracing::info!("removed the old smart search files ({} MB freed)", freed / 1_048_576);
    }
}
