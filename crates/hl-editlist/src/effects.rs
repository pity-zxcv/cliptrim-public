use crate::model::{Effect, PunchKind, ShakeParams, TransitionEdge, TransitionKind};

/// Post-transform evaluated for one temporal sample of one output frame.
///
/// Translations are pixels in the source-frame coordinate system. Rotation is
/// radians counter-clockwise. `exposure` is a multiplicative RGB gain applied
/// before LUTs. Scale/rotation pivot around `center_x`/`center_y`, expressed
/// as normalized frame coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TransformSample {
    pub x_px: f64,
    pub y_px: f64,
    pub scale: f64,
    pub rotation_radians: f64,
    pub exposure: f64,
    pub center_x: f64,
    pub center_y: f64,
    /// Radial zoom-blur amplitude in source pixels.
    pub radial_blur_px: f64,
    /// Chromatic-aberration amplitude in source pixels.
    pub chromatic_aberration_px: f64,
}

impl TransformSample {
    pub const IDENTITY: Self = Self {
        x_px: 0.0,
        y_px: 0.0,
        scale: 1.0,
        rotation_radians: 0.0,
        exposure: 1.0,
        center_x: 0.5,
        center_y: 0.5,
        radial_blur_px: 0.0,
        chromatic_aberration_px: 0.0,
    };

    pub fn is_identity(self) -> bool {
        self.x_px == 0.0
            && self.y_px == 0.0
            && self.scale == 1.0
            && self.rotation_radians == 0.0
            && self.exposure == 1.0
            && self.radial_blur_px == 0.0
            && self.chromatic_aberration_px == 0.0
    }

    pub fn add(&mut self, other: Self) {
        self.x_px += other.x_px;
        self.y_px += other.y_px;
        self.scale *= other.scale;
        self.rotation_radians += other.rotation_radians;
        self.exposure *= other.exposure;
        self.center_x = other.center_x;
        self.center_y = other.center_y;
        self.radial_blur_px += other.radial_blur_px;
        self.chromatic_aberration_px += other.chromatic_aberration_px;
    }
}

/// Evaluate all effects at clip-local output time `t` seconds.
///
/// The same function is evaluated independently for every temporal tap of
/// windowed synthesis. That is what gives zoom and shake true motion blur in
/// the averaged frame instead of applying a single static warp after blur.
pub fn evaluate_effects(effects: &[Effect], t: f64, output_fps: f64) -> TransformSample {
    let mut result = TransformSample::IDENTITY;
    for effect in effects {
        result.add(evaluate_effect(effect, t, output_fps));
    }
    result
}

pub fn evaluate_effect(effect: &Effect, t: f64, output_fps: f64) -> TransformSample {
    match effect {
        Effect::Impact {
            at,
            punch,
            punch_kind,
            shake,
            shake_params,
            flash,
            intensity,
            radial_blur,
            chromatic_aberration,
        } => {
            let mut result = TransformSample::IDENTITY;
            let at = at.seconds();
            result.add(punch_transform(
                *punch_kind,
                t - at,
                *punch * *intensity,
                output_fps,
            ));
            result.add(shake_transform(
                shake_params.unwrap_or_default(),
                t - at,
                *shake * *intensity,
            ));
            result.exposure *= flash_exposure(t - at, *flash * *intensity, output_fps);
            result.radial_blur_px +=
                radial_blur_amount(t - at, *radial_blur * *intensity, output_fps);
            result.chromatic_aberration_px +=
                chromatic_aberration_amount(t - at, *chromatic_aberration * *intensity, output_fps);
            result
        }
    }
}

/// Evaluate a cut-crossing transition as an adjustment transform. `phase` is
/// normalized over the overlap (0 at its first output frame, 1 at its end).
/// Impact transitions remain plain crossfades underneath; this transform is
/// applied identically to both sides before they are mixed.
pub fn evaluate_transition(
    transition: &TransitionEdge,
    phase: f64,
    output_fps: f64,
) -> TransformSample {
    if transition.kind != TransitionKind::Impact {
        return TransformSample::IDENTITY;
    }
    let phase = phase.clamp(0.0, 1.0);
    let envelope = (std::f64::consts::PI * phase).sin().max(0.0);
    let intensity = transition.intensity;
    let mut result = TransformSample {
        scale: 1.0 + 0.10 * transition.punch * intensity * envelope,
        exposure: 1.0 + 0.35 * transition.flash * intensity * envelope,
        radial_blur_px: 14.0 * transition.radial_blur * intensity * envelope,
        chromatic_aberration_px: 3.0 * transition.chromatic_aberration * intensity * envelope,
        ..TransformSample::IDENTITY
    };
    if transition.shake * intensity > 0.0 {
        let params = transition.shake_params.unwrap_or_default();
        // 区間プロキシでは duration が切り詰められていても、時間基準は元の長さ（監査 hl#21）。
        let duration = transition
            .segment_progress
            .map(|progress| progress.original_duration_seconds)
            .unwrap_or_else(|| transition.duration.seconds())
            .max(1.0 / output_fps.max(1.0));
        let elapsed = phase * duration;
        let amplitude = params.amplitude_px * transition.shake * intensity * envelope;
        result.x_px +=
            amplitude * params.x * shake_axis(params.seed, elapsed, params.frequency_hz, 0);
        result.y_px +=
            amplitude * params.y * shake_axis(params.seed, elapsed, params.frequency_hz, 1);
        result.rotation_radians += (amplitude
            * params.rotation
            * shake_axis(params.seed, elapsed, params.frequency_hz, 2))
        .to_radians();
    }
    result
}

fn punch_transform(
    kind: PunchKind,
    elapsed: f64,
    strength: f64,
    output_fps: f64,
) -> TransformSample {
    if elapsed < 0.0 || strength == 0.0 || output_fps <= 0.0 {
        return TransformSample::IDENTITY;
    }
    let amount = 0.12 * strength;
    let scale = match kind {
        PunchKind::Impact => {
            let rise = 3.0 / output_fps;
            let fall = 4.0 / output_fps;
            if elapsed < rise {
                1.0 + amount * smoothstep((elapsed / rise).clamp(0.0, 1.0))
            } else if elapsed < rise + fall {
                1.0 + amount * (1.0 - smoothstep(((elapsed - rise) / fall).clamp(0.0, 1.0)))
            } else {
                1.0
            }
        }
        PunchKind::CinematicPush => {
            let duration = 1.0;
            1.0 + amount * smoothstep((elapsed / duration).clamp(0.0, 1.0))
        }
        // Validation rejects this reserved variant. Keep evaluation total so
        // malformed or forward-compatible documents cannot panic here.
        PunchKind::TrackPunch => 1.0,
    };
    TransformSample {
        scale,
        ..TransformSample::IDENTITY
    }
}

fn shake_transform(params: ShakeParams, elapsed: f64, strength: f64) -> TransformSample {
    if elapsed < 0.0
        || elapsed >= params.decay_seconds
        || strength == 0.0
        || params.amplitude_px == 0.0
        || params.decay_seconds <= 0.0
        || params.frequency_hz <= 0.0
    {
        return TransformSample::IDENTITY;
    }
    let progress = (elapsed / params.decay_seconds).clamp(0.0, 1.0);
    // A short attack keeps the first output frame continuous, then a squared
    // linear decay makes `decaySeconds` the true end of the motion.
    let attack = 1.0 - (-elapsed * 48.0).exp();
    let decay = (1.0 - progress) * (1.0 - progress);
    let amplitude = params.amplitude_px * strength * attack * decay;
    let x_axis = shake_axis(params.seed, elapsed, params.frequency_hz, 0);
    let y_axis = shake_axis(params.seed, elapsed, params.frequency_hz, 1);
    let r_axis = shake_axis(params.seed, elapsed, params.frequency_hz, 2);
    TransformSample {
        x_px: amplitude * params.x * x_axis,
        y_px: amplitude * params.y * y_axis,
        // The rotation coefficient is degrees per pixel of base amplitude.
        rotation_radians: (amplitude * params.rotation * r_axis).to_radians(),
        ..TransformSample::IDENTITY
    }
}

fn shake_axis(seed: u64, elapsed: f64, frequency_hz: f64, axis: u64) -> f64 {
    let mut weighted = 0.0;
    let mut weight_sum = 0.0;
    for harmonic in 0..3u64 {
        let weight = 1.0 / (harmonic + 1) as f64;
        let phase_seed = seed
            ^ (axis.wrapping_mul(0x9e37_79b9_7f4a_7c15))
            ^ harmonic.wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let phase = splitmix_unit(phase_seed) * std::f64::consts::TAU;
        let frequency = frequency_hz * (1.0 + harmonic as f64 * 0.37);
        weighted += weight * (std::f64::consts::TAU * frequency * elapsed + phase).sin();
        weight_sum += weight;
    }
    weighted / weight_sum
}

fn splitmix_unit(mut value: u64) -> f64 {
    value = value.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = value;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^= z >> 31;
    (z >> 11) as f64 / ((1u64 << 53) as f64)
}

fn radial_blur_amount(elapsed: f64, strength: f64, output_fps: f64) -> f64 {
    if elapsed < 0.0 || strength == 0.0 || output_fps <= 0.0 {
        return 0.0;
    }
    let duration = (10.0 / output_fps).max(0.12);
    if elapsed >= duration {
        return 0.0;
    }
    let progress = elapsed / duration;
    let attack = smoothstep((elapsed * output_fps).clamp(0.0, 1.0));
    18.0 * strength * attack * (1.0 - progress) * (1.0 - progress)
}

fn chromatic_aberration_amount(elapsed: f64, strength: f64, output_fps: f64) -> f64 {
    if elapsed < 0.0 || strength == 0.0 || output_fps <= 0.0 {
        return 0.0;
    }
    let duration = (8.0 / output_fps).max(0.10);
    if elapsed >= duration {
        return 0.0;
    }
    let progress = elapsed / duration;
    3.5 * strength * (1.0 - progress)
}

fn flash_exposure(elapsed: f64, strength: f64, output_fps: f64) -> f64 {
    if elapsed < 0.0 || strength == 0.0 || output_fps <= 0.0 {
        return 1.0;
    }
    let duration = 2.0 / output_fps;
    if elapsed >= duration {
        return 1.0;
    }
    let progress = (elapsed / duration).clamp(0.0, 1.0);
    1.0 + 0.35 * strength * (1.0 - progress)
}

fn smoothstep(u: f64) -> f64 {
    u * u * (3.0 - 2.0 * u)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RationalTime;

    fn impact() -> Effect {
        Effect::Impact {
            at: RationalTime::new(1, 1),
            punch: 1.0,
            punch_kind: PunchKind::Impact,
            shake: 0.0,
            shake_params: None,
            flash: 0.0,
            intensity: 1.0,
            radial_blur: 0.0,
            chromatic_aberration: 0.0,
        }
    }

    #[test]
    fn impact_punch_reaches_twelve_percent_after_three_frames() {
        let effect = impact();
        let before = evaluate_effect(&effect, 0.999, 60.0);
        let peak = evaluate_effect(&effect, 1.0 + 3.0 / 60.0, 60.0);
        let end = evaluate_effect(&effect, 1.0 + 7.0 / 60.0 + 0.001, 60.0);
        assert_eq!(before.scale, 1.0);
        assert!((peak.scale - 1.12).abs() < 1e-12);
        assert_eq!(end.scale, 1.0);
    }

    #[test]
    fn cinematic_push_ramps_over_one_second_and_holds() {
        let mut effect = impact();
        let Effect::Impact { punch_kind, .. } = &mut effect;
        *punch_kind = PunchKind::CinematicPush;
        let middle = evaluate_effect(&effect, 1.5, 60.0);
        let later = evaluate_effect(&effect, 4.0, 60.0);
        assert!((middle.scale - 1.06).abs() < 1e-12);
        assert!((later.scale - 1.12).abs() < 1e-12);
    }

    #[test]
    fn shake_is_deterministic_and_different_per_seed() {
        let params = ShakeParams::default();
        let a1 = shake_transform(params, 0.2, 1.0);
        let a2 = shake_transform(params, 0.2, 1.0);
        let b = shake_transform(
            ShakeParams {
                seed: params.seed + 1,
                ..params
            },
            0.2,
            1.0,
        );
        assert_eq!(a1, a2);
        assert_ne!(a1.x_px, b.x_px);
        assert!(a1.x_px.abs() <= params.amplitude_px * params.x + 1e-9);
        assert_eq!(
            shake_transform(params, params.decay_seconds + 0.01, 1.0),
            TransformSample::IDENTITY
        );
    }

    #[test]
    fn flash_is_a_two_frame_decayed_pulse() {
        assert!((flash_exposure(0.0, 1.0, 60.0) - 1.35).abs() < 1e-12);
        let one_frame = flash_exposure(1.0 / 60.0, 1.0, 60.0);
        assert!((one_frame - 1.175).abs() < 1e-12);
        assert_eq!(flash_exposure(2.0 / 60.0, 1.0, 60.0), 1.0);
    }
}
