using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Editing;
using ClipTrim.Core.Time;
using ClipTrim.WinUI.Formatting;

namespace ClipTrim.WinUI.Timeline;

/// <summary>クリップレーンに描く1本の帯。</summary>
public sealed record ClipBar(
    Guid ClipId,
    int Ordinal,
    string Label,
    double X,
    double Width,
    bool IsTarget,
    bool IsComplete,
    bool IsOverlapping,
    bool IsSaved,
    bool IsSuggested = false,
    bool IsAwaitingReview = false)
{
    /// <summary>名前を出せる幅か（狭いときは番号だけ）。</summary>
    public bool ShowLabel => Width >= 56;
}

/// <summary>サムネイル帯の1セル。境界ごとに1枚を置く（technical-spec §3）。</summary>
public sealed record ThumbnailCell(double X, double Width, long BoundaryPts, string ColorHex);

/// <summary>
/// スコア帯の1区間（docs/auto-cut-learning-plan.md §7.1）。セグメントごとの「残す」確率を濃淡で示す。
/// </summary>
/// <param name="SegmentIndex">安全境界の並びでのセグメント番号（要素のキーを安定させる）。</param>
/// <param name="X">左端（DIP）。</param>
/// <param name="Width">幅（DIP）。</param>
/// <param name="Score">残す確率（0〜1）。濃淡だけに使い、色はテーマのニュートラル。</param>
public sealed record ScoreCell(int SegmentIndex, double X, double Width, float Score);

/// <summary>採用前の提案（クリップレーンに重ねる破線の輪郭。docs/auto-cut-learning-plan.md §7.1）。</summary>
public sealed record SuggestedBar(Guid SuggestionId, double X, double Width);

/// <summary>タイムラインの描画に必要な数値一式。View はこれを見て子要素を作るだけにする。</summary>
public sealed record TimelineSnapshot(
    double WidthDip,
    double HeightDip,
    IReadOnlyList<TickMark> Ticks,
    IReadOnlyList<BoundaryMark> BoundaryMarks,
    IReadOnlyList<ThumbnailCell> ThumbnailCells,
    IReadOnlyList<ClipBar> ClipBars,
    IReadOnlyList<(double X, double YTop, double YBottom)> WaveformPoints,
    double PlayheadX,
    bool HasContent,
    IReadOnlyList<ScoreCell>? ScoreCells = null,
    IReadOnlyList<SuggestedBar>? SuggestedBars = null);

/// <summary>ポインター位置の吹き出し（ui-spec §5）。再生位置は動かさない。</summary>
public sealed record TimelineHover(
    double X,
    double Seconds,
    string ClockText,
    long NearestBoundaryPts,
    string NearestBoundaryText,
    string ColorHex,
    bool IsInsideClip);

/// <summary>
/// タイムラインの表示窓と描画データ。元動画の時刻だけを扱う（ui-spec §5）。
/// </summary>
public sealed class TimelineModel
{
    private static readonly string[] Palette =
    {
        "#2E6FB7", "#2F7D63", "#8A5A2B", "#6B4E9E", "#1F6F8B", "#8C4A5A",
    };

    private TimelineWindow _window = new(0, 1);
    private List<long> _boundaryPts = new();
    private List<double> _boundarySeconds = new();
    private long[] _boundaryArray = Array.Empty<long>();
    private float[] _peaks = Array.Empty<float>();

    public double TotalSeconds { get; private set; } = 0;

    public bool HasSource { get; private set; }

    public long VideoEndPts { get; private set; }

    public TimeBase VideoTimeBase { get; private set; } = TimeBase.Seconds;

    public TimelineWindow Window => _window;

    public IReadOnlyList<long> BoundaryPts => _boundaryArray;

    public event EventHandler? Changed;

    public void SetSource(TimeBase videoTimeBase, long videoEndPts, IReadOnlyList<long> boundaryPts)
    {
        VideoTimeBase = videoTimeBase;
        VideoEndPts = videoEndPts;
        TotalSeconds = videoTimeBase.ToSeconds(videoEndPts);
        _boundaryPts = new List<long>(boundaryPts);
        _boundaryArray = boundaryPts is long[] array ? array : boundaryPts.ToArray();
        _boundarySeconds = _boundaryPts.Select(p => videoTimeBase.ToSeconds(p)).ToList();
        HasSource = true;
        _window = new TimelineWindow(0, Math.Max(TotalSeconds, TimelineMetrics.MinimumSpanSeconds));
        Changed?.Invoke(this, EventArgs.Empty);
    }

    public void Clear()
    {
        HasSource = false;
        TotalSeconds = 0;
        VideoEndPts = 0;
        _boundaryPts.Clear();
        _boundarySeconds.Clear();
        _boundaryArray = Array.Empty<long>();
        _peaks = Array.Empty<float>();
        _window = new TimelineWindow(0, 1);
        Changed?.Invoke(this, EventArgs.Empty);
    }

    public void SetWaveform(WaveformData? data)
    {
        _peaks = data?.Peaks.ToArray() ?? Array.Empty<float>();
        Changed?.Invoke(this, EventArgs.Empty);
    }

    public void SetWindow(TimelineWindow window)
    {
        var span = Math.Clamp(window.SpanSeconds, TimelineMetrics.MinimumSpanSeconds, Math.Max(TotalSeconds, TimelineMetrics.MinimumSpanSeconds));
        var maxStart = Math.Max(0, TotalSeconds - span);
        _window = new TimelineWindow(Math.Clamp(window.StartSeconds, 0, maxStart), span);
        Changed?.Invoke(this, EventArgs.Empty);
    }

    public void ShowWhole()
    {
        SetWindow(new TimelineWindow(0, Math.Max(TotalSeconds, TimelineMetrics.MinimumSpanSeconds)));
    }

    /// <summary>Z: 対象クリップに合わせる / 全体表示。今が全体表示なら対象へ寄せる。</summary>
    public bool ToggleFit(IReadOnlyList<CutRange> clips, Guid? targetId)
    {
        var whole = new TimelineWindow(0, Math.Max(TotalSeconds, TimelineMetrics.MinimumSpanSeconds));
        var isWhole = Math.Abs(_window.StartSeconds) < 0.001 && Math.Abs(_window.SpanSeconds - whole.SpanSeconds) < 0.001;
        var target = targetId is { } id ? clips.FirstOrDefault(c => c.Id == id) : null;
        if (target is null || !target.IsComplete || isWhole == false)
        {
            // 対象が無い、または既に寄せている場合は全体表示へ戻す。
            ShowWhole();
            return false;
        }
        if (isWhole && target is not null && target.IsComplete)
        {
            var start = VideoTimeBase.ToSeconds(target.StartPts!.Value);
            var end = VideoTimeBase.ToSeconds(target.EndPts!.Value);
            SetWindow(TimelineMetrics.FitToRange(start, end, TotalSeconds, expandToWhole: false));
            return true;
        }
        ShowWhole();
        return false;
    }

    public void ZoomAt(double xDip, double widthDip, double factor) =>
        SetWindow(TimelineMetrics.ZoomAt(_window, xDip, widthDip, factor, TotalSeconds));

    public void Pan(double deltaSeconds)
    {
        var maxStart = Math.Max(0, TotalSeconds - _window.SpanSeconds);
        SetWindow(_window with { StartSeconds = Math.Clamp(_window.StartSeconds + deltaSeconds, 0, maxStart) });
    }

    /// <summary>再生位置が表示窓の外へ出たら1画面分送る。動いたときだけ true を返す（毎フレームの通知を避ける）。</summary>
    public bool FollowPlayhead(long playheadPts)
    {
        if (!HasSource) return false;
        var seconds = VideoTimeBase.ToSeconds(playheadPts);
        var updated = TimelineMetrics.FollowPlayhead(_window, seconds, TotalSeconds);
        if (Math.Abs(updated.StartSeconds - _window.StartSeconds) <= 0.0005) return false;
        SetWindow(updated);
        return true;
    }

    /// <summary>
    /// 表示窓の中から、指定位置に近い安全境界を max 個まで返す。
    /// ホバー用サムネイルの先回り取得に使う（ui-spec §5・§13 のホバー 100ms 目標）。
    /// 窓の外の境界は対象にしない（見えていない場所の画像を作らない）。
    /// </summary>
    public IReadOnlyList<long> BoundariesNear(long anchorPts, int max)
    {
        if (!HasSource || max <= 0 || _boundaryPts.Count == 0) return Array.Empty<long>();

        var distances = new List<(long Distance, long Pts)>();
        for (var i = 0; i < _boundarySeconds.Count; i++)
        {
            var seconds = _boundarySeconds[i];
            if (seconds < _window.StartSeconds || seconds > _window.EndSeconds) continue;
            var pts = _boundaryPts[i];
            distances.Add((Math.Abs(pts - anchorPts), pts));
        }
        if (distances.Count == 0) return Array.Empty<long>();

        distances.Sort((left, right) => left.Distance.CompareTo(right.Distance));
        var count = Math.Min(max, distances.Count);
        var result = new List<long>(count);
        for (var i = 0; i < count; i++) result.Add(distances[i].Pts);
        return result;
    }

    /// <summary>
    /// 描画データを作る。提案の表示（docs/auto-cut-learning-plan.md §7.1）は任意で、
    /// 提案サービスが無い録画では <paramref name="pendingSuggestions"/> / <paramref name="segmentScores"/> を渡さない。
    /// </summary>
    /// <param name="pendingSuggestions">採用前の提案（レベル 1 の破線の輪郭）。</param>
    /// <param name="segmentScores">セグメントごとの「残す」確率（スコア帯）。</param>
    public TimelineSnapshot BuildSnapshot(
        double widthDip,
        double heightDip,
        ClipSet clips,
        Guid? targetId,
        long playheadPts,
        IReadOnlyList<SuggestedRange>? pendingSuggestions = null,
        IReadOnlyList<float>? segmentScores = null)
    {
        var ticks = TimelineMetrics.BuildTicks(_window, widthDip);
        var boundaries = TimelineMetrics.BuildBoundaryMarks(_boundarySeconds, _window, widthDip);

        var cells = new List<ThumbnailCell>();
        var cellGeometry = TimelineMetrics.BuildThumbnailCells(_boundarySeconds, _window, widthDip);
        for (var i = 0; i < cellGeometry.Count; i++)
        {
            var (x, width) = cellGeometry[i];
            var seconds = _window.ToSeconds(x + (width / 2), widthDip);
            var pts = VideoTimeBase.FromSeconds(seconds);
            cells.Add(new ThumbnailCell(x, width, pts, ColorForPts(pts)));
        }

        var bars = new List<ClipBar>();
        var ordered = clips.OrderedClips;
        for (var i = 0; i < ordered.Count; i++)
        {
            var clip = ordered[i];
            var ordinal = i + 1;
            if (clip.StartPts is not { } startPts) continue;
            var startSeconds = VideoTimeBase.ToSeconds(startPts);
            var endSeconds = clip.EndPts is { } endPts ? VideoTimeBase.ToSeconds(endPts) : startSeconds;
            if (endSeconds <= _window.StartSeconds || startSeconds >= _window.EndSeconds) continue;
            var x = _window.ToX(startSeconds, widthDip);
            var x2 = _window.ToX(endSeconds, widthDip);
            bars.Add(new ClipBar(
                clip.Id,
                ordinal,
                LabelFor(clip, ordinal),
                Math.Max(x, -4),
                Math.Max(x2 - x, 2),
                clip.Id == targetId,
                clip.IsComplete,
                IsOverlapping(clips, clip),
                false,
                clip.Origin == ClipOrigin.Suggested,
                clip.IsAwaitingReview));
        }

        var waveform = TimelineMetrics.BuildWaveformPoints(_peaks, TotalSeconds, _window, widthDip, 36);

        return new TimelineSnapshot(
            widthDip,
            heightDip,
            ticks,
            boundaries,
            cells,
            bars,
            waveform,
            _window.ToX(VideoTimeBase.ToSeconds(playheadPts), widthDip),
            HasSource,
            BuildScoreCells(segmentScores, widthDip),
            BuildSuggestedBars(pendingSuggestions, widthDip));
    }

    /// <summary>
    /// スコア帯の区間（セグメントごと）。セグメント番号をキーにするので、スクロールしても
    /// 同じセグメントの要素は作り直さない（差分更新を壊さない）。
    /// </summary>
    private List<ScoreCell> BuildScoreCells(IReadOnlyList<float>? scores, double widthDip)
    {
        var cells = new List<ScoreCell>();
        if (scores is not { Count: > 0 } || widthDip <= 0 || !HasSource) return cells;

        var last = Math.Min(scores.Count, _boundaryPts.Count - 1);
        for (var i = 0; i < last; i++)
        {
            var startSeconds = _boundarySeconds[i];
            var endSeconds = _boundarySeconds[i + 1];
            if (endSeconds <= _window.StartSeconds || startSeconds >= _window.EndSeconds) continue;

            var x = _window.ToX(startSeconds, widthDip);
            var x2 = _window.ToX(endSeconds, widthDip);
            var width = x2 - x;
            if (width < 0.5) continue;   // 間引く（1 DIP 未満の区間は濃淡が見えない）
            cells.Add(new ScoreCell(i, x, width, Math.Clamp(scores[i], 0f, 1f)));
        }
        return cells;
    }

    /// <summary>採用前の提案を、クリップレーンに重ねる帯として作る（破線の輪郭）。</summary>
    private List<SuggestedBar> BuildSuggestedBars(IReadOnlyList<SuggestedRange>? suggestions, double widthDip)
    {
        var bars = new List<SuggestedBar>();
        if (suggestions is null || suggestions.Count == 0 || widthDip <= 0 || !HasSource) return bars;

        foreach (var range in suggestions)
        {
            if (range.EndPts <= range.StartPts) continue;
            var startSeconds = VideoTimeBase.ToSeconds(range.StartPts);
            var endSeconds = VideoTimeBase.ToSeconds(range.EndPts);
            if (endSeconds <= _window.StartSeconds || startSeconds >= _window.EndSeconds) continue;

            var x = _window.ToX(startSeconds, widthDip);
            var x2 = _window.ToX(endSeconds, widthDip);
            bars.Add(new SuggestedBar(range.SuggestionId, Math.Max(x, -4), Math.Max(x2 - x, 2)));
        }
        return bars;
    }

    /// <summary>ポインター位置の時刻と最寄りの安全境界（ui-spec §5）。</summary>
    public TimelineHover? DescribeHover(double xDip, double widthDip, ClipSet clips, Guid? targetId)
    {
        if (!HasSource || widthDip <= 0) return null;
        var seconds = Math.Clamp(_window.ToSeconds(xDip, widthDip), 0, TotalSeconds);
        var pts = VideoTimeBase.FromSeconds(seconds);
        var boundaryPts = NearestBoundary(pts);
        var boundarySeconds = VideoTimeBase.ToSeconds(boundaryPts);
        var inside = clips.Clips.Any(c => c.IsComplete && pts >= c.StartPts!.Value && pts < c.EndPts!.Value);
        return new TimelineHover(
            xDip,
            seconds,
            UiText.Clock(seconds),
            boundaryPts,
            UiText.Clock(boundarySeconds),
            ColorForPts(boundaryPts),
            inside);
    }

    public long NearestBoundary(long pts)
    {
        if (_boundaryPts.Count == 0) return Math.Clamp(pts, 0, VideoEndPts);
        var index = _boundaryPts.BinarySearch(pts);
        if (index >= 0) return _boundaryPts[index];
        index = ~index;
        if (index <= 0) return _boundaryPts[0];
        if (index >= _boundaryPts.Count) return _boundaryPts[^1];
        var previous = _boundaryPts[index - 1];
        var next = _boundaryPts[index];
        return pts - previous <= next - pts ? previous : next;
    }

    public string ColorForPts(long pts)
    {
        var index = (int)(Math.Abs(pts / 1000000) % Palette.Length);
        return Palette[index];
    }

    public string ColorForOrdinal(int ordinal) => Palette[(Math.Max(ordinal, 1) - 1) % Palette.Length];

    /// <summary>ホバー用の色の濃淡。実際のサムネイルが来るまでの代理表示。</summary>
    public static string ShadeFor(string baseColor, double factor)
    {
        if (baseColor.Length != 7 || baseColor[0] != '#') return baseColor;
        var r = Convert.ToInt32(baseColor.Substring(1, 2), 16);
        var g = Convert.ToInt32(baseColor.Substring(3, 2), 16);
        var b = Convert.ToInt32(baseColor.Substring(5, 2), 16);
        factor = Math.Clamp(factor, 0, 1);
        return "#" + Channel(r, factor) + Channel(g, factor) + Channel(b, factor);
    }

    private static string Channel(int value, double factor) =>
        ((int)Math.Round(Math.Clamp(value * (0.55 + (factor * 0.6)), 0, 255))).ToString("X2", System.Globalization.CultureInfo.InvariantCulture);

    private static bool IsOverlapping(ClipSet clips, CutRange clip)
    {
        foreach (var other in clips.Clips)
        {
            if (other.Id == clip.Id) continue;
            if (clip.Overlaps(other)) return true;
        }
        return false;
    }

    private static string LabelFor(CutRange clip, int ordinal)
    {
        var number = ordinal.ToString("00", System.Globalization.CultureInfo.InvariantCulture);
        return string.IsNullOrWhiteSpace(clip.Name) ? "clip" + number : clip.Name!;
    }
}
