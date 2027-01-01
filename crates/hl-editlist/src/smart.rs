use serde::{Deserialize, Serialize};

use crate::model::{Codec, ColorSpace, EditList, FrameSynthesis, OutputTransfer, SmartRender};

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
    /// Keyframes at which a copied stream can start. Open-GOP random-access
    /// points are included: leading pictures before their presentation time
    /// belong to the re-encoded head and are omitted from the copied packets.
    /// `None` means every keyframe is usable, matching pre-B-frame probes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_start_keyframes: Option<Vec<u64>>,
    /// Presentation positions at which a copied stream can end without a
    /// forward-reference or reordering break. Reordered streams can use
    /// aligned positions inside a GOP as well as the first leading-picture
    /// position of an open GOP. `None` means the keyframe list, matching
    /// pre-B-frame probes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_end_boundaries: Option<Vec<u64>>,
    /// Whether compressed timestamps reorder presentation relative to decode
    /// order. B frames no longer block copying by themselves; the boundary
    /// lists above describe where copying is safe.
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
    /// prerequisite (codec, size, effects, speed, color, or frame alignment)
    /// already prevents smart rendering, and also when the
    /// selected range contains no complete copyable GOP span.
    pub bridge_possible: bool,
    /// Source-duration seconds that GOP bridging has to re-encode at the two
    /// edge GOPs. Fully copyable clips report zero.
    pub bridge_reencode_seconds: f64,
    /// Whether the source uses presentation reordering (normally B frames).
    #[serde(default)]
    pub has_b_frames: bool,
    /// Additional source frames that must be re-encoded because reordering or
    /// open-GOP leading pictures make the nominal keyframe-boundary bridge
    /// unsafe. This is the expanded minus nominal edge re-encode length.
    #[serde(default)]
    pub bridge_expansion_frames: u64,
    /// `bridge_expansion_frames` expressed in source-duration seconds.
    #[serde(default)]
    pub bridge_expansion_seconds: f64,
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
            decisions.push(decision(clip, false, BridgeMetrics::default(), blocks));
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
            || !edit.transitions.is_empty()
            || edit.delivery.is_some()
            || !edit.sfx_events.is_empty()
        {
            push_block(
                &mut blocks,
                SmartRenderBlockReason::ProcessedClip,
                "clip/project uses effects, interpolation, a LUT, additional audio tracks, or SFX",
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
            Codec::Av1 => "av1",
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
        if output.codec == Codec::Av1 {
            push_block(
                &mut blocks,
                SmartRenderBlockReason::CodecMismatch,
                "AV1 compressed packet copy is not implemented; AV1 output uses full re-encode",
            );
        }
        if output.bit_depth != 8 || output.transfer != OutputTransfer::Sdr {
            push_block(
                &mut blocks,
                SmartRenderBlockReason::ColorSpaceMismatch,
                "10-bit or HDR output cannot be produced by compressed packet copy",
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
        let fps = probe.fps;
        let frame_tolerance = 1.0e-6 * fps + 1.0e-9;
        let start = exact_frame(clip.source_range.start.seconds() * fps, frame_tolerance);
        let duration = exact_frame(clip.source_range.duration.seconds() * fps, frame_tolerance);
        let copy_start_keyframes = probe
            .copy_start_keyframes
            .clone()
            .unwrap_or_else(|| probe.keyframes.clone());
        let copy_end_boundaries = probe
            .copy_end_boundaries
            .clone()
            .unwrap_or_else(|| probe.keyframes.clone());
        if let (Some(start), Some(duration)) = (start, duration) {
            let end = start.saturating_add(duration);
            if !copy_start_keyframes.contains(&start) {
                push_block(
                    &mut blocks,
                    SmartRenderBlockReason::StartNotKeyframe,
                    format!("source frame {start} at the cut start is not a copy-safe keyframe"),
                );
            }
            if end > probe.frame_count {
                push_block(
                    &mut blocks,
                    SmartRenderBlockReason::EndNotKeyframe,
                    format!(
                        "source range ends at frame {end}, beyond probed frame count {}",
                        probe.frame_count
                    ),
                );
            } else if end < probe.frame_count && !copy_end_boundaries.contains(&end) {
                push_block(
                    &mut blocks,
                    SmartRenderBlockReason::EndNotKeyframe,
                    format!("source frame {end} at the cut end is not a copy-safe boundary"),
                );
            }
        } else {
            push_block(
                &mut blocks,
                SmartRenderBlockReason::NonFrameAlignedRange,
                "sourceRange start/duration is not exactly on source frame boundaries",
            );
        }
        let bridge = bridge_metrics(probe, &blocks, start, duration);
        decisions.push(decision(clip, probe.has_b_frames, bridge, blocks));
    }
    let copy_clips = decisions.iter().filter(|d| d.copy).count();
    SmartRenderEvaluation {
        mode,
        copy_clips,
        total_clips: decisions.len(),
        clips: decisions,
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct BridgeMetrics {
    possible: bool,
    reencode_seconds: f64,
    expansion_frames: u64,
    expansion_seconds: f64,
}

fn decision(
    clip: &crate::model::Clip,
    has_b_frames: bool,
    bridge: BridgeMetrics,
    blocks: Vec<SmartRenderBlock>,
) -> SmartRenderClipDecision {
    SmartRenderClipDecision {
        clip_id: clip.id.clone(),
        source_id: clip.source_id.clone(),
        copy: blocks.is_empty(),
        bridge_possible: bridge.possible,
        bridge_reencode_seconds: bridge.reencode_seconds,
        has_b_frames,
        bridge_expansion_frames: bridge.expansion_frames,
        bridge_expansion_seconds: bridge.expansion_seconds,
        blocks,
    }
}

fn sorted_unique(values: &[u64]) -> Vec<u64> {
    let mut values = values.to_vec();
    values.sort_unstable();
    values.dedup();
    values
}

/// Plan the copyable presentation span for one cut. `end_boundaries` does not
/// need to contain EOF; the final frame of the stream is always a safe end.
/// Returns `(copy_start, copy_end, edge_reencode_frames)`.
fn copy_span(
    start: u64,
    end: u64,
    frame_count: u64,
    start_keyframes: &[u64],
    end_boundaries: &[u64],
) -> Option<(u64, u64, u64)> {
    let copy_start = start_keyframes
        .iter()
        .copied()
        .find(|keyframe| *keyframe >= start)
        .unwrap_or(frame_count);
    let copy_end = if end == frame_count || end_boundaries.contains(&end) {
        end
    } else {
        end_boundaries
            .iter()
            .copied()
            .filter(|boundary| *boundary <= end)
            .max()
            .unwrap_or(0)
    };
    if copy_end <= copy_start {
        return None;
    }
    let bridge_frames = copy_start.saturating_sub(start) + end.saturating_sub(copy_end);
    Some((copy_start, copy_end, bridge_frames))
}

fn bridge_metrics(
    probe: &SmartRenderSourceInfo,
    blocks: &[SmartRenderBlock],
    start: Option<u64>,
    duration: Option<u64>,
) -> BridgeMetrics {
    // GOP bridging only has to answer copy-boundary failures. Every other
    // block means the range must go through the ordinary renderer instead. A
    // clip with no blocks is already fully copyable and does not need a bridge.
    if blocks.is_empty()
        || !blocks.iter().all(|block| {
            matches!(
                block.code,
                SmartRenderBlockReason::StartNotKeyframe | SmartRenderBlockReason::EndNotKeyframe
            )
        })
    {
        return BridgeMetrics::default();
    }
    let (Some(start), Some(duration)) = (start, duration) else {
        return BridgeMetrics::default();
    };
    if duration == 0 {
        return BridgeMetrics::default();
    }
    let end = start.saturating_add(duration);
    if end > probe.frame_count {
        return BridgeMetrics::default();
    }

    let keyframes = sorted_unique(&probe.keyframes);
    let start_keyframes = probe
        .copy_start_keyframes
        .as_deref()
        .map(sorted_unique)
        .unwrap_or_else(|| keyframes.clone());
    let end_boundaries = probe
        .copy_end_boundaries
        .as_deref()
        .map(sorted_unique)
        .unwrap_or_else(|| keyframes.clone());
    let Some((_, _, bridge_frames)) = copy_span(
        start,
        end,
        probe.frame_count,
        &start_keyframes,
        &end_boundaries,
    ) else {
        return BridgeMetrics::default();
    };
    let nominal_frames = copy_span(start, end, probe.frame_count, &keyframes, &keyframes)
        .map(|(_, _, frames)| frames)
        .unwrap_or(bridge_frames);
    let expansion_frames = bridge_frames.saturating_sub(nominal_frames);
    BridgeMetrics {
        possible: true,
        reencode_seconds: bridge_frames as f64 / probe.fps,
        expansion_frames,
        expansion_seconds: expansion_frames as f64 / probe.fps,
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

fn exact_frame(position: f64, tolerance: f64) -> Option<u64> {
    if !position.is_finite() || position < 0.0 {
        return None;
    }
    let rounded = position.round();
    if (position - rounded).abs() <= tolerance {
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
            copy_start_keyframes: None,
            copy_end_boundaries: None,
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
            transitions: Vec::new(),
            sfx_events: Vec::new(),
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
    fn bframe_copy_safe_boundaries_allow_copying_reordered_spans() {
        let mut probe = info();
        probe.has_b_frames = true;
        probe.copy_start_keyframes = Some(vec![0, 60, 120]);
        probe.copy_end_boundaries = Some(vec![59, 119]);
        let mut edit = edit(1.0);
        edit.tracks[0].clips[0].source_range.start = RationalTime::new(60, 60);
        edit.tracks[0].clips[0].source_range.duration = RationalTime::new(59, 60);
        let evaluation = evaluate_smart_render(&edit, &[probe], None);
        let clip = &evaluation.clips[0];
        assert!(clip.copy);
        assert!(clip.has_b_frames);
        assert_eq!(evaluation.to_json()["clips"][0]["hasBFrames"], true);
    }

    #[test]
    fn open_gop_bridge_expansion_is_reported_as_json() {
        let mut probe = info();
        probe.has_b_frames = true;
        probe.copy_start_keyframes = Some(vec![0, 60, 120]);
        probe.copy_end_boundaries = Some(vec![59, 119]);
        let mut edit = edit(1.0);
        edit.tracks[0].clips[0].source_range.start = RationalTime::new(20, 60);
        edit.tracks[0].clips[0].source_range.duration = RationalTime::new(100, 60);
        let evaluation = evaluate_smart_render(&edit, &[probe], None);
        let clip = &evaluation.clips[0];
        assert!(!clip.copy);
        assert!(clip.bridge_possible);
        assert!((clip.bridge_reencode_seconds - 41.0 / 60.0).abs() < 1e-9);
        assert_eq!(clip.bridge_expansion_frames, 1);
        let json = evaluation.to_json();
        assert_eq!(json["clips"][0]["hasBFrames"], true);
        assert_eq!(json["clips"][0]["bridgeExpansionFrames"], 1);
        assert!(
            (json["clips"][0]["bridgeExpansionSeconds"].as_f64().unwrap() - 1.0 / 60.0).abs()
                < 1e-9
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
