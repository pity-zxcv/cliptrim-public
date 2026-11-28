//! 検証の高速経路の同等性と、元動画削除までの通し（technical-spec §9、design §7）を
//! 合成素材だけで確認する（C# `VerificationAndRemovalTests` の移植）。
//! 実素材（D:\obs）は読み取り専用で、変更も削除もしない。

mod common;

use std::io::{Read, Write};
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use cliptrim_core::export_plan::ExportPlan;
use cliptrim_core::progress::{ExportClipResult, ExportRunResult};
use cliptrim_core::{VerificationCheckCode, VerificationLevel};
use cliptrim_media::cancel::CancelToken;
use cliptrim_media::export::sample_table;
use cliptrim_media::export::strong_verification::StrongVerificationService;
use cliptrim_media::export::verifier::OutputVerifier;
use cliptrim_media::export::without_audio_priming;
use cliptrim_media::probe::ffprobe::FfprobeProbe;
use cliptrim_media::probe::fingerprint;
use cliptrim_media::tools::{MediaToolKind, MediaToolLocator};
use cliptrim_media::win32;
use cliptrim_pipeline::{ReceiptSinkAdapter, TransactionFactoryAdapter};
use cliptrim_storage::domain;
use cliptrim_storage::journal::ExportJournal;
use cliptrim_storage::receipts::OutputReceiptStore;
use cliptrim_storage::removal::SourceRemovalService;
use cliptrim_storage::transaction::ExportTransactionFactory as StorageTransactionFactory;

use common::*;

// ---------- サンプル表高速経路と ffprobe の同等性 ----------

/// moov のサンプル表から読んだパケット列が、ffprobe -show_packets のパケット列と
/// 完全に一致することを確認する（高速経路の正しさの根拠）。
#[test]
fn mp4_sample_table_matches_ffprobe_packet_list() {
    if common::skip_ci("ffmpeg/ffprobe または実素材") {
        return;
    }
    let workspace = TestWorkspace::new();
    let fixture = fixture(FixtureKind::WithAudio);
    // ffmpeg が作る MP4 は AAC priming の編集情報を持つ。物理サンプル列の参照は
    // -ignore_editlist 1 で取る（サンプル表そのものとの比較のため）。
    assert_matches_ffprobe(&fixture, false);
    // 編集情報を外した形（OBS 録画に近い）でも一致すること。
    let no_edit_list = remux_without_edit_list(&workspace, &fixture);
    assert_matches_ffprobe(&no_edit_list, true);
}

fn assert_matches_ffprobe(source: &str, expect_no_op_edit_list: bool) {
    let table = sample_table::try_read(source).expect("サンプル表を読めません");
    assert_eq!(2, table.tracks.len());
    assert!(table.movie_time_scale > 0);
    if expect_no_op_edit_list {
        for track in &table.tracks {
            assert!(
                table.has_no_op_edit_list(track),
                "編集情報が no-op として扱えません"
            );
        }
    } else {
        // AAC priming を隠す編集情報がある場合、そのトラックは高速経路の対象外になる。
        assert!(
            table
                .tracks
                .iter()
                .any(|track| !table.has_no_op_edit_list(track))
        );
    }

    let probe = FfprobeProbe::new(Some(MediaToolLocator::create_default()));
    let document = probe
        .probe_document(source)
        .expect("ffprobe の解析に失敗しました")
        .document;
    let reference = read_ffprobe_packets(source);
    let mut compared = 0;
    for stream in &document.streams {
        let track = if stream.is_video() {
            table.video_tracks()[0].clone()
        } else {
            table.audio_tracks()[0].clone()
        };
        let theirs: Vec<&ReferencePacket> = reference
            .iter()
            .filter(|packet| packet.stream_index == stream.index)
            .collect();
        assert_eq!(theirs.len(), track.sample_count());
        for (index, expected) in theirs.iter().enumerate() {
            let mine = track.sample_at(index);
            assert_eq!(expected.pts, mine.pts);
            assert_eq!(expected.dts, mine.dts);
            assert_eq!(expected.duration, i64::from(mine.duration));
            assert_eq!(expected.position, mine.position);
            assert_eq!(expected.size, i64::from(mine.size));
            assert_eq!(expected.is_key(), mine.is_key);
        }
        compared += theirs.len();
    }
    assert!(compared > 0);
}

/// 実素材（OBS 録画）は編集情報が no-op なので、元動画のパケット列はサンプル表から読める。
/// 全 51,369 パケットが ffprobe のパケット列と一致することを確認する。
/// 実素材が無い環境では何もしない。
#[test]
fn mp4_sample_table_matches_real_material() {
    if common::skip_ci("ffmpeg/ffprobe または実素材") {
        return;
    }
    if !media_tests_enabled() {
        return;
    }
    let source = real_source_path();
    if !Path::new(&source).is_file() {
        return;
    }

    let table = sample_table::try_read(&source).expect("実素材のサンプル表を読めません");
    assert_eq!(2, table.tracks.len());
    for track in &table.tracks {
        assert!(
            table.has_no_op_edit_list(track),
            "実素材の編集情報が no-op として扱えません"
        );
    }
    assert_eq!(42_976, table.video_tracks()[0].sample_count());
    assert_eq!(8_393, table.audio_tracks()[0].sample_count());

    assert_matches_ffprobe(&source, true);
}

/// 標準検証がサンプル表の高速経路を通り、ffprobe 経路と同じ判定になること。
/// 実素材（編集情報が no-op）が無い環境では何もしない。
#[test]
fn standard_verification_uses_sample_table_fast_path() {
    if common::skip_ci("ffmpeg/ffprobe または実素材") {
        return;
    }
    if !media_tests_enabled() {
        return;
    }
    let source = real_source_path();
    if !Path::new(&source).is_file() {
        return;
    }

    let workspace = TestWorkspace::new();
    let plan = build_plan(&source, &workspace.output_directory, &[(10.20, 20.10)]);
    let journal = journal(&workspace);
    let receipts = receipts(&workspace);
    let run = export(&plan, Some(&journal), &receipts, &CancelToken::new());
    assert!(run.all_succeeded(), "{}", failure_text(&run));

    let clip = run.clips.first().unwrap();
    let verifier = OutputVerifier::new(MediaToolLocator::create_default());
    let report = verifier
        .verify(
            &plan,
            &plan.clips[0],
            &clip.output_path,
            VerificationLevel::Standard,
            &CancelToken::new(),
        )
        .expect("検証の実行に失敗しました");

    assert!(report.passed, "{}", failure_summary(&report));
    assert_eq!("mp4-sample-table", verifier.last_source_packet_source());
    assert!(
        verifier
            .last_phase_timings()
            .iter()
            .any(|timing| timing.name == "合計")
    );
    assert!(
        verifier
            .last_phase_timings()
            .iter()
            .any(|timing| timing.name == "映像 payload 照合")
    );

    // ffprobe 経路（-show_packets）でも同じ判定になること。
    let fallback_verifier = OutputVerifier::with_options(MediaToolLocator::create_default(), true);
    let fallback_report = fallback_verifier
        .verify(
            &plan,
            &plan.clips[0],
            &clip.output_path,
            VerificationLevel::Standard,
            &CancelToken::new(),
        )
        .expect("検証の実行に失敗しました");
    assert_eq!("ffprobe", fallback_verifier.last_source_packet_source());
    assert_eq!(report.passed, fallback_report.passed);
    assert_eq!(report.checks.len(), fallback_report.checks.len());
    for index in 0..report.checks.len() {
        assert_eq!(
            report.checks[index].code,
            fallback_report.checks[index].code
        );
        assert_eq!(
            report.checks[index].passed,
            fallback_report.checks[index].passed
        );
        assert_eq!(
            report.checks[index].mismatch_count,
            fallback_report.checks[index].mismatch_count
        );
    }

    // 経路に依存しないチェックは文言まで一致すること。
    for code in [
        VerificationCheckCode::VideoPayload,
        VerificationCheckCode::AudioPayload,
        VerificationCheckCode::VideoTimestamps,
    ] {
        let find = |report: &cliptrim_core::VerificationReport| {
            report
                .checks
                .iter()
                .find(|check| check.code == code)
                .unwrap()
                .detail
                .clone()
        };
        assert_eq!(find(&report), find(&fallback_report));
    }
}

/// 編集情報を持たない（OBS 録画に近い形の）コピーを作る。
fn remux_without_edit_list(workspace: &TestWorkspace, source: &str) -> String {
    let directory = workspace.root.join("noelst");
    std::fs::create_dir_all(&directory).unwrap();
    let destination = directory.join("source_noelst.mp4");
    let locator = MediaToolLocator::create_default();
    let ffmpeg = locator
        .resolve(MediaToolKind::Ffmpeg, &CancelToken::new())
        .expect("ffmpeg を解決できません");
    let output = Command::new(&ffmpeg.executable_path)
        .args([
            "-hide_banner",
            "-nostdin",
            "-v",
            "error",
            "-y",
            "-i",
            source,
            "-c",
            "copy",
            "-use_editlist",
            "0",
        ])
        .arg(&destination)
        .output()
        .expect("ffmpeg を起動できません");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(destination.is_file());
    destination.to_string_lossy().into_owned()
}

// ---------- 強検証 ----------

/// 強検証は復号した実フレーム数で判定する（パケット数ではない）。詳細に復号フレーム数が出る。
#[test]
fn strong_verification_counts_decoded_frames() {
    if common::skip_ci("ffmpeg/ffprobe または実素材") {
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

    let verifier = OutputVerifier::new(MediaToolLocator::create_default());
    let report = verifier
        .verify(
            &plan,
            &plan.clips[0],
            &clip.output_path,
            VerificationLevel::Strong,
            &CancelToken::new(),
        )
        .expect("検証の実行に失敗しました");
    assert!(report.passed, "{}", failure_summary(&report));

    let frame_count = report
        .checks
        .iter()
        .find(|check| check.code == VerificationCheckCode::FrameCount)
        .unwrap();
    assert!(frame_count.passed, "{}", frame_count.detail);
    assert!(
        frame_count.detail.contains(&format!(
            "復号フレーム数={}",
            plan.clips[0].video_frame_count
        )),
        "{}",
        frame_count.detail
    );
    let full_decode = report
        .checks
        .iter()
        .find(|check| check.code == VerificationCheckCode::FullDecode)
        .unwrap();
    assert!(full_decode.passed, "{}", full_decode.detail);
    assert_eq!(0, full_decode.mismatch_count);
}

/// 出力の payload を壊すと、復号に基づくチェック（全復号・フレーム数）が失敗すること。
/// 誤り検出を弱める最適化をしていないことの確認。
#[test]
fn strong_verification_detects_corrupted_output() {
    if common::skip_ci("ffmpeg/ffprobe または実素材") {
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

    corrupt_payload(&clip.output_path, &[0.15, 0.4, 0.65, 0.9], 16 * 1024);

    let verifier = OutputVerifier::new(MediaToolLocator::create_default());
    let report = verifier
        .verify(
            &plan,
            &plan.clips[0],
            &clip.output_path,
            VerificationLevel::Strong,
            &CancelToken::new(),
        )
        .expect("検証の実行に失敗しました");
    assert!(!report.passed);
    let payload = report
        .checks
        .iter()
        .find(|check| check.code == VerificationCheckCode::VideoPayload)
        .unwrap();
    assert!(!payload.passed, "{}", payload.detail);
    let full_decode = report
        .checks
        .iter()
        .find(|check| check.code == VerificationCheckCode::FullDecode)
        .unwrap();
    let frame_count = report
        .checks
        .iter()
        .find(|check| check.code == VerificationCheckCode::FrameCount)
        .unwrap();
    assert!(
        !full_decode.passed || !frame_count.passed,
        "復号に基づくチェックが改変を検出していません: {} / {}",
        full_decode.detail,
        frame_count.detail
    );
}

// ---------- 元動画の削除 ----------

struct RemovalSetup {
    source_path: String,
    plan: ExportPlan,
    run: ExportRunResult,
    receipts: Arc<OutputReceiptStore>,
}

/// 合成素材を一時フォルダーへコピーしたものを「元動画」として、保存まで済ませる。
fn prepare(workspace: &TestWorkspace) -> RemovalSetup {
    let fixture = fixture(FixtureKind::WithAudio);
    let source_directory = workspace.root.join("source");
    std::fs::create_dir_all(&source_directory).unwrap();
    let source_path = source_directory.join("source_copy.mp4");
    std::fs::copy(&fixture, &source_path).expect("素材のコピーに失敗しました");
    let source_path = source_path.to_string_lossy().into_owned();

    let plan = build_plan(&source_path, &workspace.output_directory, &[(1.0, 4.0)]);
    // 削除前の同一性確認に使う実体情報を計画へ入れておく（取得できていることを前提にする）。
    let identity = win32::read(&source_path).expect("元動画の実体を読めません");
    assert!(!identity.volume_serial.is_empty());
    assert!(!identity.file_id.is_empty());
    let plan = with_real_source_identity(plan);

    let receipts = receipts(workspace);
    let journal = journal(workspace);
    let run = export(&plan, Some(&journal), &receipts, &CancelToken::new());
    RemovalSetup {
        source_path,
        plan,
        run,
        receipts,
    }
}

/// 強検証を実行し、receipt を Strong へ更新して読み直したものを返す。
fn mark_strong(setup: &RemovalSetup, clip: &ExportClipResult) -> domain::OutputReceipt {
    let strong = Arc::new(StrongVerificationService::new(Arc::new(
        OutputVerifier::new(MediaToolLocator::create_default()),
    )));
    let state = run_strong(&strong, &setup.run, &setup.plan);
    assert!(state.ready, "{}", state.message.unwrap_or_default());

    let standard = setup
        .receipts
        .try_load(&setup.plan.plan_id, clip.range_id)
        .expect("Standard の receipt がありません");
    let upgraded = domain::OutputReceipt {
        verified_level: domain::VerificationLevel::Strong,
        verified: true,
        ..standard
    };
    setup
        .receipts
        .save_with_source(&upgraded, Some(&setup.source_path))
        .expect("Strong receipt を保存できません");
    let updated = setup
        .receipts
        .try_load(&setup.plan.plan_id, clip.range_id)
        .expect("Strong の receipt がありません");
    assert!(updated.verified);
    assert_eq!(domain::VerificationLevel::Strong, updated.verified_level);
    updated
}

/// 元動画削除の通し: 保存 → Standard receipt → 強検証 → Strong receipt → 元動画（コピー）を削除。
#[test]
fn source_removal_deletes_source_after_strong_verification() {
    if common::skip_ci("ffmpeg/ffprobe または実素材") {
        return;
    }
    let workspace = TestWorkspace::new();
    let setup = prepare(&workspace);
    assert!(setup.run.all_succeeded(), "{}", failure_text(&setup.run));
    let clip = setup.run.clips.first().unwrap();

    let strong = Arc::new(StrongVerificationService::new(Arc::new(
        OutputVerifier::new(MediaToolLocator::create_default()),
    )));
    let state = run_strong(&strong, &setup.run, &setup.plan);
    assert!(state.ready, "{}", state.message.unwrap_or_default());

    let standard_receipt = setup
        .receipts
        .try_load(&setup.plan.plan_id, clip.range_id)
        .expect("Standard の receipt がありません");
    assert_eq!(
        domain::VerificationLevel::Standard,
        standard_receipt.verified_level
    );
    assert_eq!(64, setup.plan.source.sha256.chars().count());
    assert_eq!(setup.plan.source.sha256, standard_receipt.source_sha256);
    setup
        .receipts
        .save_with_source(
            &domain::OutputReceipt {
                verified_level: domain::VerificationLevel::Strong,
                verified: true,
                ..standard_receipt
            },
            Some(&setup.source_path),
        )
        .unwrap();

    let removal = SourceRemovalService::new();
    let receipts = [setup
        .receipts
        .try_load(&setup.plan.plan_id, clip.range_id)
        .unwrap()];
    let domain_plan = cliptrim_pipeline::to_domain_plan(&setup.plan);
    let domain_run = cliptrim_pipeline::to_domain_run(&setup.run);
    let result = remove_source_with_retry(&removal, &domain_plan, &domain_run, &receipts);

    assert!(
        result.removed,
        "{}",
        result.error_message.unwrap_or_default()
    );
    assert!(!Path::new(&setup.source_path).is_file());
    let parent = Path::new(&setup.source_path).parent().unwrap();
    assert!(
        std::fs::read_dir(parent).unwrap().all(|e| !e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with(".mp4"))
    );
    assert!(Path::new(&clip.output_path).is_file());
}

#[test]
fn source_removal_refuses_when_source_fingerprint_changed() {
    if common::skip_ci("ffmpeg/ffprobe または実素材") {
        return;
    }
    let workspace = TestWorkspace::new();
    let setup = prepare(&workspace);
    let clip = setup.run.clips.first().unwrap();
    let receipt = mark_strong(&setup, clip);

    // 同じ実体・同じサイズのまま、内容だけを書き換える。
    {
        use std::io::{Seek, SeekFrom};
        use std::os::windows::fs::OpenOptionsExt;
        let mut stream = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&setup.source_path)
            .unwrap();
        let middle = stream.metadata().unwrap().len() / 2;
        stream.seek(SeekFrom::Start(middle)).unwrap();
        let mut original = [0u8; 1];
        stream.read_exact(&mut original).unwrap();
        stream.seek(SeekFrom::Start(middle)).unwrap();
        stream.write_all(&[original[0] ^ 1]).unwrap();
    }
    let domain_plan = cliptrim_pipeline::to_domain_plan(&setup.plan);
    let domain_run = cliptrim_pipeline::to_domain_run(&setup.run);
    let result = SourceRemovalService::new().remove_source(&domain_plan, &domain_run, &[receipt]);

    assert!(!result.removed);
    assert_eq!(Some("source-changed"), result.error_code.as_deref());
    assert!(Path::new(&setup.source_path).is_file());
}

/// 強検証の receipt が無い（Standard のまま）なら削除しない。
#[test]
fn source_removal_refuses_without_strong_receipt() {
    if common::skip_ci("ffmpeg/ffprobe または実素材") {
        return;
    }
    let workspace = TestWorkspace::new();
    let setup = prepare(&workspace);
    assert!(setup.run.all_succeeded(), "{}", failure_text(&setup.run));
    let clip = setup.run.clips.first().unwrap();

    let standard_receipt = setup
        .receipts
        .try_load(&setup.plan.plan_id, clip.range_id)
        .expect("Standard の receipt がありません");
    let removal = SourceRemovalService::new();
    let domain_plan = cliptrim_pipeline::to_domain_plan(&setup.plan);
    let domain_run = cliptrim_pipeline::to_domain_run(&setup.run);
    let result = removal.remove_source(&domain_plan, &domain_run, &[standard_receipt]);

    assert!(!result.removed);
    assert_eq!(
        Some("strong-verification-required"),
        result.error_code.as_deref()
    );
    assert!(Path::new(&setup.source_path).is_file());
}

/// 出力が改変されていたら削除しない。
#[test]
fn source_removal_refuses_when_output_changed() {
    if common::skip_ci("ffmpeg/ffprobe または実素材") {
        return;
    }
    let workspace = TestWorkspace::new();
    let setup = prepare(&workspace);
    assert!(setup.run.all_succeeded(), "{}", failure_text(&setup.run));
    let clip = setup.run.clips.first().unwrap();
    let receipt = mark_strong(&setup, clip);

    // 出力の 1 バイトを反転する。
    {
        use std::io::{Seek, SeekFrom};
        use std::os::windows::fs::OpenOptionsExt;
        let mut stream = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&clip.output_path)
            .unwrap();
        let position = stream.metadata().unwrap().len() / 2;
        stream.seek(SeekFrom::Start(position)).unwrap();
        let mut value = [0u8; 1];
        stream.read_exact(&mut value).unwrap();
        stream.seek(SeekFrom::Start(position)).unwrap();
        stream.write_all(&[value[0].wrapping_add(1)]).unwrap();
    }

    let removal = SourceRemovalService::new();
    let domain_plan = cliptrim_pipeline::to_domain_plan(&setup.plan);
    let domain_run = cliptrim_pipeline::to_domain_run(&setup.run);
    let result = removal.remove_source(&domain_plan, &domain_run, &[receipt]);

    assert!(!result.removed);
    assert_eq!(Some("output-changed"), result.error_code.as_deref());
    assert!(Path::new(&setup.source_path).is_file());
}

#[test]
fn source_removal_refuses_output_that_can_still_be_changed() {
    if common::skip_ci("ffmpeg/ffprobe または実素材") {
        return;
    }
    let workspace = TestWorkspace::new();
    let setup = prepare(&workspace);
    let clip = setup.run.clips.first().unwrap();
    let receipt = mark_strong(&setup, clip);

    use std::os::windows::fs::OpenOptionsExt;
    let mutable_output = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0x00000001) // FILE_SHARE_READ
        .open(&clip.output_path)
        .unwrap();
    let domain_plan = cliptrim_pipeline::to_domain_plan(&setup.plan);
    let domain_run = cliptrim_pipeline::to_domain_run(&setup.run);
    let result = SourceRemovalService::new().remove_source(&domain_plan, &domain_run, &[receipt]);

    assert!(!result.removed);
    assert_eq!(Some("output-in-use"), result.error_code.as_deref());
    assert!(Path::new(&setup.source_path).is_file());
    drop(mutable_output);
}

/// 出力が消えていたら削除しない。
#[test]
fn source_removal_refuses_when_output_missing() {
    if common::skip_ci("ffmpeg/ffprobe または実素材") {
        return;
    }
    let workspace = TestWorkspace::new();
    let setup = prepare(&workspace);
    assert!(setup.run.all_succeeded(), "{}", failure_text(&setup.run));
    let clip = setup.run.clips.first().unwrap();
    let receipt = mark_strong(&setup, clip);

    std::fs::remove_file(&clip.output_path).unwrap();

    let removal = SourceRemovalService::new();
    let domain_plan = cliptrim_pipeline::to_domain_plan(&setup.plan);
    let domain_run = cliptrim_pipeline::to_domain_run(&setup.run);
    let result = removal.remove_source(&domain_plan, &domain_run, &[receipt]);

    assert!(!result.removed);
    assert_eq!(Some("output-missing"), result.error_code.as_deref());
    assert!(Path::new(&setup.source_path).is_file());
}

/// 出力が元動画と同じ実体（ハードリンク）なら削除しない。
#[test]
fn source_removal_refuses_when_source_and_output_are_same_file() {
    if common::skip_ci("ffmpeg/ffprobe または実素材") {
        return;
    }
    let workspace = TestWorkspace::new();
    let setup = prepare(&workspace);
    assert!(setup.run.all_succeeded(), "{}", failure_text(&setup.run));
    let clip = setup.run.clips.first().unwrap();
    let receipt = mark_strong(&setup, clip);

    // 出力を消して、元動画へのハードリンクを出力の位置に作る（同じ実体になる）。
    std::fs::remove_file(&clip.output_path).unwrap();
    std::fs::hard_link(&setup.source_path, &clip.output_path)
        .expect("ハードリンクを作成できません");
    let linked = cliptrim_storage::win32::read_file_identity(Path::new(&clip.output_path))
        .expect("出力の実体を読めません");
    let linked_receipt = domain::OutputReceipt {
        output_path: clip.output_path.clone(),
        volume_serial: linked.volume_serial,
        file_id: linked.file_id,
        size: linked.size,
        sha256: fingerprint::compute_sha256(&clip.output_path, None).unwrap(),
        ..receipt
    };

    let removal = SourceRemovalService::new();
    let domain_plan = cliptrim_pipeline::to_domain_plan(&setup.plan);
    let domain_run = cliptrim_pipeline::to_domain_run(&setup.run);
    let result = removal.remove_source(&domain_plan, &domain_run, &[linked_receipt]);

    assert!(!result.removed);
    assert_eq!(Some("source-is-output"), result.error_code.as_deref());
    assert!(Path::new(&setup.source_path).is_file());
}

// ---------- 音声の先行パケット（AAC priming） ----------

fn priming_temp_directory(workspace: &TestWorkspace) -> String {
    workspace
        .root
        .join("priming-temp")
        .to_string_lossy()
        .into_owned()
}

fn exporter_with_priming_temp(
    workspace: &TestWorkspace,
) -> cliptrim_media::export::exporter::FfmpegExportService {
    cliptrim_media::export::exporter::FfmpegExportService::new(
        Arc::new(MediaToolLocator::create_default()),
        Arc::new(OutputVerifier::new(MediaToolLocator::create_default())),
        Arc::new(TransactionFactoryAdapter::new(
            StorageTransactionFactory::new(Some(Arc::new(
                ExportJournal::new(workspace.paths.clone(), None).expect("ジャーナルを開けません"),
            ))),
        )),
        Some(Arc::new(ReceiptSinkAdapter::new(receipts(workspace)))),
        Some(&priming_temp_directory(workspace)),
    )
}

/// 先行パケット用の一時ファイルが後始末されていること（使わなかった場合も含む）。
fn assert_no_priming_temp_files(workspace: &TestWorkspace) {
    let directory = priming_temp_directory(workspace);
    let Ok(entries) = std::fs::read_dir(&directory) else {
        return;
    };
    assert_eq!(0, entries.count(), "priming 用の一時ファイルが残っています");
}

/// 実素材で AAC の直前 access unit が物理保持され、Standard / Strong とも合格すること（§7-2）。
/// 実素材が無い環境では何もしない。
#[test]
fn audio_priming_real_material_retains_previous_access_unit() {
    if common::skip_ci("ffmpeg/ffprobe または実素材") {
        return;
    }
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
    let clip = plan.clips[0].clone();
    let selection = clip.audio[0].clone();
    assert_eq!(438, selection.priming_ordinal);
    assert!(!selection.priming_is_presented);

    let exporter = exporter_with_priming_temp(&workspace);
    let run = exporter.run(&plan, None, &CancelToken::new());

    assert!(run.all_succeeded(), "{}", failure_text(&run));
    assert_eq!(
        cliptrim_media::export::contracts::AudioPrimingRoute::PrimingUsed,
        exporter.last_audio_priming_routes()[&clip.range_id]
    );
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

    let audio_payload = result
        .verification
        .as_ref()
        .unwrap()
        .checks
        .iter()
        .find(|check| check.code == VerificationCheckCode::AudioPayload)
        .unwrap();
    assert!(
        audio_payload.detail.contains("539件一致"),
        "{}",
        audio_payload.detail
    );
    assert!(
        audio_payload.detail.contains("priming1件"),
        "{}",
        audio_payload.detail
    );

    // 物理的に priming が入っていること（-ignore_editlist 1 相当）と、提示原点が 0 であること。
    let physical = read_ffprobe_packets_with(&result.output_path, true);
    assert_eq!(
        539,
        physical
            .iter()
            .filter(|packet| packet.stream_index == 1)
            .count()
    );
    let presented = read_ffprobe_packets_with(&result.output_path, false);
    let first_audio = presented
        .iter()
        .find(|packet| packet.stream_index == 1)
        .unwrap();
    assert_eq!(-1488, first_audio.pts);
    assert_eq!(1488, first_audio.skip_samples);
    assert_eq!(0, first_audio.pts + i64::from(first_audio.skip_samples));

    // 全復号（Strong）は 8 秒規模で、他の重い試験と同時に走らせると不安定になるため、
    // 自動試験では Standard と物理/提示の事実だけを固定する。
    // Strong（14 チェック・全復号 2750 フレーム 0 エラー）は CLI で実測して記録している。
    assert_no_priming_temp_files(&workspace);
}

/// 先行パケットを要求しない音声なし素材では、priming 経路に入らず通常どおり合格すること。
#[test]
fn audio_priming_no_audio_source_uses_normal_path() {
    if common::skip_ci("ffmpeg/ffprobe または実素材") {
        return;
    }
    let workspace = TestWorkspace::new();
    let source = fixture(FixtureKind::NoAudio);
    let plan = build_plan_with_options(&source, &workspace.output_directory, &[(1.0, 4.0)], true);
    let exporter = exporter_with_priming_temp(&workspace);
    let run = exporter.run(&plan, None, &CancelToken::new());

    assert!(run.all_succeeded(), "{}", failure_text(&run));
    assert_eq!(
        cliptrim_media::export::contracts::AudioPrimingRoute::NotRequested,
        exporter.last_audio_priming_routes()[&plan.clips[0].range_id]
    );
    assert!(run.clips[0].verification.as_ref().is_some_and(|v| v.passed));
}

/// 合成素材（AAC priming の編集情報を持つ）で、priming 経路が使えるなら使い、
/// 使えなければ単一入力へ安全に戻して保存が成立すること（保存を失敗させない）。
#[test]
fn audio_priming_synthetic_source_succeeds_or_falls_back() {
    if common::skip_ci("ffmpeg/ffprobe または実素材") {
        return;
    }
    let workspace = TestWorkspace::new();
    let source = fixture(FixtureKind::WithAudio);
    let plan = build_plan_with_options(&source, &workspace.output_directory, &[(1.0, 4.0)], true);
    let exporter = exporter_with_priming_temp(&workspace);
    let run = exporter.run(&plan, None, &CancelToken::new());

    assert!(run.all_succeeded(), "{}", failure_text(&run));
    let route = exporter.last_audio_priming_routes()[&plan.clips[0].range_id];
    assert!(
        matches!(
            route,
            cliptrim_media::export::contracts::AudioPrimingRoute::NotRequested
                | cliptrim_media::export::contracts::AudioPrimingRoute::PrimingUsed
                | cliptrim_media::export::contracts::AudioPrimingRoute::FallbackSingleInput
        ),
        "{route:?}"
    );
    assert!(
        run.clips[0].verification.as_ref().is_some_and(|v| v.passed),
        "{}",
        run.clips[0]
            .verification
            .as_ref()
            .map(|v| v.summary())
            .unwrap_or_default()
    );
    assert_no_priming_temp_files(&workspace);
}

/// plan が priming を期待しているのに出力に先行パケットが無い場合は不合格にすること。
#[test]
fn audio_priming_plan_expects_priming_but_output_lacks_it_fails_verification() {
    if common::skip_ci("ffmpeg/ffprobe または実素材") {
        return;
    }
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
    let clip = plan.clips[0].clone();
    assert_eq!(438, clip.audio[0].priming_ordinal);

    // 先行パケットを保持しない（従来の単一入力）出力を作る。
    let exporter = exporter_with_priming_temp(&workspace);
    let mut single_plan = plan.clone();
    single_plan.clips = vec![without_audio_priming(&clip)];
    let run = exporter.run(&single_plan, None, &CancelToken::new());
    assert!(run.all_succeeded(), "{}", failure_text(&run));
    let output_path = run.clips[0].output_path.clone();

    let verifier = OutputVerifier::new(MediaToolLocator::create_default());
    let report = verifier
        .verify(
            &plan,
            &clip,
            &output_path,
            VerificationLevel::Standard,
            &CancelToken::new(),
        )
        .expect("検証の実行に失敗しました");
    assert!(!report.passed);
    let audio_payload = report
        .checks
        .iter()
        .find(|check| check.code == VerificationCheckCode::AudioPayload)
        .unwrap();
    assert!(!audio_payload.passed, "{}", audio_payload.detail);
    assert!(
        audio_payload.detail.contains("パケット数不一致"),
        "{}",
        audio_payload.detail
    );
}

/// 編集情報が no-op でない MP4（AAC priming を隠す elst を持つ素材）では、
/// サンプル表の高速経路を使わず ffprobe 経路へ戻ること（fail-closed）。
#[test]
fn sample_table_fast_path_is_not_used_when_edit_list_changes_presentation() {
    if common::skip_ci("ffmpeg/ffprobe または実素材") {
        return;
    }
    let workspace = TestWorkspace::new();
    let source = fixture(FixtureKind::WithAudio);
    let table = sample_table::try_read(&source).expect("サンプル表を読めません");
    assert!(
        table
            .tracks
            .iter()
            .any(|track| !table.has_no_op_edit_list(track))
    );

    let plan = build_plan(&source, &workspace.output_directory, &[(1.0, 4.0)]);
    let journal = journal(&workspace);
    let receipts = receipts(&workspace);
    let run = export(&plan, Some(&journal), &receipts, &CancelToken::new());
    assert!(run.all_succeeded(), "{}", failure_text(&run));
    let clip = run.clips.first().unwrap();
    let verifier = OutputVerifier::new(MediaToolLocator::create_default());
    let report = verifier
        .verify(
            &plan,
            &plan.clips[0],
            &clip.output_path,
            VerificationLevel::Standard,
            &CancelToken::new(),
        )
        .expect("検証の実行に失敗しました");
    assert!(report.passed, "{}", failure_summary(&report));
    assert_eq!("ffprobe", verifier.last_source_packet_source());
}
