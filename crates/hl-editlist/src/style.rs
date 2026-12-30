use std::collections::HashSet;
use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::density::{EffectDensity, effect_density};
use crate::model::{
    Clip, EditList, Effect, FrameSynthesis, Lut, PunchKind, SfxEvent, SfxKind, ShakeParams,
    TimeRange, TransitionEdge, TransitionKind,
};
use crate::rational::RationalTime;
use crate::timemap::{Ease, SpeedKeyframe, TimeMap};
use crate::validate::{ValidationIssue, ValidationReport};
use crate::weights::Weighting;

pub const STYLE_SCHEMA_VERSION: u32 = 1;
const TIME_RATE: i64 = 1_000_000;
const UPSERT_TOLERANCE_SECONDS: f64 = 0.08;

#[derive(Debug, Error)]
pub enum StyleError {
    #[error("style file I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("style JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid style library: {0}")]
    Validation(String),
    #[error("style application failed: {0}")]
    Apply(String),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HighlightStyleLibrary {
    pub schema_version: u32,
    pub styles: Vec<HighlightStyle>,
}

impl HighlightStyleLibrary {
    pub fn style(&self, id: &str) -> Option<&HighlightStyle> {
        self.styles.iter().find(|style| style.id == id)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HighlightStyle {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub speed_curve: SpeedCurveStyle,
    pub frame_synthesis: FrameSynthesis,
    pub impact: ImpactStyle,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lut: Option<Lut>,
    /// Optional transition stamped after the styled clip.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transition_out: Option<StyleTransition>,
    /// Optional synthesized one-shot placed at the styled event time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sfx: Option<StyleSfx>,
    pub effect_budget: EffectBudget,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SpeedCurveStyle {
    pub approach_speed: f64,
    pub slow_speed: f64,
    pub exit_speed: f64,
    pub brake_seconds: f64,
    pub hold_seconds: f64,
    pub release_seconds: f64,
    #[serde(default)]
    pub brake_ease: Ease,
    #[serde(default = "default_release_ease")]
    pub release_ease: Ease,
}

fn default_release_ease() -> Ease {
    Ease::EaseOut
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImpactStyle {
    pub punch: f64,
    #[serde(default)]
    pub punch_kind: PunchKind,
    pub shake: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shake_params: Option<ShakeParams>,
    pub flash: f64,
    pub intensity: f64,
    #[serde(default)]
    pub radial_blur: f64,
    #[serde(default)]
    pub chromatic_aberration: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StyleTransition {
    pub kind: TransitionKind,
    pub duration: RationalTime,
    #[serde(default)]
    pub punch: f64,
    #[serde(default)]
    pub shake: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shake_params: Option<ShakeParams>,
    #[serde(default)]
    pub flash: f64,
    #[serde(default = "default_style_transition_intensity")]
    pub intensity: f64,
    #[serde(default)]
    pub radial_blur: f64,
    #[serde(default)]
    pub chromatic_aberration: f64,
}

fn default_style_transition_intensity() -> f64 {
    1.0
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StyleSfx {
    pub kind: SfxKind,
    #[serde(default)]
    pub offset_seconds: f64,
    #[serde(default = "default_style_sfx_gain")]
    pub gain: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<RationalTime>,
}

fn default_style_sfx_gain() -> f64 {
    0.8
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct GradeEffectBudget {
    pub punch: f64,
    pub shake: f64,
    pub flash: f64,
    pub intensity: f64,
    pub lut: f64,
    #[serde(default = "default_grade_multiplier")]
    pub radial_blur: f64,
    #[serde(default = "default_grade_multiplier")]
    pub chromatic_aberration: f64,
}

fn default_grade_multiplier() -> f64 {
    1.0
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EffectBudget {
    pub normal: GradeEffectBudget,
    pub multi: GradeEffectBudget,
    pub clutch: GradeEffectBudget,
    #[serde(rename = "final")]
    pub final_kill: GradeEffectBudget,
    #[serde(default = "default_target_effects_per_10_seconds")]
    pub target_effects_per_10_seconds: f64,
}

fn default_target_effects_per_10_seconds() -> f64 {
    2.0
}

impl EffectBudget {
    pub fn grade(&self, grade: KillGrade) -> GradeEffectBudget {
        match grade {
            KillGrade::Normal => self.normal,
            KillGrade::Multi => self.multi,
            KillGrade::Clutch => self.clutch,
            KillGrade::Final => self.final_kill,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum KillGrade {
    #[default]
    Normal,
    Multi,
    Clutch,
    Final,
}

impl KillGrade {
    pub fn label(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Multi => "multi",
            Self::Clutch => "clutch",
            Self::Final => "final",
        }
    }
}

pub fn parse_style_library(text: &str) -> Result<HighlightStyleLibrary, StyleError> {
    let library: HighlightStyleLibrary = serde_json::from_str(text)?;
    let report = validate_style_library(&library);
    if !report.errors.is_empty() {
        return Err(StyleError::Validation(format_issues(&report.errors)));
    }
    Ok(library)
}

pub fn builtin_style_library() -> HighlightStyleLibrary {
    parse_style_library(include_str!("../assets/default-styles.json"))
        .expect("built-in highlight styles must be valid")
}

pub fn load_style_library(path: &Path) -> Result<HighlightStyleLibrary, StyleError> {
    parse_style_library(&std::fs::read_to_string(path)?)
}

pub fn save_style_library(path: &Path, library: &HighlightStyleLibrary) -> Result<(), StyleError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, serialize_style_library(library)?)?;
    Ok(())
}

pub fn serialize_style_library(library: &HighlightStyleLibrary) -> Result<String, StyleError> {
    let report = validate_style_library(library);
    if !report.errors.is_empty() {
        return Err(StyleError::Validation(format_issues(&report.errors)));
    }
    Ok(serde_json::to_string_pretty(library)?)
}

fn format_issues(issues: &[ValidationIssue]) -> String {
    issues
        .iter()
        .map(|issue| format!("{}: {}", issue.path, issue.message))
        .collect::<Vec<_>>()
        .join("; ")
}

pub fn resolve_style_paths(
    style: &HighlightStyle,
    style_base_dir: Option<&Path>,
) -> HighlightStyle {
    let mut resolved = style.clone();
    if let (Some(base), Some(lut)) = (style_base_dir, resolved.lut.as_mut()) {
        let path = PathBuf::from(&lut.path);
        if !path.is_absolute() {
            lut.path = base.join(path).to_string_lossy().replace('\\', "/");
        }
    }
    resolved
}

fn issue(path: String, message: &str) -> ValidationIssue {
    ValidationIssue {
        path,
        message: message.into(),
    }
}

fn check_range(
    errors: &mut Vec<ValidationIssue>,
    path: String,
    value: f64,
    min: f64,
    max: f64,
    message: &str,
) {
    if !value.is_finite() || !(min..=max).contains(&value) {
        errors.push(issue(path, message));
    }
}

fn check_grade(grade: &GradeEffectBudget, path: &str, errors: &mut Vec<ValidationIssue>) {
    for (field, value) in [
        ("punch", grade.punch),
        ("shake", grade.shake),
        ("flash", grade.flash),
        ("intensity", grade.intensity),
        ("lut", grade.lut),
        ("radialBlur", grade.radial_blur),
        ("chromaticAberration", grade.chromatic_aberration),
    ] {
        check_range(
            errors,
            format!("{path}.{field}"),
            value,
            0.0,
            2.0,
            "grade budget multipliers must be finite and in the range 0.0..=2.0",
        );
    }
}

pub fn validate_style_library(library: &HighlightStyleLibrary) -> ValidationReport {
    let mut errors = Vec::new();
    if library.schema_version != STYLE_SCHEMA_VERSION {
        errors.push(issue(
            "schemaVersion".into(),
            "unsupported style schemaVersion",
        ));
    }
    if library.styles.is_empty() {
        errors.push(issue("styles".into(), "style library must not be empty"));
    }
    let mut ids = HashSet::new();
    for (index, style) in library.styles.iter().enumerate() {
        let base = format!("styles[{index}]");
        if style.id.trim().is_empty() {
            errors.push(issue(format!("{base}.id"), "style id must not be empty"));
        } else if !ids.insert(style.id.as_str()) {
            errors.push(issue(format!("{base}.id"), "duplicate style id"));
        }
        if style.name.trim().is_empty() {
            errors.push(issue(
                format!("{base}.name"),
                "style name must not be empty",
            ));
        }
        let curve = style.speed_curve;
        for (field, value) in [
            ("approachSpeed", curve.approach_speed),
            ("slowSpeed", curve.slow_speed),
            ("exitSpeed", curve.exit_speed),
        ] {
            check_range(
                &mut errors,
                format!("{base}.speedCurve.{field}"),
                value,
                0.05,
                10.0,
                "speeds must be finite and in the range 0.05..=10.0",
            );
        }
        for (field, value) in [
            ("brakeSeconds", curve.brake_seconds),
            ("holdSeconds", curve.hold_seconds),
            ("releaseSeconds", curve.release_seconds),
        ] {
            check_range(
                &mut errors,
                format!("{base}.speedCurve.{field}"),
                value,
                0.0,
                5.0,
                "curve times must be finite and in the range 0.0..=5.0",
            );
        }
        if let FrameSynthesis::Windowed {
            blur_amount,
            weighting,
        } = &style.frame_synthesis
        {
            check_range(
                &mut errors,
                format!("{base}.frameSynthesis.blurAmount"),
                *blur_amount,
                0.05,
                8.0,
                "blurAmount must be finite and in the range 0.05..=8.0",
            );
            if let Weighting::Custom { weights } = weighting
                && (weights.is_empty()
                    || weights.iter().any(|v| !v.is_finite() || *v < 0.0)
                    || weights.iter().sum::<f64>() <= 0.0)
            {
                errors.push(issue(
                    format!("{base}.frameSynthesis.weighting.weights"),
                    "custom weights must be non-negative with a positive sum",
                ));
            }
        }
        for (field, value) in [
            ("punch", style.impact.punch),
            ("shake", style.impact.shake),
            ("flash", style.impact.flash),
            ("radialBlur", style.impact.radial_blur),
            ("chromaticAberration", style.impact.chromatic_aberration),
        ] {
            check_range(
                &mut errors,
                format!("{base}.impact.{field}"),
                value,
                0.0,
                4.0,
                "impact strengths must be finite and in the range 0.0..=4.0",
            );
        }
        check_range(
            &mut errors,
            format!("{base}.impact.intensity"),
            style.impact.intensity,
            0.0,
            1.0,
            "impact intensity must be finite and in the range 0.0..=1.0",
        );
        if style.impact.punch_kind == PunchKind::TrackPunch {
            errors.push(issue(
                format!("{base}.impact.punchKind"),
                "trackPunch is reserved",
            ));
        }
        if let Some(transition) = &style.transition_out {
            if !transition.duration.is_valid()
                || !transition.duration.is_positive()
                || transition.duration.seconds() > 1.5
            {
                errors.push(issue(
                    format!("{base}.transitionOut.duration"),
                    "transition duration must be positive and no longer than 1.5 seconds",
                ));
            }
            for (field, value) in [
                ("punch", transition.punch),
                ("shake", transition.shake),
                ("flash", transition.flash),
                ("radialBlur", transition.radial_blur),
                ("chromaticAberration", transition.chromatic_aberration),
            ] {
                check_range(
                    &mut errors,
                    format!("{base}.transitionOut.{field}"),
                    value,
                    0.0,
                    4.0,
                    "transition strengths must be finite and in the range 0.0..=4.0",
                );
            }
            check_range(
                &mut errors,
                format!("{base}.transitionOut.intensity"),
                transition.intensity,
                0.0,
                1.0,
                "transition intensity must be finite and in the range 0.0..=1.0",
            );
        }
        if let Some(sfx) = &style.sfx {
            check_range(
                &mut errors,
                format!("{base}.sfx.offsetSeconds"),
                sfx.offset_seconds.abs(),
                0.0,
                2.0,
                "SFX offset magnitude must be finite and no larger than 2 seconds",
            );
            check_range(
                &mut errors,
                format!("{base}.sfx.gain"),
                sfx.gain,
                0.0,
                2.0,
                "SFX gain must be finite and in the range 0.0..=2.0",
            );
            if let Some(duration) = sfx.duration
                && (!duration.is_valid() || !(0.03..=3.0).contains(&duration.seconds()))
            {
                errors.push(issue(
                    format!("{base}.sfx.duration"),
                    "SFX duration must be in the range 0.03..=3.0 seconds",
                ));
            }
        }
        if let Some(lut) = &style.lut {
            if lut.path.trim().is_empty() {
                errors.push(issue(
                    format!("{base}.lut.path"),
                    "LUT path must not be empty",
                ));
            }
            check_range(
                &mut errors,
                format!("{base}.lut.intensity"),
                lut.intensity,
                0.0,
                1.0,
                "LUT intensity must be finite and in the range 0.0..=1.0",
            );
        }
        let budget = &style.effect_budget;
        check_grade(
            &budget.normal,
            &format!("{base}.effectBudget.normal"),
            &mut errors,
        );
        check_grade(
            &budget.multi,
            &format!("{base}.effectBudget.multi"),
            &mut errors,
        );
        check_grade(
            &budget.clutch,
            &format!("{base}.effectBudget.clutch"),
            &mut errors,
        );
        check_grade(
            &budget.final_kill,
            &format!("{base}.effectBudget.final"),
            &mut errors,
        );
        check_range(
            &mut errors,
            format!("{base}.effectBudget.targetEffectsPer10Seconds"),
            budget.target_effects_per_10_seconds,
            0.0,
            20.0,
            "target density must be finite and in the range 0.0..=20.0",
        );
    }
    ValidationReport {
        errors,
        warnings: Vec::new(),
    }
}

fn rational(seconds: f64) -> RationalTime {
    RationalTime::new((seconds * TIME_RATE as f64).round() as i64, TIME_RATE)
}

fn push_key(keys: &mut Vec<SpeedKeyframe>, t: f64, speed: f64, ease: Ease) {
    let t = t.max(0.0);
    if keys.is_empty() {
        keys.push(SpeedKeyframe {
            t: RationalTime::ZERO,
            speed,
            ease,
        });
        return;
    }
    let last_t = keys.last().expect("keys").t.seconds();
    if t - last_t <= 1e-6 {
        let last = keys.last_mut().expect("keys");
        last.speed = speed;
        last.ease = ease;
    } else {
        keys.push(SpeedKeyframe {
            t: rational(t),
            speed,
            ease,
        });
    }
}

impl SpeedCurveStyle {
    pub fn time_map_at_output_anchor(
        &self,
        source_offset: f64,
        anchor_output: f64,
    ) -> Result<TimeMap, String> {
        if !source_offset.is_finite()
            || !anchor_output.is_finite()
            || source_offset <= 0.0
            || anchor_output <= 0.0
        {
            return Err("style anchor and source offset must be positive finite numbers".into());
        }
        let anchor = rational(anchor_output).seconds();
        let consumption = |approach_speed: f64| {
            let mut curve = *self;
            curve.approach_speed = approach_speed;
            curve.time_map_at_anchor(anchor).map_output_time(anchor)
        };
        let at_one = consumption(1.0);
        let at_two = consumption(2.0);
        let coefficient = at_two - at_one;
        let constant = at_one - coefficient;
        if !coefficient.is_finite() || coefficient <= 1.0e-9 {
            return Err("style curve has no adjustable approach section".into());
        }
        let approach_speed = (source_offset - constant) / coefficient;
        if !approach_speed.is_finite() || !(0.05..=10.0).contains(&approach_speed) {
            return Err(format!(
                "approach speed would be {approach_speed:.3}x, outside the 0.05x..10.0x range"
            ));
        }
        let mut curve = *self;
        curve.approach_speed = approach_speed;
        let map = curve.time_map_at_anchor(anchor);
        let consumed = map.map_output_time(anchor);
        if (consumed - source_offset).abs() > 2.0e-5 {
            return Err(format!(
                "style anchor is still {:.1}ms away from the event",
                (consumed - source_offset) * 1000.0
            ));
        }
        Ok(map)
    }

    pub fn aligned_time_map(&self, source_offset: f64, initial_anchor_output: f64) -> TimeMap {
        if !source_offset.is_finite() || source_offset <= 0.0 {
            return self.time_map_at_anchor(initial_anchor_output.max(0.0));
        }
        let shape = self.brake_seconds + self.hold_seconds + self.release_seconds;
        let mut lo = 0.0;
        let mut hi = (initial_anchor_output + shape + 4.0)
            .max(source_offset / 0.05 + shape + 1.0)
            .max(1.0);
        let error = |anchor: f64| self.time_map_at_anchor(anchor).invert(source_offset) - anchor;
        let mut err_hi = error(hi);
        let mut expand = 0;
        while error(lo) > 0.0 && err_hi > 0.0 && expand < 8 {
            hi *= 2.0;
            err_hi = error(hi);
            expand += 1;
        }
        if error(lo) > 0.0 && err_hi > 0.0 {
            return self.time_map_at_anchor(initial_anchor_output.max(0.0));
        }
        for _ in 0..64 {
            let mid = (lo + hi) * 0.5;
            if error(mid) > 0.0 {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        self.time_map_at_anchor((lo + hi) * 0.5)
    }

    fn time_map_at_anchor(&self, anchor: f64) -> TimeMap {
        let anchor = anchor.max(0.0);
        let brake_start = (anchor - self.brake_seconds).max(0.0);
        let hold_end = anchor + self.hold_seconds;
        let release_end = hold_end + self.release_seconds;
        let mut keys = Vec::new();
        push_key(&mut keys, 0.0, self.approach_speed, Ease::Linear);
        if brake_start > 0.0 {
            push_key(&mut keys, brake_start, self.approach_speed, self.brake_ease);
        } else if let Some(first) = keys.first_mut() {
            first.ease = self.brake_ease;
        }
        push_key(&mut keys, anchor, self.slow_speed, Ease::Hold);
        push_key(&mut keys, hold_end, self.slow_speed, self.release_ease);
        push_key(&mut keys, release_end, self.exit_speed, Ease::Linear);
        TimeMap {
            keyframes: keys,
            output_offset: RationalTime::ZERO,
        }
    }
}

impl ImpactStyle {
    pub(crate) fn effect_at(&self, at: f64, budget: GradeEffectBudget) -> Effect {
        let shake = (self.shake * budget.shake).clamp(0.0, 4.0);
        Effect::Impact {
            at: rational(at.max(0.0)),
            punch: (self.punch * budget.punch).clamp(0.0, 4.0),
            punch_kind: self.punch_kind,
            shake,
            shake_params: (shake > 0.0).then_some(self.shake_params.unwrap_or_default()),
            flash: (self.flash * budget.flash).clamp(0.0, 4.0),
            intensity: (self.intensity * budget.intensity).clamp(0.0, 1.0),
            radial_blur: (self.radial_blur * budget.radial_blur).clamp(0.0, 4.0),
            chromatic_aberration: (self.chromatic_aberration * budget.chromatic_aberration)
                .clamp(0.0, 4.0),
        }
    }
}

pub enum StyleTarget {
    Clip {
        clip_id: String,
        anchor_source_time: f64,
        grade: KillGrade,
    },
    Kill {
        source_id: String,
        source_time: f64,
        pre_seconds: f64,
        post_seconds: f64,
        grade: KillGrade,
        create_if_missing: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StyleApplication {
    pub clip_id: String,
    pub clip_index: usize,
    pub effect_index: usize,
    pub grade: KillGrade,
    pub event_output_time: f64,
    pub created_clip: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sfx_event_id: Option<String>,
    #[serde(default)]
    pub transition_written: bool,
    pub density: EffectDensity,
}

fn effect_time(effect: &Effect) -> f64 {
    let Effect::Impact { at, .. } = effect;
    at.seconds()
}

fn apply_to_clip(
    clip: &mut Clip,
    style: &HighlightStyle,
    source_time: f64,
    grade: KillGrade,
) -> Result<(usize, f64), StyleError> {
    let rel = source_time - clip.source_range.start.seconds();
    if rel < -1e-7 || rel > clip.source_range.duration.seconds() + 1e-7 {
        return Err(StyleError::Apply(format!(
            "event time {source_time:.3}s is outside clip '{}'",
            clip.id
        )));
    }
    let rel = rel.clamp(0.0, clip.source_range.duration.seconds());
    let initial_anchor = clip.time_map.invert(rel);
    clip.time_map = style
        .speed_curve
        .time_map_at_output_anchor(rel, initial_anchor)
        .map_err(StyleError::Apply)?;
    clip.frame_synthesis = style.frame_synthesis.clone();
    let budget = style.effect_budget.grade(grade);
    clip.lut = style.lut.as_ref().and_then(|lut| {
        let intensity = (lut.intensity * budget.lut).clamp(0.0, 1.0);
        (intensity > 0.0).then(|| Lut {
            path: lut.path.clone(),
            intensity,
        })
    });
    let event_output = clip.time_map.invert(rel);
    let effect = style.impact.effect_at(event_output, budget);
    let existing = clip
        .effects
        .iter()
        .position(|effect| (effect_time(effect) - event_output).abs() <= UPSERT_TOLERANCE_SECONDS);
    let effect_index = if let Some(index) = existing {
        clip.effects[index] = effect;
        index
    } else {
        let index = clip
            .effects
            .partition_point(|effect| effect_time(effect) < event_output);
        clip.effects.insert(index, effect);
        index
    };
    Ok((effect_index, event_output))
}

fn contains_source_time(clip: &Clip, source_id: &str, source_time: f64) -> bool {
    clip.source_id == source_id
        && source_time >= clip.source_range.start.seconds() - 1e-7
        && source_time <= clip.source_range.end_seconds() + 1e-7
}

fn unique_clip_id(clips: &[Clip]) -> String {
    let mut index = clips.len() + 1;
    loop {
        let id = format!("style-clip-{index}");
        if !clips.iter().any(|clip| clip.id == id) {
            return id;
        }
        index += 1;
    }
}

fn stable_style_event_id(style_id: &str, clip_id: &str, source_time: f64) -> String {
    let sanitize = |value: &str| {
        value
            .chars()
            .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
            .collect::<String>()
    };
    format!(
        "sfx-{}-{}-{}",
        sanitize(style_id),
        sanitize(clip_id),
        (source_time * 1000.0).round() as i64
    )
}

fn upsert_style_transition(edit: &mut EditList, style: &HighlightStyle, clip_id: &str) -> bool {
    let Some(template) = &style.transition_out else {
        return false;
    };
    let edge = TransitionEdge {
        after_clip_id: clip_id.to_string(),
        kind: template.kind,
        duration: template.duration,
        punch: template.punch,
        shake: template.shake,
        shake_params: template.shake_params,
        flash: template.flash,
        intensity: template.intensity,
        radial_blur: template.radial_blur,
        chromatic_aberration: template.chromatic_aberration,
        segment_progress: None,
    };
    if let Some(existing) = edit
        .transitions
        .iter_mut()
        .find(|transition| transition.after_clip_id == clip_id)
    {
        *existing = edge;
    } else {
        edit.transitions.push(edge);
    }
    true
}

pub fn apply_style_to_editlist(
    edit: &mut EditList,
    style: &HighlightStyle,
    target: StyleTarget,
) -> Result<StyleApplication, StyleError> {
    let report = validate_style_library(&HighlightStyleLibrary {
        schema_version: STYLE_SCHEMA_VERSION,
        styles: vec![style.clone()],
    });
    if !report.errors.is_empty() {
        return Err(StyleError::Validation(format_issues(&report.errors)));
    }
    let Some(track) = edit.tracks.first_mut() else {
        return Err(StyleError::Apply("EditList has no video track".into()));
    };
    let (clip_index, source_time, grade, created_clip) = match target {
        StyleTarget::Clip {
            clip_id,
            anchor_source_time,
            grade,
        } => {
            let index = track
                .clips
                .iter()
                .position(|clip| clip.id == clip_id)
                .ok_or_else(|| StyleError::Apply(format!("unknown clip id '{clip_id}'")))?;
            (index, anchor_source_time, grade, false)
        }
        StyleTarget::Kill {
            source_id,
            source_time,
            pre_seconds,
            post_seconds,
            grade,
            create_if_missing,
        } => {
            let source = edit
                .sources
                .iter()
                .find(|source| source.id == source_id)
                .cloned()
                .ok_or_else(|| StyleError::Apply(format!("unknown source id '{source_id}'")))?;
            if !(0.0..=source.duration.seconds()).contains(&source_time) {
                return Err(StyleError::Apply("kill time is outside the source".into()));
            }
            if let Some(index) = track
                .clips
                .iter()
                .position(|clip| contains_source_time(clip, &source_id, source_time))
            {
                (index, source_time, grade, false)
            } else {
                if !create_if_missing {
                    return Err(StyleError::Apply(
                        "kill is not inside an existing clip".into(),
                    ));
                }
                let start = (source_time - pre_seconds.max(0.0)).clamp(0.0, source_time);
                let end = (source_time + post_seconds.max(0.0))
                    .clamp(source_time, source.duration.seconds());
                if end - start < 0.1 {
                    return Err(StyleError::Apply(
                        "cannot create a clip at the source boundary".into(),
                    ));
                }
                track.clips.push(Clip {
                    id: unique_clip_id(&track.clips),
                    source_id: source_id.clone(),
                    source_range: TimeRange {
                        start: rational(start),
                        duration: rational(end - start),
                    },
                    time_map: TimeMap::constant(1.0),
                    frame_synthesis: FrameSynthesis::Blend2,
                    effects: Vec::new(),
                    interpolate: None,
                    lut: None,
                    analysis_ref: None,
                });
                (track.clips.len() - 1, source_time, grade, true)
            }
        }
    };
    let clip = track
        .clips
        .get_mut(clip_index)
        .ok_or_else(|| StyleError::Apply("clip index disappeared".into()))?;
    let clip_id = clip.id.clone();
    let (effect_index, event_output_time) = apply_to_clip(clip, style, source_time, grade)?;
    let transition_written = upsert_style_transition(edit, style, &clip_id);
    let sfx_event_id = style.sfx.map(|sfx| {
        let mut clip_start = 0.0;
        for (index, prior_clip) in edit.tracks[0].clips.iter().enumerate() {
            if index >= clip_index {
                break;
            }
            clip_start += prior_clip
                .time_map
                .output_duration_for_source_duration(prior_clip.source_range.duration.seconds());
            if let Some(transition) = edit
                .transitions
                .iter()
                .find(|transition| transition.after_clip_id == prior_clip.id)
            {
                clip_start -= transition.duration.seconds();
            }
        }
        let id = stable_style_event_id(&style.id, &clip_id, source_time);
        let at = (clip_start + event_output_time + sfx.offset_seconds).max(0.0);
        let event = SfxEvent {
            id: id.clone(),
            at: RationalTime::new((at * 1_000_000.0).round() as i64, 1_000_000),
            kind: sfx.kind,
            gain: sfx.gain,
            duration: sfx.duration,
        };
        if let Some(existing) = edit.sfx_events.iter_mut().find(|event| event.id == id) {
            *existing = event;
        } else {
            edit.sfx_events.push(event);
        }
        id
    });
    let density = effect_density(edit);
    Ok(StyleApplication {
        clip_id,
        clip_index,
        effect_index,
        grade,
        event_output_time,
        created_clip,
        sfx_event_id,
        transition_written,
        density,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        AudioPolicy, Codec, ColorSpace, EncoderKind, OutputSettings, Project, RationalRate,
        SCHEMA_VERSION, Source, SourceType, Track, TrackKind,
    };

    fn test_edit() -> EditList {
        EditList {
            schema_version: SCHEMA_VERSION,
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
                audio_policy: AudioPolicy::Mute,
                lut: None,
            },
            sources: vec![Source {
                id: "s".into(),
                path: "s.mp4".into(),
                fps: 240.0,
                width: 1920,
                height: 1080,
                duration: RationalTime::new(10, 1),
                color_space: ColorSpace::Bt709Limited,
                source_type: SourceType::ReplayPov,
            }],
            markers: Vec::new(),
            tracks: vec![Track {
                id: "v".into(),
                kind: TrackKind::Video,
                clips: vec![],
            }],
            audio_tracks: Vec::new(),
            transitions: Vec::new(),
            sfx_events: Vec::new(),
            delivery: None,
            smart_render: None,
        }
    }

    #[test]
    fn builtin_library_has_six_valid_styles() {
        let library = builtin_style_library();
        assert_eq!(library.styles.len(), 6);
        assert!(validate_style_library(&library).errors.is_empty());
        for id in [
            "clean-impact",
            "frost-velocity",
            "cinematic-push",
            "final-flash",
            "radial-drop",
            "cross-impact",
        ] {
            assert!(library.style(id).is_some(), "missing {id}");
        }
    }

    #[test]
    fn applying_to_kill_creates_clip_curve_lut_and_budgeted_impact() {
        let mut style = builtin_style_library()
            .style("final-flash")
            .unwrap()
            .clone();
        style.lut = Some(Lut {
            path: "luts/test.cube".into(),
            intensity: 0.6,
        });
        let mut edit = test_edit();
        let application = apply_style_to_editlist(
            &mut edit,
            &style,
            StyleTarget::Kill {
                source_id: "s".into(),
                source_time: 5.0,
                pre_seconds: 3.0,
                post_seconds: 2.0,
                grade: KillGrade::Final,
                create_if_missing: true,
            },
        )
        .expect("apply");
        assert!(application.created_clip);
        let clip = &edit.tracks[0].clips[0];
        assert_eq!(clip.effects.len(), 1);
        let Effect::Impact {
            shake, flash, at, ..
        } = &clip.effects[0];
        assert!(*shake > 0.0);
        assert!(*flash > 0.0);
        let rel = 5.0 - clip.source_range.start.seconds();
        let actual = clip.time_map.invert(rel);
        assert!((actual - at.seconds()).abs() < 1e-6);
        let slow_key = clip
            .time_map
            .keyframes
            .iter()
            .find(|key| (key.speed - style.speed_curve.slow_speed).abs() < 1e-9)
            .expect("slow key");
        assert!(
            (actual - slow_key.t.seconds()).abs() < 0.03,
            "event output {actual}, slow key {:.3}",
            slow_key.t.seconds()
        );
        assert!(clip.lut.is_some());
        assert!(application.density.effects_per_10_seconds > 0.0);
        assert!(crate::validate_editlist(&edit).errors.is_empty());
    }

    #[test]
    fn applying_twice_replaces_nearby_impact_instead_of_duplicating() {
        let style = builtin_style_library()
            .style("frost-velocity")
            .unwrap()
            .clone();
        let mut edit = test_edit();
        for _ in 0..2 {
            apply_style_to_editlist(
                &mut edit,
                &style,
                StyleTarget::Kill {
                    source_id: "s".into(),
                    source_time: 5.0,
                    pre_seconds: 3.0,
                    post_seconds: 2.0,
                    grade: KillGrade::Normal,
                    create_if_missing: true,
                },
            )
            .expect("apply");
        }
        assert_eq!(edit.tracks[0].clips.len(), 1);
        assert_eq!(edit.tracks[0].clips[0].effects.len(), 1);
    }

    #[test]
    fn style_application_and_beat_alignment_commute_at_the_kill_instant() {
        let style = builtin_style_library()
            .style("frost-velocity")
            .unwrap()
            .clone();
        let target_output = 4.0;
        let make_target = || StyleTarget::Kill {
            source_id: "s".into(),
            source_time: 5.0,
            pre_seconds: 3.0,
            post_seconds: 2.0,
            grade: KillGrade::Normal,
            create_if_missing: true,
        };

        let mut style_first = test_edit();
        apply_style_to_editlist(&mut style_first, &style, make_target()).expect("style first");
        crate::align_clip_event_to_output_time(&mut style_first, 0, 5.0, target_output)
            .expect("align after style");

        let mut align_first = test_edit();
        crate::create_clip_for_event(&mut align_first, "s", 5.0, 3.0, 2.0, None, true)
            .expect("create");
        crate::align_clip_event_to_output_time(&mut align_first, 0, 5.0, target_output)
            .expect("align before style");
        apply_style_to_editlist(&mut align_first, &style, make_target())
            .expect("style after align");

        let a = &style_first.tracks[0].clips[0];
        let b = &align_first.tracks[0].clips[0];
        assert_eq!(a.time_map, b.time_map);
        assert_eq!(a.effects, b.effects);
        let rel = 5.0 - a.source_range.start.seconds();
        let event_output = a.time_map.invert(rel);
        assert!((event_output - target_output).abs() < 1e-6);
        let Effect::Impact { at, .. } = &a.effects[0];
        assert!((at.seconds() - target_output).abs() < 1e-6);
        let slow_key = a
            .time_map
            .keyframes
            .iter()
            .find(|key| (key.speed - style.speed_curve.slow_speed).abs() < 1e-9)
            .expect("slow key");
        assert!((slow_key.t.seconds() - target_output).abs() < 1e-6);
        assert!((slow_key.speed - style.speed_curve.slow_speed).abs() < 1e-9);
        assert!(crate::validate_editlist(&style_first).errors.is_empty());
        assert!(crate::validate_editlist(&align_first).errors.is_empty());
    }

    #[test]
    fn library_round_trips_and_relative_lut_resolves() {
        let mut library = builtin_style_library();
        library.styles[0].lut = Some(Lut {
            path: "luts/frost.cube".into(),
            intensity: 0.55,
        });
        let text = serialize_style_library(&library).expect("serialize");
        let decoded = parse_style_library(&text).expect("parse");
        assert_eq!(decoded, library);
        let resolved = resolve_style_paths(&decoded.styles[0], Some(Path::new("D:/edits/styles")));
        assert_eq!(
            resolved.lut.as_ref().unwrap().path,
            "D:/edits/styles/luts/frost.cube"
        );
    }
}
