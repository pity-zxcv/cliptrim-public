using System.Collections.ObjectModel;
using System.Windows.Input;
using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Editing;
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

    private static readonly double[] SpeedValues = { 0.25, 0.5, 1.0, 2.0 };
    private static readonly string[] SpeedLabels = { "0.25×", "0.5×", "1×", "2×" };

    private readonly UiServices _services;
    private readonly IUiDispatcher _ui;
    private readonly TimeProvider _time;
    private readonly NotificationState _notification = new();
    private readonly Dictionary<long, (byte[] Bgra, int Width, int Height)> _hoverThumbnails = new();
    private readonly Dictionary<Guid, string> _clipStatus = new();

    private readonly ObservableCollection<ExportResultItemViewModel> _exportResults = new();

    private ITimer? _notificationTimer;
    private ITimer? _autosaveTimer;
    private Task? _autosaveTask;
    private bool _disposed;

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

    // 索引完成前の印（斜線付きの「境界を計算中」）
    private readonly List<(long? StartPts, long? EndPts)> _pendingClips = new();
    private long? _pendingInPts;
    private long? _pendingOutPts;

    // 再生
    private long _playheadPts;
    private bool _isPlaying;
    private int _speedIndex = 2;
    private bool _loop;
    private bool _canPlay;
    private bool _isPositionInputVisible;
    private string _positionInputText = string.Empty;
    private int _boundaryCheckPhase;

    // 録画一覧
    private IReadOnlyList<RecordingListItem> _recordings = Array.Empty<RecordingListItem>();
    private int _recordingIndex = -1;

    // 保存先・容量
    private string _outputDirectory = string.Empty;
    private StorageStatus? _storage;
    private UiCapacity.Estimate? _estimate;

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

    // 強検証・削除
    private StrongVerificationState? _strongVerification;
    private bool _isConfirmingDelete;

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

        OpenCommand = new RelayCommand(() => _ = OpenFromPickerAsync());
        PreviousRecordingCommand = new RelayCommand(() => _ = SwitchRecordingAsync(-1), () => CanGoPreviousRecording);
        NextRecordingCommand = new RelayCommand(() => _ = SwitchRecordingAsync(1), () => CanGoNextRecording);
        PlayPauseCommand = new RelayCommand(() => _ = ExecuteCommandAsync(UiCommand.TogglePlay), () => CanPlay);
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

        _notificationTimer = _time.CreateTimer(_ => TickNotification(), null, TimeSpan.FromMilliseconds(250), TimeSpan.FromMilliseconds(250));
        _autosaveTimer = _time.CreateTimer(_ => _ = SaveSessionDebouncedAsync(), null, Timeout.InfiniteTimeSpan, Timeout.InfiniteTimeSpan);

        UpdateDerived();
    }

    /// <summary>タイムラインの描画データが変わった。View はここで子要素を作り直す。</summary>
    public event EventHandler? TimelineChanged;

    /// <summary>名前変更の入力欄へフォーカスを移す。</summary>
    public event EventHandler<Guid>? RenameRequested;

    public TimelineModel Timeline { get; }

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
            return target is null ? "I/Oの対象: 新しいクリップ" : "I/Oの対象: " + LabelFor(target);
        }
    }

    public bool ShowEmptyClipsHint => _clips.Clips.Count == 0 && HasSource;

    public bool CanPlay => _canPlay && _screen is UiScreenState.Editing or UiScreenState.Loading or UiScreenState.Exporting;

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
        _clips.CompleteClips.Count,
        _clips.IncompleteClips.Count);

    public bool CanExport => UiRules.CanExport(_screen, _index is not null, _clips.CompleteClips.Count, StorageUsable);

    public string ExportDisabledReasonText => _screen is UiScreenState.Saved or UiScreenState.PartialSuccess
        ? "保存が終わっています（編集に戻ると再度保存できます）"
        : UiRules.ExportDisabledReason(_screen, _index is not null, _clips.CompleteClips.Count, StorageUsable, _storage?.Problem) ?? string.Empty;

    public bool ExportDisabledReasonVisible => !string.IsNullOrEmpty(ExportDisabledReasonText);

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
            if (_strongVerification is { Ready: true }) return "元動画を削除して容量を確保（" + FreedByDeletingText + "）";
            if (_strongVerification is { Running: true, Fraction: { } fraction }) return "確認中 " + UiText.Percent(fraction);
            return "元動画を削除して容量を確保（確認待ち）";
        }
    }

    public bool CanRequestDelete => UiRules.CanDeleteSource(_screen, _strongVerification?.Ready == true, _exportRun?.AllSucceeded == true);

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
        "タイムライン: 空き部分をドラッグで作成、両端のハンドルで境界変更、Ctrl+ホイールで拡大",
    });

    public double TimelineWidthDip
    {
        get => _timelineWidthDip;
        set
        {
            if (value <= 0) return;
            if (!SetProperty(ref _timelineWidthDip, value)) return;
            RaiseTimelineChanged();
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

    private bool StorageUsable => _outputDirectory.Length > 0 && (_storage?.IsUsable ?? true);

    private string FreedByDeletingText => _probe is null || _estimate is null
        ? "--"
        : UiText.SignedBytes(-(_probe.Identity.Size - _estimate.TotalEstimatedBytes));

    /// <summary>起動直後の状態。空画面の案内だけを出す（ui-spec §3）。</summary>
    public Task InitializeAsync()
    {
        Screen = UiScreenState.Empty;
        return Task.CompletedTask;
    }

    /// <summary>動画を開く。表示 → 対応可否 → 再生可 → 索引完成 → サムネイルの順に進める（ui-spec §3）。</summary>
    public async Task OpenAsync(string path, CancellationToken cancellationToken = default)
    {
        if (string.IsNullOrWhiteSpace(path)) return;

        await FlushSessionAsync().ConfigureAwait(true);
        await StopPlaybackAsync().ConfigureAwait(true);

        _pendingClips.Clear();
        _pendingInPts = null;
        _pendingOutPts = null;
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
        _clipStatus.Clear();
        _savedClipKeys.Clear();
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
            _probe = probe;
            _videoTimeBase = probe.Video?.TimeBase ?? FakeMediaProbe.SampleVideoTimeBase;
            _sourceInfoText = BuildSourceInfoText(probe);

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

            _outputDirectory = _services.Storage.GetDefaultOutputDirectory(path);
            OnPropertiesChanged(nameof(OutputDirectoryText));

            _loadingStageText = "最初のフレームを準備中";
            _playheadPts = 0;
            try
            {
                await _services.Playback.LoadAsync(path, 0, paused: true, cancellationToken).ConfigureAwait(true);
                _canPlay = true;
            }
            catch (Exception ex)
            {
                _notification.SetProblem("GPU再生を開始できませんでした", ex.Message);
            }

            await LoadRecordingsAsync(path, cancellationToken).ConfigureAwait(true);

            await BuildIndexAsync(cancellationToken).ConfigureAwait(true);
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
            var index = await _services.Indexer.BuildAsync(_sourcePath, progress, _indexCts.Token).ConfigureAwait(true);
            _index = index;
            _planner = new CutPlanner(index);
            _videoTimeBase = index.Video.TimeBase;
            _videoEndPts = index.Video.EndPts;
            _durationSeconds = _videoTimeBase.ToSeconds(_videoEndPts);
            _frameDuration = index.NominalFrameDuration > 0 ? index.NominalFrameDuration : FrameTicksFallback;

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
            await RestoreSessionAsync().ConfigureAwait(true);
            UpdateDerived();

            // サムネイル・波形は低優先度で、編集操作を待たせない（ui-spec §0-6）。
            _ = LoadExtrasAsync(_indexCts.Token);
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

    private static string BuildSourceInfoText(ProbeResult probe)
    {
        var parts = new List<string>();
        if (probe.Video is { } video && video.Video is { } info)
        {
            parts.Add(info.Width + "×" + info.Height);
            parts.Add(info.AverageFrameRate + "fps");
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
        }
        catch (Exception ex)
        {
            _notification.SetProblem("ファイルを選択できませんでした", ex.Message);
            return;
        }
        if (!string.IsNullOrEmpty(path)) await OpenAsync(path).ConfigureAwait(true);
    }

    private async Task ChangeOutputFolderAsync()
    {
        try
        {
            var folder = await _services.Dialogs.PickOutputFolderAsync(_outputDirectory).ConfigureAwait(true);
            if (!string.IsNullOrEmpty(folder)) _outputDirectory = folder;
        }
        catch (Exception ex)
        {
            _notification.SetProblem("保存先を選択できませんでした", ex.Message);
            return;
        }
        await EnsureStorageAsync().ConfigureAwait(true);
        UpdateDerived();
    }

    private async Task LoadRecordingsAsync(string path, CancellationToken cancellationToken)
    {
        try
        {
            var items = await _services.Recordings.ListAsync(path, cancellationToken).ConfigureAwait(true);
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
        var target = _recordings[next];
        if (target.IsWriting)
        {
            _notification.SetProblem("録画の保存が完了してから開いてください", target.FileName);
            return;
        }
        await OpenAsync(target.Path).ConfigureAwait(true);
    }

    private void OnPlaybackPosition(object? sender, PlaybackPosition position) =>
        _ui.Post(() => HandlePosition(position));

    private void HandlePosition(PlaybackPosition position)
    {
        if (_disposed) return;
        _playheadPts = Math.Clamp(position.VideoPts, 0, Math.Max(_videoEndPts, 0));
        OnPropertiesChanged(nameof(PositionText), nameof(FrameText), nameof(PlayheadSeconds));
        if (position.IsPlaying != _isPlaying)
        {
            _isPlaying = position.IsPlaying;
            OnPropertiesChanged(nameof(IsPlaying), nameof(PlayPauseGlyph));
        }

        Timeline.FollowPlayhead(_playheadPts);
        UpdateTimelineScrollProperties();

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
        });

    private async Task StopPlaybackAsync()
    {
        try
        {
            await _services.Playback.PauseAsync().ConfigureAwait(true);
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
        var clamped = Math.Clamp(pts, 0, Math.Max(0, _videoEndPts - _frameDuration));
        _playheadPts = clamped;
        OnPropertiesChanged(nameof(PositionText), nameof(FrameText), nameof(PlayheadSeconds));
        RaiseTimelineChanged();
        try
        {
            await _services.Playback.SeekAsync(clamped).ConfigureAwait(true);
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
        }
        catch (Exception)
        {
            // 速度変更の失敗は通知しない（試聴だけの機能）。
        }
    }

    private void ToggleLoop()
    {
        _loop = !_loop;
        OnPropertiesChanged(nameof(IsLoopEnabled));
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
                break;

            case UiCommand.StepBackward:
            case UiCommand.StepForward:
                await _services.Playback.PauseAsync().ConfigureAwait(true);
                await _services.Playback.StepFramesAsync(command == UiCommand.StepForward ? 1 : -1).ConfigureAwait(true);
                break;

            case UiCommand.SeekBackwardOneSecond:
                await SeekSecondsAsync(Math.Max(0, PlayheadSeconds - 1)).ConfigureAwait(true);
                break;

            case UiCommand.SeekForwardOneSecond:
                await SeekSecondsAsync(Math.Min(_durationSeconds, PlayheadSeconds + 1)).ConfigureAwait(true);
                break;

            case UiCommand.BoundaryPrevious:
                await MoveToBoundaryAsync(-1).ConfigureAwait(true);
                break;

            case UiCommand.BoundaryNext:
                await MoveToBoundaryAsync(1).ConfigureAwait(true);
                break;

            case UiCommand.GoToStart:
                await SeekAsync(VideoStartPts).ConfigureAwait(true);
                break;

            case UiCommand.GoToEnd:
                await SeekAsync(Math.Max(0, _videoEndPts - _frameDuration)).ConfigureAwait(true);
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
                break;

            case UiCommand.GoToTargetEnd:
                if (_clips.Target?.EndPts is { } targetEnd) await SeekAsync(Math.Max(0, targetEnd - _frameDuration)).ConfigureAwait(true);
                break;

            case UiCommand.PlayTargetClip:
                await PlayTargetClipAsync(loop: _loop).ConfigureAwait(true);
                break;

            case UiCommand.PlayBoundaryCheck:
                await PlayBoundaryCheckAsync().ConfigureAwait(true);
                break;

            case UiCommand.Split:
                ApplyEdit(session => session.Split(_playheadPts));
                break;

            case UiCommand.TargetPreviousClip:
                await MoveTargetClipAsync(-1).ConfigureAwait(true);
                break;

            case UiCommand.TargetNextClip:
                await MoveTargetClipAsync(1).ConfigureAwait(true);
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
                break;

            case UiCommand.Undo:
                ApplyEdit(session => session.Undo());
                break;

            case UiCommand.Redo:
                ApplyEdit(session => session.Redo());
                break;

            case UiCommand.Open:
                await OpenFromPickerAsync().ConfigureAwait(true);
                break;

            case UiCommand.PreviousRecording:
                await SwitchRecordingAsync(-1).ConfigureAwait(true);
                break;

            case UiCommand.NextRecording:
                await SwitchRecordingAsync(1).ConfigureAwait(true);
                break;

            case UiCommand.Export:
                await StartExportAsync().ConfigureAwait(true);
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
        await ApplyLoopAsync().ConfigureAwait(true);
        await _services.Playback.PlayAsync().ConfigureAwait(true);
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
        _boundaryCheckPhase = 1;
        await SeekAsync(target.StartPts!.Value).ConfigureAwait(true);
        await _services.Playback.PlayAsync().ConfigureAwait(true);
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

    /// <summary>一覧を再構築する。既存の行は作り直さず、値だけを更新して選択とフォーカスを保つ。</summary>
    private void RebuildClips()
    {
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
            var rangeText = "境界を計算中";
            var lengthText = "---";
            states.Add((new ClipCardState(
                PendingId(i),
                ordered.Count + i + 1,
                null,
                startPts,
                endPts,
                startSeconds,
                endSeconds,
                rangeText,
                lengthText,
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

        OnPropertiesChanged(nameof(HasClips), nameof(ClipCountText), nameof(TotalText), nameof(TargetText), nameof(ShowEmptyClipsHint), nameof(SaveButtonText));
    }

    private static Guid PendingId(int index)
    {
        // 索引前の行に安定した Id を与える（負の連番を名前空間化）。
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


    // ---- 保存先・容量 ----
