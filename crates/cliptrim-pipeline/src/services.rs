//! 保存系サービス群の組み立て窓口（C# `ClipTrim.Desktop` のサービス組み立て相当）。
//!
//! cli（export/verify）とこれから作る画面の Backend（U2）が同じ形で
//! ジャーナル・receipt 保存領域・検証器・保存サービス・削除ゲートを得られるようにする。

use std::io;
use std::sync::Arc;

use cliptrim_core::export_plan::ExportPlan;
use cliptrim_core::progress::{ExportRunResult, SourceRemovalResult, StorageStatus};
use cliptrim_media::export::exporter::FfmpegExportService;
use cliptrim_media::export::strong_verification::StrongVerificationService;
use cliptrim_media::export::verifier::OutputVerifier;
use cliptrim_media::tools::MediaToolLocator;
use cliptrim_storage::inspector::StorageInspector;
use cliptrim_storage::journal::ExportJournal;
use cliptrim_storage::paths::ClipTrimPaths;
use cliptrim_storage::receipts::OutputReceiptStore;
use cliptrim_storage::removal::SourceRemovalService;
use cliptrim_storage::transaction::ExportTransactionFactory as StorageTransactionFactory;
use cliptrim_storage::verified_removal::VerifiedSourceRemovalService;

use crate::adapters::{ReceiptSinkAdapter, TransactionFactoryAdapter};
use crate::convert::{to_domain_plan, to_domain_run};
use crate::receipt_verification::{ReceiptVerificationService, SpawnStrongVerification};

/// 保存→検証→強検証→削除に必要なサービス群（ジャーナル・receipt 保存領域・
/// ツール探索・検証器・保存サービス）。
///
/// 構成は `new`（既定）か `with_parts`（部品を渡す）。保存の実行は
/// `exporter().run(...)`、強検証は `strong_verification()`、元動画の削除は
/// `remove_source(...)` で、どれも呼び出し側から見た挙動は C# と同じ順序。
pub struct ExportServices {
    paths: ClipTrimPaths,
    journal: Arc<ExportJournal>,
    receipts: Arc<OutputReceiptStore>,
    locator: Arc<MediaToolLocator>,
    verifier: Arc<OutputVerifier>,
    exporter: FfmpegExportService,
}

impl ExportServices {
    pub fn run_export(
        &self,
        plan: &cliptrim_core::ExportPlan,
        progress: Option<&cliptrim_media::export::exporter::ProgressReporter>,
        cancel: &cliptrim_media::cancel::CancelToken,
    ) -> cliptrim_core::progress::ExportRunResult {
        self.exporter.run(plan, progress, cancel)
    }
    pub fn load_receipts(&self) -> Vec<cliptrim_storage::domain::OutputReceipt> {
        self.receipts.load_all()
    }

    /// 既定構成（既定のツール探索・新しい検証器・priming 一時置き場は既定）。
    pub fn new(paths: ClipTrimPaths) -> io::Result<Self> {
        Self::with_parts(
            paths,
            Arc::new(MediaToolLocator::create_default()),
            Arc::new(OutputVerifier::new(MediaToolLocator::create_default())),
            None,
        )
    }

    /// 部品を渡す構成。`journal`・`receipts` は paths の下に作り、
    /// 保存トランザクションと receipt 記録に接続する。
    pub fn with_parts(
        paths: ClipTrimPaths,
        locator: Arc<MediaToolLocator>,
        verifier: Arc<OutputVerifier>,
        priming_temp_directory: Option<&str>,
    ) -> io::Result<Self> {
        let journal = Arc::new(ExportJournal::new(paths.clone(), None)?);
        let receipts = Arc::new(OutputReceiptStore::new(paths.clone())?);
        Self::assemble(
            paths,
            journal,
            receipts,
            locator,
            verifier,
            priming_temp_directory,
        )
    }

    /// 既存のジャーナル・receipt 保存領域に接続する版（保存先検査の前に
    /// ジャーナルを開きたい呼び出し側向け）。
    pub fn assemble(
        paths: ClipTrimPaths,
        journal: Arc<ExportJournal>,
        receipts: Arc<OutputReceiptStore>,
        locator: Arc<MediaToolLocator>,
        verifier: Arc<OutputVerifier>,
        priming_temp_directory: Option<&str>,
    ) -> io::Result<Self> {
        let exporter = FfmpegExportService::new(
            locator.clone(),
            verifier.clone(),
            Arc::new(TransactionFactoryAdapter::new(
                StorageTransactionFactory::new(Some(journal.clone())),
            )),
            Some(Arc::new(ReceiptSinkAdapter::new(receipts.clone()))),
            priming_temp_directory,
        )
        .with_environment_mode();
        Ok(Self {
            paths,
            journal,
            receipts,
            locator,
            verifier,
            exporter,
        })
    }

    pub fn paths(&self) -> &ClipTrimPaths {
        &self.paths
    }

    pub fn journal(&self) -> &Arc<ExportJournal> {
        &self.journal
    }

    pub fn receipts(&self) -> &Arc<OutputReceiptStore> {
        &self.receipts
    }

    pub fn locator(&self) -> &Arc<MediaToolLocator> {
        &self.locator
    }

    pub fn verifier(&self) -> &Arc<OutputVerifier> {
        &self.verifier
    }

    pub fn exporter(&self) -> &FfmpegExportService {
        &self.exporter
    }

    /// 保存先の容量・書き込み可否の検査（残骸の検出もこのジャーナルで行う）。
    pub fn inspector(&self) -> StorageInspector {
        StorageInspector::new(Some(self.journal.clone()))
    }

    /// 保存先を検査する（cli `export` の capacity 確認と同じ入口）。
    pub fn inspect_storage(
        &self,
        output_directory: &str,
        required_bytes: i64,
    ) -> io::Result<StorageStatus> {
        self.inspector().inspect(output_directory, required_bytes)
    }

    /// 強検証＋receipt 反映（削除可否の通知は receipt の記録が終わってから）。
    /// 呼び出しのたびに実行用の `StrongVerificationService` を作る
    ///（一度に走る強検証は 1 つなので、呼び出し側が保持して使い回す）。
    pub fn strong_verification(&self) -> Arc<ReceiptVerificationService> {
        let driver = SpawnStrongVerification::new(Arc::new(StrongVerificationService::new(
            self.verifier.clone(),
        )));
        ReceiptVerificationService::new(Arc::new(driver), self.receipts.clone())
    }

    /// 元動画削除の上位ゲート（receipt の正本は保存領域だけ）。
    pub fn removal_service(&self) -> VerifiedSourceRemovalService {
        VerifiedSourceRemovalService::new(SourceRemovalService::new(), self.receipts.clone())
    }

    /// 保存計画・実行結果（core 型）を受け取って元動画を削除する窓口。
    /// storage 側の domain 型への変換はここで行う。
    /// どれか 1 つの条件でも欠ければ拒否（fail-closed。`removed=false` で返る）。
    pub fn remove_source(
        &self,
        plan: &ExportPlan,
        result: &ExportRunResult,
        user_confirmed: bool,
        attention_candidates_dismissed: bool,
        release_source_lease: Option<&dyn Fn()>,
    ) -> SourceRemovalResult {
        let plan = to_domain_plan(plan);
        let result = to_domain_run(result);
        self.removal_service().remove_source(
            &plan,
            &result,
            user_confirmed,
            attention_candidates_dismissed,
            release_source_lease,
        )
    }
}
