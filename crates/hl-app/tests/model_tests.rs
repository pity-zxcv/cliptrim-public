use std::path::PathBuf;

use hl_app::model::{ClipEdge, EditorModel, SourceMeta};
use hl_editlist::{Ease, validate_editlist};

fn meta() -> SourceMeta {
    SourceMeta {
        path: PathBuf::from("D:/obs/source.mp4"),
        fps: 240.0,
        width: 2560,
        height: 1440,
        duration_seconds: 30.0,
    }
}

fn assert_valid(model: &EditorModel) {
    let edit: hl_editlist::EditList =
        serde_json::from_str(&model.editlist_json().expect("json")).expect("parse");
    assert!(validate_editlist(&edit).errors.is_empty());
}

fn model_with_clip() -> EditorModel {
    let mut model = EditorModel::new();
    let source = model.add_source(meta());
    model
        .add_clip_from_source(source, 4.0, Some(4.0))
        .expect("clip");
    model
}

#[test]
fn add_clip_assigns_source_range_and_constant_timemap() {
    let model = model_with_clip();
    let clip = &model.video_clips()[0];
    assert_eq!(clip.source_range.start.seconds(), 4.0);
    assert_eq!(clip.source_range.duration.seconds(), 4.0);
    assert!((EditorModel::clip_output_duration(clip) - 4.0).abs() < 1e-6);
    assert_eq!(model.timeline_duration(), 4.0);
    assert_valid(&model);
}

#[test]
fn trim_end_in_output_seconds_maps_back_to_source_duration() {
    let mut model = model_with_clip();
    model.add_speed_key(0, 1.0, 0.5).expect("speed key");
    let before = EditorModel::clip_output_duration(&model.video_clips()[0]);
    assert!(model.trim_clip_output_edge(0, ClipEdge::End, 1.0));
    let clip = &model.video_clips()[0];
    let output = EditorModel::clip_output_duration(clip);
    // 速度カーブ付きでも、出力タイムライン上の端ドラッグ量は出力秒として効く。
    assert!((output - (before + 1.0)).abs() < 0.02, "output={output}");
    let consumed = clip.time_map.map_output_time(output);
    assert!((consumed - clip.source_range.duration.seconds()).abs() < 0.02);
    assert_valid(&model);
}

#[test]
fn trim_start_moves_source_start_and_preserves_end() {
    let mut model = model_with_clip();
    let end = model.video_clips()[0].source_range.end_seconds();
    assert!(model.trim_clip_output_edge(0, ClipEdge::Start, 1.0));
    let clip = &model.video_clips()[0];
    assert!((clip.source_range.start.seconds() - 5.0).abs() < 0.02);
    assert!((clip.source_range.end_seconds() - end).abs() < 0.02);
    assert_valid(&model);
}

#[test]
fn split_clip_preserves_total_source_duration_and_speed_at_boundary() {
    let mut model = model_with_clip();
    model.add_speed_key(0, 1.0, 1.0).unwrap();
    model.add_speed_key(0, 2.0, 0.25).unwrap();
    let second = model.split_clip_at(2.0).expect("split");
    assert_eq!(second, 1);
    assert_eq!(model.video_clips().len(), 2);
    let a = &model.video_clips()[0];
    let b = &model.video_clips()[1];
    let total = a.source_range.duration.seconds() + b.source_range.duration.seconds();
    assert!((total - 4.0).abs() < 0.02, "total={total}");
    assert!((b.source_range.start.seconds() - a.source_range.end_seconds()).abs() < 0.02);
    let sa = a.time_map.speed_at(EditorModel::clip_output_duration(a));
    let sb = b.time_map.speed_at(0.0);
    assert!((sa - sb).abs() < 1e-6, "{sa} != {sb}");
    assert_valid(&model);
}

#[test]
fn reorder_and_delete_update_selection_and_undo_restores() {
    let mut model = model_with_clip();
    let source = model.selected_source().unwrap();
    model.add_clip_from_source(source, 10.0, Some(2.0)).unwrap();
    model.add_clip_from_source(source, 14.0, Some(2.0)).unwrap();
    let original_id = model.video_clips()[0].id.clone();
    assert!(model.reorder_clip(0, 2));
    assert_eq!(model.video_clips()[2].id, original_id);
    assert!(model.delete_clip(2));
    assert_eq!(model.video_clips().len(), 2);
    assert!(model.undo());
    assert_eq!(model.video_clips().len(), 3);
    assert_eq!(model.video_clips()[2].id, original_id);
    assert!(model.undo());
    assert_eq!(model.video_clips()[0].id, original_id);
    assert!(model.redo());
    assert_eq!(model.video_clips()[2].id, original_id);
}

#[test]
fn speed_key_edit_delete_and_ease_are_undoable() {
    let mut model = model_with_clip();
    let key = model.add_speed_key(0, 2.0, 0.1).expect("key");
    assert_eq!(key, 1);
    assert!(model.low_fps_at(0, 2.5));
    assert!(model.set_speed_key_ease(0, key, Ease::Smooth));
    assert_eq!(
        model.video_clips()[0].time_map.keyframes[key].ease,
        Ease::Smooth
    );
    let moved = model.move_speed_key(0, key, 3.0, 0.5).expect("moved");
    assert_eq!(moved, 1);
    assert!((model.video_clips()[0].time_map.keyframes[moved].speed - 0.5).abs() < 1e-9);
    assert!(model.delete_speed_key(0, moved));
    assert_eq!(model.video_clips()[0].time_map.keyframes.len(), 1);
    assert!(model.undo());
    assert_eq!(model.video_clips()[0].time_map.keyframes.len(), 2);
    assert!(!model.delete_speed_key(0, 0));
}

#[test]
fn save_is_json_round_trip_and_cleans_dirty_flag() {
    let mut model = model_with_clip();
    let dir = std::env::temp_dir().join(format!("hl-app-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("editlist.json");
    model.save_to(&path).expect("save");
    assert!(!model.dirty());
    let opened = EditorModel::open(&path).expect("open");
    assert_eq!(opened.video_clips().len(), 1);
    assert_eq!(opened.source_count(), 1);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_dir(&dir);
}
