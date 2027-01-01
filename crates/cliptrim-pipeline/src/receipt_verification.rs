//! 強検証の結果を receipt に反映してから削除可否を通知する
//!（C# `ClipTrim.Desktop.Services.ReceiptVerificationService` の移植）。
//!
//! 実行元の保存計画と強検証IDを照合し、receipt の永続化が終わってから
//! `ready` を通知する。記録に失敗したときは削除可能な状態を通知しない
//!（fail-closed。不変条件 I1/I4）。

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, Weak};

use uuid::Uuid;

use cliptrim_core::export_plan::ExportPlan;
use cliptrim_core::progress::{ExportRunResult, StrongVerificationState};
use cliptrim_core::{VerificationLevel, progress::ExportClipResult};
use cliptrim_media::export::strong_verification::StrongVerificationService;
use cliptrim_storage::domain;
use cliptrim_storage::receipts::OutputReceiptStore;

/// 強検証を走らせる内側の実行体（C# `ISourceDeletionService` 相当）。
/// 実体は `StrongVerificationService`、試験では制御できる実装を差す。
pub trait StrongVerificationDriver: Send + Sync {
    fn current_state(&self) -> StrongVerificationState;
    fn set_on_state_changed(
        &self,
        listener: Option<Arc<dyn Fn(StrongVerificationState) + Send + Sync>>,
    );
    fn start(
        &self,
        result: &ExportRunResult,
        plan: &ExportPlan,
        verification_run_id: Uuid,
    ) -> StrongVerificationState;
}

/// 検証スレッドの起動方法。既定は `std::thread::spawn`。
type SpawnFn = Arc<dyn Fn(Box<dyn FnOnce() + Send>) + Send + Sync>;

/// `StrongVerificationService` を `StrongVerificationDriver` に合わせる。
/// 検証スレッドの起動方法（`spawn`）は既定で `std::thread::spawn`。
pub struct SpawnStrongVerification {
    inner: Arc<StrongVerificationService>,
    spawn: SpawnFn,
}

impl SpawnStrongVerification {
    pub fn new(inner: Arc<StrongVerificationService>) -> Self {
        Self::with_spawn(inner, |work| {
            std::thread::spawn(work);
        })
    }

    pub fn with_spawn(
        inner: Arc<StrongVerificationService>,
        spawn: impl Fn(Box<dyn FnOnce() + Send>) + Send + Sync + 'static,
    ) -> Self {
        Self {
            inner,
            spawn: Arc::new(spawn),
        }
    }
}

impl StrongVerificationDriver for SpawnStrongVerification {
    fn current_state(&self) -> StrongVerificationState {
        self.inner.current_state()
    }

    fn set_on_state_changed(
        &self,
        listener: Option<Arc<dyn Fn(StrongVerificationState) + Send + Sync>>,
    ) {
        self.inner.set_on_state_changed(listener);
    }

    fn start(
        &self,
        result: &ExportRunResult,
        plan: &ExportPlan,
        verification_run_id: Uuid,
    ) -> StrongVerificationState {
        let spawn = self.spawn.clone();
        StrongVerificationService::start(
            &self.inner,
            result,
            plan,
            move |work| spawn(work),
            Some(verification_run_id),
        )
    }
}

/// 開始時に固定する文脈。計画・保存結果・実行ID。これ以外の実行からの
/// 通知は受け付けない（C# `VerificationContext`）。
struct VerificationContext {
    plan: ExportPlan,
    result: ExportRunResult,
    run_id: Uuid,
    /// 開始時点の receipt の写し。書ける直前に同じロック内で照合する。
    receipt_snapshots: HashMap<Uuid, Option<domain::OutputReceipt>>,
}

struct Shared {
    context: Option<Arc<VerificationContext>>,
    state: StrongVerificationState,
    on_state_changed: Option<Arc<dyn Fn(StrongVerificationState) + Send + Sync>>,
}

/// 実行元の保存計画と強検証IDを照合し、receipt の永続化が終わってから
/// 削除可能と通知する。
pub struct ReceiptVerificationService {
    inner: Arc<dyn StrongVerificationDriver>,
    receipts: Arc<OutputReceiptStore>,
    /// 新しい実行の開始と receipt 更新を直列化する
    /// （C# `_transitionGate`。古い実行が同じ記録を後から更新しない）。
    transition_gate: Mutex<()>,
    shared: Mutex<Shared>,
}

impl ReceiptVerificationService {
    /// 内側の強検証サービスと receipt 保存領域を接続する。
    /// `inner` の状態通知はこのサービスが占有する（`set_on_state_changed` で登録）。
    pub fn new(
        inner: Arc<dyn StrongVerificationDriver>,
        receipts: Arc<OutputReceiptStore>,
    ) -> Arc<Self> {
        let service = Arc::new(Self {
            inner: inner.clone(),
            receipts,
            transition_gate: Mutex::new(()),
            shared: Mutex::new(Shared {
                context: None,
                state: StrongVerificationState::default(),
                on_state_changed: None,
            }),
        });
        let weak: Weak<Self> = Arc::downgrade(&service);
        inner.set_on_state_changed(Some(Arc::new(move |state| {
            if let Some(service) = weak.upgrade() {
                service.handle_state(state);
            }
        })));
        service
    }

    pub fn current_state(&self) -> StrongVerificationState {
        self.shared.lock().unwrap().state.clone()
    }

    /// 状態変化の通知先（C# の `StateChanged` イベント）。再設定は差し替え。
    pub fn set_on_state_changed(
        &self,
        listener: Option<Arc<dyn Fn(StrongVerificationState) + Send + Sync>>,
    ) {
        self.shared.lock().unwrap().on_state_changed = listener;
    }

    /// 強検証を開始する（C# `StartStrongVerificationAsync`）。
    /// 計画と実行結果が一致しない呼び出しは panic（C# `ArgumentException` 相当）。
    pub fn start(
        &self,
        result: &ExportRunResult,
        plan: &ExportPlan,
        verification_run_id: Option<Uuid>,
    ) -> StrongVerificationState {
        assert_eq!(
            result.plan_id, plan.plan_id,
            "保存結果と保存計画が一致しません。"
        );
        let receipt_snapshots = plan
            .clips
            .iter()
            .map(|clip| {
                (
                    clip.range_id,
                    self.receipts.try_load(&plan.plan_id, clip.range_id),
                )
            })
            .collect();
        let context = Arc::new(VerificationContext {
            plan: plan.clone(),
            result: result.clone(),
            run_id: verification_run_id.unwrap_or_else(Uuid::new_v4),
            receipt_snapshots,
        });
        {
            let _gate = self.transition_gate.lock().unwrap();
            self.shared.lock().unwrap().context = Some(context.clone());
            self.publish(
                &context,
                StrongVerificationState {
                    running: true,
                    ready: false,
                    fraction: Some(0.0),
                    message: Some("強検証を開始しました".to_string()),
                    ..Default::default()
                },
            );
            // ゲートは内側の呼び出しの前に離す。開始直後の通知（同期）が
            // このゲートを取りに来るため、保持したままだとデッドロックになる。
            // C# はハンドラが非同期に後追いするため同じ順序になる。
        }
        let _started = self.inner.start(result, plan, context.run_id);
        self.current_state()
    }

    fn handle_state(&self, state: StrongVerificationState) {
        let _gate = self.transition_gate.lock().unwrap();
        let context = self.shared.lock().unwrap().context.clone();
        let Some(context) = context else { return };
        if state.verification_run_id != context.run_id
            || state.plan_id.as_deref() != Some(context.plan.plan_id.as_str())
        {
            return;
        }

        if !state.ready {
            self.publish(&context, state);
            return;
        }

        let mut recording = state.clone();
        recording.running = true;
        recording.ready = false;
        recording.message = Some("検証結果を記録しています".to_string());
        self.publish(&context, recording);

        if let Err(error) = self.persist_strong_receipts(&context, &state) {
            // Ready は全記録の書き込み成功後だけ公開する。失敗時に削除ボタンを有効にしない。
            eprintln!("receipt upgrade failed: {error}");
            self.publish(
                &context,
                StrongVerificationState {
                    running: false,
                    ready: false,
                    fraction: None,
                    message: Some("検証結果を記録できませんでした".to_string()),
                    ..Default::default()
                },
            );
            return;
        }
        self.publish(&context, state);
    }

    /// 強検証の成功した全クリップの receipt を Strong へ引き上げる
    ///（C# `PersistStrongReceiptsAsync`）。照合に1件でも齟齬があれば失敗。
    fn persist_strong_receipts(
        &self,
        context: &VerificationContext,
        state: &StrongVerificationState,
    ) -> Result<(), String> {
        let plan = &context.plan;
        let verified = state.verified_clips.clone().unwrap_or_default();
        let distinct: HashSet<Uuid> = verified.iter().map(|c| c.range_id).collect();
        if !context.result.all_succeeded()
            || plan.clips.is_empty()
            || verified.len() != plan.clips.len()
            || distinct.len() != verified.len()
        {
            return Err("全クリップの強検証結果が揃っていません。".to_string());
        }

        let verified_by_id: HashMap<Uuid, &ExportClipResult> =
            verified.iter().map(|c| (c.range_id, c)).collect();
        let exported_by_id: HashMap<Uuid, &ExportClipResult> = context
            .result
            .clips
            .iter()
            .map(|c| (c.range_id, c))
            .collect();
        for clip in &plan.clips {
            let (Some(checked_clip), Some(exported)) = (
                verified_by_id.get(&clip.range_id),
                exported_by_id.get(&clip.range_id),
            ) else {
                return Err("保存結果と強検証の対象が一致しません。".to_string());
            };
            let verified_ok = checked_clip
                .verification
                .as_ref()
                .is_some_and(|report| report.passed && report.level == VerificationLevel::Strong);
            if !checked_clip.succeeded
                || !verified_ok
                || !same_path(&checked_clip.output_path, &exported.output_path)
            {
                return Err("保存結果と強検証の対象が一致しません。".to_string());
            }

            let Some(Some(receipt)) = context.receipt_snapshots.get(&clip.range_id) else {
                return Err("保存記録と強検証の対象が一致しません。".to_string());
            };
            if receipt.edit_revision != plan.edit_revision
                || receipt.size != checked_clip.size
                || !same_path(&receipt.output_path, &checked_clip.output_path)
                || (plan.source.has_content_fingerprint()
                    && !receipt
                        .source_sha256
                        .eq_ignore_ascii_case(&plan.source.sha256))
            {
                return Err("保存記録と強検証の対象が一致しません。".to_string());
            }

            self.receipts
                .promote_to_strong(receipt, Some(&plan.source.canonical_path))
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// context がまだ有効なときだけ状態を記録して通知する（C# `Publish`）。
    /// 通知には計画・実行IDを context の値で上書きして付ける。
    fn publish(&self, context: &Arc<VerificationContext>, state: StrongVerificationState) {
        let mut state = state;
        state.plan_id = Some(context.plan.plan_id.clone());
        state.verification_run_id = context.run_id;
        let listener = {
            let mut shared = self.shared.lock().unwrap();
            let still_current = shared
                .context
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, context));
            if !still_current {
                return;
            }
            shared.state = state.clone();
            shared.on_state_changed.clone()
        };
        if let Some(listener) = listener {
            (listener)(state);
        }
    }
}

/// C# `SamePath`: フルパス同士を大文字小文字を無視して比較する。
fn same_path(a: &str, b: &str) -> bool {
    let full = |path: &str| {
        std::path::absolute(Path::new(path))
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| path.to_string())
    };
    full(a).eq_ignore_ascii_case(&full(b))
}
