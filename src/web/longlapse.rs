//! Long-term time-lapse (longlapse.rs).

use super::*;

/// The entry an id names, when the account may see its camera.
#[allow(clippy::result_large_err)]
fn longlapse_entry(m: &Manager, user: &Viewer, id: &str) -> Result<crate::config::LongLapse, Response> {
    let e = m.config().longlapse.into_iter().find(|e| e.id == id).ok_or_else(|| err(StatusCode::NOT_FOUND, "no such time-lapse"))?;
    match camera_denied(user, &e.camera) {
        Some(r) => Err(r),
        None => Ok(e),
    }
}

pub(super) async fn longlapse_list(State(m): App, user: Viewer) -> Response {
    let vis = visible(&user);
    let out: Vec<_> = m
        .config()
        .longlapse
        .into_iter()
        .filter(|e| sees(&vis, &e.camera))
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

pub(super) async fn longlapse_capture(State(m): App, user: Viewer, Path(id): Path<String>) -> Response {
    let e = match longlapse_entry(&m, &user, &id) {
        Ok(e) => e,
        Err(r) => return r,
    };
    match crate::longlapse::capture(&m, &e).await {
        Ok(_) => done(),
        Err(e) => err(StatusCode::BAD_GATEWAY, format!("{e:#}")),
    }
}

fn ll_fps() -> u32 {
    10
}

#[derive(Deserialize)]
pub(super) struct LongLapseVideoReq {
    #[serde(default = "ll_fps")]
    fps: u32,
    #[serde(default)]
    from: Option<crate::clock::NaiveDate>,
    #[serde(default)]
    to: Option<crate::clock::NaiveDate>,
}

/// Makes the video in the background (it can take minutes), as a task (System → Tasks, with Cancel) and as a
/// download (System → Downloads): the page downloads it when it's ready (`id`: the download), and the
/// entry's list of videos shows it too.
pub(super) async fn longlapse_video(State(m): App, user: Viewer, Path(id): Path<String>, Json(r): Json<LongLapseVideoReq>) -> Response {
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
    let cam_name = m.config().cameras.iter().find(|c| c.id == e.camera).map_or_else(|| e.camera.clone(), |c| c.name.clone());
    let (first, last) = (pics[0].date, pics[pics.len() - 1].date);
    let title = format!("Long-term time-lapse: {cam_name}, {} to {} ({} pictures, {} a second)", first.format("%d %b %Y"), last.format("%d %b %Y"), pics.len(), r.fps.clamp(1, 60));
    let name = format!("{} long-term time-lapse {} to {}.mp4", file_safe(&cam_name), first.format("%Y-%m-%d"), last.format("%Y-%m-%d"));
    let (dl, dl_path) = match crate::downloads::begin("timelapse", title, name, vec![e.camera.clone()], who(&user).0) {
        Ok(x) => x,
        Err(e) => return bad(e),
    };
    crate::downloads::progress(&dl, 0.0, pics.len() as f64);
    let (mgr, dl2) = (m, dl.clone());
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

pub(super) async fn longlapse_pic(State(m): App, user: Viewer, Path((id, name)): Path<(String, String)>, req: Request) -> Response {
    if let Err(r) = longlapse_entry(&m, &user, &id) {
        return r;
    }
    match longlapse_path(&m, &id, "", &name).filter(|p| p.is_file()) {
        Some(p) => serve_file(p, req, Some(format!("{id}-{name}")), false).await,
        None => err(StatusCode::NOT_FOUND, "no such picture"),
    }
}

pub(super) async fn longlapse_thumb(State(m): App, user: Viewer, Path((id, name)): Path<(String, String)>, req: Request) -> Response {
    if let Err(r) = longlapse_entry(&m, &user, &id) {
        return r;
    }
    let Some(full) = longlapse_path(&m, &id, "", &name).filter(|p| p.is_file()) else { return err(StatusCode::NOT_FOUND, "no such picture") };
    let dir = full.parent().map(std::path::Path::to_path_buf).unwrap_or_default();
    match tokio::task::spawn_blocking(move || crate::longlapse::thumbnail(&dir, &name)).await {
        Ok(Ok(p)) => serve_file(p, req, None, false).await,
        Ok(Err(e)) => failed(e),
        Err(e) => failed(e),
    }
}

pub(super) async fn longlapse_video_file(State(m): App, user: Viewer, Path((id, name)): Path<(String, String)>, req: Request) -> Response {
    if let Err(r) = longlapse_entry(&m, &user, &id) {
        return r;
    }
    match longlapse_path(&m, &id, "videos", &name).filter(|p| p.is_file()) {
        Some(p) => serve_file(p, req, Some(format!("{id}-{name}")), false).await,
        None => err(StatusCode::NOT_FOUND, "no such video"),
    }
}

pub(super) async fn longlapse_delete_pic(State(m): App, user: Viewer, Path((id, name)): Path<(String, String)>) -> Response {
    if let Err(r) = longlapse_entry(&m, &user, &id) {
        return r;
    }
    match longlapse_path(&m, &id, "", &name) {
        Some(p) => {
            let _ = std::fs::remove_file(p.parent().unwrap_or(&p).join("thumbs").join(&name));
            match std::fs::remove_file(&p) {
                Ok(_) => done(),
                Err(e) => err(StatusCode::NOT_FOUND, e),
            }
        }
        None => err(StatusCode::NOT_FOUND, "no such picture"),
    }
}

pub(super) async fn longlapse_delete_video(State(m): App, user: Viewer, Path((id, name)): Path<(String, String)>) -> Response {
    if let Err(r) = longlapse_entry(&m, &user, &id) {
        return r;
    }
    match longlapse_path(&m, &id, "videos", &name) {
        Some(p) => match std::fs::remove_file(&p) {
            Ok(_) => done(),
            Err(e) => err(StatusCode::NOT_FOUND, e),
        },
        None => err(StatusCode::NOT_FOUND, "no such video"),
    }
}
