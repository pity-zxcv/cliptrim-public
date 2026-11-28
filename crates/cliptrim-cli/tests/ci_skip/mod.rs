//! CI で外部依存試験を飛ばす判定。
#![allow(dead_code)]

pub fn should_skip_ffmpeg() -> bool {
    if std::env::var("CLIPTRIM_CI").ok().as_deref() == Some("1") {
        eprintln!("SKIP: CLIPTRIM_CI=1 では ffmpeg/ffprobe を使う試験を実行しません");
        return true;
    }
    false
}

pub fn should_skip_dotnet() -> bool {
    if std::env::var("CLIPTRIM_CI").ok().as_deref() == Some("1") {
        eprintln!(
            "SKIP: CLIPTRIM_CI=1 では C# 版との差分試験に必要な .NET を使う試験を実行しません"
        );
        return true;
    }
    false
}
