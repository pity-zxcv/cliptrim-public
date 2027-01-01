//! 保存対象になるクリップの判定（C# `ExportableClipSelector`、technical-spec §6・§8、
//! ui-spec §4.5、docs/auto-cut-learning-plan.md §6.1）。
//! 保存計画・容量見積もり・保存前検査で同じ規則を使うために1か所へ集める。
//!
//! 除外する理由: 開始または終了が未設定（未完成）、空・逆転、安全境界の上にない、
//! 先に現れたクリップと完全に重複。さらに、提案から作られた未確認のクリップ
//! （`ReviewState::Pending`）は保存対象から外し、`blocking_issues` でも報告する
//! （不変条件 I2）。UI のボタン制御だけに頼らず、保存計画を作るこの層で止めることで、
//! 提案が確認されないまま保存される経路を無くす。
//! 並び順は `ClipSet::ordered_clips`（元の開始時刻順）に従い、重複判定も並び順の
//! 先勝ちで行う。

use crate::editing::{ClipSet, CutRange, EditNotification, EditNotificationCode};
use crate::planning::CutPlanner;

/// 保存できるクリップだけを、並び順のまま返す。未確認の提案クリップは含まない。
pub fn select<'a>(planner: &CutPlanner, clips: &'a ClipSet) -> Vec<&'a CutRange> {
    let mut exportable = Vec::new();
    let mut kept: Vec<&CutRange> = Vec::new();
    for clip in clips.ordered_clips() {
        if clip.is_awaiting_review() {
            continue;
        }
        if kept.iter().any(|other| other.id == clip.id) {
            continue;
        }
        let (Some(start), Some(end)) = (clip.start_pts, clip.end_pts) else {
            continue;
        };
        if end <= start {
            continue;
        }
        if !planner.is_on_safe_boundary(start, end) {
            continue;
        }
        if kept.iter().any(|other| other.is_exact_duplicate_of(clip)) {
            continue;
        }
        kept.push(clip);
        exportable.push(clip);
    }
    exportable
}

/// 保存できないクリップの理由（通知帯に出す）。未完成は「除外してよい」ので混ざらない。
pub fn blocking_issues(planner: &CutPlanner, clips: &ClipSet) -> Vec<EditNotification> {
    let mut issues = Vec::new();
    let mut kept: Vec<&CutRange> = Vec::new();
    for clip in clips.ordered_clips() {
        let (Some(start), Some(end)) = (clip.start_pts, clip.end_pts) else {
            continue;
        };

        // 未確認の提案クリップは、範囲が正しくても保存させない（不変条件 I2）。
        // 完成していない提案クリップは未完成として扱い、確認を求める理由にはしない。
        if clip.is_awaiting_review() && end > start {
            issues.push(EditNotification {
                code: EditNotificationCode::SuggestionNotReviewed,
                clip_id: Some(clip.id),
                detail: Some(
                    "提案が未確認です（プレビュー再生を最後まで流して承認してください）"
                        .to_string(),
                ),
            });
            continue;
        }

        if end <= start {
            continue;
        }
        if !planner.is_on_safe_boundary(start, end) {
            issues.push(EditNotification {
                code: EditNotificationCode::RangeOffBoundary,
                clip_id: Some(clip.id),
                detail: Some("安全境界の上にありません".to_string()),
            });
            continue;
        }

        if let Some(_duplicate) = kept.iter().find(|other| other.is_exact_duplicate_of(clip)) {
            issues.push(EditNotification {
                code: EditNotificationCode::RangeFullyDuplicate,
                clip_id: Some(clip.id),
                detail: Some("保存できるクリップと完全に重複しています".to_string()),
            });
            continue;
        }

        kept.push(clip);
    }
    issues
}
