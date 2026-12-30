use std::path::{Path, PathBuf};

use hl_editlist::{Delivery, DeliveryAspect, DeliveryMode, EditList};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app) enum ExportFormatChoice {
    Current,
    Wide16x9,
    Vertical9x16,
    Both,
}

#[derive(Clone, Debug)]
pub(in crate::app) struct ExportJobPlan {
    pub label: String,
    pub output: PathBuf,
    pub edit: EditList,
    /// 相対パスの解決基準。計画時点で固定し、再試行が別プロジェクトの
    /// フォルダーから解決しないようにする（監査 hl#6）。
    pub base_dir: PathBuf,
}

fn wide_edit(edit: &EditList) -> EditList {
    let mut next = edit.clone();
    next.project.output.width = match (edit.project.output.width, edit.project.output.height) {
        (1080, 1920) => 1920,
        (1440, 2560) => 2560,
        (width, _) => width,
    };
    next.project.output.height = match (edit.project.output.width, edit.project.output.height) {
        (1080, 1920) => 1080,
        (1440, 2560) => 1440,
        (_, height) => height,
    };
    next.delivery = None;
    next
}

fn vertical_edit(edit: &EditList) -> EditList {
    let mut next = edit.clone();
    let mode = edit
        .delivery
        .as_ref()
        .map(|delivery| delivery.mode)
        .unwrap_or(DeliveryMode::CropCenter);
    next.project.output.width = 1080;
    next.project.output.height = 1920;
    next.delivery = Some(Delivery {
        aspect: DeliveryAspect::Vertical9x16,
        mode,
    });
    next
}

fn suffixed_output(requested: &Path, suffix: &str) -> PathBuf {
    let parent = requested.parent().unwrap_or_else(|| Path::new("."));
    let stem = requested
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("highlight");
    let extension = requested
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("mp4");
    parent.join(format!("{stem}-{suffix}.{extension}"))
}

pub(in crate::app) fn export_button_enabled(has_clips: bool, export_running: bool) -> bool {
    has_clips && !export_running
}

pub(in crate::app) fn plan_export_jobs(
    edit: &EditList,
    requested_output: &Path,
    choice: ExportFormatChoice,
    base_dir: &Path,
) -> Vec<ExportJobPlan> {
    match choice {
        ExportFormatChoice::Current => vec![ExportJobPlan {
            label: "現在の設定".into(),
            output: requested_output.to_path_buf(),
            edit: edit.clone(),
            base_dir: base_dir.to_path_buf(),
        }],
        ExportFormatChoice::Wide16x9 => vec![ExportJobPlan {
            label: "16:9".into(),
            output: requested_output.to_path_buf(),
            edit: wide_edit(edit),
            base_dir: base_dir.to_path_buf(),
        }],
        ExportFormatChoice::Vertical9x16 => vec![ExportJobPlan {
            label: "9:16".into(),
            output: requested_output.to_path_buf(),
            edit: vertical_edit(edit),
            base_dir: base_dir.to_path_buf(),
        }],
        ExportFormatChoice::Both => vec![
            ExportJobPlan {
                label: "16:9".into(),
                output: suffixed_output(requested_output, "16x9"),
                edit: wide_edit(edit),
                base_dir: base_dir.to_path_buf(),
            },
            ExportJobPlan {
                label: "9:16".into(),
                output: suffixed_output(requested_output, "9x16"),
                edit: vertical_edit(edit),
                base_dir: base_dir.to_path_buf(),
            },
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hl_editlist::{OutputSettings, Project, RationalRate, SCHEMA_VERSION, Track, TrackKind};

    fn edit(width: u32, height: u32) -> EditList {
        EditList {
            schema_version: SCHEMA_VERSION,
            project: Project {
                output: OutputSettings {
                    width,
                    height,
                    fps: RationalRate::new(60, 1),
                    codec: hl_editlist::Codec::H264,
                    bitrate: 24_000_000,
                    encoder: Default::default(),
                    encoder_quality: Default::default(),
                    bit_depth: 8,
                    transfer: Default::default(),
                },
                audio_policy: hl_editlist::AudioPolicy::Mute,
                lut: None,
            },
            sources: Vec::new(),
            tracks: vec![Track {
                id: "video".into(),
                kind: TrackKind::Video,
                clips: Vec::new(),
            }],
            markers: Vec::new(),
            audio_tracks: Vec::new(),
            transitions: Vec::new(),
            sfx_events: Vec::new(),
            delivery: None,
            smart_render: None,
        }
    }

    #[test]
    fn both_exports_use_separate_variant_files_without_mutating_source_edit() {
        let source = edit(2560, 1440);
        let jobs = plan_export_jobs(
            &source,
            Path::new("out/highlight.mp4"),
            ExportFormatChoice::Both,
            Path::new("."),
        );
        assert_eq!(jobs.len(), 2);
        // 監査 hl#6: 基準ディレクトリは計画時点で各ジョブに固定される。
        assert!(jobs.iter().all(|job| job.base_dir == Path::new(".")));
        assert_eq!(jobs[0].output, Path::new("out/highlight-16x9.mp4"));
        assert_eq!(jobs[1].output, Path::new("out/highlight-9x16.mp4"));
        assert_eq!(jobs[0].edit.project.output.width, 2560);
        assert_eq!(jobs[0].edit.project.output.height, 1440);
        assert!(jobs[0].edit.delivery.is_none());
        assert_eq!(jobs[1].edit.project.output.width, 1080);
        assert_eq!(jobs[1].edit.project.output.height, 1920);
        assert_eq!(
            jobs[1]
                .edit
                .delivery
                .as_ref()
                .map(|delivery| delivery.aspect),
            Some(DeliveryAspect::Vertical9x16)
        );
        assert_eq!(source.project.output.width, 2560);
        assert!(source.delivery.is_none());
    }

    #[test]
    fn export_button_is_disabled_without_clips_or_while_running() {
        assert!(!export_button_enabled(false, false));
        assert!(export_button_enabled(true, false));
        assert!(!export_button_enabled(true, true));
    }

    #[test]
    fn vertical_roundtrip_returns_to_matching_horizontal_size() {
        let source = edit(1080, 1920);
        let jobs = plan_export_jobs(
            &source,
            Path::new("out.mp4"),
            ExportFormatChoice::Wide16x9,
            Path::new("."),
        );
        assert_eq!(jobs[0].edit.project.output.width, 1920);
        assert_eq!(jobs[0].edit.project.output.height, 1080);
    }
}
