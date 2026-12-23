//! Where the AI models run: on the graphics card or on the processor, both
//! through ONNX Runtime. For the graphics card it needs **DirectML** (any
//! DirectX 12 card: NVIDIA, AMD or Intel). Both are downloaded from NuGet the
//! first time, checked against pinned SHA-256s: ONNX Runtime 12 MB, DirectML
//! 200 MB (not when the settings say "CPU": Settings → AI & models → Run AI on).
//!
//! What can't run on the graphics card runs on the processor, and the reason
//! is shown. The built-in engine (tract) runs a model until ONNX Runtime is
//! here, and if it can't be used: the same answers in about three times the
//! processor time.

use crate::sync::MutexExt;
use anyhow::{Context, Result, anyhow, bail};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use tracing::{info, warn};

pub type Plan = Arc<tract_onnx::prelude::TypedSimplePlan>;

/// ONNX Runtime with DirectML, from NuGet (the last version with DirectML).
const ORT_VERSION: &str = "1.24.4";
const DML_VERSION: &str = "1.15.4";
/// SHA-256 of the two NuGet packages (they match the SHA-512 NuGet itself
/// publishes for these versions).
const ORT_DML_SHA256: &str = "57e9f11b73437bef7a309496135d4c1f96b1a8e9ddba60013fa27bfc1d788681";
const DML_SHA256: &str = "4e7cb7ddce8cf837a7a75dc029209b520ca0101470fcdf275c1f49736a3615b9";
/// How the settings page names the graphics card's runtime.
const LABEL: &str = "GPU (DirectML)";

/// Run AI on the GPU (unless the settings say CPU).
static USE_GPU: AtomicBool = AtomicBool::new(true);
/// ONNX Runtime, once loaded.
static RUNTIME: OnceLock<ort::environment::Environment> = OnceLock::new();
/// DirectML is loaded too: models can run on the GPU.
static GPU_READY: AtomicBool = AtomicBool::new(false);
/// Why the GPU can't be used (tried again later).
static GPU_ERR: Mutex<Option<String>> = Mutex::new(None);
/// When Windows last reset the graphics card under a running model ("device
/// removed / suspended", e.g. a driver timeout). That model can't be used
/// again, so everything runs on the processor for a while, then the GPU is
/// tried again.
static GPU_LOST: Mutex<Option<std::time::Instant>> = Mutex::new(None);
const GPU_RETRY: std::time::Duration = std::time::Duration::from_secs(30 * 60);

/// Is the GPU to be used now (not right after it was reset)?
fn gpu_ok() -> bool {
    GPU_LOST.locked().is_none_or(|t| t.elapsed() > GPU_RETRY)
}

/// Does this error say the graphics card was reset or removed?
fn device_lost(msg: &str) -> bool {
    let m = msg.to_lowercase();
    ["887a0005", "887a0006", "887a0007", "device instance has been suspended", "device removed", "getdeviceremovedreason", "dxgi_error_device"].iter().any(|k| m.contains(k))
}

fn mark_gpu_lost(why: &str) {
    let mut l = GPU_LOST.locked();
    if l.is_some_and(|t| t.elapsed() < GPU_RETRY) {
        return;
    }
    *l = Some(std::time::Instant::now());
    drop(l);
    warn!("AI: the graphics card was reset ({why}); the AI runs on the processor for 30 minutes, then tries the GPU again");
    LOOK_AGAIN.notify_one();
}

/// Where a model runs best now.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Place {
    Gpu,
    Processor,
    /// The processor, with the built-in engine: ONNX Runtime isn't here (yet).
    BuiltIn,
}

fn place() -> Place {
    if RUNTIME.get().is_none() {
        Place::BuiltIn
    } else if use_gpu() && gpu_ok() && GPU_READY.load(Ordering::Acquire) {
        Place::Gpu
    } else {
        Place::Processor
    }
}

/// The settings changed, or the GPU was reset: look at once where the models belong.
pub static LOOK_AGAIN: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// Closed once it's known where the models run now (`settled`).
static SETTLED: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(0);

/// Wait before loading a model right after the start, until what is on the
/// disk is ready (a moment; never for a download, and 10 seconds at most):
/// every model was loaded twice at each start.
pub async fn settled() {
    let _ = tokio::time::timeout(std::time::Duration::from_secs(10), SETTLED.acquire()).await;
}

/// Background: get ready what the models run on, and load the object
/// detector again when it belongs elsewhere (the other models look
/// themselves, at every use).
pub async fn run(mgr: Arc<crate::manager::Manager>) {
    // When it last failed (e.g. no internet): tried again after an hour, or when the settings change.
    let mut failed: Option<std::time::Instant> = None;
    loop {
        if failed.is_none_or(|t| t.elapsed().as_secs() >= 3600) {
            failed = None;
            if RUNTIME.get().is_none() {
                if !file_of(&mgr.data_dir, &ONNX_RUNTIME).exists() && std::env::var_os("GAZE_ORT_DYLIB").is_none() {
                    SETTLED.close();
                }
                if let Err(e) = prepare(&mgr.data_dir).await {
                    warn!("AI: ONNX Runtime can't be used ({e:#}); the built-in engine runs the models on the processor");
                    *GPU_ERR.locked() = Some(format!("{e:#}"));
                    failed = Some(std::time::Instant::now());
                }
            }
            if use_gpu() && RUNTIME.get().is_some() && !GPU_READY.load(Ordering::Acquire) {
                // (During a long download the models run on the processor.)
                if !file_of(&mgr.data_dir, &DIRECTML).exists() {
                    SETTLED.close();
                    mgr.move_models();
                }
                if let Err(e) = prepare_gpu(&mgr.data_dir).await {
                    warn!("AI: the graphics card can't be used ({e:#}); AI runs on the processor");
                    *GPU_ERR.locked() = Some(format!("{e:#}"));
                    failed = Some(std::time::Instant::now());
                }
            }
        }
        SETTLED.close();
        mgr.move_models();
        tokio::select! {
            _ = LOOK_AGAIN.notified() => failed = failed.filter(|_| !use_gpu() || GPU_READY.load(Ordering::Acquire)),
            // (Also when the pause after a reset is over, or a model was loading while its place changed.)
            _ = tokio::time::sleep(std::time::Duration::from_secs(60)) => {}
        }
    }
}

/// One preparation at a time.
static PREPARING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
/// For the settings page: what runs where.
static STATUS: Mutex<Option<String>> = Mutex::new(None);

pub fn set_use_gpu(on: bool) {
    USE_GPU.store(on, Ordering::Relaxed);
}

pub fn use_gpu() -> bool {
    USE_GPU.load(Ordering::Relaxed)
}

/// What the settings page shows ("GPU (DirectML)", or why it's the CPU).
pub fn status() -> String {
    if !use_gpu() {
        return "CPU (chosen in the settings)".into();
    }
    if !gpu_ok() {
        return "CPU — the graphics card was reset by Windows (driver timeout); the GPU is tried again later".into();
    }
    if let Some(s) = STATUS.locked().clone() {
        return s;
    }
    if GPU_READY.load(Ordering::Acquire) {
        return LABEL.into();
    }
    match GPU_ERR.locked().clone() {
        Some(e) => format!("CPU — the graphics card can't be used: {e}"),
        None => "CPU until the graphics card's part of the AI engine is ready (downloading it the first time)".into(),
    }
}

fn note(s: String) {
    *STATUS.locked() = Some(s);
}

/// One input for a model: its shape and data.
pub struct Input {
    pub shape: Vec<usize>,
    pub data: Data,
}

pub enum Data {
    F32(Vec<f32>),
    U8(Vec<u8>),
    I64(Vec<i64>),
}

impl Input {
    pub fn f32(shape: &[usize], data: Vec<f32>) -> Self {
        Self { shape: shape.to_vec(), data: Data::F32(data) }
    }
    pub fn i64(shape: &[usize], data: Vec<i64>) -> Self {
        Self { shape: shape.to_vec(), data: Data::I64(data) }
    }
    pub fn u8(shape: &[usize], data: Vec<u8>) -> Self {
        Self { shape: shape.to_vec(), data: Data::U8(data) }
    }
}

/// A loaded model.
pub struct Net {
    engine: Engine,
    /// Where models ran best when it was loaded (it may be elsewhere: the GPU can't run every model).
    wanted: Place,
}

enum Engine {
    BuiltIn(Plan),
    /// ONNX Runtime, on the GPU or the processor.
    Ort(Mutex<ort::session::Session>),
}

impl Net {
    /// Models run better elsewhere now than when this one was loaded: the
    /// GPU has become ready, was reset, or the settings changed. Kept
    /// models check this and load again.
    pub fn misplaced(&self) -> bool {
        self.wanted != place()
    }

    /// Run with one input; every output comes back as f32 numbers.
    pub fn run(&self, input: Input) -> Result<Vec<Vec<f32>>> {
        match &self.engine {
            Engine::BuiltIn(plan) => run_tract(plan, input),
            Engine::Ort(s) => {
                let r = run_ort(&mut s.locked(), input);
                if let Err(e) = &r {
                    let t = format!("{e:#}");
                    if device_lost(&t) {
                        mark_gpu_lost(&t);
                    }
                }
                r
            }
        }
    }
}

fn run_tract(plan: &Plan, input: Input) -> Result<Vec<Vec<f32>>> {
    use tract_onnx::prelude::*;
    let t: Tensor = match input.data {
        Data::F32(d) => Tensor::from_shape(&input.shape, &d),
        Data::U8(d) => Tensor::from_shape(&input.shape, &d),
        Data::I64(d) => Tensor::from_shape(&input.shape, &d),
    }
    .map_err(|e| anyhow!("{e}"))?;
    let out = plan.run(tvec!(t.into())).map_err(|e| anyhow!("{e}"))?;
    out.iter().map(|o| Ok(o.cast_to::<f32>().map_err(|e| anyhow!("{e}"))?.to_plain_array_view::<f32>().map_err(|e| anyhow!("{e}"))?.iter().copied().collect())).collect()
}

fn run_ort(s: &mut ort::session::Session, input: Input) -> Result<Vec<Vec<f32>>> {
    use ort::value::Tensor;
    let shape: Vec<i64> = input.shape.iter().map(|&x| x as i64).collect();
    let value: ort::session::SessionInputValue = match input.data {
        Data::F32(d) => Tensor::from_array((shape, d))?.into(),
        Data::U8(d) => Tensor::from_array((shape, d))?.into(),
        Data::I64(d) => Tensor::from_array((shape, d))?.into(),
    };
    let outputs = s.run([value])?;
    let mut res = Vec::new();
    for (_, v) in outputs.iter() {
        let data: Vec<f32> = if let Ok((_, d)) = v.try_extract_tensor::<f32>() {
            d.to_vec()
        } else if let Ok((_, d)) = v.try_extract_tensor::<i64>() {
            d.iter().map(|&x| x as f32).collect()
        } else if let Ok((_, d)) = v.try_extract_tensor::<i32>() {
            d.iter().map(|&x| x as f32).collect()
        } else if let Ok((_, d)) = v.try_extract_tensor::<u8>() {
            d.iter().map(|&x| x as f32).collect()
        } else {
            bail!("unexpected kind of model output");
        };
        res.push(data);
    }
    Ok(res)
}

/// Load a model where it runs best (`place`), or in the next best place;
/// `builtin` loads it for the built-in engine.
pub fn load(path: &Path, what: &str, builtin: impl FnOnce() -> Result<Plan>) -> Result<Net> {
    let wanted = place();
    let net = |engine| Ok(Net { engine, wanted });
    let mut why = if !use_gpu() {
        "processor chosen in the settings".to_string()
    } else if !gpu_ok() {
        "the graphics card was reset by Windows; the GPU is tried again later".to_string()
    } else {
        match GPU_ERR.locked().clone() {
            Some(e) => format!("the GPU can't be used: {e}"),
            None => "the GPU wasn't ready yet when it loaded (it moves to the GPU once ready)".into(),
        }
    };
    if let Some(env) = RUNTIME.get() {
        if wanted == Place::Gpu {
            match session(env, path, true) {
                Ok(s) => {
                    info!("AI: {what} runs on the GPU");
                    record(what, true, String::new());
                    return net(Engine::Ort(Mutex::new(s)));
                }
                Err(e) => {
                    warn!("AI: {what} can't run on the {LABEL} ({e:#}); using the processor");
                    note(format!("{LABEL}, but {what} runs on the CPU: {e:#}"));
                    why = format!("the GPU couldn't run this model: {e:#}");
                }
            }
        }
        match session(env, path, false) {
            Ok(s) => {
                record(what, false, why);
                return net(Engine::Ort(Mutex::new(s)));
            }
            Err(e) => warn!("AI: ONNX Runtime can't run {what} on the processor ({e:#}); using the built-in engine"),
        }
    }
    record(what, false, why);
    net(Engine::BuiltIn(builtin()?))
}

/// Each model's place (for Settings → Tasks → What runs where).
#[derive(Clone, serde::Serialize)]
pub struct Placed {
    pub what: String,
    pub gpu: bool,
    pub why: String,
}

static PLACED: Mutex<Vec<Placed>> = Mutex::new(Vec::new());

fn record(what: &str, gpu: bool, why: String) {
    let mut p = PLACED.locked();
    p.retain(|x| x.what != what);
    p.push(Placed { what: what.to_string(), gpu, why });
}

/// Models loaded so far and where they run.
pub fn placed() -> Vec<Placed> {
    PLACED.locked().clone()
}

/// Threads for one look on the processor: a quarter of what it has (as many looks as `ai` runs side by side).
fn threads() -> usize {
    (std::thread::available_parallelism().map_or(1, |n| n.get()) / 4).clamp(1, 4)
}

fn session(env: &ort::environment::Environment, path: &Path, gpu: bool) -> Result<ort::session::Session> {
    use ort::session::{Session, builder::GraphOptimizationLevel};
    fn e<T: std::fmt::Display>(x: T) -> anyhow::Error {
        anyhow!("{x}")
    }
    let builder = Session::builder(env)?.with_optimization_level(GraphOptimizationLevel::Level3).map_err(e)?;
    let mut builder = if !gpu {
        // (Its threads sleep between looks; by default they wait at full speed for the next one.)
        builder.with_intra_threads(threads()).map_err(e)?.with_intra_op_spinning(false).map_err(e)?
    } else {
        // DirectML needs these two off.
        builder
            .with_memory_pattern(false)
            .map_err(e)?
            .with_parallel_execution(false)
            .map_err(e)?
            .with_execution_providers([ort::ep::DirectML::default().build().error_on_failure()])
            .map_err(e)?
    };
    Ok(builder.commit_from_file(path)?)
}

/// A file GAZE takes from a NuGet package: the package, its version, the file's path in it, its SHA-256 (the
/// package's), and what the download is called.
struct Part(&'static str, &'static str, &'static str, &'static str, &'static str);
const ONNX_RUNTIME: Part = Part("microsoft.ml.onnxruntime.directml", ORT_VERSION, "runtimes/win-x64/native/onnxruntime.dll", ORT_DML_SHA256, "the AI engine");
const DIRECTML: Part = Part("microsoft.ai.directml", DML_VERSION, "bin/x64-win/DirectML.dll", DML_SHA256, "the graphics card's part of the AI engine");

/// Where that file is kept (both together: ONNX Runtime finds DirectML beside it).
fn file_of(data_dir: &Path, p: &Part) -> PathBuf {
    data_dir.join("runtime").join(format!("onnxruntime-dml-{ORT_VERSION}")).join(p.2.rsplit('/').next().unwrap_or(p.2))
}

/// The file, downloaded the first time.
async fn fetch(data_dir: &Path, p: &'static Part) -> Result<PathBuf> {
    let out = file_of(data_dir, p);
    if out.exists() {
        return Ok(out);
    }
    if !cfg!(all(windows, target_arch = "x86_64")) {
        bail!("it needs 64-bit Windows");
    }
    let Part(pkg, ver, inside, sha, called) = p;
    let nupkg = out.with_file_name(format!("{pkg}.nupkg"));
    std::fs::create_dir_all(nupkg.parent().context("no folder")?)?;
    let url = format!("https://api.nuget.org/v3-flatcontainer/{pkg}/{ver}/{pkg}.{ver}.nupkg");
    crate::jobs::download(called, &url, &nupkg, 1_000_000).await?;
    let to = out.clone();
    tokio::task::spawn_blocking(move || -> Result<()> {
        crate::jobs::verify_sha256(&nupkg, called, sha)?;
        extract(&nupkg, inside, &to)?;
        let _ = std::fs::remove_file(&nupkg);
        Ok(())
    })
    .await??;
    Ok(out)
}

/// Load ONNX Runtime (or, for tests, the library `GAZE_ORT_DYLIB` names).
async fn prepare(data_dir: &Path) -> Result<()> {
    let _one = PREPARING.lock().await;
    if RUNTIME.get().is_some() {
        return Ok(());
    }
    let lib = match std::env::var_os("GAZE_ORT_DYLIB") {
        Some(p) => PathBuf::from(p),
        None => fetch(data_dir, &ONNX_RUNTIME).await?,
    };
    let env = tokio::task::spawn_blocking(move || -> Result<ort::environment::Environment> {
        Ok(ort::init_from(&lib).map_err(|e| anyhow!("{e}"))?.with_name("GAZE").with_telemetry(false).build()?)
    })
    .await??;
    info!("AI: engine ready (ONNX Runtime {ORT_VERSION}, {} thread(s) a look on the processor)", threads());
    let _ = RUNTIME.set(env);
    Ok(())
}

/// Load DirectML, for the graphics card.
async fn prepare_gpu(data_dir: &Path) -> Result<()> {
    let _one = PREPARING.lock().await;
    let dll = fetch(data_dir, &DIRECTML).await?;
    tokio::task::spawn_blocking(move || load_directml(&dll)).await??;
    info!("AI: the graphics card is ready (DirectML {DML_VERSION})");
    *GPU_ERR.locked() = None;
    *STATUS.locked() = None;
    GPU_READY.store(true, Ordering::Release);
    Ok(())
}

/// One file out of a NuGet package (a zip).
fn extract(zip_path: &Path, inside: &str, out: &Path) -> Result<()> {
    let mut z = zip::ZipArchive::new(std::fs::File::open(zip_path)?).context("reading the downloaded package")?;
    let mut f = z.by_name(inside).with_context(|| format!("{inside} is not in the package"))?;
    let tmp = out.with_extension("part");
    let mut w = std::fs::File::create(&tmp)?;
    std::io::copy(&mut f, &mut w)?;
    drop(w);
    std::fs::rename(&tmp, out)?;
    Ok(())
}

/// ONNX Runtime needs this DirectML version; Windows has an older one of
/// its own. Loading ours first makes ONNX Runtime use it.
#[cfg(windows)]
fn load_directml(dml: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    let w: Vec<u16> = dml.as_os_str().encode_wide().chain(Some(0)).collect();
    let h = unsafe { windows_sys::Win32::System::LibraryLoader::LoadLibraryW(w.as_ptr()) };
    if h.is_null() {
        bail!("could not load {}: {}", dml.display(), std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(windows))]
fn load_directml(_: &Path) -> Result<()> {
    bail!("it needs Windows")
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_reset_graphics_card_is_recognised() {
        assert!(super::device_lost(
            "ExecutionProvider.cpp(952) Exception(49555) tid(861c) 887A0005 The GPU device instance has been suspended. Use GetDeviceRemovedReason to determine the appropriate action."
        ));
        assert!(!super::device_lost("unexpected kind of model output"));
    }

    use super::*;

    fn tract_plan(path: &Path, fact: Option<(&[usize], bool)>) -> Result<Plan> {
        use tract_onnx::prelude::*;
        let mut m = tract_onnx::onnx().with_ignore_value_info(true).with_ignore_output_shapes(true).model_for_path(path).map_err(|e| anyhow!("{e}"))?;
        if let Some((shape, bytes)) = fact {
            m = if bytes { m.with_input_fact(0, u8::fact(shape).into()) } else { m.with_input_fact(0, f32::fact(shape).into()) }.map_err(|e| anyhow!("{e}"))?;
        }
        m.into_optimized().map_err(|e| anyhow!("{e}"))?.into_runnable().map_err(|e| anyhow!("{e}"))
    }

    /// Every engine gives the same answers: the built-in one, ONNX Runtime
    /// on the processor and, with GAZE_TEST_DIRECTML=1 on Windows, on the
    /// graphics card. Needs NVR_TEST_MODELS (a folder with models GAZE
    /// downloads: those that are there are compared) and, not on Windows, an
    /// ONNX Runtime library named by GAZE_ORT_DYLIB.
    #[tokio::test]
    async fn every_engine_gives_the_same_answers() {
        let Ok(dir) = std::env::var("NVR_TEST_MODELS").map(PathBuf::from) else { return };
        if !cfg!(windows) && std::env::var_os("GAZE_ORT_DYLIB").is_none() {
            return;
        }
        let _ = rustls::crypto::ring::default_provider().install_default();
        let numbers = |shape: &[usize], k: usize| -> Vec<f32> { (0..shape.iter().product()).map(|i| ((i * k) % 255) as f32).collect() };
        let small = |shape: &[usize], k: usize| -> Vec<f32> { numbers(shape, k).iter().map(|v| v / 1275.0 - 0.1).collect() };
        let bytes = |shape: &[usize]| Input::u8(shape, (0..shape.iter().product::<usize>()).map(|i| (i % 251) as u8).collect());
        type Make<'a> = Box<dyn Fn() -> Input + 'a>;
        let models: Vec<(&str, Vec<usize>, bool, Make)> = vec![
            ("yolox_tiny.onnx", vec![1, 3, 416, 416], false, Box::new(|| Input::f32(&[1, 3, 416, 416], numbers(&[1, 3, 416, 416], 37)))),
            ("yolox_s.onnx", vec![1, 3, 640, 640], false, Box::new(|| Input::f32(&[1, 3, 640, 640], numbers(&[1, 3, 640, 640], 37)))),
            ("face-yunet-2023mar.onnx", vec![], false, Box::new(|| Input::f32(&[1, 3, 640, 640], numbers(&[1, 3, 640, 640], 13)))),
            ("face-sface-2021dec.onnx", vec![], false, Box::new(|| Input::f32(&[1, 3, 112, 112], numbers(&[1, 3, 112, 112], 17)))),
            ("plate-ocr-cct-xs-global.onnx", vec![1, 64, 128, 3], true, Box::new(|| bytes(&[1, 64, 128, 3]))),
            ("yamnet.onnx", vec![15600], false, Box::new(|| Input::f32(&[15600], small(&[15600], 7)))),
            ("clip-vision.onnx", vec![1, 3, 224, 224], false, Box::new(|| Input::f32(&[1, 3, 224, 224], small(&[1, 3, 224, 224], 11)))),
        ];
        // How far apart two answers are at most, and how long one look takes (the middle of three).
        let look = |n: &Net, make: &Make| {
            let mut ms: Vec<u128> = Vec::new();
            let mut out = Vec::new();
            for _ in 0..3 {
                let (i, t) = (make(), std::time::Instant::now());
                out = n.run(i).unwrap();
                ms.push(t.elapsed().as_millis());
            }
            ms.sort();
            (out, ms[1])
        };
        let apart = |a: &[Vec<f32>], b: &[Vec<f32>]| {
            assert!(a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.len() == y.len()), "other outputs");
            a.iter().zip(b).flat_map(|(x, y)| x.iter().zip(y)).map(|(p, q)| (p - q).abs() / (1.0 + q.abs())).fold(0f32, f32::max)
        };
        let pic = crate::imgutil::Frame { width: 320, height: 180, rgb: Arc::new((0..320 * 180 * 3).map(|i| (i % 253) as u8).collect()) };
        let clip = |dir: &Path| dir.join("clip-text.onnx").exists().then(|| crate::clip::Clip::load(dir).unwrap());
        let words_before = clip(&dir).map(|c| (c.words("a red car at night").unwrap(), c.picture(&pic).unwrap()));
        prepare(&dir).await.unwrap();
        let directml = std::env::var_os("GAZE_TEST_DIRECTML").is_some();
        if directml {
            prepare_gpu(&dir).await.unwrap();
        }
        let mut compared = 0;
        for (file, shape, u8s, make) in &models {
            let path = dir.join(file);
            if !path.exists() {
                continue;
            }
            let plan = tract_plan(&path, (!shape.is_empty()).then_some((shape.as_slice(), *u8s))).unwrap();
            let (want, t0) = look(&Net { engine: Engine::BuiltIn(plan), wanted: Place::BuiltIn }, make);
            for gpu in [false, true] {
                if gpu && !directml {
                    continue;
                }
                set_use_gpu(gpu);
                let n = load(&path, "test", || bail!("ONNX Runtime should run {file}")).unwrap();
                assert_eq!(n.wanted, if gpu { Place::Gpu } else { Place::Processor });
                let (got, t1) = look(&n, make);
                let d = apart(&got, &want);
                println!("{file}: built-in engine {t0} ms, ONNX Runtime on the {} {t1} ms, apart by {d:.6}", if gpu { "graphics card" } else { "processor" });
                assert!(d < 5e-3, "{file}: the answers differ by {d}");
            }
            compared += 1;
        }
        assert!(compared > 0, "no models in {}", dir.display());
        set_use_gpu(true);
        if let Some((w0, p0)) = words_before {
            let c = clip(&dir).unwrap();
            let like = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>();
            let (w, p) = (like(&w0, &c.words("a red car at night").unwrap()), like(&p0, &c.picture(&pic).unwrap()));
            println!("picture model: the same words {w:.5}, the same picture {p:.5} alike (1 = the same)");
            assert!(p > 0.9999 && w > 0.98);
        }
        // A model the GPU can't run stays where it is: it isn't loaded again at every use.
        if !directml {
            GPU_READY.store(true, Ordering::Release);
            let path = dir.join(models.iter().map(|m| m.0).find(|f| dir.join(f).exists()).unwrap());
            let n = load(&path, "test", || bail!("ONNX Runtime should run it")).unwrap();
            assert!(n.wanted == Place::Gpu && !n.misplaced(), "tried on the GPU, runs on the processor, and that is its place");
            assert!(!placed().iter().any(|p| p.what == "test" && p.gpu));
            GPU_READY.store(false, Ordering::Release);
            assert!(n.misplaced(), "no longer the GPU's turn");
        }
    }
}
