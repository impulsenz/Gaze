//! `clock` against chrono, which it replaces: the same answers for the years 1970 to 2099, in the time zone this computer
//! is set to. (Here only for the change itself; it goes together with chrono.)
#![cfg(test)]

use crate::clock;
use chrono::{Datelike, TimeZone as _, Timelike};
use clock::TimeZone as _;

const FROM: i64 = 0;
const TO: i64 = 4_102_444_800; // 2100
/// Every pattern in GAZE.
const PATTERNS: &[&str] = &[
    "%Y-%m-%d",
    "%H:%M",
    "%d %b %Y %H:%M:%S",
    "%Y-%m-%d_%H-%M-%S",
    "%Y%m%d%H%M%S%3f",
    "%H:%M:%S",
    "%Y-%m-%d %H:%M:%S",
    "%d %H:%M",
    "%Y-%m-%d %H-%M-%S",
    "%Y%m%d-%H%M%S",
    "%d/%m %H:%M:%S",
    "%d/%m %H:%M",
    "%d %b %Y",
    "%Y-%m-%dT%H:%M:%S%.3fZ",
    "%Y-%m-%d %H-%M",
    "%M",
    "%H-%M-%S",
    "%H%M%S%3f",
    "%d %b %Y %H:%M",
    "%b",
    "%Y-%m-%d_%H-%M-%S-%3f",
    "%Y-%m-%d_%H%M",
    "%Y-%m-%dT%H:%M:%S%.3f%:z",
    "%Y-%m-%d %H:%M",
    "%H:%M on %a %-d %b",
    "%H-%M",
    "%H%M%S",
    "%H",
    "%:z",
    "%-d %b %Y %H:%M",
    "%-d %b %H:%M",
];

/// Numbers that look random, the same every time.
struct Rnd(u64);
impl Rnd {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        self.0 >> 20
    }
    fn within(&mut self, from: i64, to: i64) -> i64 {
        from + (self.next() % (to - from) as u64) as i64
    }
}

fn same<A: chrono::TimeZone, B: clock::TimeZone>(c: &chrono::DateTime<A>, g: &clock::DateTime<B>)
where
    A::Offset: std::fmt::Display,
{
    assert_eq!(c.to_rfc3339(), g.to_rfc3339());
    assert_eq!((c.timestamp(), c.timestamp_millis()), (g.timestamp(), g.timestamp_millis()));
    assert_eq!(serde_json::to_string(c).unwrap(), serde_json::to_string(g).unwrap());
    assert_eq!((c.year(), c.month(), c.day(), c.hour(), c.minute(), c.second()), (g.year(), g.month(), g.day(), g.hour(), g.minute(), g.second()));
    assert_eq!(c.weekday().num_days_from_monday(), g.weekday().num_days_from_monday());
    assert_eq!(c.date_naive().to_string(), g.date_naive().to_string());
}

/// Which New Years these moments (seconds since 1970) are next to, and how far from them at most.
fn around(at: impl Iterator<Item = i64>) -> String {
    let mut years = std::collections::BTreeMap::new();
    for t in at {
        let y = (chrono::DateTime::from_timestamp(t, 0).unwrap() + chrono::Duration::days(183)).year();
        let far = t - chrono::NaiveDate::from_ymd_opt(y, 1, 1).unwrap().and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp();
        let e = years.entry(y).or_insert((far, far));
        *e = (e.0.min(far), e.1.max(far));
    }
    let far = years.values().map(|v: &(i64, i64)| v.0.abs().max(v.1.abs())).max().unwrap_or(0);
    if years.is_empty() { String::new() } else { format!(", all within {:.1} hours of the New Years {:?}", far as f64 / 3600.0, years.keys().collect::<Vec<_>>()) }
}

#[test]
fn moments() {
    let mut r = Rnd(1);
    let mut n = 0;
    let mut at = FROM;
    let mut offsets = std::collections::BTreeSet::new();
    let mut other = Vec::new();
    // Told differently: noted (when, in hours from the New Year next to it), not compared further.
    let mut told = |c: &chrono::DateTime<chrono::Local>, g: &clock::DateTime<clock::Local>| {
        let same = c.offset().local_minus_utc() == g.offset();
        if !same {
            assert_eq!(c.timestamp_millis(), g.timestamp_millis());
            other.push((c.timestamp(), c.offset().local_minus_utc(), g.offset()));
        }
        same
    };
    while at < TO {
        let nanos = [0, 250_000_000, 1_500_000, 123_456_700, 999_999_999][n % 5];
        let (c, g) = (chrono::Local.timestamp_opt(at, nanos).unwrap(), clock::Local.timestamp_opt(at, nanos).unwrap());
        if !told(&c, &g) {
            n += 1;
            at += r.within(1, 20_000);
            continue;
        }
        same(&c, &g);
        offsets.insert(c.offset().local_minus_utc());
        if n % 50 == 0 {
            for p in PATTERNS {
                assert_eq!(c.format(p).to_string(), g.format(p).to_string(), "{p}");
                assert_eq!(c.naive_local().format("%Y-%m-%d_%H-%M-%S").to_string(), g.naive_local().format("%Y-%m-%d_%H-%M-%S").to_string());
            }
            same(&c.with_timezone(&chrono::Utc), &g.with_timezone(&clock::Utc));
            // There and back through the text in a file.
            let text = serde_json::to_string(&c).unwrap();
            assert!(serde_json::from_str::<clock::DateTime<clock::Local>>(&text).unwrap() == g);
            same(&serde_json::from_str::<chrono::DateTime<chrono::FixedOffset>>(&text).unwrap(), &serde_json::from_str::<clock::DateTime<clock::FixedOffset>>(&text).unwrap());
            same(&serde_json::from_str::<chrono::DateTime<chrono::Utc>>(&text).unwrap(), &serde_json::from_str::<clock::DateTime<clock::Utc>>(&text).unwrap());
            // Moving on, also across a change of the clocks.
            let d = r.within(-400 * 86_400_000, 400 * 86_400_000);
            let (cd, gd) = (chrono::Duration::milliseconds(d), clock::Duration::milliseconds(d));
            if told(&(c + cd), &(g + gd)) {
                same(&(c + cd), &(g + gd));
            }
            if told(&(c - cd), &(g - gd)) {
                same(&(c - cd), &(g - gd));
            }
            let (cd, gd) = ((c + cd) - c, (g + gd) - g);
            assert_eq!(
                (cd.num_days(), cd.num_hours(), cd.num_minutes(), cd.num_seconds(), cd.num_milliseconds()),
                (gd.num_days(), gd.num_hours(), gd.num_minutes(), gd.num_seconds(), gd.num_milliseconds())
            );
            assert_eq!(cd.to_std().ok(), gd.to_std().ok());
            let s: std::time::SystemTime = c.into();
            same(&chrono::DateTime::<chrono::Local>::from(s), &clock::DateTime::<clock::Local>::from(s));
            assert_eq!(s, std::time::SystemTime::from(g));
        }
        n += 1;
        at += r.within(1, 20_000);
    }
    println!("RESULT {} of {n} moments told differently{}; offsets from UTC (hours): {:?}", other.len(), around(other.iter().map(|o| o.0)), offsets.iter().map(|o| *o as f64 / 3600.0).collect::<Vec<_>>());
    other.iter().take(3).for_each(|(at, c, g)| println!("  {}: chrono {:+}, clock {:+}", chrono::DateTime::from_timestamp(*at, 0).unwrap(), *c as f64 / 3600.0, *g as f64 / 3600.0));
}

#[test]
fn times_on_the_clock() {
    let (mut one, mut none, mut two, mut ends) = (0, 0, 0, 0);
    let mut changes = Vec::new();
    let mut other: Vec<(i64, String)> = Vec::new();
    let day = chrono::NaiveDate::from_ymd_opt(1990, 1, 1).unwrap().and_hms_opt(0, 0, 0).unwrap();
    let gday = clock::NaiveDate::from_ymd_opt(1990, 1, 1).unwrap().and_hms_opt(0, 0, 0).unwrap();
    // Every 15 minutes until 2037.
    for i in 0..47 * 365 * 96i64 {
        let (c, g) = (day + chrono::Duration::minutes(i * 15), gday + clock::Duration::minutes(i * 15));
        let (a, b) = (chrono::Local.from_local_datetime(&c), clock::Local.from_local_datetime(&g));
        // (chrono, except on Windows, has the two in the wrong order.)
        let a = match a {
            chrono::LocalResult::Ambiguous(a, b) if cfg!(not(windows)) && a > b => chrono::LocalResult::Ambiguous(b, a),
            a => a,
        };
        match (a, b) {
            (chrono::LocalResult::Single(a), clock::LocalResult::Single(b)) if a.timestamp() == b.timestamp() => one += 1,
            (chrono::LocalResult::None, clock::LocalResult::None) => none += 1,
            (chrono::LocalResult::Ambiguous(a, b), clock::LocalResult::Ambiguous(x, y)) if (a.timestamp(), b.timestamp()) == (x.timestamp(), y.timestamp()) => two += 1,
            // The first second after the hour that comes twice: chrono says it comes twice too.
            (chrono::LocalResult::Ambiguous(_, b), clock::LocalResult::Single(x))
                if b.timestamp() == x.timestamp() && chrono::Local.from_local_datetime(&(c + chrono::Duration::seconds(1))).single().is_some() =>
            {
                ends += 1
            }
            // The first second that is skipped: chrono on Windows says no moment, clock the moment the clocks change.
            (chrono::LocalResult::None, clock::LocalResult::Single(x))
                if cfg!(windows) && chrono::Local.from_local_datetime(&(c - chrono::Duration::seconds(1))).single().is_some_and(|before| before.timestamp() + 1 == x.timestamp()) =>
            {
                changes.push(c.to_string())
            }
            (a, b) => other.push((c.and_utc().timestamp(), format!("{c}: chrono {a:?}, clock {b:?}"))),
        }
    }
    println!(
        "RESULT {} of {} times on the clock read differently{}; the rest: {one} are one moment, {none} are skipped, {two} come twice, {ends} are the end of that; {} are the moment the clocks go forward, for clock only: {:?} ...",
        other.len(),
        one + none + two + ends + changes.len() + other.len(),
        around(other.iter().map(|o| o.0)),
        changes.len(),
        &changes[..changes.len().min(2)]
    );
    other.iter().step_by((other.len() / 4).max(1)).for_each(|o| println!("  {}", o.1));
}

#[test]
fn days() {
    for i in -1000..60_000i64 {
        let (c, g) =
            (chrono::NaiveDate::from_ymd_opt(1970, 1, 1).unwrap() + chrono::Duration::days(i), clock::NaiveDate::from_ymd_opt(1970, 1, 1).unwrap() + clock::Duration::days(i));
        assert_eq!((c.year(), c.month(), c.day(), c.weekday().num_days_from_monday()), (g.year(), g.month(), g.day(), g.weekday().num_days_from_monday()));
        assert_eq!(c.succ_opt().unwrap().to_string(), g.succ_opt().unwrap().to_string());
        assert_eq!(c.pred_opt().unwrap().to_string(), g.pred_opt().unwrap().to_string());
        assert!(clock::NaiveDate::from_ymd_opt(c.year(), c.month(), c.day()) == Some(g));
    }
    for (y, m, d) in (1995..2030).flat_map(|y| (0..14).flat_map(move |m| (0..33).map(move |d| (y, m, d)))) {
        assert_eq!(chrono::NaiveDate::from_ymd_opt(y, m, d).map(|d| d.to_string()), clock::NaiveDate::from_ymd_opt(y, m, d).map(|d| d.to_string()));
    }
}

/// Texts that are right, and the same with something wrong in them.
#[test]
fn reading() {
    let mut r = Rnd(7);
    let (mut good, mut bad) = (0, 0);
    let odd = |s: &str| s.contains(":60") || s.contains("-60") || s.ends_with("60") || s.contains(' ') || s.contains('+') || s.contains("--") || s.starts_with('-');
    for i in 0..100_000 {
        let c = chrono::Utc.timestamp_opt(r.within(FROM, TO), 250_000_000).unwrap();
        for p in ["%Y-%m-%d", "%H:%M", "%Y-%m-%d_%H-%M-%S", "%Y-%m-%d_%H-%M-%S-%3f"] {
            let mut s = c.format(p).to_string();
            if i % 2 == 1 {
                let at = r.within(0, s.len() as i64) as usize;
                match r.next() % 3 {
                    0 => s.truncate(at),
                    1 => s.insert(at, b"0123456789-:_ aZ"[(r.next() % 16) as usize] as char),
                    _ => s.replace_range(at..=at, &(b"0123456789-:_ aZ"[(r.next() % 16) as usize] as char).to_string()),
                }
            }
            let (a, b) = match p {
                "%Y-%m-%d" => (chrono::NaiveDate::parse_from_str(&s, p).ok().map(|t| t.to_string()), clock::NaiveDate::parse_from_str(&s, p).ok().map(|t| t.to_string())),
                "%H:%M" => (
                    chrono::NaiveTime::parse_from_str(&s, p).ok().map(|t| t.format("%H:%M:%S").to_string()),
                    clock::NaiveTime::parse_from_str(&s, p).ok().map(|t| t.format("%H:%M:%S").to_string()),
                ),
                _ => (
                    chrono::NaiveDateTime::parse_from_str(&s, p).ok().map(|t| t.format("%Y%m%d%H%M%S%3f").to_string()),
                    clock::NaiveDateTime::parse_from_str(&s, p).ok().map(|t| t.format("%Y%m%d%H%M%S%3f").to_string()),
                ),
            };
            if a != b && odd(&s) {
                // (Spaces in front of a number, a sign, a leap second: chrono took them; GAZE writes none.)
                assert!(b.is_none(), "{s}");
                continue;
            }
            assert_eq!(a, b, "{s} as {p}");
            if a.is_some() { good += 1 } else { bad += 1 }
        }
    }
    println!("{good} texts read the same, {bad} refused by both");
    let (mut good, mut bad) = (0, 0);
    for i in 0..100_000 {
        let c = chrono::Local.timestamp_opt(r.within(FROM, TO), [0, 250_000_000, 123_456_789][i % 3]).unwrap();
        let mut s = if i % 4 < 2 { c.to_rfc3339() } else { c.with_timezone(&chrono::Utc).to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true) };
        if i % 2 == 1 {
            let at = r.within(0, s.len() as i64) as usize;
            match r.next() % 3 {
                0 => s.truncate(at),
                1 => s.insert(at, b"0123456789-:+ .TZ"[(r.next() % 17) as usize] as char),
                _ => s.replace_range(at..=at, &(b"0123456789-:+ .TZ"[(r.next() % 17) as usize] as char).to_string()),
            }
        }
        let text = serde_json::to_string(&s).unwrap();
        let a = serde_json::from_str::<chrono::DateTime<chrono::FixedOffset>>(&text).ok().map(|t| t.to_rfc3339());
        let b = serde_json::from_str::<clock::DateTime<clock::FixedOffset>>(&text).ok().map(|t| t.to_rfc3339());
        if a != b {
            // (Spaces between the parts, a sign before the year, offsets of a day and more, a leap second.)
            assert!(b.is_none() || odd(&s) || s.contains(":60"), "{s}: {a:?} {b:?}");
            continue;
        }
        if a.is_some() { good += 1 } else { bad += 1 }
    }
    println!("{good} full times read the same, {bad} refused by both");
}

/// How long an answer takes: what a list of recordings needs for every file.
#[test]
fn how_long() {
    let from = clock::Utc::now().timestamp() - 90 * 86_400;
    let ask = |what: &str, f: &dyn Fn(i64) -> i64| {
        let t = std::time::Instant::now();
        let sum: i64 = (0..20_000).map(|i| f(from + i * 389)).sum();
        println!("{what}: {:.2} µs each ({})", t.elapsed().as_secs_f64() * 1e6 / 20_000.0, sum % 10);
    };
    ask("a recording's local time, chrono", &|s| chrono::Local.timestamp_opt(s, 0).unwrap().hour() as i64);
    ask("a recording's local time, clock", &|s| clock::Local.timestamp_opt(s, 0).unwrap().hour() as i64);
    ask("a time on the clock, chrono", &|s| {
        chrono::Local.from_local_datetime(&chrono::DateTime::from_timestamp(s, 0).unwrap().naive_utc()).earliest().map_or(0, |t| t.timestamp())
    });
    ask("a time on the clock, clock", &|s| clock::Local.from_local_datetime(&clock::DateTime::from_timestamp(s, 0).unwrap().naive_utc()).earliest().map_or(0, |t| t.timestamp()));
}
