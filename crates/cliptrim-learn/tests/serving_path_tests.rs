//! `LearningServingPathTests` の 1:1 移植。
//! 「学習 → モデル保存 → 読み戻し → 提案」の経路が、学習時の評価と同じ答えを返すこと。

mod common;

use std::path::PathBuf;

use cliptrim_core::learning::examples::LearningRange;
use cliptrim_core::learning::models::prior::PositionPrior;
use cliptrim_core::learning::trainer::TrainerOptions;
use cliptrim_core::learning::{
    DateTimeOffset, TrainedModelKind, TrainingInput, decoder, features, trainer,
};
use cliptrim_learn::convert;
use cliptrim_storage::model_store::ModelStore;
use cliptrim_storage::paths::ClipTrimPaths;
use uuid::Uuid;

use common::synthetic;

struct Fixture {
    root: PathBuf,
    paths: ClipTrimPaths,
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir()
            .join("ClipTrim.ServingPath")
            .join(Uuid::new_v4().simple().to_string());
        let paths = ClipTrimPaths::from_root(&root);
        paths.ensure_directories().expect("ensure_directories");
        Self { root, paths }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn 採用したブースティング木を保存して読み戻しても提案できる() {
    let fixture = Fixture::new();
    let samples = synthetic::create(24, 777, 90.0, false);
    let examples: Vec<_> = samples
        .iter()
        .map(|sample| sample.example.clone())
        .collect();
    let signals: Vec<_> = samples
        .iter()
        .map(|sample| sample.signals.clone())
        .collect();

    // synthetic は core の LearningExample をそのまま作る。
    let result = trainer::train(
        &TrainingInput::from(examples.clone(), signals.clone()),
        None,
        DateTimeOffset::from_local(2026, 11, 13, 9, 0, 0, 9 * 60),
        Some(&TrainerOptions {
            maximum_trees: 60,
            ..TrainerOptions::default()
        }),
    );
    assert!(result.is_some());
    let result = result.unwrap();
    // 学習器（B-1 または B-2）が採用され、保存→読み戻し→提案で同じ確率を返すことを検証する。
    assert!(
        matches!(
            result.model.kind,
            TrainedModelKind::Logistic | TrainedModelKind::BoostedTrees
        ),
        "教師ありモデルが採用される: {:?}",
        result.model.kind
    );
    assert!(
        result
            .candidates
            .iter()
            .any(|c| c.kind == TrainedModelKind::BoostedTrees),
        "BoostedTrees 候補が評価されている"
    );

    let store = ModelStore::new(fixture.paths.clone()).expect("model store");
    let storage_model = convert::to_storage_model(&result.model);
    store.save(&storage_model).expect("save model");
    store
        .append_generation(&storage_model.model_id)
        .expect("generation");
    let loaded = store.try_load(&storage_model.model_id);

    assert!(loaded.is_some());
    let loaded = loaded.unwrap();
    assert!(loaded.is_valid());
    let loaded_core = convert::to_core_model(&loaded);
    assert!(loaded_core.to_scorer().is_some());

    // 提案サービスと同じ手順（層 A を学習例から組み立て → 採点 → 復号）で、全録画を提案する。
    let prior = PositionPrior::train(&examples, &signals).with_preferred_anchor(loaded_core.anchor);
    let mut hit = 0;
    let mut total = 0;
    for (i, sample) in samples.iter().enumerate() {
        let recording_features = features::build(&sample.signals);
        let seconds_per_tick = sample.signals.header.video_time_base_numerator as f64
            / sample.signals.header.video_time_base_denominator as f64;

        let served = loaded_core.score(&recording_features, &prior, seconds_per_tick);
        let in_memory = result
            .model
            .score(&recording_features, &prior, seconds_per_tick);
        assert_eq!(in_memory.len(), served.len());
        for row in 0..served.len() {
            assert!(
                (in_memory[row] - served[row]).abs() < 1e-9,
                "row {row}: in-memory {} vs served {}",
                in_memory[row],
                served[row]
            );
        }

        let ranges = decoder::decode_ranges(&recording_features, &served, &loaded_core.decoder);
        for kept in &examples[i].kept_ranges {
            total += 1;
            if ranges.iter().any(|range| {
                LearningRange::iou(
                    &LearningRange::new(range.start_pts, range.end_pts_exclusive),
                    kept,
                ) >= 0.5
            }) {
                hit += 1;
            }
        }
    }

    assert!(total > 0);
    assert!(
        hit as f64 / total as f64 >= 0.7,
        "提案が正解のクリップに当たった割合: {hit}/{total}"
    );
}
