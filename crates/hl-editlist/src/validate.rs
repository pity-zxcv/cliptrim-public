use std::collections::HashSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::model::{
    Clip, DeliveryAspect, EditList, Effect, FrameSynthesis, Lut, PunchKind, SCHEMA_VERSION,
    TrackKind, TransitionKind,
};
use crate::weights::Weighting;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ValidationIssue {
    /// JSON-like location, for example `tracks[0].clips[2].timeMap.keyframes[1].speed`.
    pub path: String,
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ValidationReport {
    pub errors: Vec<ValidationIssue>,
    pub warnings: Vec<ValidationIssue>,
}

impl ValidationReport {
    pub fn is_valid(&self) -> bool {
        self.errors.is_empty()
    }

    fn error(&mut self, path: impl Into<String>, message: impl Into<String>) {
        self.errors.push(ValidationIssue {
            path: path.into(),
            message: message.into(),
        });
    }

    fn warning(&mut self, path: impl Into<String>, message: impl Into<String>) {
        self.warnings.push(ValidationIssue {
            path: path.into(),
            message: message.into(),
        });
    }
}

/// 検証の用途。編集中はクリップ 0 本の動画トラックを許し、
/// 書き出し用は従来どおり拒否する（監査 hl#1。素材や BGM だけで
/// 保存した編集を再び開けるようにするため）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValidationMode {
    Editing,
    Export,
}

/// 書き出し用（厳密）の検証。クリップ 0 本の動画トラックはエラー。
pub fn validate_editlist(edit: &EditList) -> ValidationReport {
    validate_editlist_with_mode(edit, ValidationMode::Export)
}

/// 編集中の検証。正しい動画トラックが 1 本あればクリップ 0 本を許す。
/// 保存前と読込時にはこちらを使う。
pub fn validate_editlist_for_editing(edit: &EditList) -> ValidationReport {
    validate_editlist_with_mode(edit, ValidationMode::Editing)
}

pub fn validate_editlist_with_mode(edit: &EditList, mode: ValidationMode) -> ValidationReport {
    let mut report = ValidationReport::default();
    if edit.schema_version != SCHEMA_VERSION {
        report.error(
            "schemaVersion",
            format!(
                "unsupported schemaVersion {}; expected {}",
                edit.schema_version, SCHEMA_VERSION
            ),
        );
    }
    validate_output(edit, &mut report);
    validate_project(edit, &mut report);
    validate_reserved_root(edit, &mut report);
    validate_sources(edit, &mut report);
    validate_markers(edit, &mut report);
    validate_audio_tracks(edit, &mut report);
    validate_sfx_events(edit, &mut report);
    validate_tracks(edit, mode, &mut report);
    validate_transitions(edit, &mut report);
    report
}

fn validate_output(edit: &EditList, report: &mut ValidationReport) {
    let output = &edit.project.output;
    if !output.fps.is_valid() {
        report.error(
            "project.output.fps",
            "fps denominator and numerator must be positive",
        );
    } else if !(24.0..=240.0).contains(&output.fps.fps()) {
        report.error(
            "project.output.fps",
            "output fps must be in the range 24..=240",
        );
    }
    let vertical = matches!(
        edit.delivery.as_ref().map(|delivery| delivery.aspect),
        Some(DeliveryAspect::Vertical9x16)
    );
    let supported = if vertical {
        matches!((output.width, output.height), (1080, 1920) | (1440, 2560))
    } else {
        matches!((output.width, output.height), (1920, 1080) | (2560, 1440))
    };
    if !supported {
        let expected = if vertical {
            "1080x1920 or 1440x2560 for 9:16 delivery"
        } else {
            "1920x1080 or 2560x1440 for horizontal output"
        };
        report.error(
            "project.output",
            format!(
                "supported output is {expected}, got {}x{}",
                output.width, output.height
            ),
        );
    }
    if output.width < output.height && edit.delivery.is_none() {
        report.error(
            "delivery",
            "vertical output requires delivery.aspect '9:16'",
        );
    }
    if !(1_000_000..=200_000_000).contains(&output.bitrate) {
        report.error(
            "project.output.bitrate",
            "bitrate must be between 1 Mbps and 200 Mbps",
        );
    }
    if !matches!(output.bit_depth, 8 | 10) {
        report.error("project.output.bitDepth", "output bitDepth must be 8 or 10");
    }
    if output.bit_depth == 10 && !matches!(output.codec, crate::Codec::Hevc | crate::Codec::Av1) {
        report.error(
            "project.output.bitDepth",
            "10bit output requires codec 'hevc' or 'av1'",
        );
    }
    if !matches!(output.transfer, crate::OutputTransfer::Sdr) && output.bit_depth != 10 {
        report.error(
            "project.output.transfer",
            "PQ/HLG output requires bitDepth 10",
        );
    }
}

fn validate_project(edit: &EditList, report: &mut ValidationReport) {
    if let Some(lut) = &edit.project.lut {
        validate_lut(lut, "project.lut", report);
    }
}

fn validate_lut(lut: &Lut, path: &str, report: &mut ValidationReport) {
    if lut.path.is_empty() {
        report.error(format!("{path}.path"), "LUT path must not be empty");
    }
    if !lut.intensity.is_finite() || !(0.0..=1.0).contains(&lut.intensity) {
        report.error(
            format!("{path}.intensity"),
            "LUT intensity must be finite and in the range 0.0..=1.0",
        );
    }
}

fn validate_markers(edit: &EditList, report: &mut ValidationReport) {
    let mut ids = HashSet::new();
    for (index, marker) in edit.markers.iter().enumerate() {
        let path = format!("markers[{index}]");
        if marker.id.is_empty() {
            report.error(format!("{path}.id"), "marker id must not be empty");
        }
        if !ids.insert(marker.id.as_str()) {
            report.error(
                format!("{path}.id"),
                format!("duplicate marker id '{}'", marker.id),
            );
        }
        if !marker.at.is_valid() || marker.at.is_negative() {
            report.error(
                format!("{path}.at"),
                "marker time must be a non-negative rational time",
            );
        }
        if !marker.weight.is_finite() || !(0.0..=4.0).contains(&marker.weight) {
            report.error(
                format!("{path}.weight"),
                "marker weight must be finite and in the range 0.0..=4.0",
            );
        }
    }
}

fn validate_audio_tracks(edit: &EditList, report: &mut ValidationReport) {
    let mut ids = HashSet::new();
    for (index, track) in edit.audio_tracks.iter().enumerate() {
        let path = format!("audioTracks[{index}]");
        if track.id.is_empty() {
            report.error(format!("{path}.id"), "audio track id must not be empty");
        }
        if !ids.insert(track.id.as_str()) {
            report.error(
                format!("{path}.id"),
                format!("duplicate audio track id '{}'", track.id),
            );
        }
        if track.path.is_empty() {
            report.error(format!("{path}.path"), "audio track path must not be empty");
        }
        for (field, time) in [
            ("start", track.start),
            ("sourceStart", track.source_start),
            ("fadeIn", track.fade_in),
            ("fadeOut", track.fade_out),
        ] {
            if !time.is_valid() || time.is_negative() {
                report.error(
                    format!("{path}.{field}"),
                    "audio track times must be non-negative rational times",
                );
            }
        }
        if let Some(duration) = track.duration
            && (!duration.is_valid() || !duration.is_positive())
        {
            report.error(
                format!("{path}.duration"),
                "audio track duration must be a positive rational time",
            );
        }
        if !track.volume.is_finite() || !(0.0..=4.0).contains(&track.volume) {
            report.error(
                format!("{path}.volume"),
                "audio track volume must be finite and in the range 0.0..=4.0",
            );
        }
        for (duck_index, duck) in track.ducking.iter().enumerate() {
            let duck_path = format!("{path}.ducking[{duck_index}]");
            if !duck.start.is_valid() || duck.start.is_negative() {
                report.error(
                    format!("{duck_path}.start"),
                    "ducking start must be a non-negative rational time",
                );
            }
            if !duck.duration.is_valid() || !duck.duration.is_positive() {
                report.error(
                    format!("{duck_path}.duration"),
                    "ducking duration must be a positive rational time",
                );
            }
            if !duck.gain.is_finite() || !(0.0..=1.0).contains(&duck.gain) {
                report.error(
                    format!("{duck_path}.gain"),
                    "ducking gain must be finite and in the range 0.0..=1.0",
                );
            }
        }
    }
}

fn validate_reserved_root(edit: &EditList, report: &mut ValidationReport) {
    if let Some(delivery) = &edit.delivery {
        let horizontal = edit.project.output.width >= edit.project.output.height;
        match delivery.aspect {
            DeliveryAspect::Wide16x9 if !horizontal => report.error(
                "delivery.aspect",
                "delivery aspect 16:9 does not match vertical output dimensions",
            ),
            DeliveryAspect::Vertical9x16 if horizontal => report.error(
                "delivery.aspect",
                "delivery aspect 9:16 does not match horizontal output dimensions",
            ),
            _ => {}
        }
    }
}

fn validate_sfx_events(edit: &EditList, report: &mut ValidationReport) {
    let mut ids = HashSet::new();
    for (index, event) in edit.sfx_events.iter().enumerate() {
        let path = format!("sfxEvents[{index}]");
        if event.id.is_empty() {
            report.error(format!("{path}.id"), "SFX event id must not be empty");
        }
        if !ids.insert(event.id.as_str()) {
            report.error(
                format!("{path}.id"),
                format!("duplicate SFX event id '{}'", event.id),
            );
        }
        if !event.at.is_valid() || event.at.is_negative() {
            report.error(
                format!("{path}.at"),
                "SFX time must be a non-negative rational time",
            );
        }
        if !event.gain.is_finite() || !(0.0..=2.0).contains(&event.gain) {
            report.error(
                format!("{path}.gain"),
                "SFX gain must be finite and in the range 0.0..=2.0",
            );
        }
        if let Some(duration) = event.duration
            && (!duration.is_valid() || !(0.03..=3.0).contains(&duration.seconds()))
        {
            report.error(
                format!("{path}.duration"),
                "SFX duration must be a positive rational time in the range 0.03..=3.0 seconds",
            );
        }
    }
}

fn validate_sources(edit: &EditList, report: &mut ValidationReport) {
    let mut ids = HashSet::new();
    for (index, source) in edit.sources.iter().enumerate() {
        let path = format!("sources[{index}]");
        if source.id.is_empty() {
            report.error(format!("{path}.id"), "source id must not be empty");
        }
        if !ids.insert(source.id.as_str()) {
            report.error(
                format!("{path}.id"),
                format!("duplicate source id '{}'", source.id),
            );
        }
        if source.path.is_empty() {
            report.error(format!("{path}.path"), "source path must not be empty");
        }
        if !source.fps.is_finite() || source.fps <= 0.0 {
            report.error(format!("{path}.fps"), "source fps must be positive");
        }
        if source.width == 0 || source.height == 0 {
            report.error(path.to_string(), "source width and height must be positive");
        }
        if !source.duration.is_valid() || !source.duration.is_positive() {
            report.error(
                format!("{path}.duration"),
                "source duration must be a positive rational time",
            );
        } else if source.duration.seconds() > 7.0 * 24.0 * 3600.0 {
            report.error(
                format!("{path}.duration"),
                "source duration is unreasonably large (over 7 days)",
            );
        }
    }
}

fn validate_tracks(edit: &EditList, mode: ValidationMode, report: &mut ValidationReport) {
    if edit.tracks.is_empty() {
        report.error("tracks", "EditList must contain one video track");
        return;
    }
    if edit.tracks.len() != 1 {
        report.error(
            "tracks",
            "Phase 1 supports exactly one video track; additional tracks are reserved",
        );
    }
    for (track_index, track) in edit.tracks.iter().enumerate() {
        let track_path = format!("tracks[{track_index}]");
        if track.id.is_empty() {
            report.error(format!("{track_path}.id"), "track id must not be empty");
        }
        if track.kind != TrackKind::Video {
            report.error(
                format!("{track_path}.kind"),
                "Phase 1 supports video tracks only",
            );
        }
        if track.clips.is_empty() && mode == ValidationMode::Export {
            report.error(
                format!("{track_path}.clips"),
                "a video track must contain at least one clip",
            );
        }
        let mut clip_ids = HashSet::new();
        for (clip_index, clip) in track.clips.iter().enumerate() {
            let path = format!("{track_path}.clips[{clip_index}]");
            if clip.id.is_empty() {
                report.error(format!("{path}.id"), "clip id must not be empty");
            } else if !clip_ids.insert(clip.id.as_str()) {
                report.error(
                    format!("{path}.id"),
                    format!("duplicate clip id '{}'", clip.id),
                );
            }
            let Some(source) = edit.sources.iter().find(|s| s.id == clip.source_id) else {
                report.error(
                    format!("{path}.sourceId"),
                    format!("unknown source id '{}'", clip.source_id),
                );
                continue;
            };
            validate_clip_range(clip, &path, source.duration.seconds(), report);
            validate_time_map(clip, &path, report);
            validate_frame_synthesis(clip, &path, report);
            validate_effects(clip, &path, report);
            validate_reserved_clip(clip, &path, report);
            validate_effective_fps(edit, clip, &path, source.fps, report);
        }
    }
}

fn validate_clip_range(
    clip: &Clip,
    clip_path: &str,
    source_duration: f64,
    report: &mut ValidationReport,
) {
    let path = format!("{clip_path}.sourceRange");
    let range = clip.source_range;
    if !range.start.is_valid() || range.start.is_negative() {
        report.error(
            format!("{path}.start"),
            "range start must be a non-negative rational time",
        );
    }
    if !range.duration.is_valid() || !range.duration.is_positive() {
        report.error(
            format!("{path}.duration"),
            "range duration must be a positive rational time",
        );
    }
    if range.end_seconds() > source_duration + 1e-9 {
        report.error(
            format!("{path}.duration"),
            format!(
                "range end {:.9}s exceeds source duration {:.9}s",
                range.end_seconds(),
                source_duration
            ),
        );
    }
}

fn validate_time_map(clip: &Clip, clip_path: &str, report: &mut ValidationReport) {
    let base = format!("{clip_path}.timeMap");
    if !clip.time_map.output_offset.is_valid() || clip.time_map.output_offset.is_negative() {
        report.error(
            format!("{base}.outputOffset"),
            "outputOffset must be a non-negative rational time",
        );
    }
    if clip.time_map.keyframes.is_empty() {
        report.error(
            format!("{base}.keyframes"),
            "timeMap needs at least one speed keyframe",
        );
        return;
    }
    let mut previous_t = None;
    for (key_index, key) in clip.time_map.keyframes.iter().enumerate() {
        let path = format!("{base}.keyframes[{key_index}]");
        if !key.t.is_valid() || key.t.is_negative() {
            report.error(
                format!("{path}.t"),
                "keyframe time must be a non-negative rational time",
            );
        }
        let seconds = key.t.seconds();
        if key_index == 0 && clip.time_map.output_offset.is_zero() && seconds != 0.0 {
            report.error(
                format!("{path}.t"),
                "the first timeMap keyframe must be at output time 0",
            );
        }
        if let Some(previous) = previous_t
            && seconds <= previous
        {
            report.error(
                format!("{path}.t"),
                "timeMap keyframes must be in strictly increasing output-time order",
            );
        }
        previous_t = Some(seconds);
        if !key.speed.is_finite() || !(0.05..=10.0).contains(&key.speed) {
            report.error(
                format!("{path}.speed"),
                format!(
                    "speed {:.6} is outside the supported range 0.05..=10.0",
                    key.speed
                ),
            );
        }
    }
    // Positive speed is what makes T(t) monotonic. Check a few integrated
    // samples as a guard against future easing implementations violating it.
    if clip.time_map.keyframes.len() > 1 {
        let last_curve_t = clip
            .time_map
            .keyframes
            .iter()
            .map(|k| k.t.seconds())
            .fold(0.0_f64, f64::max);
        let last_t = clip.time_map.output_time_for_curve(last_curve_t).max(1.0);
        let mut previous = 0.0;
        for i in 1..=64 {
            let t = last_t * i as f64 / 64.0;
            let mapped = clip.time_map.map_output_time(t);
            if mapped < previous {
                report.error(
                    base.to_string(),
                    "integrated timeMap is not monotonically increasing",
                );
                break;
            }
            previous = mapped;
        }
    }
}

fn validate_frame_synthesis(clip: &Clip, clip_path: &str, report: &mut ValidationReport) {
    let path = format!("{clip_path}.frameSynthesis");
    if let FrameSynthesis::Windowed {
        blur_amount,
        weighting,
    } = &clip.frame_synthesis
    {
        if !blur_amount.is_finite() || !(0.05..=8.0).contains(blur_amount) {
            report.error(
                format!("{path}.blurAmount"),
                "blurAmount must be finite and in the range 0.05..=8.0",
            );
        }
        if let Weighting::Custom { weights } = weighting {
            if weights.is_empty() {
                report.error(
                    format!("{path}.weighting.weights"),
                    "custom weighting needs at least one weight",
                );
            }
            if weights.iter().any(|w| !w.is_finite() || *w < 0.0) {
                report.error(
                    format!("{path}.weighting.weights"),
                    "custom weights must be finite and non-negative",
                );
            }
            if weights.iter().sum::<f64>() <= 0.0 {
                report.error(
                    format!("{path}.weighting.weights"),
                    "custom weights must have a positive sum",
                );
            }
        }
    }
}

fn validate_effects(clip: &Clip, clip_path: &str, report: &mut ValidationReport) {
    let clip_output_duration = clip
        .time_map
        .output_duration_for_source_duration(clip.source_range.duration.seconds());
    for (index, effect) in clip.effects.iter().enumerate() {
        let path = format!("{clip_path}.effects[{index}]");
        let Effect::Impact {
            at,
            punch,
            punch_kind,
            shake,
            shake_params,
            flash,
            intensity,
            radial_blur,
            chromatic_aberration,
        } = effect;
        if !at.is_valid() || at.is_negative() {
            report.error(
                format!("{path}.at"),
                "effect time must be a non-negative rational time",
            );
        } else if at.seconds() > clip_output_duration + 1e-9 {
            report.warning(
                format!("{path}.at"),
                format!(
                    "effect time {:.6}s is after the clip output end {:.6}s",
                    at.seconds(),
                    clip_output_duration
                ),
            );
        }
        for (field, value) in [
            ("punch", *punch),
            ("shake", *shake),
            ("flash", *flash),
            ("radialBlur", *radial_blur),
            ("chromaticAberration", *chromatic_aberration),
        ] {
            if !value.is_finite() || !(0.0..=4.0).contains(&value) {
                report.error(
                    format!("{path}.{field}"),
                    "effect strengths must be finite and in the range 0.0..=4.0",
                );
            }
        }
        if !intensity.is_finite() || !(0.0..=1.0).contains(intensity) {
            report.error(
                format!("{path}.intensity"),
                "effect intensity must be finite and in the range 0.0..=1.0",
            );
        }
        if *punch_kind == PunchKind::TrackPunch {
            report.error(
                format!("{path}.punchKind"),
                "trackPunch is reserved but not supported in Phase 1b",
            );
        }
        if let Some(params) = shake_params {
            let params_path = format!("{path}.shakeParams");
            if !params.amplitude_px.is_finite() || !(0.0..=500.0).contains(&params.amplitude_px) {
                report.error(
                    format!("{params_path}.amplitudePx"),
                    "shake amplitudePx must be finite and in the range 0.0..=500.0",
                );
            }
            if !params.frequency_hz.is_finite() || !(0.1..=120.0).contains(&params.frequency_hz) {
                report.error(
                    format!("{params_path}.frequencyHz"),
                    "shake frequencyHz must be finite and in the range 0.1..=120.0",
                );
            }
            if !params.decay_seconds.is_finite() || !(0.01..=5.0).contains(&params.decay_seconds) {
                report.error(
                    format!("{params_path}.decaySeconds"),
                    "shake decaySeconds must be finite and in the range 0.01..=5.0",
                );
            }
            for (field, value) in [
                ("x", params.x),
                ("y", params.y),
                ("rotation", params.rotation),
            ] {
                if !value.is_finite() || value.abs() > 4.0 {
                    report.error(
                        format!("{params_path}.{field}"),
                        "shake coefficients must be finite and within ±4.0",
                    );
                }
            }
        }
    }
}

fn validate_reserved_clip(clip: &Clip, clip_path: &str, report: &mut ValidationReport) {
    let base = clip_path.to_string();
    if let Some(lut) = &clip.lut {
        validate_lut(lut, &format!("{base}.lut"), report);
    }
    if clip.interpolate.is_some() {
        report.error(
            format!("{base}.interpolate"),
            "interpolate is reserved but not supported in Phase 1",
        );
    }
    // LUTs are implemented in Phase 1b and are validated above.
    if let Some(analysis_ref) = &clip.analysis_ref
        && analysis_ref.path.trim().is_empty()
    {
        report.error(
            format!("{base}.analysisRef.path"),
            "analysisRef path must not be empty",
        );
    }
}

fn validate_transitions(edit: &EditList, report: &mut ValidationReport) {
    if edit.transitions.is_empty() {
        return;
    }
    let Some(track) = edit.tracks.first() else {
        return;
    };
    let mut used = HashSet::new();
    for (index, transition) in edit.transitions.iter().enumerate() {
        let path = format!("transitions[{index}]");
        if transition.after_clip_id.is_empty() {
            report.error(
                format!("{path}.afterClipId"),
                "transition afterClipId must not be empty",
            );
            continue;
        }
        if !used.insert(transition.after_clip_id.as_str()) {
            report.error(
                format!("{path}.afterClipId"),
                format!(
                    "duplicate transition after clip '{}'",
                    transition.after_clip_id
                ),
            );
        }
        let matches = track
            .clips
            .iter()
            .enumerate()
            .filter(|(_, clip)| clip.id == transition.after_clip_id)
            .map(|(index, _)| index)
            .collect::<Vec<_>>();
        if matches.len() != 1 {
            report.error(
                format!("{path}.afterClipId"),
                format!(
                    "transition afterClipId '{}' must match exactly one clip",
                    transition.after_clip_id
                ),
            );
            continue;
        }
        let clip_index = matches[0];
        if clip_index + 1 >= track.clips.len() {
            report.error(
                format!("{path}.afterClipId"),
                "a transition cannot follow the last clip",
            );
            continue;
        }
        if !transition.duration.is_valid()
            || !transition.duration.is_positive()
            || transition.duration.seconds() > 1.5
        {
            report.error(
                format!("{path}.duration"),
                "transition duration must be positive and no longer than 1.5 seconds",
            );
        }
        let duration = transition.duration.seconds();
        let current_duration = track.clips[clip_index]
            .time_map
            .output_duration_for_source_duration(
                track.clips[clip_index].source_range.duration.seconds(),
            );
        let next_duration = track.clips[clip_index + 1]
            .time_map
            .output_duration_for_source_duration(
                track.clips[clip_index + 1].source_range.duration.seconds(),
            );
        if duration > current_duration.min(next_duration) + 1e-9 {
            report.error(
                format!("{path}.duration"),
                "transition duration must fit inside both adjacent clip output durations",
            );
        }
        for (field, value) in [
            ("punch", transition.punch),
            ("shake", transition.shake),
            ("flash", transition.flash),
            ("radialBlur", transition.radial_blur),
            ("chromaticAberration", transition.chromatic_aberration),
        ] {
            if !value.is_finite() || !(0.0..=4.0).contains(&value) {
                report.error(
                    format!("{path}.{field}"),
                    "transition effect strengths must be finite and in the range 0.0..=4.0",
                );
            }
        }
        if !transition.intensity.is_finite() || !(0.0..=1.0).contains(&transition.intensity) {
            report.error(
                format!("{path}.intensity"),
                "transition intensity must be finite and in the range 0.0..=1.0",
            );
        }
        if let Some(progress) = transition.segment_progress {
            for (field, value) in [
                ("weightScale", progress.weight_scale),
                ("weightOffset", progress.weight_offset),
            ] {
                if !value.is_finite() || value.abs() > 16.0 {
                    report.error(
                        format!("{path}.segmentProgress.{field}"),
                        "segment progress weights must be finite and within 16.0",
                    );
                }
            }
            if !progress.original_duration_seconds.is_finite()
                || progress.original_duration_seconds <= 0.0
            {
                report.error(
                    format!("{path}.segmentProgress.originalDurationSeconds"),
                    "segment progress original duration must be positive",
                );
            }
        }
        if transition.kind == TransitionKind::Crossfade
            && (transition.punch > 0.0
                || transition.shake > 0.0
                || transition.flash > 0.0
                || transition.radial_blur > 0.0
                || transition.chromatic_aberration > 0.0)
        {
            report.warning(
                path.clone(),
                "crossfade transition ignores impact effect strengths",
            );
        }
    }

    // At most two clips may be active at once. If a middle clip is consumed by
    // both its incoming and outgoing overlaps, three-way overlaps would require
    // a general compositor; keep the authored transition graph inside the
    // intentionally small two-layer model.
    for (clip_index, clip) in track.clips.iter().enumerate() {
        let incoming = edit
            .transitions
            .iter()
            .find(|transition| {
                clip_index > 0 && transition.after_clip_id == track.clips[clip_index - 1].id
            })
            .map(|transition| transition.duration.seconds())
            .unwrap_or(0.0);
        let outgoing = edit
            .transitions
            .iter()
            .find(|transition| transition.after_clip_id == clip.id)
            .map(|transition| transition.duration.seconds())
            .unwrap_or(0.0);
        if incoming + outgoing <= 0.0 {
            continue;
        }
        let duration = clip
            .time_map
            .output_duration_for_source_duration(clip.source_range.duration.seconds());
        if incoming + outgoing > duration + 1e-9 {
            report.error(
                format!("tracks[0].clips[{clip_index}].id"),
                "incoming plus outgoing transition durations must fit inside the middle clip",
            );
        }
    }

    // Frame-rounded overlaps can consume more than the fractional seconds
    // suggest (each transition rounds to whole frames with a one-frame
    // minimum). The renderer works on that frame grid, so the two-layer
    // compositing guarantee has to hold there too (監査 hl#16).
    let layout = crate::timeline_frame_layout(edit);
    for (clip_index, frames) in layout.clip_frames.iter().copied().enumerate() {
        let incoming_frames = if clip_index > 0 {
            layout
                .overlap_frames
                .get(clip_index - 1)
                .copied()
                .unwrap_or(0)
        } else {
            0
        };
        let outgoing_frames = layout.overlap_frames.get(clip_index).copied().unwrap_or(0);
        if incoming_frames > 0 && outgoing_frames > 0 && incoming_frames + outgoing_frames >= frames
        {
            report.error(
                format!("tracks[0].clips[{clip_index}].id"),
                "frame-rounded incoming plus outgoing transitions consume the whole middle clip",
            );
        }
    }
}

fn validate_effective_fps(
    edit: &EditList,
    clip: &Clip,
    clip_path: &str,
    source_fps: f64,
    report: &mut ValidationReport,
) {
    if clip.time_map.keyframes.is_empty() {
        return;
    }
    let min_speed = clip
        .time_map
        .keyframes
        .iter()
        .map(|k| k.speed)
        .filter(|v| v.is_finite() && *v > 0.0)
        .fold(f64::INFINITY, f64::min);
    if !min_speed.is_finite() {
        return;
    }
    let output_fps = edit.project.output.fps.fps();
    let effective = source_fps * min_speed;
    if effective < output_fps * 0.5 {
        report.warning(
            format!("{clip_path}.timeMap"),
            format!(
                "minimum effective fps is {:.2} (source {:.2} x speed {:.3}), below half of output fps {:.2}",
                effective,
                source_fps,
                min_speed,
                output_fps
            ),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        AudioPolicy, Clip, Codec, ColorSpace, Delivery, DeliveryMode, Ease, EditList, EncoderKind,
        FrameSynthesis, OutputSettings, Project, RationalRate, RationalTime, SfxEvent, SfxKind,
        Source, SourceType, SpeedKeyframe, TimeMap, TimeRange, Track, TrackKind, TransitionEdge,
    };

    fn valid_edit() -> EditList {
        EditList {
            schema_version: SCHEMA_VERSION,
            project: Project {
                output: OutputSettings {
                    width: 1920,
                    height: 1080,
                    fps: RationalRate::FPS_60,
                    codec: Codec::H264,
                    bitrate: 36_000_000,
                    encoder: EncoderKind::Hardware,
                    ..Default::default()
                },
                audio_policy: AudioPolicy::Mute,
                lut: None,
            },
            sources: vec![Source {
                id: "a".into(),
                path: "a.mp4".into(),
                fps: 240.0,
                width: 2560,
                height: 1440,
                duration: RationalTime::new(10, 1),
                color_space: ColorSpace::Bt709Limited,
                source_type: SourceType::ReplayPov,
            }],
            markers: Vec::new(),
            tracks: vec![Track {
                id: "v".into(),
                kind: TrackKind::Video,
                clips: vec![Clip {
                    id: "c".into(),
                    source_id: "a".into(),
                    source_range: TimeRange {
                        start: RationalTime::ZERO,
                        duration: RationalTime::new(2, 1),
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
            transitions: Vec::new(),
            sfx_events: Vec::new(),
            delivery: None,
            smart_render: None,
        }
    }

    #[test]
    fn vertical_delivery_accepts_vertical_output_and_rejects_horizontal() {
        let mut edit = valid_edit();
        edit.project.output.width = 1080;
        edit.project.output.height = 1920;
        edit.delivery = Some(Delivery {
            aspect: DeliveryAspect::Vertical9x16,
            mode: DeliveryMode::FitOverBlur,
        });
        assert!(validate_editlist(&edit).errors.is_empty());

        edit.project.output.width = 1920;
        edit.project.output.height = 1080;
        let errors = validate_editlist(&edit).errors;
        assert!(errors.iter().any(|error| error.path == "delivery.aspect"));
    }

    #[test]
    fn transition_and_sfx_ranges_are_validated() {
        let mut edit = valid_edit();
        let mut next = edit.tracks[0].clips[0].clone();
        next.id = "c2".into();
        next.source_range.start = RationalTime::new(2, 1);
        edit.tracks[0].clips.push(next);
        edit.transitions.push(TransitionEdge {
            after_clip_id: "c".into(),
            kind: TransitionKind::Impact,
            duration: RationalTime::new(1, 4),
            punch: 0.4,
            shake: 0.2,
            shake_params: None,
            flash: 0.3,
            intensity: 0.8,
            radial_blur: 0.5,
            chromatic_aberration: 0.4,
            segment_progress: None,
        });
        edit.sfx_events.push(SfxEvent {
            id: "drop".into(),
            at: RationalTime::new(1, 2),
            kind: SfxKind::BassDrop,
            gain: 0.5,
            duration: Some(RationalTime::new(1, 2)),
        });
        assert!(validate_editlist(&edit).errors.is_empty());
        edit.transitions[0].punch = 9.0;
        edit.sfx_events[0].gain = 3.0;
        let errors = validate_editlist(&edit).errors;
        assert!(errors.iter().any(|error| error.path.contains("punch")));
        assert!(errors.iter().any(|error| error.path.contains("gain")));
    }

    #[test]
    fn json_roundtrip_preserves_the_document() {
        let edit = valid_edit();
        let json = serde_json::to_string_pretty(&edit).unwrap();
        assert!(json.contains("\"schemaVersion\""));
        assert!(json.contains("\"sourceRange\""));
        assert!(json.contains("\"frameSynthesis\""));
        let decoded: EditList = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, edit);
    }

    #[test]
    fn valid_document_has_no_errors_or_warnings() {
        let report = validate_editlist(&valid_edit());
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    }

    #[test]
    fn missing_output_bit_depth_and_transfer_default_to_8bit_sdr() {
        let mut json = serde_json::to_value(valid_edit()).unwrap();
        let output = json
            .pointer_mut("/project/output")
            .and_then(|v| v.as_object_mut())
            .unwrap();
        output.remove("bitDepth");
        output.remove("transfer");
        let decoded: EditList = serde_json::from_value(json).unwrap();
        assert_eq!(decoded.project.output.bit_depth, 8);
        assert_eq!(decoded.project.output.transfer, crate::OutputTransfer::Sdr);
        assert!(validate_editlist(&decoded).errors.is_empty());
    }

    #[test]
    fn output_bit_depth_and_transfer_combinations_are_validated() {
        let mut edit = valid_edit();
        edit.project.output.bit_depth = 10;
        edit.project.output.transfer = crate::OutputTransfer::Pq;
        let report = validate_editlist(&edit);
        assert!(
            report
                .errors
                .iter()
                .any(|e| e.path == "project.output.bitDepth")
        );

        edit.project.output.codec = Codec::Hevc;
        let report = validate_editlist(&edit);
        assert!(report.errors.is_empty(), "{:?}", report.errors);

        edit.project.output.codec = Codec::Av1;
        let report = validate_editlist(&edit);
        assert!(report.errors.is_empty(), "{:?}", report.errors);

        edit.project.output.codec = Codec::Hevc;
        edit.project.output.bit_depth = 8;
        let report = validate_editlist(&edit);
        assert!(
            report
                .errors
                .iter()
                .any(|e| e.path == "project.output.transfer")
        );
    }

    #[test]
    fn out_of_range_clip_is_reported_with_json_path() {
        let mut edit = valid_edit();
        edit.tracks[0].clips[0].source_range.duration = RationalTime::new(11, 1);
        let report = validate_editlist(&edit);
        assert!(
            report
                .errors
                .iter()
                .any(|e| e.path == "tracks[0].clips[0].sourceRange.duration")
        );
    }

    #[test]
    fn bad_time_map_is_rejected() {
        let mut edit = valid_edit();
        edit.tracks[0].clips[0].time_map.keyframes[0].speed = 20.0;
        let report = validate_editlist(&edit);
        assert!(report.errors.iter().any(|e| e.path.ends_with(".speed")));
    }

    #[test]
    fn cut_time_map_with_nonzero_output_offset_is_valid() {
        let mut edit = valid_edit();
        let map = TimeMap {
            keyframes: vec![
                SpeedKeyframe {
                    t: RationalTime::ZERO,
                    speed: 1.0,
                    ease: Ease::Smooth,
                },
                SpeedKeyframe {
                    t: RationalTime::new(2, 1),
                    speed: 2.0,
                    ease: Ease::Linear,
                },
                SpeedKeyframe {
                    t: RationalTime::new(4, 1),
                    speed: 1.0,
                    ease: Ease::Linear,
                },
            ],
            output_offset: RationalTime::ZERO,
        };
        edit.tracks[0].clips[0].time_map = map.cut(2.5, 3.5).expect("cut");
        assert!(
            edit.tracks[0].clips[0].time_map.keyframes[0].t.seconds() > 0.0,
            "test must cover a trimmed curve whose first retained key is nonzero"
        );
        let report = validate_editlist(&edit);
        assert!(report.errors.is_empty(), "{:?}", report.errors);

        edit.tracks[0].clips[0].time_map.output_offset = RationalTime::new(-1, 1);
        let report = validate_editlist(&edit);
        assert!(
            report
                .errors
                .iter()
                .any(|e| e.path == "tracks[0].clips[0].timeMap.outputOffset")
        );
    }

    #[test]
    fn low_effective_fps_is_a_warning() {
        let mut edit = valid_edit();
        edit.tracks[0].clips[0].time_map = TimeMap::constant(0.1);
        let report = validate_editlist(&edit);
        assert!(report.errors.is_empty());
        assert_eq!(report.warnings.len(), 1);
        assert!(report.warnings[0].message.contains("effective fps"));
    }

    #[test]
    fn impact_effect_is_supported_but_track_punch_remains_reserved() {
        let mut edit = valid_edit();
        edit.tracks[0].clips[0].effects.push(crate::Effect::Impact {
            at: RationalTime::ZERO,
            punch: 1.0,
            punch_kind: crate::PunchKind::Impact,
            shake: 1.0,
            shake_params: None,
            flash: 0.0,
            intensity: 1.0,
            radial_blur: 0.0,
            chromatic_aberration: 0.0,
        });
        let report = validate_editlist(&edit);
        assert!(report.errors.is_empty(), "{:?}", report.errors);

        let crate::Effect::Impact { punch_kind, .. } = &mut edit.tracks[0].clips[0].effects[0];
        *punch_kind = crate::PunchKind::TrackPunch;
        let report = validate_editlist(&edit);
        assert!(
            report
                .errors
                .iter()
                .any(|e| e.path == "tracks[0].clips[0].effects[0].punchKind")
        );
    }

    #[test]
    fn analysis_ref_is_supported_when_path_is_nonempty() {
        let mut edit = valid_edit();
        edit.tracks[0].clips[0].analysis_ref = Some(crate::AnalysisRef {
            path: "analysis/a.json".into(),
        });
        let report = validate_editlist(&edit);
        assert!(report.errors.is_empty(), "{:?}", report.errors);

        edit.tracks[0].clips[0].analysis_ref = Some(crate::AnalysisRef { path: " ".into() });
        let report = validate_editlist(&edit);
        assert!(
            report
                .errors
                .iter()
                .any(|e| e.path == "tracks[0].clips[0].analysisRef.path")
        );
    }

    #[test]
    fn audio_track_and_lut_ranges_are_validated() {
        let mut edit = valid_edit();
        edit.project.lut = Some(crate::Lut {
            path: "identity.cube".into(),
            intensity: 1.2,
        });
        edit.audio_tracks.push(crate::AudioTrack {
            id: "bgm".into(),
            path: "bgm.wav".into(),
            start: RationalTime::ZERO,
            source_start: RationalTime::ZERO,
            duration: None,
            volume: 1.0,
            fade_in: RationalTime::ZERO,
            fade_out: RationalTime::ZERO,
            ducking: vec![crate::DuckingRegion {
                start: RationalTime::ZERO,
                duration: RationalTime::new(1, 1),
                gain: 1.5,
            }],
        });
        let report = validate_editlist(&edit);
        assert!(
            report
                .errors
                .iter()
                .any(|e| e.path == "project.lut.intensity")
        );
        assert!(
            report
                .errors
                .iter()
                .any(|e| e.path == "audioTracks[0].ducking[0].gain")
        );
    }
    #[test]
    fn phase1b_fields_use_camel_case_json() {
        let mut edit = valid_edit();
        edit.project.lut = Some(crate::Lut {
            path: "project.cube".into(),
            intensity: 0.6,
        });
        edit.audio_tracks.push(crate::AudioTrack {
            id: "bgm".into(),
            path: "bgm.wav".into(),
            start: RationalTime::ZERO,
            source_start: RationalTime::new(1, 2),
            duration: None,
            volume: 0.5,
            fade_in: RationalTime::new(1, 4),
            fade_out: RationalTime::new(1, 4),
            ducking: vec![crate::DuckingRegion {
                start: RationalTime::new(1, 2),
                duration: RationalTime::new(1, 4),
                gain: 0.25,
            }],
        });
        edit.tracks[0].clips[0].effects.push(crate::Effect::Impact {
            at: RationalTime::ZERO,
            punch: 1.0,
            punch_kind: crate::PunchKind::Impact,
            shake: 1.0,
            shake_params: Some(crate::ShakeParams {
                seed: 7,
                amplitude_px: 10.0,
                frequency_hz: 12.0,
                decay_seconds: 0.4,
                x: 1.0,
                y: 0.5,
                rotation: 0.25,
            }),
            flash: 0.5,
            intensity: 1.0,
            radial_blur: 0.0,
            chromatic_aberration: 0.0,
        });
        let json = serde_json::to_string_pretty(&edit).unwrap();
        for name in [
            "audioTracks",
            "sourceStart",
            "fadeIn",
            "punchKind",
            "shakeParams",
            "amplitudePx",
            "frequencyHz",
            "decaySeconds",
        ] {
            assert!(
                json.contains(&format!("\"{name}\"")),
                "missing {name}: {json}"
            );
        }
        assert!(!json.contains("punch_kind"));
        assert!(!json.contains("shake_params"));
        let decoded: EditList = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, edit);
    }
}
