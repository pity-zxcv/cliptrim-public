//! 元動画削除ゲートの入口（VerifiedSourceRemovalService）の試験
//!（C# `VerifiedSourceRemovalServiceTests` の移植。technical-spec §9、learning-plan §2 A3）。
//!
//! receipt は UI から渡せない（入口が receipt を引数に持たない）。
//! 削除の可否は保存領域の receipt だけを根拠に決まる、という契約を固定する。
//! 検証を弱める方向の変更（欠けた receipt での削除、強検証前の削除、
//! 記録と食い違う出力での削除）はすべて拒否されることを確認する。

mod common;

use std::path::Path;

use cliptrim_core::export_plan::ExportPlan;
use cliptrim_storage::domain;
use cliptrim_storage::receipts::OutputReceiptStore;
use cliptrim_storage::removal::SourceRemovalService;
use cliptrim_storage::verified_removal::VerifiedSourceRemovalService;

use common::*;

fn create_service(workspace: &TestWorkspace) -> VerifiedSourceRemovalService {
    VerifiedSourceRemovalService::new(SourceRemovalService::new(), receipts(workspace))
}

/// 保存領域に receipt が 1 件も無ければ削除しない（fail-closed）。
#[test]
fn missing_receipt_refuses_removal_and_keeps_source() {
    let workspace = TestWorkspace::new();
    let plan = create_plan(&workspace, "missing");
    let run = cliptrim_pipeline::to_domain_run(&result(&plan));
    let service = create_service(&workspace);
    write_source(&plan);

    let result = service.remove_source(
        &cliptrim_pipeline::to_domain_plan(&plan),
        &run,
        true,
        true,
        None,
    );

    assert!(!result.removed);
    assert_eq!(Some("receipt-missing"), result.error_code.as_deref());
    assert_eq!(0, result.freed_bytes);
    assert!(
        Path::new(&plan.source.canonical_path).is_file(),
        "元動画が消えています"
    );
}

/// 保存計画に 2 件あるのに receipt が 1 件しか無ければ削除しない。
/// 「揃っている分だけ消す」方向へ緩めないことの確認。
#[test]
fn partial_receipts_refuse_removal() {
    let workspace = TestWorkspace::new();
    let plan = create_two_clip_plan(&workspace, "partial");
    let service = create_service(&workspace);
    let store = OutputReceiptStore::new(workspace.paths.clone()).unwrap();
    write_source(&plan);
    store
        .save_with_source(
            &dummy_receipt(
                &plan,
                &plan.clips[0],
                domain::VerificationLevel::Strong,
                true,
            ),
            Some(&plan.source.canonical_path),
        )
        .unwrap();

    let result = service.remove_source(
        &cliptrim_pipeline::to_domain_plan(&plan),
        &cliptrim_pipeline::to_domain_run(&result(&plan)),
        true,
        true,
        None,
    );

    assert!(!result.removed);
    assert_eq!(Some("receipt-missing"), result.error_code.as_deref());
    assert!(Path::new(&plan.source.canonical_path).is_file());
}

/// 保存領域の receipt が Standard のままなら削除しない（強検証が済むまで待つ）。
#[test]
fn standard_receipt_refuses_removal_until_strong_verification() {
    let workspace = TestWorkspace::new();
    let plan = create_plan(&workspace, "standard");
    let store = OutputReceiptStore::new(workspace.paths.clone()).unwrap();
    write_source(&plan);
    store
        .save_with_source(
            &dummy_receipt(
                &plan,
                &plan.clips[0],
                domain::VerificationLevel::Standard,
                false,
            ),
            Some(&plan.source.canonical_path),
        )
        .unwrap();

    let result = create_service(&workspace).remove_source(
        &cliptrim_pipeline::to_domain_plan(&plan),
        &cliptrim_pipeline::to_domain_run(&result(&plan)),
        true,
        true,
        None,
    );

    assert!(!result.removed);
    assert_eq!(Some("not-strong-verified"), result.error_code.as_deref());
    assert!(Path::new(&plan.source.canonical_path).is_file());
}

/// Strong でも Verified=false（検証を通っていない記録）なら削除しない。
#[test]
fn unverified_strong_receipt_refuses_removal() {
    let workspace = TestWorkspace::new();
    let plan = create_plan(&workspace, "unverified");
    let store = OutputReceiptStore::new(workspace.paths.clone()).unwrap();
    write_source(&plan);
    store
        .save_with_source(
            &dummy_receipt(
                &plan,
                &plan.clips[0],
                domain::VerificationLevel::Strong,
                false,
            ),
            Some(&plan.source.canonical_path),
        )
        .unwrap();

    let result = create_service(&workspace).remove_source(
        &cliptrim_pipeline::to_domain_plan(&plan),
        &cliptrim_pipeline::to_domain_run(&result(&plan)),
        true,
        true,
        None,
    );

    assert!(!result.removed);
    assert_eq!(Some("not-strong-verified"), result.error_code.as_deref());
    assert!(Path::new(&plan.source.canonical_path).is_file());
}

/// 通しの合格経路: 保存領域の receipt が全件 Strong で、出力・元動画の実体と
/// 内容指紋が一致するときだけ元動画を削除する。
/// （C# 版はこの試験で「入口の型が receipt を受け取らない」ことも
/// リフレクションで確認していた。Rust では
/// `VerifiedSourceRemovalService::remove_source` のシグネチャが
/// receipt を取らないため、コンパイル時に同じ契約が保たれる。）
#[test]
fn strong_receipts_delete_source_only_after_identity_matches() {
    let workspace = TestWorkspace::new();
    let plan = create_synthetic_plan(&workspace, "success");
    let store = OutputReceiptStore::new(workspace.paths.clone()).unwrap();
    store
        .save_with_source(
            &strong_receipt(&plan, &plan.clips[0]),
            Some(&plan.source.canonical_path),
        )
        .unwrap();
    let service = create_service(&workspace);

    let result = service.remove_source(
        &cliptrim_pipeline::to_domain_plan(&plan),
        &cliptrim_pipeline::to_domain_run(&result(&plan)),
        true,
        true,
        None,
    );

    assert!(
        result.removed,
        "{}",
        result.error_message.unwrap_or_default()
    );
    assert_eq!(plan.source.size, result.freed_bytes);
    assert!(!Path::new(&plan.source.canonical_path).is_file());
    assert!(
        Path::new(&plan.clips[0].output_file_name).is_file(),
        "出力が消えています"
    );
}

#[test]
fn backup_or_unknown_schema_cannot_authorize_removal() {
    let workspace = TestWorkspace::new();
    let plan = create_synthetic_plan(&workspace, "backup");
    let store = OutputReceiptStore::new(workspace.paths.clone()).unwrap();
    let receipt = strong_receipt(&plan, &plan.clips[0]);
    store.save(&receipt).unwrap();
    let path = store.get_path(&plan.plan_id, receipt.range_id);
    let backup = path.with_file_name("backup.json");
    std::fs::copy(&path, &backup).unwrap();
    assert_eq!(store.load_all().len(), 1);
    std::fs::remove_file(&path).unwrap();
    let refused = || {
        assert!(store.load_all().is_empty());
        assert!(store.try_load(&plan.plan_id, receipt.range_id).is_none());
        let removal = create_service(&workspace).remove_source(
            &cliptrim_pipeline::to_domain_plan(&plan),
            &cliptrim_pipeline::to_domain_run(&result(&plan)),
            true,
            true,
            None,
        );
        assert_eq!(removal.error_code.as_deref(), Some("receipt-missing"));
        assert!(Path::new(&plan.source.canonical_path).is_file());
    };
    refused();
    let mut value: serde_json::Value =
        serde_json::from_slice(&std::fs::read(backup).unwrap()).unwrap();
    value["SchemaVersion"] = 999.into();
    std::fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
    refused();
}

#[test]
fn corrupt_source_fingerprint_never_bypasses_the_content_check() {
    for bad in [String::new(), "short".to_owned(), "0".repeat(64)] {
        let workspace = TestWorkspace::new();
        let plan = create_synthetic_plan(&workspace, "fingerprint");
        let mut receipt = strong_receipt(&plan, &plan.clips[0]);
        receipt.source_sha256 = bad;
        receipts(&workspace).save(&receipt).unwrap();
        let outcome = create_service(&workspace).remove_source(
            &cliptrim_pipeline::to_domain_plan(&plan),
            &cliptrim_pipeline::to_domain_run(&result(&plan)),
            true,
            true,
            None,
        );
        assert!(!outcome.removed);
        assert!(Path::new(&plan.source.canonical_path).is_file());
    }
}

#[test]
fn unrelated_or_cancelled_successful_run_cannot_authorize_deletion() {
    let workspace = TestWorkspace::new();
    let plan = create_synthetic_plan(&workspace, "unrelated");
    receipts(&workspace)
        .save(&strong_receipt(&plan, &plan.clips[0]))
        .unwrap();
    let service = create_service(&workspace);
    let run = cliptrim_pipeline::to_domain_run(&result(&plan));
    let mut wrong_plan = run.clone();
    wrong_plan.plan_id.push('x');
    let mut wrong_range = run.clone();
    wrong_range.clips[0].range_id = Default::default();
    let mut wrong_path = run.clone();
    wrong_path.clips[0].output_path.push('x');
    let mut cancelled = run;
    cancelled.cancelled = true;
    for invalid in [wrong_plan, wrong_range, wrong_path, cancelled] {
        let outcome = service.remove_source(
            &cliptrim_pipeline::to_domain_plan(&plan),
            &invalid,
            true,
            true,
            None,
        );
        assert!(!outcome.removed);
        assert!(Path::new(&plan.source.canonical_path).is_file());
    }
}

/// 記録の出力内容が実体と食い違う（保存後に改変された）なら削除しない。
/// receipt を読み直しても照合が弱まらないことの確認。
#[test]
fn tampered_output_refuses_removal() {
    let workspace = TestWorkspace::new();
    let plan = create_synthetic_plan(&workspace, "tampered");
    let store = OutputReceiptStore::new(workspace.paths.clone()).unwrap();
    store
        .save_with_source(
            &strong_receipt(&plan, &plan.clips[0]),
            Some(&plan.source.canonical_path),
        )
        .unwrap();
    let output_path = &plan.clips[0].output_file_name;
    let mut bytes = std::fs::read(output_path).unwrap();
    let middle = bytes.len() / 2;
    bytes[middle] ^= 0xFF;
    std::fs::write(output_path, bytes).unwrap();

    let result = create_service(&workspace).remove_source(
        &cliptrim_pipeline::to_domain_plan(&plan),
        &cliptrim_pipeline::to_domain_run(&result(&plan)),
        true,
        true,
        None,
    );

    assert!(!result.removed);
    assert_eq!(Some("output-changed"), result.error_code.as_deref());
    assert!(Path::new(&plan.source.canonical_path).is_file());
}

// ---------- C# の CreatePlan / CreateTwoClipPlan / WriteSourceAsync ----------

/// 元動画のダミー（実体照合の手前で止まる試験用。16 バイトを書くだけ）。
fn write_source(plan: &ExportPlan) {
    if let Some(parent) = Path::new(&plan.source.canonical_path).parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&plan.source.canonical_path, vec![0u8; 16]).unwrap();
}

/// 実体照合の手前で止まる試験用の計画（C# `CreatePlan`）。
/// 実体・指紋はダミー（"volume" / "source" / "a" * 64）。出力ファイルは作らない。
fn create_plan(workspace: &TestWorkspace, id: &str) -> ExportPlan {
    let output_path = Path::new(&workspace.output_directory)
        .join(format!("{id}_clip01.mp4"))
        .to_string_lossy()
        .into_owned();
    let clip = synthetic_clip(&output_path);
    ExportPlan {
        plan_id: id.to_string(),
        source: cliptrim_core::SourceIdentity::new(
            workspace
                .root
                .join(format!("{id}_source.mp4"))
                .to_string_lossy()
                .into_owned(),
            "volume",
            "source",
            16,
            cliptrim_core::Timestamp::now(),
            cliptrim_core::Timestamp::now(),
            "a".repeat(64),
        ),
        index_version: 1,
        edit_revision: 1,
        movie_time_base: cliptrim_core::TimeBase::new_unchecked(1, 240),
        output_directory: workspace.output_directory.clone(),
        clips: vec![clip],
        created_at: cliptrim_core::Timestamp::now(),
    }
}

/// 2 クリップの計画（C# `CreateTwoClipPlan`）。
fn create_two_clip_plan(workspace: &TestWorkspace, id: &str) -> ExportPlan {
    let mut plan = create_plan(workspace, id);
    let mut second = plan.clips[0].clone();
    second.range_id = uuid::Uuid::new_v4();
    second.output_file_name = Path::new(&workspace.output_directory)
        .join(format!("{id}_clip02.mp4"))
        .to_string_lossy()
        .into_owned();
    second.display_name = "clip02".to_string();
    second.ordinal_in_list = 2;
    plan.clips.push(second);
    plan
}
