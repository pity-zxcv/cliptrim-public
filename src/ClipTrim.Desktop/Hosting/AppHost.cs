using ClipTrim.Core.Abstractions;
using ClipTrim.Desktop.Interop;
using ClipTrim.Desktop.Services;
using ClipTrim.Media.Index;
using ClipTrim.Media.Playback;
using ClipTrim.Media.Probe;
using ClipTrim.Media.Tools;
using ClipTrim.WinUI.Services;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;

namespace ClipTrim.Desktop.Hosting;

/// <summary>
/// アプリの合成ルート。どの実装を画面へ差し込むかをここに集約する（technical-spec §3）。
/// 実サービスが未提供の段階では UI 側の Fake を使い、画面だけで起動できる状態を保つ。
/// </summary>
internal sealed class AppHost
{
    private MainWindow? _window;
    private MpvPlaybackController? _playback;
    private IFileDialogService? _fileDialogs;

    public UiServices Services { get; private set; } = UiServices.CreateFake();

    public MediaToolLocator Tools { get; } = MediaToolLocator.CreateDefault();

    /// <summary>OS のファイル/フォルダー選択。UiServices へ接続できるようになったら MainView から使う。</summary>
    public IFileDialogService? FileDialogs => _fileDialogs;

    /// <summary>実素材を扱うサービスを組み、MainView を生成して返す。</summary>
    public FrameworkElement CreateView(MainWindow window, DispatcherQueue dispatcherQueue)
    {
        _window = window;

        var probe = new FfprobeProbe(Tools);
        var indexer = new FfprobePacketIndexer(Tools);
        var playback = new MpvPlaybackController(locator: Tools);
        _playback = playback;

        var defaults = UiServices.CreateFake();
        var fileDialogs = new ShellFileDialogService(
            () => window.Handle,
            visible => window.SetPreviewVisible(visible),
            PauseForDialogAsync,
            ResumeAfterDialogAsync);

        Services = defaults with
        {
            Probe = probe,
            Indexer = indexer,
            Playback = playback,
            Dispatcher = new DispatcherQueueUiDispatcher(dispatcherQueue),
        };
        _fileDialogs = fileDialogs;

        var viewType = Type.GetType("ClipTrim.WinUI.MainView, ClipTrim.WinUI", throwOnError: false);
        if (viewType is null)
        {
            throw new InvalidOperationException("ClipTrim.WinUI.MainView が見つかりません。");
        }

        var view = Activator.CreateInstance(viewType, Services)
            ?? throw new InvalidOperationException("MainView の生成に失敗しました。");

        if (view is IAppShellView shell)
        {
            shell.AttachPreviewSurface(window);
        }
        else
        {
            Log.Write("MainView は IAppShellView を実装していません。プレビューは固定矩形になります。");
        }

        if (view is not FrameworkElement element)
        {
            throw new InvalidOperationException("MainView が FrameworkElement ではありません。");
        }

        _ = LogToolVersionsAsync();
        return element;
    }

    /// <summary>ウィンドウの HWND ができた後に、映像 HWND を再生側へ渡す。</summary>
    public void AttachVideoHost()
    {
        if (_playback is null || _window is null) return;
        var handle = _window.VideoHostHandle;
        if (handle == IntPtr.Zero)
        {
            Log.Write("AttachVideoHost: 映像 HWND がありません");
            return;
        }

        _playback.AttachVideoHost(handle);
        Log.Write($"playback attached to video hwnd=0x{handle.ToInt64():X}");
    }

    public async Task<bool> PauseForDialogAsync()
    {
        if (_playback is null) return false;
        try
        {
            var wasPlaying = _playback.State == PlaybackState.Playing;
            if (wasPlaying) await _playback.PauseAsync().ConfigureAwait(true);
            return wasPlaying;
        }
        catch (Exception ex)
        {
            Log.Write("PauseForDialog failed: " + ex.Message);
            return false;
        }
    }

    public async Task ResumeAfterDialogAsync(bool wasPlaying)
    {
        if (_playback is null || !wasPlaying) return;
        try
        {
            await _playback.PlayAsync().ConfigureAwait(true);
        }
        catch (Exception ex)
        {
            Log.Write("ResumeAfterDialog failed: " + ex.Message);
        }
    }

    public async Task ShutdownAsync()
    {
        if (_playback is not null)
        {
            await _playback.DisposeAsync().ConfigureAwait(false);
            _playback = null;
        }
    }

    private async Task LogToolVersionsAsync()
    {
        try
        {
            var ffmpeg = await Tools.TryResolveAsync(MediaToolKind.Ffmpeg, default).ConfigureAwait(false);
            var ffprobe = await Tools.TryResolveAsync(MediaToolKind.Ffprobe, default).ConfigureAwait(false);
            var mpv = await Tools.TryResolveAsync(MediaToolKind.Mpv, default).ConfigureAwait(false);
            Log.Write($"tools: ffmpeg={ffmpeg?.Version ?? "none"} ffprobe={ffprobe?.Version ?? "none"} mpv={mpv?.Version ?? "none"}");
        }
        catch (Exception ex)
        {
            Log.Write("tool resolution failed: " + ex.Message);
        }
    }
}