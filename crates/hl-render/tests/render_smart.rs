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
    write_synthetic_av_video, write_synthetic_hevc_video_with_offset, write_synthetic_video,
    write_synthetic_video_with_offset,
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
                ..Default::default()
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
fn mixed_render_uses_multiple_sample_descriptions_when_reencoded_sps_pps_differ() {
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
    // Different independently encoded parameter sets are represented as
    // multiple sample descriptions and re-injected at segment boundaries, so
    // this is no longer a reason to discard the copyable half of the clip.
    assert_eq!(report.encoder_name, "smart-copy+reencode");
    assert!(
        !report
            .warnings
            .iter()
            .any(|warning| warning.contains("smart render fell back to full re-encode"))
    );
    assert_eq!(report.frames, 60);
}

fn assert_audio_payload_subsequence(source_path: &Path, output_path: &Path) {
    let source_table = sample_table::try_read(&source_path.to_string_lossy()).unwrap();
    let output_table = sample_table::try_read(&output_path.to_string_lossy()).unwrap();
    let source_audio = source_table.audio_tracks()[0].clone();
    let output_audio = output_table.audio_tracks()[0].clone();
    assert!(output_audio.sample_count() > 0);
    let source_payloads = (0..source_audio.sample_count())
        .map(|index| {
            let sample = source_audio.sample_at(index);
            sample_bytes(source_path, sample.position, sample.size)
        })
        .collect::<Vec<_>>();
    let output_payloads = (0..output_audio.sample_count())
        .map(|index| {
            let sample = output_audio.sample_at(index);
            sample_bytes(output_path, sample.position, sample.size)
        })
        .collect::<Vec<_>>();
    let found = (0..=source_payloads.len().saturating_sub(output_payloads.len()))
        .any(|start| source_payloads[start..start + output_payloads.len()] == output_payloads[..]);
    assert!(
        found,
        "output AAC payloads are not one consecutive byte-for-byte source packet range"
    );
}

fn ffprobe_video_packets(path: &Path) -> Vec<(u64, usize)> {
    let output = std::process::Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "packet=pos,size",
            "-of",
            "json",
        ])
        .arg(path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "ffprobe packets failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    json["packets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|packet| {
            (
                packet["pos"].as_str().unwrap().parse().unwrap(),
                packet["size"].as_str().unwrap().parse().unwrap(),
            )
        })
        .collect()
}

fn ffmpeg_decode_nv12(path: &Path, width: usize, height: usize) -> Vec<Vec<u8>> {
    let output = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(path)
        .args(["-f", "rawvideo", "-pix_fmt", "nv12", "-"])
        .output()
        .unwrap();
    assert!(
        output.status.success() && output.stderr.is_empty(),
        "ffmpeg raw decode failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let frame_len = width * height * 3 / 2;
    assert_eq!(output.stdout.len() % frame_len, 0);
    output
        .stdout
        .chunks(frame_len)
        .map(|c| c.to_vec())
        .collect()
}

fn raw_frame_index(frame: &[u8], width: usize, height: usize) -> usize {
    let mut value = 0usize;
    let y = height / 8;
    for bit in 0..8 {
        let x = ((bit as f64 + 0.5) / 8.0 * width as f64) as usize;
        if frame[y * width + x.min(width - 1)] > 112 {
            value |= 0x80 >> bit;
        }
    }
    value
}

#[test]
fn smart_render_gop_bridge_reencodes_only_partial_edge_gops() {
    let _guard = gpu_test_lock().lock().unwrap();
    let dir = test_dir("smart-gop-bridge");
    let input = dir.join("input.mp4");
    // Four independently started 60-frame GOPs. MF keeps each segment as one
    // GOP, so the concatenated input has keyframes at 0/60/120/180.
    write_keyframed_input(&input, 320, 192, 60, 4);
    let edit = editlist(
        &input,
        320,
        192,
        60.0,
        240,
        // Source frames [20,170): 40 head frames, copy 60..119,
        // then 50 tail frames. The middle must be packet-identical.
        vec![clip("bridge", 20, 150, FrameSynthesis::Nearest)],
    );
    let edit_path = write_edit(&edit, &dir);
    let output = dir.join("bridge.mp4");
    let report = render_editlist(
        &edit_path,
        &output,
        &RenderOptions {
            output_size_override: Some((320, 192)),
            ..RenderOptions::default()
        },
    )
    .unwrap();
    assert_eq!(
        report.encoder_name, "smart-copy+gop-bridge",
        "warnings: {:?}",
        report.warnings
    );
    assert_eq!(report.frames, 150);
    let evaluation = report.smart_render.unwrap();
    assert!(evaluation.clips[0].bridge_possible);
    assert!((evaluation.clips[0].bridge_reencode_seconds - 1.5).abs() < 1e-6);

    let source_packets = ffprobe_video_packets(&input);
    let output_packets = ffprobe_video_packets(&output);
    assert_eq!(output_packets.len(), 150);
    for copy_index in 0..60 {
        let source_frame = 60 + copy_index;
        let output_frame = 40 + copy_index;
        let (source_pos, source_size) = source_packets[source_frame];
        let (output_pos, output_size) = output_packets[output_frame];
        assert_eq!(
            source_size, output_size,
            "copied packet {source_frame} size"
        );
        assert_eq!(
            sample_bytes(&input, source_pos as i64, source_size as i32),
            sample_bytes(&output, output_pos as i64, output_size as i32),
            "copied packet {source_frame} payload"
        );
    }

    let decoded = ffmpeg_decode_nv12(&output, 320, 192);
    assert_eq!(decoded.len(), 150);
    for (index, frame) in decoded.iter().enumerate() {
        assert_eq!(
            raw_frame_index(frame, 320, 192),
            (20 + index) % 256,
            "decoded output frame {index}"
        );
    }
}

fn write_keyframed_av_input(
    path: &Path,
    width: u32,
    height: u32,
    segment_frames: usize,
    segments: usize,
) {
    let dir = path.parent().unwrap();
    let mut parts = Vec::new();
    for segment in 0..segments {
        let part = dir.join(format!("keypart-av-{segment}.mp4"));
        write_synthetic_av_video(&part, width, height, 60, segment_frames).unwrap();
        parts.push(part);
    }
    let inputs = parts
        .iter()
        .map(|part| PacketMuxInput::open(part).unwrap())
        .collect::<Vec<_>>();
    mux_whole_files(&inputs, path, true).unwrap();
}

fn ffprobe_stream_duration(path: &Path, selector: &str) -> f64 {
    let output = std::process::Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            selector,
            "-show_entries",
            "stream=duration",
            "-of",
            "json",
        ])
        .arg(path)
        .output()
        .unwrap();
    assert!(output.status.success());
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    json["streams"][0]["duration"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap()
}

#[test]
fn smart_render_gop_bridge_keeps_continuous_aac_audio() {
    let _guard = gpu_test_lock().lock().unwrap();
    let dir = test_dir("smart-gop-bridge-audio");
    let input = dir.join("input-av.mp4");
    write_keyframed_av_input(&input, 320, 192, 60, 4);
    let mut edit = editlist(
        &input,
        320,
        192,
        60.0,
        240,
        vec![clip("bridge", 20, 150, FrameSynthesis::Nearest)],
    );
    edit.project.audio_policy = AudioPolicy::Keep;
    let edit_path = write_edit(&edit, &dir);
    let output = dir.join("bridge-audio.mp4");
    let report = render_editlist(
        &edit_path,
        &output,
        &RenderOptions {
            output_size_override: Some((320, 192)),
            ..RenderOptions::default()
        },
    )
    .unwrap();
    assert_eq!(
        report.encoder_name, "smart-copy+gop-bridge",
        "warnings: {:?}",
        report.warnings
    );
    assert_eq!(report.frames, 150);
    let video_duration = ffprobe_stream_duration(&output, "v:0");
    let audio_duration = ffprobe_stream_duration(&output, "a:0");
    assert!(
        (video_duration - 2.5).abs() < 0.12,
        "video {video_duration}"
    );
    assert!(
        (audio_duration - 2.5).abs() < 0.12,
        "audio {audio_duration}"
    );
    assert!((audio_duration - video_duration).abs() < 0.12);

    // The bridge keeps the source AAC access units themselves. One or more
    // leading packets can be hidden decoder context, so the output is a
    // consecutive byte-for-byte subsequence rather than necessarily starting
    // at source sample zero. Its edit list carries the exact presentation
    // offset that hides that preroll/partial access unit.
    assert_audio_payload_subsequence(&input, &output);
    let output_table = sample_table::try_read(&output.to_string_lossy()).unwrap();
    let output_audio = output_table.audio_tracks()[0].clone();
    assert_eq!(output_audio.edit_list.len(), 1);
    assert!(
        output_audio.edit_list[0].media_time > 0,
        "AAC edit list should hide boundary decoder context: {:?}",
        output_audio.edit_list
    );
}

fn write_keyframed_hevc_input(
    path: &Path,
    width: u32,
    height: u32,
    segment_frames: usize,
    segments: usize,
) {
    let dir = path.parent().unwrap();
    let mut parts = Vec::new();
    for segment in 0..segments {
        let part = dir.join(format!("keypart-hevc-{segment}.mp4"));
        write_synthetic_hevc_video_with_offset(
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

#[test]
fn smart_render_gop_bridge_supports_hevc_packets() {
    let _guard = gpu_test_lock().lock().unwrap();
    let dir = test_dir("smart-gop-bridge-hevc");
    let input = dir.join("input-hevc.mp4");
    write_keyframed_hevc_input(&input, 320, 192, 60, 4);
    let mut edit = editlist(
        &input,
        320,
        192,
        60.0,
        240,
        vec![clip("bridge", 20, 150, FrameSynthesis::Nearest)],
    );
    edit.project.output.codec = Codec::Hevc;
    let edit_path = write_edit(&edit, &dir);
    let output = dir.join("bridge-hevc.mp4");
    let report = render_editlist(
        &edit_path,
        &output,
        &RenderOptions {
            output_size_override: Some((320, 192)),
            ..RenderOptions::default()
        },
    )
    .unwrap();
    assert_eq!(report.encoder_name, "smart-copy+gop-bridge");
    assert_eq!(report.frames, 150);

    let source_packets = ffprobe_video_packets(&input);
    let output_packets = ffprobe_video_packets(&output);
    assert_eq!(output_packets.len(), 150);
    for copy_index in 0..60 {
        let source_frame = 60 + copy_index;
        let output_frame = 40 + copy_index;
        let (source_pos, source_size) = source_packets[source_frame];
        let (output_pos, output_size) = output_packets[output_frame];
        assert_eq!(source_size, output_size, "copied HEVC packet size");
        assert_eq!(
            sample_bytes(&input, source_pos as i64, source_size as i32),
            sample_bytes(&output, output_pos as i64, output_size as i32),
            "copied HEVC packet payload"
        );
    }
    let decoded = ffmpeg_decode_nv12(&output, 320, 192);
    assert_eq!(decoded.len(), 150);
    for (index, frame) in decoded.iter().enumerate() {
        assert_eq!(
            raw_frame_index(frame, 320, 192),
            (20 + index) % 256,
            "decoded HEVC output frame {index}"
        );
    }
}

#[test]
fn smart_render_gop_bridge_supports_mf_software_h264() {
    let _guard = gpu_test_lock().lock().unwrap();
    let dir = test_dir("smart-gop-bridge-sw");
    let input = dir.join("input.mp4");
    write_keyframed_input(&input, 320, 192, 60, 4);
    let mut edit = editlist(
        &input,
        320,
        192,
        60.0,
        240,
        vec![clip("bridge", 20, 150, FrameSynthesis::Nearest)],
    );
    edit.project.output.encoder = EncoderKind::Software;
    let edit_path = write_edit(&edit, &dir);
    let output = dir.join("bridge-sw.mp4");
    let report = render_editlist(
        &edit_path,
        &output,
        &RenderOptions {
            output_size_override: Some((320, 192)),
            ..RenderOptions::default()
        },
    )
    .unwrap();
    assert_eq!(report.encoder_name, "smart-copy+gop-bridge");
    assert_eq!(report.frames, 150);
    let decoded = ffmpeg_decode_nv12(&output, 320, 192);
    assert_eq!(decoded.len(), 150);
    for (index, frame) in decoded.iter().enumerate() {
        assert_eq!(raw_frame_index(frame, 320, 192), (20 + index) % 256);
    }
}
