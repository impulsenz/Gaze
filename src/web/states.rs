//! Learned states (states.rs), your own kinds of things (things.rs), and the spot where packages are left (parcel.rs).

use super::*;
use anyhow::Context;

// ---------- learned states ----------

fn state_interval() -> u32 {
    10
}

/// The state, if the account may see its camera.
fn state_for(m: &Manager, user: &Viewer, id: &str) -> Result<crate::states::State, Response> {
    let Some(s) = store_of(m, id).get(id) else {
        return Err(err(StatusCode::NOT_FOUND, "no such state"));
    };
    if let Some(denied) = camera_denied(user, &s.camera) {
        return Err(denied);
    }
    Ok(s)
}

pub(super) async fn states_list(State(m): App, user: Viewer) -> Response {
    let vis = visible(&user);
    let list: Vec<_> = m.states.all().into_iter().filter(|s| sees(&vis, &s.camera)).map(|s| m.states.info(&s)).collect();
    Json(list).into_response()
}

#[derive(Deserialize)]
pub(super) struct StateReq {
    #[serde(default)]
    camera: String,
    name: String,
    #[serde(default)]
    region: Option<[f32; 4]>,
    #[serde(default = "state_interval")]
    interval_secs: u32,
    #[serde(default)]
    notify: bool,
    #[serde(default)]
    labels: Vec<String>,
    /// The painted area (its box becomes the region); "" = `region` alone.
    #[serde(default)]
    mask: String,
    /// Only say what changing the area would do to the examples.
    #[serde(default)]
    preview: bool,
}

pub(super) async fn states_create(State(m): App, Json(r): Json<StateReq>) -> Response {
    if m.camera(&r.camera).is_none() {
        return no_camera();
    }
    match m.states.create(&r.camera, &r.name, r.region, r.interval_secs, r.notify, &r.labels) {
        Ok(id) => Json(json!({ "ok": true, "id": id })).into_response(),
        Err(e) => bad(e),
    }
}

/// Change a state; with `preview`, only how many examples a new area keeps
/// (cut to it) and loses. Pictures are read and cut off the async threads.
pub(super) async fn states_update(State(m): App, Path(id): Path<String>, Json(r): Json<StateReq>) -> Response {
    let out = tokio::task::spawn_blocking(move || {
        if r.preview { m.states.recut_preview(&id, r.region, &r.mask) } else { m.states.update(&id, &r.name, r.region, &r.mask, r.interval_secs, r.notify) }
    })
    .await;
    match out {
        Ok(Ok(c)) => Json(json!({ "ok": true, "kept": c.kept, "lost": c.lost })).into_response(),
        Ok(Err(e)) => bad(e),
        Err(e) => bad(anyhow::anyhow!("{e}")),
    }
}

pub(super) async fn states_delete(State(m): App, Path(id): Path<String>) -> Response {
    match store_of(&m, &id).delete(&id) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => bad(e),
    }
}

#[derive(Deserialize)]
pub(super) struct ExampleReq {
    label: String,
    /// A moment of the camera's recording to take the picture from (an example from the footage);
    /// none: the camera's picture now.
    #[serde(default)]
    at: Option<DateTime<Local>>,
}

/// Take the camera's picture now (or at a moment of its recording) as an example of a state.
pub(super) async fn states_add_example(State(m): App, user: Viewer, Path(id): Path<String>, Json(r): Json<ExampleReq>) -> Response {
    let s = match state_for(&m, &user, &id) {
        Ok(s) => s,
        Err(e) => return e,
    };
    let Some(rt) = m.camera(&s.camera) else {
        return no_camera();
    };
    // From the footage: the recording's own picture then (its whole picture, as recorded).
    let (frame, hd) = match r.at {
        Some(at) => match crate::states::picture_at(&m, &rt, at).await {
            Ok(f) => (f, true),
            Err(e) => return err(StatusCode::NOT_FOUND, format!("{e:#}")),
        },
        None => match crate::states::picture(&m, &rt, &s).await {
            Ok(x) => x,
            Err(e) => return bad(e),
        },
    };
    // The whole picture is kept too, in full quality where the camera has
    // it, so the area can be changed later and the example cut to it.
    let whole =
        if !hd && rt.cfg.has_sub() { crate::detect::hd_frame(&rt.relay_main, &m.config().server.ffmpeg_path).await.unwrap_or_else(|_| frame.clone()) } else { frame.clone() };
    let piece = crate::states::piece(&s, &frame);
    let out = tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        m.states.add_example(&id, &r.label, &piece.fit(crate::states::THUMB).jpeg(85)?, Some(&whole.fit(crate::states::WHOLE).jpeg(85)?), false)
    });
    answer(out.await)
}

/// The store a learned state or a kind of thing is in (their ids are all different).
fn store_of<'a>(m: &'a Manager, id: &str) -> &'a crate::states::StateStore {
    if m.things.get(id).is_some() { &m.things } else { &m.states }
}

/// "ok", or why not.
fn answer<T>(r: Result<anyhow::Result<T>, tokio::task::JoinError>) -> Response {
    match r {
        Ok(Ok(_)) => done(),
        Ok(Err(e)) => bad(e),
        Err(e) => bad(anyhow::anyhow!("{e}")),
    }
}

/// The pictures waiting to be sorted.
pub(super) async fn states_recent(State(m): App, user: Viewer, Path(id): Path<String>) -> Response {
    if let Err(e) = state_for(&m, &user, &id) {
        return e;
    }
    Json(store_of(&m, &id).recent(&id)).into_response()
}

pub(super) async fn states_recent_pic(State(m): App, user: Viewer, Path((id, file)): Path<(String, String)>, req: Request) -> Response {
    if let Err(e) = state_for(&m, &user, &id) {
        return e;
    }
    match store_of(&m, &id).recent_path(&id, &file) {
        Some(p) => serve_file(p, req, None, false).await,
        None => err(StatusCode::NOT_FOUND, "not found"),
    }
}

#[derive(Deserialize)]
pub(super) struct SortReq {
    files: Vec<String>,
    /// What they show; none: of no use.
    #[serde(default)]
    label: Option<String>,
}

/// Say what pictures show (`StateStore::sort`).
pub(super) async fn states_sort(State(m): App, Path(id): Path<String>, Json(r): Json<SortReq>) -> Response {
    answer(tokio::task::spawn_blocking(move || store_of(&m, &id).sort(&id, &r.files, r.label.as_deref())).await)
}

/// Look through the recordings (or alerts) for pictures to learn from, in the background.
pub(super) async fn states_collect(State(m): App, Path(id): Path<String>) -> Response {
    static NOW: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    if store_of(&m, &id).get(&id).is_none() {
        return err(StatusCode::NOT_FOUND, "no such state");
    }
    {
        let mut now = NOW.locked();
        if now.contains(&id) {
            return err(StatusCode::CONFLICT, "Already looking for pictures.");
        }
        now.push(id.clone());
    }
    // (Waited for: the page shows what was found. It goes on if the page is closed.)
    let found = tokio::spawn(async move {
        let r = crate::states::collect(&m, store_of(&m, &id), &id).await;
        NOW.locked().retain(|x| *x != id);
        r
    });
    match found.await {
        Ok(Ok(n)) => Json(json!({ "ok": true, "found": n })).into_response(),
        Ok(Err(e)) => bad(e),
        Err(e) => bad(anyhow::anyhow!("{e}")),
    }
}

// ---------- your own kinds of things ----------

pub(super) async fn things_list(State(m): App) -> Response {
    let list: Vec<_> = m.things.all().iter().map(|s| m.things.info(s)).collect();
    Json(json!({ "things": list, "objects": crate::things::KINDS, "other": crate::things::OTHER })).into_response()
}

#[derive(Deserialize)]
pub(super) struct ThingReq {
    name: String,
    #[serde(default)]
    object: String,
    #[serde(default)]
    cameras: Vec<String>,
    #[serde(default)]
    names: Vec<String>,
    /// The names nobody wants to be told about.
    #[serde(default)]
    quiet: Vec<String>,
}

pub(super) async fn things_create(State(m): App, Json(r): Json<ThingReq>) -> Response {
    match m.things.create_thing(&r.object, r.cameras, &r.name, &r.names) {
        Ok(id) => Json(json!({ "ok": true, "id": id })).into_response(),
        Err(e) => bad(e),
    }
}

pub(super) async fn things_update(State(m): App, Path(id): Path<String>, Json(r): Json<ThingReq>) -> Response {
    match m.things.update_thing(&id, &r.name, r.cameras, r.quiet) {
        Ok(()) => done(),
        Err(e) => bad(e),
    }
}

#[derive(Deserialize)]
pub(super) struct TeachReq {
    camera: String,
    event: String,
    /// Which of the alert's boxes.
    box_index: usize,
    label: String,
}

/// Learn from an alert: what one of the things in its picture is.
pub(super) async fn things_teach(State(m): App, Path(id): Path<String>, Json(r): Json<TeachReq>) -> Response {
    let Some(rt) = m.camera(&r.camera) else { return no_camera() };
    let out = tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        let e = rt.events.get(&r.event).context("that alert is gone")?;
        let b = e.boxes.get(r.box_index).context("nothing was found there")?;
        let s = m.things.get(&id).context("that kind of thing is gone")?;
        anyhow::ensure!(s.object == crate::ai::canon(&b.label), "that is not a {}", s.object);
        let f = crate::imgutil::decode_jpeg(&std::fs::read(rt.events.dir().join(e.thumb.as_deref().context("the alert has no picture")?))?)?;
        let f = crate::things::cut(&f, [b.x, b.y, b.w, b.h]).context("it is too small in the picture to learn from")?;
        m.things.add_example(&id, &r.label, &f.jpeg(85)?, None, false)
    });
    answer(out.await)
}

#[derive(Deserialize)]
pub(super) struct ParcelAnswer {
    /// The picture of the spot it is about ("…-before.jpg", "…-after.jpg").
    pic: String,
    parcel: bool,
}

/// Your answer about a picture of the package spot: a parcel, or none (`spot.rs` learns from it).
pub(super) async fn parcel_answer(State(m): App, Path(id): Path<String>, Json(r): Json<ParcelAnswer>) -> Response {
    let cfg = m.config();
    let (Some(cam), Some(rt)) = (cfg.cameras.iter().find(|c| c.id == id).cloned(), m.camera(&id)) else { return no_camera() };
    let dir = cfg.camera_dir(&cam);
    let out = tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        crate::spot::answer(&dir, &cam.detect.package_mask, rt.events.dir(), &r.pic, r.parcel)?;
        // The parcel GAZE thinks is there now isn't one: it forgets it.
        let last = crate::detect::parcel_history(&dir).pop();
        if !r.parcel
            && last.is_some_and(|l| l.pic == r.pic && l.parcel == Some(true))
            && let Some(d) = rt.detector()
        {
            d.parcel_reset();
        }
        Ok(())
    });
    answer(out.await)
}

pub(super) async fn states_remove_example(State(m): App, Path((id, thumb)): Path<(String, String)>) -> Response {
    match store_of(&m, &id).remove_example(&id, &thumb) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => bad(e),
    }
}

pub(super) async fn states_example(State(m): App, user: Viewer, Path((id, thumb)): Path<(String, String)>, req: Request) -> Response {
    if let Err(e) = state_for(&m, &user, &id) {
        return e;
    }
    match store_of(&m, &id).example_path(&id, &thumb) {
        Some(p) => serve_file(p, req, None, false).await,
        None => err(StatusCode::NOT_FOUND, "not found"),
    }
}

#[derive(Deserialize)]
pub(super) struct PictureAt {
    at: DateTime<Local>,
    /// From the sub-stream copy when there is one (moving through the footage).
    #[serde(default)]
    quick: bool,
}

/// The state's camera's picture at a moment of its recording (the "From
/// recordings" pop-up, to find a moment to add as an example): the same
/// picture `states_add_example` would take, as a JPEG.
pub(super) async fn states_picture(State(m): App, user: Viewer, Path(id): Path<String>, Query(q): Query<PictureAt>) -> Response {
    let s = match state_for(&m, &user, &id) {
        Ok(s) => s,
        Err(e) => return e,
    };
    let Some(rt) = m.camera(&s.camera) else {
        return no_camera();
    };
    match crate::states::picture_jpeg_at(&m, &rt, q.at, q.quick, 1280).await {
        Ok(jpg) => ([(header::CONTENT_TYPE, "image/jpeg"), (header::CACHE_CONTROL, "private, max-age=3600")], jpg).into_response(),
        Err(e) => err(StatusCode::NOT_FOUND, format!("{e:#}")),
    }
}

/// Look now (Check now on the page): wait for the answer, up to 30 s.
pub(super) async fn states_check(State(m): App, user: Viewer, Path(id): Path<String>) -> Response {
    let s = match state_for(&m, &user, &id) {
        Ok(s) => s,
        Err(e) => return e,
    };
    if !s.ready() {
        return err(StatusCode::BAD_REQUEST, "Add examples of at least two states first.");
    }
    let before = m.states.current(&id).checked;
    m.states.check_now(&id);
    let until = Instant::now() + Duration::from_secs(30);
    while m.states.current(&id).checked == before && Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    Json(m.states.info(&s)).into_response()
}

fn history_days() -> i64 {
    7
}

#[derive(Deserialize)]
pub(super) struct HistoryQuery {
    /// How many days back (1 to `states::HISTORY_DAYS`).
    #[serde(default = "history_days")]
    days: i64,
}

/// A state's changes in the last `days` days, oldest first, and the one
/// before them (what it was when the span starts), for the page's timeline.
pub(super) async fn states_history(State(m): App, user: Viewer, Path(id): Path<String>, Query(q): Query<HistoryQuery>) -> Response {
    if let Err(e) = state_for(&m, &user, &id) {
        return e;
    }
    let from = Local::now() - crate::clock::Duration::days(q.days.clamp(1, crate::states::HISTORY_DAYS));
    let all = m.states.history(&id);
    let before = all.iter().rev().find(|c| c.at < from).cloned();
    let changes: Vec<_> = all.into_iter().filter(|c| c.at >= from).collect();
    Json(json!({ "from": from, "before": before, "changes": changes })).into_response()
}

pub(super) async fn states_history_pic(State(m): App, user: Viewer, Path((id, pic)): Path<(String, String)>, req: Request) -> Response {
    if let Err(e) = state_for(&m, &user, &id) {
        return e;
    }
    match m.states.history_pic(&id, &pic) {
        Some(p) => serve_file(p, req, None, false).await,
        None => err(StatusCode::NOT_FOUND, "not found"),
    }
}

// ---------- the package spot ----------

/// Where a camera's "empty spot" pictures are (see `detect.rs`, `empty_spot_pictures`).
fn package_empty_dir(m: &Manager, id: &str) -> Option<PathBuf> {
    let cfg = m.config();
    cfg.cameras.iter().find(|c| c.id == id).map(|c| cfg.camera_dir(c).join(crate::detect::EMPTY_SPOT_DIR))
}

pub(super) async fn package_empty_list(State(m): App, user: Viewer, Path(id): Path<String>) -> Response {
    if let Some(denied) = camera_denied(&user, &id) {
        return denied;
    }
    let Some(dir) = package_empty_dir(&m, &id) else { return no_camera() };
    let mut files: Vec<String> =
        std::fs::read_dir(dir).map(|d| d.flatten().filter_map(|e| e.file_name().to_str().map(String::from)).filter(|n| n.ends_with(".jpg")).collect()).unwrap_or_default();
    files.sort();
    Json(files).into_response()
}

/// Take a picture of the spot as it is now, as one more "this is empty".
pub(super) async fn package_empty_add(State(m): App, user: Viewer, Path(id): Path<String>) -> Response {
    if let Some(denied) = camera_denied(&user, &id) {
        return denied;
    }
    let (Some(dir), Some(rt)) = (package_empty_dir(&m, &id), m.camera(&id)) else { return no_camera() };
    let frame = match crate::states::current_frame(&m, &rt).await {
        Ok(f) => f,
        Err(e) => return bad(e),
    };
    let have = std::fs::read_dir(&dir).map_or(0, |d| d.flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".jpg")).count());
    if have >= crate::detect::EMPTY_SPOT_MAX {
        return err(StatusCode::BAD_REQUEST, format!("{} pictures is plenty: remove one to add another", crate::detect::EMPTY_SPOT_MAX));
    }
    let res = (|| -> anyhow::Result<String> {
        std::fs::create_dir_all(&dir)?;
        let name = format!("empty-{}.jpg", crate::clock::Utc::now().timestamp_millis());
        std::fs::write(dir.join(&name), frame.fit(640).jpeg(85)?)?;
        Ok(name)
    })();
    match res {
        Ok(name) => {
            // Shown empty: the parcel watch forgets any parcel it thought was there.
            if let Some(d) = rt.detector() {
                d.parcel_reset();
            }
            Json(json!({ "ok": true, "file": name })).into_response()
        }
        Err(e) => bad(e),
    }
}

/// What the parcel watch sees now (Settings → Parcels, like a learned state's status): the spot as it looks, whether
/// it looks empty or has something on it (against the pictures of it empty), a visit going on or a change being
/// waited on, and the last decision with its time.
pub(super) async fn package_status(State(m): App, user: Viewer, Path(id): Path<String>) -> Response {
    if let Some(denied) = camera_denied(&user, &id) {
        return denied;
    }
    let Some(rt) = m.camera(&id) else { return no_camera() };
    let cfg = m.config();
    let Some(cam) = cfg.cameras.iter().find(|c| c.id == id).cloned() else { return no_camera() };
    let watch = rt.detector().map(|d| d.package_watch()).unwrap_or_default();
    let frame = crate::states::current_frame(&m, &rt).await;
    let dir = cfg.camera_dir(&cam);
    let d = cam.detect.clone();
    let learned = crate::spot::told(&dir, &d.package_mask);
    let look = match frame {
        Ok(f) => tokio::task::spawn_blocking(move || crate::detect::package_spot_now(&d, &dir, &f)).await.ok().flatten(),
        Err(_) => None,
    };
    let picture = look.as_ref().and_then(|l| l.3.fit(480).jpeg(80).ok()).map(|j| format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(j)));
    Json(json!({
        "watching": cam.detect.packages && look.is_some(),
        "painted": crate::config::decode_mask(&cam.detect.package_mask).is_some_and(|m| m.iter().any(|x| *x)),
        "picture": picture,
        "verdict": look.as_ref().map(|l| l.0),
        "distance": look.as_ref().and_then(|l| l.1),
        "alike_below": crate::detect::EMPTY_SPOT_ALIKE,
        "taught": look.as_ref().map_or(0, |l| l.2),
        "visit": watch.visit,
        "waiting_until": watch.waiting_until,
        "present_since": watch.present_since,
        "last": watch.last,
        "learned": learned,
        "checked": Local::now(),
    }))
    .into_response()
}

/// The parcel log over the last `days` (Settings → Parcels → History): the decisions in the window, and the last
/// one before it that knew whether a parcel was there (what the spot was at the window's start).
pub(super) async fn parcel_history(State(m): App, user: Viewer, Path(id): Path<String>, Query(q): Query<HistoryQuery>) -> Response {
    if let Some(denied) = camera_denied(&user, &id) {
        return denied;
    }
    let cfg = m.config();
    let Some(cam) = cfg.cameras.iter().find(|c| c.id == id) else { return no_camera() };
    let from = Local::now() - crate::clock::Duration::days(q.days.clamp(1, crate::detect::PARCEL_HISTORY_DAYS));
    let all = crate::detect::parcel_history(&cfg.camera_dir(cam));
    let before = all.iter().rev().find(|c| c.at < from && c.parcel.is_some()).cloned();
    let changes: Vec<_> = all.into_iter().filter(|c| c.at >= from).collect();
    Json(json!({ "from": from, "before": before, "changes": changes })).into_response()
}

fn package_empty_name_ok(f: &str) -> bool {
    f.ends_with(".jpg") && !f.contains(['/', '\\']) && !f.contains("..")
}

pub(super) async fn package_empty_file(State(m): App, user: Viewer, Path((id, file)): Path<(String, String)>, req: Request) -> Response {
    if let Some(denied) = camera_denied(&user, &id) {
        return denied;
    }
    match package_empty_dir(&m, &id) {
        Some(d) if package_empty_name_ok(&file) && d.join(&file).is_file() => serve_file(d.join(&file), req, None, false).await,
        _ => err(StatusCode::NOT_FOUND, "not found"),
    }
}

pub(super) async fn package_empty_delete(State(m): App, user: Viewer, Path((id, file)): Path<(String, String)>) -> Response {
    if let Some(denied) = camera_denied(&user, &id) {
        return denied;
    }
    match package_empty_dir(&m, &id) {
        Some(d) if package_empty_name_ok(&file) => {
            let _ = std::fs::remove_file(d.join(&file));
            StatusCode::NO_CONTENT.into_response()
        }
        _ => err(StatusCode::NOT_FOUND, "not found"),
    }
}
