//! What a camera can do, asked at the camera itself while it is being set up
//! (the camera window: Test connection and Detect camera).
//!
//! - `check`: the port its ONVIF service answers on, its make and model, the
//!   addresses of its streams, whether it can pan, tilt and zoom, and whether
//!   it has a speaker GAZE can talk through.
//! - `find`: tries stream addresses (the page sends those of
//!   `static/camera-brands.json`) until the camera has one.
//!
//! - `signs`: what tells whose camera it is, without a login (its announcement
//!   on the network, its web page, its video server).
//!
//! They only ask: nothing is changed on the camera, and nothing is saved.

use crate::address::{self, Parts, parts};
use crate::config::CameraConfig;
use crate::onvif::{Onvif, Target};
use crate::onvif_device::Profile;
use crate::rtsp::{self, Refused, Rtsp};
use crate::talk::NoTalk;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeSet, HashSet};
use std::sync::LazyLock;
use std::time::{Duration, Instant};
use tracing::{debug, info};

/// Every brand and type of camera GAZE knows (read by the camera window too).
pub static BRANDS: &str = include_str!("../static/camera-brands.json");
/// Where cameras have their ONVIF service, the most common ports first.
const CONTROL_PORTS: [u16; 14] = [80, 8000, 8080, 2020, 8899, 5000, 8081, 888, 10080, 8090, 6688, 8001, 81, 9080];
/// Where cameras have their video, besides the ports in the addresses to try.
const VIDEO_PORTS: [u16; 14] = [554, 8554, 10554, 88, 5544, 1554, 7070, 9008, 6554, 8001, 8557, 555, 5554, 7447];

#[derive(Deserialize)]
pub struct CheckReq {
    pub camera: CameraConfig,
    /// The lens, or the recorder's channel (from 1).
    #[serde(default)]
    pub channel: usize,
    /// Only find out whose camera it is, without the login.
    #[serde(default)]
    pub look: bool,
}

/// What `check` found out.
#[derive(Debug, Default, Serialize)]
pub struct Report {
    /// The port the camera's ONVIF service answers on (0: none found).
    pub control_port: u16,
    pub control_error: Option<String>,
    pub maker: String,
    pub model: String,
    /// It can pan and tilt; it can zoom.
    pub pan: bool,
    pub zoom: bool,
    /// How many lenses, or recorder channels, it has (0: not known).
    pub channels: usize,
    /// Its streams, the largest picture first.
    pub streams: Vec<Profile>,
    /// The addresses of the ones to record and to look at live ("": not known).
    pub main: String,
    pub sub: String,
    /// GAZE can talk through its speaker, at this address, in this kind of sound.
    pub talk: bool,
    pub talk_url: String,
    pub talk_codec: String,
    pub talk_error: Option<String>,
    /// It refused the user name or password.
    pub refused: bool,
    /// What it shows to anyone (`signs`), if it didn't say over ONVIF who made it.
    pub signs: Vec<String>,
}

/// Ask the camera what it can do.
pub async fn check(cam: &CameraConfig, channel: usize) -> Report {
    let mut r = Report::default();
    let mut raw_main = String::new();
    match Target::from(cam, &cam.ptz) {
        Ok(t) => {
            let onvif = Onvif::default();
            match control_port(&onvif, &t).await {
                Some(port) => {
                    r.control_port = port;
                    if let Err(e) = ask_onvif(&onvif, &Target { port, ..t.clone() }, cam, channel, &mut r, &mut raw_main).await {
                        r.refused = e.downcast_ref::<Refused>().is_some();
                        r.control_error = Some(format!("{e:#}"));
                    }
                }
                None => r.control_error = Some("no ONVIF service answers at this camera: it may have to be switched on in the camera's app or web page first".into()),
            }
        }
        Err(e) => r.control_error = Some(format!("{e:#}")),
    }
    if !known_maker(&r.maker) {
        r.signs = signs(host(cam)).await;
    }
    ask_speaker(cam, &raw_main, &mut r).await;
    let control = match &r.control_error {
        Some(e) => e.clone(),
        None => {
            let does = if r.pan {
                "pans and tilts"
            } else if r.zoom {
                "zooms"
            } else {
                "doesn't move"
            };
            format!("ONVIF on port {} ({} {}), {} stream(s), {does}", r.control_port, r.maker, r.model, r.streams.len())
        }
    };
    let speaker = if r.talk { format!("its speaker takes {}", r.talk_codec) } else { r.talk_error.clone().unwrap_or_else(|| "speaker not looked for".into()) };
    info!("camera check at {}: {control}; {speaker}", address::host(&cam.url));
    r
}

/// The port the camera's ONVIF service answers on: the one given, the one it announces, or a usual one.
async fn control_port(onvif: &Onvif, t: &Target) -> Option<u16> {
    let answers = async |port: u16| tokio::time::timeout(Duration::from_secs(5), onvif.answers(&Target { port, ..t.clone() })).await.unwrap_or(false);
    if t.port > 0 && answers(t.port).await {
        return Some(t.port);
    }
    let announced = crate::discover::announced(&t.host).await.map(|f| f.onvif_port).filter(|p| *p > 0);
    let open = open_ports(&t.host, &CONTROL_PORTS).await;
    for port in announced.into_iter().chain(open.iter().copied()) {
        if port != t.port && answers(port).await {
            return Some(port);
        }
    }
    let tell = |p: Option<u16>| p.map_or("no port".into(), |p| format!("port {p}"));
    debug!(
        "camera check at {}: no ONVIF service: {} is set, the camera announces {}, open among the usual ones: {open:?}",
        t.host,
        tell(Some(t.port).filter(|p| *p > 0)),
        tell(announced)
    );
    None
}

/// Where the camera is: its stream's address, or the control address typed.
pub fn host(cam: &CameraConfig) -> &str {
    if parts(&cam.url).is_some() { address::host(&cam.url) } else { cam.ptz.host.trim() }
}

/// Is this maker in the table of brands? (Many no-name cameras say "ONVIF", "IPCamera" or "General".)
fn known_maker(maker: &str) -> bool {
    static NAMES: LazyLock<Vec<String>> = LazyLock::new(|| {
        let table: Value = serde_json::from_str(BRANDS).unwrap_or_default();
        let brands = table["groups"].as_array().cloned().unwrap_or_default().into_iter().flat_map(|g| g["brands"].as_array().cloned().unwrap_or_default());
        let names = brands.filter_map(|b| b["name"].as_str().map(|n| n.split('(').next().unwrap_or(n).to_lowercase()));
        names.flat_map(|n| n.split('/').map(|w| w.trim().to_string()).collect::<Vec<_>>()).filter(|w| w.len() > 2).collect()
    });
    let maker = maker.to_lowercase();
    NAMES.iter().any(|n| maker.contains(n.as_str()))
}

/// Whose camera is it? What it shows anyone who asks, a line for each: "maker: …", "name: …", "hardware: …" (announced
/// over ONVIF), "web server: …", "web realm: …", "web title: …", "web page: …" (where its first page sends a browser),
/// "video server: …", "video realm: …". `signs` in the table of brands says which brand has which.
pub async fn signs(host: &str) -> Vec<String> {
    signs_at(host, &[80, 8080, 81, 88, 8000], &[554, 8554, 10554, 88]).await
}

async fn signs_at(host: &str, web: &[u16], video: &[u16]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if host.is_empty() {
        return out;
    }
    let mut say = |what: &str, v: &str| {
        let v: String = v.split_whitespace().collect::<Vec<_>>().join(" ").chars().filter(|c| !c.is_control()).take(120).collect();
        let line = format!("{what}: {v}");
        if !v.is_empty() && !out.contains(&line) {
            out.push(line);
        }
    };
    let ports: Vec<u16> = web.iter().chain(video).copied().collect::<BTreeSet<_>>().into_iter().collect();
    let (announced, open) = tokio::join!(crate::discover::announced(host), open_ports(host, &ports));
    if let Some(f) = announced {
        say("maker", &f.manufacturer);
        say("name", &f.name);
        say("hardware", &f.hardware);
    }
    let of = |list: &[u16]| list.iter().copied().filter(|p| open.contains(p)).collect::<Vec<_>>();
    let pages = futures_util::future::join_all(of(web).into_iter().map(|p| web_signs(host, p)));
    let servers = futures_util::future::join_all(of(video).into_iter().map(|p| video_signs(host, p)));
    let (servers, pages) = tokio::join!(servers, pages);
    for (what, v) in servers.into_iter().chain(pages).flatten() {
        say(what, &v);
    }
    debug!(detail = out.join("\n"), "camera at {host}: {} sign(s) of who made it", out.len());
    out
}

/// What the web page at this port shows before anyone signs in.
async fn web_signs(host: &str, port: u16) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    let client = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(4)).no_proxy().build();
    let url = Parts { scheme: "http", login: None, host, port: Some(port), path: "/" }.url();
    let Ok(mut r) = client.unwrap_or_default().get(url).send().await else { return out };
    for (what, header) in [("web server", "server"), ("web page", "location"), ("web realm", "www-authenticate")] {
        for v in r.headers().get_all(header).iter().map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned()) {
            out.extend(match what {
                "web realm" => rtsp::param(&v, "realm").map(|v| (what, v)),
                // (The path: the address itself says nothing.)
                "web page" => Some((what, parts(&v).map_or(v.clone(), |p| p.path.to_string()))),
                _ => Some((what, v)),
            });
        }
    }
    // (The title stands at the beginning, if it has one.)
    let mut page = Vec::new();
    while page.len() < 16_384
        && let Ok(Some(more)) = r.chunk().await
    {
        page.extend_from_slice(&more);
    }
    let page = String::from_utf8_lossy(&page);
    let lower = page.to_ascii_lowercase();
    if let Some(title) = lower.find("<title").and_then(|i| Some((i + lower[i..].find('>')? + 1, i + lower[i..].find("</title")?))).and_then(|(a, b)| page.get(a..b)) {
        out.push(("web title", title.to_string()));
    }
    out
}

/// What the video server at this port shows before anyone signs in.
async fn video_signs(host: &str, port: u16) -> Vec<(&'static str, String)> {
    let url = Parts { scheme: "rtsp", login: None, host, port: Some(port), path: "/" }.url();
    let t = rtsp::Target { url: url.clone(), host: host.to_string(), port, user: String::new(), pass: String::new() };
    let mut out = Vec::new();
    let ask = async {
        let mut conn = Rtsp::connect(t, None).await?;
        for method in ["OPTIONS", "DESCRIBE"] {
            let a = conn.ask(method, &url, &[]).await?;
            out.extend(a.header("server").map(|v| ("video server", v.to_string())));
            out.extend(a.headers("www-authenticate").filter_map(|v| rtsp::param(v, "realm")).map(|v| ("video realm", v)));
        }
        anyhow::Ok(())
    };
    let _ = tokio::time::timeout(Duration::from_secs(4), ask).await;
    out
}

/// Every port cameras usually have something on.
pub fn ports() -> impl Iterator<Item = u16> {
    CONTROL_PORTS.into_iter().chain(VIDEO_PORTS.into_iter().filter(|p| !CONTROL_PORTS.contains(p)))
}

/// Which of these ports are open, in the same order.
pub async fn open_ports(host: &str, ports: &[u16]) -> Vec<u16> {
    let tasks: Vec<_> = ports
        .iter()
        .map(|&port| {
            let host = host.to_string();
            tokio::spawn(async move { matches!(tokio::time::timeout(Duration::from_millis(1500), tokio::net::TcpStream::connect((host.as_str(), port))).await, Ok(Ok(_))) })
        })
        .collect();
    let mut open = Vec::new();
    for (port, task) in ports.iter().zip(tasks) {
        if task.await.unwrap_or(false) {
            open.push(*port);
        }
    }
    open
}

async fn ask_onvif(onvif: &Onvif, t: &Target, cam: &CameraConfig, channel: usize, r: &mut Report, raw_main: &mut String) -> anyhow::Result<()> {
    match onvif.device_info(t).await {
        Ok(i) => (r.maker, r.model) = (i.manufacturer, i.model),
        // (A login that is refused here is refused everywhere: no more wrong ones.)
        Err(e) if e.downcast_ref::<Refused>().is_some() => return Err(e),
        Err(_) => {}
    }
    let services = onvif.services(t).await?;
    let (streams, channels) = match onvif.own_streams(t, &services, channel.max(1)).await {
        Ok(found) => found,
        Err(e) => {
            r.control_error = Some(format!("{e:#}"));
            (Vec::new(), 0)
        }
    };
    (r.pan, r.zoom) = onvif.moves(t, &services, &streams).await;
    r.channels = channels;
    // The video's own login (for the camera's page it may be another one).
    let (user, pass) = parts(&cam.url).map(|p| p.login()).filter(|l| !l.0.is_empty()).unwrap_or((t.user.clone(), t.pass.clone()));
    let host = parts(&cam.url).map_or(t.host.as_str(), |p| p.host);
    let own = |s: &Profile, plain: bool| own_address(&s.address, host, &user, &pass, plain);
    r.streams = streams;
    r.streams.sort_by_key(|s| std::cmp::Reverse(s.width * s.height));
    let (main, sub) = choose(&r.streams);
    if let Some(s) = main {
        r.main = own(s, true).unwrap_or_default();
        *raw_main = own(s, false).unwrap_or_default();
    }
    r.sub = sub.and_then(|s| own(s, true)).filter(|u| *u != r.main).unwrap_or_default();
    Ok(())
}

/// The stream to record (the largest picture), and the one to look at live and for the AI: the smallest that is
/// still 640 wide, or else the largest of the smaller ones.
fn choose(largest_first: &[Profile]) -> (Option<&Profile>, Option<&Profile>) {
    let Some(main) = largest_first.first() else { return (None, None) };
    // (Some cameras don't tell the sizes: the second one, then.)
    let smaller: Vec<&Profile> = largest_first[1..].iter().filter(|s| s.address != main.address && (s.width < main.width || main.width == 0)).collect();
    (Some(main), smaller.iter().rev().find(|s| s.width >= 640).or(smaller.first()).copied())
}

/// A stream's address as the camera gave it, made GAZE's: at the host and with the login typed in the camera window.
/// (Some cameras put an account of their own in it, CVE-2025-65857: that is never kept or shown.)
/// `plain`: without the options that ask for ONVIF's own kind of stream.
fn own_address(given: &str, host: &str, user: &str, pass: &str, plain: bool) -> Option<String> {
    parts(given).filter(|p| p.scheme.eq_ignore_ascii_case("rtsp") || p.scheme.eq_ignore_ascii_case("rtsps"))?;
    let coded = |there: &str| there.len() == 8 && there.bytes().all(|b| b.is_ascii_alphanumeric());
    let url = address::with_login(given, host, user, pass, |there| if coded(there) { xm_hash(pass) } else { pass.to_string() })?;
    Some(if plain { address::without_options(url) } else { url })
}

/// The way XMeye cameras write a password in an address: eight letters and digits made from its MD5.
fn xm_hash(password: &str) -> String {
    use md5::Digest;
    const LETTERS: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    md5::Md5::digest(password.as_bytes()).chunks(2).map(|b| LETTERS[(b[0] as usize + b[1] as usize) % 62] as char).collect()
}

/// Has the camera a speaker for GAZE? Asked at the talk address, the main stream's (the one typed, and the camera's own
/// without and with ONVIF's options) and the sub-stream's.
async fn ask_speaker(cam: &CameraConfig, raw_main: &str, r: &mut Report) {
    let own = r.main.clone();
    let mut asked: Vec<&str> = Vec::new();
    // (An address the camera doesn't know says nothing about its speaker: the most telling answer counts.)
    let mut best = 0;
    for url in [cam.talk_url.trim(), cam.url.trim(), &own, raw_main, cam.live_url.trim()] {
        if asked.contains(&url) || rtsp::Target::parse(url).is_none() {
            continue;
        }
        asked.push(url);
        match crate::talk::speaker_of(url).await {
            Ok(codec) => {
                r.talk = true;
                r.talk_error = None;
                r.talk_codec = codec;
                r.talk_url = url.to_string();
                return;
            }
            Err(e) => {
                let refused = e.downcast_ref::<Refused>().is_some();
                let tells = match e.downcast_ref::<NoTalk>() {
                    Some(NoTalk::Wants(_)) => 4,
                    Some(NoTalk::NoSpeaker) => 3,
                    None => 2,
                    Some(NoTalk::WrongAddress) => 1,
                };
                if tells > best || refused {
                    best = tells;
                    r.talk_error = Some(format!("{e:#}"));
                }
                if refused {
                    r.refused = true;
                    return;
                }
            }
        }
    }
}

#[derive(Deserialize)]
pub struct FindReq {
    /// The addresses to try, each with the sub-streams to look for once it answers.
    pub tries: Vec<Vec<String>>,
    /// The camera's video ports, from the answer before (empty: not looked for yet).
    #[serde(default)]
    pub ports: Vec<u16>,
}

/// What `find` came to.
#[derive(Debug, Default, Serialize)]
pub struct Found {
    pub ports: Vec<u16>,
    /// So many of the tries are done (when fewer than all: ask again with the rest).
    pub tried: usize,
    /// The addresses that work ("": none yet).
    pub main: String,
    pub sub: String,
    pub codec: String,
    /// The camera has a stream at any address whatever, so this one is only the likeliest.
    pub any: bool,
    /// One of the addresses had a stream, but in this format, which GAZE can't record ("MJPEG").
    pub other: String,
    /// Trying on is no use, and why.
    pub error: Option<String>,
}

/// Try stream addresses until the camera has one. Takes at most about 20 seconds: the page asks again with the rest.
pub async fn find(req: &FindReq) -> Found {
    let mut cam = Asked::default();
    let f = find_with(req, &mut cam).await;
    let detail = cam.said.join("\n");
    if !f.main.is_empty() {
        info!(detail, "camera at {}: found its stream {} ({})", cam.host, address::mask_url(&f.main), f.codec);
    } else if !cam.host.is_empty() {
        let why = f.error.as_ref().map_or(String::new(), |e| format!(": {e}"));
        info!(detail, "camera at {}: no stream at {} address(es) on the port(s) {:?}{why}", cam.host, cam.done.len(), f.ports);
    }
    f
}

async fn find_with(req: &FindReq, cam: &mut Asked) -> Found {
    let start = Instant::now();
    let mut f = Found { ports: req.ports.clone(), ..Default::default() };
    // (Addresses of other kinds, rtmp:// and http://, are left to Test connection.)
    let Some(first) = req.tries.iter().flatten().find_map(|u| rtsp::Target::parse(u)) else {
        f.tried = req.tries.len();
        return f;
    };
    cam.host = first.host.clone();
    if f.ports.is_empty() {
        let mut ports: Vec<u16> = req.tries.iter().filter_map(|t| rtsp::Target::parse(t.first()?)).map(|t| t.port).chain(VIDEO_PORTS).collect();
        let mut seen = HashSet::new();
        ports.retain(|p| seen.insert(*p));
        let open = open_ports(&first.host, &ports).await;
        f.ports = video_ports(&first.host, &open).await;
        cam.said.push(format!("open among the ports {ports:?}: {open:?}; with video: {:?}", f.ports));
        if f.ports.is_empty() {
            let how = "that RTSP (or ONVIF) is switched on in the camera's app or web page";
            f.error = Some(match open.is_empty() {
                true => format!("nothing answers on any of the usual video ports of this address: check the IP address, and {how}"),
                false => format!("there is something at this address, but it has no video stream (RTSP) on any of the usual ports: check {how}"),
            });
            return f;
        }
        // An address no camera has: does it answer whatever it's asked?
        let likeliest = req.tries.iter().find(|t| t.first().is_some_and(|u| rtsp::Target::parse(u).is_some()));
        if let Some((likeliest, main)) = likeliest.and_then(|t| Some((t, at_video_port(&t[0], &f.ports)?)))
            && let Some(p) = parts(&main)
        {
            let nothing = rtsp::Target { url: Parts { login: None, path: "/gaze-asks-for-nothing", ..p }.url(), port: p.port.unwrap_or(554), ..first };
            match cam.ask(&nothing).await {
                Ok(Some(codec)) => {
                    f.any = true;
                    f.sub = likeliest.get(1).and_then(|s| at_video_port(s, &f.ports)).unwrap_or_default();
                    (f.main, f.codec) = (main, codec);
                    return f;
                }
                Ok(None) => {}
                Err(e) => {
                    f.error = Some(e);
                    return f;
                }
            }
        }
    }
    for t in &req.tries {
        if start.elapsed() > Duration::from_secs(20) {
            break;
        }
        f.tried += 1;
        let Some(main) = t.first() else { continue };
        match cam.look(main, &f.ports).await {
            Ok(Some((url, codec))) => {
                (f.main, f.codec) = (url, codec);
                for sub in t[1..].iter().filter(|s| *s != main) {
                    if let Ok(Some((url, _))) = cam.look(sub, &f.ports).await {
                        f.sub = url;
                        break;
                    }
                }
                return f;
            }
            Ok(None) => {}
            Err(e) => {
                f.error = Some(e);
                return f;
            }
        }
    }
    f.other = if cam.other == "JPEG" { "MJPEG".into() } else { cam.other.clone() };
    f
}

/// Which of these open ports have video: those that answer in RTSP. (If none does, the ones that are for nothing else:
/// some cameras only answer once they're asked for a stream they have.)
pub async fn video_ports(host: &str, open: &[u16]) -> Vec<u16> {
    let tasks: Vec<_> = open
        .iter()
        .map(|&port| {
            let url = Parts { scheme: "rtsp", login: None, host, port: Some(port), path: "/" }.url();
            let t = rtsp::Target { url, host: host.to_string(), port, user: String::new(), pass: String::new() };
            tokio::spawn(async move {
                let Ok(mut conn) = Rtsp::connect(t.clone(), None).await else { return false };
                match tokio::time::timeout(Duration::from_secs(4), conn.request("OPTIONS", &t.url, &[])).await {
                    Ok(Ok(_)) => true,
                    Ok(Err(e)) => e.downcast_ref::<Refused>().is_some(),
                    Err(_) => false,
                }
            })
        })
        .collect();
    let mut answer = Vec::new();
    for (port, task) in open.iter().zip(tasks) {
        if task.await.unwrap_or(false) {
            answer.push(*port);
        }
    }
    if answer.is_empty() { open.iter().copied().filter(|p| [554, 8554, 10554].contains(p)).collect() } else { answer }
}

/// This address at a port the camera has video on: its own, or else the camera's.
fn at_video_port(url: &str, ports: &[u16]) -> Option<String> {
    let t = rtsp::Target::parse(url)?;
    if ports.contains(&t.port) {
        return Some(url.to_string());
    }
    Some(Parts { port: Some(*ports.first()?), ..parts(url)? }.url())
}

/// A camera being asked for one address after another, over one connection as long as it keeps it open.
#[derive(Default)]
struct Asked {
    host: String,
    /// The addresses asked already. (At another port, two may come to the same.)
    done: HashSet<String>,
    open: Option<(u16, Rtsp)>,
    refused: u8,
    silent: u8,
    /// It had a stream somewhere, but in this format, which GAZE can't record.
    other: String,
    /// What came of each address, for the log.
    said: Vec<String>,
}

impl Asked {
    /// Has the camera this stream? → its address (a password in the path may have to be coded) and the kind of video.
    async fn look(&mut self, url: &str, ports: &[u16]) -> Result<Option<(String, String)>, String> {
        let Some(url) = at_video_port(url, ports).filter(|u| parts(u).is_some_and(|p| p.host == self.host) && self.done.insert(u.clone())) else {
            return Ok(None);
        };
        let mut urls = vec![url.clone()];
        if address::password_in_path(&url)
            && let Some(p) = parts(&url)
        {
            let (user, pass) = p.login();
            urls.extend(address::with_login(&url, p.host, &user, &pass, |_| xm_hash(&pass)));
        }
        for url in urls {
            if let Some(t) = rtsp::Target::parse(&url)
                && let Some(codec) = self.ask(&t).await?
            {
                return Ok(Some((url, codec)));
            }
        }
        Ok(None)
    }

    /// The kind of video at this address, if there is any. An error: no use asking on.
    async fn ask(&mut self, t: &rtsp::Target) -> Result<Option<String>, String> {
        let n = self.said.len();
        let answer = self.ask_it(t).await;
        // (Said already: what the camera answered.)
        if self.said.len() == n {
            self.said.push(format!("{}: {answer:?}", address::mask_url(&t.url)));
        }
        answer
    }

    async fn ask_it(&mut self, t: &rtsp::Target) -> Result<Option<String>, String> {
        let said = |what: String| format!("{}: {what}", address::mask_url(&t.url));
        let mut kept = self.open.take().filter(|(port, _)| *port == t.port).map(|(_, conn)| conn);
        loop {
            let again = kept.is_some();
            let mut conn = match kept.take() {
                Some(conn) => conn,
                None => match connect(t).await {
                    Ok(conn) => conn,
                    Err(e) => return self.quiet(&format!("{e:#}")),
                },
            };
            match tokio::time::timeout(Duration::from_secs(4), conn.describe(&t.url)).await {
                Ok(Ok(a)) => {
                    self.silent = 0;
                    self.open = Some((t.port, conn));
                    let codecs = if a.status == 200 { video(&a.body) } else { Vec::new() };
                    self.said.push(said(format!("{} {codecs:?}", a.status)));
                    let ours = |c: &&String| ["H264", "H265", "MP4V-ES"].contains(&c.as_str());
                    if let Some(c) = codecs.iter().find(|c| !ours(c)) {
                        self.other = c.clone();
                    }
                    return Ok(codecs.iter().find(ours).cloned());
                }
                Ok(Err(e)) => {
                    self.said.push(said(format!("{e:#}")));
                    if let Some(r) = e.downcast_ref::<Refused>() {
                        self.refused += 1;
                        // (Some refuse the login where they mean "no such stream".)
                        return if r.missing || self.refused >= 3 { Err(format!("{e:#}")) } else { Ok(None) };
                    }
                    // It hung up, as some do on a wrong address. (After an answer before this one: ask again.)
                    if !again {
                        return Ok(None);
                    }
                }
                Err(_) => return self.quiet("the camera did not answer"),
            }
        }
    }

    fn quiet(&mut self, why: &str) -> Result<Option<String>, String> {
        self.said.push(format!("(no answer: {why})"));
        self.silent += 1;
        if self.silent >= 4 { Err(format!("the camera stopped answering ({why})")) } else { Ok(None) }
    }
}

/// (Some cameras need a moment between two connections.)
async fn connect(t: &rtsp::Target) -> anyhow::Result<Rtsp> {
    if let Ok(conn) = Rtsp::connect(t.clone(), None).await {
        return Ok(conn);
    }
    tokio::time::sleep(Duration::from_millis(400)).await;
    Rtsp::connect(t.clone(), None).await
}

/// The kinds of video in a stream's description (SDP): "H264", "H265", "MP4V-ES", "JPEG".
pub fn video(sdp: &str) -> Vec<String> {
    let mut out = Vec::new();
    for media in sdp.split("\nm=").skip(1).filter(|m| m.starts_with("video")) {
        let named: Vec<String> =
            media.lines().filter_map(|l| l.trim().strip_prefix("a=rtpmap:")?.split_whitespace().nth(1)?.split('/').next().map(str::to_ascii_uppercase)).collect();
        // (26: JPEG, which needn't be named.)
        let jpeg = media.lines().next().is_some_and(|l| l.split_whitespace().skip(3).any(|t| t == "26"));
        out.extend(if named.is_empty() && jpeg { vec!["JPEG".to_string()] } else { named });
    }
    out
}

/// The number of the channel (a recorder's input, or a lens) an address asks for, if the table of brands tells: 4 for
/// "/Streaming/Channels/401", but also for "/ch3_0.264", which counts from 0.
pub fn channel(url: &str) -> Option<usize> {
    static KNOWN: LazyLock<BTreeSet<String>> = LazyLock::new(|| {
        let table: Value = serde_json::from_str(BRANDS).unwrap_or_default();
        let lists = |v: &Value| v.as_array().cloned().unwrap_or_default();
        let brands = lists(&table["groups"]).into_iter().flat_map(|g| lists(&g["brands"]));
        let streams = brands.flat_map(|b| lists(&b["streams"])).flat_map(|s| [s[0].clone(), s[1].clone()]);
        streams.filter_map(|t| t.as_str().and_then(|t| address::stream_name(&if t.contains("://") { t.to_string() } else { format!("rtsp://camera{t}") }))).collect()
    });
    let name = address::stream_name(url)?;
    let mut says = KNOWN.iter().filter_map(|k| fits(k, &name, None));
    let n = says.next()?;
    // (Where one maker counts from 0 and another from 1, or has it for a camera without channels, it tells nothing.)
    (says.all(|other| other == n) && (n == 1 || !KNOWN.contains(&name))).then_some(n)
}

/// Does this stream fit one of the table? → the channel's number in it (the same one wherever it stands).
fn fits(known: &str, name: &str, channel: Option<usize>) -> Option<usize> {
    let Some((before, rest)) = known.split_once('{') else { return channel.filter(|_| known == name) };
    let ((kind, known), name) = (rest.split_once('}')?, name.strip_prefix(before)?);
    let digits = name.find(|c: char| !c.is_ascii_digit()).unwrap_or(name.len());
    (1..=digits).find_map(|n| {
        let is = name[..n].parse::<usize>().ok()? + (kind == "ch0") as usize;
        if is == 0 || channel.is_some_and(|c| c != is) { None } else { fits(known, &name[n..], Some(is)) }
    })
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::sync::MutexExt;
    use std::sync::atomic::Ordering::Relaxed;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    // ---------------------------------------------------------------- the table of brands

    /// An address of the table for a camera at 192.168.1.5 (as `brandUrl` in app.js makes it).
    fn filled(template: &str, port: u64, ch: usize) -> String {
        let is = [
            ("{ch}", ch.to_string()),
            ("{ch2}", format!("{ch:02}")),
            ("{ch0}", (ch - 1).to_string()),
            ("{ip}", "192.168.1.5".into()),
            ("{user}", "admin".into()),
            ("{pass}", "s3cret".into()),
        ];
        let t = is.iter().fold(template.to_string(), |t, (from, to)| t.replace(from, to));
        match t.chars().next() {
            Some('/') => format!("rtsp://admin:s3cret@192.168.1.5:{port}{t}"),
            Some(':') => format!("rtsp://admin:s3cret@192.168.1.5{t}"),
            _ => t,
        }
    }

    #[test]
    fn every_brand_can_be_filled_in() {
        let table: Value = serde_json::from_str(BRANDS).unwrap();
        let brands: Vec<&Value> = table["groups"].as_array().unwrap().iter().flat_map(|g| g["brands"].as_array().unwrap()).collect();
        let text = |b: &Value, k: &str| b[k].as_str().unwrap_or("").to_string();
        let (mut ids, mut names, mut signs) = (HashSet::new(), HashSet::new(), HashSet::new());
        for b in &brands {
            let id = text(b, "id");
            assert!(!id.is_empty() && ids.insert(id.clone()), "{id} twice");
            assert!(names.insert(text(b, "name").to_lowercase()), "{id}: name twice");
            for w in b["was"].as_array().into_iter().flatten() {
                assert!(ids.insert(w.as_str().unwrap().to_string()), "{w} twice");
            }
        }
        // What cameras may have been saved with stays known.
        for old in [
            "hikvision",
            "hikold",
            "dahua",
            "reolink",
            "reolink265",
            "tapo",
            "amcrest",
            "annke",
            "axis",
            "uniview",
            "hanwha",
            "foscam",
            "vivotek",
            "ezviz",
            "imou",
            "lorex",
            "swann",
            "onvif",
            "xmeye",
            "wyze",
            "unifi",
            "bosch",
            "dlink",
            "sony",
            "generic",
        ] {
            assert!(ids.contains(old), "{old} is gone");
        }
        for b in &brands {
            let id = text(b, "id");
            for key in b.as_object().unwrap().keys() {
                assert!(["id", "was", "name", "streams", "port", "onvif", "udp", "talk", "as", "words", "signs", "note"].contains(&key.as_str()), "{id}: {key}?");
            }
            let base = b["as"].as_str().map_or(&Value::Null, |other| brands.iter().find(|x| x["id"] == other).unwrap_or_else(|| panic!("{id}: no {other}")));
            assert!(base["as"].is_null(), "{id}: {} is like another one itself", base["id"]);
            let of = |k: &str| if b[k].is_null() { base[k].clone() } else { b[k].clone() };
            for k in ["port", "onvif"] {
                assert!(of(k).is_null() || of(k).as_u64().is_some_and(|p| p < 65536), "{id}: {k}");
            }
            assert!(of("port") != 554 && of("onvif") != 80, "{id}: says what goes without saying");
            for w in b["words"].as_array().into_iter().flatten() {
                assert!(w.as_str().is_some_and(|w| w.len() > 2 && *w == w.to_lowercase()), "{id}: {w}");
            }
            for s in b["signs"].as_array().into_iter().flatten().map(|s| s.as_str().unwrap()) {
                let (kind, what) = s.split_once(": ").unwrap_or_else(|| panic!("{id}: {s}"));
                assert!(
                    ["web server", "web realm", "web title", "web page", "video server", "video realm"].contains(&kind) && what.len() > 2 && s == s.to_lowercase(),
                    "{id}: {s}"
                );
                assert!(!what.contains("live555") && !what.contains("gstreamer") && !signs.contains(s), "{id}: {s} says nothing, or is another one's too");
                signs.insert(s.to_string());
            }
            let port = of("port").as_u64().unwrap_or(554);
            let check = |t: &str| {
                let url = filled(t, port, 1);
                assert!(!url.contains(['{', '}', ' ']) && crate::config::stream_url_ok(&url), "{id}: {url}");
                assert_eq!(parts(&url).unwrap().host, "192.168.1.5", "{id}: {url}");
                // Its channel is read from it again (pan / tilt / zoom needs that).
                for ch in [1, 4, 12] {
                    let url = filled(t, port, ch);
                    let want = if t.contains("{ch") { Some(ch) } else { channel(&url).filter(|n| *n == 1) };
                    assert_eq!(channel(&url), want, "{id}: {url}");
                }
            };
            let streams = of("streams");
            let streams = streams.as_array().unwrap_or_else(|| panic!("{id}: no streams"));
            assert!(!streams.is_empty() || !text(b, "note").is_empty(), "{id}: neither an address nor what to do");
            for (i, s) in streams.iter().enumerate() {
                let s: Vec<&str> = s.as_array().unwrap().iter().map(|x| x.as_str().unwrap()).collect();
                assert!(s.len() == 2 || s.len() == 3, "{id}: {s:?}");
                assert!(i == 0 || s.len() == 3 || id == "generic", "{id}: {s:?} needs a name");
                check(s[0]);
                if !s[1].is_empty() {
                    check(s[1]);
                    assert!(s[0] != s[1] || id == "unifi", "{id}: {s:?}");
                }
                assert!(!streams[..i].iter().any(|x| x[0] == s[0] && x[1] == s[1]), "{id}: {s:?} twice");
            }
            match of("talk").as_str() {
                None | Some("" | "tapo") => {}
                Some(t) => check(t),
            }
        }
    }

    #[test]
    fn reads_the_channel_of_an_address() {
        for (path, n) in [
            ("/Streaming/Channels/401?transportmode=unicast&profile=Profile_401", Some(4)),
            ("/streaming/channels/1202", Some(12)),
            ("/user=me_password=x_channel=3_stream=0.sdp?real_stream", Some(3)),
            ("/ch3_0.264", Some(4)),
            // One maker's second channel, and another's only camera.
            ("/cam1/h264", None),
            ("/stream1", None),
            ("/my/own/path/2", None),
            ("", None),
        ] {
            assert_eq!(channel(&format!("rtsp://me:pw@10.0.0.7:8554{path}")), n, "{path}");
        }
    }

    // ---------------------------------------------------------------- a stand-in camera

    /// A camera for the tests: video and ONVIF on one port of this computer.
    #[derive(Default)]
    pub struct Cam {
        /// Its addresses, and what each holds.
        pub streams: Vec<(&'static str, &'static str)>,
        pub login: Option<(&'static str, &'static str)>,
        /// What its servers call themselves.
        pub server: &'static str,
        /// It wants to be signed in to with SHA-256 instead of MD5.
        pub sha256: bool,
        /// Its clock is so many seconds ahead, and the time it shows so many ahead of UTC (`tz`: as it was told).
        /// How loud its speaker is set.
        pub volume: std::sync::atomic::AtomicI64,
        pub clock: std::sync::atomic::AtomicI64,
        pub shown: std::sync::atomic::AtomicI64,
        pub tz: Mutex<String>,
        /// It can't be told a time zone. How often its clock was set.
        pub own_zone: bool,
        pub set: std::sync::atomic::AtomicU32,
        /// ONVIF wants HTTP Digest instead of a login in the message.
        pub http_digest: bool,
        /// It moves, it has a speaker, it answers any address, it hangs up on a wrong one.
        pub moves: bool,
        pub speaker: bool,
        pub any: bool,
        pub hangs_up: bool,
        /// It's a recorder with so many cameras more, and these (from 1) don't move.
        pub more: usize,
        pub still: Vec<usize>,
        /// Logins it refused, and the addresses it was asked for (also the profiles it was told to move).
        pub wrong: Mutex<u32>,
        pub asked: Mutex<Vec<String>>,
    }

    const PROFILES: &str = r#"
<trt:Profiles token="P101" fixed="true"><tt:Name>mainStream</tt:Name>
 <tt:VideoSourceConfiguration token="V"><tt:Name>V</tt:Name><tt:SourceToken>VideoSource_1</tt:SourceToken></tt:VideoSourceConfiguration>
 <tt:VideoEncoderConfiguration token="E1"><tt:Encoding>H264</tt:Encoding><tt:Resolution><tt:Width>2560</tt:Width><tt:Height>1440</tt:Height></tt:Resolution></tt:VideoEncoderConfiguration>PTZ</trt:Profiles>
<trt:Profiles token="P102" fixed="true"><tt:Name>subStream</tt:Name>
 <tt:VideoSourceConfiguration token="V"><tt:Name>V</tt:Name><tt:SourceToken>VideoSource_1</tt:SourceToken></tt:VideoSourceConfiguration>
 <tt:VideoEncoderConfiguration token="E2"><tt:Encoding>H264</tt:Encoding><tt:Resolution><tt:Width>640</tt:Width><tt:Height>360</tt:Height></tt:Resolution></tt:VideoEncoderConfiguration></trt:Profiles>
<trt:Profiles token="P103" fixed="true"><tt:Name>thirdStream</tt:Name>
 <tt:VideoSourceConfiguration token="V"><tt:Name>V</tt:Name><tt:SourceToken>VideoSource_1</tt:SourceToken></tt:VideoSourceConfiguration>
 <tt:VideoEncoderConfiguration token="E3"><tt:Encoding>JPEG</tt:Encoding><tt:Resolution><tt:Width>1280</tt:Width><tt:Height>720</tt:Height></tt:Resolution></tt:VideoEncoderConfiguration></trt:Profiles>"#;

    impl Cam {
        /// Switch it on. → its port
        pub async fn on(self) -> (Arc<Cam>, u16) {
            let _ = rustls::crypto::ring::default_provider().install_default();
            let cam = Arc::new(self);
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let c = cam.clone();
            tokio::spawn(async move {
                while let Ok((s, _)) = listener.accept().await {
                    tokio::spawn(c.clone().serve(s, port));
                }
            });
            (cam, port)
        }

        async fn serve(self: Arc<Cam>, mut s: tokio::net::TcpStream, port: u16) {
            let mut buf = Vec::new();
            loop {
                let head = loop {
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break i + 4;
                    }
                    if s.read_buf(&mut buf).await.unwrap_or(0) == 0 {
                        return;
                    }
                };
                let text = String::from_utf8_lossy(&buf[..head]).into_owned();
                let of = |name: &str| text.lines().find_map(|l| l.split_once(": ").filter(|(k, _)| k.eq_ignore_ascii_case(name))).map(|(_, v)| v.to_string());
                let len: usize = of("content-length").and_then(|l| l.parse().ok()).unwrap_or(0);
                while buf.len() < head + len {
                    if s.read_buf(&mut buf).await.unwrap_or(0) == 0 {
                        return;
                    }
                }
                let body = String::from_utf8_lossy(&buf[head..head + len]).into_owned();
                buf.drain(..head + len);
                let mut line = text.split_whitespace();
                let (method, uri) = (line.next().unwrap_or(""), line.next().unwrap_or(""));
                let answer = if text.contains(" RTSP/1.0") {
                    self.video(method, uri, of("authorization"), of("require"), &of("cseq").unwrap_or_default())
                } else {
                    Some(self.onvif(method, uri, of("authorization"), &body, port))
                };
                let answer = match method {
                    "GET" => {
                        Some("HTTP/1.1 200 OK\r\nWWW-Authenticate: Basic realm=\"web of it\"\r\nContent-Length: 41\r\n\r\n<html><TITLE>\n  The Camera</TITLE></html>".to_string())
                    }
                    _ => answer,
                };
                let answer = answer.map(|a| if self.server.is_empty() { a } else { a.replacen("\r\n", &format!("\r\nServer: {}\r\n", self.server), 1) });
                match answer {
                    Some(a) if s.write_all(a.as_bytes()).await.is_ok() => {}
                    _ => return,
                }
            }
        }

        fn digest(&self) -> &'static str {
            if self.sha256 { r#"Digest realm="camera", nonce="4f1c", algorithm=SHA-256"# } else { DIGEST }
        }

        /// Is this the right login? (`None`: none was given.)
        fn knows(&self, header: Option<&str>, method: &str, uri: &str) -> Option<bool> {
            let (user, pass) = self.login?;
            let right = rtsp::Auth::asked([self.digest()].into_iter()).header(user, pass, method, uri).unwrap();
            header.map(|h| h == right).inspect(|right| *self.wrong.locked() += !right as u32)
        }

        fn video(&self, method: &str, uri: &str, login: Option<String>, require: Option<String>, cseq: &str) -> Option<String> {
            if method == "OPTIONS" {
                return Some(format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\nPublic: OPTIONS, DESCRIBE, SETUP, PLAY\r\n\r\n"));
            }
            let path = uri.split_once("://").and_then(|(_, r)| r.find('/').map(|i| &r[i..])).unwrap_or("/");
            self.asked.locked().push(path.to_string());
            if self.login.is_some() && self.knows(login.as_deref(), method, uri) != Some(true) {
                return Some(format!("RTSP/1.0 401 Unauthorized\r\nCSeq: {cseq}\r\nWWW-Authenticate: {}\r\n\r\n", self.digest()));
            }
            let kind = self.streams.iter().find(|(p, _)| *p == path).map(|(_, k)| *k).or(self.any.then_some("H264"));
            let Some(kind) = kind else {
                return (!self.hangs_up).then(|| format!("RTSP/1.0 404 Stream Not Found\r\nCSeq: {cseq}\r\n\r\n"));
            };
            let track = if kind == "JPEG" { "m=video 0 RTP/AVP 26\r\n".to_string() } else { format!("m=video 0 RTP/AVP 96\r\na=rtpmap:96 {kind}/90000\r\n") };
            let speaker = if self.speaker && require.is_some() { "m=audio 0 RTP/AVP 0\r\na=sendonly\r\na=control:trackID=3\r\n" } else { "" };
            let sdp = format!("v=0\r\ns=stream\r\n{track}a=control:trackID=1\r\nm=audio 0 RTP/AVP 8\r\na=control:trackID=2\r\na=recvonly\r\n{speaker}");
            Some(format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\nContent-Type: application/sdp\r\nContent-Length: {}\r\n\r\n{sdp}", sdp.len()))
        }

        fn onvif(&self, method: &str, path: &str, login: Option<String>, body: &str, port: u16) -> String {
            let reply = |status: &str, more: &str, x: &str| {
                let x = format!(
                    r#"<?xml version="1.0"?><env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope" xmlns:tt="http://www.onvif.org/ver10/schema"><env:Body>{x}</env:Body></env:Envelope>"#
                );
                format!("HTTP/1.1 {status}\r\n{more}Content-Type: application/soap+xml\r\nContent-Length: {}\r\n\r\n{x}", x.len())
            };
            let now = crate::clock::Utc::now() + crate::clock::Duration::seconds(self.clock.load(Relaxed));
            if body.contains("GetSystemDateAndTime") {
                let t = now.format("<tt:UTCDateTime><tt:Time><tt:Hour>%H</tt:Hour><tt:Minute>%M</tt:Minute><tt:Second>%S</tt:Second></tt:Time><tt:Date><tt:Year>%Y</tt:Year><tt:Month>%m</tt:Month><tt:Day>%d</tt:Day></tt:Date></tt:UTCDateTime>");
                let shown = (now + crate::clock::Duration::seconds(self.shown.load(Relaxed))).format("<tt:LocalDateTime><tt:Time><tt:Hour>%H</tt:Hour><tt:Minute>%M</tt:Minute><tt:Second>%S</tt:Second></tt:Time><tt:Date><tt:Year>%Y</tt:Year><tt:Month>%m</tt:Month><tt:Day>%d</tt:Day></tt:Date></tt:LocalDateTime>");
                return reply("200 OK", "", &format!("<tt:TimeZone><tt:TZ>{}</tt:TZ></tt:TimeZone>{t}{shown}", self.tz.locked()));
            }
            if let Some((user, pass)) = self.login {
                let signed = if self.http_digest {
                    self.knows(login.as_deref(), method, path) == Some(true)
                } else if let Some(created) = crate::xml::tag_text(body, "Created") {
                    use base64::Engine;
                    let nonce = base64::engine::general_purpose::STANDARD.decode(crate::xml::tag_text(body, "Nonce").unwrap()).unwrap();
                    let digest = crate::onvif::password_digest(&nonce, &created, pass);
                    let near = crate::clock::DateTime::parse_from_rfc3339(&created).is_ok_and(|c| (c.timestamp() - now.timestamp()).abs() < 5);
                    let right = near && body.contains(&digest) && crate::xml::tag_text(body, "Username").as_deref() == Some(user);
                    *self.wrong.locked() += !right as u32;
                    right
                } else {
                    false
                };
                if !signed {
                    return if self.http_digest && login.is_none() && !body.contains("<Security") {
                        format!("HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: {DIGEST}\r\nContent-Length: 0\r\n\r\n")
                    } else {
                        reply(
                            "400 Bad Request",
                            "",
                            "<env:Fault><env:Code><env:Value>env:Sender</env:Value><env:Subcode><env:Value>ter:NotAuthorized</env:Value></env:Subcode></env:Code><env:Reason><env:Text>Sender not Authorized</env:Text></env:Reason></env:Fault>",
                        )
                    };
                }
            }
            let token = crate::xml::tag_text(body, "ProfileToken").unwrap_or_default();
            let x = if body.contains("<SetSystemDateAndTime") {
                self.set.fetch_add(1, Relaxed);
                self.clock.store((crate::onvif::camera_clock(body).unwrap().timestamp_millis() - crate::clock::Utc::now().timestamp_millis() + 500).div_euclid(1000), Relaxed);
                let tz = crate::xml::tag_text(body, "TZ").unwrap_or_default();
                if let Some(hours) = tz.strip_prefix("UTC").and_then(|h| h.split(':').next()?.parse::<i64>().ok()).filter(|_| !self.own_zone) {
                    self.shown.store(-hours * 3600, Relaxed);
                }
                *self.tz.locked() = tz;
                String::new()
            } else if body.contains("GetDeviceInformation") {
                "<tds:Manufacturer>ACME</tds:Manufacturer><tds:Model>DS-1</tds:Model>".to_string()
            } else if body.contains("GetCapabilities") {
                // (An address only the camera itself knows.)
                let ptz = if self.moves { "<tt:PTZ><tt:XAddr>http://10.9.8.7/onvif/ptz</tt:XAddr></tt:PTZ>" } else { "" };
                format!("<tt:Media><tt:XAddr>http://10.9.8.7/onvif/media</tt:XAddr></tt:Media><tt:Events><tt:XAddr>http://10.9.8.7/onvif/events</tt:XAddr></tt:Events>{ptz}")
            } else if body.contains("CreatePullPointSubscription") {
                "<wsa5:Address>http://10.9.8.7/onvif/pull</wsa5:Address>".into()
            } else if body.contains("PullMessages") {
                r#"<wsnt:NotificationMessage><wsnt:Topic>tns1:Monitoring/OperatingTime/LastReboot</wsnt:Topic><wsnt:Message><tt:Message PropertyOperation="Initialized"><tt:Data><tt:SimpleItem Name="Status" Value="2026-11-05T06:07:08Z"/></tt:Data></tt:Message></wsnt:Message></wsnt:NotificationMessage>"#.into()
            } else if body.contains("GetProfiles") {
                let of = |n: usize| {
                    let ptz =
                        if self.moves && !self.still.contains(&n) { r#"<tt:PTZConfiguration token="Z"><tt:NodeToken>N</tt:NodeToken></tt:PTZConfiguration></"# } else { "</" };
                    PROFILES.replace("PTZ</", ptz).replace("P10", &format!("P{n}0")).replace("VideoSource_1", &format!("VideoSource_{n}"))
                };
                (1..=self.more + 1).map(of).collect()
            } else if body.contains("GetStreamUri") {
                format!("<tt:Uri>rtsp://default:OEM@192.168.7.7:{port}/Streaming/Channels/{}?transportmode=unicast&amp;profile=Profile_{}</tt:Uri>", &token[1..], &token[1..])
            } else if body.contains("<ContinuousMove") {
                self.asked.locked().push(token);
                String::new()
            } else if body.contains("GetAudioOutputConfigurationOptions") {
                "<trt:Options><tt:OutputTokensAvailable>O</tt:OutputTokensAvailable><tt:OutputLevelRange><tt:Min>0</tt:Min><tt:Max>80</tt:Max></tt:OutputLevelRange></trt:Options>"
                    .to_string()
            } else if body.contains("GetAudioOutputConfigurations") {
                let one = |n: usize| {
                    format!(
                        r#"<trt:Configurations token="A{n}"><tt:Name>out</tt:Name><tt:UseCount>1</tt:UseCount><tt:OutputToken>O</tt:OutputToken><tt:OutputLevel>{}</tt:OutputLevel></trt:Configurations>"#,
                        self.volume.load(Relaxed)
                    )
                };
                (0..=self.more).map(one).collect()
            } else if body.contains("<SetAudioOutputConfiguration") {
                assert!(body.contains(r#"token="A0""#) && body.contains("<tt:OutputToken>O</tt:OutputToken>"), "{body}");
                self.volume.store(crate::xml::tag_text(body, "OutputLevel").unwrap().parse().unwrap(), Relaxed);
                String::new()
            } else if body.contains("GetNodes") {
                let space = |name: &str| format!("<tt:{name}><tt:URI>x</tt:URI><tt:XRange><tt:Min>-1</tt:Min><tt:Max>1</tt:Max></tt:XRange></tt:{name}>");
                format!(
                    "<tptz:PTZNode token=\"N\"><tt:SupportedPTZSpaces>{}{}</tt:SupportedPTZSpaces></tptz:PTZNode>",
                    space("ContinuousPanTiltVelocitySpace"),
                    space("ContinuousZoomVelocitySpace")
                )
            } else {
                return reply("400 Bad Request", "", "<env:Fault><env:Reason><env:Text>Optional Action Not Implemented</env:Text></env:Reason></env:Fault>");
            };
            reply("200 OK", "", &x)
        }
    }

    const DIGEST: &str = r#"Digest realm="camera", nonce="4f1c""#;

    /// As typed into the camera window.
    fn typed(url: &str, port: u16) -> CameraConfig {
        let mut c = CameraConfig { url: url.into(), ..Default::default() };
        c.ptz.port = port;
        c
    }

    pub fn whole() -> Cam {
        Cam {
            streams: vec![("/Streaming/Channels/101", "H264"), ("/Streaming/Channels/102", "H264")],
            login: Some(("admin", "p@ss word")),
            moves: true,
            speaker: true,
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn a_speaker_is_turned_up_to_its_loudest() {
        let (cam, port) = Cam { volume: 35.into(), ..whole() }.on().await;
        let url = format!("rtsp://admin:p%40ss%20word@127.0.0.1:{port}/Streaming/Channels/101");
        let c = typed(&url, port);
        let t = Target::from(&c, &c.ptz).unwrap();
        assert_eq!(Onvif::default().speaker_to_full(&t).await.unwrap(), Some((35, 80)));
        assert_eq!(cam.volume.load(Relaxed), 80);
        assert_eq!(Onvif::default().speaker_to_full(&t).await.unwrap(), None);
        // A recorder's other speakers are left alone.
        let (cam, port) = Cam { volume: 35.into(), more: 1, ..whole() }.on().await;
        let c = typed(&url.replace(&c.ptz.port.to_string(), &port.to_string()), port);
        assert!(Onvif::default().speaker_to_full(&Target::from(&c, &c.ptz).unwrap()).await.is_err());
        assert_eq!(cam.volume.load(Relaxed), 35);
    }

    #[tokio::test]
    async fn asks_a_camera_what_it_can_do() {
        // (Its clock is three hours off, so the usual login counts for nothing.)
        for (cam, what) in [(Cam { clock: 10_800.into(), ..whole() }, "wrong clock"), (Cam { http_digest: true, ..whole() }, "HTTP Digest"), (whole(), "usual")] {
            let (cam, port) = cam.on().await;
            let url = format!("rtsp://admin:p%40ss%20word@127.0.0.1:{port}/Streaming/Channels/101");
            let r = check(&typed(&url, port), 1).await;
            assert_eq!((r.control_port, r.control_error.as_deref(), r.maker.as_str(), r.model.as_str()), (port, None, "ACME", "DS-1"), "{what}");
            assert!(r.pan && r.zoom && !r.refused && r.channels == 1, "{what}: {r:?}");
            // Its own addresses: at the host and with the login typed, without what only ONVIF needs.
            assert_eq!((r.main.as_str(), r.sub.as_str()), (url.as_str(), url.replace("101", "102").as_str()), "{what}");
            // (The MJPEG one is left out.)
            assert_eq!(r.streams.iter().map(|s| (s.width, s.height)).collect::<Vec<_>>(), [(2560, 1440), (640, 360)], "{what}");
            assert_eq!((r.talk, r.talk_url.as_str(), r.talk_codec.as_str()), (true, url.as_str(), "PCMU"), "{what}");
            // At most two logins were refused on the way.
            assert!(*cam.wrong.locked() <= 2, "{what}: {} wrong logins", *cam.wrong.locked());
        }
    }

    #[tokio::test]
    async fn tells_whose_it_is_without_a_login() {
        let (cam, port) = Cam { server: "Dahua Rtsp Server", ..whole() }.on().await;
        let s = signs_at("127.0.0.1", &[port], &[port]).await;
        let own: Vec<&str> = s.iter().map(String::as_str).filter(|s| s.starts_with("web") || s.starts_with("video")).collect();
        assert_eq!(own, ["video server: Dahua Rtsp Server", "video realm: camera", "web server: Dahua Rtsp Server", "web realm: web of it", "web title: The Camera"]);
        assert_eq!(*cam.wrong.locked(), 0, "no login was tried");
        assert!(signs_at("127.0.0.1", &[1], &[1]).await.iter().all(|s| !s.starts_with("web") && !s.starts_with("video")));
        assert!(known_maker("HIKVISION") && known_maker("Dahua Technology") && !known_maker("IPCamera") && !known_maker("ONVIF") && !known_maker(""));
    }

    #[tokio::test]
    async fn a_camera_that_only_shows() {
        let (_cam, port) = Cam { moves: false, speaker: false, login: None, ..whole() }.on().await;
        let r = check(&typed(&format!("rtsp://127.0.0.1:{port}/Streaming/Channels/101"), port), 1).await;
        assert!(!r.pan && !r.zoom && !r.talk && r.control_error.is_none(), "{r:?}");
        assert!(r.talk_error.as_deref().is_some_and(|e| e.contains("two-way audio")), "{r:?}");
        // The same when the address typed isn't one of its own (which says nothing about a speaker).
        let r = check(&typed(&format!("rtsp://127.0.0.1:{port}/stream1"), port), 1).await;
        assert!(r.talk_error.as_deref().is_some_and(|e| e.contains("two-way audio")), "{r:?}");
        // (No login was typed: the camera's own one stays out of it.)
        assert_eq!(r.main, format!("rtsp://127.0.0.1:{port}/Streaming/Channels/101"));
    }

    #[tokio::test]
    async fn moves_the_camera_that_is_watched() {
        let (cam, port) = Cam { more: 3, still: vec![2], ..whole() }.on().await;
        let watched = |path: &str| typed(&format!("rtsp://admin:p%40ss%20word@127.0.0.1:{port}{path}"), port);
        let go = async |path: &str| {
            let c = watched(path);
            Onvif::default().move_continuous(&Target::from(&c, &c.ptz).unwrap(), 0.5, 0.0, 0.0).await.map(|_| cam.asked.locked().pop().unwrap())
        };
        // Found by the stream's address, by the number in one the recorder writes in another way, or else the first.
        for (path, moved) in [("/Streaming/Channels/302", "P301"), ("/Streaming/Channels/101", "P101"), ("/h264/ch4/main/av_stream", "P401"), ("/stream1", "P101")] {
            assert_eq!(go(path).await.unwrap(), moved, "{path}");
        }
        // One that can't move says so, instead of moving another.
        assert!(go("/Streaming/Channels/201").await.unwrap_err().to_string().contains("doesn't pan"));
        let r = check(&watched("/Streaming/Channels/401"), 4).await;
        assert_eq!((r.channels, r.pan, r.main.ends_with("/401"), r.sub.ends_with("/402")), (4, true, true, true), "{r:?}");
        assert!(!check(&watched("/Streaming/Channels/201"), 2).await.pan);
        // Two lenses on one motor, which only one of them names: both can move.
        let (cam, port) = Cam { more: 1, still: vec![2], ..whole() }.on().await;
        let c = typed(&format!("rtsp://admin:p%40ss%20word@127.0.0.1:{port}/Streaming/Channels/201"), port);
        assert!(check(&c, 2).await.pan);
        Onvif::default().move_continuous(&Target::from(&c, &c.ptz).unwrap(), 0.5, 0.0, 0.0).await.unwrap();
        assert_eq!(cam.asked.locked().pop().unwrap(), "P101");
    }

    #[tokio::test]
    async fn a_wrong_password_is_tried_only_a_few_times() {
        let (cam, port) = whole().on().await;
        let mut wrong = typed(&format!("rtsp://admin:oops@127.0.0.1:{port}/Streaming/Channels/101"), port);
        let r = check(&wrong, 1).await;
        assert!(r.refused && r.control_error.as_deref().is_some_and(|e| e.contains("refused the user name or password")), "{r:?}");
        assert!(*cam.wrong.locked() <= 3, "{} wrong logins", *cam.wrong.locked());
        // Nor does looking for the streams go on for ever.
        *cam.wrong.locked() = 0;
        let tries = (0..40).map(|i| vec![format!("rtsp://admin:oops@127.0.0.1:{port}/try{i}")]).collect();
        let f = find(&FindReq { tries, ports: Vec::new() }).await;
        assert!(f.main.is_empty() && f.error.as_deref().is_some_and(|e| e.contains("refused")), "{f:?}");
        assert!(*cam.wrong.locked() <= 3, "{} wrong logins", *cam.wrong.locked());
        // Without a login it says so.
        wrong.url = format!("rtsp://127.0.0.1:{port}/Streaming/Channels/101");
        assert!(check(&wrong, 1).await.control_error.is_some_and(|e| e.contains("wants a user name")));
    }

    #[tokio::test]
    async fn finds_the_streams() {
        for hangs_up in [false, true] {
            let (cam, port) = Cam { hangs_up, streams: vec![("/live/ch00_0", "H265"), ("/live/ch00_1", "H264"), ("/snap", "JPEG")], ..whole() }.on().await;
            let at = |path: &str| format!("rtsp://admin:p%40ss%20word@127.0.0.1:{port}{path}");
            let tries = vec![vec![at("/11"), at("/12")], vec![at("/snap")], vec![at("/live/ch00_0"), at("/live/none"), at("/live/ch00_1")], vec![at("/later")]];
            let f = find(&FindReq { tries, ports: Vec::new() }).await;
            assert_eq!((f.main.as_str(), f.sub.as_str(), f.codec.as_str()), (at("/live/ch00_0").as_str(), at("/live/ch00_1").as_str(), "H265"), "{f:?}");
            assert!(f.ports.contains(&port) && !f.any && f.error.is_none() && f.tried == 3, "{f:?}");
            assert!(!cam.asked.locked().iter().any(|a| a == "/later"));
        }
    }

    #[tokio::test]
    async fn finds_streams_at_an_unusual_port() {
        let (cam, port) = Cam { login: None, streams: vec![("/live/ch00_0", "H264"), ("/live/ch00_1", "H264")], ..whole() }.on().await;
        // Something else on the network that isn't a camera's video.
        let web = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let web_port = web.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = web.accept().await {
                let _ = s.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n").await;
            }
        });
        assert_eq!(video_ports("127.0.0.1", &[web_port, port]).await, [port]);
        assert!(video_ports("127.0.0.1", &[web_port]).await.is_empty());
        // The usual addresses are for port 554: the camera's own port is tried instead, each address once.
        let at = |path: &str| format!("rtsp://127.0.0.1:554{path}");
        let tries = vec![vec![at("/11"), at("/12")], vec![at("/11").replace("554", "8554")], vec![at("/live/ch00_0"), at("/live/ch00_1")]];
        let f = find(&FindReq { tries, ports: vec![port] }).await;
        assert_eq!((f.main, f.sub), (format!("rtsp://127.0.0.1:{port}/live/ch00_0"), format!("rtsp://127.0.0.1:{port}/live/ch00_1")));
        assert_eq!(cam.asked.locked().iter().filter(|a| *a == "/11").count(), 1);
    }

    #[tokio::test]
    async fn says_why_no_stream_was_found() {
        // Only in a format that can't be recorded.
        for (kind, name) in [("JPEG", "MJPEG"), ("AV1", "AV1")] {
            let (_cam, port) = Cam { login: None, streams: vec![("/snap", kind)], ..whole() }.on().await;
            let at = |path: &str| vec![format!("rtsp://127.0.0.1:{port}{path}")];
            let f = find(&FindReq { tries: vec![at("/11"), at("/snap")], ports: vec![port] }).await;
            assert!(f.main.is_empty() && f.tried == 2 && f.other == name && f.error.is_none(), "{f:?}");
        }
        // A stream whatever is asked for: the first address will do, and the page can say so.
        let (_cam, port) = Cam { login: None, any: true, ..whole() }.on().await;
        let at = |path: &str| format!("rtsp://127.0.0.1:{port}{path}");
        let f = find(&FindReq { tries: vec![vec![at("/11"), at("/12")]], ports: Vec::new() }).await;
        assert!(f.any && f.main == at("/11") && f.sub == at("/12"), "{f:?}");
    }

    /// Test connection passes on what the camera itself answered (needs ffmpeg: skipped without).
    #[tokio::test]
    async fn test_connection_says_what_the_camera_answered() {
        if !crate::ffmpeg::for_tests() {
            return;
        }
        let (cam, port) = whole().on().await;
        let probe = async |login: &str| crate::ffmpeg::probe("ffmpeg", &format!("rtsp://{login}@127.0.0.1:{port}/wrong"), "tcp").await.error.unwrap_or_default();
        assert_eq!(probe("admin:p%40ss%20word").await, "the camera answered 404 Stream Not Found to DESCRIBE");
        *cam.wrong.locked() = 0;
        assert_eq!(probe("admin:oops").await, "the camera answered 401 Unauthorized to DESCRIBE");
        assert_eq!(*cam.wrong.locked(), 1, "one login a test");
    }

    // ---------------------------------------------------------------- the parts

    #[test]
    fn own_addresses_are_cleaned() {
        let own = |given: &str, plain: bool| own_address(given, "192.168.1.5", "admin", "s3cret", plain).unwrap();
        // Dahua: what asks for ONVIF's kind of stream goes, the rest stays.
        let dahua = "rtsp://10.0.0.9:554/cam/realmonitor?channel=1&subtype=0&unicast=true&proto=Onvif";
        assert_eq!(own(dahua, true), "rtsp://admin:s3cret@192.168.1.5:554/cam/realmonitor?channel=1&subtype=0");
        assert_eq!(own(dahua, false), "rtsp://admin:s3cret@192.168.1.5:554/cam/realmonitor?channel=1&subtype=0&unicast=true&proto=Onvif");
        // Without a port, as the camera gave it. A lone "?" stays.
        assert_eq!(own("rtsp://10.0.0.9/11?", true), "rtsp://admin:s3cret@192.168.1.5/11?");
        // XMeye cameras: an account of the camera's own (CVE-2025-65857) becomes the one typed, coded the same way.
        let coded = own("rtsp://10.0.0.9:554/user=default_password=6QNMIQGe_channel=1_stream=0.sdp?real_stream", true);
        assert_eq!(coded, format!("rtsp://admin:s3cret@192.168.1.5:554/user=admin_password={}_channel=1_stream=0.sdp?real_stream", xm_hash("s3cret")));
        assert!(own_address("http://10.0.0.9/video.mjpg", "192.168.1.5", "a", "b", true).is_none());
        // The coded form of an empty password is well known.
        assert_eq!(xm_hash(""), "tlJwpbo6");
    }

    #[test]
    fn chooses_what_to_record_and_what_to_watch() {
        let of = |sizes: &[(u32, u32)]| -> Vec<Profile> {
            let one = |(i, &(width, height)): (usize, &(u32, u32))| {
                let mut p = Profile::default();
                (p.address, p.width, p.height) = (format!("rtsp://c/{i}"), width, height);
                p
            };
            sizes.iter().enumerate().map(one).collect()
        };
        let pick = |sizes: &[(u32, u32)]| {
            let list = of(sizes);
            let (main, sub) = choose(&list);
            (main.map(|m| m.width), sub.map(|s| s.width))
        };
        assert_eq!(pick(&[(3840, 2160), (1280, 720), (640, 480), (352, 288)]), (Some(3840), Some(640)));
        assert_eq!(pick(&[(1920, 1080), (352, 288), (176, 144)]), (Some(1920), Some(352)));
        assert_eq!(pick(&[(1920, 1080)]), (Some(1920), None));
        assert_eq!(pick(&[]), (None, None));
    }

    #[test]
    fn reads_the_kind_of_video() {
        let sdp = "v=0\r\nm=audio 0 RTP/AVP 0\r\na=rtpmap:0 PCMU/8000\r\nm=video 0 RTP/AVP 98\r\na=rtpmap:98 H265/90000\r\na=fmtp:98 x\r\nm=application 0 RTP/AVP 107\r\na=rtpmap:107 vnd.onvif.metadata/90000\r\n";
        assert_eq!(video(sdp), ["H265"]);
        assert_eq!(video("v=0\nm=video 0 RTP/AVP 26\n"), ["JPEG"]);
        assert!(video("v=0\r\nm=audio 0 RTP/AVP 0\r\n").is_empty());
    }
}
