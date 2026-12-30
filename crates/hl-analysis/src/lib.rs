mod audio;
mod beatmap;
mod cache;
mod eval;
mod killfeed;
mod killfeed_legacy;
mod labels;
mod model;
mod review;
mod scaler;
mod templates;
mod video;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use cliptrim_media::CancelToken;
use hl_render::audio::decode_audio_file;
use hl_render::input::VideoInput;

pub use audio::{analyze_pcm, analyze_pcm_with_cancel};
pub use beatmap::{audio_track_marker_beats, audio_track_output_beats};
pub use cache::{
    CachedAnalysis, analyze_cached, analyze_cached_with_cancel,
    analyze_cached_with_cancel_and_progress, cache_file_path, cache_key, cache_path_text,
    default_cache_dir, is_kill_event, normalized_path, read_analysis_cache_file,
};
pub use eval::{
    AudioEvaluationWindow, AudioEventEvaluation, AudioLabel, AudioLabelDocument,
    KillfeedEvaluation, KillfeedEvaluationSet, KillfeedEvaluationSetDocument,
    KillfeedLabelDocument, evaluate_audio_events, evaluate_killfeed, summarize_audio_evaluations,
    summarize_evaluations,
};
pub use killfeed::{KillfeedFrame, detect_killfeed};
pub use labels::*;
pub use model::*;
pub use review::*;
pub use scaler::RgbFrame;
pub use templates::register_audio_template;
pub use video::{
    BOTTOM_HUD_ROI, KILL_FEED_ROI, TimedRgbFrame, analyze_video_samples, extract_analysis_frames,
    extract_analysis_frames_with_cancel, extract_analysis_frames_with_cancel_and_progress,
    extract_video_frames, extract_video_frames_with_cancel,
    extract_video_frames_with_cancel_and_progress, write_contact_sheet, write_rgb_png,
};

pub const ANALYSIS_CANCELLED: &str = "analysis cancelled";

pub(crate) fn check_cancel(cancel: &CancelToken) -> Result<()> {
    if cancel.is_cancelled() {
        anyhow::bail!(ANALYSIS_CANCELLED);
    }
    Ok(())
}

struct AnalysisThreadPriority {
    thread: windows_sys::Win32::Foundation::HANDLE,
    previous: i32,
}

impl AnalysisThreadPriority {
    fn enter() -> Option<Self> {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, GetThreadPriority, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
        };
        unsafe {
            let thread = GetCurrentThread();
            let previous = GetThreadPriority(thread);
            (SetThreadPriority(thread, THREAD_PRIORITY_BELOW_NORMAL) != 0)
                .then_some(Self { thread, previous })
        }
    }
}

impl Drop for AnalysisThreadPriority {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::System::Threading::SetThreadPriority(self.thread, self.previous);
        }
    }
}

pub fn analyze_media(path: &Path, options: &AnalyzeOptions) -> Result<AnalysisDocument> {
    analyze_media_with_cancel(path, options, CancelToken::none())
}

pub fn analyze_media_with_cancel(
    path: &Path,
    options: &AnalyzeOptions,
    cancel: &CancelToken,
) -> Result<AnalysisDocument> {
    analyze_media_with_cancel_and_progress(path, options, cancel, None)
}

pub fn analyze_media_with_cancel_and_progress(
    path: &Path,
    options: &AnalyzeOptions,
    cancel: &CancelToken,
    progress: Option<&dyn Fn(f64)>,
) -> Result<AnalysisDocument> {
    // Analysis is background work. Keep both halves below normal priority so
    // interactive editing, preview, and export threads win the CPU when the
    // user is actively working; the original priority is restored on return.
    let _foreground_yield = AnalysisThreadPriority::enter();
    if let Some(progress) = progress {
        progress(0.02);
    }
    check_cancel(cancel)?;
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
    if let Some(progress) = progress {
        progress(0.08);
    }
    // Audio decoding/analysis is CPU+MF work while visual frame extraction is
    // mostly VCN/GPU work. Run them side by side inside one scoped thread, but
    // keep the caller's progress callback on the original thread because it is
    // not required to be Sync. Both sides share the already opened VideoInput.
    let (pcm, audio_analysis, mut events, video_analysis, video_frames) =
        std::thread::scope(|scope| -> Result<_> {
            let audio_worker = scope.spawn(|| -> Result<_> {
                let _foreground_yield = AnalysisThreadPriority::enter();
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
                check_cancel(cancel)?;
                let audio_analysis = match pcm.as_ref() {
                    Some(pcm_audio) => Some(analyze_pcm_with_cancel(pcm_audio, cancel)?),
                    None => None,
                };
                Ok((pcm, audio_analysis))
            });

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
                check_cancel(cancel)?;
                let frames = if let Some(progress) = progress {
                    crate::video::extract_analysis_frames_with_cancel_progress_roi_and_input(
                        input,
                        &times,
                        options.sample_width,
                        cancel,
                        Some(&|fraction| progress(0.08 + fraction.clamp(0.0, 1.0) * 0.74)),
                        options.killfeed_mode.uses_roi(),
                    )?
                } else {
                    crate::video::extract_analysis_frames_with_cancel_progress_roi_and_input(
                        input,
                        &times,
                        options.sample_width,
                        cancel,
                        None,
                        options.killfeed_mode.uses_roi(),
                    )?
                };
                if let Some(progress) = progress {
                    progress(0.82);
                }
                check_cancel(cancel)?;
                let (analysis, visual_events) = analyze_video_samples(
                    &frames,
                    sample_fps,
                    options.source_type.as_deref(),
                    options.evidence_dir.as_deref(),
                    options.killfeed_mode,
                )?;
                check_cancel(cancel)?;
                video_analysis = Some(analysis);
                events.extend(visual_events);
                video_frames = frames;
                if let Some(progress) = progress {
                    progress(0.9);
                }
            }

            let (pcm, audio_analysis) = audio_worker
                .join()
                .map_err(|_| anyhow::anyhow!("audio analysis worker panicked"))??;
            Ok((pcm, audio_analysis, events, video_analysis, video_frames))
        })?;

    if let (Some(audio), Some(pcm_audio)) = (&audio_analysis, pcm.as_ref()) {
        check_cancel(cancel)?;
        let guided_visual_times = events
            .iter()
            .filter(|event| event.kind == "ownKillCandidate")
            .map(|event| event.time)
            .collect::<Vec<_>>();
        let guided_kill_sounds = audio::detect_guided_kill_sounds(pcm_audio, &guided_visual_times);
        if templates::own_templates().kill.is_empty() {
            events.extend(tonal_kill_candidates(&audio.onsets, &guided_visual_times));
        }
        // The onset-grid detector and the continuous visual-guided scan describe
        // the same acoustic event. Keep the latter when both are present because
        // it is not quantized to the broadband onset time.
        events.retain(|event| {
            event.kind != "killConfirmSoundCandidate"
                || !guided_kill_sounds
                    .iter()
                    .any(|guided| (guided.time - event.time).abs() <= 0.08)
        });
        for guided in &guided_kill_sounds {
            let mut details = serde_json::Map::new();
            details.insert("stage".into(), "killConfirm".into());
            details.insert(
                "classifier".into(),
                "visual-guided continuous multi-template mean scan".into(),
            );
            details.insert("linkedVisualOwnKillTime".into(), guided.visual_time.into());
            details.insert(
                "visualToSoundSeconds".into(),
                (guided.time - guided.visual_time).into(),
            );
            details.insert(
                "killTemplateMeanCorrelation".into(),
                guided.correlation.into(),
            );
            details.insert("killTemplateCorrelation".into(), guided.correlation.into());
            details.insert("killTemplateIndex".into(), guided.template_index.into());
            details.insert(
                "templateDictionarySize".into(),
                templates::own_templates().kill.len().into(),
            );
            let confidence = (0.50 + guided.correlation.clamp(0.0, 1.0) * 0.42).min(0.94);
            events.push(AnalysisEvent {
                time: guided.time,
                kind: "killConfirmSoundCandidate".into(),
                confidence,
                evidence_frame_path: None,
                details,
            });
        }
        for onset in &audio.onsets {
            for classification in classify_audio_onset(onset) {
                if classification.kind == "killConfirmSoundCandidate"
                    && guided_kill_sounds
                        .iter()
                        .any(|guided| (guided.time - onset.time).abs() <= 0.08)
                {
                    continue;
                }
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
                details.insert(
                    "bandFluxFractions".into(),
                    serde_json::to_value(&onset.band_flux_fractions)
                        .unwrap_or(serde_json::Value::Null),
                );
                details.insert("spectralFlatness".into(), onset.spectral_flatness.into());
                details.insert("spectralPeakHz".into(), onset.spectral_peak_hz.into());
                details.insert(
                    "spectralPeakFraction".into(),
                    onset.spectral_peak_fraction.into(),
                );
                details.insert("durationMs".into(), onset.duration_ms.into());
                details.insert("attackTimeMs".into(), onset.attack_time_ms.into());
                details.insert("tonePairScore".into(), onset.tone_pair_score.into());
                details.insert(
                    "hitTemplateCorrelation".into(),
                    onset.hit_template_correlation.into(),
                );
                details.insert(
                    "killTemplateCorrelation".into(),
                    onset.kill_template_correlation.into(),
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
            color_space: input.stream_metadata().color_space.clone(),
            color_transfer: input.stream_metadata().color_transfer.clone(),
            color_primaries: input.stream_metadata().color_primaries.clone(),
            color_range: input.stream_metadata().color_range.clone(),
        }
    });
    let audio_media = audio_analysis.as_ref().map(|audio| AudioMediaInfo {
        codec: video_input
            .as_ref()
            .and_then(|input| input.stream_metadata().audio_codec_name.clone())
            .filter(|codec| !codec.is_empty())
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
    if let Some(progress) = progress {
        progress(1.0);
    }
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

fn classify_audio_onset(onset: &AudioOnset) -> Vec<AudioOnsetClassification> {
    if onset.strength < 0.25
        && onset.tone_pair_score < 26.0
        && onset.hit_template_correlation < 0.25
        && onset.kill_template_correlation < 0.30
    {
        return Vec::new();
    }
    let band = |index: usize| onset.band_fractions.get(index).copied().unwrap_or_default();
    let flux_band = |index: usize| {
        onset
            .band_flux_fractions
            .get(index)
            .copied()
            .unwrap_or_default()
    };
    let low_power = band(0) + band(1) + band(2);
    let mid_high_power = band(3) + band(4) + band(5);
    let max_flux_fraction = (0..7).map(flux_band).fold(0.0f64, f64::max);
    let attack_score = ((onset.attack_ratio - 1.0) / 2.0).clamp(0.0, 1.0);
    // The onset envelope itself is a transientness gate. Strength alone accepts
    // sustained ability/music energy, so very quiet or slow-rising peaks are not
    // treated as fire/hit candidates.
    let soft_transient =
        onset.attack_ratio >= 1.02 && onset.peak_rms >= 0.006 && onset.decay_150ms <= 1.35;
    if !soft_transient {
        return Vec::new();
    }
    let decay_score = (1.15 - onset.decay_150ms).clamp(0.0, 1.0);
    let loudness_score = (onset.peak_rms / 0.10).clamp(0.0, 1.0);
    let strength_score = onset.strength.clamp(0.0, 1.0);
    let broadband_score = onset.spectral_flatness.clamp(0.0, 1.0);
    let concentrated_change_score = (max_flux_fraction / 0.30).clamp(0.0, 1.0);
    let gunshot_spectral = (low_power / 0.28).clamp(0.0, 1.0) * 0.65
        + ((mid_high_power / 0.12).clamp(0.0, 1.0)) * 0.35;
    // Candidate confidences are calibrated to the measured real-material
    // candidate-level match rates, not to an idealized detector score. The
    // downstream confirmed-kill stage is where visual evidence raises the
    // confidence of a linked sequence.
    let common = 0.030 * strength_score
        + 0.040 * attack_score
        + 0.020 * loudness_score
        + 0.020 * decay_score;
    let mut result = Vec::new();

    // Gunshots are broadband noise-like transients: high spectral flatness,
    // substantial low-frequency power, and enough mid/high energy for the crack.
    // In real Valorant material this shape separates the final pre-kill shot much
    // better than centroid alone; centroid-only broadband rules mostly measure
    // the microphone/game mix rather than the transient class.
    let gunshot = onset.attack_ratio >= 1.10
        && (0.012..=0.16).contains(&onset.peak_rms)
        && onset.decay_150ms <= 1.25
        && onset.spectral_centroid_hz >= 500.0
        && onset.spectral_centroid_hz <= 7_500.0
        && low_power >= 0.15
        && mid_high_power >= 0.05
        && onset.spectral_flatness >= 0.14;
    if gunshot {
        result.push(AudioOnsetClassification {
            kind: "fireCandidate",
            stage: "fire",
            confidence: (common + 0.07 * gunshot_spectral + 0.03 * broadband_score)
                .clamp(0.05, 0.28),
        });
    }

    // Headshot feedback has a ringing ding: two narrow, simultaneous sustained
    // tones around 8.4 and 11.7 kHz. The power spectrum of the underlying shot
    // is irrelevant here; the narrowband pair is visible even when the initial
    // click is masked. Cross-correlation with a short ding cut from these
    // recordings is used as supporting evidence, but the tonal pair carries the
    // classification because exact waveform phase does not survive the game mix.
    let tone_score = onset.tone_pair_score;
    let hit_template = onset.hit_template_correlation;
    let tonal_headshot_hit = tone_score >= 28.0 || (tone_score >= 24.0 && hit_template >= 0.16);
    if tonal_headshot_hit {
        let tone_confidence = ((tone_score - 27.0) / 24.0).clamp(0.0, 1.0);
        let template_confidence = ((hit_template - 0.20) / 0.25).clamp(0.0, 1.0);
        result.push(AudioOnsetClassification {
            kind: "hitCandidate",
            stage: "hit",
            confidence: (0.56 + 0.22 * tone_confidence + 0.14 * template_confidence)
                .clamp(0.56, 0.92),
        });
    }

    // Self-recorded kill templates are deliberately conservative. Raw waveform
    // correlation is weakened by weapon/skin variation and by the final shot,
    // so a moderately high correlation is accepted only when the onset also has
    // a sustained low/mid-frequency tonal tail. When accepted, the simultaneous
    // final-bullet hit is emitted as well: in Valorant's mix those two events
    // regularly start inside the same 50 ms transient.
    let kill_template = onset.kill_template_correlation;
    let sustained_tonal_tail = onset.decay_150ms >= 0.72
        && onset.spectral_peak_fraction >= 0.10
        && onset.spectral_centroid_hz <= 4_500.0;
    let kill_sound = kill_template >= 0.43
        || (kill_template >= 0.35 && sustained_tonal_tail)
        || (kill_template >= 0.30 && sustained_tonal_tail && onset.peak_rms >= 0.07);
    if kill_sound {
        let template_confidence = ((kill_template - 0.30) / 0.25).clamp(0.0, 1.0);
        let tail_confidence = (onset.decay_150ms - 0.55).clamp(0.0, 1.0);
        let kill_confidence =
            (0.55 + 0.24 * template_confidence + 0.12 * tail_confidence).clamp(0.55, 0.91);
        result.push(AudioOnsetClassification {
            kind: "killConfirmSoundCandidate",
            stage: "killConfirm",
            confidence: kill_confidence,
        });
        if !tonal_headshot_hit {
            result.push(AudioOnsetClassification {
                kind: "hitCandidate",
                stage: "hit",
                confidence: (kill_confidence - 0.09).max(0.50),
            });
        }
    }

    // The previous flux-only hit-tick rule mostly redetected the final gunshot
    // and its confidence was too low to be useful in the stage-event stream.
    // Keep the feature in the document details, but do not emit a stage event
    // unless the tonal/template evidence above accepts it.
    let _ = concentrated_change_score;

    result
}

// Require independent visual and spectral evidence in the absence of a bank.
// Never infer a new visual kill from this lower-confidence acoustic hint.
fn tonal_kill_candidates(onsets: &[AudioOnset], times: &[f64]) -> Vec<AnalysisEvent> {
    let mut candidates = Vec::new();
    for &visual in times {
        let nearest = onsets
            .iter()
            .filter(|o| {
                (o.time - visual).abs() <= 0.35
                    && o.decay_150ms >= 0.72
                    && o.spectral_peak_fraction >= 0.10
                    && o.spectral_centroid_hz <= 4_500.0
                    && o.peak_rms >= 0.07
            })
            .min_by(|a, b| (a.time - visual).abs().total_cmp(&(b.time - visual).abs()));
        let Some(onset) = nearest else { continue };
        if candidates
            .iter()
            .any(|e: &AnalysisEvent| (onset.time - e.time).abs() <= 0.12)
        {
            continue;
        }
        let mut details = serde_json::Map::new();
        details.insert("classifier".into(), "visual-guided tonal tail".into());
        details.insert("linkedVisualOwnKillTime".into(), visual.into());
        details.insert("stage".into(), "killConfirm".into());
        details.insert("templateDictionarySize".into(), 0.into());
        candidates.push(AnalysisEvent {
            time: onset.time,
            kind: "killConfirmSoundCandidate".into(),
            confidence: 0.5,
            evidence_frame_path: None,
            details,
        });
    }
    candidates
}

#[test]
fn tonal_fallback_requires_both_signals_and_deduplicates() {
    let onset: AudioOnset = serde_json::from_value(serde_json::json!({
        "time": 1.0, "strength": 0.8, "spectralCentroidHz": 2000.0,
        "peakRms": 0.11, "spectralPeakFraction": 0.12, "decay150ms": 0.81
    }))
    .unwrap();
    let onsets = [onset];
    assert!(tonal_kill_candidates(&onsets, &[2.0]).is_empty());
    assert!(tonal_kill_candidates(&[], &[1.0]).is_empty());
    assert_eq!(tonal_kill_candidates(&onsets, &[1.0, 1.1]).len(), 1);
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
        let acoustic_kill = events
            .iter()
            .filter(|event| event.kind == "killConfirmSoundCandidate")
            .filter(|event| (event.time - base.time).abs() <= 0.35)
            .min_by(|a, b| {
                (a.time - base.time)
                    .abs()
                    .partial_cmp(&(b.time - base.time).abs())
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|event| (event.time, event.confidence));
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
        let confidence = (base.confidence * 0.72
            + audio_support * 0.16
            + acoustic_kill
                .as_ref()
                .map(|(_, confidence)| confidence * 0.12)
                .unwrap_or(0.0)
            + if own { 0.05 } else { 0.0 })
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
        if let Some((time, confidence)) = acoustic_kill {
            details.insert("linkedKillSoundTime".into(), time.into());
            details.insert("killSoundConfidence".into(), confidence.into());
            details.insert("killSoundToVisualSeconds".into(), (base.time - time).into());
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
