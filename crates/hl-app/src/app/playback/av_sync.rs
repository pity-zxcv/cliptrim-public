use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

use gpui_windows::ScanoutAfter;
use hl_editlist::{AudioPolicy, EncoderKind, OutputTransfer};
use hl_render::preview_playback::PlaybackPreviewQuality;

use super::worker::{PlaybackWorkerParams, run_playback_worker};
use crate::app::PresentSyncMeasurement;
use crate::preview_audio::PlaybackSyncControl;
use crate::util::qpc;

fn present_sync_log_path() -> Option<PathBuf> {
    std::env::var_os("HL_PRESENT_AV_SYNC_LOG").map(PathBuf::from)
}

pub(in crate::app) fn reset_present_sync_log() {
    let Some(path) = present_sync_log_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(
        path,
        "frame,video_position,audio_position_at_scanout,diff_seconds,diff_output_frames,emit_to_scanout_ms,present_to_scanout_ms,audio_delay_ms,present_count,scanout_qpc_ticks\n",
    );
}

#[derive(Clone)]
pub(in crate::app) struct ScanoutSyncDispatcher {
    tx: Sender<ScanoutJob>,
}

struct ScanoutJob {
    hwnd: isize,
    submitted_after_qpc: u64,
    measurement: PresentSyncMeasurement,
    sync_control: Arc<PlaybackSyncControl>,
    observe_sync: bool,
}

struct ActiveScanoutJob {
    job: ScanoutJob,
    queued_at: Instant,
}

impl ScanoutSyncDispatcher {
    pub(in crate::app) fn new() -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("hl-scanout-sync".to_string())
            .spawn(move || scanout_worker_loop(rx))
            .expect("failed to spawn scanout sync worker");
        Self { tx }
    }

    pub(in crate::app) fn submit(
        &self,
        hwnd: isize,
        submitted_after_qpc: u64,
        measurement: PresentSyncMeasurement,
        sync_control: Arc<PlaybackSyncControl>,
        observe_sync: bool,
    ) {
        let _ = self.tx.send(ScanoutJob {
            hwnd,
            submitted_after_qpc,
            measurement,
            sync_control,
            observe_sync,
        });
    }
}

fn scanout_worker_loop(rx: Receiver<ScanoutJob>) {
    let mut active: VecDeque<ActiveScanoutJob> = VecDeque::new();
    let mut channel_open = true;
    loop {
        while channel_open {
            match rx.try_recv() {
                Ok(job) => active.push_back(ActiveScanoutJob {
                    job,
                    queued_at: Instant::now(),
                }),
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    channel_open = false;
                    break;
                }
            }
        }
        if active.is_empty() {
            if !channel_open {
                return;
            }
            match rx.recv() {
                Ok(job) => {
                    active.push_back(ActiveScanoutJob {
                        job,
                        queued_at: Instant::now(),
                    });
                    continue;
                }
                Err(_) => return,
            }
        }

        let mut index = 0;
        while index < active.len() {
            let outcome = gpui_windows::scanout_after(
                active[index].job.hwnd,
                active[index].job.submitted_after_qpc,
            );
            let timed_out = active[index].queued_at.elapsed() > Duration::from_millis(250);
            let terminal = !matches!(outcome, ScanoutAfter::Waiting) || timed_out;
            if terminal {
                let active_job = active.remove(index).expect("active scanout job missing");
                finish_scanout_job(active_job.job, outcome);
            } else {
                index += 1;
            }
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn finish_scanout_job(job: ScanoutJob, outcome: ScanoutAfter) {
    let ScanoutAfter::Scanout(timing) = outcome else {
        return;
    };
    let measurement = job.measurement;
    let scanout_qpc_nanos = qpc::ticks_to_nanos(timing.scanout_qpc);
    let audio_position = measurement
        .audio_clock
        .position_at_qpc_nanos(scanout_qpc_nanos, &job.sync_control);
    let diff = measurement.output_time - audio_position;
    if job.observe_sync {
        job.sync_control
            .observe_scanout_latency(qpc::signed_ticks_duration_seconds(
                timing.scanout_qpc,
                measurement.emitted_qpc_ticks,
            ));
    }
    record_scanout_sync_measurement(
        measurement,
        timing,
        audio_position,
        diff,
        job.sync_control.lead_seconds(),
    );
}

fn record_scanout_sync_measurement(
    measurement: PresentSyncMeasurement,
    timing: gpui_windows::ScanoutFrameTiming,
    audio_position: f64,
    diff: f64,
    audio_delay_seconds: f64,
) {
    let Some(path) = present_sync_log_path() else {
        return;
    };
    let emit_to_scanout_ms =
        qpc::signed_ticks_duration_seconds(timing.scanout_qpc, measurement.emitted_qpc_ticks)
            * 1000.0;
    let present_to_scanout_ms =
        qpc::signed_ticks_duration_seconds(timing.scanout_qpc, timing.submitted_qpc) * 1000.0;
    let line = format!(
        "{},{:.6},{:.6},{:.6},{:.3},{:.3},{:.3},{:.3},{},{}\n",
        measurement.timeline_frame,
        measurement.output_time,
        audio_position,
        diff,
        diff * measurement.output_fps,
        emit_to_scanout_ms,
        present_to_scanout_ms,
        audio_delay_seconds * 1000.0,
        timing.present_count,
        timing.scanout_qpc,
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
        Source, SourceType, TimeMap, TimeRange, Track, TrackKind, TransitionEdge,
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
                encoder_quality: hl_editlist::EncoderQuality::Speed,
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
            clips: vec![
                hl_editlist::Clip {
                    id: "clip-a".into(),
                    source_id: "src".into(),
                    source_range: TimeRange {
                        start: RationalTime::ZERO,
                        duration: RationalTime::new(11, 5),
                    },
                    time_map: TimeMap::constant(1.0),
                    frame_synthesis: FrameSynthesis::Nearest,
                    effects: Vec::new(),
                    interpolate: None,
                    lut: None,
                    analysis_ref: None,
                },
                hl_editlist::Clip {
                    id: "clip-b".into(),
                    source_id: "src".into(),
                    source_range: TimeRange {
                        start: RationalTime::new(9, 5),
                        duration: RationalTime::new(11, 5),
                    },
                    time_map: TimeMap::constant(1.0),
                    frame_synthesis: FrameSynthesis::Nearest,
                    effects: Vec::new(),
                    interpolate: None,
                    lut: None,
                    analysis_ref: None,
                },
            ],
        }],
        audio_tracks: Vec::new(),
        transitions: vec![TransitionEdge::crossfade("clip-a", RationalTime::new(2, 5))],
        sfx_events: Vec::new(),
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
        loop_range: None,
        quality: PlaybackPreviewQuality::fast(),
        prefetch: false,
        generation: 1,
        stop,
        sync_control: Arc::new(PlaybackSyncControl::new()),
        ring: Arc::new(super::ring::PlaybackFrameRing::new()),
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
