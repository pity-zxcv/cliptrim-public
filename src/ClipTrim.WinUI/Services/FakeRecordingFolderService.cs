using ClipTrim.Core.Abstractions;

namespace ClipTrim.WinUI.Services;

/// <summary>同フォルダーの前後録画の Fake。12 本の録画が更新日時順に並ぶ状態を作る。</summary>
public sealed class FakeRecordingFolderService : IRecordingFolderService
{
    private static readonly DateTimeOffset BaseTime = new(2026, 11, 7, 15, 16, 24, TimeSpan.FromHours(9));

    public Task<IReadOnlyList<RecordingListItem>> ListAsync(string currentPath, CancellationToken cancellationToken = default)
    {
        var directory = Path.GetDirectoryName(currentPath) ?? "D:\\obs";
        var currentName = Path.GetFileName(currentPath);
        var items = new List<RecordingListItem>(12);

        for (var i = 0; i < 12; i++)
        {
            var stamp = BaseTime.AddMinutes(-(i * 37));
            var name = i == 0 ? currentName : "Replay " + stamp.ToString("yyyy-MM-dd HH-mm-ss") + ".mp4";
            var size = i == 0 ? FakeMediaProbe.SampleSize : FakeMediaProbe.SampleSize - (i * 61_000_000L);
            items.Add(new RecordingListItem(Path.Combine(directory, name), name, size, stamp, false));
        }

        // 現在開いているファイルを必ず含める（実ファイル名が違っても 1 件目に置く）。
        if (!items.Any(item => string.Equals(item.Path, currentPath, StringComparison.OrdinalIgnoreCase)))
        {
            items[0] = items[0] with { Path = currentPath, FileName = currentName };
        }

        IReadOnlyList<RecordingListItem> ordered = items
            .OrderByDescending(item => item.LastWriteTime)
            .ToList();
        return Task.FromResult(ordered);
    }
}
