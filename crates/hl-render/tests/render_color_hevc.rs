mod ci_skip;

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use hl_editlist::{
    AudioPolicy, Clip, Codec, ColorSpace, EditList, EncoderKind, FrameSynthesis, OutputSettings,
    Project, RationalRate, RationalTime, Source, SourceType, TimeMap, TimeRange, Track, TrackKind,
};
use hl_render::input::VideoInput;
use hl_render::render::{RenderOptions, RenderReport, render_editlist};
use hl_render::synthetic::write_synthetic_video;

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

fn clip() -> Clip {
    Clip {
        id: "clip".into(),
        source_id: "src".into(),
        source_range: TimeRange {
            start: RationalTime::ZERO,
            duration: RationalTime::new(2, 1),
        },
        time_map: TimeMap::constant(1.0),
        frame_synthesis: FrameSynthesis::Nearest,
        effects: Vec::new(),
        interpolate: None,
        lut: None,
        analysis_ref: None,
    }
}

fn editlist(source_path: &Path, codec: Codec) -> EditList {
    EditList {
        schema_version: 1,
        project: Project {
            output: OutputSettings {
                width: 1920,
                height: 1080,
                fps: RationalRate::FPS_60,
                codec,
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
            fps: 60.0,
            width: 320,
            height: 192,
            duration: RationalTime::new(2, 1),
            color_space: ColorSpace::Bt709Limited,
            source_type: SourceType::LiveRecording,
        }],
        markers: Vec::new(),
        tracks: vec![Track {
            id: "video".into(),
            kind: TrackKind::Video,
            clips: vec![clip()],
        }],
        audio_tracks: Vec::new(),
        transitions: Vec::new(),
        sfx_events: Vec::new(),
        delivery: None,
        smart_render: None,
    }
}

fn render(edit: &EditList, dir: &Path, name: &str) -> (PathBuf, RenderReport) {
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
fn hevc_hardware_output_is_main_8bit_bt709_limited_and_rate_controlled() {
    if ci_skip::should_skip_gpu() {
        return;
    }
    let _guard = gpu_test_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let dir = test_dir("hevc-color");
    let input = dir.join("input.mp4");
    write_synthetic_video(&input, 320, 192, 60, 120).unwrap();
    let (output, report) = render(&editlist(&input, Codec::Hevc), &dir, "out-hevc");

    // HEVC is encoded by direct AMF (same path as H.264), not the MF fallback.
    assert!(report.amf_stats.is_some());
    assert!(
        !report
            .warnings
            .iter()
            .any(|warning| warning.contains("AMF direct encoder skipped")),
        "warnings: {:?}",
        report.warnings
    );
    let probe = VideoInput::open(&output).unwrap();
    assert_eq!(probe.codec().name(), "hevc");
    assert_eq!(probe.codec().bit_depth(), 8);
    assert_eq!(probe.frame_count, 120);
    assert_eq!(probe.color_space(), Some(ColorSpace::Bt709Limited));
    let actual_mbps = std::fs::metadata(&output).unwrap().len() as f64 * 8.0
        / probe.duration_seconds
        / 1_000_000.0;
    assert!(
        (8.0..=18.0).contains(&actual_mbps),
        "HEVC CBR output bitrate was {actual_mbps:.3} Mbps for a 12 Mbps target"
    );
}

#[test]
fn h264_output_carries_the_same_bt709_limited_color_tag() {
    if ci_skip::should_skip_gpu() {
        return;
    }
    let _guard = gpu_test_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let dir = test_dir("h264-color");
    let input = dir.join("input.mp4");
    write_synthetic_video(&input, 320, 192, 60, 120).unwrap();
    let (output, _) = render(&editlist(&input, Codec::H264), &dir, "out-h264");
    let probe = VideoInput::open(&output).unwrap();
    assert_eq!(probe.codec().name(), "h264");
    assert_eq!(probe.color_space(), Some(ColorSpace::Bt709Limited));
}
