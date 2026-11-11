using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.WinUI.Hosting;

namespace ClipTrim.WinUI.ViewModels.Session;

/// <summary>
/// セッションの保存・復元が必要とする ViewModel 側の口。
/// 実装（MainViewModel）は、状態の読み取りと適用を UI スレッドでのみ行う。
/// </summary>
public interface ISessionStateTarget
{
    /// <summary>現在の編集状態を組み立てる（UI スレッドでのみ呼ばれる）。保存対象が無ければ null。</summary>
    EditingSessionState? CaptureSessionState();

    /// <summary>保存された状態を画面へ適用する（UI スレッドでのみ呼ばれる）。</summary>
    Task ApplySessionAsync(EditingSessionState state, CancellationToken cancellationToken);

    /// <summary>いま開いている元動画の識別情報。null のときは復元しない。</summary>
    SourceIdentity? CurrentSourceIdentity { get; }
}

/// <summary>
/// 編集セッションの自動保存・復元（ui-spec §11）をまとめた担当。MainViewModel から切り出した第 1 段。
///
/// 契約:
/// 1. UI スレッド: 状態の読み取り（<see cref="ISessionStateTarget.CaptureSessionState"/>）と復元の適用
///    （<see cref="ISessionStateTarget.ApplySessionAsync"/>）は UI スレッドでのみ行う。保存の I/O は
///    ConfigureAwait(false) で待ってよいが、完了後に画面を触る処理は IUiDispatcher 経由にする。
/// 2. キャンセル: 録画の切替・開き直しでは <see cref="CancelInFlight"/> を先に呼び、それ以前に始まった
///    保存・復元の結果を捨てる（世代番号 + CTS）。古い状態を新しいソースへ書き込まない。
/// 3. flush 順序: 切替時は「キャンセル → 現状態を 1 回 flush → 新しいソースを開く」の順。
/// 4. 復元は、保存された識別情報が現在の元動画と内容同一（<see cref="SourceIdentity.SameContentAs"/>）の
///    ときだけ適用する。判定できない（指紋が未計算・空）場合は復元しない。
/// 5. 保存の失敗で操作は止めない（次回の保存で上書きされるだけ）。
/// </summary>
public sealed class EditingSessionCoordinator : IDisposable
{
    /// <summary>自動保存のデバウンス（ui-spec §11 の 500ms）。</summary>
    public const int DebounceMilliseconds = 500;

    private readonly ISessionStore _store;
    private readonly IUiDispatcher _ui;
    private readonly ISessionStateTarget _target;
    private readonly ITimer? _timer;
    private readonly object _gate = new();

    private CancellationTokenSource? _generationCts = new();
    private CancellationTokenSource? _restoreCts;
    private long _generation;
    private bool _disposed;

    public EditingSessionCoordinator(ISessionStore store, IUiDispatcher ui, TimeProvider time, ISessionStateTarget target)
    {
        _store = store ?? throw new ArgumentNullException(nameof(store));
        _ui = ui ?? throw new ArgumentNullException(nameof(ui));
        _target = target ?? throw new ArgumentNullException(nameof(target));

        // タイマーはスレッドプールで発火する。状態の読み取りは UI スレッドへ移送してから行う。
        _timer = time?.CreateTimer(_ => _ui.Post(() => _ = SaveAsync()), null, Timeout.InfiniteTimeSpan, Timeout.InfiniteTimeSpan);
    }

    /// <summary>保存・復元の世代番号。<see cref="CancelInFlight"/> で進む。</summary>
    public long Generation => Interlocked.Read(ref _generation);

    /// <summary>保存した回数（実測用）。</summary>
    public int SavedCount { get; private set; }

    /// <summary>復元を適用した回数（実測用）。</summary>
    public int RestoredCount { get; private set; }

    /// <summary>キャンセルした回数（実測用）。</summary>
    public int CancelledCount { get; private set; }

    /// <summary>編集が確定した。500ms 後に 1 回だけ保存する（連続した編集はまとまる）。</summary>
    public void ScheduleAutosave()
    {
        if (_disposed) return;
        _timer?.Change(TimeSpan.FromMilliseconds(DebounceMilliseconds), Timeout.InfiniteTimeSpan);
    }

    /// <summary>
    /// 進行中の自動保存・復元を捨てる（世代を進める）。録画の切替・開き直しの直前に呼ぶ。
    /// </summary>
    public void CancelInFlight()
    {
        if (_disposed) return;

        Interlocked.Increment(ref _generation);
        _timer?.Change(Timeout.InfiniteTimeSpan, Timeout.InfiniteTimeSpan);

        CancellationTokenSource? previous;
        lock (_gate)
        {
            previous = _generationCts;
            _generationCts = new CancellationTokenSource();
            _restoreCts?.Cancel();
            _restoreCts?.Dispose();
            _restoreCts = null;
        }
        previous?.Cancel();
        previous?.Dispose();
        CancelledCount++;
    }

    /// <summary>タイマーからの保存。UI スレッドへ移送してから状態を読む。</summary>
    public async Task SaveAsync()
    {
        if (_disposed) return;
        if (!_ui.IsOnUiThread)
        {
            _ui.Post(() => _ = SaveAsync());
            return;
        }

        var generation = Generation;
        var state = _target.CaptureSessionState();
        if (state is null) return;

        CancellationToken token;
        lock (_gate) token = _generationCts?.Token ?? CancellationToken.None;
        if (token.IsCancellationRequested || generation != Generation) return;

        try
        {
            await _store.SaveAsync(state, token).ConfigureAwait(false);
        }
        catch (OperationCanceledException)
        {
            // 切替でキャンセルされた。古い状態は書かない。
            return;
        }
        catch (Exception)
        {
            // 自動保存の失敗で操作は止めない。
            return;
        }

        if (generation == Generation) SavedCount++;
    }

    /// <summary>
    /// 切替前の即時 flush。先にキャンセルし、いまの状態を 1 回だけ書く。
    /// 戻り値は「1 回書いたか」。
    /// </summary>
    public async Task<bool> FlushAsync()
    {
        if (_disposed) return false;
        if (!_ui.IsOnUiThread)
        {
            var completion = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
            _ui.Post(() => _ = FlushToCompletionAsync(completion));
            return await completion.Task.ConfigureAwait(false);
        }
        return await FlushCoreAsync().ConfigureAwait(false);
    }

    private async Task FlushToCompletionAsync(TaskCompletionSource<bool> completion)
    {
        try { completion.TrySetResult(await FlushCoreAsync().ConfigureAwait(false)); }
        catch (Exception) { completion.TrySetResult(false); }
    }

    private async Task<bool> FlushCoreAsync()
    {
        // 順序: キャンセル → 現状態を 1 回 flush。
        CancelInFlight();
        var generation = Generation;
        var state = _target.CaptureSessionState();
        if (state is null) return false;

        try
        {
            await _store.SaveAsync(state).ConfigureAwait(false);
        }
        catch (Exception)
        {
            return false;
        }

        if (generation != Generation) return false;
        SavedCount++;
        return true;
    }

    /// <summary>終了時の最終保存（同期）。デバウンス待ちの編集を確実に残す。</summary>
    public bool FlushNow()
    {
        if (_disposed) return false;
        var state = _target.CaptureSessionState();
        if (state is null) return false;

        try
        {
            _store.SaveNow(state);
        }
        catch (Exception)
        {
            // 終了時の保存失敗は致命ではない。
            return false;
        }
        SavedCount++;
        return true;
    }

    /// <summary>
    /// セッションの復元。保存された識別情報が現在の元動画と内容同一のときだけ適用する。
    /// 戻り値は「適用したか」。
    /// </summary>
    public async Task<bool> RestoreAsync(CancellationToken cancellationToken = default)
    {
        if (_disposed) return false;
        if (_target.CurrentSourceIdentity is not { } identity) return false;
        if (string.IsNullOrEmpty(identity.CanonicalPath)) return false;

        var generation = Generation;
        CancellationTokenSource cts;
        lock (_gate)
        {
            _restoreCts?.Dispose();
            _restoreCts = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
            cts = _restoreCts;
        }

        try
        {
            var state = await _store.TryLoadAsync(identity.CanonicalPath, cts.Token).ConfigureAwait(false);
            await EnsureUiThreadAsync().ConfigureAwait(false);
            if (state is null || cts.IsCancellationRequested || generation != Generation) return false;

            // 内容が同一と確認できた場合だけ復元する（判定できないときは復元しない）。
            if (!state.Source.SameContentAs(identity)) return false;

            await _target.ApplySessionAsync(state, cts.Token).ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);
            if (cts.IsCancellationRequested || generation != Generation) return false;

            RestoredCount++;
            return true;
        }
        catch (OperationCanceledException)
        {
            return false;
        }
        catch (Exception)
        {
            // 壊れたセッション・読み込み失敗は無視して既定状態で開く。
            return false;
        }
    }

    /// <summary>セッション書き込み用の 1 回分の状態。他用途（最近使った動画の記録）にも使う。</summary>
    public EditingSessionState? CaptureState() => _ui.IsOnUiThread ? _target.CaptureSessionState() : null;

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

        _timer?.Dispose();
        CancellationTokenSource? generation;
        CancellationTokenSource? restore;
        lock (_gate)
        {
            generation = _generationCts;
            _generationCts = null;
            restore = _restoreCts;
            _restoreCts = null;
        }
        restore?.Cancel();
        restore?.Dispose();
        generation?.Cancel();
        generation?.Dispose();
    }
}
