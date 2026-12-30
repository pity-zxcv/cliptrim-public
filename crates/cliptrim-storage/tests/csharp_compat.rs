//! C# `ClipTrim.Storage` が書いたファイルを Rust で読み戻す／逆方向の突き合わせ。
//! `tools/StorageRoundtrip`（既存の ClipTrim.Storage を ProjectReference する小さな
//! exe）を呼ぶ。C# 側のソースは変更しない。exe が無い環境ではスキップする。

mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use cliptrim_core::learning::{
    BaseSignalAudio, BaseSignalHeader, BaseSignalVideo, BaseSignals,
    DateTimeOffset as SignalDateTime, SegmentGrid,
};
use cliptrim_core::{ClipRangeSnapshot, SourceIdentity, Timestamp};
use cliptrim_storage::domain::{EditingSessionState, OutputReceipt, VerificationLevel};
use cliptrim_storage::dotnet_time::{DateTimeOffset, parse_o};
use cliptrim_storage::feature_store::FeatureStore;
use cliptrim_storage::journal::{ExportJournal, ExportJournalEntry};
use cliptrim_storage::learning_domain::{LearningExample, LearningRange};
use cliptrim_storage::learning_store::LearningExampleStore;
use cliptrim_storage::model::{
    DecoderParameters, EvaluationMetrics, PositionAnchor, TrainedModel, TrainedModelKind,
};
use cliptrim_storage::model_store::ModelStore;
use cliptrim_storage::paths::ClipTrimPaths;
use cliptrim_storage::receipts::OutputReceiptStore;
use cliptrim_storage::session::SessionStore;
use cliptrim_storage::settings::{AppSettingsStore, DEFAULT_PREVIEW_VOLUME};

const SHA: &str = "a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2";
const SOURCE_PATH: &str = "D:\\録画\\Replay 2026-11-07.mp4";
const RANGE_ID: &str = "12345678-90ab-cdef-1234-567890abcdef";
const MODEL_ID: &str = "model-20261107120000";
const EXCLUSION_KEY: &str = "D:\\録画\\old.mp4|123456|2026-01-01T00:00:00";

fn dto(text: &str) -> DateTimeOffset {
    parse_o(Some(text)).unwrap()
}

fn roundtrip_exe() -> Option<PathBuf> {
    // 実行時の CARGO_MANIFEST_DIR を優先する（共有 target では env! が別 worktree のパスになりうる）。
    let root = std::env::var_os("CARGO_MANIFEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")))
        .join("../..");
    for config in ["Debug", "Release"] {
        let exe = root
            .join("tools/StorageRoundtrip/bin")
            .join(config)
            .join("net10.0/storage-roundtrip.exe");
        if exe.exists() {
            return Some(exe);
        }
    }
    None
}

fn run_harness(mode: &str, data_dir: &Path, exe: &Path) -> Output {
    Command::new(exe)
        .arg(mode)
        .arg(data_dir)
        .output()
        .expect("storage-roundtrip の起動に失敗")
}

fn fixture_signals() -> BaseSignals {
    let grid = SegmentGrid::new(&[15_360], 0, 30_720);
    let header = BaseSignalHeader {
        video_time_base_numerator: 1,
        video_time_base_denominator: 15_360,
        video_end_pts: 30_720,
        file_name: "Replay 2026-11-07.mp4".into(),
        directory: "D:\\録画".into(),
        width: 1920,
        height: 1080,
        frame_rate_numerator: 30,
        frame_rate_denominator: 1,
        captured_at: SignalDateTime::parse("2026-11-07T15:30:00.0000000+09:00").unwrap(),
    };
    let video = BaseSignalVideo {
        segment_count: 2,
        total_bytes: vec![1000, 2000],
        key_frame_bytes: vec![100, 200],
        max_frame_bytes: vec![50, 60],
        frame_count: vec![60, 60],
    };
    let audio = vec![BaseSignalAudio {
        segment_count: 2,
        packet_bytes: vec![500, 600],
        frame_start_pts: vec![0, 768],
        frame_length_pts: 768,
        rms_db: vec![-20.0, -18.0],
        peak: vec![0.5, 0.6],
        zero_crossing_rate: vec![0.1, 0.2],
        band_energy_db: vec![
            -30.0, -25.0, -20.0, -15.0, -10.0, -5.0, -31.0, -26.0, -21.0, -16.0, -11.0, -6.0,
        ],
        spectral_flux: vec![0.01, 0.02],
    }];
    BaseSignals::new(grid, header, video, audio).unwrap()
}

fn fixture_model() -> TrainedModel {
    let metrics = EvaluationMetrics {
        clip_recall: 0.9,
        clip_precision: 0.8,
        second_coverage: 0.85,
        boundary_error_median_segments: 0.0,
        unchanged_rate: 0.95,
        recording_count: 10,
        true_positive: 9,
        false_negative: 1,
        false_positive: 2,
        f2: 0.88,
    };
    TrainedModel {
        model_id: MODEL_ID.into(),
        created_at: dto("2026-11-07T12:00:00.0000000+09:00"),
        kind: TrainedModelKind::PositionPrior,
        feature_schema_version: BaseSignals::FEATURE_SCHEMA_VERSION,
        column_count: 99,
        anchor: PositionAnchor::FromEnd,
        example_count: 2,
        source_sha256: vec![SHA.into()],
        mean: vec![0.0; 99],
        scale: vec![1.0; 99],
        weights: vec![],
        initial_logit: 0.0,
        learning_rate: 0.0,
        nodes: vec![],
        tree_roots: vec![],
        tree_weights: vec![],
        calibration_a: 1.0,
        calibration_b: 0.0,
        decoder: DecoderParameters {
            on_penalty: 2.0,
            off_penalty: 1.0,
            keep_weight: 2.0,
            keep_threshold: 0.5,
            minimum_length_seconds: 1.5,
            maximum_clip_count: 3,
            merge_gap_seconds: 0.7,
        },
        metrics,
        baseline_metrics: metrics,
        reasons: vec!["いつもの位置: 末尾".into()],
    }
}

/// C# が書いた全ファイルを Rust で読み戻す。
#[test]
fn csharp_writes_rust_reads() {
    let Some(exe) = roundtrip_exe() else {
        eprintln!(
            "storage-roundtrip.exe が無いのでスキップ（tools/StorageRoundtrip をビルドして実行）"
        );
        return;
    };

    let root = common::TempRoot::new("compat");
    let data = root.join("appdata");
    let output = run_harness("write", &data, &exe);
    assert!(
        output.status.success(),
        "C# 書き込み失敗: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let paths = ClipTrimPaths::from_root(&data);

    // settings.json：C# は PreviewVolume/PreviewMuted を書かない → Rust は既定値を返す
    let settings = AppSettingsStore::new(paths.clone());
    assert_eq!(
        Some("D:\\出力 先 🎬".to_string()),
        settings.last_output_directory()
    );
    assert_eq!(90, settings.keep_last_seconds());
    assert!(settings.level_one_notice_shown());
    assert!((settings.preview_volume() - DEFAULT_PREVIEW_VOLUME).abs() < 1e-9);
    assert!(!settings.preview_muted());

    // sessions/<sha256>.json
    let sessions = SessionStore::new(paths.clone()).unwrap();
    let state = sessions
        .try_load(SOURCE_PATH)
        .expect("C# の session を読めない");
    assert_eq!(1234567890123i64, state.playhead_pts);
    assert!((state.zoom - 2.5).abs() < 1e-9);
    assert_eq!(Some("クリップ名".to_string()), state.clips[0].name);
    assert_eq!(Some("128".to_string()), state.clips[0].end_pts);
    assert_eq!("VOL1234", state.source.volume_serial);

    // receipts/<range>.json
    let range_id = uuid::Uuid::parse_str(RANGE_ID).unwrap();
    let receipts = OutputReceiptStore::new(paths.clone()).unwrap();
    let receipt = receipts
        .try_load("plan-roundtrip", range_id)
        .expect("C# の receipt を読めない");
    assert_eq!(153920473i64, receipt.size);
    assert_eq!(VerificationLevel::Strong, receipt.verified_level);
    assert_eq!(7, receipt.edit_revision);

    // learning/examples + exclusions.json
    let examples = LearningExampleStore::new(paths.clone()).unwrap();
    let example = examples
        .try_load(SHA)
        .expect("C# の learning example を読めない");
    assert_eq!(320000i64, example.kept_ranges[0].end_pts);
    assert_eq!("profile-x", example.profile_key);
    assert!(examples.is_source_excluded(EXCLUSION_KEY));

    // learning/features/<sha>.json + .f32
    let features = FeatureStore::new(paths.clone()).unwrap();
    let signals = features.try_load(SHA).expect("C# の features を読めない");
    assert_eq!(2, signals.segment_count());
    assert_eq!(1, signals.audio.len());
    assert_eq!(1920, signals.header.width);

    // learning/models + generations.json
    let models = ModelStore::new(paths.clone()).unwrap();
    let model = models.try_load(MODEL_ID).expect("C# の model を読めない");
    assert_eq!(TrainedModelKind::PositionPrior, model.kind);
    assert_eq!(99, model.column_count);
    assert_eq!(Some(MODEL_ID.to_string()), models.current_model_id());

    // partials/journal.json
    let journal = ExportJournal::new(paths.clone(), None).unwrap();
    let entries = journal.load();
    assert_eq!(1, entries.len());
    assert_eq!(
        Some("D:\\出力\\Replay_clip01.cliptrim-partial-deadbeef.mp4"),
        entries[0].partial_path.as_deref()
    );
    assert_eq!("Replay_clip01.mp4", entries[0].desired_file_name);
}

/// Rust が書いた全ファイルを C# で読み戻す。
#[test]
fn rust_writes_csharp_reads() {
    let Some(exe) = roundtrip_exe() else {
        eprintln!(
            "storage-roundtrip.exe が無いのでスキップ（tools/StorageRoundtrip をビルドして実行）"
        );
        return;
    };

    let root = common::TempRoot::new("compat-rev");
    let data = root.join("appdata");
    let paths = ClipTrimPaths::from_root(&data);
    paths.ensure_directories().unwrap();

    // settings.json：Rust だけが書く PreviewVolume/PreviewMuted も含める
    // （C# は未知キーを無視して読めることを確認する）
    let settings = AppSettingsStore::new(paths.clone());
    settings.set_last_output_directory(Some("D:\\出力 先 🎬"));
    settings.set_keep_last_seconds(90);
    settings.set_level_one_notice_shown(true);
    settings.set_preview_volume(0.65);
    settings.set_preview_muted(true);
    settings.save();

    // sessions/<sha256>.json
    let identity = SourceIdentity::new(
        SOURCE_PATH,
        "VOL1234",
        "FILE0001",
        4096,
        Timestamp::from_utc_ticks(dto("2026-11-07T15:00:00.0000000+09:00").utc_ticks()),
        Timestamp::from_utc_ticks(dto("2026-11-07T15:01:00.0000000+09:00").utc_ticks()),
        "",
    );
    let clip = ClipRangeSnapshot {
        id: "abcdef01-2345-6789-abcd-ef0123456789".into(),
        name: Some("クリップ名".into()),
        requested_in_pts: Some("0".into()),
        requested_out_pts: Some("128".into()),
        start_pts: Some("0".into()),
        end_pts: Some("128".into()),
        origin: None,
        suggestion_id: None,
        review: None,
    };
    let state = EditingSessionState {
        source_path: SOURCE_PATH.into(),
        source: identity,
        clips: vec![clip],
        target_clip_id: uuid::Uuid::parse_str("00000000-0000-0000-0000-000000000001").ok(),
        playhead_pts: 1234567890123,
        zoom: 2.5,
        saved_at: dto("2026-11-07T15:15:43.0000000+09:00"),
        schema_version: 1,
    };
    let sessions = SessionStore::new(paths.clone()).unwrap();
    sessions.save_now(&state).unwrap();

    // receipts/<range>.json
    let range_id = uuid::Uuid::parse_str(RANGE_ID).unwrap();
    let receipt = OutputReceipt {
        range_id,
        output_path: "D:\\出力\\Replay_clip01.mp4".into(),
        volume_serial: "VOL5678".into(),
        file_id: "FILE0002".into(),
        sha256: "f".repeat(64),
        size: 153920473,
        plan_id: "plan-roundtrip".into(),
        edit_revision: 7,
        committed_at: dto("2026-11-07T15:20:00.0000000+09:00"),
        verified_level: VerificationLevel::Strong,
        verified: true,
        source_sha256: "e".repeat(64),
    };
    let receipts = OutputReceiptStore::new(paths.clone()).unwrap();
    receipts.save(&receipt).unwrap();

    // learning/examples + exclusions.json
    let examples = LearningExampleStore::new(paths.clone()).unwrap();
    let example = LearningExample {
        source_sha256: SHA.into(),
        file_name: "Replay 2026-11-07.mp4".into(),
        directory: "D:\\録画".into(),
        profile_key: "profile-x".into(),
        feature_schema_version: BaseSignals::FEATURE_SCHEMA_VERSION,
        kept_ranges: vec![LearningRange::new(144000, 320000)],
        commits: vec![],
        excluded_from_training: false,
        first_recorded_at: dto("2026-11-07T16:00:00.0000000+09:00"),
        updated_at: dto("2026-11-07T16:05:00.0000000+09:00"),
    };
    examples.save(&example).unwrap();
    examples.set_source_excluded(EXCLUSION_KEY, true);

    // learning/features/<sha>.json + .f32
    let features = FeatureStore::new(paths.clone()).unwrap();
    features.save(SHA, &fixture_signals()).unwrap();

    // learning/models + generations.json
    let models = ModelStore::new(paths.clone()).unwrap();
    models.save(&fixture_model()).unwrap();
    models.append_generation(MODEL_ID).unwrap();

    // partials/journal.json
    let journal = ExportJournal::new(paths.clone(), None).unwrap();
    journal
        .add(ExportJournalEntry {
            plan_id: "plan-roundtrip".into(),
            range_id: RANGE_ID.into(),
            output_directory: "D:\\出力".into(),
            partial_path: Some("D:\\出力\\Replay_clip01.cliptrim-partial-deadbeef.mp4".into()),
            desired_file_name: "Replay_clip01.mp4".into(),
            volume_serial: "VOL5678".into(),
            file_id: "FILE0003".into(),
            size_at_begin: 512,
            created_at: "2026-11-07T15:25:00.0000000+09:00".into(),
        })
        .unwrap();

    let output = run_harness("read", &data, &exe);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "C# 読み取りに失敗:\n{}\n{}",
        stdout,
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!stdout.contains("FAIL"), "C# 側チェック失敗:\n{stdout}");
}
