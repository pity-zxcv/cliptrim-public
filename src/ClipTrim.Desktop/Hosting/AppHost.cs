using ClipTrim.Core.Abstractions;
using ClipTrim.Desktop.Interop;
using ClipTrim.Desktop.Services;
using ClipTrim.Media.Export;
using ClipTrim.Media.Imaging;
using ClipTrim.Media.Index;
using ClipTrim.Media.Library;
using ClipTrim.Media.Playback;
using ClipTrim.Media.Probe;
using ClipTrim.Media.Tools;
using ClipTrim.Storage;
using ClipTrim.WinUI.Services;
using ClipTrim.WinUI.Views;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;

namespace ClipTrim.Desktop.Hosting;

/// <summary>
/// アプリの合成ルート。どの実装を画面へ差し込むかをここに集約する（technical-spec §3）。
/// </summary>
internal sealed class AppHost
{
    private MainWindow? _window;
    private MpvPlaybackController? _playback;
    private MainView? _view;
    private IFileDialogService? _fileDialogs;
    private ClipTrimPaths? _paths;
    private CacheManager? _cache;

    public UiServices Services { get; private set; } = UiServices.CreateFake();

    public MediaToolLocator Tools { get; } = MediaToolLocator.CreateDefault();

    public IFileDialogService? FileDialogs => _fileDialogs;

    public MainView? View => _view;

    /// <summary>実素材を扱うサービスを組み、MainView を生成して返す。</summary>
    public FrameworkElement CreateView(MainWindow window, DispatcherQueue dispatcherQueue)
    {
        _window = window;

        // --- 解析・再生（Media） ---
        var probe = new FfprobeProbe(Tools);
        var indexer = new FfprobePacketIndexer(Tools);
        var playback = new MpvPlaybackController(locator: Tools);
        _playback = playback;

        // --- 保存先・記録（Storage） ---
        _paths = new ClipTrimPaths();
        _paths.EnsureDirectories();
        _cache = new CacheManager(_paths);
        var journal = new ExportJournal(_paths);
        var receipts = new OutputReceiptStore(_paths);

        // --- 保存と検証（Media/Export） ---
        var verifier = new OutputVerifier(Tools);
        var exporter = new LoggingExportService(new FfmpegExportService(Tools, verifier, new ExportTransactionFactory(journal), receipts));
        var strongVerification = new ReceiptVerificationService(new StrongVerificationService(verifier), receipts);
        var removal = new VerifiedSourceRemovalService(new SourceRemovalService(_paths), receipts);

        _fileDialogs = new ShellFileDialogService(
            () => window.Handle,
            visible => window.SetPreviewVisible(visible),
            PauseForDialogAsync,
            ResumeAfterDialogAsync);

        var defaults = UiServices.CreateFake();
        Services = defaults with
        {
            Probe = probe,
            Indexer = indexer,
            Playback = playback,
            Thumbnails = new FfmpegThumbnailService(Tools, _paths.CacheDirectory),
            Waveform = new FfmpegWaveformService(Tools),
            Recordings = new RecordingFolderService(),
            Export = exporter,
            Storage = new StorageInspector(journal),
            Session = new SessionStore(_paths),
            SourceDeletion = strongVerification,
            SourceRemoval = removal,
            Dispatcher = new DispatcherQueueUiDispatcher(dispatcherQueue),
            Dialogs = _fileDialogs,
        };

        _view = new MainView(Services);
        _view.AttachPreviewSurface(window);

        _ = LogToolVersionsAsync();
        _ = _cache.EnforceLimitAsync(CancellationToken.None);
        Log.Write("services: " + string.Join(", ", new[]
        {
            probe.GetType().Name, indexer.GetType().Name, playback.GetType().Name,
            exporter.GetType().Name, verifier.GetType().Name,
        }));
        return _view;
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

    /// <summary>起動時に開く動画（--open 指定時）。</summary>
    public async Task OpenAsync(string path)
    {
        if (_view is null) return;
        try
        {
            await _view.ViewModel.OpenAsync(path).ConfigureAwait(true);
            Log.Write("opened: " + path);
        }
        catch (Exception ex)
        {
            Log.WriteException("open failed", ex);
        }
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