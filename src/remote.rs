//! Other GAZE servers (Settings → Other GAZE servers), e.g. home and a holiday house, or home and the shop. Each is
//! reached at its own address with an API token made on that server. Its cameras are cameras here by themselves
//! (`keep_in_step`): their live video comes from there, and what is recorded there (the timeline, alerts) is read
//! there when it is asked for. Nothing of them is recorded here.

use crate::config::{CameraConfig, Config, RemoteServer};
use crate::manager::Manager;
use crate::sync::{MutexExt, RwLockExt};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use std::time::{Duration, Instant};

/// A client for that server: a GAZE with its own certificate (not a trusted
/// one) accepted when allowed, and redirects not followed (the token would
/// go wherever they point; see `refused`).
fn builder(r: &RemoteServer) -> reqwest::ClientBuilder {
    reqwest::Client::builder().danger_accept_invalid_certs(r.trust_own_cert).redirect(reqwest::redirect::Policy::none())
}

/// The servers as they are in the settings, for the video of the cameras brought in from them. (ffmpeg fetches that, and
/// the address a camera got when it was brought in stays as it was.)
static SERVERS: RwLock<Vec<RemoteServer>> = RwLock::new(Vec::new());

/// At the start, and whenever the settings are changed.
pub fn configure(servers: &[RemoteServer]) {
    *SERVERS.writer() = servers.to_vec();
}

/// How to fetch the video of a camera of another GAZE.
#[derive(Debug, PartialEq)]
pub struct Way {
    pub url: String,
    pub token: String,
    /// Any certificate will do. (Unless the settings say that an authority must vouch for that of this server.)
    pub any_certificate: bool,
}

/// The way that a camera's address (`gaze://…`) stands for just now: with the token the settings have for that server.
/// (When it got a new one, its cameras go on by themselves.)
pub fn way(camera_url: &str) -> Option<Way> {
    way_by(camera_url, &SERVERS.reader())
}

fn way_by(camera_url: &str, servers: &[RemoteServer]) -> Option<Way> {
    let (url, given) = crate::ffmpeg::gaze_url(camera_url)?;
    let its: Vec<_> = servers.iter().filter(|r| url.starts_with(&format!("{}/", base(r)))).collect();
    let known = its.iter().map(|r| r.token.trim()).filter(|t| !t.is_empty());
    let token = if known.clone().any(|t| t == given) { None } else { known.clone().next() };
    Some(Way { any_certificate: url.starts_with("https://") && its.iter().all(|r| r.trust_own_cert), token: token.map_or(given, String::from), url })
}

/// ffmpeg takes another GAZE for a web page, and says so if no video comes ("Server returned 5XX …"). → what that means
/// (what `said`, if it is something else, or a camera of this GAZE)
pub fn in_words(camera_url: &str, said: String) -> String {
    let means = [
        ("Server returned 401", "the other GAZE refused the token"),
        ("Server returned 403", "the other GAZE refused to show this camera"),
        ("Server returned 404", "the other GAZE has no such camera"),
        ("Server returned 5XX", "the other GAZE has no picture of this camera just now"),
        ("camera closed the stream", "the other GAZE ended the video"),
    ];
    let there = crate::ffmpeg::gaze_url(camera_url).is_some();
    means.iter().find(|(code, _)| there && said.contains(code)).map_or(said, |(_, words)| (*words).to_string())
}

/// Why the video of a camera of another GAZE doesn't come: what that GAZE says to it (read after "the other GAZE …"),
/// and what to do. Nothing, if it sends it.
pub async fn no_video(way: &Way) -> Option<String> {
    let c = reqwest::Client::builder().danger_accept_invalid_certs(way.any_certificate).redirect(reqwest::redirect::Policy::none());
    let c = c.timeout(Duration::from_secs(20)).build().ok()?;
    let resp = match c.get(&way.url).bearer_auth(&way.token).send().await {
        Ok(r) => r,
        Err(e) => return Some(format!("can't reach it ({}; see Settings → Other GAZE servers)", no_way(&e))),
    };
    let status = resp.status();
    if status.is_success() {
        return None;
    }
    if status == reqwest::StatusCode::UNAUTHORIZED {
        return Some("it doesn't know this token (any more): make a new one there (👤 menu → API tokens), and put it in here (Settings → Other GAZE servers)".into());
    }
    if let Some(to) = moved(&resp) {
        return Some(format!("it now only answers on its secure address: in this camera's settings, make its addresses begin with gazes:// (not gaze://) and lead to {to}"));
    }
    let said = resp.json::<serde_json::Value>().await.ok().and_then(|v| Some(v["error"].as_str()?.to_string()));
    Some(format!("it says: {}", said.unwrap_or_else(|| status.to_string())))
}

fn client(r: &RemoteServer, secs: u64) -> reqwest::Result<reqwest::Client> {
    builder(r).timeout(Duration::from_secs(secs)).build()
}

/// A GAZE from 1.0.53 on sends requests to its plain (http) address on to its secure one: → which that is (host:port).
fn moved(resp: &reqwest::Response) -> Option<String> {
    let to = resp.headers().get(reqwest::header::LOCATION).filter(|_| resp.status().is_redirection())?;
    let to = reqwest::Url::parse(to.to_str().ok()?).ok().filter(|to| to.scheme() == "https")?;
    Some(format!("{}:{}", to.host_str()?, to.port_or_known_default().unwrap_or(443)))
}

/// Why its answer is no good, and what to change.
fn refused(resp: &reqwest::Response) -> String {
    match moved(resp) {
        Some(to) => format!("it now only answers on its secure address: change its address to https://{to} and tick \"trust its own certificate\""),
        None => format!("it answered {}", resp.status()),
    }
}

/// Why there is no connection to it. (The certificate comes first: reqwest counts that as "couldn't connect" too.)
fn no_way(e: &reqwest::Error) -> &'static str {
    let mut whys = std::iter::successors(std::error::Error::source(e), |e| e.source());
    if whys.any(|w| w.to_string().contains("certificate")) {
        "its certificate isn't trusted — tick \"trust its own certificate\""
    } else if e.is_connect() || e.is_timeout() {
        "check the address, and that it's switched on"
    } else {
        "connection failed"
    }
}

fn base(r: &RemoteServer) -> String {
    r.url.trim().trim_end_matches('/').to_string()
}

/// Every camera it offers (or why it can't be reached), asked now.
pub async fn cameras_fresh(r: &RemoteServer) -> serde_json::Value {
    CACHE.locked().remove(&format!("{}|{}", base(r), r.token));
    cameras_cached(r).await
}

static CACHE: LazyLock<Mutex<HashMap<String, (Instant, serde_json::Value)>>> = LazyLock::new(Default::default);

/// The same, kept a few seconds.
pub async fn cameras_cached(r: &RemoteServer) -> serde_json::Value {
    let key = format!("{}|{}", base(r), r.token);
    if let Some((t, v)) = CACHE.locked().get(&key)
        && t.elapsed() < Duration::from_secs(10)
    {
        return v.clone();
    }
    let res: anyhow::Result<serde_json::Value> = async {
        let resp = client(r, 8)?.get(format!("{}/api/status", base(r))).bearer_auth(r.token.trim()).send().await.map_err(|e| anyhow::anyhow!("can't reach it ({})", no_way(&e)))?;
        if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
            anyhow::bail!("the token was refused — make a new one on that GAZE (👤 menu → API tokens)");
        }
        if !resp.status().is_success() {
            anyhow::bail!("{}", refused(&resp));
        }
        let s: serde_json::Value = resp.json().await?;
        let cams: Vec<serde_json::Value> = s["cameras"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|c| {
                        // (One that it has from another GAZE itself: two servers that show each other's cameras would
                        // otherwise pass them to and fro.)
                        // (Not known of one that is only connected while somebody looks at it.)
                        let state = &c["streams"]["main"]["state"];
                        let online = (state != "idle").then(|| state == "connected");
                        let elsewhere = c["url"].as_str().is_some_and(|u| u.starts_with("gaze://") || u.starts_with("gazes://"));
                        serde_json::json!({"id": c["id"], "name": c["name"], "online": online, "has_sub": c["streams"]["sub"].is_object(),
                            "enabled": c["enabled"].as_bool().unwrap_or(true), "elsewhere": elsewhere})
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(serde_json::json!({"ok": true, "server": s["name"], "boot": s["boot"], "cameras": cams}))
    }
    .await;
    let v = res.unwrap_or_else(|e| serde_json::json!({"ok": false, "error": format!("{e:#}"), "cameras": []}));
    CACHE.locked().insert(key, (Instant::now(), v.clone()));
    v
}

// ---------- cameras brought in from another server ----------

/// A camera here whose footage is on another server.
#[derive(Clone)]
pub struct Imported {
    /// Its id and name here.
    pub id: String,
    pub name: String,
    pub server: RemoteServer,
    /// Its id there.
    pub remote_id: String,
}

/// Every imported camera (with its server still in the list).
pub fn imported(cfg: &Config) -> Vec<Imported> {
    cfg.cameras
        .iter()
        .filter_map(|c| {
            let src = c.remote.as_ref()?;
            let server = cfg.remotes.iter().find(|r| base(r) == src.server.trim().trim_end_matches('/'))?.clone();
            Some(Imported { id: c.id.clone(), name: c.name.clone(), server, remote_id: src.camera.clone() })
        })
        .collect()
}

pub fn find(cfg: &crate::config::Config, id: &str) -> Option<Imported> {
    imported(cfg).into_iter().find(|i| i.id == id)
}

/// Ask that server for something (a path with its query, e.g.
/// "api/timeline?…"), passing on the range asked for (video).
pub async fn fetch(r: &RemoteServer, method: reqwest::Method, path: &str, range: Option<&str>, body: Option<Vec<u8>>) -> anyhow::Result<reqwest::Response> {
    let c = builder(r).connect_timeout(Duration::from_secs(8)).build()?;
    let mut q = c.request(method, format!("{}/{}", base(r), path.trim_start_matches('/'))).bearer_auth(r.token.trim());
    if let Some(range) = range {
        q = q.header(reqwest::header::RANGE, range);
    }
    if let Some(b) = body {
        q = q.header(reqwest::header::CONTENT_TYPE, "application/json").body(b);
    }
    let resp = q.send().await?;
    // Passed on as it is, a redirect would send the browser to that server.
    if resp.status().is_redirection() {
        anyhow::bail!("{}", refused(&resp));
    }
    Ok(resp)
}

/// JSON that came from there, made to read as this server's: its camera
/// id becomes the one here, and addresses of its files point here (they
/// are passed on from there).
pub fn localize(v: &mut serde_json::Value, imp: &Imported) {
    use serde_json::Value;
    match v {
        Value::Object(map) => {
            for (k, x) in map.iter_mut() {
                match x {
                    Value::String(s) if k == "camera" && *s == imp.remote_id => *s = imp.id.clone(),
                    Value::String(s) if k == "camera_name" => *s = imp.name.clone(),
                    _ => localize(x, imp),
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|x| localize(x, imp)),
        Value::String(s) if (s.starts_with("media/") || s.starts_with("api/") || s.starts_with("/media/")) => {
            *s = localize_text(s, imp);
        }
        _ => {}
    }
}

/// Addresses in text (a video playlist) pointed here.
pub fn localize_text(s: &str, imp: &Imported) -> String {
    let (r, l) = (crate::library::enc(&imp.remote_id), crate::library::enc(&imp.id));
    let mut out = s.to_string();
    for p in ["media/", "api/hls-file/", "api/hls/", "api/scrub/"] {
        out = out.replace(&format!("{p}{r}/"), &format!("{p}{l}/"));
    }
    out
}

/// Read JSON from there (a list of alerts, a timeline), localized.
pub async fn json(imp: &Imported, path: &str) -> anyhow::Result<serde_json::Value> {
    // One that didn't answer a moment ago isn't waited for again (the Alerts and Recordings pages ask often).
    if let Some(why) = trouble(&imp.server) {
        anyhow::bail!("{}: {why}", imp.server.name);
    }
    let resp = tokio::time::timeout(Duration::from_secs(10), fetch(&imp.server, reqwest::Method::GET, path, None, None)).await??;
    if !resp.status().is_success() {
        anyhow::bail!("{}: {}", imp.server.name, refused(&resp));
    }
    let mut v: serde_json::Value = resp.json().await?;
    localize(&mut v, imp);
    Ok(v)
}

// ---------- its cameras are cameras here ----------

/// The address here of the video of one of a server's cameras (`q`: main or sub).
fn camera_url(r: &RemoteServer, camera: &str, q: &str) -> String {
    let base = base(r);
    let (scheme, host) = match base.split_once("://") {
        Some(("https", h)) => ("gazes", h),
        Some((_, h)) => ("gaze", h),
        None => ("gaze", base.as_str()),
    };
    let token: String = r.token.trim().bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
    format!("{scheme}://gaze:{token}@{host}/{camera}?q={q}")
}

/// Which of the other servers' cameras an address (`gaze://…`) is: its server's address, its id there and which stream.
fn parts(url: &str) -> Option<(String, String, &'static str)> {
    let (url, _) = crate::ffmpeg::gaze_url(url)?;
    let (server, rest) = url.split_once("/live/")?;
    let (camera, q) = rest.split_once("/stream.mp4?q=")?;
    Some((server.to_string(), camera.to_string(), if q == "sub" { "sub" } else { "main" }))
}

/// A camera whose video comes from one of the other GAZE servers: which, and its id there. (Also one that is recorded
/// here, which has no `remote`.)
pub fn from_where<'a>(cfg: &'a Config, cam: &CameraConfig) -> Option<(&'a RemoteServer, String)> {
    let (server, camera, _) = parts(&cam.url)?;
    Some((cfg.remotes.iter().find(|r| base(r) == server)?, camera))
}

/// A camera here for one of a server's cameras: watched here, recorded there.
fn camera_here(cfg: &Config, r: &RemoteServer, camera: &str, name: &str, has_sub: bool) -> anyhow::Result<CameraConfig> {
    if !crate::storage::valid_component(camera) {
        anyhow::bail!("bad camera id");
    }
    let name = if name.trim().is_empty() { camera } else { name.trim() };
    // (Two servers may be called the same, or have cameras with one name.)
    let name = cfg.free_camera_name(&format!("{} – {name}", r.name));
    Ok(CameraConfig {
        id: cfg.new_camera_id(&name),
        name,
        url: camera_url(r, camera, "main"),
        live_url: if has_sub { camera_url(r, camera, "sub") } else { String::new() },
        record_mode: crate::config::RecordMode::Off,
        remote: Some(crate::config::RemoteSource { server: base(r), camera: camera.to_string() }),
        ..Default::default()
    })
}

/// The cameras a server has (`list`, from `cameras_fresh`) that belong here and aren't here yet.
fn missing(cfg: &Config, r: &RemoteServer, list: &[serde_json::Value]) -> Vec<CameraConfig> {
    let mut with = cfg.clone();
    let mut out = Vec::new();
    for c in list {
        let Some(id) = c["id"].as_str() else { continue };
        let wanted = c["enabled"] != false && c["elsewhere"] != true && !r.hidden.iter().any(|h| h == id) && (r.cameras.is_empty() || r.cameras.iter().any(|x| x == id));
        let here = || with.cameras.iter().any(|c| from_where(&with, c).is_some_and(|(s, there)| s.id == r.id && there == id));
        if !wanted || here() {
            continue;
        }
        let Ok(mut cam) = camera_here(&with, r, id, c["name"].as_str().unwrap_or_default(), c["has_sub"] == true) else { continue };
        cam.folder = with.folder_for(&cam.name, &cam.id, "");
        if cam.check_urls().is_ok() && cam.validate().is_ok() {
            with.cameras.push(cam.clone());
            out.push(cam);
        }
    }
    out
}

/// One at a time: a server that is just being removed doesn't get its cameras back.
static CHANGING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// How the last look at each server went (by its id): why it can't be reached, or nothing.
static LOOKED: LazyLock<Mutex<HashMap<String, Option<String>>>> = LazyLock::new(Default::default);

/// Why that server can't be reached, as far as is known (`keep_in_step`).
pub fn trouble(r: &RemoteServer) -> Option<String> {
    LOOKED.locked().get(&r.id).cloned().flatten()
}

/// Ask a server for its cameras.
async fn look(r: &RemoteServer) -> serde_json::Value {
    let v = cameras_fresh(r).await;
    let why = v["error"].as_str().map(String::from);
    let before = LOOKED.locked().insert(r.id.clone(), why.clone());
    match (&before, &why) {
        (None | Some(None), Some(e)) => tracing::warn!("the other GAZE \"{}\" can't be reached: {e}", r.name),
        (Some(Some(_)), None) => tracing::info!("the other GAZE \"{}\" can be reached again", r.name),
        _ => {}
    }
    v
}

/// Take in the cameras of a server that are new (`v`: its answer). One that is gone there stays here until somebody
/// removes it: perhaps the token's account only sees fewer cameras now. (The caller holds `CHANGING`.) → how many
async fn take_in(m: &Arc<Manager>, id: &str, v: &serde_json::Value) -> anyhow::Result<usize> {
    let Some(list) = v["cameras"].as_array() else { return Ok(0) };
    let cfg = m.config();
    if cfg.remotes.iter().find(|r| r.id == id).is_none_or(|r| missing(&cfg, r, list).is_empty()) {
        return Ok(0);
    }
    let (server, new) = m
        .edit_servers(|cfg| {
            let Some(r) = cfg.remotes.iter().find(|r| r.id == id).cloned() else { return Ok(Default::default()) };
            let new = missing(cfg, &r, list);
            cfg.cameras.extend(new.iter().cloned());
            Ok((r.name, new.into_iter().map(|c| c.name).collect::<Vec<_>>()))
        })
        .await?;
    if !new.is_empty() {
        tracing::info!("cameras of the other GAZE \"{server}\" are here now: {}", new.join(", "));
    }
    Ok(new.len())
}

/// The cameras of the other servers stay in step with what those have, for as long as GAZE runs.
pub async fn keep_in_step(m: Arc<Manager>) {
    tokio::time::sleep(Duration::from_secs(5)).await;
    loop {
        let servers = m.config().remotes;
        // (All asked at once: one that is off doesn't hold up the others.)
        let answers = futures_util::future::join_all(servers.iter().map(look)).await;
        for (r, v) in servers.iter().zip(answers) {
            let _g = CHANGING.lock().await;
            // (Not if it was changed in the meantime.)
            if m.config().remotes.contains(r)
                && let Err(e) = take_in(&m, &r.id, &v).await
            {
                tracing::warn!("the cameras of the other GAZE \"{}\" couldn't be taken in: {e:#}", r.name);
            }
        }
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
}

/// Add a server, or change the one with this id. It is asked for its cameras first (`even_off`: saved even if it
/// doesn't answer). → its id, what it said, and how many of its cameras are new here
pub async fn save(m: &Arc<Manager>, mut r: RemoteServer, even_off: bool) -> anyhow::Result<(String, serde_json::Value, usize)> {
    let _g = CHANGING.lock().await;
    r.url = base(&r);
    r.name = r.name.trim().to_string();
    r.token = r.token.trim().to_string();
    if !(r.url.starts_with("http://") || r.url.starts_with("https://")) {
        anyhow::bail!("the address must start with http:// or https://");
    }
    let cfg = m.config();
    let old = cfg.remotes.iter().find(|x| !r.id.is_empty() && x.id == r.id).cloned();
    if !r.id.is_empty() && old.is_none() {
        anyhow::bail!("that server isn't in the list any more");
    }
    if let Some(x) = cfg.remotes.iter().find(|x| x.id != r.id && base(x) == r.url) {
        anyhow::bail!("this server is in the list already, as \"{}\"", x.name);
    }
    // (The page never gets the token: none typed means the one it has.)
    if let Some(o) = &old {
        if r.token.is_empty() {
            r.token = o.token.clone();
        }
        r.cameras = o.cameras.clone();
        r.hidden = o.hidden.clone();
    }
    if r.token.is_empty() {
        anyhow::bail!("paste the API token made on that GAZE");
    }
    let v = cameras_fresh(&r).await;
    if v["ok"] == true && v["boot"] == crate::web::boot_id() {
        anyhow::bail!("that is this GAZE itself");
    }
    if v["ok"] != true && !even_off {
        anyhow::bail!("{}", v["error"].as_str().unwrap_or("it can't be reached"));
    }
    if r.name.is_empty() {
        let host = r.url.split("://").nth(1).unwrap_or_default().split(':').next().unwrap_or_default();
        r.name = v["server"].as_str().filter(|n| !n.trim().is_empty() && *n != cfg.server.name).unwrap_or(host).trim().to_string();
    }
    let id = m
        .edit_servers(|cfg| match cfg.remotes.iter().position(|x| Some(&x.id) == old.as_ref().map(|o| &o.id)) {
            Some(i) => {
                let was = std::mem::replace(&mut cfg.remotes[i], r.clone());
                follow(cfg, &was, &r);
                Ok(r.id.clone())
            }
            None => {
                cfg.remotes.push(r.clone());
                cfg.name_servers();
                Ok(cfg.remotes.last().map(|r| r.id.clone()).unwrap_or_default())
            }
        })
        .await?;
    LOOKED.locked().insert(id.clone(), v["error"].as_str().map(String::from));
    let new = take_in(m, &id, &v).await?;
    Ok((id, v, new))
}

/// A server's address, token or name changed: its cameras here go along.
fn follow(cfg: &mut Config, was: &RemoteServer, now: &RemoteServer) {
    let old_base = base(was);
    for i in 0..cfg.cameras.len() {
        let its = parts(&cfg.cameras[i].url).is_some_and(|(server, ..)| server == old_base);
        if !its {
            continue;
        }
        let renamed = cfg.cameras[i].name.strip_prefix(&format!("{} – ", was.name)).filter(|_| was.name != now.name).map(|rest| format!("{} – {rest}", now.name));
        let renamed = renamed.map(|n| cfg.free_camera_name(&n));
        let c = &mut cfg.cameras[i];
        if let Some(n) = renamed {
            c.name = n;
        }
        if old_base != base(now) || was.token != now.token {
            for u in [&mut c.url, &mut c.live_url] {
                if let Some((_, camera, q)) = parts(u) {
                    *u = camera_url(now, &camera, q);
                }
            }
            if let Some(src) = &mut c.remote {
                src.server = base(now);
            }
        }
    }
}

/// Which of a server's cameras are here: `on` or not, one of them.
pub async fn show(m: &Arc<Manager>, id: &str, camera: &str, on: bool) -> anyhow::Result<()> {
    let _g = CHANGING.lock().await;
    let cfg = m.config();
    let r = cfg.remotes.iter().find(|r| r.id == id).ok_or_else(|| anyhow::anyhow!("no such server"))?;
    let here = cfg.cameras.iter().find(|c| from_where(&cfg, c).is_some_and(|(s, there)| s.id == r.id && there == camera));
    if !on {
        // One that is recorded here has footage: that is for its own window (Settings → Cameras).
        if here.is_some_and(|c| c.remote.is_none()) {
            anyhow::bail!("this camera is recorded here too: remove it under Settings → Cameras");
        }
        if let Some(c) = here {
            m.delete_camera(&c.id, false).await?;
            return Ok(());
        }
    }
    m.edit_servers(|cfg| {
        let Some(r) = cfg.remotes.iter_mut().find(|r| r.id == id) else { return Ok(()) };
        r.hidden.retain(|h| h != camera);
        if on {
            if !r.cameras.is_empty() && !r.cameras.iter().any(|c| c == camera) {
                r.cameras.push(camera.to_string());
            }
        } else {
            r.hidden.push(camera.to_string());
        }
        Ok(())
    })
    .await?;
    if on {
        let v = look(r).await;
        if let Some(e) = v["error"].as_str() {
            anyhow::bail!("{e}");
        }
        take_in(m, id, &v).await?;
    }
    Ok(())
}

/// Record one of a server's cameras here too, with alerts and AI here: from now on it is a camera like this GAZE's own,
/// whose video comes from there.
pub async fn record_here(m: &Arc<Manager>, id: &str, camera: &str) -> anyhow::Result<()> {
    let _g = CHANGING.lock().await;
    m.edit_servers(|cfg| {
        let i = cfg.cameras.iter().position(|c| c.remote.is_some() && from_where(cfg, c).is_some_and(|(s, there)| s.id == id && there == camera));
        let c = &mut cfg.cameras[i.ok_or_else(|| anyhow::anyhow!("that camera isn't here"))?];
        c.remote = None;
        c.record_mode = Default::default();
        tracing::info!("\"{}\" is recorded here too from now on", c.name);
        Ok(())
    })
    .await
}

/// Take a server out, with its cameras. (Nothing changes there. A camera of it that is recorded here stays, with its
/// recordings.) → how many cameras went, and how many stay
pub async fn remove(m: &Arc<Manager>, id: &str) -> anyhow::Result<(usize, usize)> {
    let _g = CHANGING.lock().await;
    let cfg = m.config();
    let r = cfg.remotes.iter().find(|r| r.id == id).cloned().ok_or_else(|| anyhow::anyhow!("no such server"))?;
    let its: Vec<&CameraConfig> = cfg.cameras.iter().filter(|c| from_where(&cfg, c).is_some_and(|(s, _)| s.id == r.id)).collect();
    m.edit_servers(|cfg| {
        cfg.remotes.retain(|x| x.id != id);
        Ok(())
    })
    .await?;
    LOOKED.locked().remove(id);
    let (go, stay): (Vec<_>, Vec<_>) = its.into_iter().partition(|c| c.remote.is_some());
    for c in &go {
        m.delete_camera(&c.id, false).await?;
    }
    tracing::info!("the other GAZE \"{}\" was removed, with {} of its cameras", r.name, go.len());
    Ok((go.len(), stay.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_that_moved_to_https_says_what_to_change() {
        let answer = |status: u16, to: Option<&str>| {
            let mut b = axum::http::Response::builder().status(status);
            if let Some(to) = to {
                b = b.header("location", to);
            }
            reqwest::Response::from(b.body(Vec::<u8>::new()).unwrap())
        };
        let m = refused(&answer(307, Some("https://192.168.1.20:8443/api/status")));
        assert!(m.contains("https://192.168.1.20:8443") && m.contains("trust its own certificate"), "{m}");
        assert_eq!(refused(&answer(503, None)), "it answered 503 Service Unavailable");
        assert_eq!(refused(&answer(302, Some("http://elsewhere/"))), "it answered 302 Found");
    }

    #[tokio::test]
    async fn a_certificate_it_made_itself_will_do_if_the_settings_say_so() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let port = crate::ffmpeg::gaze_tests::with_its_own_certificate();
        let r = RemoteServer { url: format!("https://127.0.0.1:{port}/"), trust_own_cert: false, ..Default::default() };
        let why = async |r: &RemoteServer| {
            let video = way_by(&format!("gazes://gaze:t@{}porch?q=main", r.url.replace("https://", "")), std::slice::from_ref(r)).unwrap();
            assert_eq!(video.any_certificate, r.trust_own_cert);
            (cameras_fresh(r).await["error"].as_str().unwrap_or_default().to_string(), no_video(&video).await.unwrap_or_default())
        };
        let (said, video) = why(&r).await;
        assert!([&said, &video].iter().all(|s| s.contains("tick \"trust its own certificate\"")), "{said}\n{video}");
        let r = RemoteServer { trust_own_cert: true, ..r };
        let (said, video) = why(&r).await;
        assert!(said.contains("the token was refused") && video.contains("doesn't know this token"), "{said}\n{video}");
        let off = RemoteServer { url: "https://127.0.0.1:1/".into(), ..r };
        let (said, video) = why(&off).await;
        assert!([&said, &video].iter().all(|s| s.contains("switched on")), "{said}\n{video}");
    }

    #[test]
    fn the_settings_say_how_to_fetch_the_video() {
        let camera = "gazes://gaze:old@cabin.ts.net:8443/porch?q=sub";
        let server = |url: &str, token: &str, trust_own_cert| RemoteServer { url: url.into(), token: token.into(), trust_own_cert, ..Default::default() };
        let way = |servers: &[RemoteServer]| {
            let w = way_by(camera, servers).unwrap();
            assert_eq!(w.url, "https://cabin.ts.net:8443/live/porch/stream.mp4?q=sub");
            (w.token, w.any_certificate)
        };
        assert_eq!(way(&[]), ("old".to_string(), true), "the server isn't in the settings any more");
        let there = server("https://cabin.ts.net:8443/", "new", false);
        assert_eq!(way(std::slice::from_ref(&there)), ("new".to_string(), false));
        assert_eq!(way(&[server("https://cabin.ts.net:84", "other", false), server("https://cabin.ts.net:8443", "", true)]), ("old".to_string(), true));
        assert_eq!(way(&[there.clone(), server("https://cabin.ts.net:8443", "old", true)]).0, "old", "there twice, with a token each");
        assert!(!way_by("gaze://gaze:x@cabin:8080/porch", &[]).unwrap().any_certificate, "nothing is encrypted there");
        assert_eq!(way_by("rtsp://cabin/porch", &[there]), None);
        // (And ffmpeg's words for what that GAZE answers.)
        let said = "Server returned 5XX Server Error reply";
        assert!(in_words(camera, said.into()).contains("no picture of this camera just now"));
        assert_eq!(in_words("https://cam/video.mp4", said.into()), said);
        assert_eq!(in_words(camera, "Connection refused".into()), "Connection refused");
    }

    /// Home, with a camera of its own, and the cabin.
    fn home() -> Config {
        let mut cfg = Config::default();
        cfg.cameras.push(CameraConfig { id: "front".into(), name: "Front".into(), url: "rtsp://10.0.0.5/main".into(), ..Default::default() });
        cfg.remotes.push(RemoteServer { name: "Cabin".into(), url: "https://cabin:8443".into(), token: "a/b".into(), ..Default::default() });
        cfg.name_servers();
        cfg
    }

    #[test]
    fn its_cameras_are_cameras_here() {
        let mut cfg = home();
        assert_eq!(cfg.remotes[0].id, "s1");
        let list = serde_json::json!([
            {"id": "gate", "name": "Gate", "has_sub": true, "enabled": true},
            {"id": "old", "name": "Old", "enabled": false},
            {"id": "ours", "name": "Front", "elsewhere": true},
            {"id": "shed", "name": "Shed"},
            {"id": "../x", "name": "Bad"}]);
        let list = list.as_array().unwrap();
        let names = |cfg: &Config| missing(cfg, &cfg.remotes[0], list).into_iter().map(|c| c.name).collect::<Vec<_>>();
        let new = missing(&cfg, &cfg.remotes[0], list);
        assert_eq!(names(&cfg), ["Cabin – Gate", "Cabin – Shed"], "not one that is off there, or that it has from another GAZE");
        assert_eq!((new[0].url.as_str(), new[0].live_url.as_str()), ("gazes://gaze:a%2Fb@cabin:8443/gate?q=main", "gazes://gaze:a%2Fb@cabin:8443/gate?q=sub"));
        assert!(new[0].record_mode == crate::config::RecordMode::Off && new[0].remote.is_some() && new[1].live_url.is_empty());
        cfg.cameras.extend(new);
        assert!(names(&cfg).is_empty(), "once each");
        assert_eq!(from_where(&cfg, &cfg.cameras[1]).map(|(s, c)| (s.id.as_str(), c)), Some(("s1", "gate".to_string())));
        assert!(from_where(&cfg, &cfg.cameras[0]).is_none());
        // Recorded here too: still the same one.
        cfg.cameras[1].remote = None;
        assert!(names(&cfg).is_empty());
        cfg.cameras.truncate(1);
        cfg.remotes[0].hidden = vec!["gate".into()];
        assert_eq!(names(&cfg), ["Cabin – Shed"]);
        cfg.remotes[0].cameras = vec!["gate".into()];
        assert!(names(&cfg).is_empty(), "a choice made before 1.0.58 counts");
    }

    #[test]
    fn its_cameras_follow_its_address_and_name() {
        let mut cfg = home();
        let list = [serde_json::json!({"id": "gate", "name": "Gate", "has_sub": true})];
        cfg.cameras.extend(missing(&cfg, &cfg.remotes[0], &list));
        let was = cfg.remotes[0].clone();
        let now = RemoteServer { name: "Lake".into(), url: "http://10.1.1.1:8080".into(), token: "new".into(), ..was.clone() };
        cfg.remotes[0] = now.clone();
        follow(&mut cfg, &was, &now);
        let c = &cfg.cameras[1];
        assert_eq!(
            (c.name.as_str(), c.url.as_str(), c.live_url.as_str()),
            ("Lake – Gate", "gaze://gaze:new@10.1.1.1:8080/gate?q=main", "gaze://gaze:new@10.1.1.1:8080/gate?q=sub")
        );
        assert_eq!(find(&cfg, &c.id).map(|i| i.remote_id).as_deref(), Some("gate"));
        assert_eq!(cfg.cameras[0].url, "rtsp://10.0.0.5/main");
        assert!(missing(&cfg, &now, &list).is_empty());
    }

    #[test]
    fn localizes() {
        let imp = Imported { id: "shop-door".into(), name: "Shop door".into(), server: Default::default(), remote_id: "door".into() };
        let mut v = serde_json::json!([{"camera": "door", "camera_name": "Door", "name": "x.mp4",
            "play": {"url": "media/door/rec/x.mp4"}, "event": {"camera": "door", "thumb": "e.jpg"}}]);
        localize(&mut v, &imp);
        assert_eq!(v[0]["camera"], "shop-door");
        assert_eq!(v[0]["camera_name"], "Shop door");
        assert_eq!(v[0]["name"], "x.mp4");
        assert_eq!(v[0]["play"]["url"], "media/shop-door/rec/x.mp4");
        assert_eq!(v[0]["event"]["camera"], "shop-door");
        let t = localize_text("#EXT-X-MAP:URI=\"../../../../media/door/rec/a.mp4\"", &imp);
        assert!(t.contains("media/shop-door/rec/a.mp4"));
    }
}
