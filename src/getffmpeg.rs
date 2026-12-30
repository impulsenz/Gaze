//! ffmpeg comes with GAZE on Windows: when it isn't installed, GAZE starts
//! anyway and downloads it (a build with NVIDIA, Intel, AMD and DirectX
//! video support: github.com/BtbN/FFmpeg-Builds, GPL), puts it next to
//! itself, and restarts with it. An ffmpeg already there is used at once.
//! A download that fails is tried again until it works, and the page says so.

use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg_attr(not(windows), allow(dead_code))]
const BUILD: &str = "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl.zip";

/// The list of checksums BtbN publishes with each build (next to the zip).
#[cfg_attr(not(windows), allow(dead_code))]
const CHECKSUMS: &str = "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/checksums.sha256";

/// What a build's published checksum list says about a file.
#[derive(Debug, PartialEq)]
#[cfg_attr(not(windows), allow(dead_code))]
enum Listed {
    Matches,
    Differs,
    /// The list has no entry for the file.
    Absent,
}

/// Compare a file's checksum with a list in `sha256sum` format
/// ("<hash>  <file name>" per line).
#[cfg_attr(not(windows), allow(dead_code))]
fn in_listing(listing: &str, file: &str, got: &str) -> Listed {
    for line in listing.lines() {
        let mut p = line.split_whitespace();
        if let (Some(sum), Some(name)) = (p.next(), p.next())
            && name.trim_start_matches('*') == file
        {
            return if sum.eq_ignore_ascii_case(got) { Listed::Matches } else { Listed::Differs };
        }
    }
    Listed::Absent
}

/// ffmpeg is missing (and, on Windows, being fetched).
pub static MISSING: AtomicBool = AtomicBool::new(false);

/// Where GAZE keeps its own ffmpeg: a folder next to the program (or in
/// its data folder when that isn't writable).
pub fn own_dir(data_dir: &Path) -> PathBuf {
    let exe_dir = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf));
    match exe_dir {
        Some(d) if writable(&d) => d.join("ffmpeg"),
        _ => data_dir.join("ffmpeg"),
    }
}

fn writable(d: &Path) -> bool {
    let t = d.join(".gaze-write-test");
    let ok = std::fs::write(&t, b"x").is_ok();
    let _ = std::fs::remove_file(&t);
    ok
}

/// GAZE's own ffmpeg, if it's there.
pub fn own_ffmpeg(data_dir: &Path) -> Option<PathBuf> {
    let name = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    [own_dir(data_dir), data_dir.join("ffmpeg")].into_iter().map(|d| d.join(name)).find(|p| p.exists())
}

/// Download ffmpeg into GAZE's own folder; returns the path of ffmpeg.exe.
#[cfg_attr(not(windows), allow(dead_code))]
pub async fn fetch(data_dir: &Path) -> Result<PathBuf> {
    fetch_into(&own_dir(data_dir)).await
}

/// Download ffmpeg (and ffprobe) into `dir`, checked against the builder's checksum list; returns the path of
/// ffmpeg.exe. (Also used by the Windows test that checks this ffmpeg names recordings in UTC.)
#[cfg_attr(not(windows), allow(dead_code))]
pub async fn fetch_into(dir: &Path) -> Result<PathBuf> {
    if !cfg!(windows) {
        bail!("GAZE downloads ffmpeg on Windows only");
    }
    let dir = dir.to_path_buf();
    std::fs::create_dir_all(&dir)?;
    let zip = dir.join("ffmpeg-download.zip");
    crate::jobs::download("ffmpeg (needed to record and play video)", BUILD, &zip, 20_000_000).await?;
    verify_download(&zip).await?;
    let (z2, d2) = (zip.clone(), dir.clone());
    tokio::task::spawn_blocking(move || -> Result<()> {
        let mut a = zip::ZipArchive::new(std::fs::File::open(&z2)?).context("reading the ffmpeg download")?;
        let mut got = 0;
        for i in 0..a.len() {
            let mut f = a.by_index(i)?;
            let name = f.name()?.to_string();
            let base = name.rsplit('/').next().unwrap_or("").to_string();
            if name.contains("/bin/") && (base == "ffmpeg.exe" || base == "ffprobe.exe") {
                let out = d2.join(&base);
                let tmp = out.with_extension("part");
                std::io::copy(&mut f, &mut std::fs::File::create(&tmp)?)?;
                std::fs::rename(&tmp, &out)?;
                got += 1;
            }
        }
        anyhow::ensure!(got >= 1, "ffmpeg.exe wasn't in the download");
        Ok(())
    })
    .await??;
    let _ = std::fs::remove_file(&zip);
    Ok(dir.join("ffmpeg.exe"))
}

/// Check the download against the checksum list the builder publishes with it.
/// This catches a damaged or cut-off download (and a file swapped without the
/// list); it can't catch a build that was replaced together with its list,
/// because the URL is "latest" and so can't be pinned in the program (see
/// docs/TECH-DEBT.md X-1). A list that can't be read is no reason to leave
/// the computer without ffmpeg: it's logged and the download is used.
#[cfg_attr(not(windows), allow(dead_code))]
async fn verify_download(zip: &Path) -> Result<()> {
    let file = BUILD.rsplit('/').next().unwrap_or_default().to_string();
    let z = zip.to_path_buf();
    let got = tokio::task::spawn_blocking(move || crate::jobs::sha256_file(&z)).await??;
    // Twice if needed: the builder may have published a new build between our two requests.
    for attempt in 0..2 {
        let listing = match crate::jobs::download_client()?.get(CHECKSUMS).send().await.and_then(|r| r.error_for_status()) {
            Ok(r) => r.text().await.unwrap_or_default(),
            Err(e) => {
                tracing::warn!("ffmpeg: couldn't read the published checksums ({e}); using the download unchecked");
                return Ok(());
            }
        };
        match in_listing(&listing, &file, &got) {
            Listed::Matches => {
                tracing::info!("ffmpeg: the download matches the published checksum");
                return Ok(());
            }
            Listed::Absent => {
                tracing::warn!("ffmpeg: the published checksums don't list {file}; using the download unchecked");
                return Ok(());
            }
            Listed::Differs if attempt == 0 => tokio::time::sleep(std::time::Duration::from_secs(20)).await,
            Listed::Differs => {}
        }
    }
    let _ = std::fs::remove_file(zip);
    anyhow::bail!("the downloaded ffmpeg does not match its published checksum (it was damaged or changed); it was deleted and not used")
}

/// Why the last download failed, until one works (the page says it, with what to do).
static FAILED: Mutex<Option<String>> = Mutex::new(None);

/// For the page while ffmpeg is missing: why it couldn't be downloaded (nothing while the first try is on its way),
/// and the folder an ffmpeg.exe can be put in by hand.
pub fn trouble(data_dir: &Path) -> Option<serde_json::Value> {
    let why = FAILED.lock().unwrap().clone()?;
    Some(serde_json::json!({"why": why, "folder": own_dir(data_dir)}))
}

/// How long to wait after each failed download (the last one again and again).
#[cfg_attr(not(windows), allow(dead_code))]
const WAITS: [Duration; 3] = [Duration::from_secs(60), Duration::from_secs(300), Duration::from_secs(900)];

/// Get an ffmpeg, however long it takes (nothing records without it): `fetch` it again and again, and meanwhile take one
/// that somebody put in GAZE's folder (`by_hand`, looked at every `look`).
#[cfg_attr(not(windows), allow(dead_code))]
async fn get<F, G>(fetch: impl Fn() -> F, by_hand: impl Fn() -> G, waits: &[Duration], look: Duration) -> PathBuf
where
    F: Future<Output = Result<PathBuf>>,
    G: Future<Output = Option<PathBuf>>,
{
    let mut n = 0;
    loop {
        match fetch().await {
            Ok(p) => return p,
            Err(e) => {
                tracing::error!("couldn't download ffmpeg: {e:#} (nothing is recorded without it; trying again)");
                *FAILED.lock().unwrap() = Some(format!("{e:#}"));
            }
        }
        let again = Instant::now() + waits[n.min(waits.len() - 1)];
        n += 1;
        while Instant::now() < again {
            if let Some(p) = by_hand().await {
                tracing::info!("ffmpeg: found one in {}", p.display());
                return p;
            }
            tokio::time::sleep(look).await;
        }
    }
}

/// Started when ffmpeg is missing: get it, use it, restart.
#[cfg_attr(not(windows), allow(dead_code))]
pub async fn fetch_and_use(m: Arc<crate::manager::Manager>) {
    tracing::warn!("ffmpeg is missing: downloading it (about 200 MB)");
    let dir = m.data_dir.clone();
    // (One that runs: it may still be being copied.)
    let by_hand = || async {
        let p = own_ffmpeg(&dir)?;
        let out = crate::load::cmd(&p).arg("-version").output();
        matches!(tokio::time::timeout(Duration::from_secs(20), out).await, Ok(Ok(o)) if o.status.success()).then_some(p)
    };
    let p = get(|| fetch(&dir), by_hand, &WAITS, Duration::from_secs(10)).await;
    let p = std::path::absolute(&p).unwrap_or(p);
    tracing::info!("ffmpeg is in {}: restarting to use it", p.display());
    if let Err(e) = m.set_ffmpeg_path(&p.to_string_lossy()) {
        tracing::warn!("couldn't save the ffmpeg path: {e:#}");
        return;
    }
    MISSING.store(false, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_secs(2)).await;
    crate::update::restart_now();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[tokio::test]
    async fn a_failed_download_is_tried_again_and_one_put_there_is_taken() {
        let ms = Duration::from_millis;
        let tries = AtomicUsize::new(0);
        let fetch = || async { if tries.fetch_add(1, Ordering::SeqCst) < 3 { bail!("no internet") } else { Ok(PathBuf::from("downloaded")) } };
        assert_eq!(get(fetch, || async { None }, &[ms(5), ms(10)], ms(2)).await, Path::new("downloaded"));
        assert_eq!(tries.load(Ordering::SeqCst), 4);
        assert_eq!(trouble(Path::new("data")).unwrap()["why"], "no internet");
        // Without internet: the one that somebody copied into the folder, without waiting for the next try.
        let looks = AtomicUsize::new(0);
        let by_hand = || async { (looks.fetch_add(1, Ordering::SeqCst) == 2).then(|| PathBuf::from("copied")) };
        let waits = [Duration::from_secs(600)];
        let got = get(|| async { bail!("no internet") }, by_hand, &waits, ms(2));
        assert_eq!(tokio::time::timeout(Duration::from_secs(20), got).await.unwrap(), Path::new("copied"));
    }

    #[test]
    fn the_published_list_is_read_exactly() {
        let list = "aaaa  ffmpeg-master-latest-linux64-gpl.tar.xz\nBBBB *ffmpeg-master-latest-win64-gpl.zip\n";
        let f = "ffmpeg-master-latest-win64-gpl.zip";
        assert_eq!(in_listing(list, f, "bbbb"), Listed::Matches); // case-insensitive, `*` binary marker
        assert_eq!(in_listing(list, f, "cccc"), Listed::Differs);
        assert_eq!(in_listing(list, "other.zip", "bbbb"), Listed::Absent);
        assert_eq!(in_listing("", f, "bbbb"), Listed::Absent);
        // A name that only ends the same is not the file.
        assert_eq!(in_listing("bbbb  x-ffmpeg-master-latest-win64-gpl.zip\n", f, "bbbb"), Listed::Absent);
        // The address and the file name we look for belong together.
        assert!(BUILD.ends_with(f));
    }
}
