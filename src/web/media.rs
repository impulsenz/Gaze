//! The files themselves, for the player: recordings, alert videos and pictures, time-lapse previews.

use super::*;

// ---------- files ----------

/// A recording, in the byte ranges the player asks for, read through the
/// block reader (files kept open, large reads, read-ahead: see vstore.rs).
async fn serve_video(path: PathBuf, req: Request, download: Option<String>) -> Response {
    let p = path.clone();
    let Ok(Ok((len, modified))) = tokio::task::spawn_blocking(move || crate::vstore::meta(&p)).await else {
        return err(StatusCode::NOT_FOUND, "not found");
    };
    let head = req.method() == Method::HEAD;
    let range = req.headers().get(header::RANGE).and_then(|v| v.to_str().ok()).map(String::from);
    let etag = format!("\"{len:x}-{:x}\"", modified.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()));
    let growing = modified.elapsed().map_or(true, |e| e < Duration::from_secs(90));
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

/// Content-Disposition for a download: a plain-ASCII name for old browsers
/// and the exact (UTF-8) name for the rest.
pub(super) fn attachment(name: &str) -> String {
    let ascii: String = name.chars().map(|c| if c.is_ascii_graphic() || c == ' ' { if c == '"' { '\'' } else { c } } else { '_' }).collect();
    let enc: String = name.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
    format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{enc}")
}

/// A name without characters Windows doesn't allow in file names.
pub(super) fn file_safe(s: &str) -> String {
    let t: String = s.chars().map(|c| if r#"<>:"/\|?*"#.contains(c) || c.is_control() { '-' } else { c }).collect();
    let t = t.trim().trim_end_matches('.').to_string();
    if t.is_empty() { "camera".into() } else { t }
}

/// What a downloaded file is called: the camera's name and the time of the
/// footage, e.g. "Front Door 2026-11-12 09-01-40.mp4" (the file's own name
/// when the time isn't known).
pub(super) fn download_name(camera: &str, when: Option<DateTime<Local>>, file: &str) -> String {
    let ext = std::path::Path::new(file).extension().and_then(|e| e.to_str()).unwrap_or("mp4");
    match when {
        Some(t) => format!("{} {}.{ext}", file_safe(camera), t.format("%Y-%m-%d %H-%M-%S")),
        None => file.to_string(),
    }
}

/// Serve a file with range support. It is sent as a download when `name` is
/// given and either `force` is set or the URL has `?download`.
pub(super) async fn serve_file(path: PathBuf, req: Request, name: Option<String>, force: bool) -> Response {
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

pub(super) async fn serve_recording(State(m): App, Path((id, name)): Path<(String, String)>, req: Request) -> Response {
    let c = camera!(m, id);
    match storage::resolve(&c.dir, &name) {
        Ok(p) => {
            let dl = download_name(&c.cfg.name, storage::parse_start(&name), &name);
            serve_file(p, req, Some(dl), false).await
        }
        Err(e) => err(StatusCode::NOT_FOUND, e),
    }
}

pub(super) async fn serve_timeline_file(State(m): App, Path((id, name)): Path<(String, String)>, req: Request) -> Response {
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
pub(super) fn alert_file_time(c: &crate::manager::CameraRuntime, name: &str) -> Option<DateTime<Local>> {
    let id = name.split('.').next().unwrap_or(name).trim_end_matches("-hd");
    c.events.get(id).map(|e| e.clip_start.unwrap_or(e.start))
}

pub(super) async fn serve_event_file(State(m): App, Path((id, name)): Path<(String, String)>, req: Request) -> Response {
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

/// Resolve "rec"/"clip" + name to a file of the camera.
pub(super) fn media_path(c: &crate::manager::CameraRuntime, kind: &str, name: &str) -> anyhow::Result<PathBuf> {
    match kind {
        "clip" => storage::resolve(c.events.dir(), name),
        "tl" => storage::resolve(&storage::timeline_dir(&c.dir), name),
        _ => storage::resolve(&c.dir, name),
    }
}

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

/// Only a couple of preview jobs at a time.
static THUMB_JOBS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(3);

pub(super) async fn recording_thumb(State(m): App, Path((id, name)): Path<(String, String)>, req: Request) -> Response {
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
                return failed(e);
            }
        }
    }
    serve_file(cache, req, None, false).await
}

// ---------- playlists ----------

#[derive(Deserialize)]
pub(super) struct HlsQuery {
    from: DateTime<crate::clock::FixedOffset>,
    to: DateTime<crate::clock::FixedOffset>,
    /// Reaches now: a growing playlist (see hls::playlist_as).
    #[serde(default)]
    live: bool,
    /// Seconds per piece fetched (bigger with fewer cameras on screen).
    #[serde(default)]
    part: Option<f64>,
}

/// A camera's recordings of one stream ("sub" or "main", path ends in
/// `.m3u8`) between two times, as one continuous HLS playlist (see hls.rs).
/// HD alert clips aren't in it (they're played as files).
pub(super) async fn hls_playlist(State(m): App, user: Viewer, Path((id, stream)): Path<(String, String)>, Query(q): Query<HlsQuery>) -> Response {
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
pub(super) async fn hls_file_playlist(State(m): App, user: Viewer, Path((id, kind, name)): Path<(String, String, String)>) -> Response {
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

// ---------- video a browser can't play, converted ----------

#[derive(Deserialize)]
pub(super) struct PlayQuery {
    #[serde(default)]
    t: f64,
    /// The picture plays as it is (H.264): only the sound is made AAC —
    /// for recordings whose sound the browser can't play (light work).
    #[serde(default)]
    copy: bool,
    /// Only this many seconds of it (0: to its end).
    #[serde(default)]
    len: f64,
}

/// Videos being converted for the browser at once.
pub(super) static CONVERSIONS: std::sync::LazyLock<Arc<tokio::sync::Semaphore>> = std::sync::LazyLock::new(|| Arc::new(tokio::sync::Semaphore::new(6)));

/// An alert's video, small enough for the notification on a phone (the Home Assistant integration asks for it). "Too early"
/// while the alert goes on or its recording isn't finished: to be asked for again.
pub(super) async fn phone_video(State(m): App, Path((id, event)): Path<(String, String)>) -> Response {
    let c = camera!(m, id);
    let Some(e) = c.events.get(&event) else { return err(StatusCode::NOT_FOUND, "no such alert") };
    let early = || err(StatusCode::TOO_EARLY, "the alert's video isn't finished yet");
    if c.in_progress(&e) {
        return early();
    }
    let Ok(_permit) = CONVERSIONS.clone().try_acquire_owned() else { return early() };
    match crate::notify::phone_clip(&c, &m.config(), &m.data_dir.join("tmp"), &e).await {
        Ok(Some(video)) => ([(header::CONTENT_TYPE, "video/mp4"), (header::CACHE_CONTROL, "no-store")], video).into_response(),
        Ok(None) => early(),
        Err(why) => err(StatusCode::NOT_FOUND, format!("{why:#}")),
    }
}

/// Play a recording converted to H.264 on the fly, for browsers that cannot
/// play the camera's own format (usually H.265). Starts at `t` seconds; the
/// player asks again with a new `t` when seeking.
pub(super) async fn play_converted(State(m): App, Path((id, kind, name)): Path<(String, String, String)>, Query(q): Query<PlayQuery>) -> Response {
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
    let gpu = hw.uses_gpu();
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
        let mut cmd = converter(&cfg.server.ffmpeg_path, hw, gpu, &src, ffmpeg::angle_args(&src).await, &q);
        cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).kill_on_drop(true);
        let (mut child, said) = match crate::ran::start(&mut cmd, &format!("[{}] converting for a browser", c.cfg.name)) {
            Ok(c) => c,
            Err(e) => return failed(e),
        };
        said.listen(child.stderr.take());
        let mut r = tokio_util::io::ReaderStream::new(child.stdout.take().unwrap());
        use futures_util::StreamExt;
        // (Starting a graphics card's encoder can take several seconds.)
        let first = tokio::time::timeout(Duration::from_secs(40), r.next()).await;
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
fn converter(ffmpeg: &str, hw: &crate::config::HardwareConfig, gpu: bool, src: &std::path::Path, angle: Option<&str>, q: &PlayQuery) -> tokio::process::Command {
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
    let len = if q.len > 0.0 { vec!["-t".to_string(), format!("{:.3}", q.len)] } else { Vec::new() };
    if q.copy {
        // Only the sound changes: picture copied as it is.
        cmd.args(["-ss", &format!("{:.3}", q.t.max(0.0))])
            .args(&len)
            .arg("-i")
            .arg(src)
            .args(["-map", "0:v:0", "-map", "0:a:0?", "-c:v", "copy", "-c:a", "aac", "-b:a", "64k"])
            .args(["-f", "mp4", "-movflags", "frag_keyframe+empty_moov+default_base_moof", "pipe:1"]);
    } else {
        if gpu {
            cmd.args(ffmpeg::decode_args(hw, false));
        }
        cmd.args(angle);
        cmd.args(["-ss", &format!("{:.3}", q.t.max(0.0))])
            .args(&len)
            .arg("-i")
            .arg(src)
            .args(["-map", "0:v:0", "-map", "0:a:0?", "-vf", &format!("{},scale='min(1920,iw)':-2", ffmpeg::NO_ANGLE)])
            .args(out)
            .args(["-c:a", "aac", "-b:a", "96k", "-f", "mp4", "-movflags", "frag_keyframe+empty_moov+default_base_moof", "pipe:1"]);
    }
    cmd
}

// ---------- scrub previews (scrub.rs) ----------

#[derive(Deserialize)]
pub(super) struct ScrubQuery {
    from: i64,
    to: i64,
}

/// Which hours of a camera have time-lapse pictures, and which slots of them.
pub(super) async fn scrub_hours(State(m): App, Path(id): Path<String>, Query(q): Query<ScrubQuery>) -> Response {
    if !crate::picturelog::enabled() {
        return Json(json!({ "cols": crate::scrub::COLS, "per_page": crate::scrub::PER_PAGE, "hours": [] })).into_response();
    }
    let c = camera!(m, id);
    let out = tokio::task::spawn_blocking(move || crate::scrub::describe(&c.cfg.id, &c.dir, q.from, q.to)).await.unwrap_or_default();
    Json(out).into_response()
}

/// The zoomed-out levels: `<step>-<start>-<version>.json` says what that overview sheet holds (making it if it isn't
/// there), the `.jpg` it names is the sheet itself.
pub(super) async fn scrub_overview(State(m): App, Path((id, name)): Path<(String, String)>, req: Request) -> Response {
    let c = camera!(m, id);
    let Some(file) = crate::scrub::overview_file(&c.dir, &name) else { return err(StatusCode::NOT_FOUND, "no such page") };
    let mut res = if name.ends_with(".json") {
        let mut parts = name.split('-');
        let (Some(step), Some(block)) = (parts.next().and_then(|s| s.parse().ok()), parts.next().and_then(|s| s.parse().ok())) else {
            return err(StatusCode::BAD_REQUEST, "bad name");
        };
        let (cid, dir) = (c.cfg.id.clone(), c.dir.clone());
        drop(c);
        match tokio::task::spawn_blocking(move || crate::scrub::overview(&cid, &dir, step, block)).await {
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
pub(super) async fn scrub_page(State(m): App, Path((id, h, n)): Path<(String, i64, u32)>, req: Request) -> Response {
    let c = camera!(m, id);
    let file = crate::scrub::page_path(&c.dir, h, n);
    if h % crate::scrub::HOUR_MS != 0 || !file.is_file() {
        return err(StatusCode::NOT_FOUND, "no such page");
    }
    let mut res = serve_file(file, req, None, false).await;
    res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("max-age=31536000, immutable"));
    res
}

// ---------- footage that is on another GAZE ----------

/// Files of a camera brought in from another server (its recordings, alert
/// clips and pictures, time-lapse, video pieces): passed on from there, so
/// it plays here like this server's own.
pub(super) async fn remote_footage(State(m): App, req: Request, next: Next) -> Response {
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
    let user = req.extensions().get::<CurrentUser>().cloned().map(Extension);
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
        Method::DELETE => reqwest::Method::DELETE,
        Method::GET | Method::HEAD => reqwest::Method::GET,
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
    let headers: Vec<(header::HeaderName, HeaderValue)> =
        keep.iter().filter_map(|k| resp.headers().get(k.as_str()).and_then(|v| HeaderValue::from_bytes(v.as_bytes()).ok()).map(|v| (k.clone(), v))).collect();
    let ct = resp.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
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

pub(super) fn percent_decode(s: &str) -> String {
    crate::address::pct_decode(&s.replace('+', " "))
}
