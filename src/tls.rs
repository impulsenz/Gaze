//! The secure (https) web interface: how GAZE is opened (the plain http port
//! only answers this computer and sends other devices here, see
//! `web::https_only`). A certificate of the user's own (e.g. from
//! Tailscale), or one GAZE makes for this computer's name and addresses
//! (browsers warn about that one once).

use crate::sync::MutexExt;
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context as Cx, Poll};
use std::time::Duration;
use tracing::{info, warn};

/// The names a certificate GAZE makes is for: this computer's name,
/// localhost and every address it has.
fn names() -> Vec<String> {
    let mut n = vec!["localhost".to_string(), "127.0.0.1".to_string()];
    if let Some(h) = std::env::var("COMPUTERNAME").ok().or_else(|| std::fs::read_to_string("/etc/hostname").ok()) {
        let h = h.trim().to_lowercase();
        if !h.is_empty() {
            n.push(h.clone());
            n.push(format!("{h}.local"));
        }
    }
    if let Ok(ifs) = if_addrs::get_if_addrs() {
        for i in ifs {
            if !i.is_loopback() {
                n.push(i.ip().to_string());
            }
        }
    }
    n.sort();
    n.dedup();
    n
}

fn own_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("https")
}

/// The certificate and key (PEM) to use, and a word on where they came from.
pub fn certificate(data_dir: &Path, cfg: &crate::config::ServerConfig) -> Result<(Vec<u8>, Vec<u8>, String)> {
    if !cfg.https_cert.trim().is_empty() && !cfg.https_key.trim().is_empty() {
        let c = std::fs::read(cfg.https_cert.trim()).with_context(|| format!("reading the certificate {}", cfg.https_cert.trim()))?;
        let k = std::fs::read(cfg.https_key.trim()).with_context(|| format!("reading the key {}", cfg.https_key.trim()))?;
        return Ok((c, k, "your certificate".into()));
    }
    let dir = own_dir(data_dir);
    let (cp, kp, np) = (dir.join("cert.pem"), dir.join("key.pem"), dir.join("names.txt"));
    let want = names().join("\n");
    // Made again when this computer gets a new name or address.
    if cp.is_file() && kp.is_file() && std::fs::read_to_string(&np).is_ok_and(|h| h == want) {
        return Ok((std::fs::read(&cp)?, std::fs::read(&kp)?, "GAZE's own certificate".into()));
    }
    let mut params = rcgen::CertificateParams::new(names())?;
    params.distinguished_name.push(rcgen::DnType::CommonName, "GAZE");
    params.distinguished_name.push(rcgen::DnType::OrganizationName, "GAZE (this computer)");
    params.not_before = rcgen::date_time_ymd(2025, 1, 1);
    params.not_after = rcgen::date_time_ymd(2045, 1, 1);
    let key = rcgen::KeyPair::generate()?;
    let cert = params.self_signed(&key)?;
    std::fs::create_dir_all(&dir)?;
    std::fs::write(&cp, cert.pem())?;
    // The private key: only the owner reads it.
    crate::sync::write_atomic(&kp, key.serialize_pem().as_bytes())?;
    std::fs::write(&np, &want)?;
    info!("made a certificate for https: {}", names().join(", "));
    Ok((cert.pem().into_bytes(), key.serialize_pem().into_bytes(), "GAZE's own certificate".into()))
}

/// What the settings page shows about https.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct Status {
    pub on: bool,
    pub port: u16,
    pub source: String,
    pub error: Option<String>,
    /// A trusted certificate (no browser warning).
    pub trusted: bool,
}

static STATUS: std::sync::Mutex<Option<Status>> = std::sync::Mutex::new(None);

pub fn status() -> Status {
    STATUS.locked().clone().unwrap_or_default()
}

/// Serve the web interface over https on `port` until GAZE stops.
pub async fn serve(mgr: Arc<crate::manager::Manager>, bind: String, port: u16) {
    let cfg = mgr.config().server;
    let set = |s: Status| *STATUS.locked() = Some(s);
    let (cert, key, source) = match certificate(&mgr.data_dir, &cfg) {
        Ok(x) => x,
        Err(e) => {
            warn!("https is off: {e:#}");
            set(Status { port, error: Some(format!("{e:#}")), ..Default::default() });
            return;
        }
    };
    let rustls = match axum_server::tls_rustls::RustlsConfig::from_pem(cert, key).await {
        Ok(c) => c,
        Err(e) => {
            warn!("https is off: the certificate can't be used ({e})");
            set(Status { port, error: Some(format!("the certificate can't be used: {e}")), ..Default::default() });
            return;
        }
    };
    let addr: std::net::SocketAddr = match format!("{bind}:{port}").parse() {
        Ok(a) => a,
        Err(e) => {
            set(Status { port, error: Some(e.to_string()), ..Default::default() });
            return;
        }
    };
    let trusted = !cfg.https_cert.trim().is_empty();
    // A Tailscale certificate lasts 90 days: fetched again every week and
    // swapped in without a restart.
    if cfg.https_cert.contains("tailscale.crt") {
        let (r, dir) = (rustls.clone(), mgr.data_dir.clone());
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(7 * 86_400)).await;
                match from_tailscale(&dir).await {
                    Ok((c, k, _)) => {
                        if let Err(e) = r.reload_from_pem_file(&c, &k).await {
                            warn!("https: the renewed Tailscale certificate can't be used: {e}");
                        } else {
                            info!("https: Tailscale certificate renewed");
                        }
                    }
                    Err(e) => warn!("https: renewing the Tailscale certificate: {e:#}"),
                }
            }
        });
    }
    // Marked as https for the rest of GAZE (secure sign-in cookie, links).
    let app = crate::web::router(mgr.clone()).layer(axum::middleware::from_fn(mark_https));
    // Another program can have the port (8443 is a common one): tried until it is free. Until then GAZE is opened on its
    // plain address (`web::https_only`).
    let mut tries = 0u32;
    loop {
        let e = match std::net::TcpListener::bind(addr).and_then(|l| axum_server::from_tcp_rustls(l, rustls.clone())) {
            Ok(server) => {
                info!("secure web interface on https://{addr} ({source})");
                set(Status { on: true, port, source: source.clone(), error: None, trusted });
                crate::launch::set_address(&mgr.data_dir, |a| a.https_port = port);
                tries = 0;
                match server.map(Counting).serve(app.clone().into_make_service_with_connect_info::<std::net::SocketAddr>()).await {
                    Err(e) => e,
                    Ok(()) => return,
                }
            }
            Err(e) => e,
        };
        if tries == 5 {
            warn!(
                "https: port {port} can't be used ({e}): another program has it, or Windows keeps it. It is tried again every half minute; until then GAZE is opened on its plain address. (Another port: Settings → System)"
            );
        }
        set(Status { port, error: Some(format!("port {port} can't be used: {e}")), ..Default::default() });
        crate::launch::set_address(&mgr.data_dir, |a| a.https_port = 0);
        tokio::time::sleep(std::time::Duration::from_secs(if tries < 5 { 2 } else { 30 })).await;
        tries += 1;
    }
}

/// Counts what goes out to other computers (`sysmon::SERVED`).
#[derive(Clone)]
struct Counting<A>(A);

impl<A, S> axum_server::accept::Accept<tokio::net::TcpStream, S> for Counting<A>
where
    A: axum_server::accept::Accept<Counted, S>,
{
    type Stream = A::Stream;
    type Service = A::Service;
    type Future = A::Future;

    fn accept(&self, stream: tokio::net::TcpStream, service: S) -> Self::Future {
        let away = stream.peer_addr().is_ok_and(|a| !a.ip().to_canonical().is_loopback());
        self.0.accept(Counted { stream, away }, service)
    }
}

struct Counted {
    stream: tokio::net::TcpStream,
    away: bool,
}

impl Counted {
    fn count(&self, r: Poll<std::io::Result<usize>>) -> Poll<std::io::Result<usize>> {
        if let (true, Poll::Ready(Ok(n))) = (self.away, &r) {
            crate::sysmon::SERVED.fetch_add(*n as u64, std::sync::atomic::Ordering::Relaxed);
        }
        r
    }
}

impl tokio::io::AsyncRead for Counted {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Cx<'_>, buf: &mut tokio::io::ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}

impl tokio::io::AsyncWrite for Counted {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Cx<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> {
        let r = Pin::new(&mut self.stream).poll_write(cx, buf);
        self.count(r)
    }

    fn poll_write_vectored(mut self: Pin<&mut Self>, cx: &mut Cx<'_>, bufs: &[std::io::IoSlice<'_>]) -> Poll<std::io::Result<usize>> {
        let r = Pin::new(&mut self.stream).poll_write_vectored(cx, bufs);
        self.count(r)
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Cx<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Cx<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

async fn mark_https(mut req: axum::extract::Request, next: axum::middleware::Next) -> axum::response::Response {
    req.headers_mut().insert("x-gaze-https", axum::http::HeaderValue::from_static("1"));
    next.run(req).await
}

/// A certificate from Tailscale for this computer's Tailscale name
/// (trusted everywhere, and the way in from outside the home).
pub async fn from_tailscale(data_dir: &Path) -> Result<(String, String, String)> {
    let exe = if cfg!(windows) { "C:\\Program Files\\Tailscale\\tailscale.exe" } else { "tailscale" };
    let exe = if Path::new(exe).exists() { exe.to_string() } else { "tailscale".to_string() };
    let out = crate::ran::output(crate::load::cmd(&exe).args(["status", "--json"]), Duration::from_secs(60))
        .await
        .context("Tailscale isn't installed on this computer (tailscale.com/download)")?;
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).context("Tailscale didn't answer — is it signed in?")?;
    let name = v["Self"]["DNSName"].as_str().unwrap_or("").trim_end_matches('.').to_string();
    if name.is_empty() {
        anyhow::bail!("this computer has no Tailscale name yet — turn on MagicDNS and HTTPS certificates in the Tailscale admin page");
    }
    let dir = own_dir(data_dir);
    std::fs::create_dir_all(&dir)?;
    let (c, k) = (dir.join("tailscale.crt"), dir.join("tailscale.key"));
    let out = crate::ran::output(crate::load::cmd(&exe).args(["cert", "--cert-file"]).arg(&c).arg("--key-file").arg(&k).arg(&name), Duration::from_secs(300)).await?;
    if !out.status.success() {
        let e = String::from_utf8_lossy(&out.stderr);
        anyhow::bail!("Tailscale couldn't make a certificate: {} (turn on HTTPS certificates in the Tailscale admin page, DNS tab)", e.trim());
    }
    Ok((c.to_string_lossy().into(), k.to_string_lossy().into(), name))
}
