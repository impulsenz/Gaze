//! Who is in a camera's picture now, by face: for Home Assistant, which wants to know while they are there
//! (`home.rs`: "Who is here", "Unknown person"). (`identify.rs` names the faces of an alert once the alert is over.)
//!
//! `inplate.rs` takes the full-quality pictures and finds the people in them; the faces are looked for here, as in an
//! alert. Each face seen is kept as a person for as long as anyone is there, so somebody who turns away keeps their
//! name for a while. Somebody counts as unknown only after several clear looks at their face matched nobody, as a bad
//! look at a known person matches nobody either.
//!
//! Nothing here is saved, and recording and alerts don't use it.

use crate::ai::Detection;
use crate::imgutil::Frame;
use crate::manager::Manager;
use std::time::{Duration, Instant};

/// Pictures are looked at for this long when somebody comes, or until everyone is known.
const LOOK_FOR: Duration = Duration::from_secs(20);
/// Somebody whose face wasn't seen for this long may have left, while others are still there.
const KEPT: Duration = Duration::from_secs(120);
/// Clear looks (`recog::face_quality` of at least `CLEAR`) at a face that matches nobody, before it is an unknown person.
const CLEAR_LOOKS: u32 = 3;
const CLEAR: f32 = 0.4;
/// The most people looked at in one picture (the largest).
const PEOPLE: usize = 6;

/// A face in a picture: its print, whose it is, and how good a look at it this was.
pub struct Look {
    pub print: Vec<f32>,
    pub name: Option<String>,
    pub quality: f32,
}

struct Person {
    print: Vec<f32>,
    name: Option<String>,
    clear: u32,
    last: Instant,
}

/// One camera's people.
#[derive(Default)]
pub struct Faces {
    people: Vec<Person>,
    /// How many people detection saw at the last picture, and since when it is that many.
    count: usize,
    since: Option<Instant>,
    looked: Option<Instant>,
}

impl Faces {
    /// Is another picture due? `count`: people detection sees now.
    pub fn due(&self, now: Instant, count: usize, motion: bool) -> bool {
        let every = match () {
            _ if count != self.count || self.looking(now) => 0,
            _ if motion => 5,
            _ => 60,
        };
        self.looked.is_none_or(|t| now.duration_since(t) >= Duration::from_secs(every))
    }

    /// Is the next picture to be looked at too?
    pub fn looking(&self, now: Instant) -> bool {
        self.count > self.names().len() && self.since.is_some_and(|t| now.duration_since(t) < LOOK_FOR)
    }

    /// The faces of one picture, with `count` people there.
    pub fn saw(&mut self, now: Instant, count: usize, looks: Vec<Look>) {
        self.looked = Some(now);
        if count != self.count {
            // (Fewer: whoever is left was looked at already.)
            if count > self.count {
                self.since = Some(now);
            }
            self.count = count;
        }
        for l in looks {
            let like = |p: &Person| crate::known::cosine(&p.print, &l.print);
            let same =
                self.people.iter_mut().filter(|p| (p.name.is_some() && p.name == l.name) || like(p) >= crate::identify::SAME_PERSON).max_by(|a, b| like(a).total_cmp(&like(b)));
            let clear = u32::from(l.quality >= CLEAR);
            match same {
                Some(p) => {
                    (p.last, p.clear) = (now, p.clear + clear);
                    if l.name.is_some() {
                        p.name = l.name;
                    }
                }
                None => self.people.push(Person { print: l.print, name: l.name, clear, last: now }),
            }
        }
        self.people.retain(|p| now.duration_since(p.last) < KEPT);
    }

    /// Nobody is there any more.
    pub fn gone(&mut self) {
        if self.looked.is_some() {
            *self = Self::default();
        }
    }

    /// No picture could be looked at: not again at once.
    pub fn failed(&mut self, now: Instant, count: usize) {
        (self.looked, self.count, self.since) = (Some(now), count, None);
    }

    /// The known people there, each once.
    pub fn names(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for n in self.people.iter().filter_map(|p| p.name.as_ref()) {
            if !out.contains(n) {
                out.push(n.clone());
            }
        }
        out
    }

    /// Is somebody there whose face is nobody's GAZE knows? (Not while everyone there is known by name: then it was
    /// another look at one of them.)
    pub fn unknown(&self) -> bool {
        self.count > self.names().len() && self.people.iter().any(|p| p.name.is_none() && p.clear >= CLEAR_LOOKS)
    }

    /// Who is there, in words.
    pub fn who(&self, count: usize) -> String {
        let mut who = self.names();
        if self.unknown() {
            who.push("Unknown person".into());
        }
        match () {
            _ if count == 0 => "Nobody".into(),
            _ if who.is_empty() => "Someone".into(),
            _ => who.join(", "),
        }
    }
}

/// Are faces read on this camera at all (Settings → People & vehicles, and the AI looks for people)?
pub fn reads(cfg: &crate::config::Config, cam: &crate::config::CameraConfig) -> bool {
    cfg.ai.faces && cam.detect.ai && cam.detect.objects.iter().any(|o| o == "person")
}

/// The faces of the people among what a picture shows.
pub async fn look(mgr: &Manager, all: &[Detection], f: &Frame) -> anyhow::Result<Vec<Look>> {
    let (fw, fh) = (f.width as f32, f.height as f32);
    let mut people: Vec<&Detection> = all.iter().filter(|d| d.label == "person").collect();
    people.sort_by(|a, b| (b.w * b.h).total_cmp(&(a.w * a.h)));
    let mut out = Vec::new();
    for p in people.into_iter().take(PEOPLE) {
        let c = crate::identify::head(f, p.x * fw, p.y * fh, p.w * fw, p.h * fh);
        for face in mgr.recog.faces(&c).await?.into_iter().filter(crate::identify::usable) {
            let print = mgr.recog.faceprint(&c, &face).await?;
            let name = mgr.known.match_face(&print).map(|(n, _)| n);
            out.push(Look { print, name, quality: crate::recog::face_quality(&face) });
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A look at the face numbered `who`.
    fn look(who: usize, name: Option<&str>, quality: f32) -> Look {
        let mut print = vec![0.0; 8];
        print[who] = 1.0;
        Look { print, name: name.map(String::from), quality }
    }

    #[test]
    fn someone_known_is_named_and_a_stranger_only_after_clear_looks() {
        let (mut f, t) = (Faces::default(), Instant::now());
        assert_eq!(f.who(0), "Nobody");
        assert!(f.due(t, 1, false));
        f.saw(t, 1, vec![]);
        assert_eq!((f.who(1).as_str(), f.looking(t)), ("Someone", true));
        // A bad look, however often, says nothing.
        for _ in 0..10 {
            f.saw(t, 1, vec![look(0, None, 0.2)]);
        }
        assert!(!f.unknown());
        f.saw(t, 1, vec![look(0, Some("Anna"), 0.8)]);
        assert_eq!((f.who(1).as_str(), f.looking(t)), ("Anna", false), "everyone is known: no more pictures");
        // Another look at Anna that matched nobody isn't a stranger; with a second person there it is one.
        for _ in 0..3 {
            f.saw(t, 1, vec![look(1, None, 0.8)]);
        }
        assert!(!f.unknown());
        f.saw(t, 2, vec![look(1, None, 0.8)]);
        assert_eq!((f.who(2).as_str(), f.looking(t)), ("Anna, Unknown person", true));
        f.gone();
        assert_eq!((f.who(0).as_str(), f.unknown()), ("Nobody", false));
    }

    #[test]
    fn looking_ends_and_begins_again_when_another_comes() {
        let (mut f, t) = (Faces::default(), Instant::now());
        f.saw(t, 1, vec![]);
        let later = t + LOOK_FOR;
        f.saw(later, 1, vec![]);
        assert!(!f.looking(later) && !f.due(later + Duration::from_secs(1), 1, true) && f.due(later + Duration::from_secs(5), 1, true));
        assert!(f.due(later + Duration::from_secs(1), 2, false));
        f.saw(later, 2, vec![]);
        assert!(f.looking(later));
        // Left while the other stayed.
        f.saw(later, 2, vec![look(0, Some("Anna"), 0.8)]);
        f.saw(later + KEPT, 1, vec![]);
        assert!(f.names().is_empty());
    }
}
