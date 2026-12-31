//! Signing in, the password, two-step sign-in, API tokens, and the accounts.

use super::*;

// ---------- signing in ----------

pub(super) async fn auth_state(State(m): App, ConnectInfo(addr): ConnectInfo<SocketAddr>, headers: HeaderMap) -> Response {
    let me = session_token(&headers).and_then(|t| m.users.session_user(&t)).map(|u| crate::users::Me {
        two_step: u.two_step(),
        faces: u.may_confirm_faces(),
        expires: u.expires,
        username: u.username,
        role: u.role,
        cameras: u.cameras,
    });
    // A damaged accounts file (no good copy): a new admin account may only be
    // made on the computer GAZE runs on; everyone else sees why nobody can sign in.
    let damaged = m.users.damaged();
    let setup = m.users.setup_needed() || (damaged && client_ip(addr, &headers).is_loopback());
    // (Where to find the code that making it needs.)
    let code_file = damaged.then(|| crate::users::reset_code_file(&m.data_dir).display().to_string());
    Json(json!({ "setup_needed": setup, "accounts_damaged": damaged, "code_file": if setup { code_file } else { None }, "user": me, "name": m.config().server.name, "idle_minutes": me.as_ref().map_or_else(crate::users::idle_minutes, |u| crate::users::idle_minutes_for(u.role)) })).into_response()
}

#[derive(Deserialize)]
pub(super) struct LoginReq {
    username: String,
    password: String,
    /// The code from the authenticator app (two-step sign-in).
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    remember: bool,
}

pub(super) async fn auth_setup(State(m): App, ConnectInfo(addr): ConnectInfo<SocketAddr>, headers: HeaderMap, Json(r): Json<LoginReq>) -> Response {
    let m2 = m.clone();
    let (u, p, code) = (r.username.clone(), r.password.clone(), r.code.clone());
    let here = client_ip(addr, &headers).is_loopback();
    let after_damage = m.users.damaged();
    // (After damage, also the code GAZE wrote next to the accounts file: users::reset_code_file.)
    let res = check_password_blocking(move || if here { m2.users.setup_on_this_computer(&u, &p, code.as_deref()) } else { m2.users.setup(&u, &p) }).await;
    match res.unwrap_or_else(|| Err(anyhow::anyhow!("busy, try again"))) {
        Ok(t) => {
            if after_damage {
                tracing::warn!(target: "access", "admin account {:?} made on this computer after the accounts file was found damaged", r.username.trim());
            }
            tracing::info!(target: "access", "admin account {:?} created", r.username.trim());
            ([(header::SET_COOKIE, session_cookie(&t, true, https(&headers)))], Json(json!({ "ok": true }))).into_response()
        }
        Err(e) => bad(e),
    }
}

pub(super) async fn auth_login(State(m): App, ConnectInfo(addr): ConnectInfo<SocketAddr>, headers: HeaderMap, Json(r): Json<LoginReq>) -> Response {
    let ip = client_ip(addr, &headers).to_string();
    let m2 = m.clone();
    let (u, p, remember, from, code) = (r.username.clone(), r.password.clone(), r.remember, ip.clone(), r.code.clone());
    let res = check_password_blocking(move || m2.users.login(&u, &p, code.as_deref(), remember, &from)).await;
    match res.unwrap_or_else(|| Err(anyhow::anyhow!("busy, try again"))) {
        Ok(t) => {
            tracing::info!(target: "access", "{:?} signed in from {ip}", r.username.trim());
            ([(header::SET_COOKIE, session_cookie(&t, r.remember, https(&headers)))], Json(json!({ "ok": true }))).into_response()
        }
        // Right password: now the code from the authenticator app.
        Err(e) if e.to_string() == crate::users::NEED_CODE => {
            (StatusCode::UNAUTHORIZED, Json(json!({ "error": "Enter the 6-digit code from your authenticator app", "need_code": true }))).into_response()
        }
        Err(e) => {
            // {:?}: a user name can't add lines to the log.
            tracing::warn!(target: "access", "failed sign-in for {:?} from {ip}", r.username.trim());
            err(StatusCode::UNAUTHORIZED, format!("{e:#}"))
        }
    }
}

pub(super) async fn auth_logout(State(m): App, headers: HeaderMap) -> Response {
    if let Some(t) = session_token(&headers) {
        if let Some(u) = m.users.session_user(&t) {
            tracing::info!(target: "access", "{:?} signed out", u.username);
        }
        m.users.logout(&t);
    }
    (
        [(
            header::SET_COOKIE,
            if secure_request(&headers) {
                HeaderValue::from_static("gaze_session_s=; Path=/; Max-Age=0; Secure")
            } else {
                HeaderValue::from_static("gaze_session=; Path=/; Max-Age=0")
            },
        )],
        Json(json!({ "ok": true })),
    )
        .into_response()
}

/// After an update the page wipes this browser's data for GAZE (`wipeAfterUpdate` in app.js): this ends its
/// sign-in, expires both sign-in cookies and asks the browser to clear its cache, cookies and storage for this
/// address (`Clear-Site-Data`, honoured over https and on the GAZE computer itself; over plain http the page clears
/// what it can reach itself). Open without signing in (it only affects the browser that asks), but only with the
/// page's own header, which another site can't send without the browser asking GAZE first, so a link elsewhere
/// can't sign anyone out.
pub(super) async fn auth_wipe(State(m): App, headers: HeaderMap) -> Response {
    if headers.get("x-gaze-wipe").and_then(|v| v.to_str().ok()) != Some("1") {
        return StatusCode::FORBIDDEN.into_response();
    }
    if let Some(t) = session_token(&headers) {
        if let Some(u) = m.users.session_user(&t) {
            tracing::info!(target: "access", "{:?} signed out (browser data wiped after an update)", u.username);
        }
        m.users.logout(&t);
    }
    let mut r = done();
    let h = r.headers_mut();
    h.append(header::SET_COOKIE, HeaderValue::from_static("gaze_session=; Path=/; Max-Age=0"));
    if secure_request(&headers) {
        h.append(header::SET_COOKIE, HeaderValue::from_static("gaze_session_s=; Path=/; Max-Age=0; Secure"));
    }
    h.insert("clear-site-data", HeaderValue::from_static("\"cache\", \"cookies\", \"storage\""));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

// ---------- the password ----------

/// Password checks are slow on purpose (Argon2); a few at a time, off the
/// web server's threads, so a flood of sign-in attempts can't stall GAZE.
static PASSWORD_CHECKS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);

pub(super) async fn check_password_blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let _slot = PASSWORD_CHECKS.acquire().await.ok()?;
    tokio::task::spawn_blocking(f).await.ok()
}

/// The signed-in user's password, asked for again before something a
/// stolen session or an unlocked browser must not do on its own: change the
/// password or two-step sign-in, or make an API token (also the GAZE Windows
/// Notifier's). A wrong one counts towards the sign-in lock-out. `Err`: the
/// answer to send (`wrong` for a wrong password).
pub(super) async fn password_again(m: &Arc<Manager>, addr: SocketAddr, headers: &HeaderMap, name: &str, password: &str, wrong: &str) -> Result<(), Response> {
    if password.is_empty() {
        // (An old page that never asked; not counted as a wrong try.)
        return Err(err(StatusCode::BAD_REQUEST, "this needs your password (reload the page if it didn't ask for it)"));
    }
    let ip = client_ip(addr, headers).to_string();
    let (m2, n2, pw) = (m.clone(), name.to_string(), password.to_string());
    match check_password_blocking(move || m2.users.check(&n2, &pw, &ip)).await {
        Some(Ok(_)) => Ok(()),
        Some(Err(e)) if e.to_string().contains("wait") => Err(err(StatusCode::BAD_REQUEST, e)),
        _ => {
            tracing::warn!(target: "access", "{name:?} gave a wrong password to confirm a change");
            Err(err(StatusCode::BAD_REQUEST, wrong))
        }
    }
}

#[derive(Deserialize)]
pub(super) struct PasswordReq {
    current: String,
    new: String,
    /// Remove the account's API tokens too (someone else may have known the
    /// old password). Not by itself: another GAZE may record with one.
    #[serde(default)]
    remove_tokens: bool,
}

pub(super) async fn auth_password(
    State(m): App,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    user: Extension<CurrentUser>,
    Json(r): Json<PasswordReq>,
) -> Response {
    let name = user.username.clone();
    if let Err(res) = password_again(&m, addr, &headers, &name, &r.current, "the current password is wrong").await {
        return res;
    }
    let (m3, n3, new) = (m.clone(), name.clone(), r.new.clone());
    let remove_tokens = r.remove_tokens;
    let res = check_password_blocking(move || {
        // (The tokens first: `new_password` ends with the new sign-in, to be answered at once.)
        crate::users::check_password(&new)?;
        let removed = remove_tokens.then(|| m3.users.remove_all_tokens(&n3));
        m3.users.new_password(&n3, &new).map(|t| (t, removed))
    })
    .await;
    match res.unwrap_or_else(|| Err(anyhow::anyhow!("busy, try again"))) {
        // Signed out everywhere; stay signed in on this browser.
        Ok((t, removed)) => {
            let tokens = match &removed {
                Some(Ok(n)) => format!("; {n} API token(s) removed"),
                Some(Err(e)) => format!("; its API tokens couldn't be removed: {e:#}"),
                None => String::new(),
            };
            tracing::info!(target: "access", "{name:?} changed their password (signed out everywhere else{tokens})");
            let removed = match removed {
                Some(Ok(n)) => json!(n),
                Some(Err(e)) => json!(format!("{e:#}")),
                None => json!(null),
            };
            ([(header::SET_COOKIE, session_cookie(&t, true, https(&headers)))], Json(json!({ "ok": true, "tokens_removed": removed }))).into_response()
        }
        Err(e) => bad(e),
    }
}

// ---------- two-step sign-in ----------

/// Turning on two-step sign-in: a new secret and its QR code to scan.
pub(super) async fn two_step_start(State(m): App, user: Extension<CurrentUser>) -> Response {
    let name = user.username.clone();
    let (secret, uri) = m.users.start_two_step(&name);
    let qr = qrcode::QrCode::new(uri.as_bytes()).map(|q| q.render::<qrcode::render::svg::Color>().min_dimensions(200, 200).quiet_zone(true).build()).unwrap_or_default();
    // Spaced in fours, for typing it in instead.
    let spaced = secret.as_bytes().chunks(4).map(|c| String::from_utf8_lossy(c).to_string()).collect::<Vec<_>>().join(" ");
    Json(json!({ "qr_svg": qr, "secret": spaced })).into_response()
}

#[derive(Deserialize)]
pub(super) struct CodeReq {
    #[serde(default)]
    code: String,
    #[serde(default)]
    password: String,
}

/// Turned on (or put on another phone) with a code from the app and the
/// password: a stolen session can't put its own authenticator on the account.
pub(super) async fn two_step_finish(
    State(m): App,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    user: Extension<CurrentUser>,
    Json(r): Json<CodeReq>,
) -> Response {
    if let Err(res) = password_again(&m, addr, &headers, &user.username, &r.password, "the password is wrong").await {
        return res;
    }
    match m.users.finish_two_step(&user.username, &r.code) {
        Ok(codes) => {
            tracing::info!(target: "access", "{:?} turned on two-step sign-in", user.username);
            Json(json!({ "ok": true, "recovery": codes })).into_response()
        }
        Err(e) => bad(e),
    }
}

/// Turn it off for yourself: needs your password.
pub(super) async fn two_step_off(State(m): App, ConnectInfo(addr): ConnectInfo<SocketAddr>, headers: HeaderMap, user: Extension<CurrentUser>, Json(r): Json<CodeReq>) -> Response {
    let name = user.username.clone();
    if let Err(res) = password_again(&m, addr, &headers, &name, &r.password, "the password is wrong").await {
        return res;
    }
    match m.users.stop_two_step(&name) {
        Ok(()) => {
            tracing::info!(target: "access", "{name:?} turned off two-step sign-in");
            done()
        }
        Err(e) => bad(e),
    }
}

/// What only needs the administrator's password.
#[derive(Deserialize, Default)]
pub(super) struct AdminReq {
    #[serde(default)]
    your_password: String,
}

/// An admin turns it off for someone who lost their phone and codes.
pub(super) async fn two_step_off_admin(State(m): App, Path(name): Path<String>, admin: Admin, r: Option<Json<AdminReq>>) -> Response {
    if let Err(res) = admin.password_again(&m, &r.unwrap_or_default().your_password).await {
        return res;
    }
    match m.users.stop_two_step(&name) {
        Ok(()) => {
            tracing::info!(target: "access", "two-step sign-in turned off for {name:?} by {:?}", admin.name);
            done()
        }
        Err(e) => bad(e),
    }
}

// ---------- API tokens ----------

/// API tokens of the signed-in user.
pub(super) async fn tokens_list(State(m): App, user: Extension<CurrentUser>) -> Response {
    Json(m.users.tokens(&user.username)).into_response()
}

#[derive(Deserialize)]
pub(super) struct TokenReq {
    name: String,
    /// The account's password, asked again (`password_again`).
    #[serde(default)]
    password: String,
    /// Only for what Home Assistant needs.
    #[serde(default)]
    home: bool,
}

pub(super) async fn tokens_new(State(m): App, ConnectInfo(addr): ConnectInfo<SocketAddr>, headers: HeaderMap, user: Extension<CurrentUser>, Json(r): Json<TokenReq>) -> Response {
    if let Err(res) = password_again(&m, addr, &headers, &user.username, &r.password, "the password is wrong").await {
        return res;
    }
    match m.users.make_token(&user.username, &r.name, r.home) {
        Ok((id, token)) => {
            tracing::info!(target: "access", "{:?} made an API token \"{}\"{}", user.username, r.name.trim(), if r.home { " for Home Assistant" } else { "" });
            Json(json!({ "id": id, "token": token })).into_response()
        }
        Err(e) => bad(e),
    }
}

pub(super) async fn tokens_remove(State(m): App, user: Extension<CurrentUser>, Path(id): Path<String>) -> Response {
    match m.users.remove_token(&user.username, &id) {
        Ok(()) => {
            tracing::info!(target: "access", "{:?} removed an API token", user.username);
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => bad(e),
    }
}

// ---------- accounts ----------

pub(super) async fn users_list(State(m): App) -> Response {
    Json(m.users.list()).into_response()
}

#[derive(Deserialize)]
pub(super) struct UserReq {
    #[serde(default)]
    username: String,
    #[serde(default)]
    password: String,
    role: Option<crate::users::Role>,
    cameras: Option<Vec<String>>,
    /// May confirm who faces are (`User::faces`); new accounts: on.
    faces: Option<bool>,
    /// When the account's access ends (RFC 3339; "": never). Left out: unchanged.
    expires: Option<String>,
    /// The administrator's own password (`admin_again`).
    #[serde(default)]
    your_password: String,
}

/// `UserReq::expires` read: Some(None) clears it, Some(Some(t)) sets it.
fn expiry_of(r: &UserReq) -> Result<Option<Option<DateTime<crate::clock::Utc>>>, &'static str> {
    match r.expires.as_deref().map(str::trim) {
        None => Ok(None),
        Some("") => Ok(Some(None)),
        Some(t) => DateTime::parse_from_rfc3339(t).map(|d| Some(Some(d.with_timezone(&crate::clock::Utc)))).map_err(|_| "the end date isn't a date"),
    }
}

pub(super) async fn users_create(State(m): App, admin: Admin, Json(r): Json<UserReq>) -> Response {
    if let Err(res) = admin.password_again(&m, &r.your_password).await {
        return res;
    }
    let expires = match expiry_of(&r) {
        Ok(e) => e.flatten(),
        Err(e) => return err(StatusCode::BAD_REQUEST, e),
    };
    match m.users.create(&r.username, &r.password, r.role.unwrap_or(crate::users::Role::Viewer), r.cameras.unwrap_or_default()) {
        Ok(()) => {
            if r.faces == Some(false) {
                let _ = m.users.update(r.username.trim(), None, None, None, Some(false));
            }
            if expires.is_some()
                && let Err(e) = m.users.set_expiry(r.username.trim(), expires)
            {
                return bad(e);
            }
            tracing::info!(target: "access", "user {:?} created ({}) by {:?}", r.username.trim(), r.role.unwrap_or(crate::users::Role::Viewer).name(), admin.name);
            done()
        }
        Err(e) => bad(e),
    }
}

pub(super) async fn users_update(State(m): App, Path(name): Path<String>, admin: Admin, Json(r): Json<UserReq>) -> Response {
    if let Err(res) = admin.password_again(&m, &r.your_password).await {
        return res;
    }
    let expires = match expiry_of(&r) {
        Ok(e) => e,
        Err(e) => return err(StatusCode::BAD_REQUEST, e),
    };
    // (First, so a refused date changes nothing else.)
    if let Some(e) = expires
        && let Err(e) = m.users.set_expiry(&name, e)
    {
        return bad(e);
    }
    let pw = (!r.password.is_empty()).then_some(r.password.as_str());
    let what = [
        r.role.map(|x| format!("access: {}", x.name())),
        r.cameras.as_ref().map(|_| "cameras".to_string()),
        pw.map(|_| "password".to_string()),
        r.faces.map(|f| format!("confirm faces: {}", if f { "yes" } else { "no" })),
        expires.map(|e| format!("access ends: {}", e.map_or_else(|| "never".into(), |t| t.to_rfc3339()))),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(", ");
    match m.users.update(&name, r.role, r.cameras, pw, r.faces) {
        Ok(()) => {
            tracing::info!(target: "access", "user {name:?} changed ({what}) by {:?}", admin.name);
            done()
        }
        Err(e) => bad(e),
    }
}

pub(super) async fn users_delete(State(m): App, Path(name): Path<String>, admin: Admin, r: Option<Json<AdminReq>>) -> Response {
    if admin.name == name {
        return err(StatusCode::BAD_REQUEST, "you can't delete your own account while signed in with it");
    }
    if let Err(res) = admin.password_again(&m, &r.unwrap_or_default().your_password).await {
        return res;
    }
    match m.users.delete(&name) {
        Ok(()) => {
            tracing::info!(target: "access", "user {name:?} deleted by {:?}", admin.name);
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => bad(e),
    }
}
