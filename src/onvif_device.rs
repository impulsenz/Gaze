//! Camera settings over ONVIF: device information, network (IP address,
//! DHCP, gateway, DNS, host name), date & time, video streams (resolution,
//! frame rate, bitrate) and picture (brightness, contrast, colour,
//! sharpness, day/night, backlight compensation, wide dynamic range and
//! white balance).
//!
//! Cameras differ in what they allow; each part is read separately and a
//! part the camera doesn't support is reported instead of failing the rest.
//!
//! Also what a camera offers by itself, for `camcheck.rs`: the addresses of
//! its streams, and whether it can move.

use crate::address;
use crate::onvif::{Onvif, Target, attr_values, capability_xaddr, ptz_profile, tag_text, xml_escape, xml_unescape};
use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const DEVICE: &str = "http://www.onvif.org/ver10/device/wsdl";
const MEDIA1: &str = "http://www.onvif.org/ver10/media/wsdl";
const MEDIA2: &str = "http://www.onvif.org/ver20/media/wsdl";
const IMAGING: &str = "http://www.onvif.org/ver20/imaging/wsdl";
const PTZ: &str = "http://www.onvif.org/ver20/ptz/wsdl";

// ---------------------------------------------------------------- XML helpers

/// Every element with local name `name`: (opening tag text, inner XML).
pub fn elements<'a>(xml: &'a str, name: &str) -> Vec<(&'a str, &'a str)> {
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some(i) = xml[pos..].find('<') {
        let start = pos + i + 1;
        let Some(e) = xml[start..].find('>') else {
            break;
        };
        let end = start + e;
        let tag = &xml[start..end];
        let qname = tag.split_whitespace().next().unwrap_or("");
        let local = qname.rsplit(':').next().unwrap_or(qname);
        if local == name && !tag.starts_with('/') && !tag.starts_with('?') {
            if tag.ends_with('/') {
                out.push((tag, ""));
            } else if let Some(c) = xml[end + 1..].find(&format!("</{qname}>")) {
                out.push((tag, &xml[end + 1..end + 1 + c]));
                pos = end + 1 + c;
                continue;
            }
        }
        pos = end + 1;
    }
    out
}

fn text(xml: &str, name: &str) -> String {
    tag_text(xml, name).unwrap_or_default()
}

/// A moment, as a camera's clock is set to it.
fn utc_xml(d: crate::clock::DateTime<crate::clock::Utc>) -> String {
    format!(
        "<UTCDateTime><tt:Time><tt:Hour>{}</tt:Hour><tt:Minute>{}</tt:Minute><tt:Second>{}</tt:Second></tt:Time><tt:Date><tt:Year>{}</tt:Year><tt:Month>{}</tt:Month><tt:Day>{}</tt:Day></tt:Date></UTCDateTime>",
        d.hour(),
        d.minute(),
        d.second(),
        d.year(),
        d.month(),
        d.day()
    )
}

fn num(xml: &str, name: &str) -> Option<f64> {
    tag_text(xml, name).and_then(|v| v.trim().parse().ok())
}

pub fn attr(tag: &str, a: &str) -> Option<String> {
    let key = format!("{a}=\"");
    let i = tag.find(&key)? + key.len();
    Some(tag[i..].split('"').next()?.to_string())
}

/// Replace the text of the first element `name` inside `xml`.
fn set_text(xml: &str, name: &str, value: &str) -> String {
    let mut pos = 0;
    while let Some(i) = xml[pos..].find('<') {
        let start = pos + i + 1;
        let Some(e) = xml[start..].find('>') else {
            break;
        };
        let end = start + e;
        let tag = &xml[start..end];
        let qname = tag.split_whitespace().next().unwrap_or("");
        let local = qname.rsplit(':').next().unwrap_or(qname);
        if local == name
            && !tag.starts_with('/')
            && !tag.ends_with('/')
            && let Some(c) = xml[end + 1..].find("</")
        {
            return format!("{}{}{}", &xml[..end + 1], xml_escape(value), &xml[end + 1 + c..]);
        }
        pos = end + 1;
    }
    xml.to_string()
}

/// Namespace declarations of a reply, so a piece of it can be sent back.
fn namespaces(xml: &str) -> String {
    let mut seen = BTreeMap::new();
    let mut rest = xml;
    while let Some(i) = rest.find("xmlns:") {
        let r = &rest[i + 6..];
        if let Some(eq) = r.find("=\"") {
            let prefix = &r[..eq];
            let v = &r[eq + 2..];
            if let Some(q) = v.find('"')
                && !prefix.contains(|c: char| c.is_whitespace() || c == '>')
            {
                seen.entry(prefix.to_string()).or_insert_with(|| v[..q].to_string());
            }
        }
        rest = r;
    }
    seen.iter().map(|(p, u)| format!(r#" xmlns:{p}="{u}""#)).collect()
}

// ---------------------------------------------------------------- data

#[derive(Debug, Clone, Serialize, Default)]
pub struct DeviceInfo {
    pub manufacturer: String,
    pub model: String,
    pub firmware: String,
    pub serial: String,
    pub hardware: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Network {
    #[serde(default)]
    pub token: String,
    #[serde(default)]
    pub mac: String,
    pub dhcp: bool,
    pub ip: String,
    pub prefix: u8,
    pub gateway: String,
    pub dns: Vec<String>,
    #[serde(default)]
    pub dns_dhcp: bool,
    pub hostname: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TimeSettings {
    /// "NTP" or "Manual".
    pub mode: String,
    pub tz: String,
    pub ntp_dhcp: bool,
    pub ntp: Vec<String>,
    /// The camera's clock (UTC), if it reported it.
    #[serde(default)]
    pub utc: Option<String>,
}

/// What a camera's clock says.
#[derive(Debug, Clone)]
pub struct Clock {
    /// Seconds ahead of this computer (behind: less than 0).
    pub ahead: f64,
    /// How far the time it shows is ahead of UTC, in seconds, if it says.
    pub shown: Option<i32>,
    pub tz: String,
    pub daylight: bool,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct VideoStream {
    pub token: String,
    pub name: String,
    pub encoding: String,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub bitrate: u32,
    pub gov: u32,
    pub resolutions: Vec<(u32, u32)>,
    pub fps_options: Vec<f64>,
    pub fps_min: f64,
    pub fps_max: f64,
    pub bitrate_min: u32,
    pub bitrate_max: u32,
    pub encodings: Vec<String>,
    /// "media2" (supports H.265) or "media1".
    pub service: String,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct Imaging {
    pub source: String,
    pub brightness: Option<f64>,
    pub contrast: Option<f64>,
    pub saturation: Option<f64>,
    pub sharpness: Option<f64>,
    pub ir_cut: Option<String>,
    /// Backlight compensation ("ON" / "OFF") and its strength.
    pub backlight: Option<String>,
    pub backlight_level: Option<f64>,
    /// Wide dynamic range ("ON" / "OFF") and its strength.
    pub wdr: Option<String>,
    pub wdr_level: Option<f64>,
    /// White balance ("AUTO" / "MANUAL").
    pub white_balance: Option<String>,
    pub ranges: BTreeMap<String, (f64, f64)>,
    pub ir_modes: Vec<String>,
    pub backlight_modes: Vec<String>,
    pub wdr_modes: Vec<String>,
    pub white_balance_modes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct DeviceReport {
    pub info: Option<DeviceInfo>,
    pub network: Option<Network>,
    pub time: Option<TimeSettings>,
    pub video: Vec<VideoStream>,
    pub imaging: Option<Imaging>,
    /// What could not be read, per part.
    pub errors: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct VideoChange {
    pub token: String,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub bitrate: u32,
    #[serde(default)]
    pub gov: u32,
    #[serde(default)]
    pub encoding: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ImagingChange {
    pub brightness: Option<f64>,
    pub contrast: Option<f64>,
    pub saturation: Option<f64>,
    pub sharpness: Option<f64>,
    pub ir_cut: Option<String>,
    #[serde(default)]
    pub backlight: Option<String>,
    #[serde(default)]
    pub backlight_level: Option<f64>,
    #[serde(default)]
    pub wdr: Option<String>,
    #[serde(default)]
    pub wdr_level: Option<f64>,
    #[serde(default)]
    pub white_balance: Option<String>,
}

/// A part of the picture settings: (mode, level), e.g. WideDynamicRange.
fn mode_level(settings: &str, part: &str) -> (Option<String>, Option<f64>) {
    match elements(settings, part).first() {
        Some((_, inner)) => (tag_text(inner, "Mode").map(|m| m.trim().to_string()), num(inner, "Level")),
        None => (None, None),
    }
}

/// The choices a camera offers for a part (its `Mode` list), and the
/// range of its `Level`.
fn part_options(options: &str, part: &str) -> (Vec<String>, Option<(f64, f64)>) {
    let Some((_, inner)) = elements(options, part).first().copied() else {
        return (Vec::new(), None);
    };
    let modes = elements(inner, "Mode").into_iter().map(|(_, v)| v.trim().to_string()).filter(|v| !v.is_empty()).collect();
    let level = elements(inner, "Level").first().and_then(|(_, r)| Some((num(r, "Min")?, num(r, "Max")?)));
    (modes, level)
}

// ---------------------------------------------------------------- requests

pub(crate) struct Services {
    media1: Option<String>,
    media2: Option<String>,
    imaging: Option<String>,
    ptz: Option<String>,
}

/// One of the camera's own video streams.
#[derive(Debug, Clone, Serialize, Default, PartialEq)]
pub struct Profile {
    #[serde(skip)]
    token: String,
    /// The lens, or the recorder's channel, it shows.
    #[serde(skip)]
    source: String,
    /// It comes with pan / tilt / zoom.
    #[serde(skip)]
    moves: bool,
    /// Its address as the camera gives it (perhaps with a login of the camera's own in it: see `camcheck::own_address`).
    #[serde(skip)]
    pub address: String,
    pub codec: String,
    pub width: u32,
    pub height: u32,
}

/// The streams in a GetProfiles answer (of either media service). MJPEG and AV1 ones, which GAZE can't record, are left out.
fn profiles(xml: &str) -> Vec<Profile> {
    let first = |x: &str, names: [&str; 2]| names.iter().find_map(|n| elements(x, n).first().map(|e| e.1.to_string()));
    elements(xml, "Profiles")
        .into_iter()
        .filter_map(|(tag, p)| {
            let video = first(p, ["VideoEncoder", "VideoEncoderConfiguration"])?;
            Some(Profile {
                token: attr(tag, "token")?,
                source: first(p, ["VideoSource", "VideoSourceConfiguration"]).map(|v| text(&v, "SourceToken")).unwrap_or_default(),
                moves: first(p, ["PTZ", "PTZConfiguration"]).is_some(),
                codec: text(&video, "Encoding").to_uppercase(),
                width: num(&video, "Width").unwrap_or(0.0) as u32,
                height: num(&video, "Height").unwrap_or(0.0) as u32,
                ..Default::default()
            })
        })
        .filter(|p| !["JPEG", "AV1"].contains(&p.codec.as_str()))
        .collect()
}

/// The lenses, or a recorder's channels, that these streams show, in the camera's order.
fn lenses<'a>(streams: impl Iterator<Item = &'a Profile>) -> Vec<&'a str> {
    let mut out: Vec<&str> = Vec::new();
    for p in streams {
        if !out.contains(&p.source.as_str()) {
            out.push(&p.source);
        }
    }
    out
}

/// The stream whose pan / tilt / zoom moves this lens (or channel). (A camera with two or three lenses may name it at
/// one of them only.)
fn mover<'a>(all: &'a [Profile], lens: &str) -> Option<&'a Profile> {
    let can = lenses(all.iter().filter(|p| p.moves));
    let at = if can.len() == 1 && lenses(all.iter()).len() <= 3 { can[0] } else { lens };
    all.iter().find(|p| p.moves && p.source == at)
}

impl Onvif {
    async fn dev(&self, t: &Target, op: &str, inner: &str) -> Result<String> {
        self.call(t, &t.device_url(), &format!("{DEVICE}/{op}"), &format!(r#"<{op} xmlns="{DEVICE}">{inner}</{op}>"#)).await
    }

    pub(crate) async fn services(&self, t: &Target) -> Result<Services> {
        let caps = self.dev(t, "GetCapabilities", "<Category>All</Category>").await?;
        let at = |part: &str| capability_xaddr(&caps, part).filter(|u| !u.is_empty()).map(|u| t.service(&u));
        let mut s = Services { media1: at("Media"), media2: None, imaging: at("Imaging"), ptz: at("PTZ") };
        // Media 2 (needed for H.265 settings) is only listed by GetServices.
        if let Ok(sv) = self.dev(t, "GetServices", "<IncludeCapability>false</IncludeCapability>").await {
            for (_, inner) in elements(&sv, "Service") {
                let ns = text(inner, "Namespace");
                let x = text(inner, "XAddr");
                if ns == MEDIA2 && !x.is_empty() {
                    s.media2 = Some(t.service(&x));
                }
                if ns == IMAGING && s.imaging.is_none() && !x.is_empty() {
                    s.imaging = Some(t.service(&x));
                }
            }
        }
        Ok(s)
    }

    /// The camera's own streams of one channel (from 1; most cameras have only that one), each with its address,
    /// and how many channels there are.
    pub(crate) async fn own_streams(&self, t: &Target, sv: &Services, channel: usize) -> Result<(Vec<Profile>, usize)> {
        let media = |ns: &'static str, url: &Option<String>| url.clone().map(|u| (ns, u));
        let mut last = anyhow!("the camera has no ONVIF media service");
        for (ns, url) in [media(MEDIA2, &sv.media2), media(MEDIA1, &sv.media1)].into_iter().flatten() {
            match self.streams_of(t, ns, &url, channel).await {
                Ok((list, channels)) if !list.is_empty() => return Ok((list, channels)),
                Ok(_) => last = anyhow!("the camera offers no video stream over ONVIF"),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    async fn streams_of(&self, t: &Target, ns: &str, url: &str, channel: usize) -> Result<(Vec<Profile>, usize)> {
        let what = if ns == MEDIA2 { "<Type>VideoSource</Type><Type>VideoEncoder</Type><Type>PTZ</Type>" } else { "" };
        let all = profiles(&self.call(t, url, &format!("{ns}/GetProfiles"), &format!(r#"<GetProfiles xmlns="{ns}">{what}</GetProfiles>"#)).await?);
        let lenses = lenses(all.iter());
        let Some(lens) = lenses.get(channel.saturating_sub(1)) else {
            bail!("the camera has only {} channel(s)", lenses.len());
        };
        let moves = mover(&all, lens).is_some();
        let mut out = Vec::new();
        for p in all.iter().filter(|p| p.source == *lens).take(6) {
            let address = self.stream_address(t, ns, url, &p.token).await?;
            if !address.is_empty() {
                out.push(Profile { address, moves, ..p.clone() });
            }
        }
        Ok((out, lenses.len()))
    }

    async fn stream_address(&self, t: &Target, ns: &str, url: &str, profile: &str) -> Result<String> {
        let how = if ns == MEDIA2 {
            "<Protocol>RTSP</Protocol>"
        } else {
            "<StreamSetup><tt:Stream>RTP-Unicast</tt:Stream><tt:Transport><tt:Protocol>RTSP</tt:Protocol></tt:Transport></StreamSetup>"
        };
        let body = format!(r#"<GetStreamUri xmlns="{ns}">{how}<ProfileToken>{}</ProfileToken></GetStreamUri>"#, xml_escape(profile));
        let x = self.call(t, url, &format!("{ns}/GetStreamUri"), &body).await?;
        Ok(xml_unescape(&text(&x, "Uri")))
    }

    /// The profile to move the camera with. Where more than one lens (or channel of a recorder) can move, it's that of
    /// the one this camera's stream shows.
    pub(crate) async fn moving_profile(&self, t: &Target, media: &str) -> Result<String> {
        let xml = self.call(t, media, &format!("{MEDIA1}/GetProfiles"), &format!(r#"<GetProfiles xmlns="{MEDIA1}"/>"#)).await?;
        let all = profiles(&xml);
        let first = || ptz_profile(&xml).ok_or_else(|| anyhow!("the camera has no media profiles"));
        if lenses(all.iter().filter(|p| p.moves)).len() < 2 {
            return first();
        }
        // The address mostly has the channel's number: that one is looked at first, and taken if no address is the same.
        let mut lens = crate::camcheck::channel(&t.stream).and_then(|n| lenses(all.iter()).get(n - 1).copied());
        let mut order: Vec<&Profile> = all.iter().collect();
        order.sort_by_key(|p| lens != Some(p.source.as_str()));
        for p in order.into_iter().take(64) {
            let Ok(address) = self.stream_address(t, MEDIA1, media, &p.token).await else { break };
            if address::same_stream(&address, &t.stream) {
                lens = Some(&p.source);
                break;
            }
        }
        let Some(lens) = lens else { return first() };
        mover(&all, lens).map(|p| p.token.clone()).ok_or_else(|| anyhow!("this channel of the recorder doesn't pan, tilt or zoom"))
    }

    /// What the camera can move: (pan and tilt, zoom).
    pub(crate) async fn moves(&self, t: &Target, sv: &Services, streams: &[Profile]) -> (bool, bool) {
        let Some(url) = &sv.ptz else { return (false, false) };
        // (A camera with nothing to move may list the service all the same.)
        if !streams.is_empty() && !streams.iter().any(|p| p.moves) {
            return (false, false);
        }
        let Ok(x) = self.call(t, url, &format!("{PTZ}/GetNodes"), &format!(r#"<GetNodes xmlns="{PTZ}"/>"#)).await else {
            return (!streams.is_empty(), !streams.is_empty());
        };
        let can = |space: &str| elements(&x, space).iter().any(|(_, s)| elements(s, "XRange").first().is_none_or(|(_, r)| num(r, "Max") > num(r, "Min")));
        (can("ContinuousPanTiltVelocitySpace"), can("ContinuousZoomVelocitySpace"))
    }

    /// Read everything the camera lets us see.
    pub async fn device_report(&self, t: &Target) -> DeviceReport {
        let mut r = DeviceReport::default();
        let mut err = |k: &str, e: anyhow::Error| {
            r.errors.insert(k.into(), format!("{e:#}"));
        };
        match self.dev(t, "GetDeviceInformation", "").await {
            Ok(x) => {
                r.info = Some(DeviceInfo {
                    manufacturer: text(&x, "Manufacturer"),
                    model: text(&x, "Model"),
                    firmware: text(&x, "FirmwareVersion"),
                    serial: text(&x, "SerialNumber"),
                    hardware: text(&x, "HardwareId"),
                });
            }
            Err(e) => {
                // Not reachable at all: no point asking for the rest.
                err("connection", e);
                return r;
            }
        }
        match self.network(t).await {
            Ok(n) => r.network = Some(n),
            Err(e) => err("network", e),
        }
        match self.time(t).await {
            Ok(v) => r.time = Some(v),
            Err(e) => err("time", e),
        }
        match self.services(t).await {
            Ok(sv) => {
                match self.video(t, &sv).await {
                    Ok(v) => r.video = v,
                    Err(e) => err("video", e),
                }
                match self.imaging(t, &sv).await {
                    Ok(v) => r.imaging = Some(v),
                    Err(e) => err("imaging", e),
                }
            }
            Err(e) => err("video", e),
        }
        r
    }

    async fn network(&self, t: &Target) -> Result<Network> {
        let x = self.dev(t, "GetNetworkInterfaces", "").await?;
        let (tag, nic) = elements(&x, "NetworkInterfaces").into_iter().next().ok_or_else(|| anyhow!("the camera reported no network interface"))?;
        let ipv4 = elements(nic, "IPv4").into_iter().next().map(|e| e.1).unwrap_or("");
        let dhcp = text(ipv4, "DHCP") == "true";
        let pick = |sec: &str| elements(ipv4, sec).into_iter().next().map(|(_, v)| (text(v, "Address"), num(v, "PrefixLength").unwrap_or(24.0) as u8));
        let (ip, prefix) = if dhcp { pick("FromDHCP").or_else(|| pick("Manual")) } else { pick("Manual").or_else(|| pick("FromDHCP")) }.unwrap_or_default();
        let mut n = Network { token: attr(tag, "token").unwrap_or_default(), mac: text(nic, "HwAddress"), dhcp, ip, prefix, ..Default::default() };
        if let Ok(g) = self.dev(t, "GetNetworkDefaultGateway", "").await {
            n.gateway = text(&g, "IPv4Address");
        }
        if let Ok(d) = self.dev(t, "GetDNS", "").await {
            n.dns_dhcp = text(&d, "FromDHCP") == "true";
            let sec = if n.dns_dhcp { "DNSFromDHCP" } else { "DNSManual" };
            n.dns = elements(&d, sec).into_iter().map(|(_, v)| text(v, "IPv4Address")).filter(|v| !v.is_empty()).collect();
        }
        if let Ok(h) = self.dev(t, "GetHostname", "").await {
            n.hostname = text(&h, "Name");
        }
        Ok(n)
    }

    /// Change the network settings. Returns true if the camera says it must
    /// restart for them to apply.
    pub async fn set_network(&self, t: &Target, n: &Network) -> Result<bool> {
        let cur = self.network(t).await?;
        let token = if n.token.is_empty() { cur.token.clone() } else { n.token.clone() };
        if !n.dhcp {
            let ip: std::net::Ipv4Addr = n.ip.trim().parse().map_err(|_| anyhow!("“{}” is not a valid IP address", n.ip))?;
            if !(1..=32).contains(&n.prefix) {
                bail!("the subnet prefix must be between 1 and 32");
            }
            if ip.is_unspecified() || ip.is_broadcast() {
                bail!("“{ip}” can't be used as a camera address");
            }
        }
        // Host name, DNS and gateway first: changing the address may cut us off.
        if !n.hostname.trim().is_empty() && n.hostname.trim() != cur.hostname {
            self.dev(t, "SetHostname", &format!("<Name>{}</Name>", xml_escape(n.hostname.trim()))).await.map_err(|e| anyhow!("host name: {e:#}"))?;
        }
        if !n.dhcp {
            let dns: String = n
                .dns
                .iter()
                .map(|d| d.trim())
                .filter(|d| !d.is_empty())
                .map(|d| format!("<DNSManual><tt:Type>IPv4</tt:Type><tt:IPv4Address>{}</tt:IPv4Address></DNSManual>", xml_escape(d)))
                .collect();
            if !dns.is_empty() {
                self.dev(t, "SetDNS", &format!("<FromDHCP>false</FromDHCP>{dns}")).await.map_err(|e| anyhow!("DNS: {e:#}"))?;
            }
            if !n.gateway.trim().is_empty() && n.gateway.trim() != cur.gateway {
                self.dev(t, "SetNetworkDefaultGateway", &format!("<IPv4Address>{}</IPv4Address>", xml_escape(n.gateway.trim()))).await.map_err(|e| anyhow!("gateway: {e:#}"))?;
            }
        }
        if n.dhcp == cur.dhcp && (n.dhcp || (n.ip.trim() == cur.ip && n.prefix == cur.prefix)) {
            return Ok(false);
        }
        let ipv4 = if n.dhcp {
            "<tt:Enabled>true</tt:Enabled><tt:DHCP>true</tt:DHCP>".to_string()
        } else {
            format!(
                "<tt:Enabled>true</tt:Enabled><tt:Manual><tt:Address>{}</tt:Address><tt:PrefixLength>{}</tt:PrefixLength></tt:Manual><tt:DHCP>false</tt:DHCP>",
                xml_escape(n.ip.trim()),
                n.prefix
            )
        };
        let r = self
            .dev(
                t,
                "SetNetworkInterfaces",
                &format!("<InterfaceToken>{}</InterfaceToken><NetworkInterface><tt:Enabled>true</tt:Enabled><tt:IPv4>{ipv4}</tt:IPv4></NetworkInterface>", xml_escape(&token)),
            )
            .await
            .map_err(|e| anyhow!("IP address: {e:#}"))?;
        Ok(text(&r, "RebootNeeded") == "true")
    }

    async fn time(&self, t: &Target) -> Result<TimeSettings> {
        let x = self.dev(t, "GetSystemDateAndTime", "").await?;
        let mut s = TimeSettings { mode: text(&x, "DateTimeType"), tz: elements(&x, "TimeZone").first().map(|e| text(e.1, "TZ")).unwrap_or_default(), ..Default::default() };
        s.utc = crate::onvif::camera_clock(&x).map(|d| d.format("%Y-%m-%dT%H:%M:%SZ").to_string());
        if let Ok(n) = self.dev(t, "GetNTP", "").await {
            s.ntp_dhcp = text(&n, "FromDHCP") == "true";
            let sec = if s.ntp_dhcp { "NTPFromDHCP" } else { "NTPManual" };
            s.ntp = elements(&n, sec)
                .into_iter()
                .map(|(_, v)| {
                    let d = text(v, "DNSname");
                    if d.is_empty() { text(v, "IPv4Address") } else { d }
                })
                .filter(|v| !v.is_empty())
                .collect();
        }
        Ok(s)
    }

    /// Time server, time zone, and optionally set the clock to `now` (UTC).
    pub async fn set_time(&self, t: &Target, s: &TimeSettings, now: Option<crate::clock::DateTime<crate::clock::Utc>>) -> Result<()> {
        let servers: Vec<&str> = s.ntp.iter().map(|x| x.trim()).filter(|x| !x.is_empty()).collect();
        if !s.ntp_dhcp && !servers.is_empty() {
            let body: String = servers
                .iter()
                .map(|v| {
                    if v.parse::<std::net::Ipv4Addr>().is_ok() {
                        format!("<NTPManual><tt:Type>IPv4</tt:Type><tt:IPv4Address>{}</tt:IPv4Address></NTPManual>", xml_escape(v))
                    } else {
                        format!("<NTPManual><tt:Type>DNS</tt:Type><tt:DNSname>{}</tt:DNSname></NTPManual>", xml_escape(v))
                    }
                })
                .collect();
            self.dev(t, "SetNTP", &format!("<FromDHCP>false</FromDHCP>{body}")).await.map_err(|e| anyhow!("time server: {e:#}"))?;
        } else if s.ntp_dhcp {
            self.dev(t, "SetNTP", "<FromDHCP>true</FromDHCP>").await.map_err(|e| anyhow!("time server: {e:#}"))?;
        }
        let manual = now.is_some();
        let mode = if manual || s.mode == "Manual" { "Manual" } else { "NTP" };
        let tz = if s.tz.trim().is_empty() { String::new() } else { format!("<TimeZone><tt:TZ>{}</tt:TZ></TimeZone>", xml_escape(s.tz.trim())) };
        let clock = now.map(utc_xml).unwrap_or_default();
        self.dev(t, "SetSystemDateAndTime", &format!("<DateTimeType>{mode}</DateTimeType><DaylightSavings>false</DaylightSavings>{tz}{clock}"))
            .await
            .map_err(|e| anyhow!("date & time: {e:#}"))?;
        // Back to the time server after setting the clock, if one is set.
        if manual && s.mode == "NTP" {
            let _ = self.dev(t, "SetSystemDateAndTime", &format!("<DateTimeType>NTP</DateTimeType><DaylightSavings>false</DaylightSavings>{tz}")).await;
        }
        if manual {
            crate::onvif::clock_was_set(t);
        }
        Ok(())
    }

    /// The camera's clock as it is, asked for without anything else.
    pub async fn clock(&self, t: &Target) -> Result<Clock> {
        let asked = crate::clock::Utc::now();
        let x = self.dev(t, "GetSystemDateAndTime", "").await?;
        let now = crate::clock::Utc::now();
        let utc = crate::onvif::camera_clock(&x).ok_or_else(|| anyhow!("the camera doesn't say what time it has"))?;
        // (It tells whole seconds, and the answer took a moment.)
        let ahead = (utc.timestamp_millis() + 500 - (asked.timestamp_millis() + now.timestamp_millis()) / 2) as f64 / 1000.0;
        let shown = crate::onvif::clock_in(&x, "LocalDateTime").map(|l| ((l.timestamp() - utc.timestamp()) as f64 / 900.0).round() as i32 * 900);
        let tz = elements(&x, "TimeZone").first().map(|e| text(e.1, "TZ")).unwrap_or_default();
        Ok(Clock { ahead, shown, tz, daylight: text(&x, "DaylightSavings") == "true" })
    }

    /// Set the camera's clock to this computer's time, to keep by itself (not by a time server), in this time zone.
    pub async fn set_clock(&self, t: &Target, tz: &str, daylight: bool) -> Result<()> {
        // (Only whole seconds can be sent: as one begins.)
        let part = crate::clock::Utc::now().timestamp_millis().rem_euclid(1000) as u64;
        tokio::time::sleep(std::time::Duration::from_millis(1000 - part)).await;
        let tz = if tz.is_empty() { String::new() } else { format!("<TimeZone><tt:TZ>{}</tt:TZ></TimeZone>", xml_escape(tz)) };
        let now = utc_xml(crate::clock::Utc::now());
        self.dev(t, "SetSystemDateAndTime", &format!("<DateTimeType>Manual</DateTimeType><DaylightSavings>{daylight}</DaylightSavings>{tz}{now}")).await?;
        crate::onvif::clock_was_set(t);
        Ok(())
    }

    /// Make and model: also tells whether the camera answers over ONVIF.
    pub async fn device_info(&self, t: &Target) -> Result<DeviceInfo> {
        let x = self.dev(t, "GetDeviceInformation", "").await?;
        let text = |n: &str| tag_text(&x, n).unwrap_or_default();
        Ok(DeviceInfo { manufacturer: text("Manufacturer"), model: text("Model"), firmware: text("FirmwareVersion"), ..Default::default() })
    }

    pub async fn reboot(&self, t: &Target) -> Result<String> {
        let r = self.dev(t, "SystemReboot", "").await?;
        Ok(text(&r, "Message"))
    }

    // ------------------------------------------------------------ video

    /// Set the camera's speaker to its loudest. What it was at and is at now; None when it was there already.
    pub async fn speaker_to_full(&self, t: &Target) -> Result<Option<(i64, i64)>> {
        let url = self.services(t).await?.media1.ok_or_else(|| anyhow!("the camera has no ONVIF media service"))?;
        let ask = async |op: &str, inner: &str| self.call(t, &url, &format!("{MEDIA1}/{op}"), &format!(r#"<{op} xmlns="{MEDIA1}">{inner}</{op}>"#)).await;
        let x = ask("GetAudioOutputConfigurations", "").await?;
        let all = elements(&x, "Configurations");
        // (Several: a recorder, whose other cameras' speakers are not to be touched.)
        let [(tag, inner)] = all[..] else { bail!("it has {} speakers", all.len()) };
        let token = attr(tag, "token").ok_or_else(|| anyhow!("its speaker has no name"))?;
        let was = num(inner, "OutputLevel").ok_or_else(|| anyhow!("it doesn't say how loud its speaker is"))? as i64;
        let o = ask("GetAudioOutputConfigurationOptions", &format!("<ConfigurationToken>{}</ConfigurationToken>", xml_escape(&token))).await?;
        let most = elements(&o, "OutputLevelRange").first().and_then(|(_, r)| num(r, "Max")).ok_or_else(|| anyhow!("it doesn't say how loud its speaker goes"))? as i64;
        if was >= most {
            return Ok(None);
        }
        let set = format!(
            r#"<Configuration token="{}"{}>{}</Configuration><ForcePersistence>true</ForcePersistence>"#,
            xml_escape(&token),
            namespaces(&x),
            set_text(inner, "OutputLevel", &most.to_string())
        );
        ask("SetAudioOutputConfiguration", &set).await?;
        Ok(Some((was, most)))
    }

    async fn video(&self, t: &Target, sv: &Services) -> Result<Vec<VideoStream>> {
        if let Some(m2) = &sv.media2
            && let Ok(v) = self.video_media2(t, m2).await
            && !v.is_empty()
        {
            return Ok(v);
        }
        let m1 = sv.media1.as_ref().ok_or_else(|| anyhow!("the camera has no ONVIF media service"))?;
        self.video_media1(t, m1).await
    }

    async fn video_media2(&self, t: &Target, url: &str) -> Result<Vec<VideoStream>> {
        let x = self.call(t, url, &format!("{MEDIA2}/GetVideoEncoderConfigurations"), &format!(r#"<GetVideoEncoderConfigurations xmlns="{MEDIA2}"/>"#)).await?;
        let mut out = Vec::new();
        for (tag, c) in elements(&x, "Configurations") {
            let token = attr(tag, "token").unwrap_or_default();
            let mut v = VideoStream {
                token: token.clone(),
                name: text(c, "Name"),
                encoding: text(c, "Encoding"),
                width: num(c, "Width").unwrap_or(0.0) as u32,
                height: num(c, "Height").unwrap_or(0.0) as u32,
                fps: num(c, "FrameRateLimit").unwrap_or(0.0),
                bitrate: num(c, "BitrateLimit").unwrap_or(0.0) as u32,
                gov: attr(tag, "GovLength").and_then(|g| g.parse().ok()).unwrap_or(0),
                service: "media2".into(),
                ..Default::default()
            };
            if let Ok(o) = self
                .call(
                    t,
                    url,
                    &format!("{MEDIA2}/GetVideoEncoderConfigurationOptions"),
                    &format!(
                        r#"<GetVideoEncoderConfigurationOptions xmlns="{MEDIA2}"><ConfigurationToken>{}</ConfigurationToken></GetVideoEncoderConfigurationOptions>"#,
                        xml_escape(&token)
                    ),
                )
                .await
            {
                for (otag, ob) in elements(&o, "Options") {
                    let enc = text(ob, "Encoding");
                    if !enc.is_empty() && !v.encodings.contains(&enc) {
                        v.encodings.push(enc.clone());
                    }
                    if enc != v.encoding && !v.resolutions.is_empty() {
                        continue;
                    }
                    if enc == v.encoding || v.resolutions.is_empty() {
                        v.resolutions = elements(ob, "ResolutionsAvailable")
                            .into_iter()
                            .map(|(_, r)| (num(r, "Width").unwrap_or(0.0) as u32, num(r, "Height").unwrap_or(0.0) as u32))
                            .filter(|r| r.0 > 0)
                            .collect();
                        if let Some(f) = attr(otag, "FrameRatesSupported") {
                            v.fps_options = f.split_whitespace().filter_map(|x| x.parse().ok()).collect();
                        }
                        if let Some((_, b)) = elements(ob, "BitrateRange").first() {
                            v.bitrate_min = num(b, "Min").unwrap_or(0.0) as u32;
                            v.bitrate_max = num(b, "Max").unwrap_or(0.0) as u32;
                        }
                    }
                }
            }
            out.push(v);
        }
        Ok(out)
    }

    async fn video_media1(&self, t: &Target, url: &str) -> Result<Vec<VideoStream>> {
        let x = self.call(t, url, &format!("{MEDIA1}/GetVideoEncoderConfigurations"), &format!(r#"<GetVideoEncoderConfigurations xmlns="{MEDIA1}"/>"#)).await?;
        let mut out = Vec::new();
        for (tag, c) in elements(&x, "Configurations") {
            let token = attr(tag, "token").unwrap_or_default();
            let encoding = text(c, "Encoding");
            let mut v = VideoStream {
                token: token.clone(),
                name: text(c, "Name"),
                width: num(c, "Width").unwrap_or(0.0) as u32,
                height: num(c, "Height").unwrap_or(0.0) as u32,
                fps: num(c, "FrameRateLimit").unwrap_or(0.0),
                bitrate: num(c, "BitrateLimit").unwrap_or(0.0) as u32,
                gov: num(c, "GovLength").unwrap_or(0.0) as u32,
                encodings: vec![encoding.clone()],
                encoding,
                service: "media1".into(),
                ..Default::default()
            };
            if let Ok(o) = self
                .call(
                    t,
                    url,
                    &format!("{MEDIA1}/GetVideoEncoderConfigurationOptions"),
                    &format!(
                        r#"<GetVideoEncoderConfigurationOptions xmlns="{MEDIA1}"><ConfigurationToken>{}</ConfigurationToken></GetVideoEncoderConfigurationOptions>"#,
                        xml_escape(&token)
                    ),
                )
                .await
            {
                let sec = elements(&o, &v.encoding).into_iter().next().map(|e| e.1).unwrap_or(&o);
                v.resolutions = elements(sec, "ResolutionsAvailable")
                    .into_iter()
                    .map(|(_, r)| (num(r, "Width").unwrap_or(0.0) as u32, num(r, "Height").unwrap_or(0.0) as u32))
                    .filter(|r| r.0 > 0)
                    .collect();
                if let Some((_, f)) = elements(sec, "FrameRateRange").first() {
                    v.fps_min = num(f, "Min").unwrap_or(1.0);
                    v.fps_max = num(f, "Max").unwrap_or(30.0);
                }
                if let Some((_, b)) = elements(&o, "BitrateRange").first() {
                    v.bitrate_min = num(b, "Min").unwrap_or(0.0) as u32;
                    v.bitrate_max = num(b, "Max").unwrap_or(0.0) as u32;
                }
            }
            out.push(v);
        }
        Ok(out)
    }

    /// Change one video stream. The camera's own configuration is read,
    /// the chosen values are put in, and it is sent back whole (cameras
    /// reject partial configurations).
    pub async fn set_video(&self, t: &Target, ch: &VideoChange) -> Result<()> {
        let sv = self.services(t).await?;
        let (url, ns) = match (&sv.media2, &sv.media1) {
            (Some(m2), _) if self.video_media2(t, m2).await.is_ok_and(|v| v.iter().any(|x| x.token == ch.token)) => (m2.clone(), MEDIA2),
            (_, Some(m1)) => (m1.clone(), MEDIA1),
            _ => bail!("the camera has no ONVIF media service"),
        };
        let x = self.call(t, &url, &format!("{ns}/GetVideoEncoderConfigurations"), &format!(r#"<GetVideoEncoderConfigurations xmlns="{ns}"/>"#)).await?;
        let (tag, inner) = elements(&x, "Configurations")
            .into_iter()
            .find(|(tag, _)| attr(tag, "token").as_deref() == Some(ch.token.as_str()))
            .ok_or_else(|| anyhow!("stream {} not found on the camera", ch.token))?;
        let mut c = inner.to_string();
        c = set_text(&c, "Width", &ch.width.to_string());
        c = set_text(&c, "Height", &ch.height.to_string());
        if ch.fps > 0.0 {
            c = set_text(&c, "FrameRateLimit", &format!("{}", ch.fps));
        }
        if ch.bitrate > 0 {
            c = set_text(&c, "BitrateLimit", &ch.bitrate.to_string());
        }
        if !ch.encoding.is_empty() && ns == MEDIA2 {
            c = set_text(&c, "Encoding", &ch.encoding);
        }
        // Attributes of the configuration (token, GovLength, Profile …).
        let mut attrs: String = tag.split_whitespace().skip(1).filter(|a| !a.starts_with("xmlns")).collect::<Vec<_>>().join(" ").trim_end_matches('/').to_string();
        if ch.gov > 0 {
            if ns == MEDIA2 {
                if attrs.contains("GovLength=\"") {
                    let i = attrs.find("GovLength=\"").unwrap() + 11;
                    let j = attrs[i..].find('"').unwrap() + i;
                    attrs.replace_range(i..j, &ch.gov.to_string());
                } else {
                    attrs.push_str(&format!(" GovLength=\"{}\"", ch.gov));
                }
            } else {
                c = set_text(&c, "GovLength", &ch.gov.to_string());
            }
        }
        let body = format!(
            r#"<SetVideoEncoderConfiguration xmlns="{ns}"><Configuration {attrs}{nss}>{c}</Configuration>{persist}</SetVideoEncoderConfiguration>"#,
            nss = namespaces(&x),
            persist = if ns == MEDIA1 { "<ForcePersistence>true</ForcePersistence>" } else { "" }
        );
        self.call(t, &url, &format!("{ns}/SetVideoEncoderConfiguration"), &body).await?;
        Ok(())
    }

    // ------------------------------------------------------------ picture

    async fn source_token(&self, t: &Target, sv: &Services) -> Result<String> {
        if let Some(m1) = &sv.media1
            && let Ok(x) = self.call(t, m1, &format!("{MEDIA1}/GetVideoSources"), &format!(r#"<GetVideoSources xmlns="{MEDIA1}"/>"#)).await
            && let Some(tok) = attr_values(&x, "VideoSources", "token").into_iter().next()
        {
            return Ok(tok);
        }
        if let Some(m2) = &sv.media2
            && let Ok(x) = self.call(t, m2, &format!("{MEDIA2}/GetVideoSourceConfigurations"), &format!(r#"<GetVideoSourceConfigurations xmlns="{MEDIA2}"/>"#)).await
        {
            let s = text(&x, "SourceToken");
            if !s.is_empty() {
                return Ok(s);
            }
        }
        bail!("the camera reported no video source")
    }

    async fn imaging(&self, t: &Target, sv: &Services) -> Result<Imaging> {
        let url = sv.imaging.as_ref().ok_or_else(|| anyhow!("the camera has no ONVIF picture (imaging) settings"))?;
        let source = self.source_token(t, sv).await?;
        let x = self
            .call(
                t,
                url,
                &format!("{IMAGING}/GetImagingSettings"),
                &format!(r#"<GetImagingSettings xmlns="{IMAGING}"><VideoSourceToken>{}</VideoSourceToken></GetImagingSettings>"#, xml_escape(&source)),
            )
            .await?;
        let settings = elements(&x, "ImagingSettings").first().map(|e| e.1).unwrap_or(&x);
        let mut im = Imaging {
            source: source.clone(),
            brightness: num(settings, "Brightness"),
            contrast: num(settings, "Contrast"),
            saturation: num(settings, "ColorSaturation"),
            sharpness: num(settings, "Sharpness"),
            ir_cut: tag_text(settings, "IrCutFilter"),
            ..Default::default()
        };
        (im.backlight, im.backlight_level) = mode_level(settings, "BacklightCompensation");
        (im.wdr, im.wdr_level) = mode_level(settings, "WideDynamicRange");
        im.white_balance = mode_level(settings, "WhiteBalance").0;
        if let Ok(o) = self
            .call(t, url, &format!("{IMAGING}/GetOptions"), &format!(r#"<GetOptions xmlns="{IMAGING}"><VideoSourceToken>{}</VideoSourceToken></GetOptions>"#, xml_escape(&source)))
            .await
        {
            for (k, key) in [("Brightness", "brightness"), ("Contrast", "contrast"), ("ColorSaturation", "saturation"), ("Sharpness", "sharpness")] {
                if let Some((_, r)) = elements(&o, k).first()
                    && let (Some(a), Some(b)) = (num(r, "Min"), num(r, "Max"))
                {
                    im.ranges.insert(key.into(), (a, b));
                }
            }
            im.ir_modes = elements(&o, "IrCutFilterModes").into_iter().map(|(_, v)| v.trim().to_string()).collect();
            for (part, key) in [("BacklightCompensation", "backlight_level"), ("WideDynamicRange", "wdr_level"), ("WhiteBalance", "")] {
                let (modes, level) = part_options(&o, part);
                if let Some(r) = level.filter(|_| !key.is_empty()) {
                    im.ranges.insert(key.into(), r);
                }
                match part {
                    "BacklightCompensation" => im.backlight_modes = modes,
                    "WideDynamicRange" => im.wdr_modes = modes,
                    _ => im.white_balance_modes = modes,
                }
            }
        }
        Ok(im)
    }

    pub async fn set_imaging(&self, t: &Target, ch: &ImagingChange) -> Result<()> {
        let sv = self.services(t).await?;
        let url = sv.imaging.clone().ok_or_else(|| anyhow!("the camera has no ONVIF picture (imaging) settings"))?;
        let source = self.source_token(t, &sv).await?;
        let s = imaging_xml(ch);
        self.call(
            t,
            &url,
            &format!("{IMAGING}/SetImagingSettings"),
            &format!(r#"<SetImagingSettings xmlns="{IMAGING}"><VideoSourceToken>{}</VideoSourceToken><ImagingSettings>{s}</ImagingSettings><ForcePersistence>true</ForcePersistence></SetImagingSettings>"#, xml_escape(&source)),
        )
        .await?;
        Ok(())
    }
}

/// The `ImagingSettings` of a change. Schema order matters: BacklightCompensation,
/// Brightness, ColorSaturation, Contrast, IrCutFilter, Sharpness,
/// WideDynamicRange, WhiteBalance.
fn imaging_xml(ch: &ImagingChange) -> String {
    let mut s = String::new();
    let mut add = |k: &str, v: Option<String>| {
        if let Some(v) = v {
            s.push_str(&format!("<tt:{k}>{}</tt:{k}>", xml_escape(&v)));
        }
    };
    let part = |mode: &Option<String>, level: Option<f64>| -> Option<String> {
        let mode = mode.as_ref().filter(|m| !m.is_empty())?;
        let level = level.filter(|_| mode != "OFF").map(|l| format!("<tt:Level>{l}</tt:Level>")).unwrap_or_default();
        Some(format!("<tt:Mode>{}</tt:Mode>{level}", xml_escape(mode)))
    };
    let raw = |s: &mut String, k: &str, v: Option<String>| {
        if let Some(v) = v {
            s.push_str(&format!("<tt:{k}>{v}</tt:{k}>"));
        }
    };
    let blc = part(&ch.backlight, ch.backlight_level);
    let wdr = part(&ch.wdr, ch.wdr_level);
    let wb = part(&ch.white_balance, None);
    let mut head = String::new();
    raw(&mut head, "BacklightCompensation", blc);
    add("Brightness", ch.brightness.map(|v| v.to_string()));
    add("ColorSaturation", ch.saturation.map(|v| v.to_string()));
    add("Contrast", ch.contrast.map(|v| v.to_string()));
    add("IrCutFilter", ch.ir_cut.clone().filter(|v| !v.is_empty()));
    add("Sharpness", ch.sharpness.map(|v| v.to_string()));
    raw(&mut s, "WideDynamicRange", wdr);
    raw(&mut s, "WhiteBalance", wb);
    head + &s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picture_settings_in_schema_order() {
        let ch = ImagingChange {
            brightness: Some(50.0),
            contrast: None,
            saturation: None,
            sharpness: Some(3.0),
            ir_cut: Some("AUTO".into()),
            backlight: Some("ON".into()),
            backlight_level: Some(10.0),
            wdr: Some("OFF".into()),
            wdr_level: Some(80.0),
            white_balance: Some("AUTO".into()),
        };
        assert_eq!(
            imaging_xml(&ch),
            "<tt:BacklightCompensation><tt:Mode>ON</tt:Mode><tt:Level>10</tt:Level></tt:BacklightCompensation><tt:Brightness>50</tt:Brightness><tt:IrCutFilter>AUTO</tt:IrCutFilter><tt:Sharpness>3</tt:Sharpness><tt:WideDynamicRange><tt:Mode>OFF</tt:Mode></tt:WideDynamicRange><tt:WhiteBalance><tt:Mode>AUTO</tt:Mode></tt:WhiteBalance>"
        );
        let opts = r#"<timg:ImagingOptions><tt:BacklightCompensation><tt:Mode>OFF</tt:Mode><tt:Mode>ON</tt:Mode><tt:Level><tt:Min>0</tt:Min><tt:Max>100</tt:Max></tt:Level></tt:BacklightCompensation><tt:WideDynamicRange><tt:Mode>OFF</tt:Mode><tt:Mode>ON</tt:Mode></tt:WideDynamicRange></timg:ImagingOptions>"#;
        assert_eq!(part_options(opts, "BacklightCompensation"), (vec!["OFF".to_string(), "ON".to_string()], Some((0.0, 100.0))));
        assert_eq!(part_options(opts, "WideDynamicRange").1, None);
        let set = r#"<tt:WideDynamicRange><tt:Mode>ON</tt:Mode><tt:Level>60</tt:Level></tt:WideDynamicRange>"#;
        assert_eq!(mode_level(set, "WideDynamicRange"), (Some("ON".into()), Some(60.0)));
    }

    #[test]
    fn own_streams_of_both_media_services() {
        // Media 1 (as Hikvision writes it) and Media 2 (as Reolink and newer ones do), the third in MJPEG.
        let one = r#"<trt:Profiles token="Profile_1" fixed="true"><tt:Name>mainStream</tt:Name><tt:VideoSourceConfiguration token="V1"><tt:SourceToken>VideoSource_1</tt:SourceToken></tt:VideoSourceConfiguration><tt:VideoEncoderConfiguration token="E1"><tt:Encoding>H264</tt:Encoding><tt:Resolution><tt:Width>1920</tt:Width><tt:Height>1080</tt:Height></tt:Resolution></tt:VideoEncoderConfiguration><tt:PTZConfiguration token="Z"/></trt:Profiles><trt:Profiles token="Profile_2"><tt:VideoEncoderConfiguration token="E2"><tt:Encoding>JPEG</tt:Encoding><tt:Resolution><tt:Width>640</tt:Width><tt:Height>360</tt:Height></tt:Resolution></tt:VideoEncoderConfiguration></trt:Profiles>"#;
        let p = profiles(one);
        assert_eq!(p.len(), 1);
        assert_eq!((p[0].token.as_str(), p[0].source.as_str(), p[0].moves, p[0].codec.as_str(), p[0].width), ("Profile_1", "VideoSource_1", true, "H264", 1920));
        let two = r#"<tr2:Profiles token="000" fixed="true"><tr2:Name>MainStream</tr2:Name><tr2:Configurations><tr2:VideoSource token="000"><tt:SourceToken>000</tt:SourceToken></tr2:VideoSource><tr2:VideoEncoder token="000" GovLength="50"><tt:Encoding>H265</tt:Encoding><tt:Resolution><tt:Width>3840</tt:Width><tt:Height>2160</tt:Height></tt:Resolution></tr2:VideoEncoder></tr2:Configurations></tr2:Profiles>"#;
        let p = profiles(two);
        assert_eq!((p[0].token.as_str(), p[0].moves, p[0].codec.as_str(), p[0].width, p[0].height), ("000", false, "H265", 3840, 2160));
        assert!(profiles("<trt:GetProfilesResponse/>").is_empty());
    }

    #[test]
    fn xml_helpers() {
        let x = r#"<env:Envelope xmlns:env="e" xmlns:tt="http://www.onvif.org/ver10/schema"><tds:NetworkInterfaces token="eth0"><tt:IPv4><tt:Config><tt:Manual><tt:Address>192.168.1.64</tt:Address><tt:PrefixLength>24</tt:PrefixLength></tt:Manual><tt:DHCP>false</tt:DHCP></tt:Config></tt:IPv4></tds:NetworkInterfaces></env:Envelope>"#;
        let e = elements(x, "NetworkInterfaces");
        assert_eq!(e.len(), 1);
        assert_eq!(attr(e[0].0, "token").as_deref(), Some("eth0"));
        let m = elements(e[0].1, "Manual");
        assert_eq!(text(m[0].1, "Address"), "192.168.1.64");
        assert_eq!(set_text("<a><tt:Width>640</tt:Width></a>", "Width", "1280"), "<a><tt:Width>1280</tt:Width></a>");
        assert!(namespaces(x).contains(r#"xmlns:tt="http://www.onvif.org/ver10/schema""#));
    }
}
