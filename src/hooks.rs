//! Webhooks (Settings → Smart home): each new alert is sent as JSON to the
//! addresses set up — IFTTT, Node-RED, Zapier, a smart plug, your own
//! script. Each webhook can be limited to some cameras and kinds of alert; it
//! then gets the alert, once, as soon as one of its kinds is seen in it.

use crate::clock::{DateTime, Duration as CDuration, Local};
use crate::config::Webhook;
use crate::events::{Event, Told};
use crate::manager::Manager;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tracing::{info, warn};

/// Since when is there something in this alert that the webhook is for? (None: nothing yet.)
fn wanted_at(h: &Webhook, camera: &str, e: &Event) -> Option<DateTime<Local>> {
    let has = |k: &str| h.objects.iter().any(|o| o == k);
    if !h.enabled || h.url.trim().is_empty() || !(h.cameras.is_empty() || h.cameras.iter().any(|c| c == camera)) {
        None
    } else if h.objects.is_empty() || (e.motion && has("motion")) {
        // (With something seen in it: from then on it is an alert. The motion may be minutes older.)
        Some(e.first_seen(|_| true).unwrap_or(e.start))
    } else {
        e.first_seen(has)
    }
}

pub async fn send(h: &Webhook, body: &serde_json::Value) -> anyhow::Result<()> {
    let client = reqwest::Client::builder().timeout(Duration::from_secs(15)).build()?;
    let r = client.post(h.url.trim()).json(body).send().await?;
    if !r.status().is_success() {
        anyhow::bail!("the address answered {}", r.status());
    }
    Ok(())
}

pub async fn run(mgr: Arc<Manager>) {
    let mut told = Told::default();
    let started = Local::now();
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        let cfg = mgr.config();
        if !cfg.webhooks.iter().any(|h| h.enabled) {
            continue;
        }
        let now = Local::now();
        // Not what happened before GAZE started, or long before the webhook was switched on.
        let since = (started - CDuration::seconds(30)).max(now - CDuration::minutes(2));
        for rt in mgr.cameras() {
            for e in rt.events.recent() {
                // Announced once its picture is there.
                let Some(thumb) = e.thumb.as_ref().filter(|_| !crate::things::untold(&e)) else { continue };
                for h in &cfg.webhooks {
                    if wanted_at(h, &rt.cfg.id, &e).is_none_or(|at| at < since) || !told.add(format!("{}|{}|{}", h.name, h.url, e.key()), now) {
                        continue;
                    }
                    let labels: Vec<&str> = e.labels.iter().map(|l| l.label.as_str()).collect();
                    let mut body = json!({
                        "event": "alert",
                        "id": e.id, "camera": rt.cfg.id, "camera_name": rt.cfg.name,
                        "start": e.start, "end": e.end,
                        "labels": e.labels.iter().map(|l| json!({"label": l.label, "score": l.score})).collect::<Vec<_>>(),
                        "what": if labels.is_empty() { "motion".to_string() } else { labels.join(", ") },
                        "notes": e.notes, "plates": e.plates,
                        "faces": e.faces.iter().filter_map(|f| f.name.clone()).collect::<Vec<_>>(), "named": e.named,
                        "mode": cfg.mode_now(),
                    });
                    // (Someone who came later may not be in the alert's picture.)
                    let shown = |k: &str| h.objects.is_empty() || h.objects.iter().any(|o| o == k);
                    let picture = || rt.picture_now(&e, shown).and_then(|f| f.jpeg(85).ok()).or_else(|| std::fs::read(rt.events.dir().join(thumb)).ok());
                    if let Some(jpg) = h.picture.then(picture).flatten() {
                        use base64::Engine;
                        body["picture_jpeg_base64"] = json!(base64::engine::general_purpose::STANDARD.encode(jpg));
                    }
                    let (h, body) = (h.clone(), body);
                    tokio::spawn(async move {
                        match send(&h, &body).await {
                            Ok(()) => info!(target: "webhook", "\"{}\": sent {} at {}", h.name, body["what"].as_str().unwrap_or(""), body["camera_name"].as_str().unwrap_or("")),
                            Err(e) => warn!(target: "webhook", "\"{}\": {e:#}", h.name),
                        }
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_webhook_gets_an_alert_when_one_of_its_kinds_comes_into_it() {
        let start = Local::now();
        let at = |s: i64| start + CDuration::seconds(s);
        let ev = |motion: bool, seen: &[(&str, i64)]| -> Event {
            let labels: Vec<_> = seen.iter().map(|(l, s)| json!({"label": l, "score": 0.9, "first": at(*s)})).collect();
            serde_json::from_value(json!({"id": "x", "camera": "c", "start": start, "end": start, "motion": motion, "labels": labels})).unwrap()
        };
        let hook = |objects: &[&str]| Webhook { enabled: true, url: "http://x".into(), objects: objects.iter().map(|o| o.to_string()).collect(), ..Default::default() };
        let (car, both) = (ev(true, &[("vehicle", 2)]), ev(true, &[("vehicle", 2), ("person", 200)]));
        // For people: not the car; the person, from when they were seen.
        assert_eq!(wanted_at(&hook(&["person"]), "c", &car), None);
        assert_eq!(wanted_at(&hook(&["person"]), "c", &both), Some(at(200)));
        // For everything, or motion: from the first thing seen in it, or its start.
        assert_eq!(wanted_at(&hook(&[]), "c", &both), Some(at(2)));
        assert_eq!(wanted_at(&hook(&["motion"]), "c", &ev(true, &[])), Some(start));
        assert_eq!(wanted_at(&hook(&["motion"]), "c", &ev(false, &[("sound", 1)])), None);
        // Another camera, switched off, or nowhere to send it.
        assert_eq!(wanted_at(&Webhook { cameras: vec!["d".into()], ..hook(&[]) }, "c", &car), None);
        assert_eq!(wanted_at(&Webhook { enabled: false, ..hook(&[]) }, "c", &car), None);
        assert_eq!(wanted_at(&Webhook { url: " ".into(), ..hook(&[]) }, "c", &car), None);
    }
}
