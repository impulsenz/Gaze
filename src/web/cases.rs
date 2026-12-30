//! The Evidence Locker (cases.rs): cases, what is added to them, and their ZIP.

use super::*;

/// Save one picture of a video as `out` (`from`, `how`: more options before and after the video).
async fn first_picture(ffmpeg: &str, video: &std::path::Path, from: &[&str], how: &[&str], out: &std::path::Path) -> bool {
    let mut cmd = crate::load::cmd(ffmpeg);
    cmd.args(["-hide_banner", "-loglevel", "error", "-y"])
        .args(ffmpeg::angle_args(video).await)
        .args(from)
        .arg("-i")
        .arg(video)
        .args(["-frames:v", "1"])
        .args(how)
        .arg(out)
        .stdin(std::process::Stdio::null());
    crate::ran::output(&mut cmd, Duration::from_secs(300)).await.is_ok_and(|o| o.status.success()) && out.exists()
}

/// The cases this account may see: every case, but only the items of
/// cameras it can see.
pub(super) async fn cases_list(State(m): App, user: Viewer) -> Response {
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
pub(super) struct CaseReq {
    name: String,
    #[serde(default)]
    notes: String,
}

pub(super) async fn cases_create(user: Viewer, Json(r): Json<CaseReq>) -> Response {
    match crate::cases::create(&r.name, &r.notes) {
        Ok(c) => {
            tracing::info!("Evidence Locker: case “{}” created{}", c.name, user.map(|u| format!(" by {}", u.username)).unwrap_or_default());
            Json(c).into_response()
        }
        Err(e) => bad(e),
    }
}

/// A case holding footage of cameras this account can't see: only accounts
/// that see every camera may change or delete it as a whole.
fn case_hidden_from(user: &Viewer, id: &str) -> bool {
    match (visible(user), crate::cases::get(id)) {
        (Some(v), Some(c)) => c.items.iter().any(|i| !v.contains(&i.camera)),
        _ => false,
    }
}

/// An item of footage from a camera this account can't see.
fn case_item_hidden_from(user: &Viewer, id: &str, item: &str) -> bool {
    match (visible(user), crate::cases::get(id)) {
        (Some(v), Some(c)) => c.items.iter().any(|i| i.id == item && !v.contains(&i.camera)),
        _ => false,
    }
}

pub(super) async fn cases_update(user: Viewer, Path(id): Path<String>, Json(r): Json<CaseReq>) -> Response {
    if case_hidden_from(&user, &id) {
        return err(StatusCode::FORBIDDEN, "this case holds footage of cameras your account can't see");
    }
    match crate::cases::rename(&id, &r.name, &r.notes) {
        Ok(c) => Json(c).into_response(),
        Err(e) => bad(e),
    }
}

pub(super) async fn cases_delete(user: Viewer, Path(id): Path<String>) -> Response {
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
pub(super) struct CaseItemReq {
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
pub(super) async fn cases_add_item(State(m): App, user: Viewer, Path(id): Path<String>, Json(r): Json<CaseItemReq>) -> Response {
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
    let has_picture = ev.as_ref().is_some_and(|e| e.thumb.is_some());
    let parts = match r.kind {
        Kind::Alert | Kind::Clip => library::export_best(&c, from, to).await.parts,
        Kind::Image if !has_picture => library::export_best(&c, from, from + crate::clock::Duration::seconds(2)).await.parts,
        Kind::Image => Vec::new(),
    };
    if parts.is_empty() {
        match r.kind {
            Kind::Clip => return err(StatusCode::NOT_FOUND, "no recordings in that time range"),
            Kind::Image if !has_picture => return err(StatusCode::NOT_FOUND, "no recording at that moment"),
            Kind::Alert if !alert_clip && !has_picture => return err(StatusCode::NOT_FOUND, "no footage found to add"),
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
        added_by: who(&user).0,
        protected: true,
        copying: true,
        error: String::new(),
    };
    let it = match crate::cases::add(&id, item) {
        Ok(it) => it,
        Err(e) => return bad(e),
    };
    tracing::info!("Evidence Locker: “{}” added to a case (protected); copying it", it.title);
    let (case, item_id, kind, data_dir) = (id, it.id.clone(), r.kind, m.data_dir.clone());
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
pub(super) struct CaseItemUpdate {
    #[serde(default)]
    protected: Option<bool>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    notes: Option<String>,
}

pub(super) async fn cases_update_item(user: Viewer, Path((id, item)): Path<(String, String)>, Json(r): Json<CaseItemUpdate>) -> Response {
    if case_item_hidden_from(&user, &id, &item) {
        return err(StatusCode::FORBIDDEN, "your account can't see this camera");
    }
    // Unprotecting lets the footage be deleted: administrators only.
    let admin = user.as_ref().is_none_or(|u| u.role == crate::users::Role::Admin);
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
                    user.map(|u| format!(" by {}", u.username)).unwrap_or_default()
                );
            }
            Json(it).into_response()
        }
        Err(e) => bad(e),
    }
}

pub(super) async fn cases_remove_item(user: Viewer, Path((id, item)): Path<(String, String)>) -> Response {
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
) -> Result<Vec<String>, String> {
    let _ = std::fs::create_dir_all(&tmpdir);
    // Each video's format; with "playable", a copy any web browser can play of those that aren't (H.265 is not
    // played by Chrome or Firefox: the review page's videos stayed empty). The original stays in the ZIP too.
    let mut prep = crate::cases::Prepared::default();
    let tmp_copies: Vec<PathBuf> = {
        let mut todo = Vec::new();
        for c in &cases {
            let Some(dir) = crate::cases::case_dir(&c.id) else { continue };
            for i in c.items.iter().filter(|i| sees(&vis, &i.camera)) {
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
                cmd.args(["-hide_banner", "-loglevel", "error", "-y"])
                    .args(ffmpeg::angle_args(&src).await)
                    .arg("-i")
                    .arg(&src)
                    .args([
                        "-map",
                        "0:v:0",
                        "-map",
                        "0:a:0?",
                        "-vf",
                        ffmpeg::NO_ANGLE,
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
    let res = tokio::task::spawn_blocking(move || crate::cases::export_zip(&cases, &out, &|cam| sees(&vis, cam), password.as_deref(), &prep)).await;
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
async fn cases_zip(m: &Manager, user: &Viewer, cases: Vec<crate::cases::Case>, name: String, req: Request) -> Response {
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

pub(super) async fn cases_export(State(m): App, user: Viewer, Path(id): Path<String>, req: Request) -> Response {
    let Some(c) = crate::cases::get(&id) else { return err(StatusCode::NOT_FOUND, "no such case") };
    let name = c.name.clone();
    cases_zip(&m, &user, vec![c], name, req).await
}

pub(super) async fn cases_export_all(State(m): App, user: Viewer, req: Request) -> Response {
    let all = crate::cases::list();
    if all.is_empty() {
        return err(StatusCode::NOT_FOUND, "no cases to export");
    }
    cases_zip(&m, &user, all, "Evidence Locker".into(), req).await
}

/// How the page asks for a ZIP: the password it is locked with (never kept), and whether to make videos a web
/// browser can't play (H.265) playable.
#[derive(Deserialize)]
pub(super) struct ExportOptions {
    #[serde(default)]
    password: String,
    #[serde(default)]
    playable: bool,
}

/// Make the ZIP in the background (System → Tasks), kept in System → Downloads to download (again) when it's
/// ready. Replies at once with its id in the downloads.
fn cases_export_start(m: &Manager, user: &Viewer, cases: Vec<crate::cases::Case>, name: String, o: ExportOptions) -> Response {
    let password = Some(o.password).filter(|p| !p.is_empty());
    if password.as_ref().is_some_and(|p| p.chars().count() < 6) {
        return err(StatusCode::BAD_REQUEST, "use a password of at least 6 characters");
    }
    let vis = visible(user);
    let mut cameras: Vec<String> = cases.iter().flat_map(|c| c.items.iter().map(|i| i.camera.clone())).filter(|c| sees(&vis, c)).collect();
    cameras.sort();
    cameras.dedup();
    let items: usize = cases.iter().map(|c| c.items.iter().filter(|i| sees(&vis, &i.camera)).count()).sum();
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
            tokio::time::sleep(Duration::from_secs(1)).await;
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

pub(super) async fn cases_export_post(State(m): App, user: Viewer, Path(id): Path<String>, Json(o): Json<ExportOptions>) -> Response {
    let Some(c) = crate::cases::get(&id) else { return err(StatusCode::NOT_FOUND, "no such case") };
    let name = c.name.clone();
    cases_export_start(&m, &user, vec![c], name, o)
}

pub(super) async fn cases_export_all_post(State(m): App, user: Viewer, Json(o): Json<ExportOptions>) -> Response {
    let all = crate::cases::list();
    if all.is_empty() {
        return err(StatusCode::NOT_FOUND, "no cases to export");
    }
    cases_export_start(&m, &user, all, "Evidence Locker".into(), o)
}

/// A file kept in a case (only the case's own files, by name).
pub(super) async fn cases_file(user: Viewer, Path((id, name)): Path<(String, String)>, req: Request) -> Response {
    let Some(case) = crate::cases::get(&id) else {
        return err(StatusCode::NOT_FOUND, "no such case");
    };
    let vis = visible(&user);
    let ok = case.items.iter().any(|i| (i.video.as_deref() == Some(name.as_str()) || i.picture.as_deref() == Some(name.as_str())) && sees(&vis, &i.camera));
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
        res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=31536000, immutable"));
    }
    res
}
