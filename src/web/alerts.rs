//! Alerts and recordings: looking them up, the timeline, what was seen already, and what is done with one alert.

use super::*;

// ---------- looking up ----------

fn split_list(s: &str) -> Vec<String> {
    s.split(',').map(str::trim).filter(|x| !x.is_empty()).map(String::from).collect()
}

fn range(from: Option<DateTime<crate::clock::FixedOffset>>, to: Option<DateTime<crate::clock::FixedOffset>>) -> (DateTime<Local>, DateTime<Local>) {
    let to = to.map_or_else(Local::now, |t| t.with_timezone(&Local));
    let from = from.map_or(to - crate::clock::Duration::days(1), |t| t.with_timezone(&Local));
    (from, to)
}

/// The cameras asked for, limited to those the user may see.
pub(super) fn allowed_cameras(asked: Vec<String>, vis: Option<Vec<String>>) -> Vec<String> {
    match vis {
        None => asked,
        Some(v) if asked.is_empty() => v,
        Some(v) => {
            let a: Vec<String> = asked.into_iter().filter(|c| v.contains(c)).collect();
            if a.is_empty() { vec!["\u{0}none".into()] } else { a }
        }
    }
}

#[derive(Deserialize)]
pub(super) struct SearchQuery {
    #[serde(default)]
    cameras: String,
    from: Option<DateTime<crate::clock::FixedOffset>>,
    to: Option<DateTime<crate::clock::FixedOffset>>,
    tod_from: Option<String>,
    tod_to: Option<String>,
    #[serde(default)]
    types: String,
    /// Only alerts with this known person or vehicle (its id).
    #[serde(default)]
    who: String,
    /// "new" or "viewed" alerts only.
    #[serde(default)]
    seen: String,
    /// "camera": only alerts the camera itself reported (ONVIF); "gaze": none of those.
    #[serde(default)]
    source: String,
    /// Only these alerts (ids, comma-separated): Review faces & plates opens a face's or plate's alerts.
    #[serde(default)]
    events: String,
    limit: Option<usize>,
    /// The Alerts page: the list it has (empty: none yet). Answered with what changed since (`library::changes`).
    mark: Option<String>,
    /// The timeline only: just what ended after this time (ms since 1970): the page asks for newer footage and alerts
    /// every few seconds and used to be sent the whole day again each time.
    since: Option<i64>,
}

pub(super) async fn search(State(m): App, user: Viewer, headers: HeaderMap, Query(q): Query<SearchQuery>) -> Response {
    let (from, to) = range(q.from, q.to);
    let t = |s: &Option<String>| s.as_deref().and_then(|x| NaiveTime::parse_from_str(x, "%H:%M").ok());
    // ("to 17:59" means up to the end of that minute.)
    let tod_to = t(&q.tod_to).and_then(|x| NaiveTime::from_hms_opt(x.hour(), x.minute(), 59));
    let tod = match (t(&q.tod_from), tod_to) {
        (Some(a), Some(b)) => Some((a, b)),
        (Some(a), None) => Some((a, NaiveTime::from_hms_opt(23, 59, 59).unwrap())),
        (None, Some(b)) => Some((NaiveTime::MIN, b)),
        _ => None,
    };
    // A known person or vehicle (People & vehicles), or one of your own things ("named:Rex").
    let who = match q.who.strip_prefix("named:") {
        Some(name) => Some(library::Who { name: name.to_string(), plates: Vec::new() }),
        None => (!q.who.is_empty()).then(|| m.known.get(&q.who)).flatten().map(|k| library::Who { name: k.name, plates: k.plates }),
    };
    let lq = LibQuery {
        cameras: allowed_cameras(split_list(&q.cameras), visible(&user)),
        from,
        to,
        tod,
        types: split_list(&q.types).into_iter().collect(),
        who,
        seen: match q.seen.as_str() {
            "new" => Some(false),
            "viewed" => Some(true),
            _ => None,
        },
        by_camera: match q.source.as_str() {
            "camera" => Some(true),
            "gaze" => Some(false),
            _ => None,
        },
        events: split_list(&q.events).into_iter().collect(),
        limit: q.limit.unwrap_or(500).min(5000),
    };
    let limit = lq.limit;
    let asked = lq.cameras.clone();
    let m2 = m.clone();
    let items = tokio::task::spawn_blocking(move || library::search(&m2, &lq)).await.unwrap_or_default();
    // Cameras brought in from other servers: their alerts and recordings
    // are asked for there.
    let far = imported_asked(&m, &asked);
    let vis = visible(&user);
    if far.is_empty() || !q.who.is_empty() || !q.events.is_empty() {
        return alerts_answer(&headers, items, q.mark, vis).await;
    }
    let mut all: Vec<serde_json::Value> = items.into_iter().filter_map(|i| serde_json::to_value(i).ok()).collect();
    let qs = |rid: &str| {
        let mut p = vec![("cameras", rid.to_string()), ("from", from.to_rfc3339()), ("to", to.to_rfc3339()), ("limit", limit.to_string())];
        for (k, v) in [("tod_from", &q.tod_from), ("tod_to", &q.tod_to)] {
            if let Some(v) = v {
                p.push((k, v.clone()));
            }
        }
        if !q.types.is_empty() {
            p.push(("types", q.types.clone()));
        }
        if !q.seen.is_empty() {
            p.push(("seen", q.seen.clone()));
        }
        if !q.source.is_empty() {
            p.push(("source", q.source.clone()));
        }
        format!("api/recordings?{}", p.iter().map(|(k, v)| format!("{k}={}", library::enc(v))).collect::<Vec<_>>().join("&"))
    };
    let got = futures_util::future::join_all(far.iter().map(|imp| {
        let p = qs(&imp.remote_id);
        async move { crate::remote::json(imp, &p).await }
    }))
    .await;
    for (imp, g) in far.iter().zip(got) {
        match g {
            Ok(serde_json::Value::Array(a)) => all.extend(a),
            Ok(_) => {}
            Err(e) => tracing::debug!("alerts of {} from {}: {e:#}", imp.name, imp.server.name),
        }
    }
    let at = |v: &serde_json::Value| v["start"].as_str().and_then(|s| DateTime::parse_from_rfc3339(s).ok()).map_or(0, |t| t.timestamp_millis());
    all.sort_by_key(|v| std::cmp::Reverse(at(v)));
    all.truncate(limit);
    alerts_answer(&headers, all, q.mark, vis).await
}

/// A list of alerts: whole, or what changed since the one the page has.
async fn alerts_answer<T: serde::Serialize + Send + 'static>(headers: &HeaderMap, items: Vec<T>, mark: Option<String>, vis: Option<Vec<String>>) -> Response {
    match mark {
        None => json_maybe_gz(headers, items).await,
        Some(mark) => body_maybe_gz(headers, move || library::changes(&items, &mark, &vis)).await,
    }
}

/// The cameras asked for (none: all) that were brought in from another
/// server.
pub(super) fn imported_asked(m: &Manager, asked: &[String]) -> Vec<crate::remote::Imported> {
    crate::remote::imported(&m.config()).into_iter().filter(|i| asked.is_empty() || asked.contains(&i.id)).collect()
}

/// JSON, gzipped when it is large and the browser takes gzip (a day of 10-second recordings is megabytes of text).
pub(super) async fn json_maybe_gz<T: serde::Serialize + Send + 'static>(headers: &HeaderMap, value: T) -> Response {
    body_maybe_gz(headers, move || serde_json::to_vec(&value).ok()).await
}

async fn body_maybe_gz(headers: &HeaderMap, json: impl FnOnce() -> Option<Vec<u8>> + Send + 'static) -> Response {
    let gz_ok = headers.get(header::ACCEPT_ENCODING).and_then(|v| v.to_str().ok()).is_some_and(|v| v.split(',').any(|e| e.trim().split(';').next() == Some("gzip")));
    let out = tokio::task::spawn_blocking(move || -> Option<(Vec<u8>, bool)> {
        let body = json()?;
        if gz_ok && body.len() > 32 * 1024 {
            use std::io::Write;
            let mut z = flate2::write::GzEncoder::new(Vec::with_capacity(body.len() / 8), flate2::Compression::fast());
            if z.write_all(&body).is_ok()
                && let Ok(g) = z.finish()
            {
                return Some((g, true));
            }
        }
        Some((body, false))
    })
    .await
    .ok()
    .flatten();
    let Some((body, gz)) = out else { return err(StatusCode::INTERNAL_SERVER_ERROR, "couldn't make the answer") };
    let mut r = Response::new(Body::from(body));
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    if gz {
        r.headers_mut().insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    }
    r.headers_mut().insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    r
}

/// The Recordings calendar: for each day of the month shown, whether there is HD and sub-stream footage, and how many
/// alerts (the cameras chosen, of those the user may see).
pub(super) async fn calendar(State(m): App, user: Viewer, Query(q): Query<SearchQuery>) -> Response {
    let (from, to) = range(q.from, q.to);
    if to <= from || (to - from).num_days() > 62 {
        return err(StatusCode::BAD_REQUEST, "choose up to two months");
    }
    let cams = allowed_cameras(split_list(&q.cameras), visible(&user));
    let far = imported_asked(&m, &cams);
    let here = tokio::task::spawn_blocking(move || library::calendar(&m, &cams, from, to));
    // Cameras of other servers: asked there, all of one server at once.
    let mut servers: Vec<(&crate::remote::Imported, Vec<String>)> = Vec::new();
    for i in &far {
        match servers.iter_mut().find(|(s, _)| s.server.id == i.server.id) {
            Some((_, ids)) => ids.push(library::enc(&i.remote_id)),
            None => servers.push((i, vec![library::enc(&i.remote_id)])),
        }
    }
    let there = futures_util::future::join_all(servers.iter().map(|(imp, ids)| {
        let p = format!("api/calendar?cameras={}&from={}&to={}", ids.join(","), library::enc(&from.to_rfc3339()), library::enc(&to.to_rfc3339()));
        async move { crate::remote::json(imp, &p).await.ok() }
    }));
    let (here, there) = tokio::join!(here, there);
    let (mut days, mut settling) = here.unwrap_or_default();
    for v in there.into_iter().flatten() {
        settling |= v["settling"] == true;
        for d in serde_json::from_value::<Vec<library::CalendarDay>>(v["days"].clone()).unwrap_or_default() {
            match days.iter_mut().find(|x| x.day == d.day) {
                Some(x) => (x.sub, x.main, x.alerts) = (x.sub || d.sub, x.main || d.main, x.alerts + d.alerts),
                None => days.push(d),
            }
        }
    }
    Json(json!({"days": days, "settling": settling})).into_response()
}

pub(super) async fn timeline(State(m): App, user: Viewer, headers: HeaderMap, Query(q): Query<SearchQuery>) -> Response {
    let (from, to) = range(q.from, q.to);
    let cams = allowed_cameras(split_list(&q.cameras), visible(&user));
    let far = imported_asked(&m, &cams);
    let m2 = m.clone();
    let began = Instant::now();
    let mut t = tokio::task::spawn_blocking(move || library::timeline(&m2, &cams, from, to)).await.unwrap_or_default();
    // Only what is new (a camera from another server is always sent whole).
    if far.is_empty()
        && let Some(ms) = q.since
        && let Some(cut) = DateTime::from_timestamp_millis(ms).map(|t| t.with_timezone(&Local))
    {
        for c in &mut t {
            c.segments.retain(|s| s.end >= cut);
            c.events.retain(|e| e.end >= cut);
            c.since = Some(ms);
        }
    }
    if began.elapsed() > Duration::from_secs(3) {
        tracing::warn!("Recordings: the timeline took {:.1} s to put together (the disk or the network drive with older footage is slow)", began.elapsed().as_secs_f32());
    }
    if far.is_empty() {
        return json_maybe_gz(&headers, t).await;
    }
    // A camera brought in from another server: its timeline from there.
    let path = |rid: &str| format!("api/timeline?cameras={}&from={}&to={}", library::enc(rid), library::enc(&from.to_rfc3339()), library::enc(&to.to_rfc3339()));
    let got = futures_util::future::join_all(far.iter().map(|imp| {
        let p = path(&imp.remote_id);
        async move { crate::remote::json(imp, &p).await }
    }))
    .await;
    let mut out: Vec<serde_json::Value> = Vec::new();
    for c in t {
        let Ok(mut v) = serde_json::to_value(&c) else { continue };
        if let Some((imp, g)) = far.iter().zip(got.iter()).find(|(i, _)| i.id == c.camera) {
            match g {
                Ok(serde_json::Value::Array(a)) if !a.is_empty() => {
                    v = a[0].clone();
                    v["camera"] = json!(imp.id);
                    v["name"] = json!(imp.name);
                    v["remote"] = json!(imp.server.name);
                }
                _ => v["remote_error"] = json!(format!("{} can't be reached", imp.server.name)),
            }
        }
        out.push(v);
    }
    json_maybe_gz(&headers, out).await
}

pub(super) fn recent_events(m: &Manager, days: i64) -> Vec<crate::events::Event> {
    let now = Local::now();
    m.cameras().iter().flat_map(|c| c.events.between(now - crate::clock::Duration::days(days), now)).collect()
}

#[derive(Deserialize)]
pub(super) struct DescribeQuery {
    q: String,
    #[serde(default)]
    days: Option<i64>,
}

/// Alerts found by description ("a red car", "someone with a ladder").
pub(super) async fn describe_search(State(m): App, user: Viewer, Query(q): Query<DescribeQuery>) -> Response {
    let vis = visible(&user);
    match crate::clip::search(&m, vis.as_deref(), &q.q, q.days.unwrap_or(30)).await {
        Ok((hits, looked, closest)) => Json(json!({
            "closest": closest,
            "hits": hits.iter().map(|h| json!({"camera": h.camera, "id": h.id, "score": h.score, "why": h.why, "text": h.text})).collect::<Vec<_>>(),
            "looked": looked,
            "waiting": crate::clip::STATUS.locked().waiting,
        }))
        .into_response(),
        Err(e) => bad(e),
    }
}

// ---------- seen already ----------

#[derive(Deserialize)]
pub(super) struct SeenReq {
    #[serde(default)]
    ids: Vec<String>,
    #[serde(default)]
    camera: String,
    #[serde(default)]
    id: String,
}

/// Mark alerts viewed. Viewed is shared by every account, so a restricted
/// account marks only alerts of its own cameras (and none on other servers).
pub(super) async fn alerts_seen(State(m): App, user: Viewer, Json(mut r): Json<SeenReq>) -> Response {
    r.ids.truncate(1000);
    if let Some(vis) = visible(&user) {
        let cams: Vec<_> = m.cameras().into_iter().filter(|rt| vis.contains(&rt.cfg.id)).collect();
        r.ids.retain(|id| cams.iter().any(|rt| rt.events.get(id).is_some()));
        m.seen.mark(&r.ids);
        return StatusCode::NO_CONTENT.into_response();
    }
    m.seen.mark(&r.ids);
    // Alerts of cameras brought in from other servers are marked there.
    let mut servers: Vec<crate::config::RemoteServer> = Vec::new();
    for i in crate::remote::imported(&m.config()) {
        if !servers.iter().any(|s| s.url == i.server.url) {
            servers.push(i.server);
        }
    }
    if !servers.is_empty() {
        let body = json!({"ids": r.ids}).to_string().into_bytes();
        tokio::spawn(async move {
            for s in servers {
                let _ = crate::remote::fetch(&s, reqwest::Method::POST, "api/alerts/seen", None, Some(body.clone())).await;
            }
        });
    }
    StatusCode::NO_CONTENT.into_response()
}

pub(super) async fn alerts_seen_all(State(m): App, user: Viewer) -> Response {
    // A restricted account: only its own cameras' alerts, one by one.
    if let Some(vis) = visible(&user) {
        let ids: Vec<String> =
            m.cameras().iter().filter(|rt| vis.contains(&rt.cfg.id)).flat_map(|rt| rt.events.all()).filter(|e| !m.seen.is_seen(&e.id, e.start)).map(|e| e.id).collect();
        m.seen.mark(&ids);
        return StatusCode::NO_CONTENT.into_response();
    }
    m.seen.mark_all();
    StatusCode::NO_CONTENT.into_response()
}

pub(super) async fn alerts_unseen(State(m): App, user: Viewer, Json(r): Json<SeenReq>) -> Response {
    if let Some(denied) = camera_denied(&user, &r.camera) {
        return denied;
    }
    let Some(c) = m.camera(&r.camera) else {
        return no_camera();
    };
    match c.events.get(&r.id) {
        Some(e) => {
            m.seen.unmark(&e.id, e.start);
            StatusCode::NO_CONTENT.into_response()
        }
        None => err(StatusCode::NOT_FOUND, "alert not found"),
    }
}

// ---------- one alert or recording ----------

pub(super) async fn delete_recording(State(m): App, Path((id, name)): Path<(String, String)>) -> Response {
    let c = camera!(m, id);
    // (Listing and deleting take a while on a slow drive: not on a thread that serves the page.)
    let res = tokio::task::spawn_blocking(move || {
        if storage::resolve(&c.dir, &name).is_err() {
            return Err((StatusCode::NOT_FOUND, "recording not found".to_string()));
        }
        // Locked in an Evidence Locker case: not deleted (it says which case).
        if let Some(r) = storage::list(&c.dir).into_iter().find(|r| r.name == name)
            && let Some(case) = crate::cases::locks_time(&c.cfg.id, r.start, r.end)
        {
            return Err((StatusCode::CONFLICT, crate::cases::locked_message(&case)));
        }
        // (A recording that moved to deep storage is deleted from there.)
        let from = if c.dir.join(&name).is_file() { c.dir.clone() } else { storage::archive_of(&c.dir).unwrap_or_else(|| c.dir.clone()) };
        storage::delete_recording(&from, &name).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")))?;
        tracing::info!("[{}] deleted recording {name}", c.cfg.name);
        Ok(())
    })
    .await;
    match res {
        Ok(Ok(())) => StatusCode::NO_CONTENT.into_response(),
        Ok(Err((code, why))) => err(code, why),
        Err(e) => failed(e),
    }
}

pub(super) async fn delete_event(State(m): App, Path((id, eid)): Path<(String, String)>) -> Response {
    let c = camera!(m, id);
    let locked = crate::cases::locks_event(&c.cfg.id, &eid).or_else(|| c.events.get(&eid).and_then(|e| crate::cases::locks_time(&c.cfg.id, e.start, e.end)));
    if let Some(case) = locked {
        return err(StatusCode::CONFLICT, crate::cases::locked_message(&case));
    }
    if c.events.delete(&eid) { StatusCode::NO_CONTENT.into_response() } else { err(StatusCode::NOT_FOUND, "event not found") }
}

/// Look for faces and number plates in one alert again (the alert's
/// "Look for faces again"), e.g. a person was seen but no face found.
pub(super) async fn event_look_again(State(m): App, Path((id, eid)): Path<(String, String)>) -> Response {
    let c = camera!(m, id);
    let cfg = m.config();
    if !(cfg.ai.faces || cfg.ai.plates) {
        return err(StatusCode::BAD_REQUEST, "Faces & plates are off (Settings → People & vehicles)");
    }
    let Some(e) = c.events.get(&eid) else { return err(StatusCode::NOT_FOUND, "event not found") };
    if !e.identified {
        return Json(json!({ "ok": true, "message": "Already being looked at" })).into_response();
    }
    crate::identify::forget_identity(&c.events, e);
    Json(json!({ "ok": true, "message": "Looking for faces and plates again — the alert updates in a minute or so" })).into_response()
}

/// An alert's "Back up" button: its video to the backup destination now.
pub(super) async fn event_backup(State(m): App, Path((id, eid)): Path<(String, String)>) -> Response {
    let c = camera!(m, id);
    if c.events.get(&eid).is_none() {
        return err(StatusCode::NOT_FOUND, "event not found");
    }
    let Some(cam) = m.config().cameras.iter().find(|x| x.id == id).cloned() else { return no_camera() };
    match crate::backup::start(m, cam, eid) {
        Ok(()) => done(),
        Err(e) => bad(e),
    }
}

/// How the alert's ☁ backup is going (the page asks a few times a second
/// while it runs), or whether the alert is already in the backup.
pub(super) async fn event_backup_state(State(m): App, Path((id, eid)): Path<(String, String)>) -> Response {
    let c = camera!(m, id);
    if c.events.get(&eid).is_none() {
        return err(StatusCode::NOT_FOUND, "event not found");
    }
    if let Some(b) = crate::backup::state_of(&id, &eid) {
        return Json(b).into_response();
    }
    let cfg = m.config();
    let dir = cfg.cameras.iter().find(|x| x.id == id).map(|cam| cfg.camera_dir(cam));
    let backed_up = dir.zip(crate::cloud::place(&cfg.cloud)).is_some_and(|(d, place)| crate::backup::has_alert(&crate::backup::there(&d, &place), &eid));
    Json(json!({"state": if backed_up { "done" } else { "none" }})).into_response()
}
