using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Desktop.Interop;
using ClipTrim.Desktop.Diagnostics;
using ClipTrim.Desktop.Services;
using ClipTrim.Storage.Learning;
using ClipTrim.Media.Analysis;
using ClipTrim.Media.Export;
using ClipTrim.Media.Imaging;
using ClipTrim.Media.Index;
using ClipTrim.Media.Library;
using ClipTrim.Media.Playback;
using ClipTrim.Media.Probe;
using ClipTrim.Media.Tools;
using ClipTrim.Storage;
using ClipTrim.WinUI.Services;
using ClipTrim.WinUI.ViewModels;
using ClipTrim.WinUI.Views;
using System.Diagnostics;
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
    private readonly SourceFingerprintCache _fingerprints = new();
    private readonly SourceFileLeaseManager _sourceLease = new();
    private LearningTrainer? _learningTrainer;
    private LearningSignalCache? _learningSignals;
    private Stopwatch? _openWatch;
    private bool _firstFrameLogged;
    private bool _indexLogged;
    private bool _sawIndexing;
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

        // --- 保存先・記録（Storage） ---
        _paths = new ClipTrimPaths();
        _paths.EnsureDirectories();
        _cache = new CacheManager(_paths);
        // 設定の保存失敗（既定の保存先へ戻るだけ）を後から切り分けられるよう、ログへ流す。
        var settings = new AppSettingsStore(_paths) { Log = message => Log.Write(message) };

        // --- 解析・再生（Media） ---
        // 索引のディスクキャッシュ（technical-spec §5）。内容が同一のときだけ再利用する。
        var probe = new FfprobeProbe(Tools)
        {
            DiskCacheDirectory = _paths.CacheDirectory,
            CacheLog = message => Log.Write(message),
        };
        var indexer = new FfprobePacketIndexer(Tools, probe)
        {
            DiskCacheDirectory = _paths.CacheDirectory,
            CacheLog = message => Log.Write(message),
        };
        var playback = new MpvPlaybackController(locator: Tools);
        _playback = playback;
        var journal = new ExportJournal(_paths);
        var receipts = new OutputReceiptStore(_paths);

        // --- 保存と検証（Media/Export） ---
        var verifier = new OutputVerifier(Tools);

        // --- 学習の記録と提案（learning-plan §3・§4・§5.4）。学習データは learning/ の下にだけ書く（I7） ---
        // 学習の失敗で保存・削除を止めない（I5）。記録は保存が全成功したときだけ行う。
        var learningExamples = new LearningExampleStore(_paths);
        var learningFeatures = new FeatureStore(_paths);
        var modelStore = new ModelStore(_paths);
        // 基礎信号の抽出は提案と記録で 1 本だけ共有する（開いた直後のウォームアップを保存時に再利用。二重デコードなし）。
        // 提案側も学習時と同じ特徴（音声フレーム特徴を含む）で採点するため、同じ抽出器を使う。
        var learningSignals = new LearningSignalCache(new BaseSignalExtractor(new FfmpegAudioFeatureExtractor(Tools)));
        _learningSignals = learningSignals;
        var learningRecorder = new LearningRecorder(
            _paths,
            signals: null,
            (path, cancellationToken) => BuildIndexForLearningAsync(indexer, path, cancellationToken),
            learningSignals)
        {
            Log = message => Log.Write(message),
        };

        var exporter = new LearningExportService(
            new LoggingExportService(
                new FfmpegExportService(
                    Tools,
                    verifier,
                    new ExportTransactionFactory(journal),
                    receipts,
                    Path.Combine(_paths.CacheDirectory, "temp")),
                _fingerprints),
            learningRecorder)
        {
            Log = message => Log.Write(message),
        };
        // 学習済みモデルから提案を出す（learning-plan §5.4）。モデルが無ければ null を返すので、
        // 学習が溜まるまでは画面に提案は出ない（収集のみ。I5）。
        // 自動化レベルの上限と CV のしきい値は settings.json から読む（「提案まで」固定がここで効く）。
        var suggestionService = new LearningSuggestionService(
            learningExamples,
            learningFeatures,
            modelStore,
            new AppSettingsAutomationLevels(settings),
            learningSignals);
        // 保存のたびに全データで学習をやり直す（learning-plan §5.5）。増分学習はしない。
        // 学習はバックグラウンド 1 本で直列に走らせ、保存・編集は止めない（I5）。
        var learningTrainer = new LearningTrainer(learningExamples, learningFeatures, modelStore, suggestionService)
        {
            Log = message => Log.Write(message),
        };
        _learningTrainer = learningTrainer;
        learningRecorder.RetrainRequested += (_, _) =>
        {
            _ = learningTrainer.TrainOnceAsync(CancellationToken.None);
        };

        var strongVerification = new ReceiptVerificationService(new StrongVerificationService(verifier), receipts);
        var removal = new VerifiedSourceRemovalService(
            new SourceRemovalService(_paths),
            receipts,
            _sourceLease,
            // 削除の前に特徴量の書き込み完了を待つ（学習は fail-open。I5）。
            learningRecorder);
        var thumbnails = new FfmpegThumbnailService(Tools, _paths.CacheDirectory);

        _fileDialogs = new ShellFileDialogService(
            () => window.Handle,
            visible => window.SetPreviewVisible(visible),
            () => _view?.ViewModel.HasSource == true,
            PauseForDialogAsync,
            ResumeAfterDialogAsync);

        var defaults = UiServices.CreateFake();
        Services = defaults with
        {
            Probe = probe,
            Indexer = indexer,
            Playback = playback,
            Thumbnails = thumbnails,
            ThumbnailBatch = thumbnails as IThumbnailBatchService,
            Waveform = new FfmpegWaveformService(Tools),
            Recordings = new RecordingFolderService(),
            Export = exporter,
            Storage = new StorageInspector(journal),
            Session = new SessionStore(_paths),
            SourceDeletion = strongVerification,
            SourceRemoval = removal,
            Dispatcher = new DispatcherQueueUiDispatcher(dispatcherQueue),
            Dialogs = _fileDialogs,
            PlaybackFailureMessage = () => playback.LastFailureMessage,
            Settings = settings,
            Shell = new ExplorerShellService(),
            // 学習の記録役と状態。提案サービスが無いと画面は提案を出さない（M2 未学習の間は
            // モデルが無いので null を返し、「収集のみ」になる。I5）。
            LearningRecorder = learningRecorder,
            ClipSuggestion = suggestionService,
            LearningStatus = suggestionService,
            // 学習パネルの材料（条件文・直近 10 本の実績・通知）は Core の LearningPanelView から出す。
            // 上限レベルと CV のしきい値は settings.json に保存し、判定に効かせる（§5.7）。
            LearningPanel = suggestionService,
            AutomationLevels = settings,
        };

        _view = new MainView(Services);
        _view.AttachPreviewSurface(window);
        _view.AttachWindowChrome(window);
        Log.Write("window chrome: attached to MainWindow (drag/minimize/maximize/close)");

        // 初回表示と索引完成の実測（technical-spec §11 の性能目標を確認するため）。
        playback.StateChanged += (_, state) =>
        {
            if (_firstFrameLogged || _openWatch is null) return;
            if (state is not (PlaybackState.Paused or PlaybackState.Playing)) return;
            _firstFrameLogged = true;
            Log.Write($"timing: first frame {_openWatch.ElapsedMilliseconds} ms after open");
        };
        _view.ViewModel.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName is nameof(MainViewModel.SourcePath) or nameof(MainViewModel.SourceFileName))
            {
                UpdateSourceLease();
            }

            if (e.PropertyName == nameof(MainViewModel.SourceFileName))
            {
                window.SetTitle(_view.ViewModel.HasSource ? "ClipTrim - " + _view.ViewModel.SourceFileName : "ClipTrim");
            }

            if (e.PropertyName != nameof(MainViewModel.IsIndexing)) return;
            if (_view.ViewModel.IsIndexing)
            {
                _sawIndexing = true;
                return;
            }

            if (!_sawIndexing || _indexLogged || _view.ViewModel.HasSource is false) return;
            _indexLogged = true;
            Log.Write($"timing: index ready {_openWatch?.ElapsedMilliseconds ?? 0} ms after open");
        };

        _ = LogToolVersionsAsync();
        _ = _cache.EnforceLimitAsync(CancellationToken.None);

        // 起動時の後片付け（ログ容量・receipt 整理・前回の未完成出力の検出）。失敗しても起動は止めない。
        StartupMaintenance.Completed += (_, report) =>
        {
            Log.Write(report.Summary);
            var residuals = report.Residuals;
            if (!residuals.HasResiduals) return;
            var paths = residuals.Files.Select(file => file.Path).ToList();
            var totalBytes = residuals.TotalBytes;
            Log.Write($"residual outputs: {paths.Count} 件 / {totalBytes} bytes（案内のみ。削除は利用者承認後）");
            dispatcherQueue.TryEnqueue(() => _view?.ViewModel.SetResidualOutputs(paths, totalBytes));
        };

        // 未完成出力の削除は、通知帯の「整理する」を押したときだけ実行する（起動時には消さない）。
        _view.ViewModel.ResidualCleanupHandler = async (paths, cancellationToken) =>
        {
            var result = await StartupMaintenance.CleanupResidualsAsync(paths, _paths, cancellationToken).ConfigureAwait(false);
            Log.Write($"residual cleanup: deleted={result.Deleted} freed={result.FreedBytes} failed={result.Failed}");
            return result.Deleted > 0;
        };

        _ = StartupMaintenance.RunAsync(Services.Session, _paths);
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
        _openWatch = Stopwatch.StartNew();
        _firstFrameLogged = false;
        _indexLogged = false;
        _sawIndexing = false;
        var watch = _openWatch;
        try
        {
            await _view.ViewModel.OpenAsync(path).ConfigureAwait(true);
            Log.Write($"opened: {path} ({watch.ElapsedMilliseconds} ms)");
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

    /// <summary>
    /// 編集中は元動画を読み取り専用で保持し、他プロセスからの書き換え・削除を防ぐ（technical-spec §9）。
    /// 録画中のファイルは InUse で失敗するので、その場合は理由をログと通知帯に残す。
    /// </summary>
    private void UpdateSourceLease()
    {
        var path = _view?.ViewModel.SourcePath;
        if (string.IsNullOrWhiteSpace(path))
        {
            _sourceLease.Release();
            return;
        }

        if (_sourceLease.IsHeld && string.Equals(_sourceLease.CurrentPath, path, StringComparison.OrdinalIgnoreCase))
        {
            return;
        }

        // 開いた直後に元動画の完全指紋を低優先度で先読みする（保存時の待ち時間を消す）。
        // どの経路（「開く」・ドラッグ&ドロップ・前後の録画・録画キュー・最近使った動画・--open）で
        // 開いても SourcePath の変化がここを通るので、ここで必ず 1 回だけ走らせる。
        _fingerprints.Prefetch(path);

        var result = _sourceLease.Acquire(path);
        if (result.Succeeded)
        {
            Log.Write("source lease acquired: " + path);
            return;
        }

        Log.Write($"source lease failed ({result.Failure}): {result.Message}");
        (_view as IExternalNoticeSink)?.ShowProblem("動画を読み取り専用で開けませんでした", result.Message ?? "理由を特定できませんでした");
    }

    public async Task ShutdownAsync()
    {
        // 終了時の最終保存。自動保存のデバウンスで取りこぼした編集を残す（ui-spec §11）。
        // ViewModel 自体も破棄して、タイマー・提案・索引・保存の非同期を畳む
        // （--autotest の PostQuitMessage 経路もここを通る）。
        var viewModel = _view?.ViewModel;
        try
        {
            viewModel?.FlushSessionNow();
            viewModel?.Dispose();
        }
        catch (Exception ex)
        {
            // 破棄の失敗で残りの後片付け（再生・リース）を飛ばさない。
            Log.WriteException("view dispose failed", ex);
        }

        _sourceLease.Release();
        // 実行中の学習はキャンセルして有限時間だけ待ってから破棄する（内部で最大 2 秒）。
        _learningTrainer?.Dispose();
        _learningTrainer = null;
        _learningSignals?.Dispose();
        _learningSignals = null;
        if (_playback is not null)
        {
            await _playback.DisposeAsync().ConfigureAwait(false);
            _playback = null;
        }
    }

    /// <summary>
    /// 学習用の索引。索引のディスクキャッシュを使う実装なので、開いた直後と同じ内容なら
    /// ffprobe を起動せずに返る（学習データの抽出を保存後すぐ始められる）。
    /// 失敗しても学習を止めない（null を返すだけ。I5）。
    /// </summary>
    private static async Task<PacketIndex?> BuildIndexForLearningAsync(IPacketIndexer indexer, string path, CancellationToken cancellationToken)
    {
        try
        {
            return await indexer.BuildAsync(path, progress: null, cancellationToken).ConfigureAwait(false);
        }
        catch (OperationCanceledException)
        {
            return null;
        }
        catch (Exception exception)
        {
            Log.Write("learning: index build failed: " + exception.Message);
            return null;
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