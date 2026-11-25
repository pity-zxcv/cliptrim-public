//! HEVC ネイティブ復号（rust_h265）の実素材試験（N3）。

mod common;

use std::path::Path;

use cliptrim_media::cancel::CancelToken;
use cliptrim_media::export::hevc_decode;

use common::{TestWorkspace, build_plan_with_options, media_tests_enabled, real_source_path};

/// ネイティブ mux で書いた出力を全復号し、フレーム数が一致・エラー 0 であること。
#[test]
fn hevc_full_decode_matches_expected_frame_count() {
    if !media_tests_enabled() {
        return;
    }
    let source = real_source_path();
    if !Path::new(&source).is_file() {
        return;
    }
    let workspace = TestWorkspace::new();
    let plan = build_plan_with_options(
        &source,
        &workspace.output_directory,
        &[(10.20, 20.10)],
        true,
    );
    let clip = &plan.clips[0];

    let ffprobe = cliptrim_media::export::ffprobe::ExportFfprobe::new(
        std::sync::Arc::new(cliptrim_media::tools::MediaToolLocator::create_default()),
        None,
    );
    let document = ffprobe
        .get_document(&source, &CancelToken::new())
        .expect("probe");
    let output = format!("{}/decode-target.mp4", workspace.output_directory);
    cliptrim_media::export::native_mux::write_clip(
        &plan,
        clip,
        &document,
        &output,
        None,
        &CancelToken::new(),
    )
    .expect("mux");

    // 全復号: 2750 フレーム・エラー 0。
    let outcome = hevc_decode::decode_video_samples(&output, 0, usize::MAX, &CancelToken::new())
        .expect("ネイティブ復号の前提が合いません");
    eprintln!(
        "全復号: {}フレーム {}エラー {}ms",
        outcome.frames, outcome.errors, outcome.elapsed_ms
    );
    assert_eq!(
        u64::try_from(clip.video_frame_count).unwrap(),
        outcome.frames
    );
    assert_eq!(0, outcome.errors);

    // 境界復号: 先頭 1 サンプルで 1 フレーム・エラー 0。
    let boundary = hevc_decode::decode_video_samples(&output, 0, 1, &CancelToken::new())
        .expect("境界復号の前提が合いません");
    eprintln!(
        "境界復号: {}フレーム {}エラー {}ms",
        boundary.frames, boundary.errors, boundary.elapsed_ms
    );
    assert_eq!(1, boundary.frames);
    assert_eq!(0, boundary.errors);
}

/// GOP 並列の全復号が直列と同じフレーム数・エラー数を返し、速いことを確認する。
/// IDR 区切りで参照が切れることの実証 — ここがずれると検証の判定が変わる。
#[test]
fn hevc_parallel_decode_matches_serial_and_is_faster() {
    if !media_tests_enabled() {
        return;
    }
    let source = real_source_path();
    if !Path::new(&source).is_file() {
        return;
    }
    let workspace = TestWorkspace::new();
    // 長めに取って区間数を確保する（キーフレーム約1秒間隔 → 20秒で約20区間）
    let plan = build_plan_with_options(
        &source,
        &workspace.output_directory,
        &[(10.20, 30.10)],
        true,
    );
    let clip = &plan.clips[0];

    let ffprobe = cliptrim_media::export::ffprobe::ExportFfprobe::new(
        std::sync::Arc::new(cliptrim_media::tools::MediaToolLocator::create_default()),
        None,
    );
    let document = ffprobe
        .get_document(&source, &CancelToken::new())
        .expect("probe");
    let output = format!("{}/decode-parallel-target.mp4", workspace.output_directory);
    cliptrim_media::export::native_mux::write_clip(
        &plan,
        clip,
        &document,
        &output,
        None,
        &CancelToken::new(),
    )
    .expect("mux");

    let serial = hevc_decode::decode_video_samples(&output, 0, usize::MAX, &CancelToken::new())
        .expect("直列の前提が合いません");
    let parallel =
        hevc_decode::decode_video_samples_parallel(&output, 0, usize::MAX, &CancelToken::new())
            .expect("並列の前提が合いません");

    eprintln!(
        "直列: {}フレーム {}エラー {}ms / 並列: {}フレーム {}エラー {}ms（{:.1}倍速）",
        serial.frames,
        serial.errors,
        serial.elapsed_ms,
        parallel.frames,
        parallel.errors,
        parallel.elapsed_ms,
        serial.elapsed_ms as f64 / parallel.elapsed_ms.max(1) as f64
    );
    assert_eq!(serial.frames, parallel.frames, "フレーム数が直列と違う");
    assert_eq!(serial.errors, parallel.errors, "エラー数が直列と違う");
    assert_eq!(0, parallel.errors);
    assert!(
        parallel.elapsed_ms < serial.elapsed_ms,
        "並列のほうが遅い: serial={}ms parallel={}ms",
        serial.elapsed_ms,
        parallel.elapsed_ms
    );
}

/// 並列復号のワーカー配分ベンチ。`cargo test --release -- --ignored` で手動実行。
#[test]
#[ignore]
fn bench_parallel_decode_configs() {
    if !media_tests_enabled() {
        return;
    }
    let source = real_source_path();
    if !Path::new(&source).is_file() {
        return;
    }
    let workspace = TestWorkspace::new();
    let plan = build_plan_with_options(
        &source,
        &workspace.output_directory,
        &[(10.20, 30.10)],
        true,
    );
    let clip = &plan.clips[0];
    let ffprobe = cliptrim_media::export::ffprobe::ExportFfprobe::new(
        std::sync::Arc::new(cliptrim_media::tools::MediaToolLocator::create_default()),
        None,
    );
    let document = ffprobe
        .get_document(&source, &CancelToken::new())
        .expect("probe");
    let output = format!("{}/decode-bench-target.mp4", workspace.output_directory);
    cliptrim_media::export::native_mux::write_clip(
        &plan,
        clip,
        &document,
        &output,
        None,
        &CancelToken::new(),
    )
    .expect("mux");

    for (workers, inner) in [(20usize, 1usize), (12, 1), (12, 2), (8, 2), (6, 4), (24, 1)] {
        // ベンチ専用の単一スレッド利用なので安全側で囲むだけにする
        unsafe {
            std::env::set_var("CLIPTRIM_DECODE_WORKERS", workers.to_string());
            std::env::set_var("CLIPTRIM_DECODE_INNER", inner.to_string());
        }
        // 2 回測ってウォームを採用
        let mut best = i64::MAX;
        for _ in 0..2 {
            let outcome = hevc_decode::decode_video_samples_parallel(
                &output,
                0,
                usize::MAX,
                &CancelToken::new(),
            )
            .expect("bench decode");
            best = best.min(outcome.elapsed_ms);
        }
        eprintln!("workers={workers} inner={inner}: {best}ms");
    }
    unsafe {
        std::env::remove_var("CLIPTRIM_DECODE_WORKERS");
        std::env::remove_var("CLIPTRIM_DECODE_INNER");
    }
}
