mod ci_skip;

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use hl_editlist::{
    AudioPolicy, Clip, Codec, ColorSpace, Ease, EditList, EncoderKind, FrameSynthesis,
    OutputSettings, Project, RationalRate, RationalTime, Source, SourceType, SpeedKeyframe,
    TimeMap, TimeRange, Track, TrackKind,
};
use hl_render::input::VideoInput;
use hl_render::render::{RenderOptions, render_editlist};
use hl_render::synthetic::{decode_nv12_frames, frame_index, write_synthetic_video};

fn gpu_test_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn test_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "hl-render-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn editlist(
    source_path: &Path,
    source_fps: f64,
    source_duration: i64,
    clips: Vec<Clip>,
) -> EditList {
    EditList {
        schema_version: 1,
        project: Project {
            output: OutputSettings {
                width: 1920,
                height: 1080,
                fps: RationalRate::FPS_60,
                codec: Codec::H264,
                bitrate: 12_000_000,
                encoder: EncoderKind::Hardware,
                ..Default::default()
            },
            audio_policy: AudioPolicy::Mute,
            lut: None,
        },
        sources: vec![Source {
            id: "src".into(),
            path: source_path.to_string_lossy().to_string(),
            fps: source_fps,
            width: 320,
            height: 192,
            duration: RationalTime::new(source_duration, 1),
            color_space: ColorSpace::Bt709Limited,
            source_type: SourceType::LiveRecording,
        }],
        markers: Vec::new(),
        tracks: vec![Track {
            id: "video".into(),
            kind: TrackKind::Video,
            clips,
        }],
        audio_tracks: Vec::new(),
        transitions: Vec::new(),
        sfx_events: Vec::new(),
        delivery: None,
        smart_render: None,
    }
}

fn clip(id: &str, duration_seconds: i64, map: TimeMap, synthesis: FrameSynthesis) -> Clip {
    Clip {
        id: id.into(),
        source_id: "src".into(),
        source_range: TimeRange {
            start: RationalTime::ZERO,
            duration: RationalTime::new(duration_seconds, 1),
        },
        time_map: map,
        frame_synthesis: synthesis,
        effects: Vec::new(),
        interpolate: None,
        lut: None,
        analysis_ref: None,
    }
}

fn write_and_render(
    edit: &EditList,
    dir: &Path,
    name: &str,
) -> (PathBuf, hl_render::render::RenderReport) {
    let edit_path = dir.join(format!("{name}.json"));
    std::fs::write(&edit_path, serde_json::to_string_pretty(edit).unwrap()).unwrap();
    let output = dir.join(format!("{name}.mp4"));
    let report = render_editlist(
        &edit_path,
        &output,
        &RenderOptions {
            parallel_encode: false,
            ..RenderOptions::default()
        },
    )
    .unwrap();
    (output, report)
}

#[test]
fn nearest_speed_half_and_double_have_expected_frames_and_source_indices() {
    if ci_skip::should_skip_gpu() {
        return;
    }
    let _guard = gpu_test_lock().lock().unwrap();
    let dir = test_dir("nearest-speeds");
    let input = dir.join("input60.mp4");
    write_synthetic_video(&input, 320, 192, 60, 120).unwrap();

    for (speed, source_seconds, expected_frames) in [(0.5, 1, 120usize), (2.0, 1, 30usize)] {
        let edit = editlist(
            &input,
            60.0,
            2,
            vec![clip(
                "speed",
                source_seconds,
                TimeMap::constant(speed),
                FrameSynthesis::Nearest,
            )],
        );
        let (output, report) = write_and_render(&edit, &dir, &format!("speed-{speed}"));
        assert_eq!(report.frames, expected_frames);
        assert!((report.output_duration_seconds - expected_frames as f64 / 60.0).abs() < 1e-9);
        let probe = VideoInput::open(&output).unwrap();
        assert_eq!(probe.frame_count, expected_frames);
        assert!((probe.duration_seconds - expected_frames as f64 / 60.0).abs() < 0.08);
        let decoded = decode_nv12_frames(&output, expected_frames).unwrap();
        assert_eq!(decoded.len(), expected_frames);
        for (output_index, frame) in decoded.iter().enumerate() {
            let expected_source = ((output_index as f64 * speed).round() as usize).min(59);
            assert_eq!(
                frame_index(frame),
                expected_source,
                "output frame {output_index} at speed {speed}"
            );
        }
    }
}

#[test]
fn piecewise_linear_timemap_has_theoretical_length() {
    if ci_skip::should_skip_gpu() {
        return;
    }
    let _guard = gpu_test_lock().lock().unwrap();
    let dir = test_dir("piecewise");
    let input = dir.join("input60.mp4");
    write_synthetic_video(&input, 320, 192, 60, 180).unwrap();
    let map = TimeMap {
        keyframes: vec![
            SpeedKeyframe {
                t: RationalTime::ZERO,
                speed: 1.0,
                ease: Ease::Linear,
            },
            SpeedKeyframe {
                t: RationalTime::new(1, 1),
                speed: 2.0,
                ease: Ease::Linear,
            },
        ],
        output_offset: RationalTime::ZERO,
    };
    // First output second consumes integral(1..2 linear) = 1.5 source seconds.
    // The remaining 1.5 source seconds at 2x take 0.75 output seconds.
    let edit = editlist(
        &input,
        60.0,
        3,
        vec![clip("ramp", 3, map, FrameSynthesis::Nearest)],
    );
    let (output, report) = write_and_render(&edit, &dir, "piecewise");
    assert_eq!(report.frames, 105);
    assert!((report.output_duration_seconds - 1.75).abs() < 1e-9);
    let probe = VideoInput::open(&output).unwrap();
    assert_eq!(probe.frame_count, 105);
    assert!((probe.duration_seconds - 1.75).abs() < 0.08);
}

#[test]
fn trim_and_multi_source_concatenate_in_order() {
    if ci_skip::should_skip_gpu() {
        return;
    }
    let _guard = gpu_test_lock().lock().unwrap();
    let dir = test_dir("concat");
    let input_a = dir.join("a60.mp4");
    let input_b = dir.join("b60.mp4");
    write_synthetic_video(&input_a, 320, 192, 60, 120).unwrap();
    hl_render::synthetic::write_synthetic_video_with_offset(&input_b, 320, 192, 60, 120, 100)
        .unwrap();

    let mut edit = editlist(
        &input_a,
        60.0,
        2,
        vec![clip(
            "a-trimmed",
            1,
            TimeMap::constant(1.0),
            FrameSynthesis::Nearest,
        )],
    );
    edit.sources[0].id = "a".into();
    edit.sources.push(hl_editlist::Source {
        id: "b".into(),
        path: input_b.to_string_lossy().to_string(),
        fps: 60.0,
        width: 320,
        height: 192,
        duration: RationalTime::new(2, 1),
        color_space: ColorSpace::Bt709Limited,
        source_type: SourceType::LiveRecording,
    });
    edit.tracks[0].clips[0].source_id = "a".into();
    edit.tracks[0].clips[0].source_range.start = RationalTime::new(1, 2);
    edit.tracks[0].clips[0].source_range.duration = RationalTime::new(1, 2);
    edit.tracks[0].clips.push(Clip {
        id: "b-trimmed".into(),
        source_id: "b".into(),
        source_range: TimeRange {
            start: RationalTime::new(1, 1),
            duration: RationalTime::new(1, 2),
        },
        time_map: TimeMap::constant(1.0),
        frame_synthesis: FrameSynthesis::Nearest,
        effects: Vec::new(),
        interpolate: None,
        lut: None,
        analysis_ref: None,
    });

    let (output, report) = write_and_render(&edit, &dir, "concat");
    assert_eq!(report.frames, 60);
    let decoded = decode_nv12_frames(&output, 60).unwrap();
    for (i, frame) in decoded.iter().enumerate() {
        let expected = if i < 30 { 30 + i } else { 100 + 60 + (i - 30) };
        assert_eq!(frame_index(frame), expected, "concat output frame {i}");
    }
}
