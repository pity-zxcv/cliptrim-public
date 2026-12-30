//! `LearningLoopTests` の 1:1 移植。
//! 学習の 1 周（保存 → 記録 → 再学習 → モデル採用 → 提案）を通しで確認する。

mod common;

use std::path::PathBuf;
use std::sync::Arc;

use cliptrim_core::learning::AutomationLevel;
use cliptrim_learn::shared_task::TaskFailure;
use cliptrim_learn::signal_cache::LearningSignalCache;
use cliptrim_learn::suggestion::LearningSuggestionService;
use cliptrim_learn::trainer::LearningTrainer;
use cliptrim_storage::feature_store::FeatureStore;
use cliptrim_storage::learning_store::LearningExampleStore;
use cliptrim_storage::model::{
    DecoderParameters, EvaluationMetrics, FEATURE_COUNT, FEATURE_SET_VERSION, PositionAnchor,
    TrainedModel, TrainedModelKind,
};
use cliptrim_storage::model_store::ModelStore;
use cliptrim_storage::paths::ClipTrimPaths;
use uuid::Uuid;

use common::helpers::{example, hex_sha, recorded_at, signals};

struct Fixture {
    root: PathBuf,
    examples: Arc<LearningExampleStore>,
    features: Arc<FeatureStore>,
    models: Arc<ModelStore>,
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir()
            .join("ClipTrim.LearningLoop")
            .join(Uuid::new_v4().simple().to_string());
        let paths = ClipTrimPaths::from_root(&root);
        paths.ensure_directories().expect("ensure directories");
        let examples = Arc::new(LearningExampleStore::new(paths.clone()).expect("examples"));
        let features = Arc::new(FeatureStore::new(paths.clone()).expect("features"));
        let models = Arc::new(ModelStore::new(paths.clone()).expect("models"));
        Self {
            root,
            examples,
            features,
            models,
        }
    }

    fn suggestion_service(&self) -> Arc<LearningSuggestionService> {
        let signals = Arc::new(LearningSignalCache::new(Arc::new(|_| {
            Err(TaskFailure::new("no signals in test"))
        })));
        LearningSuggestionService::new(
            self.examples.clone(),
            self.features.clone(),
            self.models.clone(),
            None,
            signals,
        )
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn 学習例をためて再学習するとモデルが採用され提案に使える() {
    let fixture = Fixture::new();

    // 1) 学習例と基礎信号を 12 本ためる（層 B-1 の下限 8 本を上回る）。
    for i in 0..12 {
        let sha = hex_sha(i);
        let example = example(&sha, i);
        fixture.examples.save(&example).expect("save example");
        fixture
            .features
            .save(&sha, &signals(i))
            .expect("save signals");
    }

    assert_eq!(
        12,
        fixture
            .examples
            .load_all()
            .iter()
            .filter(|example| example.is_trainable())
            .count()
    );

    // 2) 再学習する。
    let trainer = LearningTrainer::new(
        fixture.examples.clone(),
        fixture.features.clone(),
        fixture.models.clone(),
        None,
    );
    let ran = trainer.train_once(&|| false);

    assert!(ran, "学習が走る");
    let model_id = fixture.models.current_model_id();
    assert!(model_id.is_some());
    assert_eq!(1, fixture.models.generations().len());

    // 3) 採用したモデルは読み戻せる（これが以前は常に失敗していた）。
    let model_id = model_id.unwrap();
    let model = fixture.models.try_load(&model_id);
    assert!(model.is_some());
    let model = model.unwrap();
    assert!(model.is_valid());
    assert_eq!(model_id, model.model_id);

    // 4) 提案サービスがモデルを拾える。
    let suggestions = fixture.suggestion_service();
    let status = suggestions.current();
    assert_eq!(Some(model_id), status.model_id);
    assert_eq!(AutomationLevel::Collecting, status.level);
    assert!(status.summary.contains("12"), "summary: {}", status.summary);
}

#[test]
fn 学習例が足りなければモデルは作らない() {
    let fixture = Fixture::new();

    let sha = hex_sha(15);
    fixture.examples.save(&example(&sha, 0)).expect("save");
    fixture.features.save(&sha, &signals(0)).expect("save");

    let trainer = LearningTrainer::new(
        fixture.examples.clone(),
        fixture.features.clone(),
        fixture.models.clone(),
        None,
    );
    trainer.train_once(&|| false);

    assert!(fixture.models.current_model_id().is_none());
}

#[test]
fn 特徴が無い録画は学習から外れる() {
    let fixture = Fixture::new();

    for i in 0..12 {
        let sha = hex_sha(i);
        fixture.examples.save(&example(&sha, i)).expect("save");
        // 特徴は保存しない（元動画が消えて作り直せない状態）。
    }

    let trainer = LearningTrainer::new(
        fixture.examples.clone(),
        fixture.features.clone(),
        fixture.models.clone(),
        None,
    );
    trainer.train_once(&|| false);

    assert!(fixture.models.current_model_id().is_none());
}

#[test]
fn 巻き戻すと前のモデルに戻る() {
    let fixture = Fixture::new();
    let suggestions = fixture.suggestion_service();

    // モデル本体も保存する（鎖の ID だけあっても読み出せないと Current は null になる）。
    fixture.models.save(&model("model-1")).expect("save");
    fixture.models.append_generation("model-1").expect("gen");
    fixture.models.save(&model("model-2")).expect("save");
    fixture.models.append_generation("model-2").expect("gen");
    suggestions.invalidate_model();

    assert_eq!(Some("model-2".to_string()), suggestions.current().model_id);

    suggestions.rollback_model();

    assert_eq!(Some("model-1".to_string()), suggestions.current().model_id);
}

#[test]
fn 全消去で学習データもモデルも消える() {
    let fixture = Fixture::new();

    let sha = hex_sha(26);
    fixture.examples.save(&example(&sha, 0)).expect("save");
    fixture.features.save(&sha, &signals(0)).expect("save");
    fixture.models.save(&model("model-1")).expect("save");
    fixture.models.append_generation("model-1").expect("gen");

    let suggestions = fixture.suggestion_service();
    suggestions.forget_all();

    assert!(fixture.examples.load_all().is_empty());
    assert!(fixture.models.generations().is_empty());
    assert_eq!(AutomationLevel::Collecting, suggestions.current().level);
}

/// `Model(id)`（C#）: 有効な試験用モデル。
fn model(id: &str) -> TrainedModel {
    TrainedModel {
        model_id: id.to_string(),
        created_at: recorded_at(),
        kind: TrainedModelKind::PositionPrior,
        feature_schema_version: FEATURE_SET_VERSION,
        column_count: FEATURE_COUNT as i32 + 1,
        anchor: PositionAnchor::FromEnd,
        example_count: 12,
        source_sha256: Vec::new(),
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
        metrics: EvaluationMetrics::empty(),
        baseline_metrics: EvaluationMetrics::empty(),
        reasons: Vec::new(),
    }
}

#[test]
fn 旧形式の複数範囲例は再学習の入力に入らない() {
    let fixture = Fixture::new();

    // すべて単一範囲なら採用される状態を作り、1 本ずつ旧形式の 2 範囲例へ変える。
    for i in 0..12 {
        let sha = hex_sha(i);
        let mut saved = example(&sha, i);
        saved
            .kept_ranges
            .push(cliptrim_storage::learning_domain::LearningRange::new(
                500_000, 600_000,
            ));
        fixture.examples.save(&saved).expect("save example");
        fixture
            .features
            .save(&sha, &signals(i))
            .expect("save signals");
    }

    let trainer = LearningTrainer::new(
        fixture.examples.clone(),
        fixture.features.clone(),
        fixture.models.clone(),
        None,
    );
    trainer.train_once(&|| false);

    assert!(
        fixture.models.current_model_id().is_none(),
        "旧形式の複数範囲例だけでは学習しない"
    );
    assert_eq!(
        0,
        fixture
            .examples
            .load_all()
            .iter()
            .filter(|example| example.is_training_input())
            .count()
    );
}
