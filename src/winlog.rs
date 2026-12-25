//! What Windows itself wrote down about this computer (its event log): a blue screen or a power cut, a graphics driver
//! that was started again, a drive with errors, sleep, updates, an antivirus that stopped a program, a program that
//! crashed. The reason why recording fails on a computer nobody can look at is often there and nowhere else.
//!
//! Read with Windows' own `wevtutil`: at the start (from when GAZE last ran), then every ten minutes. What bears on
//! recording goes into GAZE's log, the same things together in one line; everything that Windows itself calls a warning
//! or worse is in the report (`report.rs`).

use crate::clock::{DateTime, Duration as Time, Local};
use crate::onvif::{tag_text, xml_unescape};
use crate::onvif_device::elements;
use std::fmt::Write as _;
use tracing::{info, warn};

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub at: DateTime<Local>,
    /// 1 critical, 2 error, 3 warning, 4 information (0: not said).
    pub level: u8,
    pub from: String,
    pub id: u32,
    /// Windows' own words, in the language it is set to.
    pub message: String,
    /// The values in it, by their name.
    pub data: Vec<(String, String)>,
}

impl Event {
    fn value(&self, name: &str) -> &str {
        self.data.iter().find(|(n, _)| n == name).map_or("", |(_, v)| v.as_str())
    }

    /// Is one of GAZE's programs, or one of its files, in it?
    fn about_gaze(&self) -> bool {
        const OURS: [&str; 8] = ["nvr.exe", "gaze", "ffmpeg", "ffprobe", "go2rtc", "piper", "onnxruntime", "directml"];
        let holds = |t: &str| OURS.iter().any(|o| t.to_lowercase().contains(o));
        holds(&self.message) || self.data.iter().any(|(_, v)| holds(v))
    }

    /// Its first words, or the values if Windows has none for it.
    fn words(&self) -> String {
        if self.message.is_empty() { self.data.iter().map(|(n, v)| format!("{n} {v}")).collect::<Vec<_>>().join(", ") } else { self.message.clone() }
    }
}

/// The events in what `wevtutil … /f:RenderedXml` wrote.
fn parse(xml: &str) -> Vec<Event> {
    let one = |(_, xml): (&str, &str)| {
        let system = elements(xml, "System").first()?.1;
        let time = elements(system, "TimeCreated").first().and_then(|(tag, _)| attr(tag, "SystemTime"))?;
        let data = elements(xml, "EventData")
            .into_iter()
            .chain(elements(xml, "UserData"))
            .flat_map(|(_, inside)| elements(inside, "Data"))
            .enumerate()
            .map(|(i, (tag, v))| (attr(tag, "Name").unwrap_or_else(|| (i + 1).to_string()), xml_unescape(v.trim())))
            .filter(|(_, v)| !v.is_empty())
            .collect();
        Some(Event {
            at: DateTime::parse_from_rfc3339(&time).ok()?.with_timezone(&Local),
            level: tag_text(system, "Level").and_then(|l| l.parse().ok()).unwrap_or(0),
            from: elements(system, "Provider").first().and_then(|(tag, _)| attr(tag, "Name")).unwrap_or_default(),
            id: tag_text(system, "EventID")?.parse().ok()?,
            message: elements(xml, "Message").first().map(|(_, m)| xml_unescape(m).replace("\r\n", "\n").trim().to_string()).unwrap_or_default(),
            data,
        })
    };
    elements(xml, "Event").into_iter().filter_map(one).collect()
}

/// An attribute's value, in either kind of quotes.
fn attr(tag: &str, name: &str) -> Option<String> {
    let rest = &tag[tag.find(&format!(" {name}="))? + name.len() + 2..];
    let quote = rest.chars().next().filter(|c| ['"', '\''].contains(c))?;
    Some(xml_unescape(rest[1..].split(quote).next()?))
}

/// What an event means for GAZE, in plain words, and whether something is wrong; None: nothing to do with it.
fn meaning(e: &Event) -> Option<(bool, String)> {
    let from = e.from.trim_start_matches("Microsoft-Windows-");
    let lower = from.to_lowercase();
    let wrong = |s: &str| Some((true, s.to_string()));
    let bad = (1..=3).contains(&e.level);
    match (from, e.id) {
        ("Kernel-Power", 41) => {
            let code = e.value("BugcheckCode").parse::<u32>().unwrap_or(0);
            let held = !matches!(e.value("PowerButtonTimestamp"), "" | "0");
            wrong(&match (code, held) {
                (0, false) => "the computer stopped without shutting down: a power cut, the reset button, or it froze".to_string(),
                (0, true) => "the computer was switched off by holding its power button".into(),
                (code, _) => format!("the computer stopped with a blue screen (code 0x{code:X})"),
            })
        }
        ("WER-SystemErrorReporting", 1001) => wrong("the computer had a blue screen"),
        ("Kernel-Power", 42 | 506) => Some((false, "the computer went to sleep".into())),
        ("Kernel-Power", 107 | 507) => Some((false, "the computer woke up".into())),
        ("User32", 1074) => Some((false, "the computer was shut down or started again on purpose".into())),
        ("WindowsUpdateClient", 19) => Some((false, "Windows installed an update".into())),
        ("Display", 4101) => wrong("the graphics driver stopped answering and was started again"),
        ("disk", 7 | 154) => wrong("a drive has errors: copy what you need from it"),
        ("disk", 52) => wrong("a drive says that it will fail soon: copy what you need from it"),
        ("disk", 11 | 15 | 51 | 153) => wrong("a drive, its cable or its controller has trouble"),
        ("disk", 157) => wrong("a drive went away while it was being used"),
        ("Ntfs" | "ntfs", _) if bad => wrong("the file system of a drive has errors"),
        (_, 129) if ["storahci", "stornvme", "uaspstor", "usbstor", "iastor", "vhdmp", "megasas", "amdsata"].iter().any(|d| lower.starts_with(d)) => {
            wrong("a drive didn't answer and was reset")
        }
        ("WHEA-Logger", _) => wrong("the computer's hardware reports an error (processor, memory or a card)"),
        ("Resource-Exhaustion-Detector", 2004) => wrong("the computer has run out of memory"),
        ("Kernel-Processor-Power", 37) => wrong("the processor is being slowed down (too hot, or a power limit)"),
        ("NDIS", 10317 | 10400) => wrong("the network card was reset"),
        ("Tcpip", 4199) => wrong("another device on the network has the same IP address as this computer"),
        ("Tcpip", 4227 | 4231) => wrong("this computer has run out of network ports"),
        ("DHCP-Client" | "Dhcp-Client", _) if bad => wrong("this computer couldn't get or keep its network address"),
        ("Service Control Manager", 7000 | 7009 | 7011 | 7022 | 7023 | 7024 | 7031 | 7034) if e.about_gaze() => wrong("the GAZE service didn't start, or ended"),
        ("Application Error", 1000) if e.about_gaze() => wrong("one of GAZE's programs crashed"),
        ("Application Hang", 1002) if e.about_gaze() => wrong("one of GAZE's programs didn't answer any more"),
        ("Windows Defender", 1116..=1119) if e.about_gaze() => wrong("Windows' antivirus takes one of GAZE's files for something bad"),
        ("Windows Defender", 1121..=1128) if e.about_gaze() => wrong("Windows' antivirus stopped GAZE from writing a file (Controlled folder access)"),
        ("CodeIntegrity", 3033 | 3034 | 3076 | 3077) if e.about_gaze() => wrong("Windows doesn't let one of GAZE's files run (Smart App Control, or a policy)"),
        ("SMBClient" | "SmbClient", _) if bad => wrong("the connection to a network drive has trouble"),
        _ if bad && ["nvlddmkm", "amdkmdag", "amdwddmg", "amduw23g", "igfx", "intcdaud", "dxgkrnl"].iter().any(|d| lower.starts_with(d)) => {
            wrong("the graphics driver reports an error")
        }
        _ => None,
    }
}

/// What to log about some events: the same kind together. (Something is wrong, the line, its details.)
fn lines(events: &[Event]) -> Vec<(bool, String, String)> {
    let mut kinds: Vec<(bool, String, Vec<&Event>)> = Vec::new();
    for e in events {
        let Some((wrong, what)) = meaning(e) else { continue };
        match kinds.iter_mut().find(|k| k.1 == what) {
            Some(k) => k.2.push(e),
            None => kinds.push((wrong, what, vec![e])),
        }
    }
    let line = |(wrong, what, all): (bool, String, Vec<&Event>)| {
        let (first, last) = (all.first()?, all.last()?);
        let when = |e: &Event| e.at.format("%Y-%m-%d %H:%M:%S").to_string();
        let times = if all.len() > 1 { format!("{} times, {} to {}", all.len(), when(first), when(last)) } else { when(last) };
        let mut detail = String::new();
        // (The last few say enough.)
        for e in all.iter().rev().take(8) {
            let _ = writeln!(detail, "{} {} {}: {}", when(e), e.from, e.id, e.words());
        }
        Some((wrong, format!("Windows' own log: {what} ({times})"), detail))
    };
    kinds.into_iter().filter_map(line).collect()
}

/// Runs for as long as GAZE does.
#[cfg_attr(not(windows), allow(dead_code))]
pub async fn run(_mgr: std::sync::Arc<crate::manager::Manager>) {
    let day = Local::now() - Time::days(1);
    // (From when GAZE last ran: why did it end? But no more than three days.)
    let mut from = crate::crash::last_ran().map_or(day, |t| t - Time::minutes(15)).max(day - Time::days(2));
    // The cameras first.
    tokio::time::sleep(std::time::Duration::from_secs(30)).await;
    loop {
        let now = Local::now();
        let mut events = Vec::new();
        for log in LOGS {
            events.extend(read(log, from, now, true, 400).await);
        }
        events.sort_by_key(|e| e.at);
        for (wrong, line, detail) in lines(&events) {
            if wrong { warn!(detail, "{line}") } else { info!(detail, "{line}") }
        }
        from = now;
        tokio::time::sleep(std::time::Duration::from_secs(600)).await;
    }
}

/// Windows' logs that hold what bears on GAZE.
const LOGS: [&str; 5] =
    ["System", "Application", "Microsoft-Windows-Windows Defender/Operational", "Microsoft-Windows-CodeIntegrity/Operational", "Microsoft-Windows-SmbClient/Connectivity"];
/// Of those Windows calls just "information": shut down, sleep and waking, an update that was installed.
const ALSO: [u32; 6] = [1074, 42, 107, 506, 507, 19];

/// The question for `wevtutil`: warnings and worse in this time (and what is in `ALSO`).
fn question(from: DateTime<Local>, to: DateTime<Local>, also: bool) -> String {
    let utc = |t: DateTime<Local>| t.with_timezone(&crate::clock::Utc).format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string();
    let also = if also { ALSO.iter().map(|id| format!(" or EventID={id}")).collect() } else { String::new() };
    format!("*[System[TimeCreated[@SystemTime>='{}' and @SystemTime<'{}'] and (Level=1 or Level=2 or Level=3{also})]]", utc(from), utc(to))
}

/// The newest events of one of Windows' logs, at most so many. (None when it can't be read: said once.)
async fn read(log: &str, from: DateTime<Local>, to: DateTime<Local>, also: bool, most: u32) -> Vec<Event> {
    if !cfg!(windows) {
        return Vec::new();
    }
    let mut cmd = crate::load::cmd("wevtutil");
    cmd.args(["qe", log, &format!("/q:{}", question(from, to, also)), "/f:RenderedXml", "/rd:true", &format!("/c:{most}"), "/uni:true"]);
    crate::load::background(&mut cmd).stdin(std::process::Stdio::null()).kill_on_drop(true);
    let answer = match tokio::time::timeout(std::time::Duration::from_secs(60), cmd.output()).await {
        Ok(Ok(o)) if o.status.success() => Ok(parse(&text(&o.stdout))),
        Ok(Ok(o)) => Err(format!("{}: {} {}", crate::ran::ended(o.status), text(&o.stderr).trim(), text(&o.stdout).trim())),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err("no answer for a minute".into()),
    };
    let how = answer.as_ref().err().cloned().unwrap_or_default();
    if crate::logs::changed(&format!("wevtutil {log}"), &how) && !how.is_empty() {
        tracing::debug!(detail = how, "Windows' log \"{log}\" can't be read");
    }
    answer.unwrap_or_default()
}

/// What `wevtutil` wrote: UTF-16 where asked for, its complaints in Windows' own letters.
fn text(b: &[u8]) -> String {
    let wide = b.starts_with(&[0xFF, 0xFE]) || (b.len() >= 4 && b[1] == 0 && b[3] == 0);
    if !wide {
        return String::from_utf8_lossy(b).into_owned();
    }
    let units: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    String::from_utf16_lossy(&units).trim_start_matches('\u{feff}').to_string()
}

/// Everything Windows calls a warning or worse, of the last days, as text: for the report.
pub async fn all(days: i64) -> String {
    let now = Local::now();
    let mut out = String::new();
    for log in LOGS {
        let mut events = read(log, now - Time::days(days), now, log == "System", 500).await;
        events.sort_by_key(|e| std::cmp::Reverse(e.at));
        let _ = writeln!(out, "==== {log}: {} ====\n", events.len());
        for e in events {
            let level = ["", "critical", "error", "warning", "information"].get(e.level as usize).unwrap_or(&"");
            let _ = writeln!(out, "{} {level} {} {}\n    {}\n", e.at.format("%Y-%m-%d %H:%M:%S"), e.from, e.id, e.words().replace('\n', "\n    "));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const POWER: &str = "<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><Provider Name='Microsoft-Windows-Kernel-Power' Guid='{331c3b3a-2005-44c2-ac5e-77220c37d6b4}'/><EventID>41</EventID><Version>9</Version><Level>1</Level><Task>63</Task><Opcode>0</Opcode><Keywords>0x8000400000000002</Keywords><TimeCreated SystemTime='2026-12-24T22:14:03.2917336Z'/><EventRecordID>12345</EventRecordID><Correlation/><Execution ProcessID='4' ThreadID='8'/><Channel>System</Channel><Computer>PC</Computer><Security UserID='S-1-5-18'/></System><EventData><Data Name='BugcheckCode'>BUG</Data><Data Name='BugcheckParameter1'>0x0</Data><Data Name='PowerButtonTimestamp'>0</Data></EventData><RenderingInfo Culture='en-US'><Message>The system has rebooted without cleanly shutting down first. This error could be caused if the system stopped responding, crashed, or lost power unexpectedly.</Message><Level>Critical</Level><Task/><Opcode>Info</Opcode><Channel>System</Channel><Provider>Microsoft-Windows-Kernel-Power</Provider><Keywords></Keywords></RenderingInfo></Event>";
    const CRASH: &str = "<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><Provider Name='Application Error'/><EventID Qualifiers='0'>1000</EventID><Version>0</Version><Level>2</Level><TimeCreated SystemTime='2026-12-24T22:20:00.0000000Z'/></System><EventData><Data>ffmpeg.exe</Data><Data>0.0.0.0</Data><Data>nvwgf2umx.dll</Data><Data>c0000005</Data></EventData><RenderingInfo Culture='de-DE'><Message>Name der fehlerhaften Anwendung: ffmpeg.exe, Version: 0.0.0.0\r\nName des fehlerhaften Moduls: nvwgf2umx.dll &amp; mehr</Message></RenderingInfo></Event>";

    #[test]
    fn reads_and_explains_events() {
        let events = parse(&format!("{}\n{CRASH}", POWER.replace("BUG", "0")));
        assert_eq!(events.len(), 2);
        assert_eq!((events[0].from.as_str(), events[0].id, events[0].level), ("Microsoft-Windows-Kernel-Power", 41, 1));
        assert_eq!(events[0].at.with_timezone(&crate::clock::Utc).format("%Y-%m-%d %H:%M:%S").to_string(), "2026-12-24 22:14:03");
        assert_eq!(events[1].message, "Name der fehlerhaften Anwendung: ffmpeg.exe, Version: 0.0.0.0\nName des fehlerhaften Moduls: nvwgf2umx.dll & mehr");
        assert_eq!(events[1].data[2], ("3".to_string(), "nvwgf2umx.dll".to_string()));
        assert!(meaning(&events[0]).unwrap().1.contains("a power cut"));
        assert_eq!(meaning(&parse(&POWER.replace("BUG", "209"))[0]).unwrap(), (true, "the computer stopped with a blue screen (code 0xD1)".into()));
        assert!(meaning(&events[1]).unwrap().1.contains("one of GAZE's programs crashed"));
        // Another program's crash is none of GAZE's business.
        assert_eq!(meaning(&parse(&CRASH.replace("ffmpeg", "notepad"))[0]), None);
        let mut twice = events.clone();
        twice.push(events[1].clone());
        let said = lines(&twice);
        assert_eq!(said.len(), 2);
        assert!(said[1].1.starts_with("Windows' own log: one of GAZE's programs crashed (2 times, 2026-12-2"), "{}", said[1].1);
        assert!(said[1].2.contains("Application Error 1000: Name der fehlerhaften Anwendung"));
    }

    #[test]
    fn knows_the_troubles_of_drives_and_drivers() {
        let of = |from: &str, id: u32, level: u8| Event { at: Local::now(), level, from: from.into(), id, message: String::new(), data: vec![] };
        for (from, id, level, says) in [
            ("disk", 153, 3, "a drive, its cable"),
            ("stornvme", 129, 3, "a drive didn't answer"),
            ("Display", 4101, 3, "the graphics driver stopped answering"),
            ("nvlddmkm", 14, 2, "the graphics driver reports an error"),
            ("Microsoft-Windows-WHEA-Logger", 17, 3, "the computer's hardware"),
            ("Microsoft-Windows-Kernel-Power", 42, 4, "the computer went to sleep"),
        ] {
            assert!(meaning(&of(from, id, level)).is_some_and(|(_, m)| m.starts_with(says)), "{from} {id}");
        }
        assert_eq!(meaning(&of("Microsoft-Windows-DistributedCOM", 10016, 3)), None);
        assert_eq!(meaning(&of("nvlddmkm", 1, 4)), None);
    }

    #[test]
    fn asks_in_utc_and_reads_wide_letters() {
        let from = DateTime::parse_from_rfc3339("2026-12-25T10:00:00+02:00").unwrap().with_timezone(&Local);
        let q = question(from, from + Time::minutes(10), true);
        assert!(
            q.starts_with(
                "*[System[TimeCreated[@SystemTime>='2026-12-25T08:00:00.000Z' and @SystemTime<'2026-12-25T08:10:00.000Z'] and (Level=1 or Level=2 or Level=3 or EventID=1074"
            ),
            "{q}"
        );
        let wide: Vec<u8> = "\u{feff}<Event/>ä".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(text(&wide), "<Event/>ä");
        assert_eq!(text(&wide[2..]), "<Event/>ä");
        assert_eq!(text(b"Access is denied."), "Access is denied.");
    }

    /// On real Windows (the Quality checks run there): its own logs can be read and are understood.
    #[cfg(windows)]
    #[tokio::test]
    async fn reads_the_logs_of_this_computer() {
        let now = Local::now();
        let events = read("System", now - Time::days(3650), now, true, 100).await;
        assert!(!events.is_empty(), "no event read");
        assert!(events.iter().all(|e| !e.from.is_empty() && e.id > 0 && e.at <= now), "{events:?}");
        assert!(events.iter().filter(|e| !e.message.is_empty()).count() * 2 > events.len(), "most have words: {events:?}");
        lines(&events).iter().for_each(|l| println!("{l:?}"));
        assert!(all(30).await.contains("==== System: "));
    }
}
