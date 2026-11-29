use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, anyhow, bail};
use hl_analysis::{AnalysisDocument, AnalysisEvent, normalized_path as normalized_media_path};
use hl_editlist::{
    AudioPolicy, AutoDraftOptions, Codec, ColorSpace, EditList, Effect, KillGrade, RationalTime,
    SourceType, effect_density, output_clip_durations as shared_output_clip_durations,
    relative_editlist_path, resolve_editlist_path, validate_editlist,
};
use rmcp::ErrorData as McpError;
use serde::{Deserialize, Serialize};

use crate::ANALYSIS_BATCH_HARD_CONCURRENCY_LIMIT;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

#[derive(Clone, Debug)]
pub(crate) struct AnalysisJobItemState {
    pub(crate) input_path: String,
    pub(crate) output_path: String,
    pub(crate) status: String,
    pub(crate) cached: Option<bool>,
    pub(crate) cache_key: Option<String>,
    pub(crate) evidence_dir: Option<String>,
    pub(crate) error: Option<Value>,
    pub(crate) analysis: Option<AnalysisDocument>,
}

#[derive(Clone, Debug)]
pub(crate) struct AnalysisJobState {
    pub(crate) total: usize,
    pub(crate) concurrency: usize,
    pub(crate) requested_concurrency: Option<usize>,
    pub(crate) items: Vec<AnalysisJobItemState>,
}

#[derive(Clone, Debug)]
pub(crate) struct AnalysisWorkItem {
    pub(crate) input_path: String,
    pub(crate) media: PathBuf,
    pub(crate) output: PathBuf,
    pub(crate) max_duration_seconds: Option<f64>,
    pub(crate) sample_fps: Option<f64>,
    pub(crate) sample_width: Option<u32>,
    pub(crate) source_type: Option<String>,
    pub(crate) use_cache: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct AnalysisRunOutcome {
    pub(crate) cached: bool,
    pub(crate) cache_key: String,
    pub(crate) output_path: PathBuf,
    pub(crate) evidence_dir: PathBuf,
    pub(crate) shared_cache_path: Option<PathBuf>,
    pub(crate) source_type: Option<String>,
    pub(crate) document: AnalysisDocument,
}

pub(crate) fn short_hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub(crate) fn hash_json(value: &impl Serialize) -> Result<String> {
    let bytes = serde_json::to_vec(value)?;
    Ok(Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

pub(crate) fn analysis_cache_metadata_path(output: &Path) -> PathBuf {
    output.with_extension("cache.json")
}

pub(crate) fn structured_error_data(
    code: &str,
    field: Option<&str>,
    message: &str,
    next: &str,
    retryable: bool,
    extra: Option<Value>,
) -> Value {
    let mut data = json!({
        "code": code,
        "field": field,
        "message": message,
        "next": next,
        "retryable": retryable,
    });
    if let Some(Value::Object(extra)) = extra {
        data.as_object_mut().unwrap().extend(extra);
    }
    data
}

pub(crate) fn invalid_input(
    field: &str,
    message: impl Into<String>,
    next: &str,
    extra: Option<Value>,
) -> McpError {
    let message = message.into();
    McpError::invalid_params(
        message.clone(),
        Some(structured_error_data(
            "invalid_input",
            Some(field),
            &message,
            next,
            false,
            extra,
        )),
    )
}

pub(crate) fn internal_error_with_context(
    error: anyhow::Error,
    code: &str,
    field: Option<&str>,
    next: &str,
) -> McpError {
    let message = format!("{error:#}");
    McpError::internal_error(
        message.clone(),
        Some(structured_error_data(
            code, field, &message, next, false, None,
        )),
    )
}

pub(crate) fn err(error: anyhow::Error) -> McpError {
    internal_error_with_context(
        error,
        "internal_error",
        None,
        "Inspect the server workspace and input files; if the same input previously worked, retry once after the current batch finishes",
    )
}

pub(crate) fn editlist_validation_error(
    field: &str,
    report: &hl_editlist::ValidationReport,
) -> McpError {
    invalid_input(
        field,
        "EditList validation failed",
        "Fix the validation errors in the EditList, or create clips/markers first when starting from an empty scaffold",
        Some(json!({
            "code": "editlist_validation_failed",
            "validation": validation_json(report),
        })),
    )
}

pub(crate) fn analysis_event_id(index: usize, event: &AnalysisEvent) -> String {
    let hash = short_hash(
        format!(
            "{}:{}:{:.6}:{:.6}",
            index, event.kind, event.time, event.confidence
        )
        .as_bytes(),
    );
    format!("event-{index:04}-{}", &hash[..8])
}

pub(crate) fn analysis_json_with_event_ids(document: &AnalysisDocument) -> Value {
    let mut value = serde_json::to_value(document).unwrap_or(Value::Null);
    if let Some(events) = value.get_mut("events").and_then(Value::as_array_mut) {
        for (index, event) in events.iter_mut().enumerate() {
            if let Some(source) = document.events.get(index) {
                event["id"] = Value::from(analysis_event_id(index, source));
                event["eventIndex"] = Value::from(index);
            }
        }
    }
    value
}

pub(crate) fn find_analysis_event<'a>(
    document: &'a AnalysisDocument,
    event_id: &str,
) -> Option<(usize, &'a AnalysisEvent)> {
    document
        .events
        .iter()
        .enumerate()
        .find(|(index, event)| analysis_event_id(*index, event) == event_id)
}

pub(crate) fn analysis_outcome_json(outcome: &AnalysisRunOutcome) -> Value {
    json!({
        "cached": outcome.cached,
        "cacheKey": outcome.cache_key,
        "cacheBackend": "hl-analysis shared cache + workspace copy",
        "sharedCachePath": outcome.shared_cache_path.as_ref().map(|path| path.to_string_lossy()),
        "outputPath": outcome.output_path.to_string_lossy(),
        "evidenceDir": outcome.evidence_dir.to_string_lossy(),
        "sourceType": outcome.source_type,
        "analysis": analysis_json_with_event_ids(&outcome.document),
    })
}

pub(crate) fn analysis_job_item_json(item: &AnalysisJobItemState, include_analysis: bool) -> Value {
    let mut value = json!({
        "inputPath": item.input_path,
        "outputPath": item.output_path,
        "status": item.status,
        "cached": item.cached,
        "cacheKey": item.cache_key,
        "evidenceDir": item.evidence_dir,
        "error": item.error,
    });
    if include_analysis && let Some(analysis) = &item.analysis {
        value["analysis"] = analysis_json_with_event_ids(analysis);
    }
    value
}

pub(crate) fn analysis_job_status_json(
    job_id: &str,
    state: &AnalysisJobState,
    include_analyses: bool,
) -> Value {
    let completed = state
        .items
        .iter()
        .filter(|item| item.status == "completed")
        .count();
    let failed = state
        .items
        .iter()
        .filter(|item| item.status == "failed")
        .count();
    let running = state
        .items
        .iter()
        .filter(|item| item.status == "running")
        .count();
    let pending = state
        .items
        .iter()
        .filter(|item| item.status == "pending")
        .count();
    let finished = completed + failed;
    let status = if finished == state.total {
        if failed == 0 {
            "completed"
        } else if completed == 0 {
            "failed"
        } else {
            "completed_with_errors"
        }
    } else {
        "running"
    };
    json!({
        "jobId": job_id,
        "status": status,
        "progress": {
            "total": state.total,
            "completed": completed,
            "failed": failed,
            "running": running,
            "pending": pending,
            "finished": finished,
            "ratio": if state.total == 0 { 1.0 } else { finished as f64 / state.total as f64 },
        },
        "concurrency": state.concurrency,
        "requestedConcurrency": state.requested_concurrency,
        "concurrencyLimit": ANALYSIS_BATCH_HARD_CONCURRENCY_LIMIT,
        "items": state.items.iter().map(|item| analysis_job_item_json(item, include_analyses)).collect::<Vec<_>>(),
    })
}

pub(crate) fn analysis_job_snapshot(
    jobs: &Mutex<HashMap<String, Arc<Mutex<AnalysisJobState>>>>,
    job_id: &str,
) -> Option<AnalysisJobState> {
    jobs.lock()
        .unwrap()
        .get(job_id)
        .map(|job| job.lock().unwrap().clone())
}

pub(crate) fn update_analysis_job_item(
    jobs: &Mutex<HashMap<String, Arc<Mutex<AnalysisJobState>>>>,
    job_id: &str,
    index: usize,
    update: impl FnOnce(&mut AnalysisJobItemState),
) {
    if let Some(job) = jobs.lock().unwrap().get(job_id).cloned()
        && let Some(item) = job.lock().unwrap().items.get_mut(index)
    {
        update(item);
    }
}

pub(crate) fn structured_item_error(error: &anyhow::Error) -> Value {
    structured_error_data(
        "analysis_failed",
        Some("items[].path"),
        &format!("{error:#}"),
        "Check that the media path exists and is a readable audio/video file, then rerun the batch item",
        true,
        None,
    )
}

pub(crate) fn canonical_or_lexical(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

pub(crate) fn media_path_matches(
    editlist_base: &Path,
    raw: &str,
    analysis_media_path: &Path,
) -> bool {
    let candidate = canonical_or_lexical(&resolve_editlist_path(editlist_base, raw));
    let wanted = canonical_or_lexical(analysis_media_path);
    normalized_media_path(&candidate) == normalized_media_path(&wanted)
}

pub(crate) fn analysis_ref_for_editlist(editlist_path: &Path, analysis_path: &Path) -> String {
    let base = editlist_path.parent().unwrap_or_else(|| Path::new("."));
    relative_editlist_path(base, analysis_path)
        .unwrap_or_else(|| analysis_path.to_string_lossy().replace('\\', "/"))
}

pub(crate) fn read_analysis_document(path: &Path) -> Result<AnalysisDocument> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("read analysis {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("parse analysis {}", path.display()))
}

pub(crate) fn color_space_from_analysis(
    color_space: &str,
    color_range: &str,
) -> (ColorSpace, Option<String>) {
    let space = color_space.to_ascii_lowercase();
    let range = color_range.to_ascii_lowercase();
    let full = matches!(range.as_str(), "pc" | "full" | "jpeg");
    let bt2020 = space.starts_with("bt2020");
    let bt709 = space.starts_with("bt709") || space.is_empty() || space == "unknown";
    if bt2020 {
        return (
            if full {
                ColorSpace::Bt2020Full
            } else {
                ColorSpace::Bt2020Limited
            },
            None,
        );
    }
    if bt709 {
        let warning = if space.is_empty() || space == "unknown" {
            Some(format!(
                "unknown color space '{color_space}'/{color_range}; using bt709Limited"
            ))
        } else {
            None
        };
        return (
            if full {
                ColorSpace::Bt709Full
            } else {
                ColorSpace::Bt709Limited
            },
            warning,
        );
    }
    (
        ColorSpace::Bt709Limited,
        Some(format!(
            "unsupported color space '{color_space}'/{color_range}; using bt709Limited"
        )),
    )
}

pub(crate) fn validation_json(report: &hl_editlist::ValidationReport) -> Value {
    json!({
        "valid": report.is_valid(),
        "errors": report.errors.iter().map(|e| json!({"path": e.path, "message": e.message})).collect::<Vec<_>>(),
        "warnings": report.warnings.iter().map(|e| json!({"path": e.path, "message": e.message})).collect::<Vec<_>>(),
    })
}

pub(crate) fn read_editlist(path: &Path) -> Result<EditList> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("read EditList {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("parse EditList {}", path.display()))
}

pub(crate) fn output_clip_durations(edit: &EditList) -> Vec<f64> {
    shared_output_clip_durations(edit)
}

pub(crate) fn edit_duration(edit: &EditList) -> f64 {
    output_clip_durations(edit).iter().sum()
}

pub(crate) fn inspect_value(edit: &EditList, path: &Path) -> Value {
    let report = validate_editlist(edit);
    json!({
        "path": path.to_string_lossy(),
        "editlist": edit,
        "validation": validation_json(&report),
        "summary": {
            "sources": edit.sources.len(),
            "clips": edit.tracks.first().map(|t| t.clips.len()).unwrap_or(0),
            "audioTracks": edit.audio_tracks.len(),
            "durationSeconds": edit_duration(edit),
        }
    })
}

pub(crate) fn rational_seconds(seconds: f64) -> RationalTime {
    RationalTime::new((seconds * 1_000_000.0).round() as i64, 1_000_000)
}

pub(crate) fn job_artifact_paths(
    requested_output: &Path,
    transaction_id: &str,
) -> (PathBuf, PathBuf) {
    let parent = requested_output.parent().unwrap_or_else(|| Path::new("."));
    let stem = requested_output
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("proxy");
    let extension = requested_output
        .extension()
        .and_then(|extension| extension.to_str())
        .filter(|extension| !extension.is_empty())
        .unwrap_or("mp4");
    let output = parent.join(format!("{stem}-{transaction_id}.{extension}"));
    let segment = parent.join(format!("{stem}-{transaction_id}.segment.editlist.json"));
    (output, segment)
}

pub(crate) fn segment_editlist(edit: &EditList, start: f64, end: f64) -> Result<EditList> {
    if !(start.is_finite() && end.is_finite() && start >= 0.0 && end > start) {
        bail!("invalid segment range");
    }
    let mut out = edit.clone();
    let mut cursor = 0.0;
    let mut clips = Vec::new();
    for (index, clip) in edit.tracks[0].clips.iter().enumerate() {
        let output_duration = clip
            .time_map
            .output_duration_for_source_duration(clip.source_range.duration.seconds());
        let clip_start = cursor;
        let clip_end = cursor + output_duration;
        cursor = clip_end;
        let overlap_start = start.max(clip_start);
        let overlap_end = end.min(clip_end);
        if overlap_end <= overlap_start {
            continue;
        }
        let local_start = overlap_start - clip_start;
        let local_end = overlap_end - clip_start;
        let consumed_start = clip.time_map.map_output_time(local_start);
        let consumed_end = clip.time_map.map_output_time(local_end);
        let mut next = clip.clone();
        next.id = format!("{}-segment-{index}", clip.id);
        next.source_range.start =
            rational_seconds(clip.source_range.start.seconds() + consumed_start);
        next.source_range.duration =
            rational_seconds((consumed_end - consumed_start).max(1.0 / 240.0));
        next.time_map = clip
            .time_map
            .cut(local_start, local_end)
            .ok_or_else(|| anyhow!("invalid timeMap segment"))?;
        next.effects = clip
            .effects
            .iter()
            .filter_map(|effect| match effect {
                Effect::Impact {
                    at,
                    punch,
                    punch_kind,
                    shake,
                    shake_params,
                    flash,
                    intensity,
                    radial_blur,
                    chromatic_aberration,
                } => {
                    let shifted = at.seconds() - local_start;
                    (shifted >= -0.25 && shifted <= local_end - local_start + 0.25).then(|| {
                        Effect::Impact {
                            at: rational_seconds(shifted.max(0.0)),
                            punch: *punch,
                            punch_kind: *punch_kind,
                            shake: *shake,
                            shake_params: *shake_params,
                            flash: *flash,
                            intensity: *intensity,
                            radial_blur: *radial_blur,
                            chromatic_aberration: *chromatic_aberration,
                        }
                    })
                }
            })
            .collect();
        clips.push(next);
    }
    if clips.is_empty() {
        bail!("segment does not intersect any clip");
    }
    out.tracks[0].clips = clips;
    out.audio_tracks = edit
        .audio_tracks
        .iter()
        .filter_map(|track| {
            let mut next = track.clone();
            let track_start = track.start.seconds();
            if track_start >= end {
                return None;
            }
            if track_start < start {
                next.source_start =
                    rational_seconds(track.source_start.seconds() + (start - track_start));
                next.start = RationalTime::ZERO;
            } else {
                next.start = rational_seconds(track_start - start);
            }
            Some(next)
        })
        .collect();
    Ok(out)
}

pub(crate) fn validation_details(edit: &EditList, base_dir: &Path) -> Value {
    let report = validate_editlist(edit);
    let durations = output_clip_durations(edit);
    let _total_duration: f64 = durations.iter().sum();
    let density = effect_density(edit);
    let mut alignment = Vec::new();
    let mut beat_event_alignment = Vec::new();
    if let Some(track) = edit.tracks.first() {
        let mut cursor = 0.0;
        for (clip_index, clip) in track.clips.iter().enumerate() {
            let clip_output_duration = durations.get(clip_index).copied().unwrap_or(0.0);
            if let Some(analysis_ref) = &clip.analysis_ref {
                let path = base_dir.join(&analysis_ref.path);
                if let Ok(text) = std::fs::read_to_string(&path)
                    && let Ok(analysis) = serde_json::from_str::<AnalysisDocument>(&text)
                {
                    let video_events = analysis
                        .events
                        .iter()
                        .filter(|event| {
                            let kind = event.kind.to_ascii_lowercase();
                            kind.contains("kill") || kind.contains("hit") || kind.contains("fire")
                        })
                        .collect::<Vec<_>>();
                    for event in video_events {
                        let source_offset = event.time - clip.source_range.start.seconds();
                        if source_offset < 0.0
                            || source_offset > clip.source_range.duration.seconds()
                        {
                            continue;
                        }
                        let local_output_time = clip.time_map.invert(source_offset);
                        if local_output_time > clip_output_duration + 1e-6 {
                            continue;
                        }
                        let output_time = cursor + local_output_time;
                        let nearest_marker = edit.markers.iter().min_by(|a, b| {
                            (a.at.seconds() - output_time)
                                .abs()
                                .partial_cmp(&(b.at.seconds() - output_time).abs())
                                .unwrap_or(std::cmp::Ordering::Equal)
                        });
                        let (marker, signed_delta_ms) = nearest_marker
                            .map(|marker| {
                                (
                                    json!({
                                        "id": marker.id,
                                        "kind": marker.kind,
                                        "at": marker.at.seconds(),
                                    }),
                                    (marker.at.seconds() - output_time) * 1000.0,
                                )
                            })
                            .unwrap_or((Value::Null, f64::NAN));
                        beat_event_alignment.push(json!({
                            "clipId": clip.id,
                            "eventType": event.kind,
                            "eventConfidence": event.confidence,
                            "eventSourceTime": event.time,
                            "sourceOffsetSeconds": source_offset,
                            "eventLocalOutputTime": local_output_time,
                            "eventOutputTime": output_time,
                            "timeMapped": true,
                            "nearestMarker": marker,
                            "markerMinusEventMs": if signed_delta_ms.is_finite() { Value::from(signed_delta_ms) } else { Value::Null },
                            "absDeltaMs": if signed_delta_ms.is_finite() { Value::from(signed_delta_ms.abs()) } else { Value::Null },
                            "markerMinusEventFrames": if signed_delta_ms.is_finite() { Value::from(signed_delta_ms / 1000.0 * edit.project.output.fps.fps()) } else { Value::Null },
                        }));
                    }
                    for effect in &clip.effects {
                        let Effect::Impact { at, .. } = effect;
                        let output_time = cursor + at.seconds();
                        let nearest_event = analysis
                            .events
                            .iter()
                            .filter(|event| {
                                let kind = event.kind.to_ascii_lowercase();
                                kind.contains("kill")
                                    || kind.contains("hit")
                                    || kind.contains("fire")
                            })
                            .filter_map(|event| {
                                let source_offset = event.time - clip.source_range.start.seconds();
                                if source_offset < 0.0
                                    || source_offset > clip.source_range.duration.seconds()
                                {
                                    return None;
                                }
                                let event_output = cursor + clip.time_map.invert(source_offset);
                                Some((event_output - output_time).abs() * 1000.0)
                            })
                            .fold(f64::INFINITY, f64::min);
                        let nearest_beat = (!edit.markers.is_empty()).then(|| {
                            edit.markers
                                .iter()
                                .map(|marker| (marker.at.seconds() - output_time).abs() * 1000.0)
                                .fold(f64::INFINITY, f64::min)
                        });
                        alignment.push(json!({
                            "clipId": clip.id,
                            "effectTime": output_time,
                            "nearestEventDeltaMs": if nearest_event.is_finite() { Value::from(nearest_event) } else { Value::Null },
                            "nearestBeatDeltaMs": nearest_beat.filter(|v| v.is_finite()).map(Value::from).unwrap_or(Value::Null),
                        }));
                    }
                }
            }
            cursor += clip_output_duration;
        }
    }
    json!({
        "validation": validation_json(&report),
        "effectDensity": density,
        "audioAlignment": alignment,
        "beatEventAlignment": beat_event_alignment,
        "beatEventAlignmentUnits": {
            "deltaMs": "nearest marker output time minus timeMapped video-event output time; positive means the marker is later",
            "deltaFrames": "deltaMs converted at project output fps",
        },
        "effectiveFpsWarnings": report.warnings.iter().filter(|w| w.message.contains("effective fps")).map(|w| json!({"path": w.path, "message": w.message})).collect::<Vec<_>>(),
    })
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct InspectEditlistInput {
    pub path: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AnalyzeMediaInput {
    pub path: String,
    pub output_path: Option<String>,
    pub max_duration_seconds: Option<f64>,
    pub sample_fps: Option<f64>,
    pub sample_width: Option<u32>,
    pub source_type: Option<String>,
    pub use_cache: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AnalyzeMediaBatchItemInput {
    pub path: String,
    pub output_path: Option<String>,
    pub max_duration_seconds: Option<f64>,
    pub sample_fps: Option<f64>,
    pub sample_width: Option<u32>,
    pub source_type: Option<String>,
    pub use_cache: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AnalyzeMediaBatchInput {
    pub items: Vec<AnalyzeMediaBatchItemInput>,
    pub max_concurrency: Option<usize>,
    /// Wait for every item and include analyses in the response. When false,
    /// the tool returns a job id immediately and get_analysis_batch_status reports progress.
    pub wait: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct GetAnalysisBatchStatusInput {
    pub job_id: String,
    pub include_analyses: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ScaffoldAnalysisInput {
    pub analysis_path: String,
    pub source_id: Option<String>,
    pub source_type: Option<SourceType>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ScaffoldEditlistInput {
    pub analyses: Vec<ScaffoldAnalysisInput>,
    /// Optional destination inside the workspace. When present the scaffold is atomically written.
    pub path: Option<String>,
    pub output_width: Option<u32>,
    pub output_height: Option<u32>,
    pub output_fps: Option<f64>,
    pub codec: Option<Codec>,
    pub bitrate: Option<u32>,
    pub audio_policy: Option<AudioPolicy>,
    /// Create one short clip per source. The default is false because kill-derived clips are normally added later.
    pub include_source_clips: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateClipFromKillEventInput {
    pub editlist_path: String,
    pub analysis_path: String,
    pub event_id: String,
    pub pre_seconds: Option<f64>,
    pub post_seconds: Option<f64>,
    pub reuse_existing: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImportBeatMarkersInput {
    pub editlist_path: String,
    pub analysis_path: String,
    pub audio_track_id: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AlignClipToBeatInput {
    pub editlist_path: String,
    pub clip_id: String,
    pub analysis_path: Option<String>,
    pub event_id: Option<String>,
    pub marker_id: Option<String>,
    pub target_time: Option<f64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct GetFramesInput {
    pub video_path: String,
    pub times: Vec<f64>,
    pub output_dir: Option<String>,
    pub width: Option<u32>,
    pub contact_sheet: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SetEditlistInput {
    pub path: String,
    pub editlist: Value,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ValidateEditlistInput {
    pub path: Option<String>,
    pub editlist: Option<Value>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RenderProxySegmentInput {
    pub editlist_path: String,
    /// Omit start/end to render the whole timeline at proxy quality.
    pub start: Option<f64>,
    pub end: Option<f64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<f64>,
    pub output_path: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct GetRenderedFramesInput {
    pub video_path: String,
    pub times: Option<Vec<f64>>,
    pub output_dir: Option<String>,
    pub width: Option<u32>,
    pub contact_sheet: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ListStylesInput {
    pub style_path: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DraftEditInput {
    pub editlist_path: String,
    /// Video analysis JSON files used as kill-event input.
    pub analysis_paths: Vec<String>,
    /// Optional analyzed music bed. Beats are converted exactly like import_beat_markers.
    pub music_analysis_path: Option<String>,
    /// Optional draft destination. The draft is written here for proxy rendering even before adoption.
    pub draft_path: Option<String>,
    /// Adopt the draft into editlistPath. Requires previewToken from a draft response.
    pub write: Option<bool>,
    pub preview_token: Option<String>,
    pub style_path: Option<String>,
    pub options: Option<AutoDraftOptions>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ApplyStyleInput {
    pub editlist_path: String,
    pub style_id: String,
    pub style_path: Option<String>,
    pub clip_id: Option<String>,
    pub anchor_source_time: Option<f64>,
    pub source_id: Option<String>,
    pub source_time: Option<f64>,
    pub grade: Option<KillGrade>,
    pub pre_seconds: Option<f64>,
    pub post_seconds: Option<f64>,
    pub create_clip_if_missing: Option<bool>,
}
