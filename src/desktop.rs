//! Windows notifications on this computer: "Front Door — Person detected",
//! with the alert's picture, shown by the GAZE icon next to the clock
//! (`tray.rs`). Clicking one opens that alert in the browser.
//!
//! The icon may be a separate program (the companion of the Windows
//! service, in the signed-in user's session), so the two talk through a
//! small file: `run` adds each alert with something ticked for Windows
//! (Settings → Notifications → What to be told about), as soon as that comes
//! into view (`notify::wanted`, as for the phone; "how often" doesn't apply),
//! to `nvr-data/desktop/alerts.json` with a small square picture; the icon
//! reads what is new every few seconds (`newer`). Nothing here touches
//! recording or alerts, and nothing is written when the setting is off.

use crate::clock::Local;
use crate::config::Channel;
use crate::events::{Event, Told};
use crate::manager::{CameraRuntime, Manager};
use crate::notify::{self, Seen, Wanted};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// Notifications kept in the file (the icon only needs the newest).
const KEEP: usize = 20;
/// Size of the square picture shown in the notification.
const PIC: u32 = 96;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Item {
    /// Increases with each notification.
    pub seq: u64,
    /// The camera's name.
    pub title: String,
    /// "Person detected", "Mum detected".
    pub text: String,
    /// The page that opens the alert, after the address GAZE is opened at.
    pub open: String,
    /// The picture file in the same folder (may be missing).
    pub picture: String,
    /// The camera's ID ("" for none): GAZE Windows Notifier on another computer
    /// only gets the cameras its account may see (`for_viewer`).
    #[serde(default)]
    pub camera: String,
}

pub fn dir(data_dir: &Path) -> PathBuf {
    data_dir.join("desktop")
}

fn file(data_dir: &Path) -> PathBuf {
    dir(data_dir).join("alerts.json")
}

fn read(data_dir: &Path) -> Vec<Item> {
    crate::sync::read_json(&file(data_dir)).unwrap_or_default()
}

/// Notifications after `seq` (oldest first). `None` the first time: just
/// the newest number, so nothing old pops up when the icon starts.
pub fn newer(data_dir: &Path, seq: Option<u64>) -> (u64, Vec<Item>) {
    let items = read(data_dir);
    let top = items.iter().map(|i| i.seq).max().unwrap_or(0);
    match seq {
        None => (top, Vec::new()),
        // The file was started again (fewer than we've seen): from scratch.
        Some(s) if top < s => (top, Vec::new()),
        Some(s) => (top, items.into_iter().filter(|i| i.seq > s).collect()),
    }
}

/// `newer` for GAZE Windows Notifier on another computer (`GET /api/desktop/alerts`):
/// only the cameras the account may see (`visible`: None = all; a
/// notification of no camera only for those who see all).
pub fn for_viewer(data_dir: &Path, seq: Option<u64>, visible: Option<&[String]>) -> (u64, Vec<Item>) {
    let (top, items) = newer(data_dir, seq);
    (top, items.into_iter().filter(|i| crate::users::sees(&visible, &i.camera)).collect())
}

/// A notification's picture for GAZE Windows Notifier: only one that is listed and
/// of a camera the account may see.
pub fn picture_for_viewer(data_dir: &Path, name: &str, visible: Option<&[String]>) -> Option<PathBuf> {
    read(data_dir).into_iter().find(|i| i.picture == name && !name.is_empty() && crate::users::sees(&visible, &i.camera)).map(|i| dir(data_dir).join(i.picture))
}

fn add(data_dir: &Path, mut item: Item, picture: Option<Vec<u8>>) -> anyhow::Result<()> {
    let d = dir(data_dir);
    std::fs::create_dir_all(&d)?;
    let mut items = read(data_dir);
    item.seq = items.iter().map(|i| i.seq).max().unwrap_or(0) + 1;
    item.picture = format!("{}.jpg", item.seq);
    if let Some(p) = picture {
        std::fs::write(d.join(&item.picture), p)?;
    }
    items.push(item);
    while items.len() > KEEP {
        let gone = items.remove(0);
        let _ = std::fs::remove_file(d.join(gone.picture));
    }
    crate::sync::write_atomic(&file(data_dir), &serde_json::to_vec(&items)?)?;
    Ok(())
}

/// A Windows notification from elsewhere (parcels): `picture` is resized to
/// the small square the notification shows.
pub fn tell(data_dir: &Path, camera_id: &str, camera: &str, text: &str, open: &str, picture: Option<&[u8]>) {
    let pic = picture.and_then(|b| crate::imgutil::decode_jpeg(b).ok()).and_then(|f| {
        let s = f.width.min(f.height);
        let (fw, fh) = (f.width as f32, f.height as f32);
        f.crop((f.width - s) as f32 / 2.0 / fw, (f.height - s) as f32 / 2.0 / fh, s as f32 / fw, s as f32 / fh).resize(PIC, PIC).jpeg(85).ok()
    });
    let item = Item { seq: 0, title: camera.to_string(), text: text.to_string(), open: open.to_string(), picture: String::new(), camera: camera_id.to_string() };
    if let Err(e) = add(data_dir, item, pic) {
        tracing::debug!("desktop notification: {e:#}");
    }
}

/// A small square picture of what was seen (the alert's focus, else the middle).
fn square(rt: &CameraRuntime, e: &Event, w: &Wanted) -> Option<Vec<u8>> {
    let (f, focus) = match notify::picture_now(rt, e, w) {
        Some(f) => (f, None),
        None => (crate::imgutil::decode_jpeg(&std::fs::read(rt.events.dir().join(e.thumb.as_ref()?)).ok()?).ok()?, e.focus),
    };
    let (fw, fh) = (f.width as f32, f.height as f32);
    // The focus box, grown to a square (in pixels) with some room around it.
    let [x, y, w, h] = focus.unwrap_or([0.0, 0.0, 1.0, 1.0]);
    let side = ((w * fw).max(h * fh) * 1.3).clamp(32.0, fw.min(fh));
    let cx = ((x + w / 2.0) * fw - side / 2.0).clamp(0.0, fw - side);
    let cy = ((y + h / 2.0) * fh - side / 2.0).clamp(0.0, fh - side);
    f.crop(cx / fw, cy / fh, side / fw, side / fh).resize(PIC, PIC).jpeg(85).ok()
}

/// Runs for as long as GAZE does.
pub async fn run(mgr: Arc<Manager>) {
    let mut told = Told::default();
    // Per camera, since when there is something to tell: not what came into view before GAZE started or this was switched on, nor while the
    // camera was quiet.
    let mut since = HashMap::new();
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        let cfg = mgr.config();
        let n = &cfg.notify;
        if !n.desktop {
            since.clear();
            continue;
        }
        let chosen = notify::chosen_names(&mgr.known, n);
        for rt in mgr.cameras() {
            let (id, now) = (&rt.cfg.id, Local::now());
            let from = *since.entry(id.clone()).or_insert(now);
            if notify::quiet(&cfg, id) {
                since.insert(id.clone(), now);
                continue;
            }
            for e in rt.events.recent() {
                let key = e.key();
                let before = told.up_to(&key);
                let s = Seen::new(&mgr, &cfg, &chosen, &rt, e);
                let Some(w) = notify::wanted(n, Channel::Windows, &s).filter(|w| w.newest > from && w.news(now)) else {
                    // (Whoever is named in it by hand afterwards isn't news.)
                    if before.is_none() && s.settled() {
                        told.add(key, now);
                    }
                    continue;
                };
                if before.is_some_and(|t| w.newest < t + notify::AGAIN) {
                    continue;
                }
                let picture = square(&rt, &s.e, &w);
                if picture.is_none() && now - w.newest < notify::PICTURE {
                    continue;
                }
                told.add(key, w.newest);
                let item = Item {
                    seq: 0,
                    title: rt.cfg.name.clone(),
                    text: format!("{} detected at {}", notify::headline(&s.names, &s.e), notify::clock(w.newest)),
                    open: format!("#alerts?open={}", s.e.key()),
                    picture: String::new(),
                    camera: id.clone(),
                };
                if let Err(err) = add(&mgr.data_dir, item, picture) {
                    tracing::debug!("desktop notification: {err:#}");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_computers_only_get_the_cameras_they_may_see() {
        let d = std::env::temp_dir().join(format!("nvr-desk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        tell(&d, "front", "Front", "Person detected", "#alerts", None);
        tell(&d, "back", "Back", "Car detected", "#alerts", None);
        tell(&d, "", "Test", "A test", "#settings/notify", None);
        // The first look: only where the list is.
        assert_eq!(for_viewer(&d, None, None), (3, vec![]));
        assert_eq!(for_viewer(&d, Some(0), None).1.len(), 3);
        let only_front = vec!["front".to_string()];
        let seen: Vec<String> = for_viewer(&d, Some(0), Some(&only_front)).1.into_iter().map(|i| i.camera).collect();
        assert_eq!(seen, ["front"]);
        assert!(picture_for_viewer(&d, "1.jpg", Some(&only_front)).is_some());
        assert!(picture_for_viewer(&d, "2.jpg", Some(&only_front)).is_none(), "another camera's picture");
        assert!(picture_for_viewer(&d, "../nvr.toml", None).is_none(), "only listed pictures");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_icon_gets_only_what_is_new() {
        let d = std::env::temp_dir().join(format!("gaze-desktop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let it = |t: &str| Item { seq: 0, title: "Front Door".into(), text: t.into(), open: "#alerts".into(), picture: String::new(), camera: String::new() };
        add(&d, it("Person detected"), None).unwrap();
        let (seq, new) = newer(&d, None);
        assert_eq!((seq, new.len()), (1, 0), "nothing old pops up when the icon starts");
        add(&d, it("Vehicle detected"), Some(vec![1, 2, 3])).unwrap();
        let (seq, new) = newer(&d, Some(seq));
        assert_eq!(seq, 2);
        assert_eq!(new.iter().map(|i| i.text.as_str()).collect::<Vec<_>>(), ["Vehicle detected"]);
        assert!(dir(&d).join(&new[0].picture).exists());
        for _ in 0..KEEP + 5 {
            add(&d, it("Person detected"), Some(vec![0])).unwrap();
        }
        assert_eq!(read(&d).len(), KEEP, "only the newest are kept");
        assert_eq!(std::fs::read_dir(dir(&d)).unwrap().filter(|e| e.as_ref().unwrap().path().extension().is_some_and(|x| x == "jpg")).count(), KEEP);
        let _ = std::fs::remove_dir_all(&d);
    }
}
