//! Recordings played as one continuous stream (HLS).
//!
//! Recordings are fragmented MP4 files of a few minutes each: a header,
//! then a small piece (`moof` + `mdat`) for every key frame. Played as files,
//! the browser has no index of those pieces: jumping into a file meant
//! downloading it up to that point, and every file change reloaded the
//! player (a black blink). Here each file is indexed (where each piece is
//! and how long it lasts, read from the box headers only) and a time range
//! of one camera is described as a single HLS playlist of byte ranges of
//! the files. The player fetches only the pieces it needs, buffers ahead,
//! and plays across files without a break. Nothing is converted or copied.

use crate::clock::{DateTime, Local};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// A piece of a file: bytes `off..off+len`, `dur` seconds long.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Piece {
    pub off: u64,
    pub len: u64,
    pub dur: f64,
}

#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct FileIndex {
    /// Bytes of the header (`ftyp` + `moov`): the init segment.
    pub init_len: u64,
    /// Seconds before the first piece (from its decode time).
    pub start: f64,
    pub pieces: Vec<Piece>,
}

fn be32(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(i..i + 4)?.try_into().ok()?))
}
fn be64(b: &[u8], i: usize) -> Option<u64> {
    Some(u64::from_be_bytes(b.get(i..i + 8)?.try_into().ok()?))
}

/// Child boxes of a box body: (type, body).
fn boxes(b: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    let mut i = 0;
    std::iter::from_fn(move || {
        let size = be32(b, i)? as usize;
        let (hdr, size) = if size == 1 { (16, be64(b, i + 8)? as usize) } else { (8, size) };
        if size < hdr || i + size > b.len() {
            return None;
        }
        let item = (&b[i + 4..i + 8], &b[i + hdr..i + size]);
        i += size;
        Some(item)
    })
}

/// The video track of a `moov`: (track id, timescale, default sample duration).
/// Is a video file marked as turned by a quarter or a half ("Rotate picture")? None when that can't be read.
pub fn turned(path: &Path) -> Option<bool> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let (mut at, len) = (0u64, f.metadata().ok()?.len());
    // The index: at the front, or behind the video in some files.
    while at + 8 <= len {
        let mut head = [0u8; 16];
        f.seek(SeekFrom::Start(at)).ok()?;
        let n = if at + 16 <= len { 16 } else { 8 };
        f.read_exact(&mut head[..n]).ok()?;
        let (skip, size) = match be32(&head, 0)? {
            0 => (8, len - at),
            1 => (16, be64(&head, 8)?),
            n => (8, u64::from(n)),
        };
        if size < skip {
            return None;
        }
        if &head[4..8] == b"moov" {
            let mut moov = Vec::new();
            f.seek(SeekFrom::Start(at + skip)).ok()?;
            f.take((size - skip).min(32 << 20)).read_to_end(&mut moov).ok()?;
            return Some(boxes(&moov).filter(|(t, _)| t == b"trak").flat_map(|(_, b)| boxes(b)).any(|(t, b)| t == b"tkhd" && turned_track(b)));
        }
        at = at.checked_add(size)?;
    }
    None
}

/// The picture's matrix in a track's header: a quarter turn has nothing on its diagonal, a half turn is negative there.
fn turned_track(tkhd: &[u8]) -> bool {
    let m = if tkhd.first() == Some(&1) { 52 } else { 40 };
    let v = |i: usize| be32(tkhd, m + 4 * i).map(|x| x as i32);
    match (v(0), v(1)) {
        (Some(0), Some(b)) => b != 0,
        (Some(a), Some(0)) => a < 0,
        _ => false,
    }
}

fn video_track(moov: &[u8]) -> Option<(u32, u32, u32)> {
    let mut trex = HashMap::new();
    let mut found = None;
    for (t, body) in boxes(moov) {
        match t {
            b"trak" => {
                let (mut id, mut scale, mut video) = (0, 0, false);
                for (t2, b2) in boxes(body) {
                    if t2 == b"tkhd" {
                        id = if b2.first() == Some(&1) { be32(b2, 20)? } else { be32(b2, 12)? };
                    } else if t2 == b"mdia" {
                        for (t3, b3) in boxes(b2) {
                            if t3 == b"mdhd" {
                                scale = if b3.first() == Some(&1) { be32(b3, 20)? } else { be32(b3, 12)? };
                            } else if t3 == b"hdlr" {
                                video = b3.get(8..12) == Some(b"vide");
                            }
                        }
                    }
                }
                if video && found.is_none() && scale > 0 {
                    found = Some((id, scale));
                }
            }
            b"mvex" => {
                for (t2, b2) in boxes(body) {
                    if t2 == b"trex" {
                        trex.insert(be32(b2, 4)?, be32(b2, 12)?);
                    }
                }
            }
            _ => {}
        }
    }
    let (id, scale) = found?;
    Some((id, scale, trex.get(&id).copied().unwrap_or(0)))
}

/// Decode time and length (in timescale units) of the video in a `moof`.
fn moof_video(moof: &[u8], track: u32, default_dur: u32) -> Option<(u64, u64)> {
    for (t, traf) in boxes(moof) {
        if t != b"traf" {
            continue;
        }
        let (mut id, mut def, mut base, mut total) = (0, default_dur, 0u64, 0u64);
        for (t2, b) in boxes(traf) {
            match t2 {
                b"tfhd" => {
                    let flags = be32(b, 0)? & 0xff_ffff;
                    id = be32(b, 4)?;
                    let mut i = 8;
                    if flags & 0x1 != 0 {
                        i += 8;
                    }
                    if flags & 0x2 != 0 {
                        i += 4;
                    }
                    if flags & 0x8 != 0 {
                        def = be32(b, i)?;
                    }
                }
                b"tfdt" => base = if b.first() == Some(&1) { be64(b, 4)? } else { be32(b, 4)? as u64 },
                b"trun" => {
                    let flags = be32(b, 0)? & 0xff_ffff;
                    let n = be32(b, 4)? as usize;
                    let mut i = 8;
                    if flags & 0x1 != 0 {
                        i += 4;
                    }
                    if flags & 0x4 != 0 {
                        i += 4;
                    }
                    let per = [0x100, 0x200, 0x400, 0x800].iter().filter(|f| flags & **f != 0).count() * 4;
                    if flags & 0x100 != 0 {
                        for s in 0..n {
                            total += be32(b, i + s * per)? as u64;
                        }
                    } else {
                        total += def as u64 * n as u64;
                    }
                }
                _ => {}
            }
        }
        if id == track {
            return Some((base, total));
        }
    }
    None
}

/// Where indexing a file got to: carried on from there when it has grown
/// (a file being recorded), instead of reading it from the start again.
#[derive(Clone, Copy, Default)]
struct Resume {
    pos: u64,
    track: Option<(u32, u32, u32)>,
}

/// Index a fragmented MP4 file (only complete pieces: a file still being
/// recorded is indexed as far as it's written).
#[cfg_attr(not(test), allow(dead_code))]
pub fn index_file(path: &Path) -> Option<FileIndex> {
    let len = std::fs::metadata(path).ok()?.len();
    index_from(path, len, FileIndex::default(), Resume::default()).map(|x| x.0)
}

fn index_from(path: &Path, len: u64, mut out: FileIndex, from: Resume) -> Option<(FileIndex, Resume)> {
    // Read in large pieces: the box headers are only a few bytes apart, and
    // on a network drive (NAS) hundreds of small reads were far slower
    // than reading on through the file.
    let mut f = std::io::BufReader::with_capacity(2 << 20, std::fs::File::open(path).ok()?);
    let mut at = 0u64; // where the reader is
    let mut pos = from.pos;
    let mut track = from.track;
    // After the last complete piece: where to carry on next time.
    let mut done = from;
    let mut pending: Option<(u64, f64, f64)> = None; // moof start, start, duration
    while pos + 8 <= len {
        // (Forward within what's been read: no new read from the disk.)
        if pos != at {
            if pos > at && pos - at < (1 << 30) {
                f.seek_relative((pos - at) as i64).ok()?;
            } else {
                f.seek(SeekFrom::Start(pos)).ok()?;
            }
            at = pos;
        }
        let mut h = [0u8; 16];
        f.read_exact(&mut h[..8]).ok()?;
        at += 8;
        let mut size = u32::from_be_bytes(h[0..4].try_into().ok()?) as u64;
        let mut hdr = 8u64;
        if size == 1 {
            f.read_exact(&mut h[8..16]).ok()?;
            at += 8;
            size = u64::from_be_bytes(h[8..16].try_into().ok()?);
            hdr = 16;
        } else if size == 0 {
            break; // runs to the end: still being written
        }
        if size < hdr || pos + size > len {
            break; // not complete yet
        }
        let kind = [h[4], h[5], h[6], h[7]];
        match &kind {
            b"moov" | b"moof" => {
                if size > 64 << 20 {
                    return None;
                }
                let mut body = vec![0; (size - hdr) as usize];
                f.read_exact(&mut body).ok()?;
                at += size - hdr;
                if &kind == b"moov" {
                    track = video_track(&body);
                    out.init_len = pos + size;
                    done = Resume { pos: pos + size, track };
                } else if let Some((id, scale, def)) = track
                    && let Some((base, dur)) = moof_video(&body, id, def)
                {
                    let (s, d) = (base as f64 / scale as f64, dur as f64 / scale as f64);
                    if out.pieces.is_empty() && pending.is_none() {
                        out.start = s;
                    }
                    pending = Some((pos, s, d));
                }
            }
            b"mdat" => {
                if let Some((p0, _, d)) = pending.take() {
                    out.pieces.push(Piece { off: p0, len: pos + size - p0, dur: d });
                    done = Resume { pos: pos + size, track };
                }
            }
            _ => {}
        }
        pos += size;
    }
    (track.is_some() && out.init_len > 0 && !out.pieces.is_empty()).then_some((out, done))
}

static STORE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Where indexes of finished recordings are kept (on this computer, so a
/// recording on a NAS is only ever indexed once).
pub fn init(data_dir: &Path) {
    let _ = STORE.set(data_dir.join("hlsidx"));
}

/// Where the saved index of a finished file is kept. Named by the file's folder and name (not its whole path), so the
/// index made while the recording was on this computer is found again when the file has moved to deep storage (the
/// same camera folder name and file name on the network drive): the first look at older footage needed every file's
/// index again, read from the network drive piece by piece.
fn stored(path: &Path, len: u64) -> Option<PathBuf> {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    path.components().rev().take(2).for_each(|c| c.as_os_str().hash(&mut h));
    Some(STORE.get()?.join(format!("{:016x}-{len:x}.json", h.finish())))
}

/// The older name of the same thing (by the whole path): still read, so what was indexed before is not made again.
fn stored_legacy(path: &Path, len: u64) -> Option<PathBuf> {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut h);
    Some(STORE.get()?.join(format!("{:016x}-{len:x}.json", h.finish())))
}

/// Indexes of files, kept while the file doesn't change; a file that grew
/// (being recorded) is indexed on from where it got to; a finished one is
/// also kept on this computer's disk. (The last item: the file was finished
/// when indexed, so its length is final.)
type Cache = HashMap<PathBuf, (u64, Arc<FileIndex>, Resume, bool)>;
static CACHE: Mutex<Option<Cache>> = Mutex::new(None);

/// How long a file plays, from its index, if it is already in memory (no
/// disk read: for the timeline, which must answer at once). Only for a file
/// that was finished when indexed: one indexed while it was being recorded
/// (watched near "now") has grown since, and the timeline cut it short there,
/// showing a gap until the page was reloaded and the file indexed again.
pub fn known_seconds(path: &Path) -> Option<f64> {
    let c = CACHE.lock().ok()?;
    let (_, ix, _, done) = c.as_ref()?.get(path)?;
    if !done {
        return None;
    }
    Some(ix.start + ix.pieces.iter().map(|p| p.dur).sum::<f64>())
}

pub fn index_cached(path: &Path) -> Option<Arc<FileIndex>> {
    let (len, modified) = crate::vstore::meta(path).ok()?;
    let had = CACHE.lock().ok()?.get_or_insert_with(HashMap::new).get(path).cloned();
    if let Some((l, ix, _, _)) = &had
        && *l == len
    {
        return Some(ix.clone());
    }
    let finished = modified.elapsed().is_ok_and(|e| e > std::time::Duration::from_secs(120)) && !crate::vstore::is_growing(path, modified);
    // Indexed before (a finished file), on this computer.
    let saved = if had.is_none() && finished {
        [stored(path, len), stored_legacy(path, len)].into_iter().flatten().find_map(|f| std::fs::read(f).ok().and_then(|b| serde_json::from_slice::<FileIndex>(&b).ok()))
    } else {
        None
    };
    let (ix, resume) = match saved {
        Some(ix) => (ix, Resume::default()),
        None => match had {
            // Grown since: carry on.
            Some((l, ix, r, _)) if l < len && r.pos > 0 => index_from(path, len, (*ix).clone(), r)?,
            _ => index_from(path, len, FileIndex::default(), Resume::default())?,
        },
    };
    if finished
        && let Some(f) = stored(path, len)
        && !f.exists()
    {
        let _ = std::fs::create_dir_all(f.parent().unwrap());
        if let Ok(t) = serde_json::to_vec(&ix) {
            let _ = crate::sync::write(&f, t);
        }
    }
    let ix = Arc::new(ix);
    let mut c = CACHE.lock().ok()?;
    let map = c.get_or_insert_with(HashMap::new);
    if map.len() > 20_000 {
        map.clear();
    }
    map.insert(path.to_path_buf(), (len, ix.clone(), resume, finished));
    Some(ix)
}

/// A finished recording whose index is already made (kept in memory or saved), so a playlist over it is quick.
fn indexed(path: &Path) -> bool {
    let Ok((len, modified)) = crate::vstore::meta(path) else { return true };
    // (Still being recorded: it is indexed as it grows, when a playlist asks.)
    if modified.elapsed().is_ok_and(|e| e < std::time::Duration::from_secs(120)) || crate::vstore::is_growing(path, modified) {
        return true;
    }
    stored(path, len).is_some_and(|f| f.exists()) || stored_legacy(path, len).is_some_and(|f| f.exists())
}

/// Keep the indexes of the last day's recordings ready. Opening the timeline after GAZE has been idle used
/// to index every file in view for every camera at once, reading their headers across the network drive in
/// the middle of the request: playlists took tens of seconds, some timed out, and a camera stayed empty until
/// the page was refreshed (by then the indexes were made). A few files at a time, newest first, when quiet.
pub async fn keep_indexed(m: Arc<crate::manager::Manager>) {
    tokio::time::sleep(std::time::Duration::from_secs(45)).await;
    loop {
        let mut todo: Vec<(DateTime<Local>, PathBuf)> = Vec::new();
        let since = Local::now() - crate::clock::Duration::hours(24);
        for c in m.cameras() {
            let (dir, tl_dir) = (c.dir.clone(), crate::storage::timeline_dir(&c.dir));
            let (recs, copies) = (crate::library::recordings(&c), crate::library::timeline_recordings(&c));
            let found = tokio::task::spawn_blocking(move || {
                let mut v = Vec::new();
                for (d, list) in [(dir, recs), (tl_dir, copies)] {
                    for r in list.into_iter().filter(|r| r.end >= since) {
                        let p = d.join(&r.name);
                        if !indexed(&p) {
                            v.push((r.start, p));
                        }
                    }
                }
                v
            })
            .await
            .unwrap_or_default();
            todo.extend(found);
        }
        todo.sort_by_key(|x| std::cmp::Reverse(x.0));
        for (_, p) in todo.into_iter().take(12) {
            crate::load::wait_for_cpu(85, std::time::Duration::from_secs(60)).await;
            // Someone watching comes first.
            if crate::vstore::watching() {
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            }
            let _ = tokio::task::spawn_blocking(move || index_cached(&p)).await;
        }
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
    }
}

/// Saved indexes of recordings deleted long ago: tidied now and then.
pub fn tidy_store(max_age_days: u64) {
    let Some(d) = STORE.get() else { return };
    let Ok(rd) = std::fs::read_dir(d) else { return };
    for e in rd.flatten() {
        if e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|a| a.as_secs() > max_age_days * 86400)) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// One file in a playlist: where it is, its URL (relative to the page) and
/// when it starts.
pub struct PlaylistFile {
    pub path: PathBuf,
    pub url: String,
    pub start: DateTime<Local>,
}

/// An HLS playlist of these files, in order. Pieces are grouped into parts
/// of about `part` seconds. URLs are made relative to the playlist: `up`
/// leads from where it's served back to the page (e.g. "../../../").
pub fn playlist(files: &[PlaylistFile], part: f64, up: &str) -> String {
    playlist_as(files, part, up, false)
}

/// The same; `live`: a playlist that keeps growing (up to now, more is
/// added as it's recorded): the player asks for it again every few seconds
/// and carries on without starting over.
pub fn playlist_as(files: &[PlaylistFile], part: f64, up: &str, live: bool) -> String {
    // Files whose index is not known yet (older footage on a network drive: every one needs its headers read, a round
    // trip each) are indexed side by side, not one after another.
    let todo: Vec<&PlaylistFile> = files.iter().filter(|f| !indexed(&f.path)).collect();
    if todo.len() > 2 {
        let next = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..8.min(todo.len()) {
                s.spawn(|| {
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(f) = todo.get(i) else { break };
                        let _ = index_cached(&f.path);
                    }
                });
            }
        });
    }
    let mut body = String::new();
    let mut longest: f64 = 1.0;
    let mut first = true;
    let mut end: Option<DateTime<Local>> = None;
    for file in files {
        let Some(ix) = index_cached(&file.path) else { continue };
        // Overlapping files (rare): the earlier one is kept. Ends are
        // measured from the pieces (a file's modified time can be later).
        let len: f64 = ix.pieces.iter().map(|p| p.dur).sum();
        let start = file.start + crate::clock::Duration::milliseconds((ix.start * 1000.0) as i64);
        if end.is_some_and(|e| start < e - crate::clock::Duration::seconds(2)) {
            continue;
        }
        end = Some(start + crate::clock::Duration::milliseconds((len * 1000.0) as i64));
        let url = format!("{up}{}", file.url);
        if !first {
            body.push_str("#EXT-X-DISCONTINUITY\n");
        }
        first = false;
        let _ = writeln!(body, "#EXT-X-MAP:URI=\"{url}\",BYTERANGE=\"{}@0\"", ix.init_len);
        // Group consecutive pieces (they're next to each other in the file).
        let mut t = ix.start;
        let mut i = 0;
        while i < ix.pieces.len() {
            let (off, mut len, mut dur) = (ix.pieces[i].off, ix.pieces[i].len, ix.pieces[i].dur);
            i += 1;
            while i < ix.pieces.len() && dur < part {
                len += ix.pieces[i].len;
                dur += ix.pieces[i].dur;
                i += 1;
            }
            let when = file.start + crate::clock::Duration::milliseconds((t * 1000.0) as i64);
            let _ = writeln!(body, "#EXT-X-PROGRAM-DATE-TIME:{}", when.format("%Y-%m-%dT%H:%M:%S%.3f%:z"));
            let _ = writeln!(body, "#EXTINF:{dur:.3},\n#EXT-X-BYTERANGE:{len}@{off}\n{url}");
            longest = longest.max(dur);
            t += dur;
        }
    }
    format!(
        "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:{}\n#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-PLAYLIST-TYPE:{}\n#EXT-X-INDEPENDENT-SEGMENTS\n{body}{}",
        longest.ceil() as u64,
        if live { "EVENT" } else { "VOD" },
        if live { "" } else { "#EXT-X-ENDLIST\n" }
    )
}

#[cfg(test)]
mod tests {
    fn bx(t: &[u8], body: &[u8]) -> Vec<u8> {
        [&((body.len() + 8) as u32).to_be_bytes()[..], t, body].concat()
    }
    fn full(v: u8, flags: u32, rest: &[u8]) -> Vec<u8> {
        [&(((v as u32) << 24) | flags).to_be_bytes()[..], rest].concat()
    }

    /// A small fragmented MP4: video track 1 at 90 kHz, `n` pieces of 2 s.
    fn sample(n: usize, cut_last: bool) -> Vec<u8> {
        let mut tkhd = vec![0u8; 80];
        tkhd[12..16].copy_from_slice(&1u32.to_be_bytes());
        let mut mdhd = vec![0u8; 20];
        mdhd[12..16].copy_from_slice(&90000u32.to_be_bytes());
        let mut hdlr = vec![0u8; 20];
        hdlr[8..12].copy_from_slice(b"vide");
        let trak = bx(b"trak", &[bx(b"tkhd", &tkhd), bx(b"mdia", &[bx(b"mdhd", &mdhd), bx(b"hdlr", &hdlr)].concat())].concat());
        let trex = bx(b"trex", &full(0, 0, &[1u32.to_be_bytes(), 1u32.to_be_bytes(), 3000u32.to_be_bytes(), 0u32.to_be_bytes(), 0u32.to_be_bytes()].concat()));
        let mut out = [bx(b"ftyp", b"isom\0\0\0\0"), bx(b"moov", &[trak, bx(b"mvex", &trex)].concat())].concat();
        for k in 0..n {
            // 60 samples of the default 3000 units = 2 s.
            let tfhd = bx(b"tfhd", &full(0, 0x20000, &1u32.to_be_bytes()));
            let tfdt = bx(b"tfdt", &full(1, 0, &((k as u64) * 180000).to_be_bytes()));
            let trun = bx(b"trun", &full(0, 0x200, &[&60u32.to_be_bytes()[..], &[0u8; 240][..]].concat()));
            out.extend(bx(b"moof", &bx(b"traf", &[tfhd, tfdt, trun].concat())));
            out.extend(bx(b"mdat", &vec![7u8; 500]));
        }
        if cut_last {
            out.truncate(out.len() - 100);
        }
        out
    }

    #[test]
    fn indexes_pieces_and_skips_an_unfinished_one() {
        let dir = std::env::temp_dir().join(format!("gaze-hls-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.mp4");
        std::fs::write(&p, sample(5, true)).unwrap();
        let ix = super::index_file(&p).unwrap();
        assert_eq!(ix.pieces.len(), 4);
        assert!(ix.pieces.iter().all(|x| (x.dur - 2.0).abs() < 1e-9));
        assert_eq!(ix.pieces[1].off, ix.pieces[0].off + ix.pieces[0].len);
        let pl = super::playlist(&[super::PlaylistFile { path: p.clone(), url: "media/c/rec/a.mp4".into(), start: crate::clock::Local::now() }], 4.0, "../../../");
        assert_eq!(pl.matches("#EXTINF:4.000").count(), 2);
        assert!(pl.contains(&format!("BYTERANGE=\"{}@0\"", ix.init_len)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_growing_file_is_indexed_on_from_where_it_got_to() {
        let dir = std::env::temp_dir().join(format!("gaze-hls-grow-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("g.mp4");
        let full = sample(6, false);
        // Part of it first (as while recording), then all of it.
        std::fs::write(&p, &full[..full.len() * 2 / 3]).unwrap();
        let a = super::index_cached(&p).unwrap();
        std::fs::write(&p, &full).unwrap();
        crate::vstore::forget(&p);
        let b = super::index_cached(&p).unwrap();
        let whole = super::index_file(&p).unwrap();
        assert!(a.pieces.len() < b.pieces.len());
        assert_eq!(b.pieces, whole.pieces);
        assert_eq!(b.init_len, whole.init_len);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_saved_index_of_a_file_is_found_again_where_it_moved_to() {
        let base = std::env::temp_dir().join(format!("gaze-hlsidx-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        super::init(&base);
        let local = std::path::Path::new("/rec/Kitchen/cam_2026-11-19_10-00-00.mp4");
        let deep = std::path::Path::new("//NAS/NVR/Kitchen/cam_2026-11-19_10-00-00.mp4");
        let other_cam = std::path::Path::new("/rec/Garage/cam_2026-11-19_10-00-00.mp4");
        assert_eq!(super::stored(local, 123), super::stored(deep, 123), "the same camera folder and file name: the same index");
        assert_ne!(super::stored(local, 123), super::stored(other_cam, 123), "another camera's file is another index");
        assert_ne!(super::stored(local, 123), super::stored(local, 124), "a file of another size is another index");
        let _ = std::fs::remove_dir_all(&base);
    }
}
