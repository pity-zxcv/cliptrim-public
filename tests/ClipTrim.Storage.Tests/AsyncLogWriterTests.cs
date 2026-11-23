using System.Diagnostics;
using System.Globalization;
using ClipTrim.Storage;
using Xunit;

namespace ClipTrim.Storage.Tests;

/// <summary>
/// 非同期ログ（docs/improvements.md §9.2 #21: 1 行ごとの open/close を UI スレッドで待たない）。
/// </summary>
public sealed class AsyncLogWriterTests : IDisposable
{
    private static readonly TimeSpan Limit = TimeSpan.FromSeconds(20);

    private readonly TempDirectory _temp = new("cliptrim-asynclog-");

    public void Dispose() => _temp.Dispose();

    private AsyncLogWriter CreateWriter(
        string name = "logs",
        int capacity = AsyncLogWriter.DefaultCapacity,
        long maxTotalBytes = RotatingLogWriter.DefaultMaxTotalBytes,
        int rotatedFileCount = RotatingLogWriter.DefaultRotatedFileCount) =>
        new(new RotatingLogWriter(
            _temp.Combine(name),
            maxTotalBytes: maxTotalBytes,
            rotatedFileCount: rotatedFileCount),
            capacity);

    [Fact]
    public void Write_FlushesLineToFile()
    {
        using var writer = CreateWriter();

        writer.Write("hello-async");
        Assert.True(writer.Flush(Limit));

        var text = File.ReadAllText(writer.CurrentFilePath);
        Assert.Matches(@"^\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}\.\d{3} hello-async", text);
        Assert.Equal(0, writer.PendingCount);
    }

    [Fact]
    public void Write_PreservesOrderAndCallTime()
    {
        using var writer = CreateWriter();
        const int count = 120;
        var calledAt = DateTime.Now;

        for (var i = 0; i < count; i++)
        {
            writer.Write("m" + i.ToString("D3", CultureInfo.InvariantCulture));
        }

        Assert.True(writer.Flush(Limit));
        var lines = File.ReadAllLines(writer.CurrentFilePath);
        Assert.Equal(count, lines.Length);

        // 積んだ順に書き出され、時刻は「呼んだ瞬間」のもの（キューの遅れで未来時刻にならない）。
        for (var i = 0; i < count; i++)
        {
            var stamp = DateTime.ParseExact(
                lines[i][..23],
                "yyyy-MM-dd HH:mm:ss.fff",
                CultureInfo.InvariantCulture);
            Assert.InRange(stamp, calledAt.AddSeconds(-1), DateTime.Now.AddSeconds(1));
            Assert.EndsWith(" m" + i.ToString("D3", CultureInfo.InvariantCulture), lines[i]);
        }
    }

    [Fact]
    public void InnerWrite_UsesCallerSuppliedTimestamp()
    {
        // 非同期経路では「記録した瞬間」の時刻を運ぶ。内側のライターが時刻を取り直さないこと。
        using var inner = new RotatingLogWriter(_temp.Combine("logs-ts"));
        inner.Write("pinned", new DateTime(2020, 1, 2, 3, 4, 5, 678));

        var text = File.ReadAllText(inner.CurrentFilePath);
        Assert.StartsWith("2020-01-02 03:04:05.678 pinned", text, StringComparison.Ordinal);
    }

    [Fact]
    public void Write_NeverBlocksCallerAndKeepsNewest()
    {
        using var writer = CreateWriter(capacity: 8);
        const int count = 5000;

        var stopwatch = Stopwatch.StartNew();
        for (var i = 0; i < count; i++)
        {
            writer.Write("burst-" + i.ToString("D5", CultureInfo.InvariantCulture));
        }

        stopwatch.Stop();
        Assert.True(stopwatch.Elapsed < Limit, $"書き込み呼び出しが遅すぎます: {stopwatch.ElapsedMilliseconds} ms");
        Assert.True(writer.PendingCount <= 8);

        Assert.True(writer.Flush(Limit));
        var text = File.ReadAllText(writer.CurrentFilePath);
        // 古い行から落ちるので、最新の行は必ず残っている。
        Assert.Contains("burst-04999", text, StringComparison.Ordinal);
    }

    [Fact]
    public void Flush_OnEmptyWriter_ReturnsTrue()
    {
        using var writer = CreateWriter();
        Assert.True(writer.Flush(TimeSpan.FromSeconds(5)));
    }

    [Fact]
    public void Dispose_IsSafeAndLaterWritesDoNotThrow()
    {
        var writer = CreateWriter();
        writer.Write("before-dispose");
        writer.Dispose();

        // 破棄後の呼び出しは黙って捨てる（例外にしない）。
        writer.Write("after-dispose");
        Assert.True(writer.Flush(TimeSpan.FromSeconds(5)));
        writer.Dispose(); // 2 回目も例外にしない

        var text = File.ReadAllText(writer.CurrentFilePath);
        Assert.Contains("before-dispose", text, StringComparison.Ordinal);
    }

    [Fact]
    public void Rotation_KeepsTotalUnderLimit()
    {
        var maxTotal = 4L * 1024;
        using var writer = CreateWriter("logs-rotate", maxTotalBytes: maxTotal, rotatedFileCount: 3);
        var payload = new string('x', 80);

        for (var i = 0; i < 200; i++)
        {
            writer.Write("r" + i.ToString("D3", CultureInfo.InvariantCulture) + " " + payload);
        }

        Assert.True(writer.Flush(Limit));
        Assert.Null(writer.LastError);
        Assert.True(writer.GetTotalBytes() <= maxTotal, "合計が上限を超えています: " + writer.GetTotalBytes());
        Assert.True(writer.GetLogFiles().Count(file => file.Size > 0) >= 2, "ローテーションで複数ファイルになっている");
    }

    [Fact]
    public async Task ConcurrentWriters_KeepWholeLines()
    {
        using var writer = CreateWriter();
        const int threads = 4;
        const int linesPerThread = 150;

        var tasks = Enumerable.Range(0, threads).Select(thread => Task.Run(() =>
        {
            for (var i = 0; i < linesPerThread; i++)
            {
                writer.Write("t" + thread + "-" + i.ToString("D3", CultureInfo.InvariantCulture));
            }
        })).ToArray();
        await Task.WhenAll(tasks);

        Assert.True(writer.Flush(Limit));
        var rows = File.ReadAllLines(writer.CurrentFilePath).Where(line => line.Length > 0).ToList();
        Assert.Equal(threads * linesPerThread, rows.Count);
        foreach (var row in rows)
        {
            Assert.Matches(@"^\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}\.\d{3} t\d-\d{3}$", row);
        }
    }
}
