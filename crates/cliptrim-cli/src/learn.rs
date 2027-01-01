//! `cliptrim learn` — C# `LearnCommand` の移植。同じ引数・同じ JSON。
//! 学習データは `learning/` の下だけを対象にする（I7）。`cache/` には触らない。

use std::path::Path;

use cliptrim_core::learning::models::prior::{self, PositionPrior};
use cliptrim_core::learning::{self, decoder, features};
use cliptrim_media::CancelToken;
use cliptrim_media::analysis::BaseSignalExtractor;
use cliptrim_storage::domain::VerificationLevel;
use cliptrim_storage::dotnet_time::DateTimeOffset;
use cliptrim_storage::feature_store::FeatureStore;
use cliptrim_storage::learning_domain::{LearningExample, LearningProfile, LearningRange};
use cliptrim_storage::learning_metrics_store::{LearningMetricEntry, LearningMetricsStore};
use cliptrim_storage::learning_store::{LearningExampleStore, is_usable_key};
use cliptrim_storage::model_store::ModelStore;
use cliptrim_storage::paths::ClipTrimPaths;
use cliptrim_storage::receipts::OutputReceiptStore;
use cliptrim_storage::session::SessionStore;
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::{CommandLine, EXIT_ERROR, EXIT_SUCCESS, compute_sha256_with_progress, s, write_json};

/// `learn train` が学習を試みる最低本数（`LearningTrainer.MINIMUM_EXAMPLES` と同じ）。
const MINIMUM_EXAMPLES_FOR_TRAIN: usize = 3;

/// `ModelStore.Prune()` の保持世代数（`LearningTrainer::PRUNE_KEEP` と統一）。
const GENERATION_KEEP: i32 = 10;

pub fn run(line: &CommandLine) -> Result<u8, String> {
    let subcommand = line.argument(0);
    match subcommand {
        Some("status") => status(line),
        Some("import") => import(line),
        Some("eval") => eval(line),
        Some("train") => train(line),
        Some("suggest") => suggest(line),
        Some("metrics") => metrics_report(line),
        None => Err(
            "learn には status / import / eval / train / suggest / metrics のいずれかを指定してください。"
                .to_string(),
        ),
        Some(other) => Err(format!("learn の未知の副コマンドです: {other}")),
    }
}

fn paths(line: &CommandLine) -> ClipTrimPaths {
    ClipTrimPaths::from_base(line.value("data-dir"))
}

fn insert_optional(object: &mut Map<String, Value>, key: &str, value: Option<Value>) {
    if let Some(value) = value {
        object.insert(key.to_string(), value);
    }
}

fn round(value: f64, digits: i32) -> f64 {
    let scale = 10f64.powi(digits);
    let rounded = (value * scale).round() / scale;
    if rounded == 0.0 { 0.0 } else { rounded }
}

/// System.Text.Json は整数値の double を `0` / `1` のように小数点無しで書く。
/// serde_json は `0.0` と書くので、整数の double は整数として出す。
fn num(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        Value::from(value as i64)
    } else {
        Value::from(value)
    }
}

/// C# `DirectoryBytes`。存在しない・読めないエントリは 0 として数える。
fn directory_bytes(directory: &Path) -> i64 {
    let mut total = 0i64;
    let mut stack = vec![directory.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if let Ok(meta) = entry.metadata() {
                total += meta.len() as i64;
            }
        }
    }
    total
}

// ============================== status ==============================

fn status(line: &CommandLine) -> Result<u8, String> {
    let paths = paths(line);
    paths.ensure_directories().map_err(|e| e.to_string())?;
    let examples = LearningExampleStore::new(paths.clone()).map_err(|e| e.to_string())?;
    let features = FeatureStore::new(paths.clone()).map_err(|e| e.to_string())?;

    let all = examples.load_all();
    let trainable: Vec<&LearningExample> = all.iter().filter(|e| e.is_training_input()).collect();
    let with_features = trainable
        .iter()
        .filter(|e| features.try_load(&e.source_sha256).is_some())
        .count();
    let total_kept_seconds: f64 = trainable.iter().map(|e| e.kept_seconds()).sum();
    let latest = all.iter().max_by(|a, b| a.updated_at.cmp(&b.updated_at));

    let example_bytes = directory_bytes(paths.examples_directory());
    let feature_bytes = directory_bytes(paths.features_directory());
    let model_bytes = directory_bytes(paths.models_directory());

    let mut object = Map::new();
    object.insert("command".to_string(), Value::from("learn"));
    object.insert("subcommand".to_string(), Value::from("status"));
    object.insert(
        "learningDirectory".to_string(),
        Value::from(paths.learning_directory().to_string_lossy().into_owned()),
    );
    object.insert("examples".to_string(), Value::from(all.len() as i64));
    object.insert(
        "trainableExamples".to_string(),
        Value::from(trainable.len() as i64),
    );
    object.insert(
        "examplesWithFeatures".to_string(),
        Value::from(with_features as i64),
    );
    object.insert(
        "examplesMissingFeatures".to_string(),
        Value::from((trainable.len() - with_features) as i64),
    );
    object.insert("keptSeconds".to_string(), num(round(total_kept_seconds, 3)));
    let mut bytes = Map::new();
    bytes.insert("examples".to_string(), Value::from(example_bytes));
    bytes.insert("features".to_string(), Value::from(feature_bytes));
    bytes.insert("models".to_string(), Value::from(model_bytes));
    object.insert("bytes".to_string(), Value::Object(bytes));
    if let Some(latest) = latest {
        let mut latest_object = Map::new();
        latest_object.insert(
            "fileName".to_string(),
            Value::from(latest.file_name.clone()),
        );
        latest_object.insert(
            "directory".to_string(),
            Value::from(latest.directory.clone()),
        );
        latest_object.insert(
            "profileKey".to_string(),
            Value::from(latest.profile_key.clone()),
        );
        latest_object.insert(
            "keptRanges".to_string(),
            Value::from(latest.kept_ranges.len() as i64),
        );
        latest_object.insert(
            "commits".to_string(),
            Value::from(latest.commits.len() as i64),
        );
        latest_object.insert(
            "updatedAt".to_string(),
            Value::from(latest.updated_at.to_o_string()),
        );
        object.insert("latestExample".to_string(), Value::Object(latest_object));
    }

    write_json(object);

    eprintln!("学習データ: {}", paths.learning_directory().display());
    eprintln!(
        "  学習例: {} 本（学習に使える {} 本）",
        all.len(),
        trainable.len()
    );
    eprintln!(
        "  特徴量: あり {} 本 / 不足 {} 本",
        with_features,
        trainable.len() - with_features
    );
    eprintln!("  学習の合計: {}", format_seconds(total_kept_seconds));
    eprintln!(
        "  使用量: 例 {} / 特徴 {} / モデル {}",
        format_bytes(example_bytes),
        format_bytes(feature_bytes),
        format_bytes(model_bytes)
    );
    if let Some(latest) = latest {
        eprintln!(
            "  最新: {}（{} 区間、{}）",
            latest.file_name,
            latest.kept_ranges.len(),
            latest.updated_at.to_o_string()
        );
    }
    if trainable.len() < 5 {
        eprintln!(
            "  次のレベルまで: 学習例があと {} 本（提案は 5 本から）",
            5 - trainable.len()
        );
    }

    Ok(EXIT_SUCCESS)
}

fn format_seconds(seconds: f64) -> String {
    let total = seconds.max(0.0) as i64;
    format!(
        "{}:{:02}:{:02}",
        total / 3600,
        (total / 60) % 60,
        total % 60
    )
}

fn format_bytes(bytes: i64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
    }
}

// ============================== import ==============================

fn import(line: &CommandLine) -> Result<u8, String> {
    let paths = paths(line);
    paths.ensure_directories().map_err(|e| e.to_string())?;

    let sessions = SessionStore::new(paths.clone()).map_err(|e| e.to_string())?;
    let receipts = OutputReceiptStore::new(paths.clone()).map_err(|e| e.to_string())?;
    let examples = LearningExampleStore::new(paths.clone()).map_err(|e| e.to_string())?;
    let features = FeatureStore::new(paths.clone()).map_err(|e| e.to_string())?;

    let states = sessions.load_recent(usize::MAX);
    if states.is_empty() {
        eprintln!("セッションがありません。取り込むものがありません。");
        return Ok(EXIT_SUCCESS);
    }

    // 強検証（Strong）が通った receipt の範囲だけを取り込む（計画書 §4.4）。
    let verified_by_range: std::collections::HashSet<Uuid> = receipts
        .load_all()
        .into_iter()
        .filter(|r| r.verified && r.verified_level == VerificationLevel::Strong)
        .map(|r| r.range_id)
        .collect();

    let extractor = BaseSignalExtractor::with_native();

    let mut imported = 0i64;
    let mut skipped_no_source = 0i64;
    let mut skipped_no_ranges = 0i64;
    let mut skipped_multi_range = 0i64;
    let mut failed = 0i64;

    for state in &states {
        let source_path = state.source.canonical_path.clone();
        if source_path.trim().is_empty() || !Path::new(&source_path).is_file() {
            // 元動画を消した過去分は復元できない（計画書 §2 A1）。
            skipped_no_source += 1;
            continue;
        }

        let mut ranges: Vec<LearningRange> = Vec::new();
        for clip in &state.clips {
            let Ok(range_id) = Uuid::parse_str(clip.id.trim()) else {
                continue;
            };
            if !verified_by_range.contains(&range_id) {
                continue;
            }
            let (Some(start), Some(end)) = (&clip.start_pts, &clip.end_pts) else {
                continue;
            };
            let (Ok(start), Ok(end)) = (start.trim().parse::<i64>(), end.trim().parse::<i64>())
            else {
                continue;
            };
            if end > start {
                ranges.push(LearningRange::new(start, end));
            }
        }

        if ranges.is_empty() {
            skipped_no_ranges += 1;
            continue;
        }

        // 検証済みの範囲が結合前から複数ある録画は製品ルール上の学習対象外
        // （アプリと同じく複数範囲は学習に使わない。監査 2026-12-18 #2）。
        if ranges.len() > 1 {
            eprintln!(
                "[取り込み] 飛ばします: 検証済みの範囲が {} 件あります（複数範囲は学習対象外）",
                ranges.len()
            );
            skipped_multi_range += 1;
            continue;
        }

        let file_name = Path::new(&source_path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let directory = Path::new(&source_path)
            .parent()
            .map(|d| d.to_string_lossy().into_owned())
            .unwrap_or_default();
        eprintln!("[取り込み] {file_name}（{} 区間）", ranges.len());
        let result = (|| -> Result<(), String> {
            let sha256 = compute_sha256_with_progress(&source_path)?;
            if !is_usable_key(Some(&sha256)) {
                return Err("SHA-256 を確定できないため飛ばします。".to_string());
            }

            // 同じ録画を複数回取り込んでも範囲は和集合になる（重なりは結合）。
            let mut merged: Vec<LearningRange> = Vec::new();
            for range in &ranges {
                merged = LearningExample::merge(&merged, *range);
            }
            let now = DateTimeOffset::utc_now();
            let (name, dir) = (file_name.clone(), directory.clone());
            let profile_key = LearningProfile::create_key(Some(&dir), Some(&name));
            let cached = features.try_load(&sha256);
            let seconds_per_tick = cached.as_ref().map(|s| s.header.seconds_per_tick());
            let merged_for_update = merged.clone();
            let sha_for_update = sha256.clone();
            examples
                .update(
                    &sha256,
                    &move |current: Option<&LearningExample>| match current {
                        None => Some(LearningExample {
                            source_sha256: sha_for_update.clone(),
                            file_name: name.clone(),
                            directory: dir.clone(),
                            profile_key: profile_key.clone(),
                            feature_schema_version:
                                cliptrim_core::learning::BaseSignals::FEATURE_SCHEMA_VERSION,
                            seconds_per_tick,
                            kept_ranges: merged_for_update.clone(),
                            commits: Vec::new(),
                            excluded_from_training: merged_for_update.len() >= 2,
                            first_recorded_at: now,
                            updated_at: now,
                        }),
                        Some(current) => {
                            let mut union = current.kept_ranges.clone();
                            for range in &merged_for_update {
                                union = LearningExample::merge(&union, *range);
                            }
                            let mut updated = current.clone();
                            let became_multiple = union.len() >= 2;
                            updated.seconds_per_tick =
                                seconds_per_tick.or(current.seconds_per_tick);
                            updated.kept_ranges = union;
                            if became_multiple {
                                updated.excluded_from_training = true;
                            }
                            updated.updated_at = now;
                            Some(updated)
                        }
                    },
                )
                .map_err(|e| e.to_string())?;
            // 特徴抽出が失敗しても、検証済みの範囲は取り込み済みにしておく。
            if cached.is_none() {
                let index = crate::tooling::build_index(&source_path).map_err(|e| e.to_string())?;
                let tb = index.video().time_base();
                let tick = tb.numerator() as f64 / tb.denominator() as f64;
                examples
                    .update(&sha256, &|current| {
                        let mut row = current?.clone();
                        row.seconds_per_tick = Some(tick);
                        Some(row)
                    })
                    .map_err(|e| e.to_string())?;
                let extracted = extractor
                    .extract(&index, None, CancelToken::none())
                    .map_err(|e| e.to_string())?;
                features
                    .save(&sha256, &extracted)
                    .map_err(|e| e.to_string())?;
                eprintln!(
                    "  特徴量: {} セグメント / 音声 {} トラック",
                    extracted.grid.count(),
                    extracted.audio.len()
                );
            }
            Ok(())
        })();

        match result {
            Ok(()) => imported += 1,
            Err(error) => {
                eprintln!("  失敗: {error}");
                failed += 1;
            }
        }
    }

    let example_count = examples.load_all().len();
    let mut object = Map::new();
    object.insert("command".to_string(), Value::from("learn"));
    object.insert("subcommand".to_string(), Value::from("import"));
    object.insert(
        "learningDirectory".to_string(),
        Value::from(paths.learning_directory().to_string_lossy().into_owned()),
    );
    object.insert("imported".to_string(), Value::from(imported));
    object.insert(
        "skippedNoSource".to_string(),
        Value::from(skipped_no_source),
    );
    object.insert(
        "skippedNoRanges".to_string(),
        Value::from(skipped_no_ranges),
    );
    object.insert(
        "skippedMultiRange".to_string(),
        Value::from(skipped_multi_range),
    );
    object.insert("failed".to_string(), Value::from(failed));
    object.insert("examples".to_string(), Value::from(example_count as i64));
    write_json(object);
    eprintln!(
        "取り込み: {imported} 本 / 元動画なし {skipped_no_source} 本 / 検証済み区間なし {skipped_no_ranges} 本 / 複数範囲 {skipped_multi_range} 本 / 失敗 {failed} 本"
    );
    eprintln!("  学習例: {example_count} 本");
    Ok(if failed > 0 && imported == 0 {
        EXIT_ERROR
    } else {
        EXIT_SUCCESS
    })
}

// ============================== eval / train ==============================

/// learn eval / train 共通の下準備。学習例と特徴を突き合わせる（特徴が揃っているものだけ）。
struct PairedInput {
    all_count: usize,
    trainable_count: usize,
    paired: Vec<cliptrim_core::learning::LearningExample>,
    signals: Vec<cliptrim_core::learning::BaseSignals>,
    missing_features: usize,
    current_model_id: Option<String>,
    current_model: Option<cliptrim_core::learning::TrainedModel>,
}

fn load_paired(
    examples: &LearningExampleStore,
    features: &FeatureStore,
    models: &ModelStore,
) -> PairedInput {
    let all = examples.load_all();
    let trainable: Vec<&LearningExample> = all.iter().filter(|e| e.is_training_input()).collect();

    let mut paired = Vec::new();
    let mut signals = Vec::new();
    let mut missing_features = 0usize;
    for example in &trainable {
        match features.try_load(&example.source_sha256) {
            Some(signal) => {
                paired.push(cliptrim_learn::convert::to_core_example(example));
                signals.push(signal);
            }
            None => missing_features += 1,
        }
    }

    let current_model_id = models.current_model_id();
    let current_model = current_model_id
        .as_deref()
        .and_then(|id| models.try_load(id))
        .map(|m| cliptrim_learn::convert::to_core_model(&m));

    PairedInput {
        all_count: all.len(),
        trainable_count: trainable.len(),
        paired,
        signals,
        missing_features,
        current_model_id,
        current_model,
    }
}

fn metrics_json(metrics: &cliptrim_core::learning::EvaluationMetrics) -> Value {
    let mut object = Map::new();
    object.insert(
        "recordings".to_string(),
        Value::from(metrics.recording_count as i64),
    );
    object.insert("clipRecall".to_string(), num(round(metrics.clip_recall, 4)));
    object.insert(
        "clipPrecision".to_string(),
        num(round(metrics.clip_precision, 4)),
    );
    object.insert("f2".to_string(), num(round(metrics.f2, 4)));
    object.insert(
        "boundaryErrorMedianSegments".to_string(),
        num(round(metrics.boundary_error_median_segments, 2)),
    );
    object.insert(
        "secondCoverage".to_string(),
        num(round(metrics.second_coverage, 4)),
    );
    object.insert(
        "unchangedRate".to_string(),
        num(round(metrics.unchanged_rate, 4)),
    );
    object.insert(
        "actualClips".to_string(),
        Value::from((metrics.true_positive + metrics.false_negative) as i64),
    );
    object.insert(
        "predictedClips".to_string(),
        Value::from((metrics.true_positive + metrics.false_positive) as i64),
    );
    Value::Object(object)
}

fn decoder_json(parameters: &cliptrim_core::learning::DecoderParameters) -> Value {
    let mut object = Map::new();
    object.insert("onPenalty".to_string(), num(parameters.on_penalty));
    object.insert("offPenalty".to_string(), num(parameters.off_penalty));
    object.insert("keepWeight".to_string(), num(parameters.keep_weight));
    object.insert("keepThreshold".to_string(), num(parameters.keep_threshold));
    object.insert(
        "minimumLengthSeconds".to_string(),
        num(round(parameters.minimum_length_seconds, 3)),
    );
    object.insert(
        "maximumClipCount".to_string(),
        Value::from(parameters.maximum_clip_count as i64),
    );
    object.insert(
        "mergeGapSeconds".to_string(),
        num(round(parameters.merge_gap_seconds, 3)),
    );
    Value::Object(object)
}

fn candidates_json(result: &learning::TrainingResult) -> Value {
    Value::Array(
        result
            .candidates
            .iter()
            .map(|candidate| {
                let mut object = Map::new();
                object.insert("kind".to_string(), Value::from(candidate.kind.as_json()));
                object.insert("kindName".to_string(), Value::from(candidate.kind_name()));
                object.insert("selected".to_string(), Value::from(candidate.selected));
                object.insert("metrics".to_string(), metrics_json(&candidate.metrics));
                object.insert("decoder".to_string(), decoder_json(&candidate.decoder));
                Value::Object(object)
            })
            .collect(),
    )
}

fn baseline_json(result: &learning::TrainingResult) -> Value {
    let mut object = Map::new();
    object.insert(
        "kind".to_string(),
        Value::from("層A のみ（各折で学習し直す）"),
    );
    object.insert("metrics".to_string(), metrics_json(&result.baselines));
    Value::Object(object)
}

fn fixed_baselines_json(
    prepared: &[learning::trainer::PreparedRecording],
) -> (
    Value,
    Vec<(f64, cliptrim_core::learning::EvaluationMetrics)>,
) {
    let mut rows = Vec::new();
    let mut values = Vec::new();
    for seconds in [30.0, 60.0] {
        let metrics = learning::evaluation::evaluate_fixed_tail(prepared, seconds);
        let mut object = Map::new();
        object.insert("kind".to_string(), Value::from(format!("tail{seconds:.0}")));
        object.insert(
            "kindName".to_string(),
            Value::from(format!("末尾 {seconds:.0} 秒固定")),
        );
        object.insert("seconds".to_string(), num(seconds));
        object.insert("metrics".to_string(), metrics_json(&metrics));
        rows.push(Value::Object(object));
        values.push((seconds, metrics));
    }
    (Value::Array(rows), values)
}

fn eval(line: &CommandLine) -> Result<u8, String> {
    let paths = paths(line);
    paths.ensure_directories().map_err(|e| e.to_string())?;
    let examples = LearningExampleStore::new(paths.clone()).map_err(|e| e.to_string())?;
    let features = FeatureStore::new(paths.clone()).map_err(|e| e.to_string())?;
    let models = ModelStore::new(paths.clone()).map_err(|e| e.to_string())?;

    let input = load_paired(&examples, &features, &models);
    let learning_directory =
        || Value::from(paths.learning_directory().to_string_lossy().into_owned());
    let current_model_value = || input.current_model_id.clone().map(Value::from);

    // 学習例が足りないのは異常ではない（まだデータが貯まっていないだけ）。
    // 不足数を出して成功で終わる（I5）。
    if input.paired.len() < learning::trainer::MINIMUM_RECORDINGS_FOR_TRAINING {
        let shortfall = learning::trainer::MINIMUM_RECORDINGS_FOR_TRAINING - input.paired.len();
        eprintln!("評価できる学習例が足りません。");
        eprintln!(
            "  学習例: {} 本（学習に使える {} 本）",
            input.all_count, input.trainable_count
        );
        eprintln!("  特徴あり: {} 本", input.paired.len());
        if input.missing_features > 0 {
            eprintln!(
                "  特徴が無い: {} 本（learn import で作れます）",
                input.missing_features
            );
        }
        eprintln!("  あと {shortfall} 本必要です。");

        let mut object = Map::new();
        object.insert("command".to_string(), Value::from("learn"));
        object.insert("subcommand".to_string(), Value::from("eval"));
        object.insert("learningDirectory".to_string(), learning_directory());
        object.insert("ready".to_string(), Value::from(false));
        object.insert("examples".to_string(), Value::from(input.all_count as i64));
        object.insert(
            "trainableExamples".to_string(),
            Value::from(input.trainable_count as i64),
        );
        object.insert(
            "examplesWithFeatures".to_string(),
            Value::from(input.paired.len() as i64),
        );
        object.insert(
            "examplesMissingFeatures".to_string(),
            Value::from(input.missing_features as i64),
        );
        object.insert(
            "requiredExamples".to_string(),
            Value::from(learning::trainer::MINIMUM_RECORDINGS_FOR_TRAINING as i64),
        );
        object.insert("shortfall".to_string(), Value::from(shortfall as i64));
        insert_optional(&mut object, "currentModel", current_model_value());
        write_json(object);
        return Ok(EXIT_SUCCESS);
    }

    let training = learning::TrainingInput::from(input.paired.clone(), input.signals.clone());
    let prepared = learning::trainer::prepare(&training);
    let (fixed_baselines, fixed_baseline_values) = fixed_baselines_json(&prepared);
    let Some(result) = learning::trainer::train(
        &training,
        input.current_model.as_ref(),
        cliptrim_core::learning::DateTimeOffset::utc_now(),
        None,
    ) else {
        eprintln!("学習できませんでした（片方のクラスしか無い可能性があります）。");
        let mut object = Map::new();
        object.insert("command".to_string(), Value::from("learn"));
        object.insert("subcommand".to_string(), Value::from("eval"));
        object.insert("learningDirectory".to_string(), learning_directory());
        object.insert("ready".to_string(), Value::from(false));
        object.insert(
            "examplesWithFeatures".to_string(),
            Value::from(input.paired.len() as i64),
        );
        insert_optional(&mut object, "currentModel", current_model_value());
        object.insert(
            "reason".to_string(),
            Value::from("学習例のラベルが片方のクラスに偏っています。"),
        );
        write_json(object);
        return Ok(EXIT_SUCCESS);
    };

    let model = &result.model;
    let mut object = Map::new();
    object.insert("command".to_string(), Value::from("learn"));
    object.insert("subcommand".to_string(), Value::from("eval"));
    object.insert("learningDirectory".to_string(), learning_directory());
    object.insert("ready".to_string(), Value::from(true));
    object.insert(
        "examplesWithFeatures".to_string(),
        Value::from(input.paired.len() as i64),
    );
    insert_optional(&mut object, "currentModel", current_model_value());
    let mut selected = Map::new();
    selected.insert("kind".to_string(), Value::from(model.kind.as_json()));
    selected.insert("kindName".to_string(), Value::from(model.kind_name()));
    selected.insert("modelId".to_string(), Value::from(model.model_id.clone()));
    selected.insert("accepted".to_string(), Value::from(result.accepted));
    selected.insert("reason".to_string(), Value::from(result.reason.clone()));
    selected.insert("metrics".to_string(), metrics_json(&model.metrics));
    selected.insert("decoder".to_string(), decoder_json(&model.decoder));
    object.insert("selected".to_string(), Value::Object(selected));
    object.insert("baseline".to_string(), baseline_json(&result));
    object.insert("fixedBaselines".to_string(), fixed_baselines);
    object.insert("candidates".to_string(), candidates_json(&result));

    // --nested: 未使用の録画でモデル選択後の成績を測る二重交差検証（監査 learn#5）。
    // 重い（外側の折ごとに本学習が走る）ので指定時だけ実行する。
    let nested = if line.flag("nested") {
        let result = learning::trainer::nested_evaluate(&training, None);
        let mut nested_object = Map::new();
        nested_object.insert("metrics".to_string(), metrics_json(&result.metrics));
        nested_object.insert(
            "outerGroups".to_string(),
            Value::from(result.outer_groups as i64),
        );
        nested_object.insert(
            "trainedRecordings".to_string(),
            Value::from(result.trained_recordings as i64),
        );
        nested_object.insert(
            "fallbackRecordings".to_string(),
            Value::from(result.fallback_recordings as i64),
        );
        let nested = Value::Object(nested_object);
        object.insert("nestedEvaluation".to_string(), nested.clone());
        Some((nested, result))
    } else {
        None
    };
    write_json(object);

    eprintln!("学習の指標（録画単位の交差検証 {} 本）", input.paired.len());
    eprintln!(
        "  素朴な基準（層A のみ）: {}",
        metrics_line(&result.baselines)
    );
    for (seconds, metrics) in &fixed_baseline_values {
        eprintln!("  末尾 {seconds:.0} 秒固定: {}", metrics_line(metrics));
    }
    for candidate in &result.candidates {
        eprintln!(
            "  {}{}: {}",
            if candidate.selected { "→ " } else { "  " },
            candidate.kind_name(),
            metrics_line(&candidate.metrics)
        );
    }
    eprintln!("  {}", result.reason);
    if let Some((_, nested_result)) = &nested {
        eprintln!(
            "  選択後の正直な成績（二重検証 {} 群）: {}",
            nested_result.outer_groups,
            metrics_line(&nested_result.metrics)
        );
        if nested_result.fallback_recordings > 0 {
            eprintln!(
                "    うち代替動作（末尾 30 秒固定）で採点: {} 本",
                nested_result.fallback_recordings
            );
        }
    }
    if let Some(current) = &input.current_model {
        eprintln!(
            "  現行モデルの再現率: {:.1}% / 新モデル: {:.1}%",
            current.metrics.clip_recall * 100.0,
            model.metrics.clip_recall * 100.0
        );
    }

    Ok(EXIT_SUCCESS)
}

fn metrics_line(metrics: &cliptrim_core::learning::EvaluationMetrics) -> String {
    format!(
        "再現率 {:.1}% / 適合率 {:.1}% / F2 {:.3} / 無修正率 {:.1}% / 境界誤差の中央値 {:.2} セグメント",
        metrics.clip_recall * 100.0,
        metrics.clip_precision * 100.0,
        metrics.f2,
        metrics.unchanged_rate * 100.0,
        metrics.boundary_error_median_segments
    )
}

fn train(line: &CommandLine) -> Result<u8, String> {
    let paths = paths(line);
    paths.ensure_directories().map_err(|e| e.to_string())?;
    let examples = LearningExampleStore::new(paths.clone()).map_err(|e| e.to_string())?;
    let features = FeatureStore::new(paths.clone()).map_err(|e| e.to_string())?;
    let models = ModelStore::new(paths.clone()).map_err(|e| e.to_string())?;
    let force = line.flag("force");

    let input = load_paired(&examples, &features, &models);
    let learning_directory =
        || Value::from(paths.learning_directory().to_string_lossy().into_owned());
    let current_model_value = || input.current_model_id.clone().map(Value::from);

    if input.paired.len() < MINIMUM_EXAMPLES_FOR_TRAIN {
        let shortfall = MINIMUM_EXAMPLES_FOR_TRAIN - input.paired.len();
        eprintln!("学習できる録画が足りません。");
        eprintln!(
            "  学習例: {} 本（学習に使える {} 本）",
            input.all_count, input.trainable_count
        );
        eprintln!("  特徴あり: {} 本", input.paired.len());
        if input.missing_features > 0 {
            eprintln!(
                "  特徴が無い: {} 本（learn import で作れます）",
                input.missing_features
            );
        }
        eprintln!("  あと {shortfall} 本必要です。");
        let mut object = Map::new();
        object.insert("command".to_string(), Value::from("learn"));
        object.insert("subcommand".to_string(), Value::from("train"));
        object.insert("learningDirectory".to_string(), learning_directory());
        object.insert("ready".to_string(), Value::from(false));
        object.insert("saved".to_string(), Value::from(false));
        object.insert("forced".to_string(), Value::from(force));
        object.insert("examples".to_string(), Value::from(input.all_count as i64));
        object.insert(
            "trainableExamples".to_string(),
            Value::from(input.trainable_count as i64),
        );
        object.insert(
            "examplesWithFeatures".to_string(),
            Value::from(input.paired.len() as i64),
        );
        object.insert(
            "examplesMissingFeatures".to_string(),
            Value::from(input.missing_features as i64),
        );
        object.insert(
            "requiredExamples".to_string(),
            Value::from(MINIMUM_EXAMPLES_FOR_TRAIN as i64),
        );
        object.insert("shortfall".to_string(), Value::from(shortfall as i64));
        insert_optional(&mut object, "currentModel", current_model_value());
        write_json(object);
        return Ok(EXIT_SUCCESS);
    }

    let training = learning::TrainingInput::from(input.paired.clone(), input.signals.clone());
    let Some(result) = learning::trainer::train(
        &training,
        input.current_model.as_ref(),
        cliptrim_core::learning::DateTimeOffset::utc_now(),
        None,
    ) else {
        eprintln!("学習できませんでした（学習に使える録画が 0 本です）。");
        let mut object = Map::new();
        object.insert("command".to_string(), Value::from("learn"));
        object.insert("subcommand".to_string(), Value::from("train"));
        object.insert("learningDirectory".to_string(), learning_directory());
        object.insert("ready".to_string(), Value::from(false));
        object.insert("saved".to_string(), Value::from(false));
        object.insert("forced".to_string(), Value::from(force));
        object.insert(
            "examplesWithFeatures".to_string(),
            Value::from(input.paired.len() as i64),
        );
        insert_optional(&mut object, "currentModel", current_model_value());
        object.insert(
            "reason".to_string(),
            Value::from("学習に使える録画がありませんでした。"),
        );
        write_json(object);
        return Ok(EXIT_SUCCESS);
    };

    let model = &result.model;
    let valid = model.is_valid();
    let mut saved = false;
    if valid && (result.accepted || force) {
        let storage_model = cliptrim_learn::convert::to_storage_model(model);
        models.save(&storage_model).map_err(|e| e.to_string())?;
        models
            .append_generation(&model.model_id)
            .map_err(|e| e.to_string())?;
        models.prune(GENERATION_KEEP);
        saved = true;
    }

    let mut object = Map::new();
    object.insert("command".to_string(), Value::from("learn"));
    object.insert("subcommand".to_string(), Value::from("train"));
    object.insert("learningDirectory".to_string(), learning_directory());
    object.insert("ready".to_string(), Value::from(true));
    object.insert("saved".to_string(), Value::from(saved));
    object.insert("accepted".to_string(), Value::from(result.accepted));
    object.insert("forced".to_string(), Value::from(force));
    object.insert("valid".to_string(), Value::from(valid));
    object.insert("modelId".to_string(), Value::from(model.model_id.clone()));
    object.insert("kind".to_string(), Value::from(model.kind.as_json()));
    object.insert("kindName".to_string(), Value::from(model.kind_name()));
    object.insert("reason".to_string(), Value::from(result.reason.clone()));
    insert_optional(&mut object, "previousModel", current_model_value());
    object.insert("metrics".to_string(), metrics_json(&model.metrics));
    object.insert("decoder".to_string(), decoder_json(&model.decoder));
    object.insert("baseline".to_string(), baseline_json(&result));
    object.insert("candidates".to_string(), candidates_json(&result));
    write_json(object);

    eprintln!("学習（録画単位の交差検証 {} 本）", input.paired.len());
    eprintln!("  {}", result.reason);
    if saved {
        eprintln!(
            "  保存: {}（{}、再現率 {:.1}%）",
            model.model_id,
            model.kind_name(),
            model.metrics.clip_recall * 100.0
        );
    } else if !valid {
        eprintln!("  モデルが不正なため保存しませんでした（学習は fail-open。I5）。");
    } else if !result.accepted {
        eprintln!("  現行モデルを据え置きました（--force で強制的に保存できます）。");
    }

    Ok(EXIT_SUCCESS)
}

// ============================== metrics ==============================

fn parse_time_filter(text: &str) -> Option<DateTimeOffset> {
    let text = text.trim();
    let normalized = if text.len() == 10 {
        format!("{text}T00:00:00")
    } else {
        text.to_string()
    };
    cliptrim_storage::dotnet_time::parse_o(Some(&normalized))
}

fn median(values: &mut Vec<f64>) -> Option<f64> {
    values.retain(|value| value.is_finite() && *value >= 0.0);
    values.sort_by(f64::total_cmp);
    let middle = values.len() / 2;
    match values.len() {
        0 => None,
        n if n % 2 == 1 => Some(values[middle]),
        _ => Some((values[middle - 1] + values[middle]) / 2.0),
    }
}

fn metric_summary<'a>(entries: impl Iterator<Item = &'a LearningMetricEntry>) -> Value {
    let entries: Vec<&LearningMetricEntry> = entries.collect();
    let proposals: Vec<&&LearningMetricEntry> =
        entries.iter().filter(|e| e.has_suggestion()).collect();
    let accepted = proposals.iter().filter(|e| e.accepted_as_suggested).count();
    let mut corrections: Vec<f64> = proposals
        .iter()
        .filter_map(|e| e.correction_seconds())
        .collect();
    let preset_known = entries.iter().filter(|e| e.preset_used.is_some()).count();
    let preset_used = entries
        .iter()
        .filter(|e| e.preset_used == Some(true))
        .count();
    let excluded = entries
        .iter()
        .filter(|e| !e.eligibility.is_included())
        .count();
    let mut object = Map::new();
    object.insert("entries".into(), Value::from(entries.len() as i64));
    object.insert("proposalCount".into(), Value::from(proposals.len() as i64));
    insert_optional(
        &mut object,
        "adoptionRate",
        (!proposals.is_empty()).then(|| num(round(accepted as f64 / proposals.len() as f64, 4))),
    );
    insert_optional(
        &mut object,
        "correctionMedianSeconds",
        median(&mut corrections).map(|v| num(round(v, 3))),
    );
    object.insert("presetUsedCount".into(), Value::from(preset_used as i64));
    object.insert("presetKnownCount".into(), Value::from(preset_known as i64));
    insert_optional(
        &mut object,
        "presetUsageRate",
        (preset_known > 0).then(|| num(round(preset_used as f64 / preset_known as f64, 4))),
    );
    object.insert("excludedCount".into(), Value::from(excluded as i64));
    insert_optional(
        &mut object,
        "excludedRatio",
        (!entries.is_empty()).then(|| num(round(excluded as f64 / entries.len() as f64, 4))),
    );
    Value::Object(object)
}

/// `learning/metrics` を対話画面を介さず期間別・モデル世代別に集計する。
/// 学習データやモデルは変更しない読み取り専用コマンド。
fn metrics_report(line: &CommandLine) -> Result<u8, String> {
    let paths = paths(line);
    paths.ensure_directories().map_err(|e| e.to_string())?;
    let store = LearningMetricsStore::new(paths.clone()).map_err(|e| e.to_string())?;
    let records = store.load_all();

    let since = line
        .value("since")
        .map(|v| parse_time_filter(v).ok_or_else(|| format!("--since の時刻を読めません: {v}")))
        .transpose()?;
    let until = line
        .value("until")
        .map(|v| parse_time_filter(v).ok_or_else(|| format!("--until の時刻を読めません: {v}")))
        .transpose()?;
    let model_filter = line.value("model").map(str::to_string);
    let period = line.value("period").unwrap_or("month");
    if !matches!(period, "day" | "month") {
        return Err("--period には day か month を指定してください。".into());
    }

    let mut filtered: Vec<&LearningMetricEntry> = Vec::new();
    for record in &records {
        for entry in &record.entries {
            if since.is_some_and(|since| entry.recorded_at < since)
                || until.is_some_and(|until| entry.recorded_at > until)
                || model_filter
                    .as_deref()
                    .is_some_and(|model| entry.model_generation.as_deref() != Some(model))
            {
                continue;
            }
            filtered.push(entry);
        }
    }
    filtered.sort_by_key(|entry| entry.recorded_at.utc_ticks());

    let mut models: std::collections::BTreeMap<String, Vec<&LearningMetricEntry>> =
        Default::default();
    let mut periods: std::collections::BTreeMap<String, Vec<&LearningMetricEntry>> =
        Default::default();
    for entry in &filtered {
        models
            .entry(
                entry
                    .model_generation
                    .clone()
                    .unwrap_or_else(|| "(none)".into()),
            )
            .or_default()
            .push(*entry);
        let stamp = entry.recorded_at.to_o_string();
        let key = if period == "day" {
            stamp[..10].to_string()
        } else {
            stamp[..7].to_string()
        };
        periods.entry(key).or_default().push(*entry);
    }
    let model_rows: Vec<Value> = models
        .into_iter()
        .map(|(model, entries)| {
            let mut object = Map::new();
            object.insert(
                "modelGeneration".into(),
                if model == "(none)" {
                    Value::Null
                } else {
                    Value::from(model)
                },
            );
            object.insert("metrics".into(), metric_summary(entries.into_iter()));
            Value::Object(object)
        })
        .collect();
    let period_rows: Vec<Value> = periods
        .into_iter()
        .map(|(key, entries)| {
            let mut object = Map::new();
            object.insert("period".into(), Value::from(key));
            object.insert("metrics".into(), metric_summary(entries.into_iter()));
            Value::Object(object)
        })
        .collect();
    let total = metric_summary(filtered.iter().copied());

    let mut filters = Map::new();
    insert_optional(
        &mut filters,
        "since",
        since.map(|v| Value::from(v.to_o_string())),
    );
    insert_optional(
        &mut filters,
        "until",
        until.map(|v| Value::from(v.to_o_string())),
    );
    insert_optional(
        &mut filters,
        "modelGeneration",
        model_filter.map(Value::from),
    );
    filters.insert("period".into(), Value::from(period));

    let mut object = Map::new();
    object.insert("command".into(), Value::from("learn"));
    object.insert("subcommand".into(), Value::from("metrics"));
    object.insert(
        "learningDirectory".into(),
        Value::from(paths.learning_directory().to_string_lossy().into_owned()),
    );
    object.insert("filters".into(), Value::Object(filters));
    object.insert("total".into(), total.clone());
    object.insert("byModelGeneration".into(), Value::Array(model_rows));
    object.insert("byPeriod".into(), Value::Array(period_rows));
    write_json(object);

    eprintln!(
        "学習の時系列指標: {} 件（提案あり {} 件）",
        total["entries"].as_i64().unwrap_or(0),
        total["proposalCount"].as_i64().unwrap_or(0)
    );
    if let Some(rate) = total["adoptionRate"].as_f64() {
        eprintln!("  採用率: {:.1}%", rate * 100.0);
    }
    if let Some(value) = total["correctionMedianSeconds"].as_f64() {
        eprintln!("  端点修正量の中央値: {value:.3} 秒");
    }
    if let Some(rate) = total["presetUsageRate"].as_f64() {
        eprintln!("  末尾プリセット使用率: {:.1}%", rate * 100.0);
    }
    if let Some(rate) = total["excludedRatio"].as_f64() {
        eprintln!("  学習対象外の割合: {:.1}%", rate * 100.0);
    }
    Ok(EXIT_SUCCESS)
}

// ============================== suggest ==============================

fn suggest(line: &CommandLine) -> Result<u8, String> {
    let source_path = line.argument(1).map(str::to_owned);
    let Some(source_path) = source_path.filter(|p| !p.trim().is_empty()) else {
        return Err("learn suggest には元動画のパスを指定してください。".to_string());
    };
    if !Path::new(&source_path).is_file() {
        return Err(format!("元動画が見つかりません: {source_path}"));
    }

    let paths = paths(line);
    paths.ensure_directories().map_err(|e| e.to_string())?;
    let examples = LearningExampleStore::new(paths.clone()).map_err(|e| e.to_string())?;
    let features = FeatureStore::new(paths.clone()).map_err(|e| e.to_string())?;
    let models = ModelStore::new(paths.clone()).map_err(|e| e.to_string())?;

    let extractor = BaseSignalExtractor::with_native();

    let index = crate::tooling::build_index(&source_path).map_err(|e| e.to_string())?;
    let signals = extractor
        .extract(&index, None, CancelToken::none())
        .map_err(|e| e.to_string())?;
    let grid = signals.grid.clone();

    let model_id = models.current_model_id();
    let model = model_id
        .as_deref()
        .and_then(|id| models.try_load(id))
        .map(|m| cliptrim_learn::convert::to_core_model(&m))
        .filter(|m| m.is_valid());
    let model_missing_reason = match &model_id {
        None => "まだモデルがありません".to_string(),
        Some(id) => format!("モデルを読み込めませんでした（{id}）"),
    };

    // 層 A（位置の癖）はアプリ側と同じく採用モデルの世代（source_sha256）に固定して組み立てる。
    let generation: Option<std::collections::HashSet<&str>> = model
        .as_ref()
        .filter(|m| !m.source_sha256.is_empty())
        .map(|m| m.source_sha256.iter().map(String::as_str).collect());
    let mut prior = PositionPrior::empty();
    let mut prior_examples = Vec::new();
    let mut prior_signals = Vec::new();
    for example in examples.load_all() {
        if !example.is_training_input() {
            continue;
        }
        if let Some(gen_set) = &generation
            && !gen_set.contains(example.source_sha256.as_str())
        {
            continue;
        }
        let Some(stored) = features.try_load(&example.source_sha256) else {
            continue;
        };
        prior_examples.push(cliptrim_learn::convert::to_core_example(&example));
        prior_signals.push(stored);
    }
    if prior_examples.len() >= prior::MINIMUM_EXAMPLES {
        prior = PositionPrior::train(&prior_examples, &prior_signals);
    }

    let mut ranges: Vec<Value> = Vec::new();
    if let Some(model) = &model
        && grid.count() > 0
    {
        let recording_features = features::build(&signals);
        let seconds_per_tick = if signals.header.video_time_base_denominator > 0 {
            signals.header.video_time_base_numerator as f64
                / signals.header.video_time_base_denominator as f64
        } else {
            0.0
        };
        let used_prior = if prior.is_insufficient() {
            prior.clone()
        } else {
            prior.with_preferred_anchor(model.anchor)
        };
        let probabilities = model.score(&recording_features, &used_prior, seconds_per_tick);
        let decoded = decoder::decode_ranges(&recording_features, &probabilities, &model.decoder);
        // 画面・CV と同じ 1 件選択にそろえる（監査 learn#1）。
        if let Some(range) = decoder::select_primary(&decoded) {
            let start_seconds = range.start_pts as f64 * seconds_per_tick;
            let end_seconds = range.end_pts_exclusive as f64 * seconds_per_tick;
            let mut object = Map::new();
            object.insert("startPts".to_string(), s(range.start_pts));
            object.insert("endPts".to_string(), s(range.end_pts_exclusive));
            object.insert("startSeconds".to_string(), num(round(start_seconds, 3)));
            object.insert("endSeconds".to_string(), num(round(end_seconds, 3)));
            object.insert(
                "seconds".to_string(),
                num(round(end_seconds - start_seconds, 3)),
            );
            object.insert("confidence".to_string(), num(round(range.confidence, 4)));
            ranges.push(Value::Object(object));
        }
    }

    let mut object = Map::new();
    object.insert("command".to_string(), Value::from("learn"));
    object.insert("subcommand".to_string(), Value::from("suggest"));
    object.insert("source".to_string(), Value::from(source_path.clone()));
    object.insert("segments".to_string(), Value::from(grid.count() as i64));
    if let Some(model) = &model {
        let mut model_object = Map::new();
        model_object.insert("modelId".to_string(), Value::from(model.model_id.clone()));
        model_object.insert("kind".to_string(), Value::from(model.kind.as_json()));
        model_object.insert("kindName".to_string(), Value::from(model.kind_name()));
        model_object.insert(
            "clipRecall".to_string(),
            num(round(model.metrics.clip_recall, 4)),
        );
        model_object.insert(
            "boundaryErrorMedianSegments".to_string(),
            num(round(model.metrics.boundary_error_median_segments, 2)),
        );
        object.insert("model".to_string(), Value::Object(model_object));
    }
    object.insert("ranges".to_string(), Value::Array(ranges.clone()));
    write_json(object);

    let file_name = Path::new(&source_path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| source_path.clone());
    eprintln!("提案: {file_name}（{} セグメント）", grid.count());
    if let Some(model) = &model {
        eprintln!("  モデル: {}（{}）", model.kind_name(), model.model_id);
        eprintln!("  提案: {} 件", ranges.len());
        if ranges.is_empty() {
            // 0 件は異常ではない（この録画に残す価値がある区間が無い、という結論）。
            eprintln!("  この録画には残す区間が無い、と判定しました。");
            eprintln!(
                "  学習例が少ない・別の種類の録画で学習した場合は、learn eval で指標を確認してください。"
            );
        }
    } else {
        eprintln!("  {model_missing_reason}。提案は出しません（学習は fail-open。I5）。");
    }

    Ok(EXIT_SUCCESS)
}
