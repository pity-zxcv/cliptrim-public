using System.Runtime.InteropServices;

namespace ClipTrim.Desktop.Services;

/// <summary>
/// OS 標準のファイル/フォルダー選択（Win32 の IFileOpenDialog）。
/// <para>
/// WinRT の FolderPicker はこの Win32 ホスト（XAML Island）ではダイアログが出ずに戻らないことを実測したため、
/// デスクトップ アプリで実績のあるクラシック COM ダイアログを使う。呼び出しは STA の UI スレッドから行う。
/// </para>
/// </summary>
internal static class ClassicFileDialog
{
    private const uint FOS_NOCHANGEDIR = 0x00000008;
    private const uint FOS_PICKFOLDERS = 0x00000020;
    private const uint FOS_FORCEFILESYSTEM = 0x00000040;
    private const uint FOS_FILEMUSTEXIST = 0x00001000;
    private const uint FOS_PATHMUSTEXIST = 0x00000800;
    private const uint SIGDN_FILESYSPATH = 0x80058000;
    private const int ERROR_CANCELLED_HRESULT = unchecked((int)0x800704C7);

    [ComImport]
    [Guid("DC1C5A9C-E88A-4dde-A5A1-60F82A20AEF7")]
    private class FileOpenDialog
    {
    }

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct FilterSpec
    {
        [MarshalAs(UnmanagedType.LPWStr)]
        public string Name;

        [MarshalAs(UnmanagedType.LPWStr)]
        public string Spec;
    }

    [ComImport]
    [Guid("42f85136-db7e-439c-85f1-e4075d135fc8")]
    [InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    private interface IFileOpenDialog
    {
        [PreserveSig]
        int Show(IntPtr parent);

        void SetFileTypes(uint cFileTypes, [MarshalAs(UnmanagedType.LPArray)] FilterSpec[] rgFilterSpec);

        void SetFileTypeIndex(uint iFileType);

        void GetFileTypeIndex(out uint piFileType);

        void Advise(IntPtr pfde, out uint pdwCookie);

        void Unadvise(uint dwCookie);

        void SetOptions(uint fos);

        void GetOptions(out uint pfos);

        void SetDefaultFolder(IShellItem psi);

        void SetFolder(IShellItem psi);

        void GetFolder(out IShellItem ppsi);

        void GetCurrentSelection(out IShellItem ppsi);

        void SetFileName([MarshalAs(UnmanagedType.LPWStr)] string pszName);

        void GetFileName([MarshalAs(UnmanagedType.LPWStr)] out string pszName);

        void SetTitle([MarshalAs(UnmanagedType.LPWStr)] string pszTitle);

        void SetOkButtonLabel([MarshalAs(UnmanagedType.LPWStr)] string pszText);

        void SetFileNameLabel([MarshalAs(UnmanagedType.LPWStr)] string pszLabel);

        void GetResult(out IShellItem ppsi);

        void AddPlace(IShellItem psi, int fdap);

        void SetDefaultExtension([MarshalAs(UnmanagedType.LPWStr)] string pszDefaultExtension);

        void Close(int hr);

        void SetClientGuid(ref Guid guid);

        void ClearClientData();

        void SetFilter(IntPtr pFilter);

        void GetResults(out IntPtr ppenum);

        void GetSelectedItems(out IntPtr ppsai);
    }

    [ComImport]
    [Guid("43826D1E-E718-42EE-BC55-A1E261C37BFE")]
    [InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    private interface IShellItem
    {
        void BindToHandler(IntPtr pbc, ref Guid bhid, ref Guid riid, out IntPtr ppv);

        void GetParent(out IShellItem ppsi);

        [PreserveSig]
        int GetDisplayName(uint sigdnName, out IntPtr ppszName);

        void GetAttributes(uint sfgaoMask, out uint psfgaoAttribs);

        void Compare(IShellItem psi, uint hint, out int piOrder);
    }

    [DllImport("shell32.dll", CharSet = CharSet.Unicode, PreserveSig = false)]
    private static extern void SHCreateItemFromParsingName(
        string path,
        IntPtr pbc,
        [MarshalAs(UnmanagedType.LPStruct)] Guid riid,
        [MarshalAs(UnmanagedType.Interface)] out IShellItem item);

    /// <summary>フォルダーを選ぶ。キャンセルなら null。</summary>
    public static string? ShowFolderDialog(IntPtr owner, string? initialDirectory, string title, string okLabel)
    {
        var dialog = (IFileOpenDialog)new FileOpenDialog();
        try
        {
            dialog.GetOptions(out var options);
            dialog.SetOptions(options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_NOCHANGEDIR);
            dialog.SetTitle(title);
            dialog.SetOkButtonLabel(okLabel);
            SetInitialFolder(dialog, initialDirectory);

            var hr = dialog.Show(owner);
            if (hr == ERROR_CANCELLED_HRESULT) return null;
            if (hr < 0) Marshal.ThrowExceptionForHR(hr);

            dialog.GetResult(out var item);
            return GetFileSystemPath(item);
        }
        finally
        {
            Marshal.ReleaseComObject(dialog);
        }
    }

    /// <summary>動画ファイルを選ぶ。キャンセルなら null。</summary>
    public static string? ShowVideoDialog(IntPtr owner, string? initialDirectory, string title)
    {
        var dialog = (IFileOpenDialog)new FileOpenDialog();
        try
        {
            dialog.GetOptions(out var options);
            dialog.SetOptions(options | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST | FOS_NOCHANGEDIR);
            dialog.SetFileTypes(3, new[]
            {
                new FilterSpec { Name = "動画ファイル", Spec = "*.mp4;*.mkv;*.mov" },
                new FilterSpec { Name = "MP4", Spec = "*.mp4" },
                new FilterSpec { Name = "すべてのファイル", Spec = "*.*" },
            });
            dialog.SetTitle(title);
            dialog.SetOkButtonLabel("開く");
            SetInitialFolder(dialog, initialDirectory);

            var hr = dialog.Show(owner);
            if (hr == ERROR_CANCELLED_HRESULT) return null;
            if (hr < 0) Marshal.ThrowExceptionForHR(hr);

            dialog.GetResult(out var item);
            return GetFileSystemPath(item);
        }
        finally
        {
            Marshal.ReleaseComObject(dialog);
        }
    }

    private static void SetInitialFolder(IFileOpenDialog dialog, string? initialDirectory)
    {
        if (string.IsNullOrWhiteSpace(initialDirectory)) return;
        try
        {
            var full = Path.GetFullPath(initialDirectory);
            var folder = Directory.Exists(full) ? full : Path.GetDirectoryName(full);
            if (folder is null || !Directory.Exists(folder)) return;
            var guid = typeof(IShellItem).GUID;
            SHCreateItemFromParsingName(folder, IntPtr.Zero, guid, out var item);
            dialog.SetFolder(item);
            Marshal.ReleaseComObject(item);
        }
        catch (Exception ex)
        {
            Interop.Log.Write("file dialog: 初期フォルダーを設定できません: " + ex.Message);
        }
    }

    private static string? GetFileSystemPath(IShellItem item)
    {
        var hr = item.GetDisplayName(SIGDN_FILESYSPATH, out var pointer);
        if (hr < 0)
        {
            Marshal.ThrowExceptionForHR(hr);
        }

        try
        {
            return pointer == IntPtr.Zero ? null : Marshal.PtrToStringUni(pointer);
        }
        finally
        {
            if (pointer != IntPtr.Zero) Marshal.FreeCoTaskMem(pointer);
            Marshal.ReleaseComObject(item);
        }
    }
}
