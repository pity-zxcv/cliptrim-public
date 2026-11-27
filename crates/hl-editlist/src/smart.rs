use serde::{Deserialize, Serialize};

use crate::model::{Codec, ColorSpace, EditList, FrameSynthesis, SmartRender};

/// Probed media facts needed for packet-copy decisions. This type is input to
/// the pure evaluator so GUI, MCP, and renderer make the same decision without
/// the schema crate depending on Windows or MP4 parsing code.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SmartRenderSourceInfo {
    pub source_id: String,
    pub fps: f64,
    pub width: u32,
    pub height: u32,
    pub frame_count: u64,
    pub codec: String,
    pub profile: String,
    pub color_space: ColorSpace,
    /// Keyframe positions in presentation-frame units.
    pub keyframes: Vec<u64>,
    /// Copying an arbitrary presentation range through reordering is not safe;
    /// Phase 4 accepts only streams without B-frame reordering.
    pub has_b_frames: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SmartRenderBlockReason {
    SmartRenderOff,
    MissingSourceProbe,
    ProcessedClip,
    NonUnitSpeed,
    NonNearestSynthesis,
    OutputFpsMismatch,
    OutputSizeMismatch,
    CodecMismatch,
    ProfileMismatch,
    ColorSpaceMismatch,
    NonFrameAlignedRange,
    BFrameReordering,
    StartNotKeyframe,
    EndNotKeyframe,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SmartRenderBlock {
    pub code: SmartRenderBlockReason,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SmartRenderClipDecision {
    pub clip_id: String,
    pub source_id: String,
    pub copy: bool,
    pub blocks: Vec<SmartRenderBlock>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SmartRenderEvaluation {
    pub mode: SmartRender,
    pub copy_clips: usize,
    pub total_clips: usize,
    pub clips: Vec<SmartRenderClipDecision>,
}

impl SmartRenderEvaluation {
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::to_value(self).expect("smart-render evaluation must serialize")
    }
}

/// Evaluate packet-copy eligibility clip by clip.
///
/// `expected_output_profile` is optional because the pure schema cannot know
/// which H.264 profile the platform encoder will produce. The renderer passes
/// the measured profile when mixing copied and re-encoded segments; GUI/MCP
/// callers that only need the media/edit prerequisites may pass `None`.
pub fn evaluate_smart_render(
    edit: &EditList,
    probes: &[SmartRenderSourceInfo],
    expected_output_profile: Option<&str>,
) -> SmartRenderEvaluation {
    let mode = edit.smart_render.unwrap_or(SmartRender::Off);
    let mut decisions = Vec::new();
    for clip in edit.tracks.first().map(|t| &t.clips[..]).unwrap_or(&[]) {
        let mut blocks = Vec::new();
        if mode == SmartRender::Off {
            push_block(
                &mut blocks,
                SmartRenderBlockReason::SmartRenderOff,
                "smartRender is off",
            );
        }
        let Some(probe) = probes.iter().find(|p| p.source_id == clip.source_id) else {
            push_block(
                &mut blocks,
                SmartRenderBlockReason::MissingSourceProbe,
                format!(
                    "no probed keyframe/codec information for source '{}'",
                    clip.source_id
                ),
            );
            decisions.push(decision(clip, blocks));
            continue;
        };

        if clip.frame_synthesis != FrameSynthesis::Nearest {
            push_block(
                &mut blocks,
                SmartRenderBlockReason::NonNearestSynthesis,
                "frameSynthesis is not nearest",
            );
        }
        if !clip.effects.is_empty()
            || clip.interpolate.is_some()
            || clip.lut.is_some()
            || edit.project.lut.is_some()
            || !edit.audio_tracks.is_empty()
        {
            push_block(
                &mut blocks,
                SmartRenderBlockReason::ProcessedClip,
                "clip/project uses effects, interpolation, a LUT, or additional audio tracks",
            );
        }
        if !clip.time_map.keyframes.is_empty()
            && !clip.time_map.keyframes.iter().all(|key| key.speed == 1.0)
        {
            push_block(
                &mut blocks,
                SmartRenderBlockReason::NonUnitSpeed,
                "timeMap speed is not exactly 1.0 throughout the clip",
            );
        }

        let output = &edit.project.output;
        if (probe.fps - output.fps.fps()).abs() > 1e-6 {
            push_block(
                &mut blocks,
                SmartRenderBlockReason::OutputFpsMismatch,
                format!(
                    "source fps {:.6} does not match output fps {:.6}",
                    probe.fps,
                    output.fps.fps()
                ),
            );
        }
        if probe.width != output.width || probe.height != output.height {
            push_block(
                &mut blocks,
                SmartRenderBlockReason::OutputSizeMismatch,
                format!(
                    "source size {}x{} does not match output size {}x{}",
                    probe.width, probe.height, output.width, output.height
                ),
            );
        }
        let output_codec = match output.codec {
            Codec::H264 => "h264",
            Codec::Hevc => "hevc",
        };
        if !probe.codec.eq_ignore_ascii_case(output_codec) {
            push_block(
                &mut blocks,
                SmartRenderBlockReason::CodecMismatch,
                format!(
                    "source codec '{}' does not match output codec '{output_codec}'",
                    probe.codec
                ),
            );
        }
        if let Some(expected) = expected_output_profile
            && !profiles_equal(&probe.profile, expected)
        {
            push_block(
                &mut blocks,
                SmartRenderBlockReason::ProfileMismatch,
                format!(
                    "source profile '{}' does not match output profile '{expected}'",
                    probe.profile
                ),
            );
        }
        if probe.color_space != ColorSpace::Bt709Limited {
            push_block(
                &mut blocks,
                SmartRenderBlockReason::ColorSpaceMismatch,
                "source color space is not BT.709 limited, which is the renderer's output color space",
            );
        }
        if probe.has_b_frames {
            push_block(
                &mut blocks,
                SmartRenderBlockReason::BFrameReordering,
                "source uses B-frame reordering",
            );
        }

        let fps = probe.fps;
        let start = exact_frame(clip.source_range.start.seconds() * fps);
        let duration = exact_frame(clip.source_range.duration.seconds() * fps);
        if let (Some(start), Some(duration)) = (start, duration) {
            let end = start.saturating_add(duration);
            if !probe.keyframes.contains(&start) {
                push_block(
                    &mut blocks,
                    SmartRenderBlockReason::StartNotKeyframe,
                    format!("source frame {start} at the cut start is not a keyframe"),
                );
            }
            if end < probe.frame_count && !probe.keyframes.contains(&end) {
                push_block(
                    &mut blocks,
                    SmartRenderBlockReason::EndNotKeyframe,
                    format!("source frame {end} at the cut end is not a keyframe"),
                );
            }
        } else {
            push_block(
                &mut blocks,
                SmartRenderBlockReason::NonFrameAlignedRange,
                "sourceRange start/duration is not exactly on source frame boundaries",
            );
        }
        decisions.push(decision(clip, blocks));
    }
    let copy_clips = decisions.iter().filter(|d| d.copy).count();
    SmartRenderEvaluation {
        mode,
        copy_clips,
        total_clips: decisions.len(),
        clips: decisions,
    }
}

fn decision(clip: &crate::model::Clip, blocks: Vec<SmartRenderBlock>) -> SmartRenderClipDecision {
    SmartRenderClipDecision {
        clip_id: clip.id.clone(),
        source_id: clip.source_id.clone(),
        copy: blocks.is_empty(),
        blocks,
    }
}

fn push_block(
    blocks: &mut Vec<SmartRenderBlock>,
    code: SmartRenderBlockReason,
    message: impl Into<String>,
) {
    blocks.push(SmartRenderBlock {
        code,
        message: message.into(),
    });
}

fn exact_frame(position: f64) -> Option<u64> {
    if !position.is_finite() || position < 0.0 {
        return None;
    }
    let rounded = position.round();
    if (position - rounded).abs() <= 1e-6 {
        Some(rounded as u64)
    } else {
        None
    }
}

fn profiles_equal(a: &str, b: &str) -> bool {
    normalize_profile(a) == normalize_profile(b)
}

fn normalize_profile(profile: &str) -> String {
    // Codec profile and level are separate concepts. The probes used by the
    // renderer have the form "profile_idc 66 level 52"; compare the profile
    // idc here and leave exact SPS/PPS compatibility to the packet mux.
    let lower = profile.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("profile_idc")
        && let Some(idc) = rest
            .split_whitespace()
            .next()
            .and_then(|v| v.trim().parse::<u32>().ok())
    {
        return format!("profile_idc:{idc}");
    }
    lower
        .split("level")
        .next()
        .unwrap_or(&lower)
        .replace([' ', '-', '_'], "")
        .replace("profileidc", "profile")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        AudioPolicy, AudioTrack, Clip, EncoderKind, OutputSettings, Project, RationalRate,
        RationalTime, Source, SourceType, TimeMap, TimeRange, Track, TrackKind,
    };

    fn info() -> SmartRenderSourceInfo {
        SmartRenderSourceInfo {
            source_id: "src".into(),
            fps: 60.0,
            width: 1920,
            height: 1080,
            frame_count: 240,
            codec: "h264".into(),
            profile: "baseline".into(),
            color_space: ColorSpace::Bt709Limited,
            keyframes: vec![0, 60, 120, 180],
            has_b_frames: false,
        }
    }

    fn edit(speed: f64) -> EditList {
        EditList {
            schema_version: 1,
            project: Project {
                output: OutputSettings {
                    width: 1920,
                    height: 1080,
                    fps: RationalRate::FPS_60,
                    codec: Codec::H264,
                    bitrate: 12_000_000,
                    encoder: EncoderKind::Hardware,
                },
                audio_policy: AudioPolicy::Mute,
                lut: None,
            },
            sources: vec![Source {
                id: "src".into(),
                path: "in.mp4".into(),
                fps: 60.0,
                width: 1920,
                height: 1080,
                duration: RationalTime::new(4, 1),
                color_space: ColorSpace::Bt709Limited,
                source_type: SourceType::LiveRecording,
            }],
            markers: Vec::new(),
            tracks: vec![Track {
                id: "video".into(),
                kind: TrackKind::Video,
                clips: vec![Clip {
                    id: "clip".into(),
                    source_id: "src".into(),
                    source_range: TimeRange {
                        start: RationalTime::ZERO,
                        duration: RationalTime::new(1, 1),
                    },
                    time_map: TimeMap::constant(speed),
                    frame_synthesis: FrameSynthesis::Nearest,
                    effects: Vec::new(),
                    interpolate: None,
                    lut: None,
                    analysis_ref: None,
                }],
            }],
            audio_tracks: Vec::new(),
            delivery: None,
            smart_render: Some(SmartRender::Auto),
        }
    }

    #[test]
    fn keyframe_aligned_unprocessed_clip_is_copyable() {
        let evaluation = evaluate_smart_render(&edit(1.0), &[info()], Some("baseline"));
        assert_eq!(evaluation.copy_clips, 1);
        assert!(evaluation.clips[0].copy);
        assert!(evaluation.to_json()["clips"][0]["copy"].as_bool().unwrap());
    }

    #[test]
    fn speed_and_bad_end_boundary_are_reported() {
        let mut edit = edit(1.5);
        edit.tracks[0].clips[0].source_range.duration = RationalTime::new(5, 6);
        let evaluation = evaluate_smart_render(&edit, &[info()], Some("baseline"));
        let codes: Vec<_> = evaluation.clips[0].blocks.iter().map(|b| b.code).collect();
        assert!(codes.contains(&SmartRenderBlockReason::NonUnitSpeed));
        assert!(codes.contains(&SmartRenderBlockReason::EndNotKeyframe));
    }

    #[test]
    fn additional_audio_tracks_block_packet_copy() {
        let mut edit = edit(1.0);
        edit.audio_tracks.push(AudioTrack {
            id: "music".into(),
            path: "music.wav".into(),
            start: RationalTime::ZERO,
            source_start: RationalTime::ZERO,
            duration: None,
            volume: 1.0,
            fade_in: RationalTime::ZERO,
            fade_out: RationalTime::ZERO,
            ducking: Vec::new(),
        });
        let evaluation = evaluate_smart_render(&edit, &[info()], Some("baseline"));
        assert!(!evaluation.clips[0].copy);
        assert!(
            evaluation.clips[0]
                .blocks
                .iter()
                .any(|block| block.code == SmartRenderBlockReason::ProcessedClip)
        );
    }

    #[test]
    fn off_mode_never_copies() {
        let mut edit = edit(1.0);
        edit.smart_render = Some(SmartRender::Off);
        let evaluation = evaluate_smart_render(&edit, &[info()], None);
        assert!(!evaluation.clips[0].copy);
        assert_eq!(
            evaluation.clips[0].blocks[0].code,
            SmartRenderBlockReason::SmartRenderOff
        );
    }
}
