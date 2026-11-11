using System.ComponentModel;
using System.Runtime.InteropServices;

namespace ClipTrim.Media.Tests;

/// <summary>
/// 試験用に他プロセスの全スレッドを一時停止・再開する。
/// <para>
/// mpv を止めたまま大きなコマンドを送ると、名前付きパイプの書き込みが実際に詰まる。
/// これで「書き込み段階の期限切れ」を実プロセスで再現できる。
/// 失敗した場合は理由を返す（権限不足などで再現できない環境では、無理をせずスキップする）。
/// </para>
/// </summary>
internal static class NativeProcessControl
{
    private const uint ProcessSuspendResume = 0x0800;

    private const uint ProcessQueryLimitedInformation = 0x1000;

    /// <summary>対象プロセスの全スレッドを停止する。</summary>
    public static bool TrySuspend(int processId, out string error) =>
        TryInvoke("停止", processId, NtSuspendProcess, out error);

    /// <summary>対象プロセスの全スレッドを再開する。</summary>
    public static bool TryResume(int processId, out string error) =>
        TryInvoke("再開", processId, NtResumeProcess, out error);

    private static bool TryInvoke(string action, int processId, Func<IntPtr, int> operation, out string error)
    {
        error = string.Empty;
        var handle = OpenProcess(ProcessSuspendResume | ProcessQueryLimitedInformation, false, processId);
        if (handle == IntPtr.Zero)
        {
            var code = Marshal.GetLastWin32Error();
            error = $"OpenProcess に失敗しました（Win32 エラー {code}: {new Win32Exception(code).Message}）";
            return false;
        }

        try
        {
            var status = operation(handle);
            if (status < 0)
            {
                error = $"{action}に失敗しました（NTSTATUS 0x{status:X8}）";
                return false;
            }

            return true;
        }
        finally
        {
            CloseHandle(handle);
        }
    }

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern IntPtr OpenProcess(uint desiredAccess, [MarshalAs(UnmanagedType.Bool)] bool inheritHandle, int processId);

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool CloseHandle(IntPtr handle);

    [DllImport("ntdll.dll")]
    private static extern int NtSuspendProcess(IntPtr processHandle);

    [DllImport("ntdll.dll")]
    private static extern int NtResumeProcess(IntPtr processHandle);
}
