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
                told.insert(key);
                if !crate::notify::kind_wanted(n, &e) || (!n.cameras.is_empty() && !n.cameras.contains(&rt.cfg.id)) {
                    continue;
                }
                if !cfg.modes.notifies(&mode, &rt.cfg.id) || crate::notify::snoozed_until(&rt.cfg.id).is_some() {
                    continue;
                }
                let names = crate::notify::names(&mgr.known, &e);
                let item = Item {
                    seq: 0,
                    title: rt.cfg.name.clone(),
                    text: format!("{} detected", crate::notify::headline(&names, &e)),
                    open: format!("#alerts?open={}~{}", e.camera, e.id),
                    picture: String::new(),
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
    fn the_icon_gets_only_what_is_new() {
        let d = std::env::temp_dir().join(format!("gaze-desktop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let it = |t: &str| Item { seq: 0, title: "Front Door".into(), text: t.into(), open: "#alerts".into(), picture: String::new() };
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
