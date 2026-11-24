//! C# `ClipNamingTests` の移植。ui-spec §6 の保存名規則
//! （元_名前.mp4、禁止文字、予約名、長さ、衝突時の連番）。

use cliptrim_core::{ClipNaming, MAX_CLIP_NAME_LENGTH, MAX_FILE_NAME_LENGTH};

#[test]
fn 名前なしは元の名前にclip_nnを付ける() {
    assert_eq!(
        "Replay 2026-11-07 15-13-25_clip01.mp4",
        ClipNaming::build_file_name("Replay 2026-11-07 15-13-25.mp4", 1, None)
    );
    assert_eq!(
        "Replay 2026-11-07 15-13-25_clip02.mp4",
        ClipNaming::build_file_name("Replay 2026-11-07 15-13-25.mp4", 2, None)
    );
    assert_eq!(
        "a_clip100.mp4",
        ClipNaming::build_file_name("a.mp4", 100, None)
    );
}

#[test]
fn 名前付きは元の名前に名前を付ける() {
    assert_eq!(
        "rec_シーンA.mp4",
        ClipNaming::build_file_name("rec.mp4", 3, Some("シーンA"))
    );
}

#[test]
fn 拡張子が無くても動く() {
    assert_eq!(
        "rec_clip01.mp4",
        ClipNaming::build_file_name("rec", 1, None)
    );
}

#[test]
fn 名前が禁止文字だけならclip_nnへ落とす() {
    assert_eq!(
        "rec_clip01.mp4",
        ClipNaming::build_file_name("rec.mp4", 1, Some("..."))
    );
}

#[test]
fn 禁止文字はアンダースコアに置き換える() {
    for (input, expected) in [
        ("a/b", "a_b"),
        ("a:b", "a_b"),
        ("a?b", "a_b"),
        ("a*b", "a_b"),
        ("a<b>c", "a_b_c"),
        ("a|b", "a_b"),
        ("a\"b", "a_b"),
        ("a\\b", "a_b"),
    ] {
        assert_eq!(
            expected,
            ClipNaming::sanitize_clip_name(input),
            "input={input}"
        );
    }
}

#[test]
fn 制御文字と末尾のドット空白を落とす() {
    assert_eq!("a_b", ClipNaming::sanitize_clip_name("a\u{0001}b"));
    assert_eq!("x", ClipNaming::sanitize_clip_name("  x.  "));
    assert_eq!("x", ClipNaming::sanitize_clip_name("x..."));
    assert_eq!("", ClipNaming::sanitize_clip_name("   "));
    assert_eq!("", ClipNaming::sanitize_clip_name(".."));
}

#[test]
fn 予約名は先頭にアンダースコアを付ける() {
    assert_eq!("_CON", ClipNaming::sanitize_clip_name("CON"));
    assert_eq!("_con", ClipNaming::sanitize_clip_name("con"));
    assert_eq!("_COM1", ClipNaming::sanitize_clip_name("COM1"));
}

#[test]
fn 長すぎる名前は切り詰める() {
    let sanitized = ClipNaming::sanitize_clip_name(&"あ".repeat(200));
    assert_eq!(MAX_CLIP_NAME_LENGTH, sanitized.encode_utf16().count());
}

#[test]
fn ファイル名の長さ上限を超える場合は元の名前側を切り詰める() {
    let name = ClipNaming::build_file_name(&format!("{}.mp4", "a".repeat(250)), 1, None);

    assert_eq!(MAX_FILE_NAME_LENGTH, name.encode_utf16().count());
    assert!(name.ends_with("_clip01.mp4"), "name={name}");
}

#[test]
fn 妥当な名前を受け入れる() {
    assert!(ClipNaming::is_valid_clip_name("シーン A").is_ok());
    assert!(ClipNaming::is_valid_clip_name("abc_123").is_ok());
}

#[test]
fn 使えない名前を理由付きで拒否する() {
    for name in [
        "", "   ", "a/b", "a:b", "a\\b", "a|b", "a?b", "a*b", "a<b", "a>b", "abc.", "abc ", "CON",
        "con", "COM1", "LPT9", "CON.txt", "aux",
    ] {
        let reason = ClipNaming::is_valid_clip_name(name).unwrap_err();
        assert!(!reason.is_empty(), "name={name}");
    }
}

#[test]
fn 制御文字を含む名前を拒否する() {
    let reason = ClipNaming::is_valid_clip_name("a\u{0007}b").unwrap_err();
    assert!(reason.contains("U+0007"), "reason={reason}");
}

#[test]
fn 長すぎる名前を拒否する() {
    let reason =
        ClipNaming::is_valid_clip_name(&"あ".repeat(MAX_CLIP_NAME_LENGTH + 1)).unwrap_err();
    assert!(reason.contains("長すぎます"), "reason={reason}");
}

#[test]
fn 衝突しない名前はそのまま返す() {
    assert_eq!(
        "a_clip01.mp4",
        ClipNaming::make_unique(
            "a_clip01.mp4",
            &["a_clip02.mp4".to_string(), "b.mp4".to_string()]
        )
    );
}

#[test]
fn 衝突時は2から連番を付ける() {
    let mut existing = vec!["a_clip01.mp4".to_string()];
    assert_eq!(
        "a_clip01_2.mp4",
        ClipNaming::make_unique("a_clip01.mp4", &existing)
    );

    existing.push("a_clip01_2.mp4".to_string());
    assert_eq!(
        "a_clip01_3.mp4",
        ClipNaming::make_unique("a_clip01.mp4", &existing)
    );
}

#[test]
fn 大文字小文字を区別せず衝突とみなす() {
    assert_eq!(
        "A_clip01_2.mp4",
        ClipNaming::make_unique("A_clip01.mp4", &["a_CLIP01.MP4".to_string()])
    );
}

#[test]
fn read_existing_namesは存在しないフォルダーで空になる() {
    let missing = std::env::temp_dir()
        .join("ClipTrimTests")
        .join(uuid::Uuid::new_v4().simple().to_string());

    assert!(ClipNaming::read_existing_names(missing.to_str().unwrap()).is_empty());
}

#[test]
fn read_existing_namesは既存ファイル名を返す() {
    let directory = std::env::temp_dir()
        .join("ClipTrimTests")
        .join(uuid::Uuid::new_v4().simple().to_string());
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join("a_clip01.mp4"), "x").unwrap();
    std::fs::write(directory.join("日本語.mp4"), "x").unwrap();

    let names = ClipNaming::read_existing_names(directory.to_str().unwrap());

    assert_eq!(2, names.len());
    assert!(names.contains(&"a_clip01.mp4".to_string()));
    assert!(names.contains(&"日本語.mp4".to_string()));

    std::fs::remove_dir_all(&directory).unwrap();
}
