//! ネイティブ mux（rust-mux）の実素材試験。mux 単体と exporter 経路の両方で、
//! priming 付きクリップが Standard 検証に合格し、ffmpeg 由来のメタデータを
//! 含まない出力になることを固定する。

mod common;

use std::path::Path;
use std::sync::Arc;

use cliptrim_media::cancel::CancelToken;
use cliptrim_media::export::exporter::{ExportWriteMode, FfmpegExportService};
use cliptrim_media::export::ffprobe::ExportFfprobe;
use cliptrim_media::export::native_mux;
use cliptrim_media::export::verifier::OutputVerifier;
use cliptrim_media::tools::MediaToolLocator;
use cliptrim_pipeline::{ReceiptSinkAdapter, TransactionFactoryAdapter};
use cliptrim_storage::transaction::ExportTransactionFactory as StorageTransactionFactory;

use cliptrim_core::VerificationLevel;
use common::{
    TestWorkspace, build_plan_with_options, journal, media_tests_enabled, real_source_path,
    receipts,
};

/// 出力が ffmpeg 由来のメタデータを持たないこと（ネイティブ mux で書かれた証拠）。
fn assert_no_ffmpeg_metadata(path: &str) {
    let data = std::fs::read(path).expect("出力を読めません");
    let tail = &data[data.len().saturating_sub(64 * 1024)..];
    assert!(
        !tail.windows(4).any(|w| w == b"Lavf"),
        "ffmpeg のメタデータがあります（ネイティブ mux では書かれていません）"
    );
}

/// mux 単体: priming 付きクリップを書き出し、Standard 検証に合格すること。
#[test]
fn native_mux_written_output_passes_standard_verification() {
    if !media_tests_enabled() {
        return;
    }
    let source = real_source_path();
    if !Path::new(&source).is_file() {
        return;
    }
    let workspace = TestWorkspace::new();
    let plan = build_plan_with_options(
        &source,
        &workspace.output_directory,
        &[(10.20, 20.10)],
        true,
    );
    let clip = &plan.clips[0];
    assert!(clip.audio[0].priming_ordinal >= 0, "priming 付きで固定する");

    let ffprobe = ExportFfprobe::new(Arc::new(MediaToolLocator::create_default()), None);
    let document = ffprobe
        .get_document(&source, &CancelToken::new())
        .expect("probe");
    let out = format!("{}/native-mux.mp4", workspace.output_directory);
    native_mux::write_clip(&plan, clip, &document, &out, None, &CancelToken::new())
        .expect("ネイティブ mux の前提が実素材で合いません");

    let verifier = OutputVerifier::new(MediaToolLocator::create_default());
    let report = verifier
        .verify(
            &plan,
            clip,
            &out,
            VerificationLevel::Standard,
            &CancelToken::new(),
        )
        .expect("検証を実行できません");
    assert!(report.passed, "{}", report.summary());
    assert_no_ffmpeg_metadata(&out);
}

/// exporter 経路: NativeMux を指定した場合に ffmpeg へフォールバックせず、
/// priming を保持したまま検証に合格すること。
#[test]
fn exporter_native_mode_writes_without_ffmpeg_fallback() {
    if !media_tests_enabled() {
        return;
    }
    let source = real_source_path();
    if !Path::new(&source).is_file() {
        return;
    }
    let workspace = TestWorkspace::new();
    let plan = build_plan_with_options(
        &source,
        &workspace.output_directory,
        &[(10.20, 20.10)],
        true,
    );

    let journal = journal(&workspace);
    let receipts = receipts(&workspace);
    let mut exporter = FfmpegExportService::new(
        Arc::new(MediaToolLocator::create_default()),
        Arc::new(OutputVerifier::new(MediaToolLocator::create_default())),
        Arc::new(TransactionFactoryAdapter::new(
            StorageTransactionFactory::new(Some(journal.clone())),
        )),
        Some(Arc::new(ReceiptSinkAdapter::new(receipts.clone()))),
        None,
    );
    exporter.set_write_mode(ExportWriteMode::NativeMux);
    let run = exporter.run(&plan, None, &CancelToken::new());
    assert!(run.all_succeeded(), "ネイティブ経路で失敗しました");
    let result = &run.clips[0];
    assert_eq!(Some("used"), result.audio_priming_mode.as_deref());
    assert!(
        result.verification.as_ref().is_some_and(|v| v.passed),
        "{}",
        result
            .verification
            .as_ref()
            .map(|v| v.summary())
            .unwrap_or_default()
    );
    assert_no_ffmpeg_metadata(&result.output_path);
}
