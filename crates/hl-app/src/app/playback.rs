use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use hl_render::preview_playback::{
    PlaybackPreviewFrame, PlaybackPreviewQuality, TimelinePreviewRenderer,
    build_preview_audio_timeline,
};

use crate::preview_audio::{PlaybackSyncControl, PreviewAudioPlayer};

use super::{PlaybackFramePayload, WorkEvent};
/// Shared estimate of the GPUI handoff-to-present delay. The audio callback
/// applies it as a gradually ramped delay; the UI writes it from frame callbacks.
pub(crate) struct PlaybackWorkerParams {
    pub(crate) edit_json: String,
    pub(crate) base: PathBuf,
    pub(crate) start_time: f64,
    pub(crate) quality: PlaybackPreviewQuality,
    pub(crate) prefetch: bool,
    pub(crate) generation: u64,
    pub(crate) stop: Arc<AtomicBool>,
    pub(crate) sync_control: Arc<PlaybackSyncControl>,
    pub(crate) tx: async_channel::Sender<WorkEvent>,
    pub(crate) av_sync_log_path: Option<PathBuf>,
}

pub(super) fn playback_worker(params: PlaybackWorkerParams) {
    let result = run_playback_worker(&params);
    let error = result.err().map(|e| format!("{e:#}"));
    let _ = params.tx.send_blocking(WorkEvent::PlaybackFinished {
        generation: params.generation,
        error,
    });
}

fn audio_position_sample(player: &Option<PreviewAudioPlayer>) -> Option<(f64, Instant)> {
    let position = player.as_ref()?.timeline_position()?;
    Some((position, Instant::now()))
}

fn deliver_playback_frame(
    frame: PlaybackPreviewFrame,
    fps: f64,
    skipped_frames: usize,
    produced_times: &mut std::collections::VecDeque<Instant>,
    generation: u64,
    tx: &async_channel::Sender<WorkEvent>,
    audio_sample: Option<(f64, Instant)>,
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
    let payload = PlaybackFramePayload {
        timeline_frame: frame.timeline_frame,
        output_time: frame.timeline_frame as f64 / fps,
        frame: frame.frame,
        effective_fps,
        skipped_frames,
        emitted_at: now,
        audio_position: audio_sample.map(|(position, _)| position),
        audio_sampled_at: audio_sample.map(|(_, instant)| instant),
    };
    tx.send_blocking(WorkEvent::PlaybackFrame {
        generation,
        result: Ok(payload),
    })
    .is_ok()
}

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

pub(crate) fn run_playback_worker(params: &PlaybackWorkerParams) -> anyhow::Result<()> {
    let PlaybackWorkerParams {
        edit_json,
        base,
        start_time,
        quality,
        prefetch,
        generation,
        stop,
        sync_control,
        tx,
        av_sync_log_path,
    } = params;
    let start_time = *start_time;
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
    let mut renderer = TimelinePreviewRenderer::new(&edit, base, quality)?;
    let fps = renderer.output_fps();
    let total_frames = renderer.total_frames();
    if total_frames == 0 {
        return Ok(());
    }
    let start_frame = ((start_time * fps).round() as usize).min(total_frames - 1);
    renderer.seek_output_frame(start_frame);

    let mut audio_player = None;
    let mut audio_launch_attempted = false;
    let mut audio_startup_seconds = None;
    let mut audio_mix_wait_seconds = 0.0;
    let mut audio_device_start_seconds = 0.0;
    let mut audio_sync_priming_seconds = 0.0;

    let mut skipped_frames = 0usize;
    let mut produced_times = std::collections::VecDeque::new();
    let mut av_sync_samples: Vec<(f64, f64, f64, f64, f64)> = Vec::new();
    let mut cache = std::collections::BTreeMap::new();
    // Keep the lookahead small. A deep queue is counterproductive here: when
    // rendering is close to realtime, frames near the front of a deep queue go
    // stale before the clock reaches them and the renderer wastes most of its
    // throughput replacing them. A few frames absorb jitter without wasting work.
    let lookahead = if quality.resolution_denominator > 1 {
        4usize
    } else {
        3usize
    };
    // Decoder creation, shader compilation, and the first compressed-frame
    // walk are pipeline startup costs rather than playback latency. Prime the
    // first frame and the small lookahead before starting the output clock so
    // they do not appear as spurious dropped frames.
    let Some(first_frame) = renderer.render_next()? else {
        return Ok(());
    };
    if prefetch {
        for _ in 1..lookahead {
            let Some(frame) = renderer.render_next()? else {
                break;
            };
            cache.insert(frame.timeline_frame, frame);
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
                        match PreviewAudioPlayer::start(
                            Arc::new(timeline),
                            start_time,
                            sync_control.clone(),
                        ) {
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
    let started = Instant::now();
    let first_video_position = first_frame.timeline_frame as f64 / fps;
    if !deliver_playback_frame(
        first_frame,
        fps,
        skipped_frames,
        &mut produced_times,
        generation,
        tx,
        audio_position_sample(&audio_player),
    ) {
        return Ok(());
    }
    record_av_sync_sample(
        &audio_player,
        start_time,
        first_video_position,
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
                            match PreviewAudioPlayer::start(
                                Arc::new(timeline),
                                position,
                                sync_control.clone(),
                            ) {
                                Ok(player) => {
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
        if target >= total_frames {
            break;
        }

        // Frames that were pre-rendered but are already behind the output
        // clock are dropped without touching the GPU again.
        loop {
            let oldest = cache.first_key_value().map(|(frame, _)| *frame);
            if oldest.is_some_and(|frame| frame < target) {
                cache.pop_first();
                skipped_frames += 1;
            } else {
                break;
            }
        }
        if let Some(frame) = cache.remove(&target) {
            let video_position = frame.timeline_frame as f64 / fps;
            if !deliver_playback_frame(
                frame,
                fps,
                skipped_frames,
                &mut produced_times,
                generation,
                tx,
                audio_position_sample(&audio_player),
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

        if renderer.next_output_frame() < target {
            match renderer.skip_next()? {
                Some(_) => {
                    skipped_frames += 1;
                }
                None => return Ok(()),
            }
            continue;
        }
        if renderer.next_output_frame() == target {
            let Some(frame) = renderer.render_next()? else {
                return Ok(());
            };
            // Composition itself can cost a nontrivial part of a frame. If the
            // output clock advanced while this frame was being composited,
            // discard it instead of presenting late video behind the audio
            // clock; the skip path below will catch the decoder up.
            let current_elapsed = started.elapsed().as_secs_f64();
            let current_target = start_frame + (current_elapsed * fps + 0.5).floor() as usize;
            if frame.timeline_frame < current_target {
                skipped_frames += 1;
                continue;
            }
            let video_position = frame.timeline_frame as f64 / fps;
            if !deliver_playback_frame(
                frame,
                fps,
                skipped_frames,
                &mut produced_times,
                generation,
                tx,
                audio_position_sample(&audio_player),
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

        let can_prefetch = prefetch
            && renderer.next_output_frame() < target + lookahead
            && cache.len() < lookahead;
        if can_prefetch {
            let Some(frame) = renderer.render_next()? else {
                return Ok(());
            };
            cache.insert(frame.timeline_frame, frame);
        } else {
            std::thread::sleep(Duration::from_millis(1));
        }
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
