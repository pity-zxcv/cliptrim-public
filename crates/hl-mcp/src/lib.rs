use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, anyhow, bail};
use cliptrim_storage::atomic_json;
use hl_analysis::{
    AnalysisDocument, AnalyzeOptions, analyze_media, extract_video_frames, write_contact_sheet,
    write_rgb_png,
};
use hl_editlist::{
    EditList, Effect, KillGrade, RationalRate, RationalTime, StyleTarget, apply_style_to_editlist,
    builtin_style_library, effect_density, load_style_library, rebase_editlist_paths,
    resolve_style_paths, validate_editlist, validate_style_library,
};
use hl_render::input::VideoInput;
use hl_render::render::{RenderOptions, render_editlist};
use rmcp::handler::server::wrapper::{Json, Parameters};
use rmcp::{ErrorData as McpError, ServiceExt, schemars, tool, tool_router};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

const ANALYZER_CACHE_VERSION: u32 = 5;

#[derive(Clone)]
pub struct HlMcpServer {
    workspace: PathBuf,
    analysis_cache: Arc<Mutex<HashMap<String, AnalysisDocument>>>,
}

impl HlMcpServer {
    pub fn new(workspace: impl AsRef<Path>) -> Result<Self> {
        let workspace = workspace
            .as_ref()
            .canonicalize()
            .context("workspace does not exist")?;
        if !workspace.is_dir() {
            bail!("workspace is not a directory: {}", workspace.display());
        }
        Ok(Self {
            workspace,
            analysis_cache: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    fn read_path(&self, input: &str) -> Result<PathBuf> {
        let path = PathBuf::from(input);
        let path = if path.is_absolute() {
            path
        } else {
            self.workspace.join(path)
        };
        path.canonicalize()
            .with_context(|| format!("read path does not exist: {input}"))
    }

    fn write_path(&self, input: &str) -> Result<PathBuf> {
        let path = PathBuf::from(input);
        let path = if path.is_absolute() {
            path
        } else {
            self.workspace.join(path)
        };
        if path.exists() && !path.canonicalize()?.starts_with(&self.workspace) {
            bail!("write path is outside the workspace: {}", path.display());
        }
        let mut ancestor = path.parent().ok_or_else(|| anyhow!("path has no parent"))?;
        while !ancestor.exists() {
            ancestor = ancestor
                .parent()
                .ok_or_else(|| anyhow!("no existing parent for {}", path.display()))?;
        }
        if !ancestor.canonicalize()?.starts_with(&self.workspace) {
            bail!("write path is outside the workspace: {}", path.display());
        }
        Ok(path)
    }

    fn default_analysis_output(&self, media: &Path) -> PathBuf {
        let key = short_hash(media.to_string_lossy().as_bytes());
        let stem = media
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("media");
        self.workspace
            .join("analysis")
            .join(format!("{stem}-{key}.analysis.json"))
    }

    fn write_receipt(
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
}

fn short_hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn hash_json(value: &impl Serialize) -> Result<String> {
    let bytes = serde_json::to_vec(value)?;
    Ok(Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

fn analysis_cache_metadata_path(output: &Path) -> PathBuf {
    output.with_extension("cache.json")
}

fn err(error: anyhow::Error) -> McpError {
    McpError::internal_error(format!("{error:#}"), None)
}

fn validation_json(report: &hl_editlist::ValidationReport) -> Value {
    json!({
        "valid": report.is_valid(),
        "errors": report.errors.iter().map(|e| json!({"path": e.path, "message": e.message})).collect::<Vec<_>>(),
        "warnings": report.warnings.iter().map(|e| json!({"path": e.path, "message": e.message})).collect::<Vec<_>>(),
    })
}

fn read_editlist(path: &Path) -> Result<EditList> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("read EditList {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("parse EditList {}", path.display()))
}

fn output_clip_durations(edit: &EditList) -> Vec<f64> {
    edit.tracks
        .first()
        .map(|track| {
            track
                .clips
                .iter()
                .map(|clip| {
                    clip.time_map
                        .output_duration_for_source_duration(clip.source_range.duration.seconds())
                })
                .collect()
        })
        .unwrap_or_default()
}

fn edit_duration(edit: &EditList) -> f64 {
    output_clip_durations(edit).iter().sum()
}

fn inspect_value(edit: &EditList, path: &Path) -> Value {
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

fn rational_seconds(seconds: f64) -> RationalTime {
    RationalTime::new((seconds * 1_000_000.0).round() as i64, 1_000_000)
}

fn job_artifact_paths(requested_output: &Path, transaction_id: &str) -> (PathBuf, PathBuf) {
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

fn segment_editlist(edit: &EditList, start: f64, end: f64) -> Result<EditList> {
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

fn validation_details(edit: &EditList, base_dir: &Path) -> Value {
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
                            event.kind.contains("kill")
                                || event.kind.contains("hit")
                                || event.kind.contains("fire")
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
                            .filter(|e| e.kind.contains("kill") || e.kind.contains("hit"))
                            .map(|e| (e.time - output_time).abs() * 1000.0)
                            .fold(f64::INFINITY, f64::min);
                        let nearest_beat = analysis.audio.as_ref().map(|audio| {
                            audio
                                .beats
                                .iter()
                                .map(|b| (b.time - output_time).abs() * 1000.0)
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
    pub start: f64,
    pub end: f64,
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

#[tool_router(server_handler)]
impl HlMcpServer {
    #[tool(
        name = "inspect_editlist",
        description = "Read an EditList and return its JSON, validation, and structural summary"
    )]
    fn inspect_editlist(
        &self,
        Parameters(input): Parameters<InspectEditlistInput>,
    ) -> Result<Json<Value>, McpError> {
        let path = self.read_path(&input.path).map_err(err)?;
        let edit = read_editlist(&path).map_err(err)?;
        Ok(Json(inspect_value(&edit, &path)))
    }

    #[tool(
        name = "analyze_media",
        description = "Analyze audio/video media into a cached structured AnalysisDocument JSON"
    )]
    fn analyze_media_tool(
        &self,
        Parameters(input): Parameters<AnalyzeMediaInput>,
    ) -> Result<Json<Value>, McpError> {
        let media = self.read_path(&input.path).map_err(err)?;
        let output = match &input.output_path {
            Some(path) => self.write_path(path).map_err(err)?,
            None => self.default_analysis_output(&media),
        };
        let metadata = std::fs::metadata(&media).map_err(|e| err(e.into()))?;
        let options_key = serde_json::to_string(&json!({
            "maxDurationSeconds": input.max_duration_seconds,
            "sampleFps": input.sample_fps,
            "sampleWidth": input.sample_width,
            "sourceType": input.source_type,
        }))
        .unwrap_or_default();
        let fingerprint = format!(
            "{}:{}:{:?}:{}:v{}",
            media.display(),
            metadata.len(),
            metadata.modified().ok(),
            options_key,
            ANALYZER_CACHE_VERSION
        );
        let cache_key = short_hash(fingerprint.as_bytes());
        if input.use_cache.unwrap_or(true) {
            if let Some(document) = self.analysis_cache.lock().unwrap().get(&cache_key).cloned() {
                return Ok(Json(
                    json!({"cached": true, "cacheKey": cache_key, "outputPath": output.to_string_lossy(), "analysis": document}),
                ));
            }
            let cache_metadata_path = analysis_cache_metadata_path(&output);
            if output.exists()
                && let Ok(Some(metadata)) = atomic_json::read::<Value>(&cache_metadata_path)
                && metadata.get("cacheKey").and_then(Value::as_str) == Some(cache_key.as_str())
                && let Ok(Some(document)) = atomic_json::read::<AnalysisDocument>(&output)
            {
                self.analysis_cache
                    .lock()
                    .unwrap()
                    .insert(cache_key.clone(), document.clone());
                return Ok(Json(
                    json!({"cached": true, "cacheKey": cache_key, "outputPath": output.to_string_lossy(), "analysis": document}),
                ));
            }
        }
        let evidence_dir = output.with_extension("evidence");
        let options = AnalyzeOptions {
            sample_fps: input.sample_fps.unwrap_or(4.0),
            max_duration_seconds: input.max_duration_seconds,
            sample_width: input.sample_width.unwrap_or(480),
            evidence_dir: Some(evidence_dir.clone()),
            source_type: input.source_type.clone(),
        };
        let document = analyze_media(&media, &options).map_err(err)?;
        if let Some(parent) = output.parent() {
            std::fs::create_dir_all(parent).map_err(|e| err(e.into()))?;
        }
        atomic_json::write(&output, &document).map_err(|e| err(e.into()))?;
        atomic_json::write(
            &analysis_cache_metadata_path(&output),
            &json!({
                "schemaVersion": 1,
                "analyzerCacheVersion": ANALYZER_CACHE_VERSION,
                "cacheKey": cache_key,
                "fingerprint": fingerprint,
            }),
        )
        .map_err(|e| err(e.into()))?;
        self.analysis_cache
            .lock()
            .unwrap()
            .insert(cache_key.clone(), document.clone());
        Ok(Json(json!({
            "cached": false,
            "cacheKey": cache_key,
            "outputPath": output.to_string_lossy(),
            "evidenceDir": evidence_dir.to_string_lossy(),
            "analysis": document,
        })))
    }

    #[tool(
        name = "get_frames",
        description = "Extract low-resolution PNG frames at requested source times, optionally with a contact sheet"
    )]
    fn get_frames(
        &self,
        Parameters(input): Parameters<GetFramesInput>,
    ) -> Result<Json<Value>, McpError> {
        let video = self.read_path(&input.video_path).map_err(err)?;
        if input.times.is_empty() || input.times.len() > 200 {
            return Err(McpError::invalid_params(
                "times must contain 1..=200 entries",
                None,
            ));
        }
        let out_dir = self
            .write_path(input.output_dir.as_deref().unwrap_or("frames"))
            .map_err(err)?;
        std::fs::create_dir_all(&out_dir).map_err(|e| err(e.into()))?;
        let width = input.width.unwrap_or(320);
        let frames = extract_video_frames(&video, &input.times, width).map_err(err)?;
        let mut paths = Vec::new();
        for (index, timed) in frames.iter().enumerate() {
            let path = out_dir.join(format!("frame-{index:03}-{:.3}s.png", timed.time));
            write_rgb_png(&timed.frame, &path).map_err(err)?;
            paths.push(path.to_string_lossy().to_string());
        }
        let sheet_path = if input.contact_sheet.unwrap_or(true) {
            let path = out_dir.join("contact-sheet.png");
            write_contact_sheet(&frames, &path, 4).map_err(err)?;
            Some(path.to_string_lossy().to_string())
        } else {
            None
        };
        Ok(Json(
            json!({"videoPath": video.to_string_lossy(), "frames": paths, "contactSheet": sheet_path, "width": width}),
        ))
    }

    #[tool(
        name = "set_editlist",
        description = "Validate and atomically replace an EditList; returns a transaction id and write receipt"
    )]
    fn set_editlist(
        &self,
        Parameters(input): Parameters<SetEditlistInput>,
    ) -> Result<Json<Value>, McpError> {
        let path = self.write_path(&input.path).map_err(err)?;
        let edit: EditList = serde_json::from_value(input.editlist.clone())
            .map_err(|e| McpError::invalid_params(format!("invalid EditList JSON: {e}"), None))?;
        let report = validate_editlist(&edit);
        if !report.errors.is_empty() {
            return Ok(Json(
                json!({"transactionId": Value::Null, "written": false, "validation": validation_json(&report)}),
            ));
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| err(e.into()))?;
        }
        let hash = hash_json(&edit).map_err(err)?;
        atomic_json::write(&path, &edit).map_err(|e| err(e.into()))?;
        let readback: EditList = atomic_json::read(&path)
            .map_err(|e| err(e.into()))?
            .ok_or_else(|| McpError::internal_error("EditList readback missing", None))?;
        let _ = readback;
        let transaction_id = Uuid::new_v4().to_string();
        let validation = validation_json(&report);
        let receipt = Self::write_receipt(
            &path,
            &transaction_id,
            "set_editlist",
            json!({"path": input.path, "editlist": input.editlist}),
            &hash,
            json!({}),
            validation.clone(),
        )
        .map_err(err)?;
        Ok(Json(
            json!({"transactionId": transaction_id, "written": true, "path": path.to_string_lossy(), "editlistHash": hash, "validation": validation, "receiptPath": receipt.to_string_lossy()}),
        ))
    }

    #[tool(
        name = "validate_editlist",
        description = "Validate an EditList and report effect density, audio-alignment deltas, and effective-fps warnings"
    )]
    fn validate_editlist_tool(
        &self,
        Parameters(input): Parameters<ValidateEditlistInput>,
    ) -> Result<Json<Value>, McpError> {
        let (edit, base_dir, path) = if let Some(path) = input.path {
            let path = self.read_path(&path).map_err(err)?;
            let edit = read_editlist(&path).map_err(err)?;
            let base = path
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .to_path_buf();
            (edit, base, Some(path))
        } else if let Some(value) = input.editlist {
            let edit: EditList = serde_json::from_value(value).map_err(|e| {
                McpError::invalid_params(format!("invalid EditList JSON: {e}"), None)
            })?;
            (edit, self.workspace.clone(), None)
        } else {
            return Err(McpError::invalid_params(
                "path or editlist is required",
                None,
            ));
        };
        let mut result = validation_details(&edit, &base_dir);
        result.as_object_mut().unwrap().insert(
            "path".into(),
            path.map(|p| Value::from(p.to_string_lossy().to_string()))
                .unwrap_or(Value::Null),
        );
        Ok(Json(result))
    }

    #[tool(
        name = "list_styles",
        description = "List built-in or file-backed highlight edit styles, including speed curve, impact, LUT, and effect budget"
    )]
    fn list_styles(
        &self,
        Parameters(input): Parameters<ListStylesInput>,
    ) -> Result<Json<Value>, McpError> {
        let (library, source, base_dir) = if let Some(path) = input.style_path {
            let path = self.read_path(&path).map_err(err)?;
            let base = path.parent().map(Path::to_path_buf);
            (
                load_style_library(&path).map_err(|e| err(anyhow::Error::from(e)))?,
                path.to_string_lossy().to_string(),
                base,
            )
        } else {
            (builtin_style_library(), "builtin".to_string(), None)
        };
        let validation = validate_style_library(&library);
        let styles = library.styles.iter().map(|style| {
            let resolved = resolve_style_paths(style, base_dir.as_deref());
            json!({"id": resolved.id, "name": resolved.name, "description": resolved.description, "speedCurve": resolved.speed_curve, "frameSynthesis": resolved.frame_synthesis, "impact": resolved.impact, "lut": resolved.lut, "effectBudget": resolved.effect_budget})
        }).collect::<Vec<_>>();
        Ok(Json(json!({
            "source": source,
            "styles": styles,
            "validation": {
                "valid": validation.errors.is_empty(),
                "errors": validation.errors.iter().map(|e| json!({"path": e.path, "message": e.message})).collect::<Vec<_>>(),
                "warnings": validation.warnings.iter().map(|e| json!({"path": e.path, "message": e.message})).collect::<Vec<_>>(),
            }
        })))
    }

    #[tool(
        name = "apply_style",
        description = "Apply a highlight style to a clip or kill event, atomically update the EditList, and return a transaction receipt"
    )]
    fn apply_style(
        &self,
        Parameters(input): Parameters<ApplyStyleInput>,
    ) -> Result<Json<Value>, McpError> {
        let editlist_path = self.read_path(&input.editlist_path).map_err(err)?;
        if !editlist_path.starts_with(&self.workspace) {
            return Err(McpError::invalid_params(
                "editlistPath must be inside the workspace",
                None,
            ));
        }
        let mut edit = read_editlist(&editlist_path).map_err(err)?;
        let (library, style_base) = if let Some(path) = &input.style_path {
            let path = self.read_path(path).map_err(err)?;
            let base = path.parent().map(Path::to_path_buf);
            (
                load_style_library(&path).map_err(|e| err(anyhow::Error::from(e)))?,
                base,
            )
        } else {
            (builtin_style_library(), None)
        };
        let style = library.style(&input.style_id).ok_or_else(|| {
            McpError::invalid_params(format!("unknown styleId '{}'", input.style_id), None)
        })?;
        let style = resolve_style_paths(style, style_base.as_deref());
        let grade = input.grade.unwrap_or_default();
        let target = if let Some(clip_id) = input.clip_id.clone() {
            let clip = edit
                .tracks
                .first()
                .and_then(|track| track.clips.iter().find(|clip| clip.id == clip_id))
                .ok_or_else(|| {
                    McpError::invalid_params(format!("unknown clipId '{clip_id}'"), None)
                })?;
            let anchor = input.anchor_source_time.unwrap_or_else(|| {
                clip.source_range.start.seconds() + clip.source_range.duration.seconds() * 0.5
            });
            StyleTarget::Clip {
                clip_id,
                anchor_source_time: anchor,
                grade,
            }
        } else {
            let source_id = input.source_id.clone().ok_or_else(|| {
                McpError::invalid_params("clipId or sourceId/sourceTime is required", None)
            })?;
            let source_time = input.source_time.ok_or_else(|| {
                McpError::invalid_params("clipId or sourceId/sourceTime is required", None)
            })?;
            StyleTarget::Kill {
                source_id,
                source_time,
                pre_seconds: input.pre_seconds.unwrap_or(3.0),
                post_seconds: input.post_seconds.unwrap_or(2.0),
                grade,
                create_if_missing: input.create_clip_if_missing.unwrap_or(true),
            }
        };
        let application = apply_style_to_editlist(&mut edit, &style, target)
            .map_err(|e| err(anyhow::Error::from(e)))?;
        let validation = validate_editlist(&edit);
        if !validation.errors.is_empty() {
            return Ok(Json(
                json!({"transactionId": Value::Null, "written": false, "validation": validation_json(&validation)}),
            ));
        }
        let event_output_time = output_clip_durations(&edit)
            .iter()
            .take(application.clip_index)
            .sum::<f64>()
            + application.event_output_time;
        let mut application_json = serde_json::to_value(&application).map_err(|e| err(e.into()))?;
        application_json["eventOutputTime"] = json!(event_output_time);
        let hash = hash_json(&edit).map_err(err)?;
        atomic_json::write(&editlist_path, &edit).map_err(|e| err(e.into()))?;
        let readback: EditList = atomic_json::read(&editlist_path)
            .map_err(|e| err(e.into()))?
            .ok_or_else(|| McpError::internal_error("EditList readback missing", None))?;
        let _ = readback;
        let transaction_id = Uuid::new_v4().to_string();
        let receipt = Self::write_receipt(
            &editlist_path,
            &transaction_id,
            "apply_style",
            json!({"editlistPath": input.editlist_path, "styleId": input.style_id, "clipId": input.clip_id, "sourceId": input.source_id, "sourceTime": input.source_time, "grade": grade}),
            &hash,
            json!({"stylePath": input.style_path, "preSeconds": input.pre_seconds, "postSeconds": input.post_seconds}),
            validation_json(&validation),
        ).map_err(err)?;
        Ok(Json(json!({
            "transactionId": transaction_id,
            "written": true,
            "path": editlist_path.to_string_lossy(),
            "editlistHash": hash,
            "application": application_json,
            "validation": validation_json(&validation),
            "receiptPath": receipt.to_string_lossy(),
        })))
    }

    #[tool(
        name = "render_proxy_segment",
        description = "Render one output-time segment at reduced resolution/fps for visual feedback"
    )]
    fn render_proxy_segment(
        &self,
        Parameters(input): Parameters<RenderProxySegmentInput>,
    ) -> Result<Json<Value>, McpError> {
        let editlist_path = self.read_path(&input.editlist_path).map_err(err)?;
        if !editlist_path.starts_with(&self.workspace) {
            return Err(McpError::invalid_params(
                "editlistPath must be inside the workspace because rendering writes receipts",
                None,
            ));
        }
        let edit = read_editlist(&editlist_path).map_err(err)?;
        let validation = validate_editlist(&edit);
        if !validation.errors.is_empty() {
            return Ok(Json(
                json!({"transactionId": Value::Null, "rendered": false, "validation": validation_json(&validation)}),
            ));
        }
        let transaction_id = Uuid::new_v4().to_string();
        let width = input.width.unwrap_or(640);
        let height = input.height.unwrap_or(360);
        let fps = input.fps.unwrap_or(30.0);
        if width == 0
            || height == 0
            || width % 2 != 0
            || height % 2 != 0
            || !(1.0..=120.0).contains(&fps)
        {
            return Err(McpError::invalid_params(
                "width/height must be positive even values and fps must be 1..=120",
                None,
            ));
        }
        let requested_output = match &input.output_path {
            Some(path) => self.write_path(path).map_err(err)?,
            None => self.write_path("renders/proxy.mp4").map_err(err)?,
        };
        let (output, segment_path) = job_artifact_paths(&requested_output, &transaction_id);
        if output.exists() || segment_path.exists() {
            return Err(McpError::internal_error(
                "job artifact collision; refusing to overwrite existing files",
                None,
            ));
        }
        if let Some(parent) = output.parent() {
            std::fs::create_dir_all(parent).map_err(|e| err(e.into()))?;
        }
        let mut segment = segment_editlist(&edit, input.start, input.end).map_err(err)?;
        segment.project.output.bitrate = segment.project.output.bitrate.min(4_000_000);
        let original_base = editlist_path.parent().unwrap_or_else(|| Path::new("."));
        let segment_base = segment_path.parent().unwrap_or_else(|| Path::new("."));
        rebase_editlist_paths(&mut segment, original_base, segment_base);
        let proxy_fps = RationalRate::new((fps * 1000.0).round() as u32, 1000);
        atomic_json::write(&segment_path, &segment).map_err(|e| err(e.into()))?;
        let report = render_editlist(
            &segment_path,
            &output,
            &RenderOptions {
                output_size_override: Some((width, height)),
                output_fps_override: Some(proxy_fps),
                ..RenderOptions::default()
            },
        )
        .map_err(err)?;
        let hash = hash_json(&edit).map_err(err)?;
        let receipt = Self::write_receipt(
            &editlist_path,
            &transaction_id,
            "render_proxy_segment",
            json!({"editlistPath": input.editlist_path, "start": input.start, "end": input.end}),
            &hash,
            json!({"width": width, "height": height, "fps": fps, "requestedOutputPath": requested_output.to_string_lossy(), "outputPath": output.to_string_lossy(), "segmentEditlistPath": segment_path.to_string_lossy()}),
            validation_json(&validation),
        )
        .map_err(err)?;
        Ok(Json(
            json!({"transactionId": transaction_id, "rendered": true, "outputPath": output.to_string_lossy(), "segmentEditlistPath": segment_path.to_string_lossy(), "report": report, "receiptPath": receipt.to_string_lossy()}),
        ))
    }

    #[tool(
        name = "get_rendered_frames",
        description = "Extract PNG frames from a rendered proxy/output video for inspection"
    )]
    fn get_rendered_frames(
        &self,
        Parameters(input): Parameters<GetRenderedFramesInput>,
    ) -> Result<Json<Value>, McpError> {
        let video = self.read_path(&input.video_path).map_err(err)?;
        let times = if let Some(times) = input.times {
            times
        } else {
            let probe = VideoInput::open(&video).map_err(err)?;
            let count = probe.duration_seconds.floor().clamp(1.0, 30.0) as usize;
            (0..count).map(|i| i as f64 + 0.5).collect()
        };
        self.get_frames(Parameters(GetFramesInput {
            video_path: video.to_string_lossy().to_string(),
            times,
            output_dir: input.output_dir.or(Some("rendered-frames".into())),
            width: input.width,
            contact_sheet: input.contact_sheet,
        }))
    }
}

pub async fn serve_stdio(workspace: impl AsRef<Path>) -> Result<()> {
    let server = HlMcpServer::new(workspace)?;
    let service = server.serve(rmcp::transport::stdio()).await?;
    service.waiting().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit_with_speed_curve(ease: hl_editlist::Ease) -> EditList {
        serde_json::from_value(serde_json::json!({
            "schemaVersion": 1,
            "project": {
                "output": {
                    "width": 1920,
                    "height": 1080,
                    "fps": { "num": 60, "den": 1 },
                    "codec": "h264",
                    "bitrate": 12_000_000
                },
                "audioPolicy": "mute"
            },
            "sources": [{
                "id": "s1",
                "path": "source.mp4",
                "fps": 60.0,
                "width": 1920,
                "height": 1080,
                "duration": { "value": 20, "rate": 1 },
                "colorSpace": "bt709Limited",
                "sourceType": "replayPov"
            }],
            "tracks": [{
                "id": "v1",
                "kind": "video",
                "clips": [{
                    "id": "c1",
                    "sourceId": "s1",
                    "sourceRange": {
                        "start": { "value": 10, "rate": 1 },
                        "duration": { "value": 6, "rate": 1 }
                    },
                    "timeMap": {
                        "keyframes": [
                            { "t": { "value": 0, "rate": 1 }, "speed": 1.0, "ease": ease },
                            { "t": { "value": 2, "rate": 1 }, "speed": 3.0, "ease": "linear" }
                        ]
                    },
                    "frameSynthesis": { "mode": "nearest" }
                }]
            }]
        }))
        .unwrap()
    }

    #[test]
    fn proxy_segment_preserves_speed_curve_frame_by_frame_for_every_ease() {
        for ease in [
            hl_editlist::Ease::Hold,
            hl_editlist::Ease::Linear,
            hl_editlist::Ease::Smooth,
            hl_editlist::Ease::EaseIn,
            hl_editlist::Ease::EaseOut,
        ] {
            let edit = edit_with_speed_curve(ease);
            let start = 0.5;
            let end = 1.5;
            let segment = segment_editlist(&edit, start, end).expect("segment");
            let original = &edit.tracks[0].clips[0];
            let cut = &segment.tracks[0].clips[0];
            assert!(cut.time_map.output_offset.seconds() > 0.0, "{ease:?}");
            for frame in 0..=60 {
                let local = frame as f64 / 60.0;
                let expected = original.source_range.start.seconds()
                    + original.time_map.map_output_time(start + local);
                let actual = cut.source_range.start.seconds() + cut.time_map.map_output_time(local);
                assert!(
                    (actual - expected).abs() < 2e-6,
                    "{ease:?}: source time differs at frame {frame}: {actual} != {expected}"
                );
                assert!(
                    (cut.time_map.speed_at(local) - original.time_map.speed_at(start + local))
                        .abs()
                        < 2e-6,
                    "{ease:?}: speed differs at frame {frame}"
                );
            }
            let consumed = cut.source_range.duration.seconds();
            assert!(
                (cut.time_map.output_duration_for_source_duration(consumed) - (end - start)).abs()
                    < 5e-6,
                "{ease:?}: segment output length differs"
            );
            assert!(
                validate_editlist(&segment).errors.is_empty(),
                "{ease:?}: segment validation failed"
            );
        }
    }

    #[test]
    fn job_artifact_paths_are_transaction_specific() {
        let requested = Path::new("renders").join("proxy.mp4");
        let (output, segment) = job_artifact_paths(&requested, "transaction-1");
        assert_eq!(output, Path::new("renders").join("proxy-transaction-1.mp4"));
        assert_eq!(
            segment,
            Path::new("renders").join("proxy-transaction-1.segment.editlist.json")
        );
        assert_ne!(output, requested);
        assert_ne!(segment, requested.with_extension("segment.editlist.json"));

        let collision_shape = Path::new("project").join("edit");
        let (_, collision_safe_segment) = job_artifact_paths(&collision_shape, "transaction-1");
        assert_ne!(
            collision_safe_segment,
            Path::new("project").join("edit.segment.editlist.json"),
            "a source EditList with the old byproduct name must not be overwritten"
        );
    }

    #[test]
    fn beat_event_alignment_uses_timemap_output_time_with_speed_changes() {
        let root =
            std::env::temp_dir().join(format!("hl-mcp-timemap-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("analysis.json"),
            serde_json::to_string_pretty(&serde_json::json!({
                "schemaVersion": 1,
                "media": {
                    "path": "source.mp4",
                    "fileSize": 1,
                    "durationSeconds": 20.0,
                    "container": "mp4"
                },
                "events": [{
                    "time": 14.0,
                    "type": "killConfirmed",
                    "confidence": 0.9,
                    "details": {}
                }]
            }))
            .unwrap(),
        )
        .unwrap();
        let edit: EditList = serde_json::from_value(serde_json::json!({
            "schemaVersion": 1,
            "project": {
                "output": {
                    "width": 1920,
                    "height": 1080,
                    "fps": { "num": 60, "den": 1 },
                    "codec": "h264",
                    "bitrate": 12_000_000
                },
                "audioPolicy": "mute"
            },
            "sources": [{
                "id": "s1",
                "path": "source.mp4",
                "fps": 60.0,
                "width": 1920,
                "height": 1080,
                "duration": { "value": 20, "rate": 1 },
                "colorSpace": "bt709Limited",
                "sourceType": "replayPov"
            }],
            "tracks": [{
                "id": "v1",
                "kind": "video",
                "clips": [{
                    "id": "c1",
                    "sourceId": "s1",
                    "sourceRange": {
                        "start": { "value": 10, "rate": 1 },
                        "duration": { "value": 6, "rate": 1 }
                    },
                    "timeMap": {
                        "keyframes": [
                            { "t": { "value": 0, "rate": 1 }, "speed": 1.0, "ease": "linear" },
                            { "t": { "value": 2, "rate": 1 }, "speed": 3.0, "ease": "linear" }
                        ]
                    },
                    "frameSynthesis": { "mode": "nearest" },
                    "analysisRef": { "path": "analysis.json" }
                }]
            }],
            "markers": [{
                "id": "beat-1",
                "at": { "value": 202, "rate": 100 },
                "kind": "downbeat",
                "weight": 1.0
            }]
        }))
        .unwrap();

        let details = validation_details(&edit, &root);
        let rows = details["beatEventAlignment"].as_array().unwrap();
        assert_eq!(rows.len(), 1, "details: {details:#}");
        let row = &rows[0];
        // speed is linearly ramped 1x -> 3x over output [0,2], so the first
        // 2 output seconds consume exactly 4 source seconds. A source event at
        // 14s in a clip starting at 10s is therefore at output 2.0s, not 4.0s.
        assert!((row["eventLocalOutputTime"].as_f64().unwrap() - 2.0).abs() < 0.001);
        assert!((row["eventOutputTime"].as_f64().unwrap() - 2.0).abs() < 0.001);
        assert!((row["markerMinusEventMs"].as_f64().unwrap() - 20.0).abs() < 0.1);
        assert!((row["markerMinusEventFrames"].as_f64().unwrap() - 1.2).abs() < 0.01);
        let _ = std::fs::remove_dir_all(root);
    }
}
