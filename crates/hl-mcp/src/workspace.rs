use super::*;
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

    pub(super) fn workspace_path(&self) -> &Path {
        &self.workspace
    }

    pub(super) fn read_path(&self, input: &str) -> Result<PathBuf> {
        let path = PathBuf::from(input);
        let path = if path.is_absolute() {
            path
        } else {
            self.workspace.join(path)
        };
        path.canonicalize()
            .with_context(|| format!("read path does not exist: {input}"))
    }

    pub(super) fn write_path(&self, input: &str) -> Result<PathBuf> {
        let path = PathBuf::from(input);
        let path = if path.is_absolute() {
            path
        } else {
            self.workspace.join(path)
        };
        if path.exists() && !path.canonicalize()?.starts_with(&self.workspace) {
            bail!(
                "write path is outside the workspace: {}. Workspace is {}. EditList writes accept a workspace-relative path such as edit.json or an absolute path inside the workspace",
                path.display(),
                self.workspace.display()
            );
        }
        let mut ancestor = path.parent().ok_or_else(|| anyhow!("path has no parent"))?;
        while !ancestor.exists() {
            ancestor = ancestor
                .parent()
                .ok_or_else(|| anyhow!("no existing parent for {}", path.display()))?;
        }
        if !ancestor.canonicalize()?.starts_with(&self.workspace) {
            bail!(
                "write path is outside the workspace: {}. Workspace is {}. Use a relative path resolved inside the workspace, or an absolute path below that workspace",
                path.display(),
                self.workspace.display()
            );
        }
        Ok(path)
    }

    /// Resolve a path for generated artifacts (frames, analysis copies, preview
    /// renders, exports). Unlike EditList mutation paths, artifacts may be
    /// written outside the workspace when the caller explicitly chooses that
    /// location; `copy_artifacts` is still the safer way to collect final
    /// deliverables.
    pub(super) fn artifact_write_path(&self, input: &str) -> Result<PathBuf> {
        if input.trim().is_empty() {
            bail!("artifact output path must not be empty");
        }
        let path = PathBuf::from(input);
        Ok(if path.is_absolute() {
            path
        } else {
            self.workspace.join(path)
        })
    }

    pub(super) fn default_analysis_output(&self, media: &Path) -> PathBuf {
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
    pub(super) fn normalize_analysis_work_item(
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
            Some(path) => self.artifact_write_path(path)?,
            None => self.default_analysis_output(&media),
        };
        let media_text =
            hl_editlist::editlist_path_text(&canonical_or_lexical(&media)).to_ascii_lowercase();
        let output_text =
            hl_editlist::editlist_path_text(&canonical_or_lexical(&output)).to_ascii_lowercase();
        if output_text == media_text {
            bail!("outputPath must not overwrite the input media");
        }
        if output.exists() {
            let prior_analysis = atomic_json::read::<Value>(&analysis_cache_metadata_path(&output))
                .ok()
                .flatten()
                .and_then(|metadata| metadata.get("cacheKey").and_then(Value::as_str).map(|_| ()))
                .is_some();
            if !prior_analysis {
                bail!(
                    "outputPath already exists and is not a previous analysis output: {}",
                    output.display()
                );
            }
        }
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
    pub(super) fn analyze_work_item(&self, item: &AnalysisWorkItem) -> Result<AnalysisRunOutcome> {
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

    pub(super) fn workspace_editlist_path(
        &self,
        input: &str,
    ) -> std::result::Result<PathBuf, ToolError> {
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
    pub(super) fn write_editlist_transaction(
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
    pub(super) fn write_receipt(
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
