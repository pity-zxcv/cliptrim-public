using ClipTrim.Core.Learning;
using Xunit;

namespace ClipTrim.Core.Tests;

/// <summary>
/// 共通契約 <see cref="SegmentGrid"/> の試験（docs/auto-cut-learning-plan.md §1・§4.2）。
/// 学習のラベルはこのクラスの対応付けに乗るので、端の扱いを固定する。
/// </summary>
public sealed class SegmentGridTests
{
    private static SegmentGrid Grid() =>
        // 映像 0〜1000、境界 200 / 400 / 600。セグメントは [0,200) [200,400) [400,600) [600,1000) の 4 個。
        new(new long[] { 200, 400, 600 }, videoStartPts: 0, videoEndPts: 1000);

    [Fact]
    public void 区切りは先頭と終端を含む昇順になる()
    {
        var grid = Grid();

        Assert.Equal(new long[] { 0, 200, 400, 600, 1000 }, grid.Points);
        Assert.Equal(4, grid.Count);
        Assert.False(grid.IsEmpty);
    }

    [Fact]
    public void 順不同と重複の境界を受け付けても昇順に正規化する()
    {
        var grid = new SegmentGrid(new long[] { 600, 200, 400, 200 }, 0, 1000);

        Assert.Equal(new long[] { 0, 200, 400, 600, 1000 }, grid.Points);
    }

    [Fact]
    public void 映像の外の境界は捨てる()
    {
        // 先頭より前・終端以降の境界を混ぜても、区間長が負にならない。
        var grid = new SegmentGrid(new long[] { -50, 200, 1000, 1200 }, 0, 1000);

        Assert.Equal(new long[] { 0, 200, 1000 }, grid.Points);
        Assert.Equal(2, grid.Count);
    }

    [Fact]
    public void セグメントの開始と終了は隣り合う区切りになる()
    {
        var grid = Grid();

        Assert.Equal(0, grid.StartPts(0));
        Assert.Equal(200, grid.EndPtsExclusive(0));
        Assert.Equal(600, grid.StartPts(3));
        Assert.Equal(1000, grid.EndPtsExclusive(3));
        Assert.Equal(200, grid.LengthTicks(2));   // [400,600)
        Assert.Equal(400, grid.LengthTicks(3));   // [600,1000)
        Assert.Equal(200, grid.LengthTicks(0));   // [0,200)

        // 全区間の合計が映像の長さになる。
        Assert.Equal(1000, Enumerable.Range(0, grid.Count).Sum(grid.LengthTicks));
    }

    [Fact]
    public void 範囲外のセグメント番号は例外にする()
    {
        var grid = Grid();

        Assert.Throws<ArgumentOutOfRangeException>(() => grid.StartPts(-1));
        Assert.Throws<ArgumentOutOfRangeException>(() => grid.StartPts(4));
        Assert.Throws<ArgumentOutOfRangeException>(() => grid.EndPtsExclusive(4));
    }

    [Theory]
    [InlineData(0L, 0)]
    [InlineData(199L, 0)]
    [InlineData(200L, 1)]      // 境界そのものは次の区間の先頭
    [InlineData(399L, 1)]
    [InlineData(400L, 2)]
    [InlineData(999L, 3)]
    [InlineData(1000L, 4)]     // 映像終端は「どの区間にも入らない」
    [InlineData(-1L, 0)]
    public void 位置からセグメント番号を引ける(long pts, int expected)
    {
        // 端点は閉区間として扱う: [StartPts, EndPtsExclusive)。
        Assert.Equal(expected, Grid().IndexContaining(pts));
    }

    [Theory]
    [InlineData(0L, 0)]
    [InlineData(200L, 1)]
    [InlineData(400L, 2)]
    [InlineData(600L, 3)]
    [InlineData(1000L, 4)]
    [InlineData(250L, -1)]     // 区切りの上ではない
    [InlineData(1001L, -1)]
    public void 区切りの番号を引ける_区切りの上でなければマイナス1(long pts, int expected)
    {
        Assert.Equal(expected, Grid().PointIndex(pts));
    }

    [Fact]
    public void 保存範囲から残すマスクを作る()
    {
        var grid = Grid();

        // [200,600) を残した → セグメント 1 と 2 が残る。
        var mask = grid.BuildKeepMask(new[] { (200L, 600L) });

        Assert.Equal(new[] { false, true, true, false }, mask);
    }

    [Fact]
    public void 重なった保存範囲は和集合になる()
    {
        var grid = Grid();

        var mask = grid.BuildKeepMask(new[] { (0L, 400L), (200L, 600L) });

        // [0,400) ∪ [200,600) = [0,600) → セグメント 0,1,2。
        Assert.Equal(new[] { true, true, true, false }, mask);
    }

    [Fact]
    public void 逆転した範囲と空の範囲は無視する()
    {
        var grid = Grid();

        var mask = grid.BuildKeepMask(new[] { (600L, 200L), (400L, 400L) });

        Assert.All(mask, kept => Assert.False(kept));
    }

    [Fact]
    public void 映像全体を残すと全セグメントが立つ()
    {
        var mask = Grid().BuildKeepMask(new[] { (0L, 1000L) });

        Assert.All(mask, kept => Assert.True(kept));
    }

    [Fact]
    public void マスクから連続区間へ戻せる()
    {
        var grid = Grid();

        var runs = grid.RunsOf(new[] { true, true, false, true });

        Assert.Equal(new[] { (0L, 400L), (600L, 1000L) }, runs);
    }

    [Fact]
    public void マスクと範囲の往復で元に戻る()
    {
        var grid = Grid();
        var original = new[] { (200L, 400L), (600L, 1000L) };

        var runs = grid.RunsOf(grid.BuildKeepMask(original));

        Assert.Equal(original, runs);
    }

    [Fact]
    public void マスクの長さが合わなければ拒否する()
    {
        var grid = Grid();

        Assert.Throws<ArgumentException>(() => grid.RunsOf(new[] { true, false }));
    }

    [Fact]
    public void 空の映像はセグメント0個として扱う()
    {
        var grid = new SegmentGrid(new long[] { 200 }, 0, 0);

        Assert.True(grid.IsEmpty);
        Assert.Equal(0, grid.Count);
        Assert.Empty(grid.RunsOf(Array.Empty<bool>()));
        Assert.Empty(grid.BuildKeepMask(new[] { (0L, 0L) }));
    }
}
