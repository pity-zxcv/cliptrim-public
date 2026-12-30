use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::rational::RationalTime;

/// How speed moves from one keyframe to the next.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Ease {
    /// Keep this keyframe's speed until the next keyframe.
    Hold,
    /// Linear interpolation of instantaneous speed.
    #[default]
    Linear,
    /// Cubic smoothstep interpolation of instantaneous speed.
    Smooth,
    /// Quadratic ease-in.
    EaseIn,
    /// Quadratic ease-out.
    EaseOut,
}

/// Instantaneous source speed at a curve-coordinate output time.
///
/// `speed` is `dT/dt`: source seconds consumed per output second. It must be
/// positive, so the integrated output-time -> source-time map is monotonic.
/// Clip-local output times are curve times minus the parent `outputOffset`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SpeedKeyframe {
    pub t: RationalTime,
    pub speed: f64,
    #[serde(default)]
    pub ease: Ease,
}

/// Piecewise speed curve. The authoritative mapping is its integral `T(t)`.
///
/// Keyframe times are curve-coordinate output seconds. `outputOffset` is the
/// curve-coordinate time represented by clip-local output time zero. It is zero
/// for ordinary clips; nonzero values let a cut segment keep the original easing
/// domain exactly instead of approximating a partial nonlinear curve. Methods
/// are total so malformed input cannot panic rendering-adjacent callers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TimeMap {
    pub keyframes: Vec<SpeedKeyframe>,
    #[serde(default, skip_serializing_if = "rational_time_is_zero")]
    pub output_offset: RationalTime,
}

fn rational_time_is_zero(time: &RationalTime) -> bool {
    time.is_zero()
}

fn rational_seconds(seconds: f64) -> RationalTime {
    RationalTime::new((seconds * 1_000_000.0).round() as i64, 1_000_000)
}

impl TimeMap {
    pub fn constant(speed: f64) -> Self {
        Self {
            keyframes: vec![SpeedKeyframe {
                t: RationalTime::ZERO,
                speed,
                ease: Ease::Linear,
            }],
            output_offset: RationalTime::ZERO,
        }
    }

    /// Curve-coordinate time for a clip-local output time.
    pub fn curve_time_for_output(&self, output_seconds: f64) -> f64 {
        self.output_offset.seconds() + output_seconds
    }

    /// Clip-local output time for a curve-coordinate time.
    pub fn output_time_for_curve(&self, curve_seconds: f64) -> f64 {
        curve_seconds - self.output_offset.seconds()
    }

    /// Instantaneous speed at clip-local output time `t` seconds.
    pub fn speed_at(&self, t: f64) -> f64 {
        self.curve_speed_at(self.curve_time_for_output(t))
    }

    /// Integral mapping: output time `t` -> consumed source seconds `T(t)`.
    pub fn map_output_time(&self, t: f64) -> f64 {
        if t <= 0.0 {
            return 0.0;
        }
        let offset = self.output_offset.seconds();
        self.curve_map_output_time(offset + t) - self.curve_map_output_time(offset)
    }

    /// Extract the output-time window `[start, end)` without changing the
    /// underlying speed curve. The result evaluates exactly like the original
    /// mapping shifted by `start`, including inside nonlinear easing segments.
    pub fn cut(&self, start: f64, end: f64) -> Option<Self> {
        if !(start.is_finite() && end.is_finite() && start >= 0.0 && end > start) {
            return None;
        }
        Some(self.cut_impl(start, end))
    }

    /// Extract `[start, end of the curve)` without changing the underlying
    /// speed curve. This is the tail half used when splitting a clip.
    pub fn cut_to_end(&self, start: f64) -> Option<Self> {
        if !(start.is_finite() && start >= 0.0) {
            return None;
        }
        Some(self.cut_impl(start, f64::INFINITY))
    }

    /// Split the mapping at a clip-local output time. Both pieces preserve the
    /// original instantaneous speed and integrated source-time mapping.
    pub fn split_at(&self, split: f64) -> Option<(Self, Self)> {
        if !(split.is_finite() && split > 0.0) {
            return None;
        }
        let first = self.cut(0.0, split)?;
        let second = self.cut_to_end(split)?;
        Some((first, second))
    }

    /// 先頭に `d` 出力秒を足し、既存のカーブを `d` だけ遅らせる。
    /// 足した区間はカーブの先頭速度の等速で埋まる（先頭キーより前は
    /// 先頭速度のまま評価されるため）。t=0 に同速のキーを打つので、
    /// 検証の「最初のキーは出力時刻 0」も保たれる。先頭トリムの延長で、
    /// 保存された履歴を使い切った先の領域に使う（監査 hl#14）。
    pub fn prepend_fill(&self, d: f64) -> Option<Self> {
        if !(d.is_finite() && d > 0.0) {
            return None;
        }
        let keys = self.sorted_keys();
        if keys.is_empty() {
            // キー無しは全域等速なので構造を変える必要がない。
            return Some(self.clone());
        }
        let head_speed = keys[0].speed;
        let mut new_keys: Vec<SpeedKeyframe> = vec![SpeedKeyframe {
            t: RationalTime::ZERO,
            speed: head_speed,
            ease: Ease::Linear,
        }];
        for key in keys {
            // 同じ時刻の重複を避ける（ずらした先頭キーは必ず d > 0 なので anchor と衝突しない）。
            new_keys.push(SpeedKeyframe {
                t: rational_seconds(key.t.seconds() + d),
                speed: key.speed,
                ease: key.ease,
            });
        }
        Some(Self {
            keyframes: new_keys,
            output_offset: self.output_offset,
        })
    }

    fn cut_impl(&self, start: f64, end: f64) -> Self {
        let offset = self.output_offset.seconds();
        let curve_start = offset + start;
        let curve_end = offset + end;
        Self {
            keyframes: keys_covering_curve_window(&self.sorted_keys(), curve_start, curve_end),
            output_offset: rational_seconds(curve_start),
        }
    }

    fn curve_speed_at(&self, curve_t: f64) -> f64 {
        let keys = self.sorted_keys();
        if keys.is_empty() {
            return 1.0;
        }
        if curve_t <= keys[0].t.seconds() {
            return keys[0].speed;
        }
        for pair in keys.windows(2) {
            let a = pair[0];
            let b = pair[1];
            let t0 = a.t.seconds();
            let t1 = b.t.seconds();
            if curve_t < t1 {
                if t1 <= t0 {
                    return b.speed;
                }
                let u = ((curve_t - t0) / (t1 - t0)).clamp(0.0, 1.0);
                return a.speed + (b.speed - a.speed) * eased(a.ease, u);
            }
        }
        keys.last().map(|k| k.speed).unwrap_or(1.0)
    }

    fn curve_map_output_time(&self, curve_t: f64) -> f64 {
        if curve_t <= 0.0 {
            return 0.0;
        }
        let keys = self.sorted_keys();
        if keys.is_empty() {
            return curve_t;
        }
        let mut consumed = 0.0;
        let first_t = keys[0].t.seconds();
        if curve_t <= first_t {
            return curve_t * keys[0].speed;
        }
        if first_t > 0.0 {
            consumed += first_t * keys[0].speed;
        }
        for pair in keys.windows(2) {
            let a = pair[0];
            let b = pair[1];
            let t0 = a.t.seconds();
            let t1 = b.t.seconds();
            if t1 <= t0 || curve_t <= t0 {
                continue;
            }
            let end = curve_t.min(t1);
            consumed += integrate_segment(a, b, t0.max(0.0), end);
            if curve_t <= t1 {
                return consumed;
            }
        }
        let last = keys[keys.len() - 1];
        let last_t = last.t.seconds();
        if curve_t > last_t {
            consumed += (curve_t - last_t) * last.speed;
        }
        consumed
    }

    /// Inverse of `map_output_time`: consumed source seconds -> output seconds.
    pub fn invert(&self, source_seconds: f64) -> f64 {
        if source_seconds <= 0.0 {
            return 0.0;
        }
        // The common clip is a single constant-speed key. Its inverse is exact
        // division; the generic path otherwise pays 90 binary-search iterations,
        // each cloning and sorting the keys through map_output_time.
        if self.keyframes.is_empty() {
            return source_seconds;
        }
        if self.keyframes.len() == 1 {
            let speed = self.keyframes[0].speed;
            if speed.is_finite() && speed > 0.0 {
                return source_seconds / speed;
            }
        }
        let min_speed = self
            .keyframes
            .iter()
            .map(|k| k.speed.abs())
            .filter(|v| *v > 0.0)
            .fold(0.05_f64, |acc, v| acc.min(v))
            .max(0.000_001);
        let last_t = self
            .keyframes
            .iter()
            .map(|k| self.output_time_for_curve(k.t.seconds()))
            .fold(0.0_f64, f64::max);
        let mut lo = 0.0;
        let mut hi = (last_t + source_seconds / min_speed + 1.0).max(1.0);
        while self.map_output_time(hi) < source_seconds {
            hi *= 2.0;
            if !hi.is_finite() || hi > 1.0e12 {
                return hi;
            }
        }
        for _ in 0..90 {
            let mid = (lo + hi) * 0.5;
            if self.map_output_time(mid) < source_seconds {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        (lo + hi) * 0.5
    }

    /// Output clip length needed to consume `source_seconds` of source range.
    pub fn output_duration_for_source_duration(&self, source_seconds: f64) -> f64 {
        self.invert(source_seconds)
    }

    fn sorted_keys(&self) -> Vec<SpeedKeyframe> {
        let mut keys = self.keyframes.clone();
        keys.sort_by(|a, b| {
            a.t.seconds()
                .partial_cmp(&b.t.seconds())
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        keys
    }

    /// ソート済みキーと累積積分を一度だけ準備する評価器（監査 hl#12）。
    /// 音声ミックスのように同じ写像へ繰り返し問い合わせる経路で、
    /// 呼び出しごとのキー複製・整列と全区間の積分走査を省く。
    pub fn prepare(&self) -> PreparedTimeMap {
        PreparedTimeMap::new(self)
    }
}

/// `TimeMap` の準備済み評価器。評価結果は `TimeMap` と同じ順序の加算で
/// 一致する。`std::thread` にまたいで共有できるよう値だけを保持する。
#[derive(Clone, Debug)]
pub struct PreparedTimeMap {
    keys: Vec<SpeedKeyframe>,
    /// keys[i] の時刻までに消費したソース秒（先頭キー時刻での累積値）。
    consumed_at_key: Vec<f64>,
    /// 出力時刻 0 に対応するカーブ位置までの消費量（offset ぶん）。
    base_consumed: f64,
    output_offset_seconds: f64,
}

impl PreparedTimeMap {
    fn new(map: &TimeMap) -> Self {
        let keys = map.sorted_keys();
        // 各キー境界での累積消費量。加算の順序は curve_map_output_time と同じ。
        let mut consumed_at_key = vec![0.0; keys.len()];
        if !keys.is_empty() {
            let first_t = keys[0].t.seconds();
            // 先頭キーより前は先頭速度の等速。先頭キーが正ならそのぶんを足す。
            consumed_at_key[0] = if first_t > 0.0 {
                first_t * keys[0].speed
            } else {
                0.0
            };
            for index in 0..keys.len().saturating_sub(1) {
                let a = keys[index];
                let b = keys[index + 1];
                let t0 = a.t.seconds();
                let t1 = b.t.seconds();
                consumed_at_key[index + 1] = consumed_at_key[index];
                if t1 > t0 {
                    consumed_at_key[index + 1] += integrate_segment(a, b, t0.max(0.0), t1);
                }
            }
        }
        let mut prepared = Self {
            keys,
            consumed_at_key,
            base_consumed: 0.0,
            output_offset_seconds: map.output_offset.seconds(),
        };
        prepared.base_consumed = prepared.curve_consumed(prepared.output_offset_seconds);
        prepared
    }

    /// カーブ時刻での瞬間速度。`TimeMap::curve_speed_at` と同じ分岐。
    fn curve_speed_at(&self, curve_t: f64) -> f64 {
        if self.keys.is_empty() {
            return 1.0;
        }
        if curve_t <= self.keys[0].t.seconds() {
            return self.keys[0].speed;
        }
        // 区間を二分探索で特定する。
        let mut lo = 0usize;
        let mut hi = self.keys.len() - 1;
        while lo + 1 < hi {
            let mid = (lo + hi) / 2;
            if curve_t < self.keys[mid].t.seconds() {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        let a = self.keys[lo];
        let b = self.keys[hi];
        let t0 = a.t.seconds();
        let t1 = b.t.seconds();
        if curve_t < t1 {
            if t1 <= t0 {
                return b.speed;
            }
            let u = ((curve_t - t0) / (t1 - t0)).clamp(0.0, 1.0);
            return a.speed + (b.speed - a.speed) * eased(a.ease, u);
        }
        self.keys.last().map(|k| k.speed).unwrap_or(1.0)
    }

    /// カーブ時刻までの消費ソース秒。`curve_map_output_time` と同じ加算順。
    fn curve_consumed(&self, curve_t: f64) -> f64 {
        if curve_t <= 0.0 {
            return 0.0;
        }
        if self.keys.is_empty() {
            return curve_t;
        }
        let first_t = self.keys[0].t.seconds();
        if curve_t <= first_t {
            return curve_t * self.keys[0].speed;
        }
        // curve_t を含む区間を二分探索で特定する。
        let mut index = self.keys.len() - 1;
        for i in 0..self.keys.len().saturating_sub(1) {
            let next_t = self.keys[i + 1].t.seconds();
            if curve_t <= next_t {
                index = i;
                break;
            }
        }
        let mut consumed = self.consumed_at_key[index];
        if index + 1 < self.keys.len() {
            let a = self.keys[index];
            let b = self.keys[index + 1];
            let t0 = a.t.seconds();
            let end = curve_t.min(b.t.seconds());
            if end > t0 {
                consumed += integrate_segment(a, b, t0.max(0.0), end);
            }
        } else {
            let last = self.keys[index];
            let last_t = last.t.seconds();
            if curve_t > last_t {
                consumed += (curve_t - last_t) * last.speed;
            }
        }
        consumed
    }

    /// クリップローカル出力時刻での瞬間速度。
    pub fn speed_at(&self, output_t: f64) -> f64 {
        self.curve_speed_at(self.output_offset_seconds + output_t)
    }

    /// 出力時刻 t までに消費したソース秒（`TimeMap::map_output_time` と同値）。
    pub fn map_output_time(&self, output_t: f64) -> f64 {
        if output_t <= 0.0 {
            return 0.0;
        }
        self.curve_consumed(self.output_offset_seconds + output_t) - self.base_consumed
    }
}

fn keys_covering_curve_window(keys: &[SpeedKeyframe], start: f64, end: f64) -> Vec<SpeedKeyframe> {
    if keys.is_empty() {
        return Vec::new();
    }
    let mut keep = vec![false; keys.len()];
    if start <= keys[0].t.seconds() {
        keep[0] = true;
    }
    let last_index = keys.len() - 1;
    if end >= keys[last_index].t.seconds() {
        keep[last_index] = true;
    }
    for index in 0..last_index {
        let t0 = keys[index].t.seconds();
        let t1 = keys[index + 1].t.seconds();
        if t1 <= t0 {
            continue;
        }
        let overlap_start = start.max(t0);
        let overlap_end = end.min(t1);
        if overlap_end > overlap_start {
            keep[index] = true;
            keep[index + 1] = true;
        }
    }
    let selected = keys
        .iter()
        .copied()
        .zip(keep)
        .filter_map(|(key, keep)| keep.then_some(key))
        .collect::<Vec<_>>();
    if selected.is_empty() {
        // Malformed input can contain only zero-width or unordered spans. Keep a
        // total mapping instead of returning an invalid empty keyframe list.
        vec![keys[last_index]]
    } else {
        selected
    }
}

fn integrate_segment(a: SpeedKeyframe, b: SpeedKeyframe, from: f64, to: f64) -> f64 {
    let t0 = a.t.seconds();
    let t1 = b.t.seconds();
    if to <= from || t1 <= t0 {
        return 0.0;
    }
    let span = t1 - t0;
    let x0 = ((from - t0) / span).clamp(0.0, 1.0);
    let x1 = ((to - t0) / span).clamp(0.0, 1.0);
    let dv = b.speed - a.speed;
    span * (a.speed * (x1 - x0) + dv * (ease_integral(a.ease, x1) - ease_integral(a.ease, x0)))
}

fn eased(ease: Ease, u: f64) -> f64 {
    match ease {
        Ease::Hold => 0.0,
        Ease::Linear => u,
        Ease::Smooth => u * u * (3.0 - 2.0 * u),
        Ease::EaseIn => u * u,
        Ease::EaseOut => 1.0 - (1.0 - u) * (1.0 - u),
    }
}

fn ease_integral(ease: Ease, u: f64) -> f64 {
    match ease {
        Ease::Hold => 0.0,
        Ease::Linear => 0.5 * u * u,
        Ease::Smooth => u.powi(3) - 0.5 * u.powi(4),
        Ease::EaseIn => u.powi(3) / 3.0,
        Ease::EaseOut => u * u - u.powi(3) / 3.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(t_num: i64, speed: f64, ease: Ease) -> SpeedKeyframe {
        SpeedKeyframe {
            t: RationalTime::new(t_num, 1),
            speed,
            ease,
        }
    }

    #[test]
    fn constant_speed_integrates_and_inverts() {
        let map = TimeMap::constant(0.5);
        assert!((map.map_output_time(4.0) - 2.0).abs() < 1e-12);
        assert_eq!(map.invert(2.0).to_bits(), 4.0f64.to_bits());
        assert_eq!(
            map.output_duration_for_source_duration(3.0).to_bits(),
            6.0f64.to_bits()
        );
    }

    #[test]
    fn single_constant_key_uses_exact_division_even_off_zero() {
        let map = TimeMap {
            keyframes: vec![key(3, 2.0, Ease::Linear)],
            output_offset: RationalTime::ZERO,
        };
        assert_eq!(map.invert(5.0).to_bits(), 2.5f64.to_bits());
    }

    #[test]
    fn piecewise_linear_speed_integrates_exactly() {
        let map = TimeMap {
            keyframes: vec![key(0, 1.0, Ease::Linear), key(2, 3.0, Ease::Linear)],
            output_offset: RationalTime::ZERO,
        };
        // Integral of 1 + x over [0,2] is 4.
        assert!((map.map_output_time(2.0) - 4.0).abs() < 1e-12);
        assert!((map.invert(4.0) - 2.0).abs() < 1e-9);
        // After the last key, speed remains 3x.
        assert!((map.map_output_time(3.0) - 7.0).abs() < 1e-12);
    }

    #[test]
    fn smooth_easing_has_expected_integral() {
        let map = TimeMap {
            keyframes: vec![key(0, 1.0, Ease::Smooth), key(1, 2.0, Ease::Smooth)],
            output_offset: RationalTime::ZERO,
        };
        // Full smoothstep ends at ease=1, and the integral of the easing term is 1/2.
        assert!((map.map_output_time(1.0) - 1.5).abs() < 1e-12);
        assert!((map.speed_at(0.5) - 1.5).abs() < 1e-12);
        assert!((map.invert(1.5) - 1.0).abs() < 1e-9);
    }

    #[test]
    fn hold_keeps_speed_then_jumps() {
        let map = TimeMap {
            keyframes: vec![key(0, 1.0, Ease::Hold), key(2, 2.0, Ease::Hold)],
            output_offset: RationalTime::ZERO,
        };
        assert!((map.speed_at(1.99) - 1.0).abs() < 1e-12);
        assert!((map.map_output_time(2.0) - 2.0).abs() < 1e-12);
        assert!((map.map_output_time(3.0) - 4.0).abs() < 1e-12);
    }

    #[test]
    fn cut_preserves_every_ease_frame_by_frame() {
        for ease in [
            Ease::Hold,
            Ease::Linear,
            Ease::Smooth,
            Ease::EaseIn,
            Ease::EaseOut,
        ] {
            let map = TimeMap {
                keyframes: vec![
                    key(0, 0.8, ease),
                    key(2, 2.4, Ease::Linear),
                    key(4, 1.2, Ease::Linear),
                ],
                output_offset: RationalTime::ZERO,
            };
            let start = 0.5;
            let end = 1.5;
            let cut = map.cut(start, end).expect("cut");
            assert!((cut.output_offset.seconds() - start).abs() < 1e-9);
            assert_eq!(cut.keyframes.len(), 2, "{ease:?} cut kept irrelevant keys");
            let base = map.map_output_time(start);
            for frame in 0..=240 {
                let local = frame as f64 / 240.0;
                let original_t = start + local;
                assert!(
                    (cut.speed_at(local) - map.speed_at(original_t)).abs() < 1e-9,
                    "{ease:?} speed differs at frame {frame}"
                );
                let expected = map.map_output_time(original_t) - base;
                assert!(
                    (cut.map_output_time(local) - expected).abs() < 1e-9,
                    "{ease:?} integral differs at frame {frame}"
                );
            }
            let consumed = map.map_output_time(end) - base;
            assert!(
                (cut.output_duration_for_source_duration(consumed) - (end - start)).abs() < 1e-7,
                "{ease:?} output duration differs"
            );
        }
    }

    #[test]
    fn cut_across_keyframes_and_nested_cut_preserve_original_mapping() {
        let map = TimeMap {
            keyframes: vec![
                key(0, 0.8, Ease::Smooth),
                key(2, 2.4, Ease::EaseOut),
                key(4, 1.2, Ease::Linear),
            ],
            output_offset: RationalTime::ZERO,
        };
        let cut = map.cut(1.5, 3.5).expect("cut");
        assert_eq!(cut.keyframes.len(), 3);
        let base = map.map_output_time(1.5);
        for frame in 0..=480 {
            let local = frame as f64 / 240.0;
            let expected = map.map_output_time(1.5 + local) - base;
            assert!((cut.map_output_time(local) - expected).abs() < 1e-9);
            assert!((cut.speed_at(local) - map.speed_at(1.5 + local)).abs() < 1e-9);
        }

        let nested = cut.cut(0.25, 1.25).expect("nested cut");
        let nested_start = 1.75;
        let nested_base = map.map_output_time(nested_start);
        for frame in 0..=240 {
            let local = frame as f64 / 240.0;
            let expected = map.map_output_time(nested_start + local) - nested_base;
            assert!((nested.map_output_time(local) - expected).abs() < 1e-9);
            assert!((nested.speed_at(local) - map.speed_at(nested_start + local)).abs() < 1e-9);
        }
    }

    #[test]
    fn split_pieces_join_at_boundary_with_original_speed_and_integral() {
        for ease in [
            Ease::Hold,
            Ease::Linear,
            Ease::Smooth,
            Ease::EaseIn,
            Ease::EaseOut,
        ] {
            let map = TimeMap {
                keyframes: vec![key(0, 0.8, ease), key(2, 2.4, Ease::Linear)],
                output_offset: RationalTime::ZERO,
            };
            let split = 0.75;
            let (first, second) = map.split_at(split).expect("split");
            let boundary = map.map_output_time(split);
            for frame in 0..=180 {
                let local = frame as f64 / 240.0;
                assert!((first.map_output_time(local) - map.map_output_time(local)).abs() < 1e-9);
                assert!((first.speed_at(local) - map.speed_at(local)).abs() < 1e-9);
            }
            for frame in 0..=300 {
                let local = frame as f64 / 240.0;
                let original_t = split + local;
                let expected = map.map_output_time(original_t) - boundary;
                assert!((second.map_output_time(local) - expected).abs() < 1e-9);
                assert!((second.speed_at(local) - map.speed_at(original_t)).abs() < 1e-9);
            }
            assert!((second.speed_at(0.0) - map.speed_at(split)).abs() < 1e-9);
        }
    }

    #[test]
    fn output_offset_defaults_to_zero_and_serializes_only_for_cut_maps() {
        let plain = TimeMap::constant(1.0);
        let value = serde_json::to_value(&plain).unwrap();
        assert!(value.get("outputOffset").is_none());
        let decoded: TimeMap = serde_json::from_value(value).unwrap();
        assert!(decoded.output_offset.is_zero());

        let cut = plain.cut(0.5, 1.0).expect("cut");
        let value = serde_json::to_value(&cut).unwrap();
        assert!(value.get("outputOffset").is_some());
        let decoded: TimeMap = serde_json::from_value(value).unwrap();
        assert_eq!(decoded, cut);
    }
}

#[cfg(test)]
mod prepared_tests {
    use super::*;

    fn varied_map() -> TimeMap {
        TimeMap {
            keyframes: vec![
                SpeedKeyframe {
                    t: rational_seconds(0.0),
                    speed: 1.0,
                    ease: Ease::Linear,
                },
                SpeedKeyframe {
                    t: rational_seconds(2.0),
                    speed: 3.0,
                    ease: Ease::Linear,
                },
                SpeedKeyframe {
                    t: rational_seconds(2.5),
                    speed: 0.5,
                    ease: Ease::Linear,
                },
                SpeedKeyframe {
                    t: rational_seconds(6.0),
                    speed: 1.5,
                    ease: Ease::Smooth,
                },
            ],
            output_offset: rational_seconds(0.25),
        }
    }

    #[test]
    fn prepared_matches_original_speed_and_integral() {
        let map = varied_map();
        let prepared = map.prepare();
        let mut x = -0.5;
        while x < 12.0 {
            let a = map.speed_at(x);
            let b = prepared.speed_at(x);
            assert!((a - b).abs() < 1e-12, "speed_at({x}): {a} vs {b}");
            let ai = map.map_output_time(x);
            let bi = prepared.map_output_time(x);
            assert!((ai - bi).abs() < 1e-9, "map_output_time({x}): {ai} vs {bi}");
            x += 0.037;
        }
    }

    #[test]
    fn prepared_matches_constant_and_empty() {
        let constant = TimeMap::constant(2.0);
        let prepared = constant.prepare();
        for x in [0.0, 0.5, 3.3, 40.0] {
            assert_eq!(constant.speed_at(x), prepared.speed_at(x));
            assert!((constant.map_output_time(x) - prepared.map_output_time(x)).abs() < 1e-12);
        }
        let empty = TimeMap {
            keyframes: vec![],
            output_offset: rational_seconds(1.0),
        };
        let prepared = empty.prepare();
        assert_eq!(prepared.speed_at(2.0), empty.speed_at(2.0));
        assert!((prepared.map_output_time(2.0) - empty.map_output_time(2.0)).abs() < 1e-12);
    }
}
