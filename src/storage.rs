//! Recording files on disk: listing, usage statistics and retention clean-up.
//!
//! Layout per camera folder (`<storage dir>/<camera id>` or the camera's own folder):
//!   `<id>_YYYY-MM-DD_HH-MM-SS.mp4`   continuous recordings
//!   `events/`                         event thumbnails, clips and events.jsonl
//!   `.buffer/`                        pre-event buffer (short-lived)
//!   `.thumbs/`                        cached previews

use crate::clock::{DateTime, Duration as CDuration, Local, NaiveDateTime, TimeZone};
use crate::config::Config;
use crate::events::EventStore;
use crate::sync::MutexExt;
use anyhow::{Result, bail};
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tracing::{info, warn};

#[derive(Debug, Clone, Serialize)]
pub struct Recording {
    pub name: String,
    pub size: u64,
    /// Start time parsed from the file name (falls back to modification time).
    pub start: DateTime<Local>,
    /// Last write (≈ end of the recording).
    pub end: DateTime<Local>,
}

/// A camera's folder name: any name that's one safe folder on every system
/// (no path separators or reserved characters, nothing hidden or "..").
pub fn valid_folder(s: &str) -> bool {
    !s.is_empty() && s.len() <= 120 && !s.starts_with('.') && !s.ends_with([' ', '.']) && !s.chars().any(|c| c.is_control() || "<>:\"/\\|?*".contains(c))
}

pub fn valid_component(s: &str) -> bool {
    !s.is_empty() && !s.starts_with('.') && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

/// All continuous recordings in one camera folder, newest first.
/// The recordings in a folder, newest first. Kept for a few seconds:
/// reading the details of thousands of files takes a while (on Windows
/// especially), and pages ask for them often (alerts, timelines).
type ListCache = HashMap<PathBuf, (std::time::Instant, std::sync::Arc<Vec<Recording>>)>;
static LIST_CACHE: std::sync::Mutex<Option<ListCache>> = std::sync::Mutex::new(None);

/// How long a listing of a folder on this computer is trusted, and one of deep storage (a network drive with
/// tens of thousands of files: listing it takes seconds to minutes, so what is known is used at once and read
/// again in the background; the mover and the clean-up keep it current meanwhile, see `list_added`).
const LIST_TTL: std::time::Duration = std::time::Duration::from_secs(5);
const DEEP_TTL: std::time::Duration = std::time::Duration::from_secs(60);
/// Deep-storage folders being read again right now (one reader each).
static REFRESHING: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<PathBuf>>> = std::sync::LazyLock::new(Default::default);

fn is_deep(dir: &Path) -> bool {
    ARCHIVES.locked().values().any(|d| d == dir)
}

// ---------- the index of deep storage ----------
//
// Reading a deep-storage folder (tens of thousands of files on a network drive) takes minutes. So what was last known
// of each is kept in a file (`<data>/index/`), read when GAZE starts: the timeline has the older footage at once, and
// the folder is read again in the background to correct it (see `list`). The mover and the clean-up change it as they
// act, so it follows them; the folder stays the truth and is checked every minute while the page uses it.

static INDEX_DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
/// Folders read with `list_quick` (the camera folders and their timeline copies): their index is kept too.
static INDEXED: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<PathBuf>>> = std::sync::LazyLock::new(Default::default);
/// When each folder's index was last written (written at most every two minutes, and at close).
static INDEX_SAVED: std::sync::LazyLock<std::sync::Mutex<HashMap<PathBuf, std::time::Instant>>> = std::sync::LazyLock::new(Default::default);

pub fn init_index(data_dir: &Path) {
    let _ = INDEX_DIR.set(data_dir.join("index"));
}

fn index_file(dir: &Path) -> Option<PathBuf> {
    use md5::{Digest, Md5};
    let key: String = Md5::digest(dir.to_string_lossy().as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    INDEX_DIR.get().map(|d| d.join(format!("{key}.json.gz")))
}

/// [name, size, start ms, end ms] of each recording.
type IndexRow = (String, u64, i64, i64);

fn save_index(dir: &Path, v: &[Recording]) {
    use std::io::Write;
    let Some(f) = index_file(dir) else { return };
    let rows: Vec<IndexRow> = v.iter().map(|r| (r.name.clone(), r.size, r.start.timestamp_millis(), r.end.timestamp_millis())).collect();
    let Ok(body) = serde_json::to_vec(&serde_json::json!({"dir": dir.to_string_lossy(), "files": rows})) else { return };
    let mut z = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    if z.write_all(&body).is_err() {
        return;
    }
    let Ok(gz) = z.finish() else { return };
    if let Some(p) = f.parent() {
        let _ = std::fs::create_dir_all(p);
    }
    let tmp = f.with_extension("tmp");
    if crate::sync::write(&tmp, gz).is_ok() {
        let _ = std::fs::rename(&tmp, &f);
    }
    INDEX_SAVED.locked().insert(dir.to_path_buf(), std::time::Instant::now());
}

fn load_index(dir: &Path) -> Option<Vec<Recording>> {
    use std::io::Read;
    let f = index_file(dir)?;
    let mut z = flate2::read::GzDecoder::new(std::fs::File::open(f).ok()?);
    let mut body = Vec::new();
    z.read_to_end(&mut body).ok()?;
    let v: serde_json::Value = serde_json::from_slice(&body).ok()?;
    if v["dir"].as_str() != Some(&dir.to_string_lossy()) {
        return None;
    }
    let rows: Vec<IndexRow> = serde_json::from_value(v["files"].clone()).ok()?;
    let at = |ms: i64| crate::clock::DateTime::from_timestamp_millis(ms).map(|t| t.with_timezone(&Local));
    let mut out: Vec<Recording> = rows.into_iter().filter_map(|(name, size, s, e)| Some(Recording { name, size, start: at(s)?, end: at(e)? })).collect();
    out.sort_by(|a, b| b.start.cmp(&a.start).then(b.name.cmp(&a.name)));
    Some(out)
}

/// At start-up: the last known list of each deep-storage folder, to be shown at once (and read again behind the scenes).
pub fn load_deep_index(dirs: &[PathBuf]) -> usize {
    let mut n = 0;
    for d in dirs {
        if let Some(v) = load_index(d) {
            let old = std::time::Instant::now().checked_sub(DEEP_TTL * 2).unwrap_or_else(std::time::Instant::now);
            LIST_CACHE.locked().get_or_insert_with(HashMap::new).entry(d.clone()).or_insert((old, std::sync::Arc::new(v)));
            n += 1;
        }
    }
    n
}

/// Write the index of every deep-storage folder (when GAZE closes).
pub fn flush_index() {
    let mut dirs: Vec<PathBuf> = ARCHIVES.locked().values().cloned().collect();
    dirs.extend(INDEXED.locked().iter().cloned());
    for d in dirs {
        let v = LIST_CACHE.locked().get_or_insert_with(HashMap::new).get(&d).map(|(_, v)| v.clone());
        if let Some(v) = v {
            save_index(&d, &v);
        }
    }
}

/// Forget the index of deep-storage folders (everything was deleted).
pub fn forget_index() {
    if let Some(d) = INDEX_DIR.get() {
        let _ = std::fs::remove_dir_all(d);
    }
    INDEX_SAVED.locked().clear();
}

/// Recordings just added to a folder (`list_added`): a listing of that folder
/// begun before they arrived and stored after must not drop them again.
type RecentAdded = HashMap<PathBuf, Vec<(std::time::Instant, Recording)>>;
static RECENT_ADDED: std::sync::LazyLock<std::sync::Mutex<RecentAdded>> = std::sync::LazyLock::new(Default::default);

fn list_store(dir: &Path, mut v: Vec<Recording>) {
    // A recording moved to deep storage while the folder was being read
    // (behind the scenes, slowly on a NAS) isn't in that reading: it stays,
    // so the timeline doesn't lose it until the next reading (it showed a gap
    // that a page reload "fixed").
    {
        let mut recent = RECENT_ADDED.locked();
        if let Some(list) = recent.get_mut(dir) {
            list.retain(|(t, _)| t.elapsed() < std::time::Duration::from_secs(600));
            let missing: Vec<Recording> = list.iter().map(|(_, r)| r).filter(|r| !v.iter().any(|x| x.name == r.name) && dir.join(&r.name).exists()).cloned().collect();
            if !missing.is_empty() {
                v.extend(missing);
                v.sort_by(|a, b| b.start.cmp(&a.start).then(b.name.cmp(&a.name)));
            }
        }
    }
    // Deep storage and the folders read quickly: the index is written now and then.
    if (is_deep(dir) || INDEXED.locked().contains(dir)) && INDEX_SAVED.locked().get(dir).is_none_or(|t| t.elapsed() > std::time::Duration::from_secs(120)) {
        save_index(dir, &v);
    }
    let mut c = LIST_CACHE.locked();
    let map = c.get_or_insert_with(HashMap::new);
    let keep: Vec<PathBuf> = ARCHIVES.locked().values().cloned().collect();
    map.retain(|k, (t, _)| t.elapsed() < std::time::Duration::from_secs(60) || (keep.contains(k) && t.elapsed() < std::time::Duration::from_secs(3600)));
    map.insert(dir.to_path_buf(), (std::time::Instant::now(), std::sync::Arc::new(v)));
}

pub fn list(dir: &Path) -> Vec<Recording> {
    let deep = is_deep(dir);
    let stale = {
        let mut c = LIST_CACHE.locked();
        let map = c.get_or_insert_with(HashMap::new);
        match map.get(dir) {
            Some((t, v)) if t.elapsed() < if deep { DEEP_TTL } else { LIST_TTL } => return (**v).clone(),
            // Deep storage: the last listing is used now, and read again behind the scenes.
            Some((_, v)) if deep => Some(v.clone()),
            _ => None,
        }
    };
    if let Some(old) = stale {
        if REFRESHING.locked().insert(dir.to_path_buf()) {
            let d = dir.to_path_buf();
            std::thread::spawn(move || {
                // A drive that can't be read right now (off, asleep) keeps what was known, not an empty list.
                read_and_store(&d);
                REFRESHING.locked().remove(&d);
            });
        }
        return (*old).clone();
    }
    if deep {
        // Never listed yet: read in the background, and an empty list for now. (A timeline waiting for tens of
        // thousands of files on a network drive stayed blank for minutes; it asks again when this is done.)
        if REFRESHING.locked().insert(dir.to_path_buf()) {
            let d = dir.to_path_buf();
            std::thread::spawn(move || {
                read_and_store(&d);
                REFRESHING.locked().remove(&d);
            });
        }
        return Vec::new();
    }
    let v = list_now(dir);
    list_store(dir, v.clone());
    v
}

/// The recordings in a folder **for the pages** (the timeline, the lists): what is remembered is used at once, however old,
/// and read again behind the scenes when it is older than a few seconds, so an answer never waits for the drive (a busy
/// disk made "/api/recordings" take 6 to 14 seconds). The first time after start-up the list kept in the index (a file,
/// written now and then and when GAZE closes) stands in until the folder has been read. The mover and the clean-up use
/// `list`, which reads when it must: they act on what is there.
pub fn list_quick(dir: &Path) -> Vec<Recording> {
    INDEXED.locked().insert(dir.to_path_buf());
    let ttl = if is_deep(dir) { DEEP_TTL } else { LIST_TTL };
    let cached = {
        let mut c = LIST_CACHE.locked();
        let map = c.get_or_insert_with(HashMap::new);
        map.get(dir).map(|(t, v)| (t.elapsed(), v.clone()))
    };
    let (age, v) = match cached {
        Some(x) => x,
        None => match load_index(dir) {
            // Kept from the last run: shown now, the folder is read again at once.
            Some(v) => {
                let old = std::time::Instant::now().checked_sub(ttl * 2).unwrap_or_else(std::time::Instant::now);
                let v = std::sync::Arc::new(v);
                LIST_CACHE.locked().get_or_insert_with(HashMap::new).insert(dir.to_path_buf(), (old, v.clone()));
                (ttl * 2, v)
            }
            None => return list(dir),
        },
    };
    if age >= ttl && REFRESHING.locked().insert(dir.to_path_buf()) {
        let d = dir.to_path_buf();
        std::thread::spawn(move || {
            read_and_store(&d);
            REFRESHING.locked().remove(&d);
        });
    }
    (*v).clone()
}

/// The recordings in a folder, read right now (and remembered): for the clean-up of deep storage, which runs in the
/// background and must see the folder as it is.
pub fn list_fresh(dir: &Path) -> Vec<Recording> {
    match list_try(dir) {
        Some(v) => {
            list_store(dir, v.clone());
            v
        }
        None => Vec::new(),
    }
}

/// Is this camera's deep-storage folder still being read for the first time (what is listed is not everything yet)?
pub fn deep_loading(local: &Path) -> bool {
    let Some(d) = archive_of(local) else { return false };
    !LIST_CACHE.locked().get_or_insert_with(HashMap::new).contains_key(&d)
}

/// A recording was added to a folder (moved to deep storage): put in what is remembered of the folder.
pub fn list_added(dir: &Path, r: &Recording) {
    RECENT_ADDED.locked().entry(dir.to_path_buf()).or_default().push((std::time::Instant::now(), r.clone()));
    if let Some((_, v)) = LIST_CACHE.locked().get_or_insert_with(HashMap::new).get_mut(dir) {
        let mut n: Vec<Recording> = v.iter().filter(|x| x.name != r.name).cloned().collect();
        n.push(r.clone());
        n.sort_by(|a, b| b.start.cmp(&a.start).then(b.name.cmp(&a.name)));
        *v = std::sync::Arc::new(n);
    }
}

/// Read every camera's deep-storage folder now (at start-up, in the background), so the first timeline doesn't wait for it.
pub fn warm_deep(dirs: &[PathBuf]) {
    for d in dirs {
        if REFRESHING.locked().insert(d.clone()) {
            read_and_store(d);
            REFRESHING.locked().remove(d);
        }
    }
}

/// The names of the files in a folder (one listing, kept a few seconds):
/// cheaper than checking files one by one on a network drive.
/// `names_in` for the pages: the last list at once, read again behind the scenes when it is old.
pub fn names_in_quick(dir: &Path) -> std::sync::Arc<std::collections::HashSet<String>> {
    let cached = NAMES_CACHE.locked().get(dir).map(|(t, v)| (t.elapsed(), v.clone()));
    match cached {
        Some((age, v)) => {
            if age >= std::time::Duration::from_secs(5) && REFRESHING.locked().insert(dir.to_path_buf()) {
                let d = dir.to_path_buf();
                std::thread::spawn(move || {
                    let v: std::sync::Arc<std::collections::HashSet<String>> =
                        std::sync::Arc::new(std::fs::read_dir(&d).map(|rd| rd.flatten().filter_map(|e| e.file_name().into_string().ok()).collect()).unwrap_or_default());
                    NAMES_CACHE.locked().insert(d.clone(), (std::time::Instant::now(), v));
                    REFRESHING.locked().remove(&d);
                });
            }
            v
        }
        None => names_in(dir),
    }
}

type NamesCache = HashMap<PathBuf, (std::time::Instant, Arc<std::collections::HashSet<String>>)>;
static NAMES_CACHE: std::sync::LazyLock<std::sync::Mutex<NamesCache>> = std::sync::LazyLock::new(Default::default);

pub fn names_in(dir: &Path) -> std::sync::Arc<std::collections::HashSet<String>> {
    use std::collections::HashSet;
    if let Some((t, v)) = NAMES_CACHE.locked().get(dir)
        && t.elapsed() < std::time::Duration::from_secs(5)
    {
        return v.clone();
    }
    let v: Arc<HashSet<String>> = Arc::new(std::fs::read_dir(dir).map(|rd| rd.flatten().filter_map(|e| e.file_name().into_string().ok()).collect()).unwrap_or_default());
    let mut c = NAMES_CACHE.locked();
    c.retain(|_, (t, _)| t.elapsed() < std::time::Duration::from_secs(60));
    c.insert(dir.to_path_buf(), (std::time::Instant::now(), v.clone()));
    v
}

/// A recording was deleted: it is taken out of what is remembered of its folder (the other folders, and the rest of
/// this one, stay as they are: reading thousands of files again for every deleted one made everything slow).
/// Also for a recording found gone (see `archive::move_one`).
pub fn list_removed(dir: &Path, name: &str) {
    if let Some((_, v)) = LIST_CACHE.locked().get_or_insert_with(HashMap::new).get_mut(dir) {
        *v = Arc::new(v.iter().filter(|r| r.name != name).cloned().collect());
    }
    if let Some((_, v)) = NAMES_CACHE.locked().get_mut(dir) {
        let mut n = (**v).clone();
        n.remove(name);
        *v = Arc::new(n);
    }
}

/// The recordings in a folder, read now.
/// Raised when every recording was deleted at once (`forget_lists`): a folder read begun before that
/// (behind the scenes, slowly on a NAS) would put the deleted files back on the timeline.
static LIST_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Read a folder and remember what is in it, unless everything was deleted meanwhile.
fn read_and_store(dir: &Path) {
    let g = LIST_GEN.load(std::sync::atomic::Ordering::SeqCst);
    if let Some(v) = list_try(dir)
        && LIST_GEN.load(std::sync::atomic::Ordering::SeqCst) == g
    {
        list_store(dir, v);
    }
}

/// (Tests) What is remembered of the folders is one for the whole program, and some tests forget all of it
/// (`forget_lists`, as Delete all footage does): they hold this for writing; the tests that look at what is
/// remembered hold it for reading, in any module (they still run alongside each other).
#[cfg(test)]
pub(crate) static TEST_LISTS: std::sync::RwLock<()> = std::sync::RwLock::new(());

/// Forget every folder list kept in memory (after all footage was deleted): the pages' next look reads
/// the folders as they are now, not the files that were there a moment ago.
pub fn forget_lists() {
    LIST_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    LIST_CACHE.locked().take();
    NAMES_CACHE.locked().clear();
    RECENT_ADDED.locked().clear();
}

fn list_now(dir: &Path) -> Vec<Recording> {
    list_try(dir).unwrap_or_default()
}

/// The recordings in a folder, or None when the folder can't be read (a network drive that is off).
pub(crate) fn list_try(dir: &Path) -> Option<Vec<Recording>> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return None;
    };
    let mut out: Vec<Recording> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            if !name.ends_with(".mp4") || name.starts_with('.') {
                return None;
            }
            let meta = e.metadata().ok()?;
            if !meta.is_file() {
                return None;
            }
            let mt = meta.modified().ok()?;
            let modified: DateTime<Local> = mt.into();
            let start = parse_start(&name).unwrap_or(modified);
            Some(Recording { name, size: meta.len(), start, end: modified.max(start) })
        })
        .collect();
    out.sort_by(|a, b| b.start.cmp(&a.start).then(b.name.cmp(&a.name)));
    // The listing tells each finished file's size and time: the video
    // reader needn't ask the disk again (see vstore). Not the newest, nor
    // anything changed lately: a file being recorded can be listed with an
    // old size on Windows.
    let recent = Local::now() - crate::clock::Duration::minutes(3);
    for r in out.iter().skip(1).filter(|r| r.end < recent) {
        crate::vstore::seed(&dir.join(&r.name), r.size, std::time::SystemTime::from(r.end));
    }
    Some(out)
}

/// File names end in `_YYYY-MM-DD_HH-MM-SSZ.mp4` (UTC, since 1.0.30) or
/// `_YYYY-MM-DD_HH-MM-SS.mp4` (local time: older files, or an ffmpeg that
/// can't name them in UTC — see `utc_names`).
pub fn parse_start(name: &str) -> Option<DateTime<Local>> {
    parse_stem(name.strip_suffix(".mp4")?)
}

/// `parse_start` of a name without its ending.
pub fn parse_stem(stem: &str) -> Option<DateTime<Local>> {
    let (stem, utc) = match stem.strip_suffix('Z') {
        Some(s) => (s, true),
        None => (stem, false),
    };
    let ts = stem.get(stem.len().checked_sub(19)?..)?;
    let naive = NaiveDateTime::parse_from_str(ts, "%Y-%m-%d_%H-%M-%S").ok()?;
    if utc {
        return Some(crate::clock::Utc.from_utc_datetime(&naive).with_timezone(&Local));
    }
    Local.from_local_datetime(&naive).earliest()
}

/// Whether recordings are named in UTC with this ffmpeg (checked once per
/// ffmpeg). Local names repeat when the clocks go back: ffmpeg then wrote
/// the second 1–2 am over the first one's files. In UTC no name repeats.
/// ffmpeg names files by the C library's local time, so it's run with
/// `TZ=UTC0`; a build that ignored TZ would put local times in names
/// marked UTC, so that is tried first and names stay local if it fails.
pub fn utc_names(ffmpeg: &str) -> bool {
    static SEEN: std::sync::Mutex<Option<(String, bool)>> = std::sync::Mutex::new(None);
    let mut g = SEEN.locked();
    if let Some((f, on)) = g.as_ref()
        && f == ffmpeg
    {
        return *on;
    }
    let on = match tz_followed(ffmpeg) {
        Ok(on) => on,
        Err(e) => {
            warn!("couldn't check how ffmpeg names files ({e:#}); recordings keep local-time names");
            false
        }
    };
    if on {
        info!("recordings are named in UTC (ending in Z), so changing the clocks can't overwrite them");
    } else {
        warn!("this ffmpeg ignores the time zone it's given: recordings keep local-time names (the hour repeated when clocks go back can be written over)");
    }
    *g = Some((ffmpeg.to_string(), on));
    on
}

/// Write one tiny file the way recordings are written, in a made-up zone
/// hours away from both UTC and this computer's, and see whether its name
/// shows that zone's time.
fn tz_followed(ffmpeg: &str) -> Result<bool> {
    let here_h = Local::now().offset() / 3600;
    let ahead: i64 = if (here_h - 7).abs() <= 1 { -5 } else { 7 };
    let dir = std::env::temp_dir().join(format!("gaze-tz-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    let before = crate::clock::Utc::now();
    let mut cmd = crate::load::std_cmd(ffmpeg);
    // POSIX and Windows alike: "GZT-7" is 7 hours ahead of UTC.
    cmd.env("TZ", format!("GZT{}", -ahead))
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-f", "lavfi", "-i", "color=c=black:s=16x16:r=1:d=1"])
        .args(["-c:v", "rawvideo", "-f", "segment", "-segment_time", "60", "-segment_format", "nut", "-strftime", "1"])
        .arg(dir.join("t_%Y-%m-%d_%H-%M-%S.nut"))
        .stdin(std::process::Stdio::null());
    let out = crate::ran::output_blocking(&mut cmd)?;
    let after = crate::clock::Utc::now();
    let named: Vec<String> = std::fs::read_dir(&dir)?.flatten().filter_map(|e| e.file_name().to_str().map(String::from)).collect();
    let _ = std::fs::remove_dir_all(&dir);
    let Some(t) = named.iter().find_map(|n| NaiveDateTime::parse_from_str(n.strip_prefix("t_")?.strip_suffix(".nut")?, "%Y-%m-%d_%H-%M-%S").ok()) else {
        bail!("ffmpeg wrote no test file: {}", String::from_utf8_lossy(&out.stderr).trim());
    };
    let shift = CDuration::hours(ahead);
    let slack = CDuration::seconds(2);
    Ok(t >= (before + shift).naive_utc() - slack && t <= (after + shift).naive_utc() + slack)
}

/// Where each camera's older footage went (deep storage): its folder on the
/// local disk → its folder in deep storage. Kept up to date by the timeline
/// and the mover (see archive.rs).
static ARCHIVES: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<PathBuf, PathBuf>>> = std::sync::LazyLock::new(Default::default);

pub fn set_archive(local: &Path, deep: Option<PathBuf>) {
    let mut m = ARCHIVES.locked();
    match deep {
        Some(d) => {
            m.insert(local.to_path_buf(), d);
        }
        None => {
            m.remove(local);
        }
    }
}

/// The deep storage folder of a camera's local folder, if it has one.
pub fn archive_of(local: &Path) -> Option<PathBuf> {
    ARCHIVES.locked().get(local).cloned()
}

/// The recordings that moved to deep storage (newest first).
pub fn list_archived(local: &Path) -> Vec<Recording> {
    let mut v = archive_of(local).map(|d| list(&d)).unwrap_or_default();
    trim_ends(&mut v);
    v
}

/// (A listing, newest first.) Files copied to deep storage by older versions carry the time of the copy, not of the
/// recording: a file ends at the latest where the next one starts.
pub fn trim_ends(v: &mut [Recording]) {
    for i in 1..v.len() {
        let next_start = v[i - 1].start;
        if v[i].end > next_start {
            v[i].end = next_start.max(v[i].start);
        }
    }
}

/// Resolve a user-supplied file name to a path inside `dir` — or, if it's
/// not there (it moved to deep storage), inside the camera's deep storage.
pub fn resolve(dir: &Path, name: &str) -> Result<PathBuf> {
    if !valid_component(name) {
        bail!("invalid file name");
    }
    let path = dir.join(name);
    if path.is_file() {
        return Ok(path);
    }
    if let Some(a) = archive_of(dir) {
        let p = a.join(name);
        if p.is_file() {
            return Ok(p);
        }
    }
    bail!("file not found")
}

/// Space use and recording rate of one camera.
#[derive(Debug, Clone, Serialize, Default)]
pub struct CameraUsage {
    pub camera: String,
    pub dir: PathBuf,
    pub files: usize,
    /// Continuous recordings + event clips/thumbnails.
    pub used_bytes: u64,
    /// Bytes written in the last 24 hours.
    pub bytes_24h: u64,
    /// Average bytes per hour over the measured period (up to 24 h).
    pub bytes_per_hour: f64,
    /// The same rate split: full-quality recordings, sub-stream recordings
    /// (and the light timeline copies, which `used_bytes` leaves out), and
    /// alert clips and pictures.
    pub main_per_hour: f64,
    pub sub_per_hour: f64,
    pub alerts_per_hour: f64,
    pub oldest: Option<DateTime<Local>>,
}

pub fn camera_usage(id: &str, dir: &Path) -> CameraUsage {
    let recs = list(dir);
    let events_dir = dir.join("events");
    let now = Local::now();
    let day_ago = now - CDuration::hours(24);
    let mut u = CameraUsage { camera: id.into(), dir: dir.to_path_buf(), files: recs.len(), ..Default::default() };
    let mut items: Vec<(DateTime<Local>, u64)> = recs.iter().map(|r| (r.start, r.size)).collect();
    if let Ok(rd) = std::fs::read_dir(&events_dir) {
        for e in rd.flatten() {
            if let Ok(m) = e.metadata()
                && m.is_file()
            {
                let t: DateTime<Local> = m.modified().map(Into::into).unwrap_or(now);
                items.push((t, m.len()));
            }
        }
    }
    for (t, size) in &items {
        u.used_bytes += size;
        if *t >= day_ago {
            u.bytes_24h += size;
        }
        u.oldest = Some(u.oldest.map_or(*t, |o: DateTime<Local>| o.min(*t)));
    }
    // Rate over the time actually covered (a camera added an hour ago has 1 h of data).
    let since = items.iter().map(|x| x.0).filter(|t| *t >= day_ago).min();
    if let Some(since) = since {
        let hours = ((now - since).num_seconds() as f64 / 3600.0).clamp(0.25, 24.0);
        u.bytes_per_hour = u.bytes_24h as f64 / hours;
    }
    u
}

/// Split a camera's data rate (`camera_usage`) into main stream, sub-stream
/// and alerts, for System → recordings per camera. Reads the picture height
/// of the last day's recordings once (remembered), so it isn't part of
/// `camera_usage`, which clean-up calls often.
pub fn split_usage(dir: &Path, u: &mut CameraUsage) {
    let recs = list(dir);
    let day_ago = Local::now() - CDuration::hours(24);
    // Which of the last day's recordings are the sub-stream: told by picture
    // height (the tallest is the main stream; one height alone: 576 or less
    // is a sub-stream). Not known: counted as main.
    let recent: Vec<&Recording> = recs.iter().filter(|r| r.start >= day_ago).collect();
    let names: Vec<String> = recent.iter().map(|r| r.name.clone()).collect();
    let heights = crate::library::heights_of(dir, &names);
    let tallest = heights.iter().flatten().max().copied().unwrap_or(0);
    let (mut main_24h, mut sub_24h, mut alerts_24h) = (0u64, 0u64, 0u64);
    for (r, h) in recent.iter().zip(&heights) {
        if h.is_some_and(|h| h * 4 < tallest * 3 || tallest <= 576) { sub_24h += r.size } else { main_24h += r.size }
    }
    sub_24h += list(&timeline_dir(dir)).iter().filter(|r| r.start >= day_ago).map(|r| r.size).sum::<u64>();
    if let Ok(rd) = std::fs::read_dir(dir.join("events")) {
        for e in rd.flatten() {
            if let Ok(m) = e.metadata()
                && m.is_file()
                && m.modified().map(DateTime::<Local>::from).is_ok_and(|t| t >= day_ago)
            {
                alerts_24h += m.len();
            }
        }
    }
    // Over the same hours as `bytes_per_hour`.
    if u.bytes_24h > 0 && u.bytes_per_hour > 0.0 {
        let hours = u.bytes_24h as f64 / u.bytes_per_hour;
        (u.main_per_hour, u.sub_per_hour, u.alerts_per_hour) = (main_24h as f64 / hours, sub_24h as f64 / hours, alerts_24h as f64 / hours);
    }
}

/// Move recordings from the 0.1 layout (files directly in the root) into
/// per-camera folders.
pub fn migrate_flat_files(root: &Path, camera_ids: &[String]) {
    for r in list(root) {
        if let Some(id) = camera_ids.iter().find(|id| r.name.starts_with(&format!("{id}_"))) {
            let dir = root.join(id);
            if std::fs::create_dir_all(&dir).is_ok() {
                let _ = std::fs::rename(root.join(&r.name), dir.join(&r.name));
            }
        }
    }
}

/// Recordings deleted lately whose cached previews are still to be removed, per folder: removed together (one look at
/// the previews folder for many files, not one for each: a clean-up or a move to deep storage deletes hundreds).
type PendingThumbs = (std::time::Instant, HashMap<PathBuf, std::collections::HashSet<String>>);
static PENDING_THUMBS: std::sync::LazyLock<std::sync::Mutex<PendingThumbs>> = std::sync::LazyLock::new(|| std::sync::Mutex::new((std::time::Instant::now(), HashMap::new())));

/// Remove a recording; its cached previews follow in a batch. Only this file is let go of and forgotten: players of
/// other recordings are not disturbed (every deletion used to drop every open file and every remembered folder).
pub fn delete_recording(dir: &Path, name: &str) -> std::io::Result<()> {
    let path = dir.join(name);
    crate::vstore::forget(&path);
    std::fs::remove_file(&path)?;
    list_removed(dir, name);
    let due = {
        let mut p = PENDING_THUMBS.lock().unwrap_or_else(|e| e.into_inner());
        p.1.entry(dir.to_path_buf()).or_default().insert(name.to_string());
        p.1.values().map(|v| v.len()).sum::<usize>() >= 40 || p.0.elapsed() > std::time::Duration::from_secs(20)
    };
    if due {
        flush_pending_thumbs();
    }
    Ok(())
}

/// Remove the cached previews of the recordings deleted lately ("<name>.jpg", "<name>.sprite-000.jpg" …).
pub fn flush_pending_thumbs() {
    let pending = {
        let mut p = PENDING_THUMBS.lock().unwrap_or_else(|e| e.into_inner());
        p.0 = std::time::Instant::now();
        std::mem::take(&mut p.1)
    };
    for (dir, names) in pending {
        let Ok(rd) = std::fs::read_dir(dir.join(".thumbs")) else { continue };
        for e in rd.flatten() {
            let f = e.file_name().to_string_lossy().to_string();
            // The recording's name is whatever comes before one of the dots.
            if f.match_indices('.').any(|(i, _)| names.contains(&f[..i])) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

/// The Evidence Locker case that holds a recording of the camera `id`, if any. (Also by the camera whose id its name
/// carries: a camera can use the folder of one that was removed.)
pub fn held(id: &str, name: &str, from: DateTime<Local>, to: DateTime<Local>) -> Option<String> {
    crate::cases::locks_time(id, from, to).or_else(|| crate::cases::locks_time(crate::removed::owner(name).filter(|o| *o != id)?, from, to))
}

/// Many stretches of time, to be asked whether one of them spans a time: looked up, not gone through one by one (90
/// days of footage is some 26,000 files, each asked about).
pub struct Spans(Vec<(DateTime<Local>, DateTime<Local>)>);

impl Spans {
    pub fn of(times: impl Iterator<Item = (DateTime<Local>, DateTime<Local>)>) -> Self {
        // By start, each with the latest end among those that began no later.
        let mut v: Vec<_> = times.collect();
        v.sort_unstable();
        for i in 1..v.len() {
            v[i].1 = v[i].1.max(v[i - 1].1);
        }
        Spans(v)
    }

    /// Is there one that had begun by `began` and wasn't over before `lasting`?
    pub fn any(&self, began: DateTime<Local>, lasting: DateTime<Local>) -> bool {
        let n = self.0.partition_point(|s| s.0 <= began);
        n > 0 && self.0[n - 1].1 >= lasting
    }
}

/// Something retention may delete.
enum Item {
    File { dir: PathBuf, name: String },
    Clip { store: Arc<EventStore>, id: String },
}

struct Candidate {
    start: DateTime<Local>,
    size: u64,
    item: Item,
    /// Part of an alert still within the alerts' keep time: kept past the
    /// recordings' own, and deleted last when space runs out.
    alert: bool,
    /// A recording of a camera whose older footage goes to deep storage: it is only deleted for room once it has been
    /// moved there (a move takes it off this disk; it is never deleted before).
    needs_copy: bool,
}

impl Candidate {
    /// The folder it is in.
    fn dir(&self) -> &Path {
        match &self.item {
            Item::File { dir, .. } => dir,
            Item::Clip { store, .. } => store.dir(),
        }
    }

    fn delete(&self, why: &str) -> bool {
        match &self.item {
            Item::File { dir, name } => match delete_recording(dir, name) {
                Ok(()) => {
                    info!("retention: deleted {} ({why})", dir.join(name).display());
                    true
                }
                Err(e) => {
                    let path = dir.join(name);
                    warn!("retention: could not delete {}: {}", path.display(), crate::oswhy::file(&e, &path));
                    false
                }
            },
            Item::Clip { store, id } => {
                let ok = store.delete(id);
                if ok {
                    info!("retention: deleted event {id} ({why})");
                }
                ok
            }
        }
    }
}

/// Where a camera's light sub-stream copy for the timeline is kept.
pub fn timeline_dir(camera_dir: &Path) -> PathBuf {
    camera_dir.join("timeline")
}

/// How many days a camera's footage is kept (None: no age limit, it goes when a
/// size limit or the disk's room needs it). Footage that moves to deep storage
/// is kept as long as deep storage keeps it.
pub fn footage_days(cfg: &Config, cam: &crate::config::CameraConfig) -> Option<u64> {
    let days = match cfg.archive_for(cam) {
        Some(plan) => plan.retention_days,
        None if cam.retention_days > 0 => cam.retention_days,
        None => cfg.storage.retention_days,
    };
    (days > 0).then_some(days)
}

/// How many days a camera's alerts are kept (0: no age limit), as `cleanup`
/// keeps them: the alerts' own setting, or else as long as the recordings.
pub fn alert_days(cfg: &Config, cam: &crate::config::CameraConfig) -> u64 {
    match cfg.storage.alert_retention_days {
        0 if cam.retention_days > 0 => cam.retention_days,
        0 => cfg.storage.retention_days,
        d => d,
    }
}

/// From when a camera's other saved data is kept — the record of its learned
/// states' changes, its heat maps, push-to-talk sound and floor-plan walks — so
/// that keeping 7 days of footage keeps 7 days of everything (alerts have their
/// own setting). With an age limit: that many days back. Without one: the
/// start of the oldest footage still there (recordings, timeline copy and deep
/// storage). None keeps it all: a camera of another GAZE server, no footage
/// yet, or deep storage that can't be reached to tell.
pub fn others_kept_from(cfg: &Config, cam: &crate::config::CameraConfig, now: DateTime<Local>) -> Option<DateTime<Local>> {
    if cam.remote.is_some() {
        return None;
    }
    if let Some(days) = footage_days(cfg, cam) {
        return Some(now - CDuration::days(days as i64));
    }
    let deep = match cfg.archive_for(cam) {
        Some(plan) if !plan.dest.is_dir() => return None,
        Some(plan) => list(&plan.dest),
        None => Vec::new(),
    };
    let dir = cfg.camera_dir(cam);
    [list(&dir), list(&timeline_dir(&dir)), deep].iter().filter_map(|v| v.last().map(|r| r.start)).min()
}

/// `others_kept_from` of every camera in the settings that has a limit.
pub fn others_kept_from_all(cfg: &Config, now: DateTime<Local>) -> HashMap<String, DateTime<Local>> {
    cfg.cameras.iter().filter_map(|c| Some((c.id.clone(), others_kept_from(cfg, c, now)?))).collect()
}

/// The disk a folder is on.
#[derive(Clone)]
struct Room {
    /// Which one it is (two disks can be the same size).
    disk: String,
    free: u64,
    total: u64,
}

/// The room on the disk that holds a folder, None when it can't be read.
type SpaceOf<'a> = &'a dyn Fn(&Path) -> Option<Room>;

/// What a camera's recordings and alerts take (in a removed camera's folder: only what is GAZE's).
fn used_in(dir: &Path, removed: bool) -> u64 {
    let others: u64 = if removed { list(dir).iter().filter(|r| crate::removed::owner(&r.name).is_none()).map(|r| r.size).sum() } else { 0 };
    camera_usage("", dir).used_bytes.saturating_sub(others)
}

fn room_of(dir: &Path) -> Option<Room> {
    let (free, total) = crate::sysmon::disk_space(dir)?;
    Some(Room { disk: crate::sysmon::disk_id(dir).unwrap_or_else(|| format!("{total} bytes")), free, total })
}

/// One camera's footage, for the clean-up.
struct Footage {
    id: String,
    dir: PathBuf,
    days: u64,
    max_gb: f64,
    store: Option<Arc<EventStore>>,
    /// Its older footage moves to deep storage: that (and deep storage's own keep time) replaces the age limit here.
    archived: bool,
    /// Taken out of the settings (removed.rs): nothing is being written any more, so its newest recording can go too,
    /// and only GAZE's own recordings go.
    removed: bool,
}

/// Apply retention rules once across all cameras. The newest recording of
/// each camera (possibly still being written) is never deleted.
pub fn cleanup(cfg: &Config, stores: &HashMap<String, Arc<EventStore>>) -> usize {
    cleanup_with(cfg, stores, &room_of)
}

/// `cleanup`, reading each disk's room with `space_of` (the tests give their
/// own figures: the real disk's free space would decide what they delete).
fn cleanup_with(cfg: &Config, stores: &HashMap<String, Arc<EventStore>>, space_of: SpaceOf) -> usize {
    // One pass at a time (saving the storage settings starts one while the
    // regular one may be running): each pass counts only what it deleted
    // itself, so two together could delete up to twice what a limit needs.
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE.locked();
    let removed = cleanup_inner(cfg, stores, space_of);
    flush_pending_thumbs();
    removed
}

fn cleanup_inner(cfg: &Config, stores: &HashMap<String, Arc<EventStore>>, space_of: SpaceOf) -> usize {
    let now = Local::now();
    let mut removed = 0;
    // Footage that was kept because it has not been moved to deep storage yet, while room is needed.
    let mut held_back = false;
    let mut all: Vec<Candidate> = Vec::new();
    let mut dirs: Vec<(PathBuf, bool)> = Vec::new();

    // Alerts may be kept longer (or shorter) than ordinary recordings.
    let alert_days_for = |days: u64| if cfg.storage.alert_retention_days > 0 { cfg.storage.alert_retention_days } else { days };
    let footage = |c: &crate::config::CameraConfig, dir: PathBuf, store: Option<Arc<EventStore>>, archived: bool, removed: bool| Footage {
        id: c.id.clone(),
        dir,
        days: if c.retention_days > 0 { c.retention_days } else { cfg.storage.retention_days },
        max_gb: c.max_storage_gb,
        store,
        archived,
        removed,
    };
    let mut cams: Vec<Footage> = cfg.cameras.iter().map(|c| footage(c, cfg.camera_dir(c), stores.get(&c.id).cloned(), cfg.archive_for(c).is_some(), false)).collect();
    // What is left of removed cameras goes when its time is up too (or at once, where that was asked for).
    for r in crate::removed::all(cfg) {
        if r.delete {
            removed += crate::removed::delete_footage(cfg, &r).files as usize;
        } else {
            cams.push(footage(&r.as_camera(), r.dir.clone(), crate::removed::alerts_of(&r.dir).map(Arc::new), r.deep_plan(cfg).is_some(), true));
        }
    }

    for Footage { id, dir, days, max_gb, store, archived, removed: gone } in cams {
        dirs.push((dir.clone(), gone));
        let alert_days = alert_days_for(days);
        let alert_cutoff = (alert_days > 0).then(|| now - CDuration::days(alert_days as i64));
        // The alerts still kept (their times).
        let alerts = Spans::of(store.iter().flat_map(|s| s.all()).filter(|e| alert_cutoff.is_none_or(|c| e.end >= c)).map(|e| (e.start, e.end)));
        // (While the list can't be read, any footage may be an alert's.)
        let known = store.as_ref().is_none_or(|s| s.complete());
        let in_alert = |a: DateTime<Local>, b: DateTime<Local>| !known || alerts.any(b, a);
        let mut recs = list(&dir);
        let mut trecs = list(&timeline_dir(&dir));
        if gone {
            recs.retain(|r| crate::removed::owner(&r.name).is_some());
            trecs.retain(|r| crate::removed::owner(&r.name).is_some());
        }
        // A file ends at the latest where the next one starts (its last
        // write can be much later: files are tidied up afterwards).
        let mut ends: Vec<DateTime<Local>> = (0..recs.len()).map(|i| if i == 0 { recs[0].end } else { recs[i].end.min(recs[i - 1].start) }).collect();
        // The newest of a camera may still be being written: never deleted.
        if !gone {
            for v in [&mut recs, &mut trecs] {
                if !v.is_empty() {
                    v.remove(0);
                }
            }
            if !ends.is_empty() {
                ends.remove(0);
            }
        }
        // Footage locked in an Evidence Locker case is never deleted here.
        let locked = |a: DateTime<Local>, b: DateTime<Local>| crate::cases::locks_time(&id, a, b).is_some();
        let mut cands: Vec<Candidate> = recs
            .into_iter()
            .zip(ends)
            .filter(|(r, end)| held(&id, &r.name, r.start, *end).is_none())
            .map(|(r, end)| Candidate { start: r.start, size: r.size, alert: in_alert(r.start, end), needs_copy: archived, item: Item::File { dir: dir.clone(), name: r.name } })
            .collect();
        // The timeline copy ages out with the recordings.
        let tdir = timeline_dir(&dir);
        cands.extend(trecs.into_iter().filter(|r| held(&id, &r.name, r.start, r.end).is_none()).map(|r| Candidate {
            start: r.start,
            size: r.size,
            alert: false,
            needs_copy: false,
            item: Item::File { dir: tdir.clone(), name: r.name },
        }));
        if let Some(store) = &store {
            for e in store.all() {
                if crate::cases::locks_event(&id, &e.id).is_some() || locked(e.start, e.end) {
                    continue;
                }
                if let Some(clip) = &e.clip {
                    let size = std::fs::metadata(store.dir().join(clip)).map(|m| m.len()).unwrap_or(0);
                    cands.push(Candidate {
                        start: e.start,
                        size,
                        alert: alert_cutoff.is_none_or(|c| e.end >= c),
                        needs_copy: false,
                        item: Item::Clip { store: store.clone(), id: e.id.clone() },
                    });
                }
            }
            // Alerts (pictures, details) past the alerts' keep time.
            if let Some(cutoff) = alert_cutoff {
                removed += store.remove_where(|e| e.end < cutoff && crate::cases::locks_event(&id, &e.id).is_none() && !locked(e.start, e.end));
            }
        }
        cands.sort_by_key(|c| c.start);

        let mut kept = Vec::new();
        let cutoff = now - CDuration::days(days as i64);
        for c in cands {
            // An alert's footage goes with the alert; the rest with the recordings.
            let old = if c.alert {
                false
            } else if matches!(c.item, Item::Clip { .. }) {
                alert_cutoff.is_some_and(|a| c.start < a)
            } else {
                days > 0 && !archived && c.start < cutoff
            };
            if old && c.delete("older than retention period") {
                removed += 1;
                continue;
            }
            kept.push(c);
        }
        // Space limits take plain footage first, alerts last.
        kept.sort_by_key(|c| (c.alert, c.start));
        if max_gb > 0.0 {
            let limit = gb(max_gb);
            let mut used = used_in(&dir, gone);
            let mut rest = Vec::new();
            for c in kept {
                if used > limit && c.needs_copy {
                    held_back = true;
                    rest.push(c);
                } else if used > limit && c.delete("camera storage limit reached") {
                    used = used.saturating_sub(c.size);
                    removed += 1;
                } else {
                    rest.push(c);
                }
            }
            kept = rest;
        }
        all.extend(kept);
    }

    all.sort_by_key(|c| (c.alert, c.start));
    let mut rest: Vec<Candidate> = Vec::new();
    {
        let mut all = all.into_iter();
        if cfg.storage.max_storage_gb > 0.0 {
            let limit = gb(cfg.storage.max_storage_gb);
            let mut used: u64 = dirs.iter().map(|(d, gone)| used_in(d, *gone)).sum();
            while used > limit {
                let Some(c) = all.next() else { break };
                if c.needs_copy {
                    held_back = true;
                    rest.push(c);
                } else if c.delete("total storage limit reached") {
                    used = used.saturating_sub(c.size);
                    removed += 1;
                } else {
                    rest.push(c);
                }
            }
        }
        rest.extend(all);
        rest.sort_by_key(|c| (c.alert, c.start));
    }
    // Room on each disk the cameras use: every file is judged by the disk it is on. (That disk's room is asked once, and
    // again when files were deleted since, not for each file there is: on a network drive every question is a trip to
    // the NAS.)
    struct Disk {
        room: Room,
        /// How many files had been deleted when its room was asked.
        asked: usize,
        clearing: bool,
    }
    let (mut deleted, mut disk_of, mut disks): (usize, HashMap<&Path, Option<String>>, HashMap<String, Disk>) = Default::default();
    for c in &rest {
        let id = disk_of.entry(c.dir()).or_insert_with(|| {
            let room = space_of(c.dir())?;
            let id = room.disk.clone();
            disks.entry(id.clone()).or_insert(Disk { room, asked: deleted, clearing: false });
            Some(id)
        });
        // (A disk that can't be read: nothing is deleted there to make room.)
        let Some(d) = id.as_ref().and_then(|id| disks.get_mut(id)) else { continue };
        // Always some room kept free (at least 2 GB or 1% of the disk, even when the setting is lower or 0): a full
        // disk stops recording. Once clearing starts, a little more goes, so it isn't done file by file right at the
        // edge.
        let reserve = gb(cfg.storage.min_free_gb).max(gb(2.0)).max(d.room.total / 100);
        let enough = if d.clearing { reserve + gb(1.0).max(d.room.total / 200) } else { reserve };
        if d.room.free < enough && d.asked != deleted {
            // (Two folders of one NAS share its room: what was deleted in the other counts here too.)
            let Some(room) = space_of(c.dir()) else { continue };
            (d.room, d.asked) = (room, deleted);
        }
        if d.room.free >= enough {
            continue;
        }
        d.clearing = true;
        let why = if !c.needs_copy {
            "keeping room free on the disk"
        } else {
            // Not moved to deep storage yet: never deleted for room. The mover is asked to move the oldest files now
            // (see `archive::run`); only when the disk is about to be completely full (recording would stop) is the
            // oldest footage given up, loudly.
            held_back = true;
            if d.room.free >= levels_for(cfg.storage.min_free_gb, 0, d.room.total).floor {
                continue;
            }
            if let Item::File { dir, name } = &c.item {
                warn!("DISK ALMOST FULL: deleting {} that was not moved to deep storage, to keep recording", dir.join(name).display());
            }
            "disk almost full — deep storage could not take it in time"
        };
        if c.delete(why) {
            deleted += 1;
            pruned(c.dir());
        }
    }
    removed += deleted;
    short_of_room(cfg, &dirs, space_of);
    if held_back {
        // Footage kept for deep storage while the disk needs room: move it now, oldest first.
        URGENT_MOVE.store(true, std::sync::atomic::Ordering::Relaxed);
        crate::archive::RUN_NOW.notify_one();
    }
    removed
}

/// After the clean-up: a drive that still has too little room gets a line in the log with what GAZE has there (when that
/// begins, and when it is over).
fn short_of_room(cfg: &Config, dirs: &[(PathBuf, bool)], space_of: SpaceOf) {
    static SHORT: std::sync::Mutex<std::collections::BTreeSet<String>> = std::sync::Mutex::new(std::collections::BTreeSet::new());
    type Folders<'a> = Vec<&'a (PathBuf, bool)>;
    let mut by_disk: HashMap<String, (Room, Folders)> = HashMap::new();
    for d in dirs {
        if let Some(room) = space_of(&d.0) {
            by_disk.entry(room.disk.clone()).or_insert_with(|| (room, Vec::new())).1.push(d);
        }
    }
    for (disk, (room, dirs)) in by_disk {
        let (reserve, size) = (levels_for(cfg.storage.min_free_gb, 0, room.total).reserve, |b: u64| b as f64 / (1u64 << 30) as f64);
        let place = dirs[0].0.parent().unwrap_or(&dirs[0].0).display();
        if room.free >= reserve {
            if SHORT.locked().remove(&disk) {
                info!("{place}: there is enough room again ({:.1} GB free)", size(room.free));
            }
        } else if SHORT.locked().insert(disk) {
            let own: u64 = dirs.iter().map(|(d, gone)| used_in(d, *gone)).sum();
            warn!(
                "{place}: only {:.1} GB of {:.0} GB are free after the clean-up, {:.1} GB should be. GAZE's recordings and alerts there take {:.1} GB, and it may not delete more of them: the newest recording of each camera, what an Evidence Locker case holds, what waits for deep storage. All the rest is other files.",
                size(room.free),
                size(room.total),
                size(reserve),
                size(own)
            );
        }
    }
}

/// A recording ended because its drive is full: the clean-up is to run now, not at its next round
/// (`Manager::housekeeping`).
pub static ROOM_NEEDED: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// Set when the clean-up kept footage that deep storage still has to take in, because the disk needs room.
static URGENT_MOVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Does the deep-storage mover have to hurry (and was told so since last asked)?
pub fn take_urgent_move() -> bool {
    URGENT_MOVE.swap(false, std::sync::atomic::Ordering::Relaxed)
}

/// How much room a disk should have, scaled to the disk (a small drive and a big one both work), and where it stands.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Levels {
    pub free: u64,
    /// Always kept free (the setting, at least 2 GB or 1 % of the disk): below it, old footage is cleared.
    pub reserve: u64,
    /// What clearing goes on to, once it has started.
    pub target: u64,
    /// Below this the deep-storage mover starts early (moving the oldest files), so the disk never gets to `reserve`.
    pub soft: u64,
    /// Moving stops when there is this much free again (a margin above `soft`, so it doesn't start and stop all day).
    pub relief: u64,
    /// The last line: under it even footage not moved yet is given up, because a full disk stops recording (and starves
    /// Windows). Half the reserve, at least 1 GB, never more than a tenth of a small disk.
    pub floor: u64,
}

pub fn levels_for(min_free_gb: f64, free: u64, total: u64) -> Levels {
    let reserve = gb(min_free_gb).max(gb(2.0)).max(total / 100);
    let soft = reserve + gb(2.0).max(total / 50);
    Levels {
        free,
        reserve,
        target: reserve + gb(1.0).max(total / 200),
        soft,
        relief: soft + gb(0.5).max(total / 400),
        floor: (reserve / 2).max(gb(1.0)).min(total / 10).min(reserve),
    }
}

/// The levels of the disk holding `dir` (None: its space can't be read).
pub fn room_levels(cfg: &Config, dir: &Path) -> Option<Levels> {
    let (free, total) = crate::sysmon::disk_space(dir)?;
    Some(levels_for(cfg.storage.min_free_gb, free, total))
}

/// Cameras whose oldest footage was just deleted to make room (by their
/// folder): the timeline shows it.
static PRUNED: std::sync::LazyLock<std::sync::Mutex<HashMap<PathBuf, std::time::Instant>>> = std::sync::LazyLock::new(Default::default);

fn pruned(dir: &Path) {
    let cam = match dir.file_name().and_then(|n| n.to_str()) {
        Some("timeline" | "events") => dir.parent().unwrap_or(dir),
        _ => dir,
    };
    PRUNED.locked().insert(cam.to_path_buf(), std::time::Instant::now());
}

/// Is this camera's oldest footage being deleted to make room (in the last
/// few minutes)?
pub fn pruning(camera_dir: &Path) -> bool {
    PRUNED.locked().get(camera_dir).is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(300))
}

fn gb(x: f64) -> u64 {
    (x * 1024.0 * 1024.0 * 1024.0) as u64
}

/// Recordings folders that can't be reached right now (a NAS that's off,
/// or a mapped drive letter that a Windows service can't see), checked
/// every 30 s in the background (a look at a NAS that's away can take a
/// while, so never while answering the page).
static UNREACHABLE: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

pub fn unreachable() -> Vec<String> {
    UNREACHABLE.locked().clone()
}

pub async fn watch_roots(m: std::sync::Arc<crate::manager::Manager>) {
    loop {
        let cfg = m.config();
        let mut roots: Vec<PathBuf> = vec![cfg.storage.dir.clone()];
        for c in &cfg.cameras {
            if c.remote.is_some() {
                continue;
            }
            let d = PathBuf::from(c.storage_dir.trim());
            if !c.storage_dir.trim().is_empty() && !roots.contains(&d) {
                roots.push(d);
            }
        }
        let look = move || roots.into_iter().filter_map(|r| std::fs::read_dir(&r).err().map(|e| (r.display().to_string(), crate::oswhy::file(&e, &r)))).collect::<Vec<_>>();
        let bad = tokio::task::spawn_blocking(look).await.unwrap_or_default();
        let now: Vec<String> = bad.iter().map(|(dir, _)| dir.clone()).collect();
        let was = std::mem::replace(&mut *UNREACHABLE.locked(), now.clone());
        for (dir, why) in bad.iter().filter(|(dir, _)| !was.contains(dir)) {
            tracing::warn!("the recordings folder {dir} can't be reached: {why}");
        }
        for dir in was.iter().filter(|dir| !now.contains(dir)) {
            tracing::info!("the recordings folder {dir} can be reached again");
        }
        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
    }
}

/// Is this folder on another computer (a NAS share) rather than a drive in
/// this one? Only then is opening a recording slow enough to say "loading
/// from deep storage". A network address or a mapped network drive count.
pub fn is_network_path(p: &Path) -> bool {
    let s = p.to_string_lossy();
    if (s.starts_with("\\\\") || s.starts_with("//")) && !s.starts_with("\\\\?\\") && !s.starts_with("\\\\.\\") {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let abs = std::path::absolute(p).unwrap_or(p.to_path_buf());
        let mut root = abs.components().next().map(|c| c.as_os_str().to_os_string()).unwrap_or_default();
        root.push("\\");
        let w: Vec<u16> = root.encode_wide().chain(std::iter::once(0)).collect();
        // DRIVE_REMOTE = 4
        unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(w.as_ptr()) == 4 }
    }
    #[cfg(not(windows))]
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::RwLockExt;

    fn disk(name: &str, free_gb: u64, total_gb: u64) -> Option<Room> {
        Some(Room { disk: name.into(), free: free_gb << 30, total: total_gb << 30 })
    }

    /// A disk with plenty of room (500 GB free of 1 TB), for the clean-up: the real disk's free space would
    /// decide what it deletes (below the reserve it takes even alerts' footage).
    fn roomy(_: &Path) -> Option<Room> {
        disk("roomy", 500, 1024)
    }

    /// How long listing a camera's folder takes with a month of 5-minute
    /// files (8,640): the measurement behind keeping folder listings rather
    /// than adding a database index. `cargo test --release -- --ignored list_speed --nocapture`
    #[test]
    #[ignore]
    fn list_speed() {
        let d = std::env::temp_dir().join(format!("gaze-list-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let t0 = Local::now() - CDuration::days(30);
        for i in 0..8640 {
            let t = t0 + CDuration::minutes(5 * i);
            std::fs::write(d.join(format!("rec_{}.mp4", t.format("%Y-%m-%d_%H-%M-%S"))), b"x").unwrap();
        }
        let mut times = Vec::new();
        for _ in 0..5 {
            let s = std::time::Instant::now();
            let l = list_now(&d);
            times.push(s.elapsed());
            assert_eq!(l.len(), 8640);
        }
        println!("list of 8,640 recordings: {:?} (each run)", times);
        let _ = std::fs::remove_dir_all(&d);
    }
    use crate::config::CameraConfig;

    #[test]
    fn parses_names() {
        let t = parse_start("front-door_2026-11-08_14-05-00.mp4").unwrap();
        assert_eq!(t.format("%Y-%m-%d %H:%M:%S").to_string(), "2026-11-08 14:05:00");
        assert!(parse_start("garbage.mp4").is_none());
        // UTC names (1.0.30): the same moment wherever GAZE runs, next to
        // older local names in the same folder.
        let u = parse_start("front-door_2026-11-08_14-05-00Z.mp4").unwrap();
        assert_eq!(u.with_timezone(&crate::clock::Utc).format("%Y-%m-%d %H:%M:%S").to_string(), "2026-11-08 14:05:00");
        assert!(parse_start("buf_2026-11-08_14-05-0Z.mp4").is_none());
        assert!(parse_start("Z.mp4").is_none());
        assert!(parse_start("cam_2026-11-08_14-05-00Z.mkv").is_none());
    }

    /// The hour repeated when the clocks go back gets names of its own:
    /// named in UTC, the two 1:30s are different files, in time order.
    #[test]
    fn utc_names_never_repeat_when_the_clocks_go_back() {
        let first = crate::clock::Utc.with_ymd_and_hms(2026, 4, 4, 13, 30, 0).unwrap();
        let second = first + CDuration::hours(1);
        let name = |t: DateTime<crate::clock::Utc>| format!("cam_{}Z.mp4", t.format("%Y-%m-%d_%H-%M-%S"));
        assert_ne!(name(first), name(second));
        assert_eq!(parse_start(&name(first)).unwrap(), first);
        assert_eq!(parse_start(&name(second)).unwrap(), second);
    }

    /// This computer's ffmpeg follows TZ, so recordings are named in UTC.
    #[test]
    fn ffmpeg_names_files_by_the_zone_it_is_given() {
        if !crate::ffmpeg::for_tests() {
            return;
        }
        assert!(tz_followed("ffmpeg").unwrap());
        assert!(utc_names("ffmpeg"));
    }

    /// On Windows: the ffmpeg GAZE downloads for its users on first start (`getffmpeg`: download, checksum,
    /// unzip) follows the time zone it's given, so recordings there are named in UTC. A download of over 100 MB, so
    /// it runs only when `GAZE_TEST_DOWNLOAD_FFMPEG` names a folder for it: the Quality checks' own step does, runs this
    /// test alone and looks for the line it prints at the end (a test that was skipped prints nothing). The download
    /// stays there for the next step (`recording_tests`).
    #[cfg(windows)]
    #[tokio::test]
    async fn downloaded_ffmpeg_names_files_in_utc() {
        let Some(dir) = std::env::var_os("GAZE_TEST_DOWNLOAD_FFMPEG").map(std::path::PathBuf::from) else { return };
        // (GAZE sets up the encryption for https when it starts: main.rs.)
        let _ = rustls::crypto::ring::default_provider().install_default();
        let mut fetched = crate::getffmpeg::fetch_into(&dir).await;
        if let Err(e) = &fetched {
            // (Once more after a pause: the builder replaces its "latest" build every day.)
            println!("the ffmpeg download failed ({e:#}); trying again in a minute");
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            fetched = crate::getffmpeg::fetch_into(&dir).await;
        }
        let ffmpeg = fetched.expect("the ffmpeg download GAZE makes on first start failed").to_string_lossy().into_owned();
        let out = std::process::Command::new(&ffmpeg).arg("-version").output().expect("the downloaded ffmpeg doesn't run");
        let version = String::from_utf8_lossy(&out.stdout).lines().next().unwrap_or("?").to_string();
        let followed = tz_followed(&ffmpeg).unwrap_or_else(|e| panic!("couldn't check how {version} names files: {e:#}"));
        assert!(followed, "{version} ignores the time zone it's given: on Windows, recordings would keep local-time names");
        println!("UTC names checked: {version} names files by the time zone it's given, so recordings are named in UTC");
    }

    #[test]
    fn rejects_traversal() {
        let dir = std::env::temp_dir();
        assert!(resolve(&dir, "../etc/passwd.mp4").is_err());
        assert!(resolve(&dir, "a/b.mp4").is_err());
        assert!(resolve(&dir, ".hidden").is_err());
    }

    #[test]
    fn alerts_outlive_ordinary_recordings() {
        let root = std::env::temp_dir().join(format!("nvr-al-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut cfg = Config::default();
        cfg.storage.dir = root.clone();
        cfg.storage.min_free_gb = 0.0;
        cfg.storage.retention_days = 1;
        cfg.storage.alert_retention_days = 30;
        cfg.cameras.push(CameraConfig { id: "a".into(), url: "x".into(), ..Default::default() });
        let d = cfg.camera_dir(&cfg.cameras[0]);
        std::fs::create_dir_all(&d).unwrap();
        // Three 5-minute files five days ago, and one now.
        let day = Local::now() - CDuration::days(5);
        let base = day.date_naive().and_hms_opt(10, 0, 0).unwrap().and_local_timezone(Local).unwrap();
        for m in [0, 5, 10] {
            let t = base + CDuration::minutes(m);
            std::fs::write(d.join(format!("a_{}.mp4", t.format("%Y-%m-%d_%H-%M-%S"))), b"x").unwrap();
        }
        std::fs::write(d.join(format!("a_{}.mp4", Local::now().format("%Y-%m-%d_%H-%M-%S"))), b"x").unwrap();
        // An alert in the middle file.
        let store = Arc::new(EventStore::open(&d));
        let e: crate::events::Event = serde_json::from_value(serde_json::json!({"id": "ev1", "camera": "a",
            "start": base + CDuration::minutes(6), "end": base + CDuration::minutes(7)}))
        .unwrap();
        store.save_detected(e);
        let stores = HashMap::from([("a".to_string(), store.clone())]);
        cleanup_with(&cfg, &stores, &roomy);
        let left: Vec<String> = list(&d).into_iter().map(|r| r.name).collect();
        assert_eq!(left.len(), 2, "{left:?}"); // today's, and the alert's
        assert!(left.iter().any(|n| n.contains("10-05-00")));
        assert_eq!(store.all().len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn per_camera_limits_and_custom_folders() {
        let root = std::env::temp_dir().join(format!("nvr-st-{}", std::process::id()));
        let other = std::env::temp_dir().join(format!("nvr-st2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&other);
        let mut cfg = Config::default();
        cfg.storage.dir = root.clone();
        cfg.storage.min_free_gb = 0.0;
        cfg.storage.retention_days = 0;
        cfg.cameras.push(CameraConfig { id: "a".into(), url: "x".into(), max_storage_gb: 1.5 / 1024.0, ..Default::default() });
        cfg.cameras.push(CameraConfig { id: "b".into(), url: "x".into(), storage_dir: other.display().to_string(), ..Default::default() });
        for (cam, t) in [("a", "10-00-00"), ("a", "10-05-00"), ("a", "10-10-00"), ("b", "10-00-00"), ("b", "10-05-00")] {
            let d = cfg.camera_dir(cfg.cameras.iter().find(|c| c.id == cam).unwrap());
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join(format!("{cam}_2026-01-01_{t}.mp4")), vec![0u8; 1 << 20]).unwrap();
        }
        // Camera a: 3 MB with a 1.5 MB limit → the two oldest go. Camera b untouched.
        assert_eq!(cleanup_with(&cfg, &HashMap::new(), &roomy), 2);
        assert_eq!(list(&root.join("a")).len(), 1);
        assert_eq!(list(&other.join("b")).len(), 2);
        let u = camera_usage("b", &other.join("b"));
        assert_eq!(u.used_bytes, 2 << 20);
        std::fs::remove_dir_all(&root).unwrap();
        std::fs::remove_dir_all(&other).unwrap();
    }

    #[test]
    fn deleting_a_recording_leaves_the_other_folders_lists_and_clears_its_previews() {
        let _lists = TEST_LISTS.reader();
        let base = std::env::temp_dir().join(format!("gaze-del-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (a, b) = (base.join("a"), base.join("b"));
        for d in [&a, &b] {
            std::fs::create_dir_all(d.join(".thumbs")).unwrap();
            for n in 0..3 {
                std::fs::write(d.join(format!("cam_2026-11-19_10-0{n}-00.mp4")), b"x").unwrap();
            }
        }
        let gone = "cam_2026-11-19_10-01-00.mp4";
        for f in [format!("{gone}.jpg"), format!("{gone}.sprite-000.jpg"), format!("{gone}.sprite.json"), "cam_2026-11-19_10-02-00.mp4.jpg".to_string()] {
            std::fs::write(a.join(".thumbs").join(f), b"x").unwrap();
        }
        assert_eq!((list(&a).len(), list(&b).len()), (3, 3));
        // A file of b appears on disk after it was listed: a's deletion must not make b be read again.
        std::fs::write(b.join("cam_2026-11-19_10-09-00.mp4"), b"x").unwrap();
        delete_recording(&a, gone).unwrap();
        assert_eq!(list(&a).len(), 2, "the deleted one is gone from a's list");
        assert_eq!(list(&b).len(), 3, "b's remembered list was left alone");
        flush_pending_thumbs();
        let left: Vec<String> = std::fs::read_dir(a.join(".thumbs")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
        assert_eq!(left, vec!["cam_2026-11-19_10-02-00.mp4.jpg".to_string()], "only the other recording's preview is left");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn other_saved_data_is_kept_as_long_as_the_cameras_footage() {
        // (Forgets every remembered list below: for writing, or a test reading them alongside loses its own.)
        let _lists = TEST_LISTS.writer();
        let root = std::env::temp_dir().join(format!("nvr-others-{}", std::process::id()));
        let deep = std::env::temp_dir().join(format!("nvr-others-deep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&deep);
        let now = Local::now();
        let mut cfg = Config::default();
        cfg.storage.dir = root.clone();
        cfg.storage.retention_days = 14;
        cfg.cameras.push(CameraConfig { id: "week".into(), url: "x".into(), retention_days: 7, ..Default::default() });
        cfg.cameras.push(CameraConfig { id: "default".into(), url: "x".into(), ..Default::default() });
        let days_of = |cfg: &Config, c: usize| others_kept_from(cfg, &cfg.cameras[c], now).map(|t| (now - t).num_days());
        assert_eq!((days_of(&cfg, 0), days_of(&cfg, 1)), (Some(7), Some(14)), "the camera's own days, or the default");
        assert_eq!(alert_days(&cfg, &cfg.cameras[0]), 7, "alerts as long as the recordings");
        cfg.storage.alert_retention_days = 30;
        assert_eq!(alert_days(&cfg, &cfg.cameras[0]), 30, "…or their own setting");

        // No age limit: back to the oldest footage there still is (the timeline copy's here), none without footage.
        cfg.storage.retention_days = 0;
        assert_eq!(days_of(&cfg, 1), None, "no footage: everything is kept");
        let d = cfg.camera_dir(&cfg.cameras[1]);
        std::fs::create_dir_all(timeline_dir(&d)).unwrap();
        let name = |t: DateTime<Local>| format!("default_{}.mp4", t.format("%Y-%m-%d_%H-%M-%S"));
        std::fs::write(d.join(name(now - CDuration::days(3))), b"x").unwrap();
        std::fs::write(timeline_dir(&d).join(name(now - CDuration::days(5))), b"x").unwrap();
        forget_lists();
        assert_eq!(days_of(&cfg, 1), Some(5));

        // Deep storage: as long as it keeps the footage; can't be reached (no folder): everything is kept.
        cfg.storage.archive.enabled = true;
        cfg.storage.archive.dir = deep.clone();
        cfg.storage.archive.retention_days = 60;
        assert_eq!((days_of(&cfg, 0), days_of(&cfg, 1)), (Some(60), Some(60)), "deep storage's days replace the local ones");
        cfg.storage.archive.retention_days = 0;
        assert_eq!(days_of(&cfg, 1), None, "deep storage not there");
        std::fs::create_dir_all(deep.join("default")).unwrap();
        std::fs::write(deep.join("default").join(name(now - CDuration::days(40))), b"x").unwrap();
        forget_lists();
        assert_eq!(days_of(&cfg, 1), Some(40), "its oldest footage counts");
        // A camera of another GAZE server: its footage is there, not here.
        cfg.cameras[0].remote = Some(Default::default());
        assert_eq!(days_of(&cfg, 0), None);
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&deep);
    }

    #[test]
    fn footage_is_not_deleted_for_room_before_it_was_moved_to_deep_storage() {
        let root = std::env::temp_dir().join(format!("nvr-nodel-{}", std::process::id()));
        let deep = std::env::temp_dir().join(format!("nvr-nodel-deep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&deep);
        std::fs::create_dir_all(&deep).unwrap();
        let mut cfg = Config::default();
        cfg.storage.dir = root.clone();
        // 10 GB wanted free on a 100 GB disk with 8 GB free (but the last line, half of it, is below that): the
        // disk "needs room" without being about to be full.
        cfg.storage.min_free_gb = 10.0;
        cfg.storage.retention_days = 0;
        cfg.storage.archive.enabled = true;
        cfg.storage.archive.dir = deep.clone();
        cfg.cameras.push(CameraConfig { id: "with".into(), url: "x".into(), ..Default::default() });
        cfg.cameras.push(CameraConfig { id: "without".into(), url: "x".into(), archive_mode: "off".into(), ..Default::default() });
        let base = Local::now() - CDuration::hours(5);
        for c in &cfg.cameras {
            let d = cfg.camera_dir(c);
            std::fs::create_dir_all(&d).unwrap();
            for m in 0..4 {
                let t = base + CDuration::minutes(m * 5);
                std::fs::write(d.join(format!("{}_{}.mp4", c.id, t.format("%Y-%m-%d_%H-%M-%S"))), b"x").unwrap();
            }
        }
        cleanup_with(&cfg, &HashMap::new(), &|_| disk("one", 8, 100));
        let with = list(&cfg.camera_dir(&cfg.cameras[0])).len();
        let without = list(&cfg.camera_dir(&cfg.cameras[1])).len();
        assert_eq!(with, 4, "nothing is deleted before deep storage has it");
        assert_eq!(without, 1, "a camera without deep storage keeps only its newest file");
        assert!(take_urgent_move(), "the mover is asked to hurry");
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&deep);
    }

    /// Files of `id` every 5 minutes from `first` on, in `dir`.
    fn record(dir: &Path, id: &str, first: DateTime<Local>, n: i64) {
        std::fs::create_dir_all(dir).unwrap();
        for i in 0..n {
            let t = (first + CDuration::minutes(5 * i)).with_timezone(&crate::clock::Utc);
            let f = dir.join(format!("{id}_{}Z.mp4", t.format("%Y-%m-%d_%H-%M-%S")));
            std::fs::write(&f, b"x").unwrap();
            // (Last written when it ended, as the real ones.)
            std::fs::File::options().write(true).open(&f).unwrap().set_modified((t + CDuration::minutes(5)).into()).unwrap();
        }
    }

    /// Two drives of the same size: the full one is cleared (oldest first) whatever room the other has, that one is
    /// left alone, and the room is asked again after each file deleted, not for every file there is.
    #[test]
    fn two_drives_of_the_same_size_are_two_drives() {
        let root = std::env::temp_dir().join(format!("nvr-twin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut cfg = Config::default();
        cfg.storage.dir = root.join("c");
        cfg.storage.min_free_gb = 10.0;
        cfg.storage.retention_days = 0;
        for (id, place) in [("roomy", "c"), ("full", "d")] {
            cfg.cameras.push(CameraConfig { id: id.into(), url: "x".into(), storage_dir: root.join(place).display().to_string(), ..Default::default() });
            // (The roomy drive's footage is the oldest: that used to end the clearing at once.)
            record(&root.join(place).join(id), id, Local::now() - CDuration::days(if id == "roomy" { 9 } else { 2 }), 40);
        }
        let asked = std::sync::atomic::AtomicUsize::new(0);
        let left = |p: &str| std::fs::read_dir(root.join(p)).unwrap().count() as u64;
        // The full drive: 9 GB free, and 1 GB more with each file gone. (Wanted: 10 GB; once clearing, 11.)
        let space = |p: &Path| {
            asked.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if p.starts_with(root.join("c")) { disk("c", 500, 1000) } else { disk("d", 9 + 40 - left("d/full"), 1000) }
        };
        cfg.storage.min_free_gb = 10.0;
        assert_eq!(cleanup_with(&cfg, &HashMap::new(), &space), 6, "the reserve of a 1,000 GB drive (1%), and half of that once clearing");
        assert_eq!((left("c/roomy"), left("d/full")), (40, 34));
        let first = list(&root.join("d").join("full")).last().unwrap().start;
        assert!(first > Local::now() - CDuration::days(2) + CDuration::minutes(29), "the oldest went");
        assert!(asked.load(std::sync::atomic::Ordering::Relaxed) < 12, "one question per folder, and per file deleted");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Removed cameras: their footage goes when its days are over, also the newest file, but not what a case holds;
    /// folders that aren't GAZE's (and other files) stay as they are.
    #[test]
    fn removed_cameras_age_out_and_other_folders_are_left_alone() {
        let _locker = crate::cases::TEST_LOCKER.reader();
        let root = std::env::temp_dir().join(format!("nvr-gone-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut cfg = Config::default();
        cfg.storage.dir = root.clone();
        cfg.storage.min_free_gb = 0.0;
        cfg.storage.retention_days = 7;
        cfg.storage.alert_retention_days = 0;
        cfg.cameras.push(CameraConfig { id: "here".into(), url: "x".into(), ..Default::default() });
        let long_ago = Local::now() - CDuration::days(30);
        let count = |p: &str| std::fs::read_dir(root.join(p)).map(|rd| rd.flatten().filter(|e| e.path().is_file()).count()).unwrap_or(0);
        let events = |p: &str| std::fs::create_dir_all(root.join(p).join("events")).unwrap();
        // Removed today; a case holds its 2nd recording (by the camera's id: the folder has another name).
        let gone = CameraConfig { id: "gone-cam".into(), name: "Gone".into(), folder: "Old garage".into(), ..Default::default() };
        record(&root.join("Old garage"), "gone-cam", long_ago, 4);
        record(&root.join("Old garage").join("timeline"), "gone-cam", long_ago, 4);
        std::fs::write(root.join("Old garage").join("holiday.mp4"), b"mine").unwrap();
        crate::removed::note(&mut cfg, &gone, root.join("Old garage"), false);
        crate::cases::hold_for_test("held", "gone-cam", long_ago + CDuration::minutes(6), long_ago + CDuration::minutes(9));
        // Its alerts: an old one, and one a case holds.
        let store = EventStore::open(&root.join("Old garage"));
        for (id, min) in [("old", 1), ("kept", 7)] {
            let t = long_ago + CDuration::minutes(min);
            store.save_detected(serde_json::from_value(serde_json::json!({"id": id, "camera": "gone-cam", "start": t, "end": t})).unwrap());
        }
        drop(store);
        // Removed before GAZE kept a list: told by its files.
        record(&root.join("Old porch"), "old-porch", long_ago, 3);
        events("Old porch");
        // Not GAZE's: copies someone made of a camera's footage, another server's camera, a plain video folder.
        record(&root.join("Police copies"), "here", long_ago, 3);
        events("Police copies");
        record(&root.join("Copied"), "old-porch", long_ago, 3);
        record(&root.join("Other server"), "drive", long_ago, 3);
        record(&root.join("Other server"), "drive", Local::now() - CDuration::minutes(12), 2);
        events("Other server");
        std::fs::create_dir_all(root.join("Films")).unwrap();
        std::fs::write(root.join("Films").join("trip_2020-01-01_10-00-00.mp4"), b"x").unwrap();
        std::fs::write(root.join("Films").join("film.mp4"), b"x").unwrap();
        // This camera's own footage: all but the newest is past its days.
        record(&root.join("here"), "here", long_ago, 3);

        cleanup_with(&cfg, &HashMap::new(), &roomy);
        assert_eq!(count("Old garage"), 2, "the held recording, and the file that isn't GAZE's");
        assert_eq!(count("Old garage/timeline"), 1, "the held one's light copy");
        let store = crate::removed::alerts_of(&root.join("Old garage")).unwrap();
        assert_eq!(store.all().iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["kept"], "alerts go with their footage's days");
        drop(store);
        assert_eq!(count("Old porch"), 0);
        assert_eq!((count("Police copies"), count("Copied"), count("Other server"), count("Films")), (3, 3, 5, 2), "nothing touched");
        assert_eq!(count("here"), 1, "a camera keeps its newest");
        // Still listed (something is held); and a folder a camera takes again is that camera's.
        assert!(crate::removed::finished(&cfg).is_empty());
        cfg.cameras.push(gone);
        crate::removed::drop_used(&mut cfg);
        assert!(cfg.removed.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// "Delete them": everything of the camera goes, in deep storage too, except what a case holds and what isn't
    /// GAZE's; the folders go when that leaves them empty.
    #[test]
    fn deleting_a_cameras_footage_keeps_what_is_held_and_what_is_not_gazes() {
        let _locker = crate::cases::TEST_LOCKER.reader();
        let root = std::env::temp_dir().join(format!("nvr-del-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut cfg = Config::default();
        cfg.storage.dir = root.join("rec");
        cfg.storage.archive.enabled = true;
        cfg.storage.archive.dir = root.join("nas");
        std::fs::create_dir_all(&cfg.storage.archive.dir).unwrap();
        let start = Local::now() - CDuration::days(3);
        for id in ["del-all", "del-held", "del-lost"] {
            let cam = CameraConfig { id: id.into(), name: id.into(), ..Default::default() };
            let dir = cfg.camera_dir(&cam);
            record(&dir, id, start, 5);
            record(&dir.join("timeline"), id, start, 5);
            record(&cfg.storage.archive.dir.join(id), id, start - CDuration::days(3), 5);
            std::fs::create_dir_all(dir.join(".thumbs")).unwrap();
            std::fs::write(dir.join(format!("{id}_2026-01-01_10-00-00Z.part.mp4")), b"x").unwrap();
            crate::removed::note(&mut cfg, &cam, dir, true);
        }
        // An alert's pictures, but the list of alerts isn't there any more; and one that a case holds.
        let alert = |id: &str, name: &str| {
            let dir = cfg.storage.dir.join(id).join("events");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(format!("{name}-face0-0.jpg")), b"x").unwrap();
        };
        alert("del-all", "ev-20260101-100000-000");
        alert("del-lost", "ev-20260101-110000-000");
        crate::cases::hold_for_test("ev-20260101-110000-000", "del-lost", start - CDuration::days(90), start - CDuration::days(90));
        std::fs::write(cfg.storage.dir.join("del-held").join("notes.txt"), b"mine").unwrap();
        crate::cases::hold_for_test("deep case", "del-held", start - CDuration::days(3), start - CDuration::days(3) + CDuration::minutes(1));

        let out: Vec<_> = cfg.removed.iter().map(|r| crate::removed::delete_footage(&cfg, r)).collect();
        // (5 here, 5 of the timeline's copy, 5 in deep storage, and the one that was never finished.)
        assert_eq!((out[0].files, out[0].locked, out[0].busy, out[0].unreachable), (16, 0, 0, false));
        assert_eq!((out[1].files, out[1].locked, out[1].case.as_deref()), (15, 1, Some("deep case")));
        let gone = crate::removed::finished(&cfg);
        assert_eq!(gone.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["del-all", "del-lost"]);
        for r in &cfg.removed {
            crate::removed::sweep(&cfg, r, &root.join("data"));
        }
        assert!(!cfg.storage.dir.join("del-all").exists() && !cfg.storage.archive.dir.join("del-all").exists(), "empty folders go");
        assert!(cfg.storage.dir.join("del-held").join("notes.txt").exists(), "someone's own file stays");
        let lost = cfg.storage.dir.join("del-lost");
        assert!(!lost.join("timeline").exists() && lost.join("events").join("ev-20260101-110000-000-face0-0.jpg").exists(), "the held alert stays");
        assert_eq!(std::fs::read_dir(cfg.storage.archive.dir.join("del-held")).unwrap().count(), 1, "the held recording");
        // A drive that is off: said so, and tried again later.
        std::fs::rename(root.join("nas"), root.join("off")).unwrap();
        let out = crate::removed::delete_footage(&cfg, &cfg.removed[1]);
        assert!(out.unreachable && crate::removed::finished(&cfg).iter().all(|r| r.id != "del-held"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn room_levels_scale_to_any_disk() {
        let g = 1u64 << 30;
        // A small 32 GB drive (the default 5 GB reserve is kept): the last line stays below the reserve.
        let l = levels_for(5.0, 8 * g, 32 * g);
        assert_eq!((l.reserve, l.floor), (5 * g, (32 * g / 10).min(5 * g / 2)));
        assert!(l.floor < l.reserve && l.reserve < l.target && l.target < l.soft && l.soft < l.relief);
        // A tiny one: nothing is above the disk's own tenth, and the order still holds.
        let l = levels_for(5.0, 2 * g, 8 * g);
        assert!(l.floor <= 8 * g / 10 + 1 && l.floor < l.reserve);
        // A 4 TB drive: the reserve and the early start scale with it (1 % and 2 %).
        let l = levels_for(5.0, 900 * g, 4096 * g);
        assert_eq!(l.reserve, 4096 * g / 100);
        assert!(l.soft - l.reserve >= 4096 * g / 50 - 1);
        assert!(l.floor <= l.reserve && l.floor >= g);
    }

    #[test]
    fn deep_storage_listing_is_remembered_and_takes_in_moved_files_at_once() {
        let _lists = TEST_LISTS.reader();
        let base = std::env::temp_dir().join(format!("gaze-deep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (local, deep) = (base.join("l"), base.join("d"));
        std::fs::create_dir_all(&local).unwrap();
        std::fs::create_dir_all(&deep).unwrap();
        set_archive(&local, Some(deep.clone()));
        for n in 0..2 {
            std::fs::write(deep.join(format!("cam_2026-11-19_10-0{n}-00.mp4")), b"x").unwrap();
        }
        // Not listed yet: nothing for now, and the page is told it is still loading; then read (here at once).
        assert!(deep_loading(&local) && list_archived(&local).is_empty());
        warm_deep(std::slice::from_ref(&deep));
        // (A reader started by the first look may still be at it: up to 10 s on a busy machine.)
        for _ in 0..500 {
            if !deep_loading(&local) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(!deep_loading(&local));
        assert_eq!(list_archived(&local).len(), 2);
        // A file that appears on the drive meanwhile isn't looked for again within the minute…
        std::fs::write(deep.join("cam_2026-11-19_10-05-00.mp4"), b"x").unwrap();
        assert_eq!(list_archived(&local).len(), 2);
        // …but one the mover just put there is in the list straight away, newest first.
        let r = Recording { name: "cam_2026-11-19_10-09-00.mp4".into(), size: 1, start: parse_start("cam_2026-11-19_10-09-00.mp4").unwrap(), end: Local::now() };
        list_added(&deep, &r);
        let l = list_archived(&local);
        assert_eq!((l.len(), l[0].name.as_str()), (3, "cam_2026-11-19_10-09-00.mp4"));
        // A drive that can't be read gives no list rather than an empty one to replace what is known.
        assert!(list_try(&base.join("nope")).is_none());
        set_archive(&local, None);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn after_deleting_everything_a_folder_is_read_afresh() {
        let _lists = TEST_LISTS.writer();
        let dir = std::env::temp_dir().join(format!("gaze-forget-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for n in 0..2 {
            std::fs::write(dir.join(format!("cam_2026-11-19_10-0{n}-00.mp4")), b"x").unwrap();
        }
        assert_eq!(list(&dir).len(), 2);
        for n in 0..2 {
            std::fs::remove_file(dir.join(format!("cam_2026-11-19_10-0{n}-00.mp4"))).unwrap();
        }
        // (Kept a few seconds: the deleted files were still listed, and the page got them back.)
        assert_eq!(list(&dir).len(), 2);
        forget_lists();
        assert!(list(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_index_of_deep_storage_survives_a_restart_and_shows_at_once() {
        let base = std::env::temp_dir().join(format!("gaze-idx-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        // (One folder for all tests: the setting is made once per run.)
        init_index(&std::env::temp_dir().join("gaze-test-index-data"));
        let deep = base.join("deep");
        std::fs::create_dir_all(&deep).unwrap();
        let recs: Vec<Recording> = (0..3)
            .map(|n| {
                let name = format!("cam_2026-11-19_10-0{n}-00.mp4");
                Recording { start: parse_start(&name).unwrap(), end: parse_start(&name).unwrap() + CDuration::seconds(300), size: 7, name }
            })
            .collect();
        save_index(&deep, &recs);
        let back = load_index(&deep).expect("an index");
        assert_eq!(back.len(), 3);
        assert_eq!((back[0].name.as_str(), back[0].size), ("cam_2026-11-19_10-02-00.mp4", 7), "newest first");
        assert_eq!(back[2].end - back[2].start, CDuration::seconds(300));
        // Another folder has no index; a damaged file is no index.
        assert!(load_index(&base.join("other")).is_none());
        std::fs::write(index_file(&deep).unwrap(), b"not gzip").unwrap();
        assert!(load_index(&deep).is_none());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn pages_get_the_remembered_list_at_once_and_it_is_read_again_behind_the_scenes() {
        let _lists = TEST_LISTS.reader();
        let base = std::env::temp_dir().join(format!("gaze-quick-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let dir = base.join("cam");
        std::fs::create_dir_all(&dir).unwrap();
        // (One folder for all tests: the setting is made once per run.)
        init_index(&std::env::temp_dir().join("gaze-test-index-data"));
        let _ = std::fs::remove_file(index_file(&dir).unwrap()); // (of an earlier run with the same process number)
        for n in 0..2 {
            std::fs::write(dir.join(format!("cam_2026-11-19_10-0{n}-00.mp4")), b"x").unwrap();
        }
        // The first look reads the folder (and the index is written).
        assert_eq!(list_quick(&dir).len(), 2);
        assert!(index_file(&dir).unwrap().is_file());
        // "A new run": nothing in memory, one more file on disk. The page gets the kept list at once…
        LIST_CACHE.locked().get_or_insert_with(HashMap::new).remove(&dir);
        std::fs::write(dir.join("cam_2026-11-19_10-05-00.mp4"), b"x").unwrap();
        assert_eq!(list_quick(&dir).len(), 2, "the index stands in");
        // …and the folder is read again behind the scenes.
        let mut n = 0;
        for _ in 0..100 {
            n = list_quick(&dir).len();
            if n == 3 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
        assert_eq!(n, 3);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_reading_begun_before_a_move_keeps_the_moved_recording() {
        let _lists = TEST_LISTS.reader();
        let dir = std::env::temp_dir().join(format!("gaze-recent-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let now = Local::now();
        let rec = |n: &str| Recording { name: n.into(), size: 1, start: now, end: now };
        std::fs::write(dir.join("a.mp4"), b"x").unwrap();
        std::fs::write(dir.join("b.mp4"), b"x").unwrap();
        list_store(&dir, vec![rec("a.mp4")]);
        // The mover puts b in; then a reading that started before it is stored.
        list_added(&dir, &rec("b.mp4"));
        list_store(&dir, vec![rec("a.mp4")]);
        let names: Vec<String> = LIST_CACHE.locked().as_ref().unwrap()[&dir].1.iter().map(|r| r.name.clone()).collect();
        assert!(names.contains(&"b.mp4".to_string()), "{names:?}");
        // Gone from the disk since (deleted): not brought back.
        std::fs::remove_file(dir.join("b.mp4")).unwrap();
        list_store(&dir, vec![rec("a.mp4")]);
        assert_eq!(LIST_CACHE.locked().as_ref().unwrap()[&dir].1.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
