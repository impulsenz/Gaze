//! What a camera's speaker plays: talking, a text spoken by a voice, the siren.

use super::*;

/// Two-way audio: the browser sends 16-bit mono PCM at 8 kHz (binary
/// messages); GAZE plays it on the camera's speaker. The first text message
/// from the server says whether it worked: {"ok":true,"codec":".."} or
/// {"error":".."}.
pub(super) async fn talk_ws(State(m): App, Path(id): Path<String>, user: Viewer, access: Extension<Access>, ws: WebSocketUpgrade) -> Response {
    let vis = visible(&user);
    let cam = m.config().cameras.iter().find(|c| c.id == id).cloned();
    let Some(cam) = cam.filter(|_| sees(&vis, &id)) else {
        return no_camera();
    };
    if !cam.talk {
        return err(StatusCode::BAD_REQUEST, "two-way audio is off for this camera (camera settings → Recording)");
    }
    let talk_url = if cam.talk_url.trim().is_empty() { cam.url.clone() } else { cam.talk_url.trim().to_string() };
    let who = who(&user).0;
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
                                let s: Vec<i16> = b.as_chunks().0.iter().map(|c| i16::from_le_bytes(*c)).collect();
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

#[derive(Deserialize)]
pub(super) struct TalkTest {
    /// Existing camera (for its saved address when `url` is empty).
    #[serde(default)]
    camera: String,
    #[serde(default)]
    url: String,
}

/// Camera settings → "Test two-way audio": connect to the speaker and play
/// a short beep.
pub(super) async fn talk_test(State(m): App, Json(t): Json<TalkTest>) -> Response {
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

#[derive(Deserialize)]
pub(super) struct SayReady {
    /// False: the box was closed.
    on: bool,
}

/// The "Say…" box of a camera is open (asked again while it is) or was closed: its speaker is kept connected meanwhile, so
/// what is chosen there is said at once.
pub(super) async fn say_ready(State(m): App, Path(id): Path<String>, user: Viewer, Json(r): Json<SayReady>) -> Response {
    let vis = visible(&user);
    let cfg = m.config();
    let Some(cam) = cfg.cameras.iter().find(|c| c.id == id && c.talk && sees(&vis, &id)) else {
        return no_camera();
    };
    if r.on {
        crate::siren::ready(cam);
    } else {
        crate::talk::cool(&id);
    }
    done()
}

#[derive(Deserialize)]
pub(super) struct SayReq {
    text: String,
}

/// Live view → "Say": the camera's speaker says the typed words.
pub(super) async fn say(State(m): App, Path(id): Path<String>, user: Viewer, Json(r): Json<SayReq>) -> Response {
    let vis = visible(&user);
    let cfg = m.config();
    let Some(cam) = cfg.cameras.iter().find(|c| c.id == id && sees(&vis, &id)).cloned() else {
        return no_camera();
    };
    if !cam.talk {
        return err(StatusCode::BAD_REQUEST, "two-way audio is off for this camera (camera settings → Recording)");
    }
    let who = who(&user).0;
    match crate::siren::say(&m, &cam, &r.text, if who.is_empty() { "someone" } else { &who }).await {
        Ok(seconds) => Json(json!({"ok": true, "seconds": seconds})).into_response(),
        Err(e) => bad(e),
    }
}

/// Live view → 🚨 Siren: the alarm and spoken warnings through the
/// camera's speaker, in the background, for the set time or until stopped.
pub(super) async fn siren_start(State(m): App, Path(id): Path<String>, user: Viewer) -> Response {
    let vis = visible(&user);
    let cfg = m.config();
    let Some(cam) = cfg.cameras.iter().find(|c| c.id == id && sees(&vis, &id)).cloned() else {
        return no_camera();
    };
    if !cam.talk {
        return err(StatusCode::BAD_REQUEST, "two-way audio is off for this camera (camera settings → Recording)");
    }
    let who = who(&user).0;
    match crate::siren::sound(m.clone(), cam, if who.is_empty() { "someone".into() } else { who }).await {
        Ok(seconds) => Json(json!({"ok": true, "seconds": seconds})).into_response(),
        Err(e) if crate::siren::is_running(&id) && format!("{e}").contains("already sounding") => err(StatusCode::CONFLICT, "the siren is already sounding on this camera"),
        Err(e) => bad(e),
    }
}

pub(super) async fn siren_stop(Path(id): Path<String>) -> Response {
    crate::siren::stop(&id);
    StatusCode::NO_CONTENT.into_response()
}

/// Settings → Voice, siren & talking: hear a few seconds of the siren here.
pub(super) async fn siren_preview(State(m): App, Json(t): Json<crate::config::TtsConfig>) -> Response {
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
    ([(header::CONTENT_TYPE, "audio/wav")], crate::tts::wav(&s)).into_response()
}

/// Settings → Voice, siren & talking: voices that can be downloaded (Piper).
pub(super) async fn tts_downloads() -> Response {
    Json(crate::piper::catalog()).into_response()
}

pub(super) async fn tts_download(Path(id): Path<String>) -> Response {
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

pub(super) async fn tts_download_delete(Path(id): Path<String>) -> Response {
    match crate::piper::delete(&id) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => bad(e),
    }
}

/// Settings → Voice, siren & talking: the voices this computer has.
pub(super) async fn tts_voices() -> Response {
    Json(crate::tts::voices().await).into_response()
}

#[derive(Deserialize)]
pub(super) struct PreviewReq {
    text: String,
    #[serde(flatten)]
    tts: crate::config::TtsConfig,
}

/// Settings → Voice, siren & talking: hear it here (a WAV file, as the camera would get it).
pub(super) async fn tts_preview(State(m): App, Json(r): Json<PreviewReq>) -> Response {
    let ffmpeg = m.config().server.ffmpeg_path.clone();
    match crate::tts::speak(&ffmpeg, &r.text, &r.tts).await {
        Ok(s) => ([(header::CONTENT_TYPE, "audio/wav")], crate::tts::wav(&s)).into_response(),
        Err(e) => bad(e),
    }
}
