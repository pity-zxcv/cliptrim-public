use std::path::PathBuf;

use hl_app::kill_review::{KillReviewStatus, KillReviewStore, contiguous_cluster};
use hl_app::model::{ClipEdge, DragUndoRecorder, EditorModel, LutTarget, SourceMeta};
use hl_editlist::{Ease, validate_editlist, validate_editlist_for_editing};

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
fn trim_start_with_speed_ramp_consumes_integrated_source() {
    // 監査 hl#14 の例: 1x → 3x のリニアランプ 1 秒。先頭 1 出力秒のトリムは
    // 2.0 ソース秒を消費する（旧実装の先頭速度近似では 1.0 にしかならず、
    // カーブと演出が半分ずれていた）。
    let mut model = model_with_clip();
    model.add_speed_key(0, 1.0, 3.0).expect("ramp end");
    assert!(model.trim_clip_output_edge(0, ClipEdge::Start, 1.0));
    let clip = &model.video_clips()[0];
    assert!(
        (clip.source_range.start.seconds() - 6.0).abs() < 0.02,
        "start={}",
        clip.source_range.start.seconds()
    );
    // カーブ本体は残り、窓だけ進む（output_offset が出力 1 秒分）。
    assert!(
        (clip.time_map.output_offset.seconds() - 1.0).abs() < 1e-6,
        "offset={}",
        clip.time_map.output_offset.seconds()
    );
    assert_valid(&model);
}

#[test]
fn trim_start_then_extend_restores_curve_and_positions() {
    // 短縮してから同量を延長すると、保存された履歴へ正確に戻る。
    let mut model = model_with_clip();
    model.add_speed_key(0, 1.0, 3.0).expect("ramp end");
    let original = model.video_clips()[0].clone();
    assert!(model.trim_clip_output_edge(0, ClipEdge::Start, 1.0));
    assert!(model.trim_clip_output_edge(0, ClipEdge::Start, -1.0));
    let clip = &model.video_clips()[0];
    assert!(
        (clip.source_range.start.seconds() - original.source_range.start.seconds()).abs() < 0.02,
        "start {} != {}",
        clip.source_range.start.seconds(),
        original.source_range.start.seconds()
    );
    assert!(
        (clip.source_range.duration.seconds() - original.source_range.duration.seconds()).abs()
            < 0.02
    );
    assert!(clip.time_map.output_offset.seconds() < 1e-6);
    // カーブの速さ分布が全域で一致する（往復で履歴が保たれた）。
    for i in 0..20 {
        let t = i as f64 * 0.08;
        assert!(
            (clip.time_map.speed_at(t) - original.time_map.speed_at(t)).abs() < 1e-6,
            "t={t}: {} != {}",
            clip.time_map.speed_at(t),
            original.time_map.speed_at(t)
        );
    }
    assert_valid(&model);
}

#[test]
fn trim_start_drops_and_shifts_effects() {
    let mut model = model_with_clip();
    model.add_impact(0, 0.5).expect("effect in cut region");
    model.add_impact(0, 2.0).expect("effect after cut");
    assert!(model.trim_clip_output_edge(0, ClipEdge::Start, 1.0));
    let effects = &model.video_clips()[0].effects;
    assert_eq!(effects.len(), 1, "先頭 1 秒の演出は落ちる");
    let hl_editlist::Effect::Impact { at, .. } = effects[0];
    assert!((at.seconds() - 1.0).abs() < 1e-6, "at={}", at.seconds());
    assert_valid(&model);
}

#[test]
fn extend_start_beyond_history_fills_at_head_speed() {
    // 履歴の無い新規クリップを延長すると、先頭速度の等速で補う。
    // 素材先頭のクランプ内で start が正確に戻り、検証にも通る。
    let mut model = model_with_clip();
    model.add_speed_key(0, 1.0, 3.0).expect("ramp end");
    assert!(model.trim_clip_output_edge(0, ClipEdge::Start, -1.0));
    let clip = &model.video_clips()[0];
    // 履歴の無い領域は先頭速度（1x）の等速で補うので、1 出力秒の延長は
    // 1 ソース秒を消費する。接続点では速度が連続する。
    assert!(
        (clip.source_range.start.seconds() - 3.0).abs() < 0.02,
        "start={}",
        clip.source_range.start.seconds()
    );
    assert!(clip.time_map.output_offset.seconds() < 1e-6);
    assert_valid(&model);
}

#[test]
fn extend_start_clamps_to_source_head_from_clip_start_not_zero() {
    // 非均一な速度カーブの履歴がある状態で素材先頭を超える延長を行うと、
    // 延長前のクリップ先頭から後ろ向きに available 秒だけ戻る（t=0 から前向きではない）。
    let mut model = EditorModel::new();
    let source = model.add_source(meta());
    model
        .add_clip_from_source(source, 0.0, Some(6.0))
        .expect("clip");
    model.add_speed_key(0, 0.0, 0.5).expect("head slow");
    model.add_speed_key(0, 1.0, 2.0).expect("tail fast");
    // 先頭 1.0s を短縮（[0,1] は 0.5x->2.0x で素材 1.25s 消費 → source_start = 1.25）。
    assert!(model.trim_clip_output_edge(0, ClipEdge::Start, 1.0));
    model.add_impact(0, 0.5).expect("impact");
    // 3.0s 延長を要求: chosen_map は [0,2] が 0.5x (1.0s)、[2,3] が 0.5x->2.0x (1.25s)。
    // available=1.25s は後ろ側の [2,3]（長さ 1.0s）でちょうど使い切るため prepend=1.0s が正解。
    assert!(model.trim_clip_output_edge(0, ClipEdge::Start, -3.0));
    let clip = &model.video_clips()[0];
    assert!(
        clip.source_range.start.seconds().abs() < 1e-3,
        "start={}",
        clip.source_range.start.seconds()
    );
    // 実際に延びたのは 1.0s なので、演出は 0.5 + 1.0 = 1.5s に移る。
    let hl_editlist::Effect::Impact { at, .. } = clip.effects[0];
    assert!(
        (at.seconds() - 1.5).abs() < 0.02,
        "impact shifted to {} instead of ~1.5",
        at.seconds()
    );
    assert_valid(&model);
}

fn three_clip_model() -> EditorModel {
    let mut model = EditorModel::new();
    let source = model.add_source(meta());
    model
        .add_clip_from_source(source, 2.0, Some(3.0))
        .expect("clip a");
    model
        .add_clip_from_source(source, 6.0, Some(3.0))
        .expect("clip b");
    model
        .add_clip_from_source(source, 10.0, Some(3.0))
        .expect("clip c");
    model
}

fn add_transition(model: &mut EditorModel, after_index: usize) {
    let id = model.video_clips()[after_index].id.clone();
    model
        .editlist_transitions_mut()
        .push(hl_editlist::TransitionEdge::crossfade(
            id,
            hl_app::model::rational(0.4),
        ));
}

#[test]
fn delete_clip_disconnects_transitions_touching_it() {
    // 監査 hl#15: A-B-C で B を消すと、A→B と B→C の両方の接続が消える。
    let mut model = three_clip_model();
    add_transition(&mut model, 0); // A → B
    add_transition(&mut model, 1); // B → C
    assert!(model.delete_clip(1));
    assert!(
        model.editlist_transitions().is_empty(),
        "両方解除される: {:?}",
        model.editlist_transitions()
    );
    assert_valid(&model);
}

#[test]
fn delete_clip_keeps_unrelated_transitions() {
    // A-B-C-D で C を消しても、接続が変わらない遷移は残らない
    // （A→B の接続自体は残る）。
    let mut model = three_clip_model();
    let source = 0usize;
    let _ = source;
    model
        .add_clip_from_source(0, 14.0, Some(3.0))
        .expect("clip d");
    add_transition(&mut model, 0); // A → B（無関係）
    assert!(model.delete_clip(2)); // C を消す
    assert_eq!(model.editlist_transitions().len(), 1, "A→B の接続は残る");
    assert_valid(&model);
}

#[test]
fn split_clip_moves_exit_transition_to_second_half() {
    let mut model = three_clip_model();
    add_transition(&mut model, 0); // A → B
    let second = model.split_clip_at(1.5).expect("split");
    assert_eq!(second, 1);
    let transitions = model.editlist_transitions();
    assert_eq!(transitions.len(), 1);
    let second_id = model.video_clips()[1].id.clone();
    assert_eq!(
        transitions[0].after_clip_id, second_id,
        "出口の遷移は後半へ移る"
    );
    assert_valid(&model);
}

#[test]
fn reorder_clip_disconnects_broken_transitions() {
    // A-B-C で A を末尾へ動かすと A→B の接続は消える。
    let mut model = three_clip_model();
    add_transition(&mut model, 0); // A → B
    assert!(model.reorder_clip(0, 2));
    assert!(
        model.editlist_transitions().is_empty(),
        "並べ替えで切れた接続は解除される"
    );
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
fn split_clip_preserves_every_ease_frame_by_frame() {
    for ease in [
        Ease::Hold,
        Ease::Linear,
        Ease::Smooth,
        Ease::EaseIn,
        Ease::EaseOut,
    ] {
        let mut model = model_with_clip();
        assert!(model.set_speed_key_ease(0, 0, ease));
        model.add_speed_key(0, 4.0, 0.25).expect("end speed key");
        let original = model.video_clips()[0].clone();
        let original_duration = EditorModel::clip_output_duration(&original);
        let split = 2.0;
        let second = model.split_clip_at(split).expect("split");
        assert_eq!(second, 1, "{ease:?}");

        let first = &model.video_clips()[0];
        let tail = &model.video_clips()[1];
        let first_duration = EditorModel::clip_output_duration(first);
        let tail_duration = EditorModel::clip_output_duration(tail);
        assert!(
            (first_duration + tail_duration - original_duration).abs() < 5e-6,
            "{ease:?}: {first_duration} + {tail_duration} != {original_duration}"
        );
        assert!(
            (tail.time_map.speed_at(0.0) - original.time_map.speed_at(split)).abs() < 2e-6,
            "{ease:?}: split speed differs"
        );

        for frame in 0..=120 {
            let local = frame as f64 / 60.0;
            let expected =
                original.source_range.start.seconds() + original.time_map.map_output_time(local);
            let actual = first.source_range.start.seconds() + first.time_map.map_output_time(local);
            assert!(
                (actual - expected).abs() < 2e-6,
                "{ease:?}: first source time differs at frame {frame}: {actual} != {expected}"
            );
        }
        for frame in 0..=600 {
            let local = frame as f64 / 60.0;
            if local >= tail_duration {
                break;
            }
            let expected = original.source_range.start.seconds()
                + original.time_map.map_output_time(split + local);
            let actual = tail.source_range.start.seconds() + tail.time_map.map_output_time(local);
            assert!(
                (actual - expected).abs() < 2e-6,
                "{ease:?}: tail source time differs at frame {frame}: {actual} != {expected}"
            );
            assert!(
                (tail.time_map.speed_at(local) - original.time_map.speed_at(split + local)).abs()
                    < 2e-6,
                "{ease:?}: tail speed differs at frame {frame}"
            );
        }
        assert_valid(&model);
    }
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

#[test]
fn materials_only_edit_saves_and_reopens() {
    // 監査 hl#1: 素材（と BGM）だけで保存した編集を再び開ける。
    // 編集中の検証ではクリップ 0 本の動画トラックを許し、書き出し用は拒否する。
    let mut model = model_with_clip();
    let dir = std::env::temp_dir().join(format!("hl-app-test-empty-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("editlist.json");
    // クリップを消して素材だけの状態にする。
    assert!(model.delete_clip(0));
    assert_eq!(model.video_clips().len(), 0);
    model.save_to(&path).expect("save");
    let opened = EditorModel::open(&path).expect("素材だけの編集を再び開ける");
    assert_eq!(opened.video_clips().len(), 0);
    assert_eq!(opened.source_count(), 1);
    // 検証モード: 編集中は許し、書き出し用は拒否する。
    let edit = opened.editlist();
    assert!(validate_editlist_for_editing(&edit).errors.is_empty());
    assert!(
        hl_editlist::validate_editlist(&edit)
            .errors
            .iter()
            .any(|issue| issue.path == "tracks[0].clips")
    );
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn windows_verbatim_media_and_lut_paths_are_normalized_at_model_boundary() {
    let mut model = model_with_clip();
    let audio = model.add_audio_track("//?/D:/obs/music.aac", 0.0);
    assert_eq!(model.audio_tracks()[audio].path, "D:/obs/music.aac");
    assert!(model.set_lut_path(LutTarget::Project, "//?/D:/obs/look.cube"));
    assert_eq!(
        model.lut(LutTarget::Project).expect("lut").path,
        "D:/obs/look.cube"
    );
}

#[test]
fn audio_track_edit_ducking_and_undo_are_model_operations() {
    let mut model = model_with_clip();
    let index = model.add_audio_track("D:/obs/music.aac", 1.0);
    assert_eq!(index, 0);
    assert!(model.move_audio_track(index, 2.0));
    assert!((model.audio_tracks()[index].start.seconds() - 2.0).abs() < 1e-9);
    assert!(model.trim_audio_track_edge(index, ClipEdge::Start, 0.5, 10.0));
    assert!((model.audio_tracks()[index].start.seconds() - 2.5).abs() < 1e-9);
    assert!((model.audio_tracks()[index].source_start.seconds() - 0.5).abs() < 1e-9);
    assert!((model.audio_tracks()[index].duration.unwrap().seconds() - 9.5).abs() < 1e-9);
    assert!(model.trim_audio_track_edge(index, ClipEdge::End, -1.5, 9.5));
    assert!((model.audio_tracks()[index].duration.unwrap().seconds() - 8.0).abs() < 1e-9);
    assert!(model.set_audio_source_start(index, 1.25));
    assert!(model.set_audio_duration(index, Some(6.0)));
    assert_eq!(model.audio_tracks()[index].duration.unwrap().seconds(), 6.0);
    assert!(model.set_audio_volume(index, 9.0));
    assert_eq!(model.audio_tracks()[index].volume, 4.0);
    assert!(model.set_audio_fades(index, 0.5, 0.75));
    assert_eq!(model.audio_tracks()[index].fade_in.seconds(), 0.5);
    assert_eq!(model.audio_tracks()[index].fade_out.seconds(), 0.75);

    let duck = model
        .add_ducking_region(index, 3.0, 2.0, 0.25)
        .expect("ducking");
    assert!(model.update_ducking_region(index, duck, 3.5, 1.5, 0.4));
    let region = model.audio_tracks()[index].ducking[duck];
    assert_eq!(region.start.seconds(), 3.5);
    assert_eq!(region.duration.seconds(), 1.5);
    assert_eq!(region.gain, 0.4);
    assert_valid(&model);
    assert!(model.remove_ducking_region(index, duck));
    assert!(model.audio_tracks()[index].ducking.is_empty());
    assert!(model.undo());
    assert_eq!(model.audio_tracks()[index].ducking.len(), 1);
    assert!(model.remove_audio_track(index));
    assert!(model.audio_tracks().is_empty());
}

#[test]
fn marker_selection_bulk_move_kind_delete_and_deviation_colors() {
    use hl_app::model::{MarkerDeviationLevel, marker_deviation_level, marker_deviation_ms};
    use hl_editlist::MarkerKind;

    let mut model = model_with_clip();
    let first = model.add_marker(1.0, MarkerKind::Downbeat);
    let second = model.add_marker(2.0, MarkerKind::Snare);
    assert_eq!(first, 0);
    assert_eq!(second, 1);
    assert!(model.select_marker(0, false));
    assert!(model.select_marker(1, true));
    assert_eq!(model.selected_marker_indices(), vec![0, 1]);
    assert!(model.move_selected_markers_frames(1));
    let frame = 1.0 / model.output_fps();
    assert!((model.markers()[0].at.seconds() - (1.0 + frame)).abs() < 1e-6);
    assert!(model.set_selected_marker_kind(MarkerKind::BassDrop));
    assert!(
        model
            .markers()
            .iter()
            .all(|m| m.kind == MarkerKind::BassDrop)
    );
    assert_valid(&model);
    assert!(model.delete_selected_markers());
    assert!(model.markers().is_empty());
    assert!(model.undo());
    assert_eq!(model.markers().len(), 2);

    assert!((marker_deviation_ms(1.02, &[1.0]).unwrap() - 20.0).abs() < 1e-9);
    assert_eq!(
        marker_deviation_level(33.0, 60.0),
        MarkerDeviationLevel::Green
    );
    assert_eq!(
        marker_deviation_level(50.0, 60.0),
        MarkerDeviationLevel::Yellow
    );
    assert_eq!(
        marker_deviation_level(80.0, 60.0),
        MarkerDeviationLevel::Red
    );
}

#[test]
fn impact_edit_and_clip_split_move_effects_with_their_output_side() {
    use hl_editlist::{Effect, PunchKind};

    let mut model = model_with_clip();
    let first = model.add_impact(0, 0.5).expect("first impact");
    assert_eq!(first, 0);
    assert!(model.set_impact_values(0, first, 1.2, 0.8, 0.6, 2.0));
    assert!(model.set_impact_punch_kind(0, first, PunchKind::CinematicPush));
    assert!(model.move_impact(0, first, 2.5));
    let second_effect = model.add_impact(0, 0.7).expect("second impact");
    assert_eq!(second_effect, 0);
    assert_eq!(model.video_clips()[0].effects.len(), 2);

    let split = model.split_clip_at(2.0).expect("split");
    assert_eq!(split, 1);
    let first_effects = &model.video_clips()[0].effects;
    let second_effects = &model.video_clips()[1].effects;
    assert_eq!(first_effects.len(), 1);
    assert_eq!(second_effects.len(), 1);
    let Effect::Impact {
        at,
        punch,
        punch_kind,
        shake,
        flash,
        intensity,
        ..
    } = &second_effects[0];
    assert!((at.seconds() - 0.5).abs() < 1e-9);
    assert_eq!(*punch_kind, PunchKind::CinematicPush);
    assert_eq!(*punch, 1.2);
    assert_eq!(*shake, 0.8);
    assert_eq!(*flash, 0.6);
    assert_eq!(*intensity, 1.0);
    assert_valid(&model);
    assert!(model.effect_density_per_10s() > 0.0);
}

#[test]
fn lut_and_output_settings_are_undoable_validated_model_operations() {
    use hl_app::model::LutTarget;
    use hl_editlist::{AudioPolicy, EncoderKind};

    let mut model = model_with_clip();
    assert!(model.set_lut_path(LutTarget::Clip(0), "D:/luts/clip.cube"));
    assert!(model.set_lut_intensity(LutTarget::Clip(0), 1.4));
    assert_eq!(model.lut(LutTarget::Clip(0)).unwrap().intensity, 1.0);
    assert!(model.set_lut_path(LutTarget::Project, "D:/luts/project.cube"));
    assert!(model.set_lut_intensity(LutTarget::Project, 0.35));
    assert!((model.lut(LutTarget::Project).unwrap().intensity - 0.35).abs() < 1e-9);
    assert_valid(&model);
    assert!(model.undo());
    assert!((model.lut(LutTarget::Project).unwrap().intensity - 0.6).abs() < 1e-9);
    assert!(model.clear_lut(LutTarget::Clip(0)));
    assert!(model.lut(LutTarget::Clip(0)).is_none());

    assert!(model.set_output_resolution(1920, 1080));
    assert!(!model.set_output_resolution(1280, 720));
    assert!(model.set_output_fps(120, 1));
    assert!((model.output_fps() - 120.0).abs() < 1e-9);
    assert!(!model.set_output_fps(12, 1));
    assert!(model.set_output_bitrate(48_000_000));
    assert!(!model.set_output_bitrate(10));
    assert!(model.set_output_encoder(EncoderKind::Software));
    assert!(model.set_audio_policy(AudioPolicy::Keep));
    assert_eq!(model.output_settings().width, 1920);
    assert_eq!(model.output_settings().encoder, EncoderKind::Software);
    assert_eq!(model.audio_policy(), AudioPolicy::Keep);
    assert_valid(&model);
}

#[test]
fn analysis_event_clip_impact_beat_import_alignment_and_analysis_ref() {
    use hl_editlist::MarkerKind;

    let mut model = EditorModel::new();
    let source = model.add_source(meta());
    let clip = model
        .create_clip_from_event(source, 10.0, 3.0, 2.0, Some("C:/cache/analysis.json"))
        .expect("event clip");
    assert_eq!(clip, 0);
    let clip_ref = &model.video_clips()[clip];
    assert!((clip_ref.source_range.start.seconds() - 7.0).abs() < 1e-9);
    assert!((clip_ref.source_range.duration.seconds() - 5.0).abs() < 1e-9);
    assert_eq!(
        clip_ref.analysis_ref.as_ref().unwrap().path,
        "C:/cache/analysis.json"
    );
    assert!(
        (model
            .source_time_to_output(clip, 10.0)
            .expect("kill output")
            - 3.0)
            .abs()
            < 1e-6
    );

    let impact = model
        .add_impact_for_source_event(clip, 10.0)
        .expect("impact");
    let hl_editlist::Effect::Impact { at, .. } = &model.video_clips()[clip].effects[impact];
    assert!((at.seconds() - 3.0).abs() < 1e-6);

    let imported = model.import_beat_markers(&[
        (3.5, MarkerKind::Downbeat, 1.0),
        (4.0, MarkerKind::Snare, 0.8),
        (3.51, MarkerKind::Snare, 0.8),
    ]);
    assert_eq!(imported, 2);
    assert_eq!(model.markers().len(), 2);

    let result = model
        .align_clip_event_to_output_time(clip, 10.0, 3.5)
        .expect("align");
    assert!((result.before_deviation_ms + 500.0).abs() < 1.0);
    assert!(result.after_deviation_ms.abs() < 1.0);
    assert!(result.speed_scale < 1.0);
    assert!(
        (model
            .source_time_to_output(clip, 10.0)
            .expect("aligned output")
            - 3.5)
            .abs()
            < 1e-6
    );
    assert_valid(&model);
    assert!(model.undo());
    assert!(
        (model.video_clips()[clip].time_map.keyframes[0].speed - 1.0).abs() < 1e-9,
        "undo restores the timeMap speed"
    );

    assert_eq!(
        model.attach_analysis_ref_for_source_path("D:/obs/source.mp4", "C:/cache/analysis.json"),
        0,
        "clip already has an analysisRef"
    );

    let second = model
        .create_clip_from_event(source, 12.0, 1.0, 1.0, None)
        .expect("second event clip");
    assert_eq!(
        model.attach_analysis_ref_for_source_path(
            r"\\?\D:\obs\source.mp4",
            "C:/cache/analysis.json"
        ),
        1,
        "canonical Windows verbatim paths still match the source"
    );
    assert_eq!(
        model.video_clips()[second]
            .analysis_ref
            .as_ref()
            .unwrap()
            .path,
        "C:/cache/analysis.json"
    );
}

fn normalized_absolute(path: &std::path::Path) -> PathBuf {
    use std::path::Component;
    let absolute = std::path::absolute(path).unwrap();
    let mut out = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[test]
fn save_as_rebases_relative_media_paths_to_the_new_folder() {
    use hl_editlist::resolve_editlist_path;

    let unique = format!(
        "hl-app-save-as-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    );
    let root = std::env::temp_dir().join(unique);
    let old_dir = root.join("old/project");
    let new_dir = root.join("shared/elsewhere");
    std::fs::create_dir_all(&old_dir).unwrap();
    std::fs::create_dir_all(&new_dir).unwrap();
    let old_path = old_dir.join("edit.json");
    let new_path = new_dir.join("edit.json");

    let mut model = EditorModel::new();
    let source = model.add_source(SourceMeta {
        path: PathBuf::from("media/input.mp4"),
        fps: 60.0,
        width: 320,
        height: 192,
        duration_seconds: 4.0,
    });
    model.add_clip_from_source(source, 0.0, Some(2.0)).unwrap();
    // 最初の保存を開き直すことで、相対パスは old/project 基準として確定させる。
    model.save_to(&old_path).unwrap();
    let mut model = EditorModel::open(&old_path).unwrap();
    let original_target = resolve_editlist_path(&old_dir, model.source_path(0).unwrap());

    model.save_to(&new_path).unwrap();
    let moved = model.source_path(0).unwrap().to_string();
    assert!(!PathBuf::from(&moved).is_absolute(), "moved={moved}");
    assert_eq!(
        normalized_absolute(&resolve_editlist_path(&new_dir, &moved)),
        normalized_absolute(&original_target),
        "Save As must preserve the media target across base directories"
    );
    let reopened = EditorModel::open(&new_path).unwrap();
    assert_eq!(
        normalized_absolute(&resolve_editlist_path(
            &new_dir,
            reopened.source_path(0).unwrap()
        )),
        normalized_absolute(&original_target)
    );

    // Save As は undo 履歴のスナップショットも同じ基準へ移す。履歴側が旧基準の
    // 相対パスのままだと、undo した瞬間に新フォルダーから解決して素材を見失う。
    let mut model = EditorModel::open(&old_path).unwrap();
    model.add_marker(1.0, hl_editlist::MarkerKind::Downbeat);
    model.save_to(&new_path).unwrap();
    assert!(model.undo());
    assert_eq!(
        normalized_absolute(&resolve_editlist_path(
            &new_dir,
            model.source_path(0).unwrap()
        )),
        normalized_absolute(&original_target)
    );
    let _ = std::fs::remove_dir_all(&root);
}
#[test]
fn output_time_to_source_maps_playhead_back_to_source_time() {
    let model = model_with_clip();
    let (clip, source, source_time) = model
        .output_time_to_source(1.0)
        .expect("output position is inside clip");
    assert_eq!(clip, 0);
    assert_eq!(source, 0);
    assert!((source_time - 5.0).abs() < 1e-6);
    assert!(EditorModel::new().output_time_to_source(0.0).is_none());
}

#[test]
fn create_clip_from_event_span_covers_first_pre_pad_to_last_post_pad() {
    let mut model = EditorModel::new();
    let source = model.add_source(meta());
    let clip = model
        .create_clip_from_event_span(source, 10.0, 14.0, 3.0, 2.0, Some("cache/analysis.json"))
        .expect("span clip");
    let created = &model.video_clips()[clip];
    assert!((created.source_range.start.seconds() - 7.0).abs() < 1e-6);
    assert!((created.source_range.end_seconds() - 16.0).abs() < 1e-6);
    assert_eq!(
        created.analysis_ref.as_ref().expect("analysis ref").path,
        "cache/analysis.json"
    );
    assert_valid(&model);
}

#[test]
fn audition_editlist_for_unplaced_event_uses_appended_single_clip_and_keeps_audio() {
    let model = model_with_clip();
    let source = model.selected_source().expect("source");
    let (edit, start, end) = model
        .audition_editlist_for_event(source, 12.0, 3.0, 2.0, None)
        .expect("audition edit");
    assert!(validate_editlist(&edit).errors.is_empty());
    assert_eq!(edit.project.audio_policy, hl_editlist::AudioPolicy::Keep);
    assert_eq!(edit.tracks[0].clips.len(), 2);
    let audition = edit.tracks[0].clips.last().expect("audition clip");
    assert!((audition.source_range.start.seconds() - 9.0).abs() < 1e-6);
    assert!((audition.source_range.end_seconds() - 14.0).abs() < 1e-6);
    assert!((start - 4.0).abs() < 1e-6);
    assert!((end - 9.0).abs() < 1e-6);
}

#[test]
fn audition_editlist_for_placed_event_clamps_loop_to_owning_clip() {
    let model = model_with_clip();
    let (edit, start, end) = model
        .audition_editlist_for_placed_event(0, 5.0, 3.0, 2.0)
        .expect("placed audition");
    assert!(validate_editlist(&edit).errors.is_empty());
    assert_eq!(edit.project.audio_policy, hl_editlist::AudioPolicy::Keep);
    assert!((start - 0.0).abs() < 1e-6);
    assert!((end - 3.0).abs() < 1e-6);
}

#[test]
fn kill_review_store_and_contiguous_cluster_follow_candidate_rules() {
    let mut store = KillReviewStore::default();
    assert_eq!(
        store.status_for(10.0, "ownKillCandidate"),
        KillReviewStatus::Unreviewed
    );
    store.set_status(10.0, "ownKillCandidate", false, KillReviewStatus::Hold);
    assert_eq!(
        store.status_for(10.01, "ownKillCandidate"),
        KillReviewStatus::Hold
    );
    store.set_status(10.0, "ownKillCandidate", false, KillReviewStatus::Rejected);
    assert_eq!(store.candidates.len(), 1);
    assert_eq!(
        store.status_for(10.0, "ownKillCandidate"),
        KillReviewStatus::Rejected
    );
    assert!(store.upsert_manual(12.0));
    assert!(!store.upsert_manual(12.01));
    assert_eq!(store.manual_candidates().count(), 1);

    let times = [10.0, 14.5, 15.0, 22.0, 30.0];
    assert_eq!(contiguous_cluster(&times, 15.0, 5.0), Some((0, 2)));
    assert_eq!(contiguous_cluster(&times, 22.0, 5.0), Some((3, 3)));
    assert_eq!(contiguous_cluster(&times, 30.0, 5.0), Some((4, 4)));
}
#[test]
fn kill_review_sidecar_round_trips_and_corrupt_data_fails_open() {
    let dir = std::env::temp_dir().join(format!("hl-review-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let cache_path = dir.join("analysis-test.json");
    let mut store = KillReviewStore::default();
    store.set_status(10.0, "ownKillCandidate", false, KillReviewStatus::Hold);
    assert!(store.upsert_manual(12.0));
    hl_app::analysis::save_kill_review(&cache_path, &store).expect("save review");
    let loaded = hl_app::analysis::load_kill_review(&cache_path);
    assert_eq!(loaded, store);

    std::fs::write(hl_app::analysis::review_meta_path(&cache_path), "not json").unwrap();
    assert_eq!(
        hl_app::analysis::load_kill_review(&cache_path),
        KillReviewStore::default()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

fn test_root(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "hl-app-{name}-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&root).unwrap();
    root
}

#[test]
fn save_uses_exclusive_temp_and_complete_json_even_when_legacy_tmp_exists() {
    let root = test_root("exclusive-save");
    let path = root.join("editlist.json");
    let legacy_tmp = root.join("editlist.json.tmp");
    std::fs::write(&legacy_tmp, b"not json").unwrap();
    let mut model = model_with_clip();
    model.save_to(&path).unwrap();
    model.add_marker(1.0, hl_editlist::MarkerKind::Manual);
    model.save_to(&path).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    let parsed: hl_editlist::EditList = serde_json::from_str(&text).expect("complete json");
    assert!(validate_editlist(&parsed).errors.is_empty());
    let temp_names = std::fs::read_dir(&root)
        .unwrap()
        .filter_map(|entry| entry.ok().map(|entry| entry.file_name()))
        .filter(|name| name.to_string_lossy().ends_with(".tmp"))
        .collect::<Vec<_>>();
    assert_eq!(
        temp_names.len(),
        1,
        "only the pre-existing legacy file remains"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn save_as_preserves_media_and_unrelated_json() {
    let root = test_root("preserve-inputs");
    let video = root.join("source.mp4");
    let other = root.join("report.json");
    std::fs::write(&video, b"video").unwrap();
    std::fs::write(&other, b"{}").unwrap();
    let mut model = EditorModel::new();
    model.add_source(SourceMeta {
        path: video.clone(),
        ..meta()
    });
    for path in [&video, &other] {
        assert!(model.save_to(path).is_err());
        assert!(model.save_to_allowing_external_overwrite(path).is_err());
    }
    assert_eq!(std::fs::read(video).unwrap(), b"video");
    assert_eq!(std::fs::read(other).unwrap(), b"{}");
    let project = root.join("project.json");
    let mut owner = model_with_clip();
    owner.save_to(&project).unwrap();
    std::fs::write(&project, b"{}").unwrap();
    assert!(owner.save_to_allowing_external_overwrite(&project).is_err());
    assert_eq!(std::fs::read(project).unwrap(), b"{}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn concurrent_saves_leave_one_complete_json_document() {
    let root = test_root("concurrent-save");
    let path = root.join("editlist.json");
    let mut base = model_with_clip();
    base.save_to(&path).unwrap();
    let mut a = EditorModel::open(&path).unwrap();
    let mut b = EditorModel::open(&path).unwrap();
    a.add_marker(1.0, hl_editlist::MarkerKind::Manual);
    b.add_marker(2.0, hl_editlist::MarkerKind::Manual);
    let path_a = path.clone();
    let path_b = path.clone();
    let ta = std::thread::spawn(move || a.save_to(&path_a));
    let tb = std::thread::spawn(move || b.save_to(&path_b));
    ta.join().unwrap().unwrap();
    tb.join().unwrap().unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    let parsed: hl_editlist::EditList = serde_json::from_str(&text).expect("one complete json");
    assert!(validate_editlist(&parsed).errors.is_empty());
    assert_eq!(parsed.markers.len(), 1);
    let unexpected_tmp = std::fs::read_dir(&root)
        .unwrap()
        .filter_map(|entry| entry.ok().map(|entry| entry.file_name()))
        .any(|name| name.to_string_lossy().ends_with(".tmp"));
    assert!(!unexpected_tmp, "temporary files must be cleaned or moved");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn failed_save_keeps_current_project_dirty_and_existing_path() {
    let root = test_root("failed-save");
    let good = root.join("project-a.json");
    let blocker = root.join("not-a-directory");
    std::fs::write(&blocker, b"file").unwrap();
    let bad = blocker.join("project-b.json");
    let mut model = model_with_clip();
    model.save_to(&good).unwrap();
    model.add_marker(1.0, hl_editlist::MarkerKind::Manual);
    assert!(model.save_to(&bad).is_err());
    assert!(model.dirty());
    assert_eq!(model.file_path(), Some(good.as_path()));
    assert!(model.editlist_json().unwrap().contains("marker-"));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn undo_back_to_saved_revision_clears_dirty_and_redo_marks_it_again() {
    let root = test_root("clean-undo");
    let path = root.join("project.json");
    let mut model = model_with_clip();
    model.save_to(&path).unwrap();
    assert!(!model.dirty());
    model.add_marker(1.0, hl_editlist::MarkerKind::Manual);
    assert!(model.dirty());
    assert!(model.undo());
    assert!(!model.dirty(), "undo returned to the saved EditList");
    assert!(model.redo());
    assert!(model.dirty());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn drag_undo_waits_for_first_change_and_groups_one_hundred_moves() {
    let mut model = model_with_clip();
    model.add_marker(1.0, hl_editlist::MarkerKind::Manual);
    assert!(model.undo());
    assert_eq!(model.redo_depth(), 1);

    let mut drag = DragUndoRecorder::default();
    drag.begin_drag();
    drag.finish_drag();
    assert_eq!(
        model.redo_depth(),
        1,
        "selection-only click must not clear redo"
    );
    assert!(model.redo());
    assert!(model.editlist_json().unwrap().contains("marker-"));

    let before_undo = model.undo_depth();
    let before_drag = model.editlist_json().unwrap();
    drag.begin_drag();
    for _ in 0..100 {
        drag.record_once(&mut model);
        assert!(model.move_markers_no_record(&[0], 0.001));
    }
    drag.finish_drag();
    assert!(!drag.recorded());
    assert_eq!(model.undo_depth(), before_undo + 1);
    assert!(model.undo());
    assert_eq!(model.editlist_json().unwrap(), before_drag);
}

#[test]
fn cumulative_clip_spans_match_legacy_per_clip_spans_for_mixed_timemaps() {
    let mut model = model_with_clip();
    let source = model.selected_source().unwrap();
    model.add_clip_from_source(source, 8.0, Some(4.0)).unwrap();
    model.add_clip_from_source(source, 14.0, Some(4.0)).unwrap();
    model.add_speed_key(1, 1.0, 0.5).unwrap();
    model.add_speed_key(1, 2.0, 2.0).unwrap();
    let spans = model.clip_spans();
    assert_eq!(spans.len(), 3);
    for (index, span) in spans.iter().copied().enumerate() {
        let legacy = model.clip_span(index).unwrap();
        assert!((span.0 - legacy.0).abs() < 1e-9);
        assert!((span.1 - legacy.1).abs() < 1e-9);
    }
}

#[test]
fn adding_source_material_does_not_create_timeline_clip() {
    let mut model = EditorModel::new();
    let source = model.add_source(meta());
    assert_eq!(source, 0);
    assert_eq!(model.source_count(), 1);
    assert!(model.video_clips().is_empty());
}

#[test]
fn batch_beat_alignment_uses_one_undo_and_lands_on_zero_ms() {
    let mut model = EditorModel::new();
    let source = model.add_source(meta());
    let first = model
        .create_clip_from_event(source, 10.0, 3.0, 2.0, None)
        .unwrap();
    let second = model
        .create_clip_from_event(source, 20.0, 3.0, 2.0, None)
        .unwrap();
    model.add_marker(3.2, hl_editlist::MarkerKind::Downbeat);
    model.add_marker(8.2, hl_editlist::MarkerKind::Downbeat);
    let undo_before = model.undo_depth();
    let reports = model
        .align_clip_events_to_nearest_markers(&[(first, 10.0), (second, 20.0)])
        .expect("batch align");
    assert_eq!(reports.len(), 2);
    assert_eq!(model.undo_depth(), undo_before + 1);
    for report in &reports {
        assert!(
            report.after_deviation_ms.abs() < 0.1,
            "after={}ms",
            report.after_deviation_ms
        );
    }
    let first_out = model.source_time_to_output(first, 10.0).unwrap();
    let second_out = model.source_time_to_output(second, 20.0).unwrap();
    assert!((first_out - 3.2).abs() < 0.0002, "first={first_out}");
    assert!((second_out - 8.2).abs() < 0.0002, "second={second_out}");
    assert!(model.undo());
    assert!((model.source_time_to_output(first, 10.0).unwrap() - 3.0).abs() < 1e-6);
    assert!((model.source_time_to_output(second, 20.0).unwrap() - 8.0).abs() < 1e-6);
}

#[test]
fn frost_timeline_layout_uses_the_mock_lane_positions() {
    let layout = hl_app::ui::timeline_layout(false);
    assert_eq!(layout.analysis_y, 100.0);
    assert_eq!(layout.analysis_h, 28.0);
    assert_eq!(layout.marker_y, 128.0);
    assert_eq!(layout.marker_h, 28.0);
    assert_eq!(layout.scroll_y, 196.0);
    assert_eq!(layout.timeline_h, 248.0);
}

#[test]
fn failed_batch_alignment_rolls_back_without_redo_or_extra_undo() {
    let mut model = EditorModel::new();
    let source = model.add_source(meta());
    let first = model
        .create_clip_from_event(source, 10.0, 3.0, 2.0, None)
        .unwrap();
    let second = model
        .create_clip_from_event(source, 20.0, 3.0, 2.0, None)
        .unwrap();
    model.add_marker(3.1, hl_editlist::MarkerKind::Downbeat);
    model.add_marker(4.4, hl_editlist::MarkerKind::Downbeat);
    let undo_before = model.undo_depth();
    let redo_before = model.redo_depth();
    let first_time_map = model.video_clips()[first].time_map.clone();
    let second_time_map = model.video_clips()[second].time_map.clone();

    let result = model.align_clip_events_to_nearest_markers(&[(first, 10.0), (second, 17.2)]);

    assert!(result.is_err());
    assert_eq!(model.undo_depth(), undo_before);
    assert_eq!(model.redo_depth(), redo_before);
    assert_eq!(model.video_clips()[first].time_map, first_time_map);
    assert_eq!(model.video_clips()[second].time_map, second_time_map);
}

#[test]
fn beat_alignment_uses_source_consumption_for_nonlinear_speed_curves() {
    let mut model = EditorModel::new();
    let source = model.add_source(meta());
    let clip = model
        .create_clip_from_event(source, 10.0, 3.0, 2.0, None)
        .unwrap();
    model.add_speed_key(clip, 1.0, 1.5).unwrap();
    model.add_speed_key(clip, 2.0, 0.4).unwrap();
    model.add_speed_key(clip, 2.6, 1.2).unwrap();
    let before = model.source_time_to_output(clip, 10.0).unwrap();
    let target = before + 0.1;

    let report = model
        .align_clip_event_to_output_time(clip, 10.0, target)
        .expect("align nonlinear curve");

    assert!(report.after_deviation_ms.abs() < 0.02);
    let after = model.source_time_to_output(clip, 10.0).unwrap();
    assert!(
        (after - target).abs() < 0.00002,
        "after={after} target={target}"
    );
}

#[test]
fn failed_single_alignment_does_not_create_an_undo_step() {
    let mut model = EditorModel::new();
    let source = model.add_source(meta());
    let clip = model
        .create_clip_from_event(source, 20.0, 3.0, 2.0, None)
        .unwrap();
    let undo_before = model.undo_depth();
    let time_map = model.video_clips()[clip].time_map.clone();

    let result = model.align_clip_event_to_output_time(clip, 17.2, 0.018);

    assert!(result.is_err());
    assert_eq!(model.undo_depth(), undo_before);
    assert_eq!(model.video_clips()[clip].time_map, time_map);
}

#[test]
fn auto_draft_adoption_is_one_undo_step() {
    let mut model = model_with_clip();
    let original_id = model.video_clips()[0].id.clone();
    let undo_before = model.undo_depth();
    let mut draft = model.editlist();
    draft.tracks[0].clips[0].id = "clip-99".into();

    model.adopt_auto_draft(draft).expect("adopt draft");

    assert_eq!(model.undo_depth(), undo_before + 1);
    assert_eq!(model.video_clips()[0].id, "clip-99");
    assert!(model.undo());
    assert_eq!(model.video_clips()[0].id, original_id);
    assert_eq!(model.undo_depth(), undo_before);
}
