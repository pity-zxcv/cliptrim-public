use std::path::Path;
use std::sync::OnceLock;

use hl_editlist::{Codec, EncoderKind, OutputTransfer, resolve_editlist_path};

use crate::model::{EditorModel, LutTarget};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app) enum PreflightSeverity {
    Ok,
    Warning,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct PreflightItem {
    pub label: String,
    pub detail: String,
    pub severity: PreflightSeverity,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct ExportPreflight {
    pub items: Vec<PreflightItem>,
}

impl ExportPreflight {
    pub fn can_start(&self) -> bool {
        !self
            .items
            .iter()
            .any(|item| item.severity == PreflightSeverity::Error)
    }
}

fn item(
    label: impl Into<String>,
    detail: impl Into<String>,
    severity: PreflightSeverity,
) -> PreflightItem {
    PreflightItem {
        label: label.into(),
        detail: detail.into(),
        severity,
    }
}

fn path_line(base: &Path, raw: &str) -> String {
    format!("{} → {}", raw, resolve_editlist_path(base, raw).display())
}

fn missing_paths(base: &Path, raws: &[String]) -> Vec<String> {
    raws.iter()
        .filter(|raw| !resolve_editlist_path(base, raw).is_file())
        .map(|raw| path_line(base, raw))
        .collect()
}

fn cached_bool_once(cell: &OnceLock<bool>, probe: impl FnOnce() -> bool) -> bool {
    *cell.get_or_init(probe)
}

fn amf_runtime_available_cached() -> bool {
    static AMF_RUNTIME_AVAILABLE: OnceLock<bool> = OnceLock::new();
    cached_bool_once(
        &AMF_RUNTIME_AVAILABLE,
        hl_render::render::amf_runtime_available,
    )
}

fn summarize_paths(base: &Path, raws: &[String], noun: &str) -> (String, PreflightSeverity) {
    let missing = missing_paths(base, raws);
    if missing.is_empty() {
        (
            format!("{noun} {} 件・パス解決済み", raws.len()),
            PreflightSeverity::Ok,
        )
    } else {
        (
            format!(
                "{noun} {} 件中 {} 件が見つかりません・{}",
                raws.len(),
                missing.len(),
                missing
                    .iter()
                    .take(2)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" / ")
            ),
            PreflightSeverity::Error,
        )
    }
}

/// Export preflight shown before the user confirms rendering. It intentionally
/// uses cheap filesystem/static encoder checks only; the authoritative encoder
/// route remains the RenderReport produced by the actual render.
pub(in crate::app) fn build_export_preflight_multi(
    model: &EditorModel,
    outputs: &[std::path::PathBuf],
) -> ExportPreflight {
    let base = model.base_dir();
    let source_paths: Vec<String> = (0..model.source_count())
        .filter_map(|index| model.source_path(index).map(str::to_owned))
        .collect();
    let audio_paths: Vec<String> = model
        .audio_tracks()
        .iter()
        .map(|track| track.path.clone())
        .collect();
    let mut lut_paths: Vec<String> = model
        .lut(LutTarget::Project)
        .map(|lut| lut.path.clone())
        .into_iter()
        .collect();
    for index in 0..model.video_clips().len() {
        if let Some(lut) = model.lut(LutTarget::Clip(index)) {
            lut_paths.push(lut.path.clone());
        }
    }

    let mut items = Vec::new();
    let (detail, severity) = summarize_paths(&base, &source_paths, "素材");
    items.push(item("素材", detail, severity));
    if !audio_paths.is_empty() {
        let (detail, severity) = summarize_paths(&base, &audio_paths, "BGM");
        items.push(item("BGM", detail, severity));
    } else {
        items.push(item("BGM", "なし", PreflightSeverity::Ok));
    }
    if !lut_paths.is_empty() {
        let (detail, severity) = summarize_paths(&base, &lut_paths, "LUT");
        items.push(item("LUT", detail, severity));
    } else {
        items.push(item("LUT", "なし", PreflightSeverity::Ok));
    }

    let mut output_errors = Vec::new();
    for output in outputs {
        if output.exists() {
            output_errors.push(format!(
                "既存ファイルがあります・上書きはできません・{}",
                output.display()
            ));
        } else if output
            .parent()
            .is_some_and(|parent| !parent.as_os_str().is_empty() && !parent.is_dir())
        {
            output_errors.push(format!("出力フォルダーがありません・{}", output.display()));
        }
    }
    let output_item = if !output_errors.is_empty() {
        item(
            "出力",
            output_errors
                .iter()
                .take(2)
                .cloned()
                .collect::<Vec<_>>()
                .join(" / "),
            PreflightSeverity::Error,
        )
    } else if outputs.len() == 1 {
        item(
            "出力",
            format!("新規作成・{}", outputs[0].display()),
            PreflightSeverity::Ok,
        )
    } else {
        item(
            "出力",
            format!(
                "新規作成・{} 件・{} / {}",
                outputs.len(),
                outputs[0].display(),
                outputs[1].display()
            ),
            PreflightSeverity::Ok,
        )
    };
    items.push(output_item);

    let settings = model.output_settings();
    let amf_shape = settings.encoder == EncoderKind::Hardware
        && (settings.codec != Codec::H264
            || (settings.bit_depth == 8 && settings.transfer == OutputTransfer::Sdr));
    let amf_runtime = amf_runtime_available_cached();
    let (amf_text, severity) = if !amf_shape {
        (
            "対象外（形式またはソフトウェア指定）".to_string(),
            PreflightSeverity::Ok,
        )
    } else if !amf_runtime {
        (
            " AMF runtime なし・Auto は MF へ fallback"
                .trim()
                .to_string(),
            PreflightSeverity::Warning,
        )
    } else {
        (
            "AMF 直結候補・MF fallback あり".to_string(),
            PreflightSeverity::Ok,
        )
    };
    items.push(item(
        "エンコーダー",
        format!("Media Foundation: 使えます・{amf_text}"),
        severity,
    ));

    ExportPreflight { items }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    use crate::model::SourceMeta;

    fn unique_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "hl-app-preflight-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn cached_bool_once_runs_probe_only_once() {
        let cell = OnceLock::new();
        let probes = std::sync::atomic::AtomicUsize::new(0);
        assert!(cached_bool_once(&cell, || {
            probes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            true
        }));
        assert!(cached_bool_once(&cell, || {
            probes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            true
        }));
        assert_eq!(probes.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn preflight_reports_missing_media_and_output_conflict() {
        let dir = unique_dir("missing");
        let edit_path = dir.join("edit.json");
        let mut model = EditorModel::new();
        model.add_source(SourceMeta {
            path: PathBuf::from("missing.mp4"),
            fps: 60.0,
            width: 320,
            height: 192,
            duration_seconds: 2.0,
        });
        model.save_to(&edit_path).unwrap();
        let output = dir.join("out.mp4");
        std::fs::write(&output, b"existing").unwrap();
        let preflight = build_export_preflight_multi(&model, &[output]);
        assert!(!preflight.can_start());
        assert!(
            preflight
                .items
                .iter()
                .any(|item| item.label == "素材" && item.severity == PreflightSeverity::Error)
        );
        assert!(
            preflight
                .items
                .iter()
                .any(|item| item.label == "出力" && item.severity == PreflightSeverity::Error)
        );
    }

    #[test]
    fn multi_output_preflight_rejects_any_variant_collision() {
        let dir = unique_dir("multi");
        let edit_path = dir.join("edit.json");
        let mut model = EditorModel::new();
        model.save_to(&edit_path).unwrap();
        let wide = dir.join("highlight-16x9.mp4");
        let vertical = dir.join("highlight-9x16.mp4");
        std::fs::write(&vertical, b"existing").unwrap();
        let preflight = build_export_preflight_multi(&model, &[wide, vertical]);
        assert!(!preflight.can_start());
        let output = preflight
            .items
            .iter()
            .find(|item| item.label == "出力")
            .expect("output item");
        assert_eq!(output.severity, PreflightSeverity::Error);
        assert!(output.detail.contains("highlight-9x16.mp4"));
    }
}
