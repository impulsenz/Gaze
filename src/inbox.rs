//! Settings → People & vehicles → "New faces & plates": faces nobody has
//! been named for and number plates of no known vehicle, from recent
//! alerts. The same person seen in many alerts is one entry, shown by the
//! best look at their face (`FaceSeen::quality`); assigning it names every
//! alert they're in and teaches GAZE their face. Each entry lists its alerts
//! (newest first), so the page can open them.

use crate::clock::{DateTime, Local};
use crate::events::Event;
use crate::known::{cosine, unpack};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Faceprints this similar are taken to be the same person.
const SAME: f32 = 0.5;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FaceRef {
    pub camera: String,
    pub event: String,
    pub face: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct FaceGroup {
    /// Picture of the face (media URL): the best look at it among the
    /// alerts listed (the newest of equally good ones).
    pub picture: String,
    /// Which of `members` the picture is from.
    pub best: usize,
    pub count: usize,
    pub last: DateTime<Local>,
    /// The alerts it is in, newest first (at most 200).
    pub members: Vec<FaceRef>,
    #[serde(skip)]
    print: Vec<f32>,
    #[serde(skip)]
    quality: f32,
}

/// An alert, by camera and id.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct AlertRef {
    pub camera: String,
    pub event: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlateGroup {
    pub plate: String,
    pub count: usize,
    pub last: DateTime<Local>,
    /// The newest alert with it (picture).
    pub camera: String,
    pub event: String,
    pub picture: Option<String>,
    /// The alerts it was read in, newest first (at most 200).
    pub alerts: Vec<AlertRef>,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Dismissed {
    #[serde(default)]
    pub faces: Vec<String>,
    #[serde(default)]
    pub plates: Vec<String>,
}

fn file(data_dir: &Path) -> PathBuf {
    data_dir.join("known-dismissed.json")
}

pub fn dismissed(data_dir: &Path) -> Dismissed {
    crate::sync::read_json(&file(data_dir)).unwrap_or_default()
}

pub fn save_dismissed(data_dir: &Path, d: &Dismissed) -> anyhow::Result<()> {
    crate::sync::write_atomic(&file(data_dir), &serde_json::to_vec_pretty(d)?)?;
    Ok(())
}

/// Group the unnamed faces of these alerts (newest first) by person.
pub fn group_faces(events: &[Event], dismissed: &Dismissed) -> Vec<FaceGroup> {
    let gone: Vec<Vec<f32>> = dismissed.faces.iter().map(|p| unpack(p)).collect();
    let mut evs: Vec<&Event> = events.iter().collect();
    evs.sort_by_key(|x| std::cmp::Reverse(x.start));
    let mut groups: Vec<FaceGroup> = Vec::new();
    for e in evs {
        for (i, f) in e.faces.iter().enumerate() {
            if f.name.is_some() {
                continue;
            }
            let p = unpack(&f.print);
            if gone.iter().any(|g| cosine(g, &p) >= SAME) {
                continue;
            }
            let r = FaceRef { camera: e.camera.clone(), event: e.id.clone(), face: i };
            let picture = format!("media/{}/events/{}", e.camera, f.file);
            match groups.iter_mut().find(|g| cosine(&g.print, &p) >= SAME) {
                Some(g) => {
                    g.count += 1;
                    if g.members.len() < 200 {
                        if f.quality > g.quality {
                            (g.picture, g.best, g.quality) = (picture, g.members.len(), f.quality);
                        }
                        g.members.push(r);
                    }
                }
                None => groups.push(FaceGroup { picture, best: 0, count: 1, last: e.start, members: vec![r], print: p, quality: f.quality }),
            }
        }
    }
    groups.truncate(60);
    groups
}

/// Number plates read in these alerts that belong to no known vehicle.
pub fn group_plates(events: &[Event], dismissed: &Dismissed, known: impl Fn(&str) -> bool) -> Vec<PlateGroup> {
    let mut evs: Vec<&Event> = events.iter().collect();
    evs.sort_by_key(|x| std::cmp::Reverse(x.start));
    let mut groups: Vec<PlateGroup> = Vec::new();
    for e in evs {
        for p in &e.plates {
            if known(p) || dismissed.plates.iter().any(|d| crate::recog::plate_matches(d, p)) {
                continue;
            }
            let at = AlertRef { camera: e.camera.clone(), event: e.id.clone() };
            match groups.iter_mut().find(|g| crate::recog::plate_matches(&g.plate, p)) {
                Some(g) => {
                    g.count += 1;
                    // (Once per alert, however often it was read in it.)
                    if g.alerts.len() < 200 && !g.alerts.contains(&at) {
                        g.alerts.push(at);
                    }
                }
                None => groups.push(PlateGroup {
                    plate: p.clone(),
                    count: 1,
                    last: e.start,
                    camera: e.camera.clone(),
                    event: e.id.clone(),
                    picture: e.thumb.as_ref().map(|t| format!("media/{}/events/{t}", e.camera)),
                    alerts: vec![at],
                }),
            }
        }
    }
    groups.truncate(60);
    groups
}

/// The faceprint of a face in an alert (for dismissing).
pub fn print_of(e: &Event, face: usize) -> Option<String> {
    e.faces.get(face).map(|f| f.print.clone())
}

/// Mark a whole group as this person: returns the prints to learn (a few,
/// spread over the group).
pub fn learn_set(prints: &[Vec<f32>]) -> Vec<Vec<f32>> {
    match prints.len() {
        0 => vec![],
        1..=3 => prints.to_vec(),
        n => vec![prints[0].clone(), prints[n / 2].clone(), prints[n - 1].clone()],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::FaceSeen;
    use crate::known::pack;

    fn ev(id: &str, mins: i64, faces: Vec<(&[f32], Option<&str>)>, plates: &[&str]) -> Event {
        let mut e: Event = serde_json::from_value(serde_json::json!({
            "id": id, "camera": "front", "start": Local::now() - crate::clock::Duration::minutes(mins),
            "end": Local::now(), "labels": [], "motion": true
        }))
        .unwrap();
        e.faces = faces
            .into_iter()
            .enumerate()
            .map(|(i, (p, n))| FaceSeen { file: format!("{id}-{i}.jpg"), print: pack(p), name: n.map(String::from), confirmed: false, ignored: false, quality: 0.0 })
            .collect();
        e.plates = plates.iter().map(|s| s.to_string()).collect();
        e
    }

    #[test]
    fn groups_people_and_plates() {
        let a: Vec<f32> = crate::recog::normalize((0..128).map(|i| (i as f32 * 0.37).sin()).collect());
        let a2: Vec<f32> = crate::recog::normalize(a.iter().enumerate().map(|(i, x)| x + 0.02 * (i as f32).cos()).collect());
        let b: Vec<f32> = crate::recog::normalize((0..128).map(|i| (i as f32 * 1.91).cos()).collect());
        let events =
            vec![ev("e1", 30, vec![(&a, None), (&b, None)], &["ABC123"]), ev("e2", 10, vec![(&a2, None)], &["A8C123", "XYZ9"]), ev("e3", 5, vec![(&b, Some("Mum"))], &["MUM1"])];
        let d = Dismissed::default();
        let g = group_faces(&events, &d);
        assert_eq!(g.len(), 2, "two unknown people");
        assert_eq!(g[0].count, 2, "the same person in two alerts");
        assert_eq!(g[0].members[0].event, "e2", "newest first");
        assert_eq!((g[0].best, g[0].picture.as_str()), (0, "media/front/events/e2-0.jpg"), "equally good looks: the newest");
        let p = group_plates(&events, &d, |p| p == "MUM1");
        assert_eq!(p.iter().map(|x| (x.plate.as_str(), x.count)).collect::<Vec<_>>(), [("A8C123", 2), ("XYZ9", 1)]);
        assert_eq!(p[0].alerts.iter().map(|a| a.event.as_str()).collect::<Vec<_>>(), ["e2", "e1"], "its alerts, newest first");
        // The better look at the face is the one shown, wherever it is in the list.
        let mut better = events.clone();
        better[0].faces[0].quality = 0.8;
        better[1].faces[0].quality = 0.3;
        let g = group_faces(&better, &d);
        assert_eq!((g[0].best, g[0].picture.as_str(), g[0].members[g[0].best].event.as_str()), (1, "media/front/events/e1-0.jpg", "e1"));
        let d = Dismissed { faces: vec![pack(&b)], plates: vec!["XYZ9".into()] };
        assert_eq!(group_faces(&events, &d).len(), 1);
        assert_eq!(group_plates(&events, &d, |_| false).len(), 2);
    }
}
