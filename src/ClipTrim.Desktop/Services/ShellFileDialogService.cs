using ClipTrim.Core.Abstractions;
using ClipTrim.Desktop.Interop;

namespace ClipTrim.Desktop.Services;

/// <summary>
/// OS のファイル/フォルダー選択。表示中は映像 HWND を隠して再生を止める（technical-spec §2）。
/// ダイアログは Win32 の IFileOpenDialog（クラシック COM）を使う。
/// WinRT の FolderPicker はこの XAML Island ホストでは表示されず戻らないことを実測したため採用しない。
/// </summary>
internal sealed class ShellFileDialogService : IFileDialogService
{
    private readonly Func<IntPtr> _ownerWindow;
    private readonly Action<bool> _setVideoVisible;
    private readonly Func<bool> _shouldShowVideoAfterDialog;
    private readonly Func<Task<bool>> _pauseForDialog;
    private readonly Func<bool, Task> _resumeAfterDialog;

    public ShellFileDialogService(
        Func<IntPtr> ownerWindow,
        Action<bool> setVideoVisible,
        Func<bool> shouldShowVideoAfterDialog,
        Func<Task<bool>> pauseForDialog,
        Func<bool, Task> resumeAfterDialog)
    {
        _ownerWindow = ownerWindow;
        _setVideoVisible = setVideoVisible;
        _shouldShowVideoAfterDialog = shouldShowVideoAfterDialog;
        _pauseForDialog = pauseForDialog;
        _resumeAfterDialog = resumeAfterDialog;
    }

    public Task<string?> PickVideoAsync(CancellationToken cancellationToken = default) =>
        ShowAsync(
            owner => ClassicFileDialog.ShowVideoDialog(owner, null, "動画を開く"),
            "動画の選択",
            cancellationToken);

    public Task<string?> PickOutputFolderAsync(string? initialDirectory, CancellationToken cancellationToken = default) =>
        ShowAsync(
            owner => ClassicFileDialog.ShowFolderDialog(owner, initialDirectory, "保存先のフォルダーを選択", "このフォルダーを保存先にする"),
            "保存先の選択",
            cancellationToken);

    private async Task<string?> ShowAsync(Func<IntPtr, string?> show, string label, CancellationToken cancellationToken)
    {
        cancellationToken.ThrowIfCancellationRequested();

        // 動画 HWND を隠してよいのは OS のファイル選択だけ（ui-spec §0）。
        var wasPlaying = await _pauseForDialog().ConfigureAwait(true);
        _setVideoVisible(false);
        try
        {
            // ダイアログは UI スレッド（STA）で表示する。バックグラウンドへ逃がすと表示されない。
            var owner = _ownerWindow();
            Log.Write($"dialog: {label} を表示します (owner=0x{owner.ToInt64():X})");
            var path = show(owner);
            Log.Write($"dialog: {label} の結果={(string.IsNullOrEmpty(path) ? "<キャンセル>" : path)}");
            return string.IsNullOrEmpty(path) ? null : path;
        }
        catch (Exception ex)
        {
            Log.WriteException($"dialog: {label} で失敗", ex);
            throw;
        }
        finally
        {
            _setVideoVisible(_shouldShowVideoAfterDialog());
            await _resumeAfterDialog(wasPlaying).ConfigureAwait(true);
        }
    }
}
