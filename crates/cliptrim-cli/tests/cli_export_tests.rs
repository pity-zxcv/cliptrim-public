//! `cliptrim export --verify strong` の結合試験。

mod ci_skip;

use std::path::Path;
use std::process::Command;

use cliptrim_media::tools::{MediaToolKind, MediaToolLocator};
use serde_json::Value;

/// `cliptrim` を呼び、終了コードと stdout の JSON を返す。
fn run_cli(data: &Path, args: &[&str]) -> (i32, Value) {
    let output = Command::new(env!("CARGO_BIN_EXE_cliptrim"))
        .args(args)
        .env("CLIPTRIM_DATA_DIR", data)
        .output()
        .expect("run cli");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let json = serde_json::from_str(&stdout).unwrap_or_else(|e| {
        panic!(
            "stdout が JSON でない（{e}）: {stdout}{}",
            String::from_utf8_lossy(&output.stderr)
        )
    });
    (output.status.code().unwrap_or(-1), json)
}

/// 編集リストを持つ録画は先行音声を保持できず、単一入力で保存し直す。
/// 強検証と控える計画は、実際に書き出した構成を使う。
#[test]
fn 単一入力へ戻した保存も強検証と再検証に合格する() {
    check_export(15360);
}

#[test]
fn 映像の時間基準が九万分の一でも衝突後の計画と表示尺が一致する() {
    check_export(90000);
}

fn check_export(timescale: u32) {
    if ci_skip::should_skip_ffmpeg() {
        return;
    }
    let Ok(ffmpeg) = MediaToolLocator::create_default()
        .resolve(MediaToolKind::Ffmpeg, cliptrim_media::CancelToken::none())
    else {
        return;
    };
    let dir = std::env::temp_dir().join(format!("ct-cli-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).expect("mkdir");
    let source = dir.join("editlist.mp4");
    let made = Command::new(ffmpeg.executable_path)
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x240:rate=240",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=630:sample_rate=48000",
            "-t",
            "6",
            "-c:v",
            "libx265",
            "-preset",
            "ultrafast",
            "-x265-params",
            "keyint=250:min-keyint=250:scenecut=0:bframes=0:log-level=error",
            "-tag:v",
            "hev1",
            "-video_track_timescale",
            &timescale.to_string(),
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-ac",
            "2",
        ])
        .arg(&source)
        .output()
        .expect("run ffmpeg");
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );

    let text = |path: &Path| path.to_string_lossy().into_owned();
    let data = dir.join("data");
    let plan = text(&dir.join("plan.json"));
    let original = std::fs::read(&source).unwrap();
    for destination in [&source, &dir.join("EDITLIST.MP4"), &dir.join("new.mp4")] {
        let rejected = Command::new(env!("CARGO_BIN_EXE_cliptrim"))
            .args([
                "export",
                "--source",
                &text(&source),
                "--out",
                &text(&dir.join("clips")),
                "--range",
                "2-4",
                "--plan-out",
                &text(destination),
            ])
            .env("CLIPTRIM_DATA_DIR", &data)
            .output()
            .unwrap();
        assert!(!rejected.status.success());
        assert!(String::from_utf8_lossy(&rejected.stderr).contains("--plan-out"));
        assert!(!dir.join("clips").exists());
        assert!(std::fs::read(&source).unwrap() == original);
    }
    let (code, json) = run_cli(
        &data,
        &[
            "export",
            "--source",
            &text(&source),
            "--out",
            &text(&dir.join("clips")),
            "--range",
            "2-4",
            "--verify",
            "strong",
            "--plan-out",
            &plan,
            "--data-dir",
            &text(&data),
        ],
    );
    assert_eq!(code, 0, "{json:#}");
    assert_eq!(
        json["clips"][0]["audioPrimingMode"], "fallback-single-input",
        "この素材は単一入力へ戻る経路を通る前提"
    );

    let (code, json) = run_cli(&data, &["verify", &plan, "--verify", "strong"]);
    assert_eq!(code, 0, "{json:#}");
    let first = cliptrim_pipeline::plan_file::load(&plan).unwrap();
    let tag = first.clips[0].range_id.simple();
    let keep = dir
        .join("clips")
        .join(format!("keep-{tag}-cliptrim-partial-finished.mp4"));
    let notes = dir
        .join("clips")
        .join(format!("notes-cliptrim-partial-{tag}.txt"));
    std::fs::write(&keep, b"keep").unwrap();
    std::fs::write(&notes, b"notes").unwrap();
    let next = text(&dir.join("second.json"));
    let second = Command::new(env!("CARGO_BIN_EXE_cliptrim"))
        .args([
            "export",
            "--plan",
            &plan,
            "--plan-out",
            &next,
            "--data-dir",
            &text(&data),
        ])
        .env("CLIPTRIM_DATA_DIR", &data)
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&second.stderr);
    assert!(second.status.success(), "{log}");
    assert_eq!(std::fs::read(&keep).unwrap(), b"keep");
    assert_eq!(std::fs::read(&notes).unwrap(), b"notes");
    let result: Value = serde_json::from_slice(&second.stdout).unwrap();
    let clip = &result["clips"][0];
    let actual = Path::new(clip["outputPath"].as_str().unwrap());
    let name = actual.file_name().unwrap().to_str().unwrap();
    assert_eq!(clip["outputFileName"], name);
    let first_plan = cliptrim_pipeline::plan_file::load(&plan).unwrap();
    let first_path = dir
        .join("clips")
        .join(&first_plan.clips[0].output_file_name);
    let saved = cliptrim_pipeline::plan_file::load(&next).unwrap();
    assert_ne!(first_plan.plan_id, saved.plan_id);
    let receipts = cliptrim_storage::receipts::OutputReceiptStore::new(
        cliptrim_storage::paths::ClipTrimPaths::from_root(&data),
    )
    .unwrap();
    let receipt = receipts
        .try_load(&first_plan.plan_id, first_plan.clips[0].range_id)
        .unwrap();
    assert_eq!(Path::new(&receipt.output_path), first_path);
    assert!(
        receipts
            .try_load(&saved.plan_id, saved.clips[0].range_id)
            .is_some()
    );
    check_invalid_replay(&dir, &data, &first_plan);
    assert_ne!(first_plan.clips[0].output_file_name, name);
    assert_eq!(saved.clips[0].output_file_name, name);
    let ticks = saved.clips[0].video_out_pts_exclusive - saved.clips[0].video_in_pts;
    assert!(
        log.contains(&format!(
            "長さ=00:{:06.3}",
            ticks as f64 / f64::from(timescale)
        )),
        "{log}"
    );
    let previous = dir.join("first.mp4");
    std::fs::rename(&first_path, &previous).unwrap();
    let (code, json) = run_cli(&data, &["verify", &next, "--verify", "strong"]);
    assert_eq!(code, 0, "{json:#}");
    std::fs::rename(&previous, &first_path).unwrap();
    std::fs::rename(actual, dir.join("moved.mp4")).unwrap();
    assert_ne!(
        run_cli(&data, &["verify", &next, "--verify", "strong"]).0,
        0
    );
    check_range_ids(&dir, first_plan);
    let _ = std::fs::remove_dir_all(&dir);
}

fn check_invalid_replay(dir: &Path, data: &Path, original: &cliptrim_core::ExportPlan) {
    let mut invalid = original.clone();
    invalid.source.sha256 = "0".repeat(64);
    let input = dir.join("invalid.json");
    let output = dir.join("failed.json");
    let input = input.to_str().unwrap();
    cliptrim_pipeline::plan_file::save(input, &invalid).unwrap();
    let (status, result) = run_cli(
        data,
        &[
            "export",
            "--plan",
            input,
            "--data-dir",
            data.to_str().unwrap(),
            "--plan-out",
            output.to_str().unwrap(),
        ],
    );
    assert_ne!(status, 0);
    assert_eq!(result["clips"][0]["errorCode"], "source-changed");
    assert!(!output.exists());
    let (status, result) = run_cli(data, &["verify", input, "--verify", "strong"]);
    assert_ne!(status, 0);
    assert_eq!(result["passed"], false);
    let mut invalid = original.clone();
    invalid.clips[0].audio[0].first_ordinal = i32::MAX;
    cliptrim_pipeline::plan_file::save(input, &invalid).unwrap();
    assert!(cliptrim_pipeline::plan_file::load(input).is_err());
    let out = Path::new(&original.output_directory);
    for name in ["a.cliptrim-plan.json", "b.cliptrim-plan.json"] {
        cliptrim_pipeline::plan_file::save(out.join(name).to_str().unwrap(), original).unwrap();
    }
    let check = Command::new(env!("CARGO_BIN_EXE_cliptrim"))
        .args(["verify", out.to_str().unwrap()])
        .env("CLIPTRIM_DATA_DIR", data)
        .output()
        .unwrap();
    assert!(!check.status.success());
    assert!(String::from_utf8_lossy(&check.stderr).contains("複数"));
}

fn check_range_ids(dir: &Path, mut plan: cliptrim_core::ExportPlan) {
    let data = dir.join("multi-data");
    let path = dir.join("multi.json");
    let path = path.to_str().unwrap();
    let out = dir.join("multi");
    plan.output_directory = out.to_string_lossy().into_owned();
    let mut second = plan.clips[0].clone();
    second.output_file_name = "other.mp4".into();
    second.ordinal_in_list += 1;
    plan.clips.push(second);
    cliptrim_pipeline::plan_file::save(path, &plan).unwrap();
    let args = [
        "export",
        "--plan",
        path,
        "--data-dir",
        data.to_str().unwrap(),
    ];
    let rejected = Command::new(env!("CARGO_BIN_EXE_cliptrim"))
        .args(args)
        .env("CLIPTRIM_DATA_DIR", &data)
        .output()
        .unwrap();
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("rangeId"));
    assert!(!out.exists());
    plan.clips[1].range_id = uuid::Uuid::new_v4();
    cliptrim_pipeline::plan_file::save(path, &plan).unwrap();
    let (code, json) = run_cli(&data, &args);
    assert_eq!(code, 0, "{json:#}");
    let receipts = cliptrim_storage::receipts::OutputReceiptStore::new(
        cliptrim_storage::paths::ClipTrimPaths::from_root(&data),
    )
    .unwrap();
    assert_eq!(receipts.load_all().len(), 2);
    for (i, clip) in plan.clips.iter().enumerate() {
        let entry = &json["clips"][i];
        assert_eq!(entry["rangeId"], clip.range_id.to_string());
        assert_eq!(entry["outputFileName"], clip.output_file_name);
        let receipt = receipts.try_load(&plan.plan_id, clip.range_id).unwrap();
        assert_eq!(entry["outputPath"], receipt.output_path);
    }
}
