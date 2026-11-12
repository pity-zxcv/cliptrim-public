using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Learning;
using ClipTrim.Core.Time;
using ClipTrim.Desktop.Services;
using ClipTrim.Media.Analysis;
using ClipTrim.Storage;
using ClipTrim.Storage.Learning;
using Xunit;

namespace ClipTrim.IntegrationTests;

/// <summary>
/// 保存成功時の学習記録（docs/auto-cut-learning-plan.md §3・§4.3、不変条件 I5）。
/// </summary>
/// <remarks>
/// <b>学習データは元動画を削除した後から取り直せない</b>ので、保存のたびに
/// ラベルが残ること・学習の失敗で保存を止めないことを試験で固定する。
/// </remarks>
public sealed class LearningRecorderTests : IDisposable
{
    private readonly string _root;
    private readonly ClipTrimPaths _paths;

    public LearningRecorderTests()
    {
        _root = Path.Combine(Path.GetTempPath(), "ClipTrim.RecorderTests", Guid.NewGuid().ToString("N"));
        _paths = new ClipTrimPaths(_root);
        _paths.EnsureDirectories();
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

    private static SourceIdentity Source(string sha) =>
        new(
            CanonicalPath: Path.Combine(@"D:\obs", "Replay 2026-11-07 15-13-25.mp4"),
            VolumeSerial: "1A2B3C4D",
            FileId: "0123456789ABCDEF",
            Size: 2_378_388_311,
            LastWriteTime: new DateTimeOffset(2026, 11, 7, 15, 15, 43, TimeSpan.FromHours(9)),
            CapturedAt: new DateTimeOffset(2026, 11, 7, 15, 15, 43, TimeSpan.FromHours(9)),
            Sha256: sha);

    private static ExportClip Clip(long start, long end, string name = "clip01.mp4") =>
        new(
            RangeId: Guid.NewGuid(),
            OutputFileName: name,
            DisplayName: null!,
            OrdinalInList: 1,
            VideoInPts: start,
            VideoOutPtsExclusive: end,
            VideoFrameCount: 10,
            Video: new VideoSelection(0, 0, 10, start, end),
            Audio: Array.Empty<AudioTrackSelection>(),
            SampleBytes: 1024,
            EstimatedBytes: 2048);

    private static ExportPlan Plan(SourceIdentity source, params ExportClip[] clips) =>
        new(
            PlanId: "plan-1",
            Source: source,
            IndexVersion: 1,
            EditRevision: 1,
            MovieTimeBase: new TimeBase(1, 15360),
            OutputDirectory: @"D:\obs\Clips",
            Clips: clips,
            CreatedAt: new DateTimeOffset(2026, 11, 12, 12, 0, 0, TimeSpan.FromHours(9)));

    private static ExportRunResult Run(ExportPlan plan, bool allSucceeded = true) =>
        new(
            PlanId: plan.PlanId,
            Clips: plan.Clips.Select((clip, index) => new ExportClipResult(
                clip.RangeId,
                Path.Combine(plan.OutputDirectory, clip.OutputFileName),
                allSucceeded,
                2048,
                null,
                allSucceeded ? null : "failed",
                allSucceeded ? null : "保存に失敗")).ToList(),
            Cancelled: false,
            CompletedAt: new DateTimeOffset(2026, 11, 12, 12, 0, 1, TimeSpan.FromHours(9)));

    [Fact]
    public async Task 保存成功で学習例が残る()
    {
        var source = Source(new string('a', 64));
        var plan = Plan(source, Clip(144_000, 320_000));
        var recorder = new LearningRecorder(_paths);

        await recorder.RecordCommitAsync(plan, Run(plan));

        var example = recorder.Examples.TryLoad(source.Sha256);
        Assert.NotNull(example);
        var range = Assert.Single(example!.KeptRanges);
        Assert.Equal(144_000, range.StartPts);
        Assert.Equal(320_000, range.EndPts);
        Assert.True(example.IsTrainable, "保存できた範囲が 1 件以上あるので学習に使える");
        Assert.Single(example.Commits);
    }

    [Fact]
    public async Task 失敗した保存は学習例にしない()
    {
        var source = Source(new string('b', 64));
        var plan = Plan(source, Clip(144_000, 320_000));
        var recorder = new LearningRecorder(_paths);

        await recorder.RecordCommitAsync(plan, Run(plan, allSucceeded: false));

        Assert.Null(recorder.Examples.TryLoad(source.Sha256));
    }

    [Fact]
    public async Task 同じ録画の追加保存は範囲を増やす()
    {
        var source = Source(new string('c', 64));
        var recorder = new LearningRecorder(_paths);

        await recorder.RecordCommitAsync(Plan(source, Clip(144_000, 320_000)), Run(Plan(source, Clip(144_000, 320_000))));
        await recorder.RecordCommitAsync(Plan(source, Clip(600_000, 700_000)), Run(Plan(source, Clip(600_000, 700_000))));

        var example = recorder.Examples.TryLoad(source.Sha256);

        Assert.NotNull(example);
        Assert.Equal(2, example!.KeptRanges.Count);
        Assert.Equal(2, example.Commits.Count);
    }

    [Fact]
    public async Task SHAが未確定なら記録しない()
    {
        var source = Source(string.Empty);
        var plan = Plan(source, Clip(144_000, 320_000));
        var recorder = new LearningRecorder(_paths);

        await recorder.RecordCommitAsync(plan, Run(plan));

        Assert.Empty(recorder.Examples.LoadAll());
    }

    [Fact]
    public async Task 提案との差分を自動で対応付ける()
    {
        var source = Source(new string('d', 64));
        var recorder = new LearningRecorder(_paths);

        // 画面へ出した提案（そのまま採用された場合）。
        var proposal = new SuggestionSet(
            Source: source,
            ModelId: "model-1",
            Level: AutomationLevel.Suggest,
            Ranges: new[] { new SuggestedRange(Guid.NewGuid(), 144_000, 320_000, 0.8, Array.Empty<string>()) },
            SegmentScores: Array.Empty<float>(),
            CreatedAt: new DateTimeOffset(2026, 11, 12, 11, 0, 0, TimeSpan.FromHours(9)));
        recorder.NoteSuggestion(source, proposal);
        Assert.True(recorder.HasPendingSuggestion(source.Sha256));

        var plan = Plan(source, Clip(144_000, 320_000));
        await recorder.RecordCommitAsync(plan, Run(plan));

        var example = recorder.Examples.TryLoad(source.Sha256);
        var commit = Assert.Single(example!.Commits);

        // 提案がそのまま保存されたので accepted。手動追加は無い。
        Assert.NotNull(commit.Suggestion);
        var outcome = Assert.Single(commit.Outcomes);
        Assert.Equal(LearningOutcomeResult.Accepted, outcome.Result);
        Assert.Equal(0, commit.ManualAdded);

        // 記録に使った提案は控えから消える（次の保存で再利用しない）。
        Assert.False(recorder.HasPendingSuggestion(source.Sha256));
    }

    [Fact]
    public async Task 提案と違う範囲で保存したらeditedになる()
    {
        var source = Source(new string('e', 64));
        var recorder = new LearningRecorder(_paths);

        var proposal = new SuggestionSet(
            Source: source,
            ModelId: "model-1",
            Level: AutomationLevel.Suggest,
            Ranges: new[] { new SuggestedRange(Guid.NewGuid(), 150_000, 310_000, 0.8, Array.Empty<string>()) },
            SegmentScores: Array.Empty<float>(),
            CreatedAt: new DateTimeOffset(2026, 11, 12, 11, 0, 0, TimeSpan.FromHours(9)));
        recorder.NoteSuggestion(source, proposal);

        var plan = Plan(source, Clip(144_000, 320_000));
        await recorder.RecordCommitAsync(plan, Run(plan));

        var commit = Assert.Single(recorder.Examples.TryLoad(source.Sha256)!.Commits);
        var outcome = Assert.Single(commit.Outcomes);

        // 重なりはある（IoU ≥ 0.5）が端点が違うので edited。
        Assert.Equal(LearningOutcomeResult.Edited, outcome.Result);
    }

    [Fact]
    public async Task 提案が全く違う場所ならrejectedになる()
    {
        var source = Source(new string('f', 64));
        var recorder = new LearningRecorder(_paths);

        var proposal = new SuggestionSet(
            Source: source,
            ModelId: "model-1",
            Level: AutomationLevel.Suggest,
            Ranges: new[] { new SuggestedRange(Guid.NewGuid(), 1_000_000, 1_100_000, 0.8, Array.Empty<string>()) },
            SegmentScores: Array.Empty<float>(),
            CreatedAt: new DateTimeOffset(2026, 11, 12, 11, 0, 0, TimeSpan.FromHours(9)));
        recorder.NoteSuggestion(source, proposal);

        var plan = Plan(source, Clip(144_000, 320_000));
        await recorder.RecordCommitAsync(plan, Run(plan));

        var commit = Assert.Single(recorder.Examples.TryLoad(source.Sha256)!.Commits);
        var outcome = Assert.Single(commit.Outcomes);

        Assert.Equal(LearningOutcomeResult.Rejected, outcome.Result);
        // 保存した範囲は提案と対応していないので手動追加として数える。
        Assert.Equal(1, commit.ManualAdded);
    }

    [Fact]
    public async Task 索引が作れなくても保存は成功し記録も残る()
    {
        // 特徴量の抽出（ffmpeg の起動）が失敗しても、ラベルと保存は無事であること（I5）。
        var source = Source(new string('0', 64));
        var plan = Plan(source, Clip(144_000, 320_000));
        var recorder = new LearningRecorder(
            _paths,
            signals: null,
            indexFactory: (_, _) => Task.FromResult<PacketIndex?>(null));

        await recorder.RecordCommitAsync(plan, Run(plan));

        // 保存の記録は残る（特徴量は無い）。
        var example = recorder.Examples.TryLoad(source.Sha256);
        Assert.NotNull(example);
        Assert.True(example!.KeptRanges.Count > 0);
        Assert.False(recorder.Features.Exists(source.Sha256), "索引が無いので特徴量は作らない");
    }

    [Fact]
    public void 削除直前の待機は上限つきである()
    {
        // 特徴量の抽出が終わらない場合に、削除を無限に止めないこと（I5）。
        // 実際に 10 秒待つと試験が遅くなるので、上限の値そのものを固定する。
        Assert.Equal(TimeSpan.FromSeconds(10), LearningRecorder.FeaturePersistTimeout);
    }

    [Fact]
    public async Task 抽出が終わっていれば削除の待機はすぐ返る()
    {
        var source = Source(new string('1', 64));
        var recorder = new LearningRecorder(
            _paths,
            signals: null,
            indexFactory: (_, _) => Task.FromResult<PacketIndex?>(null));

        var plan = Plan(source, Clip(144_000, 320_000));
        await recorder.RecordCommitAsync(plan, Run(plan));

        // 抽出は indexFactory が null を返すのですぐ終わる。待っても長くかからない。
        var started = DateTimeOffset.UtcNow;
        await recorder.EnsureFeaturesPersistedAsync(source);
        var elapsed = DateTimeOffset.UtcNow - started;

        Assert.True(elapsed < TimeSpan.FromSeconds(5), "待機が長すぎる: " + elapsed);
    }

    [Fact]
    public void 学習データはcacheではなくlearningに置かれる()
    {
        // 不変条件 I7: 学習データを cache/ に置かない（CacheManager が容量上限で消す）。
        var recorder = new LearningRecorder(_paths);

        var examplePath = recorder.Examples.GetPath(new string('2', 64));

        Assert.NotNull(examplePath);
        Assert.StartsWith(_paths.LearningDirectory, examplePath!, StringComparison.OrdinalIgnoreCase);
        Assert.DoesNotContain(Path.Combine(_paths.CacheDirectory, string.Empty), examplePath!, StringComparison.OrdinalIgnoreCase);
        Assert.True(Directory.Exists(_paths.ExamplesDirectory));
    }
}
