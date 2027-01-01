//! 実行ID付きの強検証（C# `StrongVerificationService.cs` の移植）。
//! 再実行時は前の処理を中止し、遅い通知を採用しない。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use uuid::Uuid;

use cliptrim_core::VerificationLevel;
use cliptrim_core::export_plan::ExportPlan;
use cliptrim_core::progress::{ExportRunResult, StrongVerificationState};

use crate::cancel::CancelToken;
use crate::export::contracts::error_codes;
use crate::export::verifier::OutputVerifier;

/// 実行ID付きの強検証。状態の変化は `on_state_changed` で通知する
/// （C# の `StateChanged` イベント相当）。
pub struct StrongVerificationService {
    verifier: Arc<OutputVerifier>,
    state: Mutex<ServiceState>,
    /// 同時に走る強検証は 1 つ。前回の中止処理と新しい復号が
    /// 同じ verifier を同時に使わない。
    gate: std::sync::Mutex<()>,
}

#[derive(Default)]
struct ServiceState {
    state: StrongVerificationState,
    /// 現在の実行の中止フラグ。新しい実行が始まると前の実行はこれを立てられる。
    active_cancel: Option<Arc<CancelToken>>,
    active_run_id: Uuid,
    on_state_changed: Option<Arc<dyn Fn(StrongVerificationState) + Send + Sync>>,
}

impl StrongVerificationService {
    pub fn new(verifier: Arc<OutputVerifier>) -> Self {
        Self {
            verifier,
            state: Mutex::new(ServiceState::default()),
            gate: Mutex::new(()),
        }
    }

    /// 状態変化の通知先（C# の `StateChanged` イベント）。再設定は差し替え。
    pub fn set_on_state_changed(
        &self,
        listener: Option<Arc<dyn Fn(StrongVerificationState) + Send + Sync>>,
    ) {
        self.state.lock().unwrap().on_state_changed = listener;
    }

    pub fn current_state(&self) -> StrongVerificationState {
        self.state.lock().unwrap().state.clone()
    }

    /// 実行中の強検証を中止する（ごみ箱移動・再保存などで元動画ハンドルを解放したいとき）。
    pub fn cancel(&self) {
        let active = self.state.lock().unwrap().active_cancel.clone();
        if let Some(cancel) = active {
            cancel.cancel();
        }
    }

    /// 強検証を開始する。前の実行が残っていれば中止し、現在の状態を返す。
    /// 検証は呼び出し側が渡した `spawn` で走らせる（UI スレッドを止めない）。
    pub fn start(
        self: &Arc<Self>,
        result: &ExportRunResult,
        plan: &ExportPlan,
        spawn: impl FnOnce(Box<dyn FnOnce() + Send>) + Send,
        verification_run_id: Option<Uuid>,
    ) -> StrongVerificationState {
        assert_eq!(
            result.plan_id, plan.plan_id,
            "保存結果と保存計画が一致しません。"
        );

        let run_id = verification_run_id.unwrap_or_else(Uuid::new_v4);
        let cancel = Arc::new(CancelToken::new());
        let previous = {
            let mut state = self.state.lock().unwrap();
            let previous = state.active_cancel.replace(cancel.clone());
            state.active_run_id = run_id;
            previous
        };
        if let Some(previous) = previous {
            previous.cancel();
        }
        self.set_state(
            StrongVerificationState {
                running: true,
                ready: false,
                fraction: Some(0.0),
                message: Some("強検証を開始しました".to_string()),
                ..Default::default()
            },
            &plan.plan_id,
            run_id,
        );

        let service = Arc::clone(self);
        let result = result.clone();
        let plan = plan.clone();
        spawn(Box::new(move || {
            service.run(&result, &plan, run_id, &cancel)
        }));
        self.current_state()
    }

    fn run(
        &self,
        result: &ExportRunResult,
        plan: &ExportPlan,
        run_id: Uuid,
        cancel: &Arc<CancelToken>,
    ) {
        let _entered = self.gate.lock();
        let _entered = match _entered {
            Ok(guard) => guard,
            Err(_) => return,
        };
        if cancel.is_cancelled() {
            self.set_state(
                StrongVerificationState {
                    running: false,
                    ready: false,
                    fraction: None,
                    message: Some("強検証を中止しました".to_string()),
                    ..Default::default()
                },
                &plan.plan_id,
                run_id,
            );
            self.clear_active(run_id);
            return;
        }

        let clips_by_id: HashMap<Uuid, &cliptrim_core::export_plan::ExportClip> =
            plan.clips.iter().map(|c| (c.range_id, c)).collect();
        let targets: Vec<_> = result.clips.iter().filter(|c| c.succeeded).collect();
        let mut verified = Vec::with_capacity(targets.len());

        let verification = self.verifier.for_plan(plan);
        for target in &targets {
            if cancel.is_cancelled() {
                break;
            }
            let Some(plan_clip) = clips_by_id.get(&target.range_id) else {
                self.set_state(
                    StrongVerificationState {
                        running: false,
                        ready: false,
                        fraction: None,
                        message: Some(
                            "強検証に失敗しました: 保存計画に範囲がありません。".to_string(),
                        ),
                        verified_clips: Some(verified.clone()),
                        ..Default::default()
                    },
                    &plan.plan_id,
                    run_id,
                );
                self.clear_active(run_id);
                return;
            };
            let clip = target.effective_clip.as_ref().unwrap_or(plan_clip);
            match verification.verify(clip, &target.output_path, VerificationLevel::Strong, cancel)
            {
                Ok(report) => {
                    let mut item = (*target).clone();
                    item.succeeded = report.passed;
                    item.verification = Some(report.clone());
                    item.error_code = if report.passed {
                        None
                    } else {
                        Some(error_codes::VERIFICATION_FAILED.to_string())
                    };
                    item.error_message = if report.passed {
                        None
                    } else {
                        Some(report.summary())
                    };
                    verified.push(item);
                }
                Err(error) if error.is_cancelled() => {
                    break;
                }
                Err(error) => {
                    let mut item = (*target).clone();
                    item.succeeded = false;
                    item.error_code = Some(error_codes::VERIFICATION_FAILED.to_string());
                    item.error_message = Some(error.to_string());
                    verified.push(item);
                }
            }
            self.set_state(
                StrongVerificationState {
                    running: true,
                    ready: false,
                    fraction: Some(verified.len() as f64 / targets.len() as f64),
                    message: Some(format!("強検証 {}/{}", verified.len(), targets.len())),
                    verified_clips: Some(verified.clone()),
                    ..Default::default()
                },
                &plan.plan_id,
                run_id,
            );
        }

        if cancel.is_cancelled() {
            self.set_state(
                StrongVerificationState {
                    running: false,
                    ready: false,
                    fraction: None,
                    message: Some("強検証を中止しました".to_string()),
                    ..Default::default()
                },
                &plan.plan_id,
                run_id,
            );
        } else {
            let mut distinct: Vec<Uuid> = verified.iter().map(|c| c.range_id).collect();
            distinct.sort();
            distinct.dedup();
            let ready = result.all_succeeded()
                && !plan.clips.is_empty()
                && verified.len() == plan.clips.len()
                && distinct.len() == plan.clips.len()
                && verified.iter().all(|c| c.succeeded);
            self.set_state(
                StrongVerificationState {
                    running: false,
                    ready,
                    fraction: Some(1.0),
                    message: Some(
                        if ready {
                            "強検証が完了しました"
                        } else {
                            "強検証に失敗した出力があります"
                        }
                        .to_string(),
                    ),
                    verified_clips: Some(verified),
                    ..Default::default()
                },
                &plan.plan_id,
                run_id,
            );
        }
        self.clear_active(run_id);
    }

    fn set_state(&self, mut state: StrongVerificationState, plan_id: &str, run_id: Uuid) {
        state.plan_id = Some(plan_id.to_string());
        state.verification_run_id = run_id;
        let listener = {
            let mut guard = self.state.lock().unwrap();
            if guard.active_run_id != run_id {
                return;
            }
            guard.state = state.clone();
            guard.on_state_changed.clone()
        };
        if let Some(listener) = listener {
            (listener)(state);
        }
    }

    fn clear_active(&self, run_id: Uuid) {
        let mut guard = self.state.lock().unwrap();
        if guard.active_run_id == run_id {
            guard.active_cancel = None;
        }
    }
}
