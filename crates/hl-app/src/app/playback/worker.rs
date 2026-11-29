use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use hl_render::preview_playback::{
    PlaybackPreviewFrame, PlaybackPreviewQuality, TimelinePreviewRenderer,
    build_preview_audio_timeline,
};

use crate::preview_audio::{AudioClockAnchor, PlaybackSyncControl, PreviewAudioPlayer};

use super::ring::{
    PLAYBACK_RING_AHEAD_FRAMES, PLAYBACK_RING_CAPACITY, PlaybackFrameRing, PlaybackRingFrame,
};
use crate::app::WorkEvent;

// At 60 fps twelve misses are a visible fifth-of-a-second hitch before the
// first quality reduction. Start the already-conservative tap/resolution
// ladder after four missed deadlines, then require another twelve for each
// following rung so one impact spike does not cascade through every step.
const INITIAL_DEGRADE_SKIPPED_FRAMES: usize = 4;
const DEGRADE_STEP_SKIPPED_FRAMES: usize = 12;

pub(crate) struct PlaybackWorkerParams {
    pub(crate) edit_json: String,
    pub(crate) base: PathBuf,
    pub(crate) start_time: f64,
    pub(crate) loop_range: Option<(f64, f64)>,
    pub(crate) quality: PlaybackPreviewQuality,
    pub(crate) prefetch: bool,
    pub(crate) generation: u64,
    pub(crate) stop: Arc<AtomicBool>,
    pub(crate) sync_control: Arc<PlaybackSyncControl>,
    pub(crate) ring: Arc<PlaybackFrameRing>,
    pub(crate) tx: async_channel::Sender<WorkEvent>,
    pub(crate) av_sync_log_path: Option<PathBuf>,
}

pub(in crate::app) fn playback_worker(params: PlaybackWorkerParams) {
    let result = run_playback_worker(&params);
    let error = result.err().map(|e| format!("{e:#}"));
    let completed = error.is_none() && !params.stop.load(Ordering::Relaxed);
    let _ = params.tx.send_blocking(WorkEvent::PlaybackFinished {
        generation: params.generation,
        error,
        completed,
    });
}

fn audio_clock_anchor(player: &Option<PreviewAudioPlayer>) -> Option<AudioClockAnchor> {
    player.as_ref()?.clock_anchor()
}

fn insert_playback_frame(
    frame: PlaybackPreviewFrame,
    fps: f64,
    skipped_frames: usize,
    produced_times: &mut std::collections::VecDeque<Instant>,
    generation: u64,
    ring: &Arc<PlaybackFrameRing>,
    tx: &async_channel::Sender<WorkEvent>,
) -> bool {
    let now = Instant::now();
    produced_times.push_back(now);
    while produced_times
        .front()
        .is_some_and(|time| now.duration_since(*time) > Duration::from_secs(2))
    {
        produced_times.pop_front();
    }
    let effective_fps = if produced_times.len() > 1 {
        let span = now
            .duration_since(*produced_times.front().unwrap())
            .as_secs_f64();
        if span > 0.0 {
            (produced_times.len() - 1) as f64 / span
        } else {
            0.0
        }
    } else {
        fps
    };
    let timeline_frame = frame.timeline_frame;
    let output_time = timeline_frame as f64 / fps;
    let Some(image) = crate::app::preview_render_image(frame.frame) else {
        return true;
    };
    ring.insert(PlaybackRingFrame {
        timeline_frame,
        output_time,
        image,
    });
    ring.set_rates(effective_fps, skipped_frames);
    record_playback_stats(timeline_frame, output_time, effective_fps, skipped_frames);
    if ring.mark_wake_sent() {
        return tx
            .send_blocking(WorkEvent::PlaybackRingReady { generation })
            .is_ok();
    }
    true
}

fn record_playback_stats(
    timeline_frame: usize,
    output_time: f64,
    effective_fps: f64,
    skipped_frames: usize,
) {
    if !timeline_frame.is_multiple_of(30) {
        return;
    }
    let Ok(path) = std::env::var("HL_PLAYBACK_STATS") else {
        return;
    };
    let line = format!(
        "frame={timeline_frame},time={output_time:.3},fps={effective_fps:.3},skipped={skipped_frames}\n"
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

pub(in crate::app) fn write_av_sync_log(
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

/// Drop one rung on the playback-quality ladder after repeated deadline
/// misses. Taps are thinned before resolution is reduced; decode positions
/// are preserved, so degradation never resynchronizes A/V. The threshold
/// scales with each step so a brief impact spike does not cascade to the
/// lowest quality in one pass.
fn degrade_quality_after_skips(
    renderer: &mut TimelinePreviewRenderer,
    skipped_frames: usize,
    next_threshold: &mut usize,
) {
    if skipped_frames < *next_threshold {
        return;
    }
    if let Some(degraded) = renderer.quality().degraded()
        && renderer.set_quality(degraded).is_ok()
    {
        eprintln!(
            "playback preview degraded quality to denominator {} / {} taps after {skipped_frames} skipped frames",
            degraded.resolution_denominator, degraded.max_taps
        );
    }
    *next_threshold = skipped_frames + DEGRADE_STEP_SKIPPED_FRAMES;
}

pub(crate) fn run_playback_worker(params: &PlaybackWorkerParams) -> anyhow::Result<()> {
    let PlaybackWorkerParams {
        edit_json,
        base,
        start_time,
        loop_range,
        quality,
        prefetch,
        generation,
        stop,
        sync_control,
        ring,
        tx,
        av_sync_log_path,
    } = params;
    let start_time = *start_time;
    let loop_range = *loop_range;
    let quality = *quality;
    let prefetch = *prefetch;
    let generation = *generation;
    let worker_started = Instant::now();
    let edit = serde_json::from_str::<hl_editlist::EditList>(edit_json)
        .map_err(|e| anyhow::anyhow!("EditList を解釈できません: {e}"))?;
    let audio_needed = edit.project.audio_policy == hl_editlist::AudioPolicy::Keep
        || !edit.audio_tracks.is_empty();
    // Start the ranged audio decode before decoder/shader creation so the two
    // startup costs overlap. Playback then waits for the first audible audio
    // sample before starting the video clock, so a slow mix becomes startup
    // latency rather than silent video.
    let (audio_tx, audio_rx) = std::sync::mpsc::channel();
    let audio_edit = edit.clone();
    let audio_base = base.to_path_buf();
    std::thread::spawn(move || {
        let result =
            build_preview_audio_timeline(&audio_edit, &audio_base).map_err(|e| format!("{e:#}"));
        let _ = audio_tx.send(result);
    });
    let lookahead = if prefetch {
        PLAYBACK_RING_AHEAD_FRAMES
    } else {
        0
    };
    let mut renderer =
        TimelinePreviewRenderer::new_with_decode_lookahead(&edit, base, quality, lookahead)?;
    let fps = renderer.output_fps();
    let total_frames = renderer.total_frames();
    if total_frames == 0 {
        return Ok(());
    }
    let start_frame = ((start_time * fps).round() as usize).min(total_frames - 1);
    renderer.seek_output_frame(start_frame);

    let mut audio_player = None;
    let mut audio_timeline = None;
    let mut audio_launch_attempted = false;
    let mut audio_startup_seconds = None;
    let mut audio_mix_wait_seconds = 0.0;
    let mut audio_device_start_seconds = 0.0;
    let mut audio_sync_priming_seconds = 0.0;

    let mut skipped_frames = 0usize;
    let mut degrade_threshold = INITIAL_DEGRADE_SKIPPED_FRAMES;
    let mut produced_times = std::collections::VecDeque::new();
    let mut av_sync_samples: Vec<(f64, f64, f64, f64, f64)> = Vec::new();
    // Keep the completed-frame ring shallow. Two frames of forward lookahead
    // cover the scanout prediction without letting producer throughput turn
    // into a queue of stale images; the oldest slot is replaced as soon as
    // a newer lookahead frame is ready.
    // Decoder creation, shader compilation, and the first compressed-frame
    // walk are pipeline startup costs rather than playback latency. Prime the
    // first frame and the small lookahead before starting the output clock so
    // they do not appear as spurious dropped frames.
    let prime_count = if prefetch { PLAYBACK_RING_CAPACITY } else { 1 };
    for _ in 0..prime_count {
        let Some(frame) = renderer.render_next()? else {
            break;
        };
        if !insert_playback_frame(
            frame,
            fps,
            skipped_frames,
            &mut produced_times,
            generation,
            ring,
            tx,
        ) {
            return Ok(());
        }
    }
    if audio_needed {
        let sync_started = Instant::now();
        match audio_rx.recv() {
            Ok(result) => {
                audio_launch_attempted = true;
                match result {
                    Ok(Some(timeline)) => {
                        audio_mix_wait_seconds = sync_started.elapsed().as_secs_f64();
                        let device_started = Instant::now();
                        let timeline = Arc::new(timeline);
                        audio_timeline = Some(timeline.clone());
                        match PreviewAudioPlayer::start(timeline, start_time, sync_control.clone())
                        {
                            Ok(player) => {
                                let callback_deadline = Instant::now() + Duration::from_secs(2);
                                while player.playback_timing().is_none()
                                    && player.error().is_none()
                                    && Instant::now() < callback_deadline
                                {
                                    std::thread::sleep(Duration::from_millis(1));
                                }
                                if let Some(error) = player.error() {
                                    let _ = tx.send_blocking(WorkEvent::PlaybackAudio {
                                        generation,
                                        result: Err(error),
                                    });
                                } else if player.playback_timing().is_none() {
                                    let _ = tx.send_blocking(WorkEvent::PlaybackAudio {
                                        generation,
                                        result: Err(
                                            "音声デバイスの再生開始がタイムアウトしました".into()
                                        ),
                                    });
                                } else {
                                    if let (Some(position), Some((callback_at, playback_delay))) =
                                        (player.timeline_position(), player.playback_timing())
                                        && position <= start_time + 1e-9
                                    {
                                        let remaining =
                                            playback_delay.saturating_sub(callback_at.elapsed());
                                        if !remaining.is_zero() {
                                            std::thread::sleep(remaining);
                                        }
                                    }
                                    audio_device_start_seconds =
                                        device_started.elapsed().as_secs_f64();
                                    if let Some(anchor) = player.clock_anchor() {
                                        ring.set_audio_clock(anchor);
                                    }
                                    audio_player = Some(player);
                                    let _ = tx.send_blocking(WorkEvent::PlaybackAudio {
                                        generation,
                                        result: Ok(()),
                                    });
                                }
                            }
                            Err(e) => {
                                let _ = tx.send_blocking(WorkEvent::PlaybackAudio {
                                    generation,
                                    result: Err(e),
                                });
                            }
                        }
                    }
                    Ok(None) => {}
                    Err(e) => {
                        let _ = tx.send_blocking(WorkEvent::PlaybackAudio {
                            generation,
                            result: Err(e),
                        });
                    }
                }
            }
            Err(_) => {
                audio_launch_attempted = true;
                let _ = tx.send_blocking(WorkEvent::PlaybackAudio {
                    generation,
                    result: Err("音声ミックス処理が途中で終了しました".into()),
                });
            }
        }
        audio_sync_priming_seconds = sync_started.elapsed().as_secs_f64();
    }
    let playback_start_seconds = worker_started.elapsed().as_secs_f64();
    let mut started = Instant::now();
    let start_qpc_nanos = crate::util::qpc::ticks_to_nanos(crate::util::qpc::now_ticks());
    let clock_start_output_time = start_frame as f64 / fps;
    ring.start_clock(clock_start_output_time, start_qpc_nanos);
    if let Some(anchor) = audio_clock_anchor(&audio_player) {
        ring.set_audio_clock(anchor);
    }
    record_av_sync_sample(
        &audio_player,
        start_time,
        clock_start_output_time,
        fps,
        &mut av_sync_samples,
    );
    while !stop.load(Ordering::Relaxed) {
        if !audio_launch_attempted {
            match audio_rx.try_recv() {
                Ok(result) => {
                    audio_launch_attempted = true;
                    match result {
                        Ok(Some(timeline)) => {
                            let position = start_time + started.elapsed().as_secs_f64();
                            let timeline = Arc::new(timeline);
                            audio_timeline = Some(timeline.clone());
                            match PreviewAudioPlayer::start(
                                timeline,
                                position,
                                sync_control.clone(),
                            ) {
                                Ok(player) => {
                                    if let Some(anchor) = player.clock_anchor() {
                                        ring.set_audio_clock(anchor);
                                    }
                                    audio_player = Some(player);
                                    let _ = tx.send_blocking(WorkEvent::PlaybackAudio {
                                        generation,
                                        result: Ok(()),
                                    });
                                }
                                Err(e) => {
                                    let _ = tx.send_blocking(WorkEvent::PlaybackAudio {
                                        generation,
                                        result: Err(e),
                                    });
                                }
                            }
                        }
                        Ok(None) => {}
                        Err(e) => {
                            let _ = tx.send_blocking(WorkEvent::PlaybackAudio {
                                generation,
                                result: Err(e),
                            });
                        }
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    audio_launch_attempted = true;
                    let _ = tx.send_blocking(WorkEvent::PlaybackAudio {
                        generation,
                        result: Err("音声ミックス処理が途中で終了しました".into()),
                    });
                }
            }
        }
        if audio_player.is_some()
            && let Some(anchor) = audio_clock_anchor(&audio_player)
        {
            ring.set_audio_clock(anchor);
        }
        if audio_startup_seconds.is_none()
            && audio_player
                .as_ref()
                .and_then(PreviewAudioPlayer::timeline_position)
                .is_some()
        {
            audio_startup_seconds = Some(started.elapsed().as_secs_f64());
        }
        let elapsed = started.elapsed().as_secs_f64();
        let target = start_frame + (elapsed * fps + 0.5).floor() as usize;
        if let Some((loop_start, loop_end)) = loop_range {
            let loop_start_frame = ((loop_start * fps).round() as usize).min(total_frames - 1);
            let loop_end_frame =
                ((loop_end * fps).round() as usize).clamp(loop_start_frame + 1, total_frames);
            if target >= loop_end_frame {
                renderer.seek_output_frame(loop_start_frame);
                ring.reset_for_loop();
                for _ in 0..prime_count {
                    if stop.load(Ordering::Relaxed) {
                        return Ok(());
                    }
                    let Some(frame) = renderer.render_next()? else {
                        break;
                    };
                    if !insert_playback_frame(
                        frame,
                        fps,
                        skipped_frames,
                        &mut produced_times,
                        generation,
                        ring,
                        tx,
                    ) {
                        return Ok(());
                    }
                }
                if let Some(timeline) = audio_timeline.clone() {
                    drop(audio_player.take());
                    match PreviewAudioPlayer::start(timeline, loop_start, sync_control.clone()) {
                        Ok(player) => {
                            if let Some(anchor) = player.clock_anchor() {
                                ring.set_audio_clock(anchor);
                            }
                            audio_player = Some(player);
                        }
                        Err(error) => {
                            let _ = tx.send_blocking(WorkEvent::PlaybackAudio {
                                generation,
                                result: Err(error),
                            });
                        }
                    }
                }
                started = Instant::now();
                ring.start_clock(
                    loop_start,
                    crate::util::qpc::ticks_to_nanos(crate::util::qpc::now_ticks()),
                );
                continue;
            }
        } else if target >= total_frames {
            break;
        }
        let playback_position = clock_start_output_time + elapsed;
        let frame_duration = 1.0 / fps;
        // Frames more than one output interval behind the playback clock can
        // no longer be the nearest frame for a future scanout. Discard them
        // before they consume one of the three ring slots.
        ring.retire_before(playback_position - frame_duration);

        // Frames that were pre-rendered but are already behind the output
        // clock are dropped without touching the GPU again.
        let oldest_needed = start_frame.max(target.saturating_sub(1));
        if renderer.next_output_frame() < oldest_needed {
            match renderer.skip_next()? {
                Some(_) => {
                    skipped_frames += 1;
                    degrade_quality_after_skips(
                        &mut renderer,
                        skipped_frames,
                        &mut degrade_threshold,
                    );
                    ring.set_rates(fps, skipped_frames);
                }
                None => return Ok(()),
            }
            continue;
        }

        let desired_max = (target + lookahead).min(total_frames - 1);
        if renderer.next_output_frame() <= desired_max {
            let Some(frame) = renderer.render_next()? else {
                return Ok(());
            };
            // Composition itself can cost a nontrivial part of a frame. If the
            // output clock advanced while this frame was being composited,
            // discard it instead of presenting late video behind the audio
            // clock; the skip path above will catch the decoder up.
            let current_elapsed = started.elapsed().as_secs_f64();
            let current_target = start_frame + (current_elapsed * fps + 0.5).floor() as usize;
            if frame.timeline_frame < start_frame.max(current_target.saturating_sub(1)) {
                skipped_frames += 1;
                degrade_quality_after_skips(&mut renderer, skipped_frames, &mut degrade_threshold);
                ring.set_rates(fps, skipped_frames);
                continue;
            }
            let video_position = frame.timeline_frame as f64 / fps;
            if !insert_playback_frame(
                frame,
                fps,
                skipped_frames,
                &mut produced_times,
                generation,
                ring,
                tx,
            ) {
                break;
            }
            record_av_sync_sample(
                &audio_player,
                start_time + started.elapsed().as_secs_f64(),
                video_position,
                fps,
                &mut av_sync_samples,
            );
            continue;
        }

        std::thread::sleep(Duration::from_millis(1));
    }
    write_av_sync_log(
        &av_sync_samples,
        audio_startup_seconds,
        playback_start_seconds,
        audio_mix_wait_seconds,
        audio_device_start_seconds,
        audio_sync_priming_seconds,
        av_sync_log_path.as_deref(),
    );
    drop(audio_player);
    Ok(())
}

fn record_av_sync_sample(
    player: &Option<PreviewAudioPlayer>,
    elapsed: f64,
    video_position: f64,
    fps: f64,
    samples: &mut Vec<(f64, f64, f64, f64, f64)>,
) {
    let Some(player) = player else {
        return;
    };
    let Some(audio_position) = player.timeline_position() else {
        return;
    };
    let diff = video_position - audio_position;
    samples.push((elapsed, video_position, audio_position, diff, diff * fps));
}
