//! What MP4 files are made of: boxes one after another, each with its length and a name of four letters in front, and more
//! boxes inside some of them. For all that look into a recording: its repair after a power cut (`mp4fix.rs`), its index for
//! playback (`hls.rs`), live video (`livemux.rs`), its picture's height (`library.rs`).

use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

/// A number of 4 bytes at `at`.
pub fn be32(b: &[u8], at: usize) -> Option<u32> {
    b.get(at..)?.first_chunk().map(|x| u32::from_be_bytes(*x))
}

/// A number of 8 bytes at `at`.
pub fn be64(b: &[u8], at: usize) -> Option<u64> {
    b.get(at..)?.first_chunk().map(|x| u64::from_be_bytes(*x))
}

/// The front of a box.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Head {
    pub name: [u8; 4],
    /// How long this front is.
    pub len: u64,
    /// How long the whole box is, with its front. (0: it goes on to the end of the file.)
    pub size: u64,
}

impl Head {
    /// The front of the box that `b` starts with; None if it isn't all there.
    pub fn of(b: &[u8]) -> Option<Head> {
        let name = *b.get(4..)?.first_chunk()?;
        Some(match be32(b, 0)? {
            // (Over 4 GB: its length comes after the name.)
            1 => Head { name, len: 16, size: be64(b, 8)? },
            n => Head { name, len: 8, size: n.into() },
        })
    }

    /// The front of the box that starts where `f` is.
    pub fn read(f: &mut impl Read) -> io::Result<Head> {
        let mut b = [0; 16];
        f.read_exact(&mut b[..8])?;
        if be32(&b, 0) == Some(1) {
            f.read_exact(&mut b[8..])?;
        }
        Head::of(&b).ok_or_else(|| io::ErrorKind::InvalidData.into())
    }
}

/// The boxes in `b`, up to the first that isn't whole: their names, and what is in them.
pub fn boxes(mut b: &[u8]) -> impl Iterator<Item = (&[u8; 4], &[u8])> {
    std::iter::from_fn(move || {
        let head = Head::of(b)?;
        let size = usize::try_from(head.size).ok()?;
        let item = (b.get(4..)?.first_chunk()?, b.get(head.len as usize..size)?);
        b = &b[size..];
        Some(item)
    })
}

/// What is in a file's description of itself (`moov`): at the front, or behind the video in some files.
pub fn moov(path: &Path) -> Option<Vec<u8>> {
    const MOST: u64 = 64 << 20;
    let mut f = std::fs::File::open(path).ok()?;
    let mut pos = 0u64;
    loop {
        f.seek(SeekFrom::Start(pos)).ok()?;
        let head = Head::read(&mut f).ok()?;
        let size = if head.size == 0 { u64::MAX } else { head.size };
        let inside = size.checked_sub(head.len)?;
        if &head.name == b"moov" {
            let mut moov = Vec::new();
            f.take(inside.min(MOST)).read_to_end(&mut moov).ok()?;
            return Some(moov);
        }
        pos = pos.checked_add(size)?;
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A box, for the tests of all who read them.
    pub fn a_box(name: &[u8; 4], inside: &[u8]) -> Vec<u8> {
        [&(8 + inside.len() as u32).to_be_bytes()[..], name, inside].concat()
    }

    #[test]
    fn fronts_short_long_and_cut_off() {
        assert_eq!(Head::of(&a_box(b"moof", b"abc")), Some(Head { name: *b"moof", len: 8, size: 11 }));
        let long = [&1u32.to_be_bytes()[..], b"mdat", &(5u64 << 32).to_be_bytes()].concat();
        assert_eq!(Head::of(&long), Some(Head { name: *b"mdat", len: 16, size: 5 << 32 }));
        assert_eq!(Head::read(&mut &long[..]).unwrap(), Head::of(&long).unwrap());
        for cut in [&long[..15], &long[..7], &[]] {
            assert_eq!(Head::of(cut), None);
            assert_eq!(Head::read(&mut &cut[..]).unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
        }
    }

    #[test]
    fn boxes_up_to_the_first_that_is_not_whole() {
        let mut b = [a_box(b"tfhd", b"1"), a_box(b"trun", b""), a_box(b"free", b"23456")].concat();
        let read = |b: &[u8]| boxes(b).map(|(n, i)| format!("{} {}", String::from_utf8_lossy(n), i.len())).collect::<Vec<_>>();
        assert_eq!(read(&b), ["tfhd 1", "trun 0", "free 5"]);
        b.pop();
        assert_eq!(read(&b), ["tfhd 1", "trun 0"]);
        // A length that can't be: shorter than its own front, or none.
        assert_eq!((read(b"\0\0\0\x07free"), read(b"\0\0\0\0free")), (vec![], vec![]));
    }

    #[test]
    fn the_description_wherever_it_is() {
        let p = std::env::temp_dir().join(format!("gaze-mp4-moov-{}.mp4", std::process::id()));
        let long = [&1u32.to_be_bytes()[..], b"mdat", &20u64.to_be_bytes(), b"data"].concat();
        for (file, want) in [
            ([a_box(b"ftyp", b"x"), long.clone(), a_box(b"moov", b"it")].concat(), Some(b"it".to_vec())),
            // (To the end of the file.)
            ([&a_box(b"ftyp", b"x")[..], b"\0\0\0\0moov", b"rest"].concat(), Some(b"rest".to_vec())),
            ([&a_box(b"ftyp", b"x")[..], b"\0\0\0\x03moov"].concat(), None),
            (long, None),
        ] {
            std::fs::write(&p, file).unwrap();
            assert_eq!(moov(&p), want);
        }
        let _ = std::fs::remove_file(&p);
    }
}
