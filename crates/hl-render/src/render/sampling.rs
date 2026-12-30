use super::*;
pub(super) fn synthesis_lookback_frames(
    synthesis: &FrameSynthesis,
    speed: f64,
    input_fps: f64,
    output_fps: f64,
) -> Result<usize> {
    match synthesis {
        FrameSynthesis::Nearest => Ok(0),
        FrameSynthesis::Blend2 => Ok(1),
        FrameSynthesis::Windowed {
            blur_amount,
            weighting: _,
        } => {
            let count = window_frame_count(input_fps * speed.max(0.0), output_fps, *blur_amount);
            Ok(count / 2)
        }
    }
}

pub(crate) fn tap_transforms(
    clip: &Clip,
    taps: &[(usize, f64)],
    input_fps: f64,
    output_fps: f64,
) -> Vec<hl_editlist::TransformSample> {
    taps.iter()
        .map(|(index, _)| {
            if clip.effects.is_empty() {
                return hl_editlist::TransformSample::IDENTITY;
            }
            // Temporal blending conceptually renders several continuous output
            // instants and averages them. Recover that instant by inverting the
            // timeMap for the exact source frame instead of evaluating the warp
            // once after blending. This gives zoom/shake true motion blur.
            let source_time = *index as f64 / input_fps;
            let consumed = (source_time - clip.source_range.start.seconds()).max(0.0);
            let sample_output_time = clip.time_map.invert(consumed);
            evaluate_effects(&clip.effects, sample_output_time, output_fps)
        })
        .collect()
}

pub(crate) fn tap_indices(
    synthesis: &FrameSynthesis,
    source_position: f64,
    speed: f64,
    input_fps: f64,
    output_fps: f64,
    start_frame: usize,
    end_frame: usize,
) -> Result<Vec<(usize, f64)>> {
    let mut weighted: BTreeMap<usize, f64> = BTreeMap::new();
    match synthesis {
        FrameSynthesis::Nearest => {
            let index = source_position.round() as isize;
            add_weight(&mut weighted, index, 1.0, start_frame, end_frame);
        }
        FrameSynthesis::Blend2 => {
            let floor = source_position.floor();
            let fraction = source_position - floor;
            add_weight(
                &mut weighted,
                floor as isize,
                1.0 - fraction,
                start_frame,
                end_frame,
            );
            if fraction > 1e-12 {
                add_weight(
                    &mut weighted,
                    floor as isize + 1,
                    fraction,
                    start_frame,
                    end_frame,
                );
            }
        }
        FrameSynthesis::Windowed {
            blur_amount,
            weighting,
        } => {
            let effective_input_fps = input_fps * speed.max(0.0);
            let count = window_frame_count(effective_input_fps, output_fps, *blur_amount);
            let weights = window_weights(weighting, count);
            let center = source_position.round() as isize;
            let radius = count as isize / 2;
            for (offset, weight) in weights.iter().copied().enumerate() {
                add_weight(
                    &mut weighted,
                    center - radius + offset as isize,
                    weight,
                    start_frame,
                    end_frame,
                );
            }
        }
    }
    let sum: f64 = weighted.values().sum();
    if sum <= 0.0 {
        bail!("frame synthesis produced an empty weight sum");
    }
    Ok(weighted
        .into_iter()
        .map(|(index, weight)| (index, weight / sum))
        .collect())
}

pub(super) fn add_weight(
    weighted: &mut BTreeMap<usize, f64>,
    index: isize,
    weight: f64,
    start_frame: usize,
    end_frame: usize,
) {
    if weight <= 0.0 {
        return;
    }
    let clamped = index.clamp(start_frame as isize, end_frame as isize) as usize;
    *weighted.entry(clamped).or_insert(0.0) += weight;
}

pub(super) fn resolve_path(base_dir: &Path, raw: &str) -> PathBuf {
    let path = PathBuf::from(raw);
    if path.is_absolute() {
        path
    } else {
        base_dir.join(path)
    }
}

pub(crate) fn resolve_source_path(base_dir: &Path, source: &Source) -> PathBuf {
    resolve_path(base_dir, &source.path)
}

pub(crate) fn effective_color_space(
    source: &Source,
    input: &VideoInput,
    mut warnings: Option<&mut Vec<String>>,
) -> ColorSpace {
    match input.color_space() {
        Some(probed) => {
            if probed != source.color_space
                && let Some(warnings) = &mut warnings
            {
                warnings.push(format!(
                    "sources['{}']: container color metadata {:?} differs from EditList {:?}; using the probed value",
                    source.id, probed, source.color_space
                ));
            }
            probed
        }
        None => source.color_space,
    }
}

pub(crate) fn effective_colorimetry(
    source: &Source,
    input: &VideoInput,
    warnings: Option<&mut Vec<String>>,
) -> InputColorimetry {
    if let Some(probed) = input.colorimetry() {
        // Keep the existing warning behavior through effective_color_space.
        let _ = effective_color_space(source, input, warnings);
        return probed;
    }
    InputColorimetry {
        space: effective_color_space(source, input, warnings),
        transfer: OutputTransfer::Sdr,
        bit_depth: input.codec().bit_depth(),
    }
}

pub(super) fn output_transfer_for_editlist(editlist_path: &Path) -> OutputTransfer {
    std::fs::read_to_string(editlist_path)
        .ok()
        .and_then(|text| serde_json::from_str::<EditList>(&text).ok())
        .map(|edit| edit.project.output.transfer)
        .unwrap_or(OutputTransfer::Sdr)
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct TapSpan {
    pub(crate) min: usize,
    pub(crate) max: usize,
}

pub(crate) fn tap_spans_for_clip(
    clip: &Clip,
    clip_frames: usize,
    input_fps: f64,
    output_fps: f64,
    start_frame: usize,
    end_frame: usize,
) -> Result<Vec<TapSpan>> {
    let mut spans = Vec::with_capacity(clip_frames.max(1));
    for frame in 0..clip_frames.max(1) {
        let output_time = frame as f64 / output_fps;
        let mapped_seconds = clip.time_map.map_output_time(output_time);
        let source_time = clip.source_range.start.seconds() + mapped_seconds;
        let source_position = source_time * input_fps;
        let speed = clip.time_map.speed_at(output_time);
        let wanted = tap_indices(
            &clip.frame_synthesis,
            source_position,
            speed,
            input_fps,
            output_fps,
            start_frame,
            end_frame,
        )?;
        let min = wanted
            .iter()
            .map(|(index, _)| *index)
            .min()
            .unwrap_or(start_frame);
        let max = wanted.iter().map(|(index, _)| *index).max().unwrap_or(min);
        spans.push(TapSpan { min, max });
    }
    Ok(spans)
}

pub(super) fn required_cache_slots(
    clip: &Clip,
    clip_frames: usize,
    input_fps: f64,
    output_fps: f64,
    start_frame: usize,
    end_frame: usize,
    reorder_margin: usize,
) -> Result<usize> {
    let spans = tap_spans_for_clip(
        clip,
        clip_frames,
        input_fps,
        output_fps,
        start_frame,
        end_frame,
    )?;
    let Some(first) = spans.first() else {
        return Ok(1 + reorder_margin);
    };
    let mut required = 1usize;
    let mut previous_min = first.min;
    for span in spans {
        required = required.max(span.max.saturating_sub(previous_min) + 1);
        previous_min = span.min;
    }
    Ok(required + reorder_margin)
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn playback_cache_plan(
    clip: &Clip,
    clip_frames: usize,
    input_fps: f64,
    output_fps: f64,
    start_frame: usize,
    end_frame: usize,
    lookahead_output_frames: usize,
    reorder_margin: usize,
) -> Result<(usize, usize)> {
    let spans = tap_spans_for_clip(
        clip,
        clip_frames,
        input_fps,
        output_fps,
        start_frame,
        end_frame,
    )?;
    let window_slots = spans
        .iter()
        .map(|span| span.max.saturating_sub(span.min) + 1)
        .max()
        .unwrap_or(1);
    let mut max_source_step = 0.0f64;
    for frame in 0..clip_frames.max(1) {
        let speed = clip.time_map.speed_at(frame as f64 / output_fps);
        max_source_step = max_source_step.max(input_fps * speed.max(0.0) / output_fps);
    }
    let decode_ahead = (lookahead_output_frames as f64 * max_source_step).ceil() as usize;
    Ok((window_slots + decode_ahead + reorder_margin, decode_ahead))
}
