using ClipTrim.Core.Abstractions;

namespace ClipTrim.WinUI.Services;

/// <summary>
/// サムネイル生成の Fake。実際の境界フレームは作らず、PTS から決まる単色＋縦縞の BGRA を返す。
/// 一覧カードとホバー吹き出しの表示経路を確認するためのもの。
/// </summary>
public sealed class FakeThumbnailService : IThumbnailService
{
    public TimeSpan Latency { get; set; } = TimeSpan.FromMilliseconds(12);

    public async Task<ThumbnailResult> GetAsync(ThumbnailRequest request, CancellationToken cancellationToken = default)
    {
        if (Latency > TimeSpan.Zero) await Task.Delay(Latency, cancellationToken).ConfigureAwait(false);

        var width = Math.Clamp(request.MaxWidth, 16, 320);
        var height = Math.Max(9, width * 9 / 16);
        var pixels = new byte[width * height * 4];

        var seed = (int)(Math.Abs(request.VideoPts / 64) % 360);
        var (r, g, b) = HueToRgb(seed);

        for (var y = 0; y < height; y++)
        {
            for (var x = 0; x < width; x++)
            {
                var offset = ((y * width) + x) * 4;
                var vignette = 0.55 + (0.45 * (1.0 - (Math.Abs(y - (height / 2.0)) / height)));
                var band = ((x / 8) % 2 == 0) ? 1.0 : 0.82;
                pixels[offset + 0] = (byte)Math.Clamp(b * vignette * band, 0, 255);
                pixels[offset + 1] = (byte)Math.Clamp(g * vignette * band, 0, 255);
                pixels[offset + 2] = (byte)Math.Clamp(r * vignette * band, 0, 255);
                pixels[offset + 3] = 255;
            }
        }

        return new ThumbnailResult(pixels, width, height);
    }

    private static (int R, int G, int B) HueToRgb(int hue)
    {
        var h = hue % 360 / 60.0;
        var c = 0.75;
        var x = c * (1 - Math.Abs((h % 2) - 1));
        var (r, g, b) = h switch
        {
            < 1 => (c, x, 0.0),
            < 2 => (x, c, 0.0),
            < 3 => (0.0, c, x),
            < 4 => (0.0, x, c),
            < 5 => (x, 0.0, c),
            _ => (c, 0.0, x),
        };
        var m = 0.2;
        return ((int)((r + m) * 255), (int)((g + m) * 255), (int)((b + m) * 255));
    }
}
