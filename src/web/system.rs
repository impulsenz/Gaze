//! GAZE itself: updates, its tasks, the watchdog, drives, uninstalling.

use super::*;

// ---------- updates ----------

pub(super) async fn update_status() -> Response {
    Json(crate::update::status()).into_response()
}

pub(super) async fn update_check(State(m): App) -> Response {
    match crate::update::check(&crate::update::repo(&m.config().update)).await {
        Ok(s) => Json(s).into_response(),
        Err(e) => bad(e),
    }
}

/// Download and install the newest version, then restart (in the
/// background; the page follows along with /api/update).
/// With `{"tag": "v1.0.30"}`: that version instead (older or newer, from
/// "Other versions"), with the same checks.
pub(super) async fn update_install(State(m): App, body: Option<Json<serde_json::Value>>) -> Response {
    let tag = body.and_then(|Json(b)| b["tag"].as_str().map(String::from));
    if tag.is_none() && !crate::update::status().available {
        return err(StatusCode::BAD_REQUEST, "no update available");
    }
    if crate::update::status().state != "idle" {
        return err(StatusCode::CONFLICT, "an update is already in progress");
    }
    if let Some(t) = &tag
        && let Err(e) = crate::update::can_install(t)
    {
        return bad(e);
    }
    tokio::spawn(async move {
        let r = match &tag {
            Some(t) => crate::update::install_version(&m, t).await,
            None => crate::update::install(&m).await,
        };
        if let Err(e) = r {
            tracing::warn!("update failed: {e:#}");
        }
    });
    done()
}

/// The releases on GitHub with their dates, to install another version.
pub(super) async fn update_releases(State(m): App) -> Response {
    match crate::update::releases(&crate::update::repo(&m.config().update)).await {
        Ok(r) => Json(json!({"releases": r, "current": crate::update::VERSION})).into_response(),
        Err(e) => bad(e),
    }
}

/// What's new in the running version: its section of the changelog
/// (built into GAZE), shown once after an update.
pub(super) async fn whats_new() -> Response {
    const LOG: &str = include_str!("../../CHANGELOG.md");
    let version = env!("CARGO_PKG_VERSION");
    let head = format!("## {version} ");
    let text = LOG
        .split("\n## ")
        .map(|s| format!("## {s}"))
        .find(|s| s.starts_with(&head) || s.starts_with(&format!("#{head}")))
        .map(|s| s.lines().skip(1).collect::<Vec<_>>().join("\n").trim().to_string())
        .unwrap_or_default();
    Json(json!({ "version": version, "text": text })).into_response()
}

/// Restart GAZE (the user menu's "Restart GAZE"; administrators only: see `allowed`).
pub(super) async fn restart_server(user: Viewer) -> Response {
    let who = user.as_ref().map_or_else(|| "someone".into(), |u| u.username.clone());
    tracing::warn!("GAZE restarting (asked for by {who})");
    // (A moment for this answer to reach the browser first.)
    tokio::spawn(async {
        tokio::time::sleep(Duration::from_millis(700)).await;
        if !crate::update::restart_now() {
            tracing::warn!("couldn't restart GAZE from here");
        }
    });
    done()
}

// ---------- tasks ----------

/// Settings → Performance & tasks → "What runs where": every part that can use
/// the graphics card, and where it runs now (and why, when it's the processor).
pub(super) async fn where_work_runs(State(m): App) -> Response {
    let cfg = m.config();
    let hw = &cfg.hardware;
    let gpu_dec = hw.hwaccel != "none";
    let no_dec = if hw.auto { "no GPU video decoder worked on this computer (checked at start-up)" } else { "GPU video decoding is off in Settings → Performance & tasks" };
    let cams: Vec<_> = m
        .cameras()
        .iter()
        .map(|c| {
            let live_main = c.live_main.on_gpu();
            let live_sub = c.cfg.has_sub() && c.live_sub.on_gpu();
            let det = c.detector().map(|d| d.status().gpu_decoding);
            json!({
                "name": c.cfg.name,
                "live_hd": live_main,
                "live_small": if c.cfg.has_sub() { Some(live_sub) } else { None },
                "detection": det,
            })
        })
        .collect();
    Json(json!({
        "ai_device": crate::infer::status(),
        "ai_wanted": crate::infer::use_gpu(),
        "models": crate::infer::placed(),
        "video": {
            "auto": hw.auto,
            "decoder": hw.hwaccel,
            "encoder": hw.resolved_encoder(),
            "small_on_gpu": hw.gpu_substreams,
            "why_not": if gpu_dec { None } else { Some(no_dec) },
        },
        "cameras": cams,
    }))
    .into_response()
}

pub(super) async fn jobs_list(State(m): App, user: Viewer) -> Response {
    // Task titles name cameras, cases and shared files: an account limited to
    // some cameras sees no tasks (its own downloads are under Downloads).
    if visible(&user).is_some() {
        return Json(json!({"jobs": [], "waiting": {"identify": 0}, "paused": []})).into_response();
    }
    // Alerts still waiting for the background AI.
    let cfg = m.config();
    let now = Local::now();
    let mut identify = 0;
    if cfg.ai.faces || cfg.ai.plates {
        let week = now - crate::clock::Duration::days(7);
        for c in m.cameras() {
            identify += c.events.count_between(week, now, |e| {
                !e.identified && e.start > week && e.boxes.iter().any(|b| ["person", "vehicle", "car", "truck", "bus", "motorcycle"].contains(&b.label.as_str()))
            });
        }
    }
    Json(json!({
        "jobs": crate::jobs::list(),
        "waiting": {"identify": identify},
        "paused": crate::jobs::paused(),
    }))
    .into_response()
}

/// Tasks → Cancel (administrators): the task stops where it is and removes what it left half made.
pub(super) async fn jobs_cancel(user: Viewer, Path(id): Path<u64>) -> Response {
    let title = crate::jobs::list().into_iter().find(|j| j.id == id).map(|j| j.title).unwrap_or_default();
    match crate::jobs::cancel(id) {
        Ok(()) => {
            tracing::info!("task “{title}” cancelled{}", if who(&user).0.is_empty() { String::new() } else { format!(" by {}", who(&user).0) });
            Json(json!({"cancelling": true})).into_response()
        }
        Err(why) => err(StatusCode::CONFLICT, why),
    }
}

#[derive(Deserialize)]
pub(super) struct PauseReq {
    /// "ai", "previews", "cloud", "maintenance", or "all".
    kind: String,
    paused: bool,
}

/// Pause a kind of background work to lighten the load, until resumed.
pub(super) async fn jobs_pause(Json(r): Json<PauseReq>) -> Response {
    if r.kind == "all" {
        for k in crate::jobs::PAUSABLE {
            crate::jobs::set_paused(k, r.paused);
        }
    } else if !crate::jobs::set_paused(&r.kind, r.paused) {
        return err(StatusCode::BAD_REQUEST, "this kind of task can't be paused");
    }
    tracing::info!("background work {:?} {}", r.kind, if r.paused { "paused" } else { "resumed" });
    Json(json!({ "paused": crate::jobs::paused() })).into_response()
}

// ---------- made again, or deleted ----------

/// Look for faces and number plates in the alerts of the last `days` again,
/// e.g. after teaching GAZE new people.
pub(super) async fn reidentify(State(m): App, Json(r): Json<RefreshPictures>) -> Response {
    let cfg = m.config();
    if !(cfg.ai.faces || cfg.ai.plates) {
        return err(StatusCode::BAD_REQUEST, "Faces & plates are off (Settings → People & vehicles)");
    }
    let since = Local::now() - crate::clock::Duration::days(r.days.clamp(1, 7));
    let mut n = 0;
    for c in m.cameras() {
        for e in c.events.between(since, Local::now()) {
            if !e.identified {
                continue;
            }
            crate::identify::forget_identity(&c.events, e);
            n += 1;
        }
    }
    Json(json!({"ok": true, "message": format!("{n} alert(s) will be checked for faces and plates again (see the list below)")})).into_response()
}

/// Throw away all scrub / time-lapse previews and make those of the last
/// 24 hours again (older ones are made when looked at).
pub(super) async fn rebuild_previews(State(m): App) -> Response {
    if !crate::picturelog::enabled() {
        return err(StatusCode::BAD_REQUEST, "time-lapse previews are switched off");
    }
    // (Thousands of small files: not on a thread that serves the page.)
    let folders = m.cameras().into_iter().flat_map(|c| {
        let small = [c.dir.clone(), storage::timeline_dir(&c.dir), c.events.dir().to_path_buf()].map(|d| d.join(".thumbs"));
        small.into_iter().chain([crate::scrub::dir(&c.dir)]).collect::<Vec<_>>()
    });
    let folders: Vec<PathBuf> = folders.collect();
    let removed = tokio::task::spawn_blocking(move || folders.iter().filter(|d| d.is_dir() && std::fs::remove_dir_all(d).is_ok()).count()).await.unwrap_or(0);
    tracing::info!("previews cleared ({removed} folder(s)); making them again");
    crate::scrub::forget();
    crate::scrub::rebuild_now();
    Json(json!({"ok": true, "message": "Previews cleared — being made again, newest first (see Tasks)"})).into_response()
}

#[derive(Deserialize)]
pub(super) struct RefreshPictures {
    #[serde(default = "seven")]
    days: i64,
}

fn seven() -> i64 {
    7
}

/// Alert pictures again, from the full-quality recordings.
pub(super) async fn refresh_alert_pictures(State(m): App, Json(r): Json<RefreshPictures>) -> Response {
    tokio::spawn(crate::identify::refresh_pictures(m, r.days.clamp(1, 90)));
    Json(json!({"ok": true, "message": "Making sharper alert pictures from the recordings (see Tasks)"})).into_response()
}

/// Delete all saved footage (for testing): every recording, timeline copy,
/// alert with its clip and pictures, and the cached previews, for every
/// camera; footage in deep storage; and everything made from it or kept beside
/// it (time-lapse, long-term time-lapse, heat maps, AI boxes, floor-plan walks,
/// summaries, the record of learned states' changes, the parcel log).
/// Settings, cameras, known people and vehicles, taught states (with their
/// examples) and Evidence Locker cases stay. The file each camera is writing
/// right now is left alone (it's still open).
pub(super) async fn delete_all_footage(State(m): App) -> Response {
    crate::vstore::close_all();
    let res = tokio::task::spawn_blocking(move || {
        let (mut files, mut bytes, mut alerts) = (0u64, 0u64, 0usize);
        // Files still being written (Windows won't delete an open file): left, and counted.
        let mut open_now = 0usize;
        let busy = |p: &std::path::Path| std::fs::metadata(p).and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().unwrap_or_default() < Duration::from_secs(20));
        // Every camera's alerts, also cameras that aren't running — except
        // those locked in an Evidence Locker case.
        let locked_ev = |cam: &str, e: &crate::events::Event| crate::cases::locks_event(cam, &e.id).is_some() || crate::cases::locks_time(cam, e.start, e.end).is_some();
        let mut kept = 0usize;
        for (cam, store) in m.event_stores() {
            alerts += store.remove_where(|e| !locked_ev(&cam, e));
            kept += store.all().len();
        }
        // Where each camera's footage on this computer starts (the newest file in deep storage ends there at the latest).
        let local_from: HashMap<String, DateTime<Local>> = m.cameras().iter().filter_map(|c| Some((c.cfg.id.clone(), storage::list(&c.dir).last()?.start))).collect();
        for c in m.cameras() {
            let _ = std::fs::remove_dir_all(crate::talkmix::talk_dir(&c.dir));
            // Files of locked footage stay: recordings covering a locked
            // time, and the pictures and clips of locked alerts.
            let mut keep: std::collections::HashSet<PathBuf> = Default::default();
            for dir in [c.dir.clone(), storage::timeline_dir(&c.dir)] {
                for r in storage::list(&dir) {
                    if crate::cases::locks_time(&c.cfg.id, r.start, r.end).is_some() {
                        keep.insert(dir.join(&r.name));
                    }
                }
            }
            for e in c.events.all() {
                for f in e.files() {
                    keep.insert(c.events.dir().join(f));
                }
            }
            for dir in [c.dir.clone(), storage::timeline_dir(&c.dir), c.events.dir().to_path_buf()] {
                if keep.is_empty() {
                    let _ = std::fs::remove_dir_all(dir.join(".thumbs"));
                }
                let Ok(rd) = std::fs::read_dir(&dir) else {
                    continue;
                };
                for e in rd.flatten() {
                    let p = e.path();
                    let ext = p.extension().and_then(|x| x.to_str()).unwrap_or("");
                    // Pictures always; video files unless being written right now.
                    if !p.is_file() || !["mp4", "jpg", "ts", "part"].contains(&ext) || keep.contains(&p) {
                        continue;
                    }
                    if ext != "jpg" && busy(&p) {
                        open_now += 1;
                        continue;
                    }
                    let size = e.metadata().map_or(0, |m| m.len());
                    if std::fs::remove_file(&p).is_ok() {
                        files += 1;
                        bytes += size;
                    }
                }
            }
        }
        // Footage moved to deep storage (not what an Evidence Locker case holds): every camera's folder there, also
        // a camera whose deep storage is off now, or all of it switched off after footage had moved (before, that
        // footage was left and still showed).
        let cfg = m.config();
        let mut deep = 0u64;
        let mut unreachable: Vec<String> = Vec::new();
        let deep_root = cfg.storage.archive.dir.clone();
        for c in m.cameras() {
            let dest = match cfg.archive_for(&c.cfg) {
                Some(plan) => plan.dest,
                None if !deep_root.as_os_str().is_empty() => match cfg.camera_dir(&c.cfg).file_name() {
                    Some(n) => deep_root.join(n),
                    None => continue,
                },
                None => continue,
            };
            if !dest.is_dir() {
                // Not there: nothing moved yet, or the network drive can't be reached (then its footage stays).
                if cfg.archive_for(&c.cfg).is_some() && !deep_root.is_dir() {
                    unreachable.push(c.cfg.name.clone());
                }
                continue;
            }
            let mut kept_here = false;
            // (Each file's real end: a file copied by an older version carries the time of the copy, which would
            // make it seem to reach into a time a case holds.)
            let mut recs = storage::list_fresh(&dest);
            storage::trim_ends(&mut recs);
            if let (Some(newest), Some(from)) = (recs.first_mut(), local_from.get(&c.cfg.id)) {
                newest.end = newest.end.min(*from).max(newest.start);
            }
            for r in recs {
                if crate::cases::locks_time(&c.cfg.id, r.start, r.end).is_some() {
                    kept_here = true;
                    continue;
                }
                bytes += r.size;
                if storage::delete_recording(&dest, &r.name).is_ok() {
                    files += 1;
                    deep += 1;
                }
            }
            storage::flush_pending_thumbs();
            // The previews kept beside the footage in deep storage (also those of files deleted long ago).
            if !kept_here {
                let _ = std::fs::remove_dir_all(dest.join(".thumbs"));
            }
        }
        // Footage of cameras that were removed.
        let gone = crate::removed::all(&cfg);
        for r in &gone {
            let d = crate::removed::delete_footage(&cfg, r);
            files += d.files;
            bytes += d.bytes;
            kept += d.locked as usize;
            open_now += d.busy as usize;
            if d.unreachable {
                unreachable.push(r.name.clone());
            }
        }
        storage::forget_index();
        // Everything made from the footage: the time-lapse pictures for scrubbing, the long-term time-lapse,
        // heat maps, AI boxes, floor-plan walks, daily summaries and the caches of what was indexed. Settings, cameras, people,
        // taught states and Evidence Locker cases stay.
        let mut data = 0usize;
        // (Every camera in the settings, also ones that are switched off, and folders of removed cameras.)
        let mut dirs: Vec<PathBuf> = cfg.cameras.iter().map(|c| cfg.camera_dir(c)).collect();
        dirs.extend(m.cameras().iter().map(|c| c.dir.clone()));
        dirs.extend(gone.into_iter().map(|r| r.dir));
        dirs.sort();
        dirs.dedup();
        // In this order: the live pictures the time-lapse is made from first (it is put together from them again every
        // few seconds), then what the builder holds in memory, then the pages, then the memory once more (a hour it
        // was writing at that moment).
        for d in &dirs {
            let _ = std::fs::remove_dir_all(d.join(".thumbs").join("live"));
        }
        crate::scrub::forget();
        for d in &dirs {
            if std::fs::remove_dir_all(crate::scrub::dir(d)).is_ok() {
                data += 1;
            }
        }
        crate::scrub::forget();
        let d = &m.data_dir;
        data += crate::heatmap::clear_all(d);
        data += crate::boxes::clear_all(d);
        data += m.tracks.delete_all();
        crate::tracks::reset();
        for sub in ["longlapse", "synopsis", "hlsidx", "heights"] {
            if std::fs::remove_dir_all(d.join(sub)).is_ok() {
                data += 1;
            }
        }
        // The record of each learned state's changes (◆ on the timelines), pictures waiting to be sorted and the parcel log: the states, their
        // examples and the parcel settings stay. What an Evidence Locker case holds stays here too.
        let tomorrow = Local::now() + crate::clock::Duration::days(1);
        let changes = m.states.tidy_history(|_| Some(tomorrow));
        m.things.tidy_history(|_| Some(tomorrow));
        for c in &cfg.cameras {
            let id = c.id.clone();
            crate::detect::tidy_parcel_history(&cfg.camera_dir(c), Some(tomorrow), |e| {
                crate::cases::locks_event(&id, &e.event).is_some() || crate::cases::locks_time(&id, e.at, e.at).is_some()
            });
        }
        storage::flush_pending_thumbs();
        // What is remembered of the folders goes too: the page's next look must not get the deleted files back.
        storage::forget_lists();
        storage::forget_index();
        (files, bytes, alerts, kept, deep, data, changes, open_now, unreachable)
    })
    .await;
    match res {
        Ok((files, bytes, alerts, kept, deep, data, changes, open_now, unreachable)) => {
            tracing::warn!(
                "all saved data deleted from the toolbar: {files} file(s) ({deep} in deep storage), {:.1} GB, {alerts} alert(s), {changes} learned-state change(s), {data} time-lapse / heat-map / summary folder(s)",
                bytes as f64 / 1e9
            );
            let mut locked = if kept > 0 { format!(" {kept} alert(s) and their footage locked in Evidence Locker cases were kept.") } else { String::new() };
            if open_now > 0 {
                locked += &format!(" The {open_now} file(s) the cameras are recording into right now stay (they're open); delete again once they're finished to remove them too.");
            }
            if !unreachable.is_empty() {
                locked += &format!(" Deep storage couldn't be reached for {}: its footage is still there.", unreachable.join(", "));
            }
            Json(json!({"ok": true, "message": format!(
                "Deleted {files} file(s) ({:.1} GB, {deep} of them in deep storage), {alerts} alert(s), {changes} learned-state change(s), and the time-lapse, heat maps, floor-plan walks, parcel log and summaries. Settings and taught states stay, and recording carries on.{locked}",
                bytes as f64 / 1e9
            )}))
            .into_response()
        }
        Err(e) => bad(anyhow::anyhow!(e)),
    }
}

// ---------- drives: their health (smart.rs), deep storage (archive.rs) ----------

pub(super) async fn smart_get() -> Response {
    Json(crate::smart::overview()).into_response()
}

/// Install smartmontools (Windows), then check the drives. Admin only.
pub(super) async fn smart_install() -> Response {
    match crate::smart::install().await {
        Ok(o) => Json(o).into_response(),
        Err(e) => bad(e),
    }
}

pub(super) async fn smart_scan() -> Response {
    Json(crate::smart::refresh().await).into_response()
}

pub(super) async fn archive_overview(State(m): App, user: Viewer) -> Response {
    if user.as_ref().is_some_and(|u| u.role != crate::users::Role::Admin) {
        return err(StatusCode::FORBIDDEN, "only an administrator can see the storage overview");
    }
    let cfg = m.config();
    match tokio::task::spawn_blocking(move || crate::archive::overview(&cfg)).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => bad(anyhow::anyhow!("{e}")),
    }
}

/// Move what's due now (instead of waiting for the next minute).
pub(super) async fn archive_run() -> Response {
    crate::archive::RUN_NOW.notify_one();
    done()
}

#[derive(Deserialize)]
pub(super) struct ArchiveTest {
    dir: String,
    #[serde(default)]
    user: String,
    #[serde(default)]
    password: String,
}

/// Check that deep storage can be written to (before saving it).
pub(super) async fn archive_test(State(m): App, Json(r): Json<ArchiveTest>) -> Response {
    let dir = PathBuf::from(r.dir.trim());
    if dir.as_os_str().is_empty() {
        return Json(json!({"ok": false, "message": "Choose the deep storage folder first."})).into_response();
    }
    let mut password = r.password.clone();
    if password.is_empty() && m.config().storage.archive.dir == dir {
        password = m.config().storage.archive.password;
    }
    crate::cloud::connect_share_to(&r.dir, &r.user, &password).await;
    let d2 = dir.clone();
    let res = tokio::task::spawn_blocking(move || -> anyhow::Result<String> {
        std::fs::create_dir_all(&d2).map_err(|e| anyhow::anyhow!("can't use {}: {e}", d2.display()))?;
        let probe = d2.join(".gaze-test");
        std::fs::write(&probe, b"ok").map_err(|e| anyhow::anyhow!("can't write in {}: {e}", d2.display()))?;
        let _ = std::fs::remove_file(probe);
        let free = fs4::available_space(&d2).map(|b| format!(" — {:.0} GB free", b as f64 / 1e9)).unwrap_or_default();
        Ok(format!("{} is ready{free}", d2.display()))
    })
    .await;
    match res {
        Ok(Ok(msg)) => Json(json!({"ok": true, "message": msg})).into_response(),
        Ok(Err(e)) => Json(json!({"ok": false, "message": format!("{e:#}")})).into_response(),
        Err(e) => bad(anyhow::anyhow!("{e}")),
    }
}

/// The recordings in deep storage for a camera (newest first, up to 500).
pub(super) async fn archive_list(State(m): App, user: Viewer, Path(id): Path<String>) -> Response {
    if let Some(denied) = camera_denied(&user, &id) {
        return denied;
    }
    let cfg = m.config();
    let Some(plan) = cfg.cameras.iter().find(|c| c.id == id).and_then(|c| cfg.archive_for(c)) else {
        return err(StatusCode::NOT_FOUND, "this camera has no deep storage");
    };
    let list: Vec<_> = tokio::task::spawn_blocking(move || storage::list(&plan.dest)).await.unwrap_or_default().into_iter().take(500).collect();
    Json(list).into_response()
}

/// A recording in deep storage: played or downloaded straight from there.
pub(super) async fn archive_file(State(m): App, user: Viewer, Path((id, name)): Path<(String, String)>, req: Request) -> Response {
    if let Some(denied) = camera_denied(&user, &id) {
        return denied;
    }
    let cfg = m.config();
    let Some(plan) = cfg.cameras.iter().find(|c| c.id == id).and_then(|c| cfg.archive_for(c)) else {
        return err(StatusCode::NOT_FOUND, "this camera has no deep storage");
    };
    match storage::resolve(&plan.dest, &name) {
        Ok(p) => {
            let dl = name.clone();
            serve_file(p, req, Some(dl), false).await
        }
        Err(_) => err(StatusCode::NOT_FOUND, "recording not found"),
    }
}

// ---------- the watchdog ----------

pub(super) async fn watchdog_overview(State(m): App) -> Response {
    let mut v = crate::watchdog_ctl::overview(&m.data_dir, &m);
    // How long the computer and GAZE have been up (shown whether or not the
    // watchdog is installed).
    v["computer_up_seconds"] = json!(sysinfo::System::uptime().ok());
    v["gaze_up_seconds"] = json!(m.started.elapsed().as_secs());
    Json(v).into_response()
}

pub(super) async fn watchdog_settings(State(m): App, Json(v): Json<serde_json::Value>) -> Response {
    match crate::watchdog_ctl::save_settings(&m.data_dir, &m, &v) {
        Ok(()) => done(),
        Err(e) => bad(e),
    }
}

#[derive(Deserialize)]
pub(super) struct WatchdogInstall {
    mode: String,
}

pub(super) async fn watchdog_install(State(m): App, Json(r): Json<WatchdogInstall>) -> Response {
    match crate::watchdog_ctl::install(&m, &r.mode).await {
        Ok(msg) => Json(json!({"ok": true, "message": msg})).into_response(),
        Err(e) => bad(e),
    }
}

pub(super) async fn watchdog_uninstall(State(m): App) -> Response {
    match crate::watchdog_ctl::uninstall(&m).await {
        Ok(()) => done(),
        Err(e) => bad(e),
    }
}

pub(super) async fn watchdog_dont_ask(State(m): App) -> Response {
    crate::watchdog_ctl::dont_ask(&m.data_dir);
    done()
}

pub(super) async fn watchdog_start(State(m): App) -> Response {
    match crate::watchdog_ctl::start(&m.data_dir) {
        Ok(()) => done(),
        Err(e) => bad(e),
    }
}

#[derive(Deserialize)]
pub(super) struct WatchdogCommand {
    cmd: String,
}

pub(super) async fn watchdog_command(State(m): App, Json(r): Json<WatchdogCommand>) -> Response {
    match crate::watchdog_ctl::command(&m.data_dir, &r.cmd) {
        Ok(()) => done(),
        Err(e) => bad(e),
    }
}

/// Is this address the computer GAZE runs on? (Also by its address on the network.)
pub(super) fn this_computer(ip: std::net::IpAddr) -> bool {
    let ip = ip.to_canonical();
    ip.is_loopback() || if_addrs::get_if_addrs().is_ok_and(|all| all.iter().any(|i| i.ip() == ip))
}

/// Settings → About → Create a desktop shortcut, for who sits at the computer GAZE runs on. On another one only the browser
/// can save it: nothing is made here (`here` false), and the page gives a file with GAZE's address.
pub(super) async fn desktop_shortcut(State(m): App, ConnectInfo(addr): ConnectInfo<SocketAddr>, headers: HeaderMap) -> Response {
    if !this_computer(client_ip(addr, &headers)) {
        return Json(serde_json::json!({"here": false})).into_response();
    }
    let data = m.data_dir.clone();
    match tokio::task::spawn_blocking(move || crate::launch::desktop_shortcut(&data)).await {
        Ok(Ok(())) => Json(serde_json::json!({"here": true})).into_response(),
        Ok(Err(e)) => err(StatusCode::CONFLICT, format!("{e:#}")),
        Err(e) => failed(e),
    }
}

// ---------- uninstalling ----------

/// Settings → About → Uninstall GAZE: what would be removed (it looks on every drive, so in the background).
pub(super) async fn uninstall_plan(State(m): App) -> Response {
    let cfg = m.config();
    let data = m.data_dir.clone();
    let program = std::env::current_exe().ok().and_then(|e| e.parent().map(std::path::Path::to_path_buf)).unwrap_or_default();
    match tokio::task::spawn_blocking(move || crate::uninstall::plan(&cfg, &data, &program)).await {
        Ok(p) => Json(p).into_response(),
        Err(e) => failed(e),
    }
}

#[derive(Deserialize)]
pub(super) struct UninstallRequest {
    #[serde(flatten)]
    what: crate::uninstall::What,
    /// "DELETE", typed, when more than the program is to go.
    #[serde(default)]
    confirm: String,
}

/// Uninstall: hand the removal to the clean-up, then close GAZE.
pub(super) async fn uninstall_start(State(m): App, user: Viewer, Json(r): Json<UninstallRequest>) -> Response {
    if r.what.any() && r.confirm.trim() != "DELETE" {
        return err(StatusCode::BAD_REQUEST, "type DELETE to delete that too");
    }
    // (The service has no access to the shortcuts and start-up entry of the person at the computer.)
    if crate::winservice::installed() {
        return err(StatusCode::CONFLICT, "GAZE runs as a Windows service here. Uninstall it on the computer itself: Windows Settings → Apps → Installed apps → GAZE → Uninstall.");
    }
    let cfg = m.config();
    let data = m.data_dir.clone();
    let who = who(&user).0;
    match tokio::task::spawn_blocking(move || crate::uninstall::start(&cfg, &data, r.what, "")).await {
        Ok(Ok(())) => {
            tracing::warn!(target: "event", "{who} uninstalled GAZE");
            let data = m.data_dir.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(2)).await;
                crate::quit_now(&data);
            });
            Json(json!({"message": "GAZE is closing and removing itself"})).into_response()
        }
        Ok(Err(e)) => err(StatusCode::CONFLICT, format!("{e:#}")),
        Err(e) => failed(e),
    }
}
