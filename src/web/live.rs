//! Live video and sound: pictures, one MP4 stream or a web socket, the overview of all cameras, and the page's own web
//! socket.

use super::*;

// ---------- one camera ----------

pub(super) fn multipart_part(frame: &[u8]) -> Bytes {
    let head = format!("--frame\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\r\n", frame.len());
    let mut part = Vec::with_capacity(head.len() + frame.len() + 2);
    part.extend_from_slice(head.as_bytes());
    part.extend_from_slice(frame);
    part.extend_from_slice(b"\r\n");
    part.into()
}

pub(super) fn mjpeg_response(stream: impl futures_util::Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static) -> Response {
    Response::builder()
        .header(header::CONTENT_TYPE, "multipart/x-mixed-replace; boundary=frame")
        .header(header::CACHE_CONTROL, "no-cache, no-store")
        .body(Body::from_stream(stream))
        .unwrap()
}

fn sub() -> Quality {
    Quality::Sub
}

#[derive(Deserialize)]
pub(super) struct QualityQuery {
    #[serde(default = "sub")]
    q: Quality,
    /// At most this many pictures a second (a camera's private link).
    #[serde(default)]
    fps: Option<f32>,
}

pub(super) async fn live_mjpeg(State(m): App, Path(id): Path<String>, Query(q): Query<QualityQuery>) -> Response {
    let c = camera!(m, id);
    let live = c.live(q.q);
    let mut rx = live.subscribe();
    drop(c);
    let fps = q.fps.filter(|f| *f > 0.0).unwrap_or(live.watch_fps() as f32);
    let mut pace = crate::live::Pace::new(fps);
    // Smoother than the live view runs at: make the stream that fast while this link is open.
    let boost = live.boost(fps.round() as u32);
    drop(live);
    let (tx, mut out) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(2);
    tokio::spawn(async move {
        let _boost = boost;
        while rx.changed().await.is_ok() {
            let Some((_, frame)) = rx.borrow_and_update().clone() else {
                continue;
            };
            if !pace.pass(Instant::now()) {
                continue;
            }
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
pub(super) async fn live_audio(State(m): App, Path(id): Path<String>) -> Response {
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
        Err(e) => return failed(e),
    };
    said.listen(child.stderr.take());
    let stop = tokio_util::sync::CancellationToken::new();
    crate::relay::feed(rx, child.stdin.take().unwrap(), stop.clone(), &said);
    let mut stdout = child.stdout.take().unwrap();
    use tokio::io::AsyncReadExt;
    // Wait for the first sound before answering, so a camera without sound
    // gets a message the page can show instead of an empty file.
    let mut buf = vec![0u8; 4096];
    let first = tokio::time::timeout(Duration::from_secs(15), stdout.read(&mut buf)).await;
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
    ([(header::CONTENT_TYPE, "audio/mpeg"), (header::CACHE_CONTROL, "no-cache, no-store")], Body::from_stream(futures_util::stream::poll_fn(move |cx| out.poll_recv(cx))))
        .into_response()
}

pub(super) async fn live_frame(State(m): App, Path(id): Path<String>, Query(q): Query<QualityQuery>) -> Response {
    let c = camera!(m, id);
    match c.live(q.q).frame().await {
        Ok(jpg) => ([(header::CONTENT_TYPE, "image/jpeg"), (header::CACHE_CONTROL, "no-cache, no-store")], jpg).into_response(),
        Err(e) => err(StatusCode::SERVICE_UNAVAILABLE, format!("{e:#}")),
    }
}

#[derive(Deserialize)]
pub(super) struct LiveVideoQuery {
    #[serde(default)]
    q: Option<Quality>,
}

/// A camera's video as GAZE has it from the camera (turned, and with its privacy areas, if it has such settings), for the
/// program on this computer that offers it to others (`share.rs`): for nobody else.
pub(super) async fn live_stream_ts(State(m): App, Path(id): Path<String>, Query(q): Query<QualityQuery>, ConnectInfo(addr): ConnectInfo<SocketAddr>) -> Response {
    let c = camera!(m, id);
    if m.config().share.port == 0 || !addr.ip().is_loopback() {
        return err(StatusCode::FORBIDDEN, "live video streams are switched off, or this isn't the way to them");
    }
    let sub = matches!(q.q, Quality::Sub) && c.cfg.has_sub();
    let relay = if sub { c.relay_sub.clone() } else { c.relay_main.clone() };
    // (go2rtc gives up after a few seconds, and says so to whoever asked.)
    let Ok(Some(connected)) = tokio::time::timeout(Duration::from_secs(4), relay.video()).await else {
        return err(StatusCode::SERVICE_UNAVAILABLE, "the camera sends no video just now");
    };
    let body = if c.cfg.changes_picture() {
        let video = crate::share::as_shown(m.config(), c.clone(), relay, sub);
        Body::from_stream(futures_util::stream::unfold((video, connected), |(mut v, c)| async move { v.recv().await.map(|b| (Ok::<_, std::io::Error>(b), (v, c))) }))
    } else {
        let video = relay.subscribe();
        drop(connected);
        Body::from_stream(futures_util::stream::unfold(video, |mut v| async move { v.recv().await.map(|b| (Ok::<_, std::io::Error>(b), v)) }))
    };
    ([(header::CONTENT_TYPE, "video/mp2t"), (header::CACHE_CONTROL, "no-store")], body).into_response()
}

/// The addresses of the cameras' streams for other programs, without `rtsp://<this computer>:<port>/`.
/// Asked for with an API token, as Home Assistant does, they may be watched from there (`share::signed_in`).
pub(super) async fn streams_get(State(m): App, ConnectInfo(addr): ConnectInfo<SocketAddr>, headers: HeaderMap, access: Extension<Access>, user: Viewer) -> Response {
    if let Some(t) = access.token() {
        crate::share::signed_in(client_ip(addr, &headers), t);
    }
    let share = m.config().share;
    let (works, says) = crate::share::status();
    let cams: Vec<serde_json::Value> = m
        .cameras()
        .iter()
        .filter(|c| c.cfg.enabled && sees(&visible(&user), &c.cfg.id))
        .map(|c| {
            let at = |sub| crate::share::path(&m.data_dir, &c.cfg.id, sub);
            json!({ "id": c.cfg.id, "name": c.cfg.name, "main": at(false), "sub": c.cfg.has_sub().then(|| at(true)) })
        })
        .collect();
    // (Cameras left out because the account is limited: Home Assistant says so.)
    let limited = user.as_ref().map(|u| (u, crate::home::hidden(&m, &u.cameras))).filter(|(_, n)| *n > 0).map(|(u, n)| json!({ "account": u.username, "cameras": n }));
    Json(json!({ "limited": limited, "enabled": share.port != 0, "port": share.port, "anyone": share.anyone, "works": works, "status": says, "host": crate::notify::lan_ip().map(|i| i.to_string()), "cameras": cams }))
        .into_response()
}

/// A camera's video as one endless fragmented MP4 over plain HTTP (the
/// camera's own video, not converted): for another GAZE that records this
/// camera as one of its own (its address: gaze://…).
pub(super) async fn live_stream_mp4(
    State(m): App,
    Path(id): Path<String>,
    Query(lq): Query<LiveVideoQuery>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    user: Viewer,
) -> Response {
    let c = camera!(m, id);
    let what = format!("[{}] video for another GAZE ({})", c.cfg.name, client_ip(addr, &headers));
    let main = !matches!(lq.q, Some(Quality::Sub)) || !c.cfg.has_sub();
    let relay = if main { c.relay_main.clone() } else { c.relay_sub.clone() };
    // Without the camera there is no film to begin: the other GAZE is told so. (It waits 15 s for an answer, and asks
    // again by itself.)
    let Ok(Some(_connected)) = tokio::time::timeout(Duration::from_secs(10), relay.video()).await else {
        let s = relay.status();
        let admin = user.is_none_or(|u| u.role == crate::users::Role::Admin);
        let why = s.hint.filter(|_| admin).or(s.error);
        return err(StatusCode::SERVICE_UNAVAILABLE, why.map_or("the camera sends no video just now".into(), |w| format!("the camera is offline ({w})")));
    };
    let ffmpeg_path = m.config().server.ffmpeg_path;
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
pub(super) async fn live_video_ws(
    State(m): App,
    Path(id): Path<String>,
    Query(lq): Query<LiveVideoQuery>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    access: Extension<Access>,
    ws: WebSocketUpgrade,
) -> Response {
    let c = camera!(m, id);
    let from = client_ip(addr, &headers);
    let main = !matches!(lq.q, Some(Quality::Sub)) || !c.cfg.has_sub();
    let mux = if main { c.mux_main.clone() } else { c.mux_sub.clone() };
    let rotated = c.cfg.changes_picture();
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
                        Some(Ok(Message::Close(_)) | Err(_)) | None => break,
                        _ => {}
                    }
                }
            }
        }
    })
}

// ---------- all of them in one picture ----------

#[derive(Deserialize)]
pub(super) struct OverviewQuery {
    /// Only these cameras (their ids, separated by commas), in this order: a group.
    #[serde(default)]
    cams: Option<String>,
    /// Only cameras with something going on.
    #[serde(default)]
    active: bool,
    #[serde(default)]
    w: Option<u32>,
    #[serde(default)]
    fps: Option<f32>,
}

/// The cameras to show: those asked for, as far as this account sees them.
fn overview_cameras(q: &OverviewQuery, vis: Option<Vec<String>>) -> Option<Vec<String>> {
    match &q.cams {
        None => vis,
        Some(c) => Some(c.split(',').filter(|c| sees(&vis, c)).map(String::from).collect()),
    }
}

fn overview_size(q: &OverviewQuery) -> (u32, u32) {
    let w = q.w.unwrap_or(1280).clamp(320, 3840) & !1;
    (w, (w * 9 / 16) & !1)
}

/// Every camera in one picture.
pub(super) async fn overview_jpg(State(m): App, user: Viewer, Query(q): Query<OverviewQuery>) -> Response {
    let vis = overview_cameras(&q, visible(&user));
    let (w, h) = overview_size(&q);
    let m2 = m.clone();
    match tokio::task::spawn_blocking(move || crate::overview::picture(&m2, vis.as_deref(), q.active, w, h)).await.ok().flatten() {
        Some(jpg) => ([(header::CONTENT_TYPE, "image/jpeg"), (header::CACHE_CONTROL, "no-store")], jpg).into_response(),
        None => err(StatusCode::SERVICE_UNAVAILABLE, "no camera pictures yet"),
    }
}

/// Every camera in one moving picture (MJPEG: plays in any browser, in
/// Home Assistant's generic camera, in VLC).
pub(super) async fn overview_mjpeg(State(m): App, user: Viewer, Query(q): Query<OverviewQuery>) -> Response {
    let vis = overview_cameras(&q, visible(&user));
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

pub(super) async fn overview_key(State(m): App) -> Response {
    let cams: serde_json::Map<String, serde_json::Value> = m.cameras().iter().map(|c| (c.cfg.id.clone(), json!(crate::overview::camera_key(&m.data_dir, &c.cfg.id)))).collect();
    Json(json!({ "key": crate::overview::key(&m.data_dir, false), "cameras": cams })).into_response()
}

pub(super) async fn overview_key_renew(State(m): App) -> Response {
    crate::overview::key(&m.data_dir, true);
    // (What is open with the old one ends.)
    m.users.look_again();
    overview_key(State(m)).await
}

// ---------- the GAZE integration for Home Assistant ----------

/// Everything Home Assistant gets of GAZE, and what it asks for (home.rs). For administrators' tokens: it sounds sirens, makes
/// cameras private and switches Home / Away / Night.
pub(super) async fn home_ws(State(m): App, access: Extension<Access>, ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(move |socket| home_socket(socket, access.0, m))
}

async fn home_socket(mut socket: WebSocket, access: Access, m: Arc<Manager>) {
    let Some(user) = access.account() else { return };
    let mut ended = std::pin::pin!(access.ended());
    let (tx, mut out) = tokio::sync::mpsc::channel(256);
    let feed = tokio::spawn(crate::home::link(m.clone(), tx, user.clone()));
    // (Home Assistant's computer gone without a word is noticed by this.)
    let mut ping = tokio::time::interval(Duration::from_secs(20));
    let mut heard = Instant::now();
    loop {
        tokio::select! {
            _ = &mut ended => break,
            v = out.recv() => {
                let Some(v) = v else { break };
                if socket.send(Message::Text(v.to_string().into())).await.is_err() {
                    break;
                }
            }
            _ = ping.tick() => {
                if heard.elapsed() > Duration::from_secs(60) || socket.send(Message::Ping(Bytes::new())).await.is_err() {
                    break;
                }
            }
            msg = socket.recv() => {
                let Some(Ok(msg)) = msg else { break };
                heard = Instant::now();
                if let Message::Text(text) = msg
                    && let Ok(v) = serde_json::from_str(&text)
                {
                    crate::home::heard(&m, &v, &user.cameras).await;
                }
            }
        }
    }
    drop(out);
    feed.abort();
}

// ---------- the page's web socket ----------

/// All live video goes over one WebSocket: the browser says which cameras it
/// wants at which quality and frame rate; the server pushes JPEG frames.
/// Binary message layout: [quality: 0 sub / 1 main][id length][id][JPEG].
pub(super) async fn live_ws(State(m): App, user: Viewer, access: Extension<Access>, Query(dq): Query<DeviceQuery>, ws: WebSocketUpgrade) -> Response {
    let vis = visible(&user);
    ws.on_upgrade(move |socket| live_socket(socket, m, vis, user, access.0, dq.device))
}

#[derive(Deserialize, Clone, PartialEq)]
struct WsSub {
    camera: String,
    q: Quality,
    fps: f32,
}

#[derive(Deserialize)]
struct WsMsg {
    subs: Vec<WsSub>,
}

async fn live_socket(mut socket: WebSocket, m: Arc<Manager>, vis: Option<Vec<String>>, user: Viewer, access: Access, device: String) {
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
                    .filter(|s| sees(&vis, &s.camera))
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
    let mut pace = crate::live::Pace::new(sub.fps);
    let qb = (sub.q == Quality::Main) as u8;
    let id = sub.camera.as_bytes();
    loop {
        // The camera may be restarted by a settings change: re-subscribe.
        let Some(c) = m.camera(&sub.camera) else {
            return;
        };
        let live = c.live(sub.q);
        let mut rx = live.subscribe();
        // (As fast as this page asks for, while it does.)
        let _boost = live.boost(sub.fps.round() as u32);
        drop((live, c));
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
            if !pace.pass(Instant::now()) {
                continue;
            }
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
