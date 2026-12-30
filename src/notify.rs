//! Notifications (Settings → Notifications): to the phone through ntfy and
//! by email. Every channel that is set up and switched on gets every
//! notification; there is no other switch.
//!
//! 1. As soon as an alert recognizes one of the kinds chosen, its picture
//!    goes out: "Front Door: Person". An alert of another kind goes out only
//!    when it turns out to be one of the chosen known people or vehicles
//!    ("Front Door: Mum").
//! 2. When the alert is over and faces and plates have been looked for, a
//!    follow-up says who it was (the names of known people, and of known
//!    vehicles from their plates), and email gets the alert's HD video.
//!    Suspicious activity (lines crossed, lingering, items taken, people at
//!    night) is sent with high priority. The words are plain: "Person",
//!    "Vehicle", or the name; never the AI's description of the picture.
//!
//! At most one notification per camera per `gap_minutes` (a shorter gap at
//! night); the follow-up of an alert whose picture was sent always follows.

use crate::clock::{DateTime, Local, NaiveTime};
use crate::config::{Channel, NotifyConfig};
use crate::events::Event;
use crate::manager::{CameraRuntime, Manager};
use crate::sync::MutexExt;
use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tracing::{info, warn};

/// `notified` values.
const PICTURE_SENT: u8 = 1;
const DONE: u8 = 2;
/// Held back (waiting to see whether it's suspicious, or rate-limited).
const HELD: u8 = 4;

/// Header values must be ASCII: others are sent RFC 2047 encoded, which
/// ntfy decodes.
fn header(s: &str) -> String {
    let s = s.replace('\r', "");
    if s.is_ascii() {
        // ntfy turns a written "\n" into a new line.
        s.replace('\n', "\\n")
    } else {
        use base64::Engine;
        format!("=?UTF-8?B?{}?=", base64::engine::general_purpose::STANDARD.encode(s))
    }
}

pub struct Message<'a> {
    pub title: String,
    pub body: String,
    pub tags: &'a str,
    /// 1..5 (3 = normal).
    pub priority: u8,
    pub click: Option<String>,
    pub picture: Option<Vec<u8>>,
    /// ntfy action buttons ("http, Snooze 1 hour, https://…, method=POST; …").
    pub actions: Option<String>,
    /// A video to attach (email only): the alert in HD.
    pub clip: Option<Vec<u8>>,
}

// ---------- snoozing a camera's notifications ----------

static SNOOZE: std::sync::Mutex<Option<HashMap<String, DateTime<Local>>>> = std::sync::Mutex::new(None);

/// Until when this camera's notifications are snoozed.
pub fn snoozed_until(camera: &str) -> Option<DateTime<Local>> {
    let s = SNOOZE.locked();
    s.as_ref()?.get(camera).copied().filter(|t| *t > Local::now())
}

/// Snooze a camera's notifications for some minutes (0 = notify again now).
pub fn snooze(camera: &str, minutes: i64) {
    let mut s = SNOOZE.locked();
    let m = s.get_or_insert_with(HashMap::new);
    if minutes <= 0 {
        m.remove(camera);
    } else {
        m.insert(camera.to_string(), Local::now() + crate::clock::Duration::minutes(minutes));
    }
}

/// Minutes from now until tomorrow morning (07:00).
pub fn until_morning() -> i64 {
    let now = Local::now();
    let t = (now + crate::clock::Duration::days(1)).date_naive().and_hms_opt(7, 0, 0).unwrap();
    let t = t.and_local_timezone(Local).single().unwrap_or(now + crate::clock::Duration::hours(12));
    ((t - now).num_minutes()).max(1)
}

/// The key that signs snooze links in notifications (made once, kept in
/// GAZE's data folder): a tap on the phone works without signing in, and
/// nobody can make such a link for another camera or time.
fn key(data_dir: &std::path::Path) -> Vec<u8> {
    let p = data_dir.join("notify.key");
    if let Ok(k) = std::fs::read(&p)
        && k.len() >= 32
    {
        return k;
    }
    use rand_core::RngCore;
    let mut k = vec![0u8; 32];
    rand_core::OsRng.fill_bytes(&mut k);
    // Only the owner may read it (anyone with it could make snooze links).
    let _ = crate::sync::write_atomic(&p, &k);
    k
}

pub fn hmac(key: &[u8], msg: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut k = [0u8; 64];
    k[..key.len().min(64)].copy_from_slice(&key[..key.len().min(64)]);
    let (mut ipad, mut opad) = ([0x36u8; 64], [0x5cu8; 64]);
    for i in 0..64 {
        ipad[i] ^= k[i];
        opad[i] ^= k[i];
    }
    let inner = Sha256::new().chain_update(ipad).chain_update(msg.as_bytes()).finalize();
    let outer = Sha256::new().chain_update(opad).chain_update(inner).finalize();
    outer.iter().map(|b| format!("{b:02x}")).collect()
}

/// A signed link that snoozes `camera` for `minutes` (valid for 2 days).
pub fn snooze_link(data_dir: &std::path::Path, base: &str, camera: &str, minutes: i64) -> String {
    let exp = (Local::now() + crate::clock::Duration::days(2)).timestamp();
    let sig = hmac(&key(data_dir), &format!("{camera}|{minutes}|{exp}"));
    format!("{base}/api/snooze?c={}&m={minutes}&e={exp}&s={sig}", crate::library::enc(camera))
}

/// Check a snooze link's signature.
pub fn snooze_ok(data_dir: &std::path::Path, camera: &str, minutes: i64, exp: i64, sig: &str) -> bool {
    let want = hmac(&key(data_dir), &format!("{camera}|{minutes}|{exp}"));
    exp > Local::now().timestamp() && want.len() == sig.len() && want.bytes().zip(sig.bytes()).fold(0, |a, (x, y)| a | (x ^ y)) == 0
}

/// Send one notification: to the ntfy topic and/or by email. One channel
/// failing never stops the other; the error names whichever failed. The
/// email may wait for the collected one (`mail::collects`).
pub async fn send(cfg: &NotifyConfig, m: Message<'_>) -> Result<()> {
    send_to(cfg, m, true, true, None, Some(String::new())).await
}

/// The same, but the email goes at once even when emails are collected:
/// tests and the daily report. `alert`: the one it shows ("<camera>~<alert id>").
pub async fn send_now(cfg: &NotifyConfig, m: Message<'_>, alert: Option<String>) -> Result<()> {
    send_to(cfg, m, true, true, alert, None).await
}

/// Send to the phone and/or email only (learned states choose their channels).
pub async fn send_some(cfg: &NotifyConfig, m: Message<'_>, phone: bool, mail: bool) -> Result<()> {
    send_to(cfg, m, phone, mail, None, Some(String::new())).await
}

/// Phone notifications have a way out: ntfy, or Home Assistant's own app (mqtt.rs).
pub fn to_phone(cfg: &NotifyConfig) -> bool {
    cfg.phone() || crate::mqtt::tells()
}

/// Is any channel set up and switched on: the phone or email? Every channel that is gets every notification.
pub fn delivers(cfg: &NotifyConfig) -> bool {
    to_phone(cfg) || cfg.email.ready()
}

/// Send to some channels only (each still only if it is set up). Each
/// channel's success or failure goes in the log (Logs → Notifications
/// sent), linked to `alert` ("<camera>~<alert id>") when it is about one.
/// `wait`: None, the email goes at once; Some(key), it may wait for the
/// collected email (Settings → Notifications → Email → How often), taking
/// the place of one waiting with the same key (the same alert's first
/// message). The phone never waits.
async fn send_to(cfg: &NotifyConfig, m: Message<'_>, phone: bool, mail: bool, alert: Option<String>, wait: Option<String>) -> Result<()> {
    let ntfy = phone && cfg.phone();
    let email = mail && cfg.email.ready();
    let hass = phone && crate::mqtt::tells();
    if !ntfy && !email && !hass {
        if !delivers(cfg) {
            bail!("switch on phone notifications (with a topic) or email first");
        }
        return Ok(());
    }
    let mut errors = Vec::new();
    let a = alert.unwrap_or_default();
    if hass {
        crate::mqtt::tell(&m, &a);
        info!(target: "notify", alert = %a, "passed to Home Assistant (MQTT): {}", m.title);
    }
    if ntfy {
        match send_ntfy(cfg, &m).await {
            Ok(()) => info!(target: "notify", alert = %a, "sent to the phone (ntfy): {}", m.title),
            Err(e) => {
                warn!(target: "notify", alert = %a, "not sent to the phone (ntfy): {} — {e:#}", m.title);
                errors.push(format!("{e:#}"));
            }
        }
    }
    if email {
        let video = if m.clip.is_some() { ", with the video" } else { "" };
        let kept = match wait.as_deref().filter(|_| crate::mail::collects(&cfg.email, &m)) {
            Some(key) => match crate::mail::collect(&m, key) {
                Ok(()) => {
                    info!(target: "notify", alert = %a, "kept for the next collected email{video}: {}", m.title);
                    true
                }
                Err(e) => {
                    warn!(target: "notify", alert = %a, "could not keep it for the collected email, so it goes now: {e:#}");
                    false
                }
            },
            None => false,
        };
        if !kept {
            match crate::mail::send(&cfg.email, &m).await {
                Ok(()) => {
                    info!(target: "notify", alert = %a, "emailed to {}{video}: {}", cfg.email.to.trim(), m.title);
                    // A warning about an alert went at once: its first message needn't wait.
                    crate::mail::forget(wait.as_deref().unwrap_or_default());
                }
                Err(e) => {
                    warn!(target: "notify", alert = %a, "not emailed: {} — {e:#}", m.title);
                    errors.push(format!("email: {e:#}"));
                }
            }
        }
    }
    if errors.is_empty() { Ok(()) } else { bail!("{}", errors.join("; ")) }
}

/// A warning about GAZE itself (a camera offline, recording that stopped, a failing drive): always in the log, and to
/// the phone, by email and as a Windows notification, each where it is switched on, unless "Warn me when something's
/// wrong" is off. `camera`: the ID of the camera it is about ("" for none); `open`: the page a click opens.
pub async fn warn_about(mgr: &Manager, camera: &str, open: &str, m: Message<'_>) {
    let cfg = mgr.config();
    let n = &cfg.notify;
    let name = cfg.cameras.iter().find(|c| c.id == camera).map(|c| format!("[{}] ", c.name)).unwrap_or_default();
    let line = format!("{name}{}: {}", m.title, m.body.replace('\n', "; "));
    if m.priority >= 4 {
        warn!(target: "health", "{line}");
    } else {
        info!(target: "health", "{line}");
    }
    // (The cameras to be told about, in settings from before the table of kinds.)
    if !n.health || (!camera.is_empty() && !n.cameras.is_empty() && !n.cameras.iter().any(|c| c == camera)) {
        return;
    }
    if n.desktop {
        crate::desktop::tell(&mgr.data_dir, camera, &m.title, &m.body, open, None);
    }
    if delivers(n) {
        let title = m.title.clone();
        if let Err(e) = send(n, m).await {
            warn!(target: "health", "couldn't send \"{title}\": {e:#}");
        }
    }
}

/// Settings → Notifications → **Test** for one kind ("person", "sound",
/// "known", "unknown", "package", "state:<id>"): a sample of that
/// notification, marked as a test, to each channel it is ticked for (with
/// the newest alert picture of that kind, if any). Says where it went.
pub async fn test_kind(mgr: &Manager, n: &NotifyConfig, kind: &str) -> Result<String> {
    let cfg = mgr.config();
    let cams: Vec<_> = mgr.cameras();
    let ticked = |ch: Channel| cams.iter().find(|c| n.kinds_for(&c.cfg.id, ch).iter().any(|k| k == kind)).cloned();
    // (phone, email, windows), and the camera the sample is about.
    let (phone, email, windows, cam, title) = if let Some(id) = kind.strip_prefix("state:") {
        let st = mgr.states.all().into_iter().find(|s| s.id == id).context("that learned state is gone")?;
        let ch = n.states.get(id).cloned().unwrap_or_default();
        let cam = cams.iter().find(|c| c.cfg.id == st.camera).cloned();
        let now = mgr.states.current(id).label.or_else(|| st.labels.first().map(|l| l.name.clone())).unwrap_or_else(|| "changed".into());
        (ch.phone, ch.email, ch.windows, cam, format!("{} is now {now}", st.name))
    } else if kind == "package" {
        let p = &n.parcels;
        let cam = cams.iter().find(|c| c.cfg.detect.packages).or(cams.first()).cloned();
        (p.phone, p.email, p.windows, cam, "Parcel left".to_string())
    } else {
        let (ph, em, wi) = (ticked(Channel::Phone), ticked(Channel::Email), ticked(Channel::Windows));
        let cam = ph.clone().or(em.clone()).or(wi.clone());
        let title = match kind {
            "known" => chosen_names(&mgr.known, n).first().map(|k| format!("Recognised {k}")).unwrap_or_else(|| "Recognised someone you know".into()),
            "unknown" => "Unknown person".into(),
            "sound" => "Sound heard".into(),
            k => format!("{} detected", cap(k)),
        };
        (ph.is_some(), em.is_some(), wi.is_some(), cam, title)
    };
    if !phone && !email && !windows {
        bail!("nothing is ticked for this yet: tick 📱, ✉ or 🖥 for it first");
    }
    let cam_name = cam.as_ref().map(|c| c.cfg.name.clone()).unwrap_or_else(|| cfg.server.name.clone());
    // The newest alert picture of this kind (any picture if none).
    let want = match kind {
        "known" | "unknown" => "person",
        k => k,
    };
    let pic_of = |only: bool| {
        cams.iter()
            .flat_map(|c| c.events.all().into_iter().filter(|e| e.thumb.is_some() && (!only || e.labels.iter().any(|l| l.label == want))).map(move |e| (c.clone(), e)))
            .max_by_key(|(_, e)| e.start)
            .and_then(|(c, e)| std::fs::read(c.events.dir().join(e.thumb.as_ref()?)).ok())
    };
    let picture = pic_of(true).or_else(|| pic_of(false));
    let title = format!("{cam_name}: {title} (test)");
    let mut sent = Vec::new();
    let mut errors = Vec::new();
    if phone || email {
        let msg = Message {
            title: title.clone(),
            body: "A test of this notification: real ones look like this.".into(),
            tags: if kind == "package" { "package" } else { "white_check_mark" },
            priority: 3,
            click: (!n.link.trim().is_empty()).then(|| n.link.trim().to_string()),
            picture: picture.clone(),
            actions: None,
            clip: None,
        };
        match send_to(n, msg, phone, email, None, None).await {
            Ok(()) => {
                if phone && n.phone() {
                    sent.push("phone");
                }
                if phone && crate::mqtt::tells() {
                    sent.push("Home Assistant");
                }
                if email && n.email.ready() {
                    sent.push("email");
                }
            }
            Err(e) => errors.push(format!("{e:#}")),
        }
    }
    if windows {
        if n.desktop {
            crate::desktop::tell(
                &mgr.data_dir,
                &cam.as_ref().map(|c| c.cfg.id.clone()).unwrap_or_default(),
                &cam_name,
                &format!("{} at {}", title.split_once(": ").map(|x| x.1).unwrap_or(&title), clock(Local::now())),
                "#settings/notify",
                picture.as_deref(),
            );
            sent.push("Windows");
        } else {
            errors.push("Windows notifications are switched off below".into());
        }
    }
    if !errors.is_empty() && sent.is_empty() {
        bail!("{}", errors.join("; "));
    }
    let mut msg = if sent.is_empty() { "Nothing sent: switch the ticked channels on below first".to_string() } else { format!("Sent to {}", sent.join(", ")) };
    if !errors.is_empty() {
        msg += &format!(" — but: {}", errors.join("; "));
    }
    Ok(msg)
}

/// Every phone notification says it's from GAZE (as every email subject does).
/// When something happened, as notifications say it: "14:02", with the day when it wasn't today ("12 Dec 14:02").
pub fn clock(t: DateTime<Local>) -> String {
    if t.date_naive() == Local::now().date_naive() { t.format("%H:%M").to_string() } else { t.format("%-d %b %H:%M").to_string() }
}

pub(crate) fn phone_title(t: &str) -> String {
    if t.starts_with("GAZE") { t.to_string() } else { format!("GAZE: {t}") }
}

/// The ntfy phone app downloads a picture by itself only up to 1 MB (its
/// default "Auto download attachments" setting); bigger ones wait for a tap
/// ("not downloaded"). HD snapshots are often bigger, so shrink until it fits.
const PHONE_PICTURE_MAX: usize = 900 * 1024;

fn phone_picture(p: &[u8]) -> Vec<u8> {
    if p.len() <= PHONE_PICTURE_MAX {
        return p.to_vec();
    }
    for (w, q) in [(1920, 80), (1280, 75), (960, 70), (640, 65)] {
        if let Ok(s) = crate::imgutil::shrink_jpeg(p, w, q)
            && s.len() <= PHONE_PICTURE_MAX
        {
            return s;
        }
    }
    p.to_vec()
}

async fn send_ntfy(cfg: &NotifyConfig, m: &Message<'_>) -> Result<()> {
    let url = format!("{}/{}", cfg.server.trim().trim_end_matches('/'), cfg.topic.trim());
    let client = reqwest::Client::builder().timeout(Duration::from_secs(30)).build()?;
    let mut req = client.put(&url).header("Title", header(&phone_title(&m.title))).header("Tags", m.tags).header("Priority", m.priority.to_string());
    if let Some(c) = &m.click {
        req = req.header("Click", header(c));
    }
    if let Some(a) = &m.actions {
        req = req.header("Actions", header(a));
    }
    if !cfg.token.trim().is_empty() {
        req = req.header("Authorization", format!("Bearer {}", cfg.token.trim()));
    }
    req = match &m.picture {
        // With a picture the text goes in a header; the picture is the body.
        Some(p) => req.header("Message", header(&m.body)).header("Filename", "alert.jpg").body(phone_picture(p)),
        None => req.body(m.body.clone()),
    };
    let resp = req.send().await.with_context(|| format!("cannot reach {}", cfg.server))?;
    if !resp.status().is_success() {
        let status = resp.status();
        let v: Value = resp.json().await.unwrap_or(Value::Null);
        let said = v["error"].as_str().unwrap_or("request refused");
        // Say what to do: these two are the usual ones and ntfy's words don't explain them.
        let what = match (status.as_u16(), cfg.token.trim().is_empty()) {
            (401, false) => {
                " — the server doesn't accept the access token. With the public ntfy.sh server no token is needed: Settings → Notifications → Access token → Remove. Otherwise make a new token on that server"
            }
            (401, true) => " — this server needs a login: add an access token from that server in Settings → Notifications",
            (403, _) => " — this topic is reserved by another ntfy account: choose a different topic name (and subscribe to it in the ntfy app)",
            _ => "",
        };
        bail!("ntfy {status}: {said}{what}");
    }
    Ok(())
}

fn parse_hm(s: &str) -> Option<NaiveTime> {
    NaiveTime::parse_from_str(s.trim(), "%H:%M").ok()
}

/// Is `t` in the night hours (which may wrap past midnight)?
pub fn is_night(cfg: &NotifyConfig, t: DateTime<Local>) -> bool {
    let (Some(a), Some(b)) = (parse_hm(&cfg.night_from), parse_hm(&cfg.night_to)) else {
        return false;
    };
    let now = t.time();
    if a <= b { a <= now && now < b } else { now >= a || now < b }
}

/// Notes that are worth attention by themselves.
fn zone_alarm(e: &Event) -> Option<&str> {
    e.notes
        .iter()
        .find(|n| {
            let l = n.to_lowercase();
            l.contains("crossed") || l.contains("lingering") || l.contains("loiter") || l.contains("picked up") || l.contains("taken")
        })
        .map(String::as_str)
}

/// Why this alert deserves attention, if it does.
fn suspicious(cfg: &NotifyConfig, e: &Event) -> Option<String> {
    if !e.suspicious.is_empty() {
        return Some(e.suspicious.clone());
    }
    if let Some(n) = zone_alarm(e) {
        return Some(n.to_string());
    }
    if is_night(cfg, e.start) && e.labels.iter().any(|l| l.label == "person") {
        return Some("Person at night".into());
    }
    None
}

fn what(e: &Event) -> String {
    let mut v: Vec<String> = e.labels.iter().filter(|l| l.label != "motion").map(|l| cap(&l.label)).collect();
    v.dedup();
    if v.is_empty() { "Motion".into() } else { v.join(", ") }
}

/// The known people (by face) and vehicles (by plate) in an alert.
pub(crate) fn names(known: &crate::known::KnownStore, e: &Event) -> Vec<String> {
    let mut v: Vec<String> = e.faces.iter().filter(|f| !f.ignored).filter_map(|f| f.name.clone()).collect();
    v.extend(e.plates.iter().filter_map(|p| known.match_plate(p)));
    let mut seen = std::collections::HashSet::new();
    v.retain(|n| seen.insert(n.clone()));
    v
}

/// What a notification says an alert is: the names of who was recognised,
/// else the kinds ("Person", "Vehicle").
pub(crate) fn headline(names: &[String], e: &Event) -> String {
    if names.is_empty() { what(e) } else { names.join(", ") }
}

/// A kind `channel` is told about for this camera is in the alert (and
/// wasn't turned down by the full-quality check). (A parcel is told by
/// `parcel_round`, once the parcel watch has decided, so not here.)
pub(crate) fn kind_wanted(n: &NotifyConfig, camera: &str, channel: Channel, e: &Event) -> bool {
    let kinds = n.kinds_for(camera, channel);
    e.labels.iter().any(|l| l.label != "package" && kinds.iter().any(|k| k == crate::ai::canon(&l.label)))
}

/// `channel` is told about an unknown person on this camera ("unknown" in
/// its row of the table): someone whose face isn't one of the named people.
pub(crate) fn tells_unknown(n: &NotifyConfig, camera: &str, channel: Channel) -> bool {
    n.kinds_for(camera, channel).iter().any(|k| k == "unknown")
}

/// A person (not turned down by the full-quality check) and, once faces have
/// been looked for (`looked`), none of the faces is a named person. With
/// faces off every person counts as unknown.
pub(crate) fn unknown_person(e: &Event, looked: bool) -> bool {
    looked && e.labels.iter().any(|l| l.label == "person") && !e.faces.iter().any(|f| !f.ignored && f.name.is_some())
}

/// `channel` is told when a chosen known person or vehicle is recognised on
/// this camera ("known" in its row of the table).
pub(crate) fn tells_known(n: &NotifyConfig, camera: &str, channel: Channel) -> bool {
    !n.known.is_empty() && n.kinds_for(camera, channel).iter().any(|k| k == "known")
}

/// A parcel decision to tell (Settings → Parcels): the heading, or None.
pub(crate) fn parcel_wanted(n: &NotifyConfig, d: &crate::detect::PackageDecision) -> Option<&'static str> {
    if !n.objects.iter().any(|o| o == "package") {
        return None;
    }
    let p = &n.parcels;
    // `parcel` says whether a parcel is there after the visit, so a visit
    // with the spot empty before and after is Some(false) too: only a
    // change seen on the spot ("Parcel left…" / "Parcel taken…") is told.
    match d.parcel {
        Some(true) if p.left && d.text.starts_with("Parcel left") => Some("Parcel left"),
        Some(false) if p.taken && d.text.starts_with("Parcel taken") => Some("Parcel taken"),
        None if p.unsure && d.text.starts_with("Parcel left or taken") => Some("Parcel left or taken"),
        _ => None,
    }
}

/// `channel` is told anything at all about this camera.
fn tells(n: &NotifyConfig, camera: &str, channel: Channel) -> bool {
    !n.kinds_for(camera, channel).is_empty()
}

/// Could still turn out to be a chosen known person or vehicle that the
/// phone or email is told about.
fn may_be_known(n: &NotifyConfig, camera: &str, e: &Event) -> bool {
    (tells_known(n, camera, Channel::Phone) || tells_known(n, camera, Channel::Email)) && e.labels.iter().any(|l| matches!(crate::ai::canon(&l.label), "person" | "vehicle"))
}

/// The names of the chosen known people and vehicles.
pub(crate) fn chosen_names(known: &crate::known::KnownStore, n: &NotifyConfig) -> Vec<String> {
    n.known.iter().filter_map(|id| known.get(id)).map(|k| k.name).collect()
}

/// Emails stay under this size with the video attached (Gmail takes 25 MB,
/// and attachments grow by a third when sent).
pub(crate) const CLIP_MAX_BYTES: u64 = 17 * 1024 * 1024;

/// The alert as a short video for email: HD if it was recorded, else the
/// sub-stream. `Err` with a reason when there is none to send; `Ok(None)`
/// when the recording isn't finished yet (try again later).
async fn alert_clip(rt: &Arc<CameraRuntime>, cfg: &crate::config::Config, tmp: &std::path::Path, e: &Event) -> Result<Option<Vec<u8>>> {
    let ffmpeg = cfg.server.ffmpeg_path.as_str();
    let from = e.start - crate::clock::Duration::seconds(2);
    let to = (e.end + crate::clock::Duration::seconds(2)).min(from + crate::clock::Duration::seconds(60));
    let want = (to - from).num_milliseconds() as f64 / 1000.0;
    std::fs::create_dir_all(tmp)?;
    // Too large in HD: the sub-stream; still too large: made smaller.
    let mut too_big: Option<std::path::PathBuf> = None;
    let mut last_err = None;
    for quality in [crate::library::ExportQuality::Main, crate::library::ExportQuality::Sub] {
        let rt2 = rt.clone();
        let plan = tokio::task::spawn_blocking(move || crate::library::export_plan(&rt2, from, to, quality)).await?;
        let have: f64 = plan.parts.iter().map(|p| (p.2 - p.1).max(0.0)).sum();
        if plan.parts.is_empty() {
            continue;
        }
        if have < want * 0.8 {
            if too_big.is_some() {
                break;
            }
            // The recording of the end isn't in a finished file yet.
            return Ok(None);
        }
        let out = tmp.join(format!("alert-{}-{}-{quality:?}.mp4", rt.cfg.id, e.id));
        let osd = cfg.display.osd_videos.then(|| crate::osd::Osd::new(&cfg.display, &rt.cfg, plan.starts.clone())).flatten();
        let gpu = if osd.is_some() { crate::ffmpeg::gpu_encoder(ffmpeg, &cfg.hardware).await } else { None };
        if let Err(err) = crate::ffmpeg::export_progress(ffmpeg, &plan.parts, &out, None, gpu.as_deref().map(|g| (&cfg.hardware, g)), osd.as_ref(), |_| {}).await {
            let _ = std::fs::remove_file(&out);
            last_err = Some(err);
            continue;
        }
        if std::fs::metadata(&out)?.len() <= CLIP_MAX_BYTES {
            let bytes = std::fs::read(&out);
            let _ = std::fs::remove_file(&out);
            if let Some(b) = too_big.take() {
                let _ = std::fs::remove_file(b);
            }
            return Ok(Some(bytes?));
        }
        // Keep the smaller of the two to shrink.
        match &too_big {
            Some(b) if std::fs::metadata(b).map(|m| m.len()).unwrap_or(u64::MAX) <= std::fs::metadata(&out)?.len() => {
                let _ = std::fs::remove_file(&out);
            }
            _ => {
                if let Some(b) = too_big.replace(out) {
                    let _ = std::fs::remove_file(b);
                }
            }
        }
    }
    let Some(big) = too_big else {
        return Err(last_err.unwrap_or_else(|| anyhow::anyhow!("no recording of the alert")));
    };
    let small = big.with_extension("small.mp4");
    let r = crate::ffmpeg::shrink_to(ffmpeg, &big, &small, CLIP_MAX_BYTES, want).await;
    let _ = std::fs::remove_file(&big);
    let bytes = r.and_then(|()| {
        let len = std::fs::metadata(&small)?.len();
        if len > CLIP_MAX_BYTES {
            bail!("the video is too large to email ({} MB, even made smaller)", len / 1024 / 1024);
        }
        Ok(std::fs::read(&small)?)
    });
    let _ = std::fs::remove_file(&small);
    bytes.map(Some)
}

/// The first letter as a capital ("person" → "Person"), in any language.
pub fn cap(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

fn tags(e: &Event, sus: bool) -> &'static str {
    if sus {
        "rotating_light"
    } else if e.labels.iter().any(|l| l.label == "person") {
        "bust_in_silhouette"
    } else if e.labels.iter().any(|l| l.label == "package") {
        "package"
    } else if e.labels.iter().any(|l| crate::ai::canon(&l.label) == "vehicle") {
        "car"
    } else {
        "camera"
    }
}

/// Where tapping the notification goes: that alert in GAZE. Without an
/// address in the settings, this computer's secure (https) address on the
/// home network: the address the phone opens GAZE at.
fn base(cfg: &NotifyConfig, server: &crate::config::ServerConfig) -> Option<String> {
    Some(match cfg.link.trim().trim_end_matches('/') {
        "" => format!("https://{}:{}", lan_ip()?, server.https_port),
        b => b.to_string(),
    })
}

fn link(cfg: &NotifyConfig, server: &crate::config::ServerConfig, e: &Event) -> Option<String> {
    Some(format!("{}/#alerts?open={}~{}", base(cfg, server)?, e.camera, e.id))
}

/// This computer's address on the local network.
pub fn lan_ip() -> Option<std::net::IpAddr> {
    // No packet is sent: connecting a UDP socket only picks the route.
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.168.0.1:9").or_else(|_| s.connect("8.8.8.8:53")).ok()?;
    let ip = s.local_addr().ok()?.ip();
    (!ip.is_unspecified() && !ip.is_loopback()).then_some(ip)
}

/// The best picture of an alert, as a JPEG.
fn picture(rt: &CameraRuntime, e: &Event) -> Option<Vec<u8>> {
    std::fs::read(rt.events.dir().join(e.thumb.as_ref()?)).ok()
}

/// The alert picture as the alert card shows it: a box around each
/// recognized object with "PERSON 92%".
fn alert_picture(rt: &CameraRuntime, e: &Event) -> Option<Vec<u8>> {
    let raw = picture(rt, e)?;
    let Ok(f) = crate::imgutil::decode_jpeg(&raw) else {
        return Some(raw);
    };
    let labels: Vec<String> = e.boxes.iter().filter(|b| b.label != "motion").map(|b| format!("{} {:.0}%", b.label, b.score * 100.0)).collect();
    let mut marks: Vec<crate::draw::Mark> =
        e.boxes.iter().filter(|b| b.label != "motion").zip(&labels).map(|(b, l)| crate::draw::Mark { x: b.x, y: b.y, w: b.w, h: b.h, label: l }).collect();
    let fallback;
    if marks.is_empty()
        && let (Some([x, y, w, h]), Some(l)) = (e.focus, e.labels.first())
    {
        fallback = format!("{} {:.0}%", l.label, l.score * 100.0);
        marks.push(crate::draw::Mark { x, y, w, h, label: &fallback });
    }
    if marks.is_empty() {
        return Some(raw);
    }
    crate::draw::boxes(&f, &marks).jpeg(85).ok().or(Some(raw))
}

struct Notifier {
    /// When each camera last notified.
    last: HashMap<String, DateTime<Local>>,
    /// Per camera, the parcel decision already looked at (`parcel_round`);
    /// None until the first round (what's there then isn't news).
    parcels: Option<HashMap<String, DateTime<Local>>>,
    last_error: String,
    /// Descriptions made for alerts whose picture isn't sent yet (so a
    /// failed send doesn't ask the AI again).
    /// After a failed send: wait before trying again.
    retry_after: Option<std::time::Instant>,
}

impl Notifier {
    fn may_send(&self, cfg: &NotifyConfig, cam: &str, now: DateTime<Local>) -> bool {
        let gap = if is_night(cfg, now) { cfg.night_gap_minutes } else { cfg.gap_minutes } as i64;
        self.last.get(cam).is_none_or(|t| (now - *t).num_seconds() >= gap * 60)
    }

    fn report(&mut self, r: Result<()>) -> bool {
        match r {
            Ok(()) => {
                self.last_error.clear();
                let mut st = STATUS.locked();
                st.sent += 1;
                st.last_sent = Some(Local::now());
                st.last_error = None;
                true
            }
            Err(e) => {
                self.retry_after = Some(std::time::Instant::now() + Duration::from_secs(30));
                let msg = crate::oswhy::explained(&format!("{e:#}")).into_owned();
                if msg != self.last_error {
                    warn!(target: "notify", "notifications: {msg}");
                    self.last_error = msg.clone();
                }
                STATUS.locked().last_error = Some(msg);
                false
            }
        }
    }

    /// Parcels: each new decision of a camera's parcel watch that Settings →
    /// Parcels asks to be told, to the channels chosen there, with the
    /// picture of the spot after. Home / Away / Night, the cameras chosen
    /// and snoozing apply; the "how often" gap doesn't (parcels are few).
    async fn parcel_round(&mut self, mgr: &Manager) {
        let cfg = mgr.config();
        let n = &cfg.notify;
        let mode = cfg.modes.effective(is_night(n, Local::now())).to_string();
        let first = self.parcels.is_none();
        let mut todo = Vec::new();
        {
            let seen = self.parcels.get_or_insert_with(HashMap::new);
            for rt in mgr.cameras() {
                let Some(d) = rt.detector().and_then(|d| d.package_watch().last) else { continue };
                if seen.insert(rt.cfg.id.clone(), d.at) == Some(d.at) || first {
                    continue;
                }
                todo.push((rt, d));
            }
        }
        for (rt, d) in todo {
            let Some(head) = parcel_wanted(n, &d) else { continue };
            if !n.camera_told(&rt.cfg.id) || !cfg.modes.notifies(&mode, &rt.cfg.id) || snoozed_until(&rt.cfg.id).is_some() {
                continue;
            }
            let e = rt.events.get(&d.event);
            let after = e.as_ref().and_then(|e| e.items.last()).and_then(|i| std::fs::read(rt.events.dir().join(&i.after)).ok());
            let title = format!("{}: {head}", rt.cfg.name);
            let body = format!("{} at {}", d.text, d.at.format("%H:%M"));
            if n.parcels.windows && n.desktop {
                let open = e.as_ref().map(|e| format!("#alerts?open={}~{}", e.camera, e.id)).unwrap_or_else(|| "#settings/parcels".into());
                crate::desktop::tell(&mgr.data_dir, &rt.cfg.id, &rt.cfg.name, &format!("{head} at {}", clock(d.at)), &open, after.as_deref());
            }
            if (n.parcels.phone && to_phone(n)) || (n.parcels.email && n.email.ready()) {
                let msg = Message { title, body, tags: "package", priority: 3, click: e.as_ref().and_then(|e| link(n, &cfg.server, e)), picture: after, actions: None, clip: None };
                self.report(send_to(n, msg, n.parcels.phone, n.parcels.email, e.map(|e| format!("{}~{}", rt.cfg.id, e.id)), Some(String::new())).await);
            }
        }
    }

    async fn round(&mut self, mgr: &Manager) {
        let cfg = mgr.config();
        let n = &cfg.notify;
        let now = Local::now();
        // Home / Away / Night.
        let mode = cfg.modes.effective(is_night(n, now)).to_string();
        for rt in mgr.cameras() {
            let cam = rt.cfg.id.as_str();
            if !(tells(n, cam, Channel::Phone) || tells(n, cam, Channel::Email)) {
                continue;
            }
            if !cfg.modes.notifies(&mode, &rt.cfg.id) || snoozed_until(&rt.cfg.id).is_some() {
                // Not wanted in this mode: these alerts are never sent later.
                for e in rt.events.between(now - crate::clock::Duration::minutes(15), now) {
                    if e.notified != DONE {
                        rt.events.edit(&e.id, |x| x.notified = DONE);
                    }
                }
                continue;
            }
            for e in rt.events.between(now - crate::clock::Duration::minutes(15), now) {
                if e.notified == DONE {
                    continue;
                }
                // A chosen kind (that the full-quality check didn't turn
                // down), or one of the chosen known people or vehicles.
                let (kind_phone, kind_mail) = (kind_wanted(n, cam, Channel::Phone, &e), kind_wanted(n, cam, Channel::Email, &e));
                let by_kind = kind_phone || kind_mail;
                let names = names(&mgr.known, &e);
                // A chosen known person or vehicle among those recognised.
                let known = e.identified && {
                    let chosen = chosen_names(&mgr.known, n);
                    names.iter().any(|x| chosen.contains(x))
                };
                // Faces (and plates) looked for, or nothing to look with.
                let looked = !(cfg.ai.faces || cfg.ai.plates) || e.identified;
                let unknown = unknown_person(&e, looked);
                // Each channel: its kinds for this camera, a chosen known one,
                // or an unknown person.
                let to_phone = kind_phone || (known && tells_known(n, cam, Channel::Phone)) || (unknown && tells_unknown(n, cam, Channel::Phone));
                let to_mail = kind_mail || (known && tells_known(n, cam, Channel::Email)) || (unknown && tells_unknown(n, cam, Channel::Email));
                if !by_kind {
                    let may_be_unknown = (tells_unknown(n, cam, Channel::Phone) || tells_unknown(n, cam, Channel::Email)) && unknown_person(&e, true);
                    if !may_be_known(n, cam, &e) && !may_be_unknown {
                        continue;
                    }
                    if !looked {
                        // Faces and plates not looked for yet: wait (a few minutes at most).
                        if (now - e.start).num_seconds() > 300 {
                            rt.events.edit(&e.id, |x| x.notified = DONE);
                        }
                        continue;
                    }
                    if !(to_phone || to_mail) {
                        rt.events.edit(&e.id, |x| x.notified = DONE);
                        continue;
                    }
                }
                let clip_wanted = to_mail && n.email.ready() && n.email.hd_clip;
                // 1. The picture, right away.
                if e.notified == 0 {
                    if (now - e.start).num_minutes() >= if by_kind { 3 } else { 6 } {
                        // Too old (GAZE was just started): don't flood the phone.
                        rt.events.edit(&e.id, |x| x.notified = DONE);
                        continue;
                    }
                    let Some(pic) = picture(&rt, &e) else {
                        continue;
                    };
                    let sus = suspicious(n, &e);
                    if sus.is_none() && !self.may_send(n, &rt.cfg.id, now) {
                        // Within the quiet time: maybe later, if it turns
                        // out to be suspicious.
                        rt.events.edit(&e.id, |x| x.notified = HELD);
                        continue;
                    }
                    let time = e.start.format("%H:%M:%S");
                    let head = headline(&names, &e);
                    let msg = Message {
                        title: format!("{}: {head}", rt.cfg.name),
                        body: match &sus {
                            Some(r) => format!("⚠ {r} — {time}"),
                            None => format!("{head} at {time}"),
                        },
                        tags: tags(&e, sus.is_some()),
                        priority: if sus.is_some() { 4 } else { 3 },
                        click: link(n, &cfg.server, &e),
                        picture: alert_picture(&rt, &e).or(Some(pic)),
                        // Open the alert, or snooze this camera, straight
                        // from the notification.
                        actions: base(n, &cfg.server).map(|b| {
                            let l = |m| snooze_link(&mgr.data_dir, &b, &rt.cfg.id, m);
                            let open = link(n, &cfg.server, &e).map(|u| format!("view, Open alert, {u}; ")).unwrap_or_default();
                            format!("{open}http, Snooze 1 hour, {}, method=POST, clear=true; http, Snooze until tomorrow, {}, method=POST, clear=true", l(60), l(until_morning()))
                        }),
                        clip: None,
                    };
                    let key = format!("{}~{}", rt.cfg.id, e.id);
                    if self.report(send_to(n, msg, to_phone, to_mail, Some(key.clone()), Some(key)).await) {
                        self.last.insert(rt.cfg.id.clone(), now);
                        // A follow-up comes when it can still say who it
                        // was, or bring the HD video.
                        let more = (n.summary && by_kind && !e.identified) || clip_wanted;
                        rt.events.edit(&e.id, |x| x.notified = if more { PICTURE_SENT } else { DONE });
                    }
                    continue;
                }
                // 2. The follow-up, once the alert is over (and faces and
                // plates have been looked for).
                if rt.in_progress(&e) {
                    continue;
                }
                let waited = (now - e.end).num_seconds();
                let identified = !(cfg.ai.faces || cfg.ai.plates) || e.identified;
                if !identified && waited < 150 {
                    continue;
                }
                let sus = suspicious(n, &e);
                // Held back and nothing suspicious after all: stay quiet.
                // (Suspicious activity is sent even within the gap.)
                if e.notified == HELD && sus.is_none() {
                    rt.events.edit(&e.id, |x| x.notified = DONE);
                    continue;
                }
                let held = e.notified == HELD;
                // To the phone: a held-back suspicious alert, or the names
                // found since the picture went.
                let news = held || (n.summary && by_kind && !names.is_empty());
                let phone = news && to_phone;
                // By email: the same, and the HD video.
                let clip = if clip_wanted {
                    match alert_clip(&rt, &cfg, &mgr.data_dir.join("tmp"), &e).await {
                        Ok(Some(c)) => Some(c),
                        // The recording isn't in a finished file yet.
                        Ok(None) if waited < 600 => continue,
                        Ok(None) => None,
                        Err(err) => {
                            warn!(target: "notify", alert = %format!("{}~{}", rt.cfg.id, e.id), "[{}] alert video not emailed: {err:#}", rt.cfg.name);
                            None
                        }
                    }
                } else {
                    None
                };
                let mail = to_mail && (news || clip.is_some());
                if !phone && !mail {
                    rt.events.edit(&e.id, |x| x.notified = DONE);
                    continue;
                }
                let head = headline(&names, &e);
                let secs = (e.end - e.start).num_seconds().max(1);
                let mut body = format!("{head} at {} — {secs} s", e.start.format("%H:%M:%S"));
                if let Some(r) = &sus {
                    body = format!("⚠ {r}\n{body}");
                }
                if clip.is_some() {
                    body += "\nThe alert's video is attached.";
                }
                let msg = Message {
                    title: format!("{}: {head}", rt.cfg.name),
                    body,
                    tags: tags(&e, sus.is_some()),
                    priority: if sus.is_some() { 5 } else { 2 },
                    click: link(n, &cfg.server, &e),
                    picture: alert_picture(&rt, &e),
                    actions: None,
                    clip,
                };
                let key = format!("{}~{}", rt.cfg.id, e.id);
                if self.report(send_to(n, msg, phone, mail, Some(key.clone()), Some(key)).await) {
                    self.last.insert(rt.cfg.id.clone(), now);
                    rt.events.edit(&e.id, |x| x.notified = DONE);
                }
            }
        }
    }
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct Status {
    pub sent: u64,
    pub last_sent: Option<DateTime<Local>>,
    pub last_error: Option<String>,
}

pub static STATUS: std::sync::Mutex<Status> = std::sync::Mutex::new(Status { sent: 0, last_sent: None, last_error: None });

pub async fn run(mgr: Arc<Manager>) {
    let mut n = Notifier { last: HashMap::new(), parcels: None, last_error: String::new(), retry_after: None };
    loop {
        tokio::time::sleep(Duration::from_secs(3)).await;
        let cfg = mgr.config();
        if n.retry_after.is_some_and(|t| t > std::time::Instant::now()) {
            continue;
        }
        n.parcel_round(&mgr).await;
        if delivers(&cfg.notify) {
            n.round(&mgr).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notifications_say_the_time_and_the_day_when_not_today() {
        let now = Local::now();
        assert_eq!(clock(now), now.format("%H:%M").to_string());
        let before = now - crate::clock::Duration::days(2);
        let s = clock(before);
        assert!(s.ends_with(&before.format("%H:%M").to_string()) && s.contains(&before.format("%b").to_string()), "{s}");
    }

    #[test]
    fn names_start_with_a_capital_in_any_language() {
        assert_eq!([cap("person"), cap("écharpe"), cap("Öffnung"), cap("ß"), cap("")], ["Person", "Écharpe", "Öffnung", "SS", ""]);
    }

    #[test]
    fn phone_pictures_fit_the_apps_auto_download() {
        // A noisy 4K picture is several MB at high quality.
        let (w, h) = (3840u32, 2160u32);
        let mut x = 1u32;
        let rgb: Vec<u8> = (0..w * h * 3)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x as u8
            })
            .collect();
        let big = crate::imgutil::encode_jpeg(&rgb, w, h, 95).unwrap();
        assert!(big.len() > PHONE_PICTURE_MAX);
        let small = phone_picture(&big);
        assert!(small.len() <= PHONE_PICTURE_MAX, "{} bytes", small.len());
        assert_eq!(phone_picture(&small), small, "small pictures are left alone");
    }

    #[test]
    fn parcels_are_told_as_settings_parcels_says() {
        let d = |text: &str, parcel: Option<bool>| crate::detect::PackageDecision { at: Local::now(), text: text.into(), parcel, event: "e".into() };
        let mut n = NotifyConfig::default();
        assert!(n.objects.iter().any(|o| o == "package"), "on by default");
        assert_eq!(parcel_wanted(&n, &d("Parcel left in Porch", Some(true))), Some("Parcel left"));
        assert_eq!(parcel_wanted(&n, &d("Parcel taken from Porch", Some(false))), Some("Parcel taken"));
        assert_eq!(parcel_wanted(&n, &d("Parcel left or taken in Porch", None)), Some("Parcel left or taken"));
        assert_eq!(parcel_wanted(&n, &d("A person or animal is still there", None)), None, "not a parcel decision");
        assert_eq!(parcel_wanted(&n, &d("Empty before and after the visit — no parcel", Some(false))), None, "empty before and after is no parcel taken");
        n.parcels.taken = false;
        assert_eq!(parcel_wanted(&n, &d("Parcel taken from Porch", Some(false))), None);
        n.objects.retain(|o| o != "package");
        assert_eq!(parcel_wanted(&n, &d("Parcel left in Porch", Some(true))), None, "Packages unticked: none");
        // The alert path leaves parcels to the parcel watch (no double message).
        let e: Event = serde_json::from_value(
            serde_json::json!({"id": "x", "camera": "c", "start": "2026-01-01T00:00:00+00:00", "end": "2026-01-01T00:01:00+00:00", "labels": [{"label": "package", "score": 1.0}]}),
        )
        .unwrap();
        assert!(!kind_wanted(&NotifyConfig::default(), "c", Channel::Phone, &e));
    }

    #[test]
    fn phone_notifications_say_they_are_from_gaze() {
        assert_eq!(phone_title("Front Door: Person"), "GAZE: Front Door: Person");
        assert_eq!(phone_title("GAZE: test"), "GAZE: test");
    }

    #[test]
    fn snooze_links_are_signed() {
        let dir = std::env::temp_dir().join(format!("nvr-sn-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let l = snooze_link(&dir, "http://x", "front", 60);
        let q: HashMap<&str, &str> = l.split_once('?').unwrap().1.split('&').filter_map(|kv| kv.split_once('=')).collect();
        let (e, s) = (q["e"].parse::<i64>().unwrap(), q["s"]);
        assert!(snooze_ok(&dir, "front", 60, e, s));
        assert!(!snooze_ok(&dir, "garage", 60, e, s)); // another camera
        assert!(!snooze_ok(&dir, "front", 6000, e, s)); // longer
        assert!(!snooze_ok(&dir, "front", 60, e + 99999, s)); // later expiry
        assert!(!snooze_ok(&dir, "front", 60, Local::now().timestamp() - 5, &hmac(&key(&dir), &format!("front|60|{}", Local::now().timestamp() - 5)))); // expired
        snooze("front", 30);
        assert!(snoozed_until("front").is_some());
        snooze("front", 0);
        assert!(snoozed_until("front").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The hand-written HMAC against a published answer, and signatures that
    /// are cut short, empty, off by one character, or made with another key.
    #[test]
    fn the_hmac_is_the_standard_one_and_bad_signatures_fail() {
        // RFC 4231, test case 2.
        assert_eq!(hmac(b"Jefe", "what do ya want for nothing?"), "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
        let dir = std::env::temp_dir().join(format!("nvr-sn2-{}", std::process::id()));
        let other = std::env::temp_dir().join(format!("nvr-sn3-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let exp = Local::now().timestamp() + 3600;
        let sig = hmac(&key(&dir), &format!("front|60|{exp}"));
        assert!(snooze_ok(&dir, "front", 60, exp, &sig));
        assert!(!snooze_ok(&dir, "front", 60, exp, &sig[..sig.len() - 1]));
        assert!(!snooze_ok(&dir, "front", 60, exp, ""));
        let mut flipped = sig.clone().into_bytes();
        flipped[0] = if flipped[0] == b'a' { b'b' } else { b'a' };
        assert!(!snooze_ok(&dir, "front", 60, exp, &String::from_utf8(flipped).unwrap()));
        assert!(!snooze_ok(&other, "front", 60, exp, &sig)); // another installation's key
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&other);
    }

    fn event(labels: serde_json::Value) -> Event {
        serde_json::from_value(serde_json::json!({"id": "1", "camera": "c", "start": "2026-12-08T10:00:00+13:00", "end": "2026-12-08T10:00:10+13:00", "labels": labels})).unwrap()
    }

    #[test]
    fn plain_words_and_who_is_told() {
        let n = NotifyConfig { objects: vec!["vehicle".into()], ..Default::default() };
        let person = event(serde_json::json!([{"label": "person", "score": 0.9}]));
        let car = event(serde_json::json!([{"label": "vehicle", "score": 0.9}]));
        // Words: the kinds, or the names; never the description.
        assert_eq!(headline(&[], &person), "Person");
        assert_eq!(headline(&[], &car), "Vehicle");
        assert_eq!(headline(&["Mum".into(), "Dad's car".into()], &car), "Mum, Dad's car");
        // People aren't ticked: only a chosen known person makes them count.
        let k = |n: &NotifyConfig, e| kind_wanted(n, "c", Channel::Phone, e);
        assert!(k(&n, &car) && !k(&n, &person));
        assert!(!may_be_known(&n, "c", &person));
        let n = NotifyConfig { known: vec!["k1".into()], ..n };
        assert!(may_be_known(&n, "c", &person));
    }

    #[test]
    fn every_channel_switched_on_gets_notifications() {
        let email = crate::config::EmailConfig { enabled: true, host: "smtp.example.com".into(), to: "a@example.com".into(), ..Default::default() };
        // Email alone, with the phone switched off: delivered.
        let n = NotifyConfig { enabled: false, topic: "gaze-x".into(), email: email.clone(), ..Default::default() };
        assert!(delivers(&n) && !n.phone());
        // The phone needs its switch and a topic.
        let n = NotifyConfig { enabled: true, topic: "gaze-x".into(), ..Default::default() };
        assert!(delivers(&n) && n.phone());
        let n = NotifyConfig { enabled: false, topic: "gaze-x".into(), ..Default::default() };
        assert!(!delivers(&n));
    }

    #[test]
    fn night_hours_wrap_midnight() {
        let c = NotifyConfig::default();
        let at = |h, m| Local::now().date_naive().and_hms_opt(h, m, 0).unwrap().and_local_timezone(Local).earliest().unwrap();
        assert!(is_night(&c, at(23, 0)));
        assert!(is_night(&c, at(2, 30)));
        assert!(!is_night(&c, at(6, 0)));
        assert!(!is_night(&c, at(14, 0)));
        assert_eq!(header("Front Door: Person"), "Front Door: Person");
        assert!(header("Porch — parcel").starts_with("=?UTF-8?B?"));
    }
}
