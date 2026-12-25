//! Passwords in the settings file, sealed.
//!
//! `nvr.toml` holds camera logins (inside the stream addresses), the email,
//! MQTT, NAS and other GAZE servers' passwords and tokens, and live-stream
//! keys. On Windows these values are written sealed with the computer's own
//! data protection (DPAPI, machine scope): a copy of the file on another
//! computer, a backup drive or a support message doesn't give them away.
//! They're opened again when the file is read, so the rest of GAZE never sees
//! the difference. GAZE's own backup (Settings → Backup) is written from
//! the settings in memory, so it stays readable on another computer.
//!
//! Other systems keep the file readable by its owner only (see
//! `config::private_file`) and leave the values as they are.
//!
//! Account passwords aren't here: users.rs keeps only Argon2 hashes.

/// What a sealed value starts with.
const SEALED: &str = "gaze-sealed:1:";

/// Settings holding a secret whatever their value.
const SECRET_KEYS: [&str; 2] = ["password", "token"];
/// Addresses that may hold a login (`rtsp://user:password@…`, or a password
/// in the path: see `address.rs`) or a key (a live-streaming address ends
/// with its stream key).
const ADDRESS_KEYS: [&str; 5] = ["url", "live_url", "talk_url", "stream_url", "remote"];

fn holds_secret(key: &str, value: &str, in_webhooks: bool) -> bool {
    if value.is_empty() || value.starts_with(SEALED) {
        return false;
    }
    if SECRET_KEYS.contains(&key) {
        return true;
    }
    if !ADDRESS_KEYS.contains(&key) {
        return false;
    }
    // A webhook's address is its secret (Home Assistant's webhook id, …).
    if key == "stream_url" || in_webhooks {
        return true;
    }
    crate::address::has_login(value)
}

/// Settings text with every secret sealed. Text that can't be read as
/// settings is returned as it is.
pub fn seal(text: &str) -> String {
    walk(text, &|key, v, hooks| holds_secret(key, v, hooks).then(|| protect(v)).flatten())
}

/// Settings text with every sealed value opened. A value sealed on another
/// computer can't be opened there: it's left empty (and said in the log),
/// so GAZE starts and the setting can be entered again.
pub fn open(text: &str) -> String {
    if !text.contains(SEALED) {
        return text.to_string();
    }
    walk(text, &|key, v, _| {
        let sealed = v.strip_prefix(SEALED)?;
        Some(unprotect(sealed).unwrap_or_else(|| {
            tracing::warn!("settings: the saved \"{key}\" was sealed on another computer and can't be read here: enter it again in Settings");
            String::new()
        }))
    })
}

/// Every secret in a settings text (opened), as it may turn up in what a
/// program says: for the log to leave out (`hide.rs`).
pub fn found(text: &str) -> Vec<String> {
    let all = std::cell::RefCell::new(Vec::new());
    walk(text, &|key, v, hooks| {
        if holds_secret(key, v, hooks) {
            all.borrow_mut().extend(forms(key, v, hooks));
        }
        None
    });
    all.into_inner()
}

/// The parts of a secret value that are secret on their own.
fn forms(key: &str, value: &str, in_webhooks: bool) -> Vec<String> {
    if SECRET_KEYS.contains(&key) {
        // (A cloud's token is a small JSON text: the keys in it.)
        return match serde_json::from_str::<serde_json::Value>(value) {
            Ok(serde_json::Value::Object(o)) => o.values().filter_map(|v| v.as_str()).filter(|s| s.len() >= 16).map(String::from).collect(),
            _ => vec![value.to_string()],
        };
    }
    let mut out: Vec<String> = crate::address::passwords(value).into_iter().map(|r| value[r].to_string()).collect();
    if (key == "stream_url" || in_webhooks)
        && let Some(p) = crate::address::parts(value)
    {
        // What comes after the host; of a live-streaming address its last part, the key.
        let path = if in_webhooks { p.path } else { p.path.rsplit('/').next().unwrap_or("") };
        out.push(path.to_string());
    }
    out
}

/// A setting as the log and the report may show it: secrets, what could be used by a stranger, and who it is about are
/// left out.
pub fn shown(key: &str, value: &str, in_webhooks: bool) -> String {
    // (Whoever knows the topic reads the notifications; the link is this home's address on the internet.)
    const ALSO: [&str; 4] = ["google_app_secret", "topic", "link", "account"];
    const SET: &str = "(set)";
    if value.is_empty() {
        return "(empty)".into();
    }
    if SECRET_KEYS.contains(&key) || ALSO.contains(&key) {
        return SET.into();
    }
    if ADDRESS_KEYS.contains(&key) && (in_webhooks || key == "stream_url") {
        let Some(p) = crate::address::parts(value) else { return SET.into() };
        let port = p.port.map_or(String::new(), |n| format!(":{n}"));
        return format!("{}://{}{port}/{}", p.scheme, p.host, crate::hide::HIDDEN);
    }
    let value = crate::address::mask_url(value);
    // An email address: its first letter and where it is.
    match value.split_once('@') {
        Some((name, at)) if !value.contains("://") && at.contains('.') && !value.contains(' ') => format!("{}…@{at}", name.chars().next().map(String::from).unwrap_or_default()),
        _ => match value.char_indices().nth(200) {
            Some((i, _)) => format!("{}… ({} letters)", &value[..i], value.chars().count()),
            None => value,
        },
    }
}

/// The same for a number, a yes or no, or a list of `items` words: names of people and what is said aloud stay here.
pub fn shown_list(key: &str, value: String, items: usize) -> String {
    const PRIVATE: [&str; 3] = ["known", "phrases", "siren_messages"];
    if PRIVATE.contains(&key) {
        return format!("({items} entries)");
    }
    match value.char_indices().nth(200) {
        Some((i, _)) => format!("{}…", &value[..i]),
        None => value,
    }
}

/// Rewrites string values: `change(key, value, inside webhooks)` gives the
/// new value, or None to keep it.
fn walk(text: &str, change: &dyn Fn(&str, &str, bool) -> Option<String>) -> String {
    let Ok(mut table) = text.parse::<toml::Table>() else {
        return text.to_string();
    };
    let mut changed = false;
    visit(&mut table, false, change, &mut changed);
    if !changed {
        return text.to_string();
    }
    // (Comments at the top of the file are kept; toml drops them.)
    let head: String = text.lines().take_while(|l| l.starts_with('#') || l.trim().is_empty()).map(|l| format!("{l}\n")).collect();
    match toml::to_string_pretty(&table) {
        Ok(body) => format!("{head}{body}"),
        Err(_) => text.to_string(),
    }
}

fn visit(table: &mut toml::Table, hooks: bool, change: &dyn Fn(&str, &str, bool) -> Option<String>, changed: &mut bool) {
    for (key, value) in table.iter_mut() {
        let hooks = hooks || key == "webhooks";
        match value {
            toml::Value::String(s) => {
                if let Some(new) = change(key, s, hooks) {
                    *s = new;
                    *changed = true;
                }
            }
            toml::Value::Table(t) => visit(t, hooks, change, changed),
            toml::Value::Array(items) => {
                for item in items {
                    if let toml::Value::Table(t) = item {
                        visit(t, hooks, change, changed);
                    }
                }
            }
            _ => {}
        }
    }
}

/// Sealed text for a secret (None: this system doesn't seal).
#[cfg(windows)]
fn protect(plain: &str) -> Option<String> {
    use base64::Engine;
    dpapi::protect(plain.as_bytes()).map(|b| format!("{SEALED}{}", base64::engine::general_purpose::STANDARD.encode(b)))
}

#[cfg(not(windows))]
fn protect(_plain: &str) -> Option<String> {
    None
}

#[cfg(windows)]
fn unprotect(sealed: &str) -> Option<String> {
    use base64::Engine;
    let b = base64::engine::general_purpose::STANDARD.decode(sealed).ok()?;
    String::from_utf8(dpapi::unprotect(&b)?).ok()
}

#[cfg(not(windows))]
fn unprotect(_sealed: &str) -> Option<String> {
    None
}

#[cfg(windows)]
mod dpapi {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CRYPTPROTECT_LOCAL_MACHINE, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData};

    /// Mixed into the sealing, so only GAZE opens these values.
    const ENTROPY: &[u8] = b"GAZE settings secret v1";

    fn blob(b: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB { cbData: b.len() as u32, pbData: b.as_ptr() as *mut u8 }
    }

    /// Machine scope: GAZE as a Windows service (SYSTEM) and as the person
    /// signed in both read the same file.
    const FLAGS: u32 = CRYPTPROTECT_LOCAL_MACHINE | CRYPTPROTECT_UI_FORBIDDEN;

    pub fn protect(data: &[u8]) -> Option<Vec<u8>> {
        let (input, entropy) = (blob(data), blob(ENTROPY));
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        // SAFETY: the input blobs point at live slices; the output is
        // allocated by Windows and freed with LocalFree after copying.
        unsafe {
            if CryptProtectData(&input, std::ptr::null(), &entropy, std::ptr::null(), std::ptr::null(), FLAGS, &mut out) == 0 {
                return None;
            }
            let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
            LocalFree(out.pbData as _);
            Some(v)
        }
    }

    pub fn unprotect(data: &[u8]) -> Option<Vec<u8>> {
        let (input, entropy) = (blob(data), blob(ENTROPY));
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        // SAFETY: as in `protect`.
        unsafe {
            if CryptUnprotectData(&input, std::ptr::null_mut(), &entropy, std::ptr::null(), std::ptr::null(), FLAGS, &mut out) == 0 {
                return None;
            }
            let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
            LocalFree(out.pbData as _);
            Some(v)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "# NVR configuration.\n\n[server]\nlisten = \"0.0.0.0:8080\"\n\n[notify.email]\npassword = \"mail-pw\"\nusername = \"me\"\n\n[[cameras]]\nname = \"Door\"\nurl = \"rtsp://admin:cam-pw@192.168.1.5/101\"\nlive_url = \"rtsp://192.168.1.5/102\"\nstream_url = \"rtmp://a.rtmp.youtube.com/live2/KEY\"\n\n[[cameras.stream_saved]]\nservice = \"twitch\"\nstream_url = \"rtmp://live.twitch.tv/app/TWKEY\"\n\n[[webhooks]]\nurl = \"http://ha.local/api/webhook/abc\"\n";

    #[test]
    fn finds_the_secrets_a_program_might_repeat() {
        let mut found = found(TEXT);
        found.sort();
        assert_eq!(found, ["/api/webhook/abc", "KEY", "TWKEY", "cam-pw", "mail-pw"]);
        assert_eq!(super::found("[cloud]\ntoken = '{\"access_token\":\"ya29.a0Ab-0123456789\",\"token_type\":\"Bearer\"}'\n"), ["ya29.a0Ab-0123456789"]);
        assert!(super::found("[server]\npassword = \"\"\n").is_empty());
    }

    /// Sealing (a stand-in here: reversible) touches exactly the secrets,
    /// keeps the comments, and opening gives the same settings back.
    #[test]
    fn seals_exactly_the_secrets() {
        let sealed = walk(TEXT, &|k, v, h| holds_secret(k, v, h).then(|| format!("{SEALED}{}", v.chars().rev().collect::<String>())));
        assert!(sealed.starts_with("# NVR configuration."), "{sealed}");
        for secret in ["mail-pw", "cam-pw", "KEY", "TWKEY", "webhook/abc"] {
            assert!(!sealed.contains(secret), "{secret} left in: {sealed}");
        }
        for plain in ["0.0.0.0:8080", "\"me\"", "rtsp://192.168.1.5/102", "Door", "\"twitch\""] {
            assert!(sealed.contains(plain), "{plain} sealed: {sealed}");
        }
        let opened = walk(&sealed, &|_, v, _| v.strip_prefix(SEALED).map(|s| s.chars().rev().collect()));
        assert_eq!(opened.parse::<toml::Table>().unwrap(), TEXT.parse::<toml::Table>().unwrap());
        // Nothing sealed: the text is left exactly as it was.
        assert_eq!(open(TEXT), TEXT);
        assert_eq!(walk("not = [valid", &|_, _, _| Some(String::new())), "not = [valid");
    }
}
