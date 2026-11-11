using System.Globalization;
using System.Numerics;

namespace ClipTrim.Core.Time;

/// <summary>
/// 有理数の時刻基準。1 tick = Numerator / Denominator 秒。
/// 本素材では映像 1/15360、音声 1/48000 を使う（technical-spec §6）。
/// </summary>
public readonly struct TimeBase : IEquatable<TimeBase>, IComparable<TimeBase>
{
    public TimeBase(long numerator, long denominator)
    {
        if (numerator <= 0) throw new ArgumentOutOfRangeException(nameof(numerator), numerator, "numerator must be positive");
        if (denominator <= 0) throw new ArgumentOutOfRangeException(nameof(denominator), denominator, "denominator must be positive");
        Numerator = numerator;
        Denominator = denominator;
    }

    public long Numerator { get; }

    public long Denominator { get; }

    public static readonly TimeBase Seconds = new(1, 1);

    /// <summary>秒へ変換する。表示用途のみ。境界判定に使わない。</summary>
    public double ToSeconds(long ticks) => (double)ticks * Numerator / Denominator;

    /// <summary>秒から tick へ丸める。表示・入力補助のみ。正確な対応は <see cref="MediaMath.Rescale"/> を使う。</summary>
    public long FromSeconds(double seconds) => (long)Math.Round(seconds * Denominator / Numerator, MidpointRounding.AwayFromZero);

    public bool Equals(TimeBase other) =>
        (Int128)Numerator * other.Denominator == (Int128)other.Numerator * Denominator;

    public override bool Equals(object? obj) => obj is TimeBase other && Equals(other);

    public override int GetHashCode() => HashCode.Combine(Normalize(Numerator, Denominator));

    public int CompareTo(TimeBase other) =>
        ((Int128)Numerator * other.Denominator).CompareTo((Int128)other.Numerator * Denominator);

    public static bool operator ==(TimeBase left, TimeBase right) => left.Equals(right);

    public static bool operator !=(TimeBase left, TimeBase right) => !left.Equals(right);

    private static (long, long) Normalize(long a, long b)
    {
        var g = MediaMath.Gcd(Math.Abs(a), Math.Abs(b));
        return g == 0 ? (a, b) : (a / g, b / g);
    }

    public override string ToString() => $"{Numerator}/{Denominator}";
}

/// <summary>time_base 上の整数時刻。浮動小数点は使わない（technical-spec §4）。</summary>
public readonly struct MediaTime : IEquatable<MediaTime>, IComparable<MediaTime>
{
    public MediaTime(long ticks, TimeBase timeBase)
    {
        Ticks = ticks;
        TimeBase = timeBase;
    }

    public long Ticks { get; }

    public TimeBase TimeBase { get; }

    public double Seconds => TimeBase.ToSeconds(Ticks);

    public MediaTime Convert(TimeBase target) => TimeBase == target ? this : new MediaTime(MediaMath.Rescale(Ticks, TimeBase, target), target);

    /// <summary>共通基準へ移す。映像・音声を別々に0へ詰めない（technical-spec §6）。</summary>
    public MediaTime ShiftBy(long deltaTicks) => new(checked(Ticks + deltaTicks), TimeBase);

    public int CompareTo(MediaTime other) => CompareRational(other);

    public bool Equals(MediaTime other) => CompareRational(other) == 0;

    public override bool Equals(object? obj) => obj is MediaTime other && Equals(other);

    public override int GetHashCode()
    {
        // 秒へ丸めず、有理数として約分した値でハッシュする（等価判定と一致させる）。
        var numerator = (BigInteger)Ticks * TimeBase.Numerator;
        var denominator = (BigInteger)TimeBase.Denominator;
        var gcd = (BigInteger)BigInteger.GreatestCommonDivisor(numerator < 0 ? -numerator : numerator, denominator);
        if (gcd > 0)
        {
            numerator /= gcd;
            denominator /= gcd;
        }

        return HashCode.Combine(numerator, denominator);
    }

    public static bool operator ==(MediaTime left, MediaTime right) => left.Equals(right);

    public static bool operator !=(MediaTime left, MediaTime right) => !left.Equals(right);

    public static bool operator <(MediaTime left, MediaTime right) => left.CompareTo(right) < 0;

    public static bool operator >(MediaTime left, MediaTime right) => left.CompareTo(right) > 0;

    public static bool operator <=(MediaTime left, MediaTime right) => left.CompareTo(right) <= 0;

    public static bool operator >=(MediaTime left, MediaTime right) => left.CompareTo(right) >= 0;

    public static MediaTime operator -(MediaTime left, MediaTime right)
    {
        var r = right.Convert(left.TimeBase);
        return new MediaTime(checked(left.Ticks - r.Ticks), left.TimeBase);
    }

    public override string ToString() => $"{Ticks} ({TimeBase})";

    /// <summary>
    /// 2つの時刻を有理数として比べる。丸めず、非対称でも推移律も崩れない。
    /// </summary>
    /// <remarks>
    /// 自分側の time_base へ丸めてから比べる実装は、方向によって結果が変わる
    /// （1.5 秒と 1.0 秒が等しいと判定される）。時刻の対応付けは厳密に比較する。
    /// </remarks>
    private int CompareRational(MediaTime other)
    {
        var left = (BigInteger)Ticks * TimeBase.Numerator * other.TimeBase.Denominator;
        var right = (BigInteger)other.Ticks * other.TimeBase.Numerator * TimeBase.Denominator;
        return left.CompareTo(right);
    }
}

public static class MediaMath
{
    /// <summary>整数 tick を別の time_base へ移す。BigInteger で中間演算し、範囲外は OverflowException。</summary>
    public static long Rescale(long value, TimeBase from, TimeBase to)
    {
        if (value == 0) return 0;
        if (from == to) return value;
        var numerator = (BigInteger)value * to.Denominator * from.Numerator;
        var denominator = (BigInteger)from.Denominator * to.Numerator;
        var result = numerator / denominator;
        var remainder = numerator % denominator;
        // 端数は切り捨てず、四捨五入ではなく床で扱うかは呼び出し側の意図で変わる。
        // 時刻の対応付けでは床（負方向へ丸め）が安全なので、床で返す。
        if (remainder < 0) result -= 1;
        if (result < long.MinValue || result > long.MaxValue)
            throw new OverflowException($"rescale overflow: {value} ({from}) -> ({to})");
        return (long)result;
    }

    public static long Gcd(long a, long b)
    {
        while (b != 0)
        {
            var t = a % b;
            a = b;
            b = t;
        }
        return Math.Abs(a);
    }

    public static long Lcm(long a, long b)
    {
        if (a == 0 || b == 0) return 0;
        if (a < 0 || b < 0) throw new ArgumentOutOfRangeException(
            nameof(a),
            $"lcm は正の値だけを受け付ける: {a}, {b}");
        var g = Gcd(a, b);
        var result = (BigInteger)a / g * b;
        if (result > long.MaxValue) throw new OverflowException("lcm overflow");
        return (long)result;
    }

    /// <summary>画面表示用 m:ss.mmm。丸めたミリ秒を境界判定に使わないこと。</summary>
    /// <remarks>
    /// 先にミリ秒へ丸めてから分・秒へ分解する。先に秒で分解すると、
    /// 59.9996 秒が「0:60.000」のように繰り上がらず表示される。
    /// </remarks>
    public static string FormatClock(double seconds)
    {
        if (double.IsNaN(seconds) || double.IsInfinity(seconds)) return "--:--.---";
        var negative = seconds < 0;
        var total = Math.Abs(seconds);
        // ミリ秒で丸める。秒の位で丸めると 59.9996 が 60.000 になり繰り上がらない。
        var totalMilliseconds = total >= MaximumClockSeconds
            ? MaximumClockMilliseconds
            : (long)Math.Round(total * 1000.0, MidpointRounding.AwayFromZero);
        var minutes = totalMilliseconds / 60_000;
        var restMilliseconds = totalMilliseconds % 60_000;
        var text = string.Format(
            CultureInfo.InvariantCulture,
            "{0}:{1:00}.{2:000}",
            minutes,
            restMilliseconds / 1000,
            restMilliseconds % 1000);
        return negative ? "-" + text : text;
    }

    /// <summary>表示する時刻の上限（分単位でも破綻しない範囲）。</summary>
    private const double MaximumClockSeconds = 359_999_999.0;

    private const long MaximumClockMilliseconds = 359_999_999_000L;

    public static string FormatClock(MediaTime time) => FormatClock(time.Seconds);
}