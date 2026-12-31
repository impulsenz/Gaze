//! The MQTT way to Home Assistant and other home automation (Settings → Smart home → MQTT; off until a broker is set up):
//! what home.rs has to say, published to a broker, and what comes from there handed to it. The topics are in home.rs.
//! Only here: each camera's picture about once a second (`mqtt.live`), and phone notifications as messages on
//! `<prefix>/notify` (`mqtt.notify`), for an automation that hands them to the Home Assistant app.

use crate::home::{Feed, News, Way, slug};
use crate::manager::{CameraRuntime, Manager};
use crate::sync::MutexExt;
use rumqttc::{AsyncClient, Event, LastWill, MqttOptions, Packet, QoS};
use serde_json::json;
use std::collections::HashMap;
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

/// Is MQTT switched on?
pub fn on() -> bool {
    ON.load(Relaxed)
}
/// Do phone notifications go out here too?
pub fn tells() -> bool {
    TELLS.load(Relaxed)
}
static ON: AtomicBool = AtomicBool::new(false);
static TELLS: AtomicBool = AtomicBool::new(false);
fn set_wanted(cfg: &crate::config::MqttConfig) -> bool {
    let on = cfg.enabled && !cfg.host.trim().is_empty();
    ON.store(on, Relaxed);
    TELLS.store(on && cfg.notify, Relaxed);
    on
}

/// Phone notifications to send, oldest first.
static TO_TELL: News = Mutex::new(Vec::new());
pub fn tell(v: serde_json::Value) {
    crate::home::keep(&TO_TELL, v);
}

/// Sends what `tell` kept. After the cameras' news, so an alert's picture is there before its message.
async fn send_told(client: &AsyncClient, p: &str) {
    for (at, mut v) in crate::home::take(&TO_TELL) {
        let bare = v.clone();
        if let Some(c) = v["camera"].as_str().filter(|c| !c.is_empty()) {
            v["camera"] = json!(format!("{p}/{c}"));
        }
        if client.publish(format!("{p}/notify"), QoS::AtLeastOnce, false, v.to_string()).await.is_err() {
            TO_TELL.locked().push((at, bare));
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

struct Broker(AsyncClient);

impl Way for Broker {
    async fn send(&self, topic: &str, value: String, keep: bool) -> bool {
        self.0.publish(topic, QoS::AtLeastOnce, keep, value).await.is_ok()
    }

    async fn picture(&self, topic: &str, rt: &CameraRuntime, name: &str) {
        if let Ok(jpg) = std::fs::read(rt.events.dir().join(name)) {
            let _ = self.0.publish(topic, QoS::AtLeastOnce, true, jpg).await;
        }
    }
}

/// What was announced: each topic and what it said.
type Announced = HashMap<String, String>;

/// Tells Home Assistant what there is (its MQTT discovery): what is new or different since `before`, and takes out what is
/// gone. `all`: everything once more (the broker may have lost it).
async fn announce(mgr: &Arc<Manager>, client: &AsyncClient, p: &str, before: &mut Announced, all: bool) {
    let (there, mut gone) = crate::home::entities(mgr, p);
    let now: Announced = there.into_iter().map(|e| (e.topic, e.config.to_string())).collect();
    if !all && now == *before {
        return;
    }
    // (Not on a camera: taken out once more too, also when it was announced before GAZE started.)
    gone.extend(before.keys().filter(|t| !now.contains_key(*t)).cloned());
    for t in gone {
        let _ = client.publish(t, QoS::AtLeastOnce, true, Vec::<u8>::new()).await;
    }
    for (t, v) in &now {
        if all || before.get(t) != Some(v) {
            let _ = client.publish(t.clone(), QoS::AtLeastOnce, true, v.clone()).await;
        }
    }
    *before = now;
}

/// Runs for as long as GAZE does; (re)connects when the settings change.
pub async fn run(mgr: Arc<Manager>) {
    let mut announced = Announced::new();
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

/// What the connection says.
enum Said {
    Connected,
    Lost(String),
    /// Something to do: a topic and its text.
    Do(String, String),
}

async fn session(mgr: &Arc<Manager>, cfg: &crate::config::MqttConfig, announced: &mut Announced) {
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
    // What comes from the broker, on its own task.
    let (tx, mut said) = tokio::sync::mpsc::channel::<Said>(16);
    let pump = tokio::spawn(async move {
        loop {
            let s = match events.poll().await {
                Ok(Event::Incoming(Packet::ConnAck(_))) => Said::Connected,
                // (Not one that the broker had kept: it would be done again at every connection. The mode and who is home
                // are how things are, and may be kept.)
                Ok(Event::Incoming(Packet::Publish(m))) if m.retain && !m.topic.ends_with("/mode/set") && !m.topic.ends_with("/presence/set") => {
                    warn!("MQTT: {}: a kept (retained) message isn't acted on; send it without \"retain\"", m.topic);
                    continue;
                }
                Ok(Event::Incoming(Packet::Publish(m))) => Said::Do(m.topic.clone(), String::from_utf8_lossy(&m.payload).into_owned()),
                Ok(_) => continue,
                Err(e) => {
                    let _ = tx.send(Said::Lost(e.to_string())).await;
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    continue;
                }
            };
            let _ = tx.send(s).await;
        }
    });
    let way = Broker(client.clone());
    let mut feed = Feed::new(mgr, &p);
    let mut connected = false;
    let mut first = true;
    let mut why = String::new();
    let mut live: HashMap<String, usize> = HashMap::new();
    let mut looked = Instant::now();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    loop {
        tokio::select! {
            s = said.recv() => match s {
                Some(Said::Connected) => {
                    // (Re)connected: announce, subscribe, send everything again.
                    connected = true;
                    set_status(true, None);
                    info!("MQTT: connected to {}:{}", started.host, started.port);
                    feed.again();
                    let _ = client.publish(format!("{p}/available"), QoS::AtLeastOnce, true, "online").await;
                    for t in crate::home::DOES {
                        let _ = client.subscribe(format!("{p}/{t}"), QoS::AtLeastOnce).await;
                    }
                    if started.discovery {
                        announce(mgr, &client, &p, announced, true).await;
                        looked = Instant::now();
                    }
                }
                Some(Said::Do(topic, text)) => crate::home::obey(mgr, &p, &topic, &text).await,
                Some(Said::Lost(e)) => {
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
                if started.discovery && looked.elapsed() >= crate::home::LOOK_EVERY {
                    announce(mgr, &client, &p, announced, false).await;
                    looked = Instant::now();
                }
                feed.round(mgr, &way).await;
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
