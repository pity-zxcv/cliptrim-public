//! 保存契約の結合試験（C# `ExportContractTests` の移植）。
//! 実素材と ffmpeg を使うため、環境変数 CLIPTRIM_MEDIA_TESTS=1 のときだけ実行する。
//! 実素材のパスは CLIPTRIM_REAL_SOURCE で差し替えられる（既定 D:\obs\Replay 2026-11-07 15-13-25.mp4）。

mod common;

use std::path::Path;

use cliptrim_core::VerificationCheckCode;
use cliptrim_media::cancel::CancelToken;
use cliptrim_media::export::verifier::OutputVerifier;
use cliptrim_media::probe::fingerprint;
use cliptrim_media::tools::MediaToolLocator;
use cliptrim_media::win32;
use cliptrim_storage::domain;

use common::*;

#[test]
fn synthetic_with_audio_exports_and_passes_standard_verification() {
    if !media_tests_enabled() {
        return;
    }
    let workspace = TestWorkspace::new();
    let source = fixture(FixtureKind::WithAudio);
    let plan = build_plan(&source, &workspace.output_directory, &[(1.0, 4.0)]);
    let journal = journal(&workspace);
    let receipts = receipts(&workspace);
    let run = export(&plan, Some(&journal), &receipts, &CancelToken::new());

    assert!(run.all_succeeded(), "{}", failure_text(&run));
    let clip = run.clips.first().unwrap();
    assert!(
        clip.verification.as_ref().is_some_and(|v| v.passed),
        "{}",
        clip.verification
            .as_ref()
            .map(|v| v.summary())
            .unwrap_or_default()
    );
    assert!(Path::new(&clip.output_path).is_file());
    assert!(clip.size > 0);

    let video_payload = check(clip, VerificationCheckCode::VideoPayload);
    assert!(video_payload.passed, "{}", video_payload.detail);
    assert_eq!(0, video_payload.mismatch_count);
    let audio_payload = check(clip, VerificationCheckCode::AudioPayload);
    assert!(audio_payload.passed, "{}", audio_payload.detail);
    assert_eq!(0, audio_payload.mismatch_count);
    assert!(
        video_payload.detail.contains("不一致0"),
        "{}",
        video_payload.detail
    );

    let receipt = receipts.try_load(&plan.plan_id, clip.range_id);
    assert!(receipt.is_some());
    let receipt = receipt.unwrap();
    assert_eq!(clip.size, receipt.size);
    assert_eq!(domain::VerificationLevel::Standard, receipt.verified_level);
    assert_eq!(
        fingerprint::compute_sha256(&clip.output_path, None)
            .unwrap()
            .to_lowercase(),
        receipt.sha256.to_lowercase()
    );
    assert!(
        std::fs::read_dir(&workspace.output_directory)
            .unwrap()
            .all(|e| !e
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains("cliptrim-partial"))
    );
    assert!(journal.load().is_empty());
}

#[test]
fn synthetic_no_audio_exports_and_passes_verification() {
    if !media_tests_enabled() {
        return;
    }
    let workspace = TestWorkspace::new();
    let source = fixture(FixtureKind::NoAudio);
    let plan = build_plan(&source, &workspace.output_directory, &[(1.0, 4.0)]);
    let journal = journal(&workspace);
    let receipts = receipts(&workspace);
    let run = export(&plan, Some(&journal), &receipts, &CancelToken::new());

    assert!(run.all_succeeded(), "{}", failure_text(&run));
    let clip = run.clips.first().unwrap();
    assert!(clip.verification.as_ref().unwrap().passed);
    let audio_payload = check(clip, VerificationCheckCode::AudioPayload);
    assert!(audio_payload.passed);
    assert!(
        audio_payload.detail.contains("保存対象に含まれていません"),
        "{}",
        audio_payload.detail
    );
    assert!(check(clip, VerificationCheckCode::VideoPayload).passed);
}

#[test]
fn multiple_ranges_are_saved_serially_with_unique_names() {
    if !media_tests_enabled() {
        return;
    }
    let workspace = TestWorkspace::new();
    let source = fixture(FixtureKind::WithAudio);
    let plan = build_plan(
        &source,
        &workspace.output_directory,
        &[(0.0, 1.0), (2.0, 3.5)],
    );
    assert_eq!(2, plan.clips.len());

    let journal = journal(&workspace);
    let receipts = receipts(&workspace);
    let run = export(&plan, Some(&journal), &receipts, &CancelToken::new());
    assert!(run.all_succeeded(), "{}", failure_text(&run));
    assert_eq!(2, run.succeeded().len());
    let names: Vec<String> = run
        .succeeded()
        .iter()
        .map(|clip| {
            Path::new(&clip.output_path)
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_ne!(
        names[0].to_lowercase(),
        names[1].to_lowercase(),
        "保存名が重複しています: {names:?}"
    );
    for clip in run.succeeded() {
        assert!(clip.verification.as_ref().unwrap().passed);
    }
}

#[test]
fn verifier_detects_corrupted_payload() {
    if !media_tests_enabled() {
        return;
    }
    let workspace = TestWorkspace::new();
    let source = fixture(FixtureKind::WithAudio);
    let plan = build_plan(&source, &workspace.output_directory, &[(1.0, 3.0)]);
    let journal = journal(&workspace);
    let receipts = receipts(&workspace);
    let run = export(&plan, Some(&journal), &receipts, &CancelToken::new());
    assert!(run.all_succeeded(), "{}", failure_text(&run));
    let clip = run.clips.first().unwrap();

    // 中央の1バイトを反転して改変を模擬する。
    corrupt_payload(&clip.output_path, &[0.5], 1);

    let verifier = OutputVerifier::new(MediaToolLocator::create_default());
    let report = verifier
        .verify(
            &plan,
            &plan.clips[0],
            &clip.output_path,
            cliptrim_core::VerificationLevel::Standard,
            &CancelToken::new(),
        )
        .expect("検証の実行に失敗しました");
    assert!(!report.passed);
    let payload = report
        .checks
        .iter()
        .find(|check| check.code == VerificationCheckCode::VideoPayload)
        .unwrap();
    assert!(!payload.passed);
    assert!(payload.mismatch_count >= 1, "{}", payload.detail);
}

#[test]
fn pre_cancelled_token_leaves_no_committed_output() {
    if !media_tests_enabled() {
        return;
    }
    let workspace = TestWorkspace::new();
    let source = fixture(FixtureKind::WithAudio);
    let plan = build_plan(&source, &workspace.output_directory, &[(1.0, 4.0)]);
    let journal = journal(&workspace);
    let receipts = receipts(&workspace);
    let cancel = CancelToken::new();
    cancel.cancel();

    let run = export(&plan, Some(&journal), &receipts, &cancel);
    assert!(run.cancelled);
    assert!(run.clips.iter().all(|clip| !clip.succeeded));
    assert!(
        std::fs::read_dir(&workspace.output_directory)
            .unwrap()
            .all(|e| !e.unwrap().file_name().to_string_lossy().ends_with(".mp4"))
    );
    assert!(
        std::fs::read_dir(&workspace.output_directory)
            .unwrap()
            .all(|e| !e
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains("cliptrim-partial"))
    );
    assert!(journal.load().is_empty());
}

#[test]
fn source_is_locked_until_commit_and_strong_checks_plan_identity() {
    if !media_tests_enabled() {
        return;
    }
    use std::sync::atomic::{AtomicBool, Ordering};
    let workspace = TestWorkspace::new();
    let mut plan = build_plan_with_copy(&workspace);
    let service = make_exporter(Some(&journal(&workspace)), &receipts(&workspace), None);
    let observed = AtomicBool::new(false);
    let source = Path::new(&plan.source.canonical_path);
    let progress = |p: cliptrim_core::ExportProgress| {
        if p.clip.is_some() {
            assert!(std::fs::File::options().write(true).open(source).is_err());
            assert!(std::fs::rename(source, source.with_extension("moved")).is_err());
            observed.store(true, Ordering::Relaxed);
        }
    };
    let run = service.run(&plan, Some(&progress), &CancelToken::new());
    assert!(run.all_succeeded(), "{}", failure_text(&run));
    assert!(observed.load(Ordering::Relaxed));
    assert!(std::fs::File::options().write(true).open(source).is_ok());
    plan.source.sha256 = "0".repeat(64);
    let report = OutputVerifier::new(MediaToolLocator::create_default())
        .verify(
            &plan,
            &plan.clips[0],
            &run.clips[0].output_path,
            cliptrim_core::VerificationLevel::Strong,
            &CancelToken::new(),
        )
        .unwrap();
    assert!(!report.passed);
    assert!(
        report
            .checks
            .iter()
            .any(|c| !c.passed && c.detail.contains("内容指紋"))
    );
}

#[test]
fn source_fingerprint_mismatch_fails_without_writing_output() {
    if !media_tests_enabled() {
        return;
    }
    let workspace = TestWorkspace::new();
    let source = fixture(FixtureKind::WithAudio);
    let mut plan = build_plan(&source, &workspace.output_directory, &[(1.0, 4.0)]);

    plan.source.sha256 = "0".repeat(64);
    let journal = journal(&workspace);
    let receipts = receipts(&workspace);
    let run = export(&plan, Some(&journal), &receipts, &CancelToken::new());

    assert!(!run.all_succeeded());
    assert!(
        run.clips
            .iter()
            .all(|clip| clip.error_code.as_deref() == Some("source-changed"))
    );
    assert!(
        std::fs::read_dir(&workspace.output_directory)
            .unwrap()
            .all(|e| !e.unwrap().file_name().to_string_lossy().ends_with(".mp4"))
    );
    assert!(
        std::fs::read_dir(&workspace.output_directory)
            .unwrap()
            .all(|e| !e
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains("cliptrim-partial"))
    );
}

#[test]
fn real_material_10_20_to_20_10_passes_standard_verification() {
    if !media_tests_enabled() {
        return;
    }
    let source_path = real_source_path();
    if !Path::new(&source_path).is_file() {
        return;
    }

    let workspace = TestWorkspace::new();
    let plan = build_plan(&source_path, &workspace.output_directory, &[(10.20, 20.10)]);
    let clip = &plan.clips[0];
    assert_eq!(144_000, clip.video_in_pts);
    assert_eq!(320_000, clip.video_out_pts_exclusive);
    assert_eq!(2_750, clip.video_frame_count);
    assert_eq!(2_250, clip.video.first_ordinal);
    let audio = &clip.audio[0];
    assert_eq!(439, audio.first_ordinal);
    assert_eq!(538, audio.count);
    assert_eq!(-1, audio.priming_ordinal);

    let journal = journal(&workspace);
    let receipts = receipts(&workspace);
    let run = export(&plan, Some(&journal), &receipts, &CancelToken::new());
    assert!(run.all_succeeded(), "{}", failure_text(&run));
    let result = &run.clips[0];
    assert!(
        result.verification.as_ref().is_some_and(|v| v.passed),
        "{}",
        result
            .verification
            .as_ref()
            .map(|v| v.summary())
            .unwrap_or_default()
    );
    // バイトサイズは書き出し経路でわずかに違う（容器のオーバーヘッド差。
    // ネイティブ mux は free/udta を書かない）。パケット列の同一性は検証が保証する。
    let expected_size = match std::env::var("CLIPTRIM_EXPORT_WRITE").as_deref() {
        Ok("ffmpeg") => 153_920_473,
        _ => 153_920_307,
    };
    assert_eq!(expected_size, result.size);

    let video_payload = check(result, VerificationCheckCode::VideoPayload);
    assert!(video_payload.passed);
    assert!(
        video_payload.detail.contains("2750"),
        "{}",
        video_payload.detail
    );
    assert!(
        video_payload.detail.contains("2250..4999"),
        "{}",
        video_payload.detail
    );
    let audio_payload = check(result, VerificationCheckCode::AudioPayload);
    assert!(audio_payload.passed);
    assert!(
        audio_payload.detail.contains("538"),
        "{}",
        audio_payload.detail
    );
    let audio_timestamps = check(result, VerificationCheckCode::AudioTimestamps);
    assert!(audio_timestamps.passed);
    assert!(
        audio_timestamps.detail.contains("先行サンプル非提示=464"),
        "{}",
        audio_timestamps.detail
    );
    assert!(
        audio_timestamps.detail.contains("末尾追加=448"),
        "{}",
        audio_timestamps.detail
    );
    assert!(check(result, VerificationCheckCode::BoundaryDecode).passed);

    // 元動画は変更されていない。
    let identity = win32::read(&source_path).expect("元動画の実体を読めません");
    assert_eq!(2_378_388_311, identity.size);
}
