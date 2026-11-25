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
