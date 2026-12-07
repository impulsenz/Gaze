//! A deterrent siren through a camera's speaker: a loud alarm (its tone is
//! chosen in Settings → Voice & talking, [`TONES`]) with spoken warnings in between ("The homeowner has been notified"), for a
//! set time or until stopped.

use crate::sync::MutexExt;
use std::collections::HashSet;
use std::sync::Mutex;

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

/// The siren sounds to choose from (Settings → Voice & talking): (setting value, name shown).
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
        // Soft-clipped: louder without crackling.
        let v = (s * 2.2).tanh() / 2.2f32.tanh();
        // A short fade in at the very start.
        let fade = (i as f32 / 400.0).min(1.0);
        out.push((v * fade * 30000.0) as i16);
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
            assert!(w.iter().map(|s| s.unsigned_abs()).max().unwrap() > 25000, "{kind}");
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
