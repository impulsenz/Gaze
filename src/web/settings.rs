//! Settings, and what their pages ask for.

use super::*;

// ---------- settings ----------

pub(super) async fn get_settings(State(m): App) -> Response {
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
    // Home Assistant, by the integration (home.rs).
    v["home"] = json!({ "connected": crate::home::linked(), "phones": crate::home::link_tells(), "tells": crate::home::tells(),
        "limited": crate::home::limited(&m).map(|(account, cameras)| json!({ "account": account, "cameras": cameras })) });
    v.as_object_mut().unwrap().remove("cameras");
    Json(v).into_response()
}

pub(super) async fn put_settings(State(m): App, Json(up): Json<SettingsUpdate>) -> Response {
    match m.update_settings(up).await {
        Ok(restart) => Json(json!({ "ok": true, "restart_required": restart })).into_response(),
        Err(e) => bad(e),
    }
}

pub(super) async fn put_dashboard(State(m): App, user: Viewer, Query(dq): Query<DeviceQuery>, Json(d): Json<DashboardConfig>) -> Response {
    // Saved as this user's own layout for this kind of device.
    let res = match &user {
        Some(u) => m.users.set_layout(&u.username, device_kind(&dq.device), d),
        None => m.update_dashboard(d).await,
    };
    match res {
        Ok(()) => done(),
        Err(e) => bad(e),
    }
}

#[derive(Deserialize)]
pub(super) struct ModeReq {
    mode: String,
}

/// Switch Home / Away / Night.
pub(super) async fn set_mode(State(m): App, user: Viewer, Json(r): Json<ModeReq>) -> Response {
    match m.set_mode(&r.mode).await {
        Ok(()) => {
            let who = who(&user).0;
            tracing::info!("mode: {} ({})", r.mode, if who.is_empty() { "API" } else { &who });
            Json(json!({ "ok": true, "mode": r.mode })).into_response()
        }
        Err(e) => bad(e),
    }
}

pub(super) async fn put_modes(State(m): App, Json(c): Json<crate::config::ModesConfig>) -> Response {
    match m.update_modes(c).await {
        Ok(()) => done(),
        Err(e) => bad(e),
    }
}

/// Who is home (Settings → Home / Away / Night): each phone and when it last answered.
pub(super) async fn presence_get(State(m): App) -> Response {
    Json(crate::presence::status(&m)).into_response()
}

#[derive(Deserialize)]
pub(super) struct PresenceReq {
    /// "home" / "not_home" (also on / off, true / false…).
    state: String,
    /// Who says so (shown in the log), e.g. "phone shortcut".
    #[serde(default)]
    source: String,
}

/// Something (Home Assistant, a phone shortcut…) says whether anyone is
/// home: Home / Away switch as `presence.rs` says. Admin accounts and API
/// tokens only (it changes the mode).
pub(super) async fn presence_post(State(m): App, Json(r): Json<PresenceReq>) -> Response {
    let Some(home) = crate::presence::parse(&r.state) else {
        return err(StatusCode::BAD_REQUEST, "state: \"home\" or \"not_home\"");
    };
    let src: String = r.source.chars().filter(|c| !c.is_control()).take(40).collect();
    crate::presence::report(&m, if src.trim().is_empty() { "the API" } else { src.trim() }, home).await;
    Json(json!({ "ok": true, "mode": m.config().modes.current })).into_response()
}

// ---------- the settings file can't be used (safe mode) ----------

/// Safe mode: the settings file as it is, to fix it on the page.
pub(super) async fn safe_config_get(State(m): App) -> Response {
    let text = std::fs::read_to_string(&m.cfg_path).unwrap_or_default();
    Json(json!({ "text": text, "problem": Config::safe_mode(), "path": m.cfg_path.display().to_string() })).into_response()
}

#[derive(Deserialize)]
pub(super) struct SafeText {
    text: String,
}

/// Save a corrected settings file (only if GAZE can read it) and restart.
pub(super) async fn safe_config_save(State(m): App, Json(r): Json<SafeText>) -> Response {
    if let Err(e) = Config::from_toml(&r.text) {
        return err(StatusCode::BAD_REQUEST, format!("still not right: {e:#}"));
    }
    if let Err(e) = replace_settings(&m.cfg_path, &r.text) {
        return failed(e);
    }
    tracing::info!("settings file fixed from the web page; restarting");
    restart_soon();
    Json(json!({ "ok": true, "message": "Saved — GAZE is restarting with the fixed settings" })).into_response()
}

/// The settings file that can't be used is kept as `….toml.broken`, and this put in its place.
fn replace_settings(file: &std::path::Path, text: &str) -> std::io::Result<()> {
    let kept = file.with_extension("toml.broken");
    if let Err(e) = std::fs::copy(file, &kept) {
        tracing::warn!("the settings file that can't be used couldn't be kept as {}: {}", kept.display(), crate::oswhy::file(&e, &kept));
    }
    crate::sync::write_atomic(file, text.as_bytes())
}

/// Put back the settings from the last time GAZE started fine, and restart.
pub(super) async fn safe_config_restore(State(m): App) -> Response {
    let good = m.cfg_path.with_extension("toml.good");
    let Ok(text) = std::fs::read_to_string(&good) else {
        return err(StatusCode::NOT_FOUND, "there's no last good copy");
    };
    if let Err(e) = Config::from_toml(&text) {
        return err(StatusCode::BAD_REQUEST, format!("the last good copy can't be read either: {e:#}"));
    }
    if let Err(e) = replace_settings(&m.cfg_path, &text) {
        return failed(e);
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

// ---------- folders on this computer ----------

#[derive(Deserialize)]
pub(super) struct FsQuery {
    #[serde(default)]
    path: String,
}

/// Folders on the NVR computer, for choosing where recordings go.
pub(super) async fn fs_list(Query(q): Query<FsQuery>) -> Response {
    match tokio::task::spawn_blocking(move || crate::fsbrowse::list(&q.path)).await {
        Ok(Ok(l)) => Json(l).into_response(),
        Ok(Err(e)) => bad(e),
        Err(e) => failed(e),
    }
}

#[derive(Deserialize)]
pub(super) struct MkdirReq {
    parent: String,
    name: String,
}

pub(super) async fn fs_mkdir(Json(r): Json<MkdirReq>) -> Response {
    match crate::fsbrowse::mkdir(&r.parent, &r.name) {
        Ok(p) => Json(json!({ "path": p })).into_response(),
        Err(e) => bad(e),
    }
}

// ---------- graphics card, AI and models ----------

pub(super) async fn hw_test(State(m): App, Json(hw): Json<crate::config::HardwareConfig>) -> Response {
    let ffmpeg = m.config().server.ffmpeg_path;
    Json(ffmpeg::test_hardware(&ffmpeg, &hw).await).into_response()
}

/// "More things to watch for": your own model's classes first, if you use one.
pub(super) fn ai_more(m: &Manager) -> Vec<String> {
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

/// The AI models to choose from (`models.rs`): `?kind=detect` (object
/// recognition) or `?kind=picture` (description search, learned states).
pub(super) async fn ai_models(State(m): App, Query(q): Query<HashMap<String, String>>) -> Response {
    let kind = if q.get("kind").map(String::as_str) == Some("picture") { "picture" } else { "detect" };
    let cfg = m.config();
    let list = crate::models::list(&m.data_dir.join("models"), kind, &cfg.ai.added_models).await;
    let recommended = if kind == "detect" { crate::models::RECOMMENDED_DETECT.to_string() } else { crate::clip::DEFAULT.to_string() };
    Json(json!({ "recommended": recommended, "models": list })).into_response()
}

pub(super) async fn describe_status(State(m): App) -> Response {
    let mut s = serde_json::to_value(crate::clip::STATUS.locked().clone()).unwrap_or_default();
    s["on"] = json!(m.config().ai.search);
    Json(s).into_response()
}

/// What can be listened for, and what each camera is hearing now.
pub(super) async fn sound_status(user: Viewer) -> Response {
    let kinds: Vec<_> = crate::sound::KINDS.iter().map(|k| json!({"id": k.0, "name": k.1})).collect();
    // What a camera hears is that camera's data: only the account's cameras.
    let vis = visible(&user);
    let mut status = crate::sound::STATUS.locked().clone();
    status.retain(|cam, _| sees(&vis, cam));
    Json(json!({ "kinds": kinds, "cameras": status })).into_response()
}

// ---------- backup ----------

pub(super) async fn cloud_status() -> Response {
    Json(crate::backup::status()).into_response()
}

pub(super) async fn cloud_remotes(Json(c): Json<crate::config::CloudConfig>) -> Response {
    match crate::cloud::remotes(&c).await {
        Ok(r) => Json(json!({ "ok": true, "remotes": r })).into_response(),
        Err(e) => Json(json!({ "ok": false, "message": format!("{e:#}") })).into_response(),
    }
}

pub(super) async fn cloud_test(State(m): App, Json(mut c): Json<crate::config::CloudConfig>) -> Response {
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
pub(super) struct CloudConnect {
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
pub(super) async fn cloud_connect(State(m): App, Json(q): Json<CloudConnect>) -> Response {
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
pub(super) async fn cloud_connect_state() -> Response {
    Json(crate::cloudlink::pending()).into_response()
}

/// Settings → Backup → Disconnect: the cloud sign-in is forgotten.
pub(super) async fn cloud_disconnect(State(m): App) -> Response {
    crate::cloudlink::forget();
    match m
        .edit_cloud(|c| {
            c.token.clear();
            c.account.clear();
        })
        .await
    {
        Ok(()) => done(),
        Err(e) => bad(e),
    }
}

// ---------- other GAZE servers ----------

/// The other GAZE servers, how they are doing, and which of their cameras are here (Settings → Other GAZE servers).
pub(super) async fn remotes_list(State(m): App) -> Response {
    let servers = m.config().remotes;
    // All servers are asked at once: one that is off doesn't hold up the rest.
    let answers = futures_util::future::join_all(servers.iter().map(crate::remote::cameras_cached)).await;
    let cfg = m.config();
    let out: Vec<_> = servers
        .iter()
        .zip(answers)
        .map(|(r, mut v)| {
            let here: Vec<_> = cfg.cameras.iter().filter_map(|c| crate::remote::from_where(&cfg, c).filter(|(s, _)| s.id == r.id).map(|(_, there)| (there, c))).collect();
            let mut list = v["cameras"].as_array().cloned().unwrap_or_default();
            for c in &mut list {
                let h = here.iter().find(|(there, _)| c["id"] == there.as_str());
                c["here"] = json!(h.map(|(_, c)| &c.id));
                c["recorded_here"] = json!(h.is_some_and(|(_, c)| c.remote.is_none()));
            }
            // Those that are here but aren't in its answer (gone there, or it doesn't answer now).
            for (there, c) in &here {
                if !list.iter().any(|x| x["id"] == there.as_str()) {
                    list.push(json!({"id": there, "name": c.name, "here": c.id, "recorded_here": c.remote.is_none(), "unknown": true}));
                }
            }
            v["cameras"] = json!(list);
            (v["id"], v["name"], v["url"], v["trust_own_cert"]) = (json!(r.id), json!(r.name), json!(r.url), json!(r.trust_own_cert));
            v
        })
        .collect();
    Json(out).into_response()
}

#[derive(Deserialize)]
pub(super) struct RemoteSave {
    #[serde(flatten)]
    server: crate::config::RemoteServer,
    /// Save it even if it doesn't answer now.
    #[serde(default)]
    even_off: bool,
}

/// Add a server or change one: its cameras are here at once.
pub(super) async fn remotes_save(State(m): App, Json(q): Json<RemoteSave>) -> Response {
    match crate::remote::save(&m, q.server, q.even_off).await {
        Ok((id, v, new)) => Json(json!({"ok": true, "id": id, "error": v["error"], "cameras": v["cameras"].as_array().map_or(0, Vec::len), "new": new})).into_response(),
        Err(e) => bad(e),
    }
}

/// Take a server out, with its cameras.
pub(super) async fn remotes_delete(State(m): App, Path(id): Path<String>) -> Response {
    match crate::remote::remove(&m, &id).await {
        Ok((gone, stay)) => Json(json!({"ok": true, "gone": gone, "stay": stay})).into_response(),
        Err(e) => bad(e),
    }
}

#[derive(Deserialize)]
pub(super) struct RemoteCamera {
    camera: String,
    /// "show", "hide", or "record" (record it here too).
    what: String,
}

pub(super) async fn remotes_camera(State(m): App, Path(id): Path<String>, Json(q): Json<RemoteCamera>) -> Response {
    let res = match q.what.as_str() {
        "show" => crate::remote::show(&m, &id, &q.camera, true).await,
        "hide" => crate::remote::show(&m, &id, &q.camera, false).await,
        "record" => crate::remote::record_here(&m, &id, &q.camera).await,
        _ => return err(StatusCode::BAD_REQUEST, "show, hide or record"),
    };
    match res {
        Ok(()) => done(),
        Err(e) => bad(e),
    }
}

// ---------- https ----------

/// The secure address: on or not, and with which certificate.
pub(super) async fn https_status(State(m): App) -> Response {
    let s = crate::tls::status();
    Json(json!({ "status": s, "port": m.config().server.https_port, "cert": m.config().server.https_cert })).into_response()
}

/// Get a trusted certificate from Tailscale and use it (after a restart).
pub(super) async fn https_tailscale(State(m): App) -> Response {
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
