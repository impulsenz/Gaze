//! Statistics (Insights → Statistics): alerts counted across every camera
//! the account may see, over the last few days — per day and kind, per
//! camera, per weekday and hour — with the known people and number plates
//! seen most and how often each learned state changed. Counted from the
//! alert log and the learned-state history each time it is asked for (no
//! store of its own); nothing here touches recording.

use std::collections::BTreeMap;

use crate::clock::{DateTime, Local, NaiveDate};
use serde::Serialize;

use crate::events::Event;
use crate::states::{Change, State};

/// The kinds of alert counted, in the order the page shows them.
pub const KINDS: [&str; 6] = ["person", "vehicle", "animal", "package", "other", "motion"];
/// The most days that can be asked for.
pub const MAX_DAYS: i64 = 90;

const VEHICLES: [&str; 6] = ["vehicle", "car", "truck", "bus", "motorcycle", "bicycle"];

/// Which kind an alert counts as: its first (best) label's group, or
/// motion when nothing was recognised (the same as the page's `evCat`).
pub fn kind_of(e: &Event) -> usize {
    let Some(l) = e.labels.first().map(|l| l.label.as_str()) else { return 5 };
    match l {
        "person" => 0,
        _ if VEHICLES.contains(&l) => 1,
        _ if crate::ai::ANIMALS.contains(&l) || crate::ai::PETS.contains(&l) => 2,
        "package" => 3,
        _ => 4,
    }
}

#[derive(Debug, Serialize)]
pub struct CameraStats {
    pub id: String,
    pub name: String,
    pub total: u32,
    /// Alerts per kind (`KINDS` order).
    pub kinds: [u32; 6],
    /// Alerts per day (`Stats::days` order).
    pub per_day: Vec<u32>,
}

#[derive(Debug, Serialize)]
pub struct Named {
    pub name: String,
    pub n: u32,
    pub last: DateTime<Local>,
}

#[derive(Debug, Serialize)]
pub struct StateStats {
    pub id: String,
    pub name: String,
    pub camera: String,
    pub changes: u32,
    /// How often it became each answer.
    pub to: BTreeMap<String, u32>,
    /// The labels in their colour order (the page's `ST_COLOURS`).
    pub labels: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct Stats {
    pub kinds: [&'static str; 6],
    /// The days counted (YYYY-MM-DD, this computer's time), oldest first.
    pub days: Vec<String>,
    pub total: u32,
    /// Alerts per kind over the whole range.
    pub by_kind: [u32; 6],
    /// Alerts per day and kind (`days` × `KINDS`).
    pub per_day: Vec<[u32; 6]>,
    /// Alerts per weekday (0 = Monday) and hour.
    pub week_hour: [[u32; 24]; 7],
    pub cameras: Vec<CameraStats>,
    /// Known people seen (alerts with their face), most first.
    pub people: Vec<Named>,
    /// Number plates read, most first.
    pub plates: Vec<Named>,
    pub states: Vec<StateStats>,
}

fn bump(list: &mut BTreeMap<String, (u32, DateTime<Local>)>, name: &str, at: DateTime<Local>) {
    let e = list.entry(name.to_string()).or_insert((0, at));
    e.0 += 1;
    e.1 = e.1.max(at);
}

fn top(list: BTreeMap<String, (u32, DateTime<Local>)>, n: usize) -> Vec<Named> {
    let mut v: Vec<Named> = list.into_iter().map(|(name, (n, last))| Named { name, n, last }).collect();
    v.sort_by(|a, b| b.n.cmp(&a.n).then(b.last.cmp(&a.last)));
    v.truncate(n);
    v
}

/// Count `cameras` (id, name, its alerts) and `states` (a state and its
/// changes) over the `days` days that end today.
pub fn count(cameras: &[(String, String, Vec<Event>)], states: &[(State, Vec<Change>)], days: i64, now: DateTime<Local>) -> Stats {
    let days = days.clamp(1, MAX_DAYS);
    let today = now.date_naive();
    let first = today - crate::clock::Duration::days(days - 1);
    let day_list: Vec<NaiveDate> = (0..days).map(|i| first + crate::clock::Duration::days(i)).collect();
    let index = |d: NaiveDate| (d - first).num_days();
    let mut s = Stats {
        kinds: KINDS,
        days: day_list.iter().map(|d| d.format("%Y-%m-%d").to_string()).collect(),
        total: 0,
        by_kind: [0; 6],
        per_day: vec![[0; 6]; days as usize],
        week_hour: [[0; 24]; 7],
        cameras: Vec::new(),
        people: Vec::new(),
        plates: Vec::new(),
        states: Vec::new(),
    };
    let (mut people, mut plates) = (BTreeMap::new(), BTreeMap::new());
    for (id, name, events) in cameras {
        let mut c = CameraStats { id: id.clone(), name: name.clone(), total: 0, kinds: [0; 6], per_day: vec![0; days as usize] };
        for e in events {
            let i = index(e.start.date_naive());
            if i < 0 || i >= days || e.start > now {
                continue;
            }
            let k = kind_of(e);
            c.total += 1;
            c.kinds[k] += 1;
            c.per_day[i as usize] += 1;
            s.per_day[i as usize][k] += 1;
            s.by_kind[k] += 1;
            s.total += 1;
            s.week_hour[e.start.weekday().num_days_from_monday() as usize][e.start.hour() as usize] += 1;
            // A person once per alert, however many faces of them it has.
            let mut named: Vec<&str> = e.faces.iter().filter_map(|f| f.name.as_deref()).filter(|n| !n.is_empty()).collect();
            named.sort_unstable();
            named.dedup();
            for n in named {
                bump(&mut people, n, e.start);
            }
            let mut read: Vec<&str> = e.plates.iter().map(|p| p.as_str()).filter(|p| !p.is_empty()).collect();
            read.sort_unstable();
            read.dedup();
            for p in read {
                bump(&mut plates, p, e.start);
            }
        }
        s.cameras.push(c);
    }
    s.people = top(people, 12);
    s.plates = top(plates, 12);
    let start = first.and_hms_opt(0, 0, 0).and_then(|t| t.and_local_timezone(Local).earliest()).unwrap_or(now);
    for (st, changes) in states {
        let mut to = BTreeMap::new();
        let mut n = 0;
        for c in changes.iter().filter(|c| c.at >= start && c.at <= now && c.from.is_some()) {
            n += 1;
            *to.entry(c.to.clone()).or_insert(0) += 1;
        }
        s.states.push(StateStats {
            id: st.id.clone(),
            name: st.name.clone(),
            camera: st.camera.clone(),
            changes: n,
            to,
            labels: st.labels.iter().map(|l| l.name.clone()).collect(),
        });
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(at: DateTime<Local>, label: Option<&str>, face: Option<&str>, plate: Option<&str>) -> Event {
        let mut v = serde_json::json!({"id": "e", "camera": "c", "start": at, "end": at, "labels": [], "motion": true});
        if let Some(l) = label {
            v["labels"] = serde_json::json!([{"label": l, "score": 0.9}]);
        }
        if let Some(f) = face {
            v["faces"] = serde_json::json!([{"file": "f.jpg", "print": "", "name": f}, {"file": "g.jpg", "print": "", "name": f}]);
        }
        if let Some(p) = plate {
            v["plates"] = serde_json::json!([p]);
        }
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn alerts_are_counted_by_day_kind_camera_and_hour() {
        let now = Local::now();
        let d = |days: i64| now - crate::clock::Duration::days(days);
        let a =
            vec![ev(d(0), Some("person"), Some("Sam"), None), ev(d(0), Some("car"), None, Some("ABC123")), ev(d(1), Some("dog"), None, None), ev(d(9), Some("person"), None, None)];
        let b = vec![ev(d(2), None, None, None), ev(d(0), Some("person"), Some("Sam"), None), ev(d(0), Some("package"), None, None)];
        let cams = vec![("a".to_string(), "Front".to_string(), a), ("b".to_string(), "Back".to_string(), b)];
        let st = State { id: "s".into(), camera: "a".into(), name: "Gate".into(), region: None, mask: String::new(), interval_secs: 10, notify: false, labels: vec![] };
        let ch = |h: i64, from: Option<&str>, to: &str| Change { at: now - crate::clock::Duration::hours(h), from: from.map(String::from), to: to.into(), pic: String::new() };
        let states = vec![(st, vec![ch(400, Some("closed"), "open"), ch(30, None, "closed"), ch(3, Some("closed"), "open"), ch(1, Some("open"), "closed")])];
        let s = count(&cams, &states, 7, now);
        assert_eq!(s.days.len(), 7);
        assert_eq!(s.total, 6, "the alert 9 days ago is outside 7 days");
        assert_eq!(s.by_kind, [2, 1, 1, 1, 0, 1]);
        assert_eq!(s.per_day[6], [2, 1, 0, 1, 0, 0], "today");
        assert_eq!((s.cameras[0].total, s.cameras[1].total), (3, 3));
        assert_eq!(s.week_hour.iter().flatten().sum::<u32>(), 6);
        assert_eq!((s.people[0].name.as_str(), s.people[0].n), ("Sam", 2), "once per alert, two faces or not");
        assert_eq!(s.plates[0].name, "ABC123");
        // The first look (no "from") isn't a change.
        assert_eq!((s.states[0].changes, s.states[0].to.get("open")), (2, Some(&1)));
        assert_eq!(count(&cams, &states, 30, now).total, 7);
    }
}
