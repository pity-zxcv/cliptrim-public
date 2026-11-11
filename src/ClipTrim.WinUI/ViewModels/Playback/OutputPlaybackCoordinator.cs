using ClipTrim.Core.Abstractions;
using ClipTrim.WinUI.Hosting;

namespace ClipTrim.WinUI.ViewModels.Playback;

/// <summary>
/// 出力の確認再生が必要とする ViewModel 側の口。
/// 実装（MainViewModel）は画面の状態更新を UI スレッドで行う。
/// </summary>
public interface IOutputPlaybackTarget
{
    /// <summary>いま開いている元動画のパス。null のときは出力再生を始めない。</summary>
    string? SourcePath { get; }

    /// <summary>元動画の編集位置（戻す先）。</summary>
    long PlayheadPts { get; }

    /// <summary>元動画を再生中か（戻すときに一時停止の状態を合わせる）。</summary>
    bool IsPlaying { get; }

    bool IsDisposed { get; }

    /// <summary>出力ファイルが実在するか（ui-spec §9 の再確認）。</summary>
    bool OutputFileExists(string path);

    /// <summary>復元後の編集位置を画面へ反映する（UI スレッド）。</summary>
    void SetPlayheadPts(long pts);

    /// <summary>IsPlayingOutput / OutputPlaybackText / CanRequestDelete の変更通知（UI スレッド）。</summary>
    void NotifyOutputStateChanged();

    /// <summary>境界確認再生の段階を戻す（出力再生へ切り替えるため）。</summary>
    void ResetBoundaryCheck();

    /// <summary>コマンドの実行可否を作り直す。</summary>
    void UpdateCommandStates();

    void NotifyResult(string message);

    void NotifyProblem(string title, string? detail = null);
}

/// <summary>
/// 保存結果の「再生」で実際の出力ファイルを開く担当（ui-spec §5）。MainViewModel から切り出した。
///
/// 契約:
/// 1. 出力が見つからない・開けないときは「保存したクリップを再確認してください」を通知帯に出し、
///    元動画の削除を止める（<see cref="CheckFailed"/>。ui-spec §9）。
/// 2. 開く前の元動画と位置を覚えておき、再生終了（Paused）・「元動画に戻る」で元動画と位置へ戻す。
/// 3. 画面の更新は UI スレッドで行う（await の後は IUiDispatcher 経由）。
/// 4. 元動画を開き直したときは <see cref="Reset"/> で状態を捨てる。
/// </summary>
public sealed class OutputPlaybackCoordinator : IDisposable
{
    private readonly IPlaybackController _playback;
    private readonly IUiDispatcher _ui;
    private readonly IOutputPlaybackTarget _target;

    private OutputPlaybackSnapshot? _snapshot;
    private string _text = string.Empty;
    private bool _disposed;

    public OutputPlaybackCoordinator(IPlaybackController playback, IUiDispatcher ui, IOutputPlaybackTarget target)
    {
        _playback = playback ?? throw new ArgumentNullException(nameof(playback));
        _ui = ui ?? throw new ArgumentNullException(nameof(ui));
        _target = target ?? throw new ArgumentNullException(nameof(target));
    }

    /// <summary>出力を再生中か。</summary>
    public bool IsPlayingOutput => _snapshot is not null;

    /// <summary>再生中の出力名（画面表示用）。</summary>
    public string Text => _text;

    /// <summary>出力が見つからない・変わっていた（元動画の削除を止める）。</summary>
    public bool CheckFailed { get; private set; }

    /// <summary>状態が変わった（VM はプロパティ変更通知に変換する）。</summary>
    public event EventHandler? Changed;

    /// <summary>元動画を開き直したとき。古い出力の状態を捨てる。</summary>
    public void Reset()
    {
        _snapshot = null;
        _text = string.Empty;
        CheckFailed = false;
        RaiseChanged();
    }

    /// <summary>
    /// 保存結果の「再生」。出力ファイルを開く（元動画の区間再生で代用しない）。
    /// </summary>
    public void Play(ExportClipResult? result)
    {
        if (_disposed) return;
        if (result is null || !result.Succeeded)
        {
            _target.NotifyResult("このクリップの出力はありません");
            return;
        }
        if (!_target.OutputFileExists(result.OutputPath))
        {
            MarkCheckFailed("出力が見つかりません: " + result.OutputPath);
            return;
        }

        CheckFailed = false;
        _target.NotifyOutputStateChanged();
        _target.UpdateCommandStates();
        _ = PlayCoreAsync(result);
    }

    private async Task PlayCoreAsync(ExportClipResult result)
    {
        if (_target.SourcePath is not { } sourcePath || _target.IsDisposed) return;

        var snapshot = new OutputPlaybackSnapshot(sourcePath, _target.PlayheadPts, _target.IsPlaying);
        _target.ResetBoundaryCheck();
        _text = "出力を再生中: " + Path.GetFileName(result.OutputPath);
        RaiseChanged();

        try
        {
            await _playback.LoadAsync(result.OutputPath, 0, paused: false).ConfigureAwait(false);
            await EnsureUiThreadAsync().ConfigureAwait(false);
            if (_disposed) return;
            _snapshot = snapshot;
            _target.NotifyOutputStateChanged();
            _target.UpdateCommandStates();
            _target.NotifyResult("出力を再生します（" + Path.GetFileName(result.OutputPath) + "）");
        }
        catch (Exception ex)
        {
            await EnsureUiThreadAsync().ConfigureAwait(false);
            if (_disposed) return;
            MarkCheckFailed(ex.Message);
        }
    }

    /// <summary>出力の確認再生をやめて、元動画の編集位置へ戻る（ui-spec §5）。</summary>
    public async Task RestoreAsync()
    {
        if (_disposed) return;
        var snapshot = _snapshot;
        if (snapshot is null) return;

        _snapshot = null;
        _text = string.Empty;
        _target.NotifyOutputStateChanged();
        _target.UpdateCommandStates();

        try
        {
            await _playback.LoadAsync(snapshot.Path, snapshot.PlayheadPts, paused: !_target.IsPlaying).ConfigureAwait(false);
            await EnsureUiThreadAsync().ConfigureAwait(false);
            if (_disposed) return;
            _target.SetPlayheadPts(snapshot.PlayheadPts);
            _target.NotifyResult("元動画の編集位置へ戻りました");
        }
        catch (Exception ex)
        {
            await EnsureUiThreadAsync().ConfigureAwait(false);
            if (_disposed) return;
            _target.NotifyProblem("元動画へ戻れませんでした", ex.Message);
        }
    }

    /// <summary>
    /// 再生状態の変化を受け取る。出力を再生していて止まったら元動画へ戻す。
    /// </summary>
    public void HandlePlaybackState(PlaybackState state)
    {
        if (_disposed) return;
        if (_snapshot is not null && state == PlaybackState.Paused) _ = RestoreAsync();
    }

    /// <summary>出力が見つからない・変わっていた。削除を止めて知らせる（ui-spec §9）。</summary>
    private void MarkCheckFailed(string detail)
    {
        CheckFailed = true;
        _target.NotifyProblem("保存したクリップを再確認してください", detail);
        _target.NotifyOutputStateChanged();
        _target.UpdateCommandStates();
    }

    private Task EnsureUiThreadAsync()
    {
        if (_ui.IsOnUiThread) return Task.CompletedTask;
        var completion = new TaskCompletionSource<object?>(TaskCreationOptions.RunContinuationsAsynchronously);
        _ui.Post(() => completion.TrySetResult(null));
        return completion.Task;
    }

    private void RaiseChanged() => Changed?.Invoke(this, EventArgs.Empty);

    public void Dispose() => _disposed = true;

    /// <summary>出力の確認再生を始める前の状態（戻す先）。</summary>
    private sealed record OutputPlaybackSnapshot(string Path, long PlayheadPts, bool WasPlaying);
}
