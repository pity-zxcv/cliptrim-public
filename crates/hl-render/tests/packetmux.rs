mod ci_skip;

use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use cliptrim_media::export::sample_table;
use hl_render::packetmux::{
    PacketMuxInput, mux_copy_segments, mux_whole_files, whole_file_segments,
};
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

fn sample_bytes(path: &std::path::Path, position: i64, size: i32) -> Vec<u8> {
    let mut file = std::fs::File::open(path).unwrap();
    file.seek(SeekFrom::Start(position as u64)).unwrap();
    let mut bytes = vec![0u8; size as usize];
    file.read_exact(&mut bytes).unwrap();
    bytes
}

fn ffprobe_max_video_timestamp_gap(path: &std::path::Path) -> i64 {
    let output = std::process::Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v",
            "-show_entries",
            "packet=pts,duration",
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
        let pts = packet["pts"].as_i64().unwrap();
        let duration = packet["duration"].as_i64().unwrap();
        if let Some(end) = previous_end {
            max_gap = max_gap.max((pts - end).abs());
        }
        previous_end = Some(pts + duration);
    }
    max_gap
}

#[test]
fn whole_file_packet_copy_preserves_every_video_and_audio_packet_byte_for_byte() {
    if ci_skip::should_skip_gpu() {
        return;
    }
    let _guard = gpu_test_lock().lock().unwrap();
    let dir = test_dir("packetmux-copy");
    let input_path = dir.join("input.mp4");
    write_synthetic_av_video(&input_path, 320, 192, 60, 90).unwrap();

    let input = PacketMuxInput::open(&input_path).unwrap();
    let output_path = dir.join("copy.mp4");
    let inputs = [input];
    let report = mux_whole_files(&inputs, &output_path, true).unwrap();
    assert_eq!(report.video_samples, 90);
    assert!(report.audio_samples > 0);
    assert_eq!(report.video_sample_descriptions, 1);

    let source_table = sample_table::try_read(&input_path.to_string_lossy()).unwrap();
    let output_table = sample_table::try_read(&output_path.to_string_lossy()).unwrap();
    for (source_track, output_track) in source_table
        .tracks
        .iter()
        .zip(output_table.tracks.iter())
        .filter(|(s, _)| s.handler_type == "vide" || s.handler_type == "soun")
    {
        assert_eq!(source_track.sample_count(), output_track.sample_count());
        for ordinal in 0..source_track.sample_count() {
            let source = source_track.sample_at(ordinal);
            let copied = output_track.sample_at(ordinal);
            assert_eq!(source.size, copied.size, "sample {ordinal} size");
            assert_eq!(
                source.duration, copied.duration,
                "sample {ordinal} duration"
            );
            assert_eq!(source.is_key, copied.is_key, "sample {ordinal} keyframe");
            assert_eq!(
                sample_bytes(&input_path, source.position, source.size),
                sample_bytes(&output_path, copied.position, copied.size),
                "sample {ordinal} payload"
            );
        }
    }
}

#[test]
fn concatenating_two_whole_files_preserves_per_segment_payloads() {
    if ci_skip::should_skip_gpu() {
        return;
    }
    let _guard = gpu_test_lock().lock().unwrap();
    let dir = test_dir("packetmux-concat");
    let first_path = dir.join("first.mp4");
    let second_path = dir.join("second.mp4");
    write_synthetic_av_video(&first_path, 320, 192, 60, 60).unwrap();
    write_synthetic_av_video(&second_path, 320, 192, 60, 60).unwrap();
    let inputs = [
        PacketMuxInput::open(&first_path).unwrap(),
        PacketMuxInput::open(&second_path).unwrap(),
    ];
    let output_path = dir.join("concat.mp4");
    let report = mux_whole_files(&inputs, &output_path, false).unwrap();
    assert_eq!(report.video_samples, 120);
    let max_video_gap = ffprobe_max_video_timestamp_gap(&output_path);
    assert!(
        max_video_gap <= 1,
        "video timestamps have a discontinuity of {max_video_gap} ticks"
    );
    let output_table = sample_table::try_read(&output_path.to_string_lossy()).unwrap();
    let output_video = output_table.video_tracks()[0].clone();
    assert_eq!(output_video.sample_count(), 120);
    for (input_index, source_path) in [first_path, second_path].iter().enumerate() {
        let input = &inputs[input_index];
        for ordinal in 0..input.video_track().sample_count() {
            let source = input.video_track().sample_at(ordinal);
            let copied = output_video.sample_at(input_index * 60 + ordinal);
            assert_eq!(
                sample_bytes(source_path, source.position, source.size),
                sample_bytes(&output_path, copied.position, copied.size),
                "input {input_index} video sample {ordinal}"
            );
        }
    }
}

#[test]
fn non_keyframe_segment_start_is_rejected() {
    if ci_skip::should_skip_gpu() {
        return;
    }
    let _guard = gpu_test_lock().lock().unwrap();
    let dir = test_dir("packetmux-keyframe");
    let input_path = dir.join("input.mp4");
    write_synthetic_av_video(&input_path, 320, 192, 60, 90).unwrap();
    let inputs = [PacketMuxInput::open(&input_path).unwrap()];
    let mut segment = whole_file_segments(&inputs).remove(0);
    segment.video_first = 1;
    segment.video_count = 20;
    let error = mux_copy_segments(&inputs, &[segment], &dir.join("bad.mp4"), true).unwrap_err();
    assert!(error.to_string().contains("keyframe"), "{error}");
}
