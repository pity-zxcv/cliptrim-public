//! Detailed EditList validation/alignment reporting.

use std::path::Path;

use hl_analysis::AnalysisDocument;
use hl_editlist::{EditList, Effect, effect_density, output_clip_durations, validate_editlist};
use serde_json::{Value, json};

use crate::tool_support::validation_json;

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
                    let primary_effect_output = clip
                        .effects
                        .iter()
                        .map(|effect| match effect {
                            Effect::Impact {
                                at,
                                punch,
                                shake,
                                flash,
                                intensity,
                                ..
                            } => (at.seconds(), *punch + *shake + *flash + *intensity),
                        })
                        .max_by(|a, b| a.1.total_cmp(&b.1).then(a.0.total_cmp(&b.0)))
                        .map(|(time, _)| clip_start + time);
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
                        let role = if primary_effect_output
                            .is_some_and(|primary| (primary - output_time).abs() <= 0.08)
                        {
                            "primaryKill"
                        } else {
                            "secondaryKill"
                        };
                        beat_event_alignment.push(json!({
                            "clipId": clip.id,
                            "role": role,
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
                        let role = if primary_effect_output
                            .is_some_and(|primary| (primary - output_time).abs() <= 0.001)
                        {
                            "stylePrimaryImpact"
                        } else {
                            "secondaryImpact"
                        };
                        alignment.push(json!({
                            "clipId": clip.id,
                            "role": role,
                            "effectTime": output_time,
                            "nearestEventDeltaMs": if nearest_event.is_finite() { Value::from(nearest_event) } else { Value::Null },
                            "nearestBeatDeltaMs": nearest_beat.filter(|v| v.is_finite()).map(Value::from).unwrap_or(Value::Null),
                        }));
                    }
                }
            }
        }
    }
    // Compact summary: only the maximum deviation plus the rows that actually
    // need correction. Verbose per-row details stay in detailsPath JSON.
    // Secondary impacts are intentionally rhythm-offset echoes in styles, so
    // they are informational and never listed as needing fixes. A style
    // primary impact is only actionable when it sits on the video event
    // itself (nearestEventDeltaMs small) yet still misses the beat.
    let frame_ms = 1000.0 / edit.project.output.fps.fps();
    let fix_tolerance_ms = frame_ms * 1.5;
    let mut needs_fix = Vec::new();
    fn role_summary(rows: &[Value], role: &str, key: &str) -> Value {
        let mut count = 0usize;
        let mut max_abs = 0.0f64;
        for row in rows {
            if row.get("role").and_then(Value::as_str) != Some(role) {
                continue;
            }
            count += 1;
            let delta = row
                .get(key)
                .and_then(Value::as_f64)
                .unwrap_or(f64::NAN)
                .abs();
            if delta.is_finite() {
                max_abs = max_abs.max(delta);
            }
        }
        json!({
            "count": count,
            "maxAbsDeltaMs": if count > 0 && max_abs.is_finite() { Value::from(max_abs) } else { Value::Null },
        })
    }
    for row in &beat_event_alignment {
        if row.get("role").and_then(Value::as_str) != Some("primaryKill") {
            continue;
        }
        let delta = row
            .get("markerMinusEventMs")
            .and_then(Value::as_f64)
            .unwrap_or(f64::NAN);
        if delta.is_finite() && delta.abs() > fix_tolerance_ms {
            needs_fix.push(json!({
                "kind": "primaryKillBeatMismatch",
                "clipId": row.get("clipId").cloned().unwrap_or(Value::Null),
                "eventOutputTime": row.get("eventOutputTime").cloned().unwrap_or(Value::Null),
                "deltaMs": delta,
                "next": "align_clip_to_beat for this clip, or move the marker if the kill is intentionally off-beat",
            }));
        }
    }
    for row in &alignment {
        if row.get("role").and_then(Value::as_str) != Some("stylePrimaryImpact") {
            continue;
        }
        let beat_delta = row
            .get("nearestBeatDeltaMs")
            .and_then(Value::as_f64)
            .unwrap_or(f64::NAN);
        let event_delta = row
            .get("nearestEventDeltaMs")
            .and_then(Value::as_f64)
            .unwrap_or(f64::INFINITY);
        if beat_delta.is_finite()
            && beat_delta.abs() > fix_tolerance_ms
            && event_delta <= frame_ms * 1.5
        {
            needs_fix.push(json!({
                "kind": "stylePrimaryImpactBeatMismatch",
                "clipId": row.get("clipId").cloned().unwrap_or(Value::Null),
                "effectTime": row.get("effectTime").cloned().unwrap_or(Value::Null),
                "deltaMs": beat_delta,
                "next": "the primary impact sits on the kill event but misses the beat; re-run align_clip_to_beat or adjust the impact timing in the style",
            }));
        }
    }
    json!({
        "validation": validation_json(&report),
        "effectDensity": density,
        "beatAlignmentSummary": {
            "primaryKill": role_summary(&beat_event_alignment, "primaryKill", "markerMinusEventMs"),
            "stylePrimaryImpact": role_summary(&alignment, "stylePrimaryImpact", "nearestBeatDeltaMs"),
            "secondaryImpact": role_summary(&alignment, "secondaryImpact", "nearestBeatDeltaMs"),
            "fixToleranceMs": fix_tolerance_ms,
            "needsFixCount": needs_fix.len(),
            "needsFix": needs_fix,
        },
        "audioAlignment": alignment,
        "beatEventAlignment": beat_event_alignment,
        "beatEventAlignmentUnits": {
            "deltaMs": "nearest marker output time minus timeMapped video-event output time using clip_start_times (transition overlaps subtracted), the same timeline algorithm as align_clip_to_beat; positive means the marker is later",
            "deltaFrames": "deltaMs converted at project output fps",
        },
        "effectiveFpsWarnings": report.warnings.iter().filter(|w| w.message.contains("effective fps")).map(|w| json!({"path": w.path, "message": w.message})).collect::<Vec<_>>(),
    })
}
