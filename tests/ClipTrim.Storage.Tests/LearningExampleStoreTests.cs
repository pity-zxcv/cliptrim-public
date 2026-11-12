using System.Text;
using ClipTrim.Core;
using ClipTrim.Core.Learning;
using ClipTrim.Storage;
using ClipTrim.Storage.Learning;
using Xunit;

namespace ClipTrim.Storage.Tests;

/// <summary>
/// 学習例の保存（docs/auto-cut-learning-plan.md §4.1・§4.3）。
/// </summary>
/// <remarks>
/// <b>学習データは元動画を削除した後から取り直せない</b>ので、保存の往復と
/// 「壊れた 1 件で全体を止めない」ことは試験で固定する（計画書 §0 の M1 完了条件）。
/// </remarks>
public sealed class LearningExampleStoreTests : IDisposable
{
    private readonly string _root;
    private readonly ClipTrimPaths _paths;
    private readonly LearningExampleStore _store;

    public LearningExampleStoreTests()
    {
        _root = Path.Combine(Path.GetTempPath(), "ClipTrim.LearningTests", Guid.NewGuid().ToString("N"));
        _paths = new ClipTrimPaths(_root);
        _paths.EnsureDirectories();
        _store = new LearningExampleStore(_paths);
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

    private static LearningExample Example(string sha, string name = "Replay 2026-11-07 15-13-25.mp4") =>
        new(
            SourceSha256: sha,
            FileName: name,
            Directory: @"D:\obs",
            ProfileKey: @"D:\obs|Replay *",
            FeatureSchemaVersion: BaseSignals.FeatureSchemaVersion,
            KeptRanges: new[] { new LearningRange(144_000, 320_000) },
            Commits: Array.Empty<LearningCommit>(),
            ExcludedFromTraining: false,
            FirstRecordedAt: new DateTimeOffset(2026, 11, 7, 15, 15, 43, TimeSpan.FromHours(9)),
            UpdatedAt: new DateTimeOffset(2026, 11, 12, 12, 0, 0, TimeSpan.FromHours(9)));

    private static string Sha(char fill) => new(fill, 64);

    [Fact]
    public void 保存した学習例を読み戻せる()
    {
        var example = Example(Sha('a'));

        _store.Save(example);
        var loaded = _store.TryLoad(Sha('a'));

        Assert.NotNull(loaded);
        Assert.Equal(example.SourceSha256, loaded!.SourceSha256);
        Assert.Equal(example.FileName, loaded.FileName);
        Assert.Equal(example.ProfileKey, loaded.ProfileKey);
        var range = Assert.Single(loaded.KeptRanges);
        Assert.Equal(144_000, range.StartPts);
        Assert.Equal(320_000, range.EndPts);
        Assert.Equal(BaseSignals.FeatureSchemaVersion, loaded.FeatureSchemaVersion);
        Assert.False(loaded.ExcludedFromTraining);
    }

    [Fact]
    public void 範囲の和集合が増える()
    {
        var sha = Sha('b');
        _store.Save(Example(sha));

        // 同じ録画に別のクリップを足す（別プロセスからの追記でも記録を失わない）。
        _store.Update(sha, current => current!.WithRange(new LearningRange(600_000, 700_000)));

        var loaded = _store.TryLoad(sha);
        Assert.NotNull(loaded);
        Assert.Equal(2, loaded!.KeptRanges.Count);
        Assert.Contains(loaded.KeptRanges, range => range.StartPts == 144_000);
        Assert.Contains(loaded.KeptRanges, range => range.StartPts == 600_000);
    }

    [Fact]
    public void 重なった範囲は結合される()
    {
        var sha = Sha('c');
        _store.Save(Example(sha));

        _store.Update(sha, current => current!.WithRange(new LearningRange(200_000, 400_000)));

        var loaded = _store.TryLoad(sha);
        var range = Assert.Single(loaded!.KeptRanges);
        Assert.Equal(144_000, range.StartPts);
        Assert.Equal(400_000, range.EndPts);
    }

    [Fact]
    public void 学習例が無ければnullを返す()
    {
        Assert.Null(_store.TryLoad(Sha('d')));
        Assert.Empty(_store.LoadAll());
    }

    [Fact]
    public void 一覧に全件出る()
    {
        _store.Save(Example(Sha('1')));
        _store.Save(Example(Sha('2')));

        Assert.Equal(2, _store.LoadAll().Count);
    }

    [Fact]
    public void 壊れたファイルは1件だけ無視して残りの学習を続ける()
    {
        _store.Save(Example(Sha('e')));
        _store.Save(Example(Sha('f')));

        // 読めない JSON を 1 件だけ混ぜる。
        var broken = Path.Combine(_paths.ExamplesDirectory, Sha('9') + ".json");
        File.WriteAllText(broken, "{ this is not json", Encoding.UTF8);

        var loaded = _store.LoadAll();

        // 壊れた 1 件のために他の 2 件を失わない（I5: 学習は fail-open）。
        Assert.Equal(2, loaded.Count);
        Assert.All(loaded, example => Assert.NotEqual(Sha('9'), example.SourceSha256));
        Assert.True(File.Exists(broken), "壊れたファイルは消さない（原因を後から見られるように）");
    }

    [Fact]
    public void 空のSHAでは保存しない()
    {
        Assert.Throws<ArgumentException>(() => _store.Save(Example(string.Empty)));
        Assert.Null(_store.GetPath(string.Empty));
        Assert.Null(_store.GetPath("abc"));
    }

    [Fact]
    public void SHAの大小を問わず同じファイルを使う()
    {
        var lower = Sha('a').ToLowerInvariant();
        var upper = Sha('A').ToUpperInvariant();

        _store.Save(Example(lower));

        Assert.NotNull(_store.TryLoad(upper));
        Assert.NotNull(_store.GetPath(lower));
        Assert.Equal(_store.GetPath(lower), _store.GetPath(upper));
    }

    [Fact]
    public void 削除できる()
    {
        var sha = Sha('7');
        _store.Save(Example(sha));

        Assert.True(_store.Delete(sha));
        Assert.Null(_store.TryLoad(sha));
        Assert.False(_store.Delete(sha), "2 回目は false");
    }

    [Fact]
    public void 除外の設定が保存される()
    {
        var sha = Sha('8');
        _store.Save(Example(sha) with { ExcludedFromTraining = true });

        var loaded = _store.TryLoad(sha);

        Assert.True(loaded!.ExcludedFromTraining);
        Assert.False(loaded.IsTrainable, "除外された例は学習に使わない");
    }

    [Fact]
    public void 学習に使えない例は一覧から外れないが学習対象にならない()
    {
        // クリップ 1 件も保存しなかった録画は学習例にしない（計画書 §10-5 の既定案）。
        var empty = Example(Sha('0')) with { KeptRanges = Array.Empty<LearningRange>() };
        _store.Save(empty);

        var loaded = _store.TryLoad(Sha('0'));

        Assert.NotNull(loaded);
        Assert.False(loaded!.IsTrainable);
    }

    [Theory]
    [InlineData("Replay 2026-11-07 15-13-25.mp4")]
    [InlineData("Replay 2026-11-08 09-00-00.mp4")]
    public void プロファイルキーは録画の種類ごとにまとまる(string fileName)
    {
        // 数字の並び（日付・時刻）は 1 つの "*" にまとまるので、同じ種類の録画は同じキーになる。
        // "Replay 2026-11-07 15-13-25" → "Replay *-*-* *-*-*"。
        var key = LearningProfile.CreateKey(@"D:\obs", fileName);

        Assert.Equal(@"D:\obs|Replay *-*-* *-*-*", key);
    }

    [Fact]
    public void 同じ種類の録画は同じプロファイルになる()
    {
        var first = LearningProfile.CreateKey(@"D:\obs", "Replay 2026-11-07 15-13-25.mp4");
        var second = LearningProfile.CreateKey(@"D:\obs", "Replay 2026-12-31 23-59-59.mp4");

        Assert.Equal(first, second);
    }

    [Fact]
    public void 名前の種類が違えばプロファイルも違う()
    {
        var replay = LearningProfile.CreateKey(@"D:\obs", "Replay 2026-11-07 15-13-25.mp4");
        var other = LearningProfile.CreateKey(@"D:\obs", "Capture 2026-11-07 15-13-25.mp4");

        Assert.NotEqual(replay, other);
    }

    [Fact]
    public void プロファイルキーはフォルダーが違えば分かれる()
    {
        var first = LearningProfile.CreateKey(@"D:\obs", "Replay 2026-11-07 15-13-25.mp4");
        var second = LearningProfile.CreateKey(@"E:\obs", "Replay 2026-11-07 15-13-25.mp4");

        Assert.NotEqual(first, second);
    }
}
