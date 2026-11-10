using Microsoft.UI.Xaml.Media.Imaging;
using Windows.Storage.Streams;

namespace ClipTrim.WinUI.Imaging;

/// <summary>
/// BGRA のバイト列を表示用の画像にする。サムネイルは IThumbnailService が返す BGRA をそのまま使い、
/// 映像の再エンコードは行わない（technical-spec §3）。
/// </summary>
/// <remarks>
/// WinUI 3（.NET）には WriteableBitmap.PixelBuffer のストリーム拡張が無いため、
/// 32bit BMP を組み立てて BitmapImage に読み込ませる。デコードは Windows の標準機能だけを使う。
/// </remarks>
public static class BgraBitmap
{
    /// <summary>BGRA のバイト列から画像を作る。幅・高さが不正なら null。</summary>
    public static async Task<BitmapImage?> CreateAsync(byte[]? bgra, int width, int height)
    {
        if (bgra is null || width <= 0 || height <= 0) return null;
        if (bgra.Length < width * height * 4) return null;

        var bmp = ToBmp(bgra, width, height);
        var stream = new InMemoryRandomAccessStream();
        var writer = new DataWriter(stream);
        writer.WriteBytes(bmp);
        await writer.StoreAsync();
        await writer.FlushAsync();
        writer.DetachStream();
        stream.Seek(0);

        var image = new BitmapImage();
        await image.SetSourceAsync(stream);
        return image;
    }

    /// <summary>32bit BMP（BI_RGB、ボトムアップ）を組み立てる。</summary>
    public static byte[] ToBmp(byte[] bgra, int width, int height)
    {
        var pixelBytes = width * height * 4;
        var fileSize = 54 + pixelBytes;
        var bmp = new byte[fileSize];

        bmp[0] = (byte)'B';
        bmp[1] = (byte)'M';
        WriteInt32(bmp, 2, fileSize);
        WriteInt32(bmp, 10, 54);
        WriteInt32(bmp, 14, 40);
        WriteInt32(bmp, 18, width);
        WriteInt32(bmp, 22, height);
        WriteInt16(bmp, 26, 1);
        WriteInt16(bmp, 28, 32);
        WriteInt32(bmp, 30, 0);
        WriteInt32(bmp, 34, pixelBytes);

        // BMP は下の行から並ぶ。
        for (var y = 0; y < height; y++)
        {
            var sourceRow = (height - 1 - y) * width * 4;
            var targetRow = 54 + (y * width * 4);
            System.Buffer.BlockCopy(bgra, sourceRow, bmp, targetRow, width * 4);
        }

        return bmp;
    }

    private static void WriteInt32(byte[] buffer, int offset, int value)
    {
        buffer[offset] = (byte)(value & 0xFF);
        buffer[offset + 1] = (byte)((value >> 8) & 0xFF);
        buffer[offset + 2] = (byte)((value >> 16) & 0xFF);
        buffer[offset + 3] = (byte)((value >> 24) & 0xFF);
    }

    private static void WriteInt16(byte[] buffer, int offset, int value)
    {
        buffer[offset] = (byte)(value & 0xFF);
        buffer[offset + 1] = (byte)((value >> 8) & 0xFF);
    }
}
