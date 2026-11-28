//! `MediaToolLocatorTests` の移植。

mod common;

use cliptrim_media::CancelToken;
use cliptrim_media::error::MediaError;
use cliptrim_media::tools::{self, MediaToolKind, MediaToolLocator};

#[test]
fn parse_version_先頭行からバージョンだけを取り出す() {
    let cases = [
        (
            "ffmpeg version 8.1.1-full_build-www.gyan.dev Copyright (c) 2000-2026 the FFmpeg developers",
            "8.1.1-full_build-www.gyan.dev",
        ),
        ("ffprobe version 7.0.1 Copyright (c) 2007-2023", "7.0.1"),
        (
            "mpv v0.42.0-3-g902818753 Copyright (c) 2000-2026 mpv/MPlayer/mplayer2 projects",
            "0.42.0-3-g902818753",
        ),
        ("mpv 0.38.0 Copyright", "0.38.0"),
        ("", ""),
    ];
    for (output, expected) in cases {
        assert_eq!(expected, tools::parse_version(output), "input: {output:?}");
    }
}

#[test]
fn parse_version_改行以降は見ない() {
    let output = "ffmpeg version 8.1.1 Copyright\r\nbuilt with gcc 15.2.0";
    assert_eq!("8.1.1", tools::parse_version(output));
}

#[test]
fn find_executable_この環境のffmpegとffprobeとmpvを見つける() {
    if common::skip_ci("ffmpeg/ffprobe/mpv") {
        return;
    }
    let locator = MediaToolLocator::create_default();

    let ffmpeg = locator.find_executable(MediaToolKind::Ffmpeg);
    let ffprobe = locator.find_executable(MediaToolKind::Ffprobe);
    let mpv = locator.find_executable(MediaToolKind::Mpv);

    // PATH に ffmpeg/ffprobe、Program Files に mpv がある前提の環境（本プロジェクトの実測環境）。
    let ffmpeg = ffmpeg.expect("ffmpeg が見つかりません");
    let ffprobe = ffprobe.expect("ffprobe が見つかりません");
    assert!(ffmpeg.is_file());
    assert!(ffprobe.is_file());
    if let Some(mpv) = mpv {
        assert!(mpv.is_file());
    }
}

#[test]
fn resolve_バージョン文字列まで取得する() {
    if common::skip_ci("ffmpeg/ffprobe/mpv") {
        return;
    }
    let locator = MediaToolLocator::create_default();
    let tool = locator
        .resolve(MediaToolKind::Ffprobe, CancelToken::none())
        .expect("resolve ffprobe");

    assert_eq!("ffprobe", tool.name);
    assert!(!tool.version.trim().is_empty());
    assert!(tool.version.contains("8."), "version={}", tool.version);
}

#[test]
fn resolve_存在しないツールは日本語メッセージで例外() {
    let empty = common::TempDir::new("empty-locator");
    let locator = MediaToolLocator::new(
        Some(empty.root.to_str().expect("utf8")),
        Some(empty.root.to_str().expect("utf8")),
        Some(""),
        Some(empty.root.to_str().expect("utf8")),
    );

    let error = locator
        .resolve(MediaToolKind::Ffprobe, CancelToken::none())
        .expect_err("存在しないツールは失敗する");
    let message = error.to_string();
    assert!(matches!(error, MediaError::Tool(_)), "error={error:?}");
    assert!(message.contains("ffprobe"), "message={message}");
    assert!(message.contains("見つかりません"), "message={message}");
}
