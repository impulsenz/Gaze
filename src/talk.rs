//! Two-way audio: talk through a camera's speaker.
//!
//! Uses the ONVIF audio backchannel (ONVIF Streaming spec, also supported by
//! many Dahua, Hikvision, Amcrest, Axis… cameras): an RTSP DESCRIBE with
//! `Require: www.onvif.org/ver20/backchannel` lists an extra audio track
//! marked `sendonly`; after SETUP and PLAY the client sends RTP audio on it.
//!
//! The browser sends 16-bit mono PCM at 8 kHz over a WebSocket; it is
//! encoded to G.711 (μ-law or A-law, whichever the camera asks for) and sent
//! in 20 ms RTP packets, interleaved on the RTSP connection.

use crate::rtsp::{Rtsp, Target, param};
use crate::sync::MutexExt;
use anyhow::{Context, Result, anyhow, bail};
use std::collections::HashSet;
use std::sync::Mutex;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

const BACKCHANNEL: &str = "www.onvif.org/ver20/backchannel";
/// Samples per RTP packet (20 ms at 8 kHz).
const PACKET: usize = 160;

/// Cameras someone is talking through right now (one at a time each).
static BUSY: Mutex<Option<HashSet<String>>> = Mutex::new(None);

/// Why there's no talking through a camera at an address.
#[derive(Debug)]
pub enum NoTalk {
    /// It has no stream there.
    WrongAddress,
    NoSpeaker,
    /// Its speaker takes only this kind of sound.
    Wants(String),
}

impl std::fmt::Display for NoTalk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::WrongAddress => f.write_str("the camera doesn't know this address (404)"),
            Self::NoSpeaker => f.write_str("this camera doesn't offer two-way audio (no ONVIF audio backchannel)"),
            Self::Wants(codec) => write!(f, "the camera's speaker wants {codec} audio, which GAZE can't send yet (G.711 only)"),
        }
    }
}

impl std::error::Error for NoTalk {}

/// The camera's speaker track, from the DESCRIBE answer.
#[derive(Debug, PartialEq)]
struct Speaker {
    control: String,
    payload: u8,
    /// "PCMU" or "PCMA".
    codec: String,
}

fn find_speaker(sdp: &str, base: &str) -> Result<Speaker> {
    let mut other = None;
    for media in sdp.split("\nm=").skip(1) {
        let lines: Vec<&str> = media.lines().map(str::trim).collect();
        if !lines[0].starts_with("audio") || !lines.contains(&"a=sendonly") {
            continue;
        }
        let pts: Vec<u8> = lines[0].split_whitespace().skip(3).filter_map(|p| p.parse().ok()).collect();
        let name_of = |pt: u8| {
            lines.iter().find_map(|l| l.strip_prefix(&format!("a=rtpmap:{pt} "))).map(|r| r.split('/').next().unwrap_or("").to_ascii_uppercase()).unwrap_or_else(|| match pt {
                0 => "PCMU".into(),
                8 => "PCMA".into(),
                _ => format!("type {pt}"),
            })
        };
        let control = lines.iter().find_map(|l| l.strip_prefix("a=control:")).unwrap_or("*");
        let control = if control.starts_with("rtsp://") {
            control.to_string()
        } else if control == "*" {
            base.to_string()
        } else {
            format!("{}/{}", base.trim_end_matches('/'), control.trim_start_matches('/'))
        };
        for &pt in &pts {
            let codec = name_of(pt);
            if codec == "PCMU" || codec == "PCMA" {
                return Ok(Speaker { control, payload: pt, codec });
            }
        }
        other = pts.first().map(|&pt| name_of(pt));
    }
    Err(other.map_or(NoTalk::NoSpeaker, NoTalk::Wants).into())
}

/// Connect and ask for the speaker: the connection, the stream's own address and its speaker track.
async fn connect(url: &str) -> Result<(Rtsp, String, Speaker)> {
    let t = Target::parse(url).ok_or_else(|| anyhow!("two-way audio needs the camera's rtsp:// address"))?;
    let uri = t.url.clone();
    let mut rtsp = Rtsp::connect(t, Some(BACKCHANNEL)).await?;
    let r = rtsp.describe(&uri).await?;
    match r.status {
        200 => {}
        551 => return Err(NoTalk::NoSpeaker.into()),
        404 => return Err(NoTalk::WrongAddress.into()),
        s => bail!("the camera answered {s} to DESCRIBE"),
    }
    let base = r.header("content-base").or(r.header("content-location")).unwrap_or(&uri).to_string();
    let speaker = find_speaker(&r.body, &base)?;
    Ok((rtsp, base, speaker))
}

/// The sound the camera's speaker takes ("PCMU" or "PCMA"), without playing anything.
pub async fn speaker_of(url: &str) -> Result<String> {
    connect(url).await.map(|(_, _, s)| s.codec)
}

/// G.711 μ-law.
fn ulaw(s: i16) -> u8 {
    const BIAS: i32 = 0x84;
    let mut v = s as i32;
    let sign = if v < 0 {
        v = -v;
        0x80
    } else {
        0
    };
    v = (v.min(32635)) + BIAS;
    let exp = (7 - (v as u32).leading_zeros().saturating_sub(17).min(7)) as i32;
    let mant = (v >> (exp + 3)) & 0x0f;
    !(sign | (exp << 4) as u8 | mant as u8)
}

/// G.711 A-law.
fn alaw(s: i16) -> u8 {
    let mut v = s as i32;
    let sign = if v >= 0 { 0xd5u8 } else { 0x55 };
    if v < 0 {
        v = -v - 1;
    }
    v = v.min(32767);
    let out = if v < 256 {
        (v >> 4) as u8
    } else {
        let exp = 31 - (v as u32).leading_zeros() as i32 - 7; // 1..7
        ((exp << 4) | ((v >> (exp + 3)) & 0x0f)) as u8
    };
    out ^ sign
}

/// An open speaker: send audio with `send`, close with `stop`.
pub struct Talk {
    /// A Tapo camera's own speaker connection (instead of RTSP).
    tapo: Option<crate::tapo::Speaker>,
    rtsp: Option<Rtsp>,
    channel: u8,
    speaker: Speaker,
    seq: u16,
    ts: u32,
    ssrc: u32,
    pending: Vec<i16>,
    camera: String,
    last_keepalive: std::time::Instant,
    /// When the next packet is due to play (for sending at playing speed).
    play_at: std::time::Instant,
    uri: String,
}

impl Talk {
    pub fn codec(&self) -> &str {
        if self.tapo.is_some() { "PCMA" } else { &self.speaker.codec }
    }

    pub async fn open(camera: &str, url: &str) -> Result<Talk> {
        {
            let mut busy = BUSY.locked();
            let busy = busy.get_or_insert_with(HashSet::new);
            if !busy.insert(camera.to_string()) {
                bail!("someone else is already talking through this camera");
            }
        }
        match Self::open_inner(camera, url).await {
            Ok(t) => Ok(t),
            Err(e) => {
                release(camera);
                Err(e)
            }
        }
    }

    async fn open_inner(camera: &str, url: &str) -> Result<Talk> {
        if crate::tapo::is_tapo(url) {
            let sp = crate::tapo::Speaker::open(url).await?;
            return Ok(Talk {
                tapo: Some(sp),
                rtsp: None,
                channel: 0,
                speaker: Speaker { codec: "PCMA".into(), payload: 8, control: String::new() },
                seq: 0,
                ts: 0,
                ssrc: 0,
                pending: Vec::new(),
                camera: camera.to_string(),
                last_keepalive: std::time::Instant::now(),
                play_at: std::time::Instant::now(),
                uri: String::new(),
            });
        }
        let (mut rtsp, base, speaker) = connect(url).await?;
        let r = rtsp.request("SETUP", &speaker.control, &[("Transport", "RTP/AVP/TCP;unicast;interleaved=0-1")]).await?;
        if r.status != 200 {
            bail!("the camera answered {} when setting up its speaker", r.status);
        }
        let channel = r.header("transport").and_then(|t| param(t, "interleaved")).and_then(|i| i.split('-').next().and_then(|c| c.parse().ok())).unwrap_or(0);
        rtsp.session = r.header("session").map(|s| s.split(';').next().unwrap_or("").trim().to_string());
        let r = rtsp.request("PLAY", &base, &[("Range", "npt=0.000-")]).await?;
        if r.status != 200 {
            bail!("the camera answered {} to PLAY", r.status);
        }
        Ok(Talk {
            tapo: None,
            rtsp: Some(rtsp),
            channel,
            speaker,
            seq: rand_core::RngCore::next_u32(&mut rand_core::OsRng) as u16,
            ts: rand_core::RngCore::next_u32(&mut rand_core::OsRng),
            ssrc: rand_core::RngCore::next_u32(&mut rand_core::OsRng),
            pending: Vec::new(),
            camera: camera.to_string(),
            last_keepalive: std::time::Instant::now(),
            play_at: std::time::Instant::now(),
            uri: base,
        })
    }

    /// Send 8 kHz mono samples to the camera's speaker, at playing speed:
    /// at most a tenth of a second ahead of real time (a sound made in one
    /// go, like the doorbell chime, is spread out; speech arrives in real
    /// time anyway). Cameras play packets as they come, so a burst would be
    /// sped up or lost.
    pub async fn send(&mut self, samples: &[i16]) -> Result<()> {
        self.pending.extend_from_slice(samples);
        let n = self.pending.len() / PACKET * PACKET;
        let chunks: Vec<Vec<i16>> = self.pending[..n].chunks(PACKET).map(<[i16]>::to_vec).collect();
        self.pending.drain(..n);
        let step = Duration::from_millis((PACKET as u64 * 1000) / 8000);
        for chunk in chunks {
            let now = std::time::Instant::now();
            if self.play_at < now {
                self.play_at = now;
            }
            if self.play_at > now + Duration::from_millis(100) {
                tokio::time::sleep(self.play_at - now - Duration::from_millis(100)).await;
            }
            self.play_at += step;
            if let Some(t) = self.tapo.as_mut() {
                let a: Vec<u8> = chunk.iter().map(|&s| alaw(s)).collect();
                t.send(&a).await?;
                continue;
            }
            let Some(rtsp) = self.rtsp.as_mut() else { bail!("not connected") };
            let len = (12 + PACKET) as u16;
            let mut out = Vec::with_capacity(4 + 12 + PACKET);
            out.extend_from_slice(&[b'$', self.channel]);
            out.extend_from_slice(&len.to_be_bytes());
            out.extend_from_slice(&[0x80, self.speaker.payload & 0x7f]);
            out.extend_from_slice(&self.seq.to_be_bytes());
            out.extend_from_slice(&self.ts.to_be_bytes());
            out.extend_from_slice(&self.ssrc.to_be_bytes());
            let pcmu = self.speaker.codec == "PCMU";
            out.extend(chunk.iter().map(|&s| if pcmu { ulaw(s) } else { alaw(s) }));
            self.seq = self.seq.wrapping_add(1);
            self.ts = self.ts.wrapping_add(PACKET as u32);
            rtsp.wr.write_all(&out).await.context("the camera closed the connection")?;
        }
        Ok(())
    }

    /// Call now and then: keeps the camera from closing the session, and
    /// reads anything it sent so its buffers don't fill up.
    pub async fn tick(&mut self) -> Result<()> {
        if let Some(t) = self.tapo.as_mut() {
            return t.tick().await;
        }
        let Some(rtsp) = self.rtsp.as_mut() else { return Ok(()) };
        // Drain whatever arrived (answers, RTCP) without waiting.
        while let Ok(r) = tokio::time::timeout(Duration::from_millis(1), rtsp.rd.fill_buf()).await {
            let n = r?.len();
            if n == 0 {
                bail!("the camera closed the connection");
            }
            rtsp.rd.consume(n);
        }
        if self.last_keepalive.elapsed() > Duration::from_secs(25) {
            self.last_keepalive = std::time::Instant::now();
            let uri = self.uri.clone();
            rtsp.send("GET_PARAMETER", &uri, &[]).await?;
        }
        Ok(())
    }

    pub async fn stop(mut self) {
        if let Some(t) = self.tapo.take() {
            t.stop().await;
            return;
        }
        let uri = self.uri.clone();
        if let Some(rtsp) = self.rtsp.as_mut() {
            let _ = tokio::time::timeout(Duration::from_secs(2), rtsp.send("TEARDOWN", &uri, &[])).await;
        }
    }
}

fn release(camera: &str) {
    if let Some(b) = BUSY.locked().as_mut() {
        b.remove(camera);
    }
}

impl Drop for Talk {
    fn drop(&mut self) {
        release(&self.camera);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn g711() {
        // Reference values from the ITU G.711 tables.
        assert_eq!(ulaw(0), 0xff);
        assert_eq!(ulaw(-1), 0x7f);
        assert_eq!(ulaw(32767), 0x80);
        assert_eq!(ulaw(-32768), 0x00);
        assert_eq!(alaw(0), 0xd5);
        assert_eq!(alaw(-1), 0x55);
        assert_eq!(alaw(32767), 0xaa);
        assert_eq!(alaw(-32768), 0x2a);
        assert_eq!(ulaw(1000), 0xce);
        assert_eq!(alaw(1000), 0xfa);
    }

    #[test]
    fn speaker_track() {
        let sdp = "v=0\r\no=- 0 0 IN IP4 0.0.0.0\r\ns=x\r\nm=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\na=control:trackID=0\r\na=recvonly\r\n\
                   m=audio 0 RTP/AVP 8\r\na=rtpmap:8 PCMA/8000\r\na=control:trackID=1\r\na=recvonly\r\n\
                   m=audio 0 RTP/AVP 0\r\na=rtpmap:0 PCMU/8000\r\na=control:trackID=5\r\na=sendonly\r\n";
        let s = find_speaker(sdp, "rtsp://cam/stream/").unwrap();
        assert_eq!(s, Speaker { control: "rtsp://cam/stream/trackID=5".into(), payload: 0, codec: "PCMU".into() });
        assert!(find_speaker(&sdp.replace("a=sendonly", "a=recvonly"), "rtsp://cam").is_err());
    }
}
