use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use cliptrim_storage::atomic_json;
use hl_analysis::{
    AnalysisDocument, AnalyzeOptions, KillLabelAction, KillReviewStatus, analyze_cached,
    analyze_media, audio_track_marker_beats, cache_file_path as shared_analysis_cache_file_path,
    cache_key as shared_analysis_cache_key, default_cache_dir as default_analysis_cache_dir,
    extract_video_frames, is_kill_event, save_kill_review, write_contact_sheet, write_rgb_png,
};
use hl_editlist::{
    AudioPolicy, Codec, Delivery, DeliveryAspect, DeliveryMode, EditList, FrameSynthesis, Lut,
    OutputSettings, Project, RationalRate, RationalTime, Source, SourceType, StyleTarget, Track,
    TrackKind, align_clip_event_to_output_time, apply_style_to_editlist, build_auto_draft,
    builtin_style_library, create_clip_for_event,
    import_beat_markers as import_beat_markers_shared, load_style_library, nearest_marker_time,
    rational_time, rebase_editlist_paths, resolve_editlist_path, resolve_style_paths,
    source_time_to_output, timeline_duration as shared_timeline_duration, validate_editlist,
    validate_style_library,
};
use hl_render::input::VideoInput;
use hl_render::render::{RenderOptions, render_editlist};
use rmcp::handler::server::wrapper::{Json, Parameters};
use rmcp::{ErrorData as McpError, ServiceExt, tool, tool_router};
use serde_json::{Value, json};
use uuid::Uuid;

const ANALYZER_CACHE_VERSION: u32 = 7;
const ANALYSIS_BATCH_HARD_CONCURRENCY_LIMIT: usize = 4;
const ANALYSIS_BATCH_MAX_ITEMS: usize = 32;

mod export_tools;
mod media_tools;
mod review_tools;
mod tool_support;
use export_tools::*;
use media_tools::*;
use review_tools::*;
use tool_support::*;

#[derive(Clone)]
pub struct HlMcpServer {
    workspace: PathBuf,
    analysis_cache: Arc<Mutex<HashMap<String, AnalysisDocument>>>,
    analysis_jobs: Arc<Mutex<HashMap<String, Arc<Mutex<AnalysisJobState>>>>>,
    render_export_jobs: RenderExportJobs,
    drafts: Arc<Mutex<HashMap<String, StoredDraft>>>,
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
            analysis_jobs: Arc::new(Mutex::new(HashMap::new())),
            render_export_jobs: Arc::new(Mutex::new(HashMap::new())),
            drafts: Arc::new(Mutex::new(HashMap::new())),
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

    #[allow(clippy::too_many_arguments)]
    fn normalize_analysis_work_item(
        &self,
        input_path: &str,
        output_path: Option<&str>,
        max_duration_seconds: Option<f64>,
        sample_fps: Option<f64>,
        sample_width: Option<u32>,
        source_type: Option<String>,
        use_cache: bool,
    ) -> Result<AnalysisWorkItem> {
        if max_duration_seconds.is_some_and(|value| !value.is_finite() || value <= 0.0) {
            bail!("maxDurationSeconds must be a positive finite number");
        }
        if sample_fps.is_some_and(|value| !value.is_finite() || value <= 0.0) {
            bail!("sampleFps must be a positive finite number");
        }
        if sample_width.is_some_and(|value| value == 0) {
            bail!("sampleWidth must be positive");
        }
        let media = self.read_path(input_path)?;
        let output = match output_path {
            Some(path) => self.write_path(path)?,
            None => self.default_analysis_output(&media),
        };
        Ok(AnalysisWorkItem {
            input_path: input_path.into(),
            media,
            output,
            max_duration_seconds,
            sample_fps,
            sample_width,
            source_type,
            use_cache,
        })
    }

    /// 1 件の解析を、GUI/保存後解析と同じ hl-analysis 共有キャッシュ経由で行う。
    /// workspace 内 JSON は EditList から参照するためのコピーで、重い解析の再利用は
    /// 共有キャッシュが担う。workspace コピーとメモリキャッシュは同一プロセス内の
    /// 2 回目をさらに即座に返すための薄い層。
    fn analyze_work_item(&self, item: &AnalysisWorkItem) -> Result<AnalysisRunOutcome> {
        let evidence_dir = item.output.with_extension("evidence");
        let defaults = AnalyzeOptions::highlight_video();
        let default_source_type = VideoInput::open(&item.media).ok().and(defaults.source_type);
        let options = AnalyzeOptions {
            sample_fps: item.sample_fps.unwrap_or(defaults.sample_fps),
            max_duration_seconds: item.max_duration_seconds.or(defaults.max_duration_seconds),
            sample_width: item.sample_width.unwrap_or(defaults.sample_width),
            evidence_dir: Some(evidence_dir.clone()),
            source_type: item.source_type.clone().or(default_source_type),
            killfeed_mode: defaults.killfeed_mode,
        };
        let cache_key = shared_analysis_cache_key(&item.media, &options)?;
        let expected_shared_cache_path =
            shared_analysis_cache_file_path(&default_analysis_cache_dir(), &cache_key);
        let mut cached = false;
        let mut shared_cache_path = None;
        let mut document = if item.use_cache {
            let memory_hit = self.analysis_cache.lock().unwrap().get(&cache_key).cloned();
            if let Some(hit) = memory_hit {
                cached = true;
                Some(hit)
            } else {
                let cache_metadata_path = analysis_cache_metadata_path(&item.output);
                let workspace_hit = if item.output.exists()
                    && let Ok(Some(metadata)) = atomic_json::read::<Value>(&cache_metadata_path)
                    && metadata.get("cacheKey").and_then(Value::as_str) == Some(cache_key.as_str())
                {
                    atomic_json::read::<AnalysisDocument>(&item.output)
                        .ok()
                        .flatten()
                } else {
                    None
                };
                if let Some(hit) = workspace_hit {
                    cached = true;
                    self.analysis_cache
                        .lock()
                        .unwrap()
                        .insert(cache_key.clone(), hit.clone());
                    Some(hit)
                } else {
                    None
                }
            }
        } else {
            None
        };

        if document.is_none() {
            if item.use_cache {
                let shared = analyze_cached(&item.media, &options, &default_analysis_cache_dir())?;
                cached = shared.from_cache;
                shared_cache_path =
                    (!shared.cache_path.as_os_str().is_empty()).then_some(shared.cache_path);
                document = Some(shared.document);
            } else {
                document = Some(analyze_media(&item.media, &options)?);
            }
        }
        let document = document.ok_or_else(|| anyhow!("analysis document was not produced"))?;
        if shared_cache_path.is_none() && expected_shared_cache_path.exists() {
            shared_cache_path = Some(expected_shared_cache_path);
        }

        if let Some(parent) = item.output.parent() {
            std::fs::create_dir_all(parent)?;
        }
        atomic_json::write(&item.output, &analysis_json_with_event_ids(&document))?;
        atomic_json::write(
            &analysis_cache_metadata_path(&item.output),
            &json!({
                "schemaVersion": 1,
                "analyzerCacheVersion": ANALYZER_CACHE_VERSION,
                "cacheBackend": "hl-analysis shared cache + workspace copy",
                "cacheKey": cache_key,
                "sharedCachePath": shared_cache_path.as_ref().map(|path| path.to_string_lossy()),
                "sourceType": options.source_type.clone(),
                "options": {
                    "maxDurationSeconds": options.max_duration_seconds,
                    "sampleFps": options.sample_fps,
                    "sampleWidth": options.sample_width,
                },
            }),
        )?;
        self.analysis_cache
            .lock()
            .unwrap()
            .insert(cache_key.clone(), document.clone());
        Ok(AnalysisRunOutcome {
            cached,
            cache_key,
            output_path: item.output.clone(),
            evidence_dir,
            shared_cache_path,
            source_type: options.source_type.clone(),
            document,
        })
    }

    fn workspace_editlist_path(&self, input: &str) -> std::result::Result<PathBuf, McpError> {
        let path = self.read_path(input).map_err(|error| {
            internal_error_with_context(
                error,
                "editlist_path_read_failed",
                Some("editlistPath"),
                "Pass a readable EditList path inside the MCP workspace",
            )
        })?;
        if !path.starts_with(&self.workspace) {
            return Err(invalid_input(
                "editlistPath",
                "editlistPath must be inside the workspace",
                "Save the EditList inside the MCP workspace before editing it",
                Some(json!({"code": "outside_workspace"})),
            ));
        }
        Ok(path)
    }

    #[allow(clippy::too_many_arguments)]
    fn write_editlist_transaction(
        &self,
        path: &Path,
        edit: &EditList,
        operation: &str,
        inputs: Value,
        settings: Value,
        validation: Value,
    ) -> Result<(String, String, PathBuf)> {
        write_editlist_transaction(path, edit, operation, inputs, settings, validation)
    }

    #[allow(clippy::too_many_arguments)]
    fn write_receipt(
        editlist_path: &Path,
        transaction_id: &str,
        operation: &str,
        inputs: Value,
        editlist_hash: &str,
        settings: Value,
        validation: Value,
    ) -> Result<PathBuf> {
        write_receipt(
            editlist_path,
            transaction_id,
            operation,
            inputs,
            editlist_hash,
            settings,
            validation,
        )
    }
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
        description = "Analyze one media file through the shared cache; returned events include stable ids for this analysis JSON"
    )]
    fn analyze_media_tool(
        &self,
        Parameters(input): Parameters<AnalyzeMediaInput>,
    ) -> Result<Json<Value>, McpError> {
        let item = self
            .normalize_analysis_work_item(
                &input.path,
                input.output_path.as_deref(),
                input.max_duration_seconds,
                input.sample_fps,
                input.sample_width,
                input.source_type,
                input.use_cache.unwrap_or(true),
            )
            .map_err(|error| {
                internal_error_with_context(
                    error,
                    "invalid_input",
                    Some("path"),
                    "Check path/outputPath and numeric analysis options, then call analyze_media again",
                )
            })?;
        let outcome = self.analyze_work_item(&item).map_err(err)?;
        Ok(Json(analysis_outcome_json(
            &outcome,
            input.include_analysis.unwrap_or(false),
        )))
    }

    #[tool(
        name = "list_analysis_events",
        description = "List stable-id analysis events from a saved analysis JSON without returning the whole analysis document; supports kind/killOnly filters and pagination"
    )]
    fn list_analysis_events(
        &self,
        Parameters(input): Parameters<ListAnalysisEventsInput>,
    ) -> Result<Json<Value>, McpError> {
        let path = self.read_path(&input.analysis_path).map_err(err)?;
        let document = read_analysis_document(&path).map_err(err)?;
        let kind = input.kind.as_deref();
        let kill_only = input.kill_only.unwrap_or(false);
        let filtered = document
            .events
            .iter()
            .enumerate()
            .filter(|(_, event)| kind.is_none_or(|kind| event.kind == kind))
            .filter(|(_, event)| !kill_only || is_kill_event(&event.kind))
            .collect::<Vec<_>>();
        let offset = input.offset.unwrap_or(0);
        let limit = input.limit.unwrap_or(100).clamp(1, 500);
        let events = filtered
            .iter()
            .skip(offset)
            .take(limit)
            .map(|(index, event)| {
                json!({
                    "id": analysis_event_id(*index, event),
                    "eventIndex": index,
                    "type": event.kind.clone(),
                    "time": event.time,
                    "confidence": event.confidence,
                    "evidenceFramePath": event.evidence_frame_path.clone(),
                    "details": event.details.clone(),
                })
            })
            .collect::<Vec<_>>();
        Ok(Json(json!({
            "analysisPath": path.to_string_lossy(),
            "totalEvents": document.events.len(),
            "filteredEvents": filtered.len(),
            "offset": offset,
            "limit": limit,
            "events": events,
        })))
    }

    #[tool(
        name = "analyze_media_batch",
        description = "Start parallel media analysis jobs with a CPU/GPU-conscious concurrency cap; returns a job id for progress polling"
    )]
    async fn analyze_media_batch(
        &self,
        Parameters(input): Parameters<AnalyzeMediaBatchInput>,
    ) -> Result<Json<Value>, McpError> {
        if input.items.is_empty() || input.items.len() > ANALYSIS_BATCH_MAX_ITEMS {
            return Err(invalid_input(
                "items",
                format!("items must contain 1..={ANALYSIS_BATCH_MAX_ITEMS} entries"),
                "Split the media list into batches of at most 32 items",
                None,
            ));
        }
        if input.max_concurrency == Some(0) {
            return Err(invalid_input(
                "maxConcurrency",
                "maxConcurrency must be positive",
                "Use a value from 1 to 4, or omit it for the default CPU/GPU-conscious limit",
                None,
            ));
        }
        let mut work_items = Vec::with_capacity(input.items.len());
        for (index, item) in input.items.iter().enumerate() {
            let normalized = self
                .normalize_analysis_work_item(
                    &item.path,
                    item.output_path.as_deref(),
                    item.max_duration_seconds,
                    item.sample_fps,
                    item.sample_width,
                    item.source_type.clone(),
                    item.use_cache.unwrap_or(true),
                )
                .map_err(|error| {
                    internal_error_with_context(
                        error,
                        "invalid_input",
                        Some("items[].path"),
                        "Fix the indicated media path/outputPath/options and start the batch again",
                    )
                })
                .map_err(|error| {
                    let mut error = error;
                    error.message = format!("items[{index}]: {}", error.message).into();
                    error
                })?;
            work_items.push(normalized);
        }
        let cpu_default = std::thread::available_parallelism()
            .map(|count| count.get().min(2))
            .unwrap_or(1)
            .max(1);
        let concurrency = input
            .max_concurrency
            .unwrap_or(cpu_default)
            .min(ANALYSIS_BATCH_HARD_CONCURRENCY_LIMIT);
        let job_id = Uuid::new_v4().to_string();
        let state = AnalysisJobState {
            total: work_items.len(),
            concurrency,
            requested_concurrency: input.max_concurrency,
            items: work_items
                .iter()
                .map(|item| AnalysisJobItemState {
                    input_path: item.input_path.clone(),
                    output_path: item.output.to_string_lossy().to_string(),
                    status: "pending".into(),
                    cached: None,
                    cache_key: None,
                    evidence_dir: None,
                    error: None,
                    analysis: None,
                })
                .collect(),
        };
        self.analysis_jobs
            .lock()
            .unwrap()
            .insert(job_id.clone(), Arc::new(Mutex::new(state)));

        let server = self.clone();
        let jobs = self.analysis_jobs.clone();
        let spawned_job_id = job_id.clone();
        tokio::spawn(async move {
            let semaphore = Arc::new(tokio::sync::Semaphore::new(concurrency));
            let mut handles = Vec::new();
            for (index, work_item) in work_items.into_iter().enumerate() {
                let semaphore = semaphore.clone();
                let jobs = jobs.clone();
                let job_id = spawned_job_id.clone();
                let server = server.clone();
                handles.push(tokio::spawn(async move {
                    let Ok(_permit) = semaphore.acquire_owned().await else {
                        return;
                    };
                    update_analysis_job_item(&jobs, &job_id, index, |item| {
                        item.status = "running".into();
                    });
                    let result = tokio::task::spawn_blocking(move || {
                        server.analyze_work_item(&work_item)
                    })
                    .await;
                    match result {
                        Ok(Ok(outcome)) => update_analysis_job_item(&jobs, &job_id, index, |item| {
                            item.status = "completed".into();
                            item.cached = Some(outcome.cached);
                            item.cache_key = Some(outcome.cache_key);
                            item.evidence_dir = Some(outcome.evidence_dir.to_string_lossy().to_string());
                            item.analysis = Some(outcome.document);
                        }),
                        Ok(Err(error)) => update_analysis_job_item(&jobs, &job_id, index, |item| {
                            item.status = "failed".into();
                            item.error = Some(structured_item_error(&error));
                        }),
                        Err(error) => update_analysis_job_item(&jobs, &job_id, index, |item| {
                            item.status = "failed".into();
                            item.error = Some(structured_error_data(
                                "analysis_worker_failed",
                                Some("items[].path"),
                                &format!("analysis worker join failed: {error}"),
                                "Retry the batch; if it repeats, run analyze_media for this item alone",
                                true,
                                None,
                            ));
                        }),
                    }
                }));
            }
            for handle in handles {
                let _ = handle.await;
            }
        });

        if input.wait.unwrap_or(false) {
            loop {
                let done = analysis_job_snapshot(&self.analysis_jobs, &job_id)
                    .map(|state| {
                        state
                            .items
                            .iter()
                            .all(|item| item.status == "completed" || item.status == "failed")
                    })
                    .unwrap_or(true);
                if done {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
        let state = analysis_job_snapshot(&self.analysis_jobs, &job_id).ok_or_else(|| {
            internal_error_with_context(
                anyhow!("analysis job disappeared before status collection"),
                "analysis_job_lost",
                Some("jobId"),
                "Restart the batch; the server process keeps jobs only in memory",
            )
        })?;
        Ok(Json(analysis_job_status_json(&job_id, &state, true)))
    }

    #[tool(
        name = "get_analysis_batch_status",
        description = "Read progress, per-item errors, and completed analyses for an analyze_media_batch job"
    )]
    fn get_analysis_batch_status(
        &self,
        Parameters(input): Parameters<GetAnalysisBatchStatusInput>,
    ) -> Result<Json<Value>, McpError> {
        let state = analysis_job_snapshot(&self.analysis_jobs, &input.job_id).ok_or_else(|| {
            invalid_input(
                "jobId",
                format!("unknown analysis batch job '{}'", input.job_id),
                "Use the jobId returned by analyze_media_batch in this same MCP server process",
                Some(json!({"code": "unknown_analysis_job"})),
            )
        })?;
        Ok(Json(analysis_job_status_json(
            &input.job_id,
            &state,
            input.include_analyses.unwrap_or(true),
        )))
    }

    #[tool(
        name = "scaffold_editlist",
        description = "Build an EditList scaffold from analyze_media output JSON files, filling source width/height/fps/duration/colorSpace/sourceType"
    )]
    fn scaffold_editlist(
        &self,
        Parameters(input): Parameters<ScaffoldEditlistInput>,
    ) -> Result<Json<Value>, McpError> {
        if input.analyses.is_empty() || input.analyses.len() > ANALYSIS_BATCH_MAX_ITEMS {
            return Err(invalid_input(
                "analyses",
                format!("analyses must contain 1..={ANALYSIS_BATCH_MAX_ITEMS} entries"),
                "Pass analysisPath values returned by analyze_media or analyze_media_batch",
                None,
            ));
        }
        let mut sources = Vec::new();
        let mut warnings = Vec::new();
        let mut used_ids = std::collections::HashSet::new();
        for (index, item) in input.analyses.iter().enumerate() {
            let path = self.read_path(&item.analysis_path).map_err(|error| {
                internal_error_with_context(
                    error,
                    "analysis_read_failed",
                    Some("analyses[].analysisPath"),
                    "Run analyze_media first and pass its outputPath",
                )
            })?;
            let document = read_analysis_document(&path).map_err(err)?;
            let Some(video) = &document.media.video else {
                return Err(invalid_input(
                    "analyses[].analysisPath",
                    format!("analysis '{}' has no video metadata", item.analysis_path),
                    "Analyze a video source, not an audio-only file, or probe the video first",
                    Some(json!({"code": "missing_video_metadata", "itemIndex": index})),
                ));
            };
            let id = item
                .source_id
                .clone()
                .unwrap_or_else(|| format!("src-{}", index + 1));
            if !used_ids.insert(id.clone()) {
                return Err(invalid_input(
                    "analyses[].sourceId",
                    format!("duplicate sourceId '{id}'"),
                    "Choose a unique sourceId for each analysis entry",
                    Some(json!({"code": "duplicate_source_id"})),
                ));
            }
            let (color_space, warning) =
                color_space_from_analysis(&video.color_space, &video.color_range);
            if let Some(warning) = warning {
                warnings.push(json!({"sourceId": id, "message": warning}));
            }
            sources.push(Source {
                id,
                path: hl_editlist::normalize_editlist_path_text(&document.media.path),
                fps: video.fps,
                width: video.width,
                height: video.height,
                duration: rational_time(document.media.duration_seconds),
                color_space,
                source_type: item.source_type.unwrap_or(SourceType::ReplayPov),
            });
        }
        let first = sources.first().expect("nonempty analyses");
        let supported_source_size =
            matches!((first.width, first.height), (1920, 1080) | (2560, 1440));
        let output_width = input.output_width.unwrap_or(if supported_source_size {
            first.width
        } else {
            2560
        });
        let output_height = input.output_height.unwrap_or(if supported_source_size {
            first.height
        } else {
            1440
        });
        let output_fps = input.output_fps.unwrap_or(60.0);
        if !(24.0..=240.0).contains(&output_fps) || output_width == 0 || output_height == 0 {
            return Err(invalid_input(
                "outputFps",
                "output dimensions must be positive and outputFps must be in 24..=240",
                "Use outputWidth/outputHeight 1920x1080 or 2560x1440 and a supported fps",
                None,
            ));
        }
        let include_clips = input.include_source_clips.unwrap_or(false);
        let mut clips = Vec::new();
        if include_clips {
            for (index, source) in sources.iter().enumerate() {
                let duration = source.duration.seconds().clamp(0.1, 5.0);
                clips.push(hl_editlist::Clip {
                    id: format!("clip-{}", index + 1),
                    source_id: source.id.clone(),
                    source_range: hl_editlist::TimeRange {
                        start: RationalTime::ZERO,
                        duration: rational_time(duration),
                    },
                    time_map: hl_editlist::TimeMap::constant(1.0),
                    frame_synthesis: FrameSynthesis::Blend2,
                    effects: Vec::new(),
                    interpolate: None,
                    lut: None,
                    analysis_ref: Some(hl_editlist::AnalysisRef {
                        path: input.analyses[index].analysis_path.replace('\\', "/"),
                    }),
                });
            }
        }
        let edit = EditList {
            schema_version: hl_editlist::SCHEMA_VERSION,
            project: Project {
                output: OutputSettings {
                    width: output_width,
                    height: output_height,
                    fps: RationalRate::new((output_fps * 1000.0).round() as u32, 1000),
                    codec: input.codec.unwrap_or(Codec::H264),
                    bitrate: input.bitrate.unwrap_or(24_000_000),
                    encoder: Default::default(),
                    encoder_quality: Default::default(),
                    bit_depth: 8,
                    transfer: Default::default(),
                },
                audio_policy: input.audio_policy.unwrap_or(AudioPolicy::Mute),
                lut: None,
            },
            sources,
            tracks: vec![Track {
                id: "video".into(),
                kind: TrackKind::Video,
                clips,
            }],
            markers: Vec::new(),
            audio_tracks: Vec::new(),
            transitions: Vec::new(),
            sfx_events: Vec::new(),
            delivery: None,
            smart_render: None,
        };
        let validation = validate_editlist(&edit);
        let mut response = json!({
            "editlist": edit,
            "validation": validation_json(&validation),
            "warnings": warnings,
            "written": false,
            "note": "An empty scaffold is an intermediate document; create_clip_from_kill_event can make it valid by adding clips",
        });
        if let Some(path) = &input.path {
            let path = self.write_path(path).map_err(err)?;
            let (hash, transaction_id, receipt) = self
                .write_editlist_transaction(
                    &path,
                    &edit,
                    "scaffold_editlist",
                    json!({"analyses": input.analyses.iter().map(|a| &a.analysis_path).collect::<Vec<_>>()}),
                    json!({"outputWidth": output_width, "outputHeight": output_height, "outputFps": output_fps}),
                    validation_json(&validation),
                )
                .map_err(err)?;
            response["written"] = json!(true);
            response["path"] = json!(path.to_string_lossy());
            response["transactionId"] = json!(transaction_id);
            response["editlistHash"] = json!(hash);
            response["receiptPath"] = json!(receipt.to_string_lossy());
        }
        Ok(Json(response))
    }

    #[tool(
        name = "create_clip_from_kill_event",
        description = "Create or reuse a clip around a kill event id from an analysis JSON; sourceId/sourceTime mapping is resolved internally"
    )]
    fn create_clip_from_kill_event(
        &self,
        Parameters(input): Parameters<CreateClipFromKillEventInput>,
    ) -> Result<Json<Value>, McpError> {
        let editlist_path = self.read_path(&input.editlist_path).map_err(err)?;
        if !editlist_path.starts_with(&self.workspace) {
            return Err(invalid_input(
                "editlistPath",
                "editlistPath must be inside the workspace",
                "Save the EditList inside the MCP workspace before editing it",
                Some(json!({"code": "outside_workspace"})),
            ));
        }
        let analysis_path = self.read_path(&input.analysis_path).map_err(err)?;
        let mut edit = read_editlist(&editlist_path).map_err(err)?;
        let analysis = read_analysis_document(&analysis_path).map_err(err)?;
        let Some((_event_index, event)) = find_analysis_event(&analysis, &input.event_id) else {
            let valid_ids = analysis
                .events
                .iter()
                .enumerate()
                .filter(|(_, event)| is_kill_event(&event.kind))
                .map(|(index, event)| analysis_event_id(index, event))
                .take(20)
                .collect::<Vec<_>>();
            return Err(invalid_input(
                "eventId",
                format!("unknown kill event id '{}'", input.event_id),
                "Copy an id from analysis.events[].id returned by analyze_media; do not synthesize sourceId/sourceTime yourself",
                Some(json!({"code": "unknown_event_id", "validKillEventIds": valid_ids})),
            ));
        };
        if !is_kill_event(&event.kind) {
            return Err(invalid_input(
                "eventId",
                format!(
                    "event '{}' is '{}', not a kill event",
                    input.event_id, event.kind
                ),
                "Choose an ownKillCandidate or killFeedLineCandidate event id",
                Some(json!({"code": "event_not_kill", "eventKind": event.kind})),
            ));
        }
        let media_path = PathBuf::from(&analysis.media.path);
        let base = editlist_path.parent().unwrap_or_else(|| Path::new("."));
        let Some(source) = edit
            .sources
            .iter()
            .find(|source| media_path_matches(base, &source.path, &media_path))
        else {
            return Err(invalid_input(
                "editlistPath",
                "the EditList has no source matching the analysis media path",
                "Run scaffold_editlist from this analysis first, then retry create_clip_from_kill_event",
                Some(
                    json!({"code": "source_not_in_editlist", "analysisMediaPath": analysis.media.path}),
                ),
            ));
        };
        let source_id = source.id.clone();
        let analysis_ref = analysis_ref_for_editlist(&editlist_path, &analysis_path);
        let placement = create_clip_for_event(
            &mut edit,
            &source_id,
            event.time,
            input.pre_seconds.unwrap_or(3.0),
            input.post_seconds.unwrap_or(2.0),
            Some(&analysis_ref),
            input.reuse_existing.unwrap_or(true),
        )
        .map_err(|error| {
            invalid_input(
                "eventId",
                error.to_string(),
                "Check that the event lies inside the source duration and that preSeconds/postSeconds are non-negative",
                Some(json!({"code": "clip_creation_failed"})),
            )
        })?;
        let validation = validate_editlist(&edit);
        if !validation.errors.is_empty() {
            return Err(editlist_validation_error("editlistPath", &validation));
        }
        // クリップ採用は確認済みとして GUI と同じ sidecar に残す。学習ラベル保存は fail-open。
        let (review_cache_path, mut review) = review_for_analysis(&analysis_path, &analysis);
        review.set_status(event.time, &event.kind, false, KillReviewStatus::Confirmed);
        let review_written = review_cache_path
            .as_ref()
            .is_some_and(|cache_path| save_kill_review(cache_path, &review).is_ok());
        let label_path = record_review_label_fail_open(
            &analysis,
            KillLabelAction::Confirmed,
            event.time,
            Some(event.time),
            Some(event.kind.clone()),
            event.confidence,
            false,
        );
        let (hash, transaction_id, receipt) = self
            .write_editlist_transaction(
                &editlist_path,
                &edit,
                "create_clip_from_kill_event",
                json!({"editlistPath": input.editlist_path, "analysisPath": input.analysis_path, "eventId": input.event_id}),
                json!({"preSeconds": input.pre_seconds.unwrap_or(3.0), "postSeconds": input.post_seconds.unwrap_or(2.0)}),
                validation_json(&validation),
            )
            .map_err(err)?;
        Ok(Json(json!({
            "transactionId": transaction_id,
            "written": true,
            "path": editlist_path.to_string_lossy(),
            "editlistHash": hash,
            "clip": placement,
            "event": {"id": input.event_id, "type": event.kind, "time": event.time, "confidence": event.confidence},
            "analysisRef": analysis_ref,
            "validation": validation_json(&validation),
            "reviewWritten": review_written,
            "labelPath": label_path,
            "receiptPath": receipt.to_string_lossy(),
        })))
    }

    #[tool(
        name = "import_beat_markers",
        description = "Import beats from an analyzed music track into output-timeline markers using the shared GUI beat conversion algorithm"
    )]
    fn import_beat_markers(
        &self,
        Parameters(input): Parameters<ImportBeatMarkersInput>,
    ) -> Result<Json<Value>, McpError> {
        let editlist_path = self.read_path(&input.editlist_path).map_err(err)?;
        if !editlist_path.starts_with(&self.workspace) {
            return Err(invalid_input(
                "editlistPath",
                "editlistPath must be inside the workspace",
                "Save the EditList inside the MCP workspace before editing it",
                Some(json!({"code": "outside_workspace"})),
            ));
        }
        let analysis_path = self.read_path(&input.analysis_path).map_err(err)?;
        let mut edit = read_editlist(&editlist_path).map_err(err)?;
        let analysis = read_analysis_document(&analysis_path).map_err(err)?;
        let Some(audio) = &analysis.audio else {
            return Err(invalid_input(
                "analysisPath",
                "analysis has no audio beat data",
                "Run analyze_media on the music/audio file itself, then pass that outputPath",
                Some(json!({"code": "missing_audio_analysis"})),
            ));
        };
        let media_path = PathBuf::from(&analysis.media.path);
        let base = editlist_path.parent().unwrap_or_else(|| Path::new("."));
        let matching = edit
            .audio_tracks
            .iter()
            .enumerate()
            .filter(|(_, track)| {
                input
                    .audio_track_id
                    .as_ref()
                    .is_some_and(|id| id == &track.id)
                    || (input.audio_track_id.is_none()
                        && media_path_matches(base, &track.path, &media_path))
            })
            .map(|(index, _)| index)
            .collect::<Vec<_>>();
        if matching.is_empty() {
            return Err(invalid_input(
                "audioTrackId",
                "no audio track in the EditList matches this analysis",
                "Add the music file as an audioTrack first, or pass the intended audioTrackId explicitly",
                Some(
                    json!({"code": "audio_track_not_found", "analysisMediaPath": analysis.media.path}),
                ),
            ));
        }
        let timeline_duration = shared_timeline_duration(&edit);
        let mut beats = Vec::new();
        for index in &matching {
            beats.extend(audio_track_marker_beats(
                &edit.audio_tracks[*index],
                audio,
                timeline_duration,
            ));
        }
        if beats.is_empty() {
            return Err(invalid_input(
                "analysisPath",
                "analysis contains no beats inside the audio track range",
                "Check the music analysis tempo/beats and the audio track start/sourceStart/duration",
                Some(json!({"code": "no_beats_in_range"})),
            ));
        }
        let result = import_beat_markers_shared(&mut edit, &beats);
        let validation = validate_editlist(&edit);
        if !validation.errors.is_empty() {
            return Err(editlist_validation_error("editlistPath", &validation));
        }
        let (hash, transaction_id, receipt) = self
            .write_editlist_transaction(
                &editlist_path,
                &edit,
                "import_beat_markers",
                json!({"editlistPath": input.editlist_path, "analysisPath": input.analysis_path, "audioTrackId": input.audio_track_id}),
                json!({"matchedAudioTrackIndexes": matching}),
                validation_json(&validation),
            )
            .map_err(err)?;
        Ok(Json(json!({
            "transactionId": transaction_id,
            "written": true,
            "path": editlist_path.to_string_lossy(),
            "editlistHash": hash,
            "imported": result.added,
            "duplicatesSkipped": result.duplicates,
            "markerIds": result.marker_ids,
            "candidateBeats": beats.len(),
            "validation": validation_json(&validation),
            "receiptPath": receipt.to_string_lossy(),
        })))
    }

    #[tool(
        name = "align_clip_to_beat",
        description = "Align a kill event inside a clip to the nearest or selected beat marker using the shared timeMap scaling algorithm"
    )]
    fn align_clip_to_beat(
        &self,
        Parameters(input): Parameters<AlignClipToBeatInput>,
    ) -> Result<Json<Value>, McpError> {
        let editlist_path = self.read_path(&input.editlist_path).map_err(err)?;
        if !editlist_path.starts_with(&self.workspace) {
            return Err(invalid_input(
                "editlistPath",
                "editlistPath must be inside the workspace",
                "Save the EditList inside the MCP workspace before editing it",
                Some(json!({"code": "outside_workspace"})),
            ));
        }
        let mut edit = read_editlist(&editlist_path).map_err(err)?;
        let Some((clip_index, clip)) = edit
            .tracks
            .first()
            .and_then(|track| {
                track
                    .clips
                    .iter()
                    .enumerate()
                    .find(|(_, clip)| clip.id == input.clip_id)
            })
            .map(|(index, clip)| (index, clip.clone()))
        else {
            return Err(invalid_input(
                "clipId",
                format!("unknown clipId '{}'", input.clip_id),
                "Use a clip id returned by create_clip_from_kill_event or inspect_editlist",
                Some(json!({"code": "unknown_clip_id"})),
            ));
        };
        let base = editlist_path.parent().unwrap_or_else(|| Path::new("."));
        let analysis_path = if let Some(path) = &input.analysis_path {
            self.read_path(path).map_err(err)?
        } else if let Some(reference) = &clip.analysis_ref {
            resolve_editlist_path(base, &reference.path)
        } else {
            return Err(invalid_input(
                "analysisPath",
                "clip has no analysisRef and analysisPath was not supplied",
                "Pass analysisPath, or create the clip with create_clip_from_kill_event so it carries analysisRef",
                Some(json!({"code": "missing_analysis_ref"})),
            ));
        };
        let analysis = read_analysis_document(&analysis_path).map_err(err)?;
        let (event_id, source_time) = if let Some(event_id) = &input.event_id {
            let Some((_, event)) = find_analysis_event(&analysis, event_id) else {
                return Err(invalid_input(
                    "eventId",
                    format!("unknown event id '{event_id}'"),
                    "Copy an id from analysis.events[].id returned by analyze_media",
                    Some(json!({"code": "unknown_event_id"})),
                ));
            };
            (event_id.clone(), event.time)
        } else {
            let Some((index, event)) = analysis
                .events
                .iter()
                .enumerate()
                .filter(|(_, event)| {
                    is_kill_event(&event.kind)
                        && event.time >= clip.source_range.start.seconds()
                        && event.time <= clip.source_range.end_seconds()
                })
                .max_by(|a, b| {
                    a.1.confidence
                        .total_cmp(&b.1.confidence)
                        .then(b.1.time.total_cmp(&a.1.time))
                })
            else {
                return Err(invalid_input(
                    "eventId",
                    "no kill event inside the clip; pass eventId explicitly",
                    "Use inspect_editlist or the analysis JSON to choose the intended kill event",
                    Some(json!({"code": "no_kill_event_in_clip"})),
                ));
            };
            (analysis_event_id(index, event), event.time)
        };
        let current_output = source_time_to_output(&edit, clip_index, source_time).ok_or_else(|| {
            invalid_input(
                "eventId",
                "event is not inside the target clip",
                "Use the event id that was used to create this clip, or pass the correct clipId",
                Some(json!({"code": "event_not_in_clip"})),
            )
        })?;
        let (target, marker_id) = if let Some(target) = input.target_time {
            (target, input.marker_id.clone())
        } else if let Some(marker_id) = &input.marker_id {
            let Some(marker) = edit.markers.iter().find(|marker| &marker.id == marker_id) else {
                return Err(invalid_input(
                    "markerId",
                    format!("unknown markerId '{marker_id}'"),
                    "Use a markerId returned by import_beat_markers or inspect_editlist",
                    Some(json!({"code": "unknown_marker_id"})),
                ));
            };
            (marker.at.seconds(), Some(marker_id.clone()))
        } else {
            let Some(target) = nearest_marker_time(&edit, current_output) else {
                return Err(invalid_input(
                    "markers",
                    "EditList has no beat markers",
                    "Run import_beat_markers before align_clip_to_beat",
                    Some(json!({"code": "missing_beat_markers"})),
                ));
            };
            let marker_id = edit
                .markers
                .iter()
                .find(|marker| (marker.at.seconds() - target).abs() < 1e-7)
                .map(|marker| marker.id.clone());
            (target, marker_id)
        };
        let result = align_clip_event_to_output_time(&mut edit, clip_index, source_time, target)
            .map_err(|error| {
                invalid_input(
                    "targetTime",
                    error.to_string(),
                    "Choose a marker after the clip start, or edit the clip/timeMap manually if the required speed is outside 0.05x..10x",
                    Some(json!({"code": "beat_alignment_failed"})),
                )
            })?;
        let validation = validate_editlist(&edit);
        if !validation.errors.is_empty() {
            return Err(editlist_validation_error("editlistPath", &validation));
        }
        let (hash, transaction_id, receipt) = self
            .write_editlist_transaction(
                &editlist_path,
                &edit,
                "align_clip_to_beat",
                json!({"editlistPath": input.editlist_path, "clipId": input.clip_id, "eventId": event_id, "markerId": marker_id}),
                json!({"targetOutputTime": target}),
                validation_json(&validation),
            )
            .map_err(err)?;
        Ok(Json(json!({
            "transactionId": transaction_id,
            "written": true,
            "path": editlist_path.to_string_lossy(),
            "editlistHash": hash,
            "clipId": input.clip_id,
            "eventId": event_id,
            "markerId": marker_id,
            "alignment": result,
            "validation": validation_json(&validation),
            "receiptPath": receipt.to_string_lossy(),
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
            return Err(invalid_input(
                "times",
                "times must contain 1..=200 entries",
                "Pass between 1 and 200 finite source times",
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
        let edit: EditList = serde_json::from_value(input.editlist.clone()).map_err(|e| {
            invalid_input(
                "editlist",
                format!("invalid EditList JSON: {e}"),
                "Use inspect_editlist or the schema examples to fix the EditList JSON",
                Some(json!({"code": "invalid_editlist_json"})),
            )
        })?;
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
            .ok_or_else(|| {
                internal_error_with_context(
                    anyhow!("EditList readback missing"),
                    "write_verification_failed",
                    Some("path"),
                    "Do not retry blindly; inspect the target file and workspace permissions",
                )
            })?;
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
        name = "add_audio_track",
        description = "Add a normalized music/audio track to an EditList without hand-editing JSON; intermediate empty scaffolds are allowed"
    )]
    fn add_audio_track(
        &self,
        Parameters(input): Parameters<AddAudioTrackInput>,
    ) -> Result<Json<Value>, McpError> {
        let editlist_path = self.workspace_editlist_path(&input.editlist_path)?;
        add_audio_track_tool(&self.workspace, &editlist_path, input)
    }

    #[tool(
        name = "set_project_output",
        description = "Set output resolution/fps/codec/bitrate and optional 16:9 or 9:16 delivery without hand-editing project.output JSON"
    )]
    fn set_project_output(
        &self,
        Parameters(input): Parameters<SetProjectOutputInput>,
    ) -> Result<Json<Value>, McpError> {
        if input.width.is_none()
            && input.height.is_none()
            && input.fps.is_none()
            && input.codec.is_none()
            && input.bitrate.is_none()
            && input.encoder.is_none()
            && input.encoder_quality.is_none()
            && input.bit_depth.is_none()
            && input.transfer.is_none()
            && input.delivery_aspect.is_none()
            && input.delivery_mode.is_none()
            && !input.clear_delivery.unwrap_or(false)
        {
            return Err(invalid_input(
                "editlistPath",
                "set_project_output requires at least one output or delivery field",
                "Pass width/height/fps, codec/bitrate, or deliveryAspect/deliveryMode",
                Some(json!({"code": "empty_update"})),
            ));
        }
        if input
            .fps
            .is_some_and(|fps| !fps.is_finite() || !(24.0..=240.0).contains(&fps))
        {
            return Err(invalid_input(
                "fps",
                "fps must be in the range 24..=240",
                "Use the project frame rate such as 60 or 59.94",
                Some(json!({"code": "invalid_fps"})),
            ));
        }
        let input_json = json!({"editlistPath": input.editlist_path.clone()});
        let editlist_path = self.workspace_editlist_path(&input.editlist_path)?;
        mutate_editlist_transaction(
            &editlist_path,
            "set_project_output",
            input_json,
            json!({
                "width": input.width, "height": input.height, "fps": input.fps,
                "codec": input.codec, "bitrate": input.bitrate,
                "deliveryAspect": input.delivery_aspect, "deliveryMode": input.delivery_mode,
                "clearDelivery": input.clear_delivery.unwrap_or(false),
            }),
            true,
            move |edit| {
                let output = &mut edit.project.output;
                if let Some(width) = input.width {
                    output.width = width;
                }
                if let Some(height) = input.height {
                    output.height = height;
                }
                if let Some(fps) = input.fps {
                    output.fps = RationalRate::new((fps * 1000.0).round() as u32, 1000);
                }
                if let Some(codec) = input.codec {
                    output.codec = codec;
                }
                if let Some(bitrate) = input.bitrate {
                    output.bitrate = bitrate;
                }
                if let Some(encoder) = input.encoder {
                    output.encoder = encoder;
                }
                if let Some(quality) = input.encoder_quality {
                    output.encoder_quality = quality;
                }
                if let Some(bit_depth) = input.bit_depth {
                    output.bit_depth = bit_depth;
                }
                if let Some(transfer) = input.transfer {
                    output.transfer = transfer;
                }
                if input.clear_delivery.unwrap_or(false) {
                    edit.delivery = None;
                } else if input.delivery_aspect.is_some() || input.delivery_mode.is_some() {
                    let current = edit.delivery.clone();
                    edit.delivery = Some(Delivery {
                        aspect: input
                            .delivery_aspect
                            .or_else(|| current.as_ref().map(|d| d.aspect))
                            .unwrap_or(DeliveryAspect::Wide16x9),
                        mode: input
                            .delivery_mode
                            .or_else(|| current.as_ref().map(|d| d.mode))
                            .unwrap_or(DeliveryMode::CropCenter),
                    });
                }
                Ok(json!({
                    "output": edit.project.output,
                    "delivery": edit.delivery,
                }))
            },
        )
    }

    #[tool(
        name = "set_lut",
        description = "Set or clear the project LUT, or a clip LUT when clipId is passed, without hand-editing JSON"
    )]
    fn set_lut(&self, Parameters(input): Parameters<SetLutInput>) -> Result<Json<Value>, McpError> {
        let clear = input.clear.unwrap_or(false);
        if input
            .intensity
            .is_some_and(|intensity| !(0.0..=1.0).contains(&intensity))
        {
            return Err(invalid_input(
                "intensity",
                "intensity must be in the range 0..=1",
                "Use 0.5 for the default strength, or clear=true to remove the LUT",
                Some(json!({"code": "invalid_intensity"})),
            ));
        }
        let normalized = if clear {
            None
        } else {
            let Some(raw_path) = input.path.clone() else {
                return Err(invalid_input(
                    "path",
                    "path is required unless clear is true",
                    "Pass a readable .cube LUT path, or set clear=true",
                    Some(json!({"code": "missing_lut_path"})),
                ));
            };
            let lut_path = self.read_path(&raw_path).map_err(|error| {
                internal_error_with_context(
                    error,
                    "lut_path_read_failed",
                    Some("path"),
                    "Pass a readable .cube LUT path; it may be outside the workspace",
                )
            })?;
            if !lut_path.is_file() {
                return Err(invalid_input(
                    "path",
                    format!("LUT file '{}' does not exist", raw_path),
                    "Pass an existing .cube LUT path; set_lut does not copy media",
                    Some(json!({"code": "lut_not_found"})),
                ));
            }
            Some(hl_editlist::editlist_path_text(&lut_path))
        };
        let intensity = input.intensity.unwrap_or(0.6);
        let clip_id = input.clip_id.clone();
        let editlist_path = self.workspace_editlist_path(&input.editlist_path)?;
        mutate_editlist_transaction(
            &editlist_path,
            "set_lut",
            json!({"editlistPath": input.editlist_path.clone(), "path": input.path.clone(), "clipId": input.clip_id.clone(), "clear": clear}),
            json!({"intensity": intensity}),
            true,
            move |edit| {
                if let Some(clip_id) = clip_id {
                    let Some(clip) = edit.tracks[0]
                        .clips
                        .iter_mut()
                        .find(|clip| clip.id == clip_id)
                    else {
                        return Err(invalid_input(
                            "clipId",
                            format!("unknown clip id '{clip_id}'"),
                            "Copy clipId from inspect_editlist tracks[0].clips[].id",
                            Some(json!({"code": "unknown_clip_id"})),
                        ));
                    };
                    clip.lut = normalized.clone().map(|path| Lut { path, intensity });
                    Ok(json!({"clipId": clip_id, "lut": clip.lut, "target": "clip"}))
                } else {
                    edit.project.lut = normalized.clone().map(|path| Lut { path, intensity });
                    Ok(json!({"lut": edit.project.lut, "target": "project"}))
                }
            },
        )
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
                invalid_input(
                    "editlist",
                    format!("invalid EditList JSON: {e}"),
                    "Use inspect_editlist or the schema examples to fix the EditList JSON",
                    Some(json!({"code": "invalid_editlist_json"})),
                )
            })?;
            (edit, self.workspace.clone(), None)
        } else {
            return Err(invalid_input(
                "path",
                "path or editlist is required",
                "Pass path for an existing EditList, or editlist for an in-memory document",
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
            json!({"id": resolved.id, "name": resolved.name, "description": resolved.description, "speedCurve": resolved.speed_curve, "frameSynthesis": resolved.frame_synthesis, "impact": resolved.impact, "lut": resolved.lut, "transitionOut": resolved.transition_out, "sfx": resolved.sfx, "effectBudget": resolved.effect_budget})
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
        name = "get_kill_review",
        description = "Read the shared GUI/MCP kill-review sidecar for an analysis JSON, plus accumulated label counts"
    )]
    fn get_kill_review(
        &self,
        Parameters(input): Parameters<GetKillReviewInput>,
    ) -> Result<Json<Value>, McpError> {
        let analysis_path = self.read_path(&input.analysis_path).map_err(err)?;
        Ok(Json(get_kill_review_response(&analysis_path).map_err(err)?))
    }

    #[tool(
        name = "set_kill_review_status",
        description = "Confirm, hold, reject, or time-correct a kill candidate in the shared GUI/MCP review sidecar; corrections are also accumulated as fail-open labels"
    )]
    fn set_kill_review_status(
        &self,
        Parameters(input): Parameters<SetKillReviewStatusInput>,
    ) -> Result<Json<Value>, McpError> {
        let analysis_path = self.read_path(&input.analysis_path).map_err(err)?;
        Ok(Json(set_kill_review_status_response(
            &analysis_path,
            input,
        )?))
    }

    #[tool(
        name = "set_kill_review_statuses",
        description = "Atomically apply a batch of kill-review status/time updates; all updates validate first and the shared sidecar is written once"
    )]
    fn set_kill_review_statuses(
        &self,
        Parameters(input): Parameters<SetKillReviewStatusesInput>,
    ) -> Result<Json<Value>, McpError> {
        let analysis_path = self.read_path(&input.analysis_path).map_err(err)?;
        Ok(Json(set_kill_review_statuses_response(
            &analysis_path,
            input,
        )?))
    }

    #[tool(
        name = "add_manual_kill",
        description = "Add a manual own-kill candidate to the shared GUI/MCP review sidecar; it participates in draft_edit"
    )]
    fn add_manual_kill(
        &self,
        Parameters(input): Parameters<AddManualKillInput>,
    ) -> Result<Json<Value>, McpError> {
        let analysis_path = self.read_path(&input.analysis_path).map_err(err)?;
        Ok(Json(add_manual_kill_response(&analysis_path, input)?))
    }

    #[tool(
        name = "draft_edit",
        description = "Generate an explainable one-shot draft EditList from analyzed kills and beats. Typical workflow: analyze_media -> scaffold_editlist -> add_audio_track -> draft_edit(preview) -> render_proxy_segment -> draft_edit(write=true with only previewToken) -> align_clip_to_beat -> render_export"
    )]
    fn draft_edit(
        &self,
        Parameters(input): Parameters<DraftEditInput>,
    ) -> Result<Json<Value>, McpError> {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.draft_edit_inner(input)
        }))
        .unwrap_or_else(|panic| {
            let message = panic
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| panic.downcast_ref::<&str>().map(|value| (*value).to_string()))
                .unwrap_or_else(|| "unknown panic payload".to_string());
            let log_path = self.workspace.join("logs").join("hl-mcp-errors.log");
            if let Some(parent) = log_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&log_path)
                .map(|mut file| {
                    use std::io::Write;
                    writeln!(file, "draft_edit panic: {message}")
                });
            Err(McpError::internal_error(
                format!("draft_edit internal panic: {message}"),
                Some(structured_error_data(
                    "internal_panic",
                    None,
                    &format!("draft_edit internal panic: {message}"),
                    "Retry once; if it repeats, inspect the logPath and simplify the inputs. The MCP server process remains alive.",
                    true,
                    Some(json!({"logPath": log_path.to_string_lossy(), "processAlive": true})),
                )),
            ))
        })
    }

    fn draft_edit_inner(&self, input: DraftEditInput) -> Result<Json<Value>, McpError> {
        let wants_write = input.write.unwrap_or(false);
        let stored = input
            .preview_token
            .as_ref()
            .and_then(|token| self.drafts.lock().unwrap().get(token).cloned());
        if wants_write
            && let Some(stored) = &stored
            && (input.editlist_path.is_empty() || input.analysis_paths.is_empty())
        {
            let editlist_path = stored.editlist_path.clone();
            if !input.editlist_path.is_empty() {
                let supplied = self.read_path(&input.editlist_path).map_err(err)?;
                if supplied != editlist_path {
                    return Err(invalid_input(
                        "editlistPath",
                        "previewToken belongs to a different EditList",
                        "Omit editlistPath when adopting a retained preview, or pass the original path",
                        Some(
                            json!({"code": "preview_editlist_mismatch", "expectedEditlistPath": editlist_path.to_string_lossy()}),
                        ),
                    ));
                }
            }
            let current = read_editlist(&editlist_path).map_err(err)?;
            let current_hash = hash_json(&current).map_err(err)?;
            if current_hash != stored.base_hash {
                return Err(invalid_input(
                    "previewToken",
                    "the base EditList changed after this preview was generated",
                    "Generate a fresh draft_edit preview and adopt that new previewToken",
                    Some(json!({"code": "preview_base_hash_mismatch", "retryable": false})),
                ));
            }
            let (_, transaction_id, receipt) = self
                .write_editlist_transaction(
                    &editlist_path,
                    &stored.plan.edit,
                    "draft_edit",
                    json!({"editlistPath": editlist_path.to_string_lossy(), "previewTokenOnly": input.editlist_path.is_empty()}),
                    json!({"previewToken": input.preview_token, "clipCount": stored.plan.clips.len()}),
                    validation_json(&stored.plan.validation),
                )
                .map_err(err)?;
            return Ok(Json(json!({
                "applied": true,
                "written": true,
                "transactionId": transaction_id,
                "path": editlist_path.to_string_lossy(),
                "editlistHash": stored.draft_hash.clone(),
                "receiptPath": receipt.to_string_lossy(),
                "previewToken": input.preview_token,
                "draftWritten": false,
                "draftPath": Value::Null,
                "draft": stored.plan.clone(),
                "next": "Draft adopted from the server-retained preview. Use validate_editlist or render_proxy_segment for verification, then render_export for final output."
            })));
        }
        if input.editlist_path.is_empty() {
            return Err(invalid_input(
                "editlistPath",
                "editlistPath is required for a fresh draft preview",
                "Pass editlistPath and analysisPaths, or pass only write=true plus a previewToken returned by this server",
                Some(json!({"code": "missing_editlist_path"})),
            ));
        }
        let editlist_path = self.read_path(&input.editlist_path).map_err(err)?;
        if !editlist_path.starts_with(&self.workspace) {
            return Err(invalid_input(
                "editlistPath",
                "editlistPath must be inside the workspace",
                "Save the EditList inside the MCP workspace before drafting it",
                Some(json!({"code": "outside_workspace"})),
            ));
        }
        if input.analysis_paths.is_empty() || input.analysis_paths.len() > ANALYSIS_BATCH_MAX_ITEMS
        {
            return Err(invalid_input(
                "analysisPaths",
                format!("analysisPaths must contain 1..={ANALYSIS_BATCH_MAX_ITEMS} entries"),
                "Run analyze_media or analyze_media_batch for the video sources and pass their outputPath values",
                None,
            ));
        }
        let edit = read_editlist(&editlist_path).map_err(err)?;
        let editlist_base = editlist_path.parent().unwrap_or_else(|| Path::new("."));
        let mut analyses = Vec::new();
        for analysis_input in &input.analysis_paths {
            let analysis_path = self.read_path(analysis_input).map_err(err)?;
            let document = read_analysis_document(&analysis_path).map_err(err)?;
            analyses.push(auto_draft_analysis(
                &edit,
                &editlist_path,
                &analysis_path,
                &document,
            ));
        }

        let mut beat_markers = Vec::new();
        if let Some(music_analysis_input) = &input.music_analysis_path {
            let music_analysis_path = self.read_path(music_analysis_input).map_err(err)?;
            let music = read_analysis_document(&music_analysis_path).map_err(err)?;
            let Some(audio) = &music.audio else {
                return Err(invalid_input(
                    "musicAnalysisPath",
                    "music analysis has no audio beat data",
                    "Run analyze_media on the music/audio file itself and pass that outputPath",
                    Some(json!({"code": "missing_audio_analysis"})),
                ));
            };
            let music_media = PathBuf::from(&music.media.path);
            let track = edit
                .audio_tracks
                .iter()
                .find(|track| media_path_matches(editlist_base, &track.path, &music_media))
                .or_else(|| edit.audio_tracks.first())
                .ok_or_else(|| {
                    invalid_input(
                        "musicAnalysisPath",
                        "the EditList has no audio track for the analyzed music bed",
                        "Add the music bed with add_audio_track, run analyze_media on that audio file, then retry draft_edit with musicAnalysisPath",
                        Some(json!({"code": "missing_audio_track", "missingAudioTrack": true})),
                    )
                })?;
            beat_markers = audio_track_marker_beats(
                track,
                audio,
                shared_timeline_duration(&edit).max(audio.duration_seconds),
            );
        }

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
        let mut library = library;
        for style in &mut library.styles {
            *style = resolve_style_paths(style, style_base.as_deref());
        }
        let options = input.options.clone().unwrap_or_default();
        let plan = build_auto_draft(&edit, &analyses, &beat_markers, &library, &options).map_err(|error| {
            invalid_input(
                "analysisPaths",
                error.to_string(),
                "Confirm that the analyses contain usable own-kill events and that beat markers exist (pass musicAnalysisPath or import beats first)",
                Some(json!({"code": "draft_planning_failed"})),
            )
        })?;
        if !plan.validation.errors.is_empty() {
            return Err(editlist_validation_error("editlistPath", &plan.validation));
        }
        let base_hash = hash_json(&edit).map_err(err)?;
        let draft_hash = hash_json(&plan.edit).map_err(err)?;
        let preview_token =
            hash_json(&json!({"baseHash": base_hash, "draftHash": draft_hash})).map_err(err)?;
        self.drafts.lock().unwrap().insert(
            preview_token.clone(),
            StoredDraft {
                editlist_path: editlist_path.clone(),
                base_hash: base_hash.clone(),
                draft_hash: draft_hash.clone(),
                plan: plan.clone(),
            },
        );
        let mut draft_written = false;
        let mut draft_path_json = Value::Null;
        if let Some(path) = &input.draft_path {
            let draft_path = self.write_path(path).map_err(err)?;
            if draft_path == editlist_path {
                return Err(invalid_input(
                    "draftPath",
                    "draftPath must be different from editlistPath",
                    "Write the preview draft to a separate file, inspect/render it, then adopt it with write=true and previewToken",
                    Some(json!({"code": "draft_path_is_editlist"})),
                ));
            }
            let validation = validation_json(&plan.validation);
            let (_, _, _) = self
                .write_editlist_transaction(
                    &draft_path,
                    &plan.edit,
                    "draft_edit_preview",
                    json!({"editlistPath": input.editlist_path, "analysisPaths": input.analysis_paths}),
                    json!({"previewToken": preview_token}),
                    validation,
                )
                .map_err(err)?;
            draft_written = true;
            draft_path_json = json!(draft_path.to_string_lossy());
        }

        let mut applied = false;
        let mut transaction_id = Value::Null;
        let mut receipt_path = Value::Null;
        if input.write.unwrap_or(false) {
            let supplied = input.preview_token.as_deref().unwrap_or("");
            if supplied != preview_token {
                return Err(invalid_input(
                    "previewToken",
                    "previewToken does not match the draft generated from the current EditList",
                    "Call draft_edit without write, inspect or render the returned draft, then pass its previewToken with write=true before changing the base EditList",
                    Some(
                        json!({"code": "preview_token_mismatch", "expectedPreviewToken": preview_token}),
                    ),
                ));
            }
            let (hash, id, receipt) = self
                .write_editlist_transaction(
                    &editlist_path,
                    &plan.edit,
                    "draft_edit",
                    json!({"editlistPath": input.editlist_path, "analysisPaths": input.analysis_paths, "musicAnalysisPath": input.music_analysis_path}),
                    json!({"previewToken": preview_token, "clipCount": plan.clips.len()}),
                    validation_json(&plan.validation),
                )
                .map_err(err)?;
            applied = true;
            transaction_id = json!(id);
            receipt_path = json!(receipt.to_string_lossy());
            debug_assert_eq!(hash, draft_hash);
        }

        Ok(Json(json!({
            "applied": applied,
            "written": applied,
            "transactionId": transaction_id,
            "path": editlist_path.to_string_lossy(),
            "editlistHash": if applied { json!(draft_hash) } else { Value::Null },
            "receiptPath": receipt_path,
            "previewToken": preview_token,
            "draftWritten": draft_written,
            "draftPath": draft_path_json,
            "draft": plan,
            "next": if applied {
                "Draft adopted. Use validate_editlist or render_proxy_segment on editlistPath for final verification."
            } else {
                "Preview this draft (draftPath can be passed to render_proxy_segment), then call draft_edit again with write=true and this previewToken to adopt it."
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
            return Err(invalid_input(
                "editlistPath",
                "editlistPath must be inside the workspace",
                "Save the EditList inside the MCP workspace before editing it",
                Some(json!({"code": "outside_workspace"})),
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
            invalid_input(
                "styleId",
                format!("unknown styleId '{}'", input.style_id),
                "Call list_styles and choose one of the returned ids",
                Some(json!({"code": "unknown_style_id"})),
            )
        })?;
        let style = resolve_style_paths(style, style_base.as_deref());
        let grade = input.grade.unwrap_or_default();
        let target = if let Some(clip_id) = input.clip_id.clone() {
            let clip = edit
                .tracks
                .first()
                .and_then(|track| track.clips.iter().find(|clip| clip.id == clip_id))
                .ok_or_else(|| {
                    invalid_input(
                        "clipId",
                        format!("unknown clipId '{clip_id}'"),
                        "Use a clip id returned by inspect_editlist or create_clip_from_kill_event",
                        Some(json!({"code": "unknown_clip_id"})),
                    )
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
                invalid_input(
                    "clipId",
                    "clipId or sourceId/sourceTime is required",
                    "Pass clipId for an existing clip, or sourceId plus sourceTime for a kill event",
                    Some(json!({"code": "missing_style_target"})),
                )
            })?;
            let source_time = input.source_time.ok_or_else(|| {
                invalid_input(
                    "clipId",
                    "clipId or sourceId/sourceTime is required",
                    "Pass clipId for an existing clip, or sourceId plus sourceTime for a kill event",
                    Some(json!({"code": "missing_style_target"})),
                )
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
        let event_output_time = hl_editlist::clip_start_times(&edit)
            .get(application.clip_index)
            .copied()
            .unwrap_or(0.0)
            + application.event_output_time;
        let mut application_json = serde_json::to_value(&application).map_err(|e| err(e.into()))?;
        application_json["eventOutputTime"] = json!(event_output_time);
        let hash = hash_json(&edit).map_err(err)?;
        atomic_json::write(&editlist_path, &edit).map_err(|e| err(e.into()))?;
        let readback: EditList = atomic_json::read(&editlist_path)
            .map_err(|e| err(e.into()))?
            .ok_or_else(|| {
                internal_error_with_context(
                    anyhow!("EditList readback missing"),
                    "write_verification_failed",
                    Some("path"),
                    "Do not retry blindly; inspect the target file and workspace permissions",
                )
            })?;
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
            return Err(invalid_input(
                "editlistPath",
                "editlistPath must be inside the workspace because rendering writes receipts",
                "Save the EditList inside the MCP workspace before rendering",
                Some(json!({"code": "outside_workspace"})),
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
            return Err(invalid_input(
                "width",
                "width/height must be positive even values and fps must be 1..=120",
                "Use the defaults (640x360 at 30fps) or even positive dimensions",
                None,
            ));
        }
        let timeline_duration = shared_timeline_duration(&edit);
        let start = input.start.unwrap_or(0.0);
        let mut end = input.end.unwrap_or(timeline_duration);
        let clamped_end = end > timeline_duration;
        if clamped_end {
            end = timeline_duration;
        }
        if !start.is_finite()
            || !end.is_finite()
            || start < 0.0
            || end <= start
            || start >= timeline_duration
        {
            return Err(invalid_input(
                if input.start.is_some() {
                    "start"
                } else {
                    "end"
                },
                format!(
                    "invalid output-time range {start}..{end} for timeline duration {timeline_duration:.3}s"
                ),
                "Omit start/end to render the whole timeline, or pass a range inside 0..timelineDurationSeconds",
                Some(
                    json!({"code": "invalid_render_range", "timelineDurationSeconds": timeline_duration}),
                ),
            ));
        }
        let requested_output = match &input.output_path {
            Some(path) => self.write_path(path).map_err(err)?,
            None => self.write_path("renders/proxy.mp4").map_err(err)?,
        };
        let (output, segment_path) = job_artifact_paths(&requested_output, &transaction_id);
        if output.exists() || segment_path.exists() {
            return Err(internal_error_with_context(
                anyhow!("job artifact collision; refusing to overwrite existing files"),
                "artifact_collision",
                Some("outputPath"),
                "Choose a different outputPath or remove the conflicting artifact outside the repo",
            ));
        }
        if let Some(parent) = output.parent() {
            std::fs::create_dir_all(parent).map_err(|e| err(e.into()))?;
        }
        let mut segment = segment_editlist(&edit, start, end).map_err(err)?;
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
            json!({"editlistPath": input.editlist_path, "start": start, "end": end}),
            &hash,
            json!({"width": width, "height": height, "fps": fps, "requestedOutputPath": requested_output.to_string_lossy(), "outputPath": output.to_string_lossy(), "segmentEditlistPath": segment_path.to_string_lossy()}),
            validation_json(&validation),
        )
        .map_err(err)?;
        Ok(Json(
            json!({"transactionId": transaction_id, "rendered": true, "start": start, "end": end, "wholeTimeline": input.start.is_none() && input.end.is_none(), "clampedEndToTimeline": clamped_end, "outputPath": output.to_string_lossy(), "segmentEditlistPath": segment_path.to_string_lossy(), "report": report, "receiptPath": receipt.to_string_lossy()}),
        ))
    }

    #[tool(
        name = "render_export",
        description = "Start final MP4 export jobs using the EditList project.output resolution/fps/bitrate/encoder. Supports exact output paths, non-destructive delivery variants, progress polling, cancellation, and optional waiting. Typical workflow: analyze_media -> scaffold_editlist -> add_audio_track -> draft_edit(preview) -> render_proxy_segment -> draft_edit(adopt) -> align_clip_to_beat -> render_export"
    )]
    async fn render_export(
        &self,
        Parameters(input): Parameters<RenderExportInput>,
    ) -> Result<Json<Value>, McpError> {
        start_render_export(&self.render_export_jobs, input, |path| {
            self.write_path(path)
        })
        .await
    }

    #[tool(
        name = "get_render_export_status",
        description = "Poll final export progress and exact output paths by jobId returned from render_export"
    )]
    fn get_render_export_status(
        &self,
        Parameters(input): Parameters<GetRenderExportStatusInput>,
    ) -> Result<Json<Value>, McpError> {
        get_render_export_status(&self.render_export_jobs, input)
    }

    #[tool(
        name = "cancel_render_export",
        description = "Cooperatively cancel a running final export job at frame boundaries"
    )]
    fn cancel_render_export(
        &self,
        Parameters(input): Parameters<CancelRenderExportInput>,
    ) -> Result<Json<Value>, McpError> {
        cancel_render_export(&self.render_export_jobs, input)
    }

    #[tool(
        name = "synthesize_bgm",
        description = "Generate a copyright-safe procedural WAV music bed from only bpm, durationSeconds, and intensity; output is exact outputPath"
    )]
    fn synthesize_bgm(
        &self,
        Parameters(input): Parameters<SynthesizeBgmInput>,
    ) -> Result<Json<Value>, McpError> {
        let path = self.write_path(&input.output_path).map_err(err)?;
        synthesize_bgm_response(&path, &input)
    }

    #[tool(
        name = "inspect_rendered_media",
        description = "Inspect a rendered media file: streams, duration, audio mean/max volume, black frames, and frozen frames. Use exact paths returned by render_export"
    )]
    fn inspect_rendered_media(
        &self,
        Parameters(input): Parameters<InspectRenderedMediaInput>,
    ) -> Result<Json<Value>, McpError> {
        let path = self.read_path(&input.path).map_err(err)?;
        inspect_rendered_media_response(&path, &input)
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
mod tests;
