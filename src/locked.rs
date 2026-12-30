//! A file locked with a password: the backup of the whole setup (Settings → Backup, `web/setup.rs`), so that
//! nobody can open it, or read what is in it, without the password of the account that exported it.
//!
//! The file: `MAGIC`, 16 random bytes, an empty sealed piece (it opens only with the right password, so a wrong one
//! is told apart from a damaged file, from the first `HEAD` bytes alone), then the content in pieces of 64 KB, each
//! sealed with ChaCha20-Poly1305. The key is made from the password and the random bytes with Argon2id (64 MB of
//! memory, three passes): trying passwords is slow. Every file has a key of its own, so a piece's number, and
//! whether it is the last, are its nonce: pieces left out, moved or cut off at the end don't open.

use anyhow::{Result, anyhow, bail, ensure};
use ring::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey};
use std::io::{Read, Write};

/// The first bytes of a locked file (another way of locking gets another number).
const MAGIC: &[u8] = b"GAZE-LOCKED-1\n";
const SALT: usize = 16;
const TAG: usize = 16;
const PIECE: usize = 64 * 1024;
/// How much of the file says whether a password is the right one.
pub const HEAD: usize = MAGIC.len() + SALT + TAG;

/// Does a file that starts like this need a password?
pub fn is_locked(head: &[u8]) -> bool {
    head.starts_with(MAGIC)
}

fn key(password: &str, salt: &[u8]) -> Result<LessSafeKey> {
    let how = argon2::Params::new(64 * 1024, 3, 1, Some(32)).map_err(|e| anyhow!("{e}"))?;
    let mut k = [0u8; 32];
    argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, how).hash_password_into(password.as_bytes(), salt, &mut k).map_err(|e| anyhow!("{e}"))?;
    Ok(LessSafeKey::new(UnboundKey::new(&CHACHA20_POLY1305, &k).map_err(|_| anyhow!("the key can't be used"))?))
}

fn nonce(piece: u64, last: bool) -> Nonce {
    let mut n = [0u8; 12];
    n[..8].copy_from_slice(&piece.to_be_bytes());
    n[11] = last as u8;
    Nonce::assume_unique_for_key(n)
}

/// The key of a locked file, from its first `HEAD` bytes. `None`: not its password.
fn key_of(head: &[u8], password: &str) -> Result<Option<LessSafeKey>> {
    ensure!(is_locked(head) && head.len() >= HEAD, "this isn't a locked backup, or it is cut short");
    let k = key(password, &head[MAGIC.len()..MAGIC.len() + SALT])?;
    let mut check = head[MAGIC.len() + SALT..HEAD].to_vec();
    Ok(k.open_in_place(nonce(0, false), Aad::empty(), &mut check).is_ok().then_some(k))
}

/// Is this the password of the file that starts like this? Slow on purpose.
pub fn opens(head: &[u8], password: &str) -> Result<bool> {
    Ok(key_of(head, password)?.is_some())
}

/// Locks what is written to it. Only a file that was `finish`ed can be opened again.
pub struct Locker<W: Write> {
    out: W,
    key: LessSafeKey,
    piece: Vec<u8>,
    n: u64,
}

impl<W: Write> Locker<W> {
    pub fn new(mut out: W, password: &str) -> Result<Self> {
        ensure!(!password.is_empty(), "a locked file needs a password");
        let mut salt = [0u8; SALT];
        rand_core::RngCore::try_fill_bytes(&mut rand_core::OsRng, &mut salt).map_err(|e| anyhow!("{e}"))?;
        out.write_all(MAGIC)?;
        out.write_all(&salt)?;
        let mut me = Locker { out, key: key(password, &salt)?, piece: Vec::with_capacity(PIECE + TAG), n: 0 };
        me.seal(false)?;
        Ok(me)
    }

    fn seal(&mut self, last: bool) -> std::io::Result<()> {
        self.key.seal_in_place_append_tag(nonce(self.n, last), Aad::empty(), &mut self.piece).map_err(|_| std::io::Error::other("the file couldn't be locked"))?;
        self.out.write_all(&self.piece)?;
        self.piece.clear();
        self.n += 1;
        Ok(())
    }

    pub fn finish(mut self) -> std::io::Result<W> {
        self.seal(true)?;
        self.out.flush()?;
        Ok(self.out)
    }
}

impl<W: Write> Write for Locker<W> {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        // (A full piece waits for more to come: the last one is sealed as such.)
        if self.piece.len() == PIECE {
            self.seal(false)?;
        }
        let n = b.len().min(PIECE - self.piece.len());
        self.piece.extend_from_slice(&b[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.out.flush()
    }
}

/// Unlock a whole file into `out`. What was written there counts only when this succeeds.
pub fn unlock(mut from: impl Read, password: &str, mut out: impl Write) -> Result<()> {
    let mut read = |n: usize| {
        let mut b = Vec::with_capacity(n);
        from.by_ref().take(n as u64).read_to_end(&mut b).map(|_| b)
    };
    let Some(key) = key_of(&read(HEAD)?, password)? else { bail!("that isn't the password this backup was made with") };
    let (mut piece, mut n) = (read(PIECE + TAG)?, 1);
    loop {
        let next = read(PIECE + TAG)?;
        let last = next.is_empty();
        let plain = key.open_in_place(nonce(n, last), Aad::empty(), &mut piece).map_err(|_| anyhow!("this backup is damaged or incomplete: nothing was imported"))?;
        out.write_all(plain)?;
        if last {
            return Ok(out.flush()?);
        }
        (piece, n) = (next, n + 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lock(content: &[u8], password: &str) -> Vec<u8> {
        let mut l = Locker::new(Vec::new(), password).unwrap();
        l.write_all(content).unwrap();
        l.finish().unwrap()
    }

    #[test]
    fn only_its_password_opens_a_locked_file() {
        // (Nothing, a little, exactly one piece, exactly two, and a bit more.)
        for size in [0, 5, PIECE, 2 * PIECE, 2 * PIECE + 77] {
            let content: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
            let file = lock(&content, "Tūī in the kōwhai");
            assert!(is_locked(&file) && opens(&file[..HEAD], "Tūī in the kōwhai").unwrap());
            let mut back = Vec::new();
            unlock(&file[..], "Tūī in the kōwhai", &mut back).unwrap();
            assert!(back == content, "{size} bytes come back as they were");
        }
        let file = lock(b"rtsp://admin:secret@192.0.2.9/", "right password");
        assert!(!file.windows(6).any(|w| w == b"secret"), "nothing of it can be read");
        assert!(!opens(&file[..HEAD], "wrong password").unwrap());
        let mut out = Vec::new();
        assert!(unlock(&file[..], "wrong password", &mut out).unwrap_err().to_string().contains("isn't the password"));
        assert!(out.is_empty());
        // The same content and password never make the same file.
        assert_ne!(file, lock(b"rtsp://admin:secret@192.0.2.9/", "right password"));
        assert!(Locker::new(Vec::new(), "").is_err());
        assert!(!is_locked(b"PK\x03\x04") && opens(b"PK\x03\x04", "x").is_err());
    }

    #[test]
    fn a_damaged_or_shortened_file_is_refused() {
        let file = lock(&vec![7; 2 * PIECE + 100], "a password");
        let refused = |b: &[u8]| unlock(b, "a password", std::io::sink()).unwrap_err().to_string().contains("damaged or incomplete");
        assert!(unlock(&file[..], "a password", std::io::sink()).is_ok());
        let first = HEAD + PIECE + TAG;
        assert!(refused(&file[..HEAD]) && refused(&file[..first]) && refused(&file[..file.len() - 1]));
        let mut changed = file.clone();
        changed[first + 9] ^= 1;
        assert!(refused(&changed));
        // Two pieces swapped.
        let mut swapped = file[..HEAD].to_vec();
        swapped.extend(&file[first..first + PIECE + TAG]);
        swapped.extend(&file[HEAD..first]);
        swapped.extend(&file[first + PIECE + TAG..]);
        assert!(refused(&swapped));
    }
}
