//! First install: download every AI and voice model in the background, as
//! one task ("Getting the AI and voice models ready"), so nothing waits for
//! a download the first time it is used. The detection model is already
//! fetched at startup by `ai`; this gets the rest (faces & plates, sound,
//! description search, every Piper voice).
//!
//! A first install leaves `models/.prefetch-pending`; it is removed once
//! everything is there, so a run cut short (no internet, GAZE closed)
//! carries on at the next start. Recording never waits for this. Cancelled
//! in Tasks (the whole task or one of its downloads), it isn't tried again
//! until the next start.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

fn marker(data_dir: &Path) -> PathBuf {
    data_dir.join("models").join(".prefetch-pending")
}

/// Called when the settings file didn't exist yet (a new install).
pub fn mark_first_install(data_dir: &Path) {
    let m = marker(data_dir);
    if let Some(d) = m.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let _ = crate::sync::write(&m, b"");
}

pub async fn run(mgr: Arc<crate::manager::Manager>) {
    let m = marker(&mgr.data_dir);
    if !m.exists() {
        return;
    }
    // Let the cameras and the detection model start first.
    tokio::time::sleep(Duration::from_secs(30)).await;
    let mut wait = 60;
    loop {
        match all(&mgr).await {
            Ok(()) => {
                let _ = std::fs::remove_file(&m);
                tracing::info!("first install: every AI and voice model is ready");
                return;
            }
            Err(e) if crate::jobs::was_cancelled(&e) => {
                tracing::info!("first install: getting the models ready was cancelled; it carries on when GAZE next starts");
                return;
            }
            Err(e) => {
                tracing::warn!("first install: getting the models ready: {e:#} — trying again in {wait} s");
                tokio::time::sleep(Duration::from_secs(wait)).await;
                wait = (wait * 2).min(3600);
            }
        }
    }
}

async fn all(mgr: &crate::manager::Manager) -> anyhow::Result<()> {
    let models = mgr.data_dir.join("models");
    let voices: Vec<_> = crate::piper::CATALOG.iter().map(|v| (v.0, v.1)).filter(|v| !crate::piper::installed(v.0)).collect();
    let job = crate::jobs::start("download", "Getting the AI and voice models ready");
    job.can_cancel().total(3 + voices.len() as u64);
    let mut first_error = None;
    let mut cancelled = false;
    let mut note = |r: anyhow::Result<()>, what: &str| match r {
        Err(e) if crate::jobs::was_cancelled(&e) => cancelled = true,
        Err(e) => {
            job.problem(format!("{what}: {e:#}"));
            first_error.get_or_insert(anyhow::anyhow!("{what}: {e:#}"));
        }
        Ok(()) => {}
    };
    let stop = || anyhow::Error::from(crate::jobs::Cancelled);

    job.step("Faces & number plates");
    note(mgr.recog.fetch_all().await, "faces & number plates");
    job.done_one();
    if job.stop_point().await {
        return Err(stop());
    }

    job.step("Sound detection");
    note(crate::sound::fetch(&models).await, "sound detection");
    job.done_one();
    if job.stop_point().await {
        return Err(stop());
    }

    job.step("Description search");
    // (The picture models chosen for description search and learned states.)
    let ai = mgr.config().ai.clone();
    let mut pics = vec![crate::clip::id_of(&ai.search_model), crate::clip::id_of(&ai.states_model)];
    pics.dedup();
    for id in pics {
        note(crate::clip::fetch(&models, &id).await, "description search");
    }
    job.done_one();

    for (id, name) in voices {
        if job.stop_point().await {
            return Err(stop());
        }
        job.step(format!("Voice: {name}"));
        // (Already downloading because it was chosen: that one finishes on its own.)
        if !crate::piper::installed(id) {
            let r = crate::piper::download(id).await;
            if !r.as_ref().is_err_and(|e| e.to_string().contains("already downloading")) {
                note(r, &format!("voice {name}"));
            }
        }
        job.done_one();
    }
    if cancelled {
        return Err(stop());
    }
    first_error.map_or(Ok(()), Err)
}
