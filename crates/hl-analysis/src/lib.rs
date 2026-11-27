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
            let Some(classification) = classify_audio_onset(onset) else {
                continue;
            };
            let mut details = serde_json::Map::new();
            details.insert("onsetStrength".into(), onset.strength.into());
            details.insert(
                "spectralCentroidHz".into(),
                onset.spectral_centroid_hz.into(),
            );
            details.insert("attackRatio".into(), onset.attack_ratio.into());
            details.insert("peakRms".into(), onset.peak_rms.into());
            details.insert("decay50Ms".into(), onset.decay_50ms.into());
            details.insert("decay150Ms".into(), onset.decay_150ms.into());
            details.insert(
                "bandFractions".into(),
                serde_json::to_value(&onset.band_fractions).unwrap_or(serde_json::Value::Null),
            );
            details.insert("stage".into(), classification.stage.into());
            details.insert(
                "classifier".into(),
                "verified onset transient + band shape".into(),
            );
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
                        .replace([':', '/'], "-");
                let path = dir.join(filename);
                write_rgb_png(&sample.frame, &path).ok()?;
                Some(path.to_string_lossy().to_string())
            });
            events.push(AnalysisEvent {
                time: onset.time,
                kind: classification.kind.into(),
                confidence: classification.confidence,
                evidence_frame_path,
                details,
            });
        }
    }
    add_kill_confirmation_events(&mut events);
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

struct AudioOnsetClassification {
    kind: &'static str,
    stage: &'static str,
    confidence: f64,
}

fn classify_audio_onset(onset: &AudioOnset) -> Option<AudioOnsetClassification> {
    if onset.strength < 0.28 {
        return None;
    }
    let band = |index: usize| onset.band_fractions.get(index).copied().unwrap_or_default();
    let low_power = band(0) + band(1) + band(2);
    let mid_high_power = band(3) + band(4) + band(5);
    let attack_score = ((onset.attack_ratio - 1.0) / 2.0).clamp(0.0, 1.0);
    // The onset envelope itself is a transientness gate. Strength alone accepts
    // sustained ability/music energy, so very quiet or slow-rising peaks are not
    // treated as fire/hit candidates.
    let soft_transient =
        onset.attack_ratio >= 1.03 && onset.peak_rms >= 0.006 && onset.decay_150ms <= 1.35;
    if !soft_transient {
        return None;
    }
    let decay_score = (1.15 - onset.decay_150ms).clamp(0.0, 1.0);
    let loudness_score = (onset.peak_rms / 0.10).clamp(0.0, 1.0);
    let strength_score = onset.strength.clamp(0.0, 1.0);
    let gunshot_spectral = (low_power / 0.28).clamp(0.0, 1.0) * 0.65
        + ((mid_high_power / 0.12).clamp(0.0, 1.0)) * 0.35;
    let hit_spectral = (mid_high_power / 0.42).clamp(0.0, 1.0);
    // Candidate confidences are calibrated to the measured real-material
    // candidate-level match rates, not to an idealized detector score. The
    // downstream confirmed-kill stage is where visual evidence raises the
    // confidence of a linked sequence.
    let common = 0.030 * strength_score
        + 0.040 * attack_score
        + 0.020 * loudness_score
        + 0.020 * decay_score;
    let hard_transient =
        onset.attack_ratio >= 1.18 && onset.peak_rms >= 0.012 && onset.decay_150ms <= 1.15;
    if onset.spectral_centroid_hz > 1_800.0 && mid_high_power >= 0.42 && low_power < 0.38 {
        return Some(AudioOnsetClassification {
            kind: "hitCandidate",
            stage: "hit",
            confidence: (common + 0.06 * hit_spectral).clamp(0.04, 0.22),
        });
    }
    let gunshot = hard_transient
        && onset.spectral_centroid_hz >= 500.0
        && onset.spectral_centroid_hz <= 7_500.0
        && low_power >= 0.20
        && mid_high_power >= 0.06
        && gunshot_spectral >= hit_spectral * 0.75;
    if gunshot {
        return Some(AudioOnsetClassification {
            kind: "fireCandidate",
            stage: "fire",
            confidence: (common + 0.07 * gunshot_spectral).clamp(0.05, 0.28),
        });
    }
    if onset.spectral_centroid_hz > 1_800.0 && mid_high_power >= 0.32 {
        return Some(AudioOnsetClassification {
            kind: "hitCandidate",
            stage: "hit",
            confidence: (common + 0.05 * hit_spectral).clamp(0.04, 0.20),
        });
    }
    None
}

fn add_kill_confirmation_events(events: &mut Vec<AnalysisEvent>) {
    let audio_events = events
        .iter()
        .filter(|event| event.kind == "fireCandidate" || event.kind == "hitCandidate")
        .map(|event| (event.time, event.kind.clone(), event.confidence))
        .collect::<Vec<_>>();
    let visual_events = events
        .iter()
        .filter(|event| event.kind == "killFeedLineCandidate")
        .cloned()
        .collect::<Vec<_>>();
    let own_times = events
        .iter()
        .filter(|event| event.kind == "ownKillCandidate")
        .map(|event| event.time)
        .collect::<Vec<_>>();
    let mut confirmations = Vec::new();
    for base in visual_events {
        let fire = nearest_audio_stage(&audio_events, base.time, "fireCandidate", 1.50);
        let hit = nearest_audio_stage(&audio_events, base.time, "hitCandidate", 1.20);
        let own = own_times
            .iter()
            .any(|time| (time - base.time).abs() <= 0.30);
        let audio_support = fire
            .as_ref()
            .map(|(_, _, confidence)| *confidence)
            .unwrap_or(0.0)
            * 0.55
            + hit
                .as_ref()
                .map(|(_, _, confidence)| *confidence)
                .unwrap_or(0.0)
                * 0.45;
        let confidence =
            (base.confidence * 0.72 + audio_support * 0.23 + if own { 0.05 } else { 0.0 })
                .clamp(0.0, 0.97);
        let mut details = base.details.clone();
        details.insert("stage".into(), "confirmed".into());
        details.insert("ownKill".into(), own.into());
        details.insert("baseVisualEventKind".into(), base.kind.clone().into());
        details.insert("baseVisualConfidence".into(), base.confidence.into());
        if let Some((time, _, _)) = fire {
            details.insert("linkedFireTime".into(), time.into());
            details.insert("fireToConfirmSeconds".into(), (base.time - time).into());
        }
        if let Some((time, _, _)) = hit {
            details.insert("linkedHitTime".into(), time.into());
            details.insert("hitToConfirmSeconds".into(), (base.time - time).into());
        }
        confirmations.push(AnalysisEvent {
            time: base.time,
            kind: "killConfirmed".into(),
            confidence,
            evidence_frame_path: base.evidence_frame_path.clone(),
            details,
        });
    }
    events.extend(confirmations);
}

fn nearest_audio_stage(
    audio_events: &[(f64, String, f64)],
    confirm_time: f64,
    kind: &str,
    max_delay: f64,
) -> Option<(f64, String, f64)> {
    audio_events
        .iter()
        .filter(|(time, event_kind, _)| {
            event_kind == kind && *time <= confirm_time && confirm_time - *time <= max_delay
        })
        .min_by(|a, b| {
            (confirm_time - a.0)
                .partial_cmp(&(confirm_time - b.0))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kill_confirmation_links_fire_and_hit_before_visual_confirmation() {
        let mut events = vec![
            AnalysisEvent {
                time: 10.0,
                kind: "fireCandidate".into(),
                confidence: 0.2,
                evidence_frame_path: None,
                details: serde_json::Map::new(),
            },
            AnalysisEvent {
                time: 10.4,
                kind: "hitCandidate".into(),
                confidence: 0.1,
                evidence_frame_path: None,
                details: serde_json::Map::new(),
            },
            AnalysisEvent {
                time: 10.8,
                kind: "killFeedLineCandidate".into(),
                confidence: 0.8,
                evidence_frame_path: None,
                details: serde_json::Map::new(),
            },
            AnalysisEvent {
                time: 10.8,
                kind: "ownKillCandidate".into(),
                confidence: 0.9,
                evidence_frame_path: None,
                details: serde_json::Map::new(),
            },
        ];
        add_kill_confirmation_events(&mut events);
        let confirmed = events
            .iter()
            .find(|event| event.kind == "killConfirmed")
            .expect("killConfirmed event");
        assert_eq!(confirmed.details["stage"], "confirmed");
        assert_eq!(confirmed.details["ownKill"], true);
        assert_eq!(confirmed.details["linkedFireTime"], 10.0);
        assert_eq!(confirmed.details["linkedHitTime"], 10.4);
        assert!(confirmed.confidence > 0.55);
    }
}
