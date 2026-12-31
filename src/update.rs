//! Updates from GitHub releases (Settings → About).
//!
//! GitHub builds GAZE for Windows when a new version reaches the default
//! branch (.github/workflows/release.yml). GAZE checks the newest release now
//! and then; to update it downloads the new GAZE.exe, checks its
//! SHA-256 (and the release signature, in builds made with a release key:
//! signing.rs), runs it once to see that it works on this computer
//! (`try_out`), puts it in place of the running one and restarts — as a
//! Windows service too. With automatic updates on, this happens when no alert
//! is going on. The program it replaced is kept for a day: if the new one ends
//! badly three times in its first minutes, the old one is put back
//! (`went_back`) and that version isn't installed by itself again.

use crate::clock::{DateTime, Local};
use crate::oswhy::{self, failed};
use crate::sync::{MutexExt, put_in_place};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tracing::{info, warn};

/// Where updates come from unless the settings say otherwise: the GitHub
/// repository this program was built from (set by the release workflow),
/// or the original GAZE repository.
pub const DEFAULT_REPO: &str = match option_env!("GAZE_UPDATE_REPO") {
    Some(r) => r,
    None => "impulsenz/Gaze",
};

/// "owner/name" of the repository to update from.
pub fn repo(cfg: &crate::config::UpdateConfig) -> String {
    let r = cfg.repo.trim().trim_start_matches("https://github.com/").trim_end_matches('/');
    if r.split('/').count() == 2 && r.split('/').all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))) {
        r.to_string()
    } else {
        DEFAULT_REPO.to_string()
    }
}
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The same, read while GAZE runs, for the notes about an update (`Last`). The compiler builds a constant into each
/// comparison, and the program test (`tools/e2e/program.js`) makes an older GAZE by changing the number in a finished one.
fn own_version() -> &'static str {
    std::hint::black_box(VERSION)
}

/// A release file's checksum (`<file>.sha256`, lowercase hex), checked
/// against the release signature when this GAZE was built with a release
/// key (signing.rs). For GAZE, the watchdog and the notifier alike.
pub async fn checksum(c: &reqwest::Client, sha_url: &str) -> Result<String> {
    let resp = c.get(sha_url).send().await.context("cannot reach GitHub")?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        let name = sha_url.rsplit('/').next().unwrap_or("").trim_end_matches(".sha256");
        bail!("the release has no {name} yet");
    }
    let file = resp.error_for_status()?.bytes().await?;
    if crate::signing::required() {
        let sig = match c.get(format!("{sha_url}.sig")).send().await.context("cannot reach GitHub")? {
            r if r.status() == reqwest::StatusCode::NOT_FOUND => None,
            r => Some(r.error_for_status()?.bytes().await?),
        };
        crate::signing::check(&file, sig.as_deref()).map_err(anyhow::Error::msg)?;
    }
    Ok(String::from_utf8_lossy(&file).split_whitespace().next().unwrap_or("").to_lowercase())
}

/// The release file for this system.
fn asset_names() -> &'static [&'static str] {
    if cfg!(all(windows, target_arch = "x86_64")) { &["GAZE.exe"] } else { &[] }
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct Status {
    pub current: String,
    /// Repository updates come from ("owner/name").
    pub repo: String,
    /// Newest version on GitHub.
    pub latest: Option<String>,
    pub notes: String,
    pub published: Option<String>,
    pub available: bool,
    pub checked: Option<DateTime<Local>>,
    /// "idle", "checking", "downloading", "installing", "restarting".
    pub state: String,
    pub done: u64,
    pub total: u64,
    pub error: Option<String>,
    #[serde(skip)]
    url: String,
    #[serde(skip)]
    sha_url: String,
}

static STATUS: Mutex<Option<Status>> = Mutex::new(None);
/// How to restart GAZE once the new program is in place (set by main).
static RESTART: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

pub fn set_restart(f: impl Fn() + Send + Sync + 'static) {
    let _ = RESTART.set(Box::new(f));
}

/// Restart GAZE now (as after an update).
pub fn restart_now() -> bool {
    match RESTART.get() {
        Some(f) => {
            f();
            true
        }
        None => false,
    }
}

fn with<R>(f: impl FnOnce(&mut Status) -> R) -> R {
    let mut g = STATUS.locked();
    let s = g.get_or_insert_with(|| Status { current: VERSION.into(), repo: DEFAULT_REPO.into(), state: "idle".into(), ..Default::default() });
    f(s)
}

pub fn status() -> Status {
    with(|s| s.clone())
}

/// "v1.2.3" → (1, 2, 3).
pub fn parse_version(v: &str) -> Option<(u32, u32, u32)> {
    let v = v.trim().trim_start_matches(['v', 'V']);
    let core = v.split(['-', '+']).next()?;
    let mut p = core.split('.').map(|x| x.parse::<u32>().ok());
    Some((p.next()??, p.next().flatten().unwrap_or(0), p.next().flatten().unwrap_or(0)))
}

fn client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .user_agent(concat!("GAZE-updater/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(30))
        .read_timeout(Duration::from_secs(60))
        .build()?)
}

/// GitHub's normal web pages (the release page and downloads): not limited
/// like its API, which allows only 60 requests an hour per internet
/// connection when not signed in. `GAZE_UPDATE_WEB` points elsewhere for
/// tests.
fn web_base() -> String {
    std::env::var("GAZE_UPDATE_WEB").unwrap_or_else(|_| "https://github.com".into())
}

fn api_base() -> String {
    std::env::var("GAZE_UPDATE_API").unwrap_or_else(|_| "https://api.github.com".into())
}

/// GitHub said "too many requests": don't ask again before this.
static NOT_BEFORE: Mutex<Option<DateTime<Local>>> = Mutex::new(None);

/// When GitHub lets us ask again, from its answer (Retry-After or its
/// rate-limit reset time); 15 minutes if it doesn't say.
fn retry_time(resp: &reqwest::Response) -> DateTime<Local> {
    let h = |n: &str| resp.headers().get(n).and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse::<i64>().ok());
    let now = Local::now();
    if let Some(secs) = h("retry-after") {
        return now + crate::clock::Duration::seconds(secs.clamp(10, 3600));
    }
    if let Some(reset) = h("x-ratelimit-reset")
        && let Some(t) = DateTime::from_timestamp(reset, 0)
    {
        let t = t.with_timezone(&Local);
        if t > now {
            return t.min(now + crate::clock::Duration::hours(1));
        }
    }
    now + crate::clock::Duration::minutes(15)
}

fn limited(resp: &reqwest::Response) -> bool {
    resp.status() == reqwest::StatusCode::TOO_MANY_REQUESTS
        || (resp.status() == reqwest::StatusCode::FORBIDDEN && resp.headers().get("x-ratelimit-remaining").is_some_and(|v| v == "0"))
}

/// Ask GitHub for the newest release.
///
/// The newest version comes from the address github.com/<repo>/releases/latest
/// redirects to (a web page, not the limited API); the program and its
/// checksum are at fixed download addresses. The API is only asked once
/// per new version, for the release notes (optional).
pub async fn check(repo: &str) -> Result<Status> {
    if let Some(t) = *NOT_BEFORE.locked()
        && t > Local::now()
    {
        bail!("GitHub asked GAZE to wait before checking again (it limits checks from one internet connection); checking again at {}", t.format("%H:%M"));
    }
    with(|s| {
        s.state = "checking".into();
        s.error = None;
        s.repo = repo.to_string();
    });
    let res = async {
        let web = web_base();
        let no_redirect = reqwest::Client::builder()
            .user_agent(concat!("GAZE-updater/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(30))
            .timeout(Duration::from_secs(60))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        // A renamed or moved repository answers with its new address: follow
        // it (a few steps at most) and download from there.
        let mut repo = repo.to_string();
        let mut resp = no_redirect.get(format!("{web}/{repo}/releases/latest")).send().await.context("cannot reach GitHub")?;
        for _ in 0..3 {
            let Some(moved) = resp.headers().get("location").and_then(|v| v.to_str().ok()).and_then(moved_repo).filter(|m| *m != repo) else {
                break;
            };
            info!("updates: GitHub repository {repo} is now {moved}");
            repo = moved;
            with(|s| s.repo = repo.clone());
            resp = no_redirect.get(format!("{web}/{repo}/releases/latest")).send().await.context("cannot reach GitHub")?;
        }
        if limited(&resp) {
            let t = retry_time(&resp);
            *NOT_BEFORE.locked() = Some(t);
            bail!("GitHub limits how often one internet connection can check; checking again at {}", t.format("%H:%M"));
        }
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            bail!("repository {repo} not found (or it's private)");
        }
        let location = resp.headers().get("location").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        // ".../releases/tag/v0.5.6"; without any release it points at ".../releases".
        let Some(tag) = location.rsplit_once("/releases/tag/").map(|(_, t)| t.split(['?', '#']).next().unwrap_or(t).to_string()).filter(|t| !t.is_empty()) else {
            bail!("no releases yet");
        };
        let tag = crate::address::pct_decode(&tag);
        let version = tag.trim_start_matches('v').to_string();
        let newer = matches!((parse_version(&tag), parse_version(VERSION)), (Some(l), Some(c)) if l > c);
        if asset_names().is_empty() && newer {
            bail!("no ready-made updates for this kind of computer");
        }
        let known = with(|s| s.latest.as_deref() == Some(version.as_str()) && s.checked.is_some());
        if known {
            with(|s| s.checked = Some(Local::now()));
            return anyhow::Ok(());
        }
        // A new version: is the program for this computer attached?
        // (its small checksum file; GitHub's file storage refuses HEAD requests)
        let mut url = String::new();
        let mut has_asset = false;
        if newer {
            for name in asset_names() {
                let u = format!("{web}/{repo}/releases/download/{tag}/{name}");
                if client()?.get(format!("{u}.sha256")).send().await.is_ok_and(|r| r.status().is_success()) {
                    (url, has_asset) = (u, true);
                    break;
                }
            }
        }
        // Release notes and date (optional; the API may be rate-limited).
        let (mut notes, mut published) = (String::new(), None);
        if newer
            && let Ok(r) = client()?.get(format!("{}/repos/{repo}/releases/tags/{tag}", api_base())).header("Accept", "application/vnd.github+json").send().await
            && r.status().is_success()
            && let Ok(v) = r.json::<Value>().await
        {
            notes = v["body"].as_str().unwrap_or("").to_string();
            published = v["published_at"].as_str().map(String::from);
        }
        with(|s| {
            s.latest = Some(version);
            s.notes = notes;
            s.published = published;
            s.available = newer && has_asset;
            s.url = if has_asset { url.clone() } else { String::new() };
            s.sha_url = if has_asset { format!("{url}.sha256") } else { String::new() };
            s.checked = Some(Local::now());
        });
        if newer && !has_asset {
            bail!("GAZE {tag} has no ready-made program for this kind of computer yet");
        }
        anyhow::Ok(())
    }
    .await;
    with(|s| {
        s.state = "idle".into();
        if let Err(e) = &res {
            s.error = Some(format!("{e:#}"));
            s.checked = Some(Local::now());
        }
    });
    res.map(|_| status())
}

/// The repository a "releases/latest" address moved to
/// ("https://github.com/owner/new-name/releases/latest" → "owner/new-name").
fn moved_repo(location: &str) -> Option<String> {
    let path = location.split(['?', '#']).next()?.strip_suffix("/releases/latest")?;
    let mut parts = path.rsplit('/');
    let (name, owner) = (parts.next()?, parts.next()?);
    let ok = |p: &str| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)) && p != "." && p != "..";
    (ok(owner) && ok(name)).then(|| format!("{owner}/{name}"))
}

/// The same file, of two in GAZE's folder? (By name: Windows can write the path of one folder in several ways.)
fn same_name(a: &Path, b: &Path) -> bool {
    a.file_name().zip(b.file_name()).is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
}

fn sibling(exe: &Path, suffix: &str) -> PathBuf {
    let name = exe.file_stem().and_then(|s| s.to_str()).unwrap_or("nvr");
    let ext = exe.extension().and_then(|s| s.to_str()).map(|e| format!(".{e}")).unwrap_or_default();
    exe.with_file_name(format!("{name}{suffix}{ext}"))
}

/// The last update, for the program it put in place (`nvr-data/update.json`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct Last {
    from: String,
    to: String,
    /// The program it replaced, kept for a day beside this one: its file name.
    old: PathBuf,
    at: DateTime<Local>,
    /// Starts of the new one that haven't ended, or ended badly.
    #[serde(default)]
    starts: u32,
    /// It works: it ran for ten minutes, or was closed as it should.
    #[serde(default)]
    good: bool,
    /// It didn't: `from` was put back.
    #[serde(default)]
    back: bool,
}

/// Starts that may end badly before the version before is put back.
const CHANCES: u32 = 3;

impl Last {
    fn file(data: &Path) -> PathBuf {
        data.join("update.json")
    }

    fn read(data: &Path) -> Option<Self> {
        serde_json::from_slice(&std::fs::read(Self::file(data)).ok()?).ok()
    }

    /// The program it replaced is still there on purpose: the new one has to prove itself first, and for a day.
    fn keeps(&self, program: &Path) -> bool {
        self.to == own_version() && !self.back && same_name(&self.old, program) && (!self.good || Local::now() - self.at < crate::clock::Duration::days(1))
    }

    fn save(&self, data: &Path) {
        if let Err(e) = crate::sync::write_atomic(&Self::file(data), &serde_json::to_vec(self).unwrap_or_default()) {
            warn!("couldn't note how the update went: {e}");
        }
    }

    /// `version` starts now (this is asked at every start). True: put the version before back.
    fn starts(&mut self, version: &str) -> bool {
        if self.good || self.back || self.to != version {
            return false;
        }
        self.starts += 1;
        self.starts > CHANCES
    }
}

/// Asked at every start: a version that has ended badly three times in its first minutes is replaced by the one before
/// it, which is then to be started.
pub fn went_back(data: &Path) -> bool {
    let Some(mut last) = Last::read(data).filter(|l| l.to == own_version() && !l.good && !l.back) else { return false };
    if last.starts(own_version()) {
        let put_back = std::env::current_exe().map_err(Into::into).and_then(|exe| {
            let old = exe.with_file_name(&last.old);
            if old.is_file() { swap_in(&old, &exe) } else { Err(anyhow::anyhow!("it isn't there any more")) }
        });
        match put_back {
            Ok(_) => {
                warn!("GAZE {} ended badly {CHANCES} times just after it was installed: GAZE {} is put back", last.to, last.from);
                last.back = true;
            }
            Err(e) => {
                warn!("GAZE {} ended badly {CHANCES} times just after it was installed, but GAZE {} couldn't be put back: {e:#}", last.to, last.from);
                last.good = true;
            }
        }
    }
    last.save(data);
    last.back
}

/// This GAZE, running (in this data folder).
pub struct Running(pub PathBuf);

impl Running {
    /// It is closed as it should be, or has run for a while: an update that got this far is fine.
    pub fn ended_well(&self) {
        if let Some(mut last) = Last::read(&self.0)
            && last.to == own_version()
            && !last.good
            && !last.back
        {
            last.good = true;
            last.save(&self.0);
        }
    }
}

/// `--check [settings file]`, run by the GAZE that is about to be replaced by this program: does it start on this
/// computer, and can it read the settings? Says its version.
pub fn check_program(settings: Option<&Path>) -> i32 {
    if let Some(Err(e)) = settings.and_then(|p| std::fs::read_to_string(p).ok()).map(|t| crate::config::Config::from_toml(&t)) {
        eprintln!("it can't read this GAZE's settings: {e:#}");
        return 1;
    }
    println!("{VERSION}");
    0
}

/// Run the new program once before it takes this one's place (`check_program`). Versions before 1.0.55 can't be asked.
async fn try_out(new: &Path, version: &str, settings: &Path) -> Result<()> {
    if parse_version(version).is_none_or(|v| v < (1, 0, 55)) {
        return Ok(());
    }
    let mut run = crate::load::cmd(new);
    run.arg("--check").stdin(std::process::Stdio::null()).kill_on_drop(true);
    // (Settings this version can't read either don't count against the new one.)
    if crate::config::Config::safe_mode().is_none() {
        run.arg(settings);
    }
    let out = match tokio::time::timeout(Duration::from_secs(60), run.output()).await {
        Err(_) => bail!("the new version doesn't start on this computer (no answer for a minute); nothing was changed"),
        Ok(Err(e)) => bail!("Windows can't start the new version ({e}); nothing was changed"),
        Ok(Ok(o)) => o,
    };
    let said = |b: &[u8]| String::from_utf8_lossy(b).trim().chars().take(300).collect::<String>();
    if !out.status.success() {
        bail!("the new version doesn't work on this computer (it {}: {}); nothing was changed", crate::ran::ended(out.status), said(&out.stderr));
    }
    if said(&out.stdout) != version {
        bail!("the download is GAZE {} instead of {version}; nothing was changed", said(&out.stdout));
    }
    Ok(())
}

/// The previous program, left behind by an update: deleted when the new one
/// has worked for a day (one still in use stays until next time).
fn clean_old(data: &Path) {
    if let Ok(exe) = std::env::current_exe() {
        // Left-over copies of GAZE's program next to it (the one replaced by
        // an update, a download that didn't finish). The one replaced may still be closing
        // while this starts: tried again for a minute.
        let last = Last::read(data);
        let mut leftovers = left_over_programs(&exe);
        leftovers.retain(|p| !last.as_ref().is_some_and(|l| l.keeps(p)));
        if !leftovers.is_empty() {
            std::thread::spawn(move || {
                let mut left = leftovers;
                for _ in 0..20 {
                    left.retain(|p| p.exists() && std::fs::remove_file(p).is_err());
                    if left.is_empty() {
                        return;
                    }
                    std::thread::sleep(Duration::from_secs(3));
                }
            });
        }
    }
}

/// Old and half-downloaded copies of GAZE's program in its folder:
/// "<name>.old.exe", "<name>.old2.exe" …, "<name>.new.exe" (no ".exe"
/// elsewhere), for this program's name.
pub(crate) fn left_over_programs(exe: &Path) -> Vec<PathBuf> {
    let Some(dir) = exe.parent() else { return vec![] };
    let ext = exe.extension().and_then(|e| e.to_str()).map(|e| format!(".{e}")).unwrap_or_default();
    let own = exe.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_lowercase();
    let names: Vec<String> = [own.as_str(), "gaze"].iter().map(|s| s.to_string()).collect();
    let Ok(rd) = std::fs::read_dir(dir) else { return vec![] };
    rd.flatten()
        .map(|e| e.path())
        .filter(|p| p != exe && p.is_file())
        .filter(|p| {
            let f = p.file_name().and_then(|f| f.to_str()).unwrap_or("").to_lowercase();
            let Some(base) = f.strip_suffix(&ext.to_lowercase()) else { return false };
            names
                .iter()
                .any(|n| base.strip_prefix(n.as_str()).is_some_and(|rest| rest == ".new" || rest.strip_prefix(".old").is_some_and(|d| d.chars().all(|c| c.is_ascii_digit()))))
        })
        .collect()
}

/// Put the downloaded program (`new`) in the place of the running one
/// (`exe`): the running one is renamed aside (allowed on Windows too, not
/// overwriting). Tried a few times — antivirus programs often hold a new
/// file for a moment — and with another name for the old copy when an
/// earlier one is still in use (by a copy of GAZE that hasn't restarted).
/// Returns where the replaced program is now.
pub fn swap_in(new: &Path, exe: &Path) -> Result<PathBuf> {
    let mut tries = 1;
    loop {
        let old = (1..10)
            .map(|n| sibling(exe, &if n == 1 { ".old".to_string() } else { format!(".old{n}") }))
            .find(|p| !same_name(p, new) && (!p.exists() || std::fs::remove_file(p).is_ok()));
        let Some(old) = old else { bail!("old copies of GAZE next to it are still in use: restart the computer, then try again") };
        match std::fs::rename(exe, &old) {
            Ok(()) => {
                if let Err(e) = std::fs::rename(new, exe) {
                    let e = failed("could not put the new program in place,", exe)(e);
                    // (Without a program there GAZE couldn't start again.)
                    if let Err(back) = put_in_place(&old, exe) {
                        tracing::error!(
                            "GAZE's program couldn't be put back: rename {} to {} by hand, or GAZE won't start again ({})",
                            old.display(),
                            exe.display(),
                            oswhy::file(&back, exe)
                        );
                    }
                    return Err(e);
                }
                return Ok(old);
            }
            Err(e) if tries == 6 => return Err(failed("could not move the running program aside,", exe)(e)),
            Err(_) => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    }
}

/// One release on GitHub, for "Other versions" (Settings → About) and what's new before an update.
#[derive(Debug, Clone, Serialize)]
pub struct Release {
    pub version: String,
    pub tag: String,
    /// When it was released (GitHub's time, RFC 3339).
    pub published: Option<String>,
    /// The version running now.
    pub current: bool,
    /// It has the program for this computer, with its checksum.
    pub ready: bool,
    /// What's new in it (its section of the changelog).
    pub notes: String,
}

/// A release tag that is safe to put in a download address ("v1.0.32").
fn tag_ok(tag: &str) -> bool {
    !tag.is_empty() && tag.len() <= 40 && tag.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c)) && parse_version(tag).is_some()
}

/// The releases on GitHub, newest first (drafts and test releases left
/// out). Asks GitHub's API once (it allows 60 an hour without signing in),
/// so only when someone opens "Other versions" or is about to update (what's new).
pub async fn releases(repo: &str) -> Result<Vec<Release>> {
    let resp =
        client()?.get(format!("{}/repos/{repo}/releases?per_page=40", api_base())).header("Accept", "application/vnd.github+json").send().await.context("cannot reach GitHub")?;
    if limited(&resp) {
        bail!("GitHub limits how often one internet connection can ask; try again at {}", retry_time(&resp).format("%H:%M"));
    }
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        bail!("repository {repo} not found (or it's private)");
    }
    let list: Vec<Value> = resp.error_for_status()?.json().await?;
    Ok(release_list(&list, asset_names()))
}

fn release_list(list: &[Value], wanted: &[&str]) -> Vec<Release> {
    let mut out: Vec<Release> = list
        .iter()
        .filter(|r| !r["draft"].as_bool().unwrap_or(false) && !r["prerelease"].as_bool().unwrap_or(false))
        .filter_map(|r| {
            let tag = r["tag_name"].as_str().filter(|t| tag_ok(t))?.to_string();
            let assets: Vec<&str> = r["assets"].as_array().map(|a| a.iter().filter_map(|x| x["name"].as_str()).collect()).unwrap_or_default();
            let ready = wanted.iter().any(|n| assets.contains(n) && assets.contains(&format!("{n}.sha256").as_str()));
            let version = tag.trim_start_matches(['v', 'V']).to_string();
            Some(Release {
                current: parse_version(&version) == parse_version(VERSION),
                version,
                tag,
                published: r["published_at"].as_str().map(String::from),
                ready,
                notes: r["body"].as_str().unwrap_or("").to_string(),
            })
        })
        .collect();
    out.sort_by_key(|r| std::cmp::Reverse(parse_version(&r.tag)));
    out
}

/// Whether the version with this tag can be installed here (asked before
/// starting, so the page hears why not); the program's file name if so.
pub fn can_install(tag: &str) -> Result<&'static str> {
    if !tag_ok(tag) {
        bail!("not a release");
    }
    let Some(name) = asset_names().first() else {
        bail!("no ready-made programs for this kind of computer");
    };
    if parse_version(tag) == parse_version(VERSION) {
        bail!("that's the version running now");
    }
    Ok(name)
}

/// Install the version with this tag (older or newer), then restart: the
/// same download, checksum and signature checks as an update.
pub async fn install_version(mgr: &crate::manager::Manager, tag: &str) -> Result<()> {
    let repo = repo(&mgr.config().update);
    let name = can_install(tag)?;
    let url = format!("{}/{repo}/releases/download/{tag}/{name}", web_base());
    let sha_url = format!("{url}.sha256");
    install_from(mgr, tag.trim_start_matches(['v', 'V']).to_string(), url, sha_url).await
}

/// Download, check and install the newest release, then restart.
pub async fn install(mgr: &crate::manager::Manager) -> Result<()> {
    let st = status();
    if !st.available {
        bail!("no update available");
    }
    install_from(mgr, st.latest.clone().unwrap_or_default(), st.url.clone(), st.sha_url.clone()).await
}

/// Download the program at `url`, check it against `sha_url` (and the
/// release signature), try it, put it in place and restart.
async fn install_from(mgr: &crate::manager::Manager, version: String, url: String, sha_url: String) -> Result<()> {
    if with(|s| s.state != "idle") {
        bail!("an update is already in progress");
    }
    let res = async {
        let exe = std::env::current_exe()?;
        let new = sibling(&exe, ".new");
        with(|s| {
            s.state = "downloading".into();
            s.done = 0;
            s.total = 0;
            s.error = None;
        });
        let job = crate::jobs::start("download", format!("Downloading GAZE {version}"));
        let c = client()?;
        let want = if sha_url.is_empty() { None } else { Some(checksum(&c, &sha_url).await?) };
        let mut resp = c.get(&url).send().await.context("cannot reach GitHub")?.error_for_status()?;
        let total = resp.content_length().unwrap_or(0);
        let mut file = tokio::fs::File::create(&new).await.with_context(|| format!("writing {}", new.display()))?;
        let mut hash = Sha256::new();
        let mut got = 0u64;
        job.can_cancel();
        loop {
            let chunk = match job.unless_cancelled(resp.chunk()).await {
                Ok(c) => c?,
                Err(c) => {
                    drop(file);
                    let _ = std::fs::remove_file(&new);
                    return Err(c.into());
                }
            };
            let Some(chunk) = chunk else { break };
            tokio::io::AsyncWriteExt::write_all(&mut file, &chunk).await?;
            hash.update(&chunk);
            got += chunk.len() as u64;
            job.bytes(got, total);
            with(|s| {
                s.done = got;
                s.total = total;
            });
        }
        tokio::io::AsyncWriteExt::flush(&mut file).await?;
        drop(file);
        let have: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if let Some(w) = want
            && w != have
        {
            let _ = std::fs::remove_file(&new);
            bail!("the download is damaged (checksum differs); nothing was changed");
        }
        if got < 1_000_000 {
            let _ = std::fs::remove_file(&new);
            bail!("the download looks wrong ({got} bytes); nothing was changed");
        }
        with(|s| s.state = "installing".into());
        if let Err(e) = try_out(&new, &version, &mgr.cfg_path).await {
            let _ = std::fs::remove_file(&new);
            return Err(e);
        }
        let (n2, e2) = (new.clone(), exe.clone());
        let old = tokio::task::spawn_blocking(move || swap_in(&n2, &e2)).await??;
        let old = old.file_name().unwrap_or_default().into();
        Last { from: own_version().into(), to: version.clone(), old, at: Local::now(), starts: 0, good: false, back: false }.save(&mgr.data_dir);
        anyhow::Ok(())
    }
    .await;
    match res {
        Ok(()) => {
            info!("installed GAZE {version} — restarting");
            with(|s| s.state = "restarting".into());
            // Let the web page see "restarting" before going away.
            tokio::time::sleep(Duration::from_secs(1)).await;
            match RESTART.get() {
                Some(r) => r(),
                None => warn!("updated; restart GAZE to use the new version"),
            }
            Ok(())
        }
        Err(e) => {
            // (Cancelled in Tasks: nothing went wrong.)
            let cancelled = crate::jobs::was_cancelled(&e);
            with(|s| {
                s.state = "idle".into();
                s.error = (!cancelled).then(|| format!("{e:#}"));
            });
            Err(e)
        }
    }
}

/// Background: check for a new version once a day (soon after starting,
/// then every 24 hours; an hour later if a check failed). "Check for
/// updates" asks straight away. With automatic updates on, a version found
/// is installed as soon as no alert is going on.
pub async fn run(mgr: Arc<crate::manager::Manager>) {
    const DAY: Duration = Duration::from_secs(24 * 3600);
    clean_old(&mgr.data_dir);
    // A version that didn't work here isn't installed by itself again.
    let failed = Last::read(&mgr.data_dir).filter(|l| l.back);
    let began = tokio::time::Instant::now();
    let (mut works, mut cleaned) = (false, began);
    tokio::time::sleep(Duration::from_secs(20)).await;
    let mut announced: Option<String> = None;
    let mut next_check = tokio::time::Instant::now();
    loop {
        if tokio::time::Instant::now() >= next_check {
            next_check = tokio::time::Instant::now()
                + match check(&repo(&mgr.config().update)).await {
                    Ok(s) => {
                        if let Some(l) = failed.as_ref().filter(|l| s.latest.as_ref() == Some(&l.to)) {
                            with(|s| s.error = Some(format!("GAZE {} didn't keep running on this computer, so GAZE {} was put back", l.to, l.from)));
                        }
                        if s.available && announced != s.latest {
                            info!("update available: GAZE {}", s.latest.clone().unwrap_or_default());
                            announced = s.latest;
                        }
                        DAY
                    }
                    Err(e) => {
                        tracing::debug!("update check: {e:#}");
                        Duration::from_secs(3600)
                    }
                };
        }
        let st = status();
        let busy = mgr.cameras().iter().any(|c| c.detector().is_some_and(|d| d.status().event_active));
        if st.available
            && mgr.config().update.auto
            && !busy
            && st.state == "idle"
            && failed.as_ref().is_none_or(|l| st.latest.as_ref() != Some(&l.to))
            && let Err(e) = install(&mgr).await
        {
            warn!("automatic update failed: {e:#}");
        }
        if !works && began.elapsed() > Duration::from_secs(600) {
            works = true;
            Running(mgr.data_dir.clone()).ended_well();
        }
        if cleaned.elapsed() > DAY {
            cleaned = tokio::time::Instant::now();
            clean_old(&mgr.data_dir);
        }
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_version_that_keeps_ending_badly_goes_back() {
        let new = || Last { from: "1.0.1".into(), to: "1.0.2".into(), old: "x".into(), at: Local::now(), starts: 0, good: false, back: false };
        let mut l = new();
        assert_eq!((0..4).map(|_| l.starts("1.0.2")).collect::<Vec<_>>(), [false, false, false, true]);
        // Another version runs (the old one, or one installed since): nothing to count.
        let mut l = new();
        assert!((0..9).all(|_| !l.starts("1.0.3") && l.starts == 0));
        // It ran well: whatever happens later isn't the update.
        let mut l = Last { good: true, ..new() };
        assert!((0..9).all(|_| !l.starts("1.0.2")));
        // Put back already.
        let mut l = Last { back: true, ..new() };
        assert!((0..9).all(|_| !l.starts("1.0.2")));
    }

    #[test]
    fn the_program_before_stays_until_the_new_one_has_worked_for_a_day() {
        let long_ago = Local::now() - crate::clock::Duration::days(9);
        let l = |at, good, back| Last { from: "1.0.1".into(), to: VERSION.into(), old: "GAZE.old.exe".into(), at, starts: 1, good, back };
        let old = Path::new("C:/Program Files/GAZE/GAZE.old.exe");
        assert!(l(Local::now(), true, false).keeps(old) && l(long_ago, false, false).keeps(old));
        assert!(l(Local::now(), true, false).keeps(Path::new("c:/PROGRA~1/gaze/gaze.old.exe")), "the same folder, written otherwise");
        assert!(!l(long_ago, true, false).keeps(old), "it has worked for days");
        assert!(!l(Local::now(), false, true).keeps(old), "it was put back: what is there now is the one that failed");
        assert!(!l(Local::now(), true, false).keeps(Path::new("GAZE.old2.exe")), "from an update before");
        assert!(!Last { to: "0.0.1".into(), ..l(Local::now(), false, false) }.keeps(old), "another version is running");
    }

    #[test]
    fn programs_change_places_and_back() {
        let d = std::env::temp_dir().join(format!("gaze-swap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let (exe, new) = (d.join("GAZE.exe"), d.join("GAZE.new.exe"));
        std::fs::write(&exe, "one").unwrap();
        std::fs::write(&new, "two").unwrap();
        let old = swap_in(&new, &exe).unwrap();
        assert_eq!((std::fs::read(&exe).unwrap(), std::fs::read(&old).unwrap()), (b"two".to_vec(), b"one".to_vec()));
        // Back: the one that failed is left for `clean_old`. (The same folder written otherwise is the same folder.)
        std::fs::create_dir_all(d.join("nvr-data")).unwrap();
        let failed = swap_in(&d.join("nvr-data/..").join(old.file_name().unwrap()), &exe).unwrap();
        assert_eq!((std::fs::read(&exe).unwrap(), std::fs::read(&failed).unwrap()), (b"one".to_vec(), b"two".to_vec()));
        assert_eq!(left_over_programs(&exe), [failed]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn finds_left_over_copies() {
        let d = std::env::temp_dir().join(format!("gaze-left-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        for f in ["GAZE.exe", "GAZE.old2.exe", "GAZE.new.exe", "notes.old.exe", "GAZE.oldx.exe", "nvr.toml"] {
            std::fs::write(d.join(f), b"x").unwrap();
        }
        let mut got: Vec<String> = left_over_programs(&d.join("GAZE.exe")).iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        got.sort();
        assert_eq!(got, ["GAZE.new.exe", "GAZE.old2.exe"]);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Against the real GitHub: GAZE_TEST_GITHUB=impulsenz/Gaze cargo test finds_latest
    #[tokio::test]
    async fn finds_latest_release_without_the_api() {
        let Ok(repo) = std::env::var("GAZE_TEST_GITHUB") else {
            return;
        };
        let _ = rustls::crypto::ring::default_provider().install_default();
        let s = check(&repo).await.unwrap();
        assert!(s.latest.is_some(), "{s:?}");
        println!("latest: {:?} available: {} url: {}", s.latest, s.available, s.url);
    }

    #[test]
    fn lists_releases_with_the_program_for_this_computer() {
        let list: Vec<Value> = serde_json::from_str(
            r#"[
            {"tag_name":"v1.0.2","published_at":"2026-12-01T10:00:00Z","assets":[{"name":"GAZE.exe"},{"name":"GAZE.exe.sha256"}]},
            {"tag_name":"v1.0.10","published_at":"2026-12-09T10:00:00Z","body":"* New","assets":[{"name":"GAZE.exe"},{"name":"GAZE.exe.sha256"}]},
            {"tag_name":"v1.0.3","assets":[{"name":"GAZE.exe"}]},
            {"tag_name":"v2.0.0","draft":true,"assets":[]},
            {"tag_name":"v1.1.0-beta","prerelease":true,"assets":[]},
            {"tag_name":"v1.0.4/../x","assets":[]}
        ]"#,
        )
        .unwrap();
        let r = release_list(&list, &["GAZE.exe"]);
        let v: Vec<(&str, bool)> = r.iter().map(|r| (r.version.as_str(), r.ready)).collect();
        assert_eq!(v, [("1.0.10", true), ("1.0.3", false), ("1.0.2", true)], "newest first; drafts, test releases and odd tags left out; no checksum, not ready");
        assert_eq!(r[0].published.as_deref(), Some("2026-12-09T10:00:00Z"));
        assert_eq!((r[0].notes.as_str(), r[1].notes.as_str()), ("* New", ""));
        assert!(release_list(&list, &[]).iter().all(|r| !r.ready), "nothing ready-made for this computer");
        assert!(!tag_ok("v1.0.4/../x") && !tag_ok("latest") && tag_ok("v1.0.32"));
    }

    #[test]
    fn follows_a_renamed_repository() {
        assert_eq!(moved_repo("https://github.com/impulsenz/Gaze/releases/latest").as_deref(), Some("impulsenz/Gaze"));
        assert_eq!(moved_repo("/impulsenz/Gaze/releases/latest?x=1").as_deref(), Some("impulsenz/Gaze"));
        assert_eq!(moved_repo("https://github.com/impulsenz/Gaze/releases/tag/v1.0.1"), None);
        assert_eq!(moved_repo("https://github.com/impulsenz/Gaze/releases"), None);
        assert_eq!(moved_repo("https://github.com/../releases/latest"), None);
    }

    #[test]
    fn versions() {
        assert_eq!(parse_version("v0.5.0"), Some((0, 5, 0)));
        assert_eq!(parse_version("1.2"), Some((1, 2, 0)));
        assert_eq!(parse_version("v1.10.3-beta"), Some((1, 10, 3)));
        assert!(parse_version("v0.10.0") > parse_version("0.9.9"));
        assert_eq!(parse_version("latest"), None);
        let exe = Path::new("C:/GAZE/nvr.exe");
        assert_eq!(sibling(exe, ".old"), Path::new("C:/GAZE/nvr.old.exe"));
        assert_eq!(sibling(Path::new("/opt/gaze/nvr"), ".new"), Path::new("/opt/gaze/nvr.new"));
        let r = |s: &str| repo(&crate::config::UpdateConfig { auto: true, repo: s.into() });
        assert_eq!(r("me/NVR"), "me/NVR");
        assert_eq!(r("https://github.com/me/my-gaze/"), "me/my-gaze");
        assert_eq!(r(""), DEFAULT_REPO);
        assert_eq!(r("me/NVR/../../x"), DEFAULT_REPO, "no paths");
        assert_eq!(r("me/N V R"), DEFAULT_REPO);
    }
}
