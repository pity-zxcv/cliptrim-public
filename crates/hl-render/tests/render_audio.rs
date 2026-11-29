mod ci_skip;

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use cliptrim_media::export::sample_table::{self, Mp4SampleTrack};
use hl_editlist::{
    AudioPolicy, AudioTrack, Clip, Codec, ColorSpace, DuckingRegion, EditList, EncoderKind,
    FrameSynthesis, OutputSettings, Project, RationalRate, RationalTime, Source, SourceType,
    TimeMap, TimeRange, Track, TrackKind,
};
use hl_render::audio::{
    AUDIO_CHANNELS, AUDIO_SAMPLE_RATE, decode_audio_file, decode_audio_file_range, write_wav_pcm16,
};
use hl_render::input::VideoInput;
use hl_render::render::{RenderOptions, render_editlist};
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

fn editlist(source_path: &Path, clips: Vec<Clip>, audio_policy: AudioPolicy) -> EditList {
    EditList {
        schema_version: 1,
        project: Project {
            output: OutputSettings {
                width: 1920,
                height: 1080,
                fps: RationalRate::FPS_60,
                codec: Codec::H264,
                bitrate: 12_000_000,
                encoder: EncoderKind::Hardware,
                ..Default::default()
            },
            audio_policy,
            lut: None,
        },
        sources: vec![Source {
            id: "src".into(),
            path: source_path.to_string_lossy().to_string(),
            fps: 60.0,
            width: 320,
            height: 192,
            duration: RationalTime::new(2, 1),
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
        transitions: Vec::new(),
        sfx_events: Vec::new(),
        delivery: None,
        smart_render: None,
    }
}

fn clip(duration_seconds: i64, speed: f64) -> Clip {
    Clip {
        id: "clip".into(),
        source_id: "src".into(),
        source_range: TimeRange {
            start: RationalTime::ZERO,
            duration: RationalTime::new(duration_seconds, 1),
        },
        time_map: TimeMap::constant(speed),
        frame_synthesis: FrameSynthesis::Nearest,
        effects: Vec::new(),
        interpolate: None,
        lut: None,
        analysis_ref: None,
    }
}

fn write_and_render(edit: &EditList, dir: &Path, name: &str) -> PathBuf {
    let edit_path = dir.join(format!("{name}.json"));
    std::fs::write(&edit_path, serde_json::to_string_pretty(edit).unwrap()).unwrap();
    let output = dir.join(format!("{name}.mp4"));
    render_editlist(
        &edit_path,
        &output,
        &RenderOptions {
            parallel_encode: false,
            ..RenderOptions::default()
        },
    )
    .unwrap();
    output
}

fn write_test_tone(path: &Path) {
    let frames = AUDIO_SAMPLE_RATE as usize;
    let mut pcm = vec![0i16; frames * AUDIO_CHANNELS as usize];
    for frame in 0..frames {
        let t = frame as f64 / AUDIO_SAMPLE_RATE as f64;
        let value = (2.0 * std::f64::consts::PI * 220.0 * t).sin() * 0.25 * 32767.0;
        let base = frame * AUDIO_CHANNELS as usize;
        pcm[base] = value as i16;
        pcm[base + 1] = value as i16;
    }
    write_wav_pcm16(path, &pcm, AUDIO_SAMPLE_RATE, AUDIO_CHANNELS as u16).unwrap();
}

fn span_seconds(track: &Mp4SampleTrack) -> (f64, f64) {
    let mut start = i64::MAX;
    let mut end = i64::MIN;
    for index in 0..track.sample_count() {
        let sample = track.sample_at(index);
        start = start.min(sample.pts);
        end = end.max(sample.pts + i64::from(sample.duration));
    }
    (
        start as f64 / track.time_scale as f64,
        end as f64 / track.time_scale as f64,
    )
}

fn rms(samples: &[i16], start: f64, end: f64) -> f64 {
    let start = (start * AUDIO_SAMPLE_RATE as f64) as usize * AUDIO_CHANNELS as usize;
    let end =
        ((end * AUDIO_SAMPLE_RATE as f64) as usize * AUDIO_CHANNELS as usize).min(samples.len());
    if end <= start {
        return 0.0;
    }
    let sum = samples[start..end]
        .iter()
        .map(|v| {
            let x = *v as f64 / 32768.0;
            x * x
        })
        .sum::<f64>();
    (sum / (end - start) as f64).sqrt()
}

fn best_audio_lag_frames(reference: &[i16], actual: &[i16], max_lag: isize) -> isize {
    let channels = AUDIO_CHANNELS as usize;
    let start = (0.1 * AUDIO_SAMPLE_RATE as f64) as usize;
    let end = (0.8 * AUDIO_SAMPLE_RATE as f64) as usize;
    let frame_at = |samples: &[i16], frame: isize| -> Option<i16> {
        if frame < 0 {
            return None;
        }
        samples.get(frame as usize * channels).copied()
    };
    let mut best_lag = 0isize;
    let mut best_correlation = i64::MIN;
    for lag in -max_lag..=max_lag {
        let mut correlation = 0i64;
        for frame in start..end {
            let Some(actual_value) = frame_at(actual, frame as isize) else {
                continue;
            };
            let Some(reference_value) = frame_at(reference, frame as isize + lag) else {
                continue;
            };
            correlation += i64::from(actual_value) * i64::from(reference_value);
        }
        if correlation > best_correlation {
            best_correlation = correlation;
            best_lag = lag;
        }
    }
    best_lag
}

#[test]
fn ranged_decode_matches_full_decode_at_nonzero_offset() {
    if ci_skip::should_skip_gpu() {
        return;
    }
    let _guard = gpu_test_lock().lock().unwrap();
    let dir = test_dir("audio-range-decode");
    let input = dir.join("input-av.mp4");
    write_synthetic_av_video(&input, 320, 192, 60, 120).unwrap();
    let full = decode_audio_file(&input).unwrap();
    let start_seconds = 0.5;
    let end_seconds = 1.5;
    let ranged = decode_audio_file_range(&input, start_seconds, end_seconds).unwrap();
    assert_eq!(ranged.frame_count(), AUDIO_SAMPLE_RATE as usize);

    let start_frame = (start_seconds * AUDIO_SAMPLE_RATE as f64).round() as usize;
    let mut expected = vec![0i16; ranged.samples.len()];
    for frame in 0..ranged.frame_count() {
        for channel in 0..AUDIO_CHANNELS as usize {
            expected[frame * 2 + channel] = full.samples[(start_frame + frame) * 2 + channel];
        }
    }
    let lag = best_audio_lag_frames(&expected, &ranged.samples, 32);
    assert!(lag.abs() <= 2, "ranged decode lag {lag}");
    let mut max_diff = 0i32;
    let mut total_diff = 0u64;
    let mut comparisons = 0u64;
    // Skip the first and last access unit: decoder warmup and EOF truncation
    // are allowed to differ slightly there.
    for frame in 1024..ranged.frame_count() - 1024 {
        let expected_index = frame as isize + lag;
        if expected_index < 0 || expected_index as usize >= ranged.frame_count() {
            continue;
        }
        let actual = ranged.samples[frame * 2] as i32;
        let reference = expected[expected_index as usize * 2] as i32;
        let diff = (actual - reference).abs();
        max_diff = max_diff.max(diff);
        total_diff += diff as u64;
        comparisons += 1;
    }
    let mean_diff = total_diff as f64 / comparisons.max(1) as f64;
    assert!(
        max_diff < 128 && mean_diff < 8.0,
        "ranged decode differs from full decode: max {max_diff}, mean {mean_diff:.3}, lag {lag}"
    );
}

#[test]
fn audio_keep_writes_aac_and_av_span_error_is_below_one_frame() {
    if ci_skip::should_skip_gpu() {
        return;
    }
    let _guard = gpu_test_lock().lock().unwrap();
    let dir = test_dir("audio-keep");
    let input = dir.join("input-av.mp4");
    write_synthetic_av_video(&input, 320, 192, 60, 120).unwrap();
    let decoded_input = decode_audio_file(&input).unwrap();
    assert!(decoded_input.frame_count() > AUDIO_SAMPLE_RATE as usize);
    assert!(rms(&decoded_input.samples, 0.1, 0.8) > 0.05);

    let edit = editlist(&input, vec![clip(1, 1.0)], AudioPolicy::Keep);
    let output = write_and_render(&edit, &dir, "keep");
    let probe = VideoInput::open(&output).unwrap();
    assert_eq!(probe.audio_track_count, 1);
    let decoded_output = decode_audio_file(&output).unwrap();
    assert!(
        rms(&decoded_output.samples, 0.1, 0.8) > 0.04,
        "kept game audio should be audible"
    );

    let table = sample_table::try_read(&output.to_string_lossy()).unwrap();
    let video = table.video_tracks()[0].clone();
    let audio = table.audio_tracks()[0].clone();
    let video_span = span_seconds(&video);
    let audio_span = span_seconds(&audio);
    let start_error = (video_span.0 - audio_span.0).abs();
    let end_error = (video_span.1 - audio_span.1).abs();
    assert!(
        start_error < 1.0 / 60.0,
        "A/V start error {start_error:.6}s"
    );
    assert!(
        end_error < 1.0 / 60.0,
        "A/V end error {end_error:.6}s (video {video_span:?}, audio {audio_span:?})"
    );

    // Container span alignment alone would not catch a waveform shifted inside
    // the stream. Correlate the decoded 440 Hz tone against the input; the best
    // lag must be below one 60 fps output frame (800 samples at 48 kHz).
    let lag = best_audio_lag_frames(
        &decoded_input.samples,
        &decoded_output.samples,
        AUDIO_SAMPLE_RATE as isize / 60,
    );
    assert!(
        lag.abs() < AUDIO_SAMPLE_RATE as isize / 60,
        "A/V waveform lag {lag} audio frames is not below one video frame"
    );
}

#[test]
fn non_unit_speed_game_audio_is_silent() {
    if ci_skip::should_skip_gpu() {
        return;
    }
    let _guard = gpu_test_lock().lock().unwrap();
    let dir = test_dir("audio-silence");
    let input = dir.join("input-av.mp4");
    write_synthetic_av_video(&input, 320, 192, 60, 120).unwrap();
    let edit = editlist(&input, vec![clip(1, 0.5)], AudioPolicy::Keep);
    let output = write_and_render(&edit, &dir, "slow");
    let decoded_output = decode_audio_file(&output).unwrap();
    let level = rms(&decoded_output.samples, 0.2, 1.6);
    assert!(
        level < 0.003,
        "speed-altered game audio should be effectively silent, got RMS {level}"
    );
}

#[test]
fn music_track_is_mixed_and_ducked() {
    if ci_skip::should_skip_gpu() {
        return;
    }
    let _guard = gpu_test_lock().lock().unwrap();
    let dir = test_dir("audio-music");
    let input = dir.join("input-av.mp4");
    write_synthetic_av_video(&input, 320, 192, 60, 120).unwrap();

    let wav = dir.join("bed.wav");
    write_test_tone(&wav);

    let mut edit = editlist(&input, vec![clip(1, 1.0)], AudioPolicy::Mute);
    edit.audio_tracks.push(AudioTrack {
        id: "bgm".into(),
        path: wav.file_name().unwrap().to_string_lossy().to_string(),
        start: RationalTime::ZERO,
        source_start: RationalTime::ZERO,
        duration: None,
        volume: 1.0,
        fade_in: RationalTime::ZERO,
        fade_out: RationalTime::ZERO,
        ducking: vec![DuckingRegion {
            start: RationalTime::new(1, 4),
            duration: RationalTime::new(1, 2),
            gain: 0.1,
        }],
    });
    // Write the EditList next to the WAV rather than next to the input video.
    let music_dir = dir.join("music");
    std::fs::create_dir_all(&music_dir).unwrap();
    std::fs::copy(&wav, music_dir.join("bed.wav")).unwrap();
    let output = write_and_render(&edit, &music_dir, "music");
    let decoded = decode_audio_file(&output).unwrap();
    let normal = rms(&decoded.samples, 0.05, 0.22);
    let ducked = rms(&decoded.samples, 0.30, 0.70);
    assert!(normal > 0.05, "music should be audible, RMS {normal}");
    assert!(
        ducked < normal * 0.45,
        "ducked RMS {ducked} should be much lower than normal RMS {normal}"
    );
}

#[test]
fn music_track_duration_trims_the_effective_end() {
    if ci_skip::should_skip_gpu() {
        return;
    }
    let _guard = gpu_test_lock().lock().unwrap();
    let dir = test_dir("audio-duration");
    let input = dir.join("input-av.mp4");
    write_synthetic_av_video(&input, 320, 192, 60, 120).unwrap();

    let wav = dir.join("bed.wav");
    write_test_tone(&wav);
    let mut edit = editlist(&input, vec![clip(1, 1.0)], AudioPolicy::Mute);
    edit.audio_tracks.push(AudioTrack {
        id: "bgm".into(),
        path: wav.file_name().unwrap().to_string_lossy().to_string(),
        start: RationalTime::ZERO,
        source_start: RationalTime::ZERO,
        duration: Some(RationalTime::new(2, 5)),
        volume: 1.0,
        fade_in: RationalTime::ZERO,
        fade_out: RationalTime::ZERO,
        ducking: Vec::new(),
    });
    let music_dir = dir.join("music");
    std::fs::create_dir_all(&music_dir).unwrap();
    std::fs::copy(&wav, music_dir.join("bed.wav")).unwrap();
    let output = write_and_render(&edit, &music_dir, "trimmed");
    let decoded = decode_audio_file(&output).unwrap();
    let inside = rms(&decoded.samples, 0.08, 0.35);
    let after = rms(&decoded.samples, 0.50, 0.90);
    assert!(
        inside > 0.05,
        "trimmed music should be audible, RMS {inside}"
    );
    assert!(
        after < 0.005,
        "music should stop at its 0.4s duration, got RMS {after}"
    );
}
