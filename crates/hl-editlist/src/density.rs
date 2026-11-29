use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::model::{EditList, Effect};

/// Counts that make an edit feel too busy, normalized to ten output seconds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EffectDensity {
    pub impact_count: usize,
    pub shake_count: usize,
    pub flash_count: usize,
    pub speed_change_count: usize,
    pub duration_seconds: f64,
    pub effects_per_10_seconds: f64,
    pub shakes_per_10_seconds: f64,
    pub flashes_per_10_seconds: f64,
    pub speed_changes_per_10_seconds: f64,
}

/// Measure effect density over the whole output timeline.
///
/// `speedChangeCount` counts speed-value transitions in timeMaps, not every
/// keyframe. Repeated keys used to hold a plateau do not inflate the count.
pub fn effect_density(edit: &EditList) -> EffectDensity {
    let mut density = EffectDensity::default();
    if let Some(track) = edit.tracks.first() {
        for clip in &track.clips {
            density.duration_seconds += clip
                .time_map
                .output_duration_for_source_duration(clip.source_range.duration.seconds());
            if let Some(transition) = edit
                .transitions
                .iter()
                .find(|transition| transition.after_clip_id == clip.id)
            {
                density.duration_seconds -= transition.duration.seconds();
            }
            density.impact_count += clip.effects.len();
            for effect in &clip.effects {
                let Effect::Impact {
                    shake,
                    flash,
                    intensity,
                    ..
                } = effect;
                if *shake * *intensity > 0.0 {
                    density.shake_count += 1;
                }
                if *flash * *intensity > 0.0 {
                    density.flash_count += 1;
                }
            }
            density.speed_change_count += clip
                .time_map
                .keyframes
                .windows(2)
                .filter(|pair| (pair[0].speed - pair[1].speed).abs() > 1e-6)
                .count();
        }
    }
    if density.duration_seconds > 0.0 {
        let scale = 10.0 / density.duration_seconds;
        density.effects_per_10_seconds = density.impact_count as f64 * scale;
        density.shakes_per_10_seconds = density.shake_count as f64 * scale;
        density.flashes_per_10_seconds = density.flash_count as f64 * scale;
        density.speed_changes_per_10_seconds = density.speed_change_count as f64 * scale;
    }
    density
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        AudioPolicy, Clip, Codec, ColorSpace, Ease, EncoderKind, FrameSynthesis, OutputSettings,
        Project, PunchKind, RationalRate, RationalTime, SCHEMA_VERSION, Source, SourceType,
        SpeedKeyframe, TimeMap, TimeRange, Track, TrackKind,
    };

    #[test]
    fn density_counts_impacts_and_speed_transitions_per_ten_seconds() {
        let edit = EditList {
            schema_version: SCHEMA_VERSION,
            project: Project {
                output: OutputSettings {
                    width: 1920,
                    height: 1080,
                    fps: RationalRate::FPS_60,
                    codec: Codec::H264,
                    bitrate: 1_000_000,
                    encoder: EncoderKind::Hardware,
                    ..Default::default()
                },
                audio_policy: AudioPolicy::Mute,
                lut: None,
            },
            sources: vec![Source {
                id: "s".into(),
                path: "s.mp4".into(),
                fps: 60.0,
                width: 1920,
                height: 1080,
                duration: RationalTime::new(20, 1),
                color_space: ColorSpace::Bt709Limited,
                source_type: SourceType::ReplayPov,
            }],
            markers: Vec::new(),
            tracks: vec![Track {
                id: "v".into(),
                kind: TrackKind::Video,
                clips: vec![Clip {
                    id: "c".into(),
                    source_id: "s".into(),
                    source_range: TimeRange {
                        start: RationalTime::ZERO,
                        duration: RationalTime::new(20, 1),
                    },
                    time_map: TimeMap {
                        keyframes: vec![
                            SpeedKeyframe {
                                t: RationalTime::ZERO,
                                speed: 2.0,
                                ease: Ease::Linear,
                            },
                            SpeedKeyframe {
                                t: RationalTime::new(2, 1),
                                speed: 2.0,
                                ease: Ease::Linear,
                            },
                            SpeedKeyframe {
                                t: RationalTime::new(4, 1),
                                speed: 0.5,
                                ease: Ease::Linear,
                            },
                        ],
                        output_offset: RationalTime::ZERO,
                    },
                    frame_synthesis: FrameSynthesis::Nearest,
                    effects: vec![
                        Effect::Impact {
                            at: RationalTime::ZERO,
                            punch: 1.0,
                            punch_kind: PunchKind::Impact,
                            shake: 0.5,
                            shake_params: None,
                            flash: 0.0,
                            intensity: 1.0,
                            radial_blur: 0.0,
                            chromatic_aberration: 0.0,
                        },
                        Effect::Impact {
                            at: RationalTime::new(1, 1),
                            punch: 1.0,
                            punch_kind: PunchKind::Impact,
                            shake: 0.0,
                            shake_params: None,
                            flash: 0.7,
                            intensity: 1.0,
                            radial_blur: 0.0,
                            chromatic_aberration: 0.0,
                        },
                    ],
                    interpolate: None,
                    lut: None,
                    analysis_ref: None,
                }],
            }],
            audio_tracks: Vec::new(),
            transitions: Vec::new(),
            sfx_events: Vec::new(),
            delivery: None,
            smart_render: None,
        };
        let density = effect_density(&edit);
        assert_eq!(density.impact_count, 2);
        assert_eq!(density.shake_count, 1);
        assert_eq!(density.flash_count, 1);
        assert_eq!(density.speed_change_count, 1);
        assert!(density.duration_seconds > 20.0);
        assert!(density.effects_per_10_seconds < 1.0);
        assert!(density.speed_changes_per_10_seconds > 0.0);
    }
}
