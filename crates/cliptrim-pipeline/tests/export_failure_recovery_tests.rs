//! 保存経路の障害回復（C# `ExportFailureRecoveryTests` の移植。
//! docs/implementation-notes §0s）。
//!
//! 容量不足・切断・強制終了を、保存トランザクションの差し込み口
//! （`ExportTransactionFactory`）と実ファイル操作で擬似的に起こす。
//! 素材は合成の一時コピーのみ。実素材は変更・削除しない。
//! 不変条件: 失敗した保存は成功扱いにしない・部分ファイルを残さない・元動画を壊さない。

mod common;

use std::io;
use std::path::Path;
use std::sync::Arc;

use uuid::Uuid;

use cliptrim_media::cancel::CancelToken;
use cliptrim_media::export::contracts::{
    CommittedOutput, ExportTransaction, ExportTransactionFactory, PersistRecord,
};
use cliptrim_media::export::strong_verification::StrongVerificationService;
use cliptrim_media::win32;
use cliptrim_pipeline::{ReceiptSinkAdapter, TransactionFactoryAdapter};
use cliptrim_storage::domain;
use cliptrim_storage::dotnet_time::DateTimeOffset;
use cliptrim_storage::journal::ExportJournalEntry;
use cliptrim_storage::removal::SourceRemovalService;
use cliptrim_storage::transaction::ExportTransactionFactory as StorageTransactionFactory;
use cliptrim_storage::verified_removal::VerifiedSourceRemovalService;

use common::*;

// ---------- 容量不足・出力先の喪失 ----------

/// 保存開始時点で出力先が使えない（切断相当）場合は io-error で、出力もジャーナルも残さない。
#[test]
fn save_blocked_output_directory_returns_io_error_without_output() {
    if common::skip_ci("ffmpeg/ffprobe") {
        return;
    }
    let workspace = TestWorkspace::new();
    let mut plan = build_plan_with_copy(&workspace);

    // ドライブ喪失相当: 出力先の位置が「ファイル」になっていて作れない。
    let blocked = workspace.root.join("blocked-out");
    std::fs::write(&blocked, "not a directory").unwrap();
    plan.output_directory = blocked.to_string_lossy().into_owned();

    let journal = journal(&workspace);
    let receipts = receipts(&workspace);
    let run = export(&plan, Some(&journal), &receipts, &CancelToken::new());

    assert!(!run.all_succeeded());
    assert!(
        run.clips
            .iter()
            .all(|clip| clip.error_code.as_deref() == Some("io-error"))
    );
    assert!(journal.load().is_empty());
    assert!(
        Path::new(&plan.source.canonical_path).is_file(),
        "元動画が消えています"
    );
}

/// 書き込みの開始（partial 作成）で容量不足が起きた場合は io-error で、残骸を残さない。
#[test]
fn save_disk_full_at_begin_returns_io_error_without_output() {
    if common::skip_ci("ffmpeg/ffprobe") {
        return;
    }
    let workspace = TestWorkspace::new();
    let plan = build_plan_with_copy(&workspace);

    let journal = journal(&workspace);
    let receipts = receipts(&workspace);
    let exporter = cliptrim_media::export::exporter::FfmpegExportService::new(
        locator(),
        Arc::new(cliptrim_media::export::verifier::OutputVerifier::new(
            cliptrim_media::tools::MediaToolLocator::create_default(),
        )),
        Arc::new(FailingBeginFactory {
            error: InjectedError::disk_full(),
        }),
        Some(Arc::new(ReceiptSinkAdapter::new(receipts.clone()))),
        None,
    );
    let run = exporter.run(&plan, None, &CancelToken::new());

    assert!(!run.all_succeeded());
    assert!(
        run.clips
            .iter()
            .all(|clip| clip.error_code.as_deref() == Some("io-error"))
    );
    assert!(no_files_with(&plan.output_directory, ".mp4"));
    assert!(no_files_containing(
        &plan.output_directory,
        "cliptrim-partial"
    ));
    assert!(journal.load().is_empty());
    assert!(receipts.load_all().is_empty());
    assert!(
        Path::new(&plan.source.canonical_path).is_file(),
        "元動画が消えています"
    );
}

/// 正式名への置き換え（rename）で容量不足・切断が起きた場合は io-error で、
/// partial・成功扱いの出力・receipt を残さない。
#[test]
fn save_disk_full_at_commit_returns_io_error_and_cleans_partial() {
    if common::skip_ci("ffmpeg/ffprobe") {
        return;
    }
    let workspace = TestWorkspace::new();
    let plan = build_plan_with_copy(&workspace);

    let journal = journal(&workspace);
    let receipts = receipts(&workspace);
    let abort_count = Arc::new(std::sync::atomic::AtomicI32::new(0));
    let persist_count = Arc::new(std::sync::atomic::AtomicI32::new(0));
    let exporter = cliptrim_media::export::exporter::FfmpegExportService::new(
        locator(),
        Arc::new(cliptrim_media::export::verifier::OutputVerifier::new(
            cliptrim_media::tools::MediaToolLocator::create_default(),
        )),
        Arc::new(
            FailingCommitFactory::new(
                Arc::new(TransactionFactoryAdapter::new(
                    StorageTransactionFactory::new(Some(journal.clone())),
                )),
                InjectedError::disk_full(),
            )
            .on_abort({
                let count = abort_count.clone();
                move || {
                    count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
            })
            .on_persist({
                let count = persist_count.clone();
                move || {
                    count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
            }),
        ),
        Some(Arc::new(ReceiptSinkAdapter::new(receipts.clone()))),
        None,
    );
    let run = exporter.run(&plan, None, &CancelToken::new());

    assert!(!run.all_succeeded());
    assert!(
        run.clips
            .iter()
            .all(|clip| clip.error_code.as_deref() == Some("io-error"))
    );
    assert_eq!(
        plan.clips.len() as i32,
        abort_count.load(std::sync::atomic::Ordering::SeqCst)
    );
    assert_eq!(0, persist_count.load(std::sync::atomic::Ordering::SeqCst));
    assert!(no_files_with(&plan.output_directory, ".mp4"));
    assert!(no_files_containing(
        &plan.output_directory,
        "cliptrim-partial"
    ));
    assert!(journal.load().is_empty());
    assert!(receipts.load_all().is_empty());
    assert!(
        Path::new(&plan.source.canonical_path).is_file(),
        "元動画が消えています"
    );
}

/// receipt 書き込みと rename の間で落ちた相当（receipt だけが残る）でも、
/// その receipt は Standard のままなので元動画の削除は拒否される。
#[test]
fn save_failure_after_receipt_write_keeps_source_undeletable() {
    if common::skip_ci("ffmpeg/ffprobe") {
        return;
    }
    let workspace = TestWorkspace::new();
    let plan = build_plan_with_copy(&workspace);
    let receipts = receipts(&workspace);

    let journal = journal(&workspace);
    let exporter = cliptrim_media::export::exporter::FfmpegExportService::new(
        locator(),
        Arc::new(cliptrim_media::export::verifier::OutputVerifier::new(
            cliptrim_media::tools::MediaToolLocator::create_default(),
        )),
        Arc::new(
            FailingCommitFactory::new(
                Arc::new(TransactionFactoryAdapter::new(
                    StorageTransactionFactory::new(Some(journal.clone())),
                )),
                InjectedError::message("ドライブとの接続が失われました"),
            )
            .persist_before_failure(),
        ),
        Some(Arc::new(ReceiptSinkAdapter::new(receipts.clone()))),
        None,
    );
    let run = exporter.run(&plan, None, &CancelToken::new());

    assert!(!run.all_succeeded());
    assert!(
        run.clips
            .iter()
            .all(|clip| clip.error_code.as_deref() == Some("io-error"))
    );

    // receipt は残る（「出力があるのに記録が無い」より先に記録する順序のため）。
    let stored = receipts.load_all();
    assert_eq!(plan.clips.len(), stored.len());
    assert!(
        stored
            .iter()
            .all(|receipt| receipt.verified_level == domain::VerificationLevel::Standard)
    );

    // 失敗した保存なので出力は無い。receipt だけ残っていても削除は拒否される（fail-closed）。
    assert!(no_files_with(&plan.output_directory, ".mp4"));
    let removal = VerifiedSourceRemovalService::new(SourceRemovalService::new(), receipts.clone());
    let result = removal.remove_source(
        &cliptrim_pipeline::to_domain_plan(&plan),
        &cliptrim_pipeline::to_domain_run(&run),
        true,
        true,
        None,
    );
    assert!(!result.removed);
    assert!(
        Path::new(&plan.source.canonical_path).is_file(),
        "元動画が消えています"
    );
}

/// 保存途中で書き込み先が掴まれて読み書きできなくなった（切断相当）場合、
/// 失敗として返り成功扱いの出力を残さない。
#[test]
fn save_write_target_becomes_unreadable_fails_without_committed_output() {
    if common::skip_ci("ffmpeg/ffprobe") {
        return;
    }
    let workspace = TestWorkspace::new();
    let plan = build_plan_with_copy(&workspace);

    let journal = journal(&workspace);
    let receipts = receipts(&workspace);
    let holder: Arc<std::sync::Mutex<Option<std::fs::File>>> =
        Arc::new(std::sync::Mutex::new(None));
    let exporter = cliptrim_media::export::exporter::FfmpegExportService::new(
        locator(),
        Arc::new(cliptrim_media::export::verifier::OutputVerifier::new(
            cliptrim_media::tools::MediaToolLocator::create_default(),
        )),
        Arc::new(
            FailingCommitFactory::new(
                Arc::new(TransactionFactoryAdapter::new(
                    StorageTransactionFactory::new(Some(journal.clone())),
                )),
                InjectedError::message("never reached"),
            )
            .after_begin({
                let holder = holder.clone();
                move |transaction: &dyn ExportTransaction| {
                    // 切断相当: partial を排他で掴み、ffmpeg が書き込めない状態にする。
                    use std::os::windows::fs::OpenOptionsExt;
                    let file = std::fs::OpenOptions::new()
                        .read(true)
                        .write(true)
                        .share_mode(0)
                        .open(transaction.partial_path())
                        .expect("partial を掴めません");
                    *holder.lock().unwrap() = Some(file);
                }
            }),
        ),
        Some(Arc::new(ReceiptSinkAdapter::new(receipts.clone()))),
        None,
    );
    let run = exporter.run(&plan, None, &CancelToken::new());

    assert!(!run.all_succeeded());
    assert!(run.clips.iter().all(|clip| !clip.succeeded));
    // 成功扱いの出力（cliptrim-partial を含まない .mp4）は残っていない。
    assert!(std::fs::read_dir(&plan.output_directory).unwrap().all(|e| {
        let name = e.unwrap().file_name().to_string_lossy().into_owned();
        name.contains("cliptrim-partial") || !name.ends_with(".mp4")
    }));
    assert!(
        Path::new(&plan.source.canonical_path).is_file(),
        "元動画が消えています"
    );
    drop(holder.lock().unwrap().take());
}

/// 入力ファイルが保存の直前に消えた（切断相当）場合は source-changed で全クリップ失敗する。
#[test]
fn save_source_disappears_before_write_fails_all_clips() {
    if common::skip_ci("ffmpeg/ffprobe") {
        return;
    }
    let workspace = TestWorkspace::new();
    let plan = build_plan_with_copy(&workspace);

    std::fs::remove_file(&plan.source.canonical_path).unwrap();

    let journal = journal(&workspace);
    let receipts = receipts(&workspace);
    let run = export(&plan, Some(&journal), &receipts, &CancelToken::new());

    assert!(!run.all_succeeded());
    assert!(
        run.clips
            .iter()
            .all(|clip| clip.error_code.as_deref() == Some("source-changed"))
    );
    assert!(no_files_with(&plan.output_directory, ".mp4"));
    assert!(no_files_containing(
        &plan.output_directory,
        "cliptrim-partial"
    ));
    assert!(journal.load().is_empty());
}

/// 入力が別ファイルに置き換わった（切断後の再接続で実体が変わった相当）場合は source-changed。
#[test]
fn save_source_replaced_before_write_fails_all_clips() {
    if common::skip_ci("ffmpeg/ffprobe") {
        return;
    }
    let workspace = TestWorkspace::new();
    let plan = build_plan_with_copy(&workspace);

    std::fs::remove_file(&plan.source.canonical_path).unwrap();
    std::fs::write(&plan.source.canonical_path, "別のファイルに置き換わった").unwrap();

    let journal = journal(&workspace);
    let receipts = receipts(&workspace);
    let run = export(&plan, Some(&journal), &receipts, &CancelToken::new());

    assert!(!run.all_succeeded());
    assert!(
        run.clips
            .iter()
            .all(|clip| clip.error_code.as_deref() == Some("source-changed"))
    );
    assert!(no_files_with(&plan.output_directory, ".mp4"));
}

// ---------- 強制終了の残骸と再起動後の回復 ----------

/// プロセスが落ちて partial とジャーナルだけが残った（強制終了相当）あと、
/// 同じ範囲の次の保存は残骸を掃除して普通に成功する。
#[test]
fn save_after_crash_with_partial_and_journal_recovers_and_succeeds() {
    if common::skip_ci("ffmpeg/ffprobe") {
        return;
    }
    let workspace = TestWorkspace::new();
    let plan = build_plan_with_copy(&workspace);
    let clip = &plan.clips[0];

    // 強制終了相当: ジャーナルに記録され、partial が残り、リースは無い（プロセスがいない）。
    let journal = journal(&workspace);
    std::fs::create_dir_all(&plan.output_directory).unwrap();
    let stem = Path::new(&clip.output_file_name)
        .file_stem()
        .unwrap()
        .to_string_lossy();
    let partial_path = Path::new(&plan.output_directory)
        .join(format!(
            ".{stem}.{}.{}.cliptrim-partial.mp4",
            clip.range_id.simple(),
            Uuid::new_v4().simple()
        ))
        .to_string_lossy()
        .into_owned();
    std::fs::write(&partial_path, [1u8, 2, 3]).unwrap();
    let identity = win32::read(&partial_path).unwrap();
    let output_full = cliptrim_media::tools::full_path(&plan.output_directory)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    journal
        .add(ExportJournalEntry {
            plan_id: plan.plan_id.clone(),
            range_id: clip.range_id.hyphenated().to_string(),
            output_directory: output_full,
            partial_path: Some(partial_path.clone()),
            desired_file_name: clip.output_file_name.clone(),
            volume_serial: identity.volume_serial,
            file_id: identity.file_id,
            size_at_begin: identity.size,
            created_at: DateTimeOffset::utc_now().to_o_string(),
        })
        .unwrap();

    // 残骸の検出（起動時の確認経路）。
    let residuals = journal.find_residual(&plan.output_directory);
    assert_eq!(1, residuals.len());

    let receipts = receipts(&workspace);
    let run = export(&plan, Some(&journal), &receipts, &CancelToken::new());

    assert!(run.all_succeeded(), "{}", failure_text(&run));
    assert!(Path::new(&run.clips[0].output_path).is_file());
    assert!(no_files_containing(
        &plan.output_directory,
        "cliptrim-partial"
    ));
    assert!(journal.load().is_empty());
    assert!(
        Path::new(&plan.source.canonical_path).is_file(),
        "元動画が消えています"
    );
}

/// receipt が残るだけのクラッシュ状態（記録→置換の間に停止）からも、削除判定は拒否側に倒れる。
#[test]
fn crash_between_receipt_and_rename_removal_stays_refused() {
    let workspace = TestWorkspace::new();
    let plan = create_synthetic_plan(&workspace, "crash");
    let receipts = receipts(&workspace);
    let clip = &plan.clips[0];

    // receipt だけが残った状態（正式名への置換は行われていない = 出力は存在しない）。
    receipts
        .save(&domain::OutputReceipt {
            range_id: clip.range_id,
            output_path: clip.output_file_name.clone(),
            volume_serial: "volume".to_string(),
            file_id: "file".to_string(),
            sha256: "b".repeat(64),
            size: 32,
            plan_id: plan.plan_id.clone(),
            edit_revision: plan.edit_revision,
            committed_at: DateTimeOffset::utc_now(),
            verified_level: domain::VerificationLevel::Standard,
            verified: true,
            source_sha256: plan.source.sha256.clone(),
        })
        .unwrap();

    let removal = VerifiedSourceRemovalService::new(SourceRemovalService::new(), receipts.clone());
    let result = removal.remove_source(
        &cliptrim_pipeline::to_domain_plan(&plan),
        &cliptrim_pipeline::to_domain_run(&result(&plan)),
        true,
        true,
        None,
    );

    assert!(!result.removed);
    assert!(
        Path::new(&plan.source.canonical_path).is_file(),
        "元動画が消えています"
    );
}

// ---------- 長い日本語パスの保存・検証 ----------

/// 全角・空白・絵文字を含む 260 文字超のパスで、計画→保存→検証→receipt が通る。
#[test]
fn save_long_japanese_path_exports_verifies_and_records_receipt() {
    if common::skip_ci("ffmpeg/ffprobe") {
        return;
    }
    let workspace = TestWorkspace::new();
    let fixture = fixture(FixtureKind::WithAudio);

    let deep = create_deep_directory(&workspace.root);
    let source_path = Path::new(&deep)
        .join("録画 ２０２６年１１月 🎬.mp4")
        .to_string_lossy()
        .into_owned();
    std::fs::copy(&fixture, &source_path).expect("素材のコピーに失敗しました");
    let output_directory = Path::new(&deep)
        .join("出力先 clips 🎞️")
        .to_string_lossy()
        .into_owned();
    assert!(
        Path::new(&output_directory)
            .join("x")
            .to_string_lossy()
            .chars()
            .count()
            > 260,
        "出力先が MAX_PATH 超えでない: {}",
        output_directory.chars().count()
    );

    let plan = build_plan(&source_path, &output_directory, &[(1.0, 4.0)]);
    let journal = journal(&workspace);
    let receipts = receipts(&workspace);
    let run = export(&plan, Some(&journal), &receipts, &CancelToken::new());

    let clip = &run.clips[0];
    assert!(
        run.all_succeeded(),
        "{}",
        clip.verification
            .as_ref()
            .map_or_else(|| failure_text(&run), failure_summary)
    );
    assert!(clip.verification.as_ref().is_some_and(|v| v.passed));
    assert!(Path::new(&clip.output_path).is_file());
    assert!(
        clip.output_path.chars().count() > 260,
        "出力が MAX_PATH 超えでない: {}",
        clip.output_path.chars().count()
    );

    let receipt = receipts.try_load(&plan.plan_id, clip.range_id);
    assert!(receipt.is_some());
    assert_eq!(clip.output_path, receipt.unwrap().output_path);
    assert!(no_files_containing(&output_directory, "cliptrim-partial"));
    assert!(Path::new(&source_path).is_file(), "元動画が消えています");
}

// ---------- 削除の安全ゲート（合成コピーのみ） ----------

/// 強検証が実際に失敗した（出力改変）あとは、receipt が Standard のままなので削除を拒否する。
#[test]
fn removal_after_failed_strong_verification_is_refused() {
    if common::skip_ci("ffmpeg/ffprobe") {
        return;
    }
    let workspace = TestWorkspace::new();
    let plan = build_plan_with_copy(&workspace);
    let journal = journal(&workspace);
    let receipts = receipts(&workspace);
    let run = export(&plan, Some(&journal), &receipts, &CancelToken::new());
    assert!(run.all_succeeded(), "{}", failure_text(&run));
    let clip = &run.clips[0];

    // 出力を 1 バイト改変してから強検証 → 不合格のまま。
    corrupt_payload(&clip.output_path, &[0.5], 1);

    let strong = Arc::new(StrongVerificationService::new(Arc::new(
        cliptrim_media::export::verifier::OutputVerifier::new(
            cliptrim_media::tools::MediaToolLocator::create_default(),
        ),
    )));
    let state = run_strong(&strong, &run, &plan);
    assert!(!state.ready, "改変済みの出力なのに強検証が合格しています");

    // receipt は Standard のまま（Strong に更新されない）。
    let receipt = receipts.try_load(&plan.plan_id, clip.range_id).unwrap();
    assert_eq!(domain::VerificationLevel::Standard, receipt.verified_level);

    let removal = VerifiedSourceRemovalService::new(SourceRemovalService::new(), receipts.clone());
    let result = removal.remove_source(
        &cliptrim_pipeline::to_domain_plan(&plan),
        &cliptrim_pipeline::to_domain_run(&run),
        true,
        true,
        None,
    );
    assert!(!result.removed);
    assert!(
        Path::new(&plan.source.canonical_path).is_file(),
        "元動画が消えています"
    );
}

/// 検証のあとで元動画が別実体に置き換わった（同名・同サイズ）なら削除しない。
#[test]
fn removal_when_source_replaced_with_different_file_refuses() {
    let workspace = TestWorkspace::new();
    let plan = create_synthetic_plan(&workspace, "replaced");
    let store = receipts(&workspace);
    let clip = &plan.clips[0];
    store
        .save_with_source(
            &strong_receipt(&plan, clip),
            Some(&plan.source.canonical_path),
        )
        .unwrap();

    // 検証後に同じパス・同じ内容へ別ファイルを置き換える（FileId が変わる）。
    std::fs::remove_file(&plan.source.canonical_path).unwrap();
    std::fs::write(
        &plan.source.canonical_path,
        vec![0x1u8; plan.source.size as usize],
    )
    .unwrap();
    let replaced = win32::read(&plan.source.canonical_path).unwrap();
    assert_ne!(plan.source.file_id, replaced.file_id);

    let removal = VerifiedSourceRemovalService::new(SourceRemovalService::new(), store.clone());
    let result = removal.remove_source(
        &cliptrim_pipeline::to_domain_plan(&plan),
        &cliptrim_pipeline::to_domain_run(&result(&plan)),
        true,
        true,
        None,
    );

    assert!(!result.removed);
    assert_eq!(Some("source-changed"), result.error_code.as_deref());
    assert!(
        Path::new(&plan.source.canonical_path).is_file(),
        "元動画が消えています"
    );
}

/// 元動画自体が消えているなら「削除できた」扱いにしない（source-missing）。
#[test]
fn removal_when_source_missing_refuses_without_marking_success() {
    let workspace = TestWorkspace::new();
    let plan = create_synthetic_plan(&workspace, "gone");
    let store = receipts(&workspace);
    let clip = &plan.clips[0];
    store
        .save_with_source(
            &strong_receipt(&plan, clip),
            Some(&plan.source.canonical_path),
        )
        .unwrap();

    std::fs::remove_file(&plan.source.canonical_path).unwrap();

    let removal = VerifiedSourceRemovalService::new(SourceRemovalService::new(), store.clone());
    let result = removal.remove_source(
        &cliptrim_pipeline::to_domain_plan(&plan),
        &cliptrim_pipeline::to_domain_run(&result(&plan)),
        true,
        true,
        None,
    );

    assert!(!result.removed);
    assert_eq!(Some("source-missing"), result.error_code.as_deref());
}

// ---------- 差し込み口 ----------

/// 注入する障害（C# `IOException` + HResult 相当）。
#[derive(Clone)]
struct InjectedError {
    raw_os_code: Option<i32>,
    message: String,
}

impl InjectedError {
    /// `new IOException("ディスクの空き容量が不足しています") { HResult = 0x80070070 }`
    /// — HResult 0x80070070 は Win32 エラー 0x70 (ERROR_DISK_FULL)。
    fn disk_full() -> Self {
        Self {
            raw_os_code: Some(0x70),
            message: "ディスクの空き容量が不足しています".to_string(),
        }
    }

    fn message(message: &str) -> Self {
        Self {
            raw_os_code: None,
            message: message.to_string(),
        }
    }

    fn to_io(&self) -> io::Error {
        match self.raw_os_code {
            Some(code) => io::Error::from_raw_os_error(code),
            None => io::Error::other(self.message.clone()),
        }
    }
}

/// `begin` が失敗するファクトリ（出力先の喪失・容量不足相当。C# `FailingBeginFactory`）。
struct FailingBeginFactory {
    error: InjectedError,
}

impl ExportTransactionFactory for FailingBeginFactory {
    fn begin(
        &self,
        _output_directory: &str,
        _plan_id: &str,
        _range_id: Uuid,
        _desired_file_name: &str,
    ) -> io::Result<Box<dyn ExportTransaction>> {
        Err(self.error.to_io())
    }
}

/// `begin` 成功直後に差し込むフック。
type TxnCallback = Arc<dyn Fn(&dyn ExportTransaction) + Send + Sync>;

/// `commit` が失敗するトランザクションを返すファクトリ
/// （rename 中の容量不足・切断相当。C# `FailingCommitFactory`）。
struct FailingCommitFactory {
    inner: Arc<dyn ExportTransactionFactory>,
    error: InjectedError,
    after_begin: Option<TxnCallback>,
    on_abort: Option<Arc<dyn Fn() + Send + Sync>>,
    persist_before_failure: bool,
    on_persist: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl FailingCommitFactory {
    fn new(inner: Arc<dyn ExportTransactionFactory>, error: InjectedError) -> Self {
        Self {
            inner,
            error,
            after_begin: None,
            on_abort: None,
            persist_before_failure: false,
            on_persist: None,
        }
    }

    fn after_begin(
        mut self,
        callback: impl Fn(&dyn ExportTransaction) + Send + Sync + 'static,
    ) -> Self {
        self.after_begin = Some(Arc::new(callback));
        self
    }

    fn on_abort(mut self, callback: impl Fn() + Send + Sync + 'static) -> Self {
        self.on_abort = Some(Arc::new(callback));
        self
    }

    fn persist_before_failure(mut self) -> Self {
        self.persist_before_failure = true;
        self
    }

    fn on_persist(mut self, callback: impl Fn() + Send + Sync + 'static) -> Self {
        self.on_persist = Some(Arc::new(callback));
        self
    }
}

impl ExportTransactionFactory for FailingCommitFactory {
    fn begin(
        &self,
        output_directory: &str,
        plan_id: &str,
        range_id: Uuid,
        desired_file_name: &str,
    ) -> io::Result<Box<dyn ExportTransaction>> {
        let transaction =
            self.inner
                .begin(output_directory, plan_id, range_id, desired_file_name)?;
        if let Some(after_begin) = &self.after_begin {
            after_begin(&*transaction);
        }
        Ok(Box::new(FailingCommitTransaction {
            inner: transaction,
            error: self.error.clone(),
            persist_before_failure: self.persist_before_failure,
            on_abort: self.on_abort.clone(),
            on_persist: self.on_persist.clone(),
        }))
    }
}

struct FailingCommitTransaction {
    inner: Box<dyn ExportTransaction>,
    error: InjectedError,
    persist_before_failure: bool,
    on_abort: Option<Arc<dyn Fn() + Send + Sync>>,
    on_persist: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl ExportTransaction for FailingCommitTransaction {
    fn partial_path(&self) -> &str {
        self.inner.partial_path()
    }

    fn desired_file_name(&self) -> &str {
        self.inner.desired_file_name()
    }

    fn commit(&mut self, persist_record: Option<PersistRecord<'_>>) -> io::Result<CommittedOutput> {
        if self.persist_before_failure
            && let Some(record) = persist_record
        {
            if let Some(on_persist) = &self.on_persist {
                on_persist();
            }
            let desired = self.inner.desired_file_name().to_string();
            let partial = self.inner.partial_path().to_string();
            let committed = CommittedOutput {
                path: Path::new(&partial)
                    .parent()
                    .unwrap()
                    .join(&desired)
                    .to_string_lossy()
                    .into_owned(),
                file_name: desired,
                identity: win32::read(&partial).map_err(|e| io::Error::other(e.to_string()))?,
            };
            record(&committed)?;
        }
        Err(self.error.to_io())
    }

    fn abort(&mut self) -> io::Result<()> {
        if let Some(on_abort) = &self.on_abort {
            on_abort();
        }
        self.inner.abort()
    }
}

// ---------- 共通の小物 ----------

fn no_files_with(directory: &str, suffix: &str) -> bool {
    match std::fs::read_dir(directory) {
        Ok(mut entries) => {
            entries.all(|e| !e.unwrap().file_name().to_string_lossy().ends_with(suffix))
        }
        Err(_) => true,
    }
}

fn no_files_containing(directory: &str, marker: &str) -> bool {
    match std::fs::read_dir(directory) {
        Ok(mut entries) => {
            entries.all(|e| !e.unwrap().file_name().to_string_lossy().contains(marker))
        }
        Err(_) => true,
    }
}
