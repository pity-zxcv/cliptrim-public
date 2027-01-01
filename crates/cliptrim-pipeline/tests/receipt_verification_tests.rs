//! 強検証の結果を receipt に反映するサービスの試験
//!（C# `ReceiptVerificationServiceTests` の移植）。
//!
//! C# 版の `EmitAndWaitAsync` は非同期通知を待っていたが、Rust 版のサービスは
//! `emit` 内で同期処理（記録→通知）まで済むため、`emit` の直後に
//! `current_state()` を読むだけで同じ効果になる。
//! C# の `[Theory]` は引数ごとに 1 テストへ展開して移植した。

mod common;

use std::path::Path;
use std::sync::{Arc, Mutex};

use uuid::Uuid;

use cliptrim_core::export_plan::ExportPlan;
use cliptrim_core::progress::StrongVerificationState;
use cliptrim_core::{SourceIdentity, TimeBase, Timestamp};
use cliptrim_pipeline::{ReceiptVerificationService, StrongVerificationDriver};
use cliptrim_storage::domain;

use common::*;

#[test]
fn previous_run_completion_does_not_promote_current_receipt_different_plan() {
    previous_run_completion_does_not_promote_current_receipt(false);
}

#[test]
fn previous_run_completion_does_not_promote_current_receipt_same_plan() {
    previous_run_completion_does_not_promote_current_receipt(true);
}

fn previous_run_completion_does_not_promote_current_receipt(same_plan: bool) {
    let workspace = TestWorkspace::new();
    let store = receipts(&workspace);
    let inner = Arc::new(ControlledVerification::new());
    let service = ReceiptVerificationService::new(inner.clone(), store.clone());
    let first = create_plan(&workspace, "first");
    let mut second = first.clone();
    if !same_plan {
        second.plan_id = "second".to_string();
        second.edit_revision = 2;
    }
    let old_run = Uuid::new_v4();
    let new_run = Uuid::new_v4();
    store.save(&receipt(&second)).unwrap();
    let (observed, listener) = observed();
    service.set_on_state_changed(Some(listener));

    service.start(&result_for(&first), &first, Some(old_run));
    service.start(&result_for(&second), &second, Some(new_run));
    inner.emit(complete(&first, old_run));

    // 正しい新実行の通知を barrier として待ち、古い通知の処理後に確認する。
    emit_and_wait(
        &service,
        &inner,
        StrongVerificationState {
            running: true,
            ready: false,
            fraction: Some(0.5),
            message: Some("new progress".to_string()),
            plan_id: Some(second.plan_id.clone()),
            verification_run_id: new_run,
            ..Default::default()
        },
    );
    assert!(!service.current_state().ready);
    assert_eq!(new_run, service.current_state().verification_run_id);
    assert_eq!(
        domain::VerificationLevel::Standard,
        store
            .try_load(&second.plan_id, second.clips[0].range_id)
            .unwrap()
            .verified_level
    );
    assert!(!observed.lock().unwrap().iter().any(|state| state.ready));

    let ready = emit_and_wait(&service, &inner, complete(&second, new_run));
    assert!(ready.ready);
    assert_eq!(
        domain::VerificationLevel::Strong,
        store
            .try_load(&second.plan_id, second.clips[0].range_id)
            .unwrap()
            .verified_level
    );
}

#[test]
fn wrong_plan_with_current_run_id_is_ignored() {
    let workspace = TestWorkspace::new();
    let store = receipts(&workspace);
    let inner = Arc::new(ControlledVerification::new());
    let service = ReceiptVerificationService::new(inner.clone(), store.clone());
    let plan = create_plan(&workspace, "current");
    let id = Uuid::new_v4();
    store.save(&receipt(&plan)).unwrap();
    service.start(&result_for(&plan), &plan, Some(id));
    let mut other = plan.clone();
    other.plan_id = "other".to_string();
    inner.emit(complete(&other, id));
    emit_and_wait(
        &service,
        &inner,
        StrongVerificationState {
            running: true,
            ready: false,
            fraction: Some(0.5),
            message: Some("barrier".to_string()),
            plan_id: Some(plan.plan_id.clone()),
            verification_run_id: id,
            ..Default::default()
        },
    );
    assert!(!service.current_state().ready);
    assert_eq!(
        domain::VerificationLevel::Standard,
        store
            .try_load(&plan.plan_id, plan.clips[0].range_id)
            .unwrap()
            .verified_level
    );
}

#[test]
fn ready_is_published_only_after_receipt_is_persisted() {
    let workspace = TestWorkspace::new();
    let store = receipts(&workspace);
    let inner = Arc::new(ControlledVerification::new());
    let service = ReceiptVerificationService::new(inner.clone(), store.clone());
    let plan = create_plan(&workspace, "current");
    let id = Uuid::new_v4();
    store.save(&receipt(&plan)).unwrap();
    let persisted_at_ready = Arc::new(Mutex::new(false));
    {
        let store = store.clone();
        let plan = plan.clone();
        let persisted_at_ready = persisted_at_ready.clone();
        service.set_on_state_changed(Some(Arc::new(move |state: StrongVerificationState| {
            if state.ready {
                *persisted_at_ready.lock().unwrap() = store
                    .try_load(&plan.plan_id, plan.clips[0].range_id)
                    .is_some_and(|receipt| {
                        receipt.verified
                            && receipt.verified_level == domain::VerificationLevel::Strong
                    });
            }
        })));
    }
    service.start(&result_for(&plan), &plan, Some(id));
    assert!(emit_and_wait(&service, &inner, complete(&plan, id)).ready);
    assert!(*persisted_at_ready.lock().unwrap());
}

#[test]
fn receipt_rewritten_while_verifying_is_not_promoted() {
    let workspace = TestWorkspace::new();
    let store = receipts(&workspace);
    let inner = Arc::new(ControlledVerification::new());
    let service = ReceiptVerificationService::new(inner.clone(), store.clone());
    let plan = create_plan(&workspace, "current");
    let id = Uuid::new_v4();
    let original = receipt(&plan);
    store.save(&original).unwrap();
    service.start(&result_for(&plan), &plan, Some(id));

    // 強検証の開始後に、同じ計画・範囲・出力名で別の出力が保存された状況。
    let mut replaced = original.clone();
    replaced.file_id = "new-output".to_string();
    replaced.sha256 = "c".repeat(64);
    store.save(&replaced).unwrap();

    let state = emit_and_wait(&service, &inner, complete(&plan, id));
    assert!(!state.ready);
    assert!(!state.running);
    let loaded = store
        .try_load(&plan.plan_id, plan.clips[0].range_id)
        .unwrap();
    assert_eq!(domain::VerificationLevel::Standard, loaded.verified_level);
    assert_eq!("new-output", loaded.file_id);
    assert_eq!("c".repeat(64), loaded.sha256);
}

#[test]
fn missing_receipt_leaves_deletion_disabled() {
    let workspace = TestWorkspace::new();
    let inner = Arc::new(ControlledVerification::new());
    let service = ReceiptVerificationService::new(inner.clone(), receipts(&workspace));
    let plan = create_plan(&workspace, "current");
    let id = Uuid::new_v4();
    service.start(&result_for(&plan), &plan, Some(id));
    let state = emit_and_wait(&service, &inner, complete(&plan, id));
    assert!(!state.ready);
    assert!(!state.running);
}

#[test]
fn receipt_write_failure_never_publishes_ready() {
    let workspace = TestWorkspace::new();
    let store = receipts(&workspace);
    let inner = Arc::new(ControlledVerification::new());
    let service = ReceiptVerificationService::new(inner.clone(), store.clone());
    let plan = create_plan(&workspace, "current");
    let id = Uuid::new_v4();
    store.save(&receipt(&plan)).unwrap();
    service.start(&result_for(&plan), &plan, Some(id));
    let receipt_path = std::fs::read_dir(workspace.paths.receipts_directory())
        .unwrap()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .find(|path| path.extension().and_then(|e| e.to_str()) == Some("json"))
        .expect("receipt の JSON がありません");
    use std::os::windows::fs::OpenOptionsExt;
    let read_lock = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0x00000001) // FILE_SHARE_READ
        .open(&receipt_path)
        .unwrap();
    let state = emit_and_wait(&service, &inner, complete(&plan, id));
    assert!(!state.ready);
    assert!(!state.running);
    assert_eq!(
        domain::VerificationLevel::Standard,
        store
            .try_load(&plan.plan_id, plan.clips[0].range_id)
            .unwrap()
            .verified_level
    );
    drop(read_lock);
}

#[test]
fn mismatched_receipt_is_not_promoted_wrong_revision() {
    mismatched_receipt_is_not_promoted(true);
}

#[test]
fn mismatched_receipt_is_not_promoted_wrong_output_path() {
    mismatched_receipt_is_not_promoted(false);
}

fn mismatched_receipt_is_not_promoted(wrong_revision: bool) {
    let workspace = TestWorkspace::new();
    let store = receipts(&workspace);
    let inner = Arc::new(ControlledVerification::new());
    let service = ReceiptVerificationService::new(inner.clone(), store.clone());
    let plan = create_plan(&workspace, "current");
    let id = Uuid::new_v4();
    let mut stored = receipt(&plan);
    if wrong_revision {
        stored.edit_revision = 99;
    } else {
        stored.output_path = Path::new(&workspace.output_directory)
            .join("other.mp4")
            .to_string_lossy()
            .into_owned();
    }
    store.save(&stored).unwrap();
    service.start(&result_for(&plan), &plan, Some(id));
    assert!(!emit_and_wait(&service, &inner, complete(&plan, id)).ready);
    assert_eq!(
        domain::VerificationLevel::Standard,
        store
            .try_load(&plan.plan_id, plan.clips[0].range_id)
            .unwrap()
            .verified_level
    );
}

#[test]
fn fingerprint_added_by_exporter_is_preserved_for_ui_plan_without_fingerprint() {
    let workspace = TestWorkspace::new();
    let store = receipts(&workspace);
    let inner = Arc::new(ControlledVerification::new());
    let service = ReceiptVerificationService::new(inner.clone(), store.clone());
    let original = create_plan(&workspace, "current");
    let mut ui_plan = original.clone();
    ui_plan.source.sha256 = String::new();
    store.save(&receipt(&original)).unwrap();
    let id = Uuid::new_v4();
    service.start(&result_for(&ui_plan), &ui_plan, Some(id));
    assert!(emit_and_wait(&service, &inner, complete(&ui_plan, id)).ready);
    assert_eq!(
        original.source.sha256,
        store
            .try_load(&ui_plan.plan_id, ui_plan.clips[0].range_id)
            .unwrap()
            .source_sha256
    );
}

// ---------- C# の CreatePlan / Result / Receipt / Complete / EmitAndWaitAsync ----------

fn create_plan(workspace: &TestWorkspace, id: &str) -> ExportPlan {
    let mut clip = synthetic_clip("clip.mp4");
    clip.display_name = "clip".to_string();
    ExportPlan {
        plan_id: id.to_string(),
        source: SourceIdentity::new(
            workspace
                .root
                .join("source.mp4")
                .to_string_lossy()
                .into_owned(),
            "volume",
            "source",
            3,
            Timestamp::now(),
            Timestamp::now(),
            "a".repeat(64),
        ),
        index_version: 1,
        edit_revision: 1,
        movie_time_base: TimeBase::new_unchecked(1, 240),
        output_directory: workspace.output_directory.clone(),
        clips: vec![clip],
        created_at: Timestamp::now(),
    }
}

/// `Result(plan)`（C#）。クリップの output_path は 出力先 + ファイル名。
fn result_for(plan: &ExportPlan) -> cliptrim_core::progress::ExportRunResult {
    let mut run = result(plan);
    for (index, clip) in plan.clips.iter().enumerate() {
        run.clips[index].output_path = Path::new(&plan.output_directory)
            .join(&clip.output_file_name)
            .to_string_lossy()
            .into_owned();
    }
    run
}

fn receipt(plan: &ExportPlan) -> domain::OutputReceipt {
    domain::OutputReceipt {
        range_id: plan.clips[0].range_id,
        output_path: Path::new(&plan.output_directory)
            .join(&plan.clips[0].output_file_name)
            .to_string_lossy()
            .into_owned(),
        volume_serial: "volume".to_string(),
        file_id: "output".to_string(),
        sha256: "b".repeat(64),
        size: 2,
        plan_id: plan.plan_id.clone(),
        edit_revision: plan.edit_revision,
        committed_at: cliptrim_storage::dotnet_time::DateTimeOffset::utc_now(),
        verified_level: domain::VerificationLevel::Standard,
        verified: true,
        source_sha256: plan.source.sha256.clone(),
    }
}

fn complete(plan: &ExportPlan, id: Uuid) -> StrongVerificationState {
    StrongVerificationState {
        running: false,
        ready: true,
        fraction: Some(1.0),
        message: Some("complete".to_string()),
        verified_clips: Some(result_for(plan).clips),
        plan_id: Some(plan.plan_id.clone()),
        verification_run_id: id,
    }
}

/// `EmitAndWaitAsync`（C#）。同期実装なので emit の後に current_state を読む。
/// emit した状態が処理されて publish された最終状態（または無視されて直前の状態）を返す。
fn emit_and_wait(
    service: &Arc<ReceiptVerificationService>,
    inner: &Arc<ControlledVerification>,
    state: StrongVerificationState,
) -> StrongVerificationState {
    let wanted_run_id = state.verification_run_id;
    let expected_ready = state.ready;
    inner.emit(state);
    let current = service.current_state();
    assert_eq!(wanted_run_id, current.verification_run_id);
    // 発行を待つべき状態（ready）の場合、!running で確定していること。
    if expected_ready {
        assert!(!current.running);
    }
    current
}

/// 制御できる内側の強検証サービス（C# `ControlledVerification`）。
/// `start` は何もせず、`emit` で任意の状態を差し込む。
struct ControlledVerification {
    current: Mutex<StrongVerificationState>,
    listener: Mutex<Option<common::StateListener>>,
}

impl ControlledVerification {
    fn new() -> Self {
        Self {
            current: Mutex::new(StrongVerificationState::default()),
            listener: Mutex::new(None),
        }
    }

    fn emit(&self, state: StrongVerificationState) {
        *self.current.lock().unwrap() = state.clone();
        let listener = self.listener.lock().unwrap().clone();
        if let Some(listener) = listener {
            listener(state);
        }
    }
}

impl StrongVerificationDriver for ControlledVerification {
    fn current_state(&self) -> StrongVerificationState {
        self.current.lock().unwrap().clone()
    }

    fn set_on_state_changed(
        &self,
        listener: Option<Arc<dyn Fn(StrongVerificationState) + Send + Sync>>,
    ) {
        *self.listener.lock().unwrap() = listener;
    }

    fn start(
        &self,
        _result: &cliptrim_core::progress::ExportRunResult,
        _plan: &ExportPlan,
        _verification_run_id: Uuid,
    ) -> StrongVerificationState {
        self.current_state()
    }
}
