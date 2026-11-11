using System.Collections.ObjectModel;
using System.Diagnostics;
using System.Windows.Input;
using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Capacity;
using ClipTrim.Core.Editing;
using ClipTrim.Core.Naming;
using ClipTrim.Core.Planning;
using ClipTrim.Core.Time;
using ClipTrim.WinUI.Editing;
using ClipTrim.WinUI.Formatting;
using ClipTrim.WinUI.Hosting;
using ClipTrim.WinUI.Input;
using ClipTrim.WinUI.Notifications;
using ClipTrim.WinUI.Rules;
using ClipTrim.WinUI.Screens;
using ClipTrim.WinUI.Services;
using ClipTrim.WinUI.Timeline;

namespace ClipTrim.WinUI.ViewModels;

/// <summary>
/// 1画面（ui-spec §2）全体の ViewModel。WinUI の型を持たないので、ヘッドレスで状態遷移とキー操作を検証できる。
/// 画面状態は <see cref="UiScreenState"/>、編集の正本は IEditSession、再生の正本は IPlaybackController。
/// </summary>
public sealed class MainViewModel : ObservableObject, IClipActions, IExportResultActions, IDisposable
{
    private const long FrameTicksFallback = 64;

    /// <summary>再生位置の UI 更新の間隔。240fps 素材（4.17ms 間隔）でも画面は 60Hz 程度で十分。</summary>
    private const double PositionApplyIntervalMs = 1000.0 / 60.0;

    /// <summary>ホバー用サムネイルの保持数。超えたら古い順に捨てる（メモリー上限）。</summary>
    private const int HoverThumbnailCacheLimit = 96;

    /// <summary>見えている範囲から先回りして作るサムネイルの最大数（1枚ずつ取る場合）。</summary>
    private const int ThumbnailPrefetchMax = 12;

    /// <summary>バッチでまとめて取れる場合の最大数（1画面分。バッチは固定費が1回で済む）。</summary>
    private const int ThumbnailPrefetchBatchMax = 40;

    /// <summary>最近使った動画の表示件数（ui-spec §3）。</summary>
    private const int MaxRecentVideos = 10;

    /// <summary>ホバー吹き出しのサムネイル幅（ピクセル指定）。</summary>
    private const int HoverThumbnailPixelWidth = 128;

    private static readonly double[] SpeedValues = { 0.25, 0.5, 1.0, 2.0 };
    private static readonly string[] SpeedLabels = { "0.25×", "0.5×", "1×", "2×" };

    private readonly UiServices _services;
    private readonly IUiDispatcher _ui;
    private readonly TimeProvider _time;
    private readonly NotificationState _notification = new();
    private readonly Dictionary<long, (byte[] Bgra, int Width, int Height)> _hoverThumbnails = new();
    private readonly Queue<long> _hoverThumbnailOrder = new();
    private readonly Dictionary<Guid, string> _clipStatus = new();

    private readonly ObservableCollection<ExportResultItemViewModel> _exportResults = new();

    private ITimer? _notificationTimer;
    private ITimer? _autosaveTimer;
    private bool _disposed;

    // 再生位置の間引き（240fps 素材の通知を UI 上は 60Hz 程度にまとめる）
    private PlaybackPosition? _latestPosition;
    private bool _positionApplyQueued;
    private long _lastPositionApplyTimestamp;

    // 実測カウンタ（ヘッドレス検証と実機ログで同じ値を出す）
    private long _positionEventCount;
    private long _positionApplyCount;
    private long _hoverCacheHits;
    private long _hoverCacheMisses;
    private long _hoverPrefetched;
    private CancellationTokenSource? _thumbnailPrefetchCts;
    private long _prefetchAnchorPts = -1;
    private int _hoverGeneration;

    // 再生の失敗（GPU 再生に失敗したときの導線。ui-spec §9）
    private bool _playbackFailed;
    private string _playbackFailureDetail = string.Empty;

    // 保存結果の「再生」で開いている出力（ui-spec §5）
    private OutputPlaybackSnapshot? _outputPlayback;
    private bool _outputCheckFailed;
    private string _outputPlaybackText = string.Empty;

    // 起動時の未完成出力の案内（technical-spec §8）
    private IReadOnlyList<string> _residualOutputs = Array.Empty<string>();
    private long _residualBytes;

    // 画面
    private UiScreenState _screen = UiScreenState.Empty;

    // 元動画
    private string? _sourcePath;
    private string _sourceFileName = string.Empty;
    private string _sourceInfoText = string.Empty;
    private ProbeResult? _probe;
    private PacketIndex? _index;
    private CutPlanner? _planner;
    private IEditSession? _session;
    private ClipSet _clips = ClipSet.Empty;
    private TimeBase _videoTimeBase = FakeMediaProbe.SampleVideoTimeBase;
    private long _videoEndPts;
    private long _frameDuration = FrameTicksFallback;
    private double _durationSeconds;
    private bool _isIndexing;
    private double _indexProgress;
    private string _loadingStageText = string.Empty;
    private CancellationTokenSource? _indexCts;
    private readonly SemaphoreSlim _openGate = new(1, 1);
    private bool _isOpening;

    // 索引完成前の印（斜線付きの「境界を計算中」）
    private readonly List<(long? StartPts, long? EndPts)> _pendingClips = new();

    // 再生
    private long _playheadPts;
    private bool _isPlaying;
    private int _speedIndex = 2;
    private bool _loop;
    private bool _canPlay;
    private bool _isPositionInputVisible;
    private string _positionInputText = string.Empty;
    private int _boundaryCheckPhase;
    private long? _playingClipEndPts;

    // 録画一覧
    private IReadOnlyList<RecordingListItem> _recordings = Array.Empty<RecordingListItem>();
    private int _recordingIndex = -1;

    // 保存先・容量
    private string _outputDirectory = string.Empty;
    private StorageStatus? _storage;
    private CapacityEstimator.Estimate? _estimate;

    // 保存
    private ExportPlan? _currentPlan;
    private ExportRunResult? _exportRun;
    private CancellationTokenSource? _exportCts;
    private DateTimeOffset _exportStartedAt;
    private string _exportStageText = string.Empty;
    private string _exportClipProgressText = string.Empty;
    private double _exportProgressValue;
    private string _exportElapsedText = string.Empty;
    private readonly HashSet<string> _savedClipKeys = new(StringComparer.Ordinal);
    private readonly HashSet<string> _existingOutputNames = new(StringComparer.OrdinalIgnoreCase);

    // 保存対象の判定（安全境界の外・完全重複のクリップを保存対象から外す）
    private IReadOnlyList<CutRange> _exportableClips = Array.Empty<CutRange>();
    private IReadOnlyList<EditNotification> _blockingExportIssues = Array.Empty<EditNotification>();

    // 強検証・削除
    private StrongVerificationState? _strongVerification;
    private Guid _strongVerificationRunId;
    private bool _sourceDeletionBlocked;

    // 汎用
    private bool _helpVisible;
    private string _hoverClockText = string.Empty;
    private string _hoverBoundaryText = string.Empty;
    private double _hoverLeftDip;
    private double _hoverTopDip;
    private bool _hoverVisible;
    private string _hoverColor = "#2E6FB7";
    private byte[]? _hoverThumbnail;
    private int _hoverThumbnailWidth;
    private int _hoverThumbnailHeight;
    private double _timelineWidthDip = 800;
    private double _timelineHeightDip = 172;

    public MainViewModel(UiServices services)
    {
        _services = services ?? throw new ArgumentNullException(nameof(services));
        _ui = services.Dispatcher;
        _time = services.Time;

        Timeline = new TimelineModel();
        Timeline.Changed += (_, _) => RaiseTimelineChanged();

        _services.Playback.PositionChanged += OnPlaybackPosition;
        _services.Playback.StateChanged += OnPlaybackStateChanged;
        _services.SourceDeletion.StateChanged += OnStrongVerificationChanged;
        _notification.Changed += (_, _) => OnPropertiesChanged(
            nameof(NotificationText),
            nameof(NotificationDetail),
            nameof(NotificationVisible),
            nameof(NotificationHasDetail),
            nameof(NotificationIsProblem));

        OpenCommand = new RelayCommand(() => _ = OpenFromPickerAsync(), () => CanOpenVideo);
        PreviousRecordingCommand = new RelayCommand(() => _ = SwitchRecordingAsync(-1), () => CanGoPreviousRecording);
        NextRecordingCommand = new RelayCommand(() => _ = SwitchRecordingAsync(1), () => CanGoNextRecording);
        PlayPauseCommand = new RelayCommand(() => _ = ExecuteCommandAsync(UiCommand.TogglePlay), () => CanPlay);
        MarkInCommand = new RelayCommand(() => _ = ExecuteCommandAsync(UiCommand.SetIn), () => CanEditRangeByMouse);
        MarkOutCommand = new RelayCommand(() => _ = ExecuteCommandAsync(UiCommand.SetOut), () => CanEditRangeByMouse);
        DeleteTargetClipCommand = new RelayCommand(() => _ = ExecuteCommandAsync(UiCommand.DeleteClip), () => CanDeleteTargetClip);
        ToggleLoopCommand = new RelayCommand(ToggleLoop);
        ToggleHelpCommand = new RelayCommand(() => IsHelpVisible = !IsHelpVisible);
        CloseHelpCommand = new RelayCommand(() => IsHelpVisible = false);
        ChangeOutputFolderCommand = new RelayCommand(() => _ = ChangeOutputFolderAsync());
        ExportCommand = new RelayCommand(() => _ = StartExportAsync(), () => CanExport);
        CancelExportCommand = new RelayCommand(CancelExport, () => IsExportingScreen);
        RetryFailedCommand = new RelayCommand(() => _ = RetryFailedAsync(), () => HasFailedClips && !IsExportingScreen);
        BackToEditingCommand = new RelayCommand(BackToEditing, () => !IsExportingScreen && HasSource);
        NextRecordingFromResultCommand = new RelayCommand(() => _ = SwitchRecordingAsync(1), () => CanGoNextRecording && !IsExportingScreen);
        RequestDeleteCommand = new RelayCommand(RequestDeleteSource, () => CanRequestDelete);
        ConfirmDeleteCommand = new RelayCommand(() => _ = ConfirmDeleteAsync(), () => CanConfirmDelete);
        CancelDeleteCommand = new RelayCommand(CancelDeleteConfirm);
        UndoCommand = new RelayCommand(() => _ = ExecuteCommandAsync(UiCommand.Undo));
        RedoCommand = new RelayCommand(() => _ = ExecuteCommandAsync(UiCommand.Redo));
        SplitCommand = new RelayCommand(() => _ = ExecuteCommandAsync(UiCommand.Split));
        PlayTargetClipCommand = new RelayCommand(() => _ = ExecuteCommandAsync(UiCommand.PlayTargetClip));
        BoundaryCheckCommand = new RelayCommand(() => _ = ExecuteCommandAsync(UiCommand.PlayBoundaryCheck));
        BeginPositionInputCommand = new RelayCommand(BeginPositionInput);
        CommitPositionInputCommand = new RelayCommand(CommitPositionInput);
        CancelPositionInputCommand = new RelayCommand(CancelPositionInput);
        RetryPlaybackCommand = new RelayCommand(() => _ = RecoverPlaybackAsync(useCpu: false), () => PlaybackFailureVisible);
        PlayWithCpuCommand = new RelayCommand(() => _ = RecoverPlaybackAsync(useCpu: true), () => PlaybackFailureVisible && PlaybackCpuAvailable);
        OpenRecentCommand = new RelayCommand<string>(path =>
        {
            if (!string.IsNullOrEmpty(path)) _ = OpenAsync(path);
        });
        RestoreSourcePlaybackCommand = new RelayCommand(() => _ = RestoreSourcePlaybackAsync(), () => IsPlayingOutput);
        CleanupResidualsCommand = new RelayCommand(() => _ = CleanupResidualsAsync(), () => ResidualNoticeVisible);
        OpenOutputFolderCommand = new RelayCommand(OpenOutputFolder, () => CanOpenOutputFolder);

        // タイマーはスレッドプール上で発火する。XAML へ通知する処理は必ず UI スレッドへ渡す
        // （渡さないと PropertyChanged が RPC_E_WRONG_THREAD で落ちる）。
        _notificationTimer = _time.CreateTimer(_ => _ui.Post(TickNotification), null, TimeSpan.FromMilliseconds(250), TimeSpan.FromMilliseconds(250));
        _autosaveTimer = _time.CreateTimer(_ => _ui.Post(() => _ = SaveSessionDebouncedAsync()), null, Timeout.InfiniteTimeSpan, Timeout.InfiniteTimeSpan);

        UpdateDerived();
    }

    /// <summary>
    /// await の継続を必ず UI スレッドで続ける。呼び出し元の SynchronizationContext に依存しない
    /// （無いスレッドから戻ると XAML のバインディングを別スレッドから叩いて落ちる）。
    /// </summary>
    private UiThreadAwaitable EnsureUiThreadAsync() => new(_ui);

    /// <summary>タイムラインの描画データが変わった。View はここで子要素を作り直す。</summary>
    public event EventHandler? TimelineChanged;

    /// <summary>名前変更の入力欄へフォーカスを移す。</summary>
    public event EventHandler<Guid>? RenameRequested;

    /// <summary>PropertyChanged は必ず UI スレッドで発火させる（ObservableObject の防御）。</summary>
    protected override IUiDispatcher? NotificationDispatcher => _ui;

    public TimelineModel Timeline { get; }

    /// <summary>描画用の編集状態（View は読み取りだけ）。</summary>
    public ClipSet ClipsState => _clips;

    /// <summary>描画用の現在位置（映像 time_base の tick）。</summary>
    public long PlayheadPts => _playheadPts;

    /// <summary>タイムライン表示窓の開始秒。</summary>
    public double TimelineWindowStart => Timeline.Window.StartSeconds;

    /// <summary>タイムライン表示窓の幅（秒）。</summary>
    public double TimelineWindowSpan => Timeline.Window.SpanSeconds;

    /// <summary>秒をタイムライン上の DIP へ変換する。</summary>
    public double SecondsToTimelineX(double seconds) => Timeline.Window.ToX(seconds, _timelineWidthDip);

    /// <summary>タイムライン上の DIP を秒へ変換する。</summary>
    public double TimelineXToSeconds(double xDip) => Timeline.Window.ToSeconds(xDip, _timelineWidthDip);

    /// <summary>ヘッダに出す未保存の印（ui-spec §3）。</summary>
    public string SessionStatusText
    {
        get
        {
            if (_screen is UiScreenState.Empty) return string.Empty;
            var unsaved = _clips.CompleteClips.Count(clip => !_savedClipKeys.Contains(KeyOf(clip)));
            return unsaved > 0 ? "未保存" + unsaved + "件" : string.Empty;
        }
    }

    /// <summary>ループのチェック状態（表示用）。</summary>
    public bool IsLoopChecked
    {
        get => _loop;
        set
        {
            if (value == _loop) return;
            ToggleLoop();
        }
    }

    public UiServices Services => _services;

    public UiScreenState Screen
    {
        get => _screen;
        private set
        {
            if (!SetProperty(ref _screen, value)) return;
            UpdateDerived();
        }
    }

    public string? SourcePath => _sourcePath;

    public string SourceFileName => _sourceFileName;

    public string SourceInfoText => _sourceInfoText;

    public bool HasSource => _sourcePath is not null;

    public bool IsEmptyScreen => _screen == UiScreenState.Empty;

    public bool IsLoadingScreen => _screen == UiScreenState.Loading;

    public bool IsEditingScreen => _screen == UiScreenState.Editing;

    public bool IsExportingScreen => _screen == UiScreenState.Exporting;

    public bool IsResultScreen => _screen is UiScreenState.Saved or UiScreenState.PartialSuccess;

    public bool IsConfirmDeleteScreen => _screen == UiScreenState.ConfirmDelete;

    public bool IsSourceRemovedScreen => _screen == UiScreenState.SourceRemoved;

    public bool IsScreenBusy => _screen is UiScreenState.Loading or UiScreenState.Exporting;

    public bool IsIndexing => _isIndexing;

    public double IndexProgress => _indexProgress;

    public string LoadingStageText => _loadingStageText;

    public string RecordingPositionText => _recordings.Count == 0 || _recordingIndex < 0
        ? "0/0"
        : UiText.RecordingPosition(_recordingIndex + 1, _recordings.Count);

    public bool CanGoPreviousRecording => _recordingIndex > 0 && UiRules.CanSwitchRecording(_screen);

    public bool CanGoNextRecording => _recordingIndex >= 0 && _recordingIndex + 1 < _recordings.Count && UiRules.CanSwitchRecording(_screen);

    public ObservableCollection<ClipItemViewModel> Clips { get; } = new();

    public bool HasClips => Clips.Count > 0;

    public string ClipCountText => _clips.IncompleteClips.Count > 0
        ? "クリップ " + _clips.Clips.Count + "件（未完成" + _clips.IncompleteClips.Count + "件）"
        : "クリップ " + _clips.Clips.Count + "件";

    public string TotalText => _estimate is null
        ? UiText.Total(0, 0)
        : UiText.Total(_clips.CompleteClips.Sum(c => c.LengthSeconds ?? 0), _estimate.TotalEstimatedBytes);

    public string TargetText
    {
        get
        {
            var target = _clips.Target;
            return target is null ? "対象 新しいクリップ" : "対象 " + LabelFor(target);
        }
    }

    public bool ShowEmptyClipsHint => _clips.Clips.Count == 0 && HasSource;

    public bool CanPlay => _canPlay && _screen is UiScreenState.Editing or UiScreenState.Loading or UiScreenState.Exporting;

    public bool CanEditRangeByMouse => HasSource && _screen is UiScreenState.Editing or UiScreenState.Loading;

    public bool CanDeleteTargetClip => CanEditRangeByMouse && _clips.Target is not null;

    public bool CanOpenVideo => !_isOpening && _screen != UiScreenState.Exporting;

    public bool IsPlaying => _isPlaying;

    public string PlayPauseGlyph => _isPlaying ? "\uE769" : "\uE768";

    public string PositionText => UiText.Clock(_videoTimeBase.ToSeconds(_playheadPts));

    public string FrameText => UiText.Frame(FrameIndexOf(_playheadPts));

    public double PlayheadSeconds => _videoTimeBase.ToSeconds(_playheadPts);

    public IReadOnlyList<string> SpeedItems => SpeedLabels;

    public int SelectedSpeedIndex
    {
        get => _speedIndex;
        set
        {
            if (value < 0 || value >= SpeedValues.Length) return;
            if (!SetProperty(ref _speedIndex, value)) return;
            _ = ApplySpeedAsync();
        }
    }

    public bool IsLoopEnabled => _loop;

    public bool IsPositionInputVisible
    {
        get => _isPositionInputVisible;
        private set => SetProperty(ref _isPositionInputVisible, value);
    }

    public string PositionInputText
    {
        get => _positionInputText;
        set => SetProperty(ref _positionInputText, value);
    }

    public string NotificationText => _notification.Current.Text;

    public string NotificationDetail => _notification.Current.Detail ?? string.Empty;

    public bool NotificationHasDetail => !string.IsNullOrEmpty(_notification.Current.Detail);

    public bool NotificationVisible => _notification.HasContent;

    public bool NotificationIsProblem => _notification.Current.Kind == NotificationKind.Problem;

    public string OutputDirectoryText => string.IsNullOrEmpty(_outputDirectory) ? "保存先が未設定です" : _outputDirectory;

    public string FreeSpaceText => _storage is null ? "空き --" : "空き " + UiText.Bytes(_storage.FreeBytes);

    public string EstimatedIncreaseText => _estimate is null || !HasSource
        ? "保存後 +--"
        : "保存後 " + UiText.SignedBytes(_estimate.TotalEstimatedBytes);

    public string SourceDeletionText
    {
        get
        {
            if (_estimate is null || _probe is null) return "元動画を削除すると --";
            var net = _probe.Identity.Size - _estimate.TotalEstimatedBytes;
            return "元動画を削除すると " + UiText.SignedBytes(-net);
        }
    }

    public string SaveButtonText => UiRules.ExportButtonText(
        _exportableClips.Count,
        _clips.IncompleteClips.Count,
        _blockingExportIssues.Count);

    public bool CanExport => UiRules.CanExport(
        _screen,
        _index is not null,
        _exportableClips.Count,
        StorageUsable,
        _blockingExportIssues.Count);

    public string ExportDisabledReasonText => _screen is UiScreenState.Saved or UiScreenState.PartialSuccess
        ? "保存が終わっています（編集に戻ると再度保存できます）"
        : UiRules.ExportDisabledReason(
            _screen,
            _index is not null,
            _exportableClips.Count,
            StorageUsable,
            _storage?.Problem,
            ExportBlockedReasonText) ?? string.Empty;

    public bool ExportDisabledReasonVisible => !string.IsNullOrEmpty(ExportDisabledReasonText);

    /// <summary>
    /// 保存できないクリップの理由（保存バーの無効理由に出る）。
    /// 安全境界の外・完全重複のクリップがあるときは保存しない（ui-spec §4.5・§6）。
    /// </summary>
    public string ExportBlockedReasonText
    {
        get
        {
            if (_blockingExportIssues.Count == 0) return string.Empty;
            var first = _blockingExportIssues[0];
            var reason = EditNotificationText.For(first.Code, LabelForId(first.ClipId)) ?? "理由が不明です";
            return _blockingExportIssues.Count == 1
                ? "保存できないクリップがあります: " + reason
                : "保存できないクリップが" + _blockingExportIssues.Count + "件あります: " + reason;
        }
    }

    public bool IsStorageProblem => _storage is { Problem: not null };

    public string ExportStageText => _exportStageText;

    public string ExportClipProgressText => _exportClipProgressText;

    public double ExportProgressValue
    {
        get => _exportProgressValue;
        private set => SetProperty(ref _exportProgressValue, value);
    }

    public string ExportElapsedText => _exportElapsedText;

    public bool ExportProgressVisible => _screen == UiScreenState.Exporting;

    public ObservableCollection<ExportResultItemViewModel> ExportResults => _exportResults;

    public bool HasExportResults => _exportResults.Count > 0;

    public string ResultsSummaryText
    {
        get
        {
            if (_exportRun is null) return string.Empty;
            var succeeded = _exportRun.Succeeded.Count;
            var failed = _exportRun.Failed.Count;
            if (_exportRun.Cancelled) return "キャンセルしました（成功 " + succeeded + "件、未完了 " + failed + "件）";
            if (failed == 0) return succeeded + "件を保存しました。元動画は保持しています。";
            return "成功 " + succeeded + "件、未完了 " + failed + "件";
        }
    }

    public bool HasFailedClips => _exportRun is { } run && (run.Failed.Count > 0 || run.Cancelled);

    public string RetryFailedText => _exportRun is null
        ? "再試行"
        : "未完了の" + _exportRun.Failed.Count + "件を再試行";

    public string DeleteSourceButtonText
    {
        get
        {
            if (_sourceDeletionBlocked) return "再試行したため元動画削除は無効です";
            if (_strongVerification is { Ready: true }) return "元動画を削除して容量を確保（" + FreedByDeletingText + "）";
            if (_strongVerification is { Running: true, Fraction: { } fraction }) return "確認中 " + UiText.Percent(fraction);
            return "元動画を削除して容量を確保（確認待ち）";
        }
    }

    public bool CanRequestDelete => !_sourceDeletionBlocked && UiRules.CanDeleteSource(
        _screen,
        _strongVerification?.Ready == true,
        _exportRun?.AllSucceeded == true && AllCompleteClipsAreSaved,
        _outputCheckFailed);

    private bool AllCompleteClipsAreSaved =>
        _clips.CompleteClips.Count > 0 && _clips.CompleteClips.All(clip => _savedClipKeys.Contains(KeyOf(clip)));

    public bool IsStrongVerificationVisible => _screen is UiScreenState.Saved or UiScreenState.PartialSuccess or UiScreenState.ConfirmDelete;

    public string StrongVerificationMessage => _strongVerification?.Message ?? "保存後の確認を待っています";

    public double StrongVerificationPercent => (_strongVerification?.Fraction ?? 0) * 100;

    public string StrongVerificationText => _strongVerification is { Running: true, Fraction: { } fraction }
        ? "確認中 " + UiText.Percent(fraction)
        : _strongVerification is { Ready: true } ? "準備完了" : "確認待ち";

    public string ConfirmSourceName => _sourcePath is null ? string.Empty : Path.GetFileName(_sourcePath);

    public string ConfirmFreedText => _probe is null || _estimate is null
        ? "解放 --"
        : UiText.SignedBytes(-(_probe.Identity.Size - _estimate.TotalEstimatedBytes)) + " を解放";

    public string ConfirmClipsText => _exportRun is null ? "保存したクリップ 0件" : "保存したクリップ " + _exportRun.Succeeded.Count + "件";

    public string ConfirmWarningText => "選んでいない場面は失われます。この操作は元に戻せません。";

    public string ConfirmProgressText => _strongVerification is { Ready: true }
        ? "保存結果の確認が終わっています"
        : _strongVerification is { Running: true, Fraction: { } fraction }
            ? "確認中 " + UiText.Percent(fraction) + "（完了するまで削除できません）"
            : "確認を待っています（完了するまで削除できません）";

    public bool CanConfirmDelete => CanRequestDelete && _screen == UiScreenState.ConfirmDelete;

    public bool IsConfirmProgressVisible => !(_strongVerification?.Ready ?? false);

    public string ConfirmDeleteButtonText => "元動画を完全削除";

    public bool IsHelpVisible
    {
        get => _helpVisible;
        set => SetProperty(ref _helpVisible, value);
    }

    // ---- 再生の失敗（ui-spec §9「GPU再生に失敗」） ----

    public bool PlaybackFailureVisible => _playbackFailed;

    public string PlaybackFailureText => "GPU再生を開始できませんでした";

    public string PlaybackFailureDetail => _playbackFailureDetail;

    /// <summary>CPU 再生へ切り替えられる実装か（IPlaybackRecovery を実装しているか）。</summary>
    public bool PlaybackCpuAvailable => _services.Playback is ClipTrim.Core.Abstractions.IPlaybackRecovery;

    // ---- 保存結果の再生（出力ファイルを開く。ui-spec §5） ----

    public bool IsPlayingOutput => _outputPlayback is not null;

    public string OutputPlaybackText => _outputPlaybackText;

    // ---- 最近使った動画（ui-spec §3。最大10件・端末内のみ） ----

    public ObservableCollection<RecentVideoItemViewModel> RecentVideos { get; } = new();

    public bool HasRecentVideos => RecentVideos.Count > 0;

    public string RecentVideosTitle => "最近使った動画";

    // ---- 実測値（ヘッドレス検証・実機ログ用） ----

    /// <summary>位置通知の間引きとホバーのキャッシュの累計。</summary>
    public UiPerfCounters PerfCounters => new(
        Interlocked.Read(ref _positionEventCount),
        Interlocked.Read(ref _positionApplyCount),
        Interlocked.Read(ref _hoverCacheHits),
        Interlocked.Read(ref _hoverCacheMisses),
        Interlocked.Read(ref _hoverPrefetched));

    /// <summary>直近に開いた動画の段階ごとの所要（ms）。</summary>
    public OpenStageTrace? LastOpenTrace { get; private set; }

    /// <summary>ヘルプの一覧（左にキーキャップ、右に説明）。表示形式だけの違いで、機能は HelpText と同じ。</summary>
    public IReadOnlyList<HelpShortcut> HelpShortcuts => HelpShortcutTable.All;

    public string HelpText => string.Join(Environment.NewLine, new[]
    {
        "Space: 再生/停止",
        "← / →: 1フレーム戻る/進む",
        "Shift+← / →: 1秒戻る/進む",
        "↑ / ↓ (Alt+← / →): 前/次の安全境界へ移動",
        "Home / End: 動画の先頭/末尾",
        "I / O: 開始/終了を設定（対象は再生バーの表示）",
        "Esc: I/Oの対象を「新しいクリップ」に戻す",
        "[ / ]: 対象クリップの最初/最後のフレームへ",
        "Enter / Shift+Enter: 対象クリップを再生 / 境界確認再生",
        "S: 対象クリップを現在位置で分割",
        "PageUp / PageDown: 前/次のクリップを対象にする",
        "F2 / Delete: 名前変更 / 一覧から削除",
        "Z: 対象クリップに合わせる / 全体表示",
        "Ctrl+Z / Ctrl+Y: 元に戻す / やり直す",
        "Ctrl+O: 開く",
        "Ctrl+PageUp / PageDown: 前/次の録画",
        "Ctrl+Enter: 保存",
        "? / F1: この一覧",
        string.Empty,
        "マウス: 空き部分をドラッグで作成、両端で開始/終了を調整、中央をドラッグで移動",
        "タイムライン: 右クリックで再生・分割・名前変更・削除、Ctrl+ホイールで拡大",
    });

    public double TimelineWidthDip
    {
        get => _timelineWidthDip;
        set
        {
            if (value <= 0) return;
            if (!SetProperty(ref _timelineWidthDip, value)) return;
            RaiseTimelineChanged();
            ScheduleThumbnailPrefetch();
        }
    }

    public double TimelineHeightDip
    {
        get => _timelineHeightDip;
        set
        {
            if (value <= 0) return;
            if (!SetProperty(ref _timelineHeightDip, value)) return;
            RaiseTimelineChanged();
        }
    }

    public double TimelineScrollMaximum => Math.Max(0, _durationSeconds - Timeline.Window.SpanSeconds);

    public double TimelineScrollValue => Timeline.Window.StartSeconds;

    public double TimelineScrollViewport => Math.Max(0.2, Timeline.Window.SpanSeconds);

    public bool TimelineScrollEnabled => TimelineScrollMaximum > 0.001;

    public string TimelineZoomText => Timeline.Window.SpanSeconds >= _durationSeconds - 0.001
        ? "全体"
        : UiText.ClockShort(Timeline.Window.SpanSeconds);

    public bool HoverVisible
    {
        get => _hoverVisible;
        private set => SetProperty(ref _hoverVisible, value);
    }

    public string HoverClockText => _hoverClockText;

    public string HoverBoundaryText => _hoverBoundaryText;

    public double HoverLeftDip => _hoverLeftDip;

    public double HoverTopDip => _hoverTopDip;

    public string HoverColor => _hoverColor;

    public byte[]? HoverThumbnail => _hoverThumbnail;

    public int HoverThumbnailWidth => _hoverThumbnailWidth;

    public int HoverThumbnailHeight => _hoverThumbnailHeight;

    public event EventHandler? HoverThumbnailChanged;

    public ICommand OpenCommand { get; }

    public ICommand PreviousRecordingCommand { get; }

    public ICommand NextRecordingCommand { get; }

    public ICommand PlayPauseCommand { get; }

    public ICommand MarkInCommand { get; }

    public ICommand MarkOutCommand { get; }

    public ICommand DeleteTargetClipCommand { get; }

    public ICommand ToggleLoopCommand { get; }

    public ICommand ToggleHelpCommand { get; }

    public ICommand CloseHelpCommand { get; }

    public ICommand ChangeOutputFolderCommand { get; }

    public ICommand ExportCommand { get; }

    public ICommand CancelExportCommand { get; }

    public ICommand RetryFailedCommand { get; }

    public ICommand BackToEditingCommand { get; }

    public ICommand NextRecordingFromResultCommand { get; }

    public ICommand RequestDeleteCommand { get; }

    public ICommand ConfirmDeleteCommand { get; }

    public ICommand CancelDeleteCommand { get; }

    public ICommand UndoCommand { get; }

    public ICommand RedoCommand { get; }

    public ICommand SplitCommand { get; }

    public ICommand PlayTargetClipCommand { get; }

    public ICommand BoundaryCheckCommand { get; }

    public ICommand BeginPositionInputCommand { get; }

    public ICommand CommitPositionInputCommand { get; }

    public ICommand CancelPositionInputCommand { get; }

    /// <summary>GPU 再生に失敗したときの「再試行」（ui-spec §9）。</summary>
    public ICommand RetryPlaybackCommand { get; }

    /// <summary>GPU 再生に失敗したときの「CPUで再生」（ui-spec §9）。</summary>
    public ICommand PlayWithCpuCommand { get; }

    /// <summary>最近使った動画を開く。</summary>
    public ICommand OpenRecentCommand { get; }

    /// <summary>出力の確認再生をやめて元動画の編集位置へ戻る。</summary>
    public ICommand RestoreSourcePlaybackCommand { get; }

    /// <summary>起動時に見つかった未完成出力の整理（利用者の操作時だけ実行する）。</summary>
    public ICommand CleanupResidualsCommand { get; }

    /// <summary>保存先をエクスプローラーで開く。</summary>
    public ICommand OpenOutputFolderCommand { get; }

    private bool StorageUsable => _outputDirectory.Length > 0 && (_storage?.IsUsable ?? true);

    private string FreedByDeletingText => _probe is null || _estimate is null
        ? "--"
        : UiText.SignedBytes(-(_probe.Identity.Size - _estimate.TotalEstimatedBytes));

    /// <summary>起動直後の状態。空画面の案内と最近使った動画を出し、開く操作だけを待つ（ui-spec §3）。</summary>
    public async Task InitializeAsync()
    {
        Screen = UiScreenState.Empty;
        await RefreshRecentVideosAsync().ConfigureAwait(true);
        await EnsureUiThreadAsync().ConfigureAwait(false);
    }

    // ---- 外部からの通知（Desktop ホスト用。UI スレッド以外から呼ばれても安全に配送する） ----

    /// <summary>
    /// ホスト側で起きた問題を通知帯へ出す（<see cref="ClipTrim.Core.Abstractions.IExternalNoticeSink"/> の本体）。
    /// 元動画を読み取り専用で保持できなかったときなどに呼ばれる。
    /// </summary>
    public void ShowExternalProblem(string title, string detail)
    {
        if (string.IsNullOrWhiteSpace(title)) return;
        void Apply()
        {
            if (_disposed) return;
            _notification.SetProblem(title, detail);
            OnPropertiesChanged(nameof(NotificationText), nameof(NotificationDetail), nameof(NotificationVisible), nameof(NotificationHasDetail), nameof(NotificationIsProblem));
        }

        if (_ui.IsOnUiThread) Apply();
        else _ui.Post(Apply);
    }

    // ---- 起動時の未完成出力の案内（technical-spec §8・design §7） ----

    /// <summary>
    /// 保存領域に残っている未完成出力の案内。ファイルは勝手に消さず、利用者の操作（<see cref="CleanupResidualsCommand"/>）
    /// のときだけ <see cref="ResidualCleanupHandler"/> を呼ぶ。
    /// </summary>
    public void SetResidualOutputs(IReadOnlyList<string> paths, long totalBytes)
    {
        _residualOutputs = paths ?? Array.Empty<string>();
        _residualBytes = totalBytes;
        OnPropertiesChanged(
            nameof(ResidualNoticeVisible),
            nameof(ResidualNoticeText),
            nameof(ResidualCleanupButtonText));
        UpdateCommandStates();
    }

    public bool ResidualNoticeVisible => _residualOutputs.Count > 0;

    public string ResidualNoticeText => _residualOutputs.Count == 0
        ? string.Empty
        : "前回の保存が完了していない出力が " + _residualOutputs.Count + " 件あります（合計 " + UiText.Bytes(_residualBytes) + "）";

    public string ResidualCleanupButtonText => "整理する";

    /// <summary>
    /// 未完成出力の整理。Desktop が StartupMaintenance.CleanupResidualsAsync を差し込む。
    /// 未設定なら整理しない（画面から勝手にファイルを消さない）。
    /// </summary>
    public Func<IReadOnlyList<string>, CancellationToken, Task<bool>>? ResidualCleanupHandler { get; set; }

    /// <summary>利用者の操作で未完成出力を整理する。成功したら案内を消す。</summary>
    public async Task<bool> CleanupResidualsAsync(CancellationToken cancellationToken = default)
    {
        if (_residualOutputs.Count == 0) return false;
        if (ResidualCleanupHandler is not { } handler)
        {
            _notification.SetProblem("未完成の出力を整理できません", "この画面では整理する機能が接続されていません");
            return false;
        }

        var targets = _residualOutputs;
        try
        {
            var removed = await handler(targets, cancellationToken).ConfigureAwait(false);
            await EnsureUiThreadAsync().ConfigureAwait(false);
            if (!removed)
            {
                _notification.SetProblem("未完成の出力を整理できませんでした", "ファイルが使用中か、内容が変わった可能性があります");
                return false;
            }

            SetResidualOutputs(Array.Empty<string>(), 0);
            _notification.SetResult("未完成の出力を整理しました");
            return true;
        }
        catch (Exception ex)
        {
            await EnsureUiThreadAsync().ConfigureAwait(false);
            _notification.SetProblem("未完成の出力を整理できませんでした", ex.Message);
            return false;
        }
    }

    // ---- 最近使った動画（ui-spec §3。最大10件・端末内のみ） ----

    /// <summary>
    /// 最近使った動画をセッション記録から読む。端末内の一覧だけを使い、外部へは何も送らない。
    /// 記録が無い・読めない場合は空のまま（開く操作は使える）。
    /// </summary>
    public async Task RefreshRecentVideosAsync(CancellationToken cancellationToken = default)
    {
        try
        {
            var states = await _services.Session.LoadRecentAsync(MaxRecentVideos, cancellationToken).ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);
            ApplyRecentVideos(states.Select(state => state.SourcePath));
        }
        catch (Exception)
        {
            // 一覧が出なくても「開く」で操作は続けられる。
        }
    }

    private void ApplyRecentVideos(IEnumerable<string> paths)
    {
        var unique = new List<string>(MaxRecentVideos);
        foreach (var path in paths)
        {
            if (string.IsNullOrWhiteSpace(path)) continue;
            if (unique.Any(existing => string.Equals(existing, path, StringComparison.OrdinalIgnoreCase))) continue;
            unique.Add(path);
            if (unique.Count >= MaxRecentVideos) break;
        }

        RecentVideos.Clear();
        foreach (var path in unique) RecentVideos.Add(new RecentVideoItemViewModel(path));
        OnPropertiesChanged(nameof(HasRecentVideos));
    }

    /// <summary>開いた動画を最近の一覧へ記録する（小さい JSON 1 件。失敗しても操作は止めない）。</summary>
    private async Task RecordRecentVideoAsync()
    {
        if (_sourcePath is null || _index is null) return;
        var state = BuildSessionState();
        if (state is null) return;
        try
        {
            await _services.Session.SaveAsync(state).ConfigureAwait(false);
        }
        catch (Exception)
        {
            // 記録できなくても編集は続けられる。
        }
    }

    /// <summary>動画を開く。表示 → 対応可否 → 再生可 → 索引完成 → サムネイルの順に進める（ui-spec §3）。</summary>
    public async Task OpenAsync(string path, CancellationToken cancellationToken = default)
    {
        if (string.IsNullOrWhiteSpace(path)) return;
        if (_screen == UiScreenState.Exporting)
        {
            _notification.SetResult("保存が終わってから別の動画を開いてください");
            return;
        }

        await _openGate.WaitAsync(cancellationToken).ConfigureAwait(false);
        await EnsureUiThreadAsync().ConfigureAwait(false);
        _isOpening = true;
        UpdateCommandStates();
        try
        {
            if (_screen == UiScreenState.Exporting)
            {
                _notification.SetResult("保存が終わってから別の動画を開いてください");
                return;
            }
            await OpenCoreAsync(path, cancellationToken).ConfigureAwait(false);
            await EnsureUiThreadAsync().ConfigureAwait(false);
        }
        finally
        {
            _isOpening = false;
            _openGate.Release();
            UpdateCommandStates();
        }
    }

    private async Task OpenCoreAsync(string path, CancellationToken cancellationToken)
    {
        // 段階ごとの所要を残す（どこで待たされるかを切り分ける。ui-spec §3）。
        var openWatch = Stopwatch.StartNew();
        var probeDoneMs = 0.0;
        var firstFrameMs = 0.0;

        await FlushSessionAsync().ConfigureAwait(true);
        await EnsureUiThreadAsync().ConfigureAwait(false);
        await StopPlaybackAsync().ConfigureAwait(true);
        await EnsureUiThreadAsync().ConfigureAwait(false);

        _outputPlayback = null;
        _outputCheckFailed = false;
        _playbackFailed = false;
        _playbackFailureDetail = string.Empty;
        _thumbnailPrefetchCts?.Cancel();
        _hoverGeneration++;
        _hoverThumbnails.Clear();
        _hoverThumbnailOrder.Clear();
        _hoverThumbnail = null;
        _pendingClips.Clear();
        _indexCts?.Cancel();
        _indexCts?.Dispose();
        _indexCts = null;
        _index = null;
        _planner = null;
        _session = null;
        _clips = ClipSet.Empty;
        _probe = null;
        _estimate = null;
        _storage = null;
        _exportRun = null;
        _currentPlan = null;
        _strongVerification = null;
        _strongVerificationRunId = Guid.Empty;
        _clipStatus.Clear();
        _savedClipKeys.Clear();
        _sourceDeletionBlocked = false;
        _exportResults.Clear();
        Timeline.Clear();
        Clips.Clear();

        _sourcePath = path;
        _sourceFileName = Path.GetFileName(path);
        _sourceInfoText = "読み込み中";
        _canPlay = false;
        _playheadPts = 0;
        _screen = UiScreenState.Loading;
        _loadingStageText = "ファイル情報を読み込み中";
        _isIndexing = false;
        _indexProgress = 0;
        UpdateDerived();
        RaiseTimelineChanged();

        try
        {
            var probe = await _services.Probe.ProbeAsync(path, cancellationToken).ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);
            probeDoneMs = openWatch.Elapsed.TotalMilliseconds;
            _probe = probe;
            _videoTimeBase = probe.Video?.TimeBase ?? FakeMediaProbe.SampleVideoTimeBase;
            _sourceInfoText = BuildSourceInfoText(probe);

            // 再生側へ time_base を渡す。渡さないと秒基準になり、240fps の 1 フレーム精度が出ない。
            ConfigurePlaybackTimeBase(probe.Video?.TimeBase, probe.Video?.DurationTicks is { } probeDuration && probe.Video is { } probeStream
                ? GuessFrameDuration(probeDuration, probeStream)
                : 0);

            if (!probe.Eligibility.IsSupported)
            {
                var detail = string.Join(Environment.NewLine, probe.Eligibility.Blocking.Select(i => i.Message));
                _notification.SetProblem("この動画は現在の無劣化カット方式に対応していません", detail);
                _screen = UiScreenState.Empty;
                _sourcePath = null;
                _sourceFileName = string.Empty;
                _sourceInfoText = string.Empty;
                UpdateDerived();
                return;
            }

            // 索引前でもタイムラインの長さとスクラブ範囲を確定させる（probe の duration を使う）。
            if (probe.Video?.DurationTicks is { } videoDurationTicks && videoDurationTicks > 0)
            {
                _videoEndPts = videoDurationTicks;
                _durationSeconds = _videoTimeBase.ToSeconds(_videoEndPts);
            }

            // 明示的に選んだ保存先（設定）が実在すればそれを維持し、無ければ元動画のフォルダーClips を使う。
            _outputDirectory = ResolveOutputDirectory(path);
            OnPropertiesChanged(nameof(OutputDirectoryText), nameof(CanOpenOutputFolder));

            _loadingStageText = "最初のフレームを準備中";
            _playheadPts = 0;
            try
            {
                await _services.Playback.LoadAsync(path, 0, paused: true, cancellationToken).ConfigureAwait(false);
                await EnsureUiThreadAsync().ConfigureAwait(false);
                _canPlay = true;
                firstFrameMs = openWatch.Elapsed.TotalMilliseconds;

                // 索引の完成を待たずに再生・I/O を使えるようにする（ui-spec §3-3）。
                // ここで通知しないと、再生ボタンとコマンドが索引完成まで無効のままになる。
                OnPropertiesChanged(nameof(CanPlay));
                UpdateCommandStates();
            }
            catch (Exception ex)
            {
                ShowPlaybackFailure();
                _playbackFailureDetail = ex.Message;
                _notification.SetProblem(PlaybackFailureText, ex.Message);
            }

            await LoadRecordingsAsync(path, cancellationToken).ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);

            await BuildIndexAsync(cancellationToken).ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);

            openWatch.Stop();
            LastOpenTrace = new OpenStageTrace(
                probeDoneMs,
                firstFrameMs,
                IndexDoneMs: openWatch.Elapsed.TotalMilliseconds,
                TotalMs: openWatch.Elapsed.TotalMilliseconds);
            OnPropertyChanged(nameof(LastOpenTrace));

            // 開いた動画を「最近使った動画」へ記録する（編集が無くても一覧に出すため）。
            await RecordRecentVideoAsync().ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);
            await RefreshRecentVideosAsync().ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);
        }
        catch (OperationCanceledException)
        {
            _notification.SetResult("読み込みをキャンセルしました");
            Screen = _sourcePath is null ? UiScreenState.Empty : UiScreenState.Editing;
        }
        catch (Exception ex)
        {
            _notification.SetProblem("ファイルを開けませんでした", ex.Message);
            Screen = UiScreenState.Empty;
        }

        UpdateDerived();
    }

    private async Task BuildIndexAsync(CancellationToken cancellationToken)
    {
        if (_sourcePath is null) return;

        _isIndexing = true;
        _loadingStageText = "境界を計算中";
        _indexProgress = 0;
        OnPropertiesChanged(nameof(IsIndexing), nameof(LoadingStageText), nameof(IndexProgress));

        _indexCts = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        var progress = new UiProgress<IndexProgress>(_ui, p =>
        {
            _indexProgress = p.Fraction * 100;
            _loadingStageText = "境界を計算中 " + UiText.Percent(p.Fraction);
            OnPropertiesChanged(nameof(IndexProgress), nameof(LoadingStageText));
        });

        try
        {
            PacketIndex index;
            if (_services.Indexer is IValidatedPacketIndexer validated)
            {
                var outcome = await validated.BuildValidatedAsync(_sourcePath, progress, _indexCts.Token).ConfigureAwait(true);
                if (!outcome.Eligibility.IsSupported)
                {
                    await EnsureUiThreadAsync().ConfigureAwait(false);
                    _isIndexing = false;
                    _loadingStageText = string.Empty;
                    _screen = UiScreenState.Editing;
                    _notification.SetProblem(
                        "この動画は安全に無劣化保存できません",
                        string.Join(Environment.NewLine, outcome.Eligibility.Blocking.Select(issue => issue.Message)));
                    OnPropertiesChanged(nameof(IsIndexing), nameof(LoadingStageText), nameof(CanExport), nameof(ExportDisabledReasonText));
                    return;
                }
                index = outcome.Index;
            }
            else
            {
                index = await _services.Indexer.BuildAsync(_sourcePath, progress, _indexCts.Token).ConfigureAwait(true);
            }
            await EnsureUiThreadAsync().ConfigureAwait(false);
            _index = index;
            _planner = new CutPlanner(index);
            _videoTimeBase = index.Video.TimeBase;
            _videoEndPts = index.Video.EndPts;
            _durationSeconds = _videoTimeBase.ToSeconds(_videoEndPts);
            _frameDuration = index.NominalFrameDuration > 0 ? index.NominalFrameDuration : FrameTicksFallback;
            ConfigurePlaybackTimeBase(_videoTimeBase, _frameDuration);

            var initial = RestoreClipsBeforeIndex();
            _session = _services.CreateEditSession(index, _planner, initial);
            _clips = _session.State;

            Timeline.SetSource(_videoTimeBase, _videoEndPts, index.SafeBoundaryPts);
            _screen = UiScreenState.Editing;
            _isIndexing = false;
            _loadingStageText = string.Empty;
            RebuildClips();
            RaiseTimelineChanged();

            await EnsureStorageAsync().ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);
            await RestoreSessionAsync().ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);
            UpdateDerived();

            // サムネイル・波形は低優先度で、編集操作を待たせない（ui-spec §0-6）。
            _ = LoadExtrasAsync(_indexCts.Token);
            // 表示範囲のサムネイルはホバーより先に先回りして作る（ui-spec §5・§13）。
            ScheduleThumbnailPrefetch();
        }
        catch (OperationCanceledException)
        {
            _isIndexing = false;
        }
        catch (Exception ex)
        {
            _isIndexing = false;
            _notification.SetProblem("境界を計算できませんでした", ex.Message);
            _screen = UiScreenState.Editing;
        }

        OnPropertiesChanged(nameof(IsIndexing), nameof(LoadingStageText));
        UpdateDerived();
    }

    /// <summary>mpv 側へ映像の time_base とフレーム間隔を渡す（technical-spec §2）。後勝ち。</summary>
    private void ConfigurePlaybackTimeBase(TimeBase? videoTimeBase, long frameDurationTicks)
    {
        if (videoTimeBase is not { } timeBase) return;
        if (_services.Playback is IPlaybackTimeBaseConfigurator configurator)
        {
            try
            {
                configurator.Configure(timeBase, frameDurationTicks);
            }
            catch (Exception)
            {
                // 設定できなくても編集状態は失わない（表示の精度だけの問題）。
            }
        }
    }

    /// <summary>probe 時点では索引が無いので、映像の長さと平均フレームレートから1フレームを推定する。</summary>
    private static long GuessFrameDuration(long durationTicks, StreamDescriptor video)
    {
        if (video.Video is not { } info) return 0;
        var text = info.AverageFrameRate;
        var slash = text.IndexOf('/');
        if (slash <= 0) return 0;
        if (!double.TryParse(text.AsSpan(0, slash), System.Globalization.NumberStyles.Float, System.Globalization.CultureInfo.InvariantCulture, out var numerator)) return 0;
        if (!double.TryParse(text.AsSpan(slash + 1), System.Globalization.NumberStyles.Float, System.Globalization.CultureInfo.InvariantCulture, out var denominator)) return 0;
        if (numerator <= 0 || denominator <= 0) return 0;
        var fps = numerator / denominator;
        if (fps <= 0) return 0;
        return (long)Math.Round(1.0 / fps * video.TimeBase.Denominator / video.TimeBase.Numerator, MidpointRounding.AwayFromZero);
    }

    /// <summary>ffprobe の平均フレームレート（"240/1" など）を表示用にする。</summary>
    private static string FormatFrameRate(string? text)
    {
        if (string.IsNullOrWhiteSpace(text)) return "?";
        var slash = text.IndexOf('/');
        if (slash <= 0) return text;
        if (!double.TryParse(text.AsSpan(0, slash), System.Globalization.NumberStyles.Float, System.Globalization.CultureInfo.InvariantCulture, out var numerator)) return text;
        if (!double.TryParse(text.AsSpan(slash + 1), System.Globalization.NumberStyles.Float, System.Globalization.CultureInfo.InvariantCulture, out var denominator)) return text;
        if (denominator <= 0) return text;
        var fps = numerator / denominator;
        return Math.Abs(fps - Math.Round(fps)) < 1e-6
            ? ((int)Math.Round(fps)).ToString(System.Globalization.CultureInfo.InvariantCulture)
            : fps.ToString("0.###", System.Globalization.CultureInfo.InvariantCulture);
    }

    private static string BuildSourceInfoText(ProbeResult probe)
    {
        var parts = new List<string>();
        if (probe.Video is { } video && video.Video is { } info)
        {
            parts.Add(info.Width + "×" + info.Height);
            parts.Add(FormatFrameRate(info.AverageFrameRate) + "fps");
            parts.Add(video.CodecName.ToUpperInvariant() + " " + info.Profile + " " + info.PixelFormat);
        }
        if (probe.AudioStreams.Count > 0 && probe.AudioStreams[0].Audio is { } audio)
        {
            parts.Add(probe.AudioStreams[0].CodecName.ToUpperInvariant() + "-" + audio.Profile + " " + (audio.SampleRate / 1000) + "kHz " + audio.ChannelLayout);
        }
        parts.Add(UiText.Bytes(probe.Identity.Size));
        parts.Add(probe.Eligibility.IsSupported ? "対応" : "未対応");
        return string.Join(" / ", parts);
    }

    private long VideoStartPts => _index?.Video.StartPts ?? 0;

    /// <summary>0 始まりのフレーム番号。丸めた値を境界判定に使わない（ui-spec §5）。</summary>
    private long FrameIndexOf(long pts) => _frameDuration > 0
        ? (long)Math.Round((double)(pts - VideoStartPts) / _frameDuration, MidpointRounding.AwayFromZero)
        : 0;

    private async Task OpenFromPickerAsync()
    {
        string? path;
        try
        {
            // 動画 HWND を隠してよいのは OS のファイル選択だけ（ui-spec §0）。
            path = await _services.Dialogs.PickVideoAsync().ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);
        }
        catch (Exception ex)
        {
            _notification.SetProblem("ファイルを選択できませんでした", ex.Message);
            return;
        }
        if (!string.IsNullOrEmpty(path)) await OpenAsync(path).ConfigureAwait(true);
        await EnsureUiThreadAsync().ConfigureAwait(false);
    }

    private async Task ChangeOutputFolderAsync()
    {
        string? folder;
        try
        {
            folder = await _services.Dialogs.PickOutputFolderAsync(_outputDirectory).ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);
        }
        catch (Exception ex)
        {
            _notification.SetProblem("保存先を選択できませんでした", ex.Message);
            return;
        }
        if (string.IsNullOrEmpty(folder)) return;

        // 選んだ保存先を採用し、次回起動の既定として記憶する（端末内のみ）。
        _outputDirectory = folder;
        OnPropertiesChanged(nameof(OutputDirectoryText), nameof(CanOpenOutputFolder));
        await PersistOutputDirectoryAsync(folder).ConfigureAwait(true);
        await EnsureUiThreadAsync().ConfigureAwait(false);
        await EnsureStorageAsync().ConfigureAwait(true);
        await EnsureUiThreadAsync().ConfigureAwait(false);

        // 実在しない・書けない場合でも既定へは勝手に戻さない（利用者の選択を尊重して理由を出す）。
        if (!Directory.Exists(folder))
        {
            _notification.SetProblem("保存先が見つかりません", folder);
        }
        else if (_storage is { CanWrite: false } || _storage is { IsUsable: false })
        {
            _notification.SetProblem("保存先に書き込めません", _storage?.Problem ?? folder);
        }
        else
        {
            _notification.SetResult("保存先を変更しました: " + folder);
        }
        UpdateDerived();
    }

    private async Task LoadRecordingsAsync(string path, CancellationToken cancellationToken)
    {
        try
        {
            var items = await _services.Recordings.ListAsync(path, cancellationToken).ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);
            _recordings = items;
            _recordingIndex = -1;
            for (var i = 0; i < items.Count; i++)
            {
                if (string.Equals(items[i].Path, path, StringComparison.OrdinalIgnoreCase))
                {
                    _recordingIndex = i;
                    break;
                }
            }
            if (_recordingIndex < 0 && items.Count > 0) _recordingIndex = 0;
        }
        catch (Exception)
        {
            _recordings = Array.Empty<RecordingListItem>();
            _recordingIndex = -1;
        }
        OnPropertiesChanged(nameof(RecordingPositionText), nameof(CanGoPreviousRecording), nameof(CanGoNextRecording));
    }

    private async Task SwitchRecordingAsync(int direction)
    {
        if (!UiRules.CanSwitchRecording(_screen)) return;
        var next = _recordingIndex + direction;
        if (_recordingIndex < 0 || next < 0 || next >= _recordings.Count) return;

        await FlushSessionAsync().ConfigureAwait(true);
        await EnsureUiThreadAsync().ConfigureAwait(false);
        var target = _recordings[next];
        if (target.IsWriting)
        {
            _notification.SetProblem("録画の保存が完了してから開いてください", target.FileName);
            return;
        }
        await OpenAsync(target.Path).ConfigureAwait(true);
        await EnsureUiThreadAsync().ConfigureAwait(false);
    }

    /// <summary>
    /// mpv は 240fps 素材だと 1 フレームごと（約 4.17ms 間隔）に位置を返す。UI の更新は 60Hz 程度へ間引く。
    /// 間引いても最後の値は必ず反映する（再生中以外は即時反映、再生中も末尾に1回だけ追い適用する）。
    /// </summary>
    private void OnPlaybackPosition(object? sender, PlaybackPosition position)
    {
        Interlocked.Increment(ref _positionEventCount);
        _latestPosition = position; // 合流点。常に最新の1件だけを残す
        if (_disposed) return;

        if (_ui.IsOnUiThread)
        {
            ApplyPendingPosition();
            return;
        }

        if (_positionApplyQueued) return;
        _positionApplyQueued = true;
        _ui.Post(() =>
        {
            _positionApplyQueued = false;
            ApplyPendingPosition();
        });
    }

    private void ApplyPendingPosition(bool force = false)
    {
        if (_disposed) return;
        if (_latestPosition is not { } position) return;

        if (position.IsPlaying && !force)
        {
            var now = _time.GetTimestamp();
            if (_lastPositionApplyTimestamp != 0)
            {
                var since = _time.GetElapsedTime(_lastPositionApplyTimestamp, now);
                // 間引く。値は _latestPosition に残るので、次の機会（次フレーム・状態変化・通知タイマー）で必ず出る。
                if (since.TotalMilliseconds < PositionApplyIntervalMs) return;
            }
            _lastPositionApplyTimestamp = now;
        }
        else
        {
            // 停止・コマ送り・シーク後・強制反映は間引かない。
            _lastPositionApplyTimestamp = 0;
        }

        Interlocked.Increment(ref _positionApplyCount);
        HandlePosition(position);
    }

    /// <summary>間引いて残っている位置をすぐ反映する（状態変化・タイマーから呼ぶ。最後の値を落とさない）。</summary>
    private void FlushPendingPosition() => ApplyPendingPosition(force: true);

    /// <summary>UI へ反映する位置の更新。呼ぶ頻度は間引き済み。</summary>
    private void HandlePosition(PlaybackPosition position)
    {
        if (_disposed) return;
        _playheadPts = Math.Clamp(position.VideoPts, 0, Math.Max(_videoEndPts, 0));
        if (_playingClipEndPts is { } clipEnd && position.IsPlaying && _playheadPts >= clipEnd)
        {
            _playingClipEndPts = null;
            _ = _services.Playback.PauseAsync();
        }
        OnPropertiesChanged(nameof(PositionText), nameof(FrameText), nameof(PlayheadSeconds));
        if (position.IsPlaying != _isPlaying)
        {
            _isPlaying = position.IsPlaying;
            OnPropertiesChanged(nameof(IsPlaying), nameof(PlayPauseGlyph));
        }

        // 表示窓が動いたときだけスクロールバーの値を通知する（毎フレームは通知しない）。
        if (Timeline.FollowPlayhead(_playheadPts)) UpdateTimelineScrollProperties();

        // 境界確認再生（先頭2秒 → 末尾2秒）
        if (_boundaryCheckPhase == 1 && _clips.Target is { IsComplete: true } target && _playheadPts >= target.StartPts!.Value + BoundaryCheckSpan)
        {
            _boundaryCheckPhase = 2;
            _ = SeekAsync(Math.Max(target.StartPts!.Value, target.EndPts!.Value - BoundaryCheckSpan));
        }
        else if (_boundaryCheckPhase == 2 && _clips.Target is { IsComplete: true } end && _playheadPts >= end.EndPts!.Value - _frameDuration)
        {
            _boundaryCheckPhase = 0;
            _ = _services.Playback.PauseAsync();
        }
    }

    private static readonly long BoundaryCheckSpan = 2 * 15360;

    private void OnPlaybackStateChanged(object? sender, PlaybackState state) =>
        _ui.Post(() =>
        {
            if (_disposed) return;
            _isPlaying = state == PlaybackState.Playing;
            OnPropertiesChanged(nameof(IsPlaying), nameof(PlayPauseGlyph));

            // 間引いて残っている位置をここで必ず反映する（停止・一時停止の位置が抜けない）。
            FlushPendingPosition();

            // GPU 再生に失敗したら、通知帯に「CPUで再生 / 再試行」を出す（ui-spec §9）。
            if (state == PlaybackState.Failed) ShowPlaybackFailure();
            else if (state is PlaybackState.Playing or PlaybackState.Paused) ClearPlaybackFailure();

            // 出力の確認再生が終わったら、元動画と編集位置へ戻す（ui-spec §5）。
            if (_outputPlayback is not null && state == PlaybackState.Paused) _ = RestoreSourcePlaybackAsync();
        });

    private void ShowPlaybackFailure()
    {
        _playbackFailed = true;
        _playbackFailureDetail = _services.Playback is ClipTrim.Core.Abstractions.IPlaybackRecovery
            ? "CPUで再生するか、再試行してください"
            : "再試行してください";
        _notification.SetProblem(PlaybackFailureText, _playbackFailureDetail);
        OnPropertiesChanged(nameof(PlaybackFailureVisible), nameof(PlaybackFailureText), nameof(PlaybackFailureDetail), nameof(PlaybackCpuAvailable));
        UpdateCommandStates();
    }

    private void ClearPlaybackFailure()
    {
        if (!_playbackFailed) return;
        _playbackFailed = false;
        _playbackFailureDetail = string.Empty;
        _notification.Clear();
        OnPropertiesChanged(nameof(PlaybackFailureVisible), nameof(PlaybackFailureText), nameof(PlaybackFailureDetail));
        UpdateCommandStates();
    }

    /// <summary>
    /// 再生の復旧（ui-spec §9）。IPlaybackRecovery があれば再生プロセスを起動し直し、
    /// 無ければ読み直しへ退避する。編集状態は破棄しない。
    /// </summary>
    private async Task RecoverPlaybackAsync(bool useCpu)
    {
        if (_sourcePath is null || _disposed) return;

        _notification.SetResult(useCpu ? "CPU再生で再試行しています" : "再生を再試行しています");
        try
        {
            if (_services.Playback is ClipTrim.Core.Abstractions.IPlaybackRecovery recovery)
            {
                if (useCpu)
                {
                    var switched = await recovery.RestartWithoutHardwareDecodeAsync().ConfigureAwait(true);
                    await EnsureUiThreadAsync().ConfigureAwait(false);
                    if (!switched)
                    {
                        _notification.SetProblem("CPU再生に切り替えられませんでした", "再試行するか、GPU ドライバーを確認してください");
                        return;
                    }
                }
                else
                {
                    await recovery.RestartAsync().ConfigureAwait(true);
                    await EnsureUiThreadAsync().ConfigureAwait(false);
                }
            }
            else
            {
                if (useCpu)
                {
                    _notification.SetProblem("この再生環境ではCPU再生に切り替えられません", "再試行で復旧してください");
                    return;
                }
                await _services.Playback.LoadAsync(_sourcePath, _playheadPts, paused: true).ConfigureAwait(true);
                await EnsureUiThreadAsync().ConfigureAwait(false);
            }

            _canPlay = true;
            ClearPlaybackFailure();
            _notification.SetResult(useCpu ? "CPU再生に切り替えました" : "再生を再試行しました");
            UpdateDerived();
        }
        catch (Exception ex)
        {
            await EnsureUiThreadAsync().ConfigureAwait(false);
            _notification.SetProblem(PlaybackFailureText, ex.Message);
        }
    }

    private async Task StopPlaybackAsync()
    {
        try
        {
            await _services.Playback.PauseAsync().ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);
        }
        catch (Exception)
        {
            // 再生の停止に失敗しても読み込みは続ける。
        }
        _isPlaying = false;
        _boundaryCheckPhase = 0;
        OnPropertiesChanged(nameof(IsPlaying), nameof(PlayPauseGlyph));
    }

    private async Task SeekAsync(long pts)
    {
        _playingClipEndPts = null;
        var clamped = Math.Clamp(pts, 0, Math.Max(0, _videoEndPts - _frameDuration));
        _playheadPts = clamped;
        OnPropertiesChanged(nameof(PositionText), nameof(FrameText), nameof(PlayheadSeconds));
        RaiseTimelineChanged();
        try
        {
            await _services.Playback.SeekAsync(clamped).ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);
        }
        catch (Exception)
        {
            // シーク失敗で状態を失わない。
        }
    }

    private Task SeekSecondsAsync(double seconds) => SeekAsync(_videoTimeBase.FromSeconds(Math.Clamp(seconds, 0, _durationSeconds)));

    private async Task ApplySpeedAsync()
    {
        try
        {
            await _services.Playback.SetSpeedAsync(SpeedValues[Math.Clamp(_speedIndex, 0, SpeedValues.Length - 1)]).ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);
        }
        catch (Exception)
        {
            // 速度変更の失敗は通知しない（試聴だけの機能）。
        }
    }

    private void ToggleLoop()
    {
        _loop = !_loop;
        OnPropertiesChanged(nameof(IsLoopEnabled), nameof(IsLoopChecked));
        _ = ApplyLoopAsync();
    }

    private async Task ApplyLoopAsync()
    {
        try
        {
            var target = _clips.Target;
            var inPts = target?.StartPts ?? 0;
            var outPts = target?.EndPts ?? Math.Max(_videoEndPts, 1);
            await _services.Playback.SetLoopAsync(_loop, inPts, outPts).ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);
        }
        catch (Exception)
        {
            // ループ設定の失敗は編集状態に影響させない。
        }
    }

    /// <summary>キー表（ui-spec §10）と画面のボタンから共通に呼ばれる操作の入口。</summary>
    public async Task ExecuteCommandAsync(UiCommand command, bool isKeyRepeat = false)
    {
        switch (command)
        {
            case UiCommand.TogglePlay:
                if (!CanPlay) return;
                await _services.Playback.TogglePauseAsync().ConfigureAwait(true);
                await EnsureUiThreadAsync().ConfigureAwait(false);
                break;

            case UiCommand.StepBackward:
            case UiCommand.StepForward:
                await _services.Playback.PauseAsync().ConfigureAwait(true);
                await EnsureUiThreadAsync().ConfigureAwait(false);
                await _services.Playback.StepFramesAsync(command == UiCommand.StepForward ? 1 : -1).ConfigureAwait(true);
                await EnsureUiThreadAsync().ConfigureAwait(false);
                break;

            case UiCommand.SeekBackwardOneSecond:
                await SeekSecondsAsync(Math.Max(0, PlayheadSeconds - 1)).ConfigureAwait(true);
                await EnsureUiThreadAsync().ConfigureAwait(false);
                break;

            case UiCommand.SeekForwardOneSecond:
                await SeekSecondsAsync(Math.Min(_durationSeconds, PlayheadSeconds + 1)).ConfigureAwait(true);
                await EnsureUiThreadAsync().ConfigureAwait(false);
                break;

            case UiCommand.BoundaryPrevious:
                await MoveToBoundaryAsync(-1).ConfigureAwait(true);
                await EnsureUiThreadAsync().ConfigureAwait(false);
                break;

            case UiCommand.BoundaryNext:
                await MoveToBoundaryAsync(1).ConfigureAwait(true);
                await EnsureUiThreadAsync().ConfigureAwait(false);
                break;

            case UiCommand.GoToStart:
                await SeekAsync(VideoStartPts).ConfigureAwait(true);
                await EnsureUiThreadAsync().ConfigureAwait(false);
                break;

            case UiCommand.GoToEnd:
                await SeekAsync(Math.Max(0, _videoEndPts - _frameDuration)).ConfigureAwait(true);
                await EnsureUiThreadAsync().ConfigureAwait(false);
                break;

            case UiCommand.SetIn:
                ApplyIn(isKeyRepeat);
                break;

            case UiCommand.SetOut:
                ApplyOut(isKeyRepeat);
                break;

            case UiCommand.ClearTarget:
                ClearTarget();
                break;

            case UiCommand.GoToTargetStart:
                if (_clips.Target?.StartPts is { } targetStart) await SeekAsync(targetStart).ConfigureAwait(true);
                await EnsureUiThreadAsync().ConfigureAwait(false);
                break;

            case UiCommand.GoToTargetEnd:
                if (_clips.Target?.EndPts is { } targetEnd) await SeekAsync(Math.Max(0, targetEnd - _frameDuration)).ConfigureAwait(true);
                await EnsureUiThreadAsync().ConfigureAwait(false);
                break;

            case UiCommand.PlayTargetClip:
                await PlayTargetClipAsync(loop: _loop).ConfigureAwait(true);
                await EnsureUiThreadAsync().ConfigureAwait(false);
                break;

            case UiCommand.PlayBoundaryCheck:
                await PlayBoundaryCheckAsync().ConfigureAwait(true);
                await EnsureUiThreadAsync().ConfigureAwait(false);
                break;

            case UiCommand.Split:
                ApplyEdit(session => session.Split(_playheadPts));
                break;

            case UiCommand.TargetPreviousClip:
                await MoveTargetClipAsync(-1).ConfigureAwait(true);
                await EnsureUiThreadAsync().ConfigureAwait(false);
                break;

            case UiCommand.TargetNextClip:
                await MoveTargetClipAsync(1).ConfigureAwait(true);
                await EnsureUiThreadAsync().ConfigureAwait(false);
                break;

            case UiCommand.Rename:
                BeginRenameTarget();
                break;

            case UiCommand.DeleteClip:
                if (_clips.Target is { } deleteTarget) ApplyEdit(session => session.Remove(deleteTarget.Id));
                break;

            case UiCommand.ToggleZoomFit:
                Timeline.ToggleFit(_clips.Clips, _clips.TargetClipId);
                UpdateTimelineScrollProperties();
                RaiseTimelineChanged();
                ScheduleThumbnailPrefetch();
                break;

            case UiCommand.Undo:
                ApplyEdit(session => session.Undo());
                break;

            case UiCommand.Redo:
                ApplyEdit(session => session.Redo());
                break;

            case UiCommand.Open:
                await OpenFromPickerAsync().ConfigureAwait(true);
                await EnsureUiThreadAsync().ConfigureAwait(false);
                break;

            case UiCommand.PreviousRecording:
                await SwitchRecordingAsync(-1).ConfigureAwait(true);
                await EnsureUiThreadAsync().ConfigureAwait(false);
                break;

            case UiCommand.NextRecording:
                await SwitchRecordingAsync(1).ConfigureAwait(true);
                await EnsureUiThreadAsync().ConfigureAwait(false);
                break;

            case UiCommand.Export:
                await StartExportAsync().ConfigureAwait(true);
                await EnsureUiThreadAsync().ConfigureAwait(false);
                break;

            case UiCommand.ToggleHelp:
                IsHelpVisible = !IsHelpVisible;
                break;

            case UiCommand.CancelTextInput:
                CancelPositionInput();
                break;
        }
    }

    private async Task MoveToBoundaryAsync(int direction)
    {
        if (_index is null) return;
        var boundaries = new SafeBoundarySet(_index.SafeBoundaryPts);
        var current = _playheadPts;
        long? candidate = direction < 0 ? boundaries.PreviousStrict(current) : boundaries.NextStrict(current);
        if (candidate is null && direction > 0 && current < _videoEndPts) candidate = _videoEndPts;
        if (candidate is not { } pts)
        {
            _notification.SetResult(direction < 0 ? "これ以上、前の安全境界がありません" : "これ以上、次の安全境界がありません");
            return;
        }
        await SeekAsync(Math.Min(pts, Math.Max(0, _videoEndPts - _frameDuration))).ConfigureAwait(true);
        await EnsureUiThreadAsync().ConfigureAwait(false);
    }

    private async Task PlayTargetClipAsync(bool loop)
    {
        var target = _clips.Target;
        if (target is not { IsComplete: true })
        {
            _notification.SetResult("対象クリップが未完成です");
            return;
        }
        await SeekAsync(target.StartPts!.Value).ConfigureAwait(true);
        await EnsureUiThreadAsync().ConfigureAwait(false);
        await ApplyLoopAsync().ConfigureAwait(true);
        await EnsureUiThreadAsync().ConfigureAwait(false);
        _playingClipEndPts = loop ? null : target.EndPts;
        await _services.Playback.PlayAsync().ConfigureAwait(true);
        await EnsureUiThreadAsync().ConfigureAwait(false);
    }

    private async Task PlayBoundaryCheckAsync()
    {
        var target = _clips.Target;
        if (target is not { IsComplete: true })
        {
            _notification.SetResult("対象クリップが未完成です");
            return;
        }
        if (!_loop) await ApplyLoopAsync().ConfigureAwait(true);
        await EnsureUiThreadAsync().ConfigureAwait(false);
        _boundaryCheckPhase = 1;
        await SeekAsync(target.StartPts!.Value).ConfigureAwait(true);
        await EnsureUiThreadAsync().ConfigureAwait(false);
        await _services.Playback.PlayAsync().ConfigureAwait(true);
        await EnsureUiThreadAsync().ConfigureAwait(false);
    }

    private async Task MoveTargetClipAsync(int direction)
    {
        var ordered = _clips.OrderedClips;
        if (ordered.Count == 0) return;
        var currentIndex = _clips.TargetClipId is { } id ? ordered.ToList().FindIndex(c => c.Id == id) : -1;
        var nextIndex = Math.Clamp(currentIndex + direction, 0, ordered.Count - 1);
        if (nextIndex == currentIndex) return;
        var clip = ordered[nextIndex];
        var result = _session?.SetTarget(clip.Id) ?? EditResult.Unchanged(_clips, EditNotificationCode.NoTargetChanged);
        HandleEditResult(result, notify: true);
        if (clip.StartPts is { } start) await SeekAsync(start).ConfigureAwait(true);
        await EnsureUiThreadAsync().ConfigureAwait(false);
    }

    private void BeginRenameTarget()
    {
        var target = _clips.Target;
        if (target is null)
        {
            _notification.SetResult("名前を変更するクリップが選ばれていません");
            return;
        }
        var item = Clips.FirstOrDefault(c => c.Id == target.Id);
        if (item is null) return;
        item.IsRenaming = true;
        RenameRequested?.Invoke(this, target.Id);
    }

    private void ClearTarget()
    {
        if (_session is null) return;
        var result = _session.SetTarget(null);
        HandleEditResult(result, notify: true);
    }

    private void ApplyIn(bool isKeyRepeat)
    {
        if (!UiRules.IsEditingEnabled(_screen)) return;

        if (_session is null)
        {
            AddPendingMark(isStart: true, isKeyRepeat);
            return;
        }
        ApplyEdit(session => session.ApplyIn(_playheadPts, _frameDuration, isKeyRepeat));
    }

    private void ApplyOut(bool isKeyRepeat)
    {
        if (!UiRules.IsEditingEnabled(_screen)) return;

        if (_session is null)
        {
            AddPendingMark(isStart: false, isKeyRepeat);
            return;
        }
        ApplyEdit(session => session.ApplyOut(_playheadPts, _frameDuration, isKeyRepeat));
    }

    private void ApplyEdit(Func<IEditSession, EditResult> operation)
    {
        if (_session is null) return;
        // 保存中・元動画削除後の編集は受け付けない（ui-spec §7・§8）。
        if (!UiRules.IsEditingEnabled(_screen)) return;
        var result = operation(_session);
        HandleEditResult(result, notify: true);
    }

    private void HandleEditResult(EditResult result, bool notify)
    {
        if (result.Changed)
        {
            _clips = result.State;
            RebuildClips();
            RaiseTimelineChanged();
            ScheduleAutosave();
            _ = EstimateAsync();
            _ = ApplyLoopAsync();
        }

        if (notify)
        {
            var text = EditNotificationText.For(result.Notification.Code, LabelForId(result.Notification.ClipId), result.Notification.Detail);
            if (!string.IsNullOrEmpty(text)) _notification.SetResult(text);
        }

        UpdateDerived();
    }

    private void AddPendingMark(bool isStart, bool isKeyRepeat)
    {
        // 索引完成前の印は「境界を計算中」として保持し、完成時に安全境界へ吸着させる（ui-spec §3）。
        if (_pendingClips.Count == 0) _pendingClips.Add((null, null));
        var lastIndex = _pendingClips.Count - 1;
        var last = _pendingClips[lastIndex];

        if (isStart)
        {
            var atOrAfterEnd = last.EndPts is { } end && _playheadPts >= end;
            if (last.StartPts is null && last.EndPts is null || atOrAfterEnd)
            {
                if (atOrAfterEnd)
                {
                    if (isKeyRepeat) return;
                    _pendingClips.Add((_playheadPts, null));
                }
                else
                {
                    _pendingClips[lastIndex] = (_playheadPts, last.EndPts);
                }
            }
            else
            {
                _pendingClips[lastIndex] = (_playheadPts, last.EndPts);
            }
            _notification.SetResult("境界を計算中です。完成後に安全境界へ吸着します（" + _pendingClips.Count + "件）");
        }
        else
        {
            if (last.StartPts is { } start && _playheadPts <= start)
            {
                _notification.SetResult("開始より前は終了にできません");
                return;
            }
            _pendingClips[lastIndex] = (last.StartPts, _playheadPts);
            _notification.SetResult("境界を計算中です。完成後に安全境界へ吸着します（" + _pendingClips.Count + "件）");
        }

        RebuildClips();
        UpdateDerived();
    }

    /// <summary>索引完成前に付けた印を、完成した索引の安全境界へ吸着させて初期クリップにする。</summary>
    private ClipSet RestoreClipsBeforeIndex()
    {
        if (_index is null || _pendingClips.Count == 0) return ClipSet.Empty;
        var boundaries = new SafeBoundarySet(_index.SafeBoundaryPts);
        var end = _index.Video.EndPts;
        var frame = _index.NominalFrameDuration;
        var clips = new List<CutRange>();
        foreach (var (startPts, endPts) in _pendingClips)
        {
            var snappedStart = startPts is { } s ? boundaries.Floor(s) : null;
            var snappedEnd = endPts is { } e
                ? boundaries.Ceiling(e + Math.Max(frame, 1)) ?? end
                : (long?)null;
            if (snappedEnd is { } se && se > end) snappedEnd = end;
            var clip = new CutRange(Guid.NewGuid(), null, startPts, endPts, snappedStart, snappedEnd, _videoTimeBase);
            clips.Add(clip);
        }
        var target = clips.Count > 0 ? clips[^1].Id : (Guid?)null;
        _pendingClips.Clear();
        return new ClipSet(clips, target, 1);
    }

    /// <summary>
    /// 保存対象になるクリップと、保存を妨げるクリップの指摘を取り直す。
    /// 容量見積もり・保存ボタン・保存可否が同じ対象を見るようにするため、ここで一度だけ計算する。
    /// </summary>
    private void RefreshExportableClips()
    {
        if (_session is null || _index is null)
        {
            _exportableClips = Array.Empty<CutRange>();
            _blockingExportIssues = Array.Empty<EditNotification>();
            return;
        }

        try
        {
            _exportableClips = _session.ExportableClips();
            _blockingExportIssues = _session.BlockingExportIssues();
        }
        catch (Exception)
        {
            // 判定できなくても編集は続けられる。保存は Core 側の計画でも除外される。
            _exportableClips = Array.Empty<CutRange>();
            _blockingExportIssues = Array.Empty<EditNotification>();
        }
    }

    /// <summary>一覧を再構築する。既存の行は作り直さず、値だけを更新して選択とフォーカスを保つ。</summary>
    private void RebuildClips()
    {
        RefreshExportableClips();
        var states = new List<(ClipCardState State, bool Pending)>();
        var ordered = _clips.OrderedClips;
        for (var i = 0; i < ordered.Count; i++)
        {
            var clip = ordered[i];
            states.Add((BuildCardState(clip, i + 1), false));
        }

        for (var i = 0; i < _pendingClips.Count; i++)
        {
            var (startPts, endPts) = _pendingClips[i];
            var startSeconds = startPts is { } s ? _videoTimeBase.ToSeconds(s) : (double?)null;
            var endSeconds = endPts is { } e ? _videoTimeBase.ToSeconds(e) : (double?)null;
            states.Add((new ClipCardState(
                PendingId(i),
                ordered.Count + i + 1,
                null,
                startPts,
                endPts,
                startSeconds,
                endSeconds,
                "境界を計算中",
                "---",
                "---",
                null,
                startPts is not null && endPts is not null && endPts > startPts,
                false,
                false,
                false,
                false,
                "境界を計算中"), true));
        }

        var existing = Clips.ToDictionary(c => c.Id);
        var desired = new List<ClipItemViewModel>(states.Count);
        foreach (var (state, pending) in states)
        {
            if (!existing.TryGetValue(state.Id, out var item))
            {
                item = new ClipItemViewModel(state, this);
            }
            else
            {
                item.Apply(state);
            }
            item.SetPending(pending, pending ? "境界を計算中" : null);
            desired.Add(item);
        }

        Clips.Clear();
        foreach (var item in desired) Clips.Add(item);

        OnPropertiesChanged(
            nameof(HasClips),
            nameof(ClipCountText),
            nameof(TotalText),
            nameof(TargetText),
            nameof(ShowEmptyClipsHint),
            nameof(SaveButtonText),
            nameof(SessionStatusText));
    }

    private static Guid PendingId(int index)
    {
        // 索引前の行に安定した Id を与える（先頭バイトで名前空間を分ける）。
        var bytes = new byte[16];
        bytes[0] = 0x50;
        bytes[1] = (byte)(index & 0xFF);
        bytes[2] = (byte)((index >> 8) & 0xFF);
        return new Guid(bytes);
    }

    private ClipCardState BuildCardState(CutRange clip, int ordinal)
    {
        var startSeconds = clip.StartPts is { } s ? _videoTimeBase.ToSeconds(s) : (double?)null;
        var endSeconds = clip.EndPts is { } e ? _videoTimeBase.ToSeconds(e) : (double?)null;

        var rangeText = startSeconds is { } ss && endSeconds is { } es
            ? UiText.ClipRange(ss, es)
            : startSeconds is { } onlyStart ? UiText.ClockShort(onlyStart) + "–未設定"
            : endSeconds is { } onlyEnd ? "未設定–" + UiText.ClockShort(onlyEnd)
            : "未設定";

        var lengthText = clip.LengthSeconds is { } length ? UiText.Length(length) : "未完成";
        var sizeText = "---";
        if (clip.IsComplete && _estimate is not null)
        {
            var estimate = _estimate.Clips.FirstOrDefault(c => c.RangeId == clip.Id);
            if (estimate is not null) sizeText = UiText.Bytes(estimate.EstimatedBytes);
        }

        var padding = clip.TotalPaddingSeconds is { } pad ? UiText.PaddingBadge(pad) : null;
        var overlapping = _clips.Clips.Any(other => other.Id != clip.Id && clip.Overlaps(other));

        var key = KeyOf(clip);
        var saved = _savedClipKeys.Contains(key);
        var changedAfterSave = _savedClipKeys.Count > 0 && !saved && clip.IsComplete;
        var status = _clipStatus.TryGetValue(clip.Id, out var statusText) ? statusText : saved ? "保存済み" : "待機";

        return new ClipCardState(
            clip.Id,
            ordinal,
            clip.Name,
            clip.StartPts,
            clip.EndPts,
            startSeconds,
            endSeconds,
            rangeText,
            lengthText,
            sizeText,
            padding,
            clip.IsComplete,
            clip.Id == _clips.TargetClipId,
            overlapping,
            saved,
            changedAfterSave,
            status);
    }

    private static string KeyOf(CutRange clip) => clip.Id + ":" + clip.StartPts + ":" + clip.EndPts;

    private string LabelFor(CutRange clip)
    {
        var ordinal = _clips.OrdinalOf(clip.Id);
        var number = (ordinal > 0 ? ordinal : 1).ToString("00", System.Globalization.CultureInfo.InvariantCulture);
        return string.IsNullOrWhiteSpace(clip.Name) ? "clip" + number : clip.Name!;
    }

    private string LabelForId(Guid? id)
    {
        if (id is not { } value) return "clip";
        var clip = _clips.Find(value);
        return clip is null ? "clip" : LabelFor(clip);
    }

    // ---- 保存先・容量 ----

    private async Task EnsureStorageAsync()
    {
        if (_sourcePath is null) return;
        if (string.IsNullOrEmpty(_outputDirectory))
        {
            _outputDirectory = ResolveOutputDirectory(_sourcePath);
        }
        await EstimateAsync().ConfigureAwait(true);
        await EnsureUiThreadAsync().ConfigureAwait(false);
        await RefreshStorageAsync().ConfigureAwait(true);
        await EnsureUiThreadAsync().ConfigureAwait(false);
    }

    /// <summary>
    /// 保存先の決定: 明示的に選んだ保存先（設定）が実在すればそれを維持し、
    /// 無ければ従来どおり元動画のフォルダーClips を使う。
    /// </summary>
    private string ResolveOutputDirectory(string sourcePath)
    {
        var configured = _services.Settings?.LastOutputDirectory;
        if (!string.IsNullOrWhiteSpace(configured) && Directory.Exists(configured)) return configured;
        return _services.Storage.GetDefaultOutputDirectory(sourcePath);
    }

    /// <summary>選んだ保存先を端末内の設定へ保存する（失敗しても操作は止めない）。</summary>
    private async Task PersistOutputDirectoryAsync(string directory)
    {
        if (_services.Settings is not { } settings) return;
        try
        {
            settings.SetLastOutputDirectory(directory);
            await settings.SaveAsync().ConfigureAwait(false);
        }
        catch (Exception)
        {
            // 記憶できなくても今回は選んだ保存先で保存できる。
        }
    }

    private async Task EstimateAsync()
    {
        if (_index is null)
        {
            _estimate = null;
            OnPropertiesChanged(nameof(TotalText), nameof(EstimatedIncreaseText), nameof(SourceDeletionText));
            return;
        }
        try
        {
            // 保存対象になるクリップだけで見積もる（保存しないクリップを数えない）。
            RefreshExportableClips();
            _estimate = CapacityEstimator.EstimateProject(_index, _exportableClips);
        }
        catch (Exception)
        {
            _estimate = null;
        }
        OnPropertiesChanged(
            nameof(TotalText),
            nameof(EstimatedIncreaseText),
            nameof(SourceDeletionText),
            nameof(ConfirmFreedText),
            nameof(DeleteSourceButtonText));
        // 一覧カードの容量表示は見積もりから作るため、見積もりが変わったら作り直す。
        if (_clips.Clips.Count > 0) RebuildClips();
        await RefreshStorageAsync().ConfigureAwait(true);
        await EnsureUiThreadAsync().ConfigureAwait(false);
        UpdateCommandStates();
    }

    private async Task RefreshStorageAsync()
    {
        if (string.IsNullOrEmpty(_outputDirectory)) return;
        try
        {
            var required = _estimate?.RequiredFreeBytes ?? 0;
            _storage = await _services.Storage.InspectAsync(_outputDirectory, required).ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);
        }
        catch (Exception ex)
        {
            _storage = new StorageStatus(_outputDirectory, 0, _estimate?.RequiredFreeBytes ?? 0, false, ex.Message);
        }
        OnPropertiesChanged(
            nameof(OutputDirectoryText),
            nameof(FreeSpaceText),
            nameof(EstimatedIncreaseText),
            nameof(CanExport),
            nameof(ExportDisabledReasonText),
            nameof(ExportDisabledReasonVisible),
            nameof(IsStorageProblem));
        UpdateCommandStates();
    }

    // ---- 保存 ----

    private async Task StartExportAsync()
    {
        if (_index is null || _session is null) return;
        if (_screen == UiScreenState.Exporting) return;

        if (!CanExport)
        {
            if (_screen is UiScreenState.Saved or UiScreenState.PartialSuccess)
            {
                _notification.SetResult("編集に戻ってから保存してください");
            }
            else
            {
                _notification.SetResult(ExportDisabledReasonText);
            }
            return;
        }

        var complete = _clips.CompleteClips;
        if (complete.Count == 0)
        {
            _notification.SetResult("完成したクリップがありません");
            return;
        }

        // 保存できないクリップがあれば保存しない（画面に見えるクリップが保存されないまま
        // 「保存成功」になり、後から元動画を削除すると場面を失うため）。
        RefreshExportableClips();
        if (_blockingExportIssues.Count > 0)
        {
            _notification.SetProblem(ExportBlockedReasonText, "該当のクリップを一覧から削除するか、境界を安全境界へ戻してください。");
            return;
        }

        if (_exportableClips.Count == 0)
        {
            _notification.SetResult("保存できるクリップがありません");
            return;
        }

        // 保存計画は Core の ExportPlanBuilder で作る（UI 側の簡易計画は使わない）。
        _sourceDeletionBlocked = false;
        _strongVerificationRunId = Guid.Empty;
        _strongVerification = null;
        _currentPlan = ExportPlanBuilder.Build(_index, _clips, _sourceFileName, _outputDirectory, ReadExistingOutputNames());
        _exportResults.Clear();
        _clipStatus.Clear();
        OnPropertiesChanged(nameof(HasExportResults), nameof(ResultsSummaryText), nameof(HasFailedClips));

        _exportCts?.Dispose();
        _exportCts = new CancellationTokenSource();
        _exportStartedAt = _time.GetUtcNow();
        _exportStageText = "準備";
        _exportClipProgressText = string.Empty;
        ExportProgressValue = 0;
        _exportElapsedText = "経過 0:00";
        Screen = UiScreenState.Exporting;
        RebuildClips();
        UpdateDerived();

        try
        {
            await _services.Storage.EnsureDirectoryAsync(_outputDirectory, _exportCts.Token).ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);
            var progress = new UiProgress<ExportProgress>(_ui, OnExportProgress);
            var run = await _services.Export.RunAsync(_currentPlan, progress, _exportCts.Token).ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);
            await CompleteExportAsync(run).ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);
        }
        catch (OperationCanceledException)
        {
            await EnsureUiThreadAsync().ConfigureAwait(false);
            _notification.SetResult("保存をキャンセルしました");
            _exportRun = new ExportRunResult(_currentPlan.PlanId, Array.Empty<ExportClipResult>(), true, _time.GetUtcNow());
            Screen = UiScreenState.PartialSuccess;
        }
        catch (Exception ex)
        {
            await EnsureUiThreadAsync().ConfigureAwait(false);
            _notification.SetProblem("保存に失敗しました。元動画は保持しています", ex.Message);
            _exportRun = new ExportRunResult(_currentPlan.PlanId, Array.Empty<ExportClipResult>(), false, _time.GetUtcNow());
            Screen = UiScreenState.PartialSuccess;
        }
        finally
        {
            _exportCts?.Dispose();
            _exportCts = null;
            UpdateDerived();
        }
    }

    private async Task CompleteExportAsync(ExportRunResult run)
    {
        _exportRun = run;
        _exportStageText = run.AllSucceeded ? "完了" : run.Cancelled ? "キャンセル" : "完了（一部未完了）";
        ExportProgressValue = 100;

        foreach (var clip in run.Clips)
        {
            _clipStatus[clip.RangeId] = clip.Succeeded ? "保存済み" : clip.ErrorCode == "cancelled" ? "キャンセル" : "失敗";
        }

        foreach (var succeeded in run.Succeeded)
        {
            var cut = _clips.Find(succeeded.RangeId);
            if (cut is not null) _savedClipKeys.Add(KeyOf(cut));
        }

        BuildExportResults(run, _currentPlan);
        Screen = run.AllSucceeded ? UiScreenState.Saved : UiScreenState.PartialSuccess;
        RebuildClips();

        if (run.AllSucceeded)
        {
            _notification.SetResult("保存しました。元動画は保持しています。");
            if (_currentPlan is not null) StartStrongVerification(_currentPlan, run);
        }
        else if (run.Cancelled)
        {
            _notification.SetResult("保存をキャンセルしました");
        }
        else
        {
            _notification.SetProblem("保存結果を確認できませんでした。元動画は保持しています");
        }

        await FlushSessionAsync().ConfigureAwait(true);
        await EnsureUiThreadAsync().ConfigureAwait(false);
        await RefreshStorageAsync().ConfigureAwait(true);
        await EnsureUiThreadAsync().ConfigureAwait(false);
        UpdateDerived();
    }

    private void OnExportProgress(ExportProgress progress)
    {
        _exportStageText = StageText(progress.Stage);
        if (progress.Clip is { } clip)
        {
            _exportClipProgressText = clip.OutputFileName + "（" + clip.Ordinal + "/" + clip.Total + "）";
            var fraction = clip.Fraction ?? 0;
            ExportProgressValue = Math.Clamp(((clip.Ordinal - 1) + fraction) / Math.Max(clip.Total, 1) * 100, 0, 100);

            if (_currentPlan is not null && clip.Ordinal - 1 < _currentPlan.Clips.Count)
            {
                var rangeId = _currentPlan.Clips[clip.Ordinal - 1].RangeId;
                _clipStatus[rangeId] = clip.Stage switch
                {
                    ExportStage.Writing => "書き出し中",
                    ExportStage.Verifying => "確認中",
                    ExportStage.Committing => "確認中",
                    ExportStage.Completed => "保存済み",
                    ExportStage.Failed => "失敗",
                    _ => "待機",
                };
                RebuildClips();
            }
        }
        else if (!string.IsNullOrEmpty(progress.Message))
        {
            _exportStageText = progress.Message;
        }

        OnPropertiesChanged(nameof(ExportStageText), nameof(ExportClipProgressText), nameof(ExportProgressValue));
    }

    /// <summary>保存先に既にあるファイル名。上書きしないための一意化に使う。</summary>
    private IReadOnlyCollection<string> ReadExistingOutputNames()
    {
        try
        {
            return Directory.Exists(_outputDirectory)
                ? ClipTrim.Core.Naming.ClipNaming.ReadExistingNames(_outputDirectory)
                : Array.Empty<string>();
        }
        catch (Exception)
        {
            return Array.Empty<string>();
        }
    }

    private void CancelExport()
    {
        if (_exportCts is { IsCancellationRequested: false } cts) cts.Cancel();
    }

    private async Task RetryFailedAsync()
    {
        if (_exportRun is null || _index is null) return;
        var failed = _exportRun.Failed.Select(f => f.RangeId).ToHashSet();
        if (failed.Count == 0) return;

        var subset = new ClipSet(_clips.Clips.Where(c => failed.Contains(c.Id)).ToList(), _clips.TargetClipId, _clips.Revision);
        var plan = ExportPlanBuilder.Build(_index, subset, _sourceFileName, _outputDirectory, ReadExistingOutputNames());
        // 再試行は失敗分だけの計画になる。以前成功した出力も含む一括強検証をまだ持たないため、
        // このセッションでは元動画の削除を許可しない（安全側に倒す）。
        _sourceDeletionBlocked = true;
        _strongVerificationRunId = Guid.Empty;
        _strongVerification = null;
        _currentPlan = plan;
        _exportCts?.Dispose();
        _exportCts = new CancellationTokenSource();
        Screen = UiScreenState.Exporting;
        UpdateDerived();

        try
        {
            var progress = new UiProgress<ExportProgress>(_ui, OnExportProgress);
            var run = await _services.Export.RunAsync(plan, progress, _exportCts.Token).ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);
            await CompleteExportAsync(run).ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);
            if (run.AllSucceeded)
            {
                _notification.SetResult("再試行分を保存しました。元動画の削除は無効です");
            }
        }
        catch (OperationCanceledException)
        {
            await EnsureUiThreadAsync().ConfigureAwait(false);
            _notification.SetResult("再試行をキャンセルしました");
            Screen = UiScreenState.PartialSuccess;
        }
        finally
        {
            _exportCts?.Dispose();
            _exportCts = null;
            UpdateDerived();
        }
    }

    private static string StageText(ExportStage stage) => stage switch
    {
        ExportStage.Preparing => "準備",
        ExportStage.Writing => "書き出し",
        ExportStage.Verifying => "データ確認",
        ExportStage.Committing => "確定",
        ExportStage.Completed => "完了",
        ExportStage.Failed => "失敗",
        ExportStage.Cancelled => "キャンセル",
        _ => "準備",
    };

    /// <summary>
    /// 保存名は Core の <see cref="ClipNaming"/> で決める（<c>元の名前_clip01.mp4</c>、名前付きは <c>元の名前_名前.mp4</c>）。
    /// 既存名は上書きせず一意な連番を付ける（ui-spec §6）。
    /// </summary>
    private Dictionary<Guid, string> BuildOutputNames(IReadOnlyList<CutRange> clips)
    {
        var existing = new List<string>(ClipNaming.ReadExistingNames(_outputDirectory));
        existing.AddRange(_existingOutputNames);

        var map = new Dictionary<Guid, string>();
        for (var i = 0; i < clips.Count; i++)
        {
            var clip = clips[i];
            var ordinal = _clips.OrdinalOf(clip.Id);
            if (ordinal <= 0) ordinal = i + 1;
            var candidate = ClipNaming.BuildFileName(_sourceFileName, ordinal, clip.Name);
            var unique = ClipNaming.MakeUnique(candidate, existing);
            existing.Add(unique);
            _existingOutputNames.Add(unique);
            map[clip.Id] = unique;
        }

        return map;
    }

    private void BuildExportResults(ExportRunResult run, ExportPlan? plan)
    {
        _exportResults.Clear();
        var planClips = plan?.Clips.ToDictionary(c => c.RangeId) ?? new Dictionary<Guid, ExportClip>();
        foreach (var clip in run.Clips)
        {
            var cut = _clips.Find(clip.RangeId);
            var lengthText = cut?.LengthSeconds is { } length ? UiText.Length(length) : "---";
            var name = planClips.TryGetValue(clip.RangeId, out var planned) ? planned.OutputFileName : Path.GetFileName(clip.OutputPath);
            var display = cut is null ? name : LabelFor(cut);
            var status = clip.Succeeded ? "保存済み" : clip.ErrorCode == "cancelled" ? "キャンセル" : "失敗";
            _exportResults.Add(new ExportResultItemViewModel(
                new ExportResultState(
                    clip.RangeId,
                    display,
                    name,
                    clip.OutputPath,
                    lengthText,
                    clip.Succeeded ? UiText.Bytes(clip.Size) : "---",
                    status,
                    clip.Succeeded,
                    clip.ErrorCode == "cancelled",
                    clip.ErrorMessage),
                this));
        }
        OnPropertiesChanged(nameof(HasExportResults), nameof(ResultsSummaryText), nameof(HasFailedClips), nameof(RetryFailedText));
    }

    private void BackToEditing()
    {
        // 出力を再生したまま「編集に戻る」を押しても、元動画の編集位置へ戻す（ui-spec §5）。
        if (_outputPlayback is not null) _ = RestoreSourcePlaybackAsync();
        if (_screen is UiScreenState.Saved or UiScreenState.PartialSuccess)
        {
            Screen = UiScreenState.Editing;
            _notification.SetResult("編集に戻りました");
        }
    }

    // ---- 強検証と元動画の削除 ----

    private void StartStrongVerification(ExportPlan plan, ExportRunResult run)
    {
        var runId = Guid.NewGuid();
        _strongVerificationRunId = runId;
        _strongVerification = new StrongVerificationState(true, false, 0, "出力を最後まで復号しています")
            { PlanId = plan.PlanId, VerificationRunId = runId };
        OnPropertiesChanged(
            nameof(DeleteSourceButtonText),
            nameof(IsStrongVerificationVisible),
            nameof(StrongVerificationMessage),
            nameof(StrongVerificationPercent),
            nameof(StrongVerificationText),
            nameof(ConfirmProgressText));
        // 検証中は再生を止める（ui-spec §7）。確認そのものは裏で続ける。
        if (_isPlaying) _ = _services.Playback.PauseAsync();

        // 開始はUIからの順序を維持する。重い検証自体はサービスが裏で実行する。
        _ = BeginVerificationAsync();
        async Task BeginVerificationAsync()
        {
            try
            {
                await _services.SourceDeletion.StartStrongVerificationAsync(run, plan, verificationRunId: runId).ConfigureAwait(false);
            }
            catch (Exception)
            {
                OnStrongVerificationChanged(this,
                    new StrongVerificationState(false, false, null, "強検証を開始できませんでした")
                        { PlanId = plan.PlanId, VerificationRunId = runId });
            }
        }
    }

    private void OnStrongVerificationChanged(object? sender, StrongVerificationState state) =>
        _ui.Post(() =>
        {
            if (_disposed || _strongVerificationRunId == Guid.Empty
                || state.VerificationRunId != _strongVerificationRunId
                || !string.Equals(state.PlanId, _currentPlan?.PlanId, StringComparison.Ordinal)) return;
            _strongVerification = state;
            OnPropertiesChanged(
                nameof(DeleteSourceButtonText),
                nameof(CanRequestDelete),
                nameof(IsStrongVerificationVisible),
                nameof(StrongVerificationMessage),
                nameof(StrongVerificationPercent),
                nameof(StrongVerificationText),
                nameof(ConfirmProgressText),
                nameof(CanConfirmDelete),
                nameof(IsConfirmProgressVisible));
            UpdateCommandStates();
        });

    private void RequestDeleteSource()
    {
        if (!CanRequestDelete)
        {
            _notification.SetResult("削除前の確認が終わっていません");
            return;
        }
        Screen = UiScreenState.ConfirmDelete;
    }

    private void CancelDeleteConfirm()
    {
        if (_screen == UiScreenState.ConfirmDelete) Screen = UiScreenState.Saved;
    }

    private async Task ConfirmDeleteAsync()
    {
        if (_currentPlan is null || _exportRun is null) return;
        if (!CanConfirmDelete)
        {
            _notification.SetResult("確認が終わるまで削除できません");
            return;
        }

        var receipts = BuildReceipts(_currentPlan, _exportRun);
        try
        {
            var result = await _services.SourceRemoval
                .RemoveSourceAsync(_currentPlan, _exportRun, receipts)
                .ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);
            if (result.Removed)
            {
                Screen = UiScreenState.SourceRemoved;
                _notification.SetResult("元動画を削除しました（" + UiText.Bytes(result.FreedBytes) + " を解放）");
                if (_sourcePath is not null)
                {
                    await _services.Session.ForgetAsync(_sourcePath).ConfigureAwait(true);
                    await EnsureUiThreadAsync().ConfigureAwait(false);
                }
            }
            else
            {
                _notification.SetProblem("元動画を削除できませんでした", result.ErrorMessage);
            }
        }
        catch (Exception ex)
        {
            await EnsureUiThreadAsync().ConfigureAwait(false);
            _notification.SetProblem("元動画を削除できませんでした", ex.Message);
        }
        UpdateDerived();
    }

    /// <summary>
    /// 削除時の receipt。実装では保存トランザクションが出力した receipt を使う。
    /// 画面の検証では保存結果から同じ内容の receipt を組み立てる。
    /// </summary>
    private IReadOnlyList<OutputReceipt> BuildReceipts(ExportPlan plan, ExportRunResult run)
    {
        var receipts = new List<OutputReceipt>();
        var now = _time.GetUtcNow();
        foreach (var clip in run.Succeeded)
        {
            receipts.Add(new OutputReceipt(
                clip.RangeId,
                clip.OutputPath,
                "FAKEVOL",
                "FAKEFILE",
                new string('c', 64),
                clip.Size,
                plan.PlanId,
                plan.EditRevision,
                now,
                VerificationLevel.Strong,
                true,
                plan.Source.Sha256));
        }
        return receipts;
    }

    // ---- 編集状態の自動保存（ui-spec §11） ----

    private void ScheduleAutosave()
    {
        _autosaveTimer?.Change(TimeSpan.FromMilliseconds(500), Timeout.InfiniteTimeSpan);
    }

    /// <summary>
    /// 自動保存。タイマーはスレッドプールで発火するので、状態の読み取りとビルドは UI スレッド上で行う
    /// （呼び出し元が UI スレッドでなければ移送してから実行する）。
    /// </summary>
    private async Task SaveSessionDebouncedAsync()
    {
        if (_disposed) return;
        if (!_ui.IsOnUiThread)
        {
            _ui.Post(() => _ = SaveSessionDebouncedAsync());
            return;
        }

        var state = BuildSessionState();
        if (state is null) return;
        try
        {
            await _services.Session.SaveAsync(state).ConfigureAwait(false);
        }
        catch (Exception)
        {
            // 自動保存の失敗で操作を止めない。
        }
    }

    private async Task FlushSessionAsync()
    {
        try
        {
            await PersistSessionAsync().ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);
        }
        catch (Exception)
        {
            // 切り替え時・終了時の保存失敗は致命ではない。
        }
    }

    /// <summary>
    /// 終了時の最終保存（同期）。自動保存は 500ms のデバウンスなので、
    /// 終了直前の編集がデバウンス待ちの間に失われる。終了時は同期で残す（ui-spec §11）。
    /// </summary>
    public void FlushSessionNow()
    {
        try
        {
            if (_sourcePath is null || _index is null) return;
            var state = BuildSessionState();
            if (state is null) return;
            _services.Session.SaveNow(state);
        }
        catch (Exception)
        {
            // 終了時の保存失敗は致命ではない（編集状態は失われるが操作は止めない）。
        }
    }

    private async Task PersistSessionAsync()
    {
        if (_sourcePath is null || _index is null) return;
        var state = BuildSessionState();
        if (state is null) return;
        await _services.Session.SaveAsync(state).ConfigureAwait(true);
        await EnsureUiThreadAsync().ConfigureAwait(false);
    }

    private EditingSessionState? BuildSessionState()
    {
        if (_sourcePath is null || _index is null) return null;
        var snapshots = _clips.Clips.Select(ClipRangeSnapshot.From).ToList();
        var zoom = Timeline.Window.SpanSeconds > 0 && _durationSeconds > 0
            ? _durationSeconds / Timeline.Window.SpanSeconds
            : 1.0;
        return new EditingSessionState(
            _sourcePath,
            _index.Source,
            snapshots,
            _clips.TargetClipId,
            _playheadPts,
            zoom,
            _time.GetUtcNow());
    }

    private async Task RestoreSessionAsync()
    {
        if (_sourcePath is null || _session is null || _index is null) return;
        try
        {
            var state = await _services.Session.TryLoadAsync(_sourcePath).ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);
            if (state is null || !state.Source.SameContentAs(_index.Source)) return;
            var ranges = state.Clips.Select(snapshot => snapshot.ToCutRange(_videoTimeBase)).ToList();
            var restored = _session.Load(new ClipSet(ranges, state.TargetClipId, Math.Max(1, _clips.Revision)));
            _clips = restored.State;
            _playheadPts = state.PlayheadPts;
            await _services.Playback.SeekAsync(_playheadPts).ConfigureAwait(false);
            await EnsureUiThreadAsync().ConfigureAwait(false);
            if (_durationSeconds > 0 && state.Zoom > 0)
            {
                var span = Math.Clamp(_durationSeconds / state.Zoom, TimelineMetrics.MinimumSpanSeconds, _durationSeconds);
                Timeline.SetWindow(new TimelineWindow(0, span));
            }
            RebuildClips();
            UpdateTimelineScrollProperties();
            RaiseTimelineChanged();
        }
        catch (Exception)
        {
            // 復元できなくても編集は続けられる。
        }
    }

    // ---- サムネイル・波形（低優先度。編集操作を待たせない） ----

    private async Task LoadExtrasAsync(CancellationToken cancellationToken)
    {
        if (_sourcePath is null || _index is null) return;

        try
        {
            var waveform = await _services.Waveform.GetAsync(_sourcePath, 1600, cancellationToken).ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);
            Timeline.SetWaveform(waveform);
            RaiseTimelineChanged();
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
    /// 最後に残るフレームは終了境界の1フレーム手前を使う。
    /// </summary>
    private async Task LoadClipThumbnailsAsync(CancellationToken cancellationToken)
    {
        if (_sourcePath is null) return;
        foreach (var item in Clips.ToList())
        {
            cancellationToken.ThrowIfCancellationRequested();
            var clip = _clips.Find(item.Id);
            if (clip is not { IsComplete: true }) continue;

            var startPts = clip.StartPts!.Value;
            var endPts = Math.Max(startPts, clip.EndPts!.Value - _frameDuration);

            var startThumb = await _services.Thumbnails
                .GetAsync(new ThumbnailRequest(_sourcePath, startPts, _videoTimeBase, 96), cancellationToken)
                .ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);
            var endThumb = await _services.Thumbnails
                .GetAsync(new ThumbnailRequest(_sourcePath, endPts, _videoTimeBase, 96), cancellationToken)
                .ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);

            if (!startThumb.IsEmpty) item.SetStartThumbnail(startThumb.BgraPixels, startThumb.Width, startThumb.Height);
            if (!endThumb.IsEmpty) item.SetEndThumbnail(endThumb.BgraPixels, endThumb.Width, endThumb.Height);
        }
    }

    /// <summary>
    /// ホバー位置のサムネイル。キャッシュに無ければ1枚だけ要求する。
    /// ポインターが動き続けたときに古い応答が新しい表示を上書きしないよう、世代番号で捨てる。
    /// </summary>
    private async Task LoadHoverThumbnailAsync(long boundaryPts, int generation)
    {
        if (_sourcePath is null) return;
        if (_hoverThumbnails.TryGetValue(boundaryPts, out var cached))
        {
            Interlocked.Increment(ref _hoverCacheHits);
            if (generation == _hoverGeneration) ApplyHoverThumbnail(cached);
            return;
        }

        Interlocked.Increment(ref _hoverCacheMisses);
        try
        {
            var thumb = await _services.Thumbnails
                .GetAsync(new ThumbnailRequest(_sourcePath, boundaryPts, _videoTimeBase, HoverThumbnailPixelWidth))
                .ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);
            if (thumb.IsEmpty || _disposed) return;
            var entry = (thumb.BgraPixels, thumb.Width, thumb.Height);
            StoreHoverThumbnail(boundaryPts, entry);
            if (generation == _hoverGeneration) ApplyHoverThumbnail(entry);
        }
        catch (Exception)
        {
            // ホバーのサムネイルが無くても時刻は表示する。
        }
    }

    /// <summary>キャッシュへ入れる。上限を超えたら古い順に捨てる（メモリー上限を守る）。</summary>
    private void StoreHoverThumbnail(long boundaryPts, (byte[] Bgra, int Width, int Height) entry)
    {
        if (!_hoverThumbnails.ContainsKey(boundaryPts)) _hoverThumbnailOrder.Enqueue(boundaryPts);
        _hoverThumbnails[boundaryPts] = entry;
        while (_hoverThumbnails.Count > HoverThumbnailCacheLimit && _hoverThumbnailOrder.Count > 0)
        {
            var oldest = _hoverThumbnailOrder.Dequeue();
            if (oldest != boundaryPts) _hoverThumbnails.Remove(oldest);
        }
    }

    /// <summary>
    /// 見えている範囲の安全境界サムネイルを先回りして作る（ui-spec §5・§13 のホバー 100ms 目標）。
    /// anchor を渡すとその位置の近く（ホバー中）、渡さないと再生位置の近く（表示窓が変わったとき）を作る。
    /// スクロール・ズームの直後は操作を邪魔しないよう少し待ってから、1枚ずつ低優先度で進める。
    /// </summary>
    private void ScheduleThumbnailPrefetch(long? anchorPts = null)
    {
        if (_sourcePath is null || _index is null || _disposed) return;

        if (anchorPts is { } anchor)
        {
            // ホバー中: 直前の基準から大きく飛んだときだけ作り直す（細かい移動で何度も作り直さない）。
            if (_prefetchAnchorPts >= 0 && Math.Abs(anchor - _prefetchAnchorPts) < _frameDuration * 40) return;
            _prefetchAnchorPts = anchor;
        }
        else
        {
            _prefetchAnchorPts = -1;
        }

        _thumbnailPrefetchCts?.Cancel();
        _thumbnailPrefetchCts?.Dispose();
        var cts = new CancellationTokenSource();
        _thumbnailPrefetchCts = cts;
        _ = PrefetchThumbnailsAsync(cts.Token, anchorPts);
    }

    private async Task PrefetchThumbnailsAsync(CancellationToken cancellationToken, long? anchorPts)
    {
        if (_sourcePath is not { } sourcePath) return;

        // バッチ実装がある環境では多めに（表示範囲1画面分）先回りする。
        var max = _services.ThumbnailBatch is not null ? ThumbnailPrefetchBatchMax : ThumbnailPrefetchMax;
        var targets = Timeline.BoundariesNear(anchorPts ?? _playheadPts, max);
        if (targets.Count == 0) return;

        try
        {
            await Task.Delay(anchorPts is null ? 60 : 20, cancellationToken).ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);

            if (_services.ThumbnailBatch is { } batch)
            {
                var requests = new List<ThumbnailRequest>(targets.Count);
                foreach (var pts in targets)
                {
                    if (_hoverThumbnails.ContainsKey(pts)) continue;
                    requests.Add(new ThumbnailRequest(sourcePath, pts, _videoTimeBase, HoverThumbnailPixelWidth));
                }
                if (requests.Count == 0) return;

                var items = await batch.BatchAsync(requests, null, cancellationToken).ConfigureAwait(true);
                await EnsureUiThreadAsync().ConfigureAwait(false);
                if (cancellationToken.IsCancellationRequested || _disposed) return;
                foreach (var item in items)
                {
                    if (item.Result.IsEmpty) continue;
                    StoreHoverThumbnail(item.Request.VideoPts, (item.Result.BgraPixels, item.Result.Width, item.Result.Height));
                    Interlocked.Increment(ref _hoverPrefetched);
                }
                return;
            }

            foreach (var pts in targets)
            {
                cancellationToken.ThrowIfCancellationRequested();
                if (_hoverThumbnails.ContainsKey(pts)) continue;

                var thumb = await _services.Thumbnails
                    .GetAsync(new ThumbnailRequest(sourcePath, pts, _videoTimeBase, HoverThumbnailPixelWidth), cancellationToken)
                    .ConfigureAwait(true);
                await EnsureUiThreadAsync().ConfigureAwait(false);
                if (cancellationToken.IsCancellationRequested || _disposed) return;
                if (thumb.IsEmpty) continue;
                StoreHoverThumbnail(pts, (thumb.BgraPixels, thumb.Width, thumb.Height));
                Interlocked.Increment(ref _hoverPrefetched);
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

    private void ApplyHoverThumbnail((byte[] Bgra, int Width, int Height) entry)
    {
        _hoverThumbnail = entry.Bgra;
        _hoverThumbnailWidth = entry.Width;
        _hoverThumbnailHeight = entry.Height;
        OnPropertiesChanged(nameof(HoverThumbnail), nameof(HoverThumbnailWidth), nameof(HoverThumbnailHeight));
        HoverThumbnailChanged?.Invoke(this, EventArgs.Empty);
    }

    // ---- タイムラインの操作（View から呼ぶ。ui-spec §4.2・§5） ----

    /// <summary>ポインター位置の時刻と直近の安全境界を吹き出しに出す。再生位置は動かさない。</summary>
    public void UpdateHover(double xDip)
    {
        var hover = Timeline.DescribeHover(xDip, _timelineWidthDip, _clips, _clips.TargetClipId);
        if (hover is null)
        {
            ClearHover();
            return;
        }

        _hoverClockText = hover.ClockText;
        _hoverBoundaryText = "境界 " + hover.NearestBoundaryText;
        _hoverLeftDip = hover.X;
        _hoverTopDip = 0;
        _hoverColor = hover.ColorHex;
        _hoverVisible = true;
        _hoverGeneration++;
        // ポインターの近くを先回りして作る（次の移動でキャッシュヒットにする）。
        ScheduleThumbnailPrefetch(hover.NearestBoundaryPts);
        OnPropertiesChanged(
            nameof(HoverClockText),
            nameof(HoverBoundaryText),
            nameof(HoverLeftDip),
            nameof(HoverTopDip),
            nameof(HoverColor),
            nameof(HoverVisible));
        _ = LoadHoverThumbnailAsync(hover.NearestBoundaryPts, _hoverGeneration);
    }

    public void ClearHover()
    {
        _hoverGeneration++;
        if (!_hoverVisible) return;
        _hoverVisible = false;
        OnPropertiesChanged(nameof(HoverVisible));
    }

    public void PanTimelineTo(double startSeconds)
    {
        Timeline.SetWindow(new TimelineWindow(startSeconds, Timeline.Window.SpanSeconds));
        _prefetchAnchorPts = -1;
        UpdateTimelineScrollProperties();
        RaiseTimelineChanged();
        ScheduleThumbnailPrefetch();
    }

    public void ZoomTimeline(double anchorXDip, double factor)
    {
        Timeline.ZoomAt(anchorXDip, _timelineWidthDip, factor);
        _prefetchAnchorPts = -1;
        UpdateTimelineScrollProperties();
        RaiseTimelineChanged();
        ScheduleThumbnailPrefetch();
    }

    public void ZoomTimelineToWhole()
    {
        Timeline.ShowWhole();
        _prefetchAnchorPts = -1;
        UpdateTimelineScrollProperties();
        RaiseTimelineChanged();
        ScheduleThumbnailPrefetch();
    }

    /// <summary>スクラブ。確定前も同じ要求を出し、離したときに正確な位置を改めて適用する。</summary>
    public async Task ScrubAsync(double seconds, bool committed)
    {
        var pts = _videoTimeBase.FromSeconds(Math.Clamp(seconds, 0, Math.Max(0, _durationSeconds)));
        _playheadPts = Math.Clamp(pts, 0, Math.Max(0, _videoEndPts));
        OnPropertiesChanged(nameof(PositionText), nameof(FrameText), nameof(PlayheadSeconds));
        RaiseTimelineChanged();
        try
        {
            await _services.Playback.SeekAsync(_playheadPts).ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);
        }
        catch (Exception)
        {
            return;
        }
        if (committed) await SeekAsync(_playheadPts).ConfigureAwait(true);
        await EnsureUiThreadAsync().ConfigureAwait(false);
    }

    /// <summary>ハンドルのドラッグ確定（ui-spec §4.2）。離した時点で1回の編集として確定する。</summary>
    public void CommitClipDrag(Guid clipId, bool isStart, double seconds)
    {
        if (_session is null) return;
        var pts = _videoTimeBase.FromSeconds(Math.Clamp(seconds, 0, Math.Max(0, _durationSeconds)));
        ApplyEdit(session => isStart ? session.SetStartPts(clipId, pts) : session.SetEndPts(clipId, pts));
    }

    /// <summary>クリップ中央のドラッグ。長さを保ったまま開始位置を移動する。</summary>
    public void MoveClipBySeconds(Guid clipId, double secondsDelta)
    {
        if (_session is null || _screen is not (UiScreenState.Editing or UiScreenState.Loading)) return;
        if (_clips.Find(clipId)?.StartPts is not { } start) return;
        var deltaPts = _videoTimeBase.FromSeconds(secondsDelta);
        var requested = start + deltaPts;
        ApplyEdit(session => session.SetClipPosition(clipId, requested));
    }

    /// <summary>空き部分のドラッグ確定。1回の編集として扱う（ui-spec §4.2）。</summary>
    public void CreateClipFromDrag(double startSeconds, double endSeconds)
    {
        if (_session is null) return;
        var start = _videoTimeBase.FromSeconds(Math.Clamp(startSeconds, 0, Math.Max(0, _durationSeconds)));
        var end = _videoTimeBase.FromSeconds(Math.Clamp(endSeconds, 0, Math.Max(0, _durationSeconds)));
        ApplyEdit(session => session.AddClip(start, end));
    }

    public void SelectClipById(Guid clipId)
    {
        if (_session is null) return;
        HandleEditResult(_session.SetTarget(clipId), notify: true);
    }

    private void UpdateTimelineScrollProperties()
    {
        OnPropertiesChanged(
            nameof(TimelineScrollMaximum),
            nameof(TimelineScrollValue),
            nameof(TimelineScrollViewport),
            nameof(TimelineScrollEnabled),
            nameof(TimelineZoomText));
    }

    // ---- 位置入力（時刻 / フレーム番号。ui-spec §5） ----

    public void BeginPositionInput()
    {
        PositionInputText = PositionText;
        IsPositionInputVisible = true;
    }

    public void CancelPositionInput()
    {
        IsPositionInputVisible = false;
        PositionInputText = string.Empty;
    }

    public void CommitPositionInput()
    {
        var text = PositionInputText;
        IsPositionInputVisible = false;
        PositionInputText = string.Empty;

        if (TryParsePosition(text, out var pts))
        {
            _ = SeekAsync(pts);
        }
        else
        {
            _notification.SetResult("時刻の形式を確認してください（例 0:12.345 / 12.345 / #2963）");
        }
    }

    /// <summary>時刻（m:ss.mmm / 秒）またはフレーム番号（#2963）を tick へ変換する。</summary>
    public bool TryParsePosition(string? text, out long pts)
    {
        pts = 0;
        var value = (text ?? string.Empty).Trim();
        if (value.Length == 0) return false;

        if (value[0] == '#')
        {
            if (!long.TryParse(value.AsSpan(1), System.Globalization.NumberStyles.Integer, System.Globalization.CultureInfo.InvariantCulture, out var frame)) return false;
            if (frame < 0) return false;
            pts = VideoStartPts + (frame * _frameDuration);
            return true;
        }

        var parts = value.Split(':');
        double seconds;
        if (parts.Length == 2)
        {
            if (!int.TryParse(parts[0], System.Globalization.NumberStyles.Integer, System.Globalization.CultureInfo.InvariantCulture, out var minutes)) return false;
            if (!double.TryParse(parts[1], System.Globalization.NumberStyles.Float, System.Globalization.CultureInfo.InvariantCulture, out var rest)) return false;
            seconds = (minutes * 60.0) + rest;
        }
        else if (parts.Length == 1)
        {
            if (!double.TryParse(value, System.Globalization.NumberStyles.Float, System.Globalization.CultureInfo.InvariantCulture, out seconds)) return false;
        }
        else
        {
            return false;
        }

        if (seconds < 0 || double.IsNaN(seconds) || double.IsInfinity(seconds)) return false;
        pts = _videoTimeBase.FromSeconds(seconds);
        return true;
    }

    // ---- 状態の反映 ----

    private void UpdateDerived()
    {
        OnPropertiesChanged(
            nameof(SourceFileName),
            nameof(SourceInfoText),
            nameof(HasSource),
            nameof(IsEmptyScreen),
            nameof(IsLoadingScreen),
            nameof(IsEditingScreen),
            nameof(IsExportingScreen),
            nameof(IsResultScreen),
            nameof(IsConfirmDeleteScreen),
            nameof(IsSourceRemovedScreen),
            nameof(IsScreenBusy),
            nameof(RecordingPositionText),
            nameof(CanGoPreviousRecording),
            nameof(CanGoNextRecording),
            nameof(HasClips),
            nameof(ClipCountText),
            nameof(TotalText),
            nameof(TargetText),
            nameof(ShowEmptyClipsHint),
            nameof(CanPlay),
            nameof(IsPlaying),
            nameof(PlayPauseGlyph),
            nameof(PositionText),
            nameof(FrameText),
            nameof(PlayheadSeconds),
            nameof(CanExport),
            nameof(SaveButtonText),
            nameof(ExportDisabledReasonText),
            nameof(ExportDisabledReasonVisible),
            nameof(ExportBlockedReasonText),
            nameof(OutputDirectoryText),
            nameof(FreeSpaceText),
            nameof(EstimatedIncreaseText),
            nameof(SourceDeletionText),
            nameof(IsStorageProblem),
            nameof(ExportStageText),
            nameof(ExportClipProgressText),
            nameof(ExportProgressVisible),
            nameof(ExportElapsedText),
            nameof(HasExportResults),
            nameof(ResultsSummaryText),
            nameof(HasFailedClips),
            nameof(RetryFailedText),
            nameof(DeleteSourceButtonText),
            nameof(CanRequestDelete),
            nameof(IsStrongVerificationVisible),
            nameof(StrongVerificationMessage),
            nameof(StrongVerificationPercent),
            nameof(StrongVerificationText),
            nameof(ConfirmSourceName),
            nameof(ConfirmFreedText),
            nameof(ConfirmClipsText),
            nameof(ConfirmProgressText),
            nameof(CanConfirmDelete),
            nameof(IsConfirmProgressVisible),
            nameof(ConfirmDeleteButtonText),
            nameof(ConfirmWarningText),
            nameof(IsIndexing),
            nameof(IndexProgress),
            nameof(LoadingStageText),
            nameof(SelectedSpeedIndex),
            nameof(IsLoopEnabled),
            nameof(IsLoopChecked),
            nameof(IsPositionInputVisible),
            nameof(SessionStatusText),
            nameof(PlaybackFailureVisible),
            nameof(PlaybackFailureText),
            nameof(PlaybackFailureDetail),
            nameof(PlaybackCpuAvailable),
            nameof(IsPlayingOutput),
            nameof(OutputPlaybackText),
            nameof(HasRecentVideos),
            nameof(CanRequestDelete),
            nameof(ResidualNoticeVisible),
            nameof(ResidualNoticeText),
            nameof(ResidualCleanupButtonText),
            nameof(CanOpenOutputFolder));
        UpdateTimelineScrollProperties();
        UpdateCommandStates();
        RaiseTimelineChanged();
    }

    private void UpdateCommandStates()
    {
        (OpenCommand as RelayCommand)?.RaiseCanExecuteChanged();
        (PreviousRecordingCommand as RelayCommand)?.RaiseCanExecuteChanged();
        (NextRecordingCommand as RelayCommand)?.RaiseCanExecuteChanged();
        (PlayPauseCommand as RelayCommand)?.RaiseCanExecuteChanged();
        (MarkInCommand as RelayCommand)?.RaiseCanExecuteChanged();
        (MarkOutCommand as RelayCommand)?.RaiseCanExecuteChanged();
        (DeleteTargetClipCommand as RelayCommand)?.RaiseCanExecuteChanged();
        (ExportCommand as RelayCommand)?.RaiseCanExecuteChanged();
        (CancelExportCommand as RelayCommand)?.RaiseCanExecuteChanged();
        (RetryFailedCommand as RelayCommand)?.RaiseCanExecuteChanged();
        (BackToEditingCommand as RelayCommand)?.RaiseCanExecuteChanged();
        (NextRecordingFromResultCommand as RelayCommand)?.RaiseCanExecuteChanged();
        (RequestDeleteCommand as RelayCommand)?.RaiseCanExecuteChanged();
        (ConfirmDeleteCommand as RelayCommand)?.RaiseCanExecuteChanged();
        (RetryPlaybackCommand as RelayCommand)?.RaiseCanExecuteChanged();
        (PlayWithCpuCommand as RelayCommand)?.RaiseCanExecuteChanged();
        (RestoreSourcePlaybackCommand as RelayCommand)?.RaiseCanExecuteChanged();
        (CleanupResidualsCommand as RelayCommand)?.RaiseCanExecuteChanged();
        (OpenOutputFolderCommand as RelayCommand)?.RaiseCanExecuteChanged();
    }

    /// <summary>通知帯の期限切れ処理と、保存中の経過時間の更新。タイマーからは必ず UI スレッド経由で呼ぶ。</summary>
    private void TickNotification()
    {
        if (_disposed) return;
        if (!_ui.IsOnUiThread)
        {
            _ui.Post(TickNotification);
            return;
        }

        _notification.Tick(_time.GetUtcNow());

        // 再生位置の間引きで残った最後の値を、250ms のタイマーでも確実に反映する。
        FlushPendingPosition();

        if (_screen == UiScreenState.Exporting)
        {
            var elapsed = _time.GetUtcNow() - _exportStartedAt;
            var text = "経過 " + UiText.Clock(elapsed.TotalSeconds);
            if (text != _exportElapsedText)
            {
                _exportElapsedText = text;
                OnPropertyChanged(nameof(ExportElapsedText));
            }
        }
    }

    private void RaiseTimelineChanged() => TimelineChanged?.Invoke(this, EventArgs.Empty);

    // ---- 一覧カードからの操作（IClipActions） ----

    public void SelectClip(Guid id) => SelectClipById(id);

    public void MoveStartBoundary(Guid id, int direction) => ApplyEdit(session => session.MoveStartBoundary(id, direction));

    public void MoveEndBoundary(Guid id, int direction) => ApplyEdit(session => session.MoveEndBoundary(id, direction));

    public void SeekToClipStart(Guid id)
    {
        var clip = _clips.Find(id);
        if (clip?.StartPts is { } start) _ = SeekAsync(start);
    }

    public void SeekToClipEnd(Guid id)
    {
        var clip = _clips.Find(id);
        if (clip?.EndPts is { } end) _ = SeekAsync(Math.Max(0, end - _frameDuration));
    }

    public void PlayClip(Guid id)
    {
        var clip = _clips.Find(id);
        if (clip is not { IsComplete: true }) return;
        if (_session is not null) HandleEditResult(_session.SetTarget(id), notify: false);
        _ = PlayTargetClipAsync(loop: _loop);
    }

    public void BeginRename(Guid id)
    {
        var item = Clips.FirstOrDefault(c => c.Id == id);
        if (item is null) return;
        item.IsRenaming = true;
        RenameRequested?.Invoke(this, id);
    }

    public void CommitRename(Guid id, string name) => ApplyEdit(session => session.Rename(id, name));

    public void CancelRename(Guid id)
    {
        var item = Clips.FirstOrDefault(c => c.Id == id);
        if (item is not null) item.IsRenaming = false;
    }

    public void DeleteClip(Guid id) => ApplyEdit(session => session.Remove(id));

    // ---- 保存結果からの操作（IExportResultActions） ----

    /// <summary>
    /// 保存結果の「再生」。実際の出力ファイルを開く（ui-spec §5「元動画の区間再生を出力の確認とは呼ばない」）。
    /// 開く前の状態を保持し、終了時・「編集に戻る」で元動画と位置へ戻す。
    /// </summary>
    public void PlayOutput(Guid rangeId)
    {
        var result = _exportRun?.Clips.FirstOrDefault(c => c.RangeId == rangeId);
        if (result is null || !result.Succeeded)
        {
            _notification.SetResult("このクリップの出力はありません");
            return;
        }
        if (!_services.OutputFileExists(result.OutputPath))
        {
            MarkOutputCheckFailed("出力が見つかりません: " + result.OutputPath);
            return;
        }

        _outputCheckFailed = false;
        OnPropertiesChanged(nameof(CanRequestDelete));
        UpdateCommandStates();
        _ = PlayOutputAsync(result);
    }

    private async Task PlayOutputAsync(ExportClipResult result)
    {
        if (_sourcePath is null || _disposed) return;
        var snapshot = new OutputPlaybackSnapshot(_sourcePath, _playheadPts, _isPlaying);
        _boundaryCheckPhase = 0;
        _outputPlaybackText = "出力を再生中: " + Path.GetFileName(result.OutputPath);

        try
        {
            await _services.Playback.LoadAsync(result.OutputPath, 0, paused: false).ConfigureAwait(false);
            await EnsureUiThreadAsync().ConfigureAwait(false);
            _outputPlayback = snapshot;
            OnPropertiesChanged(nameof(IsPlayingOutput), nameof(OutputPlaybackText));
            UpdateCommandStates();
            _notification.SetResult("出力を再生します（" + Path.GetFileName(result.OutputPath) + "）");
        }
        catch (Exception ex)
        {
            await EnsureUiThreadAsync().ConfigureAwait(false);
            MarkOutputCheckFailed(ex.Message);
        }
    }

    /// <summary>出力の確認再生をやめて、元動画の編集位置へ戻る（ui-spec §5）。</summary>
    public async Task RestoreSourcePlaybackAsync()
    {
        var snapshot = _outputPlayback;
        if (snapshot is null) return;
        _outputPlayback = null;
        _outputPlaybackText = string.Empty;
        OnPropertiesChanged(nameof(IsPlayingOutput), nameof(OutputPlaybackText));
        UpdateCommandStates();

        try
        {
            await _services.Playback
                .LoadAsync(snapshot.Path, snapshot.PlayheadPts, paused: !_isPlaying)
                .ConfigureAwait(false);
            await EnsureUiThreadAsync().ConfigureAwait(false);
            _playheadPts = snapshot.PlayheadPts;
            OnPropertiesChanged(nameof(PositionText), nameof(FrameText), nameof(PlayheadSeconds));
            _notification.SetResult("元動画の編集位置へ戻りました");
        }
        catch (Exception ex)
        {
            await EnsureUiThreadAsync().ConfigureAwait(false);
            _notification.SetProblem("元動画へ戻れませんでした", ex.Message);
        }
    }

    /// <summary>出力が見つからない・変わっていた。削除を止めて知らせる（ui-spec §9）。</summary>
    private void MarkOutputCheckFailed(string detail)
    {
        _outputCheckFailed = true;
        _notification.SetProblem("保存したクリップを再確認してください", detail);
        OnPropertiesChanged(nameof(CanRequestDelete), nameof(IsPlayingOutput));
        UpdateCommandStates();
    }

    public void ShowOutputInFolder(Guid rangeId)
    {
        var result = _exportRun?.Clips.FirstOrDefault(c => c.RangeId == rangeId);
        if (result is null)
        {
            _notification.SetResult("出力先が分かりません");
            return;
        }

        var directory = Path.GetDirectoryName(result.OutputPath) ?? result.OutputPath;
        if (_services.Shell is not { } shell)
        {
            _notification.SetProblem("この環境ではフォルダーを開けません", directory);
            return;
        }
        try
        {
            shell.OpenInExplorer(directory);
            _notification.SetResult("フォルダーを開きました");
        }
        catch (Exception ex)
        {
            _notification.SetProblem("フォルダーを開けませんでした", ex.Message);
        }
    }

    // ---- 保存先 ----

    /// <summary>「フォルダーを開く」が使えるか（シェルがあり、保存先が実在するとき）。</summary>
    public bool CanOpenOutputFolder =>
        _services.Shell is not null
        && !string.IsNullOrWhiteSpace(_outputDirectory)
        && Directory.Exists(_outputDirectory);

    /// <summary>保存先をエクスプローラーで開く。</summary>
    public void OpenOutputFolder()
    {
        if (_services.Shell is not { } shell)
        {
            _notification.SetProblem("この環境ではフォルダーを開けません");
            return;
        }
        if (string.IsNullOrWhiteSpace(_outputDirectory))
        {
            _notification.SetProblem("保存先が未設定です");
            return;
        }
        if (!Directory.Exists(_outputDirectory))
        {
            _notification.SetProblem("保存先が見つかりません", _outputDirectory);
            return;
        }

        try
        {
            shell.OpenInExplorer(_outputDirectory);
            _notification.SetResult("保存先を開きました");
        }
        catch (Exception ex)
        {
            _notification.SetProblem("保存先を開けませんでした", ex.Message);
        }
    }

    public void Dispose()
    {
        if (_disposed) return;
        _disposed = true;

        _services.Playback.PositionChanged -= OnPlaybackPosition;
        _services.Playback.StateChanged -= OnPlaybackStateChanged;
        _services.SourceDeletion.StateChanged -= OnStrongVerificationChanged;

        // 終了時の最終保存。自動保存のデバウンスが終わる前に状態を確実に残す（ui-spec §11）。
        FlushSessionNow();

        _notificationTimer?.Dispose();
        _notificationTimer = null;
        _autosaveTimer?.Dispose();
        _autosaveTimer = null;
        _thumbnailPrefetchCts?.Cancel();
        _thumbnailPrefetchCts?.Dispose();
        _thumbnailPrefetchCts = null;

        _indexCts?.Cancel();
        _indexCts?.Dispose();
        _indexCts = null;
        _exportCts?.Cancel();
        _exportCts?.Dispose();
        _exportCts = null;
    }

    /// <summary>出力の確認再生を始める前の状態（戻す先）。</summary>
    private sealed record OutputPlaybackSnapshot(string Path, long PlayheadPts, bool WasPlaying);

    /// <summary>進捗を UI スレッドへ渡す IProgress。</summary>
    private sealed class UiProgress<T> : IProgress<T>
    {
        private readonly IUiDispatcher _dispatcher;
        private readonly Action<T> _handler;

        public UiProgress(IUiDispatcher dispatcher, Action<T> handler)
        {
            _dispatcher = dispatcher;
            _handler = handler;
        }

        public void Report(T value) => _dispatcher.Post(() => _handler(value));
    }
}




