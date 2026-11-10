using System.Windows.Input;
using ClipTrim.WinUI.Formatting;

namespace ClipTrim.WinUI.ViewModels;

/// <summary>保存結果の1行（ui-spec §7）。名前・長さ・実容量と「再生」「フォルダーで表示」を持つ。</summary>
public sealed record ExportResultState(
    Guid RangeId,
    string DisplayName,
    string OutputFileName,
    string OutputPath,
    string LengthText,
    string SizeText,
    string StatusText,
    bool Succeeded,
    bool Cancelled,
    string? ErrorText);

/// <summary>保存結果の操作を MainViewModel へ返す境界。</summary>
public interface IExportResultActions
{
    void PlayOutput(Guid rangeId);

    void ShowOutputInFolder(Guid rangeId);
}

public sealed class ExportResultItemViewModel : ObservableObject
{
    private readonly IExportResultActions _actions;
    private ExportResultState _state;

    public ExportResultItemViewModel(ExportResultState state, IExportResultActions actions)
    {
        _state = state;
        _actions = actions;
        PlayCommand = new RelayCommand(() => _actions.PlayOutput(Id));
        ShowInFolderCommand = new RelayCommand(() => _actions.ShowOutputInFolder(Id));
    }

    public Guid Id => _state.RangeId;

    public string DisplayName => _state.DisplayName;

    public string OutputFileName => _state.OutputFileName;

    public string OutputPath => _state.OutputPath;

    public string LengthText => _state.LengthText;

    public string SizeText => _state.SizeText;

    public string StatusText => _state.StatusText;

    public bool Succeeded => _state.Succeeded;

    public bool Cancelled => _state.Cancelled;

    public bool Failed => !_state.Succeeded && !_state.Cancelled;

    public string? ErrorText => _state.ErrorText;

    public string SummaryLine => Succeeded
        ? LengthText + " / " + SizeText
        : StatusText + (string.IsNullOrEmpty(ErrorText) ? string.Empty : "（" + ErrorText + "）");

    public ICommand PlayCommand { get; }

    public ICommand ShowInFolderCommand { get; }
}
