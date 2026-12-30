//! 安全境界（キーフレーム）への吸着。
//!
//! `boundaries` は昇順の秒。索引ができるまでは空で、その間は 1 秒刻みで代用する。
//! 録画の先頭（0）と末尾（`end`）も境界とみなす。

/// 位置の比較に使う誤差（秒）。ポインタ座標の丸めで 1 つ手前の境界へ落ちないように。
/// 240fps の 1 コマ（4.2ms）より十分小さい。
const EPS: f64 = 1e-4;

/// `t` 以下で最も近い境界（始まりの吸着）。
pub fn before_or_at(boundaries: &[f64], t: f64) -> f64 {
    let t = t.max(0.0);
    if boundaries.is_empty() {
        return (t + EPS).floor().max(0.0);
    }
    let i = boundaries.partition_point(|b| *b <= t + EPS);
    if i == 0 { 0.0 } else { boundaries[i - 1] }
}

/// `t` 以上で最も近い境界（終わりの吸着）。
pub fn after_or_at(boundaries: &[f64], t: f64, end: f64) -> f64 {
    if t >= end {
        return end;
    }
    if boundaries.is_empty() {
        return (t - EPS).ceil().min(end);
    }
    let i = boundaries.partition_point(|b| *b < t - EPS);
    boundaries.get(i).copied().unwrap_or(end).min(end)
}

/// `t` より手前（`t` を含まない）で最も近い境界。
pub fn before(boundaries: &[f64], t: f64) -> f64 {
    if boundaries.is_empty() {
        return ((t - EPS).ceil() - 1.0).max(0.0);
    }
    let i = boundaries.partition_point(|b| *b < t - EPS);
    if i == 0 { 0.0 } else { boundaries[i - 1] }
}

/// `t` より後（`t` を含まない）で最も近い境界。
pub fn after(boundaries: &[f64], t: f64, end: f64) -> f64 {
    if boundaries.is_empty() {
        return ((t + EPS).floor() + 1.0).min(end);
    }
    let i = boundaries.partition_point(|b| *b <= t + EPS);
    boundaries.get(i).copied().unwrap_or(end).min(end)
}
