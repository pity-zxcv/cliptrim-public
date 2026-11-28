//! CI で GPU 依存試験を飛ばす判定。
#![allow(dead_code)]

pub fn should_skip_gpu() -> bool {
    if std::env::var("CLIPTRIM_CI").ok().as_deref() == Some("1") {
        eprintln!("SKIP: CLIPTRIM_CI=1 では GPU/D3D11・Media Foundation を使う試験を実行しません");
        return true;
    }
    false
}

pub fn should_skip_amf() -> bool {
    if std::env::var("CLIPTRIM_CI").ok().as_deref() == Some("1") {
        eprintln!("SKIP: CLIPTRIM_CI=1 では AMD/AMF 固有の試験を実行しません");
        return true;
    }
    false
}
