//! The parcel watch: is there a parcel on the package spot, and when was one
//! left or taken?
//!
//! It runs on its own, beside the alerts, on every analysed frame:
//!
//! * **The empty spot.** While nothing is on or near the spot, GAZE keeps a
//!   picture of how it looks (`base`), refreshed every few seconds so slow
//!   light changes follow along.
//! * **A visit.** Something moving reaches the spot, or the AI sees a person
//!   or animal there. Nothing is decided while it lasts.
//! * **Settling.** Once the spot has been quiet and unchanged for the set
//!   time (Settings → Parcels: "Delivered after" / "Picked up after"), it is
//!   compared with how it looked before the visit.
//! * **Deciding.** A lasting change is checked by the picture model ("a
//!   parcel?" before and after); a person who reached the spot makes a
//!   lukewarm answer count. A parcel left is remembered (`present`, kept in
//!   the camera's folder over restarts), so the next visit is about whether
//!   it was taken: the spot back to its empty look, or the model no longer
//!   seeing a parcel.
//!
//! A change with no visit seen (the spot is in an area motion ignores) counts
//! only when the model is sure; otherwise it's light and becomes the new
//! empty look. Pure logic, tested below; `detect.rs` feeds it.

use crate::detect::ParcelWhy;
use crate::imgutil::Frame;
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// How different the spot must look to count as something left or taken (0..1 of it).
pub const CHANGE: f32 = 0.12;
/// Two looks this alike are the same: the change stayed.
const SAME: f32 = 0.08;
/// A taught empty picture this alike means empty.
pub const EMPTY_ALIKE: f32 = 0.12;
/// The picture model's chance at or above which it sees a parcel.
pub const AI_YES: f32 = 0.5;
/// How often the empty look follows the light while all is calm.
const REFRESH: Duration = Duration::from_secs(5);
/// A change nobody was seen making must stay at least this long.
const DRIFT_HOLD: Duration = Duration::from_secs(120);

/// The picture model's chances (before, after) say a parcel arrived: sure
/// enough on its own, or a clear jump (a small or plain box scores low, but
/// far above the bare spot).
pub fn ai_yes(before: f32, after: f32) -> bool {
    after >= AI_YES || (after >= before * 1.5 && after - before >= 0.06)
}

/// …say there is plainly no parcel after: low, and no higher than before.
pub fn ai_no(before: f32, after: f32) -> bool {
    after < 0.2 && after - before < 0.04
}

/// Asks the picture model how likely a parcel is (before, after); None when it can't look.
pub type Judge<'a> = dyn FnMut(&Frame, &Frame) -> Option<(f32, f32)> + 'a;

/// A look at the spot: its signature (for comparing) and its picture (for the model and the alert).
#[derive(Clone)]
pub struct Look {
    pub sig: Vec<f32>,
    pub pic: Frame,
}

/// A parcel on the spot.
#[derive(Clone, Serialize, Deserialize)]
pub struct Present {
    /// How the spot looks with it.
    pub sig: Vec<f32>,
    /// How it looked empty, before it came.
    pub empty: Vec<f32>,
    pub since: DateTime<Local>,
    /// The picture model's chance when it came.
    pub chance: Option<f32>,
}

struct Visit {
    at: DateTime<Local>,
    since: Instant,
    last: Instant,
    event: Option<String>,
    person: bool,
    seen: Vec<String>,
}

/// The spot quiet since `since`, looking like `sig` (`first`: when it first went quiet).
struct Settle {
    since: Instant,
    first: Instant,
    sig: Vec<f32>,
}

/// What the frame shows near the spot.
pub struct Seen<'a> {
    /// Something moving reaches the spot, or the AI sees a person or animal on it.
    pub busy: bool,
    /// A person reached the spot.
    pub person: bool,
    /// What the alert going on has seen ("person", "vehicle"…).
    pub labels: &'a [String],
    /// The alert going on, if any.
    pub event: Option<&'a str>,
}

/// A decision.
pub struct Verdict {
    pub text: String,
    /// A parcel on the spot after it: yes, no, or unknown.
    pub parcel: Option<bool>,
    /// The alert of the visit.
    pub event: Option<String>,
    /// The spot before and after (for the alert), when it changed.
    pub pictures: Option<(Frame, Frame)>,
    pub why: ParcelWhy,
}

pub struct Spot {
    base: Option<(Look, Instant)>,
    present: Option<Present>,
    visit: Option<Visit>,
    settle: Option<Settle>,
    /// A change with no visit, waiting to see it stays.
    drift: Option<Settle>,
    file: Option<PathBuf>,
}

impl Spot {
    /// A watch remembering its parcel in `file` (None: not kept).
    pub fn open(file: Option<PathBuf>) -> Self {
        let present = file.as_ref().and_then(|f| std::fs::read(f).ok()).and_then(|b| serde_json::from_slice::<Option<Present>>(&b).ok()).flatten();
        Spot { base: None, present, visit: None, settle: None, drift: None, file }
    }

    fn save(&self) {
        if let Some(f) = &self.file
            && let Ok(j) = serde_json::to_vec(&self.present)
        {
            let tmp = f.with_extension("tmp");
            if std::fs::write(&tmp, j).is_ok() {
                let _ = std::fs::rename(tmp, f);
            }
        }
    }

    /// The spot is empty now (a picture of it empty was taught): forget the parcel and the empty look.
    pub fn reset(&mut self) {
        self.present = None;
        self.base = None;
        self.drift = None;
        self.save();
    }

    /// Since when a parcel is on the spot.
    pub fn present_since(&self) -> Option<DateTime<Local>> {
        self.present.as_ref().map(|p| p.since)
    }

    /// A visit going on (not yet quiet).
    pub fn visiting(&self) -> bool {
        self.visit.is_some() && self.settle.is_none()
    }

    /// When the spot, quiet after a visit, will be checked.
    pub fn deciding_at(&self, hold_left: Duration, hold_taken: Duration) -> Option<DateTime<Local>> {
        let s = self.settle.as_ref()?;
        let hold = if self.present.is_some() { hold_taken } else { hold_left };
        let left = hold.saturating_sub(s.since.elapsed());
        Some(Local::now() + chrono::Duration::from_std(left).unwrap_or_default())
    }

    /// One analysed frame. `look` is made only when needed; `judge` asks the
    /// picture model (before, after) and is None when it can't look.
    #[allow(clippy::too_many_arguments)]
    pub fn step(
        &mut self,
        now: Instant,
        look: impl FnOnce() -> Look,
        seen: Seen,
        hold_left: Duration,
        hold_taken: Duration,
        empties: &[Vec<f32>],
        judge: &mut Judge,
    ) -> Option<Verdict> {
        if seen.busy {
            let v = self.visit.get_or_insert_with(|| Visit { at: Local::now(), since: now, last: now, event: None, person: false, seen: Vec::new() });
            v.last = now;
            v.person |= seen.person;
            if v.event.is_none() {
                v.event = seen.event.map(str::to_string);
            }
            for l in seen.labels {
                if !v.seen.contains(l) {
                    v.seen.push(l.clone());
                }
            }
            self.settle = None;
            self.drift = None;
            return None;
        }
        let look = look();
        let Some((base, refreshed)) = &self.base else {
            self.base = Some((look, now));
            return None;
        };
        let hold = if self.present.is_some() { hold_taken } else { hold_left };
        if self.visit.is_some() {
            // Quiet after a visit: wait until it has stayed the same for the hold.
            match &mut self.settle {
                Some(s) if crate::zones::area_change(&s.sig, &look.sig) <= SAME => {}
                Some(s) => {
                    s.since = now;
                    s.sig = look.sig.clone();
                }
                None => self.settle = Some(Settle { since: now, first: now, sig: look.sig.clone() }),
            }
            let s = self.settle.as_ref().unwrap();
            if now.duration_since(s.since) >= hold {
                return Some(self.decide(look, empties, judge));
            }
            // Kept changing (rain, a flapping cover): give up on this visit;
            // a lasting change is still caught as one nobody was seen making.
            if now.duration_since(s.first) >= hold * 3 + Duration::from_secs(60) {
                let v = self.visit.take().unwrap();
                self.settle = None;
                let why = ParcelWhy {
                    zone: "the package spot".into(),
                    seen: v.seen,
                    visit_secs: (Local::now() - v.at).num_seconds(),
                    limit: CHANGE,
                    stayed: Some(false),
                    ..Default::default()
                };
                return Some(Verdict { text: "The spot kept changing after the visit — not decided".into(), parcel: None, event: v.event, pictures: None, why });
            }
            return None;
        }
        // No visit: follow the light while the spot looks as it did.
        let reference = self.present.as_ref().map(|p| p.sig.clone()).unwrap_or_else(|| base.sig.clone());
        if crate::zones::area_change(&reference, &look.sig) <= CHANGE {
            self.drift = None;
            if now.duration_since(*refreshed) >= REFRESH {
                match &mut self.present {
                    Some(p) => p.sig = look.sig.clone(),
                    None => self.base = Some((look, now)),
                }
            }
            return None;
        }
        match &mut self.drift {
            Some(s) if crate::zones::area_change(&s.sig, &look.sig) <= SAME => {}
            Some(s) => {
                s.since = now;
                s.sig = look.sig.clone();
            }
            None => self.drift = Some(Settle { since: now, first: now, sig: look.sig.clone() }),
        }
        if now.duration_since(self.drift.as_ref().unwrap().since) < hold.max(DRIFT_HOLD) {
            return None;
        }
        self.drift = None;
        self.unseen_change(look, now, empties, judge)
    }

    fn looks_empty(empties: &[Vec<f32>], sig: &[f32]) -> bool {
        empties.iter().any(|e| crate::zones::area_change(e, sig) < EMPTY_ALIKE)
    }

    /// After a visit, quiet for the hold: what changed?
    fn decide(&mut self, look: Look, empties: &[Vec<f32>], judge: &mut Judge) -> Verdict {
        let v = self.visit.take().unwrap();
        self.settle = None;
        let (base, _) = self.base.clone().unwrap();
        let taught = !empties.is_empty();
        let mut why = ParcelWhy {
            zone: "the package spot".into(),
            seen: v.seen.clone(),
            visit_secs: v.last.duration_since(v.since).as_secs() as i64,
            limit: CHANGE,
            stayed: Some(true),
            taught: empties.len(),
            empty_after: taught.then(|| Self::looks_empty(empties, &look.sig)),
            ..Default::default()
        };
        let verdict =
            |text: &str, parcel: Option<bool>, pictures: Option<(Frame, Frame)>, why: ParcelWhy| Verdict { text: text.into(), parcel, event: v.event.clone(), pictures, why };
        let now = Instant::now();
        match self.present.clone() {
            None => {
                let change = crate::zones::area_change(&base.sig, &look.sig);
                why.change = Some(change);
                why.empty_before = taught.then(|| Self::looks_empty(empties, &base.sig));
                if change <= CHANGE {
                    self.base = Some((look, now));
                    return verdict(&format!("Visited, the spot unchanged ({:.0}% different)", change * 100.0), None, None, why);
                }
                if why.empty_after == Some(true) {
                    self.base = Some((look, now));
                    return verdict("The spot changed but looks empty, like the pictures of it empty — no parcel", None, None, why);
                }
                let ai = judge(&base.pic, &look.pic);
                why.ai_before = ai.map(|x| x.0);
                why.ai_after = ai.map(|x| x.1);
                let parcel = match ai {
                    None => true,
                    Some((b, a)) => ai_yes(b, a) || (v.person && !ai_no(b, a)),
                };
                if !parcel {
                    self.base = Some((look, now));
                    return verdict("The spot changed, but the AI saw no parcel — light, shadows or something moved; not counted", None, None, why);
                }
                self.present = Some(Present { sig: look.sig.clone(), empty: base.sig.clone(), since: Local::now(), chance: why.ai_after });
                self.save();
                let text = if v.person { "Parcel left in the package spot (delivery)" } else { "Parcel left in the package spot" };
                verdict(text, Some(true), Some((base.pic, look.pic)), why)
            }
            Some(p) => {
                let change = crate::zones::area_change(&p.sig, &look.sig);
                why.change = Some(change);
                if change <= CHANGE {
                    return verdict("Visited, the parcel is still on the spot", Some(true), None, why);
                }
                let like_before = crate::zones::area_change(&p.empty, &look.sig) <= CHANGE;
                let ai = judge(&base.pic, &look.pic);
                why.ai_before = p.chance;
                why.ai_after = ai.map(|x| x.1);
                let gone_by_ai = ai.is_some_and(|(_, a)| a < 0.2 || (a < AI_YES && p.chance.is_some_and(|c| c - a >= 0.08)));
                if like_before || why.empty_after == Some(true) || gone_by_ai {
                    self.present = None;
                    self.base = Some((look.clone(), now));
                    self.save();
                    return verdict("Parcel taken from the package spot", Some(false), Some((base.pic, look.pic)), why);
                }
                // Still a parcel there, looking different: another one, or moved.
                let more = ai.is_some_and(|(_, a)| a >= AI_YES || p.chance.is_none_or(|c| a > c + 0.06));
                self.present = Some(Present { sig: look.sig.clone(), chance: ai.map(|x| x.1).or(p.chance), ..p });
                self.save();
                if ai.is_none() {
                    return verdict("Parcel left or taken in the package spot (it changed; the picture model isn't there to tell)", None, Some((base.pic, look.pic)), why);
                }
                if more {
                    return verdict("Parcel left in the package spot (another one)", Some(true), Some((base.pic, look.pic)), why);
                }
                verdict("The spot changed; a parcel is still there", Some(true), None, why)
            }
        }
    }

    /// A change nobody was seen making, stayed a while: counted only when sure.
    fn unseen_change(&mut self, look: Look, now: Instant, empties: &[Vec<f32>], judge: &mut Judge) -> Option<Verdict> {
        let (base, _) = self.base.clone()?;
        let why = |change: f32, ai: Option<(f32, f32)>| ParcelWhy {
            zone: "the package spot".into(),
            limit: CHANGE,
            change: Some(change),
            stayed: Some(true),
            taught: empties.len(),
            ai_before: ai.map(|x| x.0),
            ai_after: ai.map(|x| x.1),
            ..Default::default()
        };
        match self.present.clone() {
            None => {
                let change = crate::zones::area_change(&base.sig, &look.sig);
                let ai = if Self::looks_empty(empties, &look.sig) { None } else { judge(&base.pic, &look.pic) };
                if ai.is_some_and(|(b, a)| a >= AI_YES && a - b >= 0.1) {
                    self.present = Some(Present { sig: look.sig.clone(), empty: base.sig.clone(), since: Local::now(), chance: ai.map(|x| x.1) });
                    self.save();
                    return Some(Verdict {
                        text: "Parcel left in the package spot (nobody seen arriving)".into(),
                        parcel: Some(true),
                        event: None,
                        pictures: Some((base.pic, look.pic)),
                        why: why(change, ai),
                    });
                }
                self.base = Some((look, now));
                None
            }
            Some(p) => {
                let change = crate::zones::area_change(&p.sig, &look.sig);
                if crate::zones::area_change(&p.empty, &look.sig) <= CHANGE || Self::looks_empty(empties, &look.sig) {
                    self.present = None;
                    self.base = Some((look.clone(), now));
                    self.save();
                    return Some(Verdict {
                        text: "Parcel taken from the package spot (nobody seen)".into(),
                        parcel: Some(false),
                        event: None,
                        pictures: Some((base.pic, look.pic)),
                        why: why(change, None),
                    });
                }
                self.present = Some(Present { sig: look.sig, ..p });
                self.save();
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Duration = Duration::from_secs(1);
    fn look(v: u8) -> Look {
        // 100 samples: the first `v` of them bright (a parcel the size of v%).
        Look { sig: (0..100).map(|i| if i < v as usize { 200.0 } else { 60.0 }).collect(), pic: Frame { width: 1, height: 1, rgb: std::sync::Arc::new(vec![v, 0, 0]) } }
    }
    /// The model: a parcel if the picture's "size" is 20 or more.
    fn model(_: &Frame, a: &Frame) -> Option<(f32, f32)> {
        Some((0.06, if a.rgb[0] >= 20 { 0.7 } else { 0.06 }))
    }
    fn run(spot: &mut Spot, t: &mut Instant, secs: u64, v: u8, busy: bool, person: bool, judge: &mut Judge) -> Vec<Verdict> {
        let mut out = Vec::new();
        for _ in 0..secs {
            *t += S;
            if let Some(x) = spot.step(*t, || look(v), Seen { busy, person, labels: &[], event: Some("ev") }, 60 * S, 60 * S, &[], judge) {
                out.push(x);
            }
        }
        out
    }

    #[test]
    fn a_delivery_is_left_then_taken() {
        let (mut s, mut t) = (Spot::open(None), Instant::now());
        assert!(run(&mut s, &mut t, 10, 0, false, false, &mut model).is_empty());
        assert!(run(&mut s, &mut t, 8, 0, true, true, &mut model).is_empty(), "nothing while visiting");
        assert!(s.visiting());
        let v = run(&mut s, &mut t, 70, 30, false, false, &mut model);
        assert_eq!(v.len(), 1);
        assert_eq!((v[0].parcel, v[0].event.as_deref()), (Some(true), Some("ev")));
        assert!(v[0].text.starts_with("Parcel left") && v[0].pictures.is_some());
        assert!(s.present_since().is_some());
        // The next visit only looks: still there.
        run(&mut s, &mut t, 3, 30, true, true, &mut model);
        let v = run(&mut s, &mut t, 70, 30, false, false, &mut model);
        assert_eq!(v[0].text, "Visited, the parcel is still on the spot");
        // Picked up.
        run(&mut s, &mut t, 3, 30, true, true, &mut model);
        let v = run(&mut s, &mut t, 70, 0, false, false, &mut model);
        assert!(v[0].text.starts_with("Parcel taken") && v[0].parcel == Some(false));
        assert!(s.present_since().is_none());
    }

    #[test]
    fn a_person_still_on_the_spot_only_delays() {
        // The old watch gave up when the AI's last look saw the courier; now
        // the decision waits for the spot to be quiet.
        let (mut s, mut t) = (Spot::open(None), Instant::now());
        run(&mut s, &mut t, 5, 0, false, false, &mut model);
        run(&mut s, &mut t, 30, 0, true, true, &mut model);
        assert!(run(&mut s, &mut t, 30, 30, false, false, &mut model).is_empty(), "not before the hold");
        assert_eq!(run(&mut s, &mut t, 40, 30, false, false, &mut model)[0].parcel, Some(true));
    }

    #[test]
    fn shadows_after_a_visit_are_no_parcel() {
        let (mut s, mut t) = (Spot::open(None), Instant::now());
        run(&mut s, &mut t, 5, 0, false, false, &mut model);
        run(&mut s, &mut t, 5, 0, true, false, &mut model);
        // A shadow (15% of the spot darker or brighter) the model sees no parcel in.
        let v = run(&mut s, &mut t, 70, 15, false, false, &mut model);
        assert_eq!(v[0].parcel, None);
        assert!(v[0].text.contains("no parcel"));
        assert!(s.present_since().is_none());
        // An unchanged spot after a visit: nothing.
        run(&mut s, &mut t, 5, 15, true, false, &mut model);
        assert!(run(&mut s, &mut t, 70, 15, false, false, &mut model)[0].text.starts_with("Visited, the spot unchanged"));
    }

    #[test]
    fn a_person_makes_a_lukewarm_ai_answer_count() {
        let mut lukewarm = |_: &Frame, _: &Frame| Some((0.10, 0.14));
        let (mut s, mut t) = (Spot::open(None), Instant::now());
        run(&mut s, &mut t, 5, 0, false, false, &mut lukewarm);
        run(&mut s, &mut t, 5, 0, true, true, &mut lukewarm);
        assert_eq!(run(&mut s, &mut t, 70, 30, false, false, &mut lukewarm)[0].parcel, Some(true));
        // Without a person, the same answer doesn't.
        let (mut s, mut t) = (Spot::open(None), Instant::now());
        run(&mut s, &mut t, 5, 0, false, false, &mut lukewarm);
        run(&mut s, &mut t, 5, 0, true, false, &mut lukewarm);
        assert_eq!(run(&mut s, &mut t, 70, 30, false, false, &mut lukewarm)[0].parcel, None);
    }

    #[test]
    fn light_without_a_visit_follows_along_and_a_sure_parcel_still_counts() {
        let (mut s, mut t) = (Spot::open(None), Instant::now());
        run(&mut s, &mut t, 5, 0, false, false, &mut model);
        // The light changes (no visit): no decision, and the new look becomes the empty one.
        assert!(run(&mut s, &mut t, 200, 15, false, false, &mut model).is_empty());
        assert!(s.present_since().is_none());
        // A parcel appears with no visit seen (motion ignores the spot): the model is sure.
        let v = run(&mut s, &mut t, 200, 40, false, false, &mut model);
        assert_eq!(v.len(), 1);
        assert!(v[0].text.contains("nobody seen arriving"));
    }

    #[test]
    fn the_parcel_is_remembered_over_a_restart() {
        let f = std::env::temp_dir().join(format!("gaze-parcel-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&f);
        let (mut s, mut t) = (Spot::open(Some(f.clone())), Instant::now());
        run(&mut s, &mut t, 5, 0, false, false, &mut model);
        run(&mut s, &mut t, 5, 0, true, true, &mut model);
        run(&mut s, &mut t, 70, 30, false, false, &mut model);
        assert!(Spot::open(Some(f.clone())).present_since().is_some());
        s.reset();
        assert!(Spot::open(Some(f.clone())).present_since().is_none());
        let _ = std::fs::remove_file(&f);
    }
}
