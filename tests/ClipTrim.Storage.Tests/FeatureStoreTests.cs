using System.Text;
using ClipTrim.Core;
using ClipTrim.Core.Learning;
using ClipTrim.Core.Time;
using ClipTrim.Storage;
using ClipTrim.Storage.Learning;
using Xunit;

namespace ClipTrim.Storage.Tests;

/// <summary>
/// 基礎信号の保存（docs/auto-cut-learning-plan.md §4.1・§4.2）。
/// </summary>
/// <remarks>
/// 元動画は削除されるので、ここで保存した信号が後から作り直せない。
/// 往復できること・壊れていても学習を止めないこと（I5）を固定する。
/// </remarks>
public sealed class FeatureStoreTests : IDisposable
{
    private readonly string _root;
    private readonly ClipTrimPaths _paths;
    private readonly FeatureStore _store;

    public FeatureStoreTests()
    {
        _root = Path.Combine(Path.GetTempPath(), "ClipTrim.FeatureTests", Guid.NewGuid().ToString("N"));
        _paths = new ClipTrimPaths(_root);
        _paths.EnsureDirectories();
        _store = new FeatureStore(_paths);
    }

    public void Dispose()
    {
        try
        {
            if (Directory.Exists(_root)) Directory.Delete(_root, recursive: true);
        }
        catch (IOException)
        {
        }
    }

    private static BaseSignals Signals(int segments = 4, int audioTracks = 1)
    {
        // 映像 0..4 * 16000 tick（1/15360 秒）。
        var boundaries = new long[segments - 1];
        for (var i = 0; i < boundaries.Length; i++) boundaries[i] = (i + 1) * 16_000L;
        var grid = new SegmentGrid(boundaries, 0, segments * 16_000L);

        var video = new BaseSignalVideo(
            segments,
            Enumerable.Range(0, segments).Select(i => (long)(1000 + i)).ToArray(),
            Enumerable.Range(0, segments).Select(i => (long)(100 * i)).ToArray(),
            Enumerable.Range(0, segments).Select(i => 500 + i).ToArray(),
            Enumerable.Range(0, segments).Select(_ => 250).ToArray());

        var audio = new List<BaseSignalAudio>();
        for (var track = 0; track < audioTracks; track++)
        {
            var frames = 8;
            audio.Add(new BaseSignalAudio(
                segments,
                Enumerable.Range(0, segments).Select(i => (long)(400 + i)).ToArray(),
                Enumerable.Range(0, frames).Select(i => (long)(i * 768)).ToArray(),
                768,
                Enumerable.Range(0, frames).Select(i => -30f + i).ToArray(),
                Enumerable.Range(0, frames).Select(i => 0.1f * i).ToArray(),
                Enumerable.Range(0, frames).Select(_ => 0.05f).ToArray(),
                Enumerable.Range(0, frames * BaseSignalAudio.BandCount).Select(i => -40f + (i % 7)).ToArray(),
                Enumerable.Range(0, frames).Select(i => 0.01f * i).ToArray()));
        }

        var header = new BaseSignalHeader(1, 15_360, segments * 16_000L, "Replay.mp4", @"D:\obs", 2560, 1440, 240, 1,
            new DateTimeOffset(2026, 11, 7, 15, 15, 43, TimeSpan.FromHours(9)));

        return new BaseSignals(grid, header, video, audio);
    }

    private static string Sha(char fill) => new(fill, 64);

    [Fact]
    public void 保存した信号を読み戻せる()
    {
        var sha = Sha('a');
        var signals = Signals();

        _store.Save(sha, signals);
        var loaded = _store.TryLoad(sha);

        Assert.NotNull(loaded);
        Assert.Equal(signals.SegmentCount, loaded!.SegmentCount);
        Assert.Equal(signals.Grid.Points, loaded.Grid.Points);
        Assert.Equal(signals.Header.FileName, loaded.Header.FileName);
        Assert.Equal(signals.Header.Width, loaded.Header.Width);
        Assert.Single(loaded.Audio);
    }

    [Fact]
    public void 音声トラック数も保たれる()
    {
        var sha = Sha('b');
        _store.Save(sha, Signals(audioTracks: 3));

        var loaded = _store.TryLoad(sha);

        Assert.Equal(3, loaded!.Audio.Count);
    }

    [Fact]
    public void 音声が無い録画も往復できる()
    {
        var sha = Sha('c');
        _store.Save(sha, Signals(audioTracks: 0));

        var loaded = _store.TryLoad(sha);

        Assert.NotNull(loaded);
        Assert.Empty(loaded!.Audio);
    }

    [Fact]
    public void 存在確認はメタと本体の両方を見る()
    {
        var sha = Sha('d');
        Assert.False(_store.Exists(sha));

        _store.Save(sha, Signals());
        Assert.True(_store.Exists(sha));

        // 本体（.f32）だけ消しても「無い」と判定する（半分だけの記録を学習に使わない）。
        var arrayPath = FeatureStore.GetArrayPath(_paths, sha);
        File.Delete(arrayPath);
        Assert.False(_store.Exists(sha));
        Assert.Null(_store.TryLoad(sha));
    }

    [Fact]
    public void 壊れたメタは無視する()
    {
        var sha = Sha('e');
        _store.Save(sha, Signals());

        var metaPath = FeatureStore.GetMetaPath(_paths, sha);
        File.WriteAllText(metaPath, "{ not json", Encoding.UTF8);

        // 壊れた 1 件のために学習全体を止めない（I5）。ファイルは残す。
        Assert.Null(_store.TryLoad(sha));
        Assert.True(File.Exists(metaPath));
    }

    [Fact]
    public void 本体の大きさが合わなければ無視する()
    {
        var sha = Sha('f');
        _store.Save(sha, Signals());

        // 本体を途中で切り詰める（保存が途中で止まった状態）。
        var arrayPath = FeatureStore.GetArrayPath(_paths, sha);
        var bytes = File.ReadAllBytes(arrayPath);
        File.WriteAllBytes(arrayPath, bytes[..(bytes.Length / 2)]);

        Assert.Null(_store.TryLoad(sha));
    }

    [Fact]
    public void 無いものはnullを返す()
    {
        Assert.Null(_store.TryLoad(Sha('0')));
        Assert.False(_store.Exists(Sha('0')));
        Assert.Equal(0, _store.GetTotalBytes());
    }

    [Fact]
    public void 不正なSHAでは保存しない()
    {
        Assert.Throws<ArgumentException>(() => _store.Save(string.Empty, Signals()));
        Assert.Null(_store.GetMetaPath("abc"));
    }

    [Fact]
    public void 削除できる()
    {
        var sha = Sha('1');
        _store.Save(sha, Signals());

        Assert.True(_store.Delete(sha));
        Assert.False(_store.Exists(sha));
        Assert.False(_store.Delete(sha));
    }

    [Fact]
    public void 合計バイト数が増える()
    {
        var before = _store.GetTotalBytes();
        _store.Save(Sha('2'), Signals());

        Assert.True(_store.GetTotalBytes() > before);
    }

    [Fact]
    public void 同じSHAで保存し直すと置き換わる()
    {
        var sha = Sha('3');
        _store.Save(sha, Signals());
        var first = _store.GetTotalBytes();

        _store.Save(sha, Signals());
        var second = _store.GetTotalBytes();

        Assert.Equal(first, second);
        Assert.NotNull(_store.TryLoad(sha));
    }
}
