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
    // 必須とするのは書き出し対象のクリップが実際に参照する素材だけ（監査 hl#7）。
    // 下書きで使わなかった素材は別の場所に移っていても書き出しを止めない。
    let editlist = model.editlist();
    let used_ids: std::collections::HashSet<&str> = editlist
        .tracks
        .iter()
        .flat_map(|track| track.clips.iter().map(|clip| clip.source_id.as_str()))
        .collect();
    let mut source_paths: Vec<String> = Vec::new();
    let mut unused_missing = 0usize;
    for source in &editlist.sources {
        if used_ids.contains(source.id.as_str()) {
            source_paths.push(source.path.clone());
        } else if !resolve_editlist_path(&base, &source.path).is_file() {
            unused_missing += 1;
        }
    }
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
    // 編集の構造を書き出し用に検証する（監査 hl#1。素材だけの編集を保存・再開
    // できるようになった分、クリップ 0 本のままの書き出しはここで止める）。
    let validation = hl_editlist::validate_editlist(&model.editlist());
    if !validation.errors.is_empty() {
        // クリップ 0 本は利用者の意図どおりの場合があるので日本語で明示する。
        // それ以外（JSON の直接編集・破損など稀な場合）は検証の詳細をそのまま出す。
        let detail = validation
            .errors
            .iter()
            .take(3)
            .map(|issue| {
                if issue.path == "tracks[0].clips" {
                    "クリップがありません".to_string()
                } else {
                    issue.message.clone()
                }
            })
            .collect::<Vec<_>>()
            .join(" / ");
        items.push(item("編集の構造", detail, PreflightSeverity::Error));
    }
    let (detail, severity) = if source_paths.is_empty() {
        // 参照する素材が無い（クリップ 0 本など）は構造の検証が止めるのでここは通す。
        (
            "使用する素材はありません".to_string(),
            PreflightSeverity::Ok,
        )
    } else {
        summarize_paths(&base, &source_paths, "素材")
    };
    items.push(item("素材", detail, severity));
    if unused_missing > 0 {
        items.push(item(
            "素材",
            format!("使用していない素材が {unused_missing} 件見つかりません"),
            PreflightSeverity::Warning,
        ));
    }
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
    // AV1 は Media Foundation が受け付けない（監査 hl#8）。ソフトウェア指定は
    // 組み合わせ自体が無効で、AMF が使えない環境では書き出せない。
    let mf_ok = hl_render::render::mf_supports_codec(settings.codec);
    let (amf_text, severity) = if !mf_ok && settings.encoder != EncoderKind::Hardware {
        (
            "AV1 はソフトウェアでは書き出せません・ハードウェアを選択".to_string(),
            PreflightSeverity::Error,
        )
    } else if !mf_ok && !amf_runtime {
        (
            "AV1 を使えません。H.264 または HEVC を選択".to_string(),
            PreflightSeverity::Error,
        )
    } else if !amf_shape {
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
    let mf_text = if mf_ok {
        "Media Foundation: 使えます"
    } else {
        "Media Foundation: この形式では使えません"
    };
    items.push(item(
        "エンコーダー",
        format!("{mf_text}・{amf_text}"),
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
            uuid::Uuid::new_v4().simple()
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
    fn mf_supports_only_h264_and_hevc() {
        assert!(hl_render::render::mf_supports_codec(Codec::H264));
        assert!(hl_render::render::mf_supports_codec(Codec::Hevc));
        assert!(!hl_render::render::mf_supports_codec(Codec::Av1));
    }

    #[test]
    fn av1_software_preflight_is_an_error() {
        // AV1 + ソフトウェアは組み合わせ自体が無効（監査 hl#8）。
        let dir = unique_dir("av1-sw");
        let edit_path = dir.join("edit.json");
        let mut model = EditorModel::new();
        // 古いプロジェクトファイルなどで残りうる無効な組み合わせを再現する。
        model.apply_edit(crate::model::Edit::SetOutputCodec(Codec::Av1));
        model.apply_edit(crate::model::Edit::SetOutputEncoder(EncoderKind::Software));
        model.save_to(&edit_path).unwrap();
        let output = dir.join("out.mp4");
        let preflight = build_export_preflight_multi(&model, &[output]);
        let encoder_item = preflight
            .items
            .iter()
            .find(|item| item.label == "エンコーダー")
            .expect("encoder item");
        assert_eq!(encoder_item.severity, PreflightSeverity::Error);
        assert!(encoder_item.detail.contains("ソフトウェア"));
        assert!(!preflight.can_start());
    }

    #[test]
    fn switching_to_av1_moves_software_encoder_to_hardware() {
        let mut model = EditorModel::new();
        model.apply_edit(crate::model::Edit::SetOutputEncoder(EncoderKind::Software));
        model.apply_edit(crate::model::Edit::SetOutputCodec(Codec::Av1));
        assert_eq!(model.output_settings().encoder, EncoderKind::Hardware);
        // H.264 への切替ではエンコーダーを動かさない。
        model.apply_edit(crate::model::Edit::SetOutputEncoder(EncoderKind::Software));
        model.apply_edit(crate::model::Edit::SetOutputCodec(Codec::H264));
        assert_eq!(model.output_settings().encoder, EncoderKind::Software);
    }

    #[test]
    fn preflight_reports_missing_media_and_output_conflict() {
        let dir = unique_dir("missing");
        let edit_path = dir.join("edit.json");
        let mut model = EditorModel::new();
        let source = model.add_source(SourceMeta {
            path: PathBuf::from("missing.mp4"),
            fps: 60.0,
            width: 320,
            height: 192,
            duration_seconds: 2.0,
        });
        // 使っている素材が見つからないときだけ書き出しを止める（監査 hl#7）。
        model.add_clip_from_source(source, 0.0, Some(1.0)).unwrap();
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
    fn unused_missing_source_is_warning_not_error() {
        let dir = unique_dir("unused-missing");
        let edit_path = dir.join("edit.json");
        let mut model = EditorModel::new();
        // 使う素材（実在する）と、下書きで使っていない素材（見つからない）。
        let used_media = dir.join("used.mp4");
        std::fs::write(&used_media, b"media").unwrap();
        let used = model.add_source(SourceMeta {
            path: used_media.clone(),
            fps: 60.0,
            width: 320,
            height: 192,
            duration_seconds: 2.0,
        });
        model.add_clip_from_source(used, 0.0, Some(1.0)).unwrap();
        model.add_source(SourceMeta {
            path: PathBuf::from("moved-away.mp4"),
            fps: 60.0,
            width: 320,
            height: 192,
            duration_seconds: 2.0,
        });
        model.save_to(&edit_path).unwrap();
        let output = dir.join("out.mp4");
        let preflight = build_export_preflight_multi(&model, &[output]);
        assert!(
            preflight.can_start(),
            "未使用の素材の欠損では止めない: {:?}",
            preflight.items
        );
        assert!(
            preflight.items.iter().any(|item| {
                item.label == "素材"
                    && item.severity == PreflightSeverity::Warning
                    && item
                        .detail
                        .contains("使用していない素材が 1 件見つかりません")
            }),
            "折り畳んだ案内が出る: {:?}",
            preflight.items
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
