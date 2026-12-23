//! GAZE Windows Notifier downloads (Settings → GAZE Windows Notifier): the
//! small Windows program (`src/notifier/`, `GAZE-Windows-Notifier.exe`;
//! "GAZE Notifier" before GAZE 1.0.30) that shows GAZE's
//! Windows notifications on another computer, handed to the browser with
//! this GAZE's address and a new access token of the account added to it
//! (`notifier/pack.rs`). The token is an ordinary API token ("GAZE Windows
//! Notifier …", listed and removable under the account's access tokens);
//! the notifier only reads `GET /api/desktop/alerts` and the pictures.
//!
//! The program comes from, in turn: next to GAZE's own program (a release
//! puts it there; also for testing), a copy downloaded before for this
//! version of GAZE (`nvr-data/notifier/`), or the newest release, checked
//! against its checksum. Recording never depends on any of it.

use crate::manager::Manager;
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[path = "notifier/pack.rs"]
pub mod pack;

pub const ASSET: &str = "GAZE-Windows-Notifier.exe";
/// Its name, as the page and the program show it.
pub const NAME: &str = "GAZE Windows Notifier";
/// Names of the tokens made for notifiers start with this…
pub const TOKEN_NAME: &str = NAME;
/// … or this, for those made before the new name (still listed).
pub const OLD_TOKEN_NAME: &str = "Windows notifier";

fn cache_dir(data: &Path) -> PathBuf {
    data.join("notifier")
}

/// The program: beside GAZE, cached for this version, or from the newest release.
async fn program(mgr: &Manager) -> Result<Vec<u8>> {
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf))
        && let Ok(b) = std::fs::read(dir.join(ASSET))
    {
        return Ok(b);
    }
    let cache = cache_dir(&mgr.data_dir);
    let (exe, ver) = (cache.join(ASSET), cache.join("version.txt"));
    if std::fs::read_to_string(&ver).is_ok_and(|v| v.trim() == env!("CARGO_PKG_VERSION"))
        && let Ok(b) = std::fs::read(&exe)
    {
        return Ok(b);
    }
    let repo = crate::update::repo(&mgr.config().update);
    if repo.is_empty() {
        bail!("this GAZE wasn't built with a place to download the notifier from: put {ASSET} next to GAZE's program");
    }
    let web = std::env::var("GAZE_UPDATE_WEB").unwrap_or_else(|_| "https://github.com".into());
    let base = format!("{web}/{repo}/releases/latest/download/{ASSET}");
    let c = reqwest::Client::builder()
        .user_agent(concat!("GAZE-updater/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(30))
        .timeout(Duration::from_secs(300))
        .build()?;
    let missing = "the newest GAZE release has no notifier yet";
    let want = crate::update::checksum(&c, &format!("{base}.sha256")).await?;
    let bytes = c.get(&base).send().await.context("cannot reach GitHub")?.error_for_status().context(missing)?.bytes().await?.to_vec();
    if crate::jobs::sha256_hex(&bytes) != want {
        bail!("the notifier download doesn't match its checksum");
    }
    std::fs::create_dir_all(&cache)?;
    std::fs::write(&exe, &bytes)?;
    std::fs::write(&ver, env!("CARGO_PKG_VERSION"))?;
    // The copy under the name before (GAZE 1.0.29 and older).
    let _ = std::fs::remove_file(cache.join("GAZE-Notifier.exe"));
    Ok(bytes)
}

/// The address the notifier will use: what the browser had, as "http(s)://…/".
pub fn address_ok(url: &str) -> bool {
    (url.starts_with("http://") || url.starts_with("https://")) && url.ends_with('/') && url.len() < 500 && !url.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// A notifier for this account, ready to download: (file, token ID).
pub async fn package(mgr: &Manager, user: &str, url: &str) -> Result<(Vec<u8>, String)> {
    if !address_ok(url) {
        bail!("not a web address");
    }
    let program = program(mgr).await?;
    let cfg = mgr.config();
    // GAZE's own certificate: the notifier trusts exactly that one.
    let cert = if url.starts_with("https://") && cfg.server.https_cert.trim().is_empty() {
        crate::tls::certificate(&mgr.data_dir, &cfg.server).ok().map(|(c, _, _)| String::from_utf8_lossy(&c).into_owned()).unwrap_or_default()
    } else {
        String::new()
    };
    let name = format!("{TOKEN_NAME} ({})", crate::clock::Local::now().format("%-d %b %Y %H:%M"));
    let (token_id, token) = mgr.users.new_token(user, &name)?;
    let conn = pack::Conn { url: url.to_string(), token, token_id: token_id.clone(), user: user.to_string(), cert };
    Ok((pack::pack(&program, &conn), token_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_addresses() {
        assert!(address_ok("http://192.168.1.20:8080/"));
        assert!(address_ok("https://gaze.tail1234.ts.net/cams/"));
        assert!(!address_ok("http://192.168.1.20:8080"), "must end in /");
        assert!(!address_ok("file:///C:/Windows/"));
        assert!(!address_ok("javascript:alert(1)/"));
        assert!(!address_ok("http://a b/"));
    }
}
