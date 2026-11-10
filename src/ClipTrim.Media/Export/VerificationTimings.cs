using System.Diagnostics;

namespace ClipTrim.Media.Export;

/// <summary>
/// 検証 1 回分の段階別所要。保存・検証の時間を別計測するための記録で、
/// 合否の判定には使わない（数値を根拠にできるよう実測値をそのまま残す）。
/// </summary>
public sealed record VerificationPhaseTiming(string Name, double Milliseconds);

/// <summary>段階別の所要を集める。並列に走る段階があっても記録は名前で引ける。</summary>
internal sealed class VerificationTimings
{
    private readonly List<VerificationPhaseTiming> _items = new();
    private readonly object _lock = new();

    public IReadOnlyList<VerificationPhaseTiming> Items
    {
        get
        {
            lock (_lock) return _items.ToArray();
        }
    }

    /// <summary>同期処理を測る。</summary>
    public T Measure<T>(string name, Func<T> body)
    {
        var started = Stopwatch.GetTimestamp();
        try
        {
            return body();
        }
        finally
        {
            Add(name, started);
        }
    }

    /// <summary>非同期処理を測る。開始から完了までを測る（待ち時間を含む）。</summary>
    public async Task<T> MeasureAsync<T>(string name, Func<Task<T>> body)
    {
        var started = Stopwatch.GetTimestamp();
        try
        {
            return await body().ConfigureAwait(false);
        }
        finally
        {
            Add(name, started);
        }
    }

    /// <summary>非同期処理（戻り値なし）を測る。</summary>
    public async Task MeasureAsync(string name, Func<Task> body)
    {
        var started = Stopwatch.GetTimestamp();
        try
        {
            await body().ConfigureAwait(false);
        }
        finally
        {
            Add(name, started);
        }
    }

    /// <summary>既に測った時間を記録する。</summary>
    public void Record(string name, double milliseconds)
    {
        lock (_lock) _items.Add(new VerificationPhaseTiming(name, Math.Round(milliseconds, 1)));
    }

    private void Add(string name, long startedTimestamp)
    {
        var elapsed = Stopwatch.GetElapsedTime(startedTimestamp).TotalMilliseconds;
        lock (_lock) _items.Add(new VerificationPhaseTiming(name, Math.Round(elapsed, 1)));
    }
}
