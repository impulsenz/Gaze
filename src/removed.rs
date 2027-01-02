//! Cameras that were removed, for as long as footage of theirs is still on a disk.
//!
//! When a camera goes (deleted on the page, or missing from an imported setup), the settings keep a short entry of it
//! (`Config::removed`): its id, name, folder and keep times. With that the clean-up goes on treating its footage as
//! before (`storage::cleanup`, `archive::run`): it goes when its days are over, or moves to deep storage and goes from
//! there; and what an Evidence Locker case holds stays (a case knows footage by the camera's id, which a folder's name
//! doesn't tell). "Delete them" deletes it at once ([`delete_footage`]), deep storage included, except what a case
//! holds; what can't go now (a drive that is off, a recording being played) goes at a later clean-up. An entry is
//! dropped when nothing is left ([`finished`]).
//!
//! Folders of cameras removed before GAZE kept this list (1.0.55) are told by the names of their recordings
//! ([`unlisted`]). Any other folder beside the cameras' isn't GAZE's: nothing in it is touched.

use crate::clock::{DateTime, Duration, Local};
use crate::config::{ArchivePlan, CameraConfig, Config, RemovedCamera};
use crate::events::EventStore;
use crate::storage::{self, Recording};
use serde::Serialize;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use tracing::{info, warn};

impl RemovedCamera {
    fn of(cam: &CameraConfig, dir: PathBuf, delete: bool) -> Self {
        Self {
            id: cam.id.clone(),
            name: cam.name.clone(),
            dir,
            delete,
            retention_days: cam.retention_days,
            max_storage_gb: cam.max_storage_gb,
            archive_mode: cam.archive_mode.clone(),
            archive_after_hours: cam.archive_after_hours,
            archive_retention_days: cam.archive_retention_days,
        }
    }

    /// As it was in the settings, as far as its footage goes.
    pub fn as_camera(&self) -> CameraConfig {
        CameraConfig {
            id: self.id.clone(),
            name: self.name.clone(),
            enabled: false,
            retention_days: self.retention_days,
            max_storage_gb: self.max_storage_gb,
            archive_mode: self.archive_mode.clone(),
            archive_after_hours: self.archive_after_hours,
            archive_retention_days: self.archive_retention_days,
            ..Default::default()
        }
    }

    /// Its folder in deep storage (whether or not it is there), unless a camera in the settings uses that one.
    fn deep_folder(&self, cfg: &Config) -> Option<PathBuf> {
        let root = &cfg.storage.archive.dir;
        let name = self.dir.file_name().filter(|_| !root.as_os_str().is_empty())?;
        let used = cfg.cameras.iter().any(|c| cfg.camera_dir(c).file_name().is_some_and(|n| n.eq_ignore_ascii_case(name)));
        (!used).then(|| root.join(name))
    }

    /// Does its footage move to deep storage, and how?
    pub fn deep_plan(&self, cfg: &Config) -> Option<ArchivePlan> {
        Some(ArchivePlan { dest: self.deep_folder(cfg)?, ..cfg.archive_for(&self.as_camera())? })
    }

    /// Where footage of it can be in deep storage: also when it was switched off since (as long as it is there).
    pub fn deep_dir(&self, cfg: &Config) -> Option<PathBuf> {
        self.deep_folder(cfg).filter(|d| self.deep_plan(cfg).is_some() || d.is_dir())
    }
}

/// The same path (Windows' folder names don't tell capitals apart). Asks no disk.
fn same(a: &Path, b: &Path) -> bool {
    a.as_os_str().eq_ignore_ascii_case(b.as_os_str())
}

/// A folder's own path, however it is written (asks the disk).
fn real(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

/// The folders the cameras in the settings record into.
fn used(cfg: &Config) -> HashSet<PathBuf> {
    cfg.cameras.iter().map(|c| real(&cfg.camera_dir(c))).collect()
}

/// The camera whose recording a file is, by its name: `<camera id>_<date>_<time>.mp4` (or `….part.mp4`, still being
/// finished). None: not a recording of GAZE's.
pub fn owner(file: &str) -> Option<&str> {
    let stem = file.strip_suffix(crate::mp4fix::PART_SUFFIX).or_else(|| file.strip_suffix(".mp4"))?;
    storage::parse_stem(stem)?;
    let stem = stem.strip_suffix('Z').unwrap_or(stem);
    let id = stem[..stem.len() - 19].strip_suffix('_')?;
    (!id.is_empty()).then_some(id)
}

/// GAZE's recordings in a folder, as it is now, newest first. None: the drive it is on isn't there.
fn recordings_in(dir: &Path) -> Option<Vec<Recording>> {
    match storage::list_try(dir) {
        Some(mut v) => {
            v.retain(|r| owner(&r.name).is_some());
            storage::trim_ends(&mut v);
            Some(v)
        }
        None => (!dir.exists() && dir.parent().is_some_and(Path::is_dir)).then(Vec::new),
    }
}

/// Remember `cam` (whose folder is `dir`) as removed.
pub fn note(cfg: &mut Config, cam: &CameraConfig, dir: PathBuf, delete: bool) {
    cfg.removed.retain(|r| !same(&r.dir, &dir));
    cfg.removed.push(RemovedCamera::of(cam, dir, delete));
}

/// A folder that a camera in the settings uses (again) is that camera's, with all that is in it.
pub fn drop_used(cfg: &mut Config) {
    let used: Vec<PathBuf> = cfg.cameras.iter().map(|c| cfg.camera_dir(c)).collect();
    cfg.removed.retain(|r| !used.iter().any(|d| same(d, &r.dir)));
}

/// The listed removed cameras (not one whose folder a camera uses, written in another way).
pub fn listed(cfg: &Config) -> Vec<RemovedCamera> {
    if cfg.removed.is_empty() {
        return Vec::new();
    }
    let used = used(cfg);
    cfg.removed.iter().filter(|r| !used.contains(&real(&r.dir))).cloned().collect()
}

/// Every removed camera whose footage is still looked after: the listed ones, and what [`unlisted`] finds.
pub fn all(cfg: &Config) -> Vec<RemovedCamera> {
    let mut v = listed(cfg);
    v.extend(unlisted(cfg));
    v
}

/// Folders beside the cameras' that GAZE made for a camera which isn't in the settings any more (removed before
/// 1.0.55), or a camera's old folder there since it got a storage folder of its own. Left alone: folders without the
/// alerts folder GAZE puts in each camera's (somebody's copies of recordings), footage of several cameras together or
/// of a camera that is still here, and a folder something was recorded into in the last day (another GAZE server using
/// the same place).
fn unlisted(cfg: &Config) -> Vec<RemovedCamera> {
    let Ok(rd) = std::fs::read_dir(&cfg.storage.dir) else { return Vec::new() };
    let mut known = used(cfg);
    known.extend(cfg.removed.iter().map(|r| real(&r.dir)));
    let mut found = Vec::new();
    for dir in rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()) {
        let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if name.starts_with('.') || !dir.join("events").is_dir() || known.contains(&real(&dir)) {
            continue;
        }
        let mut recs = recordings_in(&dir).unwrap_or_default();
        recs.extend(recordings_in(&storage::timeline_dir(&dir)).unwrap_or_default());
        let owners: HashSet<&str> = recs.iter().filter_map(|r| owner(&r.name)).collect();
        let (Some(id), 1) = (owners.iter().next().map(|i| i.to_string()), owners.len()) else { continue };
        let named = |c: &CameraConfig| [&c.id, &c.folder].iter().any(|n| n.trim().eq_ignore_ascii_case(&name));
        let here = cfg.cameras.iter().find(|c| c.id == id);
        if here.is_some_and(|c| !named(c)) || cfg.removed.iter().any(|r| r.id == id) || recs.iter().any(|r| r.end > Local::now() - Duration::days(1)) {
            continue;
        }
        // (As before the list: its days on this computer are the general ones; what is in deep storage isn't touched.)
        found.push(RemovedCamera { id, name, dir, archive_mode: "off".into(), ..Default::default() });
    }
    found
}

/// What deleting a removed camera's footage did, and what stayed.
#[derive(Debug, Default, Clone, PartialEq, Serialize)]
pub struct Deleted {
    /// Recordings and alerts.
    pub files: u64,
    pub bytes: u64,
    /// Kept: an Evidence Locker case (this one, for the first of them) holds them.
    pub locked: u64,
    pub case: Option<String>,
    /// Couldn't be deleted now (a recording that is being played): tried again at the next clean-up.
    pub busy: u64,
    /// This computer's drive or deep storage can't be reached: deleted when it can.
    pub unreachable: bool,
}

/// Delete a removed camera's recordings and alerts, on this computer and in deep storage, except what a case holds.
pub fn delete_footage(cfg: &Config, r: &RemovedCamera) -> Deleted {
    let mut out = Deleted::default();
    let mut folders = vec![r.dir.clone(), storage::timeline_dir(&r.dir)];
    folders.extend(r.deep_dir(cfg));
    for (i, dir) in folders.iter().enumerate() {
        let Some(recs) = recordings_in(dir) else {
            // (No folder for the timeline's copy: the camera had none.)
            out.unreachable |= i != 1;
            continue;
        };
        // (A file GAZE itself still has open to show it couldn't be deleted on Windows.)
        crate::vstore::close_all();
        for rec in recs {
            if let Some(case) = storage::held(&r.id, &rec.name, rec.start, rec.end) {
                out.locked += 1;
                out.case.get_or_insert(case);
            } else if storage::delete_recording(dir, &rec.name).is_ok() {
                out.files += 1;
                out.bytes += rec.size;
            } else {
                out.busy += 1;
            }
        }
    }
    storage::flush_pending_thumbs();
    if let Some(store) = alerts_of(&r.dir) {
        let held = |e: &crate::events::Event| crate::cases::locks_event(&r.id, &e.id).or_else(|| crate::cases::locks_time(&r.id, e.start, e.end));
        out.files += store.remove_where(|e| held(e).is_none()) as u64;
        for case in store.all().iter().filter_map(held) {
            out.locked += 1;
            out.case.get_or_insert(case);
        }
        store.flush();
    }
    out
}

/// A removed camera's alerts, if it has any.
pub fn alerts_of(dir: &Path) -> Option<EventStore> {
    dir.join("events").join("events.jsonl").is_file().then(|| EventStore::open(dir))
}

/// A removed camera's footage that is still kept (Insights → Storage).
#[derive(Debug, Clone, Serialize)]
pub struct Left {
    pub name: String,
    pub dir: PathBuf,
    /// On this computer: recordings and alerts.
    pub bytes: u64,
    /// In deep storage.
    pub deep: u64,
    pub oldest: Option<DateTime<Local>>,
    /// Days it is kept (None: until room is needed).
    pub keep_days: Option<u64>,
    /// "Delete them" was chosen: what is left is held by a case, or on a drive that can't be reached.
    pub going: bool,
}

/// What is left of every removed camera, the largest first.
pub fn left(cfg: &Config) -> Vec<Left> {
    let mut v: Vec<Left> = Vec::new();
    for r in all(cfg) {
        let mut oldest = None;
        let mut size = |dir: &Path| {
            let recs = recordings_in(dir).unwrap_or_default();
            oldest = oldest.into_iter().chain(recs.last().map(|r| r.start)).min();
            recs.iter().map(|r| r.size).sum::<u64>()
        };
        let bytes = size(&r.dir) + size(&storage::timeline_dir(&r.dir)) + crate::library::dir_size(&r.dir.join("events"));
        let deep = r.deep_dir(cfg).map_or(0, |d| size(&d));
        if bytes + deep > 0 {
            v.push(Left { keep_days: storage::footage_days(cfg, &r.as_camera()), going: r.delete, name: r.name, dir: r.dir, bytes, deep, oldest });
        }
    }
    v.sort_by_key(|l| std::cmp::Reverse(l.bytes + l.deep));
    v
}

/// The listed cameras of which nothing is left. (A drive that isn't there can't tell: those stay listed.)
pub fn finished(cfg: &Config) -> Vec<RemovedCamera> {
    let gone = |r: &&RemovedCamera| {
        let none = |dir: &Path| recordings_in(dir).is_some_and(|v| v.is_empty());
        none(&r.dir)
            && (!storage::timeline_dir(&r.dir).exists() || none(&storage::timeline_dir(&r.dir)))
            && r.deep_dir(cfg).is_none_or(|d| none(&d))
            && alerts_of(&r.dir).is_none_or(|s| s.complete() && s.all().is_empty())
    };
    listed(cfg).iter().filter(gone).cloned().collect()
}

/// `delete_footage` in words, for the log.
pub fn said(r: &RemovedCamera, d: &Deleted) -> String {
    let mut s = format!("[{}] deleted {} recording(s) and alert(s) of the removed camera, {:.1} GB", r.name, d.files, d.bytes as f64 / 1e9);
    if let Some(case) = &d.case {
        s += &format!("; {} kept: the Evidence Locker holds them (case \"{case}\")", d.locked);
    }
    if d.busy > 0 {
        s += &format!("; {} still in use: deleted at the next clean-up", d.busy);
    }
    if d.unreachable {
        s += "; a drive can't be reached: what is there is deleted when it is back";
    }
    s
}

/// Take off what GAZE made beside a camera's footage (previews, the parcel watch's pictures and log, and in the data
/// folder its heat maps and AI boxes), then its folders, each only if that leaves it empty: anything else in there
/// isn't GAZE's.
pub fn sweep(cfg: &Config, r: &RemovedCamera, data_dir: &Path) {
    use crate::detect::{EMPTY_SPOT_DIR, PARCEL_LOG, PARCEL_STATE};
    let dir = &r.dir;
    if used(cfg).contains(&real(dir)) {
        return;
    }
    // (Alerts a case holds stay, also when the list that names them is lost: their files begin with the alert's id.)
    let held = |f: &str| f.match_indices(['-', '.']).any(|(i, _)| crate::cases::locks_event(&r.id, &f[..i]).is_some());
    let alerts = dir.join("events");
    let keep = std::fs::read_dir(&alerts).is_ok_and(|rd| rd.flatten().any(|e| held(&e.file_name().to_string_lossy())));
    let made = [
        storage::timeline_dir(dir),
        crate::talkmix::talk_dir(dir),
        crate::scrub::dir(dir),
        dir.join(".buffer"),
        dir.join(EMPTY_SPOT_DIR),
        dir.join(crate::spot::DIR),
        dir.join(".thumbs"),
        alerts,
    ];
    for d in made.iter().take(made.len() - keep as usize).filter(|d| d.is_dir()) {
        if let Err(e) = std::fs::remove_dir_all(d) {
            warn!("could not delete {}: {e}", d.display());
        }
    }
    for f in [".cloud-uploaded", PARCEL_LOG, PARCEL_STATE] {
        let _ = std::fs::remove_file(dir.join(f));
    }
    if std::fs::remove_dir(dir).is_ok() {
        info!("deleted {}: nothing is left of the removed camera \"{}\"", dir.display(), r.name);
    }
    if let Some(d) = r.deep_dir(cfg) {
        let _ = std::fs::remove_dir_all(d.join(".thumbs"));
        let _ = std::fs::remove_dir(&d);
    }
    // (By the camera's id: a new camera can have the same one.)
    if storage::valid_folder(&r.id) && !cfg.cameras.iter().any(|c| c.id == r.id) {
        for d in ["heat", "boxes"] {
            let _ = std::fs::remove_dir_all(data_dir.join(d).join(&r.id));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whose_recording_a_file_is() {
        for (file, id) in [
            ("front-door_2026-11-08_14-05-00Z.mp4", Some("front-door")),
            ("cam_2_2026-11-08_14-05-00.mp4", Some("cam_2")),
            ("front-door_2026-11-08_14-05-00Z.part.mp4", Some("front-door")),
            ("2026-11-08_14-05-00.mp4", None),
            ("_2026-11-08_14-05-00.mp4", None),
            ("holiday.mp4", None),
            ("écharpe_2026-13-08_14-05-00.mp4", None),
            ("front-door_2026-11-08_14-05-00Z.mkv", None),
        ] {
            assert_eq!(owner(file), id, "{file}");
        }
    }
}
