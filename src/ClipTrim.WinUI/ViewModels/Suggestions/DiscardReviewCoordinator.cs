using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Editing;
using ClipTrim.Core.Learning;
using ClipTrim.Core.Time;
using ClipTrim.WinUI.Editing;
using ClipTrim.WinUI.Hosting;

namespace ClipTrim.WinUI.ViewModels.Suggestions;

/// <summary>
/// 捨てる部分の見逃し候補（docs/auto-cut-learning-plan.md §6.4-1）。
/// サムネイルの実描画は M3b。ここは時刻と操作の対象だけを持つ。
/// </summary>
/// <param name="Index">並び順（0 始まり）。</param>
/// <param name="StartPts">区間の開始 PTS（映像 time_base、包含）。</param>
/// <param name="EndPts">区間の終了 PTS（排他）。</param>
/// <param name="Score">残す確率（高いほど見逃しの可能性が高い）。</param>
/// <param name="StartClock">表示用の開始時刻（m:ss.mmm）。</param>
/// <param name="EndClock">表示用の終了時刻（m:ss.mmm）。</param>
/// <param name="Reason">なぜ候補に出たか（「残す確率 0.62」「音量が大きい」など）。</param>
public sealed record MissedCandidate(
    int Index,
    long StartPts,
    long EndPts,
    float Score,
    string StartClock,
    string EndClock,
    string Reason)
{
    /// <summary>時刻の範囲表示。</summary>
    public string RangeText => StartClock + "–" + EndClock;

    /// <summary>画面に出す説明。</summary>
    public string DisplayText => "見逃しかも: " + RangeText + "（" + Reason + "）";
}

/// <summary>
/// 捨てる区間の一覧の1件（§6.4-2）。描画は M3b。
/// </summary>
/// <param name="X">タイムライン上の左端（DIP）。</param>
/// <param name="Width">幅（DIP）。</param>
/// <param name="StartPts">区間の開始 PTS。</param>
/// <param name="EndPts">区間の終了 PTS（排他）。</param>
/// <param name="StartClock">表示用の開始時刻。</param>
public sealed record DiscardSegment(double X, double Width, long StartPts, long EndPts, string StartClock)
{
    /// <summary>この位置へシークするときの PTS。</summary>
    public long SeekPts => StartPts;
}

/// <summary>
/// 捨てる部分の確認が必要とする ViewModel 側の口。
/// </summary>
public interface IDiscardReviewTarget
{
    bool IsDisposed { get; }

    /// <summary>範囲編集のセッション。索引の完成前は null。</summary>
    IEditSession? EditSession { get; }

    /// <summary>映像の time_base。</summary>
    TimeBase VideoTimeBase { get; }

    /// <summary>映像の長さ（秒）。捨てる区間の一覧の幅計算に使う。</summary>
    double DurationSeconds { get; }

    /// <summary>索引上の動画の開始 pts。<see cref="SegmentScores"/> と同じ範囲の基準。</summary>
    long VideoStartPts { get; }

    /// <summary>索引上の動画の終了 pts（排他）。索引が無いときは 0。</summary>
    long VideoEndPts { get; }

    /// <summary>セグメントごとの「残す」確率（無ければ null）。モデルが無い時期の代用に使う。</summary>
    IReadOnlyList<float>? SegmentScores { get; }

    /// <summary>安全境界（昇順）。セグメント分割に使う。</summary>
    IReadOnlyList<long> BoundaryPts { get; }

    /// <summary>音量の代理信号（波形のピーク）。無ければ null。</summary>
    IReadOnlyList<float>? WaveformPeaks { get; }

    /// <summary>見逃し候補の「再生」が押された（画面はその位置へシークして再生する）。</summary>
    void SeekForDiscardReview(long pts);

    /// <summary>確認の進み具合が変わったことを画面へ通知する。</summary>
    void NotifyDiscardReviewChanged();

    void NotifyResult(string message);
}

/// <summary>
/// 元動画を削除する前の「捨てる部分の確認」（docs/auto-cut-learning-plan.md §6.4）。
/// MainViewModel から切り出した担当。
///
/// 契約:
/// 1. 提案由来かどうかに関係なく、削除確認では常に適用する（手動でも同じ危険がある）。
/// 2. 見逃し候補は保存範囲の外から、スコアの高い順に最大 <see cref="MaxCandidates"/> 区間。
///    モデルが無い時期は音量上位の区間で代用する（§6.4-1）。
/// 3. 「元動画を完全削除」は、見逃し候補のすべてに「再生」か「残さない」を押した後にだけ有効。
///    候補 0 件なら一覧の表示だけで有効（§6.4-3）。
/// 4. この確認は削除のための<b>追加</b>ゲート。既存の強検証・receipt 照合のゲートはそのまま残す（I4）。
/// 5. 何も無い・計算できないときは fail-closed（削除させない）ではなく、候補 0 件として扱う。
///    削除の可否は既存の強検証が決める（ここは「見せる」ための追加条件）。
/// </summary>
public sealed class DiscardReviewCoordinator : IDisposable
{
    /// <summary>見逃し候補の最大件数（§6.4-1）。</summary>
    public const int MaxCandidates = 5;

    /// <summary>見逃しとみなす「残す」確率の下限（提案値。§6.4-1）。</summary>
    public const float CandidateScoreThreshold = 0.2f;

    /// <summary>候補の最短長（秒）。短すぎる区間を並べない。</summary>
    public const double MinimumCandidateSeconds = 1.0;

    private readonly IUiDispatcher _ui;
    private readonly IDiscardReviewTarget _target;

    private readonly List<MissedCandidate> _candidates = new();
    private readonly HashSet<int> _handled = new();
    private readonly List<DiscardSegment> _segments = new();
    private bool _prepared;
    private bool _disposed;

    public DiscardReviewCoordinator(IUiDispatcher ui, IDiscardReviewTarget target)
    {
        _ui = ui ?? throw new ArgumentNullException(nameof(ui));
        _target = target ?? throw new ArgumentNullException(nameof(target));
    }

    /// <summary>見逃し候補（スコアの高い順）。</summary>
    public IReadOnlyList<MissedCandidate> Candidates => _candidates;

    /// <summary>捨てる区間の一覧（時刻順）。</summary>
    public IReadOnlyList<DiscardSegment> DiscardSegments => _segments;

    /// <summary>すべての見逃し候補に「再生」か「残さない」を押した（または候補が 0 件）。</summary>
    public bool IsDone => _candidates.Count == 0 || _handled.Count >= _candidates.Count;

    /// <summary>確認が済んでいなければ削除させない（§6.4-3・不変条件 I4）。</summary>
    public bool BlocksDelete => !IsDone;

    /// <summary>まだ操作していない見逃し候補の数。</summary>
    public int RemainingCount => Math.Max(0, _candidates.Count - _handled.Count);

    /// <summary>削除できない理由（確認が済んでいれば null）。</summary>
    public string? BlockingReason => BlocksDelete
        ? "捨てる部分の確認が済んでいません（見逃し候補 " + RemainingCount + " 件を「再生」か「残さない」で確認してください）"
        : null;

    /// <summary>画面に出す案内（件数と次の操作）。</summary>
    public string SummaryText
    {
        get
        {
            if (!_prepared) return string.Empty;
            if (_candidates.Count == 0)
            {
                return _segments.Count == 0
                    ? "捨てる場面はありません"
                    : "捨てる場面 " + _segments.Count + " 件を確認しました";
            }
            return "見逃し候補 " + _candidates.Count + " 件（残り " + RemainingCount + " 件を確認してください）";
        }
    }

    /// <summary>削除確認の帯に出す見出し。</summary>
    public string Title => "捨てる部分の確認";

    /// <summary>
    /// 削除確認を開いたときに呼ぶ。保存範囲の外から見逃し候補を作る（§6.4）。
    /// 何度呼んでも同じ（操作の記録はリセットしない）。
    /// </summary>
    public void Prepare()
    {
        if (_disposed) return;
        if (_prepared) return;
        _prepared = true;
        _candidates.Clear();
        _segments.Clear();
        _handled.Clear();

        if (_target.IsDisposed) return;
        if (_target.EditSession is not { } session) return;

        var timeBase = _target.VideoTimeBase;
        var boundaries = _target.BoundaryPts;

        // グリッドは索引の動画範囲（VideoStartPts〜VideoEndPts）で作る。
        // 提案の SegmentScores と同じ範囲にしないと、スコアの添字がずれて
        // 見逃し候補の位置が壊れる（以前は DurationSeconds 由来の端点で作っていた）。
        var startPts = _target.VideoStartPts;
        var endPts = _target.VideoEndPts;
        if (endPts <= startPts)
        {
            var videoEnd = session.State.Clips
                .Where(clip => clip.IsComplete)
                .Select(clip => clip.EndPts!.Value)
                .DefaultIfEmpty(0)
                .Max();
            startPts = 0;
            endPts = _target.DurationSeconds > 0 ? timeBase.FromSeconds(_target.DurationSeconds) : videoEnd;
        }
        if (endPts <= startPts) return;

        SegmentGrid grid;
        try
        {
            grid = new SegmentGrid(boundaries.Where(pts => pts > startPts && pts < endPts), startPts, endPts);
        }
        catch (Exception)
        {
            return;
        }
        if (grid.Count == 0) return;

        // 保存に成功した範囲（＝残す範囲）のマスク。提案の未確認も「残すつもり」として扱う。
        var keptRanges = session.State.Clips
            .Where(clip => clip.IsComplete)
            .Select(clip => (clip.StartPts!.Value, clip.EndPts!.Value))
            .ToList();
        var keepMask = grid.BuildKeepMask(keptRanges);

        // スコア: モデルがあれば「残す確率」、無ければ音量（波形）で代用する（§6.4-1）。
        var scores = BuildScores(grid, keepMask, out var scoreReason);

        // 捨てる区間の一覧（時刻順）。描画は M3b。
        var discardRuns = new List<(int First, int Last)>();
        var index = 0;
        while (index < grid.Count)
        {
            if (keepMask[index])
            {
                index++;
                continue;
            }
            var first = index;
            while (index < grid.Count && !keepMask[index]) index++;
            discardRuns.Add((first, index - 1));
        }

        var totalSeconds = Math.Max(timeBase.ToSeconds(endPts - startPts), 0.001);
        foreach (var (first, last) in discardRuns)
        {
            var segmentStart = grid.StartPts(first);
            var segmentEnd = grid.EndPtsExclusive(last);
            var x = timeBase.ToSeconds(segmentStart - startPts) / totalSeconds * 100.0;
            var width = Math.Max(0.2, timeBase.ToSeconds(segmentEnd - segmentStart) / totalSeconds * 100.0);
            _segments.Add(new DiscardSegment(
                x,
                width,
                segmentStart,
                segmentEnd,
                FormatClock(timeBase, segmentStart)));
        }

        // 見逃し候補: 捨てる区間のうち、スコアが高い順に最大 5 件。連続した高い区間はまとめる。
        var candidates = new List<(float Score, long StartPts, long EndPts)>();
        foreach (var (first, last) in discardRuns)
        {
            var runStart = -1;
            for (var i = first; i <= last; i++)
            {
                var high = scores[i] >= CandidateScoreThreshold;
                if (high && runStart < 0) runStart = i;
                if ((!high || i == last) && runStart >= 0)
                {
                    var runEnd = high && i == last ? last : i - 1;
                    if (runEnd >= runStart)
                    {
                        var lengthSeconds = timeBase.ToSeconds(grid.EndPtsExclusive(runEnd) - grid.StartPts(runStart));
                        if (lengthSeconds >= MinimumCandidateSeconds)
                        {
                            var peak = 0f;
                            for (var j = runStart; j <= runEnd; j++) peak = Math.Max(peak, scores[j]);
                            candidates.Add((peak, grid.StartPts(runStart), grid.EndPtsExclusive(runEnd)));
                        }
                    }
                    runStart = -1;
                }
            }
        }

        candidates.Sort((left, right) => right.Score.CompareTo(left.Score));
        var order = 0;
        foreach (var (score, candidateStart, candidateEnd) in candidates.Take(MaxCandidates))
        {
            _candidates.Add(new MissedCandidate(
                order++,
                candidateStart,
                candidateEnd,
                score,
                FormatClock(timeBase, candidateStart),
                FormatClock(timeBase, candidateEnd),
                scoreReason(score)));
        }

        _target.NotifyDiscardReviewChanged();
    }

    /// <summary>見逃し候補を「再生」で確認した（元動画のその位置を再生する）。</summary>
    public void Play(int index)
    {
        if (_disposed || !_prepared) return;
        if (FindCandidate(index) is not { } candidate) return;
        _handled.Add(index);
        _target.SeekForDiscardReview(candidate.StartPts);
        _target.NotifyDiscardReviewChanged();
    }

    /// <summary>見逃し候補を「残さない」で確認した（捨てることを明示した）。</summary>
    public void KeepDiscarded(int index)
    {
        if (_disposed || !_prepared) return;
        if (FindCandidate(index) is null) return;
        _handled.Add(index);
        _target.NotifyDiscardReviewChanged();
    }

    /// <summary>「編集に戻る」で見逃し候補を残す（削除確認をやめる）。</summary>
    public void Reset()
    {
        _prepared = false;
        _candidates.Clear();
        _segments.Clear();
        _handled.Clear();
    }

    private MissedCandidate? FindCandidate(int index) => _candidates.FirstOrDefault(candidate => candidate.Index == index);

    /// <summary>
    /// セグメントごとの「残す」確率。モデルのスコアが使えればそれを、無ければ音量で代用する（§6.4-1）。
    /// </summary>
    private float[] BuildScores(SegmentGrid grid, bool[] keepMask, out Func<float, string> reason)
    {
        var scores = new float[grid.Count];
        var suggestionScores = _target.SegmentScores;

        if (suggestionScores is { Count: > 0 } modelScores)
        {
            for (var i = 0; i < grid.Count; i++)
            {
                scores[i] = i < modelScores.Count ? modelScores[i] : 0f;
            }
            reason = score => "残す確率 " + score.ToString("0.00", System.Globalization.CultureInfo.InvariantCulture);
            return scores;
        }

        // モデルが無い時期は音量上位の区間で代用する。
        var peaks = _target.WaveformPeaks;
        var timeBase = _target.VideoTimeBase;
        if (peaks is { Count: > 0 })
        {
            var durationFocus = _target.DurationSeconds;
            for (var i = 0; i < grid.Count; i++)
            {
                var center = timeBase.ToSeconds(grid.StartPts(i) + ((grid.EndPtsExclusive(i) - grid.StartPts(i)) / 2));
                var position = durationFocus > 0 ? center / durationFocus : 0;
                var peakIndex = Math.Clamp((int)Math.Round(position * (peaks.Count - 1)), 0, peaks.Count - 1);
                scores[i] = peaks[peakIndex];
            }
            reason = score => "音量が大きい（" + score.ToString("0.00", System.Globalization.CultureInfo.InvariantCulture) + "）";
            return scores;
        }

        // どちらも無い: 捨てる区間をすべて低スコアとして並べない（候補 0 件）。
        reason = _ => "根拠なし";
        return scores;
    }

    private static string FormatClock(TimeBase timeBase, long pts) =>
        MathFormat.FormatClock(timeBase.ToSeconds(pts));

    private static class MathFormat
    {
        public static string FormatClock(double seconds) =>
            ClipTrim.Core.Time.MediaMath.FormatClock(seconds);
    }

    public void Dispose()
    {
        if (_disposed) return;
        _disposed = true;
        _candidates.Clear();
        _segments.Clear();
        _handled.Clear();
    }
}
