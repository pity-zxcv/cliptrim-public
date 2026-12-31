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
    if ci_skip::should_skip_ffmpeg() {
        return;
    }
    let Ok(ffmpeg) = MediaToolLocator::create_default()
        .resolve(MediaToolKind::Ffmpeg, cliptrim_media::CancelToken::none())
    else {
        return;
    };
    let dir = std::env::temp_dir().join(format!("cliptrim-cli-export-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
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
            "15360",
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
    let _ = std::fs::remove_dir_all(&dir);
}
