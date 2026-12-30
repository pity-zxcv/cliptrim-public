//! Delivery-mode comparison previews.

use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow};
use cliptrim_storage::atomic_json;
use hl_analysis::{RgbFrame, extract_video_frames, write_rgb_png};
use hl_editlist::{
    Delivery, DeliveryAspect, DeliveryMode, EditList, RationalRate, rebase_editlist_paths,
    timeline_duration, validate_editlist,
};
use hl_render::render::{RenderOptions, render_editlist};
use rmcp::handler::server::wrapper::Json;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::tool_support::{
    ToolError, editlist_validation_error, err, invalid_input, read_analysis_document,
    read_editlist, segment_editlist, validation_json,
};

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PreviewDeliveryModesInput {
    pub editlist_path: String,
    /// Output-timeline kill time. When omitted, the strongest kill/hit/fire event referenced by clip analysisRef is used.
    pub time: Option<f64>,
    /// Artifact directory for the two short MP4s, extracted frames, and side-by-side PNG.
    pub output_dir: Option<String>,
    /// Even preview width. Default 270.
    pub width: Option<u32>,
    /// Even preview height. Default 480, making the default comparison vertical 9:16.
    pub height: Option<u32>,
    /// Preview fps 1..=30. Default 15.
    pub fps: Option<f64>,
    /// Short segment duration 0.2..=2.0 seconds. Default 0.6.
    pub duration_seconds: Option<f64>,
}

fn representative_kill_time(edit: &EditList, editlist_path: &Path) -> Option<f64> {
    let base = editlist_path.parent().unwrap_or_else(|| Path::new("."));
    let clip_starts = hl_editlist::clip_start_times(edit);
    let track = edit.tracks.first()?;
    let mut best: Option<(f64, f64)> = None;
    for (clip_index, clip) in track.clips.iter().enumerate() {
        let Some(analysis_ref) = &clip.analysis_ref else {
            continue;
        };
        let analysis_path = base.join(&analysis_ref.path);
        let Ok(analysis) = read_analysis_document(&analysis_path) else {
            continue;
        };
        let clip_start = clip_starts.get(clip_index).copied().unwrap_or(0.0);
        for event in &analysis.events {
            let kind = event.kind.to_ascii_lowercase();
            if !(kind.contains("kill") || kind.contains("hit") || kind.contains("fire")) {
                continue;
            }
            let source_offset = event.time - clip.source_range.start.seconds();
            if source_offset < 0.0 || source_offset > clip.source_range.duration.seconds() {
                continue;
            }
            let output_time = clip_start + clip.time_map.invert(source_offset);
            if best.is_none_or(|(_, confidence)| event.confidence > confidence) {
                best = Some((output_time, event.confidence));
            }
        }
    }
    best.map(|(time, _)| time)
}

fn compose_side_by_side(left: &RgbFrame, right: &RgbFrame) -> RgbFrame {
    let height = left.height.max(right.height);
    let width = left.width + right.width;
    let mut rgb = vec![10u8; width as usize * height as usize * 3];
    for (frame, x_offset) in [(left, 0usize), (right, left.width as usize)] {
        for y in 0..frame.height as usize {
            for x in 0..frame.width as usize {
                let src = (y * frame.width as usize + x) * 3;
                let dst = (y * width as usize + x_offset + x) * 3;
                rgb[dst..dst + 3].copy_from_slice(&frame.rgb[src..src + 3]);
            }
        }
    }
    RgbFrame { width, height, rgb }
}

struct ModeFrameSpec<'a> {
    edit: &'a EditList,
    editlist_path: &'a Path,
    output_dir: &'a Path,
    start: f64,
    end: f64,
    width: u32,
    height: u32,
    fps: f64,
    mode: DeliveryMode,
}

fn render_mode_frame(spec: &ModeFrameSpec<'_>) -> Result<(PathBuf, PathBuf, Value, RgbFrame)> {
    let ModeFrameSpec {
        edit,
        editlist_path,
        output_dir,
        start,
        end,
        width,
        height,
        fps,
        mode,
    } = *spec;
    let mode_name = match mode {
        DeliveryMode::CropCenter => "crop-center",
        DeliveryMode::FitOverBlur => "fit-over-blur",
    };
    let (mut segment, segment_start_seconds) = segment_editlist(edit, start, end)?;
    segment.project.output.bitrate = segment.project.output.bitrate.min(2_000_000);
    let vertical = height >= width;
    segment.delivery = Some(Delivery {
        aspect: if vertical {
            DeliveryAspect::Vertical9x16
        } else {
            DeliveryAspect::Wide16x9
        },
        mode,
    });
    // The authored EditList may be horizontal 16:9, but delivery-aspect and
    // output dimensions are validated together. This preview intentionally
    // renders a temporary in-memory variant: its file on disk is a generated
    // artifact, never the authored EditList. Give the variant schema-valid
    // dimensions matching the requested comparison orientation; RenderOptions
    // overrides then shrink the actual encode to the small proxy size.
    if vertical {
        segment.project.output.width = 1080;
        segment.project.output.height = 1920;
    } else {
        segment.project.output.width = 1920;
        segment.project.output.height = 1080;
    }
    let original_base = editlist_path.parent().unwrap_or_else(|| Path::new("."));
    rebase_editlist_paths(&mut segment, original_base, output_dir);
    let segment_path = output_dir.join(format!("delivery-{mode_name}.editlist.json"));
    let mp4_path = output_dir.join(format!("delivery-{mode_name}.mp4"));
    atomic_json::write(&segment_path, &segment)?;
    let report = render_editlist(
        &segment_path,
        &mp4_path,
        &RenderOptions {
            output_size_override: Some((width, height)),
            output_fps_override: Some(RationalRate::new((fps * 1000.0).round() as u32, 1000)),
            output_time_offset_seconds: segment_start_seconds,
            ..RenderOptions::default()
        },
    )?;
    let frame_time = ((end - start) * 0.5).clamp(0.05, (end - start).max(0.05));
    let frames = extract_video_frames(&mp4_path, &[frame_time], width)?;
    let frame = frames
        .first()
        .ok_or_else(|| anyhow!("no comparison frame decoded"))?;
    let png_path = output_dir.join(format!("delivery-{mode_name}.png"));
    write_rgb_png(&frame.frame, &png_path)?;
    Ok((
        mp4_path.clone(),
        png_path.clone(),
        json!({
            "mode": mode,
            "temporaryVariant": true,
            "authoredEditlistUnchanged": true,
            "videoPath": mp4_path.to_string_lossy(),
            "framePath": png_path.to_string_lossy(),
            "frameTime": frame.time,
            "report": report,
        }),
        frame.frame.clone(),
    ))
}

pub(crate) fn preview_delivery_modes_response(
    editlist_path: &Path,
    output_dir: &Path,
    input: PreviewDeliveryModesInput,
) -> std::result::Result<Json<Value>, ToolError> {
    let width = input.width.unwrap_or(270);
    let height = input.height.unwrap_or(480);
    let fps = input.fps.unwrap_or(15.0);
    let duration = input.duration_seconds.unwrap_or(0.6);
    if width == 0
        || height == 0
        || !width.is_multiple_of(2)
        || !height.is_multiple_of(2)
        || !(1.0..=30.0).contains(&fps)
        || !(0.2..=2.0).contains(&duration)
    {
        return Err(invalid_input(
            "width",
            "width/height must be positive even values, fps must be 1..=30, and durationSeconds must be 0.2..=2.0",
            "Use the defaults or small even preview dimensions",
            Some(json!({"code": "invalid_delivery_preview_input"})),
        ));
    }
    let edit = read_editlist(editlist_path).map_err(err)?;
    let validation = validate_editlist(&edit);
    if !validation.errors.is_empty() {
        return Err(editlist_validation_error("editlistPath", &validation));
    }
    let timeline = timeline_duration(&edit);
    if timeline <= 0.0 {
        return Err(invalid_input(
            "editlistPath",
            "the EditList timeline is empty",
            "Add clips before comparing delivery modes",
            Some(json!({"code": "empty_timeline"})),
        ));
    }
    let center = input
        .time
        .filter(|time| time.is_finite() && *time >= 0.0 && *time <= timeline)
        .or_else(|| representative_kill_time(&edit, editlist_path))
        .unwrap_or(timeline * 0.5);
    let mut start = (center - duration * 0.5).max(0.0);
    let mut end = start + duration;
    if end > timeline {
        end = timeline;
        start = (end - duration).max(0.0);
    }
    if end - start < 0.15 {
        return Err(invalid_input(
            "time",
            "the EditList does not have enough timeline around the representative kill for a comparison preview",
            "Pass a time with at least 0.15 seconds of timeline available",
            Some(json!({"code": "preview_range_too_short", "timelineDurationSeconds": timeline})),
        ));
    }
    std::fs::create_dir_all(output_dir).map_err(|e| err(e.into()))?;
    let base_spec = ModeFrameSpec {
        edit: &edit,
        editlist_path,
        output_dir,
        start,
        end,
        width,
        height,
        fps,
        mode: DeliveryMode::CropCenter,
    };
    let crop = render_mode_frame(&base_spec).map_err(err)?;
    let blur_spec = ModeFrameSpec {
        mode: DeliveryMode::FitOverBlur,
        ..base_spec
    };
    let blur = render_mode_frame(&blur_spec).map_err(err)?;
    let comparison = compose_side_by_side(&crop.3, &blur.3);
    let comparison_path = output_dir.join("delivery-mode-comparison.png");
    write_rgb_png(&comparison, &comparison_path).map_err(err)?;
    let mut crop_json = crop.2;
    let mut blur_json = blur.2;
    crop_json.as_object_mut().unwrap().remove("frame");
    blur_json.as_object_mut().unwrap().remove("frame");
    Ok(Json(json!({
        "compared": true,
        "editlistPath": editlist_path.to_string_lossy(),
        "outputDir": output_dir.to_string_lossy(),
        "representativeOutputTime": center,
        "start": start,
        "end": end,
        "width": width,
        "height": height,
        "fps": fps,
        "comparisonPath": comparison_path.to_string_lossy(),
        "layout": {"left": "cropCenter", "right": "fitOverBlur"},
        "modes": [crop_json, blur_json],
        "validation": validation_json(&validation),
    })))
}
