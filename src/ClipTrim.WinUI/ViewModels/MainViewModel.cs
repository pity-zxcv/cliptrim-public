using System.Collections.ObjectModel;
using System.Diagnostics;
using System.Windows.Input;
using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Capacity;
using ClipTrim.Core.Editing;
using ClipTrim.Core.Learning;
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
using ClipTrim.WinUI.ViewModels.Playback;
using ClipTrim.WinUI.ViewModels.Session;
using ClipTrim.WinUI.ViewModels.Suggestions;
using ClipTrim.WinUI.ViewModels.Thumbnails;

namespace ClipTrim.WinUI.ViewModels;

/// <summary>
/// 1画面（ui-spec §2）全体の ViewModel。WinUI の型を持たないので、ヘッドレスで状態遷移とキー操作を検証できる。
/// 画面状態は <see cref="UiScreenState"/>、編集の正本は IEditSession、再生の正本は IPlaybackController。
/// </summary>
public sealed class MainViewModel
    : ObservableObject, IClipActions, IExportResultActions, ISessionStateTarget, IOutputPlaybackTarget,
      IThumbnailTarget, ISuggestionTarget, IReviewTarget, IDiscardReviewTarget, IDisposable
{
    private const long FrameTicksFallback = 64;

    /// <summary>再生位置の UI 更新の間隔。240fps 素材（4.17ms 間隔）でも画面は 60Hz 程度で十分。</summary>
    private const double PositionApplyIntervalMs = 1000.0 / 60.0;


    /// <summary>最近使った動画の表示件数（ui-spec §3）。</summary>
    private const int MaxRecentVideos = 10;


    private static readonly double[] SpeedValues = { 0.25, 0.5, 1.0, 2.0, 4.0, 8.0 };
    private static readonly string[] SpeedLabels = { "0.25×", "0.5×", "1×", "2×", "4×", "8×" };

    /// <summary>速度の一覧で 1× の位置。K での復帰・L の開始・J の下限に使う。</summary>
    private const int NormalSpeedIndex = 2;

    /// <summary>J で止まっているとき戻る秒数（mpv は逆再生できないので、短いシークの繰り返しで代用する）。</summary>
    public const double ShuttleBackSeconds = 5;

    private readonly UiServices _services;
    private readonly IUiDispatcher _ui;
    private readonly TimeProvider _time;
    private readonly NotificationState _notification = new();
    private readonly Dictionary<Guid, string> _clipStatus = new();

    private readonly ObservableCollection<ExportResultItemViewModel> _exportResults = new();

    private ITimer? _notificationTimer;
    /// <summary>セッションの自動保存・復元（ui-spec §11）。切り出した担当へ委譲する。</summary>
    private readonly EditingSessionCoordinator _sessionCoordinator;
    /// <summary>保存結果の再生（出力ファイルを開く・元動画へ戻す）。切り出した担当へ委譲する。</summary>
    private readonly OutputPlaybackCoordinator _outputPlayback;
    /// <summary>サムネイル取得（先頭/末尾・ホバー・先回り・キャッシュ・波形）。切り出した担当へ委譲する。</summary>
    private readonly ThumbnailCoordinator _thumbnails;
    /// <summary>切り方の提案の取得・保持・採用（docs/auto-cut-learning-plan.md §6.3）。</summary>
    private readonly SuggestionCoordinator _suggestions;
    /// <summary>提案クリップのプレビュー確認と承認（§6.2）。</summary>
    private readonly ReviewCoordinator _review;
    /// <summary>元動画の削除前の「捨てる部分の確認」（§6.4）。</summary>
    private readonly DiscardReviewCoordinator _discardReview;

    // 提案・確認（M3）。サービスは任意（null なら機能ごと無効。編集と保存はそのままできる）。
    private IClipSuggestionService? _suggestionService;
    private ILearningStatusProvider? _learningStatus;
    /// <summary>学習パネルの材料（Core の口）。null なら学習パネルを出さない。</summary>
    private ILearningPanelProvider? _learningPanel;
    /// <summary>自動化レベルの上限と CV のしきい値（設定）。null なら上限を変えられない。</summary>
    private IAutomationLevelStore? _automationLevels;
    private CancellationTokenSource? _suggestionCts;
    private bool _disposed;

    // 再生位置の間引き（240fps 素材の通知を UI 上は 60Hz 程度にまとめる）
    private PlaybackPosition? _latestPosition;
    private bool _positionApplyQueued;
    private long _lastPositionApplyTimestamp;

    // 実測カウンタ（ヘッドレス検証と実機ログで同じ値を出す）
    private long _positionEventCount;
    private long _positionApplyCount;

    // 再生の失敗（GPU 再生の失敗・IPC の再接続上限に達したときの導線。ui-spec §9）
    private bool _playbackFailed;
    private string _playbackFailureTitle = "GPU再生を開始できませんでした";
    private string _playbackFailureDetail = string.Empty;
    private string? _playbackFailureNoticeTitle;
    private string? _playbackFailureNoticeDetail;
    private bool _playbackRecovering;
    private bool _playbackEverLoaded;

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

    // 録画キュー・先回り計算・直列保存（learning-plan M5）
    private readonly RecordingQueueCoordinator _queue = new();
    private bool _learningExcluded;
    private readonly ExportCoordinator _exportCoordinator;
    private readonly PrefetchCoordinator _prefetch;
    private readonly HashSet<string> _deletedSources = new(StringComparer.OrdinalIgnoreCase);
    private SuggestionSet? _prefetchedSuggestion;
    private bool _isQueueVisible = true;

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

    // 保存対象の判定（安全境界の外・完全重複・提案の未確認を保存対象から外す）
    private IReadOnlyList<CutRange> _exportableClips = Array.Empty<CutRange>();
    private IReadOnlyList<EditNotification> _blockingExportIssues = Array.Empty<EditNotification>();
    private int _pendingReviewCount;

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
    // 音声波形（捨てる部分の確認で、モデルが無い時期の「音量上位」の代用に使う。§6.4-1）。
    private IReadOnlyList<float>? _waveformPeaks;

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
        KeepLastCommand = new RelayCommand(() => _ = ExecuteCommandAsync(UiCommand.KeepLastSeconds), () => CanKeepLast);
        _keepLastIndex = NearestKeepLastIndex(_services.Settings?.KeepLastSeconds ?? 30);
        PlayTargetClipCommand = new RelayCommand(() => _ = ExecuteCommandAsync(UiCommand.PlayTargetClip));
        BoundaryCheckCommand = new RelayCommand(() => _ = ExecuteCommandAsync(UiCommand.PlayBoundaryCheck));
        BeginPositionInputCommand = new RelayCommand(BeginPositionInput);
        CommitPositionInputCommand = new RelayCommand(CommitPositionInput);
        CancelPositionInputCommand = new RelayCommand(CancelPositionInput);
        RetryPlaybackCommand = new RelayCommand(
            () => _ = RecoverPlaybackAsync(useCpu: false),
            () => PlaybackFailureVisible && !IsPlaybackRecovering);
        PlayWithCpuCommand = new RelayCommand(
            () => _ = RecoverPlaybackAsync(useCpu: true),
            () => PlaybackFailureVisible && PlaybackCpuAvailable && !IsPlaybackRecovering);
        OpenRecentCommand = new RelayCommand<string>(path =>
        {
            if (!string.IsNullOrEmpty(path)) _ = OpenAsync(path);
        });
        RestoreSourcePlaybackCommand = new RelayCommand(() => _ = RestoreSourcePlaybackAsync(), () => IsPlayingOutput);
        CleanupResidualsCommand = new RelayCommand(() => _ = CleanupResidualsAsync(), () => ResidualNoticeVisible);
        OpenOutputFolderCommand = new RelayCommand(OpenOutputFolder, () => CanOpenOutputFolder);
        // N / A キーと同じ操作をボタンからも呼べるようにする（1キー1機能・入口は1つ）。
        ReviewNextSuggestionCommand = new RelayCommand(() => _ = StartSuggestionPreviewAsync(), () => CanStartSuggestionPreview);
        ApproveSuggestionCommand = new RelayCommand(() => ApproveSuggestion(), () => CanApproveSuggestion);
        RejectSuggestionCommand = new RelayCommand(RejectSuggestion, () => CanRejectSuggestion);
        PlayDiscardCandidateCommand = new RelayCommand<int>(index => PlayDiscardCandidate(index));
        KeepDiscardCandidateCommand = new RelayCommand<int>(index => KeepDiscardCandidateDiscarded(index));
        ToggleQueueCommand = new RelayCommand(() => IsQueueVisible = !IsQueueVisible);
        ToggleLearningExcludedCommand = new RelayCommand(ToggleLearningExcluded);
        OpenQueueItemCommand = new RelayCommand<string>(path =>
        {
            if (!string.IsNullOrEmpty(path)) _ = OpenRecordingAtAsync(IndexOfRecording(path));
        });

        // タイマーはスレッドプール上で発火する。XAML へ通知する処理は必ず UI スレッドへ渡す
        // （渡さないと PropertyChanged が RPC_E_WRONG_THREAD で落ちる）。
        _notificationTimer = _time.CreateTimer(_ => _ui.Post(TickNotification), null, TimeSpan.FromMilliseconds(250), TimeSpan.FromMilliseconds(250));
        // セッションの自動保存（500ms デバウンス）・flush・復元は EditingSessionCoordinator が持つ。
        _sessionCoordinator = new EditingSessionCoordinator(_services.Session, _ui, _time, this);
        // 保存結果の再生とサムネイル取得も切り出した担当へ委譲する。
        _outputPlayback = new OutputPlaybackCoordinator(_services.Playback, _ui, this);
        _outputPlayback.Changed += (_, _) => OnPropertiesChanged(nameof(IsPlayingOutput), nameof(OutputPlaybackText));
        _thumbnails = new ThumbnailCoordinator(_services.Thumbnails, _services.ThumbnailBatch, _services.Waveform, _ui, this);
        // 提案・プレビュー確認・捨てる部分の確認も切り出した担当へ委譲する（MainViewModel を肥大させない）。
        _suggestions = new SuggestionCoordinator(_ui, this);
        _review = new ReviewCoordinator(_services.Playback, _ui, this);
        _discardReview = new DiscardReviewCoordinator(_ui, this);
        // 保存の直列実行と、未処理録画の先回り計算も切り出した担当へ委譲する（learning-plan M5）。
        _exportCoordinator = new ExportCoordinator(_services.Export, _services.SourceDeletion, _ui);
        _exportCoordinator.StateChanged += (_, _) => SyncQueueStates();
        _prefetch = new PrefetchCoordinator(_services.Indexer, _services.ClipSuggestion, _ui);
        _prefetch.ItemReady += (_, _) => SyncQueueStates();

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

    /// <summary>
    /// 保存ゲート（保存できるクリップ・保存を妨げる理由・未確認の提案の件数）を取り直して通知する。
    /// </summary>
    /// <remarks>
    /// 通常は <see cref="HandleEditResult"/> と索引完成の経路が自動で呼ぶ。提案を画面の外から
    /// 追加する検証（UiHarness）が、編集セッションへ直接触った後に同じ経路を通すための公開口。
    /// 提案の配置が画面に入ったら（M3）この口は不要になる。
    /// </remarks>
    public void RefreshExportGateForTests()
    {
        RefreshExportableClips();
        OnPropertiesChanged(
            nameof(CanExport),
            nameof(SaveButtonText),
            nameof(PendingReviewCount),
            nameof(ExportDisabledReasonText),
            nameof(ExportDisabledReasonVisible),
            nameof(ExportBlockedReasonText));
        UpdateCommandStates();
    }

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

    // ---- 録画キュー（learning-plan M5）----

    /// <summary>キューに出す録画（録画一覧の順序のまま。各行は <see cref="RecordingQueueItem"/>）。</summary>
    public ObservableCollection<RecordingQueueItem> QueueItems => _queue.Items;

    /// <summary>キューに出せる録画があるか。</summary>
    public bool HasQueueItems => _queue.Items.Count > 0;

    /// <summary>キューを開閉するか（1120 DIP 未満では XAML の幅判定で常に畳む）。</summary>
    public bool IsQueueVisible
    {
        get => _isQueueVisible;
        set
        {
            if (!SetProperty(ref _isQueueVisible, value)) return;
            OnPropertiesChanged(nameof(IsQueuePanelVisible), nameof(ToggleQueueButtonText));
        }
    }

    /// <summary>キューのパネルを出すか（開閉 + 中身の有無。1120 DIP 未満は XAML 側で畳む）。</summary>
    public bool IsQueuePanelVisible => _isQueueVisible && HasQueueItems;

    /// <summary>キューの開閉ボタンの文言。</summary>
    public string ToggleQueueButtonText => _isQueueVisible ? "録画 −" : "録画 ＋";

    /// <summary>この録画が学習の記録対象外か（対象外の間は保存しても学習例にしない）。</summary>
    public bool IsLearningExcluded => _learningExcluded;

    /// <summary>除外ボタンの文言。</summary>
    public string LearningExcludeButtonText => _learningExcluded ? "学習に使う" : "この録画は学習に使わない";

    /// <summary>除外ボタンを使えるか（録画を開いていて学習が有効なとき）。</summary>
    public bool CanToggleLearningExclude => HasSource && _services.LearningRecorder is not null;

    /// <summary>学習の記録対象外を切り替える。保存した学習例の有無にかかわらず先に効く（実体キーで記憶）。</summary>
    private void ToggleLearningExcluded()
    {
        if (_index?.Source is not { } source || _services.LearningRecorder is null) return;
        _learningExcluded = !_learningExcluded;
        _services.LearningRecorder.SetTrainingExcluded(source, _learningExcluded);
        _notification.SetResult(_learningExcluded
            ? "この録画の保存は学習例にしません"
            : "この録画を学習の対象に戻しました");
        OnPropertiesChanged(nameof(IsLearningExcluded), nameof(LearningExcludeButtonText));
    }

    /// <summary>キューの件数と進捗の要約。</summary>
    public string QueueSummaryText
    {
        get
        {
            var total = _queue.Items.Count;
            if (total == 0) return string.Empty;
            var done = _queue.Items.Count(item => item.State is QueueItemState.Saved or QueueItemState.Deleted);
            var remaining = total - done;
            return total + " 件（残り " + remaining + " 件）";
        }
    }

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

    // 保存中でも開ける。保存は ExportCoordinator が裏で直列に続け、戻ったときに結果を復元する（learning-plan M5）。
    public bool CanOpenVideo => !_isOpening;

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

    /// <summary>
    /// 提案クリップのうち未確認の件数（docs/auto-cut-learning-plan.md §6.1）。
    /// 承認まで保存させない（不変条件 I2）。件数は Core の編集セッションから取る。
    /// </summary>
    public int PendingReviewCount => _pendingReviewCount;

    // ---- 提案と確認（docs/auto-cut-learning-plan.md §6.2・§6.3・§6.4。M3a） ----
    //
    // 状態の正本は担当クラス（ViewModels/Suggestions）にあり、ここは画面へ渡す薄い射影だけを持つ。
    // M3b はこのプロパティとコマンドを使って描く（ViewModel 側の追加実装は要らない）。

    /// <summary>
    /// 切り方の提案を出すサービス（任意。null なら提案の機能ごと無効）。
    /// 配線は AppHost が行う。後から設定できるよう init ではなくメソッドで受ける。
    /// </summary>
    public void ConfigureLearning(IClipSuggestionService? suggestions, ILearningStatusProvider? status)
    {
        _suggestionService = suggestions;
        if (!ReferenceEquals(_learningStatus, status))
        {
            if (_learningStatus is not null) _learningStatus.Changed -= OnLearningStatusChanged;
            _learningStatus = status;
            if (_learningStatus is not null) _learningStatus.Changed += OnLearningStatusChanged;
        }
        HookLearningPanel();
        OnPropertiesChanged(
            nameof(LearningLevel),
            nameof(SuggestionStatusText),
            nameof(HasLearningStatus),
            nameof(LearningHeadline),
            nameof(LearningNextRequirement),
            nameof(LearningRecentSentence),
            nameof(LearningNotice),
            nameof(LearningDemoted),
            nameof(LearningLimitedByCap),
            nameof(LearningReasons),
            nameof(LearningCap),
            nameof(HasLearningPanel));
        UpdateCommandStates();
        MaybeShowLevelOneNotice();
    }

    /// <summary>
    /// 学習の状態が変わった（バックグラウンドの再学習・モデル採用・巻き戻し・消去）。
    /// どのスレッドから来ても UI スレッドへ渡し、ヘッダーのチップを更新する。
    /// </summary>
    private void OnLearningStatusChanged(object? sender, LearningStatus status)
    {
        _ui.Post(() =>
        {
            if (_disposed) return;
            // 自動化レベルが変わったら先回り計算の対象を取り直す（learning-plan M5）。
            _prefetch.Update(_recordings, _sourcePath, LearningLevel);
            SyncQueueStates();
            OnPropertiesChanged(
                nameof(LearningStatus),
                nameof(LearningLevel),
                nameof(SuggestionStatusText));
            MaybeShowLevelOneNotice();
        });
    }

    private bool _levelOneNoticeShownThisRun;

    /// <summary>
    /// 学習が「提案」（レベル 1）に初めて届いたとき、通知帯で 1 回だけ案内する。
    /// 案内済みは settings.json に記憶し、以後は出さない（降格して再び届いても出さない）。
    /// </summary>
    private void MaybeShowLevelOneNotice()
    {
        if (_levelOneNoticeShownThisRun) return;
        if (_learningStatus is not { } status || status.Current.Level < AutomationLevel.Suggest) return;
        if (_services.Settings?.LevelOneNoticeShown == true)
        {
            _levelOneNoticeShownThisRun = true;
            return;
        }

        _levelOneNoticeShownThisRun = true;
        _notification.SetResult("学習が進み、切り方の提案が出せるようになりました。提案は、プレビューで確かめて承認するまで保存されません");
        _ = PersistLevelOneNoticeAsync();
    }

    private async Task PersistLevelOneNoticeAsync()
    {
        if (_services.Settings is not { } settings) return;
        try
        {
            settings.SetLevelOneNoticeShown(true);
            await settings.SaveAsync().ConfigureAwait(false);
        }
        catch (Exception)
        {
            // 記憶できなくても、今回の起動では 1 回しか出さない。
        }
    }

    /// <summary>
    /// 学習パネルの材料（Core の <see cref="ILearningPanelProvider"/>）を購読する。
    /// 未接続のときは学習パネルを出さない（§7.3）。
    /// </summary>
    public void ConfigureLearningPanel(ILearningPanelProvider? panel, IAutomationLevelStore? levels)
    {
        _learningPanel = panel;
        _automationLevels = levels;
        HookLearningPanel();
        OnPropertiesChanged(
            nameof(HasLearningPanel),
            nameof(LearningHeadline),
            nameof(LearningLevelLabel),
            nameof(LearningNextRequirement),
            nameof(LearningRecentSentence),
            nameof(LearningNotice),
            nameof(LearningDemoted),
            nameof(LearningLimitedByCap),
            nameof(LearningReasons),
            nameof(LearningCap),
            nameof(CanChangeAutomationCap));
    }

    private void HookLearningPanel()
    {
        if (_learningPanel is null) return;
        _learningPanel.Changed -= OnLearningPanelChanged;
        _learningPanel.Changed += OnLearningPanelChanged;
    }

    private void OnLearningPanelChanged(object? sender, LearningPanelView view)
    {
        _ui.Post(() =>
        {
            if (_disposed) return;
            OnPropertiesChanged(
                nameof(HasLearningPanel),
                nameof(LearningHeadline),
                nameof(LearningLevelLabel),
                nameof(LearningNextRequirement),
                nameof(LearningRecentSentence),
                nameof(LearningNotice),
                nameof(LearningDemoted),
                nameof(LearningLimitedByCap),
                nameof(LearningReasons),
                nameof(LearningCap),
                nameof(CanChangeAutomationCap));
        });
    }

    /// <summary>学習パネルを出せるか（ILearningPanelProvider が接続されているか）。</summary>
    public bool HasLearningPanel => _learningPanel is not null;

    private LearningPanelView? Panel =>
        _learningPanel is null ? null : _learningPanel.Current;

    /// <summary>ヘッダーのチップに出す 1 行（「学習 12 本・提案」）。</summary>
    public string LearningHeadline => Panel?.Headline ?? string.Empty;

    /// <summary>レベルの表示名（「提案」など）。</summary>
    public string LearningLevelLabel => Panel?.LevelLabel ?? string.Empty;

    /// <summary>次のレベルまでの条件（平易な文）。</summary>
    public string LearningNextRequirement => Panel?.NextRequirement ?? string.Empty;

    /// <summary>直近 10 本の実績（「そのまま使えた 6 本／…」）。</summary>
    public string LearningRecentSentence => Panel?.RecentSentence ?? string.Empty;

    /// <summary>昇降格の通知（1 行）。</summary>
    public string LearningNotice => Panel?.Notice ?? string.Empty;

    /// <summary>直近の実績で 1 段下がったか。</summary>
    public bool LearningDemoted => Panel?.Demoted ?? false;

    /// <summary>上限の設定で頭打ちになっているか。</summary>
    public bool LearningLimitedByCap => Panel?.LimitedByCap ?? false;

    /// <summary>判定の理由（パネルの補足）。</summary>
    public IReadOnlyList<string> LearningReasons => Panel?.Reasons ?? (IReadOnlyList<string>)Array.Empty<string>();

    /// <summary>自動化レベルの上限。</summary>
    public AutomationLevel LearningCap => Panel?.Cap ?? AutomationLevel.Queue;

    /// <summary>上限レベルを変えられるか（設定の口が接続されているか）。</summary>
    public bool CanChangeAutomationCap => _automationLevels is not null;

    /// <summary>自動化レベルの上限を変える（設定は AppSettingsStore が永続化する）。</summary>
    public void SetAutomationCap(AutomationLevel cap)
    {
        if (_automationLevels is null) return;
        _automationLevels.SetCap(cap);
        _ = _automationLevels.SaveAsync();
        OnPropertiesChanged(nameof(LearningCap), nameof(LearningLevel), nameof(CanChangeAutomationCap));
    }

    /// <summary>学習の状態（任意。null なら学習の表示を出さない）。</summary>
    public LearningStatus? LearningStatus => _learningStatus?.Current;

    /// <summary>学習の状態を表示できるか（ILearningStatusProvider が接続されているか）。</summary>
    public bool HasLearningStatus => _learningStatus is not null;

    /// <summary>いまの自動化レベル（§5.7）。学習が未接続なら収集のみ。</summary>
    public AutomationLevel LearningLevel => _learningStatus?.Current.Level ?? AutomationLevel.Collecting;

    /// <summary>提案の状態（§6.5）。「提案なし」と「計算できなかった」を区別する。</summary>
    public SuggestionStatus SuggestionStatus => _suggestions.Status;

    /// <summary>提案の状態文。学習が未接続なら空。</summary>
    public string SuggestionStatusText => _suggestionService is null ? string.Empty : _suggestions.StatusText;

    /// <summary>提案の状態を表示するか（提案サービスが接続されているか）。</summary>
    public bool HasSuggestions => _suggestionService is not null;

    /// <summary>まだ採用していない提案（レベル 1 のタイムライン表示に使う）。</summary>
    public IReadOnlyList<SuggestedRange> PendingSuggestions => _suggestions.Pending;

    /// <summary>まだ採用していない提案の数。</summary>
    public int PendingSuggestionCount => _suggestions.UnadoptedCount;

    /// <summary>提案クリップの確認の進み具合（「提案 2 / 3 を確認済み」）。</summary>
    public string ReviewSummaryText => _review.SummaryText;

    /// <summary>いま確認中の提案クリップ。確認していなければ null。</summary>
    public Guid? ReviewClipId => _review.ReviewClipId;

    /// <summary>プレビューの進み具合（「先頭を再生中」など）。</summary>
    public string ReviewProgressText => _review.ProgressText;

    /// <summary>承認できるか（プレビュー再生を最後まで流した後だけ true。§6.2・不変条件 I2）。</summary>
    public bool CanApproveSuggestion => _review.CanApprove;

    /// <summary>承認できない理由（承認できるときは空）。</summary>
    public string ApproveSuggestionDisabledReason => _review.ApproveDisabledReason ?? string.Empty;

    /// <summary>承認の理由表示を出すか。</summary>
    public bool ApproveSuggestionReasonVisible => !_review.CanApprove && _review.ReviewClipId is not null;

    /// <summary>提案の確認モードを出すか（未確認の提案クリップがある）。</summary>
    public bool IsReviewMode => _pendingReviewCount > 0;

    /// <summary>次の未確認の提案をプレビュー再生できるか（N キー・「プレビュー」ボタン）。</summary>
    public bool CanStartSuggestionPreview =>
        HasSource
        && _session is not null
        && UiRules.IsEditingEnabled(_screen)
        && (_pendingReviewCount > 0 || _suggestions.UnadoptedCount > 0);

    /// <summary>提案を却下できるか（対象が提案クリップのとき）。</summary>
    public bool CanRejectSuggestion =>
        HasSource && _session is not null && UiRules.IsEditingEnabled(_screen) && _session.State.Target is { Origin: ClipOrigin.Suggested };

    /// <summary>タイムラインのスコア帯に使う、セグメントごとの「残す」確率。無ければ null。</summary>
    public IReadOnlyList<float>? SuggestionSegmentScores => _suggestions.SegmentScores;

    /// <summary>提案の理由（人の読める文）。</summary>
    public IReadOnlyList<string> SuggestionReasons(SuggestedRange range) => range.Reasons;

    // ---- 捨てる部分の確認（§6.4。M3a。描画は M3b） ----

    /// <summary>見逃し候補（保存範囲の外でスコアが高い順、最大 5 件）。</summary>
    public IReadOnlyList<MissedCandidate> DiscardCandidates => _discardReview.Candidates;

    /// <summary>捨てる区間の一覧（時刻順。サムネイルの実描画は M3b）。</summary>
    public IReadOnlyList<DiscardSegment> DiscardSegments => _discardReview.DiscardSegments;

    /// <summary>「捨てる部分の確認」が済んだか（候補 0 件なら true）。</summary>
    public bool IsDiscardReviewDone => _discardReview.IsDone;

    /// <summary>削除できない理由（捨てる部分の確認が済んでいなければ非空。§6.4-3・不変条件 I4）。</summary>
    public string DiscardReviewBlockingReason => _discardReview.BlockingReason ?? string.Empty;

    /// <summary>削除確認に出す案内（「見逃し候補 3 件（残り 2 件を確認してください）」）。</summary>
    public string DiscardReviewSummaryText => _discardReview.SummaryText;

    /// <summary>捨てる部分の確認の見出し。</summary>
    public string DiscardReviewTitle => _discardReview.Title;

    /// <summary>音声波形が読めているか（捨てる部分の確認で、モデルが無い時期の音量の代用に使う）。</summary>
    public bool HasWaveform => _waveformPeaks is { Count: > 0 };

    /// <summary>見逃し候補を「再生」で確認する（元動画のその位置へ移動して再生する）。</summary>
    public void PlayDiscardCandidate(int index)
    {
        _discardReview.Play(index);
        UpdateDerived();
    }

    /// <summary>見逃し候補を「残さない」で確認する。</summary>
    public void KeepDiscardCandidateDiscarded(int index)
    {
        _discardReview.KeepDiscarded(index);
        UpdateDerived();
    }

    /// <summary>
    /// 提案のプレビュー再生を始める（N キー・「プレビュー」ボタン）。
    /// 提案が未採用なら先に採用する（docs/auto-cut-learning-plan.md §7.4）。
    /// </summary>
    public async Task StartSuggestionPreviewAsync()
    {
        if (_session is null) return;
        if (!UiRules.IsEditingEnabled(_screen)) return;

        if (_pendingReviewCount == 0 && _suggestions.UnadoptedCount > 0)
        {
            // まだクリップとして置かれていない提案がある。1 件採用してから確認する。
            var next = _suggestions.Pending[0];
            _suggestions.Adopt(next.SuggestionId);
        }

        await _review.StartAsync().ConfigureAwait(true);
        UpdateDerived();
    }

    /// <summary>対象の提案クリップを承認する（A キー・「承認」ボタン。プレビュー完了後のみ有効）。</summary>
    public bool ApproveSuggestion()
    {
        var approved = _review.Approve();
        UpdateDerived();
        return approved;
    }

    /// <summary>提案候補を 1 件採用して未確認クリップとして置く（レベル 1）。</summary>
    public bool AdoptSuggestion(Guid suggestionId)
    {
        var adopted = _suggestions.Adopt(suggestionId);
        UpdateDerived();
        return adopted;
    }

    public ICommand ReviewNextSuggestionCommand { get; private set; } = null!;

    public ICommand ApproveSuggestionCommand { get; private set; } = null!;

    public ICommand RejectSuggestionCommand { get; private set; } = null!;

    public ICommand PlayDiscardCandidateCommand { get; private set; } = null!;

    public ICommand KeepDiscardCandidateCommand { get; private set; } = null!;

    public bool CanExport => _pendingReviewCount == 0 && UiRules.CanExport(
        _screen,
        _index is not null,
        _exportableClips.Count,
        StorageUsable,
        _blockingExportIssues.Count);

    public string ExportDisabledReasonText =>
        _screen is UiScreenState.Saved or UiScreenState.PartialSuccess
            ? "保存が終わっています（編集に戻ると再度保存できます）"
            // 編集画面で提案が未確認なら、他の理由より先に「なぜ押せないか」を出す。
            : (_screen is UiScreenState.Editing ? UiRules.PendingReviewReason(_pendingReviewCount) : null)
                ?? UiRules.ExportDisabledReason(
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
        _outputPlayback.CheckFailed);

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

    /// <summary>
    /// 「元動画を完全削除」の可否。既存の条件に加えて、<b>捨てる部分の確認</b>が済んでいること
    /// （docs/auto-cut-learning-plan.md §6.4-3・不変条件 I4）。見逃し候補のすべてに
    /// 「再生」か「残さない」を押すまで有効にしない。
    /// </summary>
    public bool CanConfirmDelete => UiRules.CanConfirmDeleteSource(_screen, CanRequestDelete, _discardReview.IsDone);

    public bool IsConfirmProgressVisible => !(_strongVerification?.Ready ?? false);

    public string ConfirmDeleteButtonText => "元動画を完全削除";

    public bool IsHelpVisible
    {
        get => _helpVisible;
        set => SetProperty(ref _helpVisible, value);
    }

    // ---- 再生の失敗（ui-spec §9「GPU再生に失敗」） ----

    public bool PlaybackFailureVisible => _playbackFailed;

    public string PlaybackFailureText => _playbackFailureTitle;

    /// <summary>復旧操作の実行中か（ボタンを無効にして二重実行を防ぐ）。</summary>
    public bool IsPlaybackRecovering => _playbackRecovering;

    public string PlaybackFailureDetail => _playbackFailureDetail;

    /// <summary>CPU 再生へ切り替えられる実装か（IPlaybackRecovery を実装しているか）。</summary>
    public bool PlaybackCpuAvailable => _services.Playback is ClipTrim.Core.Abstractions.IPlaybackRecovery;

    // ---- 保存結果の再生（出力ファイルを開く。ui-spec §5） ----

    public bool IsPlayingOutput => _outputPlayback.IsPlayingOutput;

    public string OutputPlaybackText => _outputPlayback.Text;

    // ---- 最近使った動画（ui-spec §3。最大10件・端末内のみ） ----

    public ObservableCollection<RecentVideoItemViewModel> RecentVideos { get; } = new();

    public bool HasRecentVideos => RecentVideos.Count > 0;

    public string RecentVideosTitle => "最近使った動画";

    // ---- 実測値（ヘッドレス検証・実機ログ用） ----

    /// <summary>位置通知の間引きとホバーのキャッシュの累計。</summary>
    public UiPerfCounters PerfCounters => new(
        Interlocked.Read(ref _positionEventCount),
        Interlocked.Read(ref _positionApplyCount),
        _thumbnails.CacheHits,
        _thumbnails.CacheMisses,
        _thumbnails.PrefetchedCount);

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
        "N: 次の未確認の提案をプレビュー再生 / A: 提案を承認（プレビュー完了後）",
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
            _thumbnails.SchedulePrefetch();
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

    /// <summary>録画キューの開閉（learning-plan M5）。</summary>
    public ICommand ToggleQueueCommand { get; }

    /// <summary>この録画を学習の記録対象から外す・戻す（無関係な編集が学習に混ざらないようにする）。</summary>
    public ICommand ToggleLearningExcludedCommand { get; }

    /// <summary>キューの 1 件を開く（パスを引数に取る。learning-plan M5）。</summary>
    public ICommand OpenQueueItemCommand { get; }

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

    // ---- 末尾から N 秒を残す（docs/auto-cut-learning-plan.md §7.6-1。ui-spec §4.6） ----

    private static readonly int[] KeepLastOptions = { 15, 30, 60, 90 };
    private static readonly string[] KeepLastLabels = { "15 秒", "30 秒", "60 秒", "90 秒" };
    private int _keepLastIndex = 1;

    /// <summary>選べる秒数（15 / 30 / 60 / 90）。</summary>
    public IReadOnlyList<string> KeepLastItems => KeepLastLabels;

    /// <summary>選択中の秒数。変えると設定（settings.json）へ記憶する。</summary>
    public int SelectedKeepLastIndex
    {
        get => _keepLastIndex;
        set
        {
            if (value < 0 || value >= KeepLastOptions.Length) return;
            if (!SetProperty(ref _keepLastIndex, value)) return;
            OnPropertiesChanged(nameof(KeepLastSecondsValue), nameof(KeepLastButtonText));
            _ = PersistKeepLastSecondsAsync(KeepLastOptions[value]);
        }
    }

    /// <summary>「末尾から残す」の秒数。</summary>
    public int KeepLastSecondsValue => KeepLastOptions[_keepLastIndex];

    public string KeepLastButtonText => "末尾 " + KeepLastSecondsValue + " 秒を残す";

    public ICommand KeepLastCommand { get; }

    /// <summary>末尾を残すクリップを作れるか（索引完成後の編集中）。</summary>
    public bool CanKeepLast => _session is not null && UiRules.IsEditingEnabled(_screen);

    /// <summary>保存済みの秒数に最も近い選択肢を選ぶ（手で書き換えた値でも壊れない）。</summary>
    private static int NearestKeepLastIndex(int seconds)
    {
        var best = 1;
        for (var i = 0; i < KeepLastOptions.Length; i++)
        {
            if (Math.Abs(KeepLastOptions[i] - seconds) < Math.Abs(KeepLastOptions[best] - seconds)) best = i;
        }
        return best;
    }

    private async Task PersistKeepLastSecondsAsync(int seconds)
    {
        if (_services.Settings is not { } settings) return;
        try
        {
            settings.SetKeepLastSeconds(seconds);
            await settings.SaveAsync().ConfigureAwait(false);
        }
        catch (Exception)
        {
            // 記憶できなくても今回は選んだ秒数で使える。
        }
    }

    /// <summary>
    /// 末尾から N 秒以上を残すクリップを 1 操作で作る（T キー・ボタン）。
    /// 開始は「終端 − N 秒」を床寄せで安全境界へ吸着する（N 秒より短くならない）。終了は動画の終端。
    /// 編集は ClipListEditor.AddClip 経由なので、Undo・重複拒否・保存計画の規則はそのまま効く。
    /// </summary>
    private void KeepLastSeconds()
    {
        if (!UiRules.IsEditingEnabled(_screen)) return;
        if (_session is null)
        {
            _notification.SetResult("境界の計算が終わってから使えます");
            return;
        }

        var seconds = KeepLastSecondsValue;
        var endPts = _session.Planner.VideoEndPts;
        var requestedStart = endPts - _videoTimeBase.FromSeconds(seconds);
        var result = _session.AddClip(requestedStart, endPts);
        HandleEditResult(result, notify: !result.Changed);
        if (!result.Changed) return;

        if (_session.State.Target is { StartPts: { } start, EndPts: { } end })
        {
            var actual = _videoTimeBase.ToSeconds(end - start);
            var text = actual < seconds - 0.001
                ? "録画が " + seconds + " 秒より短いので、全体を残すクリップを作りました"
                : "末尾 " + seconds + " 秒を残すクリップを作りました（実際は "
                    + actual.ToString("0.0", System.Globalization.CultureInfo.InvariantCulture)
                    + " 秒。開始は安全な境界に合わせています）";
            _notification.SetResult(text);
        }
    }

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
        var state = _sessionCoordinator.CaptureState();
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
        // 保存中でも開ける。保存は ExportCoordinator が裏で直列に続け、
        // 戻ったときに結果を復元する（learning-plan M5）。

        await _openGate.WaitAsync(cancellationToken).ConfigureAwait(false);
        await EnsureUiThreadAsync().ConfigureAwait(false);
        _isOpening = true;
        UpdateCommandStates();
        try
        {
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

        // 順序: 進行中の自動保存・復元を捨てる → いまの状態を 1 回 flush → 新しいソースを開く。
        CancelPendingSessionWork();
        await FlushSessionAsync().ConfigureAwait(true);
        await EnsureUiThreadAsync().ConfigureAwait(false);
        await StopPlaybackAsync().ConfigureAwait(true);
        await EnsureUiThreadAsync().ConfigureAwait(false);

        // 保存結果の再生と サムネイルは担当側で状態を捨てる（キャッシュ・先回り取得・世代）。
        _outputPlayback.Reset();
        _thumbnails.Reset();
        // 提案・確認・捨てる部分の確認も、録画の切り替えで古い世代を捨てる（§8 の UiHarness 試験）。
        _suggestionCts?.Cancel();
        _suggestionCts?.Dispose();
        _suggestionCts = null;
        _suggestions.Reset();
        _review.Reset();
        _discardReview.Reset();
        _waveformPeaks = null;
        _playbackFailed = false;
        _playbackFailureTitle = "GPU再生を開始できませんでした";
        _playbackFailureDetail = string.Empty;
        _playbackFailureNoticeTitle = null;
        _playbackFailureNoticeDetail = null;
        _playbackEverLoaded = false;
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
        _learningExcluded = false;
        _exportResults.Clear();
        _prefetchedSuggestion = null;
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
                _playbackEverLoaded = true;
                firstFrameMs = openWatch.Elapsed.TotalMilliseconds;

                // 索引の完成を待たずに再生・I/O を使えるようにする（ui-spec §3-3）。
                // ここで通知しないと、再生ボタンとコマンドが索引完成まで無効のままになる。
                OnPropertiesChanged(nameof(CanPlay));
                UpdateCommandStates();
            }
            catch (Exception ex)
            {
                ShowPlaybackFailure(ex.Message);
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
            // 先回り計算済みの索引があればそれを使う（開くのを待たせない。learning-plan M5）。
            var prefetched = _prefetch.TryTake(_sourcePath);
            if (prefetched?.BlockingDetail is { } blocking)
            {
                await EnsureUiThreadAsync().ConfigureAwait(false);
                _isIndexing = false;
                _loadingStageText = string.Empty;
                _screen = UiScreenState.Editing;
                _notification.SetProblem("この動画は安全に無劣化保存できません", blocking);
                OnPropertiesChanged(nameof(IsIndexing), nameof(LoadingStageText), nameof(CanExport), nameof(ExportDisabledReasonText));
                return;
            }
            if (prefetched is not null)
            {
                _prefetchedSuggestion = prefetched.Suggestion;
            }
            if (prefetched?.Index is { } prefetchedIndex)
            {
                index = prefetchedIndex;
            }
            else if (_services.Indexer is IValidatedPacketIndexer validated)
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
            _learningExcluded = _services.LearningRecorder?.IsTrainingExcluded(index.Source) == true;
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
            // 裏で進んでいた・終わっていた保存があれば、その画面状態を復元する（learning-plan M5）。
            RestoreExportJobIfAny();
            UpdateDerived();

            // 切り方の提案を求める（§6.3）。結果は後から反映し、編集は止めない（I5）。
            RequestSuggestions();

            // サムネイル・波形は低優先度で、編集操作を待たせない（ui-spec §0-6）。
            _ = _thumbnails.LoadExtrasAsync(_indexCts.Token);
            // 表示範囲のサムネイルはホバーより先に先回りして作る（ui-spec §5・§13）。
            _thumbnails.SchedulePrefetch();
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

        // 録画キューと先回り計算の対象を一覧に合わせる（learning-plan M5）。
        _queue.Sync(_recordings);
        _prefetch.Update(_recordings, _sourcePath, LearningLevel);
        SyncQueueStates();
    }

    private async Task SwitchRecordingAsync(int direction)
    {
        if (_recordingIndex < 0) return;
        await OpenRecordingAtAsync(_recordingIndex + direction).ConfigureAwait(true);
    }

    /// <summary>録画一覧の <paramref name="index"/> 番目を開く（キューの選択と前後移動の共通経路）。</summary>
    private async Task OpenRecordingAtAsync(int index)
    {
        if (!UiRules.CanSwitchRecording(_screen)) return;
        if (index < 0 || index >= _recordings.Count) return;

        // 切替時は「キャンセル → 現状態を 1 回 flush → 新しい録画へ」の順。
        CancelPendingSessionWork();
        await FlushSessionAsync().ConfigureAwait(true);
        await EnsureUiThreadAsync().ConfigureAwait(false);
        var target = _recordings[index];
        if (target.IsWriting)
        {
            _notification.SetProblem("録画の保存が完了してから開いてください", target.FileName);
            return;
        }
        await OpenAsync(target.Path).ConfigureAwait(true);
        await EnsureUiThreadAsync().ConfigureAwait(false);
    }

    private int IndexOfRecording(string path)
    {
        for (var i = 0; i < _recordings.Count; i++)
        {
            if (string.Equals(_recordings[i].Path, path, StringComparison.OrdinalIgnoreCase)) return i;
        }
        return -1;
    }

    /// <summary>録画キューの各行の状態を、保存ジョブ・先回り・現在の録画から決め直す。</summary>
    private void SyncQueueStates()
    {
        foreach (var item in _queue.Items)
        {
            var job = _exportCoordinator.JobFor(item.Path);
            var prefetched = _prefetch.TryPeek(item.Path);
            QueueItemState state;
            if (_deletedSources.Contains(item.Path)) state = QueueItemState.Deleted;
            else if (job is { IsFinished: true, Run: { AllSucceeded: true } }) state = QueueItemState.Saved;
            else if (job is { IsFinished: false }) state = QueueItemState.Exporting;
            else if (job is { IsFinished: true }) state = QueueItemState.Failed;
            else if (item.IsWriting) state = QueueItemState.Recording;
            else if (string.Equals(item.Path, _sourcePath, StringComparison.OrdinalIgnoreCase)) state = QueueItemState.Editing;
            else if (_prefetch.IsInFlight(item.Path)) state = QueueItemState.Preparing;
            else if (prefetched is { Suggestion.Ranges.Count: > 0 }) state = QueueItemState.Suggested;
            else if (prefetched is { Index: not null }) state = QueueItemState.Preparing;
            else state = QueueItemState.Unprocessed;

            item.Update(state, string.Equals(item.Path, _sourcePath, StringComparison.OrdinalIgnoreCase));
        }
        OnPropertiesChanged(nameof(HasQueueItems), nameof(QueueSummaryText), nameof(IsQueuePanelVisible));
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

        // 提案クリップのプレビュー確認（§6.2）。タイマーではなく再生位置で「区間の終わり」への到達を見る。
        _review.OnPositionChanged(_playheadPts);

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
            _outputPlayback.HandlePlaybackState(state);

            // 提案のプレビュー中に本人以外の理由で止まったら未完了に戻す（§6.2）。
            _review.OnPlaybackStateChanged(state);
        });

    /// <summary>
    /// 再生が止まったことを通知帯へ出す（ui-spec §9）。
    /// 起動時の失敗は「GPU再生を開始できませんでした」、再生中に止まった場合（IPC の再接続上限など）は
    /// 「再生を続けられませんでした」とし、理由（LastFailureMessage）と次にやることを添える。
    /// 同じ内容の失敗が続いたときは通知を重ねない。
    /// </summary>
    private void ShowPlaybackFailure(string? detail = null)
    {
        _playbackFailed = true;
        _playbackFailureTitle = _playbackEverLoaded ? "再生を続けられませんでした" : "GPU再生を開始できませんでした";

        var reason = _services.PlaybackFailureMessage?.Invoke();
        if (string.IsNullOrWhiteSpace(reason)) reason = detail;
        _playbackFailureDetail = !string.IsNullOrWhiteSpace(reason)
            ? reason!
            : _playbackEverLoaded
                ? "自動の再接続を控えました。CPU で再生するか、再試行してください。"
                : "CPU で再生するか、再試行してください。";

        OnPropertiesChanged(
            nameof(PlaybackFailureVisible),
            nameof(PlaybackFailureText),
            nameof(PlaybackFailureDetail),
            nameof(PlaybackCpuAvailable),
            nameof(IsPlaybackRecovering));
        UpdateCommandStates();

        // 同じ内容が続いたときは通知を作り直さない（重複表示しない）。
        if (string.Equals(_playbackFailureNoticeTitle, _playbackFailureTitle, StringComparison.Ordinal)
            && string.Equals(_playbackFailureNoticeDetail, _playbackFailureDetail, StringComparison.Ordinal))
        {
            return;
        }
        _playbackFailureNoticeTitle = _playbackFailureTitle;
        _playbackFailureNoticeDetail = _playbackFailureDetail;
        _notification.SetProblem(_playbackFailureTitle, _playbackFailureDetail);
    }

    private void ClearPlaybackFailure()
    {
        if (!_playbackFailed) return;
        _playbackFailed = false;
        _playbackFailureTitle = "GPU再生を開始できませんでした";
        _playbackFailureDetail = string.Empty;
        _playbackFailureNoticeTitle = null;
        _playbackFailureNoticeDetail = null;
        _notification.Clear();
        OnPropertiesChanged(
            nameof(PlaybackFailureVisible),
            nameof(PlaybackFailureText),
            nameof(PlaybackFailureDetail),
            nameof(IsPlaybackRecovering));
        UpdateCommandStates();
    }

    /// <summary>
    /// 再生の復旧（ui-spec §9）。IPlaybackRecovery があれば再生プロセスを起動し直し、
    /// 無ければ読み直しへ退避する。編集状態は破棄しない。
    /// </summary>
    private async Task RecoverPlaybackAsync(bool useCpu)
    {
        if (_sourcePath is null || _disposed) return;

        // 復旧中はボタンを無効にする（二重実行を防ぐ）。復旧の成否は通知で示す。
        _playbackRecovering = true;
        OnPropertiesChanged(nameof(IsPlaybackRecovering));
        UpdateCommandStates();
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
            _playbackEverLoaded = true;
            ClearPlaybackFailure();
            UpdateDerived();
        }
        catch (Exception ex)
        {
            await EnsureUiThreadAsync().ConfigureAwait(false);
            _notification.SetProblem(PlaybackFailureText, ex.Message);
        }
        finally
        {
            _playbackRecovering = false;
            OnPropertiesChanged(nameof(IsPlaybackRecovering));
            UpdateCommandStates();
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
        // 提案のプレビュー中にシークしたら未完了に戻す（§6.2。境界確認再生の自動シークは除く）。
        // 完了後のシークは「利用者が自分で操作し始めた」印として、承認後の自動プレビューを止めるために知らせる。
        if (_review.Phase is ReviewPhase.Head or ReviewPhase.Tail or ReviewPhase.Middle or ReviewPhase.Completed) _review.NotifySeeked();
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

    /// <summary>速度の選択を変えて再生側へ反映する（キー操作用。コンボボックス経由と同じ状態を指す）。</summary>
    private async Task SetSpeedIndexAsync(int index)
    {
        index = Math.Clamp(index, 0, SpeedValues.Length - 1);
        if (_speedIndex != index)
        {
            _speedIndex = index;
            OnPropertyChanged(nameof(SelectedSpeedIndex));
        }
        await ApplySpeedAsync().ConfigureAwait(true);
    }

    /// <summary>提案のプレビュー再生（先頭 → 中間 → 末尾）が流れている最中か。</summary>
    private bool IsReviewPreviewRunning => _review.Phase is ReviewPhase.Head or ReviewPhase.Middle or ReviewPhase.Tail;

    /// <summary>
    /// 提案のプレビュー中は J / L で速度を変えない。確認は「最後まで流れた」ことが承認の条件で、
    /// 手順が持つ速度を利用者が変えると、見たことにならないため（docs/auto-cut-learning-plan.md §6.2）。
    /// </summary>
    private bool BlockShuttleDuringReview()
    {
        if (!IsReviewPreviewRunning) return false;
        _notification.SetResult("提案のプレビュー中は速度を変えられません（K か Space で一時停止）");
        return true;
    }

    /// <summary>
    /// L: 順方向に再生する。止まっているなら 1× で再生を始め（遅い速度を選んでいても 1× に戻す）、
    /// 再生中に押すたびに 1× → 2× → 4× → 8× と速くする（上限 8×）。
    /// </summary>
    private async Task ShuttleForwardAsync()
    {
        if (!CanPlay) return;
        if (BlockShuttleDuringReview()) return;
        var playing = _services.Playback.State == PlaybackState.Playing;
        if (!playing)
        {
            await SetSpeedIndexAsync(Math.Max(_speedIndex, NormalSpeedIndex)).ConfigureAwait(true);
            await _services.Playback.PlayAsync().ConfigureAwait(true);
            return;
        }

        if (_speedIndex < NormalSpeedIndex)
        {
            await SetSpeedIndexAsync(NormalSpeedIndex).ConfigureAwait(true);
        }
        else if (_speedIndex >= SpeedValues.Length - 1)
        {
            _notification.SetResult("これ以上は速くできません（最大 " + SpeedLabels[^1] + "）");
        }
        else
        {
            await SetSpeedIndexAsync(_speedIndex + 1).ConfigureAwait(true);
        }
    }

    /// <summary>K: 一時停止して速度を 1× に戻す。</summary>
    private async Task ShuttlePauseAsync()
    {
        if (!CanPlay) return;
        if (IsReviewPreviewRunning)
        {
            // 提案のプレビュー中は速度を変えない（プレビューの手順が速度を持っている）。止めるだけ。
            await _services.Playback.PauseAsync().ConfigureAwait(true);
            return;
        }
        await _services.Playback.PauseAsync().ConfigureAwait(true);
        await SetSpeedIndexAsync(NormalSpeedIndex).ConfigureAwait(true);
    }

    /// <summary>
    /// J: 再生中で 2× 以上なら一段遅くする。1× 以下で再生中なら一時停止する。
    /// 止まっているときは <see cref="ShuttleBackSeconds"/> 秒戻る（逆再生はしない。押し続けると連続で戻る）。
    /// </summary>
    private async Task ShuttleReverseAsync()
    {
        if (!CanPlay) return;
        if (BlockShuttleDuringReview()) return;
        if (_services.Playback.State == PlaybackState.Playing)
        {
            if (_speedIndex > NormalSpeedIndex)
            {
                await SetSpeedIndexAsync(_speedIndex - 1).ConfigureAwait(true);
            }
            else
            {
                await _services.Playback.PauseAsync().ConfigureAwait(true);
            }
            return;
        }

        await SeekSecondsAsync(Math.Max(0, PlayheadSeconds - ShuttleBackSeconds)).ConfigureAwait(true);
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
                _thumbnails.SchedulePrefetch();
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

            case UiCommand.ReviewNextSuggestion:
                await StartSuggestionPreviewAsync().ConfigureAwait(true);
                await EnsureUiThreadAsync().ConfigureAwait(false);
                break;

            case UiCommand.ApproveSuggestion:
                ApproveSuggestion();
                break;

            case UiCommand.ToggleHelp:
                IsHelpVisible = !IsHelpVisible;
                break;

            case UiCommand.ShuttleForward:
                await ShuttleForwardAsync().ConfigureAwait(true);
                await EnsureUiThreadAsync().ConfigureAwait(false);
                break;

            case UiCommand.ShuttlePause:
                await ShuttlePauseAsync().ConfigureAwait(true);
                await EnsureUiThreadAsync().ConfigureAwait(false);
                break;

            case UiCommand.ShuttleReverse:
                await ShuttleReverseAsync().ConfigureAwait(true);
                await EnsureUiThreadAsync().ConfigureAwait(false);
                break;

            case UiCommand.KeepLastSeconds:
                KeepLastSeconds();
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
            _sessionCoordinator.ScheduleAutosave();
            _ = EstimateAsync();
            _ = ApplyLoopAsync();
        }

        if (notify)
        {
            var text = EditNotificationText.For(result.Notification.Code, LabelForId(result.Notification.ClipId), result.Notification.Detail);
            if (!string.IsNullOrEmpty(text)) _notification.SetResult(text);
        }

        // 境界が動いたらプレビュー確認は未完了に戻る（Core が Pending へ戻すのに合わせる。§6.2）。
        if (result.Changed) _review.NotifyClipsChanged();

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
            _pendingReviewCount = 0;
            return;
        }

        try
        {
            _exportableClips = _session.ExportableClips();
            _blockingExportIssues = _session.BlockingExportIssues();
            _pendingReviewCount = _session.PendingReviewCount;
        }
        catch (Exception)
        {
            // 判定できなくても編集は続けられる。保存は Core 側の計画でも除外される。
            // 未確認の件数は 0 にせず「保存できない」を保つ（0 と誤って報せると承認なしで保存できてしまう）。
            _exportableClips = Array.Empty<CutRange>();
            _blockingExportIssues = Array.Empty<EditNotification>();
            _pendingReviewCount = _session.State.Clips.Count(clip => clip.IsAwaitingReview);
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
            nameof(PendingReviewCount),
            nameof(CanExport),
            nameof(ExportDisabledReasonText),
            nameof(ExportDisabledReasonVisible),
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
            status,
            clip.Origin == ClipOrigin.Suggested,
            clip.IsAwaitingReview);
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

        // 未確認の提案クリップが残っていれば保存しない（不変条件 I2）。
        // Core の保存計画でも同じ規則で止まるが、押せないことをその場で伝える。
        if (_pendingReviewCount > 0)
        {
            _notification.SetProblem(ExportDisabledReasonText, "各提案を最後まで再生して承認すると保存できます。");
            return;
        }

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
        SyncQueueStates();

        var plan = _currentPlan;
        var sourcePath = _sourcePath!;
        var exportCts = _exportCts;
        try
        {
            await _services.Storage.EnsureDirectoryAsync(_outputDirectory, exportCts.Token).ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);
            // 保存は ExportCoordinator が直列に実行する。画面が別の録画へ移っても続き、
            // 戻ったときに結果を復元する（learning-plan M5）。
            var progress = new UiProgress<ExportProgress>(_ui, item => OnExportProgress(plan.PlanId, item));
            var run = await _exportCoordinator
                .EnqueueAsync(plan, sourcePath, startVerification: true, deletionBlocked: false, progress, exportCts.Token)
                .ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);
            await CompleteExportAsync(plan, run, sourcePath).ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);
        }
        catch (OperationCanceledException)
        {
            await EnsureUiThreadAsync().ConfigureAwait(false);
            if (string.Equals(_sourcePath, sourcePath, StringComparison.OrdinalIgnoreCase))
            {
                _notification.SetResult("保存をキャンセルしました");
                _exportRun = new ExportRunResult(plan.PlanId, Array.Empty<ExportClipResult>(), true, _time.GetUtcNow());
                Screen = UiScreenState.PartialSuccess;
            }
        }
        catch (Exception ex)
        {
            await EnsureUiThreadAsync().ConfigureAwait(false);
            if (string.Equals(_sourcePath, sourcePath, StringComparison.OrdinalIgnoreCase))
            {
                _notification.SetProblem("保存に失敗しました。元動画は保持しています", ex.Message);
                _exportRun = new ExportRunResult(plan.PlanId, Array.Empty<ExportClipResult>(), false, _time.GetUtcNow());
                Screen = UiScreenState.PartialSuccess;
            }
        }
        finally
        {
            // 別の録画の保存が _exportCts を差し替えていても、それを触らない。
            if (ReferenceEquals(_exportCts, exportCts))
            {
                _exportCts.Dispose();
                _exportCts = null;
            }
            else
            {
                exportCts.Dispose();
            }
            UpdateDerived();
        }
    }

    /// <summary>
    /// 保存の実行結果を画面へ反映する。完了時にいま開いている録画のものでなければ、
    /// キューの状態更新と知らせだけを行い、結果は録画へ戻ったときに復元する（learning-plan M5）。
    /// </summary>
    private async Task CompleteExportAsync(ExportPlan plan, ExportRunResult run, string sourcePath)
    {
        if (!string.Equals(_sourcePath, sourcePath, StringComparison.OrdinalIgnoreCase))
        {
            if (run.AllSucceeded)
            {
                _notification.SetResult(Path.GetFileName(sourcePath) + " の保存が完了しました（元動画は保持しています）");
            }
            else if (!run.Cancelled)
            {
                _notification.SetProblem(Path.GetFileName(sourcePath) + " の保存を完了できませんでした", "元動画は保持しています");
            }
            SyncQueueStates();
            return;
        }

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

        BuildExportResults(run, plan);
        Screen = run.AllSucceeded ? UiScreenState.Saved : UiScreenState.PartialSuccess;
        RebuildClips();

        if (run.AllSucceeded)
        {
            _notification.SetResult("保存しました。元動画は保持しています。");
            // 強検証そのものは ExportCoordinator が保存ジョブの一部として開始済み。
            // ここでは追跡用の状態だけ整える（learning-plan M5）。
            TrackStrongVerification(plan);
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
        SyncQueueStates();
        UpdateDerived();
    }

    /// <summary>
    /// 保存の進捗。別の録画へ移ったあと・新しい計画へ差し替わったあとの古い計画の進捗は捨てる
    /// （learning-plan M5: 裏で続く保存の進捗が今の録画の表示を上書きしないようにする）。
    /// </summary>
    private void OnExportProgress(string planId, ExportProgress progress)
    {
        if (_currentPlan?.PlanId != planId) return;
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
        // 保存ジョブの取り消しは ExportCoordinator が持つ（録画を開き直したあとも効く。M5）。
        _exportCoordinator.Cancel(_sourcePath);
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
        SyncQueueStates();

        var retrySource = _sourcePath!;
        var retryCts = _exportCts;
        try
        {
            var progress = new UiProgress<ExportProgress>(_ui, item => OnExportProgress(plan.PlanId, item));
            // 再試行分だけの計画なので強検証は開始しない（一括強検証を持たない。削除は無効のまま）。
            var run = await _exportCoordinator
                .EnqueueAsync(plan, retrySource, startVerification: false, deletionBlocked: true, progress, retryCts.Token)
                .ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);
            await CompleteExportAsync(plan, run, retrySource).ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);
            if (run.AllSucceeded && string.Equals(_sourcePath, retrySource, StringComparison.OrdinalIgnoreCase))
            {
                _notification.SetResult("再試行分を保存しました。元動画の削除は無効です");
            }
        }
        catch (OperationCanceledException)
        {
            await EnsureUiThreadAsync().ConfigureAwait(false);
            if (string.Equals(_sourcePath, retrySource, StringComparison.OrdinalIgnoreCase))
            {
                _notification.SetResult("再試行をキャンセルしました");
                Screen = UiScreenState.PartialSuccess;
            }
        }
        finally
        {
            if (ReferenceEquals(_exportCts, retryCts))
            {
                _exportCts.Dispose();
                _exportCts = null;
            }
            else
            {
                retryCts.Dispose();
            }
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
        if (_outputPlayback.IsPlayingOutput) _ = RestoreSourcePlaybackAsync();
        if (_screen is UiScreenState.Saved or UiScreenState.PartialSuccess)
        {
            Screen = UiScreenState.Editing;
            _notification.SetResult("編集に戻りました");
        }
    }

    // ---- 強検証と元動画の削除 ----

    /// <summary>
    /// 保存ジョブが開始した強検証を画面が追い始める（learning-plan M5）。
    /// 検証そのものの開始は ExportCoordinator が行う。ここでは実行 ID と表示状態だけを整え、
    /// 既に届いている最終状態があればそれを採用する（別の録画へ移っていた間に終わった場合に備える）。
    /// </summary>
    private void TrackStrongVerification(ExportPlan plan)
    {
        var job = _exportCoordinator.JobFor(plan.Source.CanonicalPath);
        var runId = job?.VerificationRunId ?? Guid.NewGuid();
        _strongVerificationRunId = runId;
        var current = _services.SourceDeletion.CurrentState;
        _strongVerification = current is { } state
            && state.VerificationRunId == runId
            && string.Equals(state.PlanId, plan.PlanId, StringComparison.Ordinal)
            ? state
            : new StrongVerificationState(true, false, 0, "出力を最後まで復号しています")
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
    }

    /// <summary>
    /// 録画を開き直したとき、裏で進んでいた・終わっていた保存ジョブの画面状態を復元する
    /// （learning-plan M5「保存開始後に次の録画へ移れる」）。
    /// </summary>
    private void RestoreExportJobIfAny()
    {
        if (_sourcePath is null) return;
        var job = _exportCoordinator.JobFor(_sourcePath);
        if (job is null || job.Plan is null) return;

        _currentPlan = job.Plan;
        _sourceDeletionBlocked = job.DeletionBlocked;

        if (job.IsFinished && job.Run is { } run)
        {
            _exportRun = run;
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
            _exportStageText = run.AllSucceeded ? "完了" : run.Cancelled ? "キャンセル" : "完了（一部未完了）";
            Screen = run.AllSucceeded ? UiScreenState.Saved : UiScreenState.PartialSuccess;
            if (job.VerificationStarted && run.AllSucceeded && !job.DeletionBlocked)
            {
                TrackStrongVerification(_currentPlan);
            }
        }
        else if (!job.IsFinished)
        {
            // まだ保存中。進捗はこの保存を始めたときの IProgress が planId 照合つきで届け続ける。
            _exportStageText = "保存中";
            _exportClipProgressText = string.Empty;
            ExportProgressValue = 0;
            Screen = UiScreenState.Exporting;
        }

        RebuildClips();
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

        // 削除確認では「捨てる部分の確認」を必ず出す（§6.4。提案由来かどうかに関係なく常に適用・I4）。
        _discardReview.Reset();
        _discardReview.Prepare();
        Screen = UiScreenState.ConfirmDelete;
        OnPropertiesChanged(
            nameof(DiscardCandidates),
            nameof(DiscardSegments),
            nameof(IsDiscardReviewDone),
            nameof(DiscardReviewBlockingReason),
            nameof(DiscardReviewSummaryText),
            nameof(CanConfirmDelete));
    }

    private void CancelDeleteConfirm()
    {
        if (_screen == UiScreenState.ConfirmDelete)
        {
            // 「編集に戻る」で確認をやめたら、見逃し候補の記録も捨てる（次に開いたら最初から）。
            _discardReview.Reset();
            Screen = UiScreenState.Saved;
        }
    }

    private async Task ConfirmDeleteAsync()
    {
        if (_currentPlan is null || _exportRun is null) return;
        if (!CanConfirmDelete)
        {
            // 捨てる部分の確認が済んでいないなら、その理由をそのまま伝える（§6.4-3・I4）。
            _notification.SetResult(
                _discardReview.BlockingReason ?? "確認が終わるまで削除できません");
            return;
        }

        // receipt は削除サービスが保存領域から読み直す（UI は receipt を渡さない, learning-plan §2 A3）。
        try
        {
            var result = await _services.SourceRemoval
                .RemoveSourceAsync(_currentPlan, _exportRun)
                .ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);
            if (result.Removed)
            {
                Screen = UiScreenState.SourceRemoved;
                _notification.SetResult("元動画を削除しました（" + UiText.Bytes(result.FreedBytes) + " を解放）");
                if (_sourcePath is not null)
                {
                    _deletedSources.Add(_sourcePath);
                    _prefetch.Forget(_sourcePath);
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

    // ---- 編集状態の自動保存（ui-spec §11） ----
    //
    // 保存・復元の実体は ViewModels/Session/EditingSessionCoordinator へ移した（第 1 段の分割）。
    // ここは契約を満たすための薄い委譲だけを持つ。
    //   - デバウンス 500ms / 切替前の即時 flush / 終了時の同期 flush
    //   - 切替時は呼び出し側が「キャンセル → flush → 新しいソース」の順で使う
    //   - 復元は内容同一（SameContentAs）のときだけ（判定は coordinator）
    //   - 状態の読み取りと画面への適用は UI スレッドのみ

    private async Task FlushSessionAsync()
    {
        try
        {
            await _sessionCoordinator.FlushAsync().ConfigureAwait(true);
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
    public void FlushSessionNow() => _sessionCoordinator.FlushNow();

    /// <summary>切替・開き直しの直前に、進行中の自動保存と復元を捨てる（古い状態を書かない）。</summary>
    private void CancelPendingSessionWork() => _sessionCoordinator.CancelInFlight();

    private async Task RestoreSessionAsync()
    {
        if (_session is null) return;
        try
        {
            await _sessionCoordinator.RestoreAsync().ConfigureAwait(true);
            await EnsureUiThreadAsync().ConfigureAwait(false);
        }
        catch (Exception)
        {
            // 復元できなくても編集は続けられる。
        }
    }

    // ---- ISessionStateTarget（EditingSessionCoordinator からの口。UI スレッドのみ） ----

    EditingSessionState? ISessionStateTarget.CaptureSessionState()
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

    SourceIdentity? ISessionStateTarget.CurrentSourceIdentity => _index?.Source;

    Task ISessionStateTarget.ApplySessionAsync(EditingSessionState state, CancellationToken cancellationToken) =>
        ApplySessionStateAsync(state, cancellationToken);

    /// <summary>保存された状態を画面へ戻す（内容同一の判定済みの状態だけが来る）。</summary>
    private async Task ApplySessionStateAsync(EditingSessionState state, CancellationToken cancellationToken)
    {
        if (_session is null) return;
        cancellationToken.ThrowIfCancellationRequested();

        var ranges = state.Clips.Select(snapshot => snapshot.ToCutRange(_videoTimeBase)).ToList();
        var restored = _session.Load(new ClipSet(ranges, state.TargetClipId, Math.Max(1, _clips.Revision)));
        _clips = restored.State;
        _playheadPts = state.PlayheadPts;
        await _services.Playback.SeekAsync(_playheadPts, cancellationToken).ConfigureAwait(false);
        await EnsureUiThreadAsync().ConfigureAwait(false);
        cancellationToken.ThrowIfCancellationRequested();

        if (_durationSeconds > 0 && state.Zoom > 0)
        {
            var span = Math.Clamp(_durationSeconds / state.Zoom, TimelineMetrics.MinimumSpanSeconds, _durationSeconds);
            Timeline.SetWindow(new TimelineWindow(0, span));
        }
        RebuildClips();
        UpdateTimelineScrollProperties();
        RaiseTimelineChanged();
    }

    // ---- サムネイル・波形（低優先度。編集操作を待たせない） ----

    // ---- IThumbnailTarget（ThumbnailCoordinator からの口。UI スレッドのみ） ----

    string? IThumbnailTarget.SourcePath => _sourcePath;

    TimeBase IThumbnailTarget.VideoTimeBase => _videoTimeBase;

    long IThumbnailTarget.FrameDuration => _frameDuration;

    long IThumbnailTarget.PlayheadPts => _playheadPts;

    bool IThumbnailTarget.IsDisposed => _disposed;

    IReadOnlyList<ClipThumbnailSlot> IThumbnailTarget.CaptureClipSlots()
    {
        var slots = new List<ClipThumbnailSlot>(Clips.Count);
        foreach (var item in Clips.ToList())
        {
            var clip = _clips.Find(item.Id);
            if (clip is not { IsComplete: true }) continue;

            var startPts = clip.StartPts!.Value;
            var endPts = Math.Max(startPts, clip.EndPts!.Value - _frameDuration);
            var card = item;
            slots.Add(new ClipThumbnailSlot(
                startPts,
                endPts,
                result => card.SetStartThumbnail(result.BgraPixels, result.Width, result.Height),
                result => card.SetEndThumbnail(result.BgraPixels, result.Width, result.Height)));
        }
        return slots;
    }

    IReadOnlyList<long> IThumbnailTarget.BoundariesNear(long anchorPts, int max) => Timeline.BoundariesNear(anchorPts, max);

    void IThumbnailTarget.ApplyHoverThumbnail(ThumbnailResult result) => ApplyHoverThumbnail(result);

    void IThumbnailTarget.ApplyWaveform(WaveformData? data)
    {
        _waveformPeaks = data?.Peaks;
        Timeline.SetWaveform(data);
        RaiseTimelineChanged();
    }

    void IThumbnailTarget.ApplyBandThumbnail(long boundaryPts, ThumbnailResult result) =>
        BandThumbnailReady?.Invoke(this, boundaryPts);

    /// <summary>タイムラインの帯セルの画像が用意できた（View は該当セルだけ差し替える）。</summary>
    public event EventHandler<long>? BandThumbnailReady;

    /// <summary>帯セルの画像がキャッシュにあるか（あれば同期的に即表示する）。</summary>
    public bool TryGetBandThumbnail(long boundaryPts, out ThumbnailResult result) =>
        _thumbnails.TryGetCached(boundaryPts, out result);

    /// <summary>
    /// 可視範囲の安全境界の画像をまとめて要求する（低優先度・古い世代は捨てる）。
    /// スクロール・ズームのたびに呼ばれるが、キャッシュ済みは取得しない。
    /// </summary>
    public void EnsureBandThumbnails(IReadOnlyList<long> boundaryPts) => _thumbnails.RequestBand(boundaryPts);

    /// <summary>ホバー吹き出しの画像を画面へ反映する（コーディネータから UI スレッドで呼ばれる）。</summary>
    private void ApplyHoverThumbnail(ThumbnailResult result)
    {
        _hoverThumbnail = result.BgraPixels;
        _hoverThumbnailWidth = result.Width;
        _hoverThumbnailHeight = result.Height;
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
        OnPropertiesChanged(
            nameof(HoverClockText),
            nameof(HoverBoundaryText),
            nameof(HoverLeftDip),
            nameof(HoverTopDip),
            nameof(HoverColor),
            nameof(HoverVisible));

        // 画像の取得（キャッシュ・先回り・古い応答の破棄）は ThumbnailCoordinator が持つ。
        _thumbnails.ShowHover(hover.NearestBoundaryPts);
    }

    public void ClearHover()
    {
        _thumbnails.HideHover();
        if (!_hoverVisible) return;
        _hoverVisible = false;
        OnPropertiesChanged(nameof(HoverVisible));
    }

    public void PanTimelineTo(double startSeconds)
    {
        Timeline.SetWindow(new TimelineWindow(startSeconds, Timeline.Window.SpanSeconds));
        UpdateTimelineScrollProperties();
        RaiseTimelineChanged();
        _thumbnails.SchedulePrefetch();
    }

    public void ZoomTimeline(double anchorXDip, double factor)
    {
        Timeline.ZoomAt(anchorXDip, _timelineWidthDip, factor);
        UpdateTimelineScrollProperties();
        RaiseTimelineChanged();
        _thumbnails.SchedulePrefetch();
    }

    public void ZoomTimelineToWhole()
    {
        Timeline.ShowWhole();
        UpdateTimelineScrollProperties();
        RaiseTimelineChanged();
        _thumbnails.SchedulePrefetch();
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
            nameof(PendingReviewCount),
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
            nameof(IsLearningExcluded),
            nameof(LearningExcludeButtonText),
            nameof(CanToggleLearningExclude),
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
            nameof(CanOpenOutputFolder),
            nameof(SuggestionStatus),
            nameof(SuggestionStatusText),
            nameof(HasSuggestions),
            nameof(PendingSuggestions),
            nameof(PendingSuggestionCount),
            nameof(SuggestionSegmentScores),
            nameof(ReviewSummaryText),
            nameof(ReviewClipId),
            nameof(ReviewProgressText),
            nameof(CanApproveSuggestion),
            nameof(ApproveSuggestionDisabledReason),
            nameof(ApproveSuggestionReasonVisible),
            nameof(IsReviewMode),
            nameof(CanStartSuggestionPreview),
            nameof(CanRejectSuggestion),
            nameof(DiscardCandidates),
            nameof(DiscardSegments),
            nameof(IsDiscardReviewDone),
            nameof(DiscardReviewBlockingReason),
            nameof(DiscardReviewSummaryText),
            nameof(HasWaveform),
            nameof(LearningLevel),
            nameof(HasLearningStatus));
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
        (ReviewNextSuggestionCommand as RelayCommand)?.RaiseCanExecuteChanged();
        (ApproveSuggestionCommand as RelayCommand)?.RaiseCanExecuteChanged();
        (RejectSuggestionCommand as RelayCommand)?.RaiseCanExecuteChanged();
        (KeepLastCommand as RelayCommand)?.RaiseCanExecuteChanged();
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
    /// 実装は ViewModels/Playback/OutputPlaybackCoordinator（開く前の状態を保持し、終了時・「編集に戻る」で戻す）。
    /// </summary>
    public void PlayOutput(Guid rangeId)
    {
        var result = _exportRun?.Clips.FirstOrDefault(c => c.RangeId == rangeId);
        _outputPlayback.Play(result);
    }

    /// <summary>出力の確認再生をやめて、元動画の編集位置へ戻る（ui-spec §5）。</summary>
    public async Task RestoreSourcePlaybackAsync()
    {
        await _outputPlayback.RestoreAsync().ConfigureAwait(false);
        await EnsureUiThreadAsync().ConfigureAwait(false);
    }

    // ---- IOutputPlaybackTarget（OutputPlaybackCoordinator からの口。UI スレッドのみ） ----

    string? IOutputPlaybackTarget.SourcePath => _sourcePath;

    long IOutputPlaybackTarget.PlayheadPts => _playheadPts;

    bool IOutputPlaybackTarget.IsPlaying => _isPlaying;

    bool IOutputPlaybackTarget.IsDisposed => _disposed;

    bool IOutputPlaybackTarget.OutputFileExists(string path) => _services.OutputFileExists(path);

    void IOutputPlaybackTarget.SetPlayheadPts(long pts)
    {
        _playheadPts = pts;
        OnPropertiesChanged(nameof(PositionText), nameof(FrameText), nameof(PlayheadSeconds));
    }

    void IOutputPlaybackTarget.NotifyOutputStateChanged() =>
        OnPropertiesChanged(nameof(IsPlayingOutput), nameof(OutputPlaybackText), nameof(CanRequestDelete));

    void IOutputPlaybackTarget.ResetBoundaryCheck() => _boundaryCheckPhase = 0;

    void IOutputPlaybackTarget.UpdateCommandStates() => UpdateCommandStates();

    void IOutputPlaybackTarget.NotifyResult(string message) => _notification.SetResult(message);

    void IOutputPlaybackTarget.NotifyProblem(string title, string? detail) => _notification.SetProblem(title, detail);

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

    // ---- 提案・確認・捨てる部分の確認（M3a。担当クラスからの口。UI スレッドのみ） ----

    /// <summary>次の未確認の提案を対象にしてプレビュー再生を始める（N キー）。</summary>
    private void ReviewNextSuggestion() => _ = StartSuggestionPreviewAsync();

    /// <summary>対象の提案クリップを却下する（一覧から削除する。Delete と同じ経路）。</summary>
    private void RejectSuggestion()
    {
        var rejected = _session?.State.Target?.SuggestionId;
        if (!_review.Reject()) return;
        if (rejected is { } id) _suggestions.NotifyRejected(id);
        RebuildClips();
        RaiseTimelineChanged();
        _ = EstimateAsync();
        UpdateDerived();
    }

    /// <summary>索引の完成後に提案を求める（§6.3）。編集は止めない（結果は後から反映する）。</summary>
    private void RequestSuggestions()
    {
        if (_suggestionService is null)
        {
            _suggestions.Reset();
            OnPropertiesChanged(nameof(SuggestionStatus), nameof(SuggestionStatusText), nameof(HasSuggestions));
            return;
        }

        _suggestionCts?.Cancel();
        _suggestionCts?.Dispose();
        _suggestionCts = new CancellationTokenSource();
        _ = RequestSuggestionsSafeAsync(_suggestionService, _suggestionCts.Token);
    }

    /// <summary>提案の要求。失敗しても編集・保存を止めない（I5: 学習は fail-open）。</summary>
    private async Task RequestSuggestionsSafeAsync(IClipSuggestionService service, CancellationToken cancellationToken)
    {
        try
        {
            // 先回り計算済みの提案があれば、計算をやり直さずそのまま反映する（learning-plan M5）。
            var prefetched = _prefetchedSuggestion;
            _prefetchedSuggestion = null;
            if (prefetched is not null)
            {
                _suggestions.ApplyPrefetched(prefetched);
                NoteLatestSuggestion();
                SyncQueueStates();
                await EnsureUiThreadAsync().ConfigureAwait(false);
                UpdateDerived();
                return;
            }

            await _suggestions.RequestAsync(service, cancellationToken).ConfigureAwait(true);
            NoteLatestSuggestion();
            SyncQueueStates();
            await EnsureUiThreadAsync().ConfigureAwait(false);
            UpdateDerived();
        }
        catch (Exception)
        {
            // 提案が出なくても開く・編集・保存は続けられる。
        }
    }

    /// <summary>
    /// 画面へ出した提案一式を学習記録側へ控えさせる（保存時の差分計算に使う）。
    /// 控えられなくても編集・保存は続けられる（I5: 学習は fail-open）。
    /// </summary>
    private void NoteLatestSuggestion()
    {
        if (_services.LearningRecorder is null || _index is null) return;
        try
        {
            _services.LearningRecorder.NoteSuggestion(_index.Source, _suggestions.Latest);
        }
        catch (Exception)
        {
        }
    }

    // ---- ISuggestionTarget ----

    string? ISuggestionTarget.SourcePath => _sourcePath;

    bool ISuggestionTarget.IsDisposed => _disposed;

    PacketIndex? ISuggestionTarget.Index => _index;

    IEditSession? ISuggestionTarget.EditSession => _session is null ? null : _session;

    bool ISuggestionTarget.HasExistingClips => _clips.Clips.Count > 0;

    AutomationLevel ISuggestionTarget.LearningLevel => LearningLevel;

    void ISuggestionTarget.ApplySuggestedEdit(EditResult result)
    {
        HandleEditResult(result, notify: false);
        _notification.SetResult("提案を採用しました（プレビューで最後まで確かめてから承認してください）");
    }

    void ISuggestionTarget.NotifySuggestionStateChanged()
    {
        SyncQueueStates();
        OnPropertiesChanged(
            nameof(SuggestionStatus),
            nameof(SuggestionStatusText),
            nameof(PendingSuggestions),
            nameof(PendingSuggestionCount),
            nameof(HasSuggestions),
            nameof(SuggestionSegmentScores),
            nameof(IsReviewMode),
            nameof(CanStartSuggestionPreview),
            nameof(CanRejectSuggestion),
            nameof(CanExport),
            nameof(ExportDisabledReasonText),
            nameof(ExportDisabledReasonVisible));
    }

    void ISuggestionTarget.NotifyResult(string message) => _notification.SetResult(message);

    void ISuggestionTarget.UpdateCommandStates() => UpdateCommandStates();

    // ---- IReviewTarget ----

    bool IReviewTarget.IsDisposed => _disposed;

    IEditSession? IReviewTarget.EditSession => _session is null ? null : _session;

    TimeBase IReviewTarget.VideoTimeBase => _videoTimeBase;

    long IReviewTarget.FrameDuration => _frameDuration;

    double IReviewTarget.PlaybackSpeed => SpeedValues[Math.Clamp(_speedIndex, 0, SpeedValues.Length - 1)];

    void IReviewTarget.NotifyPlayheadChanged(long pts)
    {
        _playheadPts = Math.Clamp(pts, 0, Math.Max(0, _videoEndPts));
        OnPropertiesChanged(nameof(PositionText), nameof(FrameText), nameof(PlayheadSeconds));
        RaiseTimelineChanged();
    }

    void IReviewTarget.ApplyReviewEdit(EditResult result)
    {
        // 承認・却下・対象の切り替えは編集として確定させる（保存ゲート・自動保存・容量見積もりの経路をそろえる）。
        HandleEditResult(result, notify: false);
    }

    void IReviewTarget.NotifyReviewStateChanged() =>
        OnPropertiesChanged(
            nameof(ReviewSummaryText),
            nameof(ReviewClipId),
            nameof(ReviewProgressText),
            nameof(CanApproveSuggestion),
            nameof(ApproveSuggestionDisabledReason),
            nameof(ApproveSuggestionReasonVisible),
            nameof(CanRejectSuggestion));

    void IReviewTarget.ResetBoundaryCheck() => _boundaryCheckPhase = 0;

    void IReviewTarget.NotifyResult(string message) => _notification.SetResult(message);

    void IReviewTarget.UpdateCommandStates() => UpdateCommandStates();

    void IReviewTarget.NotifyAllReviewed()
    {
        // 全件の確認が終わったら保存ボタンへフォーカスを移す（§7.2）。
        SaveRequested?.Invoke(this, EventArgs.Empty);
        OnPropertiesChanged(nameof(CanExport), nameof(ExportDisabledReasonText));
    }

    /// <summary>保存ボタンへフォーカスを移す（View が拾う。§7.2「全件終わると保存ボタンへフォーカスを移す」）。</summary>
    public event EventHandler? SaveRequested;

    // ---- IDiscardReviewTarget ----

    bool IDiscardReviewTarget.IsDisposed => _disposed;

    IEditSession? IDiscardReviewTarget.EditSession => _session is null ? null : _session;

    TimeBase IDiscardReviewTarget.VideoTimeBase => _videoTimeBase;

    long IDiscardReviewTarget.VideoStartPts => _index?.Video.StartPts ?? 0;

    long IDiscardReviewTarget.VideoEndPts => _index?.Video.EndPts ?? _videoEndPts;

    double IDiscardReviewTarget.DurationSeconds => _durationSeconds;

    IReadOnlyList<float>? IDiscardReviewTarget.SegmentScores => _suggestions.SegmentScores;

    IReadOnlyList<long> IDiscardReviewTarget.BoundaryPts => Timeline.BoundaryPts;

    IReadOnlyList<float>? IDiscardReviewTarget.WaveformPeaks => _waveformPeaks;

    void IDiscardReviewTarget.SeekForDiscardReview(long pts)
    {
        // 見逃し候補の「再生」: その位置へ移動して再生する（元動画のその場面を見せる）。
        _ = SeekAsync(pts);
        _ = _services.Playback.PlayAsync();
    }

    void IDiscardReviewTarget.NotifyDiscardReviewChanged() =>
        OnPropertiesChanged(
            nameof(DiscardCandidates),
            nameof(DiscardSegments),
            nameof(IsDiscardReviewDone),
            nameof(DiscardReviewBlockingReason),
            nameof(DiscardReviewSummaryText),
            nameof(CanConfirmDelete));

    void IDiscardReviewTarget.NotifyResult(string message) => _notification.SetResult(message);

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
        if (_learningStatus is not null) _learningStatus.Changed -= OnLearningStatusChanged;
        if (_learningPanel is not null) _learningPanel.Changed -= OnLearningPanelChanged;

        // 終了時の最終保存。自動保存のデバウンスが終わる前に状態を確実に残す（ui-spec §11）。
        FlushSessionNow();

        _notificationTimer?.Dispose();
        _notificationTimer = null;
        _sessionCoordinator.Dispose();
        _outputPlayback.Dispose();
        _thumbnails.Dispose();
        _suggestionCts?.Cancel();
        _suggestionCts?.Dispose();
        _suggestionCts = null;
        _suggestions.Dispose();
        _review.Dispose();
        _discardReview.Dispose();

        _indexCts?.Cancel();
        _indexCts?.Dispose();
        _indexCts = null;
        _exportCts?.Cancel();
        _exportCts?.Dispose();
        _exportCts = null;
        _prefetch.Dispose();
        _exportCoordinator.CancelAll();
        _exportCoordinator.Dispose();
    }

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




