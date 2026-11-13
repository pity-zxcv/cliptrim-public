using ClipTrim.Core.Learning;
using ClipTrim.Core.Learning.Models;
using ClipTrim.Storage;
using ClipTrim.Storage.Learning;
using Xunit;

namespace ClipTrim.Storage.Tests;

/// <summary>
/// 学習済みモデルの保存と世代管理（docs/auto-cut-learning-plan.md §5.5・§5.7）。
/// </summary>
/// <remarks>
/// 学習は全データで毎回やり直すので、世代の鎖がそのまま履歴になる。
/// 巻き戻し（<c>RollbackModelAsync</c>）が 1 つ戻せること、壊れたモデルで学習を止めないこと（I5）を固定する。
/// </remarks>
public sealed class ModelStoreTests : IDisposable
{
    private readonly string _root;
    private readonly ClipTrimPaths _paths;
    private readonly ModelStore _store;

    public ModelStoreTests()
    {
        _root = Path.Combine(Path.GetTempPath(), "ClipTrim.ModelTests", Guid.NewGuid().ToString("N"));
        _paths = new ClipTrimPaths(_root);
        _paths.EnsureDirectories();
        _store = new ModelStore(_paths);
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

    private static TrainedModel Model(string id, double recall = 0.9) =>
        new()
        {
            ModelId = id,
            CreatedAt = new DateTimeOffset(2026, 11, 12, 12, 0, 0, TimeSpan.FromHours(9)),
            Kind = TrainedModelKind.PositionPrior,
            FeatureSchemaVersion = BaseSignals.FeatureSchemaVersion,
            ColumnCount = FeatureBuilder.FeatureCount + 1,
            Anchor = PositionAnchor.FromEnd,
            ExampleCount = 12,
            SourceSha256 = new[] { new string('a', 64) },
            Mean = Enumerable.Repeat(0.0, FeatureBuilder.FeatureCount).ToList(),
            Scale = Enumerable.Repeat(1.0, FeatureBuilder.FeatureCount).ToList(),
            Weights = Array.Empty<double>(),
            Decoder = DecoderParameters.Default,
            Metrics = EvaluationMetrics.Empty with { ClipRecall = recall },
            BaselineMetrics = EvaluationMetrics.Empty,
            Reasons = new[] { "いつもの位置: 終わりの 35 秒前 〜 5 秒前" },
        };

    [Fact]
    public void 保存したモデルを読み戻せる()
    {
        var model = Model("model-20261112120000");

        _store.Save(model);
        var loaded = _store.TryLoad("model-20261112120000");

        Assert.NotNull(loaded);
        Assert.Equal(model.ModelId, loaded!.ModelId);
        Assert.Equal(model.Kind, loaded.Kind);
        Assert.Equal(model.Anchor, loaded.Anchor);
        Assert.Equal(model.ExampleCount, loaded.ExampleCount);
        Assert.Equal(model.Metrics.ClipRecall, loaded.Metrics.ClipRecall, 9);
        Assert.Equal(model.Reasons, loaded.Reasons);
        Assert.True(loaded.IsValid());
    }

    [Fact]
    public void 無いモデルはnullを返す()
    {
        Assert.Null(_store.TryLoad("model-nothing"));
    }

    [Fact]
    public void 壊れたモデルは無視する()
    {
        _store.Save(Model("model-20261112120000"));
        var path = _store.GetPath("model-20261112120000")!;
        File.WriteAllText(path, "{ not json");

        // 壊れた 1 件で学習を止めない（I5）。ファイルは残す。
        Assert.Null(_store.TryLoad("model-20261112120000"));
        Assert.True(File.Exists(path));
    }

    [Fact]
    public void 版が違うモデルは使わない()
    {
        var model = Model("model-20261112120000") with { FeatureSchemaVersion = BaseSignals.FeatureSchemaVersion + 1 };

        _store.Save(model);
        var loaded = _store.TryLoad("model-20261112120000");

        Assert.NotNull(loaded);
        Assert.False(loaded!.IsValid(), "版が合わないモデルは提案に使わない");
    }

    [Fact]
    public void パストラバーサルのIDは拒否する()
    {
        Assert.False(ModelStore.IsSafeModelId("../etc/passwd"));
        Assert.False(ModelStore.IsSafeModelId(".."));
        Assert.False(ModelStore.IsSafeModelId("a/b"));
        Assert.False(ModelStore.IsSafeModelId(string.Empty));
        Assert.True(ModelStore.IsSafeModelId("model-20261112120000"));

        Assert.Throws<ArgumentException>(() => _store.AppendGeneration("../evil"));
        Assert.Null(_store.GetPath("../evil"));
    }

    [Fact]
    public void 採用すると世代の鎖に積まれる()
    {
        _store.AppendGeneration("model-1");
        _store.AppendGeneration("model-2");

        Assert.Equal(new[] { "model-1", "model-2" }, _store.Generations().ToArray());
        Assert.Equal("model-2", _store.CurrentModelId());
    }

    [Fact]
    public void 同じIDを二度積んでも重複しない()
    {
        _store.AppendGeneration("model-1");
        _store.AppendGeneration("model-2");
        _store.AppendGeneration("model-2");

        Assert.Equal(new[] { "model-1", "model-2" }, _store.Generations().ToArray());
    }

    [Fact]
    public void 巻き戻すと1つ前のモデルになる()
    {
        _store.AppendGeneration("model-1");
        _store.AppendGeneration("model-2");

        Assert.True(_store.TryRollback(out var modelId));

        Assert.Equal("model-1", modelId);
        Assert.Equal("model-1", _store.CurrentModelId());
    }

    [Fact]
    public void 戻せるモデルが無ければfalseを返す()
    {
        _store.AppendGeneration("model-1");

        Assert.False(_store.TryRollback(out var modelId));
        Assert.Null(modelId);
        Assert.Equal("model-1", _store.CurrentModelId());
    }

    [Fact]
    public void 古いモデルは指定した世代だけ残して消える()
    {
        for (var i = 1; i <= 5; i++) _store.AppendGeneration($"model-{i}");

        _store.Prune(keep: 2);

        Assert.Equal(new[] { "model-4", "model-5" }, _store.Generations().ToArray());
        Assert.Null(_store.TryLoad("model-1"));
    }

    [Fact]
    public void 全消去でモデルも鎖も消える()
    {
        _store.Save(Model("model-20261112120000"));
        _store.AppendGeneration("model-20261112120000");

        _store.ForgetAll();

        Assert.Empty(_store.Generations());
        Assert.Null(_store.CurrentModelId());
        Assert.Null(_store.TryLoad("model-20261112120000"));
    }

    [Fact]
    public void 壊れた鎖は空として扱う()
    {
        _store.AppendGeneration("model-1");
        var path = Path.Combine(_paths.ModelsDirectory, ModelStore.GenerationsFileName);
        File.WriteAllText(path, "{ broken");

        Assert.Empty(_store.Generations());
        Assert.Null(_store.CurrentModelId());

        // 空として扱っても次の append で作り直せる。
        _store.AppendGeneration("model-2");
        Assert.Equal(new[] { "model-2" }, _store.Generations().ToArray());
    }
}
