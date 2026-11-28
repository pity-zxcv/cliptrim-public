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

mod ci_skip;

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
    // 実行時の CARGO_MANIFEST_DIR を優先する。target は全 worktree で共有しているため、
    // コンパイル時の env! は「最初にビルドした worktree」のパスが焼き込まれ、
    // その worktree を消すと見つからなくなる（cargo は内容が同じなら再ビルドしない）。
    let manifest_dir = std::env::var_os("CARGO_MANIFEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")));
    manifest_dir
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
    if ci_skip::should_skip_dotnet() {
        return;
    }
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
    if ci_skip::should_skip_dotnet() {
        return;
    }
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
    if ci_skip::should_skip_dotnet() {
        return;
    }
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
    if ci_skip::should_skip_dotnet() {
        return;
    }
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

// ============================== export / verify ==============================
// 差分規則（tests/differential/README.md）: 出力 MP4 のバイト一致ではなく、
// 検証レポート内容（チェック列・判定・不一致数）の一致を見る。
// planId / rangeId / パス / 時刻 / 経過時間は毎回変わるので比較しない。

/// 検証レポートから比較対象を抜き出す: (passed, level, [(code, passed, mismatchCount)])。
fn verification_digest(report: &serde_json::Value) -> Option<String> {
    let mut digest = String::new();
    digest.push_str(&format!(
        "passed={} level={} tool={}\n",
        report.get("passed")?,
        report.get("level")?,
        report.get("tool")?
    ));
    for check in report.get("checks")?.as_array()? {
        digest.push_str(&format!(
            "  {} passed={} mismatches={}\n",
            check.get("code")?,
            check.get("passed")?,
            check.get("mismatchCount")?
        ));
    }
    Some(digest)
}

/// 同素材・同範囲で C# / Rust 両 CLI の export を実行し、export JSON の
/// 検証レポート部分と、その後の verify verdict を突き合わせる。
fn export_verify_case(label: &str, source: &Path, range: &str, extra: &[&str]) -> Vec<String> {
    let mut diffs = Vec::new();
    // 同じプロセス内で並列に走る試験どうしが同じフォルダーを消し合わないよう、連番も付ける。
    static CASE_SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let seq = CASE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let stamp = format!("{}-{seq}", std::process::id());
    let dir_cs = std::env::temp_dir().join(format!("cliptrim-diff-exp-cs-{stamp}"));
    let dir_rs = std::env::temp_dir().join(format!("cliptrim-diff-exp-rs-{stamp}"));
    let _ = std::fs::remove_dir_all(&dir_cs);
    let _ = std::fs::remove_dir_all(&dir_rs);

    let mut arguments = vec![
        "export".to_string(),
        "--source".to_string(),
        source.to_string_lossy().into_owned(),
        "--range".to_string(),
        range.to_string(),
    ];
    for item in extra {
        arguments.push(item.to_string());
    }

    let (cs_code, cs_out) = {
        let mut a = arguments.clone();
        a.push("--out".to_string());
        a.push(dir_cs.to_string_lossy().into_owned());
        // plan を保存先に出して verify <dir> が plan 経路を通るようにする。
        a.push("--plan-out".to_string());
        a.push(
            dir_cs
                .join("x.cliptrim-plan.json")
                .to_string_lossy()
                .into_owned(),
        );
        run_csharp(&a).expect("run C# export")
    };
    let (rs_code, rs_out) = {
        let mut a = arguments.clone();
        a.push("--out".to_string());
        a.push(dir_rs.to_string_lossy().into_owned());
        a.push("--plan-out".to_string());
        a.push(
            dir_rs
                .join("x.cliptrim-plan.json")
                .to_string_lossy()
                .into_owned(),
        );
        run_rust(&a).expect("run Rust export")
    };

    if cs_code != rs_code {
        diffs.push(format!("export exit code: C#={cs_code} / Rust={rs_code}"));
    }

    match (
        serde_json::from_str::<serde_json::Value>(&cs_out),
        serde_json::from_str::<serde_json::Value>(&rs_out),
    ) {
        (Ok(expected), Ok(actual)) => {
            for key in ["ok", "cancelled", "verifyLevel"] {
                if expected.get(key) != actual.get(key) {
                    diffs.push(format!(
                        "export.{key}: C#={} / Rust={}",
                        expected[key], actual[key]
                    ));
                }
            }
            if expected.get("totals") != actual.get("totals") {
                diffs.push(format!(
                    "export.totals: C#={} / Rust={}",
                    expected["totals"], actual["totals"]
                ));
            }
            let cs_clips = expected["clips"].as_array().cloned().unwrap_or_default();
            let rs_clips = actual["clips"].as_array().cloned().unwrap_or_default();
            if cs_clips.len() != rs_clips.len() {
                diffs.push(format!(
                    "export.clips: 件数が違う C#={} / Rust={}",
                    cs_clips.len(),
                    rs_clips.len()
                ));
            }
            for (i, (c, r)) in cs_clips.iter().zip(rs_clips.iter()).enumerate() {
                for key in ["succeeded", "errorCode", "audioPrimingMode"] {
                    if c.get(key) != r.get(key) {
                        diffs.push(format!(
                            "export.clips[{i}].{key}: C#={} / Rust={}",
                            c[key], r[key]
                        ));
                    }
                }
                // 検証レポートの内容一致（本差分の中身）。
                match (
                    c.get("verification").and_then(verification_digest),
                    r.get("verification").and_then(verification_digest),
                ) {
                    (Some(c_digest), Some(r_digest)) => {
                        if c_digest != r_digest {
                            diffs.push(format!(
                                "export.clips[{i}].verification:\nC#:\n{c_digest}Rust:\n{r_digest}"
                            ));
                        }
                    }
                    (a, b) if a.is_some() != b.is_some() => {
                        diffs.push(format!("export.clips[{i}].verification: 片方だけある"));
                    }
                    _ => {}
                }
            }
        }
        _ => diffs.push("export stdout が JSON ではない".to_string()),
    }

    // verify <dir>: 双方とも plan 経路で再検証し、verdict と checks を比較。
    let (vcs_code, vcs_out) =
        run_csharp(&["verify".to_string(), dir_cs.to_string_lossy().into_owned()])
            .expect("run C# verify");
    let (vrs_code, vrs_out) =
        run_rust(&["verify".to_string(), dir_rs.to_string_lossy().into_owned()])
            .expect("run Rust verify");

    if vcs_code != vrs_code {
        diffs.push(format!("verify exit code: C#={vcs_code} / Rust={vrs_code}"));
    }
    match (
        serde_json::from_str::<serde_json::Value>(&vcs_out),
        serde_json::from_str::<serde_json::Value>(&vrs_out),
    ) {
        (Ok(expected), Ok(actual)) => {
            if expected.get("passed") != actual.get("passed") {
                diffs.push(format!(
                    "verify.passed: C#={} / Rust={}",
                    expected["passed"], actual["passed"]
                ));
            }
            let cs_clips = expected["clips"].as_array().cloned().unwrap_or_default();
            let rs_clips = actual["clips"].as_array().cloned().unwrap_or_default();
            if cs_clips.len() != rs_clips.len() {
                diffs.push(format!(
                    "verify.clips: 件数が違う C#={} / Rust={}",
                    cs_clips.len(),
                    rs_clips.len()
                ));
            }
            for (i, (c, r)) in cs_clips.iter().zip(rs_clips.iter()).enumerate() {
                match (
                    c.get("verification").and_then(verification_digest),
                    r.get("verification").and_then(verification_digest),
                ) {
                    (Some(c_digest), Some(r_digest)) => {
                        if c_digest != r_digest {
                            diffs.push(format!(
                                "verify.clips[{i}].verification:\nC#:\n{c_digest}Rust:\n{r_digest}"
                            ));
                        }
                    }
                    (a, b) if a.is_some() != b.is_some() => {
                        diffs.push(format!("verify.clips[{i}].verification: 片方だけある"));
                    }
                    _ => {}
                }
            }
        }
        _ => diffs.push("verify stdout が JSON ではない".to_string()),
    }

    let _ = std::fs::remove_dir_all(&dir_cs);
    let _ = std::fs::remove_dir_all(&dir_rs);

    for diff in &diffs {
        eprintln!("[{label}] {diff}");
    }
    diffs
}

#[test]
fn export_verify_fixture_report_matches() {
    if ci_skip::should_skip_dotnet() {
        return;
    }
    if ensure_csharp_cli().is_err() {
        eprintln!("SKIP: C# CLI が使えません");
        return;
    }
    let Some(path) = fixture() else {
        eprintln!("SKIP: 合成素材が作れません");
        return;
    };

    let mut diffs = Vec::new();
    diffs.extend(export_verify_case("export standard", path, "1.0-3.0", &[]));
    diffs.extend(export_verify_case(
        "export strong",
        path,
        "1.0-3.0",
        &["--verify", "strong"],
    ));
    assert!(diffs.is_empty(), "{} 件の差分", diffs.len());
}

#[test]
fn export_verify_real_sample_report_matches() {
    if ci_skip::should_skip_dotnet() {
        return;
    }
    let samples = real_samples();
    if samples.is_empty() {
        eprintln!("SKIP: {ENABLE_VARIABLE}=1 ではない、または実素材がありません");
        return;
    }
    if ensure_csharp_cli().is_err() {
        eprintln!("SKIP: C# CLI が使えません");
        return;
    }

    let mut diffs = Vec::new();
    for path in &samples {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        diffs.extend(export_verify_case(
            &format!("export standard {name}"),
            path,
            "1.0-3.0",
            &[],
        ));
    }
    assert!(diffs.is_empty(), "{} 件の差分", diffs.len());
}
