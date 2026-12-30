//! Email notifications (Settings → Notifications → Email): the same message
//! as the ntfy push, sent through an SMTP server, with "GAZE: " before every
//! subject, from "GAZE <address>" and signed "Sent by GAZE". The alert picture is attached, and after the alert its HD video
//! (`EmailConfig::hd_clip`). Nothing here touches recording; a mail server that is down only
//! loses the email (the error shows on the Notifications page).
//!
//! **Collected** (`EmailConfig::collect_minutes`, so a mail server isn't
//! flooded): an email notification waits in `nvr-data/mail-queue/`
//! (`queue.json`, with its picture and video beside it, so a restart loses
//! nothing), and once the first has waited that long everything that came in
//! goes out in one email (`run_collected`): at most one email per period, and
//! none waits longer. A follow-up about the same alert (who it was, its video)
//! takes the place of the first message. Warnings (priority 4 and up), tests and
//! the daily report go at once (`collects`); the phone and Windows never wait.

use crate::clock::{DateTime, Local};
use crate::config::{Channel, EmailConfig};
use crate::notify::Message;
use crate::sync::MutexExt;
use anyhow::{Context, Result, bail};
use lettre::message::{Attachment, Mailbox, MessageBuilder, MultiPart, SinglePart, header::ContentType};
use lettre::transport::smtp::authentication::Credentials;
use lettre::{AsyncSmtpTransport, AsyncTransport, Tokio1Executor};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tracing::{info, warn};

/// `X-Priority: 1`: mail programs mark the message as urgent.
#[derive(Clone)]
struct XPriority;

impl lettre::message::header::Header for XPriority {
    fn name() -> lettre::message::header::HeaderName {
        lettre::message::header::HeaderName::new_from_ascii_str("X-Priority")
    }
    fn parse(_: &str) -> std::result::Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        Ok(XPriority)
    }
    fn display(&self) -> lettre::message::header::HeaderValue {
        lettre::message::header::HeaderValue::new(Self::name(), "1 (Highest)".to_string())
    }
}

fn mailbox(s: &str) -> Result<Mailbox> {
    s.trim().parse().with_context(|| format!("\"{}\" is not a valid email address", s.trim()))
}

/// Build the email (separate from sending so it can be tested).
pub fn build(cfg: &EmailConfig, m: &Message<'_>) -> Result<lettre::Message> {
    build_to(cfg, m, &cfg.recipients())
}

/// From, to, subject and (for a warning) the urgent mark, as every email has them.
fn head(cfg: &EmailConfig, to: &[String], subject: String, urgent: bool) -> Result<MessageBuilder> {
    let from = if cfg.from.trim().is_empty() { &cfg.username } else { &cfg.from };
    if from.trim().is_empty() {
        bail!("enter a From address");
    }
    // Shown as from "GAZE" unless the From address has a name of its own.
    let mut from = mailbox(from)?;
    if from.name.as_deref().is_none_or(|n| n.trim().is_empty()) {
        from.name = Some("GAZE".into());
    }
    let mut b = lettre::Message::builder().from(from).subject(subject);
    if to.is_empty() {
        bail!("enter who to send it to");
    }
    for r in to {
        b = b.to(mailbox(r)?);
    }
    if urgent {
        b = b.header(XPriority);
    }
    Ok(b)
}

/// The same email to other addresses (Share → Email: who the user typed).
pub fn build_to(cfg: &EmailConfig, m: &Message<'_>, to: &[String]) -> Result<lettre::Message> {
    let b = head(cfg, to, subject(m), m.priority >= 4)?;
    let mut text = m.body.clone();
    if let Some(c) = &m.click {
        text.push_str(&format!("\n\nOpen in GAZE: {c}"));
    }
    text.push_str("\n\n— Sent by GAZE, your video recorder");
    let text = SinglePart::builder().header(ContentType::TEXT_PLAIN).body(text);
    let msg = if m.picture.is_none() && m.clip.is_none() {
        b.singlepart(text)
    } else {
        let mut parts = MultiPart::mixed().singlepart(text);
        if let Some(p) = &m.picture {
            parts = parts.singlepart(Attachment::new("alert.jpg".to_string()).body(p.clone(), "image/jpeg".parse().unwrap()));
        }
        if let Some(c) = &m.clip {
            parts = parts.singlepart(Attachment::new("alert.mp4".to_string()).body(c.clone(), "video/mp4".parse().unwrap()));
        }
        b.multipart(parts)
    };
    msg.context("could not build the email")
}

/// Every subject starts with "GAZE: ", so a mail filter can sort them.
fn subject(m: &Message<'_>) -> String {
    // No line breaks in a header.
    let t = m.title.replace(['\r', '\n'], " ");
    if m.priority >= 4 { format!("GAZE: ⚠ {t}") } else { format!("GAZE: {t}") }
}

pub async fn send(cfg: &EmailConfig, m: &Message<'_>) -> Result<()> {
    send_email(cfg, build(cfg, m)?).await
}

/// Send to the addresses given instead of the notification recipients.
pub async fn send_to(cfg: &EmailConfig, m: &Message<'_>, to: &[String]) -> Result<()> {
    send_email(cfg, build_to(cfg, m, to)?).await
}

async fn send_email(cfg: &EmailConfig, email: lettre::Message) -> Result<()> {
    let host = cfg.host.trim();
    let mut t = match cfg.security.as_str() {
        "tls" => AsyncSmtpTransport::<Tokio1Executor>::relay(host),
        "none" => Ok(AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(host)),
        _ => AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(host),
    }
    .with_context(|| format!("cannot use the mail server \"{host}\""))?
    .port(cfg.port)
    .timeout(Some(Duration::from_secs(30)));
    if !cfg.username.trim().is_empty() {
        t = t.credentials(Credentials::new(cfg.username.trim().to_string(), cfg.password.clone()));
    }
    t.build().send(email).await.with_context(|| format!("sending through {host}:{}", cfg.port))?;
    Ok(())
}

// ---------- collected into one email ----------

static QUEUE_DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
/// Held while the queue is read and rewritten.
static QUEUE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
/// Most notifications kept waiting; beyond it the oldest go (and are counted).
const QUEUE_MAX: usize = 300;
/// The collected email's attachments stay under an alert video's own limit
/// (Gmail takes 25 MB, and attachments grow by a third when sent); videos
/// beyond it aren't kept waiting either.
const ROOM: usize = crate::notify::CLIP_MAX_BYTES as usize;

/// Where collected notifications wait (`nvr-data/mail-queue`), set at start.
pub fn init(data_dir: &Path) {
    let _ = QUEUE_DIR.set(data_dir.join("mail-queue"));
}

/// The notifications waiting for the collected email.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Queue {
    items: Vec<Waiting>,
    /// How many older ones went to make room (`QUEUE_MAX`).
    #[serde(default)]
    dropped: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Waiting {
    /// Names its picture (`<id>.jpg`) and video (`<id>.mp4`) in the queue folder.
    id: u64,
    /// Counts the times a later message took this one's place, so one that
    /// changes while the email is being sent isn't taken out unsent.
    #[serde(default)]
    rev: u32,
    /// When the first message about it came.
    at: DateTime<Local>,
    title: String,
    body: String,
    priority: u8,
    #[serde(default)]
    click: Option<String>,
    /// A later message with the same key (the alert it is about) takes this one's place.
    #[serde(default)]
    key: String,
    #[serde(default)]
    picture: bool,
    #[serde(default)]
    clip: bool,
    /// It had a video, but the videos already waiting filled the email.
    #[serde(default)]
    clip_left: bool,
}

/// Does this email wait for the collected one? Only with a period set, and
/// never a warning (priority 4 and up).
pub fn collects(cfg: &EmailConfig, m: &Message<'_>) -> bool {
    cfg.collect_minutes > 0 && m.priority < 4 && QUEUE_DIR.get().is_some()
}

fn read_queue(dir: &Path) -> Queue {
    crate::sync::read_json(&dir.join("queue.json")).unwrap_or_default()
}

fn write_queue(dir: &Path, q: &Queue) -> Result<()> {
    crate::sync::write_atomic(&dir.join("queue.json"), &serde_json::to_vec(q)?)?;
    Ok(())
}

fn file(dir: &Path, w: &Waiting, ext: &str) -> PathBuf {
    dir.join(format!("{}.{ext}", w.id))
}

fn remove_files(dir: &Path, w: &Waiting) {
    let _ = std::fs::remove_file(file(dir, w, "jpg"));
    let _ = std::fs::remove_file(file(dir, w, "mp4"));
}

/// Keep a message for the next collected email. `key` ("<camera>~<alert>",
/// or empty): a later message with the same key takes its place, keeping
/// the time of the first.
pub fn collect(m: &Message<'_>, key: &str) -> Result<()> {
    let dir = QUEUE_DIR.get().context("collecting emails isn't set up")?;
    collect_in(dir, m, key, Local::now())
}

fn collect_in(dir: &Path, m: &Message<'_>, key: &str, now: DateTime<Local>) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    let _one = QUEUE_LOCK.locked();
    let mut q = read_queue(dir);
    let i = match q.items.iter().position(|w| !key.is_empty() && w.key == key) {
        Some(i) => {
            q.items[i].rev += 1;
            i
        }
        None => {
            let id = q.items.iter().map(|w| w.id + 1).max().unwrap_or(0).max(now.timestamp_millis().max(0) as u64);
            let w = Waiting {
                id,
                rev: 0,
                at: now,
                title: String::new(),
                body: String::new(),
                priority: 0,
                click: None,
                key: key.to_string(),
                picture: false,
                clip: false,
                clip_left: false,
            };
            q.items.push(w);
            q.items.len() - 1
        }
    };
    let clips: usize = q.items.iter().enumerate().filter(|(j, w)| *j != i && w.clip).map(|(_, w)| std::fs::metadata(file(dir, w, "mp4")).map_or(0, |f| f.len() as usize)).sum();
    let w = &mut q.items[i];
    w.title = m.title.clone();
    w.body = m.body.clone();
    w.priority = w.priority.max(m.priority);
    if m.click.is_some() {
        w.click = m.click.clone();
    }
    if let Some(p) = &m.picture {
        crate::sync::write_atomic(&file(dir, w, "jpg"), p)?;
        w.picture = true;
    }
    if let Some(c) = &m.clip {
        if clips + c.len() <= ROOM {
            crate::sync::write_atomic(&file(dir, w, "mp4"), c)?;
            w.clip = true;
            w.clip_left = false;
        } else if !w.clip {
            w.clip_left = true;
        }
    }
    while q.items.len() > QUEUE_MAX {
        let old = q.items.remove(0);
        remove_files(dir, &old);
        q.dropped += 1;
    }
    write_queue(dir, &q)
}

/// A message about the alert went at once (a warning): the one waiting for it isn't needed.
pub fn forget(key: &str) {
    if let Some(dir) = QUEUE_DIR.get() {
        forget_in(dir, key);
    }
}

fn forget_in(dir: &Path, key: &str) {
    if key.is_empty() {
        return;
    }
    let _one = QUEUE_LOCK.locked();
    let mut q = read_queue(dir);
    let before = q.items.len();
    q.items.retain(|w| {
        let same = w.key == key;
        if same {
            remove_files(dir, w);
        }
        !same
    });
    if q.items.len() != before {
        let _ = write_queue(dir, &q);
    }
}

/// A name for an attachment: its number, what it is and when ("03 Front Door Person 14-02.jpg").
fn attachment_name(n: usize, w: &Waiting, ext: &str) -> String {
    let what: String = w.title.chars().map(|c| if c.is_alphanumeric() || c == '-' { c } else { ' ' }).collect();
    let what: String = what.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(40).collect();
    format!("{n:02} {what} {}.{ext}", w.at.format("%H-%M"))
}

/// The one email for everything collected. A message alone goes as it would
/// have; several are listed in order, their pictures attached with the same
/// numbers, then their videos, while the email stays under `ROOM`. Without
/// `attach` (the mail server refused it with them), text only.
fn build_collected(cfg: &EmailConfig, dir: &Path, q: &Queue, attach: bool) -> Result<lettre::Message> {
    let read = |w: &Waiting, ext: &str| if attach { std::fs::read(file(dir, w, ext)).ok() } else { None };
    if let ([w], 0) = (q.items.as_slice(), q.dropped) {
        let mut body = w.body.clone();
        if w.clip_left || !attach {
            body = body.lines().filter(|l| !l.contains("video is attached")).collect::<Vec<_>>().join("\n");
        }
        if !attach && (w.picture || w.clip) {
            body.push_str("\n(Its picture and video were left out: the mail server refused the email with them.)");
        }
        let m = Message {
            title: w.title.clone(),
            body,
            tags: "",
            priority: w.priority,
            click: w.click.clone(),
            picture: if w.picture { read(w, "jpg") } else { None },
            actions: None,
            clip: if w.clip { read(w, "mp4") } else { None },
        };
        return build(cfg, &m);
    }
    let (Some(first), Some(last)) = (q.items.first(), q.items.last()) else { bail!("nothing collected") };
    let n = q.items.len() + q.dropped;
    let when = crate::notify::clock;
    let span = if when(first.at) == when(last.at) { format!("at {}", when(first.at)) } else { format!("from {} to {}", when(first.at), when(last.at)) };
    let urgent = q.items.iter().any(|w| w.priority >= 4);
    let b = head(cfg, &cfg.recipients(), format!("GAZE: {}{n} notifications {span}", if urgent { "⚠ " } else { "" }), urgent)?;
    // Pictures first, in order, then videos, while there is room.
    let mut room = ROOM;
    let mut files: Vec<(String, Vec<u8>, &str)> = Vec::new();
    let mut pictured = std::collections::HashSet::new();
    for (i, w) in q.items.iter().enumerate().filter(|(_, w)| w.picture) {
        if let Some(p) = read(w, "jpg").filter(|p| p.len() <= room) {
            room -= p.len();
            pictured.insert(w.id);
            files.push((attachment_name(i + 1, w, "jpg"), p, "image/jpeg"));
        }
    }
    let mut filmed = std::collections::HashSet::new();
    for (i, w) in q.items.iter().enumerate().filter(|(_, w)| w.clip) {
        if let Some(c) = read(w, "mp4").filter(|c| c.len() <= room) {
            room -= c.len();
            filmed.insert(w.id);
            files.push((attachment_name(i + 1, w, "mp4"), c, "video/mp4"));
        }
    }
    let mut text = format!("{n} notifications {span}:\n");
    if !attach {
        text.push_str("(The pictures and videos were left out: the mail server refused the email with them. Open the alerts in GAZE.)\n");
    }
    for (i, w) in q.items.iter().enumerate() {
        text.push_str(&format!("\n{}. {}  {}\n", i + 1, when(w.at), w.title.replace(['\r', '\n'], " ")));
        for l in w.body.lines().filter(|l| !l.contains("video is attached")) {
            text.push_str(&format!("   {l}\n"));
        }
        if filmed.contains(&w.id) {
            text.push_str("   Its video is attached.\n");
        } else if w.clip || w.clip_left {
            text.push_str("   Its video didn't fit in this email: open the alert in GAZE.\n");
        }
        if w.picture && !pictured.contains(&w.id) {
            text.push_str("   Its picture didn't fit in this email.\n");
        }
        if let Some(c) = &w.click {
            text.push_str(&format!("   Open in GAZE: {c}\n"));
        }
    }
    if q.dropped > 0 {
        text.push_str(&format!("\n…and {} earlier notification(s), not listed: too many waited at once.\n", q.dropped));
    }
    if !files.is_empty() {
        text.push_str("\nThe pictures are attached, numbered as above.\n");
    }
    text.push_str(&format!("\n— Sent by GAZE, your video recorder: notifications collected for {}", period(cfg.collect_minutes)));
    let text = SinglePart::builder().header(ContentType::TEXT_PLAIN).body(text);
    let msg = if files.is_empty() {
        b.singlepart(text)
    } else {
        let mut parts = MultiPart::mixed().singlepart(text);
        for (name, body, kind) in files {
            parts = parts.singlepart(Attachment::new(name).body(body, kind.parse().unwrap()));
        }
        b.multipart(parts)
    };
    msg.context("could not build the email")
}

/// The mail server refused the email for good (a 5xx answer), not "try later".
fn refused(e: &anyhow::Error) -> bool {
    e.chain().any(|c| c.downcast_ref::<lettre::transport::smtp::Error>().is_some_and(|s| s.is_permanent()))
}

/// "30 minutes", "2 hours", "a day".
fn period(minutes: u32) -> String {
    match minutes {
        1440 => "a day".into(),
        m if m >= 60 && m % 60 == 0 => format!("{} hour{}", m / 60, if m == 60 { "" } else { "s" }),
        m => format!("{m} minutes"),
    }
}

/// Send what was collected: once the first has waited `collect_minutes` (at
/// once if collecting was switched off since), all in one email; a failed
/// send is tried again 5 minutes later. Switching email off drops what waits.
pub async fn run_collected(email: impl Fn() -> EmailConfig) {
    let Some(dir) = QUEUE_DIR.get() else { return };
    let mut retry_at: Option<std::time::Instant> = None;
    loop {
        tokio::time::sleep(Duration::from_secs(20)).await;
        if retry_at.is_some_and(|t| t > std::time::Instant::now()) {
            continue;
        }
        let cfg = email();
        match send_collected(dir, &cfg, Local::now()).await {
            Ok(Some(n)) => {
                info!(target: "notify", "emailed {n} collected notification(s) in one email to {}", cfg.to.trim());
                crate::notify::went(Channel::Email, &Ok(()));
                retry_at = None;
            }
            Ok(None) => {}
            Err(e) => {
                let why = crate::oswhy::whole(&e);
                warn!(target: "notify", "the collected email was not sent: {why} — trying again in 5 minutes");
                crate::notify::went(Channel::Email, &Err(why));
                retry_at = Some(std::time::Instant::now() + Duration::from_secs(300));
            }
        }
    }
}

/// One look at the queue: the email, if it is due (Some: how many it held).
async fn send_collected(dir: &Path, cfg: &EmailConfig, now: DateTime<Local>) -> Result<Option<usize>> {
    let q = {
        let _one = QUEUE_LOCK.locked();
        read_queue(dir)
    };
    let Some(first) = q.items.iter().map(|w| w.at).min() else { return Ok(None) };
    if !cfg.ready() {
        let _one = QUEUE_LOCK.locked();
        let q = read_queue(dir);
        q.items.iter().for_each(|w| remove_files(dir, w));
        write_queue(dir, &Queue::default())?;
        info!(target: "notify", "email is switched off: {} collected notification(s) not emailed", q.items.len());
        return Ok(None);
    }
    if cfg.collect_minutes > 0 && now - first < crate::clock::Duration::minutes(cfg.collect_minutes.into()) {
        return Ok(None);
    }
    if let Err(e) = send_email(cfg, build_collected(cfg, dir, &q, true)?).await {
        // Refused for good (too large for this server, say): once more as
        // text only, so one email can't hold up every one after it.
        if !refused(&e) {
            return Err(e);
        }
        warn!(target: "notify", "the mail server refused the collected email ({}); sending it without its pictures and videos", crate::oswhy::whole(&e));
        send_email(cfg, build_collected(cfg, dir, &q, false)?).await?;
    }
    // What was sent goes; what came in or changed meanwhile waits for the next.
    let _one = QUEUE_LOCK.locked();
    let mut now_q = read_queue(dir);
    let sent: std::collections::HashSet<(u64, u32)> = q.items.iter().map(|w| (w.id, w.rev)).collect();
    now_q.items.retain(|w| {
        let gone = sent.contains(&(w.id, w.rev));
        if gone {
            remove_files(dir, w);
        }
        !gone
    });
    now_q.dropped = now_q.dropped.saturating_sub(q.dropped);
    write_queue(dir, &now_q)?;
    Ok(Some(q.items.len() + q.dropped))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(priority: u8, picture: bool) -> Message<'static> {
        Message {
            title: "Front Door: Person\nsecond line".into(),
            body: "A person, 12 s".into(),
            tags: "",
            priority,
            click: Some("http://pc:8080/#a".into()),
            picture: picture.then(|| vec![0xff, 0xd8, 0xff]),
            actions: None,
            clip: None,
        }
    }

    fn cfg() -> EmailConfig {
        EmailConfig { enabled: true, host: "smtp.example.com".into(), username: "me@example.com".into(), to: "a@example.com, b@example.com;".into(), ..Default::default() }
    }

    #[test]
    fn shared_email_goes_to_who_was_typed_with_its_video() {
        let m = Message { clip: Some(vec![0, 0, 0, 0x20]), ..msg(3, true) };
        let raw = String::from_utf8_lossy(&build_to(&cfg(), &m, &["friend@example.com".into()]).unwrap().formatted()).to_string();
        assert!(raw.contains("To: friend@example.com") && !raw.contains("a@example.com"), "{raw}");
        assert!(raw.contains("alert.jpg") && raw.contains("alert.mp4"));
        assert!(build_to(&cfg(), &m, &[]).is_err(), "nobody to send to");
    }

    #[test]
    fn recipients_split_on_commas_and_semicolons() {
        assert_eq!(cfg().recipients(), vec!["a@example.com", "b@example.com"]);
        assert!(cfg().ready());
        assert!(!EmailConfig { enabled: false, ..cfg() }.ready());
        assert!(!EmailConfig { to: " , ".into(), ..cfg() }.ready());
    }

    #[test]
    fn builds_a_message_with_picture_and_safe_subject() {
        let e = build(&cfg(), &msg(3, true)).unwrap();
        let raw = String::from_utf8_lossy(&e.formatted()).to_string();
        assert!(raw.contains("multipart/mixed") && raw.contains("alert.jpg"));
        assert!(raw.contains("a@example.com") && raw.contains("b@example.com"));
        assert!(!raw.lines().any(|l| l.starts_with("second line")), "a line break in the title must not start a new header/body line");
        assert!(!raw.contains("X-Priority"));
        // Says it's from GAZE: the sender's name, the subject and the last line.
        assert!(raw.lines().any(|l| l.starts_with("From: GAZE <")), "{raw}");
        assert!(raw.contains("Subject: GAZE: ") && raw.contains("Sent by GAZE"));
        let named = EmailConfig { from: "Home Cameras <cams@example.com>".into(), ..cfg() };
        assert!(String::from_utf8_lossy(&build(&named, &msg(3, false)).unwrap().formatted()).contains("From: \"Home Cameras\" <cams@example.com>"));
        let hi = String::from_utf8_lossy(&build(&cfg(), &msg(5, false)).unwrap().formatted()).to_string();
        assert!(hi.contains("X-Priority") && !hi.contains("multipart/mixed"));
        let clip = Message { clip: Some(vec![0, 0, 0, 24]), ..msg(3, true) };
        let raw = String::from_utf8_lossy(&build(&cfg(), &clip).unwrap().formatted()).to_string();
        assert!(raw.contains("alert.jpg") && raw.contains("alert.mp4") && raw.contains("video/mp4"));
    }

    #[test]
    fn bad_addresses_are_refused_with_a_clear_message() {
        let c = EmailConfig { to: "not-an-address".into(), ..cfg() };
        assert!(build(&c, &msg(3, false)).unwrap_err().to_string().contains("not a valid email address"));
        let c = EmailConfig { username: String::new(), from: String::new(), ..cfg() };
        assert!(build(&c, &msg(3, false)).unwrap_err().to_string().contains("From"));
    }

    fn queue_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("gaze-mailq-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn at(h: u32, m: u32) -> DateTime<Local> {
        use crate::clock::TimeZone;
        Local.with_ymd_and_hms(2026, 12, 14, h, m, 0).unwrap()
    }

    #[test]
    fn collected_messages_wait_and_a_follow_up_takes_the_first_ones_place() {
        let dir = queue_dir("merge");
        let first = Message { title: "Front Door: Person".into(), body: "Person at 14:02:10".into(), ..msg(3, true) };
        collect_in(&dir, &first, "front~1", at(14, 2)).unwrap();
        collect_in(&dir, &Message { title: "Gate is now open".into(), body: "Gate is now open at 14:05".into(), ..msg(3, false) }, "", at(14, 5)).unwrap();
        // The follow-up: who it was, and the video.
        let later =
            Message { title: "Front Door: Sam".into(), body: "Sam at 14:02:10 — 12 s\nThe alert's video is attached.".into(), clip: Some(vec![0, 0, 0, 24]), ..msg(2, true) };
        collect_in(&dir, &later, "front~1", at(14, 9)).unwrap();
        let q = read_queue(&dir);
        assert_eq!(q.items.len(), 2, "the follow-up replaced the first message: {q:?}");
        let w = &q.items[0];
        assert_eq!((w.title.as_str(), w.at, w.rev, w.priority), ("Front Door: Sam", at(14, 2), 1, 3), "kept the first time and the higher priority");
        assert!(w.picture && w.clip && file(&dir, w, "mp4").exists() && file(&dir, w, "jpg").exists());
        assert!(!q.items[1].picture && q.items[1].key.is_empty());
        // Messages without a key never replace each other.
        collect_in(&dir, &Message { title: "Gate is now shut".into(), ..msg(3, false) }, "", at(14, 10)).unwrap();
        assert_eq!(read_queue(&dir).items.len(), 3);
        // A warning about the alert went at once: its waiting message goes, files and all.
        forget_in(&dir, "front~1");
        let q = read_queue(&dir);
        assert_eq!(q.items.len(), 2);
        assert!(!dir.join(format!("{}.mp4", w.id)).exists() && !dir.join(format!("{}.jpg", w.id)).exists());
        forget_in(&dir, "");
        assert_eq!(read_queue(&dir).items.len(), 2, "an empty key forgets nothing");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The email as text, its long lines joined again (quoted-printable breaks them).
    fn shown(e: lettre::Message) -> String {
        String::from_utf8_lossy(&e.formatted()).replace("=\r\n", "")
    }

    #[test]
    fn the_collected_email_lists_everything_with_numbered_pictures() {
        let dir = queue_dir("build");
        let c = EmailConfig { collect_minutes: 30, ..cfg() };
        collect_in(
            &dir,
            &Message { title: "Front Door: Person".into(), body: "Person at 14:02:10\nThe alert's video is attached.".into(), clip: Some(vec![0, 0, 0, 24]), ..msg(3, true) },
            "front~1",
            at(14, 2),
        )
        .unwrap();
        collect_in(&dir, &Message { title: "Garage: Car".into(), body: "Car at 14:20:00".into(), ..msg(3, true) }, "garage~7", at(14, 20)).unwrap();
        collect_in(&dir, &Message { title: "Gate is now open".into(), body: "Gate is now open at 14:31".into(), click: None, ..msg(3, false) }, "", at(14, 31)).unwrap();
        let mut q = read_queue(&dir);
        q.dropped = 2;
        let raw = shown(build_collected(&c, &dir, &q, true).unwrap());
        let span = format!("from {} to {}", crate::notify::clock(at(14, 2)), crate::notify::clock(at(14, 31)));
        assert!(raw.contains(&format!("Subject: GAZE: 5 notifications {span}")), "{raw}");
        assert!(raw.contains("1. ") && raw.contains("2. ") && raw.contains("3. ") && raw.contains("Gate is now open at 14:31"), "{raw}");
        assert!(raw.contains("01 Front Door Person 14-02.jpg") && raw.contains("01 Front Door Person 14-02.mp4") && raw.contains("02 Garage Car 14-20.jpg"), "{raw}");
        assert!(raw.contains("Its video is attached.") && !raw.contains("The alert's video is attached."), "{raw}");
        assert!(raw.contains("Open in GAZE: http://pc:8080/#a") && raw.contains("and 2 earlier notification(s)") && raw.contains("collected for 30 minutes"), "{raw}");
        assert!(!raw.contains("X-Priority"), "nothing urgent waits");
        // A video the waiting ones had no room for: said so, not "attached".
        q.items[0].clip = false;
        q.items[0].clip_left = true;
        let raw = shown(build_collected(&c, &dir, &q, true).unwrap());
        assert!(raw.contains("Its video didn't fit in this email") && !raw.contains(".mp4"), "{raw}");
        // One alone goes as it would have.
        let one = Queue { items: vec![q.items[1].clone()], dropped: 0 };
        let raw = shown(build_collected(&c, &dir, &one, true).unwrap());
        assert!(raw.contains("Subject: GAZE: Garage: Car") && raw.contains("alert.jpg") && raw.contains("Car at 14:20:00"), "{raw}");
        assert!(build_collected(&c, &dir, &Queue::default(), true).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn videos_waiting_stay_within_one_email() {
        let dir = queue_dir("room");
        let big = vec![0u8; ROOM - 10];
        collect_in(&dir, &Message { clip: Some(big), ..msg(3, false) }, "a~1", at(9, 0)).unwrap();
        collect_in(&dir, &Message { clip: Some(vec![0u8; 100]), ..msg(3, false) }, "a~2", at(9, 1)).unwrap();
        let q = read_queue(&dir);
        assert!(q.items[0].clip && !q.items[0].clip_left);
        assert!(!q.items[1].clip && q.items[1].clip_left, "no room left for a second video: {q:?}");
        assert!(!file(&dir, &q.items[1], "mp4").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn periods_read_naturally() {
        assert_eq!(period(15), "15 minutes");
        assert_eq!(period(60), "1 hour");
        assert_eq!(period(360), "6 hours");
        assert_eq!(period(1440), "a day");
        assert_eq!(period(90), "90 minutes");
    }

    /// A throw-away SMTP server on localhost: its port, and what arrived
    /// (no TLS: security "none").
    async fn fake_smtp() -> (u16, tokio::task::JoinHandle<String>) {
        let (port, server) = fake_smtp_answering(vec!["250 queued"]).await;
        (port, tokio::spawn(async move { server.await.unwrap().remove(0) }))
    }

    /// The same, answering each email in turn as `ends` says (a connection
    /// per email), until all have had their answer: every email it was sent.
    async fn fake_smtp_answering(ends: Vec<&'static str>) -> (u16, tokio::task::JoinHandle<Vec<String>>) {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let mut all = Vec::new();
            while all.len() < ends.len() {
                let (sock, _) = l.accept().await.unwrap();
                let (r, mut w) = sock.into_split();
                let mut r = BufReader::new(r);
                w.write_all(b"220 test ESMTP\r\n").await.unwrap();
                let (mut got, mut data, mut line) = (String::new(), false, String::new());
                loop {
                    line.clear();
                    if r.read_line(&mut line).await.unwrap_or(0) == 0 {
                        break;
                    }
                    if data {
                        if line == ".\r\n" {
                            data = false;
                            let end = ends.get(all.len()).copied().unwrap_or("250 queued");
                            all.push(std::mem::take(&mut got));
                            w.write_all(format!("{end}\r\n").as_bytes()).await.unwrap();
                        } else {
                            got.push_str(&line);
                        }
                        continue;
                    }
                    let up = line.to_uppercase();
                    let reply: &[u8] = if up.starts_with("EHLO") {
                        b"250 test\r\n"
                    } else if up.starts_with("DATA") {
                        data = true;
                        b"354 go\r\n"
                    } else if up.starts_with("QUIT") {
                        let _ = w.write_all(b"221 bye\r\n").await;
                        break;
                    } else {
                        b"250 ok\r\n"
                    };
                    if w.write_all(reply).await.is_err() {
                        break;
                    }
                }
            }
            all
        });
        (port, server)
    }

    /// The fake server takes the message and we read back what arrived.
    #[tokio::test]
    async fn delivers_through_a_real_smtp_conversation() {
        let (port, server) = fake_smtp().await;
        let c = EmailConfig { host: "127.0.0.1".into(), port, security: "none".into(), username: String::new(), from: "me@example.com".into(), ..cfg() };
        send(&c, &msg(3, true)).await.unwrap();
        let got = server.await.unwrap();
        assert!(got.contains("Subject: GAZE: Front Door: Person second line"), "{got}");
        assert!(got.contains("A person, 12 s") && got.contains("alert.jpg"), "{got}");
    }

    /// The collected email goes once the first has waited long enough, and
    /// what it held leaves the queue.
    #[tokio::test]
    async fn collected_notifications_go_in_one_email_when_due() {
        let dir = queue_dir("round");
        collect_in(&dir, &Message { title: "Front Door: Person".into(), body: "Person at 14:02:10".into(), ..msg(3, true) }, "front~1", at(14, 2)).unwrap();
        collect_in(&dir, &Message { title: "Garage: Car".into(), body: "Car at 14:20:00".into(), ..msg(3, false) }, "garage~7", at(14, 20)).unwrap();
        let (port, server) = fake_smtp().await;
        let c = EmailConfig { host: "127.0.0.1".into(), port, security: "none".into(), username: String::new(), from: "me@example.com".into(), collect_minutes: 30, ..cfg() };
        assert_eq!(send_collected(&dir, &c, at(14, 25)).await.unwrap(), None, "the first has waited 23 minutes of 30");
        assert_eq!(read_queue(&dir).items.len(), 2);
        assert_eq!(send_collected(&dir, &c, at(14, 32)).await.unwrap(), Some(2));
        let got = server.await.unwrap().replace("=\r\n", "");
        assert!(got.contains("Subject: GAZE: 2 notifications") && got.contains("Person at 14:02:10") && got.contains("Car at 14:20:00"), "{got}");
        assert!(got.contains("01 Front Door Person 14-02.jpg"), "{got}");
        let q = read_queue(&dir);
        assert!(q.items.is_empty() && std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).all(|e| e.file_name() == "queue.json"), "sent, so gone: {q:?}");
        assert_eq!(send_collected(&dir, &c, at(15, 0)).await.unwrap(), None, "nothing waits");
        // A server that refuses it for good (too large, say): sent again as text only.
        collect_in(&dir, &Message { title: "Front Door: Person".into(), body: "Person at 15:00:00".into(), ..msg(3, true) }, "front~2", at(15, 0)).unwrap();
        collect_in(&dir, &Message { title: "Garage: Car".into(), body: "Car at 15:05:00".into(), ..msg(3, true) }, "garage~8", at(15, 5)).unwrap();
        let (port, server) = fake_smtp_answering(vec!["552 message too large", "250 queued"]).await;
        assert_eq!(send_collected(&dir, &EmailConfig { port, ..c.clone() }, at(15, 40)).await.unwrap(), Some(2));
        let got = server.await.unwrap();
        assert!(got[0].contains("01 Front Door Person 15-00.jpg") && !got[1].contains(".jpg"), "{got:?}");
        assert!(got[1].replace("=\r\n", "").contains("The pictures and videos were left out") && got[1].contains("Car at 15:05:00"), "{got:?}");
        assert!(read_queue(&dir).items.is_empty());
        // "Try later" (4xx): kept for the next try.
        collect_in(&dir, &msg(3, false), "", at(15, 41)).unwrap();
        let (port, _server) = fake_smtp_answering(vec!["451 try again later"]).await;
        assert!(send_collected(&dir, &EmailConfig { port, ..c.clone() }, at(16, 30)).await.is_err());
        assert_eq!(read_queue(&dir).items.len(), 1);
        // Email switched off: what waits is dropped, not sent later.
        assert_eq!(send_collected(&dir, &EmailConfig { enabled: false, ..c }, at(16, 40)).await.unwrap(), None);
        assert!(read_queue(&dir).items.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
