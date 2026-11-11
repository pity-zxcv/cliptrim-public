using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Time;
using ClipTrim.WinUI.Hosting;

namespace ClipTrim.WinUI.ViewModels.Thumbnails;

/// <summary>一覧カードの先頭/末尾サムネイル1件分の取得対象。適用は UI スレッドで呼ばれる。</summary>
public sealed record ClipThumbnailSlot(long StartPts, long EndPts, Action<ThumbnailResult> ApplyStart, Action<ThumbnailResult> ApplyEnd);

/// <summary>
/// サムネイル取得が必要とする ViewModel 側の口。
/// 実装（MainViewModel）は画面の更新を UI スレッドで行う。
/// </summary>
public interface IThumbnailTarget
{
    string? SourcePath { get; }

    TimeBase VideoTimeBase { get; }

    /// <summary>1 フレームの tick（先回り取得の再開間隔の判定に使う）。</summary>
    long FrameDuration { get; }

    long PlayheadPts { get; }

    bool IsDisposed { get; }

    /// <summary>一覧カードの先頭/末尾サムネイルの対象（UI スレッドで呼ばれる）。</summary>
    IReadOnlyList<ClipThumbnailSlot> CaptureClipSlots();

    /// <summary>表示窓の中で指定位置に近い安全境界（最大 max 個。UI スレッドで呼ばれる）。</summary>
    IReadOnlyList<long> BoundariesNear(long anchorPts, int max);

    /// <summary>ホバー吹き出しの画像を反映する（UI スレッド）。</summary>
    void ApplyHoverThumbnail(ThumbnailResult result);

    /// <summary>波形を反映する（UI スレッド）。</summary>
    void ApplyWaveform(WaveformData? data);

    /// <summary>タイムラインの帯セルの画像を反映する（UI スレッド）。古い世代は呼ばれない。</summary>
    void ApplyBandThumbnail(long boundaryPts, ThumbnailResult result);
}

/// <summary>
/// サムネイル取得（クリップ先頭/末尾・ホバー・先回り・キャッシュ・波形）の担当。MainViewModel から切り出した。
///
/// 契約:
/// 1. 画面への適用は UI スレッドで行う（await の後は IUiDispatcher 経由）。
/// 2. ホバーは世代番号を持ち、ポインターが動いた後に届いた古い画像は捨てる（新しい表示を上書きしない）。
/// 3. ファイル切替（<see cref="Reset"/>）で先回り取得をキャンセルし、キャッシュと世代を捨てる。
/// 4. ホバー用キャッシュは上限（<see cref="HoverCacheLimit"/> 枚）を超えたら古い順に捨てる。
/// 5. バッチ実装（<see cref="IThumbnailBatchService"/>）があれば先回り取得は 1 回にまとめる。
/// </summary>
public sealed class ThumbnailCoordinator : IDisposable
{
    /// <summary>ホバー用サムネイルの保持数。超えたら古い順に捨てる（メモリー上限）。</summary>
    public const int HoverCacheLimit = 96;

    /// <summary>1 枚ずつ取るときの先回り最大数。</summary>
    public const int PrefetchMax = 12;

    /// <summary>バッチでまとめて取れるときの先回り最大数（表示範囲 1 画面分）。</summary>
    public const int PrefetchBatchMax = 40;

    /// <summary>ホバー吹き出しのサムネイル幅（ピクセル指定）。</summary>
    public const int HoverPixelWidth = 128;

    /// <summary>一覧カードのサムネイル幅。</summary>
    public const int ClipPixelWidth = 96;

    /// <summary>波形のバケット数。</summary>
    public const int WaveformBuckets = 1600;

    private readonly IThumbnailService _thumbnails;
    private readonly IThumbnailBatchService? _batch;
    private readonly IWaveformService _waveform;
    private readonly IUiDispatcher _ui;
    private readonly IThumbnailTarget _target;

    private readonly Dictionary<long, ThumbnailResult> _cache = new();
    private readonly Queue<long> _order = new();

    private CancellationTokenSource? _prefetchCts;
    private CancellationTokenSource? _bandCts;
    private long _prefetchAnchorPts = -1;
    private int _generation;
    private int _bandGeneration;
    private bool _disposed;

    private long _cacheHits;
    private long _cacheMisses;
    private long _prefetched;

    public ThumbnailCoordinator(
        IThumbnailService thumbnails,
        IThumbnailBatchService? batch,
        IWaveformService waveform,
        IUiDispatcher ui,
        IThumbnailTarget target)
    {
        _thumbnails = thumbnails ?? throw new ArgumentNullException(nameof(thumbnails));
        _batch = batch;
        _waveform = waveform ?? throw new ArgumentNullException(nameof(waveform));
        _ui = ui ?? throw new ArgumentNullException(nameof(ui));
        _target = target ?? throw new ArgumentNullException(nameof(target));
    }

    /// <summary>ホバーのキャッシュヒット回数（実測用）。</summary>
    public long CacheHits => Interlocked.Read(ref _cacheHits);

    /// <summary>ホバーのキャッシュミス回数（実測用）。</summary>
    public long CacheMisses => Interlocked.Read(ref _cacheMisses);

    /// <summary>先回り取得した枚数（実測用）。</summary>
    public long PrefetchedCount => Interlocked.Read(ref _prefetched);

    /// <summary>キャッシュしている枚数（実測用）。</summary>
    public int CachedCount => _cache.Count;

    /// <summary>いまのホバー世代（古い応答の破棄に使う）。</summary>
    public int Generation => Volatile.Read(ref _generation);

    /// <summary>いまの帯の世代（古い応答の破棄に使う）。</summary>
    public int BandGeneration => Volatile.Read(ref _bandGeneration);

    /// <summary>キャッシュ済みなら同期的に返す（帯はキャッシュヒットで即表示する）。</summary>
    public bool TryGetCached(long boundaryPts, out ThumbnailResult result) => _cache.TryGetValue(boundaryPts, out result!);

    /// <summary>
    /// タイムラインの帯に出す画像を、可視範囲の安全境界についてまとめて要求する。
    /// スクロール・ズームのたびに世代を進め、古い要求はキャンセルする（古い応答は捨てる）。
    /// 取得は低優先度（少し待ってから 1 回のバッチ／逐次）で行い、結果は UI スレッドへ渡す。
    /// </summary>
    public void RequestBand(IReadOnlyList<long> boundaryPts)
    {
        if (_disposed) return;
        if (_target.SourcePath is null || _target.IsDisposed) return;

        var generation = Interlocked.Increment(ref _bandGeneration);
        _bandCts?.Cancel();
        _bandCts?.Dispose();
        var cts = new CancellationTokenSource();
        _bandCts = cts;
        _ = LoadBandAsync(boundaryPts, generation, cts.Token);
    }

    private async Task LoadBandAsync(IReadOnlyList<long> boundaryPts, int generation, CancellationToken cancellationToken)
    {
        if (_target.SourcePath is not { } sourcePath) return;

        // キャッシュにある分は同期的に使える（呼び出し側が TryGetCached で先に表示している）。
        var missing = new List<long>(boundaryPts.Count);
        foreach (var pts in boundaryPts)
        {
            if (!_cache.ContainsKey(pts)) missing.Add(pts);
        }
        if (missing.Count == 0) return;

        try
        {
            // スクロール・ズームの直後に走らないよう少し待つ（低優先度）。
            await Task.Delay(30, cancellationToken).ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);
            if (generation != BandGeneration || cancellationToken.IsCancellationRequested) return;

            if (_batch is { } batch)
            {
                var requests = new List<ThumbnailRequest>(missing.Count);
                foreach (var pts in missing) requests.Add(new ThumbnailRequest(sourcePath, pts, _target.VideoTimeBase, HoverPixelWidth));

                var items = await batch.BatchAsync(requests, null, cancellationToken).ConfigureAwait(true);
                await EnsureUiThreadAsync().ConfigureAwait(false);
                if (generation != BandGeneration || cancellationToken.IsCancellationRequested || _disposed) return;

                foreach (var item in items)
                {
                    if (item.Result.IsEmpty) continue;
                    Store(item.Request.VideoPts, item.Result);
                    _target.ApplyBandThumbnail(item.Request.VideoPts, item.Result);
                }
                return;
            }

            foreach (var pts in missing)
            {
                var thumb = await _thumbnails
                    .GetAsync(new ThumbnailRequest(sourcePath, pts, _target.VideoTimeBase, HoverPixelWidth), cancellationToken)
                    .ConfigureAwait(true);
                await EnsureUiThreadAsync().ConfigureAwait(false);
                if (generation != BandGeneration || cancellationToken.IsCancellationRequested || _disposed) return;
                if (thumb.IsEmpty) continue;
                Store(pts, thumb);
                _target.ApplyBandThumbnail(pts, thumb);
            }
        }
        catch (OperationCanceledException)
        {
            // スクロール・ズームで作り直された。
        }
        catch (Exception)
        {
            // 帯の画像が無くても編集は続けられる。
        }
    }

    private void CancelBand()
    {
        _bandCts?.Cancel();
        _bandCts?.Dispose();
        _bandCts = null;
    }

    /// <summary>
    /// 元動画を開き直したとき。先回り取得をキャンセルし、キャッシュと世代を捨てる。
    /// </summary>
    public void Reset()
    {
        CancelPrefetch();
        CancelBand();
        Interlocked.Increment(ref _bandGeneration);
        _cache.Clear();
        _order.Clear();
        _prefetchAnchorPts = -1;
        Interlocked.Increment(ref _generation);
    }

    /// <summary>
    /// ポインター位置のサムネイルを出す。世代を進め、近くの先回り取得も予約する。
    /// </summary>
    public void ShowHover(long boundaryPts)
    {
        var generation = Interlocked.Increment(ref _generation);
        SchedulePrefetch(boundaryPts);
        _ = LoadHoverThumbnailAsync(boundaryPts, generation);
    }

    /// <summary>ホバーを消した。古い応答は捨てる。</summary>
    public void HideHover() => Interlocked.Increment(ref _generation);

    /// <summary>
    /// 見えている範囲の安全境界サムネイルを先回りして作る（ui-spec §5・§13 のホバー 100ms 目標）。
    /// anchor を渡すとその位置の近く（ホバー中）、渡さないと再生位置の近く（表示窓が変わったとき）を作る。
    /// </summary>
    public void SchedulePrefetch(long? anchorPts = null)
    {
        if (_disposed) return;
        if (_target.SourcePath is null || _target.IsDisposed) return;

        if (anchorPts is { } anchor)
        {
            // ホバー中: 直前の基準から大きく飛んだときだけ作り直す（細かい移動で何度も作り直さない）。
            if (_prefetchAnchorPts >= 0 && Math.Abs(anchor - _prefetchAnchorPts) < _target.FrameDuration * 40) return;
            _prefetchAnchorPts = anchor;
        }
        else
        {
            _prefetchAnchorPts = -1;
        }

        _prefetchCts?.Cancel();
        _prefetchCts?.Dispose();
        var cts = new CancellationTokenSource();
        _prefetchCts = cts;
        _ = PrefetchAsync(cts.Token, anchorPts);
    }

    /// <summary>
    /// 低優先度の追加読み込み（波形 → 一覧カードの先頭/末尾サムネイル）。
    /// 編集操作を待たせない（ui-spec §0-6）。
    /// </summary>
    public async Task LoadExtrasAsync(CancellationToken cancellationToken)
    {
        if (_disposed) return;
        if (_target.SourcePath is not { } sourcePath) return;

        try
        {
            var waveform = await _waveform.GetAsync(sourcePath, WaveformBuckets, cancellationToken).ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);
            if (_disposed || cancellationToken.IsCancellationRequested) return;
            _target.ApplyWaveform(waveform);
        }
        catch (OperationCanceledException)
        {
            return;
        }
        catch (Exception)
        {
            // 波形が無くても編集できる。
        }

        try
        {
            await LoadClipThumbnailsAsync(cancellationToken).ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);
        }
        catch (OperationCanceledException)
        {
            // 読み込みの切り替えで中断する。
        }
        catch (Exception)
        {
            // サムネイルが無くても編集できる。
        }
    }

    /// <summary>
    /// 一覧カードの「最初に残るフレーム」「最後に残るフレーム」（ui-spec §4.4）。
    /// 最後に残るフレームは終了境界の 1 フレーム手前を使う。
    /// </summary>
    private async Task LoadClipThumbnailsAsync(CancellationToken cancellationToken)
    {
        if (_target.SourcePath is not { } sourcePath) return;
        var timeBase = _target.VideoTimeBase;
        foreach (var slot in _target.CaptureClipSlots())
        {
            cancellationToken.ThrowIfCancellationRequested();

            var startThumb = await _thumbnails
                .GetAsync(new ThumbnailRequest(sourcePath, slot.StartPts, timeBase, ClipPixelWidth), cancellationToken)
                .ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);
            if (_disposed || cancellationToken.IsCancellationRequested) return;

            var endThumb = await _thumbnails
                .GetAsync(new ThumbnailRequest(sourcePath, slot.EndPts, timeBase, ClipPixelWidth), cancellationToken)
                .ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);
            if (_disposed || cancellationToken.IsCancellationRequested) return;

            if (!startThumb.IsEmpty) slot.ApplyStart(startThumb);
            if (!endThumb.IsEmpty) slot.ApplyEnd(endThumb);
        }
    }

    /// <summary>
    /// ホバー位置のサムネイル。キャッシュに無ければ 1 枚だけ要求する。
    /// 世代が変わっていたら（ポインターが動いた・切替えた）適用しない。
    /// </summary>
    private async Task LoadHoverThumbnailAsync(long boundaryPts, int generation)
    {
        if (_disposed) return;
        if (_target.SourcePath is not { } sourcePath) return;

        if (_cache.TryGetValue(boundaryPts, out var cached))
        {
            Interlocked.Increment(ref _cacheHits);
            if (generation == Generation) _target.ApplyHoverThumbnail(cached);
            return;
        }

        Interlocked.Increment(ref _cacheMisses);
        try
        {
            var thumb = await _thumbnails
                .GetAsync(new ThumbnailRequest(sourcePath, boundaryPts, _target.VideoTimeBase, HoverPixelWidth))
                .ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);
            if (_disposed || thumb.IsEmpty) return;
            Store(boundaryPts, thumb);
            if (generation == Generation) _target.ApplyHoverThumbnail(thumb);
        }
        catch (Exception)
        {
            // ホバーのサムネイルが無くても時刻は表示する。
        }
    }

    /// <summary>キャッシュへ入れる。上限を超えたら古い順に捨てる。</summary>
    private void Store(long boundaryPts, ThumbnailResult result)
    {
        if (!_cache.ContainsKey(boundaryPts)) _order.Enqueue(boundaryPts);
        _cache[boundaryPts] = result;
        while (_cache.Count > HoverCacheLimit && _order.Count > 0)
        {
            var oldest = _order.Dequeue();
            if (oldest != boundaryPts) _cache.Remove(oldest);
        }
    }

    private async Task PrefetchAsync(CancellationToken cancellationToken, long? anchorPts)
    {
        if (_target.SourcePath is not { } sourcePath) return;

        // バッチ実装がある環境では多めに（表示範囲 1 画面分）先回りする。
        var max = _batch is not null ? PrefetchBatchMax : PrefetchMax;
        var targets = _target.BoundariesNear(anchorPts ?? _target.PlayheadPts, max);
        if (targets.Count == 0) return;

        try
        {
            await Task.Delay(anchorPts is null ? 60 : 20, cancellationToken).ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);

            if (_batch is { } batch)
            {
                var requests = new List<ThumbnailRequest>(targets.Count);
                foreach (var pts in targets)
                {
                    if (_cache.ContainsKey(pts)) continue;
                    requests.Add(new ThumbnailRequest(sourcePath, pts, _target.VideoTimeBase, HoverPixelWidth));
                }
                if (requests.Count == 0) return;

                var items = await batch.BatchAsync(requests, null, cancellationToken).ConfigureAwait(true);
                await EnsureUiThreadAsync().ConfigureAwait(false);
                if (cancellationToken.IsCancellationRequested || _disposed) return;
                foreach (var item in items)
                {
                    if (item.Result.IsEmpty) continue;
                    Store(item.Request.VideoPts, item.Result);
                    Interlocked.Increment(ref _prefetched);
                }
                return;
            }

            foreach (var pts in targets)
            {
                cancellationToken.ThrowIfCancellationRequested();
                if (_cache.ContainsKey(pts)) continue;

                var thumb = await _thumbnails
                    .GetAsync(new ThumbnailRequest(sourcePath, pts, _target.VideoTimeBase, HoverPixelWidth), cancellationToken)
                    .ConfigureAwait(true);
                await EnsureUiThreadAsync().ConfigureAwait(false);
                if (cancellationToken.IsCancellationRequested || _disposed) return;
                if (thumb.IsEmpty) continue;
                Store(pts, thumb);
                Interlocked.Increment(ref _prefetched);
            }
        }
        catch (OperationCanceledException)
        {
            // 表示窓が変わったら中断する。
        }
        catch (Exception)
        {
            // 先回り取得に失敗しても編集は続けられる。
        }
    }

    private void CancelPrefetch()
    {
        _prefetchCts?.Cancel();
        _prefetchCts?.Dispose();
        _prefetchCts = null;
    }

    private Task EnsureUiThreadAsync()
    {
        if (_ui.IsOnUiThread) return Task.CompletedTask;
        var completion = new TaskCompletionSource<object?>(TaskCreationOptions.RunContinuationsAsynchronously);
        _ui.Post(() => completion.TrySetResult(null));
        return completion.Task;
    }

    public void Dispose()
    {
        if (_disposed) return;
        _disposed = true;
        CancelPrefetch();
        CancelBand();
        _cache.Clear();
        _order.Clear();
    }
}
