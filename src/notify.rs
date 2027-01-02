//! Notifications (Settings → Notifications): to the phone (through ntfy, or
//! Home Assistant's app: `mqtt.rs`) and by email. Every channel that is set up
//! and switched on gets every notification; there is no other switch.
//!
//! The phone and email each look through the alerts by themselves
//! ([`Notifier`]; what to do about one: [`next`]), so a mail server that is slow
//! or down neither holds up the phone nor has it told twice.
//!
//! 1. As soon as one of the kinds chosen is seen in an alert (maybe minutes
//!    after it began, with something else or with motion only), its picture
//!    goes out: "Front Door: Person". An alert without one goes out only when
//!    it turns out to be one of the chosen known people or vehicles ("Front
//!    Door: Mum"), or an unknown person: once it is over and faces and plates
//!    were looked for.
//! 2. What deserves attention (a line crossed, loitering, people at night)
//!    goes at once and with high priority, also when the alert was told already
//!    or came too soon after another.
//! 3. When the alert is over and faces and plates have been looked for, a
//!    follow-up says who it was (the names of known people, and of known
//!    vehicles from their plates), and email gets the alert's HD video.
//!
//! The words are plain: "Person", "Vehicle", or the name; never the AI's
//! description of the picture. At most one notification per camera per
//! `gap_minutes` (a shorter gap at night), but for 2 and 3: what comes into
//! view in between isn't told later. Parcels are told by themselves
//! ([`parcels`]).

use crate::clock::{DateTime, Duration as CDuration, Local, NaiveTime};
use crate::config::{Channel, Config, NotifyConfig};
use crate::events::{Event, Told};
use crate::manager::{CameraRuntime, Manager};
use crate::sync::MutexExt;
use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tracing::{info, warn};

/// What a channel was told about an alert (`Event::notified`: four bits for the phone, four for email).
const TOLD: u8 = 1;
/// Nothing (more) to tell.
const DONE: u8 = 2;
/// It was a warning. (4 meant "held back" until 1.0.71.)
const WARNED: u8 = 8;

/// What came into view longer ago isn't news any more (GAZE was just started, or nothing could be sent for a while).
const NEWS: CDuration = CDuration::minutes(3);
/// An alert that was told is told again only when something else comes into view this long after what was told.
pub(crate) const AGAIN: CDuration = CDuration::minutes(1);
/// An alert's picture is there within this time, or (on a full or failing drive) not at all.
pub(crate) const PICTURE: CDuration = CDuration::seconds(20);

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

impl<'a> Message<'a> {
    /// A normal one, of words only.
    pub fn new(title: String, body: String, tags: &'a str) -> Self {
        Self { title, body, tags, priority: 3, click: None, picture: None, actions: None, clip: None }
    }
}

// ---------- snoozing a camera's notifications ----------

static SNOOZE: std::sync::Mutex<Option<HashMap<String, DateTime<Local>>>> = std::sync::Mutex::new(None);
/// Where it is kept, so a restart (an update at night, say) doesn't end it.
static SNOOZE_FILE: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

/// At start: which cameras are snoozed (`nvr-data/snooze.json`).
pub fn init(data_dir: &std::path::Path) {
    let file = data_dir.join("snooze.json");
    *SNOOZE.locked() = crate::sync::read_json(&file);
    let _ = SNOOZE_FILE.set(file);
}

/// Until when this camera's notifications are snoozed.
pub fn snoozed_until(camera: &str) -> Option<DateTime<Local>> {
    let s = SNOOZE.locked();
    s.as_ref()?.get(camera).copied().filter(|t| *t > Local::now())
}

/// Snooze a camera's notifications for some minutes (0 = notify again now).
pub fn snooze(camera: &str, minutes: i64) {
    let (mut s, now) = (SNOOZE.locked(), Local::now());
    let m = s.get_or_insert_with(HashMap::new);
    m.insert(camera.to_string(), now + CDuration::minutes(minutes));
    m.retain(|_, until| *until > now);
    if let Some(file) = SNOOZE_FILE.get() {
        // (The log says when it can't be saved.)
        let _ = crate::sync::write_atomic(file, &serde_json::to_vec(m).unwrap_or_default());
    }
}

/// Minutes from now until tomorrow morning (07:00).
pub fn until_morning() -> i64 {
    let now = Local::now();
    let t = (now + CDuration::days(1)).date_naive().and_hms_opt(7, 0, 0).unwrap();
    let t = t.and_local_timezone(Local).single().unwrap_or(now + CDuration::hours(12));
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
    let exp = (Local::now() + CDuration::days(2)).timestamp();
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
    send_to(cfg, m, true, true, None, Some(String::new())).await.all()
}

/// The same, but the email goes at once even when emails are collected:
/// tests and the daily report. `alert`: the one it shows ("<camera>~<alert id>").
pub async fn send_now(cfg: &NotifyConfig, m: Message<'_>, alert: Option<String>) -> Result<()> {
    send_to(cfg, m, true, true, alert, None).await.all()
}

/// Send to the phone and/or email only (learned states choose their channels).
pub async fn send_some(cfg: &NotifyConfig, m: Message<'_>, phone: bool, mail: bool) -> Result<()> {
    send_to(cfg, m, phone, mail, None, Some(String::new())).await.all()
}

/// Phone notifications have a way out: ntfy, or Home Assistant's own app (home.rs).
pub fn to_phone(cfg: &NotifyConfig) -> bool {
    cfg.phone() || crate::home::tells()
}

/// Is any channel set up and switched on: the phone or email? Every channel that is gets every notification.
pub fn delivers(cfg: &NotifyConfig) -> bool {
    to_phone(cfg) || cfg.email.ready()
}

/// How sending goes, for the Notifications page.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct Status {
    /// Messages since GAZE started, and when the last one went.
    pub sent: u64,
    pub last_sent: Option<DateTime<Local>>,
    /// Why the last message to the phone, and by email, didn't go (None: it did).
    pub phone_error: Option<String>,
    pub email_error: Option<String>,
}

pub static STATUS: std::sync::Mutex<Status> = std::sync::Mutex::new(Status { sent: 0, last_sent: None, phone_error: None, email_error: None });

/// A message to the phone or by email went, or why it didn't.
pub(crate) fn went(channel: Channel, r: &std::result::Result<(), String>) {
    let mut s = STATUS.locked();
    if r.is_ok() {
        s.sent += 1;
        s.last_sent = Some(Local::now());
    }
    *if channel == Channel::Email { &mut s.email_error } else { &mut s.phone_error } = r.clone().err();
}

/// What became of a message: where it went, and what went wrong elsewhere.
#[derive(Default)]
struct Sent {
    to: Vec<&'static str>,
    errors: Vec<String>,
}

impl Sent {
    /// An error unless it went everywhere it should.
    fn all(self) -> Result<()> {
        if self.errors.is_empty() { Ok(()) } else { bail!("{}", self.errors.join("; ")) }
    }
}

/// Send to some channels only (each still only if it is set up). Each
/// channel's success or failure goes in the log (Logs → Notifications
/// sent), linked to `alert` ("<camera>~<alert id>") when it is about one.
/// `wait`: None, the email goes at once; Some(key), it may wait for the
/// collected email (Settings → Notifications → Email → How often), taking
/// the place of one waiting with the same key (the same alert's first
/// message). The phone never waits.
async fn send_to(cfg: &NotifyConfig, m: Message<'_>, phone: bool, mail: bool, alert: Option<String>, wait: Option<String>) -> Sent {
    let mut out = Sent::default();
    let a = alert.unwrap_or_default();
    let why = |e| crate::oswhy::whole(&e);
    if !delivers(cfg) {
        out.errors.push("switch on phone notifications (with a topic) or email first".into());
    }
    if phone && to_phone(cfg) {
        let mut r = Ok(());
        if crate::home::tells() {
            crate::home::tell(&m, &a);
            info!(target: "notify", alert = %a, "passed to Home Assistant: {}", m.title);
            out.to.push("Home Assistant");
        }
        if cfg.phone() {
            r = send_ntfy(cfg, &m).await.map_err(why);
            match &r {
                Ok(()) => {
                    info!(target: "notify", alert = %a, "sent to the phone (ntfy): {}", m.title);
                    out.to.push("phone");
                }
                Err(e) => {
                    warn!(target: "notify", alert = %a, "not sent to the phone (ntfy): {} — {e}", m.title);
                    out.errors.push(e.clone());
                }
            }
        }
        went(Channel::Phone, &r);
    }
    if mail && cfg.email.ready() {
        let video = if m.clip.is_some() { ", with the video" } else { "" };
        if let Some(key) = wait.as_deref().filter(|_| crate::mail::collects(&cfg.email, &m)) {
            match crate::mail::collect(&m, key) {
                Ok(()) => {
                    info!(target: "notify", alert = %a, "kept for the next collected email{video}: {}", m.title);
                    out.to.push("email");
                    return out;
                }
                Err(e) => warn!(target: "notify", alert = %a, "could not keep it for the collected email, so it goes now: {e:#}"),
            }
        }
        let r = crate::mail::send(&cfg.email, &m).await.map_err(why);
        went(Channel::Email, &r);
        match r {
            Ok(()) => {
                info!(target: "notify", alert = %a, "emailed to {}{video}: {}", cfg.email.to.trim(), m.title);
                // A warning about an alert went at once: its first message needn't wait.
                crate::mail::forget(wait.as_deref().unwrap_or_default());
                out.to.push("email");
            }
            Err(e) => {
                warn!(target: "notify", alert = %a, "not emailed: {} — {e}", m.title);
                out.errors.push(format!("email: {e}"));
            }
        }
    }
    out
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
        let ch = n.states.get(id).copied().unwrap_or_default();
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
            "known" => chosen_names(&mgr.known, n).first().map_or_else(|| "Recognised someone you know".into(), |k| format!("Recognised {k}")),
            "unknown" => "Unknown person".into(),
            "sound" => "Sound heard".into(),
            "event" => cfg.mqtt.events.first().map_or_else(|| "Home Assistant event".into(), |e| cap(&e.name)),
            k => format!("{} detected", cap(k)),
        };
        (ph.is_some(), em.is_some(), wi.is_some(), cam, title)
    };
    if !phone && !email && !windows {
        bail!("nothing is ticked for this yet: tick 📱, ✉ or 🖥 for it first");
    }
    let cam_name = cam.as_ref().map_or_else(|| cfg.server.name.clone(), |c| c.cfg.name.clone());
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
        let tags = if kind == "package" { "package" } else { "white_check_mark" };
        let msg = Message { click: n.address(), picture: picture.clone(), ..Message::new(title.clone(), "A test of this notification: real ones look like this.".into(), tags) };
        let r = send_to(n, msg, phone, email, None, None).await;
        sent.extend(r.to);
        errors.extend(r.errors);
    }
    if windows {
        if n.desktop {
            crate::desktop::tell(
                &mgr.data_dir,
                &cam.as_ref().map(|c| c.cfg.id.clone()).unwrap_or_default(),
                &cam_name,
                &format!("{} at {}", title.split_once(": ").map_or(title.as_str(), |x| x.1), clock(Local::now())),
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

/// When something happened, as notifications say it: "14:02", with the day when it wasn't today ("12 Dec 14:02").
pub fn clock(t: DateTime<Local>) -> String {
    if t.date_naive() == Local::now().date_naive() { t.format("%H:%M").to_string() } else { t.format("%-d %b %H:%M").to_string() }
}

/// Every phone notification says it's from GAZE (as every email subject does).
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

/// No notifications about this camera now: in this mode (Home / Away / Night), or it is snoozed.
pub(crate) fn quiet(cfg: &Config, camera: &str) -> bool {
    !cfg.modes.notifies(cfg.mode_now(), camera) || snoozed_until(camera).is_some()
}

/// What an alert's areas and lines noted that is worth a look by itself: a line crossed, or loitering.
pub(crate) fn zone_alarm(e: &Event) -> Option<&str> {
    e.notes.iter().map(String::as_str).find(|n| n.contains("crossed") || n.contains("loitering"))
}

fn what(e: &Event) -> String {
    let mut v: Vec<String> = e.labels.iter().filter(|l| l.label != "motion" && l.label != "event").map(|l| cap(&l.label)).collect();
    v.extend(e.told_events().iter().map(|t| cap(t)));
    v.dedup();
    if v.is_empty() { "Motion".into() } else { v.join(", ") }
}

/// The known people (by face), vehicles (by plate) and your own things in an alert.
fn names(known: &crate::known::KnownStore, e: &Event) -> Vec<String> {
    let mut v: Vec<String> = e.faces.iter().filter(|f| !f.ignored).filter_map(|f| f.name.clone()).collect();
    v.extend(e.plates.iter().filter_map(|p| known.match_plate(p)));
    v.extend(e.named.iter().filter(|n| !n.quiet).map(|n| n.name.clone()));
    let mut seen = std::collections::HashSet::new();
    v.retain(|n| seen.insert(n.clone()));
    v
}

/// What a notification says an alert is: the names of who was recognised,
/// else the kinds ("Person", "Vehicle"). Your own things only stand for their own kind: "Rex, Person".
pub(crate) fn headline(names: &[String], e: &Event) -> String {
    if names.is_empty() {
        return what(e);
    }
    let mut v = names.to_vec();
    if names.iter().all(|n| e.named.iter().any(|x| x.name == *n)) {
        let rest = e.labels.iter().filter(|l| l.label != "motion" && !e.named.iter().any(|n| !n.quiet && n.object == crate::ai::canon(&l.label)));
        v.extend(rest.map(|l| cap(&l.label)));
    }
    v.join(", ")
}

/// Is `channel` told about this (its column of the table, for this camera)? A kind of thing as the AI names it ("truck": a vehicle), or
/// "known" / "unknown". Never a parcel: [`parcels`] tells those, once the parcel watch has decided.
fn kinds(n: &NotifyConfig, camera: &str, channel: Channel) -> impl Fn(&str) -> bool {
    let ticked = n.kinds_for(camera, channel);
    move |k| k != "package" && ticked.iter().any(|t| t == crate::ai::canon(k))
}

/// An alert as far as it is known now, to decide what to tell about it (here, and for Windows: `desktop.rs`).
pub(crate) struct Seen {
    pub e: Event,
    /// The known people and vehicles recognised in it, and whether one of the chosen ones is among them.
    pub names: Vec<String>,
    chosen: bool,
    /// Someone whose face isn't a named one (with faces off: anyone).
    unknown: bool,
    /// Faces and plates have been looked for, or won't be.
    looked: bool,
    /// Since when it is over (None: it is going on).
    over: Option<DateTime<Local>>,
    /// The kinds in it that aren't told (`things::hush`): only things marked so, or not made out yet.
    hushed: Vec<String>,
    /// That may still change.
    undecided: bool,
}

impl Seen {
    pub(crate) fn new(mgr: &Manager, cfg: &Config, chosen: &[String], rt: &CameraRuntime, e: Event) -> Self {
        // (An alert stays open for a while after the last thing seen, which is where it ends.)
        let over = (!rt.in_progress(&e)).then(|| e.end + CDuration::seconds(rt.cfg.detect.kept_open()));
        let (hushed, undecided) = crate::things::hushed(&e);
        Self { hushed, undecided, ..Self::of(names(&mgr.known, &e), chosen, (cfg.ai.faces, cfg.ai.plates), over, e) }
    }

    fn of(names: Vec<String>, chosen: &[String], (faces, plates): (bool, bool), over: Option<DateTime<Local>>, e: Event) -> Self {
        let looked = !(faces || plates) || e.identified || (over.is_some() && !crate::identify::looks_at(&e));
        let unknown = (looked || !faces) && e.labels.iter().any(|l| l.label == "person") && !e.faces.iter().any(|f| !f.ignored && f.name.is_some());
        Self { chosen: names.iter().any(|x| chosen.contains(x)), names, unknown, looked, over, e, hushed: Vec::new(), undecided: false }
    }

    /// It is over, and nothing more will be known about it.
    pub(crate) fn settled(&self) -> bool {
        self.over.is_some() && self.looked && !self.undecided
    }
}

/// What a channel is told about in an alert.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Wanted {
    /// When the first of it came into view, and the last (the person who walked up minutes after the car).
    first: DateTime<Local>,
    pub newest: DateTime<Local>,
    /// It is one of the kinds chosen. (Else it is who it turned out to be, which is only known afterwards.)
    kind: bool,
}

impl Wanted {
    /// Is it news? (Who it was is, whenever that is known.)
    pub(crate) fn news(&self, now: DateTime<Local>) -> bool {
        !self.kind || now - self.newest < NEWS
    }
}

/// Is there something in this alert that `channel` is told about: one of its kinds, a chosen known person or vehicle, or an unknown person?
pub(crate) fn wanted(n: &NotifyConfig, channel: Channel, s: &Seen) -> Option<Wanted> {
    let told = kinds(n, &s.e.camera, channel);
    let of = |kind: bool, k: &dyn Fn(&str) -> bool| {
        let at = || s.e.labels.iter().filter(|l| k(&l.label) && !s.hushed.contains(&l.label)).map(|l| s.e.since(l));
        Some(Wanted { first: at().min()?, newest: at().max()?, kind })
    };
    let known = s.chosen && told("known");
    let unknown = s.unknown && told("unknown");
    of(true, &told).or_else(|| of(false, &|k| (known || unknown) && k == "person" || known && crate::ai::canon(k) == "vehicle"))
}

/// Why this alert deserves attention on `channel`, and since when, if it does: what its areas and lines noted, or people at night (if it
/// is told about them).
fn warning(n: &NotifyConfig, channel: Channel, s: &Seen, now: DateTime<Local>) -> Option<(String, DateTime<Local>)> {
    if let Some(note) = zone_alarm(&s.e) {
        return Some((note.to_string(), now));
    }
    let told = kinds(n, &s.e.camera, channel);
    let at = s.e.first_seen(|k| k == "person").filter(|_| told("person") || (s.unknown && told("unknown")))?;
    is_night(n, at).then(|| ("Person at night".to_string(), at))
}

/// What to do about an alert on one channel.
#[derive(Debug, PartialEq)]
enum Next {
    /// Look again: there may be something to tell later.
    Wait,
    /// Nothing, now or later.
    Nothing,
    /// Tell it, with its picture; as a warning when there is a reason to.
    Tell,
    /// It was told and is over: say who it was, and send the video.
    Finish,
}

/// (`had`: what it was told, `up_to`: up to what came into view then; `warning`: there is a reason for one; `again`: when the camera may be
/// told about again, after its last message.)
fn next(s: &Seen, had: u8, up_to: Option<DateTime<Local>>, wanted: Option<Wanted>, warning: bool, again: Option<DateTime<Local>>, now: DateTime<Local>) -> Next {
    if let Some(w) = wanted {
        let told = had & TOLD != 0;
        let over_for = s.over.map(|t| now - t);
        if warning && had & WARNED == 0 && (!w.kind || over_for.is_none_or(|t| t < NEWS)) {
            return Next::Tell;
        }
        // What comes into view before that isn't told later. (Who it was may be known only now.)
        let may = again.is_none_or(|t| if w.kind || told { w.newest >= t } else { now >= t });
        // (Told, but not known up to what: before GAZE was started again.)
        if may && w.news(now) && (!told || up_to.is_some_and(|t| w.newest >= t + AGAIN)) {
            return Next::Tell;
        }
        // (On a busy computer it may take long until faces and plates are looked for.)
        if told && (s.settled() || over_for.is_some_and(|t| t > CDuration::minutes(5))) {
            return Next::Finish;
        }
    }
    if s.settled() { Next::Nothing } else { Next::Wait }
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

/// The names of the chosen known people and vehicles.
pub(crate) fn chosen_names(known: &crate::known::KnownStore, n: &NotifyConfig) -> Vec<String> {
    n.known.iter().filter_map(|id| known.get(id)).map(|k| k.name).collect()
}

/// Emails stay under this size with the video attached (Gmail takes 25 MB,
/// and attachments grow by a third when sent).
pub(crate) const CLIP_MAX_BYTES: u64 = 17 * 1024 * 1024;

/// A video that goes with a message: how large at most, how long, and whether for a phone's notification (small first, and
/// H.264, which every phone plays).
#[derive(Clone, Copy)]
struct ClipFor {
    max_bytes: u64,
    secs: i64,
    phone: bool,
}

const EMAIL: ClipFor = ClipFor { max_bytes: CLIP_MAX_BYTES, secs: 60, phone: false };
/// (A phone fetches it while the notification is made, perhaps over the mobile network.)
const PHONE: ClipFor = ClipFor { max_bytes: 6 * 1024 * 1024, secs: 30, phone: true };

/// An alert's video for a phone's notification (`web/media.rs`): as `alert_clip` says.
pub(crate) async fn phone_clip(rt: &Arc<CameraRuntime>, cfg: &Config, tmp: &std::path::Path, e: &Event) -> Result<Option<Vec<u8>>> {
    let at = e.labels.iter().map(|l| e.since(l)).min().unwrap_or(e.start);
    alert_clip(rt, cfg, tmp, e, at, PHONE).await
}

/// The alert as a short video, from when what it is about came into view
/// (`at`): for email HD if it was recorded, else the sub-stream; for a phone
/// the other way round. `Err` with a reason when there is none to send;
/// `Ok(None)` when the recording isn't finished yet (try again later).
async fn alert_clip(rt: &Arc<CameraRuntime>, cfg: &Config, tmp: &std::path::Path, e: &Event, at: DateTime<Local>, to_be: ClipFor) -> Result<Option<Vec<u8>>> {
    use crate::library::ExportQuality::{Main, Sub};
    // (Each its own files: the same alert may be wanted twice at a time.)
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nr = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let ffmpeg = cfg.server.ffmpeg_path.as_str();
    let from = at - CDuration::seconds(2);
    let to = (e.end + CDuration::seconds(2)).min(from + CDuration::seconds(to_be.secs));
    let want = (to - from).num_milliseconds() as f64 / 1000.0;
    std::fs::create_dir_all(tmp)?;
    // Too large (in HD: the sub-stream; still too large), or not for every phone: made smaller.
    let mut too_big: Option<std::path::PathBuf> = None;
    let mut last_err = None;
    for quality in if to_be.phone { [Sub, Main] } else { [Main, Sub] } {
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
        let out = tmp.join(format!("alert-{}-{}-{nr}-{quality:?}.mp4", rt.cfg.id, e.id));
        let osd = cfg.display.osd_videos.then(|| crate::osd::Osd::new(&cfg.display, &rt.cfg, plan.starts.clone())).flatten();
        let gpu = if osd.is_some() { crate::ffmpeg::gpu_encoder(ffmpeg, &cfg.hardware).await } else { None };
        if let Err(err) = crate::ffmpeg::export_progress(ffmpeg, &plan.parts, &out, None, gpu.as_deref().map(|g| (&cfg.hardware, g)), osd.as_ref(), |_| {}).await {
            let _ = std::fs::remove_file(&out);
            last_err = Some(err);
            continue;
        }
        if std::fs::metadata(&out)?.len() <= to_be.max_bytes && (!to_be.phone || crate::ffmpeg::codecs(ffmpeg, &out).await.0 == "h264") {
            let bytes = std::fs::read(&out);
            let _ = std::fs::remove_file(&out);
            if let Some(b) = too_big.take() {
                let _ = std::fs::remove_file(b);
            }
            return Ok(Some(bytes?));
        }
        // Keep the smaller of the two to shrink.
        match &too_big {
            Some(b) if std::fs::metadata(b).map_or(u64::MAX, |m| m.len()) <= std::fs::metadata(&out)?.len() => {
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
    let r = crate::ffmpeg::shrink_to(ffmpeg, &big, &small, to_be.max_bytes, want).await;
    let _ = std::fs::remove_file(&big);
    let bytes = r.and_then(|()| {
        let len = std::fs::metadata(&small)?.len();
        if len > to_be.max_bytes {
            bail!("the video is too large to send ({} MB, even made smaller)", len / 1024 / 1024);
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
    cfg.address().or_else(|| Some(format!("https://{}:{}", lan_ip()?, server.https_port)))
}

fn link(cfg: &NotifyConfig, server: &crate::config::ServerConfig, e: &Event) -> Option<String> {
    Some(format!("{}/#alerts?open={}", base(cfg, server)?, e.key()))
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

/// What the camera sees now, when the alert's own picture doesn't show what came into view last. (It shows what is surest: maybe the car it
/// began with, and not the person who came later.)
pub(crate) fn picture_now(rt: &CameraRuntime, e: &Event, w: &Wanted) -> Option<crate::imgutil::Frame> {
    rt.picture_now(e, |k| e.labels.iter().any(|l| l.label == k && e.since(l) == w.newest))
}

/// Tells one channel, the phone or email, about the alerts.
struct Notifier {
    channel: Channel,
    /// When it was last told about each camera, and until when each was quiet: what came into view before that isn't told later.
    last: HashMap<String, DateTime<Local>>,
    quiet: HashMap<String, DateTime<Local>>,
    /// What was told about each alert; and those with nothing (more) to tell. (So that naming someone in one by hand, afterwards, tells nobody.)
    told: Told,
    done: Told,
    /// How many messages in a row didn't go, and when the next one may.
    failed: u32,
    retry_at: Option<Instant>,
    /// The video made last, and which alert it is of: made once, however often it has to be sent.
    video: Option<(String, Vec<u8>)>,
}

impl Notifier {
    fn new(channel: Channel) -> Self {
        Self { channel, last: HashMap::new(), quiet: HashMap::new(), told: Told::default(), done: Told::default(), failed: 0, retry_at: None, video: None }
    }

    async fn run(mut self, mgr: &Manager) {
        loop {
            tokio::time::sleep(Duration::from_secs(3)).await;
            let cfg = mgr.config();
            let ready = if self.channel == Channel::Email { cfg.notify.email.ready() } else { to_phone(&cfg.notify) };
            if ready && self.retry_at.is_none_or(|t| t <= Instant::now()) {
                self.retry_at = None;
                self.round(mgr, &cfg).await;
            }
        }
    }

    async fn round(&mut self, mgr: &Manager, cfg: &Config) {
        let n = &cfg.notify;
        let chosen = chosen_names(&mgr.known, n);
        let bits = if self.channel == Channel::Email { 4 } else { 0 };
        for rt in mgr.cameras() {
            let id = &rt.cfg.id;
            if quiet(cfg, id) {
                self.quiet.insert(id.clone(), Local::now());
                continue;
            }
            for e in rt.events.recent() {
                let (had, key) = ((e.notified >> bits) & 15, e.key());
                if had & DONE != 0 || self.done.up_to(&key).is_some() {
                    continue;
                }
                let now = Local::now();
                let s = Seen::new(mgr, cfg, &chosen, &rt, e);
                let w = wanted(n, self.channel, &s).filter(|w| self.quiet.get(id).is_none_or(|t| w.newest > *t));
                let why = warning(n, self.channel, &s, now);
                let gap = CDuration::minutes(if is_night(n, now) { n.night_gap_minutes } else { n.gap_minutes }.into());
                let new = match (next(&s, had, self.told.up_to(&key), w, why.is_some(), self.last.get(id).map(|t| *t + gap), now), w) {
                    (Next::Tell, Some(w)) => self.tell(mgr, cfg, &rt, &s, w, why.filter(|_| had & WARNED == 0)).await,
                    (Next::Finish, Some(w)) => self.finish(mgr, cfg, &rt, &s, w, why).await,
                    (Next::Nothing, w) => {
                        self.done.add(key, now);
                        // (What wasn't told isn't after a restart either.)
                        if w.is_some() { DONE } else { 0 }
                    }
                    _ => 0,
                };
                if new != 0 {
                    rt.events.edit(&s.e.id, |x| x.notified |= new << bits);
                }
                // (It didn't go: what else there is waits too.)
                if self.retry_at.is_some() {
                    return;
                }
            }
        }
    }

    /// An alert's picture, now, with the reason when it is a warning. What it was told then (0: nothing yet).
    async fn tell(&mut self, mgr: &Manager, cfg: &Config, rt: &CameraRuntime, s: &Seen, w: Wanted, why: Option<(String, DateTime<Local>)>) -> u8 {
        let (n, e) = (&cfg.notify, &s.e);
        let picture = picture_now(rt, e, &w).and_then(|f| f.jpeg(85).ok()).or_else(|| alert_picture(rt, e));
        if picture.is_none() && Local::now() - w.newest < PICTURE {
            return 0;
        }
        let head = headline(&s.names, e);
        let click = link(n, &cfg.server, e);
        // Open the alert, or snooze this camera, straight from the notification.
        let actions = base(n, &cfg.server).map(|b| {
            let l = |m| snooze_link(&mgr.data_dir, &b, &rt.cfg.id, m);
            let open = click.as_ref().map(|u| format!("view, Open alert, {u}; ")).unwrap_or_default();
            format!("{open}http, Snooze 1 hour, {}, method=POST, clear=true; http, Snooze until tomorrow, {}, method=POST, clear=true", l(60), l(until_morning()))
        });
        let msg = Message {
            title: format!("{}: {head}", rt.cfg.name),
            body: match &why {
                Some((r, at)) => format!("⚠ {r} — {}", at.format("%H:%M:%S")),
                None => format!("{head} at {}", w.newest.format("%H:%M:%S")),
            },
            tags: tags(e, why.is_some()),
            priority: if why.is_some() { 4 } else { 3 },
            click,
            picture,
            actions,
            clip: None,
        };
        if !self.send(n, e, msg).await {
            return 0;
        }
        self.told.add(e.key(), w.newest);
        if why.is_some() { TOLD | WARNED } else { TOLD }
    }

    /// The follow-up of an alert that was told, now that it is over: who it was, and in an email its video. What it was told then
    /// (0: the video isn't there yet, or it didn't go).
    async fn finish(&mut self, mgr: &Manager, cfg: &Config, rt: &Arc<CameraRuntime>, s: &Seen, w: Wanted, why: Option<(String, DateTime<Local>)>) -> u8 {
        let (n, e, key) = (&cfg.notify, &s.e, s.e.key());
        if self.channel == Channel::Email && n.email.hd_clip && self.video.as_ref().is_none_or(|(of, _)| *of != key) {
            // (The video is of a minute at most: rather of who came minutes later than of the car before them.)
            let at = if w.newest - w.first > CDuration::seconds(50) { w.newest } else { w.first };
            self.video = match alert_clip(rt, cfg, &mgr.data_dir.join("tmp"), e, at, EMAIL).await {
                Ok(Some(v)) => Some((key.clone(), v)),
                // The recording isn't in a finished file yet.
                Ok(None) if s.over.is_some_and(|t| Local::now() - t < CDuration::minutes(8)) => return 0,
                Ok(None) => None,
                Err(err) => {
                    warn!(target: "notify", alert = %key, "[{}] alert video not emailed: {err:#}", rt.cfg.name);
                    None
                }
            };
        }
        let clip = self.video.as_ref().filter(|(of, _)| *of == key).map(|(_, v)| v.clone());
        // (Told by who it was: that was said.)
        if clip.is_none() && !(n.summary && w.kind && !s.names.is_empty()) {
            return DONE;
        }
        let head = headline(&s.names, e);
        let mut body = format!("{head} at {} — {} s", w.first.format("%H:%M:%S"), (e.end - w.first).num_seconds().max(1));
        if let Some((r, _)) = &why {
            body = format!("⚠ {r}\n{body}");
        }
        if clip.is_some() {
            body += "\nThe alert's video is attached.";
        }
        let msg = Message {
            title: format!("{}: {head}", rt.cfg.name),
            body,
            tags: tags(e, why.is_some()),
            priority: 2,
            click: link(n, &cfg.server, e),
            picture: alert_picture(rt, e),
            actions: None,
            clip,
        };
        if self.send(n, e, msg).await {
            self.video = None;
            return DONE;
        }
        // (Maybe it is this message that isn't taken: the video too large for the mail server, say. The others wait for it.)
        if self.failed < 3 { 0 } else { DONE }
    }

    /// Send a message about an alert. False: it didn't go, and is tried again: after half a minute, then less and less often.
    async fn send(&mut self, n: &NotifyConfig, e: &Event, m: Message<'_>) -> bool {
        let r = send_to(n, m, self.channel == Channel::Phone, self.channel == Channel::Email, Some(e.key()), Some(e.key())).await;
        // (The phone may be told in two ways, ntfy and Home Assistant: told in one, it isn't told again.)
        if r.to.is_empty() && !r.errors.is_empty() {
            self.failed += 1;
            self.retry_at = Some(Instant::now() + Duration::from_secs(30 * self.failed.min(4) as u64));
            return false;
        }
        self.failed = 0;
        self.last.insert(e.camera.clone(), Local::now());
        true
    }
}

/// Parcels: each new decision of a camera's parcel watch that Settings →
/// Parcels asks to be told, to the channels chosen there, with the picture
/// of the spot after. Home / Away / Night, the cameras chosen and snoozing
/// apply; the "how often" gap doesn't (parcels are few).
async fn parcels(mgr: &Manager) {
    // Per camera, the decision already looked at. (Those from before GAZE started aren't news.)
    let (mut seen, started) = (HashMap::new(), Local::now());
    loop {
        tokio::time::sleep(Duration::from_secs(3)).await;
        let cfg = mgr.config();
        let n = &cfg.notify;
        for rt in mgr.cameras() {
            let Some(d) = rt.detector().and_then(|d| d.package_watch().last).filter(|d| d.at > started) else { continue };
            if seen.insert(rt.cfg.id.clone(), d.at) == Some(d.at) {
                continue;
            }
            let Some(head) = parcel_wanted(n, &d) else { continue };
            if !n.camera_told(&rt.cfg.id) || quiet(&cfg, &rt.cfg.id) {
                continue;
            }
            let e = rt.events.get(&d.event);
            let after = e.as_ref().and_then(|e| e.items.last()).and_then(|i| std::fs::read(rt.events.dir().join(&i.after)).ok());
            if n.parcels.windows && n.desktop {
                let open = e.as_ref().map_or_else(|| "#settings/parcels".into(), |e| format!("#alerts?open={}", e.key()));
                crate::desktop::tell(&mgr.data_dir, &rt.cfg.id, &rt.cfg.name, &format!("{head} at {}", clock(d.at)), &open, after.as_deref());
            }
            if (n.parcels.phone && to_phone(n)) || (n.parcels.email && n.email.ready()) {
                let body = format!("{} at {}", d.text, d.at.format("%H:%M"));
                let click = e.as_ref().and_then(|e| link(n, &cfg.server, e));
                let msg = Message { click, picture: after, ..Message::new(format!("{}: {head}", rt.cfg.name), body, "package") };
                // (Whether it went is in the log.)
                send_to(n, msg, n.parcels.phone, n.parcels.email, e.map(|e| e.key()), Some(String::new())).await;
            }
        }
    }
}

pub async fn run(mgr: Arc<Manager>) {
    tokio::join!(Notifier::new(Channel::Phone).run(&mgr), Notifier::new(Channel::Email).run(&mgr), parcels(&mgr));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notifications_say_the_time_and_the_day_when_not_today() {
        let now = Local::now();
        assert_eq!(clock(now), now.format("%H:%M").to_string());
        let before = now - CDuration::days(2);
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
        assert!(!kinds(&NotifyConfig::default(), "c", Channel::Phone)("package"));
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

    /// A time by day, some seconds after an alert began.
    fn at(s: i64) -> DateTime<Local> {
        Local::now().date_naive().and_hms_opt(12, 0, 0).unwrap().and_local_timezone(Local).earliest().unwrap() + CDuration::seconds(s)
    }

    /// An alert on camera "c": when each kind was first seen in it, and since when it is over.
    fn seen(kinds: &[(&str, i64)], over: Option<i64>) -> Seen {
        let labels: Vec<_> = kinds.iter().map(|(l, s)| serde_json::json!({"label": l, "score": 0.9, "first": at(*s)})).collect();
        let boxes: Vec<_> = kinds.iter().map(|(l, _)| serde_json::json!({"label": l, "score": 0.9, "x": 0.1, "y": 0.1, "w": 0.1, "h": 0.1})).collect();
        let e = serde_json::json!({"id": "1", "camera": "c", "start": at(0), "end": at(0), "labels": labels, "boxes": boxes});
        Seen::of(vec![], &[], (true, true), over.map(at), serde_json::from_value(e).unwrap())
    }

    #[test]
    fn your_own_things_are_named_and_hide_nobody() {
        let mut s = seen(&[("dog", 0), ("person", 1)], None);
        s.e.named = vec![crate::things::Named { name: "Rex".into(), object: "dog".into(), score: 0.9, quiet: false }];
        assert_eq!(headline(&["Rex".into()], &s.e), "Rex, Person");
        assert_eq!(headline(&["Mum".into(), "Rex".into()], &s.e), "Mum, Rex");
        // What isn't told is left out of what is asked for, and the rest is told.
        let n = NotifyConfig::default();
        let kinds = |s: &Seen| s.e.labels.iter().filter(|l| !s.hushed.contains(&l.label)).count();
        s.hushed = vec!["dog".into()];
        assert_eq!(kinds(&s), 1);
        s.hushed = vec!["dog".into(), "person".into()];
        assert!([Channel::Phone, Channel::Email].into_iter().all(|c| wanted(&n, c, &s).is_none()));
    }

    /// Faces and plates have been looked for in it, and this is who it was.
    fn looked(s: Seen, names: &[&str]) -> Seen {
        let names: Vec<String> = names.iter().map(|n| n.to_string()).collect();
        let faces = names.iter().map(|n| serde_json::from_value(serde_json::json!({"file": "f.jpg", "print": "", "name": n})).unwrap()).collect();
        Seen::of(names, &["Mum".into()], (true, true), s.over, Event { identified: true, faces, ..s.e })
    }

    #[test]
    fn who_is_told_about_what_in_plain_words() {
        let (person, car) = (seen(&[("person", 5)], Some(60)), seen(&[("truck", 5)], Some(60)));
        // Words: the kinds, or the names; never the description.
        assert_eq!((headline(&[], &person.e), headline(&[], &car.e)), ("Person".into(), "Truck".into()));
        assert_eq!(headline(&["Mum".into(), "Dad's car".into()], &car.e), "Mum, Dad's car");
        // Each channel by its own column of the table.
        let row = crate::config::ChannelKinds { phone: vec!["vehicle".into()], email: vec!["known".into()], windows: vec!["unknown".into()] };
        let n = NotifyConfig { per_camera: [("c".to_string(), row)].into(), ..Default::default() };
        let told = |s: &Seen| [Channel::Phone, Channel::Email, Channel::Windows].map(|c| wanted(&n, c, s).map(|w| (w.newest, w.kind)));
        assert_eq!(told(&car), [Some((at(5), true)), None, None]);
        // A person: nobody yet; then those told about who it was.
        assert_eq!(told(&person), [None, None, None], "faces not looked for yet");
        assert_eq!(told(&looked(person, &["Mum"])), [None, Some((at(5), false)), None]);
        let person = || seen(&[("person", 5)], Some(60));
        assert_eq!(told(&looked(person(), &["Bob"])), [None, None, None], "known, but not one of the chosen");
        assert_eq!(told(&looked(person(), &[])), [None, None, Some((at(5), false))]);
    }

    #[test]
    fn who_comes_into_view_later_is_told_too() {
        let n = NotifyConfig { objects: vec!["person".into(), "vehicle".into()], ..Default::default() };
        // An alert going on: what is seen in it; up to what of it was told, if it was; when the camera may be told about again.
        let ask = |kinds: &[(&str, i64)], told: Option<i64>, again: Option<i64>, now: i64| {
            let s = seen(kinds, None);
            next(&s, told.map_or(0, |_| TOLD), told.map(at), wanted(&n, Channel::Phone, &s), false, again.map(at), at(now))
        };
        // Only motion; then a person, nine minutes after the alert began with it.
        assert_eq!(ask(&[], None, None, 500), Next::Wait);
        assert_eq!(ask(&[("person", 540)], None, None, 542), Next::Tell);
        // Told about a car, and then not for five minutes. Someone two minutes later: not told, nor afterwards. Six minutes later: told.
        assert_eq!(ask(&[("vehicle", 0)], Some(0), Some(302), 5), Next::Wait);
        assert_eq!(ask(&[("vehicle", 0), ("person", 120)], Some(0), Some(302), 122), Next::Wait);
        assert_eq!(ask(&[("vehicle", 0), ("person", 120)], Some(0), Some(302), 303), Next::Wait);
        assert_eq!(ask(&[("vehicle", 0), ("person", 360)], Some(0), Some(302), 362), Next::Tell);
        // The same when that car came too soon after another alert to be told.
        assert_eq!(ask(&[("vehicle", 0)], None, Some(240), 2), Next::Wait);
        assert_eq!(ask(&[("vehicle", 0), ("person", 250)], None, Some(240), 252), Next::Tell);
        // "0 = every alert" is not one message for each thing in it; nor one after the other when the clock is set back.
        assert_eq!(ask(&[("person", 0)], None, Some(-1), 2), Next::Tell);
        assert_eq!(ask(&[("person", 0), ("vehicle", 4)], Some(0), Some(2), 5), Next::Wait);
        assert_eq!(ask(&[("person", 0)], Some(0), Some(-300), -299), Next::Wait);
        // After a restart: not twice, and nothing old.
        let s = seen(&[("person", 0)], None);
        assert_eq!(next(&s, TOLD, None, wanted(&n, Channel::Phone, &s), false, None, at(20)), Next::Wait);
        assert_eq!(ask(&[("person", 0)], None, None, 200), Next::Wait);
    }

    #[test]
    fn an_alert_ends_with_who_it_was_or_with_nothing() {
        let n = NotifyConfig { objects: vec!["vehicle".into()], known: vec!["k1".into()], ..Default::default() };
        let ask = |s: &Seen, had: u8, again: Option<i64>, now: i64| next(s, had, Some(at(0)), wanted(&n, Channel::Phone, s), false, again.map(at), at(now));
        // Told; over; faces and plates looked for, or not for a long time.
        let car = || seen(&[("vehicle", 0)], Some(150));
        assert_eq!(ask(&car(), TOLD, Some(302), 160), Next::Wait);
        assert_eq!(ask(&looked(car(), &[]), TOLD, Some(302), 170), Next::Finish);
        assert_eq!(ask(&car(), TOLD, Some(302), 150 + 301), Next::Finish);
        // Not told, as another alert was a minute before.
        assert_eq!(ask(&looked(car(), &[]), 0, Some(240), 170), Next::Nothing);
        // A person isn't ticked: only a chosen one is told, once that is known, however late, unless the camera was told about just before.
        let person = || seen(&[("person", 0)], Some(150));
        assert_eq!(ask(&person(), 0, None, 160), Next::Wait);
        assert_eq!(ask(&looked(person(), &[]), 0, None, 170), Next::Nothing);
        assert_eq!(ask(&looked(person(), &["Mum"]), 0, None, 700), Next::Tell);
        assert_eq!(ask(&looked(person(), &["Mum"]), 0, Some(240), 700), Next::Tell);
        assert_eq!(ask(&looked(person(), &["Mum"]), 0, Some(900), 700), Next::Nothing);
        assert_eq!(ask(&looked(person(), &["Mum"]), TOLD, Some(1002), 1100), Next::Finish, "once");
    }

    #[test]
    fn warnings_go_at_once_and_once() {
        let n = NotifyConfig { objects: vec!["person".into()], ..Default::default() };
        let mut s = seen(&[("person", 0)], None);
        let ask = |s: &Seen, had: u8, now: i64| {
            let why = warning(&n, Channel::Phone, s, at(now));
            next(s, had, Some(at(0)), wanted(&n, Channel::Phone, s), why.is_some(), Some(at(302)), at(now))
        };
        assert_eq!(ask(&s, TOLD, 60), Next::Wait);
        // Loitering, within the wait and after the alert's first message.
        s.e.notes = vec!["Person in Porch".into(), "Person loitering in Porch (60 s+)".into()];
        assert_eq!(warning(&n, Channel::Phone, &s, at(63)), Some(("Person loitering in Porch (60 s+)".into(), at(63))));
        assert_eq!(ask(&s, TOLD, 63), Next::Tell);
        assert_eq!(ask(&s, TOLD | WARNED, 66), Next::Wait);
        // Not about what isn't told on this camera.
        let dog = Seen { e: Event { notes: s.e.notes.clone(), ..seen(&[("dog", 0)], None).e }, ..seen(&[], None) };
        assert_eq!(ask(&dog, 0, 63), Next::Wait);
        // People at night, by when they came.
        let night = NotifyConfig { night_from: "12:05".into(), night_to: "13:00".into(), ..n.clone() };
        assert_eq!(warning(&night, Channel::Phone, &seen(&[("person", 200)], None), at(400)), None);
        assert_eq!(warning(&night, Channel::Phone, &seen(&[("person", 350)], None), at(400)), Some(("Person at night".into(), at(350))));
        assert_eq!(warning(&night, Channel::Phone, &seen(&[("dog", 350)], None), at(400)), None);
    }

    #[test]
    fn every_channel_switched_on_gets_notifications() {
        let email = crate::config::EmailConfig { enabled: true, host: "smtp.example.com".into(), to: "a@example.com".into(), ..Default::default() };
        // Email alone, with the phone switched off: delivered.
        let n = NotifyConfig { enabled: false, topic: "gaze-x".into(), email, ..Default::default() };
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
