//! Insights: statistics, the heat map, storage, the floor plan, and the daily summary.

use super::*;

// ---------- statistics and heat map ----------

/// The cameras a `cameras=a,b` query names (None: no choice, every camera).
pub(super) fn chosen_cameras(q: Option<&str>) -> Option<Vec<String>> {
    let v: Vec<String> = q?.split(',').map(str::trim).filter(|x| !x.is_empty()).map(String::from).collect();
    (!v.is_empty()).then_some(v)
}

/// Insights → Statistics: how many days, and which cameras (comma-separated ids; none = all).
#[derive(Deserialize)]
pub(super) struct StatsQuery {
    days: Option<i64>,
    #[serde(default)]
    cameras: Option<String>,
}

/// Insights → Statistics: alerts counted over the cameras this account may see (`stats::count`), or
/// those of them chosen on the page.
pub(super) async fn stats(State(m): App, user: Viewer, Query(q): Query<StatsQuery>) -> Response {
    let days = q.days.unwrap_or(7).clamp(1, crate::stats::MAX_DAYS);
    let vis = visible(&user);
    let chosen = chosen_cameras(q.cameras.as_deref());
    let shown = |id: &str| sees(&vis, id) && chosen.as_ref().is_none_or(|c| c.iter().any(|x| x == id));
    let now = Local::now();
    let from = now - crate::clock::Duration::days(days);
    let cams: Vec<_> = m.cameras().into_iter().filter(|rt| shown(&rt.cfg.id)).collect();
    let states: Vec<_> = m.states.all().into_iter().filter(|s| shown(&s.camera)).collect();
    let m2 = m.clone();
    let out = tokio::task::spawn_blocking(move || {
        let cams: Vec<(String, String, Vec<crate::events::Event>)> = cams.iter().map(|rt| (rt.cfg.id.clone(), rt.cfg.name.clone(), rt.events.between(from, now))).collect();
        let states: Vec<_> = states
            .into_iter()
            .map(|s| {
                let h = m2.states.history(&s.id);
                (s, h)
            })
            .collect();
        crate::stats::count(&cams, &states, days, now)
    })
    .await;
    match out {
        Ok(s) => Json(s).into_response(),
        Err(e) => failed(e),
    }
}

#[derive(Deserialize)]
pub(super) struct HeatQuery {
    /// Days back (1 to 30, default 7).
    days: Option<u32>,
    /// What to show: motion, objects, people, vehicles, animals, other, unexplained or label:<name>.
    #[serde(default)]
    kind: String,
    /// One camera (default: every camera the account can see).
    camera: Option<String>,
    /// Count what happened inside the areas ignored in the camera's Motion
    /// settings too. Off by default: those areas are left out (the data is
    /// still logged, so this can be switched on at any time).
    #[serde(default)]
    include_ignored: bool,
}

pub(super) async fn heatmaps(State(m): App, user: Viewer, Query(q): Query<HeatQuery>) -> Response {
    let Some(kind) = crate::heatmap::Kind::parse(&q.kind) else {
        return err(StatusCode::BAD_REQUEST, "kind: motion, objects, people, vehicles, animals, other, unexplained or label:<name>");
    };
    let days = q.days.unwrap_or(7).clamp(1, crate::heatmap::KEEP_DAYS as u32) as i64;
    let now = Local::now();
    let from = now - crate::clock::Duration::days(days);
    let vis = visible(&user);
    let data = m.data_dir.clone();
    let cfg = m.config();
    let mut out = Vec::new();
    for rt in m.cameras() {
        let id = &rt.cfg.id;
        if !sees(&vis, id) || q.camera.as_ref().is_some_and(|c| c != id) {
            continue;
        }
        let events = rt.events.between(from, now);
        let mask = cfg.cameras.iter().find(|c| c.id == *id).map(|c| c.detect.mask.clone()).unwrap_or_default();
        // The cells the ignore areas cover: left out unless asked for.
        let cells = crate::heatmap::ignore_cells(&mask);
        let has_ignore = cells.is_some();
        let leave_out = if q.include_ignored { None } else { cells };
        let (d, cam, kind) = (data.clone(), id.clone(), kind.clone());
        let heat = tokio::task::spawn_blocking(move || crate::heatmap::select(&crate::heatmap::read(&d, &cam, from, now, &events, leave_out.as_deref()), &kind)).await;
        let Ok(heat) = heat else { continue };
        out.push(json!({ "camera": id, "name": rt.cfg.name, "mask": mask, "has_ignore": has_ignore, "heat": heat }));
    }
    Json(json!({ "days": days, "include_ignored": q.include_ignored, "cameras": out })).into_response()
}

// ---------- storage (space.rs) ----------

/// Space taken by each kind of footage, per camera (counted every few
/// minutes: walking the folders takes a moment).
pub(super) async fn usage_kinds(State(m): App, user: Viewer) -> Response {
    static CACHE: std::sync::Mutex<Option<(Instant, Vec<library::SpaceUse>)>> = std::sync::Mutex::new(None);
    let cached = CACHE.locked().as_ref().filter(|(t, _)| t.elapsed() < Duration::from_secs(180)).map(|(_, v)| v.clone());
    let list = match cached {
        Some(v) => v,
        None => {
            let v = tokio::task::spawn_blocking(move || m.cameras().iter().map(|c| library::space_use(c)).collect::<Vec<_>>()).await.unwrap_or_default();
            *CACHE.locked() = Some((Instant::now(), v.clone()));
            v
        }
    };
    let vis = visible(&user);
    let list: Vec<_> = list.into_iter().filter(|u| sees(&vis, &u.camera)).collect();
    Json(list).into_response()
}

#[derive(Deserialize, Default)]
pub(super) struct StorageQuery {
    /// Count again now (otherwise a count up to 3 minutes old).
    #[serde(default)]
    fresh: bool,
}

/// Insights → Storage: what GAZE keeps, where and since when (administrators: every camera).
pub(super) async fn storage_overview(State(m): App, Query(q): Query<StorageQuery>) -> Response {
    match tokio::task::spawn_blocking(move || crate::space::cached(&m, q.fresh)).await {
        Ok(o) => Json(&*o).into_response(),
        Err(e) => failed(e),
    }
}

/// Insights → Storage: delete the footage chosen, or only say what would go (`dry_run`).
pub(super) async fn storage_delete(State(m): App, Json(mut ask): Json<crate::space::Ask>) -> Response {
    if let Some(dir) = ask.removed.take() {
        return match m.delete_removed(dir).await {
            Ok(d) => Json(d).into_response(),
            Err(e) => bad(e),
        };
    }
    match tokio::task::spawn_blocking(move || crate::space::delete(&m, &ask)).await {
        Ok(Ok(o)) => Json(o).into_response(),
        Ok(Err(e)) => bad(e),
        Err(e) => failed(e),
    }
}

// ---------- floor plan (plan.rs, tracks.rs) ----------

/// The plan as an account may see it: only its cameras, and the links between them.
fn plan_for(m: &Manager, user: &Viewer) -> crate::plan::Plan {
    restrict_plan(m.plan.get(), visible(user))
}

/// Only the cameras in `allowed` (None = all), and the links between them: a
/// limited account must not learn that, or where, other cameras exist.
pub(super) fn restrict_plan(mut p: crate::plan::Plan, allowed: Option<Vec<String>>) -> crate::plan::Plan {
    if let Some(v) = allowed {
        p.cameras.retain(|c| v.contains(&c.id));
        p.links.retain(|l| v.contains(&l.a) && v.contains(&l.b));
    }
    p
}

pub(super) async fn plan_get(State(m): App, user: Viewer) -> Response {
    let mut v = serde_json::to_value(plan_for(&m, &user)).unwrap_or_default();
    v["following"] = json!(crate::tracks::enabled());
    Json(v).into_response()
}

pub(super) async fn plan_put(State(m): App, Json(p): Json<crate::plan::Plan>) -> Response {
    let was = m.plan.tuning();
    match m.plan.update(p) {
        Ok(new) => {
            crate::tracks::set_tuning(new.tuning.clone());
            if !new.tuning.enabled || new.tuning != was {
                // Walks in progress were followed under other settings.
                crate::tracks::reset();
            }
            done()
        }
        Err(e) => bad(e),
    }
}

pub(super) async fn plan_image(State(m): App, req: Request) -> Response {
    match m.plan.image_path() {
        Some(p) => serve_file(p, req, None, false).await,
        None => err(StatusCode::NOT_FOUND, "no plan picture yet"),
    }
}

pub(super) async fn plan_image_set(State(m): App, body: Bytes) -> Response {
    match m.plan.set_image(&body) {
        Ok(p) => Json(json!({"ok": true, "width": p.image_w, "height": p.image_h})).into_response(),
        Err(e) => bad(e),
    }
}

pub(super) async fn plan_image_delete(State(m): App) -> Response {
    match m.plan.remove_image() {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => bad(e),
    }
}

#[derive(Deserialize)]
pub(super) struct JourneyQuery {
    /// Look back this many hours (1 to 720, default 24).
    hours: Option<u32>,
}

/// Journeys of the last hours, joined across cameras, with the numbers.
pub(super) async fn plan_journeys(State(m): App, user: Viewer, Query(q): Query<JourneyQuery>) -> Response {
    let plan = plan_for(&m, &user);
    let hours = q.hours.unwrap_or(24).clamp(1, 720) as i64;
    let now = Local::now().timestamp_millis();
    let m2 = m.clone();
    let vis = visible(&user);
    let res = tokio::task::spawn_blocking(move || {
        let mut tracks = m2.tracks.read(now - hours * 3_600_000, now + 60_000);
        if let Some(v) = &vis {
            tracks.retain(|t| v.contains(&t.cam));
        }
        let journeys = crate::tracks::link(&tracks, &plan);
        let stats = crate::tracks::stats(&journeys, &tracks);
        (journeys, stats)
    })
    .await;
    match res {
        Ok((journeys, stats)) => Json(json!({"following": crate::tracks::enabled(), "journeys": journeys, "stats": stats})).into_response(),
        Err(e) => bad(anyhow::anyhow!("{e}")),
    }
}

/// Where people are right now (walks still going), on the plan where the camera is calibrated.
pub(super) async fn plan_live(State(m): App, user: Viewer) -> Response {
    let plan = plan_for(&m, &user);
    let now = Local::now().timestamp_millis();
    let people: Vec<_> = crate::tracks::live(now)
        .into_iter()
        .filter(|(cam, _, _, _)| plan.camera(cam).is_some())
        .map(|(cam, id, label, p)| json!({"cam": cam, "id": id, "label": label, "t": p.t(), "plan": crate::tracks::on_plan(&plan, &cam, &p), "picture": [p.1, p.2]}))
        .collect();
    Json(json!({"following": crate::tracks::enabled(), "people": people})).into_response()
}

pub(super) async fn plan_tracks_delete(State(m): App) -> Response {
    let m2 = m.clone();
    let n = tokio::task::spawn_blocking(move || m2.tracks.delete_all()).await.unwrap_or(0);
    crate::tracks::reset();
    Json(json!({"ok": true, "deleted_days": n})).into_response()
}

// ---------- daily summary (synopsis.rs) ----------

#[derive(Deserialize)]
pub(super) struct SynopsisQuery {
    /// Which summary: a day ("2026-11-18") or hours up to a time ("2026-11-19_0630_24h");
    /// default today. (`date` is the same thing.)
    #[serde(alias = "date")]
    when: Option<String>,
    /// Make it again even if one exists.
    #[serde(default)]
    force: bool,
}

fn summary_id(q: &SynopsisQuery) -> String {
    q.when.clone().unwrap_or_else(|| Local::now().format("%Y-%m-%d").to_string())
}

pub(super) async fn synopsis_get(State(m): App, Path(id): Path<String>, Query(q): Query<SynopsisQuery>) -> Response {
    let _ = camera!(m, id);
    Json(crate::synopsis::status(&m, &id, &summary_id(&q))).into_response()
}

pub(super) async fn synopsis_start(State(m): App, Path(id): Path<String>, Query(q): Query<SynopsisQuery>) -> Response {
    let _ = camera!(m, id);
    let when = summary_id(&q);
    match crate::synopsis::enqueue(&m, &tokio::runtime::Handle::current(), &id, &when, q.force, false) {
        Ok(_) => Json(crate::synopsis::status(&m, &id, &when)).into_response(),
        Err(e) => err(StatusCode::CONFLICT, format!("{e:#}")),
    }
}

/// Stop one that is queued or being made; or, when it is finished, delete it
/// (its video, picture and details: never footage).
pub(super) async fn synopsis_delete(State(m): App, Path(id): Path<String>, Query(q): Query<SynopsisQuery>) -> Response {
    let _ = camera!(m, id);
    let when = summary_id(&q);
    if !crate::synopsis::cancel(&id, &when) {
        crate::synopsis::remove(&m, &id, &when);
    }
    done()
}

pub(super) async fn synopsis_video(State(m): App, Path(id): Path<String>, Query(q): Query<SynopsisQuery>, req: Request) -> Response {
    let _ = camera!(m, id);
    let when = summary_id(&q);
    match crate::synopsis::file_for(&m, &id, &when, "mp4") {
        Some(p) => serve_file(p, req, Some(format!("{id}-summary-{when}.mp4")), false).await,
        None => err(StatusCode::NOT_FOUND, "no summary for that yet"),
    }
}

pub(super) async fn synopsis_poster(State(m): App, Path(id): Path<String>, Query(q): Query<SynopsisQuery>, req: Request) -> Response {
    let _ = camera!(m, id);
    match crate::synopsis::file_for(&m, &id, &summary_id(&q), "jpg") {
        Some(p) => serve_file(p, req, None, false).await,
        None => err(StatusCode::NOT_FOUND, "no picture for that summary"),
    }
}

/// The finished summaries (cards for the Summaries tab) and what is being made.
pub(super) async fn summaries_list(State(m): App, user: Viewer) -> Response {
    let vis = visible(&user);
    let (cards, active) = crate::synopsis::list(&m, vis.as_deref(), 60);
    let cfg = m.config();
    Json(json!({ "cards": cards, "active": active, "objects": crate::synopsis::wanted_kinds(&cfg.summary.objects), "schedule": { "enabled": cfg.summary.enabled, "time": cfg.summary.time, "hours": cfg.summary.hours } })).into_response()
}

#[derive(Deserialize)]
pub(super) struct MakeSummaries {
    /// Cameras (empty = every camera the account can see).
    #[serde(default)]
    cameras: Vec<String>,
    /// A day or window id (see `synopsis::parse_id`); default today so far.
    when: Option<String>,
    #[serde(default)]
    force: bool,
}

/// Ask for summaries for several cameras at once (they are made one after another).
pub(super) async fn summaries_make(State(m): App, user: Viewer, Json(r): Json<MakeSummaries>) -> Response {
    let vis = visible(&user);
    let mut cams = allowed_cameras(r.cameras, vis);
    if cams.is_empty() {
        cams = m.cameras().iter().map(|c| c.cfg.id.clone()).collect();
    }
    let when = r.when.unwrap_or_else(|| Local::now().format("%Y-%m-%d").to_string());
    let handle = tokio::runtime::Handle::current();
    let (mut queued, mut existing, mut failed) = (0, 0, Vec::new());
    for c in &cams {
        match crate::synopsis::enqueue(&m, &handle, c, &when, r.force, false) {
            Ok(crate::synopsis::Enqueued::Queued) => queued += 1,
            Ok(crate::synopsis::Enqueued::Exists) => existing += 1,
            Err(e) => failed.push(format!("{c}: {e:#}")),
        }
    }
    if queued + existing == 0 && !failed.is_empty() {
        return err(StatusCode::CONFLICT, failed.join("; "));
    }
    Json(json!({ "queued": queued, "existing": existing, "failed": failed })).into_response()
}
