using Microsoft.UI.Xaml.Media.Imaging;

namespace ClipTrim.WinUI.Imaging;

/// <summary>
/// BGRA のバイト列を表示用の画像にする。サムネイルは IThumbnailService が返す BGRA をそのまま使う
/// （映像の再エンコードは行わない。技術仕様 §3）。
/// </summary>
public static class BgraBitmap
{
    /// <summary>BGRA のバイト列から WriteableBitmap を作る。幅・高さが不正なら null。</summary>
    public static WriteableBitmap? Create(byte[] bgra, int width, int height)
    {
        if (bgra is null || width <= 0 || height <= 0) return null;
        if (bgra.Length < width * height * 4) return null;

        var bitmap = new WriteableBitmap(width, height);
        using var stream = bitmap.PixelBuffer.AsStream();
        stream.Write(bgra, 0, width * height * 4);
        bitmap.Invalidate();
        return bitmap;
    }
}
