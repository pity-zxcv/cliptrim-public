using ClipTrim.Core.Time;
using Xunit;

namespace ClipTrim.Core.Tests;

/// <summary>時刻の表示と有理数比較（technical-spec §4・§6）。</summary>
public sealed class MediaTimeTests
{
    [Theory]
    [InlineData(0.0, "0:00.000")]
    [InlineData(1.5, "0:01.500")]
    [InlineData(9.375, "0:09.375")]
    [InlineData(59.9996, "1:00.000")]
    [InlineData(60.0, "1:00.000")]
    [InlineData(3599.9999, "60:00.000")]
    [InlineData(-9.375, "-0:09.375")]
    public void FormatClock_分境界で繰り上がる(double seconds, string expected)
    {
        Assert.Equal(expected, MediaMath.FormatClock(seconds));
    }

    [Fact]
    public void FormatClock_不定値は記号で返す()
    {
        Assert.Equal("--:--.---", MediaMath.FormatClock(double.NaN));
        Assert.Equal("--:--.---", MediaMath.FormatClock(double.PositiveInfinity));
        Assert.Equal("--:--.---", MediaMath.FormatClock(double.NegativeInfinity));
    }

    [Fact]
    public void TimeBase_等価判定と比較が食い違わない()
    {
        var a = new TimeBase(1L << 62, 1L << 62);
        var b = new TimeBase(long.MaxValue, 3);

        Assert.Equal(a.Equals(b), a.CompareTo(b) == 0);
        Assert.Equal(a.GetHashCode() == b.GetHashCode(), a.Equals(b));
    }

    [Fact]
    public void MediaTime_等価判定は対称で推移する()
    {
        var half = new MediaTime(3, new TimeBase(1, 2));   // 1.5 秒
        var one = new MediaTime(1, new TimeBase(1, 1));    // 1.0 秒

        // 丸めずに比べるので 1.5 秒と 1.0 秒は等しくない（以前は等しいと判定された）。
        Assert.False(half.Equals(one));
        Assert.False(one.Equals(half));
        Assert.True(one.Equals(one));
        Assert.Equal(0, half.CompareTo(new MediaTime(3, new TimeBase(1, 2))));
        Assert.True(half.CompareTo(one) > 0);
        Assert.True(one.CompareTo(half) < 0);
    }

    [Fact]
    public void MediaTime_同じ時刻はtime_baseが違っても等しい()
    {
        var a = new MediaTime(1000, new TimeBase(1, 1000));   // 1 秒
        var b = new MediaTime(48000, new TimeBase(1, 48000)); // 1 秒

        Assert.True(a.Equals(b));
        Assert.True(b.Equals(a));
        Assert.Equal(0, a.CompareTo(b));
        Assert.Equal(a.GetHashCode(), b.GetHashCode());
    }

    [Fact]
    public void Lcm_負値は受け付けない()
    {
        Assert.Throws<ArgumentOutOfRangeException>(() => MediaMath.Lcm(-3, 6));
        Assert.Throws<ArgumentOutOfRangeException>(() => MediaMath.Lcm(3, -6));
        Assert.Equal(6, MediaMath.Lcm(2, 3));
    }
}
