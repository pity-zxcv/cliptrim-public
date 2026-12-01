//! Kill-review tool payloads and draft analysis conversion.
//!
//! Kept outside `lib.rs` so the MCP server shell stays below the structural
//! size budget while GUI/MCP review behavior remains shared.

use std::path::{Path, PathBuf};

use anyhow::Result;
use hl_analysis::{
    AnalysisDocument, KillCandidateMeta, KillLabelAction, KillLabelCandidate, KillReviewStatus,
    count_label_candidates, default_cache_dir, record_kill_label, save_kill_review,
};
use hl_editlist::{AutoDraftAnalysis, AutoDraftEvent, EditList};
use rmcp::ErrorData as McpError;
use serde_json::{Value, json};

use crate::tool_support::{
    AddManualKillInput, SetKillReviewStatusInput, analysis_ref_for_editlist, err, invalid_input,
    media_path_matches, read_analysis_document, review_for_analysis,
};

/// 学習用ラベルは fail-open。保存できなくても確認操作自体は成功させる。
pub(crate) fn record_review_label_fail_open(
    document: &AnalysisDocument,
    action: KillLabelAction,
    time: f64,
    source_time: Option<f64>,
    source_kind: Option<String>,
    confidence: f64,
    manual: bool,
) -> Option<String> {
    let media = PathBuf::from(&document.media.path);
    if !media.exists() {
        return None;
    }
    let own = source_kind.as_deref() == Some("ownKillCandidate")
        || source_kind.as_deref() == Some(hl_analysis::MANUAL_KILL_KIND)
        || manual;
    let event = KillLabelCandidate {
        time,
        kind: if own { "ownKill" } else { "otherKill" }.to_string(),
        action,
        source_time,
        source_kind,
        confidence,
        manual,
        certainty: String::new(),
        note: String::new(),
    };
    record_kill_label(&default_cache_dir(), &media, event)
        .ok()
        .map(|path| path.to_string_lossy().replace('\\', "/"))
}

pub(crate) fn get_kill_review_response(analysis_path: &Path) -> Result<Value> {
    let document = read_analysis_document(analysis_path)?;
    let (cache_path, review) = review_for_analysis(analysis_path, &document);
    let counts = count_label_candidates(&default_cache_dir());
    let kill_events = document
        .events
        .iter()
        .filter(|event| {
            hl_analysis::is_kill_event(&event.kind)
                || event.kind == hl_analysis::KILL_CONFIRMED_KIND
        })
        .collect::<Vec<_>>();
    let mut candidates = review.candidates.clone();
    for summary in hl_analysis::summarize_kill_events(&kill_events) {
        let representative = summary.representative;
        let exists = candidates.iter().any(|candidate| {
            !candidate.manual
                && candidate.kind == representative.kind
                && (candidate.time - representative.time).abs() <= 0.02
        });
        if !exists {
            candidates.push(KillCandidateMeta {
                time: representative.time,
                kind: representative.kind.clone(),
                status: KillReviewStatus::Unreviewed,
                manual: false,
                corrected_time: None,
            });
        }
    }
    candidates.sort_by(|a, b| a.time.total_cmp(&b.time).then(a.kind.cmp(&b.kind)));
    let unreviewed = candidates
        .iter()
        .filter(|candidate| candidate.status == KillReviewStatus::Unreviewed)
        .count();
    Ok(json!({
        "analysisPath": analysis_path.to_string_lossy(),
        "sharedCachePath": cache_path.as_ref().map(|path| path.to_string_lossy()),
        "reviewMetaPath": cache_path.as_ref().map(|path| hl_analysis::review_meta_path(path).to_string_lossy().into_owned()),
        "candidates": candidates,
        "candidateCount": candidates.len(),
        "unreviewedCount": unreviewed,
        "allowedKinds": ["ownKillCandidate", "killFeedLineCandidate", "killConfirmed", "manualKill"],
        "allowedStatuses": ["unreviewed", "confirmed", "hold", "rejected"],
        "labelCounts": counts,
    }))
}

fn missing_shared_cache_error() -> McpError {
    invalid_input(
        "analysisPath",
        "shared analysis cache path was not found",
        "Run analyze_media with useCache=true so GUI and MCP share the same cache entry",
        Some(json!({"code": "shared_cache_missing"})),
    )
}

pub(crate) fn set_kill_review_status_response(
    analysis_path: &Path,
    input: SetKillReviewStatusInput,
) -> std::result::Result<Value, McpError> {
    let document = read_analysis_document(analysis_path).map_err(err)?;
    let (cache_path, mut review) = review_for_analysis(analysis_path, &document);
    let Some(cache_path) = cache_path else {
        return Err(missing_shared_cache_error());
    };
    let status = input
        .status
        .as_deref()
        .map(|value| {
            KillReviewStatus::parse(value).ok_or_else(|| {
                invalid_input(
                    "status",
                    format!("unknown review status '{value}'"),
                    "Use unreviewed, confirmed, hold, or rejected",
                    Some(json!({"code": "unknown_review_status"})),
                )
            })
        })
        .transpose()?;
    if status.is_none() && input.corrected_time.is_none() {
        return Err(invalid_input(
            "status",
            "status or correctedTime is required",
            "Pass a review status, a corrected time, or both",
            Some(json!({"code": "empty_review_update"})),
        ));
    }
    if let Some(status) = status {
        review.set_status(input.time, &input.kind, input.manual, status);
    }
    if let Some(corrected) = input.corrected_time
        && !review.correct_time(input.time, &input.kind, input.manual, corrected)
    {
        return Err(invalid_input(
            "correctedTime",
            "correctedTime must be finite and non-negative",
            "Pass the corrected source time in seconds",
            Some(json!({"code": "invalid_corrected_time"})),
        ));
    }
    save_kill_review(&cache_path, &review).map_err(err)?;
    let meta = review
        .meta_for(input.time, &input.kind, input.manual)
        .cloned();
    let effective_time = meta
        .as_ref()
        .map(|meta| meta.effective_time())
        .unwrap_or(input.time);
    let action = if input.corrected_time.is_some() {
        KillLabelAction::Corrected
    } else if status == Some(KillReviewStatus::Rejected) {
        KillLabelAction::Rejected
    } else {
        KillLabelAction::Confirmed
    };
    let label_path = record_review_label_fail_open(
        &document,
        action,
        effective_time,
        Some(input.time),
        Some(input.kind.clone()),
        input.confidence,
        input.manual,
    );
    Ok(json!({
        "written": true,
        "sharedCachePath": cache_path.to_string_lossy(),
        "reviewMetaPath": hl_analysis::review_meta_path(&cache_path).to_string_lossy(),
        "candidate": meta,
        "labelPath": label_path,
        "labelWrite": "fail-open",
    }))
}

pub(crate) fn add_manual_kill_response(
    analysis_path: &Path,
    input: AddManualKillInput,
) -> std::result::Result<Value, McpError> {
    if !input.time.is_finite() || input.time < 0.0 {
        return Err(invalid_input(
            "time",
            "time must be finite and non-negative",
            "Pass the source time in seconds",
            Some(json!({"code": "invalid_time"})),
        ));
    }
    let document = read_analysis_document(analysis_path).map_err(err)?;
    let (cache_path, mut review) = review_for_analysis(analysis_path, &document);
    let Some(cache_path) = cache_path else {
        return Err(missing_shared_cache_error());
    };
    let added = review.upsert_manual(input.time);
    save_kill_review(&cache_path, &review).map_err(err)?;
    let label_path = if added {
        record_review_label_fail_open(
            &document,
            KillLabelAction::Manual,
            input.time,
            Some(input.time),
            Some(hl_analysis::MANUAL_KILL_KIND.to_string()),
            1.0,
            true,
        )
    } else {
        None
    };
    Ok(json!({
        "written": true,
        "added": added,
        "sharedCachePath": cache_path.to_string_lossy(),
        "reviewMetaPath": hl_analysis::review_meta_path(&cache_path).to_string_lossy(),
        "candidate": review.meta_for(input.time, hl_analysis::MANUAL_KILL_KIND, true),
        "labelPath": label_path,
        "labelWrite": "fail-open",
    }))
}

pub(crate) fn set_kill_review_statuses_response(
    analysis_path: &Path,
    input: crate::tool_support::SetKillReviewStatusesInput,
) -> std::result::Result<Value, McpError> {
    if input.updates.is_empty() || input.updates.len() > 500 {
        return Err(invalid_input(
            "updates",
            "updates must contain 1..=500 entries",
            "Pass one or more review updates; split very large batches",
            Some(json!({"code": "invalid_review_batch_size"})),
        ));
    }
    let document = read_analysis_document(analysis_path).map_err(err)?;
    let (cache_path, mut review) = review_for_analysis(analysis_path, &document);
    let Some(cache_path) = cache_path else {
        return Err(missing_shared_cache_error());
    };
    let mut parsed = Vec::new();
    for (index, update) in input.updates.iter().enumerate() {
        if !update.time.is_finite() || update.time < 0.0 {
            return Err(invalid_input(
                &format!("updates[{index}].time"),
                "time must be finite and non-negative",
                "Pass the original identity time in seconds; no review sidecar write was performed",
                Some(json!({"code": "invalid_time", "atomic": true, "written": false})),
            ));
        }
        if let Some(corrected) = update.corrected_time
            && (!corrected.is_finite() || corrected < 0.0)
        {
            return Err(invalid_input(
                &format!("updates[{index}].correctedTime"),
                "correctedTime must be finite and non-negative",
                "Pass the corrected source time in seconds; no review sidecar write was performed",
                Some(json!({"code": "invalid_corrected_time", "atomic": true, "written": false})),
            ));
        }
        let status = update
            .status
            .as_deref()
            .map(|value| {
                KillReviewStatus::parse(value).ok_or_else(|| {
                    invalid_input(
                        &format!("updates[{index}].status"),
                        format!("unknown review status '{value}'"),
                        "Use one of: unreviewed, confirmed, hold, rejected; no review sidecar write was performed",
                        Some(json!({"code": "unknown_review_status", "allowed": ["unreviewed", "confirmed", "hold", "rejected"], "atomic": true, "written": false})),
                    )
                })
            })
            .transpose()?;
        if status.is_none() && update.corrected_time.is_none() {
            return Err(invalid_input(
                &format!("updates[{index}].status"),
                "status or correctedTime is required",
                "Pass a review status, a corrected time, or both; no review sidecar write was performed",
                Some(json!({"code": "empty_review_update", "atomic": true, "written": false})),
            ));
        }
        parsed.push((update, status));
    }
    // All validation completed above. Apply the batch in memory and write the
    // sidecar once; either this single atomic replacement succeeds or none of
    // the batch is persisted.
    for (update, status) in &parsed {
        if let Some(status) = status {
            review.set_status(update.time, &update.kind, update.manual, *status);
        }
        if let Some(corrected) = update.corrected_time {
            let _ = review.correct_time(update.time, &update.kind, update.manual, corrected);
        }
    }
    save_kill_review(&cache_path, &review).map_err(err)?;
    let mut results = Vec::new();
    for (update, status) in parsed {
        let meta = review
            .meta_for(update.time, &update.kind, update.manual)
            .cloned();
        let effective_time = meta
            .as_ref()
            .map(|meta| meta.effective_time())
            .unwrap_or(update.time);
        let action = if update.corrected_time.is_some() {
            KillLabelAction::Corrected
        } else if status == Some(KillReviewStatus::Rejected) {
            KillLabelAction::Rejected
        } else {
            KillLabelAction::Confirmed
        };
        let label_path = record_review_label_fail_open(
            &document,
            action,
            effective_time,
            Some(update.time),
            Some(update.kind.clone()),
            update.confidence,
            update.manual,
        );
        results.push(json!({"time": update.time, "kind": update.kind, "candidate": meta, "labelPath": label_path}));
    }
    Ok(json!({
        "written": true,
        "atomic": true,
        "updateCount": results.len(),
        "sharedCachePath": cache_path.to_string_lossy(),
        "reviewMetaPath": hl_analysis::review_meta_path(&cache_path).to_string_lossy(),
        "results": results,
        "labelWrite": "fail-open",
    }))
}

pub(crate) fn auto_draft_analysis(
    edit: &EditList,
    editlist_path: &Path,
    analysis_path: &Path,
    document: &AnalysisDocument,
) -> AutoDraftAnalysis {
    let editlist_base = editlist_path.parent().unwrap_or_else(|| Path::new("."));
    let media_path = PathBuf::from(&document.media.path);
    let source = edit
        .sources
        .iter()
        .find(|source| media_path_matches(editlist_base, &source.path, &media_path));
    let source_id = source.map(|source| source.id.clone());
    let analysis_ref = analysis_ref_for_editlist(editlist_path, analysis_path);
    let (_review_cache_path, review) = review_for_analysis(analysis_path, document);
    let kill_events = document
        .events
        .iter()
        .filter(|event| {
            hl_analysis::is_kill_event(&event.kind)
                || event.kind == hl_analysis::KILL_CONFIRMED_KIND
        })
        .collect::<Vec<_>>();
    let mut events = hl_analysis::summarize_kill_events(&kill_events)
        .iter()
        .map(|summary| {
            let representative = summary.representative;
            let meta = review
                .meta_for(representative.time, &representative.kind, false)
                .cloned();
            let status = hl_analysis::review_status_for_group(&review, summary);
            let effective_time = meta
                .as_ref()
                .map(|meta| meta.effective_time())
                .unwrap_or(representative.time);
            AutoDraftEvent {
                key: source_id.as_ref().map(|source_id| {
                    format!(
                        "{}:{}ms",
                        source_id,
                        (effective_time * 1000.0).round() as i64
                    )
                }),
                time: effective_time,
                kind: representative.kind.clone(),
                confidence: if status == KillReviewStatus::Confirmed {
                    representative.confidence.max(1.0)
                } else {
                    representative.confidence
                },
                own_kill: summary.own,
                manual: false,
                rejected: status == KillReviewStatus::Rejected,
            }
        })
        .collect::<Vec<_>>();
    if let Some(source_id) = &source_id {
        events.extend(review.manual_candidates().map(|manual| AutoDraftEvent {
            key: Some(format!(
                "{}:{}ms",
                source_id,
                (manual.effective_time() * 1000.0).round() as i64
            )),
            time: manual.effective_time(),
            kind: manual.kind.clone(),
            confidence: 1.0,
            own_kill: true,
            manual: true,
            rejected: manual.status == KillReviewStatus::Rejected,
        }));
    }
    AutoDraftAnalysis {
        source_id,
        media_path: document.media.path.clone(),
        analysis_path: Some(analysis_ref),
        events,
    }
}
