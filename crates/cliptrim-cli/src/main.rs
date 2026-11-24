//! cliptrim CLI（Rust 版）。C# 版 `ClipTrim.Cli` と同じコマンド・同じ引数・
//! 同じ JSON（差分試験の要: tests/differential/ で同素材・同引数の出力を
//! 突き合わせる）。
//!
//! 終了コード（C# `Program` と同じ）: 0=成功 / 2=検証失敗 / 1=実行エラー。
//! 使い方エラーも 1（C# は CliUsageException を 1 で返す）。

mod learn;

use std::collections::{HashMap, HashSet};
use std::process::ExitCode;

use cliptrim_media::datetime::format_round_trip_utc;
use cliptrim_media::index::ffprobe_indexer::FfprobePacketIndexer;
use cliptrim_media::probe::document::FfprobeStreamInfo;
use cliptrim_media::probe::ffprobe::FfprobeProbe;
use cliptrim_media::probe::fingerprint;
use cliptrim_media::tools::{MediaToolKind, MediaToolLocator};
use serde_json::{Map, Value};

mod export_cmd;

const EXIT_SUCCESS: u8 = 0;
const EXIT_ERROR: u8 = 1;
const EXIT_VERIFICATION_FAILED: u8 = 2;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    ExitCode::from(run(&args))
}

fn run(args: &[String]) -> u8 {
    if args.is_empty() {
        print_help();
        return EXIT_ERROR;
    }

    let command = args[0].as_str();
    if command == "-h" || command == "--help" || command == "help" {
        print_help();
        return EXIT_SUCCESS;
    }

    let line = match CommandLine::parse(&args[1..]) {
        Ok(line) => line,
        Err(message) => {
            eprintln!("エラー: {message}");
            return EXIT_ERROR;
        }
    };

    match command {
        "probe" => match probe_command(&line) {
            Ok(code) => code,
            Err(error) => {
                eprintln!("エラー: {error}");
                EXIT_ERROR
            }
        },
        "index" => match index_command(&line) {
            Ok(code) => code,
            Err(error) => {
                eprintln!("エラー: {error}");
                EXIT_ERROR
            }
        },
        "export" => match export_cmd::export_command(&line) {
            Ok(code) => code,
            Err(error) => {
                eprintln!("エラー: {error}");
                EXIT_ERROR
            }
        },
        "verify" => match export_cmd::verify_command(&line) {
            Ok(code) => code,
            Err(error) => {
                eprintln!("エラー: {error}");
                EXIT_ERROR
            }
        },
        "learn" => match learn::run(&line) {
            Ok(code) => code,
            Err(error) => {
                eprintln!("エラー: {error}");
                EXIT_ERROR
            }
        },
        _ => {
            eprintln!("エラー: 未知のコマンドです: {command}");
            print_help();
            EXIT_ERROR
        }
    }
}

// ============================== CommandLine ==============================
// C# `CommandLine` の移植。--key value / --key=value / フラグに対応する。

struct CommandLine {
    positionals: Vec<String>,
    values: HashMap<String, Vec<String>>,
    flags: HashSet<String>,
}

impl CommandLine {
    const VALUE_OPTIONS: &'static [&'static str] = &[
        "source", "out", "range", "name", "verify", "plan", "plan-out", "data-dir", "level",
    ];
    const FLAG_OPTIONS: &'static [&'static str] =
        &["no-sha256", "sha256", "include-priming", "help", "force"];

    fn parse(arguments: &[String]) -> Result<Self, String> {
        let mut positionals = Vec::new();
        let mut values: HashMap<String, Vec<String>> = HashMap::new();
        let mut flags = HashSet::new();
        let mut pending_value_option: Option<&str> = None;

        for argument in arguments {
            if let Some(pending) = pending_value_option {
                values
                    .entry(pending.to_string())
                    .or_default()
                    .push(argument.clone());
                pending_value_option = None;
                continue;
            }

            if argument == "--" {
                continue;
            }

            if let Some(body) = argument.strip_prefix("--") {
                if let Some(separator) = body.find('=') {
                    let name = &body[..separator];
                    let value = &body[separator + 1..];
                    if !Self::VALUE_OPTIONS.contains(&name) {
                        return Err(format!("オプション {name} は値を受け取れません。"));
                    }
                    values
                        .entry(name.to_string())
                        .or_default()
                        .push(value.to_string());
                    continue;
                }

                if Self::VALUE_OPTIONS.contains(&body) {
                    pending_value_option = Some(body);
                    continue;
                }

                if Self::FLAG_OPTIONS.contains(&body) {
                    flags.insert(body.to_string());
                    continue;
                }

                return Err(format!("未知のオプションです: {argument}"));
            }

            let bytes = argument.as_bytes();
            if bytes.len() > 1 && bytes[0] == b'-' && !bytes[1].is_ascii_digit() && bytes[1] != b'.'
            {
                return Err(format!("未知のオプションです: {argument}"));
            }

            positionals.push(argument.clone());
        }

        if let Some(pending) = pending_value_option {
            return Err(format!("オプション --{pending} の値がありません。"));
        }

        Ok(Self {
            positionals,
            values,
            flags,
        })
    }

    #[allow(dead_code)]
    fn value(&self, name: &str) -> Option<&str> {
        self.values.get(name)?.last().map(String::as_str)
    }

    /// C# `line.Values(name)`。繰り返し指定を出現順に返す。
    fn values(&self, name: &str) -> Vec<String> {
        self.values.get(name).cloned().unwrap_or_default()
    }

    fn flag(&self, name: &str) -> bool {
        self.flags.contains(name)
    }
}

// ============================== CliJson ==============================
// C# `CliJson` の移植。64bit 整数は文字列で出す（technical-spec §4）。
// null はキーごと省略（DefaultIgnoreCondition = WhenWritingNull に相当）。

fn s(value: i64) -> Value {
    Value::String(value.to_string())
}

fn s_opt(value: Option<i64>) -> Option<Value> {
    value.map(s)
}

fn write_json(object: Map<String, Value>) {
    println!(
        "{}",
        serde_json::to_string_pretty(&Value::Object(object)).expect("json serialize")
    );
}

fn stream_json(stream: &FfprobeStreamInfo) -> Value {
    let mut object = Map::new();
    object.insert("index".to_string(), Value::from(stream.index));
    object.insert(
        "codecType".to_string(),
        Value::from(stream.codec_type.clone()),
    );
    object.insert(
        "codecName".to_string(),
        Value::from(stream.codec_name.clone()),
    );
    object.insert(
        "codecTag".to_string(),
        Value::from(stream.codec_tag_string.clone()),
    );
    object.insert(
        "timeBase".to_string(),
        Value::from(format_time_base(stream.time_base)),
    );
    if let Some(v) = s_opt(stream.start_pts) {
        object.insert("startPts".to_string(), v);
    }
    if let Some(v) = s_opt(stream.duration_ticks) {
        object.insert("durationTicks".to_string(), v);
    }
    object.insert("width".to_string(), Value::from(stream.width));
    object.insert("height".to_string(), Value::from(stream.height));
    object.insert("codedWidth".to_string(), Value::from(stream.coded_width));
    object.insert("codedHeight".to_string(), Value::from(stream.coded_height));
    object.insert(
        "pixelFormat".to_string(),
        Value::from(stream.pixel_format.clone()),
    );
    object.insert(
        "colorRange".to_string(),
        Value::from(stream.color_range.clone()),
    );
    object.insert(
        "colorSpace".to_string(),
        Value::from(stream.color_space.clone()),
    );
    object.insert(
        "colorTransfer".to_string(),
        Value::from(stream.color_transfer.clone()),
    );
    object.insert(
        "colorPrimaries".to_string(),
        Value::from(stream.color_primaries.clone()),
    );
    object.insert(
        "sampleAspectRatio".to_string(),
        Value::from(stream.sample_aspect_ratio.clone()),
    );
    object.insert(
        "displayAspectRatio".to_string(),
        Value::from(stream.display_aspect_ratio.clone()),
    );
    object.insert("profile".to_string(), Value::from(stream.profile.clone()));
    if let Some(level) = stream.level {
        object.insert("level".to_string(), Value::from(level));
    }
    object.insert("hasBFrames".to_string(), Value::from(stream.has_b_frames));
    object.insert(
        "extradataSize".to_string(),
        Value::from(stream.extradata_size),
    );
    object.insert("sampleRate".to_string(), Value::from(stream.sample_rate));
    object.insert("channels".to_string(), Value::from(stream.channels));
    object.insert(
        "channelLayout".to_string(),
        Value::from(stream.channel_layout.clone()),
    );
    if let Some(padding) = stream.initial_padding {
        object.insert("initialPadding".to_string(), Value::from(padding));
    }
    object.insert(
        "averageFrameRate".to_string(),
        Value::from(stream.average_frame_rate.clone()),
    );
    Value::Object(object)
}

/// `PlanFile.FormatTimeBase`。
fn format_time_base(time_base: cliptrim_core::TimeBase) -> String {
    format!("{}/{}", time_base.numerator(), time_base.denominator())
}

fn eligibility_json(eligibility: &cliptrim_core::EligibilityResult) -> Value {
    serde_json::to_value(eligibility).expect("eligibility serialize")
}

// ============================== probe ==============================

fn probe_command(line: &CommandLine) -> Result<u8, String> {
    if line.positionals.len() != 1 {
        return Err("probe には元動画のパスが1つ必要です。".to_string());
    }

    let source_path = resolve_input_path(&line.positionals[0])?;
    let locator = MediaToolLocator::create_default();
    let ffmpeg = locator
        .resolve(MediaToolKind::Ffmpeg, cliptrim_media::CancelToken::none())
        .map_err(|e| e.to_string())?;
    let ffprobe_tool = locator
        .resolve(MediaToolKind::Ffprobe, cliptrim_media::CancelToken::none())
        .map_err(|e| e.to_string())?;
    eprintln!(
        "ffmpeg: {} / ffprobe: {}",
        ffmpeg.version, ffprobe_tool.version
    );

    let probe = FfprobeProbe::new(Some(locator));
    eprintln!("ffprobe で解析しています...");
    let outcome = probe
        .probe_document(&source_path)
        .map_err(|e| e.to_string())?;

    let mut sha256 = String::new();
    if !line.flag("no-sha256") {
        let total = std::fs::metadata(&source_path)
            .map_err(|e| e.to_string())?
            .len() as i64;
        eprintln!("SHA-256 を計算しています...");
        let mut last_percent = -1i64;
        sha256 = fingerprint::compute_sha256(
            &source_path,
            Some(&mut |bytes: i64| {
                if total <= 0 {
                    return;
                }
                let percent = (bytes * 100 / total).clamp(0, 100);
                if percent != last_percent && percent % 10 == 0 {
                    last_percent = percent;
                    eprintln!("SHA-256 {percent}%");
                }
            }),
        )
        .map_err(|e| e.to_string())?;
    }

    let identity = outcome.result.identity.with_fingerprint(&sha256);

    let mut object = Map::new();
    object.insert("command".to_string(), Value::from("probe"));
    object.insert(
        "path".to_string(),
        Value::from(identity.canonical_path.clone()),
    );
    object.insert("size".to_string(), s(identity.size));
    object.insert("sha256".to_string(), Value::from(sha256));
    object.insert(
        "volumeSerial".to_string(),
        Value::from(identity.volume_serial.clone()),
    );
    object.insert("fileId".to_string(), Value::from(identity.file_id.clone()));
    object.insert(
        "lastWriteTime".to_string(),
        Value::from(format_round_trip_utc(identity.last_write_utc_ticks)),
    );
    object.insert(
        "capturedAt".to_string(),
        Value::from(format_round_trip_utc(identity.captured_at_utc_ticks)),
    );
    object.insert(
        "format".to_string(),
        Value::from(outcome.document.format.format_name.clone()),
    );
    if let Some(duration) = &outcome.document.format.duration {
        object.insert("duration".to_string(), Value::from(duration.clone()));
    }
    object.insert(
        "movieTimeBase".to_string(),
        Value::from(format_time_base(outcome.result.movie_time_base)),
    );

    let mut tools = Map::new();
    tools.insert("ffmpeg".to_string(), Value::from(ffmpeg.version.clone()));
    tools.insert(
        "ffprobe".to_string(),
        Value::from(ffprobe_tool.version.clone()),
    );
    object.insert("tools".to_string(), Value::Object(tools));

    object.insert(
        "streams".to_string(),
        Value::Array(outcome.document.streams.iter().map(stream_json).collect()),
    );
    object.insert(
        "eligibility".to_string(),
        eligibility_json(&outcome.result.eligibility),
    );

    write_json(object);
    Ok(EXIT_SUCCESS)
}

/// `ProbeCommand.ResolveInputPath`。
fn resolve_input_path(path: &str) -> Result<String, String> {
    let full = cliptrim_media::tools::full_path(path).map_err(|e| e.to_string())?;
    if !full.is_file() {
        return Err(format!("元動画が見つかりません: {}", full.display()));
    }
    Ok(full.to_string_lossy().into_owned())
}

// ============================== index ==============================

fn index_command(line: &CommandLine) -> Result<u8, String> {
    if line.positionals.len() != 1 {
        return Err("index には元動画のパスが1つ必要です。".to_string());
    }

    let source_path = resolve_input_path(&line.positionals[0])?;
    let locator = MediaToolLocator::create_default();
    let probe = FfprobeProbe::new(Some(locator));
    let indexer = FfprobePacketIndexer::new(Some(probe), None);
    eprintln!("パケット索引を構築しています...");
    let result = indexer
        .build_detailed(&source_path, None)
        .map_err(|e| e.to_string())?;
    let index = &result.index;

    let mut sha256 = String::new();
    if line.flag("sha256") {
        let total = std::fs::metadata(&source_path)
            .map_err(|e| e.to_string())?
            .len() as i64;
        eprintln!("SHA-256 を計算しています...");
        let mut last_percent = -1i64;
        sha256 = fingerprint::compute_sha256(
            &source_path,
            Some(&mut |bytes: i64| {
                if total <= 0 {
                    return;
                }
                let percent = (bytes * 100 / total).clamp(0, 100);
                if percent != last_percent && percent % 10 == 0 {
                    last_percent = percent;
                    eprintln!("SHA-256 {percent}%");
                }
            }),
        )
        .map_err(|e| e.to_string())?;
    }

    let video = index.video();
    let mut video_object = Map::new();
    video_object.insert(
        "streamIndex".to_string(),
        Value::from(video.descriptor().index),
    );
    video_object.insert(
        "timeBase".to_string(),
        Value::from(format_time_base(video.time_base())),
    );
    video_object.insert("packetCount".to_string(), s(video.count() as i64));
    video_object.insert("totalBytes".to_string(), s(video.total_bytes()));
    video_object.insert("firstPts".to_string(), s(video.start_pts()));
    video_object.insert("lastEndPts".to_string(), s(video.end_pts()));
    video_object.insert("frameCount".to_string(), s(video.count() as i64));
    video_object.insert(
        "nominalFrameDuration".to_string(),
        s(index.nominal_frame_duration()),
    );
    let boundaries = index.safe_boundary_pts();
    video_object.insert("safeBoundaryCount".to_string(), s(boundaries.len() as i64));
    if let Some(first) = boundaries.first() {
        video_object.insert("safeBoundaryFirst".to_string(), s(*first));
    }
    if let Some(last) = boundaries.last() {
        video_object.insert("safeBoundaryLast".to_string(), s(*last));
    }

    let audio: Vec<Value> = index
        .audio_tracks()
        .map(|track| {
            let mut object = Map::new();
            object.insert(
                "streamIndex".to_string(),
                Value::from(track.descriptor().index),
            );
            object.insert(
                "timeBase".to_string(),
                Value::from(format_time_base(track.time_base())),
            );
            object.insert("packetCount".to_string(), s(track.count() as i64));
            object.insert("totalBytes".to_string(), s(track.total_bytes()));
            object.insert("firstPts".to_string(), s(track.start_pts()));
            object.insert("lastEndPts".to_string(), s(track.end_pts()));
            Value::Object(object)
        })
        .collect();

    let mut object = Map::new();
    object.insert("command".to_string(), Value::from("index"));
    object.insert("path".to_string(), Value::from(source_path.clone()));
    object.insert("sha256".to_string(), Value::from(sha256));
    object.insert(
        "movieTimeBase".to_string(),
        Value::from(format_time_base(index.movie_time_base())),
    );
    object.insert(
        "elapsedMs".to_string(),
        s(result.elapsed.as_millis() as i64),
    );
    object.insert("packetsRead".to_string(), s(i64::from(result.packets_read)));
    object.insert("payloadBytes".to_string(), s(result.packet_payload_bytes));
    object.insert("video".to_string(), Value::Object(video_object));
    object.insert("audio".to_string(), Value::Array(audio));
    object.insert(
        "eligibility".to_string(),
        eligibility_json(&result.eligibility()),
    );
    object.insert(
        "diagnostics".to_string(),
        Value::Array(
            result
                .diagnostics
                .iter()
                .map(|d| Value::from(d.clone()))
                .collect(),
        ),
    );

    write_json(object);
    eprintln!(
        "索引: {} パケット、{:.2}秒",
        result.packets_read,
        result.elapsed.as_secs_f64()
    );
    Ok(EXIT_SUCCESS)
}

// ============================== help ==============================

fn print_help() {
    eprintln!("ClipTrim CLI — OBS 録画 MP4 から必要な区間だけを無劣化で保存します。");
    eprintln!();
    eprintln!("使い方:");
    eprintln!("  cliptrim probe <元動画> [--no-sha256]");
    eprintln!("      入力の形式・ストリーム・同一性を JSON で表示します。");
    eprintln!("  cliptrim index <元動画> [--sha256]");
    eprintln!("      パケット索引（安全境界・フレーム数・容量）の概要を JSON で表示します。");
    eprintln!(
        "  cliptrim export --source <元動画> --out <保存先> --range <開始秒>-<終了秒> [--range ...]"
    );
    eprintln!(
        "                   [--name <名前> ...] [--verify strong] [--plan-out <plan.json>] [--data-dir <dir>]"
    );
    eprintln!("      区間を1本ずつ無劣化保存し、全パケット照合・時刻・境界復号を検証します。");
    eprintln!(
        "  cliptrim verify <plan.json|出力フォルダー> [--verify strong] [--out <出力フォルダー>]"
    );
    eprintln!(
        "      保存済み出力を再検証します。plan が無いフォルダーは構造検証のみ（合格にしません）。"
    );
    eprintln!("  cliptrim learn status [--data-dir <dir>]");
    eprintln!("      学習例・特徴量・使用量を表示します（人間向けの要約は stderr）。");
    eprintln!("  cliptrim learn import [--data-dir <dir>]");
    eprintln!(
        "      既存のセッションと検証済み receipt から学習例を取り込みます（元動画が必要）。"
    );
    eprintln!("  cliptrim learn eval [--data-dir <dir>]");
    eprintln!("      学習例で交差検証を回し、基準と候補モデルごとの指標を表示します。");
    eprintln!("  cliptrim learn train [--data-dir <dir>] [--force]");
    eprintln!("      学習を実行し、採用されたモデルを保存します（--force で採否を飛ばして保存）。");
    eprintln!("  cliptrim learn suggest <元動画> [--data-dir <dir>]");
    eprintln!(
        "      採用中のモデルで保存範囲の提案を JSON で表示します（モデルが無ければ提案しません）。"
    );
    eprintln!();
    eprintln!("終了コード: 0=成功 / 2=検証失敗 / 1=実行エラー");
}
