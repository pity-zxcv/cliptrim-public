//! `LearningContinuationTests` の 1:1 移植。
//! 継続学習の運用（計画書 §5.5・§5.7・§7.3 と §9 M4）: 昇格・降格、直近 10 本の実績、
//! 除外、直列化、fail-open。

mod common;

use std::path::Path;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};

use cliptrim_core::learning::{
    AutomationLevel, AutomationThresholds, LearningPanelView, RecentOutcomeSummary, recent_sentence,
};
use cliptrim_core::progress::ExportProgress;
use cliptrim_core::{
    ExportClip, ExportClipResult, ExportPlan, ExportRunResult, PacketEntry, PacketFlags,
    PacketIndex, PacketTrack, SourceIdentity, StreamDescriptor, StreamKind, TimeBase, Timestamp,
    VideoSelection, VideoStreamInfo,
};
use cliptrim_learn::export_service::LearningExportService;
use cliptrim_learn::settings::AppSettingsAutomationLevels;
use cliptrim_learn::shared_task::TaskFailure;
use cliptrim_learn::signal_cache::LearningSignalCache;
use cliptrim_learn::suggestion::{AutomationLevelSettingsSource, LearningSuggestionService};
use cliptrim_learn::trainer::LearningTrainer;
use cliptrim_storage::dotnet_time::DateTimeOffset;
use cliptrim_storage::feature_store::FeatureStore;
use cliptrim_storage::learning_domain::{
    LearningCommit, LearningExample, LearningOutcome, LearningOutcomeResult, LearningRange,
    LearningSuggestion,
};
use cliptrim_storage::learning_store::LearningExampleStore;
use cliptrim_storage::model::{
    DecoderParameters, EvaluationMetrics, FEATURE_COUNT, FEATURE_SET_VERSION, PositionAnchor,
    TrainedModel, TrainedModelKind,
};
use cliptrim_storage::model_store::ModelStore;
use cliptrim_storage::paths::ClipTrimPaths;
use cliptrim_storage::settings::AppSettingsStore;
use uuid::Uuid;

use common::helpers::{core_recorded_at, hex_sha, recorded_at, signals};

struct Fixture {
    root: PathBuf,
    paths: ClipTrimPaths,
    examples: Arc<LearningExampleStore>,
    features: Arc<FeatureStore>,
    models: Arc<ModelStore>,
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir()
            .join("ClipTrim.Continuation")
            .join(Uuid::new_v4().simple().to_string());
        let paths = ClipTrimPaths::from_root(&root);
        paths.ensure_directories().expect("ensure_directories");
        let examples = Arc::new(LearningExampleStore::new(paths.clone()).expect("examples"));
        let features = Arc::new(FeatureStore::new(paths.clone()).expect("features"));
        let models = Arc::new(ModelStore::new(paths.clone()).expect("models"));
        Self {
            root,
            paths,
            examples,
            features,
            models,
        }
    }

    /// 実績（コミット）付きの学習例を `count` 本ためる。
    fn seed_examples(&self, count: i32) {
        for i in 0..count {
            let sha = hex_sha(i);
            self.examples
                .save(&example_committed(
                    &sha,
                    i,
                    commit(LearningOutcomeResult::Accepted, 0, 0),
                ))
                .expect("save example");
            self.features.save(&sha, &signals(i)).expect("save signals");
        }
    }

    fn service(&self) -> Arc<LearningSuggestionService> {
        self.service_with(None)
    }

    fn service_with(
        &self,
        level_settings: Option<Arc<dyn cliptrim_learn::suggestion::AutomationLevelSettingsSource>>,
    ) -> Arc<LearningSuggestionService> {
        let signals = Arc::new(LearningSignalCache::new(Arc::new(|_| {
            Err(TaskFailure::new("no signals in test"))
        })));
        LearningSuggestionService::new(
            self.examples.clone(),
            self.features.clone(),
            self.models.clone(),
            level_settings,
            signals,
        )
    }

    /// `UseModel`（C#）: モデルを採用したのと同じ経路にする。
    fn use_model(&self, service: &LearningSuggestionService, model_id: &str, recall: f64) {
        self.models
            .save(&model(model_id, recall))
            .expect("save model");
        self.models.append_generation(model_id).expect("generation");
        service.invalidate_model();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn 実績に応じてレベルが1段ずつ動く() {
    let fixture = Fixture::new();
    // 30 本ためる（レベル 3 の条件「30 本以上」を満たす。CV 値はモデル側で与える）。
    fixture.seed_examples(30);
    let service = fixture.service();

    // 目標はレベル 3（30 本・再現率 0.95・境界 0・直近 10 本は無修正）だが、1 段ずつ。
    fixture.use_model(&service, "model-step-1", 0.95);
    let first = service.panel();
    assert_eq!(AutomationLevel::Suggest, first.level);
    assert_eq!("学習 30 本・提案", first.headline);
    assert!(first.notice.is_some());
    assert!(first.notice.unwrap().contains("上げました"));
    assert_eq!(Some(AutomationLevel::Draft), first.next_level);
    assert_eq!(
        AutomationThresholds::default().draft_examples,
        first.required_example_count
    );

    fixture.use_model(&service, "model-step-2", 0.95);
    let second = service.panel();
    assert_eq!(AutomationLevel::Draft, second.level);
    assert!(second.notice.unwrap().contains("上げました"));

    fixture.use_model(&service, "model-step-3", 0.95);
    let third = service.panel();
    assert_eq!(AutomationLevel::Queue, third.level);
    assert!(third.next_level.is_none());
    let notice = third.notice.expect("notice");
    assert!(notice.contains("上げました"));
    assert!(notice.contains("連続確認"));

    // 実績が条件を割ったモデルが採用されたら 1 段下げる（目標は 0 でも 1 段だけ）。
    fixture.use_model(&service, "model-step-4", 0.50);
    let demoted = service.panel();
    assert_eq!(AutomationLevel::Draft, demoted.level);
    assert!(demoted.notice.is_some());
    assert!(demoted.notice.unwrap().contains("下げました"));
}

#[test]
fn 上限で固定したレベルを超えない() {
    let fixture = Fixture::new();
    fixture.seed_examples(30);

    // 設定で「提案まで」に固定する（計画書 §5.7 の「上限レベルを設定で固定」）。
    let settings = AppSettingsStore::new(fixture.paths.clone());
    settings.set_automation_level_cap(AutomationLevel::Suggest as i32);
    settings.save();
    let levels = AppSettingsAutomationLevels::new(settings);
    assert_eq!(AutomationLevel::Suggest, levels.current().cap);

    let service = fixture.service_with(Some(Arc::new(levels)));

    fixture.use_model(&service, "model-capped-1", 0.95);
    let first = service.panel();
    assert_eq!(AutomationLevel::Suggest, first.level);
    assert!(first.limited_by_cap);
    assert!(!first.demoted, "上限で止めただけなので降格ではない");

    // モデルが何度変わっても上限を超えない。
    fixture.use_model(&service, "model-capped-2", 0.95);
    fixture.use_model(&service, "model-capped-3", 0.95);
    assert_eq!(AutomationLevel::Suggest, service.panel().level);
    assert_eq!(AutomationLevel::Suggest, service.current().level);
}

#[test]
fn 上限レベルは設定から変えられて判定に効く() {
    let fixture = Fixture::new();
    fixture.seed_examples(30);

    let store = AppSettingsStore::new(fixture.paths.clone());
    let levels = Arc::new(AppSettingsAutomationLevels::new(store));
    let service = fixture.service_with(Some(
        levels.clone() as Arc<dyn AutomationLevelSettingsSource>
    ));
    fixture.use_model(&service, "model-cap-1", 0.95);

    // 既定（上限なし）では 1 段ずつ上がる。
    assert_eq!(AutomationLevel::Queue as i32, levels.cap_raw());
    assert_eq!(AutomationLevel::Suggest, service.panel().level);

    // 「収集中まで」に固定すると、目標が連続確認でも収集中で止まる（降格ではない）。
    levels.set_cap(AutomationLevel::Collecting);

    let capped = service.panel();
    assert_eq!(AutomationLevel::Collecting, capped.cap);
    assert_eq!(AutomationLevel::Collecting, capped.level);
    assert!(capped.limited_by_cap);
    assert!(!capped.demoted);
    assert!(capped.notice.is_none());
    assert_eq!("学習 30 本・収集中", capped.headline);
}

#[test]
fn 学習パネルの直近10本の文が組み立てられる() {
    let fixture = Fixture::new();
    // 無修正 3 本・境界 1 の編集 3 本・境界 3 の編集 4 本（ずれの中央値は 1）。
    let mut index = 0;
    for _ in 0..3 {
        fixture
            .examples
            .save(&example_committed(
                &hex_sha(index),
                index,
                commit(LearningOutcomeResult::Accepted, 0, 0),
            ))
            .expect("save");
        index += 1;
    }
    for _ in 0..3 {
        fixture
            .examples
            .save(&example_committed(
                &hex_sha(index),
                index,
                commit(LearningOutcomeResult::Edited, 1, 0),
            ))
            .expect("save");
        index += 1;
    }
    for _ in 0..4 {
        fixture
            .examples
            .save(&example_committed(
                &hex_sha(index),
                index,
                commit(LearningOutcomeResult::Edited, 3, 1),
            ))
            .expect("save");
        index += 1;
    }

    let service = fixture.service();
    let panel = service.panel();

    assert_eq!(10, panel.recent.recording_count);
    assert_eq!(3, panel.recent.unchanged_count);
    assert_eq!(7, panel.recent.edited_count);
    assert!((panel.recent.boundary_error_median_segments - 1.0).abs() < 0.0005);
    assert_eq!(4, panel.recent.manual_added);
    assert_eq!(
        "そのまま使えた 3 本／境界のずれ 中央値 1 つ／見逃し 4 場面",
        panel.recent_sentence
    );

    // 実績が無いときは 0 本に見せない。
    let empty = recent_sentence(&RecentOutcomeSummary::empty());
    assert_eq!("直近 10 本の実績はまだありません", empty);
}

#[test]
fn この録画を除外すると以降の学習に使われない() {
    let fixture = Fixture::new();
    fixture.seed_examples(12);

    let service = fixture.service();
    let invalidate = service.clone();
    let trainer = LearningTrainer::new(
        fixture.examples.clone(),
        fixture.features.clone(),
        fixture.models.clone(),
        Some(Arc::new(move || invalidate.invalidate_model())),
    );

    let excluded = hex_sha(0);
    assert!(service.exclude_from_training(&excluded));
    assert!(
        !service.exclude_from_training(&excluded),
        "すでに除外済みなら false"
    );
    assert!(
        fixture
            .examples
            .try_load(&excluded)
            .unwrap()
            .excluded_from_training
    );
    // 記録は消さない（戻せるようにする）。
    assert!(fixture.examples.try_load(&excluded).is_some());
    assert!(fixture.features.exists(&excluded), "特徴量は残す");

    assert!(trainer.train_once(&|| false));
    let after_exclude = fixture
        .models
        .try_load(&fixture.models.current_model_id().unwrap());
    assert!(after_exclude.is_some());
    let after_exclude = after_exclude.unwrap();
    assert_eq!(11, after_exclude.example_count);
    assert!(!after_exclude.source_sha256.contains(&excluded));

    // 戻せば再び学習に使われる。
    assert!(service.include_in_training(&excluded));
    assert!(
        !fixture
            .examples
            .try_load(&excluded)
            .unwrap()
            .excluded_from_training
    );
    assert!(trainer.train_once(&|| false));
    let after_include = fixture
        .models
        .try_load(&fixture.models.current_model_id().unwrap());
    assert!(after_include.is_some());
    let after_include = after_include.unwrap();
    assert_eq!(12, after_include.example_count);
    assert!(after_include.source_sha256.contains(&excluded));
}

/// 試験用モデルを構造的に有効な BoostedTrees 種へ変える。
/// 層 B-2 は 20 本未満では交差検証に出ないので、12 本のデータでは同分割の
/// 評価が無く、採用判定は保存された成績へのフォールバックになる（監査 learn#6）。
fn into_trees(mut model: TrainedModel) -> TrainedModel {
    model.kind = TrainedModelKind::BoostedTrees;
    // 層 B の有効性検査は mean/scale が column_count 以上を要求する。
    let width = model.column_count.max(0) as usize;
    model.mean = vec![0.0; width];
    model.scale = vec![1.0; width];
    model.nodes = vec![cliptrim_storage::model::TreeSplit {
        feature: -1,
        threshold: 0.0,
        left: -1,
        right: -1,
        value: 0.0,
    }];
    model.tree_roots = vec![0];
    model.tree_weights = vec![0.0];
    model
}

#[test]
fn 現行モデルより悪いチャレンジャーは採用されない() {
    let fixture = Fixture::new();
    fixture.seed_examples(12);

    // 現行モデルを「とても良い」ことにする（実データの 0.49 とは関係なく、判定だけを見る）。
    // BoostedTrees 種にして同分割評価を外し、フォールバック経路で据え置きを起こす。
    let champion = into_trees(model("model-champion", 0.99));
    fixture.models.save(&champion).expect("save");
    fixture
        .models
        .append_generation("model-champion")
        .expect("gen");

    let trainer = LearningTrainer::new(
        fixture.examples.clone(),
        fixture.features.clone(),
        fixture.models.clone(),
        None,
    );
    trainer.set_log(Box::new(|_| {}));
    assert!(trainer.train_once(&|| false));

    // 据え置き: 採用モデルの ID も世代の鎖も変わらない。
    assert_eq!(
        Some("model-champion".to_string()),
        fixture.models.current_model_id()
    );
    assert_eq!(1, fixture.models.generations().len());

    // 現行が「学習できていない」状態なら、チャレンジャーを使う（鎖へ積む）。
    let weak = into_trees(model("model-weak", 0.0));
    fixture.models.save(&weak).expect("save");
    fixture.models.append_generation("model-weak").expect("gen");
    let retrained = LearningTrainer::new(
        fixture.examples.clone(),
        fixture.features.clone(),
        fixture.models.clone(),
        None,
    );
    retrained.set_log(Box::new(|_| {}));
    assert!(retrained.train_once(&|| false));

    let adopted = fixture.models.current_model_id();
    assert!(adopted.is_some());
    let adopted = adopted.unwrap();
    assert_ne!("model-weak", adopted);
    // 鎖は「採用したモデルの履歴」: 現行（据え置き）→ 現行を弱いモデルへ差し替え → 採用。
    assert_eq!(3, fixture.models.generations().len());
    assert_eq!(adopted, *fixture.models.generations().last().unwrap());
    assert!(fixture.models.try_load(&adopted).is_some());
}

#[test]
fn 除外と復帰で再学習が予約される() {
    // 監査 learn#7: 除外時は影響を受ける世代を利用対象から外して再学習を予約する。
    let fixture = Fixture::new();
    fixture.seed_examples(12);
    let service = fixture.service();

    let (tx, rx) = std::sync::mpsc::channel();
    service.on_retrain_requested(Box::new(move || {
        tx.send(()).unwrap();
    }));
    let target = hex_sha(3);
    assert!(service.exclude_from_training(&target));
    rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap();
    assert!(!service.exclude_from_training(&target));
    assert!(
        rx.recv_timeout(std::time::Duration::from_millis(50))
            .is_err()
    );
    assert!(service.include_in_training(&target));
    rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap();
}

#[test]
fn パネルの口からこの録画を除外して戻せる() {
    let fixture = Fixture::new();
    fixture.seed_examples(12);

    // WinUI から見える口（ILearningPanelProvider）だけで操作できること。
    let panel = fixture.service();
    let target = hex_sha(3);

    assert!(panel.exclude_from_training(&target));
    assert!(
        fixture
            .examples
            .try_load(&target)
            .unwrap()
            .excluded_from_training
    );
    // 除外しても「直近 10 本の実績」は消さない（実績は実際の使用なので残す）。
    assert_eq!(10, panel.panel().recent.recording_count);
    // 学習例の数は「学習に使える本数」なので 1 本減る。
    assert_eq!(11, panel.panel().example_count);

    assert!(panel.include_in_training(&target));
    assert!(
        !fixture
            .examples
            .try_load(&target)
            .unwrap()
            .excluded_from_training
    );
    // 戻したので判定も 12 本に戻る（キャッシュが学習例の数で見分け直す）。
    assert_eq!(12, panel.panel().example_count);

    panel.forget_all();
    assert!(fixture.examples.load_all().is_empty());
    assert_eq!(AutomationLevel::Collecting, panel.panel().level);
}

#[test]
fn 設定を変えたら通知で最新の材料が届く() {
    let fixture = Fixture::new();
    fixture.seed_examples(30);

    let store = AppSettingsStore::new(fixture.paths.clone());
    let levels = Arc::new(AppSettingsAutomationLevels::new(store));
    let service = fixture.service_with(Some(
        levels.clone() as Arc<dyn AutomationLevelSettingsSource>
    ));
    fixture.use_model(&service, "model-notify-1", 0.95);

    let received = Arc::new(Mutex::new(Vec::<LearningPanelView>::new()));
    let received_sink = received.clone();
    service.on_panel_changed(Box::new(move |view| {
        received_sink.lock().unwrap().push(view.clone());
    }));

    service.notify_changed();

    {
        let received = received.lock().unwrap();
        assert_eq!(1, received.len());
        assert_eq!(service.panel().headline, received[0].headline);
        assert_eq!(AutomationLevel::Suggest, received[0].level);
    }

    // 上限を変えてから通知すれば、ほかの購読者（通知帯など）も新しい上限を受け取る。
    levels.set_cap(AutomationLevel::Collecting);
    service.notify_changed();

    let received = received.lock().unwrap();
    assert_eq!(2, received.len());
    let after_cap = &received[1];
    assert_eq!(AutomationLevel::Collecting, after_cap.cap);
    assert_eq!(AutomationLevel::Collecting, after_cap.level);
    assert!(after_cap.limited_by_cap);
}

#[test]
fn 学習が多重に走らない() {
    let fixture = Fixture::new();
    fixture.seed_examples(12);

    // 学習の実行中（trainer の直列化の内側）を試験から見つける。
    // Log は学習の本体の中で呼ばれるので、ここで一旦止める。
    let entered = Arc::new((Mutex::new(false), Condvar::new()));
    let release = Arc::new((Mutex::new(false), Condvar::new()));
    let entered_in = entered.clone();
    let release_in = release.clone();
    let trainer = LearningTrainer::new(
        fixture.examples.clone(),
        fixture.features.clone(),
        fixture.models.clone(),
        None,
    );
    trainer.set_log(Box::new(move |_| {
        {
            let (lock, cvar) = &*entered_in;
            *lock.lock().unwrap() = true;
            cvar.notify_all();
        }
        let (lock, cvar) = &*release_in;
        let mut open = lock.lock().unwrap();
        while !*open {
            open = cvar.wait(open).unwrap();
        }
    }));

    let trainer = Arc::new(trainer);
    let trainer_in = trainer.clone();
    let first = std::thread::spawn(move || trainer_in.train_once(&|| false));
    {
        let (lock, cvar) = &*entered;
        let mut seen = lock.lock().unwrap();
        while !*seen {
            seen = cvar.wait(seen).unwrap();
        }
    }
    assert!(trainer.is_running(), "学習が走っている");

    // 2 回目は走らせずに false を返す（保存のたびに積み上がらない）。
    let second = trainer.train_once(&|| false);
    assert!(!second);

    {
        let (lock, cvar) = &*release;
        *lock.lock().unwrap() = true;
        cvar.notify_all();
    }
    assert!(first.join().expect("train thread"), "1 回目は走り切る");
    assert!(!trainer.is_running());
    assert_eq!(1, fixture.models.generations().len());
}

#[test]
fn 学習が例外を投げても学習の呼び出しは例外にならない() {
    let fixture = Fixture::new();
    fixture.seed_examples(12);

    // 1) 学習の本体で例外を出す（モデル採用の通知で注入する）。例外は外へ出さず false を返す。
    let suggestions = fixture.service();
    suggestions.on_status_changed(Box::new(|_| panic!("学習の途中で失敗")));
    let invalidate = suggestions.clone();
    let throwing = LearningTrainer::new(
        fixture.examples.clone(),
        fixture.features.clone(),
        fixture.models.clone(),
        Some(Arc::new(move || invalidate.invalidate_model())),
    );

    let ran = throwing.train_once(&|| false);

    assert!(!ran);
    // 呼び出しは例外にならない（保存・編集は続けられる。I5）。

    // 2) ログの失敗では学習を止めない（ログは診断の付属物）。
    let logged = LearningTrainer::new(
        fixture.examples.clone(),
        fixture.features.clone(),
        fixture.models.clone(),
        None,
    );
    logged.set_log(Box::new(|_| panic!("ログの失敗")));

    assert!(
        logged.train_once(&|| false),
        "ログが壊れていても学習は走り切る"
    );
}

#[test]
fn 学習が例外を投げても保存は成功する() {
    let fixture = Fixture::new();
    let source = source_identity(&"a".repeat(64));
    let plan = plan(&source, clip(144_000, 320_000));
    let signals_cache = Arc::new(LearningSignalCache::new(Arc::new(|_| {
        Err(TaskFailure::new("no signals"))
    })));
    let recorder = cliptrim_learn::recorder::LearningRecorder::new(
        fixture.paths.clone(),
        Some(Arc::new(|_| None)),
        signals_cache,
    )
    .expect("recorder");
    // 再学習の契機（保存成功の通知）で例外を出す。保存は既に成功している。
    recorder.on_retrain_requested(Box::new(|| panic!("再学習が失敗")));

    // 保存が成功したことにするだけの IExportService。
    let stub: cliptrim_learn::export_service::ExportRunner =
        Arc::new(|plan, _progress| Ok(run_result(plan)));
    let mut export = LearningExportService::new(stub, Some(recorder.clone()));
    export.set_log(Box::new(|_| {}));

    let result = export.run(&plan, &|_: &ExportProgress| {}).expect("export");

    assert!(result.all_succeeded(), "保存の結果は変わらない");
    let example = recorder.examples().try_load(&source.sha256);
    assert!(example.is_some());
    let example = example.unwrap();
    assert!(
        !example.kept_ranges.is_empty(),
        "学習の失敗でラベルを失わない"
    );
    assert_eq!(1, example.kept_ranges.len());
    assert_eq!(144_000, example.kept_ranges[0].start_pts);
    assert_eq!(320_000, example.kept_ranges[0].end_pts);
}

#[test]
fn 再学習要求は特徴量の保存後に届く() {
    let fixture = Fixture::new();
    let sha = "ab".repeat(32);
    let source = source_identity(&sha);
    let plan = plan(&source, clip(144_000, 320_000));

    // 抽出を試験側で止められるようにし、録画を開いた時点のウォームアップを再現する。
    let release = Arc::new((Mutex::new(false), Condvar::new()));
    let release_in = release.clone();
    let extractor: cliptrim_learn::signal_cache::SignalExtractor = Arc::new(move |_| {
        let (lock, cvar) = &*release_in;
        let mut open = lock.lock().unwrap();
        while !*open {
            open = cvar.wait(open).unwrap();
        }
        Ok(signals(0))
    });
    let signal_cache = Arc::new(LearningSignalCache::new(extractor));
    signal_cache.get_or_start(&minimal_index(&source));

    let recorder = cliptrim_learn::recorder::LearningRecorder::new(
        fixture.paths.clone(),
        Some(Arc::new(|_| None)),
        signal_cache,
    )
    .expect("recorder");
    let notified = Arc::new((Mutex::new(false), Condvar::new()));
    let notified_in = notified.clone();
    let features_in = fixture.features.clone();
    let sha_in = sha.clone();
    recorder.on_retrain_requested(Box::new(move || {
        assert!(
            features_in.exists(&sha_in),
            "再学習要求の時点で特徴量がディスクにある"
        );
        let (lock, cvar) = &*notified_in;
        *lock.lock().unwrap() = true;
        cvar.notify_all();
    }));

    let runner: cliptrim_learn::export_service::ExportRunner =
        Arc::new(|plan, _progress| Ok(run_result(plan)));
    let mut export = LearningExportService::new(runner, Some(recorder));
    export.set_log(Box::new(|_| {}));
    export.run(&plan, &|_: &ExportProgress| {}).expect("export");

    // 通知がまだ来ないことを確認してから抽出を終わらせる（完了待ちは notify 側）。
    assert!(!*notified.0.lock().unwrap(), "抽出中に再学習へ進まない");
    {
        let (lock, cvar) = &*release;
        *lock.lock().unwrap() = true;
        cvar.notify_all();
    }
    let (lock, cvar) = &*notified;
    let (seen, _) = cvar
        .wait_timeout_while(
            lock.lock().unwrap(),
            std::time::Duration::from_secs(5),
            |flag| !*flag,
        )
        .unwrap();
    assert!(*seen, "再学習要求が来ない");
}

fn minimal_index(source: &SourceIdentity) -> PacketIndex {
    let time_base = TimeBase::new(1, 15360).expect("time base");
    let packets = vec![PacketEntry {
        ordinal: 0,
        pts: 0,
        dts: 0,
        duration: 64,
        file_offset: 0,
        size: 1000,
        flags: PacketFlags::KEY.raw(),
    }];
    let descriptor = StreamDescriptor {
        index: 0,
        kind: StreamKind::Video,
        codec_name: "hevc".into(),
        codec_tag: "hev1".into(),
        time_base,
        duration_ticks: Some(64),
        codec_config_hash: "sha256:video".into(),
        video: Some(VideoStreamInfo {
            width: 2560,
            height: 1440,
            coded_width: 2560,
            coded_height: 1440,
            pixel_format: "yuv420p".into(),
            profile: "Main".into(),
            level: Some(153),
            color_range: "tv".into(),
            color_space: "bt709".into(),
            color_transfer: "bt709".into(),
            color_primaries: "bt709".into(),
            sample_aspect_ratio: "1:1".into(),
            display_aspect_ratio: "16:9".into(),
            has_b_frames: false,
            average_frame_rate: "240/1".into(),
            extradata_size: 0,
        }),
        audio: None,
        language: None,
        handler_name: None,
        is_default: true,
    };
    PacketIndex::new(
        source.clone(),
        vec![PacketTrack::new(descriptor, packets)],
        vec![0],
        time_base,
    )
    .expect("index")
}

// ---- 補助 ----

/// `Model(id, recall)`（C#）: 実績をモデル側で与える試験用モデル。
fn model(id: &str, recall: f64) -> TrainedModel {
    let metrics = EvaluationMetrics {
        clip_recall: recall,
        clip_precision: recall,
        boundary_error_median_segments: 0.0,
        recording_count: 30,
        true_positive: 30,
        ..EvaluationMetrics::empty()
    };

    TrainedModel {
        model_id: id.to_string(),
        created_at: DateTimeOffset::new(core_recorded_at().utc_ticks(), 9 * 60),
        kind: TrainedModelKind::PositionPrior,
        feature_schema_version: FEATURE_SET_VERSION,
        column_count: FEATURE_COUNT as i32 + 1,
        anchor: PositionAnchor::FromEnd,
        example_count: 30,
        source_sha256: (0..30).map(hex_sha).collect(),
        mean: vec![0.0; FEATURE_COUNT],
        scale: vec![1.0; FEATURE_COUNT],
        weights: Vec::new(),
        initial_logit: 0.0,
        learning_rate: 0.0,
        nodes: Vec::new(),
        tree_roots: Vec::new(),
        tree_weights: Vec::new(),
        calibration_a: 1.0,
        calibration_b: 0.0,
        decoder: DecoderParameters::default(),
        metrics,
        baseline_metrics: EvaluationMetrics::empty(),
        reasons: Vec::new(),
    }
}

fn source_identity(sha: &str) -> SourceIdentity {
    SourceIdentity::new(
        Path::new(r"D:\obs")
            .join("Replay 2026-11-07 15-13-25.mp4")
            .to_string_lossy()
            .into_owned(),
        "1A2B3C4D",
        "0123456789ABCDEF",
        2_378_388_311,
        Timestamp::from_utc_ticks(core_recorded_at().utc_ticks()),
        Timestamp::from_utc_ticks(core_recorded_at().utc_ticks()),
        sha,
    )
}

fn clip(start: i64, end: i64) -> ExportClip {
    ExportClip {
        range_id: Uuid::new_v4(),
        output_file_name: "clip01.mp4".to_string(),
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

fn plan(source: &SourceIdentity, clip: ExportClip) -> ExportPlan {
    ExportPlan {
        plan_id: "plan-1".to_string(),
        source: source.clone(),
        index_version: 1,
        edit_revision: 1,
        movie_time_base: TimeBase::new(1, 15360).expect("time base"),
        output_directory: r"D:\obs\Clips".to_string(),
        clips: vec![clip],
        created_at: Timestamp::from_utc_ticks(639_000_100_000_000_000),
    }
}

fn run_result(plan: &ExportPlan) -> ExportRunResult {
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
                succeeded: true,
                size: 2048,
                verification: None,
                error_code: None,
                error_message: None,
                audio_priming_mode: None,
                effective_clip: None,
            })
            .collect(),
        cancelled: false,
        completed_at: Timestamp::from_utc_ticks(639_000_100_100_000_000),
    }
}

/// `Commit(result, shift, manualAdded)`（C#）。
fn commit(result: LearningOutcomeResult, shift: i32, manual_added: i32) -> LearningCommit {
    let outcome = LearningOutcome {
        suggestion_id: Uuid::new_v4(),
        result,
        start_shift_segments: shift,
        end_shift_segments: shift,
    };
    LearningCommit {
        plan_id: format!("plan-{}", &Uuid::new_v4().simple().to_string()[..8]),
        committed_at: DateTimeOffset::new(core_recorded_at().utc_ticks(), 9 * 60),
        suggestion: Some(LearningSuggestion {
            model_id: "model-1".to_string(),
            level: "Suggest".to_string(),
            ranges: vec![LearningRange::new(144_000, 320_000)],
        }),
        outcomes: vec![outcome],
        manual_added,
        ranges: vec![LearningRange::new(144_000, 320_000)],
        is_resave: false,
    }
}

/// `Example(sha, seed, commit)`（C#）。このファイルの例は kept が 144,000–320,000。
fn example_committed(sha: &str, seed: i32, commit: LearningCommit) -> LearningExample {
    let recorded_at = recorded_at();
    LearningExample {
        seconds_per_tick: None,
        source_sha256: sha.to_string(),
        file_name: "Replay 2026-11-07 15-13-25.mp4".to_string(),
        directory: r"D:\obs".to_string(),
        profile_key: r"D:\obs|Replay *-*-* *-*-*".to_string(),
        feature_schema_version: FEATURE_SET_VERSION,
        kept_ranges: vec![LearningRange::new(144_000, 320_000)],
        commits: vec![commit],
        excluded_from_training: false,
        first_recorded_at: recorded_at,
        updated_at: recorded_at.add_ms(seed as i64 * 60_000),
    }
}
