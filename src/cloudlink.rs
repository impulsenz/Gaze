//! Backup straight to Google Drive or OneDrive, no rclone and no sync app.
//!
//! **Connecting** (Settings → Backup → "Connect Google Drive / OneDrive")
//! uses the sign-in-with-a-code flow (OAuth device flow): GAZE asks the
//! service for a short code, the page shows it with the address to enter it
//! at (google.com/device, microsoft.com/devicelogin), on any phone or
//! computer. Once the person signs in and allows it, GAZE gets a refresh
//! token, kept sealed in the settings (`cloud.token`, sealed by its name as
//! every "token"). Nobody types a password into GAZE.
//!
//! **What GAZE can see**: Google — only the files GAZE made itself
//! (`drive.file`), in a "GAZE" folder; OneDrive — only its own app folder
//! (Apps/GAZE, `Files.ReadWrite.AppFolder`).
//!
//! **Uploading** goes in pieces (resumable upload sessions): after a dropped
//! connection it goes on from what the service has, so large recordings get
//! there over a weak connection too. A file counts as copied only once the
//! service reports it complete with the same size (and, on Google Drive, the
//! same MD5). A file of the same name is replaced, never doubled.
//!
//! The app IDs (registered once by whoever ships GAZE: Google Cloud console,
//! Microsoft Entra) come from the settings (`cloud.google_app_id`…) or the
//! built-in defaults below. Recording never depends on any of this.

use crate::config::CloudConfig;
use crate::manager::Manager;
use crate::sync::MutexExt;
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tracing::{debug, warn};

/// Built-in app IDs (empty until registered; the settings can give them).
const GOOGLE_APP_ID: &str = "";
const GOOGLE_APP_SECRET: &str = "";
const ONEDRIVE_APP_ID: &str = "";

const GOOGLE_DEVICE: &str = "oauth2.googleapis.com/device/code";
const GOOGLE_TOKEN: &str = "oauth2.googleapis.com/token";
const GOOGLE_SCOPE: &str = "openid email https://www.googleapis.com/auth/drive.file";
const GOOGLE_DRIVE: &str = "www.googleapis.com/drive/v3";
const GOOGLE_UPLOAD: &str = "www.googleapis.com/upload/drive/v3/files";
const MS_DEVICE: &str = "login.microsoftonline.com/common/oauth2/v2.0/devicecode";
const MS_TOKEN: &str = "login.microsoftonline.com/common/oauth2/v2.0/token";
const MS_SCOPE: &str = "Files.ReadWrite.AppFolder User.Read offline_access";
const GRAPH: &str = "graph.microsoft.com/v1.0";
/// The folder in Google Drive (OneDrive: the app folder itself).
pub const TOP: &str = "GAZE";
/// Upload pieces: a multiple of 320 KiB (OneDrive) and of 256 KiB (Google).
const PIECE: u64 = 32 * 320 * 1024;
/// How often one file's upload may break off without getting any further (that is about a minute without the Internet).
const BREAKS: u32 = 6;

/// One of the services' addresses. The page test of the backup (`tools/e2e/backup.js`) has stand-ins for them; a program
/// built for a release only knows the real ones.
fn at(address: &str) -> String {
    #[cfg(debug_assertions)]
    if let Ok(stand_in) = std::env::var("GAZE_TEST_CLOUD") {
        return format!("{stand_in}/{address}");
    }
    format!("https://{address}")
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Service {
    Google,
    OneDrive,
}

impl Service {
    pub fn of(name: &str) -> Option<Service> {
        match name {
            "google" => Some(Service::Google),
            "onedrive" => Some(Service::OneDrive),
            _ => None,
        }
    }
    pub fn key(self) -> &'static str {
        match self {
            Service::Google => "google",
            Service::OneDrive => "onedrive",
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Service::Google => "Google Drive",
            Service::OneDrive => "OneDrive",
        }
    }
}

fn app_id(cfg: &CloudConfig, s: Service) -> String {
    let (set, built_in) = match s {
        Service::Google => (&cfg.google_app_id, GOOGLE_APP_ID),
        Service::OneDrive => (&cfg.onedrive_app_id, ONEDRIVE_APP_ID),
    };
    if set.trim().is_empty() { built_in.to_string() } else { set.trim().to_string() }
}

fn app_secret(cfg: &CloudConfig) -> String {
    if cfg.google_app_secret.trim().is_empty() { GOOGLE_APP_SECRET.to_string() } else { cfg.google_app_secret.trim().to_string() }
}

/// Can this service be connected (an app ID is known)?
pub fn ready(cfg: &CloudConfig, s: Service) -> bool {
    !app_id(cfg, s).is_empty() && (s != Service::Google || !app_secret(cfg).is_empty())
}

/// One for all requests: a connection is used again for the next file.
fn client() -> Result<reqwest::Client> {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    if let Some(c) = CLIENT.get() {
        return Ok(c.clone());
    }
    let c = reqwest::Client::builder().connect_timeout(Duration::from_secs(20)).timeout(Duration::from_secs(300)).pool_idle_timeout(Duration::from_secs(30)).build()?;
    Ok(CLIENT.get_or_init(|| c).clone())
}

/// A request the service refused: the number and the short word it gave for it, and what it said.
#[derive(Debug)]
struct Refused {
    code: u16,
    word: String,
    said: String,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.said)
    }
}
impl std::error::Error for Refused {}

impl Refused {
    fn new(code: reqwest::StatusCode, body: &Value) -> Refused {
        let e = &body["error"];
        // (A sign-in: `error` is the word itself. Google: errors[].reason; Microsoft: error.innerError.code or error.code.)
        let word = [e, &e["errors"][0]["reason"], &e["innerError"]["code"], &e["code"]].into_iter().find_map(Value::as_str).unwrap_or("").to_string();
        let said = body["error_description"].as_str().or(e["message"].as_str()).or(e.as_str()).map(str::to_string).unwrap_or_else(|| code.to_string());
        Refused { code: code.as_u16(), word, said }
    }

    /// There is no room left for the file.
    fn full(&self) -> bool {
        self.code == 507 || matches!(self.word.as_str(), "storageQuotaExceeded" | "quotaLimitReached" | "teamDriveFileLimitExceeded")
    }

    /// The service has trouble of its own, or wants to be asked less often: it may take the next try.
    fn for_now(&self) -> bool {
        self.code == 408 || self.code == 429 || self.code >= 500 && !self.full() || matches!(self.word.as_str(), "rateLimitExceeded" | "userRateLimitExceeded")
    }
}

/// The service's own words for a failed request.
async fn failed(r: reqwest::Response, what: &str) -> anyhow::Error {
    let code = r.status();
    let mut e = Refused::new(code, &r.json().await.unwrap_or(Value::Null));
    if e.full() {
        return crate::cloud::Full(e.said).into();
    }
    // Google: signed in, but the Drive permission wasn't given (its box left unticked).
    if e.said.to_ascii_lowercase().contains("insufficient authentication scopes") {
        e.said = NO_DRIVE.into();
    }
    anyhow::Error::new(e).context(what.to_string())
}

/// What to do when Google gave a sign-in without the Drive permission.
const NO_DRIVE: &str = "Google didn't give GAZE permission to use Google Drive. Press Disconnect, then Connect again, and on Google's page tick the box \
    \u{201c}See, edit, create, and delete only the specific Google Drive files you use with this app\u{201d} (or press Select all) before Continue";

/// A Google sign-in that includes the Drive permission (Google lets people untick it).
fn has_drive(scope: &str) -> bool {
    scope.split_whitespace().any(|s| s == "https://www.googleapis.com/auth/drive.file")
}

// ---------- connecting ----------

/// A sign-in in progress (one at a time), for the page to show.
#[derive(Clone, serde::Serialize, Default)]
pub struct Pending {
    pub service: String,
    /// "waiting", "connected" or "failed".
    pub state: String,
    pub code: String,
    pub url: String,
    pub message: String,
    pub expires: Option<crate::clock::DateTime<crate::clock::Local>>,
}

static PENDING: Mutex<Option<Pending>> = Mutex::new(None);
/// Bumped by each new sign-in: an older one still polling stops.
static ROUND: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn pending() -> Option<Pending> {
    PENDING.locked().clone()
}

/// Start signing in: ask for a code, then wait (in the background) for the
/// person to enter it. Returns the code and where to enter it.
pub async fn connect(mgr: std::sync::Arc<Manager>, s: Service, cfg: &CloudConfig) -> Result<Pending> {
    if !ready(cfg, s) {
        bail!("{} isn't set up in this copy of GAZE yet: its app ID is missing (Settings → Backup → App IDs)", s.name());
    }
    let id = app_id(cfg, s);
    let c = client()?;
    let r = match s {
        Service::Google => c.post(at(GOOGLE_DEVICE)).form(&[("client_id", id.as_str()), ("scope", GOOGLE_SCOPE)]).send().await?,
        Service::OneDrive => c.post(at(MS_DEVICE)).form(&[("client_id", id.as_str()), ("scope", MS_SCOPE)]).send().await?,
    };
    if !r.status().is_success() {
        return Err(failed(r, "could not start signing in").await);
    }
    let v: Value = r.json().await?;
    let device = v["device_code"].as_str().context("no code from the service")?.to_string();
    let code = v["user_code"].as_str().context("no code from the service")?.to_string();
    let url = v["verification_url"].as_str().or(v["verification_uri"].as_str()).unwrap_or("").to_string();
    let every = v["interval"].as_u64().unwrap_or(5).max(2);
    let lasts = v["expires_in"].as_u64().unwrap_or(900);
    let p = Pending {
        service: s.key().into(),
        state: "waiting".into(),
        code,
        url,
        message: String::new(),
        expires: Some(crate::clock::Local::now() + crate::clock::Duration::seconds(lasts as i64)),
    };
    *PENDING.locked() = Some(p.clone());
    let round = ROUND.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
    let secret = app_secret(cfg);
    tokio::spawn(async move {
        let end = Instant::now() + Duration::from_secs(lasts);
        let mut every = every;
        let set = |state: &str, message: String| {
            if let Some(p) = PENDING.locked().as_mut() {
                p.state = state.into();
                p.message = message;
            }
        };
        while Instant::now() < end {
            tokio::time::sleep(Duration::from_secs(every)).await;
            if ROUND.load(std::sync::atomic::Ordering::SeqCst) != round {
                return;
            }
            let grant = "urn:ietf:params:oauth:grant-type:device_code";
            let r = match s {
                Service::Google => {
                    c.post(at(GOOGLE_TOKEN))
                        .form(&[("client_id", id.as_str()), ("client_secret", secret.as_str()), ("device_code", device.as_str()), ("grant_type", grant)])
                        .send()
                        .await
                }
                Service::OneDrive => c.post(at(MS_TOKEN)).form(&[("client_id", id.as_str()), ("device_code", device.as_str()), ("grant_type", grant)]).send().await,
            };
            let r = match r {
                Ok(r) => r,
                Err(e) => {
                    debug!("{} sign-in: {:#}", s.name(), anyhow::Error::from(e));
                    continue;
                }
            };
            let v: Value = r.json().await.unwrap_or(Value::Null);
            match v["error"].as_str() {
                Some("authorization_pending") => continue,
                Some("slow_down") => {
                    every += 5;
                    continue;
                }
                Some(e) => {
                    let msg = match e {
                        "access_denied" => "sign-in was declined".to_string(),
                        "expired_token" => "the code ran out: press Connect again".to_string(),
                        _ => v["error_description"].as_str().unwrap_or(e).to_string(),
                    };
                    set("failed", msg);
                    return;
                }
                None => {}
            }
            if s == Service::Google
                && let Some(scope) = v["scope"].as_str()
                && !has_drive(scope)
            {
                warn!("cloud backup: Google sign-in without the Drive permission (granted: {scope})");
                set("failed", NO_DRIVE.into());
                return;
            }
            let (Some(refresh), Some(access)) = (v["refresh_token"].as_str(), v["access_token"].as_str()) else {
                set("failed", "the service gave no sign-in to keep".into());
                return;
            };
            let account = match s {
                Service::Google => v["id_token"].as_str().and_then(jwt_email).unwrap_or_default(),
                Service::OneDrive => ms_account(&c, access).await.unwrap_or_default(),
            };
            let expires = Instant::now() + Duration::from_secs(v["expires_in"].as_u64().unwrap_or(3000).saturating_sub(120));
            TOKENS.locked().insert(s.key().into(), (access.to_string(), expires));
            let refresh = refresh.to_string();
            let acc = account.clone();
            let saved = mgr
                .edit_cloud(move |c| {
                    c.service = s.key().into();
                    c.token = refresh;
                    c.account = acc;
                })
                .await;
            match saved {
                Ok(()) => {
                    tracing::info!("cloud backup: connected to {} as {account}", s.name());
                    set("connected", if account.is_empty() { format!("Connected to {}", s.name()) } else { format!("Connected to {} as {account}", s.name()) });
                }
                Err(e) => set("failed", format!("signed in, but the settings couldn't be saved: {e:#}")),
            }
            return;
        }
        set("failed", "the code ran out: press Connect again".into());
    });
    Ok(p)
}

/// The email in a Google sign-in (its ID token's middle part).
fn jwt_email(t: &str) -> Option<String> {
    use base64::Engine;
    let part = t.split('.').nth(1)?;
    let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(part.trim_end_matches('=')).ok()?;
    serde_json::from_slice::<Value>(&raw).ok()?["email"].as_str().map(str::to_string)
}

async fn ms_account(c: &reqwest::Client, access: &str) -> Option<String> {
    let v: Value = c.get(at(&format!("{GRAPH}/me"))).bearer_auth(access).send().await.ok()?.json().await.ok()?;
    v["mail"].as_str().or(v["userPrincipalName"].as_str()).map(str::to_string)
}

/// Forget the sign-in (Disconnect).
pub fn forget() {
    TOKENS.locked().clear();
    FOLDERS.locked().clear();
    *PENDING.locked() = None;
}

// ---------- access ----------

/// Access tokens (about an hour each), by service.
static TOKENS: LazyLock<Mutex<HashMap<String, (String, Instant)>>> = LazyLock::new(Default::default);

/// A fresh access token from the saved sign-in. OneDrive may hand out a new
/// sign-in to keep with it: saved when it does.
async fn access(mgr: &Manager, cfg: &CloudConfig, s: Service) -> Result<String> {
    if let Some((t, until)) = TOKENS.locked().get(s.key())
        && Instant::now() < *until
    {
        return Ok(t.clone());
    }
    if cfg.token.is_empty() {
        bail!("not connected to {}: press Connect in Settings → Backup", s.name());
    }
    let id = app_id(cfg, s);
    let c = client()?;
    let r = match s {
        Service::Google => {
            let secret = app_secret(cfg);
            c.post(at(GOOGLE_TOKEN))
                .form(&[("client_id", id.as_str()), ("client_secret", secret.as_str()), ("refresh_token", cfg.token.as_str()), ("grant_type", "refresh_token")])
                .send()
                .await?
        }
        Service::OneDrive => {
            c.post(at(MS_TOKEN)).form(&[("client_id", id.as_str()), ("refresh_token", cfg.token.as_str()), ("grant_type", "refresh_token"), ("scope", MS_SCOPE)]).send().await?
        }
    };
    if !r.status().is_success() {
        let code = r.status();
        let e = Refused::new(code, &r.json().await.unwrap_or(Value::Null));
        if e.word == "invalid_grant" {
            // (A Google app that still says "Testing": every sign-in ends after 7 days.)
            let weekly = if s == Service::Google { ". If this happens every week: in Google Cloud, under Audience, press Publish app" } else { "" };
            bail!("{} no longer accepts GAZE's sign-in ({}). In Settings \u{2192} Backup press Disconnect, then Connect again{weekly}", s.name(), e.said);
        }
        bail!("{} sign-in: {e}", s.name());
    }
    let v: Value = r.json().await?;
    let t = v["access_token"].as_str().context("no access from the service")?.to_string();
    let until = Instant::now() + Duration::from_secs(v["expires_in"].as_u64().unwrap_or(3000).saturating_sub(120));
    TOKENS.locked().insert(s.key().into(), (t.clone(), until));
    if let Some(new) = v["refresh_token"].as_str().filter(|n| *n != cfg.token) {
        let new = new.to_string();
        if let Err(e) = mgr.edit_cloud(move |c| c.token = new).await {
            warn!("{}: its new sign-in couldn't be saved ({e:#}): it may have to be connected again after a restart", s.name());
        }
    }
    Ok(t)
}

// ---------- a file in pieces ----------

/// What an upload session says: it has the first so many bytes, or the whole file (then: the file's details).
enum Has {
    Part(u64),
    All(Value),
}

/// `n` bytes of a file from `from` on, read while they are sent: each step counts for the progress shown and for the
/// network graph.
async fn part_of(src: &Path, from: u64, n: u64, size: u64) -> Result<reqwest::Body> {
    use futures_util::TryStreamExt;
    use tokio::io::{AsyncReadExt, AsyncSeekExt};
    let mut f = tokio::fs::File::open(src).await?;
    f.seek(std::io::SeekFrom::Start(from)).await?;
    let mut sent = crate::cloud::Meter::of(from, size, true);
    Ok(reqwest::Body::wrap_stream(tokio_util::io::ReaderStream::with_capacity(f.take(n), 64 << 10).and_then(move |b| {
        let at = sent.more(b.len());
        async move {
            if let Some(t) = at {
                tokio::time::sleep_until(t.into()).await;
            }
            Ok(b)
        }
    })))
}

/// The answer of an upload session, to a piece or to the question what it has.
async fn session_says(r: reqwest::Response, s: Service) -> Result<Has> {
    match r.status().as_u16() {
        200 | 201 if s == Service::Google => Ok(Has::All(r.json().await?)),
        // Google: "Range: bytes=0-1023", none when it has nothing yet.
        308 => Ok(Has::Part(r.headers().get("range").and_then(|v| v.to_str().ok()?.rsplit('-').next()?.parse::<u64>().ok()).map_or(0, |last| last + 1))),
        // OneDrive: {"nextExpectedRanges": ["1024-…"]}, or the finished file.
        200..=202 => {
            let v: Value = r.json().await?;
            Ok(match v["nextExpectedRanges"].as_array() {
                Some(next) => Has::Part(next.first().and_then(|n| n.as_str()?.split('-').next()?.parse().ok()).context("OneDrive didn't say what it has")?),
                None => Has::All(v),
            })
        }
        _ => Err(failed(r, &format!("{}: uploading", s.name())).await),
    }
}

/// Send a file to its upload session, piece by piece. After a break it goes on from what the service has, with smaller
/// pieces; it is given up when it got no further in `BREAKS` tries. Returns the file's details there.
async fn in_pieces(c: &reqwest::Client, s: Service, session: &str, src: &Path, size: u64) -> Result<Value> {
    let (mut at, mut breaks) = (0u64, 0u32);
    loop {
        let n = (size - at).min(PIECE >> breaks.min(3).max(if crate::cloud::slow() { 2 } else { 0 }));
        let send = async {
            // (The session's address carries its own permission: no sign-in header.)
            let put = c.put(session).header("Content-Length", n).header("Content-Range", format!("bytes {at}-{}/{size}", at + n - 1));
            session_says(put.body(part_of(src, at, n, size).await?).send().await?, s).await
        };
        let mut said = send.await;
        // Broken off: what has it got? (Asked until it answers; each try counts.)
        while let Err(e) = said {
            breaks += 1;
            if breaks >= BREAKS || e.downcast_ref::<Refused>().is_some_and(|r| !r.for_now() && r.code != 416) || e.is::<crate::cloud::Full>() || e.is::<std::io::Error>() {
                return Err(e);
            }
            debug!("{}: the upload of {} broke off at {at} of {size} bytes ({e:#}); asking what is there", s.name(), src.display());
            tokio::time::sleep(Duration::from_secs((1 << breaks).min(30))).await;
            let ask = match s {
                Service::Google => c.put(session).header("Content-Length", 0).header("Content-Range", format!("bytes */{size}")),
                Service::OneDrive => c.get(session),
            };
            said = match ask.send().await {
                Ok(r) => session_says(r, s).await,
                Err(e) => Err(e.into()),
            };
        }
        match said? {
            Has::All(v) => return Ok(v),
            Has::Part(has) => {
                anyhow::ensure!(has < size, "{} has all of the file but doesn't finish it", s.name());
                if has > at {
                    breaks = 0;
                } else {
                    breaks += 1;
                    anyhow::ensure!(breaks < BREAKS, "{} takes no more of the file ({at} of {size} bytes)", s.name());
                }
                at = has;
            }
        }
    }
}

// ---------- Google Drive ----------

/// Folder IDs by path ("GAZE/front/2026-12-27"), found or made. Asked for again after a while: somebody may have deleted a
/// folder in Google Drive (and one in its bin still takes files).
static FOLDERS: LazyLock<Mutex<HashMap<String, (String, Instant)>>> = LazyLock::new(Default::default);
const FOLDER_FOR: Duration = Duration::from_secs(600);

fn q_name(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\'', "\\'")
}

/// Find a file or folder by name in a folder (Google can hold several of one
/// name: the first).
async fn g_find(c: &reqwest::Client, tok: &str, parent: Option<&str>, name: &str, folder: bool) -> Result<Option<Value>> {
    let mut q = format!("name = '{}' and trashed = false", q_name(name));
    if let Some(p) = parent {
        q += &format!(" and '{}' in parents", q_name(p));
    }
    q += if folder { " and mimeType = 'application/vnd.google-apps.folder'" } else { " and mimeType != 'application/vnd.google-apps.folder'" };
    let r = c.get(at(&format!("{GOOGLE_DRIVE}/files"))).bearer_auth(tok).query(&[("q", q.as_str()), ("fields", "files(id,size,md5Checksum)"), ("spaces", "drive")]).send().await?;
    if !r.status().is_success() {
        return Err(failed(r, "Google Drive").await);
    }
    let v: Value = r.json().await?;
    Ok(v["files"].as_array().and_then(|a| a.first()).cloned())
}

/// The folder's ID. One that isn't there is made, or with `make` false: None.
async fn g_folder(c: &reqwest::Client, tok: &str, path: &[&str], make: bool) -> Result<Option<String>> {
    // One at a time: two uploads that both miss a folder would make it twice.
    static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one = ONE.lock().await;
    let mut parent: Option<String> = None;
    let mut so_far = String::new();
    for part in path {
        so_far = if so_far.is_empty() { part.to_string() } else { format!("{so_far}/{part}") };
        if let Some((id, when)) = FOLDERS.locked().get(&so_far)
            && when.elapsed() < FOLDER_FOR
        {
            parent = Some(id.clone());
            continue;
        }
        let id = match g_find(c, tok, parent.as_deref(), part, true).await? {
            Some(f) => f["id"].as_str().unwrap_or_default().to_string(),
            None if !make => return Ok(None),
            None => {
                let mut meta = json!({"name": part, "mimeType": "application/vnd.google-apps.folder"});
                if let Some(p) = &parent {
                    meta["parents"] = json!([p]);
                }
                let r = c.post(at(&format!("{GOOGLE_DRIVE}/files"))).bearer_auth(tok).query(&[("fields", "id")]).json(&meta).send().await?;
                if !r.status().is_success() {
                    return Err(failed(r, "Google Drive: making a folder").await);
                }
                r.json::<Value>().await?["id"].as_str().unwrap_or_default().to_string()
            }
        };
        anyhow::ensure!(!id.is_empty(), "Google Drive gave no folder ID");
        // (Another folder than before, or a new one: what was known inside the old one isn't there.)
        let mut known = FOLDERS.locked();
        if known.insert(so_far.clone(), (id.clone(), Instant::now())).is_none_or(|(old, _)| old != id) {
            let inside = format!("{so_far}/");
            known.retain(|k, _| !k.starts_with(&inside));
        }
        parent = Some(id);
    }
    parent.context("no folder").map(Some)
}

fn kind_of(name: &str) -> &'static str {
    if name.ends_with(".jpg") {
        "image/jpeg"
    } else if name.ends_with(".mp4") {
        "video/mp4"
    } else {
        "application/octet-stream"
    }
}

fn md5_file(p: &Path) -> Result<String> {
    use md5::Digest;
    use std::io::Read;
    let mut f = std::fs::File::open(p)?;
    let mut h = md5::Md5::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

async fn g_upload(c: &reqwest::Client, tok: &str, src: &Path, size: u64, dest: &str) -> Result<String> {
    let parts: Vec<&str> = dest.split('/').filter(|p| !p.is_empty()).collect();
    let (name, dirs) = parts.split_last().context("no file name")?;
    let folder = g_folder(c, tok, dirs, true).await?.context("no folder")?;
    let src2 = src.to_path_buf();
    let md5 = tokio::task::spawn_blocking(move || md5_file(&src2)).await??;
    let whole = |v: &Value| v["size"].as_str() == Some(&size.to_string()) && v["md5Checksum"].as_str() == Some(&md5);
    let there = g_find(c, tok, Some(&folder), name, false).await?;
    let id = there.as_ref().and_then(|f| f["id"].as_str());
    // Already there whole (a retry after the answer was lost): done.
    if let (Some(f), Some(id)) = (&there, id)
        && whole(f)
    {
        return Ok(id.to_string());
    }
    // Another content under this name (an alert's picture that got better since) is replaced.
    let start = match id {
        Some(id) => c.patch(at(&format!("{GOOGLE_UPLOAD}/{id}"))).json(&json!({})),
        None => c.post(at(GOOGLE_UPLOAD)).json(&json!({"name": name, "parents": [folder]})),
    };
    let r = start
        .bearer_auth(tok)
        .query(&[("uploadType", "resumable"), ("fields", "id,size,md5Checksum")])
        .header("X-Upload-Content-Type", kind_of(name))
        .header("X-Upload-Content-Length", size)
        .send()
        .await?;
    if !r.status().is_success() {
        return Err(failed(r, "Google Drive: starting the upload").await);
    }
    let session = r.headers().get("location").and_then(|l| l.to_str().ok()).context("Google Drive gave no upload address")?.to_string();
    let v = in_pieces(c, Service::Google, &session, src, size).await?;
    anyhow::ensure!(whole(&v), "the copy on Google Drive doesn't match (it has {} bytes of {size})", v["size"].as_str().unwrap_or("?"));
    Ok(v["id"].as_str().context("Google Drive gave no file ID")?.to_string())
}

// ---------- OneDrive ----------

fn enc_path(p: &str) -> String {
    p.split('/')
        .filter(|s| !s.is_empty())
        .map(|seg| {
            seg.bytes()
                .map(|b| if b.is_ascii_alphanumeric() || b"-_.~ ".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
                .collect::<String>()
                .replace(' ', "%20")
        })
        .collect::<Vec<_>>()
        .join("/")
}

async fn od_upload(c: &reqwest::Client, tok: &str, src: &Path, size: u64, dest: &str) -> Result<String> {
    let r = c
        .post(at(&format!("{GRAPH}/me/drive/special/approot:/{}:/createUploadSession", enc_path(dest))))
        .bearer_auth(tok)
        .json(&json!({"item": {"@microsoft.graph.conflictBehavior": "replace"}}))
        .send()
        .await?;
    if !r.status().is_success() {
        return Err(failed(r, "OneDrive: starting the upload").await);
    }
    let session = r.json::<Value>().await?["uploadUrl"].as_str().context("OneDrive gave no upload address")?.to_string();
    let v = in_pieces(c, Service::OneDrive, &session, src, size).await?;
    anyhow::ensure!(v["size"].as_u64() == Some(size), "OneDrive has {} bytes of {size}", v["size"].as_u64().unwrap_or(0));
    Ok(v["id"].as_str().context("OneDrive gave no file ID")?.to_string())
}

// ---------- what cloud.rs calls ----------

/// Something GAZE goes by is out of date: a sign-in that ended before its time (then it is renewed), or a folder that was
/// deleted on the service's own page (then it is made again). The same once more may work.
fn out_of_date(e: &anyhow::Error, s: Service) -> bool {
    match e.downcast_ref::<Refused>().map(|r| r.code) {
        Some(401) => TOKENS.locked().remove(s.key()).is_some(),
        Some(404 | 410) => {
            FOLDERS.locked().clear();
            true
        }
        _ => false,
    }
}

/// `src` to `dest` ("front/2026-12-27/ev-1.mp4") in GAZE's folder there, as it is. Returns the file's ID.
async fn put(mgr: &Manager, cfg: &CloudConfig, s: Service, src: &Path, dest: &str) -> Result<String> {
    put_there(mgr, cfg, s, src, dest).await.map_err(|e| unreached(e, s))
}

/// A request that got no answer, in words for the page (without the long address).
fn unreached(e: anyhow::Error, s: Service) -> anyhow::Error {
    match e.downcast::<reqwest::Error>() {
        Ok(e) => {
            let e = anyhow::Error::from(e.without_url());
            let why = e.chain().last().map(|c| c.to_string()).unwrap_or_default();
            anyhow::anyhow!("{} can't be reached: {why}", s.name())
        }
        Err(e) => e,
    }
}

async fn put_there(mgr: &Manager, cfg: &CloudConfig, s: Service, src: &Path, dest: &str) -> Result<String> {
    let c = client()?;
    let size = tokio::fs::metadata(src).await?.len();
    anyhow::ensure!(size > 0, "an empty file isn't uploaded");
    let mut again = true;
    loop {
        let tok = access(mgr, cfg, s).await?;
        let r = match s {
            Service::Google => g_upload(&c, &tok, src, size, &format!("{TOP}/{dest}")).await,
            Service::OneDrive => od_upload(&c, &tok, src, size, dest).await,
        };
        match r {
            Err(e) if std::mem::take(&mut again) && out_of_date(&e, s) => debug!("{}: {e:#}; once more", s.name()),
            r => return r,
        }
    }
}

/// Is this an alert's (in the folder of its day), not a 24/7 recording (in the camera's folder, or in "timeline" there)?
fn of_alert(dest: &str) -> bool {
    let p: Vec<&str> = dest.split('/').collect();
    p.len() == 3 && p[1] != "timeline"
}

/// Upload `src` to `dest` ("front/2026-12-27/ev-1.mp4") in the GAZE folder. How big it is there.
pub async fn upload(mgr: &Manager, cfg: &CloudConfig, s: Service, src: &Path, dest: &str) -> Result<u64> {
    // Alert videos are made playable whatever it takes; 24/7 recordings only where it's cheap.
    let web = WebCopy::make(mgr, src, of_alert(dest)).await;
    let size = tokio::fs::metadata(web.path(src)).await?.len();
    put(mgr, cfg, s, web.path(src), dest).await.map(|_| size)
}

/// How big the files in these folders ("front/2026-12-27") of GAZE's folder there are, by their path.
pub async fn sizes(mgr: &Manager, cfg: &CloudConfig, s: Service, dirs: &[String]) -> Result<HashMap<String, u64>> {
    let c = client()?;
    match s {
        Service::Google => g_sizes(mgr, cfg, &c).await,
        Service::OneDrive => od_sizes(mgr, cfg, &c, dirs).await,
    }
    .map_err(|e| unreached(e, s))
}

/// One page of a list.
async fn page_of(mgr: &Manager, cfg: &CloudConfig, s: Service, ask: impl Fn() -> reqwest::RequestBuilder) -> Result<Value> {
    let mut again = true;
    loop {
        let r = ask().bearer_auth(access(mgr, cfg, s).await?).send().await?;
        if r.status().is_success() {
            return Ok(r.json().await?);
        }
        let e = failed(r, &format!("{}: asking what is there", s.name())).await;
        if !(std::mem::take(&mut again) && out_of_date(&e, s)) {
            return Err(e);
        }
    }
}

/// Google Drive tells of all files at once (only those GAZE made itself: it isn't allowed to see others).
async fn g_sizes(mgr: &Manager, cfg: &CloudConfig, c: &reqwest::Client) -> Result<HashMap<String, u64>> {
    let (mut all, mut next) = (Vec::new(), String::new());
    loop {
        let v = page_of(mgr, cfg, Service::Google, || {
            let q = [("q", "trashed = false"), ("spaces", "drive"), ("pageSize", "1000"), ("fields", "nextPageToken,files(id,name,size,parents)")];
            let r = c.get(at(&format!("{GOOGLE_DRIVE}/files"))).query(&q);
            if next.is_empty() { r } else { r.query(&[("pageToken", next.as_str())]) }
        })
        .await?;
        all.extend(v["files"].as_array().cloned().unwrap_or_default());
        match v["nextPageToken"].as_str() {
            Some(n) if !n.is_empty() => next = n.to_string(),
            _ => return Ok(by_path(&all)),
        }
    }
}

/// Google Drive's files (each names the folder it is in) by their path in GAZE's folder.
fn by_path(all: &[Value]) -> HashMap<String, u64> {
    let known: HashMap<&str, &Value> = all.iter().filter_map(|f| Some((f["id"].as_str()?, f))).collect();
    let mut out = HashMap::new();
    // (A folder has no size.)
    for (f, size) in all.iter().filter_map(|f| Some((f, f["size"].as_str()?.parse::<u64>().ok()?))) {
        let (mut path, mut at) = (f["name"].as_str().unwrap_or_default().to_string(), f);
        for _ in 0..10 {
            let Some(up) = at["parents"][0].as_str().and_then(|p| known.get(p)) else { break };
            path = format!("{}/{path}", up["name"].as_str().unwrap_or_default());
            at = up;
        }
        if let Some(p) = path.strip_prefix(TOP).and_then(|p| p.strip_prefix('/')) {
            *out.entry(p.to_string()).or_default() += size; // (Google can hold several of one name.)
        }
    }
    out
}

async fn od_sizes(mgr: &Manager, cfg: &CloudConfig, c: &reqwest::Client, dirs: &[String]) -> Result<HashMap<String, u64>> {
    let mut out = HashMap::new();
    for d in dirs {
        let mut url = at(&format!("{GRAPH}/me/drive/special/approot:/{}:/children?$top=999&$select=name,size,file", enc_path(d)));
        loop {
            let v = match page_of(mgr, cfg, Service::OneDrive, || c.get(&url)).await {
                Err(e) if e.downcast_ref::<Refused>().is_some_and(|r| r.code == 404) => break,
                r => r?,
            };
            for f in v["value"].as_array().into_iter().flatten().filter(|f| f["file"].is_object()) {
                if let (Some(name), Some(size)) = (f["name"].as_str(), f["size"].as_u64()) {
                    out.insert(format!("{d}/{name}"), size);
                }
            }
            match v["@odata.nextLink"].as_str() {
                // (The sign-in goes along: only to Microsoft.)
                Some(n) if n.starts_with(&at(GRAPH)) => url = n.to_string(),
                _ => break,
            }
        }
    }
    Ok(out)
}

/// Delete `dest` ("front/2026-12-27/ev-1.mp4") in GAZE's folder there. Already gone counts as done.
pub async fn remove(mgr: &Manager, cfg: &CloudConfig, s: Service, dest: &str) -> Result<()> {
    let c = client()?;
    let mut again = true;
    loop {
        let tok = access(mgr, cfg, s).await?;
        match remove_there(&c, &tok, s, dest).await {
            Err(e) if std::mem::take(&mut again) && out_of_date(&e, s) => debug!("{}: {e:#}; once more", s.name()),
            r => return r.map_err(|e| unreached(e, s)),
        }
    }
}

async fn remove_there(c: &reqwest::Client, tok: &str, s: Service, dest: &str) -> Result<()> {
    let url = match s {
        Service::Google => {
            let path = format!("{TOP}/{dest}");
            let parts: Vec<&str> = path.split('/').collect();
            let (name, dirs) = parts.split_last().context("no file name")?;
            let Some(folder) = g_folder(c, tok, dirs, false).await? else { return Ok(()) };
            let Some(f) = g_find(c, tok, Some(&folder), name, false).await? else { return Ok(()) };
            at(&format!("{GOOGLE_DRIVE}/files/{}", f["id"].as_str().filter(|i| file_id_ok(i)).context("Google Drive gave no file ID")?))
        }
        Service::OneDrive => at(&format!("{GRAPH}/me/drive/special/approot:/{}", enc_path(dest))),
    };
    deleted(c.delete(url).bearer_auth(tok).send().await?, s).await
}

fn file_id_ok(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || "-_!.".contains(c))
}

/// The answer to a delete: gone, also if it was already.
async fn deleted(r: reqwest::Response, s: Service) -> Result<()> {
    if r.status().is_success() || r.status().as_u16() == 404 {
        return Ok(());
    }
    Err(failed(r, &format!("{}: deleting a file", s.name())).await)
}

/// The room in the account. (One without a limit says only what is used; OneDrive only tells programs that may see
/// everything in it.)
pub async fn space(mgr: &Manager, cfg: &CloudConfig, s: Service) -> Result<crate::cloud::Space> {
    let tok = access(mgr, cfg, s).await?;
    let c = client()?;
    let r = match s {
        Service::Google => c.get(at(&format!("{GOOGLE_DRIVE}/about"))).query(&[("fields", "storageQuota")]),
        Service::OneDrive => c.get(at(&format!("{GRAPH}/me/drive"))).query(&[("$select", "quota")]),
    };
    let r = r.bearer_auth(&tok).timeout(Duration::from_secs(30)).send().await?;
    if !r.status().is_success() {
        return Err(failed(r, &format!("{}: asking for its free space", s.name())).await);
    }
    Ok(space_in(s, &r.json().await?))
}

fn space_in(s: Service, v: &Value) -> crate::cloud::Space {
    match s {
        // (Numbers as texts. The limit is for Drive, Gmail and Google Photos together; an account without one has none.)
        Service::Google => {
            let n = |k: &str| v["storageQuota"][k].as_str().and_then(|x| x.parse::<u64>().ok());
            let (total, used) = (n("limit"), n("usage"));
            crate::cloud::Space { free: total.zip(used).map(|(t, u)| t.saturating_sub(u)), used, total }
        }
        Service::OneDrive => {
            let n = |k: &str| v["quota"][k].as_u64();
            crate::cloud::Space { free: n("remaining"), used: n("used"), total: n("total") }
        }
    }
}

/// A video sent to Google Drive / OneDrive goes as a copy their players show
/// at once (`ffmpeg::web_copy`: H.264, AAC, index at the front) instead of
/// the camera's own H.265 / G.711, which Google Drive "processes" for ages
/// or never plays. Removed when dropped; the recording itself is never
/// changed. If the copy can't be made, the original is sent.
struct WebCopy(Option<crate::backup::Made>);

impl WebCopy {
    async fn make(mgr: &Manager, src: &Path, may_encode: bool) -> WebCopy {
        if src.extension().and_then(|e| e.to_str()) != Some("mp4") {
            return WebCopy(None);
        }
        let cfg = mgr.config();
        let made = async {
            let out = crate::backup::work_file(mgr)?;
            Ok::<_, anyhow::Error>(crate::ffmpeg::web_copy(&cfg.server.ffmpeg_path, &cfg.hardware, src, &out.0, may_encode).await?.map(|_| out))
        };
        match made.await {
            Ok(copy) => WebCopy(copy),
            Err(e) => {
                warn!("cloud backup: sending {} as it is ({e:#})", src.display());
                WebCopy(None)
            }
        }
    }

    fn path<'a>(&'a self, original: &'a Path) -> &'a Path {
        self.0.as_ref().map_or(original, |m| &m.0)
    }
}

/// Settings → Backup → Test: signed in, and a file can be put there (and deleted again).
pub async fn test(mgr: &Manager, cfg: &CloudConfig, s: Service) -> Result<String> {
    FOLDERS.locked().clear();
    let probe = mgr.data_dir.join("backup-test.txt");
    std::fs::write(&probe, "GAZE made this file to see whether it can save here. It can be deleted.\n").map_err(crate::oswhy::failed("writing", &probe))?;
    let there = put(mgr, cfg, s, &probe, "GAZE test.txt").await;
    let _ = std::fs::remove_file(&probe);
    let id = there?;
    if let Err(e) = delete(mgr, cfg, s, &id).await {
        debug!("{}: the test file couldn't be deleted ({e:#})", s.name());
    }
    let who = if cfg.account.is_empty() { String::new() } else { format!(" as {}", cfg.account) };
    let place = if s == Service::Google { format!("in the \u{201c}{TOP}\u{201d} folder") } else { "in Apps \u{203a} GAZE".into() };
    Ok(format!("Connected to {}{who} \u{2014} GAZE can save {place}", s.name()))
}

/// Share → a video too big for email: upload it and make a link anyone who
/// has it can open. Returns (where, link, the file's ID for `delete`).
pub async fn share(mgr: &Manager, cfg: &CloudConfig, s: Service, src: &Path, dest: &str) -> Result<(String, Option<String>, String)> {
    let web = WebCopy::make(mgr, src, true).await;
    let id = put(mgr, cfg, s, web.path(src), dest).await?;
    let tok = access(mgr, cfg, s).await?;
    let c = client()?;
    match s {
        Service::Google => {
            let r = c.post(at(&format!("{GOOGLE_DRIVE}/files/{id}/permissions"))).bearer_auth(&tok).json(&json!({"role": "reader", "type": "anyone"})).send().await?;
            let link = if r.status().is_success() { Some(format!("https://drive.google.com/file/d/{id}/view")) } else { None };
            Ok((format!("Google Drive \u{203a} {TOP}/{dest}"), link, id))
        }
        Service::OneDrive => {
            let r = c.post(at(&format!("{GRAPH}/me/drive/items/{id}/createLink"))).bearer_auth(&tok).json(&json!({"type": "view", "scope": "anonymous"})).send().await?;
            let link = if r.status().is_success() { r.json::<Value>().await.ok().and_then(|v| v["link"]["webUrl"].as_str().map(str::to_string)) } else { None };
            Ok((format!("OneDrive \u{203a} Apps \u{203a} GAZE/{dest}"), link, id))
        }
    }
}

/// Delete a file GAZE put there itself, by its ID (a shared copy whose time
/// is up: `cloud::sweep_shared`). Already gone counts as done.
pub async fn delete(mgr: &Manager, cfg: &CloudConfig, s: Service, id: &str) -> Result<()> {
    anyhow::ensure!(file_id_ok(id), "not a file ID");
    let tok = access(mgr, cfg, s).await?;
    let c = client()?;
    let url = match s {
        Service::Google => at(&format!("{GOOGLE_DRIVE}/files/{id}")),
        Service::OneDrive => at(&format!("{GRAPH}/me/drive/items/{id}")),
    };
    deleted(c.delete(url).bearer_auth(&tok).send().await?, s).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_room_in_an_account() {
        let of = |s, v: Value| {
            let x = space_in(s, &v);
            (x.free, x.used, x.total)
        };
        assert_eq!(of(Service::Google, json!({"storageQuota": {"limit": "100", "usage": "30", "usageInDrive": "20"}})), (Some(70), Some(30), Some(100)));
        assert_eq!(of(Service::Google, json!({"storageQuota": {"limit": "100", "usage": "130"}})).0, Some(0), "over its limit");
        assert_eq!(of(Service::Google, json!({"storageQuota": {"usage": "30"}})), (None, Some(30), None), "an account without a limit");
        assert_eq!(of(Service::OneDrive, json!({"quota": {"total": 100, "used": 30, "remaining": 65}})), (Some(65), Some(30), Some(100)));
        assert_eq!(of(Service::OneDrive, json!({"id": "x"})), (None, None, None), "it doesn't say");
    }

    #[test]
    fn a_google_sign_in_without_drive_is_caught() {
        assert!(has_drive("openid https://www.googleapis.com/auth/drive.file https://www.googleapis.com/auth/userinfo.email"));
        assert!(!has_drive("openid https://www.googleapis.com/auth/userinfo.email"), "the Drive box left unticked");
        assert!(!has_drive("https://www.googleapis.com/auth/drive.filex"));
    }

    #[test]
    fn paths_and_names() {
        assert!(of_alert("front/2026-12-27/ev-1.mp4") && !of_alert("front/front_1.mp4") && !of_alert("front/timeline/front_1.mp4"));
        assert_eq!(enc_path("front door/events/ev 1.mp4"), "front%20door/events/ev%201.mp4");
        assert_eq!(enc_path("a#b/c?d"), "a%23b/c%3Fd");
        assert_eq!(q_name("Bob's cam"), "Bob\\'s cam");
        assert_eq!(Service::of("google"), Some(Service::Google));
        assert_eq!(Service::of("gdrive"), None);
        // An ID token's middle part: {"email":"a@b.c"}
        assert_eq!(jwt_email("x.eyJlbWFpbCI6ImFAYi5jIn0.y").as_deref(), Some("a@b.c"));
        // Also the smaller pieces after a break.
        for breaks in 0..=3 {
            assert_eq!((PIECE >> breaks) % (320 * 1024), 0);
            assert_eq!((PIECE >> breaks) % (256 * 1024), 0);
        }
    }

    #[test]
    fn googles_files_by_their_path() {
        let all = [
            json!({"id": "t", "name": "GAZE", "parents": ["my-drive"]}),
            json!({"id": "c", "name": "Front Door", "parents": ["t"]}),
            json!({"id": "d", "name": "2026-12-27", "parents": ["c"]}),
            json!({"id": "1", "name": "ev-1.mp4", "size": "100", "parents": ["d"]}),
            json!({"id": "2", "name": "ev-1.mp4", "size": "20", "parents": ["d"]}),
            json!({"id": "3", "name": "elsewhere.mp4", "size": "7", "parents": ["my-drive"]}),
        ];
        assert_eq!(by_path(&all), HashMap::from([("Front Door/2026-12-27/ev-1.mp4".to_string(), 120)]));
    }

    #[test]
    fn a_refusal_says_what_kind_it_is() {
        let no = |code: u16, body: Value| Refused::new(reqwest::StatusCode::from_u16(code).unwrap(), &body);
        // Google: a full account answers 403, as "too many requests" does.
        let full = no(403, json!({"error": {"code": 403, "message": "The user's Drive storage quota has been exceeded.", "errors": [{"reason": "storageQuotaExceeded"}]}}));
        assert!(full.full() && !full.for_now());
        assert_eq!(full.to_string(), "The user's Drive storage quota has been exceeded.");
        let often = no(403, json!({"error": {"code": 403, "message": "User Rate Limit Exceeded", "errors": [{"reason": "userRateLimitExceeded"}]}}));
        assert!(!often.full() && often.for_now());
        // OneDrive: 507, or its word for it.
        assert!(no(507, json!({"error": {"code": "insufficientStorage", "message": "Insufficient Space Available"}})).full());
        assert!(no(403, json!({"error": {"code": "accessDenied", "message": "x", "innerError": {"code": "quotaLimitReached"}}})).full());
        // A sign-in that isn't accepted any more; trouble at the service; no words at all.
        assert_eq!(no(400, json!({"error": "invalid_grant", "error_description": "Token has been expired or revoked."})).word, "invalid_grant");
        assert!(no(503, Value::Null).for_now() && !no(404, Value::Null).for_now());
        assert_eq!(no(503, Value::Null).to_string(), "503 Service Unavailable");
    }

    #[test]
    fn not_ready_without_app_ids() {
        let c = CloudConfig::default();
        assert_eq!(ready(&c, Service::OneDrive), !ONEDRIVE_APP_ID.is_empty());
        let c = CloudConfig { onedrive_app_id: "abc".into(), google_app_id: "g".into(), ..Default::default() };
        assert!(ready(&c, Service::OneDrive));
        assert_eq!(ready(&c, Service::Google), !GOOGLE_APP_SECRET.is_empty(), "Google needs its secret too");
    }
}
