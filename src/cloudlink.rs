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
//! **Uploading** goes in pieces (resumable upload sessions), so large
//! recordings work and a dropped connection only costs a piece. A file
//! counts as copied only once the service reports it complete with the same
//! size (and, on Google Drive, the same MD5).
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
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};
use tracing::{debug, warn};

/// Built-in app IDs (empty until registered; the settings can give them).
const GOOGLE_APP_ID: &str = "";
const GOOGLE_APP_SECRET: &str = "";
const ONEDRIVE_APP_ID: &str = "";

const GOOGLE_DEVICE: &str = "https://oauth2.googleapis.com/device/code";
const GOOGLE_TOKEN: &str = "https://oauth2.googleapis.com/token";
const GOOGLE_SCOPE: &str = "openid email https://www.googleapis.com/auth/drive.file";
const MS_DEVICE: &str = "https://login.microsoftonline.com/common/oauth2/v2.0/devicecode";
const MS_TOKEN: &str = "https://login.microsoftonline.com/common/oauth2/v2.0/token";
const MS_SCOPE: &str = "Files.ReadWrite.AppFolder User.Read offline_access";
const GRAPH: &str = "https://graph.microsoft.com/v1.0";
/// The folder in Google Drive (OneDrive: the app folder itself).
pub const TOP: &str = "GAZE";
/// Upload pieces: a multiple of 320 KiB (OneDrive) and of 256 KiB (Google).
const PIECE: usize = 32 * 320 * 1024;
/// Pieces while ☁ on an alert shows the upload's progress: small enough for
/// its fill to move (a multiple of both services' 256 and 320 KiB).
const SMALL_PIECE: usize = 4 * 320 * 1024;

fn piece_size() -> usize {
    if crate::cloud::watched() { SMALL_PIECE } else { PIECE }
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

fn client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder().connect_timeout(Duration::from_secs(20)).timeout(Duration::from_secs(300)).build()?)
}

/// The service's own words for a failed request.
async fn failed(r: reqwest::Response, what: &str) -> anyhow::Error {
    let code = r.status();
    let body: Value = r.json().await.unwrap_or(Value::Null);
    let msg = body["error_description"].as_str().or(body["error"]["message"].as_str()).or(body["error"].as_str()).map(str::to_string).unwrap_or_else(|| code.to_string());
    // Google: signed in, but the Drive permission wasn't given (its box left unticked).
    if msg.to_ascii_lowercase().contains("insufficient authentication scopes") {
        return anyhow::anyhow!("{what}: {NO_DRIVE}");
    }
    anyhow::anyhow!("{what}: {msg}")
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
        Service::Google => c.post(GOOGLE_DEVICE).form(&[("client_id", id.as_str()), ("scope", GOOGLE_SCOPE)]).send().await?,
        Service::OneDrive => c.post(MS_DEVICE).form(&[("client_id", id.as_str()), ("scope", MS_SCOPE)]).send().await?,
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
                    c.post(GOOGLE_TOKEN)
                        .form(&[("client_id", id.as_str()), ("client_secret", secret.as_str()), ("device_code", device.as_str()), ("grant_type", grant)])
                        .send()
                        .await
                }
                Service::OneDrive => c.post(MS_TOKEN).form(&[("client_id", id.as_str()), ("device_code", device.as_str()), ("grant_type", grant)]).send().await,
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
    let v: Value = c.get(format!("{GRAPH}/me")).bearer_auth(access).send().await.ok()?.json().await.ok()?;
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
            c.post(GOOGLE_TOKEN)
                .form(&[("client_id", id.as_str()), ("client_secret", secret.as_str()), ("refresh_token", cfg.token.as_str()), ("grant_type", "refresh_token")])
                .send()
                .await?
        }
        Service::OneDrive => {
            c.post(MS_TOKEN).form(&[("client_id", id.as_str()), ("refresh_token", cfg.token.as_str()), ("grant_type", "refresh_token"), ("scope", MS_SCOPE)]).send().await?
        }
    };
    if !r.status().is_success() {
        let e = failed(r, &format!("{} sign-in", s.name())).await;
        bail!("{e:#} — connect again in Settings → Backup if it keeps failing");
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

// ---------- Google Drive ----------

/// Folder IDs by path ("GAZE/front/events"), found or made once.
static FOLDERS: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Default::default);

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
    let r = c
        .get("https://www.googleapis.com/drive/v3/files")
        .bearer_auth(tok)
        .query(&[("q", q.as_str()), ("fields", "files(id,size,md5Checksum)"), ("spaces", "drive")])
        .send()
        .await?;
    if !r.status().is_success() {
        return Err(failed(r, "Google Drive").await);
    }
    let v: Value = r.json().await?;
    Ok(v["files"].as_array().and_then(|a| a.first()).cloned())
}

async fn g_folder(c: &reqwest::Client, tok: &str, path: &[&str]) -> Result<String> {
    let mut parent: Option<String> = None;
    let mut so_far = String::new();
    for part in path {
        so_far = if so_far.is_empty() { part.to_string() } else { format!("{so_far}/{part}") };
        if let Some(id) = FOLDERS.locked().get(&so_far) {
            parent = Some(id.clone());
            continue;
        }
        let id = match g_find(c, tok, parent.as_deref(), part, true).await? {
            Some(f) => f["id"].as_str().unwrap_or_default().to_string(),
            None => {
                let mut meta = json!({"name": part, "mimeType": "application/vnd.google-apps.folder"});
                if let Some(p) = &parent {
                    meta["parents"] = json!([p]);
                }
                let r = c.post("https://www.googleapis.com/drive/v3/files").bearer_auth(tok).query(&[("fields", "id")]).json(&meta).send().await?;
                if !r.status().is_success() {
                    return Err(failed(r, "Google Drive: making a folder").await);
                }
                r.json::<Value>().await?["id"].as_str().unwrap_or_default().to_string()
            }
        };
        anyhow::ensure!(!id.is_empty(), "Google Drive gave no folder ID");
        FOLDERS.locked().insert(so_far.clone(), id.clone());
        parent = Some(id);
    }
    parent.context("no folder")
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

/// Read piece `i` of a file.
async fn piece(f: &mut tokio::fs::File, len: usize) -> Result<Vec<u8>> {
    use tokio::io::AsyncReadExt;
    let mut buf = vec![0u8; len];
    f.read_exact(&mut buf).await?;
    Ok(buf)
}

async fn g_upload(c: &reqwest::Client, tok: &str, src: &Path, dest: &str) -> Result<Option<String>> {
    let parts: Vec<&str> = dest.split('/').filter(|p| !p.is_empty()).collect();
    let (name, dirs) = parts.split_last().context("no file name")?;
    let folder = g_folder(c, tok, dirs).await?;
    let size = std::fs::metadata(src)?.len();
    let src2 = src.to_path_buf();
    let md5 = tokio::task::spawn_blocking(move || md5_file(&src2)).await??;
    // Already there whole (a retry after the answer was lost): done.
    if let Some(f) = g_find(c, tok, Some(&folder), name, false).await?
        && f["size"].as_str() == Some(&size.to_string())
        && f["md5Checksum"].as_str() == Some(&md5)
    {
        return Ok(f["id"].as_str().map(str::to_string));
    }
    let r = c
        .post("https://www.googleapis.com/upload/drive/v3/files")
        .bearer_auth(tok)
        .query(&[("uploadType", "resumable"), ("fields", "id,size,md5Checksum")])
        .header("X-Upload-Content-Type", kind_of(name))
        .header("X-Upload-Content-Length", size.to_string())
        .json(&json!({"name": name, "parents": [folder]}))
        .send()
        .await?;
    if !r.status().is_success() {
        return Err(failed(r, "Google Drive: starting the upload").await);
    }
    let session = r.headers().get("location").and_then(|l| l.to_str().ok()).context("Google Drive gave no upload address")?.to_string();
    let mut f = tokio::fs::File::open(src).await?;
    let mut at = 0u64;
    loop {
        let n = ((size - at) as usize).min(piece_size());
        let body = piece(&mut f, n).await?;
        let range = if size == 0 { "bytes */0".to_string() } else { format!("bytes {at}-{}/{size}", at + n as u64 - 1) };
        let r = c.put(&session).header("Content-Range", range).body(body).send().await?;
        at += n as u64;
        crate::cloud::sending(at, size);
        match r.status().as_u16() {
            308 if at < size => continue,
            200 | 201 => {
                let v: Value = r.json().await?;
                anyhow::ensure!(v["size"].as_str() == Some(&size.to_string()), "Google Drive has {} bytes of {size}", v["size"].as_str().unwrap_or("?"));
                anyhow::ensure!(v["md5Checksum"].as_str() == Some(&md5), "the copy on Google Drive doesn't match (checksum)");
                return Ok(v["id"].as_str().map(str::to_string));
            }
            _ => return Err(failed(r, "Google Drive: uploading").await),
        }
    }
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

async fn od_upload(c: &reqwest::Client, tok: &str, src: &Path, dest: &str) -> Result<Option<String>> {
    let size = std::fs::metadata(src)?.len();
    anyhow::ensure!(size > 0, "an empty file isn't uploaded");
    let r = c
        .post(format!("{GRAPH}/me/drive/special/approot:/{}:/createUploadSession", enc_path(dest)))
        .bearer_auth(tok)
        .json(&json!({"item": {"@microsoft.graph.conflictBehavior": "replace"}}))
        .send()
        .await?;
    if !r.status().is_success() {
        return Err(failed(r, "OneDrive: starting the upload").await);
    }
    let session = r.json::<Value>().await?["uploadUrl"].as_str().context("OneDrive gave no upload address")?.to_string();
    let mut f = tokio::fs::File::open(src).await?;
    let mut at = 0u64;
    loop {
        let n = ((size - at) as usize).min(piece_size());
        let body = piece(&mut f, n).await?;
        // (The upload address carries its own permission: no sign-in header.)
        let r = c.put(&session).header("Content-Range", format!("bytes {at}-{}/{size}", at + n as u64 - 1)).body(body).send().await?;
        at += n as u64;
        crate::cloud::sending(at, size);
        match r.status().as_u16() {
            202 if at < size => continue,
            200 | 201 => {
                let v: Value = r.json().await?;
                anyhow::ensure!(v["size"].as_u64() == Some(size), "OneDrive has {} bytes of {size}", v["size"].as_u64().unwrap_or(0));
                return Ok(v["id"].as_str().map(str::to_string));
            }
            _ => return Err(failed(r, "OneDrive: uploading").await),
        }
    }
}

// ---------- what cloud.rs calls ----------

/// Upload `src` to `dest` ("front/events/ev-1.mp4") in the GAZE folder.
pub async fn upload(mgr: &Manager, cfg: &CloudConfig, s: Service, src: &Path, dest: &str) -> Result<()> {
    let tok = access(mgr, cfg, s).await?;
    let c = client()?;
    // Alert clips are made playable whatever it takes; 24/7 recordings only where it's cheap.
    let web = WebCopy::make(mgr, src, dest.contains("/events/")).await;
    let src = web.path(src);
    match s {
        Service::Google => g_upload(&c, &tok, src, &format!("{TOP}/{dest}")).await.map(|_| ()),
        Service::OneDrive => od_upload(&c, &tok, src, dest).await.map(|_| ()),
    }
}

/// A video sent to Google Drive / OneDrive goes as a copy their players show
/// at once (`ffmpeg::web_copy`: H.264, AAC, index at the front) instead of
/// the camera's own H.265 / G.711, which Google Drive "processes" for ages
/// or never plays. Made beside the data folder and removed when dropped;
/// the recording itself is never changed. If the copy can't be made, the
/// original is sent.
struct WebCopy(Option<std::path::PathBuf>);

impl WebCopy {
    async fn make(mgr: &Manager, src: &Path, may_encode: bool) -> WebCopy {
        if src.extension().and_then(|e| e.to_str()) != Some("mp4") {
            return WebCopy(None);
        }
        let cfg = mgr.config();
        let dir = mgr.data_dir.join("cloud-web");
        let _ = std::fs::create_dir_all(&dir);
        // Copies left by a GAZE that stopped mid-upload: gone after a day.
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            if e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().unwrap_or_default() > std::time::Duration::from_secs(86_400)) {
                let _ = std::fs::remove_file(e.path());
            }
        }
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let out = dir.join(format!("{}-{}.mp4", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        match crate::ffmpeg::web_copy(&cfg.server.ffmpeg_path, &cfg.hardware, src, &out, may_encode).await {
            Ok(Some(_)) => WebCopy(Some(out)),
            Ok(None) => WebCopy(None),
            Err(e) => {
                warn!("cloud backup: sending {} as it is ({e:#})", src.display());
                WebCopy(None)
            }
        }
    }

    fn path<'a>(&'a self, original: &'a Path) -> &'a Path {
        self.0.as_deref().unwrap_or(original)
    }
}

impl Drop for WebCopy {
    fn drop(&mut self) {
        if let Some(p) = &self.0 {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// Settings → Backup → Test: signed in, and the folder can be used.
pub async fn test(mgr: &Manager, cfg: &CloudConfig, s: Service) -> Result<String> {
    let tok = access(mgr, cfg, s).await?;
    let c = client()?;
    let who = if cfg.account.is_empty() { String::new() } else { format!(" as {}", cfg.account) };
    match s {
        Service::Google => {
            g_folder(&c, &tok, &[TOP]).await?;
            Ok(format!("Connected to Google Drive{who} — saving in the \u{201c}{TOP}\u{201d} folder"))
        }
        Service::OneDrive => {
            let r = c.get(format!("{GRAPH}/me/drive/special/approot")).bearer_auth(&tok).send().await?;
            if !r.status().is_success() {
                return Err(failed(r, "OneDrive").await);
            }
            Ok(format!("Connected to OneDrive{who} — saving in Apps \u{203a} GAZE"))
        }
    }
}

/// Share → a video too big for email: upload it and make a link anyone who
/// has it can open. Returns (where, link, the file's ID for `delete`).
pub async fn share(mgr: &Manager, cfg: &CloudConfig, s: Service, src: &Path, dest: &str) -> Result<(String, Option<String>, String)> {
    let tok = access(mgr, cfg, s).await?;
    let c = client()?;
    let web = WebCopy::make(mgr, src, true).await;
    let src = web.path(src);
    match s {
        Service::Google => {
            let id = g_upload(&c, &tok, src, &format!("{TOP}/{dest}")).await?.context("Google Drive gave no file ID")?;
            let r =
                c.post(format!("https://www.googleapis.com/drive/v3/files/{id}/permissions")).bearer_auth(&tok).json(&json!({"role": "reader", "type": "anyone"})).send().await?;
            let link = if r.status().is_success() { Some(format!("https://drive.google.com/file/d/{id}/view")) } else { None };
            Ok((format!("Google Drive \u{203a} {TOP}/{dest}"), link, id))
        }
        Service::OneDrive => {
            let id = od_upload(&c, &tok, src, dest).await?.context("OneDrive gave no file ID")?;
            let r = c.post(format!("{GRAPH}/me/drive/items/{id}/createLink")).bearer_auth(&tok).json(&json!({"type": "view", "scope": "anonymous"})).send().await?;
            let link = if r.status().is_success() { r.json::<Value>().await.ok().and_then(|v| v["link"]["webUrl"].as_str().map(str::to_string)) } else { None };
            Ok((format!("OneDrive \u{203a} Apps \u{203a} GAZE/{dest}"), link, id))
        }
    }
}

/// Delete a file GAZE put there itself, by its ID (a shared copy whose time
/// is up: `cloud::sweep_shared`). Already gone counts as done.
pub async fn delete(mgr: &Manager, cfg: &CloudConfig, s: Service, id: &str) -> Result<()> {
    anyhow::ensure!(!id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || "-_!.".contains(c)), "not a file ID");
    let tok = access(mgr, cfg, s).await?;
    let c = client()?;
    let url = match s {
        Service::Google => format!("https://www.googleapis.com/drive/v3/files/{id}"),
        Service::OneDrive => format!("{GRAPH}/me/drive/items/{id}"),
    };
    let r = c.delete(url).bearer_auth(&tok).send().await?;
    if r.status().is_success() || r.status().as_u16() == 404 {
        return Ok(());
    }
    Err(failed(r, &format!("{}: deleting a shared copy", s.name())).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_google_sign_in_without_drive_is_caught() {
        assert!(has_drive("openid https://www.googleapis.com/auth/drive.file https://www.googleapis.com/auth/userinfo.email"));
        assert!(!has_drive("openid https://www.googleapis.com/auth/userinfo.email"), "the Drive box left unticked");
        assert!(!has_drive("https://www.googleapis.com/auth/drive.filex"));
    }

    #[test]
    fn paths_and_names() {
        assert_eq!(enc_path("front door/events/ev 1.mp4"), "front%20door/events/ev%201.mp4");
        assert_eq!(enc_path("a#b/c?d"), "a%23b/c%3Fd");
        assert_eq!(q_name("Bob's cam"), "Bob\\'s cam");
        assert_eq!(Service::of("google"), Some(Service::Google));
        assert_eq!(Service::of("gdrive"), None);
        // An ID token's middle part: {"email":"a@b.c"}
        assert_eq!(jwt_email("x.eyJlbWFpbCI6ImFAYi5jIn0.y").as_deref(), Some("a@b.c"));
        assert_eq!(PIECE % (320 * 1024), 0);
        assert_eq!(PIECE % (256 * 1024), 0);
        assert_eq!(super::SMALL_PIECE % (320 * 1024), 0);
        assert_eq!(super::SMALL_PIECE % (256 * 1024), 0);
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
