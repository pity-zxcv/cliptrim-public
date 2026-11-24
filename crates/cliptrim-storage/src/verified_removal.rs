//! 元動画削除の手前で、保存済み receipt を保存領域から読み直して渡す
//! （C# `VerifiedSourceRemovalService` の移植。technical-spec §9・learning-plan §2 A3）。
//!
//! UI が組み立てた receipt は受け取らない（検証を省略した削除経路を作らない）。
//! 読み直した receipt の件数と強検証レベルを確認し、1 件でも欠ける・強検証でない
//! ものがあれば削除しない（fail-closed。不変条件 I4）。
//!
//! 削除の条件（すべて満たさなければ拒否）:
//! - 強検証の成功（receipt が Strong で verified）
//! - レシート照合（保存領域から読み直した receipt が plan と一致）
//! - 元の実体キー一致（内側 `SourceRemovalService` が直前に再照合）
//! - 利用者の確認を引数で受け取る（ui-spec v4 §12 の指摘）
//! - 枠の外の見逃し候補がすべて「不要」済み（attention-dismissed）

use std::sync::Arc;

use cliptrim_core::SourceRemovalResult;

use crate::domain::{ExportPlan, ExportRunResult, VerificationLevel};
use crate::receipts::OutputReceiptStore;
use crate::removal::SourceRemovalService;

/// 元動画削除の上位ゲート。receipt の正本は保存領域。
pub struct VerifiedSourceRemovalService {
    inner: SourceRemovalService,
    receipts: Arc<OutputReceiptStore>,
}

fn fail(error_code: &str, message: impl Into<String>) -> SourceRemovalResult {
    SourceRemovalResult {
        removed: false,
        freed_bytes: 0,
        error_code: Some(error_code.to_string()),
        error_message: Some(message.into()),
    }
}

impl VerifiedSourceRemovalService {
    pub fn new(inner: SourceRemovalService, receipts: Arc<OutputReceiptStore>) -> Self {
        Self { inner, receipts }
    }

    /// 元動画を削除する。どれか 1 つの条件でも欠ければ拒否（fail-closed）。
    ///
    /// * `user_confirmed` — 利用者が削除を確認したか（ui-spec v4 §12）。
    ///   確認ダイアログの結果を Backend が受け取って渡す。
    /// * `attention_candidates_dismissed` — 枠の外の見逃し候補がすべて
    ///   「不要」済みか。未処理が残っているなら削除しない。
    /// * `release_source_lease` — 編集中の元動画の読み取り保持を閉じる処理
    ///   （保持したままだと自プロセスの削除も共有違反で失敗する。
    ///   technical-spec §9「削除段階は自分の handle を閉じて取得し直す」）。
    pub fn remove_source(
        &self,
        plan: &ExportPlan,
        result: &ExportRunResult,
        user_confirmed: bool,
        attention_candidates_dismissed: bool,
        release_source_lease: Option<&dyn Fn()>,
    ) -> SourceRemovalResult {
        // 利用者の確認は必須。確認経路を通っていない呼び出しは一切削除しない。
        if !user_confirmed {
            return fail(
                "not-confirmed",
                "利用者の確認がないため元動画を削除できません。",
            );
        }

        // 枠の外の見逃し候補が未処理のままでは削除しない。
        if !attention_candidates_dismissed {
            return fail(
                "attention-pending",
                "枠の外の見逃し候補が未処理のため元動画を削除できません。",
            );
        }

        // receipt の正本は保存領域。UI から渡された値は一切使わない。
        let wanted: std::collections::HashSet<_> =
            plan.clips.iter().map(|clip| clip.range_id).collect();
        let stored: Vec<_> = self
            .receipts
            .load_all()
            .into_iter()
            .filter(|receipt| receipt.plan_id == plan.plan_id && wanted.contains(&receipt.range_id))
            .collect();

        if stored.len() != plan.clips.len() {
            return fail(
                "receipt-missing",
                "保存記録を確認できないため元動画を削除できません。",
            );
        }

        let not_strong = stored
            .iter()
            .filter(|receipt| {
                !receipt.verified || receipt.verified_level != VerificationLevel::Strong
            })
            .count();
        if not_strong > 0 {
            return fail(
                "not-strong-verified",
                "強検証が完了していないため元動画を削除できません。",
            );
        }

        // 削除の直前に元動画の読み取り保持を閉じる。
        if let Some(release) = release_source_lease {
            release();
        }

        self.inner.remove_source(plan, result, &stored)
    }
}
