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

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SmartRenderClipDecision {
    pub clip_id: String,
    pub source_id: String,
    pub copy: bool,
    /// Whether the clip can use GOP-bridge partial re-encoding when its cut
    /// points do not land on keyframes. This is false when a non-keyframe
    /// prerequisite (codec, size, effects, speed, color, B-frame ordering, or
    /// frame alignment) already prevents smart rendering, and also when the
    /// selected range contains no complete copyable GOP span.
    pub bridge_possible: bool,
    /// Source-duration seconds that GOP bridging has to re-encode at the two
    /// edge GOPs. Fully copyable clips report zero.
    pub bridge_reencode_seconds: f64,
    pub blocks: Vec<SmartRenderBlock>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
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
            decisions.push(decision(clip, false, 0.0, blocks));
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
        // Profile and SPS/PPS differences between copied and re-encoded
        // portions are representable with multiple sample descriptions in the
        // packet mux. They are not a hard copy/bridge block anymore; keeping
        // the measured output profile in this function signature preserves
        // compatibility with callers and older reports.
        let _ = expected_output_profile;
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
        let (bridge_possible, bridge_reencode_seconds) =
            bridge_metrics(probe, &blocks, start, duration);
        decisions.push(decision(
            clip,
            bridge_possible,
            bridge_reencode_seconds,
            blocks,
        ));
    }
    let copy_clips = decisions.iter().filter(|d| d.copy).count();
    SmartRenderEvaluation {
        mode,
        copy_clips,
        total_clips: decisions.len(),
        clips: decisions,
    }
}

fn decision(
    clip: &crate::model::Clip,
    bridge_possible: bool,
    bridge_reencode_seconds: f64,
    blocks: Vec<SmartRenderBlock>,
) -> SmartRenderClipDecision {
    SmartRenderClipDecision {
        clip_id: clip.id.clone(),
        source_id: clip.source_id.clone(),
        copy: blocks.is_empty(),
        bridge_possible,
        bridge_reencode_seconds,
        blocks,
    }
}

fn bridge_metrics(
    probe: &SmartRenderSourceInfo,
    blocks: &[SmartRenderBlock],
    start: Option<u64>,
    duration: Option<u64>,
) -> (bool, f64) {
    // GOP bridging only has to answer keyframe-boundary failures. Every other
    // block means the range must go through the ordinary renderer instead. A
    // clip with no blocks is already fully copyable and does not need a bridge.
    if blocks.is_empty() {
        return (false, 0.0);
    }
    if !blocks.iter().all(|block| {
        matches!(
            block.code,
            SmartRenderBlockReason::StartNotKeyframe | SmartRenderBlockReason::EndNotKeyframe
        )
    }) {
        return (false, 0.0);
    }
    let (Some(start), Some(duration)) = (start, duration) else {
        return (false, 0.0);
    };
    if duration == 0 {
        return (false, 0.0);
    }
    let end = start.saturating_add(duration);
    if end > probe.frame_count {
        return (false, 0.0);
    }
    let mut keyframes = probe.keyframes.clone();
    keyframes.sort_unstable();
    keyframes.dedup();
    let copy_start = keyframes
        .iter()
        .copied()
        .find(|keyframe| *keyframe >= start)
        .unwrap_or(probe.frame_count);
    // At a keyframe boundary the copy ends before that keyframe. At EOF the
    // compressed GOP is complete even though no next keyframe exists.
    let copy_end = if end == probe.frame_count || keyframes.contains(&end) {
        end
    } else {
        keyframes
            .iter()
            .copied()
            .filter(|keyframe| *keyframe <= end)
            .max()
            .unwrap_or(0)
    };
    let copy_frames = copy_end.saturating_sub(copy_start);
    if copy_frames == 0 {
        return (false, 0.0);
    }
    let bridge_frames = copy_start.saturating_sub(start) + end.saturating_sub(copy_end);
    (true, bridge_frames as f64 / probe.fps)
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
                    ..Default::default()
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
    fn gop_bridge_metrics_are_reported_as_json() {
        let mut edit = edit(1.0);
        edit.tracks[0].clips[0].source_range.start = RationalTime::new(20, 60);
        edit.tracks[0].clips[0].source_range.duration = RationalTime::new(150, 60);
        let evaluation = evaluate_smart_render(&edit, &[info()], Some("baseline"));
        let clip = &evaluation.clips[0];
        assert!(!clip.copy);
        assert!(clip.bridge_possible);
        assert!((clip.bridge_reencode_seconds - 1.5).abs() < 1e-9);
        let json = evaluation.to_json();
        assert_eq!(json["clips"][0]["bridgePossible"].as_bool(), Some(true));
        assert_eq!(
            json["clips"][0]["bridgeReencodeSeconds"].as_f64(),
            Some(1.5)
        );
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
