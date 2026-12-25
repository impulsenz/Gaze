//! Passwords and keys taken out of whatever goes into the log or a report.
//!
//! In two ways, so that a place that was forgotten gives nothing away:
//! * every secret of the settings (camera logins, tokens, stream keys, webhook addresses) is known here (`know`) and is
//!   replaced wherever it turns up, as it is or as an address writes it;
//! * what looks like one is replaced too: the password in any address, `password=…`, `"token": "…"`,
//!   `Authorization: …`.

use crate::address;
use crate::sync::RwLockExt;
use std::borrow::Cow;
use std::ops::Range;
use std::sync::RwLock;

pub const HIDDEN: &str = "****";

/// The secrets of the settings, the longest first (kept until GAZE ends: a camera may still be asked with the old one).
static KNOWN: RwLock<Vec<String>> = RwLock::new(Vec::new());
/// Shorter ones would also be found in what has nothing to do with them ("1234", "admin").
const SHORTEST: usize = 6;
const MOST: usize = 2000;

/// What comes before a secret (`password=…`, `"token": "…"`).
const NAMES: [&str; 14] = ["password", "passwd", "passphrase", "passwort", "pass", "pwd", "psw", "token", "secret", "apikey", "api_key", "api-key", "authbasic", "authcode"];
/// Lines of a web request that are one.
const HEADERS: [&str; 5] = ["authorization:", "cookie:", "x-api-key:", "x-auth-token:", "x-plex-token:"];

/// These are secrets from now on.
pub fn know(secrets: impl IntoIterator<Item = String>) {
    let mut known = KNOWN.writer();
    for s in secrets {
        for form in [address::pct_encode(&s), address::pct_decode(&s), s] {
            if form.len() >= SHORTEST && !known.contains(&form) && known.len() < MOST {
                known.push(form);
            }
        }
    }
    known.sort_by_key(|s| std::cmp::Reverse(s.len()));
}

/// `text` as it may be written down.
pub fn text(text: &str) -> Cow<'_, str> {
    let mut at = Vec::new();
    in_addresses(text, &mut at);
    after_names(text, &mut at);
    for s in KNOWN.reader().iter() {
        whole(text, s, &mut at);
    }
    at.retain(|r| !r.is_empty());
    if at.is_empty() {
        return Cow::Borrowed(text);
    }
    at.sort_by_key(|r| (r.start, r.end));
    let mut out = String::with_capacity(text.len());
    let mut done = 0;
    for r in at {
        if r.start >= done {
            out += &text[done..r.start];
            out += HIDDEN;
        }
        done = done.max(r.end);
    }
    Cow::Owned(out + &text[done..])
}

/// The passwords in every address of a text.
fn in_addresses(text: &str, at: &mut Vec<Range<usize>>) {
    for (i, _) in text.match_indices("://") {
        let scheme = text[..i].bytes().rev().take_while(|b| b.is_ascii_alphanumeric() || b"+-.".contains(b)).count();
        let from = i - scheme;
        let to = text[i..].find(|c: char| c.is_whitespace() || matches!(c, '"' | '<' | '>')).map_or(text.len(), |n| i + n);
        at.extend(address::passwords(&text[from..to]).into_iter().map(|r| r.start + from..r.end + from));
    }
}

/// What stands after the name of a secret.
fn after_names(text: &str, at: &mut Vec<Range<usize>>) {
    let low = text.to_ascii_lowercase();
    let b = low.as_bytes();
    let line_end = |i: usize| low[i..].find(['\n', '\r']).map_or(low.len(), |n| i + n);
    let spaces = |mut i: usize| {
        while matches!(b.get(i), Some(b' ' | b'\t')) {
            i += 1;
        }
        i
    };
    for name in HEADERS {
        at.extend(low.match_indices(name).map(|(i, _)| spaces(i + name.len())..line_end(i)).filter(|r| r.start < r.end));
    }
    for kind in ["bearer ", "basic "] {
        for (i, _) in low.match_indices(kind) {
            let from = i + kind.len();
            let to = low[from..].find(|c: char| !(c.is_ascii_alphanumeric() || "+/=._~-".contains(c))).map_or(low.len(), |n| from + n);
            // (Not "Basic authentication".)
            if to - from >= 8 && text[from..to].bytes().any(|b| !b.is_ascii_lowercase()) {
                at.push(from..to);
            }
        }
    }
    for name in NAMES {
        for (i, _) in low.match_indices(name) {
            // (A word of its own, not the end of a longer one: "bypass=", but "access_token=".)
            if i > 0 && b[i - 1].is_ascii_alphanumeric() {
                continue;
            }
            let after = i + name.len();
            // <wsse:Password Type="…">VALUE</wsse:Password>
            if i > 0
                && matches!(b[i - 1], b'<' | b':')
                && let Some(gt) = low[after..line_end(after)].find('>')
                && !low[after..after + gt].contains('<')
            {
                let from = after + gt + 1;
                at.push(from..low[from..].find('<').map_or(low.len(), |n| from + n));
                continue;
            }
            let quoted = matches!(b.get(after), Some(b'"' | b'\''));
            let sep = spaces(after + quoted as usize);
            let (Some(b'=') | Some(b':')) = b.get(sep) else { continue };
            let from = spaces(sep + 1);
            let to = match b.get(from) {
                Some(q @ (b'"' | b'\'')) => closing(b, from + 1, *q),
                // ("the password: 401 Unauthorized" is a sentence.)
                _ if b[sep] == b':' => continue,
                _ => {
                    let rest = &low[from..];
                    let camera = ["_password=", "_channel=", "_stream=", "_subtype="];
                    let end = rest.find(|c: char| c.is_whitespace() || "&\"',;)}]<>#?".contains(c));
                    from + camera.iter().filter_map(|s| rest.find(s)).chain(end).min().unwrap_or(rest.len())
                }
            };
            let from = if matches!(b.get(from), Some(b'"' | b'\'')) { from + 1 } else { from };
            if from < to {
                at.push(from..to);
            }
        }
    }
}

/// Where a quoted value that starts at `from` ends.
fn closing(b: &[u8], from: usize, quote: u8) -> usize {
    let mut i = from;
    while i < b.len() && b[i] != quote && b[i] != b'\n' {
        i += if b[i] == b'\\' { 2 } else { 1 };
    }
    i.min(b.len())
}

/// Where `what` stands in `text`, but not as a part of a longer word.
fn whole(text: &str, what: &str, at: &mut Vec<Range<usize>>) {
    let word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    for (i, _) in text.match_indices(what) {
        let end = i + what.len();
        let starts_in_word = word(what.chars().next()) && word(text[..i].chars().next_back());
        let ends_in_word = word(what.chars().next_back()) && word(text[end..].chars().next());
        if !starts_in_word && !ends_in_word {
            at.push(i..end);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::text as hide;
    use super::*;

    #[test]
    fn takes_out_what_looks_like_a_secret() {
        for (said, written) in [
            ("[tcp] Error opening input file rtsp://admin:hunter2@10.0.0.5:554/s1.", "[tcp] Error opening input file rtsp://admin:****@10.0.0.5:554/s1."),
            ("a rtsp://u:p1@h/x, b=rtsp://u:p2@h2/y?password=p3&channel=1", "a rtsp://u:****@h/x, b=rtsp://u:****@h2/y?password=****&channel=1"),
            ("GET /user=admin_password=s3cret_channel=1_stream=0.sdp?real_stream", "GET /user=admin_password=****_channel=1_stream=0.sdp?real_stream"),
            ("{\"url\":\"rtsp://a:b@h/1\",\"token\": \"ab\\\"c\",\"n\":1}", "{\"url\":\"rtsp://a:****@h/1\",\"token\": \"****\",\"n\":1}"),
            ("password = \"my pass\"\nname = \"Door\"", "password = \"****\"\nname = \"Door\""),
            ("Authorization: Digest username=\"admin\", response=\"9f\"\r\nHost: cam", "Authorization: ****\r\nHost: cam"),
            ("refused with Bearer eyJhbGci.x-y_z, again", "refused with Bearer ****, again"),
            ("<wsse:Password Type=\"http://x#PasswordDigest\">q1w2e3=</wsse:Password>", "<wsse:Password Type=\"http://x#PasswordDigest\">****</wsse:Password>"),
            ("https://api.example.com/send?access_token=abc123&x=1", "https://api.example.com/send?access_token=****&x=1"),
            ("--password=\"x y\" --user me", "--password=\"****\" --user me"),
        ] {
            assert_eq!(hide(said), written);
        }
    }

    #[test]
    fn leaves_the_rest_as_it_is() {
        for said in [
            "the camera refused the password: 401 Unauthorized",
            "this camera needs Basic authentication, or a token",
            "bypass=1 compass=north, 3 passes",
            "rtsp://10.0.0.5:554/Streaming/Channels/101?transportmode=unicast",
            "[Garage] main stream: disconnected (Connection refused)",
            "tapo: the password was refused",
            "é ü: ://",
            "",
        ] {
            assert!(matches!(hide(said), Cow::Borrowed(s) if s == said), "{said} → {}", hide(said));
        }
    }

    #[test]
    fn takes_out_the_secrets_of_the_settings() {
        know(["Tr0ub4dor&3".to_string(), "0xk".to_string(), "sentence-in-hide-test".to_string()]);
        assert_eq!(hide("login Tr0ub4dor&3 or Tr0ub4dor%263 failed"), "login **** or **** failed");
        assert_eq!(hide("a sentence-in-hide-test, sentence-in-hide-tests"), "a ****, sentence-in-hide-tests", "only whole ones");
        assert_eq!(hide("0xk is too short to look for"), "0xk is too short to look for");
        // A password in an address that is known as well: hidden once.
        assert_eq!(hide("rtsp://a:Tr0ub4dor&3@10.0.0.5/x"), "rtsp://a:****@10.0.0.5/x");
    }
}
