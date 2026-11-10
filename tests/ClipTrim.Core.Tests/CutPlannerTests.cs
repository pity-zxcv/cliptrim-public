using ClipTrim.Core;
using Xunit;
using ClipTrim.Core.Editing;
using ClipTrim.Core.Planning;
using ClipTrim.Core.Time;

namespace ClipTrim.Core.Tests;

/// <summary>technical-spec §6 の Sin/Sout と ui-spec §4.1 の吸着。</summary>
public sealed class CutPlannerTests
{
    private static CutPlanner RealPlanner() => new(TestMedia.Real);

    [Fact]
    public void 実素材の希望10_20秒は直前の安全境界9_375秒へ吸着する()
    {
        var planner = RealPlanner();

        Assert.Equal(156672, TestMedia.RequestedInPts);
        var snapped = planner.SnapStartPts(TestMedia.RequestedInPts);

        Assert.Equal(TestMedia.ExpectedStartPts, snapped);
        Assert.Equal(9.375, VideoSeconds(snapped), 12);
    }

    [Fact]
    public void 実素材の希望20_10秒は直後の安全境界20_833333秒へ吸着する()
    {
        var planner = RealPlanner();

        var snapped = planner.SnapEndPts(TestMedia.RequestedOutPts, TestMedia.FrameDuration);

        Assert.Equal(TestMedia.ExpectedEndPts, snapped);
        Assert.Equal(20.833333333, VideoSeconds(snapped), 9);
    }

    [Fact]
    public void 実素材の10_20から20_10秒は2750フレームになる()
    {
        var planner = RealPlanner();

        var start = planner.SnapStartPts(TestMedia.RequestedInPts);
        var end = planner.SnapEndPts(TestMedia.RequestedOutPts, TestMedia.FrameDuration);

        Assert.Equal(TestMedia.ExpectedFrameCount, planner.CountFrames(start, end));
        // 2750 / 240 秒 = 11.458333...
        Assert.Equal(11.458333333, VideoSeconds(end - start), 9);
    }

    [Theory]
    [InlineData(0, 0)]
    [InlineData(64, 0)]
    [InlineData(144000, 144000)]
    [InlineData(144001, 144000)]
    [InlineData(159936, 144000)]
    [InlineData(160000, 160000)]
    [InlineData(2736000, 2736000)]
    [InlineData(2750400, 2736000)]
    public void 開始は表示位置以下の最大の安全境界へ吸着する(long displayPts, long expected)
    {
        Assert.Equal(expected, RealPlanner().SnapStartPts(displayPts));
    }

    [Theory]
    [InlineData(0, 16000)]              // 0 + 64 以上で最も近い境界
    [InlineData(144000, 160000)]        // 境界ちょうどから開始しても、そのフレームを含むため次
    [InlineData(159936, 160000)]        // ちょうど境界に一致するのでそのまま
    [InlineData(159935, 160000)]
    [InlineData(308736, 320000)]
    [InlineData(2750400, 2750464)]      // 最後のフレームは映像終端で終わる
    [InlineData(2750464, 2750464)]      // 映像終端より後は映像終端で頭打ち
    public void 終了は表示位置プラスduration以上の最小の境界か映像終端へ吸着する(long displayPts, long expected)
    {
        Assert.Equal(expected, RealPlanner().SnapEndPts(displayPts, TestMedia.FrameDuration));
    }

    [Fact]
    public void 終了の負のdurationは0として扱う()
    {
        var planner = RealPlanner();
        Assert.Equal(160000, planner.SnapEndPts(159000, -64));
        Assert.Equal(160000, planner.SnapEndPts(159000, 0));
    }

    [Fact]
    public void 負の表示位置でも壊れない()
    {
        var planner = RealPlanner();
        Assert.Equal(0, planner.SnapStartPts(-1000));
        Assert.Equal(0, planner.SnapEndPts(-1000, TestMedia.FrameDuration));
        Assert.Null(planner.PreviousBoundary(-1000));
        Assert.Equal(0, planner.NextBoundary(-1000));
    }

    [Fact]
    public void 前の境界は現在位置より厳密に前を返す()
    {
        var planner = RealPlanner();

        Assert.Equal(128000, planner.PreviousBoundary(144000));
        Assert.Equal(144000, planner.PreviousBoundary(150000));
        Assert.Null(planner.PreviousBoundary(0));
    }

    [Fact]
    public void 次の境界は現在位置より厳密に後を返し終端も候補になる()
    {
        var planner = RealPlanner();

        Assert.Equal(160000, planner.NextBoundary(144000));
        Assert.Equal(160000, planner.NextBoundary(144001));
        Assert.Equal(planner.VideoEndPts, planner.NextBoundary(2736000));
        Assert.Null(planner.NextBoundary(planner.VideoEndPts));
    }

    [Fact]
    public void 境界が1つも無くても壊れない()
    {
        var planner = new CutPlanner(TestMedia.WithoutBoundaries());

        Assert.Equal(0, planner.SnapStartPts(0));
        Assert.Equal(0, planner.SnapStartPts(1000));
        Assert.Equal(planner.VideoEndPts, planner.SnapEndPts(1000, TestMedia.FrameDuration));
        Assert.Null(planner.PreviousBoundary(1000));
        Assert.Equal(planner.VideoEndPts, planner.NextBoundary(1000));
        Assert.Equal(1300, planner.CountFrames(0, planner.VideoEndPts));
    }

    [Fact]
    public void 境界が1つだけでも壊れない()
    {
        var index = TestMedia.Create(new long[] { 0 }, 1300);
        var planner = new CutPlanner(index);

        Assert.Equal(0, planner.SnapStartPts(0));
        Assert.Equal(0, planner.SnapStartPts(50000));
        Assert.Equal(planner.VideoEndPts, planner.SnapEndPts(0, TestMedia.FrameDuration));
        Assert.Null(planner.PreviousBoundary(0));
        Assert.Equal(planner.VideoEndPts, planner.NextBoundary(0));
    }

    [Fact]
    public void フレーム数は空と逆転で0になる()
    {
        var planner = RealPlanner();

        Assert.Equal(0, planner.CountFrames(16000, 16000));
        Assert.Equal(0, planner.CountFrames(32000, 16000));
        Assert.Equal(0, planner.CountFrames(planner.VideoEndPts, planner.VideoEndPts + 64));
        Assert.Equal(250, planner.CountFrames(144000, 160000));
    }

    [Fact]
    public void 加算がoverflowする入力を検出する()
    {
        var planner = RealPlanner();
        Assert.Throws<OverflowException>(() => planner.SnapEndPts(long.MaxValue, 64));
    }

    [Fact]
    public void Normalizeは実効値を境界へ揃え未設定はそのまま残す()
    {
        var planner = RealPlanner();
        var incomplete = new CutRange(Guid.NewGuid(), null, null, null, null, null, planner.VideoTimeBase);

        var normalizedIncomplete = planner.Normalize(incomplete);
        Assert.Null(normalizedIncomplete.StartPts);
        Assert.Null(normalizedIncomplete.EndPts);

        var clip = new CutRange(Guid.NewGuid(), "a", 156672, 308736, 150000, 300000, planner.VideoTimeBase);
        var normalized = planner.Normalize(clip);
        Assert.Equal(144000, normalized.StartPts);
        Assert.Equal(304000, normalized.EndPts);   // 300000 は境界ではないので直後の 19*16000
        Assert.Equal(156672, normalized.RequestedInPts);

        var atEnd = new CutRange(Guid.NewGuid(), null, null, null, 144000, 999999999, planner.VideoTimeBase);
        Assert.Equal(planner.VideoEndPts, planner.Normalize(atEnd).EndPts);
    }

    [Fact]
    public void 開始の移動候補は動画先頭も含む()
    {
        var planner = RealPlanner();

        Assert.Equal(128000, planner.PreviousStartCandidate(144000));
        Assert.Equal(160000, planner.NextStartCandidate(144000));

        var noBoundaryAtZero = new CutPlanner(TestMedia.Create(new long[] { 16000, 32000 }, 1300));
        Assert.Equal(0, noBoundaryAtZero.PreviousStartCandidate(16000));
        Assert.Null(noBoundaryAtZero.PreviousStartCandidate(0));
    }

    [Fact]
    public void 終了の移動候補は映像終端も含む()
    {
        var planner = RealPlanner();

        Assert.Equal(144000, planner.PreviousEndCandidate(160000));
        Assert.Equal(planner.VideoEndPts, planner.NextEndCandidate(2736000));
        Assert.Null(planner.NextEndCandidate(planner.VideoEndPts));

        var small = new CutPlanner(TestMedia.Small());
        Assert.Equal(83200, small.NextEndCandidate(80000));    // 最後の境界の次は映像終端
        Assert.Equal(80000, small.PreviousEndCandidate(83200)); // 映像終端の1つ前は最後の境界
        Assert.Null(small.PreviousEndCandidate(0));
    }

    private static double VideoSeconds(long ticks) => TestMedia.VideoTimeBase.ToSeconds(ticks);
}
