mod audio;
mod eval;
mod killfeed;
mod model;
mod scaler;
mod video;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use cliptrim_media::native::NativeProbe;
use hl_render::audio::decode_audio_file;
use hl_render::input::VideoInput;

pub use audio::analyze_pcm;
pub use eval::{
    KillfeedEvaluation, KillfeedLabelDocument, evaluate_killfeed, summarize_evaluations,
};
pub use killfeed::{KillfeedFrame, detect_killfeed};
pub use model::*;
pub use scaler::RgbFrame;
pub use video::{
    BOTTOM_HUD_ROI, KILL_FEED_ROI, TimedRgbFrame, analyze_video_samples, extract_video_frames,
    write_contact_sheet, write_rgb_png,
};

pub fn analyze_media(path: &Path, options: &AnalyzeOptions) -> Result<AnalysisDocument> {
    let path = path
        .canonicalize()
        .with_context(|| format!("input not found: {}", path.display()))?;
    let file_size = std::fs::metadata(&path)?.len();
    let video_input = VideoInput::open(&path).ok();
    // Media Foundation's URL-based source reader does not accept Windows verbatim
    // `\\?\` paths. VideoInput uses a lower-level open path, but audio decoding does not.
    let path_text = path.to_string_lossy();
    let mf_path = path_text
        .strip_prefix("\\\\?\\")
        .map(PathBuf::from)
        .unwrap_or_else(|| path.clone());
    let pcm = decode_audio_file(&mf_path).ok().map(|mut pcm| {
        if let Some(max_duration) = options.max_duration_seconds {
            let frames = (max_duration * pcm.sample_rate as f64).round() as usize;
            let samples = frames
                .saturating_mul(pcm.channels as usize)
                .min(pcm.samples.len());
            pcm.samples.truncate(samples);
        }
        pcm
    });
    let audio_analysis = pcm.as_ref().map(analyze_pcm);
    let probe = NativeProbe::new()
        .probe_document(&path.to_string_lossy())
        .ok();
    let video_stream = probe
        .as_ref()
        .and_then(|outcome| outcome.document.primary_video().cloned());
    let audio_stream = probe
        .as_ref()
        .and_then(|outcome| outcome.document.audio_streams().first().copied().cloned());

    let mut events = Vec::new();
    let mut video_analysis = None;
    let mut video_frames = Vec::new();
    if let Some(input) = &video_input {
        let duration = options
            .max_duration_seconds
            .unwrap_or(input.duration_seconds)
            .min(input.duration_seconds);
        let sample_fps = options.sample_fps.clamp(0.25, 12.0);
        let count = (duration * sample_fps).floor().max(1.0) as usize;
        let times = (0..count)
            .map(|index| (index as f64 / sample_fps).min(input.duration_seconds - 1e-6))
            .collect::<Vec<_>>();
        let frames = extract_video_frames(&path, &times, options.sample_width)?;
        let (analysis, visual_events) = analyze_video_samples(
            &frames,
            sample_fps,
            options.source_type.as_deref(),
            options.evidence_dir.as_deref(),
        )?;
        video_analysis = Some(analysis);
        events.extend(visual_events);
        video_frames = frames;
    }

    if video_input.is_some()
        && let Some(audio) = &audio_analysis
    {
        for onset in &audio.onsets {
            if onset.strength < 0.28 {
                continue;
            }
            let high_frequency = onset.spectral_centroid_hz > 1800.0;
            let confidence =
                (onset.strength * if high_frequency { 0.72 } else { 0.62 }).clamp(0.20, 0.82);
            let mut details = serde_json::Map::new();
            details.insert("onsetStrength".into(), onset.strength.into());
            details.insert(
                "spectralCentroidHz".into(),
                onset.spectral_centroid_hz.into(),
            );
            details.insert("heuristic".into(), "audio onset + spectral centroid".into());
            let evidence_frame_path = options.evidence_dir.as_deref().and_then(|dir| {
                let sample = video_frames.iter().min_by(|a, b| {
                    (a.time - onset.time)
                        .abs()
                        .partial_cmp(&(b.time - onset.time).abs())
                        .unwrap_or(std::cmp::Ordering::Equal)
                })?;
                std::fs::create_dir_all(dir).ok()?;
                let filename =
                    format!("audio-event-{:.3}-f{}.png", sample.time, sample.frame_index)
                        .replace([':', '\\', '/'], "-");
                let path = dir.join(filename);
                write_rgb_png(&sample.frame, &path).ok()?;
                Some(path.to_string_lossy().to_string())
            });
            events.push(AnalysisEvent {
                time: onset.time,
                kind: if high_frequency {
                    "hitSoundCandidate".into()
                } else {
                    "gunshotCandidate".into()
                },
                confidence,
                evidence_frame_path,
                details,
            });
        }
    }
    events.sort_by(|a, b| {
        a.time
            .partial_cmp(&b.time)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.kind.cmp(&b.kind))
    });

    let video_media = video_input.as_ref().map(|input| {
        let codec = input.codec();
        VideoMediaInfo {
            codec: codec.name().into(),
            profile: codec.profile().into(),
            bit_depth: codec.bit_depth(),
            width: input.width,
            height: input.height,
            fps: input.fps,
            frame_count: input.frame_count,
            bitrate_mbps: input.bitrate_mbps,
            gop_mean_frames: input.gop_mean_frames,
            gop_max_frames: input.gop_max_frames,
            color_space: video_stream
                .as_ref()
                .map(|s| s.color_space.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "unknown".into()),
            color_transfer: video_stream
                .as_ref()
                .map(|s| s.color_transfer.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "unknown".into()),
            color_primaries: video_stream
                .as_ref()
                .map(|s| s.color_primaries.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "unknown".into()),
            color_range: video_stream
                .as_ref()
                .map(|s| s.color_range.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "unknown".into()),
        }
    });
    let audio_media = audio_analysis.as_ref().map(|audio| AudioMediaInfo {
        codec: audio_stream
            .as_ref()
            .map(|s| s.codec_name.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                if path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("wav"))
                {
                    "pcm_s16le".into()
                } else {
                    "unknown".into()
                }
            }),
        sample_rate: audio.sample_rate,
        channels: audio.channels,
        duration_seconds: audio.duration_seconds,
    });
    let duration = video_input
        .as_ref()
        .map(|input| input.duration_seconds)
        .or_else(|| audio_analysis.as_ref().map(|audio| audio.duration_seconds))
        .unwrap_or(0.0);
    Ok(AnalysisDocument {
        schema_version: 1,
        media: MediaInfo {
            path: path.to_string_lossy().to_string(),
            file_size,
            duration_seconds: duration,
            container: if video_input.is_some() {
                "mp4".into()
            } else {
                path.extension()
                    .map(|ext| ext.to_string_lossy().to_lowercase())
                    .unwrap_or_else(|| "unknown".into())
            },
            video: video_media,
            audio: audio_media,
        },
        audio: audio_analysis,
        video: video_analysis,
        events,
    })
}
