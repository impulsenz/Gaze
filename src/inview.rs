//! What is in a camera's picture now, moving or not: a parked car, someone
//! standing still. For the Home Assistant sensors (`mqtt.rs`), which say
//! whether a person, a vehicle … is there; alerts are about something
//! happening and don't use this.
//!
//! Every AI look counts. With nothing moving the detector also takes a quiet
//! look now and then (`due`), only while MQTT is on. Something counts as
//! there from the alerts' own confidence, stays from a lower one, and is gone
//! after `MISSES` looks without it over at least `GONE_AFTER`. How many there
//! are goes up at once and down the same way.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

const MISSES: u32 = 3;
const GONE_AFTER: Duration = Duration::from_secs(10);
/// Enough for something already there to stay.
const STAYS: f32 = 0.3;
/// No look for this long (the AI or the camera is down): nothing is known.
const STALE: Duration = Duration::from_secs(300);

struct Seen {
    count: usize,
    /// When `count` of them were last seen, the looks with fewer since, and the most in those.
    last: Instant,
    missed: u32,
    most: usize,
}

impl Seen {
    fn new(now: Instant, count: usize) -> Self {
        Seen { count, last: now, missed: 0, most: 0 }
    }
}

#[derive(Default)]
pub struct InView {
    there: BTreeMap<String, Seen>,
    looked: Option<Instant>,
}

impl InView {
    /// One look's results: (kind, confidence) of each thing that counts for this camera. `sure`: how sure the AI must be of a kind.
    pub fn look(&mut self, now: Instant, found: &[(&str, f32)], sure: impl Fn(&str) -> f32) {
        self.looked = Some(now);
        let count = |label: &str, from: f32| found.iter().filter(|(l, c)| *l == label && *c >= from).count();
        for (label, s) in &mut self.there {
            let need = sure(label);
            let (certain, any) = (count(label, need), count(label, STAYS.min(need)));
            if any >= s.count {
                *s = Seen::new(now, certain.max(s.count));
                continue;
            }
            (s.missed, s.most) = (s.missed + 1, s.most.max(any));
            if s.missed >= MISSES && now.duration_since(s.last) >= GONE_AFTER {
                *s = Seen::new(now, s.most);
            }
        }
        self.there.retain(|_, s| s.count > 0);
        for (label, _) in found.iter().filter(|(l, c)| *c >= sure(l)) {
            self.there.entry(label.to_string()).or_insert_with(|| Seen::new(now, count(label, sure(label))));
        }
    }

    /// The kinds that are there, and how many of each.
    pub fn there(&self, now: Instant) -> BTreeMap<String, usize> {
        if self.looked.is_none_or(|t| now.duration_since(t) > STALE) {
            return BTreeMap::new();
        }
        self.there.iter().map(|(l, s)| (l.clone(), s.count)).collect()
    }

    /// How long after the last look a quiet one is due, with nothing moving.
    /// `still`: the kinds that usually stay for long (parked vehicles).
    pub fn due(&self, still: &[String]) -> Duration {
        Duration::from_secs(match () {
            _ if self.looked.is_none() => 0,
            _ if self.there.values().any(|s| s.missed > 0) => 5,
            _ if self.there.keys().any(|l| !still.contains(l)) => 10,
            _ if !self.there.is_empty() => 30,
            _ => 60,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn there(v: &InView, now: Instant) -> Vec<(String, usize)> {
        v.there(now).into_iter().collect()
    }
    fn is(label: &str, n: usize) -> (String, usize) {
        (label.into(), n)
    }

    #[test]
    fn a_parked_car_stays_until_it_leaves() {
        let (mut v, t) = (InView::default(), Instant::now());
        let at = |s: u64| t + Duration::from_secs(s);
        let still = ["vehicle".to_string()];
        assert_eq!(v.due(&still), Duration::ZERO, "a first look finds what is already there");
        v.look(at(0), &[("vehicle", 0.8)], |_| 0.5);
        assert_eq!(there(&v, at(1)), [is("vehicle", 1)]);
        assert_eq!(v.due(&still), Duration::from_secs(30));
        // Less sure now and then, or missed once: still there.
        v.look(at(30), &[("vehicle", 0.35)], |_| 0.5);
        v.look(at(60), &[], |_| 0.5);
        assert_eq!((there(&v, at(61)), v.due(&still)), (vec![is("vehicle", 1)], Duration::from_secs(5)));
        v.look(at(65), &[("vehicle", 0.7)], |_| 0.5);
        // It drives off: many quick looks don't end it at once, ten seconds do.
        for i in 66..70 {
            v.look(at(i), &[], |_| 0.5);
        }
        assert_eq!(there(&v, at(70)), [is("vehicle", 1)]);
        v.look(at(76), &[], |_| 0.5);
        assert!(v.there(at(76)).is_empty());
        assert_eq!(v.due(&still), Duration::from_secs(60));
    }

    #[test]
    fn a_person_standing_still_is_there_and_weak_sightings_are_not() {
        let (mut v, t) = (InView::default(), Instant::now());
        v.look(t, &[("person", 0.4)], |_| 0.5);
        assert!(v.there(t).is_empty(), "below the camera's confidence");
        v.look(t, &[("person", 0.6), ("vehicle", 0.9)], |_| 0.5);
        assert_eq!(there(&v, t), [is("person", 1), is("vehicle", 1)]);
        assert_eq!(v.due(&["vehicle".into()]), Duration::from_secs(10));
        // Nobody has looked for a long time: not known, so not claimed.
        assert!(v.there(t + Duration::from_secs(301)).is_empty());
    }

    #[test]
    fn how_many_goes_up_at_once_and_down_after_a_while() {
        let (mut v, t) = (InView::default(), Instant::now());
        let at = |s: u64| t + Duration::from_secs(s);
        let (p, weak) = (("person", 0.8), ("person", 0.35));
        v.look(at(0), &[p, weak], |_| 0.5);
        assert_eq!(there(&v, at(0)), [is("person", 1)], "one that is not sure isn't counted");
        v.look(at(1), &[p, p, p], |_| 0.5);
        assert_eq!(there(&v, at(1)), [is("person", 3)]);
        // One is hidden behind another for a moment, or less sure.
        v.look(at(2), &[p, p], |_| 0.5);
        v.look(at(3), &[p, p, weak], |_| 0.5);
        assert_eq!(there(&v, at(3)), [is("person", 3)]);
        // One has left; then all.
        for i in [5, 9, 13] {
            v.look(at(i), &[p, p], |_| 0.5);
        }
        assert_eq!(there(&v, at(13)), [is("person", 2)]);
        for i in [15, 19, 23] {
            v.look(at(i), &[], |_| 0.5);
        }
        assert!(v.there(at(23)).is_empty());
    }
}
