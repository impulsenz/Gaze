//! What the programs GAZE uses (ffmpeg, go2rtc, PowerShell …) said when they failed.
//!
//! The caller says in a few words what didn't work; why it didn't on this computer (a driver, an antivirus, a file that
//! is missing, an old processor) is in the program's own words. So everything about a failure goes into the log at the
//! detail level: the command, how it ended and after how long, and what it said.
//!
//! * `output`: run a program to its end.
//! * `start`: one that runs for long. `Said` keeps its first and last lines, `Said::over` says how it ended.

use crate::load::SpawnTied;
use crate::sync::MutexExt;
use anyhow::{Context, Result, bail};
use std::collections::VecDeque;
use std::process::{ExitStatus, Output, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tracing::debug;

/// Run a program to its end, `longest` at most; what goes wrong is logged with everything about it.
pub async fn output(cmd: &mut Command, longest: Duration) -> Result<Output> {
    run(cmd, None, longest, |s| s.success()).await
}

/// The same for a program with its own idea of a good end (`fine`).
pub async fn output_unless(cmd: &mut Command, longest: Duration, fine: impl Fn(ExitStatus) -> bool) -> Result<Output> {
    run(cmd, None, longest, fine).await
}

/// The same for a program that is given its `input` on the usual way in.
pub async fn output_of(cmd: &mut Command, input: &[u8], longest: Duration) -> Result<Output> {
    run(cmd.stdin(Stdio::piped()), Some(input), longest, |s| s.success()).await
}

async fn run(cmd: &mut Command, input: Option<&[u8]>, longest: Duration, fine: impl Fn(ExitStatus) -> bool) -> Result<Output> {
    let said = Said::of(cmd.as_std(), "");
    let mut child = cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true).spawn().map_err(|e| said.not_started(e))?;
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let (mut to_in, mut from_out, mut from_err) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    let to_the_end = async {
        let i = async {
            if let (Some(to), Some(input)) = (to_in.as_mut(), input) {
                let _ = to.write_all(input).await;
            }
            drop(to_in.take()); // (That was all.)
        };
        let a = async {
            if let Some(s) = from_out.as_mut() {
                let _ = s.read_to_end(&mut out).await;
            }
        };
        let b = async {
            if let Some(s) = from_err.as_mut() {
                let _ = s.read_to_end(&mut err).await;
            }
        };
        tokio::join!(i, a, b);
        child.wait().await
    };
    let status = tokio::time::timeout(longest, to_the_end).await;
    let ok = matches!(&status, Ok(Ok(s)) if fine(*s));
    if !ok {
        // (Some say on the usual way out what went wrong; not a picture.)
        let text = if err.trim_ascii().is_empty() && out.len() < 20_000 { &out } else { &err };
        String::from_utf8_lossy(text).lines().for_each(|l| said.add(l));
    }
    match status {
        Err(_) => {
            debug!(detail = said.report(), "{} was stopped: not done after {}", said.who, crate::load::in_words(longest));
            bail!("timed out")
        }
        Ok(Err(e)) => Err(e).with_context(|| format!("could not run {}", said.program)),
        Ok(Ok(status)) => {
            if !ok {
                said.log_end(status);
            }
            Ok(Output { status, stdout: out, stderr: err })
        }
    }
}

/// The same for a program run outside tokio (no time limit: only for ones that are known to end).
pub fn output_blocking(cmd: &mut std::process::Command) -> std::io::Result<Output> {
    let said = Said::of(cmd, "");
    let o = cmd.output().inspect_err(|e| said.log_not_started(e))?;
    if !o.status.success() {
        let text = if o.stderr.trim_ascii().is_empty() { &o.stdout } else { &o.stderr };
        String::from_utf8_lossy(text).lines().for_each(|l| said.add(l));
        said.log_end(o.status);
    }
    Ok(o)
}

/// Start a program that runs for long (and ends with GAZE), `what` it is for: "[Garage] live view". What it says on its
/// error output is to be listened to (`Said::listen`), or given line by line to `Said::add`.
pub fn start(cmd: &mut Command, what: &str) -> Result<(Child, Arc<Said>)> {
    let said = Said::of(cmd.as_std(), what);
    let child = cmd.spawn_tied().map_err(|e| said.not_started(e))?;
    debug!(detail = said.command, "{} started", said.who);
    Ok((child, said))
}

/// The same for one that is used outside tokio.
pub fn start_blocking(cmd: &mut std::process::Command, what: &str) -> Result<(std::process::Child, Arc<Said>)> {
    let said = Said::of(cmd, what);
    let child = cmd.spawn_tied().map_err(|e| said.not_started(e))?;
    debug!(detail = said.command, "{} started", said.who);
    Ok((child, said))
}

/// What a running program has said: its first lines (the cause is often there) and its last ones.
pub struct Said {
    path: std::path::PathBuf,
    program: String,
    /// The program and what it is for: "[Garage] live view: ffmpeg".
    who: String,
    command: String,
    started: Instant,
    lines: Mutex<Lines>,
    /// Why GAZE gave it no more to do, and the circumstances.
    cut_off: OnceLock<(&'static str, String)>,
    /// Reads its error output.
    listener: Mutex<Option<Listener>>,
}

enum Listener {
    Task(tokio::task::JoinHandle<()>),
    Thread(std::thread::JoinHandle<()>),
}

#[derive(Default)]
struct Lines {
    first: Vec<String>,
    last: VecDeque<String>,
    between: u64,
}

const FIRST: usize = 12;
const LAST: usize = 30;
const LONGEST_LINE: usize = 600;

/// A program that has said its last (its output ended) gets this long to end.
const TO_END: Duration = Duration::from_secs(1);

impl Said {
    fn of(cmd: &std::process::Command, what: &str) -> Arc<Said> {
        let path = std::path::PathBuf::from(cmd.get_program());
        let program = path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let who = if what.is_empty() { program.clone() } else { format!("{what}: {program}") };
        Arc::new(Said {
            path,
            program,
            who,
            command: command_line(cmd),
            started: Instant::now(),
            lines: Default::default(),
            cut_off: OnceLock::new(),
            listener: Default::default(),
        })
    }

    fn log_not_started(&self, e: &std::io::Error) {
        // (A bare name is looked for in many places.)
        let why = if self.path.is_absolute() { crate::oswhy::file(e, &self.path) } else { e.to_string() };
        debug!(detail = self.command, "{} couldn't be started: {why}", self.who);
    }

    fn not_started(&self, e: std::io::Error) -> anyhow::Error {
        self.log_not_started(&e);
        // (Easily chosen in the settings, and Windows only says "Access is denied".)
        let more = if self.path.is_dir() { format!(": {} is a folder", self.path.display()) } else { String::new() };
        anyhow::Error::new(e).context(format!("could not run {}{more}", self.program))
    }

    pub fn add(&self, line: &str) {
        let line = line.trim_end();
        if line.trim().is_empty() {
            return;
        }
        let line = match line.char_indices().nth(LONGEST_LINE) {
            Some((i, _)) => format!("{}…", &line[..i]),
            None => line.to_string(),
        };
        let mut l = self.lines.locked();
        if l.first.len() < FIRST {
            l.first.push(line);
            return;
        }
        l.last.push_back(line);
        if l.last.len() > LAST {
            l.last.pop_front();
            l.between += 1;
        }
    }

    /// Keep what it says from now on (its `stderr`).
    pub fn listen(self: &Arc<Self>, from: Option<impl AsyncRead + Unpin + Send + 'static>) {
        let (Some(from), me) = (from, self.clone()) else { return };
        let task = tokio::spawn(async move {
            let mut from = BufReader::new(from);
            let mut line = Vec::new();
            while matches!(from.read_until(b'\n', &mut line).await, Ok(n) if n > 0) {
                me.add(&String::from_utf8_lossy(&line));
                line.clear();
            }
        });
        *self.listener.locked() = Some(Listener::Task(task));
    }

    /// The same outside tokio.
    pub fn listen_blocking(self: &Arc<Self>, from: Option<impl std::io::Read + Send + 'static>) {
        use std::io::BufRead;
        let (Some(from), me) = (from, self.clone()) else { return };
        let thread = std::thread::spawn(move || {
            let mut from = std::io::BufReader::new(from);
            let mut line = Vec::new();
            while matches!(from.read_until(b'\n', &mut line), Ok(n) if n > 0) {
                me.add(&String::from_utf8_lossy(&line));
                line.clear();
            }
        });
        *self.listener.locked() = Some(Listener::Thread(thread));
    }

    /// It gets no more to do: why, and the circumstances. (It ends well then, and has nothing to say about that itself.)
    pub fn cut_off(&self, why: &'static str, how: &str) {
        let _ = self.cut_off.set((why, how.into()));
    }

    pub fn was_cut_off(&self) -> Option<&(&'static str, String)> {
        self.cut_off.get()
    }

    /// All that is kept of it.
    pub fn text(&self) -> String {
        let l = self.lines.locked();
        l.first.iter().chain(&l.last).map(String::as_str).collect::<Vec<_>>().join("\n")
    }

    /// The line that most likely says what went wrong.
    pub fn first_error(&self) -> String {
        crate::ffmpeg::first_error(self.text().as_bytes())
    }

    /// Its output has ended, or it doesn't answer any more: see how it ends (it is ended if it doesn't by itself), and
    /// log that with all it said. Returns what went wrong, in short; nothing when it ended the way it should.
    pub async fn over(&self, child: &mut Child) -> Option<String> {
        let status = self.end(child).await;
        self.log_over(status)
    }

    /// Only that: how it ended (`None`: it had to be ended), once all it said is in.
    pub async fn end(&self, child: &mut Child) -> Option<ExitStatus> {
        let status = tokio::time::timeout(TO_END, child.wait()).await.ok().and_then(Result::ok);
        if status.is_none() {
            let _ = child.kill().await;
        }
        let listener = self.listener.locked().take();
        match listener {
            Some(Listener::Task(t)) => drop(tokio::time::timeout(TO_END, t).await),
            // (The caller reads it: its last lines may still be on their way.)
            _ => tokio::time::sleep(Duration::from_millis(100)).await,
        }
        status
    }

    /// The same outside tokio.
    pub fn over_blocking(&self, child: &mut std::process::Child) -> Option<String> {
        let until = Instant::now() + TO_END;
        let status = loop {
            match child.try_wait() {
                Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(20)),
                s => break s.ok().flatten(),
            }
        };
        if status.is_none() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let listener = self.listener.locked().take();
        if let Some(Listener::Thread(t)) = listener {
            let _ = t.join();
        }
        self.log_over(status)
    }

    fn log_over(&self, status: Option<ExitStatus>) -> Option<String> {
        let (why, cut_off) = (self.first_error(), self.was_cut_off());
        match status {
            Some(s) if !s.success() || !why.is_empty() || cut_off.is_some() => self.log_end(s),
            Some(_) => {}
            None => debug!(detail = self.report(), "{} had to be stopped", self.who),
        }
        match status {
            // (That is what ended it, whatever else it said.)
            _ if cut_off.is_some() => cut_off.map(|(why, _)| why.to_string()),
            Some(s) if s.success() => None,
            _ if !why.is_empty() => Some(why),
            Some(s) => Some(format!("{} {}", self.program, ended(s))),
            None => Some(format!("{} stopped answering", self.program)),
        }
    }

    /// Everything about it, for the detail of a line in the log.
    pub fn report(&self) -> String {
        let l = self.lines.locked();
        let mut s = format!("after {}, command: {}\n", crate::load::in_words(self.started.elapsed()), self.command);
        if let Some((_, how)) = self.was_cut_off() {
            s += &format!("it was cut off: {how}\n");
        }
        if l.first.is_empty() {
            s += "it said nothing";
        } else {
            s += "it said:\n";
            s += &l.first.join("\n");
            if l.between > 0 {
                s += &format!("\n… ({} more lines) …", l.between);
            }
            for x in &l.last {
                s.push('\n');
                s += x;
            }
        }
        s
    }

    /// Log (at the detail level) that it ended, and all it said.
    pub fn log_end(&self, status: ExitStatus) {
        let why = self.first_error();
        debug!(detail = self.report(), "{} {}{}", self.who, ended(status), if why.is_empty() { String::new() } else { format!(": {why}") });
    }
}

/// How a command would be typed, without what is secret in it.
pub fn command_line(cmd: &std::process::Command) -> String {
    let word = |w: &std::ffi::OsStr| {
        let w = w.to_string_lossy();
        // (A whole script given as one word: its start is enough.)
        let w = match w.char_indices().nth(400) {
            Some((i, _)) => format!("{}…", w[..i].replace(['\r', '\n'], " ")),
            None => w.into_owned(),
        };
        if w.is_empty() || w.contains([' ', '\t', '"', '&', '|', '(']) { format!("\"{}\"", w.replace('"', "\\\"")) } else { w }
    };
    let words: Vec<String> = std::iter::once(cmd.get_program()).chain(cmd.get_args()).map(word).collect();
    crate::hide::text(&words.join(" ")).into_owned()
}

/// "ended with code 1", with what is known about the code.
pub fn ended(status: ExitStatus) -> String {
    match status.code() {
        Some(0) => "ended by itself".into(),
        Some(c) => match (shown_code(c), meaning(c)) {
            (code, Some(m)) => format!("ended with code {code} ({m})"),
            (code, None) => format!("ended with code {code}"),
        },
        None => format!("was ended ({status})"),
    }
}

/// Windows' own codes are written in hexadecimal.
fn shown_code(c: i32) -> String {
    if (c as u32) >> 28 == 0xC || (c as u32) >> 28 == 0x4 { format!("0x{:08X}", c as u32) } else { c.to_string() }
}

/// What an exit code means: Windows' (a program that crashed or couldn't start), and ffmpeg's (an error code with a
/// minus in front).
pub fn meaning(c: i32) -> Option<String> {
    let windows = match c as u32 {
        0xC000_0005 => "it crashed: it used memory that isn't its own; often a graphics driver",
        0xC000_0135 => "a DLL it needs is missing",
        0xC000_0139 => "a DLL it needs is of another version",
        0xC000_007B => "a DLL or the program itself is damaged, or for another kind of processor",
        0xC000_0142 => "a DLL it needs couldn't start",
        0xC000_001D => "the processor doesn't know one of its instructions: too old for this build",
        0xC000_0017 | 0xC000_012D => "Windows had no memory left for it",
        0xC000_0022 => "access was denied: an antivirus or a policy",
        0xC000_00FD => "it crashed: too deep a recursion",
        0xC000_0374 => "it crashed: its memory was damaged",
        0xC000_0409 => "it stopped itself after a fault",
        0xC000_013A => "it was closed: Ctrl+C, signing out or shutting down",
        0xC000_0006 => "its file couldn't be read any more: the drive or the network",
        0x4000_001F | 0x4001_0004 => "it was stopped by another program",
        0xC000_0428 | 0xC0E9_0002 => "Windows doesn't trust its signature",
        _ => "",
    };
    if !windows.is_empty() {
        return Some(windows.into());
    }
    if c >= 0 {
        return None;
    }
    // ffmpeg: four letters, or the number of the system's error.
    let n = c.unsigned_abs();
    let tag = n.to_le_bytes();
    let own = match &tag {
        b"INDA" => "the data isn't what it should be",
        b"EOF " => "the end was reached",
        b"EXIT" => "it was told to stop",
        b"EXTL" | b"EXT " => "a library in it failed",
        b"UNKN" => "an unknown error",
        b"BUG!" | b"BUG " => "a fault in ffmpeg",
        [0xF8, b'D', b'E', b'C'] => "it has no decoder for this",
        [0xF8, b'E', b'N', b'C'] => "it has no such encoder",
        [0xF8, b'D', b'E', b'M'] => "it doesn't know this kind of file",
        [0xF8, b'P', b'R', b'O'] => "it doesn't know this kind of address",
        [0xF8, b'S', b'T', b'R'] => "there is no such stream",
        [0xF8, b'F', b'I', b'L'] => "it has no such filter",
        [0xF8, b'O', b'P', b'T'] => "it doesn't know an option",
        [0xF8, b'4', b'0', b'0'] => "the camera answered 400 Bad Request",
        [0xF8, b'4', b'0', b'1'] => "the camera answered 401 Unauthorized",
        [0xF8, b'4', b'0', b'3'] => "the camera answered 403 Forbidden",
        [0xF8, b'4', b'0', b'4'] => "the camera answered 404 Not Found",
        [0xF8, b'4', b'X', b'X'] => "the camera answered with an error of the kind 4xx",
        [0xF8, b'5', b'X', b'X'] => "the camera answered with an error of the kind 5xx",
        _ => match n {
            1 => "not permitted",
            2 => "no such file",
            5 => "reading or writing failed",
            11 => "nothing there yet",
            12 => "not enough memory",
            13 => "access denied",
            17 => "it is there already",
            22 => "a value it can't use",
            28 => "the drive is full",
            32 => "the other end closed the connection",
            40 => "not possible with this one",
            // (The numbers of Windows' C library.)
            106 => "the connection was given up",
            107 => "the connection was refused",
            108 => "the connection was reset by the other end",
            110 => "there is no way to that address",
            118 => "there is no way to that network",
            138 => "no answer in time",
            _ if n >= 10_000 => crate::oswhy::meaning(n as i32).unwrap_or_default(),
            _ => "",
        },
    };
    (!own.is_empty()).then(|| own.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_what_an_exit_code_means() {
        assert_eq!((shown_code(1), meaning(1)), ("1".into(), None));
        assert_eq!(shown_code(-1073741515), "0xC0000135");
        assert_eq!(meaning(-1073741515).unwrap(), "a DLL it needs is missing");
        assert_eq!((shown_code(-1094995529), meaning(-1094995529).unwrap().as_str()), ("-1094995529".into(), "the data isn't what it should be"));
        assert_eq!(meaning(-825242872).unwrap(), "the camera answered 401 Unauthorized");
        assert_eq!((shown_code(-138), meaning(-138).unwrap().as_str()), ("-138".into(), "no answer in time"));
        assert_eq!(meaning(-10061).unwrap(), "the device answered, but nothing listens on that port");
        assert_eq!(meaning(-77), None);
        assert_eq!((meaning(i32::MIN), meaning(0)), (None, None));
    }

    #[test]
    fn writes_a_command_without_its_secrets() {
        let mut c = std::process::Command::new("/usr/bin/ffmpeg");
        c.args(["-i", "rtsp://admin:pw@10.0.0.5/s1?a=1&b=2", "-metadata", "title=My \"door\"", ""]);
        assert_eq!(command_line(&c), "/usr/bin/ffmpeg -i \"rtsp://admin:****@10.0.0.5/s1?a=1&b=2\" -metadata \"title=My \\\"door\\\"\" \"\"");
        let mut p = std::process::Command::new("powershell");
        p.args(["-Command", &format!("$a = 1\n{}", "x".repeat(5000))]);
        let line = command_line(&p);
        assert!(line.len() < 450 && line.starts_with("powershell -Command \"$a = 1 xxx") && line.ends_with("x…\""), "{line}");
    }

    #[test]
    fn keeps_the_first_and_the_last_lines() {
        let s = Said::of(&std::process::Command::new("ffmpeg.exe"), "[Garage] live view");
        assert_eq!((s.program.as_str(), s.who.as_str()), ("ffmpeg", "[Garage] live view: ffmpeg"));
        assert!(s.report().contains("command: ffmpeg.exe\nit said nothing"), "{}", s.report());
        s.add("  \n");
        for i in 1..=100 {
            s.add(&format!("[hevc @ 0x55d1c0a4] line {i}\r\n"));
        }
        let r = s.report();
        assert!(
            r.contains("it said:\n[hevc @ 0x55d1c0a4] line 1\n") && r.contains(" line 12\n… (58 more lines) …\n[hevc @ 0x55d1c0a4] line 71\n") && r.ends_with(" line 100"),
            "{r}"
        );
        assert_eq!(s.first_error(), "line 1");
        s.add(&"é".repeat(5000));
        assert!(s.report().ends_with("é…"));
        let s = Said::of(&std::process::Command::new("go2rtc.exe"), "cameras");
        s.add("10:11:12.345 INF [api] listen addr=127.0.0.1:11984");
        assert_eq!(s.first_error(), "");
        s.add("panic: runtime error: index out of range [3] with length 3");
        assert_eq!(s.first_error(), "panic: runtime error: index out of range [3] with length 3");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn runs_a_program_to_its_end() {
        let sh = |script: &str| {
            let mut c = Command::new("sh");
            c.args(["-c", script]);
            c
        };
        let o = output(&mut sh("echo out; echo err >&2; exit 3"), Duration::from_secs(10)).await.unwrap();
        assert_eq!((o.status.code(), o.stdout.as_slice(), o.stderr.as_slice()), (Some(3), &b"out\n"[..], &b"err\n"[..]));
        assert_eq!(ended(o.status), "ended with code 3");
        assert_eq!(output(&mut sh("sleep 5"), Duration::from_millis(100)).await.unwrap_err().to_string(), "timed out");
        assert_eq!(output(&mut Command::new("/no/such-program"), Duration::from_secs(1)).await.unwrap_err().to_string(), "could not run such-program");
        // More than a pipe holds, on both ways at once.
        let o = output(&mut sh("head -c 300000 /dev/zero; head -c 300000 /dev/zero >&2"), Duration::from_secs(10)).await.unwrap();
        assert_eq!((o.stdout.len(), o.stderr.len()), (300_000, 300_000));
        let o = output_of(&mut sh("cat; echo done >&2"), &vec![b'x'; 200_000], Duration::from_secs(10)).await.unwrap();
        assert_eq!((o.stdout.len(), o.stderr.as_slice()), (200_000, &b"done\n"[..]));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn says_how_a_running_program_ended() {
        let run = async |script: &str| {
            let mut c = Command::new("sh");
            let (mut child, said) = start(c.args(["-c", script]).stderr(Stdio::piped()).stdout(Stdio::null()), "[Garage] test").unwrap();
            said.listen(child.stderr.take());
            (said.over(&mut child).await, said.text())
        };
        assert_eq!(run("exit 0").await, (None, String::new()));
        // (It says something but ends well: a damaged picture, for example.)
        assert_eq!(run("echo hm >&2").await, (None, "hm".into()));
        assert_eq!(run("exit 4").await, (Some("sh ended with code 4".into()), String::new()));
        assert_eq!(run("echo 'no such camera' >&2; echo more >&2; exit 1").await, (Some("no such camera".into()), "no such camera\nmore".into()));
        assert_eq!(run("exec sleep 30").await, (Some("sh stopped answering".into()), String::new()));
        // (It ended well, but only because it was given no more.)
        let (mut child, said) = start(Command::new("sh").args(["-c", "exit 0"]), "[Garage] test").unwrap();
        said.cut_off("it was too slow", "a minute behind");
        assert_eq!(said.over(&mut child).await.as_deref(), Some("it was too slow"));
        assert!(said.report().ends_with("exit 0\"\nit was cut off: a minute behind\nit said nothing"), "{}", said.report());
        let mut c = std::process::Command::new("sh");
        let (mut child, said) = start_blocking(c.args(["-c", "echo gone >&2; exit 2"]).stderr(Stdio::piped()), "").unwrap();
        said.listen_blocking(child.stderr.take());
        assert_eq!(said.over_blocking(&mut child).as_deref(), Some("gone"));
        assert!(start(&mut Command::new("/no/such-program"), "x").is_err_and(|e| e.to_string() == "could not run such-program"));
        assert!(start(&mut Command::new("/usr/bin"), "x").is_err_and(|e| e.to_string() == "could not run bin: /usr/bin is a folder"));
    }
}
