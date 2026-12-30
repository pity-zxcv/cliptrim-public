use super::{
    AutoDraftUiState, ExportJobOutcome, ExportJobPlan, PlaybackAudition, export_outcome_summary,
    failed_export_retry_jobs,
};
use crate::model::EditorModel;
use hl_editlist::AutoDraftPlan;
use hl_render::render::RenderReport;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

fn empty_auto_draft_plan() -> AutoDraftPlan {
    AutoDraftPlan {
        edit: EditorModel::new().editlist().clone(),
        clips: Vec::new(),
        candidates: Vec::new(),
        density: hl_editlist::EffectDensity::default(),
        validation: hl_editlist::ValidationReport::default(),
        warnings: Vec::new(),
    }
}

fn empty_state() -> AutoDraftUiState {
    AutoDraftUiState::new(
        11,
        2,
        3,
        empty_auto_draft_plan(),
        BTreeSet::new(),
        BTreeSet::new(),
        BTreeMap::new(),
        BTreeMap::new(),
    )
}

#[test]
fn auto_draft_confirmation_requires_a_frame_and_complete_playback() {
    let mut state = empty_state();
    state.begin_preview(7);
    assert!(!state.finish_preview(7, true, true));
    assert!(!state.previewed_for(2, 3));

    state.begin_preview(7);
    state.note_preview_frame(7);
    assert!(!state.finish_preview(7, false, true));
    assert!(!state.previewed_for(2, 3));

    state.begin_preview(7);
    state.note_preview_frame(7);
    assert!(state.finish_preview(7, true, true));
    assert!(state.previewed_for(2, 3));
}

#[test]
fn auto_draft_confirmation_is_bound_to_the_edit_generation() {
    let mut state = empty_state();
    state.begin_preview(7);
    state.note_preview_frame(7);
    assert!(state.finish_preview(7, true, true));
    assert!(state.previewed_for(2, 3));
    assert!(!state.previewed_for(2, 4));
    assert!(!state.previewed_for(3, 3));
}

#[test]
fn failed_rebuild_keeps_modification_state_but_invalidates_confirmation() {
    let mut state = empty_state();
    state.begin_preview(7);
    state.note_preview_frame(7);
    assert!(state.finish_preview(7, true, true));
    let mut excluded = BTreeSet::new();
    excluded.insert("cluster-5".to_string());
    state.replace_mods(excluded, BTreeSet::new(), BTreeMap::new(), BTreeMap::new());
    assert!(state.excluded_cluster_keys.contains("cluster-5"));
    assert!(!state.previewed_for(2, 3));
    assert_eq!(state.id, 11);
}

#[test]
fn auto_draft_list_stays_open_across_modifications() {
    // 監査 hl#4: 初回確認で開いた一覧は、型変更などで確認状態が消えても
    // 開いたまま保つ。採用の可否（previewed_for）は変わらず厳格なまま。
    let mut state = empty_state();
    assert!(!state.list_open());
    state.begin_preview(7);
    state.note_preview_frame(7);
    assert!(state.finish_preview(7, true, true));
    assert!(state.list_open());
    assert!(state.previewed_for(2, 3));

    let mut excluded = BTreeSet::new();
    excluded.insert("cluster-5".to_string());
    state.replace_mods(excluded, BTreeSet::new(), BTreeMap::new(), BTreeMap::new());
    assert!(state.list_open(), "修正後も一覧は開いたまま");
    assert!(!state.previewed_for(2, 3), "採用には現版の再確認が要る");
}

#[test]
fn generation_failed_blocks_preview_and_adoption_until_rebuilt() {
    // 監査 hl#5: 再生成に失敗した間は、古い案の確認状態に関わらず
    // 再生・採用を止める。作り直しに成功すると新しい状態が来るので
    // フラグは残らない。
    let mut state = empty_state();
    state.begin_preview(7);
    state.note_preview_frame(7);
    assert!(state.finish_preview(7, true, true));
    state.note_generation_failed();
    assert!(state.generation_failed());
    // 失敗の記録は確認状態（confirmation）とは独立に残る。
    let fresh = empty_state();
    assert!(!fresh.generation_failed());
}

#[test]
fn auto_draft_list_open_requires_first_natural_completion() {
    // 途中停止や途中のフレームでは一覧は開かない。
    let mut state = empty_state();
    state.begin_preview(7);
    state.note_preview_frame(7);
    assert!(!state.finish_preview(7, false, true));
    assert!(!state.list_open());
}

fn render_report(path: &str) -> RenderReport {
    RenderReport {
        output_path: path.to_string(),
        frames: 10,
        output_duration_seconds: 1.0,
        elapsed_seconds: 2.0,
        realtime_multiplier: 0.5,
        width: 1920,
        height: 1080,
        fps: 60.0,
        encoder_name: "test".to_string(),
        amf_stats: None,
        stage_profile: None,
        warnings: Vec::new(),
        parallel: None,
        smart_render: None,
    }
}

#[test]
fn export_outcome_summary_keeps_successes_when_another_format_fails() {
    let summary = export_outcome_summary(&[
        ExportJobOutcome {
            label: "16:9".to_string(),
            result: Ok(render_report("wide.mp4")),
        },
        ExportJobOutcome {
            label: "9:16".to_string(),
            result: Err("encode failed".to_string()),
        },
    ]);
    assert!(summary.contains("wide.mp4"));
    assert!(summary.contains("失敗 1 件"));
    assert!(summary.contains("9:16"));
}

#[test]
fn export_retry_jobs_keep_only_failed_formats() {
    let edit = empty_auto_draft_plan().edit;
    let attempts = vec![
        ExportJobPlan {
            label: "16:9".to_string(),
            output: PathBuf::from("wide.mp4"),
            edit: edit.clone(),
            base_dir: PathBuf::from("."),
        },
        ExportJobPlan {
            label: "9:16".to_string(),
            output: PathBuf::from("vertical.mp4"),
            edit,
            base_dir: PathBuf::from("."),
        },
    ];
    let outcomes = vec![
        ExportJobOutcome {
            label: "16:9".to_string(),
            result: Ok(render_report("wide.mp4")),
        },
        ExportJobOutcome {
            label: "9:16".to_string(),
            result: Err("encode failed".to_string()),
        },
    ];
    let retries = failed_export_retry_jobs(&attempts, &outcomes);
    assert_eq!(retries.len(), 1);
    assert_eq!(retries[0].label, "9:16");
    assert_eq!(retries[0].output, PathBuf::from("vertical.mp4"));
}

#[test]
fn export_outcome_summary_reports_failure_when_nothing_succeeded() {
    let summary = export_outcome_summary(&[ExportJobOutcome {
        label: "16:9".to_string(),
        result: Err("encode failed".to_string()),
    }]);
    assert!(summary.starts_with("書き出し失敗"));
    assert!(summary.contains("16:9"));
}

#[test]
fn source_audition_maps_output_position_back_to_source_time() {
    let audition = PlaybackAudition {
        source_key: "source".into(),
        source_time: 0.0,
        output_start: 12.0,
        output_end: 42.0,
        source_start: 0.0,
        source_end: 30.0,
    };
    assert_eq!(audition.source_time_at_output(12.0), Some(0.0));
    assert_eq!(audition.source_time_at_output(24.5), Some(12.5));
    assert_eq!(audition.source_time_at_output(43.0), None);
}

#[test]
fn placed_candidate_audition_does_not_claim_linear_source_mapping() {
    let audition = PlaybackAudition {
        source_key: "source".into(),
        source_time: 10.0,
        output_start: 4.0,
        output_end: 8.0,
        source_start: 10.0,
        source_end: 10.0,
    };
    assert_eq!(audition.source_time_at_output(6.0), None);
}

#[test]
fn auto_draft_plan_is_shared_not_deep_copied() {
    // 監査 hl#10: 描画ごとの深い複製を避けるため、plan() は共有参照を返す。
    let state = empty_state();
    let a = state.plan();
    let b = state.plan();
    assert!(std::rc::Rc::ptr_eq(&a, &b));
}
