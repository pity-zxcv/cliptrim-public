//! Sequential composited playback preview.
//!
//! This module is additive preview infrastructure: final rendering still uses
//! the NV12 encoder path, while playback reads back small BGRA frames for
//! GPUI. Decode order, timeMap evaluation, temporal tap selection, per-tap
//! effect transforms, and LUT application are shared with the renderer.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};

use anyhow::{Context, Result, anyhow, bail};
use hl_editlist::{
    Clip, EditList, OutputTransfer, TimelineFrameLayout, evaluate_transition,
    timeline_frame_layout, transition_after_clip, validate_editlist,
};
use windows::Win32::Graphics::Direct3D::D3D_SRV_DIMENSION_TEXTURE2D;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::PCSTR;

use super::stream::ClipFrameStream;
use crate::audio::AudioTimeline;
use crate::blend::{Blender, LutBinding, MAX_TAPS};
use crate::composite::{FrameCompositor, LayerCompositeInput};
use crate::framestore::{FrameStore, YuvPixelFormat};
use crate::gpu::Gpu;
use crate::input::VideoInput;
use crate::render::{
    PreviewFrame, TapSpan, clip_output_frame_count, effective_colorimetry, load_lut_binding,
    resolve_source_path, tap_indices, tap_transforms,
};

/// 停止画シークでこのフレーム数以内の前進なら順送りのほうが速い。
/// それ以上はキーフレームからの再オープンを選ぶ（監査 hl#13）。
const STILL_SKIP_FORWARD: usize = 12;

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

    /// Next lower rung on the playback-quality ladder. Temporal taps are
    /// thinned before resolution is reduced further, so early degradation
    /// keeps the compositing geometry identical to the export.
    pub fn degraded(self) -> Option<Self> {
        let quality = self.normalized();
        if quality.max_taps > 3 {
            return Some(Self {
                resolution_denominator: quality.resolution_denominator.max(2),
                max_taps: 3,
            });
        }
        if quality.max_taps > 1 {
            return Some(Self {
                resolution_denominator: quality.resolution_denominator,
                max_taps: quality.max_taps - 1,
            });
        }
        if quality.resolution_denominator < 3 {
            return Some(Self {
                resolution_denominator: quality.resolution_denominator + 1,
                max_taps: 1,
            });
        }
        None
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
    converter: Option<BgraPreviewConverter>,
    clip_index: usize,
    decode_start_local_frame: usize,
    next_local_frame: usize,
    clip_frames: usize,
    input_fps: f64,
    start_frame: usize,
    end_frame: usize,
    decode_windows: Vec<PreviewDecodeWindow>,
    blend_width: u32,
    blend_height: u32,
}

impl ClipPlayback {
    fn produce(
        &mut self,
        gpu: &Gpu,
        clip: &Clip,
        output_fps: f64,
        quality: PlaybackPreviewQuality,
        compose: bool,
        adjustment: hl_editlist::TransformSample,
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
        let window = self.decode_windows[self.next_local_frame - self.decode_start_local_frame];
        self.stream.continue_from(window.retain_from);
        let slots =
            self.stream
                .slots_releasing(gpu, &mut self.store, &indices, window.retain_from)?;
        if compose {
            let taps: Vec<(u32, f64)> = slots
                .iter()
                .copied()
                .zip(wanted.iter().map(|(_, weight)| *weight))
                .collect();
            let mut transforms = tap_transforms(clip, &wanted, self.input_fps, output_fps);
            if adjustment != hl_editlist::TransformSample::IDENTITY {
                for transform in &mut transforms {
                    transform.add(adjustment);
                }
            }
            if quality.resolution_denominator > 1 {
                let scale = 1.0 / quality.resolution_denominator as f64;
                for transform in &mut transforms {
                    transform.x_px *= scale;
                    transform.y_px *= scale;
                    transform.radial_blur_px *= scale;
                    transform.chromatic_aberration_px *= scale;
                }
            }
            self.blender.blend(gpu, &self.store, &taps, &transforms)?;
        }
        self.stream
            .release_below(&mut self.store, window.retain_from);
        // Decode input frames beyond the current temporal window while the
        // playback ring still has lookahead. This uses otherwise idle producer
        // time to absorb decoder spikes instead of starting each compressed
        // frame exactly when the compositor needs it.
        self.stream
            .ensure(gpu, &mut self.store, window.decode_through)?;
        self.next_local_frame += 1;
        Ok(())
    }
}

// Media Foundation interfaces are not marked Send by windows-rs because COM
// threading cannot be proven for every object. These objects are created in
// the multi-threaded apartment, are never accessed concurrently, and ownership
// is transferred exactly once from the preroll worker to the playback thread.
struct SendClipPlayback(ClipPlayback);
unsafe impl Send for SendClipPlayback {}

struct SharedGpu(Arc<Gpu>);
unsafe impl Send for SharedGpu {}
unsafe impl Sync for SharedGpu {}

struct PrefetchInput {
    gpu: SharedGpu,
    base_dir: PathBuf,
    edit: EditList,
    project_lut: Option<LutBinding>,
    quality: PlaybackPreviewQuality,
    output_fps: f64,
    output_size: (u32, u32),
    next_index: usize,
    direct_converter: bool,
    decode_lookahead_output_frames: usize,
}
unsafe impl Send for PrefetchInput {}

impl PrefetchInput {
    fn gpu(&self) -> &Gpu {
        &self.gpu.0
    }
}

struct PendingClipPrefetch {
    clip_index: usize,
    receiver: mpsc::Receiver<std::result::Result<SendClipPlayback, String>>,
}

const CLIP_PREFETCH_LEAD_SECONDS: f64 = 1.0;
const DEFAULT_DECODE_LOOKAHEAD_OUTPUT_FRAMES: usize = 2;

/// Forward-only renderer for a concatenated output timeline. It is stateful so
/// playback does not pay the one-frame preview's device/decoder setup cost for
/// every frame. Random access is represented as a seek followed by sequential
/// `render_next` calls; skipping still walks compressed decode order.
pub struct TimelinePreviewRenderer {
    edit: EditList,
    base_dir: PathBuf,
    gpu: Arc<Gpu>,
    project_lut: Option<LutBinding>,
    quality: PlaybackPreviewQuality,
    output_fps: f64,
    total_frames: usize,
    layout: TimelineFrameLayout,
    next_frame: usize,
    active: Vec<ClipPlayback>,
    prefetch: Option<PendingClipPrefetch>,
    decode_lookahead_output_frames: usize,
    compositor: Option<FrameCompositor>,
    composited_converter: Option<BgraPreviewConverter>,
}

impl TimelinePreviewRenderer {
    #[allow(clippy::arc_with_non_send_sync)]
    pub fn new(edit: &EditList, base_dir: &Path, quality: PlaybackPreviewQuality) -> Result<Self> {
        Self::new_with_decode_lookahead(
            edit,
            base_dir,
            quality,
            DEFAULT_DECODE_LOOKAHEAD_OUTPUT_FRAMES,
        )
    }

    #[allow(clippy::arc_with_non_send_sync)]
    pub fn new_with_decode_lookahead(
        edit: &EditList,
        base_dir: &Path,
        quality: PlaybackPreviewQuality,
        decode_lookahead_output_frames: usize,
    ) -> Result<Self> {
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
        let gpu = Arc::new(Gpu::create()?);
        let project_lut = match &edit.project.lut {
            Some(lut) => Some(load_lut_binding(&gpu, base_dir, lut)?),
            None => None,
        };
        let output_fps = edit.project.output.fps.fps();
        let layout = timeline_frame_layout(edit);
        let total_frames = layout.total_frames;
        let output_width =
            scaled_dimension(edit.project.output.width, quality.resolution_denominator);
        let output_height =
            scaled_dimension(edit.project.output.height, quality.resolution_denominator);
        let uses_compositor = edit.delivery.is_some() || !edit.transitions.is_empty();
        let (compositor, composited_converter) = if uses_compositor {
            let mode = edit
                .delivery
                .as_ref()
                .map(|delivery| delivery.mode)
                .unwrap_or(hl_editlist::DeliveryMode::CropCenter);
            let compositor = FrameCompositor::new(&gpu, output_width, output_height, mode)?;
            let converter = BgraPreviewConverter::new(
                &gpu,
                &compositor.output_texture(),
                output_width,
                output_height,
            )?;
            (Some(compositor), Some(converter))
        } else {
            (None, None)
        };
        Ok(Self {
            edit: edit.clone(),
            base_dir: base_dir.to_path_buf(),
            gpu,
            project_lut,
            quality,
            output_fps,
            total_frames,
            layout,
            next_frame: 0,
            active: Vec::new(),
            prefetch: None,
            decode_lookahead_output_frames,
            compositor,
            composited_converter,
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

    pub fn quality(&self) -> PlaybackPreviewQuality {
        self.quality
    }

    /// Change quality while keeping the forward decode position. Resolution
    /// changes invalidate clip-sized blenders/converters, so active clips
    /// reopen at the current output frame on the next produce call.
    pub fn set_quality(&mut self, quality: PlaybackPreviewQuality) -> Result<()> {
        let quality = quality.normalized();
        if quality == self.quality {
            return Ok(());
        }
        self.quality = quality;
        self.active.clear();
        self.prefetch = None;
        if self.edit.delivery.is_some() || !self.edit.transitions.is_empty() {
            let (output_width, output_height) = self.output_size();
            let mode = self
                .edit
                .delivery
                .as_ref()
                .map(|delivery| delivery.mode)
                .unwrap_or(hl_editlist::DeliveryMode::CropCenter);
            let compositor = FrameCompositor::new(&self.gpu, output_width, output_height, mode)?;
            let converter = BgraPreviewConverter::new(
                &self.gpu,
                &compositor.output_texture(),
                output_width,
                output_height,
            )?;
            self.compositor = Some(compositor);
            self.composited_converter = Some(converter);
        } else {
            self.compositor = None;
            self.composited_converter = None;
        }
        Ok(())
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
        self.active.clear();
        self.prefetch = None;
    }

    /// 停止画用に任意フレームを合成する。近距離の前進はデコーダーを
    /// 開き直さず順送りで消化し、後退や遠距離だけシークする。
    /// 保持した GPU・入力・合成器を再利用するため、コマ送りで初期化が
    /// 繰り返されない（監査 hl#13）。
    pub fn render_frame_at(&mut self, frame: usize) -> Result<Option<PlaybackPreviewFrame>> {
        if self.total_frames == 0 {
            return Ok(None);
        }
        let target = frame.min(self.total_frames - 1);
        let next = self.next_output_frame();
        if target < next || target - next > STILL_SKIP_FORWARD {
            self.seek_output_frame(target);
        } else {
            while self.next_output_frame() < target {
                if self.skip_next()?.is_none() {
                    break;
                }
            }
        }
        self.render_next()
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
        let active_indices = self.active_clip_indices(timeline_frame);
        if active_indices.is_empty() {
            return Ok(None);
        }
        self.active.retain(|state| {
            self.layout
                .clip_starts
                .get(state.clip_index)
                .zip(self.layout.clip_frames.get(state.clip_index))
                .is_some_and(|(start, frames)| timeline_frame < start + frames)
        });
        for (clip_index, clip_start, _) in &active_indices {
            self.ensure_clip_playback(*clip_index, timeline_frame - clip_start)?;
        }
        self.active.sort_by_key(|state| state.clip_index);

        let mut adjustment = hl_editlist::TransformSample::IDENTITY;
        let mut second_mix = None;
        if active_indices.len() >= 2 {
            let older = active_indices[0].0;
            let younger = active_indices[1].0;
            let overlap = self
                .layout
                .overlap_frames
                .get(older)
                .copied()
                .unwrap_or(0)
                .max(1);
            let younger_start = self.layout.clip_starts[younger];
            let base_weight =
                ((timeline_frame as f64 + 0.5) - younger_start as f64) / overlap as f64;
            let clips = &self.edit.tracks[0].clips;
            // 区間プロキシでは元の位相へ補正してから混ぜる（監査 hl#21）。
            let weight = match transition_after_clip(&self.edit, &clips[older].id) {
                Some(transition) => transition.corrected_weight(base_weight),
                None => base_weight,
            };
            let weight = weight.clamp(0.0, 1.0);
            if let Some(transition) = transition_after_clip(&self.edit, &clips[older].id) {
                adjustment = evaluate_transition(transition, weight, self.output_fps);
            }
            second_mix = Some(weight);
        }

        for (clip_index, _, _) in &active_indices {
            let clip = self.edit.tracks[0]
                .clips
                .get(*clip_index)
                .ok_or_else(|| anyhow!("clip index {clip_index} is out of range"))?
                .clone();
            let position = self
                .active
                .iter()
                .position(|state| state.clip_index == *clip_index)
                .ok_or_else(|| anyhow!("clip playback state {clip_index} was not opened"))?;
            self.active[position].produce(
                &self.gpu,
                &clip,
                self.output_fps,
                self.quality,
                compose,
                adjustment,
            )?;
        }

        let primary = active_indices
            .last()
            .copied()
            .ok_or_else(|| anyhow!("timeline frame {timeline_frame} has no primary clip"))?;
        let frame = if compose {
            let primary_position = self
                .active
                .iter()
                .position(|state| state.clip_index == primary.0)
                .ok_or_else(|| anyhow!("primary clip playback state was not opened"))?;
            let primary_state = &self.active[primary_position];
            let (output_width, output_height) = self.output_size();
            let direct_aspect = active_indices.len() == 1
                && self.edit.delivery.is_none()
                && primary_state.blend_width as u64 * output_height as u64
                    == output_width as u64 * primary_state.blend_height as u64;
            if self.compositor.is_some() && !direct_aspect {
                self.compose_active_frame(&active_indices, second_mix)?
            } else {
                self.active[primary_position]
                    .converter
                    .as_mut()
                    .ok_or_else(|| anyhow!("direct playback converter was not created"))?
                    .convert_read(&self.gpu)?
            }
        } else {
            PreviewFrame {
                width: 0,
                height: 0,
                bgra: Vec::new(),
            }
        };
        self.next_frame += 1;
        let next_frame = self.next_frame;
        self.active.retain(|state| {
            self.layout
                .clip_starts
                .get(state.clip_index)
                .zip(self.layout.clip_frames.get(state.clip_index))
                .is_some_and(|(start, frames)| next_frame < start + frames)
        });
        self.maybe_start_prefetch(primary.0);
        Ok(Some(PlaybackPreviewFrame {
            timeline_frame,
            clip_index: primary.0,
            clip_output_time: (timeline_frame - primary.1) as f64 / self.output_fps,
            frame,
        }))
    }

    fn active_clip_indices(&self, frame: usize) -> Vec<(usize, usize, usize)> {
        let mut active = Vec::new();
        for index in 0..self.edit.tracks[0].clips.len() {
            let Some(start) = self.layout.clip_starts.get(index).copied() else {
                continue;
            };
            let Some(frames) = self.layout.clip_frames.get(index).copied() else {
                continue;
            };
            if frame >= start && frame < start + frames {
                active.push((index, start, frames));
            }
        }
        active
    }

    fn compose_active_frame(
        &mut self,
        active_indices: &[(usize, usize, usize)],
        second_mix: Option<f64>,
    ) -> Result<PreviewFrame> {
        let mut layers = Vec::with_capacity(2);
        for (clip_index, _, _) in active_indices.iter().take(2) {
            let state = self
                .active
                .iter()
                .find(|state| state.clip_index == *clip_index)
                .ok_or_else(|| anyhow!("clip playback state {clip_index} is not active"))?;
            layers.push((
                state.blender.float_texture(),
                state.blend_width,
                state.blend_height,
            ));
        }
        let first_layer = layers
            .first()
            .ok_or_else(|| anyhow!("timeline frame has no compositor input"))?;
        let first = LayerCompositeInput {
            texture: &first_layer.0,
            width: first_layer.1,
            height: first_layer.2,
        };
        let second = layers.get(1).map(|second_layer| {
            (
                LayerCompositeInput {
                    texture: &second_layer.0,
                    width: second_layer.1,
                    height: second_layer.2,
                },
                second_mix.unwrap_or(0.0),
            )
        });
        let compositor = self
            .compositor
            .as_mut()
            .ok_or_else(|| anyhow!("timeline compositor was not created"))?;
        compositor.composite(&self.gpu, first, second)?;
        self.composited_converter
            .as_mut()
            .ok_or_else(|| anyhow!("composited playback converter was not created"))?
            .convert_read(&self.gpu)
    }

    fn ensure_clip_playback(&mut self, clip_index: usize, local_frame: usize) -> Result<()> {
        if let Some(position) = self
            .active
            .iter()
            .position(|state| state.clip_index == clip_index)
        {
            if self.active[position].next_local_frame == local_frame {
                return Ok(());
            }
            self.active.remove(position);
        }
        if let Some(state) = self.take_prefetch(clip_index, local_frame) {
            self.active.push(state);
            return Ok(());
        }
        self.active.push(build_clip_playback(
            &self.gpu,
            &self.base_dir,
            &self.edit,
            self.project_lut.as_ref(),
            self.quality,
            self.output_fps,
            self.output_size(),
            clip_index,
            local_frame,
            self.decode_lookahead_output_frames,
            true,
        )?);
        Ok(())
    }

    fn take_prefetch(&mut self, clip_index: usize, local_frame: usize) -> Option<ClipPlayback> {
        if self.prefetch.as_ref()?.clip_index != clip_index {
            return None;
        }
        let pending = self.prefetch.take()?;
        if local_frame != 0 {
            return None;
        }
        // If we reach the cut before preroll finishes, reusing that decoder
        // avoids repeating the same keyframe walk on a second decoder.
        let result = pending.receiver.recv().ok()?;
        match result {
            Ok(state) => Some(state.0),
            Err(error) => {
                eprintln!("clip prefetch failed for clip {clip_index}: {error}");
                None
            }
        }
    }

    fn maybe_start_prefetch(&mut self, clip_index: usize) {
        if std::env::var_os("HL_PREVIEW_DISABLE_CLIP_PREFETCH").is_some() {
            return;
        }
        if self.edit.tracks[0].clips.len() <= clip_index + 1 {
            return;
        }
        if self.prefetch.is_some() {
            return;
        }
        let next_index = clip_index + 1;
        let Some(next_start) = self.layout.clip_starts.get(next_index).copied() else {
            return;
        };
        let remaining_seconds = next_start.saturating_sub(self.next_frame) as f64 / self.output_fps;
        if remaining_seconds > CLIP_PREFETCH_LEAD_SECONDS {
            return;
        }
        let input = PrefetchInput {
            gpu: SharedGpu(Arc::clone(&self.gpu)),
            base_dir: self.base_dir.clone(),
            edit: self.edit.clone(),
            project_lut: self.project_lut.clone(),
            quality: self.quality,
            output_fps: self.output_fps,
            output_size: self.output_size(),
            next_index,
            direct_converter: true,
            decode_lookahead_output_frames: self.decode_lookahead_output_frames,
        };
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let result = (|| {
                let mut state = build_clip_playback(
                    input.gpu(),
                    &input.base_dir,
                    &input.edit,
                    input.project_lut.as_ref(),
                    input.quality,
                    input.output_fps,
                    input.output_size,
                    input.next_index,
                    0,
                    input.decode_lookahead_output_frames,
                    input.direct_converter,
                )
                .map_err(|error| format!("{error:#}"))?;
                // Advance compressed decode through the first frames of the
                // next clip. The small frame set stays in the slot cache; the
                // expensive keyframe walk and decoder state must not start at
                // the boundary.
                state
                    .stream
                    .ensure(
                        input.gpu(),
                        &mut state.store,
                        state.decode_windows[0].decode_through,
                    )
                    .map_err(|error| format!("warm next clip: {error:#}"))?;
                Ok(SendClipPlayback(state))
            })();
            let _ = sender.send(result);
        });
        self.prefetch = Some(PendingClipPrefetch {
            clip_index: next_index,
            receiver,
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn build_clip_playback(
    gpu: &Gpu,
    base_dir: &Path,
    edit: &EditList,
    project_lut: Option<&LutBinding>,
    quality: PlaybackPreviewQuality,
    output_fps: f64,
    output_size: (u32, u32),
    clip_index: usize,
    local_frame: usize,
    decode_lookahead_output_frames: usize,
    direct_converter: bool,
) -> Result<ClipPlayback> {
    let clip = edit.tracks[0]
        .clips
        .get(clip_index)
        .ok_or_else(|| anyhow!("clip index {clip_index} is out of range"))?
        .clone();
    let source = edit
        .sources
        .iter()
        .find(|source| source.id == clip.source_id)
        .ok_or_else(|| anyhow!("missing source '{}'", clip.source_id))?;
    let input = VideoInput::open(&resolve_source_path(base_dir, source))?;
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
    let clip_frames = clip_output_frame_count(&clip, output_fps);
    let local_frame = local_frame.min(clip_frames.saturating_sub(1));
    let input_color = effective_colorimetry(source, &input, None);
    let (planned_slots, decode_windows, cache_filter) = playback_quality_cache_plan(
        &clip,
        local_frame..clip_frames.max(1),
        input_fps,
        output_fps,
        start_frame,
        end_frame,
        decode_lookahead_output_frames,
        input.max_reorder_ahead(),
        quality.max_taps,
    )?;
    let cache_slots = u32::try_from(planned_slots).context("preview frame cache is too large")?;
    let input_bit_depth = input.codec().bit_depth();
    let decode_start = decode_windows[0].retain_from;
    let stream = ClipFrameStream::new_owned(
        gpu,
        input,
        decode_start,
        cache_slots.saturating_add(1),
        Some(cache_filter),
    )?;
    let store = FrameStore::new_with_format(
        gpu,
        input_width,
        input_height,
        cache_slots,
        YuvPixelFormat::for_bit_depth(input_bit_depth),
    )?;
    let clip_lut = match &clip.lut {
        Some(lut) => Some(load_lut_binding(gpu, base_dir, lut)?),
        None => None,
    };
    let blend_width = scaled_dimension(input_width, quality.resolution_denominator);
    let blend_height = scaled_dimension(input_height, quality.resolution_denominator);
    let blender = Blender::new_with_color(
        gpu,
        blend_width,
        blend_height,
        input_color,
        OutputTransfer::Sdr,
        clip_lut,
        project_lut.cloned(),
    )?;
    let (output_width, output_height) = output_size;
    let converter = if direct_converter {
        Some(BgraPreviewConverter::new(
            gpu,
            &blender.float_texture(),
            output_width,
            output_height,
        )?)
    } else {
        None
    };
    Ok(ClipPlayback {
        stream,
        store,
        blender,
        converter,
        clip_index,
        decode_start_local_frame: local_frame,
        next_local_frame: local_frame,
        clip_frames,
        input_fps,
        start_frame,
        end_frame,
        decode_windows,
        blend_width,
        blend_height,
    })
}

#[derive(Clone, Copy)]
struct PreviewDecodeWindow {
    retain_from: usize,
    decode_through: usize,
}

#[allow(clippy::too_many_arguments)]
fn playback_quality_cache_plan(
    clip: &Clip,
    frames: std::ops::Range<usize>,
    input_fps: f64,
    output_fps: f64,
    start_frame: usize,
    end_frame: usize,
    lookahead_output_frames: usize,
    reorder_margin: usize,
    max_taps: usize,
) -> Result<(usize, Vec<PreviewDecodeWindow>, BTreeSet<usize>)> {
    let mut spans = Vec::with_capacity(frames.len());
    let mut cache_filter = BTreeSet::new();
    for frame in frames {
        let output_time = frame as f64 / output_fps;
        let mapped_seconds = clip.time_map.map_output_time(output_time);
        let source_time = clip.source_range.start.seconds() + mapped_seconds;
        let source_position = source_time * input_fps;
        let speed = clip.time_map.speed_at(output_time);
        let wanted = thin_taps(
            tap_indices(
                &clip.frame_synthesis,
                source_position,
                speed,
                input_fps,
                output_fps,
                start_frame,
                end_frame,
            )?,
            max_taps,
        );
        let min = wanted
            .iter()
            .map(|(index, _)| *index)
            .min()
            .unwrap_or(start_frame);
        let max = wanted.iter().map(|(index, _)| *index).max().unwrap_or(min);
        cache_filter.extend(wanted.iter().map(|(index, _)| *index));
        spans.push(TapSpan { min, max });
    }
    let mut windows = Vec::with_capacity(spans.len());
    let mut future_min = end_frame;
    for (index, span) in spans.iter().enumerate().rev() {
        // A widening temporal window can reach behind the current frame.
        future_min = future_min.min(span.min);
        let end = index
            .saturating_add(lookahead_output_frames)
            .min(spans.len() - 1);
        let decode_through = spans[index..=end]
            .iter()
            .map(|span| span.max)
            .max()
            .unwrap_or(span.max);
        windows.push(PreviewDecodeWindow {
            retain_from: future_min,
            decode_through,
        });
    }
    windows.reverse();
    let demand: Vec<_> = cache_filter.iter().copied().collect();
    let mut decoded_through = 0;
    let mut slot_count = 1;
    for window in &windows {
        decoded_through = decoded_through.max(window.decode_through);
        let start = demand.partition_point(|index| *index < window.retain_from);
        let end = demand
            .partition_point(|index| *index <= decoded_through.saturating_add(reorder_margin));
        slot_count = slot_count.max(end.saturating_sub(start));
    }
    Ok((slot_count, windows, cache_filter))
}

fn scaled_dimension(value: u32, denominator: u32) -> u32 {
    value.div_ceil(denominator.max(1)).max(1)
}

fn thin_taps(mut wanted: Vec<(usize, f64)>, max_taps: usize) -> Vec<(usize, f64)> {
    if max_taps >= MAX_TAPS || max_taps == 0 {
        return wanted;
    }
    let peak = wanted.iter().map(|(_, weight)| *weight).fold(0.0, f64::max);
    wanted.retain(|(_, weight)| *weight >= peak * 0.05);
    if wanted.len() > max_taps {
        wanted = if max_taps == 1 {
            let midpoint = wanted.iter().map(|(_, weight)| weight).sum::<f64>() / 2.0;
            let mut total = 0.0;
            wanted
                .iter()
                .copied()
                .find(|(_, weight)| {
                    total += weight;
                    total >= midpoint
                })
                .into_iter()
                .collect()
        } else {
            (0..max_taps)
                .map(|index| {
                    let position =
                        (index * (wanted.len() - 1) + (max_taps - 1) / 2) / (max_taps - 1);
                    wanted[position]
                })
                .collect()
        };
    }
    let sum: f64 = wanted.iter().map(|(_, weight)| *weight).sum();
    if sum > 0.0 {
        for (_, weight) in &mut wanted {
            *weight /= sum;
        }
    }
    wanted
}

/// Build the same output-time audio mix as final rendering for preview
/// playback: game audio only at instantaneous speed 1.0 plus authored music
/// beds. This is a preview entry point; it does not alter renderer behavior.
pub fn build_preview_audio_timeline(
    edit: &EditList,
    base_dir: &Path,
) -> Result<Option<AudioTimeline>> {
    if !hl_editlist::editlist_has_audio(edit) {
        return Ok(None);
    }
    let output_fps = edit.project.output.fps.fps();
    let expected_frames = timeline_frame_layout(edit).total_frames;
    let output_duration = expected_frames as f64 / output_fps;

    // Use the same ranged decoder as final rendering. In addition to avoiding
    // a full-length decode, prepare_audio keys ranges by canonical path, so a
    // replay used both as game audio and as a music bed is decoded only once.
    crate::audio::prepare_audio(
        edit,
        base_dir,
        output_duration,
        crate::audio_mastering::AudioMasteringOptions::default(),
        // 再生プレビューは常に全体を頭からなので時刻のずらしはない。
        0.0,
    )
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

    #[test]
    fn reduced_quality_removes_faint_taps_and_preserves_single_tap_brightness() {
        let wanted = vec![(0, 0.01), (1, 0.48), (2, 0.5), (3, 0.01)];
        assert_eq!(thin_taps(wanted.clone(), MAX_TAPS), wanted);
        assert_eq!(thin_taps(wanted.clone(), 1), vec![(2, 1.0)]);
        let selected = thin_taps(wanted, 3);
        assert_eq!(
            selected.iter().map(|(index, _)| *index).collect::<Vec<_>>(),
            vec![1, 2]
        );
        assert!((selected.iter().map(|(_, weight)| weight).sum::<f64>() - 1.0).abs() < 1e-12);
    }

    #[test]
    fn thinned_playback_cache_plan_uses_sparse_preview_demand() {
        let clip = Clip {
            id: "clip".into(),
            source_id: "src".into(),
            source_range: hl_editlist::TimeRange {
                start: hl_editlist::RationalTime::ZERO,
                duration: hl_editlist::RationalTime::new(10, 1),
            },
            time_map: hl_editlist::TimeMap::constant(4.0),
            frame_synthesis: hl_editlist::FrameSynthesis::Windowed {
                blur_amount: 2.0,
                weighting: hl_editlist::Weighting::Equal,
            },
            effects: Vec::new(),
            interpolate: None,
            lut: None,
            analysis_ref: None,
        };
        let (slots, windows, filter) =
            playback_quality_cache_plan(&clip, 0..75, 240.0, 30.0, 0, 2400, 2, 0, 3).unwrap();
        assert!(slots <= 9);
        assert_eq!(windows[0].decode_through, 96);
        assert!(
            windows
                .iter()
                .all(|window| filter.contains(&window.decode_through))
        );
        assert!(
            windows
                .windows(2)
                .all(|pair| pair[0].retain_from <= pair[1].retain_from)
        );
        assert!(
            filter.len() < 600,
            "filter retained {} frames",
            filter.len()
        );
    }
}
