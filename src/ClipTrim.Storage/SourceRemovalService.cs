using System.ComponentModel;
using System.Globalization;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Media.Probe;
using ClipTrim.Media.Win32;
using Microsoft.Win32.SafeHandles;

namespace ClipTrim.Storage;

/// <summary>
/// 元動画の完全削除の低レベル実装（technical-spec §9）。
/// <para>
/// 削除前に、保存計画・出力 receipt・元動画の実体と内容指紋を再確認する。強検証が済んでいない
/// receipt しか無い場合は削除しない（検証を省略する経路を設けない）。削除はパスではなく
/// ファイルハンドルに対して行い、パスの差し替え競合で別ファイルを消さない。
/// </para>
/// <para>
/// このクラスは「検証済み receipt を受け取る低レベル実装」で、<see cref="ISourceRemovalService"/> は
/// 実装しない（learning-plan §2 A3）。公開 API は Desktop の VerifiedSourceRemovalService 経由で使い、
/// そこが保存領域から receipt を読み直してから呼ぶ。receipt を引数で受け取る形は、
/// 呼び出し側が偽の receipt を渡すと照合が素通りになるため、上位の公開契約には置かない。
/// </para>
/// </summary>
public sealed class SourceRemovalService
{
    private const uint GenericRead = 0x80000000;
    private const uint DeleteAccess = 0x00010000;
    private const uint FileShareRead = 0x00000001;
    private const uint OpenExisting = 3;
    private const int FileDispositionInfoClass = 4;

    private readonly ClipTrimPaths _paths;

    public SourceRemovalService(ClipTrimPaths? paths = null)
    {
        _paths = paths ?? ClipTrimPaths.Default;
    }

    public async Task<SourceRemovalResult> RemoveSourceAsync(
        ExportPlan plan,
        ExportRunResult result,
        IReadOnlyList<OutputReceipt> receipts,
        CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(plan);
        ArgumentNullException.ThrowIfNull(result);
        ArgumentNullException.ThrowIfNull(receipts);
        _ = _paths;

        if (plan.Clips.Count == 0)
        {
            return new SourceRemovalResult(false, 0, "no-clips", "保存計画にクリップがありません。");
        }

        var succeeded = result.Clips.Where(clip => clip.Succeeded).ToList();
        if (succeeded.Count != plan.Clips.Count)
        {
            return new SourceRemovalResult(false, 0, "export-incomplete", "全クリップの保存が成功していません。");
        }

        var receiptsByRange = receipts.ToDictionary(receipt => receipt.RangeId);
        var outputs = new List<string>();
        // ハッシュ後から削除確定まで出力を開いたままにし、別プロセスによる書き換え・削除を防ぐ。
        using var outputGuards = new OutputGuardSet();
        foreach (var clip in plan.Clips)
        {
            if (!receiptsByRange.TryGetValue(clip.RangeId, out var receipt))
            {
                return new SourceRemovalResult(false, 0, "receipt-missing", $"範囲 {clip.RangeId} の receipt がありません。");
            }

            if (!string.Equals(receipt.PlanId, plan.PlanId, StringComparison.Ordinal))
            {
                return new SourceRemovalResult(false, 0, "plan-mismatch", $"receipt の plan が一致しません: {clip.RangeId}");
            }

            if (!receipt.Verified || receipt.VerifiedLevel != VerificationLevel.Strong)
            {
                return new SourceRemovalResult(false, 0, "strong-verification-required", "強検証が完了していない出力があります。検証を省略して削除はできません。");
            }

            var outputPath = receipt.OutputPath;
            if (!File.Exists(outputPath))
            {
                return new SourceRemovalResult(false, 0, "output-missing", $"出力が見つかりません: {outputPath}");
            }

            FileStream guard;
            try
            {
                guard = new FileStream(outputPath, new FileStreamOptions
                {
                    Mode = FileMode.Open,
                    Access = FileAccess.Read,
                    Share = FileShare.Read,
                    Options = FileOptions.Asynchronous | FileOptions.SequentialScan,
                });
            }
            catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
            {
                return new SourceRemovalResult(false, 0, "output-in-use", $"出力を検証用に排他で開けません: {outputPath}（{exception.Message}）");
            }

            outputGuards.Add(guard);
            var identity = Win32FileIdentityReader.Read(outputPath);
            if (!string.Equals(identity.VolumeSerial, receipt.VolumeSerial, StringComparison.OrdinalIgnoreCase)
                || !string.Equals(identity.FileId, receipt.FileId, StringComparison.OrdinalIgnoreCase)
                || identity.Size != receipt.Size)
            {
                return new SourceRemovalResult(false, 0, "output-changed", $"出力の実体が receipt と一致しません: {outputPath}");
            }

            var sha256 = await ComputeHandleSha256Async(guard.SafeFileHandle, cancellationToken).ConfigureAwait(false);
            if (!string.Equals(sha256, receipt.Sha256, StringComparison.OrdinalIgnoreCase))
            {
                return new SourceRemovalResult(false, 0, "output-changed", $"出力の内容指紋が receipt と一致しません: {outputPath}");
            }

            outputs.Add(outputPath);
        }

        var sourcePath = plan.Source.CanonicalPath;
        if (!File.Exists(sourcePath))
        {
            return new SourceRemovalResult(false, 0, "source-missing", "元動画が見つかりません。");
        }

        foreach (var output in outputs)
        {
            var outputIdentity = Win32FileIdentityReader.Read(output);
            if (string.Equals(outputIdentity.VolumeSerial, plan.Source.VolumeSerial, StringComparison.OrdinalIgnoreCase)
                && string.Equals(outputIdentity.FileId, plan.Source.FileId, StringComparison.OrdinalIgnoreCase))
            {
                return new SourceRemovalResult(false, 0, "source-is-output", "出力が元動画と同じ実体です。削除しません。");
            }
        }

        // 同じハンドルで内容指紋を読み取ってから削除するため、両方の権限が必要。
        using var handle = CreateFileW(
            sourcePath,
            GenericRead | DeleteAccess,
            FileShareRead,
            IntPtr.Zero,
            OpenExisting,
            0,
            IntPtr.Zero);
        if (handle.IsInvalid)
        {
            var error = Marshal.GetLastWin32Error();
            var message = error == 32
                ? "元動画が他のアプリで開かれているため削除できません。利用中のアプリを閉じてください。"
                : $"元動画を開けませんでした（Win32 エラー {error}）。";
            return new SourceRemovalResult(false, 0, "in-use", message);
        }

        if (!GetFileInformationByHandle(handle, out var before))
        {
            return new SourceRemovalResult(false, 0, "io-error", $"元動画の実体情報を取得できません（Win32 エラー {Marshal.GetLastWin32Error()}）。");
        }

        var volumeSerial = before.VolumeSerialNumber.ToString("X8", CultureInfo.InvariantCulture);
        var fileId = (((ulong)before.FileIndexHigh << 32) | before.FileIndexLow).ToString("X16", CultureInfo.InvariantCulture);
        var size = ((long)before.FileSizeHigh << 32) | before.FileSizeLow;
        if (!string.Equals(volumeSerial, plan.Source.VolumeSerial, StringComparison.OrdinalIgnoreCase)
            || !string.Equals(fileId, plan.Source.FileId, StringComparison.OrdinalIgnoreCase)
            || size != plan.Source.Size)
        {
            return new SourceRemovalResult(false, 0, "source-changed", "元動画の実体が保存計画の作成時と変わっています。削除しません。");
        }

        var expectedSha = receipts.FirstOrDefault()?.SourceSha256 ?? plan.Source.Sha256;
        if (expectedSha.Length == 64)
        {
            var actualSha = await ComputeHandleSha256Async(handle, cancellationToken).ConfigureAwait(false);
            if (!string.Equals(actualSha, expectedSha, StringComparison.OrdinalIgnoreCase))
            {
                return new SourceRemovalResult(false, 0, "source-changed", "元動画の内容指紋が保存時と変わっています。削除しません。");
            }
        }

        var disposition = new FileDispositionInfo { DeleteFile = 1 };
        if (!SetFileInformationByHandle(handle, FileDispositionInfoClass, ref disposition, (uint)Marshal.SizeOf<FileDispositionInfo>()))
        {
            var error = Marshal.GetLastWin32Error();
            var message = error == 32
                ? "元動画が他のアプリで開かれているため削除できません。利用中のアプリを閉じてください。"
                : $"元動画を削除できませんでした（Win32 エラー {error}）。";
            return new SourceRemovalResult(false, 0, "in-use", message);
        }

        // ハンドルは using の終了時に閉じられ、その時点で削除が確定する。
        handle.Dispose();
        return new SourceRemovalResult(true, size, null, null);
    }

    private static async Task<string> ComputeHandleSha256Async(SafeFileHandle handle, CancellationToken cancellationToken)
    {
        using var hasher = IncrementalHash.CreateHash(HashAlgorithmName.SHA256);
        var buffer = new byte[1024 * 1024];
        long offset = 0;
        while (true)
        {
            cancellationToken.ThrowIfCancellationRequested();
            var read = RandomAccess.Read(handle, buffer, offset);
            if (read <= 0) break;
            hasher.AppendData(buffer, 0, read);
            offset += read;
        }

        return Convert.ToHexString(hasher.GetHashAndReset()).ToLowerInvariant();
    }

    private sealed class OutputGuardSet : IDisposable
    {
        private readonly List<FileStream> _streams = new();

        public void Add(FileStream stream) => _streams.Add(stream);

        public void Dispose()
        {
            foreach (var stream in _streams) stream.Dispose();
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

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool SetFileInformationByHandle(
        SafeFileHandle file,
        int fileInformationClass,
        ref FileDispositionInfo fileInformation,
        uint bufferSize);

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

    [StructLayout(LayoutKind.Sequential)]
    private struct FileDispositionInfo
    {
        public byte DeleteFile;
    }
}
