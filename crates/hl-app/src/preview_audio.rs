//! Output-time preview audio playback through cpal.
//!
//! The mix itself is built by hl-render with final-render semantics. This
//! module only schedules that PCM on the default output device and converts
//! sample rate/channels at the device boundary.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample, Stream, StreamConfig};
use hl_render::audio::{AUDIO_SAMPLE_RATE, AudioTimeline};

pub struct PreviewAudioPlayer {
    _stream: Stream,
    error: Arc<Mutex<Option<String>>>,
    clock: Arc<Mutex<Option<AudioClockSnapshot>>>,
}

#[derive(Clone, Copy, Debug)]
struct AudioClockSnapshot {
    host_instant: Instant,
    first_frame: u64,
    playback_delay: Duration,
    output_rate: f64,
    start_seconds: f64,
}

impl PreviewAudioPlayer {
    pub fn start(timeline: Arc<AudioTimeline>, start_seconds: f64) -> Result<Self, String> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| "出力デバイスがありません".to_string())?;
        let config = device
            .default_output_config()
            .map_err(|e| format!("出力形式を読めません: {e}"))?;
        let error = Arc::new(Mutex::new(None));
        let clock = Arc::new(Mutex::new(None));
        let stream_config: StreamConfig = config.into();
        let stream = match config.sample_format() {
            SampleFormat::F32 => build_stream::<f32>(
                &device,
                &stream_config,
                timeline,
                start_seconds,
                error.clone(),
                clock.clone(),
            ),
            SampleFormat::I16 => build_stream::<i16>(
                &device,
                &stream_config,
                timeline,
                start_seconds,
                error.clone(),
                clock.clone(),
            ),
            SampleFormat::U16 => build_stream::<u16>(
                &device,
                &stream_config,
                timeline,
                start_seconds,
                error.clone(),
                clock.clone(),
            ),
            other => Err(format!("未対応の出力形式です: {other}")),
        }?;
        stream
            .play()
            .map_err(|e| format!("音声再生を始められません: {e}"))?;
        Ok(Self {
            _stream: stream,
            error,
            clock,
        })
    }

    pub fn error(&self) -> Option<String> {
        self.error.lock().ok()?.clone()
    }

    /// Current output-timeline position audible at the device. The first cpal
    /// playback timestamp anchors the clock; after that the stream is a
    /// continuous sequence of frames, so extrapolating that anchor avoids the
    /// discontinuities in per-buffer predictions caused by changing WASAPI
    /// buffer padding.
    pub fn timeline_position(&self) -> Option<f64> {
        let snapshot = (*self.clock.lock().ok()?)?;
        let since_playback = snapshot
            .host_instant
            .elapsed()
            .saturating_sub(snapshot.playback_delay);
        let frame =
            snapshot.first_frame as f64 + since_playback.as_secs_f64() * snapshot.output_rate;
        Some(snapshot.start_seconds + frame / snapshot.output_rate)
    }

    /// First callback host time and the delay after that callback when its
    /// first frame is predicted to reach the device. Playback startup uses
    /// this to align the video clock with the first audible sample rather than
    /// with the earlier callback submission time.
    pub fn playback_timing(&self) -> Option<(Instant, Duration)> {
        let snapshot = (*self.clock.lock().ok()?)?;
        Some((snapshot.host_instant, snapshot.playback_delay))
    }
}

fn build_stream<T>(
    device: &cpal::Device,
    config: &StreamConfig,
    timeline: Arc<AudioTimeline>,
    start_seconds: f64,
    error: Arc<Mutex<Option<String>>>,
    clock: Arc<Mutex<Option<AudioClockSnapshot>>>,
) -> Result<Stream, String>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = config.channels as usize;
    let output_rate = config.sample_rate as f64;
    let mut output_frame = 0u64;
    let err = {
        let error = error.clone();
        move |e: cpal::Error| {
            if let Ok(mut slot) = error.lock() {
                *slot = Some(e.to_string());
            }
        }
    };
    device
        .build_output_stream(
            *config,
            move |data: &mut [T], info| {
                let first_frame = output_frame;
                let playback_delay = info
                    .timestamp()
                    .playback
                    .saturating_duration_since(info.timestamp().callback);
                let snapshot = AudioClockSnapshot {
                    host_instant: Instant::now(),
                    first_frame,
                    playback_delay,
                    output_rate,
                    start_seconds,
                };
                if let Ok(mut slot) = clock.lock()
                    && slot.is_none()
                {
                    *slot = Some(snapshot);
                }
                fill_output(
                    data,
                    channels,
                    output_rate,
                    &timeline,
                    start_seconds,
                    &mut output_frame,
                );
            },
            err,
            None,
        )
        .map_err(|e| format!("音声ストリームを作れません: {e}"))
}

fn fill_output<T>(
    output: &mut [T],
    channels: usize,
    output_rate: f64,
    timeline: &AudioTimeline,
    start_seconds: f64,
    output_frame: &mut u64,
) where
    T: Sample + FromSample<f32>,
{
    let channels = channels.max(1);
    for frame in output.chunks_mut(channels) {
        let output_seconds = *output_frame as f64 / output_rate;
        let source_position = (start_seconds + output_seconds) * AUDIO_SAMPLE_RATE as f64;
        let (left, right) = sample_stereo(timeline, source_position);
        for (channel, sample) in frame.iter_mut().enumerate() {
            let value = match channel {
                0 => left,
                1 => right,
                _ => 0.0,
            };
            *sample = T::from_sample(if channels == 1 {
                (left + right) * 0.5
            } else {
                value
            });
        }
        *output_frame += 1;
    }
}

fn sample_stereo(timeline: &AudioTimeline, position: f64) -> (f32, f32) {
    if position < 0.0 || timeline.channels == 0 {
        return (0.0, 0.0);
    }
    let base = position.floor() as usize;
    let frac = (position - base as f64) as f32;
    let a = sample_frame(timeline, base);
    let b = sample_frame(timeline, base + 1);
    (a.0 + (b.0 - a.0) * frac, a.1 + (b.1 - a.1) * frac)
}

fn sample_frame(timeline: &AudioTimeline, frame: usize) -> (f32, f32) {
    let channels = timeline.channels as usize;
    if frame >= timeline.frame_count() || channels == 0 {
        return (0.0, 0.0);
    }
    let index = frame * channels;
    let left = timeline.samples[index] as f32 / 32768.0;
    let right = if channels > 1 {
        timeline.samples[index + 1] as f32 / 32768.0
    } else {
        left
    };
    (left, right)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stereo_positions_interpolate() {
        let timeline = AudioTimeline {
            samples: vec![0, 0, 32767, 32767],
            sample_rate: AUDIO_SAMPLE_RATE,
            channels: 2,
        };
        let (left, right) = sample_stereo(&timeline, 0.5);
        assert!((left - 0.5).abs() < 0.01);
        assert!((right - 0.5).abs() < 0.01);
    }
}
