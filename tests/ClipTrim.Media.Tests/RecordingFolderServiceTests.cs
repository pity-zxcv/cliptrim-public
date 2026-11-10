using ClipTrim.Media.Library;
using Xunit;
using Xunit.Abstractions;

namespace ClipTrim.Media.Tests;

public sealed class RecordingFolderServiceTests
{
    private readonly ITestOutputHelper _output;

    public RecordingFolderServiceTests(ITestOutputHelper output) => _output = output;

    [Fact]
    public async Task ListAsync_対応拡張子だけを更新日時順に返し自分自身を含める()
    {
        using var directory = new TemporaryOutputDirectory();
        var first = Path.Combine(directory.Root, "a.mp4");
        var second = Path.Combine(directory.Root, "b.MOV");
        var ignored = Path.Combine(directory.Root, "note.txt");

        File.WriteAllBytes(first, new byte[16]);
        File.WriteAllBytes(second, new byte[32]);
        File.WriteAllText(ignored, "x");
        File.SetLastWriteTimeUtc(first, new DateTime(2026, 11, 7, 6, 0, 0, DateTimeKind.Utc));
        File.SetLastWriteTimeUtc(second, new DateTime(2026, 11, 7, 7, 0, 0, DateTimeKind.Utc));
        File.SetLastWriteTimeUtc(ignored, new DateTime(2026, 11, 7, 8, 0, 0, DateTimeKind.Utc));

        var service = new RecordingFolderService();
        var items = await service.ListAsync(first);

        Assert.Equal(2, items.Count);
        Assert.Equal("a.mp4", items[0].FileName);
        Assert.Equal("b.MOV", items[1].FileName);
        Assert.Equal(16, items[0].Size);
        Assert.Equal(32, items[1].Size);
        foreach (var item in items) _output.WriteLine($"{item.FileName} {item.Size} {item.LastWriteTime:O} writing={item.IsWriting}");
    }

    [Fact]
    public async Task ListAsync_直前まで書いていたファイルは録画中と判定する()
    {
        using var directory = new TemporaryOutputDirectory();
        var path = Path.Combine(directory.Root, "recording.mp4");
        File.WriteAllBytes(path, new byte[8]);

        var service = new RecordingFolderService();
        var items = await service.ListAsync(path);

        var item = Assert.Single(items);
        Assert.True(item.IsWriting);
    }

    [Fact]
    public async Task ListAsync_十分に古いファイルは書き込み中ではない()
    {
        using var directory = new TemporaryOutputDirectory();
        var path = Path.Combine(directory.Root, "old.mp4");
        File.WriteAllBytes(path, new byte[8]);
        File.SetLastWriteTimeUtc(path, DateTime.UtcNow.AddMinutes(-10));

        var service = new RecordingFolderService();
        var items = await service.ListAsync(path);

        var item = Assert.Single(items);
        Assert.False(item.IsWriting);
    }

    [Fact]
    public async Task ListAsync_フォルダーが無ければ空()
    {
        var service = new RecordingFolderService();
        var items = await service.ListAsync(Path.Combine(Path.GetTempPath(), "cliptrim-no-such-" + Guid.NewGuid().ToString("N"), "x.mp4"));
        Assert.Empty(items);
    }
}
