//! Notifications: trying them, quiet for a while, and the Windows ones (this computer's tray icon, GAZE Windows
//! Notifier on others).

use super::*;

/// Send a test notification (with the newest alert picture, if any), using
/// the settings in the request (so they can be tried before saving).
pub(super) async fn notify_test(State(m): App, Json(mut n): Json<crate::config::NotifyConfig>) -> Response {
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
    let title = format!("{}: test notification", m.config().server.name);
    let body = if picture.is_some() { "Notifications work. This is the newest alert picture." } else { "Notifications work." };
    let msg = crate::notify::Message { click: n.address(), picture, ..crate::notify::Message::new(title, body.into(), "white_check_mark") };
    match crate::notify::send_now(&n, msg, newest.map(|(c, e)| format!("{}~{}", c.cfg.id, e.id))).await {
        Ok(()) => Json(json!({"ok": true, "message": "Sent — check your phone"})).into_response(),
        Err(e) => bad(e),
    }
}

#[derive(Deserialize)]
pub(super) struct TestKindQuery {
    kind: String,
}

/// Settings → Notifications → Test for one kind, with the page's (maybe unsaved) choices.
pub(super) async fn notify_test_kind(State(m): App, Query(q): Query<TestKindQuery>, Json(mut n): Json<crate::config::NotifyConfig>) -> Response {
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
pub(super) async fn notify_digest_test(State(m): App) -> Response {
    match crate::digest::send(&m, Local::now()).await {
        Ok(n) => Json(json!({"ok": true, "message": format!("Sent: {} in the last 24 hours", if n == 1 { "1 alert".to_string() } else { format!("{n} alerts") })})).into_response(),
        Err(e) => bad(e),
    }
}

pub(super) async fn notify_status() -> Response {
    Json(crate::notify::STATUS.locked().clone()).into_response()
}

/// Send a made-up alert to a webhook, to try it.
pub(super) async fn webhook_test(State(m): App, Json(h): Json<crate::config::Webhook>) -> Response {
    let cam = m.config().cameras.first().map(|c| (c.id.clone(), c.name.clone())).unwrap_or_default();
    let body = json!({"event": "test", "id": "test", "camera": cam.0, "camera_name": cam.1, "start": Local::now(), "end": Local::now(),
        "labels": [{"label": "person", "score": 0.9}], "what": "person", "notes": ["A test from GAZE"], "plates": [], "faces": [], "mode": m.config().modes.current});
    match crate::hooks::send(&h, &body).await {
        Ok(()) => Json(json!({"ok": true, "message": "Sent — the address accepted it"})).into_response(),
        Err(e) => bad(e),
    }
}

#[derive(Deserialize)]
pub(super) struct SnoozeLink {
    c: String,
    m: i64,
    e: i64,
    s: String,
}

/// A snooze button in a notification: signed, so it works without signing in.
pub(super) async fn snooze_link(State(m): App, Query(q): Query<SnoozeLink>) -> Response {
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
pub(super) struct SnoozeReq {
    /// 0 = notify again now; -1 = until tomorrow morning.
    minutes: i64,
}

pub(super) async fn snooze_camera(State(m): App, Path(id): Path<String>, Json(r): Json<SnoozeReq>) -> Response {
    let c = camera!(m, id);
    let minutes = if r.minutes < 0 { crate::notify::until_morning() } else { r.minutes.min(7 * 24 * 60) };
    crate::notify::snooze(&c.cfg.id, minutes);
    Json(json!({"ok": true, "until": crate::notify::snoozed_until(&c.cfg.id)})).into_response()
}

// ---------- Windows notifications ----------

#[derive(Deserialize)]
pub(super) struct DesktopQuery {
    after: Option<u64>,
}

/// New Windows notifications for GAZE Windows Notifier: only the cameras this account may see.
pub(super) async fn desktop_alerts(State(m): App, user: Viewer, Query(q): Query<DesktopQuery>) -> Response {
    let vis = visible(&user);
    let (top, items) = crate::desktop::for_viewer(&m.data_dir, q.after, vis.as_deref());
    Json(json!({"top": top, "items": items, "on": m.config().notify.desktop})).into_response()
}

pub(super) async fn desktop_pic(State(m): App, user: Viewer, Path(name): Path<String>) -> Response {
    let vis = visible(&user);
    match crate::desktop::picture_for_viewer(&m.data_dir, &name, vis.as_deref()).and_then(|p| std::fs::read(p).ok()) {
        Some(b) => ([(header::CONTENT_TYPE, "image/jpeg"), (header::CACHE_CONTROL, "private, max-age=3600")], b).into_response(),
        None => err(StatusCode::NOT_FOUND, "no such picture"),
    }
}

/// Settings → GAZE Windows Notifier: whether GAZE makes Windows notifications at all.
pub(super) async fn notifier_info(State(m): App) -> Response {
    Json(json!({"on": m.config().notify.desktop, "token_name": crate::notifier::TOKEN_NAME, "token_names": [crate::notifier::TOKEN_NAME, crate::notifier::OLD_TOKEN_NAME], "name": crate::notifier::NAME, "file": crate::notifier::ASSET})).into_response()
}

#[derive(Deserialize)]
pub(super) struct NotifierReq {
    /// GAZE's address as the browser has it.
    url: String,
    /// The account's password, asked again: the download holds a new access token.
    #[serde(default)]
    password: String,
}

/// The notifier for this account, with its connection added (a new access token).
pub(super) async fn notifier_download(
    State(m): App,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    user: Extension<CurrentUser>,
    Json(r): Json<NotifierReq>,
) -> Response {
    let who = user.username.clone();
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
