using System.Globalization;
using ClipTrim.Core.Time;

namespace ClipTrim.WinUI.Formatting;

/// <summary>
/// 画面に出す文字列。数値の正本は Core の整数時刻で、ここでは表示だけを組み立てる（ui-spec §5）。
/// </summary>
public static class UiText
{
    // design.md の実測表記（2,378,388,311 bytes = 約2.38 GB / 2.22 GiB）に合わせて 10^9 基準で表示する。
    private const long Gb = 1000L * 1000 * 1000;
    private const long Mb = 1000L * 1000;
    private const long Kb = 1000L;

    /// <summary>m:ss.mmm。丸めた値を境界判定に使わないため、表示専用であることを明記する。</summary>
    public static string Clock(double seconds) => MediaMath.FormatClock(seconds);

    public static string Clock(MediaTime time) => MediaMath.FormatClock(time.Seconds);

    /// <summary>一覧カード向けの短い表示（m:ss.d）。</summary>
    public static string ClockShort(double seconds)
    {
        if (double.IsNaN(seconds) || double.IsInfinity(seconds)) return "--:--.-";
        var negative = seconds < 0;
        var total = Math.Abs(seconds);
        var minutes = (int)(total / 60);
        var rest = total - (minutes * 60);
        var text = string.Format(CultureInfo.InvariantCulture, "{0}:{1:00.0}", minutes, rest);
        return negative ? "-" + text : text;
    }

    /// <summary>0 始まりのフレーム番号（#2963）。</summary>
    public static string Frame(long zeroBasedFrame) => "#" + zeroBasedFrame.ToString(CultureInfo.InvariantCulture);

    /// <summary>容量。design.md の表記に合わせて 1GB = 10^9 bytes とする。</summary>
    public static string Bytes(long bytes)
    {
        var value = Math.Abs(bytes);
        // design.md の例（0.61GB / 150MB）に合わせて、0.5GB 以上は GB 表示にする。
        if (value >= Gb / 2) return Format(value / (double)Gb) + "GB";
        if (value >= Mb) return Format(value / (double)Mb) + "MB";
        if (value >= Kb) return Format(value / (double)Kb) + "KB";
        return bytes.ToString(CultureInfo.InvariantCulture) + "B";
    }

    /// <summary>増減量（+0.61GB / −1.77GB）。</summary>
    public static string SignedBytes(long bytes)
    {
        var sign = bytes < 0 ? "−" : "+";
        return sign + Bytes(bytes);
    }

    public static string Percent(double fraction)
    {
        var clamped = Math.Clamp(fraction, 0, 1) * 100;
        return string.Format(CultureInfo.InvariantCulture, "{0:0}%", clamped);
    }

    /// <summary>クリップの範囲表示（0:09.4–0:20.8）。</summary>
    public static string ClipRange(double startSeconds, double endSeconds) =>
        ClockShort(startSeconds) + "–" + ClockShort(endSeconds);

    /// <summary>実保存の長さ（11.5秒 / 1:02.5）。</summary>
    public static string Length(double seconds)
    {
        if (double.IsNaN(seconds) || seconds < 0) return "--";
        if (seconds < 60) return string.Format(CultureInfo.InvariantCulture, "{0:0.0}秒", seconds);
        return ClockShort(seconds);
    }

    /// <summary>余白バッジ（余白 +1.5秒）。0 なら出さない。</summary>
    public static string? PaddingBadge(double paddingSeconds) =>
        paddingSeconds > 0.0005
            ? "余白 +" + string.Format(CultureInfo.InvariantCulture, "{0:0.0}秒", paddingSeconds)
            : null;

    /// <summary>合計表示（合計 0:42 / 0.61GB）。</summary>
    public static string Total(double seconds, long bytes) => "合計 " + ClockShort(seconds) + " / " + Bytes(bytes);

    /// <summary>録画位置（3/12）。</summary>
    public static string RecordingPosition(int oneBasedIndex, int total) => oneBasedIndex + "/" + total;

    private static string Format(double value)
    {
        if (value >= 100) return value.ToString("0", CultureInfo.InvariantCulture);
        if (value >= 10) return value.ToString("0.0", CultureInfo.InvariantCulture);
        return value.ToString("0.00", CultureInfo.InvariantCulture);
    }
}