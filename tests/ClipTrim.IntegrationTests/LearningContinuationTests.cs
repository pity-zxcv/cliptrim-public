using System.Globalization;
using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Learning;
using ClipTrim.Core.Learning.Models;
using ClipTrim.Core.Planning;
using ClipTrim.Core.Time;
using ClipTrim.Desktop.Services;
using ClipTrim.Storage;
using ClipTrim.Storage.Learning;
using Xunit;

namespace ClipTrim.IntegrationTests;

/// <summary>
/// 継続学習の運用（docs/auto-cut-learning-plan.md §5.5・§5.7・§7.3 と §9 M4）。
/// </summary>
/// <remarks>
/// <para>
/// 学習の 1 周（保存 → 記録 → 再学習 → モデル採用 → 提案）は <see cref="LearningLoopTests"/> が実証済み。
/// ここはその上に載る運用、すなわち
/// </para>
/// <list type="bullet">
/// <item>与えた CV 値に対する<b>昇格・降格</b>（1 段ずつ・上限つき・しきい値は設定）</item>
/// <item>学習パネルの<b>直近 10 本の実績</b>の数値と文</item>
/// <item>この録画を<b>学習から除外</b>したら、以降の学習に使わない</item>
/// <item>学習が多重に走らない（<see cref="LearningTrainer"/> の直列化）</item>
/// <item>学習が例外を投げても<b>保存が成功</b>すること（不変条件 I5）</item>
/// </list>
/// <para>
/// <b>M2 の学習の質は未達</b>（CV 再現率 0.49、計画書 §8 は 0.9 を要求）なので、
/// 「実データでレベル 2 に昇格する」ことは完了条件にしない。CV 値は与えて、規則だけを見る。
/// </para>
/// </remarks>
public sealed class LearningContinuationTests : IDisposable
{
    private readonly string _root;
    private readonly ClipTrimPaths _paths;
    private readonly LearningExampleStore _examples;
    private readonly FeatureStore _features;
    private readonly ModelStore _models;

    public LearningContinuationTests()
    {
        _root = Path.Combine(Path.GetTempPath(), "ClipTrim.Continuation", Guid.NewGuid().ToString("N"));
        _paths = new ClipTrimPaths(_root);
        _paths.EnsureDirectories();
        _examples = new LearningExampleStore(_paths);
        _features = new FeatureStore(_paths);
        _models = new ModelStore(_paths);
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

    [Fact]
    public async Task 実績に応じてレベルが1段ずつ動く()
    {
        // 30 本ためる（レベル 3 の条件「30 本以上」を満たす。CV 値はモデル側で与える）。
        for (var i = 0; i < 30; i++)
        {
            var sha = HexSha(i);
            _examples.Save(Example(sha, i, Commit(LearningOutcomeResult.Accepted)));
            _features.Save(sha, Signals(i));
        }

        var service = new LearningSuggestionService(_examples, _features, _models);

        // 目標はレベル 3（30 本・再現率 0.95・境界 0・直近 10 本は無修正）だが、1 段ずつ。
        UseModel(service, "model-step-1", recall: 0.95);
        var first = service.Panel;
        Assert.Equal(AutomationLevel.Suggest, first.Level);
        Assert.Equal("学習 30 本・提案", first.Headline);
        Assert.NotNull(first.Notice);
        Assert.Contains("上げました", first.Notice!, StringComparison.Ordinal);
        Assert.Equal(AutomationLevel.Draft, first.NextLevel);
        Assert.Equal(AutomationThresholds.Default.DraftExamples, first.RequiredExampleCount);

        UseModel(service, "model-step-2", recall: 0.95);
        var second = service.Panel;
        Assert.Equal(AutomationLevel.Draft, second.Level);
        Assert.Contains("上げました", second.Notice!, StringComparison.Ordinal);

        UseModel(service, "model-step-3", recall: 0.95);
        var third = service.Panel;
        Assert.Equal(AutomationLevel.Queue, third.Level);
        Assert.Null(third.NextLevel);
        Assert.Contains("上げました", third.Notice!, StringComparison.Ordinal);
        Assert.Contains("連続確認", third.Notice!, StringComparison.Ordinal);

        // 実績が条件を割ったモデルが採用されたら 1 段下げる（目標は 0 でも 1 段だけ）。
        UseModel(service, "model-step-4", recall: 0.50);
        var demoted = service.Panel;
        Assert.Equal(AutomationLevel.Draft, demoted.Level);
        Assert.NotNull(demoted.Notice);
        Assert.Contains("下げました", demoted.Notice!, StringComparison.Ordinal);
    }

    [Fact]
    public async Task 上限で固定したレベルを超えない()
    {
        for (var i = 0; i < 30; i++)
        {
            var sha = HexSha(i);
            _examples.Save(Example(sha, i, Commit(LearningOutcomeResult.Accepted)));
            _features.Save(sha, Signals(i));
        }

        // 設定で「提案まで」に固定する（計画書 §5.7 の「上限レベルを設定で固定」）。
        var settings = new AppSettingsStore(_paths);
        settings.SetAutomationLevelCap(AutomationLevel.Suggest);
        await settings.SaveAsync();
        var levels = new AppSettingsAutomationLevels(settings);
        Assert.Equal(AutomationLevel.Suggest, levels.Current.Cap);

        var service = new LearningSuggestionService(_examples, _features, _models, levels);

        UseModel(service, "model-capped-1", recall: 0.95);
        var first = service.Panel;
        Assert.Equal(AutomationLevel.Suggest, first.Level);
        Assert.True(first.LimitedByCap);
        Assert.False(first.Demoted, "上限で止めただけなので降格ではない");

        // モデルが何度変わっても上限を超えない。
        UseModel(service, "model-capped-2", recall: 0.95);
        UseModel(service, "model-capped-3", recall: 0.95);
        Assert.Equal(AutomationLevel.Suggest, service.Panel.Level);
        Assert.Equal(AutomationLevel.Suggest, service.Current.Level);
    }

[Fact]
    public async Task 上限レベルは設定から変えられて判定に効く()
    {
        for (var i = 0; i < 30; i++)
        {
            var sha = HexSha(i);
            _examples.Save(Example(sha, i, Commit(LearningOutcomeResult.Accepted)));
            _features.Save(sha, Signals(i));
        }

        var store = new AppSettingsStore(_paths);
        var service = new LearningSuggestionService(_examples, _features, _models, new AppSettingsAutomationLevels(store));
        UseModel(service, "model-cap-1", recall: 0.95);

        // 既定（上限なし）では 1 段ずつ上がる。
        Assert.Equal(AutomationLevel.Queue, store.AutomationLevelCap);
        Assert.Equal(AutomationLevel.Suggest, service.Panel.Level);

        // 「収集中まで」に固定すると、目標が連続確認でも収集中で止まる（降格ではない）。
        IAutomationLevelStore levels = new AppSettingsAutomationLevels(store);
        levels.SetCap(AutomationLevel.Collecting);
        await levels.SaveAsync();

        var capped = service.Panel;
        Assert.Equal(AutomationLevel.Collecting, capped.Cap);
        Assert.Equal(AutomationLevel.Collecting, capped.Level);
        Assert.True(capped.LimitedByCap);
        Assert.False(capped.Demoted);
        Assert.Null(capped.Notice);
        Assert.Equal("学習 30 本・収集中", capped.Headline);
    }

    [Fact]
    public async Task 学習パネルの直近10本の文が組み立てられる()
    {
        // 無修正 3 本・境界 1 の編集 3 本・境界 3 の編集 4 本（ずれの中央値は 1）。
        var index = 0;
        for (; index < 3; index++)
        {
            _examples.Save(Example(HexSha(index), index, Commit(LearningOutcomeResult.Accepted)));
        }

        for (; index < 6; index++)
        {
            _examples.Save(Example(HexSha(index), index, Commit(LearningOutcomeResult.Edited, shift: 1)));
        }

        for (; index < 10; index++)
        {
            _examples.Save(Example(HexSha(index), index, Commit(LearningOutcomeResult.Edited, shift: 3, manualAdded: 1)));
        }

        var settings = new AppSettingsStore(_paths);
        var service = new LearningSuggestionService(_examples, _features, _models, new AppSettingsAutomationLevels(settings));
        var panel = service.Panel;

        Assert.Equal(10, panel.Recent.RecordingCount);
        Assert.Equal(3, panel.Recent.UnchangedCount);
        Assert.Equal(7, panel.Recent.EditedCount);
        Assert.Equal(1, panel.Recent.BoundaryErrorMedianSegments, 3);
        Assert.Equal(4, panel.Recent.ManualAdded);
        Assert.Equal("そのまま使えた 3 本／境界のずれ 中央値 1 つ／見逃し 4 場面", panel.RecentSentence);

        // 実績が無いときは 0 本に見せない。
        var empty = LearningPanelSummary.RecentSentence(RecentOutcomeSummary.Empty);
        Assert.Equal("直近 10 本の実績はまだありません", empty);
    }

    [Fact]
    public async Task この録画を除外すると以降の学習に使われない()
    {
        for (var i = 0; i < 12; i++)
        {
            var sha = HexSha(i);
            _examples.Save(Example(sha, i, Commit(LearningOutcomeResult.Accepted)));
            _features.Save(sha, Signals(i));
        }

        var service = new LearningSuggestionService(_examples, _features, _models);
        var trainer = new LearningTrainer(_examples, _features, _models, service);

        var excluded = HexSha(0);
        Assert.True(await service.ExcludeFromTrainingAsync(excluded));
        Assert.False(await service.ExcludeFromTrainingAsync(excluded), "すでに除外済みなら false");
        Assert.True(_examples.TryLoad(excluded)!.ExcludedFromTraining);
        // 記録は消さない（戻せるようにする）。
        Assert.NotNull(_examples.TryLoad(excluded));
        Assert.True(_features.Exists(excluded), "特徴量は残す");

        Assert.True(await trainer.TrainOnceAsync());
        var afterExclude = _models.TryLoad(_models.CurrentModelId()!);
        Assert.NotNull(afterExclude);
        Assert.Equal(11, afterExclude!.ExampleCount);
        Assert.DoesNotContain(excluded, afterExclude.SourceSha256);

        // 戻せば再び学習に使われる。
        Assert.True(await service.IncludeInTrainingAsync(excluded));
        Assert.False(_examples.TryLoad(excluded)!.ExcludedFromTraining);
        Assert.True(await trainer.TrainOnceAsync());
        var afterInclude = _models.TryLoad(_models.CurrentModelId()!);
        Assert.NotNull(afterInclude);
        Assert.Equal(12, afterInclude!.ExampleCount);
        Assert.Contains(excluded, afterInclude.SourceSha256);
    }

    [Fact]
    public async Task 現行モデルより悪いチャレンジャーは採用されない()
    {
        for (var i = 0; i < 12; i++)
        {
            var sha = HexSha(i);
            _examples.Save(Example(sha, i, Commit(LearningOutcomeResult.Accepted)));
            _features.Save(sha, Signals(i));
        }

        // 現行モデルを「とても良い」ことにする（実データの 0.49 とは関係なく、判定だけを見る）。
        var champion = Model("model-champion", 0.99);
        _models.Save(champion);
        _models.AppendGeneration("model-champion");

        var trainer = new LearningTrainer(_examples, _features, _models) { Log = _ => { } };
        Assert.True(await trainer.TrainOnceAsync());

        // 据え置き: 採用モデルの ID も世代の鎖も変わらない。
        Assert.Equal("model-champion", _models.CurrentModelId());
        Assert.Single(_models.Generations());

        // 現行が「学習できていない」状態なら、チャレンジャーを使う（鎖へ積む）。
        var weak = Model("model-weak", 0.0);
        _models.Save(weak);
        _models.AppendGeneration("model-weak");
        var retrained = new LearningTrainer(_examples, _features, _models) { Log = _ => { } };
        Assert.True(await retrained.TrainOnceAsync());

        var adopted = _models.CurrentModelId();
        Assert.NotNull(adopted);
        Assert.NotEqual("model-weak", adopted);
        // 鎖は「採用したモデルの履歴」: 現行（据え置き）→ 現行を弱いモデルへ差し替え → 採用。
        Assert.Equal(3, _models.Generations().Count);
        Assert.Equal(adopted, _models.Generations()[^1]);
        Assert.NotNull(_models.TryLoad(adopted!));
    }

[Fact]
    public async Task パネルの口からこの録画を除外して戻せる()
    {
        for (var i = 0; i < 12; i++)
        {
            var sha = HexSha(i);
            _examples.Save(Example(sha, i, Commit(LearningOutcomeResult.Accepted)));
            _features.Save(sha, Signals(i));
        }

        // WinUI から見える口（ILearningPanelProvider）だけで操作できること。
        ILearningPanelProvider panel = new LearningSuggestionService(_examples, _features, _models);
        var target = HexSha(3);

        Assert.True(await panel.ExcludeFromTrainingAsync(target));
        Assert.True(_examples.TryLoad(target)!.ExcludedFromTraining);
        // 除外しても「直近 10 本の実績」は消さない（実績は実際の使用なので残す）。
        Assert.Equal(10, panel.Current.Recent.RecordingCount);
        // 学習例の数は「学習に使える本数」なので 1 本減る。
        Assert.Equal(11, panel.Current.ExampleCount);

        Assert.True(await panel.IncludeInTrainingAsync(target));
        Assert.False(_examples.TryLoad(target)!.ExcludedFromTraining);
        // 戻したので判定も 12 本に戻る（キャッシュが学習例の数で見分け直す）。
        Assert.Equal(12, panel.Current.ExampleCount);

        await panel.ForgetAllAsync();
        Assert.Empty(_examples.LoadAll());
        Assert.Equal(AutomationLevel.Collecting, panel.Current.Level);
    }

[Fact]
    public async Task 設定を変えたら通知で最新の材料が届く()
    {
        for (var i = 0; i < 30; i++)
        {
            var sha = HexSha(i);
            _examples.Save(Example(sha, i, Commit(LearningOutcomeResult.Accepted)));
            _features.Save(sha, Signals(i));
        }

        var store = new AppSettingsStore(_paths);
        var service = new LearningSuggestionService(_examples, _features, _models, new AppSettingsAutomationLevels(store));
        UseModel(service, "model-notify-1", recall: 0.95);
        ILearningPanelProvider provider = service;

        var received = new List<LearningPanelView>();
        provider.Changed += (_, view) => received.Add(view);

        provider.NotifyChanged();

        var latest = Assert.Single(received);
        Assert.Equal(provider.Current.Headline, latest.Headline);
        Assert.Equal(AutomationLevel.Suggest, latest.Level);

        // 上限を変えてから通知すれば、ほかの購読者（通知帯など）も新しい上限を受け取る。
        IAutomationLevelStore levels = new AppSettingsAutomationLevels(store);
        levels.SetCap(AutomationLevel.Collecting);
        await levels.SaveAsync();
        provider.NotifyChanged();

        Assert.Equal(2, received.Count);
        var afterCap = received[1];
        Assert.Equal(AutomationLevel.Collecting, afterCap.Cap);
        Assert.Equal(AutomationLevel.Collecting, afterCap.Level);
        Assert.True(afterCap.LimitedByCap);
    }

    [Fact]
    public async Task 学習が多重に走らない()
    {
        for (var i = 0; i < 12; i++)
        {
            var sha = HexSha(i);
            _examples.Save(Example(sha, i, Commit(LearningOutcomeResult.Accepted)));
            _features.Save(sha, Signals(i));
        }

        // 学習の実行中（<see cref="LearningTrainer"/> の直列化の内側）を試験から見つける。
        // Log は学習の本体の中で呼ばれるので、ここで一旦止める。
        var entered = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        var release = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        var trainer = new LearningTrainer(_examples, _features, _models)
        {
            Log = _ =>
            {
                entered.TrySetResult(true);
                release.Task.GetAwaiter().GetResult();
            },
        };

        var first = Task.Run(() => trainer.TrainOnceAsync());
        await entered.Task.WaitAsync(TimeSpan.FromSeconds(20));
        Assert.True(trainer.IsRunning, "学習が走っている");

        // 2 回目は走らせずに false を返す（保存のたびに積み上がらない）。
        var second = await trainer.TrainOnceAsync();
        Assert.False(second);

        release.SetResult(true);
        Assert.True(await first, "1 回目は走り切る");
        Assert.False(trainer.IsRunning);
        Assert.Single(_models.Generations());
    }

    [Fact]
    public async Task 学習が例外を投げても学習の呼び出しは例外にならない()
    {
        for (var i = 0; i < 12; i++)
        {
            var sha = HexSha(i);
            _examples.Save(Example(sha, i, Commit(LearningOutcomeResult.Accepted)));
            _features.Save(sha, Signals(i));
        }

        // 1) 学習の本体で例外を出す（モデル採用の通知で注入する）。例外は外へ出さず false を返す。
        var suggestions = new LearningSuggestionService(_examples, _features, _models);
        suggestions.Changed += (_, _) => throw new InvalidOperationException("学習の途中で失敗");
        var throwing = new LearningTrainer(_examples, _features, _models, suggestions);

        var ran = await throwing.TrainOnceAsync();

        Assert.False(ran);
        // 呼び出しは例外にならない（保存・編集は続けられる。I5）。

        // 2) ログの失敗では学習を止めない（ログは診断の付属物）。
        var logged = new LearningTrainer(_examples, _features, _models)
        {
            Log = _ => throw new InvalidOperationException("ログの失敗"),
        };

        Assert.True(await logged.TrainOnceAsync(), "ログが壊れていても学習は走り切る");
    }

    [Fact]
    public async Task 学習が例外を投げても保存は成功する()
    {
        var source = Source(new string('a', 64));
        var plan = Plan(source, Clip(144_000, 320_000));
        var recorder = new LearningRecorder(
            _paths,
            signals: null,
            indexFactory: (_, _) => Task.FromResult<PacketIndex?>(null));
        // 再学習の契機（保存成功の通知）で例外を出す。保存は既に成功している。
        recorder.RetrainRequested += (_, _) => throw new InvalidOperationException("再学習が失敗");

        var export = new LearningExportService(new StubExportService(), recorder) { Log = _ => { } };

        var result = await export.RunAsync(plan);

        Assert.True(result.AllSucceeded, "保存の結果は変わらない");
        var example = recorder.Examples.TryLoad(source.Sha256);
        Assert.NotNull(example);
        Assert.True(example!.KeptRanges.Count > 0, "学習の失敗でラベルを失わない");
        var range = Assert.Single(example.KeptRanges);
        Assert.Equal(144_000, range.StartPts);
        Assert.Equal(320_000, range.EndPts);
    }

    // ---- 補助 ----

    private void UseModel(LearningSuggestionService service, string modelId, double recall)
    {
        var model = Model(modelId, recall);
        _models.Save(model);
        _models.AppendGeneration(modelId);
        // キャッシュを作り直させる（学習の採用と同じ経路）。
        service.InvalidateModel();
    }

    private static TrainedModel Model(string id, double recall)
    {
        var metrics = EvaluationMetrics.Empty with
        {
            ClipRecall = recall,
            ClipPrecision = recall,
            BoundaryErrorMedianSegments = 0,
            RecordingCount = 30,
            TruePositive = 30,
        };

        return new TrainedModel
        {
            ModelId = id,
            CreatedAt = new DateTimeOffset(2026, 11, 13, 9, 0, 0, TimeSpan.FromHours(9)),
            Kind = TrainedModelKind.PositionPrior,
            FeatureSchemaVersion = BaseSignals.FeatureSchemaVersion,
            ColumnCount = FeatureBuilder.FeatureCount + 1,
            Anchor = PositionAnchor.FromEnd,
            ExampleCount = 30,
            SourceSha256 = Enumerable.Range(0, 30).Select(HexSha).ToList(),
            Mean = Enumerable.Repeat(0.0, FeatureBuilder.FeatureCount).ToList(),
            Scale = Enumerable.Repeat(1.0, FeatureBuilder.FeatureCount).ToList(),
            Weights = Array.Empty<double>(),
            Decoder = DecoderParameters.Default,
            Metrics = metrics,
            BaselineMetrics = EvaluationMetrics.Empty,
        };
    }

    private static SourceIdentity Source(string sha) =>
        new(
            CanonicalPath: Path.Combine(@"D:\obs", "Replay 2026-11-07 15-13-25.mp4"),
            VolumeSerial: "1A2B3C4D",
            FileId: "0123456789ABCDEF",
            Size: 2_378_388_311,
            LastWriteTime: new DateTimeOffset(2026, 11, 7, 15, 15, 43, TimeSpan.FromHours(9)),
            CapturedAt: new DateTimeOffset(2026, 11, 7, 15, 15, 43, TimeSpan.FromHours(9)),
            Sha256: sha);

    private static ExportClip Clip(long start, long end) =>
        new(
            RangeId: Guid.NewGuid(),
            OutputFileName: "clip01.mp4",
            DisplayName: null!,
            OrdinalInList: 1,
            VideoInPts: start,
            VideoOutPtsExclusive: end,
            VideoFrameCount: 10,
            Video: new VideoSelection(0, 0, 10, start, end),
            Audio: Array.Empty<AudioTrackSelection>(),
            SampleBytes: 1024,
            EstimatedBytes: 2048);

    private static ExportPlan Plan(SourceIdentity source, ExportClip clip) =>
        new(
            PlanId: "plan-1",
            Source: source,
            IndexVersion: 1,
            EditRevision: 1,
            MovieTimeBase: new TimeBase(1, 15360),
            OutputDirectory: @"D:\obs\Clips",
            Clips: new[] { clip },
            CreatedAt: new DateTimeOffset(2026, 11, 12, 12, 0, 0, TimeSpan.FromHours(9)));

    /// <summary>保存が成功したことにするだけの <see cref="IExportService"/>。</summary>
    private sealed class StubExportService : IExportService
    {
        public Task<ExportRunResult> RunAsync(ExportPlan plan, IProgress<ExportProgress>? progress = null, CancellationToken cancellationToken = default)
        {
            var result = new ExportRunResult(
                plan.PlanId,
                plan.Clips.Select(clip => new ExportClipResult(
                    clip.RangeId,
                    Path.Combine(plan.OutputDirectory, clip.OutputFileName),
                    true,
                    2048,
                    null,
                    null,
                    null)).ToList(),
                Cancelled: false,
                CompletedAt: new DateTimeOffset(2026, 11, 12, 12, 0, 1, TimeSpan.FromHours(9)));
            return Task.FromResult(result);
        }
    }

    private static LearningCommit Commit(LearningOutcomeResult result, int shift = 0, int manualAdded = 0)
    {
        var outcome = new LearningOutcome(Guid.NewGuid(), result, shift, shift);
        return new LearningCommit(
            "plan-" + Guid.NewGuid().ToString("N")[..8],
            new DateTimeOffset(2026, 11, 12, 12, 0, 0, TimeSpan.FromHours(9)),
            new LearningSuggestion("model-1", "Suggest", new[] { new LearningRange(144_000, 320_000) }),
            new[] { outcome },
            manualAdded);
    }

    /// <summary>試験用の 64 桁 hex SHA（0..29 を 2 桁で 32 回並べる）。</summary>
    private static string HexSha(int index) =>
        string.Concat(Enumerable.Repeat(index.ToString("x2", CultureInfo.InvariantCulture), 32));

    private static LearningExample Example(string sha, int seed, LearningCommit commit)
    {
        var recordedAt = new DateTimeOffset(2026, 11, 7, 15, 15, 43, TimeSpan.FromHours(9));
        return new LearningExample(
            sha,
            "Replay 2026-11-07 15-13-25.mp4",
            @"D:\obs",
            @"D:\obs|Replay *-*-* *-*-*",
            BaseSignals.FeatureSchemaVersion,
            new[] { new LearningRange(144_000, 320_000) },
            new[] { commit },
            ExcludedFromTraining: false,
            recordedAt,
            recordedAt.AddMinutes(seed));
    }

    private static BaseSignals Signals(int seed)
    {
        const int count = 6;
        const int audioFrames = 12;
        var grid = new SegmentGrid(
            new long[] { 16_000L, 32_000L, 48_000L, 64_000L, 80_000L },
            videoStartPts: 0,
            videoEndPts: 96_000L);

        var loud = seed % 2 == 0 ? 1.0 : 0.3;
        var totalBytes = new long[count];
        var keyFrameBytes = new long[count];
        var maxFrameBytes = new int[count];
        var frameCount = new int[count];
        for (var i = 0; i < count; i++)
        {
            var boost = i < 3 ? 2.0 : 1.0;
            totalBytes[i] = (long)(9_000 * boost * loud);
            keyFrameBytes[i] = (long)(100 * boost);
            maxFrameBytes[i] = (int)(200 * boost);
            frameCount[i] = 10;
        }

        var packetBytes = new long[count];
        var frameStartPts = new long[audioFrames];
        var rmsDb = new float[audioFrames];
        var peak = new float[audioFrames];
        var zeroCrossing = new float[audioFrames];
        var bandEnergy = new float[audioFrames * BaseSignalAudio.BandCount];
        var spectralFlux = new float[audioFrames];
        for (var i = 0; i < count; i++) packetBytes[i] = (long)(4_000 * loud);

        for (var f = 0; f < audioFrames; f++)
        {
            frameStartPts[f] = f * 768L;
            var boost = f < 7 ? 1.0 : 0.25;
            rmsDb[f] = (float)(-40.0 + (10.0 * boost));
            peak[f] = (float)(0.2 + (0.6 * boost));
            zeroCrossing[f] = (float)(0.05 * boost);
            for (var band = 0; band < BaseSignalAudio.BandCount; band++)
            {
                bandEnergy[(f * BaseSignalAudio.BandCount) + band] = (float)(-60.0 + (20.0 * boost) + band);
            }

            spectralFlux[f] = f == 0 ? 0f : (float)Math.Abs(rmsDb[f] - rmsDb[f - 1]) / 20f;
        }

        var audio = new BaseSignalAudio(
            count,
            packetBytes,
            frameStartPts,
            768L,
            rmsDb,
            peak,
            zeroCrossing,
            bandEnergy,
            spectralFlux);

        var video = new BaseSignalVideo(count, totalBytes, keyFrameBytes, maxFrameBytes, frameCount);
        var header = new BaseSignalHeader(
            1,
            15_360,
            96_000L,
            "Replay 2026-11-07 15-13-25.mp4",
            @"D:\obs",
            2560,
            1440,
            240,
            1,
            new DateTimeOffset(2026, 11, 7, 15, 15, 43, TimeSpan.FromHours(9)));

        return new BaseSignals(grid, header, video, new[] { audio });
    }
}
