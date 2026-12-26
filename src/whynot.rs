//! Why doesn't this camera give a picture? A closer look, once its connection has failed a few times in a row
//! (`relay.rs`) or Test connection didn't work: "Connection timed out" is all ffmpeg says of a camera that is off, one
//! that has another address now, a firewall, and one whose video port is switched off.
//!
//! One step after the other, until it is clear: is there anything by that name, at that address, at that port? Does it
//! speak RTSP, does it take the login, has it this stream? And can ffmpeg read it, with TCP or with UDP? Nothing is
//! changed on the camera. The answer in plain words is shown with the camera; every step goes into the log.

use crate::address::{self, parts};
use crate::camcheck;
use crate::rtsp::{self, Refused, Response, Rtsp};
use crate::sync::MutexExt;
use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

/// The same failure of the same camera is looked at once in this time, any other of it once in the second one. (Also the
/// same one, if the camera was just back when it was looked at: that said nothing about the next time.)
const AGAIN: Duration = Duration::from_secs(3600);
const ANOTHER: Duration = Duration::from_secs(600);
/// A look takes this long at most.
const LONGEST: Duration = Duration::from_secs(45);
/// Ports that tell what is at an address, besides the usual ones of cameras: a web page, file sharing (a computer), and
/// what Reolink, Dahua and XMeye have for their own apps.
const MORE_PORTS: [u16; 5] = [443, 445, 9000, 37777, 34567];

/// What a closer look came to.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Look {
    /// Why there is no picture, in plain words (read after the error), if that became clear.
    pub why: Option<String>,
    /// This time there was one.
    pub works: bool,
}

/// Look at a stream that keeps failing with this `error`, and log what is found. (Not again and again: then what the
/// last look came to.)
pub async fn look(tag: &str, url: &str, transport: &str, ffmpeg: &str, error: &str, cancel: &CancellationToken) -> Look {
    type Done = HashMap<(String, String), (Instant, Look)>;
    static DONE: Mutex<Option<Done>> = Mutex::new(None);
    // (A camera of another GAZE: what that says is about this camera alone, whichever stream.)
    let who = match crate::ffmpeg::gaze_url(url) {
        Some((there, _)) => there.split('?').next().unwrap_or_default().to_string(),
        None => address::host(url).to_string(),
    };
    let what = (who, error.to_string());
    {
        let mut done = DONE.locked();
        let done = done.get_or_insert_default();
        done.retain(|_, (at, look)| at.elapsed() < if look.works { ANOTHER } else { AGAIN });
        if let Some((_, look)) = done.get(&what) {
            return Look { works: false, ..look.clone() };
        }
        if done.iter().any(|((host, _), (at, _))| *host == what.0 && at.elapsed() < ANOTHER) {
            return Look::default();
        }
        // (Its other stream, failing the same way, needn't look as well.)
        done.insert(what.clone(), (Instant::now(), Look::default()));
    }
    let keep = |look: Option<Look>| {
        let mut done = DONE.locked();
        let done = done.get_or_insert_default();
        match look {
            Some(look) => drop(done.insert(what.clone(), (Instant::now(), look))),
            None => drop(done.remove(&what)),
        }
    };
    let (look, report) = tokio::select! {
        r = closer(url, transport, ffmpeg, error) => r,
        _ = cancel.cancelled() => {
            keep(None);
            return Look::default();
        }
    };
    keep(Some(look.clone()));
    match &look.why {
        _ if look.works => info!(detail = report, "{tag}: a closer look: this time it gives a picture"),
        Some(why) => warn!(detail = report, "{tag}: a closer look: {why}"),
        None => warn!(detail = report, "{tag}: a closer look didn't find the reason (its details say what was tried)"),
    }
    look
}

/// The look itself. → what it came to, and all its steps
pub async fn closer(url: &str, transport: &str, ffmpeg: &str, error: &str) -> (Look, String) {
    let mut s = Steps { seen: vec![format!("{} ({transport}): {error}", address::mask_url(url))], works: false };
    let why = match tokio::time::timeout(LONGEST, s.go(url, transport, ffmpeg, error)).await {
        Ok(why) => why,
        Err(_) => {
            s.note("(stopped here: it took too long)");
            None
        }
    };
    (Look { why, works: s.works }, s.seen.join("\n"))
}

struct Steps {
    seen: Vec<String>,
    works: bool,
}

/// What knocking at a port came to.
#[derive(Debug, PartialEq)]
enum Knock {
    Open,
    Refused,
    Silent,
    /// Something on this computer doesn't let it out.
    NotAllowed,
    NoWay,
    Other(String),
}

impl Steps {
    fn note(&mut self, line: impl Into<String>) {
        self.seen.push(line.into());
    }

    async fn go(&mut self, url: &str, transport: &str, ffmpeg: &str, error: &str) -> Option<String> {
        let gaze = crate::remote::way(url);
        let it = if gaze.is_some() { "the other GAZE" } else { "the camera" };
        let p = parts(gaze.as_ref().map_or(url, |g| &g.url))?; // (A file: nothing to look at.)
        let port = p.port.unwrap_or(match p.scheme.to_ascii_lowercase().as_str() {
            "http" => 80,
            "https" | "rtmps" => 443,
            "rtmp" => 1935,
            "rtsps" => 322,
            _ => 554,
        });
        let Some(ip) = self.find(p.host, port).await else {
            return Some(format!("nothing is known by the name {} in this network: give {it}'s IP address instead", p.host));
        };
        let away = self.way(ip);
        match self.knock(ip, port).await {
            Knock::Open => {}
            Knock::NotAllowed => return Some(format!("Windows, or an antivirus, doesn't let GAZE connect to {it}: allow GAZE and ffmpeg in its firewall")),
            Knock::NoWay => return Some(format!("this computer has no way to {it}'s network{}", away.unwrap_or_default())),
            answer => {
                let host = ip.to_string();
                let ports: Vec<u16> = camcheck::ports().chain(MORE_PORTS).filter(|p| *p != port).collect();
                let (open, pings) = tokio::join!(camcheck::open_ports(&host, &ports), crate::presence::pings(&host));
                let video = camcheck::video_ports(&host, &open).await;
                self.note(format!("other ports that are open: {}; answers a ping: {}", listed(&open), if pings { "yes" } else { "no" }));
                return Some(match gaze {
                    Some(_) => no_gaze_at(port, &answer, pings || !open.is_empty(), away),
                    None => at_no_port(port, &answer, &open, &video, pings, away),
                });
            }
        }
        if let Some(g) = &gaze {
            let said = crate::remote::no_video(g).await;
            self.note(format!("asked for its video: {}", said.as_deref().unwrap_or("it comes")));
            if said.is_some() {
                return said;
            }
        }
        let mut described = None;
        if let Some(t) = rtsp::Target::parse(url) {
            match self.ask(&t, error).await {
                Ok(tracks) => described = Some(tracks),
                Err(why) => return Some(why),
            }
        }
        // It should work, then. Does it?
        let first = self.try_it(ffmpeg, url, transport).await;
        let Err(failed) = first else {
            self.works = true;
            return None;
        };
        if let Some(tracks) = described {
            let other = if transport == "udp" { "tcp" } else { "udp" };
            if self.try_it(ffmpeg, url, other).await.is_ok() {
                let other = other.to_uppercase();
                return Some(format!("it works with the connection type {other}: choose {other} in the camera's settings"));
            }
            if ["453", "500 ", "503", "Not Enough Bandwidth"].iter().any(|b| failed.contains(b)) {
                return Some(BUSY.into());
            }
            return Some(format!(
                "it says it has {tracks}, but doesn't send it: start the camera again; if that doesn't help, choose H.264 for this stream in the camera's own settings"
            ));
        }
        None
    }

    /// Is there anything by this name?
    async fn find(&mut self, host: &str, port: u16) -> Option<IpAddr> {
        if let Ok(ip) = host.parse() {
            return Some(ip);
        }
        let found: Vec<IpAddr> = match tokio::time::timeout(Duration::from_secs(5), tokio::net::lookup_host((host, port))).await {
            Ok(Ok(found)) => found.map(|a| a.ip()).collect(),
            Ok(Err(e)) => {
                self.note(format!("looking up the name {host}: {e}"));
                return None;
            }
            Err(_) => {
                self.note(format!("looking up the name {host}: no answer within 5 s"));
                return None;
            }
        };
        self.note(format!("{host} is {}", found.iter().map(IpAddr::to_string).collect::<Vec<_>>().join(", ")));
        found.iter().find(|a| a.is_ipv4()).or(found.first()).copied()
    }

    /// Is it in a network of this computer? → if not, a remark about that
    fn way(&mut self, ip: IpAddr) -> Option<String> {
        let from = std::net::UdpSocket::bind(("0.0.0.0", 0)).and_then(|s| s.connect((ip, 9)).and_then(|()| s.local_addr()));
        let own: Vec<(Ipv4Addr, u8)> = if_addrs::get_if_addrs()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|i| match i.addr {
                if_addrs::IfAddr::V4(a) if !a.ip.is_link_local() => Some((a.ip, a.prefixlen)),
                _ => None,
            })
            .collect();
        let here = match ip {
            IpAddr::V4(ip) => own.iter().any(|(own, len)| same_network(*own, ip, *len)),
            IpAddr::V6(_) => true,
        };
        let networks = own.iter().filter(|(ip, _)| !ip.is_loopback()).map(|(ip, len)| format!("{ip}/{len}")).collect::<Vec<_>>().join(", ");
        let from = from.map_or_else(|e| format!("this computer finds no way to {ip}: {e}"), |a| format!("this computer goes to {ip} from {}", a.ip()));
        self.note(format!("{from} ({}; its networks: {networks})", if here { "the same network" } else { "another network" }));
        (!here).then(|| format!(" ({ip} is in another network than this computer: {networks})"))
    }

    async fn knock(&mut self, ip: IpAddr, port: u16) -> Knock {
        let started = Instant::now();
        let r = tokio::time::timeout(Duration::from_secs(4), tokio::net::TcpStream::connect((ip, port))).await;
        let k = match &r {
            Ok(Ok(_)) => Knock::Open,
            Ok(Err(e)) => match e.kind() {
                ErrorKind::ConnectionRefused => Knock::Refused,
                ErrorKind::PermissionDenied => Knock::NotAllowed,
                ErrorKind::NetworkUnreachable => Knock::NoWay,
                ErrorKind::TimedOut | ErrorKind::HostUnreachable => Knock::Silent,
                _ => Knock::Other(e.to_string()),
            },
            Err(_) => Knock::Silent,
        };
        let said = match r {
            Ok(Ok(_)) => "open".to_string(),
            Ok(Err(e)) => e.to_string(),
            Err(_) => "no answer".to_string(),
        };
        self.note(format!("port {port}: {said} (after {})", crate::load::in_words(started.elapsed())));
        k
    }

    /// Ask the camera about this stream. → what it holds, or why there is nothing to be had
    async fn ask(&mut self, t: &rtsp::Target, error: &str) -> Result<String, String> {
        // Who is it, and how does it want to be signed in to?
        let mut wants = Vec::new();
        let first = async {
            let mut c = Rtsp::connect(t.clone(), None).await?;
            let o = c.ask("OPTIONS", &t.url, &[]).await?;
            let d = c.ask("DESCRIBE", &t.url, &[("Accept", "application/sdp")]).await;
            anyhow::Ok((o, d))
        };
        match first.await {
            Ok((o, d)) => {
                self.note(format!("OPTIONS: {}", answer(&o)));
                match d {
                    Ok(d) => {
                        wants = d.headers("www-authenticate").map(challenge).collect();
                        self.note(format!(
                            "DESCRIBE without a login: {}{}",
                            answer(&d),
                            if wants.is_empty() { String::new() } else { format!("; it wants {}", wants.join(" or ")) }
                        ));
                    }
                    Err(e) => self.note(format!("DESCRIBE without a login: {e:#}")),
                }
            }
            Err(e) => {
                self.note(format!("OPTIONS: {e:#}"));
                return Err(format!(
                    "port {} is open, but what is there gives no answer to a video request ({e:#}): it is another port that has the video, or the camera has to be started again",
                    t.port
                ));
            }
        }
        let refused_ffmpeg = error.contains("401") || error.contains("Unauthorized");
        let r = async { Rtsp::connect(t.clone(), None).await?.describe(&t.url).await }.await;
        let d = match r {
            Ok(d) => d,
            Err(e) => {
                self.note(format!("DESCRIBE with the login: {e:#}"));
                return Err(match e.downcast_ref::<Refused>() {
                    Some(r) if r.missing => "it wants a user name and a password: put them into the camera's settings".into(),
                    Some(_) => format!(
                        "it doesn't take this user name and password (it asks for {}): many cameras have an account of its own for the video, to be made in the camera's app (called RTSP, ONVIF or camera account)",
                        if wants.is_empty() { "a login".into() } else { wants.join(" or ") }
                    ),
                    None => format!("it hangs up when it is asked for this stream ({e:#}): it may have no stream at this address, or has to be started again"),
                });
            }
        };
        self.note(format!("DESCRIBE with the login: {}", answer(&d)));
        match d.status {
            200 => {}
            404 | 454 => return Err(format!("it has no stream at this address (it answers {}): press Find the streams in the camera's settings", d.said())),
            403 => return Err(format!("it doesn't let this account have the video (it answers {}): give the account that right in the camera's own settings", d.said())),
            453 | 500 | 503 => return Err(BUSY.into()),
            _ => return Err(format!("it answers {} when it is asked for this stream", d.said())),
        }
        let tracks = tracks(&d.body);
        self.note(format!("it has {}:\n{}", if tracks.is_empty() { "nothing" } else { &tracks }, crate::logs::shortened(d.body.trim().to_string(), 2000)));
        let video = camcheck::video(&d.body);
        if video.is_empty() {
            return Err(format!("there is no video at this address{}", if tracks.is_empty() { String::new() } else { format!(", only {tracks}") }));
        }
        if !video.iter().any(|v| ["H264", "H265", "MP4V-ES"].contains(&v.as_str())) {
            return Err(format!("its video is {}, which GAZE can't record: choose H.264 or H.265 in the camera's own settings", video.join(", ")));
        }
        if refused_ffmpeg {
            return Err(format!(
                "the user name and password are right, but the video program (ffmpeg) can't sign in the way it asks for, {}: get a newer ffmpeg, or choose MD5 or \"digest/basic\" for RTSP in the camera's own settings",
                if wants.is_empty() { "which it didn't say".into() } else { wants.join(" or ") }
            ));
        }
        Ok(tracks)
    }

    /// One try with ffmpeg telling all it can. → what went wrong
    async fn try_it(&mut self, ffmpeg: &str, url: &str, transport: &str) -> Result<(), String> {
        let started = Instant::now();
        let mut cmd = crate::load::cmd(ffmpeg);
        cmd.args(["-hide_banner", "-nostdin", "-nostats", "-loglevel", "level+debug"])
            .args(crate::ffmpeg::input_args(ffmpeg, url, transport).await)
            .args(["-map", "0:v:0", "-c", "copy", "-frames:v", "25", "-f", "null", "-"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let (mut child, _) = crate::ran::start(&mut cmd, "a closer look").map_err(|e| format!("{e:#}"))?;
        let mut said = Vec::new();
        let status = async {
            if let Some(mut err) = child.stderr.take() {
                let _ = err.read_to_end(&mut said).await;
            }
            child.wait().await
        };
        let status = tokio::time::timeout(Duration::from_secs(14), status).await.ok().and_then(Result::ok);
        let said = String::from_utf8_lossy(&said);
        let mut why = None;
        let mut lines = Vec::new();
        for line in said.lines() {
            // (First it takes its own command apart.)
            if line.contains("Opening an input file") {
                lines.clear();
            }
            let (level, msg) = crate::ffmpeg::level_of(line);
            if matches!(level, "error" | "fatal" | "panic") {
                crate::ffmpeg::keep_error(&mut why, address::redact(&crate::ffmpeg::clean_line(&msg), url));
            }
            lines.push(line);
        }
        let r = match status {
            Some(s) if s.success() => Ok(()),
            Some(s) => Err(why.unwrap_or_else(|| crate::ran::ended(s))),
            None => Err(why.unwrap_or_else(|| "nothing came within 14 s".into())),
        };
        self.note(format!(
            "ffmpeg with {}: {} (after {})\n{}",
            transport.to_uppercase(),
            r.as_ref().map_or_else(String::as_str, |()| "it gets video"),
            crate::load::in_words(started.elapsed()),
            crate::logs::shortened(lines.join("\n"), 5000)
        ));
        r
    }
}

const BUSY: &str = "it is busy: too many apps or recorders have its picture open at once, or it has to be started again";

/// The port of another GAZE doesn't let anyone in. (`there`: something else at that address answers.)
fn no_gaze_at(port: u16, answer: &Knock, there: bool, away: Option<String>) -> String {
    let away = away.unwrap_or_default();
    match answer {
        Knock::Refused => format!("its computer is on, but no GAZE is at port {port}: it isn't running there, or has another port now{away}"),
        Knock::Other(e) => format!("connecting to it fails on this computer: {e}{away}"),
        _ if there => format!("its computer is on, but GAZE doesn't answer at port {port}: it isn't running, or the firewall there lets nobody in{away}"),
        _ => format!("nothing answers at its address: the computer there is off or has another address now, or the way to it (internet, VPN) is interrupted{away}"),
    }
}

/// The video port doesn't let anyone in: what does the rest of that address say?
fn at_no_port(port: u16, answer: &Knock, open: &[u16], video: &[u16], pings: bool, away: Option<String>) -> String {
    let away = away.unwrap_or_default();
    if let Some(p) = video.first() {
        return format!("its video is on port {p}, not on {port}: change the port in the camera's address");
    }
    if open.iter().any(|p| *p != 445) {
        return match answer {
            Knock::Refused => format!("the camera is on, but its video port {port} is closed: RTSP (sometimes called ONVIF) has to be switched on in the camera's app or web page"),
            _ => format!("the camera is on, but its video port {port} doesn't answer: RTSP (sometimes called ONVIF) is switched off in it, or a firewall is in the way"),
        };
    }
    if open.contains(&445) {
        return "a computer has this address, not a camera: the camera has another one now".into();
    }
    match answer {
        Knock::Refused => {
            format!("something is at this address, but it has no port open that a camera has: the camera is still starting, or something else has its address now{away}")
        }
        Knock::Other(e) => format!("connecting to the camera fails on this computer: {e}{away}"),
        _ if pings => {
            format!("something is at this address, but it lets nobody in: the camera is still starting, a firewall is in the way, or something else has its address now{away}")
        }
        _ => format!("nothing answers at this address: the camera is off, has lost its network (Wi-Fi, cable), or has another address now{away}"),
    }
}

fn same_network(a: Ipv4Addr, b: Ipv4Addr, len: u8) -> bool {
    let mask = u32::MAX.checked_shl(32 - len.min(32) as u32).unwrap_or(0);
    a.to_bits() & mask == b.to_bits() & mask
}

fn listed(ports: &[u16]) -> String {
    if ports.is_empty() { "none".into() } else { ports.iter().map(u16::to_string).collect::<Vec<_>>().join(", ") }
}

/// "200 OK, Server: Hipcam RealServer/V1.0, Public: OPTIONS, DESCRIBE …"
fn answer(r: &Response) -> String {
    let more = ["Server", "Public", "Content-Base"].into_iter().filter_map(|h| r.header(h).map(|v| format!(", {h}: {v}")));
    std::iter::once(r.said()).chain(more).collect()
}

/// The kind of sign-in a camera asks for: `Digest SHA-256 at "IP Camera(C1234)"`.
fn challenge(h: &str) -> String {
    let kind = h.split_whitespace().next().unwrap_or("?");
    let how = rtsp::param(h, "algorithm").map(|a| format!(" {a}")).unwrap_or_default();
    let place: String = rtsp::param(h, "realm").unwrap_or_default().chars().filter(|c| !c.is_control()).take(60).collect();
    format!("{kind}{how}{}", if place.is_empty() { String::new() } else { format!(" at \"{place}\"") })
}

/// What the camera itself calls the video or the sound ("audio") of a stream: "AV1", "G7221".
pub async fn name_of(what: &str, url: &str) -> Option<String> {
    let t = rtsp::Target::parse(url)?;
    let ask = async { Rtsp::connect(t.clone(), None).await?.describe(&t.url).await };
    let d = tokio::time::timeout(Duration::from_secs(3), ask).await.ok()?.ok()?;
    tracks(&d.body).split(", ").find_map(|t| Some(t.strip_prefix(what)?.trim().to_string()))
}

/// What a stream holds, from its description (SDP): "video H265, audio PCMA".
fn tracks(sdp: &str) -> String {
    let one = |m: &str| {
        let kind = m.split_whitespace().next().unwrap_or("?");
        let names: Vec<&str> = m.lines().filter_map(|l| l.trim().strip_prefix("a=rtpmap:")?.split_whitespace().nth(1)?.split('/').next()).collect();
        // (The old kinds needn't be named.)
        let number = || m.lines().next().and_then(|l| l.split_whitespace().nth(3)).unwrap_or("?");
        match names.as_slice() {
            [] => match number() {
                "0" => format!("{kind} PCMU"),
                "8" => format!("{kind} PCMA"),
                "26" => format!("{kind} JPEG"),
                n => format!("{kind} of kind {n}"),
            },
            names => format!("{kind} {}", names.join("/")),
        }
    };
    format!("\n{sdp}").split("\nm=").skip(1).map(one).collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camcheck::tests::whole;

    /// (No ffmpeg: what comes before it must be clear already.)
    async fn why(url: &str, error: &str) -> String {
        let (look, report) = closer(url, "tcp", "no-ffmpeg-here", error).await;
        assert!(!look.works, "{report}");
        look.why.unwrap_or_else(|| panic!("no reason found: {report}"))
    }

    #[tokio::test]
    async fn finds_out_why_a_camera_gives_no_picture() {
        let (_cam, port) = whole().on().await;
        let at = |login: &str, path: &str| format!("rtsp://{login}@127.0.0.1:{port}{path}");
        let w = why(&at("admin:p%40ss%20word", "/wrong"), "the camera answered 404 Stream Not Found to DESCRIBE").await;
        assert!(w.starts_with("it has no stream at this address (it answers 404 Stream Not Found)"), "{w}");
        let w = why(&at("admin:oops", "/Streaming/Channels/101"), "the camera answered 401 Unauthorized to DESCRIBE").await;
        assert!(w.starts_with("it doesn't take this user name and password (it asks for Digest at \"camera\")"), "{w}");
        let w = why(&format!("rtsp://127.0.0.1:{port}/Streaming/Channels/101"), "x").await;
        assert!(w.starts_with("it wants a user name and a password"), "{w}");
        // Nothing listens there, and something that isn't a camera.
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let w = why(&format!("rtsp://127.0.0.1:{closed}/x"), "Connection refused").await;
        assert!(w.contains("port") && !w.contains("nothing answers at this address"), "{w}");
        let mute = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mute_port = mute.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((s, _)) = mute.accept().await {
                drop(s)
            }
        });
        let w = why(&format!("rtsp://127.0.0.1:{mute_port}/x"), "End of file").await;
        assert!(w.starts_with(&format!("port {mute_port} is open, but what is there gives no answer")), "{w}");
        let w = why("rtsp://no-such-camera.invalid/x", "x").await;
        assert!(w.starts_with("nothing is known by the name no-such-camera.invalid"), "{w}");
    }

    #[tokio::test]
    async fn knows_a_sign_in_that_ffmpeg_does_not() {
        let mut cam = whole();
        cam.sha256 = true;
        let (_cam, port) = cam.on().await;
        let url = format!("rtsp://admin:p%40ss%20word@127.0.0.1:{port}/Streaming/Channels/101");
        let w = why(&url, "the camera answered 401 Unauthorized to DESCRIBE").await;
        assert!(w.starts_with("the user name and password are right, but") && w.contains("Digest SHA-256 at \"camera\""), "{w}");
    }

    #[tokio::test]
    async fn says_what_kind_of_video_it_is() {
        let mut cam = whole();
        (cam.login, cam.streams) = (None, vec![("/a", "JPEG"), ("/b", "VP8")]);
        let (_cam, port) = cam.on().await;
        let w = why(&format!("rtsp://127.0.0.1:{port}/a"), "x").await;
        assert!(w.starts_with("its video is JPEG, which GAZE can't record"), "{w}");
        assert!(why(&format!("rtsp://127.0.0.1:{port}/b"), "x").await.starts_with("its video is VP8"));
        assert_eq!(
            tracks(
                "v=0\r\ns=x\r\nm=video 0 RTP/AVP 96\r\na=rtpmap:96 H265/90000\r\nm=audio 0 RTP/AVP 8\r\nm=application 0 RTP/AVP 107\r\na=rtpmap:107 vnd.onvif.metadata/90000\r\n"
            ),
            "video H265, audio PCMA, application vnd.onvif.metadata"
        );
        assert_eq!(tracks("v=0\r\n"), "");
    }

    #[test]
    fn reads_the_rest_of_an_address() {
        let say = |answer: Knock, open: &[u16], video: &[u16], pings: bool| at_no_port(554, &answer, open, video, pings, None);
        assert!(say(Knock::Silent, &[], &[], false).starts_with("nothing answers at this address: the camera is off"));
        assert!(say(Knock::Silent, &[], &[], true).starts_with("something is at this address, but it lets nobody in"));
        assert!(say(Knock::Refused, &[80], &[], true).contains("its video port 554 is closed"));
        assert!(say(Knock::Silent, &[80, 8000], &[], false).contains("its video port 554 doesn't answer"));
        assert_eq!(say(Knock::Refused, &[80, 8554], &[8554], true), "its video is on port 8554, not on 554: change the port in the camera's address");
        assert!(say(Knock::Refused, &[445], &[], true).starts_with("a computer has this address"));
        assert!(at_no_port(554, &Knock::Silent, &[], &[], false, Some(" (10.0.0.5 is in another network)".into())).ends_with("(10.0.0.5 is in another network)"));
        // (Another GAZE is on a computer, and never has anything to be switched on in an app.)
        let gaze = |answer: Knock, there: bool| no_gaze_at(8443, &answer, there, None);
        assert!(gaze(Knock::Refused, false).contains("isn't running there"));
        assert!(gaze(Knock::Silent, true).contains("firewall there"));
        assert!(gaze(Knock::Silent, false).starts_with("nothing answers"));
        let ip = |s: &str| s.parse::<Ipv4Addr>().unwrap();
        assert!(same_network(ip("192.168.1.20"), ip("192.168.1.64"), 24) && !same_network(ip("192.168.1.20"), ip("192.168.0.64"), 24));
        assert!(same_network(ip("10.1.2.3"), ip("10.200.0.1"), 8) && same_network(ip("1.2.3.4"), ip("9.9.9.9"), 0) && !same_network(ip("1.2.3.4"), ip("1.2.3.5"), 32));
        assert_eq!(challenge(r#"Digest realm="IP Camera(C1234)", nonce="a", algorithm=SHA-256"#), "Digest SHA-256 at \"IP Camera(C1234)\"");
        assert_eq!(challenge("Basic realm=\"x\""), "Basic at \"x\"");
    }
}
