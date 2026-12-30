//! Minimal ONVIF client for pan / tilt / zoom.
//!
//! ONVIF is the standard control protocol nearly all IP cameras support
//! (Hikvision, Dahua, Reolink, Tapo, Amcrest, Uniview, Axis, …). We use:
//! GetCapabilities (find the Media and PTZ services), GetProfiles (the
//! profile token), ContinuousMove / Stop, and presets.
//! Authentication is WS-Security UsernameToken with a password digest; a
//! camera whose clock is wrong, or that wants HTTP Digest instead, is signed
//! in to the way it takes (see `soap`).

use crate::config::{CameraConfig, PtzConfig};
use crate::rtsp::{Auth, Refused};
use crate::sync::MutexExt;
use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use serde::Serialize;
use sha1::{Digest, Sha1};
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tracing::{debug, info};

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Preset {
    pub token: String,
    pub name: String,
}

/// Where to reach the camera and how to log in.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub pass: String,
    /// The camera's stream: which lens, or which of a recorder's channels, it shows.
    pub stream: String,
}

impl Target {
    /// From the PTZ settings, filling blanks from the camera's stream URL.
    pub fn from(cam: &CameraConfig, ptz: &PtzConfig) -> Result<Self> {
        let url = crate::address::parts(&cam.url);
        let host = if ptz.host.trim().is_empty() { url.map_or("", |p| p.host) } else { ptz.host.trim() };
        if host.is_empty() {
            bail!("enter the camera's address for PTZ");
        }
        let (user, pass) = url.map(|p| p.login()).unwrap_or_default();
        let user = if ptz.username.is_empty() { user } else { ptz.username.clone() };
        let pass = if ptz.password.is_empty() { pass } else { ptz.password.clone() };
        Ok(Self { host: host.to_string(), port: ptz.port, user, pass, stream: cam.url.clone() })
    }

    pub(crate) fn device_url(&self) -> String {
        self.url("/onvif/device_service")
    }

    fn url(&self, path: &str) -> String {
        if self.host.contains(':') { format!("http://[{}]:{}{path}", self.host, self.port) } else { format!("http://{}:{}{path}", self.host, self.port) }
    }

    /// The address of one of the camera's services. (Cameras sometimes report an internal address: its path counts,
    /// at the address GAZE reaches the camera on.)
    pub(crate) fn service(&self, reported: &str) -> String {
        match reported.split_once("://").and_then(|(_, r)| r.find('/').map(|i| &r[i..])) {
            Some(path) => self.url(path),
            None => reported.to_string(),
        }
    }
}

pub(crate) fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;")
}

/// "a&amp;b" → "a&b".
pub(crate) fn xml_unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&#38;", "&").replace("&amp;", "&")
}

/// Base64(SHA1(nonce + created + password)).
pub(crate) fn password_digest(nonce: &[u8], created: &str, pass: &str) -> String {
    let mut h = Sha1::new();
    h.update(nonce);
    h.update(created.as_bytes());
    h.update(pass.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(h.finalize())
}

/// The login in a message (WS-Security).
fn security(user: &str, pass: &str, nonce: &[u8], created: &str) -> String {
    format!(
        r#"<Security s:mustUnderstand="1" xmlns="http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-wssecurity-secext-1.0.xsd"><UsernameToken><Username>{}</Username><Password Type="http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-username-token-profile-1.0#PasswordDigest">{}</Password><Nonce EncodingType="http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-soap-message-security-1.0#Base64Binary">{}</Nonce><Created xmlns="http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-wssecurity-utility-1.0.xsd">{}</Created></UsernameToken></Security>"#,
        xml_escape(user),
        password_digest(nonce, created, pass),
        base64::engine::general_purpose::STANDARD.encode(nonce),
        created
    )
}

/// Text of the first element whose local name is `name` (any namespace prefix).
pub fn tag_text(xml: &str, name: &str) -> Option<String> {
    let mut pos = 0;
    while let Some(i) = xml[pos..].find('<') {
        let start = pos + i + 1;
        let end = xml[start..].find('>')? + start;
        let tag = &xml[start..end];
        let tname = tag.split_whitespace().next().unwrap_or("");
        let local = tname.rsplit(':').next().unwrap_or(tname);
        if local == name && !tag.starts_with('/') && !tag.ends_with('/') {
            let close = xml[end + 1..].find("</")? + end + 1;
            return Some(xml[end + 1..close].trim().to_string());
        }
        pos = end + 1;
    }
    None
}

/// Value of attribute `attr` on every element with local name `name`.
pub fn attr_values(xml: &str, name: &str, attr: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some(i) = xml[pos..].find('<') {
        let start = pos + i + 1;
        let Some(e) = xml[start..].find('>') else {
            break;
        };
        let end = e + start;
        let tag = &xml[start..end];
        let tname = tag.split_whitespace().next().unwrap_or("");
        let local = tname.rsplit(':').next().unwrap_or(tname);
        if local == name {
            let key = format!("{attr}=\"");
            if let Some(a) = tag.find(&key) {
                let v = &tag[a + key.len()..];
                if let Some(q) = v.find('"') {
                    out.push(v[..q].to_string());
                }
            }
        }
        pos = end + 1;
    }
    out
}

/// The `XAddr` inside the capability block `section` (e.g. "PTZ", "Media").
pub fn capability_xaddr(xml: &str, section: &str) -> Option<String> {
    let mut pos = 0;
    while let Some(i) = xml[pos..].find('<') {
        let start = pos + i + 1;
        let end = xml[start..].find('>')? + start;
        let tag = &xml[start..end];
        let tname = tag.split_whitespace().next().unwrap_or("");
        let local = tname.rsplit(':').next().unwrap_or(tname);
        if local == section && !tag.starts_with('/') && !tag.ends_with('/') {
            return tag_text(&xml[end + 1..], "XAddr");
        }
        pos = end + 1;
    }
    None
}

/// How a camera takes the login: most take one in the message, with this computer's time.
#[derive(Debug, Clone, Default)]
struct Way {
    /// The camera's clock minus this computer's, in seconds: such a login only counts near the camera's own time.
    clock: i64,
    /// HTTP Digest instead.
    http: Option<Auth>,
    /// This user name and password were refused every way, then.
    refused: Option<(String, String, Instant)>,
}

impl Way {
    /// A login refused every way is tried only one way for a while (a camera locks the account after a few wrong ones).
    fn given_up(&self, t: &Target) -> bool {
        self.refused.as_ref().is_some_and(|(u, p, at)| *u == t.user && *p == t.pass && at.elapsed() < Duration::from_secs(60))
    }
}

/// What was learnt about cameras that don't take the usual way, by host and port.
static WAYS: Mutex<BTreeMap<(String, u16), Way>> = Mutex::new(BTreeMap::new());

/// The camera's clock was just set to this computer's: a login needs no other time any more.
pub(crate) fn clock_was_set(t: &Target) {
    if let Some(way) = WAYS.locked().get_mut(&(t.host.clone(), t.port)) {
        way.clock = 0;
    }
}

/// A message for a camera.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Message<'a> {
    pub action: &'a str,
    pub body: &'a str,
    /// More for its header, and the namespaces that and the body use.
    pub head: &'a str,
    pub ns: &'a str,
}

enum Answer {
    Fine(String),
    /// The camera's words, and the HTTP Digest it asks for.
    Refused(String, Option<Auth>),
    Failed(String),
}

/// Send a message once. `login`: signed in this way, or without a login. (Whatever a camera doesn't do as it should is
/// in the log's details, in its own words: most callers go on without it.)
async fn ask(client: &reqwest::Client, t: &Target, url: &str, m: &Message<'_>, login: Option<&mut Way>) -> Result<Answer> {
    let how = match &login {
        Some(way) if !t.user.is_empty() => {
            if way.http.is_some() {
                "signed in with HTTP Digest"
            } else {
                "signed in"
            }
        }
        _ => "without a login",
    };
    let what = format!("{}:{}: ONVIF {} ({how})", t.host, t.port, m.action.rsplit('/').next().unwrap_or_default());
    let mut head = m.head.to_string();
    let mut request = client.post(url).header("Content-Type", format!("application/soap+xml; charset=utf-8; action=\"{}\"", m.action));
    if let Some(way) = login.filter(|_| !t.user.is_empty()) {
        if let Some(auth) = &mut way.http {
            let path = crate::address::parts(url).map_or("/", |p| p.path);
            request = request.header("Authorization", auth.header(&t.user, &t.pass, "POST", path).unwrap_or_default());
        } else {
            let mut nonce = [0u8; 16];
            rand_core::RngCore::fill_bytes(&mut rand_core::OsRng, &mut nonce);
            let created = (crate::clock::Utc::now() + crate::clock::Duration::seconds(way.clock)).format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string();
            head += &security(&t.user, &t.pass, &nonce, &created);
        }
    }
    let head = if head.is_empty() { head } else { format!("<s:Header>{head}</s:Header>") };
    let env = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope" xmlns:tt="http://www.onvif.org/ver10/schema"{}>{head}<s:Body>{}</s:Body></s:Envelope>"#,
        m.ns, m.body
    );
    let sent = request.body(env).send().await.with_context(|| format!("cannot reach the camera's ONVIF service at {url}"));
    let resp = sent.inspect_err(|e| debug!("{what}: {e:#}"))?;
    let status = resp.status();
    let digest = Auth::asked(resp.headers().get_all("www-authenticate").iter().filter_map(|v| v.to_str().ok()));
    // (Some close the connection too early, and have done it all the same.)
    let text = resp.text().await.inspect_err(|e| debug!("{what}: {status}, but the answer broke off: {e}")).unwrap_or_default();
    // (Some answer "200 OK" with a fault inside.)
    if status.is_success() && !text.contains("Fault>") {
        return Ok(Answer::Fine(text));
    }
    let reason = tag_text(&text, "Text").or_else(|| tag_text(&text, "Reason")).filter(|r| !r.is_empty()).unwrap_or_else(|| status.to_string());
    debug!(detail = text, "{what}: {status}: {reason}");
    let low = text.to_lowercase();
    if status.as_u16() == 401 || ["notauthorized", "not authorized", "failedauthentication", "failed authentication", "unauthorized"].iter().any(|w| low.contains(w)) {
        return Ok(Answer::Refused(reason, Some(digest).filter(|d| matches!(d, Auth::Digest { .. }))));
    }
    Ok(Answer::Failed(reason))
}

/// The camera's clock, from its GetSystemDateAndTime answer.
pub(crate) fn camera_clock(xml: &str) -> Option<crate::clock::DateTime<crate::clock::Utc>> {
    clock_in(xml, "UTCDateTime")
}

/// The time in one part of such an answer: "UTCDateTime", or "LocalDateTime" (the time it shows, taken as UTC).
pub(crate) fn clock_in(xml: &str, part: &str) -> Option<crate::clock::DateTime<crate::clock::Utc>> {
    let (_, utc) = crate::onvif_device::elements(xml, part).into_iter().next()?;
    let n = |k: &str| tag_text(utc, k).and_then(|v| v.parse::<u32>().ok());
    Some(crate::clock::NaiveDate::from_ymd_opt(n("Year")? as i32, n("Month")?, n("Day")?)?.and_hms_opt(n("Hour")?, n("Minute")?, n("Second")?)?.and_utc())
}

const GET_TIME: Message = Message {
    action: "http://www.onvif.org/ver10/device/wsdl/GetSystemDateAndTime",
    body: r#"<GetSystemDateAndTime xmlns="http://www.onvif.org/ver10/device/wsdl"/>"#,
    head: "",
    ns: "",
};

/// Send a message to a camera, signed in the way it takes.
///
/// A login in the message only counts near the camera's own time, and many
/// cameras have the wrong one; some want HTTP Digest instead. So when the
/// login is refused, these are tried too, and what worked is remembered.
pub(crate) async fn soap(client: &reqwest::Client, t: &Target, url: &str, m: Message<'_>) -> Result<String> {
    let key = (t.host.clone(), t.port);
    let mut way = WAYS.locked().get(&key).cloned().unwrap_or_default();
    let mut answer = ask(client, t, url, &m, Some(&mut way)).await?;
    // (The ticket of an earlier HTTP Digest ran out: here is a new one.)
    if way.http.is_some()
        && let Answer::Refused(_, Some(new)) = &answer
    {
        way.http = Some(new.clone());
        answer = ask(client, t, url, &m, Some(&mut way)).await?;
    }
    if let Answer::Refused(_, digest) = &answer
        && !t.user.is_empty()
        && !way.given_up(t)
    {
        match other_ways(client, t, url, &m, &way, digest.clone()).await {
            Some((text, new)) => {
                match new.clock {
                    0 if new.http.is_none() => info!("{}:{}: the camera's clock is right again", t.host, t.port),
                    0 => info!("{}:{}: ONVIF takes the login with HTTP Digest", t.host, t.port),
                    s => info!(
                        "{}:{}: the camera's clock is {} s {}: ONVIF takes the login with the camera's own time",
                        t.host,
                        t.port,
                        s.abs(),
                        if s < 0 { "slow" } else { "fast" }
                    ),
                }
                (answer, way) = (Answer::Fine(text), new);
            }
            None => way.refused = Some((t.user.clone(), t.pass.clone(), Instant::now())),
        }
    }
    if way.http.is_some() || way.clock != 0 || way.refused.is_some() {
        WAYS.locked().insert(key, way);
    } else {
        // (What was learnt no longer holds: its clock was put right.)
        WAYS.locked().remove(&key);
    }
    match answer {
        Answer::Fine(text) => Ok(text),
        Answer::Refused(why, _) => {
            let hint = if t.user.is_empty() { String::new() } else { format!("({why}). Some cameras need ONVIF switched on first, or have a separate ONVIF user") };
            Err(Refused { missing: t.user.is_empty(), hint }.into())
        }
        Answer::Failed(why) => bail!("camera replied: {why}"),
    }
}

/// The login was refused `way`: sign in the other ways (at most two more times).
async fn other_ways(client: &reqwest::Client, t: &Target, url: &str, m: &Message<'_>, way: &Way, digest: Option<Auth>) -> Option<(String, Way)> {
    let signed = async |mut new: Way| match ask(client, t, url, m, Some(&mut new)).await {
        Ok(Answer::Fine(text)) => Some((text, new)),
        _ => None,
    };
    let mut http = way.http.is_some();
    if !http && digest.is_some() {
        http = true;
        if let Some(done) = signed(Way { http: digest, ..Default::default() }).await {
            return Some(done);
        }
    }
    // (Every camera tells the time without a login.)
    if let Ok(Answer::Fine(x)) = ask(client, t, &t.device_url(), &GET_TIME, None).await
        && let Some(clock) = camera_clock(&x).map(|c| c.timestamp() - crate::clock::Utc::now().timestamp())
        && (way.http.is_some() || (clock - way.clock).abs() > 2)
        && let Some(done) = signed(Way { clock, ..Default::default() }).await
    {
        return Some(done);
    }
    // Asked without a login, a camera that wants HTTP Digest says so.
    if !http && let Ok(Answer::Refused(_, digest @ Some(_))) = ask(client, t, url, m, None).await {
        return signed(Way { http: digest, ..Default::default() }).await;
    }
    None
}

/// An answer that GAZE can make nothing of goes in the log's details: it may be from a camera nobody has tried yet.
pub(crate) fn unusual(t: &Target, what: &str, answer: &str) {
    debug!(detail = answer, "{}:{}: ONVIF: {what}", t.host, t.port);
}

#[derive(Default, Clone)]
struct Discovered {
    target: Option<Target>,
    ptz: String,
    profile: String,
}

pub struct Onvif {
    client: reqwest::Client,
    cache: Mutex<Discovered>,
}

impl Default for Onvif {
    fn default() -> Self {
        Self { client: reqwest::Client::builder().timeout(Duration::from_secs(8)).build().unwrap_or_default(), cache: Mutex::new(Discovered::default()) }
    }
}

impl Onvif {
    pub(crate) async fn call(&self, t: &Target, url: &str, action: &str, body: &str) -> Result<String> {
        soap(&self.client, t, url, Message { action, body, ..Default::default() }).await
    }

    /// Does an ONVIF service answer at this address? (Asked without a login.)
    pub async fn answers(&self, t: &Target) -> bool {
        matches!(ask(&self.client, t, &t.device_url(), &GET_TIME, None).await, Ok(Answer::Fine(x)) if x.contains("Envelope"))
    }

    /// Find the services and a PTZ-capable profile (cached).
    async fn discover(&self, t: &Target) -> Result<Discovered> {
        {
            let c = self.cache.locked();
            if c.target.as_ref() == Some(t) && !c.profile.is_empty() {
                return Ok(c.clone());
            }
        }
        let caps = self
            .call(
                t,
                &t.device_url(),
                "http://www.onvif.org/ver10/device/wsdl/GetCapabilities",
                r#"<GetCapabilities xmlns="http://www.onvif.org/ver10/device/wsdl"><Category>All</Category></GetCapabilities>"#,
            )
            .await?;
        let media = capability_xaddr(&caps, "Media").map_or_else(|| t.device_url(), |u| t.service(&u));
        let ptz = capability_xaddr(&caps, "PTZ").ok_or_else(|| {
            unusual(t, "there is no pan / tilt / zoom among its services", &caps);
            anyhow!("this camera does not report PTZ support over ONVIF")
        })?;
        let ptz = t.service(&ptz);
        let d = Discovered { target: Some(t.clone()), ptz, profile: self.moving_profile(t, &media).await? };
        *self.cache.locked() = d.clone();
        Ok(d)
    }

    /// Start moving: pan, tilt, zoom are speeds from -1 to 1.
    pub async fn move_continuous(&self, t: &Target, pan: f32, tilt: f32, zoom: f32) -> Result<()> {
        let d = self.discover(t).await?;
        let body = format!(
            r#"<ContinuousMove xmlns="http://www.onvif.org/ver20/ptz/wsdl"><ProfileToken>{}</ProfileToken><Velocity><tt:PanTilt x="{:.2}" y="{:.2}"/><tt:Zoom x="{:.2}"/></Velocity></ContinuousMove>"#,
            xml_escape(&d.profile),
            pan.clamp(-1.0, 1.0),
            tilt.clamp(-1.0, 1.0),
            zoom.clamp(-1.0, 1.0)
        );
        self.call(t, &d.ptz, "http://www.onvif.org/ver20/ptz/wsdl/ContinuousMove", &body).await?;
        Ok(())
    }

    pub async fn stop(&self, t: &Target) -> Result<()> {
        let d = self.discover(t).await?;
        let body =
            format!(r#"<Stop xmlns="http://www.onvif.org/ver20/ptz/wsdl"><ProfileToken>{}</ProfileToken><PanTilt>true</PanTilt><Zoom>true</Zoom></Stop>"#, xml_escape(&d.profile));
        self.call(t, &d.ptz, "http://www.onvif.org/ver20/ptz/wsdl/Stop", &body).await?;
        Ok(())
    }

    pub async fn presets(&self, t: &Target) -> Result<Vec<Preset>> {
        let d = self.discover(t).await?;
        let body = format!(r#"<GetPresets xmlns="http://www.onvif.org/ver20/ptz/wsdl"><ProfileToken>{}</ProfileToken></GetPresets>"#, xml_escape(&d.profile));
        let xml = self.call(t, &d.ptz, "http://www.onvif.org/ver20/ptz/wsdl/GetPresets", &body).await?;
        Ok(parse_presets(&xml))
    }

    pub async fn goto_preset(&self, t: &Target, token: &str) -> Result<()> {
        let d = self.discover(t).await?;
        let body = format!(
            r#"<GotoPreset xmlns="http://www.onvif.org/ver20/ptz/wsdl"><ProfileToken>{}</ProfileToken><PresetToken>{}</PresetToken></GotoPreset>"#,
            xml_escape(&d.profile),
            xml_escape(token)
        );
        self.call(t, &d.ptz, "http://www.onvif.org/ver20/ptz/wsdl/GotoPreset", &body).await?;
        Ok(())
    }

    /// Is the camera still moving (Some(true)), at rest (Some(false)), or
    /// doesn't it say (None)?
    pub async fn moving(&self, t: &Target) -> Option<bool> {
        let d = self.discover(t).await.ok()?;
        let body = format!(r#"<GetStatus xmlns="http://www.onvif.org/ver20/ptz/wsdl"><ProfileToken>{}</ProfileToken></GetStatus>"#, xml_escape(&d.profile));
        let xml = self.call(t, &d.ptz, "http://www.onvif.org/ver20/ptz/wsdl/GetStatus", &body).await.ok()?;
        let i = xml.find("MoveStatus")?;
        let rest = &xml[i..];
        let pt = rest.find("PanTilt>").map(|j| &rest[j + 8..])?;
        let v = pt[..pt.find('<').unwrap_or(pt.len())].trim().to_ascii_uppercase();
        match v.as_str() {
            "MOVING" => Some(true),
            "IDLE" => Some(false),
            _ => None,
        }
    }

    /// Back to the camera's home position.
    pub async fn home(&self, t: &Target) -> Result<()> {
        let d = self.discover(t).await?;
        let body = format!(r#"<GotoHomePosition xmlns="http://www.onvif.org/ver20/ptz/wsdl"><ProfileToken>{}</ProfileToken></GotoHomePosition>"#, xml_escape(&d.profile));
        self.call(t, &d.ptz, "http://www.onvif.org/ver20/ptz/wsdl/GotoHomePosition", &body).await?;
        Ok(())
    }

    /// Delete a preset.
    pub async fn remove_preset(&self, t: &Target, token: &str) -> Result<()> {
        let d = self.discover(t).await?;
        let body = format!(
            r#"<RemovePreset xmlns="http://www.onvif.org/ver20/ptz/wsdl"><ProfileToken>{}</ProfileToken><PresetToken>{}</PresetToken></RemovePreset>"#,
            xml_escape(&d.profile),
            xml_escape(token)
        );
        self.call(t, &d.ptz, "http://www.onvif.org/ver20/ptz/wsdl/RemovePreset", &body).await?;
        Ok(())
    }

    /// Save the current position as a preset.
    pub async fn set_preset(&self, t: &Target, name: &str) -> Result<()> {
        let d = self.discover(t).await?;
        let body = format!(
            r#"<SetPreset xmlns="http://www.onvif.org/ver20/ptz/wsdl"><ProfileToken>{}</ProfileToken><PresetName>{}</PresetName></SetPreset>"#,
            xml_escape(&d.profile),
            xml_escape(name)
        );
        self.call(t, &d.ptz, "http://www.onvif.org/ver20/ptz/wsdl/SetPreset", &body).await?;
        Ok(())
    }
}

/// The profile to move a camera with: the first one with pan / tilt / zoom, or else the first.
pub(crate) fn ptz_profile(xml: &str) -> Option<String> {
    let all = crate::onvif_device::elements(xml, "Profiles");
    let with = all.iter().find(|(_, p)| !crate::onvif_device::elements(p, "PTZConfiguration").is_empty());
    crate::onvif_device::attr(with.or(all.first())?.0, "token")
}

/// Presets from a GetPresetsResponse.
pub fn parse_presets(xml: &str) -> Vec<Preset> {
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(i) = rest.find("Preset ").or_else(|| rest.find("Preset\t")) {
        // Find the start of this element (the '<' before "...:Preset").
        let lt = rest[..i].rfind('<').unwrap_or(0);
        let tag_end = match rest[i..].find('>') {
            Some(e) => i + e,
            None => break,
        };
        let tag = &rest[lt..tag_end];
        let token = attr_values(&format!("{tag}>"), tag[1..].split_whitespace().next().unwrap_or("").rsplit(':').next().unwrap_or(""), "token").into_iter().next();
        let after = &rest[tag_end..];
        let close = after.find("Preset>").unwrap_or(after.len());
        let name = tag_text(&after[..close], "Name").unwrap_or_default();
        if let Some(token) = token {
            let (token, name) = (xml_unescape(&token), xml_unescape(&name));
            let name = if name.is_empty() { format!("Preset {token}") } else { name };
            out.push(Preset { token, name });
        }
        rest = &rest[tag_end..];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digest_matches_onvif_example() {
        // Same computation as the WS-Security spec: SHA1(nonce + created + password).
        let nonce = b"0123456789abcdef";
        let h = security("admin", "secret", nonce, "2026-01-01T00:00:00.000Z");
        let mut s = Sha1::new();
        s.update(nonce);
        s.update(b"2026-01-01T00:00:00.000Z");
        s.update(b"secret");
        let want = base64::engine::general_purpose::STANDARD.encode(s.finalize());
        assert!(h.contains(&format!("PasswordDigest\">{want}</Password>")));
        assert!(h.contains("<Username>admin</Username>"));
    }

    #[test]
    fn parses_replies() {
        let caps = r#"<s:Envelope><s:Body><tds:GetCapabilitiesResponse><tds:Capabilities>
            <tt:Device><tt:XAddr>http://10.0.0.5/onvif/device_service</tt:XAddr></tt:Device>
            <tt:Media><tt:XAddr>http://10.0.0.5/onvif/Media</tt:XAddr></tt:Media>
            <tt:PTZ><tt:XAddr>http://10.0.0.5/onvif/PTZ</tt:XAddr></tt:PTZ></tds:Capabilities></tds:GetCapabilitiesResponse></s:Body></s:Envelope>"#;
        assert_eq!(capability_xaddr(caps, "PTZ").as_deref(), Some("http://10.0.0.5/onvif/PTZ"));
        assert_eq!(capability_xaddr(caps, "Media").as_deref(), Some("http://10.0.0.5/onvif/Media"));
        let profiles = r#"<trt:GetProfilesResponse><trt:Profiles fixed="true" token="Profile_1"><tt:Name>main</tt:Name></trt:Profiles><trt:Profiles token="Profile_2"/></trt:GetProfilesResponse>"#;
        assert_eq!(attr_values(profiles, "Profiles", "token"), ["Profile_1", "Profile_2"]);
        assert_eq!(ptz_profile(profiles).as_deref(), Some("Profile_1"));
        let profiles = r#"<trt:Profiles token="a"><tt:Name>x</tt:Name></trt:Profiles><trt:Profiles token="b"><tt:PTZConfiguration token="p"><tt:Name>y</tt:Name></tt:PTZConfiguration></trt:Profiles>"#;
        assert_eq!(ptz_profile(profiles).as_deref(), Some("b"), "the one that can move");
        let presets = r#"<tptz:GetPresetsResponse><tptz:Preset token="1"><tt:Name>Gate</tt:Name><tt:PTZPosition/></tptz:Preset><tptz:Preset token="2"><tt:Name>Drive &amp; path</tt:Name></tptz:Preset></tptz:GetPresetsResponse>"#;
        assert_eq!(parse_presets(presets), vec![Preset { token: "1".into(), name: "Gate".into() }, Preset { token: "2".into(), name: "Drive & path".into() }]);
        let fault = r#"<s:Fault><s:Reason><s:Text xml:lang="en">Sender not Authorized</s:Text></s:Reason></s:Fault>"#;
        assert_eq!(tag_text(fault, "Text").as_deref(), Some("Sender not Authorized"));
    }

    #[test]
    fn target_from_stream_url() {
        let cam = CameraConfig { url: "rtsp://admin:p%40ss@192.168.1.64:554/Streaming/Channels/101".into(), ..Default::default() };
        let t = Target::from(&cam, &PtzConfig::default()).unwrap();
        assert_eq!(t, Target { host: "192.168.1.64".into(), port: 80, user: "admin".into(), pass: "p@ss".into(), stream: cam.url.clone() });
        let t = Target::from(&cam, &PtzConfig { host: "10.0.0.9".into(), port: 2020, username: "u".into(), password: "p".into(), ..Default::default() }).unwrap();
        assert_eq!((t.host.as_str(), t.port, t.user.as_str()), ("10.0.0.9", 2020, "u"));
        // The camera's own idea of its address doesn't count, only the path.
        assert_eq!(t.service("http://192.168.0.2/onvif/PTZ"), "http://10.0.0.9:2020/onvif/PTZ");
    }
}
