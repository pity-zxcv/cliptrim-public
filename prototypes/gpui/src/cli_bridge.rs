//! C# の既存ロジックとの接続（試作）: `cliptrim probe` / `cliptrim index` を子プロセスで呼び、
//! 標準出力の JSON を読む。CLI 側には手を入れず、既存の出力形式をそのまま使う。
//!
//! 本実装では常駐サイドカー（cliptrim --serve 的なもの）+ JSON-RPC にする想定。
//! ここでの実測値（起動込みの所要時間）がその判断材料になる。

use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Instant;

use serde_json::Value;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Debug, Default)]
pub struct SourceInfo {
    pub size_bytes: u64,
    pub duration: f64,
    pub video_codec: String,
    pub width: u32,
    pub height: u32,
    pub fps: String,
    pub audio: String,
    pub supported: bool,
    pub issues: Vec<String>,
    pub probe_ms: u128,
    // index
    pub frame_count: Option<u64>,
    pub safe_boundary_count: Option<u64>,
    pub index_ms: Option<u128>,
    pub index_inner_ms: Option<u64>,
}

fn run(cli: &Path, args: &[&str]) -> anyhow::Result<(Value, u128)> {
    let started = Instant::now();
    let out = Command::new(cli)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()?;
    let ms = started.elapsed().as_millis();
    if !out.status.success() {
        anyhow::bail!("cliptrim {} が終了コード {:?} で終わりました", args[0], out.status.code());
    }
    Ok((serde_json::from_slice(&out.stdout)?, ms))
}

/// 数値は文字列（"2378388311"）で来るものと数値で来るものが混在する。
fn num(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse().ok()))
}

pub fn probe(cli: &Path, source: &Path) -> anyhow::Result<SourceInfo> {
    let src = source.to_string_lossy();
    let (json, ms) = run(cli, &["probe", &src, "--no-sha256"])?;
    let streams = json["streams"].as_array().cloned().unwrap_or_default();
    let video = streams.iter().find(|s| s["codecType"] == "video");
    let audio = streams.iter().find(|s| s["codecType"] == "audio");
    let fps = video
        .and_then(|v| v["averageFrameRate"].as_str())
        .map(|r| match r.split_once('/') {
            Some((n, d)) if d == "1" => n.to_string(),
            Some((n, d)) => {
                let (n, d): (f64, f64) = (n.parse().unwrap_or(0.0), d.parse().unwrap_or(1.0));
                format!("{:.2}", n / d.max(1.0))
            }
            None => r.to_string(),
        })
        .unwrap_or_default();
    Ok(SourceInfo {
        size_bytes: num(&json["size"]).unwrap_or(0.0) as u64,
        duration: num(&json["duration"]).unwrap_or(0.0),
        video_codec: video
            .and_then(|v| v["codecName"].as_str())
            .unwrap_or("")
            .to_uppercase(),
        width: video.and_then(|v| v["width"].as_u64()).unwrap_or(0) as u32,
        height: video.and_then(|v| v["height"].as_u64()).unwrap_or(0) as u32,
        fps,
        audio: audio
            .map(|a| {
                format!(
                    "{} {}ch",
                    a["codecName"].as_str().unwrap_or("").to_uppercase(),
                    a["channels"].as_u64().unwrap_or(0)
                )
            })
            .unwrap_or_else(|| "なし".into()),
        supported: json["eligibility"]["isSupported"].as_bool().unwrap_or(false),
        issues: json["eligibility"]["issues"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter(|i| i["severity"] != "Info")
                    .filter_map(|i| i["message"].as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default(),
        probe_ms: ms,
        ..Default::default()
    })
}

pub fn index_into(cli: &Path, source: &Path, info: &mut SourceInfo) -> anyhow::Result<()> {
    let src = source.to_string_lossy();
    let (json, ms) = run(cli, &["index", &src])?;
    info.frame_count = num(&json["video"]["frameCount"]).map(|v| v as u64);
    info.safe_boundary_count = num(&json["video"]["safeBoundaryCount"]).map(|v| v as u64);
    info.index_ms = Some(ms);
    info.index_inner_ms = num(&json["elapsedMs"]).map(|v| v as u64);
    Ok(())
}
