//! Camera addresses (`rtsp://user:password@192.168.1.64:554/path`) taken
//! apart: where the login, the host and the passwords are.
//!
//! A password can stand in two places: before the host (`user:password@`),
//! and in the path, where some cameras want it
//! (`/user=admin_password=SECRET_channel=1_stream=0.sdp`,
//! `?user=admin&password=SECRET`, `/0/admin:SECRET/main`). Whatever is shown
//! or logged goes through `mask_url` or `redact`.

use std::ops::Range;

/// An address taken apart (nothing decoded).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Parts<'a> {
    pub scheme: &'a str,
    /// `user:password`, if the address has a login.
    pub login: Option<&'a str>,
    /// The host (an IPv6 one without its brackets).
    pub host: &'a str,
    pub port: Option<u16>,
    /// From the first `/` or `?` after the host on.
    pub path: &'a str,
}

impl Parts<'_> {
    /// User name and password, decoded.
    pub fn login(&self) -> (String, String) {
        let l = self.login.unwrap_or("");
        let (user, pass) = l.split_once(':').unwrap_or((l, ""));
        (pct_decode(user), pct_decode(pass))
    }

    /// `host` or `host:port`, as it's written in an address.
    pub fn host_port(&self) -> String {
        let host = if self.host.contains(':') { format!("[{}]", self.host) } else { self.host.to_string() };
        self.port.map_or(host.clone(), |p| format!("{host}:{p}"))
    }

    /// The address, put together again.
    pub fn url(&self) -> String {
        let login = self.login.map(|l| format!("{l}@")).unwrap_or_default();
        format!("{}://{login}{}{}", self.scheme, self.host_port(), self.path)
    }
}

pub fn parts(url: &str) -> Option<Parts<'_>> {
    let (scheme, rest) = url.split_once("://")?;
    let (login, after) = match login_end(rest) {
        Some(i) => (Some(&rest[..i]), &rest[i + 1..]),
        None => (None, rest),
    };
    let (host_port, path) = after.split_at(after.find(['/', '?', '#']).unwrap_or(after.len()));
    let (host, port) = match host_port.strip_prefix('[') {
        Some(v6) => v6.split_once(']').map_or((v6, ""), |(h, p)| (h, p.trim_start_matches(':'))),
        None => host_port.split_once(':').unwrap_or((host_port, "")),
    };
    Some(Parts { scheme, login, host, port: port.parse().ok(), path })
}

/// The `@` between the login and the host. (A password typed in as it is may
/// hold '@', '/' or '?' itself.)
fn login_end(rest: &str) -> Option<usize> {
    let cut = rest.find(['/', '?']).unwrap_or(rest.len());
    if let Some(at) = rest[..cut].rfind('@') {
        return Some(at);
    }
    // No '@' before the path: that's the host, unless it can't be one ("admin:pa", of a password with a '/' in it).
    let (name, port) = rest[..cut].split_once(':')?;
    let host = name.starts_with('[') || (port.bytes().all(|b| b.is_ascii_digit()) && (name.contains('.') || !in_path(&rest[cut..]).is_empty()));
    if host { None } else { rest[cut..].find('@').map(|i| cut + i) }
}

/// The camera's address in a stream address, without login and port.
pub fn host(url: &str) -> &str {
    parts(url).map_or(url, |p| p.host)
}

/// Replace the host of an address if it is `old`.
pub fn swap_host(url: &str, old: &str, new: &str) -> String {
    match parts(url) {
        Some(p) if p.host == old => Parts { host: new, ..p }.url(),
        _ => url.to_string(),
    }
}

/// What comes before a user name in a path, and before a password (or a key as good as one).
const USERS: [&str; 3] = ["user=", "username=", "usr="];
const PASSWORDS: [&str; 8] = ["password=", "passwd=", "pass=", "pwd=", "psw=", "token=", "auth=", "authbasic="];

/// The values of these fields in a path, as byte ranges.
fn values(path: &str, fields: &[&str]) -> Vec<Range<usize>> {
    let low = path.to_ascii_lowercase();
    let query = low.find('?').unwrap_or(low.len());
    let mut out = Vec::new();
    for field in fields {
        for (i, _) in low.match_indices(field) {
            // (A word of its own, not the end of a longer one.)
            if i > 0 && low.as_bytes()[i - 1].is_ascii_alphanumeric() {
                continue;
            }
            let from = i + field.len();
            let rest = &low[from..];
            let stops = ["&", "?", "#", " ", "\"", "_password=", "_channel=", "_stream=", "_subtype="];
            let slash = if from < query { rest.find('/') } else { None };
            out.push(from..from + stops.iter().filter_map(|s| rest.find(s)).chain(slash).min().unwrap_or(rest.len()));
        }
    }
    out
}

/// The parts of a path that are a login ("/0/admin:SECRET/main"): where the user name and the password are.
fn login_parts(path: &str) -> Vec<(Range<usize>, Range<usize>)> {
    let mut out = Vec::new();
    let mut at = 0;
    for part in path[..path.find('?').unwrap_or(path.len())].split('/') {
        if let Some((user, pass)) = part.split_once(':')
            && !user.is_empty()
            && !pass.contains(':')
            && !part.contains('=')
        {
            out.push((at..at + user.len(), at + user.len() + 1..at + part.len()));
        }
        at += part.len() + 1;
    }
    out
}

/// The passwords in a path, as byte ranges.
fn in_path(path: &str) -> Vec<Range<usize>> {
    let mut out = values(path, &PASSWORDS);
    out.extend(login_parts(path).into_iter().map(|(_, pass)| pass));
    out.retain(|r| !r.is_empty());
    out.sort_by_key(|r| r.start);
    out
}

/// The same stream at `host`, with another login: before the host, and in the path if that has a place for one.
/// `written`: how the password is written in the path (told the one there now).
pub fn with_login(url: &str, host: &str, user: &str, pass: &str, written: impl Fn(&str) -> String) -> Option<String> {
    let p = parts(url)?;
    let mut new: Vec<(Range<usize>, String)> = values(p.path, &USERS).into_iter().map(|r| (r, pct_encode(user))).collect();
    new.extend(values(p.path, &PASSWORDS).into_iter().map(|r| (r.clone(), pct_encode(&written(&p.path[r])))));
    for (u, pw) in login_parts(p.path) {
        let there = written(&p.path[pw.clone()]);
        new.extend([(u, pct_encode(user)), (pw, pct_encode(&there))]);
    }
    new.sort_by_key(|(r, _)| r.start);
    let (at, with): (Vec<_>, Vec<_>) = new.into_iter().unzip();
    let path = replace(p.path, &at, |i, _| with[i].clone());
    let login = match (user.is_empty(), pass.is_empty()) {
        (true, _) => String::new(),
        (_, true) => format!("{}@", pct_encode(user)),
        _ => format!("{}:{}@", pct_encode(user), pct_encode(pass)),
    };
    Some(format!("{}://{login}{}{path}", p.scheme, Parts { host, ..p }.host_port()))
}

/// An address without the options that ask for ONVIF's own kind of stream.
pub fn without_options(url: String) -> String {
    let Some((path, query)) = url.split_once('?') else { return url };
    let drop = |field: &str| {
        let name = field.split('=').next().unwrap_or("").to_ascii_lowercase();
        matches!(name.as_str(), "transportmode" | "unicast" | "proto") || (name == "profile" && path.contains("/Streaming/"))
    };
    let kept: Vec<&str> = query.split('&').filter(|f| !drop(f)).collect();
    // (A "?" with nothing behind it belongs to some addresses.)
    if kept.is_empty() { path.to_string() } else { format!("{path}?{}", kept.join("&")) }
}

/// What names a stream in its address: the path in small letters, without the logins in it and ONVIF's options.
pub fn stream_name(url: &str) -> Option<String> {
    let bare = without_options(with_login(url, "camera", "", "", |_| String::new())?);
    Some(parts(&bare)?.path.to_ascii_lowercase()).filter(|p| p.len() > 1)
}

/// Do two addresses name the same stream of a camera, whatever the host, the login and ONVIF's options?
pub fn same_stream(a: &str, b: &str) -> bool {
    stream_name(a).is_some_and(|x| stream_name(b) == Some(x))
}

/// Has the path a place for a password?
pub fn password_in_path(url: &str) -> bool {
    parts(url).is_some_and(|p| !values(p.path, &PASSWORDS).is_empty() || !login_parts(p.path).is_empty())
}

/// Where an address holds a password, as byte ranges.
pub fn passwords(url: &str) -> Vec<Range<usize>> {
    let Some(p) = parts(url) else { return Vec::new() };
    let mut out = Vec::new();
    if let Some(login) = p.login {
        // (`tapo://PASSWORD@camera`: the password on its own.)
        let own = p.scheme.eq_ignore_ascii_case("tapo");
        let from = login.find(':').map(|i| i + 1).unwrap_or(if own { 0 } else { login.len() });
        if from < login.len() {
            let at = p.scheme.len() + 3;
            out.push(at + from..at + login.len());
        }
    }
    let at = url.len() - p.path.len();
    out.extend(in_path(p.path).into_iter().map(|r| r.start + at..r.end + at));
    out
}

/// Has the address a login or a password in it?
pub fn has_login(url: &str) -> bool {
    parts(url).is_some_and(|p| p.login.is_some()) || !passwords(url).is_empty()
}

fn replace(text: &str, at: &[Range<usize>], mut new: impl FnMut(usize, &str) -> String) -> String {
    let mut out = String::with_capacity(text.len());
    let mut from = 0;
    for (i, r) in at.iter().enumerate() {
        out += &text[from..r.start];
        out += &new(i, &text[r.clone()]);
        from = r.end;
    }
    out + &text[from..]
}

/// The address with its passwords replaced: `new(which, the one there)`.
pub fn with_passwords(url: &str, new: impl FnMut(usize, &str) -> String) -> String {
    replace(url, &passwords(url), new)
}

const HIDDEN: &str = "****";

/// The address as it may be shown or logged.
pub fn mask_url(url: &str) -> String {
    with_passwords(url, |_, _| HIDDEN.into())
}

/// `text` (what a program said) with the address in it masked.
pub fn redact(text: &str, url: &str) -> String {
    let masked = mask_url(url);
    if masked == url {
        return text.to_string();
    }
    let text = text.replace(url, &masked);
    // (Some programs repeat only what comes after the host.)
    let path = parts(url).map_or("", |p| p.path);
    let at = in_path(path);
    if at.is_empty() { text } else { text.replace(path, &replace(path, &at, |_, _| HIDDEN.into())) }
}

/// "p%40ss" → "p@ss".
pub fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: Option<&u8>| c.and_then(|c| (*c as char).to_digit(16));
        match (b[i], hex(b.get(i + 1)), hex(b.get(i + 2))) {
            (b'%', Some(h), Some(l)) => {
                out.push((h * 16 + l) as u8);
                i += 3;
            }
            (c, ..) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// "p@ss" → "p%40ss": for a login in an address (as the page writes it).
pub fn pct_encode(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_addresses_apart() {
        let p = parts("rtsp://admin:p%40ss@192.168.1.64:8554/cam/main?x=1").unwrap();
        assert_eq!((p.scheme, p.host, p.port, p.path), ("rtsp", "192.168.1.64", Some(8554), "/cam/main?x=1"));
        assert_eq!(p.login(), ("admin".into(), "p@ss".into()));
        assert_eq!(p.host_port(), "192.168.1.64:8554");
        let p = parts("rtsp://u:p@[fe80::1]:554/x").unwrap();
        assert_eq!((p.host, p.port, p.host_port().as_str()), ("fe80::1", Some(554), "[fe80::1]:554"));
        assert_eq!(host("rtsp://cam.local/live"), "cam.local");
        assert_eq!(host("rtsp://10.0.0.5?a=b"), "10.0.0.5");
        // Passwords typed in as they are.
        assert_eq!(host("rtsp://admin:p@ss#1@192.168.1.51:554/Streaming/Channels/101"), "192.168.1.51");
        assert_eq!(host("rtsp://admin:p/s?s@192.168.1.51:554/s"), "192.168.1.51");
        // An '@' further on belongs to the path.
        assert_eq!(host("rtsp://192.168.1.51:554/user=admin&password=p@ss&channel=1"), "192.168.1.51");
        assert_eq!(host("rtsp://gate:554/user=admin&password=p@ss&channel=1"), "gate");
        assert!(parts("person.mp4").is_none());
    }

    #[test]
    fn swaps_only_the_host() {
        assert_eq!(swap_host("rtsp://admin:pw@192.168.1.64:554/Streaming/Channels/101", "192.168.1.64", "192.168.1.70"), "rtsp://admin:pw@192.168.1.70:554/Streaming/Channels/101");
        assert_eq!(swap_host("rtsp://192.168.1.64/stream2", "192.168.1.64", "10.0.0.5"), "rtsp://10.0.0.5/stream2");
        assert_eq!(swap_host("rtsp://u:p@ss@192.168.1.64/s", "192.168.1.64", "1.2.3.4"), "rtsp://u:p@ss@1.2.3.4/s");
        // A different camera's address is left alone.
        assert_eq!(swap_host("rtsp://192.168.1.640/s", "192.168.1.64", "1.2.3.4"), "rtsp://192.168.1.640/s");
        assert_eq!(swap_host("person.mp4", "192.168.1.64", "1.2.3.4"), "person.mp4");
    }

    #[test]
    fn knows_a_stream_by_another_address() {
        let same = |a: &str, b: &str| same_stream(&format!("rtsp://{a}"), &format!("rtsp://{b}"));
        assert!(same("10.0.0.7:554/Streaming/Channels/401?transportmode=unicast&profile=Profile_401", "me:pw@192.168.1.9/Streaming/channels/401"));
        assert!(same("10.0.0.7/cam/realmonitor?channel=4&subtype=1&unicast=true&proto=Onvif", "a:b@cam:554/cam/realmonitor?channel=4&subtype=1"));
        assert!(same("10.0.0.7/user=x_password=tlJwpbo6_channel=2_stream=0.sdp?real_stream", "cam/user=admin_password=pw_channel=2_stream=0.sdp?real_stream"));
        assert!(!same("10.0.0.7/Streaming/Channels/401", "10.0.0.7/Streaming/Channels/402"));
        assert!(!same("10.0.0.7/cam/realmonitor?channel=4&subtype=1", "10.0.0.7/cam/realmonitor?channel=3&subtype=1"));
        assert!(!same("10.0.0.7", "10.0.0.7/") && !same_stream("clip.mp4", "clip.mp4"));
    }

    #[test]
    fn hides_every_password() {
        for (url, shown) in [
            ("rtsp://admin:secret@10.0.0.5:554/s1", "rtsp://admin:****@10.0.0.5:554/s1"),
            ("rtsp://10.0.0.5/s1", "rtsp://10.0.0.5/s1"),
            ("rtsp://admin:se/cr@et@10.0.0.5/s1", "rtsp://admin:****@et@10.0.0.5/s1"),
            ("rtsp://10.0.0.5:554/user=admin_password=my_pw_channel=1_stream=0.sdp?real_stream", "rtsp://10.0.0.5:554/user=admin_password=****_channel=1_stream=0.sdp?real_stream"),
            ("rtsp://a:b@10.0.0.5/user=a&password=b&channel=1&stream=0.sdp?", "rtsp://a:****@10.0.0.5/user=a&password=****&channel=1&stream=0.sdp?"),
            (
                "http://10.0.0.5/flv?port=1935&app=bcs&stream=channel0_main.bcs&user=admin&password=x/y",
                "http://10.0.0.5/flv?port=1935&app=bcs&stream=channel0_main.bcs&user=admin&password=****",
            ),
            ("rtsp://10.0.0.5/live/av0?user=u&passwd=p", "rtsp://10.0.0.5/live/av0?user=u&passwd=****"),
            ("rtsp://10.0.0.5/0/admin:secret/main", "rtsp://10.0.0.5/0/admin:****/main"),
            ("rtsp://10.0.0.5/cam/realmonitor?channel=1&subtype=0&authbasic=YTpi", "rtsp://10.0.0.5/cam/realmonitor?channel=1&subtype=0&authbasic=****"),
            ("tapo://admin:cloud@10.0.0.5", "tapo://admin:****@10.0.0.5"),
            ("tapo://cloud@10.0.0.5", "tapo://****@10.0.0.5"),
            ("rtsp://10.0.0.5/compass=north", "rtsp://10.0.0.5/compass=north"),
        ] {
            assert_eq!(mask_url(url), shown);
        }
        assert!(has_login("rtsp://admin@10.0.0.5/s") && has_login("rtsp://10.0.0.5/0/u:p/main") && !has_login("rtsp://10.0.0.5/s"));
    }

    #[test]
    fn puts_in_another_login() {
        let new = |url: &str| with_login(url, "10.0.0.9", "me", "p&w", |_| "p&w".into()).unwrap();
        assert_eq!(new("rtsp://192.168.1.10:554/Streaming/Channels/101"), "rtsp://me:p%26w@10.0.0.9:554/Streaming/Channels/101");
        assert_eq!(
            new("rtsp://a:b@192.168.1.10:554/user=a_password=b_channel=1_stream=0.sdp?real_stream"),
            "rtsp://me:p%26w@10.0.0.9:554/user=me_password=p%26w_channel=1_stream=0.sdp?real_stream"
        );
        assert_eq!(new("rtsp://192.168.1.10/user=admin&password=&channel=1&stream=0.sdp?"), "rtsp://me:p%26w@10.0.0.9/user=me&password=p%26w&channel=1&stream=0.sdp?");
        assert_eq!(new("rtsp://192.168.1.10/0/admin:x/main"), "rtsp://me:p%26w@10.0.0.9/0/me:p%26w/main");
        assert_eq!(with_login("rtsp://a:b@cam/live", "cam", "", "", |_| String::new()).unwrap(), "rtsp://cam/live");
        assert!(password_in_path("rtsp://cam/user=admin&password=&channel=1") && !password_in_path("rtsp://a:b@cam/live"));
    }

    #[test]
    fn hides_an_address_in_what_a_program_says() {
        let url = "rtsp://a:b@10.0.0.5/user=a_password=b_channel=1";
        let said = "Error opening input file rtsp://a:b@10.0.0.5/user=a_password=b_channel=1. GET /user=a_password=b_channel=1";
        assert_eq!(redact(said, url), "Error opening input file rtsp://a:****@10.0.0.5/user=a_password=****_channel=1. GET /user=a_password=****_channel=1");
        assert_eq!(redact("all well", ""), "all well");
    }

    #[test]
    fn encodes_and_decodes() {
        for s in ["p@ss/w:rd", "100%", "é%20", ""] {
            assert_eq!(pct_decode(&pct_encode(s)), s);
        }
        assert_eq!(pct_decode("50%é%4"), "50%é%4", "a '%' that is only a '%'");
        assert_eq!(pct_encode("a b&c"), "a%20b%26c");
    }
}
