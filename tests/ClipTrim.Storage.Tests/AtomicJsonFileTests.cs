using ClipTrim.Storage;
using Xunit;

namespace ClipTrim.Storage.Tests;

/// <summary>JSON の原子的更新（technical-spec §10）。</summary>
public sealed class AtomicJsonFileTests : IDisposable
{
    private readonly string _root;

    public AtomicJsonFileTests()
    {
        _root = Path.Combine(Path.GetTempPath(), "cliptrim-atomic-" + Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(_root);
    }

    public void Dispose()
    {
        try
        {
            Directory.Delete(_root, recursive: true);
        }
        catch (IOException)
        {
        }
        catch (UnauthorizedAccessException)
        {
        }
    }

    [Fact]
    public void Write_ThenRead_RoundTrips()
    {
        var path = Path.Combine(_root, "a.json");

        AtomicJsonFile.Write(path, new Payload { Value = "abc", Number = 42 });

        var read = AtomicJsonFile.Read<Payload>(path);
        Assert.NotNull(read);
        Assert.Equal("abc", read!.Value);
        Assert.Equal(42, read.Number);
    }

    [Fact]
    public void Write_LeavesNoTempFiles()
    {
        var path = Path.Combine(_root, "b.json");

        AtomicJsonFile.Write(path, new Payload { Value = "x", Number = 1 });

        Assert.Equal(new[] { "b.json" }, Directory.GetFiles(_root).Select(Path.GetFileName).OrderBy(x => x));
    }

    [Fact]
    public void Write_WhileAnotherHandleIsOpen_Succeeds()
    {
        // 置換（rename）は宛先を開いていると失敗する。ロック(ctime)でも失敗するので、
        // 共有違反を握り潰さず retry できることを確認する。
        var path = Path.Combine(_root, "c.json");
        AtomicJsonFile.Write(path, new Payload { Value = "before", Number = 1 });

        using var handle = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);

        AtomicJsonFile.Write(path, new Payload { Value = "after", Number = 2 });

        var read = AtomicJsonFile.Read<Payload>(path);
        Assert.NotNull(read);
        Assert.Equal("after", read!.Value);
    }

    [Fact]
    public async Task ConcurrentReadsAndWrites_DoNotFail()
    {
        // 記録（receipt）を読みながら裏で更新した直後に置換が失敗すると、
        // 記録が失われて元動画を削除できなくなる。直列化して失敗させない。
        var path = Path.Combine(_root, "d.json");
        AtomicJsonFile.Write(path, new Payload { Value = "0", Number = 0 });

        var errors = new List<Exception>();
        using var stop = new CancellationTokenSource(TimeSpan.FromSeconds(2));
        var reader = Task.Run(() =>
        {
            while (!stop.IsCancellationRequested)
            {
                try
                {
                    AtomicJsonFile.Read<Payload>(path);
                }
                catch (Exception exception)
                {
                    lock (errors) errors.Add(exception);
                }
            }
        });

        var writer = Task.Run(() =>
        {
            var counter = 0;
            while (!stop.IsCancellationRequested)
            {
                try
                {
                    AtomicJsonFile.Write(path, new Payload { Value = counter.ToString(), Number = counter });
                }
                catch (Exception exception)
                {
                    lock (errors) errors.Add(exception);
                }

                counter++;
            }
        });

        await Task.WhenAll(reader, writer);

        Assert.Empty(errors);
    }

    private sealed record Payload
    {
        public string Value { get; init; } = string.Empty;
        public int Number { get; init; }
    }
}
