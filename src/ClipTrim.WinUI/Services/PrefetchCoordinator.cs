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
/// </remarks>
public sealed class PrefetchCoordinator : IDisposable
{
    private readonly IPacketIndexer _indexer;
    private readonly IClipSuggestionService? _suggestion;
    private readonly IUiDispatcher _ui;

    private readonly object _gate = new();
    private readonly Dictionary<string, PrefetchResult> _results = new(StringComparer.OrdinalIgnoreCase);
    private readonly Queue<string> _paths = new();
    private string? _inFlight;
    private CancellationTokenSource? _inFlightCts;
    private CancellationTokenSource? _lifetimeCts = new();
    private Task? _worker;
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
        if (_disposed) return;

        CancellationTokenSource? stale = null;
        lock (_gate)
        {
            _activePath = activePath;
            _level = level;
            _paths.Clear();

            if (level >= AutomationLevel.Queue)
            {
                foreach (var item in recordings)
                {
                    if (item.IsWriting) continue;
                    if (string.Equals(item.Path, activePath, StringComparison.OrdinalIgnoreCase)) continue;
                    if (_results.ContainsKey(item.Path)) continue;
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

        EnsureWorker();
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
            return _results.Remove(path, out var result) ? result : null;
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
    public bool IsInFlight(string? path) =>
        !string.IsNullOrEmpty(path) && string.Equals(path, _inFlight, StringComparison.OrdinalIgnoreCase);

    /// <summary>その録画の先回りを消す（元動画の削除など）。</summary>
    public void Forget(string? path)
    {
        if (string.IsNullOrEmpty(path)) return;
        lock (_gate)
        {
            _results.Remove(path);
        }
    }

    private void EnsureWorker()
    {
        if (_disposed) return;
        if (_worker is { IsCompleted: false }) return;
        _worker = Task.Run(WorkLoopAsync);
    }

    private async Task WorkLoopAsync()
    {
        while (true)
        {
            string? path;
            CancellationTokenSource? itemCts;
            lock (_gate)
            {
                if (_disposed || _level < AutomationLevel.Queue || _paths.Count == 0) return;
                path = _paths.Dequeue();
                _inFlight = path;
                _inFlightCts = CancellationTokenSource.CreateLinkedTokenSource(_lifetimeCts!.Token);
                itemCts = _inFlightCts;
            }

            PrefetchResult result;
            try
            {
                PacketIndex index;
                if (_indexer is IValidatedPacketIndexer validated)
                {
                    // 対応可否の判定は開く側と同じ経路に揃える。未対応ならその理由を控える。
                    var outcome = await validated.BuildValidatedAsync(path, progress: null, itemCts.Token).ConfigureAwait(false);
                    if (!outcome.Eligibility.IsSupported)
                    {
                        var messages = outcome.Eligibility.Blocking.Select(issue => issue.Message).ToList();
                        result = new PrefetchResult(path, null, null,
                            messages.Count > 0
                                ? string.Join(Environment.NewLine, messages)
                                : "この動画は無劣化保存に対応していません",
                            null);
                        StoreResult(path, result);
                        Publish(result);
                        continue;
                    }
                    index = outcome.Index;
                }
                else
                {
                    index = await _indexer.BuildAsync(path, progress: null, itemCts.Token).ConfigureAwait(false);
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
                        suggestion = await _suggestion.SuggestAsync(path, index, itemCts.Token).ConfigureAwait(false);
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

                result = new PrefetchResult(path, index, suggestion, null, null);
            }
            catch (OperationCanceledException)
            {
                // 対象から外れた（アクティブになった・レベル変更）。記録せず次へ。
                result = new PrefetchResult(path, null, null, null, null);
            }
            catch (Exception exception)
            {
                result = new PrefetchResult(path, null, null, null, exception.Message);
            }

            StoreResult(path, result);
            Publish(result);
        }
    }

    private void StoreResult(string path, PrefetchResult result)
    {
        lock (_gate)
        {
            _inFlight = null;
            _inFlightCts?.Dispose();
            _inFlightCts = null;
            if (result.Index is not null || result.BlockingDetail is not null || result.Failure is not null)
            {
                _results[path] = result;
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
        if (_disposed) return;
        _disposed = true;
        lock (_gate)
        {
            _paths.Clear();
            _results.Clear();
            try
            {
                _inFlightCts?.Cancel();
                _lifetimeCts?.Cancel();
            }
            catch (ObjectDisposedException)
            {
            }
            _inFlightCts?.Dispose();
            _lifetimeCts?.Dispose();
            _inFlightCts = null;
            _lifetimeCts = null;
        }
    }
}
