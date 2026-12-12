//! How a GAZE Windows Notifier download carries its connection: the
//! program (`GAZE-Windows-Notifier.exe`) with the connection's details
//! added at its end.
//! Windows runs the program as usual and ignores what follows it; the
//! notifier reads it back on its first start. Shared by GAZE, which makes
//! the download (`notifier.rs`), and the notifier itself (`notifier/main.rs`).
//!
//! Layout: the program, the details as JSON, the JSON's length (8 bytes,
//! little-endian), then `MAGIC`.

use serde::{Deserialize, Serialize};

const MAGIC: &[u8; 8] = b"GAZENTF1";
/// Details bigger than this are not believed.
const MAX: u64 = 256 * 1024;

/// Where the notifier finds GAZE and how it signs in.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Conn {
    /// GAZE's address as the browser had it, ending in "/" (http://192.168.1.20:8080/).
    pub url: String,
    /// An access token of the account that made the download ("gaze_…").
    pub token: String,
    /// The token's ID, so "Remove" in the notifier can take it back.
    #[serde(default)]
    pub token_id: String,
    /// The account's name (shown in the notifier's menu).
    #[serde(default)]
    pub user: String,
    /// GAZE's own https certificate (PEM) when it made one itself, so the
    /// notifier trusts that one certificate and no other unknown one.
    #[serde(default)]
    pub cert: String,
}

/// The program with `conn` added at its end (an earlier connection is replaced; made by GAZE).
#[allow(dead_code)]
pub fn pack(program: &[u8], conn: &Conn) -> Vec<u8> {
    let program = strip(program);
    let json = serde_json::to_vec(conn).unwrap_or_default();
    let mut out = Vec::with_capacity(program.len() + json.len() + 16);
    out.extend_from_slice(program);
    out.extend_from_slice(&json);
    out.extend_from_slice(&(json.len() as u64).to_le_bytes());
    out.extend_from_slice(MAGIC);
    out
}

/// The connection added to this program, if any (read by the notifier).
#[allow(dead_code)]
pub fn unpack(file: &[u8]) -> Option<Conn> {
    let (json, _) = split(file)?;
    serde_json::from_slice(json).ok()
}

/// The program without any connection added to it.
pub fn strip(file: &[u8]) -> &[u8] {
    split(file).map(|(_, p)| p).unwrap_or(file)
}

/// (the details, the program before them).
fn split(file: &[u8]) -> Option<(&[u8], &[u8])> {
    let n = file.len();
    if n < 16 || &file[n - 8..] != MAGIC {
        return None;
    }
    let len = u64::from_le_bytes(file[n - 16..n - 8].try_into().ok()?);
    if len > MAX || len as usize > n - 16 {
        return None;
    }
    let start = n - 16 - len as usize;
    Some((&file[start..n - 16], &file[..start]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connection_rides_on_the_end_of_the_program() {
        let exe = b"MZ\x90\x00 pretend program".to_vec();
        assert_eq!(unpack(&exe), None);
        let c = Conn { url: "http://gaze:8080/".into(), token: "gaze_abc".into(), token_id: "t1".into(), user: "sam".into(), cert: String::new() };
        let packed = pack(&exe, &c);
        assert!(packed.starts_with(&exe));
        assert_eq!(unpack(&packed), Some(c.clone()));
        assert_eq!(strip(&packed), &exe[..]);
        // Packed again (a second download from a copy): one connection, the new one.
        let c2 = Conn { token: "gaze_new".into(), ..c };
        let again = pack(&packed, &c2);
        assert_eq!(unpack(&again), Some(c2));
        assert_eq!(again.len(), packed.len());
        // A damaged end: nothing believed.
        let mut bad = packed.clone();
        let n = bad.len();
        bad[n - 12] = 0xff;
        assert_eq!(unpack(&bad), None);
    }
}
