//! Release signatures: whether a downloaded program (GAZE, the watchdog,
//! the Windows notifier) was published by whoever holds the release key.
//!
//! Every release file has a checksum file (`<file>.sha256`) published next
//! to it. On its own, that only catches a damaged download: anyone able to
//! change the release could change both. With a release key, the release
//! workflow also signs each checksum file (`<file>.sha256.sig`: Ed25519,
//! 64 bytes), and a GAZE built with the key's public half
//! (`GAZE_UPDATE_PUBKEY`, 64 hex digits, given at build time) installs
//! only what that key signed. A GAZE built without a key works as before
//! (the checksum alone), so this does nothing until a key is set up
//! (UPDATES.md, "Signed releases").
//!
//! Shared by GAZE and the watchdog (`#[path]`), so it uses only `ring`.

/// The release key's public half this program was built with, if any.
const PUBLIC_KEY: Option<&str> = option_env!("GAZE_UPDATE_PUBKEY");

/// Whether this program checks signatures (it was built with a key).
pub fn required() -> bool {
    PUBLIC_KEY.is_some_and(|k| !k.trim().is_empty())
}

/// Check a release file's checksum file (its exact bytes) against its
/// signature. `sig` is None when the release has none.
pub fn check(sha256_file: &[u8], sig: Option<&[u8]>) -> Result<(), String> {
    check_with(PUBLIC_KEY, sha256_file, sig)
}

fn check_with(key: Option<&str>, sha256_file: &[u8], sig: Option<&[u8]>) -> Result<(), String> {
    let Some(key) = key.map(str::trim).filter(|k| !k.is_empty()) else {
        return Ok(()); // built without a key: the checksum alone, as before
    };
    let Some(key) = hex32(key) else {
        return Err("this GAZE was built with a release key that isn't valid, so it can't check updates: nothing was changed".into());
    };
    let Some(sig) = sig else {
        return Err("this release isn't signed, and this GAZE installs only signed releases: nothing was changed".into());
    };
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, key)
        .verify(sha256_file, sig)
        .map_err(|_| "this release's signature doesn't match GAZE's release key: nothing was changed".to_string())
}

/// 64 hex digits → 32 bytes.
fn hex32(s: &str) -> Option<[u8; 32]> {
    let b = s.as_bytes();
    if b.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, pair) in b.chunks(2).enumerate() {
        out[i] = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::KeyPair;

    #[test]
    fn only_what_the_release_key_signed_is_installed() {
        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = ring::signature::Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let pair = ring::signature::Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
        let key: String = pair.public_key().as_ref().iter().map(|b| format!("{b:02x}")).collect();
        let file = b"5f2b0c8e0d1c4a7b9e3f6a1d2c4b8e9f0a1b2c3d4e5f60718293a4b5c6d7e8f9\n";
        let sig = pair.sign(file);
        // Signed by the key: installed.
        assert!(check_with(Some(&key), file, Some(sig.as_ref())).is_ok());
        assert!(check_with(Some(&key.to_uppercase()), file, Some(sig.as_ref())).is_ok());
        // A changed checksum, a missing or wrong signature: refused.
        let mut other = file.to_vec();
        other[0] = b'6';
        assert!(check_with(Some(&key), &other, Some(sig.as_ref())).is_err());
        assert!(check_with(Some(&key), file, None).is_err());
        assert!(check_with(Some(&key), file, Some(&[0u8; 64])).is_err());
        // A key that isn't one refuses everything (never "no key").
        assert!(check_with(Some("abc"), file, Some(sig.as_ref())).is_err());
        // Built without a key (or an empty one, as an unset workflow variable gives): as before.
        assert!(check_with(None, file, None).is_ok());
        assert!(check_with(Some(""), file, None).is_ok());
    }
}
