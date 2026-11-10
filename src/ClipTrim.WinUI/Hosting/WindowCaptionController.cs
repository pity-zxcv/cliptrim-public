using ClipTrim.Core.Abstractions;

namespace ClipTrim.WinUI.Hosting;

/// <summary>
/// 自前キャプション（ヘッダ）の操作をまとめた薄い層。
/// 実際のウィンドウ操作は <see cref="IWindowChromeHost"/>（Desktop）へ委譲し、UI はここだけを見る。
/// WinUI の型に依存しないので、ヘッドレスで「どの操作が何回呼ばれたか」を検証できる。
/// </summary>
public sealed class WindowCaptionController
{
    private IWindowChromeHost? _host;

    /// <summary>ホストが接続されているか。未接続のときの操作は何もしない（落ちない）。</summary>
    public bool IsAttached => _host is not null;

    /// <summary>最大化中か。ヘッダの角丸と最大化ボタンの表示に使う。</summary>
    public bool IsMaximized { get; private set; }

    /// <summary>最大化状態が変わった（UI はアイコンと角丸を更新する）。</summary>
    public event EventHandler? Changed;

    public void Attach(IWindowChromeHost host)
    {
        ArgumentNullException.ThrowIfNull(host);
        if (ReferenceEquals(_host, host)) return;

        Detach();
        _host = host;
        IsMaximized = host.IsMaximized;
        host.StateChanged += OnStateChanged;
        RaiseChanged();
    }

    public void Detach()
    {
        if (_host is null) return;
        _host.StateChanged -= OnStateChanged;
        _host = null;
    }

    public void Minimize() => _host?.Minimize();

    public void ToggleMaximize() => _host?.ToggleMaximize();

    public void Close() => _host?.Close();

    /// <summary>
    /// ヘッダの空白部分を左ボタンで押したときだけドラッグ移動を始める。
    /// ボタン・入力欄など（<paramref name="isInteractiveControl"/> が true）の上では開始しない。
    /// </summary>
    public bool TryBeginDrag(bool isLeftButton, bool isInteractiveControl)
    {
        if (_host is null || !isLeftButton || isInteractiveControl) return false;
        _host.BeginDragMove();
        return true;
    }

    /// <summary>ヘッダのダブルタップで最大化/元に戻す。ボタン等の上では何もしない。</summary>
    public bool TryToggleMaximizeOnDoubleTap(bool isInteractiveControl)
    {
        if (_host is null || isInteractiveControl) return false;
        _host.ToggleMaximize();
        return true;
    }

    private void OnStateChanged(object? sender, WindowChromeState state)
    {
        if (IsMaximized == state.IsMaximized) return;
        IsMaximized = state.IsMaximized;
        RaiseChanged();
    }

    private void RaiseChanged() => Changed?.Invoke(this, EventArgs.Empty);
}
