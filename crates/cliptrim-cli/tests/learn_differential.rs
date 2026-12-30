//! `learn` の差分試験（tests/differential/README.md、R5b 範囲）。
//!
//! 同じ学習データ（learning/examples + learning/features）をディスクへ用意し、
//! C# 版 `cliptrim learn` と Rust 版を同じ引数で実行して出力 JSON を突き合わせる。
//!
//! - `status` / `eval`: 同じ `--data-dir` を読むだけなので完全比較。
//! - `train`: 書き込みを伴うので、同じ内容の 2 つのディレクトリを用意して比較。
//! - `suggest`: 学習済みモデル + 合成素材（ffmpeg 必須。無ければスキップ）。
//!
//! 揮発キー: `modelId`（時刻で変わる）と `learningDirectory`（比較のため
//! ディレクトリを分けると値が違う）。
//!
//! `CLIPTRIM_KEEP_DIFF=1` を付けると試験後にディレクトリを消さない
//! （差分の手検証用）。

mod ci_skip;

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;

use cliptrim_media::tools::{MediaToolKind, MediaToolLocator};

use common::{learn_args, seed_data, temp_dir};

/// JSON 比較で無視する揮発キー。
const VOLATILE_KEYS: &[&str] = &[
    "capturedAt",
    "elapsedMs",
    "modelId",
    "learningDirectory",
    "source",
    // Rust 側で追加した末尾固定プリセット比較。C# 版には無い出力なので、
    // このキーだけ追加差分として許容し、既存キーは従来どおり厳密に比べる。
    "fixedBaselines",
];

fn repo_root() -> PathBuf {
    // 実行時の CARGO_MANIFEST_DIR を優先する（共有 target では env! が別 worktree のパスになりうる）。
    std::env::var_os("CARGO_MANIFEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")))
        .join("../..")
        .canonicalize()
        .expect("repo root")
}

fn rust_cli() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_cliptrim"))
}

/// 主チェックアウト（worktree では `.dotnet` や bin が無いため、正本を探す足場）。
fn main_checkout() -> Option<PathBuf> {
    let output = Command::new("git")
        .args(["rev-parse", "--git-common-dir"])
        .current_dir(repo_root())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let common = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let common = PathBuf::from(common);
    let common = if common.is_absolute() {
        common
    } else {
        repo_root().join(common)
    };
    // .git ディレクトリの親がチェックアウトのルート。
    common
        .canonicalize()
        .ok()?
        .parent()
        .map(|p| p.to_path_buf())
}

fn dotnet() -> Option<PathBuf> {
    if let Ok(value) = std::env::var("CLIPTRIM_DOTNET") {
        let path = PathBuf::from(value);
        if path.is_file() {
            return Some(path);
        }
    }
    for base in [repo_root()].into_iter().chain(main_checkout()) {
        let local = base.join(".dotnet").join("dotnet.exe");
        if local.is_file() {
            return Some(local);
        }
    }
    let found = Command::new(if cfg!(windows) { "where" } else { "which" })
        .arg("dotnet")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .next()
                .unwrap_or("")
                .to_string()
        });
    found.map(PathBuf::from).filter(|p| p.is_file())
}

/// worktree の dll → 主チェックアウトの dll（正本と同じソース）の順で探す。
fn csharp_cli_dll() -> Option<PathBuf> {
    for base in [repo_root()].into_iter().chain(main_checkout()) {
        let dll = base
            .join("src")
            .join("ClipTrim.Cli")
            .join("bin")
            .join("Debug")
            .join("net10.0")
            .join("cliptrim.dll");
        if dll.is_file() {
            return Some(dll);
        }
    }
    None
}

fn ensure_csharp_cli() -> Result<PathBuf, String> {
    if let Some(dll) = csharp_cli_dll() {
        return Ok(dll);
    }
    let Some(dotnet) = dotnet() else {
        return Err("dotnet が見つからず C# CLI を用意できません".to_string());
    };
    let status = Command::new(&dotnet)
        .args(["build", "src/ClipTrim.Cli", "-v", "quiet", "-nologo"])
        .current_dir(repo_root())
        .status()
        .map_err(|e| format!("dotnet build を起動できません: {e}"))?;
    if !status.success() {
        return Err("dotnet build src/ClipTrim.Cli が失敗しました".to_string());
    }
    if let Some(dll) = csharp_cli_dll() {
        Ok(dll)
    } else {
        Err("build 後も cliptrim.dll がありません".to_string())
    }
}

fn run_csharp(args: &[String]) -> std::io::Result<(i32, String)> {
    let dll = csharp_cli_dll().expect("csharp dll resolved");
    let dotnet = dotnet().expect("dotnet resolved");
    let output = Command::new(dotnet).arg(dll).args(args).output()?;
    Ok((
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout).into_owned(),
    ))
}

fn run_rust(args: &[String]) -> std::io::Result<(i32, String)> {
    let output = Command::new(rust_cli()).args(args).output()?;
    Ok((
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout).into_owned(),
    ))
}

fn collect_diffs(
    expected: &serde_json::Value,
    actual: &serde_json::Value,
    path: &str,
    diffs: &mut Vec<String>,
) {
    match (expected, actual) {
        (serde_json::Value::Object(left), serde_json::Value::Object(right)) => {
            for (key, value) in left {
                if VOLATILE_KEYS.contains(&key.as_str()) {
                    continue;
                }
                let child = format!("{path}.{key}");
                match right.get(key) {
                    None => diffs.push(format!("{child}: C# 側にだけある（{value}）")),
                    Some(other) => collect_diffs(value, other, &child, diffs),
                }
            }
            for key in right.keys() {
                if !left.contains_key(key) && !VOLATILE_KEYS.contains(&key.as_str()) {
                    diffs.push(format!("{path}.{key}: Rust 側にだけある（{}）", right[key]));
                }
            }
        }
        (serde_json::Value::Array(left), serde_json::Value::Array(right)) => {
            if left.len() != right.len() {
                diffs.push(format!(
                    "{path}: 配列の長さが違う（C#={}, Rust={}）",
                    left.len(),
                    right.len()
                ));
            }
            for (index, (l, r)) in left.iter().zip(right.iter()).enumerate() {
                collect_diffs(l, r, &format!("{path}[{index}]"), diffs);
            }
        }
        _ => {
            if expected != actual {
                diffs.push(format!("{path}: C#={expected} / Rust={actual}"));
            }
        }
    }
}

fn compare_case(label: &str, cs_args: &[String], rs_args: &[String]) -> Vec<String> {
    let (cs_code, cs_out) = run_csharp(cs_args).expect("run C# cli");
    let (rs_code, rs_out) = run_rust(rs_args).expect("run Rust cli");

    let mut diffs = Vec::new();
    if cs_code != rs_code {
        diffs.push(format!("exit code: C#={cs_code} / Rust={rs_code}"));
    }

    match (
        serde_json::from_str::<serde_json::Value>(&cs_out),
        serde_json::from_str::<serde_json::Value>(&rs_out),
    ) {
        (Ok(expected), Ok(actual)) => {
            collect_diffs(&expected, &actual, "$", &mut diffs);
        }
        _ => {
            if cs_out != rs_out {
                diffs.push(format!(
                    "stdout が一致しません:\nC#: {cs_out}\nRust: {rs_out}"
                ));
            }
        }
    }

    for diff in &diffs {
        eprintln!("[{label}] {diff}");
    }
    diffs
}

fn cleanup(dir: &Path) {
    if std::env::var("CLIPTRIM_KEEP_DIFF").is_err() {
        let _ = std::fs::remove_dir_all(dir);
    }
}

// ============================== 素材 ==============================

/// `MediaFixtures` と同じ合成素材（differential.rs と同じ生成方法）。
fn fixture() -> Option<PathBuf> {
    let locator = MediaToolLocator::create_default();
    let ffmpeg = locator
        .resolve(MediaToolKind::Ffmpeg, cliptrim_media::CancelToken::none())
        .ok()?;
    let directory =
        std::env::temp_dir().join(format!("cliptrim-learn-diff-{}", std::process::id()));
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

// ============================== 試験 ==============================

#[test]
fn learn_status_同じ学習データでcsと一致() {
    if ci_skip::should_skip_dotnet() {
        return;
    }
    if ensure_csharp_cli().is_err() {
        eprintln!("SKIP: C# CLI を使えません");
        return;
    }
    let dir = temp_dir("status");
    seed_data(&dir, 12);

    let args = learn_args("status", &dir, &[]);
    let diffs = compare_case("learn status", &args, &args);
    cleanup(&dir);
    assert!(diffs.is_empty(), "{} 件の差分", diffs.len());
}

// 2026-12-30 学習モデル監査（FEATURE_SCHEMA_VERSION v3・Logistic/GBDT/Platt/Viterbi 修正）で
// 凍結済み C# v2 の学習・推論結果から意図的に分岐。`learn status`（データ互換）は引き続き検査する。
#[ignore = "2026-12-30 学習モデル監査（FEATURE_SCHEMA_VERSION v3）で凍結済み C# v2 から意図的に分岐"]
#[test]
fn learn_eval_同じ学習データでcsと一致() {
    if ci_skip::should_skip_dotnet() {
        return;
    }
    if ensure_csharp_cli().is_err() {
        eprintln!("SKIP: C# CLI を使えません");
        return;
    }
    let dir = temp_dir("eval");
    seed_data(&dir, 12);

    let args = learn_args("eval", &dir, &[]);
    let diffs = compare_case("learn eval", &args, &args);
    cleanup(&dir);
    assert!(diffs.is_empty(), "{} 件の差分", diffs.len());
}

#[ignore = "2026-12-30 学習モデル監査（FEATURE_SCHEMA_VERSION v3）で凍結済み C# v2 から意図的に分岐"]
#[test]
fn learn_train_同じ学習データでcsと一致() {
    if ci_skip::should_skip_dotnet() {
        return;
    }
    if ensure_csharp_cli().is_err() {
        eprintln!("SKIP: C# CLI を使えません");
        return;
    }
    // 書き込みを伴うので、同じ内容の 2 つのディレクトリを用意する。
    let dir_cs = temp_dir("train-cs");
    let dir_rs = temp_dir("train-rs");
    seed_data(&dir_cs, 12);
    seed_data(&dir_rs, 12);

    let mut diffs = compare_case(
        "learn train",
        &learn_args("train", &dir_cs, &[]),
        &learn_args("train", &dir_rs, &[]),
    );
    // 学習後の status も揃う（モデルの保存・世代の鎖を含む）。
    diffs.extend(compare_case(
        "learn status after train",
        &learn_args("status", &dir_cs, &[]),
        &learn_args("status", &dir_rs, &[]),
    ));

    cleanup(&dir_cs);
    cleanup(&dir_rs);
    assert!(diffs.is_empty(), "{} 件の差分", diffs.len());
}

#[ignore = "2026-12-30 学習モデル監査（FEATURE_SCHEMA_VERSION v3）で凍結済み C# v2 から意図的に分岐"]
#[test]
fn learn_suggest_学習済みモデルでcsと一致() {
    if ci_skip::should_skip_dotnet() {
        return;
    }
    if ensure_csharp_cli().is_err() {
        eprintln!("SKIP: C# CLI を使えません");
        return;
    }
    let Some(source) = fixture() else {
        eprintln!("SKIP: 合成素材を作れません");
        return;
    };

    let dir_cs = temp_dir("suggest-cs");
    let dir_rs = temp_dir("suggest-rs");
    seed_data(&dir_cs, 12);
    seed_data(&dir_rs, 12);
    // 両側で同じデータから学習し、採用モデルで提案を出す。
    let _ = run_csharp(&learn_args("train", &dir_cs, &[])).expect("train C#");
    let _ = run_rust(&learn_args("train", &dir_rs, &[])).expect("train Rust");

    let diffs = compare_case(
        "learn suggest",
        &[
            "learn".to_string(),
            "suggest".to_string(),
            source.to_string_lossy().into_owned(),
            "--data-dir".to_string(),
            dir_cs.to_string_lossy().into_owned(),
        ],
        &[
            "learn".to_string(),
            "suggest".to_string(),
            source.to_string_lossy().into_owned(),
            "--data-dir".to_string(),
            dir_rs.to_string_lossy().into_owned(),
        ],
    );

    cleanup(&dir_cs);
    cleanup(&dir_rs);
    assert!(diffs.is_empty(), "{} 件の差分", diffs.len());
}
