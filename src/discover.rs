//! Find cameras on the network: ONVIF WS-Discovery (the standard way IP
//! cameras announce themselves) plus a quick check of the local network
//! for anything answering on the RTSP video port (554).
//!
//! A scan also runs once a day; cameras not seen before are reported.

use crate::manager::Manager;
use crate::sync::MutexExt;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::UdpSocket;
use tracing::{debug, info, warn};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Found {
    pub ip: String,
    /// ONVIF service port (0 = no ONVIF answer).
    pub onvif_port: u16,
    /// Name and model the camera announced (from its ONVIF scopes).
    pub name: String,
    pub hardware: String,
    pub manufacturer: String,
    /// Port 554 answered.
    pub rtsp: bool,
    /// Already added as a camera.
    pub added: bool,
}

fn probe_message() -> String {
    let id = format!("uuid:{:032x}", rand_id());
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><e:Envelope xmlns:e="http://www.w3.org/2003/05/soap-envelope" xmlns:w="http://schemas.xmlsoap.org/ws/2004/08/addressing" xmlns:d="http://schemas.xmlsoap.org/ws/2005/04/discovery" xmlns:dn="http://www.onvif.org/ver10/network/wsdl"><e:Header><w:MessageID>{id}</w:MessageID><w:To e:mustUnderstand="true">urn:schemas-xmlsoap-org:ws:2005:04:discovery</w:To><w:Action e:mustUnderstand="true">http://schemas.xmlsoap.org/ws/2005/04/discovery/Probe</w:Action></e:Header><e:Body><d:Probe><d:Types>dn:NetworkVideoTransmitter</d:Types></d:Probe></e:Body></e:Envelope>"#
    )
}

fn rand_id() -> u128 {
    use rand_core::RngCore;
    let mut b = [0u8; 16];
    rand_core::OsRng.fill_bytes(&mut b);
    u128::from_le_bytes(b)
}

/// Read one ProbeMatch reply.
pub fn parse_match(xml: &str) -> Option<Found> {
    let xaddrs = crate::onvif::tag_text(xml, "XAddrs")?;
    let first = xaddrs.split_whitespace().find(|u| u.starts_with("http://"))?;
    let hostport = first.trim_start_matches("http://").split('/').next()?;
    let (ip, port) = match hostport.rsplit_once(':') {
        Some((h, p)) => (h.to_string(), p.parse().unwrap_or(80)),
        None => (hostport.to_string(), 80),
    };
    ip.parse::<Ipv4Addr>().ok()?;
    let scopes = crate::onvif::tag_text(xml, "Scopes").unwrap_or_default();
    let scope = |key: &str| {
        scopes
            .split_whitespace()
            .find_map(|s| s.strip_prefix(&format!("onvif://www.onvif.org/{key}/")))
            .map(|v| crate::address::pct_decode(&v.replace('+', " ")))
            .unwrap_or_default()
    };
    Some(Found { ip, onvif_port: port, name: scope("name"), hardware: scope("hardware"), manufacturer: scope("mfr"), ..Default::default() })
}

/// ONVIF discovery: the probe goes out of every network adapter (sent from
/// one socket it would only reach the network Windows picks by default).
async fn ws_discovery(wait: Duration) -> Vec<Found> {
    let mut from: Vec<Ipv4Addr> = crate::web::local_addresses().iter().filter_map(|a| a.parse().ok()).collect();
    from.push(Ipv4Addr::UNSPECIFIED);
    let tasks: Vec<_> = from.into_iter().map(|ip| tokio::spawn(ws_discovery_from(ip, wait))).collect();
    let mut out: BTreeMap<String, Found> = BTreeMap::new();
    for t in tasks {
        for f in t.await.unwrap_or_default() {
            out.entry(f.ip.clone()).or_insert(f);
        }
    }
    out.into_values().collect()
}

async fn ws_discovery_from(ip: Ipv4Addr, wait: Duration) -> Vec<Found> {
    let from = if ip.is_unspecified() { "the usual network adapter".to_string() } else { format!("the network adapter with {ip}") };
    let sock = match UdpSocket::bind((ip, 0)).await {
        Ok(s) => s,
        Err(e) => {
            debug!("looking for cameras (ONVIF) from {from} isn't possible: {e}");
            return vec![];
        }
    };
    let _ = sock.set_broadcast(true);
    if !ip.is_unspecified() {
        let _ = sock.set_multicast_loop_v4(false);
    }
    let msg = probe_message();
    let target: SocketAddr = "239.255.255.250:3702".parse().unwrap();
    for _ in 0..2 {
        if let Err(e) = sock.send_to(msg.as_bytes(), target).await {
            debug!("looking for cameras (ONVIF) from {from}: the question couldn't be sent: {e}");
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    let mut out = Vec::new();
    let mut buf = vec![0u8; 65536];
    let end = tokio::time::Instant::now() + wait;
    while let Ok(got) = tokio::time::timeout_at(end, sock.recv_from(&mut buf)).await {
        // (Windows says here that an earlier question found nobody: the next answer may still come.)
        let Ok((n, who)) = got else {
            tokio::time::sleep(Duration::from_millis(20)).await;
            continue;
        };
        let text = String::from_utf8_lossy(&buf[..n]);
        match parse_match(&text) {
            Some(f) => out.push(f),
            None => debug!(detail = %text, "looking for cameras (ONVIF): an answer from {who} that GAZE can't read"),
        }
    }
    out
}

/// The port one camera says its ONVIF service is on (asked at the camera itself).
pub async fn announced_port(host: &str) -> Option<u16> {
    let failed = |e: &std::io::Error| debug!("asking {host} for its ONVIF port: {e}");
    let sock = UdpSocket::bind(("0.0.0.0", 0)).await.inspect_err(failed).ok()?;
    let msg = probe_message();
    let mut buf = vec![0u8; 65536];
    for _ in 0..2 {
        sock.send_to(msg.as_bytes(), (host, 3702)).await.inspect_err(failed).ok()?;
        if let Ok(Ok((n, _))) = tokio::time::timeout(Duration::from_millis(700), sock.recv_from(&mut buf)).await {
            return parse_match(&String::from_utf8_lossy(&buf[..n])).map(|f| f.onvif_port).filter(|p| *p > 0);
        }
    }
    None
}

/// Networks typed by the user ("192.168.5.0/24", "192.168.5.x",
/// "192.168.5.1" …, separated by commas or spaces): each as a /24.
pub fn parse_networks(s: &str) -> Vec<[u8; 3]> {
    s.split([',', ' ', ';', '\n'])
        .filter_map(|t| {
            let t = t.trim().split('/').next()?;
            let p: Vec<&str> = t.split('.').collect();
            if p.len() < 3 {
                return None;
            }
            Some([p[0].parse().ok()?, p[1].parse().ok()?, p[2].parse().ok()?])
        })
        .collect()
}

/// The networks the cameras already set up are on (from their addresses).
fn camera_networks(mgr: &Manager) -> Vec<[u8; 3]> {
    camera_hosts(mgr)
        .iter()
        .filter_map(|h| h.parse::<Ipv4Addr>().ok())
        .filter(|ip| ip.is_private())
        .map(|ip| {
            let o = ip.octets();
            [o[0], o[1], o[2]]
        })
        .collect()
}

/// The host of every camera stream / ONVIF address.
fn camera_hosts(mgr: &Manager) -> HashSet<String> {
    mgr.config()
        .cameras
        .iter()
        .flat_map(|c| [crate::address::host(&c.url), crate::address::host(&c.live_url), c.ptz.host.trim()].map(String::from))
        .filter(|h| !h.is_empty())
        .collect()
}

/// Hosts answering on port 554: on this computer's networks, the
/// cameras' networks and any others asked for (each as a /24, at most 16).
async fn rtsp_sweep(extra: Vec<[u8; 3]>) -> Vec<String> {
    let mut nets: HashSet<[u8; 3]> = extra.into_iter().collect();
    for a in crate::web::local_addresses() {
        if let Ok(ip) = a.parse::<Ipv4Addr>()
            && ip.is_private()
        {
            let o = ip.octets();
            nets.insert([o[0], o[1], o[2]]);
        }
    }
    sweep(nets.into_iter().take(16).collect(), 554).await
}

async fn sweep(nets: Vec<[u8; 3]>, port: u16) -> Vec<String> {
    let sem = Arc::new(tokio::sync::Semaphore::new(128));
    let mut tasks = Vec::new();
    for n in &nets {
        for h in 1..=254u8 {
            let ip = Ipv4Addr::new(n[0], n[1], n[2], h);
            let sem = sem.clone();
            tasks.push(tokio::spawn(async move {
                let _p = sem.acquire().await;
                match tokio::time::timeout(Duration::from_millis(400), tokio::net::TcpStream::connect((ip, port))).await {
                    Ok(Ok(_)) => Ok(ip.to_string()),
                    Ok(Err(e)) => Err(e.to_string()),
                    Err(_) => Err("no answer".to_string()),
                }
            }));
        }
    }
    let mut out = Vec::new();
    // (A firewall, or a network this computer has no way to, looks like "no cameras" otherwise.)
    let mut others: BTreeMap<String, usize> = BTreeMap::new();
    for t in tasks {
        match t.await {
            Ok(Ok(ip)) => out.push(ip),
            Ok(Err(why)) => *others.entry(why).or_default() += 1,
            Err(_) => {}
        }
    }
    let list = |n: &[u8; 3]| format!("{}.{}.{}.x", n[0], n[1], n[2]);
    if nets.is_empty() {
        debug!("looking for cameras on port {port}: none of this computer's addresses is in a home network (10.…, 172.16.… to 172.31.…, 192.168.…)");
    } else {
        let nets = nets.iter().map(list).collect::<Vec<_>>().join(", ");
        let others = others.iter().map(|(why, n)| format!("{n} × {why}")).collect::<Vec<_>>().join(", ");
        debug!("looking for cameras on port {port} of {nets}: {} answer; the others: {others}", out.len());
    }
    out
}

/// Scan the network now.
pub async fn scan(mgr: &Manager, extra: &[[u8; 3]]) -> Vec<Found> {
    let job = crate::jobs::start("scan", "Looking for cameras on the network");
    job.step("ONVIF discovery and port 554 on local networks");
    let mut nets = camera_networks(mgr);
    nets.extend_from_slice(extra);
    let (onvif, rtsp) = tokio::join!(ws_discovery(Duration::from_secs(3)), rtsp_sweep(nets));
    let mut all: BTreeMap<String, Found> = onvif.into_iter().map(|f| (f.ip.clone(), f)).collect();
    for ip in rtsp {
        all.entry(ip.clone()).or_insert(Found { ip, ..Default::default() }).rtsp = true;
    }
    // Which are already cameras here (by the address in their stream URLs).
    let known = camera_hosts(mgr);
    let mut list: Vec<Found> = all.into_values().collect();
    for f in &mut list {
        if !f.rtsp && f.onvif_port > 0 {
            // ONVIF cameras nearly always stream on 554 too.
            f.rtsp = true;
        }
        f.added = known.contains(&f.ip);
    }
    list.sort_by_key(|f| f.ip.parse::<Ipv4Addr>().map(u32::from).unwrap_or(0));
    list
}

/// Once a day: report cameras on the network that weren't there before.
pub async fn daily(mgr: Arc<Manager>) {
    tokio::time::sleep(Duration::from_secs(300)).await;
    let file = mgr.data_dir.join("discovered.json");
    loop {
        let found = scan(&mgr, &[]).await;
        let seen: HashSet<String> = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let new: Vec<&Found> = found.iter().filter(|f| !f.added && !seen.contains(&f.ip)).collect();
        if !seen.is_empty() || !found.is_empty() {
            for f in &new {
                let what = [f.manufacturer.as_str(), f.hardware.as_str(), f.name.as_str()].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(" ");
                warn!(target: "event", "New camera found on the network: {}{}", f.ip, if what.is_empty() { String::new() } else { format!(" ({what})") });
            }
        }
        *mgr.new_cameras.locked() = found.iter().filter(|f| !f.added).filter(|&f| new.iter().any(|n| n.ip == f.ip) || !seen.contains(&f.ip)).cloned().collect();
        let all: HashSet<String> = seen.into_iter().chain(found.iter().map(|f| f.ip.clone())).collect();
        if let Ok(b) = serde_json::to_vec(&all) {
            let _ = crate::sync::write_atomic(&file, &b);
        }
        info!("network scan: {} camera(s) found, {} not added", found.len(), found.iter().filter(|f| !f.added).count());
        tokio::time::sleep(Duration::from_secs(86_400)).await;
    }
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn sweep_finds_open_port() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let _ = l.accept().await;
            }
        });
        let found = super::sweep(vec![[127, 0, 0]], port).await;
        assert_eq!(found, vec!["127.0.0.1".to_string()]);
    }

    #[test]
    fn reads_typed_networks() {
        assert_eq!(super::parse_networks("192.168.5.0/24, 10.0.2.x 172.16.4.17; nonsense"), vec![[192, 168, 5], [10, 0, 2], [172, 16, 4]]);
    }

    #[test]
    fn reads_probe_match() {
        let xml = r#"<SOAP-ENV:Envelope><SOAP-ENV:Body><d:ProbeMatches><d:ProbeMatch><wsa:EndpointReference><wsa:Address>urn:uuid:x</wsa:Address></wsa:EndpointReference>
            <d:Types>dn:NetworkVideoTransmitter</d:Types><d:Scopes>onvif://www.onvif.org/type/video_encoder onvif://www.onvif.org/name/Front%20Door onvif://www.onvif.org/hardware/DS-2CD2387G2 onvif://www.onvif.org/mfr/HIKVISION</d:Scopes>
            <d:XAddrs>http://192.168.1.64/onvif/device_service http://[fe80::1]/onvif/device_service</d:XAddrs></d:ProbeMatch></d:ProbeMatches></SOAP-ENV:Body></SOAP-ENV:Envelope>"#;
        let f = super::parse_match(xml).unwrap();
        assert_eq!(f.ip, "192.168.1.64");
        assert_eq!(f.onvif_port, 80);
        assert_eq!(f.name, "Front Door");
        assert_eq!(f.hardware, "DS-2CD2387G2");
        assert_eq!(f.manufacturer, "HIKVISION");
    }
}
