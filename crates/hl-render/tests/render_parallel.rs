mod ci_skip;

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use hl_editlist::{
    AudioPolicy, Clip, Codec, ColorSpace, EditList, EncoderKind, FrameSynthesis, OutputSettings,
    Project, RationalRate, RationalTime, Source, SourceType, TimeMap, TimeRange, Track, TrackKind,
};
use hl_render::render::{RenderOptions, render_editlist};
use hl_render::synthetic::write_synthetic_av_video;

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

fn editlist(source_path: &Path, seconds: i64) -> EditList {
    EditList {
        schema_version: 1,
        project: Project {
            output: OutputSettings {
                width: 1920,
                height: 1080,
                fps: RationalRate::FPS_60,
                codec: Codec::H264,
                bitrate: 2_000_000,
                encoder: EncoderKind::Hardware,
                ..Default::default()
            },
            audio_policy: AudioPolicy::Keep,
            lut: None,
        },
        sources: vec![Source {
            id: "src".into(),
            path: source_path.to_string_lossy().to_string(),
            fps: 60.0,
            width: 320,
            height: 192,
            duration: RationalTime::new(seconds, 1),
            color_space: ColorSpace::Bt709Limited,
            source_type: SourceType::LiveRecording,
        }],
        markers: Vec::new(),
        tracks: vec![Track {
            id: "video".into(),
            kind: TrackKind::Video,
            clips: vec![Clip {
                id: "clip".into(),
                source_id: "src".into(),
                source_range: TimeRange {
                    start: RationalTime::ZERO,
                    duration: RationalTime::new(seconds, 1),
                },
                time_map: TimeMap::constant(1.0),
                frame_synthesis: FrameSynthesis::Nearest,
                effects: Vec::new(),
                interpolate: None,
                lut: None,
                analysis_ref: None,
            }],
        }],
        audio_tracks: Vec::new(),
        transitions: Vec::new(),
        sfx_events: Vec::new(),
        delivery: None,
        smart_render: None,
    }
}

fn decode_nv12_with_ffmpeg(path: &Path, width: usize, height: usize) -> Vec<Vec<u8>> {
    let output = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(path)
        .args(["-f", "rawvideo", "-pix_fmt", "nv12", "-"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "ffmpeg decode failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let frame_size = width * height * 3 / 2;
    output
        .stdout
        .chunks_exact(frame_size)
        .map(|frame| frame.to_vec())
        .collect()
}

fn frame_index(frame: &[u8]) -> usize {
    let width = 320usize;
    let height = 192usize;
    let mut value = 0usize;
    let y = height / 8;
    for bit in 0..8 {
        let x = ((bit as f64 + 0.5) / 8.0 * width as f64) as usize;
        if frame[y * width + x] > 112 {
            value |= 0x80 >> bit;
        }
    }
    value
}

fn ffprobe_packet_count(path: &Path, selector: &str) -> usize {
    let output = std::process::Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-count_packets",
            "-select_streams",
            selector,
            "-show_entries",
            "stream=nb_read_packets",
            "-of",
            "json",
        ])
        .arg(path)
        .output()
        .unwrap();
    assert!(output.status.success());
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    json["streams"][0]["nb_read_packets"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap()
}

fn ffprobe_max_audio_timestamp_gap(path: &Path) -> i64 {
    let output = std::process::Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "a",
            "-show_entries",
            "packet=dts,duration",
            "-of",
            "json",
        ])
        .arg(path)
        .output()
        .unwrap();
    assert!(output.status.success());
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let mut previous_end: Option<i64> = None;
    let mut max_gap = 0i64;
    for packet in json["packets"].as_array().unwrap() {
        let dts = packet["dts"].as_i64().unwrap();
        let duration = packet["duration"].as_i64().unwrap();
        if let Some(end) = previous_end {
            max_gap = max_gap.max((dts - end).abs());
        }
        previous_end = Some(dts + duration);
    }
    max_gap
}

#[test]
fn parallel_encode_concatenates_all_frames_in_order_and_keeps_audio_continuous() {
    if ci_skip::should_skip_gpu() {
        return;
    }
    let _guard = gpu_test_lock().lock().unwrap();
    let dir = test_dir("parallel");
    let input = dir.join("input.mp4");
    write_synthetic_av_video(&input, 320, 192, 60, 300).unwrap();
    let edit = editlist(&input, 5);
    let edit_path = dir.join("edit.json");
    std::fs::write(&edit_path, serde_json::to_string_pretty(&edit).unwrap()).unwrap();
    let output = dir.join("parallel.mp4");
    let report = render_editlist(
        &edit_path,
        &output,
        &RenderOptions {
            parallel_encode: true,
            parallel_segments: 2,
            parallel_child_exe: option_env!("CARGO_BIN_EXE_hl-render").map(PathBuf::from),
            output_size_override: Some((320, 192)),
            ..RenderOptions::default()
        },
    )
    .unwrap();
    assert_eq!(report.frames, 300);
    let parallel = report.parallel.expect("parallel report");
    assert_eq!(parallel.segments, 2);
    assert_eq!(parallel.mux_video_samples, 300);
    assert_eq!(parallel.video_sample_descriptions, 2);

    let decoded = decode_nv12_with_ffmpeg(&output, 320, 192);
    assert_eq!(decoded.len(), 300);
    for (index, frame) in decoded.iter().enumerate() {
        assert_eq!(frame_index(frame), index % 256, "output frame {index}");
    }

    let audio_samples = ffprobe_packet_count(&output, "a");
    let expected_minimum = (300u128 * 48_000 / 60 / 1024) as usize;
    assert!(
        audio_samples >= expected_minimum,
        "audio sample count {audio_samples} should cover the video duration ({expected_minimum} minimum)"
    );
    let max_audio_gap = ffprobe_max_audio_timestamp_gap(&output);
    assert!(
        max_audio_gap <= 1,
        "audio timestamps have a discontinuity of {max_audio_gap} ticks"
    );
}
