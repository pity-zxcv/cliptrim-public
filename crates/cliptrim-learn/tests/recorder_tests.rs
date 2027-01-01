//! `LearningRecorderTests`（tests/ClipTrim.IntegrationTests）の 1:1 移植。
//! 保存成功時の学習記録（docs/auto-cut-learning-plan.md §3・§4.3、不変条件 I5）。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use cliptrim_core::learning::datetime::DateTimeOffset;
use cliptrim_core::learning::{
    AutomationLevel, BaseSignalHeader, BaseSignalVideo, BaseSignals, SegmentGrid, SuggestedRange,
    SuggestionSet,
};
use cliptrim_core::{
    ExportClip, ExportClipResult, ExportPlan, ExportRunResult, SourceIdentity, TimeBase, Timestamp,
    VideoSelection,
};
use cliptrim_learn::recorder::{FEATURE_PERSIST_TIMEOUT, LearningRecorder, pending_suggestion_of};
use cliptrim_learn::shared_task::TaskFailure;
use cliptrim_learn::signal_cache::LearningSignalCache;
use cliptrim_storage::learning_domain::{ExclusionReason, LearningOutcomeResult};
use cliptrim_storage::learning_metrics_store::{LearningMetricEligibility, LearningMetricsStore};
use cliptrim_storage::learning_store::LearningExampleStore;
use cliptrim_storage::paths::ClipTrimPaths;
use uuid::Uuid;

fn make_paths() -> (PathBuf, ClipTrimPaths) {
    let root = std::env::temp_dir()
        .join("ClipTrim.RecorderTests")
        .join(Uuid::new_v4().simple().to_string());
    let paths = ClipTrimPaths::from_root(&root);
    paths.ensure_directories().expect("ensure directories");
    (root, paths)
}

fn source(sha: &str) -> SourceIdentity {
    SourceIdentity::new(
        Path::new(r"D:\obs")
            .join("Replay 2026-11-07 15-13-25.mp4")
            .to_string_lossy()
            .into_owned(),
        "1A2B3C4D",
        "0123456789ABCDEF",
        2_378_388_311,
        Timestamp::from_utc_ticks(639_000_000_000_000_000),
        Timestamp::from_utc_ticks(639_000_000_000_000_000),
        sha,
    )
}

fn clip(start: i64, end: i64, name: &str) -> ExportClip {
    ExportClip {
        range_id: Uuid::new_v4(),
        output_file_name: name.to_string(),
        display_name: String::new(),
        ordinal_in_list: 1,
        video_in_pts: start,
        video_out_pts_exclusive: end,
        video_frame_count: 10,
        video: VideoSelection {
            stream_index: 0,
            first_ordinal: 0,
            count: 10,
            first_pts: start,
            last_end_pts: end,
        },
        audio: Vec::new(),
        sample_bytes: 1024,
        estimated_bytes: 2048,
    }
}

fn plan(source: &SourceIdentity, clips: Vec<ExportClip>) -> ExportPlan {
    ExportPlan {
        plan_id: "plan-1".to_string(),
        source: source.clone(),
        index_version: 1,
        edit_revision: 1,
        movie_time_base: TimeBase::new(1, 15360).expect("time base"),
        output_directory: r"D:\obs\Clips".to_string(),
        clips,
        created_at: Timestamp::from_utc_ticks(639_000_100_000_000_000),
    }
}

fn run(plan: &ExportPlan, all_succeeded: bool) -> ExportRunResult {
    ExportRunResult {
        plan_id: plan.plan_id.clone(),
        clips: plan
            .clips
            .iter()
            .map(|clip| ExportClipResult {
                range_id: clip.range_id,
                output_path: Path::new(&plan.output_directory)
                    .join(&clip.output_file_name)
                    .to_string_lossy()
                    .into_owned(),
                succeeded: all_succeeded,
                size: 2048,
                verification: None,
                error_code: (!all_succeeded).then(|| "failed".to_string()),
                error_message: (!all_succeeded).then(|| "保存に失敗".to_string()),
                audio_priming_mode: None,
                effective_clip: None,
            })
            .collect(),
        cancelled: false,
        completed_at: Timestamp::from_utc_ticks(639_000_100_100_000_000),
    }
}

/// 提案一式（C# `SuggestionSet`）。`note_suggestion` は `PendingSuggestion` を取るので変換する。
fn suggestion(source: &SourceIdentity, ranges: Vec<SuggestedRange>) -> SuggestionSet {
    SuggestionSet {
        source: source.clone(),
        model_id: "model-1".to_string(),
        level: AutomationLevel::Suggest,
        ranges,
        segment_scores: Vec::new(),
        created_at_utc_ticks: 639_000_000_000_000_000,
    }
}

fn suggested(start: i64, end: i64, confidence: f64) -> SuggestedRange {
    SuggestedRange {
        suggestion_id: Uuid::new_v4(),
        start_pts: start,
        end_pts: end,
        confidence,
        reasons: Vec::new(),
    }
}

/// 索引ファクトリ無し（特徴抽出を行わない）の記録係。
fn recorder_no_index(paths: &ClipTrimPaths) -> Arc<LearningRecorder> {
    recorder_with_factory(paths, None)
}

fn recorder_with_factory(
    paths: &ClipTrimPaths,
    index_factory: Option<cliptrim_learn::recorder::IndexFactory>,
) -> Arc<LearningRecorder> {
    let signals = Arc::new(LearningSignalCache::new(Arc::new(|_| {
        Err(TaskFailure::new("no signals in test"))
    })));
    LearningRecorder::new(paths.clone(), index_factory, signals).expect("recorder")
}

fn metrics_store(paths: &ClipTrimPaths) -> LearningMetricsStore {
    LearningMetricsStore::new(paths.clone()).expect("metrics store")
}

fn metric_record(
    paths: &ClipTrimPaths,
    source_sha256: &str,
) -> cliptrim_storage::learning_metrics_store::LearningMetricsRecord {
    metrics_store(paths)
        .try_load(source_sha256)
        .expect("metric record")
}

/// 20,000 ticks 刻み・全 10 セグメントの基礎信号（音声なし）。
fn signals_20k() -> BaseSignals {
    let points: Vec<i64> = (0..=10).map(|i| i * 20_000).collect();
    let grid = SegmentGrid::new(&points[1..10], points[0], points[10]);
    BaseSignals {
        grid,
        header: BaseSignalHeader {
            video_time_base_numerator: 1,
            video_time_base_denominator: 15360,
            video_end_pts: 200_000,
            file_name: "rec.mp4".to_string(),
            directory: r"D:\obs".to_string(),
            width: 0,
            height: 0,
            frame_rate_numerator: 0,
            frame_rate_denominator: 0,
            captured_at: DateTimeOffset::MIN,
        },
        video: BaseSignalVideo {
            segment_count: 10,
            total_bytes: vec![0; 10],
            key_frame_bytes: vec![0; 10],
            max_frame_bytes: vec![0; 10],
            frame_count: vec![0; 10],
        },
        audio: Vec::new(),
    }
}

#[test]
fn 保存成功で学習例が残る() {
    let (_root, paths) = make_paths();
    let source = source(&"a".repeat(64));
    let plan = plan(&source, vec![clip(144_000, 320_000, "clip01.mp4")]);
    let recorder = recorder_no_index(&paths);

    recorder.record_commit(&plan, &run(&plan, true));

    let example = recorder
        .examples()
        .try_load(&source.sha256)
        .expect("学習例が残る");
    assert_eq!(example.kept_ranges.len(), 1);
    assert_eq!(example.kept_ranges[0].start_pts, 144_000);
    assert_eq!(example.kept_ranges[0].end_pts, 320_000);
    assert!(
        example.is_trainable(),
        "保存できた範囲が 1 件以上あるので学習に使える"
    );
    assert_eq!(example.commits.len(), 1);
}

#[test]
fn 保存時の映像時間基準を特徴量なしでも読み戻せる() {
    let (_root, paths) = make_paths();
    let source = source(&"a".repeat(64));
    let plan = plan(&source, vec![clip(90_000, 270_000, "clip01.mp4")]);
    let recorder = recorder_no_index(&paths);
    recorder.record_commit_with_time_base(
        &plan,
        &run(&plan, true),
        Some(cliptrim_core::TimeBase::new(1, 90_000).unwrap()),
    );
    let reloaded = recorder_no_index(&paths);
    let row = reloaded.examples().try_load(&source.sha256).unwrap();
    assert!((row.kept_seconds() - 2.0).abs() < 1e-9);
}

#[test]
fn 取消や別の範囲の成功は学習例にしない() {
    let (_root, paths) = make_paths();
    let source = source(&"b".repeat(64));
    let plan = plan(&source, vec![clip(144_000, 320_000, "clip01.mp4")]);
    let recorder = recorder_no_index(&paths);
    let mut cancelled = run(&plan, true);
    cancelled.cancelled = true;
    recorder.record_commit(&plan, &cancelled);
    let mut unrelated = run(&plan, true);
    unrelated.clips[0].range_id = uuid::Uuid::new_v4();
    recorder.record_commit(&plan, &unrelated);
    assert!(recorder.examples().try_load(&source.sha256).is_none());
}

#[test]
fn 失敗した保存は学習例にしない() {
    let (_root, paths) = make_paths();
    let source = source(&"b".repeat(64));
    let plan = plan(&source, vec![clip(144_000, 320_000, "clip01.mp4")]);
    let recorder = recorder_no_index(&paths);

    recorder.record_commit(&plan, &run(&plan, false));

    assert!(recorder.examples().try_load(&source.sha256).is_none());
}

#[test]
fn 同じ録画の追加保存は範囲を増やす() {
    let (_root, paths) = make_paths();
    let source = source(&"c".repeat(64));
    let recorder = recorder_no_index(&paths);

    let plan1 = plan(&source, vec![clip(144_000, 320_000, "clip01.mp4")]);
    recorder.record_commit(&plan1, &run(&plan1, true));
    let plan2 = plan(&source, vec![clip(600_000, 700_000, "clip01.mp4")]);
    recorder.record_commit(&plan2, &run(&plan2, true));

    let example = recorder
        .examples()
        .try_load(&source.sha256)
        .expect("example");
    assert_eq!(example.kept_ranges.len(), 2);
    assert_eq!(example.commits.len(), 2);
}

#[test]
fn shaが未確定なら記録しない() {
    let (_root, paths) = make_paths();
    let source = source("");
    let plan = plan(&source, vec![clip(144_000, 320_000, "clip01.mp4")]);
    let recorder = recorder_no_index(&paths);

    recorder.record_commit(&plan, &run(&plan, true));

    assert!(recorder.examples().load_all().is_empty());
}

#[test]
fn 提案との差分を自動で対応付ける() {
    let (_root, paths) = make_paths();
    let source = source(&"d".repeat(64));
    let recorder = recorder_no_index(&paths);

    // 画面へ出した提案（そのまま採用された場合）。
    let proposal = suggestion(&source, vec![suggested(144_000, 320_000, 0.8)]);
    recorder.note_suggestion(&source, Some(pending_suggestion_of(&proposal)));
    assert!(recorder.has_pending_suggestion(&source));

    let plan = plan(&source, vec![clip(144_000, 320_000, "clip01.mp4")]);
    recorder.record_commit(&plan, &run(&plan, true));

    let example = recorder
        .examples()
        .try_load(&source.sha256)
        .expect("example");
    assert_eq!(example.commits.len(), 1);
    let commit = &example.commits[0];

    // 提案がそのまま保存されたので accepted。手動追加は無い。
    assert!(commit.suggestion.is_some());
    assert_eq!(commit.outcomes.len(), 1);
    assert_eq!(commit.outcomes[0].result, LearningOutcomeResult::Accepted);
    assert_eq!(commit.manual_added, 0);

    // 記録に使った提案は控えから消える（次の保存で再利用しない）。
    assert!(!recorder.has_pending_suggestion(&source));
}

#[test]
fn 提案と違う範囲で保存したらeditedになる() {
    let (_root, paths) = make_paths();
    let source = source(&"e".repeat(64));
    let recorder = recorder_no_index(&paths);

    let proposal = suggestion(&source, vec![suggested(150_000, 310_000, 0.8)]);
    recorder.note_suggestion(&source, Some(pending_suggestion_of(&proposal)));

    let plan = plan(&source, vec![clip(144_000, 320_000, "clip01.mp4")]);
    recorder.record_commit(&plan, &run(&plan, true));

    let example = recorder
        .examples()
        .try_load(&source.sha256)
        .expect("example");
    assert_eq!(example.commits.len(), 1);
    let commit = &example.commits[0];
    assert_eq!(commit.outcomes.len(), 1);

    // 重なりはある（IoU ≥ 0.5）が端点が違うので edited。
    assert_eq!(commit.outcomes[0].result, LearningOutcomeResult::Edited);
}

#[test]
fn 提案が全く違う場所ならrejectedになる() {
    let (_root, paths) = make_paths();
    let source = source(&"f".repeat(64));
    let recorder = recorder_no_index(&paths);

    let proposal = suggestion(&source, vec![suggested(1_000_000, 1_100_000, 0.8)]);
    recorder.note_suggestion(&source, Some(pending_suggestion_of(&proposal)));

    let plan = plan(&source, vec![clip(144_000, 320_000, "clip01.mp4")]);
    recorder.record_commit(&plan, &run(&plan, true));

    let example = recorder
        .examples()
        .try_load(&source.sha256)
        .expect("example");
    assert_eq!(example.commits.len(), 1);
    let commit = &example.commits[0];
    assert_eq!(commit.outcomes.len(), 1);

    assert_eq!(commit.outcomes[0].result, LearningOutcomeResult::Rejected);
    // 保存した範囲は提案と対応していないので手動追加として数える。
    assert_eq!(commit.manual_added, 1);
}

#[test]
fn shaが未確定でも控えた提案は保存で使われる() {
    // 提案が届く時点では SHA-256 の指紋がまだ取れていないことがある。
    // 控えは実体キー（パス・サイズ・更新時刻）で行うので、SHA が無くても記録される。
    let (_root, paths) = make_paths();
    let source = source(&"4".repeat(64));
    let mut unhashed = source.clone();
    unhashed.sha256 = String::new();
    let recorder = recorder_no_index(&paths);

    let proposal = suggestion(&unhashed, vec![suggested(144_000, 320_000, 0.8)]);
    recorder.note_suggestion(&unhashed, Some(pending_suggestion_of(&proposal)));
    assert!(recorder.has_pending_suggestion(&unhashed));

    let plan = plan(&source, vec![clip(144_000, 320_000, "clip01.mp4")]);
    recorder.record_commit(&plan, &run(&plan, true));

    let example = recorder
        .examples()
        .try_load(&source.sha256)
        .expect("example");
    assert_eq!(example.commits.len(), 1);
    let commit = &example.commits[0];
    assert!(commit.suggestion.is_some());
    assert_eq!(commit.outcomes.len(), 1);
    assert_eq!(commit.outcomes[0].result, LearningOutcomeResult::Accepted);
}

#[test]
fn 複数の提案はそれぞれ自分の提案とのずれを記録する() {
    // 以前は全 outcome に「先頭の提案」とのずれを記録していた。提案ごとに
    // 自分の提案 range と対応付けることを固定する。
    // （v3 ルールとの差異: C# 版は 2 区間の保存を学習例にしていたが、Rust 版は
    // 範囲 2 つ以上を MultipleRanges で記録対象外にする。ここでは提案は 2 件のまま、
    // 保存は 1 区間として対応付けの仕方を固定する。）
    let (_root, paths) = make_paths();
    let source = source(&"5".repeat(64));
    let recorder = recorder_no_index(&paths);
    recorder
        .features()
        .save(&source.sha256, &signals_20k())
        .expect("save features");

    // 提案 A=[20k,80k]→区切り(1,4)、提案 B=[120k,180k]→区切り(6,9)。
    let proposal = suggestion(
        &source,
        vec![
            suggested(20_000, 80_000, 0.8),
            suggested(120_000, 180_000, 0.7),
        ],
    );
    recorder.note_suggestion(&source, Some(pending_suggestion_of(&proposal)));

    // A だけを 1 セグメントずらして保存（edited）。B は対応する保存がないので rejected。
    let plan = plan(&source, vec![clip(40_000, 100_000, "clip01.mp4")]);
    recorder.record_commit(&plan, &run(&plan, true));
    recorder.ensure_features_persisted(&source);

    let example = recorder
        .examples()
        .try_load(&source.sha256)
        .expect("example");
    assert_eq!(example.commits.len(), 1);
    let commit = &example.commits[0];
    assert_eq!(commit.outcomes.len(), 2);
    assert_eq!(commit.outcomes[0].result, LearningOutcomeResult::Edited);
    assert_eq!(commit.outcomes[0].start_shift_segments, 1);
    assert_eq!(commit.outcomes[0].end_shift_segments, 1);
    assert_eq!(commit.outcomes[1].result, LearningOutcomeResult::Rejected);
    assert_eq!(commit.outcomes[1].start_shift_segments, 0);
    assert_eq!(commit.outcomes[1].end_shift_segments, 0);
    // 保存した範囲は提案と対応しているので手動追加としては数えない。
    assert_eq!(commit.manual_added, 0);
}

#[test]
fn 範囲が2つ以上の保存は学習例にしない() {
    // ui-spec v4 の規則: 2 範囲以上を保存した録画は学習に使わない
    // （癖の違う編集を平均して学ぶと普通の録画の提案が悪くなるため）。
    // 除外理由は MultipleRanges として実体キーで残る。
    let (_root, paths) = make_paths();
    let source = source(&"7".repeat(64));
    let recorder = recorder_no_index(&paths);

    let plan = plan(
        &source,
        vec![
            clip(144_000, 320_000, "clip01.mp4"),
            clip(600_000, 700_000, "clip02.mp4"),
        ],
    );
    recorder.record_commit(&plan, &run(&plan, true));

    assert!(recorder.examples().try_load(&source.sha256).is_none());
    assert!(recorder.examples().load_all().is_empty());
    assert!(
        recorder.examples().is_source_excluded(
            &cliptrim_learn::signal_cache::LearningSignalCache::key_of(&source)
        ),
        "MultipleRanges の除外が実体キーで残る"
    );
}

#[test]
fn 特徴が済んだ後の保存にもずれを記録する() {
    // 以前は最初の抽出のときだけずれを埋め直していた。特徴が既にある録画の
    // 2 回目以降の保存でもずれが記録されることを固定する。
    let (_root, paths) = make_paths();
    let source = source(&"6".repeat(64));
    let recorder = recorder_no_index(&paths);
    recorder
        .features()
        .save(&source.sha256, &signals_20k())
        .expect("save features");
    let proposal = suggestion(&source, vec![suggested(20_000, 80_000, 0.8)]);

    for _ in 0..2 {
        recorder.note_suggestion(&source, Some(pending_suggestion_of(&proposal)));
        let plan = plan(&source, vec![clip(40_000, 100_000, "clip01.mp4")]);
        recorder.record_commit(&plan, &run(&plan, true));
        recorder.ensure_features_persisted(&source);
    }

    let example = recorder
        .examples()
        .try_load(&source.sha256)
        .expect("example");
    assert_eq!(example.commits.len(), 2);
    // 1 回目だけでなく 2 回目のコミットにもずれが入る（以前は 0 のまま残った）。
    let outcome = &example.commits[1].outcomes[0];
    assert_eq!(outcome.result, LearningOutcomeResult::Edited);
    assert_eq!(outcome.start_shift_segments, 1);
    assert_eq!(outcome.end_shift_segments, 1);
}

#[test]
fn 記録対象外にした録画は保存しても学習例を作らない() {
    // 無関係な録画の編集が学習に混ざるのを防ぐ除外ボタン。
    // 保存前（学習例がまだ無い段階）でも実体キーで効くことを固定する。
    let (_root, paths) = make_paths();
    let source = source(&"e".repeat(64));
    let recorder = recorder_no_index(&paths);

    recorder.set_training_excluded(&source, true);
    assert!(recorder.is_training_excluded(&source));

    let plan = plan(&source, vec![clip(144_000, 320_000, "clip01.mp4")]);
    recorder.record_commit(&plan, &run(&plan, true));

    assert!(recorder.examples().try_load(&source.sha256).is_none());
    assert!(recorder.examples().load_all().is_empty());
}

#[test]
fn 記録対象外は作り直した記録係にも残る() {
    // 除外の記憶は learning/exclusions.json（実体キー）。記録係を作り直しても残ることを固定する。
    let (_root, paths) = make_paths();
    let source = source(&"f".repeat(64));
    let recorder = recorder_no_index(&paths);
    recorder.set_training_excluded(&source, true);

    let reopened = recorder_no_index(&paths);
    assert!(reopened.is_training_excluded(&source));

    let plan = plan(&source, vec![clip(144_000, 320_000, "clip01.mp4")]);
    reopened.record_commit(&plan, &run(&plan, true));
    assert!(reopened.examples().try_load(&source.sha256).is_none());
}

#[test]
fn 記録対象に戻すとふたたび記録する() {
    let (_root, paths) = make_paths();
    let source = source(&"0".repeat(64));
    let recorder = recorder_no_index(&paths);
    recorder.set_training_excluded(&source, true);
    recorder.set_training_excluded(&source, false);

    assert!(!recorder.is_training_excluded(&source));
    let plan = plan(&source, vec![clip(144_000, 320_000, "clip01.mp4")]);
    recorder.record_commit(&plan, &run(&plan, true));

    let example = recorder
        .examples()
        .try_load(&source.sha256)
        .expect("example");
    assert!(!example.excluded_from_training);
}

#[test]
fn 記録対象外にすると既存の学習例にも対象外フラグが付く() {
    // 保存済みの学習例がある録画を後から対象外にした場合、
    // 既存の例も学習に使われないことを固定する（IsTrainable が落ちる）。
    let (_root, paths) = make_paths();
    let source = source(&"1".repeat(64));
    let recorder = recorder_no_index(&paths);
    let plan = plan(&source, vec![clip(144_000, 320_000, "clip01.mp4")]);
    recorder.record_commit(&plan, &run(&plan, true));

    recorder.set_training_excluded(&source, true);

    let example = recorder
        .examples()
        .try_load(&source.sha256)
        .expect("example");
    assert!(example.excluded_from_training);
    assert!(!example.is_trainable());
}

#[test]
fn 学習データを消すと記録対象外も消える() {
    let (_root, paths) = make_paths();
    let source = source(&"2".repeat(64));
    let recorder = recorder_no_index(&paths);
    recorder.set_training_excluded(&source, true);

    LearningExampleStore::new(paths.clone())
        .expect("store")
        .forget_all();

    assert!(!recorder.is_training_excluded(&source));
}

#[test]
fn 索引が作れなくても保存は成功し記録も残る() {
    // 特徴量の抽出（ffmpeg の起動）が失敗しても、ラベルと保存は無事であること（I5）。
    let (_root, paths) = make_paths();
    let source = source(&"0".repeat(64));
    let plan = plan(&source, vec![clip(144_000, 320_000, "clip01.mp4")]);
    let recorder = recorder_with_factory(&paths, Some(Arc::new(|_| None)));

    recorder.record_commit(&plan, &run(&plan, true));
    recorder.ensure_features_persisted(&source);

    // 保存の記録は残る（特徴量は無い）。
    let example = recorder
        .examples()
        .try_load(&source.sha256)
        .expect("example");
    assert!(!example.kept_ranges.is_empty());
    assert!(
        !recorder.features().exists(&source.sha256),
        "索引が無いので特徴量は作らない"
    );
}

#[test]
fn 削除直前の待機は上限つきである() {
    // 特徴量の抽出が終わらない場合に、削除を無限に止めないこと（I5）。
    // 実際に 10 秒待つと試験が遅くなるので、上限の値そのものを固定する。
    assert_eq!(FEATURE_PERSIST_TIMEOUT.as_secs(), 10);
}

#[test]
fn 抽出が終わっていれば削除の待機はすぐ返る() {
    let (_root, paths) = make_paths();
    let source = source(&"1".repeat(64));
    let recorder = recorder_with_factory(&paths, Some(Arc::new(|_| None)));

    let plan = plan(&source, vec![clip(144_000, 320_000, "clip01.mp4")]);
    recorder.record_commit(&plan, &run(&plan, true));

    // 抽出は index_factory が None を返すのですぐ終わる。待っても長くかからない。
    let ((), elapsed) =
        cliptrim_test_support::measure(|| recorder.ensure_features_persisted(&source));

    assert!(
        elapsed.as_secs() < 5,
        "待機が長すぎる: {:.3}s",
        elapsed.as_secs_f64()
    );
}

#[test]
fn 学習データはcacheではなくlearningに置かれる() {
    // 不変条件 I7: 学習データを cache/ に置かない（CacheManager が容量上限で消す）。
    let (_root, paths) = make_paths();
    let recorder = recorder_no_index(&paths);

    let example_path = recorder.examples().get_path(&"2".repeat(64)).expect("path");

    assert!(
        example_path.starts_with(paths.learning_directory()),
        "学習例は learning/ の下: {}",
        example_path.display()
    );
    assert!(
        !example_path.starts_with(paths.cache_directory()),
        "cache/ の下に置かない: {}",
        example_path.display()
    );
    assert!(paths.examples_directory().is_dir());
}

#[test]
fn 複数範囲で保存し直すと既存の学習例も外れ再起動後も効く() {
    let (_root, paths) = make_paths();
    let source = source(&"8".repeat(64));
    let recorder = recorder_no_index(&paths);

    let single = plan(&source, vec![clip(144_000, 320_000, "clip01.mp4")]);
    recorder.record_commit(&single, &run(&single, true));
    assert!(
        recorder
            .examples()
            .try_load(&source.sha256)
            .unwrap()
            .is_training_input()
    );

    let multi = plan(
        &source,
        vec![
            clip(144_000, 320_000, "clip01.mp4"),
            clip(600_000, 700_000, "clip02.mp4"),
        ],
    );
    recorder.record_commit(&multi, &run(&multi, true));

    let key = LearningSignalCache::key_of(&source);
    assert_eq!(
        Some(ExclusionReason::MultipleRanges),
        recorder.examples().exclusion_reason(&key)
    );
    let example = recorder.examples().try_load(&source.sha256).unwrap();
    assert!(example.excluded_from_training);
    assert!(!example.is_training_input());

    // 再起動（記録係・ストアの作り直し）後も実体キーの除外と例のフラグが残る。
    let reopened = recorder_no_index(&paths);
    assert!(reopened.is_training_excluded(&source));
    let example = reopened.examples().try_load(&source.sha256).unwrap();
    assert!(example.excluded_from_training);
    assert!(!example.is_training_input());
}

#[test]
fn 手動除外の理由は複数範囲の保存で上書きしない() {
    let (_root, paths) = make_paths();
    let source = source(&"9".repeat(64));
    let recorder = recorder_no_index(&paths);
    let single = plan(&source, vec![clip(144_000, 320_000, "clip01.mp4")]);
    recorder.record_commit(&single, &run(&single, true));
    recorder.set_training_excluded(&source, true);

    let multi = plan(
        &source,
        vec![
            clip(144_000, 320_000, "clip01.mp4"),
            clip(600_000, 700_000, "clip02.mp4"),
        ],
    );
    recorder.record_commit(&multi, &run(&multi, true));

    let key = LearningSignalCache::key_of(&source);
    assert_eq!(
        Some(ExclusionReason::Manual),
        recorder.examples().exclusion_reason(&key),
        "自動の MultipleRanges で手動除外の理由を消さない"
    );
    assert!(
        recorder
            .examples()
            .try_load(&source.sha256)
            .unwrap()
            .excluded_from_training
    );
}

#[test]
fn 旧形式の複数範囲例は学習入力に入らない() {
    // C# 互換の is_trainable（範囲が 1 つ以上）は維持しつつ、実際の学習入口では
    // 範囲数を点検する。修正前に作られた 2 範囲例を直接保存して固定する。
    let root = std::env::temp_dir()
        .join("ClipTrim.RecorderTests")
        .join(Uuid::new_v4().simple().to_string());
    let paths = ClipTrimPaths::from_root(&root);
    paths.ensure_directories().unwrap();
    let store = LearningExampleStore::new(paths).unwrap();
    let sha = "3".repeat(64);
    let mut example = cliptrim_storage::learning_domain::LearningExample {
        seconds_per_tick: None,
        source_sha256: sha,
        file_name: "Replay.mp4".into(),
        directory: r"D:\obs".into(),
        profile_key: "profile".into(),
        feature_schema_version: 1,
        kept_ranges: vec![
            cliptrim_storage::learning_domain::LearningRange::new(0, 100),
            cliptrim_storage::learning_domain::LearningRange::new(200, 300),
        ],
        commits: Vec::new(),
        excluded_from_training: false,
        first_recorded_at: cliptrim_storage::dotnet_time::DateTimeOffset::MIN,
        updated_at: cliptrim_storage::dotnet_time::DateTimeOffset::MIN,
    };
    assert!(example.is_trainable(), "C# 互換の判定自体は残す");
    assert!(!example.is_training_input());
    example.kept_ranges.truncate(1);
    assert!(example.is_training_input());
    let _ = store;
    let _ = std::fs::remove_dir_all(root);
}

struct AtomicFactoryReset;

impl Drop for AtomicFactoryReset {
    fn drop(&mut self) {
        cliptrim_storage::atomic_json::set_temp_stream_factory(None);
    }
}

#[test]
fn 除外メタの書込失敗でも保存は止めず既存例で再起動後も除外が効く() {
    let (_root, paths) = make_paths();
    let source = source(&"7".repeat(64));
    let recorder = recorder_no_index(&paths);
    let single = plan(&source, vec![clip(144_000, 320_000, "clip01.mp4")]);
    recorder.record_commit(&single, &run(&single, true));
    assert!(
        recorder
            .examples()
            .try_load(&source.sha256)
            .unwrap()
            .is_training_input()
    );

    let exclusions_dir = paths.learning_directory().to_path_buf();
    let _reset = AtomicFactoryReset;
    cliptrim_storage::atomic_json::set_temp_stream_factory(Some(std::sync::Arc::new(
        move |path: &std::path::Path| {
            let is_exclusions_write = path
                .file_name()
                .map(|name| name.to_string_lossy().starts_with("exclusions.json"))
                .unwrap_or(false);
            if path.starts_with(&exclusions_dir) && is_exclusions_write {
                Err(std::io::Error::new(
                    std::io::ErrorKind::StorageFull,
                    "simulated full disk",
                ))
            } else {
                cliptrim_storage::atomic_json::open_exclusive_write(path)
                    .map(|file| Box::new(file) as Box<dyn cliptrim_storage::atomic_json::TempWrite>)
            }
        },
    )));

    let multi = plan(
        &source,
        vec![
            clip(144_000, 320_000, "clip01.mp4"),
            clip(600_000, 700_000, "clip02.mp4"),
        ],
    );
    recorder.record_commit(&multi, &run(&multi, true));

    let key = LearningSignalCache::key_of(&source);
    assert_eq!(
        None,
        recorder.examples().exclusion_reason(&key),
        "exclusions.json を書けないときはメタ自体は残らない"
    );
    assert!(
        recorder
            .examples()
            .try_load(&source.sha256)
            .unwrap()
            .excluded_from_training,
        "既存例側の除外で次回起動時も学習入力から外れる"
    );

    drop(_reset);
    let reopened = recorder_no_index(&paths);
    assert!(
        reopened
            .examples()
            .try_load(&source.sha256)
            .unwrap()
            .excluded_from_training
    );
}

#[test]
fn 保存成功で学習指標が残る() {
    let (_root, paths) = make_paths();
    let source = source(&"8".repeat(64));
    let recorder = recorder_no_index(&paths);

    let proposal = suggestion(&source, vec![suggested(150_000, 310_000, 0.8)]);
    recorder.note_suggestion(&source, Some(pending_suggestion_of(&proposal)));
    let plan = plan(&source, vec![clip(144_000, 320_000, "clip01.mp4")]);
    recorder.record_commit(&plan, &run(&plan, true));

    let metrics = metrics_store(&paths);
    let record = metrics.try_load(&source.sha256).expect("学習指標が残る");
    assert_eq!(record.entries.len(), 1);
    let entry = &record.entries[0];
    assert_eq!(entry.plan_id, "plan-1");
    assert_eq!(entry.suggestion_ranges.len(), 1);
    assert_eq!(entry.final_ranges.len(), 1);
    assert_eq!(entry.corrections.len(), 1);
    assert!((entry.corrections[0].start_seconds - (-6_000.0 / 15_360.0)).abs() < 1e-9);
    assert!((entry.corrections[0].end_seconds - (10_000.0 / 15_360.0)).abs() < 1e-9);
    assert!(!entry.accepted_as_suggested);
    assert_eq!(entry.range_count, 1);
    assert_eq!(entry.eligibility, LearningMetricEligibility::Included);
    assert_eq!(entry.model_generation.as_deref(), Some("model-1"));
    assert!(!entry.restored);
}

#[test]
fn 提案どおりなら指標も採用になる() {
    let (_root, paths) = make_paths();
    let source = source(&"9".repeat(64));
    let recorder = recorder_no_index(&paths);
    let proposal = suggestion(&source, vec![suggested(144_000, 320_000, 0.8)]);
    recorder.note_suggestion(&source, Some(pending_suggestion_of(&proposal)));

    let plan = plan(&source, vec![clip(144_000, 320_000, "clip01.mp4")]);
    recorder.record_commit(&plan, &run(&plan, true));

    let record = metric_record(&paths, &source.sha256);
    let entry = &record.entries[0];
    assert!(entry.accepted_as_suggested);
    assert_eq!(entry.correction_seconds(), Some(0.0));
}

#[test]
fn 複数範囲の保存は学習対象外の指標として残る() {
    let (_root, paths) = make_paths();
    let source = source(&"a".repeat(64));
    let recorder = recorder_no_index(&paths);
    let plan = plan(
        &source,
        vec![
            clip(144_000, 320_000, "clip01.mp4"),
            clip(600_000, 700_000, "clip02.mp4"),
        ],
    );

    recorder.record_commit(&plan, &run(&plan, true));

    assert!(recorder.examples().try_load(&source.sha256).is_none());
    let record = metric_record(&paths, &source.sha256);
    let entry = &record.entries[0];
    assert_eq!(entry.range_count, 2);
    assert_eq!(entry.final_ranges.len(), 2);
    assert_eq!(entry.eligibility, LearningMetricEligibility::MultipleRanges);
}

#[test]
fn 手動除外の保存も指標には対象外として残る() {
    let (_root, paths) = make_paths();
    let source = source(&"b".repeat(64));
    let recorder = recorder_no_index(&paths);
    recorder.set_training_excluded(&source, true);
    let plan = plan(&source, vec![clip(144_000, 320_000, "clip01.mp4")]);

    recorder.record_commit(&plan, &run(&plan, true));

    assert!(recorder.examples().try_load(&source.sha256).is_none());
    let record = metric_record(&paths, &source.sha256);
    let entry = &record.entries[0];
    assert_eq!(
        entry.eligibility,
        LearningMetricEligibility::ManualExclusion
    );
}

#[test]
fn 失敗した保存は指標にしない() {
    let (_root, paths) = make_paths();
    let source = source(&"c".repeat(64));
    let recorder = recorder_no_index(&paths);
    let plan = plan(&source, vec![clip(144_000, 320_000, "clip01.mp4")]);

    recorder.record_commit(&plan, &run(&plan, false));

    assert!(metrics_store(&paths).try_load(&source.sha256).is_none());
}

#[test]
fn 末尾プリセットらしい範囲は指標でプリセット使用になる() {
    let (_root, paths) = make_paths();
    let source = source(&"d".repeat(64));
    let recorder = recorder_no_index(&paths);
    let mut signals = signals_20k();
    signals.header.video_end_pts = 500_000;
    recorder
        .features()
        .save(&source.sha256, &signals)
        .expect("save features");
    let proposal = suggestion(&source, vec![suggested(10_000, 100_000, 0.8)]);
    recorder.note_suggestion(&source, Some(pending_suggestion_of(&proposal)));

    // 末尾 30 秒（460,800 ticks）で終端に接する範囲。
    let plan = plan(&source, vec![clip(39_200, 500_000, "clip01.mp4")]);
    recorder.record_commit(&plan, &run(&plan, true));

    let record = metric_record(&paths, &source.sha256);
    let entry = &record.entries[0];
    assert_eq!(entry.preset_used, Some(true));
}

#[test]
fn 既存の学習例から過去の指標を復元する() {
    let (_root, paths) = make_paths();
    let source = source(&"e".repeat(64));
    let recorder = recorder_no_index(&paths);
    let proposal = suggestion(&source, vec![suggested(150_000, 310_000, 0.8)]);
    recorder.note_suggestion(&source, Some(pending_suggestion_of(&proposal)));
    let plan = plan(&source, vec![clip(144_000, 320_000, "clip01.mp4")]);
    recorder.record_commit(&plan, &run(&plan, true));

    // 指標導入前の状態を再現するため、一時フォルダー内の指標だけを消す。
    for file in std::fs::read_dir(paths.metrics_directory()).expect("metrics dir") {
        let file = file.expect("entry").path();
        if file
            .extension()
            .is_some_and(|extension| extension == "json")
        {
            std::fs::remove_file(file).expect("remove metric");
        }
    }

    let _reopened = recorder_no_index(&paths);
    let record = metric_record(&paths, &source.sha256);
    let entry = &record.entries[0];
    assert!(entry.restored);
    assert_eq!(entry.model_generation.as_deref(), Some("model-1"));
    assert_eq!(entry.final_ranges.len(), 1);
    assert_eq!(entry.corrections.len(), 1);
}

#[test]
fn 複数の別計画がある学習例は範囲を推測せず復元しない() {
    let (_root, paths) = make_paths();
    let source = source(&"f".repeat(64));
    let recorder = recorder_no_index(&paths);
    let plan1 = plan(&source, vec![clip(144_000, 320_000, "clip01.mp4")]);
    recorder.record_commit(&plan1, &run(&plan1, true));
    let mut plan2 = plan(&source, vec![clip(600_000, 700_000, "clip01.mp4")]);
    plan2.plan_id = "plan-2".to_string();
    recorder.record_commit(&plan2, &run(&plan2, true));

    for file in std::fs::read_dir(paths.metrics_directory()).expect("metrics dir") {
        let file = file.expect("entry").path();
        if file
            .extension()
            .is_some_and(|extension| extension == "json")
        {
            std::fs::remove_file(file).expect("remove metric");
        }
    }

    let _reopened = recorder_no_index(&paths);
    assert!(
        metrics_store(&paths).try_load(&source.sha256).is_none(),
        "各保存時の範囲が確定できない例を推測で復元しない"
    );
}

#[test]
fn 複数回保存でも残った計画ファイルから過去の範囲を復元する() {
    let (_root, paths) = make_paths();
    let source = source(&"3".repeat(64));
    let recorder = recorder_no_index(&paths);
    let plan1 = plan(&source, vec![clip(144_000, 320_000, "clip01.mp4")]);
    recorder.record_commit(&plan1, &run(&plan1, true));
    let mut plan2 = plan(&source, vec![clip(600_000, 700_000, "clip01.mp4")]);
    plan2.plan_id = "plan-2".to_string();
    recorder.record_commit(&plan2, &run(&plan2, true));

    // 指標導入前の状態にし、保存時の計画ファイルだけを残す。
    for file in std::fs::read_dir(paths.metrics_directory()).expect("metrics dir") {
        let file = file.expect("entry").path();
        if file
            .extension()
            .is_some_and(|extension| extension == "json")
        {
            std::fs::remove_file(file).expect("remove metric");
        }
    }
    let plans = paths.base_directory().join("app").join("plans");
    std::fs::create_dir_all(&plans).expect("plans dir");
    std::fs::write(
        plans.join("plan-1.json"),
        r#"{"Clips":[{"VideoInPts":"144000","VideoOutPtsExclusive":"320000"}]}"#,
    )
    .expect("plan-1");
    std::fs::write(
        plans.join("plan-2.json"),
        r#"{"Clips":[{"VideoInPts":"600000","VideoOutPtsExclusive":"700000"}]}"#,
    )
    .expect("plan-2");

    let _reopened = recorder_no_index(&paths);
    let record = metric_record(&paths, &source.sha256);
    assert_eq!(record.entries.len(), 2);
    assert!(record.entries.iter().all(|entry| entry.restored));
    let first = record
        .entries
        .iter()
        .find(|entry| entry.plan_id == "plan-1")
        .expect("plan-1");
    let second = record
        .entries
        .iter()
        .find(|entry| entry.plan_id == "plan-2")
        .expect("plan-2");
    assert_eq!(first.final_ranges[0].start_pts, 144_000);
    assert_eq!(second.final_ranges[0].start_pts, 600_000);
}

#[test]
fn 短縮の保存し直しで教師は直近の確定範囲になる() {
    // 監査 learn#8: 初回 [144000,320000) を [200000,320000) に短縮して保存し直すと、
    // 和集合ではなく直近の確定範囲が教師になる。履歴はコミットに残る。
    let (_root, paths) = make_paths();
    let source = source(&"8".repeat(64));
    let recorder = recorder_no_index(&paths);

    let first = plan(&source, vec![clip(144_000, 320_000, "clip01.mp4")]);
    recorder.record_commit(&first, &run(&first, true));

    let mut second = plan(&source, vec![clip(200_000, 320_000, "clip02.mp4")]);
    second.plan_id = "plan-2".to_string();
    recorder.record_commit(&second, &run(&second, true));

    let example = recorder
        .examples()
        .try_load(&source.sha256)
        .expect("学習例がある");
    assert_eq!(1, example.kept_ranges.len());
    assert_eq!(200_000, example.kept_ranges[0].start_pts);
    assert_eq!(320_000, example.kept_ranges[0].end_pts);
    assert_eq!(2, example.commits.len());
    assert!(!example.commits[0].is_resave, "初回は訂正ではない");
    assert!(example.commits[1].is_resave, "2 回目は開き直しの訂正");
    // 各コミットには保存時点の範囲が固定されている。
    assert_eq!(144_000, example.commits[0].ranges[0].start_pts);
    assert_eq!(200_000, example.commits[1].ranges[0].start_pts);
}

#[test]
fn ずらした保存し直しは和集合にせず直近の範囲を教師にする() {
    // 和集合なら [144000,400000) になるところ、訂正なので [200000,400000) が教師。
    let (_root, paths) = make_paths();
    let source = source(&"9".repeat(64));
    let recorder = recorder_no_index(&paths);

    let first = plan(&source, vec![clip(144_000, 320_000, "clip01.mp4")]);
    recorder.record_commit(&first, &run(&first, true));

    let mut second = plan(&source, vec![clip(200_000, 400_000, "clip02.mp4")]);
    second.plan_id = "plan-2".to_string();
    recorder.record_commit(&second, &run(&second, true));

    let example = recorder
        .examples()
        .try_load(&source.sha256)
        .expect("学習例がある");
    assert_eq!(1, example.kept_ranges.len());
    assert_eq!(200_000, example.kept_ranges[0].start_pts);
    assert_eq!(400_000, example.kept_ranges[0].end_pts);
    assert!(example.is_trainable(), "単一範囲の教師として残る");
}
