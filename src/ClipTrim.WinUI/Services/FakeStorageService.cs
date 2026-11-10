using ClipTrim.Core.Abstractions;

namespace ClipTrim.WinUI.Services;

/// <summary>保存先と空き容量の Fake。D: の実測空き容量（約18GB）を初期値にする。</summary>
public sealed class FakeStorageService : IStorageService
{
    /// <summary>D: の空き容量（2026-11-10 時点の実測値に近い値）。</summary>
    public long FreeBytes { get; set; } = 18L * 1024 * 1024 * 1024;

    public bool CanWrite { get; set; } = true;

    public string? Problem { get; set; }

    /// <summary>
    /// 既定の保存先を差し替える。ヘッドレス検証で実在するフォルダー（D:\obs\Clips など）を
    /// 読みに行かないようにするため（保存名の一意化が実行環境で変わらないようにする）。
    /// </summary>
    public string? DefaultOutputDirectory { get; set; }

    public Task<StorageStatus> InspectAsync(string outputDirectory, long requiredBytes, CancellationToken cancellationToken = default)
    {
        var usable = CanWrite && FreeBytes >= requiredBytes;
        var problem = !CanWrite
            ? "保存先に書き込みできません"
            : !usable ? "保存に必要な空きが足りません" : null;
        return Task.FromResult(new StorageStatus(outputDirectory, FreeBytes, requiredBytes, CanWrite, problem));
    }

    public Task EnsureDirectoryAsync(string outputDirectory, CancellationToken cancellationToken = default) => Task.CompletedTask;

    public string GetDefaultOutputDirectory(string sourcePath)
    {
        if (!string.IsNullOrEmpty(DefaultOutputDirectory)) return DefaultOutputDirectory;
        var directory = Path.GetDirectoryName(sourcePath);
        return string.IsNullOrEmpty(directory)
            ? Path.Combine(Path.GetTempPath(), "ClipTrim", "Clips")
            : Path.Combine(directory, "Clips");
    }

    public Task<IReadOnlyList<string>> FindResidualPartialFilesAsync(string outputDirectory, CancellationToken cancellationToken = default) =>
        Task.FromResult<IReadOnlyList<string>>(Array.Empty<string>());
}
