use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use hl_editlist::{AudioPolicy, EncoderKind, OutputTransfer};
use hl_render::preview_playback::PlaybackPreviewQuality;

use super::playback::{PlaybackWorkerParams, run_playback_worker};
use crate::preview_audio::PlaybackSyncControl;

fn present_sync_log_path() -> Option<PathBuf> {
    std::env::var_os("HL_PRESENT_AV_SYNC_LOG").map(PathBuf::from)
}

pub(super) fn reset_present_sync_log() {
    let Some(path) = present_sync_log_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(
        path,
        "frame,video_position,audio_position_at_present,diff_seconds,diff_output_frames,emit_to_present_ms,audio_delay_ms
",
    );
}

pub(super) fn present_diff_seconds(
    measurement: &super::PresentSyncMeasurement,
    presented_at: Instant,
) -> f64 {
    let audio_position = measurement.audio_position
        + presented_at
            .duration_since(measurement.audio_sampled_at)
            .as_secs_f64();
    measurement.output_time - audio_position
}

pub(super) fn record_present_sync_measurement(
    measurement: super::PresentSyncMeasurement,
    presented_at: Instant,
    audio_delay_seconds: f64,
) {
    let Some(path) = present_sync_log_path() else {
        return;
    };
    let audio_position = measurement.audio_position
        + presented_at
            .duration_since(measurement.audio_sampled_at)
            .as_secs_f64();
    let diff = measurement.output_time - audio_position;
    let emit_to_present_ms = presented_at
        .duration_since(measurement.emitted_at)
        .as_secs_f64()
        * 1000.0;
    let line = format!(
        "{},{:.6},{:.6},{:.6},{:.3},{:.3},{:.3}
",
        measurement.timeline_frame,
        measurement.output_time,
        audio_position,
        diff,
        diff * measurement.output_fps,
        emit_to_present_ms,
        audio_delay_seconds * 1000.0
    );
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        use std::io::Write;
        let _ = file.write_all(line.as_bytes());
    }
}

/// Run the realtime playback worker against a deterministic synthetic AV clip
/// and return the opt-in AV sync measurement metadata. This is development
/// measurement infrastructure used by `examples/measure_preview_av_sync.rs`.
#[doc(hidden)]
pub fn measure_preview_av_sync(root: &Path) -> anyhow::Result<String> {
    use hl_editlist::{
        Codec, ColorSpace, FrameSynthesis, OutputSettings, Project, RationalRate, RationalTime,
        Source, SourceType, TimeMap, TimeRange, Track, TrackKind,
    };

    std::fs::create_dir_all(root)?;
    let input = root.join("input-av.mp4");
    let status = std::process::Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x192:rate=60",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000",
            "-t",
            "4",
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-bf",
            "0",
            "-g",
            "30",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-ac",
            "2",
        ])
        .arg(&input)
        .status()?;
    if !status.success() {
        anyhow::bail!("ffmpeg could not create the AV sync measurement input");
    }
    let edit = hl_editlist::EditList {
        schema_version: 1,
        project: Project {
            output: OutputSettings {
                width: 1920,
                height: 1080,
                fps: RationalRate::FPS_60,
                codec: Codec::H264,
                bitrate: 2_000_000,
                encoder: EncoderKind::Hardware,
                bit_depth: 8,
                transfer: OutputTransfer::Sdr,
            },
            audio_policy: AudioPolicy::Keep,
            lut: None,
        },
        sources: vec![Source {
            id: "src".into(),
            path: input.file_name().unwrap().to_string_lossy().to_string(),
            fps: 60.0,
            width: 320,
            height: 192,
            duration: RationalTime::new(4, 1),
            color_space: ColorSpace::Bt709Limited,
            source_type: SourceType::LiveRecording,
        }],
        markers: Vec::new(),
        tracks: vec![Track {
            id: "video".into(),
            kind: TrackKind::Video,
            clips: vec![hl_editlist::Clip {
                id: "clip".into(),
                source_id: "src".into(),
                source_range: TimeRange {
                    start: RationalTime::ZERO,
                    duration: RationalTime::new(4, 1),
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
        delivery: None,
        smart_render: None,
    };
    let edit_json = serde_json::to_string(&edit)?;
    let log = root.join("av-sync.csv");
    let (tx, rx) = async_channel::unbounded();
    let stop = Arc::new(AtomicBool::new(false));
    let params = PlaybackWorkerParams {
        edit_json,
        base: root.to_path_buf(),
        start_time: 0.0,
        quality: PlaybackPreviewQuality::fast(),
        prefetch: false,
        generation: 1,
        stop,
        sync_control: Arc::new(PlaybackSyncControl::new()),
        tx,
        av_sync_log_path: Some(log.clone()),
    };
    let worker = std::thread::spawn(move || run_playback_worker(&params));
    while rx.recv_blocking().is_ok() {}
    worker
        .join()
        .map_err(|_| anyhow::anyhow!("preview measurement worker panicked"))??;
    Ok(std::fs::read_to_string(log.with_extension("meta.json"))?)
}
