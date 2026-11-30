mod ci_skip;

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use cliptrim_media::export::sample_table;
use hl_editlist::{
    AudioPolicy, Clip, Codec, ColorSpace, EditList, EncoderKind, FrameSynthesis, OutputSettings,
    Project, RationalRate, RationalTime, Source, SourceType, TimeMap, TimeRange, Track, TrackKind,
};
use hl_render::input::VideoInput;
use hl_render::render::{RenderOptions, RenderReport, VideoEncoderBackend, render_editlist};
use hl_render::synthetic::{write_synthetic_av_video, write_synthetic_video};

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

fn editlist(source_path: &Path, audio_policy: AudioPolicy) -> EditList {
    EditList {
        schema_version: 1,
        project: Project {
            output: OutputSettings {
                width: 1920,
                height: 1080,
                fps: RationalRate::FPS_60,
                codec: Codec::H264,
                bitrate: 4_000_000,
                encoder: EncoderKind::Hardware,
                ..Default::default()
            },
            audio_policy,
            lut: None,
        },
        sources: vec![Source {
            id: "src".into(),
            path: source_path.to_string_lossy().to_string(),
            fps: 60.0,
            width: 320,
            height: 192,
            duration: RationalTime::new(1, 1),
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
                    duration: RationalTime::new(1, 1),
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

fn render(
    edit: &EditList,
    dir: &Path,
    name: &str,
    options: &RenderOptions,
) -> (PathBuf, RenderReport) {
    let edit_path = dir.join(format!("{name}.json"));
    std::fs::write(&edit_path, serde_json::to_string_pretty(edit).unwrap()).unwrap();
    let output = dir.join(format!("{name}.mp4"));
    let report = render_editlist(&edit_path, &output, options).unwrap();
    (output, report)
}

fn ffprobe_video_color(path: &Path) -> serde_json::Value {
    let output = std::process::Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=color_space,color_transfer,color_primaries,color_range",
            "-of",
            "json",
        ])
        .arg(path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "ffprobe color failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn auto_amf_h264_output_has_valid_timing_color_and_audio() {
    if ci_skip::should_skip_amf() {
        return;
    }
    let _guard = gpu_test_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let dir = test_dir("amf-output");
    let input = dir.join("input.mp4");
    write_synthetic_av_video(&input, 320, 192, 60, 60).unwrap();
    let legacy_temp = dir.join("out-amf.tmp.mp4");
    std::fs::write(&legacy_temp, b"pre-existing user bytes").unwrap();
    let (output, report) = render(
        &editlist(&input, AudioPolicy::Keep),
        &dir,
        "out-amf",
        &RenderOptions {
            output_size_override: Some((320, 192)),
            ..RenderOptions::default()
        },
    );

    assert_eq!(report.frames, 60);
    assert_eq!(report.encoder_name, "amf-transcoding-speed");
    assert!(report.amf_stats.is_some(), "auto render did not use AMF");

    let probe = VideoInput::open(&output).unwrap();
    assert_eq!(probe.codec().name(), "h264");
    assert_eq!(probe.frame_count, 60);
    assert!((probe.duration_seconds - 1.0).abs() < 0.12);
    assert_eq!(probe.audio_track_count, 1);
    assert_eq!(probe.color_space(), Some(ColorSpace::Bt709Limited));

    let table = sample_table::try_read(&output.to_string_lossy()).unwrap();
    let video = table.video_tracks().pop().unwrap();
    assert_eq!(video.sample_count(), 60);
    let mut previous_dts = None;
    let mut previous_pts = None;
    for index in 0..video.sample_count() {
        let sample = video.sample_at(index);
        assert!(sample.duration > 0);
        assert_eq!(
            sample.pts, sample.dts,
            "AMF output unexpectedly reordered frames"
        );
        if let Some(dts) = previous_dts {
            assert!(sample.dts > dts);
        }
        if let Some(pts) = previous_pts {
            assert!(sample.pts > pts);
        }
        previous_dts = Some(sample.dts);
        previous_pts = Some(sample.pts);
    }
    let first = video.sample_at(0);
    let last = video.sample_at(video.sample_count() - 1);
    let video_span =
        (last.pts + i64::from(last.duration) - first.pts) as f64 / video.time_scale as f64;
    assert!((video_span - 1.0).abs() < 0.05, "video span {video_span}");

    let audio = table.audio_tracks().pop().unwrap();
    assert!(audio.sample_count() > 0);
    let first = audio.sample_at(0);
    let last = audio.sample_at(audio.sample_count() - 1);
    let audio_span =
        (last.pts + i64::from(last.duration) - first.pts) as f64 / audio.time_scale as f64;
    assert!((audio_span - 1.0).abs() < 0.12, "audio span {audio_span}");

    let color = ffprobe_video_color(&output);
    let stream = &color["streams"][0];
    for key in ["color_space", "color_transfer", "color_primaries"] {
        assert_eq!(stream[key].as_str(), Some("bt709"), "{key}");
    }
    assert!(
        matches!(stream["color_range"].as_str(), Some("tv") | Some("limited")),
        "unexpected color range {}",
        stream["color_range"]
    );
    assert_eq!(
        std::fs::read(&legacy_temp).unwrap(),
        b"pre-existing user bytes",
        "render must not delete or reuse the legacy predictable temp path"
    );
}

#[test]
fn auto_and_explicit_amf_complete_without_ffmpeg_on_path() {
    if ci_skip::should_skip_amf() {
        return;
    }
    if std::env::var_os("HL_RENDER_NO_FFMPEG_INNER").is_none() {
        let dir = test_dir("amf-no-ffmpeg");
        let input = dir.join("input.mp4");
        write_synthetic_video(&input, 320, 192, 60, 60).unwrap();
        let empty_path = dir.join("empty-path");
        std::fs::create_dir(&empty_path).unwrap();
        let exe = std::env::current_exe().unwrap();
        let output = std::process::Command::new(exe)
            .arg("auto_and_explicit_amf_complete_without_ffmpeg_on_path")
            .arg("--exact")
            .arg("--nocapture")
            .env("PATH", &empty_path)
            .env("HL_RENDER_NO_FFMPEG_INNER", "1")
            .env("HL_RENDER_NO_FFMPEG_DIR", &dir)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "child failed
stdout:
{}
stderr:
{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }

    let dir = PathBuf::from(std::env::var_os("HL_RENDER_NO_FFMPEG_DIR").unwrap());
    let input = dir.join("input.mp4");
    for (name, backend) in [
        ("auto", VideoEncoderBackend::Auto),
        ("amf", VideoEncoderBackend::Amf),
    ] {
        let (output, report) = render(
            &editlist(&input, AudioPolicy::Mute),
            &dir,
            name,
            &RenderOptions {
                output_size_override: Some((320, 192)),
                video_encoder_backend: backend,
                ..RenderOptions::default()
            },
        );
        assert_eq!(report.frames, 60);
        let probe = VideoInput::open(&output).unwrap();
        assert_eq!(probe.codec().name(), "h264");
        assert_eq!(probe.frame_count, 60);
    }
}

#[test]
fn auto_encoder_falls_back_to_mf_when_amf_initialization_fails() {
    if ci_skip::should_skip_amf() {
        return;
    }
    let _guard = gpu_test_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let dir = test_dir("amf-fallback");
    let input = dir.join("input.mp4");
    write_synthetic_video(&input, 320, 192, 60, 60).unwrap();
    let (output, report) = render(
        &editlist(&input, AudioPolicy::Mute),
        &dir,
        "out-fallback",
        &RenderOptions {
            output_size_override: Some((320, 192)),
            amf_force_init_failure: true,
            ..RenderOptions::default()
        },
    );

    assert_eq!(report.frames, 60);
    assert_ne!(report.encoder_name, "amf-transcoding-speed");
    assert!(report.amf_stats.is_none());
    assert!(
        report
            .warnings
            .iter()
            .any(|warning| warning.contains("AMF direct encoder initialization failed")),
        "warnings: {:?}",
        report.warnings
    );
    let probe = VideoInput::open(&output).unwrap();
    assert_eq!(probe.codec().name(), "h264");
    assert_eq!(probe.frame_count, 60);
    assert_eq!(probe.color_space(), Some(ColorSpace::Bt709Limited));
}

fn render_experimental_amf(edit: &EditList, dir: &Path) -> (PathBuf, RenderReport) {
    let edit_path = dir.join("out.json");
    std::fs::write(&edit_path, serde_json::to_string_pretty(edit).unwrap()).unwrap();
    let output_path = dir.join("out.mp4");
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_hl-render"))
        .env("CLIPTRIM_EXPERIMENTAL_AMF_CODECS", "1")
        .arg(&edit_path)
        .arg("--output")
        .arg(&output_path)
        .args(["--encoder", "amf"])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "direct AMF render failed ({}): {}",
        result.status,
        String::from_utf8_lossy(&result.stderr)
    );
    let stdout = String::from_utf8(result.stdout).unwrap();
    let report = stdout
        .lines()
        .find_map(|line| line.strip_prefix("report-json: "))
        .unwrap();
    (output_path, serde_json::from_str(report).unwrap())
}

fn assert_decodes(path: &Path, seek: &str) {
    let result = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-xerror", "-ss", seek, "-i"])
        .arg(path)
        .args(["-map", "0:v:0", "-f", "null", "-"])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "ffmpeg decode from {seek}s failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

fn direct_amf_codec_output(codec: Codec, expected_name: &str, name: &str) {
    if ci_skip::should_skip_amf() {
        return;
    }
    let _guard = gpu_test_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let dir = test_dir(name);
    let input = dir.join("input.mp4");
    const FRAMES: usize = 126;
    let duration = RationalTime::new(FRAMES as i64, 60);
    write_synthetic_av_video(&input, 320, 192, 60, FRAMES).unwrap();
    let mut edit = editlist(&input, AudioPolicy::Keep);
    edit.sources[0].duration = duration;
    edit.tracks[0].clips[0].source_range.duration = duration;
    edit.project.output.codec = codec;
    let (output, report) = render_experimental_amf(&edit, &dir);
    assert_eq!(report.frames, FRAMES);
    assert!(
        report.amf_stats.is_some(),
        "{expected_name} did not use AMF"
    );
    let probe = VideoInput::open(&output).unwrap();
    assert_eq!(probe.codec().name(), expected_name);
    assert_eq!(probe.frame_count, FRAMES);
    assert_eq!(probe.audio_track_count, 1);
    if codec == Codec::Av1 {
        let header = cliptrim_media::native::mp4::read_header(&output).unwrap();
        assert!(
            header
                .ftyp
                .unwrap()
                .compatible_brands
                .contains(&shiguredo_mp4::boxes::Brand::AV01)
        );
    }
    let table = sample_table::try_read(&output.to_string_lossy()).unwrap();
    let video = table.video_tracks().pop().unwrap();
    let sync_samples: Vec<_> = (0..video.sample_count())
        .filter(|&index| video.sample_at(index).is_key)
        .collect();
    assert_eq!(sync_samples, [0, 120]);
    assert_decodes(&output, "0");
    assert_decodes(&output, "2.02");
}

#[test]
fn direct_amf_hevc_output_probes_as_hevc() {
    direct_amf_codec_output(Codec::Hevc, "hevc", "amf-hevc-output");
}

#[test]
fn direct_amf_av1_output_probes_as_av1() {
    direct_amf_codec_output(Codec::Av1, "av1", "amf-av1-output");
}

#[test]
fn direct_amf_hevc_10bit_pq_output_has_hdr_color_metadata() {
    if ci_skip::should_skip_amf() {
        return;
    }
    let _guard = gpu_test_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let dir = test_dir("amf-hevc-10bit-pq-output");
    let input = dir.join("input.mp4");
    write_synthetic_video(&input, 320, 192, 60, 60).unwrap();
    let mut edit = editlist(&input, AudioPolicy::Mute);
    edit.project.output.codec = Codec::Hevc;
    edit.project.output.bit_depth = 10;
    edit.project.output.transfer = hl_editlist::OutputTransfer::Pq;
    let (output, report) = render_experimental_amf(&edit, &dir);
    assert_eq!(report.frames, 60);
    assert!(report.amf_stats.is_some(), "HEVC 10-bit did not use AMF");
    let probe = VideoInput::open(&output).unwrap();
    assert_eq!(probe.codec().name(), "hevc");
    assert_eq!(probe.codec().bit_depth(), 10);
    assert_eq!(probe.frame_count, 60);
    let color = ffprobe_video_color(&output);
    let stream = &color["streams"][0];
    assert_eq!(stream["color_space"].as_str(), Some("bt2020nc"));
    assert_eq!(stream["color_transfer"].as_str(), Some("smpte2084"));
    assert_eq!(stream["color_primaries"].as_str(), Some("bt2020"));
    assert!(matches!(
        stream["color_range"].as_str(),
        Some("tv") | Some("limited")
    ));
    assert_decodes(&output, "0");
}
