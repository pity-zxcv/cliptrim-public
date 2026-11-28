//! 共通の試験用部品（C# `tests/ClipTrim.IntegrationTests` の `TestWorkspace` /
//! `Fixtures` / `PlanHelper` / 合成計画・receipt・結果の組み立て）。
//!
//! 素材は合成の一時コピーだけを使う。実素材（D:\obs）は読み取り専用。
#![allow(dead_code)]

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use uuid::Uuid;

use cliptrim_core::export_plan::{
    ExportClip, ExportPlan, ExportPlanBuilder, ExportPlanOptions, VideoSelection,
};
use cliptrim_core::progress::{ExportClipResult, ExportRunResult, StrongVerificationState};
use cliptrim_core::verification::{VerificationCheck, VerificationCheckCode, VerificationReport};
use cliptrim_core::{
    ClipNaming, ClipSet, CutPlanner, CutRange, SourceIdentity, TimeBase, Timestamp,
    VerificationLevel,
};
use cliptrim_media::cancel::CancelToken;
use cliptrim_media::export::exporter::FfmpegExportService;
use cliptrim_media::export::strong_verification::StrongVerificationService;
use cliptrim_media::export::verifier::OutputVerifier;
use cliptrim_media::index::ffprobe_indexer::FfprobePacketIndexer;
use cliptrim_media::probe::ffprobe::FfprobeProbe;
use cliptrim_media::probe::fingerprint;
use cliptrim_media::tools::{MediaToolKind, MediaToolLocator};
use cliptrim_media::win32;
use cliptrim_pipeline::{ReceiptSinkAdapter, TransactionFactoryAdapter};
use cliptrim_storage::domain;
use cliptrim_storage::dotnet_time::DateTimeOffset;
use cliptrim_storage::journal::ExportJournal;
use cliptrim_storage::paths::ClipTrimPaths;
use cliptrim_storage::receipts::OutputReceiptStore;
use cliptrim_storage::transaction::ExportTransactionFactory as StorageTransactionFactory;

/// メディア環境（ffmpeg・実素材）を使う試験のスイッチ（C# `ExportContractTests.Enabled`）。
pub fn media_tests_enabled() -> bool {
    let enabled = std::env::var("CLIPTRIM_MEDIA_TESTS").ok().as_deref() == Some("1");
    if ci_mode() {
        eprintln!("SKIP: CLIPTRIM_CI=1 では ffmpeg/ffprobe または実素材を使う試験を実行しません");
        return false;
    }
    enabled
}

pub fn ci_mode() -> bool {
    std::env::var("CLIPTRIM_CI").ok().as_deref() == Some("1")
}

/// CI では実行しない試験の前置。true を返したら早期 return する。
pub fn skip_ci(reason: &str) -> bool {
    if ci_mode() {
        eprintln!("SKIP: CLIPTRIM_CI=1 では{reason}を使う試験を実行しません");
        return true;
    }
    false
}

/// 実素材のパス（C# `RealSourcePath`）。CLIPTRIM_REAL_SOURCE で差し替えられる。
pub fn real_source_path() -> String {
    std::env::var("CLIPTRIM_REAL_SOURCE")
        .ok()
        .filter(|p| !p.trim().is_empty())
        .unwrap_or_else(|| r"D:\obs\Replay 2026-11-07 15-13-25.mp4".to_string())
}

/// 試験用の一時領域（C# `TestWorkspace`）。Drop で出力を削除する。
pub struct TestWorkspace {
    pub root: PathBuf,
    pub paths: ClipTrimPaths,
    pub output_directory: String,
}

impl TestWorkspace {
    pub fn new() -> Self {
        let root = std::env::temp_dir().join(format!("cliptrim-it-{}", Uuid::new_v4().simple()));
        std::fs::create_dir_all(&root).expect("試験用ディレクトリを作れません");
        let paths = ClipTrimPaths::from_root(root.join("appdata"));
        paths.ensure_directories().expect("保存領域を作れません");
        Self {
            root,
            paths,
            output_directory: String::new(),
        }
        .with_output()
    }

    fn with_output(mut self) -> Self {
        self.output_directory = self.root.join("out").to_string_lossy().into_owned();
        self
    }
}

impl Drop for TestWorkspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// 合成素材の種類（C# `FixtureKind`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixtureKind {
    WithAudio,
    NoAudio,
}

static FIXTURE_WITH_AUDIO: OnceLock<Result<String, String>> = OnceLock::new();
static FIXTURE_NO_AUDIO: OnceLock<Result<String, String>> = OnceLock::new();

/// 試験用の短い HEVC/AAC 素材。1 プロセスで 1 回だけ生成する（C# `Fixtures`）。
pub fn fixture(kind: FixtureKind) -> String {
    let cell = match kind {
        FixtureKind::WithAudio => &FIXTURE_WITH_AUDIO,
        FixtureKind::NoAudio => &FIXTURE_NO_AUDIO,
    };
    cell.get_or_init(|| create_fixture(kind))
        .clone()
        .expect("fixture を生成できません")
}

fn create_fixture(kind: FixtureKind) -> Result<String, String> {
    let directory = std::env::temp_dir().join(format!("cliptrim-fixtures-{}", std::process::id()));
    std::fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
    let name = match kind {
        FixtureKind::WithAudio => "fixture_audio.mp4",
        FixtureKind::NoAudio => "fixture_noaudio.mp4",
    };
    let path = directory.join(name);
    if path.is_file()
        && std::fs::metadata(&path)
            .map(|m| m.len() > 0)
            .unwrap_or(false)
    {
        return Ok(path.to_string_lossy().into_owned());
    }

    let locator = MediaToolLocator::create_default();
    let ffmpeg = locator
        .resolve(MediaToolKind::Ffmpeg, &CancelToken::new())
        .map_err(|e| e.to_string())?;
    let mut arguments: Vec<String> = vec![
        "-hide_banner",
        "-v",
        "error",
        "-y",
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=320x240:rate=240:duration=6",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    if kind == FixtureKind::WithAudio {
        arguments.extend(
            [
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=6",
            ]
            .into_iter()
            .map(String::from),
        );
    }
    arguments.extend(
        [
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
        ]
        .into_iter()
        .map(String::from),
    );
    if kind == FixtureKind::WithAudio {
        arguments.extend(
            ["-c:a", "aac", "-b:a", "128k", "-ac", "2", "-shortest"]
                .into_iter()
                .map(String::from),
        );
    }
    arguments.push(path.to_string_lossy().into_owned());

    let output = Command::new(&ffmpeg.executable_path)
        .args(&arguments)
        .output()
        .map_err(|e| format!("fixture 生成の ffmpeg を起動できません: {e}"))?;
    if !output.status.success() || !path.is_file() {
        return Err(format!(
            "fixture を生成できません: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(path.to_string_lossy().into_owned())
}

/// 保存計画の組み立て（CLI と同じ経路を試験から使う。C# `PlanHelper.BuildAsync`）。
/// 既定は先行パケットを保持しない（`include_audio_priming: false`）。
pub fn build_plan(source_path: &str, output_directory: &str, ranges: &[(f64, f64)]) -> ExportPlan {
    build_plan_with_options(source_path, output_directory, ranges, false)
}

/// `include_audio_priming` を指定する版。
pub fn build_plan_with_options(
    source_path: &str,
    output_directory: &str,
    ranges: &[(f64, f64)],
    include_audio_priming: bool,
) -> ExportPlan {
    let probe = FfprobeProbe::new(Some(MediaToolLocator::create_default()));
    let indexer = FfprobePacketIndexer::new(Some(probe), None);
    let build = indexer
        .build_detailed(source_path, None)
        .expect("索引の構築に失敗しました");
    let eligibility = build.eligibility();
    assert!(
        eligibility.is_supported,
        "{}",
        eligibility
            .issues
            .iter()
            .map(|issue| issue.message.clone())
            .collect::<Vec<_>>()
            .join(" / ")
    );
    let index = build.index;
    let time_base = index.video().time_base();
    let planner = CutPlanner::new(index.clone());
    let mut clips = Vec::with_capacity(ranges.len());
    for &(start, end) in ranges {
        let requested_in = time_base.from_seconds(start);
        let requested_out = time_base.from_seconds(end);
        clips.push(CutRange::new(
            Uuid::new_v4(),
            None,
            Some(requested_in),
            Some(requested_out),
            Some(planner.snap_start_pts(requested_in)),
            Some(planner.snap_end_pts(requested_out, 0)),
            time_base,
        ));
    }

    std::fs::create_dir_all(output_directory).expect("出力先を作れません");
    let existing = ClipNaming::read_existing_names(output_directory);
    let source_file_name = Path::new(source_path)
        .file_name()
        .expect("元動画のファイル名")
        .to_string_lossy()
        .into_owned();
    ExportPlanBuilder::build(
        index,
        &ClipSet::new(clips, None, 1),
        &source_file_name,
        output_directory,
        &existing,
        None,
        Some(ExportPlanOptions {
            include_audio_priming,
        }),
    )
}

/// 計画の元動画識別を実ファイルから読んだ実体・内容指紋で上書きする
/// （C# `BuildPlanAsync` の `plan with { Source = ... }` 部分）。
pub fn with_real_source_identity(mut plan: ExportPlan) -> ExportPlan {
    let identity = win32::read(&plan.source.canonical_path).expect("元動画の実体を読めません");
    plan.source.volume_serial = identity.volume_serial;
    plan.source.file_id = identity.file_id;
    plan.source.size = identity.size;
    plan.source.sha256 = fingerprint::compute_sha256(&plan.source.canonical_path, None)
        .expect("指紋を計算できません");
    plan
}

/// 合成素材のコピーを元動画として、保存計画を作る
/// （C# `BuildPlanAsync`。(1.0, 4.0) の 1 範囲・強検証・receipt 連携のある形）。
pub fn build_plan_with_copy(workspace: &TestWorkspace) -> ExportPlan {
    let fixture = fixture(FixtureKind::WithAudio);
    let source_directory = workspace.root.join("source");
    std::fs::create_dir_all(&source_directory).expect("元動画の置き場を作れません");
    let source_path = source_directory.join("source_copy.mp4");
    std::fs::copy(&fixture, &source_path).expect("素材のコピーに失敗しました");
    let source_path = source_path.to_string_lossy().into_owned();

    let plan = build_plan(&source_path, &workspace.output_directory, &[(1.0, 4.0)]);
    with_real_source_identity(plan)
}

/// 保存トランザクション＋receipt 記録付きの保存サービスを組み立てる
/// （C# `new FfmpegExportService(locator, verifier, new ExportTransactionFactory(journal), receipts)`）。
pub fn make_exporter(
    journal: Option<&Arc<ExportJournal>>,
    receipts: &Arc<OutputReceiptStore>,
    priming_temp_directory: Option<&str>,
) -> FfmpegExportService {
    let mut service = FfmpegExportService::new(
        Arc::new(MediaToolLocator::create_default()),
        Arc::new(OutputVerifier::new(MediaToolLocator::create_default())),
        Arc::new(TransactionFactoryAdapter::new(
            StorageTransactionFactory::new(journal.cloned()),
        )),
        Some(Arc::new(ReceiptSinkAdapter::new(receipts.clone()))),
        priming_temp_directory,
    );
    service.set_write_mode(cliptrim_media::export::exporter::ExportWriteMode::from_env());
    service
}

/// 組み立てから実行まで（C# `ExportAsync`）。receipts・journal は試験側が観察できるよう
/// 呼び出し側のものを使う。
pub fn export(
    plan: &ExportPlan,
    journal: Option<&Arc<ExportJournal>>,
    receipts: &Arc<OutputReceiptStore>,
    cancel: &CancelToken,
) -> ExportRunResult {
    make_exporter(journal, receipts, None).run(plan, None, cancel)
}

/// journal・receipts を試験用の保存領域に作る。
pub fn journal(workspace: &TestWorkspace) -> Arc<ExportJournal> {
    Arc::new(ExportJournal::new(workspace.paths.clone(), None).expect("ジャーナルを開けません"))
}

pub fn receipts(workspace: &TestWorkspace) -> Arc<OutputReceiptStore> {
    Arc::new(
        OutputReceiptStore::new(workspace.paths.clone()).expect("receipt 保存領域を開けません"),
    )
}

/// 強検証を開始して終了状態を待つ（C# `RunStrongAsync`）。
/// 購読を開始より先に済ませるため完了通知を取りこぼさない。
pub fn run_strong(
    service: &Arc<StrongVerificationService>,
    run: &ExportRunResult,
    plan: &ExportPlan,
) -> StrongVerificationState {
    let (tx, rx) = std::sync::mpsc::channel();
    service.set_on_state_changed(Some(Arc::new(move |state: StrongVerificationState| {
        if !state.running {
            let _ = tx.send(state);
        }
    })));
    StrongVerificationService::start(
        service,
        run,
        plan,
        |work| {
            std::thread::spawn(work);
        },
        None,
    );
    let finished = if !service.current_state().running {
        service.current_state()
    } else {
        match rx.recv_timeout(Duration::from_secs(300)) {
            Ok(state) => state,
            // 時間切れでも最後の状態を返し、後続の assert が最終メッセージを出せるようにする。
            Err(_) => service.current_state(),
        }
    };
    service.set_on_state_changed(None);
    finished
}

/// 結果の失敗を読める形にする（C# `FailureText`）。
pub fn failure_text(run: &ExportRunResult) -> String {
    run.clips
        .iter()
        .map(|clip| {
            format!(
                "{}:{}",
                clip.error_code.as_deref().unwrap_or(""),
                clip.error_message.as_deref().unwrap_or("")
            )
        })
        .collect::<Vec<_>>()
        .join(" / ")
}

/// 1 クリップの検証チェックを取り出す（C# `Check`）。
pub fn check(clip: &ExportClipResult, code: VerificationCheckCode) -> &VerificationCheck {
    clip.verification
        .as_ref()
        .expect("検証レポートがありません")
        .checks
        .iter()
        .find(|check| check.code == code)
        .expect("対象のチェックがありません")
}

/// 検証レポートの失敗一覧を読める形にする（C# `report.Failures` の結合）。
pub fn failure_summary(report: &VerificationReport) -> String {
    report
        .failures()
        .iter()
        .map(|check| check.to_string())
        .collect::<Vec<_>>()
        .join(" / ")
}

/// ffprobe -show_packets のコンパクト形式を読む（C# `ReadFfprobePacketsAsync`）。
#[derive(Debug, Clone)]
pub struct ReferencePacket {
    pub stream_index: i32,
    pub pts: i64,
    pub dts: i64,
    pub duration: i64,
    pub position: i64,
    pub size: i64,
    pub flags: String,
    pub skip_samples: i32,
}

impl ReferencePacket {
    pub fn is_key(&self) -> bool {
        self.flags.contains('K')
    }
}

pub fn read_ffprobe_packets(path: &str) -> Vec<ReferencePacket> {
    read_ffprobe_packets_with(path, true)
}

pub fn read_ffprobe_packets_with(path: &str, ignore_edit_list: bool) -> Vec<ReferencePacket> {
    let locator = MediaToolLocator::create_default();
    let tool = locator
        .resolve(MediaToolKind::Ffprobe, &CancelToken::new())
        .expect("ffprobe を解決できません");
    let mut arguments: Vec<String> = vec![
        "-hide_banner",
        "-v",
        "error",
        "-print_format",
        "compact",
        "-show_packets",
        "-show_entries",
        "packet=stream_index,pts,dts,duration,size,pos,flags",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    if ignore_edit_list {
        arguments.push("-ignore_editlist".to_string());
        arguments.push("1".to_string());
    }
    arguments.push(path.to_string());

    let output = Command::new(&tool.executable_path)
        .args(&arguments)
        .output()
        .expect("ffprobe を起動できません");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let text = String::from_utf8_lossy(&output.stdout);
    let mut packets = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // compact 形式: packet|stream_index=0|pts=0|dts=0|duration=64|size=...|pos=...|flags=___
        let segments: Vec<&str> = trimmed.split('|').collect();
        if segments.first() != Some(&"packet") {
            continue;
        }
        let mut values = std::collections::HashMap::new();
        let mut skip_samples = 0;
        for segment in &segments[1..] {
            let Some(equals) = segment.find('=') else {
                continue;
            };
            let (key, value) = (&segment[..equals], &segment[equals + 1..]);
            if key.contains('/') {
                // side data（編集情報で非提示にするサンプル数）
                if key.ends_with(":skip_samples") {
                    skip_samples = value.parse().expect("skip_samples の読み取り");
                }
                continue;
            }
            values.insert(key.to_string(), value.to_string());
        }

        let get = |key: &str| -> &str { values.get(key).map(String::as_str).expect(key) };
        packets.push(ReferencePacket {
            stream_index: get("stream_index").parse().expect("stream_index"),
            pts: get("pts").parse().expect("pts"),
            dts: get("dts").parse().expect("dts"),
            duration: get("duration").parse().expect("duration"),
            position: get("pos").parse().expect("pos"),
            size: get("size").parse().expect("size"),
            flags: get("flags").to_string(),
            skip_samples,
        });
    }
    packets
}

/// 指定した割合の位置のバイトを反転して payload を壊す（C# `CorruptPayload`）。
pub fn corrupt_payload(path: &str, fractions: &[f64], bytes: usize) {
    use std::os::windows::fs::OpenOptionsExt;
    let mut stream = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .open(path)
        .expect("出力を開けません");
    let length = stream.metadata().expect("出力サイズ").len();
    let mut buffer = vec![0u8; bytes];
    for &fraction in fractions {
        let position = (length as f64 * fraction) as u64;
        stream.seek(SeekFrom::Start(position)).unwrap();
        let read = stream.read(&mut buffer).expect("出力を読めません");
        for byte in buffer.iter_mut().take(read) {
            *byte ^= 0xFF;
        }
        stream.seek(SeekFrom::Start(position)).unwrap();
        stream
            .write_all(&buffer[..read])
            .expect("出力を書き込めません");
    }
}

/// 全角・空白・絵文字を含む 260 文字超の深いディレクトリを作る
/// （C# `CreateDeepDirectory`）。MAX_PATH 超えでも Win32 が扱えるよう、
/// `\\?\` プレフィックス付きの絶対パスを返す。
pub fn create_deep_directory(root: &Path) -> String {
    let base = std::fs::canonicalize(root)
        .expect("試験用ルートを絶対化できません")
        .to_string_lossy()
        .into_owned();
    let mut builder = PathBuf::from(&base).join("深いフォルダー");
    let mut length = builder.to_string_lossy().chars().count();
    let mut index = 0;
    while length < 300 {
        let segment = match index % 3 {
            0 => format!("フォルダー０１ 空白 🎬{index}"),
            1 => format!("長い名前の録画置き場{index}"),
            _ => format!("全角１２３ 半角abc{index}"),
        };
        builder = builder.join(&segment);
        length = builder.to_string_lossy().chars().count();
        index += 1;
    }
    let deep = builder.to_string_lossy().into_owned();
    std::fs::create_dir_all(&deep).expect("深いパスを作れませんでした");
    assert!(deep.chars().count() > 260, "深いパスが作れていない: {deep}");
    deep
}

/// ffprobe なしで作れる計画（削除ゲートの手前までの試験用。C# `CreateSyntheticPlan`）。
/// 元動画・出力は実ファイルを作る。`output_file_name` には C# と同じく
/// 出力のフルパスを入れる（削除側は receipt の output_path を見る）。
pub fn create_synthetic_plan(workspace: &TestWorkspace, id: &str) -> ExportPlan {
    std::fs::create_dir_all(&workspace.output_directory).expect("出力先を作れません");
    let output_path = Path::new(&workspace.output_directory)
        .join(format!("{id}_clip01.mp4"))
        .to_string_lossy()
        .into_owned();
    std::fs::write(&output_path, vec![0x2u8; 32]).expect("出力のダミーを作れません");

    let source_path = workspace
        .root
        .join(format!("{id}_source.mp4"))
        .to_string_lossy()
        .into_owned();
    std::fs::write(&source_path, vec![0x1u8; 64]).expect("元動画のダミーを作れません");
    let identity = win32::read(&source_path).expect("元動画の実体を読めません");
    let sha256 = fingerprint::compute_sha256(&source_path, None).expect("指紋を計算できません");
    let source = SourceIdentity::new(
        source_path,
        identity.volume_serial,
        identity.file_id,
        identity.size,
        Timestamp::now(),
        Timestamp::now(),
        sha256,
    );
    let clip = synthetic_clip(&output_path);
    ExportPlan {
        plan_id: id.to_string(),
        source,
        index_version: 1,
        edit_revision: 1,
        movie_time_base: TimeBase::new_unchecked(1, 240),
        output_directory: workspace.output_directory.clone(),
        clips: vec![clip],
        created_at: Timestamp::now(),
    }
}

/// C# `new ExportClip(...)`（`output_file_name` にパスを入れる形）に合わせた 1 クリップ。
pub fn synthetic_clip(output_path: &str) -> ExportClip {
    ExportClip {
        range_id: Uuid::new_v4(),
        output_file_name: output_path.to_string(),
        display_name: "clip01".to_string(),
        ordinal_in_list: 1,
        video_in_pts: 0,
        video_out_pts_exclusive: 1,
        video_frame_count: 1,
        video: VideoSelection {
            stream_index: 0,
            first_ordinal: 0,
            count: 1,
            first_pts: 0,
            last_end_pts: 1,
        },
        audio: Vec::new(),
        sample_bytes: 2,
        estimated_bytes: 2,
    }
}

/// 保存結果の組み立て（C# `Result(plan)`）。全クリップ成功・Strong 合格済みの形。
pub fn result(plan: &ExportPlan) -> ExportRunResult {
    ExportRunResult {
        plan_id: plan.plan_id.clone(),
        clips: plan
            .clips
            .iter()
            .map(|clip| ExportClipResult {
                range_id: clip.range_id,
                output_path: clip.output_file_name.clone(),
                succeeded: true,
                size: 2,
                verification: Some(VerificationReport {
                    completed_at: Timestamp::now(),
                    level: VerificationLevel::Strong,
                    passed: true,
                    checks: Vec::new(),
                    tool_name: "test".to_string(),
                    tool_version: "1".to_string(),
                }),
                error_code: None,
                error_message: None,
                audio_priming_mode: None,
                effective_clip: None,
            })
            .collect(),
        cancelled: false,
        completed_at: Timestamp::now(),
    }
}

/// 実体を読まずに組み立てる receipt（C# `DummyReceipt`）。
/// 件数・強検証レベルだけを見る段階の試験で使う。
pub fn dummy_receipt(
    plan: &ExportPlan,
    clip: &ExportClip,
    level: domain::VerificationLevel,
    verified: bool,
) -> domain::OutputReceipt {
    domain::OutputReceipt {
        range_id: clip.range_id,
        output_path: clip.output_file_name.clone(),
        volume_serial: "volume".to_string(),
        file_id: "output".to_string(),
        sha256: "b".repeat(64),
        size: 2,
        plan_id: plan.plan_id.clone(),
        edit_revision: plan.edit_revision,
        committed_at: DateTimeOffset::utc_now(),
        verified_level: level,
        verified,
        source_sha256: plan.source.sha256.clone(),
    }
}

/// 実体と内容指紋が現在の出力と一致する Strong receipt（C# `StrongReceipt`）。
pub fn strong_receipt(plan: &ExportPlan, clip: &ExportClip) -> domain::OutputReceipt {
    let identity = cliptrim_storage::win32::read_file_identity(Path::new(&clip.output_file_name))
        .expect("出力の実体を読めません");
    domain::OutputReceipt {
        range_id: clip.range_id,
        output_path: clip.output_file_name.clone(),
        volume_serial: identity.volume_serial,
        file_id: identity.file_id,
        sha256: fingerprint::compute_sha256(&clip.output_file_name, None)
            .expect("出力の指紋を計算できません"),
        size: identity.size,
        plan_id: plan.plan_id.clone(),
        edit_revision: plan.edit_revision,
        committed_at: DateTimeOffset::utc_now(),
        verified_level: domain::VerificationLevel::Strong,
        verified: true,
        source_sha256: plan.source.sha256.clone(),
    }
}

/// 試験で共通する `Timestamp` → `DateTimeOffset` の変換（receipt 組み立て用）。
pub fn utc_now() -> DateTimeOffset {
    DateTimeOffset::utc_now()
}

/// 元動画の削除を呼ぶ（C# `RemoveSourceWithRetryAsync`）。
/// "in-use" / "output-in-use" だけを決め打ちでやり直す。他の失敗はその場で返す。
pub fn remove_source_with_retry(
    removal: &cliptrim_storage::removal::SourceRemovalService,
    plan: &domain::ExportPlan,
    run: &domain::ExportRunResult,
    receipts: &[domain::OutputReceipt],
) -> cliptrim_core::SourceRemovalResult {
    let deadline = Instant::now();
    loop {
        let result = removal.remove_source(plan, run, receipts);
        let transient = matches!(
            result.error_code.as_deref(),
            Some("in-use") | Some("output-in-use")
        );
        if result.removed || !transient || deadline.elapsed() > Duration::from_secs(30) {
            return result;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// 共用の `MediaToolLocator`（`Arc` で受け取る API 用）。呼び出しごとに既定構成。
pub fn locator() -> Arc<MediaToolLocator> {
    Arc::new(MediaToolLocator::create_default())
}

/// 状態通知のリスナー。
pub type StateListener = Arc<dyn Fn(StrongVerificationState) + Send + Sync>;

/// ミューテックス付きの観察リスト（状態通知の記録用）。
pub fn observed() -> (Arc<Mutex<Vec<StrongVerificationState>>>, StateListener) {
    let list = Arc::new(Mutex::new(Vec::new()));
    let writer = list.clone();
    (
        list,
        Arc::new(move |state: StrongVerificationState| {
            writer.lock().unwrap().push(state);
        }),
    )
}
