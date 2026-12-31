//! User accounts, sign-in sessions and what each user may do.
//!
//! Roles:
//! - **admin**: everything (settings, cameras, users).
//! - **operator**: watch everything, move PTZ cameras, pause recording,
//!   review and delete alerts, download clips.
//! - **viewer**: watch live view, alerts and recordings, download clips.
//!
//! A user can be limited to some cameras. Passwords are stored as Argon2
//! hashes; sessions are random tokens in a cookie, kept across restarts
//! (only a SHA-256 of each token is stored, so the file can't be used to
//! sign in). Repeated wrong passwords lock out the user name and the
//! address they come from, for longer each time.

use crate::clock::{DateTime, Duration, Utc};
use crate::config::DashboardConfig;
use crate::sync::{MutexExt, RwLockExt};
use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, RwLock};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Viewer,
    Operator,
    Admin,
}

impl Role {
    /// As the Users page says it (for the log).
    pub fn name(self) -> &'static str {
        match self {
            Role::Viewer => "viewer",
            Role::Operator => "operator",
            Role::Admin => "admin",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct User {
    pub username: String,
    #[serde(default)]
    hash: String,
    pub role: Role,
    /// Cameras this user may see (empty = all).
    #[serde(default)]
    pub cameras: Vec<String>,
    /// Personal dashboard layouts: "desktop" and "mobile".
    #[serde(default)]
    pub layouts: HashMap<String, DashboardConfig>,
    #[serde(default)]
    pub created: Option<DateTime<Utc>>,
    /// Two-step sign-in: the authenticator app's secret (base32).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    totp: Option<String>,
    /// One-time recovery codes (SHA-256 of each).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    recovery: Vec<String>,
    /// API tokens: for scripts, Home Assistant or another GAZE (they act as
    /// this user). Only their SHA-256 is kept.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tokens: Vec<ApiToken>,
    /// May confirm and correct who a face is (✓ Right / ✎ Wrong? / Who is
    /// this?), whatever the role. On for every account unless an admin
    /// switches it off (accounts saved before it existed: on).
    #[serde(default = "yes")]
    pub faces: bool,
    /// When this account's access ends (Settings → Users; none: never).
    /// From then on it can't sign in, and its sign-ins and API tokens stop
    /// working; the account and its settings are kept, so the date can be
    /// moved or cleared to let it back in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires: Option<DateTime<Utc>>,
    /// Signed in by a token made for Home Assistant (`ApiToken::home`): never saved.
    #[serde(skip)]
    pub only_home: bool,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiToken {
    pub id: String,
    pub name: String,
    hash: String,
    #[serde(default)]
    pub created: Option<DateTime<Utc>>,
    /// Made for Home Assistant: good for what the GAZE integration uses, not for all that its account may.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub home: bool,
}

impl User {
    /// May confirm and correct who faces are: admins always, others unless switched off.
    pub fn may_confirm_faces(&self) -> bool {
        self.role == Role::Admin || self.faces
    }

    pub fn two_step(&self) -> bool {
        self.totp.is_some()
    }
    pub fn can_see(&self, camera: &str) -> bool {
        self.cameras.is_empty() || self.cameras.iter().any(|c| c == camera)
    }
    /// Its access has ended (`expires` has passed).
    pub fn expired(&self) -> bool {
        self.expires.is_some_and(|e| e <= Utc::now())
    }
}

/// Whether an account with these cameras (None: every camera) sees this one.
pub fn sees(cameras: &Option<impl AsRef<[String]>>, camera: &str) -> bool {
    cameras.as_ref().is_none_or(|all| all.as_ref().iter().any(|c| c == camera))
}

/// The account `name`.
fn named<'a>(all: &'a mut [User], name: &str) -> Result<&'a mut User> {
    all.iter_mut().find(|u| u.username == name).ok_or_else(|| anyhow!("no such user"))
}

/// Admins other than `name` whose access never ends: at least one must stay,
/// so nobody is locked out of the settings when a date passes.
fn lasting_admins(all: &[User], name: &str) -> usize {
    all.iter().filter(|u| u.role == Role::Admin && u.expires.is_none() && u.username != name).count()
}

/// What the browser is told about the signed-in user.
#[derive(Debug, Clone, Serialize)]
pub struct Me {
    pub username: String,
    pub role: Role,
    pub cameras: Vec<String>,
    /// Two-step sign-in is on.
    pub two_step: bool,
    /// May confirm who faces are (`User::faces`; admins always may).
    pub faces: bool,
    /// When its access ends (`User::expires`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires: Option<DateTime<Utc>>,
}

#[derive(Serialize, Deserialize)]
struct Session {
    user: String,
    expires: DateTime<Utc>,
    /// When it was last used (for "sign out after no activity").
    #[serde(default = "Utc::now")]
    last_seen: DateTime<Utc>,
}

/// Signing in (Settings → Users): days a sign-in lasts, and
/// minutes of no activity before signing out (0 = never).
static REMEMBER_DAYS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(30);
static IDLE_MINUTES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static ADMIN_IDLE_MINUTES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(5);

pub fn set_sign_in_policy(remember_days: u32, idle_minutes: u32, admin_idle_minutes: u32) {
    REMEMBER_DAYS.store(remember_days.clamp(1, 365), std::sync::atomic::Ordering::Relaxed);
    IDLE_MINUTES.store(idle_minutes.min(24 * 60), std::sync::atomic::Ordering::Relaxed);
    ADMIN_IDLE_MINUTES.store(admin_idle_minutes.min(24 * 60), std::sync::atomic::Ordering::Relaxed);
}

/// Minutes of no activity before this kind of user is signed out (0 =
/// never). Administrators: the shorter of their own limit and everyone's.
pub fn idle_minutes_for(role: Role) -> u32 {
    let all = idle_minutes();
    let admin = ADMIN_IDLE_MINUTES.load(std::sync::atomic::Ordering::Relaxed);
    match (role, all, admin) {
        (Role::Admin, 0, a) => a,
        (Role::Admin, x, a) if a > 0 => x.min(a),
        (_, x, _) => x,
    }
}

pub fn remember_days() -> u32 {
    REMEMBER_DAYS.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn idle_minutes() -> u32 {
    IDLE_MINUTES.load(std::sync::atomic::Ordering::Relaxed)
}

pub struct Users {
    file: PathBuf,
    sessions_file: PathBuf,
    users: RwLock<Vec<User>>,
    /// By SHA-256 of the session token.
    sessions: Mutex<HashMap<String, Session>>,
    /// Failed sign-ins per user name and per address (slows down guessing).
    failures: Mutex<HashMap<String, (u32, DateTime<Utc>)>>,
    /// The accounts file couldn't be read and there was no good copy: nobody
    /// can sign in, and a new admin account may only be made on the computer
    /// GAZE runs on (`setup_on_this_computer`), never by any visitor.
    damaged: std::sync::atomic::AtomicBool,
    /// While `damaged`: the one-time code written next to the accounts file
    /// (`reset_code_file`) that making that account needs. Coming from this
    /// computer's own address isn't proof enough on its own: a reverse proxy
    /// on the same computer makes every visitor look local.
    reset_code: Mutex<Option<String>>,
    /// Counts up whenever something that lets someone in may have changed: see `changes`.
    changed: tokio::sync::watch::Sender<u64>,
}

/// Where the one-time code for a new admin account is written while the
/// accounts file is damaged (readable only on the computer GAZE runs on).
pub fn reset_code_file(data_dir: &Path) -> PathBuf {
    data_dir.join("new-admin-code.txt")
}

/// Signing in needs the code from the authenticator app (the page asks for it).
pub const NEED_CODE: &str = "two-step code needed";
static PENDING: std::sync::LazyLock<Mutex<HashMap<String, String>>> = std::sync::LazyLock::new(Default::default);
static LAST_STEP: std::sync::LazyLock<Mutex<HashMap<String, i64>>> = std::sync::LazyLock::new(Default::default);

/// RFC 6238 time-based code (HMAC-SHA1, 6 digits) for time step `step`.
pub fn totp(key: &[u8], step: u64) -> u32 {
    use sha1::{Digest, Sha1};
    let mut k = [0u8; 64];
    if key.len() > 64 {
        k[..20].copy_from_slice(&Sha1::digest(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let (mut ipad, mut opad) = ([0x36u8; 64], [0x5cu8; 64]);
    for i in 0..64 {
        ipad[i] ^= k[i];
        opad[i] ^= k[i];
    }
    let inner = Sha1::new().chain_update(ipad).chain_update(step.to_be_bytes()).finalize();
    let mac = Sha1::new().chain_update(opad).chain_update(inner).finalize();
    let o = (mac[19] & 0x0f) as usize;
    let bin = ((mac[o] as u32 & 0x7f) << 24) | ((mac[o + 1] as u32) << 16) | ((mac[o + 2] as u32) << 8) | mac[o + 3] as u32;
    bin % 1_000_000
}

const B32: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
pub fn base32_encode(b: &[u8]) -> String {
    let (mut out, mut buf, mut bits) = (String::new(), 0u32, 0);
    for &x in b {
        buf = (buf << 8) | x as u32;
        bits += 8;
        while bits >= 5 {
            out.push(B32[((buf >> (bits - 5)) & 31) as usize] as char);
            bits -= 5;
        }
    }
    if bits > 0 {
        out.push(B32[((buf << (5 - bits)) & 31) as usize] as char);
    }
    out
}
pub fn base32_decode(s: &str) -> Option<Vec<u8>> {
    let (mut out, mut buf, mut bits) = (Vec::new(), 0u32, 0);
    for c in s.trim_end_matches('=').bytes() {
        let v = B32.iter().position(|&x| x == c.to_ascii_uppercase())? as u32;
        buf = (buf << 5) | v;
        bits += 5;
        if bits >= 8 {
            out.push((buf >> (bits - 8)) as u8);
            bits -= 8;
        }
    }
    Some(out)
}
fn sha256_hex(s: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(s.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}
fn pct(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// What counts as one visitor for the lock-out: an IPv4 address by itself,
/// an IPv6 address by its /64 (one household or one rented machine owns a
/// whole /64, so counting single addresses would give a guesser billions).
fn ip_bucket(from: &str) -> String {
    match from.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V6(a)) => {
            let s = a.segments();
            format!("{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3])
        }
        _ => from.to_string(),
    }
}

/// Failed attempts allowed before a lock-out.
const FREE_TRIES: u32 = 5;

/// How long a key with `n` failures is locked: 30 s after 5, doubling
/// with each further failure, at most 15 minutes.
fn lockout(n: u32) -> Duration {
    if n < FREE_TRIES {
        return Duration::zero();
    }
    Duration::seconds((30i64 << (n - FREE_TRIES).min(5)).min(900))
}

/// Where the last good copy of the accounts is kept (written with each save).
fn good_copy(file: &Path) -> PathBuf {
    file.with_extension("json.good")
}

/// The accounts on disk, and whether they are `damaged` (there but
/// unreadable, with no good copy). A file that can't be read is never taken
/// for "no accounts yet": the next visitor would make themselves admin, and
/// the next save would write over everyone's accounts.
fn read_accounts(file: &Path) -> (Vec<User>, bool) {
    match std::fs::read(file) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (Vec::new(), false),
        Err(e) => tracing::error!("the accounts file {} can't be read: {e}", file.display()),
        Ok(b) => match serde_json::from_slice::<Vec<User>>(&b) {
            Ok(users) => {
                // The good copy is made on each save; this one also covers an
                // install that hasn't saved since it was updated.
                let good = good_copy(file);
                if !users.is_empty() && std::fs::read(&good).ok().as_deref() != Some(&b[..]) {
                    let _ = crate::sync::write_atomic(&good, &b);
                }
                return (users, false);
            }
            Err(e) => {
                let aside = crate::sync::keep_aside(file);
                tracing::error!("the accounts file {} can't be understood ({e}); it was kept as {}", file.display(), aside.display());
            }
        },
    }
    let good = good_copy(file);
    match std::fs::read(&good).ok().and_then(|b| serde_json::from_slice::<Vec<User>>(&b).ok().filter(|u| !u.is_empty()).map(|u| (u, b))) {
        Some((users, bytes)) => {
            tracing::warn!("accounts: using the last good copy ({} account(s)), and putting it back", users.len());
            let _ = crate::sync::write_atomic(file, &bytes);
            (users, false)
        }
        None => {
            tracing::error!(
                "accounts: there is no good copy either, so nobody can sign in. Make a new admin account on the computer GAZE runs on (the page there asks for one), or put back users.json from a backup"
            );
            (Vec::new(), true)
        }
    }
}

fn digest(token: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(token.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// Checked when the user name doesn't exist, so a wrong name takes as
/// long as a wrong password (no guessing which names exist).
fn dummy_hash() -> &'static str {
    static H: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    H.get_or_init(|| hash("not a real password").unwrap_or_default())
}

fn hash(password: &str) -> Result<String> {
    use argon2::password_hash::{PasswordHasher, SaltString};
    let salt = SaltString::generate(&mut rand_core::OsRng);
    Ok(argon2::Argon2::default().hash_password(password.as_bytes(), &salt).map_err(|e| anyhow!("{e}"))?.to_string())
}

fn verify(password: &str, hash: &str) -> bool {
    use argon2::password_hash::{PasswordHash, PasswordVerifier};
    PasswordHash::new(hash).is_ok_and(|h| argon2::Argon2::default().verify_password(password.as_bytes(), &h).is_ok())
}

fn token() -> String {
    use rand_core::RngCore;
    let mut b = [0u8; 32];
    rand_core::OsRng.fill_bytes(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn check_name(name: &str) -> Result<String> {
    let n = name.trim();
    if n.is_empty() || n.len() > 40 || n.contains(|c: char| c.is_control()) {
        bail!("user names are 1–40 characters");
    }
    Ok(n.to_string())
}

pub fn check_password(p: &str) -> Result<()> {
    if p.chars().count() < 8 {
        bail!("passwords need at least 8 characters");
    }
    if p.len() > 256 {
        bail!("that password is too long");
    }
    Ok(())
}

impl Users {
    pub fn open(data_dir: &Path) -> Self {
        let file = data_dir.join("users.json");
        let sessions_file = data_dir.join("sessions.json");
        let (users, damaged) = read_accounts(&file);
        let mut sessions: HashMap<String, Session> = crate::sync::read_json(&sessions_file).unwrap_or_default();
        sessions.retain(|_, s| s.expires > Utc::now() && users.iter().any(|u| u.username == s.user));
        let code_file = reset_code_file(data_dir);
        let reset_code = if damaged {
            // 10 letters and digits, none that look alike.
            use rand_core::RngCore;
            const ABC: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
            let mut b = [0u8; 10];
            rand_core::OsRng.fill_bytes(&mut b);
            let code: String = b.iter().map(|x| ABC[*x as usize % ABC.len()] as char).collect();
            let text = format!(
                "GAZE's accounts file (users.json) couldn't be read, so nobody can sign in.\n\nTo make a new admin account, open GAZE in a browser on this computer and enter this code:\n\n    {code}\n\nThe code changes every time GAZE starts, and this file is deleted once the account is made.\n"
            );
            match crate::sync::write_atomic(&code_file, text.as_bytes()) {
                Ok(()) => tracing::error!("the accounts file can't be read: the code for a new admin account is in {}", code_file.display()),
                Err(e) => tracing::error!("the accounts file can't be read, and the code for a new admin account couldn't be written to {}: {e}", code_file.display()),
            }
            Some(code)
        } else {
            let _ = std::fs::remove_file(&code_file);
            None
        };
        Self {
            file,
            sessions_file,
            users: RwLock::new(users),
            sessions: Mutex::new(sessions),
            failures: Mutex::default(),
            damaged: std::sync::atomic::AtomicBool::new(damaged),
            reset_code: Mutex::new(reset_code),
            changed: tokio::sync::watch::Sender::new(0),
        }
    }

    /// Told at every change to an account, a sign-in, an API token or a private link: what is still open
    /// (live video, the page's status) then looks again whether it may be (`Access` in web/access.rs).
    pub fn changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.changed.subscribe()
    }

    /// Tell everything that is open to look again.
    pub fn look_again(&self) {
        self.changed.send_modify(|n| *n += 1);
    }

    fn save(&self) -> Result<()> {
        // (First: what changed counts from now on, even if it can't be written to disk.)
        self.look_again();
        let b = serde_json::to_vec_pretty(&*self.users.reader())?;
        crate::sync::write_atomic(&self.file, &b)?;
        // The last good copy, read if this file is ever damaged.
        let _ = crate::sync::write_atomic(&good_copy(&self.file), &b);
        Ok(())
    }

    /// The accounts file couldn't be read (and had no good copy): see `damaged`.
    pub fn damaged(&self) -> bool {
        self.damaged.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// For a backup: every account with its role, cameras and layouts;
    /// with `secrets`, also passwords (as stored: hashed), two-step sign-in
    /// and API tokens.
    pub fn export(&self, secrets: bool) -> Vec<u8> {
        let mut users = self.users.reader().clone();
        if !secrets {
            for u in &mut users {
                u.hash.clear();
                u.totp = None;
                u.recovery.clear();
                u.tokens.clear();
            }
        }
        serde_json::to_vec_pretty(&users).unwrap_or_default()
    }

    /// From a backup: accounts here are updated (role, cameras, layouts —
    /// and the password etc. when the backup has them); new ones are added
    /// when the backup has their password. `keep`: the account that signs in
    /// as it does now (its password, two-step sign-in, tokens and role stay;
    /// only its layouts come from the backup). Returns (updated or added,
    /// skipped for want of a password).
    pub fn import(&self, json: &[u8], keep: Option<&str>) -> Result<(usize, usize)> {
        let incoming: Vec<User> = serde_json::from_slice(json)?;
        let (mut n, mut skipped) = (0, 0);
        {
            let mut users = self.users.writer();
            for mut u in incoming {
                let Ok(name) = check_name(&u.username) else { continue };
                u.username = name;
                match users.iter_mut().find(|x| x.username.eq_ignore_ascii_case(&u.username)) {
                    Some(x) if keep.is_some_and(|k| k.eq_ignore_ascii_case(&x.username)) => {
                        x.layouts = u.layouts;
                        n += 1;
                    }
                    Some(x) => {
                        x.role = u.role;
                        x.cameras = u.cameras;
                        x.layouts = u.layouts;
                        if !u.hash.is_empty() {
                            x.hash = u.hash;
                            x.totp = u.totp;
                            x.recovery = u.recovery;
                            x.tokens = u.tokens;
                        }
                        n += 1;
                    }
                    None if !u.hash.is_empty() => {
                        users.push(u);
                        n += 1;
                    }
                    None => skipped += 1,
                }
            }
        }
        self.save()?;
        Ok((n, skipped))
    }

    fn save_sessions(&self) {
        self.look_again();
        let s = self.sessions.locked();
        if let Ok(b) = serde_json::to_vec(&*s) {
            let _ = crate::sync::write_atomic(&self.sessions_file, &b);
        }
    }

    /// No accounts yet: the first visitor sets up the admin account. Not
    /// when the accounts file was there but couldn't be read (`damaged`).
    pub fn setup_needed(&self) -> bool {
        self.users.reader().is_empty() && !self.damaged()
    }

    /// Earlier versions had one optional login in the settings: it becomes
    /// the admin account.
    pub fn migrate_legacy(&self, username: &str, password: &str) {
        if !self.setup_needed() || username.trim().is_empty() {
            return;
        }
        if let Ok(h) = hash(password) {
            self.users.writer().push(User {
                username: username.trim().to_string(),
                hash: h,
                role: Role::Admin,
                cameras: vec![],
                layouts: HashMap::new(),
                created: Some(Utc::now()),
                totp: None,
                recovery: Vec::new(),
                tokens: Vec::new(),
                faces: true,
                expires: None,
                only_home: false,
            });
            let _ = self.save();
            tracing::info!("the login from the settings is now the admin account \"{}\"", username.trim());
        }
    }

    pub fn setup(&self, username: &str, password: &str) -> Result<String> {
        self.first_admin(username, password, None)
    }

    /// The first admin account, asked for on the computer GAZE runs on: the
    /// only way in once the accounts file was found damaged with no good
    /// copy, and then only with the code from `reset_code_file`.
    pub fn setup_on_this_computer(&self, username: &str, password: &str, code: Option<&str>) -> Result<String> {
        self.first_admin(username, password, Some(code.unwrap_or("")))
    }

    fn first_admin(&self, username: &str, password: &str, on_this_computer: Option<&str>) -> Result<String> {
        if self.damaged() {
            let Some(code) = on_this_computer else {
                bail!("the accounts file can't be read: make a new admin account on the computer GAZE runs on, or put back users.json from a backup");
            };
            let want = self.reset_code.locked().clone().unwrap_or_default();
            let given: String = code.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_uppercase();
            // (Compared in full whatever differs: how long it took tells nothing.)
            let same = given.len() == want.len() && given.bytes().zip(want.bytes()).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0;
            if want.is_empty() || !same {
                bail!("that isn't the code: it's in {} on the computer GAZE runs on", reset_code_file(self.file.parent().unwrap_or(Path::new("."))).display());
            }
        }
        let name = self.add(username, password, Role::Admin, vec![], true)?;
        if self.damaged.swap(false, std::sync::atomic::Ordering::Relaxed) {
            *self.reset_code.locked() = None;
            let _ = std::fs::remove_file(reset_code_file(self.file.parent().unwrap_or(Path::new("."))));
        }
        Ok(self.new_session(&name, true))
    }

    pub fn create(&self, username: &str, password: &str, role: Role, cameras: Vec<String>) -> Result<()> {
        self.add(username, password, role, cameras, false).map(|_| ())
    }

    /// `first`: only while there are no accounts (first-time setup; checked
    /// under the same lock, so two visitors can't both become admin).
    fn add(&self, username: &str, password: &str, role: Role, cameras: Vec<String>, first: bool) -> Result<String> {
        let name = check_name(username)?;
        check_password(password)?;
        let h = hash(password)?;
        {
            let mut u = self.users.writer();
            if first && !u.is_empty() {
                bail!("the admin account already exists");
            }
            if u.iter().any(|x| x.username.eq_ignore_ascii_case(&name)) {
                bail!("there is already a user called \"{name}\"");
            }
            u.push(User {
                username: name.clone(),
                hash: h,
                role,
                cameras,
                layouts: HashMap::new(),
                created: Some(Utc::now()),
                totp: None,
                recovery: Vec::new(),
                tokens: Vec::new(),
                faces: true,
                expires: None,
                only_home: false,
            });
        }
        self.save()?;
        Ok(name)
    }

    /// Change the account `name`, and save it.
    fn change<T>(&self, name: &str, f: impl FnOnce(&mut User) -> Result<T>) -> Result<T> {
        let out = f(named(&mut self.users.writer(), name)?)?;
        self.save()?;
        Ok(out)
    }

    pub fn update(&self, username: &str, role: Option<Role>, cameras: Option<Vec<String>>, password: Option<&str>, faces: Option<bool>) -> Result<()> {
        if let Some(p) = password {
            check_password(p)?;
        }
        // (Takes a moment on purpose: not while everyone else waits for the list.)
        let new_hash = password.map(hash).transpose()?;
        {
            let mut all = self.users.writer();
            let lasting = lasting_admins(&all, username);
            let u = named(&mut all, username)?;
            if let Some(r) = role {
                if u.role == Role::Admin && r != Role::Admin && lasting == 0 {
                    bail!("there must be at least one admin");
                }
                u.role = r;
            }
            if let Some(c) = cameras {
                u.cameras = c;
            }
            if let Some(f) = faces {
                u.faces = f;
            }
            if let Some(h) = new_hash {
                u.hash = h;
            }
        }
        if password.is_some() {
            // Signed in elsewhere with the old password: signed out.
            self.sessions.locked().retain(|_, s| s.user != username);
            self.save_sessions();
        }
        self.save()
    }

    /// A new password chosen by the user: signed out everywhere, and the new session (its token) for the browser it was
    /// chosen in. What is slow, the disk, comes first: that browser finds its old sign-in gone only when the answer with
    /// the new one is on its way (with a slow disk in between, its page went to the sign-in screen).
    pub fn new_password(&self, username: &str, password: &str) -> Result<String> {
        check_password(password)?;
        let h = hash(password)?;
        named(&mut self.users.writer(), username)?.hash = h;
        let saved = self.save();
        let t = token();
        {
            let mut s = self.sessions.locked();
            s.retain(|_, x| x.user != username);
            s.insert(digest(&t), Session { user: username.to_string(), expires: Utc::now() + Duration::days(remember_days() as i64), last_seen: Utc::now() });
            // (Written before anyone else can look: they wait for `sessions`.)
            if let Ok(b) = serde_json::to_vec(&*s) {
                let _ = crate::sync::write_atomic(&self.sessions_file, &b);
            }
        }
        self.look_again();
        saved.map(|()| t)
    }

    /// When `username`'s access ends (None: never). Refused for the last
    /// admin whose access never ends.
    pub fn set_expiry(&self, username: &str, expires: Option<DateTime<Utc>>) -> Result<()> {
        {
            let mut all = self.users.writer();
            let lasting = lasting_admins(&all, username);
            let u = named(&mut all, username)?;
            if expires.is_some() && u.role == Role::Admin && lasting == 0 {
                bail!("at least one admin's access must never end — give another admin no end date first");
            }
            u.expires = expires;
        }
        self.save()
    }

    pub fn delete(&self, username: &str) -> Result<()> {
        {
            let mut all = self.users.writer();
            let lasting = lasting_admins(&all, username);
            if named(&mut all, username)?.role == Role::Admin && lasting == 0 {
                bail!("the last admin can't be deleted");
            }
            all.retain(|u| u.username != username);
        }
        self.sessions.locked().retain(|_, s| s.user != username);
        self.save_sessions();
        self.save()
    }

    pub fn list(&self) -> Vec<Me> {
        self.users
            .reader()
            .iter()
            .map(|u| Me { username: u.username.clone(), role: u.role, cameras: u.cameras.clone(), two_step: u.totp.is_some(), faces: u.may_confirm_faces(), expires: u.expires })
            .collect()
    }

    /// Sign in from address `from`. Slow on purpose (Argon2): call from a
    /// blocking thread.
    pub fn login(&self, username: &str, password: &str, code: Option<&str>, remember: bool, from: &str) -> Result<String> {
        let name = self.check(username, password, from)?;
        if self.has_two_step(&name) {
            // Wrong codes are counted on their own: the right password clears
            // the password counters, and must not clear these (or someone who
            // knows the password could try codes for ever).
            let key = format!("code:{}", name.to_lowercase());
            self.wait_for(std::slice::from_ref(&key))?;
            let code = code.map(str::trim).filter(|c| !c.is_empty());
            let Some(code) = code else { bail!(NEED_CODE) };
            if !self.check_code(&name, code) {
                self.failed(&[key, format!("ip:{}", ip_bucket(from))]);
                bail!("that code isn't right — use the 6-digit code from your authenticator app now (or a recovery code)");
            }
            self.failures.locked().remove(&key);
        }
        Ok(self.new_session(&name, remember))
    }

    fn failed(&self, keys: &[String]) {
        let mut f = self.failures.locked();
        for k in keys {
            let e = f.entry(k.clone()).or_insert((0, Utc::now()));
            e.0 += 1;
            e.1 = Utc::now();
        }
    }

    /// Refused while any of these keys is locked out (too many failures lately).
    fn wait_for(&self, keys: &[String]) -> Result<()> {
        let f = self.failures.locked();
        for k in keys {
            if let Some((n, at)) = f.get(k) {
                let wait = lockout(*n) - (Utc::now() - *at);
                if wait > Duration::zero() {
                    bail!("too many failed attempts — wait {} seconds and try again", wait.num_seconds().max(1));
                }
            }
        }
        Ok(())
    }

    pub fn has_two_step(&self, name: &str) -> bool {
        self.users.reader().iter().any(|u| u.username == name && u.totp.is_some())
    }

    /// A code from the authenticator app (this 30 s, or the one before or
    /// after: phone clocks drift), or an unused recovery code.
    fn check_code(&self, name: &str, code: &str) -> bool {
        let mut users = self.users.writer();
        let Some(u) = users.iter_mut().find(|u| u.username == name) else { return false };
        let Some(secret) = u.totp.as_ref().and_then(|s| base32_decode(s)) else { return false };
        let digits: String = code.chars().filter(char::is_ascii_digit).collect();
        if digits.len() == 6 {
            let step = Utc::now().timestamp() / 30;
            let mut last = LAST_STEP.locked();
            let used = last.get(name).copied().unwrap_or(i64::MIN);
            for s in [step - 1, step, step + 1] {
                // Each code works once (no replaying one seen over a shoulder).
                if s > used && format!("{:06}", totp(&secret, s as u64)) == digits {
                    last.insert(name.to_string(), s);
                    return true;
                }
            }
            return false;
        }
        // A recovery code: works once.
        let h = sha256_hex(&code.to_lowercase().replace([' ', '-'], ""));
        if let Some(i) = u.recovery.iter().position(|r| *r == h) {
            u.recovery.remove(i);
            drop(users);
            let _ = self.save();
            return true;
        }
        false
    }

    /// Start turning on two-step sign-in: a new secret, not used until
    /// confirmed with a code (`finish_two_step`).
    pub fn start_two_step(&self, name: &str) -> (String, String) {
        use rand_core::RngCore;
        let mut k = [0u8; 20];
        rand_core::OsRng.fill_bytes(&mut k);
        let secret = base32_encode(&k);
        PENDING.locked().insert(name.to_string(), secret.clone());
        let uri = format!("otpauth://totp/GAZE:{}?secret={secret}&issuer=GAZE&digits=6&period=30", pct(name));
        (secret, uri)
    }

    /// Confirm with a code from the app; returns the recovery codes (shown once).
    pub fn finish_two_step(&self, name: &str, code: &str) -> Result<Vec<String>> {
        let secret = PENDING.locked().get(name).cloned().ok_or_else(|| anyhow::anyhow!("start again: scan the new QR code"))?;
        let key = base32_decode(&secret).unwrap_or_default();
        let step = Utc::now().timestamp() / 30;
        let digits: String = code.chars().filter(char::is_ascii_digit).collect();
        let Some(used) = [step - 1, step, step + 1].into_iter().find(|s| format!("{:06}", totp(&key, *s as u64)) == digits) else {
            bail!("that code isn't right — check the phone's clock is set automatically, and type the code the app shows now");
        };
        // This code is used up: it doesn't sign in as well.
        LAST_STEP.locked().insert(name.to_string(), used);
        use rand_core::RngCore;
        let codes: Vec<String> = (0..8)
            .map(|_| {
                let mut b = [0u8; 5];
                rand_core::OsRng.fill_bytes(&mut b);
                let c = base32_encode(&b).to_lowercase();
                format!("{}-{}", &c[..4], &c[4..8])
            })
            .collect();
        self.change(name, |u| {
            u.totp = Some(secret);
            u.recovery = codes.iter().map(|c| sha256_hex(&c.replace('-', ""))).collect();
            Ok(())
        })?;
        PENDING.locked().remove(name);
        Ok(codes)
    }

    /// Turn two-step sign-in off (the user, after their password; or an admin).
    pub fn stop_two_step(&self, name: &str) -> Result<()> {
        self.change(name, |u| {
            u.totp = None;
            u.recovery.clear();
            Ok(())
        })
    }

    /// The user's name (as stored) if the password is right. Counts wrong
    /// passwords against the user name and the address.
    pub fn check(&self, username: &str, password: &str, from: &str) -> Result<String> {
        let keys = [format!("user:{}", username.trim().to_lowercase()), format!("ip:{}", ip_bucket(from))];
        self.wait_for(&keys)?;
        let user = self.users.reader().iter().find(|u| u.username.eq_ignore_ascii_case(username.trim())).cloned();
        // Always check a hash, so unknown names aren't faster.
        let ok = verify(password, user.as_ref().map_or(dummy_hash(), |u| &u.hash));
        let mut f = self.failures.locked();
        if let Some(user) = user.filter(|_| ok) {
            for k in &keys {
                f.remove(k);
            }
            // (Said only to someone who knows the password.)
            if user.expired() {
                bail!("this account's access has ended — ask an administrator");
            }
            return Ok(user.username);
        }
        if f.len() > 10_000 {
            // Don't let random names fill memory; keep the locked-out ones.
            f.retain(|_, (n, at)| *n >= FREE_TRIES && Utc::now() - *at < Duration::minutes(15));
        }
        for k in keys {
            let e = f.entry(k).or_insert((0, Utc::now()));
            e.0 += 1;
            e.1 = Utc::now();
        }
        bail!("wrong user name or password")
    }

    pub fn new_session(&self, user: &str, remember: bool) -> String {
        let t = token();
        let days = if remember { remember_days() as i64 } else { 1 };
        {
            let mut s = self.sessions.locked();
            s.retain(|_, x| x.expires > Utc::now());
            s.insert(digest(&t), Session { user: user.to_string(), expires: Utc::now() + Duration::days(days), last_seen: Utc::now() });
        }
        self.save_sessions();
        t
    }

    pub fn logout(&self, token: &str) {
        self.sessions.locked().remove(&digest(token));
        self.save_sessions();
    }

    /// The user an API token belongs to ("Authorization: Bearer …").
    pub fn token_user(&self, token: &str) -> Option<User> {
        let h = digest(token.trim());
        let users = self.users.reader();
        let (user, token) = users.iter().find_map(|u| Some((u, u.tokens.iter().find(|t| t.hash == h)?)))?;
        (!user.expired()).then(|| User { only_home: token.home, ..user.clone() })
    }

    /// A new API token for this user: shown once, only its hash is kept.
    pub fn new_token(&self, user: &str, name: &str) -> Result<(String, String)> {
        self.make_token(user, name, false)
    }

    /// The same; `home`: for Home Assistant (`ApiToken::home`).
    pub fn make_token(&self, user: &str, name: &str, home: bool) -> Result<(String, String)> {
        let name = name.trim();
        if name.is_empty() || name.len() > 60 {
            bail!("give the token a name (what it's for), up to 60 characters");
        }
        let t = format!("gaze_{}", token());
        let id = token()[..12].to_string();
        self.change(user, |u| {
            if u.tokens.len() >= 20 {
                bail!("at most 20 tokens per user — remove one first");
            }
            u.tokens.push(ApiToken { id: id.clone(), name: name.to_string(), hash: digest(&t), created: Some(Utc::now()), home });
            Ok(())
        })?;
        Ok((id, t))
    }

    pub fn tokens(&self, user: &str) -> Vec<serde_json::Value> {
        self.users
            .reader()
            .iter()
            .find(|u| u.username == user)
            .map(|u| u.tokens.iter().map(|t| serde_json::json!({"id": t.id, "name": t.name, "created": t.created, "home": t.home})).collect())
            .unwrap_or_default()
    }

    pub fn remove_token(&self, user: &str, id: &str) -> Result<()> {
        self.change(user, |u| {
            u.tokens.retain(|t| t.id != id);
            Ok(())
        })
    }

    /// Every API token of `user` removed (asked for with a password
    /// change, when someone else may have known the old one): how many.
    pub fn remove_all_tokens(&self, user: &str) -> Result<usize> {
        self.change(user, |u| Ok(std::mem::take(&mut u.tokens).len()))
    }

    /// The user signed in with this session token. Being asked is activity: it keeps the sign-in from ending for want of any.
    pub fn session_user(&self, token: &str) -> Option<User> {
        self.signed_in(token, true)
    }

    /// The same for something that is open already (live video): no activity, so that a picture left
    /// running doesn't keep a forgotten sign-in going for ever.
    pub fn session_still(&self, token: &str) -> Option<User> {
        self.signed_in(token, false)
    }

    fn signed_in(&self, token: &str, active: bool) -> Option<User> {
        let name = {
            let mut s = self.sessions.locked();
            let key = digest(token);
            let sess = s.get_mut(&key)?;
            let now = Utc::now();
            if sess.expires < now {
                return None;
            }
            // Nothing for longer than allowed (the app or browser closed,
            // the computer asleep): signed out.
            let role = self.users.reader().iter().find(|u| u.username == sess.user).map_or(Role::Viewer, |u| u.role);
            let idle = idle_minutes_for(role);
            if idle > 0 && now - sess.last_seen > Duration::minutes(idle as i64) {
                s.remove(&key);
                drop(s);
                self.save_sessions();
                return None;
            }
            // (Kept on disk now and then, for a restart.)
            let save = active && now - sess.last_seen > Duration::minutes(5);
            if active {
                sess.last_seen = now;
            }
            let user = sess.user.clone();
            drop(s);
            if save {
                self.save_sessions();
            }
            user
        };
        self.users.reader().iter().find(|u| u.username == name).filter(|u| !u.expired()).cloned()
    }

    pub fn layout(&self, username: &str, device: &str) -> Option<DashboardConfig> {
        self.users.reader().iter().find(|u| u.username == username).and_then(|u| u.layouts.get(device).cloned())
    }

    pub fn set_layout(&self, username: &str, device: &str, d: DashboardConfig) -> Result<()> {
        self.change(username, |u| {
            u.layouts.insert(device.to_string(), d);
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_step_codes_match_the_standard() {
        // RFC 6238, SHA-1 example: time 59 s → 94287082 (6 digits: 287082).
        let key = b"12345678901234567890";
        assert_eq!(totp(key, 59 / 30), 287082);
        assert_eq!(totp(key, 1111111109 / 30), 81804);
        assert_eq!(base32_decode(&base32_encode(key)).unwrap(), key.to_vec());
        assert_eq!(base32_encode(b"foobar"), "MZXW6YTBOI");
    }

    #[test]
    fn signing_in_with_two_step() {
        let dir = std::env::temp_dir().join(format!("nvr-2s-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let u = Users::open(&dir);
        u.setup("sam", "a good password").unwrap();
        let (secret, uri) = u.start_two_step("sam");
        assert!(uri.starts_with("otpauth://totp/GAZE:sam?secret="));
        let key = base32_decode(&secret).unwrap();
        let step = Utc::now().timestamp() / 30;
        let code = |s: i64| format!("{:06}", totp(&key, s as u64));
        let codes = u.finish_two_step("sam", &code(step)).unwrap();
        assert_eq!(codes.len(), 8);
        // The password alone isn't enough any more.
        assert_eq!(u.login("sam", "a good password", None, false, "1.2.3.4").unwrap_err().to_string(), NEED_CODE);
        // The code that turned it on is used up.
        assert!(u.login("sam", "a good password", Some(&code(step)), false, "1.2.3.4").is_err());
        assert!(u.login("sam", "a good password", Some("000000"), false, "1.2.3.4").is_err() || [code(step + 1), code(step + 2)].contains(&"000000".to_string()));
        assert!(u.login("sam", "a good password", Some(&code(step + 1)), false, "1.2.3.5").is_ok());
        // The same code doesn't work twice.
        assert!(u.login("sam", "a good password", Some(&code(step + 1)), false, "1.2.3.6").is_err());
        // A recovery code works once.
        assert!(u.login("sam", "a good password", Some(&codes[0]), false, "1.2.3.7").is_ok());
        assert!(u.login("sam", "a good password", Some(&codes[0]), false, "1.2.3.8").is_err());
        u.stop_two_step("sam").unwrap();
        assert!(u.login("sam", "a good password", None, false, "1.2.3.9").is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wrong_two_step_codes_are_locked_out_even_with_the_right_password() {
        // (Its own name: what is being set up and the last code used are kept by name for the whole
        // program, and `signing_in_with_two_step` runs alongside as "sam".)
        let dir = std::env::temp_dir().join(format!("nvr-2s-lock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let u = Users::open(&dir);
        u.setup("lee", "a good password").unwrap();
        let (secret, _) = u.start_two_step("lee");
        let key = base32_decode(&secret).unwrap();
        let step = Utc::now().timestamp() / 30;
        let code = |s: i64| format!("{:06}", totp(&key, s as u64));
        u.finish_two_step("lee", &code(step)).unwrap();
        let good: Vec<String> = (step - 1..=step + 3).map(code).collect();
        let wrong = (0..1_000_000).map(|i| format!("{i:06}")).find(|c| !good.contains(c)).unwrap();
        // Each try has the right password (which clears the password counters).
        for _ in 0..FREE_TRIES {
            let e = u.login("lee", "a good password", Some(&wrong), false, "198.51.100.7").unwrap_err().to_string();
            assert!(e.contains("isn't right"), "{e}");
        }
        // Locked now: even the right code, from another address, has to wait.
        let e = u.login("lee", "a good password", Some(&code(step + 1)), false, "203.0.113.9").unwrap_err().to_string();
        assert!(e.contains("wait"), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_account_whose_access_ended_cannot_get_in() {
        let dir = std::env::temp_dir().join(format!("nvr-users-expiry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let u = Users::open(&dir);
        u.setup("exp-admin", "a good password").unwrap();
        u.create("exp-guest", "another password", Role::Viewer, vec![]).unwrap();
        let session = u.new_session("exp-guest", false);
        let (_, api) = u.new_token("exp-guest", "script").unwrap();
        // A date still to come: everything works.
        u.set_expiry("exp-guest", Some(Utc::now() + Duration::days(1))).unwrap();
        assert!(u.check("exp-guest", "another password", "10.0.0.9").is_ok());
        assert!(u.session_user(&session).is_some() && u.token_user(&api).is_some());
        // Passed: no sign-in (said only with the right password), sign-ins and tokens stop.
        u.set_expiry("exp-guest", Some(Utc::now() - Duration::minutes(1))).unwrap();
        assert!(u.check("exp-guest", "another password", "10.0.0.9").unwrap_err().to_string().contains("ended"));
        assert!(u.check("exp-guest", "wrong password!", "10.0.0.8").unwrap_err().to_string().contains("wrong"));
        assert!(u.session_user(&session).is_none() && u.token_user(&api).is_none());
        // Cleared: back in, with the same sign-in.
        u.set_expiry("exp-guest", None).unwrap();
        assert!(u.session_user(&session).is_some());
        // The only admin whose access never ends keeps it; with a second one, either may get a date.
        assert!(u.set_expiry("exp-admin", Some(Utc::now() + Duration::days(9))).is_err());
        u.create("exp-admin2", "third password!", Role::Admin, vec![]).unwrap();
        u.set_expiry("exp-admin", Some(Utc::now() + Duration::days(9))).unwrap();
        assert!(u.set_expiry("exp-admin2", Some(Utc::now() + Duration::days(9))).is_err());
        assert!(u.delete("exp-admin2").is_err() && u.update("exp-admin2", Some(Role::Viewer), None, None, None).is_err());
        // Kept across a restart.
        assert!(Users::open(&dir).list().iter().find(|m| m.username == "exp-admin").unwrap().expires.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_password_change_signs_out_and_can_remove_the_tokens() {
        let dir = std::env::temp_dir().join(format!("nvr-users-tokens-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let u = Users::open(&dir);
        u.setup("tok-admin", "a good password").unwrap();
        u.create("tok-other", "another password", Role::Viewer, vec![]).unwrap();
        let session = u.new_session("tok-admin", false);
        let (_, a) = u.new_token("tok-admin", "script").unwrap();
        let (_, b) = u.new_token("tok-admin", "GAZE Windows Notifier (21 Dec 2026)").unwrap();
        let (_, other) = u.new_token("tok-other", "Home Assistant").unwrap();
        // A new password: signed out everywhere, tokens kept (another GAZE may record with one).
        u.update("tok-admin", None, None, Some("a new password"), None).unwrap();
        assert!(u.session_user(&session).is_none());
        assert!(u.token_user(&a).is_some() && u.token_user(&b).is_some());
        // Asked for as well: all of this account's tokens stop; other accounts' work on.
        assert_eq!(u.remove_all_tokens("tok-admin").unwrap(), 2);
        assert!(u.token_user(&a).is_none() && u.token_user(&b).is_none());
        assert!(u.token_user(&other).is_some());
        assert!(u.tokens("tok-admin").is_empty());
        // Kept across a restart.
        assert!(Users::open(&dir).token_user(&a).is_none());
        assert!(u.remove_all_tokens("nobody").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_new_password_swaps_the_sign_in_after_the_slow_part() {
        let dir = std::env::temp_dir().join(format!("nvr-newpw-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let u = Users::open(&dir);
        u.create("vera", "the first one", Role::Admin, vec![]).unwrap();
        let (here, elsewhere) = (u.new_session("vera", true), u.new_session("vera", true));
        // Too short: nothing changes, nobody is signed out.
        assert!(u.new_password("vera", "short").is_err());
        assert!(u.session_user(&here).is_some() && u.check("vera", "the first one", "1.2.3.4").is_ok());
        let new = u.new_password("vera", "the second one").unwrap();
        assert!(u.session_user(&here).is_none() && u.session_user(&elsewhere).is_none());
        assert_eq!(u.session_user(&new).unwrap().username, "vera");
        assert!(u.check("vera", "the first one", "1.2.3.4").is_err() && u.check("vera", "the second one", "1.2.3.4").is_ok());
        // The same after a restart.
        let u = Users::open(&dir);
        assert!(u.session_user(&here).is_none() && u.session_user(&new).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Whatever may end someone's access is told to what is open, and a look at an open video is no activity.
    #[test]
    fn every_change_is_told_and_watching_is_no_activity() {
        let dir = std::env::temp_dir().join(format!("nvr-users-told-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let u = Users::open(&dir);
        u.setup("told-admin", "a good password").unwrap();
        let mut told = u.changes();
        let mut heard = |what: &str| assert!(std::mem::replace(&mut told, u.changes()).has_changed().unwrap(), "{what} isn't told");
        u.create("told", "another password", Role::Viewer, vec![]).unwrap();
        heard("a new account");
        let t = u.new_session("told", false);
        heard("a sign-in");
        let (id, _) = u.new_token("told", "script").unwrap();
        heard("a token");
        u.remove_token("told", &id).unwrap();
        heard("a token removed");
        u.remove_all_tokens("told").unwrap();
        heard("all tokens removed");
        u.update("told", Some(Role::Operator), None, None, None).unwrap();
        heard("a role");
        u.set_expiry("told", Some(Utc::now() + Duration::days(1))).unwrap();
        heard("a last day");
        u.logout(&t);
        heard("a sign-out");
        u.import(&u.export(true), None).unwrap();
        heard("accounts from a backup");
        // The account that imports keeps its own password when asked to; without that, the backup's comes back.
        let old = u.export(true);
        u.new_password("told", "a newer password").unwrap();
        u.import(&old, Some("Told")).unwrap();
        assert!(u.check("told", "a newer password", "192.0.2.1").is_ok());
        u.import(&old, None).unwrap();
        assert!(u.check("told", "another password", "192.0.2.1").is_ok());
        heard("a password from a backup");
        // The accounts file can't be written: the change counts, so it is told.
        std::fs::remove_file(&u.file).unwrap();
        std::fs::create_dir_all(u.file.join("in the way")).unwrap();
        assert!(u.update("told", None, Some(vec!["front".into()]), None, None).is_err());
        heard("a change that couldn't be kept");
        assert_eq!(u.list().iter().find(|m| m.username == "told").unwrap().cameras, ["front"]);

        // An administrator is signed out after 5 minutes with no activity: looking at what is open isn't any.
        let t = u.new_session("told-admin", false);
        let seen = |ago: i64| u.sessions.locked().get_mut(&digest(&t)).map(|s| s.last_seen = Utc::now() - Duration::minutes(ago));
        let last = || u.sessions.locked().get(&digest(&t)).map(|s| (Utc::now() - s.last_seen).num_minutes());
        seen(4);
        assert!(u.session_still(&t).is_some());
        assert_eq!(last(), Some(4), "watching kept the sign-in going");
        assert!(u.session_user(&t).is_some());
        assert_eq!(last(), Some(0));
        seen(6);
        heard("the sign-ins above");
        assert!(u.session_still(&t).is_none(), "forgotten for longer than allowed");
        heard("a sign-in that ended for want of activity");
        assert!(last().is_none() && u.session_user(&t).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_damaged_accounts_file_never_opens_setup_to_everyone() {
        let dir = std::env::temp_dir().join(format!("nvr-users-damaged-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("users.json");
        let u = Users::open(&dir);
        u.setup("boss", "password-1").unwrap();
        u.create("kid", "password-2", Role::Viewer, vec![]).unwrap();
        drop(u);
        let whole = std::fs::read(&file).unwrap();
        // Cut short, as after a power cut: the last good copy is used and put back.
        std::fs::write(&file, &whole[..whole.len() / 2]).unwrap();
        let u = Users::open(&dir);
        assert!(!u.setup_needed() && !u.damaged());
        assert_eq!(u.list().len(), 2);
        assert_eq!(std::fs::read(&file).unwrap(), whole, "put back");
        let kept = || std::fs::read_dir(&dir).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("users.json.unreadable-")).count();
        assert_eq!(kept(), 1, "the damaged file is kept aside");
        drop(u);
        // No good copy either: nobody can sign in, nobody may set up from
        // elsewhere, and nothing is written over.
        std::fs::write(&file, b"{").unwrap();
        std::fs::write(dir.join("users.json.good"), b"").unwrap();
        let u = Users::open(&dir);
        assert!(u.damaged() && !u.setup_needed());
        assert!(u.login("boss", "password-1", None, false, "1.2.3.4").is_err());
        assert!(u.setup("stranger", "password-3").is_err());
        assert_eq!(std::fs::read(&file).unwrap(), b"{", "not written over");
        assert_eq!(kept(), 2);
        // On the computer GAZE runs on, a new admin account can be made, with
        // the code written next to the accounts file (where the address alone
        // could be a reverse proxy's).
        let text = std::fs::read_to_string(reset_code_file(&dir)).unwrap();
        let code = text.lines().map(str::trim).find(|l| l.len() == 10 && l.chars().all(|c| c.is_ascii_alphanumeric())).unwrap().to_string();
        assert!(u.setup_on_this_computer("owner", "password-4", None).is_err());
        if code != "ABCDEFGHJK" {
            assert!(u.setup_on_this_computer("owner", "password-4", Some("ABCDEFGHJK")).is_err());
        }
        let t = u.setup_on_this_computer("owner", "password-4", Some(&format!(" {} ", code.to_lowercase()))).unwrap();
        assert!(!reset_code_file(&dir).exists(), "the code is used up");
        assert_eq!(u.session_user(&t).unwrap().role, Role::Admin);
        assert!(!u.damaged() && u.setup("stranger", "password-3").is_err());
        drop(u);
        // A missing file is still a first start.
        std::fs::remove_file(&file).unwrap();
        std::fs::remove_file(dir.join("users.json.good")).unwrap();
        assert!(Users::open(&dir).setup_needed());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn everyone_may_confirm_faces_unless_switched_off() {
        // Accounts saved before the permission existed: on.
        let old: User = serde_json::from_str(r#"{"username":"kid","hash":"x","role":"viewer"}"#).unwrap();
        assert!(old.faces && old.may_confirm_faces());
        let dir = std::env::temp_dir().join(format!("nvr-users-faces-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let u = Users::open(&dir);
        u.setup("boss", "password-1").unwrap();
        u.create("kid", "password-2", Role::Viewer, vec![]).unwrap();
        let me = |n: &str| u.list().into_iter().find(|m| m.username == n).unwrap();
        assert!(me("kid").faces, "new accounts: on");
        u.update("kid", None, None, None, Some(false)).unwrap();
        assert!(!me("kid").faces);
        u.update("boss", None, None, None, Some(false)).unwrap();
        assert!(me("boss").faces, "admins always may");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn accounts_and_sessions() {
        let dir = std::env::temp_dir().join(format!("nvr-users-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let u = Users::open(&dir);
        assert!(u.setup_needed());
        assert!(u.setup("Boss", "short").is_err(), "passwords need 8 characters");
        let t = u.setup("Boss", "secret12").unwrap();
        assert_eq!(u.session_user(&t).unwrap().role, Role::Admin);
        assert!(u.setup("x", "secret12").is_err());
        u.create("kid", "secret23", Role::Viewer, vec!["front".into()]).unwrap();
        assert!(u.login("kid", "nope", None, false, "1.2.3.4").is_err());
        let t2 = u.login("KID", "secret23", None, false, "1.2.3.4").unwrap();
        let kid = u.session_user(&t2).unwrap();
        assert!(kid.can_see("front") && !kid.can_see("back"));
        assert!(u.delete("Boss").is_err(), "last admin stays");
        // Survives a restart; the file holds no usable tokens.
        let file = std::fs::read_to_string(dir.join("sessions.json")).unwrap();
        assert!(!file.contains(&t2), "only token digests are stored");
        let u2 = Users::open(&dir);
        assert_eq!(u2.session_user(&t2).unwrap().username, "kid");
        u2.update("kid", None, None, Some("newpass1"), None).unwrap();
        assert!(u2.session_user(&t2).is_none(), "password change signs out");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_ipv6_guesser_cannot_dodge_the_lockout_by_changing_address() {
        let dir = std::env::temp_dir().join(format!("nvr-users-v6-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let u = Users::open(&dir);
        u.setup("admin", "right-pass").unwrap();
        // Different names (so no name is locked), many addresses in one /64.
        for i in 0..FREE_TRIES {
            let from = format!("2001:db8:1:2:{:x}::{:x}", i + 1, i + 7);
            assert!(u.check(&format!("n{i}"), "x", &from).unwrap_err().to_string().contains("wrong"));
        }
        let e = u.check("another", "x", "2001:db8:1:2:ffff::1").unwrap_err().to_string();
        assert!(e.contains("wait"), "{e}");
        // Another /64 is another visitor; an IPv4 address is itself.
        assert!(u.check("another", "x", "2001:db8:1:3::1").unwrap_err().to_string().contains("wrong"));
        assert_eq!(ip_bucket("198.51.100.4"), "198.51.100.4");
        assert_eq!(ip_bucket("not-an-ip"), "not-an-ip");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn guessing_is_locked_out() {
        let dir = std::env::temp_dir().join(format!("nvr-users-lock-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let u = Users::open(&dir);
        u.setup("admin", "right-pass").unwrap();
        for _ in 0..FREE_TRIES {
            assert!(u.check("admin", "wrong", "9.9.9.9").unwrap_err().to_string().contains("wrong"));
        }
        // Locked: even the right password is refused for now…
        assert!(u.check("admin", "right-pass", "9.9.9.9").unwrap_err().to_string().contains("wait"));
        // …and the address is locked for other names too.
        assert!(u.check("someone", "x", "9.9.9.9").unwrap_err().to_string().contains("wait"));
        assert_eq!(lockout(5), Duration::seconds(30));
        assert_eq!(lockout(7), Duration::seconds(120));
        assert_eq!(lockout(50), Duration::seconds(900));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
