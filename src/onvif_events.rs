//! The camera's own detection (ONVIF events): what the camera itself
//! reports — its person / vehicle detection, line crossing, a doorbell
//! press, tampering, and (if wanted) its own motion detection — becomes an
//! alert in GAZE, as if GAZE had seen it. Uses a pull-point subscription
//! (the camera keeps the events until asked), which works through NAT and
//! firewalls, unlike the camera calling GAZE.

use crate::config::CameraConfig;
use crate::manager::Manager;
use crate::onvif::{Message, Target, capability_xaddr, soap, unusual};
use crate::sync::MutexExt;
use crate::xml::{attr_values, elements, tag_text, text};
use anyhow::Result;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tracing::{info, warn};

/// What the camera reported last, per camera (for its settings page).
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct Status {
    pub connected: bool,
    pub error: Option<String>,
    pub last: Option<String>,
    pub last_at: Option<crate::clock::DateTime<crate::clock::Local>>,
}
static STATUS: Mutex<Option<HashMap<String, Status>>> = Mutex::new(None);
pub fn status(camera: &str) -> Option<Status> {
    STATUS.locked().as_ref()?.get(camera).cloned()
}
fn set(camera: &str, f: impl FnOnce(&mut Status)) {
    let mut s = STATUS.locked();
    f(s.get_or_insert_with(HashMap::new).entry(camera.to_string()).or_default());
}

/// What an event means for GAZE: (label, note). None = not used.
pub fn meaning(topic: &str, motion_too: bool) -> Option<(&'static str, &'static str)> {
    let t = topic.to_lowercase();
    let has = |w: &[&str]| w.iter().any(|x| t.contains(x));
    if has(&["doorbell", "visitorcall", "visitor", "callbutton", "ring"]) {
        Some(("doorbell", "Doorbell pressed"))
    } else if has(&["people", "person", "human", "face"]) {
        Some(("person", "The camera detected a person"))
    } else if has(&["vehicle", "car", "licenseplate"]) {
        Some(("vehicle", "The camera detected a vehicle"))
    } else if has(&["pet", "animal", "dog", "cat"]) {
        Some(("dog", "The camera detected an animal"))
    } else if has(&["linedetector", "linecross", "crossed", "tripwire"]) {
        Some(("motion", "The camera saw a line being crossed"))
    } else if has(&["fielddetector", "intrusion", "regionentrance", "objectsinside"]) {
        Some(("motion", "The camera saw someone enter an area"))
    } else if has(&["tamper", "videoloss", "globalscenechange", "defocus"]) {
        Some(("motion", "The camera may have been covered, moved or tampered with"))
    } else if motion_too && has(&["motion", "cellmotion"]) {
        Some(("motion", ""))
    } else {
        None
    }
}

/// The notification messages in a PullMessages answer: (topic, active).
pub fn parse_messages(xml: &str) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    for (_, part) in elements(xml, "NotificationMessage") {
        let topic = text(part, "Topic");
        if topic.is_empty() {
            continue;
        }
        // The state is in the Data block (Source names the video source).
        let data = elements(part, "Data").first().map_or(part, |(_, inner)| *inner);
        let vals = attr_values(data, "SimpleItem", "Value");
        let on = vals.iter().any(|v| matches!(v.to_lowercase().as_str(), "true" | "1" | "on" | "active"));
        out.push((topic.rsplit('}').next().unwrap_or(&topic).trim().to_string(), on));
    }
    out
}

/// When the camera last started, by its own clock, if a PullMessages answer says so.
pub(crate) fn last_start(xml: &str) -> Option<crate::clock::DateTime<crate::clock::Utc>> {
    let said = elements(xml, "NotificationMessage").into_iter().filter(|(_, part)| text(part, "Topic").to_lowercase().ends_with("operatingtime/lastreboot"));
    said.filter_map(|(_, part)| {
        let data = elements(part, "Data").first().map_or(part, |(_, inner)| *inner);
        // (Without a zone it is UTC, as all times in ONVIF.)
        let time = |v: String| [v.clone(), format!("{v}Z")].iter().find_map(|v| crate::clock::DateTime::parse_from_rfc3339(v).ok());
        attr_values(data, "SimpleItem", "Value").into_iter().find_map(time).map(|t| t.with_timezone(&crate::clock::Utc))
    })
    .next_back()
}

/// Asks a camera for its events.
pub(crate) struct Client {
    http: reqwest::Client,
    t: Target,
}

impl Client {
    /// A SOAP call with WS-Addressing (pull points need it).
    async fn call(&self, url: &str, action: &str, body: &str) -> Result<String> {
        let head = format!("<wsa:Action>{action}</wsa:Action><wsa:To>{url}</wsa:To>");
        let ns = r#" xmlns:wsa="http://www.w3.org/2005/08/addressing" xmlns:wsnt="http://docs.oasis-open.org/wsn/b-2" xmlns:tev="http://www.onvif.org/ver10/events/wsdl""#;
        soap(&self.http, &self.t, url, Message { action, body, head: &head, ns }).await
    }

    pub(crate) fn new(t: Target) -> Result<Self> {
        Ok(Self { http: reqwest::Client::builder().timeout(Duration::from_secs(25)).build()?, t })
    }

    /// Begin to listen: the address to ask for events at.
    pub(crate) async fn subscribe(&self) -> Result<String> {
        let caps = self
            .call(
                &self.t.device_url(),
                "http://www.onvif.org/ver10/device/wsdl/GetCapabilities",
                r#"<GetCapabilities xmlns="http://www.onvif.org/ver10/device/wsdl"><Category>Events</Category></GetCapabilities>"#,
            )
            .await?;
        let events = capability_xaddr(&caps, "Events").ok_or_else(|| {
            unusual(&self.t, "there are no events among its services", &caps);
            anyhow::anyhow!("this camera doesn't offer ONVIF events")
        })?;
        let events = self.t.service(&events);
        let sub = self
            .call(
                &events,
                "http://www.onvif.org/ver10/events/wsdl/EventPortType/CreatePullPointSubscriptionRequest",
                "<tev:CreatePullPointSubscription><tev:InitialTerminationTime>PT120S</tev:InitialTerminationTime></tev:CreatePullPointSubscription>",
            )
            .await?;
        tag_text(&sub, "Address").map(|a| self.t.service(&a)).ok_or_else(|| {
            unusual(&self.t, "no address in its answer to the subscription", &sub);
            anyhow::anyhow!("the camera didn't give a subscription address")
        })
    }

    /// What happened since the last time, or within `secs` seconds.
    pub(crate) async fn pull(&self, addr: &str, secs: u32) -> Result<String> {
        let body = format!("<tev:PullMessages><tev:Timeout>PT{secs}S</tev:Timeout><tev:MessageLimit>32</tev:MessageLimit></tev:PullMessages>");
        self.call(addr, "http://www.onvif.org/ver10/events/wsdl/PullPointSubscription/PullMessagesRequest", &body).await
    }

    pub(crate) async fn unsubscribe(&self, addr: &str) {
        let _ = self.call(addr, "http://docs.oasis-open.org/wsn/bw-2/SubscriptionManager/UnsubscribeRequest", "<wsnt:Unsubscribe/>").await;
    }
}

/// One camera: subscribe, then keep pulling events until it fails or the
/// settings change.
async fn watch(mgr: Arc<Manager>, cam: CameraConfig) -> Result<()> {
    let c = Client::new(Target::from(&cam, &cam.ptz)?)?;
    let addr = c.subscribe().await?;
    set(&cam.id, |s| {
        s.connected = true;
        s.error = None;
    });
    info!("[{}] listening to the camera's own detection (ONVIF events)", cam.name);
    crate::camlog::add(&cam.id, "connection", None, "Listening to the camera's own detection (ONVIF events)");
    let mut renewed = std::time::Instant::now();
    // What's going on now, per topic (only a change from off to on counts).
    let mut on: HashMap<String, bool> = HashMap::new();
    // Topics the camera sends that GAZE doesn't use: noted now and then, so the log shows what it can report.
    let mut unused: HashMap<String, std::time::Instant> = HashMap::new();
    loop {
        if mgr.config().cameras.iter().find(|x| x.id == cam.id) != Some(&cam) {
            c.unsubscribe(&addr).await;
            return Ok(());
        }
        if renewed.elapsed() > Duration::from_secs(60) {
            c.call(&addr, "http://docs.oasis-open.org/wsn/bw-2/SubscriptionManager/RenewRequest", "<wsnt:Renew><wsnt:TerminationTime>PT120S</wsnt:TerminationTime></wsnt:Renew>")
                .await?;
            renewed = std::time::Instant::now();
        }
        let xml = c.pull(&addr, 10).await?;
        if let Some(at) = last_start(&xml) {
            crate::camup::told(&cam, at, crate::onvif::Onvif::default().clock(&c.t).await.map_or(0.0, |k| k.ahead));
        }
        let messages = parse_messages(&xml);
        if messages.is_empty() && xml.contains("NotificationMessage") {
            unusual(&c.t, "events that GAZE can't read", &xml);
        }
        for (topic, active) in messages {
            let was = on.insert(topic.clone(), active).unwrap_or(false);
            if !active || was {
                continue;
            }
            let Some((label, note)) = meaning(&topic, cam.onvif_motion) else {
                if unused.get(&topic).is_none_or(|t| t.elapsed() > Duration::from_secs(600)) {
                    if unused.insert(topic.clone(), std::time::Instant::now()).is_none() {
                        unusual(&c.t, &format!("the event {topic}, which GAZE doesn't use"), &xml);
                    }
                    crate::camlog::add(&cam.id, "camera", Some(&topic), &format!("The camera reported {} (not used by GAZE)", topic.rsplit('/').next().unwrap_or(&topic)));
                }
                continue;
            };
            set(&cam.id, |s| {
                s.last = Some(topic.clone());
                s.last_at = Some(crate::clock::Local::now());
            });
            crate::camlog::add(&cam.id, "camera", Some(&topic), &camera_said(label, note));
            if let Some(d) = mgr.camera(&cam.id).and_then(|r| r.detector()) {
                d.external(label, note, true);
            }
        }
    }
}

/// What the camera reported, as a line for the camera's log.
fn camera_said(label: &str, note: &str) -> String {
    if note.is_empty() { format!("Motion (the camera's own motion detection) → alert: {label}") } else { format!("{note} → alert: {label}") }
}

pub async fn run(mgr: Arc<Manager>) {
    let m = mgr.clone();
    crate::manager::each_camera(
        mgr,
        300,
        |c| c.onvif_events && m.camera(&c.id).is_none_or(|rt| rt.mode_use != "private"),
        watch,
        |cam, e, wait| {
            warn!("[{}] camera's own detection: {e:#} — trying again in {wait} s", cam.name);
            crate::camlog::add(&cam.id, "connection", None, &format!("Camera's own detection: {e:#} — trying again in {wait} s"));
            set(&cam.id, |s| {
                s.connected = false;
                s.error = Some(format!("{e:#}"));
            });
        },
        |id| {
            STATUS.locked().as_mut().map(|m| m.remove(id));
        },
    )
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_camera_events() {
        let xml = r#"<s:Body><tev:PullMessagesResponse><wsnt:NotificationMessage><wsnt:Topic Dialect="x">tns1:RuleEngine/PeopleDetector/People</wsnt:Topic><wsnt:Message><tt:Message UtcTime="t"><tt:Source><tt:SimpleItem Name="VideoSourceConfigurationToken" Value="vsconf"/></tt:Source><tt:Data><tt:SimpleItem Name="IsPeople" Value="true"/></tt:Data></tt:Message></wsnt:Message></wsnt:NotificationMessage><wsnt:NotificationMessage><wsnt:Topic Dialect="x">tns1:RuleEngine/CellMotionDetector/Motion</wsnt:Topic><wsnt:Message><tt:Message><tt:Data><tt:SimpleItem Name="IsMotion" Value="false"/></tt:Data></tt:Message></wsnt:Message></wsnt:NotificationMessage></tev:PullMessagesResponse></s:Body>"#;
        let m = parse_messages(xml);
        assert_eq!(last_start(xml), None);
        let start = |v: &str| {
            last_start(&format!(r#"<wsnt:NotificationMessage><wsnt:Topic>tns1:Monitoring/OperatingTime/LastReboot</wsnt:Topic><wsnt:Message><tt:Message UtcTime="2026-12-01T00:00:00Z"><tt:Source/><tt:Data><tt:SimpleItem Name="Status" Value="{v}"/></tt:Data></tt:Message></wsnt:Message></wsnt:NotificationMessage>"#)).map(|t| t.timestamp())
        };
        assert!(start("2026-11-05T06:07:08Z").is_some() && start("2026-11-05T06:07:08") == start("2026-11-05T06:07:08Z") && start("true").is_none());
        assert_eq!(m, vec![("tns1:RuleEngine/PeopleDetector/People".to_string(), true), ("tns1:RuleEngine/CellMotionDetector/Motion".to_string(), false)]);
        assert_eq!(meaning(&m[0].0, false).unwrap().0, "person");
        assert!(meaning(&m[1].0, false).is_none());
        assert_eq!(meaning(&m[1].0, true).unwrap().0, "motion");
        assert_eq!(meaning("tns1:Device/Trigger/VisitorCall", false).unwrap().0, "doorbell");
        assert_eq!(meaning("tns1:RuleEngine/LineDetector/Crossed", false).unwrap().1, "The camera saw a line being crossed");
    }
}
