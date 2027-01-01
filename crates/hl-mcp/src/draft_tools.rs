//! Draft generation and adoption implementation.
//!
//! The MCP tool wrapper stays in `lib.rs`; the sizeable planner/adoption
//! transaction logic lives here to keep the server shell small.

use super::*;
use hl_editlist::AutoDraftPlan;

pub(crate) fn draft_plan_summary(plan: &AutoDraftPlan) -> Value {
    let mut status_counts = serde_json::Map::new();
    for candidate in &plan.candidates {
        let key = candidate.status.label().to_string();
        let count = status_counts.get(&key).and_then(Value::as_u64).unwrap_or(0) + 1;
        status_counts.insert(key, Value::from(count));
    }
    json!({
        "clipCount": plan.clips.len(),
        "candidateCount": plan.candidates.len(),
        "candidateStatusCounts": Value::Object(status_counts),
        "durationSeconds": plan.clips.iter().map(|clip| (clip.output_end - clip.output_start).max(0.0)).sum::<f64>(),
        "density": plan.density,
        "validation": validation_json(&plan.validation),
        "warningCount": plan.warnings.len(),
        "warningsPreview": plan.warnings.iter().take(5).collect::<Vec<_>>(),
        "clipsPreview": plan.clips.iter().take(8).map(|clip| json!({
            "clusterKey": clip.cluster_key,
            "clipId": clip.clip_id,
            "sourceId": clip.source_id,
            "heroSourceTime": clip.hero_source_time,
            "heroEventKey": clip.hero_event_key,
            "grade": clip.grade,
            "styleId": clip.style_id,
            "outputStart": clip.output_start,
            "outputEnd": clip.output_end,
            "alignmentDeviationMs": clip.alignment_deviation_ms,
        })).collect::<Vec<_>>(),
    })
}

impl HlMcpServer {
    pub(crate) fn draft_edit_inner(&self, input: DraftEditInput) -> Result<Json<Value>, ToolError> {
        let wants_write = input.write.unwrap_or(false);
        let mut preview_expires_at = None::<u64>;
        let mut preview_token_expired = false;
        let stored = input.preview_token.as_ref().and_then(|token| {
            let cached = self.drafts.lock().unwrap().get(token).cloned();
            if let Some(stored) = cached {
                // メモリに残っていても記録の期限・存否は保存側で確かめる
                // （監査 hl#24）。ロックは照合の前に離す（同じ Mutex の再取得で
                // 停止しないように）。
                return match load_preview_draft(self.workspace_path(), token) {
                    PreviewDraftLookup::Found {
                        expires_at_unix_seconds,
                        ..
                    } => {
                        preview_expires_at = Some(expires_at_unix_seconds);
                        Some(stored)
                    }
                    PreviewDraftLookup::Expired {
                        expires_at_unix_seconds,
                    } => {
                        preview_expires_at = Some(expires_at_unix_seconds);
                        preview_token_expired = true;
                        self.drafts.lock().unwrap().remove(token);
                        None
                    }
                    PreviewDraftLookup::Missing => {
                        self.drafts.lock().unwrap().remove(token);
                        None
                    }
                };
            }
            match load_preview_draft(self.workspace_path(), token) {
                PreviewDraftLookup::Found {
                    draft,
                    expires_at_unix_seconds,
                } => {
                    preview_expires_at = Some(expires_at_unix_seconds);
                    self.drafts
                        .lock()
                        .unwrap()
                        .insert(token.clone(), (*draft).clone());
                    Some((*draft).clone())
                }
                PreviewDraftLookup::Expired {
                    expires_at_unix_seconds,
                } => {
                    preview_expires_at = Some(expires_at_unix_seconds);
                    preview_token_expired = true;
                    None
                }
                PreviewDraftLookup::Missing => None,
            }
        });
        if wants_write && input.preview_token.is_some() && stored.is_none() {
            return Err(invalid_input(
                "previewToken",
                if preview_token_expired {
                    "previewToken has expired or its workspace record was removed"
                } else {
                    "previewToken was not found in this workspace"
                },
                "Generate a fresh draft_edit preview in this workspace, then adopt its new previewToken",
                Some(json!({
                    "code": "preview_token_not_found",
                    "expired": preview_token_expired,
                    "expiresAtUnixSeconds": preview_expires_at,
                    "retryable": false,
                })),
            ));
        }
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
            let draft_hash = hash_json(&stored.plan.edit).map_err(err)?;
            let expected_token = hash_json(&json!({
                "workspace": self.workspace_path().to_string_lossy(),
                "editlistPath": editlist_path.to_string_lossy(),
                "baseHash": stored.base_hash,
                "draftHash": draft_hash,
            }))
            .map_err(err)?;
            if draft_hash != stored.draft_hash
                || input.preview_token.as_deref() != Some(expected_token.as_str())
            {
                return Err(invalid_input(
                    "previewToken",
                    "the persisted preview draft was modified after it was generated",
                    "Generate a fresh draft_edit preview and adopt that new previewToken",
                    Some(json!({"code": "preview_token_mismatch", "retryable": false})),
                ));
            }
            let report = validate_editlist(&stored.plan.edit);
            if !report.errors.is_empty() {
                return Err(invalid_input(
                    "previewToken",
                    "the persisted preview draft is not a valid EditList",
                    "Generate a fresh draft_edit preview and adopt that new previewToken",
                    Some(json!({"code": "preview_token_mismatch", "retryable": false})),
                ));
            }
            let (written_hash, transaction_id, receipt) = self
                    .write_editlist_transaction(
                        &editlist_path,
                        &stored.plan.edit,
                        "draft_edit",
                        json!({"editlistPath": editlist_path.to_string_lossy(), "previewTokenOnly": input.editlist_path.is_empty()}),
                        json!({"previewToken": input.preview_token, "clipCount": stored.plan.clips.len()}),
                        validation_json(&stored.plan.validation),
                    )
                    .map_err(err)?;
            let preview_token_text = input.preview_token.clone().unwrap_or_default();
            let details_path = draft_store::preview_draft_dir(self.workspace_path())
                .join(format!("{preview_token_text}.json"));
            let draft_details = if input.include_details.unwrap_or(false) {
                serde_json::to_value(&stored.plan).unwrap_or(Value::Null)
            } else {
                Value::Null
            };
            return Ok(Json(json!({
                "applied": true,
                "written": true,
                "transactionId": transaction_id,
                "path": editlist_path.to_string_lossy(),
                "editlistHash": written_hash,
                "receiptPath": receipt.to_string_lossy(),
                "previewToken": input.preview_token,
                "previewRecordPath": details_path.to_string_lossy(),
                "detailsPath": details_path.to_string_lossy(),
                "draftWritten": false,
                "draftPath": Value::Null,
                "draftSummary": draft_plan_summary(&stored.plan),
                "detailsIncluded": input.include_details.unwrap_or(false),
                "draft": draft_details,
                "next": "Draft adopted from the workspace-persisted preview. Use validate_editlist or render_proxy_segment for verification, then render_export for final output."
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
        if !editlist_path.starts_with(self.workspace_path()) {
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
            // 一致しないときに先頭トラックへ代替しない（監査 hl#22）。
            // 通常の拍取り込みと同じく、明示 id か素材パスで照合し、一致なしは
            // 候補 id とともに audio_track_not_found を返す。
            let matching = edit
                .audio_tracks
                .iter()
                .filter(|track| {
                    input
                        .music_audio_track_id
                        .as_ref()
                        .is_some_and(|id| id == &track.id)
                        || (input.music_audio_track_id.is_none()
                            && media_path_matches(editlist_base, &track.path, &music_media))
                })
                .collect::<Vec<_>>();
            if matching.is_empty() {
                return Err(invalid_input(
                    "musicAnalysisPath",
                    "no audio track in the EditList matches this music analysis",
                    "Add the music file as an audioTrack first, or pass musicAudioTrackId for the intended track",
                    Some(json!({
                        "code": "audio_track_not_found",
                        "analysisMediaPath": music.media.path,
                        "candidateAudioTrackIds": edit.audio_tracks.iter().map(|track| track.id.clone()).collect::<Vec<_>>(),
                    })),
                ));
            }
            // 同じ曲を複数配置している場合はすべての配置へ拍を写す
            //（import_beat_markers と同じ規則）。
            let fallback_duration = shared_timeline_duration(&edit).max(audio.duration_seconds);
            for track in matching {
                beat_markers.extend(audio_track_marker_beats(track, audio, fallback_duration));
            }
            beat_markers.sort_by(|a, b| a.0.total_cmp(&b.0));
            beat_markers.dedup_by(|a, b| (a.0 - b.0).abs() < 0.012 && a.1 == b.1);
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
        if options.pre_seconds.is_finite() && options.pre_seconds >= 0.0 {
            for analysis in &analyses {
                let Some(source_id) = analysis.source_id.as_deref() else {
                    continue;
                };
                for event in &analysis.events {
                    if !event.kind.to_ascii_lowercase().contains("kill")
                        || !event.time.is_finite()
                        || event.time < 0.0
                    {
                        continue;
                    }
                    let key = event
                        .key
                        .clone()
                        .filter(|key| !key.trim().is_empty())
                        .unwrap_or_else(|| {
                            format!("{}:{}ms", source_id, (event.time * 1000.0).round() as i64)
                        });
                    let forced = options.force_event_keys.contains(&key);
                    let eligible = !event.rejected
                        && (event.own_kill || event.manual || forced)
                        && (event.manual || forced || event.confidence >= options.min_confidence);
                    if eligible && event.time < options.pre_seconds {
                        return Err(invalid_input(
                            "analysisPaths",
                            format!(
                                "eligible kill event '{key}' starts before the draft preroll (time {:.3}s < preSeconds {:.3}s)",
                                event.time, options.pre_seconds
                            ),
                            "Reject this candidate, lower preSeconds, choose a later hero/event, or move the source media in/out point before drafting; no panic or partial draft was produced",
                            Some(json!({
                                "code": "event_before_preroll",
                                "eventKey": key,
                                "sourceId": source_id,
                                "eventTime": event.time,
                                "preSeconds": options.pre_seconds,
                                "requiredMinimumEventTime": options.pre_seconds,
                                "retryable": false,
                            })),
                        ));
                    }
                }
            }
        }
        let plan = build_auto_draft(&edit, &analyses, &beat_markers, &library, &options).map_err(|error| {
                let no_usable_kills = error.to_string().contains("no usable") || error.to_string().contains("usable own-kill");
                invalid_input(
                    "analysisPaths",
                    error.to_string(),
                    if no_usable_kills {
                        "draft_edit uses events already classified as ownKillCandidate, plus manualKill rows. For a human-approved killFeedLineCandidate call set_kill_review_statuses with markAsOwnKill=true, or add exact times with add_manual_kills. Also ensure beats exist (pass musicAnalysisPath or import them first)."
                    } else {
                        "Confirm that the analyses contain usable own-kill events and that beat markers exist (pass musicAnalysisPath or import beats first)"
                    },
                    Some(json!({"code": "draft_planning_failed", "ownKillSolutions": ["use existing ownKillCandidate events", "set_kill_review_statuses with markAsOwnKill=true for confirmed killFeedLineCandidate rows", "add_manual_kills for exact manual own-kill times"]})),
                )
            })?;
        if !plan.validation.errors.is_empty() {
            return Err(editlist_validation_error("editlistPath", &plan.validation));
        }
        let base_hash = hash_json(&edit).map_err(err)?;
        let draft_hash = hash_json(&plan.edit).map_err(err)?;
        let preview_token = hash_json(&json!({
            "workspace": self.workspace_path().to_string_lossy(),
            "editlistPath": editlist_path.to_string_lossy(),
            "baseHash": base_hash,
            "draftHash": draft_hash,
        }))
        .map_err(err)?;
        let stored_draft = StoredDraft {
            editlist_path: editlist_path.clone(),
            base_hash: base_hash.clone(),
            draft_hash: draft_hash.clone(),
            plan: plan.clone(),
        };
        self.drafts
            .lock()
            .unwrap()
            .insert(preview_token.clone(), stored_draft.clone());
        let (preview_record_path, preview_expires_at_unix_seconds) =
            persist_preview_draft(self.workspace_path(), &preview_token, &stored_draft)
                .map_err(err)?;
        let mut draft_written = false;
        let mut draft_path_json = Value::Null;
        if let Some(path) = &input.draft_path {
            let draft_path = self.write_path(path).map_err(err)?;
            let draft_cmp = draft_path
                .canonicalize()
                .unwrap_or_else(|_| draft_path.clone());
            let same_as_editlist = draft_cmp == editlist_path
                || hl_editlist::editlist_path_text(&draft_cmp)
                    .eq_ignore_ascii_case(&hl_editlist::editlist_path_text(&editlist_path));
            if same_as_editlist {
                return Err(invalid_input(
                    "draftPath",
                    "draftPath must be different from editlistPath",
                    "Write the preview draft to a separate file, inspect/render it, then adopt it with write=true and previewToken",
                    Some(json!({"code": "draft_path_is_editlist"})),
                ));
            }
            let validation = validation_json(&plan.validation);
            // 別フォルダーへ書く確認用の複製は、区間プロキシと同じく参照を
            // 写し先の基準へ付け替える（監査 hl#23）。採用用の原本
            // （stored.plan.edit）とハッシュは元の基準のまま残す。
            let mut preview_edit = plan.edit.clone();
            let editlist_dir = editlist_path.parent().unwrap_or_else(|| Path::new("."));
            let draft_dir = draft_path.parent().unwrap_or_else(|| Path::new("."));
            if draft_dir != editlist_dir {
                rebase_editlist_paths(&mut preview_edit, editlist_dir, draft_dir);
            }
            let (_, _, _) = self
                    .write_editlist_transaction(
                        &draft_path,
                        &preview_edit,
                        "draft_edit_preview",
                        json!({"editlistPath": input.editlist_path, "analysisPaths": input.analysis_paths}),
                        json!({"previewToken": preview_token}),
                        validation,
                    )
                    .map_err(|error|new_editlist_error("draftPath",error))?;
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
                    Some(json!({"code": "preview_token_mismatch", "retryable": false})),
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

        let details_included = input.include_details.unwrap_or(false);
        let draft_details = if details_included {
            serde_json::to_value(&plan).map_err(|e| err(e.into()))?
        } else {
            Value::Null
        };
        Ok(Json(json!({
            "applied": applied,
            "written": applied,
            "transactionId": transaction_id,
            "path": editlist_path.to_string_lossy(),
            "editlistHash": if applied { json!(draft_hash) } else { Value::Null },
            "receiptPath": receipt_path,
            "previewToken": preview_token,
            "previewTokenExpiresAtUnixSeconds": preview_expires_at_unix_seconds,
            "previewTokenTtlSeconds": draft_store::PREVIEW_DRAFT_TTL_SECONDS,
            "previewRecordPath": preview_record_path.to_string_lossy(),
            "detailsPath": preview_record_path.to_string_lossy(),
            "draftWritten": draft_written,
            "draftPath": draft_path_json,
            "draftSummary": draft_plan_summary(&plan),
            "detailsIncluded": details_included,
            "draft": draft_details,
            "next": if applied {
                "Draft adopted. Use validate_editlist or render_proxy_segment on editlistPath for final verification."
            } else {
                "Preview this draft (draftPath can be passed to render_proxy_segment), then call draft_edit again with write=true and this previewToken to adopt it. Full draft details are in detailsPath; pass includeDetails=true only when inline JSON is needed."
            }
        })))
    }
}
