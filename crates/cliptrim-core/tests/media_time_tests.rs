//! C# `MediaTimeTests` の移植。時刻の表示と有理数比較（technical-spec §4・§6）。

use cliptrim_core::{MediaTime, TimeBase, format_clock, lcm};

#[test]
fn format_clock_分境界で繰り上がる() {
    for (seconds, expected) in [
        (0.0, "0:00.000"),
        (1.5, "0:01.500"),
        (9.375, "0:09.375"),
        (59.9996, "1:00.000"),
        (60.0, "1:00.000"),
        (3599.9999, "60:00.000"),
        (-9.375, "-0:09.375"),
    ] {
        assert_eq!(expected, format_clock(seconds), "seconds={seconds}");
    }
}

#[test]
fn format_clock_不定値は記号で返す() {
    assert_eq!("--:--.---", format_clock(f64::NAN));
    assert_eq!("--:--.---", format_clock(f64::INFINITY));
    assert_eq!("--:--.---", format_clock(f64::NEG_INFINITY));
}

#[test]
fn time_base_等価判定と比較が食い違わない() {
    // C# は GetHashCode も検査するが、Rust の TimeBase は Hash を持たない
    // （有理数 Eq と素直なハッシュは契約が合わないため未導出）。等価と順序の
    // 一貫性だけを検査する。
    let a = TimeBase::new(1i64 << 62, 1i64 << 62).unwrap();
    let b = TimeBase::new(i64::MAX, 3).unwrap();

    assert_eq!(a == b, a.cmp(&b) == std::cmp::Ordering::Equal);
}

#[test]
fn media_time_等価判定は対称で推移する() {
    let half = MediaTime::new(3, TimeBase::new(1, 2).unwrap()); // 1.5 秒
    let one = MediaTime::new(1, TimeBase::new(1, 1).unwrap()); // 1.0 秒

    // 丸めずに比べるので 1.5 秒と 1.0 秒は等しくない。
    assert_ne!(half, one);
    assert_ne!(one, half);
    assert_eq!(one, one);
    assert_eq!(
        half.cmp(&MediaTime::new(3, TimeBase::new(1, 2).unwrap())),
        std::cmp::Ordering::Equal
    );
    assert!(half > one);
    assert!(one < half);
}

#[test]
fn media_time_同じ時刻はtime_baseが違っても等しい() {
    let a = MediaTime::new(1000, TimeBase::new(1, 1000).unwrap()); // 1 秒
    let b = MediaTime::new(48000, TimeBase::new(1, 48000).unwrap()); // 1 秒

    assert_eq!(a, b);
    assert_eq!(b, a);
    assert_eq!(a.cmp(&b), std::cmp::Ordering::Equal);
}

#[test]
fn lcm_負値は受け付けない() {
    assert!(lcm(-3, 6).is_err());
    assert!(lcm(3, -6).is_err());
    assert_eq!(6, lcm(2, 3).unwrap());
}
