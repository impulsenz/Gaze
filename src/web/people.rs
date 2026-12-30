//! Known people and vehicles (known.rs), and the faces and plates waiting for a name.

use super::*;

// ---------- people and vehicles ----------

pub(super) async fn known_list(State(m): App) -> Response {
    Json(m.known.list()).into_response()
}

#[derive(Deserialize)]
pub(super) struct KnownReq {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    name: String,
    plates: Option<Vec<String>>,
}

pub(super) async fn known_create(State(m): App, Json(r): Json<KnownReq>) -> Response {
    match m.known.create(&r.kind, &r.name, r.plates.unwrap_or_default()) {
        Ok(id) => Json(json!({ "ok": true, "id": id })).into_response(),
        Err(e) => bad(e),
    }
}

pub(super) async fn known_update(State(m): App, Path(id): Path<String>, Json(r): Json<KnownReq>) -> Response {
    match m.known.update(&id, Some(&r.name), r.plates) {
        Ok(()) => done(),
        Err(e) => bad(e),
    }
}

pub(super) async fn known_delete(State(m): App, Path(id): Path<String>) -> Response {
    match m.known.delete(&id) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => bad(e),
    }
}

/// Teach with a photo (JPEG in the request body): a person's face, or a
/// vehicle's plate and look.
pub(super) async fn known_photo(State(m): App, Path(id): Path<String>, body: Bytes) -> Response {
    let res = async {
        let k = m.known.get(&id).ok_or_else(|| anyhow::anyhow!("not found"))?;
        let img = crate::imgutil::decode_jpeg(&body).map_err(|_| anyhow::anyhow!("send the photo as a JPEG picture"))?;
        if k.kind == "person" {
            let mut faces: Vec<_> = m.recog.faces(&img).await?.into_iter().filter(|f| f.score >= 0.7).collect();
            faces.sort_by(|a, b| (b.w * b.h).total_cmp(&(a.w * a.h)));
            let face = faces.first().ok_or_else(|| anyhow::anyhow!("no face found in this photo — use a clear photo of the face"))?;
            // Several people of similar size: we can't tell which one is meant.
            if let Some(second) = faces.get(1)
                && second.w * second.h > face.w * face.h * 0.5
            {
                anyhow::bail!("this photo has {} faces — use a photo of {} alone (or crop it)", faces.len(), k.name);
            }
            let print = m.recog.faceprint(&img, face).await?;
            m.known.add(&id, Some(&print), None, Some(&body))?;
            recheck_faces_soon(&m);
            anyhow::Ok(json!({ "ok": true, "message": format!("Learned {}'s face", k.name) }))
        } else {
            let plates = m.recog.plates(&img).await.unwrap_or_default();
            for p in &plates {
                m.known.add(&id, None, Some(&p.text), None)?;
            }
            m.known.add(&id, None, None, Some(&body))?;
            let what = match plates.first() {
                Some(p) => format!("Read the plate {} and saved the photo", p.text),
                None => "Photo saved (no plate could be read — type it in)".to_string(),
            };
            anyhow::Ok(json!({ "ok": true, "message": what }))
        }
    }
    .await;
    match res {
        Ok(v) => Json(v).into_response(),
        Err(e) => bad(e),
    }
}

pub(super) async fn known_photo_get(State(m): App, Path((id, name)): Path<(String, String)>, req: Request) -> Response {
    match m.known.photo_path(&id, &name) {
        Some(p) => serve_file(p, req, None, false).await,
        None => err(StatusCode::NOT_FOUND, "not found"),
    }
}

#[derive(Deserialize)]
pub(super) struct LearnReq {
    camera: String,
    event: String,
    face: usize,
}

/// "This is …": name a face seen in an alert (and learn it), or correct a
/// wrong name: the person it was wrongly taken for stops matching it. The
/// id "none" means "not anyone I know"; "discard" means "unknown: leave it out".
pub(super) async fn known_learn(State(m): App, user: Viewer, Path(id): Path<String>, Json(r): Json<LearnReq>) -> Response {
    if let Some(denied) = camera_denied(&user, &r.camera) {
        return denied;
    }
    let res = (|| {
        let discard = id == "discard";
        let k = if id == "none" || discard { None } else { Some(m.known.get(&id).ok_or_else(|| anyhow::anyhow!("not found"))?) };
        let c = m.camera(&r.camera).ok_or_else(|| anyhow::anyhow!("camera not found"))?;
        let e = c.events.get(&r.event).ok_or_else(|| anyhow::anyhow!("alert not found"))?;
        let f = e.faces.get(r.face).ok_or_else(|| anyhow::anyhow!("face not found"))?;
        let print = crate::known::unpack(&f.print);
        let new_name = k.as_ref().map(|k| k.name.clone());
        // Wrongly named before: that person no longer matches this face.
        let old = f.name.clone().filter(|o| Some(o) != new_name.as_ref());
        if let Some(o) = &old {
            m.known.not_this(o, &print)?;
        }
        // Confirming a name GAZE gave ("✓ Right"): the face is added to
        // that person's profile too, so they're recognised more surely.
        let again = f.confirmed && f.name == new_name;
        let confirming = !f.confirmed && f.name.is_some() && f.name == new_name;
        if let Some(k) = &k
            && !again
        {
            let photo = std::fs::read(c.events.dir().join(&f.file)).ok();
            m.known.add(&k.id, Some(&print), None, photo.as_deref())?;
        }
        let notes = c.events.edit(&r.event, |e| {
            if let Some(f) = e.faces.iter_mut().find(|x| x.file == f.file) {
                (f.confirmed, f.ignored, f.name) = (true, discard, new_name.clone());
            }
            // The alert's notes: who was recognised, and whether a face is unknown.
            crate::identify::face_notes(e);
            e.notes.clone()
        });
        anyhow::Ok((
            notes,
            match (new_name, old) {
                (Some(n), Some(o)) => format!("Corrected — this is {n}, not {o}. GAZE won't take this face for {o} again."),
                (Some(n), None) if again => format!("Already confirmed — this is {n}"),
                (Some(n), None) if confirming => format!("Confirmed — this is {n}. Added to {n}'s faces, so GAZE knows them better."),
                (Some(n), None) => format!("Learned — this is {n}. Added to {n}'s faces."),
                (None, Some(o)) if discard => format!("Discarded — not {o}, and GAZE won't ask about this face again."),
                (None, Some(o)) => {
                    format!("Corrected — not {o}. GAZE won't take this face for {o} again.")
                }
                (None, None) if discard => "Discarded — GAZE won't ask about this face again".to_string(),
                (None, None) => "Marked as someone you don't know".to_string(),
            },
        ))
    })();
    match res {
        Ok((notes, message)) => {
            // The person has more to be recognised by now: older alerts are looked at again.
            recheck_faces_soon(&m);
            Json(json!({ "ok": true, "message": message, "notes": notes })).into_response()
        }
        Err(e) => bad(e),
    }
}

/// A person has new faceprints: name the faces of the last 30 days of alerts
/// again (in the background; no AI is run, the faceprints are already stored).
/// Faces someone confirmed or corrected are never changed.
/// Once, when nothing more was said about faces for two seconds: many are often confirmed one after the other.
fn recheck_faces_soon(m: &Arc<Manager>) {
    static ASKED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mine = ASKED.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
    let m = m.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(2)).await;
        if ASKED.load(std::sync::atomic::Ordering::SeqCst) != mine {
            return;
        }
        let n = tokio::task::spawn_blocking(move || crate::identify::recheck_recent(&m, 30)).await.unwrap_or(0);
        if n > 0 {
            tracing::info!("faces: {n} alert(s) named again with what GAZE knows now");
        }
    });
}

// ---------- faces to check ----------

#[derive(Deserialize)]
pub(super) struct FacesQuery {
    #[serde(default)]
    days: Option<i64>,
}

/// Every face found in alerts (Settings → People & vehicles), newest first: who
/// GAZE took it for, and whether someone has confirmed it.
pub(super) async fn all_faces(State(m): App, user: Viewer, Query(q): Query<FacesQuery>) -> Response {
    let vis = visible(&user);
    let names: HashMap<String, String> = m.cameras().iter().map(|c| (c.cfg.id.clone(), c.cfg.name.clone())).collect();
    let mut evs = recent_events(&m, q.days.unwrap_or(30).clamp(1, 365));
    evs.retain(|e| !e.faces.is_empty() && sees(&vis, &e.camera));
    evs.sort_by_key(|x| std::cmp::Reverse(x.start));
    let mut out = Vec::new();
    for e in &evs {
        for (i, f) in e.faces.iter().enumerate() {
            if f.ignored {
                continue;
            }
            out.push(json!({
                "camera": e.camera,
                "camera_name": names.get(&e.camera).cloned().unwrap_or_else(|| e.camera.clone()),
                "event": e.id,
                "face": i,
                "time": e.start,
                "name": f.name,
                "confirmed": f.confirmed,
                "picture": format!("media/{}/events/{}", e.camera, f.file),
            }));
            if out.len() >= 3000 {
                break;
            }
        }
    }
    Json(out).into_response()
}

#[derive(Deserialize)]
pub(super) struct InboxRange {
    from: Option<DateTime<Local>>,
    to: Option<DateTime<Local>>,
}

/// New faces and plates (not named yet), from the last 30 days, or from the
/// days asked for (the Alerts page's "New faces & plates" filter).
pub(super) async fn inbox_list(State(m): App, user: Viewer, Query(r): Query<InboxRange>) -> Response {
    let vis = visible(&user);
    let mut evs = match (r.from, r.to) {
        (Some(from), Some(to)) => m.cameras().iter().flat_map(|c| c.events.between(from, to)).collect(),
        _ => recent_events(&m, 30),
    };
    evs.retain(|e| sees(&vis, &e.camera));
    let d = crate::inbox::dismissed(&m.data_dir);
    let faces = crate::inbox::group_faces(&evs, &d);
    let plates = crate::inbox::group_plates(&evs, &d, |p| m.known.match_plate(p).is_some());
    Json(json!({ "faces": faces, "plates": plates })).into_response()
}

#[derive(Deserialize)]
pub(super) struct InboxReq {
    /// Known person / vehicle id (assign).
    #[serde(default)]
    known: String,
    #[serde(default)]
    members: Vec<crate::inbox::FaceRef>,
    #[serde(default)]
    plate: String,
}

/// Name every alert a face group is in, and learn the face.
pub(super) async fn inbox_assign(State(m): App, Json(r): Json<InboxReq>) -> Response {
    let res = (|| {
        let k = m.known.get(&r.known).ok_or_else(|| anyhow::anyhow!("choose a person or vehicle"))?;
        if !r.plate.is_empty() {
            if k.kind != "vehicle" {
                anyhow::bail!("a number plate belongs to a vehicle");
            }
            m.known.add(&k.id, None, Some(&r.plate), None)?;
            // Alerts with this plate now say whose it is.
            let mut n = 0;
            for c in m.cameras() {
                for e in c.events.between(Local::now() - crate::clock::Duration::days(30), Local::now()) {
                    if !e.plates.iter().any(|p| crate::recog::plate_matches(p, &r.plate)) {
                        continue;
                    }
                    let note = format!("Plate {} — {}", r.plate, k.name);
                    c.events.edit(&e.id, |e| {
                        e.notes.retain(|x| !x.ends_with(&format!(" plate {}", r.plate)));
                        if !e.notes.contains(&note) {
                            e.notes.push(note);
                        }
                    });
                    n += 1;
                }
            }
            return anyhow::Ok(format!("Plate {} is {} — {n} alert(s) updated", r.plate, k.name));
        }
        if k.kind != "person" {
            anyhow::bail!("a face belongs to a person");
        }
        let mut prints = Vec::new();
        let mut photo = None;
        for f in &r.members {
            let Some(c) = m.camera(&f.camera) else {
                continue;
            };
            let Some(e) = c.events.get(&f.event) else {
                continue;
            };
            let Some(face) = e.faces.get(f.face) else {
                continue;
            };
            prints.push(crate::known::unpack(&face.print));
            if photo.is_none() {
                photo = std::fs::read(c.events.dir().join(&face.file)).ok();
            }
            c.events.edit(&f.event, |e| {
                if let Some(x) = e.faces.iter_mut().find(|x| x.file == face.file) {
                    x.name = Some(k.name.clone());
                }
                crate::identify::face_notes(e);
            });
        }
        anyhow::ensure!(!prints.is_empty(), "those alerts are gone");
        for (i, p) in crate::inbox::learn_set(&prints).iter().enumerate() {
            m.known.add(&k.id, Some(p), None, if i == 0 { photo.as_deref() } else { None })?;
        }
        anyhow::Ok(format!("This is {} — {} alert(s) named and the face learned", k.name, r.members.len()))
    })();
    match res {
        Ok(msg) => Json(json!({ "ok": true, "message": msg })).into_response(),
        Err(e) => bad(e),
    }
}

/// "Not interesting": hide a face (a passer-by) or a plate from the list.
pub(super) async fn inbox_dismiss(State(m): App, Json(r): Json<InboxReq>) -> Response {
    let mut d = crate::inbox::dismissed(&m.data_dir);
    if !r.plate.is_empty() {
        d.plates.push(r.plate);
    } else if let Some(f) = r.members.first()
        && let Some(e) = m.camera(&f.camera).and_then(|c| c.events.get(&f.event))
        && let Some(p) = crate::inbox::print_of(&e, f.face)
    {
        d.faces.push(p);
    } else {
        return err(StatusCode::BAD_REQUEST, "nothing to hide");
    }
    match crate::inbox::save_dismissed(&m.data_dir, &d) {
        Ok(()) => done(),
        Err(e) => bad(e),
    }
}
