use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, anyhow, bail};
use cliptrim_storage::atomic_json;
use hl_analysis::{
    AnalysisDocument, AnalyzeOptions, analyze_media, extract_video_frames, write_contact_sheet,
    write_rgb_png,
};
use hl_editlist::{EditList, Effect, RationalRate, RationalTime, validate_editlist};
use hl_render::input::VideoInput;
use hl_render::render::{RenderOptions, render_editlist};
use rmcp::handler::server::wrapper::{Json, Parameters};
use rmcp::{ErrorData as McpError, ServiceExt, schemars, tool, tool_router};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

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
        let mut keys = vec![hl_editlist::SpeedKeyframe {
            t: RationalTime::ZERO,
            speed: clip.time_map.speed_at(local_start),
            ease: hl_editlist::Ease::Linear,
        }];
        for key in &clip.time_map.keyframes {
            let t = key.t.seconds();
            if t > local_start + 1e-9 && t < local_end - 1e-9 {
                let mut shifted = *key;
                shifted.t = rational_seconds(t - local_start);
                keys.push(shifted);
            }
        }
        next.time_map.keyframes = keys;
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
    let total_duration: f64 = durations.iter().sum();
    let effect_count: usize = edit
        .tracks
        .first()
        .map(|t| t.clips.iter().map(|c| c.effects.len()).sum())
        .unwrap_or(0);
    let mut alignment = Vec::new();
    if let Some(track) = edit.tracks.first() {
        let mut cursor = 0.0;
        for (clip_index, clip) in track.clips.iter().enumerate() {
            if let Some(analysis_ref) = &clip.analysis_ref {
                let path = base_dir.join(&analysis_ref.path);
                if let Ok(text) = std::fs::read_to_string(&path)
                    && let Ok(analysis) = serde_json::from_str::<AnalysisDocument>(&text)
                {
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
            cursor += durations.get(clip_index).copied().unwrap_or(0.0);
        }
    }
    json!({
        "validation": validation_json(&report),
        "effectDensity": {
            "impactCount": effect_count,
            "durationSeconds": total_duration,
            "impactsPer10Seconds": if total_duration > 0.0 { effect_count as f64 / total_duration * 10.0 } else { 0.0 },
        },
        "audioAlignment": alignment,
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
            "{}:{}:{:?}:{}",
            media.display(),
            metadata.len(),
            metadata.modified().ok(),
            options_key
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
            sample_fps: input.sample_fps.unwrap_or(2.0),
            max_duration_seconds: input.max_duration_seconds,
            sample_width: input.sample_width.unwrap_or(320),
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
        if readback != edit {
            return Err(McpError::internal_error(
                "EditList readback mismatch; write is failed",
                None,
            ));
        }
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
        let output = match &input.output_path {
            Some(path) => self.write_path(path).map_err(err)?,
            None => self
                .write_path(&format!("renders/proxy-{transaction_id}.mp4"))
                .map_err(err)?,
        };
        if let Some(parent) = output.parent() {
            std::fs::create_dir_all(parent).map_err(|e| err(e.into()))?;
        }
        let mut segment = segment_editlist(&edit, input.start, input.end).map_err(err)?;
        segment.project.output.bitrate = segment.project.output.bitrate.min(4_000_000);
        let proxy_fps = RationalRate::new((fps * 1000.0).round() as u32, 1000);
        let segment_path = output.with_extension("segment.editlist.json");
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
            json!({"width": width, "height": height, "fps": fps, "outputPath": output.to_string_lossy()}),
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
