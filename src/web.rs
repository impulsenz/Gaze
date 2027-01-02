//! HTTP interface: the web UI, JSON API, live video and file playback. Here: which address goes where (`router`), the
//! answers they share, and the page's own files. What the addresses do is in `web/`, one file for each feature; they see
//! each other's functions through this one (`use super::*`).

#![allow(clippy::result_large_err)] // an `Err` is often the answer to send: made once, not passed around

use crate::address::mask_url;
use crate::clock::{DateTime, Local, NaiveTime};
use crate::config::{CameraConfig, Config, DashboardConfig};
use crate::ffmpeg;
use crate::library::{self, Query as LibQuery, segment_path};
use crate::live::Quality;
use crate::logs::{self, LogQuery};
use crate::manager::{Manager, SettingsUpdate};
use crate::storage;
use crate::sync::MutexExt;
use crate::users::sees;
use axum::{
    Extension, Json, Router,
    body::{Body, Bytes},
    extract::{
        ConnectInfo, DefaultBodyLimit, Path, Query, Request, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post, put},
};
use base64::Engine;
use serde::Deserialize;
use serde_json::json;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tower::ServiceExt;
use tower_http::services::ServeFile;

mod access;
mod accounts;
mod alerts;
mod cameras;
mod cases;
mod exports;
mod faults;
mod insights;
mod live;
mod longlapse;
mod media;
mod notices;
mod people;
mod settings;
mod setup;
mod speak;
mod states;
mod status;
mod system;

#[cfg(test)]
mod tests;

use access::*;
use accounts::*;
use alerts::*;
use cameras::*;
use cases::*;
use exports::*;
use faults::*;
use insights::*;
use live::*;
use longlapse::*;
use media::*;
use notices::*;
use people::*;
use settings::*;
use setup::*;
use speak::*;
use states::*;
use status::*;
use system::*;

// What the rest of GAZE asks for.
pub use access::https_only;
pub use status::{all_disks, local_addresses};

type App = State<Arc<Manager>>;

pub fn router(mgr: Arc<Manager>) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/app.js", get(|h: HeaderMap| async move { static_text(&h, &APP_JS, "text/javascript; charset=utf-8", "no-cache") }))
        .route("/scene.js", get(|h: HeaderMap| async move { static_text(&h, &SCENE_JS, "text/javascript; charset=utf-8", "no-cache") }))
        // hls.js 1.5.20 (Apache-2.0, see static/vendor/hls.js-LICENSE.txt):
        // plays the recordings as one continuous stream.
        .route("/hls.min.js", get(|h: HeaderMap| async move { static_text(&h, &HLS_JS, "text/javascript; charset=utf-8", "public, max-age=86400") }))
        .route("/settings-index.json", get(|h: HeaderMap| async move { static_text(&h, &SETTINGS_INDEX, "application/json", "no-cache") }))
        .route("/camera-brands.json", get(|h: HeaderMap| async move { static_text(&h, &CAMERA_BRANDS, "application/json", "no-cache") }))
        .route("/app.css", get(|h: HeaderMap| async move { static_text(&h, &APP_CSS, "text/css; charset=utf-8", "no-cache") }))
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
        .route("/api/known/{id}/photo", post(known_photo).layer(DefaultBodyLimit::max(25 * 1024 * 1024)))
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
        .route("/api/plan/image", get(plan_image).post(plan_image_set).delete(plan_image_delete).layer(DefaultBodyLimit::max(crate::plan::MAX_IMAGE_BYTES + 1024)))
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
        .route("/api/states/{id}/recent", get(states_recent))
        .route("/api/states/{id}/recent/{file}", get(states_recent_pic))
        .route("/api/states/{id}/sort", post(states_sort))
        .route("/api/states/{id}/collect", post(states_collect))
        .route("/api/things", get(things_list).post(things_create))
        .route("/api/things/{id}", put(things_update))
        .route("/api/things/{id}/teach", post(things_teach))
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
        .route("/api/desktop-shortcut", post(desktop_shortcut))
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
        .route("/api/config/import/check", post(import_check))
        .route("/api/config/import", post(import_config).layer(DefaultBodyLimit::disable()))
        .route("/api/cameras", get(list_cameras).post(add_camera))
        .route("/api/cameras/{id}", put(update_camera).delete(delete_camera))
        .route("/api/cameras/{id}/copy", post(copy_camera))
        .route("/api/cameras/{id}/pause", post(pause))
        .route("/api/cameras/{id}/private", post(private))
        .route("/api/cameras/{id}/ptz/move", post(ptz_move))
        .route("/api/cameras/{id}/package-status", get(package_status))
        .route("/api/cameras/{id}/parcel-history", get(parcel_history))
        .route("/api/cameras/{id}/parcel-answer", post(parcel_answer))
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
        .route("/api/cameras/{id}/say/ready", post(say_ready))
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
        .route("/api/remotes", get(remotes_list).post(remotes_save))
        .route("/api/remotes/{id}", axum::routing::delete(remotes_delete))
        .route("/api/remotes/{id}/camera", post(remotes_camera))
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
        .route("/api/home/ws", get(home_ws))
        .route("/api/hls/{id}/{stream}", get(hls_playlist))
        .route("/api/hls-file/{id}/{kind}/{name}", get(hls_file_playlist))
        .route("/media/{id}/rec/{name}", get(serve_recording))
        .route("/media/{id}/events/{name}", get(serve_event_file))
        .route("/media/{id}/alert/{event}", get(phone_video))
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
        .route("/live/{id}/stream.ts", get(live_stream_ts))
        .route("/api/streams", get(streams_get))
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

/// It should have worked: something is wrong on this computer.
fn failed(e: impl Into<anyhow::Error>) -> Response {
    err(StatusCode::INTERNAL_SERVER_ERROR, format!("{:#}", e.into()))
}

fn no_camera() -> Response {
    err(StatusCode::NOT_FOUND, "camera not found")
}

/// It is done, and there is nothing more to say.
fn done() -> Response {
    Json(json!({"ok": true})).into_response()
}

macro_rules! camera {
    ($m:expr, $id:expr) => {
        match $m.camera(&$id) {
            Some(c) => c,
            None => return no_camera(),
        }
    };
}
// (For the files in web/ too.)
use camera;

/// Identifies this run of GAZE (its start time): a restart or an update
/// gives a new one, and every open page then reloads itself.
pub fn boot_id() -> u64 {
    static ID: std::sync::LazyLock<u64> = std::sync::LazyLock::new(|| std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_millis() as u64));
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
fn static_text(h: &HeaderMap, p: &Packed, ctype: &'static str, cache: &'static str) -> Response {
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
async fn index(h: HeaderMap) -> Response {
    static PAGE: std::sync::LazyLock<Packed> = std::sync::LazyLock::new(|| {
        let v = env!("CARGO_PKG_VERSION");
        // The pictures too (cached a day): a new icon shows at once after an update.
        let mut page = include_str!("../static/index.html")
            .replace("href=\"app.css\"", &format!("href=\"app.css?v={v}\""))
            .replace("src=\"app.js\"", &format!("src=\"app.js?v={v}\""))
            .replace("src=\"scene.js\"", &format!("src=\"scene.js?v={v}\""));
        for f in ["icon.png", "favicon.png", "icon-192.png"] {
            page = page.replace(&format!("=\"{f}\""), &format!("=\"{f}?v={v}\""));
        }
        // Which build this page is: a browser that last ran another one wipes what it kept (app.js, `wipeAfterUpdate`).
        page = page.replacen("<html lang=\"en\">", &format!("<html lang=\"en\" data-build=\"{v}\">"), 1);
        pack(&page)
    });
    static_text(&h, &PAGE, "text/html; charset=utf-8", "no-cache")
}
