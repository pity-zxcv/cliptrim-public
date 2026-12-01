//! Highlight style application implementation.

use super::*;

impl HlMcpServer {
    pub(crate) fn apply_style_inner(
        &self,
        input: ApplyStyleInput,
    ) -> Result<Json<Value>, ToolError> {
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
        let mut grade_warnings = Vec::new();
        let mut grade_source = "explicit";
        let mut select_grade = |clip: Option<&hl_editlist::Clip>, anchor: f64| {
            if let Some(grade) = input.grade {
                return grade;
            }
            let Some(clip) = clip else {
                grade_source = "default-new-impact";
                grade_warnings.push("grade was omitted and the target has no existing impact; normal grade was used".to_string());
                return KillGrade::Normal;
            };
            let (grade, source, warning) = inferred_style_grade(clip, &style, anchor);
            grade_source = source;
            if let Some(warning) = warning {
                grade_warnings.push(warning);
            }
            grade
        };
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
            let grade = select_grade(Some(clip), anchor);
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
            let existing_clip = edit.tracks.first().and_then(|track| {
                track.clips.iter().find(|clip| {
                    clip.source_id == source_id
                        && source_time >= clip.source_range.start.seconds() - 1e-7
                        && source_time <= clip.source_range.end_seconds() + 1e-7
                })
            });
            let grade = select_grade(existing_clip, source_time);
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
            json!({"editlistPath": input.editlist_path, "styleId": input.style_id, "clipId": input.clip_id, "sourceId": input.source_id, "sourceTime": input.source_time, "grade": application.grade}),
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
            "gradeSource": grade_source,
            "warnings": grade_warnings,
            "validation": validation_json(&validation),
            "receiptPath": receipt.to_string_lossy(),
        })))
    }
}
