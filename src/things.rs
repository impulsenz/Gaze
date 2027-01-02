//! Your own kinds of things: "Rex" among the dogs, "the courier's van" among
//! the vehicles, "the flag" that is taken for a person.
//!
//! Each kind (`states::State` with an `object`, kept in `things.json` and
//! `things/<id>/`) tells one kind of object apart into the names you give,
//! and `OTHER` for everything else. It learns from pictures you sort
//! (`states/learning.rs`, `teach.rs`), which come from your alerts.
//!
//! When an alert's detection finds such an object, a small square around it
//! goes to `run`, which looks at it at most `LOOKS` times while it is
//! followed. The name counts once `VOTES` sure looks have been had and 6 in
//! 10 of them agree; it goes on the alert (`Event::named`), its words, its
//! notifications and to Home Assistant.
//!
//! A name can be marked "don't tell me": alerts in which only such things
//! were seen are kept and recorded like any other, but not notified
//! (`hush`). Only once the kind is right about the pictures you sorted
//! (`states::TRUSTED`); in doubt, GAZE tells.
//!
//! Detection hands over pictures and never waits: with the queue full, a
//! look is left out.

use crate::boxes::Tracked;
use crate::imgutil::Frame;
use crate::manager::Manager;
use crate::states::{Kept, Recent, State, THUMB, TRUSTED};
use crate::sync::{MutexExt, RwLockExt};
use crate::teach::{Eyes, LIGHT_EYE, Model, SURE};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// The name for everything that is none of the others.
pub const OTHER: &str = "something else";
/// The kinds of objects that can be told apart (`ai::canon`).
pub const KINDS: &[&str] = &["person", "vehicle", "dog", "cat", "bird", "bicycle", "horse", "sheep", "cow"];

/// Looks at one thing while it is followed.
const LOOKS: u32 = 16;
/// Sure looks before a name counts, and the share of them that must agree.
const VOTES: usize = 3;
const AGREE: f32 = 0.6;
/// A notification waits this long for the name of something that may not be told.
const WAIT: Duration = Duration::from_secs(8);
/// Smaller than this (pixels, in the 640-px picture), there is nothing to see.
const SMALLEST: f32 = 24.0;
/// A thing not seen for this long has left.
const LEFT: Duration = Duration::from_secs(30 * 60);

/// A name given to something in an alert.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Named {
    pub name: String,
    /// The kind of object it is ("dog").
    pub object: String,
    pub score: f32,
    /// It isn't told about (`hush`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub quiet: bool,
}

/// A square around a box (fractions of the picture), as it is learned from: of the picture at the size detection sees.
pub fn cut(f: &Frame, [x, y, w, h]: [f32; 4]) -> Option<Frame> {
    let f = f.fit(640);
    let (fw, fh) = (f.width as f32, f.height as f32);
    let side = (w * fw).max(h * fh);
    if !side.is_finite() || side < SMALLEST {
        return None;
    }
    let (sw, sh) = (side.min(fw), side.min(fh));
    let (cx, cy) = ((x + w / 2.0) * fw, (y + h / 2.0) * fh);
    let (x0, y0) = ((cx - sw / 2.0).clamp(0.0, fw - sw), (cy - sh / 2.0).clamp(0.0, fh - sh));
    Some(f.crop(x0 / fw, y0 / fh, sw / fw, sh / fh).fit(THUMB))
}

/// Whether this kind of thing looks at `object` on `camera`.
fn covers(s: &State, camera: &str, object: &str) -> bool {
    s.object == object && (s.cameras.is_empty() || s.cameras.iter().any(|c| c == camera))
}

// ---------- from detection ----------

struct Look {
    camera: String,
    event: String,
    track: u32,
    object: String,
    at: [f32; 4],
    frame: Frame,
}

/// What there is to look at, kept up to date by `run` (empty: nothing is asked of detection).
static WATCHED: RwLock<Vec<State>> = RwLock::new(Vec::new());
/// (The receiving end is taken by `run`.)
type Queue = (mpsc::Sender<Look>, Mutex<Option<mpsc::Receiver<Look>>>);
static QUEUE: LazyLock<Queue> = LazyLock::new(|| {
    let (tx, rx) = mpsc::channel(16);
    (tx, Mutex::new(Some(rx)))
});

/// What one AI look found for an alert (`boxes`: each followed by its number). Never waits.
pub fn observe<'a>(camera: &str, event: &str, frame: &Frame, boxes: impl Iterator<Item = &'a Tracked>) {
    let watched = WATCHED.reader();
    if watched.is_empty() {
        return;
    }
    for b in boxes {
        let object = crate::ai::canon(&b.label);
        if watched.iter().any(|s| covers(s, camera, object)) {
            let look = Look { camera: camera.into(), event: event.into(), track: b.id, object: object.into(), at: [b.x, b.y, b.w, b.h], frame: frame.clone() };
            let _ = QUEUE.0.try_send(look);
        }
    }
}

// ---------- the looks ----------

/// One thing followed through an alert, as one kind sees it.
#[derive(Clone)]
struct Sighting {
    object: String,
    first: Instant,
    last: Instant,
    looks: u32,
    votes: Vec<(String, f32)>,
    /// The name it got, and whether it isn't told.
    decided: Option<(String, bool)>,
    /// Unsure pictures of it, to learn from once its name is certain.
    unsure: Option<Vec<u8>>,
}

/// Which alert, the thing's number, and which kind looks at it.
type Key = (String, u32, String);
/// By camera and alert ("camera~alert").
static SIGHTINGS: LazyLock<Mutex<HashMap<Key, Sighting>>> = LazyLock::new(Default::default);

/// The name the sure looks agree on, and how sure they were on average.
fn verdict(votes: &[(String, f32)]) -> Option<(String, f32)> {
    if votes.len() < VOTES {
        return None;
    }
    let count = |n: &str| votes.iter().filter(|v| v.0 == n).count();
    let best = &votes.iter().max_by_key(|v| count(&v.0))?.0;
    let n = count(best);
    (n as f32 >= AGREE * votes.len() as f32).then(|| (best.clone(), votes.iter().filter(|v| v.0 == *best).map(|v| v.1).sum::<f32>() / n as f32))
}

/// Looks at what detection hands over. Runs for as long as GAZE does.
pub async fn run(mgr: Arc<Manager>) {
    let Some(mut rx) = QUEUE.1.locked().take() else { return };
    let models = mgr.data_dir.join("models");
    let mut kept = Kept::default();
    let mut eyes: Option<(Eyes, Instant)> = None;
    loop {
        *WATCHED.writer() = mgr.things.all();
        let look = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await;
        SIGHTINGS.locked().retain(|_, s| s.last.elapsed() < LEFT);
        let look = match look {
            Ok(Some(l)) => l,
            Ok(None) => return,
            Err(_) => continue,
        };
        for s in mgr.things.all().into_iter().filter(|s| covers(s, &look.camera, &look.object)) {
            let key = (format!("{}~{}", look.camera, look.event), look.track, s.id.clone());
            {
                let mut all = SIGHTINGS.locked();
                let now = Instant::now();
                // (Still there in the next alert: it is who it was.)
                let same = |k: &Key| k.1 == key.1 && k.2 == key.2 && k.0.split_once('~').is_some_and(|c| c.0 == look.camera);
                let was = all.iter().filter(|(k, x)| same(k) && x.object == look.object && x.last.elapsed() < Duration::from_secs(120)).max_by_key(|(_, x)| x.last);
                let was = was.map(|(_, x)| x.clone());
                let x = all.entry(key.clone()).or_insert_with(|| {
                    let (votes, decided) = was.map(|x| (x.votes, x.decided)).unwrap_or_default();
                    Sighting { object: look.object.clone(), first: now, last: now, looks: 0, votes, decided, unsure: None }
                });
                x.last = now;
                if x.looks >= LOOKS {
                    continue;
                }
                x.looks += 1;
            }
            let model = mgr.things.model(&s.id);
            let sharp = model.as_ref().filter(|m| m.sharp()).map(|_| crate::clip::id_of(&mgr.config().ai.states_model));
            if eyes.as_ref().is_none_or(|(e, at)| at.elapsed() > Duration::from_secs(600) || model.as_ref().is_some_and(|m| !e.fits(m))) {
                match Eyes::open(&models, sharp.as_deref()).await {
                    Ok(e) => eyes = Some((e, Instant::now())),
                    Err(e) => {
                        tracing::debug!("{}: {e:#}", s.name);
                        continue;
                    }
                }
            }
            let Some((eyes, _)) = eyes.clone() else { continue };
            let model = model.filter(|m| eyes.fits(m));
            let (frame, at, m2) = (look.frame.clone(), look.at, model.clone());
            let said = tokio::task::spawn_blocking(move || {
                let f = cut(&frame, at)?;
                let said = match &m2 {
                    Some(m) => m.say(&eyes, &f).ok()?,
                    None => crate::teach::Said { name: String::new(), score: 0.0, look: eyes.look(LIGHT_EYE, &f).ok()? },
                };
                Some((said, f.jpeg(85).ok()?))
            })
            .await;
            let Ok(Some((said, jpeg))) = said else { continue };
            let sure = said.score >= SURE;
            let first = SIGHTINGS.locked().get(&key).is_some_and(|x| x.looks == 1);
            // Kept to be sorted: the first look at each thing, and the unsure ones.
            if (first || !sure) && kept.is_new(&s.id, &said.look) {
                let r = Recent {
                    file: String::new(),
                    full: String::new(),
                    at: crate::clock::Local::now(),
                    camera: look.camera.clone(),
                    event: look.event.clone(),
                    name: said.name.clone(),
                    score: said.score,
                };
                if let Err(e) = mgr.things.add_recent(&s.id, r, &jpeg, None) {
                    tracing::debug!("{}: picture not kept: {e:#}", s.name);
                }
            }
            let Some(model) = model else { continue };
            let named = {
                let mut all = SIGHTINGS.locked();
                let Some(x) = all.get_mut(&key) else { continue };
                if sure {
                    x.votes.push((said.name.clone(), said.score));
                } else {
                    x.unsure = Some(jpeg);
                }
                let Some((name, score)) = verdict(&x.votes) else { continue };
                let quiet = s.quiet.contains(&name) && trusted(&model);
                x.decided = Some((name.clone(), quiet));
                // All of several sure looks agree: the unsure one showed the same.
                if x.votes.len() >= VOTES + 2
                    && x.votes.iter().all(|v| v.0 == name)
                    && trusted(&model)
                    && !quiet
                    && let Some(jpeg) = x.unsure.take()
                    && let Err(e) = mgr.things.add_auto(&s.id, &name, &jpeg)
                {
                    tracing::debug!("{}: {e:#}", s.name);
                }
                (name != OTHER).then_some(Named { name, object: look.object.clone(), score, quiet })
            };
            if let (Some(n), Some(rt)) = (named, mgr.camera(&look.camera)) {
                // (Saved only when it says something new: an alert is looked at many times.)
                let old = rt.events.get(&look.event);
                if old.is_some_and(|e| !e.named.iter().any(|o| o.name == n.name)) {
                    tracing::info!(target: "event", "[{}] recognised {} ({:.0}%)", rt.cfg.name, n.name, n.score * 100.0);
                    rt.events.edit(&look.event, |e| e.named.push(n));
                }
            }
        }
    }
}

fn trusted(m: &Model) -> bool {
    m.right.is_some_and(|r| r >= TRUSTED)
}

/// Whether an alert's `label`, first seen `since` ago, is to be told.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Hush {
    Tell,
    /// It may turn out to be something that isn't told: look again in a moment.
    Wait,
    Quiet,
}

/// See `Hush`. `label`: as the AI named it.
fn hush(e: &crate::events::Event, label: &str, since: Duration) -> Hush {
    let (camera, object) = (e.camera.as_str(), crate::ai::canon(label));
    let kinds: Vec<String> = WATCHED.reader().iter().filter(|s| covers(s, camera, object) && !s.quiet.is_empty() && s.ready()).map(|s| s.id.clone()).collect();
    if kinds.is_empty() {
        return Hush::Tell;
    }
    let all = SIGHTINGS.locked();
    let alert = e.key();
    let here = all.iter().filter(|(k, x)| k.0 == alert && x.object == object && kinds.contains(&k.2));
    let here: Vec<_> = here.map(|(k, x)| (k.1, x.decided.as_ref().map(|d| d.1), x.first.elapsed())).collect();
    // (Long over, or GAZE was started again: as it was found then.)
    let mut then = e.named.iter().filter(|n| n.object == object).peekable();
    if here.is_empty() && then.peek().is_some() && then.all(|n| n.quiet) {
        return Hush::Quiet;
    }
    judge(&here, since)
}

/// The kinds in an alert that aren't told now (`hush`), and whether that may change by waiting a moment.
pub fn hushed(e: &crate::events::Event) -> (Vec<String>, bool) {
    let now = crate::clock::Local::now();
    let (mut kinds, mut wait) = (Vec::new(), false);
    for l in &e.labels {
        let h = hush(e, &l.label, (now - e.since(l)).to_std().unwrap_or_default());
        if h != Hush::Tell {
            kinds.push(l.label.clone());
        }
        wait |= h == Hush::Wait;
    }
    (kinds, wait)
}

/// Whether nothing in this alert is to be told (now): everything in it is something nobody wants to hear about.
pub fn untold(e: &crate::events::Event) -> bool {
    !e.labels.is_empty() && hushed(e).0.len() == e.labels.len()
}

/// From the things seen in an alert: (its number, whether it isn't told if that is known, for how long it has been there).
fn judge(seen: &[(u32, Option<bool>, Duration)], since: Duration) -> Hush {
    if seen.is_empty() {
        return if since < WAIT { Hush::Wait } else { Hush::Tell };
    }
    let mut out = Hush::Quiet;
    // (Several kinds may look at the same thing: one saying "don't tell" is enough.)
    for (_, quiet, age) in seen.iter().filter(|s| !seen.iter().any(|o| o.0 == s.0 && o.1 == Some(true))) {
        match quiet {
            None if *age < WAIT => {
                if out == Hush::Quiet {
                    out = Hush::Wait;
                }
            }
            _ => return Hush::Tell,
        }
    }
    out
}

// ---------- pictures from alerts ----------

/// One of these things in an alert's picture.
pub struct InAlert {
    pub picture: PathBuf,
    pub at: [f32; 4],
    pub camera: String,
    pub event: String,
    pub when: crate::clock::DateTime<crate::clock::Local>,
}

/// The alerts of the last 30 days that show an object of this kind, newest first.
pub fn from_alerts(mgr: &Manager, s: &State) -> Vec<InAlert> {
    let now = crate::clock::Local::now();
    let mut out = Vec::new();
    for rt in mgr.cameras().iter().filter(|rt| covers(s, &rt.cfg.id, &s.object)) {
        for e in rt.events.between(now - crate::clock::Duration::days(30), now) {
            let Some(t) = &e.thumb else { continue };
            for b in e.boxes.iter().filter(|b| crate::ai::canon(&b.label) == s.object) {
                out.push(InAlert {
                    picture: rt.events.dir().join(t),
                    at: [b.x, b.y, b.w, b.h],
                    camera: e.camera.clone(),
                    event: e.id.clone(),
                    when: e.thumb_at.unwrap_or(e.start),
                });
            }
        }
    }
    out.sort_by_key(|a| std::cmp::Reverse(a.when));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_needs_three_sure_looks_that_agree() {
        let v = |l: &[(&str, f32)]| verdict(&l.iter().map(|(n, s)| (n.to_string(), *s)).collect::<Vec<_>>());
        assert_eq!(v(&[("Rex", 0.9), ("Rex", 0.9)]), None);
        let (n, s) = v(&[("Rex", 0.9), ("Rex", 0.8), ("Rex", 1.0)]).unwrap();
        assert!(n == "Rex" && (s - 0.9).abs() < 1e-5);
        assert_eq!(v(&[("Rex", 0.9), (OTHER, 0.9), ("Rex", 0.9), (OTHER, 0.9)]), None, "half and half");
        assert_eq!(v(&[("Rex", 0.9), (OTHER, 0.9), ("Rex", 0.9)]).unwrap().0, "Rex", "two in three");
    }

    #[test]
    fn in_doubt_it_is_told() {
        let (new, old) = (Duration::from_secs(1), Duration::from_secs(20));
        let s = |n: u32, q: Option<bool>, age| (n, q, age);
        assert_eq!(judge(&[], new), Hush::Wait);
        assert_eq!(judge(&[], old), Hush::Tell);
        assert_eq!(judge(&[s(1, Some(true), old), s(1, Some(false), old)], old), Hush::Quiet);
        assert_eq!(judge(&[s(1, Some(true), old), s(2, Some(false), new)], new), Hush::Tell, "a real person beside the flag");
        assert_eq!(judge(&[s(1, Some(true), old), s(2, None, new)], old), Hush::Wait);
        assert_eq!(judge(&[s(1, Some(true), old), s(2, None, old)], old), Hush::Tell, "never made out");
        let e =
            serde_json::from_value(serde_json::json!({"id": "e", "camera": "c", "start": crate::clock::Local::now(), "end": crate::clock::Local::now(), "labels": []})).unwrap();
        assert_eq!(hush(&e, "person", new), Hush::Tell, "nothing set to be quiet");
    }

    #[test]
    fn a_thing_is_cut_out_as_a_square_inside_the_picture() {
        let f = Frame { width: 640, height: 360, rgb: Arc::new(vec![9; 640 * 360 * 3]) };
        let c = cut(&f, [0.4, 0.2, 0.1, 0.5]).unwrap();
        assert!(c.width.abs_diff(c.height) <= 2 && c.height.abs_diff(180) <= 2, "{}x{}", c.width, c.height);
        // At the edge, and larger than the picture is high.
        let c = cut(&f, [0.9, 0.8, 0.1, 0.2]).unwrap();
        assert!(c.width.abs_diff(c.height) <= 2);
        assert!(cut(&f, [0.0, 0.0, 1.0, 1.0]).is_some());
        assert!(cut(&f, [0.5, 0.5, 0.02, 0.03]).is_none(), "too small to see anything");
    }
}
