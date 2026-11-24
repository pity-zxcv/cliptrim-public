//! サムネイルの一括生成で使う復号方式（C# `ThumbnailDecodeMode`）。

/// 一括生成で使う復号方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThumbnailDecodeMode {
    /// ハードウェア復号（d3d11va）を試し、失敗したらソフトウェアへ自動で切り替える。既定。
    #[default]
    Auto = 0,
    /// ハードウェア復号だけを使う。
    Hardware = 1,
    /// ソフトウェア復号だけを使う（GPU の無い環境や画素一致の比較用）。
    Software = 2,
}
