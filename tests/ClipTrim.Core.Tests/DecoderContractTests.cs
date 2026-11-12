using ClipTrim.Core.Learning;
using ClipTrim.Core.Learning.Models;
using Xunit;

namespace ClipTrim.Core.Tests;

/// <summary>
/// 復号のパラメーター変換と層 A の列の契約（docs/auto-cut-learning-plan.md §5.4）。
/// </summary>
/// <remarks>
/// どちらも「単位と符号を取り違えると、ビルドも試験も通ったまま提案だけが壊れる」箇所なので、
/// 回帰として固定する。
/// </remarks>
public sealed class DecoderContractTests
{
    private static SegmentGrid Grid() =>
        new(new long[] { 16000, 32000, 48000 }, videoStartPts: 0, videoEndPts: 64000);

    [Fact]
    public void 隙間の長さは秒で数える()
    {
        // セグメント 3 個（各 16000 tick）。tick のまま数えると 16000 倍に膨らむので、
        // わずかな隙間でも「しきい値より長い」と判定されて全部つながってしまう。
        var grid = Grid();
        var mask = new[] { true, false, true };
        var probabilities = new[] { 0.9, 0.1, 0.9 };

        // 秒/tick = 1/15360 なので 1 セグメントは約 1.0417 秒。
        var parameters = DecoderParameters.Default with { MergeGapSeconds = 1.5 };
        var runs = RangeDecoder.PostProcess(grid, mask, probabilities, parameters, secondsPerTick: 1.0 / 15360.0);

        // 隙間は 1.0417 秒 < 1.5 秒なので結合される。
        Assert.Single(runs);
        Assert.Equal(0, runs[0].StartSegment);
        Assert.Equal(2, runs[0].EndSegment);
    }

    [Fact]
    public void しきい値より長い隙間は結合しない()
    {
        var grid = Grid();
        var mask = new[] { true, false, true };
        var probabilities = new[] { 0.9, 0.1, 0.9 };

        // しきい値を 0.5 秒にすると、1.0417 秒の隙間は残る。
        var parameters = DecoderParameters.Default with { MergeGapSeconds = 0.5 };
        var runs = RangeDecoder.PostProcess(grid, mask, probabilities, parameters, secondsPerTick: 1.0 / 15360.0);

        Assert.Equal(2, runs.Count);
    }

    [Fact]
    public void 最短長は秒で判定する()
    {
        var grid = Grid();
        var mask = new[] { true, false, true, true, true };
        var probabilities = new[] { 0.9, 0.1, 0.9, 0.9, 0.9 };

        // 1 セグメントは約 1.0417 秒。最短 3 秒なら 3 セグメント以上が残る。
        var parameters = DecoderParameters.Default with { MinimumLengthSeconds = 3.0 };
        var runs = RangeDecoder.PostProcess(grid, mask, probabilities, parameters, secondsPerTick: 1.0 / 15360.0);

        Assert.Single(runs);
        Assert.Equal(2, runs[0].StartSegment);
        Assert.Equal(4, runs[0].EndSegment);
    }

    [Fact]
    public void 層Aの列は対数オッズへ変換する()
    {
        // 確率のまま渡すと 0〜1 に張り付き、層 B の係数が層 A を上書きできない。
        var probabilities = new[] { 0.5, 0.9, 0.1 };

        var logOdds = PositionPrior.ToLogOdds(probabilities);

        Assert.Equal(0.0, logOdds[0], 6);
        Assert.True(logOdds[1] > 2.0, "0.9 は正の対数オッズ: " + logOdds[1]);
        Assert.True(logOdds[2] < -2.0, "0.1 は負の対数オッズ: " + logOdds[2]);

        // 0 と 1 は log(0) を作らないよう内側へ丸める。
        var edges = PositionPrior.ToLogOdds(new[] { 0.0, 1.0 });
        Assert.True(double.IsFinite(edges[0]) && edges[0] < 0);
        Assert.True(double.IsFinite(edges[1]) && edges[1] > 0);
    }
}
