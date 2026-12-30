use super::*;
/// One composited preview frame in BGRA byte order.
///
/// This intentionally uses the same decode -> temporal synthesis -> Video
/// Processor conversion pipeline as final rendering. The pixels are read back
/// to CPU memory because GPUI's public image API does not accept an external
/// D3D11 texture; keeping the conversion identical matters more for preview
/// fidelity than avoiding this one-frame copy.
pub struct PreviewFrame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// Composite one clip-local output frame through the renderer pipeline.
///
/// `output_time` is local to `clip_index` (not the concatenated timeline time).
/// `base_dir` is the directory used to resolve relative source paths in the
/// EditList; pass the EditList file's parent directory.
pub fn render_preview_frame(
    edit: &EditList,
    base_dir: &Path,
    clip_index: usize,
    output_time: f64,
) -> Result<PreviewFrame> {
    let validation = validate_editlist(edit);
    if !validation.errors.is_empty() {
        let details = validation
            .errors
            .iter()
            .map(|e| format!("{}: {}", e.path, e.message))
            .collect::<Vec<_>>()
            .join("\n");
        bail!("EditList validation failed:\n{details}");
    }
    let clip = edit
        .tracks
        .first()
        .and_then(|track| track.clips.get(clip_index))
        .ok_or_else(|| anyhow!("clip index {clip_index} is out of range"))?;
    let source = edit
        .sources
        .iter()
        .find(|source| source.id == clip.source_id)
        .ok_or_else(|| anyhow!("missing source '{}'", clip.source_id))?;
    let input = VideoInput::open(&resolve_source_path(base_dir, source))?;
    let gpu = Gpu::create()?;
    let output = &edit.project.output;
    let output_fps = output.fps.fps();
    let source_duration = clip.source_range.duration.seconds();
    let output_duration = clip
        .time_map
        .output_duration_for_source_duration(source_duration);
    if output_duration <= 0.0 {
        bail!("clip output duration is zero");
    }
    let output_time = output_time.clamp(0.0, (output_duration - 1e-9).max(0.0));
    let input_fps = input.fps;
    let start_frame = (clip.source_range.start.seconds() * input_fps + 1e-7).floor() as usize;
    let range_frames = (source_duration * input_fps).round().max(1.0) as usize;
    let end_frame = (start_frame + range_frames - 1).min(input.frame_count.saturating_sub(1));
    if start_frame >= input.frame_count || end_frame < start_frame {
        bail!(
            "clip source range resolves to invalid frame span {}..={} of {} frames",
            start_frame,
            end_frame,
            input.frame_count
        );
    }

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
    let indices: Vec<usize> = wanted.iter().map(|(index, _)| *index).collect();
    let clip_lut = match &clip.lut {
        Some(lut) => Some(load_lut_binding(&gpu, base_dir, lut)?),
        None => None,
    };
    let project_lut = match &edit.project.lut {
        Some(lut) => Some(load_lut_binding(&gpu, base_dir, lut)?),
        None => None,
    };
    let cache_slots = (indices.iter().copied().max().unwrap_or(start_frame)
        - indices.iter().copied().min().unwrap_or(start_frame)
        + 1
        + input.max_reorder_ahead()) as u32;
    let mut store = FrameStore::new_with_format(
        &gpu,
        input.width,
        input.height,
        cache_slots,
        YuvPixelFormat::for_bit_depth(input.codec().bit_depth()),
    )?;
    let input_color = effective_colorimetry(source, &input, None);
    let blender = Blender::new_with_color(
        &gpu,
        input.width,
        input.height,
        input_color,
        OutputTransfer::Sdr,
        clip_lut,
        project_lut,
    )?;
    let mut converter = Nv12Converter::new(
        &gpu,
        &blender.float_texture(),
        (input.width, input.height),
        (output.width, output.height),
    )?;
    let mut stream = ClipFrameStream::new(&gpu, &input, start_frame, cache_slots + 1)?;
    let minimum = indices.iter().copied().min().unwrap_or(start_frame);
    let slots = stream.slots_releasing(&gpu, &mut store, &indices, minimum)?;
    let taps: Vec<(u32, f64)> = slots
        .iter()
        .copied()
        .zip(wanted.iter().map(|(_, weight)| *weight))
        .collect();
    let transforms = tap_transforms(clip, &wanted, input_fps, output_fps);
    blender.blend(&gpu, &store, &taps, &transforms)?;
    let nv12 = converter.convert(&gpu)?;
    read_nv12_bgra(&gpu, &nv12)
}

/// Composite one output-timeline preview frame, including overlapping
/// transitions and delivery geometry. This is the still-frame counterpart of
/// final rendering; playback uses the incremental preview renderer.
pub fn render_timeline_preview_frame(
    edit: &EditList,
    base_dir: &Path,
    output_time: f64,
) -> Result<PreviewFrame> {
    let validation = validate_editlist(edit);
    if !validation.errors.is_empty() {
        let details = validation
            .errors
            .iter()
            .map(|e| format!("{}: {}", e.path, e.message))
            .collect::<Vec<_>>()
            .join("\n");
        bail!("EditList validation failed:\n{details}");
    }
    let gpu = Gpu::create()?;
    let output = &edit.project.output;
    let output_fps = output.fps.fps();
    let layout = timeline_frame_layout(edit);
    if layout.total_frames == 0 {
        bail!("timeline has no output frames");
    }
    let frame = (output_time.max(0.0) * output_fps).floor() as usize;
    let frame = frame.min(layout.total_frames - 1);
    let clips = &edit.tracks[0].clips;
    let active_indices = clips
        .iter()
        .enumerate()
        .filter(|(index, _)| {
            let start = layout.clip_starts[*index];
            frame >= start && frame < start + layout.clip_frames[*index]
        })
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    if active_indices.is_empty() {
        bail!("output time {output_time} has no active clip");
    }
    let project_lut = match &edit.project.lut {
        Some(lut) => Some(load_lut_binding(&gpu, base_dir, lut)?),
        None => None,
    };
    let mut rendered = Vec::new();
    let mut pipeline_pool = Vec::new();
    let mut stage_profiler = GpuStageProfiler::new(false);
    for clip_index in active_indices.iter().copied().take(2) {
        let clip = &clips[clip_index];
        let source = edit
            .sources
            .iter()
            .find(|source| source.id == clip.source_id)
            .ok_or_else(|| anyhow!("missing source '{}'", clip.source_id))?;
        let input = VideoInput::open(&resolve_source_path(base_dir, source))?;
        let mut inputs = HashMap::new();
        inputs.insert(clip.source_id.clone(), input);
        let input_color = effective_colorimetry(source, inputs.get(&clip.source_id).unwrap(), None);
        let global_start = layout.clip_starts[clip_index];
        let global_end = global_start + layout.clip_frames[clip_index];
        let mut state = open_active_clip(
            &gpu,
            edit,
            &inputs,
            clip_index,
            global_start,
            global_end,
            output_fps,
            (output.width, output.height),
            base_dir,
            project_lut.clone(),
            input_color,
            OutputTransfer::Sdr,
            8,
            &mut pipeline_pool,
        )?;
        let local_frame = frame - global_start;
        let mut adjustment = hl_editlist::TransformSample::IDENTITY;
        let mut mix = None;
        if active_indices.len() >= 2 {
            let older = active_indices[0];
            let overlap = layout
                .overlap_frames
                .get(older)
                .copied()
                .unwrap_or(1)
                .max(1);
            let younger_start = layout.clip_starts[active_indices[1]];
            let base_weight = ((frame as f64 + 0.5) - younger_start as f64) / overlap as f64;
            // 区間プロキシでは元の位相へ補正してから混ぜる（監査 hl#21）。
            let weight = match transition_after_clip(edit, &clips[older].id) {
                Some(transition) => transition.corrected_weight(base_weight),
                None => base_weight,
            };
            let weight = weight.clamp(0.0, 1.0);
            if let Some(transition) = transition_after_clip(edit, &clips[older].id) {
                adjustment = evaluate_transition(transition, weight, output_fps);
            }
            mix = Some(weight);
        }
        render_active_clip_frame(
            &mut state,
            &gpu,
            clip,
            local_frame,
            output_fps,
            adjustment,
            &mut stage_profiler,
        )?;
        rendered.push((state, mix));
    }
    let mode = edit
        .delivery
        .as_ref()
        .map(|delivery| delivery.mode)
        .unwrap_or(hl_editlist::DeliveryMode::CropCenter);
    let mut compositor = FrameCompositor::new(&gpu, output.width, output.height, mode)?;
    let first_texture = rendered[0].0.pipeline.blender.float_texture();
    let first = LayerCompositeInput {
        texture: &first_texture,
        width: rendered[0].0.pipeline.key.input_width,
        height: rendered[0].0.pipeline.key.input_height,
    };
    let composed = if rendered.len() >= 2 {
        let texture = rendered[1].0.pipeline.blender.float_texture();
        let second = LayerCompositeInput {
            texture: &texture,
            width: rendered[1].0.pipeline.key.input_width,
            height: rendered[1].0.pipeline.key.input_height,
        };
        compositor.composite(&gpu, first, Some((second, rendered[0].1.unwrap_or(0.0))))?
    } else {
        compositor.composite(&gpu, first, None)?
    };
    let mut converter = Nv12Converter::new(
        &gpu,
        &composed,
        (output.width, output.height),
        (output.width, output.height),
    )?;
    let nv12 = converter.convert(&gpu)?;
    read_nv12_bgra(&gpu, &nv12)
}

/// NV12 の限定レンジ画素を BT.709 の逆行列で RGB へ戻す共通変換。
/// 輝度は 255/219、色差も 255/224 で伸張する。従来は色差の伸張を省いて
/// いたため彩度がわずかに痩せていた（監査 hl#13）。
pub(super) fn nv12_limited_pixel_rgb(y: u8, u: u8, v: u8) -> (u8, u8, u8) {
    let yy = (y as f32 - 16.0) * (255.0 / 219.0);
    let cb = (u as f32 - 128.0) * (255.0 / 224.0);
    let cr = (v as f32 - 128.0) * (255.0 / 224.0);
    let r = (yy + 1.5748 * cr).clamp(0.0, 255.0) as u8;
    let g = (yy - 0.1873 * cb - 0.4681 * cr).clamp(0.0, 255.0) as u8;
    let b = (yy + 1.8556 * cb).clamp(0.0, 255.0) as u8;
    (r, g, b)
}

pub(super) fn read_nv12_bgra(gpu: &Gpu, texture: &ID3D11Texture2D) -> Result<PreviewFrame> {
    unsafe {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        texture.GetDesc(&mut desc);
        let staging = create_texture(
            gpu,
            desc.Width,
            desc.Height,
            D3D11_USAGE_STAGING,
            0,
            D3D11_CPU_ACCESS_READ.0 as u32,
        )?;
        gpu.context().CopyResource(&staging, texture);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        gpu.context()
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        let width = desc.Width as usize;
        let height = desc.Height as usize;
        let pitch = mapped.RowPitch as usize;
        let base = mapped.pData.cast::<u8>();
        let mut bgra = vec![0u8; width * height * 4];
        for y in 0..height {
            for x in 0..width {
                let yy = *base.add(y * pitch + x);
                let uvx = x / 2 * 2;
                let uvy = height + y / 2;
                let u = *base.add(uvy * pitch + uvx);
                let v = *base.add(uvy * pitch + uvx + 1);
                let (r, g, b) = nv12_limited_pixel_rgb(yy, u, v);
                let p = (y * width + x) * 4;
                bgra[p] = b;
                bgra[p + 1] = g;
                bgra[p + 2] = r;
                bgra[p + 3] = 255;
            }
        }
        gpu.context().Unmap(&staging, 0);
        Ok(PreviewFrame {
            width: desc.Width,
            height: desc.Height,
            bgra,
        })
    }
}

pub(super) fn create_texture(
    gpu: &Gpu,
    width: u32,
    height: u32,
    usage: D3D11_USAGE,
    bind: u32,
    cpu: u32,
) -> Result<ID3D11Texture2D> {
    unsafe {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: usage,
            BindFlags: bind,
            CPUAccessFlags: cpu,
            MiscFlags: 0,
        };
        let mut texture = None;
        gpu.device()
            .CreateTexture2D(&desc, None, Some(&mut texture))?;
        texture.ok_or_else(|| anyhow!("CreateTexture2D returned none"))
    }
}

pub fn save_nv12_png(gpu: &Gpu, texture: &ID3D11Texture2D, path: &Path) -> Result<()> {
    unsafe {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        texture.GetDesc(&mut desc);
        let staging = create_texture(
            gpu,
            desc.Width,
            desc.Height,
            D3D11_USAGE_STAGING,
            0,
            D3D11_CPU_ACCESS_READ.0 as u32,
        )?;
        gpu.context().CopyResource(&staging, texture);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        gpu.context()
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        let width = desc.Width as usize;
        let height = desc.Height as usize;
        let pitch = mapped.RowPitch as usize;
        let base = mapped.pData.cast::<u8>();
        let mut rgb = vec![0u8; width * height * 3];
        for y in 0..height {
            for x in 0..width {
                let yy = *base.add(y * pitch + x);
                let uvx = x / 2 * 2;
                let uvy = height + y / 2;
                let u = *base.add(uvy * pitch + uvx);
                let v = *base.add(uvy * pitch + uvx + 1);
                let (r, g, b) = nv12_limited_pixel_rgb(yy, u, v);
                let p = (y * width + x) * 3;
                rgb[p] = r;
                rgb[p + 1] = g;
                rgb[p + 2] = b;
            }
        }
        gpu.context().Unmap(&staging, 0);
        let file = File::create(path)?;
        let mut encoder = png::Encoder::new(file, desc.Width, desc.Height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(&rgb)?;
        Ok(())
    }
}
