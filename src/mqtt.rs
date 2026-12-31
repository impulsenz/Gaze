//! MQTT, for Home Assistant and other home automation (Settings → Smart
//! home). Per camera: motion, each watched object as an on/off sensor (on
//! while it is in the picture, moving or not: inview.rs), whether the camera
//! is online, its picture about once a second, the latest alert as JSON and
//! its picture. With `mqtt.notify`, what goes to the phone (notify.rs) goes
//! out here too, for an automation that hands it to the Home Assistant app.
//! The Home / Away / Night mode can be read and switched. With Home
//! Assistant discovery on, everything appears in Home Assistant by itself.
//!
//! Topics (prefix "gaze" by default):
//!   gaze/available                  online / offline
//!   gaze/mode, gaze/mode/set        home / away / night
//!   gaze/presence/set               home / not_home: someone is home or not
//!                                   (switches Home / Away, presence.rs)
//!   gaze/system                     JSON: how busy the computer is and how
//!                                   full and healthy its drives are
//!   gaze/notify                     JSON of each phone notification: title,
//!                                   message, url, tag, urgent, camera (the
//!                                   `gaze` attribute of its alert picture)
//!   gaze/event/set                  something happened (`mqtt.events`): its name, "Garage
//!                                   door opened". The cameras chosen for it make an alert
//!   gaze/<camera>/who               who is in the picture now, by face (inface.rs): "Anna",
//!                                   "Unknown person", "Someone" (no face seen) or "Nobody"
//!   gaze/<camera>/who/attributes    JSON: people [names], count
//!   gaze/<camera>/unknown           ON / OFF: somebody is there whose face GAZE doesn't know
//!   gaze/<camera>/parcel            ON / OFF: a parcel is on the package spot
//!   gaze/<camera>/parcel/attributes JSON: since
//!   gaze/<camera>/sound/<kind>      ON / OFF: this sound is heard (glass, alarm … `sound::KINDS`)
//!   gaze/<camera>/siren, …/set      ON / OFF (cameras with two-way audio)
//!   gaze/<camera>/private, …/set    ON / OFF: neither shown nor recorded. It is ON too while
//!                                   the mode makes the camera private; OFF doesn't undo that
//!   gaze/<camera>/live              the picture now (JPEG)
//!   gaze/<camera>/motion            ON / OFF
//!   gaze/<camera>/<object>          ON / OFF (person, car, …)
//!   gaze/<camera>/<object>/count    how many are in the picture now
//!   gaze/<camera>/plate             the number plates in the picture now
//!                                   ("ABC123, XYZ789"), or "No plate"
//!   gaze/<camera>/plate/attributes  JSON: count, plates [{plate, name}]
//!   gaze/<camera>/online            ON / OFF
//!   gaze/<camera>/event             JSON of each new alert
//!   gaze/<camera>/snapshot          the alert's picture (JPEG)
//!   gaze/<camera>/snapshot/attributes  JSON: gaze, "<prefix>/<camera>"
//!   gaze/<camera>/say               text for the camera's speaker to say
//!                                   (cameras with two-way audio)
//!   gaze/<camera>/say/state         what it is saying, "" when done
//!   gaze/<camera>/say/phrase        the same when it is a ready phrase, else "None"
//!   gaze/<camera>/say/attributes    JSON: last, result ("said" or why not), at
//!   gaze/<camera>/ptz/set           move it: left, right, up, down, zoom_in,
//!                                   zoom_out, stop, home, {"preset": "Gate"},
//!                                   {"pan": 0.5, "seconds": 2} … (`ptz_auto::parse`)
//!   gaze/<camera>/ptz/preset        the preset it was last sent to, or "None"
//!   gaze/<camera>/ptz/roam, …/follow  ON / OFF
//!   gaze/<camera>/up_since          when the camera itself last started, if it
//!                                   says so over ONVIF, else "None" (camup.rs)
//!   gaze/<camera>/stats             JSON: what Insights counts for it, today
//!                                   and over 7 days (camstats.rs)
//!   gaze/<camera>/state/<name>      a learned state's label (open, closed …)
//!   gaze/<camera>/state/<name>/attributes  JSON: score, since, checked
//!   gaze/<camera>/state/<name>/check       anything: look now

use crate::config::CameraConfig;
use crate::events::Told;
use crate::manager::Manager;
use crate::sync::MutexExt;
use rumqttc::{AsyncClient, Event, LastWill, MqttOptions, Packet, QoS};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tracing::{info, warn};

/// How the connection is going, for the settings page.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct Status {
    pub connected: bool,
    pub error: Option<String>,
}
static STATUS: Mutex<Option<Status>> = Mutex::new(None);
pub fn status() -> Status {
    STATUS.locked().clone().unwrap_or_default()
}
fn set_status(connected: bool, error: Option<String>) {
    *STATUS.locked() = Some(Status { connected, error });
}

/// Is MQTT switched on? (The detector then keeps an eye on still pictures too.)
pub fn on() -> bool {
    ON.load(Relaxed)
}
/// Do phone notifications go out here too?
pub fn tells() -> bool {
    TELLS.load(Relaxed)
}
/// Are plates to be read while the vehicle is there (inplate.rs)?
pub fn plates() -> bool {
    PLATES.load(Relaxed)
}
/// Are faces to be read while the person is there (inface.rs)?
pub fn faces() -> bool {
    FACES.load(Relaxed)
}
static ON: AtomicBool = AtomicBool::new(false);
static PLATES: AtomicBool = AtomicBool::new(false);
static FACES: AtomicBool = AtomicBool::new(false);
static TELLS: AtomicBool = AtomicBool::new(false);
fn set_wanted(cfg: &crate::config::MqttConfig) -> bool {
    let on = cfg.enabled && !cfg.host.trim().is_empty();
    ON.store(on, Relaxed);
    TELLS.store(on && cfg.notify, Relaxed);
    PLATES.store(on && cfg.plates, Relaxed);
    FACES.store(on && cfg.faces, Relaxed);
    on
}

/// Notifications to send (`tell`), oldest first.
static TO_TELL: Mutex<Vec<(Instant, serde_json::Value)>> = Mutex::new(Vec::new());
/// One that couldn't be sent for this long is news no more.
const TELL_WITHIN: Duration = Duration::from_secs(600);

/// A phone notification, for `<prefix>/notify`. `alert`: "<camera>~<alert id>", or "".
pub fn tell(m: &crate::notify::Message, alert: &str) {
    let mut q = TO_TELL.locked();
    if q.len() >= 50 {
        q.remove(0);
    }
    q.push((Instant::now(), message(m, alert)));
}

/// (`camera` is only the camera here; `send_told` puts the prefix before it.)
fn message(m: &crate::notify::Message, alert: &str) -> serde_json::Value {
    json!({
        "title": crate::notify::phone_title(&m.title), "message": m.body, "url": m.click.as_deref().unwrap_or_default(),
        "tag": alert, "urgent": m.priority >= 4, "camera": alert.split_once('~').map(|(c, _)| slug(c)).unwrap_or_default(),
    })
}

/// Sends what `tell` kept. After `publish_state`, so an alert's picture is there before its message.
async fn send_told(client: &AsyncClient, p: &str) {
    let todo = std::mem::take(&mut *TO_TELL.locked());
    for (at, mut v) in todo.into_iter().filter(|(at, _)| at.elapsed() < TELL_WITHIN) {
        if let Some(c) = v["camera"].as_str().filter(|c| !c.is_empty()) {
            v["camera"] = json!(format!("{p}/{c}"));
        }
        if client.publish(format!("{p}/notify"), QoS::AtLeastOnce, false, v.to_string()).await.is_err() {
            TO_TELL.locked().push((at, v));
            return;
        }
    }
}

/// Each camera's picture now, when it is a new one. Dropped, not queued, when the broker is slow.
async fn send_live(mgr: &Manager, client: &AsyncClient, p: &str, last: &mut HashMap<String, usize>) {
    let mut todo = Vec::new();
    for rt in mgr.cameras() {
        let Some(f) = rt.detector().and_then(|d| d.latest_frame()) else { continue };
        let which = Arc::as_ptr(&f.rgb) as usize;
        if last.insert(rt.cfg.id.clone(), which) != Some(which) {
            todo.push((format!("{p}/{}/live", slug(&rt.cfg.id)), f));
        }
    }
    let made = tokio::task::spawn_blocking(move || todo.into_iter().filter_map(|(t, f)| Some((t, f.jpeg(75).ok()?))).collect::<Vec<_>>()).await;
    for (t, jpg) in made.unwrap_or_default() {
        let _ = client.try_publish(t, QoS::AtMostOnce, false, jpg);
    }
}

/// What a camera is saying for Home Assistant, and how it went.
#[derive(Default, Clone)]
struct Saying {
    /// Texts being said or waiting their turn.
    waiting: usize,
    now: String,
    last: Option<serde_json::Value>,
}
static SAYING: Mutex<Option<HashMap<String, Saying>>> = Mutex::new(None);
/// An automation gone wild doesn't keep a camera talking for hours: more than this many waiting are refused.
const SAY_WAITING: usize = 5;

fn saying<T>(camera: &str, f: impl FnOnce(&mut Saying) -> T) -> T {
    f(SAYING.locked().get_or_insert_with(HashMap::new).entry(camera.to_string()).or_default())
}

/// The camera a `<prefix>/<camera><end>` topic names.
fn camera_of<'a>(cameras: &'a [CameraConfig], p: &str, topic: &str, end: &str) -> Option<&'a CameraConfig> {
    let id = topic.strip_prefix(p)?.strip_prefix('/')?.strip_suffix(end)?;
    cameras.iter().find(|c| c.enabled && slug(&c.id) == id)
}

/// The camera a `<prefix>/<camera>/say` topic names, if it can talk.
fn camera_to_talk<'a>(cameras: &'a [CameraConfig], p: &str, topic: &str) -> Option<&'a CameraConfig> {
    camera_of(cameras, p, topic, "/say").filter(|c| c.talk)
}

/// Home Assistant moves a camera (`ptz_auto::ask`).
fn move_camera(mgr: &Arc<Manager>, p: &str, topic: &str, text: &str) {
    let cfg = mgr.config();
    let Some(cam) = camera_of(&cfg.cameras, p, topic, "/ptz/set").filter(|c| c.ptz.enabled) else {
        return warn!("MQTT: {topic}: there is no such camera, or its pan / tilt / zoom is off");
    };
    let Some(what) = crate::ptz_auto::parse(text) else {
        return warn!("[{}] MQTT: {:?} isn't something this camera's movement understands", cam.name, text.chars().take(100).collect::<String>());
    };
    let (mgr, id, name) = (mgr.clone(), cam.id.clone(), cam.name.clone());
    tokio::spawn(async move {
        info!("[{name}] {what:?} (MQTT)");
        if let Err(e) = crate::ptz_auto::ask(&mgr, &id, what).await {
            warn!("[{name}] MQTT: the camera couldn't be moved: {e:#}");
        }
    });
}

/// A switch's message.
fn on_off(text: &str) -> Option<bool> {
    match text.trim().to_ascii_lowercase().as_str() {
        "on" | "true" | "1" => Some(true),
        "off" | "false" | "0" => Some(false),
        _ => None,
    }
}

/// Home Assistant starts or stops a camera's siren (`siren::sound`: for the time set on the Voice page).
fn siren(mgr: &Arc<Manager>, p: &str, topic: &str, text: &str) {
    let cfg = mgr.config();
    let Some(cam) = camera_of(&cfg.cameras, p, topic, "/siren/set").filter(|c| c.talk).cloned() else {
        return warn!("MQTT: {topic}: there is no such camera, or its two-way audio is off");
    };
    match on_off(text) {
        // (Asked for again while it sounds: it goes on.)
        Some(true) if crate::siren::is_running(&cam.id) => {}
        Some(true) => {
            let mgr = mgr.clone();
            tokio::spawn(async move {
                let name = cam.name.clone();
                if let Err(e) = crate::siren::sound(mgr, cam, "Home Assistant (MQTT)".into()).await {
                    warn!("[{name}] MQTT: the siren couldn't be sounded: {e:#}");
                }
            });
        }
        Some(false) => {
            if crate::siren::is_running(&cam.id) {
                info!("[{}] siren stopped by Home Assistant (MQTT)", cam.name);
            }
            crate::siren::stop(&cam.id);
        }
        None => warn!("[{}] MQTT: the siren is switched with ON or OFF", cam.name),
    }
}

/// Home Assistant switches a camera to private, or back.
async fn private(mgr: &Arc<Manager>, p: &str, topic: &str, text: &str) {
    let cfg = mgr.config();
    let Some(cam) = camera_of(&cfg.cameras, p, topic, "/private/set") else {
        return warn!("MQTT: {topic}: there is no such camera");
    };
    let Some(on) = on_off(text) else {
        return warn!("[{}] MQTT: private is switched with ON or OFF", cam.name);
    };
    if let Err(e) = mgr.set_private(&cam.id, on, "Home Assistant").await {
        return warn!("[{}] MQTT: private couldn't be switched: {e:#}", cam.name);
    }
    if !on && cam.use_in(cfg.mode_now()) == "private" {
        info!("[{}] MQTT: it stays private: that is what it does in the mode {} (camera window → Recording)", cam.name, cfg.mode_now());
    }
}

/// Home Assistant tells that something happened: an alert on each camera chosen for it.
fn happened(mgr: &Arc<Manager>, text: &str) {
    let cfg = mgr.config();
    let Some(e) = cfg.mqtt.event(text) else {
        return warn!("MQTT: “{}” is none of the events under Settings → Smart home → Home Assistant events", text.chars().take(100).collect::<String>());
    };
    info!("Home Assistant: {}", e.name);
    for cam in cfg.cameras.iter().filter(|c| e.cameras.contains(&c.id)) {
        match mgr.camera(&cam.id).and_then(|rt| rt.detector()).filter(|d| d.sees()) {
            Some(d) => d.external("event", &format!("{}{}", crate::events::TOLD_EVENT, e.name), false),
            None => warn!("[{}] no alert for “{}”: the camera is off, private or offline, or motion and AI detection are both off", cam.name, e.name),
        }
    }
}

/// A camera's presets as Home Assistant's list has them (each name once), and the one it was last sent to.
fn presets(k: &crate::ptz_auto::Known) -> (Vec<String>, String) {
    let name = |p: &crate::onvif::Preset| if p.name.trim().is_empty() { p.token.clone() } else { p.name.trim().to_string() };
    let mut out: Vec<String> = Vec::new();
    for n in k.presets.iter().map(name) {
        if !out.contains(&n) {
            out.push(n);
        }
    }
    let at = k.presets.iter().find(|p| !k.at.is_empty() && p.token == k.at).map_or_else(|| "None".to_string(), name);
    (out, at)
}

/// Home Assistant has a camera say something, after what it is already saying (`siren::say` keeps the order).
fn say(mgr: &Arc<Manager>, p: &str, topic: &str, text: &str) {
    let text = text.trim().to_string();
    let cfg = mgr.config();
    let Some(cam) = camera_to_talk(&cfg.cameras, p, topic).cloned() else {
        return warn!("MQTT: {topic}: there is no such camera, or its two-way audio is off");
    };
    if text.is_empty() {
        return;
    }
    let taken = saying(&cam.id, |s| {
        let room = s.waiting < SAY_WAITING;
        if room {
            s.waiting += 1;
            s.now = text.clone();
        }
        room
    });
    if !taken {
        return warn!("[{}] MQTT: not said, {SAY_WAITING} texts are waiting already", cam.name);
    }
    let mgr = mgr.clone();
    tokio::spawn(async move {
        let r = crate::siren::say(&mgr, &cam, &text, "Home Assistant (MQTT)").await;
        if let Err(e) = &r {
            warn!("[{}] MQTT: couldn't say what Home Assistant asked for: {e:#}", cam.name);
        }
        saying(&cam.id, |s| {
            s.waiting -= 1;
            if s.waiting == 0 {
                s.now.clear();
            }
            s.last = Some(json!({"last": text, "result": r.map_or_else(|e| format!("{e:#}"), |_| "said".into()), "at": crate::clock::Local::now().to_rfc3339()}));
        });
    });
}

/// The ends of the topics on which GAZE is told to do something (all but `/event/set`: after a camera's name).
const DOES: [&str; 5] = ["/say", "/ptz/set", "/siren/set", "/private/set", "/event/set"];

/// How often the computer's readings go out.
const SYSTEM_EVERY: Duration = Duration::from_secs(30);

/// The computer GAZE runs on, for `<prefix>/system`.
fn system(mgr: &Arc<Manager>, cfg: &crate::config::Config) -> serde_json::Value {
    let pct = |v: f32| v.round() as i64;
    let load = mgr.monitor.average(SYSTEM_EVERY.as_secs() as i64);
    let disks: serde_json::Map<String, serde_json::Value> = crate::web::all_disks(mgr, cfg).iter().filter_map(|d| Some((slug(d["label"].as_str()?), room(d)))).collect();
    let drives: serde_json::Map<String, serde_json::Value> = crate::smart::overview()
        .drives
        .iter()
        .map(|d| (slug(&d.name), json!({"health": d.health, "temperature": d.temperature_c, "model": d.model, "problems": d.problems})))
        .collect();
    json!({
        "cpu": load.map(|l| pct(l.0)), "gaze_cpu": load.map(|l| pct(l.1)), "memory": load.map(|l| pct(l.2)), "gpu": load.and_then(|l| l.3).map(pct),
        "gpu_temperature": mgr.monitor.current().gpu_temp.map(pct), "has_gpu": mgr.monitor.current().gpu_source.is_some(), "disks": disks, "drives": drives,
    })
}

/// A drive's room as Home Assistant gets it (nulls: it can't be read now).
fn room(d: &serde_json::Value) -> serde_json::Value {
    let gb = |k: &str| d[k].as_f64().map(|b| (b / 1e8).round() / 10.0);
    let used = d["free"].as_f64().zip(d["total"].as_f64()).filter(|(_, t)| *t > 0.0).map(|(f, t)| ((1.0 - f / t) * 1000.0).round() / 10.0);
    json!({"free_gb": gb("free"), "total_gb": gb("total"), "used": used})
}

/// What there is to read in `system`: Home Assistant is told anew when that changes (a graphics card's first reading, a
/// backup drive). (key, name, where in the JSON, its unit, device class and icon)
type Reading = (String, String, String, &'static str, &'static str, &'static str);
fn readings(v: &serde_json::Value) -> Vec<Reading> {
    let mut out: Vec<Reading> = Vec::new();
    for (k, name, unit, class, icon) in [
        ("cpu", "CPU", "%", "", "mdi:cpu-64-bit"),
        ("gaze_cpu", "CPU used by GAZE", "%", "", "mdi:cpu-64-bit"),
        ("memory", "Memory", "%", "", "mdi:memory"),
        ("gpu", "GPU", "%", "", "mdi:expansion-card"),
        ("gpu_temperature", "GPU temperature", "°C", "temperature", ""),
    ] {
        if !k.starts_with("gpu") || !v[k].is_null() || (k == "gpu" && v["has_gpu"] == true) {
            out.push((k.into(), name.into(), k.into(), unit, class, icon));
        }
    }
    for k in v["disks"].as_object().into_iter().flat_map(|m| m.keys()) {
        let name = crate::notify::cap(&k.replace('_', " "));
        out.push((format!("{k}_free"), format!("{name} free space"), format!("disks.{k}.free_gb"), "GB", "data_size", "mdi:harddisk"));
        out.push((format!("{k}_used"), format!("{name} drive used"), format!("disks.{k}.used"), "%", "", "mdi:harddisk"));
    }
    for (k, d) in v["drives"].as_object().into_iter().flatten() {
        let what = d["model"].as_str().filter(|m| !m.trim().is_empty()).unwrap_or(k);
        out.push((format!("drive_{k}_health"), format!("Drive health {what}"), format!("drives['{k}'].health"), "", "", "mdi:harddisk-plus"));
        if !d["temperature"].is_null() {
            out.push((format!("drive_{k}_temperature"), format!("Drive temperature {what}"), format!("drives['{k}'].temperature"), "°C", "temperature", ""));
        }
    }
    out
}

/// The sounds a camera listens for (ids of `sound::KINDS`).
fn sounds(cam: &CameraConfig) -> impl Iterator<Item = &'static str> {
    crate::sound::KINDS.iter().map(|k| k.0).filter(move |k| cam.sound.enabled && cam.sound.kinds.iter().any(|w| w == k))
}

/// The ready phrases as Home Assistant's list has them: each once.
fn phrases(cfg: &crate::config::Config) -> Vec<&str> {
    let mut out: Vec<&str> = Vec::new();
    for p in cfg.tts.phrases.iter().map(|p| p.trim()).filter(|p| !p.is_empty()) {
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

/// An event's name as Home Assistant's identifiers can hold it, in any alphabet: "Garage door" → "garage_door", "Tür" → "txfcr".
pub fn event_key(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim().to_lowercase().chars() {
        match c {
            _ if c.is_ascii_alphanumeric() => out.push(c),
            _ if c.is_ascii() => out.push('_'),
            _ => out += &format!("x{:x}", c as u32),
        }
    }
    out
}

fn slug(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' }).collect()
}

/// Runs for as long as GAZE does; (re)connects when the settings change.
pub async fn run(mgr: Arc<Manager>) {
    // Discovery topics last announced: what is gone since is taken out, also when the settings changed.
    let mut announced: HashSet<String> = HashSet::new();
    loop {
        let cfg = mgr.config().mqtt;
        if !set_wanted(&cfg) {
            set_status(false, None);
            tokio::time::sleep(Duration::from_secs(5)).await;
            continue;
        }
        session(&mgr, &cfg, &mut announced).await;
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

async fn session(mgr: &Arc<Manager>, cfg: &crate::config::MqttConfig, announced: &mut HashSet<String>) {
    let p = cfg.prefix.trim().trim_matches('/').to_string();
    let p = if p.is_empty() { "gaze".to_string() } else { p };
    let mut o = MqttOptions::new(format!("gaze-{}", std::process::id()), cfg.host.trim(), cfg.port);
    o.set_keep_alive(Duration::from_secs(30));
    o.set_max_packet_size(8 * 1024 * 1024, 8 * 1024 * 1024);
    o.set_last_will(LastWill::new(format!("{p}/available"), "offline", QoS::AtLeastOnce, true));
    if !cfg.username.is_empty() {
        o.set_credentials(cfg.username.clone(), cfg.password.clone());
    }
    let (client, mut events) = AsyncClient::new(o, 64);
    let started = cfg.clone();
    // Connection events (and mode commands) on their own task.
    let (tx, mut cmds) = tokio::sync::mpsc::channel::<Result<String, String>>(16);
    let set_topic = format!("{p}/mode/set");
    let presence_topic = format!("{p}/presence/set");
    let pfx = format!("{p}/");
    let pump = tokio::spawn(async move {
        loop {
            match events.poll().await {
                Ok(Event::Incoming(Packet::ConnAck(_))) => {
                    let _ = tx.send(Ok(String::new())).await;
                }
                // Who is home: passed on as "presence:<word>".
                Ok(Event::Incoming(Packet::Publish(m))) if m.topic == presence_topic => {
                    let _ = tx.send(Ok(format!("presence:{}", String::from_utf8_lossy(&m.payload).trim()))).await;
                }
                Ok(Event::Incoming(Packet::Publish(m))) if m.topic == set_topic => {
                    let _ = tx.send(Ok(String::from_utf8_lossy(&m.payload).trim().to_lowercase())).await;
                }
                // Something to do (say this, move, sound the siren …), passed on as "do:<topic>" and the text on the next lines. (Not one the
                // broker had kept: that would be done again at every connection.)
                Ok(Event::Incoming(Packet::Publish(m))) if m.topic.starts_with(&pfx) && DOES.iter().any(|t| m.topic.ends_with(t)) => {
                    if m.retain {
                        warn!("MQTT: {}: a kept (retained) message isn't acted on; send it without \"retain\"", m.topic);
                    } else {
                        let _ = tx.send(Ok(format!("do:{}\n{}", m.topic, String::from_utf8_lossy(&m.payload)))).await;
                    }
                }
                // "Check now" on a learned state: passed on as its topic.
                Ok(Event::Incoming(Packet::Publish(m))) if m.topic.starts_with(&pfx) && m.topic.ends_with("/check") => {
                    let _ = tx.send(Ok(m.topic.clone())).await;
                }
                Ok(_) => {}
                Err(e) => {
                    let _ = tx.send(Err(e.to_string())).await;
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
            }
        }
    });
    let mut connected = false;
    let mut why = String::new();
    // Last published values, to send only changes.
    let mut sent: HashMap<String, String> = HashMap::new();
    // (Alerts from before this start aren't news.)
    let mut told = Told::default();
    for rt in mgr.cameras() {
        rt.events.recent().iter().filter(|e| e.thumb.is_some()).for_each(|e| _ = told.add(e.key(), e.start));
    }
    let mut first = true;
    let mut live: HashMap<String, usize> = HashMap::new();
    // Counted once a minute.
    let mut stats_at: Option<Instant> = None;
    // What the learned states and the rest were when discovery was last sent.
    let mut states_sig = String::new();
    let mut system_at: Option<Instant> = None;
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    loop {
        tokio::select! {
            c = cmds.recv() => match c {
                Some(Ok(cmd)) if cmd.is_empty() => {
                    // (Re)connected: announce, subscribe, send everything again.
                    connected = true;
                    set_status(true, None);
                    info!("MQTT: connected to {}:{}", started.host, started.port);
                    sent.clear();
                    let _ = client.publish(format!("{p}/available"), QoS::AtLeastOnce, true, "online").await;
                    let _ = client.subscribe(format!("{p}/mode/set"), QoS::AtLeastOnce).await;
                    let _ = client.subscribe(format!("{p}/presence/set"), QoS::AtLeastOnce).await;
                    let _ = client.subscribe(format!("{p}/+/state/+/check"), QoS::AtLeastOnce).await;
                    for t in DOES {
                        let camera = if t == "/event/set" { "" } else { "/+" };
                        let _ = client.subscribe(format!("{p}{camera}{t}"), QoS::AtLeastOnce).await;
                    }
                    if started.discovery {
                        *announced = discovery(mgr, &client, &p, announced).await;
                        states_sig = states_signature(mgr);
                    }
                }
                Some(Ok(cmd)) if cmd.starts_with("presence:") => {
                    let word = &cmd["presence:".len()..];
                    match crate::presence::parse(word) {
                        Some(home) => crate::presence::report(mgr, "Home Assistant (MQTT)", home).await,
                        None => warn!("MQTT presence: {word:?} isn't home or not_home"),
                    }
                }
                Some(Ok(cmd)) if cmd.starts_with("do:") => match cmd["do:".len()..].split_once('\n') {
                    Some((topic, text)) if topic.ends_with("/say") => say(mgr, &p, topic, text),
                    Some((topic, text)) if topic.ends_with("/siren/set") => siren(mgr, &p, topic, text),
                    Some((topic, text)) if topic.ends_with("/private/set") => private(mgr, &p, topic, text).await,
                    Some((topic, text)) if topic.ends_with("/event/set") => happened(mgr, text),
                    Some((topic, text)) => move_camera(mgr, &p, topic, text),
                    None => {}
                },
                Some(Ok(cmd)) if cmd.ends_with("/check") => {
                    if let Some(st) = state_for_topic(mgr, &p, &cmd) {
                        info!("learned states: {} checked now (MQTT)", st.name);
                        mgr.states.check_now(&st.id);
                    }
                }
                Some(Ok(cmd)) => {
                    match mgr.set_mode(&cmd).await {
                        Ok(()) => info!("mode: {cmd} (MQTT)"),
                        Err(e) => warn!("MQTT: {e:#}"),
                    }
                }
                Some(Err(e)) => {
                    let e = crate::oswhy::explained(&e).into_owned();
                    if connected || first || e != why {
                        warn!("MQTT: {}:{}: {e}", started.host, started.port);
                    }
                    connected = false;
                    first = false;
                    why = e.clone();
                    set_status(false, Some(e));
                }
                None => break,
            },
            _ = tick.tick() => {
                // Settings changed: start again with the new ones.
                if mgr.config().mqtt != started { break; }
                if !connected { continue; }
                // A learned state or a ready phrase added, renamed or removed, a camera that can talk now: announce again.
                if started.discovery {
                    let sig = states_signature(mgr);
                    if sig != states_sig {
                        *announced = discovery(mgr, &client, &p, announced).await;
                        states_sig = sig;
                    }
                }
                publish_state(mgr, &client, &p, &mut sent, &mut told).await;
                if system_at.is_none_or(|t| t.elapsed() >= SYSTEM_EVERY) || !sent.contains_key(&format!("{p}/system")) {
                    system_at = Some(Instant::now());
                    put(&client, &mut sent, format!("{p}/system"), system(mgr, &mgr.config()).to_string()).await;
                }
                if stats_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(60)) || first_time(&sent, &p) {
                    stats_at = Some(Instant::now());
                    for (id, v) in stats(mgr).await {
                        put(&client, &mut sent, format!("{p}/{id}/stats"), v).await;
                    }
                }
                send_told(&client, &p).await;
                if started.live {
                    send_live(mgr, &client, &p, &mut live).await;
                }
            }
        }
    }
    let _ = client.publish(format!("{p}/available"), QoS::AtLeastOnce, true, "offline").await;
    let _ = client.disconnect().await;
    pump.abort();
}

/// Nothing counted has been sent over this connection yet.
fn first_time(sent: &HashMap<String, String>, p: &str) -> bool {
    !sent.keys().any(|t| t.starts_with(p) && t.ends_with("/stats"))
}

/// Every camera's figures (camstats.rs), counted away from the async threads.
async fn stats(mgr: &Arc<Manager>) -> Vec<(String, String)> {
    let m = mgr.clone();
    let count = move || {
        let now = crate::clock::Local::now();
        let states = m.states.all();
        let one = |rt: &Arc<crate::manager::CameraRuntime>| {
            let mine: Vec<_> = states.iter().filter(|s| s.camera == rt.cfg.id).map(|s| (s.clone(), m.states.history(&s.id))).collect();
            let v = crate::camstats::figures(rt.events.between(now - crate::clock::Duration::days(8), now), &mine, now, |p| m.known.match_plate(p));
            (slug(&rt.cfg.id), v.to_string())
        };
        m.cameras().iter().map(one).collect()
    };
    tokio::task::spawn_blocking(count).await.unwrap_or_default()
}

async fn put(client: &AsyncClient, sent: &mut HashMap<String, String>, topic: String, value: String) {
    if sent.get(&topic) == Some(&value) {
        return;
    }
    if client.publish(topic.clone(), QoS::AtLeastOnce, true, value.clone()).await.is_ok() {
        sent.insert(topic, value);
    }
}

async fn publish_state(mgr: &Arc<Manager>, client: &AsyncClient, p: &str, sent: &mut HashMap<String, String>, told: &mut Told) {
    let cfg = mgr.config();
    put(client, sent, format!("{p}/mode"), cfg.mode_now().to_string()).await;
    for rt in mgr.cameras() {
        let id = slug(&rt.cfg.id);
        let onoff = |b: bool| if b { "ON" } else { "OFF" }.to_string();
        let online = rt.relay_main.status().state == crate::relay::RelayState::Connected;
        put(client, sent, format!("{p}/{id}/online"), onoff(online)).await;
        // (Home Assistant takes "None" as not known.)
        put(client, sent, format!("{p}/{id}/up_since"), crate::camup::since(&rt.cfg.id).map_or("None".into(), |t| t.to_rfc3339())).await;
        let st = rt.detector().map(|d| d.status());
        let (motion, labels): (bool, Vec<String>) = match &st {
            Some(s) => (s.motion || s.event_active, s.active_labels.iter().map(|l| l.label.clone()).collect()),
            None => (false, Vec::new()),
        };
        put(client, sent, format!("{p}/{id}/motion"), onoff(motion)).await;
        for o in &rt.cfg.detect.objects {
            // In an alert going on (also what only the camera reported), or in the picture, moving or not.
            let on = st.as_ref().is_some_and(|s| (s.event_active && labels.contains(o)) || s.in_view.contains_key(o));
            let n = st.as_ref().and_then(|s| s.in_view.get(o).copied()).unwrap_or(0);
            // (Without the AI only the camera's own report is known: at least one.)
            let n = if on && !rt.cfg.detect.ai { 1 } else { n };
            put(client, sent, format!("{p}/{id}/{}/count", slug(o)), n.to_string()).await;
            put(client, sent, format!("{p}/{id}/{}", slug(o)), onoff(on)).await;
        }
        if cfg.mqtt.plates && crate::inplate::reads(&cfg, &rt.cfg) {
            let now = rt.detector().map(|d| d.plates.locked().now()).unwrap_or_default();
            let named: Vec<_> = now.iter().map(|t| json!({"plate": t, "name": mgr.known.match_plate(t)})).collect();
            put(client, sent, format!("{p}/{id}/plate/attributes"), json!({"count": now.len(), "plates": named}).to_string()).await;
            put(client, sent, format!("{p}/{id}/plate"), if now.is_empty() { "No plate".into() } else { now.join(", ") }).await;
        }
        if cfg.mqtt.faces && crate::inface::reads(&cfg, &rt.cfg) {
            let count = st.as_ref().and_then(|s| s.in_view.get("person").copied()).unwrap_or(0);
            // (Without a detector, as while the camera is private, nobody is seen.)
            let (who, names, unknown) = rt.detector().map_or_else(
                || ("Nobody".to_string(), Vec::new(), false),
                |d| {
                    let f = d.faces.locked();
                    (f.who(count), f.names(), count > 0 && f.unknown())
                },
            );
            put(client, sent, format!("{p}/{id}/who/attributes"), json!({"people": if count > 0 { names } else { Vec::new() }, "count": count}).to_string()).await;
            put(client, sent, format!("{p}/{id}/who"), who.chars().take(255).collect()).await;
            put(client, sent, format!("{p}/{id}/unknown"), onoff(unknown)).await;
        }
        if let Some(d) = rt.detector().filter(|_| rt.cfg.detect.packages) {
            let since = d.package_watch().present_since;
            put(client, sent, format!("{p}/{id}/parcel/attributes"), json!({"since": since.map(|t| t.to_rfc3339())}).to_string()).await;
            put(client, sent, format!("{p}/{id}/parcel"), onoff(since.is_some())).await;
        }
        for k in sounds(&rt.cfg) {
            put(client, sent, format!("{p}/{id}/sound/{k}"), onoff(crate::sound::hears(&rt.cfg.id, k))).await;
        }
        if rt.cfg.talk {
            put(client, sent, format!("{p}/{id}/siren"), onoff(crate::siren::is_running(&rt.cfg.id))).await;
        }
        put(client, sent, format!("{p}/{id}/private"), onoff(rt.mode_use == "private")).await;
        put(client, sent, format!("{p}/{id}/snapshot/attributes"), json!({"gaze": format!("{p}/{id}")}).to_string()).await;
        if rt.cfg.talk {
            let s = saying(&rt.cfg.id, |s| s.clone());
            let phrase = phrases(&cfg).into_iter().find(|x| *x == s.now).unwrap_or("None").to_string();
            put(client, sent, format!("{p}/{id}/say/state"), s.now.chars().take(255).collect()).await;
            put(client, sent, format!("{p}/{id}/say/phrase"), phrase).await;
            if let Some(l) = s.last {
                put(client, sent, format!("{p}/{id}/say/attributes"), l.to_string()).await;
            }
        }
        // (As saved now: these change without the camera starting again.)
        if let Some(c) = cfg.cameras.iter().find(|c| c.id == rt.cfg.id && c.enabled && c.ptz.enabled) {
            crate::ptz_auto::keep_known(mgr, &c.id);
            put(client, sent, format!("{p}/{id}/ptz/preset"), presets(&crate::ptz_auto::known(&c.id)).1).await;
            put(client, sent, format!("{p}/{id}/ptz/roam"), onoff(c.ptz.roaming())).await;
            put(client, sent, format!("{p}/{id}/ptz/follow"), onoff(c.ptz.follow)).await;
        }
        // Learned states (garage door: open / closed …).
        if cfg.mqtt.states {
            for st in mgr.states.all().into_iter().filter(|st| st.camera == rt.cfg.id) {
                let c = mgr.states.current(&st.id);
                let t = format!("{p}/{id}/state/{}", slug(&st.name));
                let attrs = json!({
                    "score": (c.score * 100.0).round() / 100.0,
                    "since": c.since.map(|x| x.to_rfc3339()),
                    "checked": c.checked.map(|x| x.to_rfc3339()),
                    "note": c.note,
                    "full_quality_picture": c.hd,
                });
                put(client, sent, format!("{t}/attributes"), attrs.to_string()).await;
                if let Some(l) = c.label {
                    put(client, sent, t, l).await;
                }
            }
        }
        // New alerts: their details and picture.
        for e in rt.events.recent() {
            if e.labels.is_empty() && !e.motion {
                continue;
            }
            // An alert is announced once its picture is there.
            let Some(thumb) = e.thumb.as_ref() else { continue };
            if !told.add(e.key(), e.start) {
                continue;
            }
            let ev = json!({
                "event_type": "alert",
                "id": e.id, "camera": rt.cfg.id, "camera_name": rt.cfg.name,
                "start": e.start, "end": e.end,
                "labels": e.labels.iter().map(|l| json!({"label": l.label, "score": l.score})).collect::<Vec<_>>(),
                "motion": e.motion, "notes": e.notes, "plates": e.plates,
                "faces": e.faces.iter().filter_map(|f| f.name.clone()).collect::<Vec<_>>(),
            });
            let _ = client.publish(format!("{p}/{id}/event"), QoS::AtLeastOnce, false, ev.to_string()).await;
            if let Ok(jpg) = std::fs::read(rt.events.dir().join(thumb)) {
                let _ = client.publish(format!("{p}/{id}/snapshot"), QoS::AtLeastOnce, true, jpg).await;
            }
        }
    }
}

/// Home Assistant discovery: every sensor, the alert pictures and the mode
/// switch appear in Home Assistant by themselves, grouped per camera.
/// What the discovery messages depend on, apart from the MQTT settings themselves.
fn states_signature(mgr: &Arc<Manager>) -> String {
    let cfg = mgr.config();
    let mut plates = format!("{}{};", cfg.ai.plates, cfg.ai.faces);
    for c in &cfg.cameras {
        plates += &format!("{}:{}:{}:{}:{};", c.id, c.enabled, c.detect.packages, crate::inface::reads(&cfg, c), sounds(c).collect::<Vec<_>>().join(","));
    }
    let talk: Vec<&str> = cfg.cameras.iter().filter(|c| c.enabled && c.talk).map(|c| c.id.as_str()).collect();
    if !talk.is_empty() {
        plates += &format!("{};{};", talk.join(","), phrases(&cfg).join("|"));
    }
    plates += &readings(&system(mgr, &cfg)).iter().map(|r| format!("{},", r.0)).collect::<String>();
    for c in cfg.cameras.iter().filter(|c| c.enabled && c.ptz.enabled) {
        plates += &format!("{}:{};", c.id, presets(&crate::ptz_auto::known(&c.id)).0.join("|"));
    }
    if !cfg.mqtt.states {
        return plates;
    }
    plates
        + &mgr
            .states
            .all()
            .iter()
            .map(|s| format!("{}|{}|{}|{};", s.id, s.camera, s.name, s.labels.iter().map(|l| l.name.as_str()).collect::<Vec<_>>().join(",")))
            .collect::<String>()
}

/// The learned state a `<prefix>/<camera>/state/<name>/check` topic names.
fn state_for_topic(mgr: &Manager, p: &str, topic: &str) -> Option<crate::states::State> {
    let rest = topic.strip_prefix(&format!("{p}/"))?.strip_suffix("/check")?;
    let (cam, name) = rest.split_once("/state/")?;
    mgr.states.all().into_iter().find(|s| slug(&s.camera) == cam && slug(&s.name) == name)
}

/// Returns the topics announced; any in `before` that are gone (a removed
/// learned state) are taken out of Home Assistant.
async fn discovery(mgr: &Arc<Manager>, client: &AsyncClient, p: &str, before: &HashSet<String>) -> HashSet<String> {
    let cfg = mgr.config();
    let avail = json!([{"topic": format!("{p}/available")}]);
    let gaze_dev = json!({"identifiers": [format!("{p}_nvr")], "name": cfg.server.name, "manufacturer": "GAZE", "model": "NVR", "sw_version": env!("CARGO_PKG_VERSION")});
    let msg = |topic: String, v: serde_json::Value| (topic, v.to_string());
    let states = if cfg.mqtt.states { mgr.states.all() } else { Vec::new() };
    let mut out = vec![msg(
        format!("homeassistant/select/{p}_mode/config"),
        json!({"name": "Mode", "unique_id": format!("{p}_mode"), "state_topic": format!("{p}/mode"), "command_topic": format!("{p}/mode/set"),
               "options": ["home", "away", "night"], "icon": "mdi:shield-home", "availability": avail, "device": gaze_dev}),
    )];
    for (k, name, at, unit, class, icon) in readings(&system(mgr, &cfg)) {
        let mut v = json!({"name": name, "unique_id": format!("{p}_system_{k}"), "state_topic": format!("{p}/system"),
            "value_template": format!("{{{{ value_json.{at} }}}}"), "availability": avail, "device": gaze_dev});
        if !unit.is_empty() {
            (v["unit_of_measurement"], v["state_class"]) = (json!(unit), json!("measurement"));
        }
        for (key, x) in [("device_class", class), ("icon", icon)] {
            if !x.is_empty() {
                v[key] = json!(x);
            }
        }
        out.push(msg(format!("homeassistant/sensor/{p}_system_{k}/config"), v));
    }
    for e in &cfg.mqtt.events {
        let k = format!("{p}_event_{}", event_key(&e.name));
        out.push(msg(
            format!("homeassistant/button/{k}/config"),
            json!({"name": format!("Event: {}", e.name), "unique_id": k, "command_topic": format!("{p}/event/set"), "payload_press": e.name,
                   "icon": "mdi:bell-plus", "availability": avail, "device": gaze_dev}),
        ));
    }
    // Switched off: taken out, also when announced before GAZE started.
    let mut gone = Vec::new();
    for c in &cfg.cameras {
        let id = slug(&c.id);
        let dev = json!({"identifiers": [format!("{p}_{id}")], "name": c.name, "manufacturer": "GAZE", "model": "Camera", "via_device": format!("{p}_nvr")});
        let uid = |k: &str| format!("{p}_{id}_{k}");
        out.push(msg(
            format!("homeassistant/binary_sensor/{}/config", uid("motion")),
            json!({"name": "Motion", "unique_id": uid("motion"), "state_topic": format!("{p}/{id}/motion"), "device_class": "motion", "availability": avail, "device": dev}),
        ));
        out.push(msg(format!("homeassistant/binary_sensor/{}/config", uid("online")),
            json!({"name": "Online", "unique_id": uid("online"), "state_topic": format!("{p}/{id}/online"), "device_class": "connectivity", "entity_category": "diagnostic", "availability": avail, "device": dev})));
        out.push(msg(
            format!("homeassistant/image/{}/config", uid("snapshot")),
            json!({"name": "Last alert", "unique_id": uid("snapshot"), "image_topic": format!("{p}/{id}/snapshot"),
                   "json_attributes_topic": format!("{p}/{id}/snapshot/attributes"), "content_type": "image/jpeg", "availability": avail, "device": dev}),
        ));
        // (Shown as not available while the camera is offline: an old picture isn't live.)
        if cfg.mqtt.live && c.needs_detector() {
            let online = json!([{"topic": format!("{p}/available")}, {"topic": format!("{p}/{id}/online"), "payload_available": "ON", "payload_not_available": "OFF"}]);
            out.push(msg(
                format!("homeassistant/camera/{}/config", uid("live")),
                json!({"name": "Live picture", "unique_id": uid("live"), "topic": format!("{p}/{id}/live"), "availability": online, "availability_mode": "all", "device": dev}),
            ));
        } else {
            gone.push(format!("homeassistant/camera/{}/config", uid("live")));
        }
        if cfg.mqtt.plates && crate::inplate::reads(&cfg, c) {
            out.push(msg(
                format!("homeassistant/sensor/{}/config", uid("plate")),
                json!({"name": "Number plate", "unique_id": uid("plate"), "state_topic": format!("{p}/{id}/plate"), "json_attributes_topic": format!("{p}/{id}/plate/attributes"),
                       "icon": "mdi:car-info", "availability": avail, "device": dev}),
            ));
        } else {
            gone.push(format!("homeassistant/sensor/{}/config", uid("plate")));
        }
        // Its speaker: a box for any text, and the ready phrases (Settings → Voice, siren & talking) as a list.
        let (text, list) = (format!("homeassistant/text/{}/config", uid("say")), format!("homeassistant/select/{}/config", uid("say_phrase")));
        let ready = phrases(&cfg);
        if c.enabled && c.talk {
            out.push(msg(
                text,
                json!({"name": "Say", "unique_id": uid("say"), "command_topic": format!("{p}/{id}/say"), "state_topic": format!("{p}/{id}/say/state"),
                       "json_attributes_topic": format!("{p}/{id}/say/attributes"), "max": 255, "icon": "mdi:bullhorn", "availability": avail, "device": dev}),
            ));
        } else {
            gone.push(text);
        }
        if c.enabled && c.talk && !ready.is_empty() {
            out.push(msg(
                list,
                json!({"name": "Say a sentence", "unique_id": uid("say_phrase"), "command_topic": format!("{p}/{id}/say"), "state_topic": format!("{p}/{id}/say/phrase"),
                       "options": ready, "icon": "mdi:bullhorn-variant", "availability": avail, "device": dev}),
            ));
        } else {
            gone.push(list);
        }
        // Who is there, a parcel, sounds, the siren and the private switch: each only on a camera that has it.
        let on = |x: bool, v: serde_json::Value| (x && c.enabled).then_some(v);
        let state = |k: &str| format!("{p}/{id}/{k}");
        let faces = cfg.mqtt.faces && crate::inface::reads(&cfg, c);
        let mut parts = vec![
            ("sensor", "who".to_string(), on(faces, json!({"name": "Who is here", "json_attributes_topic": state("who/attributes"), "icon": "mdi:account-question"}))),
            ("binary_sensor", "unknown".to_string(), on(faces, json!({"name": "Unknown person", "icon": "mdi:account-alert"}))),
            (
                "binary_sensor",
                "parcel".to_string(),
                on(c.detect.packages, json!({"name": "Parcel waiting", "json_attributes_topic": state("parcel/attributes"), "icon": "mdi:package-variant-closed"})),
            ),
            // (The template: only the word, not JSON.)
            (
                "siren",
                "siren".to_string(),
                on(
                    c.talk,
                    json!({"name": "Siren", "command_topic": state("siren/set"), "command_template": "{{ value }}",
                "support_duration": false, "support_volume_set": false}),
                ),
            ),
            ("switch", "private".to_string(), on(true, json!({"name": "Private", "command_topic": state("private/set"), "icon": "mdi:cctv-off"}))),
        ];
        for (k, name, _) in crate::sound::KINDS {
            let class = if *k == "alarm" { "smoke" } else { "sound" };
            parts.push(("binary_sensor", format!("sound/{k}"), on(sounds(c).any(|s| s == *k), json!({"name": name, "device_class": class}))));
        }
        for (kind, k, v) in parts {
            let u = uid(&k.replace('/', "_"));
            let topic = format!("homeassistant/{kind}/{u}/config");
            match v {
                Some(mut v) => {
                    (v["unique_id"], v["state_topic"], v["availability"], v["device"]) = (json!(u), json!(state(&k)), avail.clone(), dev.clone());
                    out.push(msg(topic, v));
                }
                None => gone.push(topic),
            }
        }
        // Since when the camera itself has been on: Home Assistant shows a time as "3 days ago". (Not known while it is away.)
        let connected = json!([{"topic": format!("{p}/available")}, {"topic": format!("{p}/{id}/online"), "payload_available": "ON", "payload_not_available": "OFF"}]);
        out.push(msg(
            format!("homeassistant/sensor/{}/config", uid("up_since")),
            json!({"name": "Time online", "unique_id": uid("up_since"), "state_topic": state("up_since"), "device_class": "timestamp", "entity_category": "diagnostic",
                   "icon": "mdi:timer-outline", "availability": connected, "availability_mode": "all", "device": dev}),
        ));
        gone.extend(crate::camstats::FORMER.map(|k| format!("homeassistant/sensor/{}/config", uid(k))));
        // What Insights counts for it.
        for (k, name, at, attributes, icon, number) in crate::camstats::SENSORS {
            // (Nobody yet: "None", and no attributes.)
            let mut v = json!({"name": name, "unique_id": uid(k), "state_topic": format!("{p}/{id}/stats"), "icon": icon, "availability": avail, "device": dev,
            "value_template": match at.split_once('.') {
                Some((of, _)) if !number => format!("{{{{ value_json.{at} if value_json.{of} else 'None' }}}}"),
                _ => format!("{{{{ value_json.{at} }}}}"),
            }});
            if number {
                v["state_class"] = json!("measurement");
            }
            if !attributes.is_empty() {
                v["json_attributes_topic"] = v["state_topic"].clone();
                v["json_attributes_template"] = json!(format!("{{{{ (value_json.{attributes} or {{}}) | tojson }}}}"));
            }
            out.push(msg(format!("homeassistant/sensor/{}/config", uid(k)), v));
        }
        // Moving it: a button a step, the presets as a list, roaming and following.
        let ptz = c.enabled && c.ptz.enabled;
        let set = format!("{p}/{id}/ptz/set");
        for (k, name, icon) in [
            ("left", "Turn left", "mdi:arrow-left-bold"),
            ("right", "Turn right", "mdi:arrow-right-bold"),
            ("up", "Turn up", "mdi:arrow-up-bold"),
            ("down", "Turn down", "mdi:arrow-down-bold"),
            ("zoom_in", "Zoom in", "mdi:magnify-plus"),
            ("zoom_out", "Zoom out", "mdi:magnify-minus"),
            ("home", "Home position", "mdi:home-import-outline"),
        ] {
            let (k, t) = (uid(&format!("ptz_{k}")), k);
            let topic = format!("homeassistant/button/{k}/config");
            if ptz {
                out.push(msg(topic, json!({"name": name, "unique_id": k, "command_topic": set, "payload_press": t, "icon": icon, "availability": avail, "device": dev})));
            } else {
                gone.push(topic);
            }
        }
        for (k, name, icon) in [("roam", "Roam between presets", "mdi:rotate-360"), ("follow", "Follow people", "mdi:account-eye")] {
            let topic = format!("homeassistant/switch/{}/config", uid(&format!("ptz_{k}")));
            if ptz {
                out.push(msg(
                    topic,
                    json!({"name": name, "unique_id": uid(&format!("ptz_{k}")), "command_topic": set, "payload_on": format!("{k}_on"), "payload_off": format!("{k}_off"),
                           "state_topic": format!("{p}/{id}/ptz/{k}"), "state_on": "ON", "state_off": "OFF", "icon": icon, "availability": avail, "device": dev}),
                ));
            } else {
                gone.push(topic);
            }
        }
        let list = format!("homeassistant/select/{}/config", uid("ptz_preset"));
        let places = presets(&crate::ptz_auto::known(&c.id)).0;
        if ptz && !places.is_empty() {
            out.push(msg(
                list,
                json!({"name": "Preset", "unique_id": uid("ptz_preset"), "command_topic": set, "command_template": "{{ {'preset': value} | tojson }}",
                       "state_topic": format!("{p}/{id}/ptz/preset"), "options": places, "icon": "mdi:map-marker", "availability": avail, "device": dev}),
            ));
        } else {
            gone.push(list);
        }
        for st in states.iter().filter(|st| st.camera == c.id) {
            let k = format!("state_{}", slug(&st.name));
            let t = format!("{p}/{id}/state/{}", slug(&st.name));
            let options: Vec<&str> = st.labels.iter().map(|l| l.name.as_str()).collect();
            out.push(msg(
                format!("homeassistant/sensor/{}/config", uid(&k)),
                json!({"name": st.name, "unique_id": uid(&k), "state_topic": t, "json_attributes_topic": format!("{t}/attributes"),
                       "device_class": "enum", "options": options, "icon": "mdi:eye-check", "availability": avail, "device": dev}),
            ));
            out.push(msg(
                format!("homeassistant/button/{}/config", uid(&format!("{k}_check"))),
                json!({"name": format!("{}: check now", st.name), "unique_id": uid(&format!("{k}_check")), "command_topic": format!("{t}/check"),
                       "icon": "mdi:refresh", "availability": avail, "device": dev}),
            ));
        }
        out.push(msg(
            format!("homeassistant/event/{}/config", uid("alert")),
            json!({"name": "Alert", "unique_id": uid("alert"), "state_topic": format!("{p}/{id}/event"), "event_types": ["alert"],
                   "availability": avail, "device": dev}),
        ));
        for o in &c.detect.objects {
            let k = slug(o);
            out.push(msg(
                format!("homeassistant/binary_sensor/{}/config", uid(&k)),
                json!({"name": crate::notify::cap(o), "unique_id": uid(&k), "state_topic": format!("{p}/{id}/{k}"), "device_class": "occupancy",
                       "json_attributes_topic": format!("{p}/{id}/{k}/count"), "json_attributes_template": "{\"count\": {{ value | int(0) }}}",
                       "icon": "mdi:cctv", "availability": avail, "device": dev}),
            ));
            out.push(msg(
                format!("homeassistant/sensor/{}/config", uid(&format!("{k}_count"))),
                json!({"name": format!("{} count", crate::notify::cap(o)), "unique_id": uid(&format!("{k}_count")), "state_topic": format!("{p}/{id}/{k}/count"),
                       "state_class": "measurement", "icon": "mdi:counter", "availability": avail, "device": dev}),
            ));
        }
    }
    let now: HashSet<String> = out.iter().map(|(t, _)| t.clone()).collect();
    for gone in before.difference(&now).chain(&gone) {
        let _ = client.publish(gone.clone(), QoS::AtLeastOnce, true, Vec::<u8>::new()).await;
    }
    for (t, v) in out {
        let _ = client.publish(t, QoS::AtLeastOnce, true, v).await;
    }
    now
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_camera_that_can_talk_is_spoken_through() {
        let cam = |id: &str, enabled, talk| CameraConfig { id: id.into(), enabled, talk, ..Default::default() };
        let cams = [cam("Front Door", true, true), cam("yard", true, false), cam("gate", false, true)];
        let id = |topic: &str| camera_to_talk(&cams, "gaze", topic).map(|c| c.id.clone());
        assert_eq!(id("gaze/front_door/say").as_deref(), Some("Front Door"));
        for t in ["gaze/yard/say", "gaze/gate/say", "gaze/nobody/say", "gazette/front_door/say", "gaze/front_door/x/say", "gaze/say"] {
            assert_eq!(id(t), None, "{t}");
        }
    }

    #[test]
    fn a_switch_and_the_events_of_home_assistant() {
        assert_eq!([on_off("ON"), on_off(" off "), on_off("true"), on_off("press")], [Some(true), Some(false), Some(true), None]);
        let e = |name: &str| crate::config::HomeEvent { name: name.into(), cameras: vec!["yard".into()] };
        let mut q = crate::config::MqttConfig { events: vec![e("Garage door opened"), e("Alarm")], ..Default::default() };
        assert!(q.check_events().is_ok());
        assert_eq!(q.event("garage_door_opened").map(|e| e.name.as_str()), Some("Garage door opened"));
        assert!(q.event("Front door").is_none() && q.event("").is_none());
        let other = crate::config::MqttConfig { events: vec![e("Дверь"), e("Гараж")], ..Default::default() };
        assert!(other.check_events().is_ok() && other.event("гараж").is_some_and(|e| e.name == "Гараж"), "names in another alphabet");
        q.events.push(e("alarm"));
        assert!(q.check_events().is_err(), "the same name twice");
        q.events = vec![e(" ")];
        assert!(q.check_events().is_err(), "no name");
    }

    #[test]
    fn the_computer_as_home_assistant_gets_it() {
        assert_eq!(room(&json!({"free": 250e9, "total": 1000e9})), json!({"free_gb": 250.0, "total_gb": 1000.0, "used": 75.0}));
        assert_eq!(room(&json!({"free": null, "total": null})), json!({"free_gb": null, "total_gb": null, "used": null}));
        let v = json!({"cpu": 5, "gaze_cpu": 1, "memory": 40, "gpu": null, "gpu_temperature": null, "disks": {"deep_storage": {}},
            "drives": {"_dev_sda": {"health": "ok", "temperature": 31, "model": "WD Purple"}}});
        let r = readings(&v);
        let keys: Vec<&str> = r.iter().map(|r| r.0.as_str()).collect();
        assert_eq!(keys, ["cpu", "gaze_cpu", "memory", "deep_storage_free", "deep_storage_used", "drive__dev_sda_health", "drive__dev_sda_temperature"]);
        assert_eq!((r[3].1.as_str(), r[5].1.as_str()), ("Deep storage free space", "Drive health WD Purple"));
    }

    #[test]
    fn presets_as_a_list() {
        let p = |token: &str, name: &str| crate::onvif::Preset { token: token.into(), name: name.into() };
        let k = |at: &str| crate::ptz_auto::Known { presets: vec![p("1", "Gate"), p("2", ""), p("3", "Gate"), p("4", "Yard ")], at: at.into(), ..Default::default() };
        assert_eq!(presets(&k("4")), (vec!["Gate".into(), "2".into(), "Yard".into()], "Yard".into()));
        assert_eq!((presets(&k("")).1, presets(&k("9")).1), ("None".into(), "None".into()));
    }

    #[test]
    fn each_ready_phrase_once() {
        let mut cfg = crate::config::Config::default();
        cfg.tts.phrases = vec!["Hello".into(), " Hello ".into(), "".into(), "Please leave now.".into()];
        assert_eq!(phrases(&cfg), ["Hello", "Please leave now."]);
    }

    #[test]
    fn a_phone_notification_as_home_assistant_gets_it() {
        let m = |priority| crate::notify::Message {
            title: "Front: Person".into(),
            body: "Person at 10:00:00".into(),
            tags: "",
            priority,
            click: Some("https://gaze.example/#alerts".into()),
            picture: None,
            actions: None,
            clip: None,
        };
        let v = message(&m(3), "Front Door~ev-1");
        assert_eq!((v["title"].as_str(), v["camera"].as_str(), v["tag"].as_str()), (Some("GAZE: Front: Person"), Some("front_door"), Some("Front Door~ev-1")));
        assert_eq!((v["urgent"].as_bool(), v["url"].as_str()), (Some(false), Some("https://gaze.example/#alerts")));
        // A warning about GAZE itself: no camera, so no picture.
        let v = message(&m(5), "");
        assert_eq!((v["urgent"].as_bool(), v["camera"].as_str()), (Some(true), Some("")));
    }
}
