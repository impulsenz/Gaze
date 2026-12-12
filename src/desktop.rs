//! Windows notifications on this computer: "Front Door — Person detected",
//! with the alert's picture, shown by the GAZE icon next to the clock
//! (`tray.rs`). Clicking one opens that alert in the browser.
//!
//! The icon may be a separate program (the companion of the Windows
//! service, in the signed-in user's session), so the two talk through a
//! small file: `run` adds each alert of a chosen kind (Settings →
//! Notifications → What to be told about), once the AI has confirmed it, to
//! `nvr-data/desktop/alerts.json` with a small square picture; the icon
//! reads what is new every few seconds (`newer`). Nothing here touches
//! recording or alerts, and nothing is written when the setting is off.

#![cfg_attr(not(windows), allow(dead_code))]

use crate::manager::Manager;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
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
    /// The camera's ID ("" for none): GAZE Notifier on another computer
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
    std::fs::read(file(data_dir)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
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

/// `newer` for GAZE Notifier on another computer (`GET /api/desktop/alerts`):
/// only the cameras the account may see (`visible`: None = all; a
/// notification of no camera only for those who see all).
pub fn for_viewer(data_dir: &Path, seq: Option<u64>, visible: Option<&[String]>) -> (u64, Vec<Item>) {
    let (top, items) = newer(data_dir, seq);
    (top, items.into_iter().filter(|i| sees(visible, i)).collect())
}

fn sees(visible: Option<&[String]>, i: &Item) -> bool {
    visible.is_none_or(|v| !i.camera.is_empty() && v.contains(&i.camera))
}

/// A notification's picture for GAZE Notifier: only one that is listed and
/// of a camera the account may see.
pub fn picture_for_viewer(data_dir: &Path, name: &str, visible: Option<&[String]>) -> Option<PathBuf> {
    read(data_dir).into_iter().find(|i| i.picture == name && !name.is_empty() && sees(visible, i)).map(|i| dir(data_dir).join(i.picture))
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
    let tmp = d.join("alerts.json.tmp");
    std::fs::write(&tmp, serde_json::to_vec(&items)?)?;
    std::fs::rename(tmp, file(data_dir))?;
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
fn square(rt: &crate::manager::CameraRuntime, e: &crate::events::Event) -> Option<Vec<u8>> {
    let f = crate::imgutil::decode_jpeg(&std::fs::read(rt.events.dir().join(e.thumb.as_ref()?)).ok()?).ok()?;
    let (fw, fh) = (f.width as f32, f.height as f32);
    // The focus box, grown to a square (in pixels) with some room around it.
    let [x, y, w, h] = e.focus.unwrap_or([0.0, 0.0, 1.0, 1.0]);
    let side = ((w * fw).max(h * fh) * 1.3).clamp(32.0, fw.min(fh));
    let cx = ((x + w / 2.0) * fw - side / 2.0).clamp(0.0, fw - side);
    let cy = ((y + h / 2.0) * fh - side / 2.0).clamp(0.0, fh - side);
    f.crop(cx / fw, cy / fh, side / fw, side / fh).resize(PIC, PIC).jpeg(85).ok()
}

/// A Windows notification for this alert? The kinds ticked for Windows on
/// this camera (Settings → Notifications, `NotifyConfig::kinds_for`), or a
/// chosen known person or vehicle when "known" is ticked, or an unknown
/// person when "unknown" is (once faces were looked for, `looked`). A kind
/// the full-quality check turned down doesn't count.
fn wanted(n: &crate::config::NotifyConfig, camera: &str, e: &crate::events::Event, names: &[String], chosen: &[String], looked: bool) -> bool {
    use crate::config::Channel::Windows;
    crate::notify::kind_wanted(n, camera, Windows, e)
        || (crate::notify::tells_known(n, camera, Windows) && names.iter().any(|x| chosen.contains(x)))
        || (crate::notify::tells_unknown(n, camera, Windows) && crate::notify::unknown_person(e, looked))
}

/// Runs for as long as GAZE does.
pub async fn run(mgr: Arc<Manager>) {
    let mut told: HashSet<String> = HashSet::new();
    let mut first = true;
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        let cfg = mgr.config();
        let n = &cfg.notify;
        if !n.desktop {
            first = true;
            continue;
        }
        let now = chrono::Local::now();
        let mode = cfg.modes.effective(crate::notify::is_night(n, now)).to_string();
        for rt in mgr.cameras() {
            for e in rt.events.between(now - chrono::Duration::minutes(3), now) {
                let key = format!("{}|{}", rt.cfg.id, e.id);
                if told.contains(&key) {
                    continue;
                }
                // Starting (or switched back on): what's already there isn't news.
                if first {
                    told.insert(key);
                    continue;
                }
                // Confirmed by the AI: a chosen kind, and the full-quality
                // check (if any) done and not turned down.
                if e.hd_checking && (now - e.start).num_seconds() < 20 {
                    continue;
                }
                if e.thumb.is_none() {
                    continue;
                }
                let names = crate::notify::names(&mgr.known, &e);
                let chosen = crate::notify::chosen_names(&mgr.known, n);
                let looked = !(cfg.ai.faces || cfg.ai.plates) || e.identified;
                let maybe_known = (crate::notify::tells_known(n, &rt.cfg.id, crate::config::Channel::Windows)
                    || crate::notify::tells_unknown(n, &rt.cfg.id, crate::config::Channel::Windows))
                    && !looked
                    && (now - e.start).num_seconds() < 300
                    && e.labels.iter().any(|l| matches!(crate::ai::canon(&l.label), "person" | "vehicle"));
                if !wanted(n, &rt.cfg.id, &e, &names, &chosen, looked) {
                    // Faces and plates not looked at yet: ask again later.
                    if !maybe_known {
                        told.insert(key);
                    }
                    continue;
                }
                told.insert(key);
                if !cfg.modes.notifies(&mode, &rt.cfg.id) || crate::notify::snoozed_until(&rt.cfg.id).is_some() {
                    continue;
                }
                let item = Item {
                    seq: 0,
                    title: rt.cfg.name.clone(),
                    text: format!("{} detected", crate::notify::headline(&names, &e)),
                    open: format!("#alerts?open={}~{}", e.camera, e.id),
                    picture: String::new(),
                    camera: rt.cfg.id.clone(),
                };
                if let Err(err) = add(&mgr.data_dir, item, square(&rt, &e)) {
                    tracing::debug!("desktop notification: {err:#}");
                }
            }
        }
        first = false;
        if told.len() > 5000 {
            told.clear();
            first = true;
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
    fn windows_follow_their_column_of_the_table() {
        let ev = |labels: serde_json::Value| -> crate::events::Event {
            serde_json::from_value(serde_json::json!({"id": "x", "camera": "c", "start": "2026-01-01T00:00:00+00:00", "end": "2026-01-01T00:01:00+00:00", "labels": labels}))
                .unwrap()
        };
        let person = ev(serde_json::json!([{"label": "person", "score": 0.9}]));
        let truck = ev(serde_json::json!([{"label": "truck", "score": 0.9}]));
        let turned_down = ev(serde_json::json!([{"label": "person", "score": 0.9, "hd": false}]));
        let w = |n: &crate::config::NotifyConfig, cam: &str, e: &crate::events::Event| wanted(n, cam, e, &[], &[], true);
        let mut n = crate::config::NotifyConfig { objects: vec!["person".into()], cameras: vec!["front".into()], ..Default::default() };
        // Settings from before the table: as the other notifications.
        assert!(w(&n, "front", &person) && !w(&n, "back", &person) && !w(&n, "front", &truck));
        // Windows' own table from before.
        n.desktop_own = true;
        n.desktop_kinds.insert("front".into(), vec!["person".into()]);
        n.desktop_kinds.insert("back".into(), vec!["vehicle".into()]);
        assert!(w(&n, "front", &person) && !w(&n, "front", &truck));
        assert!(w(&n, "back", &truck), "a truck is a vehicle");
        assert!(!w(&n, "back", &person) && !w(&n, "side", &person), "a camera not listed shows none");
        assert!(!w(&n, "front", &turned_down));
        // The table: its Windows column, whatever phone and email get.
        let row = crate::config::ChannelKinds { phone: vec!["person".into()], email: vec![], windows: vec!["vehicle".into(), "known".into()] };
        n.per_camera.insert("front".into(), row);
        assert!(!w(&n, "front", &person) && w(&n, "front", &truck));
        // "known": a chosen known person, once recognised.
        n.known = vec!["k1".into()];
        assert!(wanted(&n, "front", &person, &["Mum".into()], &["Mum".into()], true));
        assert!(!wanted(&n, "front", &person, &["Bob".into()], &["Mum".into()], true));
        // "unknown": a person with no named face, once faces were looked for.
        n.per_camera.get_mut("front").unwrap().windows = vec!["unknown".into()];
        assert!(w(&n, "front", &person) && !wanted(&n, "front", &person, &[], &[], false));
        let mut mum = person.clone();
        mum.faces = serde_json::from_value(serde_json::json!([{"file": "f.jpg", "print": "", "name": "Mum"}])).unwrap();
        assert!(!w(&n, "front", &mum), "a named face isn't unknown");
        assert!(!w(&n, "front", &truck));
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
