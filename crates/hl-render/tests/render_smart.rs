use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use cliptrim_media::export::sample_table;
use hl_editlist::{
    AudioPolicy, Clip, Codec, ColorSpace, EditList, EncoderKind, FrameSynthesis, OutputSettings,
    Project, RationalRate, RationalTime, SmartRender, Source, SourceType, TimeMap, TimeRange,
    Track, TrackKind,
};
use hl_render::packetmux::{PacketMuxInput, mux_whole_files};
use hl_render::render::{RenderOptions, render_editlist};
use hl_render::synthetic::{
    write_synthetic_av_video, write_synthetic_video, write_synthetic_video_with_offset,
};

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

fn clip(id: &str, start: i64, duration: i64, synthesis: FrameSynthesis) -> Clip {
    Clip {
        id: id.into(),
        source_id: "src".into(),
        source_range: TimeRange {
            start: RationalTime::new(start, 60),
            duration: RationalTime::new(duration, 60),
        },
        time_map: TimeMap::constant(1.0),
        frame_synthesis: synthesis,
        effects: Vec::new(),
        interpolate: None,
        lut: None,
        analysis_ref: None,
    }
}

fn editlist(
    source_path: &Path,
    width: u32,
    height: u32,
    fps: f64,
    frames: i64,
    clips: Vec<Clip>,
) -> EditList {
    EditList {
        schema_version: 1,
        project: Project {
            output: OutputSettings {
                width: if width == 2560 { 2560 } else { 1920 },
                height: if height == 1440 { 1440 } else { 1080 },
                fps: RationalRate::FPS_60,
                codec: Codec::H264,
                bitrate: 2_000_000,
                encoder: EncoderKind::Hardware,
            },
            audio_policy: AudioPolicy::Mute,
            lut: None,
        },
        sources: vec![Source {
            id: "src".into(),
            path: source_path.to_string_lossy().to_string(),
            fps,
            width,
            height,
            duration: RationalTime::new(frames, fps as i64),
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
        delivery: None,
        smart_render: Some(SmartRender::Auto),
    }
}

fn write_keyframed_input(
    path: &Path,
    width: u32,
    height: u32,
    segment_frames: usize,
    segments: usize,
) {
    let dir = path.parent().unwrap();
    let mut parts = Vec::new();
    for segment in 0..segments {
        let part = dir.join(format!("keypart-{segment}.mp4"));
        write_synthetic_video_with_offset(
            &part,
            width,
            height,
            60,
            segment_frames,
            segment * segment_frames,
        )
        .unwrap();
        parts.push(part);
    }
    let inputs = parts
        .iter()
        .map(|part| PacketMuxInput::open(part).unwrap())
        .collect::<Vec<_>>();
    mux_whole_files(&inputs, path, true).unwrap();
}

fn sample_bytes(path: &Path, position: i64, size: i32) -> Vec<u8> {
    let mut file = std::fs::File::open(path).unwrap();
    file.seek(SeekFrom::Start(position as u64)).unwrap();
    let mut bytes = vec![0u8; size as usize];
    file.read_exact(&mut bytes).unwrap();
    bytes
}

fn write_edit(edit: &EditList, dir: &Path) -> PathBuf {
    let path = dir.join("edit.json");
    std::fs::write(&path, serde_json::to_string_pretty(edit).unwrap()).unwrap();
    path
}

#[test]
fn smart_render_copies_keyframe_aligned_unprocessed_clips_byte_for_byte() {
    let _guard = gpu_test_lock().lock().unwrap();
    let dir = test_dir("smart-copy");
    let input = dir.join("input.mp4");
    write_keyframed_input(&input, 320, 192, 60, 2);
    let edit = editlist(
        &input,
        320,
        192,
        60.0,
        120,
        vec![
            clip("a", 0, 60, FrameSynthesis::Nearest),
            clip("b", 60, 60, FrameSynthesis::Nearest),
        ],
    );
    let edit_path = write_edit(&edit, &dir);
    let output = dir.join("smart.mp4");
    let report = render_editlist(
        &edit_path,
        &output,
        &RenderOptions {
            output_size_override: Some((320, 192)),
            ..RenderOptions::default()
        },
    )
    .unwrap();
    assert_eq!(report.encoder_name, "smart-copy");
    let evaluation = report.smart_render.unwrap();
    assert_eq!(evaluation.copy_clips, 2);
    assert_eq!(report.frames, 120);

    let source_table = sample_table::try_read(&input.to_string_lossy()).unwrap();
    let output_table = sample_table::try_read(&output.to_string_lossy()).unwrap();
    let source_video = source_table.video_tracks()[0].clone();
    let output_video = output_table.video_tracks()[0].clone();
    assert_eq!(output_video.sample_count(), 120);
    for ordinal in 0..120 {
        let source = source_video.sample_at(ordinal);
        let copied = output_video.sample_at(ordinal);
        assert_eq!(source.size, copied.size, "sample {ordinal} size");
        assert_eq!(
            sample_bytes(&input, source.position, source.size),
            sample_bytes(&output, copied.position, copied.size),
            "sample {ordinal} payload"
        );
    }
}

#[test]
fn smart_render_full_range_copy_preserves_audio_packets_byte_for_byte() {
    let _guard = gpu_test_lock().lock().unwrap();
    let dir = test_dir("smart-copy-audio");
    let input = dir.join("input-av.mp4");
    write_synthetic_av_video(&input, 320, 192, 60, 60).unwrap();
    let edit = editlist(
        &input,
        320,
        192,
        60.0,
        60,
        vec![clip("all", 0, 60, FrameSynthesis::Nearest)],
    );
    // This test keeps source audio. All other smart-render tests use mute to
    // isolate video packet behavior.
    let mut edit = edit;
    edit.project.audio_policy = AudioPolicy::Keep;
    let edit_path = write_edit(&edit, &dir);
    let output = dir.join("smart-av.mp4");
    let report = render_editlist(
        &edit_path,
        &output,
        &RenderOptions {
            output_size_override: Some((320, 192)),
            ..RenderOptions::default()
        },
    )
    .unwrap();
    assert_eq!(report.encoder_name, "smart-copy");
    let source_table = sample_table::try_read(&input.to_string_lossy()).unwrap();
    let output_table = sample_table::try_read(&output.to_string_lossy()).unwrap();
    let source_audio = source_table.audio_tracks()[0].clone();
    let output_audio = output_table.audio_tracks()[0].clone();
    assert_eq!(source_audio.sample_count(), output_audio.sample_count());
    for ordinal in 0..source_audio.sample_count() {
        let source = source_audio.sample_at(ordinal);
        let copied = output_audio.sample_at(ordinal);
        assert_eq!(source.size, copied.size, "audio sample {ordinal} size");
        assert_eq!(
            sample_bytes(&input, source.position, source.size),
            sample_bytes(&output, copied.position, copied.size),
            "audio sample {ordinal} payload"
        );
    }
}

#[test]
fn smart_render_mixes_compatible_copy_and_reencoded_segments() {
    let _guard = gpu_test_lock().lock().unwrap();
    let dir = test_dir("smart-mixed");
    let input = dir.join("input.mp4");
    write_keyframed_input(&input, 2560, 1440, 30, 2);
    let edit = editlist(
        &input,
        2560,
        1440,
        60.0,
        60,
        vec![
            clip("copy", 0, 30, FrameSynthesis::Nearest),
            clip("reencode", 30, 30, FrameSynthesis::Blend2),
        ],
    );
    let edit_path = write_edit(&edit, &dir);
    let output = dir.join("mixed.mp4");
    let report = render_editlist(&edit_path, &output, &RenderOptions::default()).unwrap();
    assert_eq!(report.encoder_name, "smart-copy+reencode");
    let evaluation = report.smart_render.unwrap();
    assert_eq!(evaluation.copy_clips, 1);
    assert_eq!(report.frames, 60);

    let source_table = sample_table::try_read(&input.to_string_lossy()).unwrap();
    let output_table = sample_table::try_read(&output.to_string_lossy()).unwrap();
    let source_video = source_table.video_tracks()[0].clone();
    let output_video = output_table.video_tracks()[0].clone();
    assert_eq!(output_video.sample_count(), 60);
    for ordinal in 0..30 {
        let source = source_video.sample_at(ordinal);
        let copied = output_video.sample_at(ordinal);
        assert_eq!(source.size, copied.size, "copied sample {ordinal} size");
        assert_eq!(
            sample_bytes(&input, source.position, source.size),
            sample_bytes(&output, copied.position, copied.size),
            "copied sample {ordinal} payload"
        );
    }
}

#[test]
fn fps_mismatched_240fps_material_is_correctly_not_copied() {
    let _guard = gpu_test_lock().lock().unwrap();
    let dir = test_dir("smart-240");
    let input = dir.join("input240.mp4");
    write_synthetic_video(&input, 320, 192, 240, 240).unwrap();
    let edit = editlist(
        &input,
        320,
        192,
        240.0,
        240,
        vec![clip("all", 0, 60, FrameSynthesis::Nearest)],
    );
    let edit_path = write_edit(&edit, &dir);
    let output = dir.join("notcopy.mp4");
    let report = render_editlist(
        &edit_path,
        &output,
        &RenderOptions {
            output_size_override: Some((320, 192)),
            ..RenderOptions::default()
        },
    )
    .unwrap();
    assert_ne!(report.encoder_name, "smart-copy");
    let evaluation = report.smart_render.unwrap();
    assert_eq!(evaluation.copy_clips, 0);
    assert!(
        evaluation.clips[0]
            .blocks
            .iter()
            .any(|block| block.code == hl_editlist::SmartRenderBlockReason::OutputFpsMismatch)
    );
    assert_eq!(report.frames, 60);
}

#[test]
fn mixed_render_falls_back_when_reencoded_sps_pps_do_not_match_copy_source() {
    let _guard = gpu_test_lock().lock().unwrap();
    let dir = test_dir("smart-mismatch");
    let input = dir.join("input-x264.mp4");
    let status = std::process::Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=2560x1440:rate=60",
            "-frames:v",
            "60",
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-profile:v",
            "baseline",
            "-g",
            "30",
            "-bf",
            "0",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(&input)
        .status()
        .unwrap();
    assert!(status.success());
    let edit = editlist(
        &input,
        2560,
        1440,
        60.0,
        60,
        vec![
            clip("copy", 0, 30, FrameSynthesis::Nearest),
            clip("reencode", 30, 30, FrameSynthesis::Blend2),
        ],
    );
    let edit_path = write_edit(&edit, &dir);
    let output = dir.join("fallback.mp4");
    let report = render_editlist(&edit_path, &output, &RenderOptions::default()).unwrap();
    assert_ne!(report.encoder_name, "smart-copy+reencode");
    assert!(
        report
            .warnings
            .iter()
            .any(|warning| warning.contains("smart render fell back to full re-encode"))
    );
    assert_eq!(report.frames, 60);
}
