//! exe にアプリアイコンを埋め込む。GPUI は番号 1 のアイコンをウィンドウに使う。

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=resources/cliptrim.rc");
    println!("cargo:rerun-if-changed=resources/cliptrim.ico");
    embed_resource::compile("resources/cliptrim.rc", embed_resource::NONE)
        .manifest_required()
        .expect("アイコンを埋め込めませんでした");
}
