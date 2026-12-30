use super::*;

fn edit_with_speed_curve(ease: hl_editlist::Ease) -> EditList {
    serde_json::from_value(serde_json::json!({
        "schemaVersion": 1,
        "project": {
            "output": {
                "width": 1920,
                "height": 1080,
                "fps": { "num": 60, "den": 1 },
                "codec": "h264",
                "bitrate": 12_000_000
            },
            "audioPolicy": "mute"
        },
        "sources": [{
            "id": "s1",
            "path": "source.mp4",
            "fps": 60.0,
            "width": 1920,
            "height": 1080,
            "duration": { "value": 20, "rate": 1 },
            "colorSpace": "bt709Limited",
            "sourceType": "replayPov"
        }],
        "tracks": [{
            "id": "v1",
            "kind": "video",
            "clips": [{
                "id": "c1",
                "sourceId": "s1",
                "sourceRange": {
                    "start": { "value": 10, "rate": 1 },
                    "duration": { "value": 6, "rate": 1 }
                },
                "timeMap": {
                    "keyframes": [
                        { "t": { "value": 0, "rate": 1 }, "speed": 1.0, "ease": ease },
                        { "t": { "value": 2, "rate": 1 }, "speed": 3.0, "ease": "linear" }
                    ]
                },
                "frameSynthesis": { "mode": "nearest" }
            }]
        }]
    }))
    .unwrap()
}

#[test]
fn proxy_segment_preserves_speed_curve_frame_by_frame_for_every_ease() {
    for ease in [
        hl_editlist::Ease::Hold,
        hl_editlist::Ease::Linear,
        hl_editlist::Ease::Smooth,
        hl_editlist::Ease::EaseIn,
        hl_editlist::Ease::EaseOut,
    ] {
        let edit = edit_with_speed_curve(ease);
        let start = 0.5;
        let end = 1.5;
        let (segment, _) = segment_editlist(&edit, start, end).expect("segment");
        let original = &edit.tracks[0].clips[0];
        let cut = &segment.tracks[0].clips[0];
        assert!(cut.time_map.output_offset.seconds() > 0.0, "{ease:?}");
        for frame in 0..=60 {
            let local = frame as f64 / 60.0;
            let expected = original.source_range.start.seconds()
                + original.time_map.map_output_time(start + local);
            let actual = cut.source_range.start.seconds() + cut.time_map.map_output_time(local);
            assert!(
                (actual - expected).abs() < 2e-6,
                "{ease:?}: source time differs at frame {frame}: {actual} != {expected}"
            );
            assert!(
                (cut.time_map.speed_at(local) - original.time_map.speed_at(start + local)).abs()
                    < 2e-6,
                "{ease:?}: speed differs at frame {frame}"
            );
        }
        let consumed = cut.source_range.duration.seconds();
        assert!(
            (cut.time_map.output_duration_for_source_duration(consumed) - (end - start)).abs()
                < 5e-6,
            "{ease:?}: segment output length differs"
        );
        assert!(
            validate_editlist(&segment).errors.is_empty(),
            "{ease:?}: segment validation failed"
        );
    }
}

#[test]
fn proxy_segment_clamps_frame_rounded_style_consumption_to_source_end() {
    let mut edit = edit_with_speed_curve(hl_editlist::Ease::Linear);
    edit.sources[0].duration = rational_time(2.0);
    let clip = &mut edit.tracks[0].clips[0];
    clip.source_range.start = RationalTime::ZERO;
    clip.source_range.duration = rational_time(2.0);
    clip.time_map = hl_editlist::TimeMap::constant(1.0);

    let style = builtin_style_library()
        .style("frost-velocity")
        .expect("style")
        .clone();
    apply_style_to_editlist(
        &mut edit,
        &style,
        StyleTarget::Clip {
            clip_id: "c1".into(),
            anchor_source_time: 1.0,
            grade: hl_editlist::KillGrade::Multi,
        },
    )
    .expect("apply style");

    let output_end = shared_timeline_duration(&edit);
    // タイムライン長はフレーム格子に揃っている（監査 hl#16）。丸めで
    // 伸びた分の消費がソース端を超えることを直接確かめる。
    assert!(
        edit.tracks[0].clips[0].time_map.map_output_time(output_end) > 2.0,
        "test must reproduce frame-grid consumption past the 2s source: {}",
        edit.tracks[0].clips[0].time_map.map_output_time(output_end)
    );

    let (segment, _) = segment_editlist(&edit, 0.0, output_end).expect("segment");
    let range = segment.tracks[0].clips[0].source_range;
    assert!(
        range.end_seconds() <= 2.0 + 1e-9,
        "range end {} was not clamped",
        range.end_seconds()
    );
    assert!(
        validate_editlist(&segment).errors.is_empty(),
        "segment validation failed: {:?}",
        validate_editlist(&segment).errors
    );
}

#[test]
fn structured_project_tools_write_empty_scaffold_and_normalize_paths() {
    let root = std::env::temp_dir().join(format!("hl-mcp-tools-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let server = HlMcpServer::new(&root).expect("server");
    let mut edit = edit_with_speed_curve(hl_editlist::Ease::Linear);
    edit.tracks[0].clips.clear();
    atomic_json::write(&root.join("edit.json"), &edit).unwrap();
    std::fs::write(root.join("music.wav"), b"RIFFtest").unwrap();
    std::fs::write(root.join("look.cube"), b"TITLE test").unwrap();

    let audio_path = root.join("music.wav").canonicalize().unwrap();
    let audio_response = server
        .add_audio_track(Parameters(AddAudioTrackInput {
            editlist_path: "edit.json".into(),
            path: audio_path.to_string_lossy().to_string(),
            audio_track_id: Some("music".into()),
            start: Some(0.0),
            source_start: None,
            duration_seconds: Some(12.0),
            volume: Some(0.8),
        }))
        .expect("add audio");
    assert_eq!(audio_response.0["written"], json!(true));
    assert_eq!(audio_response.0["audioTrackId"], json!("music"));
    let normalized = audio_response.0["normalizedPath"].as_str().unwrap();
    assert!(!normalized.contains("//?/") && !normalized.contains("\\\\?\\"));

    let output_response = server
        .set_project_output(Parameters(SetProjectOutputInput {
            editlist_path: "edit.json".into(),
            width: Some(1080),
            height: Some(1920),
            fps: Some(60.0),
            codec: None,
            bitrate: None,
            encoder: None,
            encoder_quality: None,
            bit_depth: None,
            transfer: None,
            delivery_aspect: Some(DeliveryAspect::Vertical9x16),
            delivery_mode: Some(DeliveryMode::CropCenter),
            clear_delivery: None,
        }))
        .expect("set output");
    assert_eq!(output_response.0["written"], json!(true));
    assert_eq!(output_response.0["delivery"]["aspect"], json!("9:16"));

    let lut_path = root.join("look.cube").canonicalize().unwrap();
    let lut_response = server
        .set_lut(Parameters(SetLutInput {
            editlist_path: "edit.json".into(),
            path: Some(lut_path.to_string_lossy().to_string()),
            intensity: Some(0.65),
            clip_id: None,
            clear: None,
        }))
        .expect("set lut");
    assert_eq!(lut_response.0["written"], json!(true));
    let lut_path_text = lut_response.0["lut"]["path"].as_str().unwrap();
    assert!(!lut_path_text.contains("//?/") && !lut_path_text.contains("\\\\?\\"));

    let written: EditList = atomic_json::read(&root.join("edit.json")).unwrap().unwrap();
    assert_eq!(written.audio_tracks.len(), 1);
    assert_eq!(written.audio_tracks[0].id, "music");
    assert_eq!(written.project.output.width, 1080);
    assert!(written.project.lut.is_some());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn proxy_segment_retargets_and_trims_transition_overlap() {
    let mut edit = edit_with_speed_curve(hl_editlist::Ease::Linear);
    for clip in &mut edit.tracks[0].clips {
        clip.time_map = hl_editlist::TimeMap::constant(1.0);
    }
    let mut second = edit.tracks[0].clips[0].clone();
    second.id = "c2".into();
    edit.tracks[0].clips.push(second);
    edit.transitions
        .push(hl_editlist::TransitionEdge::crossfade(
            "c1",
            rational_time(0.5),
        ));

    let (segment, _) = segment_editlist(&edit, 5.75, 6.25).expect("segment");
    assert_eq!(segment.tracks[0].clips.len(), 2);
    assert_eq!(segment.transitions.len(), 1);
    let transition = &segment.transitions[0];
    assert_eq!(transition.after_clip_id, "c1-segment-0");
    assert!(
        (transition.duration.seconds() - 0.25).abs() < 1e-6,
        "duration {}",
        transition.duration.seconds()
    );
    assert!(
        validate_editlist(&segment).errors.is_empty(),
        "segment validation failed: {:?}",
        validate_editlist(&segment).errors
    );
    let layout = hl_editlist::timeline_frame_layout(&segment);
    assert_eq!(layout.total_frames, 30);
}

#[test]
fn job_artifact_paths_are_transaction_specific() {
    let requested = Path::new("renders").join("proxy.mp4");
    let (output, segment) = job_artifact_paths(&requested, "transaction-1");
    assert_eq!(output, Path::new("renders").join("proxy-transaction-1.mp4"));
    assert_eq!(
        segment,
        Path::new("renders").join("proxy-transaction-1.segment.editlist.json")
    );
    assert_ne!(output, requested);
    assert_ne!(segment, requested.with_extension("segment.editlist.json"));

    let collision_shape = Path::new("project").join("edit");
    let (_, collision_safe_segment) = job_artifact_paths(&collision_shape, "transaction-1");
    assert_ne!(
        collision_safe_segment,
        Path::new("project").join("edit.segment.editlist.json"),
        "a source EditList with the old byproduct name must not be overwritten"
    );
}

#[test]
fn beat_event_alignment_uses_timemap_output_time_with_speed_changes() {
    let root = std::env::temp_dir().join(format!("hl-mcp-timemap-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("analysis.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "schemaVersion": 1,
            "media": {
                "path": "source.mp4",
                "fileSize": 1,
                "durationSeconds": 20.0,
                "container": "mp4"
            },
            "events": [{
                "time": 14.0,
                "type": "ownKillCandidate",
                "confidence": 0.9,
                "details": {}
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    let edit: EditList = serde_json::from_value(serde_json::json!({
        "schemaVersion": 1,
        "project": {
            "output": {
                "width": 1920,
                "height": 1080,
                "fps": { "num": 60, "den": 1 },
                "codec": "h264",
                "bitrate": 12_000_000
            },
            "audioPolicy": "mute"
        },
        "sources": [{
            "id": "s1",
            "path": "source.mp4",
            "fps": 60.0,
            "width": 1920,
            "height": 1080,
            "duration": { "value": 20, "rate": 1 },
            "colorSpace": "bt709Limited",
            "sourceType": "replayPov"
        }],
        "tracks": [{
            "id": "v1",
            "kind": "video",
            "clips": [{
                "id": "c1",
                "sourceId": "s1",
                "sourceRange": {
                    "start": { "value": 10, "rate": 1 },
                    "duration": { "value": 6, "rate": 1 }
                },
                "timeMap": {
                    "keyframes": [
                        { "t": { "value": 0, "rate": 1 }, "speed": 1.0, "ease": "linear" },
                        { "t": { "value": 2, "rate": 1 }, "speed": 3.0, "ease": "linear" }
                    ]
                },
                "frameSynthesis": { "mode": "nearest" },
                "effects": [{
                    "kind": "impact",
                    "at": { "value": 2, "rate": 1 },
                    "punch": 1.0,
                    "shake": 1.0,
                    "flash": 1.0,
                    "intensity": 1.0
                }],
                "analysisRef": { "path": "analysis.json" }
            }]
        }],
        "markers": [{
            "id": "beat-1",
            "at": { "value": 202, "rate": 100 },
            "kind": "downbeat",
            "weight": 1.0
        }]
    }))
    .unwrap();

    let details = validation_details(&edit, &root);
    let rows = details["beatEventAlignment"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "details: {details:#}");
    let row = &rows[0];
    assert_eq!(row["eventType"], "ownKillCandidate");
    // speed is linearly ramped 1x -> 3x over output [0,2], so the first
    // 2 output seconds consume exactly 4 source seconds. A source event at
    // 14s in a clip starting at 10s is therefore at output 2.0s, not 4.0s.
    assert!((row["eventLocalOutputTime"].as_f64().unwrap() - 2.0).abs() < 0.001);
    assert!((row["eventOutputTime"].as_f64().unwrap() - 2.0).abs() < 0.001);
    assert!((row["markerMinusEventMs"].as_f64().unwrap() - 20.0).abs() < 0.1);
    assert!((row["markerMinusEventFrames"].as_f64().unwrap() - 1.2).abs() < 0.01);
    let audio_rows = details["audioAlignment"].as_array().unwrap();
    assert_eq!(audio_rows.len(), 1, "details: {details:#}");
    assert!(audio_rows[0]["nearestEventDeltaMs"].as_f64().unwrap() < 1.0);
    assert!((audio_rows[0]["nearestBeatDeltaMs"].as_f64().unwrap() - 20.0).abs() < 0.1);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn proxy_segment_keeps_music_in_original_output_times() {
    // 監査 hl#21: 音声床は元の出力時間軸のまま保持し、フェードの経過と
    // ダッキング区間がプロキシで正しく再現されるようにする。
    let mut edit = edit_with_speed_curve(hl_editlist::Ease::Linear);
    // 速度カーブでタイムラインが縮まないよう等速にして、区間が確実に交差するようにする。
    for clip in &mut edit.tracks[0].clips {
        clip.time_map = hl_editlist::TimeMap::constant(1.0);
    }
    let timeline_end = shared_timeline_duration(&edit);
    assert!(timeline_end > 4.5, "timeline {timeline_end}");
    edit.audio_tracks.push(hl_editlist::AudioTrack {
        id: "bgm".into(),
        path: "bgm.wav".into(),
        start: rational_time(1.0),
        source_start: rational_time(0.5),
        duration: None,
        volume: 1.0,
        fade_in: rational_time(2.0),
        fade_out: rational_time(1.0),
        ducking: vec![hl_editlist::DuckingRegion {
            start: rational_time(2.0),
            duration: rational_time(1.0),
            gain: 0.3,
        }],
    });
    edit.audio_tracks.push(hl_editlist::AudioTrack {
        id: "outside".into(),
        path: "outside.wav".into(),
        start: rational_time(20.0),
        source_start: rational_time(0.0),
        duration: Some(rational_time(1.0)),
        volume: 1.0,
        fade_in: rational_time(0.0),
        fade_out: rational_time(0.0),
        ducking: Vec::new(),
    });

    let (segment, segment_start) = segment_editlist(&edit, 3.0, 4.0).expect("segment");
    assert!(segment_start > 2.9 && segment_start <= 3.0);
    assert_eq!(segment.audio_tracks.len(), 1, "区間外のトラックは落ちる");
    let track = &segment.audio_tracks[0];
    assert_eq!(track.id, "bgm");
    // 時刻はずらさない — start/sourceStart/ducking は元のまま。
    assert!((track.start.seconds() - 1.0).abs() < 1e-9);
    assert!((track.source_start.seconds() - 0.5).abs() < 1e-9);
    assert!((track.ducking[0].start.seconds() - 2.0).abs() < 1e-9);
    // duration 省略は元のタイムライン終端で確定させる。
    let duration = track.duration.expect("materialized").seconds();
    assert!(
        (duration - (timeline_end - 1.0)).abs() < 1e-6,
        "duration {duration} != timeline_end {timeline_end} - 1.0"
    );
    assert!(
        validate_editlist(&segment).errors.is_empty(),
        "segment validation failed: {:?}",
        validate_editlist(&segment).errors
    );
}

#[test]
fn proxy_segment_transition_progress_reproduces_original_weights() {
    // 監査 hl#21: 区間の端で切り詰められたクロスフェードは、補正後の重みが
    // 元のタイムラインの同時刻と一致しなければならない。
    let mut edit = edit_with_speed_curve(hl_editlist::Ease::Linear);
    for clip in &mut edit.tracks[0].clips {
        clip.time_map = hl_editlist::TimeMap::constant(1.0);
    }
    let mut second = edit.tracks[0].clips[0].clone();
    second.id = "c2".into();
    edit.tracks[0].clips.push(second);
    edit.transitions
        .push(hl_editlist::TransitionEdge::crossfade(
            "c1",
            rational_time(1.0),
        ));

    let fps = 60.0;
    let original_layout = hl_editlist::timeline_frame_layout(&edit);
    // クリップは 6 秒ずつ、重なり 1 秒。若い側は 5.0 秒（300 フレーム）から。
    let younger_orig = original_layout.clip_starts[1] as f64;
    let overlap_orig = original_layout.overlap_frames[0] as f64;
    assert_eq!(younger_orig, 5.0 * fps);
    assert_eq!(overlap_orig, fps);

    // 重なりの途中（5.5 秒）から始まる区間 — 従来は 0% から合成し直していた。
    let (segment, segment_start_seconds) = segment_editlist(&edit, 5.5, 8.0).expect("segment");
    assert_eq!(segment.transitions.len(), 1);
    let transition = &segment.transitions[0];
    let progress = transition
        .segment_progress
        .expect("区間の端で切れた遷移には補正が必要");
    assert!(
        progress.original_duration_seconds - 1.0 < 1e-9,
        "元の長さを保持する"
    );

    let segment_layout = hl_editlist::timeline_frame_layout(&segment);
    let seg_start_frame = (segment_start_seconds * fps).round() as usize;
    let ys = segment_layout.clip_starts[1] as f64;
    let os = segment_layout.overlap_frames[0].max(1) as f64;
    let mut compared = 0usize;
    for frame in 0..segment_layout.total_frames {
        // 両方のクリップが active なのは区間内の重なり部分だけ。
        let younger_start = segment_layout.clip_starts[1];
        let older_end = segment_layout.clip_starts[0] + segment_layout.clip_frames[0];
        if frame < younger_start || frame >= older_end {
            continue;
        }
        let base = ((frame as f64 + 0.5) - ys) / os;
        let corrected = transition.corrected_weight(base).clamp(0.0, 1.0);
        let global_frame = frame + seg_start_frame;
        let expected = (((global_frame as f64) + 0.5) - younger_orig) / overlap_orig;
        assert!(
            (corrected - expected).abs() < 1e-6,
            "frame {frame}: corrected {corrected} != original {expected}"
        );
        compared += 1;
    }
    assert!(compared > 0, "重なりのフレームで比較する");
    assert!(
        validate_editlist(&segment).errors.is_empty(),
        "segment validation failed: {:?}",
        validate_editlist(&segment).errors
    );
    // JSON に書き出して読み戻しても補正が残る（生成物の再レンダリング経路）。
    let json = serde_json::to_string(&segment).expect("serialize");
    let reparsed: EditList = serde_json::from_str(&json).expect("parse");
    assert_eq!(reparsed.transitions[0].segment_progress, Some(progress));
}

#[test]
fn proxy_segment_uncut_transition_needs_no_correction() {
    // 重なりが区間に完全に含まれるときは従来どおりで正しいので補正は付かない。
    let mut edit = edit_with_speed_curve(hl_editlist::Ease::Linear);
    for clip in &mut edit.tracks[0].clips {
        clip.time_map = hl_editlist::TimeMap::constant(1.0);
    }
    let mut second = edit.tracks[0].clips[0].clone();
    second.id = "c2".into();
    edit.tracks[0].clips.push(second);
    edit.transitions
        .push(hl_editlist::TransitionEdge::crossfade(
            "c1",
            rational_time(1.0),
        ));
    // 重なり [5.0, 6.0) を完全に含む区間。
    let (segment, _) = segment_editlist(&edit, 3.0, 9.0).expect("segment");
    assert_eq!(segment.transitions.len(), 1);
    assert!(
        segment.transitions[0].segment_progress.is_none(),
        "切れていない遷移に補正は要らない: {:?}",
        segment.transitions[0].segment_progress
    );
}
