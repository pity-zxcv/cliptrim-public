//! `RecordingFolderServiceTests` の移植。

mod common;

use cliptrim_media::library::RecordingFolderService;

#[test]
fn list_対応拡張子だけを更新日時順に返し自分自身を含める() {
    let directory = common::TempDir::new("recording-folder");
    let first = directory.combine("a.mp4");
    let second = directory.combine("b.MOV");
    let ignored = directory.combine("note.txt");

    std::fs::write(&first, [0u8; 16]).expect("write a");
    std::fs::write(&second, [0u8; 32]).expect("write b");
    std::fs::write(&ignored, "x").expect("write note");
    // 2026-11-07T06:00:00Z / 07:00:00Z / 08:00:00Z（.NET ticks）
    common::set_last_write_utc_ticks(&first, 638_981_112_000_000_000);
    common::set_last_write_utc_ticks(&second, 638_981_148_000_000_000);
    common::set_last_write_utc_ticks(&ignored, 638_981_184_000_000_000);

    let service = RecordingFolderService::default();
    let items = service.list(first.to_str().expect("utf8")).expect("list");

    assert_eq!(2, items.len());
    assert_eq!("a.mp4", items[0].file_name);
    assert_eq!("b.MOV", items[1].file_name);
    assert_eq!(16, items[0].size);
    assert_eq!(32, items[1].size);
}

#[test]
fn list_直前まで書いていたファイルは録画中と判定する() {
    let directory = common::TempDir::new("recording-folder-writing");
    let path = directory.combine("recording.mp4");
    std::fs::write(&path, [0u8; 8]).expect("write");

    let service = RecordingFolderService::default();
    let items = service.list(path.to_str().expect("utf8")).expect("list");

    assert_eq!(1, items.len());
    assert!(items[0].is_writing);
}

#[test]
fn list_十分に古いファイルは書き込み中ではない() {
    let directory = common::TempDir::new("recording-folder-old");
    let path = directory.combine("old.mp4");
    std::fs::write(&path, [0u8; 8]).expect("write");
    let ten_minutes_ago = cliptrim_core::Timestamp::now().utc_ticks() - 10 * 60 * 10_000_000;
    common::set_last_write_utc_ticks(&path, ten_minutes_ago);

    let service = RecordingFolderService::default();
    let items = service.list(path.to_str().expect("utf8")).expect("list");

    assert_eq!(1, items.len());
    assert!(!items[0].is_writing);
}

#[test]
fn list_フォルダーが無ければ空() {
    let service = RecordingFolderService::default();
    let missing = std::env::temp_dir()
        .join(format!("cliptrim-no-such-{}", common::uuid_like()))
        .join("x.mp4");
    let items = service.list(missing.to_str().expect("utf8")).expect("list");
    assert!(items.is_empty());
}
