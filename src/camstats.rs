//! One camera's figures for Home Assistant (`<prefix>/<camera>/stats`, mqtt.rs): what Insights → Statistics counts
//! (`stats::count`), for today and for the last seven days, with who and which number plates were seen, and the last of each.

use crate::clock::{DateTime, Duration, Local};
use crate::events::Event;
use crate::states::{Change, State};
use crate::stats::{Named, Stats};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Home Assistant takes no longer state than this.
const LONGEST: usize = 255;

/// `plate_name`: whose a number plate is, if known.
pub fn figures(events: Vec<Event>, states: &[(State, Vec<Change>)], now: DateTime<Local>, plate_name: impl Fn(&str) -> Option<String>) -> Value {
    let last = |f: &dyn Fn(&Event) -> Option<String>| events.iter().filter(|e| e.start <= now).filter_map(|e| Some((e.start, f(e)?))).max_by_key(|x| x.0);
    let person = last(&|e| e.faces.iter().filter_map(|f| f.name.clone()).find(|n| !n.is_empty()));
    let plate = last(&|e| e.plates.iter().find(|p| !p.is_empty()).cloned());
    let seen = |x: Option<(DateTime<Local>, String)>, plate: bool| {
        x.map(|(at, what)| {
            let mut v = json!({"at": at.to_rfc3339()});
            if plate {
                v["name"] = json!(plate_name(&what));
            }
            v["what"] = json!(what);
            v
        })
    };
    let (person, plate) = (seen(person, false), seen(plate, true));
    let midnight = now.date_naive().and_hms_opt(0, 0, 0).and_then(|t| t.and_local_timezone(Local).earliest()).unwrap_or(now);
    let objects = |from: DateTime<Local>| {
        let mut n: BTreeMap<&str, u32> = BTreeMap::new();
        for e in events.iter().filter(|e| e.start >= from && e.start <= now) {
            let mut l: Vec<&str> = e.labels.iter().map(|l| crate::ai::canon(&l.label)).collect();
            l.sort_unstable();
            l.dedup();
            l.into_iter().for_each(|l| *n.entry(l).or_default() += 1);
        }
        json!(n)
    };
    let (today_objects, week_objects) = (objects(midnight), objects(midnight - Duration::days(6)));
    let cams = [(String::new(), String::new(), events)];
    let part = |days: i64, objects: Value| {
        let s = crate::stats::count(&cams, states, days, now);
        let mut v = json!({"alerts": s.total, "objects": objects, "busiest_hour": busiest_hour(&s)});
        for (k, n) in s.kinds.iter().zip(s.by_kind) {
            v[k] = json!(n);
        }
        // (Insights counts an alert once, by its first kind. Here somebody beside a car is a person too.)
        for k in ["person", "vehicle"] {
            v[k] = json!(v["objects"][k].as_u64().unwrap_or(0));
        }
        v["known_people"] = json!(named(&s.people, |_| None));
        v["number_plates"] = json!(named(&s.plates, &plate_name));
        v["state_changes"] = json!(s.states.iter().map(|x| (x.name.as_str(), x.changes)).collect::<BTreeMap<_, _>>());
        if days > 1 {
            v["alerts_per_day"] = json!(s.days.iter().zip(&s.per_day).map(|(d, k)| (d.as_str(), k.iter().sum::<u32>())).collect::<BTreeMap<_, _>>());
        }
        (v, names(&s.people, |_| None), names(&s.plates, &plate_name))
    };
    let (today, people, plates) = part(1, today_objects);
    let (week, ..) = part(7, week_objects);
    json!({"today": today, "week": week, "people_today": people, "plates_today": plates, "last_person": person, "last_plate": plate})
}

/// "17:00", the hour with the most alerts.
fn busiest_hour(s: &Stats) -> Option<String> {
    let per_hour = |h: usize| s.week_hour.iter().map(|d| d[h]).sum::<u32>();
    (s.total > 0).then(|| (0..24).rev().max_by_key(|h| per_hour(*h))).flatten().map(|h| format!("{h:02}:00"))
}

fn named(list: &[Named], name: impl Fn(&str) -> Option<String>) -> Vec<Value> {
    let one = |x: &Named| {
        let mut v = json!({"seen": x.name, "times": x.n, "last": x.last.to_rfc3339()});
        if let Some(n) = name(&x.name) {
            v["name"] = json!(n);
        }
        v
    };
    list.iter().map(one).collect()
}

/// "Anna, Ben" or "None": as many as a Home Assistant state holds.
fn names(list: &[Named], name: impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::new();
    for x in list {
        let n = name(&x.name).map_or_else(|| x.name.clone(), |n| format!("{} ({n})", x.name));
        if out.chars().count() + n.chars().count() + 2 > LONGEST {
            break;
        }
        if !out.is_empty() {
            out += ", ";
        }
        out += &n;
    }
    if out.is_empty() { "None".into() } else { out }
}

/// A sensor made of the figures: (key, name, its value, the attributes, icon, whether it is a number).
pub type Sensor = (&'static str, &'static str, &'static str, &'static str, &'static str, bool);
pub const SENSORS: [Sensor; 11] = [
    ("alerts_today", "Alerts today", "today.alerts", "today", "mdi:bell", true),
    ("alerts_week", "Alerts in 7 days", "week.alerts", "week", "mdi:bell-outline", true),
    ("people_today", "People today", "today.person", "", "mdi:walk", true),
    ("vehicles_today", "Vehicles today", "today.vehicle", "", "mdi:car", true),
    ("animals_today", "Animals today", "today.animal", "", "mdi:paw", true),
    ("packages_today", "Packages today", "today.package", "", "mdi:package-variant", true),
    ("motion_today", "Motion only today", "today.motion", "", "mdi:motion-sensor", true),
    ("known_people_today", "Known people today", "people_today", "", "mdi:account-group", false),
    ("plates_today", "Number plates today", "plates_today", "", "mdi:car-multiple", false),
    ("last_person", "Last known person", "last_person.what", "last_person", "mdi:account-clock", false),
    ("last_plate", "Last number plate", "last_plate.what", "last_plate", "mdi:car-clock", false),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn alert(at: DateTime<Local>, labels: &[&str], face: Option<&str>, plate: Option<&str>) -> Event {
        let v = json!({
            "id": at.to_rfc3339(), "camera": "gate", "start": at, "end": at, "motion": true,
            "labels": labels.iter().map(|l| json!({"label": l, "score": 0.9})).collect::<Vec<_>>(),
            "faces": face.iter().map(|n| json!({"name": n, "file": "f.jpg", "print": ""})).collect::<Vec<_>>(),
            "plates": plate.iter().collect::<Vec<_>>(),
        });
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn today_and_the_week_are_counted_apart() {
        let now = Local::now().date_naive().and_hms_opt(18, 30, 0).unwrap().and_local_timezone(Local).earliest().unwrap();
        let ev = vec![
            alert(now - Duration::days(2), &["car"], None, Some("OLD111")),
            alert(now - Duration::hours(3), &["person", "dog"], Some("Anna"), None),
            alert(now - Duration::hours(1), &["car"], None, Some("ABC123")),
            alert(now - Duration::minutes(50), &["car", "person"], None, Some("ABC123")),
        ];
        let v = figures(ev, &[], now, |p| (p == "ABC123").then(|| "Post van".to_string()));
        assert_eq!((v["today"]["alerts"].as_u64(), v["today"]["person"].as_u64(), v["today"]["vehicle"].as_u64()), (Some(3), Some(2), Some(2)));
        assert_eq!((v["week"]["alerts"].as_u64(), v["week"]["objects"]["vehicle"].as_u64()), (Some(4), Some(3)));
        assert_eq!(v["today"]["busiest_hour"], "17:00");
        assert_eq!((v["people_today"].as_str(), v["plates_today"].as_str()), (Some("Anna"), Some("ABC123 (Post van)")));
        assert_eq!((v["last_plate"]["what"].as_str(), v["last_plate"]["name"].as_str()), (Some("ABC123"), Some("Post van")));
        assert_eq!(v["last_person"]["what"], "Anna");
        let none = figures(Vec::new(), &[], now, |_| None);
        assert!(none["last_person"].is_null() && none["people_today"] == "None" && none["today"]["alerts"] == 0);
    }
}
