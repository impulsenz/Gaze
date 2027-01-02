//! Who may do what. Every request comes through `auth`: signed in (or with a token or a private link), allowed for the
//! account's role (`allowed`), and for a camera the account may see (`camera_in_path`, `camera_denied`, `visible`).
//! Also: the security headers, and https only.

use super::*;

// ---------- https only, and the headers ----------

/// GAZE is opened on its secure (https) address. On the plain (http) port,
/// a request from another device is sent to the same address on the https
/// port, so passwords and video never cross the network unencrypted. This
/// computer itself is still answered there (the watchdog's check, a tunnel
/// or proxy running here), and so is everyone while https isn't working (a
/// certificate or port problem): nobody is locked out.
pub async fn https_only(req: Request, next: Next) -> Response {
    let st = crate::tls::status();
    let peer = req.extensions().get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip());
    if plain_http_answers(peer, st.on) {
        return next.run(req).await;
    }
    let host = req.headers().get(header::HOST).and_then(|h| h.to_str().ok());
    match https_location(host, st.port, req.uri()) {
        // Temporary: browsers don't remember it, in case https stops working.
        Some(to) => Response::builder()
            .status(StatusCode::TEMPORARY_REDIRECT)
            .header(header::LOCATION, to)
            .header(header::CACHE_CONTROL, "no-store")
            .body(Body::empty())
            .unwrap_or_else(|_| err(StatusCode::BAD_REQUEST, "open GAZE on its https address")),
        None => err(StatusCode::BAD_REQUEST, "open GAZE on its https address"),
    }
}

/// Whether the plain (http) port answers this request itself: one from this
/// computer, or any while https isn't working.
pub(super) fn plain_http_answers(peer: Option<std::net::IpAddr>, https_on: bool) -> bool {
    !https_on || peer.is_none_or(|ip| ip.to_canonical().is_loopback())
}

/// `https://<the name or address asked for>:<port><path and query>`; None
/// for a missing or odd host.
pub(super) fn https_location(host: Option<&str>, port: u16, uri: &axum::http::Uri) -> Option<String> {
    let host = host?.trim();
    // After the name: nothing, or the port it was asked on (":8080").
    let port_ok = |p: &str| p.is_empty() || p.strip_prefix(':').is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()));
    let name = if let Some(rest) = host.strip_prefix('[') {
        // An IPv6 address: "[fe80::1]:8080".
        let (ip, after) = rest.split_once(']')?;
        (!ip.is_empty() && ip.chars().all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.') && port_ok(after)).then(|| format!("[{ip}]"))?
    } else {
        let (n, after) = host.find(':').map_or((host, ""), |i| host.split_at(i));
        (!n.is_empty() && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-') && port_ok(after)).then(|| n.to_string())?
    };
    let path = uri.path_and_query().map(|p| p.as_str()).filter(|p| p.starts_with('/')).unwrap_or("/");
    Some(if port == 443 { format!("https://{name}{path}") } else { format!("https://{name}:{port}{path}") })
}

/// The page's content security policy: scripts only from GAZE itself (the
/// one small inline script in index.html — the day/night colours, set before
/// anything is drawn — is allowed by its fingerprint, worked out from the
/// page itself, so editing it can't break the page), no inline handlers, no
/// plugins, no framing. Pictures may come from anywhere over http(s): the
/// floor plan's map tiles come straight from the imagery provider the user
/// chose (any tile server). `blob:` scripts and workers: the video player's
/// worker and the talk-back microphone's audio worklet are made in the page.
/// The address search on the plan asks OpenStreetMap's Nominatim directly.
static CSP: std::sync::LazyLock<HeaderValue> = std::sync::LazyLock::new(|| {
    let page = include_str!("../../static/index.html");
    let hashes: String = page
        .split("<script>")
        .skip(1)
        .filter_map(|x| x.split("</script>").next())
        .map(|code| {
            use base64::Engine;
            use sha2::Digest;
            format!(" 'sha256-{}'", base64::engine::general_purpose::STANDARD.encode(sha2::Sha256::digest(code.as_bytes())))
        })
        .collect();
    let policy = format!(
        "default-src 'self'; script-src 'self' blob:{hashes}; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob: http: https:; media-src 'self' blob:; \
         connect-src 'self' ws: wss: https://nominatim.openstreetmap.org; worker-src 'self' blob:; font-src 'self' data:; object-src 'none'; base-uri 'self'; \
         form-action 'self'; frame-ancestors 'none'"
    );
    HeaderValue::from_str(&policy).expect("valid header")
});

/// Security headers on every answer.
fn harden(mut r: Response) -> Response {
    let h = r.headers_mut();
    h.insert("content-security-policy", CSP.clone());
    h.insert("permissions-policy", HeaderValue::from_static("camera=(), geolocation=(), payment=(), usb=(), microphone=(self)"));
    h.insert("x-frame-options", HeaderValue::from_static("DENY"));
    h.insert("x-content-type-options", HeaderValue::from_static("nosniff"));
    h.insert("referrer-policy", HeaderValue::from_static("same-origin"));
    r
}

// ---------- who asks ----------

/// The signed-in user, put on each request by the sign-in check.
#[derive(Clone)]
pub struct CurrentUser(pub Arc<crate::users::User>);

impl std::ops::Deref for CurrentUser {
    type Target = crate::users::User;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// Who asks: the signed-in user (None: opened by a link with its own key, or sign-in is off).
pub(super) type Viewer = Option<Extension<CurrentUser>>;

/// An administrator's own password, asked for again before accounts are made, changed or deleted: an administrator's
/// session that somebody else got hold of must not make a way in that outlasts it.
pub(super) struct Admin {
    pub(super) name: String,
    pub(super) addr: SocketAddr,
    pub(super) headers: HeaderMap,
}

impl axum::extract::FromRequestParts<Arc<Manager>> for Admin {
    type Rejection = Response;
    async fn from_request_parts(p: &mut axum::http::request::Parts, _: &Arc<Manager>) -> Result<Self, Response> {
        let user = p.extensions.get::<CurrentUser>().map(|u| u.username.clone());
        let addr = p.extensions.get::<ConnectInfo<SocketAddr>>().map(|a| a.0);
        match user.zip(addr) {
            Some((name, addr)) => Ok(Admin { name, addr, headers: p.headers.clone() }),
            None => Err(err(StatusCode::UNAUTHORIZED, "sign in first")),
        }
    }
}

impl Admin {
    pub(super) async fn password_again(&self, m: &Arc<Manager>, password: &str) -> Result<(), Response> {
        password_again(m, self.addr, &self.headers, &self.name, password, "that isn't your password").await
    }
}

const COOKIE: &str = "gaze_session";

/// The sign-in cookie on the secure (https) address. Browsers share
/// cookies between ports, and a secure-only cookie would stop signing in on
/// the plain address: the two keep their own.
const COOKIE_SECURE: &str = "gaze_session_s";

pub(super) fn session_token(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .filter(|(k, _)| *k == if secure_request(headers) { COOKIE_SECURE } else { COOKIE })
        .map(|(_, v)| v.to_string())
        .next()
}

/// Came in on GAZE's own https port.
pub(super) fn secure_request(headers: &HeaderMap) -> bool {
    headers.contains_key("x-gaze-https")
}

/// Reached over HTTPS: GAZE's own, or that of a proxy (e.g. `tailscale serve`).
pub(super) fn https(headers: &HeaderMap) -> bool {
    secure_request(headers) || headers.get("x-forwarded-proto").and_then(|v| v.to_str().ok()).is_some_and(|v| v.eq_ignore_ascii_case("https"))
}

pub(super) fn session_cookie(token: &str, remember: bool, secure: bool) -> HeaderValue {
    let age = if remember { format!("; Max-Age={}", crate::users::remember_days() as u64 * 86400) } else { String::new() };
    let sec = if secure { "; Secure" } else { "" };
    HeaderValue::from_str(&format!("{}={token}; Path=/; HttpOnly; SameSite=Lax{age}{sec}", if secure { COOKIE_SECURE } else { COOKIE })).unwrap()
}

/// The address a request comes from (the real one behind a proxy on this
/// computer, such as `tailscale serve`). Only a proxy on this computer is
/// believed, and then the **last** address it wrote: a proxy that adds to
/// `X-Forwarded-For` puts the address it saw at the end, while everything
/// before it is whatever the visitor sent (so the first can be made up to
/// dodge the sign-in lock-out).
pub(super) fn client_ip(addr: SocketAddr, headers: &HeaderMap) -> std::net::IpAddr {
    let ip = addr.ip();
    if ip.is_loopback()
        && let Some(f) = headers.get_all("x-forwarded-for").iter().next_back().and_then(|v| v.to_str().ok()).and_then(|v| v.rsplit(',').next()).and_then(|v| v.trim().parse().ok())
    {
        return f;
    }
    ip
}

/// Who is asking: their account name ("" with sign-in off) and whether they're an administrator.
pub(super) fn who(user: &Viewer) -> (String, bool) {
    match user {
        Some(u) => (u.username.clone(), u.role == crate::users::Role::Admin),
        None => (String::new(), true),
    }
}

// ---------- what the account may ----------

/// Camera id in a path like /api/cameras/{id}/…, /media/{id}/…, /live/{id}/….
pub(super) fn camera_in_path(path: &str) -> Option<&str> {
    let mut parts = path.trim_start_matches('/').split('/');
    match (parts.next()?, parts.next()?) {
        ("api", "cameras" | "scrub" | "hls" | "hls-file") => parts.next(),
        ("media" | "live" | "snapshot", id) => Some(id),
        _ => None,
    }
}

/// Confirming and correcting who a face is, from an alert or Review faces:
/// teach the face (`/api/known/{id}/learn`, also "none" / "discard"), name
/// a new person for it. Allowed to any account with `User::faces` (on by
/// default), whatever its role; `known_learn` still checks the camera.
pub(super) fn faces_path(method: &Method, path: &str) -> bool {
    method == Method::POST && ((path.starts_with("/api/known/") && path.ends_with("/learn") && path.matches('/').count() == 4) || path == "/api/known")
}

/// All that a token made for Home Assistant is good for: what the GAZE integration asks for. Nothing here changes a setting
/// or deletes anything, so somebody who gets hold of Home Assistant's copy can't either. (`/api/home/ws` takes what an
/// automation may do: the siren, speaking, moving a camera, private, Home / Away / Night.)
pub(super) const HOME: [&str; 9] =
    ["/api/home/ws", "/api/live/boxes", "/api/status", "/api/streams", "/api/recordings", "/overview.jpg", "/overview.mjpeg", "/live/*/frame.jpg", "/media/**"];

/// Whether `path` is one of the addresses a `READS` entry stands for.
pub(super) fn route_matches(pattern: &str, path: &str) -> bool {
    let (pattern, below) = match pattern.strip_suffix("/**") {
        Some(p) => (p, true),
        None => (pattern, false),
    };
    let mut want = pattern.split('/');
    let mut have = path.split('/');
    loop {
        match (want.next(), have.next()) {
            (None, None) => return true,
            (None, Some(_)) => return below,
            (Some(_), None) => return false,
            (Some(w), Some(h)) if w == "*" && !h.is_empty() || w == h => {}
            _ => return false,
        }
    }
}

/// Settings, camera connection details and accounts: admin only (read or
/// changed).
pub(super) fn admin_path(path: &str) -> bool {
    const ADMIN_ONLY: &[&str] = &[
        "/api/settings",
        "/api/config/",
        "/api/users",
        "/api/fs",
        "/api/probe",
        "/api/camera-check",
        "/api/camera-find",
        "/api/preview",
        "/api/hw-test",
        "/api/ai/",
        "/api/cloud/",
        "/api/watchdog",
        "/api/home/",
        "/api/uninstall",
        "/api/ptz/test",
        "/api/maintenance",
        "/api/notify",
        "/api/talk-test",
        "/api/tts/",
        "/api/update",
        "/api/logs",
        "/api/system",
        "/api/where",
        "/api/jobs/",
        "/api/https",
        "/api/modes",
        "/api/presence",
        "/api/safe-mode",
        "/api/webhooks",
        "/api/overview",
        "/api/streams",
        "/api/smart",
        "/api/storage",
        "/api/remotes",
        "/api/things",
    ];
    ADMIN_ONLY.iter().any(|p| path.starts_with(p))
        || path == "/api/cameras"
        || path.ends_with("/device")
        || path.contains("/device/")
        || path.contains("/package-empty")
        || (path.starts_with("/api/cameras/") && path.ends_with("/log"))
}

/// What accounts that aren't administrators may read: everything else read
/// is for administrators, so a new route is admin-only until it's listed
/// here. Each was checked to show a restricted account only its own
/// cameras: the address names the camera (`camera_in_path`), the handler
/// filters (`visible`), or it carries no camera data. `*` stands for one
/// part of the address; `/**` at the end for the address itself and
/// anything below it. (The page's own files and the sign-in are open.)
pub(super) const READS: &[&str] = &[
    "/settings-index.json",
    "/camera-brands.json",
    // The account itself, its tokens and GAZE Windows Notifier.
    "/api/auth/**",
    "/api/desktop/**",
    // Filtered to the account's cameras by their handlers.
    "/api/status",
    "/api/monitor/**",
    "/api/usage/**",
    "/api/activity",
    "/api/recordings",
    // How an alert's ☁ backup is going: refused for viewers (the /backup
    // rule in `allowed`), the camera checked by the camera-in-path rule.
    "/api/cameras/*/events/*/backup",
    "/api/timeline",
    "/api/calendar",
    "/api/search/**",
    "/api/stats",
    "/api/heatmaps",
    "/api/summaries",
    "/api/plan/**",
    "/api/states/**",
    "/api/archive/**",
    "/api/jobs",
    "/api/sound",
    "/api/live/**",
    "/api/export/**",
    "/api/downloads/**",
    "/api/cases/**",
    "/api/timelapse-export",
    "/api/longlapse/**",
    "/overview.jpg",
    "/overview.mjpeg",
    // People and vehicles GAZE knows (naming faces in alerts).
    "/api/known/**",
    "/api/known-inbox",
    "/api/faces",
    "/api/whatsnew",
    // One camera, named in the address (`camera_in_path` checks it).
    "/api/cameras/*/synopsis/**",
    "/api/cameras/*/package-status",
    "/api/cameras/*/parcel-history",
    "/api/cameras/*/motion",
    "/api/cameras/*/boxes",
    "/api/cameras/*/ptz/presets",
    "/api/cameras/*/ptz/patrol",
    "/api/cameras/*/talk",
    "/api/scrub/**",
    "/api/hls/**",
    "/api/hls-file/**",
    "/media/**",
    "/live/**",
    "/snapshot/**",
];

/// What a role may change (everything else that isn't a read needs admin).
pub(super) fn allowed(role: crate::users::Role, method: &Method, path: &str) -> bool {
    use crate::users::Role::*;
    if role == Admin {
        return true;
    }
    let read = method == Method::GET || method == Method::HEAD;
    if admin_path(path) {
        return false;
    }
    // A browser telling how playing recordings went (logged): anyone.
    if path == "/api/playback-report" {
        return true;
    }
    // Sharing an alert (email through GAZE's account, the cloud folder): not for viewers.
    if path.starts_with("/api/share/") {
        return role != Viewer;
    }
    // Looking at an alert again for faces and plates, or backing it up to the
    // cloud now: not for viewers.
    if path.starts_with("/api/cameras/") && (path.ends_with("/look-again") || path.ends_with("/backup")) {
        return role != Viewer;
    }
    // Talking through a camera's speaker: not for viewers.
    if path.ends_with("/talk") || path.ends_with("/say") || path.ends_with("/say/ready") || path.ends_with("/siren") || path.ends_with("/siren/stop") {
        return role != Viewer;
    }
    // Keys for other programs, such as Home Assistant: administrators make them.
    if path == "/api/auth/tokens" && !read {
        return false;
    }
    if read {
        return READS.iter().any(|r| route_matches(r, path));
    }
    // Changes anyone signed in may make.
    if path.starts_with("/api/alerts/") || path == "/api/dashboard" || path.starts_with("/api/auth/") || path == "/api/export" {
        return true;
    }
    // Asking a learned state to look now (it changes nothing).
    if path.starts_with("/api/states/") && path.ends_with("/check") {
        return true;
    }
    // Operators may keep evidence: make cases and add to them (deleting a
    // case or an item, and unprotecting, is for administrators).
    if role == Operator && path.starts_with("/api/cases") && method != Method::DELETE {
        return true;
    }
    // Deleting a kept download: the handler checks it is the account's own (or it's an administrator).
    if path.starts_with("/api/downloads/") && method == Method::DELETE {
        return true;
    }
    // Exporting a case (made in the background; the password isn't in the address): anyone who may read it.
    if path.starts_with("/api/cases/") && (path.ends_with("/export") || path == "/api/cases/export") {
        return true;
    }
    // Operators: move cameras, pause recording, switch Home / Away / Night.
    // Deleting footage (alerts, clips, recordings) is for administrators only.
    role == Operator
        && (path.contains("/ptz/")
            || path == "/api/mode"
            || path.ends_with("/snooze")
            || path.ends_with("/synopsis")
            || path == "/api/summaries/make"
            || path.ends_with("/pause")
            || path.ends_with("/private")
            || path.ends_with("/resume"))
}

/// Same-origin check: a change (or a live connection) must come from GAZE's
/// own page, not from another website open in the same browser.
pub(super) fn foreign_origin(req: &Request) -> bool {
    let h = req.headers();
    let upgrade = h.get(header::UPGRADE).is_some();
    let read = matches!(*req.method(), Method::GET | Method::HEAD);
    if read && !upgrade {
        return false;
    }
    let Some(origin) = h.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
        return false; // not a browser (curl, scripts with a session)
    };
    let Some((scheme, origin_host)) = origin.split_once("://") else {
        return true;
    };
    // HTTP/2 (https) gives the address in the request line, not a Host header.
    let host = h
        .get("x-forwarded-host")
        .or_else(|| h.get(header::HOST))
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .or_else(|| req.uri().authority().map(|a| a.to_string()))
        .unwrap_or_default();
    origin == "null" || authority(origin_host, scheme) != authority(&host, scheme)
}

/// "host:port" in lower case, without the scheme's default port. The port
/// counts: another program's page on another port of the same computer is
/// the same "site" to the browser (its SameSite cookies don't stop it), but
/// it isn't GAZE.
fn authority(a: &str, scheme: &str) -> String {
    let a = a.trim().trim_end_matches('/').to_ascii_lowercase();
    let default = if scheme.eq_ignore_ascii_case("https") { ":443" } else { ":80" };
    a.strip_suffix(default).map(str::to_string).unwrap_or(a)
}

pub(super) async fn auth(State(m): App, req: Request, next: Next) -> Response {
    let t = Instant::now();
    let asked = format!("{} {}", req.method(), req.uri().path());
    let from = req.extensions().get::<ConnectInfo<SocketAddr>>().map(|a| client_ip(a.0, req.headers()));
    let res = if foreign_origin(&req) { err(StatusCode::FORBIDDEN, "requests from other websites are not allowed") } else { check_access(m, req, next).await };
    note_failure(&asked, from, t.elapsed(), &res);
    harden(res)
}

/// What a request came in with.
#[derive(Clone)]
pub(super) enum Way {
    /// The key of a private link.
    Link(String),
    /// An API token.
    Token(String),
    /// A sign-in (the browser's cookie).
    Session(String),
}

/// How a request got in, put on each one by the sign-in check. Whatever stays open (live video and sound, talking,
/// the page's status) was let in once, when it was opened: this asks again, so that it ends when its access does —
/// signed out, a new password, the account deleted or past its last day, a role or cameras taken away, the API token
/// removed, the private link renewed.
#[derive(Clone)]
pub(super) struct Access {
    m: Arc<Manager>,
    way: Way,
    method: Method,
    path: String,
    /// The account as it was then (none: a private link).
    user: Option<Arc<crate::users::User>>,
}

impl Access {
    pub(super) fn account(&self) -> Option<Arc<crate::users::User>> {
        self.user.clone()
    }

    /// The API token it came with, if it did.
    pub(super) fn token(&self) -> Option<&str> {
        match &self.way {
            Way::Token(t) => Some(t),
            _ => None,
        }
    }

    /// Would it be let in now, with the same rights?
    fn holds(&self) -> bool {
        still_holds(&self.m.users, &self.m.data_dir, &self.way, &self.method, &self.path, self.user.as_deref())
    }

    /// Returns when the access is over: it is looked at again at every change to accounts, sign-ins, tokens and
    /// links, and every 20 s for what ends by the clock (an account's last day, a sign-in with no activity).
    pub(super) async fn ended(self) {
        let mut changes = self.m.users.changes();
        while self.holds() {
            tokio::select! {
                _ = changes.changed() => {}
                _ = tokio::time::sleep(Duration::from_secs(20)) => {}
            }
        }
        let who = self.user.as_ref().map_or("a private link".to_string(), |u| format!("{:?}", u.username));
        tracing::debug!(target: "access", "{} was open for {who} and is closed: its access ended or changed", self.path);
    }
}

async fn check_access(m: Arc<Manager>, mut req: Request, next: Next) -> Response {
    let path = req.uri().path().to_string();
    // The page itself, its pictures and the sign-in API are open: the page
    // shows the sign-in (or first-time setup) screen.
    let open = matches!(
        path.as_str(),
        "/" | "/app.js"
            | "/scene.js"
            | "/hls.min.js"
            | "/app.css"
            | "/icon.png"
            | "/favicon.png"
            | "/manifest.webmanifest"
            | "/api/snooze"
            | "/sw.js"
            | "/icon-192.png"
            | "/icon-512.png"
            | "/icon-maskable.png"
            | "/api/auth/state"
            | "/api/auth/login"
            | "/api/auth/setup"
            | "/api/auth/wipe"
    );
    if open {
        return next.run(req).await;
    }
    // A private link (its key opens one address and nothing else), an API token (scripts, Home Assistant, another
    // GAZE: "Authorization: Bearer gaze_…"), or a signed-in browser.
    let link = req.uri().query().and_then(|q| q.split('&').find_map(|kv| kv.strip_prefix("k="))).filter(|k| link_opens(&m.data_dir, &path, k));
    let bearer = req.headers().get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer "));
    let (way, user) = if let Some(k) = link {
        (Way::Link(k.to_string()), None)
    } else {
        let (way, user) = match bearer {
            Some(t) => (Way::Token(t.to_string()), m.users.token_user(t)),
            None => match session_token(req.headers()) {
                Some(t) => (Way::Session(t.clone()), m.users.session_user(&t)),
                None => return err(StatusCode::UNAUTHORIZED, "please sign in"),
            },
        };
        let Some(user) = user else {
            return err(StatusCode::UNAUTHORIZED, "please sign in");
        };
        if let Err(why) = may(&user, req.method(), &path) {
            return err(StatusCode::FORBIDDEN, why);
        }
        (way, Some(Arc::new(user)))
    };
    if let Some(u) = &user {
        req.extensions_mut().insert(CurrentUser(u.clone()));
    }
    let access = Access { m, way, method: req.method().clone(), path, user };
    req.extensions_mut().insert(access.clone());
    let res = next.run(req).await;
    if res.status().is_success() && goes_on(&access.path) {
        use futures_util::StreamExt;
        return res.map(|b| Body::from_stream(b.into_data_stream().take_until(access.ended())));
    }
    res
}

/// Whether a private link's key opens this address: the overview's key the overview, a camera's own key its picture.
fn link_opens(data_dir: &std::path::Path, path: &str, key: &str) -> bool {
    if path == "/overview.jpg" || path == "/overview.mjpeg" {
        return crate::overview::key_ok(data_dir, key);
    }
    path.strip_prefix("/live/").and_then(|rest| rest.split_once('/')).is_some_and(|(cam, what)| match what {
        "stream.mjpeg" | "frame.jpg" => crate::overview::camera_key_ok(data_dir, cam, key),
        "stream.ts" => crate::overview::camera_key_ok(data_dir, &format!("rtsp|{cam}"), key),
        _ => false,
    })
}

/// Whether an account may ask for this: what its role allows, on a camera it can see.
fn may(user: &crate::users::User, method: &Method, path: &str) -> Result<(), &'static str> {
    if user.only_home && !(method == Method::GET && HOME.iter().any(|r| route_matches(r, path))) {
        return Err("this token was made for Home Assistant only");
    }
    if !allowed(user.role, method, path) && !(user.may_confirm_faces() && faces_path(method, path)) {
        return Err("your account isn't allowed to do this — ask the admin");
    }
    if camera_in_path(path).is_some_and(|cam| !user.can_see(cam)) {
        return Err("your account can't see this camera");
    }
    Ok(())
}

/// Answers that go on for as long as someone watches or listens: `check_access` ends them with the access they were
/// opened with (the live WebSockets do it themselves, see `Access::ended`). Downloads and videos being made aren't
/// here: they end by themselves, and hours of one aren't lost because its owner was signed out meanwhile.
pub(super) fn goes_on(path: &str) -> bool {
    path == "/overview.mjpeg"
        || path.starts_with("/api/preview/")
        || (path.starts_with("/live/") && ["/stream.mjpeg", "/stream.mp4", "/stream.ts", "/audio.mp3"].iter().any(|x| path.ends_with(x)))
}

/// See `Access::holds`; `then`: the account as it was when this was opened.
pub(super) fn still_holds(users: &crate::users::Users, data_dir: &std::path::Path, way: &Way, method: &Method, path: &str, then: Option<&crate::users::User>) -> bool {
    let now = match way {
        Way::Link(k) => return link_opens(data_dir, path, k),
        Way::Token(t) => users.token_user(t),
        Way::Session(t) => users.session_still(t),
    };
    let (Some(now), Some(then)) = (now, then) else { return false };
    // One camera's video goes on while the account may see that camera (another GAZE may be recording from it).
    // What shows several took the account's rights when it was opened: it starts anew with the new ones.
    let same = now.role == then.role && now.cameras == then.cameras;
    may(&now, method, path).is_ok() && (same || camera_in_path(path).is_some())
}

/// The one place that decides whether an account may use a camera by id:
/// `Some(403 response)` when a restricted account can't see it, `None` when
/// it may (no restriction, or the camera is in its list). Handlers that take
/// a camera call this first (see docs/SECURITY-CHECKLIST.md).
pub(super) fn camera_denied(user: &Viewer, camera: &str) -> Option<Response> {
    if !sees(&visible(user), camera) {
        return Some(err(StatusCode::FORBIDDEN, "your account can't see this camera"));
    }
    None
}

/// Cameras the signed-in user may see (None = all).
pub(super) fn visible(user: &Viewer) -> Option<Vec<String>> {
    user.as_ref().map(|u| u.cameras.clone()).filter(|c| !c.is_empty())
}
