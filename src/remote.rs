//! Other GAZE servers (Settings → System): their cameras on this Live page,
//! e.g. home and a holiday house, or home and the shop. Each is reached at
//! its own address with an API token made on that server.

use crate::config::RemoteServer;
use crate::sync::{MutexExt, RwLockExt};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, RwLock};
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

/// One server's cameras (or why it can't be reached), kept a few seconds;
/// only those chosen to show here (all when none are chosen).
pub async fn cameras(r: &RemoteServer) -> serde_json::Value {
    let mut v = cameras_cached(r).await;
    if !r.cameras.is_empty()
        && let Some(a) = v["cameras"].as_array_mut()
    {
        a.retain(|c| c["id"].as_str().is_some_and(|id| r.cameras.iter().any(|x| x == id)));
    }
    v
}

/// Every camera it offers, asked now.
pub async fn cameras_fresh(r: &RemoteServer) -> serde_json::Value {
    CACHE.locked().remove(&format!("{}|{}", base(r), r.token));
    cameras_cached(r).await
}

static CACHE: LazyLock<Mutex<HashMap<String, (Instant, serde_json::Value)>>> = LazyLock::new(Default::default);

async fn cameras_cached(r: &RemoteServer) -> serde_json::Value {
    let key = format!("{}|{}", base(r), r.token);
    if let Some((t, v)) = CACHE.locked().get(&key)
        && t.elapsed() < Duration::from_secs(10)
    {
        return v.clone();
    }
    let res: anyhow::Result<serde_json::Value> = async {
        let resp = client(r, 8)?
            .get(format!("{}/api/status", base(r)))
            .bearer_auth(r.token.trim())
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("can't reach it ({})", no_way(&e)))?;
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
                    .filter(|c| c["enabled"].as_bool().unwrap_or(true))
                    .map(|c| serde_json::json!({"id": c["id"], "name": c["name"], "online": c["streams"]["main"]["state"] == "connected", "has_sub": c["streams"]["sub"].is_object()}))
                    .collect()
            })
            .unwrap_or_default();
        Ok(serde_json::json!({"ok": true, "server": s["name"], "cameras": cams}))
    }
    .await;
    let v = res.unwrap_or_else(|e| serde_json::json!({"ok": false, "error": format!("{e:#}"), "cameras": []}));
    CACHE.locked().insert(key, (Instant::now(), v.clone()));
    v
}

/// A live picture of one of its cameras.
pub async fn frame(r: &RemoteServer, camera: &str) -> anyhow::Result<bytes::Bytes> {
    if !crate::storage::valid_component(camera) {
        anyhow::bail!("bad camera id");
    }
    let resp = client(r, 10)?.get(format!("{}/live/{}/frame.jpg", base(r), camera)).bearer_auth(r.token.trim()).send().await?;
    if !resp.status().is_success() {
        anyhow::bail!("{}", refused(&resp));
    }
    Ok(resp.bytes().await?)
}

/// One of its cameras, moving (its picture stream).
pub async fn mjpeg(r: &RemoteServer, camera: &str) -> anyhow::Result<reqwest::Response> {
    if !crate::storage::valid_component(camera) {
        anyhow::bail!("bad camera id");
    }
    let c = builder(r).connect_timeout(Duration::from_secs(8)).build()?;
    let resp = c.get(format!("{}/live/{}/stream.mjpeg?fps=8", base(r), camera)).bearer_auth(r.token.trim()).send().await?;
    if !resp.status().is_success() {
        anyhow::bail!("{}", refused(&resp));
    }
    Ok(resp)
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
pub fn imported(cfg: &crate::config::Config) -> Vec<Imported> {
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

/// The server's address as saved with an imported camera.
pub fn address(r: &RemoteServer) -> String {
    base(r)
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
    let resp = tokio::time::timeout(Duration::from_secs(10), fetch(&imp.server, reqwest::Method::GET, path, None, None)).await??;
    if !resp.status().is_success() {
        anyhow::bail!("{}: {}", imp.server.name, refused(&resp));
    }
    let mut v: serde_json::Value = resp.json().await?;
    localize(&mut v, imp);
    Ok(v)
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
