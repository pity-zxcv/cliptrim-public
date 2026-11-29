//! `CliLearnTrainTests.cs` の移植。`cliptrim learn train` の結合試験。
//!
//! C# は副コマンドをプロセス内で呼んで stdout の JSON を読んでいた。
//! ここではビルド済みの `cliptrim` を子プロセスで呼び、stdout の JSON を読む
//! （終了コード・出力チャンネルの切り分けもそのまま検証できる）。

mod ci_skip;

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;

use cliptrim_media::tools::{MediaToolKind, MediaToolLocator};
use cliptrim_storage::dotnet_time::parse_o;
use cliptrim_storage::learning_metrics_store::{
    EndpointCorrection, LearningMetricEligibility, LearningMetricEntry, LearningMetricsStore,
};
use cliptrim_storage::model_store::ModelStore;
use cliptrim_storage::paths::ClipTrimPaths;
use serde_json::Value;

use common::{learn_args, seed_data, temp_dir};

fn rust_cli() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_cliptrim"))
}

/// `cliptrim learn` を呼び、終了コードと stdout の JSON を返す。
fn run_learn(args: &[String]) -> (i32, Value) {
    let output = Command::new(rust_cli())
        .args(args)
        .output()
        .expect("run cli");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let json = serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("stdout が JSON でない（{e}）: {stdout}"));
    (output.status.code().unwrap_or(-1), json)
}

fn models_of(root: &Path) -> ModelStore {
    ModelStore::new(ClipTrimPaths::from_root(root)).expect("models")
}

#[test]
fn learn_metricsは時系列と採用率をオフライン集計する() {
    let dir = temp_dir("cli-learn-metrics");
    let paths = ClipTrimPaths::from_root(&dir);
    paths.ensure_directories().expect("directories");
    let store = LearningMetricsStore::new(paths).expect("metrics");
    let at = |text: &str| parse_o(Some(text)).expect("time");
    let entry = |plan: &str,
                 at_time: cliptrim_storage::dotnet_time::DateTimeOffset,
                 correction: Option<f64>,
                 accepted: bool,
                 model: Option<&str>| LearningMetricEntry {
        plan_id: plan.to_string(),
        recorded_at: at_time,
        suggestion_ranges: if correction.is_some() {
            vec![cliptrim_storage::learning_domain::LearningRange::new(0, 10)]
        } else {
            Vec::new()
        },
        final_ranges: vec![cliptrim_storage::learning_domain::LearningRange::new(0, 10)],
        corrections: correction
            .map(|seconds| EndpointCorrection {
                start_seconds: seconds,
                end_seconds: 0.0,
            })
            .into_iter()
            .collect(),
        accepted_as_suggested: accepted,
        preset_used: Some(false),
        range_count: 1,
        eligibility: LearningMetricEligibility::Included,
        model_generation: model.map(str::to_string),
        restored: false,
    };
    store
        .record(
            "key",
            &common::hex_sha(0),
            "a.mp4",
            entry(
                "plan-a",
                at("2026-11-07T15:15:43+09:00"),
                Some(2.0),
                true,
                Some("model-1"),
            ),
        )
        .expect("record a");
    store
        .record(
            "key",
            &common::hex_sha(1),
            "b.mp4",
            entry("plan-b", at("2026-11-08T15:15:43+09:00"), None, false, None),
        )
        .expect("record b");

    let (exit, json) = run_learn(&learn_args("metrics", &dir, &["--period", "day"]));

    assert_eq!(exit, 0);
    assert_eq!(json["subcommand"], "metrics");
    assert_eq!(json["total"]["entries"], 2);
    assert_eq!(json["total"]["proposalCount"], 1);
    assert_eq!(json["total"]["adoptionRate"], 1.0);
    assert_eq!(json["total"]["correctionMedianSeconds"], 2.0);
    assert_eq!(json["byPeriod"].as_array().expect("periods").len(), 2);
    assert_eq!(
        json["byModelGeneration"].as_array().expect("models").len(),
        2
    );

    // 期間フィルタで後半だけに絞れる。
    let (exit, filtered) = run_learn(&learn_args(
        "metrics",
        &dir,
        &["--since", "2026-11-08", "--period", "day"],
    ));
    assert_eq!(exit, 0);
    assert_eq!(filtered["total"]["entries"], 1);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 学習例が足りないときはfail_openでready_falseを返す() {
    let dir = temp_dir("cli-train-few");
    seed_data(&dir, 2);

    let (exit, json) = run_learn(&learn_args("train", &dir, &[]));

    assert_eq!(exit, 0);
    assert_eq!(json["command"], "learn");
    assert_eq!(json["subcommand"], "train");
    assert_eq!(json["ready"], false);
    assert_eq!(json["saved"], false);

    // モデルも世代の鎖も作られない。
    let models = models_of(&dir);
    assert_eq!(models.current_model_id(), None);
    let paths = ClipTrimPaths::from_root(&dir);
    let model_files: Vec<PathBuf> = std::fs::read_dir(paths.models_directory())
        .expect("models dir")
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().map(|e| e == "json").unwrap_or(false))
        .collect();
    assert!(model_files.is_empty(), "{model_files:?}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 学習して採用モデルを保存しlearn_statusからも見える() {
    let dir = temp_dir("cli-train-adopt");
    const COUNT: i32 = 10;
    seed_data(&dir, COUNT);

    let (exit, json) = run_learn(&learn_args("train", &dir, &[]));

    assert_eq!(exit, 0);
    assert_eq!(json["ready"], true);
    assert_eq!(json["accepted"], true);
    assert_eq!(json["saved"], true);
    assert_eq!(json["forced"], false);
    let model_id = json["modelId"].as_str().expect("modelId");
    assert!(!model_id.is_empty());

    // 世代の鎖の末尾が新モデル（learn suggest はここから読む）。
    let models = models_of(&dir);
    assert_eq!(models.current_model_id().as_deref(), Some(model_id));
    let model = models.try_load(model_id).expect("model loads");
    assert!(model.is_valid());
    assert_eq!(model.example_count, COUNT);
    let paths = ClipTrimPaths::from_root(&dir);
    assert!(
        paths
            .models_directory()
            .join(format!("{model_id}.json"))
            .is_file()
    );

    // learn status が同じ保存領域を数える。
    let (status_exit, status) = run_learn(&learn_args("status", &dir, &[]));
    assert_eq!(status_exit, 0);
    assert_eq!(status["trainableExamples"].as_i64(), Some(COUNT as i64));
    assert!(status["bytes"]["models"].as_i64().unwrap_or(0) > 0);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn learn_evalは末尾30秒と60秒の固定ベースラインを返す() {
    let dir = temp_dir("cli-eval-tail-baselines");
    seed_data(&dir, 10);

    let (exit, json) = run_learn(&learn_args("eval", &dir, &[]));

    assert_eq!(exit, 0);
    assert_eq!(json["ready"], true);
    let baselines = json["fixedBaselines"].as_array().expect("fixedBaselines");
    assert_eq!(baselines.len(), 2);
    assert_eq!(baselines[0]["kind"], "tail30");
    assert_eq!(baselines[1]["kind"], "tail60");
    for baseline in baselines {
        assert_eq!(baseline["metrics"]["recordings"], 10);
        assert!(baseline["metrics"]["unchangedRate"].is_number());
        assert!(baseline["metrics"]["boundaryErrorMedianSegments"].is_number());
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 保存したモデルをlearn_suggestが採用中モデルとして読む() {
    if ci_skip::should_skip_ffmpeg() {
        return;
    }
    // 実ファイルの索引・音声抽出が要るので ffmpeg 込みの試験。
    let locator = MediaToolLocator::create_default();
    if locator
        .resolve(MediaToolKind::Ffmpeg, cliptrim_media::CancelToken::none())
        .is_err()
    {
        eprintln!("SKIP: ffmpeg が無い");
        return;
    }
    let Some(source) = fixture() else {
        eprintln!("SKIP: 合成素材を作れません");
        return;
    };

    let dir = temp_dir("cli-train-suggest");
    seed_data(&dir, 10);
    let _ = run_learn(&learn_args("train", &dir, &[]));

    let models = models_of(&dir);
    let model_id = models.current_model_id().expect("trained model");

    let (exit, json) = run_learn(&[
        "learn".to_string(),
        "suggest".to_string(),
        source.to_string_lossy().into_owned(),
        "--data-dir".to_string(),
        dir.to_string_lossy().into_owned(),
    ]);

    assert_eq!(exit, 0);
    assert!(json["model"].is_object());
    assert_eq!(json["model"]["modelId"].as_str(), Some(model_id.as_str()));
    assert!(json["ranges"].is_array());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 現行より悪いモデルは据え置きでforceなら保存する() {
    let dir = temp_dir("cli-train-champion");
    seed_data(&dir, 10);

    // 1 回目: 普通に採用・保存される。
    let (first_exit, first_json) = run_learn(&learn_args("train", &dir, &[]));
    assert_eq!(first_exit, 0);
    let first_id = first_json["modelId"].as_str().expect("first modelId");
    assert!(!first_id.is_empty());
    let recall = first_json["metrics"]["clipRecall"]
        .as_f64()
        .expect("clipRecall");

    // 再現率を +0.5 盛った強い現行モデルを植える（同じ学習データなら同じ成績になるので、
    // 採否の分岐だけを確実に試せる）。
    let models = models_of(&dir);
    let mut champion = models.try_load(first_id).expect("trained model");
    champion.model_id = "model-strong".to_string();
    champion.metrics.clip_recall = recall + 0.5;
    models.save(&champion).expect("save champion");
    models
        .append_generation(&champion.model_id)
        .expect("append generation");
    assert_eq!(models.current_model_id().as_deref(), Some("model-strong"));

    // 2 回目: 据え置き（saved: false で正常終了。現行は維持）。
    let (rejected_exit, rejected) = run_learn(&learn_args("train", &dir, &[]));
    assert_eq!(rejected_exit, 0);
    assert_eq!(rejected["ready"], true);
    assert_eq!(rejected["accepted"], false);
    assert_eq!(rejected["saved"], false);
    assert_eq!(rejected["forced"], false);
    assert_eq!(models.current_model_id().as_deref(), Some("model-strong"));

    // --force なら採否を飛ばして保存する。
    let (forced_exit, forced) = run_learn(&learn_args("train", &dir, &["--force"]));
    assert_eq!(forced_exit, 0);
    assert_eq!(forced["ready"], true);
    assert_eq!(forced["forced"], true);
    assert_eq!(forced["saved"], true);
    let forced_id = forced["modelId"].as_str().expect("forced modelId");
    assert_ne!(forced_id, "model-strong");
    assert_eq!(models.current_model_id().as_deref(), Some(forced_id));
    assert!(models.try_load(forced_id).is_some());

    let _ = std::fs::remove_dir_all(&dir);
}

/// `MediaFixtures` と同じ合成素材（differential.rs と同じ生成方法）。
fn fixture() -> Option<PathBuf> {
    let locator = MediaToolLocator::create_default();
    let ffmpeg = locator
        .resolve(MediaToolKind::Ffmpeg, cliptrim_media::CancelToken::none())
        .ok()?;
    let directory =
        std::env::temp_dir().join(format!("cliptrim-learn-train-{}", std::process::id()));
    std::fs::create_dir_all(&directory).ok()?;
    let path = directory.join("fixture.mp4");
    if path.is_file()
        && std::fs::metadata(&path)
            .map(|m| m.len() > 0)
            .unwrap_or(false)
    {
        return Some(path);
    }
    let status = Command::new(&ffmpeg.executable_path)
        .args([
            "-hide_banner",
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x240:rate=240:duration=6",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=6",
            "-c:v",
            "libx265",
            "-preset",
            "ultrafast",
            "-x265-params",
            "keyint=250:min-keyint=250:scenecut=0:bframes=0",
            "-pix_fmt",
            "yuv420p",
            "-tag:v",
            "hev1",
            "-video_track_timescale",
            "15360",
            "-fps_mode",
            "cfr",
            "-c:a",
            "aac",
            "-b:a",
            "128k",
            "-ac",
            "2",
            "-shortest",
        ])
        .arg(&path)
        .stderr(std::process::Stdio::null())
        .status()
        .ok()?;
    (status.success() && path.is_file()).then_some(path)
}
