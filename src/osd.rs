//! The on-screen display (camera name, own text, date and time) drawn into a video that leaves GAZE: downloads, alert
//! videos that are shared or sent by email. Recordings, copies in the backup and evidence stay as the camera sent them:
//! drawing into the picture means making the whole video anew.
//!
//! It is written as subtitles (ASS), which ffmpeg's `ass` filter draws: one line a second for the clock, from the time
//! each piece of footage was recorded, so it is right after a gap too. Its places and format are those of the page
//! (`overlayHtml`, `fmtDate` in app.js): the camera's own, or those for all cameras.

use crate::clock::{DateTime, Duration, Local};
use crate::config::{CameraConfig, DisplayConfig, OsdConfig};
use std::fmt::Write;

/// What to draw, and when each piece of the video was recorded.
#[derive(Clone)]
pub struct Osd {
    name: String,
    look: OsdConfig,
    clock: String,
    /// When each piece (in the order of the parts) begins.
    starts: Vec<DateTime<Local>>,
}

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

/// A time as the page writes it (`fmtDate`): YYYY YY MMMM MMM MM M DD D dddd ddd HH H hh h mm ss A a.
pub fn written(t: DateTime<Local>, format: &str) -> String {
    let (h12, month, day) = ((t.hour() + 11) % 12 + 1, MONTHS[t.month() as usize - 1], DAYS[t.weekday().num_days_from_monday() as usize]);
    let codes: [(&str, String); 17] = [
        ("YYYY", t.year().to_string()),
        ("YY", format!("{:02}", t.year() % 100)),
        ("MMMM", month.into()),
        ("MMM", month[..3].into()),
        ("MM", format!("{:02}", t.month())),
        ("M", t.month().to_string()),
        ("DD", format!("{:02}", t.day())),
        ("D", t.day().to_string()),
        ("dddd", day.into()),
        ("ddd", day[..3].into()),
        ("HH", format!("{:02}", t.hour())),
        ("H", t.hour().to_string()),
        ("hh", format!("{h12:02}")),
        ("h", h12.to_string()),
        ("mm", format!("{:02}", t.minute())),
        ("ss", format!("{:02}", t.second())),
        ("A", if t.hour() < 12 { "AM" } else { "PM" }.into()),
    ];
    let (mut out, mut rest) = (String::new(), format);
    while let Some(c) = rest.chars().next() {
        if let Some((code, v)) = codes.iter().find(|(code, _)| rest.starts_with(code)) {
            out.push_str(v);
            rest = &rest[code.len()..];
        } else {
            if c == 'a' {
                out.push_str(if t.hour() < 12 { "am" } else { "pm" })
            } else {
                out.push(c)
            }
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

/// Text that is only text: nothing in it is taken for one of the subtitles' own signs.
fn plain(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control())
        .map(|c| match c {
            '\\' => '＼',
            '{' => '(',
            '}' => ')',
            c => c,
        })
        .collect()
}

/// H:MM:SS.cc
fn at(secs: f64) -> String {
    let c = (secs.max(0.0) * 100.0).round() as u64;
    format!("{}:{:02}:{:02}.{:02}", c / 360_000, c / 6000 % 60, c / 100 % 60, c % 100)
}

impl Osd {
    /// The display of this camera for these pieces; None: it has nothing to show.
    pub fn new(display: &DisplayConfig, cam: &CameraConfig, starts: Vec<DateTime<Local>>) -> Option<Self> {
        let own = cam.osd.custom;
        let look = if own { cam.osd.clone() } else { display.osd.clone() };
        let clock = if look.clock_format.trim().is_empty() { display.clock_format.clone() } else { look.clock_format.clone() };
        (look.show_name || look.show_clock || !look.text.trim().is_empty()).then(|| Self { name: cam.name.clone(), look, clock, starts })
    }

    /// The same for some of the pieces.
    pub fn of(&self, first: usize, n: usize) -> Self {
        Self { starts: self.starts.iter().skip(first).take(n).copied().collect(), ..self.clone() }
    }

    /// The subtitles for a video `w` by `h` of these pieces, each so many seconds long.
    pub fn subtitles(&self, lens: &[f64], w: u32, h: u32) -> String {
        // (As large as the page has them on a picture 480 lines high, a bit more on a small one.)
        let size = (h.min(w) as f64 / 26.0).max(11.0);
        let (pad, edge) = (size * 0.22, (size * 0.6) as u32);
        let mut out = format!(
            "[Script Info]\nScriptType: v4.00+\nPlayResX: {w}\nPlayResY: {h}\nWrapStyle: 2\n\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, OutlineColour, BackColour, Bold, \
             BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV\nStyle: d,Segoe UI,{size:.0},&H00FFFFFF,&H73000000,&H73000000,-1,3,{pad:.1},0,7,{edge},{edge},{edge}\n\n[Events]\n\
             Format: Layer, Start, End, Style, Text\n"
        );
        let l = &self.look;
        // What stands at each place, in the page's order; None is the clock.
        let mut places: Vec<(&str, Vec<Option<String>>)> = Vec::new();
        let items =
            [(l.show_name, &l.name_corner, Some(plain(&self.name))), (!l.text.trim().is_empty(), &l.text_corner, Some(plain(&l.text))), (l.show_clock, &l.clock_corner, None)];
        for (_, place, item) in items.into_iter().filter(|i| i.0) {
            match places.iter_mut().find(|p| p.0 == place) {
                Some(p) => p.1.push(item),
                None => places.push((place, vec![item])),
            }
        }
        let total: f64 = lens.iter().sum();
        for (place, items) in places {
            let place = match place.strip_prefix("p:").and_then(|p| p.split_once(',')).and_then(|(x, y)| Some((x.trim().parse::<f64>().ok()?, y.trim().parse::<f64>().ok()?))) {
                // (Anywhere: the box moves along with its place, so that it stays inside the picture.)
                Some((x, y)) => {
                    let part = |v: f64| {
                        if v < 33.4 {
                            0
                        } else if v < 66.7 {
                            1
                        } else {
                            2
                        }
                    };
                    let within = |v: f64, len: u32| (v / 100.0 * len as f64).clamp(pad, len as f64 - pad);
                    format!("{{\\an{}\\pos({:.0},{:.0})}}", (2 - part(y)) * 3 + part(x) + 1, within(x, w), within(y, h))
                }
                None => format!("{{\\an{}}}", ["bl", "bc", "br", "ml", "mc", "mr", "tl", "tc", "tr"].iter().position(|c| *c == place).unwrap_or(6) + 1),
            };
            let line = |out: &mut String, from: f64, to: f64, now: &str| {
                let text = items.iter().map(|i| i.as_deref().unwrap_or(now)).collect::<Vec<_>>().join("\\N");
                let _ = writeln!(out, "Dialogue: 0,{},{},d,{place}{text}", at(from), at(to));
            };
            if items.iter().all(Option::is_some) {
                line(&mut out, 0.0, total + 1.0, "");
                continue;
            }
            let mut begins = 0.0;
            for (i, (start, len)) in self.starts.iter().zip(lens).enumerate() {
                // (The last picture can be a little later than the pieces' lengths say.)
                let len = if i + 1 == lens.len() { len + 1.0 } else { *len };
                let mut from = 0.0;
                while from < len {
                    let t = *start + Duration::milliseconds((from * 1000.0).round() as i64);
                    let to = (from + (1000 - t.timestamp_millis().rem_euclid(1000)) as f64 / 1000.0).min(len);
                    line(&mut out, begins + from, begins + to, &plain(&written(t, &self.clock)));
                    from = to;
                }
                begins += len;
            }
        }
        out
    }
}

/// The filter that draws the subtitles in `file` (a path can have any sign in it that ffmpeg's filters use themselves).
pub fn filter(file: &std::path::Path) -> String {
    let full = std::path::absolute(file).unwrap_or_else(|_| file.to_path_buf()).display().to_string();
    let full = if cfg!(windows) { full.replace('\\', "/") } else { full };
    let marked = |s: &str, signs: &str| s.chars().flat_map(|c| signs.contains(c).then_some('\\').into_iter().chain([c])).collect::<String>();
    format!("ass=filename={}", marked(&marked(&full, "\\':"), "\\'[],;"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::{NaiveDate, TimeZone};

    fn time(h: u32, m: u32, s: u32, ms: i64) -> DateTime<Local> {
        Local.from_local_datetime(&NaiveDate::from_ymd_opt(2026, 3, 7).unwrap().and_hms_opt(h, m, s).unwrap()).unwrap() + Duration::milliseconds(ms)
    }

    #[test]
    fn writes_the_time_as_the_page_does() {
        let t = time(0, 5, 9, 0);
        assert_eq!(written(t, "DD/MM/YYYY HH:mm:ss"), "07/03/2026 00:05:09");
        assert_eq!(written(t, "dddd D MMMM YYYY h:mm a"), "Saturday 7 March 2026 12:05 am");
        assert_eq!(written(time(15, 5, 9, 0), "ddd M/D/YY hh:mm:ss A H"), "Sat 3/7/26 03:05:09 PM 15");
        assert_eq!(written(t, "D. — ü"), "7. — ü");
    }

    #[test]
    fn the_clock_follows_each_piece() {
        let mut cam = CameraConfig { name: "Gate {\\b1}".into(), ..Default::default() };
        let display = DisplayConfig::default();
        let osd = Osd::new(&display, &cam, vec![time(10, 0, 0, 250), time(12, 0, 0, 0)]).unwrap();
        let s = osd.subtitles(&[2.0, 1.0], 1280, 720);
        let clock: Vec<&str> = s.lines().filter(|l| l.contains("2026")).collect();
        assert!(clock[0].starts_with("Dialogue: 0,0:00:00.00,0:00:00.75,d,{\\an7}07/03/2026 10:00:00"), "{}", clock[0]);
        assert!(clock[2].starts_with("Dialogue: 0,0:00:01.75,0:00:02.00,") && clock[2].ends_with("10:00:02"), "{}", clock[2]);
        assert!(clock[3].starts_with("Dialogue: 0,0:00:02.00,0:00:03.00,") && clock[3].ends_with("12:00:00"), "{}", clock[3]);
        // The name: once, at its own corner, and only as text.
        assert_eq!(s.matches("Gate").count(), 1);
        assert!(s.contains("{\\an1}Gate (＼b1)"), "{s}");
        // Some of the pieces.
        assert!(osd.of(1, 1).subtitles(&[1.0], 640, 360).contains("0:00:00.00,0:00:01.00,d,{\\an7}07/03/2026 12:00:00"));
        // The camera's own display; the same corner; anywhere on the picture; nothing at all.
        cam.osd = OsdConfig { custom: true, name_corner: "p:95,50".into(), clock_corner: "p:95,50".into(), clock_format: "HH:mm".into(), ..Default::default() };
        let s = Osd::new(&display, &cam, vec![time(10, 0, 0, 0)]).unwrap().subtitles(&[1.0], 1000, 500);
        assert!(s.contains("{\\an6\\pos(950,250)}Gate (＼b1)\\N10:00\n"), "{s}");
        (cam.osd.show_name, cam.osd.show_clock) = (false, false);
        assert!(Osd::new(&display, &cam, vec![]).is_none());
    }
}
