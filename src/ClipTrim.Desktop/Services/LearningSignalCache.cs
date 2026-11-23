using ClipTrim.Core;
using ClipTrim.Core.Learning;
using ClipTrim.Media.Analysis;

namespace ClipTrim.Desktop.Services;

/// <summary>
/// 録画 1 本分の基礎信号の抽出を<b>1 回だけ</b>走らせ、提案（<see cref="LearningSuggestionService"/>）と
/// 記録（<see cref="LearningRecorder"/>）で同じ結果を使い回すための小さな共有キャッシュ
/// （docs/auto-cut-learning-plan.md §4.2・不変条件 I5・I7）。
/// </summary>
/// <remarks>
/// <para>
/// 以前は提案のたびに音声を丸ごとデコードして結果を捨て、保存後に記録側がもう一度デコードしていた。
/// さらに「収集中」（モデルが無い最初の数本）は保存するまで何も抽出しないため、保存直後に元動画を
/// 削除されると特徴量が間に合わず、学習に使えない例になり得た。
/// </para>
/// <para>
/// 抽出は録画を開いた直後（索引の完成時）に<b>ウォームアップ</b>として始め、保存時は完成済みの結果を
/// そのままディスクへ書く。<b>保存されない録画のためにディスクへは何も書かない</b>：
/// 保持先はメモリだけで、件数にも上限がある（<see cref="MaximumEntries"/>）。
/// 追い出しは LRU（最後に使ったものを残す）。いま編集中の録画が、順番待ちの古いものに
/// 先回りして追い出されないため。
/// </para>
/// <para>
/// 抽出の Task は呼び出し側のキャンセルと切り離す。提案がタイムアウトで取り消されても抽出は続き、
/// 完了した結果は次回の提案・保存で再利用される。利用側は <c>WaitAsync(token)</c> で待つ。
/// ffmpeg の同時起動を避けるため、抽出は 1 本ずつ直列に行う。
/// </para>
/// <para>
/// キーは元動画の識別（パス・サイズ・更新時刻）。開いた直後は SHA-256 が未計算のことがあるため、
/// SHA-256 は使わない。
/// </para>
/// </remarks>
public sealed class LearningSignalCache : IDisposable
{
    /// <summary>メモリに残す録画の数。音声特徴は 1 時間で数 MB なので少数に絞る。</summary>
    public const int MaximumEntries = 3;

    private readonly Func<PacketIndex, CancellationToken, Task<BaseSignals>> _extract;
    private readonly SemaphoreSlim _slot = new(1, 1);
    private readonly object _gate = new();
    // 先頭が最も古く使われたもの（LRU）、末尾が直近（MRU）。追い出しは先頭から。
    private readonly List<(string Key, Task<BaseSignals> Task)> _entries = new();
    private int _inFlight;
    private bool _slotDisposed;
    private bool _disposed;

    /// <param name="extractor">基礎信号の抽出。</param>
    public LearningSignalCache(BaseSignalExtractor extractor)
        : this((index, token) => (extractor ?? throw new ArgumentNullException(nameof(extractor))).ExtractAsync(index, null, token))
    {
    }

    /// <param name="extract">抽出の本体（試験で差し替える）。</param>
    public LearningSignalCache(Func<PacketIndex, CancellationToken, Task<BaseSignals>> extract)
    {
        _extract = extract ?? throw new ArgumentNullException(nameof(extract));
    }

    /// <summary>いまキャッシュしている録画の数（試験・診断用）。</summary>
    public int Count
    {
        get
        {
            lock (_gate) return _entries.Count;
        }
    }

    /// <summary>元動画の識別から作るキー（SHA-256 は未計算のことがあるので使わない）。</summary>
    public static string KeyOf(SourceIdentity source)
    {
        ArgumentNullException.ThrowIfNull(source);
        return string.Join(
            "|",
            source.CanonicalPath.ToUpperInvariant(),
            source.Size.ToString(System.Globalization.CultureInfo.InvariantCulture),
            source.LastWriteTime.UtcTicks.ToString(System.Globalization.CultureInfo.InvariantCulture));
    }

    /// <summary>
    /// この録画の基礎信号。抽出が走っていればその Task を、無ければ新しく始めて返す。
    /// 返す Task は共有なので、待つ側は <c>WaitAsync(token)</c> を使い、Task 自体は取り消さない。
    /// </summary>
    public Task<BaseSignals> GetOrStart(PacketIndex index)
    {
        ArgumentNullException.ThrowIfNull(index);
        var key = KeyOf(index.Source);

        lock (_gate)
        {
            if (_disposed) return Task.FromCanceled<BaseSignals>(new CancellationToken(canceled: true));

            var existing = Find(key, markRecent: true);
            if (existing is not null) return existing;

            var task = Task.Run(() => RunAsync(index));
            _entries.Add((key, task));
            while (_entries.Count > MaximumEntries) _entries.RemoveAt(0);

            // 失敗した抽出は残さない（次の要求でやり直せるように）。
            _ = task.ContinueWith(
                _ => Remove(key, task),
                CancellationToken.None,
                TaskContinuationOptions.NotOnRanToCompletion,
                TaskScheduler.Default);
            return task;
        }
    }

    /// <summary>始まっている（または完了済みの）抽出があればその Task。無ければ null。</summary>
    public Task<BaseSignals>? TryGet(SourceIdentity source)
    {
        var key = KeyOf(source);
        lock (_gate)
        {
            if (_disposed) return null;
            return Find(key, markRecent: true);
        }
    }

    /// <summary>学習データの全消去などで、保持しているものをすべて捨てる。</summary>
    public void Clear()
    {
        lock (_gate) _entries.Clear();
    }

    /// <summary>
    /// 保持しているものを捨て、抽出の直列化に使う資源を後始末する。
    /// 実行中の抽出がある間はセマフォを破棄しない（破棄すると実行中タスクの
    /// WaitAsync/Release が <see cref="ObjectDisposedException"/> になる）。
    /// 走り残った抽出の完了自体は待たない（終了処理を長引かせない）。
    /// </summary>
    public void Dispose()
    {
        lock (_gate)
        {
            if (_disposed) return;
            _disposed = true;
            _entries.Clear();
        }

        DisposeSlotIfIdle();
    }

    /// <summary>キーで探す。見つかれば末尾（MRU）へ移してから返す。無ければ null。</summary>
    private Task<BaseSignals>? Find(string key, bool markRecent)
    {
        for (var i = 0; i < _entries.Count; i++)
        {
            if (_entries[i].Key != key) continue;
            var entry = _entries[i];
            if (markRecent && i != _entries.Count - 1)
            {
                _entries.RemoveAt(i);
                _entries.Add(entry);
            }

            return entry.Task;
        }

        return null;
    }

    private async Task<BaseSignals> RunAsync(PacketIndex index)
    {
        lock (_gate)
        {
            if (_disposed) throw new OperationCanceledException("signal cache disposed");
            _inFlight++;
        }

        var acquired = false;
        try
        {
            await _slot.WaitAsync().ConfigureAwait(false);
            acquired = true;
            return await _extract(index, CancellationToken.None).ConfigureAwait(false);
        }
        finally
        {
            if (acquired) _slot.Release();
            lock (_gate)
            {
                _inFlight--;
            }

            // 自分が最後の 1 本なら、Dispose 済みのときセマフォを畳む番。
            DisposeSlotIfIdle();
        }
    }

    /// <summary>Dispose 済みで実行中の抽出も残っていなければセマフォを破棄する（1 回だけ）。</summary>
    private void DisposeSlotIfIdle()
    {
        var shouldDispose = false;
        lock (_gate)
        {
            if (_disposed && _inFlight == 0 && !_slotDisposed)
            {
                _slotDisposed = true;
                shouldDispose = true;
            }
        }

        if (shouldDispose)
        {
            try
            {
                _slot.Dispose();
            }
            catch (ObjectDisposedException)
            {
            }
        }
    }

    private void Remove(string key, Task<BaseSignals> task)
    {
        lock (_gate)
        {
            var position = _entries.FindIndex(entry => entry.Key == key && ReferenceEquals(entry.Task, task));
            if (position >= 0) _entries.RemoveAt(position);
        }
    }
}
