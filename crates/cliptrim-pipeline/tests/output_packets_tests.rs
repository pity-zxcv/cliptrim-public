//! 出力パケット読み取りのネイティブ経路と ffprobe 経路の差分試験（N2）。
//! ffmpeg が書いた出力・ネイティブ mux が書いた出力の両方で、
//! 物理格納（-ignore_editlist 1 相当）と提示内容が一致することを固定する。

mod common;

use std::path::Path;

use cliptrim_media::export::output_packets;
use cliptrim_media::export::packets::ExportPacket;

use common::{
    TestWorkspace, build_plan_with_options, export, journal, media_tests_enabled,
    read_ffprobe_packets_with, real_source_path, receipts,
};

/// ネイティブ経路と ffprobe 経路のパケット列を、ストリームごと・位置順で比較する。
fn assert_packets_match_ffprobe(path: &str, ignore_edit_list: bool) {
    let native = output_packets::try_read_packets(path, ignore_edit_list)
        .expect("ネイティブ経路で読めません");
    let reference = read_ffprobe_packets_with(path, ignore_edit_list);
    assert_eq!(
        reference.len(),
        native.len(),
        "パケット数が一致しません（ignore_edit_list={ignore_edit_list}）"
    );

    let mut native_sorted: Vec<&ExportPacket> = native.iter().collect();
    native_sorted.sort_by_key(|p| (p.stream_index, p.position));
    let mut reference_sorted: Vec<_> = reference.iter().collect();
    reference_sorted.sort_by_key(|p| (p.stream_index, p.position));

    for (index, (expected, actual)) in reference_sorted
        .iter()
        .zip(native_sorted.iter())
        .enumerate()
    {
        assert_eq!(
            (
                expected.stream_index,
                expected.pts,
                expected.dts,
                expected.duration,
                expected.position,
                expected.size as i32,
                expected.flags.clone(),
                expected.skip_samples,
            ),
            (
                actual.stream_index,
                actual.pts,
                actual.dts,
                actual.duration,
                actual.position,
                actual.size,
                actual.flags.clone(),
                actual.skip_samples,
            ),
            "パケット {index} が一致しません（ignore_edit_list={ignore_edit_list}）"
        );
    }
}

/// ffmpeg 経路で書いた出力をネイティブに読んでも ffprobe と一致すること。
#[test]
fn native_output_reading_matches_ffprobe_on_ffmpeg_written_file() {
    if !media_tests_enabled() {
        return;
    }
    let source = real_source_path();
    if !Path::new(&source).is_file() {
        return;
    }
    // 書き出しは ffmpeg 既定（env を立てていない限り NativeMux にはならない）。
    let workspace = TestWorkspace::new();
    let plan = build_plan_with_options(
        &source,
        &workspace.output_directory,
        &[(10.20, 20.10)],
        true,
    );
    let journal = journal(&workspace);
    let receipts = receipts(&workspace);
    let run = export(
        &plan,
        Some(&journal),
        &receipts,
        &cliptrim_media::cancel::CancelToken::new(),
    );
    assert!(run.all_succeeded(), "ffmpeg 経路の保存に失敗しました");
    let output = &run.clips[0].output_path;
    assert!(
        run.clips[0].verification.as_ref().is_some_and(|v| v.passed),
        "ffmpeg 経路の検証に失敗しました"
    );

    assert_packets_match_ffprobe(output, true);
    assert_packets_match_ffprobe(output, false);
}

/// ネイティブ mux が書いた出力をネイティブに読んでも ffprobe と一致すること。
#[test]
fn native_output_reading_matches_ffprobe_on_native_written_file() {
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

    // mux で直接書き出す。
    let ffprobe = cliptrim_media::export::ffprobe::ExportFfprobe::new(
        std::sync::Arc::new(cliptrim_media::tools::MediaToolLocator::create_default()),
        None,
    );
    let document = ffprobe
        .get_document(&source, &cliptrim_media::cancel::CancelToken::new())
        .expect("probe");
    let output = format!("{}/native-written.mp4", workspace.output_directory);
    cliptrim_media::export::native_mux::write_clip(
        &plan,
        clip,
        &document,
        &output,
        None,
        &cliptrim_media::cancel::CancelToken::new(),
    )
    .expect("ネイティブ mux の前提が実素材で合いません");

    assert_packets_match_ffprobe(&output, true);
    assert_packets_match_ffprobe(&output, false);
}
