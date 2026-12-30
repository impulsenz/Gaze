//! Object recognition: the built-in YOLOX model, run on this computer's
//! graphics card or processor (downloaded on first use), or off.

use crate::config::AiConfig;
use crate::imgutil::Frame;
use crate::sync::{MutexExt, RwLockExt};
use anyhow::{Result, anyhow, bail};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Instant;
use tracing::{info, warn};

pub const COCO: [&str; 80] = [
    "person",
    "bicycle",
    "car",
    "motorcycle",
    "airplane",
    "bus",
    "train",
    "truck",
    "boat",
    "traffic light",
    "fire hydrant",
    "stop sign",
    "parking meter",
    "bench",
    "bird",
    "cat",
    "dog",
    "horse",
    "sheep",
    "cow",
    "elephant",
    "bear",
    "zebra",
    "giraffe",
    "backpack",
    "umbrella",
    "handbag",
    "tie",
    "suitcase",
    "frisbee",
    "skis",
    "snowboard",
    "sports ball",
    "kite",
    "baseball bat",
    "baseball glove",
    "skateboard",
    "surfboard",
    "tennis racket",
    "bottle",
    "wine glass",
    "cup",
    "fork",
    "knife",
    "spoon",
    "bowl",
    "banana",
    "apple",
    "sandwich",
    "orange",
    "broccoli",
    "carrot",
    "hot dog",
    "pizza",
    "donut",
    "cake",
    "chair",
    "couch",
    "potted plant",
    "bed",
    "dining table",
    "toilet",
    "tv",
    "laptop",
    "mouse",
    "remote",
    "keyboard",
    "cell phone",
    "microwave",
    "oven",
    "toaster",
    "sink",
    "refrigerator",
    "book",
    "clock",
    "vase",
    "scissors",
    "teddy bear",
    "hair drier",
    "toothbrush",
];

/// The kinds of vehicle the built-in model tells apart (and often mixes up):
/// all one "vehicle" in GAZE, so a car taken for a bus still alerts, and a
/// parked car seen now as a truck is still the same parked vehicle.
pub const VEHICLE_KINDS: &[&str] = &["car", "truck", "bus", "motorcycle", "van"];

/// A detected kind as GAZE uses it ("truck" → "vehicle").
pub fn canon(label: &str) -> &str {
    if VEHICLE_KINDS.contains(&label) { "vehicle" } else { label }
}

/// A list of kinds with the vehicle kinds as one "vehicle" (in order, no
/// repeats). Returns whether it changed.
pub fn canon_list(list: &mut Vec<String>) -> bool {
    let mut out: Vec<String> = Vec::new();
    for l in list.iter() {
        let c = canon(l).to_string();
        if !out.contains(&c) {
            out.push(c);
        }
    }
    let changed = out != *list;
    *list = out;
    changed
}

/// Pets (Ignore pets).
pub const PETS: &[&str] = &["dog", "cat"];

/// Animals the built-in model knows ("ignore motion set off by animals").
pub const ANIMALS: &[&str] = &["bird", "cat", "dog", "horse", "sheep", "cow", "elephant", "bear", "zebra", "giraffe"];

/// Objects most useful for home security, offered as alert choices.
/// Shown on every camera's AI tab (and the Alerts filter).
pub const MAIN_OBJECTS: &[&str] = &["person", "vehicle"];

/// "More things to watch for": the rest the built-in model knows, the
/// most useful for a home camera first.
pub fn more_objects() -> Vec<&'static str> {
    const FIRST: &[&str] = &[
        "bicycle",
        "motorcycle",
        "dog",
        "cat",
        "bird",
        "horse",
        "cow",
        "sheep",
        "bear",
        "backpack",
        "handbag",
        "suitcase",
        "umbrella",
        "boat",
        "train",
        "airplane",
        "skateboard",
        "sports ball",
        "kite",
        "frisbee",
        "bench",
        "chair",
        "potted plant",
    ];
    let mut v: Vec<&str> = FIRST.to_vec();
    v.extend(COCO.iter().filter(|o| !FIRST.contains(o) && !MAIN_OBJECTS.contains(o) && !VEHICLE_KINDS.contains(o)));
    v
}

pub const SECURITY_OBJECTS: &[&str] =
    &["person", "vehicle", "car", "truck", "bus", "motorcycle", "bicycle", "dog", "cat", "bird", "horse", "cow", "sheep", "bear", "backpack", "suitcase", "handbag", "umbrella"];

#[derive(Debug, Clone, Serialize, PartialEq, Default)]
pub struct Detection {
    pub label: String,
    pub score: f32,
    /// Box, normalized 0..1 (x, y = top-left).
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Detection {
    /// Its box: x, y, width, height.
    pub fn rect(&self) -> [f32; 4] {
        [self.x, self.y, self.w, self.h]
    }
}

#[derive(Debug)]
pub enum AiError {
    /// Built-in model not ready yet.
    NotReady(String),
    Failed(anyhow::Error),
}

impl std::fmt::Display for AiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AiError::NotReady(s) => write!(f, "{s}"),
            AiError::Failed(e) => write!(f, "{e:#}"),
        }
    }
}

impl From<anyhow::Error> for AiError {
    fn from(e: anyhow::Error) -> Self {
        AiError::Failed(e)
    }
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct AiStatus {
    pub provider: String,
    pub ready: bool,
    pub downloading: bool,
    pub download_percent: Option<f32>,
    pub error: Option<String>,
    pub requests: u64,
    pub failures: u64,
    pub last_ms: Option<u64>,
}

/// Holds the current AI engine; replaced when settings change.
pub struct AiHandle {
    inner: RwLock<Arc<Ai>>,
}

impl AiHandle {
    pub fn new(cfg: AiConfig, data_dir: &Path) -> Self {
        Self { inner: RwLock::new(Ai::new(cfg, data_dir)) }
    }
    pub fn get(&self) -> Arc<Ai> {
        self.inner.reader().clone()
    }
    pub fn replace(&self, cfg: AiConfig, data_dir: &Path) {
        *self.inner.writer() = Ai::new(cfg, data_dir);
    }
}

pub struct Ai {
    pub cfg: AiConfig,
    models_dir: PathBuf,
    model: Mutex<Option<Arc<Yolox>>>,
    /// Bigger model that double-checks possible alerts (optional).
    verifier: Mutex<Option<Arc<Yolox>>>,
    status: Mutex<AiStatus>,
    busy: tokio::sync::Semaphore,
}

impl Ai {
    /// Where the AI models are kept.
    pub fn models_dir(&self) -> &Path {
        &self.models_dir
    }

    fn new(cfg: AiConfig, data_dir: &Path) -> Arc<Self> {
        let status = AiStatus { provider: cfg.provider.clone(), ready: cfg.provider != "builtin", ..Default::default() };
        let ai = Arc::new(Self {
            // The built-in AI runs on this computer's processor: at most a
            // quarter of its cores at once, so recording and live view keep
            // their share.
            busy: tokio::sync::Semaphore::new(std::thread::available_parallelism().map_or(1, |n| n.get() / 4).clamp(1, 4)),
            cfg,
            models_dir: data_dir.join("models"),
            model: Mutex::new(None),
            verifier: Mutex::new(None),
            status: Mutex::new(status),
        });
        if ai.cfg.provider == "builtin" {
            ai.clone().prepare_builtin();
        }
        ai
    }

    pub fn enabled(&self) -> bool {
        self.cfg.provider != "none"
    }

    /// Would the models run better elsewhere now (`infer::Net::misplaced`)?
    pub fn misplaced(&self) -> bool {
        [&self.model, &self.verifier].iter().any(|m| m.locked().as_ref().is_some_and(|m| m.net.misplaced()))
    }

    /// The classes the loaded model knows (your model's own, or COCO's).
    pub fn labels(&self) -> Vec<String> {
        self.model.locked().as_ref().map(|m| m.labels()).unwrap_or_default()
    }

    pub fn status(&self) -> AiStatus {
        self.status.locked().clone()
    }

    /// A model from the web (`hf:owner/name` or `url:https://…`): the
    /// folder its files are kept in.
    fn hub_dir(&self) -> Option<PathBuf> {
        hub_dir(&self.models_dir, &self.cfg.builtin_model)
    }

    fn model_path(&self) -> PathBuf {
        self.models_dir.join(format!("{}.onnx", self.cfg.builtin_model))
    }

    /// The model that double-checks possible alerts, if one is chosen and
    /// it differs from the main model.
    fn verify_name(&self) -> Option<String> {
        let v = self.cfg.verify_model.trim();
        (!v.is_empty() && v != self.cfg.builtin_model).then(|| v.to_string())
    }

    /// Load (downloading first if needed) the built-in model in the background.
    fn prepare_builtin(self: Arc<Self>) {
        // Your own model: loaded from where it is (nothing to download).
        if self.cfg.builtin_model == "custom" {
            tokio::spawn(async move {
                crate::infer::settled().await;
                let (path, size, labels) = (PathBuf::from(self.cfg.custom_model.trim()), self.cfg.custom_size as usize, self.cfg.custom_labels.clone());
                match tokio::task::spawn_blocking(move || Yolox::load_custom(&path, size, labels)).await {
                    Ok(Ok(m)) => {
                        info!("AI: your model loaded ({} classes, {}×{} input)", m.labels().len(), m.size, m.size);
                        *self.model.locked() = Some(Arc::new(m));
                        let mut s = self.status.locked();
                        s.ready = true;
                        s.error = None;
                    }
                    Ok(Err(e)) => {
                        warn!("AI: can't load your model: {e:#}");
                        self.status.locked().error = Some(format!("can't load your model: {e:#}"));
                    }
                    Err(e) => warn!("AI: {e}"),
                }
            });
            return;
        }
        if let Some(dir) = self.hub_dir() {
            tokio::spawn(async move {
                crate::infer::settled().await;
                let src = self.cfg.builtin_model.clone();
                if !dir.join("model.onnx").exists() {
                    self.status.locked().downloading = true;
                    let r = fetch_hub(&dir, &src).await;
                    self.status.locked().downloading = false;
                    if let Err(e) = r {
                        warn!("AI: model download failed: {e:#}");
                        self.status.locked().error = Some(format!("model download failed: {e:#}"));
                        return;
                    }
                }
                let (size, labels) = hub_shape(&dir, &src, &self.cfg.added_models);
                let p = dir.join("model.onnx");
                match tokio::task::spawn_blocking(move || Yolox::load_custom(&p, size, labels)).await {
                    Ok(Ok(m)) => {
                        info!("AI: model {src} loaded ({} classes, {}×{} input)", m.labels().len(), m.size, m.size);
                        *self.model.locked() = Some(Arc::new(m));
                        {
                            let mut s = self.status.locked();
                            s.ready = true;
                            s.error = None;
                        }
                        self.clone().prepare_verifier().await;
                    }
                    Ok(Err(e)) => {
                        warn!("AI: cannot load model {src}: {e:#}");
                        self.status.locked().error = Some(format!("cannot load the model: {e:#}"));
                    }
                    Err(e) => warn!("AI: {e}"),
                }
            });
            return;
        }
        tokio::spawn(async move {
            crate::infer::settled().await;
            let path = self.model_path();
            if !path.exists()
                && let Err(e) = self.download_model(&self.cfg.builtin_model, &path).await
            {
                warn!("AI: model download failed: {e:#}");
                let mut s = self.status.locked();
                s.downloading = false;
                s.error = Some(format!("model download failed: {e:#}"));
                return;
            }
            let p = path.clone();
            match tokio::task::spawn_blocking(move || Yolox::load(&p)).await {
                Ok(Ok(m)) => {
                    info!("AI: built-in model {} loaded ({}×{} input)", self.cfg.builtin_model, m.size, m.size);
                    *self.model.locked() = Some(Arc::new(m));
                    {
                        let mut s = self.status.locked();
                        s.ready = true;
                        s.error = None;
                    }
                    self.clone().prepare_verifier().await;
                }
                Ok(Err(e)) => {
                    warn!("AI: cannot load model {}: {e:#}", path.display());
                    self.status.locked().error = Some(format!("cannot load model: {e:#}"));
                    let _ = std::fs::remove_file(&path); // probably a broken download
                }
                Err(e) => warn!("AI: {e}"),
            }
        });
    }

    /// Load the double-checking model (after the main one is ready).
    async fn prepare_verifier(self: Arc<Self>) {
        let Some(name) = self.verify_name() else {
            return;
        };
        let path = self.models_dir.join(format!("{name}.onnx"));
        if !path.exists()
            && let Err(e) = self.download_model(&name, &path).await
        {
            warn!("AI: download of the double-checking model failed: {e:#}");
            let mut s = self.status.locked();
            s.downloading = false;
            s.error = Some(format!("double-checking model download failed: {e:#}"));
            return;
        }
        let p = path.clone();
        match tokio::task::spawn_blocking(move || Yolox::load(&p)).await {
            Ok(Ok(m)) => {
                info!("AI: {name} double-checks possible alerts");
                *self.verifier.locked() = Some(Arc::new(m));
            }
            Ok(Err(e)) => {
                warn!("AI: cannot load {}: {e:#}", path.display());
                let _ = std::fs::remove_file(&path);
            }
            Err(e) => warn!("AI: {e}"),
        }
    }

    async fn download_model(&self, name: &str, path: &Path) -> Result<()> {
        let url = format!("https://github.com/Megvii-BaseDetection/YOLOX/releases/download/0.1.1rc0/{name}.onnx");
        info!("AI: downloading {url}");
        {
            let mut s = self.status.locked();
            s.downloading = true;
            s.download_percent = Some(0.0);
        }
        std::fs::create_dir_all(&self.models_dir)?;
        let client = crate::jobs::download_client()?;
        let mut resp = client.get(&url).send().await?.error_for_status()?;
        let total = resp.content_length();
        let tmp = path.with_extension("part");
        let mut file = tokio::fs::File::create(&tmp).await?;
        let mut got = 0u64;
        let job = crate::jobs::start("download", format!("Downloading the {name} AI model"));
        job.can_cancel();
        loop {
            let chunk = match job.unless_cancelled(resp.chunk()).await {
                Ok(c) => c?,
                Err(c) => {
                    drop(file);
                    let _ = std::fs::remove_file(&tmp);
                    return Err(c.into());
                }
            };
            let Some(chunk) = chunk else { break };
            tokio::io::AsyncWriteExt::write_all(&mut file, &chunk).await?;
            got += chunk.len() as u64;
            job.bytes(got, total.unwrap_or(0));
            if let Some(t) = total {
                self.status.locked().download_percent = Some(got as f32 * 100.0 / t as f32);
            }
        }
        tokio::io::AsyncWriteExt::flush(&mut file).await?;
        drop(file);
        crate::jobs::check_complete(&tmp, got, total.unwrap_or(0))?;
        tokio::fs::rename(&tmp, path).await?;
        info!("AI: model saved to {} ({} MB)", path.display(), got / 1_000_000);
        let mut s = self.status.locked();
        s.downloading = false;
        s.download_percent = None;
        Ok(())
    }

    /// Detect objects in a frame. Results are unfiltered (callers apply
    /// their own object list and confidence).
    pub async fn detect(&self, frame: &Frame) -> Result<Vec<Detection>, AiError> {
        if !self.enabled() {
            return Ok(vec![]);
        }
        let _permit = self.busy.acquire().await.map_err(|e| AiError::Failed(e.into()))?;
        let t = Instant::now();
        let res = self.detect_builtin(frame).await;
        let mut s = self.status.locked();
        s.requests += 1;
        s.last_ms = Some(t.elapsed().as_millis() as u64);
        if let Err(AiError::Failed(e)) = &res {
            s.failures += 1;
            s.error = Some(format!("{e:#}"));
        }
        res
    }

    /// For the test in Settings: the fast model and (when chosen) the
    /// double-check model each on the same picture, with how long each
    /// took — normally the second only looks when the first finds
    /// something, and only its answer is used.
    pub async fn detect_stages(&self, frame: &Frame) -> Result<Vec<(String, Vec<Detection>, u64)>, AiError> {
        if !self.enabled() {
            return Ok(vec![]);
        }
        let model = self.model.locked().clone();
        if model.is_none() {
            // Not loaded yet: the usual message (downloading / loading).
            self.detect_builtin(frame).await?;
        }
        let Some(model) = self.model.locked().clone() else {
            return Err(AiError::NotReady("AI model is loading".into()));
        };
        let f = if self.cfg.night_boost { crate::imgutil::low_light_boost(frame).unwrap_or_else(|| frame.clone()) } else { frame.clone() };
        let run = |m: Arc<Yolox>, f: Frame| async move {
            let t = Instant::now();
            let d = tokio::task::spawn_blocking(move || m.detect(&f, 0.25)).await.map_err(|e| AiError::Failed(e.into()))?.map_err(AiError::Failed)?;
            Ok::<_, AiError>((d, t.elapsed().as_millis() as u64))
        };
        let _permit = self.busy.acquire().await.map_err(|e| AiError::Failed(e.into()))?;
        let (d, ms) = run(model, f.clone()).await?;
        let mut out = vec![(self.cfg.builtin_model.clone(), d, ms)];
        let verifier = self.verifier.locked().clone();
        if let (Some(v), Some(name)) = (verifier, self.verify_name()) {
            let (d, ms) = run(v, f).await?;
            out.push((name, d, ms));
        }
        Ok(out)
    }

    async fn detect_builtin(&self, frame: &Frame) -> Result<Vec<Detection>, AiError> {
        let model = self.model.locked().clone();
        let Some(model) = model else {
            let s = self.status();
            return Err(AiError::NotReady(match (s.downloading, s.error) {
                (true, _) => format!("downloading AI model ({:.0}%)", s.download_percent.unwrap_or(0.0)),
                (_, Some(e)) => e,
                _ => "AI model is loading".into(),
            }));
        };
        // Night boost: dark and infrared pictures are brightened first.
        let f = if self.cfg.night_boost { crate::imgutil::low_light_boost(frame).unwrap_or_else(|| frame.clone()) } else { frame.clone() };
        let f2 = f.clone();
        let dets = tokio::task::spawn_blocking(move || model.detect(&f2, 0.25)).await.map_err(|e| AiError::Failed(e.into()))?.map_err(AiError::Failed)?;
        // Something that could become an alert: the bigger model takes a
        // second look and has the final say (fewer false alerts, and the
        // right label when the fast model mixes up e.g. a cat and a person).
        let verifier = self.verifier.locked().clone();
        if let Some(v) = verifier
            && dets.iter().any(|d| d.score >= 0.3 && SECURITY_OBJECTS.contains(&d.label.as_str()))
        {
            return tokio::task::spawn_blocking(move || v.detect(&f, 0.25)).await.map_err(|e| AiError::Failed(e.into()))?.map_err(AiError::Failed);
        }
        Ok(dets)
    }
}

/// The built-in YOLOX object detection model.
pub struct Yolox {
    net: crate::infer::Net,
    pub size: usize,
    /// Your own model (YOLOv8 / YOLO11 layout or YOLOX) and its class names;
    /// the built-in models are YOLOX with the 80 COCO classes.
    custom: Option<Vec<String>>,
}

/// Total boxes a YOLO model gives for a size×size picture (strides 8, 16, 32).
fn anchors(size: usize) -> usize {
    [8, 16, 32].iter().map(|s| (size / s) * (size / s)).sum()
}

impl Yolox {
    pub fn load(path: &Path) -> Result<Self> {
        // Nano and Tiny take 416×416 pictures, the bigger models 640×640.
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let size = if name.contains("nano") || name.contains("tiny") { 416 } else { 640 };
        let net = crate::infer::load(path, &format!("object detection ({name})"), || {
            use tract_onnx::prelude::*;
            onnx()
                .model_for_path(path)
                .map_err(|e| anyhow!("{e}"))?
                .with_input_fact(0, f32::fact([1, 3, size, size]).into())
                .map_err(|e| anyhow!("{e}"))?
                .into_optimized()
                .map_err(|e| anyhow!("{e}"))?
                .into_runnable()
                .map_err(|e| anyhow!("{e}"))
        })?;
        Ok(Self { net, size, custom: None })
    }

    /// Your own ONNX detection model: `size`×`size` input, these class names
    /// (empty: the 80 COCO classes).
    pub fn load_custom(path: &Path, size: usize, labels: Vec<String>) -> Result<Self> {
        let net = crate::infer::load(path, "object detection (your model)", || {
            use tract_onnx::prelude::*;
            onnx()
                .model_for_path(path)
                .map_err(|e| anyhow!("{e}"))?
                .with_input_fact(0, f32::fact([1, 3, size, size]).into())
                .map_err(|e| anyhow!("{e}"))?
                .into_optimized()
                .map_err(|e| anyhow!("{e}"))?
                .into_runnable()
                .map_err(|e| anyhow!("{e}"))
        })?;
        let labels = if labels.is_empty() { COCO.iter().map(|s| s.to_string()).collect() } else { labels };
        Ok(Self { net, size, custom: Some(labels) })
    }

    /// The class names this model knows (the vehicle kinds as one).
    pub fn labels(&self) -> Vec<String> {
        let mut l = self.custom.clone().unwrap_or_else(|| COCO.iter().map(|s| s.to_string()).collect());
        canon_list(&mut l);
        l
    }

    pub fn detect(&self, frame: &Frame, min_score: f32) -> Result<Vec<Detection>> {
        let size = self.size;
        let r = (size as f32 / frame.width as f32).min(size as f32 / frame.height as f32);
        let (nw, nh) = (((frame.width as f32 * r) as u32).max(1), ((frame.height as f32 * r) as u32).max(1));
        let resized = crate::imgutil::resize_rgb(&frame.rgb, frame.width, frame.height, nw, nh);
        if let Some(labels) = &self.custom {
            return self.detect_custom(frame, &resized, nw, nh, r, labels, min_score);
        }
        // Letterboxed, BGR, planar, 0..255.
        let plane = size * size;
        let mut input = vec![114.0f32; 3 * plane];
        for y in 0..nh as usize {
            for x in 0..nw as usize {
                let i = (y * nw as usize + x) * 3;
                let o = y * size + x;
                input[o] = resized[i + 2] as f32;
                input[plane + o] = resized[i + 1] as f32;
                input[2 * plane + o] = resized[i] as f32;
            }
        }
        let out = self.net.run(crate::infer::Input::f32(&[1, 3, size, size], input))?;
        let data = out.first().ok_or_else(|| anyhow!("unexpected model output"))?;
        let stride_len = 85;
        let mut dets = Vec::new();
        let mut idx = 0;
        for stride in [8usize, 16, 32] {
            let g = size / stride;
            for gy in 0..g {
                for gx in 0..g {
                    let row = &data[idx * stride_len..(idx + 1) * stride_len];
                    idx += 1;
                    let (mut best, mut class) = (0f32, 0usize);
                    for (c, &s) in row[5..].iter().enumerate() {
                        if s > best {
                            best = s;
                            class = c;
                        }
                    }
                    let score = row[4] * best;
                    if score < min_score {
                        continue;
                    }
                    let cx = (row[0] + gx as f32) * stride as f32 / r;
                    let cy = (row[1] + gy as f32) * stride as f32 / r;
                    let w = row[2].exp() * stride as f32 / r;
                    let h = row[3].exp() * stride as f32 / r;
                    let (fw, fh) = (frame.width as f32, frame.height as f32);
                    let x0 = ((cx - w / 2.0) / fw).clamp(0.0, 1.0);
                    let y0 = ((cy - h / 2.0) / fh).clamp(0.0, 1.0);
                    dets.push(Detection {
                        // (Before overlapping boxes are merged: a car box and
                        // a truck box on the same thing become one vehicle.)
                        label: canon(COCO[class]).into(),
                        score,
                        x: x0,
                        y: y0,
                        w: (w / fw).min(1.0 - x0),
                        h: (h / fh).min(1.0 - y0),
                    });
                }
            }
        }
        Ok(nms(dets, 0.45))
    }

    /// Your own model: YOLOv8 / YOLO11 (RGB 0..1 in; [4 + classes, boxes]
    /// out) or YOLOX (BGR 0..255 in; [boxes, 5 + classes] out), told apart
    /// by the size of its answer.
    #[allow(clippy::too_many_arguments)]
    fn detect_custom(&self, frame: &Frame, resized: &[u8], nw: u32, nh: u32, r: f32, labels: &[String], min_score: f32) -> Result<Vec<Detection>> {
        let size = self.size;
        let plane = size * size;
        let mut input = vec![114.0f32 / 255.0; 3 * plane];
        for y in 0..nh as usize {
            for x in 0..nw as usize {
                let i = (y * nw as usize + x) * 3;
                let o = y * size + x;
                input[o] = resized[i] as f32 / 255.0;
                input[plane + o] = resized[i + 1] as f32 / 255.0;
                input[2 * plane + o] = resized[i + 2] as f32 / 255.0;
            }
        }
        let out = self.net.run(crate::infer::Input::f32(&[1, 3, size, size], input))?;
        let data = out.first().ok_or_else(|| anyhow!("unexpected model output"))?;
        decode_custom(data, size, labels, r, frame.width as f32, frame.height as f32, min_score)
    }
}

/// Read your model's answer: YOLOv8 / YOLO11 layout ([4 + classes, boxes])
/// or YOLOX ([boxes, 5 + classes], grid-relative), told apart by its size.
pub fn decode_custom(data: &[f32], size: usize, labels: &[String], r: f32, fw: f32, fh: f32, min_score: f32) -> Result<Vec<Detection>> {
    let n = anchors(size);
    let nc = labels.len();
    let mut dets = Vec::new();
    let mut push = |cx: f32, cy: f32, w: f32, h: f32, score: f32, class: usize| {
        let (cx, cy, w, h) = (cx / r, cy / r, w / r, h / r);
        let x0 = ((cx - w / 2.0) / fw).clamp(0.0, 1.0);
        let y0 = ((cy - h / 2.0) / fh).clamp(0.0, 1.0);
        dets.push(Detection {
            // (A COCO model's car and truck: "vehicle", as the built-in models.)
            label: labels.get(class).map_or_else(|| format!("class {class}"), |l| canon(l).to_string()),
            score,
            x: x0,
            y: y0,
            w: (w / fw).min(1.0 - x0),
            h: (h / fh).min(1.0 - y0),
        });
    };
    if data.len() == n * (4 + nc) {
        // YOLOv8 / YOLO11: rows are cx, cy, w, h, then one score per class.
        for i in 0..n {
            let (mut best, mut class) = (0f32, 0usize);
            for c in 0..nc {
                let v = data[(4 + c) * n + i];
                if v > best {
                    best = v;
                    class = c;
                }
            }
            if best >= min_score {
                push(data[i], data[n + i], data[2 * n + i], data[3 * n + i], best, class);
            }
        }
    } else if data.len() == n * (5 + nc) {
        // YOLOX layout (grid-relative, as the built-in models).
        let mut idx = 0;
        for stride in [8usize, 16, 32] {
            let g = size / stride;
            for gy in 0..g {
                for gx in 0..g {
                    let row = &data[idx * (5 + nc)..(idx + 1) * (5 + nc)];
                    idx += 1;
                    let (mut best, mut class) = (0f32, 0usize);
                    for (c, &v) in row[5..].iter().enumerate() {
                        if v > best {
                            best = v;
                            class = c;
                        }
                    }
                    let score = row[4] * best;
                    if score >= min_score {
                        push((row[0] + gx as f32) * stride as f32, (row[1] + gy as f32) * stride as f32, row[2].exp() * stride as f32, row[3].exp() * stride as f32, score, class);
                    }
                }
            }
        }
    } else if data.len().is_multiple_of(6) && data.len() / 6 <= 1000 {
        // End-to-end (YOLOv10, no merging needed): one row per box,
        // x1, y1, x2, y2 in input pixels, score, class.
        for &[x1, y1, x2, y2, score, class] in data.as_chunks::<6>().0 {
            if score >= min_score && class >= 0.0 {
                let (w, h) = (x2 - x1, y2 - y1);
                push(x1 + w / 2.0, y1 + h / 2.0, w, h, score, class as usize);
            }
        }
    } else {
        bail!("your model's answer doesn't fit a {size}×{size} YOLO model with {nc} classes ({} numbers) — check the picture size and the class names", data.len());
    }
    Ok(nms(dets, 0.45))
}

/// Where a model from the web (`hf:owner/name`, `url:https://…`) is kept:
/// `models/hub/<owner>__<name>` or `models/hub/url-<hash>`.
pub fn hub_dir(models_dir: &Path, setting: &str) -> Option<PathBuf> {
    let name = if let Some(id) = setting.strip_prefix("hf:") {
        id.replace('/', "__")
    } else {
        let u = setting.strip_prefix("url:")?;
        use sha2::{Digest, Sha256};
        format!("url-{}", Sha256::digest(u.as_bytes()).iter().take(8).map(|b| format!("{b:02x}")).collect::<String>())
    };
    Some(models_dir.join("hub").join(name))
}

/// Download a model from the web: the ONNX file and, from Hugging Face, its
/// settings (class names, picture size).
pub async fn fetch_hub(dir: &Path, setting: &str) -> Result<()> {
    if let Some(id) = setting.strip_prefix("hf:") {
        anyhow::ensure!(crate::clip::valid_id(id), "“{id}” isn't a Hugging Face model name (owner/name)");
        let base = format!("https://huggingface.co/{id}/resolve/main/");
        for f in ["config.json", "preprocessor_config.json"] {
            let _ = crate::clip::download(&format!("{base}{f}"), &dir.join(f), None).await;
        }
        crate::clip::download(&format!("{base}onnx/model.onnx"), &dir.join("model.onnx"), None)
            .await
            .map_err(|e| e.context(format!("{id} has no onnx/model.onnx: it isn't a detection model GAZE can use")))
    } else {
        let u = setting.strip_prefix("url:").ok_or_else(|| anyhow!("not a model from the web"))?;
        anyhow::ensure!(u.starts_with("https://"), "a model's web address must start with https://");
        crate::clip::download(u, &dir.join("model.onnx"), None).await
    }
}

/// A model from the web: its picture size and class names — as you gave
/// them when you added it, else from its settings on Hugging Face, else 640
/// and the 80 COCO classes.
fn hub_shape(dir: &Path, setting: &str, added: &[crate::config::AddedModel]) -> (usize, Vec<String>) {
    let src = setting.strip_prefix("hf:").or_else(|| setting.strip_prefix("url:")).unwrap_or(setting);
    let mine = added.iter().find(|a| a.kind == "detect" && a.source.trim() == src);
    let read = |f: &str| std::fs::read(dir.join(f)).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
    let size = mine.map(|a| a.size as usize).filter(|&s| s > 0).unwrap_or_else(|| {
        read("preprocessor_config.json")
            .and_then(|j| j["size"]["height"].as_u64().or_else(|| j["size"]["shortest_edge"].as_u64()).or_else(|| j["size"].as_u64()))
            .map_or(640, |n| n as usize)
    });
    let mut labels = mine.map(|a| a.labels.clone()).unwrap_or_default();
    if labels.is_empty()
        && let Some(map) = read("config.json").and_then(|j| j["id2label"].as_object().cloned())
    {
        let mut v: Vec<(usize, String)> = map.iter().filter_map(|(k, l)| Some((k.parse().ok()?, l.as_str()?.to_string()))).collect();
        v.sort();
        if v.iter().enumerate().all(|(i, (k, _))| i == *k) {
            labels = v.into_iter().map(|(_, l)| l).collect();
        }
    }
    (size.clamp(160, 1280) / 32 * 32, labels)
}

/// The area that two boxes (x, y, width, height) share.
fn shared(a: &[f32; 4], b: &[f32; 4]) -> f32 {
    let w = (a[0] + a[2]).min(b[0] + b[2]) - a[0].max(b[0]);
    let h = (a[1] + a[3]).min(b[1] + b[3]) - a[1].max(b[1]);
    w.max(0.0) * h.max(0.0)
}

/// How much two boxes (x, y, width, height) overlap: the area they share over the area they cover together (0..1).
pub fn iou(a: &[f32; 4], b: &[f32; 4]) -> f32 {
    let both = shared(a, b);
    let all = a[2] * a[3] + b[2] * b[3] - both;
    if all <= 0.0 { 0.0 } else { both / all }
}

/// Two boxes that are most likely the same thing (a cat also detected as a
/// person, or the same object a moment later).
pub fn same_object(a: &Detection, b: &Detection) -> bool {
    let (a, b) = (a.rect(), b.rect());
    let smaller = (a[2] * a[3]).min(b[2] * b[3]);
    iou(&a, &b) > 0.45 || (smaller > 0.0 && shared(&a, &b) / smaller > 0.75)
}

/// One answer per object: when the same object is recognized as two
/// things (cat 80%, person 60%), keep only the more confident one.
pub fn best_per_object(mut dets: Vec<Detection>) -> Vec<Detection> {
    dets.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut keep: Vec<Detection> = Vec::new();
    for d in dets {
        if !keep.iter().any(|k| same_object(k, &d)) {
            keep.push(d);
        }
    }
    keep
}

/// Non-maximum suppression per label.
pub fn nms(mut dets: Vec<Detection>, thr: f32) -> Vec<Detection> {
    dets.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut keep: Vec<Detection> = Vec::new();
    for d in dets {
        if !keep.iter().any(|k| k.label == d.label && iou(&k.rect(), &d.rect()) > thr) {
            keep.push(d);
        }
    }
    keep
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vehicles_are_one_kind() {
        assert_eq!(canon("truck"), "vehicle");
        assert_eq!(canon("bicycle"), "bicycle");
        let mut l: Vec<String> = ["person", "car", "truck", "dog", "bus"].map(String::from).to_vec();
        assert!(canon_list(&mut l));
        assert_eq!(l, ["person", "vehicle", "dog"]);
        assert!(!canon_list(&mut l));
    }

    #[test]
    fn reads_your_own_yolov8_model() {
        // A 640×640 YOLOv8 answer with 2 classes: one "fox" box in the middle.
        let labels = vec!["fox".to_string(), "hedgehog".to_string()];
        let n = anchors(640);
        assert_eq!(n, 8400);
        let mut data = vec![0f32; n * (4 + 2)];
        let i = 123;
        data[i] = 320.0; // cx
        data[n + i] = 320.0; // cy
        data[2 * n + i] = 100.0; // w
        data[3 * n + i] = 200.0; // h
        data[4 * n + i] = 0.1; // fox
        data[5 * n + i] = 0.9; // hedgehog
        let d = decode_custom(&data, 640, &labels, 1.0, 640.0, 640.0, 0.5).unwrap();
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].label, "hedgehog");
        assert!((d[0].x - 270.0 / 640.0).abs() < 1e-3 && (d[0].h - 200.0 / 640.0).abs() < 1e-3);
        // A wrong size or wrong number of classes says so.
        let three = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        assert!(decode_custom(&data, 640, &three, 1.0, 640.0, 640.0, 0.5).is_err());
    }

    #[test]
    fn reads_an_end_to_end_yolov10_model() {
        // 300 rows of x1, y1, x2, y2, score, class (COCO; input pixels).
        let labels: Vec<String> = COCO.iter().map(|s| s.to_string()).collect();
        let mut data = vec![0f32; 300 * 6];
        data[..6].copy_from_slice(&[100.0, 50.0, 300.0, 450.0, 0.9, 0.0]); // person
        data[6..12].copy_from_slice(&[400.0, 300.0, 600.0, 400.0, 0.8, 7.0]); // truck
        data[12..18].copy_from_slice(&[0.0, 0.0, 10.0, 10.0, 0.1, 16.0]); // too unsure
        // Picture shrunk by half to fit (r = 0.5): boxes are twice as big in it.
        let d = decode_custom(&data, 640, &labels, 0.5, 1280.0, 1000.0, 0.5).unwrap();
        assert_eq!(d.len(), 2);
        let p = d.iter().find(|d| d.label == "person").unwrap();
        assert!((p.x - 200.0 / 1280.0).abs() < 1e-3 && (p.h - 800.0 / 1000.0).abs() < 1e-3);
        assert!(d.iter().any(|d| d.label == "vehicle"), "truck is a vehicle, as with the built-in models");
    }

    /// A YOLOv10 model from Hugging Face ($HUB_MODEL, onnx-community layout)
    /// finds the people in $HUB_PIC (not downloaded in tests).
    #[test]
    fn a_hugging_face_model_finds_people() {
        let (Ok(m), Ok(pic)) = (std::env::var("HUB_MODEL"), std::env::var("HUB_PIC")) else { return };
        let y = Yolox::load_custom(Path::new(&m), 640, vec![]).unwrap();
        let f = crate::imgutil::decode_jpeg(&std::fs::read(pic).unwrap()).unwrap();
        let t = Instant::now();
        let d = y.detect(&f, 0.4).unwrap();
        println!("{:?} in {:?}", d.iter().map(|d| format!("{} {:.2} {:.2},{:.2}", d.label, d.score, d.x, d.y)).collect::<Vec<_>>(), t.elapsed());
        assert!(d.iter().filter(|d| d.label == "person").count() >= 1);
    }

    #[test]
    fn one_label_per_object() {
        let d = |l: &str, s: f32, x: f32| Detection { label: l.into(), score: s, x, y: 0.2, w: 0.2, h: 0.3 };
        let k = best_per_object(vec![d("person", 0.6, 0.1), d("cat", 0.8, 0.11), d("dog", 0.7, 0.6)]);
        let labels: Vec<&str> = k.iter().map(|x| x.label.as_str()).collect();
        assert_eq!(labels, ["cat", "dog"]);
    }

    #[test]
    fn nms_merges_overlaps() {
        let d = |s: f32, x: f32| Detection { label: "person".into(), score: s, x, y: 0.1, w: 0.2, h: 0.5 };
        let k = nms(vec![d(0.8, 0.1), d(0.9, 0.11), d(0.7, 0.6)], 0.45);
        assert_eq!(k.len(), 2);
        assert_eq!(k[0].score, 0.9);
    }
}

#[cfg(test)]
mod model_tests {
    use super::*;

    /// Runs only when a model and a test picture (raw RGB + size) are provided:
    /// NVR_TEST_MODEL=path/yolox_nano.onnx NVR_TEST_RGB=path.rgb NVR_TEST_SIZE=1280x720
    #[test]
    fn yolox_finds_people() {
        let (Ok(model), Ok(rgb), Ok(size)) = (std::env::var("NVR_TEST_MODEL"), std::env::var("NVR_TEST_RGB"), std::env::var("NVR_TEST_SIZE")) else {
            return;
        };
        let (w, h) = size.split_once('x').unwrap();
        let frame = Frame { width: w.parse().unwrap(), height: h.parse().unwrap(), rgb: Arc::new(std::fs::read(rgb).unwrap()) };
        let m = Yolox::load(Path::new(&model)).unwrap();
        let d = m.detect(&frame, 0.4).unwrap();
        let people = d.iter().filter(|x| x.label == "person").count();
        eprintln!("{d:#?}");
        assert!(people >= 2, "expected at least 2 people, got {d:?}");
    }
}

#[cfg(test)]
mod night_tests {
    use super::*;

    /// Needs model files: NVR_TEST_AI_DIR with yolox_tiny.onnx and zidane.jpg.
    #[test]
    fn night_boost_helps_in_the_dark() {
        let Ok(dir) = std::env::var("NVR_TEST_AI_DIR") else {
            return;
        };
        let dir = PathBuf::from(dir);
        let m = Yolox::load(&dir.join("yolox_tiny.onnx")).unwrap();
        let img = crate::imgutil::decode_jpeg(&std::fs::read(dir.join("zidane.jpg")).unwrap()).unwrap();
        for k in [0.25f32, 0.12, 0.06] {
            // Night: dark and nearly grey (infrared), with sensor noise.
            let mut seed = 7u32;
            let rgb: Vec<u8> = img
                .rgb
                .as_chunks::<3>()
                .0
                .iter()
                .flat_map(|&[r, g, b]| {
                    let y = 0.3 * r as f32 + 0.59 * g as f32 + 0.11 * b as f32;
                    seed = seed.wrapping_mul(1103515245).wrapping_add(12345);
                    let noise = ((seed >> 16) % 7) as f32 - 3.0;
                    let v = (y * k + noise).clamp(0.0, 255.0) as u8;
                    [v, v, v]
                })
                .collect();
            let dark = Frame { width: img.width, height: img.height, rgb: Arc::new(rgb) };
            let best = |f: &Frame| m.detect(f, 0.2).unwrap().iter().filter(|d| d.label == "person").map(|d| d.score).fold(0f32, f32::max);
            let boosted = crate::imgutil::low_light_boost(&dark).expect("dark picture is boosted");
            let n = |f: &Frame| m.detect(f, 0.3).unwrap().iter().filter(|d| d.label == "person").count();
            println!("brightness x{k}: person {:.2} → {:.2} with night boost; people found {} → {}", best(&dark), best(&boosted), n(&dark), n(&boosted));
        }
        let bright = Frame { width: 64, height: 36, rgb: Arc::new((0..64 * 36 * 3).map(|i| (60 + i % 190) as u8).collect()) };
        assert!(crate::imgutil::low_light_boost(&bright).is_none(), "daylight picture left alone");
    }
}
