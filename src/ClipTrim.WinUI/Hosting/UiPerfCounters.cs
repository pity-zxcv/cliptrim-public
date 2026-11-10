namespace ClipTrim.WinUI.Hosting;

/// <summary>
/// UI の性能測定値（ヘッドレス検証と実機ログで同じ数字を出せるようにする）。値はすべて累計。
/// </summary>
public sealed record UiPerfCounters(
    long PositionEvents,
    long PositionApplies,
    long HoverCacheHits,
    long HoverCacheMisses,
    long HoverPrefetched)
{
    /// <summary>位置通知1件あたりの UI 適用回数（間引き率）。</summary>
    public double ApplyRatio => PositionEvents <= 0 ? 0 : (double)PositionApplies / PositionEvents;
}

/// <summary>
/// 動画を開いたときの段階ごとの所要（ms）。ui-spec §3 の読み込み順序のどこで待つかを切り分ける。
/// </summary>
public sealed record OpenStageTrace(double ProbeDoneMs, double FirstFrameMs, double IndexDoneMs, double TotalMs);
