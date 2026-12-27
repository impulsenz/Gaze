//! A small FTP client for backing up to a NAS (Synology, QNAP, a router's
//! USB drive …): log in, make the folders, upload in passive mode under a
//! temporary name and rename it when complete. Plain FTP, as NAS boxes on a
//! home network offer it; the login is sent the way FTP sends it.

use anyhow::{Context, Result, anyhow, bail};
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

/// Where to upload: `ftp://host[:port]/folder`.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub host: String,
    pub port: u16,
    pub folder: String,
}

/// Parse `ftp://host[:port][/folder]`.
pub fn parse(url: &str) -> Option<Target> {
    let rest = url.trim().strip_prefix("ftp://")?;
    let (hostport, folder) = rest.split_once('/').unwrap_or((rest, ""));
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) if !h.contains(']') || h.ends_with(']') => (h, p.parse().ok()?),
        _ => (hostport, 21),
    };
    (!host.is_empty()).then(|| Target { host: host.trim_matches(['[', ']']).to_string(), port, folder: folder.trim_matches('/').to_string() })
}

pub fn is_ftp(remote: &str) -> bool {
    remote.trim().starts_with("ftp://")
}

struct Session {
    ctl: BufReader<TcpStream>,
}

const TIMEOUT: Duration = Duration::from_secs(30);

impl Session {
    async fn connect(t: &Target, user: &str, pass: &str) -> Result<Self> {
        let s = tokio::time::timeout(TIMEOUT, TcpStream::connect((t.host.as_str(), t.port)))
            .await
            .map_err(|_| anyhow!("{}:{} didn't answer", t.host, t.port))?
            .with_context(|| format!("cannot reach {}:{}", t.host, t.port))?;
        let mut me = Self { ctl: BufReader::new(s) };
        me.expect(&[220]).await.context("not an FTP server")?;
        let user = if user.trim().is_empty() { "anonymous" } else { user.trim() };
        let (code, msg) = me.cmd(&format!("USER {user}")).await?;
        if code == 331 {
            let (code, msg) = me.cmd(&format!("PASS {pass}")).await?;
            if code != 230 && code != 202 {
                bail!("the NAS refused the login: {msg}");
            }
        } else if code != 230 {
            bail!("the NAS refused the login: {msg}");
        }
        me.cmd("TYPE I").await?;
        Ok(me)
    }

    /// One reply: (code, text), multi-line replies joined.
    async fn reply(&mut self) -> Result<(u32, String)> {
        let mut line = String::new();
        let mut text = String::new();
        let mut first: Option<String> = None;
        loop {
            line.clear();
            let n = tokio::time::timeout(TIMEOUT, self.ctl.read_line(&mut line)).await.map_err(|_| anyhow!("the NAS stopped answering"))??;
            if n == 0 {
                bail!("the NAS closed the connection");
            }
            let l = line.trim_end();
            text.push_str(l);
            text.push(' ');
            let code = l.get(..3).filter(|c| c.chars().all(|x| x.is_ascii_digit()));
            match (&first, code) {
                (None, Some(c)) => {
                    if l.as_bytes().get(3) != Some(&b'-') {
                        return Ok((c.parse()?, text.trim().to_string()));
                    }
                    first = Some(c.to_string());
                }
                (Some(f), Some(c)) if c == f && l.as_bytes().get(3) == Some(&b' ') => {
                    return Ok((c.parse()?, text.trim().to_string()));
                }
                _ => {}
            }
        }
    }

    async fn expect(&mut self, ok: &[u32]) -> Result<String> {
        let (code, msg) = self.reply().await?;
        if !ok.contains(&code) {
            bail!("{msg}");
        }
        Ok(msg)
    }

    async fn cmd(&mut self, c: &str) -> Result<(u32, String)> {
        self.ctl.get_mut().write_all(format!("{c}\r\n").as_bytes()).await?;
        self.reply().await
    }

    async fn ok(&mut self, c: &str, codes: &[u32]) -> Result<String> {
        let (code, msg) = self.cmd(c).await?;
        if !codes.contains(&code) {
            let what = c.split(' ').next().unwrap_or(c);
            bail!("{what}: {msg}");
        }
        Ok(msg)
    }

    /// Go into `folder`, making each part that doesn't exist yet.
    async fn enter(&mut self, folder: &str) -> Result<()> {
        for part in folder.split('/').filter(|p| !p.is_empty()) {
            if self.cmd(&format!("CWD {part}")).await?.0 != 250 {
                self.cmd(&format!("MKD {part}")).await?;
                self.ok(&format!("CWD {part}"), &[250]).await.with_context(|| format!("can't make the folder {part}"))?;
            }
        }
        Ok(())
    }

    /// Go into this folder of the backup's, from one that is `depth` deep. False: there is no such folder.
    async fn go(&mut self, t: &Target, dir: &str, depth: &mut usize) -> Result<bool> {
        // (Back up by as many folders as it went down: not every NAS begins at "/".)
        for _ in 0..std::mem::take(depth) {
            self.ok("CDUP", &[200, 250]).await?;
        }
        let own = t.folder.split('/').filter(|p| !p.is_empty()).count();
        let path = format!("{}/{dir}", t.folder);
        for (n, part) in path.split('/').filter(|p| !p.is_empty()).enumerate() {
            match self.cmd(&format!("CWD {part}")).await? {
                (250, _) => *depth += 1,
                // (No such folder: nothing in it either. But the backup's own folder must be there, or it is another
                // disk, or none.)
                (550, _) if n >= own => return Ok(false),
                (_, why) => bail!("the NAS doesn't open the folder {part}: {why}"),
            }
        }
        Ok(true)
    }

    /// The files in the current folder and their sizes. `plain`: the NAS doesn't know MLSD, the exact list.
    async fn list(&mut self, plain: &mut bool) -> Result<Vec<(String, u64)>> {
        loop {
            let mut data = self.data().await?;
            let (code, msg) = self.cmd(if *plain { "LIST" } else { "MLSD" }).await?;
            if code != 150 && code != 125 {
                anyhow::ensure!(!std::mem::replace(plain, true), "the NAS doesn't say what is in a folder: {msg}");
                continue;
            }
            let mut said = Vec::new();
            tokio::time::timeout(4 * TIMEOUT, data.read_to_end(&mut said)).await.map_err(|_| anyhow!("the NAS stopped answering"))??;
            drop(data);
            self.expect(&[226, 250]).await.context("the list of a folder broke off")?;
            let said = String::from_utf8_lossy(&said);
            let entries: Vec<_> = said.lines().map(|l| l.trim_end_matches('\r')).filter(|l| !l.is_empty() && !l.starts_with("total ")).map(|l| entry(l, *plain)).collect();
            anyhow::ensure!(entries.is_empty() || entries.iter().any(|e| *e != Entry::Unknown), "the NAS lists its files in a way GAZE can't read");
            return Ok(entries.into_iter().filter_map(|e| if let Entry::File(n, s) = e { Some((n, s)) } else { None }).collect());
        }
    }

    /// A data connection (passive mode), to the same address as the control
    /// connection (NAS boxes behind routers often announce a wrong one).
    async fn data(&mut self) -> Result<TcpStream> {
        let peer = self.ctl.get_ref().peer_addr()?;
        let (code, msg) = self.cmd("EPSV").await?;
        let port = if code == 229 { msg.split('|').filter_map(|p| p.parse::<u16>().ok()).next() } else { None };
        let port = match port {
            Some(p) => p,
            None => {
                let msg = self.ok("PASV", &[227]).await?;
                let nums: Vec<u16> = msg.split(['(', ')']).nth(1).unwrap_or("").split(',').filter_map(|n| n.trim().parse().ok()).collect();
                if nums.len() != 6 {
                    bail!("unexpected passive-mode reply: {msg}");
                }
                nums[4] * 256 + nums[5]
            }
        };
        tokio::time::timeout(TIMEOUT, TcpStream::connect((peer.ip(), port)))
            .await
            .map_err(|_| anyhow!("the NAS's data connection didn't open"))?
            .context("the NAS's data connection didn't open")
    }

    /// Upload `src` as `name` in the current folder.
    async fn put(&mut self, src: &Path, name: &str) -> Result<()> {
        let tmp = format!("{name}.part");
        let mut data = self.data().await?;
        let (code, msg) = self.cmd(&format!("STOR {tmp}")).await?;
        if code != 150 && code != 125 {
            bail!("the NAS won't take the file: {msg}");
        }
        let mut f = tokio::fs::File::open(src).await?;
        let size = f.metadata().await.map(|m| m.len()).unwrap_or(0);
        let mut buf = vec![0u8; 256 * 1024];
        let mut sent = crate::cloud::Meter::of(0, size, true);
        loop {
            let n = f.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            if let Some(t) = sent.more(n) {
                tokio::time::sleep_until(t.into()).await;
            }
            tokio::time::timeout(TIMEOUT, data.write_all(&buf[..n])).await.map_err(|_| anyhow!("the NAS stopped taking the file"))??;
        }
        data.shutdown().await?;
        drop(data);
        self.expect(&[226, 250]).await.context("upload not finished")?;
        // Is all of it there? (Most NAS boxes tell; one that doesn't is believed.)
        if let (213, said) = self.cmd(&format!("SIZE {tmp}")).await?
            && let Some(has) = said.split_whitespace().nth(1).and_then(|n| n.parse::<u64>().ok())
        {
            anyhow::ensure!(has == size, "the NAS has {has} bytes of {size}");
        }
        self.cmd(&format!("DELE {name}")).await?; // an older copy, if any
        self.ok(&format!("RNFR {tmp}"), &[350]).await?;
        self.ok(&format!("RNTO {name}"), &[250]).await?;
        Ok(())
    }

    async fn quit(mut self) {
        let _ = self.cmd("QUIT").await;
    }
}

/// Upload a file to `<folder>/<rel>` on the NAS.
pub async fn upload(t: &Target, user: &str, pass: &str, src: &Path, rel: &str) -> Result<()> {
    let mut s = Session::connect(t, user, pass).await?;
    let path = format!("{}/{}", t.folder, rel);
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", &path));
    s.enter(dir).await?;
    s.put(src, name).await?;
    s.quit().await;
    Ok(())
}

/// Delete `<folder>/<cam>/<rel>` of each of these on the NAS. One that isn't there is done.
pub async fn remove(t: &Target, user: &str, pass: &str, cam: &str, rels: &[String]) -> Result<()> {
    let mut s = Session::connect(t, user, pass).await?;
    let mut depth = 0;
    let mut at = None;
    for r in rels {
        let (dir, name) = r.rsplit_once('/').unwrap_or(("", r));
        if at != Some(dir) {
            at = None;
            if !s.go(t, &format!("{cam}/{dir}"), &mut depth).await? {
                continue;
            }
            at = Some(dir);
        }
        let (code, why) = s.cmd(&format!("DELE {name}")).await?;
        // (550 is "not there" as well as "you may not": the size tells which.)
        if code != 250 && s.cmd(&format!("SIZE {name}")).await?.0 != 550 {
            bail!("the NAS doesn't delete {name}: {why}");
        }
    }
    s.quit().await;
    Ok(())
}

/// How big the files in these folders of the backup's are, by their path.
pub async fn sizes(t: &Target, user: &str, pass: &str, dirs: &[String]) -> Result<HashMap<String, u64>> {
    let mut s = Session::connect(t, user, pass).await?;
    let (mut depth, mut plain, mut out) = (0, false, HashMap::new());
    for d in dirs {
        if s.go(t, d, &mut depth).await? {
            out.extend(s.list(&mut plain).await?.into_iter().map(|(name, size)| (format!("{d}/{name}"), size)));
        }
    }
    s.quit().await;
    Ok(out)
}

/// A line of a folder's list.
#[derive(Debug, PartialEq)]
enum Entry {
    File(String, u64),
    /// A folder, a link …
    Other,
    Unknown,
}

/// MLSD: "type=file;size=123;modify=…; name". LIST: as `ls -l` shows it ("-rw-r--r-- 1 me us 123 Dec 27 14:02 name"), or as
/// Windows does ("12-27-26  02:02PM  123 name").
fn entry(l: &str, plain: bool) -> Entry {
    if !plain {
        let Some((facts, name)) = l.split_once("; ").or_else(|| l.split_once(' ')) else { return Entry::Unknown };
        let fact = |k: &str| facts.split(';').filter_map(|f| f.split_once('=')).find(|(n, _)| n.eq_ignore_ascii_case(k)).map(|(_, v)| v);
        return match (fact("type"), fact("size").and_then(|s| s.parse().ok())) {
            (Some(t), Some(size)) if t.eq_ignore_ascii_case("file") => Entry::File(name.to_string(), size),
            (Some(t), _) if !t.eq_ignore_ascii_case("file") => Entry::Other,
            _ => Entry::Unknown,
        };
    }
    // The columns before the name, and the name with any spaces in it.
    let columns = |n: usize| {
        let (mut rest, mut cols) = (l, Vec::new());
        for _ in 0..n {
            let (c, r) = rest.trim_start().split_once(' ')?;
            cols.push(c);
            rest = r;
        }
        Some((cols, rest))
    };
    if l.starts_with(['d', 'l']) {
        return Entry::Other;
    }
    if l.starts_with('-') {
        let found = columns(8).and_then(|(c, name)| Some(Entry::File(name.to_string(), c[4].parse().ok()?)));
        return found.unwrap_or(Entry::Unknown);
    }
    match columns(3) {
        Some((c, _)) if c[2] == "<DIR>" => Entry::Other,
        Some((c, name)) if c[0].contains(['-', '/']) => c[2].parse().map_or(Entry::Unknown, |s| Entry::File(name.to_string(), s)),
        _ => Entry::Unknown,
    }
}

/// Log in, make the folder and check it can be written to.
pub async fn test(t: &Target, user: &str, pass: &str) -> Result<()> {
    let mut s = Session::connect(t, user, pass).await?;
    s.enter(&t.folder).await?;
    let probe = std::env::temp_dir().join(format!("gaze-ftp-test-{}", std::process::id()));
    std::fs::write(&probe, b"GAZE can write here")?;
    let r = s.put(&probe, ".gaze-test").await;
    let _ = std::fs::remove_file(&probe);
    r?;
    s.cmd("DELE .gaze-test").await?;
    s.quit().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_lists_of_files() {
        use super::Entry::{self, File, Other, Unknown};
        let name = || "ev-1 x.mp4".to_string();
        let all: [(&str, bool, Entry); 9] = [
            ("type=file;size=123;modify=20261227140210; ev-1 x.mp4", false, File(name(), 123)),
            ("Size=123;Type=file; ev-1 x.mp4", false, File(name(), 123)),
            ("type=cdir;modify=20261227140210; .", false, Other),
            ("what is this", false, Unknown),
            ("-rw-r--r--   1 me   users   123 Dec 27 14:02 ev-1 x.mp4", true, File(name(), 123)),
            ("drwxr-xr-x   2 me   users  4096 Dec 27 14:02 timeline", true, Other),
            ("12-27-26  02:02PM                  123 ev-1 x.mp4", true, File(name(), 123)),
            ("12-27-26  02:02PM       <DIR>          timeline", true, Other),
            ("nonsense", true, Unknown),
        ];
        for (line, plain, want) in all {
            assert_eq!(super::entry(line, plain), want, "{line}");
        }
    }

    #[test]
    fn parses_addresses() {
        let t = super::parse("ftp://nas.local/Cameras/GAZE/").unwrap();
        assert_eq!((t.host.as_str(), t.port, t.folder.as_str()), ("nas.local", 21, "Cameras/GAZE"));
        let t = super::parse("ftp://192.168.1.5:2121").unwrap();
        assert_eq!((t.host.as_str(), t.port, t.folder.as_str()), ("192.168.1.5", 2121, ""));
        assert!(super::parse("gdrive:NVR").is_none());
        assert!(super::parse("ftp://").is_none());
    }
}
