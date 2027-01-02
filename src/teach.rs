//! Training on your own pictures, on this computer: what learned states
//! (`states.rs`), your own kinds of things (`things.rs`) and the parcel spot
//! (`spot.rs`) learn with.
//!
//! A picture model that has seen over a million pictures turns a picture into
//! numbers; it is never changed. What is trained is a small network on top of
//! it, from the pictures you sorted: 128 neurons, then one output for each
//! name, with dropout (`train`: seconds on the processor). Two picture models
//! can do the seeing (`Eyes`):
//!
//! * the **light** one, MobileNetV2, part of the program (`mobilenet.onnx`,
//!   made by `tools/teach/mobilenet_onnx.py`): a few milliseconds a look, and
//!   ready at once;
//! * the **sharp** one, the picture model of Settings → AI & models
//!   (`clip.rs`), once it is downloaded: slower, and much better at telling
//!   apart things that look alike.
//!
//! `learn` trains on both, tests each on pictures it was not trained with
//! (also darkened and in black and white, as at night), and keeps the one
//! that does better; the light one when there is nothing between them.
//!
//! Each picture is also learnt from darker, brighter and mirrored, and in
//! black and white: a few daytime examples then go a long way at night.

use crate::imgutil::Frame;
use crate::sync::MutexExt;
use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

/// An answer less sure than this doesn't count.
pub const SURE: f32 = 0.8;

// ---------- seeing ----------

/// Google's MobileNetV2 (width 0.35, learnt on ImageNet), without its last layer.
const LIGHT: &[u8] = include_bytes!("teach/mobilenet.onnx");
const SIDE: u32 = 224;

fn load_light(models: &Path) -> Result<Arc<crate::infer::Net>> {
    static NET: Mutex<Option<Arc<crate::infer::Net>>> = Mutex::new(None);
    let mut net = NET.locked();
    if let Some(n) = net.as_ref()
        && !n.misplaced()
    {
        return Ok(n.clone());
    }
    let path = models.join("teach-mobilenet.onnx");
    if std::fs::read(&path).ok().as_deref() != Some(LIGHT) {
        std::fs::create_dir_all(models)?;
        crate::sync::write_atomic(&path, LIGHT)?;
    }
    let n = Arc::new(crate::infer::load(&path, "teaching (light picture model)", || {
        use tract_onnx::prelude::*;
        let m = onnx().model_for_path(&path).map_err(|e| anyhow!("{e}"))?;
        let m = m.with_input_fact(0, f32::fact([1, 3, SIDE as usize, SIDE as usize]).into()).map_err(|e| anyhow!("{e}"))?;
        m.into_optimized().map_err(|e| anyhow!("{e}"))?.into_runnable().map_err(|e| anyhow!("{e}"))
    })?);
    *net = Some(n.clone());
    Ok(n)
}

/// The picture models there are now.
#[derive(Clone)]
pub struct Eyes {
    light: Arc<crate::infer::Net>,
    sharp: Option<(String, Arc<crate::clip::Clip>)>,
}

/// `Model::eye` of the light picture model (the sharp one's is its `clip::id_of`).
pub const LIGHT_EYE: &str = "light";

impl Eyes {
    /// The light one, and `sharp` (a `clip::id_of` name) when it is on this computer: nothing is downloaded.
    pub async fn open(models: &Path, sharp: Option<&str>) -> Result<Eyes> {
        crate::infer::settled().await;
        let dir = models.to_path_buf();
        let light = tokio::task::spawn_blocking(move || load_light(&dir)).await??;
        let sharp = match sharp.filter(|s| crate::clip::ready(models, s)) {
            Some(s) => match crate::clip::model(models, s).await {
                Ok(c) => Some((s.to_string(), c)),
                Err(e) => {
                    tracing::warn!("teaching: the sharp picture model can't be used: {e:#}");
                    None
                }
            },
            None => None,
        };
        Ok(Eyes { light, sharp })
    }

    fn names(&self) -> Vec<&str> {
        [Some(LIGHT_EYE), self.sharp.as_ref().map(|s| s.0.as_str())].into_iter().flatten().collect()
    }

    /// Whether `m` can be used with the picture models there are.
    pub fn fits(&self, m: &Model) -> bool {
        self.names().contains(&m.eye.as_str())
    }

    /// A picture as numbers (length 1).
    pub fn look(&self, eye: &str, f: &Frame) -> Result<Vec<f32>> {
        if eye != LIGHT_EYE {
            let (_, c) = self.sharp.as_ref().filter(|s| s.0 == eye).context("the picture model it was taught with isn't here")?;
            return c.region(f);
        }
        let f = f.resize(SIDE, SIDE);
        let n = (SIDE * SIDE) as usize;
        let mut data = vec![0f32; 3 * n];
        for (i, p) in f.rgb.as_chunks::<3>().0.iter().enumerate() {
            for c in 0..3 {
                data[c * n + i] = p[c] as f32 / 127.5 - 1.0;
            }
        }
        let out = self.light.run(crate::infer::Input::f32(&[1, 3, SIDE as usize, SIDE as usize], data))?;
        Ok(unit(out.into_iter().next().context("no output")?))
    }
}

fn unit(mut v: Vec<f32>) -> Vec<f32> {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-6);
    v.iter_mut().for_each(|x| *x /= n);
    v
}

/// How alike two pictures are, from their numbers (1 = the same).
pub fn alike(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() { 0.0 } else { a.iter().zip(b).map(|(x, y)| x * y).sum() }
}

/// A picture as it is learnt from: itself, darker, brighter and mirrored, and in black and white like a night camera's.
fn variants(f: &Frame) -> [Frame; 4] {
    let f = f.resize(SIDE, SIDE);
    let light = |k: f32| Frame { rgb: Arc::new(f.rgb.iter().map(|v| (*v as f32 * k).min(255.0) as u8).collect()), ..f };
    let mut bright = light(1.35).rgb.as_ref().clone();
    for row in bright.chunks_mut(SIDE as usize * 3) {
        row.as_chunks_mut::<3>().0.reverse();
    }
    // (Some noise, always the same: a night picture is never clean.)
    let mut seed = 7u32;
    let grey = f.rgb.as_chunks::<3>().0.iter().flat_map(|p| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let noise = ((seed >> 24) as f32 - 127.5) / 127.5 * 8.0;
        [((0.299 * p[0] as f32 + 0.587 * p[1] as f32 + 0.114 * p[2] as f32) * 0.5 + 12.0 + noise).clamp(0.0, 255.0) as u8; 3]
    });
    let grey = Frame { rgb: Arc::new(grey.collect()), ..f };
    [f.clone(), light(0.6), Frame { rgb: Arc::new(bright), ..f }, grey]
}

// ---------- the small network ----------

const HIDDEN: usize = 128;
const BATCH: usize = 16;
const EPOCHS: usize = 25;
/// At least this many steps: a handful of pictures needs more rounds.
const STEPS: usize = 200;
/// How long the numbers of a picture are made for training (after centring).
const SCALE: f32 = 15.0;
/// Names in one thing taught, at most.
pub const MAX_NAMES: usize = 12;

/// Always the same sequence: the same pictures give the same model.
struct Dice(u64);
impl Dice {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f32 / (1u64 << 24) as f32
    }
    fn shuffle<T>(&mut self, v: &mut [T]) {
        for i in (1..v.len()).rev() {
            v.swap(i, ((self.next() * (i + 1) as f32) as usize).min(i));
        }
    }
}

/// What training made: kept as `model.json` beside the pictures.
#[derive(Clone, Serialize, Deserialize)]
pub struct Model {
    /// The picture model it was trained on.
    eye: String,
    pub names: Vec<String>,
    /// Of 100 pictures it had not seen, how many it got right (None: too few pictures to test).
    pub right: Option<f32>,
    pub pictures: usize,
    pub at: crate::clock::DateTime<crate::clock::Local>,
    /// What it was trained from (`lesson`), and that without what GAZE sorted by itself.
    pub lesson: u64,
    pub mine: u64,
    /// The pictures GAZE sorted by itself that it was trained from (file names).
    #[serde(default)]
    pub auto: Vec<String>,
    #[serde(with = "packed")]
    mean: Vec<f32>,
    scale: f32,
    #[serde(with = "packed")]
    w1: Vec<f32>,
    #[serde(with = "packed")]
    b1: Vec<f32>,
    #[serde(with = "packed")]
    w2: Vec<f32>,
    #[serde(with = "packed")]
    b2: Vec<f32>,
}

mod packed {
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(v: &[f32], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&crate::states::pack(v))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<f32>, D::Error> {
        Ok(crate::states::unpack(&String::deserialize(d)?))
    }
}

fn softmax(v: &mut [f32]) {
    let top = v.iter().copied().fold(f32::MIN, f32::max);
    v.iter_mut().for_each(|x| *x = (*x - top).exp());
    let sum: f32 = v.iter().sum();
    v.iter_mut().for_each(|x| *x /= sum);
}

impl Model {
    /// Whether the numbers in it belong together (a file can be damaged or edited).
    fn whole(&self) -> bool {
        let (d, n) = (self.mean.len(), self.names.len());
        d > 0
            && (2..=MAX_NAMES).contains(&n)
            && self.w1.len() == d * HIDDEN
            && self.b1.len() == HIDDEN
            && self.w2.len() == HIDDEN * n
            && self.b2.len() == n
            && self.scale.is_finite()
            && [&self.mean, &self.w1, &self.b1, &self.w2, &self.b2].iter().all(|v| v.iter().all(|x| x.is_finite()))
    }

    pub fn load(file: &Path) -> Option<Model> {
        serde_json::from_slice::<Model>(&std::fs::read(file).ok()?).ok().filter(Model::whole)
    }

    pub fn save(&self, file: &Path) -> Result<()> {
        Ok(crate::sync::write_atomic(file, &serde_json::to_vec(self)?)?)
    }

    /// Whether it does worse than `before` on the same pictures the person sorted: then it isn't used.
    pub fn worse_than(&self, before: &Model) -> bool {
        self.mine == before.mine && matches!((self.right, before.right), (Some(now), Some(then)) if now + 0.02 < then)
    }

    /// Whether it sees with the sharp picture model.
    pub fn sharp(&self) -> bool {
        self.eye != LIGHT_EYE
    }

    /// How likely each name is (in `names` order, together 1). (`v`: of its own `eye`.)
    fn chances(&self, v: &[f32]) -> Vec<f32> {
        let x: Vec<f32> = v.iter().zip(&self.mean).map(|(a, m)| (a - m) * self.scale).collect();
        let h: Vec<f32> = (0..HIDDEN).map(|j| (dot(&self.w1[j * x.len()..(j + 1) * x.len()], &x) + self.b1[j]).max(0.0)).collect();
        let mut o: Vec<f32> = (0..self.names.len()).map(|c| dot(&self.w2[c * HIDDEN..(c + 1) * HIDDEN], &h) + self.b2[c]).collect();
        softmax(&mut o);
        o
    }

    /// How likely `name` is.
    pub fn chance(&self, eyes: &Eyes, f: &Frame, name: &str) -> Result<f32> {
        let c = self.chances(&eyes.look(&self.eye, f)?);
        self.names.iter().position(|n| n == name).map(|i| c[i]).context("no such name")
    }

    /// The likeliest name and how likely it is.
    pub fn say(&self, eyes: &Eyes, f: &Frame) -> Result<Said> {
        let v = eyes.look(&self.eye, f)?;
        let c = self.chances(&v);
        let best = (0..c.len()).max_by(|a, b| c[*a].total_cmp(&c[*b])).unwrap_or(0);
        Ok(Said { name: self.names[best].clone(), score: c[best], look: v })
    }
}

/// An answer about a picture.
#[derive(Clone, Debug)]
pub struct Said {
    pub name: String,
    pub score: f32,
    /// The picture as numbers (to compare pictures with, `alike`).
    pub look: Vec<f32>,
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    // (In eights, so the processor does eight at a time.)
    let (x, xr) = a.as_chunks::<8>();
    let (y, yr) = b.as_chunks::<8>();
    let mut s = [0f32; 8];
    for (p, q) in x.iter().zip(y) {
        for i in 0..8 {
            s[i] += p[i] * q[i];
        }
    }
    s.iter().sum::<f32>() + xr.iter().zip(yr).map(|(p, q)| p * q).sum::<f32>()
}

/// One layer's numbers with what Adam remembers of them.
struct Layer {
    v: Vec<f32>,
    g: Vec<f32>,
    m: Vec<f32>,
    s: Vec<f32>,
}

impl Layer {
    fn new(v: Vec<f32>) -> Layer {
        let n = v.len();
        Layer { v, g: vec![0.0; n], m: vec![0.0; n], s: vec![0.0; n] }
    }
    fn random(inputs: usize, outputs: usize, dice: &mut Dice) -> Layer {
        let limit = (6.0 / (inputs + outputs) as f32).sqrt();
        Layer::new((0..inputs * outputs).map(|_| (dice.next() * 2.0 - 1.0) * limit).collect())
    }
    /// One step of Adam, learning rate 0.001.
    fn step(&mut self, t: i32) {
        let (c1, c2) = (1.0 - 0.9f32.powi(t), 1.0 - 0.999f32.powi(t));
        for (((v, g), m), s) in self.v.iter_mut().zip(&mut self.g).zip(&mut self.m).zip(&mut self.s) {
            *m = 0.9 * *m + 0.1 * *g;
            *s = 0.999 * *s + 0.001 * *g * *g;
            *v -= 0.001 * (*m / c1) / ((*s / c2).sqrt() + 1e-7);
            *g = 0.0;
        }
    }
}

/// Train on pictures as numbers, each with the place of its name in `names`.
fn train(eye: &str, names: &[String], x: &[&[f32]], y: &[usize]) -> Model {
    let (d, n) = (x[0].len(), names.len());
    let mut mean = vec![0f32; d];
    for v in x {
        mean.iter_mut().zip(*v).for_each(|(m, a)| *m += a / x.len() as f32);
    }
    let spread = (x.iter().map(|v| v.iter().zip(&mean).map(|(a, m)| (a - m) * (a - m)).sum::<f32>()).sum::<f32>() / x.len() as f32).sqrt();
    // (Never blown up more than so far: pictures that are all but the same stay that.)
    let scale = SCALE / spread.max(0.05);
    let x: Vec<Vec<f32>> = x.iter().map(|v| v.iter().zip(&mean).map(|(a, m)| (a - m) * scale).collect()).collect();
    // Every name counts the same, however many pictures it has.
    let weight: Vec<f32> = (0..n).map(|c| y.len() as f32 / (n * y.iter().filter(|k| **k == c).count().max(1)) as f32).collect();
    let mut dice = Dice(0x9E37_79B9_7F4A_7C15);
    let (mut w1, mut b1) = (Layer::random(d, HIDDEN, &mut dice), Layer::new(vec![0.0; HIDDEN]));
    let (mut w2, mut b2) = (Layer::random(HIDDEN, n, &mut dice), Layer::new(vec![0.0; n]));
    let rounds = EPOCHS.max(STEPS.div_ceil(x.len().div_ceil(BATCH)));
    let mut order: Vec<usize> = (0..x.len()).collect();
    let mut t = 0;
    for _ in 0..rounds {
        dice.shuffle(&mut order);
        for batch in order.chunks(BATCH) {
            for &i in batch {
                let mut h = [0f32; HIDDEN];
                for (j, h) in h.iter_mut().enumerate() {
                    // (Dropout: 3 in 10 left out, so none is relied on.)
                    let kept = dice.next() > 0.3;
                    let a = dot(&w1.v[j * d..(j + 1) * d], &x[i]) + b1.v[j];
                    *h = if kept && a > 0.0 { a / 0.7 } else { 0.0 };
                }
                let mut o: Vec<f32> = (0..n).map(|c| dot(&w2.v[c * HIDDEN..(c + 1) * HIDDEN], &h) + b2.v[c]).collect();
                softmax(&mut o);
                let mut back = [0f32; HIDDEN];
                for (c, o) in o.iter().enumerate() {
                    let g = (o - (c == y[i]) as u8 as f32) * weight[y[i]] / batch.len() as f32;
                    b2.g[c] += g;
                    for j in 0..HIDDEN {
                        back[j] += g * w2.v[c * HIDDEN + j];
                        w2.g[c * HIDDEN + j] += g * h[j];
                    }
                }
                for j in (0..HIDDEN).filter(|j| h[*j] > 0.0) {
                    let g = back[j] / 0.7;
                    b1.g[j] += g;
                    w1.g[j * d..(j + 1) * d].iter_mut().zip(&x[i]).for_each(|(w, a)| *w += g * a);
                }
            }
            t += 1;
            for l in [&mut w1, &mut b1, &mut w2, &mut b2] {
                l.step(t);
            }
        }
    }
    Model {
        eye: eye.to_string(),
        names: names.to_vec(),
        right: None,
        pictures: 0,
        at: crate::clock::Local::now(),
        lesson: 0,
        mine: 0,
        auto: Vec::new(),
        mean,
        scale,
        w1: w1.v,
        b1: b1.v,
        w2: w2.v,
        b2: b2.v,
    }
}

// ---------- learning from sorted pictures ----------

/// A picture to learn from.
#[derive(Clone, Hash, PartialEq, Debug)]
pub struct Lesson {
    pub file: PathBuf,
    pub name: String,
    /// GAZE sorted it by itself (never used to judge how good a model is).
    pub auto: bool,
}

/// A number for a set of pictures and the sharp picture model there is: a model made from others is made again.
pub fn lesson<'a>(l: impl Iterator<Item = &'a Lesson>, sharp: Option<&str>) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    sharp.hash(&mut h);
    l.for_each(|x| x.hash(&mut h));
    h.finish()
}

/// The numbers of each picture's `variants`.
type Looks = Arc<Vec<Vec<f32>>>;
/// Made once for each picture and picture model (they take the most time).
static SEEN: LazyLock<Mutex<HashMap<(PathBuf, String), Looks>>> = LazyLock::new(Default::default);

fn looks(eyes: &Eyes, eye: &str, file: &Path) -> Result<Looks> {
    let key = (file.to_path_buf(), eye.to_string());
    if let Some(l) = SEEN.locked().get(&key) {
        return Ok(l.clone());
    }
    let f = crate::imgutil::decode_jpeg(&std::fs::read(file)?)?;
    let l = Arc::new(variants(&f).iter().map(|v| eyes.look(eye, v)).collect::<Result<Vec<_>>>()?);
    let mut seen = SEEN.locked();
    if seen.len() >= 600 {
        seen.clear();
    }
    seen.insert(key, l.clone());
    Ok(l)
}

/// How a model does on pictures it wasn't trained with.
#[derive(Clone, Copy, Debug, Default)]
struct Test {
    /// The share it got right (0..1).
    right: f32,
    /// How sure it was of the right name, on average.
    sure: f32,
}

/// Train without a quarter of the pictures and ask it about those, four
/// times over. None when a name has too few pictures you sorted yourself.
fn test(eye: &str, names: &[String], x: &[Looks], y: &[usize], auto: &[bool]) -> Option<Test> {
    const PARTS: usize = 4;
    let mut part = vec![usize::MAX; y.len()];
    for c in 0..names.len() {
        let mine: Vec<usize> = (0..y.len()).filter(|i| y[*i] == c && !auto[*i]).collect();
        if mine.len() < 3 {
            return None;
        }
        mine.iter().enumerate().for_each(|(k, i)| part[*i] = k % PARTS);
    }
    let (mut t, mut of) = (Test::default(), 0f32);
    for p in 0..PARTS {
        let (mut tx, mut ty) = (Vec::new(), Vec::new());
        for i in (0..y.len()).filter(|i| part[*i] != p) {
            tx.extend(x[i].iter().map(Vec::as_slice));
            ty.extend(vec![y[i]; x[i].len()]);
        }
        let m = train(eye, names, &tx, &ty);
        for i in (0..y.len()).filter(|i| part[*i] == p) {
            let w = 1.0 / y.iter().zip(auto).filter(|(c, a)| **c == y[i] && !**a).count() as f32;
            for v in x[i].iter() {
                let c = m.chances(v);
                let best = (0..c.len()).max_by(|a, b| c[*a].total_cmp(&c[*b])).unwrap_or(0);
                t.right += w * (best == y[i]) as u8 as f32;
                t.sure += w * c[y[i]];
                of += w;
            }
        }
    }
    Some(Test { right: t.right / of, sure: t.sure / of })
}

/// Learn from sorted pictures: a model of the picture model that tests
/// better. Takes seconds; call it where waiting is fine.
pub fn learn(eyes: &Eyes, lessons: &[Lesson]) -> Result<Model> {
    let mut names: Vec<String> = Vec::new();
    for l in lessons {
        if !names.contains(&l.name) {
            names.push(l.name.clone());
        }
    }
    if !(2..=MAX_NAMES).contains(&names.len()) {
        bail!("it needs pictures of at least two different things");
    }
    let mut best: Option<(Model, Option<Test>)> = None;
    for eye in eyes.names() {
        let (mut x, mut y, mut auto) = (Vec::new(), Vec::new(), Vec::new());
        for l in lessons {
            match looks(eyes, eye, &l.file) {
                Ok(v) => {
                    x.push(v);
                    y.push(names.iter().position(|n| *n == l.name).unwrap_or(0));
                    auto.push(l.auto);
                }
                Err(e) => tracing::debug!("teaching: {} left out: {e:#}", l.file.display()),
            }
        }
        if (0..names.len()).any(|c| !y.contains(&c)) {
            bail!("its pictures can't be read");
        }
        let t = test(eye, &names, &x, &y, &auto);
        let better = match (&best, &t) {
            (None, _) => true,
            // Too few pictures to test: the sharp one, which needs fewer.
            (Some((_, None)), _) | (_, None) => true,
            (Some((_, Some(a))), Some(b)) => b.right > a.right + 0.001 || (b.right > a.right - 0.001 && b.sure > a.sure + 0.02),
        };
        if better {
            let tx: Vec<&[f32]> = x.iter().flat_map(|l| l.iter().map(Vec::as_slice)).collect();
            let ty: Vec<usize> = x.iter().zip(&y).flat_map(|(l, c)| vec![*c; l.len()]).collect();
            let mut m = train(eye, &names, &tx, &ty);
            m.right = t.map(|t| t.right);
            m.pictures = x.len();
            let sharp = eyes.sharp.as_ref().map(|s| s.0.as_str());
            m.lesson = lesson(lessons.iter(), sharp);
            m.mine = lesson(lessons.iter().filter(|l| !l.auto), sharp);
            m.auto = lessons.iter().filter(|l| l.auto).filter_map(|l| Some(l.file.file_name()?.to_string_lossy().into_owned())).collect();
            best = Some((m, t));
        }
    }
    best.map(|b| b.0).context("no picture model")
}

/// The places of the `n` pictures most unlike each other.
pub fn most_different(v: &[Vec<f32>], n: usize) -> Vec<usize> {
    let mut picked = Vec::new();
    let mut nearest = vec![f32::MIN; v.len()];
    while picked.len() < n.min(v.len()) {
        let Some(next) = (0..v.len()).filter(|i| !picked.contains(i)).min_by(|a, b| nearest[*a].total_cmp(&nearest[*b])) else { break };
        picked.push(next);
        (0..v.len()).for_each(|i| nearest[i] = nearest[i].max(alike(&v[i], &v[next])));
    }
    picked
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(rgb: [u8; 3], stripe: bool) -> Frame {
        let px = (0..64 * 64).flat_map(|i| if stripe && (i / 64) % 16 < 8 { [255 - rgb[0], 255 - rgb[1], rgb[2]] } else { rgb }).collect();
        Frame { width: 64, height: 64, rgb: Arc::new(px) }
    }

    #[test]
    fn it_learns_what_it_is_shown() {
        // Three names in 24 numbers, one direction each, with noise.
        let mut dice = Dice(5);
        let mut make = |c: usize| unit((0..24).map(|i| dice.next() * 0.5 + if i % 3 == c { 0.5 } else { 0.0 }).collect());
        let (x, y): (Vec<_>, Vec<_>) = (0..30).map(|i| (make(i % 3), i % 3)).unzip();
        let names: Vec<String> = ["a", "b", "c"].map(String::from).to_vec();
        let m = train("light", &names, &x.iter().map(Vec::as_slice).collect::<Vec<_>>(), &y);
        let right = (0..60).filter(|i| {
            let c = m.chances(&make(i % 3));
            c[i % 3] > 0.5
        });
        assert!(right.count() >= 55);
        // Kept and read back: the same answers.
        let f = std::env::temp_dir().join(format!("gaze-teach-{}.json", std::process::id()));
        m.save(&f).unwrap();
        assert_eq!(Model::load(&f).unwrap().chances(&x[0]), m.chances(&x[0]));
        // Worse on the same pictures: not used instead of it.
        let with = |right, mine| Model { right, mine, ..m.clone() };
        assert!(with(Some(0.8), 1).worse_than(&with(Some(0.9), 1)));
        assert!(!with(Some(0.8), 2).worse_than(&with(Some(0.9), 1)) && !with(Some(0.9), 1).worse_than(&with(Some(0.91), 1)) && !with(None, 1).worse_than(&with(Some(0.9), 1)));
        // A damaged one isn't used.
        let mut bad = m.clone();
        bad.w1.pop();
        bad.save(&f).unwrap();
        assert!(Model::load(&f).is_none());
        let _ = std::fs::remove_file(&f);
    }

    #[test]
    fn a_model_that_guesses_is_seen_through() {
        let names: Vec<String> = ["a", "b"].map(String::from).to_vec();
        let mut dice = Dice(9);
        let mut noise = || Arc::new(vec![unit((0..16).map(|_| dice.next() - 0.5).collect())]);
        let x: Vec<Looks> = (0..24).map(|_| noise()).collect();
        let y: Vec<usize> = (0..24).map(|i| i % 2).collect();
        assert!(test("light", &names, &x, &y, &[false; 24]).unwrap().right < 0.8, "nothing to learn in noise");
        let mut auto = [false; 24];
        auto[..20].fill(true);
        assert!(test("light", &names, &x, &y, &auto).is_none(), "its own sorting is no proof");
    }

    #[test]
    fn different_pictures_are_picked_first() {
        let v = vec![vec![1.0, 0.0], vec![0.999, 0.04], vec![0.0, 1.0], vec![0.998, 0.06]];
        assert_eq!(most_different(&v, 2), [0, 2]);
        assert_eq!(most_different(&v, 9).len(), 4);
    }

    /// The whole way, with the picture model in the program: striped or plain.
    #[test]
    fn the_light_picture_model_learns_from_files() {
        let dir = std::env::temp_dir().join(format!("gaze-teach-dir-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let eyes = Eyes { light: load_light(&dir).unwrap(), sharp: None };
        let mut lessons = Vec::new();
        for (i, c) in [[200, 30, 30], [30, 160, 30], [60, 60, 200], [180, 180, 60]].into_iter().enumerate() {
            for stripe in [false, true] {
                let file = dir.join(format!("{i}-{stripe}.jpg"));
                std::fs::write(&file, frame(c, stripe).jpeg(90).unwrap()).unwrap();
                lessons.push(Lesson { file, name: if stripe { "striped" } else { "plain" }.into(), auto: false });
            }
        }
        let m = learn(&eyes, &lessons).unwrap();
        assert!(!m.sharp() && m.pictures == 8 && m.right.unwrap() > 0.8);
        for stripe in [false, true] {
            let s = m.say(&eyes, &frame([120, 90, 150], stripe)).unwrap();
            assert_eq!((s.name.as_str(), s.score > SURE), (if stripe { "striped" } else { "plain" }, true), "{s:?}");
        }
        assert!(learn(&eyes, &lessons[..1]).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
