//! The parcel spot learns: what it looks like with a parcel and empty, from
//! your answers ("that was a parcel" / "no parcel", Settings → Parcels and
//! the alerts), the pictures of it empty, and looks at it through the day
//! while it is calm and plainly empty.
//!
//! Until there are enough answers for both, the picture model's own idea of a
//! parcel decides (`clip::parcel_chance`), as before; then what the spot
//! learned does (`chances`, asked by the parcel watch in `detect.rs`).
//!
//! Kept in the camera's folder, `package-taught/<the painted spot>/`: painted
//! anew, it starts afresh.

use crate::imgutil::Frame;
use crate::manager::Manager;
use crate::sync::MutexExt;
use crate::teach::{Eyes, LIGHT_EYE, Lesson, Model};
use anyhow::{Result, bail};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

pub const DIR: &str = "package-taught";
const PARCEL: &str = "parcel";
const EMPTY: &str = "empty";
/// Pictures kept of each kind (answers, and calm looks), at most.
const MOST: usize = 40;
/// It decides once it was right this often about pictures it hadn't seen.
const GOOD: f32 = 0.85;
/// A calm look is kept this often at most.
const CALM: Duration = Duration::from_secs(2 * 3600);

fn dir(camera_dir: &Path, mask: &str) -> PathBuf {
    camera_dir.join(DIR).join(&crate::jobs::sha256_hex(mask.as_bytes())[..12])
}

/// What each spot has learned, by its folder (None: nothing yet, or read and not good enough).
static MODELS: LazyLock<Mutex<HashMap<PathBuf, Option<Arc<Model>>>>> = LazyLock::new(Default::default);

fn model(dir: &Path) -> Option<Arc<Model>> {
    MODELS.locked().entry(dir.to_path_buf()).or_insert_with(|| Model::load(&dir.join("model.json")).map(Arc::new)).clone()
}

/// How sure what it learned is that each picture of the spot shows a parcel; None: it hasn't learned enough.
pub fn chances(models: &Path, sharp: &str, camera_dir: &Path, mask: &str, pictures: [&Frame; 2]) -> Option<(f32, f32)> {
    let m = model(&dir(camera_dir, mask)).filter(|m| m.right.is_some_and(|r| r >= GOOD))?;
    let rt = tokio::runtime::Handle::try_current().ok().filter(|h| h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread)?;
    let eyes = tokio::task::block_in_place(|| rt.block_on(Eyes::open(models, m.sharp().then_some(sharp)))).ok().filter(|e| e.fits(&m))?;
    let ask = |f: &Frame| m.chance(&eyes, &f.fit(crate::states::THUMB), PARCEL).ok();
    Some((ask(pictures[0])?, ask(pictures[1])?))
}

fn pictures(dir: &Path, kind: &str) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with(kind) && n.ends_with(".jpg")).collect())
        .unwrap_or_default();
    v.sort();
    v
}

/// Keep a picture of the spot; the oldest of its kind makes room.
fn keep(dir: &Path, kind: &str, name: &str, f: &Frame) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    crate::sync::write(&dir.join(format!("{kind}-{name}.jpg")), f.fit(crate::states::THUMB).jpeg(85)?)?;
    let have = pictures(dir, kind);
    for old in &have[..have.len().saturating_sub(MOST)] {
        let _ = std::fs::remove_file(dir.join(old));
    }
    Ok(())
}

/// Your answer about a picture of the spot (an alert's, "…-before.jpg" or "…-after.jpg"): a parcel, or none. Answering
/// again about the same picture replaces the answer.
pub fn answer(camera_dir: &Path, mask: &str, events_dir: &Path, pic: &str, parcel: bool) -> Result<()> {
    if pic.contains(['/', '\\', ':']) || !(pic.ends_with("-before.jpg") || pic.ends_with("-after.jpg")) || !pic.contains("parcel-") {
        bail!("not a picture of the package spot");
    }
    let f = crate::imgutil::decode_jpeg(&std::fs::read(events_dir.join(pic))?)?;
    let (d, name) = (dir(camera_dir, mask), pic.trim_end_matches(".jpg"));
    let (kind, other) = if parcel { (PARCEL, EMPTY) } else { (EMPTY, PARCEL) };
    let _ = std::fs::remove_file(d.join(format!("{other}-{name}.jpg")));
    keep(&d, kind, name, &f)
}

/// What the spot has learned, for the page: (answers that were a parcel, that were not, how often right, when).
pub fn told(camera_dir: &Path, mask: &str) -> serde_json::Value {
    let d = dir(camera_dir, mask);
    let m = model(&d);
    serde_json::json!({
        "parcels": pictures(&d, PARCEL).len(), "empties": pictures(&d, EMPTY).len() + pictures(&d, "calm").len(),
        "right": m.as_ref().and_then(|m| m.right), "at": m.as_ref().map(|m| m.at),
        "used": m.is_some_and(|m| m.right.is_some_and(|r| r >= GOOD)),
    })
}

/// Learn what has changed, and keep a look at each calm, empty spot now and then. Whether anything was learned.
pub async fn learn(mgr: &Arc<Manager>, sharp: Option<&str>) -> bool {
    static LOOKED: LazyLock<Mutex<HashMap<String, Instant>>> = LazyLock::new(Default::default);
    /// Sets of pictures that were tried without success.
    static FAILED: Mutex<Vec<u64>> = Mutex::new(Vec::new());
    let (cfg, models, mut learned) = (mgr.config(), mgr.data_dir.join("models"), false);
    for cam in cfg.cameras.iter().filter(|c| c.detect.packages && !c.detect.package_mask.is_empty()) {
        let camera_dir = cfg.camera_dir(cam);
        let d = dir(&camera_dir, &cam.detect.package_mask);
        // (Nothing is kept until you answered something: the looks alone teach nothing.)
        if pictures(&d, PARCEL).is_empty() {
            continue;
        }
        let due = LOOKED.locked().get(&cam.id).is_none_or(|t| t.elapsed() > CALM);
        if due
            && let Some(det) = mgr.camera(&cam.id).and_then(|rt| rt.detector())
            && let Some(f) = det.calm_empty_spot()
        {
            LOOKED.locked().insert(cam.id.clone(), Instant::now());
            let (d2, name, models) = (d.clone(), crate::clock::Utc::now().timestamp_millis().to_string(), models.clone());
            if let Ok(eyes) = Eyes::open(&models, None).await {
                let _ = tokio::task::spawn_blocking(move || calm(&eyes, &d2, &name, &f)).await;
            }
        }
        // The pictures taught as empty are whole camera pictures: the spot is cut from them.
        let (det, from, d2) = (cam.detect.clone(), camera_dir.join(crate::detect::EMPTY_SPOT_DIR), d.clone());
        let _ = tokio::task::spawn_blocking(move || crate::detect::cut_empty_pictures(&det, &from, &d2)).await;
        let lessons: Vec<Lesson> = [(PARCEL, PARCEL, false), (EMPTY, EMPTY, false), ("taught", EMPTY, false), ("calm", EMPTY, true)]
            .into_iter()
            .flat_map(|(kind, name, auto)| pictures(&d, kind).into_iter().map(move |f| (f, name, auto)))
            .map(|(f, name, auto)| Lesson { file: d.join(f), name: name.into(), auto })
            .collect();
        let key = crate::teach::lesson(lessons.iter(), sharp);
        let mine = |n: &str| lessons.iter().filter(|l| l.name == n && !l.auto).count();
        let before = model(&d);
        if mine(PARCEL) < 3 || mine(EMPTY) < 3 || before.is_some_and(|m| m.lesson == key) || FAILED.locked().contains(&key) {
            continue;
        }
        crate::load::wait_for_cpu(80, Duration::from_secs(60)).await;
        let Ok(eyes) = Eyes::open(&models, sharp).await else { continue };
        match tokio::task::spawn_blocking(move || crate::teach::learn(&eyes, &lessons)).await {
            Ok(Ok(m)) => {
                tracing::info!("[{}] parcels: learned the spot from {} pictures, right about {:.0} of 100 it hadn't seen", cam.name, m.pictures, m.right.unwrap_or(0.0) * 100.0);
                if let Err(e) = m.save(&d.join("model.json")) {
                    tracing::warn!("[{}] parcels: what the spot learned isn't saved: {e:#}", cam.name);
                }
                MODELS.locked().insert(d, Some(Arc::new(m)));
                learned = true;
            }
            r => {
                if let Ok(Err(e)) = r {
                    tracing::warn!("[{}] parcels: couldn't learn the spot: {e:#}", cam.name);
                }
                FAILED.locked().push(key);
            }
        }
    }
    learned
}

/// Keep this calm look at the empty spot if it is unlike those there are.
fn calm(eyes: &Eyes, d: &Path, name: &str, f: &Frame) -> Result<()> {
    let f = f.fit(crate::states::THUMB);
    let now = eyes.look(LIGHT_EYE, &f)?;
    for p in pictures(d, "calm") {
        let was = eyes.look(LIGHT_EYE, &crate::imgutil::decode_jpeg(&std::fs::read(d.join(p))?)?)?;
        if crate::teach::alike(&now, &was) > crate::states::SAME {
            return Ok(());
        }
    }
    keep(d, "calm", name, &f)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_is_kept_once_and_can_be_changed() {
        let base = std::env::temp_dir().join(format!("gaze-spot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let ev = base.join("events");
        std::fs::create_dir_all(&ev).unwrap();
        let f = Frame { width: 64, height: 64, rgb: Arc::new(vec![80; 64 * 64 * 3]) };
        let pic = "ev-1-parcel-120000-after.jpg";
        std::fs::write(ev.join(pic), f.jpeg(90).unwrap()).unwrap();
        answer(&base, "mask", &ev, pic, true).unwrap();
        answer(&base, "mask", &ev, pic, true).unwrap();
        let t = told(&base, "mask");
        assert_eq!((t["parcels"].as_u64(), t["empties"].as_u64(), t["used"].as_bool()), (Some(1), Some(0), Some(false)));
        answer(&base, "mask", &ev, pic, false).unwrap();
        let t = told(&base, "mask");
        assert_eq!((t["parcels"].as_u64(), t["empties"].as_u64()), (Some(0), Some(1)));
        assert_eq!(told(&base, "another spot")["empties"], 0, "painted anew: afresh");
        for bad in ["../states.json", "ev-1.jpg", "x/ev-parcel-1-after.jpg", "ev-2-parcel-1-after.jpg"] {
            assert!(answer(&base, "mask", &ev, bad, true).is_err(), "{bad}");
        }
        let d = dir(&base, "mask");
        for i in 0..MOST + 4 {
            keep(&d, "calm", &format!("{i:03}"), &f).unwrap();
        }
        assert_eq!(pictures(&d, "calm").len(), MOST);
        assert!(chances(&base, "x", &base, "mask", [&f, &f]).is_none(), "nothing learned");
        let _ = std::fs::remove_dir_all(&base);
    }
}
