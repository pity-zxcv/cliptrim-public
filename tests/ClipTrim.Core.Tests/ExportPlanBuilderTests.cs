using ClipTrim.Core;
using Xunit;
using ClipTrim.Core.Editing;
using ClipTrim.Core.Planning;

namespace ClipTrim.Core.Tests;

/// <summary>
/// technical-spec §6/§7/§8.1 の保存計画。実素材の数値（2750フレーム、音声538+priming1）を固定する。
/// </summary>
public sealed class ExportPlanBuilderTests
{
    private const string SourceFileName = "Replay 2026-11-07 15-13-25.mp4";
    private const string OutputDirectory = @"D:\obs\Clips";

    [Fact]
    public void 実素材の10_20から20_10秒は連続2750パケットの映像選択になる()
    {
        var plan = Build(TestMedia.Real, SingleClip(144000, 320000));

        var clip = Assert.Single(plan.Clips);
        Assert.Equal(2250, clip.Video.FirstOrdinal);
        Assert.Equal(2750, clip.Video.Count);
        Assert.Equal(144000, clip.Video.FirstPts);
        Assert.Equal(320000, clip.Video.LastEndPts);
        Assert.Equal(0, clip.Video.StreamIndex);
        Assert.Equal(2750, clip.VideoFrameCount);
        Assert.Equal(144000, clip.VideoInPts);
        Assert.Equal(320000, clip.VideoOutPtsExclusive);
    }

    [Fact]
    public void 実素材の音声は重なり538パケットを保持し既定で直前accessunitも物理保存する()
    {
        var plan = Build(TestMedia.Real, SingleClip(144000, 320000));

        var audio = Assert.Single(plan.Clips[0].Audio);
        Assert.Equal(1, audio.StreamIndex);
        Assert.Equal(439, audio.FirstOrdinal);
        Assert.Equal(538, audio.Count);
        Assert.Equal(449536, audio.FirstPts);
        Assert.Equal(1000448, audio.LastEndPts);
        // 物理保存する列は priming + FirstOrdinal..+Count-1。先行サンプルは編集情報で非提示にする。
        Assert.Equal(438, audio.PrimingOrdinal);
        Assert.Equal(448512, audio.PrimingPts);
        Assert.False(audio.PrimingIsPresented);
    }

    [Fact]
    public void primingを無効にした場合は直前accessunitを物理保存しない()
    {
        var plan = Build(
            TestMedia.Real,
            SingleClip(144000, 320000),
            options: new ExportPlanOptions { IncludeAudioPriming = false });

        var audio = Assert.Single(plan.Clips[0].Audio);
        Assert.Equal(439, audio.FirstOrdinal);
        Assert.Equal(538, audio.Count);
        Assert.Equal(-1, audio.PrimingOrdinal);
        Assert.Equal(0, audio.PrimingPts);
        Assert.False(audio.PrimingIsPresented);
    }

    [Fact]
    public void 先頭から始まるクリップにはprimingが無い()
    {
        var plan = Build(
            TestMedia.Real,
            SingleClip(0, 16000),
            options: new ExportPlanOptions { IncludeAudioPriming = true });

        var audio = Assert.Single(plan.Clips[0].Audio);
        Assert.Equal(0, audio.FirstOrdinal);
        Assert.Equal(-1, audio.PrimingOrdinal);
        Assert.Equal(0, audio.PrimingPts);
    }

    [Fact]
    public void 見積もりは選択パケットの実バイトと管理余裕から出る()
    {
        var plan = Build(
            TestMedia.Real,
            SingleClip(144000, 320000),
            options: new ExportPlanOptions { IncludeAudioPriming = false });

        var clip = Assert.Single(plan.Clips);
        var expectedSample = (2750L * 55_000) + (538L * 420);   // priming は含めない
        Assert.Equal(expectedSample, clip.SampleBytes);
        Assert.Equal(expectedSample + (4L * 1024 * 1024), clip.EstimatedBytes);
        Assert.Equal(expectedSample, plan.TotalSampleBytes);
        Assert.Equal(clip.EstimatedBytes, plan.TotalEstimatedBytes);
    }

    [Fact]
    public void primingを物理保存する場合だけ見積もりに加算する()
    {
        var plan = Build(
            TestMedia.Real,
            SingleClip(144000, 320000),
            options: new ExportPlanOptions { IncludeAudioPriming = true });

        var expectedSample = (2750L * 55_000) + ((538L + 1) * 420);
        Assert.Equal(expectedSample, plan.Clips[0].SampleBytes);
    }

    [Fact]
    public void 計画は索引とrevisionと出力先と作成時刻を固定する()
    {
        var clips = SingleClip(144000, 320000);
        var createdAt = DateTimeOffset.Parse("2026-11-10T19:00:00+09:00", System.Globalization.CultureInfo.InvariantCulture);

        var plan = ExportPlanBuilder.Build(TestMedia.Real, clips, SourceFileName, OutputDirectory, Array.Empty<string>(), createdAt);

        Assert.Equal(TestMedia.MovieTimeBase, plan.MovieTimeBase);
        Assert.Equal(TestMedia.Real.Version, plan.IndexVersion);
        Assert.Equal(clips.Revision, plan.EditRevision);
        Assert.Equal(OutputDirectory, plan.OutputDirectory);
        Assert.Equal(createdAt, plan.CreatedAt);
        Assert.True(plan.Source.SameContentAs(TestMedia.Source()));
        Assert.True(Guid.TryParse(plan.PlanId, out _));
    }

    [Fact]
    public void 同じ入力からは同じPlanIdになり内容が変われば別になる()
    {
        var createdAt = DateTimeOffset.UnixEpoch;
        var clips = SingleClip(144000, 320000);

        var first = ExportPlanBuilder.Build(TestMedia.Real, clips, SourceFileName, OutputDirectory, Array.Empty<string>(), createdAt);
        var second = ExportPlanBuilder.Build(TestMedia.Real, clips, SourceFileName, OutputDirectory, Array.Empty<string>(), createdAt);
        var changed = ExportPlanBuilder.Build(TestMedia.Real, SingleClip(144000, 320000, revision: 8), SourceFileName, OutputDirectory, Array.Empty<string>(), createdAt);

        Assert.Equal(first.PlanId, second.PlanId);
        Assert.NotEqual(first.PlanId, changed.PlanId);
    }

    [Fact]
    public void 保存名は元の名前と並び順の番号から作る()
    {
        var plan = Build(TestMedia.Real, SingleClip(144000, 320000));

        Assert.Equal("Replay 2026-11-07 15-13-25_clip01.mp4", plan.Clips[0].OutputFileName);
        Assert.Equal("clip01", plan.Clips[0].DisplayName);
    }

    [Fact]
    public void 名前付きクリップは名前を保存名と表示名に使う()
    {
        var plan = Build(TestMedia.Real, SingleClip(144000, 320000, name: "シーンA"));

        Assert.Equal("Replay 2026-11-07 15-13-25_シーンA.mp4", plan.Clips[0].OutputFileName);
        Assert.Equal("シーンA", plan.Clips[0].DisplayName);
    }

    [Fact]
    public void 既存名と衝突する場合は連番を付ける()
    {
        var plan = Build(
            TestMedia.Real,
            SingleClip(144000, 320000),
            existingNames: new[] { "Replay 2026-11-07 15-13-25_clip01.mp4" });

        Assert.Equal("Replay 2026-11-07 15-13-25_clip01_2.mp4", plan.Clips[0].OutputFileName);
    }

    [Fact]
    public void 同じ計画の中で保存名が重ならない()
    {
        var timeBase = TestMedia.VideoTimeBase;
        var first = new CutRange(Guid.NewGuid(), "同じ名前", null, null, 0, 16000, timeBase);
        var second = new CutRange(Guid.NewGuid(), "同じ名前", null, null, 16000, 32000, timeBase);
        var clips = new ClipSet(new[] { first, second }, null, 1);

        var plan = Build(TestMedia.Small(), clips);

        Assert.Equal(2, plan.Clips.Count);
        Assert.NotEqual(plan.Clips[0].OutputFileName, plan.Clips[1].OutputFileName);
        Assert.Equal("Replay 2026-11-07 15-13-25_同じ名前.mp4", plan.Clips[0].OutputFileName);
        Assert.Equal("Replay 2026-11-07 15-13-25_同じ名前_2.mp4", plan.Clips[1].OutputFileName);
    }

    [Fact]
    public void 並び順で番号を振り直す()
    {
        var timeBase = TestMedia.VideoTimeBase;
        var late = new CutRange(Guid.NewGuid(), null, null, null, 48000, 64000, timeBase);
        var early = new CutRange(Guid.NewGuid(), null, null, null, 0, 16000, timeBase);
        var clips = new ClipSet(new[] { late, early }, null, 1);

        var plan = Build(TestMedia.Small(), clips);

        Assert.Equal(2, plan.Clips.Count);
        Assert.Equal(early.Id, plan.Clips[0].RangeId);
        Assert.Equal(1, plan.Clips[0].OrdinalInList);
        Assert.Equal("Replay 2026-11-07 15-13-25_clip01.mp4", plan.Clips[0].OutputFileName);
        Assert.Equal(late.Id, plan.Clips[1].RangeId);
        Assert.Equal(2, plan.Clips[1].OrdinalInList);
        Assert.Equal("Replay 2026-11-07 15-13-25_clip02.mp4", plan.Clips[1].OutputFileName);
    }

    [Fact]
    public void 未完成と空のクリップは計画に含めない()
    {
        var timeBase = TestMedia.VideoTimeBase;
        var complete = new CutRange(Guid.NewGuid(), null, null, null, 0, 16000, timeBase);
        var incomplete = new CutRange(Guid.NewGuid(), null, null, null, 32000, null, timeBase);
        var empty = new CutRange(Guid.NewGuid(), null, null, null, 64000, 64000, timeBase);
        var clips = new ClipSet(new[] { complete, incomplete, empty }, null, 3);

        var plan = Build(TestMedia.Small(), clips);

        var clip = Assert.Single(plan.Clips);
        Assert.Equal(complete.Id, clip.RangeId);
        Assert.Equal(1, clip.OrdinalInList);
    }

    [Fact]
    public void 安全境界の外にあるクリップは計画に含めない()
    {
        var timeBase = TestMedia.VideoTimeBase;
        // Small の境界は 0,16000,32000,48000,64000,80000。
        var offBoundary = new CutRange(Guid.NewGuid(), null, null, null, 1000, 17000, timeBase);
        var onBoundary = new CutRange(Guid.NewGuid(), null, null, null, 16000, 32000, timeBase);
        var clips = new ClipSet(new[] { offBoundary, onBoundary }, null, 2);

        var plan = Build(TestMedia.Small(), clips);

        var clip = Assert.Single(plan.Clips);
        Assert.Equal(onBoundary.Id, clip.RangeId);
    }

    [Fact]
    public void 終了が映像終端のクリップは計画に含める()
    {
        var index = TestMedia.Small();
        var timeBase = index.Video.TimeBase;
        // 映像終端（83200）は境界集合に無いが終端として保存できる。
        var clip = new CutRange(Guid.NewGuid(), null, null, null, 80000, 83200, timeBase);
        var clips = new ClipSet(new[] { clip }, null, 1);

        var plan = Build(index, clips);

        Assert.Single(plan.Clips);
    }

    [Fact]
    public void 計画の区間は実際に保存するパケット列の端点になる()
    {
        var index = TestMedia.Small();
        var timeBase = index.Video.TimeBase;
        var clip = new CutRange(Guid.NewGuid(), null, null, null, 16000, 32000, timeBase);
        var clips = new ClipSet(new[] { clip }, null, 1);

        var plan = Build(index, clips);

        var planned = Assert.Single(plan.Clips);
        // 宣言した境界と、保存する連続パケット列の端点は一致する（表示範囲＝保存範囲）。
        Assert.Equal(planned.Video.FirstPts, planned.VideoInPts);
        Assert.Equal(planned.Video.LastEndPts, planned.VideoOutPtsExclusive);
        Assert.Equal(16000, planned.VideoInPts);
        Assert.Equal(32000, planned.VideoOutPtsExclusive);
    }

    [Fact]
    public void 完全に重複したクリップは計画に含めない()
    {
        var timeBase = TestMedia.VideoTimeBase;
        var first = new CutRange(Guid.NewGuid(), null, null, null, 16000, 32000, timeBase);
        var duplicate = new CutRange(Guid.NewGuid(), null, null, null, 16000, 32000, timeBase);
        var clips = new ClipSet(new[] { first, duplicate }, null, 2);

        var plan = Build(TestMedia.Small(), clips);

        var planned = Assert.Single(plan.Clips);
        Assert.Equal(first.Id, planned.RangeId);
    }

    [Fact]
    public void 保存対象になるクリップだけを列挙する()
    {
        var index = TestMedia.Small();
        var planner = new CutPlanner(index);
        var timeBase = index.Video.TimeBase;
        var good = new CutRange(Guid.NewGuid(), null, null, null, 16000, 32000, timeBase);
        var offBoundary = new CutRange(Guid.NewGuid(), null, null, null, 1000, 32000, timeBase);
        var incomplete = new CutRange(Guid.NewGuid(), null, null, null, 32000, null, timeBase);
        var empty = new CutRange(Guid.NewGuid(), null, null, null, 48000, 48000, timeBase);
        var duplicate = new CutRange(Guid.NewGuid(), null, null, null, 16000, 32000, timeBase);
        var clips = new ClipSet(new[] { good, offBoundary, incomplete, empty, duplicate }, null, 5);

        var exportable = ExportableClipSelector.Select(planner, clips);

        Assert.Equal(good.Id, Assert.Single(exportable).Id);
    }

    [Fact]
    public void 保存を妨げるクリップを指摘する()
    {
        var index = TestMedia.Small();
        var planner = new CutPlanner(index);
        var timeBase = index.Video.TimeBase;
        var good = new CutRange(Guid.NewGuid(), null, null, null, 16000, 32000, timeBase);
        var offBoundary = new CutRange(Guid.NewGuid(), null, null, null, 1000, 32000, timeBase);
        var incomplete = new CutRange(Guid.NewGuid(), null, null, null, 32000, null, timeBase);
        var duplicate = new CutRange(Guid.NewGuid(), null, null, null, 16000, 32000, timeBase);
        var clips = new ClipSet(new[] { good, offBoundary, incomplete, duplicate }, null, 4);

        var issues = ExportableClipSelector.BlockingIssues(planner, clips);

        Assert.Equal(2, issues.Count);
        Assert.Contains(issues, issue => issue.Code == EditNotificationCode.RangeOffBoundary && issue.ClipId == offBoundary.Id);
        Assert.Contains(issues, issue => issue.Code == EditNotificationCode.RangeFullyDuplicate && issue.ClipId == duplicate.Id);
        // 未完成は「除外してよい」ので保存を妨げない。
        Assert.DoesNotContain(issues, issue => issue.ClipId == incomplete.Id);
    }

    [Fact]
    public void 複数の音声トラックをすべて保持する()
    {
        var index = TestMedia.Small(audioTrackCount: 2);
        var timeBase = index.Video.TimeBase;
        var clip = new CutRange(Guid.NewGuid(), null, null, null, 16000, 32000, timeBase);

        var plan = Build(index, new ClipSet(new[] { clip }, null, 1));

        var audio = plan.Clips[0].Audio;
        Assert.Equal(2, audio.Count);
        Assert.Equal(new[] { 1, 2 }, audio.Select(a => a.StreamIndex).ToArray());
        Assert.Equal(48, audio[0].FirstOrdinal);
        Assert.Equal(47, audio[0].PrimingOrdinal);
        Assert.Equal(47, audio[1].PrimingOrdinal);
        Assert.Equal(audio[0].FirstOrdinal, audio[1].FirstOrdinal);
    }

    [Fact]
    public void 音声区間と重なる完全なアクセスユニットを保持する()
    {
        var index = TestMedia.Small();
        var timeBase = index.Video.TimeBase;
        var clip = new CutRange(Guid.NewGuid(), null, null, null, 16000, 32000, timeBase);

        var plan = Build(index, new ClipSet(new[] { clip }, null, 1));

        var audio = Assert.Single(plan.Clips[0].Audio);
        // 映像 16000..32000 tick は音声 50000..100000 サンプル。50000 に重なる unit 48 から、
        // 100000 より前に始まる unit 97 まで。
        Assert.Equal(48, audio.FirstOrdinal);
        Assert.Equal(50, audio.Count);
        Assert.Equal(49152, audio.FirstPts);
        Assert.Equal(100352, audio.LastEndPts);
        Assert.Equal(47, audio.PrimingOrdinal);
        Assert.Equal(48128, audio.PrimingPts);
    }

    [Fact]
    public void 分子が1でないtime_baseでも音声区間を正しく選ぶ()
    {
        // 映像 1001/30000（分子!=1）・音声 1/48000。交差乗算で分子を落とすと音声が壊れる。
        var videoTimeBase = new ClipTrim.Core.Time.TimeBase(1001, 30000);
        var audioTimeBase = new ClipTrim.Core.Time.TimeBase(1, 48000);
        var index = TestMedia.WithTimeBases(videoTimeBase, audioTimeBase);
        var clip = new CutRange(Guid.NewGuid(), null, null, null, 30, 60, videoTimeBase);

        var plan = Build(index, new ClipSet(new[] { clip }, null, 1));

        // 期待値は秒で独立に計算する（映像 30..60 tick = 1.001..2.002 秒）。
        var startSeconds = 30.0 * 1001.0 / 30000.0;
        var endSeconds = 60.0 * 1001.0 / 30000.0;
        var audioTrack = index.AudioTracks[0];
        var expectedFirst = -1;
        var expectedLast = -1;
        for (var i = 0; i < audioTrack.Packets.Count; i++)
        {
            var packet = audioTrack.Packets[i];
            var seconds = packet.Pts / 48000.0;
            var end = (packet.Pts + packet.Duration) / 48000.0;
            if (expectedFirst < 0 && end > startSeconds) expectedFirst = i;
            if (seconds < endSeconds) expectedLast = i;
        }

        Assert.True(expectedFirst >= 0 && expectedLast >= expectedFirst);
        var audio = Assert.Single(plan.Clips[0].Audio);
        Assert.Equal(expectedFirst, audio.FirstOrdinal);
        Assert.Equal(expectedLast - expectedFirst + 1, audio.Count);
        Assert.Equal(expectedFirst - 1, audio.PrimingOrdinal);

        // 固定値でも締める（交差乗算の分子を落とすと first=0 / count=1 になる）。
        Assert.Equal(46, audio.FirstOrdinal);
        Assert.Equal(48, audio.Count);
    }

    [Fact]
    public void 分子が1でないtime_baseでも映像の選択は変わらない()
    {
        var videoTimeBase = new ClipTrim.Core.Time.TimeBase(1001, 30000);
        var index = TestMedia.WithTimeBases(videoTimeBase, new ClipTrim.Core.Time.TimeBase(1, 48000));
        var clip = new CutRange(Guid.NewGuid(), null, null, null, 30, 60, videoTimeBase);

        var plan = Build(index, new ClipSet(new[] { clip }, null, 1));

        var selection = plan.Clips[0].Video;
        Assert.Equal(30, selection.FirstOrdinal);
        Assert.Equal(30, selection.Count);
        Assert.Equal(30, selection.FirstPts);
        Assert.Equal(60, selection.LastEndPts);
    }

    private static ExportPlan Build(
        PacketIndex index,
        ClipSet clips,
        IReadOnlyCollection<string>? existingNames = null,
        ExportPlanOptions? options = null) =>
        ExportPlanBuilder.Build(
            index,
            clips,
            SourceFileName,
            OutputDirectory,
            existingNames ?? Array.Empty<string>(),
            DateTimeOffset.UnixEpoch,
            options);

    private static ClipSet SingleClip(long startPts, long endPts, string? name = null, int revision = 7)
    {
        var clip = new CutRange(Guid.NewGuid(), name, null, null, startPts, endPts, TestMedia.VideoTimeBase);
        return new ClipSet(new[] { clip }, clip.Id, revision);
    }
}
