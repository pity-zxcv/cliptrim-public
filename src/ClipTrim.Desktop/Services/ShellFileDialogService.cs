using ClipTrim.Core.Abstractions;
using Windows.Storage.Pickers;

namespace ClipTrim.Desktop.Services;

/// <summary>
/// OS のファイル/フォルダー選択。表示中は映像 HWND を隠して再生を止める（technical-spec §2）。
/// 動画を隠す必要があるのはこの操作だけ（ui-spec §0）。
/// </summary>
internal sealed class ShellFileDialogService : IFileDialogService
{
    private readonly Func<IntPtr> _ownerWindow;
    private readonly Action<bool> _setVideoVisible;
    private readonly Func<Task<bool>> _pauseForDialog;
    private readonly Func<bool, Task> _resumeAfterDialog;

    public ShellFileDialogService(
        Func<IntPtr> ownerWindow,
        Action<bool> setVideoVisible,
        Func<Task<bool>> pauseForDialog,
        Func<bool, Task> resumeAfterDialog)
    {
        _ownerWindow = ownerWindow;
        _setVideoVisible = setVideoVisible;
        _pauseForDialog = pauseForDialog;
        _resumeAfterDialog = resumeAfterDialog;
    }

    public async Task<string?> PickVideoAsync(CancellationToken cancellationToken = default)
    {
        var wasPlaying = await _pauseForDialog().ConfigureAwait(true);
        _setVideoVisible(false);
        try
        {
            var picker = new FileOpenPicker();
            WinRT.Interop.InitializeWithWindow.Initialize(picker, _ownerWindow());
            picker.FileTypeFilter.Add(".mp4");
            picker.FileTypeFilter.Add(".mkv");
            picker.FileTypeFilter.Add(".mov");
            picker.ViewMode = PickerViewMode.List;
            picker.SuggestedStartLocation = PickerLocationId.VideosLibrary;
            var file = await picker.PickSingleFileAsync().AsTask(cancellationToken);
            return file?.Path;
        }
        finally
        {
            _setVideoVisible(true);
            await _resumeAfterDialog(wasPlaying).ConfigureAwait(true);
        }
    }

    public async Task<string?> PickOutputFolderAsync(string? initialDirectory, CancellationToken cancellationToken = default)
    {
        var wasPlaying = await _pauseForDialog().ConfigureAwait(true);
        _setVideoVisible(false);
        try
        {
            var picker = new FolderPicker();
            WinRT.Interop.InitializeWithWindow.Initialize(picker, _ownerWindow());
            picker.FileTypeFilter.Add("*");
            picker.ViewMode = PickerViewMode.List;
            picker.SuggestedStartLocation = PickerLocationId.Desktop;
            var folder = await picker.PickSingleFolderAsync().AsTask(cancellationToken);
            return folder?.Path;
        }
        finally
        {
            _setVideoVisible(true);
            await _resumeAfterDialog(wasPlaying).ConfigureAwait(true);
        }
    }
}
