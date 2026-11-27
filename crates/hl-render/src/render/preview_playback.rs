//! Sequential composited playback preview.
//!
//! This module is additive preview infrastructure: final rendering still uses
//! the NV12 encoder path, while playback reads back small BGRA frames for
//! GPUI. Decode order, timeMap evaluation, temporal tap selection, per-tap
//! effect transforms, and LUT application are shared with the renderer.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use hl_editlist::{AudioPolicy, Clip, EditList, validate_editlist};
use windows::Win32::Graphics::Direct3D::D3D_SRV_DIMENSION_TEXTURE2D;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::PCSTR;

use super::stream::ClipFrameStream;
use crate::audio::{AudioTimeline, PcmAudio, build_audio_timeline, decode_audio_file};
use crate::blend::{Blender, LutBinding, MAX_TAPS};
use crate::framestore::FrameStore;
use crate::gpu::Gpu;
use crate::input::VideoInput;
use crate::render::{
    PreviewFrame, clip_output_frame_count, effective_color_space, load_lut_binding,
    resolve_source_path, tap_indices, tap_transforms,
};

const BGRA_SHADER: &str = r#"
Texture2D<float4> src : register(t0);
RWTexture2D<unorm float4> dst : register(u0);
SamplerState linear_sampler : register(s0);

[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint w;
    uint h;
    dst.GetDimensions(w, h);
    if (id.x >= w || id.y >= h) {
        return;
    }
    float2 uv = (float2(id.xy) + 0.5) / float2(w, h);
    // The compositor already outputs nonlinear BT.709 RGB. Applying another
    // gamma curve here brightens the noise floor and does not match the
    // deterministic NV12 still-preview path.
    float3 rgb = saturate(src.SampleLevel(linear_sampler, uv, 0).rgb);
    // GPUI expects BGRA bytes. This is an R8G8B8A8 resource, so write the
    // channels in reverse order and let the memory layout supply the swap.
    dst[id.xy] = float4(rgb.b, rgb.g, rgb.r, 1.0);
}
"#;

/// Quality trade-off for composited playback. Full quality keeps every tap at
/// the authored output size. Fast quality halves both dimensions and lightly
/// thins temporal windows; decode order and effect evaluation are unchanged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlaybackPreviewQuality {
    pub resolution_denominator: u32,
    pub max_taps: usize,
}

impl PlaybackPreviewQuality {
    pub fn full() -> Self {
        Self {
            resolution_denominator: 1,
            max_taps: MAX_TAPS,
        }
    }

    pub fn fast() -> Self {
        Self {
            resolution_denominator: 2,
            max_taps: 3,
        }
    }

    fn normalized(self) -> Self {
        Self {
            resolution_denominator: self.resolution_denominator.max(1),
            max_taps: self.max_taps.clamp(1, MAX_TAPS),
        }
    }
}

/// One output-timeline frame composited for playback.
pub struct PlaybackPreviewFrame {
    pub timeline_frame: usize,
    pub clip_index: usize,
    pub clip_output_time: f64,
    pub frame: PreviewFrame,
}

struct BgraPreviewConverter {
    shader: ID3D11ComputeShader,
    sampler: ID3D11SamplerState,
    input_srv: ID3D11ShaderResourceView,
    output: ID3D11Texture2D,
    output_uav: ID3D11UnorderedAccessView,
    staging: ID3D11Texture2D,
    width: u32,
    height: u32,
}

impl BgraPreviewConverter {
    fn new(gpu: &Gpu, input: &ID3D11Texture2D, width: u32, height: u32) -> Result<Self> {
        unsafe {
            let shader = compile_bgra_shader(&gpu.device())?;
            let mut srv_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
                ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
                ..Default::default()
            };
            srv_desc.Anonymous.Texture2D = D3D11_TEX2D_SRV {
                MostDetailedMip: 0,
                MipLevels: 1,
            };
            let mut input_srv = None;
            gpu.device()
                .CreateShaderResourceView(input, Some(&srv_desc), Some(&mut input_srv))
                .context("create playback FP16 input SRV")?;
            let sampler_desc = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            let mut sampler = None;
            gpu.device()
                .CreateSamplerState(&sampler_desc, Some(&mut sampler))
                .context("create playback preview sampler")?;
            let output = create_rgba_texture(
                gpu,
                width,
                height,
                D3D11_USAGE_DEFAULT,
                D3D11_BIND_UNORDERED_ACCESS.0 as u32,
                0,
            )?;
            let uav_desc = D3D11_UNORDERED_ACCESS_VIEW_DESC {
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                ViewDimension: D3D11_UAV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_UNORDERED_ACCESS_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_UAV { MipSlice: 0 },
                },
            };
            let mut output_uav = None;
            gpu.device()
                .CreateUnorderedAccessView(&output, Some(&uav_desc), Some(&mut output_uav))
                .context("create playback BGRA UAV")?;
            let staging = create_rgba_texture(
                gpu,
                width,
                height,
                D3D11_USAGE_STAGING,
                0,
                D3D11_CPU_ACCESS_READ.0 as u32,
            )?;
            Ok(Self {
                shader,
                sampler: sampler.ok_or_else(|| anyhow!("no playback preview sampler"))?,
                input_srv: input_srv.ok_or_else(|| anyhow!("no playback FP16 input SRV"))?,
                output,
                output_uav: output_uav.ok_or_else(|| anyhow!("no playback BGRA UAV"))?,
                staging,
                width,
                height,
            })
        }
    }

    fn convert_read(&mut self, gpu: &Gpu) -> Result<PreviewFrame> {
        unsafe {
            gpu.context().CSSetShader(&self.shader, None);
            gpu.context()
                .CSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            gpu.context()
                .CSSetShaderResources(0, Some(&[Some(self.input_srv.clone())]));
            let uavs = [Some(self.output_uav.clone())];
            gpu.context()
                .CSSetUnorderedAccessViews(0, 1, Some(uavs.as_ptr()), None);
            gpu.context()
                .Dispatch(self.width.div_ceil(8), self.height.div_ceil(8), 1);
            let none_uavs: [Option<ID3D11UnorderedAccessView>; 1] = [None];
            gpu.context()
                .CSSetUnorderedAccessViews(0, 1, Some(none_uavs.as_ptr()), None);
            let none_srvs: [Option<ID3D11ShaderResourceView>; 1] = [None];
            gpu.context().CSSetShaderResources(0, Some(&none_srvs));

            gpu.context().CopyResource(&self.staging, &self.output);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            gpu.context()
                .Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .context("map playback BGRA staging texture")?;
            let width = self.width as usize;
            let height = self.height as usize;
            let pitch = mapped.RowPitch as usize;
            let src = mapped.pData.cast::<u8>();
            let mut bgra = vec![0u8; width * height * 4];
            for y in 0..height {
                let src_row = std::slice::from_raw_parts(src.add(y * pitch), width * 4);
                let dst_row = &mut bgra[y * width * 4..(y + 1) * width * 4];
                dst_row.copy_from_slice(src_row);
            }
            gpu.context().Unmap(&self.staging, 0);
            Ok(PreviewFrame {
                width: self.width,
                height: self.height,
                bgra,
            })
        }
    }
}

fn compile_bgra_shader(device: &ID3D11Device) -> Result<ID3D11ComputeShader> {
    unsafe {
        let mut code = None;
        let mut errors = None;
        let result = D3DCompile(
            BGRA_SHADER.as_ptr().cast(),
            BGRA_SHADER.len(),
            PCSTR::null(),
            None,
            None,
            PCSTR::from_raw(c"main".as_ptr().cast()),
            PCSTR::from_raw(c"cs_5_0".as_ptr().cast()),
            0,
            0,
            &mut code,
            Some(&mut errors),
        );
        if let Err(e) = result {
            if let Some(blob) = errors {
                let text = std::slice::from_raw_parts(
                    blob.GetBufferPointer().cast::<u8>(),
                    blob.GetBufferSize(),
                );
                bail!(
                    "playback BGRA shader compile failed: {}",
                    String::from_utf8_lossy(text)
                );
            }
            return Err(anyhow!("playback BGRA shader compile failed: {e}"));
        }
        let code = code.ok_or_else(|| anyhow!("shader compiler returned no bytecode"))?;
        let bytes =
            std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
        let mut shader = None;
        device
            .CreateComputeShader(bytes, None, Some(&mut shader))
            .context("CreateComputeShader playback BGRA")?;
        shader.ok_or_else(|| anyhow!("CreateComputeShader playback BGRA returned none"))
    }
}

fn create_rgba_texture(
    gpu: &Gpu,
    width: u32,
    height: u32,
    usage: D3D11_USAGE,
    bind: u32,
    cpu: u32,
) -> Result<ID3D11Texture2D> {
    unsafe {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width.max(1),
            Height: height.max(1),
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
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
            .CreateTexture2D(&desc, None, Some(&mut texture))
            .context("create playback RGBA texture")?;
        texture.ok_or_else(|| anyhow!("CreateTexture2D playback RGBA returned none"))
    }
}

struct ClipPlayback {
    stream: ClipFrameStream<'static>,
    store: FrameStore,
    blender: Blender,
    converter: BgraPreviewConverter,
    clip_index: usize,
    next_local_frame: usize,
    clip_frames: usize,
    input_fps: f64,
    start_frame: usize,
    end_frame: usize,
}

impl ClipPlayback {
    fn produce(
        &mut self,
        gpu: &Gpu,
        clip: &Clip,
        output_fps: f64,
        quality: PlaybackPreviewQuality,
        compose: bool,
    ) -> Result<()> {
        if self.next_local_frame >= self.clip_frames {
            bail!("clip playback overrun");
        }
        let output_time = self.next_local_frame as f64 / output_fps;
        let mapped_seconds = clip.time_map.map_output_time(output_time);
        let source_time = clip.source_range.start.seconds() + mapped_seconds;
        let source_position = source_time * self.input_fps;
        let speed = clip.time_map.speed_at(output_time);
        let wanted = tap_indices(
            &clip.frame_synthesis,
            source_position,
            speed,
            self.input_fps,
            output_fps,
            self.start_frame,
            self.end_frame,
        )?;
        let wanted = thin_taps(wanted, quality.max_taps);
        let indices: Vec<usize> = wanted.iter().map(|(index, _)| *index).collect();
        let slots = self.stream.slots(gpu, &mut self.store, &indices)?;
        if compose {
            let taps: Vec<(u32, f64)> = slots
                .iter()
                .copied()
                .zip(wanted.iter().map(|(_, weight)| *weight))
                .collect();
            let mut transforms = tap_transforms(clip, &wanted, self.input_fps, output_fps);
            if quality.resolution_denominator > 1 {
                let scale = 1.0 / quality.resolution_denominator as f64;
                for transform in &mut transforms {
                    transform.x_px *= scale;
                    transform.y_px *= scale;
                }
            }
            self.blender.blend(gpu, &self.store, &taps, &transforms)?;
        }
        let minimum = indices.iter().copied().min().unwrap_or(self.start_frame);
        self.stream.release_below(&mut self.store, minimum);
        self.next_local_frame += 1;
        Ok(())
    }
}

/// Forward-only renderer for a concatenated output timeline. It is stateful so
/// playback does not pay the one-frame preview's device/decoder setup cost for
/// every frame. Random access is represented as a seek followed by sequential
/// `render_next` calls; skipping still walks compressed decode order.
pub struct TimelinePreviewRenderer {
    edit: EditList,
    base_dir: PathBuf,
    gpu: Gpu,
    project_lut: Option<LutBinding>,
    quality: PlaybackPreviewQuality,
    output_fps: f64,
    total_frames: usize,
    next_frame: usize,
    clip: Option<ClipPlayback>,
}

impl TimelinePreviewRenderer {
    pub fn new(edit: &EditList, base_dir: &Path, quality: PlaybackPreviewQuality) -> Result<Self> {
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
        let quality = quality.normalized();
        let gpu = Gpu::create()?;
        let project_lut = match &edit.project.lut {
            Some(lut) => Some(load_lut_binding(&gpu, base_dir, lut)?),
            None => None,
        };
        let output_fps = edit.project.output.fps.fps();
        let total_frames = edit.tracks[0]
            .clips
            .iter()
            .map(|clip| clip_output_frame_count(clip, output_fps))
            .sum();
        Ok(Self {
            edit: edit.clone(),
            base_dir: base_dir.to_path_buf(),
            gpu,
            project_lut,
            quality,
            output_fps,
            total_frames,
            next_frame: 0,
            clip: None,
        })
    }

    pub fn total_frames(&self) -> usize {
        self.total_frames
    }

    pub fn next_output_frame(&self) -> usize {
        self.next_frame
    }

    pub fn output_fps(&self) -> f64 {
        self.output_fps
    }

    pub fn output_size(&self) -> (u32, u32) {
        (
            scaled_dimension(
                self.edit.project.output.width,
                self.quality.resolution_denominator,
            ),
            scaled_dimension(
                self.edit.project.output.height,
                self.quality.resolution_denominator,
            ),
        )
    }

    pub fn seek_output_frame(&mut self, frame: usize) {
        self.next_frame = frame.min(self.total_frames);
        self.clip = None;
    }

    pub fn render_next(&mut self) -> Result<Option<PlaybackPreviewFrame>> {
        self.produce_next(true)
    }

    /// Advance decode and temporal-window state without compositing or reading
    /// back pixels. Playback uses this to discard frames that fell behind the
    /// output clock; compressed frames still decode in forward order.
    pub fn skip_next(&mut self) -> Result<Option<usize>> {
        Ok(self.produce_next(false)?.map(|frame| frame.timeline_frame))
    }

    fn produce_next(&mut self, compose: bool) -> Result<Option<PlaybackPreviewFrame>> {
        if self.next_frame >= self.total_frames {
            return Ok(None);
        }
        let timeline_frame = self.next_frame;
        let Some((clip_index, clip_start, clip_frames)) = self.locate_frame(timeline_frame) else {
            return Ok(None);
        };
        let local_frame = timeline_frame - clip_start;
        let reopen = self.clip.as_ref().is_none_or(|state| {
            state.clip_index != clip_index || state.next_local_frame != local_frame
        });
        if reopen {
            self.open_clip(clip_index, local_frame)?;
        }
        let clip = self.edit.tracks[0]
            .clips
            .get(clip_index)
            .ok_or_else(|| anyhow!("clip index {clip_index} is out of range"))?
            .clone();
        let state = self
            .clip
            .as_mut()
            .ok_or_else(|| anyhow!("clip playback state was not opened"))?;
        state.produce(&self.gpu, &clip, self.output_fps, self.quality, compose)?;
        self.next_frame += 1;
        let frame = if compose {
            state.converter.convert_read(&self.gpu)?
        } else {
            PreviewFrame {
                width: 0,
                height: 0,
                bgra: Vec::new(),
            }
        };
        debug_assert_eq!(state.clip_frames, clip_frames);
        Ok(Some(PlaybackPreviewFrame {
            timeline_frame,
            clip_index,
            clip_output_time: local_frame as f64 / self.output_fps,
            frame,
        }))
    }

    fn locate_frame(&self, frame: usize) -> Option<(usize, usize, usize)> {
        let mut start = 0usize;
        for (index, clip) in self.edit.tracks[0].clips.iter().enumerate() {
            let frames = clip_output_frame_count(clip, self.output_fps);
            if frame < start + frames || index + 1 == self.edit.tracks[0].clips.len() {
                return Some((index, start, frames));
            }
            start += frames;
        }
        None
    }

    fn open_clip(&mut self, clip_index: usize, local_frame: usize) -> Result<()> {
        let clip = self.edit.tracks[0]
            .clips
            .get(clip_index)
            .ok_or_else(|| anyhow!("clip index {clip_index} is out of range"))?
            .clone();
        let source = self
            .edit
            .sources
            .iter()
            .find(|source| source.id == clip.source_id)
            .ok_or_else(|| anyhow!("missing source '{}'", clip.source_id))?;
        let input = VideoInput::open(&resolve_source_path(&self.base_dir, source))?;
        let input_fps = input.fps;
        let input_width = input.width;
        let input_height = input.height;
        let source_duration = clip.source_range.duration.seconds();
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
        let clip_frames = clip_output_frame_count(&clip, self.output_fps);
        let local_frame = local_frame.min(clip_frames.saturating_sub(1));
        let output_time = local_frame as f64 / self.output_fps;
        let mapped_seconds = clip.time_map.map_output_time(output_time);
        let source_time = clip.source_range.start.seconds() + mapped_seconds;
        let speed = clip.time_map.speed_at(output_time);
        let initial = tap_indices(
            &clip.frame_synthesis,
            source_time * input_fps,
            speed,
            input_fps,
            self.output_fps,
            start_frame,
            end_frame,
        )?;
        let decode_start = initial
            .iter()
            .map(|(index, _)| *index)
            .min()
            .unwrap_or(start_frame);
        let source_color_space = effective_color_space(source, &input, None);
        let stream = ClipFrameStream::new_owned(&self.gpu, input, decode_start)?;
        let cache_slots = (self.quality.max_taps + 12).clamp(16, MAX_TAPS) as u32;
        let store = FrameStore::new(&self.gpu, input_width, input_height, cache_slots)?;
        let clip_lut = match &clip.lut {
            Some(lut) => Some(load_lut_binding(&self.gpu, &self.base_dir, lut)?),
            None => None,
        };
        let blend_width = scaled_dimension(input_width, self.quality.resolution_denominator);
        let blend_height = scaled_dimension(input_height, self.quality.resolution_denominator);
        let blender = Blender::new(
            &self.gpu,
            blend_width,
            blend_height,
            source_color_space,
            clip_lut,
            self.project_lut.clone(),
        )?;
        let (output_width, output_height) = self.output_size();
        let converter = BgraPreviewConverter::new(
            &self.gpu,
            &blender.float_texture(),
            output_width,
            output_height,
        )?;
        self.clip = Some(ClipPlayback {
            stream,
            store,
            blender,
            converter,
            clip_index,
            next_local_frame: local_frame,
            clip_frames,
            input_fps,
            start_frame,
            end_frame,
        });
        Ok(())
    }
}

fn resolve_file_path(base_dir: &Path, path: &str) -> PathBuf {
    let path = PathBuf::from(path);
    if path.is_absolute() {
        path
    } else {
        base_dir.join(path)
    }
}

fn scaled_dimension(value: u32, denominator: u32) -> u32 {
    value.div_ceil(denominator.max(1)).max(1)
}

fn thin_taps(mut wanted: Vec<(usize, f64)>, max_taps: usize) -> Vec<(usize, f64)> {
    if wanted.len() <= max_taps || max_taps == 0 {
        return wanted;
    }
    if max_taps == 1 {
        let center = wanted.len() / 2;
        return vec![wanted[center]];
    }
    let mut selected = Vec::with_capacity(max_taps);
    for selected_index in 0..max_taps {
        let position = (selected_index * (wanted.len() - 1) + (max_taps - 1) / 2) / (max_taps - 1);
        selected.push(wanted[position]);
    }
    let sum: f64 = selected.iter().map(|(_, weight)| *weight).sum();
    if sum > 0.0 {
        for (_, weight) in &mut selected {
            *weight /= sum;
        }
    }
    wanted.clear();
    selected
}

/// Build the same output-time audio mix as final rendering for preview
/// playback: game audio only at instantaneous speed 1.0 plus authored music
/// beds. This is a preview entry point; it does not alter renderer behavior.
pub fn build_preview_audio_timeline(
    edit: &EditList,
    base_dir: &Path,
) -> Result<Option<AudioTimeline>> {
    if edit.project.audio_policy != AudioPolicy::Keep && edit.audio_tracks.is_empty() {
        return Ok(None);
    }
    let output_fps = edit.project.output.fps.fps();
    let expected_frames: usize = edit.tracks[0]
        .clips
        .iter()
        .map(|clip| clip_output_frame_count(clip, output_fps))
        .sum();
    let output_duration = expected_frames as f64 / output_fps;

    // Preview playback commonly uses the same replay file as both game audio
    // and a music bed. Final rendering keeps its historical independent map
    // construction; for live preview, cache by decoded path so that file is
    // not decoded twice while the output clock is already running.
    let mut decoded_by_path: HashMap<String, PcmAudio> = HashMap::new();
    let mut decode_cached = |path: PathBuf| -> Result<PcmAudio> {
        let key = path.to_string_lossy().into_owned();
        if let Some(pcm) = decoded_by_path.get(&key) {
            return Ok(pcm.clone());
        }
        let pcm = decode_audio_file(&path)
            .with_context(|| format!("decode preview audio {}", path.display()))?;
        decoded_by_path.insert(key, pcm.clone());
        Ok(pcm)
    };

    let mut game_audio = HashMap::new();
    if edit.project.audio_policy == AudioPolicy::Keep {
        for source in &edit.sources {
            if !edit.tracks[0]
                .clips
                .iter()
                .any(|clip| clip.source_id == source.id)
            {
                continue;
            }
            let path = resolve_source_path(base_dir, source);
            game_audio.insert(source.id.clone(), decode_cached(path)?);
        }
    }
    let mut music_audio = HashMap::new();
    for track in &edit.audio_tracks {
        let path = resolve_file_path(base_dir, &track.path);
        music_audio.insert(track.id.clone(), decode_cached(path)?);
    }
    Ok(Some(build_audio_timeline(
        edit,
        &game_audio,
        &music_audio,
        output_duration,
    )?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_quality_is_half_resolution_with_few_taps() {
        let quality = PlaybackPreviewQuality::fast().normalized();
        assert_eq!(quality.resolution_denominator, 2);
        assert_eq!(quality.max_taps, 3);
        assert_eq!(scaled_dimension(2560, quality.resolution_denominator), 1280);
    }

    #[test]
    fn tap_thinning_keeps_endpoints_and_normalizes_weights() {
        let wanted: Vec<(usize, f64)> = (0..9).map(|i| (i, 1.0 / 9.0)).collect();
        let thinned = thin_taps(wanted, 5);
        assert_eq!(
            thinned.iter().map(|(index, _)| *index).collect::<Vec<_>>(),
            vec![0, 2, 4, 6, 8]
        );
        let sum: f64 = thinned.iter().map(|(_, weight)| *weight).sum();
        assert!((sum - 1.0).abs() < 1e-12);
    }
}
