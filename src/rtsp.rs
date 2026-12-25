//! A small RTSP client: asks a camera what a stream address holds
//! (DESCRIBE, `camcheck.rs`) and opens its speaker (`talk.rs`). It signs in
//! with Basic or Digest; cameras that want Digest for ONVIF get it from here
//! too (`onvif.rs`). The video itself is read by ffmpeg.

use crate::address;
use anyhow::{Context, Result, anyhow, bail};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};

/// The camera wants a login, or refuses the one it got. (Its own type: whoever
/// tries several addresses must stop here, before the camera locks the account.)
#[derive(Debug)]
pub struct Refused {
    /// No user name was given.
    pub missing: bool,
    /// More about it, to be read after "the camera refused the user name or password".
    pub hint: String,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.missing { "the camera wants a user name and password (add them to its address)" } else { "the camera refused the user name or password" })?;
        if self.hint.is_empty() { Ok(()) } else { write!(f, " {}", self.hint) }
    }
}

impl std::error::Error for Refused {}

#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub pass: String,
    /// The address without user name and password.
    pub url: String,
}

impl Target {
    /// From an `rtsp://` address (None: another kind of address).
    pub fn parse(url: &str) -> Option<Target> {
        let p = address::parts(url.trim()).filter(|p| p.scheme.eq_ignore_ascii_case("rtsp") && !p.host.is_empty())?;
        let (user, pass) = p.login();
        let path = if p.path.starts_with('/') { p.path.to_string() } else { format!("/{}", p.path) };
        Some(Target { host: p.host.to_string(), port: p.port.unwrap_or(554), user, pass, url: format!("rtsp://{}{path}", p.host_port()) })
    }
}

pub struct Response {
    pub status: u16,
    /// What the camera calls it ("Stream Not Found").
    reason: String,
    headers: Vec<(String, String)>,
    pub body: String,
}

impl Response {
    pub fn header<'a>(&'a self, name: &'a str) -> Option<&'a str> {
        self.headers(name).next()
    }
    pub fn headers<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.headers.iter().filter(move |(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
    /// "404 Stream Not Found"
    pub fn said(&self) -> String {
        format!("{} {}", self.status, self.reason).trim_end().to_string()
    }
}

fn md5(s: &str) -> String {
    use md5::Digest;
    md5::Md5::digest(s.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

fn sha256(s: &str) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(s.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// `name=value` or `name="value"` in a header.
pub fn param(h: &str, name: &str) -> Option<String> {
    let i = h.to_ascii_lowercase().find(&format!("{name}="))?;
    let v = &h[i + name.len() + 1..];
    Some(match v.strip_prefix('"') {
        Some(q) => q[..q.find('"').unwrap_or(q.len())].to_string(),
        None => v[..v.find(',').unwrap_or(v.len())].trim().to_string(),
    })
}

/// How to sign in, as the camera asked for it.
#[derive(Debug, Clone, Default)]
pub enum Auth {
    #[default]
    None,
    Basic,
    Digest {
        realm: String,
        nonce: String,
        qop: bool,
        opaque: Option<String>,
        /// SHA-256 instead of MD5 (newer cameras offer both).
        sha256: bool,
        /// Requests signed so far.
        count: u32,
    },
}

impl Auth {
    /// From the `WWW-Authenticate` headers of a "401" answer.
    pub fn asked<'a>(challenges: impl Iterator<Item = &'a str>) -> Auth {
        let digests: Vec<&str> = challenges.filter(|c| c.trim_start().to_ascii_lowercase().starts_with("digest")).collect();
        let algorithm = |c: &str| param(c, "algorithm").unwrap_or_default().to_ascii_uppercase();
        let old = digests.iter().find(|c| matches!(algorithm(c).as_str(), "" | "MD5"));
        let new = digests.iter().find(|c| algorithm(c) == "SHA-256");
        match old.or(new).or(digests.first()) {
            Some(d) => Auth::Digest {
                realm: param(d, "realm").unwrap_or_default(),
                nonce: param(d, "nonce").unwrap_or_default(),
                qop: param(d, "qop").is_some_and(|q| q.split(',').any(|x| x.trim() == "auth")),
                opaque: param(d, "opaque"),
                sha256: old.is_none() && new.is_some(),
                count: 0,
            },
            None => Auth::Basic,
        }
    }

    /// The `Authorization` header for one request.
    pub fn header(&mut self, user: &str, pass: &str, method: &str, uri: &str) -> Option<String> {
        use base64::Engine;
        match self {
            Auth::None => None,
            Auth::Basic => Some(format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}")))),
            Auth::Digest { realm, nonce, qop, opaque, sha256: long, count } => {
                let hash = if *long { sha256 } else { md5 };
                let ha1 = hash(&format!("{user}:{realm}:{pass}"));
                let ha2 = hash(&format!("{method}:{uri}"));
                let mut h = format!(r#"Digest username="{user}", realm="{realm}", nonce="{nonce}", uri="{uri}""#);
                if *qop {
                    *count += 1;
                    let cnonce = format!("{:016x}", rand_core::RngCore::next_u64(&mut rand_core::OsRng));
                    let nc = format!("{count:08x}");
                    let r = hash(&format!("{ha1}:{nonce}:{nc}:{cnonce}:auth:{ha2}"));
                    h += &format!(r#", response="{r}", qop=auth, nc={nc}, cnonce="{cnonce}""#);
                } else {
                    h += &format!(r#", response="{}""#, hash(&format!("{ha1}:{nonce}:{ha2}")));
                }
                if *long {
                    h += ", algorithm=SHA-256";
                }
                if let Some(o) = opaque {
                    h += &format!(r#", opaque="{o}""#);
                }
                Some(h)
            }
        }
    }
}

/// The longest header line and answer that are read (something that isn't a
/// camera may answer on the port, too).
const MAX_LINE: u64 = 8 * 1024;
const MAX_BODY: usize = 256 * 1024;

/// A connection to a camera.
pub struct Rtsp {
    pub rd: BufReader<OwnedReadHalf>,
    pub wr: OwnedWriteHalf,
    t: Target,
    cseq: u32,
    auth: Auth,
    pub session: Option<String>,
    /// Sent as `Require:` with every request (the speaker: `talk.rs`).
    require: Option<&'static str>,
}

impl Rtsp {
    pub async fn connect(t: Target, require: Option<&'static str>) -> Result<Self> {
        let s = tokio::time::timeout(Duration::from_secs(6), TcpStream::connect((t.host.as_str(), t.port)))
            .await
            .map_err(|_| anyhow!("the camera did not answer"))?
            .with_context(|| format!("can't reach the camera at {}:{}", t.host, t.port))?;
        s.set_nodelay(true).ok();
        let (rd, wr) = s.into_split();
        Ok(Self { rd: BufReader::new(rd), wr, t, cseq: 0, auth: Auth::None, session: None, require })
    }

    pub async fn send(&mut self, method: &str, uri: &str, extra: &[(&str, &str)]) -> Result<()> {
        self.cseq += 1;
        let mut req = format!("{method} {uri} RTSP/1.0\r\nCSeq: {}\r\nUser-Agent: GAZE\r\n", self.cseq);
        if let Some(r) = self.require {
            req += &format!("Require: {r}\r\n");
        }
        if let Some(a) = self.auth.header(&self.t.user, &self.t.pass, method, uri) {
            req += &format!("Authorization: {a}\r\n");
        }
        if let Some(s) = &self.session {
            req += &format!("Session: {s}\r\n");
        }
        for (k, v) in extra {
            req += &format!("{k}: {v}\r\n");
        }
        req += "\r\n";
        self.wr.write_all(req.as_bytes()).await?;
        Ok(())
    }

    async fn line(&mut self) -> Result<String> {
        let mut l = Vec::new();
        if (&mut self.rd).take(MAX_LINE).read_until(b'\n', &mut l).await? == 0 {
            bail!("the camera closed the connection");
        }
        Ok(String::from_utf8_lossy(&l).trim_end().to_string())
    }

    /// The next answer (skipping any video or sound sent in between).
    async fn read_response(&mut self) -> Result<Response> {
        loop {
            let first = self.rd.fill_buf().await?;
            if first.is_empty() {
                bail!("the camera closed the connection");
            }
            if first[0] == b'$' {
                let mut h = [0u8; 4];
                self.rd.read_exact(&mut h).await?;
                let mut skip = vec![0u8; u16::from_be_bytes([h[2], h[3]]) as usize];
                self.rd.read_exact(&mut skip).await?;
                continue;
            }
            let line = self.line().await?;
            if !line.starts_with("RTSP/") {
                continue; // a request from the camera, or noise
            }
            let mut words = line.split_whitespace().skip(1);
            let status = words.next().and_then(|s| s.parse().ok()).unwrap_or(0);
            let reason: String = words.collect::<Vec<_>>().join(" ").chars().take(80).collect();
            let mut headers = Vec::new();
            loop {
                let l = self.line().await?;
                if l.is_empty() || headers.len() > 100 {
                    break;
                }
                if let Some((k, v)) = l.split_once(':') {
                    headers.push((k.trim().to_string(), v.trim().to_string()));
                }
            }
            let len: usize = headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("content-length")).and_then(|(_, v)| v.parse().ok()).unwrap_or(0);
            if len > MAX_BODY {
                bail!("the camera's answer is too long to be one");
            }
            let mut body = vec![0u8; len];
            self.rd.read_exact(&mut body).await?;
            return Ok(Response { status, reason, headers, body: String::from_utf8_lossy(&body).into_owned() });
        }
    }

    /// Send a request and wait for its answer, whatever it is.
    pub async fn ask(&mut self, method: &str, uri: &str, extra: &[(&str, &str)]) -> Result<Response> {
        self.send(method, uri, extra).await?;
        self.answer(method).await
    }

    /// Send a request and wait for its answer, signing in if asked to.
    pub async fn request(&mut self, method: &str, uri: &str, extra: &[(&str, &str)]) -> Result<Response> {
        let r = self.ask(method, uri, extra).await?;
        if r.status != 401 {
            return Ok(r);
        }
        if self.t.user.is_empty() {
            return Err(Refused { missing: true, hint: String::new() }.into());
        }
        self.auth = Auth::asked(r.headers("www-authenticate"));
        let r = self.ask(method, uri, extra).await?;
        if r.status == 401 {
            return Err(Refused { missing: false, hint: String::new() }.into());
        }
        Ok(r)
    }

    async fn answer(&mut self, method: &str) -> Result<Response> {
        tokio::time::timeout(Duration::from_secs(8), self.read_response()).await.map_err(|_| anyhow!("the camera did not answer {method}"))?
    }

    /// Ask what the address holds (an SDP description, if there is a stream).
    pub async fn describe(&mut self, uri: &str) -> Result<Response> {
        self.request("DESCRIBE", uri, &[("Accept", "application/sdp")]).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_addresses_and_challenges() {
        let t = Target::parse("rtsp://ad%40min:p%3Ass@192.168.1.5:8554/cam/main").unwrap();
        assert_eq!((t.user.as_str(), t.pass.as_str(), t.host.as_str(), t.port), ("ad@min", "p:ss", "192.168.1.5", 8554));
        assert_eq!(t.url, "rtsp://192.168.1.5:8554/cam/main");
        assert_eq!(Target::parse("rtsp://u:p@cam").unwrap().url, "rtsp://cam/");
        assert!(Target::parse("http://cam/video").is_none() && Target::parse("rtsp://u:p@/video").is_none());
        let d = r#"Digest realm="Login to 123", nonce="abc", qop="auth", opaque="o""#;
        assert_eq!(param(d, "nonce").as_deref(), Some("abc"));
        assert_eq!(param(d, "qop").as_deref(), Some("auth"));
    }

    #[test]
    fn signs_in_the_way_the_camera_asks() {
        // RFC 2069's form, checked by hand: MD5(MD5(user:realm:pass):nonce:MD5(method:uri)).
        let mut a = Auth::asked([r#"Digest realm="cam", nonce="n1""#, r#"Basic realm="cam""#].into_iter());
        let h = a.header("admin", "12345", "DESCRIBE", "rtsp://cam/s1").unwrap();
        let want = md5(&format!("{}:n1:{}", md5("admin:cam:12345"), md5("DESCRIBE:rtsp://cam/s1")));
        assert!(h.contains(&format!(r#"response="{want}""#)) && !h.contains("qop"), "{h}");
        // MD5 first where both are offered, SHA-256 where it's the only one.
        let long = r#"Digest realm="cam", nonce="n2", algorithm=SHA-256, qop="auth""#;
        assert!(matches!(Auth::asked([long, r#"Digest realm="cam", nonce="n1", algorithm=MD5"#].into_iter()), Auth::Digest { sha256: false, .. }));
        let mut a = Auth::asked([long].into_iter());
        let h = a.header("admin", "12345", "DESCRIBE", "rtsp://cam/s1").unwrap();
        assert!(h.contains("algorithm=SHA-256") && h.contains("nc=00000001"), "{h}");
        assert_eq!(param(&h, "response").unwrap().len(), 64);
        assert!(matches!(Auth::asked([r#"Basic realm="cam""#].into_iter()), Auth::Basic));
        assert_eq!(Auth::Basic.header("a", "b", "DESCRIBE", "x").as_deref(), Some("Basic YTpi"));
    }
}
