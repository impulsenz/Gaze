//! A deterrent siren through a camera's speaker: a loud alarm (its tone is
//! chosen in Settings → Voice, siren & talking, [`TONES`]) with spoken warnings in between ("The homeowner has been notified"), for a
//! set time or until stopped; and the camera saying something ("Say…").
//! Both start from the Live view, or by themselves when a person is seen in a
//! Home / Away / Night mode that asks for it ([`respond`]).

use crate::clock::{DateTime, Local};
use crate::config::CameraConfig;
use crate::manager::Manager;
use crate::sync::MutexExt;
use anyhow::{Result, bail};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Cameras with the siren going (taking one out stops it).
static RUNNING: Mutex<Option<HashSet<String>>> = Mutex::new(None);

pub fn is_running(camera: &str) -> bool {
    RUNNING.locked().as_ref().is_some_and(|s| s.contains(camera))
}

/// Mark the siren as going; false when it already is.
pub fn begin(camera: &str) -> bool {
    RUNNING.locked().get_or_insert_with(HashSet::new).insert(camera.to_string())
}

pub fn stop(camera: &str) {
    if let Some(s) = RUNNING.locked().as_mut() {
        s.remove(camera);
    }
}

pub fn running() -> Vec<String> {
    RUNNING.locked().as_ref().map(|s| s.iter().cloned().collect()).unwrap_or_default()
}

/// The siren sounds to choose from (Settings → Voice, siren & talking): (setting value, name shown).
pub const TONES: &[(&str, &str)] = &[
    ("wail", "Wail: slow rise and fall"),
    ("yelp", "Yelp: fast rise and fall"),
    ("hilo", "Two-tone: high, low, high, low"),
    ("whoop", "Whoop: rising sweeps"),
    ("alarm", "Intruder alarm: fast beeping"),
];

/// The alarm in the tone chosen (an unknown one is the wail), 8 kHz, with a
/// hard edge so small camera speakers sound loud.
pub fn tone(kind: &str, seconds: f32) -> Vec<i16> {
    let n = (seconds * 8000.0) as usize;
    let mut out = Vec::with_capacity(n);
    let mut phase = 0f32;
    for i in 0..n {
        let t = i as f32 / 8000.0;
        // The pitch at this moment (Hz), and whether the sound is on.
        let (f, on) = match kind {
            // Up and down about four times a second.
            "yelp" => {
                let c = (t / 0.28).fract();
                (700.0 + 900.0 * if c < 0.5 { c * 2.0 } else { 2.0 - c * 2.0 }, true)
            }
            // Two steady notes, half a second each.
            "hilo" => (if ((t / 0.5) as u32).is_multiple_of(2) { 960.0 } else { 720.0 }, true),
            // A rise from low to high in 0.8 s, then a short pause.
            "whoop" => {
                let c = (t / 1.1).fract() * 1.1;
                (500.0 + 1100.0 * (c / 0.8).min(1.0), c < 0.8)
            }
            // A high beep five times a second.
            "alarm" => (2600.0, (t / 0.2).fract() < 0.6),
            // The wail: up for most of 1.2 s, quickly back down.
            _ => {
                let c = (t / 1.2).fract();
                (650.0 + 850.0 * if c < 0.75 { c / 0.75 } else { 1.0 - (c - 0.75) / 0.25 }, true)
            }
        };
        phase = (phase + f / 8000.0).fract();
        let s = if on { (phase * std::f32::consts::TAU).sin() } else { 0.0 };
        // Soft-clipped: nearly as loud as a sound can be, without crackling.
        let v = (s * 6.0).tanh();
        // A short fade in at the very start.
        let fade = (i as f32 / 400.0).min(1.0);
        out.push((v * fade * 32600.0) as i16);
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_tone_is_loud_and_long_enough() {
        for (kind, _) in super::TONES.iter().chain([("unknown", "")].iter()) {
            let w = super::tone(kind, 2.0);
            assert_eq!(w.len(), 16000, "{kind}");
            assert!(w.iter().map(|s| s.unsigned_abs()).max().unwrap() > 32000, "{kind}");
            // (Those without pauses: within 1 dB of the loudest there is.)
            if !["whoop", "alarm"].contains(kind) {
                let rms = (w.iter().map(|&s| (s as f64).powi(2)).sum::<f64>() / w.len() as f64).sqrt();
                assert!(rms > 32768.0 * 0.89, "{kind}: {rms}");
            }
        }
    }

    #[test]
    fn running_set() {
        assert!(super::begin("x1"));
        assert!(!super::begin("x1"));
        assert!(super::is_running("x1"));
        super::stop("x1");
        assert!(!super::is_running("x1"));
    }
}

/// Something is about to be said through this camera (its "Say…" box was opened): its speaker is connected and turned up
/// now, so that nothing is waited for once a phrase is chosen.
pub fn ready(cam: &CameraConfig) {
    crate::talk::warm(&cam.id, &talk_url(cam));
    let cam = cam.clone();
    tokio::spawn(async move { full_volume(&cam).await });
}

/// The ready phrases, and what the siren says, are made ahead (and again when a phrase or the voice changes): making one
/// takes up to a few seconds, which was waited for the first time each was said. Only with a camera that can talk.
pub async fn prepare(m: Arc<Manager>) {
    let mut done = String::new();
    tokio::time::sleep(Duration::from_secs(20)).await;
    loop {
        let cfg = m.config();
        let t = cfg.tts.clone();
        let now = format!("{t:?}");
        if now != done && cfg.cameras.iter().any(|c| c.talk && c.enabled) {
            let mut all = true;
            for (text, t) in t.phrases.iter().map(|p| (p, t.clone())).chain(t.siren_messages.iter().filter(|_| t.siren_voice).map(|p| (p, warning_voice(&t)))) {
                if !text.trim().is_empty()
                    && let Err(e) = crate::tts::speak(&cfg.server.ffmpeg_path, text, &t).await
                {
                    tracing::debug!("“{text}” isn't ready to be said: {e:#}");
                    all = false;
                }
            }
            // (One that failed, or a voice still being downloaded: once more in a while.)
            if all && !crate::tts::downloading(&t) {
                done = now;
            } else {
                tokio::time::sleep(Duration::from_secs(300)).await;
            }
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

/// How the siren speaks: as set, at its loudest and without the chime.
fn warning_voice(t: &crate::config::TtsConfig) -> crate::config::TtsConfig {
    crate::config::TtsConfig { chime: false, volume: 100, ..t.clone() }
}

/// The camera's speaker address (its own talk address, or the camera's).
fn talk_url(cam: &CameraConfig) -> String {
    if cam.talk_url.trim().is_empty() { cam.url.clone() } else { cam.talk_url.trim().to_string() }
}

/// Turn the camera's own speaker up to full, where it can be set over ONVIF: what is sent can't be louder than that. At
/// most once an hour for each camera, also when it can't (a wrong login isn't tried again and again).
async fn full_volume(cam: &CameraConfig) {
    static ASKED: Mutex<Option<HashMap<String, std::time::Instant>>> = Mutex::new(None);
    let now = std::time::Instant::now();
    {
        let mut a = ASKED.locked();
        let a = a.get_or_insert_with(HashMap::new);
        if a.get(&cam.id).is_some_and(|t| now.duration_since(*t) < Duration::from_secs(3600)) {
            return;
        }
        a.insert(cam.id.clone(), now);
    }
    // (Another GAZE's camera is that GAZE's to set.)
    if cam.remote.is_some() {
        return;
    }
    let Ok(t) = crate::onvif::Target::from(cam, &cam.ptz) else { return };
    let name = cam.name.clone();
    match crate::onvif::Onvif::default().speaker_to_full(&t).await {
        Ok(Some((was, now))) => tracing::info!("[{name}] the camera's speaker was at {was}: turned up to {now}, the loudest it goes"),
        Ok(None) => {}
        Err(e) => tracing::debug!("[{name}] the camera's speaker volume can't be set from here: {e:#}"),
    }
}

/// Sound the siren on a camera with two-way audio, in the background, for the
/// set time or until stopped (Settings → Voice, siren & talking). Returns how long.
/// `who`: for the log (a user's name, or what started it).
pub async fn sound(m: Arc<Manager>, cam: CameraConfig, who: String) -> Result<u32> {
    let cfg = m.config();
    // Connect first, so a camera that can't play it says so now.
    let mut talk = crate::talk::Talk::open(&cam.id, &talk_url(&cam)).await?;
    if !begin(&cam.id) {
        talk.stop().await;
        bail!("the siren is already sounding on this camera");
    }
    tracing::warn!("[{}] siren sounded by {who}", cam.name);
    // (Beside it: the siren doesn't wait for this.)
    tokio::spawn({
        let cam = cam.clone();
        async move { full_volume(&cam).await }
    });
    let t = cfg.tts.clone();
    let ffmpeg = cfg.server.ffmpeg_path.clone();
    let seconds = t.siren_seconds.clamp(5, 300);
    // The warnings are made while the first wail plays.
    let voices = tokio::spawn({
        let (t, name) = (t.clone(), cam.name.clone());
        async move {
            let mut v = Vec::new();
            if t.siren_voice {
                let plain = warning_voice(&t);
                for msg in &t.siren_messages {
                    match crate::tts::speak(&ffmpeg, msg, &plain).await {
                        Ok(s) => v.push(s),
                        Err(e) => tracing::warn!("[{name}] the siren can't say “{msg}”: {e:#}"),
                    }
                }
            }
            v
        }
    });
    let id2 = cam.id.clone();
    let name = cam.name.clone();
    let tone = t.siren_tone;
    tokio::spawn(async move {
        let end = std::time::Instant::now() + Duration::from_secs(seconds as u64);
        let from = Local::now();
        let mut kept: Vec<i16> = Vec::new();
        let mut voices = Some(voices);
        let mut said: Vec<Vec<i16>> = Vec::new();
        let mut turn = 0usize;
        let mut broke = None;
        'outer: while std::time::Instant::now() < end && is_running(&id2) {
            for chunk in self::tone(&tone, 4.8).chunks(800) {
                if !is_running(&id2) || std::time::Instant::now() >= end {
                    break 'outer;
                }
                if let Err(e) = talk.send(chunk).await {
                    broke = Some(e);
                    break 'outer;
                }
                kept.extend_from_slice(chunk);
            }
            let _ = talk.tick().await;
            if let Some(v) = voices.take() {
                said = v.await.unwrap_or_default();
            }
            if !said.is_empty() {
                let msg = said[turn % said.len()].clone();
                turn += 1;
                for chunk in msg.chunks(800) {
                    if !is_running(&id2) {
                        break 'outer;
                    }
                    if let Err(e) = talk.send(chunk).await {
                        broke = Some(e);
                        break 'outer;
                    }
                    kept.extend_from_slice(chunk);
                }
            }
        }
        talk.stop().await;
        stop(&id2);
        match broke {
            Some(e) => tracing::warn!("[{name}] the siren broke off after {:.0} s of {seconds}: {e:#}", kept.len() as f64 / 8000.0),
            None => tracing::info!("[{name}] siren stopped"),
        }
        if let Some(c) = m.camera(&id2)
            && let Err(e) = crate::talkmix::save(&c.dir, from, &kept)
        {
            tracing::warn!("[{name}] couldn't keep the sound of the siren: {e:#}");
        }
    });
    Ok(seconds)
}

/// The camera says `text` (the chosen voice, Settings → Voice, siren & talking).
/// One after another: messages sent quickly wait their turn, and so do
/// messages while someone talks or the siren sounds (up to 2 minutes).
/// Returns how many seconds it spoke.
pub async fn say(m: &Arc<Manager>, cam: &CameraConfig, text: &str, who: &str) -> Result<f64> {
    let cfg = m.config();
    let line = {
        static LINES: std::sync::LazyLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = std::sync::LazyLock::new(Default::default);
        LINES.locked().entry(cam.id.clone()).or_default().clone()
    };
    let url = talk_url(cam);
    // The speech is made while the camera's speaker is connected (both take
    // a moment; one after the other, they added up).
    let speech = crate::tts::speak(&cfg.server.ffmpeg_path, text, &cfg.tts);
    let connect = async {
        let turn = line.lock().await;
        let waited = std::time::Instant::now();
        loop {
            match crate::talk::Talk::open(&cam.id, &url).await {
                Ok(t) => break Ok((turn, t)),
                Err(e) if format!("{e}").contains("already talking") && waited.elapsed() < Duration::from_secs(120) => {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
                Err(e) => break Err(e),
            }
        }
    };
    // (Beside it: nothing said waits for this.)
    tokio::spawn({
        let cam = cam.clone();
        async move { full_volume(&cam).await }
    });
    let (samples, connected) = tokio::join!(speech, connect);
    let samples = match samples {
        Ok(s) => s,
        Err(e) => {
            if let Ok((_, t)) = connected
                && let Some(t) = t.keep(&url)
            {
                t.stop().await;
            }
            return Err(e);
        }
    };
    let (_turn, mut talk) = connected?;
    tracing::info!("[{}] {who} had the camera say: {}", cam.name, text.trim());
    let from = Local::now();
    // Played in real time, a tenth of a second at a time.
    let start = tokio::time::Instant::now();
    for (i, chunk) in samples.chunks(800).enumerate() {
        talk.send(chunk).await?;
        tokio::time::sleep_until(start + Duration::from_millis(100 * (i as u64 + 1)) - Duration::from_millis(40)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    if let Some(talk) = talk.keep(&url) {
        talk.stop().await;
    }
    if let Some(c) = m.camera(&cam.id)
        && let Err(e) = crate::talkmix::save(&c.dir, from, &samples)
    {
        tracing::warn!("[{}] couldn't keep what was said: {e:#}", cam.name);
    }
    Ok(samples.len() as f64 / 8000.0)
}

/// What a mode does by itself when a person is seen (Settings → Home / Away /
/// Night): nothing (""), a spoken warning ("say") or the siren ("siren").
pub const RESPONSES: &[&str] = &["", "say", "siren"];

/// The same camera answers again only after this long.
const RESPOND_GAP: Duration = Duration::from_secs(180);

/// Has a person come into view since the last look, in a new alert or in one going on? (`seen`: when the last one did, per
/// camera; at the first look at a camera that is now, so nobody from before GAZE started is answered.)
fn new_person(seen: &mut HashMap<String, DateTime<Local>>, camera: &str, events: &[crate::events::Event], now: DateTime<Local>) -> bool {
    let last = seen.entry(camera.to_string()).or_insert(now);
    let newest = events.iter().filter_map(|e| e.first_seen(|k| k == "person")).max().filter(|at| at > last);
    *last = newest.unwrap_or(*last);
    newest.is_some()
}

/// The mode's answer to a person seen, on the cameras with two-way audio that
/// the mode includes (its cameras; snoozed cameras stay quiet). Never part of
/// recording: it only reads the alerts.
pub async fn respond(m: Arc<Manager>) {
    let mut seen: HashMap<String, DateTime<Local>> = HashMap::new();
    let mut last_answer: HashMap<String, std::time::Instant> = HashMap::new();
    let mut tick = tokio::time::interval(Duration::from_secs(2));
    loop {
        tick.tick().await;
        let cfg = m.config();
        let now = Local::now();
        let mode = cfg.mode_now().to_string();
        let mc = cfg.modes.mode(&mode).clone();
        for rt in m.cameras() {
            let cam = &rt.cfg;
            // (Looked at whatever the mode, so that who came before it was changed isn't answered now.)
            let fresh = new_person(&mut seen, &cam.id, &rt.events.recent(), now);
            if !fresh || mc.respond.is_empty() || !cam.talk || !(mc.cameras.is_empty() || mc.cameras.contains(&cam.id)) || crate::notify::snoozed_until(&cam.id).is_some() {
                continue;
            }
            if last_answer.get(&cam.id).is_some_and(|t| t.elapsed() < RESPOND_GAP) || is_running(&cam.id) {
                continue;
            }
            last_answer.insert(cam.id.clone(), std::time::Instant::now());
            let (m, cam, what, mode) = (m.clone(), cam.clone(), mc.respond.clone(), mode.clone());
            tokio::spawn(async move {
                let who = format!("the {mode} mode (a person was seen)");
                let r = if what == "siren" {
                    sound(m, cam.clone(), who).await.map(|_| ())
                } else {
                    let text = m.config().tts.siren_messages.first().cloned().unwrap_or_else(|| "Warning! You are being recorded.".into());
                    say(&m, &cam, &text, &who).await.map(|_| ())
                };
                if let Err(e) = r {
                    tracing::warn!("[{}] couldn't answer the person seen ({what}): {e:#}", cam.name);
                }
            });
        }
    }
}

#[cfg(test)]
mod respond_tests {
    use super::*;

    #[test]
    fn a_person_is_answered_once_when_they_come_into_view() {
        let began = Local::now();
        let at = |s: i64| began + crate::clock::Duration::seconds(s);
        // An alert: when it began, and when each kind was first seen in it.
        let ev = |start: i64, seen: &[(&str, i64)]| {
            let labels: Vec<_> = seen.iter().map(|(l, s)| serde_json::json!({"label": l, "score": 0.9, "first": at(*s)})).collect();
            serde_json::from_value::<crate::events::Event>(serde_json::json!({"id": "x", "camera": "c", "start": at(start), "end": at(start), "labels": labels})).unwrap()
        };
        let mut seen = HashMap::new();
        // From before GAZE looked: not answered.
        assert!(!new_person(&mut seen, "c", &[ev(-30, &[("person", -30)])], at(0)));
        assert!(!new_person(&mut seen, "c", &[ev(5, &[("vehicle", 5)])], at(6)));
        // Three minutes later someone walks up, in the same alert.
        let joined = ev(5, &[("vehicle", 5), ("person", 185)]);
        assert!(new_person(&mut seen, "c", std::slice::from_ref(&joined), at(186)));
        assert!(!new_person(&mut seen, "c", std::slice::from_ref(&joined), at(188)), "once");
        // The next alert; and one that began with motion before GAZE first looked.
        assert!(new_person(&mut seen, "c", &[joined, ev(400, &[("person", 401)])], at(402)));
        assert!(!new_person(&mut seen, "d", &[], at(0)) && new_person(&mut seen, "d", &[ev(-300, &[("person", 10)])], at(11)));
    }
}
