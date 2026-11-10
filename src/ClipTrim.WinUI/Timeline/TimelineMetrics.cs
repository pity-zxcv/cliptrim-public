namespace ClipTrim.WinUI.Timeline;

/// <summary>表示中の時間窓（元動画の秒）。タイムラインは常に元動画の時刻を使う（ui-spec §5）。</summary>
public readonly record struct TimelineWindow(double StartSeconds, double SpanSeconds)
{
    public double EndSeconds => StartSeconds + SpanSeconds;

    public double SecondsPerDip(double widthDip) => widthDip <= 0 ? SpanSeconds : SpanSeconds / widthDip;

    public double ToX(double seconds, double widthDip)
    {
        if (widthDip <= 0 || SpanSeconds <= 0) return 0;
        return (seconds - StartSeconds) / SpanSeconds * widthDip;
    }

    public double ToSeconds(double xDip, double widthDip)
    {
        if (widthDip <= 0 || SpanSeconds <= 0) return StartSeconds;
        return StartSeconds + (xDip / widthDip) * SpanSeconds;
    }

    public TimelineWindow WithStart(double startSeconds, double totalSeconds)
    {
        var maxStart = Math.Max(0, totalSeconds - SpanSeconds);
        return this with { StartSeconds = Math.Clamp(startSeconds, 0, maxStart) };
    }
}

/// <summary>時刻目盛り1本。</summary>
public readonly record struct TickMark(double X, string Label, bool IsMajor);

/// <summary>安全境界の目盛り。</summary>
public readonly record struct BoundaryMark(double X, double Seconds);

/// <summary>一度に表示する窓。Z・Ctrl+ホイール・ドラッグの計算をここに集める（ui-spec §5）。</summary>
public static class TimelineMetrics
{
    /// <summary>目盛りの候補（秒）。表示密度に応じて選ぶ。</summary>
    private static readonly double[] TickCandidates =
    {
        0.02, 0.04, 0.1, 0.2, 0.5, 1, 2, 5, 10, 15, 30, 60, 120, 300, 600,
    };

    /// <summary>目盛りラベルの最小間隔（DIP）。</summary>
    public const double MinimumTickSpacingDip = 68;

    /// <summary>安全境界の目盛りを出す最小間隔（DIP）。これ未満は間引く（ui-spec §5）。</summary>
    public const double MinimumBoundarySpacingDip = 6;

    /// <summary>拡大率の上限・下限（全体表示を 1 とする倍率ではなく、窓の秒数で制限する）。</summary>
    public const double MinimumSpanSeconds = 0.2;

    public static double ChooseTickInterval(double secondsPerDip)
    {
        if (secondsPerDip <= 0) return TickCandidates[^1];
        foreach (var candidate in TickCandidates)
        {
            if (candidate / secondsPerDip >= MinimumTickSpacingDip) return candidate;
        }
        return TickCandidates[^1];
    }

    public static IReadOnlyList<TickMark> BuildTicks(TimelineWindow window, double widthDip)
    {
        if (widthDip <= 0 || window.SpanSeconds <= 0) return Array.Empty<TickMark>();
        var interval = ChooseTickInterval(window.SecondsPerDip(widthDip));
        var first = Math.Ceiling(window.StartSeconds / interval) * interval;
        var list = new List<TickMark>();
        for (var t = first; t <= window.EndSeconds + (interval * 0.001); t += interval)
        {
            var x = window.ToX(t, widthDip);
            if (x < -1 || x > widthDip + 1) continue;
            // 1分以上は m:ss、1分未満は s.s で表示する。
            var label = t >= 60 ? FormatMinuteLabel(t) : FormatSecondLabel(t, interval);
            list.Add(new TickMark(x, label, interval >= 1));
        }
        return list;
    }

    public static IReadOnlyList<BoundaryMark> BuildBoundaryMarks(
        IReadOnlyList<double> boundarySeconds,
        TimelineWindow window,
        double widthDip)
    {
        if (boundarySeconds.Count == 0 || widthDip <= 0 || window.SpanSeconds <= 0) return Array.Empty<BoundaryMark>();
        var secondsPerDip = window.SecondsPerDip(widthDip);

        // 隣り合う境界の間隔（秒）を代表値として、表示間隔が 6 DIP 以上になるまで間引く。
        var representative = EstimateBoundaryInterval(boundarySeconds);
        var spacingDip = representative / secondsPerDip;
        var step = spacingDip >= MinimumBoundarySpacingDip ? 1 : (int)Math.Ceiling(MinimumBoundarySpacingDip / Math.Max(spacingDip, 0.0001));

        var list = new List<BoundaryMark>();
        for (var i = 0; i < boundarySeconds.Count; i++)
        {
            var seconds = boundarySeconds[i];
            if (seconds < window.StartSeconds || seconds > window.EndSeconds) continue;
            if (i % Math.Max(step, 1) != 0) continue;
            list.Add(new BoundaryMark(window.ToX(seconds, widthDip), seconds));
        }
        return list;
    }

    /// <summary>サムネイル帯のセル。境界ごとに1セルを置き、埋まらない幅は均等割りする。</summary>
    public static IReadOnlyList<(double X, double Width)> BuildThumbnailCells(
        IReadOnlyList<double> boundarySeconds,
        TimelineWindow window,
        double widthDip)
    {
        if (widthDip <= 0 || window.SpanSeconds <= 0) return Array.Empty<(double, double)>();
        var cuts = new List<double>();
        foreach (var seconds in boundarySeconds)
        {
            if (seconds <= window.StartSeconds) cuts.Add(window.StartSeconds);
            else if (seconds < window.EndSeconds) cuts.Add(seconds);
        }
        cuts.Sort();
        var starts = new List<double> { window.StartSeconds };
        starts.AddRange(cuts);
        var cells = new List<(double, double)>();
        for (var i = 0; i < starts.Count; i++)
        {
            var startX = window.ToX(starts[i], widthDip);
            var endSeconds = i + 1 < starts.Count ? starts[i + 1] : window.EndSeconds;
            var endX = window.ToX(endSeconds, widthDip);
            var width = endX - startX;
            if (width < 1) continue;
            cells.Add((startX, width));
        }
        return cells;
    }

    /// <summary>Z（対象クリップに合わせる）: クリップの前後に余白を付けた窓。</summary>
    public static TimelineWindow FitToRange(double startSeconds, double endSeconds, double totalSeconds, bool expandToWhole)
    {
        var duration = Math.Max(totalSeconds, MinimumSpanSeconds);
        if (expandToWhole || endSeconds <= startSeconds)
        {
            return new TimelineWindow(0, duration);
        }

        var span = Math.Max(endSeconds - startSeconds, MinimumSpanSeconds);
        var margin = span * 0.08;
        var start = Math.Max(0, startSeconds - margin);
        span = Math.Min(duration - start, span + (margin * 2));
        return new TimelineWindow(start, Math.Max(span, MinimumSpanSeconds));
    }

    /// <summary>Ctrl+ホイールの拡大縮小。ポインター位置の時刻を固定する。</summary>
    public static TimelineWindow ZoomAt(TimelineWindow window, double anchorDip, double widthDip, double factor, double totalSeconds)
    {
        if (widthDip <= 0) return window;
        var anchorSeconds = window.ToSeconds(anchorDip, widthDip);
        var newSpan = Math.Clamp(window.SpanSeconds / factor, MinimumSpanSeconds, Math.Max(totalSeconds, MinimumSpanSeconds));
        var ratio = (anchorDip / widthDip);
        var newStart = anchorSeconds - (newSpan * ratio);
        var clamped = new TimelineWindow(newStart, newSpan);
        var maxStart = Math.Max(0, totalSeconds - newSpan);
        return clamped with { StartSeconds = Math.Clamp(clamped.StartSeconds, 0, maxStart) };
    }

    /// <summary>再生位置が窓の外へ出たら1画面分送る（ui-spec §5）。</summary>
    public static TimelineWindow FollowPlayhead(TimelineWindow window, double playheadSeconds, double totalSeconds)
    {
        var margin = window.SpanSeconds * 0.05;
        if (playheadSeconds >= window.StartSeconds + margin && playheadSeconds <= window.EndSeconds - margin) return window;
        var newStart = playheadSeconds - (window.SpanSeconds * 0.25);
        var maxStart = Math.Max(0, totalSeconds - window.SpanSeconds);
        return window with { StartSeconds = Math.Clamp(newStart, 0, maxStart) };
    }

    public static double ClampSeconds(double seconds, double totalSeconds) =>
        Math.Clamp(seconds, 0, Math.Max(0, totalSeconds));

    private static double EstimateBoundaryInterval(IReadOnlyList<double> boundarySeconds)
    {
        if (boundarySeconds.Count < 2) return boundarySeconds.Count == 1 ? 1 : 0;
        var firstDelta = boundarySeconds[1] - boundarySeconds[0];
        return firstDelta > 0 ? firstDelta : 1;
    }

    private static string FormatMinuteLabel(double seconds)
    {
        var total = (int)Math.Round(seconds);
        var minutes = total / 60;
        var rest = total % 60;
        return minutes.ToString(System.Globalization.CultureInfo.InvariantCulture) + ":" + rest.ToString("00", System.Globalization.CultureInfo.InvariantCulture);
    }

    private static string FormatSecondLabel(double seconds, double interval)
    {
        var decimals = interval >= 0.5 ? 0 : interval >= 0.1 ? 1 : 2;
        return seconds.ToString("0." + new string('0', decimals), System.Globalization.CultureInfo.InvariantCulture);
    }

    /// <summary>波形を描くための点。値は 0..1 の振幅で、上端が 0。</summary>
    public static IReadOnlyList<(double X, double YTop, double YBottom)> BuildWaveformPoints(
        IReadOnlyList<float> peaks,
        double totalSeconds,
        TimelineWindow window,
        double widthDip,
        double heightDip)
    {
        if (peaks.Count == 0 || widthDip <= 0 || heightDip <= 0 || totalSeconds <= 0) return Array.Empty<(double, double, double)>();
        var count = (int)Math.Min(Math.Max(widthDip, 1), peaks.Count);
        var list = new List<(double, double, double)>(count);
        var mid = heightDip / 2;
        for (var i = 0; i < count; i++)
        {
            var x = widthDip * i / Math.Max(count - 1, 1);
            var seconds = window.ToSeconds(x, widthDip);
            var t = Math.Clamp(seconds / totalSeconds, 0, 1);
            var index = (int)Math.Round(t * (peaks.Count - 1));
            var amplitude = Math.Clamp(peaks[index], 0f, 1f) * mid;
            list.Add((x, mid - amplitude, mid + Math.Max(amplitude, 0.5)));
        }
        return list;
    }
}
