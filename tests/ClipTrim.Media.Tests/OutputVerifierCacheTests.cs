using ClipTrim.Media.Export;
using ClipTrim.Media.Tools;
using ClipTrim.Media.Win32;
using Xunit;

namespace ClipTrim.Media.Tests;

/// <summary>
/// <see cref="SourceEntityCache{T}"/>（元動画の解析結果の控え）の上限・実体照合・失敗時の扱いと、
/// <see cref="ExportProcess.RunAsync"/> の stdout 非保持モードの試験。
/// </summary>
public sealed class OutputVerifierCacheTests : IDisposable
{
    private readonly string _directory = Path.Combine(Path.GetTempPath(), "cliptrim-cache-" + Guid.NewGuid().ToString("N"));

    public OutputVerifierCacheTests() => Directory.CreateDirectory(_directory);

    public void Dispose()
    {
        try
        {
            Directory.Delete(_directory, recursive: true);
        }
        catch (IOException)
        {
        }
    }

    [Fact]
    public void 上限を超えると最後に使った時点が最も古いものから外れる()
    {
        var cache = new SourceEntityCache<int>(capacity: 3);
        var identity = IdentityFor("a.mp4");
        cache.Set("a", identity, Task.FromResult(1));
        cache.Set("b", identity, Task.FromResult(2));
        cache.Set("c", identity, Task.FromResult(3));

        // 直近で使ったものは残り、最も古いものが外れる。
        cache.Set("d", identity, Task.FromResult(4));
        Assert.Equal(3, cache.Count);
        Assert.False(cache.TryGet("a", identity, out _), "最も古い a が残っています。");
        Assert.True(cache.TryGet("b", identity, out _));
        Assert.True(cache.TryGet("d", identity, out _));

        // b を使ったので b が最新になる。c が最古になって外れる。
        cache.Set("e", identity, Task.FromResult(5));
        Assert.False(cache.TryGet("c", identity, out _), "b より先に c が外れるべきです。");
        Assert.True(cache.TryGet("b", identity, out _));
        Assert.True(cache.TryGet("e", identity, out _));
        Assert.Equal(new[] { "e", "b", "d" }, cache.KeysByRecency);
    }

    [Fact]
    public void 既定の保持件数は4件()
    {
        Assert.Equal(4, SourceEntityCache<int>.DefaultCapacity);

        var cache = new SourceEntityCache<int>();
        var identity = IdentityFor("a.mp4");
        for (var index = 0; index < SourceEntityCache<int>.DefaultCapacity + 2; index++)
        {
            cache.Set($"s{index}", identity, Task.FromResult(index));
        }

        Assert.Equal(SourceEntityCache<int>.DefaultCapacity, cache.Count);
        Assert.False(cache.TryGet("s0", identity, out _));
        Assert.False(cache.TryGet("s1", identity, out _));
        Assert.True(cache.TryGet($"s{SourceEntityCache<int>.DefaultCapacity + 1}", identity, out _));
    }

    [Fact]
    public async Task 同じパスでも実体が変われば控えを使わない()
    {
        var path = Path.Combine(_directory, "source.mp4");
        File.WriteAllText(path, "first-version");
        var before = Win32FileIdentityReader.TryRead(path);
        Assert.NotNull(before);

        var cache = new SourceEntityCache<int>();
        cache.Set(path, before!, Task.FromResult(1));

        // 同じパスに別の中身を書き込むと実体（サイズ・更新時刻）が変わる。
        File.WriteAllText(path, "second-version-with-different-length");
        var after = Win32FileIdentityReader.TryRead(path);
        Assert.NotNull(after);
        Assert.False(SourceEntityCache<int>.SameEntity(before!, after!), "実体が変わっていません。");

        Assert.False(cache.TryGet(path, after!, out _), "実体が変わったのに古い控えを使っています。");

        // 新しい実体で登録すれば以降はヒットする。
        cache.Set(path, after!, Task.FromResult(2));
        Assert.True(cache.TryGet(path, after!, out var reloaded));
        Assert.Equal(2, await reloaded);
    }

    [Fact]
    public void 失敗または中止したタスクは控えに残らない()
    {
        var cache = new SourceEntityCache<int>();
        var identity = IdentityFor("a.mp4");

        cache.Set("faulted", identity, Task.FromException<int>(new InvalidOperationException("probe 失敗")));
        Assert.Equal(0, cache.Count);

        cache.Set("canceled", identity, Task.FromCanceled<int>(new CancellationToken(canceled: true)));
        Assert.Equal(0, cache.Count);

        // 登録後に失敗したタスクも、次の読み出しで取り除かれる。
        var pending = new TaskCompletionSource<int>(TaskCreationOptions.RunContinuationsAsynchronously);
        cache.Set("pending", identity, pending.Task);
        Assert.Equal(1, cache.Count);
        pending.SetException(new InvalidOperationException("あとで失敗"));
        Assert.False(cache.TryGet("pending", identity, out _));
        Assert.Equal(0, cache.Count);
    }

    [Fact]
    public void RemoveIfCurrentは登録されているタスクと同じものだけを外す()
    {
        var cache = new SourceEntityCache<int>();
        var identity = IdentityFor("a.mp4");
        var first = Task.FromResult(1);
        cache.Set("key", identity, first);

        // 別のタスクを指定しても既存の控えは外れない（新しい読み込みに置き換わっていても消さない）。
        Assert.False(cache.RemoveIfCurrent("key", Task.FromResult(2)));
        Assert.True(cache.TryGet("key", identity, out _));

        Assert.True(cache.RemoveIfCurrent("key", first));
        Assert.False(cache.TryGet("key", identity, out _));
    }

    [Fact]
    public async Task captureStandardOutputをfalseにするとstdoutを保持せず行は逐次届く()
    {
        var locator = MediaToolLocator.CreateDefault();
        var ffmpeg = await locator.ResolveAsync(MediaToolKind.Ffmpeg);
        var arguments = new List<string> { "-hide_banner", "-version" };

        var captured = await ExportProcess.RunAsync(ffmpeg.ExecutablePath, arguments);
        Assert.NotEmpty(captured.StandardOutput);

        var streamed = new List<string>();
        var result = await ExportProcess.RunAsync(
            ffmpeg.ExecutablePath,
            arguments,
            onStandardOutputLine: streamed.Add,
            captureStandardOutput: false);

        Assert.True(result.Succeeded);
        Assert.Equal(string.Empty, result.StandardOutput);
        // 空行を含む全行が逐次届く（保持する場合の内容と完全一致する）。
        Assert.Equal(captured.StandardOutput, string.Concat(streamed.Select(line => line + "\n")));
    }

    /// <summary>指定パスの実体識別を実ファイルで取得する（実体照合に実際のファイルを使う）。</summary>
    private Win32FileIdentity IdentityFor(string name)
    {
        var path = Path.Combine(_directory, name);
        if (!File.Exists(path)) File.WriteAllText(path, name);
        var identity = Win32FileIdentityReader.TryRead(path);
        Assert.NotNull(identity);
        return identity!;
    }
}
