//! Cameras: their list and settings, finding and trying one, what is set in the camera itself, moving it, and what the
//! AI sees now.

use super::*;

// ---------- the list ----------

pub(super) async fn list_cameras(State(m): App) -> Response {
    Json(m.config().cameras).into_response()
}

pub(super) async fn add_camera(State(m): App, Json(cam): Json<CameraConfig>) -> Response {
    match m.add_camera(cam).await {
        Ok(c) => (StatusCode::CREATED, Json(c)).into_response(),
        Err(e) => bad(e),
    }
}

#[derive(Deserialize)]
pub(super) struct CopyReq {
    to: Vec<String>,
    parts: Vec<String>,
}

/// "Copy to other cameras": the chosen parts of this camera's saved settings
/// (`CameraConfig::copy_parts_from`) onto each camera in `to`, each saved as
/// if its own window had been saved. Administrators only (see `allowed`).
pub(super) async fn copy_camera(State(m): App, Path(id): Path<String>, Json(r): Json<CopyReq>) -> Response {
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

#[derive(Deserialize)]
pub(super) struct MoveQuery {
    #[serde(default)]
    move_recordings: bool,
}

/// Save a camera: what is sent of its settings (`CameraConfig::with`).
pub(super) async fn update_camera(State(m): App, Path(id): Path<String>, Query(q): Query<MoveQuery>, Json(sent): Json<serde_json::Value>) -> Response {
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
pub(super) struct DeleteQuery {
    #[serde(default)]
    delete_recordings: bool,
}

pub(super) async fn delete_camera(State(m): App, Path(id): Path<String>, Query(q): Query<DeleteQuery>) -> Response {
    match m.delete_camera(&id, q.delete_recordings).await {
        // (What was deleted, and what stays and why.)
        Ok(d) => Json(d).into_response(),
        Err(e) => bad(e),
    }
}

pub(super) async fn pause(State(m): App, Path(id): Path<String>) -> Response {
    let c = camera!(m, id);
    c.pause();
    StatusCode::NO_CONTENT.into_response()
}

#[derive(Deserialize)]
pub(super) struct PrivateReq {
    on: bool,
}

/// Neither show nor record this camera, in every mode, until it is switched off again.
pub(super) async fn private(State(m): App, user: Viewer, Path(id): Path<String>, Json(r): Json<PrivateReq>) -> Response {
    let who = who(&user).0;
    match m.set_private(&id, r.on, if who.is_empty() { "GAZE" } else { &who }).await {
        Ok(()) => done(),
        Err(e) => bad(e),
    }
}

pub(super) async fn resume(State(m): App, Path(id): Path<String>) -> Response {
    let c = camera!(m, id);
    c.resume();
    StatusCode::NO_CONTENT.into_response()
}

// ---------- finding and trying a camera ----------

#[derive(Deserialize, Default)]
pub(super) struct DiscoverReq {
    /// Other networks to search too, e.g. "192.168.5.0/24, 10.0.2.x".
    #[serde(default)]
    networks: String,
}

pub(super) async fn discover_now(State(m): App, body: Option<Json<DiscoverReq>>) -> Response {
    let extra = crate::discover::parse_networks(&body.map(|b| b.0).unwrap_or_default().networks);
    let found = crate::discover::scan(&m, &extra).await;
    *m.new_cameras.locked() = found.iter().filter(|f| !f.added).cloned().collect();
    Json(found).into_response()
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

#[derive(Deserialize)]
pub(super) struct StreamReq {
    url: String,
    #[serde(default)]
    rtsp_transport: String,
    /// Test connection's second question: what the first try came to. (Now find out why.)
    #[serde(default)]
    error: String,
}

pub(super) async fn probe(State(m): App, Json(req): Json<StreamReq>) -> Response {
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
pub(super) async fn camera_check(Json(r): Json<crate::camcheck::CheckReq>) -> Response {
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
pub(super) async fn camera_find(Json(r): Json<crate::camcheck::FindReq>) -> Response {
    if r.tries.len() > 200 {
        return err(StatusCode::BAD_REQUEST, "too many addresses at once");
    }
    Json(crate::camcheck::find(&r).await).into_response()
}

/// Register a temporary live preview for a stream that is not saved yet.
pub(super) async fn start_preview(State(m): App, Json(req): Json<StreamReq>) -> Response {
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
pub(super) async fn preview_stream(State(m): App, Path(token): Path<String>) -> Response {
    let Some((url, transport, _)) = m.previews.locked().get(&token).cloned() else {
        return err(StatusCode::NOT_FOUND, "preview expired");
    };
    let ffmpeg = m.config().server.ffmpeg_path;
    let mut cmd = crate::load::cmd(&ffmpeg);
    cmd.args(["-hide_banner", "-nostdin", "-loglevel", "error", ffmpeg::NO_AUTOROTATE])
        .args(ffmpeg::input_args(&ffmpeg, &url, &transport).await)
        .args(["-an", "-vf", "fps=5,scale='min(640,iw)':-2", "-q:v", "6", "-t", "600"])
        .args(ffmpeg::LIVE_JPEG)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let (mut child, said) = match crate::ran::start(&mut cmd, "camera preview") {
        Ok(c) => c,
        Err(e) => return failed(e),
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

// ---------- settings in the camera itself ----------

/// ONVIF connection for camera settings: the address and login from the
/// PTZ tab, or else from the stream URL (PTZ need not be turned on).
fn device_target(m: &Manager, id: &str) -> anyhow::Result<crate::onvif::Target> {
    let cfg = m.config();
    let cam = cfg.cameras.iter().find(|c| c.id == id).ok_or_else(|| anyhow::anyhow!("camera not found"))?;
    crate::onvif::Target::from(cam, &cam.ptz)
}

/// Whether the camera answers over ONVIF with its login (for its Restart buttons), and the names of the cameras that
/// are the same device (a recorder's channels, a second lens): a restart takes them along.
pub(super) async fn device_get(State(m): App, Path(id): Path<String>) -> Response {
    let t = match device_target(&m, &id) {
        Ok(t) => t,
        Err(e) => return bad(e),
    };
    match crate::onvif::Onvif::default().device_info(&t).await {
        Ok(i) => {
            let same = |c: &&CameraConfig| c.id != id && crate::onvif::Target::from(c, &c.ptz).is_ok_and(|o| o.host.eq_ignore_ascii_case(&t.host) && o.port == t.port);
            let shared: Vec<String> = m.config().cameras.iter().filter(same).map(|c| c.name.clone()).collect();
            Json(json!({ "ok": true, "info": i, "address": format!("{}:{}", t.host, t.port), "shared": shared })).into_response()
        }
        Err(e) => Json(json!({ "ok": false, "error": format!("{e:#}") })).into_response(),
    }
}

/// Everything the camera tells over ONVIF, for its ONVIF tab.
pub(super) async fn device_report(State(m): App, Path(id): Path<String>) -> Response {
    let t = match device_target(&m, &id) {
        Ok(t) => t,
        Err(e) => return bad(e),
    };
    let r = crate::onvif::Onvif::default().device_report(&t).await;
    Json(json!({ "report": r, "address": format!("{}:{}", t.host, t.port), "computer_utc": crate::clock::Utc::now(), "clock_kept": crate::camclock::status(&t) })).into_response()
}

#[derive(Deserialize)]
pub(super) struct NetworkReq {
    #[serde(flatten)]
    net: crate::onvif_device::Network,
    /// Also change the camera's stream addresses in the NVR.
    #[serde(default)]
    update_nvr: bool,
}

pub(super) async fn device_network(State(m): App, Path(id): Path<String>, Json(r): Json<NetworkReq>) -> Response {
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
pub(super) struct TimeReq {
    #[serde(flatten)]
    time: crate::onvif_device::TimeSettings,
    /// Set the camera's clock to this computer's time now.
    #[serde(default)]
    sync_clock: bool,
}

pub(super) async fn device_time(State(m): App, Path(id): Path<String>, Json(r): Json<TimeReq>) -> Response {
    let res = async {
        let t = device_target(&m, &id)?;
        crate::onvif::Onvif::default().set_time(&t, &r.time, r.sync_clock.then(crate::clock::Utc::now)).await
    }
    .await;
    match res {
        Ok(()) => done(),
        Err(e) => bad(e),
    }
}

pub(super) async fn device_video(State(m): App, Path(id): Path<String>, Json(r): Json<crate::onvif_device::VideoChange>) -> Response {
    let res = async {
        let t = device_target(&m, &id)?;
        crate::onvif::Onvif::default().set_video(&t, &r).await?;
        // New resolution or format: start recording into a new file with it.
        let m2 = m.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(3)).await;
            m2.reconnect_camera(&id).await;
        });
        anyhow::Ok(())
    }
    .await;
    match res {
        Ok(()) => done(),
        Err(e) => bad(e),
    }
}

pub(super) async fn device_imaging(State(m): App, Path(id): Path<String>, Json(r): Json<crate::onvif_device::ImagingChange>) -> Response {
    let res = async {
        let t = device_target(&m, &id)?;
        crate::onvif::Onvif::default().set_imaging(&t, &r).await
    }
    .await;
    match res {
        Ok(()) => done(),
        Err(e) => bad(e),
    }
}

pub(super) async fn device_reboot(State(m): App, Path(id): Path<String>) -> Response {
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

// ---------- pan, tilt and zoom ----------

#[derive(Deserialize)]
pub(super) struct PtzMove {
    #[serde(default)]
    pan: f32,
    #[serde(default)]
    tilt: f32,
    #[serde(default)]
    zoom: f32,
}

pub(super) async fn ptz_move(State(m): App, Path(id): Path<String>, Json(mv): Json<PtzMove>) -> Response {
    match crate::ptz_auto::turn(&m, &id, mv.pan, mv.tilt, mv.zoom).await {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => bad(e),
    }
}

pub(super) async fn ptz_stop(State(m): App, Path(id): Path<String>) -> Response {
    match crate::ptz_auto::stop(&m, &id).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => bad(e),
    }
}

pub(super) async fn ptz_presets(State(m): App, Path(id): Path<String>) -> Response {
    match crate::ptz_auto::presets(&m, &id).await {
        Ok(p) => Json(p).into_response(),
        Err(e) => bad(e),
    }
}

#[derive(Deserialize)]
pub(super) struct PresetReq {
    #[serde(default)]
    token: String,
    #[serde(default)]
    name: String,
}

pub(super) async fn ptz_goto(State(m): App, Path(id): Path<String>, Json(r): Json<PresetReq>) -> Response {
    match crate::ptz_auto::goto(&m, &id, &r.token).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => bad(e),
    }
}

#[derive(Deserialize, serde::Serialize)]
pub(super) struct PatrolReq {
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

pub(super) async fn ptz_patrol_get(State(m): App, Path(id): Path<String>) -> Response {
    match m.config().cameras.iter().find(|c| c.id == id) {
        Some(c) => Json(PatrolReq { patrol: c.ptz.patrol.clone(), patrol_seconds: c.ptz.patrol_seconds, roam: c.ptz.roaming(), follow: c.ptz.follow }).into_response(),
        None => no_camera(),
    }
}

/// The preset overlay's "Roam between presets": which, and how long at each.
pub(super) async fn ptz_patrol_put(State(m): App, Path(id): Path<String>, Json(r): Json<PatrolReq>) -> Response {
    if !m.config().cameras.iter().any(|c| c.id == id) {
        return no_camera();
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
pub(super) async fn ptz_delete_preset(State(m): App, Path((id, token)): Path<(String, String)>) -> Response {
    let res = async { m.onvif(&id).remove_preset(&crate::ptz_auto::movable(&m, &id)?.1, &token).await }.await;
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

pub(super) async fn ptz_save_preset(State(m): App, Path(id): Path<String>, Json(r): Json<PresetReq>) -> Response {
    if r.name.trim().is_empty() {
        return err(StatusCode::BAD_REQUEST, "enter a name for the preset");
    }
    let res = async { m.onvif(&id).set_preset(&crate::ptz_auto::movable(&m, &id)?.1, r.name.trim()).await }.await;
    match res {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => bad(e),
    }
}

#[derive(Deserialize)]
pub(super) struct PtzTestReq {
    camera: CameraConfig,
}

/// Check PTZ settings from the camera editor (before saving).
pub(super) async fn ptz_test(Json(r): Json<PtzTestReq>) -> Response {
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

// ---------- what is seen ----------

/// Live motion readout for one camera (polled while tuning or showing boxes).
pub(super) async fn camera_motion(State(m): App, Path(id): Path<String>) -> Response {
    let c = camera!(m, id);
    let d = c.detector().map(|d| d.status());
    Json(json!({
        "running": d.as_ref().is_some_and(|d| d.running),
        "moving": d.as_ref().is_some_and(|d| d.motion),
        "objects": d.as_ref().map(|d| d.objects.clone()).unwrap_or_default(),
        "biggest_px": d.as_ref().map_or(0, |d| d.biggest_px),
        "peak_px": d.as_ref().map_or(0, |d| d.peak_px),
        "min_object_px": c.cfg.detect.min_object_px,
        "labels": d.as_ref().map(|d| d.active_labels.clone()).unwrap_or_default(),
    }))
    .into_response()
}

#[derive(Deserialize)]
pub(super) struct LiveBoxesQuery {
    /// The cameras on screen, comma-separated.
    cameras: String,
}

/// What the AI sees right now on each camera asked for (and the account may
/// see), for drawing boxes on the live pictures: {camera: [box…]}. Asking
/// also makes the AI follow those cameras closely (`Detector::live_boxes`).
pub(super) async fn live_boxes(State(m): App, user: Viewer, Query(q): Query<LiveBoxesQuery>) -> Response {
    let vis = visible(&user);
    let mut out = serde_json::Map::new();
    for id in q.cameras.split(',').map(str::trim).filter(|c| !c.is_empty()).take(64) {
        if !sees(&vis, id) {
            continue;
        }
        if let Some(d) = m.camera(id).and_then(|c| c.detector()) {
            let boxes = d.live_boxes();
            // (Read as the boxes are asked for: inplate.rs.)
            let plates = d.plates.locked().on_boxes(&boxes);
            let mut all: Vec<_> = boxes.into_iter().map(|b| json!(b)).collect();
            all.extend(plates.into_iter().map(|(b, text)| {
                let mut v = json!(b);
                v["name"] = json!(m.known.match_plate(&text));
                v["text"] = json!(text);
                v
            }));
            out.insert(id.to_string(), json!(all));
        }
    }
    Json(serde_json::Value::Object(out)).into_response()
}

#[derive(Deserialize)]
pub(super) struct BoxesQuery {
    /// From and to (ms since 1970); at most a quarter of an hour (`boxes::MAX_SPAN_MS`).
    from: i64,
    to: i64,
}

/// The AI's boxes logged for one camera over a stretch of time, for drawing
/// on its recorded video (Recordings → ▢ AI boxes): `{"looks": [[ms,
/// [[number, kind, score, x, y, w, h], …]], …]}`, in thousandths (boxes.rs).
/// A camera brought in from another server: its log on that server.
pub(super) async fn camera_boxes(State(m): App, Path(id): Path<String>, headers: HeaderMap, Query(q): Query<BoxesQuery>) -> Response {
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

#[derive(Deserialize)]
pub(super) struct AiTestReq {
    camera: String,
    /// Settings to test (unsaved); uses the saved ones when absent.
    ai: Option<crate::config::AiConfig>,
}

/// Run object recognition once on a camera's current picture.
pub(super) async fn ai_test(State(m): App, Json(req): Json<AiTestReq>) -> Response {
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
    // As during an alert: the double-check model's answer counts when it ran.
    let finds = stages.last().map(|s| s.1.clone()).unwrap_or_default();
    let out: Vec<serde_json::Value> = stages
        .iter()
        .enumerate()
        .map(|(i, (model, d, ms))| {
            json!({"kind": if i == 0 { "fast" } else { "verify" }, "model": model, "detections": d, "ms": ms,
                   "image": if i == 0 { image.clone() } else { None }})
        })
        .collect();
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

/// A picture from the camera now: HD by default; `?q=sub` takes it from the
/// sub-stream, which is far lighter (camera picker thumbnails).
pub(super) async fn snapshot(State(m): App, Path(id): Path<String>, Query(q): Query<HashMap<String, String>>) -> Response {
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
