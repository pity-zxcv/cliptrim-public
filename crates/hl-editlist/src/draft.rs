//! Automatic first-draft construction for highlight edits.
//!
//! The planner is deliberately pure: it receives the current EditList, kill-event
//! analysis summaries, beat markers, and style library, and returns a complete
//! EditList plus explainable per-candidate/per-clip metadata. GUI and MCP both
//! use this module so preview, adoption, and measurement describe the same plan.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{
    AnalysisRef, Clip, EditList, Effect, FrameSynthesis, HighlightStyle, HighlightStyleLibrary,
    KillGrade, MarkerKind, TimeMap, TimeRange, TrackKind, align_clip_event_to_output_time,
    apply_style_to_editlist, clip_output_duration, effect_density, import_beat_markers,
    rational_time, timeline_duration, validate_editlist,
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AutoDraftEvent {
    /// Stable caller-visible key. When omitted, one is derived from source/time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    pub time: f64,
    pub kind: String,
    #[serde(default)]
    pub confidence: f64,
    #[serde(default)]
    pub own_kill: bool,
    /// A user-marked kill. Manual events are trusted even when analysis confidence is low.
    #[serde(default)]
    pub manual: bool,
    /// Rejected in review. Forced keys can still re-include the event.
    #[serde(default)]
    pub rejected: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AutoDraftAnalysis {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_id: Option<String>,
    pub media_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub analysis_path: Option<String>,
    #[serde(default)]
    pub events: Vec<AutoDraftEvent>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct AutoDraftOptions {
    pub pre_seconds: f64,
    pub post_seconds: f64,
    pub cluster_gap_seconds: f64,
    pub min_confidence: f64,
    pub trim_slack_seconds: f64,
    pub beat_lookahead_seconds: f64,
    pub strong_beat_min_weight: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_effects_per_10_seconds: Option<f64>,
    /// Rotation for ordinary clips. Empty means the built-in three non-final styles.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub style_ids: Vec<String>,
    /// clusterKey -> styleId override.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub style_overrides: BTreeMap<String, String>,
    /// clusterKey -> eventKey override for the hero/anchor kill.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub hero_overrides: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub excluded_cluster_keys: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub force_event_keys: BTreeSet<String>,
    /// Maximum number of cluster clips adopted in the draft.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_clips: Option<usize>,
    /// Maximum number of cluster clips adopted from one source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_per_source: Option<usize>,
    /// Approximate output-duration budget in seconds. The planner keeps at
    /// least one clip even when that clip alone exceeds the budget.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_duration_seconds: Option<f64>,
    /// Minimum separation between adopted cluster heroes from the same source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_event_gap_seconds: Option<f64>,
    /// Prefer multi-kill clusters when budgets force a choice.
    #[serde(default)]
    pub prefer_clusters: bool,
}

impl Default for AutoDraftOptions {
    fn default() -> Self {
        Self {
            pre_seconds: 3.0,
            post_seconds: 2.0,
            cluster_gap_seconds: 3.0,
            min_confidence: 0.45,
            trim_slack_seconds: 0.35,
            beat_lookahead_seconds: 10.0,
            strong_beat_min_weight: 0.95,
            target_effects_per_10_seconds: None,
            style_ids: Vec::new(),
            style_overrides: BTreeMap::new(),
            hero_overrides: BTreeMap::new(),
            excluded_cluster_keys: BTreeSet::new(),
            force_event_keys: BTreeSet::new(),
            max_clips: None,
            max_per_source: None,
            target_duration_seconds: None,
            min_event_gap_seconds: None,
            prefer_clusters: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum AutoDraftCandidateStatus {
    AdoptedHero,
    AdoptedCluster,
    SkippedNotKill,
    SkippedNotOwn,
    SkippedLowConfidence,
    SkippedRejected,
    SkippedDuplicate,
    SkippedExcluded,
    /// A usable candidate omitted only because a duration, count, per-source,
    /// or spacing budget selected stronger candidates.
    SkippedDurationBudget,
}

impl AutoDraftCandidateStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::AdoptedHero => "adoptedHero",
            Self::AdoptedCluster => "adoptedCluster",
            Self::SkippedNotKill => "skippedNotKill",
            Self::SkippedNotOwn => "skippedNotOwn",
            Self::SkippedLowConfidence => "skippedLowConfidence",
            Self::SkippedRejected => "skippedRejected",
            Self::SkippedDuplicate => "skippedDuplicate",
            Self::SkippedExcluded => "skippedExcluded",
            Self::SkippedDurationBudget => "skippedDurationBudget",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AutoDraftCandidate {
    pub key: String,
    pub source_id: String,
    pub source_time: f64,
    pub kind: String,
    pub confidence: f64,
    pub manual: bool,
    pub status: AutoDraftCandidateStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cluster_key: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AutoDraftClipPlan {
    pub cluster_key: String,
    pub clip_id: String,
    pub source_id: String,
    pub cluster_size: usize,
    pub first_source_time: f64,
    pub last_source_time: f64,
    pub hero_source_time: f64,
    pub hero_event_key: String,
    pub hero_confidence: f64,
    pub grade: KillGrade,
    pub style_id: String,
    pub target_beat_time: f64,
    pub target_marker_kind: MarkerKind,
    pub target_marker_weight: f64,
    pub alignment_deviation_ms: f64,
    pub trim_adjust_seconds: f64,
    pub approach_speed: f64,
    pub output_start: f64,
    pub output_end: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supplementary_effect_keys: Vec<String>,
    #[serde(default)]
    pub density_thinned: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AutoDraftPlan {
    pub edit: EditList,
    pub clips: Vec<AutoDraftClipPlan>,
    pub candidates: Vec<AutoDraftCandidate>,
    pub density: crate::EffectDensity,
    pub validation: crate::ValidationReport,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Error, PartialEq)]
pub enum AutoDraftError {
    #[error("EditList has no video track")]
    MissingVideoTrack,
    #[error("no usable own-kill events were found")]
    NoUsableKills,
    #[error("no output-timeline beat markers are available")]
    NoBeatMarkers,
    #[error("invalid draft options: {0}")]
    InvalidOptions(String),
    #[error("style library is missing a usable highlight style")]
    MissingStyles,
}

#[derive(Clone, Debug)]
struct RawCandidate {
    key: String,
    source_id: String,
    time: f64,
    kind: String,
    confidence: f64,
    own_kill: bool,
    manual: bool,
    rejected: bool,
    analysis_path: Option<String>,
}

#[derive(Clone, Debug)]
struct EligibleEvent {
    candidate_index: usize,
    key: String,
    time: f64,
    confidence: f64,
    manual: bool,
    analysis_path: Option<String>,
}

#[derive(Clone, Debug)]
struct Cluster {
    key: String,
    source_id: String,
    events: Vec<EligibleEvent>,
    first: f64,
    last: f64,
    hero_index: usize,
}

#[derive(Clone, Debug)]
struct TrialChoice {
    edit: EditList,
    clip_id: String,
    target_time: f64,
    target_kind: MarkerKind,
    target_weight: f64,
    alignment_deviation_ms: f64,
    trim_adjust: f64,
    approach_speed: f64,
    score: f64,
}

fn is_kill_kind(kind: &str) -> bool {
    kind.to_ascii_lowercase().contains("kill")
}

fn normalize_path(path: &str) -> String {
    let path = path.replace('\\', "/");
    path.strip_prefix("//?/")
        .unwrap_or(&path)
        .trim_end_matches('/')
        .to_ascii_lowercase()
}

fn event_key(source_id: &str, time: f64) -> String {
    format!("{}:{}ms", source_id, (time * 1000.0).round() as i64)
}

fn cluster_key(source_id: &str, first: f64, last: f64) -> String {
    format!(
        "{}:{}-{}ms",
        source_id,
        (first * 1000.0).round() as i64,
        (last * 1000.0).round() as i64
    )
}

fn next_clip_id(edit: &EditList) -> String {
    let next = edit
        .tracks
        .iter()
        .filter(|track| track.kind == TrackKind::Video)
        .flat_map(|track| track.clips.iter().map(|clip| clip.id.as_str()))
        .filter_map(|id| id.strip_prefix("clip-")?.parse::<u32>().ok())
        .max()
        .unwrap_or(0)
        + 1;
    format!("clip-{next}")
}

fn video_track_mut(edit: &mut EditList) -> Result<&mut crate::Track, AutoDraftError> {
    edit.tracks
        .iter_mut()
        .find(|track| track.kind == TrackKind::Video)
        .ok_or(AutoDraftError::MissingVideoTrack)
}

fn source_for_analysis<'a>(
    edit: &'a EditList,
    analysis: &AutoDraftAnalysis,
) -> Option<&'a crate::Source> {
    if let Some(source_id) = &analysis.source_id
        && let Some(source) = edit.sources.iter().find(|source| &source.id == source_id)
    {
        return Some(source);
    }
    let media = normalize_path(&analysis.media_path);
    edit.sources
        .iter()
        .find(|source| normalize_path(&source.path) == media)
}

fn push_cluster_clip(
    edit: &mut EditList,
    cluster: &Cluster,
    start: f64,
    end: f64,
) -> Result<String, AutoDraftError> {
    let id = next_clip_id(edit);
    let analysis_path = cluster
        .events
        .get(cluster.hero_index)
        .and_then(|event| event.analysis_path.clone());
    video_track_mut(edit)?.clips.push(Clip {
        id: id.clone(),
        source_id: cluster.source_id.clone(),
        source_range: TimeRange {
            start: rational_time(start),
            duration: rational_time((end - start).max(0.1)),
        },
        time_map: TimeMap::constant(1.0),
        frame_synthesis: FrameSynthesis::Blend2,
        effects: Vec::new(),
        interpolate: None,
        lut: None,
        analysis_ref: analysis_path
            .filter(|path| !path.trim().is_empty())
            .map(|path| AnalysisRef {
                path: path.replace('\\', "/"),
            }),
    });
    Ok(id)
}

fn find_clip_index(edit: &EditList, clip_id: &str) -> Option<usize> {
    edit.tracks
        .iter()
        .find(|track| track.kind == TrackKind::Video)?
        .clips
        .iter()
        .position(|clip| clip.id == clip_id)
}

fn choose_style<'a>(
    library: &'a HighlightStyleLibrary,
    options: &AutoDraftOptions,
    cluster: &Cluster,
    index: usize,
    total: usize,
    previous_style: Option<&str>,
    used_final_for_cluster: bool,
) -> Option<&'a HighlightStyle> {
    if let Some(override_id) = options.style_overrides.get(&cluster.key) {
        return library.styles.iter().find(|style| &style.id == override_id);
    }
    let find = |id: &str| library.styles.iter().find(|style| style.id == id);
    let multi_or_terminal = cluster.events.len() >= 2 || (total > 1 && index + 1 == total);
    if multi_or_terminal
        && !used_final_for_cluster
        && let Some(style) = find("final-flash")
    {
        return Some(style);
    }
    let rotation = if options.style_ids.is_empty() {
        vec!["frost-velocity", "clean-impact", "cinematic-push"]
    } else {
        options.style_ids.iter().map(String::as_str).collect()
    };
    if rotation.is_empty() {
        return library.styles.first();
    }
    let mut style = find(rotation[index % rotation.len()]);
    if style.is_none() {
        style = library.styles.first();
    }
    if let (Some(previous), Some(candidate)) = (previous_style, style)
        && candidate.id == previous
        && rotation.len() > 1
    {
        let shifted = find(rotation[(index + 1) % rotation.len()]);
        if let Some(shifted) = shifted {
            return Some(shifted);
        }
    }
    style
}

fn target_density(used_styles: &[&HighlightStyle], options: &AutoDraftOptions) -> f64 {
    if let Some(target) = options.target_effects_per_10_seconds {
        return target;
    }
    let minimum = used_styles
        .iter()
        .map(|style| style.effect_budget.target_effects_per_10_seconds)
        .filter(|target| target.is_finite() && *target > 0.0)
        .fold(f64::INFINITY, f64::min);
    if minimum.is_finite() {
        minimum.clamp(0.5, 20.0)
    } else {
        2.0
    }
}

fn insert_light_effect(clip: &mut Clip, style: &HighlightStyle, source_time: f64) -> Option<f64> {
    let rel = source_time - clip.source_range.start.seconds();
    if rel <= 0.0 || rel >= clip.source_range.duration.seconds() {
        return None;
    }
    let at = clip.time_map.invert(rel);
    if !at.is_finite() || at < 0.0 {
        return None;
    }
    let mut budget = style.effect_budget.grade(KillGrade::Normal);
    budget.punch *= 0.65;
    budget.shake *= 0.5;
    budget.flash *= 0.35;
    budget.intensity *= 0.65;
    let effect = style.impact.effect_at(at, budget);
    let effect_at = match effect {
        Effect::Impact { at, .. } => at.seconds(),
    };
    let position = clip.effects.partition_point(|existing| match existing {
        Effect::Impact { at, .. } => at.seconds() < effect_at,
    });
    clip.effects.insert(position, effect);
    Some(effect_at)
}

fn remove_effect_near(clip: &mut Clip, output_time: f64) -> bool {
    let Some((index, _)) = clip
        .effects
        .iter()
        .enumerate()
        .map(|(index, effect)| match effect {
            Effect::Impact { at, .. } => (index, (at.seconds() - output_time).abs()),
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
    else {
        return false;
    };
    clip.effects.remove(index);
    true
}

fn effect_is_strong_flash(effect: &Effect) -> bool {
    match effect {
        Effect::Impact {
            flash, intensity, ..
        } => flash * intensity > 0.2,
    }
}

fn enforce_effect_budget(
    edit: &mut EditList,
    plans: &mut [AutoDraftClipPlan],
    target: f64,
    warnings: &mut Vec<String>,
) {
    if !target.is_finite() || target <= 0.0 {
        return;
    }
    for _ in 0..128 {
        let density = effect_density(edit);
        if density.duration_seconds <= 0.0 || density.effects_per_10_seconds <= target + 1e-9 {
            return;
        }
        let mut removed = false;
        // First thin the light front-kill impacts, preferring strong flashes because
        // those dominate the perceived density in a multi-kill cluster.
        for plan_index in (0..plans.len()).rev() {
            if plans[plan_index].supplementary_effect_keys.is_empty() {
                continue;
            }
            let clip_id = plans[plan_index].clip_id.clone();
            let hero_source_time = plans[plan_index].hero_source_time;
            let Some(track) = edit
                .tracks
                .iter_mut()
                .find(|track| track.kind == TrackKind::Video)
            else {
                break;
            };
            let Some(clip) = track.clips.iter_mut().find(|clip| clip.id == clip_id) else {
                continue;
            };
            let rel = hero_source_time - clip.source_range.start.seconds();
            let hero_output = clip.time_map.invert(rel);
            let removable = clip
                .effects
                .iter()
                .enumerate()
                .filter(|(_, effect)| match effect {
                    Effect::Impact { at, .. } => (at.seconds() - hero_output).abs() > 0.02,
                })
                .max_by_key(|(_, effect)| {
                    let strong = if effect_is_strong_flash(effect) { 1 } else { 0 };
                    let time = match effect {
                        Effect::Impact { at, .. } => at.seconds(),
                    };
                    (strong, (time * 1000.0).round() as i64)
                })
                .map(|(index, _)| index);
            if let Some(index) = removable {
                clip.effects.remove(index);
                plans[plan_index].supplementary_effect_keys.pop();
                plans[plan_index].density_thinned = true;
                removed = true;
                break;
            }
        }
        if removed {
            continue;
        }
        // If hero impacts alone exceed the budget, thin the least important hero
        // accent as a last resort. Final accents are the most protected, but the
        // explicit density budget takes precedence over keeping every impact.
        let grade_rank = |grade: KillGrade| match grade {
            KillGrade::Normal => 0,
            KillGrade::Multi => 1,
            KillGrade::Clutch => 2,
            KillGrade::Final => 3,
        };
        let clip_has_effects = |clip_id: &str| {
            edit.tracks
                .iter()
                .find(|track| track.kind == TrackKind::Video)
                .and_then(|track| track.clips.iter().find(|clip| clip.id == clip_id))
                .is_some_and(|clip| !clip.effects.is_empty())
        };
        let candidate = plans
            .iter()
            .enumerate()
            .filter(|(_, plan)| clip_has_effects(&plan.clip_id))
            .min_by(|a, b| {
                grade_rank(a.1.grade)
                    .cmp(&grade_rank(b.1.grade))
                    .then_with(|| a.1.hero_confidence.total_cmp(&b.1.hero_confidence))
                    .then_with(|| a.1.output_start.total_cmp(&b.1.output_start))
            })
            .map(|(index, _)| index);
        if let Some(plan_index) = candidate {
            let clip_id = plans[plan_index].clip_id.clone();
            let hero_source_time = plans[plan_index].hero_source_time;
            let mut did_remove = false;
            if let Some(track) = edit
                .tracks
                .iter_mut()
                .find(|track| track.kind == TrackKind::Video)
                && let Some(clip) = track.clips.iter_mut().find(|clip| clip.id == clip_id)
            {
                let rel = hero_source_time - clip.source_range.start.seconds();
                let hero_output = clip.time_map.invert(rel);
                did_remove = remove_effect_near(clip, hero_output);
            }
            if did_remove {
                plans[plan_index].density_thinned = true;
                continue;
            }
        }
        warnings.push(format!(
            "effect density {:.2}/10s remains above target {:.2}/10s; no removable impacts remain",
            density.effects_per_10_seconds, target
        ));
        return;
    }
    warnings.push(format!(
        "effect density thinning stopped before reaching target {:.2}/10s",
        target
    ));
}

fn cluster_priority(cluster: &Cluster, prefer_clusters: bool) -> f64 {
    let hero = cluster
        .events
        .get(cluster.hero_index)
        .or_else(|| cluster.events.last());
    let confidence = hero.map(|event| event.confidence).unwrap_or(0.0);
    let manual_bonus = if hero.is_some_and(|event| event.manual) {
        0.2
    } else {
        0.0
    };
    let multi_bonus =
        cluster.events.len().saturating_sub(1) as f64 * if prefer_clusters { 0.35 } else { 0.08 };
    confidence + manual_bonus + multi_bonus
}

fn estimated_cluster_output_seconds(cluster: &Cluster, options: &AutoDraftOptions) -> f64 {
    (cluster.last - cluster.first).max(0.0) + options.pre_seconds + options.post_seconds
        - options.trim_slack_seconds.min(0.2)
}

fn select_budgeted_clusters(
    clusters: Vec<Cluster>,
    options: &AutoDraftOptions,
    candidates: &mut [AutoDraftCandidate],
) -> Vec<Cluster> {
    let min_gap = options.min_event_gap_seconds.unwrap_or(0.0);
    let has_budget = options.max_clips.is_some()
        || options.max_per_source.is_some()
        || options.target_duration_seconds.is_some()
        || min_gap > 0.0;
    if !has_budget {
        return clusters;
    }
    let mut order = (0..clusters.len()).collect::<Vec<_>>();
    order.sort_by(|a, b| {
        cluster_priority(&clusters[*b], options.prefer_clusters)
            .total_cmp(&cluster_priority(&clusters[*a], options.prefer_clusters))
            .then_with(|| a.cmp(b))
    });
    let mut selected = BTreeSet::new();
    let mut per_source = HashMap::<String, usize>::new();
    let mut hero_times = HashMap::<String, Vec<f64>>::new();
    let mut duration_total = 0.0;
    for index in order {
        let cluster = &clusters[index];
        if selected.len() >= options.max_clips.unwrap_or(usize::MAX)
            || per_source.get(&cluster.source_id).copied().unwrap_or(0)
                >= options.max_per_source.unwrap_or(usize::MAX)
        {
            continue;
        }
        let hero_time = cluster
            .events
            .get(cluster.hero_index)
            .map(|event| event.time)
            .unwrap_or(cluster.last);
        if min_gap > 0.0
            && hero_times
                .get(&cluster.source_id)
                .is_some_and(|times| times.iter().any(|time| (time - hero_time).abs() < min_gap))
        {
            continue;
        }
        let estimated = estimated_cluster_output_seconds(cluster, options).max(0.35);
        if let Some(target) = options.target_duration_seconds
            && !selected.is_empty()
            && duration_total + estimated > target + 1e-9
        {
            continue;
        }
        selected.insert(index);
        *per_source.entry(cluster.source_id.clone()).or_insert(0) += 1;
        hero_times
            .entry(cluster.source_id.clone())
            .or_default()
            .push(hero_time);
        duration_total += estimated;
    }
    if selected.is_empty() && !clusters.is_empty() {
        selected.insert(0);
    }
    let mut kept = Vec::new();
    for (index, cluster) in clusters.into_iter().enumerate() {
        if selected.contains(&index) {
            kept.push(cluster);
        } else {
            for event in &cluster.events {
                candidates[event.candidate_index].status =
                    AutoDraftCandidateStatus::SkippedDurationBudget;
            }
        }
    }
    kept
}

/// Build a complete first draft from analyzed own-kill candidates.
///
/// The function replaces only the video clip list in `base_edit`; sources,
/// project settings, audio beds, markers, LUTs, and smart-render choices are
/// preserved. Beat markers supplied in `beat_markers` are imported through the
/// same deduplicating operation used by GUI/MCP manual import.
pub fn build_auto_draft(
    base_edit: &EditList,
    analyses: &[AutoDraftAnalysis],
    beat_markers: &[(f64, MarkerKind, f64)],
    style_library: &HighlightStyleLibrary,
    options: &AutoDraftOptions,
) -> Result<AutoDraftPlan, AutoDraftError> {
    if !options.pre_seconds.is_finite()
        || !options.post_seconds.is_finite()
        || !options.cluster_gap_seconds.is_finite()
        || options.pre_seconds < options.trim_slack_seconds + 0.25
        || options.post_seconds < 0.2
        || !(1.5..=4.0).contains(&options.cluster_gap_seconds)
        || !(0.0..=1.0).contains(&options.min_confidence)
        || !(0.0..=0.75).contains(&options.trim_slack_seconds)
    {
        return Err(AutoDraftError::InvalidOptions(
            "pre/post, cluster gap, confidence, and trim slack are outside supported ranges".into(),
        ));
    }
    if options.max_clips == Some(0)
        || options.max_per_source == Some(0)
        || options
            .target_duration_seconds
            .is_some_and(|value| !value.is_finite() || value <= 0.0)
        || options
            .min_event_gap_seconds
            .is_some_and(|value| !value.is_finite() || !(0.0..=60.0).contains(&value))
    {
        return Err(AutoDraftError::InvalidOptions(
            "maxClips/maxPerSource must be positive, targetDurationSeconds must be positive, and minEventGapSeconds must be 0..=60".into(),
        ));
    }
    if style_library.styles.is_empty() {
        return Err(AutoDraftError::MissingStyles);
    }
    let mut warnings = Vec::new();
    let mut edit = base_edit.clone();
    {
        let track = video_track_mut(&mut edit)?;
        track.clips.clear();
    }
    // クリップを全て入れ替えるので、以前の接続に紐づく遷移は持ち込まない
    // （監査 hl#15。吊るしの参照が残り検証に落ちるのを防ぐ）。
    edit.transitions.clear();
    if !beat_markers.is_empty() {
        import_beat_markers(&mut edit, beat_markers);
    }
    if edit.markers.is_empty() {
        return Err(AutoDraftError::NoBeatMarkers);
    }

    let mut raw = Vec::new();
    let mut candidates = Vec::<AutoDraftCandidate>::new();
    for analysis in analyses {
        let Some(source) = source_for_analysis(&edit, analysis) else {
            warnings.push(format!(
                "analysis for '{}' does not match an EditList source",
                analysis.media_path
            ));
            continue;
        };
        for event in &analysis.events {
            if !event.time.is_finite() || event.time < 0.0 {
                continue;
            }
            if event.time > source.duration.seconds() + 1e-6 {
                warnings.push(format!(
                    "event at {:.3}s is beyond source '{}' duration {:.3}s; skipped",
                    event.time,
                    source.id,
                    source.duration.seconds()
                ));
                continue;
            }
            let key = event
                .key
                .clone()
                .filter(|key| !key.trim().is_empty())
                .unwrap_or_else(|| event_key(&source.id, event.time));
            raw.push(RawCandidate {
                key,
                source_id: source.id.clone(),
                time: event.time,
                kind: event.kind.clone(),
                confidence: event.confidence,
                own_kill: event.own_kill,
                manual: event.manual,
                rejected: event.rejected,
                analysis_path: analysis.analysis_path.clone(),
            });
        }
    }
    raw.sort_by(|a, b| {
        a.source_id
            .cmp(&b.source_id)
            .then_with(|| a.time.total_cmp(&b.time))
            .then_with(|| a.key.cmp(&b.key))
    });

    let mut eligible = Vec::<(String, EligibleEvent)>::new();
    for item in raw {
        let forced = options.force_event_keys.contains(&item.key);
        let status = if !is_kill_kind(&item.kind) {
            Some(AutoDraftCandidateStatus::SkippedNotKill)
        } else if item.rejected && !forced {
            Some(AutoDraftCandidateStatus::SkippedRejected)
        } else if !item.own_kill && !item.manual && !forced {
            Some(AutoDraftCandidateStatus::SkippedNotOwn)
        } else if item.confidence < options.min_confidence && !item.manual && !forced {
            Some(AutoDraftCandidateStatus::SkippedLowConfidence)
        } else {
            None
        };
        let candidate_index = candidates.len();
        candidates.push(AutoDraftCandidate {
            key: item.key.clone(),
            source_id: item.source_id.clone(),
            source_time: item.time,
            kind: item.kind.clone(),
            confidence: item.confidence,
            manual: item.manual,
            status: status.unwrap_or(AutoDraftCandidateStatus::AdoptedCluster),
            cluster_key: None,
        });
        if status.is_none() {
            eligible.push((
                item.source_id.clone(),
                EligibleEvent {
                    candidate_index,
                    key: item.key,
                    time: item.time,
                    confidence: item.confidence,
                    manual: item.manual,
                    analysis_path: item.analysis_path,
                },
            ));
        }
    }

    // Deduplicate near-identical detections before clustering. A manual or
    // higher-confidence event wins; ties keep the later kill because chained
    // kill feedback usually means the later one is the real event.
    let mut deduped = Vec::<(String, EligibleEvent)>::new();
    for (source_id, event) in eligible {
        if let Some((last_source, last_event)) = deduped.last_mut()
            && *last_source == source_id
            && (event.time - last_event.time).abs() <= 0.25
        {
            let replace = event.manual && !last_event.manual
                || (event.manual == last_event.manual && event.confidence >= last_event.confidence);
            if replace {
                candidates[last_event.candidate_index].status =
                    AutoDraftCandidateStatus::SkippedDuplicate;
                *last_event = event;
            } else {
                candidates[event.candidate_index].status =
                    AutoDraftCandidateStatus::SkippedDuplicate;
            }
            continue;
        }
        deduped.push((source_id, event));
    }

    let mut clusters = Vec::<Cluster>::new();
    for (source_id, event) in deduped {
        let start_new = clusters.last().is_none_or(|cluster: &Cluster| {
            cluster.source_id != source_id
                || event.time - cluster.last > options.cluster_gap_seconds
        });
        if start_new {
            clusters.push(Cluster {
                key: String::new(),
                source_id: source_id.clone(),
                events: vec![event.clone()],
                first: event.time,
                last: event.time,
                hero_index: 0,
            });
        } else if let Some(cluster) = clusters.last_mut() {
            cluster.events.push(event.clone());
            cluster.last = event.time;
        }
    }
    for cluster in &mut clusters {
        cluster.key = cluster_key(&cluster.source_id, cluster.first, cluster.last);
        let last_index = cluster.events.len().saturating_sub(1);
        let best_index = cluster
            .events
            .iter()
            .enumerate()
            .max_by(|a, b| {
                let manual_a = if a.1.manual { 0.2 } else { 0.0 };
                let manual_b = if b.1.manual { 0.2 } else { 0.0 };
                (a.1.confidence + manual_a)
                    .total_cmp(&(b.1.confidence + manual_b))
                    .then_with(|| a.1.time.total_cmp(&b.1.time))
            })
            .map(|(index, _)| index)
            .unwrap_or(last_index);
        // The last kill is the hero by default. An earlier detection only takes
        // over when its evidence is clearly stronger, which keeps multi-kill
        // sequences anchored on the final elimination in ordinary cases.
        cluster.hero_index = if cluster.events[best_index].confidence
            > cluster.events[last_index].confidence + 0.15
        {
            best_index
        } else {
            last_index
        };
        if let Some(override_key) = options.hero_overrides.get(&cluster.key)
            && let Some(index) = cluster
                .events
                .iter()
                .position(|event| &event.key == override_key)
        {
            cluster.hero_index = index;
        }
        for event in &cluster.events {
            candidates[event.candidate_index].cluster_key = Some(cluster.key.clone());
        }
    }

    let mut active_clusters = Vec::new();
    for cluster in clusters {
        // 強制候補（「追加」）を含むクラスタは除外を張り直さない（監査 hl#5）。
        // 除外はクラスタ単位、追加はイベント単位なので、追加がなければ除外が勝つ。
        let has_forced = cluster
            .events
            .iter()
            .any(|event| options.force_event_keys.contains(&event.key));
        if options.excluded_cluster_keys.contains(&cluster.key) && !has_forced {
            for event in &cluster.events {
                candidates[event.candidate_index].status =
                    AutoDraftCandidateStatus::SkippedExcluded;
            }
        } else {
            active_clusters.push(cluster);
        }
    }
    if active_clusters.is_empty() {
        return Err(AutoDraftError::NoUsableKills);
    }

    // Stable source order follows the EditList, then time inside a source. This
    // keeps the draft deterministic even if analysis files are passed in a
    // different order.
    let source_order = edit
        .sources
        .iter()
        .enumerate()
        .map(|(index, source)| (source.id.clone(), index))
        .collect::<HashMap<_, _>>();
    active_clusters.sort_by(|a, b| {
        source_order
            .get(&a.source_id)
            .copied()
            .unwrap_or(usize::MAX)
            .cmp(
                &source_order
                    .get(&b.source_id)
                    .copied()
                    .unwrap_or(usize::MAX),
            )
            .then_with(|| a.first.total_cmp(&b.first))
    });
    active_clusters = select_budgeted_clusters(active_clusters, options, &mut candidates);
    if active_clusters.is_empty() {
        return Err(AutoDraftError::NoUsableKills);
    }

    let mut plans = Vec::<AutoDraftClipPlan>::new();
    let mut used_styles = Vec::<&HighlightStyle>::new();
    let mut previous_style_id: Option<String> = None;
    let mut used_final_for_cluster = false;
    let total = active_clusters.len();
    for (index, cluster) in active_clusters.iter().enumerate() {
        let Some(source) = edit
            .sources
            .iter()
            .find(|source| source.id == cluster.source_id)
        else {
            continue;
        };
        let Some(style) = choose_style(
            style_library,
            options,
            cluster,
            index,
            total,
            previous_style_id.as_deref(),
            used_final_for_cluster,
        ) else {
            return Err(AutoDraftError::MissingStyles);
        };
        used_styles.push(style);
        previous_style_id = Some(style.id.clone());
        if style.id == "final-flash" && cluster.events.len() >= 2 {
            used_final_for_cluster = true;
        }
        let grade = if cluster.events.len() >= 3 {
            KillGrade::Clutch
        } else if cluster.events.len() == 2 {
            KillGrade::Multi
        } else if total > 1 && index + 1 == total {
            KillGrade::Final
        } else {
            KillGrade::Normal
        };
        let hero = &cluster.events[cluster.hero_index];
        let source_end = source.duration.seconds();
        if !source_end.is_finite() || source_end <= 0.0 {
            warnings.push(format!(
                "source '{}' has no usable duration; cluster {} was skipped",
                source.id, cluster.key
            ));
            continue;
        }
        let hero_time = hero.time.clamp(0.0, source_end);
        let base_start = (cluster.first - options.pre_seconds).clamp(0.0, hero_time);
        let base_end = (cluster.last + options.post_seconds).clamp(hero_time, source_end);
        if base_end - base_start < 0.35 {
            warnings.push(format!(
                "cluster {} is too close to the source boundary and was skipped",
                cluster.key
            ));
            continue;
        }
        let cursor = timeline_duration(&edit);
        let preferred_target = cursor + (hero.time - base_start);
        let mut markers = edit
            .markers
            .iter()
            .filter(|marker| {
                let time = marker.at.seconds();
                time >= cursor + 0.2 && time <= cursor + options.beat_lookahead_seconds
            })
            .cloned()
            .collect::<Vec<_>>();
        markers.sort_by(|a, b| {
            let strong_a =
                a.kind == MarkerKind::Downbeat || a.weight >= options.strong_beat_min_weight;
            let strong_b =
                b.kind == MarkerKind::Downbeat || b.weight >= options.strong_beat_min_weight;
            strong_b
                .cmp(&strong_a)
                .then_with(|| {
                    (a.at.seconds() - preferred_target)
                        .abs()
                        .total_cmp(&(b.at.seconds() - preferred_target).abs())
                })
                .then_with(|| a.at.seconds().total_cmp(&b.at.seconds()))
        });
        markers.truncate(12);

        let mut trim_deltas = vec![0.0];
        for step in [0.1, 0.2, 0.35] {
            if step <= options.trim_slack_seconds + 1e-9 {
                trim_deltas.push(-step);
                trim_deltas.push(step);
            }
        }
        let mut best: Option<TrialChoice> = None;
        for marker in &markers {
            for trim in &trim_deltas {
                let mut start = base_start + trim;
                let trim_lower = (base_start - options.trim_slack_seconds).max(0.0);
                let trim_upper = (base_start + options.trim_slack_seconds).min(hero.time - 0.25);
                if trim_upper < trim_lower {
                    continue;
                }
                start = start.clamp(trim_lower, trim_upper);
                let end = base_end;
                if end - start < 0.35 {
                    continue;
                }
                let mut trial = edit.clone();
                let Ok(clip_id) = push_cluster_clip(&mut trial, cluster, start, end) else {
                    continue;
                };
                if apply_style_to_editlist(
                    &mut trial,
                    style,
                    crate::StyleTarget::Clip {
                        clip_id: clip_id.clone(),
                        anchor_source_time: hero.time,
                        grade,
                    },
                )
                .is_err()
                {
                    continue;
                }
                let Some(clip_index) = find_clip_index(&trial, &clip_id) else {
                    continue;
                };
                let Ok(alignment) = align_clip_event_to_output_time(
                    &mut trial,
                    clip_index,
                    hero.time,
                    marker.at.seconds(),
                ) else {
                    continue;
                };
                let Some(track) = trial
                    .tracks
                    .iter()
                    .find(|track| track.kind == TrackKind::Video)
                else {
                    continue;
                };
                let Some(clip) = track.clips.get(clip_index) else {
                    continue;
                };
                let approach_speed = clip
                    .time_map
                    .keyframes
                    .first()
                    .map(|key| key.speed)
                    .unwrap_or(style.speed_curve.approach_speed);
                let speed_cost = (approach_speed / style.speed_curve.approach_speed.max(1e-9))
                    .abs()
                    .ln()
                    .abs();
                let strong = marker.kind == MarkerKind::Downbeat
                    || marker.weight >= options.strong_beat_min_weight;
                let strong_cost = if strong { 0.0 } else { 2.5 };
                let trim_cost = trim.abs() / options.trim_slack_seconds.max(0.1);
                let distance_cost = (marker.at.seconds() - preferred_target).abs() * 0.04;
                let score = strong_cost + speed_cost * 2.0 + trim_cost * 0.7 + distance_cost;
                let choice = TrialChoice {
                    edit: trial,
                    clip_id,
                    target_time: marker.at.seconds(),
                    target_kind: marker.kind,
                    target_weight: marker.weight,
                    alignment_deviation_ms: alignment.after_deviation_ms,
                    trim_adjust: start - base_start,
                    approach_speed,
                    score,
                };
                if best
                    .as_ref()
                    .is_none_or(|current| choice.score < current.score - 1e-9)
                {
                    best = Some(choice);
                }
            }
        }

        let chosen = if let Some(best) = best {
            best
        } else {
            // A beatless fallback is more useful than refusing to draft. Keep the
            // styled clip at its natural position and make the deviation explicit
            // in the plan metadata/warnings.
            let mut trial = edit.clone();
            let clip_id = push_cluster_clip(&mut trial, cluster, base_start, base_end)
                .map_err(|_| AutoDraftError::MissingVideoTrack)?;
            apply_style_to_editlist(
                &mut trial,
                style,
                crate::StyleTarget::Clip {
                    clip_id: clip_id.clone(),
                    anchor_source_time: hero.time,
                    grade,
                },
            )
            .map_err(|_| AutoDraftError::MissingStyles)?;
            let clip_index = find_clip_index(&trial, &clip_id).unwrap_or(0);
            let (output, approach_speed) = {
                let clip = &trial
                    .tracks
                    .iter()
                    .find(|track| track.kind == TrackKind::Video)
                    .ok_or(AutoDraftError::MissingVideoTrack)?
                    .clips[clip_index];
                (
                    cursor + clip.time_map.invert(hero.time - base_start),
                    clip.time_map
                        .keyframes
                        .first()
                        .map(|key| key.speed)
                        .unwrap_or(style.speed_curve.approach_speed),
                )
            };
            warnings.push(format!(
                "cluster {} could not align to a beat within the supported speed/trim range",
                cluster.key
            ));
            TrialChoice {
                edit: trial,
                clip_id,
                target_time: output,
                target_kind: MarkerKind::Manual,
                target_weight: 0.0,
                alignment_deviation_ms: 0.0,
                trim_adjust: 0.0,
                approach_speed,
                score: 0.0,
            }
        };

        edit = chosen.edit;
        let clip_index = find_clip_index(&edit, &chosen.clip_id).unwrap_or(0);
        let output_start = crate::clip_start_times(&edit)
            .get(clip_index)
            .copied()
            .unwrap_or(cursor);
        let clip = &edit
            .tracks
            .iter()
            .find(|track| track.kind == TrackKind::Video)
            .ok_or(AutoDraftError::MissingVideoTrack)?
            .clips[clip_index];
        let output_end = output_start + clip_output_duration(clip);
        plans.push(AutoDraftClipPlan {
            cluster_key: cluster.key.clone(),
            clip_id: chosen.clip_id,
            source_id: cluster.source_id.clone(),
            cluster_size: cluster.events.len(),
            first_source_time: cluster.first,
            last_source_time: cluster.last,
            hero_source_time: hero.time,
            hero_event_key: hero.key.clone(),
            hero_confidence: hero.confidence,
            grade,
            style_id: style.id.clone(),
            target_beat_time: chosen.target_time,
            target_marker_kind: chosen.target_kind,
            target_marker_weight: chosen.target_weight,
            alignment_deviation_ms: chosen.alignment_deviation_ms,
            trim_adjust_seconds: chosen.trim_adjust,
            approach_speed: chosen.approach_speed,
            output_start,
            output_end,
            supplementary_effect_keys: Vec::new(),
            density_thinned: false,
        });
    }

    if plans.is_empty() {
        return Err(AutoDraftError::NoUsableKills);
    }

    // Front kills inside a multi-kill cluster receive a deliberately light accent;
    // the final/hero kill keeps the strong finisher. This is the contrast the
    // draft is meant to provide without manually stacking effects.
    for cluster in &active_clusters {
        if cluster.events.len() < 2 {
            continue;
        }
        let Some(plan_index) = plans
            .iter()
            .position(|plan| plan.cluster_key == cluster.key)
        else {
            continue;
        };
        let clip_id = plans[plan_index].clip_id.clone();
        let style_id = plans[plan_index].style_id.clone();
        let Some(style) = style_library
            .styles
            .iter()
            .find(|style| style.id == style_id)
        else {
            continue;
        };
        let Some(track) = edit
            .tracks
            .iter_mut()
            .find(|track| track.kind == TrackKind::Video)
        else {
            continue;
        };
        let Some(clip) = track.clips.iter_mut().find(|clip| clip.id == clip_id) else {
            continue;
        };
        let hero_time = cluster.events[cluster.hero_index].time;
        let hero_rel = hero_time - clip.source_range.start.seconds();
        let hero_output = clip.time_map.invert(hero_rel);
        for (event_index, event) in cluster.events.iter().enumerate() {
            if event_index == cluster.hero_index {
                continue;
            }
            let rel = event.time - clip.source_range.start.seconds();
            let output = clip.time_map.invert(rel);
            if (output - hero_output).abs() < 0.45 {
                continue;
            }
            if insert_light_effect(clip, style, event.time).is_some() {
                plans[plan_index]
                    .supplementary_effect_keys
                    .push(event.key.clone());
            }
        }
    }

    for cluster in &active_clusters {
        if options.excluded_cluster_keys.contains(&cluster.key) {
            continue;
        }
        for (event_index, event) in cluster.events.iter().enumerate() {
            candidates[event.candidate_index].status = if event_index == cluster.hero_index {
                AutoDraftCandidateStatus::AdoptedHero
            } else {
                AutoDraftCandidateStatus::AdoptedCluster
            };
        }
    }

    let density_target = target_density(&used_styles, options);
    enforce_effect_budget(&mut edit, &mut plans, density_target, &mut warnings);
    let validation = validate_editlist(&edit);
    let density = effect_density(&edit);
    Ok(AutoDraftPlan {
        edit,
        clips: plans,
        candidates,
        density,
        validation,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        AudioPolicy, Codec, ColorSpace, OutputSettings, Project, RationalRate, RationalTime,
        SCHEMA_VERSION, Source, SourceType, Track, TrackKind, builtin_style_library,
    };

    fn edit(sources: &[(&str, f64)]) -> EditList {
        EditList {
            schema_version: SCHEMA_VERSION,
            project: Project {
                output: OutputSettings {
                    width: 1920,
                    height: 1080,
                    fps: RationalRate::FPS_60,
                    codec: Codec::H264,
                    bitrate: 1_000_000,
                    ..Default::default()
                },
                audio_policy: AudioPolicy::Mute,
                lut: None,
            },
            sources: sources
                .iter()
                .enumerate()
                .map(|(index, (path, duration))| Source {
                    id: format!("source-{}", index + 1),
                    path: (*path).into(),
                    fps: 240.0,
                    width: 1920,
                    height: 1080,
                    duration: RationalTime::new((*duration * 1000.0) as i64, 1000),
                    color_space: ColorSpace::Bt709Limited,
                    source_type: SourceType::ReplayPov,
                })
                .collect(),
            tracks: vec![Track {
                id: "video".into(),
                kind: TrackKind::Video,
                clips: Vec::new(),
            }],
            markers: Vec::new(),
            audio_tracks: Vec::new(),
            transitions: Vec::new(),
            sfx_events: Vec::new(),
            delivery: None,
            smart_render: None,
        }
    }

    fn analysis(media_path: &str, times: &[(f64, f64)]) -> AutoDraftAnalysis {
        AutoDraftAnalysis {
            source_id: None,
            media_path: media_path.into(),
            analysis_path: Some(format!("{media_path}.analysis.json")),
            events: times
                .iter()
                .map(|(time, confidence)| AutoDraftEvent {
                    key: None,
                    time: *time,
                    kind: "ownKillCandidate".into(),
                    confidence: *confidence,
                    own_kill: true,
                    manual: false,
                    rejected: false,
                })
                .collect(),
        }
    }

    fn beats() -> Vec<(f64, MarkerKind, f64)> {
        (0..=120)
            .map(|index| {
                let time = index as f64 * 0.5;
                let downbeat = index % 4 == 0;
                (
                    time,
                    if downbeat {
                        MarkerKind::Downbeat
                    } else {
                        MarkerKind::Snare
                    },
                    if downbeat { 1.2 } else { 0.6 },
                )
            })
            .collect()
    }

    #[test]
    fn clustered_kills_become_one_clip_with_final_kill_as_hero() {
        let base = edit(&[("a.mp4", 30.0)]);
        let analyses = [analysis("a.mp4", &[(10.0, 0.8), (11.4, 0.9), (12.4, 0.75)])];
        let plan = build_auto_draft(
            &base,
            &analyses,
            &beats(),
            &builtin_style_library(),
            &AutoDraftOptions::default(),
        )
        .expect("draft");
        assert_eq!(plan.clips.len(), 1);
        assert_eq!(plan.clips[0].cluster_size, 3);
        assert_eq!(plan.clips[0].hero_source_time, 12.4);
        assert_eq!(plan.clips[0].grade, KillGrade::Clutch);
        assert!(plan.clips[0].alignment_deviation_ms.abs() < 0.05);
        let heroes = plan
            .candidates
            .iter()
            .filter(|candidate| candidate.status == AutoDraftCandidateStatus::AdoptedHero)
            .count();
        assert_eq!(heroes, 1);
        assert!(plan.validation.errors.is_empty());
    }

    #[test]
    fn separated_sources_are_ordered_and_styles_do_not_repeat_adjacently() {
        let base = edit(&[("a.mp4", 30.0), ("b.mp4", 30.0), ("c.mp4", 30.0)]);
        let analyses = [
            analysis("c.mp4", &[(10.0, 0.8)]),
            analysis("a.mp4", &[(8.0, 0.8)]),
            analysis("b.mp4", &[(9.0, 0.8)]),
        ];
        let plan = build_auto_draft(
            &base,
            &analyses,
            &beats(),
            &builtin_style_library(),
            &AutoDraftOptions::default(),
        )
        .expect("draft");
        assert_eq!(plan.clips.len(), 3);
        assert_eq!(plan.clips[0].source_id, "source-1");
        assert_eq!(plan.clips[1].source_id, "source-2");
        assert_eq!(plan.clips[2].source_id, "source-3");
        assert_ne!(plan.clips[0].style_id, plan.clips[1].style_id);
        assert_ne!(plan.clips[1].style_id, plan.clips[2].style_id);
        for clip in &plan.clips {
            assert!(clip.alignment_deviation_ms.abs() < 0.05);
        }
    }

    #[test]
    fn excluded_clusters_are_explicit_and_forced_events_can_return() {
        let base = edit(&[("a.mp4", 30.0)]);
        let mut item = analysis("a.mp4", &[(8.0, 0.8), (20.0, 0.1)]);
        item.events[1].own_kill = false;
        let mut options = AutoDraftOptions::default();
        let first_key = event_key("source-1", 8.0);
        options
            .excluded_cluster_keys
            .insert(cluster_key("source-1", 8.0, 8.0));
        options.force_event_keys.insert(event_key("source-1", 20.0));
        let plan = build_auto_draft(&base, &[item], &beats(), &builtin_style_library(), &options)
            .expect("draft");
        assert_eq!(plan.clips.len(), 1);
        assert_eq!(plan.clips[0].hero_source_time, 20.0);
        assert!(
            plan.candidates
                .iter()
                .any(|candidate| candidate.key == first_key
                    && candidate.status == AutoDraftCandidateStatus::SkippedExcluded)
        );
    }

    #[test]
    fn forced_event_inside_excluded_cluster_reactivates_the_cluster() {
        // 「除外」したクラスタの候補を「追加」で指定し直したとき、
        // 除外指定に負けずに戻ること（監査 hl#5）。
        let base = edit(&[("a.mp4", 30.0)]);
        let analyses = [analysis("a.mp4", &[(8.0, 0.8)])];
        let mut options = AutoDraftOptions::default();
        options
            .excluded_cluster_keys
            .insert(cluster_key("source-1", 8.0, 8.0));
        options.force_event_keys.insert(event_key("source-1", 8.0));
        let plan = build_auto_draft(
            &base,
            &analyses,
            &beats(),
            &builtin_style_library(),
            &options,
        )
        .expect("forced event reactivates its cluster");
        assert_eq!(plan.clips.len(), 1);
        assert_eq!(plan.clips[0].hero_source_time, 8.0);
    }

    #[test]
    fn excluding_every_cluster_returns_no_usable_kills() {
        let base = edit(&[("a.mp4", 30.0)]);
        let analyses = [analysis("a.mp4", &[(8.0, 0.8)])];
        let mut options = AutoDraftOptions::default();
        options
            .excluded_cluster_keys
            .insert(cluster_key("source-1", 8.0, 8.0));
        let error = build_auto_draft(
            &base,
            &analyses,
            &beats(),
            &builtin_style_library(),
            &options,
        )
        .expect_err("all clusters excluded");
        assert_eq!(error, AutoDraftError::NoUsableKills);
    }

    #[test]
    fn density_budget_thins_supplementary_impacts() {
        let base = edit(&[("a.mp4", 40.0), ("b.mp4", 40.0)]);
        let analyses = [
            analysis("a.mp4", &[(8.0, 0.8), (9.0, 0.8), (10.0, 0.8)]),
            analysis("b.mp4", &[(8.0, 0.8), (9.0, 0.8), (10.0, 0.8)]),
        ];
        let options = AutoDraftOptions {
            target_effects_per_10_seconds: Some(1.0),
            ..Default::default()
        };
        let plan = build_auto_draft(
            &base,
            &analyses,
            &beats(),
            &builtin_style_library(),
            &options,
        )
        .expect("draft");
        assert!(plan.density.effects_per_10_seconds <= 1.0 + 1e-9);
        assert!(plan.clips.iter().any(|clip| clip.density_thinned));
    }

    #[test]
    fn strict_density_budget_moves_on_after_emptying_a_clip() {
        let base = edit(&[
            ("a.mp4", 30.0),
            ("b.mp4", 30.0),
            ("c.mp4", 30.0),
            ("d.mp4", 30.0),
            ("e.mp4", 30.0),
            ("f.mp4", 30.0),
        ]);
        let analyses = [
            analysis("a.mp4", &[(8.0, 0.8)]),
            analysis("b.mp4", &[(8.0, 0.8)]),
            analysis("c.mp4", &[(8.0, 0.8)]),
            analysis("d.mp4", &[(8.0, 0.8)]),
            analysis("e.mp4", &[(8.0, 0.8)]),
            analysis("f.mp4", &[(8.0, 0.8)]),
        ];
        let options = AutoDraftOptions {
            target_effects_per_10_seconds: Some(0.5),
            ..Default::default()
        };
        let plan = build_auto_draft(
            &base,
            &analyses,
            &beats(),
            &builtin_style_library(),
            &options,
        )
        .expect("draft");
        assert!(plan.density.effects_per_10_seconds <= 0.5 + 1e-9);
        assert!(plan.validation.errors.is_empty());
    }
}
