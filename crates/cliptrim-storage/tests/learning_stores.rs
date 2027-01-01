//! `LearningExampleStoreTests`・`FeatureStoreTests`・`ModelStoreTests` の Rust 移植（1:1）。
//! 学習は fail-open: 壊れた 1 件で全体を止めない（I5）。

mod common;

use cliptrim_core::learning::{
    BaseSignalAudio, BaseSignalHeader, BaseSignalVideo, BaseSignals,
    DateTimeOffset as SignalDateTime, SegmentGrid,
};
use cliptrim_storage::dotnet_time::DateTimeOffset;
use cliptrim_storage::feature_store::FeatureStore;
use cliptrim_storage::learning_domain::{
    ExclusionReason, LearningExample, LearningProfile, LearningRange,
};
use cliptrim_storage::learning_metrics_store::{
    EndpointCorrection, LearningMetricEligibility, LearningMetricEntry, LearningMetricsStore,
};
use cliptrim_storage::learning_store::LearningExampleStore;
use cliptrim_storage::model::{
    DecoderParameters, EvaluationMetrics, PositionAnchor, TrainedModel, TrainedModelKind,
};
use cliptrim_storage::model_store::{self, ModelStore};
use cliptrim_storage::paths::ClipTrimPaths;
use common::TempRoot;

fn sha(fill: char) -> String {
    fill.to_string().repeat(64)
}

fn signals(segments: i32, audio_tracks: usize) -> BaseSignals {
    let boundaries: Vec<i64> = (1..segments).map(|i| i as i64 * 16_000).collect();
    let grid = SegmentGrid::new(&boundaries, 0, segments as i64 * 16_000);
    let video = BaseSignalVideo {
        segment_count: segments as usize,
        total_bytes: (0..segments).map(|i| 1000 + i as i64).collect(),
        key_frame_bytes: (0..segments).map(|i| 100 * i as i64).collect(),
        max_frame_bytes: (0..segments).map(|i| 500 + i).collect(),
        frame_count: (0..segments).map(|_| 250).collect(),
    };
    let audio: Vec<BaseSignalAudio> = (0..audio_tracks)
        .map(|_| {
            let frames = 8;
            BaseSignalAudio {
                segment_count: segments as usize,
                packet_bytes: (0..segments).map(|i| 400 + i as i64).collect(),
                frame_start_pts: (0..frames).map(|i| i as i64 * 768).collect(),
                frame_length_pts: 768,
                rms_db: (0..frames).map(|i| -30f32 + i as f32).collect(),
                peak: (0..frames).map(|i| 0.1f32 * i as f32).collect(),
                zero_crossing_rate: (0..frames).map(|_| 0.05f32).collect(),
                band_energy_db: (0..frames as usize * BaseSignalAudio::BAND_COUNT)
                    .map(|i| -40f32 + (i % 7) as f32)
                    .collect(),
                spectral_flux: (0..frames).map(|i| 0.01f32 * i as f32).collect(),
            }
        })
        .collect();
    let header = BaseSignalHeader {
        video_time_base_numerator: 1,
        video_time_base_denominator: 15_360,
        video_end_pts: segments as i64 * 16_000,
        file_name: "Replay.mp4".into(),
        directory: "D:\\obs".into(),
        width: 2560,
        height: 1440,
        frame_rate_numerator: 240,
        frame_rate_denominator: 1,
        captured_at: SignalDateTime::from_unix_ms_utc(1_762_536_943_000),
    };
    BaseSignals::new(grid, header, video, audio).unwrap()
}

fn example(sha256: &str, name: &str) -> LearningExample {
    LearningExample {
        seconds_per_tick: None,
        source_sha256: sha256.into(),
        file_name: name.into(),
        directory: "D:\\obs".into(),
        profile_key: "D:\\obs|Replay *".into(),
        feature_schema_version: BaseSignals::FEATURE_SCHEMA_VERSION,
        kept_ranges: vec![LearningRange::new(144_000, 320_000)],
        commits: Vec::new(),
        excluded_from_training: false,
        first_recorded_at: DateTimeOffset::from_unix_ms_utc(1_762_536_943_000),
        updated_at: DateTimeOffset::from_unix_ms_utc(1_762_968_000_000),
    }
}

fn make_paths(root: &TempRoot) -> ClipTrimPaths {
    let paths = ClipTrimPaths::from_root(root.path());
    paths.ensure_directories().unwrap();
    paths
}

// ---------- LearningExampleStoreTests ----------

#[test]
fn 保存した学習例を読み戻せる() {
    let root = TempRoot::new("learn");
    let store = LearningExampleStore::new(make_paths(&root)).unwrap();
    let e = example(&sha('a'), "Replay 2026-11-07 15-13-25.mp4");

    store.save(&e).unwrap();
    let loaded = store.try_load(&sha('a')).unwrap();

    assert_eq!(e.source_sha256, loaded.source_sha256);
    assert_eq!(e.file_name, loaded.file_name);
    assert_eq!(e.profile_key, loaded.profile_key);
    assert_eq!(1, loaded.kept_ranges.len());
    assert_eq!(144_000, loaded.kept_ranges[0].start_pts);
    assert_eq!(320_000, loaded.kept_ranges[0].end_pts);
    assert_eq!(
        BaseSignals::FEATURE_SCHEMA_VERSION,
        loaded.feature_schema_version
    );
    assert!(!loaded.excluded_from_training);
}

#[test]
fn 範囲の和集合が増える() {
    let root = TempRoot::new("learn");
    let store = LearningExampleStore::new(make_paths(&root)).unwrap();
    let key = sha('b');
    store.save(&example(&key, "Replay.mp4")).unwrap();

    store
        .update(&key, &|current| {
            Some(
                current
                    .unwrap()
                    .with_range(LearningRange::new(600_000, 700_000)),
            )
        })
        .unwrap();

    let loaded = store.try_load(&key).unwrap();
    assert_eq!(2, loaded.kept_ranges.len());
    assert!(loaded.kept_ranges.iter().any(|r| r.start_pts == 144_000));
    assert!(loaded.kept_ranges.iter().any(|r| r.start_pts == 600_000));
}

#[test]
fn 重なった範囲は結合される() {
    let root = TempRoot::new("learn");
    let store = LearningExampleStore::new(make_paths(&root)).unwrap();
    let key = sha('c');
    store.save(&example(&key, "Replay.mp4")).unwrap();

    store
        .update(&key, &|current| {
            Some(
                current
                    .unwrap()
                    .with_range(LearningRange::new(200_000, 400_000)),
            )
        })
        .unwrap();

    let loaded = store.try_load(&key).unwrap();
    assert_eq!(1, loaded.kept_ranges.len());
    assert_eq!(144_000, loaded.kept_ranges[0].start_pts);
    assert_eq!(400_000, loaded.kept_ranges[0].end_pts);
}

#[test]
fn 学習例が無ければnoneを返す() {
    let root = TempRoot::new("learn");
    let store = LearningExampleStore::new(make_paths(&root)).unwrap();

    assert!(store.try_load(&sha('d')).is_none());
    assert!(store.load_all().is_empty());
}

#[test]
fn 一覧に全件出る() {
    let root = TempRoot::new("learn");
    let store = LearningExampleStore::new(make_paths(&root)).unwrap();
    store.save(&example(&sha('1'), "a.mp4")).unwrap();
    store.save(&example(&sha('2'), "b.mp4")).unwrap();

    assert_eq!(2, store.load_all().len());
}

#[test]
fn 壊れたファイルは1件だけ無視して残りの学習を続ける() {
    let root = TempRoot::new("learn");
    let paths = make_paths(&root);
    let store = LearningExampleStore::new(paths.clone()).unwrap();
    store.save(&example(&sha('e'), "a.mp4")).unwrap();
    store.save(&example(&sha('f'), "b.mp4")).unwrap();

    let broken = paths
        .examples_directory()
        .join(format!("{}.json", sha('9')));
    std::fs::write(&broken, "{ this is not json").unwrap();

    let loaded = store.load_all();
    assert_eq!(2, loaded.len());
    assert!(loaded.iter().all(|e| e.source_sha256 != sha('9')));
    assert!(broken.exists(), "壊れたファイルは消さない");
}

#[test]
fn 空のshaでは保存しない() {
    let root = TempRoot::new("learn");
    let store = LearningExampleStore::new(make_paths(&root)).unwrap();

    assert!(store.save(&example("", "a.mp4")).is_err());
    assert!(store.get_path("").is_none());
    assert!(store.get_path("abc").is_none());
}

#[test]
fn shaの大小を問わず同じファイルを使う() {
    let root = TempRoot::new("learn");
    let store = LearningExampleStore::new(make_paths(&root)).unwrap();
    let lower = sha('a');
    let upper = lower.to_uppercase();

    store.save(&example(&lower, "Replay.mp4")).unwrap();

    assert!(store.try_load(&upper).is_some());
    assert!(store.get_path(&lower).is_some());
    assert_eq!(store.get_path(&lower), store.get_path(&upper));
}

#[test]
fn 削除できる() {
    let root = TempRoot::new("learn");
    let store = LearningExampleStore::new(make_paths(&root)).unwrap();
    let key = sha('7');
    store.save(&example(&key, "Replay.mp4")).unwrap();

    assert!(store.delete(&key));
    assert!(store.try_load(&key).is_none());
    assert!(!store.delete(&key), "2 回目は false");
}

#[test]
fn 除外の設定が保存される() {
    let root = TempRoot::new("learn");
    let store = LearningExampleStore::new(make_paths(&root)).unwrap();
    let key = sha('8');
    let mut e = example(&key, "Replay.mp4");
    e.excluded_from_training = true;
    store.save(&e).unwrap();

    let loaded = store.try_load(&key).unwrap();
    assert!(loaded.excluded_from_training);
    assert!(!loaded.is_trainable(), "除外された例は学習に使わない");
}

#[test]
fn 学習に使えない例は一覧から外れないが学習対象にならない() {
    let root = TempRoot::new("learn");
    let store = LearningExampleStore::new(make_paths(&root)).unwrap();
    let mut empty = example(&sha('0'), "Replay.mp4");
    empty.kept_ranges = Vec::new();
    store.save(&empty).unwrap();

    let loaded = store.try_load(&sha('0')).unwrap();
    assert!(!loaded.is_trainable());
}

#[test]
fn プロファイルキーは録画の種類ごとにまとまる() {
    for file_name in [
        "Replay 2026-11-07 15-13-25.mp4",
        "Replay 2026-11-08 09-00-00.mp4",
    ] {
        let key = LearningProfile::create_key(Some("D:\\obs"), Some(file_name));
        assert_eq!("D:\\obs|Replay *-*-* *-*-*", key);
    }
}

#[test]
fn 同じ種類の録画は同じプロファイルになる() {
    let first =
        LearningProfile::create_key(Some("D:\\obs"), Some("Replay 2026-11-07 15-13-25.mp4"));
    let second =
        LearningProfile::create_key(Some("D:\\obs"), Some("Replay 2026-12-31 23-59-59.mp4"));
    assert_eq!(first, second);
}

#[test]
fn 名前の種類が違えばプロファイルも違う() {
    let replay =
        LearningProfile::create_key(Some("D:\\obs"), Some("Replay 2026-11-07 15-13-25.mp4"));
    let other =
        LearningProfile::create_key(Some("D:\\obs"), Some("Capture 2026-11-07 15-13-25.mp4"));
    assert_ne!(replay, other);
}

#[test]
fn プロファイルキーはフォルダーが違えば分かれる() {
    let first =
        LearningProfile::create_key(Some("D:\\obs"), Some("Replay 2026-11-07 15-13-25.mp4"));
    let second =
        LearningProfile::create_key(Some("E:\\obs"), Some("Replay 2026-11-07 15-13-25.mp4"));
    assert_ne!(first, second);
}

#[test]
fn 除外理由は手動と複数範囲を区別できる() {
    // v3 の規則（範囲が 2 つ以上の保存は学習例を作らない）を recorder が使えるよう、
    // 手動除外と複数範囲を別の理由で記録する。
    let root = TempRoot::new("learn");
    let store = LearningExampleStore::new(make_paths(&root)).unwrap();

    store.set_source_excluded_reason("key-manual", Some(ExclusionReason::Manual));
    store.set_source_excluded_reason("key-multi", Some(ExclusionReason::MultipleRanges));

    assert_eq!(
        Some(ExclusionReason::Manual),
        store.exclusion_reason("key-manual")
    );
    assert_eq!(
        Some(ExclusionReason::MultipleRanges),
        store.exclusion_reason("key-multi")
    );
    assert!(store.is_source_excluded("key-manual"));
    assert!(store.is_source_excluded("key-multi"));
}

// ---------- FeatureStoreTests ----------

#[test]
fn 保存した信号を読み戻せる() {
    let root = TempRoot::new("feature");
    let store = FeatureStore::new(make_paths(&root)).unwrap();
    let key = sha('a');
    let s = signals(4, 1);

    store.save(&key, &s).unwrap();
    let loaded = store.try_load(&key).unwrap();

    assert_eq!(s.segment_count(), loaded.segment_count());
    assert_eq!(s.grid.points(), loaded.grid.points());
    assert_eq!(s.header.file_name, loaded.header.file_name);
    assert_eq!(s.header.width, loaded.header.width);
    assert_eq!(1, loaded.audio.len());
}

#[test]
fn 音声トラック数も保たれる() {
    let root = TempRoot::new("feature");
    let store = FeatureStore::new(make_paths(&root)).unwrap();
    let key = sha('b');
    store.save(&key, &signals(4, 3)).unwrap();

    assert_eq!(3, store.try_load(&key).unwrap().audio.len());
}

#[test]
fn 音声が無い録画も往復できる() {
    let root = TempRoot::new("feature");
    let store = FeatureStore::new(make_paths(&root)).unwrap();
    let key = sha('c');
    store.save(&key, &signals(4, 0)).unwrap();

    let loaded = store.try_load(&key).unwrap();
    assert!(loaded.audio.is_empty());
}

#[test]
fn 存在確認はメタと本体の両方を見る() {
    let root = TempRoot::new("feature");
    let paths = make_paths(&root);
    let store = FeatureStore::new(paths.clone()).unwrap();
    let key = sha('d');
    assert!(!store.exists(&key));

    store.save(&key, &signals(4, 1)).unwrap();
    assert!(store.exists(&key));

    // 本体（.f32）だけ消しても「無い」と判定する。
    std::fs::remove_file(FeatureStore::array_path_of(&paths, &key)).unwrap();
    assert!(!store.exists(&key));
    assert!(store.try_load(&key).is_none());
}

#[test]
fn 壊れたメタは無視する() {
    let root = TempRoot::new("feature");
    let paths = make_paths(&root);
    let store = FeatureStore::new(paths.clone()).unwrap();
    let key = sha('e');
    store.save(&key, &signals(4, 1)).unwrap();

    let meta = FeatureStore::meta_path_of(&paths, &key);
    std::fs::write(&meta, "{ not json").unwrap();

    assert!(store.try_load(&key).is_none());
    assert!(meta.exists());
}

#[test]
fn 本体の大きさが合わなければ無視する() {
    let root = TempRoot::new("feature");
    let paths = make_paths(&root);
    let store = FeatureStore::new(paths.clone()).unwrap();
    let key = sha('f');
    store.save(&key, &signals(4, 1)).unwrap();

    let array = FeatureStore::array_path_of(&paths, &key);
    let bytes = std::fs::read(&array).unwrap();
    std::fs::write(&array, &bytes[..bytes.len() / 2]).unwrap();

    assert!(store.try_load(&key).is_none());
}

#[test]
fn countsの並びが足りないメタは無視する() {
    let root = TempRoot::new("feature");
    let paths = make_paths(&root);
    let store = FeatureStore::new(paths.clone()).unwrap();
    let key = sha('7');
    store.save(&key, &signals(4, 1)).unwrap();

    let meta = FeatureStore::meta_path_of(&paths, &key);
    let mut json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&meta).unwrap()).unwrap();
    let counts = json
        .get_mut("Counts")
        .and_then(serde_json::Value::as_array_mut)
        .unwrap();
    let last = counts.pop().unwrap().as_i64().unwrap();
    counts[0] = serde_json::Value::from(counts[0].as_i64().unwrap() + last);
    std::fs::write(&meta, serde_json::to_string(&json).unwrap()).unwrap();

    assert!(store.try_load(&key).is_none());
}

#[test]
fn 無いものはnoneを返す() {
    let root = TempRoot::new("feature");
    let store = FeatureStore::new(make_paths(&root)).unwrap();

    assert!(store.try_load(&sha('0')).is_none());
    assert!(!store.exists(&sha('0')));
    assert_eq!(0, store.get_total_bytes());
}

#[test]
fn 不正なshaでは保存しない() {
    let root = TempRoot::new("feature");
    let store = FeatureStore::new(make_paths(&root)).unwrap();

    assert!(store.save("", &signals(4, 1)).is_err());
    assert!(store.get_meta_path("abc").is_none());
}

#[test]
fn feature_削除できる() {
    let root = TempRoot::new("feature");
    let store = FeatureStore::new(make_paths(&root)).unwrap();
    let key = sha('1');
    store.save(&key, &signals(4, 1)).unwrap();

    assert!(store.delete(&key));
    assert!(!store.exists(&key));
    assert!(!store.delete(&key));
}

#[test]
fn 合計バイト数が増える() {
    let root = TempRoot::new("feature");
    let store = FeatureStore::new(make_paths(&root)).unwrap();

    let before = store.get_total_bytes();
    store.save(&sha('2'), &signals(4, 1)).unwrap();

    assert!(store.get_total_bytes() > before);
}

#[test]
fn 同じshaで保存し直すと置き換わる() {
    let root = TempRoot::new("feature");
    let store = FeatureStore::new(make_paths(&root)).unwrap();
    let key = sha('3');
    store.save(&key, &signals(4, 1)).unwrap();
    let first = store.get_total_bytes();

    store.save(&key, &signals(4, 1)).unwrap();
    let second = store.get_total_bytes();

    assert_eq!(first, second);
    assert!(store.try_load(&key).is_some());
}

// ---------- ModelStoreTests ----------

fn model(id: &str, recall: f64) -> TrainedModel {
    TrainedModel {
        model_id: id.into(),
        created_at: DateTimeOffset::from_unix_ms_utc(1_762_968_000_000),
        kind: TrainedModelKind::PositionPrior,
        feature_schema_version: BaseSignals::FEATURE_SCHEMA_VERSION,
        column_count: 99,
        anchor: PositionAnchor::FromEnd,
        example_count: 12,
        source_sha256: vec![sha('a')],
        mean: vec![0.0; 98],
        scale: vec![1.0; 98],
        weights: Vec::new(),
        initial_logit: 0.0,
        learning_rate: 0.0,
        nodes: Vec::new(),
        tree_roots: Vec::new(),
        tree_weights: Vec::new(),
        calibration_a: 1.0,
        calibration_b: 0.0,
        decoder: DecoderParameters::default(),
        metrics: EvaluationMetrics {
            clip_recall: recall,
            ..EvaluationMetrics::empty()
        },
        baseline_metrics: EvaluationMetrics::empty(),
        reasons: vec!["いつもの位置: 終わりの 35 秒前 〜 5 秒前".into()],
    }
}

#[test]
fn 保存したモデルを読み戻せる() {
    let root = TempRoot::new("model");
    let store = ModelStore::new(make_paths(&root)).unwrap();
    let m = model("model-20261112120000", 0.9);

    store.save(&m).unwrap();
    let loaded = store.try_load("model-20261112120000").unwrap();

    assert_eq!(m.model_id, loaded.model_id);
    assert_eq!(m.kind, loaded.kind);
    assert_eq!(m.anchor, loaded.anchor);
    assert_eq!(m.example_count, loaded.example_count);
    assert!((m.metrics.clip_recall - loaded.metrics.clip_recall).abs() < 1e-9);
    assert_eq!(m.reasons, loaded.reasons);
    assert!(loaded.is_valid());
}

#[test]
fn 無いモデルはnoneを返す() {
    let root = TempRoot::new("model");
    let store = ModelStore::new(make_paths(&root)).unwrap();
    assert!(store.try_load("model-nothing").is_none());
}

#[test]
fn 壊れたモデルは無視する() {
    let root = TempRoot::new("model");
    let store = ModelStore::new(make_paths(&root)).unwrap();
    store.save(&model("model-20261112120000", 0.9)).unwrap();
    let path = store.get_path("model-20261112120000").unwrap();
    std::fs::write(&path, "{ not json").unwrap();

    assert!(store.try_load("model-20261112120000").is_none());
    assert!(path.exists());
}

#[test]
fn 版が違うモデルは使わない() {
    let root = TempRoot::new("model");
    let store = ModelStore::new(make_paths(&root)).unwrap();
    let mut m = model("model-20261112120000", 0.9);
    m.feature_schema_version = BaseSignals::FEATURE_SCHEMA_VERSION + 1;
    store.save(&m).unwrap();

    let loaded = store.try_load("model-20261112120000").unwrap();
    assert!(!loaded.is_valid(), "版が合わないモデルは提案に使わない");
}

#[test]
fn パストラバーサルのidは拒否する() {
    let root = TempRoot::new("model");
    let store = ModelStore::new(make_paths(&root)).unwrap();

    assert!(!model_store::is_safe_model_id(Some("../etc/passwd")));
    assert!(!model_store::is_safe_model_id(Some("..")));
    assert!(!model_store::is_safe_model_id(Some("a/b")));
    assert!(!model_store::is_safe_model_id(Some("")));
    assert!(model_store::is_safe_model_id(Some("model-20261112120000")));

    assert!(store.append_generation("../evil").is_err());
    assert!(store.get_path("../evil").is_none());
}

#[test]
fn 採用すると世代の鎖に積まれる() {
    let root = TempRoot::new("model");
    let store = ModelStore::new(make_paths(&root)).unwrap();
    store.append_generation("model-1").unwrap();
    store.append_generation("model-2").unwrap();

    assert_eq!(vec!["model-1", "model-2"], store.generations());
    assert_eq!(Some("model-2".to_string()), store.current_model_id());
}

#[test]
fn 同じidを二度積んでも重複しない() {
    let root = TempRoot::new("model");
    let store = ModelStore::new(make_paths(&root)).unwrap();
    store.append_generation("model-1").unwrap();
    store.append_generation("model-2").unwrap();
    store.append_generation("model-2").unwrap();

    assert_eq!(vec!["model-1", "model-2"], store.generations());
}

#[test]
fn 巻き戻すと1つ前のモデルになる() {
    let root = TempRoot::new("model");
    let store = ModelStore::new(make_paths(&root)).unwrap();
    store.append_generation("model-1").unwrap();
    store.append_generation("model-2").unwrap();

    let model_id = store.try_rollback();

    assert_eq!(Some("model-1".to_string()), model_id);
    assert_eq!(Some("model-1".to_string()), store.current_model_id());
}

#[test]
fn 戻せるモデルが無ければnoneを返す() {
    let root = TempRoot::new("model");
    let store = ModelStore::new(make_paths(&root)).unwrap();
    store.append_generation("model-1").unwrap();

    assert!(store.try_rollback().is_none());
    assert_eq!(Some("model-1".to_string()), store.current_model_id());
}

#[test]
fn 古いモデルは指定した世代だけ残して消える() {
    let root = TempRoot::new("model");
    let store = ModelStore::new(make_paths(&root)).unwrap();
    for i in 1..=5 {
        store.append_generation(&format!("model-{i}")).unwrap();
    }

    store.prune(2);

    assert_eq!(vec!["model-4", "model-5"], store.generations());
    assert!(store.try_load("model-1").is_none());
}

#[test]
fn 全消去でモデルも鎖も消える() {
    let root = TempRoot::new("model");
    let store = ModelStore::new(make_paths(&root)).unwrap();
    store.save(&model("model-20261112120000", 0.9)).unwrap();
    store.append_generation("model-20261112120000").unwrap();

    store.forget_all();

    assert!(store.generations().is_empty());
    assert!(store.current_model_id().is_none());
    assert!(store.try_load("model-20261112120000").is_none());
}

#[test]
fn 壊れた鎖は空として扱う() {
    let root = TempRoot::new("model");
    let paths = make_paths(&root);
    let store = ModelStore::new(paths.clone()).unwrap();
    store.append_generation("model-1").unwrap();
    let path = paths
        .models_directory()
        .join(model_store::GENERATIONS_FILE_NAME);
    std::fs::write(&path, "{ broken").unwrap();

    assert!(store.generations().is_empty());
    assert!(store.current_model_id().is_none());

    store.append_generation("model-2").unwrap();
    assert_eq!(vec!["model-2"], store.generations());
}

#[test]
fn 手動除外の理由は複数範囲で上書きせず手動は複数範囲へ勝つ() {
    let root = TempRoot::new("learn");
    let store = LearningExampleStore::new(make_paths(&root)).unwrap();

    store.set_source_excluded_reason("key-manual", Some(ExclusionReason::Manual));
    store.set_source_excluded_reason("key-manual", Some(ExclusionReason::MultipleRanges));
    assert_eq!(
        Some(ExclusionReason::Manual),
        store.exclusion_reason("key-manual")
    );

    store.set_source_excluded_reason("key-multi", Some(ExclusionReason::MultipleRanges));
    store.set_source_excluded_reason("key-multi", Some(ExclusionReason::Manual));
    assert_eq!(
        Some(ExclusionReason::Manual),
        store.exclusion_reason("key-multi")
    );
}

fn metric_entry(plan_id: &str, unix_ms: i64) -> LearningMetricEntry {
    LearningMetricEntry {
        plan_id: plan_id.to_string(),
        recorded_at: DateTimeOffset::from_unix_ms_utc(unix_ms),
        suggestion_ranges: vec![LearningRange::new(100_000, 200_000)],
        final_ranges: vec![LearningRange::new(101_536, 200_768)],
        corrections: vec![EndpointCorrection {
            start_seconds: 0.1,
            end_seconds: 0.05,
        }],
        accepted_as_suggested: false,
        preset_used: Some(false),
        range_count: 1,
        eligibility: LearningMetricEligibility::Included,
        model_generation: Some("model-20261112120000".to_string()),
        restored: false,
    }
}

#[test]
fn 学習指標はjsonへ往復し同じ計画を重複させない() {
    let root = TempRoot::new("metrics");
    let store = LearningMetricsStore::new(make_paths(&root)).unwrap();
    let source_sha = sha('a');
    let entry = metric_entry("plan-1", 1_762_536_943_000);

    store
        .record("entity-key", &source_sha, "Replay.mp4", entry.clone())
        .unwrap();
    store
        .record("entity-key", &source_sha, "Replay.mp4", entry.clone())
        .unwrap();

    let record = store.try_load(&source_sha).expect("record");
    assert_eq!(record.source_key, "entity-key");
    assert_eq!(record.file_name, "Replay.mp4");
    assert_eq!(record.entries.len(), 1);
    let loaded = &record.entries[0];
    assert_eq!(loaded.plan_id, entry.plan_id);
    assert_eq!(loaded.suggestion_ranges, entry.suggestion_ranges);
    assert_eq!(loaded.final_ranges, entry.final_ranges);
    assert_eq!(loaded.corrections, entry.corrections);
    assert_eq!(loaded.preset_used, entry.preset_used);
    assert_eq!(loaded.range_count, 1);
    assert_eq!(loaded.eligibility, LearningMetricEligibility::Included);
    assert_eq!(loaded.model_generation, entry.model_generation);
}

#[test]
fn 壊れた学習指標は飛ばして他の記録を読む() {
    let root = TempRoot::new("metrics");
    let paths = make_paths(&root);
    let store = LearningMetricsStore::new(paths.clone()).unwrap();
    store
        .record("key", &sha('b'), "good.mp4", metric_entry("plan-good", 1))
        .unwrap();
    std::fs::write(paths.metrics_directory().join("broken.json"), "{ broken").unwrap();

    let records = store.load_all();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].source_sha256, sha('b'));
}

#[test]
fn 学習例の全消去では指標も消える() {
    let root = TempRoot::new("metrics");
    let paths = make_paths(&root);
    let metrics = LearningMetricsStore::new(paths.clone()).unwrap();
    metrics
        .record("key", &sha('c'), "Replay.mp4", metric_entry("plan-1", 1))
        .unwrap();
    let examples = LearningExampleStore::new(paths).unwrap();

    examples.forget_all();

    assert!(metrics.load_all().is_empty());
}
