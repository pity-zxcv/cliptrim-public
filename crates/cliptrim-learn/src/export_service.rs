//! 保存が全成功したときだけ学習記録を残すデコレーター（C# `LearningExportService`。
//! docs/auto-cut-learning-plan.md §3）。
//!
//! - **保存の成否・戻り値・例外の意味を変えない**（不変条件 I5）。内側の結果はそのまま返し、
//!   学習の失敗はログへ流すだけ。
//! - 記録には `ExportRunResult::completed_plan` を使う。取消や 1 件でも失敗した
//!   保存は「残すと決めた範囲」が確定していないため、正解ラベルにしない（計画書 §4.3）。
//! - 保存の本体（R4 の担当）はクロージャで受ける。このクレートは R4 の型に依存しない。

use std::panic::AssertUnwindSafe;
use std::sync::Arc;

use cliptrim_core::export_plan::ExportPlan;
use cliptrim_core::progress::{ExportProgress, ExportRunResult};

use crate::recorder::LearningRecorder;
use crate::shared_task::TaskFailure;

/// 保存の本体（R4 の `IExportService` 相当を繋ぐ口）。
/// `progress` は進行報告の受け口（不要なら無視する）。
pub type ExportRunner = Arc<
    dyn Fn(&ExportPlan, &dyn Fn(&ExportProgress)) -> Result<ExportRunResult, TaskFailure>
        + Send
        + Sync,
>;

/// 失敗の理由を残す先。
type LogFn = Box<dyn Fn(&str) + Send + Sync>;

/// 保存が全成功したときだけ学習記録を残すラッパー。
pub struct LearningExportService {
    inner: ExportRunner,
    recorder: Option<Arc<LearningRecorder>>,
    log: Option<LogFn>,
}

impl LearningExportService {
    /// - `inner`: 実際の保存（検証まで含む既存の経路）。
    /// - `recorder`: 学習記録。None なら記録しない（機能ごと無効）。
    pub fn new(inner: ExportRunner, recorder: Option<Arc<LearningRecorder>>) -> Self {
        Self {
            inner,
            recorder,
            log: None,
        }
    }

    /// 失敗の理由を残す先。
    pub fn set_log(&mut self, log: LogFn) {
        self.log = Some(log);
    }

    /// 保存を実行し、全成功なら学習記録を残す。内側の結果はそのまま返す。
    pub fn run(
        &self,
        plan: &ExportPlan,
        progress: &dyn Fn(&ExportProgress),
    ) -> Result<ExportRunResult, TaskFailure> {
        // 内側の例外・戻り値は一切加工しない（保存経路の意味を変えない）。
        let result = (self.inner)(plan, progress)?;

        let Some(recorder) = &self.recorder else {
            return Ok(result);
        };
        if !result.completed_plan(plan) {
            return Ok(result);
        }

        // 保存は既に成功している。ここで学習の失敗によって結果を変えてはいけない（I5）。
        let recorder = recorder.clone();
        let plan = plan.clone();
        let outcome = result.clone();
        let record_result = std::panic::catch_unwind(AssertUnwindSafe(move || {
            recorder.record_commit(&plan, &outcome);
        }));
        if let Err(payload) = record_result
            && let Some(log) = &self.log
        {
            let _ = std::panic::catch_unwind(AssertUnwindSafe(|| {
                log(&format!(
                    "learning: record commit threw: {}",
                    panic_message(&*payload)
                ));
            }));
        }

        Ok(result)
    }
}

fn panic_message(payload: &dyn std::any::Any) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "panic".to_string()
    }
}
