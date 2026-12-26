//! HTTP interface: the web UI, JSON API, live video and file playback.

use crate::address::mask_url;
use crate::clock::{DateTime, Local, NaiveTime};
use crate::config::{CameraConfig, Config, DashboardConfig};
use crate::ffmpeg;
use crate::library::{self, Query as LibQuery};
use crate::live::Quality;
use crate::logs::{self, LogQuery};
use crate::manager::{Manager, SettingsUpdate};
use crate::storage;
use crate::sync::MutexExt;
use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{
        DefaultBodyLimit, Path, Query, Request, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post, put},
};
use base64::Engine;
use serde::Deserialize;
use serde_json::json;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tower::ServiceExt;
use tower_http::services::ServeFile;

type App = State<Arc<Manager>>;

pub fn router(mgr: Arc<Manager>) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/app.js", get(|h: axum::http::HeaderMap| async move { static_text(&h, &APP_JS, "text/javascript; charset=utf-8", "no-cache") }))
        .route("/scene.js", get(|h: axum::http::HeaderMap| async move { static_text(&h, &SCENE_JS, "text/javascript; charset=utf-8", "no-cache") }))
        // hls.js 1.5.20 (Apache-2.0, see static/vendor/hls.js-LICENSE.txt):
        // plays the recordings as one continuous stream.
        .route("/hls.min.js", get(|h: axum::http::HeaderMap| async move { static_text(&h, &HLS_JS, "text/javascript; charset=utf-8", "public, max-age=86400") }))
        .route("/settings-index.json", get(|h: axum::http::HeaderMap| async move { static_text(&h, &SETTINGS_INDEX, "application/json", "no-cache") }))
        .route("/camera-brands.json", get(|h: axum::http::HeaderMap| async move { static_text(&h, &CAMERA_BRANDS, "application/json", "no-cache") }))
        .route("/app.css", get(|h: axum::http::HeaderMap| async move { static_text(&h, &APP_CSS, "text/css; charset=utf-8", "no-cache") }))
        .route("/logo.png", get(|| async { ([(header::CONTENT_TYPE, "image/png"), (header::CACHE_CONTROL, "max-age=86400")], include_bytes!("../static/logo.png").as_slice()) }))
        .route("/icon.png", get(|| async { ([(header::CONTENT_TYPE, "image/png"), (header::CACHE_CONTROL, "max-age=86400")], include_bytes!("../static/icon.png").as_slice()) }))
        .route(
            "/favicon.png",
            get(|| async { ([(header::CONTENT_TYPE, "image/png"), (header::CACHE_CONTROL, "max-age=86400")], include_bytes!("../static/favicon.png").as_slice()) }),
        )
        // Installing GAZE as an app (phones, Windows, Mac).
        .route(
            "/manifest.webmanifest",
            get(|| async { ([(header::CONTENT_TYPE, "application/manifest+json"), (header::CACHE_CONTROL, "no-cache")], include_str!("../static/manifest.webmanifest")) }),
        )
        .route("/sw.js", get(|| async { ([(header::CONTENT_TYPE, "text/javascript; charset=utf-8"), (header::CACHE_CONTROL, "no-cache")], include_str!("../static/sw.js")) }))
        .route(
            "/icon-192.png",
            get(|| async { ([(header::CONTENT_TYPE, "image/png"), (header::CACHE_CONTROL, "max-age=86400")], include_bytes!("../static/icon-192.png").as_slice()) }),
        )
        .route(
            "/icon-512.png",
            get(|| async { ([(header::CONTENT_TYPE, "image/png"), (header::CACHE_CONTROL, "max-age=86400")], include_bytes!("../static/icon-512.png").as_slice()) }),
        )
        .route(
            "/icon-maskable.png",
            get(|| async { ([(header::CONTENT_TYPE, "image/png"), (header::CACHE_CONTROL, "max-age=86400")], include_bytes!("../static/icon-maskable.png").as_slice()) }),
        )
        .route("/api/auth/state", get(auth_state))
        .route("/api/auth/setup", post(auth_setup))
        .route("/api/auth/login", post(auth_login))
        .route("/api/auth/logout", post(auth_logout))
        .route("/api/auth/wipe", post(auth_wipe))
        .route("/api/auth/password", post(auth_password))
        .route("/api/auth/two-step/start", post(two_step_start))
        .route("/api/auth/tokens", get(tokens_list).post(tokens_new))
        .route("/api/auth/notifier", get(notifier_info).post(notifier_download))
        .route("/api/desktop/alerts", get(desktop_alerts))
        .route("/api/desktop/pic/{name}", get(desktop_pic))
        .route("/api/auth/tokens/{id}", axum::routing::delete(tokens_remove))
        .route("/api/auth/two-step/finish", post(two_step_finish))
        .route("/api/auth/two-step/off", post(two_step_off))
        .route("/api/users/{name}/two-step-off", post(two_step_off_admin))
        .route("/api/users", get(users_list).post(users_create))
        .route("/api/users/{name}", put(users_update).delete(users_delete))
        .route("/api/status", get(status))
        .route("/api/system", get(system))
        .route("/api/monitor", get(monitor))
        .route("/api/monitor/now", get(monitor_now))
        .route("/api/usage", get(usage))
        .route("/api/activity", get(activity))
        .route("/api/usage/kinds", get(usage_kinds))
        .route("/api/storage", get(storage_overview))
        .route("/api/storage/delete", post(storage_delete))
        .route("/api/logs", get(get_logs))
        .route("/api/playback-report", post(playback_report))
        .route("/api/restart", post(restart_server))
        .route("/api/logs/download", get(download_logs))
        .route("/api/logs/report", get(log_report))
        .route("/api/settings", get(get_settings).put(put_settings))
        .route("/api/dashboard", put(put_dashboard))
        .route("/api/discover", post(discover_now))
        .route("/api/known", get(known_list).post(known_create))
        .route("/api/known/{id}", put(known_update).delete(known_delete))
        .route("/api/known/{id}/photo", post(known_photo).layer(axum::extract::DefaultBodyLimit::max(25 * 1024 * 1024)))
        .route("/api/known/{id}/photo/{name}", get(known_photo_get))
        .route("/api/known/{id}/learn", post(known_learn))
        .route("/api/heatmaps", get(heatmaps))
        .route("/api/stats", get(stats))
        .route("/api/cameras/{id}/synopsis", get(synopsis_get).post(synopsis_start).delete(synopsis_delete))
        .route("/api/cameras/{id}/synopsis/video", get(synopsis_video))
        .route("/api/cameras/{id}/synopsis/poster", get(synopsis_poster))
        .route("/api/summaries", get(summaries_list))
        .route("/api/summaries/make", post(summaries_make))
        .route("/api/plan", get(plan_get).put(plan_put))
        .route("/api/plan/image", get(plan_image).post(plan_image_set).delete(plan_image_delete).layer(axum::extract::DefaultBodyLimit::max(crate::plan::MAX_IMAGE_BYTES + 1024)))
        .route("/api/plan/journeys", get(plan_journeys))
        .route("/api/plan/live", get(plan_live))
        .route("/api/plan/tracks", axum::routing::delete(plan_tracks_delete))
        .route("/api/smart", get(smart_get))
        .route("/api/smart/scan", post(smart_scan))
        .route("/api/smart/install", post(smart_install))
        .route("/api/states", get(states_list).post(states_create))
        .route("/api/states/{id}", put(states_update).delete(states_delete))
        .route("/api/states/{id}/examples", post(states_add_example))
        .route("/api/states/{id}/check", post(states_check))
        .route("/api/states/{id}/examples/{thumb}", get(states_example).delete(states_remove_example))
        .route("/api/states/{id}/history", get(states_history))
        .route("/api/states/{id}/picture", get(states_picture))
        .route("/api/states/{id}/history/{pic}", get(states_history_pic))
        .route("/api/known-inbox", get(inbox_list))
        .route("/api/faces", get(all_faces))
        .route("/api/known-inbox/assign", post(inbox_assign))
        .route("/api/known-inbox/dismiss", post(inbox_dismiss))
        .route("/api/cloud/status", get(cloud_status))
        .route("/api/watchdog", get(watchdog_overview))
        .route("/api/watchdog/settings", put(watchdog_settings))
        .route("/api/watchdog/install", post(watchdog_install))
        .route("/api/watchdog/uninstall", post(watchdog_uninstall))
        .route("/api/uninstall", get(uninstall_plan).post(uninstall_start))
        .route("/api/share/email", post(share_email).layer(DefaultBodyLimit::max(SHARE_EMAIL_MAX)))
        .route("/api/share/cloud", post(share_cloud).layer(DefaultBodyLimit::disable()))
        .route("/api/watchdog/start", post(watchdog_start))
        .route("/api/watchdog/dont-ask", post(watchdog_dont_ask))
        .route("/api/watchdog/command", post(watchdog_command))
        .route("/api/archive", get(archive_overview))
        .route("/api/archive/run", post(archive_run))
        .route("/api/archive/test", post(archive_test))
        .route("/api/archive/{id}", get(archive_list))
        .route("/api/archive/{id}/{name}", get(archive_file))
        .route("/api/cloud/remotes", post(cloud_remotes))
        .route("/api/alerts/seen", post(alerts_seen))
        .route("/api/alerts/seen-all", post(alerts_seen_all))
        .route("/api/alerts/unseen", post(alerts_unseen))
        .route("/api/config/export", post(export_config))
        .route("/api/config/locker", get(locker_size))
        .route("/api/config/import", post(import_config).layer(DefaultBodyLimit::disable()))
        .route("/api/cameras", get(list_cameras).post(add_camera))
        .route("/api/cameras/{id}", put(update_camera).delete(delete_camera))
        .route("/api/cameras/{id}/copy", post(copy_camera))
        .route("/api/cameras/{id}/pause", post(pause))
        .route("/api/cameras/{id}/ptz/move", post(ptz_move))
        .route("/api/cameras/{id}/package-status", get(package_status))
        .route("/api/cameras/{id}/parcel-history", get(parcel_history))
        .route("/api/cameras/{id}/package-empty", get(package_empty_list).post(package_empty_add))
        .route("/api/cameras/{id}/package-empty/{file}", get(package_empty_file).delete(package_empty_delete))
        .route("/api/cameras/{id}/device", get(device_get))
        .route("/api/cameras/{id}/device/reboot", post(device_reboot))
        .route("/api/cameras/{id}/device/report", get(device_report))
        .route("/api/cameras/{id}/device/network", put(device_network))
        .route("/api/cameras/{id}/device/time", put(device_time))
        .route("/api/cameras/{id}/device/video", put(device_video))
        .route("/api/cameras/{id}/device/imaging", put(device_imaging))
        .route("/api/cameras/{id}/ptz/stop", post(ptz_stop))
        .route("/api/cameras/{id}/talk", get(talk_ws))
        .route("/api/talk-test", post(talk_test))
        .route("/api/cameras/{id}/say", post(say))
        .route("/api/cameras/{id}/siren", post(siren_start))
        .route("/api/cameras/{id}/siren/stop", post(siren_stop))
        .route("/api/tts/siren-preview", post(siren_preview))
        .route("/api/tts/voices", get(tts_voices))
        .route("/api/tts/downloads", get(tts_downloads))
        .route("/api/tts/downloads/{id}", post(tts_download).delete(tts_download_delete))
        .route("/api/tts/preview", post(tts_preview))
        .route("/api/jobs", get(jobs_list))
        .route("/api/jobs/pause", post(jobs_pause))
        .route("/api/jobs/{id}/cancel", post(jobs_cancel))
        .route("/api/where", get(where_work_runs))
        .route("/api/https", get(https_status))
        .route("/api/mode", post(set_mode))
        .route("/api/sound", get(sound_status))
        .route("/api/search", get(describe_search))
        .route("/api/search/status", get(describe_status))
        .route("/api/remotes", get(remotes_list))
        .route("/remote/{i}/{cam}/frame.jpg", get(remote_frame))
        .route("/remote/{i}/{cam}/stream.mjpeg", get(remote_mjpeg))
        .route("/api/remotes/check", post(remotes_check))
        .route("/api/remotes/record", post(remotes_record))
        .route("/api/safe-mode/config", get(safe_config_get).post(safe_config_save))
        .route("/api/safe-mode/restore", post(safe_config_restore))
        .route("/api/snooze", post(snooze_link))
        .route("/api/cameras/{id}/snooze", post(snooze_camera))
        .route("/api/webhooks/test", post(webhook_test))
        .route("/api/modes", put(put_modes))
        .route("/api/presence", get(presence_get).post(presence_post))
        .route("/api/https/tailscale", post(https_tailscale))
        .route("/api/update", get(update_status))
        .route("/api/update/check", post(update_check))
        .route("/api/update/install", post(update_install))
        .route("/api/update/releases", get(update_releases))
        .route("/api/notify/test", post(notify_test))
        .route("/api/notify/test-kind", post(notify_test_kind))
        .route("/api/notify/status", get(notify_status))
        .route("/api/notify/digest-test", post(notify_digest_test))
        .route("/api/maintenance/previews", post(rebuild_previews))
        .route("/api/maintenance/reidentify", post(reidentify))
        .route("/api/maintenance/delete-footage", post(delete_all_footage))
        .route("/api/maintenance/alert-pictures", post(refresh_alert_pictures))
        .route("/api/cameras/{id}/ptz/presets", get(ptz_presets).post(ptz_save_preset))
        .route("/api/cameras/{id}/ptz/goto", post(ptz_goto))
        .route("/api/cameras/{id}/ptz/patrol", get(ptz_patrol_get).put(ptz_patrol_put))
        .route("/api/cameras/{id}/ptz/presets/{token}", axum::routing::delete(ptz_delete_preset))
        .route("/api/ptz/test", post(ptz_test))
        .route("/api/cameras/{id}/resume", post(resume))
        .route("/api/cameras/{id}/recordings/{name}", axum::routing::delete(delete_recording))
        .route("/api/cameras/{id}/events/{eid}", axum::routing::delete(delete_event))
        .route("/api/cameras/{id}/events/{eid}/look-again", post(event_look_again))
        .route("/api/cameras/{id}/events/{eid}/backup", post(event_backup).get(event_backup_state))
        .route("/api/recordings", get(search))
        .route("/api/timeline", get(timeline))
        .route("/api/calendar", get(calendar))
        .route("/api/export", get(export_clip).post(export_start))
        .route("/api/export/{id}", get(export_status))
        .route("/api/downloads", get(downloads_list))
        .route("/api/downloads/{id}", get(downloads_file).delete(downloads_delete))
        .route("/api/cases", get(cases_list).post(cases_create))
        .route("/api/cases/export", get(cases_export_all).post(cases_export_all_post))
        .route("/api/cases/{id}/export", get(cases_export).post(cases_export_post))
        .route("/api/cases/{id}", put(cases_update).delete(cases_delete))
        .route("/api/cases/{id}/items", post(cases_add_item))
        .route("/api/cases/{id}/items/{item}", put(cases_update_item).delete(cases_remove_item))
        .route("/api/cases/{id}/files/{name}", get(cases_file))
        .route("/api/timelapse-export", get(timelapse_export))
        .route("/api/scrub/{id}", get(scrub_hours))
        .route("/api/whatsnew", get(whats_new))
        .route("/api/probe", post(probe))
        .route("/api/camera-check", post(camera_check))
        .route("/api/camera-find", post(camera_find))
        .route("/api/fs", get(fs_list))
        .route("/api/fs/mkdir", post(fs_mkdir))
        .route("/api/preview", post(start_preview))
        .route("/api/preview/{token}", get(preview_stream))
        .route("/api/hw-test", post(hw_test))
        .route("/api/ai/test", post(ai_test))
        .route("/api/ai/models", get(ai_models))
        .route("/api/cameras/{id}/motion", get(camera_motion))
        .route("/api/live/boxes", get(live_boxes))
        .route("/api/cameras/{id}/boxes", get(camera_boxes))
        .route("/api/cameras/{id}/log", get(camera_log))
        .route("/api/cloud/test", post(cloud_test))
        .route("/api/cloud/connect", get(cloud_connect_state).post(cloud_connect))
        .route("/api/cloud/disconnect", post(cloud_disconnect))
        .route("/api/live/ws", get(live_ws))
        .route("/api/hls/{id}/{stream}", get(hls_playlist))
        .route("/api/hls-file/{id}/{kind}/{name}", get(hls_file_playlist))
        .route("/media/{id}/rec/{name}", get(serve_recording))
        .route("/media/{id}/events/{name}", get(serve_event_file))
        .route("/media/{id}/tl/{name}", get(serve_timeline_file))
        .route("/media/{id}/thumb/{name}", get(recording_thumb))
        .route("/media/{id}/play/{kind}/{name}", get(play_converted))
        .route("/media/{id}/scrub/{h}/{n}", get(scrub_page))
        .route("/media/{id}/scrub-ov/{name}", get(scrub_overview))
        .route("/live/{id}/stream.mjpeg", get(live_mjpeg))
        .route("/live/{id}/audio.mp3", get(live_audio))
        .route("/live/{id}/frame.jpg", get(live_frame))
        .route("/live/{id}/video", get(live_video_ws))
        .route("/live/{id}/stream.mp4", get(live_stream_mp4))
        .route("/overview.jpg", get(overview_jpg))
        .route("/overview.mjpeg", get(overview_mjpeg))
        .route("/api/overview/key", get(overview_key).post(overview_key_renew))
        .route("/snapshot/{id}", get(snapshot))
        .route("/api/longlapse", get(longlapse_list))
        .route("/api/longlapse/{id}/capture", post(longlapse_capture))
        .route("/api/longlapse/{id}/video", post(longlapse_video))
        .route("/api/longlapse/{id}/pic/{name}", get(longlapse_pic).delete(longlapse_delete_pic))
        .route("/api/longlapse/{id}/thumb/{name}", get(longlapse_thumb))
        .route("/api/longlapse/{id}/videos/{name}", get(longlapse_video_file).delete(longlapse_delete_video))
        .layer(DefaultBodyLimit::max(10 * 1024 * 1024))
        .layer(middleware::from_fn_with_state(mgr.clone(), remote_footage))
        .layer(middleware::from_fn(slow_requests))
        .layer(middleware::from_fn_with_state(mgr.clone(), auth))
        .with_state(mgr)
}

/// Why a request failed (for the log, `note_failure`).
#[derive(Clone)]
struct Reason(String);

fn err(code: StatusCode, e: impl std::fmt::Display) -> Response {
    let why = crate::oswhy::explained(&e.to_string()).into_owned();
    let mut res = (code, Json(json!({ "error": why }))).into_response();
    res.extensions_mut().insert(Reason(why));
    res
}

fn bad(e: anyhow::Error) -> Response {
    err(StatusCode::BAD_REQUEST, format!("{e:#}"))
}

macro_rules! camera {
    ($m:expr, $id:expr) => {
        match $m.camera(&$id) {
            Some(c) => c,
            None => return err(StatusCode::NOT_FOUND, "camera not found"),
        }
    };
}

/// Identifies this run of GAZE (its start time): a restart or an update
/// gives a new one, and every open page then reloads itself.
fn boot_id() -> u64 {
    static ID: std::sync::LazyLock<u64> =
        std::sync::LazyLock::new(|| std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(1));
    *ID
}

/// A page's text, ready to send: as it is, gzipped once (not on every
/// request), and a fingerprint so a browser that has it gets "304 not
/// modified" instead of the whole file again.
struct Packed {
    plain: Bytes,
    gz: Bytes,
    etag: String,
}

fn pack(text: &str) -> Packed {
    use flate2::{Compression, write::GzEncoder};
    use sha2::Digest;
    use std::io::Write;
    let mut z = GzEncoder::new(Vec::new(), Compression::best());
    let _ = z.write_all(text.as_bytes());
    let gz = z.finish().unwrap_or_default();
    let tag: String = sha2::Sha256::digest(text.as_bytes()).iter().take(12).map(|b| format!("{b:02x}")).collect();
    Packed { plain: Bytes::from(text.to_string()), gz: Bytes::from(gz), etag: format!("\"{tag}\"") }
}

static APP_JS: std::sync::LazyLock<Packed> = std::sync::LazyLock::new(|| pack(include_str!("../static/app.js")));
/// The sign-in page's moving picture (static/scene.js): open before signing in, like app.js.
static SCENE_JS: std::sync::LazyLock<Packed> = std::sync::LazyLock::new(|| pack(include_str!("../static/scene.js")));
static APP_CSS: std::sync::LazyLock<Packed> = std::sync::LazyLock::new(|| pack(include_str!("../static/app.css")));
/// Settings search: every setting with the words that find it (made by tools/e2e/settings-index.js).
static SETTINGS_INDEX: std::sync::LazyLock<Packed> = std::sync::LazyLock::new(|| pack(include_str!("../static/settings-index.json")));
/// Every brand and type of camera the camera window can fill in.
static CAMERA_BRANDS: std::sync::LazyLock<Packed> = std::sync::LazyLock::new(|| pack(crate::camcheck::BRANDS));
static HLS_JS: std::sync::LazyLock<Packed> = std::sync::LazyLock::new(|| pack(include_str!("../static/vendor/hls.min.js")));

/// Send a packed text: 304 when the browser already has this version, gzip
/// when it accepts it.
fn static_text(h: &axum::http::HeaderMap, p: &Packed, ctype: &'static str, cache: &'static str) -> Response {
    let same = h.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok()).is_some_and(|v| v.split(',').any(|t| t.trim().trim_start_matches("W/") == p.etag));
    let mut r = if same {
        StatusCode::NOT_MODIFIED.into_response()
    } else if h.get(header::ACCEPT_ENCODING).and_then(|v| v.to_str().ok()).is_some_and(|v| v.split(',').any(|e| e.trim().split(';').next() == Some("gzip"))) && !p.gz.is_empty() {
        let mut r = Response::new(Body::from(p.gz.clone()));
        r.headers_mut().insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        r
    } else {
        Response::new(Body::from(p.plain.clone()))
    };
    let hd = r.headers_mut();
    if !same {
        hd.insert(header::CONTENT_TYPE, HeaderValue::from_static(ctype));
    }
    hd.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    hd.insert(header::VARY, HeaderValue::from_static("accept-encoding"));
    if let Ok(v) = HeaderValue::from_str(&p.etag) {
        hd.insert(header::ETAG, v);
    }
    r
}

/// The page. Its script and styles are asked for with this version in
/// their address, and none of the three is kept by the browser without
/// asking: after an update the browser always runs the new page (an old
/// script kept in its cache, talking to the new server, broke things until
/// the cache was cleared).
async fn index(h: axum::http::HeaderMap) -> Response {
    static PAGE: std::sync::LazyLock<Packed> = std::sync::LazyLock::new(|| {
        let v = env!("CARGO_PKG_VERSION");
        // The pictures too (cached a day): a new icon shows at once after an update.
        let mut page = include_str!("../static/index.html")
            .replace("href=\"app.css\"", &format!("href=\"app.css?v={v}\""))
            .replace("src=\"app.js\"", &format!("src=\"app.js?v={v}\""))
            .replace("src=\"scene.js\"", &format!("src=\"scene.js?v={v}\""));
        for f in ["logo.png", "icon.png", "favicon.png", "icon-192.png"] {
            page = page.replace(&format!("=\"{f}\""), &format!("=\"{f}?v={v}\""));
        }
        // Which build this page is: a browser that last ran another one wipes what it kept (app.js, `wipeAfterUpdate`).
        page = page.replacen("<html lang=\"en\">", &format!("<html lang=\"en\" data-build=\"{v}\">"), 1);
        pack(&page)
    });
    static_text(&h, &PAGE, "text/html; charset=utf-8", "no-cache")
}

// ---------- status & system ----------

#[derive(Deserialize, Default)]
struct DeviceQuery {
    /// "mobile" or "desktop": each has its own layout.
    #[serde(default)]
    device: String,
}

fn device_kind(d: &str) -> &'static str {
    if d == "mobile" { "mobile" } else { "desktop" }
}

async fn status(State(m): App, user: Option<axum::Extension<CurrentUser>>, Query(dq): Query<DeviceQuery>) -> Response {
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

/// The hardware bar's other storage: deep storage, and a backup that goes to a folder or a NAS share (not a cloud
/// account or FTP: their free space isn't known). `reachable: false` until a first reading, and while it fails.
fn other_disks(cfg: &Config) -> Vec<serde_json::Value> {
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
        .collect()
}

/// What the page needs to know about the system right now. Sent whole by `GET /api/status`, and
/// as changes (`json_patch`) over the live WebSocket.
async fn status_value(m: &Arc<Manager>, user: &Option<axum::Extension<CurrentUser>>, device: &str) -> serde_json::Value {
    let cfg = m.config();
    let vis = visible(user);
    let admin = user.as_ref().is_some_and(|u| u.0.0.role == crate::users::Role::Admin);
    let disk = recordings_disk(&cfg.storage.dir).await;
    let cameras: Vec<_> = m
        .cameras()
        .iter()
        .filter(|c| vis.as_ref().is_none_or(|v| v.contains(&c.cfg.id)))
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
                "ptz": cur.ptz.enabled,
                "id": c.cfg.id,
                "name": c.cfg.name,
                "enabled": c.cfg.enabled,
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
                "alerts_on": alert_kinds(cur, &cfg.ai),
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
        "mode": { "current": cfg.modes.current, "effective": cfg.modes.effective(crate::notify::is_night(&cfg.notify, Local::now())), "modes": cfg.modes },
        "dashboard": user.as_ref().and_then(|u| m.users.layout(&u.0.0.username, device_kind(device))).unwrap_or(cfg.dashboard.clone()),
        "me": user.as_ref().map(|u| crate::users::Me { expires: u.0.0.expires, username: u.0.0.username.clone(), role: u.0.0.role, two_step: u.0.0.two_step(), cameras: u.0.0.cameras.clone(), faces: u.0.0.may_confirm_faces() }),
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
        "storage_unreachable": crate::storage::unreachable(),
        "service": crate::winservice::installed(),
        "sirens": crate::siren::running(),
        // A backup destination is set up (Settings → Backup): alert cards offer ☁ (yes or no only).
        "cloud_backup": crate::cloud::has_destination(&cfg.cloud),
        "timelapse": crate::picturelog::enabled(),
        "timelapse_seconds": crate::picturelog::seconds(),
        // Learned states: changes when an answer does (the page then asks for them at once).
        "states_v": m.states.changes(),
        "safe_mode": Config::safe_mode(),
        "has_remotes": !cfg.remotes.is_empty(),
        "safe_mode_good_copy": Config::safe_mode().is_some() && m.cfg_path.with_extension("toml.good").is_file(),
        "safe_mode_recording": Config::safe_mode_on_good_copy(),
        "new_cameras": if admin { m.new_cameras.locked().len() } else { 0 },
        "problems": { "warnings": warnings, "errors": errors, "error_ids": logs::buffer().error_ids_since(Local::now() - crate::clock::Duration::days(1)) },
        "monitor": m.monitor.current(),
        "disk": disk.map(|(free, total)| json!({"free": free, "total": total})),
        "other_disks": other_disks(&cfg),
        // Deep storage on another computer (a NAS): only then is "loading from deep storage" said.
        "deep_remote": cfg.storage.archive.enabled && (!cfg.storage.archive.user.trim().is_empty() || crate::storage::is_network_path(&cfg.storage.archive.dir)),
        // The watchdog (Windows): in the title bar, red with a button to start it when it is down.
        "watchdog": crate::watchdog_ctl::summary(&std::path::absolute(&m.data_dir).unwrap_or(m.data_dir.clone())),
    })
}

/// What changed from `old` to `new`, for the page to apply (None: nothing). Objects: only the keys that
/// changed (a key that went away becomes null); a list of things with an `id` (the cameras): `~ids` (the
/// order) and `~set` (each one that changed, as a patch, or whole when new); anything else that changed: whole.
fn json_patch(old: &serde_json::Value, new: &serde_json::Value) -> Option<serde_json::Value> {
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

async fn system(State(m): App) -> Response {
    let cfg = m.config();
    let caps = ffmpeg::capabilities(&cfg.server.ffmpeg_path).await;
    // (Worked out from the name, without asking the drive: a NAS that is off would hold up the page.)
    let full = |p: &std::path::Path| std::path::absolute(p).unwrap_or(p.to_path_buf());
    Json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "config_path": full(&m.cfg_path),
        "data_dir": full(&m.data_dir),
        "storage_dir": full(&cfg.storage.dir),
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

#[derive(Deserialize)]
struct MonitorQuery {
    #[serde(default = "default_range")]
    range: i64,
}
fn default_range() -> i64 {
    3600
}

async fn monitor(State(m): App, Query(q): Query<MonitorQuery>) -> Response {
    let range = q.range.clamp(300, 30 * 86_400);
    Json(json!({ "current": m.monitor.current(), "history": m.monitor.history(range, 360), "range": range })).into_response()
}

/// This moment's CPU, RAM and GPU (System page, every second).
async fn monitor_now(State(m): App) -> Response {
    // With the recordings drive's free space, for the hardware bar.
    let mut v = serde_json::to_value(m.monitor.current()).unwrap_or_default();
    if let Some((free, total)) = recordings_disk(&m.config().storage.dir).await {
        v["disk_free"] = json!(free);
        v["disk_total"] = json!(total);
    }
    v["other_disks"] = json!(other_disks(&m.config()));
    Json(v).into_response()
}

#[derive(Deserialize)]
struct CameraLogQuery {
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
async fn camera_log(State(m): App, Path(id): Path<String>, Query(q): Query<CameraLogQuery>) -> Response {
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
        let sys = crate::logs::buffer().query(&crate::logs::LogQuery {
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

async fn usage(State(m): App, user: Option<axum::Extension<CurrentUser>>) -> Response {
    let mut u = m.usage();
    let admin = user.as_ref().is_none_or(|x| x.0.0.role == crate::users::Role::Admin);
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
async fn activity(State(m): App, user: Option<axum::Extension<CurrentUser>>) -> Response {
    let vis = visible(&user);
    let to = Local::now();
    let from = to - crate::clock::Duration::hours(24);
    let list: Vec<_> = m
        .cameras()
        .into_iter()
        .filter(|c| vis.as_ref().is_none_or(|v| v.contains(&c.cfg.id)))
        .map(|c| {
            let a = crate::events::activity_per_hour(&c.events.between(from, to), 24.0);
            json!({"camera": c.cfg.id, "name": c.cfg.name, "alerts": a.alerts, "motion": a.motion, "vehicles": a.vehicles, "people": a.people})
        })
        .collect();
    Json(list).into_response()
}

async fn get_logs(Query(q): Query<LogQuery>) -> Response {
    Json(logs::buffer().query(&q)).into_response()
}

/// Everything that helps to find out what is wrong, as one file (report.rs).
async fn log_report(State(m): App, user: Option<axum::Extension<CurrentUser>>) -> Response {
    let mut now = status_value(&m, &user, "").await;
    match crate::report::make(&m, now["cameras"].take()).await {
        Ok(path) => send_zip(path, format!("GAZE-report-{}.zip", Local::now().format("%Y-%m-%d-%H%M"))).await,
        Err(e) => bad(e),
    }
}

async fn download_logs(req: Request) -> Response {
    match logs::buffer().file_path() {
        Some(p) => serve_file(p, req, Some("nvr.log".into()), true).await,
        None => err(StatusCode::NOT_FOUND, "no log file"),
    }
}

// ---------- settings ----------

async fn get_settings(State(m): App) -> Response {
    let mut cfg = m.config();
    let has_token = !cfg.notify.token.is_empty();
    let has_email_password = !cfg.notify.email.password.is_empty();
    let has_cloud_password = !cfg.cloud.password.is_empty();
    let has_archive_password = !cfg.storage.archive.password.is_empty();
    cfg.storage.archive.password.clear();
    let has_mqtt_password = !cfg.mqtt.password.is_empty();
    for r in &mut cfg.remotes {
        r.token.clear();
    }
    cfg.mqtt.password.clear();
    cfg.server.password.clear();
    cfg.notify.token.clear();
    cfg.notify.email.password.clear();
    cfg.cloud.password.clear();
    let cloud_connected = !cfg.cloud.token.is_empty();
    cfg.cloud.token.clear();
    let mut v = serde_json::to_value(&cfg).unwrap();
    v["cloud"]["connected"] = json!(cloud_connected);
    v["cloud"]["google_ready"] = json!(crate::cloudlink::ready(&cfg.cloud, crate::cloudlink::Service::Google));
    v["cloud"]["onedrive_ready"] = json!(crate::cloudlink::ready(&cfg.cloud, crate::cloudlink::Service::OneDrive));
    v["notify"]["has_token"] = json!(has_token);
    v["notify"]["email"]["has_password"] = json!(has_email_password);
    v["cloud"]["has_password"] = json!(has_cloud_password);
    v["storage"]["archive"]["has_password"] = json!(has_archive_password);
    v["mqtt"]["has_password"] = json!(has_mqtt_password);
    v["mqtt"]["status"] = json!(crate::mqtt::status());
    v.as_object_mut().unwrap().remove("cameras");
    Json(v).into_response()
}

async fn put_settings(State(m): App, Json(up): Json<SettingsUpdate>) -> Response {
    match m.update_settings(up).await {
        Ok(restart) => Json(json!({ "ok": true, "restart_required": restart })).into_response(),
        Err(e) => bad(e),
    }
}

#[derive(Deserialize)]
struct SeenReq {
    #[serde(default)]
    ids: Vec<String>,
    #[serde(default)]
    camera: String,
    #[serde(default)]
    id: String,
}

/// Mark alerts viewed. Viewed is shared by every account, so a restricted
/// account marks only alerts of its own cameras (and none on other servers).
async fn alerts_seen(State(m): App, user: Option<axum::Extension<CurrentUser>>, Json(mut r): Json<SeenReq>) -> Response {
    r.ids.truncate(1000);
    if let Some(vis) = visible(&user) {
        let cams: Vec<_> = m.cameras().into_iter().filter(|rt| vis.contains(&rt.cfg.id)).collect();
        r.ids.retain(|id| cams.iter().any(|rt| rt.events.get(id).is_some()));
        m.seen.mark(&r.ids);
        return StatusCode::NO_CONTENT.into_response();
    }
    m.seen.mark(&r.ids);
    // Alerts of cameras brought in from other servers are marked there.
    let mut servers: Vec<crate::config::RemoteServer> = Vec::new();
    for i in crate::remote::imported(&m.config()) {
        if !servers.iter().any(|s| s.url == i.server.url) {
            servers.push(i.server);
        }
    }
    if !servers.is_empty() {
        let body = json!({"ids": r.ids}).to_string().into_bytes();
        tokio::spawn(async move {
            for s in servers {
                let _ = crate::remote::fetch(&s, reqwest::Method::POST, "api/alerts/seen", None, Some(body.clone())).await;
            }
        });
    }
    StatusCode::NO_CONTENT.into_response()
}

async fn alerts_seen_all(State(m): App, user: Option<axum::Extension<CurrentUser>>) -> Response {
    // A restricted account: only its own cameras' alerts, one by one.
    if let Some(vis) = visible(&user) {
        let ids: Vec<String> =
            m.cameras().iter().filter(|rt| vis.contains(&rt.cfg.id)).flat_map(|rt| rt.events.all()).filter(|e| !m.seen.is_seen(&e.id, e.start)).map(|e| e.id).collect();
        m.seen.mark(&ids);
        return StatusCode::NO_CONTENT.into_response();
    }
    m.seen.mark_all();
    StatusCode::NO_CONTENT.into_response()
}

async fn alerts_unseen(State(m): App, user: Option<axum::Extension<CurrentUser>>, Json(r): Json<SeenReq>) -> Response {
    if let Some(denied) = camera_denied(&user, &r.camera) {
        return denied;
    }
    let Some(c) = m.camera(&r.camera) else {
        return err(StatusCode::NOT_FOUND, "camera not found");
    };
    match c.events.get(&r.id) {
        Some(e) => {
            m.seen.unmark(&e.id, e.start);
            StatusCode::NO_CONTENT.into_response()
        }
        None => err(StatusCode::NOT_FOUND, "alert not found"),
    }
}

#[derive(Deserialize, Default)]
struct DiscoverReq {
    /// Other networks to search too, e.g. "192.168.5.0/24, 10.0.2.x".
    #[serde(default)]
    networks: String,
}

async fn discover_now(State(m): App, body: Option<Json<DiscoverReq>>) -> Response {
    let extra = crate::discover::parse_networks(&body.map(|b| b.0).unwrap_or_default().networks);
    let found = crate::discover::scan(&m, &extra).await;
    *m.new_cameras.locked() = found.iter().filter(|f| !f.added).cloned().collect();
    Json(found).into_response()
}

async fn known_list(State(m): App) -> Response {
    Json(m.known.list()).into_response()
}

#[derive(Deserialize)]
struct KnownReq {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    name: String,
    plates: Option<Vec<String>>,
}

async fn known_create(State(m): App, Json(r): Json<KnownReq>) -> Response {
    match m.known.create(&r.kind, &r.name, r.plates.unwrap_or_default()) {
        Ok(id) => Json(json!({ "ok": true, "id": id })).into_response(),
        Err(e) => bad(e),
    }
}

// ---------- floor plan (plan.rs, tracks.rs) ----------

/// The plan as an account may see it: only its cameras, and the links between them.
fn plan_for(m: &Manager, user: &Option<axum::Extension<CurrentUser>>) -> crate::plan::Plan {
    restrict_plan(m.plan.get(), visible(user))
}

/// Only the cameras in `allowed` (None = all), and the links between them: a
/// limited account must not learn that, or where, other cameras exist.
fn restrict_plan(mut p: crate::plan::Plan, allowed: Option<Vec<String>>) -> crate::plan::Plan {
    if let Some(v) = allowed {
        p.cameras.retain(|c| v.contains(&c.id));
        p.links.retain(|l| v.contains(&l.a) && v.contains(&l.b));
    }
    p
}

async fn plan_get(State(m): App, user: Option<axum::Extension<CurrentUser>>) -> Response {
    let mut v = serde_json::to_value(plan_for(&m, &user)).unwrap_or_default();
    v["following"] = json!(crate::tracks::enabled());
    Json(v).into_response()
}

async fn plan_put(State(m): App, Json(p): Json<crate::plan::Plan>) -> Response {
    let was = m.plan.tuning();
    match m.plan.update(p) {
        Ok(new) => {
            crate::tracks::set_tuning(new.tuning.clone());
            if !new.tuning.enabled || new.tuning != was {
                // Walks in progress were followed under other settings.
                crate::tracks::reset();
            }
            Json(json!({"ok": true})).into_response()
        }
        Err(e) => bad(e),
    }
}

async fn plan_image(State(m): App, req: Request) -> Response {
    match m.plan.image_path() {
        Some(p) => serve_file(p, req, None, false).await,
        None => err(StatusCode::NOT_FOUND, "no plan picture yet"),
    }
}

async fn plan_image_set(State(m): App, body: Bytes) -> Response {
    match m.plan.set_image(&body) {
        Ok(p) => Json(json!({"ok": true, "width": p.image_w, "height": p.image_h})).into_response(),
        Err(e) => bad(e),
    }
}

async fn plan_image_delete(State(m): App) -> Response {
    match m.plan.remove_image() {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => bad(e),
    }
}

#[derive(Deserialize)]
struct JourneyQuery {
    /// Look back this many hours (1 to 720, default 24).
    hours: Option<u32>,
}

/// Journeys of the last hours, joined across cameras, with the numbers.
async fn plan_journeys(State(m): App, user: Option<axum::Extension<CurrentUser>>, Query(q): Query<JourneyQuery>) -> Response {
    let plan = plan_for(&m, &user);
    let hours = q.hours.unwrap_or(24).clamp(1, 720) as i64;
    let now = Local::now().timestamp_millis();
    let m2 = m.clone();
    let vis = visible(&user);
    let res = tokio::task::spawn_blocking(move || {
        let mut tracks = m2.tracks.read(now - hours * 3_600_000, now + 60_000);
        if let Some(v) = &vis {
            tracks.retain(|t| v.contains(&t.cam));
        }
        let journeys = crate::tracks::link(&tracks, &plan);
        let stats = crate::tracks::stats(&journeys, &tracks);
        (journeys, stats)
    })
    .await;
    match res {
        Ok((journeys, stats)) => Json(json!({"following": crate::tracks::enabled(), "journeys": journeys, "stats": stats})).into_response(),
        Err(e) => bad(anyhow::anyhow!("{e}")),
    }
}

/// Where people are right now (walks still going), on the plan where the camera is calibrated.
async fn plan_live(State(m): App, user: Option<axum::Extension<CurrentUser>>) -> Response {
    let plan = plan_for(&m, &user);
    let now = Local::now().timestamp_millis();
    let people: Vec<_> = crate::tracks::live(now)
        .into_iter()
        .filter(|(cam, _, _, _)| plan.camera(cam).is_some())
        .map(|(cam, id, label, p)| json!({"cam": cam, "id": id, "label": label, "t": p.t(), "plan": crate::tracks::on_plan(&plan, &cam, &p), "picture": [p.1, p.2]}))
        .collect();
    Json(json!({"following": crate::tracks::enabled(), "people": people})).into_response()
}

async fn plan_tracks_delete(State(m): App) -> Response {
    let m2 = m.clone();
    let n = tokio::task::spawn_blocking(move || m2.tracks.delete_all()).await.unwrap_or(0);
    crate::tracks::reset();
    Json(json!({"ok": true, "deleted_days": n})).into_response()
}

// ---------- the Heat map page (heatmap.rs) ----------

#[derive(Deserialize)]
struct HeatQuery {
    /// Days back (1 to 30, default 7).
    days: Option<u32>,
    /// What to show: motion, objects, people, vehicles, animals, other, unexplained or label:<name>.
    #[serde(default)]
    kind: String,
    /// One camera (default: every camera the account can see).
    camera: Option<String>,
    /// Count what happened inside the areas ignored in the camera's Motion
    /// settings too. Off by default: those areas are left out (the data is
    /// still logged, so this can be switched on at any time).
    #[serde(default)]
    include_ignored: bool,
}

/// Insights → Statistics: how many days, and which cameras (comma-separated ids; none = all).
#[derive(Deserialize)]
struct StatsQuery {
    days: Option<i64>,
    #[serde(default)]
    cameras: Option<String>,
}

/// The cameras a `cameras=a,b` query names (None: no choice, every camera).
fn chosen_cameras(q: Option<&str>) -> Option<Vec<String>> {
    let v: Vec<String> = q?.split(',').map(str::trim).filter(|x| !x.is_empty()).map(String::from).collect();
    (!v.is_empty()).then_some(v)
}

/// Insights → Statistics: alerts counted over the cameras this account may see (`stats::count`), or
/// those of them chosen on the page.
async fn stats(State(m): App, user: Option<axum::Extension<CurrentUser>>, Query(q): Query<StatsQuery>) -> Response {
    let days = q.days.unwrap_or(7).clamp(1, crate::stats::MAX_DAYS);
    let vis = visible(&user);
    let chosen = chosen_cameras(q.cameras.as_deref());
    let shown = |id: &str| vis.as_ref().is_none_or(|v| v.iter().any(|x| x == id)) && chosen.as_ref().is_none_or(|c| c.iter().any(|x| x == id));
    let now = Local::now();
    let from = now - crate::clock::Duration::days(days);
    let cams: Vec<_> = m.cameras().into_iter().filter(|rt| shown(&rt.cfg.id)).collect();
    let states: Vec<_> = m.states.all().into_iter().filter(|s| shown(&s.camera)).collect();
    let m2 = m.clone();
    let out = tokio::task::spawn_blocking(move || {
        let cams: Vec<(String, String, Vec<crate::events::Event>)> = cams.iter().map(|rt| (rt.cfg.id.clone(), rt.cfg.name.clone(), rt.events.between(from, now))).collect();
        let states: Vec<_> = states
            .into_iter()
            .map(|s| {
                let h = m2.states.history(&s.id);
                (s, h)
            })
            .collect();
        crate::stats::count(&cams, &states, days, now)
    })
    .await;
    match out {
        Ok(s) => Json(s).into_response(),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e}")),
    }
}

async fn heatmaps(State(m): App, user: Option<axum::Extension<CurrentUser>>, Query(q): Query<HeatQuery>) -> Response {
    let Some(kind) = crate::heatmap::Kind::parse(&q.kind) else {
        return err(StatusCode::BAD_REQUEST, "kind: motion, objects, people, vehicles, animals, other, unexplained or label:<name>");
    };
    let days = q.days.unwrap_or(7).clamp(1, crate::heatmap::KEEP_DAYS as u32) as i64;
    let now = Local::now();
    let from = now - crate::clock::Duration::days(days);
    let vis = visible(&user);
    let data = m.data_dir.clone();
    let cfg = m.config();
    let mut out = Vec::new();
    for rt in m.cameras() {
        let id = &rt.cfg.id;
        if vis.as_ref().is_some_and(|v| !v.contains(id)) || q.camera.as_ref().is_some_and(|c| c != id) {
            continue;
        }
        let events = rt.events.between(from, now);
        let mask = cfg.cameras.iter().find(|c| c.id == *id).map(|c| c.detect.mask.clone()).unwrap_or_default();
        // The cells the ignore areas cover: left out unless asked for.
        let cells = crate::heatmap::ignore_cells(&mask);
        let has_ignore = cells.is_some();
        let leave_out = if q.include_ignored { None } else { cells };
        let (d, cam, kind) = (data.clone(), id.clone(), kind.clone());
        let heat = tokio::task::spawn_blocking(move || crate::heatmap::select(&crate::heatmap::read(&d, &cam, from, now, &events, leave_out.as_deref()), &kind)).await;
        let Ok(heat) = heat else { continue };
        out.push(json!({ "camera": id, "name": rt.cfg.name, "mask": mask, "has_ignore": has_ignore, "heat": heat }));
    }
    Json(json!({ "days": days, "include_ignored": q.include_ignored, "cameras": out })).into_response()
}

// ---------- daily summary (synopsis.rs) ----------

#[derive(Deserialize)]
struct SynopsisQuery {
    /// Which summary: a day ("2026-11-18") or hours up to a time ("2026-11-19_0630_24h");
    /// default today. (`date` is the same thing.)
    #[serde(alias = "date")]
    when: Option<String>,
    /// Make it again even if one exists.
    #[serde(default)]
    force: bool,
}

fn summary_id(q: &SynopsisQuery) -> String {
    q.when.clone().unwrap_or_else(|| Local::now().format("%Y-%m-%d").to_string())
}

async fn synopsis_get(State(m): App, Path(id): Path<String>, Query(q): Query<SynopsisQuery>) -> Response {
    let _ = camera!(m, id);
    Json(crate::synopsis::status(&m, &id, &summary_id(&q))).into_response()
}

async fn synopsis_start(State(m): App, Path(id): Path<String>, Query(q): Query<SynopsisQuery>) -> Response {
    let _ = camera!(m, id);
    let when = summary_id(&q);
    match crate::synopsis::enqueue(&m, &tokio::runtime::Handle::current(), &id, &when, q.force, false) {
        Ok(_) => Json(crate::synopsis::status(&m, &id, &when)).into_response(),
        Err(e) => err(StatusCode::CONFLICT, format!("{e:#}")),
    }
}

/// Stop one that is queued or being made; or, when it is finished, delete it
/// (its video, picture and details: never footage).
async fn synopsis_delete(State(m): App, Path(id): Path<String>, Query(q): Query<SynopsisQuery>) -> Response {
    let _ = camera!(m, id);
    let when = summary_id(&q);
    if !crate::synopsis::cancel(&id, &when) {
        crate::synopsis::remove(&m, &id, &when);
    }
    Json(json!({ "ok": true })).into_response()
}

async fn synopsis_video(State(m): App, Path(id): Path<String>, Query(q): Query<SynopsisQuery>, req: Request) -> Response {
    let _ = camera!(m, id);
    let when = summary_id(&q);
    match crate::synopsis::file_for(&m, &id, &when, "mp4") {
        Some(p) => serve_file(p, req, Some(format!("{id}-summary-{when}.mp4")), false).await,
        None => err(StatusCode::NOT_FOUND, "no summary for that yet"),
    }
}

async fn synopsis_poster(State(m): App, Path(id): Path<String>, Query(q): Query<SynopsisQuery>, req: Request) -> Response {
    let _ = camera!(m, id);
    match crate::synopsis::file_for(&m, &id, &summary_id(&q), "jpg") {
        Some(p) => serve_file(p, req, None, false).await,
        None => err(StatusCode::NOT_FOUND, "no picture for that summary"),
    }
}

/// The finished summaries (cards for the Summaries tab) and what is being made.
async fn summaries_list(State(m): App, user: Option<axum::Extension<CurrentUser>>) -> Response {
    let vis = visible(&user);
    let (cards, active) = crate::synopsis::list(&m, vis.as_deref(), 60);
    let cfg = m.config();
    Json(json!({ "cards": cards, "active": active, "objects": crate::synopsis::wanted_kinds(&cfg.summary.objects), "schedule": { "enabled": cfg.summary.enabled, "time": cfg.summary.time, "hours": cfg.summary.hours } })).into_response()
}

#[derive(Deserialize)]
struct MakeSummaries {
    /// Cameras (empty = every camera the account can see).
    #[serde(default)]
    cameras: Vec<String>,
    /// A day or window id (see `synopsis::parse_id`); default today so far.
    when: Option<String>,
    #[serde(default)]
    force: bool,
}

/// Ask for summaries for several cameras at once (they are made one after another).
async fn summaries_make(State(m): App, user: Option<axum::Extension<CurrentUser>>, Json(r): Json<MakeSummaries>) -> Response {
    let vis = visible(&user);
    let mut cams = allowed_cameras(r.cameras, vis);
    if cams.is_empty() {
        cams = m.cameras().iter().map(|c| c.cfg.id.clone()).collect();
    }
    let when = r.when.unwrap_or_else(|| Local::now().format("%Y-%m-%d").to_string());
    let handle = tokio::runtime::Handle::current();
    let (mut queued, mut existing, mut failed) = (0, 0, Vec::new());
    for c in &cams {
        match crate::synopsis::enqueue(&m, &handle, c, &when, r.force, false) {
            Ok(crate::synopsis::Enqueued::Queued) => queued += 1,
            Ok(crate::synopsis::Enqueued::Exists) => existing += 1,
            Err(e) => failed.push(format!("{c}: {e:#}")),
        }
    }
    if queued + existing == 0 && !failed.is_empty() {
        return err(StatusCode::CONFLICT, failed.join("; "));
    }
    Json(json!({ "queued": queued, "existing": existing, "failed": failed })).into_response()
}

// ---------- drive health (smart.rs) ----------

async fn smart_get() -> Response {
    Json(crate::smart::overview()).into_response()
}

/// Install smartmontools (Windows), then check the drives. Admin only.
async fn smart_install() -> Response {
    match crate::smart::install().await {
        Ok(o) => Json(o).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, format!("{e:#}")),
    }
}

async fn smart_scan() -> Response {
    Json(crate::smart::refresh().await).into_response()
}

// ---------- learned states (states.rs) ----------

#[derive(Deserialize)]
struct StateReq {
    #[serde(default)]
    camera: String,
    name: String,
    #[serde(default)]
    region: Option<[f32; 4]>,
    #[serde(default = "state_interval")]
    interval_secs: u32,
    #[serde(default)]
    notify: bool,
    #[serde(default)]
    labels: Vec<String>,
    /// The painted area (its box becomes the region); "" = `region` alone.
    #[serde(default)]
    mask: String,
    /// Only say what changing the area would do to the examples.
    #[serde(default)]
    preview: bool,
}

fn state_interval() -> u32 {
    10
}

/// The state, if the account may see its camera.
#[allow(clippy::result_large_err)] // the error is the answer to send
fn state_for(m: &Manager, user: &Option<axum::Extension<CurrentUser>>, id: &str) -> Result<crate::states::State, Response> {
    let Some(s) = m.states.get(id) else {
        return Err(err(StatusCode::NOT_FOUND, "no such state"));
    };
    if let Some(denied) = camera_denied(user, &s.camera) {
        return Err(denied);
    }
    Ok(s)
}

async fn states_list(State(m): App, user: Option<axum::Extension<CurrentUser>>) -> Response {
    let vis = visible(&user);
    let list: Vec<_> = m.states.all().into_iter().filter(|s| vis.as_ref().is_none_or(|v| v.contains(&s.camera))).map(|s| m.states.info(&s)).collect();
    Json(list).into_response()
}

async fn states_create(State(m): App, Json(r): Json<StateReq>) -> Response {
    if m.camera(&r.camera).is_none() {
        return err(StatusCode::NOT_FOUND, "camera not found");
    }
    match m.states.create(&r.camera, &r.name, r.region, r.interval_secs, r.notify, &r.labels) {
        Ok(id) => Json(json!({ "ok": true, "id": id })).into_response(),
        Err(e) => bad(e),
    }
}

/// Change a state; with `preview`, only how many examples a new area keeps
/// (cut to it) and loses. Pictures are read and cut off the async threads.
async fn states_update(State(m): App, Path(id): Path<String>, Json(r): Json<StateReq>) -> Response {
    let out = tokio::task::spawn_blocking(move || {
        if r.preview { m.states.recut_preview(&id, r.region, &r.mask) } else { m.states.update(&id, &r.name, r.region, &r.mask, r.interval_secs, r.notify) }
    })
    .await;
    match out {
        Ok(Ok(c)) => Json(json!({ "ok": true, "kept": c.kept, "lost": c.lost })).into_response(),
        Ok(Err(e)) => bad(e),
        Err(e) => bad(anyhow::anyhow!("{e}")),
    }
}

async fn states_delete(State(m): App, Path(id): Path<String>) -> Response {
    match m.states.delete(&id) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => bad(e),
    }
}

#[derive(Deserialize)]
struct ExampleReq {
    label: String,
    /// A moment of the camera's recording to take the picture from (an example from the footage);
    /// none: the camera's picture now.
    #[serde(default)]
    at: Option<crate::clock::DateTime<crate::clock::Local>>,
}

/// Take the camera's picture now (or at a moment of its recording) as an example of a state.
async fn states_add_example(State(m): App, user: Option<axum::Extension<CurrentUser>>, Path(id): Path<String>, Json(r): Json<ExampleReq>) -> Response {
    let s = match state_for(&m, &user, &id) {
        Ok(s) => s,
        Err(e) => return e,
    };
    let Some(rt) = m.camera(&s.camera) else {
        return err(StatusCode::NOT_FOUND, "camera not found");
    };
    let models = m.data_dir.join("models");
    let model_id = crate::clip::id_of(&m.config().ai.states_model);
    if !crate::clip::ready(&models, &model_id) {
        // The picture model (about 420 MB) is fetched once, in the background.
        let (dir, id2) = (models.clone(), model_id.clone());
        tokio::spawn(async move {
            if let Err(e) = crate::clip::model(&dir, &id2).await {
                tracing::warn!("learned states: {e:#}");
            }
        });
        return err(StatusCode::SERVICE_UNAVAILABLE, "Downloading the picture model the first time. Try again in a few minutes (Settings → Tasks shows the progress).");
    }
    let clip = match crate::clip::model(&models, &model_id).await {
        Ok(c) => c,
        Err(e) => return bad(e),
    };
    // From the footage: the recording's own picture then (its whole picture, as recorded).
    let (frame, hd) = match r.at {
        Some(at) => match crate::states::picture_at(&m, &rt, at).await {
            Ok(f) => (f, true),
            Err(e) => return err(StatusCode::NOT_FOUND, format!("{e:#}")),
        },
        None => match crate::states::picture(&m, &rt, &s).await {
            Ok(x) => x,
            Err(e) => return bad(e),
        },
    };
    // The whole picture is kept too, in full quality where the camera has
    // it, so the area can be changed later and the example cut to it.
    let whole =
        if !hd && rt.cfg.has_sub() { crate::detect::hd_frame(&rt.relay_main, &m.config().server.ffmpeg_path).await.unwrap_or_else(|_| frame.clone()) } else { frame.clone() };
    let piece = crate::states::piece(&s, &frame);
    let out =
        tokio::task::spawn_blocking(move || -> anyhow::Result<(Vec<f32>, Vec<u8>, Vec<u8>)> { Ok((clip.region(&piece)?, piece.fit(240).jpeg(80)?, whole.fit(1920).jpeg(85)?)) })
            .await;
    let (v, jpg, whole) = match out {
        Ok(Ok(x)) => x,
        Ok(Err(e)) => return bad(e),
        Err(e) => return bad(anyhow::anyhow!("{e}")),
    };
    match m.states.add_example(&id, &r.label, &v, &jpg, Some(&whole), &crate::clip::tag(&model_id)) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => bad(e),
    }
}

#[derive(Deserialize)]
struct PictureAt {
    at: DateTime<Local>,
    /// From the sub-stream copy when there is one (moving through the footage).
    #[serde(default)]
    quick: bool,
}

/// The state's camera's picture at a moment of its recording (the "From
/// recordings" pop-up, to find a moment to add as an example): the same
/// picture `states_add_example` would take, as a JPEG.
async fn states_picture(State(m): App, user: Option<axum::Extension<CurrentUser>>, Path(id): Path<String>, Query(q): Query<PictureAt>) -> Response {
    let s = match state_for(&m, &user, &id) {
        Ok(s) => s,
        Err(e) => return e,
    };
    let Some(rt) = m.camera(&s.camera) else {
        return err(StatusCode::NOT_FOUND, "camera not found");
    };
    match crate::states::picture_jpeg_at(&m, &rt, q.at, q.quick, 1280).await {
        Ok(jpg) => ([(header::CONTENT_TYPE, "image/jpeg"), (header::CACHE_CONTROL, "private, max-age=3600")], jpg).into_response(),
        Err(e) => err(StatusCode::NOT_FOUND, format!("{e:#}")),
    }
}

/// Look now (Check now on the page): wait for the answer, up to 30 s.
async fn states_check(State(m): App, user: Option<axum::Extension<CurrentUser>>, Path(id): Path<String>) -> Response {
    let s = match state_for(&m, &user, &id) {
        Ok(s) => s,
        Err(e) => return e,
    };
    if !s.ready() {
        return err(StatusCode::BAD_REQUEST, "Add examples of at least two states first.");
    }
    let before = m.states.current(&id).checked;
    m.states.check_now(&id);
    let until = std::time::Instant::now() + Duration::from_secs(30);
    while m.states.current(&id).checked == before && std::time::Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    Json(m.states.info(&s)).into_response()
}

// ---------- package delivery: pictures of the spot when empty ----------
/// Where a camera's "empty spot" pictures are (see `detect.rs`, `empty_spot_pictures`).
fn package_empty_dir(m: &Manager, id: &str) -> Option<std::path::PathBuf> {
    let cfg = m.config();
    cfg.cameras.iter().find(|c| c.id == id).map(|c| cfg.camera_dir(c).join(crate::detect::EMPTY_SPOT_DIR))
}

async fn package_empty_list(State(m): App, user: Option<axum::Extension<CurrentUser>>, Path(id): Path<String>) -> Response {
    if let Some(denied) = camera_denied(&user, &id) {
        return denied;
    }
    let Some(dir) = package_empty_dir(&m, &id) else { return err(StatusCode::NOT_FOUND, "camera not found") };
    let mut files: Vec<String> =
        std::fs::read_dir(dir).map(|d| d.flatten().filter_map(|e| e.file_name().to_str().map(String::from)).filter(|n| n.ends_with(".jpg")).collect()).unwrap_or_default();
    files.sort();
    Json(files).into_response()
}

/// Take a picture of the spot as it is now, as one more "this is empty".
async fn package_empty_add(State(m): App, user: Option<axum::Extension<CurrentUser>>, Path(id): Path<String>) -> Response {
    if let Some(denied) = camera_denied(&user, &id) {
        return denied;
    }
    let (Some(dir), Some(rt)) = (package_empty_dir(&m, &id), m.camera(&id)) else { return err(StatusCode::NOT_FOUND, "camera not found") };
    let frame = match crate::states::current_frame(&m, &rt).await {
        Ok(f) => f,
        Err(e) => return bad(e),
    };
    let have = std::fs::read_dir(&dir).map(|d| d.flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".jpg")).count()).unwrap_or(0);
    if have >= crate::detect::EMPTY_SPOT_MAX {
        return err(StatusCode::BAD_REQUEST, format!("{} pictures is plenty: remove one to add another", crate::detect::EMPTY_SPOT_MAX));
    }
    let res = (|| -> anyhow::Result<String> {
        std::fs::create_dir_all(&dir)?;
        let name = format!("empty-{}.jpg", crate::clock::Utc::now().timestamp_millis());
        std::fs::write(dir.join(&name), frame.fit(640).jpeg(85)?)?;
        Ok(name)
    })();
    match res {
        Ok(name) => {
            // Shown empty: the parcel watch forgets any parcel it thought was there.
            if let Some(d) = rt.detector() {
                d.parcel_reset();
            }
            Json(json!({ "ok": true, "file": name })).into_response()
        }
        Err(e) => bad(e),
    }
}

/// What the parcel watch sees now (Settings → Parcels, like a learned state's status): the spot as it looks, whether
/// it looks empty or has something on it (against the pictures of it empty), a visit going on or a change being
/// waited on, and the last decision with its time.
async fn package_status(State(m): App, user: Option<axum::Extension<CurrentUser>>, Path(id): Path<String>) -> Response {
    if let Some(denied) = camera_denied(&user, &id) {
        return denied;
    }
    let Some(rt) = m.camera(&id) else { return err(StatusCode::NOT_FOUND, "camera not found") };
    let cfg = m.config();
    let Some(cam) = cfg.cameras.iter().find(|c| c.id == id).cloned() else { return err(StatusCode::NOT_FOUND, "camera not found") };
    let watch = rt.detector().map(|d| d.package_watch()).unwrap_or_default();
    let frame = crate::states::current_frame(&m, &rt).await;
    let dir = cfg.camera_dir(&cam);
    let d = cam.detect.clone();
    let look = match frame {
        Ok(f) => tokio::task::spawn_blocking(move || crate::detect::package_spot_now(&d, &dir, &f)).await.ok().flatten(),
        Err(_) => None,
    };
    let picture = look.as_ref().and_then(|l| l.3.fit(480).jpeg(80).ok()).map(|j| format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(j)));
    Json(json!({
        "watching": cam.detect.packages && look.is_some(),
        "painted": crate::config::decode_mask(&cam.detect.package_mask).is_some_and(|m| m.iter().any(|x| *x)),
        "picture": picture,
        "verdict": look.as_ref().map(|l| l.0),
        "distance": look.as_ref().and_then(|l| l.1),
        "alike_below": crate::detect::EMPTY_SPOT_ALIKE,
        "taught": look.as_ref().map(|l| l.2).unwrap_or(0),
        "visit": watch.visit,
        "waiting_until": watch.waiting_until,
        "present_since": watch.present_since,
        "last": watch.last,
        "checked": Local::now(),
    }))
    .into_response()
}

/// The parcel log over the last `days` (Settings → Parcels → History): the decisions in the window, and the last
/// one before it that knew whether a parcel was there (what the spot was at the window's start).
async fn parcel_history(State(m): App, user: Option<axum::Extension<CurrentUser>>, Path(id): Path<String>, Query(q): Query<HistoryQuery>) -> Response {
    if let Some(denied) = camera_denied(&user, &id) {
        return denied;
    }
    let cfg = m.config();
    let Some(cam) = cfg.cameras.iter().find(|c| c.id == id) else { return err(StatusCode::NOT_FOUND, "camera not found") };
    let from = crate::clock::Local::now() - crate::clock::Duration::days(q.days.clamp(1, crate::detect::PARCEL_HISTORY_DAYS));
    let all = crate::detect::parcel_history(&cfg.camera_dir(cam));
    let before = all.iter().rev().find(|c| c.at < from && c.parcel.is_some()).cloned();
    let changes: Vec<_> = all.into_iter().filter(|c| c.at >= from).collect();
    Json(json!({ "from": from, "before": before, "changes": changes })).into_response()
}

fn package_empty_name_ok(f: &str) -> bool {
    f.ends_with(".jpg") && !f.contains(['/', '\\']) && !f.contains("..")
}

async fn package_empty_file(State(m): App, user: Option<axum::Extension<CurrentUser>>, Path((id, file)): Path<(String, String)>, req: Request) -> Response {
    if let Some(denied) = camera_denied(&user, &id) {
        return denied;
    }
    match package_empty_dir(&m, &id) {
        Some(d) if package_empty_name_ok(&file) && d.join(&file).is_file() => serve_file(d.join(&file), req, None, false).await,
        _ => err(StatusCode::NOT_FOUND, "not found"),
    }
}

async fn package_empty_delete(State(m): App, user: Option<axum::Extension<CurrentUser>>, Path((id, file)): Path<(String, String)>) -> Response {
    if let Some(denied) = camera_denied(&user, &id) {
        return denied;
    }
    match package_empty_dir(&m, &id) {
        Some(d) if package_empty_name_ok(&file) => {
            let _ = std::fs::remove_file(d.join(&file));
            StatusCode::NO_CONTENT.into_response()
        }
        _ => err(StatusCode::NOT_FOUND, "not found"),
    }
}

async fn states_remove_example(State(m): App, Path((id, thumb)): Path<(String, String)>) -> Response {
    match m.states.remove_example(&id, &thumb) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => bad(e),
    }
}

async fn states_example(State(m): App, user: Option<axum::Extension<CurrentUser>>, Path((id, thumb)): Path<(String, String)>, req: Request) -> Response {
    if let Err(e) = state_for(&m, &user, &id) {
        return e;
    }
    match m.states.example_path(&id, &thumb) {
        Some(p) => serve_file(p, req, None, false).await,
        None => err(StatusCode::NOT_FOUND, "not found"),
    }
}

#[derive(Deserialize)]
struct HistoryQuery {
    /// How many days back (1 to `states::HISTORY_DAYS`).
    #[serde(default = "history_days")]
    days: i64,
}

fn history_days() -> i64 {
    7
}

/// A state's changes in the last `days` days, oldest first, and the one
/// before them (what it was when the span starts), for the page's timeline.
async fn states_history(State(m): App, user: Option<axum::Extension<CurrentUser>>, Path(id): Path<String>, Query(q): Query<HistoryQuery>) -> Response {
    if let Err(e) = state_for(&m, &user, &id) {
        return e;
    }
    let from = crate::clock::Local::now() - crate::clock::Duration::days(q.days.clamp(1, crate::states::HISTORY_DAYS));
    let all = m.states.history(&id);
    let before = all.iter().rev().find(|c| c.at < from).cloned();
    let changes: Vec<_> = all.into_iter().filter(|c| c.at >= from).collect();
    Json(json!({ "from": from, "before": before, "changes": changes })).into_response()
}

async fn states_history_pic(State(m): App, user: Option<axum::Extension<CurrentUser>>, Path((id, pic)): Path<(String, String)>, req: Request) -> Response {
    if let Err(e) = state_for(&m, &user, &id) {
        return e;
    }
    match m.states.history_pic(&id, &pic) {
        Some(p) => serve_file(p, req, None, false).await,
        None => err(StatusCode::NOT_FOUND, "not found"),
    }
}

async fn known_update(State(m): App, Path(id): Path<String>, Json(r): Json<KnownReq>) -> Response {
    match m.known.update(&id, Some(&r.name), r.plates) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => bad(e),
    }
}

async fn known_delete(State(m): App, Path(id): Path<String>) -> Response {
    match m.known.delete(&id) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => bad(e),
    }
}

/// Teach with a photo (JPEG in the request body): a person's face, or a
/// vehicle's plate and look.
async fn known_photo(State(m): App, Path(id): Path<String>, body: Bytes) -> Response {
    let res = async {
        let k = m.known.get(&id).ok_or_else(|| anyhow::anyhow!("not found"))?;
        let img = crate::imgutil::decode_jpeg(&body).map_err(|_| anyhow::anyhow!("send the photo as a JPEG picture"))?;
        if k.kind == "person" {
            let mut faces: Vec<_> = m.recog.faces(&img).await?.into_iter().filter(|f| f.score >= 0.7).collect();
            faces.sort_by(|a, b| (b.w * b.h).total_cmp(&(a.w * a.h)));
            let face = faces.first().ok_or_else(|| anyhow::anyhow!("no face found in this photo — use a clear photo of the face"))?;
            // Several people of similar size: we can't tell which one is meant.
            if let Some(second) = faces.get(1)
                && second.w * second.h > face.w * face.h * 0.5
            {
                anyhow::bail!("this photo has {} faces — use a photo of {} alone (or crop it)", faces.len(), k.name);
            }
            let print = m.recog.faceprint(&img, face).await?;
            m.known.add(&id, Some(&print), None, Some(&body))?;
            recheck_faces_soon(&m);
            anyhow::Ok(json!({ "ok": true, "message": format!("Learned {}'s face", k.name) }))
        } else {
            let plates = m.recog.plates(&img).await.unwrap_or_default();
            for p in &plates {
                m.known.add(&id, None, Some(&p.text), None)?;
            }
            m.known.add(&id, None, None, Some(&body))?;
            let what = match plates.first() {
                Some(p) => format!("Read the plate {} and saved the photo", p.text),
                None => "Photo saved (no plate could be read — type it in)".to_string(),
            };
            anyhow::Ok(json!({ "ok": true, "message": what }))
        }
    }
    .await;
    match res {
        Ok(v) => Json(v).into_response(),
        Err(e) => bad(e),
    }
}

/// A person has new faceprints: name the faces of the last 30 days of alerts
/// again (in the background; no AI is run, the faceprints are already stored).
/// Faces someone confirmed or corrected are never changed.
/// Once, when nothing more was said about faces for two seconds: many are often confirmed one after the other.
fn recheck_faces_soon(m: &Arc<Manager>) {
    static ASKED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mine = ASKED.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
    let m = m.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(2)).await;
        if ASKED.load(std::sync::atomic::Ordering::SeqCst) != mine {
            return;
        }
        let n = tokio::task::spawn_blocking(move || crate::identify::recheck_recent(&m, 30)).await.unwrap_or(0);
        if n > 0 {
            tracing::info!("faces: {n} alert(s) named again with what GAZE knows now");
        }
    });
}

async fn known_photo_get(State(m): App, Path((id, name)): Path<(String, String)>, req: Request) -> Response {
    match m.known.photo_path(&id, &name) {
        Some(p) => serve_file(p, req, None, false).await,
        None => err(StatusCode::NOT_FOUND, "not found"),
    }
}

#[derive(Deserialize)]
struct LearnReq {
    camera: String,
    event: String,
    face: usize,
}

/// "This is …": name a face seen in an alert (and learn it), or correct a
/// wrong name: the person it was wrongly taken for stops matching it. The
/// id "none" means "not anyone I know"; "discard" means "unknown: leave it out".
async fn known_learn(State(m): App, user: Option<axum::Extension<CurrentUser>>, Path(id): Path<String>, Json(r): Json<LearnReq>) -> Response {
    if let Some(denied) = camera_denied(&user, &r.camera) {
        return denied;
    }
    let res = (|| {
        let discard = id == "discard";
        let k = if id == "none" || discard { None } else { Some(m.known.get(&id).ok_or_else(|| anyhow::anyhow!("not found"))?) };
        let c = m.camera(&r.camera).ok_or_else(|| anyhow::anyhow!("camera not found"))?;
        let e = c.events.get(&r.event).ok_or_else(|| anyhow::anyhow!("alert not found"))?;
        let f = e.faces.get(r.face).ok_or_else(|| anyhow::anyhow!("face not found"))?;
        let print = crate::known::unpack(&f.print);
        let new_name = k.as_ref().map(|k| k.name.clone());
        // Wrongly named before: that person no longer matches this face.
        let old = f.name.clone().filter(|o| Some(o) != new_name.as_ref());
        if let Some(o) = &old {
            m.known.not_this(o, &print)?;
        }
        // Confirming a name GAZE gave ("✓ Right"): the face is added to
        // that person's profile too, so they're recognised more surely.
        let again = f.confirmed && f.name == new_name;
        let confirming = !f.confirmed && f.name.is_some() && f.name == new_name;
        if let Some(k) = &k
            && !again
        {
            let photo = std::fs::read(c.events.dir().join(&f.file)).ok();
            m.known.add(&k.id, Some(&print), None, photo.as_deref())?;
        }
        let notes = c.events.edit(&r.event, |e| {
            if let Some(f) = e.faces.iter_mut().find(|x| x.file == f.file) {
                (f.confirmed, f.ignored, f.name) = (true, discard, new_name.clone());
            }
            // The alert's notes: who was recognised, and whether a face is unknown.
            crate::identify::face_notes(e);
            e.notes.clone()
        });
        anyhow::Ok((
            notes,
            match (new_name, old) {
                (Some(n), Some(o)) => format!("Corrected — this is {n}, not {o}. GAZE won't take this face for {o} again."),
                (Some(n), None) if again => format!("Already confirmed — this is {n}"),
                (Some(n), None) if confirming => format!("Confirmed — this is {n}. Added to {n}'s faces, so GAZE knows them better."),
                (Some(n), None) => format!("Learned — this is {n}. Added to {n}'s faces."),
                (None, Some(o)) if discard => format!("Discarded — not {o}, and GAZE won't ask about this face again."),
                (None, Some(o)) => {
                    format!("Corrected — not {o}. GAZE won't take this face for {o} again.")
                }
                (None, None) if discard => "Discarded — GAZE won't ask about this face again".to_string(),
                (None, None) => "Marked as someone you don't know".to_string(),
            },
        ))
    })();
    match res {
        Ok((notes, message)) => {
            // The person has more to be recognised by now: older alerts are looked at again.
            recheck_faces_soon(&m);
            Json(json!({ "ok": true, "message": message, "notes": notes })).into_response()
        }
        Err(e) => bad(e),
    }
}

/// The kinds of alert a camera can raise, for the Alerts page's filter.
fn alert_kinds(c: &crate::config::CameraConfig, ai: &crate::config::AiConfig) -> Vec<&'static str> {
    let d = &c.detect;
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
    k
}

// ---------- new faces & plates ----------

fn recent_events(m: &Manager, days: i64) -> Vec<crate::events::Event> {
    let now = Local::now();
    m.cameras().iter().flat_map(|c| c.events.between(now - crate::clock::Duration::days(days), now)).collect()
}

#[derive(Deserialize)]
struct FacesQuery {
    #[serde(default)]
    days: Option<i64>,
}

/// Every face found in alerts (Settings → Check faces), newest first: who
/// GAZE took it for, and whether someone has confirmed it.
async fn all_faces(State(m): App, user: Option<axum::Extension<CurrentUser>>, Query(q): Query<FacesQuery>) -> Response {
    let vis = visible(&user);
    let names: std::collections::HashMap<String, String> = m.cameras().iter().map(|c| (c.cfg.id.clone(), c.cfg.name.clone())).collect();
    let mut evs = recent_events(&m, q.days.unwrap_or(30).clamp(1, 365));
    evs.retain(|e| !e.faces.is_empty() && vis.as_ref().is_none_or(|v| v.contains(&e.camera)));
    evs.sort_by_key(|x| std::cmp::Reverse(x.start));
    let mut out = Vec::new();
    for e in &evs {
        for (i, f) in e.faces.iter().enumerate() {
            if f.ignored {
                continue;
            }
            out.push(json!({
                "camera": e.camera,
                "camera_name": names.get(&e.camera).cloned().unwrap_or_else(|| e.camera.clone()),
                "event": e.id,
                "face": i,
                "time": e.start,
                "name": f.name,
                "confirmed": f.confirmed,
                "picture": format!("media/{}/events/{}", e.camera, f.file),
            }));
            if out.len() >= 3000 {
                break;
            }
        }
    }
    Json(out).into_response()
}

#[derive(Deserialize)]
struct InboxRange {
    from: Option<DateTime<Local>>,
    to: Option<DateTime<Local>>,
}

/// New faces and plates (not named yet), from the last 30 days, or from the
/// days asked for (the Alerts page's "New faces & plates" filter).
async fn inbox_list(State(m): App, user: Option<axum::Extension<CurrentUser>>, Query(r): Query<InboxRange>) -> Response {
    let vis = visible(&user);
    let mut evs = match (r.from, r.to) {
        (Some(from), Some(to)) => m.cameras().iter().flat_map(|c| c.events.between(from, to)).collect(),
        _ => recent_events(&m, 30),
    };
    evs.retain(|e| vis.as_ref().is_none_or(|v| v.contains(&e.camera)));
    let d = crate::inbox::dismissed(&m.data_dir);
    let faces = crate::inbox::group_faces(&evs, &d);
    let plates = crate::inbox::group_plates(&evs, &d, |p| m.known.match_plate(p).is_some());
    Json(json!({ "faces": faces, "plates": plates })).into_response()
}

#[derive(Deserialize)]
struct InboxReq {
    /// Known person / vehicle id (assign).
    #[serde(default)]
    known: String,
    #[serde(default)]
    members: Vec<crate::inbox::FaceRef>,
    #[serde(default)]
    plate: String,
}

/// Name every alert a face group is in, and learn the face.
async fn inbox_assign(State(m): App, Json(r): Json<InboxReq>) -> Response {
    let res = (|| {
        let k = m.known.get(&r.known).ok_or_else(|| anyhow::anyhow!("choose a person or vehicle"))?;
        if !r.plate.is_empty() {
            if k.kind != "vehicle" {
                anyhow::bail!("a number plate belongs to a vehicle");
            }
            m.known.add(&k.id, None, Some(&r.plate), None)?;
            // Alerts with this plate now say whose it is.
            let mut n = 0;
            for c in m.cameras() {
                for e in c.events.between(Local::now() - crate::clock::Duration::days(30), Local::now()) {
                    if !e.plates.iter().any(|p| crate::recog::plate_matches(p, &r.plate)) {
                        continue;
                    }
                    let note = format!("Plate {} — {}", r.plate, k.name);
                    c.events.edit(&e.id, |e| {
                        e.notes.retain(|x| !x.ends_with(&format!(" plate {}", r.plate)));
                        if !e.notes.contains(&note) {
                            e.notes.push(note);
                        }
                    });
                    n += 1;
                }
            }
            return anyhow::Ok(format!("Plate {} is {} — {n} alert(s) updated", r.plate, k.name));
        }
        if k.kind != "person" {
            anyhow::bail!("a face belongs to a person");
        }
        let mut prints = Vec::new();
        let mut photo = None;
        for f in &r.members {
            let Some(c) = m.camera(&f.camera) else {
                continue;
            };
            let Some(e) = c.events.get(&f.event) else {
                continue;
            };
            let Some(face) = e.faces.get(f.face) else {
                continue;
            };
            prints.push(crate::known::unpack(&face.print));
            if photo.is_none() {
                photo = std::fs::read(c.events.dir().join(&face.file)).ok();
            }
            c.events.edit(&f.event, |e| {
                if let Some(x) = e.faces.iter_mut().find(|x| x.file == face.file) {
                    x.name = Some(k.name.clone());
                }
                crate::identify::face_notes(e);
            });
        }
        anyhow::ensure!(!prints.is_empty(), "those alerts are gone");
        for (i, p) in crate::inbox::learn_set(&prints).iter().enumerate() {
            m.known.add(&k.id, Some(p), None, if i == 0 { photo.as_deref() } else { None })?;
        }
        anyhow::Ok(format!("This is {} — {} alert(s) named and the face learned", k.name, r.members.len()))
    })();
    match res {
        Ok(msg) => Json(json!({ "ok": true, "message": msg })).into_response(),
        Err(e) => bad(e),
    }
}

/// "Not interesting": hide a face (a passer-by) or a plate from the list.
async fn inbox_dismiss(State(m): App, Json(r): Json<InboxReq>) -> Response {
    let mut d = crate::inbox::dismissed(&m.data_dir);
    if !r.plate.is_empty() {
        d.plates.push(r.plate.clone());
    } else if let Some(f) = r.members.first()
        && let Some(e) = m.camera(&f.camera).and_then(|c| c.events.get(&f.event))
        && let Some(p) = crate::inbox::print_of(&e, f.face)
    {
        d.faces.push(p);
    } else {
        return err(StatusCode::BAD_REQUEST, "nothing to hide");
    }
    match crate::inbox::save_dismissed(&m.data_dir, &d) {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => bad(e),
    }
}

async fn put_dashboard(State(m): App, user: Option<axum::Extension<CurrentUser>>, Query(dq): Query<DeviceQuery>, Json(d): Json<DashboardConfig>) -> Response {
    // Saved as this user's own layout for this kind of device.
    let res = match &user {
        Some(u) => m.users.set_layout(&u.0.0.username, device_kind(&dq.device), d),
        None => m.update_dashboard(d).await,
    };
    match res {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => bad(e),
    }
}

/// What the Evidence Locker holds, for the backup page (admin only: /api/config/).
async fn locker_size() -> Response {
    let (cases, items, bytes) = tokio::task::spawn_blocking(crate::cases::stats).await.unwrap_or_default();
    Json(json!({ "cases": cases, "items": items, "bytes": bytes })).into_response()
}

#[derive(Deserialize)]
struct ExportCfgQuery {
    /// The password of the account asking (admin): a backup holds the
    /// whole setup.
    #[serde(default)]
    password: String,
    #[serde(default)]
    passwords: bool,
    /// What goes in (all by default).
    #[serde(default = "yes")]
    settings: bool,
    #[serde(default = "yes")]
    users: bool,
    /// People & vehicles: names, plates, photos and everything GAZE has
    /// learned about them (faceprints, corrections).
    #[serde(default = "yes")]
    people: bool,
    /// What GAZE has learned along the way: which alerts have been viewed.
    #[serde(default = "yes")]
    learned: bool,
    /// Learned states (garage door open / shut…) with their example pictures.
    #[serde(default = "yes")]
    states: bool,
    /// The Evidence Locker: every case with its notes, videos and pictures.
    /// Off by default (it can be many gigabytes).
    #[serde(default)]
    locker: bool,
}

/// A file that is deleted once it has been sent (or the connection ends).
struct TempDownload {
    stream: Option<tokio_util::io::ReaderStream<tokio::fs::File>>,
    path: PathBuf,
}
impl futures_util::Stream for TempDownload {
    type Item = std::io::Result<Bytes>;
    fn poll_next(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<Option<Self::Item>> {
        match self.stream.as_mut() {
            Some(s) => std::pin::Pin::new(s).poll_next(cx),
            None => std::task::Poll::Ready(None),
        }
    }
}
impl Drop for TempDownload {
    fn drop(&mut self) {
        self.stream = None; // closed first (Windows can't delete an open file)
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Send a ZIP made for this download, then delete it.
async fn send_zip(path: PathBuf, name: String) -> Response {
    let file = match tokio::fs::File::open(&path).await {
        Ok(f) => f,
        Err(e) => return bad(e.into()),
    };
    let len = file.metadata().await.map(|x| x.len()).unwrap_or(0);
    let body = Body::from_stream(TempDownload { stream: Some(tokio_util::io::ReaderStream::new(file)), path });
    (
        [
            (header::CONTENT_TYPE, "application/zip".to_string()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\"")),
            (header::CONTENT_LENGTH, len.to_string()),
        ],
        body,
    )
        .into_response()
}

/// Backup format (manifest.json in the .zip). Version 1 (before 0.6.89)
/// had no manifest. Every version reads every older backup; an older GAZE
/// reading a newer backup ignores the settings it doesn't know.
const BACKUP_FORMAT: u32 = 2;

/// Download the whole setup as one backup file (.zip): settings, cameras
/// and profiles (settings.toml), users with their layouts (users.json), and
/// people & vehicles with their photos (known.json, known/). Without
/// `passwords`, every password, key and token is left out.
async fn export_config(
    State(m): App,
    user: Option<axum::Extension<CurrentUser>>,
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<std::net::SocketAddr>,
    Json(q): Json<ExportCfgQuery>,
) -> Response {
    // The administrator's own password again (a signed-in browser left
    // open isn't enough to take the whole setup away).
    let name = user.map(|u| u.0.0.username.clone()).unwrap_or_default();
    if !name.is_empty() {
        let (m2, pw, from) = (m.clone(), q.password.clone(), addr.ip().to_string());
        let ok = check_password_blocking(move || m2.users.check(&name, &pw, &from)).await;
        if !matches!(ok, Some(Ok(_))) {
            return err(StatusCode::FORBIDDEN, "that password isn't right — enter your own (administrator) password to export");
        }
    }
    let mut cfg = m.config();
    if !q.passwords {
        cfg.remove_secrets();
    }
    // Written to a file (the Evidence Locker can be many gigabytes), then sent.
    let tmp = m.data_dir.join("tmp").join(format!("backup-{}.zip", Local::now().format("%Y%m%d%H%M%S%3f")));
    let (m2, tmp2) = (m.clone(), tmp.clone());
    let res = tokio::task::spawn_blocking(move || {
        use std::io::Write;
        let _ = std::fs::create_dir_all(tmp2.parent().unwrap_or(std::path::Path::new(".")));
        let mut z = zip::ZipWriter::new(std::fs::File::create(&tmp2)?);
        let opt = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        let mut parts = Vec::new();
        if q.settings {
            z.start_file("settings.toml", opt)?;
            z.write_all(cfg.to_toml()?.as_bytes())?;
            parts.push("settings");
        }
        if q.users {
            z.start_file("users.json", opt)?;
            z.write_all(&m2.users.export(q.passwords))?;
            parts.push("users");
        }
        if q.people {
            let (known, photos) = m2.known.export();
            z.start_file("known.json", opt)?;
            z.write_all(&known)?;
            // Photos are JPEGs already: stored as they are.
            let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored).large_file(true);
            for (name, b) in photos {
                z.start_file(name, stored)?;
                z.write_all(&b)?;
            }
            parts.push("people");
        }
        if q.states {
            let (states, pictures) = m2.states.export();
            z.start_file("states.json", opt)?;
            z.write_all(&states)?;
            let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            for (name, b) in pictures {
                z.start_file(name, stored)?;
                z.write_all(&b)?;
            }
            parts.push("states");
        }
        if q.learned {
            // (Whitelisted small files of the data folder.)
            for f in ["alerts-seen.json"] {
                if let Ok(b) = std::fs::read(m2.data_dir.join(f)) {
                    z.start_file(format!("data/{f}"), opt)?;
                    z.write_all(&b)?;
                }
            }
            parts.push("learned");
        }
        if q.locker {
            // Videos and pictures are compressed already: stored as they are.
            let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored).large_file(true);
            let (cases, files, _) = crate::cases::backup_files();
            z.start_file("locker/cases.json", opt)?;
            z.write_all(&serde_json::to_vec_pretty(&cases)?)?;
            for (name, path) in files {
                z.start_file(name, stored)?;
                std::io::copy(&mut std::fs::File::open(path)?, &mut z)?;
            }
            parts.push("locker");
        }
        z.start_file("manifest.json", opt)?;
        z.write_all(
            serde_json::to_string_pretty(&json!({
                "gaze_backup": BACKUP_FORMAT,
                "gaze_version": env!("CARGO_PKG_VERSION"),
                "made": Local::now().to_rfc3339(),
                "contains": parts,
                "passwords": q.passwords,
            }))?
            .as_bytes(),
        )?;
        z.finish()?;
        anyhow::Ok(())
    })
    .await;
    let res = match res {
        Ok(r) => r,
        Err(e) => Err(anyhow::anyhow!("{e}")),
    };
    match res {
        Ok(()) => send_zip(tmp, format!("gaze-backup-{}.zip", Local::now().format("%Y-%m-%d"))).await,
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            bad(e)
        }
    }
}

#[derive(Deserialize)]
struct ImportQuery {
    #[serde(default = "yes")]
    keep_login: bool,
}
fn yes() -> bool {
    true
}

/// Restore a backup: the .zip from Export, or an older settings-only .toml.
/// Passwords the backup left out are kept from the settings in use. It can bring accounts along, so it needs the
/// administrator's password too (in a header, as base64 of UTF-8: the body is the file).
async fn import_config(State(m): App, Query(q): Query<ImportQuery>, admin: Admin, body: Body) -> Response {
    let given = admin.headers.get("x-gaze-password").and_then(|v| base64::engine::general_purpose::STANDARD.decode(v).ok()).and_then(|b| String::from_utf8(b).ok());
    if let Err(res) = admin.password_again(&m, &given.unwrap_or_default()).await {
        // (Taken to its end: a browser still sending doesn't show the answer.)
        let mut rest = body.into_data_stream();
        while let Some(Ok(_)) = futures_util::StreamExt::next(&mut rest).await {}
        return res;
    }
    // The upload goes to a file first (a backup with an Evidence Locker can be
    // many gigabytes), and is read from there.
    let tmp = m.data_dir.join("tmp").join(format!("import-{}.zip", Local::now().format("%Y%m%d%H%M%S%3f")));
    let res = import_config_inner(&m, q, body, &tmp).await;
    let _ = std::fs::remove_file(&tmp);
    match res {
        Ok((n, restart, what)) => Json(json!({ "ok": true, "cameras": n, "restart_required": restart, "message": format!("Imported {what}.") })).into_response(),
        Err(e) => bad(e),
    }
}

/// Put the Evidence Locker of a backup (`locker/…`) back: cases already here
/// are left as they are (evidence is never overwritten). Returns what was
/// added and skipped.
fn import_locker(zip_path: &std::path::Path) -> anyhow::Result<Option<(usize, usize)>> {
    use std::io::Read;
    let mut z = zip::ZipArchive::new(std::fs::File::open(zip_path)?)?;
    let cases: Vec<crate::cases::Case> = {
        let Ok(f) = z.by_name("locker/cases.json") else { return Ok(None) };
        let mut b = Vec::new();
        f.take(64 * 1024 * 1024).read_to_end(&mut b)?;
        serde_json::from_slice(&b)?
    };
    let (mut added, mut skipped) = (0, 0);
    for c in cases {
        let id = c.id.clone();
        let wanted: Vec<String> = c.items.iter().flat_map(|i| [i.video.clone(), i.picture.clone()]).flatten().collect();
        let Some(dir) = crate::cases::import_case(c)? else {
            skipped += 1;
            continue;
        };
        for name in wanted {
            // Only the files the case's items name, never a path.
            if !crate::cases::plain_file_name(&name) {
                continue;
            }
            if let Ok(mut f) = z.by_name(&format!("locker/{id}/{name}")) {
                std::io::copy(&mut f, &mut std::fs::File::create(dir.join(&name))?)?;
            }
        }
        added += 1;
    }
    Ok(Some((added, skipped)))
}

async fn import_config_inner(m: &Arc<Manager>, q: ImportQuery, body: Body, tmp: &std::path::Path) -> anyhow::Result<(usize, bool, String)> {
    save_upload(body, tmp, u64::MAX).await?;

    async {
        // Every file in the backup except the locker's (at most 500 MB unpacked).
        let tp = tmp.to_path_buf();
        let (is_zip, files, plain) = tokio::task::spawn_blocking(move || {
            use std::io::Read;
            let mut head = [0u8; 2];
            let n = std::fs::File::open(&tp)?.read(&mut head)?;
            let is_zip = n == 2 && &head == b"PK";
            let mut files: std::collections::HashMap<String, Vec<u8>> = std::collections::HashMap::new();
            let mut plain = Vec::new();
            if is_zip {
                let mut z = zip::ZipArchive::new(std::fs::File::open(&tp)?)?;
                let mut total = 0u64;
                for i in 0..z.len() {
                    let f = z.by_index(i)?;
                    if !f.is_file() {
                        continue;
                    }
                    let name = f.name()?.to_string();
                    if name.starts_with("locker/") {
                        continue;
                    }
                    let mut b = Vec::new();
                    f.take(500 * 1024 * 1024 - total).read_to_end(&mut b)?;
                    total += b.len() as u64;
                    anyhow::ensure!(total < 500 * 1024 * 1024, "the backup is too big");
                    files.insert(name, b);
                }
            } else {
                std::fs::File::open(&tp)?.take(64 * 1024 * 1024).read_to_end(&mut plain)?;
            }
            anyhow::Ok((is_zip, files, plain))
        })
        .await??;
        let body = plain;
        let read = |name: &str| files.get(name).cloned();
        let manifest: Option<serde_json::Value> = read("manifest.json").and_then(|b| serde_json::from_slice(&b).ok());
        let text = match read("settings.toml") {
            Some(b) => Some(String::from_utf8(b)?),
            None if manifest.is_some() => None,
            None if is_zip => anyhow::bail!("this .zip isn't a GAZE backup (no settings.toml in it)"),
            None => Some(String::from_utf8(body.clone()).map_err(|_| anyhow::anyhow!("choose the backup file made by Export (.zip or .toml)"))?),
        };
        let users = read("users.json");
        let known = read("known.json");
        let states = read("states.json");
        let mut parts = Vec::new();
        let (mut n, mut restart) = (0, false);
        if let Some(text) = text {
            // Settings from a newer GAZE: what this version doesn't know is left out.
            let (mut cfg, _) = Config::from_toml(&text)?;
            cfg.keep_secrets_from(&m.config());
            n = cfg.cameras.len();
            restart = m.import(cfg, q.keep_login).await?;
            parts.push(format!("{n} camera(s) and all settings"));
        }
        if let Some(v) = manifest.as_ref().and_then(|m| m["gaze_version"].as_str())
            && v != env!("CARGO_PKG_VERSION")
        {
            tracing::info!("importing a backup made by GAZE {v}");
        }
        if let Some(u) = users {
            let (got, skipped) = m.users.import(&u)?;
            parts.push(format!("{got} user(s) with their layouts"));
            if skipped > 0 {
                parts.push(format!("{skipped} new user(s) skipped — the backup has no passwords; add them in Settings → Users"));
            }
        }
        if let Some(k) = known {
            let got = m.known.import(&k, |id, p| read(&format!("known/{id}/{p}")))?;
            parts.push(format!("{got} people & vehicles"));
        }
        if let Some(st) = states {
            let got = m.states.import(&st, |id, f| read(&format!("states/{id}/{f}")))?;
            parts.push(format!("{got} learned state(s)"));
        }
        // Which alerts have been viewed (read again when GAZE restarts).
        if let Some(b) = read("data/alerts-seen.json")
            && serde_json::from_slice::<serde_json::Value>(&b).is_ok()
        {
            std::fs::write(m.data_dir.join("alerts-seen.json"), b)?;
            restart = true;
            parts.push("which alerts were viewed".to_string());
        }
        if is_zip {
            let tp = tmp.to_path_buf();
            if let Some((added, skipped)) = tokio::task::spawn_blocking(move || import_locker(&tp)).await?? {
                parts.push(format!("{added} Evidence Locker case(s){}", if skipped > 0 { format!(" ({skipped} already here, left as they are)") } else { String::new() }));
            }
        }
        anyhow::Ok((n, restart, parts.join(", ")))
    }
    .await
}

// ---------- cameras ----------

async fn list_cameras(State(m): App) -> Response {
    Json(m.config().cameras).into_response()
}

async fn add_camera(State(m): App, Json(cam): Json<CameraConfig>) -> Response {
    match m.add_camera(cam).await {
        Ok(c) => (StatusCode::CREATED, Json(c)).into_response(),
        Err(e) => bad(e),
    }
}

#[derive(Deserialize)]
struct MoveQuery {
    #[serde(default)]
    move_recordings: bool,
}

#[derive(Deserialize)]
struct CopyReq {
    to: Vec<String>,
    parts: Vec<String>,
}

/// "Copy to other cameras": the chosen parts of this camera's saved settings
/// (`CameraConfig::copy_parts_from`) onto each camera in `to`, each saved as
/// if its own window had been saved. Administrators only (see `allowed`).
async fn copy_camera(State(m): App, Path(id): Path<String>, Json(r): Json<CopyReq>) -> Response {
    let cfg = m.config();
    let Some(from) = cfg.cameras.iter().find(|c| c.id == id).cloned() else { return bad(anyhow::anyhow!("camera not found")) };
    let parts: Vec<String> = r.parts.into_iter().filter(|p| crate::config::COPY_PARTS.contains(&p.as_str())).collect();
    if parts.is_empty() {
        return bad(anyhow::anyhow!("choose what to copy"));
    }
    let mut done = Vec::new();
    for to in r.to.iter().filter(|t| **t != id) {
        let Some(name) = m.config().cameras.iter().find(|c| &c.id == to).map(|c| c.name.clone()) else { continue };
        let copy = |cam: &mut CameraConfig| {
            cam.copy_parts_from(&from, &parts);
            Ok(())
        };
        if let Err(e) = m.update_camera(to, copy, false).await {
            return bad(anyhow::anyhow!("{name}: {e}"));
        }
        done.push(name);
    }
    tracing::info!("settings of camera {} ({}) copied to {}", from.name, parts.join(", "), done.join(", "));
    Json(json!({ "copied": done })).into_response()
}

/// Save a camera: what is sent of its settings (`CameraConfig::with`).
async fn update_camera(State(m): App, Path(id): Path<String>, Query(q): Query<MoveQuery>, Json(sent): Json<serde_json::Value>) -> Response {
    let change = |cam: &mut CameraConfig| {
        *cam = cam.with(sent)?;
        Ok(())
    };
    match m.update_camera(&id, change, q.move_recordings).await {
        Ok(c) => Json(c).into_response(),
        Err(e) => bad(e),
    }
}

#[derive(Deserialize)]
struct FsQuery {
    #[serde(default)]
    path: String,
}

/// Folders on the NVR computer, for choosing where recordings go.
async fn fs_list(Query(q): Query<FsQuery>) -> Response {
    match tokio::task::spawn_blocking(move || crate::fsbrowse::list(&q.path)).await {
        Ok(Ok(l)) => Json(l).into_response(),
        Ok(Err(e)) => bad(e),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize)]
struct MkdirReq {
    parent: String,
    name: String,
}

async fn fs_mkdir(Json(r): Json<MkdirReq>) -> Response {
    match crate::fsbrowse::mkdir(&r.parent, &r.name) {
        Ok(p) => Json(json!({ "path": p })).into_response(),
        Err(e) => bad(e),
    }
}

#[derive(Deserialize)]
struct DeleteQuery {
    #[serde(default)]
    delete_recordings: bool,
}

async fn delete_camera(State(m): App, Path(id): Path<String>, Query(q): Query<DeleteQuery>) -> Response {
    match m.delete_camera(&id, q.delete_recordings).await {
        // (What was deleted, and what stays and why.)
        Ok(d) => Json(d).into_response(),
        Err(e) => bad(e),
    }
}

// ---------- PTZ ----------

/// ONVIF connection for camera settings: the address and login from the
/// PTZ tab, or else from the stream URL (PTZ need not be turned on).
fn device_target(m: &Manager, id: &str) -> anyhow::Result<crate::onvif::Target> {
    let cfg = m.config();
    let cam = cfg.cameras.iter().find(|c| c.id == id).ok_or_else(|| anyhow::anyhow!("camera not found"))?;
    crate::onvif::Target::from(cam, &cam.ptz)
}

/// Whether the camera answers over ONVIF (for its Restart button).
async fn device_get(State(m): App, Path(id): Path<String>) -> Response {
    let t = match device_target(&m, &id) {
        Ok(t) => t,
        Err(e) => return bad(e),
    };
    match crate::onvif::Onvif::default().device_info(&t).await {
        Ok(i) => Json(json!({ "ok": true, "info": i, "address": format!("{}:{}", t.host, t.port) })).into_response(),
        Err(e) => Json(json!({ "ok": false, "error": format!("{e:#}") })).into_response(),
    }
}

/// Everything the camera tells over ONVIF, for its ONVIF tab.
async fn device_report(State(m): App, Path(id): Path<String>) -> Response {
    let t = match device_target(&m, &id) {
        Ok(t) => t,
        Err(e) => return bad(e),
    };
    let r = crate::onvif::Onvif::default().device_report(&t).await;
    Json(json!({ "report": r, "address": format!("{}:{}", t.host, t.port), "computer_utc": crate::clock::Utc::now(), "clock_kept": crate::camclock::status(&t) })).into_response()
}

#[derive(Deserialize)]
struct NetworkReq {
    #[serde(flatten)]
    net: crate::onvif_device::Network,
    /// Also change the camera's stream addresses in the NVR.
    #[serde(default)]
    update_nvr: bool,
}

async fn device_network(State(m): App, Path(id): Path<String>, Json(r): Json<NetworkReq>) -> Response {
    let res = async {
        let t = device_target(&m, &id)?;
        let onvif = crate::onvif::Onvif::default();
        let reboot = onvif.set_network(&t, &r.net).await?;
        // Some cameras only switch address after restarting: restart it now,
        // on the address it still has.
        let mut restarted = false;
        if reboot {
            restarted = onvif.reboot(&t).await.is_ok();
        }
        let new_ip = r.net.ip.trim().to_string();
        let mut updated = false;
        if r.update_nvr && !r.net.dhcp && !new_ip.is_empty() && new_ip != t.host {
            updated = m.change_camera_host(&id, &t.host, &new_ip).await?;
        }
        anyhow::Ok(json!({ "ok": true, "reboot_needed": reboot, "restarted": restarted, "nvr_updated": updated }))
    }
    .await;
    match res {
        Ok(v) => Json(v).into_response(),
        Err(e) => bad(e),
    }
}

#[derive(Deserialize)]
struct TimeReq {
    #[serde(flatten)]
    time: crate::onvif_device::TimeSettings,
    /// Set the camera's clock to this computer's time now.
    #[serde(default)]
    sync_clock: bool,
}

async fn device_time(State(m): App, Path(id): Path<String>, Json(r): Json<TimeReq>) -> Response {
    let res = async {
        let t = device_target(&m, &id)?;
        crate::onvif::Onvif::default().set_time(&t, &r.time, r.sync_clock.then(crate::clock::Utc::now)).await
    }
    .await;
    match res {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => bad(e),
    }
}

async fn device_video(State(m): App, Path(id): Path<String>, Json(r): Json<crate::onvif_device::VideoChange>) -> Response {
    let res = async {
        let t = device_target(&m, &id)?;
        crate::onvif::Onvif::default().set_video(&t, &r).await?;
        // New resolution or format: start recording into a new file with it.
        let m2 = m.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            m2.reconnect_camera(&id).await;
        });
        anyhow::Ok(())
    }
    .await;
    match res {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => bad(e),
    }
}

async fn device_imaging(State(m): App, Path(id): Path<String>, Json(r): Json<crate::onvif_device::ImagingChange>) -> Response {
    let res = async {
        let t = device_target(&m, &id)?;
        crate::onvif::Onvif::default().set_imaging(&t, &r).await
    }
    .await;
    match res {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => bad(e),
    }
}

async fn device_reboot(State(m): App, Path(id): Path<String>) -> Response {
    let res = async {
        let t = device_target(&m, &id)?;
        crate::onvif::Onvif::default().reboot(&t).await
    }
    .await;
    match res {
        Ok(msg) => Json(json!({ "ok": true, "message": msg })).into_response(),
        Err(e) => bad(e),
    }
}

fn ptz_target(m: &Manager, id: &str) -> anyhow::Result<crate::onvif::Target> {
    let cfg = m.config();
    let cam = cfg.cameras.iter().find(|c| c.id == id).ok_or_else(|| anyhow::anyhow!("camera not found"))?;
    if !cam.ptz.enabled {
        anyhow::bail!("PTZ is not turned on for this camera (camera settings → Camera control)");
    }
    crate::onvif::Target::from(cam, &cam.ptz)
}

#[derive(Deserialize)]
struct PtzMove {
    #[serde(default)]
    pan: f32,
    #[serde(default)]
    tilt: f32,
    #[serde(default)]
    zoom: f32,
}

async fn ptz_move(State(m): App, Path(id): Path<String>, Json(mv): Json<PtzMove>) -> Response {
    crate::ptz_auto::manual(&id);
    let r = async {
        let t = ptz_target(&m, &id)?;
        let cfg = m.config();
        // (The camera can be deleted between the two lookups.)
        let p = &cfg.cameras.iter().find(|c| c.id == id).ok_or_else(|| anyhow::anyhow!("camera not found"))?.ptz;
        let (sx, sy) = (if p.invert_pan { -1.0 } else { 1.0 }, if p.invert_tilt { -1.0 } else { 1.0 });
        m.onvif(&id).move_continuous(&t, mv.pan * p.speed * sx, mv.tilt * p.speed * sy, mv.zoom * p.speed).await
    }
    .await;
    match r {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => bad(e),
    }
}

async fn ptz_stop(State(m): App, Path(id): Path<String>) -> Response {
    let r = async { m.onvif(&id).stop(&ptz_target(&m, &id)?).await }.await;
    match r {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => bad(e),
    }
}

async fn ptz_presets(State(m): App, Path(id): Path<String>) -> Response {
    let r = async { m.onvif(&id).presets(&ptz_target(&m, &id)?).await }.await;
    match r {
        Ok(p) => Json(p).into_response(),
        Err(e) => bad(e),
    }
}

#[derive(Deserialize)]
struct PresetReq {
    #[serde(default)]
    token: String,
    #[serde(default)]
    name: String,
}

async fn ptz_goto(State(m): App, Path(id): Path<String>, Json(r): Json<PresetReq>) -> Response {
    crate::ptz_auto::manual(&id);
    let res = async { m.onvif(&id).goto_preset(&ptz_target(&m, &id)?, &r.token).await }.await;
    match res {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => bad(e),
    }
}

#[derive(Deserialize, serde::Serialize)]
struct PatrolReq {
    /// Preset tokens visited in turn.
    patrol: Vec<String>,
    /// Seconds at each (0: straight on to the next).
    patrol_seconds: u32,
    /// Roaming on.
    #[serde(default)]
    roam: bool,
    /// Following people (AI tracking) on.
    #[serde(default)]
    follow: bool,
}

async fn ptz_patrol_get(State(m): App, Path(id): Path<String>) -> Response {
    match m.config().cameras.iter().find(|c| c.id == id) {
        Some(c) => Json(PatrolReq { patrol: c.ptz.patrol.clone(), patrol_seconds: c.ptz.patrol_seconds, roam: c.ptz.roaming(), follow: c.ptz.follow }).into_response(),
        None => err(StatusCode::NOT_FOUND, "no such camera"),
    }
}

/// The preset overlay's "Roam between presets": which, and how long at each.
async fn ptz_patrol_put(State(m): App, Path(id): Path<String>, Json(r): Json<PatrolReq>) -> Response {
    if !m.config().cameras.iter().any(|c| c.id == id) {
        return err(StatusCode::NOT_FOUND, "no such camera");
    }
    if r.roam && r.patrol.len() < 2 {
        return err(StatusCode::BAD_REQUEST, "tick at least two presets to roam between");
    }
    let change = |cam: &mut CameraConfig| {
        cam.ptz.patrol = r.patrol.into_iter().take(64).collect();
        cam.ptz.patrol_seconds = r.patrol_seconds.min(3600);
        cam.ptz.roam = Some(r.roam);
        cam.ptz.follow = r.follow;
        Ok(())
    };
    match m.update_camera(&id, change, false).await {
        Ok(_) => {
            crate::ptz_auto::reset(&id);
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => bad(e),
    }
}

/// Delete a preset (also taken out of the roaming list).
async fn ptz_delete_preset(State(m): App, Path((id, token)): Path<(String, String)>) -> Response {
    let res = async { m.onvif(&id).remove_preset(&ptz_target(&m, &id)?, &token).await }.await;
    if let Err(e) = res {
        return bad(e);
    }
    if m.config().cameras.iter().any(|c| c.id == id && c.ptz.patrol.contains(&token)) {
        let without = |cam: &mut CameraConfig| {
            cam.ptz.patrol.retain(|t| *t != token);
            Ok(())
        };
        let _ = m.update_camera(&id, without, false).await;
        crate::ptz_auto::reset(&id);
    }
    StatusCode::NO_CONTENT.into_response()
}

async fn ptz_save_preset(State(m): App, Path(id): Path<String>, Json(r): Json<PresetReq>) -> Response {
    if r.name.trim().is_empty() {
        return err(StatusCode::BAD_REQUEST, "enter a name for the preset");
    }
    let res = async { m.onvif(&id).set_preset(&ptz_target(&m, &id)?, r.name.trim()).await }.await;
    match res {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => bad(e),
    }
}

#[derive(Deserialize)]
struct PtzTestReq {
    camera: CameraConfig,
}

/// Check PTZ settings from the camera editor (before saving).
async fn ptz_test(Json(r): Json<PtzTestReq>) -> Response {
    let res = async {
        let t = crate::onvif::Target::from(&r.camera, &r.camera.ptz)?;
        crate::onvif::Onvif::default().presets(&t).await
    }
    .await;
    match res {
        Ok(p) => Json(json!({ "ok": true, "presets": p })).into_response(),
        Err(e) => Json(json!({ "ok": false, "error": format!("{e:#}") })).into_response(),
    }
}

async fn pause(State(m): App, Path(id): Path<String>) -> Response {
    let c = camera!(m, id);
    c.pause();
    StatusCode::NO_CONTENT.into_response()
}

async fn resume(State(m): App, Path(id): Path<String>) -> Response {
    let c = camera!(m, id);
    c.resume();
    StatusCode::NO_CONTENT.into_response()
}

#[derive(Deserialize)]
struct StreamReq {
    url: String,
    #[serde(default)]
    rtsp_transport: String,
    /// Test connection's second question: what the first try came to. (Now find out why.)
    #[serde(default)]
    error: String,
}

/// A running camera connection for this URL (made the same way), if the NVR already has one.
/// Using it avoids opening another session on the camera (many cameras
/// only allow two or three).
fn running_stream(m: &Manager, url: &str, transport: &str) -> Option<(Arc<crate::relay::Relay>, String)> {
    m.cameras().into_iter().filter(|c| transport.is_empty() || transport == c.relay_main.transport()).find_map(|c| {
        let live = |q: &str| format!("live/{}/stream.mjpeg?q={q}", c.cfg.id);
        if c.cfg.url == url {
            Some((c.relay_main.clone(), live("main")))
        } else if c.cfg.has_sub() && c.cfg.live_url == url {
            Some((c.relay_sub.clone(), live("sub")))
        } else {
            None
        }
    })
}

async fn probe(State(m): App, Json(req): Json<StreamReq>) -> Response {
    if req.url.trim().is_empty() {
        return err(StatusCode::BAD_REQUEST, "enter a stream URL first");
    }
    if !crate::config::camera_url_ok(&req.url) {
        return err(StatusCode::BAD_REQUEST, "that isn't a streaming address (use rtsp://, rtsps://, http:// or rtmp://)");
    }
    let ffmpeg = m.config().server.ffmpeg_path;
    let url = req.url.trim();
    let running = running_stream(&m, url, &req.rtsp_transport).map(|(relay, _)| relay);
    if crate::relay::says_all(&req.error) {
        return Json(json!({ "hint": null })).into_response();
    }
    if !req.error.is_empty() {
        // (A camera that is set up may have been looked at already, for the same fault.)
        if let Some(why) = running.and_then(|r| r.known_reason(&req.error)) {
            return Json(json!({ "hint": why })).into_response();
        }
        let error: String = req.error.chars().filter(|c| !c.is_control()).take(400).collect();
        let (look, report) = crate::whynot::closer(url, &req.rtsp_transport, &ffmpeg, &error).await;
        let why = if look.works { Some("this time it gave a picture: press Test connection again".to_string()) } else { look.why };
        tracing::warn!(
            detail = report,
            "Test connection to {}: {error}: {}",
            mask_url(url),
            why.as_deref().unwrap_or("a closer look didn't find the reason (its details say what was tried)")
        );
        return Json(json!({ "hint": why })).into_response();
    }
    if let Some(relay) = running.as_ref().filter(|r| r.offline().is_none()) {
        let _connect = relay.subscribe();
        // (One whose sound never comes takes 21 s the first time.)
        return Json(match relay.outcome(Duration::from_secs(30)).await {
            Ok(i) => {
                let sound = relay.audio().filter(|a| !a.is_empty()).map(|a| ffmpeg::StreamInfo::sound(&a));
                ffmpeg::ProbeResult { ok: true, streams: [Some(i), sound].into_iter().flatten().collect(), no_sound: relay.no_sound(), ..Default::default() }
            }
            Err(e) => ffmpeg::ProbeResult { error: Some(e), ..Default::default() },
        })
        .into_response();
    }
    // (Also a camera whose connection has failed: its next try may be minutes away.)
    let res = ffmpeg::probe(&ffmpeg, url, &req.rtsp_transport).await;
    if let Some(relay) = running.filter(|_| res.ok) {
        relay.try_again();
    }
    Json(res).into_response()
}

/// What the camera can do, asked at the camera itself (camera window, after Test connection).
async fn camera_check(Json(r): Json<crate::camcheck::CheckReq>) -> Response {
    match r.camera.check_urls() {
        Ok(()) if r.look => {
            let signs = crate::camcheck::signs(crate::camcheck::host(&r.camera)).await;
            Json(json!({ "signs": signs })).into_response()
        }
        Ok(()) => Json(crate::camcheck::check(&r.camera, r.channel).await).into_response(),
        Err(e) => bad(e),
    }
}

/// Try stream addresses until the camera has one (camera window, Detect camera).
async fn camera_find(Json(r): Json<crate::camcheck::FindReq>) -> Response {
    if r.tries.len() > 200 {
        return err(StatusCode::BAD_REQUEST, "too many addresses at once");
    }
    Json(crate::camcheck::find(&r).await).into_response()
}

/// Register a temporary live preview for a stream that is not saved yet.
async fn start_preview(State(m): App, Json(req): Json<StreamReq>) -> Response {
    if req.url.trim().is_empty() {
        return err(StatusCode::BAD_REQUEST, "enter a stream URL first");
    }
    if !crate::config::camera_url_ok(&req.url) {
        return err(StatusCode::BAD_REQUEST, "that isn't a streaming address (use rtsp://, rtsps://, http:// or rtmp://)");
    }
    // Already connected: show the NVR's own live stream instead of a new session (also when the connection has failed:
    // the picture comes with the next one, which a good test makes at once).
    if let Some((_, live)) = running_stream(&m, req.url.trim(), &req.rtsp_transport) {
        return Json(json!({ "url": live })).into_response();
    }
    let token = format!("{:016x}", rand_core::RngCore::next_u64(&mut rand_core::OsRng));
    m.previews.locked().insert(token.clone(), (req.url.trim().to_string(), req.rtsp_transport, Instant::now()));
    Json(json!({ "url": format!("api/preview/{token}") })).into_response()
}

/// Live MJPEG of a preview stream (ends when the browser disconnects).
async fn preview_stream(State(m): App, Path(token): Path<String>) -> Response {
    let Some((url, transport, _)) = m.previews.locked().get(&token).cloned() else {
        return err(StatusCode::NOT_FOUND, "preview expired");
    };
    let ffmpeg = m.config().server.ffmpeg_path;
    let mut cmd = crate::load::cmd(&ffmpeg);
    cmd.args(["-hide_banner", "-nostdin", "-loglevel", "error"])
        .args(ffmpeg::input_args(&ffmpeg, &url, &transport).await)
        .args(["-an", "-vf", "fps=5,scale='min(640,iw)':-2", "-q:v", "6", "-t", "600"])
        .args(ffmpeg::LIVE_JPEG)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let (mut child, said) = match crate::ran::start(&mut cmd, "camera preview") {
        Ok(c) => c,
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    };
    said.listen(child.stderr.take());
    let mut stdout = child.stdout.take().unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(2);
    tokio::spawn(async move {
        use tokio::io::AsyncReadExt;
        let mut child = child; // killed when this task ends
        let mut buf = bytes::BytesMut::new();
        let mut chunk = vec![0u8; 65536];
        let mut scan = 0;
        loop {
            let n = match tokio::time::timeout(Duration::from_secs(20), stdout.read(&mut chunk)).await {
                Ok(Ok(n)) if n > 0 => n,
                _ => {
                    said.over(&mut child).await;
                    return;
                }
            };
            buf.extend_from_slice(&chunk[..n]);
            while let Some(frame) = crate::live::next_jpeg(&mut buf, &mut scan) {
                if tx.send(Ok(multipart_part(&frame))).await.is_err() {
                    return;
                }
            }
        }
    });
    mjpeg_response(futures_util::stream::poll_fn(move |cx| rx.poll_recv(cx)))
}

async fn hw_test(State(m): App, Json(hw): Json<crate::config::HardwareConfig>) -> Response {
    let ffmpeg = m.config().server.ffmpeg_path;
    Json(ffmpeg::test_hardware(&ffmpeg, &hw).await).into_response()
}

#[derive(Deserialize)]
struct AiTestReq {
    camera: String,
    /// Settings to test (unsaved); uses the saved ones when absent.
    ai: Option<crate::config::AiConfig>,
}

/// Live motion readout for one camera (polled while tuning or showing boxes).
async fn camera_motion(State(m): App, Path(id): Path<String>) -> Response {
    let c = camera!(m, id);
    let d = c.detector().map(|d| d.status());
    Json(json!({
        "running": d.as_ref().is_some_and(|d| d.running),
        "moving": d.as_ref().is_some_and(|d| d.motion),
        "objects": d.as_ref().map(|d| d.objects.clone()).unwrap_or_default(),
        "biggest_px": d.as_ref().map(|d| d.biggest_px).unwrap_or(0),
        "peak_px": d.as_ref().map(|d| d.peak_px).unwrap_or(0),
        "min_object_px": c.cfg.detect.min_object_px,
        "labels": d.as_ref().map(|d| d.active_labels.clone()).unwrap_or_default(),
    }))
    .into_response()
}

#[derive(Deserialize)]
struct LiveBoxesQuery {
    /// The cameras on screen, comma-separated.
    cameras: String,
}

/// What the AI sees right now on each camera asked for (and the account may
/// see), for drawing boxes on the live pictures: {camera: [box…]}. Asking
/// also makes the AI follow those cameras closely (`Detector::live_boxes`).
async fn live_boxes(State(m): App, user: Option<axum::Extension<CurrentUser>>, Query(q): Query<LiveBoxesQuery>) -> Response {
    let vis = visible(&user);
    let mut out = serde_json::Map::new();
    for id in q.cameras.split(',').map(str::trim).filter(|c| !c.is_empty()).take(64) {
        if vis.as_ref().is_some_and(|v| !v.iter().any(|c| c == id)) {
            continue;
        }
        if let Some(d) = m.camera(id).and_then(|c| c.detector()) {
            out.insert(id.to_string(), json!(d.live_boxes()));
        }
    }
    Json(serde_json::Value::Object(out)).into_response()
}

#[derive(Deserialize)]
struct BoxesQuery {
    /// From and to (ms since 1970); at most a quarter of an hour (`boxes::MAX_SPAN_MS`).
    from: i64,
    to: i64,
}

/// The AI's boxes logged for one camera over a stretch of time, for drawing
/// on its recorded video (Recordings → ▢ AI boxes): `{"looks": [[ms,
/// [[number, kind, score, x, y, w, h], …]], …]}`, in thousandths (boxes.rs).
/// A camera brought in from another server: its log on that server.
async fn camera_boxes(State(m): App, Path(id): Path<String>, headers: axum::http::HeaderMap, Query(q): Query<BoxesQuery>) -> Response {
    if let Some(imp) = imported_asked(&m, std::slice::from_ref(&id)).into_iter().find(|i| i.id == id) {
        let p = format!("api/cameras/{}/boxes?from={}&to={}", library::enc(&imp.remote_id), q.from, q.to);
        // (A server without the log, GAZE 1.0.29 or older: no boxes.)
        let looks = crate::remote::json(&imp, &p).await.ok().and_then(|v| v.get("looks").cloned()).unwrap_or_else(|| json!([]));
        return Json(json!({ "looks": looks })).into_response();
    }
    let _ = camera!(m, id);
    let data = m.data_dir.clone();
    let looks = tokio::task::spawn_blocking(move || crate::boxes::read(&data, &id, q.from, q.to)).await.unwrap_or_default();
    json_maybe_gz(&headers, json!({ "looks": looks })).await
}

/// Run object recognition once on a camera's current picture.
async fn ai_test(State(m): App, Json(req): Json<AiTestReq>) -> Response {
    let c = camera!(m, req.camera);
    let frame = match c.detector().and_then(|d| d.latest_frame()) {
        Some(f) => f,
        None => match grab_frame(&m, &c).await {
            Ok(f) => f,
            Err(e) => return bad(e),
        },
    };
    let ai = match req.ai {
        Some(cfg) => {
            let h = crate::ai::AiHandle::new(cfg, &m.data_dir);
            h.get()
        }
        None => m.ai.get(),
    };
    // A freshly created built-in engine needs a moment to load its model.
    let t = Instant::now();
    let mut res = ai.detect_stages(&frame).await;
    while matches!(res, Err(crate::ai::AiError::NotReady(_))) && t.elapsed() < Duration::from_secs(120) {
        tokio::time::sleep(Duration::from_millis(500)).await;
        res = ai.detect_stages(&frame).await;
    }
    let data_url = |f: &crate::imgutil::Frame| f.jpeg(85).ok().map(|j| format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(j)));
    let image = data_url(&frame);
    let stages = match res {
        Ok(s) => s,
        Err(e) => return Json(json!({ "ok": false, "error": e.to_string(), "image": image })).into_response(),
    };
    // As during an alert: the double-check model's answer counts when it
    // ran, and what it found is checked in a full-quality picture (when
    // the camera has the HD check on, or always here when it has a main
    // stream to check with).
    let finds = stages.last().map(|s| s.1.clone()).unwrap_or_default();
    let mut out: Vec<serde_json::Value> = stages
        .iter()
        .enumerate()
        .map(|(i, (model, d, ms))| {
            json!({"kind": if i == 0 { "fast" } else { "verify" }, "model": model, "detections": d, "ms": ms,
                   "image": if i == 0 { image.clone() } else { None }})
        })
        .collect();
    let watched: Vec<crate::ai::Detection> = finds.iter().filter(|d| c.cfg.detect.objects.contains(&d.label)).cloned().collect();
    if c.cfg.has_sub() {
        let t = Instant::now();
        let ffmpeg = m.config().server.ffmpeg_path;
        match crate::detect::hd_test(&ai, &c.cfg, &c.relay_main, &ffmpeg, &watched).await {
            Ok((f, checks)) => out.push(json!({
                "kind": "hd", "image": data_url(&f), "ms": t.elapsed().as_millis() as u64, "setting": c.cfg.detect.hd_check,
                "detections": checks.iter().map(|(d, v)| json!({"x": d.x, "y": d.y, "w": d.w, "h": d.h, "label": v, "score": d.score, "ok": v.starts_with('✓')})).collect::<Vec<_>>(),
            })),
            Err(e) => out.push(json!({"kind": "hd", "error": format!("{e:#}"), "setting": c.cfg.detect.hd_check, "detections": []})),
        }
    }
    Json(json!({ "ok": true, "detections": finds, "image": image, "ms": t.elapsed().as_millis() as u64, "stages": out,
                 "watched": c.cfg.detect.objects }))
    .into_response()
}

/// One decoded RGB frame from the sub-stream, for AI tests when detection is off.
async fn grab_frame(m: &Manager, c: &crate::manager::CameraRuntime) -> anyhow::Result<crate::imgutil::Frame> {
    let ffmpeg = m.config().server.ffmpeg_path;
    let (w, h) = (640u32, 360u32);
    let rgb = crate::relay::grab_rgb(&c.relay_sub, &ffmpeg, w, h).await?;
    Ok(crate::imgutil::Frame { width: w, height: h, rgb: Arc::new(rgb) })
}

async fn cloud_status() -> Response {
    Json(crate::backup::status()).into_response()
}

async fn cloud_remotes(Json(c): Json<crate::config::CloudConfig>) -> Response {
    match crate::cloud::remotes(&c).await {
        Ok(r) => Json(json!({ "ok": true, "remotes": r })).into_response(),
        Err(e) => Json(json!({ "ok": false, "message": format!("{e:#}") })).into_response(),
    }
}

async fn cloud_test(State(m): App, Json(mut c): Json<crate::config::CloudConfig>) -> Response {
    // The saved password only goes to the saved destination.
    let saved = m.config().cloud;
    if c.password.is_empty() && c.remote.trim() == saved.remote.trim() {
        c.password = saved.password;
    }
    // (The cloud sign-in only goes with its own service.)
    c.token = if c.service == saved.service { saved.token } else { String::new() };
    c.account = saved.account;
    match crate::cloud::test(&m, &c).await {
        Ok(msg) => {
            crate::backup::wake(); // (If it was waiting for this place to work again.)
            Json(json!({ "ok": true, "message": msg })).into_response()
        }
        Err(e) => Json(json!({ "ok": false, "message": format!("{e:#}") })).into_response(),
    }
}

#[derive(Deserialize)]
struct CloudConnect {
    service: String,
    /// The App IDs as typed in the form (not yet saved).
    #[serde(default)]
    google_app_id: String,
    #[serde(default)]
    google_app_secret: String,
    #[serde(default)]
    onedrive_app_id: String,
}

/// Settings → Backup → Connect Google Drive / OneDrive: a sign-in code for
/// the page to show; GAZE waits for it in the background (`cloudlink::connect`).
async fn cloud_connect(State(m): App, Json(q): Json<CloudConnect>) -> Response {
    let Some(s) = crate::cloudlink::Service::of(&q.service) else { return err(StatusCode::BAD_REQUEST, "unknown service") };
    // App IDs typed in the form are saved first: the sign-in is renewed with them later.
    let typed = [q.google_app_id, q.google_app_secret, q.onedrive_app_id].map(|t| t.trim().to_string());
    if typed.iter().any(|t| !t.is_empty())
        && let Err(e) = m
            .edit_cloud(move |c| {
                for (have, t) in [&mut c.google_app_id, &mut c.google_app_secret, &mut c.onedrive_app_id].into_iter().zip(typed) {
                    if !t.is_empty() {
                        *have = t;
                    }
                }
            })
            .await
    {
        return bad(e);
    }
    let c = m.config().cloud;
    match crate::cloudlink::connect(m.clone(), s, &c).await {
        Ok(p) => Json(p).into_response(),
        Err(e) => err(StatusCode::BAD_GATEWAY, format!("{e:#}")),
    }
}

/// How the sign-in is going (the page asks every few seconds).
async fn cloud_connect_state() -> Response {
    Json(crate::cloudlink::pending()).into_response()
}

/// Settings → Backup → Disconnect: the cloud sign-in is forgotten.
async fn cloud_disconnect(State(m): App) -> Response {
    crate::cloudlink::forget();
    match m
        .edit_cloud(|c| {
            c.token.clear();
            c.account.clear();
        })
        .await
    {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => bad(e),
    }
}

// ---------- recordings ----------

#[derive(Deserialize)]
struct SearchQuery {
    #[serde(default)]
    cameras: String,
    from: Option<DateTime<crate::clock::FixedOffset>>,
    to: Option<DateTime<crate::clock::FixedOffset>>,
    tod_from: Option<String>,
    tod_to: Option<String>,
    #[serde(default)]
    types: String,
    /// Only alerts with this known person or vehicle (its id).
    #[serde(default)]
    who: String,
    /// "new" or "viewed" alerts only.
    #[serde(default)]
    seen: String,
    /// "camera": only alerts the camera itself reported (ONVIF); "gaze": none of those.
    #[serde(default)]
    source: String,
    /// Only these alerts (ids, comma-separated): Review faces & plates opens a face's or plate's alerts.
    #[serde(default)]
    events: String,
    limit: Option<usize>,
    /// The Alerts page: the list it has (empty: none yet). Answered with what changed since (`library::changes`).
    mark: Option<String>,
    /// The timeline only: just what ended after this time (ms since 1970): the page asks for newer footage and alerts
    /// every few seconds and used to be sent the whole day again each time.
    since: Option<i64>,
}

fn split_list(s: &str) -> Vec<String> {
    s.split(',').map(str::trim).filter(|x| !x.is_empty()).map(String::from).collect()
}

fn range(from: Option<DateTime<crate::clock::FixedOffset>>, to: Option<DateTime<crate::clock::FixedOffset>>) -> (DateTime<Local>, DateTime<Local>) {
    let to = to.map(|t| t.with_timezone(&Local)).unwrap_or_else(Local::now);
    let from = from.map(|t| t.with_timezone(&Local)).unwrap_or(to - crate::clock::Duration::days(1));
    (from, to)
}

/// The cameras asked for, limited to those the user may see.
fn allowed_cameras(asked: Vec<String>, vis: Option<Vec<String>>) -> Vec<String> {
    match vis {
        None => asked,
        Some(v) if asked.is_empty() => v,
        Some(v) => {
            let a: Vec<String> = asked.into_iter().filter(|c| v.contains(c)).collect();
            if a.is_empty() { vec!["\u{0}none".into()] } else { a }
        }
    }
}

async fn search(State(m): App, user: Option<axum::Extension<CurrentUser>>, headers: axum::http::HeaderMap, Query(q): Query<SearchQuery>) -> Response {
    let (from, to) = range(q.from, q.to);
    let t = |s: &Option<String>| s.as_deref().and_then(|x| NaiveTime::parse_from_str(x, "%H:%M").ok());
    // ("to 17:59" means up to the end of that minute.)
    let tod_to = t(&q.tod_to).and_then(|x| NaiveTime::from_hms_opt(x.hour(), x.minute(), 59));
    let tod = match (t(&q.tod_from), tod_to) {
        (Some(a), Some(b)) => Some((a, b)),
        (Some(a), None) => Some((a, NaiveTime::from_hms_opt(23, 59, 59).unwrap())),
        (None, Some(b)) => Some((NaiveTime::MIN, b)),
        _ => None,
    };
    // A known person or vehicle (People & vehicles).
    let who = (!q.who.is_empty()).then(|| m.known.get(&q.who)).flatten().map(|k| library::Who { name: k.name, plates: k.plates });
    let lq = LibQuery {
        cameras: allowed_cameras(split_list(&q.cameras), visible(&user)),
        from,
        to,
        tod,
        types: split_list(&q.types).into_iter().collect(),
        who,
        seen: match q.seen.as_str() {
            "new" => Some(false),
            "viewed" => Some(true),
            _ => None,
        },
        by_camera: match q.source.as_str() {
            "camera" => Some(true),
            "gaze" => Some(false),
            _ => None,
        },
        events: split_list(&q.events).into_iter().collect(),
        limit: q.limit.unwrap_or(500).min(5000),
    };
    let limit = lq.limit;
    let asked = lq.cameras.clone();
    let m2 = m.clone();
    let items = tokio::task::spawn_blocking(move || library::search(&m2, &lq)).await.unwrap_or_default();
    // Cameras brought in from other servers: their alerts and recordings
    // are asked for there.
    let far = imported_asked(&m, &asked);
    let vis = visible(&user);
    if far.is_empty() || !q.who.is_empty() || !q.events.is_empty() {
        return alerts_answer(&headers, items, q.mark, vis).await;
    }
    let mut all: Vec<serde_json::Value> = items.into_iter().filter_map(|i| serde_json::to_value(i).ok()).collect();
    let qs = |rid: &str| {
        let mut p = vec![("cameras", rid.to_string()), ("from", from.to_rfc3339()), ("to", to.to_rfc3339()), ("limit", limit.to_string())];
        for (k, v) in [("tod_from", &q.tod_from), ("tod_to", &q.tod_to)] {
            if let Some(v) = v {
                p.push((k, v.clone()));
            }
        }
        if !q.types.is_empty() {
            p.push(("types", q.types.clone()));
        }
        if !q.seen.is_empty() {
            p.push(("seen", q.seen.clone()));
        }
        if !q.source.is_empty() {
            p.push(("source", q.source.clone()));
        }
        format!("api/recordings?{}", p.iter().map(|(k, v)| format!("{k}={}", library::enc(v))).collect::<Vec<_>>().join("&"))
    };
    let got = futures_util::future::join_all(far.iter().map(|imp| {
        let p = qs(&imp.remote_id);
        async move { crate::remote::json(imp, &p).await }
    }))
    .await;
    for (imp, g) in far.iter().zip(got) {
        match g {
            Ok(serde_json::Value::Array(a)) => all.extend(a),
            Ok(_) => {}
            Err(e) => tracing::debug!("alerts of {} from {}: {e:#}", imp.name, imp.server.name),
        }
    }
    let at = |v: &serde_json::Value| v["start"].as_str().and_then(|s| DateTime::parse_from_rfc3339(s).ok()).map(|t| t.timestamp_millis()).unwrap_or(0);
    all.sort_by_key(|v| std::cmp::Reverse(at(v)));
    all.truncate(limit);
    alerts_answer(&headers, all, q.mark, vis).await
}

/// A list of alerts: whole, or what changed since the one the page has.
async fn alerts_answer<T: serde::Serialize + Send + 'static>(headers: &axum::http::HeaderMap, items: Vec<T>, mark: Option<String>, vis: Option<Vec<String>>) -> Response {
    match mark {
        None => json_maybe_gz(headers, items).await,
        Some(mark) => body_maybe_gz(headers, move || library::changes(&items, &mark, &vis)).await,
    }
}

/// The cameras asked for (none: all) that were brought in from another
/// server.
fn imported_asked(m: &Manager, asked: &[String]) -> Vec<crate::remote::Imported> {
    crate::remote::imported(&m.config()).into_iter().filter(|i| asked.is_empty() || asked.contains(&i.id)).collect()
}

/// JSON, gzipped when it is large and the browser takes gzip (a day of 10-second recordings is megabytes of text).
async fn json_maybe_gz<T: serde::Serialize + Send + 'static>(headers: &axum::http::HeaderMap, value: T) -> Response {
    body_maybe_gz(headers, move || serde_json::to_vec(&value).ok()).await
}

async fn body_maybe_gz(headers: &axum::http::HeaderMap, json: impl FnOnce() -> Option<Vec<u8>> + Send + 'static) -> Response {
    let gz_ok = headers.get(header::ACCEPT_ENCODING).and_then(|v| v.to_str().ok()).is_some_and(|v| v.split(',').any(|e| e.trim().split(';').next() == Some("gzip")));
    let out = tokio::task::spawn_blocking(move || -> Option<(Vec<u8>, bool)> {
        let body = json()?;
        if gz_ok && body.len() > 32 * 1024 {
            use std::io::Write;
            let mut z = flate2::write::GzEncoder::new(Vec::with_capacity(body.len() / 8), flate2::Compression::fast());
            if z.write_all(&body).is_ok()
                && let Ok(g) = z.finish()
            {
                return Some((g, true));
            }
        }
        Some((body, false))
    })
    .await
    .ok()
    .flatten();
    let Some((body, gz)) = out else { return err(StatusCode::INTERNAL_SERVER_ERROR, "couldn't make the answer") };
    let mut r = Response::new(Body::from(body));
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    if gz {
        r.headers_mut().insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    }
    r.headers_mut().insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    r
}

/// The Recordings calendar: for each day of the month shown, whether there is HD and sub-stream footage, and how many
/// alerts (the cameras chosen, of those the user may see; cameras brought in from other servers are left out).
async fn calendar(State(m): App, user: Option<axum::Extension<CurrentUser>>, Query(q): Query<SearchQuery>) -> Response {
    let (from, to) = range(q.from, q.to);
    if to <= from || (to - from).num_days() > 62 {
        return err(StatusCode::BAD_REQUEST, "choose up to two months");
    }
    let cams = allowed_cameras(split_list(&q.cameras), visible(&user));
    let (days, settling) = tokio::task::spawn_blocking(move || library::calendar(&m, &cams, from, to)).await.unwrap_or_default();
    Json(json!({"days": days, "settling": settling})).into_response()
}

async fn timeline(State(m): App, user: Option<axum::Extension<CurrentUser>>, headers: axum::http::HeaderMap, Query(q): Query<SearchQuery>) -> Response {
    let (from, to) = range(q.from, q.to);
    let cams = allowed_cameras(split_list(&q.cameras), visible(&user));
    let far = imported_asked(&m, &cams);
    let m2 = m.clone();
    let began = Instant::now();
    let mut t = tokio::task::spawn_blocking(move || library::timeline(&m2, &cams, from, to)).await.unwrap_or_default();
    // Only what is new (a camera from another server is always sent whole).
    if far.is_empty()
        && let Some(ms) = q.since
        && let Some(cut) = crate::clock::DateTime::from_timestamp_millis(ms).map(|t| t.with_timezone(&Local))
    {
        for c in &mut t {
            c.segments.retain(|s| s.end >= cut);
            c.events.retain(|e| e.end >= cut);
            c.since = Some(ms);
        }
    }
    if began.elapsed() > Duration::from_secs(3) {
        tracing::warn!("Recordings: the timeline took {:.1} s to put together (the disk or the network drive with older footage is slow)", began.elapsed().as_secs_f32());
    }
    if far.is_empty() {
        return json_maybe_gz(&headers, t).await;
    }
    // A camera brought in from another server: its timeline from there.
    let path = |rid: &str| format!("api/timeline?cameras={}&from={}&to={}", library::enc(rid), library::enc(&from.to_rfc3339()), library::enc(&to.to_rfc3339()));
    let got = futures_util::future::join_all(far.iter().map(|imp| {
        let p = path(&imp.remote_id);
        async move { crate::remote::json(imp, &p).await }
    }))
    .await;
    let mut out: Vec<serde_json::Value> = Vec::new();
    for c in t {
        let Ok(mut v) = serde_json::to_value(&c) else { continue };
        if let Some((imp, g)) = far.iter().zip(got.iter()).find(|(i, _)| i.id == c.camera) {
            match g {
                Ok(serde_json::Value::Array(a)) if !a.is_empty() => {
                    v = a[0].clone();
                    v["camera"] = json!(imp.id);
                    v["name"] = json!(imp.name);
                    v["remote"] = json!(imp.server.name);
                }
                _ => v["remote_error"] = json!(format!("{} can't be reached", imp.server.name)),
            }
        }
        out.push(v);
    }
    json_maybe_gz(&headers, out).await
}

/// A recording, in the byte ranges the player asks for, read through the
/// block reader (files kept open, large reads, read-ahead: see vstore.rs).
async fn serve_video(path: PathBuf, req: Request, download: Option<String>) -> Response {
    let p = path.clone();
    let Ok(Ok((len, modified))) = tokio::task::spawn_blocking(move || crate::vstore::meta(&p)).await else {
        return err(StatusCode::NOT_FOUND, "not found");
    };
    let head = req.method() == axum::http::Method::HEAD;
    let range = req.headers().get(header::RANGE).and_then(|v| v.to_str().ok()).map(String::from);
    let etag = format!("\"{len:x}-{:x}\"", modified.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0));
    let growing = modified.elapsed().map(|e| e < Duration::from_secs(90)).unwrap_or(true);
    let (a, b, partial) = match range.as_deref() {
        Some(r) => match crate::vstore::parse_range(r, len) {
            Some((a, b)) => (a, b, true),
            None => {
                let mut res = StatusCode::RANGE_NOT_SATISFIABLE.into_response();
                if let Ok(v) = HeaderValue::from_str(&format!("bytes */{len}")) {
                    res.headers_mut().insert(header::CONTENT_RANGE, v);
                }
                return res;
            }
        },
        None => (0, len.saturating_sub(1), false),
    };
    let n = if len == 0 { 0 } else { b - a + 1 };
    let body = if head || n == 0 {
        Body::empty()
    } else if n <= 4 * crate::vstore::BLOCK {
        // A piece (what the timeline's player asks for): read and sent.
        let p = path.clone();
        match tokio::task::spawn_blocking(move || crate::vstore::read(&p, a, b)).await {
            Ok(Ok(v)) => Body::from(v),
            _ => return err(StatusCode::INTERNAL_SERVER_ERROR, "couldn't read the recording"),
        }
    } else {
        // The rest of the file (a download, or a player reading on): sent
        // block by block as it's read, stopping when the browser has enough.
        let (tx, mut rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(2);
        let p = path.clone();
        tokio::spawn(async move {
            let mut pos = a;
            while pos <= b {
                let end = ((pos / crate::vstore::BLOCK + 1) * crate::vstore::BLOCK - 1).min(b);
                let p2 = p.clone();
                let part = tokio::task::spawn_blocking(move || crate::vstore::read(&p2, pos, end)).await;
                let Ok(Ok(v)) = part else {
                    let _ = tx.send(Err(std::io::Error::other("read failed"))).await;
                    return;
                };
                if v.is_empty() {
                    return;
                }
                pos += v.len() as u64;
                if tx.send(Ok(Bytes::from(v))).await.is_err() {
                    return;
                }
            }
        });
        Body::from_stream(futures_util::stream::poll_fn(move |cx| rx.poll_recv(cx)))
    };
    let mut res = body.into_response();
    if partial {
        *res.status_mut() = StatusCode::PARTIAL_CONTENT;
    }
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("video/mp4"));
    h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    if let Ok(v) = HeaderValue::from_str(&n.to_string()) {
        h.insert(header::CONTENT_LENGTH, v);
    }
    if partial && let Ok(v) = HeaderValue::from_str(&format!("bytes {a}-{b}/{len}")) {
        h.insert(header::CONTENT_RANGE, v);
    }
    if let Ok(v) = HeaderValue::from_str(&etag) {
        h.insert(header::ETAG, v);
    }
    // A finished recording never changes: the browser may keep it; one
    // still being recorded is asked for afresh.
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static(if growing { "no-cache" } else { "private, max-age=86400" }));
    if let Some(name) = download
        && let Ok(v) = HeaderValue::from_str(&attachment(&name))
    {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    res
}

/// Restart GAZE (the user menu's "Restart GAZE"; administrators only: see `allowed`).
async fn restart_server(user: Option<axum::Extension<CurrentUser>>) -> Response {
    let who = user.as_ref().map(|u| u.0.0.username.clone()).unwrap_or_else(|| "someone".into());
    tracing::warn!("GAZE restarting (asked for by {who})");
    // (A moment for this answer to reach the browser first.)
    tokio::spawn(async {
        tokio::time::sleep(Duration::from_millis(700)).await;
        if !crate::update::restart_now() {
            tracing::warn!("couldn't restart GAZE from here");
        }
    });
    Json(json!({"ok": true})).into_response()
}

#[derive(Deserialize)]
struct PlaybackReport {
    #[serde(default)]
    report: Vec<PlaybackCam>,
    /// Faults of the page itself, and live video that can't play here.
    #[serde(default)]
    faults: Vec<PageFault>,
    /// What this browser is and can play (once when the page opens).
    #[serde(default)]
    browser: String,
    /// How long Recordings took to show (a sentence).
    #[serde(default)]
    timing: String,
    #[serde(default)]
    speed: f64,
    #[serde(default)]
    stream: String,
}
#[derive(Deserialize)]
struct PlaybackCam {
    camera: String,
    #[serde(default)]
    codecs: String,
    #[serde(default)]
    counts: HashMap<String, u32>,
    /// The recording the browser refused (its address), if any.
    #[serde(default)]
    file: String,
}

#[derive(Deserialize)]
struct PageFault {
    what: String,
    /// The calls that led there, the format of the video …
    #[serde(default)]
    detail: String,
    /// The camera it is about, if any.
    #[serde(default)]
    camera: String,
    /// Nothing is wrong: this browser can't do it, and GAZE does it another way.
    #[serde(default)]
    known: bool,
}

/// Faults of the page an account may have written down in an hour.
const FAULTS_AN_HOUR: usize = 40;

/// Faults a browser met go in the log, as text that somebody else wrote: cut, one line, no more than so many.
fn note_page_faults(m: &Manager, user: &str, agent: &str, r: &PlaybackReport) {
    static SENT: std::sync::Mutex<Option<HashMap<String, Vec<Instant>>>> = std::sync::Mutex::new(None);
    let line = |s: &str, max: usize| s.chars().map(|c| if c.is_control() { ' ' } else { c }).take(max).collect::<String>();
    let detail = |s: &str| s.lines().take(40).map(|l| line(l, 300)).collect::<Vec<_>>().join("\n");
    if !r.browser.is_empty() && logs::changed(&format!("browser {user} {agent}"), &r.browser) {
        tracing::debug!(detail = detail(&r.browser), "the page is open in {}, by {user}", browser_name(agent));
    }
    let mut sent = SENT.locked();
    let sent = sent.get_or_insert_default().entry(user.to_string()).or_default();
    sent.retain(|t| t.elapsed() < Duration::from_secs(3600));
    for f in r.faults.iter().take(FAULTS_AN_HOUR.saturating_sub(sent.len())) {
        sent.push(Instant::now());
        let camera = m.camera(&f.camera).map(|c| format!("[{}] ", c.cfg.name)).unwrap_or_default();
        let detail = format!("{}\nby {user} in {}", detail(&f.detail), line(agent, 300));
        let what = format!("{camera}the page in {}: {}", browser_name(agent), line(&f.what, 300));
        if f.known { tracing::info!(detail, "{what}") } else { tracing::warn!(detail, "{what}") }
    }
}

/// "Edge 143 on Windows", from what a browser says of itself.
fn browser_name(agent: &str) -> String {
    let version = |mark: &str| agent.split_once(mark).map(|(_, v)| v.chars().take_while(char::is_ascii_digit).collect::<String>());
    // (Each calls itself by the names of those before it, too.)
    let which = [
        ("Edg/", "Edge"),
        ("EdgiOS/", "Edge"),
        ("EdgA/", "Edge"),
        ("OPR/", "Opera"),
        ("SamsungBrowser/", "Samsung Internet"),
        ("Firefox/", "Firefox"),
        ("FxiOS/", "Firefox"),
        ("CriOS/", "Chrome"),
        ("Chrome/", "Chrome"),
        ("Version/", "Safari"),
    ]
    .into_iter()
    .find_map(|(mark, name)| Some(format!("{name} {}", version(mark)?)))
    .unwrap_or("a browser".into());
    let on = [
        ("Windows", "Windows"),
        ("iPhone", "an iPhone"),
        ("iPad", "an iPad"),
        ("Android", "Android"),
        ("CrOS", "a Chromebook"),
        ("Macintosh", "a Mac or iPad"),
        ("Linux", "Linux"),
    ];
    on.into_iter().find(|(mark, _)| agent.contains(mark)).map_or(which.clone(), |(_, on)| format!("{which} on {on}"))
}

/// What went wrong for a browser: the page itself, live video, and playing recordings (stalls, holes in the
/// footage, restarts, per camera), written to the log.
async fn playback_report(State(m): App, user: Option<axum::Extension<CurrentUser>>, headers: axum::http::HeaderMap, Json(r): Json<PlaybackReport>) -> Response {
    let agent = headers.get(header::USER_AGENT).and_then(|a| a.to_str().ok()).unwrap_or_default();
    note_page_faults(&m, user.as_ref().map_or("someone", |u| u.0.0.username.as_str()), agent, &r);
    if !r.timing.is_empty() {
        tracing::info!("{}", r.timing.chars().take(200).collect::<String>());
    }
    for c in r.report.into_iter().take(64) {
        let Some(rt) = m.camera(&c.camera) else { continue };
        let what: Vec<String> = c.counts.iter().take(12).map(|(k, n)| format!("{} ×{n}", k.chars().take(160).collect::<String>())).collect();
        if what.is_empty() {
            continue;
        }
        tracing::warn!(
            "[{}] playing recordings ({} stream, {}×): {}{}",
            rt.cfg.name,
            if r.stream == "main" { "main" } else { "sub" },
            r.speed,
            what.join(", "),
            if c.codecs.is_empty() { String::new() } else { format!(" — format {}", c.codecs.chars().take(60).collect::<String>()) }
        );
        // The recording the browser refused, and the one before it: what's
        // in them (a change from one to the next is the usual cause).
        if let Some(rest) = c.file.split('?').next().and_then(|u| u.strip_prefix(&format!("media/{}/", library::enc(&c.camera))))
            && let Some((kind, name)) = rest.split_once('/')
            && let Ok(path) = media_path(&rt, kind, &percent_decode(name))
        {
            let ffmpeg = m.config().server.ffmpeg_path;
            let (cam, dir) = (rt.cfg.name.clone(), path.parent().map(|p| p.to_path_buf()).unwrap_or_default());
            let fname = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            tokio::spawn(async move {
                let d = dir.clone();
                let list = tokio::task::spawn_blocking(move || storage::list(&d)).await.unwrap_or_default();
                // (Newest first: the one before is the next in the list.)
                let prev = list.iter().position(|r| r.name == fname).and_then(|i| list.get(i + 1)).map(|r| dir.join(&r.name));
                let this = crate::ffmpeg::describe(&ffmpeg, &path).await;
                let before = match &prev {
                    Some(p) => {
                        format!("; the one before ({}): {}", p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), crate::ffmpeg::describe(&ffmpeg, p).await)
                    }
                    None => String::new(),
                };
                tracing::warn!("[{cam}] the browser refused {fname}: {this}{before}");
            });
        }
    }
    StatusCode::NO_CONTENT.into_response()
}

/// Requests GAZE takes long to start answering are written to the log (what
/// and how long), to find out what's slow on a particular computer: the
/// disk, a NAS, or GAZE itself. At most one line every 10 s per kind.
async fn slow_requests(req: Request, next: Next) -> Response {
    let (method, path) = (req.method().clone(), req.uri().path().to_string());
    let t = Instant::now();
    let res = next.run(req).await;
    let took = t.elapsed();
    // (What failed is noted with the time it took, `note_failure`.)
    let failed = res.status().is_client_error() || res.status().is_server_error();
    if took > Duration::from_millis(1500) && !failed && !path.ends_with("/video") && !path.contains("/live/") && path != "/api/live/ws" {
        let secs = took.as_secs_f64();
        if !takes_its_time(&method, &path) {
            if now_and_then("slow", &path) {
                tracing::warn!("slow to answer: {path} took {secs:.1} s (the disk or network drive may be busy)");
            }
        } else if now_and_then("work", &path) {
            tracing::debug!("{method} {path} took {secs:.1} s");
        }
    }
    res
}

/// It says nothing about the drives when this takes a while: a camera, another GAZE, Windows or the internet is asked,
/// or it is a piece of work that somebody started (Test connection, an export …).
fn takes_its_time(method: &axum::http::Method, path: &str) -> bool {
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    method != axum::http::Method::GET
        || matches!(
            parts[..],
            ["remote" | "snapshot", ..]
                | ["media", _, "play", ..]
                | ["api", "export" | "timelapse-export" | "update", ..]
                | ["api", "cases", .., "export"]
                | ["api", "cameras", _, "device" | "ptz", ..]
                | ["api", "logs", "report"]
        )
}

/// What a request asked for that failed, and why (detail level; a fault of GAZE itself is a warning).
fn note_failure(asked: &str, from: Option<std::net::IpAddr>, took: Duration, res: &Response) {
    let code = res.status();
    if !(code.is_client_error() || code.is_server_error()) || !now_and_then(code.as_str(), asked.split(' ').next_back().unwrap_or_default()) {
        return;
    }
    let why = res.extensions().get::<Reason>().map_or(String::new(), |r| format!(": {}", r.0));
    let from = from.map(|ip| format!(" from {ip}")).unwrap_or_default();
    let after = if took > Duration::from_millis(1500) { format!(" after {:.1} s", took.as_secs_f64()) } else { String::new() };
    if code.is_server_error() {
        tracing::warn!("{asked}{from} failed{after} ({}){why}", code.as_u16());
    } else {
        tracing::debug!("{asked}{from} was refused{after} ({}){why}", code.as_u16());
    }
}

/// At most every 10 s for one kind of address ("/media/x/rec", "/api/hls", "/api/timeline" …).
fn now_and_then(what: &str, path: &str) -> bool {
    let parts = path.split('/').filter(|x| !x.is_empty()).enumerate();
    let kind: Vec<&str> = parts.filter(|(i, x)| *i == 0 || (*i == 1 && *x != "media") || (*i == 2 && path.starts_with("/media"))).map(|(_, x)| x).collect();
    static LAST: std::sync::Mutex<Option<HashMap<String, Instant>>> = std::sync::Mutex::new(None);
    let mut last = LAST.locked();
    let last = last.get_or_insert_default();
    if last.len() > 1000 {
        last.retain(|_, t| t.elapsed() < Duration::from_secs(10));
    }
    let key = format!("{what} {}", kind.join("/"));
    if last.get(&key).is_some_and(|t| t.elapsed() < Duration::from_secs(10)) {
        return false;
    }
    last.insert(key, Instant::now());
    true
}

/// Files of a camera brought in from another server (its recordings, alert
/// clips and pictures, time-lapse, video pieces): passed on from there, so
/// it plays here like this server's own.
async fn remote_footage(State(m): App, req: Request, next: Next) -> Response {
    let path = req.uri().path().to_string();
    let seg: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    // Only exactly these shapes are passed on, and every part must be a plain
    // name (no "..", "." or hidden parts): the request goes to the other
    // server with its token, so it must never reach anything else there.
    let at = match seg.as_slice() {
        ["media", _, "rec" | "tl" | "events" | "thumb", _] => 1,
        ["media", _, "play", "rec" | "clip" | "tl", _] => 1,
        ["media", _, "scrub", _, _] => 1,
        ["api", "hls-file", _, "rec" | "clip" | "tl", _] => 2,
        ["api", "scrub", _] => 2,
        ["api", "hls", _, "main" | "sub" | "main.m3u8" | "sub.m3u8"] => 2,
        ["api", "cameras", _, "events" | "recordings", _] => 2,
        _ => 0,
    };
    let plain = |x: &str| {
        let d = percent_decode(x);
        !d.is_empty() && !d.starts_with('.') && !d.contains(['/', '\\']) && !d.contains("..")
    };
    if at != 0 && !seg.iter().all(|x| plain(x)) {
        return next.run(req).await;
    }
    let query = req.uri().query().unwrap_or("").to_string();
    let by_query = matches!(path.as_str(), "/api/export" | "/api/timelapse-export");
    if at == 0 && !by_query {
        return next.run(req).await;
    }
    let cfg = m.config();
    let id = if by_query { query.split('&').find_map(|kv| kv.strip_prefix("camera=")).map(percent_decode).unwrap_or_default() } else { percent_decode(seg[at]) };
    let Some(imp) = crate::remote::find(&cfg, &id) else { return next.run(req).await };
    let user = req.extensions().get::<CurrentUser>().cloned().map(axum::Extension);
    if let Some(denied) = camera_denied(&user, &id) {
        return denied;
    }
    let rid = library::enc(&imp.remote_id);
    let there = if by_query {
        let q: Vec<String> = query.split('&').map(|kv| if kv.starts_with("camera=") { format!("camera={rid}") } else { kv.to_string() }).collect();
        format!("{}?{}", path.trim_start_matches('/'), q.join("&"))
    } else {
        let mut s2: Vec<String> = seg.iter().map(|x| x.to_string()).collect();
        s2[at] = rid;
        format!("{}{}{}", s2.join("/"), if query.is_empty() { "" } else { "?" }, query)
    };
    let method = req.method().clone();
    let range = req.headers().get(header::RANGE).and_then(|v| v.to_str().ok()).map(String::from);
    let method = match method {
        axum::http::Method::DELETE => reqwest::Method::DELETE,
        axum::http::Method::GET | axum::http::Method::HEAD => reqwest::Method::GET,
        _ => return err(StatusCode::METHOD_NOT_ALLOWED, "not for a camera of another server"),
    };
    let mut resp = match crate::remote::fetch(&imp.server, method, &there, range.as_deref(), None).await {
        Ok(r) => r,
        Err(e) => return err(StatusCode::BAD_GATEWAY, format!("{} can't be reached: {e:#}", imp.server.name)),
    };
    let status = StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let keep = [
        header::CONTENT_TYPE,
        header::CONTENT_LENGTH,
        header::CONTENT_RANGE,
        header::ACCEPT_RANGES,
        header::CACHE_CONTROL,
        header::CONTENT_DISPOSITION,
        header::LAST_MODIFIED,
        header::ETAG,
    ];
    let headers: Vec<(header::HeaderName, header::HeaderValue)> =
        keep.iter().filter_map(|k| resp.headers().get(k.as_str()).and_then(|v| header::HeaderValue::from_bytes(v.as_bytes()).ok()).map(|v| (k.clone(), v))).collect();
    let ct = resp.headers().get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    // Playlists and lists name the camera: as it's called here.
    if ct.contains("mpegurl") || ct.contains("json") {
        let text = resp.text().await.unwrap_or_default();
        let text = if ct.contains("json") {
            match serde_json::from_str::<serde_json::Value>(&text) {
                Ok(mut v) => {
                    crate::remote::localize(&mut v, &imp);
                    v.to_string()
                }
                Err(_) => text,
            }
        } else {
            crate::remote::localize_text(&text, &imp)
        };
        let mut out = (status, text).into_response();
        for (k, v) in headers {
            if k != header::CONTENT_LENGTH {
                out.headers_mut().insert(k, v);
            }
        }
        return out;
    }
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(8);
    tokio::spawn(async move {
        while let Ok(Some(chunk)) = resp.chunk().await {
            if tx.send(Ok(chunk)).await.is_err() {
                break;
            }
        }
    });
    let mut out = Body::from_stream(futures_util::stream::poll_fn(move |cx| rx.poll_recv(cx))).into_response();
    *out.status_mut() = status;
    for (k, v) in headers {
        out.headers_mut().insert(k, v);
    }
    out
}

fn percent_decode(s: &str) -> String {
    crate::address::pct_decode(&s.replace('+', " "))
}

/// Space taken by each kind of footage, per camera (counted every few
/// minutes: walking the folders takes a moment).
async fn usage_kinds(State(m): App, user: Option<axum::Extension<CurrentUser>>) -> Response {
    static CACHE: std::sync::Mutex<Option<(std::time::Instant, Vec<library::SpaceUse>)>> = std::sync::Mutex::new(None);
    let cached = CACHE.locked().as_ref().filter(|(t, _)| t.elapsed() < Duration::from_secs(180)).map(|(_, v)| v.clone());
    let list = match cached {
        Some(v) => v,
        None => {
            let v = tokio::task::spawn_blocking(move || m.cameras().iter().map(|c| library::space_use(c)).collect::<Vec<_>>()).await.unwrap_or_default();
            *CACHE.locked() = Some((std::time::Instant::now(), v.clone()));
            v
        }
    };
    let vis = visible(&user);
    let list: Vec<_> = list.into_iter().filter(|u| vis.as_ref().is_none_or(|v| v.contains(&u.camera))).collect();
    Json(list).into_response()
}

#[derive(Deserialize, Default)]
struct StorageQuery {
    /// Count again now (otherwise a count up to 3 minutes old).
    #[serde(default)]
    fresh: bool,
}

/// Insights → Storage: what GAZE keeps, where and since when (administrators: every camera).
async fn storage_overview(State(m): App, Query(q): Query<StorageQuery>) -> Response {
    match tokio::task::spawn_blocking(move || crate::space::cached(&m, q.fresh)).await {
        Ok(o) => Json(&*o).into_response(),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

/// Insights → Storage: delete the footage chosen, or only say what would go (`dry_run`).
async fn storage_delete(State(m): App, Json(mut ask): Json<crate::space::Ask>) -> Response {
    if let Some(dir) = ask.removed.take() {
        return match m.delete_removed(dir).await {
            Ok(d) => Json(d).into_response(),
            Err(e) => bad(e),
        };
    }
    match tokio::task::spawn_blocking(move || crate::space::delete(&m, &ask)).await {
        Ok(Ok(o)) => Json(o).into_response(),
        Ok(Err(e)) => bad(e),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize)]
struct HlsQuery {
    from: DateTime<crate::clock::FixedOffset>,
    to: DateTime<crate::clock::FixedOffset>,
    /// Reaches now: a growing playlist (see hls::playlist_as).
    #[serde(default)]
    live: bool,
    /// Seconds per piece fetched (bigger with fewer cameras on screen).
    #[serde(default)]
    part: Option<f64>,
}

use library::segment_path;

/// A camera's recordings of one stream ("sub" or "main", path ends in
/// `.m3u8`) between two times, as one continuous HLS playlist (see hls.rs).
/// HD alert clips aren't in it (they're played as files).
async fn hls_playlist(State(m): App, user: Option<axum::Extension<CurrentUser>>, Path((id, stream)): Path<(String, String)>, Query(q): Query<HlsQuery>) -> Response {
    if let Some(denied) = camera_denied(&user, &id) {
        return denied;
    }
    let c = camera!(m, id);
    let stream = stream.trim_end_matches(".m3u8").to_string();
    let (from, to, live) = (q.from.with_timezone(&Local), q.to.with_timezone(&Local), q.live);
    let part = q.part.unwrap_or(8.0).clamp(4.0, 60.0);
    if to <= from || (to - from).num_hours() > 26 {
        return err(StatusCode::BAD_REQUEST, "bad time range");
    }
    // A few playlists at a time: with many cameras opened at once, each one reading file headers from the
    // drive made all of them slow, and the slowest timed out.
    static PLAYLISTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
    let _turn = PLAYLISTS.acquire().await;
    let text = tokio::task::spawn_blocking(move || {
        let t = library::timeline(&m, std::slice::from_ref(&c.cfg.id), from, to);
        let mut segs: Vec<_> = t.into_iter().flat_map(|x| x.segments).filter(|s| s.kind != "clip" && s.stream == stream).collect();
        segs.sort_by_key(|s| s.start);
        let mut files = Vec::new();
        for s in segs {
            let path = segment_path(&c.dir, &s);
            files.push(crate::hls::PlaylistFile { path, url: s.url, start: s.start });
        }
        crate::vstore::set_next(&files.iter().map(|f| f.path.clone()).collect::<Vec<_>>());
        crate::hls::playlist_as(&files, part, "../../../", live && to > Local::now())
    })
    .await
    .unwrap_or_default();
    ([(header::CONTENT_TYPE, "application/vnd.apple.mpegurl"), (header::CACHE_CONTROL, "no-store")], text).into_response()
}

/// One recording as an HLS playlist of its pieces (see hls.rs): the camera
/// view's player opens and jumps within a file without reading it through.
async fn hls_file_playlist(State(m): App, user: Option<axum::Extension<CurrentUser>>, Path((id, kind, name)): Path<(String, String, String)>) -> Response {
    if let Some(denied) = camera_denied(&user, &id) {
        return denied;
    }
    let c = camera!(m, id);
    let name = name.trim_end_matches(".m3u8").to_string();
    let (path, url) = match kind.as_str() {
        "rec" => (storage::resolve(&c.dir, &name), library::rec_url(&c.cfg.id, &name)),
        "tl" => (storage::resolve(&storage::timeline_dir(&c.dir), &name), format!("media/{}/tl/{}", library::enc(&c.cfg.id), library::enc(&name))),
        _ => return err(StatusCode::NOT_FOUND, "not found"),
    };
    let Ok(path) = path else { return err(StatusCode::NOT_FOUND, "not found") };
    let start = Local::now();
    let text = tokio::task::spawn_blocking(move || {
        crate::hls::index_cached(&path)?;
        Some(crate::hls::playlist(&[crate::hls::PlaylistFile { path, url, start }], 4.0, "../../../../"))
    })
    .await
    .ok()
    .flatten();
    match text {
        Some(t) => ([(header::CONTENT_TYPE, "application/vnd.apple.mpegurl"), (header::CACHE_CONTROL, "no-store")], t).into_response(),
        None => err(StatusCode::NOT_FOUND, "this recording can't be streamed in pieces"),
    }
}

#[derive(Deserialize)]
struct ExportQuery {
    camera: String,
    from: DateTime<crate::clock::FixedOffset>,
    to: DateTime<crate::clock::FixedOffset>,
}

#[derive(Deserialize)]
struct ExportStart {
    camera: String,
    from: Option<DateTime<crate::clock::FixedOffset>>,
    to: Option<DateTime<crate::clock::FixedOffset>>,
    /// An alert's own video (its file's name) instead of a time range, as it is downloaded: to have the display drawn
    /// into it as a task.
    #[serde(default)]
    file: String,
    /// "main" (HD), "sub", or "mixed" (HD, the sub-stream filling the gaps).
    #[serde(default)]
    quality: String,
    /// The camera's name and the time drawn into the picture (osd.rs): the whole video is made anew.
    #[serde(default)]
    osd: bool,
}

/// Start making a video of a time range in the chosen quality, as a task
/// (System → Tasks, and a progress bar in the page): joining pieces takes a
/// moment, re-encoding a mix of HD and sub-stream takes a while, and the page
/// shows how far it is instead of a download that seems stuck.
async fn export_start(State(m): App, user: Option<axum::Extension<CurrentUser>>, Json(q): Json<ExportStart>) -> Response {
    if let Some(denied) = camera_denied(&user, &q.camera) {
        return denied;
    }
    // A camera from another GAZE: its own export, through the usual link.
    if crate::remote::find(&m.config(), &q.camera).is_some() {
        let direct = match (q.from, q.to) {
            _ if !q.file.is_empty() => format!("media/{}/events/{}?download=1", library::enc(&q.camera), library::enc(&q.file)),
            (Some(from), Some(to)) => format!("api/export?camera={}&from={}&to={}", library::enc(&q.camera), library::enc(&from.to_rfc3339()), library::enc(&to.to_rfc3339())),
            _ => return err(StatusCode::BAD_REQUEST, "the time range is missing"),
        };
        return Json(json!({"direct": direct})).into_response();
    }
    let c = camera!(m, q.camera);
    let cfg = m.config();
    let ffmpeg = cfg.server.ffmpeg_path.clone();
    let mut alert = None;
    let (from, to) = if !q.file.is_empty() {
        let path = match storage::resolve(c.events.dir(), &q.file) {
            Ok(p) if q.file.ends_with(".mp4") => p,
            _ => return err(StatusCode::NOT_FOUND, "that alert's video is no longer here"),
        };
        let Some(when) = alert_file_time(&c, &q.file) else { return err(StatusCode::NOT_FOUND, "that alert is no longer here") };
        let Some(secs) = ffmpeg::duration(&ffmpeg, &path).await else { return err(StatusCode::NOT_FOUND, "that alert's video can't be read") };
        alert = Some(library::ExportPlan { parts: vec![(path, 0.0, secs)], starts: vec![when], mixed: false, hd_file: None });
        (when, when + crate::clock::Duration::milliseconds((secs * 1000.0) as i64))
    } else if let (Some(from), Some(to)) = (q.from, q.to) {
        (from.with_timezone(&Local), to.with_timezone(&Local))
    } else {
        return err(StatusCode::BAD_REQUEST, "the time range is missing");
    };
    if to <= from {
        return err(StatusCode::BAD_REQUEST, "the end must be after the start");
    }
    if (to - from).num_hours() > 24 {
        return err(StatusCode::BAD_REQUEST, "exports are limited to 24 hours");
    }
    let quality = library::ExportQuality::parse(&q.quality);
    let c2 = c.clone();
    let is_alert = alert.is_some();
    let plan = match alert {
        Some(p) => p,
        None => match tokio::task::spawn_blocking(move || library::export_plan(&c2, from, to, quality)).await {
            Ok(p) => p,
            Err(_) => return err(StatusCode::INTERNAL_SERVER_ERROR, "could not list the recordings"),
        },
    };
    if plan.parts.is_empty() {
        let what = match quality {
            library::ExportQuality::Main => "no main-stream (HD) recordings in that time range",
            library::ExportQuality::Sub => "no sub-stream recordings in that time range",
            library::ExportQuality::Mixed => "no recordings in that time range",
        };
        return err(StatusCode::NOT_FOUND, what);
    }
    // Mixed streams: re-encoded to the HD picture's size, on the graphics
    // card when one is set up (Settings → Hardware) and works.
    let size = match (&plan.hd_file, plan.mixed) {
        (Some(f), true) => Some(ffmpeg::video_size(&ffmpeg, f).await.unwrap_or((1920, 1080))),
        _ => None,
    };
    let hw = cfg.hardware.clone();
    let osd = if q.osd { crate::osd::Osd::new(&cfg.display, &c.cfg, plan.starts.clone()) } else { None };
    let encoding = size.is_some() || osd.is_some();
    let gpu = if encoding { ffmpeg::gpu_encoder(&ffmpeg, &hw).await } else { None };
    let gpu_reply = gpu.clone();
    let kind = match quality {
        _ if is_alert => "",
        library::ExportQuality::Main => " HD",
        library::ExportQuality::Sub => " sub-stream",
        library::ExportQuality::Mixed => "",
    };
    let name = if is_alert {
        download_name(&c.cfg.name, Some(from), &q.file)
    } else {
        format!("{}{kind} {} to {}.mp4", file_safe(&c.cfg.name), from.format("%Y-%m-%d %H-%M-%S"), to.format("%H-%M-%S"))
    };
    let total: f64 = plan.parts.iter().map(|p| (p.2 - p.1).max(0.0)).sum();
    let title = format!("Video of {}, {} to {}", c.cfg.name, from.format("%H:%M:%S"), to.format("%H:%M:%S"));
    // Kept in System → Downloads, to download again later.
    let (id, path) = match crate::downloads::begin(
        "video",
        format!("{}, {} to {}{kind}", c.cfg.name, from.format("%d %b %Y %H:%M:%S"), to.format("%H:%M:%S")),
        name.clone(),
        vec![c.cfg.id.clone()],
        who(&user).0,
    ) {
        Ok(x) => x,
        Err(e) => return bad(e),
    };
    crate::downloads::progress(&id, 0.0, total);
    let id_reply = id.clone();
    let cam_name = c.cfg.name.clone();
    let job = crate::jobs::start("export", title);
    job.can_cancel().total(total.ceil() as u64);
    crate::downloads::set_job(&id, job.id());
    let job_reply = job.id();
    tokio::spawn(async move {
        let why = if size.is_some() { "Re-encoding HD and sub-stream into one video" } else { "Drawing the name and time into the video" };
        let what = match &gpu {
            _ if !encoding => "Joining the recordings".to_string(),
            Some(enc) => format!("{why} (graphics card: {enc})"),
            None => format!("{why} (processor)"),
        };
        job.step(what.clone());
        crate::downloads::step(&id, what);
        let set = |d: f64| crate::downloads::progress(&id, d, total);
        let mut setter = job.setter();
        // (Cancelled in Tasks or Downloads: ffmpeg is stopped; `downloads::finish` removes what it left.)
        let res = job
            .unless_cancelled(ffmpeg::export_progress(&ffmpeg, &plan.parts, &path, size, gpu.as_deref().map(|e| (&hw, e)), osd.as_ref(), |d| {
                set(d);
                setter(d as u64);
            }))
            .await
            .unwrap_or_else(|c| Err(c.into()));
        match &res {
            Ok(()) => tracing::info!(
                "[{cam_name}] exported clip {name}{}",
                if size.is_some() {
                    " (re-encoded: HD and sub-stream)"
                } else if osd.is_some() {
                    " (re-encoded: name and time in the picture)"
                } else {
                    ""
                }
            ),
            Err(e) if crate::jobs::was_cancelled(e) => {
                tracing::info!("[{cam_name}] export of {name} cancelled");
                job.fail("cancelled");
            }
            Err(e) => {
                tracing::warn!("[{cam_name}] export failed: {e:#}");
                job.fail(format!("{e:#}"));
            }
        }
        crate::downloads::finish(&id, res.map_err(|e| if crate::jobs::was_cancelled(&e) { CANCELLED.to_string() } else { format!("{e:#}") }));
    });
    Json(json!({"id": id_reply, "job": job_reply, "encoding": encoding, "mixed": size.is_some(), "gpu": gpu_reply, "seconds": total})).into_response()
}

#[derive(Deserialize)]
struct ExportStatusQuery {
    #[serde(default)]
    download: Option<String>,
}

/// How far a video being made is; with `?download=1` (once it's ready) the
/// file itself (also `GET /api/downloads/{id}`).
async fn export_status(user: Option<axum::Extension<CurrentUser>>, Path(id): Path<String>, Query(q): Query<ExportStatusQuery>, req: Request) -> Response {
    let Some((d, path)) = download_for(&user, &id) else {
        return err(StatusCode::NOT_FOUND, "that video is no longer here: make it again");
    };
    if q.download.is_some() {
        return serve_download(d, path, req).await;
    }
    let state = match d.state.as_str() {
        "making" => "running",
        "ready" => "done",
        _ => "failed",
    };
    Json(json!({"state": state, "seconds": d.total, "done": d.done, "name": d.name, "error": Some(d.error).filter(|e| !e.is_empty())})).into_response()
}

/// Who is asking: their account name ("" with sign-in off) and whether they're an administrator.
fn who(user: &Option<axum::Extension<CurrentUser>>) -> (String, bool) {
    match user {
        Some(u) => (u.0.0.username.clone(), u.0.0.role == crate::users::Role::Admin),
        None => (String::new(), true),
    }
}

/// A kept download this account may see (`downloads::may_see`), with its file's path.
fn download_for(user: &Option<axum::Extension<CurrentUser>>, id: &str) -> Option<(crate::downloads::Download, PathBuf)> {
    let (name, admin) = who(user);
    let vis = visible(user);
    crate::downloads::get(id).filter(|(d, _)| crate::downloads::may_see(d, &name, admin, vis.as_deref()))
}

async fn serve_download(d: crate::downloads::Download, path: PathBuf, req: Request) -> Response {
    match d.state.as_str() {
        "ready" => serve_file(path, req, Some(d.name), true).await,
        "making" => err(StatusCode::CONFLICT, "it isn't ready yet"),
        _ => err(StatusCode::INTERNAL_SERVER_ERROR, &d.error),
    }
}

/// System → Downloads: the files made for download that this account may see, newest first.
async fn downloads_list(State(m): App, user: Option<axum::Extension<CurrentUser>>) -> Response {
    let (name, admin) = who(&user);
    let vis = visible(&user);
    let list: Vec<_> = crate::downloads::list().into_iter().filter(|d| crate::downloads::may_see(d, &name, admin, vis.as_deref())).collect();
    let s = &m.config().storage;
    Json(json!({"downloads": list, "keep_days": s.downloads_keep_days, "max_gb": s.downloads_max_gb})).into_response()
}

async fn downloads_file(user: Option<axum::Extension<CurrentUser>>, Path(id): Path<String>, req: Request) -> Response {
    match download_for(&user, &id) {
        Some((d, path)) => serve_download(d, path, req).await,
        None => err(StatusCode::NOT_FOUND, "that download is no longer here"),
    }
}

/// Delete a kept download; one still being made is cancelled instead (its task stops, and it stays in the
/// list as cancelled).
async fn downloads_delete(user: Option<axum::Extension<CurrentUser>>, Path(id): Path<String>) -> Response {
    let Some((d, _)) = download_for(&user, &id) else {
        return err(StatusCode::NOT_FOUND, "that download is no longer here");
    };
    if d.state == "making" && d.job != 0 {
        return match crate::jobs::cancel(d.job) {
            Ok(()) => {
                tracing::info!("download “{}” cancelled{}", d.title, if who(&user).0.is_empty() { String::new() } else { format!(" by {}", who(&user).0) });
                (StatusCode::ACCEPTED, Json(json!({"cancelling": true}))).into_response()
            }
            Err(why) => err(StatusCode::CONFLICT, why),
        };
    }
    match crate::downloads::remove(&id) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => err(StatusCode::CONFLICT, format!("{e:#}")),
    }
}

/// Cut a time range out of the recordings and download it as one MP4 (HD
/// where there is any; alert videos shared from the page).
async fn export_clip(State(m): App, user: Option<axum::Extension<CurrentUser>>, Query(q): Query<ExportQuery>, req: Request) -> Response {
    // The camera is in the query here, not the path: check it's one this
    // account may see.
    if let Some(denied) = camera_denied(&user, &q.camera) {
        return denied;
    }
    let c = camera!(m, q.camera);
    let (from, to) = (q.from.with_timezone(&Local), q.to.with_timezone(&Local));
    if to <= from {
        return err(StatusCode::BAD_REQUEST, "the end must be after the start");
    }
    if (to - from).num_hours() > 24 {
        return err(StatusCode::BAD_REQUEST, "exports are limited to 24 hours");
    }
    let plan = library::export_best(&c, from, to);
    if plan.parts.is_empty() {
        return err(StatusCode::NOT_FOUND, "no recordings in that time range");
    }
    let name = format!("{} {} to {}.mp4", file_safe(&c.cfg.name), from.format("%Y-%m-%d %H-%M-%S"), to.format("%H-%M-%S"));
    let out = m.data_dir.join("tmp").join(&name);
    let cfg = m.config();
    match with_display(&cfg, &c, &plan.parts, plan.starts, &m.data_dir).await {
        Some(out) => return serve_file(out, req, Some(name), true).await,
        None => {
            if let Err(e) = ffmpeg::export(&cfg.server.ffmpeg_path, &plan.parts, &out).await {
                return bad(e);
            }
        }
    }
    tracing::info!("[{}] exported clip {name}", c.cfg.name);
    serve_file(out, req, Some(name), true).await
}

/// Longest video the name and time are drawn into while the browser waits for its download (the download window makes
/// longer ones, as a task).
const DISPLAY_WAIT_SECS: f64 = 600.0;

/// A video that is downloaded or shared with the on-screen display in it, where that is wanted (Settings → Live view &
/// display): a file in GAZE's own temporary folder. None: as it was recorded, also when it couldn't be drawn.
async fn with_display(
    cfg: &crate::config::Config,
    c: &crate::manager::CameraRuntime,
    parts: &[(PathBuf, f64, f64)],
    starts: Vec<DateTime<Local>>,
    data: &std::path::Path,
) -> Option<PathBuf> {
    static MADE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if !cfg.display.osd_videos || parts.iter().map(|p| (p.2 - p.1).max(0.0)).sum::<f64>() > DISPLAY_WAIT_SECS {
        return None;
    }
    let osd = crate::osd::Osd::new(&cfg.display, &c.cfg, starts)?;
    let n = MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let out = data.join("tmp").join(format!("display-{}-{n}.mp4", Local::now().format("%Y%m%d%H%M%S")));
    let gpu = ffmpeg::gpu_encoder(&cfg.server.ffmpeg_path, &cfg.hardware).await;
    match ffmpeg::export_progress(&cfg.server.ffmpeg_path, parts, &out, None, gpu.as_deref().map(|g| (&cfg.hardware, g)), Some(&osd), |_| {}).await {
        Ok(()) => Some(out),
        Err(e) => {
            tracing::warn!("[{}] the name and time couldn't be drawn into a video, so it is sent as recorded: {e:#}", c.cfg.name);
            None
        }
    }
}

// ---------- the watchdog ----------

fn wd_data(m: &Manager) -> PathBuf {
    std::path::absolute(&m.data_dir).unwrap_or(m.data_dir.clone())
}

async fn watchdog_overview(State(m): App) -> Response {
    let mut v = crate::watchdog_ctl::overview(&wd_data(&m), &m);
    // How long the computer and GAZE have been up (shown whether or not the
    // watchdog is installed).
    v["computer_up_seconds"] = json!(sysinfo::System::uptime().ok());
    v["gaze_up_seconds"] = json!(m.started.elapsed().as_secs());
    Json(v).into_response()
}

async fn watchdog_settings(State(m): App, Json(v): Json<serde_json::Value>) -> Response {
    match crate::watchdog_ctl::save_settings(&wd_data(&m), &m, &v) {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => bad(e),
    }
}

#[derive(Deserialize)]
struct WatchdogInstall {
    mode: String,
}

async fn watchdog_install(State(m): App, Json(r): Json<WatchdogInstall>) -> Response {
    match crate::watchdog_ctl::install(&m, &r.mode).await {
        Ok(msg) => Json(json!({"ok": true, "message": msg})).into_response(),
        Err(e) => bad(e),
    }
}

/// Settings → About → Uninstall GAZE: what would be removed (sizes are counted, so in the background).
async fn uninstall_plan(State(m): App) -> Response {
    let cfg = m.config();
    let data = m.data_dir.clone();
    let program = std::env::current_exe().ok().and_then(|e| e.parent().map(std::path::Path::to_path_buf)).unwrap_or_default();
    match tokio::task::spawn_blocking(move || crate::uninstall::plan(&cfg, &data, &program)).await {
        Ok(p) => Json(p).into_response(),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize)]
struct UninstallRequest {
    #[serde(default)]
    everything: bool,
    #[serde(default)]
    evidence: bool,
    /// "DELETE", typed, when recordings are to go.
    #[serde(default)]
    confirm: String,
}

/// Uninstall: hand the removal to the clean-up, then close GAZE.
async fn uninstall_start(State(m): App, user: Option<axum::Extension<CurrentUser>>, Json(r): Json<UninstallRequest>) -> Response {
    if r.everything && r.confirm.trim() != "DELETE" {
        return err(StatusCode::BAD_REQUEST, "type DELETE to remove the recordings and data too");
    }
    let cfg = m.config();
    let data = m.data_dir.clone();
    let who = user.as_ref().map(|u| u.0.0.username.clone()).unwrap_or_default();
    match tokio::task::spawn_blocking(move || crate::uninstall::start(&cfg, &data, r.everything, r.everything && r.evidence)).await {
        Ok(Ok(())) => {
            tracing::warn!(target: "event", "{who} uninstalled GAZE");
            let data = m.data_dir.clone();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                crate::quit_now(&data);
            });
            Json(json!({"message": "GAZE is closing and removing itself"})).into_response()
        }
        Ok(Err(e)) => err(StatusCode::CONFLICT, format!("{e:#}")),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

/// Share → Email: the biggest request (the picture and the video, base64).
const SHARE_EMAIL_MAX: usize = 36 * 1024 * 1024;
/// The biggest video attached to a shared email (mail servers refuse about 25 MB with the encoding).
pub const SHARE_VIDEO_MAX: usize = 18 * 1024 * 1024;

#[derive(Deserialize)]
struct ShareEmail {
    camera: String,
    to: String,
    subject: String,
    text: String,
    #[serde(default)]
    picture: Option<String>,
    #[serde(default)]
    video: Option<String>,
}

/// Share → Email: GAZE sends the alert itself, through the email account of
/// Settings → Notifications → Email, with the picture and video attached
/// (a mail program opened from a web page can't be given attachments).
async fn share_email(State(m): App, user: Option<axum::Extension<CurrentUser>>, Json(r): Json<ShareEmail>) -> Response {
    if let Some(denied) = camera_denied(&user, &r.camera) {
        return denied;
    }
    let cfg = m.config();
    if cfg.notify.email.host.trim().is_empty() {
        return err(StatusCode::CONFLICT, "GAZE has no email account yet: set one up in Settings → Notifications → Email");
    }
    let to: Vec<String> = r.to.split([',', ';']).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    if to.is_empty() || to.len() > 10 {
        return err(StatusCode::BAD_REQUEST, "enter one to ten email addresses");
    }
    let b64 = |x: &Option<String>| x.as_deref().map(|d| base64::engine::general_purpose::STANDARD.decode(d.rsplit(',').next().unwrap_or(d))).transpose();
    let (picture, clip) = match (b64(&r.picture), b64(&r.video)) {
        (Ok(p), Ok(v)) => (p, v),
        _ => return err(StatusCode::BAD_REQUEST, "the picture or video didn't arrive whole"),
    };
    if clip.as_ref().is_some_and(|c| c.len() > SHARE_VIDEO_MAX) {
        return err(StatusCode::PAYLOAD_TOO_LARGE, "the video is too big for email");
    }
    let msg = crate::notify::Message { title: r.subject, body: r.text, tags: "", priority: 3, click: None, picture, actions: None, clip };
    match crate::mail::send_to(&cfg.notify.email, &msg, &to).await {
        Ok(()) => {
            let who = user.as_ref().map(|u| u.0.0.username.clone()).unwrap_or_default();
            tracing::info!(target: "event", "{who} shared an alert of {} by email to {}", r.camera, to.join(", "));
            Json(json!({"message": format!("Sent to {}", to.join(", "))})).into_response()
        }
        Err(e) => err(StatusCode::BAD_GATEWAY, format!("{e:#}")),
    }
}

#[derive(Deserialize)]
struct ShareCloudQuery {
    camera: String,
    name: String,
}

/// Share → a video too big for email: into the backup destination's "GAZE
/// shared" folder, with a link where rclone can make one.
/// Largest video shared to the cloud from the page.
const SHARE_CLOUD_MAX: u64 = 1024 * 1024 * 1024;

async fn share_cloud(State(m): App, user: Option<axum::Extension<CurrentUser>>, Query(q): Query<ShareCloudQuery>, body: Body) -> Response {
    if let Some(denied) = camera_denied(&user, &q.camera) {
        return denied;
    }
    // Into a file as it arrives, not memory: up to 1 GB, and a few at once
    // mustn't take the memory recording needs.
    // (Numbered as well: two shares in the same millisecond each get their own file.)
    static SHARES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = SHARES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = m.data_dir.join("tmp").join(format!("share-{}-{n}.mp4", Local::now().format("%Y%m%d%H%M%S%3f")));
    let size = match save_upload(body, &tmp, SHARE_CLOUD_MAX).await {
        Ok(n) => n,
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            return err(StatusCode::BAD_REQUEST, format!("{e:#}"));
        }
    };
    let cfg = m.config();
    // System → Tasks: the upload (and the web-playable copy) can take minutes.
    let job = crate::jobs::start("cloud", format!("Sharing a video ({} MB): {}", size / 1_000_000, q.name));
    job.can_cancel().step("making a copy any browser plays, then uploading");
    // (Cancelled in Tasks: the upload stops; rclone is stopped with it.)
    let res = job.unless_cancelled(crate::cloud::share_file(&m, &cfg.cloud, &q.name, &tmp)).await.unwrap_or_else(|c| Err(c.into()));
    let _ = std::fs::remove_file(&tmp);
    match res {
        Ok((place, link)) => Json(json!({"place": place, "link": link})).into_response(),
        Err(e) if crate::jobs::was_cancelled(&e) => {
            job.fail("cancelled");
            err(StatusCode::CONFLICT, "the share was cancelled (Tasks)")
        }
        Err(e) => {
            job.fail(format!("{e:#}"));
            err(StatusCode::BAD_GATEWAY, format!("{e:#}"))
        }
    }
}

/// An upload written to `path` as it arrives (not held in memory); at most
/// `max` bytes. Returns its size.
async fn save_upload(body: Body, path: &std::path::Path, max: u64) -> anyhow::Result<u64> {
    use futures_util::StreamExt;
    use tokio::io::AsyncWriteExt;
    let _ = std::fs::create_dir_all(path.parent().unwrap_or(std::path::Path::new(".")));
    let mut out = tokio::fs::File::create(path).await?;
    let mut s = body.into_data_stream();
    let mut size = 0u64;
    while let Some(chunk) = s.next().await {
        let chunk = chunk.map_err(|e| anyhow::anyhow!("the upload stopped: {e}"))?;
        size += chunk.len() as u64;
        if size > max {
            anyhow::bail!("that file is too big (at most {} MB)", max / 1_000_000);
        }
        out.write_all(&chunk).await?;
    }
    out.flush().await?;
    Ok(size)
}

async fn watchdog_uninstall(State(m): App) -> Response {
    match crate::watchdog_ctl::uninstall(&m).await {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => bad(e),
    }
}

async fn watchdog_dont_ask(State(m): App) -> Response {
    crate::watchdog_ctl::dont_ask(&wd_data(&m));
    Json(json!({"ok": true})).into_response()
}

async fn watchdog_start(State(m): App) -> Response {
    match crate::watchdog_ctl::start(&wd_data(&m)) {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => bad(e),
    }
}

#[derive(Deserialize)]
struct WatchdogCommand {
    cmd: String,
}

async fn watchdog_command(State(m): App, Json(r): Json<WatchdogCommand>) -> Response {
    match crate::watchdog_ctl::command(&wd_data(&m), &r.cmd) {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => bad(e),
    }
}

// ---------- deep storage ----------

async fn archive_overview(State(m): App, user: Option<axum::Extension<CurrentUser>>) -> Response {
    if user.as_ref().is_some_and(|u| u.0.0.role != crate::users::Role::Admin) {
        return err(StatusCode::FORBIDDEN, "only an administrator can see the storage overview");
    }
    let cfg = m.config();
    match tokio::task::spawn_blocking(move || crate::archive::overview(&cfg)).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => bad(anyhow::anyhow!("{e}")),
    }
}

/// Move what's due now (instead of waiting for the next minute).
async fn archive_run() -> Response {
    crate::archive::RUN_NOW.notify_one();
    Json(json!({"ok": true})).into_response()
}

#[derive(Deserialize)]
struct ArchiveTest {
    dir: String,
    #[serde(default)]
    user: String,
    #[serde(default)]
    password: String,
}

/// Check that deep storage can be written to (before saving it).
async fn archive_test(State(m): App, Json(r): Json<ArchiveTest>) -> Response {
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
async fn archive_list(State(m): App, user: Option<axum::Extension<CurrentUser>>, Path(id): Path<String>) -> Response {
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
async fn archive_file(State(m): App, user: Option<axum::Extension<CurrentUser>>, Path((id, name)): Path<(String, String)>, req: Request) -> Response {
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

// ---------- Evidence Locker (cases) ----------

/// Save one picture of a video as `out` (`from`, `how`: more options before and after the video).
async fn first_picture(ffmpeg: &str, video: &std::path::Path, from: &[&str], how: &[&str], out: &std::path::Path) -> bool {
    let mut cmd = crate::load::cmd(ffmpeg);
    cmd.args(["-hide_banner", "-loglevel", "error", "-y"]).args(from).arg("-i").arg(video).args(["-frames:v", "1"]).args(how).arg(out).stdin(std::process::Stdio::null());
    crate::ran::output(&mut cmd, Duration::from_secs(300)).await.is_ok_and(|o| o.status.success()) && out.exists()
}

/// The cases this account may see: every case, but only the items of
/// cameras it can see.
async fn cases_list(State(m): App, user: Option<axum::Extension<CurrentUser>>) -> Response {
    let vis = visible(&user);
    let mut list = crate::cases::list();
    // Videos kept before thumbnails were made get theirs now: once, in the
    // background, and then kept with the item (not made again).
    static TRIED: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<String>>> = std::sync::LazyLock::new(Default::default);
    for c in &list {
        for i in c.items.iter().filter(|i| i.picture.is_none() && i.video.is_some()) {
            if !TRIED.locked().insert(i.id.clone()) {
                continue;
            }
            let (cid, iid, v, title) = (c.id.clone(), i.id.clone(), i.video.clone().unwrap_or_default(), i.title.clone());
            let ff = m.config().server.ffmpeg_path;
            tokio::spawn(async move {
                let Some(dir) = crate::cases::case_dir(&cid) else { return };
                let name = crate::cases::file_name(&title, "jpg");
                for ss in ["1", "0"] {
                    if first_picture(&ff, &dir.join(&v), &["-ss", ss], &["-vf", "scale=640:-2", "-q:v", "3"], &dir.join(&name)).await {
                        let _ = crate::cases::set_picture(&cid, &iid, &name);
                        break;
                    }
                }
            });
        }
    }
    if let Some(v) = vis {
        for c in &mut list {
            c.items.retain(|i| v.contains(&i.camera));
        }
    }
    list.sort_by_key(|x| std::cmp::Reverse(x.created));
    Json(list).into_response()
}

#[derive(Deserialize)]
struct CaseReq {
    name: String,
    #[serde(default)]
    notes: String,
}

async fn cases_create(user: Option<axum::Extension<CurrentUser>>, Json(r): Json<CaseReq>) -> Response {
    match crate::cases::create(&r.name, &r.notes) {
        Ok(c) => {
            tracing::info!("Evidence Locker: case “{}” created{}", c.name, user.map(|u| format!(" by {}", u.0.0.username)).unwrap_or_default());
            Json(c).into_response()
        }
        Err(e) => bad(e),
    }
}

/// A case holding footage of cameras this account can't see: only accounts
/// that see every camera may change or delete it as a whole.
fn case_hidden_from(user: &Option<axum::Extension<CurrentUser>>, id: &str) -> bool {
    match (visible(user), crate::cases::get(id)) {
        (Some(v), Some(c)) => c.items.iter().any(|i| !v.contains(&i.camera)),
        _ => false,
    }
}

/// An item of footage from a camera this account can't see.
fn case_item_hidden_from(user: &Option<axum::Extension<CurrentUser>>, id: &str, item: &str) -> bool {
    match (visible(user), crate::cases::get(id)) {
        (Some(v), Some(c)) => c.items.iter().any(|i| i.id == item && !v.contains(&i.camera)),
        _ => false,
    }
}

async fn cases_update(user: Option<axum::Extension<CurrentUser>>, Path(id): Path<String>, Json(r): Json<CaseReq>) -> Response {
    if case_hidden_from(&user, &id) {
        return err(StatusCode::FORBIDDEN, "this case holds footage of cameras your account can't see");
    }
    match crate::cases::rename(&id, &r.name, &r.notes) {
        Ok(c) => Json(c).into_response(),
        Err(e) => bad(e),
    }
}

async fn cases_delete(user: Option<axum::Extension<CurrentUser>>, Path(id): Path<String>) -> Response {
    if case_hidden_from(&user, &id) {
        return err(StatusCode::FORBIDDEN, "this case holds footage of cameras your account can't see");
    }
    let name = crate::cases::get(&id).map(|c| c.name).unwrap_or_default();
    match crate::cases::delete(&id) {
        Ok(()) => {
            tracing::info!("Evidence Locker: case “{name}” deleted");
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => err(StatusCode::CONFLICT, format!("{e:#}")),
    }
}

#[derive(Deserialize)]
struct CaseItemReq {
    kind: crate::cases::Kind,
    camera: String,
    /// An alert (kind "alert", or a picture of an alert).
    #[serde(default)]
    event: Option<String>,
    /// A stretch of recording (kind "clip").
    #[serde(default)]
    from: Option<DateTime<crate::clock::FixedOffset>>,
    #[serde(default)]
    to: Option<DateTime<crate::clock::FixedOffset>>,
    /// The moment of a picture (kind "image").
    #[serde(default)]
    at: Option<DateTime<crate::clock::FixedOffset>>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    notes: String,
}

/// Add footage to a case: it's copied into the case (an alert's picture and
/// video, a stretch of recording, one picture) and protected.
async fn cases_add_item(State(m): App, user: Option<axum::Extension<CurrentUser>>, Path(id): Path<String>, Json(r): Json<CaseItemReq>) -> Response {
    use crate::cases::Kind;
    if let Some(denied) = camera_denied(&user, &r.camera) {
        return denied;
    }
    let Some(dir) = crate::cases::case_dir(&id) else {
        return err(StatusCode::NOT_FOUND, "no such case");
    };
    let c = camera!(m, r.camera);
    let ffmpeg_path = m.config().server.ffmpeg_path;
    let local = |t: DateTime<crate::clock::FixedOffset>| t.with_timezone(&Local);
    let ev = r.event.as_deref().and_then(|e| c.events.get(e));
    if r.event.is_some() && ev.is_none() {
        return err(StatusCode::NOT_FOUND, "that alert no longer exists");
    }
    // The time covered.
    let (from, to) = match (r.kind, &ev) {
        (Kind::Alert, Some(e)) => (e.start - crate::clock::Duration::seconds(5), e.end.max(e.start + crate::clock::Duration::seconds(10)) + crate::clock::Duration::seconds(5)),
        (Kind::Clip, _) => match (r.from.map(local), r.to.map(local)) {
            (Some(a), Some(b)) if b > a => (a, b),
            _ => return err(StatusCode::BAD_REQUEST, "a clip needs a start and an end"),
        },
        (Kind::Image, Some(e)) => {
            let t = e.thumb_at.unwrap_or(e.start);
            (t, t)
        }
        (Kind::Image, None) => match r.at.map(local) {
            Some(t) => (t, t),
            None => return err(StatusCode::BAD_REQUEST, "a picture needs a moment"),
        },
        (Kind::Alert, None) => return err(StatusCode::BAD_REQUEST, "which alert?"),
    };
    if (to - from).num_hours() > 24 {
        return err(StatusCode::BAD_REQUEST, "a clip can be at most 24 hours long");
    }
    let what = ev.as_ref().map(|e| e.labels.iter().map(|l| l.label.clone()).collect::<Vec<_>>().join(", ")).filter(|w| !w.is_empty()).unwrap_or_else(|| "motion".into());
    let title = r.title.clone().filter(|t| !t.trim().is_empty()).unwrap_or_else(|| match r.kind {
        Kind::Alert => format!("{} — {what} at {}", c.cfg.name, from.format("%d %b %Y %H:%M:%S")),
        Kind::Clip => format!("{} — {} to {}", c.cfg.name, from.format("%d %b %Y %H:%M:%S"), to.format("%H:%M:%S")),
        Kind::Image => format!("{} — picture at {}", c.cfg.name, from.format("%d %b %Y %H:%M:%S")),
    });
    // What the copy is made from, worked out now so "nothing there" is said
    // at once (the copying itself happens in the background).
    let alert_clip = r.kind == Kind::Alert && ev.as_ref().is_some_and(|e| e.clip.is_some());
    let parts = match r.kind {
        Kind::Alert | Kind::Clip => library::export_best(&c, from, to).parts,
        Kind::Image if ev.as_ref().is_none_or(|e| e.thumb.is_none()) => library::export_best(&c, from, from + crate::clock::Duration::seconds(2)).parts,
        Kind::Image => Vec::new(),
    };
    if parts.is_empty() {
        match r.kind {
            Kind::Clip => return err(StatusCode::NOT_FOUND, "no recordings in that time range"),
            Kind::Image if ev.as_ref().is_none_or(|e| e.thumb.is_none()) => return err(StatusCode::NOT_FOUND, "no recording at that moment"),
            Kind::Alert if !alert_clip && ev.as_ref().is_none_or(|e| e.thumb.is_none()) => return err(StatusCode::NOT_FOUND, "no footage found to add"),
            _ => {}
        }
    }
    // Listed at once, and protecting its footage from now on.
    let item = crate::cases::Item {
        id: String::new(),
        kind: r.kind,
        title: title.clone(),
        camera: c.cfg.id.clone(),
        camera_name: c.cfg.name.clone(),
        event: r.event.clone(),
        from,
        to,
        video: None,
        picture: None,
        notes: r.notes.trim().to_string(),
        added: Local::now(),
        added_by: user.map(|u| u.0.0.username.clone()).unwrap_or_default(),
        protected: true,
        copying: true,
        error: String::new(),
    };
    let it = match crate::cases::add(&id, item) {
        Ok(it) => it,
        Err(e) => return bad(e),
    };
    tracing::info!("Evidence Locker: “{}” added to a case (protected); copying it", it.title);
    let (case, item_id, kind, data_dir) = (id.clone(), it.id.clone(), r.kind, m.data_dir.clone());
    tokio::spawn(async move {
        let job = crate::jobs::start("export", format!("Evidence Locker: copying “{title}”"));
        job.step(format!("{} · {}", c.cfg.name, if parts.len() > 1 { format!("{} recordings", parts.len()) } else { "1 file".into() }));
        let got = case_copy(&ffmpeg_path, &data_dir, &dir, &c, ev.as_ref(), kind, &title, parts).await;
        match &got {
            Ok(_) => tracing::info!("Evidence Locker: “{title}” copied into its case"),
            Err(e) => {
                tracing::warn!("Evidence Locker: “{title}” couldn't be copied: {e}");
                job.fail(e);
            }
        }
        if let Err(e) = crate::cases::finish_copy(&case, &item_id, got) {
            tracing::warn!("Evidence Locker: {e:#}");
        }
    });
    Json(it).into_response()
}

/// Copy an item's footage into its case's folder `dir`: the alert's own
/// picture and clip as they are, otherwise from the recordings (`parts`).
/// Returns the (video, picture) file names; on failure, files it made are
/// deleted.
#[allow(clippy::too_many_arguments)]
async fn case_copy(
    ffmpeg_path: &str,
    data_dir: &std::path::Path,
    dir: &std::path::Path,
    c: &Arc<crate::manager::CameraRuntime>,
    ev: Option<&crate::events::Event>,
    kind: crate::cases::Kind,
    title: &str,
    parts: Vec<(PathBuf, f64, f64)>,
) -> Result<(Option<String>, Option<String>), String> {
    use crate::cases::Kind;
    let (mut video, mut picture) = (None, None);
    // The alert's own picture and clip, copied as they are.
    if let Some(e) = ev {
        if let Some(t) = &e.thumb {
            let name = crate::cases::file_name(title, "jpg");
            if tokio::fs::copy(c.events.dir().join(t), dir.join(&name)).await.is_ok() {
                picture = Some(name);
            }
        }
        if kind == Kind::Alert
            && let Some(clip) = &e.clip
        {
            let name = crate::cases::file_name(title, "mp4");
            if tokio::fs::copy(c.events.dir().join(clip), dir.join(&name)).await.is_ok() {
                video = Some(name);
            }
        }
    }
    let made = |v: &Option<String>, p: &Option<String>| {
        for f in [v, p].into_iter().flatten() {
            let _ = std::fs::remove_file(dir.join(f));
        }
    };
    // Otherwise from the recordings.
    if video.is_none() && matches!(kind, Kind::Alert | Kind::Clip) {
        if !parts.is_empty() {
            let name = crate::cases::file_name(title, "mp4");
            if let Err(e) = ffmpeg::export(ffmpeg_path, &parts, &dir.join(&name)).await {
                let _ = std::fs::remove_file(dir.join(&name));
                made(&video, &picture);
                return Err(format!("{e:#}"));
            }
            video = Some(name);
        } else if kind == Kind::Clip {
            return Err("no recordings in that time range".into());
        }
    }
    if picture.is_none() && kind == Kind::Image {
        // One frame from the recording at that moment.
        if parts.is_empty() {
            return Err("no recording at that moment".into());
        }
        let _ = std::fs::create_dir_all(data_dir.join("tmp"));
        let tmp = data_dir.join("tmp").join(crate::cases::file_name("frame", "mp4"));
        if let Err(e) = ffmpeg::export(ffmpeg_path, &parts, &tmp).await {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(format!("{e:#}"));
        }
        let name = crate::cases::file_name(title, "jpg");
        let ok = first_picture(ffmpeg_path, &tmp, &[], &["-q:v", "2"], &dir.join(&name)).await;
        let _ = tokio::fs::remove_file(&tmp).await;
        if !ok {
            let _ = std::fs::remove_file(dir.join(&name));
            return Err("the picture couldn't be taken from the recording".into());
        }
        picture = Some(name);
    }
    // A video without a picture gets one from its own footage (a thumbnail).
    if picture.is_none()
        && let Some(v) = &video
    {
        let name = crate::cases::file_name(title, "jpg");
        for ss in ["1", "0"] {
            if first_picture(ffmpeg_path, &dir.join(v), &["-ss", ss], &["-vf", "scale=640:-2", "-q:v", "3"], &dir.join(&name)).await {
                picture = Some(name.clone());
                break;
            }
        }
    }
    if video.is_none() && picture.is_none() {
        return Err("no footage found to add".into());
    }
    Ok((video, picture))
}

#[derive(Deserialize)]
struct CaseItemUpdate {
    #[serde(default)]
    protected: Option<bool>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    notes: Option<String>,
}

async fn cases_update_item(user: Option<axum::Extension<CurrentUser>>, Path((id, item)): Path<(String, String)>, Json(r): Json<CaseItemUpdate>) -> Response {
    if case_item_hidden_from(&user, &id, &item) {
        return err(StatusCode::FORBIDDEN, "your account can't see this camera");
    }
    // Unprotecting lets the footage be deleted: administrators only.
    let admin = user.as_ref().is_none_or(|u| u.0.0.role == crate::users::Role::Admin);
    if r.protected == Some(false) && !admin {
        return err(StatusCode::FORBIDDEN, "only an administrator can unprotect evidence");
    }
    match crate::cases::update_item(&id, &item, r.protected, r.title.as_deref(), r.notes.as_deref()) {
        Ok(it) => {
            if let Some(p) = r.protected {
                tracing::info!(
                    "Evidence Locker: “{}” {}{}",
                    it.title,
                    if p { "protected" } else { "unprotected" },
                    user.map(|u| format!(" by {}", u.0.0.username)).unwrap_or_default()
                );
            }
            Json(it).into_response()
        }
        Err(e) => bad(e),
    }
}

async fn cases_remove_item(user: Option<axum::Extension<CurrentUser>>, Path((id, item)): Path<(String, String)>) -> Response {
    if case_item_hidden_from(&user, &id, &item) {
        return err(StatusCode::FORBIDDEN, "your account can't see this camera");
    }
    match crate::cases::remove_item(&id, &item) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => err(StatusCode::CONFLICT, format!("{e:#}")),
    }
}

/// One case, or all of them, as a ZIP to hand to somebody, written to `out`: each video's format checked and,
/// with `playable`, a copy any web browser can play made of those that aren't. Progress goes to `job` and, for a
/// kept download, to `dl`.
#[allow(clippy::too_many_arguments)]
async fn make_evidence_zip(
    ffmpeg_path: String,
    tmpdir: PathBuf,
    vis: Option<Vec<String>>,
    cases: Vec<crate::cases::Case>,
    out: PathBuf,
    password: Option<String>,
    playable: bool,
    job: &crate::jobs::Job,
    dl: Option<&str>,
) -> std::result::Result<Vec<String>, String> {
    let _ = std::fs::create_dir_all(&tmpdir);
    // Each video's format; with "playable", a copy any web browser can play of those that aren't (H.265 is not
    // played by Chrome or Firefox: the review page's videos stayed empty). The original stays in the ZIP too.
    let mut prep = crate::cases::Prepared::default();
    let tmp_copies: Vec<PathBuf> = {
        let mut todo = Vec::new();
        for c in &cases {
            let Some(dir) = crate::cases::case_dir(&c.id) else { continue };
            for i in c.items.iter().filter(|i| vis.as_ref().is_none_or(|v| v.contains(&i.camera))) {
                let Some(file) = i.video.clone().filter(|f| !f.contains(['/', '\\']) && !f.contains("..")) else { continue };
                let src = dir.join(&file);
                let Some(codec) = ffmpeg::video_codec(&ffmpeg_path, &src).await else {
                    tracing::warn!("Evidence Locker export: what kind of video {file} is can't be told (by ffprobe): it goes in as it is, without a copy for web browsers");
                    continue;
                };
                if playable && codec != "h264" {
                    todo.push((c.id.clone(), file.clone(), src));
                }
                prep.codecs.insert((c.id.clone(), file), codec);
            }
        }
        let mut made = Vec::new();
        if !todo.is_empty() {
            let total = todo.len();
            job.total(total as u64);
            for (n, (cid, file, src)) in todo.into_iter().enumerate() {
                job.step(format!("Making videos play in any browser: {file} ({} of {total})", n + 1));
                if let Some(id) = dl {
                    crate::downloads::step(id, format!("Making videos play in any browser ({} of {total})", n + 1));
                    crate::downloads::progress(id, n as f64, total as f64 + 1.0);
                }
                let dst = tmpdir.join(format!("evidence-web-{}-{n}.mp4", Local::now().format("%H%M%S%3f")));
                let mut cmd = crate::load::cmd(&ffmpeg_path);
                cmd.args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
                    .arg(&src)
                    .args([
                        "-map",
                        "0:v:0",
                        "-map",
                        "0:a:0?",
                        "-c:v",
                        "libx264",
                        "-preset",
                        "veryfast",
                        "-crf",
                        "23",
                        "-pix_fmt",
                        "yuv420p",
                        "-c:a",
                        "aac",
                        "-movflags",
                        "+faststart",
                    ])
                    .arg(&dst)
                    .stdin(std::process::Stdio::null());
                let convert = crate::ran::output(&mut cmd, Duration::from_secs(6 * 3600));
                // Cancelled in Tasks: ffmpeg is stopped and what was made so far removed.
                let Ok(ok) = job.unless_cancelled(convert).await else {
                    let _ = std::fs::remove_file(&dst);
                    for t in &made {
                        let _ = std::fs::remove_file(t);
                    }
                    return Err(CANCELLED.into());
                };
                let ok = match &ok {
                    Ok(o) if o.status.success() => true,
                    Ok(o) => {
                        tracing::warn!("Evidence Locker export: converting {file}: {}", String::from_utf8_lossy(&o.stderr).lines().last().unwrap_or("ffmpeg failed"));
                        false
                    }
                    Err(e) => {
                        tracing::warn!("Evidence Locker export: converting {file}: {e}");
                        false
                    }
                };
                if ok {
                    prep.web.insert((cid, file), dst.clone());
                    made.push(dst);
                } else {
                    let _ = std::fs::remove_file(&dst);
                    tracing::warn!("Evidence Locker export: {file} could not be converted for web browsers");
                }
                job.done_one();
            }
        }
        made
    };
    if let Some(id) = dl {
        crate::downloads::step(id, "Packing the files into the ZIP");
    }
    job.step("Packing the files into the ZIP");
    prep.stop = Some(Box::new(job.stop_check()));
    let res =
        tokio::task::spawn_blocking(move || crate::cases::export_zip(&cases, &out, &|cam| vis.as_ref().is_none_or(|v| v.iter().any(|x| x == cam)), password.as_deref(), &prep))
            .await;
    for t in &tmp_copies {
        let _ = std::fs::remove_file(t);
    }
    match res {
        Ok(Ok(missing)) => Ok(missing),
        Ok(Err(e)) if crate::jobs::was_cancelled(&e) => Err(CANCELLED.into()),
        Ok(Err(e)) => Err(format!("{e:#}")),
        Err(e) => Err(e.to_string()),
    }
}

/// What a download (System → Downloads) says when its task was cancelled.
const CANCELLED: &str = "Cancelled";

/// An evidence ZIP is made: into the log, with the footage it had to do without (`missing`), if any.
fn evidence_made(name: &str, locked: bool, missing: &[String]) {
    let locked = if locked { " (password protected)" } else { "" };
    match missing {
        [] => tracing::info!("Evidence Locker: exported “{name}”{locked}"),
        [first, rest @ ..] => {
            let more = if rest.is_empty() { String::new() } else { format!(" (and {} more)", rest.len()) };
            tracing::warn!(detail = missing.join("\n"), "Evidence Locker: exported “{name}”{locked}, but footage is missing in it: {first}{more}");
        }
    }
}

/// One case, or all of them, as a ZIP straight to the browser (`GET /api/cases/{id}/export`): the page makes
/// them in the background instead (`POST`, kept in System → Downloads).
async fn cases_zip(m: &Manager, user: &Option<axum::Extension<CurrentUser>>, cases: Vec<crate::cases::Case>, name: String, req: Request) -> Response {
    let tmpdir = m.data_dir.join("tmp");
    let out = tmpdir.join(format!("evidence-{}.zip", Local::now().format("%Y%m%d%H%M%S%3f")));
    let job = crate::jobs::start("export", format!("Evidence Locker: “{name}” as a ZIP"));
    match make_evidence_zip(m.config().server.ffmpeg_path, tmpdir, visible(user), cases, out.clone(), None, true, &job, None).await {
        Ok(missing) => {
            evidence_made(&name, false, &missing);
            let mut req = req;
            // Always a download.
            if let Ok(u) = format!("{}?download=1", req.uri().path()).parse() {
                *req.uri_mut() = u;
            }
            serve_file(out, req, Some(format!("{}.zip", crate::cases::safe_part(&name))), true).await
        }
        Err(e) => {
            let _ = std::fs::remove_file(&out);
            job.fail(&e);
            err(StatusCode::INTERNAL_SERVER_ERROR, &e)
        }
    }
}

async fn cases_export(State(m): App, user: Option<axum::Extension<CurrentUser>>, Path(id): Path<String>, req: Request) -> Response {
    let Some(c) = crate::cases::get(&id) else { return err(StatusCode::NOT_FOUND, "no such case") };
    let name = c.name.clone();
    cases_zip(&m, &user, vec![c], name, req).await
}

async fn cases_export_all(State(m): App, user: Option<axum::Extension<CurrentUser>>, req: Request) -> Response {
    let all = crate::cases::list();
    if all.is_empty() {
        return err(StatusCode::NOT_FOUND, "no cases to export");
    }
    cases_zip(&m, &user, all, "Evidence Locker".into(), req).await
}

/// How the page asks for a ZIP: the password it is locked with (never kept), and whether to make videos a web
/// browser can't play (H.265) playable.
#[derive(Deserialize)]
struct ExportOptions {
    #[serde(default)]
    password: String,
    #[serde(default)]
    playable: bool,
}

/// Make the ZIP in the background (System → Tasks), kept in System → Downloads to download (again) when it's
/// ready. Replies at once with its id in the downloads.
async fn cases_export_start(m: &Manager, user: &Option<axum::Extension<CurrentUser>>, cases: Vec<crate::cases::Case>, name: String, o: ExportOptions) -> Response {
    let password = Some(o.password).filter(|p| !p.is_empty());
    if password.as_ref().is_some_and(|p| p.chars().count() < 6) {
        return err(StatusCode::BAD_REQUEST, "use a password of at least 6 characters");
    }
    let vis = visible(user);
    let mut cameras: Vec<String> = cases.iter().flat_map(|c| c.items.iter().map(|i| i.camera.clone())).filter(|c| vis.as_ref().is_none_or(|v| v.contains(c))).collect();
    cameras.sort();
    cameras.dedup();
    let items: usize = cases.iter().map(|c| c.items.iter().filter(|i| vis.as_ref().is_none_or(|v| v.contains(&i.camera))).count()).sum();
    let title = format!("Evidence: {name} ({items} item{}){}", if items == 1 { "" } else { "s" }, if password.is_some() { ", password protected" } else { "" });
    // A locked ZIP says so in its file name, so it can't be mistaken for an unlocked one of the same case.
    let file = format!("{}{}.zip", crate::cases::safe_part(&name), if password.is_some() { " (password protected)" } else { "" });
    let (id, out) = match crate::downloads::begin("evidence", title, file, cameras, who(user).0) {
        Ok(x) => x,
        Err(e) => return bad(e),
    };
    let (ffmpeg_path, tmpdir) = (m.config().server.ffmpeg_path, m.data_dir.join("tmp"));
    let id2 = id.clone();
    tokio::spawn(async move {
        let job = crate::jobs::start("export", format!("Evidence Locker: “{name}” as a ZIP"));
        job.can_cancel();
        crate::downloads::set_job(&id2, job.id());
        let locked = password.is_some();
        // An item added a moment ago may still be copying into its case (`case_copy`), and the ZIP leaves such
        // items out: wait for them to finish (or fail), then read the cases again.
        let ids: Vec<String> = cases.iter().map(|c| c.id.clone()).collect();
        let mut cases = cases;
        loop {
            let busy = cases.iter().flat_map(|c| &c.items).filter(|i| i.copying).count();
            if busy == 0 || job.cancelled() {
                break;
            }
            job.step(format!("Waiting for {busy} item{} still being copied into the case", if busy == 1 { "" } else { "s" }));
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            cases = ids.iter().filter_map(|id| crate::cases::get(id)).collect();
        }
        let res = if job.cancelled() { Err(CANCELLED.to_string()) } else { make_evidence_zip(ffmpeg_path, tmpdir, vis, cases, out, password, o.playable, &job, Some(&id2)).await };
        match &res {
            Ok(missing) => {
                evidence_made(&name, locked, missing);
                crate::downloads::set_missing(&id2, missing.join("\n"));
            }
            Err(e) if e == CANCELLED => tracing::info!("Evidence Locker: exporting “{name}” was cancelled"),
            Err(e) => tracing::warn!("Evidence Locker: exporting “{name}” failed: {e}"),
        }
        if let Err(e) = &res {
            job.fail(e);
        }
        crate::downloads::finish(&id2, res.map(drop));
    });
    Json(json!({"id": id})).into_response()
}

async fn cases_export_post(State(m): App, user: Option<axum::Extension<CurrentUser>>, Path(id): Path<String>, Json(o): Json<ExportOptions>) -> Response {
    let Some(c) = crate::cases::get(&id) else { return err(StatusCode::NOT_FOUND, "no such case") };
    let name = c.name.clone();
    cases_export_start(&m, &user, vec![c], name, o).await
}

async fn cases_export_all_post(State(m): App, user: Option<axum::Extension<CurrentUser>>, Json(o): Json<ExportOptions>) -> Response {
    let all = crate::cases::list();
    if all.is_empty() {
        return err(StatusCode::NOT_FOUND, "no cases to export");
    }
    cases_export_start(&m, &user, all, "Evidence Locker".into(), o).await
}

/// A file kept in a case (only the case's own files, by name).
async fn cases_file(user: Option<axum::Extension<CurrentUser>>, Path((id, name)): Path<(String, String)>, req: Request) -> Response {
    let Some(case) = crate::cases::get(&id) else {
        return err(StatusCode::NOT_FOUND, "no such case");
    };
    let vis = visible(&user);
    let ok =
        case.items.iter().any(|i| (i.video.as_deref() == Some(name.as_str()) || i.picture.as_deref() == Some(name.as_str())) && vis.as_ref().is_none_or(|v| v.contains(&i.camera)));
    let Some(dir) = crate::cases::case_dir(&id) else {
        return err(StatusCode::NOT_FOUND, "no such case");
    };
    if !ok || !crate::cases::plain_file_name(&name) {
        return err(StatusCode::NOT_FOUND, "no such file in this case");
    }
    let dl = name.clone();
    let download = req.uri().query().is_some_and(|q| q.contains("download"));
    let mut res = serve_file(dir.join(&name), req, Some(dl), false).await;
    // A case's files never change (each has its own name): the browser keeps
    // them, so thumbnails aren't fetched or made again every time.
    if !download && res.status().is_success() {
        res.headers_mut().insert(header::CACHE_CONTROL, header::HeaderValue::from_static("private, max-age=31536000, immutable"));
    }
    res
}

async fn delete_recording(State(m): App, Path((id, name)): Path<(String, String)>) -> Response {
    let c = camera!(m, id);
    // (Listing and deleting take a while on a slow drive: not on a thread that serves the page.)
    let done = tokio::task::spawn_blocking(move || {
        if storage::resolve(&c.dir, &name).is_err() {
            return Err((StatusCode::NOT_FOUND, "recording not found".to_string()));
        }
        // Locked in an Evidence Locker case: not deleted (it says which case).
        if let Some(r) = storage::list(&c.dir).into_iter().find(|r| r.name == name)
            && let Some(case) = crate::cases::locks_time(&c.cfg.id, r.start, r.end)
        {
            return Err((StatusCode::CONFLICT, crate::cases::locked_message(&case)));
        }
        // (A recording that moved to deep storage is deleted from there.)
        let from = if c.dir.join(&name).is_file() { c.dir.clone() } else { storage::archive_of(&c.dir).unwrap_or_else(|| c.dir.clone()) };
        storage::delete_recording(&from, &name).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")))?;
        tracing::info!("[{}] deleted recording {name}", c.cfg.name);
        Ok(())
    })
    .await;
    match done {
        Ok(Ok(())) => StatusCode::NO_CONTENT.into_response(),
        Ok(Err((code, why))) => err(code, why),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

async fn delete_event(State(m): App, Path((id, eid)): Path<(String, String)>) -> Response {
    let c = camera!(m, id);
    let locked = crate::cases::locks_event(&c.cfg.id, &eid).or_else(|| c.events.get(&eid).and_then(|e| crate::cases::locks_time(&c.cfg.id, e.start, e.end)));
    if let Some(case) = locked {
        return err(StatusCode::CONFLICT, crate::cases::locked_message(&case));
    }
    if c.events.delete(&eid) { StatusCode::NO_CONTENT.into_response() } else { err(StatusCode::NOT_FOUND, "event not found") }
}

/// Look for faces and number plates in one alert again (the alert's
/// "Look for faces again"), e.g. a person was seen but no face found.
async fn event_look_again(State(m): App, Path((id, eid)): Path<(String, String)>) -> Response {
    let c = camera!(m, id);
    let cfg = m.config();
    if !(cfg.ai.faces || cfg.ai.plates) {
        return err(StatusCode::BAD_REQUEST, "Faces & plates are off (Settings → People & vehicles)");
    }
    let Some(e) = c.events.get(&eid) else { return err(StatusCode::NOT_FOUND, "event not found") };
    if !e.identified {
        return Json(json!({ "ok": true, "message": "Already being looked at" })).into_response();
    }
    crate::identify::forget_identity(&c.events, e);
    Json(json!({ "ok": true, "message": "Looking for faces and plates again — the alert updates in a minute or so" })).into_response()
}

/// An alert's "Back up" button: its clip and picture to the backup destination now.
async fn event_backup(State(m): App, Path((id, eid)): Path<(String, String)>) -> Response {
    let c = camera!(m, id);
    if c.events.get(&eid).is_none() {
        return err(StatusCode::NOT_FOUND, "event not found");
    }
    let Some(cam) = m.config().cameras.iter().find(|x| x.id == id).cloned() else { return err(StatusCode::NOT_FOUND, "camera not found") };
    match crate::backup::start(m.clone(), cam, eid) {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => bad(e),
    }
}

/// How the alert's ☁ backup is going (the page asks a few times a second
/// while it runs), or whether the alert is already in the backup.
async fn event_backup_state(State(m): App, Path((id, eid)): Path<(String, String)>) -> Response {
    let c = camera!(m, id);
    if c.events.get(&eid).is_none() {
        return err(StatusCode::NOT_FOUND, "event not found");
    }
    if let Some(b) = crate::backup::state_of(&id, &eid) {
        return Json(b).into_response();
    }
    let cfg = m.config();
    let dir = cfg.cameras.iter().find(|x| x.id == id).map(|cam| cfg.camera_dir(cam));
    let backed_up = dir.zip(crate::cloud::place(&cfg.cloud)).is_some_and(|(d, place)| crate::backup::has_alert(&crate::backup::there(&d, &place), &eid));
    Json(json!({"state": if backed_up { "done" } else { "none" }})).into_response()
}

/// Content-Disposition for a download: a plain-ASCII name for old browsers
/// and the exact (UTF-8) name for the rest.
fn attachment(name: &str) -> String {
    let ascii: String = name.chars().map(|c| if c.is_ascii_graphic() || c == ' ' { if c == '"' { '\'' } else { c } } else { '_' }).collect();
    let enc: String = name.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
    format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{enc}")
}

/// A name without characters Windows doesn't allow in file names.
fn file_safe(s: &str) -> String {
    let t: String = s.chars().map(|c| if r#"<>:"/\|?*"#.contains(c) || c.is_control() { '-' } else { c }).collect();
    let t = t.trim().trim_end_matches('.').to_string();
    if t.is_empty() { "camera".into() } else { t }
}

/// What a downloaded file is called: the camera's name and the time of the
/// footage, e.g. "Front Door 2026-11-12 09-01-40.mp4" (the file's own name
/// when the time isn't known).
fn download_name(camera: &str, when: Option<DateTime<Local>>, file: &str) -> String {
    let ext = std::path::Path::new(file).extension().and_then(|e| e.to_str()).unwrap_or("mp4");
    match when {
        Some(t) => format!("{} {}.{ext}", file_safe(camera), t.format("%Y-%m-%d %H-%M-%S")),
        None => file.to_string(),
    }
}

/// Serve a file with range support. It is sent as a download when `name` is
/// given and either `force` is set or the URL has `?download`.
async fn serve_file(path: PathBuf, req: Request, name: Option<String>, force: bool) -> Response {
    let download = force || req.uri().query().is_some_and(|q| q.contains("download"));
    // Video: through the block reader built for slow storage (see vstore).
    if path.extension().is_some_and(|e| e == "mp4") {
        return serve_video(path, req, name.filter(|_| download)).await;
    }
    // (It never fails: what goes wrong is in its answer.)
    let Ok(res) = ServeFile::new(path).oneshot(req).await;
    let mut res = res.map(Body::new);
    // (Video is cached by the browser as usual: its players read the
    // file through that cache, and without it every switch between
    // them and every jump downloaded the file again.)
    if let Some(name) = name.filter(|_| download)
        && let Ok(v) = HeaderValue::from_str(&attachment(&name))
    {
        res.headers_mut().insert(header::CONTENT_DISPOSITION, v);
    }
    res
}

async fn serve_recording(State(m): App, Path((id, name)): Path<(String, String)>, req: Request) -> Response {
    let c = camera!(m, id);
    match storage::resolve(&c.dir, &name) {
        Ok(p) => {
            let dl = download_name(&c.cfg.name, storage::parse_start(&name), &name);
            serve_file(p, req, Some(dl), false).await
        }
        Err(e) => err(StatusCode::NOT_FOUND, e),
    }
}

async fn serve_timeline_file(State(m): App, Path((id, name)): Path<(String, String)>, req: Request) -> Response {
    let c = camera!(m, id);
    match storage::resolve(&storage::timeline_dir(&c.dir), &name) {
        Ok(p) => {
            let dl = download_name(&c.cfg.name, storage::parse_start(&name), &name);
            serve_file(p, req, Some(dl), false).await
        }
        Err(e) => err(StatusCode::NOT_FOUND, e),
    }
}

/// When the video of an alert begins, by its file's name.
fn alert_file_time(c: &crate::manager::CameraRuntime, name: &str) -> Option<DateTime<Local>> {
    let id = name.split('.').next().unwrap_or(name).trim_end_matches("-hd");
    c.events.get(id).map(|e| e.clip_start.unwrap_or(e.start))
}

async fn serve_event_file(State(m): App, Path((id, name)): Path<(String, String)>, req: Request) -> Response {
    let c = camera!(m, id);
    match storage::resolve(c.events.dir(), &name) {
        Ok(p) => {
            // The alert's file: named after the camera and the alert's time
            // (looked up only for a download: pictures are asked for by the
            // hundred).
            let [download, plain] = ["download", "plain"].map(|what| req.uri().query().is_some_and(|q| q.contains(what)));
            let dl = download.then(|| {
                let when = alert_file_time(&c, &name);
                (download_name(&c.cfg.name, when, &name), when)
            });
            // (An alert's video that is downloaded: with the display in it, if that is wanted. "plain": not this time.)
            if let Some((called, Some(when))) = &dl
                && name.ends_with(".mp4")
                && let cfg = m.config()
                && cfg.display.osd_videos
                && !plain
                && let Some(secs) = ffmpeg::duration(&cfg.server.ffmpeg_path, &p).await
                && let Some(made) = with_display(&cfg, &c, &[(p.clone(), 0.0, secs)], vec![*when], &m.data_dir).await
            {
                return serve_file(made, req, Some(called.clone()), true).await;
            }
            serve_file(p, req, dl.map(|d| d.0), false).await
        }
        Err(e) => err(StatusCode::NOT_FOUND, e),
    }
}

#[derive(Deserialize)]
struct PlayQuery {
    #[serde(default)]
    t: f64,
    /// Data saver: small, low-bitrate stream for slow or metered connections.
    #[serde(default)]
    lite: bool,
    /// The picture plays as it is (H.264): only the sound is made AAC —
    /// for recordings whose sound the browser can't play (light work).
    #[serde(default)]
    copy: bool,
}

/// Play a recording converted to H.264 on the fly, for browsers that cannot
/// play the camera's own format (usually H.265). Starts at `t` seconds; the
/// player asks again with a new `t` when seeking.
async fn play_converted(State(m): App, Path((id, kind, name)): Path<(String, String, String)>, Query(q): Query<PlayQuery>) -> Response {
    let c = camera!(m, id);
    let src = match media_path(&c, &kind, &name) {
        Ok(p) => p,
        Err(e) => return err(StatusCode::NOT_FOUND, e),
    };
    // Each one is a video encoder running: a few at a time, so no one
    // (or a stuck page asking again and again) can tie up the computer.
    let Ok(permit) = CONVERSIONS.clone().try_acquire_owned() else {
        return err(StatusCode::SERVICE_UNAVAILABLE, "too many videos are being converted right now — try again in a moment");
    };
    let cfg = m.config();
    let hw = &cfg.hardware;
    let gpu = hw.uses_gpu() && !crate::load::gpu_too_busy("video conversion");
    // The graphics card first (when used); if it can't start (a virtual
    // machine without one passed through, a busy or missing driver), the
    // processor. Nothing comes out at all: the reason is shown and logged —
    // the page used to get an empty video and say "No recorded footage".
    let mut tries = vec![gpu];
    if gpu {
        tries.push(false);
    }
    let mut why = String::new();
    for gpu in tries {
        let mut cmd = converter(&cfg.server.ffmpeg_path, hw, gpu, &src, &q);
        cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).kill_on_drop(true);
        let (mut child, said) = match crate::ran::start(&mut cmd, &format!("[{}] converting for a browser", c.cfg.name)) {
            Ok(c) => c,
            Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
        };
        said.listen(child.stderr.take());
        let mut r = tokio_util::io::ReaderStream::new(child.stdout.take().unwrap());
        use futures_util::StreamExt;
        // (Starting a graphics card's encoder can take several seconds.)
        let first = tokio::time::timeout(std::time::Duration::from_secs(40), r.next()).await;
        match first {
            Ok(Some(Ok(chunk))) => {
                // The ffmpeg process lives as long as the response body (browser disconnect ends it).
                let head = futures_util::stream::once(async move { Ok::<_, std::io::Error>(chunk) });
                let rest = futures_util::stream::unfold((r, child, permit, said), |(mut r, mut c, p, said)| async move {
                    let next = r.next().await;
                    if next.is_none() {
                        said.over(&mut c).await;
                    }
                    next.map(|x| (x, (r, c, p, said)))
                });
                return Response::builder().header(header::CONTENT_TYPE, "video/mp4").header(header::CACHE_CONTROL, "no-store").body(Body::from_stream(head.chain(rest))).unwrap();
            }
            _ => {
                why = said.over(&mut child).await.unwrap_or_else(|| "ffmpeg made no video".to_string());
                tracing::warn!("[{}] converting {name} for the browser{}: {why}", c.cfg.name, if gpu { " on the graphics card" } else { "" });
            }
        }
    }
    err(StatusCode::INTERNAL_SERVER_ERROR, format!("this recording couldn't be converted for this browser: {why}"))
}

/// The ffmpeg command that converts a recording for the browser from `t`
/// seconds (see `play_converted`).
fn converter(ffmpeg: &str, hw: &crate::config::HardwareConfig, gpu: bool, src: &std::path::Path, q: &PlayQuery) -> tokio::process::Command {
    let encoder = if gpu { hw.resolved_encoder() } else { "libx264" };
    let mut out = ffmpeg::encoder_args(encoder, false);
    if encoder == "libx264" {
        // Speed matters more than size here.
        if let Some(i) = out.iter().position(|a| a == "veryfast") {
            out[i] = "superfast".into();
        }
    }
    let mut cmd = crate::load::cmd(ffmpeg);
    cmd.args(["-hide_banner", "-loglevel", "error"]);
    if q.copy && !q.lite {
        // Only the sound changes: picture copied as it is.
        cmd.args(["-ss", &format!("{:.3}", q.t.max(0.0)), "-i"]).arg(src).args(["-map", "0:v:0", "-map", "0:a:0?", "-c:v", "copy", "-c:a", "aac", "-b:a", "64k"]).args([
            "-f",
            "mp4",
            "-movflags",
            "frag_keyframe+empty_moov+default_base_moof",
            "pipe:1",
        ]);
    } else {
        if gpu {
            cmd.args(ffmpeg::decode_args(hw, false));
        }
        cmd.args(["-ss", &format!("{:.3}", q.t.max(0.0)), "-i"])
            .arg(src)
            .args(["-map", "0:v:0", "-map", "0:a:0?", "-vf", if q.lite { "fps='min(15,source_fps)',scale='min(854,iw)':-2" } else { "scale='min(1920,iw)':-2" }])
            .args(out)
            // Data saver: about 0.7 Mbit/s instead of several (later options win).
            .args(if q.lite { vec!["-b:v", "600k", "-maxrate", "700k", "-bufsize", "1400k", "-c:a", "aac", "-b:a", "48k", "-ac", "1"] } else { vec!["-c:a", "aac", "-b:a", "96k"] })
            .args(["-f", "mp4", "-movflags", "frag_keyframe+empty_moov+default_base_moof", "pipe:1"]);
    }
    cmd
}

/// Videos being converted for the browser at once.
static CONVERSIONS: std::sync::LazyLock<Arc<tokio::sync::Semaphore>> = std::sync::LazyLock::new(|| Arc::new(tokio::sync::Semaphore::new(6)));

#[derive(Deserialize)]
struct TimelapseQuery {
    camera: String,
    from: DateTime<crate::clock::FixedOffset>,
    to: DateTime<crate::clock::FixedOffset>,
    /// Pictures per second in the video (how fast it goes).
    #[serde(default)]
    fps: Option<u32>,
    /// "video": frames taken from the recorded video (the sub-stream, or
    /// the main stream where there's no sub-stream recording) instead of
    /// the time-lapse pictures; "hd": from the full-quality (main stream)
    /// recording only.
    #[serde(default)]
    source: String,
    /// From the video: one frame every this many seconds.
    #[serde(default)]
    every: Option<u32>,
}

/// Recorded footage for a time-lapse made from the video: (file, from
/// seconds into it, for seconds), in order, no stretch twice. The
/// sub-stream where it was recorded, otherwise the main stream; `hd`: the
/// main stream only.
fn timelapse_footage(segs: Vec<library::Segment>, dir: &std::path::Path, from: DateTime<Local>, to: DateTime<Local>, hd: bool) -> Vec<(PathBuf, f64, f64)> {
    let rec = |s: &library::Segment| s.kind != "clip";
    let mut segs: Vec<_> = if hd {
        // The camera's own 24/7 recording (judged by its picture size; a
        // low-resolution camera's is all there is).
        let own = |s: &library::Segment| s.kind == "recording";
        let any_main = segs.iter().any(|s| own(s) && s.stream == "main");
        segs.into_iter().filter(|s| own(s) && (!any_main || s.stream == "main")).collect()
    } else {
        let stream = if segs.iter().any(|s| rec(s) && s.stream == "sub") { "sub" } else { "main" };
        segs.into_iter().filter(|s| rec(s) && s.stream == stream).collect()
    };
    segs.sort_by_key(|s| s.start);
    let mut out = Vec::new();
    let mut cursor = from;
    for s in segs {
        let (a, b) = (s.start.max(cursor), s.end.min(to));
        if (b - a).num_milliseconds() < 1000 {
            continue;
        }
        out.push((library::segment_path(dir, &s), (a - s.start).num_milliseconds() as f64 / 1000.0, (b - a).num_milliseconds() as f64 / 1000.0));
        cursor = b;
    }
    out
}

/// A time-lapse video (MP4) of any stretch of time, made from the
/// time-lapse pictures already kept (a whole day takes seconds), or from
/// frames of the recorded video (`source=video`: sharper and at any
/// spacing, but the footage is read through, so it takes longer).
async fn timelapse_export(State(m): App, user: Option<axum::Extension<CurrentUser>>, Query(q): Query<TimelapseQuery>) -> Response {
    if let Some(denied) = camera_denied(&user, &q.camera) {
        return denied;
    }
    let c = camera!(m, q.camera);
    let (from, to) = (q.from.with_timezone(&Local), q.to.with_timezone(&Local));
    if to <= from || (to - from).num_days() > 31 {
        return err(StatusCode::BAD_REQUEST, "choose up to 31 days");
    }
    let hd = q.source == "hd";
    let from_video = q.source == "video" || hd;
    let every = q.every.unwrap_or(10).clamp(1, 3600);
    let (pics, footage) = if from_video {
        let (m2, id, dir) = (m.clone(), c.cfg.id.clone(), c.dir.clone());
        let footage = tokio::task::spawn_blocking(move || {
            let segs = library::timeline(&m2, std::slice::from_ref(&id), from, to).into_iter().flat_map(|x| x.segments).collect();
            timelapse_footage(segs, &dir, from, to, hd)
        })
        .await
        .unwrap_or_default();
        if footage.is_empty() {
            return err(StatusCode::NOT_FOUND, if hd { "no full-quality (HD) 24/7 recording for that time" } else { "no recorded video for that time" });
        }
        (Vec::new(), footage)
    } else {
        let pics = crate::picturelog::between(&c.dir, from.timestamp_millis(), to.timestamp_millis());
        if pics.len() < 2 {
            return err(StatusCode::NOT_FOUND, "no time-lapse pictures for that time (time-lapse previews are kept as the camera records)");
        }
        (pics, Vec::new())
    };
    let fps = q.fps.unwrap_or(30).clamp(1, 120);
    let Ok(_permit) = CONVERSIONS.clone().try_acquire_owned() else {
        return err(StatusCode::SERVICE_UNAVAILABLE, "too many videos are being made right now — try again in a moment");
    };
    let ffmpeg_path = m.config().server.ffmpeg_path.clone();
    let mut cmd = crate::load::cmd(&ffmpeg_path);
    cmd.args(["-hide_banner", "-loglevel", "error", "-f", "image2pipe", "-framerate", &fps.to_string(), "-c:v", "mjpeg", "-i", "pipe:0"])
        // Even sizes for H.264; the pictures may differ in size over time.
        .args(["-vf", "scale=trunc(iw/2)*2:trunc(ih/2)*2,format=yuv420p", "-c:v", "libx264", "-preset", "veryfast", "-crf", "23"])
        .args(["-f", "mp4", "-movflags", "frag_keyframe+empty_moov+default_base_moof", "pipe:1"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let (mut child, said) = match crate::ran::start(&mut cmd, &format!("[{}] time-lapse", c.cfg.name)) {
        Ok(c) => c,
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    };
    said.listen(child.stderr.take());
    let mut stdin = child.stdin.take().unwrap();
    let of = c.cfg.name.clone();
    let ffmpeg2 = ffmpeg_path.clone();
    // Shown in System → Tasks while it's being made (the download itself
    // is in the browser): one step per picture, or per recorded file.
    let what = if hd {
        "HD video"
    } else if from_video {
        "recorded video"
    } else {
        "pictures"
    };
    let job = crate::jobs::start("export", format!("Time-lapse — {} ({what})", c.cfg.name));
    job.can_cancel().total(if from_video { footage.len() } else { pics.len() } as u64);
    let stopped = job.stop_check();
    let width = if hd { 1920 } else { 1280 };
    tokio::spawn(async move {
        use tokio::io::AsyncWriteExt;
        let n_pics = pics.len();
        for (i, p) in pics.into_iter().enumerate() {
            if let Ok(b) = tokio::fs::read(&p).await
                && stdin.write_all(&b).await.is_err()
            {
                job.fail("the download was stopped");
                return;
            }
            if i % 50 == 0 || i + 1 == n_pics {
                job.setter()(i as u64 + 1);
            }
        }
        let n_files = footage.len();
        // From the video: each file in turn gives one picture every
        // `every` seconds (a damaged file is skipped, not the end).
        for (i, (file, at, len)) in footage.into_iter().enumerate() {
            job.step(format!("file {} of {n_files}", i + 1));
            let mut x = crate::load::cmd(&ffmpeg2);
            x.args(["-hide_banner", "-loglevel", "error"]);
            // Spaced out: only the key frames are decoded (a camera sends
            // one every 1–4 s), much faster than every frame.
            if every >= 4 {
                x.args(["-skip_frame", "nokey"]);
            }
            x.args(["-ss", &format!("{at:.3}"), "-i"])
                .arg(&file)
                .args(["-t", &format!("{len:.3}"), "-map", "0:v:0", "-an"])
                .args(["-vf", &format!("fps=1/{every},scale='min({width},iw)':-2"), "-f", "image2pipe", "-c:v", "mjpeg", "-q:v", "3", "pipe:1"])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .kill_on_drop(true);
            let Ok((mut ch, said)) = crate::ran::start(&mut x, &format!("[{of}] time-lapse, reading a recording")) else { break };
            said.listen(ch.stderr.take());
            let mut out = ch.stdout.take().unwrap();
            if tokio::io::copy(&mut out, &mut stdin).await.is_err() {
                job.fail("the download was stopped");
                return;
            }
            said.over(&mut ch).await;
            job.done_one();
        }
        let _ = stdin.shutdown().await;
    });
    let stdout = child.stdout.take().unwrap();
    // Cancelled in Tasks: the download ends as failed (not as a shorter video that looks complete) and
    // ffmpeg is stopped (dropped with the stream's state).
    let stream = futures_util::stream::unfold(Some((tokio_util::io::ReaderStream::new(stdout), child, said, _permit, stopped)), |st| async move {
        use futures_util::StreamExt;
        let (mut r, mut c, said, p, stop) = st?;
        let next = tokio::select! {
            x = r.next() => Some(x),
            _ = crate::jobs::until_stopped(&stop) => None,
        };
        match next {
            Some(Some(x)) => Some((x, Some((r, c, said, p, stop)))),
            Some(None) => {
                said.over(&mut c).await;
                None
            }
            None => Some((Err(std::io::Error::other("cancelled")), None)),
        }
    });
    let name = format!(
        "{} time-lapse{} {} to {}.mp4",
        file_safe(&c.cfg.name),
        if hd {
            " (HD)"
        } else if from_video {
            " (video)"
        } else {
            ""
        },
        from.format("%Y-%m-%d %H-%M"),
        to.format("%Y-%m-%d %H-%M")
    );
    let mut res = Response::builder().header(header::CONTENT_TYPE, "video/mp4").header(header::CACHE_CONTROL, "no-store").body(Body::from_stream(stream)).unwrap();
    if let Ok(v) = HeaderValue::from_str(&attachment(&name)) {
        res.headers_mut().insert(header::CONTENT_DISPOSITION, v);
    }
    res
}

/// Resolve "rec"/"clip" + name to a file of the camera.
fn media_path(c: &crate::manager::CameraRuntime, kind: &str, name: &str) -> anyhow::Result<PathBuf> {
    match kind {
        "clip" => storage::resolve(c.events.dir(), name),
        "tl" => storage::resolve(&storage::timeline_dir(&c.dir), name),
        _ => storage::resolve(&c.dir, name),
    }
}

/// Only a couple of preview jobs at a time.
static THUMB_JOBS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(3);

fn fresh(cache: &std::path::Path, src: &std::path::Path) -> bool {
    let (Ok(c), Ok(s)) = (std::fs::metadata(cache), std::fs::metadata(src)) else {
        return false;
    };
    match (c.modified(), s.modified()) {
        // A file still being written changes; refresh its preview every minute.
        (Ok(ct), Ok(st)) => ct + Duration::from_secs(60) >= st,
        _ => false,
    }
}

async fn recording_thumb(State(m): App, Path((id, name)): Path<(String, String)>, req: Request) -> Response {
    let c = camera!(m, id);
    let Ok(src) = storage::resolve(&c.dir, &name) else {
        return err(StatusCode::NOT_FOUND, "not found");
    };
    let cache = c.dir.join(".thumbs").join(format!("{name}.jpg"));
    if !fresh(&cache, &src) {
        let _p = THUMB_JOBS.acquire().await;
        if !fresh(&cache, &src) {
            let _ = std::fs::create_dir_all(c.dir.join(".thumbs"));
            if let Err(e) = ffmpeg::thumbnail(&m.config().server.ffmpeg_path, &src, &cache).await {
                return err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}"));
            }
        }
    }
    serve_file(cache, req, None, false).await
}

// ---------- updates ----------

async fn update_status() -> Response {
    Json(crate::update::status()).into_response()
}

async fn update_check(State(m): App) -> Response {
    match crate::update::check(&crate::update::repo(&m.config().update)).await {
        Ok(s) => Json(s).into_response(),
        Err(e) => bad(e),
    }
}

/// Download and install the newest version, then restart (in the
/// background; the page follows along with /api/update).
/// With `{"tag": "v1.0.30"}`: that version instead (older or newer, from
/// "Other versions"), with the same checks.
async fn update_install(State(m): App, body: Option<Json<serde_json::Value>>) -> Response {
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
    Json(json!({"ok": true})).into_response()
}

/// The releases on GitHub with their dates, to install another version.
async fn update_releases(State(m): App) -> Response {
    match crate::update::releases(&crate::update::repo(&m.config().update)).await {
        Ok(r) => Json(json!({"releases": r, "current": crate::update::VERSION})).into_response(),
        Err(e) => bad(e),
    }
}

// ---------- notifications ----------

/// Send a test notification (with the newest alert picture, if any), using
/// the settings in the request (so they can be tried before saving).
async fn notify_test(State(m): App, Json(mut n): Json<crate::config::NotifyConfig>) -> Response {
    let saved = m.config().notify;
    if n.token.is_empty() && !n.forget_token {
        n.token = saved.token;
    }
    if n.email.password.is_empty() {
        n.email.password = saved.email.password;
    }
    let newest =
        m.cameras().into_iter().filter_map(|c| c.events.all().into_iter().filter(|e| e.thumb.is_some()).max_by_key(|e| e.start).map(|e| (c, e))).max_by_key(|(_, e)| e.start);
    let picture = newest.as_ref().and_then(|(c, e)| std::fs::read(c.events.dir().join(e.thumb.as_ref()?)).ok());
    let msg = crate::notify::Message {
        title: format!("{}: test notification", m.config().server.name),
        body: if picture.is_some() { "Notifications work. This is the newest alert picture.".into() } else { "Notifications work.".into() },
        tags: "white_check_mark",
        priority: 3,
        click: (!n.link.trim().is_empty()).then(|| n.link.trim().to_string()),
        picture,
        actions: None,
        clip: None,
    };
    match crate::notify::send_now(&n, msg).await {
        Ok(()) => Json(json!({"ok": true, "message": "Sent — check your phone"})).into_response(),
        Err(e) => bad(e),
    }
}

#[derive(Deserialize)]
struct TestKindQuery {
    kind: String,
}

/// Settings → Notifications → Test for one kind, with the page's (maybe unsaved) choices.
async fn notify_test_kind(State(m): App, Query(q): Query<TestKindQuery>, Json(mut n): Json<crate::config::NotifyConfig>) -> Response {
    let saved = m.config().notify;
    if n.token.is_empty() && !n.forget_token {
        n.token = saved.token;
    }
    if n.email.password.is_empty() {
        n.email.password = saved.email.password;
    }
    match crate::notify::test_kind(&m, &n, &q.kind).await {
        Ok(msg) => Json(json!({"ok": true, "message": msg})).into_response(),
        Err(e) => bad(e),
    }
}

/// Send the daily digest now (for the last 24 hours), with the saved settings.
async fn notify_digest_test(State(m): App) -> Response {
    match crate::digest::send(&m, Local::now()).await {
        Ok(n) => Json(json!({"ok": true, "message": format!("Sent: {} in the last 24 hours", if n == 1 { "1 alert".to_string() } else { format!("{n} alerts") })})).into_response(),
        Err(e) => bad(e),
    }
}

async fn notify_status() -> Response {
    Json(crate::notify::STATUS.locked().clone()).into_response()
}

// ---------- System → Tasks ----------

/// Settings → Tasks → "What runs where": every part that can use the
/// graphics card, and where it runs now (and why, when it's the processor).
async fn where_work_runs(State(m): App) -> Response {
    let cfg = m.config();
    let hw = &cfg.hardware;
    let gpu_dec = hw.hwaccel != "none";
    let no_dec = if hw.auto { "no GPU video decoder worked on this computer (checked at start-up)" } else { "GPU video decoding is off in Settings → GPU acceleration" };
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
            "balance": hw.balance,
            "moved_to_cpu": crate::load::moved_to_cpu(),
        },
        "cameras": cams,
    }))
    .into_response()
}

async fn jobs_list(State(m): App, user: Option<axum::Extension<CurrentUser>>) -> Response {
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

#[derive(Deserialize)]
struct PauseReq {
    /// "ai", "previews", "cloud", "maintenance", or "all".
    kind: String,
    paused: bool,
}

/// Pause a kind of background work to lighten the load, until resumed.
/// Tasks → Cancel (administrators): the task stops where it is and removes what it left half made.
async fn jobs_cancel(user: Option<axum::Extension<CurrentUser>>, Path(id): Path<u64>) -> Response {
    let title = crate::jobs::list().into_iter().find(|j| j.id == id).map(|j| j.title).unwrap_or_default();
    match crate::jobs::cancel(id) {
        Ok(()) => {
            tracing::info!("task “{title}” cancelled{}", if who(&user).0.is_empty() { String::new() } else { format!(" by {}", who(&user).0) });
            Json(json!({"cancelling": true})).into_response()
        }
        Err(why) => err(StatusCode::CONFLICT, why),
    }
}

async fn jobs_pause(Json(r): Json<PauseReq>) -> Response {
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

/// Look for faces and number plates in the alerts of the last `days` again,
/// e.g. after teaching GAZE new people.
async fn reidentify(State(m): App, Json(r): Json<RefreshPictures>) -> Response {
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
async fn rebuild_previews(State(m): App) -> Response {
    if !crate::picturelog::enabled() {
        return err(StatusCode::BAD_REQUEST, "time-lapse previews are switched off");
    }
    let mut removed = 0;
    for c in m.cameras() {
        for dir in [c.dir.clone(), crate::storage::timeline_dir(&c.dir), c.events.dir().to_path_buf()] {
            let t = dir.join(".thumbs");
            if t.is_dir() && std::fs::remove_dir_all(&t).is_ok() {
                removed += 1;
            }
        }
    }
    tracing::info!("previews cleared ({removed} folder(s)); making them again");
    for c in m.cameras() {
        let _ = std::fs::remove_dir_all(crate::scrub::dir(&c.dir));
    }
    crate::scrub::forget();
    crate::scrub::rebuild_now();
    Json(json!({"ok": true, "message": "Previews cleared — being made again, newest first (see Tasks)"})).into_response()
}

/// Delete all saved footage (for testing): every recording, timeline copy,
/// alert with its clip and pictures, and the cached previews, for every
/// camera; footage in deep storage; and everything made from it or kept beside
/// it (time-lapse, long-term time-lapse, heat maps, AI boxes, floor-plan walks,
/// summaries, the record of learned states' changes, the parcel log).
/// Settings, cameras, known people and vehicles, taught states (with their
/// examples) and Evidence Locker cases stay. The file each camera is writing
/// right now is left alone (it's still open).
async fn delete_all_footage(State(m): App) -> Response {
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
        let local_from: std::collections::HashMap<String, crate::clock::DateTime<crate::clock::Local>> =
            m.cameras().iter().filter_map(|c| Some((c.cfg.id.clone(), crate::storage::list(&c.dir).last()?.start))).collect();
        for c in m.cameras() {
            let _ = std::fs::remove_dir_all(crate::talkmix::talk_dir(&c.dir));
            // Files of locked footage stay: recordings covering a locked
            // time, and the pictures and clips of locked alerts.
            let mut keep: std::collections::HashSet<std::path::PathBuf> = Default::default();
            for dir in [c.dir.clone(), crate::storage::timeline_dir(&c.dir)] {
                for r in crate::storage::list(&dir) {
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
            for dir in [c.dir.clone(), crate::storage::timeline_dir(&c.dir), c.events.dir().to_path_buf()] {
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
                    let size = e.metadata().map(|m| m.len()).unwrap_or(0);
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
            let mut recs = crate::storage::list_fresh(&dest);
            crate::storage::trim_ends(&mut recs);
            if let (Some(newest), Some(from)) = (recs.first_mut(), local_from.get(&c.cfg.id)) {
                newest.end = newest.end.min(*from).max(newest.start);
            }
            for r in recs {
                if crate::cases::locks_time(&c.cfg.id, r.start, r.end).is_some() {
                    kept_here = true;
                    continue;
                }
                bytes += r.size;
                if crate::storage::delete_recording(&dest, &r.name).is_ok() {
                    files += 1;
                    deep += 1;
                }
            }
            crate::storage::flush_pending_thumbs();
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
        crate::storage::forget_index();
        // Everything made from the footage: the time-lapse pictures for scrubbing, the long-term time-lapse,
        // heat maps, AI boxes, floor-plan walks, daily summaries and the caches of what was indexed. Settings, cameras, people,
        // taught states and Evidence Locker cases stay.
        let mut data = 0usize;
        // (Every camera in the settings, also ones that are switched off, and folders of removed cameras.)
        let mut dirs: Vec<std::path::PathBuf> = cfg.cameras.iter().map(|c| cfg.camera_dir(c)).collect();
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
        // The record of each learned state's changes (◆ on the timelines) and the parcel log: the states, their
        // examples and the parcel settings stay. What an Evidence Locker case holds stays here too.
        let tomorrow = crate::clock::Local::now() + crate::clock::Duration::days(1);
        let changes = m.states.tidy_history(|_| Some(tomorrow));
        for c in &cfg.cameras {
            let id = c.id.clone();
            crate::detect::tidy_parcel_history(&cfg.camera_dir(c), Some(tomorrow), |e| {
                crate::cases::locks_event(&id, &e.event).is_some() || crate::cases::locks_time(&id, e.at, e.at).is_some()
            });
        }
        crate::storage::flush_pending_thumbs();
        // What is remembered of the folders goes too: the page's next look must not get the deleted files back.
        crate::storage::forget_lists();
        crate::storage::forget_index();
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

#[derive(Deserialize)]
struct RefreshPictures {
    #[serde(default = "seven")]
    days: i64,
}
fn seven() -> i64 {
    7
}

/// Alert pictures again, from the full-quality recordings.
async fn refresh_alert_pictures(State(m): App, Json(r): Json<RefreshPictures>) -> Response {
    tokio::spawn(crate::identify::refresh_pictures(m.clone(), r.days.clamp(1, 90)));
    Json(json!({"ok": true, "message": "Making sharper alert pictures from the recordings (see Tasks)"})).into_response()
}

/// What's new in the running version: its section of the changelog
/// (built into GAZE), shown once after an update.
async fn whats_new() -> Response {
    const LOG: &str = include_str!("../CHANGELOG.md");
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

// ---------- scrub previews (scrub.rs) ----------

#[derive(Deserialize)]
struct ScrubQuery {
    from: i64,
    to: i64,
}

/// Which hours of a camera have time-lapse pictures, and which slots of them.
async fn scrub_hours(State(m): App, Path(id): Path<String>, Query(q): Query<ScrubQuery>) -> Response {
    if !crate::picturelog::enabled() {
        return Json(json!({ "cols": crate::scrub::COLS, "per_page": crate::scrub::PER_PAGE, "hours": [] })).into_response();
    }
    let c = camera!(m, id);
    let out = tokio::task::spawn_blocking(move || crate::scrub::describe(&c.cfg.id, &c.dir, q.from, q.to)).await.unwrap_or_default();
    Json(out).into_response()
}

/// The zoomed-out level: `<block>-<version>.json` says what the day's overview page holds (building it the first
/// time), `<block>-<version>.jpg` is the page itself.
async fn scrub_overview(State(m): App, Path((id, name)): Path<(String, String)>, req: Request) -> Response {
    let c = camera!(m, id);
    let Some(file) = crate::scrub::overview_file(&c.dir, &name) else { return err(StatusCode::NOT_FOUND, "no such page") };
    let mut res = if name.ends_with(".json") {
        let stem = name.trim_end_matches(".json").to_string();
        let (block, v) = match stem.split_once('-').and_then(|(a, b)| Some((a.parse::<i64>().ok()?, b.parse::<u64>().ok()?))) {
            Some(x) => x,
            None => return err(StatusCode::BAD_REQUEST, "bad name"),
        };
        let (cid, dir) = (c.cfg.id.clone(), c.dir.clone());
        drop(c);
        match tokio::task::spawn_blocking(move || crate::scrub::overview(&cid, &dir, block, v)).await {
            Ok(Ok(Some(o))) => Json(o).into_response(),
            Ok(Ok(None)) => return err(StatusCode::NOT_FOUND, "no pictures"),
            Ok(Err(e)) => return bad(e),
            Err(e) => return bad(anyhow::anyhow!("{e}")),
        }
    } else {
        if !file.is_file() {
            return err(StatusCode::NOT_FOUND, "no such page");
        }
        serve_file(file, req, None, false).await
    };
    if name.ends_with(".jpg") {
        res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("max-age=31536000, immutable"));
    }
    res
}

/// One page of pictures (its address carries the page's version, so it is cached for good).
async fn scrub_page(State(m): App, Path((id, h, n)): Path<(String, i64, u32)>, req: Request) -> Response {
    let c = camera!(m, id);
    let file = crate::scrub::page_path(&c.dir, h, n);
    if h % crate::scrub::HOUR_MS != 0 || !file.is_file() {
        return err(StatusCode::NOT_FOUND, "no such page");
    }
    let mut res = serve_file(file, req, None, false).await;
    res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("max-age=31536000, immutable"));
    res
}

// ---------- live ----------

fn multipart_part(frame: &[u8]) -> Bytes {
    let head = format!("--frame\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\r\n", frame.len());
    let mut part = Vec::with_capacity(head.len() + frame.len() + 2);
    part.extend_from_slice(head.as_bytes());
    part.extend_from_slice(frame);
    part.extend_from_slice(b"\r\n");
    part.into()
}

fn mjpeg_response(stream: impl futures_util::Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static) -> Response {
    Response::builder()
        .header(header::CONTENT_TYPE, "multipart/x-mixed-replace; boundary=frame")
        .header(header::CACHE_CONTROL, "no-cache, no-store")
        .body(Body::from_stream(stream))
        .unwrap()
}

#[derive(Deserialize)]
struct QualityQuery {
    #[serde(default = "sub")]
    q: Quality,
    /// At most this many pictures a second (a camera's private link).
    #[serde(default)]
    fps: Option<f32>,
}
fn sub() -> Quality {
    Quality::Sub
}

async fn live_mjpeg(State(m): App, Path(id): Path<String>, Query(q): Query<QualityQuery>) -> Response {
    let c = camera!(m, id);
    let live = c.live(q.q);
    let mut rx = live.subscribe();
    drop(c);
    let every = q.fps.filter(|f| *f > 0.0).map(|f| Duration::from_secs_f32(1.0 / f.clamp(0.2, crate::live::BOOST_MAX as f32)));
    // Smoother than the live view runs at: make the stream that fast while this link is open.
    let boost = q.fps.filter(|f| *f >= 1.0).map(|f| live.boost(f.round() as u32));
    drop(live);
    let (tx, mut out) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(2);
    tokio::spawn(async move {
        let _boost = boost;
        let mut last: Option<Instant> = None;
        while rx.changed().await.is_ok() {
            let Some((_, frame)) = rx.borrow_and_update().clone() else {
                continue;
            };
            if let (Some(e), Some(l)) = (every, last)
                && l.elapsed() < e
            {
                continue;
            }
            last = Some(Instant::now());
            if tx.send(Ok(multipart_part(&frame))).await.is_err() {
                break;
            }
        }
    });
    mjpeg_response(futures_util::stream::poll_fn(move |cx| out.poll_recv(cx)))
}

/// What to tell the user when a camera sends no sound.
const NO_SOUND: &str = "The camera isn't sending sound. In the camera's own settings, turn on audio for this stream (on Hikvision: Video/Audio → Video → Stream Type \"Video&Audio\", for both the main and sub-stream), then try again.";

fn no_sound(relay: &crate::relay::Relay) -> String {
    relay.no_sound().map_or_else(|| NO_SOUND.into(), |why| crate::notify::cap(&why))
}

/// The camera's sound, live, as an MP3 stream for an <audio> element (the
/// live picture comes as JPEGs, which carry no sound). Taken from the shared
/// camera connection, which already carries the audio; ends when the page
/// stops listening.
async fn live_audio(State(m): App, Path(id): Path<String>) -> Response {
    let c = camera!(m, id);
    let ffmpeg = m.config().server.ffmpeg_path;
    // The main stream, unless only the sub-stream is known to carry sound.
    let has = |a: Option<String>| a.is_some_and(|a| !a.is_empty());
    let relay = if c.relay_main.audio().as_deref() == Some("") && has(c.relay_sub.audio()) { c.relay_sub.clone() } else { c.relay_main.clone() };
    if relay.audio().as_deref() == Some("") && !has(c.relay_sub.audio()) && c.relay_sub.audio().is_some() {
        return err(StatusCode::NOT_FOUND, no_sound(&relay));
    }
    let rx = relay.subscribe_now();
    let mut cmd = crate::load::cmd(&ffmpeg);
    cmd.args(["-hide_banner", "-loglevel", "error"])
        .args(crate::relay::pipe_input_args_low_delay())
        .args(["-vn", "-map", "0:a:0", "-c:a", "libmp3lame", "-b:a", "64k", "-ac", "1", "-ar", "22050", "-reservoir", "0"])
        .args(["-flush_packets", "1", "-f", "mp3", "pipe:1"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let (mut child, said) = match crate::ran::start(&mut cmd, &format!("[{}] live sound", c.cfg.name)) {
        Ok(c) => c,
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    };
    said.listen(child.stderr.take());
    let stop = tokio_util::sync::CancellationToken::new();
    crate::relay::feed(rx, child.stdin.take().unwrap(), stop.clone(), &said);
    let mut stdout = child.stdout.take().unwrap();
    use tokio::io::AsyncReadExt;
    // Wait for the first sound before answering, so a camera without sound
    // gets a message the page can show instead of an empty file.
    let mut buf = vec![0u8; 4096];
    let first = tokio::time::timeout(std::time::Duration::from_secs(15), stdout.read(&mut buf)).await;
    let n = match first {
        Ok(Ok(n)) if n > 0 => n,
        other => {
            stop.cancel();
            said.over(&mut child).await;
            let e = said.text();
            let audio = relay.audio();
            let msg = if audio.as_deref() == Some("") || e.contains("matches no streams") {
                no_sound(&relay)
            } else if other.is_err() {
                "The camera didn't send any sound within 15 seconds.".to_string()
            } else if let Some(l) = e.lines().rev().find(|l| !l.trim().is_empty()) {
                format!("ffmpeg could not convert the camera's sound ({}): {}", audio.unwrap_or_default(), l.trim())
            } else {
                "The camera's stream isn't available right now.".to_string()
            };
            tracing::warn!("[{}] live sound: {msg}", c.cfg.name);
            return err(StatusCode::NOT_FOUND, msg);
        }
    };
    let (tx, mut out) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(8);
    let _ = tx.try_send(Ok(Bytes::copy_from_slice(&buf[..n])));
    tokio::spawn(async move {
        loop {
            tokio::select! {
                n = stdout.read(&mut buf) => match n {
                    Ok(0) | Err(_) => {
                        said.over(&mut child).await;
                        break;
                    }
                    Ok(n) => if tx.send(Ok(Bytes::copy_from_slice(&buf[..n]))).await.is_err() { break },
                },
                _ = tx.closed() => break,
            }
        }
        stop.cancel();
        let _ = child.kill().await;
    });
    (
        [(header::CONTENT_TYPE, "audio/mpeg"), (header::CACHE_CONTROL, "no-cache, no-store")],
        axum::body::Body::from_stream(futures_util::stream::poll_fn(move |cx| out.poll_recv(cx))),
    )
        .into_response()
}

async fn live_frame(State(m): App, Path(id): Path<String>, Query(q): Query<QualityQuery>) -> Response {
    let c = camera!(m, id);
    match c.live(q.q).frame().await {
        Ok(jpg) => ([(header::CONTENT_TYPE, "image/jpeg"), (header::CACHE_CONTROL, "no-cache, no-store")], jpg).into_response(),
        Err(e) => err(StatusCode::SERVICE_UNAVAILABLE, format!("{e:#}")),
    }
}

// ---------- long-term time-lapse (longlapse.rs) ----------

/// The entry an id names, when the account may see its camera.
#[allow(clippy::result_large_err)]
fn longlapse_entry(m: &Manager, user: &Option<axum::Extension<CurrentUser>>, id: &str) -> Result<crate::config::LongLapse, Response> {
    let e = m.config().longlapse.into_iter().find(|e| e.id == id).ok_or_else(|| err(StatusCode::NOT_FOUND, "no such time-lapse"))?;
    match camera_denied(user, &e.camera) {
        Some(r) => Err(r),
        None => Ok(e),
    }
}

async fn longlapse_list(State(m): App, user: Option<axum::Extension<CurrentUser>>) -> Response {
    let vis = visible(&user);
    let out: Vec<_> = m
        .config()
        .longlapse
        .into_iter()
        .filter(|e| vis.as_ref().is_none_or(|v| v.contains(&e.camera)))
        .map(|e| {
            let pics = crate::longlapse::pictures(&m.data_dir, &e.id);
            let st = crate::longlapse::state(&e.id);
            json!({
                "entry": e,
                "pictures": pics,
                "videos": crate::longlapse::videos(&m.data_dir, &e.id),
                "making": crate::longlapse::making(&e.id),
                "last_ok": st.last_ok,
                "error": st.error,
            })
        })
        .collect();
    Json(out).into_response()
}

async fn longlapse_capture(State(m): App, user: Option<axum::Extension<CurrentUser>>, Path(id): Path<String>) -> Response {
    let e = match longlapse_entry(&m, &user, &id) {
        Ok(e) => e,
        Err(r) => return r,
    };
    match crate::longlapse::capture(&m, &e).await {
        Ok(_) => Json(json!({ "ok": true })).into_response(),
        Err(e) => err(StatusCode::BAD_GATEWAY, format!("{e:#}")),
    }
}

#[derive(Deserialize)]
struct LongLapseVideoReq {
    #[serde(default = "ll_fps")]
    fps: u32,
    #[serde(default)]
    from: Option<crate::clock::NaiveDate>,
    #[serde(default)]
    to: Option<crate::clock::NaiveDate>,
}
fn ll_fps() -> u32 {
    10
}

/// Makes the video in the background (it can take minutes), as a task (System → Tasks, with Cancel) and as a
/// download (System → Downloads): the page downloads it when it's ready (`id`: the download), and the
/// entry's list of videos shows it too.
async fn longlapse_video(State(m): App, user: Option<axum::Extension<CurrentUser>>, Path(id): Path<String>, Json(r): Json<LongLapseVideoReq>) -> Response {
    let e = match longlapse_entry(&m, &user, &id) {
        Ok(e) => e,
        Err(r) => return r,
    };
    if crate::longlapse::making(&e.id).is_some() {
        return err(StatusCode::CONFLICT, "a video of this time-lapse is already being made");
    }
    let opts = crate::longlapse::VideoOpts { fps: r.fps, from: r.from, to: r.to };
    let pics = crate::longlapse::pictures_for(&m.data_dir, &e.id, &opts);
    if pics.len() < 2 {
        return err(
            StatusCode::BAD_REQUEST,
            if r.from.is_some() || r.to.is_some() {
                format!("a video needs at least two pictures; there {} in that period", if pics.len() == 1 { "is 1".to_string() } else { format!("are {}", pics.len()) })
            } else {
                "a video needs at least two pictures: wait for a second day, or take one now".to_string()
            },
        );
    }
    let cam_name = m.config().cameras.iter().find(|c| c.id == e.camera).map(|c| c.name.clone()).unwrap_or_else(|| e.camera.clone());
    let (first, last) = (pics[0].date, pics[pics.len() - 1].date);
    let title = format!("Long-term time-lapse: {cam_name}, {} to {} ({} pictures, {} a second)", first.format("%d %b %Y"), last.format("%d %b %Y"), pics.len(), r.fps.clamp(1, 60));
    let name = format!("{} long-term time-lapse {} to {}.mp4", file_safe(&cam_name), first.format("%Y-%m-%d"), last.format("%Y-%m-%d"));
    let (dl, dl_path) = match crate::downloads::begin("timelapse", title, name, vec![e.camera.clone()], who(&user).0) {
        Ok(x) => x,
        Err(e) => return bad(e),
    };
    crate::downloads::progress(&dl, 0.0, pics.len() as f64);
    let (mgr, dl2) = (m.clone(), dl.clone());
    tokio::spawn(async move {
        let res = match crate::longlapse::make_video(&mgr, &e.id, opts, Some(&dl2)).await {
            // Kept in Downloads as well: the same file (linked: it takes no more room), or else a copy.
            Ok(out) => {
                std::fs::hard_link(&out, &dl_path).or_else(|_| std::fs::copy(&out, &dl_path).map(|_| ())).map_err(|x| format!("made, but couldn't be kept in Downloads: {x}"))
            }
            Err(err) if crate::jobs::was_cancelled(&err) => Err(CANCELLED.to_string()),
            Err(err) => {
                tracing::warn!("long-term time-lapse video: {err:#}");
                crate::longlapse::note_error(&e.id, format!("{err:#}"));
                Err(format!("{err:#}"))
            }
        };
        crate::downloads::finish(&dl2, res);
    });
    (StatusCode::ACCEPTED, Json(json!({ "ok": true, "id": dl }))).into_response()
}

/// A file of an entry (`sub` is "" or "videos"), only if the name is one of ours.
fn longlapse_path(m: &Manager, id: &str, sub: &str, name: &str) -> Option<PathBuf> {
    let ok = if sub.is_empty() { crate::longlapse::date_of(name).is_some() } else { crate::longlapse::is_video_name(name) };
    if !ok {
        return None;
    }
    let mut d = crate::longlapse::dir(&m.data_dir, id)?;
    if !sub.is_empty() {
        d.push(sub);
    }
    Some(d.join(name))
}

async fn longlapse_pic(State(m): App, user: Option<axum::Extension<CurrentUser>>, Path((id, name)): Path<(String, String)>, req: Request) -> Response {
    if let Err(r) = longlapse_entry(&m, &user, &id) {
        return r;
    }
    match longlapse_path(&m, &id, "", &name).filter(|p| p.is_file()) {
        Some(p) => serve_file(p, req, Some(format!("{id}-{name}")), false).await,
        None => err(StatusCode::NOT_FOUND, "no such picture"),
    }
}

async fn longlapse_thumb(State(m): App, user: Option<axum::Extension<CurrentUser>>, Path((id, name)): Path<(String, String)>, req: Request) -> Response {
    if let Err(r) = longlapse_entry(&m, &user, &id) {
        return r;
    }
    let Some(full) = longlapse_path(&m, &id, "", &name).filter(|p| p.is_file()) else { return err(StatusCode::NOT_FOUND, "no such picture") };
    let dir = full.parent().map(std::path::Path::to_path_buf).unwrap_or_default();
    match tokio::task::spawn_blocking(move || crate::longlapse::thumbnail(&dir, &name)).await {
        Ok(Ok(p)) => serve_file(p, req, None, false).await,
        Ok(Err(e)) => err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

async fn longlapse_video_file(State(m): App, user: Option<axum::Extension<CurrentUser>>, Path((id, name)): Path<(String, String)>, req: Request) -> Response {
    if let Err(r) = longlapse_entry(&m, &user, &id) {
        return r;
    }
    match longlapse_path(&m, &id, "videos", &name).filter(|p| p.is_file()) {
        Some(p) => serve_file(p, req, Some(format!("{id}-{name}")), false).await,
        None => err(StatusCode::NOT_FOUND, "no such video"),
    }
}

async fn longlapse_delete_pic(State(m): App, user: Option<axum::Extension<CurrentUser>>, Path((id, name)): Path<(String, String)>) -> Response {
    if let Err(r) = longlapse_entry(&m, &user, &id) {
        return r;
    }
    match longlapse_path(&m, &id, "", &name) {
        Some(p) => {
            let _ = std::fs::remove_file(p.parent().unwrap_or(&p).join("thumbs").join(&name));
            match std::fs::remove_file(&p) {
                Ok(_) => Json(json!({ "ok": true })).into_response(),
                Err(e) => err(StatusCode::NOT_FOUND, e),
            }
        }
        None => err(StatusCode::NOT_FOUND, "no such picture"),
    }
}

async fn longlapse_delete_video(State(m): App, user: Option<axum::Extension<CurrentUser>>, Path((id, name)): Path<(String, String)>) -> Response {
    if let Err(r) = longlapse_entry(&m, &user, &id) {
        return r;
    }
    match longlapse_path(&m, &id, "videos", &name) {
        Some(p) => match std::fs::remove_file(&p) {
            Ok(_) => Json(json!({ "ok": true })).into_response(),
            Err(e) => err(StatusCode::NOT_FOUND, e),
        },
        None => err(StatusCode::NOT_FOUND, "no such video"),
    }
}

/// A picture from the camera now: HD by default; `?q=sub` takes it from the
/// sub-stream, which is far lighter (camera picker thumbnails).
async fn snapshot(State(m): App, Path(id): Path<String>, Query(q): Query<HashMap<String, String>>) -> Response {
    let c = camera!(m, id);
    let live = if q.get("q").map(String::as_str) == Some("sub") { &c.live_sub } else { &c.live_main };
    match live.snapshot().await {
        Ok(jpg) => {
            let name = attachment(&download_name(&c.cfg.name, Some(Local::now()), "snapshot.jpg"));
            let mut res = ([(header::CONTENT_TYPE, "image/jpeg"), (header::CACHE_CONTROL, "no-cache")], jpg).into_response();
            if let Ok(v) = HeaderValue::from_str(&name) {
                res.headers_mut().insert(header::CONTENT_DISPOSITION, v);
            }
            res
        }
        Err(e) => err(StatusCode::BAD_GATEWAY, format!("{e:#}")),
    }
}

/// All live video goes over one WebSocket: the browser says which cameras it
/// wants at which quality and frame rate; the server pushes JPEG frames.
/// Binary message layout: [quality: 0 sub / 1 main][id length][id][JPEG].
async fn live_ws(State(m): App, user: Option<axum::Extension<CurrentUser>>, access: axum::Extension<Access>, Query(dq): Query<DeviceQuery>, ws: WebSocketUpgrade) -> Response {
    let vis = visible(&user);
    ws.on_upgrade(move |socket| live_socket(socket, m, vis, user, access.0, dq.device))
}

/// Send a made-up alert to a webhook, to try it.
async fn webhook_test(State(m): App, Json(h): Json<crate::config::Webhook>) -> Response {
    let cam = m.config().cameras.first().map(|c| (c.id.clone(), c.name.clone())).unwrap_or_default();
    let body = json!({"event": "test", "id": "test", "camera": cam.0, "camera_name": cam.1, "start": Local::now(), "end": Local::now(),
        "labels": [{"label": "person", "score": 0.9}], "what": "person", "notes": ["A test from GAZE"], "plates": [], "faces": [], "mode": m.config().modes.current});
    match crate::hooks::send(&h, &body).await {
        Ok(()) => Json(json!({"ok": true, "message": "Sent — the address accepted it"})).into_response(),
        Err(e) => bad(e),
    }
}

#[derive(Deserialize)]
struct SnoozeLink {
    c: String,
    m: i64,
    e: i64,
    s: String,
}

/// A snooze button in a notification: signed, so it works without signing in.
async fn snooze_link(State(m): App, Query(q): Query<SnoozeLink>) -> Response {
    if !crate::notify::snooze_ok(&m.data_dir, &q.c, q.m, q.e, &q.s) || m.camera(&q.c).is_none() {
        return err(StatusCode::FORBIDDEN, "this snooze link isn't valid (or is more than 2 days old)");
    }
    crate::notify::snooze(&q.c, q.m);
    let name = m.camera(&q.c).map(|c| c.cfg.name.clone()).unwrap_or_default();
    tracing::info!("[{name}] notifications snoozed for {} min (from a notification)", q.m);
    Html(format!("<!doctype html><meta name=viewport content=\"width=device-width\"><body style=\"font:16px system-ui;background:#0f1218;color:#e6e9f0;text-align:center;padding:40px\"><h2>🔕 {} snoozed</h2><p>No notifications from this camera until {}. It still records and keeps alerts.</p>",
        html_escape(&name), crate::notify::snoozed_until(&q.c).map(|t| t.format("%H:%M on %a %-d %b").to_string()).unwrap_or_default())).into_response()
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

#[derive(Deserialize)]
struct SnoozeReq {
    /// 0 = notify again now; -1 = until tomorrow morning.
    minutes: i64,
}

async fn snooze_camera(State(m): App, Path(id): Path<String>, Json(r): Json<SnoozeReq>) -> Response {
    let c = camera!(m, id);
    let minutes = if r.minutes < 0 { crate::notify::until_morning() } else { r.minutes.min(7 * 24 * 60) };
    crate::notify::snooze(&c.cfg.id, minutes);
    Json(json!({"ok": true, "until": crate::notify::snoozed_until(&c.cfg.id)})).into_response()
}

/// Safe mode: the settings file as it is, to fix it on the page.
async fn safe_config_get(State(m): App) -> Response {
    let text = std::fs::read_to_string(&m.cfg_path).unwrap_or_default();
    Json(json!({ "text": text, "problem": Config::safe_mode(), "path": m.cfg_path.display().to_string() })).into_response()
}

#[derive(Deserialize)]
struct SafeText {
    text: String,
}

/// Save a corrected settings file (only if GAZE can read it) and restart.
async fn safe_config_save(State(m): App, Json(r): Json<SafeText>) -> Response {
    if let Err(e) = Config::from_toml(&r.text) {
        return err(StatusCode::BAD_REQUEST, format!("still not right: {e:#}"));
    }
    let _ = std::fs::copy(&m.cfg_path, m.cfg_path.with_extension("toml.broken"));
    if let Err(e) = crate::sync::write_atomic(&m.cfg_path, r.text.as_bytes()) {
        return err(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    tracing::info!("settings file fixed from the web page; restarting");
    restart_soon();
    Json(json!({ "ok": true, "message": "Saved — GAZE is restarting with the fixed settings" })).into_response()
}

/// Put back the settings from the last time GAZE started fine, and restart.
async fn safe_config_restore(State(m): App) -> Response {
    let good = m.cfg_path.with_extension("toml.good");
    let Ok(text) = std::fs::read_to_string(&good) else {
        return err(StatusCode::NOT_FOUND, "there's no last good copy");
    };
    if let Err(e) = Config::from_toml(&text) {
        return err(StatusCode::BAD_REQUEST, format!("the last good copy can't be read either: {e:#}"));
    }
    let _ = std::fs::copy(&m.cfg_path, m.cfg_path.with_extension("toml.broken"));
    if let Err(e) = crate::sync::write_atomic(&m.cfg_path, text.as_bytes()) {
        return err(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    tracing::info!("settings restored from the last good copy; restarting");
    restart_soon();
    Json(json!({ "ok": true, "message": "Restored — GAZE is restarting" })).into_response()
}

fn restart_soon() {
    tokio::spawn(async {
        tokio::time::sleep(Duration::from_millis(800)).await;
        if !crate::update::restart_now() {
            tracing::warn!("restart GAZE to use the fixed settings");
        }
    });
}

#[derive(Deserialize)]
struct ModeReq {
    mode: String,
}

/// Switch Home / Away / Night.
async fn set_mode(State(m): App, user: Option<axum::Extension<CurrentUser>>, Json(r): Json<ModeReq>) -> Response {
    match m.set_mode(&r.mode).await {
        Ok(()) => {
            let who = user.map(|u| u.0.0.username.clone()).unwrap_or_default();
            tracing::info!("mode: {} ({})", r.mode, if who.is_empty() { "API" } else { &who });
            Json(json!({ "ok": true, "mode": r.mode })).into_response()
        }
        Err(e) => bad(e),
    }
}

async fn put_modes(State(m): App, Json(c): Json<crate::config::ModesConfig>) -> Response {
    match m.update_modes(c).await {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => bad(e),
    }
}

/// Who is home (Settings → Modes): each phone and when it last answered.
async fn presence_get(State(m): App) -> Response {
    Json(crate::presence::status(&m)).into_response()
}

#[derive(Deserialize)]
struct PresenceReq {
    /// "home" / "not_home" (also on / off, true / false…).
    state: String,
    /// Who says so (shown in the log), e.g. "phone shortcut".
    #[serde(default)]
    source: String,
}

/// Something (Home Assistant, a phone shortcut…) says whether anyone is
/// home: Home / Away switch as `presence.rs` says. Admin accounts and API
/// tokens only (it changes the mode).
async fn presence_post(State(m): App, Json(r): Json<PresenceReq>) -> Response {
    let Some(home) = crate::presence::parse(&r.state) else {
        return err(StatusCode::BAD_REQUEST, "state: \"home\" or \"not_home\"");
    };
    let src: String = r.source.chars().filter(|c| !c.is_control()).take(40).collect();
    crate::presence::report(&m, if src.trim().is_empty() { "the API" } else { src.trim() }, home).await;
    Json(json!({ "ok": true, "mode": m.config().modes.current })).into_response()
}

/// "More things to watch for": your own model's classes first, if you use one.
fn ai_more(m: &Manager) -> Vec<String> {
    let mut v: Vec<String> = crate::ai::more_objects().into_iter().map(String::from).collect();
    if !crate::config::BUILTIN_MODELS.contains(&m.config().ai.builtin_model.as_str()) {
        for l in m.ai.get().labels().into_iter().rev() {
            if !v.contains(&l) {
                v.insert(0, l);
            }
        }
    }
    v
}

/// The other GAZE servers and their cameras. Only for accounts that see
/// every camera here (the others' cameras aren't sorted by account).
async fn remotes_list(State(m): App, user: Option<axum::Extension<CurrentUser>>) -> Response {
    if visible(&user).is_some() {
        return Json(json!([])).into_response();
    }
    let cfg = m.config();
    let imported = crate::remote::imported(&cfg);
    // All servers are asked at once: one that is off no longer holds up the rest.
    let answers = futures_util::future::join_all(cfg.remotes.iter().map(crate::remote::cameras)).await;
    let out: Vec<_> = cfg
        .remotes
        .iter()
        .zip(answers)
        .enumerate()
        .map(|(i, (r, mut v))| {
            // Cameras brought in are this server's own now (not shown twice).
            if let Some(a) = v["cameras"].as_array_mut() {
                a.retain(|c| c["id"].as_str().is_none_or(|id| !imported.iter().any(|x| x.server.url == r.url && x.remote_id == id)));
            }
            v["i"] = json!(i);
            v["name"] = json!(r.name);
            v["url"] = json!(r.url);
            v
        })
        .collect();
    Json(out).into_response()
}

async fn remote_frame(State(m): App, user: Option<axum::Extension<CurrentUser>>, Path((i, cam)): Path<(usize, String)>) -> Response {
    if visible(&user).is_some() {
        return err(StatusCode::FORBIDDEN, "your account can't see other servers' cameras");
    }
    let Some(r) = m.config().remotes.get(i).cloned() else {
        return err(StatusCode::NOT_FOUND, "no such server");
    };
    match crate::remote::frame(&r, &cam).await {
        Ok(b) => ([(header::CONTENT_TYPE, "image/jpeg"), (header::CACHE_CONTROL, "no-store")], b).into_response(),
        Err(e) => err(StatusCode::BAD_GATEWAY, format!("{e:#}")),
    }
}

/// A camera of another GAZE, moving (view only): its picture stream, passed on.
async fn remote_mjpeg(State(m): App, user: Option<axum::Extension<CurrentUser>>, Path((i, cam)): Path<(usize, String)>) -> Response {
    if visible(&user).is_some() {
        return err(StatusCode::FORBIDDEN, "your account can't see other servers' cameras");
    }
    let Some(r) = m.config().remotes.get(i).cloned() else {
        return err(StatusCode::NOT_FOUND, "no such server");
    };
    match crate::remote::mjpeg(&r, &cam).await {
        Ok(mut resp) => {
            let ct = resp.headers().get(header::CONTENT_TYPE).cloned();
            // Passed on piece by piece.
            let (tx, mut rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(4);
            tokio::spawn(async move {
                while let Ok(Some(chunk)) = resp.chunk().await {
                    if tx.send(Ok(chunk)).await.is_err() {
                        break;
                    }
                }
            });
            let mut out = Body::from_stream(futures_util::stream::poll_fn(move |cx| rx.poll_recv(cx))).into_response();
            if let Some(ct) = ct {
                out.headers_mut().insert(header::CONTENT_TYPE, ct);
            }
            out.headers_mut().insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-store"));
            out
        }
        Err(e) => err(StatusCode::BAD_GATEWAY, format!("{e:#}")),
    }
}

#[derive(Deserialize)]
struct RemoteCheck {
    url: String,
    #[serde(default)]
    token: String,
    #[serde(default)]
    trust_own_cert: bool,
    /// Which saved server (to use its saved token when none is typed).
    #[serde(default)]
    index: Option<usize>,
}

/// Settings → other GAZE servers → Check: the cameras it offers.
async fn remotes_check(State(m): App, Json(q): Json<RemoteCheck>) -> Response {
    let mut token = q.token.trim().to_string();
    if token.is_empty()
        && let Some(r) = q.index.and_then(|i| m.config().remotes.get(i).cloned())
    {
        token = r.token;
    }
    let r = crate::config::RemoteServer { name: String::new(), url: q.url, token, trust_own_cert: q.trust_own_cert, ..Default::default() };
    let mut v = crate::remote::cameras_fresh(&r).await;
    // Which of them are brought in here already.
    let here = crate::remote::address(&r);
    let cfg = m.config();
    v["imported"] = json!(
        cfg.cameras
            .iter()
            .filter_map(|c| c.remote.as_ref().filter(|s| s.server.trim().trim_end_matches('/') == here).map(|s| json!({"camera": s.camera, "id": c.id, "name": c.name})))
            .collect::<Vec<_>>()
    );
    Json(v).into_response()
}

#[derive(Deserialize)]
struct RemoteRecord {
    /// Which saved server.
    index: usize,
    camera: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    has_sub: bool,
    /// Its footage stays on that server (read from there: timeline,
    /// alerts, time-lapse); otherwise it's recorded here too.
    #[serde(default)]
    footage_there: bool,
}

/// "Record here": one of another GAZE's cameras becomes a camera of this
/// one (recorded, with alerts and AI here), reached through that GAZE.
async fn remotes_record(State(m): App, Json(q): Json<RemoteRecord>) -> Response {
    let Some(r) = m.config().remotes.get(q.index).cloned() else {
        return err(StatusCode::NOT_FOUND, "save the server first");
    };
    if !crate::storage::valid_component(&q.camera) {
        return err(StatusCode::BAD_REQUEST, "bad camera id");
    }
    let base = r.url.trim().trim_end_matches('/');
    let (tls, hostport) = match base.split_once("://") {
        Some(("https", h)) => (true, h),
        Some((_, h)) => (false, h),
        None => (false, base),
    };
    let enc_token: String = r.token.trim().bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
    // Its stream through that GAZE, with the server's token.
    let cam_url = |stream: &str| format!("{}://gaze:{enc_token}@{hostport}/{}?q={stream}", if tls { "gazes" } else { "gaze" }, q.camera);
    let name = if q.name.trim().is_empty() { format!("{} – {}", r.name, q.camera) } else { q.name.trim().to_string() };
    let cam = CameraConfig {
        // (Two servers may be called the same, or have cameras with one name.)
        name: m.config().free_camera_name(&name),
        url: cam_url("main"),
        live_url: if q.has_sub { cam_url("sub") } else { String::new() },
        record_mode: if q.footage_there { crate::config::RecordMode::Off } else { Default::default() },
        remote: q.footage_there.then(|| crate::config::RemoteSource { server: crate::remote::address(&r), camera: q.camera.clone() }),
        ..Default::default()
    };
    if q.footage_there && crate::remote::imported(&m.config()).iter().any(|i| i.server.url == r.url && i.remote_id == q.camera) {
        return err(StatusCode::CONFLICT, "that camera is already brought in");
    }
    match m.add_camera(cam).await {
        Ok(c) => (StatusCode::CREATED, Json(json!({"ok": true, "id": c.id, "name": c.name}))).into_response(),
        Err(e) => bad(e),
    }
}

/// The secure address: on or not, and with which certificate.
async fn https_status(State(m): App) -> Response {
    let s = crate::tls::status();
    Json(json!({ "status": s, "port": m.config().server.https_port, "cert": m.config().server.https_cert })).into_response()
}

/// Get a trusted certificate from Tailscale and use it (after a restart).
async fn https_tailscale(State(m): App) -> Response {
    match crate::tls::from_tailscale(&m.data_dir).await {
        Ok((cert, key, name)) => {
            let sv = m.config().server;
            let up = SettingsUpdate {
                server: Some(crate::manager::ServerUpdate {
                    name: sv.name,
                    listen: sv.listen,
                    ffmpeg_path: sv.ffmpeg_path,
                    https_port: None,
                    https_cert: Some(cert),
                    https_key: Some(key),
                }),
                ..Default::default()
            };
            match m.update_settings(up).await {
                Ok(_) => Json(json!({ "ok": true, "name": name, "message": format!("Certificate for {name} saved. Restart GAZE to use it, then open https://{name}:{}/", m.config().server.https_port) })).into_response(),
                Err(e) => bad(e),
            }
        }
        Err(e) => bad(e),
    }
}

#[derive(Deserialize)]
struct LiveVideoQuery {
    #[serde(default)]
    q: Option<Quality>,
}

/// A camera's video as one endless fragmented MP4 over plain HTTP (the
/// camera's own video, not converted): for another GAZE that records this
/// camera as one of its own (its address: gaze://…).
async fn live_stream_mp4(
    State(m): App,
    Path(id): Path<String>,
    Query(lq): Query<LiveVideoQuery>,
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<std::net::SocketAddr>,
    headers: axum::http::HeaderMap,
    user: Option<axum::Extension<CurrentUser>>,
) -> Response {
    let c = camera!(m, id);
    let what = format!("[{}] video for another GAZE ({})", c.cfg.name, client_ip(addr, &headers));
    let main = !matches!(lq.q, Some(Quality::Sub)) || !c.cfg.has_sub();
    let relay = if main { c.relay_main.clone() } else { c.relay_sub.clone() };
    // Without the camera there is no film to begin: the other GAZE is told so. (It waits 15 s for an answer, and asks
    // again by itself.)
    let Ok(Some(_connected)) = tokio::time::timeout(Duration::from_secs(10), relay.video()).await else {
        let s = relay.status();
        let admin = user.is_none_or(|u| u.0.0.role == crate::users::Role::Admin);
        let why = s.hint.filter(|_| admin).or(s.error);
        return err(StatusCode::SERVICE_UNAVAILABLE, why.map_or("the camera sends no video just now".into(), |w| format!("the camera is offline ({w})")));
    };
    let ffmpeg_path = m.config().server.ffmpeg_path.clone();
    let mut cmd = crate::load::cmd(&ffmpeg_path);
    cmd.args(["-hide_banner", "-loglevel", "error", "-fflags", "+genpts"])
        .args(relay.input_args())
        .args(ffmpeg::FOR_ANOTHER_GAZE)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let Ok((mut child, said)) = crate::ran::start(&mut cmd, &what) else {
        return err(StatusCode::INTERNAL_SERVER_ERROR, "ffmpeg");
    };
    said.listen(child.stderr.take());
    let stop = tokio_util::sync::CancellationToken::new();
    // (That one records it: all it can get.)
    let feed = crate::relay::feed_all(Bytes::new(), relay.subscribe(), child.stdin.take().unwrap(), stop.clone(), &said);
    let out = child.stdout.take().unwrap();
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(8);
    tokio::spawn(async move {
        let mut child = child;
        let _feed = feed;
        let _stop = stop.drop_guard();
        let mut out = out;
        let mut buf = vec![0u8; 128 * 1024];
        use tokio::io::AsyncReadExt;
        loop {
            match out.read(&mut buf).await {
                Ok(0) | Err(_) => {
                    if let Some(why) = said.over(&mut child).await {
                        tracing::warn!(detail = said.report(), "{what}: {why}");
                    }
                    break;
                }
                Ok(n) => {
                    if tx.send(Ok(Bytes::copy_from_slice(&buf[..n]))).await.is_err() {
                        break;
                    }
                }
            }
        }
    });
    (
        [(header::CONTENT_TYPE, "video/mp4"), (header::CACHE_CONTROL, "no-store")],
        Body::from_stream({
            let mut rx = rx;
            futures_util::stream::poll_fn(move |cx| rx.poll_recv(cx))
        }),
    )
        .into_response()
}

/// Live view as real video: the camera's own stream, repackaged (not
/// re-encoded) into small MP4 fragments the browser plays with Media Source
/// Extensions. Smooth at the camera's full frame rate, decoded by the
/// viewer's own graphics hardware, and almost no work for this computer.
/// The first message is the MP4 header; the browser reads the codec from
/// it. A text message {"error": ..} means: use the picture stream instead.
async fn live_video_ws(
    State(m): App,
    Path(id): Path<String>,
    Query(lq): Query<LiveVideoQuery>,
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<std::net::SocketAddr>,
    headers: axum::http::HeaderMap,
    access: axum::Extension<Access>,
    ws: WebSocketUpgrade,
) -> Response {
    let c = camera!(m, id);
    let from = client_ip(addr, &headers);
    let main = !matches!(lq.q, Some(Quality::Sub)) || !c.cfg.has_sub();
    let mux = if main { c.mux_main.clone() } else { c.mux_sub.clone() };
    let rotated = c.cfg.rotate % 360 != 0 || !c.cfg.privacy.is_empty() || c.cfg.dewarp.enabled;
    ws.on_upgrade(move |mut socket| async move {
        // Rotation and privacy areas are applied while decoding: those
        // cameras keep the picture stream.
        if rotated {
            let _ = socket.send(Message::Text(json!({"error": "rotated"}).to_string().into())).await;
            return;
        }
        // One repackaging of the camera's video, shared by every viewer
        // (see livemux.rs): this browser joins it.
        let mut video = mux.subscribe();
        let mut ended = std::pin::pin!(access.0.ended());
        loop {
            // (What still waits for it is no live video any more: it starts anew at once.)
            if let Some(how) = video.too_slow() {
                tracing::info!(
                    detail = how,
                    "[{}] live video for {from}: {} (unless this computer is busy, it is that device or the way to it)",
                    c.cfg.name,
                    crate::relay::TOO_SLOW
                );
                break;
            }
            tokio::select! {
                _ = &mut ended => break,
                piece = video.recv() => {
                    let Some(piece) = piece else { break };
                    if socket.send(Message::Binary(piece)).await.is_err() {
                        break;
                    }
                }
                msg = socket.recv() => {
                    match msg {
                        Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                        _ => {}
                    }
                }
            }
        }
    })
}

#[derive(Deserialize)]
struct OverviewQuery {
    /// Only cameras with something going on.
    #[serde(default)]
    active: bool,
    #[serde(default)]
    w: Option<u32>,
    #[serde(default)]
    fps: Option<f32>,
}

fn overview_size(q: &OverviewQuery) -> (u32, u32) {
    let w = q.w.unwrap_or(1280).clamp(320, 3840) & !1;
    (w, (w * 9 / 16) & !1)
}

/// Every camera in one picture.
async fn overview_jpg(State(m): App, user: Option<axum::Extension<CurrentUser>>, Query(q): Query<OverviewQuery>) -> Response {
    let vis = visible(&user);
    let (w, h) = overview_size(&q);
    let m2 = m.clone();
    match tokio::task::spawn_blocking(move || crate::overview::picture(&m2, vis.as_deref(), q.active, w, h)).await.ok().flatten() {
        Some(jpg) => ([(header::CONTENT_TYPE, "image/jpeg"), (header::CACHE_CONTROL, "no-store")], jpg).into_response(),
        None => err(StatusCode::SERVICE_UNAVAILABLE, "no camera pictures yet"),
    }
}

/// Every camera in one moving picture (MJPEG: plays in any browser, in
/// Home Assistant's generic camera, in VLC).
async fn overview_mjpeg(State(m): App, user: Option<axum::Extension<CurrentUser>>, Query(q): Query<OverviewQuery>) -> Response {
    let vis = visible(&user);
    let (w, h) = overview_size(&q);
    let every = Duration::from_secs_f32(1.0 / q.fps.unwrap_or(2.0).clamp(0.2, 10.0));
    let (tx, mut out) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(2);
    tokio::spawn(async move {
        loop {
            let (m2, v2) = (m.clone(), vis.clone());
            let pic = tokio::task::spawn_blocking(move || crate::overview::picture(&m2, v2.as_deref(), q.active, w, h)).await.ok().flatten();
            if let Some(jpg) = pic
                && tx.send(Ok(multipart_part(&Bytes::from(jpg)))).await.is_err()
            {
                break;
            }
            if tx.is_closed() {
                break;
            }
            tokio::time::sleep(every).await;
        }
    });
    mjpeg_response(futures_util::stream::poll_fn(move |cx| out.poll_recv(cx)))
}

#[derive(Deserialize)]
struct DescribeQuery {
    q: String,
    #[serde(default)]
    days: Option<i64>,
}

/// Alerts found by description ("a red car", "someone with a ladder").
async fn describe_search(State(m): App, user: Option<axum::Extension<CurrentUser>>, Query(q): Query<DescribeQuery>) -> Response {
    let vis = visible(&user);
    match crate::clip::search(&m, vis.as_deref(), &q.q, q.days.unwrap_or(30)).await {
        Ok((hits, looked, closest)) => Json(json!({
            "closest": closest,
            "hits": hits.iter().map(|h| json!({"camera": h.camera, "id": h.id, "score": h.score, "why": h.why, "text": h.text})).collect::<Vec<_>>(),
            "looked": looked,
            "waiting": crate::clip::STATUS.locked().waiting,
        }))
        .into_response(),
        Err(e) => bad(e),
    }
}

/// The AI models to choose from (`models.rs`): `?kind=detect` (object
/// recognition) or `?kind=picture` (description search, learned states).
async fn ai_models(State(m): App, Query(q): Query<HashMap<String, String>>) -> Response {
    let kind = if q.get("kind").map(String::as_str) == Some("picture") { "picture" } else { "detect" };
    let cfg = m.config();
    let list = crate::models::list(&m.data_dir.join("models"), kind, &cfg.ai.added_models).await;
    let recommended = if kind == "detect" { crate::models::RECOMMENDED_DETECT.to_string() } else { crate::clip::DEFAULT.to_string() };
    Json(json!({ "recommended": recommended, "models": list })).into_response()
}

async fn describe_status(State(m): App) -> Response {
    let mut s = serde_json::to_value(crate::clip::STATUS.locked().clone()).unwrap_or_default();
    s["on"] = json!(m.config().ai.search);
    Json(s).into_response()
}

/// What can be listened for, and what each camera is hearing now.
async fn sound_status(user: Option<axum::Extension<CurrentUser>>) -> Response {
    let kinds: Vec<_> = crate::sound::KINDS.iter().map(|k| json!({"id": k.0, "name": k.1})).collect();
    // What a camera hears is that camera's data: only the account's cameras.
    let vis = visible(&user);
    let mut status = crate::sound::STATUS.locked().clone();
    status.retain(|cam, _| vis.as_ref().is_none_or(|v| v.contains(cam)));
    Json(json!({ "kinds": kinds, "cameras": status })).into_response()
}

async fn overview_key(State(m): App) -> Response {
    let cams: serde_json::Map<String, serde_json::Value> = m.cameras().iter().map(|c| (c.cfg.id.clone(), json!(crate::overview::camera_key(&m.data_dir, &c.cfg.id)))).collect();
    Json(json!({ "key": crate::overview::key(&m.data_dir, false), "cameras": cams })).into_response()
}

async fn overview_key_renew(State(m): App) -> Response {
    crate::overview::key(&m.data_dir, true);
    // (What is open with the old one ends.)
    m.users.look_again();
    overview_key(State(m)).await
}

/// Two-way audio: the browser sends 16-bit mono PCM at 8 kHz (binary
/// messages); GAZE plays it on the camera's speaker. The first text message
/// from the server says whether it worked: {"ok":true,"codec":".."} or
/// {"error":".."}.
async fn talk_ws(State(m): App, Path(id): Path<String>, user: Option<axum::Extension<CurrentUser>>, access: axum::Extension<Access>, ws: WebSocketUpgrade) -> Response {
    let vis = visible(&user);
    let cam = m.config().cameras.iter().find(|c| c.id == id).cloned();
    let Some(cam) = cam.filter(|_| vis.as_ref().is_none_or(|v| v.contains(&id))) else {
        return err(StatusCode::NOT_FOUND, "no such camera");
    };
    if !cam.talk {
        return err(StatusCode::BAD_REQUEST, "two-way audio is off for this camera (camera settings → Recording)");
    }
    let talk_url = if cam.talk_url.trim().is_empty() { cam.url.clone() } else { cam.talk_url.trim().to_string() };
    let who = user.map(|u| u.0.0.username.clone()).unwrap_or_default();
    ws.on_upgrade(move |mut socket| async move {
        let mut talk = match crate::talk::Talk::open(&cam.id, &talk_url).await {
            Ok(t) => t,
            Err(e) => {
                let _ = socket.send(Message::Text(json!({"error": format!("{e:#}")}).to_string().into())).await;
                return;
            }
        };
        tracing::info!("[{}] {} is talking through the camera's speaker ({})", cam.name, if who.is_empty() { "someone" } else { &who }, talk.codec());
        let _ = socket.send(Message::Text(json!({"ok": true, "codec": talk.codec()}).to_string().into())).await;
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        // What's said is kept, to be mixed into the recordings afterwards.
        let mut kept: Vec<i16> = Vec::new();
        let mut kept_from: Option<DateTime<Local>> = None;
        let mut ended = std::pin::pin!(access.0.ended());
        let res: anyhow::Result<()> = async {
            loop {
                tokio::select! {
                    _ = &mut ended => break,
                    msg = socket.recv() => {
                        let Some(Ok(msg)) = msg else { break };
                        match msg {
                            Message::Binary(b) => {
                                let s: Vec<i16> = b.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
                                kept_from.get_or_insert_with(Local::now);
                                if kept.len() < 8000 * 60 * 30 {
                                    kept.extend_from_slice(&s);
                                }
                                talk.send(&s).await?;
                            }
                            Message::Close(_) => break,
                            _ => {}
                        }
                    }
                    _ = tick.tick() => talk.tick().await?,
                }
            }
            Ok(())
        }
        .await;
        if let Err(e) = res {
            let _ = socket.send(Message::Text(json!({"error": format!("{e:#}")}).to_string().into())).await;
        }
        talk.stop().await;
        tracing::info!("[{}] talking stopped", cam.name);
        if let (Some(from), Some(c)) = (kept_from, m.camera(&cam.id))
            && let Err(e) = crate::talkmix::save(&c.dir, from, &kept)
        {
            tracing::warn!("[{}] couldn't keep what was said: {e:#}", cam.name);
        }
    })
}

/// Settings → voice: voices that can be downloaded (Piper).
async fn tts_downloads() -> Response {
    Json(crate::piper::catalog()).into_response()
}

async fn tts_download(Path(id): Path<String>) -> Response {
    if !crate::piper::CATALOG.iter().any(|v| v.0 == id) {
        return err(StatusCode::NOT_FOUND, "unknown voice");
    }
    tokio::spawn(async move {
        if let Err(e) = crate::piper::download(&id).await {
            tracing::warn!("voice {id}: {e:#}");
        }
    });
    StatusCode::ACCEPTED.into_response()
}

async fn tts_download_delete(Path(id): Path<String>) -> Response {
    match crate::piper::delete(&id) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => bad(e),
    }
}

/// Settings → voice: the voices this computer has.
async fn tts_voices() -> Response {
    Json(crate::tts::voices().await).into_response()
}

#[derive(Deserialize)]
struct PreviewReq {
    text: String,
    #[serde(flatten)]
    tts: crate::config::TtsConfig,
}

/// Settings → voice: hear it here (a WAV file, as the camera would get it).
async fn tts_preview(State(m): App, Json(r): Json<PreviewReq>) -> Response {
    let ffmpeg = m.config().server.ffmpeg_path.clone();
    match crate::tts::speak(&ffmpeg, &r.text, &r.tts).await {
        Ok(s) => ([(axum::http::header::CONTENT_TYPE, "audio/wav")], crate::tts::wav(&s)).into_response(),
        Err(e) => bad(e),
    }
}

/// Live view → 🚨 Siren: the alarm and spoken warnings through the
/// camera's speaker, in the background, for the set time or until stopped.
async fn siren_start(State(m): App, Path(id): Path<String>, user: Option<axum::Extension<CurrentUser>>) -> Response {
    let vis = visible(&user);
    let cfg = m.config();
    let Some(cam) = cfg.cameras.iter().find(|c| c.id == id && vis.as_ref().is_none_or(|v| v.contains(&id))).cloned() else {
        return err(StatusCode::NOT_FOUND, "no such camera");
    };
    if !cam.talk {
        return err(StatusCode::BAD_REQUEST, "two-way audio is off for this camera (camera settings → Recording)");
    }
    let who = user.map(|u| u.0.0.username.clone()).unwrap_or_default();
    match crate::siren::sound(m.clone(), cam, if who.is_empty() { "someone".into() } else { who }).await {
        Ok(seconds) => Json(json!({"ok": true, "seconds": seconds})).into_response(),
        Err(e) if crate::siren::is_running(&id) && format!("{e}").contains("already sounding") => err(StatusCode::CONFLICT, "the siren is already sounding on this camera"),
        Err(e) => bad(e),
    }
}

async fn siren_stop(Path(id): Path<String>) -> Response {
    crate::siren::stop(&id);
    StatusCode::NO_CONTENT.into_response()
}

/// Settings → Voice & talking: hear a few seconds of the siren here.
async fn siren_preview(State(m): App, Json(t): Json<crate::config::TtsConfig>) -> Response {
    let ffmpeg = m.config().server.ffmpeg_path.clone();
    let mut s = crate::siren::tone(&t.siren_tone, 3.6);
    if t.siren_voice
        && let Some(msg) = t.siren_messages.first()
    {
        match crate::tts::speak(&ffmpeg, msg, &crate::config::TtsConfig { chime: false, volume: 100, ..t.clone() }).await {
            Ok(mut v) => s.append(&mut v),
            Err(e) => return bad(e),
        }
    }
    ([(axum::http::header::CONTENT_TYPE, "audio/wav")], crate::tts::wav(&s)).into_response()
}

#[derive(Deserialize)]
struct SayReq {
    text: String,
}

/// Live view → "Say": the camera's speaker says the typed words.
async fn say(State(m): App, Path(id): Path<String>, user: Option<axum::Extension<CurrentUser>>, Json(r): Json<SayReq>) -> Response {
    let vis = visible(&user);
    let cfg = m.config();
    let Some(cam) = cfg.cameras.iter().find(|c| c.id == id && vis.as_ref().is_none_or(|v| v.contains(&id))).cloned() else {
        return err(StatusCode::NOT_FOUND, "no such camera");
    };
    if !cam.talk {
        return err(StatusCode::BAD_REQUEST, "two-way audio is off for this camera (camera settings → Recording)");
    }
    let who = user.map(|u| u.0.0.username.clone()).unwrap_or_default();
    match crate::siren::say(&m, &cam, &r.text, if who.is_empty() { "someone" } else { &who }).await {
        Ok(seconds) => Json(json!({"ok": true, "seconds": seconds})).into_response(),
        Err(e) => bad(e),
    }
}

#[derive(Deserialize)]
struct TalkTest {
    /// Existing camera (for its saved address when `url` is empty).
    #[serde(default)]
    camera: String,
    #[serde(default)]
    url: String,
}

/// Camera settings → "Test two-way audio": connect to the speaker and play
/// a short beep.
async fn talk_test(State(m): App, Json(t): Json<TalkTest>) -> Response {
    let cfg = m.config();
    let saved = cfg.cameras.iter().find(|c| c.id == t.camera);
    let url = if !t.url.trim().is_empty() {
        t.url.trim().to_string()
    } else if let Some(c) = saved {
        if c.talk_url.trim().is_empty() { c.url.clone() } else { c.talk_url.clone() }
    } else {
        return err(StatusCode::BAD_REQUEST, "enter the camera's address first");
    };
    if !(crate::config::stream_url_ok(&url) || crate::config::talk_url_ok(&url)) {
        return err(StatusCode::BAD_REQUEST, "the talk address must be a streaming address such as rtsp://, or a Tapo camera's speaker");
    }
    let key = if t.camera.is_empty() { "test".to_string() } else { t.camera.clone() };
    let mut talk = match crate::talk::Talk::open(&key, &url).await {
        Ok(t) => t,
        Err(e) => return bad(e),
    };
    // Two short beeps (8 kHz).
    let beep: Vec<i16> = (0..8000)
        .map(|i| {
            let on = (i % 4000) < 2400;
            if on { ((i as f32 * 2.0 * std::f32::consts::PI * 880.0 / 8000.0).sin() * 9000.0) as i16 } else { 0 }
        })
        .collect();
    let codec = talk.codec().to_string();
    for chunk in beep.chunks(800) {
        if let Err(e) = talk.send(chunk).await {
            return bad(e);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    talk.stop().await;
    Json(json!({"ok": true, "message": format!("Connected to the camera's speaker ({codec} audio) and played two beeps")})).into_response()
}

#[derive(Deserialize, Clone, PartialEq)]
struct WsSub {
    camera: String,
    q: Quality,
    fps: f32,
    /// Data saver: smaller, more compressed pictures.
    #[serde(default)]
    lite: bool,
}

#[derive(Deserialize)]
struct WsMsg {
    subs: Vec<WsSub>,
}

async fn live_socket(mut socket: WebSocket, m: Arc<Manager>, vis: Option<Vec<String>>, user: Option<axum::Extension<CurrentUser>>, access: Access, device: String) {
    let mut ended = std::pin::pin!(access.ended());
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Bytes>(16);
    let mut tasks: HashMap<(String, u8), (WsSub, tokio::task::JoinHandle<()>)> = HashMap::new();
    // The page's status, once a second: whole the first time, then only what changed.
    let mut status_tick = tokio::time::interval(Duration::from_secs(1));
    status_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last: Option<serde_json::Value> = None;
    loop {
        tokio::select! {
            _ = &mut ended => break,
            _ = status_tick.tick() => {
                let now = status_value(&m, &user, &device).await;
                let text = match &last {
                    None => Some(json!({ "status": now }).to_string()),
                    Some(old) => json_patch(old, &now).map(|p| json!({ "patch": p }).to_string()),
                };
                last = Some(now);
                if let Some(t) = text
                    && socket.send(Message::Text(t.into())).await.is_err()
                {
                    break;
                }
            }
            msg = socket.recv() => {
                let Some(Ok(msg)) = msg else { break };
                let Message::Text(text) = msg else { continue };
                let Ok(req) = serde_json::from_str::<WsMsg>(&text) else { continue };
                let wanted: HashMap<(String, u8), WsSub> = req
                    .subs
                    .into_iter()
                    .filter(|s| vis.as_ref().is_none_or(|v| v.contains(&s.camera)))
                    .map(|s| ((s.camera.clone(), (s.q == Quality::Main) as u8), s))
                    .collect();
                tasks.retain(|k, (sub, h)| {
                    let keep = wanted.get(k) == Some(sub);
                    if !keep {
                        h.abort();
                    }
                    keep
                });
                for (k, sub) in wanted {
                    if tasks.contains_key(&k) {
                        continue;
                    }
                    let h = tokio::spawn(feed(m.clone(), sub.clone(), tx.clone()));
                    tasks.insert(k, (sub, h));
                }
            }
            Some(frame) = rx.recv() => {
                if socket.send(Message::Binary(frame)).await.is_err() {
                    break;
                }
            }
        }
    }
    for (_, (_, h)) in tasks {
        h.abort();
    }
}

/// Push one camera's frames to a socket, at most `fps` per second.
async fn feed(m: Arc<Manager>, sub: WsSub, tx: tokio::sync::mpsc::Sender<Bytes>) {
    let min_gap = Duration::from_secs_f32(1.0 / sub.fps.clamp(0.2, 30.0));
    let qb = (sub.q == Quality::Main) as u8;
    let id = sub.camera.as_bytes();
    loop {
        // The camera may be restarted by a settings change: re-subscribe.
        let Some(c) = m.camera(&sub.camera) else {
            return;
        };
        let mut rx = c.live(sub.q).subscribe();
        drop(c);
        let mut last = Instant::now() - min_gap;
        // Send the latest frame immediately, if there is one.
        let mut first = true;
        loop {
            if !first && rx.changed().await.is_err() {
                break;
            }
            let frame = rx.borrow_and_update().clone();
            if first {
                first = false;
                if frame.as_ref().is_none_or(|f| f.0.elapsed() > Duration::from_secs(5)) {
                    continue;
                }
            }
            let Some((_, jpg)) = frame else { continue };
            if last.elapsed() < min_gap {
                continue;
            }
            last = Instant::now();
            let jpg = if sub.lite {
                // Data saver: grid pictures 480 px, full view 960 px, more compressed.
                let (w, q) = if qb == 1 { (960, 50) } else { (480, 45) };
                match tokio::task::spawn_blocking(move || crate::imgutil::shrink_jpeg(&jpg, w, q)).await {
                    Ok(Ok(small)) => Bytes::from(small),
                    _ => continue,
                }
            } else {
                jpg
            };
            let mut msg = Vec::with_capacity(jpg.len() + id.len() + 2);
            msg.push(qb);
            msg.push(id.len() as u8);
            msg.extend_from_slice(id);
            msg.extend_from_slice(&jpg);
            // Drop frames rather than queue them if the browser is slow.
            if tx.try_send(msg.into()).is_err() && tx.is_closed() {
                return;
            }
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

// ---------- users & sign-in ----------

const COOKIE: &str = "gaze_session";
/// The sign-in cookie on the secure (https) address. Browsers share
/// cookies between ports, and a secure-only cookie would stop signing in on
/// the plain address: the two keep their own.
const COOKIE_SECURE: &str = "gaze_session_s";

fn session_token(headers: &axum::http::HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .filter(|(k, _)| *k == if secure_request(headers) { COOKIE_SECURE } else { COOKIE })
        .map(|(_, v)| v.to_string())
        .next()
}

/// Reached over HTTPS (e.g. through `tailscale serve` or another proxy)?
/// Came in on GAZE's own https port.
fn secure_request(headers: &axum::http::HeaderMap) -> bool {
    headers.contains_key("x-gaze-https")
}
fn https(headers: &axum::http::HeaderMap) -> bool {
    secure_request(headers) || headers.get("x-forwarded-proto").and_then(|v| v.to_str().ok()).is_some_and(|v| v.eq_ignore_ascii_case("https"))
}

fn session_cookie(token: &str, remember: bool, secure: bool) -> HeaderValue {
    let age = if remember { format!("; Max-Age={}", crate::users::remember_days() as u64 * 86400) } else { String::new() };
    let sec = if secure { "; Secure" } else { "" };
    HeaderValue::from_str(&format!("{}={token}; Path=/; HttpOnly; SameSite=Lax{age}{sec}", if secure { COOKIE_SECURE } else { COOKIE })).unwrap()
}

/// The address a request comes from (the real one behind a proxy on this
/// computer, such as `tailscale serve`). Only a proxy on this computer is
/// believed, and then the **last** address it wrote: a proxy that adds to
/// `X-Forwarded-For` puts the address it saw at the end, while everything
/// before it is whatever the visitor sent (so the first can be made up to
/// dodge the sign-in lock-out).
fn client_ip(addr: std::net::SocketAddr, headers: &axum::http::HeaderMap) -> std::net::IpAddr {
    let ip = addr.ip();
    if ip.is_loopback()
        && let Some(f) = headers.get_all("x-forwarded-for").iter().next_back().and_then(|v| v.to_str().ok()).and_then(|v| v.rsplit(',').next()).and_then(|v| v.trim().parse().ok())
    {
        return f;
    }
    ip
}

/// Password checks are slow on purpose (Argon2); a few at a time, off the
/// web server's threads, so a flood of sign-in attempts can't stall GAZE.
static PASSWORD_CHECKS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);

async fn check_password_blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let _slot = PASSWORD_CHECKS.acquire().await.ok()?;
    tokio::task::spawn_blocking(f).await.ok()
}

/// The signed-in user's password, asked for again before something a
/// stolen session or an unlocked browser must not do on its own: change the
/// password or two-step sign-in, or make an API token (also the GAZE Windows
/// Notifier's). A wrong one counts towards the sign-in lock-out. `Err`: the
/// answer to send (`wrong` for a wrong password).
async fn password_again(m: &Arc<Manager>, addr: std::net::SocketAddr, headers: &axum::http::HeaderMap, name: &str, password: &str, wrong: &str) -> Result<(), Response> {
    if password.is_empty() {
        // (An old page that never asked; not counted as a wrong try.)
        return Err(err(StatusCode::BAD_REQUEST, "this needs your password (reload the page if it didn't ask for it)"));
    }
    let ip = client_ip(addr, headers).to_string();
    let (m2, n2, pw) = (m.clone(), name.to_string(), password.to_string());
    match check_password_blocking(move || m2.users.check(&n2, &pw, &ip)).await {
        Some(Ok(_)) => Ok(()),
        Some(Err(e)) if e.to_string().contains("wait") => Err(err(StatusCode::BAD_REQUEST, e)),
        _ => {
            tracing::warn!(target: "access", "{name:?} gave a wrong password to confirm a change");
            Err(err(StatusCode::BAD_REQUEST, wrong))
        }
    }
}

/// The signed-in user, put on each request by the sign-in check.
#[derive(Clone)]
pub struct CurrentUser(pub Arc<crate::users::User>);

/// Camera id in a path like /api/cameras/{id}/…, /media/{id}/…, /live/{id}/….
fn camera_in_path(path: &str) -> Option<&str> {
    let mut parts = path.trim_start_matches('/').split('/');
    match (parts.next()?, parts.next()?) {
        ("api", "cameras") | ("api", "scrub") | ("api", "hls") | ("api", "hls-file") => parts.next(),
        ("media", id) | ("live", id) | ("snapshot", id) => Some(id),
        _ => None,
    }
}

/// Confirming and correcting who a face is, from an alert or Review faces:
/// teach the face (`/api/known/{id}/learn`, also "none" / "discard"), name
/// a new person for it. Allowed to any account with `User::faces` (on by
/// default), whatever its role; `known_learn` still checks the camera.
fn faces_path(method: &axum::http::Method, path: &str) -> bool {
    method == axum::http::Method::POST && ((path.starts_with("/api/known/") && path.ends_with("/learn") && path.matches('/').count() == 4) || path == "/api/known")
}

/// What accounts that aren't administrators may read: everything else read
/// is for administrators, so a new route is admin-only until it's listed
/// here. Each was checked to show a restricted account only its own
/// cameras: the address names the camera (`camera_in_path`), the handler
/// filters (`visible`), or it carries no camera data. `*` stands for one
/// part of the address; `/**` at the end for the address itself and
/// anything below it. (The page's own files and the sign-in are open.)
const READS: &[&str] = &[
    "/settings-index.json",
    "/camera-brands.json",
    // The account itself, its tokens and GAZE Windows Notifier.
    "/api/auth/**",
    "/api/desktop/**",
    // Filtered to the account's cameras by their handlers.
    "/api/status",
    "/api/monitor/**",
    "/api/usage/**",
    "/api/activity",
    "/api/recordings",
    // How an alert's ☁ backup is going: refused for viewers (the /backup
    // rule in `allowed`), the camera checked by the camera-in-path rule.
    "/api/cameras/*/events/*/backup",
    "/api/timeline",
    "/api/calendar",
    "/api/search/**",
    "/api/stats",
    "/api/heatmaps",
    "/api/summaries",
    "/api/plan/**",
    "/api/states/**",
    "/api/archive/**",
    "/api/jobs",
    "/api/sound",
    "/api/live/**",
    "/api/export/**",
    "/api/downloads/**",
    "/api/cases/**",
    "/api/timelapse-export",
    "/api/longlapse/**",
    "/overview.jpg",
    "/overview.mjpeg",
    // Other servers' cameras: refused to restricted accounts.
    "/api/remotes",
    "/remote/**",
    // People and vehicles GAZE knows (naming faces in alerts).
    "/api/known/**",
    "/api/known-inbox",
    "/api/faces",
    "/api/whatsnew",
    // One camera, named in the address (`camera_in_path` checks it).
    "/api/cameras/*/synopsis/**",
    "/api/cameras/*/package-status",
    "/api/cameras/*/parcel-history",
    "/api/cameras/*/motion",
    "/api/cameras/*/boxes",
    "/api/cameras/*/ptz/presets",
    "/api/cameras/*/ptz/patrol",
    "/api/cameras/*/talk",
    "/api/scrub/**",
    "/api/hls/**",
    "/api/hls-file/**",
    "/media/**",
    "/live/**",
    "/snapshot/**",
];

/// Whether `path` is one of the addresses a `READS` entry stands for.
fn route_matches(pattern: &str, path: &str) -> bool {
    let (pattern, below) = match pattern.strip_suffix("/**") {
        Some(p) => (p, true),
        None => (pattern, false),
    };
    let mut want = pattern.split('/');
    let mut have = path.split('/');
    loop {
        match (want.next(), have.next()) {
            (None, None) => return true,
            (None, Some(_)) => return below,
            (Some(_), None) => return false,
            (Some(w), Some(h)) if w == "*" && !h.is_empty() || w == h => {}
            _ => return false,
        }
    }
}

/// Settings, camera connection details and accounts: admin only (read or
/// changed).
fn admin_path(path: &str) -> bool {
    const ADMIN_ONLY: &[&str] = &[
        "/api/settings",
        "/api/config/",
        "/api/users",
        "/api/fs",
        "/api/probe",
        "/api/camera-check",
        "/api/camera-find",
        "/api/preview",
        "/api/hw-test",
        "/api/ai/",
        "/api/cloud/",
        "/api/watchdog",
        "/api/uninstall",
        "/api/ptz/test",
        "/api/maintenance",
        "/api/notify",
        "/api/talk-test",
        "/api/tts/",
        "/api/update",
        "/api/logs",
        "/api/system",
        "/api/where",
        "/api/jobs/",
        "/api/https",
        "/api/modes",
        "/api/presence",
        "/api/safe-mode",
        "/api/webhooks",
        "/api/overview",
        "/api/smart",
        "/api/storage",
    ];
    ADMIN_ONLY.iter().any(|p| path.starts_with(p))
        || path == "/api/cameras"
        || path.ends_with("/device")
        || path.contains("/device/")
        || path.contains("/package-empty")
        || (path.starts_with("/api/cameras/") && path.ends_with("/log"))
}

/// What a role may change (everything else that isn't a read needs admin).
fn allowed(role: crate::users::Role, method: &axum::http::Method, path: &str) -> bool {
    use crate::users::Role::*;
    if role == Admin {
        return true;
    }
    let read = method == axum::http::Method::GET || method == axum::http::Method::HEAD;
    if admin_path(path) {
        return false;
    }
    // A browser telling how playing recordings went (logged): anyone.
    if path == "/api/playback-report" {
        return true;
    }
    // Sharing an alert (email through GAZE's account, the cloud folder): not for viewers.
    if path.starts_with("/api/share/") {
        return role != Viewer;
    }
    // Looking at an alert again for faces and plates, or backing it up to the
    // cloud now: not for viewers.
    if path.starts_with("/api/cameras/") && (path.ends_with("/look-again") || path.ends_with("/backup")) {
        return role != Viewer;
    }
    // Talking through a camera's speaker: not for viewers.
    if path.ends_with("/talk") || path.ends_with("/say") || path.ends_with("/siren") || path.ends_with("/siren/stop") {
        return role != Viewer;
    }
    if read {
        return READS.iter().any(|r| route_matches(r, path));
    }
    // Changes anyone signed in may make.
    if path.starts_with("/api/alerts/") || path == "/api/dashboard" || path.starts_with("/api/auth/") || path == "/api/export" {
        return true;
    }
    // Asking a learned state to look now (it changes nothing).
    if path.starts_with("/api/states/") && path.ends_with("/check") {
        return true;
    }
    // Operators may keep evidence: make cases and add to them (deleting a
    // case or an item, and unprotecting, is for administrators).
    if role == Operator && path.starts_with("/api/cases") && method != axum::http::Method::DELETE {
        return true;
    }
    // Deleting a kept download: the handler checks it is the account's own (or it's an administrator).
    if path.starts_with("/api/downloads/") && method == axum::http::Method::DELETE {
        return true;
    }
    // Exporting a case (made in the background; the password isn't in the address): anyone who may read it.
    if path.starts_with("/api/cases/") && (path.ends_with("/export") || path == "/api/cases/export") {
        return true;
    }
    // Operators: move cameras, pause recording, switch Home / Away / Night.
    // Deleting footage (alerts, clips, recordings) is for administrators only.
    role == Operator
        && (path.contains("/ptz/")
            || path == "/api/mode"
            || path.ends_with("/snooze")
            || path.ends_with("/synopsis")
            || path == "/api/summaries/make"
            || path.ends_with("/pause")
            || path.ends_with("/resume"))
}

/// Same-origin check: a change (or a live connection) must come from GAZE's
/// own page, not from another website open in the same browser.
fn foreign_origin(req: &Request) -> bool {
    let h = req.headers();
    let upgrade = h.get(header::UPGRADE).is_some();
    let read = matches!(*req.method(), axum::http::Method::GET | axum::http::Method::HEAD);
    if read && !upgrade {
        return false;
    }
    let Some(origin) = h.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
        return false; // not a browser (curl, scripts with a session)
    };
    let Some((scheme, origin_host)) = origin.split_once("://") else {
        return true;
    };
    // HTTP/2 (https) gives the address in the request line, not a Host header.
    let host = h
        .get("x-forwarded-host")
        .or_else(|| h.get(header::HOST))
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .or_else(|| req.uri().authority().map(|a| a.to_string()))
        .unwrap_or_default();
    origin == "null" || authority(origin_host, scheme) != authority(&host, scheme)
}

/// "host:port" in lower case, without the scheme's default port. The port
/// counts: another program's page on another port of the same computer is
/// the same "site" to the browser (its SameSite cookies don't stop it), but
/// it isn't GAZE.
fn authority(a: &str, scheme: &str) -> String {
    let a = a.trim().trim_end_matches('/').to_ascii_lowercase();
    let default = if scheme.eq_ignore_ascii_case("https") { ":443" } else { ":80" };
    a.strip_suffix(default).map(str::to_string).unwrap_or(a)
}

/// Security headers on every answer.
/// The page's content security policy: scripts only from GAZE itself (the
/// one small inline script in index.html — the day/night colours, set before
/// anything is drawn — is allowed by its fingerprint, worked out from the
/// page itself, so editing it can't break the page), no inline handlers, no
/// plugins, no framing. Pictures may come from anywhere over http(s): the
/// floor plan's map tiles come straight from the imagery provider the user
/// chose (any tile server). `blob:` scripts and workers: the video player's
/// worker and the talk-back microphone's audio worklet are made in the page.
/// The address search on the plan asks OpenStreetMap's Nominatim directly.
static CSP: std::sync::LazyLock<HeaderValue> = std::sync::LazyLock::new(|| {
    let page = include_str!("../static/index.html");
    let hashes: String = page
        .split("<script>")
        .skip(1)
        .filter_map(|x| x.split("</script>").next())
        .map(|code| {
            use base64::Engine;
            use sha2::Digest;
            format!(" 'sha256-{}'", base64::engine::general_purpose::STANDARD.encode(sha2::Sha256::digest(code.as_bytes())))
        })
        .collect();
    let policy = format!(
        "default-src 'self'; script-src 'self' blob:{hashes}; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob: http: https:; media-src 'self' blob:; \
         connect-src 'self' ws: wss: https://nominatim.openstreetmap.org; worker-src 'self' blob:; font-src 'self' data:; object-src 'none'; base-uri 'self'; \
         form-action 'self'; frame-ancestors 'none'"
    );
    HeaderValue::from_str(&policy).expect("valid header")
});

fn harden(mut r: Response) -> Response {
    let h = r.headers_mut();
    h.insert("content-security-policy", CSP.clone());
    h.insert("permissions-policy", HeaderValue::from_static("camera=(), geolocation=(), payment=(), usb=(), microphone=(self)"));
    h.insert("x-frame-options", HeaderValue::from_static("DENY"));
    h.insert("x-content-type-options", HeaderValue::from_static("nosniff"));
    h.insert("referrer-policy", HeaderValue::from_static("same-origin"));
    r
}

/// GAZE is opened on its secure (https) address. On the plain (http) port,
/// a request from another device is sent to the same address on the https
/// port, so passwords and video never cross the network unencrypted. This
/// computer itself is still answered there (the watchdog's check, a tunnel
/// or proxy running here), and so is everyone while https isn't working (a
/// certificate or port problem): nobody is locked out.
pub async fn https_only(req: Request, next: Next) -> Response {
    let st = crate::tls::status();
    let peer = req.extensions().get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|c| c.0.ip());
    if plain_http_answers(peer, st.on) {
        return next.run(req).await;
    }
    let host = req.headers().get(header::HOST).and_then(|h| h.to_str().ok());
    match https_location(host, st.port, req.uri()) {
        // Temporary: browsers don't remember it, in case https stops working.
        Some(to) => Response::builder()
            .status(StatusCode::TEMPORARY_REDIRECT)
            .header(header::LOCATION, to)
            .header(header::CACHE_CONTROL, "no-store")
            .body(Body::empty())
            .unwrap_or_else(|_| err(StatusCode::BAD_REQUEST, "open GAZE on its https address")),
        None => err(StatusCode::BAD_REQUEST, "open GAZE on its https address"),
    }
}

/// Whether the plain (http) port answers this request itself: one from this
/// computer, or any while https isn't working.
fn plain_http_answers(peer: Option<std::net::IpAddr>, https_on: bool) -> bool {
    !https_on || peer.is_none_or(|ip| ip.to_canonical().is_loopback())
}

/// `https://<the name or address asked for>:<port><path and query>`; None
/// for a missing or odd host.
fn https_location(host: Option<&str>, port: u16, uri: &axum::http::Uri) -> Option<String> {
    let host = host?.trim();
    // After the name: nothing, or the port it was asked on (":8080").
    let port_ok = |p: &str| p.is_empty() || p.strip_prefix(':').is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()));
    let name = if let Some(rest) = host.strip_prefix('[') {
        // An IPv6 address: "[fe80::1]:8080".
        let (ip, after) = rest.split_once(']')?;
        (!ip.is_empty() && ip.chars().all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.') && port_ok(after)).then(|| format!("[{ip}]"))?
    } else {
        let (n, after) = host.find(':').map_or((host, ""), |i| host.split_at(i));
        (!n.is_empty() && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-') && port_ok(after)).then(|| n.to_string())?
    };
    let path = uri.path_and_query().map(|p| p.as_str()).filter(|p| p.starts_with('/')).unwrap_or("/");
    Some(if port == 443 { format!("https://{name}{path}") } else { format!("https://{name}:{port}{path}") })
}

async fn auth(State(m): App, req: Request, next: Next) -> Response {
    let t = Instant::now();
    let asked = format!("{} {}", req.method(), req.uri().path());
    let from = req.extensions().get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|a| client_ip(a.0, req.headers()));
    let res = if foreign_origin(&req) { err(StatusCode::FORBIDDEN, "requests from other websites are not allowed") } else { check_access(m, req, next).await };
    note_failure(&asked, from, t.elapsed(), &res);
    harden(res)
}

async fn check_access(m: Arc<Manager>, mut req: Request, next: Next) -> Response {
    let path = req.uri().path().to_string();
    // The page itself, its pictures and the sign-in API are open: the page
    // shows the sign-in (or first-time setup) screen.
    let open = matches!(
        path.as_str(),
        "/" | "/app.js"
            | "/scene.js"
            | "/hls.min.js"
            | "/app.css"
            | "/logo.png"
            | "/icon.png"
            | "/favicon.png"
            | "/manifest.webmanifest"
            | "/api/snooze"
            | "/sw.js"
            | "/icon-192.png"
            | "/icon-512.png"
            | "/icon-maskable.png"
            | "/api/auth/state"
            | "/api/auth/login"
            | "/api/auth/setup"
            | "/api/auth/wipe"
    );
    if open {
        return next.run(req).await;
    }
    // A private link (its key opens one address and nothing else), an API token (scripts, Home Assistant, another
    // GAZE: "Authorization: Bearer gaze_…"), or a signed-in browser.
    let link = req.uri().query().and_then(|q| q.split('&').find_map(|kv| kv.strip_prefix("k="))).filter(|k| link_opens(&m.data_dir, &path, k));
    let bearer = req.headers().get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer "));
    let (way, user) = if let Some(k) = link {
        (Way::Link(k.to_string()), None)
    } else {
        let (way, user) = match bearer {
            Some(t) => (Way::Token(t.to_string()), m.users.token_user(t)),
            None => match session_token(req.headers()) {
                Some(t) => (Way::Session(t.clone()), m.users.session_user(&t)),
                None => return err(StatusCode::UNAUTHORIZED, "please sign in"),
            },
        };
        let Some(user) = user else {
            return err(StatusCode::UNAUTHORIZED, "please sign in");
        };
        if let Err(why) = may(&user, req.method(), &path) {
            return err(StatusCode::FORBIDDEN, why);
        }
        (way, Some(Arc::new(user)))
    };
    if let Some(u) = &user {
        req.extensions_mut().insert(CurrentUser(u.clone()));
    }
    let access = Access { m, way, method: req.method().clone(), path, user };
    req.extensions_mut().insert(access.clone());
    let res = next.run(req).await;
    if res.status().is_success() && goes_on(&access.path) {
        use futures_util::StreamExt;
        return res.map(|b| Body::from_stream(b.into_data_stream().take_until(access.ended())));
    }
    res
}

/// Whether a private link's key opens this address: the overview's key the overview, a camera's own key its picture.
fn link_opens(data_dir: &std::path::Path, path: &str, key: &str) -> bool {
    if path == "/overview.jpg" || path == "/overview.mjpeg" {
        return crate::overview::key_ok(data_dir, key);
    }
    path.strip_prefix("/live/")
        .and_then(|rest| rest.split_once('/'))
        .is_some_and(|(cam, what)| (what == "stream.mjpeg" || what == "frame.jpg") && crate::overview::camera_key_ok(data_dir, cam, key))
}

/// Whether an account may ask for this: what its role allows, on a camera it can see.
fn may(user: &crate::users::User, method: &axum::http::Method, path: &str) -> Result<(), &'static str> {
    if !allowed(user.role, method, path) && !(user.may_confirm_faces() && faces_path(method, path)) {
        return Err("your account isn't allowed to do this — ask the admin");
    }
    if camera_in_path(path).is_some_and(|cam| !user.can_see(cam)) {
        return Err("your account can't see this camera");
    }
    Ok(())
}

/// Answers that go on for as long as someone watches or listens: `check_access` ends them with the access they were
/// opened with (the live WebSockets do it themselves, see `Access::ended`). Downloads and videos being made aren't
/// here: they end by themselves, and hours of one aren't lost because its owner was signed out meanwhile.
fn goes_on(path: &str) -> bool {
    path == "/overview.mjpeg"
        || path.starts_with("/api/preview/")
        || ((path.starts_with("/live/") || path.starts_with("/remote/")) && ["/stream.mjpeg", "/stream.mp4", "/audio.mp3"].iter().any(|x| path.ends_with(x)))
}

/// What a request came in with.
#[derive(Clone)]
enum Way {
    /// The key of a private link.
    Link(String),
    /// An API token.
    Token(String),
    /// A sign-in (the browser's cookie).
    Session(String),
}

/// How a request got in, put on each one by the sign-in check. Whatever stays open (live video and sound, talking,
/// the page's status) was let in once, when it was opened: this asks again, so that it ends when its access does —
/// signed out, a new password, the account deleted or past its last day, a role or cameras taken away, the API token
/// removed, the private link renewed.
#[derive(Clone)]
struct Access {
    m: Arc<Manager>,
    way: Way,
    method: axum::http::Method,
    path: String,
    /// The account as it was then (none: a private link).
    user: Option<Arc<crate::users::User>>,
}

impl Access {
    /// Would it be let in now, with the same rights?
    fn holds(&self) -> bool {
        still_holds(&self.m.users, &self.m.data_dir, &self.way, &self.method, &self.path, self.user.as_deref())
    }

    /// Returns when the access is over: it is looked at again at every change to accounts, sign-ins, tokens and
    /// links, and every 20 s for what ends by the clock (an account's last day, a sign-in with no activity).
    async fn ended(self) {
        let mut changes = self.m.users.changes();
        while self.holds() {
            tokio::select! {
                _ = changes.changed() => {}
                _ = tokio::time::sleep(Duration::from_secs(20)) => {}
            }
        }
        let who = self.user.as_ref().map_or("a private link".to_string(), |u| format!("{:?}", u.username));
        tracing::debug!(target: "access", "{} was open for {who} and is closed: its access ended or changed", self.path);
    }
}

/// See `Access::holds`; `then`: the account as it was when this was opened.
fn still_holds(users: &crate::users::Users, data_dir: &std::path::Path, way: &Way, method: &axum::http::Method, path: &str, then: Option<&crate::users::User>) -> bool {
    let now = match way {
        Way::Link(k) => return link_opens(data_dir, path, k),
        Way::Token(t) => users.token_user(t),
        Way::Session(t) => users.session_still(t),
    };
    let (Some(now), Some(then)) = (now, then) else { return false };
    // One camera's video goes on while the account may see that camera (another GAZE may be recording from it).
    // What shows several took the account's rights when it was opened: it starts anew with the new ones.
    let same = now.role == then.role && now.cameras == then.cameras;
    may(&now, method, path).is_ok() && (same || camera_in_path(path).is_some())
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

/// Cameras the signed-in user may see (None = all).
/// The one place that decides whether an account may use a camera by id:
/// `Some(403 response)` when a restricted account can't see it, `None` when
/// it may (no restriction, or the camera is in its list). Handlers that take
/// a camera call this first (see docs/SECURITY-CHECKLIST.md).
fn camera_denied(user: &Option<axum::Extension<CurrentUser>>, camera: &str) -> Option<Response> {
    if visible(user).is_some_and(|v| !v.iter().any(|c| c == camera)) {
        return Some(err(StatusCode::FORBIDDEN, "your account can't see this camera"));
    }
    None
}

fn visible(user: &Option<axum::Extension<CurrentUser>>) -> Option<Vec<String>> {
    user.as_ref().map(|u| u.0.0.cameras.clone()).filter(|c| !c.is_empty())
}

async fn auth_state(State(m): App, axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<std::net::SocketAddr>, headers: axum::http::HeaderMap) -> Response {
    let me = session_token(&headers).and_then(|t| m.users.session_user(&t)).map(|u| crate::users::Me {
        two_step: u.two_step(),
        faces: u.may_confirm_faces(),
        expires: u.expires,
        username: u.username,
        role: u.role,
        cameras: u.cameras,
    });
    // A damaged accounts file (no good copy): a new admin account may only be
    // made on the computer GAZE runs on; everyone else sees why nobody can sign in.
    let damaged = m.users.damaged();
    let setup = m.users.setup_needed() || (damaged && client_ip(addr, &headers).is_loopback());
    // (Where to find the code that making it needs.)
    let code_file = damaged.then(|| crate::users::reset_code_file(&m.data_dir).display().to_string());
    Json(json!({ "setup_needed": setup, "accounts_damaged": damaged, "code_file": if setup { code_file } else { None }, "user": me, "name": m.config().server.name, "idle_minutes": me.as_ref().map_or_else(crate::users::idle_minutes, |u| crate::users::idle_minutes_for(u.role)) })).into_response()
}

#[derive(Deserialize)]
struct LoginReq {
    username: String,
    password: String,
    /// The code from the authenticator app (two-step sign-in).
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    remember: bool,
}

async fn auth_setup(
    State(m): App,
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<std::net::SocketAddr>,
    headers: axum::http::HeaderMap,
    Json(r): Json<LoginReq>,
) -> Response {
    let m2 = m.clone();
    let (u, p, code) = (r.username.clone(), r.password.clone(), r.code.clone());
    let here = client_ip(addr, &headers).is_loopback();
    let after_damage = m.users.damaged();
    // (After damage, also the code GAZE wrote next to the accounts file: users::reset_code_file.)
    let res = check_password_blocking(move || if here { m2.users.setup_on_this_computer(&u, &p, code.as_deref()) } else { m2.users.setup(&u, &p) }).await;
    match res.unwrap_or_else(|| Err(anyhow::anyhow!("busy, try again"))) {
        Ok(t) => {
            if after_damage {
                tracing::warn!(target: "access", "admin account {:?} made on this computer after the accounts file was found damaged", r.username.trim());
            }
            tracing::info!(target: "access", "admin account {:?} created", r.username.trim());
            ([(header::SET_COOKIE, session_cookie(&t, true, https(&headers)))], Json(json!({ "ok": true }))).into_response()
        }
        Err(e) => bad(e),
    }
}

async fn auth_login(
    State(m): App,
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<std::net::SocketAddr>,
    headers: axum::http::HeaderMap,
    Json(r): Json<LoginReq>,
) -> Response {
    let ip = client_ip(addr, &headers).to_string();
    let m2 = m.clone();
    let (u, p, remember, from, code) = (r.username.clone(), r.password.clone(), r.remember, ip.clone(), r.code.clone());
    let res = check_password_blocking(move || m2.users.login(&u, &p, code.as_deref(), remember, &from)).await;
    match res.unwrap_or_else(|| Err(anyhow::anyhow!("busy, try again"))) {
        Ok(t) => {
            tracing::info!(target: "access", "{:?} signed in from {ip}", r.username.trim());
            ([(header::SET_COOKIE, session_cookie(&t, r.remember, https(&headers)))], Json(json!({ "ok": true }))).into_response()
        }
        // Right password: now the code from the authenticator app.
        Err(e) if e.to_string() == crate::users::NEED_CODE => {
            (StatusCode::UNAUTHORIZED, Json(json!({ "error": "Enter the 6-digit code from your authenticator app", "need_code": true }))).into_response()
        }
        Err(e) => {
            // {:?}: a user name can't add lines to the log.
            tracing::warn!(target: "access", "failed sign-in for {:?} from {ip}", r.username.trim());
            err(StatusCode::UNAUTHORIZED, format!("{e:#}"))
        }
    }
}

// ---------- GAZE Windows Notifier on other computers (notifier.rs) ----------

/// Settings → GAZE Windows Notifier: whether GAZE makes Windows notifications at all.
async fn notifier_info(State(m): App) -> Response {
    Json(json!({"on": m.config().notify.desktop, "token_name": crate::notifier::TOKEN_NAME, "token_names": [crate::notifier::TOKEN_NAME, crate::notifier::OLD_TOKEN_NAME], "name": crate::notifier::NAME, "file": crate::notifier::ASSET})).into_response()
}

#[derive(Deserialize)]
struct NotifierReq {
    /// GAZE's address as the browser has it.
    url: String,
    /// The account's password, asked again: the download holds a new access token.
    #[serde(default)]
    password: String,
}

/// The notifier for this account, with its connection added (a new access token).
async fn notifier_download(
    State(m): App,
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<std::net::SocketAddr>,
    headers: axum::http::HeaderMap,
    user: axum::Extension<CurrentUser>,
    Json(r): Json<NotifierReq>,
) -> Response {
    let who = user.0.0.username.clone();
    if let Err(res) = password_again(&m, addr, &headers, &who, &r.password, "the password is wrong").await {
        return res;
    }
    match crate::notifier::package(&m, &who, r.url.trim()).await {
        Ok((bytes, _)) => {
            tracing::info!(target: "access", "{who:?} downloaded {} (a new access token for it)", crate::notifier::NAME);
            let mut res = Response::builder().header(header::CONTENT_TYPE, "application/octet-stream").header(header::CACHE_CONTROL, "no-store").body(Body::from(bytes)).unwrap();
            if let Ok(v) = HeaderValue::from_str(&attachment(crate::notifier::ASSET)) {
                res.headers_mut().insert(header::CONTENT_DISPOSITION, v);
            }
            res
        }
        Err(e) => err(StatusCode::BAD_GATEWAY, format!("{e:#}")),
    }
}

#[derive(Deserialize)]
struct DesktopQuery {
    after: Option<u64>,
}

/// New Windows notifications for GAZE Windows Notifier: only the cameras this account may see.
async fn desktop_alerts(State(m): App, user: Option<axum::Extension<CurrentUser>>, Query(q): Query<DesktopQuery>) -> Response {
    let vis = visible(&user);
    let (top, items) = crate::desktop::for_viewer(&m.data_dir, q.after, vis.as_deref());
    Json(json!({"top": top, "items": items, "on": m.config().notify.desktop})).into_response()
}

async fn desktop_pic(State(m): App, user: Option<axum::Extension<CurrentUser>>, Path(name): Path<String>) -> Response {
    let vis = visible(&user);
    match crate::desktop::picture_for_viewer(&m.data_dir, &name, vis.as_deref()).and_then(|p| std::fs::read(p).ok()) {
        Some(b) => ([(header::CONTENT_TYPE, "image/jpeg"), (header::CACHE_CONTROL, "private, max-age=3600")], b).into_response(),
        None => err(StatusCode::NOT_FOUND, "no such picture"),
    }
}

/// API tokens of the signed-in user.
async fn tokens_list(State(m): App, user: axum::Extension<CurrentUser>) -> Response {
    Json(m.users.tokens(&user.0.0.username)).into_response()
}

#[derive(Deserialize)]
struct TokenReq {
    name: String,
    /// The account's password, asked again (`password_again`).
    #[serde(default)]
    password: String,
}

async fn tokens_new(
    State(m): App,
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<std::net::SocketAddr>,
    headers: axum::http::HeaderMap,
    user: axum::Extension<CurrentUser>,
    Json(r): Json<TokenReq>,
) -> Response {
    if let Err(res) = password_again(&m, addr, &headers, &user.0.0.username, &r.password, "the password is wrong").await {
        return res;
    }
    match m.users.new_token(&user.0.0.username, &r.name) {
        Ok((id, token)) => {
            tracing::info!(target: "access", "{:?} made an API token \"{}\"", user.0.0.username, r.name.trim());
            Json(json!({ "id": id, "token": token })).into_response()
        }
        Err(e) => bad(e),
    }
}

async fn tokens_remove(State(m): App, user: axum::Extension<CurrentUser>, Path(id): Path<String>) -> Response {
    match m.users.remove_token(&user.0.0.username, &id) {
        Ok(()) => {
            tracing::info!(target: "access", "{:?} removed an API token", user.0.0.username);
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => bad(e),
    }
}

/// Turning on two-step sign-in: a new secret and its QR code to scan.
async fn two_step_start(State(m): App, user: axum::Extension<CurrentUser>) -> Response {
    let name = user.0.0.username.clone();
    let (secret, uri) = m.users.start_two_step(&name);
    let qr = qrcode::QrCode::new(uri.as_bytes()).map(|q| q.render::<qrcode::render::svg::Color>().min_dimensions(200, 200).quiet_zone(true).build()).unwrap_or_default();
    // Spaced in fours, for typing it in instead.
    let spaced = secret.as_bytes().chunks(4).map(|c| String::from_utf8_lossy(c).to_string()).collect::<Vec<_>>().join(" ");
    Json(json!({ "qr_svg": qr, "secret": spaced })).into_response()
}

#[derive(Deserialize)]
struct CodeReq {
    #[serde(default)]
    code: String,
    #[serde(default)]
    password: String,
}

/// Turned on (or put on another phone) with a code from the app and the
/// password: a stolen session can't put its own authenticator on the account.
async fn two_step_finish(
    State(m): App,
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<std::net::SocketAddr>,
    headers: axum::http::HeaderMap,
    user: axum::Extension<CurrentUser>,
    Json(r): Json<CodeReq>,
) -> Response {
    if let Err(res) = password_again(&m, addr, &headers, &user.0.0.username, &r.password, "the password is wrong").await {
        return res;
    }
    match m.users.finish_two_step(&user.0.0.username, &r.code) {
        Ok(codes) => {
            tracing::info!(target: "access", "{:?} turned on two-step sign-in", user.0.0.username);
            Json(json!({ "ok": true, "recovery": codes })).into_response()
        }
        Err(e) => bad(e),
    }
}

/// Turn it off for yourself: needs your password.
async fn two_step_off(
    State(m): App,
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<std::net::SocketAddr>,
    headers: axum::http::HeaderMap,
    user: axum::Extension<CurrentUser>,
    Json(r): Json<CodeReq>,
) -> Response {
    let name = user.0.0.username.clone();
    if let Err(res) = password_again(&m, addr, &headers, &name, &r.password, "the password is wrong").await {
        return res;
    }
    match m.users.stop_two_step(&name) {
        Ok(()) => {
            tracing::info!(target: "access", "{name:?} turned off two-step sign-in");
            Json(json!({ "ok": true })).into_response()
        }
        Err(e) => bad(e),
    }
}

/// An admin turns it off for someone who lost their phone and codes.
async fn two_step_off_admin(State(m): App, Path(name): Path<String>, admin: Admin, r: Option<Json<AdminReq>>) -> Response {
    if let Err(res) = admin.password_again(&m, &r.unwrap_or_default().your_password).await {
        return res;
    }
    match m.users.stop_two_step(&name) {
        Ok(()) => {
            tracing::info!(target: "access", "two-step sign-in turned off for {name:?} by {:?}", admin.name);
            Json(json!({ "ok": true })).into_response()
        }
        Err(e) => bad(e),
    }
}

async fn auth_logout(State(m): App, headers: axum::http::HeaderMap) -> Response {
    if let Some(t) = session_token(&headers) {
        if let Some(u) = m.users.session_user(&t) {
            tracing::info!(target: "access", "{:?} signed out", u.username);
        }
        m.users.logout(&t);
    }
    (
        [(
            header::SET_COOKIE,
            if secure_request(&headers) {
                HeaderValue::from_static("gaze_session_s=; Path=/; Max-Age=0; Secure")
            } else {
                HeaderValue::from_static("gaze_session=; Path=/; Max-Age=0")
            },
        )],
        Json(json!({ "ok": true })),
    )
        .into_response()
}

/// After an update the page wipes this browser's data for GAZE (`wipeAfterUpdate` in app.js): this ends its
/// sign-in, expires both sign-in cookies and asks the browser to clear its cache, cookies and storage for this
/// address (`Clear-Site-Data`, honoured over https and on the GAZE computer itself; over plain http the page clears
/// what it can reach itself). Open without signing in (it only affects the browser that asks), but only with the
/// page's own header, which another site can't send without the browser asking GAZE first, so a link elsewhere
/// can't sign anyone out.
async fn auth_wipe(State(m): App, headers: axum::http::HeaderMap) -> Response {
    if headers.get("x-gaze-wipe").and_then(|v| v.to_str().ok()) != Some("1") {
        return StatusCode::FORBIDDEN.into_response();
    }
    if let Some(t) = session_token(&headers) {
        if let Some(u) = m.users.session_user(&t) {
            tracing::info!(target: "access", "{:?} signed out (browser data wiped after an update)", u.username);
        }
        m.users.logout(&t);
    }
    let mut r = Json(json!({ "ok": true })).into_response();
    let h = r.headers_mut();
    h.append(header::SET_COOKIE, HeaderValue::from_static("gaze_session=; Path=/; Max-Age=0"));
    if secure_request(&headers) {
        h.append(header::SET_COOKIE, HeaderValue::from_static("gaze_session_s=; Path=/; Max-Age=0; Secure"));
    }
    h.insert("clear-site-data", HeaderValue::from_static("\"cache\", \"cookies\", \"storage\""));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

#[derive(Deserialize)]
struct PasswordReq {
    current: String,
    new: String,
    /// Remove the account's API tokens too (someone else may have known the
    /// old password). Not by itself: another GAZE may record with one.
    #[serde(default)]
    remove_tokens: bool,
}

async fn auth_password(
    State(m): App,
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<std::net::SocketAddr>,
    headers: axum::http::HeaderMap,
    user: axum::Extension<CurrentUser>,
    Json(r): Json<PasswordReq>,
) -> Response {
    let name = user.0.0.username.clone();
    if let Err(res) = password_again(&m, addr, &headers, &name, &r.current, "the current password is wrong").await {
        return res;
    }
    let (m3, n3, new) = (m.clone(), name.clone(), r.new.clone());
    let remove_tokens = r.remove_tokens;
    let res = check_password_blocking(move || {
        // (The tokens first: `new_password` ends with the new sign-in, to be answered at once.)
        crate::users::check_password(&new)?;
        let removed = remove_tokens.then(|| m3.users.remove_all_tokens(&n3));
        m3.users.new_password(&n3, &new).map(|t| (t, removed))
    })
    .await;
    match res.unwrap_or_else(|| Err(anyhow::anyhow!("busy, try again"))) {
        // Signed out everywhere; stay signed in on this browser.
        Ok((t, removed)) => {
            let tokens = match &removed {
                Some(Ok(n)) => format!("; {n} API token(s) removed"),
                Some(Err(e)) => format!("; its API tokens couldn't be removed: {e:#}"),
                None => String::new(),
            };
            tracing::info!(target: "access", "{name:?} changed their password (signed out everywhere else{tokens})");
            let removed = match removed {
                Some(Ok(n)) => json!(n),
                Some(Err(e)) => json!(format!("{e:#}")),
                None => json!(null),
            };
            ([(header::SET_COOKIE, session_cookie(&t, true, https(&headers)))], Json(json!({ "ok": true, "tokens_removed": removed }))).into_response()
        }
        Err(e) => bad(e),
    }
}

async fn users_list(State(m): App) -> Response {
    Json(m.users.list()).into_response()
}

#[derive(Deserialize)]
struct UserReq {
    #[serde(default)]
    username: String,
    #[serde(default)]
    password: String,
    role: Option<crate::users::Role>,
    cameras: Option<Vec<String>>,
    /// May confirm who faces are (`User::faces`); new accounts: on.
    faces: Option<bool>,
    /// When the account's access ends (RFC 3339; "": never). Left out: unchanged.
    expires: Option<String>,
    /// The administrator's own password (`admin_again`).
    #[serde(default)]
    your_password: String,
}

/// What only needs the administrator's password.
#[derive(Deserialize, Default)]
struct AdminReq {
    #[serde(default)]
    your_password: String,
}

/// An administrator's own password, asked for again before accounts are made, changed or deleted: an administrator's
/// session that somebody else got hold of must not make a way in that outlasts it.
struct Admin {
    name: String,
    addr: std::net::SocketAddr,
    headers: axum::http::HeaderMap,
}

impl axum::extract::FromRequestParts<Arc<Manager>> for Admin {
    type Rejection = Response;
    async fn from_request_parts(p: &mut axum::http::request::Parts, _: &Arc<Manager>) -> Result<Self, Response> {
        let user = p.extensions.get::<CurrentUser>().map(|u| u.0.username.clone());
        let addr = p.extensions.get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|a| a.0);
        match user.zip(addr) {
            Some((name, addr)) => Ok(Admin { name, addr, headers: p.headers.clone() }),
            None => Err(err(StatusCode::UNAUTHORIZED, "sign in first")),
        }
    }
}

impl Admin {
    async fn password_again(&self, m: &Arc<Manager>, password: &str) -> Result<(), Response> {
        password_again(m, self.addr, &self.headers, &self.name, password, "that isn't your password").await
    }
}

/// `UserReq::expires` read: Some(None) clears it, Some(Some(t)) sets it.
fn expiry_of(r: &UserReq) -> Result<Option<Option<crate::clock::DateTime<crate::clock::Utc>>>, &'static str> {
    match r.expires.as_deref().map(str::trim) {
        None => Ok(None),
        Some("") => Ok(Some(None)),
        Some(t) => crate::clock::DateTime::parse_from_rfc3339(t).map(|d| Some(Some(d.with_timezone(&crate::clock::Utc)))).map_err(|_| "the end date isn't a date"),
    }
}

async fn users_create(State(m): App, admin: Admin, Json(r): Json<UserReq>) -> Response {
    if let Err(res) = admin.password_again(&m, &r.your_password).await {
        return res;
    }
    let expires = match expiry_of(&r) {
        Ok(e) => e.flatten(),
        Err(e) => return err(StatusCode::BAD_REQUEST, e),
    };
    match m.users.create(&r.username, &r.password, r.role.unwrap_or(crate::users::Role::Viewer), r.cameras.unwrap_or_default()) {
        Ok(()) => {
            if r.faces == Some(false) {
                let _ = m.users.update(r.username.trim(), None, None, None, Some(false));
            }
            if expires.is_some()
                && let Err(e) = m.users.set_expiry(r.username.trim(), expires)
            {
                return bad(e);
            }
            tracing::info!(target: "access", "user {:?} created ({}) by {:?}", r.username.trim(), r.role.unwrap_or(crate::users::Role::Viewer).name(), admin.name);
            Json(json!({ "ok": true })).into_response()
        }
        Err(e) => bad(e),
    }
}

async fn users_update(State(m): App, Path(name): Path<String>, admin: Admin, Json(r): Json<UserReq>) -> Response {
    if let Err(res) = admin.password_again(&m, &r.your_password).await {
        return res;
    }
    let expires = match expiry_of(&r) {
        Ok(e) => e,
        Err(e) => return err(StatusCode::BAD_REQUEST, e),
    };
    // (First, so a refused date changes nothing else.)
    if let Some(e) = expires
        && let Err(e) = m.users.set_expiry(&name, e)
    {
        return bad(e);
    }
    let pw = (!r.password.is_empty()).then_some(r.password.as_str());
    let what = [
        r.role.map(|x| format!("access: {}", x.name())),
        r.cameras.as_ref().map(|_| "cameras".to_string()),
        pw.map(|_| "password".to_string()),
        r.faces.map(|f| format!("confirm faces: {}", if f { "yes" } else { "no" })),
        expires.map(|e| format!("access ends: {}", e.map(|t| t.to_rfc3339()).unwrap_or_else(|| "never".into()))),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(", ");
    match m.users.update(&name, r.role, r.cameras, pw, r.faces) {
        Ok(()) => {
            tracing::info!(target: "access", "user {name:?} changed ({what}) by {:?}", admin.name);
            Json(json!({ "ok": true })).into_response()
        }
        Err(e) => bad(e),
    }
}

async fn users_delete(State(m): App, Path(name): Path<String>, admin: Admin, r: Option<Json<AdminReq>>) -> Response {
    if admin.name == name {
        return err(StatusCode::BAD_REQUEST, "you can't delete your own account while signed in with it");
    }
    if let Err(res) = admin.password_again(&m, &r.unwrap_or_default().your_password).await {
        return res;
    }
    match m.users.delete(&name) {
        Ok(()) => {
            tracing::info!(target: "access", "user {name:?} deleted by {:?}", admin.name);
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => bad(e),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_camera_that_takes_its_time_is_no_slow_drive() {
        use axum::http::Method;
        // Testing a camera (each new one), its own settings, moving it, another GAZE, making a video …
        for (method, path) in [
            (Method::POST, "/api/probe"),
            (Method::POST, "/api/camera-find"),
            (Method::GET, "/api/cameras/front/device"),
            (Method::GET, "/api/cameras/front/ptz/presets"),
            (Method::GET, "/remote/0/yard/frame.jpg"),
            (Method::GET, "/snapshot/front"),
            (Method::GET, "/media/front/play/rec/front_2026-12-26_04-52-25Z.mp4"),
            (Method::GET, "/api/export"),
            (Method::GET, "/api/cases/7/export"),
            (Method::GET, "/api/cases/export"),
            (Method::GET, "/api/logs/report"),
            (Method::GET, "/api/update/releases"),
        ] {
            assert!(super::takes_its_time(&method, path), "{method} {path}");
        }
        // … but what GAZE reads itself should be quick, whatever the camera is called.
        for path in
            ["/api/timeline", "/api/recordings", "/api/status", "/api/cameras", "/api/storage", "/media/device/rec/a.mp4", "/media/export/events/a.jpg", "/api/logs", "/api/cases"]
        {
            assert!(!super::takes_its_time(&Method::GET, path), "{path}");
        }
    }

    #[test]
    fn statistics_camera_choice() {
        // None (or only commas and spaces): every camera the account may see; else just those named.
        assert_eq!(super::chosen_cameras(None), None);
        assert_eq!(super::chosen_cameras(Some("")), None);
        assert_eq!(super::chosen_cameras(Some(" , ")), None);
        assert_eq!(super::chosen_cameras(Some("yard")), Some(vec!["yard".to_string()]));
        assert_eq!(super::chosen_cameras(Some("yard, garage,")), Some(vec!["yard".to_string(), "garage".to_string()]));
    }

    #[test]
    fn status_changes_are_sent_as_small_patches_that_rebuild_the_whole() {
        use serde_json::json;
        // The page applies a patch like this (applyPatch in app.js): objects by key, lists with an id by id.
        fn apply(t: &serde_json::Value, p: &serde_json::Value) -> serde_json::Value {
            use serde_json::Value;
            if let Some(ids) = p.get("~ids").and_then(|x| x.as_array()) {
                let old: Vec<Value> = t.as_array().cloned().unwrap_or_default();
                return Value::Array(
                    ids.iter()
                        .map(|id| {
                            let id = id.as_str().unwrap();
                            let set = p["~set"].get(id);
                            match old.iter().find(|o| o["id"] == id) {
                                Some(b) => set.map(|s| apply(b, s)).unwrap_or(b.clone()),
                                None => set.cloned().unwrap_or(Value::Null),
                            }
                        })
                        .collect(),
                );
            }
            match (t, p) {
                (_, Value::Object(po)) => {
                    let mut out = if let Value::Object(to) = t { to.clone() } else { Default::default() };
                    for (k, v) in po {
                        let cur = out.get(k).cloned().unwrap_or(Value::Null);
                        out.insert(k.clone(), apply(&cur, v));
                    }
                    Value::Object(out)
                }
                _ => p.clone(),
            }
        }
        let a = json!({"name": "GAZE", "uptime": 1, "cameras": [{"id": "a", "fps": 5, "rec": {"state": "recording"}}, {"id": "b", "fps": 5}], "tags": ["x"], "gone": 1});
        let b = json!({"name": "GAZE", "uptime": 2, "cameras": [{"id": "a", "fps": 6, "rec": {"state": "recording"}}, {"id": "b", "fps": 5}, {"id": "c", "fps": 1}], "tags": ["x", "y"]});
        let p = json_patch(&a, &b).expect("something changed");
        // Only what changed is in it: not the name, not camera b.
        assert!(p.get("name").is_none() && p["cameras"]["~set"].get("b").is_none(), "{p}");
        assert_eq!(p["cameras"]["~set"]["a"], json!({"fps": 6}));
        assert_eq!(p["cameras"]["~set"]["c"], json!({"id": "c", "fps": 1}), "a new camera whole");
        let rebuilt = apply(&a, &p);
        // (A key that went away comes back as null.)
        assert_eq!(rebuilt["cameras"], b["cameras"]);
        assert_eq!(rebuilt["tags"], b["tags"]);
        assert_eq!(rebuilt["uptime"], 2);
        assert_eq!(rebuilt["gone"], serde_json::Value::Null);
        assert!(json_patch(&b, &b).is_none(), "nothing changed: nothing sent");
        // A camera going away and the order changing.
        let c = json!({"cameras": [{"id": "c", "fps": 1}, {"id": "a", "fps": 6}]});
        let moved = apply(&b, &json_patch(&b, &json!({"cameras": c["cameras"]})).unwrap());
        let ids: Vec<&str> = moved["cameras"].as_array().unwrap().iter().map(|x| x["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["c", "a"], "the new order, and b is gone");
        assert_eq!(moved["cameras"][1]["fps"], 6);
    }

    #[test]
    fn camera_ids_are_found_in_every_camera_path() {
        // The sign-in check keeps a restricted account away from other cameras on all these.
        for (p, want) in [
            ("/api/cameras/front/ptz/move", "front"),
            ("/api/scrub/front", "front"),
            ("/api/hls/front/main", "front"),
            ("/api/hls-file/front/rec/x.mp4.m3u8", "front"),
            ("/media/front/rec/x.mp4", "front"),
            ("/live/front/stream.mjpeg", "front"),
            ("/snapshot/front", "front"),
        ] {
            assert_eq!(camera_in_path(p), Some(want), "{p}");
        }
        assert_eq!(camera_in_path("/api/status"), None);
        assert_eq!(camera_in_path("/api/cases/c1/items"), None);
    }

    /// Every route with a path parameter is either covered by the central
    /// camera check (`camera_in_path`) or has been reviewed by a person and is
    /// listed here. A new parameterised route fails this test until someone
    /// decides which it is (see docs/SECURITY-CHECKLIST.md): that is the point.
    #[test]
    fn confirming_faces_is_its_own_permission() {
        let (post, get) = (axum::http::Method::POST, axum::http::Method::GET);
        assert!(faces_path(&post, "/api/known/abc/learn") && faces_path(&post, "/api/known/none/learn") && faces_path(&post, "/api/known"));
        assert!(!faces_path(&get, "/api/known/abc/learn"), "only teaching");
        assert!(!faces_path(&post, "/api/known/abc/photo") && !faces_path(&post, "/api/known/abc/x/learn"), "not photos or other paths");
        assert!(!faces_path(&post, "/api/known-inbox/dismiss"), "hiding is for every camera: admins");
        // The role rule alone no longer lets operators teach: the permission does.
        assert!(!allowed(crate::users::Role::Operator, &post, "/api/known/abc/learn"));
    }

    #[test]
    fn operators_may_make_a_day_summary_but_viewers_only_watch_it() {
        use crate::users::Role::*;
        let (post, get) = (axum::http::Method::POST, axum::http::Method::GET);
        let p = "/api/cameras/front/synopsis";
        assert!(allowed(Admin, &post, p) && allowed(Operator, &post, p));
        assert!(!allowed(Viewer, &post, p));
        assert!(allowed(Viewer, &get, p) && allowed(Viewer, &get, "/api/cameras/front/synopsis/video"));
        // Making several at once (all cameras) is the same: operators yes, viewers no.
        assert!(allowed(Operator, &post, "/api/summaries/make") && !allowed(Viewer, &post, "/api/summaries/make"));
        assert!(allowed(Viewer, &get, "/api/summaries"));
        // Another camera route is not opened by this.
        assert!(!allowed(Operator, &post, "/api/cameras/front/something"));
    }

    #[test]
    fn parameterised_routes_are_covered_or_reviewed() {
        // Reviewed: the handler checks `visible(&user)` itself, or the route
        // does not carry camera data.
        const REVIEWED: &[&str] = &[
            "/api/archive/{id}",        // handler: visible()
            "/api/archive/{id}/{name}", // handler: visible()
            "/api/auth/tokens/{id}",    // the caller's own token
            "/api/desktop/pic/{name}",  // handler: desktop::picture_for_viewer (listed pictures of the account's cameras only)
            "/api/cases/{id}",          // cases: restricted accounts see only their cameras' items
            "/api/cases/{id}/export",
            "/api/cases/{id}/files/{name}",
            "/api/cases/{id}/items",
            "/api/cases/{id}/items/{item}",
            "/api/export/{id}",            // handler: download_for() = downloads::may_see (owner, visible cameras)
            "/api/downloads/{id}",         // handler: download_for()
            "/api/longlapse/{id}/capture", // handler: longlapse_entry() = camera_denied() on the entry's camera
            "/api/longlapse/{id}/video",
            "/api/longlapse/{id}/pic/{name}",
            "/api/longlapse/{id}/thumb/{name}",
            "/api/longlapse/{id}/videos/{name}",
            "/api/jobs/{id}/cancel", // admin-only
            "/api/known/{id}",       // people and vehicles, not camera data
            "/api/known/{id}/learn",
            "/api/known/{id}/photo",
            "/api/known/{id}/photo/{name}",
            "/api/preview/{token}",                   // admin-only (setup preview)
            "/api/cameras/{id}/package-empty",        // admin-only
            "/api/cameras/{id}/package-empty/{file}", // admin-only
            "/api/states/{id}",                       // writes: admin only (`allowed`)
            "/api/states/{id}/examples",              // handler: state_for() = visible() on the camera
            "/api/states/{id}/check",                 // handler: state_for() = visible() on the camera
            "/api/states/{id}/examples/{thumb}",      // handler: state_for() (read); delete: admin only
            "/api/states/{id}/history",               // handler: state_for() = visible() on the camera
            "/api/states/{id}/picture",               // handler: state_for() = visible() on the camera
            "/api/states/{id}/history/{pic}",         // handler: state_for()
            "/api/tts/downloads/{id}",                // admin-only
            "/api/users/{name}",                      // admin-only
            "/api/users/{name}/two-step-off",         // admin-only
            "/remote/{i}/{cam}/frame.jpg",            // handler refuses restricted accounts
            "/remote/{i}/{cam}/stream.mjpeg",         // handler refuses restricted accounts
        ];
        let src = include_str!("web.rs");
        let mut seen = 0;
        for chunk in src.split(".route(").skip(1) {
            let Some(path) = chunk.split('"').nth(1) else { continue };
            if !path.contains('{') || !path.starts_with('/') {
                continue;
            }
            seen += 1;
            let mut sample = String::new();
            let mut rest = path;
            while let Some(a) = rest.find('{') {
                sample.push_str(&rest[..a]);
                sample.push('x');
                rest = &rest[rest.find('}').unwrap() + 1..];
            }
            sample.push_str(rest);
            let covered = camera_in_path(&sample).is_some();
            let reviewed = REVIEWED.contains(&path);
            assert!(covered || reviewed, "route {path} takes a parameter but is neither covered by camera_in_path nor reviewed");
        }
        assert!(seen > 20, "the route scan found only {seen} routes: has the source layout changed?");
    }

    /// A new way into the account (an API token, the Windows Notifier's
    /// token, two-step sign-in on a phone) or a change to the password needs
    /// the password again, so a stolen session alone can't keep its access.
    #[test]
    fn new_ways_into_an_account_need_the_password_again() {
        let src = include_str!("web.rs");
        let makes = [
            "users.new_token",
            "users.finish_two_step",
            "users.stop_two_step",
            "notifier::package",
            "users.update",
            "users.new_password",
            "users.create",
            "users.delete",
            "users.set_expiry",
            "import_config_inner",
        ]
        .map(|n| format!("{n}("));
        let mut found = Vec::new();
        for chunk in src.split("\nasync fn ").skip(1) {
            let body = &chunk[..chunk.find("\n}\n").unwrap_or(chunk.len())];
            let name = body.split('(').next().unwrap_or_default();
            // (What `import_config` calls, once it has asked.)
            if name == "import_config_inner" {
                continue;
            }
            if makes.iter().any(|m| body.contains(m.as_str())) {
                assert!(body.contains("password_again("), "{name} makes a way into an account without asking for the password again");
                found.push(name.to_string());
            }
        }
        found.sort();
        let all = [
            "auth_password",
            "import_config",
            "notifier_download",
            "tokens_new",
            "two_step_finish",
            "two_step_off",
            "two_step_off_admin",
            "users_create",
            "users_delete",
            "users_update",
        ];
        assert_eq!(found, all);
    }

    /// Every route a browser can read, with `{…}` made a sample value.
    fn get_routes() -> Vec<(String, String)> {
        let src = include_str!("web.rs");
        let mut out = Vec::new();
        for chunk in src.split(".route(").skip(1) {
            let Some(path) = chunk.split('"').nth(1).filter(|p| p.starts_with('/')) else { continue };
            // The handlers given for this route (up to the route's closing bracket).
            let mut depth = 1;
            let end = chunk.char_indices().find_map(|(i, c)| {
                depth += match c {
                    '(' => 1,
                    ')' => -1,
                    _ => 0,
                };
                (depth == 0).then_some(i)
            });
            let methods = &chunk[..end.unwrap_or(chunk.len())];
            let reads = methods.match_indices("get(").any(|(i, _)| !methods[..i].ends_with(|c: char| c.is_alphanumeric() || c == '_'));
            if !reads {
                continue;
            }
            let mut sample = String::new();
            let mut rest = path;
            while let Some(a) = rest.find('{') {
                sample.push_str(&rest[..a]);
                sample.push('x');
                rest = &rest[rest.find('}').unwrap() + 1..];
            }
            sample.push_str(rest);
            out.push((path.to_string(), sample));
        }
        out
    }

    /// Reads are deny-by-default for accounts that aren't administrators:
    /// every route that can be read is decided — admin only, or listed in
    /// READS (and checked to show a restricted account only its cameras).
    #[test]
    fn every_read_route_is_admin_only_or_listed() {
        let routes = get_routes();
        assert!(routes.len() > 100, "the route scan found only {} routes: has the source layout changed?", routes.len());
        let open = [
            "/",
            "/app.js",
            "/scene.js",
            "/hls.min.js",
            "/app.css",
            "/logo.png",
            "/icon.png",
            "/favicon.png",
            "/manifest.webmanifest",
            "/sw.js",
            "/icon-192.png",
            "/icon-512.png",
            "/icon-maskable.png",
        ];
        for (path, sample) in &routes {
            let listed = READS.iter().any(|r| route_matches(r, sample));
            let admin = admin_path(sample);
            assert!(open.contains(&path.as_str()) || listed || admin, "GET {path} is neither admin only (admin_path) nor listed in READS: decide which");
            assert!(!(listed && admin), "GET {path} is listed in READS but admin only too");
        }
        // An entry that no route answers is left over.
        for r in READS {
            assert!(routes.iter().any(|(_, s)| route_matches(r, s)), "READS has {r}, which no route answers");
        }
    }

    #[test]
    fn browsers_are_named_as_people_know_them() {
        for (agent, name) in [
            ("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36 Edg/143.0.0.0", "Edge 143 on Windows"),
            ("Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:140.0) Gecko/20100101 Firefox/140.0", "Firefox 140 on Windows"),
            ("Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Mobile/15E148 Safari/604.1", "Safari 18 on an iPhone"),
            (
                "Mozilla/5.0 (Linux; Android 14; SM-S911B) AppleWebKit/537.36 (KHTML, like Gecko) SamsungBrowser/27.0 Chrome/125.0.0.0 Mobile Safari/537.36",
                "Samsung Internet 27 on Android",
            ),
            ("curl/8.5", "a browser"),
            ("", "a browser"),
        ] {
            assert_eq!(browser_name(agent), name);
        }
    }

    #[test]
    fn other_roles_read_only_what_is_listed() {
        use crate::users::Role::*;
        let get = axum::http::Method::GET;
        for p in [
            "/api/status",
            "/api/recordings",
            "/api/cameras/c1/motion",
            "/api/cameras/c1/synopsis/video",
            "/media/c1/rec/a.mp4",
            "/live/c1/frame.jpg",
            "/api/states/s1/history",
            "/api/auth/tokens",
            "/api/known-inbox",
        ] {
            assert!(allowed(Viewer, &get, p) && allowed(Operator, &get, p), "{p}");
        }
        for p in [
            "/api/settings",
            "/api/users",
            "/api/logs",
            "/api/system",
            "/api/cameras",
            "/api/cameras/c1/device",
            "/api/cameras/c1/log",
            "/api/cameras/c1/anything-new",
            "/api/anything-new",
            "/api/statusx",
            "/api/known-inboxes",
            "/api/cameras//motion",
        ] {
            assert!(!allowed(Viewer, &get, p) && !allowed(Operator, &get, p), "{p}");
            assert!(allowed(Admin, &get, p), "{p}");
        }
        assert!(route_matches("/api/plan/**", "/api/plan") && route_matches("/api/plan/**", "/api/plan/live") && !route_matches("/api/plan/**", "/api/planx"));
    }

    #[test]
    fn a_packed_page_is_gzipped_once_and_answers_not_modified() {
        use std::io::Read;
        let text = "console.log('hello');\n".repeat(200);
        let p = pack(&text);
        assert!(p.gz.len() < p.plain.len() / 5);
        let mut h = axum::http::HeaderMap::new();
        // A browser that takes gzip gets it, and it unpacks to the same text.
        h.insert(header::ACCEPT_ENCODING, HeaderValue::from_static("gzip, br"));
        let r = static_text(&h, &p, "text/javascript", "no-cache");
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(r.headers()[header::CONTENT_ENCODING], "gzip");
        let mut out = String::new();
        flate2::read::GzDecoder::new(&p.gz[..]).read_to_string(&mut out).unwrap();
        assert_eq!(out, text);
        // One that doesn't gets the text as it is.
        let r = static_text(&axum::http::HeaderMap::new(), &p, "text/javascript", "no-cache");
        assert!(r.headers().get(header::CONTENT_ENCODING).is_none());
        // One that already has this version gets 304.
        h.insert(header::IF_NONE_MATCH, HeaderValue::from_str(&p.etag).unwrap());
        assert_eq!(static_text(&h, &p, "text/javascript", "no-cache").status(), StatusCode::NOT_MODIFIED);
        // A changed file has another fingerprint.
        assert_ne!(pack("other").etag, p.etag);
    }
    use super::*;

    #[test]
    fn a_video_timelapse_uses_the_sub_stream_once_over() {
        let t0 = Local::now() - crate::clock::Duration::hours(2);
        let at = |m: i64| t0 + crate::clock::Duration::minutes(m);
        let seg = |a: i64, b: i64, kind: &'static str, stream: &'static str, name: &str| library::Segment {
            start: at(a),
            end: at(b),
            url: String::new(),
            name: name.into(),
            kind,
            stream,
            archived: false,
        };
        let dir = std::path::Path::new("/cam");
        let segs = vec![
            seg(0, 30, "recording", "main", "m1.mp4"),
            seg(0, 30, "sub", "sub", "s1.mp4"),
            // Overlaps the one before: only its new part.
            seg(20, 60, "recording", "sub", "s2.mp4"),
            seg(10, 12, "clip", "sub", "c.mp4"),
        ];
        let f = timelapse_footage(segs.clone(), dir, at(5), at(50), false);
        let names: Vec<_> = f.iter().map(|(p, ..)| p.file_name().unwrap().to_string_lossy().to_string()).collect();
        assert_eq!(names, ["s1.mp4", "s2.mp4"]);
        // The sub-stream copy lives in the timeline folder.
        assert_eq!(f[0].0, storage::timeline_dir(dir).join("s1.mp4"));
        // From 5 minutes into the first; the second from where the first ended, up to the end asked for.
        assert_eq!((f[0].1, f[0].2), (300.0, 1500.0));
        assert_eq!((f[1].1, f[1].2), (600.0, 1200.0));
        // No sub-stream at all: the main stream.
        let f = timelapse_footage(vec![seg(0, 30, "recording", "main", "m1.mp4")], dir, at(0), at(30), false);
        assert_eq!(f.len(), 1);
        // HD: the main stream only, even with a sub-stream there.
        let f = timelapse_footage(segs, dir, at(5), at(50), true);
        let names: Vec<_> = f.iter().map(|(p, ..)| p.file_name().unwrap().to_string_lossy().to_string()).collect();
        assert_eq!(names, ["m1.mp4"]);
    }

    fn req(method: &str, origin: Option<&str>, host: &str) -> Request {
        let mut b = axum::http::Request::builder().method(method).uri("/api/settings").header(header::HOST, host);
        if let Some(o) = origin {
            b = b.header(header::ORIGIN, o);
        }
        b.body(Body::empty()).unwrap()
    }

    #[test]
    fn other_sites_cannot_make_changes() {
        // GAZE's own page.
        assert!(!foreign_origin(&req("POST", Some("http://192.168.1.5:8080"), "192.168.1.5:8080")));
        assert!(!foreign_origin(&req("POST", Some("https://nvr.home"), "nvr.home:443")));
        assert!(!foreign_origin(&req("POST", Some("http://NVR.home"), "nvr.home")));
        // Another program's page on another port of the same computer.
        assert!(foreign_origin(&req("POST", Some("http://192.168.1.5:3000"), "192.168.1.5:8080")));
        assert!(foreign_origin(&req("POST", Some("http://evil.example"), "192.168.1.5:8080")));
        // HTTP/2: the address is in the request line.
        let h2 =
            axum::http::Request::builder().method("POST").uri("https://192.168.1.5:8443/api/x").header(header::ORIGIN, "https://192.168.1.5:8443").body(Body::empty()).unwrap();
        assert!(!foreign_origin(&h2));
        assert!(foreign_origin(&req("POST", Some("null"), "192.168.1.5:8080")));
        // Reading is fine; tools without a browser send no Origin.
        assert!(!foreign_origin(&req("GET", Some("http://evil.example"), "192.168.1.5:8080")));
        assert!(!foreign_origin(&req("POST", None, "192.168.1.5:8080")));
    }

    /// The plain (http) port: this computer is answered there, other devices
    /// are sent to the https address, and everyone is answered while https
    /// isn't working.
    #[test]
    fn plain_http_sends_other_devices_to_https() {
        let ip = |s: &str| Some(s.parse::<std::net::IpAddr>().unwrap());
        assert!(plain_http_answers(ip("127.0.0.1"), true), "the watchdog's check");
        assert!(plain_http_answers(ip("::1"), true));
        assert!(plain_http_answers(ip("::ffff:127.0.0.1"), true), "listening on [::]");
        assert!(!plain_http_answers(ip("192.168.1.20"), true));
        assert!(!plain_http_answers(ip("::ffff:192.168.1.20"), true));
        assert!(plain_http_answers(ip("192.168.1.20"), false), "https not working: nobody is locked out");
        let uri = |s: &str| s.parse::<axum::http::Uri>().unwrap();
        let at = |h: &str, port: u16, u: &str| https_location(Some(h), port, &uri(u));
        assert_eq!(at("192.168.1.5:8080", 8443, "/#x").as_deref(), Some("https://192.168.1.5:8443/"));
        assert_eq!(at("gaze-pc:8080", 8443, "/api/alerts?camera=front&n=5").as_deref(), Some("https://gaze-pc:8443/api/alerts?camera=front&n=5"));
        assert_eq!(at("gaze-pc", 443, "/live").as_deref(), Some("https://gaze-pc/live"));
        assert_eq!(at("[fe80::1]:8080", 8443, "/").as_deref(), Some("https://[fe80::1]:8443/"));
        for bad in ["", "evil.com/x", "a@b", "[fe80::1", "[]:80", "x y:80", "[::1]@evil:80", "fe80::1", "gaze:80x", "gaze:"] {
            assert_eq!(at(bad, 8443, "/"), None, "{bad:?}");
        }
        assert_eq!(https_location(None, 8443, &uri("/")), None);
    }

    /// What is open ends with the access it was opened with, and with nothing else.
    #[test]
    fn what_is_open_holds_only_as_long_as_its_access() {
        use crate::users::{Role::*, Users};
        let dir = std::env::temp_dir().join(format!("nvr-open-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let u = Users::open(&dir);
        u.setup("open-admin", "a good password").unwrap();
        u.create("vera", "another password", Operator, vec!["front".into(), "back".into()]).unwrap();
        let get = axum::http::Method::GET;
        let session = u.new_session("vera", false);
        let (token_id, token) = u.new_token("vera", "another GAZE").unwrap();
        let ways = || [Way::Session(session.clone()), Way::Token(token.clone())];
        let then = u.session_user(&session).unwrap();
        let holds = |way: &Way, path: &str| still_holds(&u, &dir, way, &get, path, Some(&then));
        let all = ["/live/front/video", "/live/back/audio.mp3", "/live/back/stream.mp4", "/api/cameras/front/talk", "/api/live/ws", "/overview.mjpeg"];
        for w in &ways() {
            assert!(all.iter().all(|p| holds(w, p)));
            assert!(!holds(w, "/live/garage/video"), "never had it");
        }
        // Another camera as well, or one less: a camera's own video goes on while it may be seen. What shows several starts anew.
        u.update("vera", None, Some(vec!["front".into(), "garage".into()]), None, None).unwrap();
        for w in &ways() {
            assert!(holds(w, "/live/front/video") && holds(w, "/live/front/stream.mp4") && holds(w, "/api/cameras/front/talk"));
            assert!(!holds(w, "/live/back/audio.mp3") && !holds(w, "/live/back/stream.mp4"));
            assert!(!holds(w, "/api/live/ws") && !holds(w, "/overview.mjpeg"));
        }
        u.update("vera", None, Some(vec!["front".into(), "back".into()]), None, None).unwrap();
        // A lower role: watching goes on, talking doesn't.
        u.update("vera", Some(Viewer), None, None, None).unwrap();
        assert!(ways().iter().all(|w| holds(w, "/live/front/video") && !holds(w, "/api/cameras/front/talk") && !holds(w, "/api/live/ws")));
        u.update("vera", Some(Operator), None, None, None).unwrap();
        assert!(ways().iter().all(|w| all.iter().all(|p| holds(w, p))));
        // Whether it may name faces, and its own layout, change nothing here.
        u.update("vera", None, None, None, Some(false)).unwrap();
        u.set_layout("vera", "desktop", Default::default()).unwrap();
        assert!(ways().iter().all(|w| all.iter().all(|p| holds(w, p))));
        // Its last day has passed; moved on again, it is let in again.
        u.set_expiry("vera", Some(crate::clock::Utc::now() - crate::clock::Duration::seconds(1))).unwrap();
        assert!(!ways().iter().any(|w| holds(w, "/live/front/video")));
        u.set_expiry("vera", None).unwrap();
        assert!(ways().iter().all(|w| holds(w, "/live/front/video")));
        // Signed out: that sign-in only.
        let second = Way::Session(u.new_session("vera", false));
        u.logout(&session);
        assert!(!holds(&Way::Session(session.clone()), "/live/front/video"));
        assert!(holds(&second, "/live/front/video") && holds(&Way::Token(token.clone()), "/live/front/video"));
        // A new password: every sign-in; its tokens go on (another GAZE may record with one) until they are removed.
        u.update("vera", None, None, Some("a third password"), None).unwrap();
        assert!(!holds(&second, "/live/front/video") && holds(&Way::Token(token.clone()), "/live/front/stream.mp4"));
        u.remove_token("vera", &token_id).unwrap();
        assert!(!holds(&Way::Token(token.clone()), "/live/front/stream.mp4"));
        // Deleted.
        let last = Way::Session(u.new_session("vera", false));
        assert!(holds(&last, "/live/front/video"));
        u.delete("vera").unwrap();
        assert!(!holds(&last, "/live/front/video"));
        // Private links: the overview's key the overview, a camera's its picture; a new key ends them all.
        let (key, front) = (crate::overview::key(&dir, false), crate::overview::camera_key(&dir, "front"));
        let link = |k: &str, path: &str| still_holds(&u, &dir, &Way::Link(k.to_string()), &get, path, None);
        assert!(link(&key, "/overview.mjpeg") && link(&key, "/overview.jpg") && link(&front, "/live/front/stream.mjpeg") && link(&front, "/live/front/frame.jpg"));
        assert!(!link(&key, "/live/front/stream.mjpeg") && !link(&front, "/live/back/stream.mjpeg") && !link(&front, "/overview.mjpeg"));
        assert!(!link(&front, "/live/front/video") && !link(&front, "/live/front/audio.mp3") && !link(&key, "/api/status") && !link("", "/overview.mjpeg"));
        crate::overview::key(&dir, true);
        assert!(!link(&key, "/overview.mjpeg") && !link(&front, "/live/front/stream.mjpeg"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Every address that goes on until its watcher leaves ends with their access: the moving pictures and the
    /// sound in `goes_on`, the WebSockets by asking `Access` themselves. Nothing that ends by itself is cut.
    #[test]
    fn everything_that_stays_open_watches_its_access() {
        let src = include_str!("web.rs");
        let src = &src[..src.find("\nmod tests {").unwrap()];
        let route_of = |handler: &str| {
            let at = src.find(&format!("get({handler})")).unwrap_or_else(|| panic!("no route for {handler}"));
            src[..at].rsplit(".route(\"").next().unwrap().split('"').next().unwrap().replace("{i}", "0").replace("{", "").replace("}", "")
        };
        let (mut sockets, mut pictures) = (Vec::new(), Vec::new());
        for chunk in src.split("\nasync fn ").skip(1) {
            let body = &chunk[..chunk.find("\n}\n").unwrap_or(chunk.len())];
            let name = body.split('(').next().unwrap_or_default();
            if body.contains("ws: WebSocketUpgrade") {
                assert!(
                    body.contains("access: axum::Extension<Access>") && (body.contains("access.0.ended()") || body.contains("access.0,")),
                    "{name} doesn't end with its access"
                );
                sockets.push(name);
            } else if body.contains("mjpeg_response(") {
                assert!(goes_on(&route_of(name)), "{name} goes on after its access has ended: add it to goes_on");
                pictures.push(name);
            }
        }
        sockets.sort();
        pictures.sort();
        assert_eq!(sockets, ["live_video_ws", "live_ws", "talk_ws"]);
        assert_eq!(pictures, ["live_mjpeg", "overview_mjpeg", "preview_stream"]);
        for (path, on) in [
            (route_of("remote_mjpeg"), true),
            (route_of("live_audio"), true),
            (route_of("live_stream_mp4"), true),
            (route_of("live_frame"), false),
            ("/overview.jpg".into(), false),
            ("/api/export".into(), false),
            ("/media/front/rec/front_2026-12-26_04-52-25Z.mp4".into(), false),
            ("/api/cases/7/export".into(), false),
            ("/api/downloads/3/file".into(), false),
            ("/api/hls-file/front/rec/a.mp4".into(), false),
        ] {
            assert_eq!(goes_on(&path), on, "{path}");
        }
    }

    /// The one camera-access rule: an account limited to some cameras is
    /// refused (403) on any other; an unrestricted account and no account
    /// (open paths) are not stopped here.
    #[test]
    fn a_restricted_account_is_refused_on_other_cameras() {
        let user = |cams: &[&str]| -> Option<axum::Extension<CurrentUser>> {
            let u: crate::users::User = serde_json::from_value(json!({"username": "v", "role": "viewer", "cameras": cams})).unwrap();
            Some(axum::Extension(CurrentUser(Arc::new(u))))
        };
        let restricted = user(&["front"]);
        assert!(camera_denied(&restricted, "front").is_none());
        let denied = camera_denied(&restricted, "garage").expect("other camera refused");
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);
        // A prefix or a longer name is not the same camera.
        assert!(camera_denied(&restricted, "fron").is_some());
        assert!(camera_denied(&restricted, "front2").is_some());
        assert!(camera_denied(&restricted, "").is_some());
        // No restriction listed: all cameras. Not signed in: decided elsewhere.
        assert!(camera_denied(&user(&[]), "garage").is_none());
        assert!(camera_denied(&None, "garage").is_none());
    }

    #[test]
    fn only_a_proxy_on_this_computer_is_believed_and_its_last_address_counts() {
        let from = |peer: &str, xff: &[&str]| {
            let mut h = axum::http::HeaderMap::new();
            for v in xff {
                h.append("x-forwarded-for", HeaderValue::from_str(v).unwrap());
            }
            client_ip(format!("{peer}:5000").parse().unwrap(), &h).to_string()
        };
        // No proxy: the connection's own address; the header means nothing.
        assert_eq!(from("203.0.113.9", &["6.6.6.6"]), "203.0.113.9");
        // A proxy on this computer: the address it saw, even if the visitor
        // sent others first (a proxy that adds puts its own at the end).
        assert_eq!(from("127.0.0.1", &["198.51.100.4"]), "198.51.100.4");
        assert_eq!(from("127.0.0.1", &["6.6.6.6, 7.7.7.7, 198.51.100.4"]), "198.51.100.4");
        assert_eq!(from("127.0.0.1", &["6.6.6.6", "198.51.100.4"]), "198.51.100.4");
        // Rubbish falls back to the connection's address.
        assert_eq!(from("127.0.0.1", &["not-an-address"]), "127.0.0.1");
    }

    #[test]
    fn a_segment_in_deep_storage_is_read_from_there() {
        let seg = |kind: &'static str, archived: bool| library::Segment {
            start: Local::now(),
            end: Local::now(),
            url: "media/c/rec/a.mp4".into(),
            name: "a.mp4".into(),
            kind,
            stream: "main",
            archived,
        };
        let local = std::path::PathBuf::from("/data/recordings/Front");
        let deep = std::path::PathBuf::from("/nas/cameras/Front");
        storage::set_archive(&local, Some(deep.clone()));
        // Footage still on the local disk, and a timeline copy: where they always were.
        assert_eq!(segment_path(&local, &seg("recording", false)), local.join("a.mp4"));
        assert_eq!(segment_path(&local, &seg("sub", false)), storage::timeline_dir(&local).join("a.mp4"));
        // Footage that moved: the deep folder (this was the bug: the local folder was used).
        assert_eq!(segment_path(&local, &seg("recording", true)), deep.join("a.mp4"));
        // A camera with no deep folder registered: nothing to redirect to.
        let other = std::path::PathBuf::from("/data/recordings/Other");
        assert_eq!(segment_path(&other, &seg("recording", true)), other.join("a.mp4"));
        storage::set_archive(&local, None);
    }

    #[test]
    fn a_limited_account_sees_only_its_cameras_on_the_plan() {
        use crate::plan::{Link, Plan, PlanCamera};
        let cam = |id: &str| PlanCamera { id: id.into(), x: 0.5, y: 0.5, rotation_deg: 0.0, fov_deg: 90.0, range_m: 15.0, calib: None, size: 1.0 };
        let link = |a: &str, b: &str| Link { a: a.into(), b: b.into(), travel_seconds: None };
        let plan = Plan { cameras: vec![cam("front"), cam("back"), cam("gate")], links: vec![link("front", "back"), link("back", "gate")], ..Default::default() };
        let all = restrict_plan(plan.clone(), None);
        assert_eq!((all.cameras.len(), all.links.len()), (3, 2));
        let two = restrict_plan(plan.clone(), Some(vec!["front".into(), "back".into()]));
        assert_eq!(two.cameras.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), vec!["front", "back"]);
        assert_eq!(two.links.len(), 1, "a link to a camera they can't see is dropped");
        let one = restrict_plan(plan.clone(), Some(vec!["gate".into()]));
        assert_eq!((one.cameras.len(), one.links.len()), (1, 0));
        // The settings travel with it (they hold no camera data); the picture is shared.
        assert_eq!(one.tuning, plan.tuning);
    }

    #[test]
    fn viewers_can_load_previews_but_not_settings() {
        use crate::users::Role::*;
        let post = axum::http::Method::POST;
        assert!(!allowed(Viewer, &post, "/api/settings"));
        // Only an administrator may restart GAZE (recording stops while it does).
        assert!(allowed(Admin, &post, "/api/restart"));
        assert!(!allowed(Operator, &post, "/api/restart"));
        assert!(!allowed(Viewer, &post, "/api/restart"));
        assert!(!allowed(Operator, &axum::http::Method::GET, "/api/cameras"));
        assert!(!allowed(Operator, &axum::http::Method::POST, "/api/cameras/a/copy"));
        assert!(!allowed(Viewer, &axum::http::Method::POST, "/api/cameras/a/copy"));
        // Only administrators delete footage.
        let del = axum::http::Method::DELETE;
        assert!(!allowed(Operator, &del, "/api/cameras/front/events/ev-1"));
        assert!(!allowed(Operator, &del, "/api/cameras/front/recordings/a.mp4"));
        assert!(allowed(Admin, &del, "/api/cameras/front/events/ev-1"));
        assert!(allowed(Operator, &post, "/api/cameras/front/ptz/stop"));
    }
}
