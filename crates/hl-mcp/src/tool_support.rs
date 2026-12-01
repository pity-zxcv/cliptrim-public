use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, anyhow, bail};
use cliptrim_storage::atomic_json;
use hl_analysis::{
    AnalysisDocument, AnalysisEvent, AnalyzeOptions, cache_file_path,
    cache_key as shared_cache_key, default_cache_dir, is_kill_event, load_kill_review,
    normalized_path as normalized_media_path,
};
use hl_editlist::{
    AudioPolicy, AudioTrack, AutoDraftOptions, AutoDraftPlan, Codec, ColorSpace, EditList, Effect,
    KillGrade, RationalTime, SourceType, effect_density,
    output_clip_durations as shared_output_clip_durations, rational_time, relative_editlist_path,
    resolve_editlist_path, validate_editlist,
};
use rmcp::ErrorData as McpError;
use rmcp::handler::server::wrapper::Json;
use serde::{Deserialize, Serialize};

use crate::ANALYSIS_BATCH_HARD_CONCURRENCY_LIMIT;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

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
pub(crate) struct StoredDraft {
    pub(crate) editlist_path: PathBuf,
    pub(crate) base_hash: String,
    pub(crate) draft_hash: String,
    pub(crate) plan: AutoDraftPlan,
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

pub(crate) fn analysis_summary_json(document: &AnalysisDocument) -> Value {
    let kill_count = document
        .events
        .iter()
        .filter(|event| is_kill_event(&event.kind))
        .count();
    let mut chosen = document
        .events
        .iter()
        .enumerate()
        .filter(|(_, event)| is_kill_event(&event.kind))
        .take(8)
        .collect::<Vec<_>>();
    if chosen.len() < 8 {
        for item in document.events.iter().enumerate() {
            if chosen.len() >= 8 {
                break;
            }
            if !chosen.iter().any(|(index, _)| *index == item.0) {
                chosen.push(item);
            }
        }
    }
    let representative = chosen
        .into_iter()
        .map(|(index, event)| {
            json!({
                "id": analysis_event_id(index, event),
                "eventIndex": index,
                "type": event.kind.clone(),
                "time": event.time,
                "confidence": event.confidence,
                "evidenceFramePath": event.evidence_frame_path.clone(),
            })
        })
        .collect::<Vec<_>>();
    json!({
        "mediaPath": document.media.path,
        "durationSeconds": document.media.duration_seconds,
        "eventCount": document.events.len(),
        "killEventCount": kill_count,
        "beatCount": document.audio.as_ref().map(|audio| audio.beats.len()).unwrap_or(0),
        "downbeatCount": document.audio.as_ref().map(|audio| audio.downbeats.len()).unwrap_or(0),
        "video": document.media.video.clone(),
        "representativeEvents": representative,
    })
}

pub(crate) fn analysis_outcome_json(outcome: &AnalysisRunOutcome, include_analysis: bool) -> Value {
    let mut value = json!({
        "cached": outcome.cached,
        "cacheKey": outcome.cache_key,
        "cacheBackend": "hl-analysis shared cache + workspace copy",
        "sharedCachePath": outcome.shared_cache_path.as_ref().map(|path| path.to_string_lossy()),
        "outputPath": outcome.output_path.to_string_lossy(),
        "fullAnalysisPath": outcome.output_path.to_string_lossy(),
        "evidenceDir": outcome.evidence_dir.to_string_lossy(),
        "sourceType": outcome.source_type,
        "summary": analysis_summary_json(&outcome.document),
    });
    if include_analysis {
        value["analysis"] = analysis_json_with_event_ids(&outcome.document);
    }
    value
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
    if let Some(analysis) = &item.analysis {
        value["summary"] = analysis_summary_json(analysis);
        if include_analysis {
            value["analysis"] = analysis_json_with_event_ids(analysis);
        }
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

pub(crate) fn shared_cache_path_for_analysis(
    analysis_path: &Path,
    document: &AnalysisDocument,
) -> Option<PathBuf> {
    let metadata_path = analysis_cache_metadata_path(analysis_path);
    if let Ok(Some(metadata)) = atomic_json::read::<Value>(&metadata_path) {
        if let Some(path) = metadata
            .get("sharedCachePath")
            .and_then(Value::as_str)
            .filter(|path| !path.trim().is_empty())
        {
            return Some(PathBuf::from(path));
        }
        let options_value = metadata.get("options").cloned().unwrap_or(Value::Null);
        let defaults = AnalyzeOptions::highlight_video();
        let options = AnalyzeOptions {
            sample_fps: options_value
                .get("sampleFps")
                .and_then(Value::as_f64)
                .unwrap_or(defaults.sample_fps),
            max_duration_seconds: options_value
                .get("maxDurationSeconds")
                .and_then(Value::as_f64)
                .or(defaults.max_duration_seconds),
            sample_width: options_value
                .get("sampleWidth")
                .and_then(Value::as_u64)
                .map(|value| value as u32)
                .unwrap_or(defaults.sample_width),
            evidence_dir: None,
            source_type: metadata
                .get("sourceType")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or(defaults.source_type),
            killfeed_mode: defaults.killfeed_mode,
        };
        let media = PathBuf::from(&document.media.path);
        if let Ok(key) = shared_cache_key(&media, &options) {
            let path = cache_file_path(&default_cache_dir(), &key);
            if path.exists() {
                return Some(path);
            }
        }
    }
    None
}

pub(crate) fn review_for_analysis(
    analysis_path: &Path,
    document: &AnalysisDocument,
) -> (Option<PathBuf>, hl_analysis::KillReviewStore) {
    let Some(cache_path) = shared_cache_path_for_analysis(analysis_path, document) else {
        return (None, hl_analysis::KillReviewStore::default());
    };
    let store = load_kill_review(&cache_path);
    (Some(cache_path), store)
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

fn rational_microseconds_floor(seconds: f64) -> i64 {
    (seconds * 1_000_000.0).floor() as i64
}

fn rational_microseconds_round(seconds: f64) -> i64 {
    (seconds * 1_000_000.0).round() as i64
}

fn segment_source_range(
    clip: &hl_editlist::Clip,
    source_duration_seconds: f64,
    consumed_start: f64,
    consumed_end: f64,
) -> hl_editlist::TimeRange {
    let clip_start_us = rational_microseconds_round(clip.source_range.start.seconds());
    let clip_end_us =
        clip_start_us + rational_microseconds_round(clip.source_range.duration.seconds());
    let source_end_us = rational_microseconds_floor(source_duration_seconds);
    let hard_end_us = clip_end_us.min(source_end_us).max(clip_start_us);
    let mut start_us = (clip_start_us + rational_microseconds_round(consumed_start))
        .clamp(clip_start_us, hard_end_us);
    let mut end_us = (clip_start_us + rational_microseconds_round(consumed_end))
        .clamp(clip_start_us, hard_end_us);
    if end_us <= start_us {
        let minimum_us = (1_000_000i64 / 240).min(hard_end_us - clip_start_us);
        if minimum_us > 0 {
            end_us = (start_us + minimum_us).min(hard_end_us);
            start_us = (end_us - minimum_us).max(clip_start_us);
        }
    }
    hl_editlist::TimeRange {
        start: RationalTime::new(start_us, 1_000_000),
        duration: RationalTime::new((end_us - start_us).max(1), 1_000_000),
    }
}

pub(crate) fn segment_editlist(edit: &EditList, start: f64, end: f64) -> Result<EditList> {
    if !(start.is_finite() && end.is_finite() && start >= 0.0 && end > start) {
        bail!("invalid segment range");
    }
    let mut out = edit.clone();
    let output_fps = edit.project.output.fps.fps();
    if !(output_fps.is_finite() && output_fps > 0.0) {
        bail!("invalid output fps");
    }
    let layout = hl_editlist::timeline_frame_layout(edit);
    let segment_start_frame = (start * output_fps).floor() as usize;
    let segment_end_frame = (end * output_fps).ceil() as usize;
    if segment_end_frame <= segment_start_frame {
        bail!("invalid segment range");
    }
    let segment_start_seconds = segment_start_frame as f64 / output_fps;
    let segment_end_seconds = segment_end_frame as f64 / output_fps;

    let mut clips = Vec::new();
    let mut original_to_segment = std::collections::HashMap::new();
    for (index, clip) in edit.tracks[0].clips.iter().enumerate() {
        let clip_start_frame = layout.clip_starts.get(index).copied().unwrap_or(0);
        let clip_frame_count = layout.clip_frames.get(index).copied().unwrap_or(0);
        let clip_end_frame = clip_start_frame + clip_frame_count;
        let overlap_start_frame = segment_start_frame.max(clip_start_frame);
        let overlap_end_frame = segment_end_frame.min(clip_end_frame);
        if overlap_end_frame <= overlap_start_frame {
            continue;
        }
        let local_start = (overlap_start_frame - clip_start_frame) as f64 / output_fps;
        let local_end = (overlap_end_frame - clip_start_frame) as f64 / output_fps;
        let consumed_start = clip.time_map.map_output_time(local_start);
        let consumed_end = clip.time_map.map_output_time(local_end);
        let source_duration_seconds = edit
            .sources
            .iter()
            .find(|source| source.id == clip.source_id)
            .map(|source| source.duration.seconds())
            .unwrap_or_else(|| clip.source_range.end_seconds());
        let mut next = clip.clone();
        next.id = format!("{}-segment-{index}", clip.id);
        next.source_range =
            segment_source_range(clip, source_duration_seconds, consumed_start, consumed_end);
        next.time_map = clip
            .time_map
            .cut(local_start, local_end)
            .ok_or_else(|| anyhow!("invalid timeMap segment"))?;
        let segment_duration = local_end - local_start;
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
                    (shifted >= -0.25 && shifted <= segment_duration + 0.25).then(|| {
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
        original_to_segment.insert(index, clips.len());
        clips.push(next);
    }
    if clips.is_empty() {
        bail!("segment does not intersect any clip");
    }
    out.tracks[0].clips = clips;

    out.transitions = edit
        .transitions
        .iter()
        .filter_map(|transition| {
            let after_index = edit.tracks[0]
                .clips
                .iter()
                .position(|clip| clip.id == transition.after_clip_id)?;
            let before_index = after_index + 1;
            if before_index >= edit.tracks[0].clips.len() {
                return None;
            }
            let after_start = layout.clip_starts.get(after_index).copied()?;
            let after_frames = layout.clip_frames.get(after_index).copied()?;
            let before_start = layout.clip_starts.get(before_index).copied()?;
            let overlap_start = before_start;
            let overlap_end = after_start + after_frames;
            if overlap_end <= overlap_start {
                return None;
            }
            let mapped_start = overlap_start.max(segment_start_frame);
            let mapped_end = overlap_end.min(segment_end_frame);
            if mapped_end <= mapped_start {
                return None;
            }
            let after_segment = original_to_segment.get(&after_index)?;
            let _before_segment = original_to_segment.get(&before_index)?;
            let mut next = transition.clone();
            next.after_clip_id = out.tracks[0].clips[*after_segment].id.clone();
            next.duration = rational_seconds((mapped_end - mapped_start) as f64 / output_fps);
            Some(next)
        })
        .collect();

    out.audio_tracks = edit
        .audio_tracks
        .iter()
        .filter_map(|track| {
            let mut next = track.clone();
            let track_start = track.start.seconds();
            let track_end = track
                .duration
                .map(|duration| track_start + duration.seconds());
            let overlap_start = track_start.max(segment_start_seconds);
            if let Some(track_end) = track_end {
                let overlap_end = track_end.min(segment_end_seconds);
                if overlap_end <= overlap_start {
                    return None;
                }
                next.duration = Some(rational_seconds(overlap_end - overlap_start));
            } else if track_start >= segment_end_seconds {
                return None;
            }
            if overlap_start > track_start {
                next.source_start =
                    rational_seconds(track.source_start.seconds() + (overlap_start - track_start));
            }
            next.start = rational_seconds((overlap_start - segment_start_seconds).max(0.0));
            Some(next)
        })
        .collect();

    out.sfx_events = edit
        .sfx_events
        .iter()
        .filter_map(|event| {
            let shifted = event.at.seconds() - segment_start_seconds;
            (shifted >= 0.0 && shifted < segment_end_seconds - segment_start_seconds).then(|| {
                let mut next = event.clone();
                next.at = rational_seconds(shifted);
                next
            })
        })
        .collect();
    out.markers = edit
        .markers
        .iter()
        .filter_map(|marker| {
            let shifted = marker.at.seconds() - segment_start_seconds;
            (shifted >= 0.0 && shifted < segment_end_seconds - segment_start_seconds).then(|| {
                let mut next = marker.clone();
                next.at = rational_seconds(shifted);
                next
            })
        })
        .collect();
    Ok(out)
}

pub(crate) fn write_editlist_transaction(
    path: &Path,
    edit: &EditList,
    operation: &str,
    inputs: Value,
    settings: Value,
    validation: Value,
) -> Result<(String, String, PathBuf)> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let hash = hash_json(edit)?;
    atomic_json::write(path, edit)?;
    let readback: EditList =
        atomic_json::read(path)?.ok_or_else(|| anyhow!("EditList readback missing"))?;
    // Phase 5 で厳密等値を外した typed readback をここでも維持する。
    // serde の内部表現差ではなく、保存した JSON が型付き EditList として
    // 読み戻せることを write verification とする。
    let _ = readback;
    let transaction_id = Uuid::new_v4().to_string();
    let receipt = write_receipt(
        path,
        &transaction_id,
        operation,
        inputs,
        &hash,
        settings,
        validation,
    )?;
    Ok((hash, transaction_id, receipt))
}

pub(crate) fn write_receipt(
    editlist_path: &Path,
    transaction_id: &str,
    operation: &str,
    inputs: Value,
    editlist_hash: &str,
    settings: Value,
    validation: Value,
) -> Result<PathBuf> {
    let dir = editlist_path.with_extension("receipts");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{transaction_id}.json"));
    let receipt = json!({
        "schemaVersion": 1,
        "transactionId": transaction_id,
        "operation": operation,
        "inputs": inputs,
        "editlistHash": editlist_hash,
        "settings": settings,
        "validation": validation,
    });
    atomic_json::write(&path, &receipt)?;
    let readback: Value =
        atomic_json::read(&path)?.ok_or_else(|| anyhow!("receipt readback missing"))?;
    let canonical: Value = serde_json::from_str(&atomic_json::serialize(&receipt))?;
    if readback != canonical {
        bail!("receipt readback mismatch");
    }
    Ok(path)
}

pub(crate) fn mutate_editlist_transaction(
    path: &Path,
    operation: &str,
    inputs: Value,
    settings: Value,
    allow_empty_video: bool,
    mutate: impl FnOnce(&mut EditList) -> std::result::Result<Value, McpError>,
) -> std::result::Result<Json<Value>, McpError> {
    let mut edit = read_editlist(path).map_err(|error| {
        internal_error_with_context(
            error,
            "editlist_read_failed",
            Some("editlistPath"),
            "Inspect the EditList JSON and fix parse errors before retrying",
        )
    })?;
    let extra = mutate(&mut edit)?;
    let validation = validate_editlist(&edit);
    let mut blocking = validation.clone();
    if allow_empty_video {
        blocking.errors.retain(|issue| {
            !(issue.path == "tracks[0].clips"
                && issue.message == "a video track must contain at least one clip")
        });
    }
    if !blocking.errors.is_empty() {
        return Err(editlist_validation_error("editlistPath", &blocking));
    }
    let (hash, transaction_id, receipt) = write_editlist_transaction(
        path,
        &edit,
        operation,
        inputs,
        settings,
        validation_json(&validation),
    )
    .map_err(|error| {
        internal_error_with_context(
            error,
            "editlist_write_failed",
            Some("editlistPath"),
            "Check workspace permissions; do not retry while another writer is using the file",
        )
    })?;
    let mut response = json!({
        "transactionId": transaction_id,
        "written": true,
        "path": path.to_string_lossy(),
        "editlistHash": hash,
        "validation": validation_json(&validation),
        "receiptPath": receipt.to_string_lossy(),
    });
    if let (Some(response_object), Some(extra_object)) =
        (response.as_object_mut(), extra.as_object())
    {
        for (key, value) in extra_object {
            response_object.insert(key.clone(), value.clone());
        }
    }
    Ok(Json(response))
}

pub(crate) fn add_audio_track_tool(
    workspace: &Path,
    editlist_path: &Path,
    input: AddAudioTrackInput,
) -> std::result::Result<Json<Value>, McpError> {
    if input
        .volume
        .is_some_and(|volume| !(0.0..=4.0).contains(&volume))
    {
        return Err(invalid_input(
            "volume",
            "volume must be in the range 0..=4",
            "Use 1.0 for unchanged loudness or a finite value up to 4.0",
            Some(json!({"code": "invalid_volume"})),
        ));
    }
    if input
        .duration_seconds
        .is_some_and(|duration| !duration.is_finite() || duration <= 0.0)
    {
        return Err(invalid_input(
            "durationSeconds",
            "durationSeconds must be a positive finite number",
            "Omit durationSeconds to use the rest of the audio file",
            Some(json!({"code": "invalid_duration"})),
        ));
    }
    let raw_audio_path = PathBuf::from(&input.path);
    let raw_audio_path = if raw_audio_path.is_absolute() {
        raw_audio_path
    } else {
        workspace.join(raw_audio_path)
    };
    let audio_path = raw_audio_path.canonicalize().map_err(|error| {
        internal_error_with_context(
            anyhow!(error),
            "audio_path_read_failed",
            Some("path"),
            "Pass a readable audio file path; it may be outside the workspace",
        )
    })?;
    if !audio_path.is_file() {
        return Err(invalid_input(
            "path",
            format!("audio file '{}' does not exist", input.path),
            "Pass an existing audio file path; add_audio_track does not copy media",
            Some(json!({"code": "audio_not_found"})),
        ));
    }
    let normalized = hl_editlist::editlist_path_text(&audio_path);
    let start = input.start.unwrap_or(0.0);
    let source_start = input.source_start.unwrap_or(0.0);
    if !start.is_finite() || start < 0.0 || !source_start.is_finite() || source_start < 0.0 {
        return Err(invalid_input(
            "start",
            "start and sourceStart must be non-negative finite numbers",
            "Use 0 for the timeline or audio beginning",
            Some(json!({"code": "invalid_time"})),
        ));
    }
    let duration = input.duration_seconds;
    let volume = input.volume.unwrap_or(1.0);
    let requested_id = input.audio_track_id.clone();
    mutate_editlist_transaction(
        editlist_path,
        "add_audio_track",
        json!({"editlistPath": input.editlist_path.clone(), "path": input.path.clone(), "audioTrackId": input.audio_track_id.clone()}),
        json!({"start": start, "sourceStart": source_start, "durationSeconds": duration, "volume": volume}),
        true,
        move |edit| {
            let base_id = requested_id.unwrap_or_else(|| "audio".to_string());
            let mut id = base_id.clone();
            let mut serial = 1usize;
            while edit.audio_tracks.iter().any(|track| track.id == id) {
                serial += 1;
                id = format!("{base_id}-{serial}");
            }
            edit.audio_tracks.push(AudioTrack {
                id: id.clone(),
                path: normalized.clone(),
                start: rational_time(start),
                source_start: rational_time(source_start),
                duration: duration.map(rational_time),
                volume,
                fade_in: RationalTime::ZERO,
                fade_out: RationalTime::ZERO,
                ducking: Vec::new(),
            });
            Ok(json!({
                "audioTrack": edit.audio_tracks.last().expect("audio track was just pushed"),
                "audioTrackId": id,
                "normalizedPath": normalized,
            }))
        },
    )
}

pub(crate) fn validation_details(edit: &EditList, base_dir: &Path) -> Value {
    let report = validate_editlist(edit);
    let durations = output_clip_durations(edit);
    let _total_duration: f64 = durations.iter().sum();
    let density = effect_density(edit);
    let mut alignment = Vec::new();
    let mut beat_event_alignment = Vec::new();
    if let Some(track) = edit.tracks.first() {
        let clip_starts = hl_editlist::clip_start_times(edit);
        for (clip_index, clip) in track.clips.iter().enumerate() {
            let clip_output_duration = durations.get(clip_index).copied().unwrap_or(0.0);
            let clip_start = clip_starts.get(clip_index).copied().unwrap_or(0.0);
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
                        let output_time = clip_start + local_output_time;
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
                        let output_time = clip_start + at.seconds();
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
                                let event_output = clip_start + clip.time_map.invert(source_offset);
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
        }
    }
    json!({
        "validation": validation_json(&report),
        "effectDensity": density,
        "audioAlignment": alignment,
        "beatEventAlignment": beat_event_alignment,
        "beatEventAlignmentUnits": {
            "deltaMs": "nearest marker output time minus timeMapped video-event output time using clip_start_times (transition overlaps subtracted), the same timeline algorithm as align_clip_to_beat; positive means the marker is later",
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
    /// Include the complete analysis JSON in the tool response. Default false;
    /// use outputPath/list_analysis_events to inspect details without oversized responses.
    pub include_analysis: Option<bool>,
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
pub struct ListAnalysisEventsInput {
    pub analysis_path: String,
    /// Optional exact event type filter, for example killConfirmed or sceneChange.
    pub kind: Option<String>,
    pub kill_only: Option<bool>,
    pub offset: Option<usize>,
    /// Maximum returned events, capped at 500. Default 100.
    pub limit: Option<usize>,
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
pub struct AddAudioTrackInput {
    pub editlist_path: String,
    /// Audio file path. Absolute paths are normalized so Windows verbatim `\\?\` paths match GUI picks.
    pub path: String,
    pub audio_track_id: Option<String>,
    pub start: Option<f64>,
    pub source_start: Option<f64>,
    pub duration_seconds: Option<f64>,
    pub volume: Option<f64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SetProjectOutputInput {
    pub editlist_path: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<f64>,
    pub codec: Option<hl_editlist::Codec>,
    pub bitrate: Option<u32>,
    pub encoder: Option<hl_editlist::EncoderKind>,
    pub encoder_quality: Option<hl_editlist::EncoderQuality>,
    pub bit_depth: Option<u8>,
    pub transfer: Option<hl_editlist::OutputTransfer>,
    pub delivery_aspect: Option<hl_editlist::DeliveryAspect>,
    pub delivery_mode: Option<hl_editlist::DeliveryMode>,
    pub clear_delivery: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SetLutInput {
    pub editlist_path: String,
    /// .cube LUT path. Required unless clear is true.
    pub path: Option<String>,
    pub intensity: Option<f64>,
    /// When present, mutate that clip's LUT instead of the project LUT.
    pub clip_id: Option<String>,
    pub clear: Option<bool>,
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
pub struct GetKillReviewInput {
    pub analysis_path: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SetKillReviewStatusInput {
    pub analysis_path: String,
    /// 検出/追加時の同一性時刻。correctedTime がある場合でも元の時刻を渡す。
    pub time: f64,
    /// Allowed kinds: ownKillCandidate, killFeedLineCandidate, killConfirmed, manualKill.
    pub kind: String,
    #[serde(default)]
    pub manual: bool,
    /// Allowed statuses: unreviewed, confirmed, hold, rejected.
    pub status: Option<String>,
    /// 人が確認した補正時刻。候補そのものの同一性は time に残る。
    pub corrected_time: Option<f64>,
    #[serde(default)]
    pub confidence: f64,
}

#[derive(Clone, Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct KillReviewStatusUpdateInput {
    /// Original identity time of the detected/manual candidate.
    pub time: f64,
    /// Allowed kinds: ownKillCandidate, killFeedLineCandidate, killConfirmed, manualKill.
    pub kind: String,
    #[serde(default)]
    pub manual: bool,
    /// Allowed statuses: unreviewed, confirmed, hold, rejected.
    pub status: Option<String>,
    pub corrected_time: Option<f64>,
    #[serde(default)]
    pub confidence: f64,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SetKillReviewStatusesInput {
    pub analysis_path: String,
    /// Atomic batch: every update is validated before the shared review sidecar is written once.
    pub updates: Vec<KillReviewStatusUpdateInput>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AddManualKillInput {
    pub analysis_path: String,
    pub time: f64,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DraftEditInput {
    /// Required for a fresh preview. May be omitted when adopting a retained server draft with previewToken.
    #[serde(default)]
    pub editlist_path: String,
    /// Video analysis JSON files used as kill-event input. May be omitted when adopting by previewToken.
    #[serde(default)]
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
