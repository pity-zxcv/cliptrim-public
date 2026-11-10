namespace ClipTrim.Media.Imaging;

/// <summary>
/// サムネイルの一括生成で使う復号方式。
/// 契約（<see cref="ClipTrim.Core.Abstractions.IThumbnailBatchService"/>）は Core 側にあり、
/// ここは実装固有の切替だけを持つ。
/// </summary>
public enum ThumbnailDecodeMode
{
    /// <summary>ハードウェア復号（d3d11va）を試し、失敗したらソフトウェアへ自動で切り替える。既定。</summary>
    Auto = 0,

    /// <summary>ハードウェア復号だけを使う。</summary>
    Hardware = 1,

    /// <summary>ソフトウェア復号だけを使う（GPU の無い環境や画素一致の比較用）。</summary>
    Software = 2,
}
