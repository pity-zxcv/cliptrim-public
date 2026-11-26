use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Weighting function for a windowed temporal average.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Weighting {
    Equal,
    /// Community reconstruction of Vegas-like endpoint-half weights.
    Vegas,
    Pyramid,
    GaussianSym,
    Custom {
        weights: Vec<f64>,
    },
}

/// f0e/blur-compatible window size.
///
/// Formula from blur: `frame_gap = int(input_fps / output_fps)`,
/// `blur_frames = int(frame_gap * blur_amount)`, and an even count is made odd
/// so that the window has a center frame. Phase 1 clamps the result to at
/// least one frame because slow effective rates can otherwise produce zero.
pub fn window_frame_count(input_fps: f64, output_fps: f64, blur_amount: f64) -> usize {
    if !input_fps.is_finite() || !output_fps.is_finite() || output_fps <= 0.0 {
        return 1;
    }
    let frame_gap = (input_fps / output_fps) as isize;
    let mut blur_frames = (frame_gap as f64 * blur_amount) as isize;
    if blur_frames <= 0 {
        blur_frames = 1;
    }
    if blur_frames % 2 == 0 {
        blur_frames += 1;
    }
    blur_frames as usize
}

/// Normalized weights for `count` taps.
///
/// Custom weights are linearly resampled when their count differs from the
/// current window size, matching the practical role of custom weight arrays in
/// blur-style workflows.
pub fn window_weights(weighting: &Weighting, count: usize) -> Vec<f64> {
    if count == 0 {
        return Vec::new();
    }
    let mut weights = match weighting {
        Weighting::Equal => vec![1.0; count],
        Weighting::Vegas => {
            if count == 1 {
                vec![1.0]
            } else {
                let mut w = vec![2.0; count];
                w[0] = 1.0;
                w[count - 1] = 1.0;
                w
            }
        }
        Weighting::Pyramid => (0..count)
            .map(|i| {
                if count == 1 {
                    1.0
                } else {
                    let center = (count - 1) as f64 * 0.5;
                    (center + 1.0 - (i as f64 - center).abs()).max(0.0)
                }
            })
            .collect(),
        Weighting::GaussianSym => {
            let center = (count - 1) as f64 * 0.5;
            let sigma = (count as f64 / 6.0).max(0.5);
            (0..count)
                .map(|i| {
                    let x = (i as f64 - center) / sigma;
                    (-0.5 * x * x).exp()
                })
                .collect()
        }
        Weighting::Custom { weights } => resample_custom(weights, count),
    };
    normalize(&mut weights);
    weights
}

fn resample_custom(source: &[f64], count: usize) -> Vec<f64> {
    if source.is_empty() {
        return vec![1.0; count];
    }
    if source.len() == count {
        return source.to_vec();
    }
    if count == 1 {
        return vec![source[source.len() / 2].max(0.0)];
    }
    (0..count)
        .map(|i| {
            let x = i as f64 * (source.len() - 1) as f64 / (count - 1) as f64;
            let lo = x.floor() as usize;
            let hi = (lo + 1).min(source.len() - 1);
            let f = x - lo as f64;
            (source[lo] * (1.0 - f) + source[hi] * f).max(0.0)
        })
        .collect()
}

fn normalize(weights: &mut [f64]) {
    let sum: f64 = weights
        .iter()
        .copied()
        .filter(|v| v.is_finite() && *v > 0.0)
        .sum();
    if sum <= 0.0 {
        weights.fill(1.0 / weights.len() as f64);
        return;
    }
    for weight in weights {
        if !weight.is_finite() || *weight < 0.0 {
            *weight = 0.0;
        } else {
            *weight /= sum;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f0e_window_formula_rounds_even_counts_up_to_odd() {
        assert_eq!(window_frame_count(240.0, 60.0, 1.0), 5);
        assert_eq!(window_frame_count(120.0, 60.0, 1.0), 3);
        assert_eq!(window_frame_count(60.0, 60.0, 1.0), 1);
        assert_eq!(window_frame_count(240.0, 60.0, 0.5), 3);
        assert_eq!(window_frame_count(60.0, 60.0, 0.25), 1);
    }

    #[test]
    fn weights_are_normalized() {
        for weighting in [
            Weighting::Equal,
            Weighting::Vegas,
            Weighting::Pyramid,
            Weighting::GaussianSym,
            Weighting::Custom {
                weights: vec![1.0, 4.0, 1.0],
            },
        ] {
            let weights = window_weights(&weighting, 5);
            assert_eq!(weights.len(), 5);
            assert!((weights.iter().sum::<f64>() - 1.0).abs() < 1e-12);
        }
    }

    #[test]
    fn pyramid_and_vegas_have_expected_shapes() {
        assert_eq!(
            window_weights(&Weighting::Pyramid, 5),
            vec![1.0 / 9.0, 2.0 / 9.0, 3.0 / 9.0, 2.0 / 9.0, 1.0 / 9.0]
        );
        assert_eq!(
            window_weights(&Weighting::Vegas, 5),
            vec![0.125, 0.25, 0.25, 0.25, 0.125]
        );
    }
}
