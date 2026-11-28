//! `LongPathAndMissingInputTests` の移植。
//! MAX_PATH 超えの日本語パス（全角・空白・絵文字）と入力喪失の試験（§0s）。
//! 合成素材の一時コピーのみを使い、実素材には触れない。

mod common;

use std::path::{Path, PathBuf};

use cliptrim_media::error::MediaError;
use cliptrim_media::index::ffprobe_indexer::FfprobePacketIndexer;
use cliptrim_media::probe::ffprobe::FfprobeProbe;
use cliptrim_media::tools::MediaToolLocator;
use cliptrim_media::win32;

fn test_root() -> PathBuf {
    std::env::temp_dir()
        .join("ClipTrim.LongPathTests")
        .join(common::uuid_like())
}

/// 全角・空白・絵文字を含む 260 文字超のディレクトリを作る。
fn create_deep_directory(root: &Path) -> PathBuf {
    let directory = root.join("深いフォルダー");
    let mut builder = directory.to_string_lossy().into_owned();
    let mut segments = Vec::new();
    let mut index = 0;
    while builder.len() < 300 {
        // 🎞️ の UTF-8 末尾バイトは CP932 の先行バイト範囲に入り、コードページ読みだと
        // 直後の区切りバックスラッシュを飲み込んで JSON を壊す（§0s の不具合）。
        let segment = match index % 4 {
            0 => format!("フォルダー０１ 空白 🎬{index}"),
            1 => format!("長い名前の録画置き場{index}"),
            2 => format!("出力先 clips 🎞️{index}"),
            _ => format!("全角１２３ 半角abc{index}"),
        };
        segments.push(segment.clone());
        builder.push(std::path::MAIN_SEPARATOR);
        builder.push_str(&segment);
        index += 1;
    }

    let mut deep = directory;
    for segment in &segments {
        deep = deep.join(segment);
    }
    std::fs::create_dir_all(&deep).expect("create deep directory");
    assert!(
        deep.to_string_lossy().len() > 260,
        "深いパスが作れていない: {}",
        deep.display()
    );
    deep
}

#[test]
fn 長い日本語パスでも実体識別とprobeと索引が取れる() {
    if common::skip_ci("ffmpeg/ffprobe") {
        return;
    }
    let Some(fixture) = common::media_fixture() else {
        eprintln!("SKIP: ffmpeg / libx265 が無い環境では飛ばす");
        return;
    };

    let root = test_root();
    let deep = create_deep_directory(&root);
    let source = deep.join("録画 ２０２６年１１月 🎬.mp4");
    std::fs::copy(fixture, &source).expect("copy fixture");
    let source_text = source.to_string_lossy().into_owned();
    assert!(source_text.len() > 260);

    // 削除前の同一性確認と同じ実体識別（Win32 CreateFileW 経路）。
    let identity = win32::read(&source_text).expect("identity");
    assert!(identity.size > 0);
    assert!(!identity.file_id.is_empty());

    // probe。
    let probe = FfprobeProbe::new(Some(MediaToolLocator::create_default()));
    let outcome = probe.probe_document(&source_text).expect("probe");
    assert!(
        outcome
            .result
            .video()
            .and_then(|v| v.duration_ticks)
            .unwrap_or(0)
            > 0
    );

    // パケット索引（probe と同じ全角・空白・絵文字の長いパスをそのまま通す）。
    let indexer = FfprobePacketIndexer::create_default();
    let build = indexer.build_detailed(&source_text, None).expect("index");
    assert!(
        build.eligibility().is_supported,
        "{}",
        build
            .eligibility()
            .issues
            .iter()
            .map(|i| i.message.as_str())
            .collect::<Vec<_>>()
            .join(" / ")
    );
    assert!(build.index.video().count() > 0);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn 入力が消えたパスはprobeと索引で入力エラーになる() {
    if common::skip_ci("ffmpeg/ffprobe") {
        return;
    }
    // 切断相当: 参照先のファイルが存在しない（外付けドライブが抜けた状態と同じ入口）。
    let root = test_root();
    let missing = root
        .join("外付け")
        .join("存在しない録画.mp4")
        .to_string_lossy()
        .into_owned();

    let probe = FfprobeProbe::new(Some(MediaToolLocator::create_default()));
    let error = probe.probe_document(&missing).expect_err("missing probe");
    assert!(
        matches!(error, MediaError::Input(_)),
        "probe error={error:?}"
    );

    let indexer = FfprobePacketIndexer::create_default();
    let error = indexer
        .build_detailed(&missing, None)
        .expect_err("missing index");
    assert!(
        matches!(error, MediaError::Input(_)),
        "index error={error:?}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn 消えた入力の実体識別は例外ではなくnoneを返す() {
    let root = test_root();
    let missing = root
        .join("外付け")
        .join("存在しない録画.mp4")
        .to_string_lossy()
        .into_owned();
    assert!(win32::try_read(&missing).is_none());
}

#[test]
fn 消えた入力の実体識別は読み取り系で入力エラーになる() {
    // 削除前の同一性確認（read）は例外で呼び出し側へ返し、「同一」と誤認しない。
    let root = test_root();
    let missing = root
        .join("外付け")
        .join("存在しない録画.mp4")
        .to_string_lossy()
        .into_owned();
    let error = win32::read(&missing).expect_err("missing read");
    assert!(
        matches!(error, MediaError::Input(_)),
        "read error={error:?}"
    );
}
