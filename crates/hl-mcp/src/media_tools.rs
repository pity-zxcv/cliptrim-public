//! Copyright-safe generated audio and rendered-media inspection tools.

use std::path::Path;

use hl_analysis::extract_video_frames;
use hl_render::audio::decode_audio_file;
use hl_render::input::VideoInput;
use rmcp::handler::server::wrapper::Json;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::tool_support::{ToolError, invalid_input};

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SynthesizeBgmInput {
    /// Workspace-relative or absolute output WAV path.
    pub output_path: String,
    /// Beats per minute, 40..=240.
    pub bpm: f64,
    /// Duration in seconds, 0.5..=600.
    pub duration_seconds: f64,
    /// Musical intensity 0..=1. Generated procedurally; no sampled or copyrighted material is used.
    pub intensity: Option<f64>,
    /// Replace an existing generated WAV at the exact output path.
    pub overwrite: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct InspectRenderedMediaInput {
    pub path: String,
    /// Number of video frames sampled for black/frozen-frame checks (1..=32).
    pub sample_count: Option<usize>,
}

fn dbfs(amplitude: f64) -> f64 {
    if amplitude <= 0.0 {
        -120.0
    } else {
        20.0 * amplitude.log10()
    }
}

fn push_u16(bytes: &mut Vec<u8>, value: u16) {
    bytes.extend_from_slice(&value.to_le_bytes());
}

fn push_u32(bytes: &mut Vec<u8>, value: u32) {
    bytes.extend_from_slice(&value.to_le_bytes());
}

pub(crate) fn synthesize_bgm_file(
    path: &Path,
    bpm: f64,
    duration: f64,
    intensity: f64,
) -> Result<Value, String> {
    if !(40.0..=240.0).contains(&bpm) || !bpm.is_finite() {
        return Err("bpm must be in the range 40..=240".into());
    }
    if !(0.5..=600.0).contains(&duration) || !duration.is_finite() {
        return Err("durationSeconds must be in the range 0.5..=600".into());
    }
    if !(0.0..=1.0).contains(&intensity) || !intensity.is_finite() {
        return Err("intensity must be in the range 0..=1".into());
    }
    let sample_rate = 48_000usize;
    let frames = (duration * sample_rate as f64).round() as usize;
    let beat_seconds = 60.0 / bpm;
    let mut samples = Vec::with_capacity(frames * 2);
    let mut peak = 0.0f64;
    for frame in 0..frames {
        let t = frame as f64 / sample_rate as f64;
        let beat = t / beat_seconds;
        let beat_phase = beat.fract();
        let bar_beat = (beat.floor() as u32) % 4;
        // Simple original electronic groove: sine kick, filtered-noise-like
        // alternating-hat ticks, and a sparse pentatonic bass/pluck voice.
        let kick_env = if bar_beat.is_multiple_of(2) {
            (-beat_phase * 9.0).exp()
        } else {
            0.0
        };
        let kick = (2.0 * std::f64::consts::PI * (48.0 + 34.0 * (-beat_phase * 14.0).exp()) * t)
            .sin()
            * kick_env
            * 0.62;
        let hat_env = if beat_phase < 0.08 {
            1.0 - beat_phase / 0.08
        } else {
            0.0
        };
        let hat_phase = (t * 6317.0).sin() * 0.31 + (t * 8413.0).sin() * 0.19;
        let hat = hat_phase * hat_env * (0.08 + intensity * 0.16);
        let step = ((beat / 2.0).floor() as u32) % 8;
        let scale = [55.0, 65.41, 73.42, 82.41, 98.0, 110.0, 82.41, 73.42];
        let freq = scale[step as usize] * (1.0 + intensity * 0.15);
        let note_phase = (beat / 2.0).fract();
        let note_env = (-note_phase * (2.6 - intensity)).exp();
        let bass = (2.0 * std::f64::consts::PI * freq * t).sin() * note_env * 0.20;
        let air =
            (2.0 * std::f64::consts::PI * freq * 4.0 * t).sin() * note_env * 0.035 * intensity;
        let fade_in = (t / 0.15).min(1.0);
        let fade_out = ((duration - t) / 0.35).clamp(0.0, 1.0);
        let mono =
            ((kick + hat + bass + air) * (0.25 + intensity * 0.65) * fade_in * fade_out).tanh();
        peak = peak.max(mono.abs());
        let value = (mono * 30_000.0).clamp(-32768.0, 32767.0) as i16;
        samples.extend_from_slice(&value.to_le_bytes());
        samples.extend_from_slice(&value.to_le_bytes());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let data_size = samples.len() as u32;
    let mut bytes = Vec::with_capacity(44 + samples.len());
    bytes.extend_from_slice(b"RIFF");
    push_u32(&mut bytes, 36 + data_size);
    bytes.extend_from_slice(b"WAVEfmt ");
    push_u32(&mut bytes, 16);
    push_u16(&mut bytes, 1);
    push_u16(&mut bytes, 2);
    push_u32(&mut bytes, sample_rate as u32);
    push_u32(&mut bytes, sample_rate as u32 * 4);
    push_u16(&mut bytes, 4);
    push_u16(&mut bytes, 16);
    bytes.extend_from_slice(b"data");
    push_u32(&mut bytes, data_size);
    bytes.extend_from_slice(&samples);
    cliptrim_storage::atomic_json::write_bytes(path, &bytes).map_err(|error| error.to_string())?;
    Ok(json!({
        "outputPath": path.to_string_lossy(),
        "format": {"container": "wav", "codec": "pcm_s16le", "sampleRate": sample_rate, "channels": 2},
        "bpm": bpm,
        "durationSeconds": duration,
        "intensity": intensity,
        "peakLinear": peak,
        "peakDbfs": dbfs(peak),
        "copyright": "procedurally generated in-process; no sampled or third-party musical material",
    }))
}

fn volume_json(path: &Path) -> Value {
    match decode_audio_file(path) {
        Ok(pcm) => {
            let mut sum = 0.0f64;
            let mut max = 0.0f64;
            for sample in &pcm.samples {
                let amplitude = (*sample as f64 / 32768.0).abs();
                sum += amplitude;
                max = max.max(amplitude);
            }
            let mean = if pcm.samples.is_empty() {
                0.0
            } else {
                sum / pcm.samples.len() as f64
            };
            let loudness = hl_render::audio_mastering::measure_pcm16_loudness(
                &pcm.samples,
                pcm.sample_rate,
                pcm.channels,
            );
            json!({
                "durationSeconds": pcm.duration_seconds(),
                "sampleRate": pcm.sample_rate,
                "channels": pcm.channels,
                "meanLinear": mean,
                "maxLinear": max,
                "meanDbfs": dbfs(mean),
                "maxDbfs": dbfs(max),
                "integratedLoudnessLufs": loudness.integrated_loudness_lufs,
                "loudnessRangeLu": loudness.loudness_range_lu,
                "samplePeakDbfs": loudness.sample_peak_dbfs,
                "truePeakDbtp": loudness.true_peak_dbtp,
                "clippingSampleCount": loudness.clipping_sample_count,
                "loudnessGuide": {"targetLufs": -14.0, "truePeakLimitDbtp": -1.0},
                "silent": max < 0.0005,
            })
        }
        Err(error) => json!({"error": format!("{error:#}")}),
    }
}

fn frame_stats_json(path: &Path, duration: f64, sample_count: usize) -> Value {
    let count = sample_count.clamp(1, 32);
    let times = (0..count)
        .map(|index| ((index as f64 + 0.5) / count as f64) * duration.max(0.001))
        .collect::<Vec<_>>();
    match extract_video_frames(path, &times, 64) {
        Ok(frames) => {
            let mut samples_json = Vec::new();
            let mut previous = None::<Vec<u8>>;
            let mut black_count = 0usize;
            let mut frozen_pairs = 0usize;
            for frame in &frames {
                let pixels = frame.frame.rgb.len() / 3;
                let luma_sum: u64 = frame
                    .frame
                    .rgb
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .map(|rgb| (rgb[0] as u64 * 3 + rgb[1] as u64 * 6 + rgb[2] as u64) / 10)
                    .sum();
                let mean_luma = if pixels == 0 {
                    0.0
                } else {
                    luma_sum as f64 / pixels as f64
                };
                if mean_luma < 8.0 {
                    black_count += 1;
                }
                let diff = previous.as_ref().map(|old| {
                    let pairs = old.len().min(frame.frame.rgb.len());
                    if pairs == 0 {
                        255.0
                    } else {
                        old.iter()
                            .zip(frame.frame.rgb.iter())
                            .take(pairs)
                            .map(|(a, b)| (*a as i32 - *b as i32).unsigned_abs())
                            .sum::<u32>() as f64
                            / pairs as f64
                    }
                });
                if diff.is_some_and(|value| value < 0.35) {
                    frozen_pairs += 1;
                }
                samples_json.push(json!({"time": frame.time, "meanLuma": mean_luma, "meanAbsDiffFromPrevious": diff}));
                previous = Some(frame.frame.rgb.clone());
            }
            json!({
                "sampleCount": frames.len(),
                "samples": samples_json,
                "blackFrameCount": black_count,
                "hasBlackFrames": black_count > 0,
                "frozenFramePairs": frozen_pairs,
                "appearsFrozen": frames.len() > 1 && frozen_pairs + 1 == frames.len(),
            })
        }
        Err(error) => json!({"error": format!("{error:#}")}),
    }
}

pub(crate) fn inspect_media_file(path: &Path, sample_count: usize) -> Value {
    let volume = volume_json(path);
    match VideoInput::open(path) {
        Ok(video) => {
            let frames = frame_stats_json(path, video.duration_seconds, sample_count);
            let decoded_channels = volume.get("channels").and_then(Value::as_u64);
            let decoded_rate = volume.get("sampleRate").and_then(Value::as_u64);
            json!({
                "path": path.to_string_lossy(),
                "durationSeconds": video.duration_seconds,
                "streams": [
                    {"type": "video", "width": video.width, "height": video.height, "fps": video.fps, "frameCount": video.frame_count, "bitrateMbps": video.bitrate_mbps},
                    {"type": "audio", "present": video.audio_track_count > 0, "trackCount": video.audio_track_count, "codecName": video.audio_codec_name(), "channels": video.audio_channels().map(|v| v as u64).or(decoded_channels), "sampleRate": video.audio_sample_rate().map(|v| v as u64).or(decoded_rate)},
                ],
                "video": {"width": video.width, "height": video.height, "fps": video.fps, "frameCount": video.frame_count, "bitrateMbps": video.bitrate_mbps, "gopMeanFrames": video.gop_mean_frames, "gopMaxFrames": video.gop_max_frames},
                "audio": volume,
                "frames": frames,
            })
        }
        Err(video_error) => {
            let decoded = volume.get("error").is_none();
            json!({
                "path": path.to_string_lossy(),
                "streams": [{"type": "audio", "present": decoded, "codecName": decoded.then_some("pcm_s16le"), "channels": volume.get("channels").cloned().unwrap_or(Value::Null), "sampleRate": volume.get("sampleRate").cloned().unwrap_or(Value::Null)}],
                "video": {"error": format!("{video_error:#}")},
                "audio": volume,
                "frames": {"sampleCount": 0, "hasBlackFrames": false, "appearsFrozen": false},
            })
        }
    }
}

fn is_wav_file(path: &Path) -> bool {
    use std::io::Read;
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut header = [0u8; 12];
    file.read_exact(&mut header).is_ok() && &header[0..4] == b"RIFF" && &header[8..12] == b"WAVE"
}

pub(crate) fn synthesize_bgm_response(
    path: &Path,
    input: &SynthesizeBgmInput,
) -> std::result::Result<Json<Value>, ToolError> {
    if path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_none_or(|ext| !ext.eq_ignore_ascii_case("wav"))
    {
        return Err(invalid_input(
            "outputPath",
            "synthesize_bgm outputPath must end in .wav",
            "Choose a .wav artifact path; synthesize_bgm writes WAV files only",
            Some(json!({"code": "invalid_output_extension"})),
        ));
    }
    if path.exists() {
        if !input.overwrite.unwrap_or(false) {
            return Err(invalid_input(
                "outputPath",
                format!("output '{}' already exists", path.display()),
                "Choose a new outputPath or pass overwrite=true for this generated artifact",
                Some(json!({"code": "output_exists", "retryable": false})),
            ));
        }
        if !is_wav_file(path) {
            return Err(invalid_input(
                "outputPath",
                format!("refusing to overwrite non-WAV file '{}'", path.display()),
                "Choose a new .wav outputPath; overwrite=true only replaces existing WAV files",
                Some(json!({"code": "output_would_overwrite_non_wav", "retryable": false})),
            ));
        }
    }
    let value = synthesize_bgm_file(
        path,
        input.bpm,
        input.duration_seconds,
        input.intensity.unwrap_or(0.65),
    )
    .map_err(|message| {
        invalid_input(
            "outputPath",
            message,
            "Adjust bpm, durationSeconds, intensity, or the output path",
            Some(json!({"code": "invalid_bgm_input"})),
        )
    })?;
    Ok(Json(value))
}

pub(crate) fn inspect_rendered_media_response(
    path: &Path,
    input: &InspectRenderedMediaInput,
) -> std::result::Result<Json<Value>, ToolError> {
    if !path.exists() {
        return Err(invalid_input(
            "path",
            format!("media does not exist: {}", path.display()),
            "Pass an exact outputPath returned by render_export or render_proxy_segment",
            Some(json!({"code": "media_not_found"})),
        ));
    }
    Ok(Json(inspect_media_file(
        path,
        input.sample_count.unwrap_or(8),
    )))
}
