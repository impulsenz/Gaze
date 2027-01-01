//! The page's status (`/api/status`, and what changed in it for the web socket), the System page's readings, and the
//! log.

use super::*;

// ---------- status ----------

pub(super) fn device_kind(d: &str) -> &'static str {
    if d == "mobile" { "mobile" } else { "desktop" }
}

#[derive(Deserialize, Default)]
pub(super) struct DeviceQuery {
    /// "mobile" or "desktop": each has its own layout.
    #[serde(default)]
    pub(super) device: String,
}

pub(super) async fn status(State(m): App, user: Viewer, Query(dq): Query<DeviceQuery>) -> Response {
    Json(status_value(&m, &user, &dq.device).await).into_response()
}

/// Free and total space of a drive, and when that was read.
type DiskRead = (Instant, Option<(u64, u64)>);

/// A reading being taken.
type DiskReading = tokio::task::JoinHandle<Option<(u64, u64)>>;

/// The last known free and total space of the drive a folder is on, read again in the background when that is 30
/// seconds old (one read per folder at a time: on a network drive each is a trip to the NAS). Never waits for the
/// drive. With the reading, if this call started one.
fn disk_ask(dir: &std::path::Path) -> (Option<DiskRead>, Option<DiskReading>) {
    static KNOWN: std::sync::Mutex<Option<HashMap<PathBuf, DiskRead>>> = std::sync::Mutex::new(None);
    static READING: std::sync::Mutex<Option<std::collections::HashSet<PathBuf>>> = std::sync::Mutex::new(None);
    let had = KNOWN.locked().get_or_insert_with(Default::default).get(dir).copied();
    let due = had.is_none_or(|(at, _)| at.elapsed() > Duration::from_secs(30));
    let reading = (due && READING.locked().get_or_insert_with(Default::default).insert(dir.to_path_buf())).then(|| {
        let d = dir.to_path_buf();
        tokio::task::spawn_blocking(move || {
            // (The folder itself: a missing one is not reachable, not the free space of whatever disk holds its parent.)
            let v = if d.is_dir() { crate::sysmon::disk_space(&d) } else { None };
            KNOWN.locked().get_or_insert_with(Default::default).insert(d.clone(), (Instant::now(), v));
            READING.locked().get_or_insert_with(Default::default).remove(&d);
            v
        })
    });
    (had, reading)
}

/// Free space of a drive that can be slow or switched off (a NAS): the last known figure at once, so a drive that
/// doesn't answer never holds up the page.
fn disk_known(dir: &std::path::Path) -> Option<(u64, u64)> {
    disk_ask(dir).0.and_then(|(_, v)| v)
}

/// The same for the recordings drive, whose very first reading is waited for (half a second at most): a page opened
/// right after GAZE started has it at once, unless the drive is slow.
async fn recordings_disk(dir: &std::path::Path) -> Option<(u64, u64)> {
    match disk_ask(dir) {
        (Some((_, v)), _) => v,
        (None, Some(reading)) => tokio::time::timeout(Duration::from_millis(500), reading).await.ok()?.ok()?,
        (None, None) => None,
    }
}

/// The recordings' drive and `other_disks`, as last known.
pub fn all_disks(m: &Arc<Manager>, cfg: &Config) -> Vec<serde_json::Value> {
    let s = disk_known(&cfg.storage.dir);
    let mut v = vec![json!({"label": "Recordings", "free": s.map(|x| x.0), "total": s.map(|x| x.1)})];
    v.extend(other_disks(m, cfg));
    v
}

/// The hardware bar's other storage: deep storage, and where the backup goes: a folder or a NAS share, or a cloud
/// account (`cloud_space`). `reachable: false` until a first reading, and while it fails.
fn other_disks(m: &Arc<Manager>, cfg: &Config) -> Vec<serde_json::Value> {
    let mut v = Vec::new();
    let a = &cfg.storage.archive;
    let deep = (a.enabled && !a.dir.as_os_str().is_empty()).then(|| a.dir.clone());
    if let Some(d) = &deep {
        v.push(("Deep storage", d.clone()));
    }
    let b = cfg.cloud.remote.trim();
    // (With Google Drive or OneDrive connected, `remote` is only what was used before.)
    let folder = crate::cloudlink::Service::of(&cfg.cloud.service).is_none() && crate::cloud::is_local(b);
    if cfg.cloud.enabled && folder && deep.as_deref() != Some(std::path::Path::new(b)) {
        v.push(("Backup", PathBuf::from(b)));
    }
    v.into_iter()
        .map(|(label, d)| {
            let s = disk_known(&d);
            json!({"label": label, "path": d.display().to_string(), "free": s.map(|x| x.0), "total": s.map(|x| x.1), "reachable": s.is_some()})
        })
        .chain(cloud_space(m, &cfg.cloud))
        .collect()
}

/// A backup to Google Drive, OneDrive or with rclone: the room in the account. `cloud`: "asking" until it answered for the
/// first time, "ok", or "failed". (Nothing for FTP, which can't be asked.)
fn cloud_space(m: &Arc<Manager>, c: &crate::config::CloudConfig) -> Option<serde_json::Value> {
    use crate::cloudlink::Service;
    let service = Service::of(&c.service);
    // (A connected account also takes what is backed up by hand, with the backup itself off.)
    if !(c.enabled || service.is_some()) || crate::cloud::folder(c).is_some() || (service.is_none() && crate::ftp::is_ftp(&c.remote)) {
        return None;
    }
    crate::cloud::place(c)?;
    let known = crate::cloud::space_known(m, c);
    let s = known.flatten().unwrap_or_default();
    Some(
        json!({"label": service.map_or("Backup", Service::name), "path": crate::cloud::destination_name(c), "cloud": match known { None => "asking", Some(None) => "failed", _ => "ok" },
        "google": service == Some(Service::Google), "free": s.free, "used": s.used, "total": s.total, "reachable": known.flatten().is_some()}),
    )
}

/// Whether a camera sends sound, on its main or sub-stream: None until its streams are known.
fn has_sound(c: &crate::manager::CameraRuntime) -> Option<bool> {
    let main = c.relay_main.audio();
    let sub = if c.cfg.has_sub() { c.relay_sub.audio() } else { Some(String::new()) };
    let yes = |a: &Option<String>| a.as_deref().is_some_and(|a| !a.is_empty());
    if yes(&main) || yes(&sub) {
        Some(true)
    } else if main.is_some() && sub.is_some() {
        Some(false)
    } else {
        None
    }
}

/// What the page needs to know about the system right now. Sent whole by `GET /api/status`, and
/// as changes (`json_patch`) over the live WebSocket.
pub(super) async fn status_value(m: &Arc<Manager>, user: &Viewer, device: &str) -> serde_json::Value {
    let cfg = m.config();
    let vis = visible(user);
    let admin = user.as_ref().is_some_and(|u| u.role == crate::users::Role::Admin);
    let disk = recordings_disk(&cfg.storage.dir).await;
    let mut dashboard = user.as_ref().and_then(|u| m.users.layout(&u.username, device_kind(device))).unwrap_or(cfg.dashboard.clone());
    // (Not a word of cameras this user may not see.)
    for c in cfg.cameras.iter().filter(|c| !sees(&vis, &c.id)) {
        dashboard.remove_camera(&c.id);
    }
    let cameras: Vec<_> = m
        .cameras()
        .iter()
        .filter(|c| sees(&vis, &c.cfg.id))
        .map(|c| {
            // Options that change without a restart come from the current config.
            let cur = cfg.cameras.iter().find(|x| x.id == c.cfg.id).unwrap_or(&c.cfg);
            // (Why a stream fails names this computer's networks, and is put right in the settings: for admins.)
            let stream = |r: &crate::relay::Relay| {
                let s = r.status();
                crate::relay::RelayStatus { hint: s.hint.filter(|_| admin), ..s }
            };
            json!({
                "osd": cur.osd,
                "view": cur.view,
                // (By how much its picture is turned, clockwise. `info` has its sizes as the camera sends them.)
                "rotate": c.cfg.rotate,
                "ptz": cur.ptz.enabled,
                "id": c.cfg.id,
                "name": c.cfg.name,
                // The other GAZE server it belongs to, and whether its footage is there.
                "site": crate::remote::from_where(&cfg, cur).map(|(s, _)| &s.id),
                "there": cur.remote.is_some(),
                "enabled": c.cfg.enabled,
                // What the mode has it do now ("private", "norecord", ""), and in each mode.
                "mode_use": c.mode_use,
                "mode_uses": cur.mode_use,
                // Switched to private: by whom, and since when.
                "private_by": cfg.private.get(&c.cfg.id),
                "record_mode": c.cfg.record_mode,
                "has_sub": c.cfg.has_sub(),
                // Whether it sends sound (null until its streams are known): the page gets sound ready only where there is some.
                "has_sound": has_sound(c),
                // A "sub-stream 24/7" mode that is in fact recording HD, and why.
                "record_check": c.cfg.sub_recording_problem((c.relay_main.info().and_then(|i| i.height), c.cfg.has_sub().then(|| c.relay_sub.info().and_then(|i| i.height)).flatten())),
                // What it alerts on (the Alerts filter offers these).
                "watch": cur.detect.objects,
                "snoozed_until": crate::notify::snoozed_until(&c.cfg.id),
                "camera_events": crate::onvif_events::status(&c.cfg.id),
                "streaming": crate::rtmp::status(&c.cfg.id),
                "alerts_on": alert_kinds(cur, &cfg),
                "talk": c.cfg.talk,
                "talk_chime": c.cfg.talk_chime,
                "sound": c.cfg.live_sound,
                "url": mask_url(&c.cfg.url),
                "transcode": c.cfg.reencode(),
                "detection": c.cfg.detection_enabled(),
                "ai": cur.detect.ai,
                "recorder": c.recorder.as_ref().map(|r| r.status()),
                "buffer": c.buffer_recorder.as_ref().map(|r| r.status()),
                "detect": c.detector().map(|d| d.status()),
                "live_fps": { "sub": c.live_sub.fps(), "main": c.live_main.fps() },
                "viewers": c.live_sub.viewers() + c.live_main.viewers(),
                "info": { "main": c.relay_main.info(), "sub": c.relay_sub.info() },
                "streams": {
                    "main": stream(&c.relay_main),
                    "sub": c.cfg.has_sub().then(|| stream(&c.relay_sub)),
                },
            })
        })
        .collect();
    let (warnings, errors) = logs::buffer().problems_since(Local::now() - crate::clock::Duration::hours(1));
    let upd = crate::update::status();
    json!({
        "name": cfg.server.name,
        "version": env!("CARGO_PKG_VERSION"),
        // Different on every start of GAZE: open pages reload when it changes.
        "boot": boot_id(),
        "uptime_seconds": m.started.elapsed().as_secs(),
        "display": cfg.display,
        "live": cfg.live,
        // The user's own layout for this kind of device (else the shared one).
        "mode": { "current": cfg.modes.current, "effective": cfg.mode_now(), "modes": cfg.modes },
        "dashboard": dashboard,
        "me": user.as_ref().map(|u| crate::users::Me { expires: u.expires, username: u.username.clone(), role: u.role, two_step: u.two_step(), cameras: u.cameras.clone(), faces: u.may_confirm_faces() }),
        "cameras": cameras,
        "ai": m.ai.get().status(),
        // Where the AI models run (GPU or processor, and why).
        "ai_device": crate::infer::status(),
        // A newer GAZE (for the notice at the top; admins only use it).
        "update": {"available": upd.available, "latest": upd.latest, "state": upd.state,
            "done": upd.done, "total": upd.total, "error": upd.error, "published": upd.published},
        // Downloads in progress (AI models, updates), for the header.
        "downloads": crate::jobs::list().into_iter()
            .filter(|j| j.kind == "download" && j.finished.is_none())
            .map(|j| json!({"title": j.title, "done": j.done, "total": j.total}))
            .collect::<Vec<_>>(),
        // (Only of the cameras this user may see.)
        "alerts_unseen": library::unseen_count(m, vis.as_deref()),
        "say_phrases": m.config().tts.phrases,
        "ffmpeg_missing": crate::getffmpeg::MISSING.load(std::sync::atomic::Ordering::SeqCst),
        // (Names a folder of this computer: admins only.)
        "ffmpeg_trouble": user.as_ref().is_none_or(|u| u.role == crate::users::Role::Admin).then(|| crate::getffmpeg::trouble(&m.data_dir)).flatten(),
        "storage_unreachable": storage::unreachable(),
        "service": crate::winservice::installed(),
        "sirens": crate::siren::running(),
        // A backup destination is set up (Settings → Backup): alert cards offer ☁ (yes or no only).
        "cloud_backup": crate::cloud::has_destination(&cfg.cloud),
        "timelapse": crate::picturelog::enabled(),
        "timelapse_seconds": crate::picturelog::seconds(),
        // Learned states: changes when an answer does (the page then asks for them at once).
        "states_v": m.states.changes(),
        "safe_mode": Config::safe_mode(),
        // The other GAZE servers that some of these cameras belong to (the Live page has a heading for each).
        "sites": cfg.remotes.iter()
            .filter(|r| cameras.iter().any(|c| c["site"] == r.id.as_str()))
            .map(|r| { let why = crate::remote::trouble(r); json!({"id": r.id, "name": r.name, "ok": why.is_none(), "error": why.filter(|_| admin)}) })
            .collect::<Vec<_>>(),
        "safe_mode_good_copy": Config::safe_mode().is_some() && m.cfg_path.with_extension("toml.good").is_file(),
        "safe_mode_recording": Config::safe_mode_on_good_copy(),
        "new_cameras": if admin { m.new_cameras.locked().len() } else { 0 },
        "problems": { "warnings": warnings, "errors": errors, "error_ids": logs::buffer().error_ids_since(Local::now() - crate::clock::Duration::days(1)) },
        "monitor": m.monitor.current(),
        "disk": disk.map(|(free, total)| json!({"free": free, "total": total})),
        "other_disks": other_disks(m, &cfg),
        // Deep storage on another computer (a NAS): only then is "loading from deep storage" said.
        "deep_remote": cfg.storage.archive.enabled && (!cfg.storage.archive.user.trim().is_empty() || storage::is_network_path(&cfg.storage.archive.dir)),
        // The watchdog (Windows): in the title bar, red with a button to start it when it is down.
        "watchdog": crate::watchdog_ctl::summary(&m.data_dir),
    })
}

/// The kinds of alert a camera can raise, for the Alerts page's filter.
fn alert_kinds(c: &CameraConfig, cfg: &crate::config::Config) -> Vec<&'static str> {
    let (d, ai) = (&c.detect, &cfg.ai);
    let mut k = Vec::new();
    if !c.enabled {
        return k;
    }
    if d.motion && d.alert_on_motion() {
        k.push("motion");
    }
    if d.ai {
        if d.packages {
            k.push("package");
        }
        if ai.faces && d.objects.iter().any(|o| o == "person") {
            k.push("face");
        }
        let vehicles = ["vehicle", "car", "truck", "bus", "motorcycle"];
        if ai.plates && d.objects.iter().any(|o| vehicles.contains(&o.as_str())) {
            k.push("plate");
        }
    }
    if c.sound.enabled && !c.sound.kinds.is_empty() {
        k.push("sound");
    }
    if cfg.mqtt.events.iter().any(|e| e.cameras.contains(&c.id)) {
        k.push("event");
    }
    k
}

/// What changed from `old` to `new`, for the page to apply (None: nothing). Objects: only the keys that
/// changed (a key that went away becomes null); a list of things with an `id` (the cameras): `~ids` (the
/// order) and `~set` (each one that changed, as a patch, or whole when new); anything else that changed: whole.
pub(super) fn json_patch(old: &serde_json::Value, new: &serde_json::Value) -> Option<serde_json::Value> {
    use serde_json::{Map, Value};
    match (old, new) {
        (Value::Object(a), Value::Object(b)) => {
            let mut out = Map::new();
            for (k, v) in b {
                match a.get(k) {
                    Some(o) => {
                        if let Some(p) = json_patch(o, v) {
                            out.insert(k.clone(), p);
                        }
                    }
                    None => {
                        out.insert(k.clone(), v.clone());
                    }
                }
            }
            for k in a.keys().filter(|k| !b.contains_key(*k)) {
                out.insert(k.clone(), Value::Null);
            }
            (!out.is_empty()).then_some(Value::Object(out))
        }
        (Value::Array(a), Value::Array(b)) => {
            let ids = |v: &Vec<Value>| -> Option<Vec<String>> { v.iter().map(|x| x.get("id")?.as_str().map(String::from)).collect() };
            match (ids(a), ids(b)) {
                (Some(ia), Some(ib)) if !ib.is_empty() => {
                    let mut set = Map::new();
                    for (id, nv) in ib.iter().zip(b) {
                        match ia.iter().position(|x| x == id).map(|i| &a[i]) {
                            Some(ov) => {
                                if let Some(p) = json_patch(ov, nv) {
                                    set.insert(id.clone(), p);
                                }
                            }
                            None => {
                                set.insert(id.clone(), nv.clone());
                            }
                        }
                    }
                    (ia != ib || !set.is_empty()).then(|| json!({ "~ids": ib, "~set": set }))
                }
                _ => (old != new).then(|| new.clone()),
            }
        }
        _ => (old != new).then(|| new.clone()),
    }
}

// ---------- System ----------

pub(super) async fn system(State(m): App) -> Response {
    let cfg = m.config();
    let caps = ffmpeg::capabilities(&cfg.server.ffmpeg_path).await;
    Json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "config_path": m.cfg_path,
        "data_dir": m.data_dir,
        "storage_dir": crate::fsbrowse::full_path(&cfg.storage.dir),
        "log_file": logs::buffer().file_path(),
        "listen": m.bound_listen,
        "https_port": cfg.server.https_port,
        "go2rtc": crate::go2rtc::status(),
        "addresses": local_addresses(),
        "uptime_seconds": m.started.elapsed().as_secs(),
        "capabilities": caps,
        "ai_objects": crate::ai::MAIN_OBJECTS,
        "ai_more": ai_more(&m),
    }))
    .into_response()
}

/// This computer's network (IPv4) addresses, main one first.
pub fn local_addresses() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    // Every network adapter's address (a computer can be on several
    // networks, e.g. 192.168.1.x and 192.168.5.x).
    for i in if_addrs::get_if_addrs().unwrap_or_default() {
        let ip = i.ip();
        if ip.is_ipv4() && !ip.is_loopback() && !ip.is_unspecified() && !out.contains(&ip.to_string()) {
            out.push(ip.to_string());
        }
    }
    // The address used to reach other networks (no packet is sent).
    for probe in ["8.8.8.8:80", "192.168.1.1:80", "10.0.0.1:80"] {
        if let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0")
            && sock.connect(probe).is_ok()
            && let Ok(a) = sock.local_addr()
        {
            let ip = a.ip().to_string();
            if !a.ip().is_loopback() && !a.ip().is_unspecified() && !out.contains(&ip) {
                out.push(ip);
            }
        }
    }
    out
}

fn default_range() -> i64 {
    3600
}

#[derive(Deserialize)]
pub(super) struct MonitorQuery {
    #[serde(default = "default_range")]
    range: i64,
}

pub(super) async fn monitor(State(m): App, Query(q): Query<MonitorQuery>) -> Response {
    let range = q.range.clamp(300, 30 * 86_400);
    Json(json!({ "current": m.monitor.current(), "history": m.monitor.history(range, 360), "range": range })).into_response()
}

/// This moment's CPU, RAM and GPU (System page, every second).
pub(super) async fn monitor_now(State(m): App) -> Response {
    // With the recordings drive's free space, for the hardware bar.
    let mut v = serde_json::to_value(m.monitor.current()).unwrap_or_default();
    if let Some((free, total)) = recordings_disk(&m.config().storage.dir).await {
        v["disk_free"] = json!(free);
        v["disk_total"] = json!(total);
    }
    v["other_disks"] = json!(other_disks(&m, &m.config()));
    Json(v).into_response()
}

pub(super) async fn usage(State(m): App, user: Viewer) -> Response {
    let mut u = m.usage();
    let admin = user.as_ref().is_none_or(|x| x.role == crate::users::Role::Admin);
    if let Some(v) = visible(&user) {
        u.cameras.retain(|c| v.contains(&c.usage.camera));
        for l in &mut u.locations {
            l.cameras.retain(|c| v.contains(c));
        }
        u.locations.retain(|l| !l.cameras.is_empty());
    }
    if !admin {
        for c in &mut u.cameras {
            c.usage.dir = PathBuf::new();
        }
        for l in &mut u.locations {
            l.path = PathBuf::new();
        }
    }
    Json(u).into_response()
}

/// Alerts per hour for each camera over the last day (System → Recording
/// per camera).
pub(super) async fn activity(State(m): App, user: Viewer) -> Response {
    let vis = visible(&user);
    let to = Local::now();
    let from = to - crate::clock::Duration::hours(24);
    let list: Vec<_> = m
        .cameras()
        .into_iter()
        .filter(|c| sees(&vis, &c.cfg.id))
        .map(|c| {
            let a = crate::events::activity_per_hour(&c.events.between(from, to), 24.0);
            json!({"camera": c.cfg.id, "name": c.cfg.name, "alerts": a.alerts, "motion": a.motion, "vehicles": a.vehicles, "people": a.people})
        })
        .collect();
    Json(list).into_response()
}

// ---------- the log ----------

#[derive(Deserialize)]
pub(super) struct CameraLogQuery {
    /// "camera" (what the camera itself reported), "alert", "system" (connection, recording …) or all.
    #[serde(default)]
    kind: String,
    #[serde(default)]
    q: String,
    #[serde(default)]
    limit: Option<usize>,
}

/// One camera's log: what the camera itself reported (ONVIF) with the lines
/// of the system log about this camera, newest last. Admin only (the path
/// ends in `/log`).
pub(super) async fn camera_log(State(m): App, Path(id): Path<String>, Query(q): Query<CameraLogQuery>) -> Response {
    let c = camera!(m, id);
    let limit = q.limit.unwrap_or(300).clamp(1, 1000);
    let kind = q.kind.as_str();
    let mut out: Vec<(DateTime<Local>, serde_json::Value)> = Vec::new();
    if matches!(kind, "" | "camera" | "connection") {
        for e in crate::camlog::list(&c.cfg.id, (!kind.is_empty()).then_some(kind), Some(&q.q), limit) {
            out.push((e.time, json!({ "time": e.time, "kind": e.kind, "level": "info", "topic": e.topic, "message": e.message })));
        }
    }
    if matches!(kind, "" | "alert" | "system" | "connection") {
        let want = match kind {
            "alert" => Some("event"),
            "system" | "connection" => Some("system"),
            _ => None,
        };
        let sys = logs::buffer().query(&LogQuery {
            level: Some("info".into()),
            kind: want.map(String::from),
            camera: Some(c.cfg.name.clone()),
            q: Some(q.q.clone()),
            limit: Some(limit),
            ..Default::default()
        });
        for e in sys {
            let message = e.message.split_once("] ").map(|x| x.1.to_string()).unwrap_or(e.message.clone());
            out.push((
                e.time,
                json!({ "id": e.id, "more": e.more, "time": e.time, "kind": if e.kind == "event" { "alert" } else { "system" }, "level": e.level, "message": message }),
            ));
        }
    }
    out.sort_by_key(|x| x.0);
    let skip = out.len().saturating_sub(limit);
    Json(json!({ "camera": c.cfg.name, "own_detection": c.cfg.onvif_events, "entries": out.into_iter().skip(skip).map(|x| x.1).collect::<Vec<_>>() })).into_response()
}

pub(super) async fn get_logs(Query(q): Query<LogQuery>) -> Response {
    Json(logs::buffer().query(&q)).into_response()
}

/// Everything that helps to find out what is wrong, as one file (report.rs).
pub(super) async fn log_report(State(m): App, user: Viewer) -> Response {
    let mut now = status_value(&m, &user, "").await;
    match crate::report::make(&m, now["cameras"].take()).await {
        Ok(path) => send_made(path, format!("GAZE-report-{}.zip", Local::now().format("%Y-%m-%d-%H%M"))).await,
        Err(e) => bad(e),
    }
}

pub(super) async fn download_logs(req: Request) -> Response {
    match logs::buffer().file_path() {
        Some(p) => serve_file(p, req, Some("nvr.log".into()), true).await,
        None => err(StatusCode::NOT_FOUND, "no log file"),
    }
}
