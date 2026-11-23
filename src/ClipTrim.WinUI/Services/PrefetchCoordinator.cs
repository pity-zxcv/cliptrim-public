using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.WinUI.Hosting;

namespace ClipTrim.WinUI.Services;

/// <summary>先回り計算の結果。開いたときに索引と提案をそのまま使う（learning-plan M5）。</summary>
/// <param name="Path">対象の録画。</param>
/// <param name="Index">作れた索引（失敗・未対応なら null）。</param>
/// <param name="Suggestion">計算済みの提案（提案が無い・失敗・レベル未満なら null）。</param>
/// <param name="BlockingDetail">この動画が無劣化保存に未対応だと分かった理由（開いたとき作り直さず、そのまま伝える）。</param>
/// <param name="Failure">索引が作れなかった理由（開いたときに作り直す可能性を残すため、表示はしない）。</param>
public sealed record PrefetchResult(string Path, PacketIndex? Index, SuggestionSet? Suggestion, string? BlockingDetail, string? Failure);

/// <summary>
/// 未処理の録画の索引・基礎信号・提案を、1 本ずつ直列に先回り計算する係
/// （docs/auto-cut-learning-plan.md §10 M5・自動化レベル 3「連続確認」）。
/// </summary>
/// <remarks>
/// <para>
/// 編集中の録画（アクティブ）は対象から外し、先回りは常に「次に開くかもしれない録画」だけを
/// 1 本ずつ処理する。アクティブな編集を優先するため、対象がアクティブになった・録画中に
/// 変わった・レベルが下がったときは、その本の計算を取りやめる。
/// </para>
/// <para>
/// 失敗しても開く・編集・保存を止めない（不変条件 I5）。先回りで作った索引は <see cref="TryTake"/>
/// で 1 回だけ引き渡し、開いた録画では索引を作り直さない。
/// </para>
/// <para>
/// 先回りするのはアクティブな録画の次から <see cref="MaximumPrefetchTargets"/> 本まで。
/// 結果は <see cref="MaximumCachedResults"/> 件までキャッシュし、古いものから追い出す
/// （追い出した分は再計算しない）。大きな録画フォルダーで索引を無制限に保持しないため。
/// </para>
/// </remarks>
public sealed class PrefetchCoordinator : IDisposable
{
    /// <summary>先回りする対象の上限（アクティブな録画の次からこの本数だけ）。</summary>
    public const int MaximumPrefetchTargets = 5;

    /// <summary>結果キャッシュの上限。古いものから追い出す。</summary>
    public const int MaximumCachedResults = 6;

    private readonly IPacketIndexer _indexer;
    private readonly IClipSuggestionService? _suggestion;
    private readonly IUiDispatcher _ui;

    private readonly object _gate = new();
    private readonly Dictionary<string, PrefetchResult> _results = new(StringComparer.OrdinalIgnoreCase);
    /// <summary>キャッシュの新旧（先頭が最も古い）。<see cref="_results"/> と対になる。</summary>
    private readonly List<string> _recency = new();
    /// <summary>計算済みの録画（追い出し済みを含む）。重複して先回りしないための記録。</summary>
    private readonly HashSet<string> _completed = new(StringComparer.OrdinalIgnoreCase);
    private readonly Queue<string> _paths = new();
    private string? _inFlight;
    private CancellationTokenSource? _inFlightCts;
    private readonly CancellationTokenSource _lifetimeCts = new();
    private bool _workerRunning;
    private AutomationLevel _level = AutomationLevel.Collecting;
    private string? _activePath;
    private bool _disposed;

    public PrefetchCoordinator(IPacketIndexer indexer, IClipSuggestionService? suggestion, IUiDispatcher ui)
    {
        _indexer = indexer ?? throw new ArgumentNullException(nameof(indexer));
        _suggestion = suggestion;
        _ui = ui ?? throw new ArgumentNullException(nameof(ui));
    }

    /// <summary>1 本の先回りが終わった（UI スレッドへ Post して投げる。録画キューの更新用）。</summary>
    public event EventHandler<PrefetchResult>? ItemReady;

    /// <summary>対象が変わったか。録画一覧・開いている録画・自動化レベルの変化で呼ぶ。</summary>
    public void Update(IReadOnlyList<RecordingListItem> recordings, string? activePath, AutomationLevel level)
    {
        CancellationTokenSource? stale = null;
        lock (_gate)
        {
            if (_disposed) return;
            _activePath = activePath;
            _level = level;
            _paths.Clear();

            if (level >= AutomationLevel.Queue)
            {
                // アクティブな録画の次から順に、上限本数だけ先回りする。
                foreach (var item in OrderForPrefetch(recordings, activePath))
                {
                    if (_paths.Count >= MaximumPrefetchTargets) break;
                    if (item.IsWriting) continue;
                    if (_completed.Contains(item.Path)) continue;
                    if (string.Equals(item.Path, _inFlight, StringComparison.OrdinalIgnoreCase)) continue;
                    _paths.Enqueue(item.Path);
                }
            }

            // 実行中の先回りがアクティブになった・レベルが下がったなら、その本だけ取りやめる。
            if (_inFlight is { } inFlight
                && (level < AutomationLevel.Queue
                    || string.Equals(inFlight, activePath, StringComparison.OrdinalIgnoreCase)))
            {
                stale = _inFlightCts;
            }

            EnsureWorkerLocked();
        }

        if (stale is not null)
        {
            try
            {
                stale.Cancel();
            }
            catch (ObjectDisposedException)
            {
            }
        }
    }

    /// <summary>
    /// 先回りの結果を取り出す（録画を開いたとき 1 回だけ。取り出した結果は捨てる）。
    /// 無ければ null。
    /// </summary>
    public PrefetchResult? TryTake(string? path)
    {
        if (string.IsNullOrEmpty(path)) return null;
        lock (_gate)
        {
            if (!_results.Remove(path, out var result)) return null;
            _recency.Remove(path);
            return result;
        }
    }

    /// <summary>先回りの結果を覗く（キュー表示用。取り出さない）。</summary>
    public PrefetchResult? TryPeek(string? path)
    {
        if (string.IsNullOrEmpty(path)) return null;
        lock (_gate)
        {
            return _results.TryGetValue(path, out var result) ? result : null;
        }
    }

    /// <summary>その録画の先回りが進行中か。</summary>
    public bool IsInFlight(string? path)
    {
        if (string.IsNullOrEmpty(path)) return false;
        lock (_gate)
        {
            return string.Equals(path, _inFlight, StringComparison.OrdinalIgnoreCase);
        }
    }

    /// <summary>その録画の先回りを消す（元動画の削除など）。</summary>
    public void Forget(string? path)
    {
        if (string.IsNullOrEmpty(path)) return;
        lock (_gate)
        {
            _results.Remove(path);
            _recency.Remove(path);
            _completed.Remove(path);
        }
    }

    /// <summary>キャッシュ中の結果件数（ヘッドレス検証用）。</summary>
    internal int CachedResultCount
    {
        get
        {
            lock (_gate) return _results.Count;
        }
    }

    /// <summary>投入待ち・実行中を含む未処理件数（ヘッドレス検証用）。</summary>
    internal int PendingCount
    {
        get
        {
            lock (_gate) return _paths.Count + (_inFlight is null ? 0 : 1);
        }
    }

    /// <summary>アクティブな録画の次から順に列挙する（末尾まで行ったら先頭へ折り返す）。</summary>
    private static IEnumerable<RecordingListItem> OrderForPrefetch(
        IReadOnlyList<RecordingListItem> recordings, string? activePath)
    {
        var start = 0;
        if (activePath is not null)
        {
            for (var i = 0; i < recordings.Count; i++)
            {
                if (string.Equals(recordings[i].Path, activePath, StringComparison.OrdinalIgnoreCase))
                {
                    start = i + 1;
                    break;
                }
            }
        }

        for (var n = 0; n < recordings.Count; n++)
        {
            var item = recordings[(start + n) % recordings.Count];
            if (string.Equals(item.Path, activePath, StringComparison.OrdinalIgnoreCase)) continue;
            yield return item;
        }
    }

    /// <summary>_gate 保有中に呼ぶ。ワーカーが動いていなければ起動する。</summary>
    private void EnsureWorkerLocked()
    {
        if (_disposed || _workerRunning) return;
        _workerRunning = true;
        _ = Task.Run(WorkLoopAsync);
    }

    private async Task WorkLoopAsync()
    {
        try
        {
            while (true)
            {
                string? path;
                CancellationTokenSource itemCts;
                lock (_gate)
                {
                    if (_disposed || _level < AutomationLevel.Queue || _paths.Count == 0)
                    {
                        // 終了判定とフラグの解除を同じロックで行う。ここで false にしてから
                        // 出ないと、終了直前の Update が投入した分を取りこぼす。
                        _workerRunning = false;
                        return;
                    }
                    path = _paths.Dequeue();
                    _inFlight = path;
                    _inFlightCts = CancellationTokenSource.CreateLinkedTokenSource(_lifetimeCts.Token);
                    itemCts = _inFlightCts;
                }

                try
                {
                    var result = await BuildResultAsync(path, itemCts.Token).ConfigureAwait(false);
                    StoreResult(path, result);
                    Publish(result);
                }
                finally
                {
                    // 各アイテムのキャンセル源はここで作ってここで捨てる。
                    // Update・Dispose はキャンセルだけを行い、使っている側と破棄が競合しない。
                    lock (_gate)
                    {
                        if (ReferenceEquals(_inFlightCts, itemCts)) _inFlightCts = null;
                        _inFlight = null;
                    }
                    itemCts.Dispose();
                }
            }
        }
        finally
        {
            lock (_gate) _workerRunning = false;
        }
    }

    private async Task<PrefetchResult> BuildResultAsync(string path, CancellationToken cancellationToken)
    {
        try
        {
            PacketIndex index;
            if (_indexer is IValidatedPacketIndexer validated)
            {
                // 対応可否の判定は開く側と同じ経路に揃える。未対応ならその理由を控える。
                var outcome = await validated.BuildValidatedAsync(path, progress: null, cancellationToken).ConfigureAwait(false);
                if (!outcome.Eligibility.IsSupported)
                {
                    var messages = outcome.Eligibility.Blocking.Select(issue => issue.Message).ToList();
                    return new PrefetchResult(path, null, null,
                        messages.Count > 0
                            ? string.Join(Environment.NewLine, messages)
                            : "この動画は無劣化保存に対応していません",
                        null);
                }
                index = outcome.Index;
            }
            else
            {
                index = await _indexer.BuildAsync(path, progress: null, cancellationToken).ConfigureAwait(false);
            }

            // 基礎信号の抽出も先回りで始める（保存・削除に間に合わせる。LearningRecorder と共有）。
            if (_suggestion is ILearningWarmUp warmUp)
            {
                try
                {
                    warmUp.WarmUp(index);
                }
                catch (Exception)
                {
                    // ウォームアップの失敗で先回りを止めない。
                }
            }

            SuggestionSet? suggestion = null;
            if (_suggestion is not null)
            {
                try
                {
                    suggestion = await _suggestion.SuggestAsync(path, index, cancellationToken).ConfigureAwait(false);
                }
                catch (OperationCanceledException)
                {
                    throw;
                }
                catch (Exception)
                {
                    // 提案の失敗は「提案なし」として扱う（開いたときに再計算する。I5）。
                }
            }

            return new PrefetchResult(path, index, suggestion, null, null);
        }
        catch (OperationCanceledException)
        {
            // 対象から外れた（アクティブになった・レベル変更）。記録せず次へ。
            return new PrefetchResult(path, null, null, null, null);
        }
        catch (Exception exception)
        {
            return new PrefetchResult(path, null, null, null, exception.Message);
        }
    }

    private void StoreResult(string path, PrefetchResult result)
    {
        lock (_gate)
        {
            if (result.Index is null && result.BlockingDetail is null && result.Failure is null) return;
            _results[path] = result;
            _completed.Add(path);
            _recency.Remove(path);
            _recency.Add(path);
            while (_recency.Count > MaximumCachedResults)
            {
                var oldest = _recency[0];
                _recency.RemoveAt(0);
                _results.Remove(oldest);
            }
        }
    }

    private void Publish(PrefetchResult result)
    {
        var ready = ItemReady;
        if (ready is not null)
        {
            _ui.Post(() => ready(this, result));
        }
    }

    public void Dispose()
    {
        CancellationTokenSource? inFlight;
        CancellationTokenSource? lifetime;
        lock (_gate)
        {
            if (_disposed) return;
            _disposed = true;
            _paths.Clear();
            _results.Clear();
            _recency.Clear();
            _completed.Clear();
            inFlight = _inFlightCts;
            _inFlightCts = null;
            lifetime = _lifetimeCts;
        }

        // 実行中の計算はキャンセルだけする。各アイテムの CTS は WorkLoopAsync の finally が
        // 破棄するので、ここで Dispose すると ObjectDisposedException が起きうる。
        try
        {
            inFlight?.Cancel();
        }
        catch (ObjectDisposedException)
        {
        }
        try
        {
            lifetime?.Cancel();
        }
        catch (ObjectDisposedException)
        {
        }
        lifetime?.Dispose();
    }
}
