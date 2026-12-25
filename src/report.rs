//! One file with everything that helps when GAZE has trouble on a computer nobody can look at: the log, the computer,
//! the settings, the cameras, the drives, and what Windows noticed. The owner makes it on the Logs page, can look into
//! it (plain texts in a ZIP), and sends it to whoever helps.
//!
//! Nothing secret is in it: every line goes through `hide.rs` once more (the log of an older GAZE hid less), and email
//! addresses are shortened.

use crate::clock::Local;
use crate::manager::Manager;
use std::borrow::Cow;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const READ_ME: &str = "GAZE report
===========

Everything here is plain text: open it and see for yourself before you send it to anyone.

computer.txt   what GAZE runs on: Windows, processor, graphics card and driver, drives, network
settings.txt   the settings that are not the usual ones
cameras.txt    how every camera is doing right now
drives.txt     the health of the drives, if GAZE can read it
windows.txt    what Windows itself noted as a warning or an error in the last 7 days
log            GAZE's log, the newest file is nvr.log; the watchdog's log, if you use it

Not in it: passwords, tokens, stream keys, webhook addresses (**** stands in their place), recordings, pictures, faces.
In it, because it is needed to find a fault: the names of your cameras and accounts, addresses in your home network, the
names of folders, and when GAZE saw what.
";

/// Make it, as a ZIP in the data folder's `tmp` (the caller sends it and takes it away). `cameras`: their state, as the
/// page gets it.
pub async fn make(mgr: &Arc<Manager>, cameras: serde_json::Value) -> anyhow::Result<PathBuf> {
    let windows = if cfg!(windows) { crate::winlog::all(7).await } else { String::new() };
    let computer = crate::computer::facts(mgr).await;
    let settings = crate::computer::settings(&mgr.config()).join("\n");
    let drives = serde_json::to_string_pretty(&crate::smart::overview())?;
    let mut cams = String::new();
    for c in cameras.as_array().into_iter().flatten() {
        cams += &format!("==== {} ====\n{}\n\n", c["name"].as_str().unwrap_or_default(), serde_json::to_string_pretty(c)?);
    }
    let texts =
        vec![("READ ME.txt", READ_ME.to_string()), ("computer.txt", computer), ("settings.txt", settings), ("cameras.txt", cams), ("drives.txt", drives), ("windows.txt", windows)];
    let mut logs = crate::logs::buffer().files();
    let watchdog = crate::watchdog_ctl::dir(&mgr.data_dir);
    logs.extend(["watchdog.log", "watchdog.log.1"].map(|n| watchdog.join(n)).into_iter().filter(|p| p.exists()));
    let to = mgr.data_dir.join("tmp").join(format!("report-{}.zip", Local::now().format("%Y%m%d%H%M%S%3f")));
    tokio::task::spawn_blocking(move || {
        crate::logs::flush();
        write(&to, &texts, &logs).map(|()| to)
    })
    .await?
}

fn write(to: &Path, texts: &[(&str, String)], logs: &[PathBuf]) -> anyhow::Result<()> {
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut z = zip::ZipWriter::new(BufWriter::new(std::fs::File::create(to)?));
    let packed = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, text) in texts.iter().filter(|(_, t)| !t.is_empty()) {
        z.start_file(*name, packed)?;
        for line in text.lines() {
            write!(z, "{}\r\n", clean(line))?;
        }
    }
    for log in logs {
        let Ok(file) = std::fs::File::open(log) else { continue };
        z.start_file(format!("log/{}", log.file_name().unwrap_or_default().to_string_lossy()), packed)?;
        let mut from = BufReader::new(file);
        let mut line = Vec::new();
        while from.read_until(b'\n', &mut line)? > 0 {
            write!(z, "{}\r\n", clean(String::from_utf8_lossy(&line).trim_end()))?;
            line.clear();
        }
    }
    z.finish()?.flush()?;
    Ok(())
}

/// A line without anything that is nobody else's business.
fn clean(line: &str) -> Cow<'_, str> {
    match crate::hide::text(line) {
        Cow::Borrowed(l) => emails(l),
        Cow::Owned(l) => Cow::Owned(emails(&l).into_owned()),
    }
}

/// "someone@example.com" → "s…@example.com".
fn emails(line: &str) -> Cow<'_, str> {
    let of_name = |c: char| c.is_alphanumeric() || "._%+-".contains(c);
    let mut out = String::new();
    let mut done = 0;
    for (at, _) in line.match_indices('@') {
        let name = line[done..at].len() - line[done..at].trim_end_matches(of_name).len();
        let host = line[at + 1..].find(|c: char| !c.is_alphanumeric() && c != '.' && c != '-').map_or(line.len(), |n| at + 1 + n);
        // (Not the login of an address: "admin@10.0.0.5".)
        let is_name = line[at + 1..host].trim_end_matches('.').rsplit_once('.').is_some_and(|(_, end)| end.len() >= 2 && end.chars().all(char::is_alphabetic));
        if name == 0 || !is_name {
            continue;
        }
        out += &line[done..at - name];
        out.extend(line[at - name..].chars().next());
        out.push('…');
        done = at;
    }
    if done == 0 { Cow::Borrowed(line) } else { Cow::Owned(out + &line[done..]) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn shortens_email_addresses_only() {
        assert_eq!(emails("sent to some.one@example.com, and to b@mail.example.org."), "sent to s…@example.com, and to b…@mail.example.org.");
        for same in ["rtsp://admin:****@10.0.0.5:554/live", "rtsp://admin@10.0.0.5/live", "[hevc @ 0x55d1] error", "a @ b", "@", "x@"] {
            assert_eq!(emails(same), same);
        }
        assert_eq!(emails("Ünal.ö@bücher.de"), "Ü…@bücher.de");
    }

    #[test]
    fn a_report_holds_everything_but_secrets() {
        let dir = std::env::temp_dir().join(format!("gaze-report-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        crate::hide::know(["report-secret-1".to_string()]);
        let log = dir.join("nvr.log");
        std::fs::write(&log, b"2026-12-25 10:00:00 INFO   mail to someone@example.com with report-secret-1\n    \xff broken letters\n").unwrap();
        let to = dir.join("tmp").join("r.zip");
        write(&to, &[("READ ME.txt", READ_ME.into()), ("settings.txt", "password = report-secret-1".into()), ("windows.txt", String::new())], &[log, dir.join("not there")])
            .unwrap();
        let mut z = zip::ZipArchive::new(std::fs::File::open(&to).unwrap()).unwrap();
        let mut names: Vec<String> = (0..z.len()).map(|i| z.by_index(i).unwrap().name().unwrap().to_string()).collect();
        names.sort();
        assert_eq!(names, ["READ ME.txt", "log/nvr.log", "settings.txt"]);
        let mut text = String::new();
        for n in names {
            z.by_name(&n).unwrap().read_to_string(&mut text).unwrap();
        }
        assert!(!text.contains("report-secret-1") && !text.contains("someone@"), "{text}");
        assert!(text.contains("mail to s…@example.com with ****\r\n") && text.contains("broken letters"), "{text}");
        drop(z);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
