//! How a learned state (or one of your own kinds of things, `things.rs`)
//! gets its pictures and learns from them.
//!
//! * **Recent pictures** (`Recent`): what GAZE saw and wasn't sure of, or
//!   what it found in the recordings (`collect`), waiting to be sorted: you
//!   say what each one shows, and it becomes an example. Pictures like one
//!   that is there already aren't kept twice.
//! * **Learning** (`learn`, in the background): whenever the examples have
//!   changed and you have stopped sorting for a moment, they are trained on
//!   (`teach.rs`); the answers go on with what it knew until that is done.
//! * **By itself**: GAZE sorts pictures it can be certain of without you
//!   (`StateStore::add_auto`): an unsure look with sure looks of the same
//!   state shortly before and after it. Those are marked, limited in number,
//!   never used to judge a model, and a model that does worse with them than
//!   the one before on the pictures you sorted is thrown away with them.

use super::*;
use crate::teach::{Eyes, LIGHT_EYE, Lesson, Model};

/// Pictures waiting to be sorted, at most.
const RECENT: usize = 100;
/// Examples GAZE sorts by itself, at most, for each name.
const AUTO: usize = 20;
/// Two pictures this alike are the same, for learning from.
pub const SAME: f32 = 0.985;
/// It learns by itself only once it is right this often (`Model::right`).
pub const TRUSTED: f32 = 0.9;
/// You have stopped sorting for this long: time to learn.
const SETTLED: Duration = Duration::from_secs(12);
/// With only its own pictures new, it learns this often at most.
const AUTO_EVERY_HOURS: i64 = 3;

/// A picture waiting to be sorted.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Recent {
    /// Its file in the state's folder, and the whole camera picture it is from ("" = none).
    pub file: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub full: String,
    /// When the camera saw it.
    pub at: DateTime<Local>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub camera: String,
    /// The alert it is from (things).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub event: String,
    /// What GAZE took it for, and how sure it was ("" = it hadn't learned yet).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default)]
    pub score: f32,
}

/// What is known of a state's model.
#[derive(Default)]
pub(super) struct Taught {
    model: Option<Arc<Model>>,
    read: bool,
    /// Learning from a set of pictures that didn't work (`teach::lesson`): not tried again.
    failed: Option<(u64, String)>,
    now: bool,
    edited: Option<Instant>,
}

/// How its learning goes, for the page.
#[derive(Debug, Clone, Serialize, Default)]
pub struct Learning {
    /// It is learning now, or about to.
    pub now: bool,
    /// From how many pictures, when.
    pub pictures: usize,
    pub at: Option<DateTime<Local>>,
    /// The share it got right of pictures it hadn't seen (None: too few to test).
    pub right: Option<f32>,
    /// It sees with the sharp picture model.
    pub sharp: bool,
    pub error: String,
}

fn own_file(f: &str) -> bool {
    !f.is_empty() && !f.contains(['/', '\\', ':']) && !f.contains("..")
}

impl StateStore {
    fn model_file(&self, id: &str) -> PathBuf {
        self.dir.join(id).join("model.json")
    }

    /// What it has learned, if it has.
    pub fn model(&self, id: &str) -> Option<Arc<Model>> {
        let mut t = self.taught.locked();
        let t = t.entry(id.to_string()).or_default();
        if !std::mem::replace(&mut t.read, true) {
            t.model = Model::load(&self.model_file(id)).map(Arc::new);
        }
        t.model.clone()
    }

    /// Start learning afresh (the area moved: what it learned is of another place).
    pub(super) fn unlearn(&self, id: &str) {
        self.taught.locked().insert(id.to_string(), Taught { read: true, edited: Some(Instant::now()), ..Default::default() });
        let _ = std::fs::remove_file(self.model_file(id));
    }

    pub(super) fn touched(&self, id: &str) {
        self.taught.locked().entry(id.to_string()).or_default().edited = Some(Instant::now());
    }

    pub fn learning(&self, s: &State) -> Learning {
        let m = self.model(&s.id);
        let t = self.taught.locked();
        let t = t.get(&s.id);
        let error = t.and_then(|t| t.failed.as_ref()).map(|f| f.1.clone()).unwrap_or_default();
        let soon = t.is_some_and(|t| t.now || t.edited.is_some()) && s.ready();
        Learning {
            now: soon || (m.is_none() && s.ready() && error.is_empty()),
            pictures: m.as_ref().map_or(0, |m| m.pictures),
            at: m.as_ref().map(|m| m.at),
            right: m.as_ref().and_then(|m| m.right),
            sharp: m.is_some_and(|m| m.sharp()),
            error,
        }
    }

    fn lessons(&self, s: &State) -> Vec<Lesson> {
        let dir = self.dir.join(&s.id);
        s.labels.iter().flat_map(|l| l.examples.iter().map(|e| Lesson { file: dir.join(&e.thumb), name: l.name.clone(), auto: e.auto })).collect()
    }

    /// Whether any of them sees with the sharp picture model.
    pub fn any_sharp(&self) -> bool {
        self.taught.locked().values().any(|t| t.model.as_ref().is_some_and(|m| m.sharp()))
    }

    /// The states whose examples changed since they were learned from, and that can wait no longer.
    fn due(&self, sharp: Option<&str>) -> Vec<(State, Vec<Lesson>, u64)> {
        let mut due = Vec::new();
        for s in self.all().into_iter().filter(State::ready) {
            let l = self.lessons(&s);
            let (key, mine) = (crate::teach::lesson(l.iter(), sharp), crate::teach::lesson(l.iter().filter(|l| !l.auto), sharp));
            let m = self.model(&s.id);
            let mut t = self.taught.locked();
            let t = t.entry(s.id.clone()).or_default();
            if m.as_ref().is_some_and(|m| m.lesson == key) || t.failed.as_ref().is_some_and(|f| f.0 == key) {
                t.edited = None;
                continue;
            }
            let only_own = m.is_some_and(|m| m.mine == mine && (Local::now() - m.at).num_hours() < AUTO_EVERY_HOURS);
            if !only_own && t.edited.is_none_or(|e| e.elapsed() >= SETTLED) {
                due.push((s, l, key));
            }
        }
        due
    }

    /// A state's model was made (or not): used from now on, unless it does worse only for what GAZE added itself.
    fn learned(&self, s: &State, key: u64, made: Result<Model>) {
        let before = self.model(&s.id);
        let mut worse = Vec::new();
        {
            let mut t = self.taught.locked();
            let t = t.entry(s.id.clone()).or_default();
            (t.now, t.edited) = (false, None);
            match made {
                Ok(m) if before.as_ref().is_some_and(|b| m.worse_than(b)) => {
                    let had = before.map(|b| b.auto.clone()).unwrap_or_default();
                    worse = m.auto.into_iter().filter(|a| !had.contains(a)).collect();
                    t.failed = Some((key, String::new()));
                }
                Ok(m) => {
                    let right = m.right.map(|r| format!(", right about {:.0} of 100 it hadn't seen", r * 100.0)).unwrap_or_default();
                    tracing::info!("\"{}\": learned from {} pictures{right}{}", s.name, m.pictures, if m.sharp() { " (sharp picture model)" } else { "" });
                    if let Err(e) = m.save(&self.model_file(&s.id)) {
                        tracing::warn!("\"{}\": what it learned isn't saved: {e:#}", s.name);
                    }
                    (t.model, t.failed, t.read) = (Some(Arc::new(m)), None, true);
                }
                Err(e) => {
                    tracing::warn!("\"{}\": couldn't learn: {e:#}", s.name);
                    t.failed = Some((key, format!("{e:#}")));
                }
            }
        }
        if !worse.is_empty() {
            tracing::info!("\"{}\": {} picture(s) GAZE sorted by itself didn't help: removed", s.name, worse.len());
            for f in worse {
                let _ = self.take_example(&s.id, &f, false);
            }
        }
        self.bump();
    }

    /// Add an example GAZE is certain of without being told; the oldest of those makes room.
    pub fn add_auto(&self, id: &str, label: &str, jpeg: &[u8]) -> Result<()> {
        let s = self.get(id).context(UNKNOWN)?;
        let l = s.labels.iter().find(|l| l.name == label).context("no such name")?;
        let old: Vec<&Example> = l.examples.iter().filter(|e| e.auto).collect();
        if let Some(e) = old.first().filter(|_| old.len() >= AUTO) {
            self.take_example(id, &e.thumb, false)?;
        }
        self.add_example(id, label, jpeg, None, true)?;
        self.taught.locked().entry(id.to_string()).or_default().edited = None;
        Ok(())
    }

    // ---------- pictures waiting to be sorted ----------

    fn recent_file(&self, id: &str) -> PathBuf {
        self.dir.join(id).join("recent.json")
    }

    /// The pictures waiting to be sorted, newest first.
    pub fn recent(&self, id: &str) -> Vec<Recent> {
        let mut v: Vec<Recent> = std::fs::read(self.recent_file(id)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        v.sort_by_key(|r| std::cmp::Reverse(r.at));
        v
    }

    fn put_recent(&self, id: &str, keep: &[Recent], gone: &[Recent]) -> Result<()> {
        crate::sync::write_atomic(&self.recent_file(id), &serde_json::to_vec(keep)?)?;
        for f in gone.iter().flat_map(|r| [&r.file, &r.full]).filter(|f| own_file(f)) {
            let _ = std::fs::remove_file(self.dir.join(id).join(f));
        }
        Ok(())
    }

    /// Keep a picture to be sorted (`r.file` and `r.full` are made here); the oldest makes room.
    pub fn add_recent(&self, id: &str, mut r: Recent, jpeg: &[u8], whole: Option<&[u8]>) -> Result<()> {
        if self.get(id).is_none() {
            bail!(UNKNOWN);
        }
        let _one = self.recent_lock.locked();
        let (d, mut all) = (self.dir.join(id), self.recent(id));
        std::fs::create_dir_all(&d)?;
        let mut t = r.at.timestamp_millis();
        while all.iter().any(|x| x.file == format!("r-{t}.jpg")) {
            t += 1;
        }
        r.file = format!("r-{t}.jpg");
        std::fs::write(d.join(&r.file), jpeg)?;
        if let Some(w) = whole {
            r.full = format!("r-{t}.full.jpg");
            std::fs::write(d.join(&r.full), w)?;
        }
        all.push(r);
        all.sort_by_key(|r| std::cmp::Reverse(r.at));
        let gone = all.split_off(all.len().min(RECENT));
        self.put_recent(id, &all, &gone)
    }

    /// Drop the waiting pictures `keep` says no to.
    pub fn retain_recent(&self, id: &str, keep: impl Fn(&Recent) -> bool) -> Result<usize> {
        let _one = self.recent_lock.locked();
        let (keep, gone): (Vec<_>, Vec<_>) = self.recent(id).into_iter().partition(keep);
        if !gone.is_empty() {
            self.put_recent(id, &keep, &gone)?;
        }
        Ok(gone.len())
    }

    /// Say what pictures show: waiting ones (or examples sorted wrongly) become examples of `label`; None: they are
    /// of no use, and go.
    pub fn sort(&self, id: &str, files: &[String], label: Option<&str>) -> Result<usize> {
        let s = self.get(id).context(UNKNOWN)?;
        let (dir, waiting, mut done) = (self.dir.join(id), self.recent(id), Vec::new());
        let mut result = Ok(());
        for f in files {
            let from = waiting.iter().find(|r| r.file == *f).map(|r| (r.file.clone(), r.full.clone()));
            let old = s.labels.iter().flat_map(|l| l.examples.iter().map(move |e| (l, e))).find(|(_, e)| e.thumb == *f);
            let Some((file, full)) = from.or_else(|| old.map(|(_, e)| (e.thumb.clone(), e.full.clone()))) else { continue };
            if let Some(l) = label {
                if old.is_some_and(|(was, e)| was.name == l && !e.auto) {
                    continue;
                }
                let add = || -> Result<()> {
                    let whole = if full.is_empty() { None } else { std::fs::read(dir.join(&full)).ok() };
                    self.add_example(id, l, &std::fs::read(dir.join(&file))?, whole.as_deref(), false)
                };
                if let Err(e) = add() {
                    result = Err(e);
                    break;
                }
            }
            if old.is_some() {
                self.take_example(id, &file, false)?;
            }
            done.push(file);
        }
        self.retain_recent(id, |r| !done.contains(&r.file))?;
        result.map(|()| done.len())
    }

    /// The path of a waiting picture (only a file the list names).
    pub fn recent_path(&self, id: &str, file: &str) -> Option<PathBuf> {
        self.recent(id).iter().any(|r| r.file == file && own_file(file)).then(|| self.dir.join(id).join(file))
    }
}

/// Looks already kept since GAZE started, so that no picture is kept twice.
#[derive(Default)]
pub struct Kept(HashMap<String, Vec<Vec<f32>>>);

impl Kept {
    /// Whether a look of `id` is like none kept so far; it is noted as kept then.
    pub fn is_new(&mut self, id: &str, look: &[f32]) -> bool {
        let v = self.0.entry(id.to_string()).or_default();
        if v.iter().any(|k| crate::teach::alike(k, look) >= SAME) {
            return false;
        }
        if v.len() >= RECENT {
            v.remove(0);
        }
        v.push(look.to_vec());
        true
    }
}

/// Learns whatever is due, one after the other, on a computer with time to spare. Runs for as long as GAZE does.
pub async fn learn(mgr: Arc<crate::manager::Manager>) {
    tokio::time::sleep(Duration::from_secs(20)).await;
    let models = mgr.data_dir.join("models");
    loop {
        tokio::time::sleep(Duration::from_secs(4)).await;
        let sharp = Some(crate::clip::id_of(&mgr.config().ai.states_model)).filter(|id| crate::clip::ready(&models, id));
        let mut learned = false;
        for store in [&mgr.states, &mgr.things] {
            for (s, lessons, key) in store.due(sharp.as_deref()) {
                crate::load::wait_for_cpu(80, Duration::from_secs(60)).await;
                let eyes = match Eyes::open(&models, sharp.as_deref()).await {
                    Ok(e) => e,
                    Err(e) => {
                        store.learned(&s, key, Err(e));
                        continue;
                    }
                };
                store.taught.locked().entry(s.id.clone()).or_default().now = true;
                store.bump();
                let made = tokio::task::spawn_blocking(move || crate::teach::learn(&eyes, &lessons)).await.map_err(Into::into).and_then(|r| r);
                store.learned(&s, key, made);
                learned = true;
            }
        }
        learned |= crate::spot::learn(&mgr, sharp.as_deref()).await;
        // (The sharp picture model takes about 400 MB of memory: let go when nothing sees with it.)
        let cfg = mgr.config();
        if learned && !cfg.ai.search && !mgr.states.any_sharp() && !mgr.things.any_sharp() && !cfg.cameras.iter().any(|c| c.detect.packages) {
            crate::clip::keep_only(&[]).await;
        }
    }
}

/// Moments to look at in the recordings: spread over the hours of the day first, then over the days.
fn moments(spans: &[(DateTime<Local>, DateTime<Local>)], now: DateTime<Local>, n: usize) -> Vec<DateTime<Local>> {
    let mut hours: Vec<Vec<DateTime<Local>>> = vec![Vec::new(); 24];
    // Every 7 minutes of the last two weeks that were recorded.
    let mut t = now - crate::clock::Duration::days(14);
    let mut spans: Vec<_> = spans.to_vec();
    spans.sort();
    let mut i = 0;
    while t < now && i < spans.len() {
        if spans[i].1 <= t {
            i += 1;
        } else {
            if spans[i].0 <= t {
                hours[t.hour() as usize].push(t);
            }
            t = t + crate::clock::Duration::minutes(7);
        }
    }
    let there = hours.iter().filter(|h| !h.is_empty()).count().max(1);
    let each = n.div_ceil(there);
    let mut out: Vec<_> = hours.iter().flat_map(|h| (0..each.min(h.len())).map(move |k| h[(2 * k + 1) * h.len() / (2 * each.min(h.len()))])).collect();
    out.sort();
    out
}

/// A picture `collect` came across.
struct Found {
    r: Recent,
    jpeg: Vec<u8>,
    whole: Option<Vec<u8>>,
    look: Vec<f32>,
}

/// How many moments `collect` looks at, and how many of the pictures it keeps.
const LOOK_AT: usize = 96;
const KEEP: usize = 24;

/// Look through what is recorded for pictures to learn from, and keep the ones most unlike each other to be sorted:
/// a state's area at all hours of the day, a thing's pictures from the alerts. How many there are.
pub async fn collect(mgr: &Arc<crate::manager::Manager>, store: &StateStore, id: &str) -> Result<usize> {
    let s = store.get(id).context(UNKNOWN)?;
    let job = crate::jobs::start("files", format!("Looking for pictures to learn from — {}", s.name));
    job.can_cancel();
    let r = find(mgr, store, &s, &job).await;
    if let Err(e) = &r {
        job.fail(format!("{e:#}"));
    }
    r
}

async fn find(mgr: &Arc<crate::manager::Manager>, store: &StateStore, s: &State, job: &crate::jobs::Job) -> Result<usize> {
    let models = mgr.data_dir.join("models");
    let model = store.model(&s.id);
    let sharp = crate::clip::id_of(&mgr.config().ai.states_model);
    let eyes = Eyes::open(&models, model.as_ref().filter(|m| m.sharp()).map(|_| sharp.as_str())).await?;
    let model = model.filter(|m| eyes.fits(m));
    let mut found: Vec<Found> = Vec::new();
    // (From a picture of what is taught: what it shows, as numbers and as GAZE takes it now.)
    let make = |f: crate::imgutil::Frame, whole: Option<crate::imgutil::Frame>, r: Recent| {
        let (eyes, model) = (eyes.clone(), model.clone());
        tokio::task::spawn_blocking(move || -> Result<Found> {
            let f = f.fit(THUMB);
            let said = model.as_ref().and_then(|m| m.say(&eyes, &f).ok());
            let (name, score) = said.map(|s| (s.name, s.score)).unwrap_or_default();
            Ok(Found { look: eyes.look(LIGHT_EYE, &f)?, jpeg: f.jpeg(85)?, whole: whole.map(|w| w.fit(WHOLE).jpeg(80)).transpose()?, r: Recent { name, score, ..r } })
        })
    };
    let blank =
        |at, camera: &str, event: &str| Recent { file: String::new(), full: String::new(), at, camera: camera.into(), event: event.into(), name: String::new(), score: 0.0 };
    if s.object.is_empty() {
        let rt = mgr.camera(&s.camera).context("this camera was removed")?;
        let spans: Vec<_> = crate::library::timeline_recordings(&rt).iter().chain(&crate::library::recordings_all(&rt)).map(|r| (r.start, r.end)).collect();
        let at = moments(&spans, Local::now() - crate::clock::Duration::minutes(2), LOOK_AT);
        if at.is_empty() {
            bail!("nothing is recorded on this camera yet: pictures are collected from now on");
        }
        job.total(at.len() as u64);
        let small = !wants_hd(s, 640, 360);
        for t in at {
            if job.stop_point().await || store.get(&s.id).is_none() {
                return Ok(0);
            }
            crate::load::wait_for_cpu(85, Duration::from_secs(20)).await;
            job.step(t.format("%a %H:%M").to_string());
            if let Ok(f) = picture_from(mgr, &rt, t, small).await {
                found.push(make(piece(s, &f), Some(f), blank(t, &s.camera, "")).await??);
            }
            job.done_one();
        }
    } else {
        let mut seen = crate::things::from_alerts(mgr, s);
        let every = seen.len().div_ceil(LOOK_AT * 2).max(1);
        seen = seen.into_iter().step_by(every).collect();
        if seen.is_empty() {
            bail!("no alert shows one yet: pictures are collected from now on");
        }
        job.total(seen.len() as u64);
        for a in seen {
            if job.stop_point().await || store.get(&s.id).is_none() {
                return Ok(0);
            }
            let got = tokio::task::spawn_blocking(move || Some((crate::things::cut(&crate::imgutil::decode_jpeg(&std::fs::read(&a.picture).ok()?).ok()?, a.at)?, a))).await?;
            if let Some((f, a)) = got {
                found.push(make(f, None, blank(a.when, &a.camera, &a.event)).await??);
            }
            job.done_one();
        }
    }
    // (Not again what was kept or sorted before: known by its moment.)
    let have: std::collections::HashSet<i64> = store.recent(&s.id).iter().map(|r| r.at.timestamp()).collect();
    found.retain(|f| !have.contains(&f.r.at.timestamp()));
    let looks: Vec<Vec<f32>> = found.iter().map(|f| f.look.clone()).collect();
    let mut kept: Vec<usize> = Vec::new();
    for i in crate::teach::most_different(&looks, KEEP) {
        if kept.iter().all(|k| crate::teach::alike(&looks[*k], &looks[i]) < 0.995) {
            kept.push(i);
        }
    }
    for i in &kept {
        let f = &found[*i];
        store.add_recent(&s.id, f.r.clone(), &f.jpeg, f.whole.as_deref())?;
    }
    store.bump();
    tracing::info!("\"{}\": {} picture(s) found to learn from, of {} looked at", s.name, kept.len(), found.len());
    Ok(kept.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(name: &str) -> (PathBuf, StateStore, String) {
        let d = std::env::temp_dir().join(format!("gaze-learn-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let s = StateStore::open(&d, "states");
        let id = s.create("cam", "Door", None, 10, false, &["open".into(), "shut".into()]).unwrap();
        (d, s, id)
    }

    fn waiting(at: DateTime<Local>) -> Recent {
        Recent { file: String::new(), full: String::new(), at, camera: "cam".into(), event: String::new(), name: "open".into(), score: 0.6 }
    }

    #[test]
    fn waiting_pictures_become_examples_when_sorted() {
        let (d, s, id) = store("sort");
        let now = Local::now();
        for i in 0..4 {
            s.add_recent(&id, waiting(now - crate::clock::Duration::minutes(i)), b"jpg", Some(b"whole")).unwrap();
        }
        // (Two of the same moment are two pictures.)
        s.add_recent(&id, waiting(now), b"jpg2", None).unwrap();
        let r = s.recent(&id);
        assert_eq!(r.len(), 5);
        assert!(r.windows(2).all(|w| w[0].at >= w[1].at) && s.recent_path(&id, &r[0].file).unwrap().exists());
        assert!(s.recent_path(&id, "../states.json").is_none());
        let files = |r: &[Recent]| r.iter().map(|r| r.file.clone()).collect::<Vec<_>>();
        assert_eq!(s.sort(&id, &files(&r[1..3]), Some("open")).unwrap(), 2);
        assert_eq!(s.sort(&id, &files(&r[3..4]), None).unwrap(), 1);
        assert_eq!(s.recent(&id).len(), 2);
        let st = s.get(&id).unwrap();
        assert_eq!((st.labels[0].examples.len(), st.labels[1].examples.len()), (2, 0));
        let e = &st.labels[0].examples[1];
        assert!(!e.auto && std::fs::read(s.example_path(&id, &e.thumb).unwrap()).unwrap() == b"jpg");
        assert!(s.dir.join(&id).join(&e.full).exists(), "with its whole picture");
        // One sorted wrongly is moved.
        assert_eq!(s.sort(&id, std::slice::from_ref(&e.thumb), Some("shut")).unwrap(), 1);
        let st = s.get(&id).unwrap();
        assert_eq!((st.labels[0].examples.len(), st.labels[1].examples.len()), (1, 1));
        assert!(st.ready());
        // It goes with the footage.
        assert_eq!(s.retain_recent(&id, |_| false).unwrap(), 2);
        assert!(!s.dir.join(&id).join(&r[0].file).exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn only_so_many_pictures_wait_and_only_so_many_are_its_own() {
        let (d, s, id) = store("cap");
        let now = Local::now();
        for i in 0..RECENT as i64 + 3 {
            s.add_recent(&id, waiting(now - crate::clock::Duration::seconds(i)), b"x", None).unwrap();
        }
        assert_eq!(s.recent(&id).len(), RECENT);
        let on_disk = std::fs::read_dir(s.dir.join(&id)).unwrap().flatten().filter(|f| f.file_name().to_string_lossy().starts_with("r-")).count();
        assert_eq!(on_disk, RECENT, "the oldest went with their files");
        s.add_example(&id, "open", b"mine", None, false).unwrap();
        for _ in 0..AUTO + 5 {
            s.add_auto(&id, "open", b"auto").unwrap();
        }
        let st = s.get(&id).unwrap();
        assert_eq!(st.labels[0].examples.len(), AUTO + 1);
        assert!(!st.labels[0].examples[0].auto, "the person's own are never pushed out");
        assert!(s.add_auto(&id, "ajar", b"auto").is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn moments_cover_the_day_and_the_days() {
        let now = Local::now();
        let days = |n: i64| now - crate::clock::Duration::days(n);
        let m = moments(&[(days(5), now)], now, 96);
        assert!((90..=120).contains(&m.len()), "{}", m.len());
        let hours: std::collections::HashSet<u32> = m.iter().map(|t| t.hour()).collect();
        assert_eq!(hours.len(), 24);
        assert!(m.iter().any(|t| *t < days(3)) && m.iter().any(|t| *t > days(2)));
        // An hour only: what there is, each once.
        let m = moments(&[(now - crate::clock::Duration::minutes(70), now)], now, 96);
        assert!((8..=11).contains(&m.len()), "{}", m.len());
        assert!(moments(&[], now, 96).is_empty());
    }

    #[test]
    fn the_same_picture_is_kept_once() {
        let mut k = Kept::default();
        assert!(k.is_new("a", &[1.0, 0.0]) && !k.is_new("a", &[1.0, 0.0]) && k.is_new("a", &[0.0, 1.0]) && k.is_new("b", &[1.0, 0.0]));
    }

    /// Examples added: it learns, answers, and learns again only when they change.
    #[test]
    fn it_learns_when_the_examples_have_changed() {
        let (d, s, id) = store("due");
        let pic = |dark: bool, i: u8| {
            let px = (0..64 * 48).flat_map(|p| if dark && (16..48).contains(&(p % 64)) { [20 + i; 3] } else { [150 + i; 3] }).collect();
            crate::imgutil::Frame { width: 64, height: 48, rgb: Arc::new(px) }
        };
        for i in 0..4 {
            s.add_example(&id, "open", &pic(true, i * 9).jpeg(90).unwrap(), None, false).unwrap();
            s.add_example(&id, "shut", &pic(false, i * 9).jpeg(90).unwrap(), None, false).unwrap();
        }
        assert!(s.due(None).is_empty(), "the person is still sorting");
        s.taught.locked().get_mut(&id).unwrap().edited = None;
        let (st, lessons, key) = s.due(None).pop().unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let eyes = rt.block_on(Eyes::open(&d, None)).unwrap();
        s.learned(&st, key, crate::teach::learn(&eyes, &lessons));
        let l = s.learning(&st);
        assert!(!l.now && l.pictures == 8 && l.right.unwrap() > 0.9 && !l.sharp && l.error.is_empty(), "{l:?}");
        assert_eq!(s.model(&id).unwrap().say(&eyes, &pic(true, 14)).unwrap().name, "open");
        assert!(s.due(None).is_empty());
        // Its own pictures alone wait for some hours; the person's don't.
        s.add_auto(&id, "open", &pic(true, 60).jpeg(90).unwrap()).unwrap();
        assert!(s.due(None).is_empty());
        s.add_example(&id, "shut", &pic(false, 50).jpeg(90).unwrap(), None, false).unwrap();
        s.taught.locked().get_mut(&id).unwrap().edited = None;
        assert_eq!(s.due(None).len(), 1);
        // Read again after a restart.
        assert!(StateStore::open(&d, "states").model(&id).is_some());
        // Another area: what it learned is forgotten.
        s.unlearn(&id);
        assert!(s.model(&id).is_none() && StateStore::open(&d, "states").model(&id).is_none());
        let _ = std::fs::remove_dir_all(&d);
    }
}
