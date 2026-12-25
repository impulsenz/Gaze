//! The AI models to choose from, for Settings → Object recognition (what
//! finds people, vehicles and animals) and for the picture model that
//! description search and learned states use.
//!
//! Three sources, in this order: GAZE's own list (the YOLOX models, and the
//! CLIP models GAZE was tested with, the recommended one marked); the
//! models Hugging Face lists in a layout GAZE can run (fetched at most once
//! a day and kept in `models/hub/list-<kind>.json`, so the lists still work
//! offline); and the models you added yourself (`ai.added_models`).
//!
//! The chosen model is a setting (`ai.builtin_model`, `ai.search_model`,
//! `ai.states_model`); `ai.rs` and `clip.rs` download and load it.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::config::AddedModel;

/// One model in a list.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Model {
    /// The setting's value when it is chosen.
    pub id: String,
    pub name: String,
    /// Speed, size, licence: what helps to choose.
    pub note: String,
    pub recommended: bool,
    /// "gaze" (GAZE's own list), "hub" (listed by Hugging Face) or "added".
    pub group: String,
    /// Already on this computer (choosing it doesn't download anything).
    pub downloaded: bool,
}

/// The recommended object recognition model.
pub const RECOMMENDED_DETECT: &str = "yolox_tiny";

/// GAZE's own object recognition models: (id, name, note).
const DETECT: &[(&str, &str, &str)] = &[
    ("yolox_nano", "YOLOX Nano", "fastest (≈30 ms a picture), good for small PCs · 4 MB"),
    ("yolox_tiny", "YOLOX Tiny", "balanced (≈90 ms) · 20 MB"),
    ("yolox_s", "YOLOX Small", "more accurate (≈350 ms) · 35 MB"),
    ("yolox_m", "YOLOX Medium", "for bigger PCs (≈0.9 s) · 100 MB"),
    ("yolox_l", "YOLOX Large", "most accurate, powerful PCs only (≈2 s) · 220 MB"),
];

/// What GAZE knows about models Hugging Face lists (id without "hf:",
/// name, note), in the order they are listed.
const DETECT_NOTES: &[(&str, &str, &str)] = &[
    ("onnx-community/yolov10n", "YOLOv10 Nano", "newer; 640×640 pictures (≈0.45 s on a 4-core processor, much faster on a graphics card) · 9 MB · AGPL licence"),
    ("onnx-community/yolov10s", "YOLOv10 Small", "29 MB · AGPL licence"),
    ("onnx-community/yolov10m", "YOLOv10 Medium", "for a graphics card · 61 MB · AGPL licence"),
    ("onnx-community/yolov10b", "YOLOv10 Balanced", "for a graphics card · 76 MB · AGPL licence"),
    ("onnx-community/yolov10l", "YOLOv10 Large", "for a graphics card · 97 MB · AGPL licence"),
    ("onnx-community/yolov10x", "YOLOv10 Extra large", "for a graphics card · 118 MB · AGPL licence"),
];

/// GAZE's own picture models (CLIP): (id, name, note).
const PICTURE: &[(&str, &str, &str)] = &[
    (crate::clip::DEFAULT, "CLIP ViT-B/32 (OpenAI)", "fast (≈0.1 s a picture) and good at everyday things · 420 MB"),
    ("Xenova/clip-vit-base-patch16", "CLIP ViT-B/16 (OpenAI)", "finer detail, about 4× slower · 410 MB"),
    ("Xenova/clip-vit-large-patch14", "CLIP ViT-L/14 (OpenAI)", "most accurate; slow without a graphics card · 1.3 GB"),
];

fn hub_lists(models_dir: &Path) -> PathBuf {
    models_dir.join("hub")
}

/// The models Hugging Face lists for `kind` ("detect" or "picture"): from
/// the copy kept on disk if it is under a day old, else asked again (the
/// old copy if Hugging Face can't be reached).
async fn hub(models_dir: &Path, kind: &str) -> Vec<(String, u64)> {
    let file = hub_lists(models_dir).join(format!("list-{kind}.json"));
    let kept: Option<Vec<(String, u64)>> = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok());
    let fresh = std::fs::metadata(&file).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|a| a < Duration::from_secs(86_400));
    if let (Some(k), true) = (&kept, fresh) {
        return k.clone();
    }
    match ask_hub(kind).await {
        Ok(list) => {
            let _ = std::fs::create_dir_all(hub_lists(models_dir));
            let _ = crate::sync::write(&file, serde_json::to_vec(&list).unwrap_or_default());
            list
        }
        Err(e) => {
            tracing::debug!("model list from Hugging Face: {e:#}");
            kept.unwrap_or_default()
        }
    }
}

async fn ask_hub(kind: &str) -> anyhow::Result<Vec<(String, u64)>> {
    #[derive(Deserialize)]
    struct M {
        id: String,
        #[serde(default)]
        downloads: u64,
        #[serde(default)]
        pipeline_tag: Option<String>,
    }
    let url = if kind == "detect" {
        "https://huggingface.co/api/models?author=onnx-community&search=yolov10&limit=50"
    } else {
        "https://huggingface.co/api/models?search=clip&filter=transformers.js&sort=downloads&limit=100"
    };
    let client = reqwest::Client::builder().timeout(Duration::from_secs(10)).build()?;
    let list: Vec<M> = client.get(url).send().await?.error_for_status()?.json().await?;
    Ok(list.into_iter().filter(|m| usable(kind, &m.id, m.downloads, m.pipeline_tag.as_deref())).map(|m| (m.id, m.downloads)).collect())
}

/// A model Hugging Face lists that GAZE can run: the end-to-end YOLOv10
/// models, and CLIP models in the transformers.js layout (not the Chinese
/// ones, which read other words, nor CLIPSeg, which outlines things).
fn usable(kind: &str, id: &str, downloads: u64, pipeline: Option<&str>) -> bool {
    if !crate::clip::valid_id(id) {
        return false;
    }
    let l = id.to_ascii_lowercase();
    if kind == "detect" {
        return l.strip_prefix("onnx-community/yolov10").is_some_and(|s| s.len() == 1);
    }
    pipeline == Some("zero-shot-image-classification") && l.contains("clip") && downloads >= 100 && !["chinese", "clipseg", "test", "geoloc"].iter().any(|w| l.contains(w))
}

/// The list for `kind`, the recommended model first in GAZE's own.
pub async fn list(models_dir: &Path, kind: &str, added: &[AddedModel]) -> Vec<Model> {
    let mut out = Vec::new();
    let push = |out: &mut Vec<Model>, id: String, name: String, note: String, group: &str| {
        if out.iter().any(|m: &Model| m.id == id) {
            return;
        }
        let downloaded = downloaded(models_dir, kind, &id);
        let recommended = id == if kind == "detect" { RECOMMENDED_DETECT } else { crate::clip::DEFAULT };
        out.push(Model { id, name, note, recommended, group: group.into(), downloaded });
    };
    let own = if kind == "detect" { DETECT } else { PICTURE };
    for (id, name, note) in own {
        push(&mut out, id.to_string(), name.to_string(), note.to_string(), "gaze");
    }
    // (Yours first: a model you added that Hugging Face also lists keeps
    // your name, and can be taken off the list.)
    for a in added.iter().filter(|a| a.kind == kind) {
        let src = a.source.trim();
        let id = if kind == "picture" {
            src.to_string()
        } else if src.starts_with("https://") {
            format!("url:{src}")
        } else {
            format!("hf:{src}")
        };
        let name = if a.name.trim().is_empty() { src.to_string() } else { a.name.trim().to_string() };
        let known = DETECT_NOTES.iter().find(|(k, _, _)| *k == src).map(|(_, _, n)| format!("{n} · ")).unwrap_or_default();
        push(&mut out, id, name, format!("{known}added by you"), "added");
    }
    let mut listed = hub(models_dir, kind).await;
    // Known ones in size order, then the rest as Hugging Face lists them.
    listed.sort_by_key(|(id, _)| DETECT_NOTES.iter().position(|(k, _, _)| k == id).unwrap_or(usize::MAX));
    for (id, downloads) in listed {
        let key = if kind == "detect" { format!("hf:{id}") } else { id.clone() };
        let (name, note) = match DETECT_NOTES.iter().find(|(k, _, _)| *k == id) {
            Some((_, n, note)) => (n.to_string(), note.to_string()),
            None => (id.clone(), format!("from Hugging Face, not tried with GAZE · {downloads} downloads last month")),
        };
        push(&mut out, key, name, note, "hub");
    }
    out
}

/// On this computer already?
fn downloaded(models_dir: &Path, kind: &str, id: &str) -> bool {
    if kind == "picture" {
        return crate::clip::ready(models_dir, id);
    }
    match crate::ai::hub_dir(models_dir, id) {
        Some(d) => d.join("model.onnx").exists(),
        None => models_dir.join(format!("{id}.onnx")).exists(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_models_gaze_can_run() {
        assert!(usable("detect", "onnx-community/yolov10n", 0, None));
        assert!(!usable("detect", "onnx-community/YOLOv10", 0, None));
        assert!(!usable("detect", "onnx-community/yolo26n-ONNX", 9, None));
        let z = Some("zero-shot-image-classification");
        assert!(usable("picture", "Xenova/clip-vit-base-patch16", 5000, z));
        assert!(!usable("picture", "Xenova/chinese-clip-vit-base-patch16", 5000, z));
        assert!(!usable("picture", "Xenova/clipseg-rd64", 5000, Some("image-segmentation")));
        assert!(!usable("picture", "someone/clip-thing", 3, z));
    }

    #[tokio::test]
    async fn lists_work_offline_with_added_models() {
        let d = std::env::temp_dir().join(format!("gaze-models-{}", std::process::id()));
        std::fs::create_dir_all(d.join("hub")).unwrap();
        // A list kept from earlier (fresh: Hugging Face isn't asked).
        std::fs::write(d.join("hub/list-detect.json"), r#"[["onnx-community/yolov10n", 1000]]"#).unwrap();
        let added = vec![AddedModel { kind: "detect".into(), name: "Fox finder".into(), source: "https://example.com/fox.onnx".into(), size: 640, labels: vec!["fox".into()] }];
        let l = list(&d, "detect", &added).await;
        let ids: Vec<&str> = l.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["yolox_nano", "yolox_tiny", "yolox_s", "yolox_m", "yolox_l", "url:https://example.com/fox.onnx", "hf:onnx-community/yolov10n"]);
        assert!(l[1].recommended && l.iter().filter(|m| m.recommended).count() == 1);
        assert_eq!(l[6].name, "YOLOv10 Nano");
        assert_eq!(l[5].name, "Fox finder");
        let _ = std::fs::remove_dir_all(&d);
    }
}
