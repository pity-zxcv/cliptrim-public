//! 差分試験ハーネス（tests/differential/README.md の R3 範囲）。
//!
//! C# 版 `cliptrim`（src/ClipTrim.Cli）と Rust 版 `cliptrim` を同じ素材・同じ
//! 引数で実行し、出力 JSON をキー単位で突き合わせる。
//!
//! 実行条件:
//! - C# 側: `{repo}/src/ClipTrim.Cli/bin/Debug/net10.0/cliptrim.dll` と dotnet。
//!   dotnet は `CLIPTRIM_DOTNET` → `{repo}/.dotnet/dotnet.exe` → PATH の順で探す。
//!   dll が無ければ dotnet で build を試み、それでも無理なら試験をスキップする。
//! - 合成素材: ffmpeg + libx265 が必要（無ければスキップ）。
//! - 実素材: `CLIPTRIM_MEDIA_TESTS=1` のときだけ。`CLIPTRIM_MEDIA_SAMPLE` で
//!   1本目を差し替えられる（既定 D:\obs の OBS 録画。読み取り専用）。
//!
//! 揮発キー（実行のたびに変わる値）は比較対象外: `capturedAt`（実体識別の
//! 取得時刻）と `elapsedMs`（索引の経過時間）。

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use cliptrim_media::tools::{MediaToolKind, MediaToolLocator};

const ENABLE_VARIABLE: &str = "CLIPTRIM_MEDIA_TESTS";
const SAMPLE_PATH_VARIABLE: &str = "CLIPTRIM_MEDIA_SAMPLE";
const DEFAULT_SAMPLE_PATH: &str = r"D:\obs\Replay 2026-11-07 15-13-25.mp4";

/// JSON 比較で無視する揮発キー。
const VOLATILE_KEYS: &[&str] = &["capturedAt", "elapsedMs"];

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root")
}

fn rust_cli() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_cliptrim"))
}

fn dotnet() -> Option<PathBuf> {
    if let Ok(value) = std::env::var("CLIPTRIM_DOTNET") {
        let path = PathBuf::from(value);
        if path.is_file() {
            return Some(path);
        }
    }
    let local = repo_root().join(".dotnet").join("dotnet.exe");
    if local.is_file() {
        return Some(local);
    }
    // PATH の dotnet（ランタイムだけでも `dotnet cliptrim.dll` は動く）。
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

fn csharp_cli_dll() -> PathBuf {
    repo_root()
        .join("src")
        .join("ClipTrim.Cli")
        .join("bin")
        .join("Debug")
        .join("net10.0")
        .join("cliptrim.dll")
}

/// C# CLI を使える状態にする（必要なら build）。使えなければ理由を返す。
fn ensure_csharp_cli() -> Result<PathBuf, String> {
    let dll = csharp_cli_dll();
    if dll.is_file() {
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
    if dll.is_file() {
        Ok(dll)
    } else {
        Err(format!("build 後も {} がありません", dll.display()))
    }
}

/// `cliptrim <args>` を実行し (exit_code, stdout) を返す。
fn run_csharp(args: &[String]) -> std::io::Result<(i32, String)> {
    let dll = csharp_cli_dll();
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

// ============================== JSON 比較 ==============================

/// 2 つの JSON をキー単位で比較し、差分パスを集める。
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

/// 1 ケース実行して差分を返す。exit code も揃える。
fn compare_case(label: &str, args: &[String]) -> Vec<String> {
    let (cs_code, cs_out) = run_csharp(args).expect("run C# cli");
    let (rs_code, rs_out) = run_rust(args).expect("run Rust cli");

    let mut diffs = Vec::new();
    if cs_code != rs_code {
        diffs.push(format!("exit code: C#={cs_code} / Rust={rs_code}"));
    }

    // stdout は JSON または空。JSON でなければ文字列として比較する。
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

fn args(command: &str, path: &Path, extra: &[&str]) -> Vec<String> {
    let mut list = vec![command.to_string(), path.to_string_lossy().into_owned()];
    list.extend(extra.iter().map(|s| s.to_string()));
    list
}

// ============================== 素材 ==============================

static FIXTURE: OnceLock<Option<PathBuf>> = OnceLock::new();

/// `MediaFixtures` と同じ合成素材（HEVC Main 8bit + AAC-LC、240fps、1/15360）。
fn fixture() -> Option<&'static Path> {
    FIXTURE.get_or_init(create_fixture).as_deref()
}

fn create_fixture() -> Option<PathBuf> {
    let locator = MediaToolLocator::create_default();
    let ffmpeg = locator
        .resolve(MediaToolKind::Ffmpeg, cliptrim_media::CancelToken::none())
        .ok()?;
    let directory =
        std::env::temp_dir().join(format!("cliptrim-diff-fixtures-{}", std::process::id()));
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

fn real_samples() -> Vec<PathBuf> {
    if std::env::var(ENABLE_VARIABLE).as_deref() != Ok("1") {
        return Vec::new();
    }
    let mut samples = Vec::new();
    let sample = std::env::var(SAMPLE_PATH_VARIABLE)
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| DEFAULT_SAMPLE_PATH.to_string());
    if Path::new(&sample).is_file() {
        samples.push(PathBuf::from(sample));
    }
    // D:\obs の小さい方から数本（読み取り専用）。
    if let Ok(entries) = std::fs::read_dir(r"D:\obs") {
        let mut files: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.extension()
                    .map(|e| e.eq_ignore_ascii_case("mp4"))
                    .unwrap_or(false)
            })
            .collect();
        files.sort_by_key(|p| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0));
        for file in files.into_iter().take(3) {
            if !samples.contains(&file) {
                samples.push(file);
            }
        }
    }
    samples
}

// ============================== 試験 ==============================

#[test]
fn probe_合成素材でcsと一致() {
    if ensure_csharp_cli().is_err() {
        eprintln!("SKIP: C# CLI を使えません");
        return;
    }
    let Some(path) = fixture() else {
        eprintln!("SKIP: 合成素材を作れません");
        return;
    };

    let mut diffs = Vec::new();
    diffs.extend(compare_case(
        "probe --no-sha256",
        &args("probe", path, &["--no-sha256"]),
    ));
    diffs.extend(compare_case("probe(sha256)", &args("probe", path, &[])));
    assert!(diffs.is_empty(), "{} 件の差分", diffs.len());
}

#[test]
fn index_合成素材でcsと一致() {
    if ensure_csharp_cli().is_err() {
        eprintln!("SKIP: C# CLI を使えません");
        return;
    }
    let Some(path) = fixture() else {
        eprintln!("SKIP: 合成素材を作れません");
        return;
    };

    let mut diffs = Vec::new();
    diffs.extend(compare_case("index", &args("index", path, &[])));
    diffs.extend(compare_case(
        "index --sha256",
        &args("index", path, &["--sha256"]),
    ));
    assert!(diffs.is_empty(), "{} 件の差分", diffs.len());
}

#[test]
fn probe_index_長い日本語・絵文字パスでcsと一致() {
    if ensure_csharp_cli().is_err() {
        eprintln!("SKIP: C# CLI を使えません");
        return;
    }
    let Some(source) = fixture() else {
        eprintln!("SKIP: 合成素材を作れません");
        return;
    };

    // 全角・空白・絵文字を含むパス（§0s のコードページ問題の踏み返し）。
    let directory =
        std::env::temp_dir().join(format!("cliptrim-差分 素材 🎬 {}", std::process::id()));
    std::fs::create_dir_all(&directory).expect("mkdir");
    let path = directory.join("録画 ２０２６年１１月 🎞️.mp4");
    std::fs::copy(source, &path).expect("copy");

    let mut diffs = Vec::new();
    diffs.extend(compare_case(
        "probe(emoji)",
        &args("probe", &path, &["--no-sha256"]),
    ));
    diffs.extend(compare_case("index(emoji)", &args("index", &path, &[])));

    let _ = std::fs::remove_dir_all(&directory);
    assert!(diffs.is_empty(), "{} 件の差分", diffs.len());
}

#[test]
fn probe_index_実素材でcsと一致() {
    let samples = real_samples();
    if samples.is_empty() {
        eprintln!("SKIP: {ENABLE_VARIABLE}=1 ではないか実素材がありません");
        return;
    }
    if ensure_csharp_cli().is_err() {
        eprintln!("SKIP: C# CLI を使えません");
        return;
    }

    let mut diffs = Vec::new();
    for path in &samples {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        diffs.extend(compare_case(
            &format!("probe {name}"),
            &args("probe", path, &["--no-sha256"]),
        ));
        diffs.extend(compare_case(
            &format!("index {name}"),
            &args("index", path, &[]),
        ));
    }
    assert!(diffs.is_empty(), "{} 件の差分", diffs.len());
}

#[test]
fn usage_error_引数不正は同じ終了コード() {
    if ensure_csharp_cli().is_err() {
        eprintln!("SKIP: C# CLI を使えません");
        return;
    }

    // 位置引数なし・未知オプション・未知コマンド。stderr メッセージは
    // 文言一致までは求めず、終了コード（両方 1）を揃える。
    for arguments in [
        vec!["probe".to_string()],
        vec![
            "probe".to_string(),
            "x.mp4".to_string(),
            "--bogus".to_string(),
        ],
        vec!["bogus".to_string()],
    ] {
        let (cs_code, _) = run_csharp(&arguments).expect("run C#");
        let (rs_code, _) = run_rust(&arguments).expect("run Rust");
        assert_eq!(
            cs_code, rs_code,
            "args={arguments:?}: C#={cs_code} Rust={rs_code}"
        );
        assert_eq!(1, rs_code, "usage error は 1（C# と同じ）");
    }
}
