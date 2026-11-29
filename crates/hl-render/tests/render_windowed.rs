mod ci_skip;

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use hl_editlist::{
    AudioPolicy, Clip, Codec, ColorSpace, EditList, EncoderKind, FrameSynthesis, OutputSettings,
    Project, RationalRate, RationalTime, Source, SourceType, TimeMap, TimeRange, Track, TrackKind,
    Weighting,
};
use hl_render::render::{RenderOptions, render_editlist};
use hl_render::synthetic::{decode_nv12_frames, write_synthetic_video};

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
fn windowed_equal_average_matches_transformed_source_mean() {
    if ci_skip::should_skip_gpu() {
        return;
    }
    let _guard = gpu_test_lock().lock().unwrap_or_else(|e| e.into_inner());
    let dir = test_dir("windowed");
    let input = dir.join("input240.mp4");
    write_synthetic_video(&input, 320, 192, 240, 240).unwrap();
    let windowed_edit = editlist(
        &input,
        240.0,
        1,
        vec![clip(
            "blend",
            1,
            TimeMap::constant(1.0),
            FrameSynthesis::Windowed {
                blur_amount: 1.0,
                weighting: Weighting::Equal,
            },
        )],
    );
    let (windowed_output, report) = write_and_render(&windowed_edit, &dir, "windowed");
    assert_eq!(report.frames, 60);

    // The FP16 -> NV12 conversion and H.264 encode/decode round trip is not
    // bit-exact. Calibrate that static transfer with a nearest
    // render of the same frames; the remaining difference is the temporal
    // average this test is meant to verify.
    let nearest_edit = editlist(
        &input,
        240.0,
        1,
        vec![clip(
            "nearest",
            1,
            TimeMap::constant(1.0),
            FrameSynthesis::Nearest,
        )],
    );
    let (nearest_output, _) = write_and_render(&nearest_edit, &dir, "nearest");

    let source = decode_nv12_frames(&input, 240).unwrap();
    let nearest = decode_nv12_frames(&nearest_output, 60).unwrap();
    let rendered = decode_nv12_frames(&windowed_output, 60).unwrap();
    assert_eq!(rendered.len(), 60);

    fn lower_mean(frame: &hl_render::synthetic::CpuNv12Frame) -> f64 {
        frame.mean_luma_rows(frame.height as usize / 4, frame.height as usize)
    }
    fn gamma_luma(encoded_luma: f64) -> f64 {
        ((encoded_luma - 16.0) / 219.0).max(0.0)
    }

    // At output frame 6 the centered five-tap source window is 22..=26, which
    // straddles the synthetic sawtooth reset. Its gamma-space average therefore
    // differs materially from the center frame, making wrong tap selection or
    // weights visible.
    let output_index = 6;
    let center = output_index * 4;
    let source_mean = (center - 2..=center + 2)
        .map(|i| lower_mean(&source[i]))
        .sum::<f64>()
        / 5.0;
    let source_gamma_average = gamma_luma(source_mean);

    let mut calibration: Vec<(f64, f64)> = (0..60)
        .map(|i| {
            let center = i * 4;
            (
                gamma_luma(lower_mean(&source[center])),
                lower_mean(&nearest[i]),
            )
        })
        .collect();
    calibration.sort_by(|a, b| a.0.total_cmp(&b.0));
    let expected_encoded_luma = interpolate_calibration(&calibration, source_gamma_average);
    let actual = lower_mean(&rendered[output_index]);
    assert!(
        (actual - expected_encoded_luma).abs() <= 8.0,
        "output mean {actual:.3}, expected {expected_encoded_luma:.3} \
         (window source mean {source_mean:.3}, calibration {:?})",
        calibration
    );
}

fn interpolate_calibration(calibration: &[(f64, f64)], x: f64) -> f64 {
    if x <= calibration[0].0 {
        return calibration[0].1;
    }
    for pair in calibration.windows(2) {
        let (x0, y0) = pair[0];
        let (x1, y1) = pair[1];
        if x <= x1 {
            if (x1 - x0).abs() < 1e-12 {
                return (y0 + y1) * 0.5;
            }
            let t = (x - x0) / (x1 - x0);
            return y0 + t * (y1 - y0);
        }
    }
    calibration.last().unwrap().1
}

#[test]
fn windowed_65_taps_render_and_match_source_mean() {
    if ci_skip::should_skip_gpu() {
        return;
    }
    let _guard = gpu_test_lock().lock().unwrap_or_else(|e| e.into_inner());
    let dir = test_dir("windowed65");
    let input = dir.join("input240x4.mp4");
    write_synthetic_video(&input, 320, 192, 240, 960).unwrap();
    let synthesis = FrameSynthesis::Windowed {
        blur_amount: 4.0,
        weighting: Weighting::Equal,
    };
    assert_eq!(hl_editlist::window_frame_count(240.0 * 4.0, 60.0, 4.0), 65);
    let windowed_edit = editlist(
        &input,
        240.0,
        4,
        vec![clip("blend65", 4, TimeMap::constant(4.0), synthesis)],
    );
    let (windowed_output, report) = write_and_render(&windowed_edit, &dir, "windowed65");
    assert_eq!(report.frames, 60);

    let nearest_edit = editlist(
        &input,
        240.0,
        4,
        vec![clip(
            "nearest65",
            4,
            TimeMap::constant(4.0),
            FrameSynthesis::Nearest,
        )],
    );
    let (nearest_output, _) = write_and_render(&nearest_edit, &dir, "nearest65");

    let source = decode_nv12_frames(&input, 960).unwrap();
    let nearest = decode_nv12_frames(&nearest_output, 60).unwrap();
    let rendered = decode_nv12_frames(&windowed_output, 60).unwrap();
    assert_eq!(rendered.len(), 60);

    fn lower_mean(frame: &hl_render::synthetic::CpuNv12Frame) -> f64 {
        frame.mean_luma_rows(frame.height as usize / 4, frame.height as usize)
    }
    fn gamma_luma(encoded_luma: f64) -> f64 {
        ((encoded_luma - 16.0) / 219.0).max(0.0)
    }

    // At output frame 30 with speed=4 the center source frame is 480. The
    // 65-tap window is 448..=512, so every tap is inside the 960-frame input.
    let output_index = 30;
    let center = output_index * 16;
    let source_mean = (center - 32..=center + 32)
        .map(|i| lower_mean(&source[i]))
        .sum::<f64>()
        / 65.0;
    let source_gamma_average = gamma_luma(source_mean);

    let mut calibration: Vec<(f64, f64)> = (0..60)
        .map(|i| {
            let center = i * 16;
            (
                gamma_luma(lower_mean(&source[center])),
                lower_mean(&nearest[i]),
            )
        })
        .collect();
    calibration.sort_by(|a, b| a.0.total_cmp(&b.0));
    let expected_encoded_luma = interpolate_calibration(&calibration, source_gamma_average);
    let actual = lower_mean(&rendered[output_index]);
    let delta = (actual - expected_encoded_luma).abs();
    println!(
        "65-tap output mean {actual:.3}, expected {expected_encoded_luma:.3}, delta {delta:.3} luma codes"
    );
    assert!(
        delta <= 8.0,
        "65-tap output mean {actual:.3}, expected {expected_encoded_luma:.3} (window source mean {source_mean:.3})"
    );
}
