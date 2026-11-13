using System.Windows.Input;
using ClipTrim.Core.Editing;

namespace ClipTrim.WinUI.ViewModels;

/// <summary>一覧カードの表示に必要な値。編集の正本は CutRange 側にあり、ここは投影だけを持つ。</summary>
public sealed record ClipCardState(
    Guid Id,
    int Ordinal,
    string? Name,
    long? StartPts,
    long? EndPts,
    double? StartSeconds,
    double? EndSeconds,
    string RangeText,
    string LengthText,
    string SizeText,
    string? PaddingBadge,
    bool IsComplete,
    bool IsTarget,
    bool IsOverlapping,
    bool IsSaved,
    bool ChangedAfterSave,
    string StatusText,
    bool IsSuggested = false,
    bool IsAwaitingReview = false);

/// <summary>カードの操作を MainViewModel へ返すための境界。ClipItemViewModel が UI 型に依存しないようにする。</summary>
public interface IClipActions
{
    void SelectClip(Guid id);

    void MoveStartBoundary(Guid id, int direction);

    void MoveEndBoundary(Guid id, int direction);

    void SeekToClipStart(Guid id);

    void SeekToClipEnd(Guid id);

    void PlayClip(Guid id);

    void BeginRename(Guid id);

    void CommitRename(Guid id, string name);

    void CancelRename(Guid id);

    void DeleteClip(Guid id);
}

/// <summary>
/// クリップ一覧の1行（ui-spec §2・§4.3・§4.4・§4.5）。
/// サムネイルは BGRA のバイト列で受け取り、画像化は View 側で行う（ViewModel は WinUI に依存しない）。
/// </summary>
public sealed class ClipItemViewModel : ObservableObject
{
    private readonly IClipActions _actions;
    private ClipCardState _state;

    private bool _isRenaming;
    private string _editingName = string.Empty;
    private string? _nameError;
    private bool _isPending;
    private string? _pendingText;

    public ClipItemViewModel(ClipCardState state, IClipActions actions)
    {
        _state = state ?? throw new ArgumentNullException(nameof(state));
        _actions = actions ?? throw new ArgumentNullException(nameof(actions));

        SelectCommand = new RelayCommand(() => _actions.SelectClip(Id));
        MoveStartPreviousCommand = new RelayCommand(() => _actions.MoveStartBoundary(Id, -1));
        MoveStartNextCommand = new RelayCommand(() => _actions.MoveStartBoundary(Id, 1));
        MoveEndPreviousCommand = new RelayCommand(() => _actions.MoveEndBoundary(Id, -1));
        MoveEndNextCommand = new RelayCommand(() => _actions.MoveEndBoundary(Id, 1));
        SeekStartCommand = new RelayCommand(() => _actions.SeekToClipStart(Id));
        SeekEndCommand = new RelayCommand(() => _actions.SeekToClipEnd(Id));
        PlayCommand = new RelayCommand(() => _actions.PlayClip(Id));
        BeginRenameCommand = new RelayCommand(() => _actions.BeginRename(Id));
        CommitRenameCommand = new RelayCommand(CommitRename);
        CancelRenameCommand = new RelayCommand(() => _actions.CancelRename(Id));
        DeleteCommand = new RelayCommand(() => _actions.DeleteClip(Id));
    }

    public Guid Id => _state.Id;

    public int Ordinal => _state.Ordinal;

    public string OrdinalText => _state.Ordinal.ToString("00", System.Globalization.CultureInfo.InvariantCulture);

    public string Label => string.IsNullOrWhiteSpace(_state.Name)
        ? "clip" + OrdinalText
        : _state.Name!;

    public string? Name => _state.Name;

    public long? StartPts => _state.StartPts;

    public long? EndPts => _state.EndPts;

    public double? StartSeconds => _state.StartSeconds;

    public double? EndSeconds => _state.EndSeconds;

    public string RangeText => _state.RangeText;

    public string LengthText => _state.LengthText;

    public string SizeText => _state.SizeText;

    public string? PaddingBadge => _state.PaddingBadge;

    public bool HasPadding => !string.IsNullOrEmpty(_state.PaddingBadge);

    public bool IsComplete => _state.IsComplete;

    public bool IsIncomplete => !_state.IsComplete;

    public bool IsTarget => _state.IsTarget;

    public bool IsOverlapping => _state.IsOverlapping;

    public bool IsSaved => _state.IsSaved;

    public bool ChangedAfterSave => _state.ChangedAfterSave;

    public string StatusText => _state.StatusText;

    /// <summary>提案から作られたクリップか（docs/auto-cut-learning-plan.md §7.2）。</summary>
    public bool IsSuggested => _state.IsSuggested;

    /// <summary>提案クリップで、まだプレビューで確認していないか。確認するまで保存できない（I2）。</summary>
    public bool IsAwaitingReview => _state.IsAwaitingReview;

    /// <summary>カードの状態バッジ。提案でなければ null。文字で示すので色だけに頼らない。</summary>
    public string? SuggestionBadgeText => !_state.IsSuggested ? null : _state.IsAwaitingReview ? "提案・未確認" : "提案・確認済み";

    /// <summary>索引完成前に付けた印（斜線付きの「境界を計算中」）。</summary>
    public bool IsPending
    {
        get => _isPending;
        private set => SetProperty(ref _isPending, value);
    }

    public string? PendingText
    {
        get => _pendingText;
        private set => SetProperty(ref _pendingText, value);
    }

    /// <summary>カード上での色の目印。色だけに頼らず、名前とハンドルでも区別する（design §5）。</summary>
    public string AccentColor => TimelineColors.ForOrdinal(_state.Ordinal);

    public bool IsRenaming
    {
        get => _isRenaming;
        set
        {
            if (!SetProperty(ref _isRenaming, value)) return;
            if (value)
            {
                EditingName = _state.Name ?? string.Empty;
                NameError = null;
            }
            OnPropertyChanged(nameof(IsNotRenaming));
        }
    }

    public bool IsNotRenaming => !_isRenaming;

    public string EditingName
    {
        get => _editingName;
        set
        {
            if (!SetProperty(ref _editingName, value)) return;
            NameError = null;
            OnPropertyChanged(nameof(EditingNameErrorVisible));
        }
    }

    public string? NameError
    {
        get => _nameError;
        private set
        {
            if (!SetProperty(ref _nameError, value)) return;
            OnPropertyChanged(nameof(EditingNameErrorVisible));
        }
    }

    public bool EditingNameErrorVisible => !string.IsNullOrEmpty(_nameError);

    public byte[]? StartThumbnail { get; private set; }

    public int StartThumbnailWidth { get; private set; }

    public int StartThumbnailHeight { get; private set; }

    public byte[]? EndThumbnail { get; private set; }

    public int EndThumbnailWidth { get; private set; }

    public int EndThumbnailHeight { get; private set; }

    /// <summary>サムネイルが更新された。View はこれを機に画像を作り直す。</summary>
    public event EventHandler? ThumbnailsChanged;

    public ICommand SelectCommand { get; }

    public ICommand MoveStartPreviousCommand { get; }

    public ICommand MoveStartNextCommand { get; }

    public ICommand MoveEndPreviousCommand { get; }

    public ICommand MoveEndNextCommand { get; }

    public ICommand SeekStartCommand { get; }

    public ICommand SeekEndCommand { get; }

    public ICommand PlayCommand { get; }

    public ICommand BeginRenameCommand { get; }

    public ICommand CommitRenameCommand { get; }

    public ICommand CancelRenameCommand { get; }

    public ICommand DeleteCommand { get; }

    public void Apply(ClipCardState state)
    {
        _state = state;
        OnPropertiesChanged(
            nameof(Ordinal),
            nameof(OrdinalText),
            nameof(Label),
            nameof(Name),
            nameof(StartPts),
            nameof(EndPts),
            nameof(StartSeconds),
            nameof(EndSeconds),
            nameof(RangeText),
            nameof(LengthText),
            nameof(SizeText),
            nameof(PaddingBadge),
            nameof(HasPadding),
            nameof(IsComplete),
            nameof(IsIncomplete),
            nameof(IsTarget),
            nameof(IsOverlapping),
            nameof(IsSaved),
            nameof(ChangedAfterSave),
            nameof(StatusText),
            nameof(IsSuggested),
            nameof(IsAwaitingReview),
            nameof(SuggestionBadgeText),
            nameof(AccentColor));
    }

    public void SetPending(bool pending, string? text)
    {
        IsPending = pending;
        PendingText = text;
    }

    public void SetStartThumbnail(byte[]? bgra, int width, int height)
    {
        StartThumbnail = bgra;
        StartThumbnailWidth = width;
        StartThumbnailHeight = height;
        ThumbnailsChanged?.Invoke(this, EventArgs.Empty);
    }

    public void SetEndThumbnail(byte[]? bgra, int width, int height)
    {
        EndThumbnail = bgra;
        EndThumbnailWidth = width;
        EndThumbnailHeight = height;
        ThumbnailsChanged?.Invoke(this, EventArgs.Empty);
    }

    /// <summary>入力中の名前を検証してから確定する。使えない文字があれば確定しない（ui-spec §6）。</summary>
    public void CommitRename()
    {
        if (!Editing.TryNormalize(EditingName, out _, out var error))
        {
            NameError = error;
            return;
        }
        NameError = null;
        IsRenaming = false;
        _actions.CommitRename(Id, EditingName);
    }

    private static class Editing
    {
        public static bool TryNormalize(string? name, out string? normalized, out string? error) =>
            ClipNameValidatorBridge.TryNormalize(name, out normalized, out error);
    }
}
