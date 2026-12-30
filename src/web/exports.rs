//! Videos made to keep: cut from the recordings, time-lapse, the list of downloads, and sharing one.

use super::*;

// ---------- cut from the recordings ----------

#[derive(Deserialize)]
pub(super) struct ExportStart {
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

/// What a download (System → Downloads) says when its task was cancelled.
pub(super) const CANCELLED: &str = "Cancelled";

/// Start making a video of a time range in the chosen quality, as a task
/// (System → Tasks, and a progress bar in the page): joining pieces takes a
/// moment, re-encoding a mix of HD and sub-stream takes a while, and the page
/// shows how far it is instead of a download that seems stuck.
pub(super) async fn export_start(State(m): App, user: Viewer, Json(q): Json<ExportStart>) -> Response {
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
    // card when one is set up (Settings → Performance & tasks) and works.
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
pub(super) struct ExportStatusQuery {
    #[serde(default)]
    download: Option<String>,
}

/// How far a video being made is; with `?download=1` (once it's ready) the
/// file itself (also `GET /api/downloads/{id}`).
pub(super) async fn export_status(user: Viewer, Path(id): Path<String>, Query(q): Query<ExportStatusQuery>, req: Request) -> Response {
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

#[derive(Deserialize)]
pub(super) struct ExportQuery {
    camera: String,
    from: DateTime<crate::clock::FixedOffset>,
    to: DateTime<crate::clock::FixedOffset>,
}

/// Cut a time range out of the recordings and download it as one MP4 (HD
/// where there is any; alert videos shared from the page).
pub(super) async fn export_clip(State(m): App, user: Viewer, Query(q): Query<ExportQuery>, req: Request) -> Response {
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
    let plan = library::export_best(&c, from, to).await;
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
pub(super) async fn with_display(
    cfg: &Config,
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

// ---------- time-lapse ----------

/// Recorded footage for a time-lapse made from the video: (file, from
/// seconds into it, for seconds), in order, no stretch twice. The
/// sub-stream where it was recorded, otherwise the main stream; `hd`: the
/// main stream only.
pub(super) fn timelapse_footage(segs: Vec<library::Segment>, dir: &std::path::Path, from: DateTime<Local>, to: DateTime<Local>, hd: bool) -> Vec<(PathBuf, f64, f64)> {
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
        out.push((segment_path(dir, &s), (a - s.start).num_milliseconds() as f64 / 1000.0, (b - a).num_milliseconds() as f64 / 1000.0));
        cursor = b;
    }
    out
}

#[derive(Deserialize)]
pub(super) struct TimelapseQuery {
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

/// A time-lapse video (MP4) of any stretch of time, made from the
/// time-lapse pictures already kept (a whole day takes seconds), or from
/// frames of the recorded video (`source=video`: sharper and at any
/// spacing, but the footage is read through, so it takes longer).
pub(super) async fn timelapse_export(State(m): App, user: Viewer, Query(q): Query<TimelapseQuery>) -> Response {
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
    let ffmpeg_path = m.config().server.ffmpeg_path;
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
        Err(e) => return failed(e),
    };
    said.listen(child.stderr.take());
    let mut stdin = child.stdin.take().unwrap();
    let of = c.cfg.name.clone();
    let ffmpeg2 = ffmpeg_path;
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
            x.args(ffmpeg::angle_args(&file).await)
                .args(["-ss", &format!("{at:.3}"), "-i"])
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

// ---------- kept to download again (downloads.rs) ----------

/// A kept download this account may see (`downloads::may_see`), with its file's path.
fn download_for(user: &Viewer, id: &str) -> Option<(crate::downloads::Download, PathBuf)> {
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
pub(super) async fn downloads_list(State(m): App, user: Viewer) -> Response {
    let (name, admin) = who(&user);
    let vis = visible(&user);
    let list: Vec<_> = crate::downloads::list().into_iter().filter(|d| crate::downloads::may_see(d, &name, admin, vis.as_deref())).collect();
    let s = &m.config().storage;
    Json(json!({"downloads": list, "keep_days": s.downloads_keep_days, "max_gb": s.downloads_max_gb})).into_response()
}

pub(super) async fn downloads_file(user: Viewer, Path(id): Path<String>, req: Request) -> Response {
    match download_for(&user, &id) {
        Some((d, path)) => serve_download(d, path, req).await,
        None => err(StatusCode::NOT_FOUND, "that download is no longer here"),
    }
}

/// Delete a kept download; one still being made is cancelled instead (its task stops, and it stays in the
/// list as cancelled).
pub(super) async fn downloads_delete(user: Viewer, Path(id): Path<String>) -> Response {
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

// ---------- sharing ----------

/// Share → Email: the biggest request (the picture and the video, base64).
pub(super) const SHARE_EMAIL_MAX: usize = 36 * 1024 * 1024;

/// The biggest video attached to a shared email (mail servers refuse about 25 MB with the encoding).
const SHARE_VIDEO_MAX: usize = 18 * 1024 * 1024;

#[derive(Deserialize)]
pub(super) struct ShareEmail {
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
pub(super) async fn share_email(State(m): App, user: Viewer, Json(r): Json<ShareEmail>) -> Response {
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
            let who = who(&user).0;
            tracing::info!(target: "event", "{who} shared an alert of {} by email to {}", r.camera, to.join(", "));
            Json(json!({"message": format!("Sent to {}", to.join(", "))})).into_response()
        }
        Err(e) => err(StatusCode::BAD_GATEWAY, crate::oswhy::whole(&e)),
    }
}

#[derive(Deserialize)]
pub(super) struct ShareCloudQuery {
    camera: String,
    name: String,
}

/// Largest video shared to the cloud from the page.
const SHARE_CLOUD_MAX: u64 = 1024 * 1024 * 1024;

/// Share → a video too big for email: into the backup destination's "GAZE
/// shared" folder, with a link where rclone can make one.
pub(super) async fn share_cloud(State(m): App, user: Viewer, Query(q): Query<ShareCloudQuery>, body: Body) -> Response {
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
            return bad(e);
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
pub(super) async fn save_upload(body: Body, path: &std::path::Path, max: u64) -> anyhow::Result<u64> {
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
