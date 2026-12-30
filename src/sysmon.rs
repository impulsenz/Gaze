//! System monitor: CPU, RAM and GPU usage sampled every second, with
//! history (fine-grained for 6 hours, per-minute for 30 days; the per-minute
//! history is saved to disk so it survives restarts).

use crate::sync::MutexExt;
use serde::Serialize;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use sysinfo::{ProcessesToUpdate, System};
use tracing::{info, warn};

const FINE_SECS: i64 = 1;
const FINE_KEEP: usize = 6 * 3600 / FINE_SECS as usize;
const MINUTE_KEEP: usize = 30 * 24 * 60;
/// A GPU reading stands for this long when the next ones don't come.
const GPU_HOLD: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, Serialize, Default)]
pub struct Sample {
    /// Unix time (seconds).
    pub t: i64,
    /// Whole-system CPU %.
    pub cpu: f32,
    /// CPU % used by the NVR and its ffmpeg processes (of the whole machine).
    pub nvr_cpu: f32,
    /// RAM in use, %.
    pub ram: f32,
    /// RAM used by the NVR and its ffmpeg processes, % of the computer's RAM.
    pub nvr_ram: f32,
    /// GPU utilisation %, if a GPU can be read.
    pub gpu: Option<f32>,
    /// GPU memory in use, %.
    pub gpu_mem: Option<f32>,
    /// Network traffic of the whole computer, bytes per second (in, out).
    pub net_in: f32,
    pub net_out: f32,
    /// Of that, what the backup sent.
    pub net_backup: f32,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct Current {
    pub sample: Sample,
    pub cpu_name: String,
    pub cores: usize,
    pub ram_used: u64,
    pub ram_total: u64,
    /// Bytes of RAM used by the NVR and its ffmpeg processes.
    pub nvr_ram_used: u64,
    pub gpu_name: Option<String>,
    pub gpu_temp: Option<f32>,
    /// How the GPU is read, e.g. "nvidia-smi".
    pub gpu_source: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct Point {
    pub t: i64,
    pub cpu: f32,
    pub cpu_max: f32,
    pub nvr_cpu: f32,
    pub ram: f32,
    pub nvr_ram: f32,
    pub gpu: Option<f32>,
    pub gpu_max: Option<f32>,
    pub gpu_mem: Option<f32>,
    /// Network traffic, bytes per second (averages).
    pub net_in: f32,
    pub net_out: f32,
    /// Of that, what the backup sent.
    pub net_backup: f32,
    /// No readings for this time (GAZE wasn't running, or the computer was off).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub gap: bool,
}

pub struct Monitor {
    fine: Mutex<VecDeque<Sample>>,
    minutes: Mutex<VecDeque<Point>>,
    current: Mutex<Current>,
    file: PathBuf,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum GpuSource {
    NvidiaSmi,
    WindowsCounters,
    None,
}

impl std::fmt::Display for GpuSource {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(match self {
            GpuSource::NvidiaSmi => "from nvidia-smi",
            GpuSource::WindowsCounters => "from Windows' counters",
            GpuSource::None => "none (neither nvidia-smi nor Windows' counters answer)",
        })
    }
}

#[derive(Clone)]
struct GpuReading {
    util: f32,
    mem: Option<f32>,
    name: Option<String>,
    temp: Option<f32>,
}

impl Monitor {
    pub fn new(data_dir: &std::path::Path) -> Self {
        let file = data_dir.join("system-history.csv");
        let minutes = load_history(&file);
        Self { fine: Mutex::new(VecDeque::new()), minutes: Mutex::new(minutes), current: Mutex::new(Current::default()), file }
    }

    /// Processor, GAZE's share of it, memory and graphics card over the last `seconds`, in %. (One reading of a second or
    /// two jumps about too much to act on.)
    pub fn average(&self, seconds: i64) -> Option<(f32, f32, f32, Option<f32>)> {
        let fine = self.fine.locked();
        let from = fine.back()?.t - seconds;
        let v: Vec<&Sample> = fine.iter().rev().take_while(|s| s.t > from).collect();
        let mean = |f: &dyn Fn(&Sample) -> f32| v.iter().map(|s| f(s)).sum::<f32>() / v.len() as f32;
        let gpu: Vec<f32> = v.iter().filter_map(|s| s.gpu).collect();
        Some((mean(&|s| s.cpu), mean(&|s| s.nvr_cpu), mean(&|s| s.ram), (!gpu.is_empty()).then(|| gpu.iter().sum::<f32>() / gpu.len() as f32)))
    }

    pub fn current(&self) -> Current {
        self.current.locked().clone()
    }

    /// History for the last `seconds`, reduced to at most `points` points.
    pub fn history(&self, seconds: i64, points: usize) -> Vec<Point> {
        let now = crate::clock::Utc::now().timestamp();
        let from = now - seconds;
        // The fine samples (every 5 s) are only kept since GAZE started:
        // before them, the per-minute history (kept on disk) fills in.
        let fine: Vec<Point> = if seconds <= 6 * 3600 {
            self.fine
                .locked()
                .iter()
                .filter(|s| s.t >= from)
                .map(|s| Point {
                    t: s.t,
                    cpu: s.cpu,
                    cpu_max: s.cpu,
                    nvr_cpu: s.nvr_cpu,
                    ram: s.ram,
                    nvr_ram: s.nvr_ram,
                    gpu: s.gpu,
                    gpu_max: s.gpu,
                    gpu_mem: s.gpu_mem,
                    net_in: s.net_in,
                    net_out: s.net_out,
                    net_backup: s.net_backup,
                    gap: false,
                })
                .collect()
        } else {
            Vec::new()
        };
        let until = fine.first().map(|p| p.t).unwrap_or(i64::MAX);
        let mut raw: Vec<Point> = self.minutes.locked().iter().filter(|p| p.t >= from && p.t < until).copied().collect();
        raw.extend(fine);
        bucketize(&raw, from, now, points, 60)
    }

    /// Sampling loop; runs for the life of the program.
    pub async fn run(self: std::sync::Arc<Self>) {
        let mut sys = match System::new() {
            Ok(s) => s,
            Err(e) => {
                warn!("system monitor unavailable: {e}");
                return;
            }
        };
        sys.refresh_cpu_all();
        let pid = sysinfo::get_current_pid().ok();
        // Where GPU readings come from, found again while there are none: a
        // GPU reader that isn't ready when GAZE starts (a service starting
        // at boot before the graphics driver, nvidia-smi or the Windows
        // counters answering slowly), or that stops answering later, would
        // otherwise leave the GPU unread ("–") until GAZE restarts.
        let gpu = std::sync::Arc::new(Mutex::new((detect_gpu().await, std::time::Instant::now())));
        info!("system monitor: graphics card readings: {}", gpu.locked().0);
        tokio::spawn(redetect_gpu(gpu.clone()));
        let mut tick = tokio::time::interval(Duration::from_secs(FINE_SECS as u64));
        // The card's real name (Windows counters only say "GPU").
        let card_name = windows_gpu_name().await;
        let mut minute: Vec<Sample> = Vec::new();
        let mut held_gpu: Option<(std::time::Instant, GpuReading)> = None;
        // Network traffic: what every network adapter (not the computer
        // talking to itself) sent and received since the last reading.
        // (None where the network counters can't be read: shown as 0.)
        let mut nets = sysinfo::Networks::new_with_refreshed_list().ok();
        let mut net_at = std::time::Instant::now();
        let mut backup = BackupShare::default();
        let mut own = OwnShare::default();
        // Windows: the adapters' own byte counters, as they were.
        #[cfg(windows)]
        let mut win_net: Option<Vec<Adapter>> = None;
        loop {
            tick.tick().await;
            if let Some(n) = nets.as_mut() {
                n.refresh(true);
            }
            let secs = net_at.elapsed().as_secs_f32().max(0.2);
            net_at = std::time::Instant::now();
            let (mut rx, mut tx) = (0u64, 0u64);
            for (name, n) in nets.iter().flat_map(|n| n.iter()) {
                if is_loopback(&name.to_string_lossy()) {
                    continue;
                }
                rx += n.received();
                tx += n.transmitted();
            }
            #[cfg(windows)]
            if let Some(now) = win_adapters() {
                if let Some(was) = &win_net {
                    (rx, tx) = moved(was, &now);
                }
                win_net = Some(now);
            }
            let sent = crate::cloud::SENT.load(Ordering::Relaxed);
            let ours = (RECEIVED.load(Ordering::Relaxed), SERVED.load(Ordering::Relaxed) + sent);
            let counted = rx;
            let ((rx, tx), say) = own.at_least((rx, tx), ours, secs);
            if say {
                #[cfg(windows)]
                let adapters = format!("{:?}", win_net.as_deref().unwrap_or_default());
                #[cfg(not(windows))]
                let adapters = "";
                warn!(
                    detail = %adapters,
                    "network traffic: Windows counts less than GAZE receives from its cameras ({:.0} of {:.0} kB/s): this computer's network adapter doesn't count it (seen with VirtIO on virtual machines). GAZE's own traffic is shown",
                    counted as f32 / secs / 1000.0,
                    rx as f32 / secs / 1000.0
                );
            }
            sys.refresh_cpu_usage();
            sys.refresh_memory();
            sys.refresh_processes(ProcessesToUpdate::All, true);
            let cores = sys.cpus().len().max(1);
            let mut nvr = 0.0f32;
            let mut nvr_mem = 0u64;
            let mut programs = 0u32;
            if let Some(pid) = pid {
                for (p_pid, p) in sys.processes() {
                    if *p_pid == pid || p.parent() == Some(pid) {
                        nvr += p.cpu_usage();
                        nvr_mem += p.memory();
                        programs += (*p_pid != pid) as u32;
                    }
                }
            }
            let source = gpu.locked().0;
            let mut last_gpu = read_gpu(source).await;
            if let Some(g) = &last_gpu {
                gpu.locked().1 = std::time::Instant::now();
                held_gpu = Some((std::time::Instant::now(), g.clone()));
            } else if let Some((at, g)) = &held_gpu
                && at.elapsed() < GPU_HOLD
            {
                // A moment without a reading (the Windows counter program
                // is restarted every minute and takes a few seconds to
                // answer): the last one stands, rather than "–" and a hole
                // in the graph.
                last_gpu = Some(g.clone());
            }
            let total = sys.total_memory().max(1);
            // Windows' Task Manager shows "% Processor Utility" (it counts
            // turbo clock speeds), which can differ a lot from plain busy
            // time: use the same figure, and scale the NVR's share to match.
            let mut cpu = sys.global_cpu_usage();
            let mut nvr_cpu = nvr / cores as f32;
            if let Some(u) = cpu_utility().await {
                if cpu > 0.5 {
                    nvr_cpu *= u / cpu;
                }
                cpu = u;
            }
            let s = Sample {
                t: crate::clock::Utc::now().timestamp(),
                cpu: cpu.min(100.0),
                nvr_cpu: nvr_cpu.min(100.0),
                ram: sys.used_memory() as f32 * 100.0 / total as f32,
                nvr_ram: (nvr_mem as f32 * 100.0 / total as f32).min(100.0),
                gpu: last_gpu.as_ref().map(|g| g.util),
                gpu_mem: last_gpu.as_ref().and_then(|g| g.mem),
                net_in: rx as f32 / secs,
                net_out: tx as f32 / secs,
                net_backup: backup.share(sent, tx, secs) as f32 / secs,
            };
            crate::load::update(s.cpu, s.gpu);
            crate::load::update_memory(s.ram, nvr_mem, programs);
            *self.current.locked() = Current {
                sample: s,
                cpu_name: sys.cpus().first().map(|c| c.brand().trim().to_string()).unwrap_or_default(),
                cores,
                ram_used: sys.used_memory(),
                ram_total: total,
                nvr_ram_used: nvr_mem,
                gpu_name: card_name.clone().or_else(|| last_gpu.as_ref().and_then(|g| g.name.clone())),
                gpu_temp: last_gpu.as_ref().and_then(|g| g.temp),
                gpu_source: (source != GpuSource::None).then(|| format!("{source:?}")),
            };
            {
                let mut f = self.fine.locked();
                f.push_back(s);
                while f.len() > FINE_KEEP {
                    f.pop_front();
                }
            }
            minute.push(s);
            if minute.len() >= (60 / FINE_SECS) as usize {
                let p = aggregate(&minute);
                minute.clear();
                {
                    let mut m = self.minutes.locked();
                    m.push_back(p);
                    while m.len() > MINUTE_KEEP {
                        m.pop_front();
                    }
                }
                self.append(&p);
            }
        }
    }

    fn append(&self, p: &Point) {
        let line = format!(
            "{},{:.1},{:.1},{:.1},{:.1},{},{},{},{:.2},{:.0},{:.0},{:.0}\n",
            p.t,
            p.cpu,
            p.cpu_max,
            p.nvr_cpu,
            p.ram,
            opt(p.gpu),
            opt(p.gpu_max),
            opt(p.gpu_mem),
            p.nvr_ram,
            p.net_in,
            p.net_out,
            p.net_backup
        );
        let _ = crate::sync::append(&self.file, line.as_bytes());
        // Keep the file from growing forever: rewrite it once a day.
        if p.t % 86_400 < 60 {
            let m = self.minutes.locked();
            let text: String = m
                .iter()
                .map(|p| {
                    format!(
                        "{},{:.1},{:.1},{:.1},{:.1},{},{},{},{:.2},{:.0},{:.0},{:.0}\n",
                        p.t,
                        p.cpu,
                        p.cpu_max,
                        p.nvr_cpu,
                        p.ram,
                        opt(p.gpu),
                        opt(p.gpu_max),
                        opt(p.gpu_mem),
                        p.nvr_ram,
                        p.net_in,
                        p.net_out,
                        p.net_backup
                    )
                })
                .collect();
            let _ = crate::sync::write(&self.file, text);
        }
    }
}

/// The part of the network traffic that is the backup's. What GAZE hands to Windows goes out a little later: it counts as
/// it goes out, so the backup's line is never above the one for everything sent.
#[derive(Default)]
struct BackupShare {
    /// `cloud::SENT` as it was, and what was handed over but not seen going out yet.
    was: u64,
    owed: u64,
    quiet: f32,
}

impl BackupShare {
    /// `sent`: handed over since GAZE started; `out`: everything that went out in these seconds.
    fn share(&mut self, sent: u64, out: u64, secs: f32) -> u64 {
        let new = sent.saturating_sub(self.was);
        self.was = sent;
        self.owed += new;
        self.quiet = if new > 0 { 0.0 } else { self.quiet + secs };
        // (What still hasn't gone out by then never will: a broken connection.)
        if self.quiet > 10.0 {
            self.owed = 0;
        }
        let share = self.owed.min(out);
        self.owed -= share;
        share
    }
}

/// Bytes GAZE itself received from cameras, and sent to who looks at its page, over the network since it started
/// (`relay.rs`, `tls.rs`; backups count in `cloud::SENT`).
pub static RECEIVED: AtomicU64 = AtomicU64::new(0);
pub static SERVED: AtomicU64 = AtomicU64::new(0);

/// A network adapter as Windows lists it: what it is, and the bytes it counted so far.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone, PartialEq)]
struct Adapter {
    index: u32,
    kind: AdapterKind,
    name: String,
    rx: u64,
    tx: u64,
}

#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq)]
enum AdapterKind {
    /// A real one, or a virtual machine's (VirtIO, Hyper-V, VMware).
    Device,
    /// One Windows doesn't call a device: a VPN, a bridge, some virtual ones.
    Other,
    /// A filter layer on an adapter: it counts the adapter's bytes again.
    Layer,
}

/// The bytes that came in and went out between two looks at the adapters. The devices' together, or what one of the
/// others counted if that is more: on some virtual machines (Proxmox) the adapter itself counts nothing, or isn't
/// called a device. (An adapter that wasn't there before, or was restarted, begins at 0.)
#[cfg_attr(not(windows), allow(dead_code))]
fn moved(was: &[Adapter], now: &[Adapter]) -> (u64, u64) {
    let (mut devices, mut others) = ((0, 0), (0, 0));
    for a in now {
        let Some(b) = was.iter().find(|b| b.index == a.index) else { continue };
        let (rx, tx) = (a.rx.saturating_sub(b.rx), a.tx.saturating_sub(b.tx));
        match a.kind {
            AdapterKind::Device => devices = (devices.0 + rx, devices.1 + tx),
            _ => others = (rx.max(others.0), tx.max(others.1)),
        }
    }
    (devices.0.max(others.0), devices.1.max(others.1))
}

/// Windows: every adapter that is up, without loopback and tunnels, with its byte counters. sysinfo's own list guesses
/// at this and can leave a virtual machine's adapter out. None if Windows can't list them.
#[cfg(windows)]
fn win_adapters() -> Option<Vec<Adapter>> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_TABLE2};
    const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;
    const IF_TYPE_TUNNEL: u32 = 131;
    const OPER_UP: i32 = 1;
    let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    // SAFETY: GetIfTable2 fills `table` with a block of NumEntries rows that
    // stays valid until FreeMibTable, which is called once below.
    unsafe {
        if GetIfTable2(&mut table) != 0 || table.is_null() {
            return None;
        }
        let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize);
        let all = rows
            .iter()
            .filter(|r| r.OperStatus == OPER_UP && r.Type != IF_TYPE_SOFTWARE_LOOPBACK && r.Type != IF_TYPE_TUNNEL)
            .map(|r| {
                let flags = r.InterfaceAndOperStatusFlags._bitfield;
                let len = r.Description.iter().position(|c| *c == 0).unwrap_or(r.Description.len());
                Adapter {
                    index: r.InterfaceIndex,
                    kind: match flags {
                        f if f & 2 != 0 => AdapterKind::Layer,
                        f if f & 1 != 0 => AdapterKind::Device,
                        _ => AdapterKind::Other,
                    },
                    name: String::from_utf16_lossy(&r.Description[..len]),
                    rx: r.InOctets,
                    tx: r.OutOctets,
                }
            })
            .collect();
        FreeMibTable(table as *const _);
        Some(all)
    }
}

/// GAZE's own traffic since the last look: never more than the computer's, so the least that the computer's can be. That
/// is what is shown where the adapter's driver doesn't count.
#[derive(Default)]
struct OwnShare {
    rx: u64,
    tx: u64,
    /// Seconds in a row that Windows counted less than half of what GAZE received.
    short: f32,
    told: bool,
}

impl OwnShare {
    /// `rx`, `tx`: as the adapters counted. `own`: GAZE's own totals. Also: say (once) that the adapters don't count?
    fn at_least(&mut self, (rx, tx): (u64, u64), own: (u64, u64), secs: f32) -> ((u64, u64), bool) {
        let (r, t) = (own.0.saturating_sub(self.rx), own.1.saturating_sub(self.tx));
        (self.rx, self.tx) = own;
        self.short = if r as f32 > 10_000.0 * secs && rx < r / 2 { self.short + secs } else { 0.0 };
        let say = self.short > 60.0 && !self.told;
        self.told |= say;
        ((rx.max(r), tx.max(t)), say)
    }
}

/// The computer talking to itself (not network traffic).
fn is_loopback(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n == "lo" || n.starts_with("lo0") || n.contains("loopback")
}

fn opt(v: Option<f32>) -> String {
    v.map(|x| format!("{x:.1}")).unwrap_or_default()
}

fn load_history(file: &std::path::Path) -> VecDeque<Point> {
    let cutoff = crate::clock::Utc::now().timestamp() - (MINUTE_KEEP as i64) * 60;
    let Ok(text) = std::fs::read_to_string(file) else {
        return VecDeque::new();
    };
    text.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split(',').collect();
            if f.len() < 8 {
                return None;
            }
            let num = |s: &str| s.parse::<f32>().ok();
            Some(Point {
                t: f[0].parse().ok()?,
                cpu: num(f[1])?,
                cpu_max: num(f[2])?,
                nvr_cpu: num(f[3])?,
                ram: num(f[4])?,
                nvr_ram: f.get(8).and_then(|x| num(x)).unwrap_or(0.0),
                gpu: num(f[5]),
                gpu_max: num(f[6]),
                gpu_mem: num(f[7]),
                // (Not in history from before 1.0.)
                net_in: f.get(9).and_then(|x| num(x)).unwrap_or(0.0),
                net_out: f.get(10).and_then(|x| num(x)).unwrap_or(0.0),
                net_backup: f.get(11).and_then(|x| num(x)).unwrap_or(0.0),
                gap: false,
            })
        })
        .filter(|p| p.t >= cutoff)
        .collect()
}

fn aggregate(s: &[Sample]) -> Point {
    let n = s.len().max(1) as f32;
    let avg = |f: &dyn Fn(&Sample) -> f32| s.iter().map(f).sum::<f32>() / n;
    let gpus: Vec<f32> = s.iter().filter_map(|x| x.gpu).collect();
    let mems: Vec<f32> = s.iter().filter_map(|x| x.gpu_mem).collect();
    Point {
        t: s.last().map(|x| x.t).unwrap_or(0),
        cpu: avg(&|x| x.cpu),
        cpu_max: s.iter().map(|x| x.cpu).fold(0.0, f32::max),
        nvr_cpu: avg(&|x| x.nvr_cpu),
        ram: avg(&|x| x.ram),
        nvr_ram: avg(&|x| x.nvr_ram),
        gpu: (!gpus.is_empty()).then(|| gpus.iter().sum::<f32>() / gpus.len() as f32),
        gpu_max: gpus.iter().copied().reduce(f32::max),
        gpu_mem: (!mems.is_empty()).then(|| mems.iter().sum::<f32>() / mems.len() as f32),
        net_in: avg(&|x| x.net_in),
        net_out: avg(&|x| x.net_out),
        net_backup: avg(&|x| x.net_backup),
        gap: false,
    }
}

/// Group samples into equal time buckets from `from` to `now` (averages and
/// peaks). A bucket without data takes the reading next to it when that's
/// within `step` seconds (per-minute history in buckets smaller than a
/// minute); otherwise it's a gap (GAZE not running, computer off), drawn as
/// a break rather than as 0 %.
fn bucketize(raw: &[Point], from: i64, now: i64, points: usize, step: i64) -> Vec<Point> {
    let span = (now - from).max(1);
    let width = (span / points.max(1) as i64).max(1);
    let n = (span / width).max(1) as usize;
    let has_gpu = raw.iter().any(|p| p.gpu.is_some());
    let mut buckets: Vec<Vec<&Point>> = vec![Vec::new(); n];
    for p in raw {
        let i = ((p.t - from) / width).clamp(0, n as i64 - 1) as usize;
        buckets[i].push(p);
    }
    // Empty buckets close to a reading (within `step`): that reading.
    let reach = (step / width) as usize;
    let filled: Vec<usize> = (0..n).filter(|&i| !buckets[i].is_empty()).collect();
    for i in 0..n {
        if buckets[i].is_empty()
            && let Some(&j) = filled.iter().min_by_key(|&&j| j.abs_diff(i))
            && j.abs_diff(i) <= reach
        {
            buckets[i] = buckets[j].clone();
        }
    }
    buckets
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let t = from + (i as i64 + 1) * width;
            if c.is_empty() {
                let zero = has_gpu.then_some(0.0);
                return Point {
                    t,
                    cpu: 0.0,
                    cpu_max: 0.0,
                    nvr_cpu: 0.0,
                    ram: 0.0,
                    nvr_ram: 0.0,
                    gpu: zero,
                    gpu_max: zero,
                    gpu_mem: zero,
                    net_in: 0.0,
                    net_out: 0.0,
                    net_backup: 0.0,
                    gap: true,
                };
            }
            let k = c.len() as f32;
            let gpus: Vec<f32> = c.iter().filter_map(|p| p.gpu).collect();
            Point {
                t,
                cpu: c.iter().map(|p| p.cpu).sum::<f32>() / k,
                cpu_max: c.iter().map(|p| p.cpu_max).fold(0.0, f32::max),
                nvr_cpu: c.iter().map(|p| p.nvr_cpu).sum::<f32>() / k,
                ram: c.iter().map(|p| p.ram).sum::<f32>() / k,
                nvr_ram: c.iter().map(|p| p.nvr_ram).sum::<f32>() / k,
                // (No reading in this stretch: none, so the graph shows a break, not an idle GPU.)
                gpu: (!gpus.is_empty()).then(|| gpus.iter().sum::<f32>() / gpus.len() as f32),
                gpu_max: c.iter().filter_map(|p| p.gpu_max).reduce(f32::max),
                gpu_mem: c.iter().filter_map(|p| p.gpu_mem).reduce(f32::max),
                net_in: c.iter().map(|p| p.net_in).sum::<f32>() / k,
                net_out: c.iter().map(|p| p.net_out).sum::<f32>() / k,
                net_backup: c.iter().map(|p| p.net_backup).sum::<f32>() / k,
                gap: false,
            }
        })
        .collect()
}

/// A counter program kept running, printing a reading every second
/// (typeperf, nvidia-smi): starting one for every reading cost CPU time
/// that then showed up in the very reading (CPU looked busier than Task
/// Manager said). Its column header line and latest line are kept.
struct Stream {
    header: Option<String>,
    last: Option<(std::time::Instant, String)>,
    /// The last few lines (nvidia-smi prints one per graphics card each second).
    recent: VecDeque<(std::time::Instant, String)>,
    /// When a reading was last asked for: a counter program nobody reads
    /// any more (another GPU reader took over) is stopped.
    read_at: std::time::Instant,
}

impl Default for Stream {
    fn default() -> Self {
        Self { header: None, last: None, recent: VecDeque::new(), read_at: std::time::Instant::now() }
    }
}

/// A counter program unread this long is stopped (and started again if asked for).
const STREAM_UNUSED: Duration = Duration::from_secs(120);

type StreamRef = std::sync::Arc<Mutex<Stream>>;

fn stream(name: &'static str, cmd: &'static str, args: Vec<String>, restart_every: Option<Duration>) -> StreamRef {
    let st: StreamRef = Default::default();
    let out = st.clone();
    tokio::spawn(async move {
        use tokio::io::AsyncBufReadExt;
        loop {
            if st.locked().read_at.elapsed() > STREAM_UNUSED {
                if let Some(m) = STREAMS.get() {
                    m.locked().remove(name);
                }
                info!("system monitor: {cmd} stopped (no longer read)");
                return;
            }
            let mut c = crate::load::cmd(cmd);
            c.args(&args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
            let Ok((mut child, said)) = crate::ran::start(&mut c, "system monitor") else {
                tokio::time::sleep(Duration::from_secs(30)).await;
                continue;
            };
            said.listen(child.stderr.take());
            let Some(stdout) = child.stdout.take() else { continue };
            let mut enough = false;
            let mut lines = tokio::io::BufReader::new(stdout).lines();
            let started = std::time::Instant::now();
            let mut first_quoted = true;
            while let Ok(Ok(Some(l))) = tokio::time::timeout(Duration::from_secs(10), lines.next_line()).await {
                let l = l.trim().to_string();
                if l.is_empty() {
                    continue;
                }
                let mut s = st.locked();
                // typeperf: the first quoted line names the columns.
                if l.starts_with('"') && first_quoted {
                    first_quoted = false;
                    s.header = Some(l);
                    continue;
                }
                s.recent.push_back((std::time::Instant::now(), l.clone()));
                while s.recent.len() > 16 {
                    s.recent.pop_front();
                }
                s.last = Some((std::time::Instant::now(), l));
                let unused = s.read_at.elapsed() > STREAM_UNUSED;
                drop(s);
                if unused || restart_every.is_some_and(|d| started.elapsed() > d) {
                    enough = true;
                    break;
                }
            }
            if enough {
                let _ = child.kill().await;
            } else {
                said.over(&mut child).await;
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
    out
}

/// The latest reading of a stream (header and line together, as one
/// sample's output), if it's recent.
fn latest(s: &StreamRef) -> Option<String> {
    let mut s = s.locked();
    s.read_at = std::time::Instant::now();
    let (at, l) = s.last.as_ref()?;
    if at.elapsed() > Duration::from_secs(5) {
        return None;
    }
    Some(match &s.header {
        Some(h) => format!("{h}\n{l}"),
        None => l.clone(),
    })
}

/// The lines a stream printed in the last `within` (newest last).
fn recent_lines(s: &StreamRef, within: Duration) -> Option<String> {
    let mut s = s.locked();
    s.read_at = std::time::Instant::now();
    let lines: Vec<&str> = s.recent.iter().filter(|(at, _)| at.elapsed() <= within).map(|(_, l)| l.as_str()).collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

static STREAMS: std::sync::OnceLock<Mutex<std::collections::HashMap<&'static str, StreamRef>>> = std::sync::OnceLock::new();

fn named_stream(name: &'static str, cmd: &'static str, args: &[&str], restart_every: Option<Duration>) -> StreamRef {
    let mut m = STREAMS.get_or_init(Default::default).locked();
    m.entry(name).or_insert_with(|| stream(name, cmd, args.iter().map(|a| a.to_string()).collect(), restart_every)).clone()
}

async fn run_cmd(cmd: &str, args: &[&str], secs: u64) -> Option<String> {
    let out = tokio::time::timeout(Duration::from_secs(secs), crate::load::cmd(cmd).args(args).stdin(Stdio::null()).kill_on_drop(true).output()).await;
    // (Asked again and again: only said when it is another answer than before. Most computers have no nvidia-smi.)
    let (answer, how) = match out {
        Err(_) => (None, format!("no answer for {secs} s")),
        Ok(Err(e)) => (None, format!("couldn't be started: {e}")),
        Ok(Ok(o)) if o.status.success() => (Some(String::from_utf8_lossy(&o.stdout).into_owned()), "answers".to_string()),
        Ok(Ok(o)) => (None, format!("{}: {} {}", crate::ran::ended(o.status), String::from_utf8_lossy(&o.stderr).trim(), String::from_utf8_lossy(&o.stdout).trim())),
    };
    if crate::logs::changed(&format!("{cmd} {}", args.join(" ")), &how) {
        tracing::debug!("system monitor: {cmd} {how}");
    }
    answer
}

const NVSMI_ARGS: &[&str] = &["--query-gpu=name,utilization.gpu,memory.used,memory.total,temperature.gpu", "--format=csv,noheader,nounits"];

async fn detect_gpu() -> GpuSource {
    // (Only when its answer can be read: a card that answers "[N/A]" isn't a reading.)
    if run_cmd("nvidia-smi", NVSMI_ARGS, 10).await.is_some_and(|t| parse_nvidia_smi(&t).is_some()) {
        return GpuSource::NvidiaSmi;
    }
    if read_windows_counters().await.is_some() {
        return GpuSource::WindowsCounters;
    }
    GpuSource::None
}

/// Every minute while the GPU has given no reading for half a minute: look
/// for a way to read it again (it is logged when that changes).
async fn redetect_gpu(gpu: std::sync::Arc<Mutex<(GpuSource, std::time::Instant)>>) {
    let mut stalled = false;
    loop {
        tokio::time::sleep(Duration::from_secs(60)).await;
        let (was, seen) = *gpu.locked();
        if seen.elapsed() < Duration::from_secs(30) {
            if stalled {
                info!("system monitor: the graphics card's readings are back ({was})");
                stalled = false;
            }
            continue;
        }
        let now = detect_gpu().await;
        if now != was {
            info!("system monitor: graphics card readings now {now}; they were {was}");
            gpu.locked().0 = now;
        } else if was != GpuSource::None && !stalled {
            warn!("system monitor: no graphics card readings {was} for {} s; still trying", seen.elapsed().as_secs());
            stalled = true;
        }
    }
}

async fn read_gpu(source: GpuSource) -> Option<GpuReading> {
    match source {
        GpuSource::NvidiaSmi => {
            let mut a = NVSMI_ARGS.to_vec();
            a.extend(["-l", "1"]);
            let st = named_stream("nvsmi", "nvidia-smi", &a, None);
            // Every card's line of the last moment: the busiest one counts
            // (only the very last line was read, and with two cards that could
            // be the one answering "[N/A]": the reading came and went).
            parse_nvidia_smi(&recent_lines(&st, Duration::from_millis(2500))?)
        }
        GpuSource::WindowsCounters => {
            // (Restarted every minute: programs that started using the
            // graphics card since are counted from then.)
            let st = named_stream("gpuperf", "typeperf", &["\\GPU Engine(*)\\Utilization Percentage", "-si", "1"], Some(Duration::from_secs(60)));
            match latest(&st) {
                Some(t) => parse_typeperf(&t).map(|util| GpuReading { util, mem: None, name: Some("GPU".into()), temp: None }),
                None => None,
            }
        }
        GpuSource::None => None,
    }
}

/// The busiest readable card in `nvidia-smi --query-gpu=... --format=csv,noheader,nounits`
/// output (one line per card; a card answering "[N/A]" is skipped).
fn parse_nvidia_smi(text: &str) -> Option<GpuReading> {
    text.lines()
        .filter_map(|line| {
            let f: Vec<&str> = line.split(',').map(str::trim).collect();
            let num = |i: usize| f.get(i).and_then(|s| s.parse::<f32>().ok());
            let mem = match (num(2), num(3)) {
                (Some(u), Some(t)) if t > 0.0 => Some(u * 100.0 / t),
                _ => None,
            };
            Some(GpuReading { util: num(1)?, mem, name: f.first().map(|s| s.to_string()), temp: num(4) })
        })
        .reduce(|a, b| if b.util > a.util { b } else { a })
}

/// Windows: total CPU as Task Manager shows it ("% Processor Utility"),
/// read straight from Windows (by the counter's English name, so it works
/// on Windows in any language: through typeperf it could fail on some, and
/// the plain busy time read instead didn't match Task Manager).
#[cfg(windows)]
mod pdh {
    use crate::sync::MutexExt;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::System::Performance::*;

    pub static LAST: Mutex<Option<(Instant, f32)>> = Mutex::new(None);

    pub fn start() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            let _ = std::thread::Builder::new().name("cpu-counter".into()).spawn(run);
        });
    }

    fn run() {
        unsafe {
            let mut q: PDH_HQUERY = std::ptr::null_mut();
            if PdhOpenQueryW(std::ptr::null(), 0, &mut q) != 0 {
                tracing::warn!("CPU counter: can't open a query");
                return;
            }
            let path: Vec<u16> = "\\Processor Information(_Total)\\% Processor Utility\0".encode_utf16().collect();
            let mut c: PDH_HCOUNTER = std::ptr::null_mut();
            if PdhAddEnglishCounterW(q, path.as_ptr(), 0, &mut c) != 0 {
                tracing::warn!("CPU counter: % Processor Utility isn't available");
                return;
            }
            PdhCollectQueryData(q);
            loop {
                std::thread::sleep(Duration::from_secs(1));
                if PdhCollectQueryData(q) != 0 {
                    continue;
                }
                let mut v: PDH_FMT_COUNTERVALUE = std::mem::zeroed();
                // 0x8000: PDH_FMT_NOCAP100 (it can go over 100 with turbo).
                if PdhGetFormattedCounterValue(c, PDH_FMT_DOUBLE | 0x8000, std::ptr::null_mut(), &mut v) == 0 && v.CStatus <= 1 {
                    *LAST.locked() = Some((Instant::now(), v.Anonymous.doubleValue as f32));
                }
            }
        }
    }

    pub fn latest() -> Option<f32> {
        start();
        LAST.locked().filter(|(t, _)| t.elapsed() < Duration::from_secs(4)).map(|(_, v)| v)
    }
}

#[cfg(windows)]
async fn cpu_utility() -> Option<f32> {
    if let Some(v) = pdh::latest() {
        return Some(v.min(100.0));
    }
    let st = named_stream("cpuperf", "typeperf", &["\\Processor Information(_Total)\\% Processor Utility", "-si", "1"], None);
    parse_single_counter(&latest(&st)?).map(|v| v.min(100.0))
}

#[cfg(not(windows))]
async fn cpu_utility() -> Option<f32> {
    None
}

/// The value of a one-counter `typeperf -sc 1` output.
#[cfg_attr(not(windows), allow(dead_code))]
fn parse_single_counter(text: &str) -> Option<f32> {
    let data = text.lines().map(str::trim).filter(|l| l.starts_with('"')).nth(1)?;
    data.rsplit("\",\"").next()?.trim_matches('"').trim().parse().ok()
}

/// The graphics card's name (any vendor).
pub async fn windows_gpu_name() -> Option<String> {
    let text = run_cmd("powershell", &["-NoProfile", "-Command", "(Get-CimInstance Win32_VideoController | Select-Object -ExpandProperty Name) -join ' + '"], 20).await?;
    let n = text.trim().to_string();
    (!n.is_empty()).then_some(n)
}

/// Windows "GPU Engine" performance counters (works for any GPU vendor):
/// utilisation of the busiest engine type, as Task Manager shows it.
async fn read_windows_counters() -> Option<GpuReading> {
    let text = run_cmd("typeperf", &["\\GPU Engine(*)\\Utilization Percentage", "-sc", "1"], 30).await?;
    let util = parse_typeperf(&text)?;
    Some(GpuReading { util, mem: None, name: Some("GPU".into()), temp: None })
}

fn parse_typeperf(text: &str) -> Option<f32> {
    let mut lines = text.lines().map(str::trim).filter(|l| l.starts_with('"'));
    let header = lines.next()?;
    let data = lines.next()?;
    let split = |l: &str| l.split("\",\"").map(|s| s.trim_matches('"').to_string()).collect::<Vec<_>>();
    let (h, d) = (split(header), split(data));
    // One counter per process and engine: add up the processes using each
    // engine ("luid_…_phys_…_eng_N_engtype_X"), then the busiest engine is
    // the GPU's usage (as Task Manager shows it). Engines of the same type
    // on other adapters or with another number are separate: adding them
    // together (as before) made a mostly idle GPU look 100% busy.
    let mut per_engine: std::collections::HashMap<String, f32> = std::collections::HashMap::new();
    for (name, val) in h.iter().zip(d.iter()).skip(1) {
        let Some(inst) = name.split("GPU Engine(").nth(1) else {
            continue;
        };
        let inst = inst.split(')').next().unwrap_or(inst);
        // Drop the process part ("pid_1234_").
        let engine = inst.split_once("_luid_").map(|(_, e)| e).unwrap_or(inst).to_string();
        let v: f32 = val.trim().parse().unwrap_or(0.0);
        *per_engine.entry(engine).or_default() += v;
    }
    per_engine.values().copied().reduce(f32::max).map(|v| v.min(100.0))
}

/// Free and total bytes of the disk holding `path` (works for network shares too).
pub fn disk_space(path: &std::path::Path) -> Option<(u64, u64)> {
    let mut p = path.to_path_buf();
    // The folder may not exist yet: use the nearest existing parent — but
    // never another disk: a network share (NAS) that can't be reached
    // right now has no free space to tell (falling back to this computer's
    // own disk made the clean-up judge the NAS by the wrong disk).
    while !p.exists() {
        if !p.pop() {
            p = PathBuf::from(".");
            break;
        }
        if p.as_os_str().is_empty() {
            p = PathBuf::from(".");
            break;
        }
        if p.parent().is_none() && !p.exists() {
            return None;
        }
    }
    match fs4::statvfs(&p) {
        Ok(s) => Some((s.available_space(), s.total_space())),
        Err(e) => {
            warn!("cannot read disk space for {}: {e}", p.display());
            None
        }
    }
}

/// Which disk a folder is on (its nearest folder that exists, as `disk_space` measures): the drive, the folder in which
/// another disk is mounted, or the network share (a mapped drive letter and the share's own path count as two). None
/// when it can't be told.
pub fn disk_id(path: &std::path::Path) -> Option<String> {
    let path = std::path::absolute(path).ok()?;
    let p = path.ancestors().find(|a| a.exists())?;
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let name: Vec<u16> = p.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut root = vec![0u16; name.len() + 2];
        let ok = unsafe { windows_sys::Win32::Storage::FileSystem::GetVolumePathNameW(name.as_ptr(), root.as_mut_ptr(), root.len() as u32) };
        let end = root.iter().position(|c| *c == 0)?;
        (ok != 0 && end > 0).then(|| String::from_utf16_lossy(&root[..end]).to_lowercase())
    }
    // (A Linux test machine: the device's number.)
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::MetadataExt;
        Some(format!("device {}", std::fs::metadata(p).ok()?.dev()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_traffic_is_found_where_the_adapter_does_not_count() {
        let a = |index, kind, rx, tx| Adapter { index, kind, name: String::new(), rx, tx };
        use AdapterKind::*;
        // An ordinary computer: two adapters, each with a layer that counts the same.
        let was = [a(1, Device, 100, 10), a(2, Device, 0, 0), a(3, Layer, 100, 10)];
        assert_eq!(moved(&was, &[a(1, Device, 1100, 60), a(2, Device, 500, 5), a(3, Layer, 1100, 60), a(4, Device, 9_999_999, 9)]), (1500, 55));
        // The adapter counts nothing, or isn't called a device while an idle one is.
        assert_eq!(moved(&[a(1, Device, 0, 0), a(3, Layer, 50, 5)], &[a(1, Device, 0, 0), a(3, Layer, 850, 25)]), (800, 20));
        assert_eq!(moved(&[a(1, Device, 0, 0), a(2, Other, 50, 5)], &[a(1, Device, 40, 0), a(2, Other, 850, 25)]), (800, 20));
        // Nothing counts at all: what GAZE itself received, and the log says so once.
        let mut own = OwnShare::default();
        assert_eq!(own.at_least((5_000_000, 70), (1_000_000, 50), 2.0), ((5_000_000, 70), false));
        let said: Vec<bool> = (2..60).map(|n| own.at_least((0, 0), (n * 1_000_000, 50 * n), 2.0)).inspect(|x| assert_eq!(x.0, (1_000_000, 50))).map(|x| x.1).collect();
        assert_eq!(said.iter().filter(|x| **x).count(), 1);
    }

    #[test]
    fn folders_on_one_disk_are_told_from_those_on_another() {
        let here = std::env::temp_dir();
        assert!(disk_id(&here).is_some());
        assert_eq!(disk_id(&here), disk_id(&here.join("not").join("there yet")));
    }

    #[test]
    fn parses_nvidia_smi() {
        let g = parse_nvidia_smi("NVIDIA GeForce RTX 3060, 37, 1024, 12288, 54\n").unwrap();
        assert_eq!(g.util, 37.0);
        assert_eq!(g.name.as_deref(), Some("NVIDIA GeForce RTX 3060"));
        assert!((g.mem.unwrap() - 8.33).abs() < 0.1);
        assert_eq!(g.temp, Some(54.0));
    }
    #[test]
    fn nvidia_smi_two_cards_busiest_readable_one_counts() {
        // A card answering [N/A] is skipped, whichever line comes last.
        let g = parse_nvidia_smi("NVIDIA GeForce RTX 3060, 37, 1024, 12288, 54\nNVIDIA T400, [N/A], 10, 2048, [N/A]\n").unwrap();
        assert_eq!(g.util, 37.0);
        let g = parse_nvidia_smi("A, 12, 1, 2, 30\nB, 64, 1, 2, 40\n").unwrap();
        assert_eq!((g.util, g.name.as_deref()), (64.0, Some("B")));
        assert!(parse_nvidia_smi("NVIDIA T400, [N/A], 10, 2048, [N/A]\n").is_none());
    }

    #[test]
    fn parses_single_counter() {
        let text = "\r\n\"(PDH-CSV 4.0)\",\"\\\\PC\\Processor Information(_Total)\\% Processor Utility\"\r\n\"11/10/2026 09:00:00.000\",\"37.5\"\r\nExiting, please wait...";
        assert_eq!(super::parse_single_counter(text), Some(37.5));
    }

    #[test]
    fn parses_typeperf() {
        let text = r#"
"(PDH-CSV 4.0)","\\PC\GPU Engine(pid_1_luid_0x0_phys_0_eng_0_engtype_3D)\Utilization Percentage","\\PC\GPU Engine(pid_2_luid_0x0_phys_0_eng_0_engtype_3D)\Utilization Percentage","\\PC\GPU Engine(pid_2_luid_0x0_phys_0_eng_3_engtype_VideoDecode)\Utilization Percentage"
"11/08/2026 06:35:39.686","12.5","20.0","41.0"
The command completed successfully."#;
        // The 3D engine is used by two processes (12.5 + 20): 41 is busiest.
        assert_eq!(parse_typeperf(text), Some(41.0));
        // Two video decoders and two adapters at 60 % each: 60 %, not 100 %.
        let two = r#"
"(PDH-CSV 4.0)","\\PC\GPU Engine(pid_9_luid_0x1_phys_0_eng_3_engtype_VideoDecode)\Utilization Percentage","\\PC\GPU Engine(pid_9_luid_0x1_phys_0_eng_4_engtype_VideoDecode)\Utilization Percentage","\\PC\GPU Engine(pid_9_luid_0x2_phys_0_eng_3_engtype_VideoDecode)\Utilization Percentage"
"11/08/2026 06:35:39.686","60","60","60"
"#;
        assert_eq!(parse_typeperf(two), Some(60.0));
    }

    #[test]
    fn buckets_with_peaks_and_gaps() {
        let p = |t: i64, cpu: f32| Point {
            t,
            cpu,
            cpu_max: cpu,
            nvr_cpu: 0.0,
            ram: 50.0,
            nvr_ram: 1.0,
            gpu: None,
            gpu_max: None,
            gpu_mem: None,
            net_in: 1000.0,
            net_out: 500.0,
            net_backup: 100.0,
            gap: false,
        };
        // Data in the first and last 10 s of a 40 s window; nothing in between.
        let raw = vec![p(1, 10.0), p(6, 30.0), p(31, 50.0), p(36, 70.0)];
        let b = bucketize(&raw, 0, 40, 4, 5);
        assert_eq!(b.len(), 4);
        assert_eq!((b[0].cpu, b[0].cpu_max), (20.0, 30.0));
        assert!(b[1].gap && b[2].gap); // no readings: a gap (not 0 %)
        assert_eq!(b[3].cpu_max, 70.0);
        // Per-minute readings in 10 s buckets: no gaps between them.
        let mins = vec![p(60, 10.0), p(120, 20.0), p(180, 30.0)];
        let b = bucketize(&mins, 60, 180, 12, 60);
        assert!(b.iter().all(|x| !x.gap));
    }

    #[test]
    fn the_backup_is_never_more_than_what_went_out() {
        let mut b = BackupShare::default();
        assert_eq!(b.share(0, 500, 1.0), 0);
        // 1000 handed over at once, 600 of all traffic a second: it goes out over two.
        assert_eq!([b.share(1000, 600, 1.0), b.share(1000, 600, 1.0), b.share(1000, 600, 1.0)], [600, 400, 0]);
        // The connection broke: the rest isn't put on what others send later.
        assert_eq!(b.share(9000, 100, 1.0), 100);
        assert_eq!(b.share(9000, 700, 11.0), 0);
    }

    #[test]
    fn disk_space_works() {
        let (free, total) = disk_space(&std::env::temp_dir().join("does/not/exist")).unwrap();
        assert!(total > 0 && free <= total);
    }

    #[test]
    fn history_from_before_network_readings_still_loads() {
        let f = std::env::temp_dir().join(format!("gaze-hist-{}.csv", std::process::id()));
        let now = crate::clock::Utc::now().timestamp();
        std::fs::write(
            &f,
            format!("{},10.0,20.0,5.0,40.0,,,,1.50\n{},10.0,20.0,5.0,40.0,,,,1.50,2048,1024\n{},10.0,20.0,5.0,40.0,,,,1.50,2048,1024,512\n", now - 120, now - 60, now),
        )
        .unwrap();
        let h = load_history(&f);
        let _ = std::fs::remove_file(&f);
        assert_eq!(h.len(), 3);
        assert_eq!((h[1].net_backup, h[2].net_backup), (0.0, 512.0));
        assert_eq!((h[0].net_in, h[0].net_out), (0.0, 0.0));
        assert_eq!((h[1].net_in, h[1].net_out), (2048.0, 1024.0));
        assert!(is_loopback("lo") && is_loopback("Loopback Pseudo-Interface 1") && !is_loopback("eth0"));
    }
}
