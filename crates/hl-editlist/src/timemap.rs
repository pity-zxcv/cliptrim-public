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

/// Instantaneous source speed at an output time local to its clip.
///
/// `speed` is `dT/dt`: source seconds consumed per output second. It must be
/// positive, so the integrated output-time -> source-time map is monotonic.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SpeedKeyframe {
    pub t: RationalTime,
    pub speed: f64,
    #[serde(default)]
    pub ease: Ease,
}

/// Piecewise speed curve. The authoritative mapping is its integral `T(t)`.
///
/// Times are clip-local output seconds. The first keyframe is expected at
/// `t = 0`; validation reports malformed curves. Methods are nevertheless
/// total so malformed input cannot panic rendering-adjacent callers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TimeMap {
    pub keyframes: Vec<SpeedKeyframe>,
}

impl TimeMap {
    pub fn constant(speed: f64) -> Self {
        Self {
            keyframes: vec![SpeedKeyframe {
                t: RationalTime::ZERO,
                speed,
                ease: Ease::Linear,
            }],
        }
    }

    /// Instantaneous speed at clip-local output time `t` seconds.
    pub fn speed_at(&self, t: f64) -> f64 {
        let keys = self.sorted_keys();
        if keys.is_empty() {
            return 1.0;
        }
        if t <= keys[0].t.seconds() {
            return keys[0].speed;
        }
        for pair in keys.windows(2) {
            let a = pair[0];
            let b = pair[1];
            let t0 = a.t.seconds();
            let t1 = b.t.seconds();
            if t < t1 {
                if t1 <= t0 {
                    return b.speed;
                }
                let u = ((t - t0) / (t1 - t0)).clamp(0.0, 1.0);
                return a.speed + (b.speed - a.speed) * eased(a.ease, u);
            }
        }
        keys.last().map(|k| k.speed).unwrap_or(1.0)
    }

    /// Integral mapping: output time `t` -> consumed source seconds `T(t)`.
    pub fn map_output_time(&self, t: f64) -> f64 {
        if t <= 0.0 {
            return 0.0;
        }
        let keys = self.sorted_keys();
        if keys.is_empty() {
            return t;
        }
        let mut consumed = 0.0;
        let first_t = keys[0].t.seconds();
        if t <= first_t {
            return t * keys[0].speed;
        }
        if first_t > 0.0 {
            consumed += first_t * keys[0].speed;
        }
        for pair in keys.windows(2) {
            let a = pair[0];
            let b = pair[1];
            let t0 = a.t.seconds();
            let t1 = b.t.seconds();
            if t1 <= t0 || t <= t0 {
                continue;
            }
            let end = t.min(t1);
            consumed += integrate_segment(a, b, t0.max(0.0), end);
            if t <= t1 {
                return consumed;
            }
        }
        let last = keys[keys.len() - 1];
        let last_t = last.t.seconds();
        if t > last_t {
            consumed += (t - last_t) * last.speed;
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
            .map(|k| k.t.seconds())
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
        };
        assert_eq!(map.invert(5.0).to_bits(), 2.5f64.to_bits());
    }

    #[test]
    fn piecewise_linear_speed_integrates_exactly() {
        let map = TimeMap {
            keyframes: vec![key(0, 1.0, Ease::Linear), key(2, 3.0, Ease::Linear)],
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
        };
        assert!((map.speed_at(1.99) - 1.0).abs() < 1e-12);
        assert!((map.map_output_time(2.0) - 2.0).abs() < 1e-12);
        assert!((map.map_output_time(3.0) - 4.0).abs() < 1e-12);
    }
}
