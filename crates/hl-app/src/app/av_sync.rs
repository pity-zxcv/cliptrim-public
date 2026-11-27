use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use hl_editlist::{AudioPolicy, EncoderKind};
use hl_render::preview_playback::PlaybackPreviewQuality;

use super::{PlaybackWorkerParams, run_playback_worker};

pub(super) fn write_av_sync_log(
    samples: &[(f64, f64, f64, f64, f64)],
    audio_startup_seconds: Option<f64>,
    playback_start_seconds: f64,
    audio_mix_wait_seconds: f64,
    audio_device_start_seconds: f64,
    audio_sync_priming_seconds: f64,
    explicit_path: Option<&Path>,
) {
    let Some(path) = explicit_path
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("CLIPTRIM_PREVIEW_AV_SYNC_LOG").map(PathBuf::from))
    else {
        return;
    };
    if samples.is_empty() {
        return;
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut text = String::from(
        "elapsed_seconds,video_position,audio_position,diff_seconds,diff_output_frames\n",
    );
    for (elapsed, video, audio, diff_seconds, diff_frames) in samples {
        text.push_str(&format!(
            "{elapsed:.6},{video:.6},{audio:.6},{diff_seconds:.6},{diff_frames:.3}\n"
        ));
    }
    let max_abs_diff_frames = samples
        .iter()
        .map(|sample| sample.4.abs())
        .fold(0.0f64, f64::max);
    let meta = format!(
        "{{\"audio_startup_seconds\":{},\"playback_start_seconds\":{playback_start_seconds:.6},\"audio_mix_wait_seconds\":{audio_mix_wait_seconds:.6},\"audio_device_start_seconds\":{audio_device_start_seconds:.6},\"audio_sync_priming_seconds\":{audio_sync_priming_seconds:.6},\"samples\":{},\"max_abs_diff_output_frames\":{max_abs_diff_frames:.6},\"within_one_output_frame\":{}}}\n",
        audio_startup_seconds
            .map(|value| format!("{value:.6}"))
            .unwrap_or_else(|| "null".to_string()),
        samples.len(),
        max_abs_diff_frames <= 1.0
    );
    let _ = std::fs::write(path.with_extension("meta.json"), meta);
    let _ = std::fs::write(path, text);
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
