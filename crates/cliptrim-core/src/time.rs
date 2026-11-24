//! 有理数の時刻基準と time_base 上の整数時刻（C# `ClipTrim.Core.Time`）。
//! 浮動小数点は使わない（technical-spec §4）。本素材では映像 1/15360、音声 1/48000。

use std::cmp::Ordering;
use std::fmt;

use num_bigint::BigInt;
use num_integer::Integer;
use num_traits::ToPrimitive;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::error::ClipTrimError;

/// 有理数の時刻基準。1 tick = numerator / denominator 秒。
///
/// serde は C# の `PlanFile.FormatTimeBase` と同じ `"num/den"` 文字列。
// Hash を導出しない: PartialEq は有理数比較（1/2 == 2/4）なので
// フィールドの素直なハッシュは Eq/Hash の契約を破る。
#[derive(Debug, Clone, Copy)]
pub struct TimeBase {
    numerator: i64,
    denominator: i64,
}

impl TimeBase {
    /// 秒そのものの基準。
    pub const SECONDS: TimeBase = TimeBase {
        numerator: 1,
        denominator: 1,
    };

    /// numerator・denominator は正の値だけを受け付ける。
    pub fn new(numerator: i64, denominator: i64) -> Result<Self, ClipTrimError> {
        if numerator <= 0 || denominator <= 0 {
            return Err(ClipTrimError::InvalidTimeBase {
                numerator,
                denominator,
            });
        }
        Ok(Self {
            numerator,
            denominator,
        })
    }

    /// 検査しない構築。正であることを呼び出し側が保証する。
    pub const fn new_unchecked(numerator: i64, denominator: i64) -> Self {
        Self {
            numerator,
            denominator,
        }
    }

    pub fn numerator(self) -> i64 {
        self.numerator
    }

    pub fn denominator(self) -> i64 {
        self.denominator
    }

    /// 秒へ変換する。表示用途のみ。境界判定に使わない。
    pub fn to_seconds(self, ticks: i64) -> f64 {
        ticks as f64 * self.numerator as f64 / self.denominator as f64
    }

    /// 秒から tick へ丸める。表示・入力補助のみ。正確な対応は [`rescale`] を使う。
    pub fn from_seconds(self, seconds: f64) -> i64 {
        (seconds * self.denominator as f64 / self.numerator as f64).round() as i64
    }
}

/// time_base の等価比較は有理数として行う（1/2 == 2/4）。中間演算は i128。
impl PartialEq for TimeBase {
    fn eq(&self, other: &Self) -> bool {
        (self.numerator as i128) * (other.denominator as i128)
            == (other.numerator as i128) * (self.denominator as i128)
    }
}
impl Eq for TimeBase {}

impl PartialOrd for TimeBase {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for TimeBase {
    fn cmp(&self, other: &Self) -> Ordering {
        ((self.numerator as i128) * (other.denominator as i128))
            .cmp(&((other.numerator as i128) * (self.denominator as i128)))
    }
}

impl fmt::Display for TimeBase {
    /// C# の `TimeBase.ToString` / `PlanFile.FormatTimeBase` と同じ `"num/den"`。
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.numerator, self.denominator)
    }
}

impl std::str::FromStr for TimeBase {
    type Err = ClipTrimError;

    /// `"num/den"` を読む。C# の `PlanFile.ParseTimeBase` と同じ契約（正の値のみ）。
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (numerator, denominator) = text
            .split_once('/')
            .and_then(|(n, d)| Some((n.parse::<i64>().ok()?, d.parse::<i64>().ok()?)))
            .ok_or_else(|| ClipTrimError::Parse {
                what: format!("time_base の形式が不正です: {text}"),
            })?;
        TimeBase::new(numerator, denominator)
    }
}

impl Serialize for TimeBase {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for TimeBase {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

/// time_base 上の整数時刻。浮動小数点は使わない（technical-spec §4）。
#[derive(Debug, Clone, Copy)]
pub struct MediaTime {
    ticks: i64,
    time_base: TimeBase,
}

impl MediaTime {
    pub fn new(ticks: i64, time_base: TimeBase) -> Self {
        Self { ticks, time_base }
    }

    pub fn ticks(self) -> i64 {
        self.ticks
    }

    pub fn time_base(self) -> TimeBase {
        self.time_base
    }

    /// 秒（表示用途のみ）。
    pub fn seconds(self) -> f64 {
        self.time_base.to_seconds(self.ticks)
    }

    /// 別の time_base へ移す。同じならそのまま。
    pub fn convert(self, target: TimeBase) -> Result<Self, ClipTrimError> {
        if self.time_base == target {
            Ok(self)
        } else {
            Ok(Self::new(
                rescale(self.ticks, self.time_base, target)?,
                target,
            ))
        }
    }

    /// 共通基準へ移す。映像・音声を別々に0へ詰めない（technical-spec §6）。
    pub fn shift_by(self, delta_ticks: i64) -> Result<Self, ClipTrimError> {
        Ok(Self::new(
            self.ticks
                .checked_add(delta_ticks)
                .ok_or(ClipTrimError::Overflow)?,
            self.time_base,
        ))
    }

    /// 2つの時刻を有理数として比べる。丸めず、非対称でも推移律も崩れない。
    fn compare_rational(self, other: &Self) -> Ordering {
        let left = BigInt::from(self.ticks)
            * BigInt::from(self.time_base.numerator)
            * BigInt::from(other.time_base.denominator);
        let right = BigInt::from(other.ticks)
            * BigInt::from(other.time_base.numerator)
            * BigInt::from(self.time_base.denominator);
        left.cmp(&right)
    }
}

impl PartialEq for MediaTime {
    fn eq(&self, other: &Self) -> bool {
        self.compare_rational(other) == Ordering::Equal
    }
}
impl Eq for MediaTime {}

impl PartialOrd for MediaTime {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for MediaTime {
    fn cmp(&self, other: &Self) -> Ordering {
        self.compare_rational(other)
    }
}

impl std::ops::Sub for MediaTime {
    type Output = Result<MediaTime, ClipTrimError>;

    /// 結果は左側の time_base（C# の `operator -` と同じ）。
    fn sub(self, rhs: Self) -> Self::Output {
        let r = rhs.convert(self.time_base)?;
        Ok(MediaTime::new(
            self.ticks
                .checked_sub(r.ticks)
                .ok_or(ClipTrimError::Overflow)?,
            self.time_base,
        ))
    }
}

impl fmt::Display for MediaTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.ticks, self.time_base)
    }
}

/// 整数 tick を別の time_base へ移す。BigInt で中間演算し、範囲外は Overflow。
/// 端数は床（負方向へ丸め）。時刻の対応付けでは床が安全（C# `MediaMath.Rescale`）。
pub fn rescale(value: i64, from: TimeBase, to: TimeBase) -> Result<i64, ClipTrimError> {
    if value == 0 || from == to {
        return Ok(value);
    }
    let numerator =
        BigInt::from(value) * BigInt::from(to.denominator) * BigInt::from(from.numerator);
    let denominator = BigInt::from(from.denominator) * BigInt::from(to.numerator);
    let (mut result, remainder) = numerator.div_rem(&denominator);
    if remainder.sign() == num_bigint::Sign::Minus {
        result -= 1;
    }
    result.to_i64().ok_or(ClipTrimError::RescaleOverflow {
        value,
        from: from.to_string(),
        to: to.to_string(),
    })
}

pub fn gcd(mut a: i64, mut b: i64) -> i64 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a.abs()
}

/// lcm は正の値だけを受け付ける。
pub fn lcm(a: i64, b: i64) -> Result<i64, ClipTrimError> {
    if a == 0 || b == 0 {
        return Ok(0);
    }
    if a < 0 || b < 0 {
        return Err(ClipTrimError::Parse {
            what: format!("lcm は正の値だけを受け付ける: {a}, {b}"),
        });
    }
    let g = gcd(a, b);
    let result = BigInt::from(a) / BigInt::from(g) * BigInt::from(b);
    result.to_i64().ok_or(ClipTrimError::Overflow)
}

/// 画面表示用 m:ss.mmm。丸めたミリ秒を境界判定に使わないこと。
///
/// 先にミリ秒へ丸めてから分・秒へ分解する。先に秒で分解すると、
/// 59.9996 秒が「0:60.000」のように繰り上がらず表示される（C# `FormatClock`）。
pub fn format_clock(seconds: f64) -> String {
    const MAX_CLOCK_SECONDS: f64 = 359_999_999.0;
    const MAX_CLOCK_MS: i64 = 359_999_999_000;
    if seconds.is_nan() || seconds.is_infinite() {
        return "--:--.---".to_string();
    }
    let negative = seconds < 0.0;
    let total = seconds.abs();
    let total_ms = if total >= MAX_CLOCK_SECONDS {
        MAX_CLOCK_MS
    } else {
        (total * 1000.0).round() as i64
    };
    let minutes = total_ms / 60_000;
    let rest_ms = total_ms % 60_000;
    let text = format!("{minutes}:{:02}.{:03}", rest_ms / 1000, rest_ms % 1000);
    if negative { format!("-{text}") } else { text }
}

/// `FormatClock(MediaTime)` に対応。
pub fn format_clock_time(time: MediaTime) -> String {
    format_clock(time.seconds())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tb(n: i64, d: i64) -> TimeBase {
        TimeBase::new(n, d).unwrap()
    }

    #[test]
    fn time_base_requires_positive() {
        assert!(TimeBase::new(0, 1).is_err());
        assert!(TimeBase::new(1, 0).is_err());
        assert!(TimeBase::new(-1, 1).is_err());
    }

    #[test]
    fn time_base_eq_is_rational() {
        assert_eq!(tb(1, 2), tb(2, 4));
        assert_ne!(tb(1, 2), tb(1, 3));
    }

    #[test]
    fn time_base_serde_is_num_slash_den() {
        let value = tb(1, 15360);
        let json = serde_json::to_string(&value).unwrap();
        assert_eq!(json, "\"1/15360\"");
        let back: TimeBase = serde_json::from_str(&json).unwrap();
        assert_eq!(back, value);
        assert!("2/4".parse::<TimeBase>().is_ok());
        assert!("abc".parse::<TimeBase>().is_err());
    }

    #[test]
    fn rescale_floor_rounds_toward_negative() {
        // 1 tick @1/2 → 1/48000 では 24000。負側は床へ。
        let half = tb(1, 2);
        let audio = tb(1, 48000);
        assert_eq!(rescale(1, half, audio).unwrap(), 24000);
        assert_eq!(rescale(-1, half, audio).unwrap(), -24000);
        // 48001 @1/48000 → 1/1 は 1.00002 → 床で 1。
        assert_eq!(rescale(48001, audio, TimeBase::SECONDS).unwrap(), 1);
        assert_eq!(rescale(-1, audio, TimeBase::SECONDS).unwrap(), -1);
        assert_eq!(rescale(0, audio, TimeBase::SECONDS).unwrap(), 0);
    }

    #[test]
    fn media_time_compares_across_bases() {
        let a = MediaTime::new(7680, tb(1, 15360)); // 0.5 s
        let b = MediaTime::new(24000, tb(1, 48000)); // 0.5 s
        assert_eq!(a, b);
        let c = MediaTime::new(24001, tb(1, 48000));
        assert!(c > a);
    }

    #[test]
    fn media_time_convert_and_shift() {
        let video = tb(1, 15360);
        let audio = tb(1, 48000);
        let t = MediaTime::new(15360, video).convert(audio).unwrap();
        assert_eq!(t.ticks(), 48000);
        let shifted = t.shift_by(-1).unwrap();
        assert_eq!(shifted.ticks(), 47999);
        let diff = (shifted - MediaTime::new(1, TimeBase::SECONDS)).unwrap();
        assert_eq!(diff.time_base(), audio);
    }

    #[test]
    fn gcd_lcm() {
        assert_eq!(gcd(12, 18), 6);
        assert_eq!(gcd(-12, 18), 6);
        assert_eq!(lcm(4, 6).unwrap(), 12);
        assert_eq!(lcm(0, 6).unwrap(), 0);
        assert!(lcm(-1, 6).is_err());
    }

    #[test]
    fn format_clock_rounds_millis_first() {
        assert_eq!(format_clock(0.0), "0:00.000");
        assert_eq!(format_clock(59.9996), "1:00.000");
        assert_eq!(format_clock(65.5), "1:05.500");
        assert_eq!(format_clock(-1.25), "-0:01.250");
        assert_eq!(format_clock(f64::NAN), "--:--.---");
    }
}
