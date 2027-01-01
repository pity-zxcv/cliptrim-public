//! Final export jobs for the MCP server.
//!
//! The job orchestration is MCP-specific, but every frame is rendered through
//! the shared hl-render typed EditList path. Variants clone the EditList in
//! memory; the authored EditList file is never mutated for delivery output.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Result, anyhow};
use hl_editlist::{
    Delivery, DeliveryAspect, DeliveryMode, EditList, RationalRate, resolve_editlist_path,
};
use hl_render::render::{
    RenderCancelCallback, RenderOptions, RenderStage, render_typed_editlist_with_progress,
};
use rmcp::handler::server::wrapper::Json;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::tool_support::{
    ToolError, err, internal_error_with_context, invalid_input, read_editlist, validation_json,
};

#[derive(Clone, Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RenderExportVariantInput {
    /// Stable variant name used in progress and default output file names.
    pub name: Option<String>,
    /// Exact output file for this variant. Generated artifacts may be outside the workspace, but source media/EditLists are never overwritten.
    pub output_path: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<f64>,
    pub bitrate: Option<u32>,
    pub encoder: Option<hl_editlist::EncoderKind>,
    pub encoder_quality: Option<hl_editlist::EncoderQuality>,
    pub delivery_aspect: Option<DeliveryAspect>,
    pub delivery_mode: Option<DeliveryMode>,
}

#[derive(Debug, Clone, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AudioMasteringExportInput {
    /// Set false to disable final loudness normalization/true-peak limiting
    /// for this export. Default true.
    pub enabled: Option<bool>,
    /// Integrated loudness target. Default -14.0.
    pub target_loudness_lufs: Option<f64>,
    /// True-peak ceiling. Default -1.0.
    pub true_peak_limit_dbtp: Option<f64>,
    /// Cap for positive loudness correction. Default +12 dB.
    pub max_gain_db: Option<f64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RenderExportInput {
    pub editlist_path: String,
    /// Final master-bus loudness/peak safety for every variant in this export.
    /// Omit for defaults (-14 LUFS guide, -1 dBTP ceiling); enabled=false restores legacy clipping.
    pub audio_mastering: Option<AudioMasteringExportInput>,
    /// Exact output file for one variant. With multiple variants this is a
    /// directory or base file path; per-variant outputPath values win.
    pub output_path: Option<String>,
    /// Optional export-time variants. The EditList file is not changed.
    pub variants: Option<Vec<RenderExportVariantInput>>,
    /// Start and wait for completion. Omit/false returns a jobId immediately.
    pub wait: Option<bool>,
    /// Allow replacing earlier rendered files at the exact requested paths.
    /// The source EditList and source media are never overwritten.
    pub overwrite: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct GetRenderExportStatusInput {
    pub job_id: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CancelRenderExportInput {
    pub job_id: String,
}

#[derive(Clone, Debug)]
pub(crate) struct RenderExportItemState {
    pub(crate) name: String,
    pub(crate) output_path: PathBuf,
    pub(crate) status: String,
    pub(crate) stage: String,
    pub(crate) completed_frames: usize,
    pub(crate) total_frames: usize,
    pub(crate) error: Option<Value>,
    pub(crate) report: Option<Value>,
}

#[derive(Clone, Debug)]
pub(crate) struct RenderExportJobState {
    pub(crate) editlist_path: PathBuf,
    pub(crate) items: Vec<RenderExportItemState>,
}

pub(crate) struct RenderExportJobControl {
    pub(crate) state: Mutex<RenderExportJobState>,
    pub(crate) cancel: AtomicBool,
    pub(crate) audio_mastering: hl_render::audio_mastering::AudioMasteringOptions,
}

pub(crate) type RenderExportJobs = Arc<Mutex<HashMap<String, Arc<RenderExportJobControl>>>>;

#[derive(Clone)]
struct PlannedVariant {
    name: String,
    output_path: PathBuf,
    replace_existing: bool,
    edit: EditList,
}

fn stage_name(stage: RenderStage) -> &'static str {
    match stage {
        RenderStage::Preparation => "preparation",
        RenderStage::Synthesis => "synthesis",
        RenderStage::Encoding => "encoding",
        RenderStage::Mux => "mux",
        RenderStage::Validation => "validation",
    }
}

fn item_json(item: &RenderExportItemState) -> Value {
    json!({
        "name": item.name,
        "status": item.status,
        "stage": item.stage,
        "outputPath": item.output_path.to_string_lossy(),
        "progress": {
            "completedFrames": item.completed_frames,
            "totalFrames": item.total_frames,
            "ratio": if item.total_frames == 0 { 0.0 } else { item.completed_frames as f64 / item.total_frames as f64 },
        },
        "error": item.error,
        "report": item.report,
    })
}

pub(crate) fn render_export_status_json(job_id: &str, state: &RenderExportJobState) -> Value {
    let completed = items_completed(&state.items);
    let failed = state
        .items
        .iter()
        .filter(|item| item.status == "failed")
        .count();
    let cancelled = state
        .items
        .iter()
        .filter(|item| item.status == "cancelled")
        .count();
    let running = state
        .items
        .iter()
        .filter(|item| item.status == "running")
        .count();
    let status = if cancelled > 0 {
        "cancelled"
    } else if failed > 0 && completed + failed == state.items.len() {
        "failed"
    } else if completed == state.items.len() {
        "completed"
    } else if running > 0 || completed + failed + cancelled < state.items.len() {
        "running"
    } else {
        "pending"
    };
    let frames_done: usize = state.items.iter().map(|item| item.completed_frames).sum();
    let frames_total: usize = state.items.iter().map(|item| item.total_frames).sum();
    json!({
        "jobId": job_id,
        "status": status,
        "editlistPath": state.editlist_path.to_string_lossy(),
        "progress": {
            "variants": state.items.len(),
            "completed": completed,
            "failed": failed,
            "cancelled": cancelled,
            "framesDone": frames_done,
            "framesTotal": frames_total,
            "ratio": if frames_total == 0 { 0.0 } else { frames_done as f64 / frames_total as f64 },
        },
        "items": state.items.iter().map(item_json).collect::<Vec<_>>(),
    })
}

fn items_completed(items: &[RenderExportItemState]) -> usize {
    items
        .iter()
        .filter(|item| item.status == "completed")
        .count()
}

fn snapshot(job: &Arc<RenderExportJobControl>) -> RenderExportJobState {
    job.state.lock().unwrap().clone()
}

fn update_item<F>(job: &Arc<RenderExportJobControl>, index: usize, update: F)
where
    F: FnOnce(&mut RenderExportItemState),
{
    if let Some(item) = job.state.lock().unwrap().items.get_mut(index) {
        update(item);
    }
}

fn export_error(message: &str, next: &str, retryable: bool) -> Value {
    json!({
        "code": "render_export_failed",
        "field": "outputPath",
        "message": message,
        "next": next,
        "retryable": retryable,
    })
}

fn render_one_variant(
    job: Arc<RenderExportJobControl>,
    index: usize,
    variant: PlannedVariant,
    base_dir: PathBuf,
) -> Result<()> {
    update_item(&job, index, |item| {
        item.status = "running".into();
        item.stage = "preparation".into();
    });
    let cancel = Arc::new({
        let job = job.clone();
        move || job.cancel.load(Ordering::Relaxed)
    });
    let progress = {
        let job = job.clone();
        Arc::new(move |done: usize, total: usize| {
            update_item(&job, index, |item| {
                item.completed_frames = done;
                item.total_frames = total;
                item.stage = "synthesis".into();
            });
        })
    };
    let stage = {
        let job = job.clone();
        Arc::new(move |stage: RenderStage| {
            update_item(&job, index, |item| {
                item.stage = stage_name(stage).into();
            });
        })
    };
    let mut edit = variant.edit;
    // Export cancellation is implemented at frame boundaries in the serial
    // shared renderer. Packet-copy/smart and child-process parallel strategies
    // cannot receive the in-process callback, so exports deliberately use the
    // same full render path for every variant.
    edit.smart_render = None;
    let mut options = RenderOptions {
        parallel_encode: false,
        cancel: Some(RenderCancelCallback(cancel)),
        audio_mastering: job.audio_mastering,
        ..RenderOptions::default()
    };
    options.amf_queue_depth = options.amf_queue_depth.max(1);
    // 既存の完成品はレンダー完了まで保持する。失敗時の一時出力は
    // レンダラーが管理し、成功時にだけ同じディレクトリで置換する。
    let staging = variant.replace_existing.then(|| {
        variant
            .output_path
            .with_file_name(format!(".hl-{}.mp4", Uuid::new_v4()))
    });
    let result = render_typed_editlist_with_progress(
        &edit,
        &base_dir,
        staging.as_deref().unwrap_or(&variant.output_path),
        &options,
        Some(progress),
        Some(stage),
    )
    .and_then(|mut report| {
        if let Some(temp) = staging {
            if job.cancel.load(Ordering::Relaxed) {
                let _ = std::fs::remove_file(temp);
                return Err(anyhow!("export cancelled"));
            }
            if let Err(error) = std::fs::rename(&temp, &variant.output_path) {
                let _ = std::fs::remove_file(temp);
                return Err(error.into());
            }
            report.output_path = variant.output_path.to_string_lossy().into_owned();
        }
        Ok(report)
    });
    match result {
        Ok(report) => {
            let value = serde_json::to_value(&report).unwrap_or(Value::Null);
            update_item(&job, index, |item| {
                item.status = "completed".into();
                item.stage = "completed".into();
                item.completed_frames = item.total_frames.max(item.completed_frames);
                item.report = Some(value);
            });
            Ok(())
        }
        Err(error) => {
            let cancelled = job.cancel.load(Ordering::Relaxed);
            update_item(&job, index, |item| {
                item.status = if cancelled { "cancelled" } else { "failed" }.into();
                item.stage = item.status.clone();
                item.error = Some(export_error(
                    &format!("{error:#}"),
                    if cancelled {
                        "The export was cancelled; start render_export again if the output is still needed"
                    } else {
                        "Check the render error, source media, encoder availability, and output path, then retry"
                    },
                    !cancelled,
                ));
            });
            Err(error)
        }
    }
}

fn validate_variant_inputs(input: &RenderExportInput) -> std::result::Result<(), ToolError> {
    if let Some(variants) = &input.variants {
        if variants.is_empty() || variants.len() > 4 {
            return Err(invalid_input(
                "variants",
                "variants must contain 1..=4 entries",
                "Use one variant for a single export, or up to four named variants such as 16x9 and 9x16",
                Some(json!({"code": "invalid_variant_count"})),
            ));
        }
        for variant in variants {
            if let Some(fps) = variant.fps
                && (!fps.is_finite() || !(24.0..=240.0).contains(&fps))
            {
                return Err(invalid_input(
                    "variants[].fps",
                    "variant fps must be in the range 24..=240",
                    "Use the project frame rate or a supported delivery frame rate",
                    Some(json!({"code": "invalid_fps"})),
                ));
            }
        }
    }
    Ok(())
}

pub(crate) fn normalized_compare_path(path: &Path) -> String {
    let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let text = path.to_string_lossy().replace('\\', "/");
    text.strip_prefix("//?/")
        .unwrap_or(&text)
        .trim_end_matches('/')
        .to_ascii_lowercase()
}

fn variant_output_path(
    artifact_write_path: &dyn Fn(&str) -> Result<PathBuf>,
    input_output: Option<&str>,
    variant_output: Option<&str>,
    multiple: bool,
    name: &str,
) -> Result<PathBuf> {
    if let Some(path) = variant_output {
        return artifact_write_path(path);
    }
    let base = input_output.unwrap_or("renders/export.mp4");
    if !multiple {
        return artifact_write_path(base);
    }
    let base_path = artifact_write_path(base)?;
    let looks_like_file = base_path.extension().is_some();
    let (directory, stem, extension) = if looks_like_file {
        (
            base_path
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .to_path_buf(),
            base_path
                .file_stem()
                .and_then(|value| value.to_str())
                .unwrap_or("export")
                .to_string(),
            base_path
                .extension()
                .and_then(|value| value.to_str())
                .unwrap_or("mp4")
                .to_string(),
        )
    } else {
        (base_path, "export".to_string(), "mp4".to_string())
    };
    Ok(directory.join(format!("{stem}-{name}.{extension}")))
}

pub(crate) async fn start_render_export(
    jobs: &RenderExportJobs,
    input: RenderExportInput,
    read_path: impl Fn(&str) -> Result<PathBuf>,
    artifact_write_path: impl Fn(&str) -> Result<PathBuf>,
) -> std::result::Result<Json<Value>, ToolError> {
    validate_variant_inputs(&input)?;
    let editlist_path = read_path(&input.editlist_path).map_err(|error| {
        internal_error_with_context(
            error,
            "editlist_path_read_failed",
            Some("editlistPath"),
            "Pass a readable EditList inside the MCP workspace",
        )
    })?;
    let edit = read_editlist(&editlist_path).map_err(err)?;
    let validation = hl_editlist::validate_editlist(&edit);
    if !validation.errors.is_empty() {
        return Err(invalid_input(
            "editlistPath",
            "EditList validation failed before export",
            "Fix validation errors first; render_proxy_segment is only for preview confirmation and is not a final export",
            Some(
                json!({"code": "editlist_validation_failed", "validation": validation_json(&validation)}),
            ),
        ));
    }
    let overwrite = input.overwrite.unwrap_or(false);
    let mastering = {
        let defaults = hl_render::audio_mastering::AudioMasteringOptions::default();
        match &input.audio_mastering {
            None => defaults,
            Some(requested) => hl_render::audio_mastering::AudioMasteringOptions {
                enabled: requested.enabled.unwrap_or(defaults.enabled),
                target_loudness_lufs: requested
                    .target_loudness_lufs
                    .unwrap_or(defaults.target_loudness_lufs),
                true_peak_limit_dbtp: requested
                    .true_peak_limit_dbtp
                    .unwrap_or(defaults.true_peak_limit_dbtp),
                max_gain_db: requested.max_gain_db.unwrap_or(defaults.max_gain_db),
            },
        }
    };
    let variant_inputs = input.variants.clone().unwrap_or_else(|| {
        vec![RenderExportVariantInput {
            name: Some("default".into()),
            output_path: input.output_path.clone(),
            width: None,
            height: None,
            fps: None,
            bitrate: None,
            encoder: None,
            encoder_quality: None,
            delivery_aspect: None,
            delivery_mode: None,
        }]
    });
    let multiple = variant_inputs.len() > 1;
    let mut used_names = std::collections::HashSet::new();
    let mut planned = Vec::new();
    let mut output_paths = std::collections::HashSet::new();
    for (index, variant_input) in variant_inputs.iter().enumerate() {
        let name = variant_input
            .name
            .clone()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| format!("variant-{}", index + 1));
        if !used_names.insert(name.clone()) {
            return Err(invalid_input(
                "variants[].name",
                format!("duplicate variant name '{name}'"),
                "Use stable unique names such as 16x9 and 9x16",
                Some(json!({"code": "duplicate_variant_name"})),
            ));
        }
        let output_path = variant_output_path(
            &artifact_write_path,
            input.output_path.as_deref(),
            variant_input.output_path.as_deref(),
            multiple,
            &name,
        )
        .map_err(|error| {
            internal_error_with_context(
                error,
                "output_path_invalid",
                Some("outputPath"),
                "Choose a writable .mp4 artifact path; generated exports may be outside the workspace but must not overwrite inputs",
            )
        })?;
        let output_key = normalized_compare_path(&output_path);
        if output_key == normalized_compare_path(&editlist_path) {
            return Err(invalid_input(
                "outputPath",
                "outputPath would overwrite the source EditList",
                "Choose a separate .mp4 artifact path",
                Some(json!({"code": "output_would_overwrite_input", "inputKind": "editlist"})),
            ));
        }
        if output_path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_none_or(|extension| !extension.eq_ignore_ascii_case("mp4"))
        {
            return Err(invalid_input(
                "outputPath",
                "render_export outputPath must end in .mp4",
                "Choose an .mp4 artifact path; render_export writes MP4 files",
                Some(json!({"code": "invalid_output_extension"})),
            ));
        }
        let editlist_base = editlist_path.parent().unwrap_or_else(|| Path::new("."));
        if let Some(source) = edit.sources.iter().find(|source| {
            normalized_compare_path(&resolve_editlist_path(editlist_base, &source.path))
                == output_key
        }) {
            return Err(invalid_input(
                "outputPath",
                format!("outputPath would overwrite source media '{}'", source.path),
                "Choose a separate .mp4 artifact path; source media is never overwritten",
                Some(
                    json!({"code": "output_would_overwrite_input", "inputKind": "sourceMedia", "sourceId": source.id}),
                ),
            ));
        }
        if let Some(track) = edit.audio_tracks.iter().find(|track| {
            normalized_compare_path(&resolve_editlist_path(editlist_base, &track.path))
                == output_key
        }) {
            return Err(invalid_input(
                "outputPath",
                format!(
                    "outputPath would overwrite audio track media '{}'",
                    track.path
                ),
                "Choose a separate .mp4 artifact path; source audio is never overwritten",
                Some(
                    json!({"code": "output_would_overwrite_input", "inputKind": "audioTrack", "trackId": track.id}),
                ),
            ));
        }
        if !output_paths.insert(output_key) {
            return Err(invalid_input(
                "outputPath",
                format!(
                    "two export variants write the same output '{}'",
                    output_path.display()
                ),
                "Give each variant a distinct exact outputPath or distinct name",
                Some(json!({"code": "duplicate_output_path"})),
            ));
        }
        let replace_existing = output_path.exists();
        if replace_existing && !overwrite {
            return Err(invalid_input(
                "outputPath",
                format!("output '{}' already exists", output_path.display()),
                "Choose a new exact outputPath, or pass overwrite=true when replacing a previously rendered artifact is intended",
                Some(json!({"code": "output_exists", "retryable": false})),
            ));
        }
        if let Some(parent) = output_path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                internal_error_with_context(
                    anyhow!(error),
                    "output_directory_failed",
                    Some("outputPath"),
                    "Check workspace write permissions for the export directory",
                )
            })?;
        }
        let mut variant_edit = edit.clone();
        let output = &mut variant_edit.project.output;
        if let Some(width) = variant_input.width {
            output.width = width;
        }
        if let Some(height) = variant_input.height {
            output.height = height;
        }
        if let Some(fps) = variant_input.fps {
            output.fps = RationalRate::new((fps * 1000.0).round() as u32, 1000);
        }
        if let Some(bitrate) = variant_input.bitrate {
            output.bitrate = bitrate;
        }
        if let Some(encoder) = variant_input.encoder {
            output.encoder = encoder;
        }
        if let Some(quality) = variant_input.encoder_quality {
            output.encoder_quality = quality;
        }
        if variant_input.delivery_aspect.is_some() || variant_input.delivery_mode.is_some() {
            let current = variant_edit.delivery;
            variant_edit.delivery = Some(Delivery {
                aspect: variant_input
                    .delivery_aspect
                    .or_else(|| current.as_ref().map(|delivery| delivery.aspect))
                    .unwrap_or(DeliveryAspect::Wide16x9),
                mode: variant_input
                    .delivery_mode
                    .or_else(|| current.as_ref().map(|delivery| delivery.mode))
                    .unwrap_or(DeliveryMode::CropCenter),
            });
        }
        planned.push(PlannedVariant {
            name: name.clone(),
            output_path: output_path.clone(),
            replace_existing,
            edit: variant_edit,
        });
    }

    let job_id = Uuid::new_v4().to_string();
    let job = Arc::new(RenderExportJobControl {
        state: Mutex::new(RenderExportJobState {
            editlist_path: editlist_path.clone(),
            items: planned
                .iter()
                .map(|variant| RenderExportItemState {
                    name: variant.name.clone(),
                    output_path: variant.output_path.clone(),
                    status: "pending".into(),
                    stage: "pending".into(),
                    completed_frames: 0,
                    total_frames: 0,
                    error: None,
                    report: None,
                })
                .collect(),
        }),
        cancel: AtomicBool::new(false),
        audio_mastering: mastering,
    });
    jobs.lock().unwrap().insert(job_id.clone(), job.clone());
    let base_dir = editlist_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    {
        let job = job.clone();
        let job_id_inner = job_id.clone();
        let jobs_inner = jobs.clone();
        tokio::spawn(async move {
            let mut handles = Vec::new();
            for (index, variant) in planned.into_iter().enumerate() {
                let job = job.clone();
                let base_dir = base_dir.clone();
                handles.push(tokio::spawn(async move {
                    // タスク自体の異常終了（panic など）でも項目を failed に
                    // 更新できるよう、外側にジョブと番号を残す（監査 hl#25）。
                    let job_outer = job.clone();
                    let index_outer = index;
                    let blocking = tokio::task::spawn_blocking(move || {
                        render_one_variant(job, index, variant, base_dir)
                    })
                    .await;
                    if let Err(join_error) = blocking {
                        tracing_error(&format!("render worker join failed: {join_error}"));
                        update_item(&job_outer, index_outer, |item| {
                            // すでに終了状態なら上書きしない（異常後に結果だけ
                            // 届いた経路を残す）。
                            if matches!(
                                item.status.as_str(),
                                "completed" | "failed" | "cancelled"
                            ) {
                                return;
                            }
                            item.status = "failed".into();
                            item.stage = "failed".into();
                            item.error = Some(export_error(
                                &format!("render worker terminated abnormally: {join_error}"),
                                "Retry the export; if the abnormal termination repeats, inspect the render worker panic details",
                                true,
                            ));
                        });
                    }
                }));
            }
            for handle in handles {
                let _ = handle.await;
            }
            // Keep completed job state in memory for status polling. The map is
            // bounded by the MCP process lifetime and job artifacts stay exact.
            let _ = jobs_inner;
            let _ = job_id_inner;
        });
    }

    if input.wait.unwrap_or(false) {
        loop {
            let state = snapshot(&job);
            if state
                .items
                .iter()
                .all(|item| matches!(item.status.as_str(), "completed" | "failed" | "cancelled"))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    let state = snapshot(&job);
    let mut response = render_export_status_json(&job_id, &state);
    response["exactOutputPaths"] = json!(
        state
            .items
            .iter()
            .map(|item| item.output_path.to_string_lossy().to_string())
            .collect::<Vec<_>>()
    );
    response["editlistMutated"] = json!(false);
    response["next"] = json!(
        "Poll get_render_export_status with jobId; use cancel_render_export only to stop this render job. inspect_rendered_media can verify the exact output files after completion."
    );
    Ok(Json(response))
}

fn tracing_error(message: &str) {
    eprintln!("hl-mcp render export worker error: {message}");
}

pub(crate) fn get_render_export_status(
    jobs: &RenderExportJobs,
    input: GetRenderExportStatusInput,
) -> std::result::Result<Json<Value>, ToolError> {
    let job = jobs
        .lock()
        .unwrap()
        .get(&input.job_id)
        .cloned()
        .ok_or_else(|| {
            invalid_input(
                "jobId",
                format!("unknown render export job '{}'", input.job_id),
                "Use a jobId returned by render_export in this same MCP server process",
                Some(json!({"code": "unknown_render_export_job"})),
            )
        })?;
    Ok(Json(render_export_status_json(
        &input.job_id,
        &snapshot(&job),
    )))
}

pub(crate) fn cancel_render_export(
    jobs: &RenderExportJobs,
    input: CancelRenderExportInput,
) -> std::result::Result<Json<Value>, ToolError> {
    let job = jobs
        .lock()
        .unwrap()
        .get(&input.job_id)
        .cloned()
        .ok_or_else(|| {
            invalid_input(
                "jobId",
                format!("unknown render export job '{}'", input.job_id),
                "Use a jobId returned by render_export in this same MCP server process",
                Some(json!({"code": "unknown_render_export_job"})),
            )
        })?;
    job.cancel.store(true, Ordering::Relaxed);
    let mut value = render_export_status_json(&input.job_id, &snapshot(&job));
    value["cancelRequested"] = json!(true);
    value["next"] = json!(
        "Cancellation is cooperative at frame boundaries; poll get_render_export_status until items become cancelled"
    );
    Ok(Json(value))
}
