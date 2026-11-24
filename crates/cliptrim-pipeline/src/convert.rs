//! `cliptrim_core` の型（`Timestamp`）と storage `domain` の型（`DateTimeOffset`）
//! の橋渡し。保存計画・実行結果・検証レポート・receipt は media 側では core の型で
//! 流れ、storage の永続化・削除サービスは domain の型を受け取る。

use cliptrim_core::{
    Timestamp, VerificationCheckCode as CoreCheckCode, VerificationLevel as CoreLevel,
};
use cliptrim_storage::domain;
use cliptrim_storage::dotnet_time::DateTimeOffset;

/// core `Timestamp` → storage `DateTimeOffset`（UTC 瞬間だけを写す。offset は UTC 固定）。
pub fn to_domain_time(timestamp: Timestamp) -> DateTimeOffset {
    DateTimeOffset::from_unix_ms_utc((timestamp.utc_ticks() - Timestamp::UNIX_EPOCH_TICKS) / 10_000)
}

/// core `VerificationLevel` → storage `domain::VerificationLevel`。
pub fn to_domain_level(level: CoreLevel) -> domain::VerificationLevel {
    match level {
        CoreLevel::Standard => domain::VerificationLevel::Standard,
        CoreLevel::Strong => domain::VerificationLevel::Strong,
    }
}

/// core `VerificationCheckCode` → storage `domain::VerificationCheckCode`。
pub fn to_domain_check_code(code: CoreCheckCode) -> domain::VerificationCheckCode {
    match code {
        CoreCheckCode::VideoPayload => domain::VerificationCheckCode::VideoPayload,
        CoreCheckCode::AudioPayload => domain::VerificationCheckCode::AudioPayload,
        CoreCheckCode::VideoTimestamps => domain::VerificationCheckCode::VideoTimestamps,
        CoreCheckCode::AudioTimestamps => domain::VerificationCheckCode::AudioTimestamps,
        CoreCheckCode::CodecConfig => domain::VerificationCheckCode::CodecConfig,
        CoreCheckCode::GeometryAndColor => domain::VerificationCheckCode::GeometryAndColor,
        CoreCheckCode::AudioFormat => domain::VerificationCheckCode::AudioFormat,
        CoreCheckCode::BoundaryDecode => domain::VerificationCheckCode::BoundaryDecode,
        CoreCheckCode::FrameCount => domain::VerificationCheckCode::FrameCount,
        CoreCheckCode::FullDecode => domain::VerificationCheckCode::FullDecode,
        CoreCheckCode::OutputExists => domain::VerificationCheckCode::OutputExists,
        CoreCheckCode::OutputIdentity => domain::VerificationCheckCode::OutputIdentity,
        CoreCheckCode::NoResidualFiles => domain::VerificationCheckCode::NoResidualFiles,
        CoreCheckCode::PlanMatch => domain::VerificationCheckCode::PlanMatch,
    }
}

/// core `VerificationCheck` → storage `domain::VerificationCheck`。
pub fn to_domain_check(check: &cliptrim_core::VerificationCheck) -> domain::VerificationCheck {
    domain::VerificationCheck {
        code: to_domain_check_code(check.code),
        passed: check.passed,
        detail: check.detail.clone(),
        mismatch_count: check.mismatch_count,
    }
}

/// core `VerificationReport` → storage `domain::VerificationReport`。
pub fn to_domain_report(report: &cliptrim_core::VerificationReport) -> domain::VerificationReport {
    domain::VerificationReport {
        completed_at: to_domain_time(report.completed_at),
        level: to_domain_level(report.level),
        passed: report.passed,
        checks: report.checks.iter().map(to_domain_check).collect(),
        tool_name: report.tool_name.clone(),
        tool_version: report.tool_version.clone(),
    }
}

/// core `VideoSelection` → storage `domain::VideoSelection`。
pub fn to_domain_video(video: &cliptrim_core::VideoSelection) -> domain::VideoSelection {
    domain::VideoSelection {
        stream_index: video.stream_index,
        first_ordinal: video.first_ordinal,
        count: video.count,
        first_pts: video.first_pts,
        last_end_pts: video.last_end_pts,
    }
}

/// core `AudioTrackSelection` → storage `domain::AudioTrackSelection`。
pub fn to_domain_audio(audio: &cliptrim_core::AudioTrackSelection) -> domain::AudioTrackSelection {
    domain::AudioTrackSelection {
        stream_index: audio.stream_index,
        first_ordinal: audio.first_ordinal,
        count: audio.count,
        priming_ordinal: audio.priming_ordinal,
        priming_pts: audio.priming_pts,
        first_pts: audio.first_pts,
        last_end_pts: audio.last_end_pts,
        priming_is_presented: audio.priming_is_presented,
    }
}

/// core `ExportClip` → storage `domain::ExportClip`。
pub fn to_domain_clip(clip: &cliptrim_core::ExportClip) -> domain::ExportClip {
    domain::ExportClip {
        range_id: clip.range_id,
        output_file_name: clip.output_file_name.clone(),
        display_name: clip.display_name.clone(),
        ordinal_in_list: clip.ordinal_in_list,
        video_in_pts: clip.video_in_pts,
        video_out_pts_exclusive: clip.video_out_pts_exclusive,
        video_frame_count: clip.video_frame_count,
        video: to_domain_video(&clip.video),
        audio: clip.audio.iter().map(to_domain_audio).collect(),
        sample_bytes: clip.sample_bytes,
        estimated_bytes: clip.estimated_bytes,
    }
}

/// core `ExportPlan` → storage `domain::ExportPlan`。
pub fn to_domain_plan(plan: &cliptrim_core::ExportPlan) -> domain::ExportPlan {
    domain::ExportPlan {
        plan_id: plan.plan_id.clone(),
        source: plan.source.clone(),
        index_version: plan.index_version,
        edit_revision: plan.edit_revision,
        movie_time_base: plan.movie_time_base,
        output_directory: plan.output_directory.clone(),
        clips: plan.clips.iter().map(to_domain_clip).collect(),
        created_at: to_domain_time(plan.created_at),
    }
}

/// core `ExportClipResult` → storage `domain::ExportClipResult`。
pub fn to_domain_clip_result(result: &cliptrim_core::ExportClipResult) -> domain::ExportClipResult {
    domain::ExportClipResult {
        range_id: result.range_id,
        output_path: result.output_path.clone(),
        succeeded: result.succeeded,
        size: result.size,
        verification: result.verification.as_ref().map(to_domain_report),
        error_code: result.error_code.clone(),
        error_message: result.error_message.clone(),
        audio_priming_mode: result.audio_priming_mode.clone(),
        effective_clip: result.effective_clip.as_ref().map(to_domain_clip),
    }
}

/// core `ExportRunResult` → storage `domain::ExportRunResult`。
pub fn to_domain_run(result: &cliptrim_core::ExportRunResult) -> domain::ExportRunResult {
    domain::ExportRunResult {
        plan_id: result.plan_id.clone(),
        clips: result.clips.iter().map(to_domain_clip_result).collect(),
        cancelled: result.cancelled,
        completed_at: to_domain_time(result.completed_at),
    }
}

/// core `OutputReceipt` → storage `domain::OutputReceipt`。
pub fn to_domain_receipt(receipt: &cliptrim_core::OutputReceipt) -> domain::OutputReceipt {
    domain::OutputReceipt {
        range_id: receipt.range_id,
        output_path: receipt.output_path.clone(),
        volume_serial: receipt.volume_serial.clone(),
        file_id: receipt.file_id.clone(),
        sha256: receipt.sha256.clone(),
        size: receipt.size,
        plan_id: receipt.plan_id.clone(),
        edit_revision: receipt.edit_revision,
        committed_at: to_domain_time(receipt.committed_at),
        verified_level: to_domain_level(receipt.verified_level),
        verified: receipt.verified,
        source_sha256: receipt.source_sha256.clone(),
    }
}
