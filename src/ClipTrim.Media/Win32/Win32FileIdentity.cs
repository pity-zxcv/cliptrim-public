using System.ComponentModel;
using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;

namespace ClipTrim.Media.Win32;

/// <summary>
/// <see cref="Win32FileIdentityReader"/> が取得したファイルの実体識別情報。
/// </summary>
public sealed record Win32FileIdentity(
    string VolumeSerial,
    string FileId,
    long Size,
    DateTimeOffset LastWriteTimeUtc,
    DateTimeOffset CapturedAtUtc);

/// <summary>
/// パスではなくファイルシステム上の実体（ボリューム通し番号＋ファイルインデックス）でファイルを識別する。
/// <para>
/// design §8 の「パス・サイズ・更新時刻だけで同じ内容と判定しない」に対応する。パスの付け替えや
/// ハードリンクで別ファイルを同じと誤認しないため、保存前と削除前の同一性確認に使う。
/// </para>
/// <para>
/// GetFileInformationByHandle の FILE_INDEX は NTFS / ReFS いずれでも 64bit の実体 ID として使える。
/// 取得は読み取り権限を必要としない属性のみのオープンで行うため、読み取り不能なファイルでも識別できる。
/// </para>
/// </summary>
public static class Win32FileIdentityReader
{
    private const uint FileShareRead = 0x00000001;
    private const uint FileShareWrite = 0x00000002;
    private const uint FileShareDelete = 0x00000004;
    private const uint OpenExisting = 3;
    private const uint FileFlagBackupSemantics = 0x02000000;

    public static Win32FileIdentity Read(string path)
    {
        if (string.IsNullOrWhiteSpace(path)) throw new ArgumentException("パスが空です", nameof(path));
        var fullPath = Path.GetFullPath(path);

        using var handle = CreateFileW(
            fullPath,
            0,
            FileShareRead | FileShareWrite | FileShareDelete,
            IntPtr.Zero,
            OpenExisting,
            FileFlagBackupSemantics,
            IntPtr.Zero);

        if (handle.IsInvalid)
        {
            var error = Marshal.GetLastWin32Error();
            throw new MediaInputException(
                $"ファイルの識別情報を取得できませんでした: {fullPath}（Win32 エラー {error}）",
                new Win32Exception(error));
        }

        if (!GetFileInformationByHandle(handle, out var info))
        {
            var error = Marshal.GetLastWin32Error();
            throw new MediaInputException(
                $"ファイルの識別情報を取得できませんでした: {fullPath}（Win32 エラー {error}）",
                new Win32Exception(error));
        }

        var fileIndex = ((ulong)info.FileIndexHigh << 32) | info.FileIndexLow;
        var size = ((long)info.FileSizeHigh << 32) | info.FileSizeLow;
        var lastWrite = DateTime.FromFileTimeUtc(((long)info.LastWriteTimeHigh << 32) | info.LastWriteTimeLow);

        return new Win32FileIdentity(
            info.VolumeSerialNumber.ToString("X8", System.Globalization.CultureInfo.InvariantCulture),
            fileIndex.ToString("X16", System.Globalization.CultureInfo.InvariantCulture),
            size,
            new DateTimeOffset(lastWrite, TimeSpan.Zero),
            DateTimeOffset.UtcNow);
    }

    /// <summary>識別情報の取得を試し、失敗したら null を返す。</summary>
    public static Win32FileIdentity? TryRead(string path)
    {
        try
        {
            return Read(path);
        }
        catch (MediaInputException)
        {
            return null;
        }
        catch (IOException)
        {
            return null;
        }
        catch (UnauthorizedAccessException)
        {
            return null;
        }
        catch (ArgumentException)
        {
            return null;
        }
    }

    [DllImport("kernel32.dll", EntryPoint = "CreateFileW", CharSet = CharSet.Unicode, SetLastError = true, BestFitMapping = false)]
    private static extern SafeFileHandle CreateFileW(
        string fileName,
        uint desiredAccess,
        uint shareMode,
        IntPtr securityAttributes,
        uint creationDisposition,
        uint flagsAndAttributes,
        IntPtr templateFile);

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool GetFileInformationByHandle(SafeFileHandle file, out ByHandleFileInformation information);

    [StructLayout(LayoutKind.Sequential)]
    private struct ByHandleFileInformation
    {
        public uint FileAttributes;
        public uint CreationTimeLow;
        public uint CreationTimeHigh;
        public uint LastAccessTimeLow;
        public uint LastAccessTimeHigh;
        public uint LastWriteTimeLow;
        public uint LastWriteTimeHigh;
        public uint VolumeSerialNumber;
        public uint FileSizeHigh;
        public uint FileSizeLow;
        public uint NumberOfLinks;
        public uint FileIndexHigh;
        public uint FileIndexLow;
    }
}
