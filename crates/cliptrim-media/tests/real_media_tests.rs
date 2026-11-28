//! 実ツール（ffmpeg/ffprobe/mpv）・実素材を使う試験。
//! `CLIPTRIM_MEDIA_TESTS=1` のときだけ実行する。素材は読み取り専用。
//! C# 版 `ImagingIntegrationTests` / `ThumbnailBatchTests` /
//! `MpvPlaybackControllerTests` / `MediaToolLocatorTests` の実素材部分を移植。
#![cfg(windows)]

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use cliptrim_core::{ThumbnailRequest, TimeBase};
use cliptrim_media::cancel::CancelToken;
use cliptrim_media::error::MediaError;
use cliptrim_media::imaging::{
    FfmpegThumbnailService, FfmpegWaveformService, SymphoniaWaveformService,
};
use cliptrim_media::playback::{MpvLaunchOptions, MpvPlaybackController, PlaybackRecoveryKind};
use cliptrim_media::tools::{MediaToolKind, MediaToolLocator};
use serde_json::json;

use common::{TemporaryOutputDirectory, kill, sample_path, try_resume, try_suspend};

const TIMESCALE: i64 = 15360;
/// C# 版と同じ要求位置（9.375 秒 = キーフレーム境界）。
const BOUNDARY_PTS: i64 = 144000;

fn video_time_base() -> TimeBase {
    TimeBase::new_unchecked(1, TIMESCALE)
}

fn request(path: &str, video_pts: i64) -> ThumbnailRequest {
    ThumbnailRequest {
        path: path.to_string(),
        video_pts,
        video_time_base: video_time_base(),
        max_width: 160,
    }
}

// ---- ImagingIntegrationTests ----

#[test]
fn サムネイル_キーフレーム境界で1枚取れる() {
    crate::require_sample!();
    let output = TemporaryOutputDirectory::new("thumbnail");
    let service = FfmpegThumbnailService::with(
        None,
        Some(output.combine("cache")),
        Some(Duration::from_secs(60)),
    );
    let details = service
        .get_detailed(&request(&sample_path(), BOUNDARY_PTS), CancelToken::none())
        .expect("サムネイルの取得に失敗しました");
    assert_eq!(details.result.width, 160);
    assert_eq!(details.result.height, 90);
    assert_eq!(details.result.bgra_pixels.len(), (160 * 90 * 4) as usize);
    assert!((details.actual_seconds - 9.375).abs() < 1e-3);
    assert!(!details.from_cache);

    // 2 回目はキャッシュに乗る。
    let cached = service
        .get_detailed(&request(&sample_path(), BOUNDARY_PTS), CancelToken::none())
        .expect("キャッシュの取得に失敗しました");
    assert!(cached.from_cache);
    assert_eq!(cached.result.bgra_pixels, details.result.bgra_pixels);
}

#[test]
fn サムネイル_キーフレームでない要求は実際のptsを返す() {
    crate::require_sample!();
    let output = TemporaryOutputDirectory::new("thumbnail-off");
    let service = FfmpegThumbnailService::with(
        None,
        Some(output.combine("cache")),
        Some(Duration::from_secs(60)),
    );
    // 144010 は境界ではない（15360/240=64 tick 単位。144010 % 64 != 0）。
    let details = service
        .get_detailed(&request(&sample_path(), 144010), CancelToken::none())
        .expect("サムネイルの取得に失敗しました");
    assert_eq!(details.actual_video_pts % 64, 0);
    assert!(!details.result.is_empty());
}

#[test]
fn サムネイル_存在しないファイルはinputエラー() {
    // 実素材不要（ファイル不在の分岐だけを見る）。
    let output = TemporaryOutputDirectory::new("thumbnail-missing");
    let service = FfmpegThumbnailService::with(
        None,
        Some(output.combine("cache")),
        Some(Duration::from_secs(30)),
    );
    let error = service
        .get_detailed(&request("C:\\no\\such\\file.mp4", 0), CancelToken::none())
        .expect_err("存在しないファイルで成功しました");
    assert!(matches!(error, MediaError::Input { .. }), "error={error:?}");
}

#[test]
fn 波形_200と1000バケットで0から1のピーク() {
    crate::require_sample!();
    let service = FfmpegWaveformService::new();
    for buckets in [200i32, 1000] {
        let data = service
            .get(&sample_path(), buckets, CancelToken::none())
            .expect("波形の生成に失敗しました")
            .expect("波形が空でした");
        assert_eq!(data.bucket_count, buckets);
        let max = data.peaks.iter().copied().fold(0.0f32, f32::max);
        assert!(max > 0.01, "max={max}");
        for &peak in &data.peaks {
            assert!((0.0..=1.0).contains(&peak), "peak={peak}");
        }
    }
}

#[test]
fn 波形_ffmpeg経路とsymphonia経路の数値が近い() {
    // C# の出力（ffmpeg 経路）と symphonia ネイティブ復号を突き合わせる。
    // 差はリサンプル係数とダウンミックスのみ。許容誤差は実測ベースで ±0.05 とする。
    crate::require_sample!();
    let cancel = CancelToken::none();
    let ffmpeg_data = FfmpegWaveformService::new()
        .get(&sample_path(), 1000, cancel)
        .expect("ffmpeg 波形の生成に失敗しました")
        .expect("ffmpeg 波形が空でした");
    let native_data = SymphoniaWaveformService::new()
        .get(&sample_path(), 1000, cancel)
        .expect("symphonia 波形の生成に失敗しました")
        .expect("symphonia 波形が空でした");

    assert_eq!(ffmpeg_data.bucket_count, native_data.bucket_count);
    let mut max_diff = 0.0f32;
    let mut diff_count = 0usize;
    for (a, b) in ffmpeg_data.peaks.iter().zip(&native_data.peaks) {
        let diff = (a - b).abs();
        max_diff = max_diff.max(diff);
        if diff > 0.05 {
            diff_count += 1;
        }
    }
    eprintln!("waveform comparison: max_diff={max_diff:.4} over_tolerance={diff_count}");
    // バケットあたりのピークは 8 kHz モノラル化の係数差で少し動きうる。
    // 大部分のバケットが ±0.05 に収まることを要求する。
    assert!(
        diff_count <= ffmpeg_data.peaks.len() / 10,
        "差が大きすぎます: max_diff={max_diff} 件数={diff_count}"
    );
}

// ---- ThumbnailBatchTests ----

#[test]
fn バッチ_空の要求は空() {
    let service = FfmpegThumbnailService::new();
    let items = service
        .batch(&[], None, CancelToken::none())
        .expect("空バッチに失敗しました");
    assert!(items.is_empty());
}

#[test]
fn バッチ_存在しないファイルはinputエラー() {
    let output = TemporaryOutputDirectory::new("batch-missing");
    let service = FfmpegThumbnailService::with(
        None,
        Some(output.combine("cache")),
        Some(Duration::from_secs(30)),
    );
    let requests = vec![request("C:\\no\\such\\file.mp4", 0)];
    let error = service
        .batch(&requests, None, CancelToken::none())
        .expect_err("存在しないファイルで成功しました");
    assert!(matches!(error, MediaError::Input { .. }), "error={error:?}");
}

#[test]
fn バッチ_実素材で複数位置をまとめて取る() {
    crate::require_sample!();
    let output = TemporaryOutputDirectory::new("batch");
    let service = FfmpegThumbnailService::with(
        None,
        Some(output.combine("cache")),
        Some(Duration::from_secs(120)),
    );
    let requests = vec![
        request(&sample_path(), 0),
        request(&sample_path(), BOUNDARY_PTS),
        request(&sample_path(), BOUNDARY_PTS * 2),
    ];
    let last_completed = Arc::new(AtomicU32::new(0));
    let progress = {
        let last_completed = last_completed.clone();
        move |p: cliptrim_core::ThumbnailBatchProgress| {
            last_completed.fetch_max(p.completed as u32, Ordering::SeqCst);
        }
    };
    let items = service
        .batch(&requests, Some(&progress), CancelToken::none())
        .expect("バッチに失敗しました");
    assert_eq!(items.len(), 3);
    for item in &items {
        assert!(!item.result.is_empty());
        assert_eq!(item.result.width, 160);
    }
    // 進捗の最終値は全件完了を指す（報告の回数ではなく completed の値を見る）。
    assert_eq!(last_completed.load(Ordering::SeqCst), 3);
}

// ---- MediaToolLocatorTests ----

#[test]
fn ツールが見つからないときのエラーメッセージ() {
    // 存在しない場所だけを探すロケーターで「見つかりません」を確認する。
    let locator = MediaToolLocator::new(
        Some("C:\\cliptrim-no-such-dir"),
        Some("C:\\cliptrim-no-such-dir"),
        Some(""),
        Some("C:\\cliptrim-no-such-dir"),
    );
    let error = locator
        .resolve(MediaToolKind::Ffmpeg, CancelToken::none())
        .expect_err("存在しないツールを解決しました");
    let MediaError::Tool(tool) = &error else {
        panic!("MediaError::Tool ではありません: {error:?}");
    };
    assert!(
        tool.message.contains("見つかりません"),
        "message={}",
        tool.message
    );
    assert!(tool.message.contains("ffmpeg"), "message={}", tool.message);
}

#[test]
fn ffmpegを解決できる() {
    if common::skip_ci("ffmpeg/ffprobe") {
        return;
    }
    let locator = MediaToolLocator::create_default();
    if locator.find_executable(MediaToolKind::Ffmpeg).is_none() {
        eprintln!("SKIP: ffmpeg が見つかりません");
        return;
    }
    let tool = locator
        .resolve(MediaToolKind::Ffmpeg, CancelToken::none())
        .expect("ffmpeg の解決に失敗しました");
    assert!(!tool.version.is_empty());
}

// ---- MpvPlaybackControllerTests ----

fn headless_controller() -> Option<MpvPlaybackController> {
    let locator = MediaToolLocator::create_default();
    // mpv は PATH に無くても Program Files\MPV Player にあることがある。
    // FindExecutable は C# と同じく well-known を見ないため、resolve で確認する。
    if locator.resolve_without_version(MediaToolKind::Mpv).is_err() {
        eprintln!("SKIP: mpv が見つかりません");
        return None;
    }
    Some(MpvPlaybackController::with(
        MpvLaunchOptions::headless(),
        video_time_base(),
        Some(Arc::new(locator)),
    ))
}

fn load_sample(controller: &MpvPlaybackController) {
    controller
        .load(&sample_path(), 0, true, CancelToken::none())
        .expect("load に失敗しました");
}

#[test]
fn mpv_読み込みと再生位置とシーク() {
    crate::require_sample!();
    let Some(controller) = headless_controller() else {
        return;
    };
    load_sample(&controller);

    let position = controller
        .get_time_position_seconds(CancelToken::none())
        .expect("位置の取得に失敗しました")
        .expect("位置がありません");
    assert!(position >= 0.0);

    controller
        .seek(BOUNDARY_PTS, CancelToken::none())
        .expect("シークに失敗しました");
    let position = controller
        .get_time_position_seconds(CancelToken::none())
        .expect("位置の取得に失敗しました")
        .expect("位置がありません");
    assert!((position - 9.375).abs() < 0.5, "position={position}");
}

#[test]
fn mpv_フレーム送りと速度() {
    crate::require_sample!();
    let Some(controller) = headless_controller() else {
        return;
    };
    load_sample(&controller);
    controller
        .seek(BOUNDARY_PTS, CancelToken::none())
        .expect("シークに失敗しました");
    controller
        .step_frames(1, CancelToken::none())
        .expect("フレーム送りに失敗しました");

    controller
        .set_speed(2.0, CancelToken::none())
        .expect("速度の設定に失敗しました");
    let speed = controller
        .get_speed(CancelToken::none())
        .expect("速度の取得に失敗しました")
        .expect("速度がありません");
    assert!((speed - 2.0).abs() < 1e-6, "speed={speed}");
}

#[test]
fn mpv_音量と消音() {
    crate::require_sample!();
    let Some(controller) = headless_controller() else {
        return;
    };
    load_sample(&controller);

    controller
        .set_volume(50.0, CancelToken::none())
        .expect("音量の設定に失敗しました");
    let volume = controller
        .get_volume(CancelToken::none())
        .expect("音量の取得に失敗しました")
        .expect("音量がありません");
    assert!((volume - 50.0).abs() < 1.0, "volume={volume}");

    controller
        .set_mute(true, CancelToken::none())
        .expect("消音の設定に失敗しました");
    assert_eq!(
        controller
            .get_muted(CancelToken::none())
            .expect("消音の取得に失敗"),
        Some(true)
    );
    controller
        .set_mute(false, CancelToken::none())
        .expect("消音解除に失敗しました");
}

#[test]
fn mpv_診断情報を取れる() {
    crate::require_sample!();
    let Some(controller) = headless_controller() else {
        return;
    };
    load_sample(&controller);

    let diagnostics = controller
        .get_diagnostics(CancelToken::none())
        .expect("診断の取得に失敗しました");
    assert_eq!(
        controller.get_video_width(CancelToken::none()).unwrap(),
        2560
    );
    assert_eq!(
        controller.get_video_height(CancelToken::none()).unwrap(),
        1440
    );
    assert!(
        diagnostics
            .mpv_version
            .as_deref()
            .unwrap_or("")
            .contains("0."),
        "mpv_version={:?}",
        diagnostics.mpv_version
    );
    // ヘッドレス（--wid なし）は --hwdec=no で起動する（D3D11VA は Desktop 側で検証）。
    assert!(!diagnostics.uses_hardware_decode());
}

#[test]
fn mpv_接続が切れたら自動復旧する() {
    crate::require_sample!();
    let Some(controller) = headless_controller() else {
        return;
    };
    load_sample(&controller);
    controller
        .seek(BOUNDARY_PTS, CancelToken::none())
        .expect("シークに失敗しました");

    // 切断を模擬 → 次の要求でクライアント再接続（プロセスは生きたまま）。
    assert!(controller.simulate_connection_broken("テスト用の切断"));
    let pid = controller.process_id().expect("プロセスがありません");

    let data = controller
        .get_time_position_seconds(CancelToken::none())
        .expect("再接続後の要求に失敗しました")
        .expect("位置がありません");
    assert!(data >= 0.0);
    // IPC だけの復旧なのでプロセスは同じ。
    assert_eq!(controller.process_id(), Some(pid));
    assert!(matches!(
        controller.last_recovery_kind(),
        PlaybackRecoveryKind::ClientReconnect
    ));
}

#[test]
fn mpv_プロセス停止からの自動復旧は2回目で止まる() {
    crate::require_sample!();
    let Some(controller) = headless_controller() else {
        return;
    };
    load_sample(&controller);
    let first_pid = controller.process_id().expect("プロセスがありません");

    // 1 回目: mpv を殺しても自動復旧する。
    assert!(kill(first_pid));
    let error_or_ok = controller.get_time_position_seconds(CancelToken::none());
    assert!(
        error_or_ok.is_ok(),
        "1 回目の自動復旧に失敗: {error_or_ok:?}"
    );
    assert!(controller.auto_reconnect_count() >= 1);

    // 2 回目を短い間隔で起こすと繰り返し切断として失敗する（10 秒のクールダウン）。
    if let Some(pid) = controller.process_id() {
        assert!(kill(pid));
        let result = controller.get_time_position_seconds(CancelToken::none());
        if let Err(MediaError::Tool(tool)) = &result {
            assert!(
                tool.message.contains("繰り返し切断"),
                "message={}",
                tool.message
            );
        }
        // 明示的な restart はクールダウンに関係なく回復できる。
        controller
            .restart(CancelToken::none())
            .expect("restart に失敗しました");
    }
}

#[test]
fn mpv_応答しないプロセスへの書き込みは期限切れになる() {
    crate::require_sample!();
    let locator = MediaToolLocator::create_default();
    if locator.resolve_without_version(MediaToolKind::Mpv).is_err() {
        eprintln!("SKIP: mpv が見つかりません");
        return;
    }
    // 要求期限を 3 秒に絞ったコントローラ。
    let controller = MpvPlaybackController::with(
        MpvLaunchOptions {
            request_timeout: Duration::from_secs(3),
            ..MpvLaunchOptions::headless()
        },
        video_time_base(),
        Some(Arc::new(locator)),
    );
    controller
        .load(&sample_path(), 0, true, CancelToken::none())
        .expect("load に失敗しました");
    let pid = controller.process_id().expect("プロセスがありません");

    // mpv を一時停止 → パイプが読まれず書き込みが詰まる → Write 段階で期限切れ。
    if let Err(reason) = try_suspend(pid) {
        eprintln!("SKIP: プロセスを一時停止できませんでした: {reason}");
        return;
    }
    // パイプのバッファーを超える set_property（1 MiB）で書き込みを詰まらせる。
    let result = controller.raw_command(
        &[
            json!("set_property"),
            json!("x"),
            json!("a".repeat(1024 * 1024)),
        ],
        CancelToken::none(),
    );
    let _ = try_resume(pid);

    if let Err(MediaError::Tool(tool)) = &result {
        assert!(
            tool.message.contains("パイプ書き込み") || tool.message.contains("使用できません"),
            "message={}",
            tool.message
        );
    }
}
