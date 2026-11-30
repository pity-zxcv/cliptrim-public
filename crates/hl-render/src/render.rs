use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, anyhow, bail};
use hl_editlist::{
    Clip, Codec, ColorSpace, EditList, EncoderKind, EncoderQuality, FrameSynthesis, OutputSettings,
    OutputTransfer, Source, evaluate_effects, evaluate_transition, timeline_frame_layout,
    transition_after_clip, validate_editlist, window_frame_count, window_weights,
};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::amf::{AmfCodec, AmfEncoderSettings, AmfH264Encoder, AmfPreset};
use crate::audio::{AAC_BITRATE, AUDIO_CHANNELS, AUDIO_SAMPLE_RATE, AudioTimeline};
use crate::blend::{Blender, LutBinding};
use crate::color::InputColorimetry;
use crate::composite::{FrameCompositor, LayerCompositeInput};
use crate::crossamf::{CrossAmfEncoder, CrossAmfEncoderInit};
use crate::encoder::{AacEncoderSettings, Nv12Converter, Nv12Encoder, Nv12EncoderSettings};
use crate::framestore::{FrameStore, YuvPixelFormat};
use crate::gpu::Gpu;
use crate::gpu_timing::{CpuStage, GpuStageMark, GpuStageProfiler};
use crate::input::VideoInput;
use crate::lut::{GpuLut, load_cube_lut};
use stream::ClipFrameStream;

pub(crate) mod stream;

pub mod preview_playback;
pub mod synthetic;

pub(crate) use crate::render_types::clip_output_frame_count;
pub use crate::render_types::{
    EncoderAdapter, ParallelRenderReport, RenderOptions, RenderProgressCallback, RenderReport,
    RenderStage, RenderStageCallback, VideoEncoderBackend,
};

/// True when the AMD AMF runtime library can be loaded. GUI preflight uses
/// this as a cheap availability hint; full encoder initialization can still
/// fall back to Media Foundation.
pub fn amf_runtime_available() -> bool {
    amffi::amf_init().is_ok()
}

pub fn render_editlist(
    editlist_path: &Path,
    output_path: &Path,
    options: &RenderOptions,
) -> Result<RenderReport> {
    render_editlist_with_progress(editlist_path, output_path, options, None)
}

/// Common typed render entry point shared by the GUI and CLI. Relative media
/// paths are resolved once against `base_dir`; the GUI therefore does not need
/// to serialize a copy of the EditList into the system temp directory.
pub fn render_typed_editlist(
    editlist: &EditList,
    base_dir: &Path,
    output_path: &Path,
    options: &RenderOptions,
) -> Result<RenderReport> {
    render_typed_editlist_with_progress(editlist, base_dir, output_path, options, None, None)
}

pub fn render_typed_editlist_with_progress(
    editlist: &EditList,
    base_dir: &Path,
    output_path: &Path,
    options: &RenderOptions,
    progress: Option<RenderProgressCallback>,
    stage: Option<RenderStageCallback>,
) -> Result<RenderReport> {
    if output_path.exists() {
        bail!(
            "output already exists; refusing to overwrite it atomically: {}",
            output_path.display()
        );
    }
    let output_parent = output_path.parent().unwrap_or_else(|| Path::new("."));
    let job_temp =
        crate::pipeline::jobtemp::ExclusiveTempDir::create(output_parent, "hl-render-job")
            .context("allocate render job temporary directory")?;
    let temp_path = job_temp.path().join("output.mp4");
    let result = render_typed_inner(
        editlist,
        base_dir,
        &temp_path,
        output_path,
        options,
        progress,
        stage,
    );
    finish_atomic_render_result(
        result,
        &temp_path,
        output_path,
        editlist.project.output.transfer,
    )
}

pub fn render_editlist_with_progress(
    editlist_path: &Path,
    output_path: &Path,
    options: &RenderOptions,
    progress: Option<RenderProgressCallback>,
) -> Result<RenderReport> {
    if output_path.exists() {
        bail!(
            "output already exists; refusing to overwrite it atomically: {}",
            output_path.display()
        );
    }
    let output_parent = output_path.parent().unwrap_or_else(|| Path::new("."));
    let job_temp =
        crate::pipeline::jobtemp::ExclusiveTempDir::create(output_parent, "hl-render-job")
            .context("allocate render job temporary directory")?;
    let temp_path = job_temp.path().join("output.mp4");
    let result = render_inner(editlist_path, &temp_path, output_path, options, progress);
    finish_atomic_render_result(
        result,
        &temp_path,
        output_path,
        output_transfer_for_editlist(editlist_path),
    )
}

fn finish_atomic_render_result(
    result: Result<RenderReport>,
    temp_path: &Path,
    output_path: &Path,
    transfer: OutputTransfer,
) -> Result<RenderReport> {
    match result {
        Ok(report) => {
            crate::input::mp4color::ensure_output_colr(temp_path, transfer).with_context(|| {
                format!(
                    "write deterministic output color metadata to {}",
                    temp_path.display()
                )
            })?;
            rename_no_overwrite(temp_path, output_path).with_context(|| {
                format!(
                    "commit completed temporary output {} to {} without overwriting",
                    temp_path.display(),
                    output_path.display()
                )
            })?;
            Ok(report)
        }
        Err(error) => Err(error),
    }
}

fn render_typed_inner(
    editlist: &EditList,
    base_dir: &Path,
    temp_output_path: &Path,
    final_output_path: &Path,
    options: &RenderOptions,
    progress: Option<RenderProgressCallback>,
    stage: Option<RenderStageCallback>,
) -> Result<RenderReport> {
    let mut edit = editlist.clone();
    hl_editlist::absolutize_editlist_paths(&mut edit, base_dir);
    if options.parallel_encode
        && options.parallel_segments >= 2
        && edit.smart_render != Some(hl_editlist::SmartRender::Auto)
        && edit.transitions.is_empty()
        && edit.delivery.is_none()
    {
        emit_stage(&stage, RenderStage::Preparation);
        // Process-isolated parallel children fundamentally need JSON files. This
        // job-scoped copy contains absolute media paths, so its location no longer
        // changes path resolution. It is internal to parallel rendering; the normal
        // GUI serial path never serializes the typed EditList.
        let input_path = typed_parallel_input_path(temp_output_path);
        std::fs::write(&input_path, serde_json::to_string_pretty(&edit)?)
            .with_context(|| format!("write parallel render input {}", input_path.display()))?;
        let result = render_inner(
            &input_path,
            temp_output_path,
            final_output_path,
            options,
            progress,
        );
        let _ = std::fs::remove_file(&input_path);
        return result;
    }
    render_serial_inner(
        edit,
        base_dir,
        temp_output_path,
        final_output_path,
        options,
        progress,
        stage,
    )
}

fn typed_parallel_input_path(temp_output_path: &Path) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let stem = temp_output_path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("render");
    let serial = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    temp_output_path.with_file_name(format!(
        ".{stem}.typed-input-{}-{serial}.json",
        std::process::id()
    ))
}

fn emit_stage(stage: &Option<RenderStageCallback>, value: RenderStage) {
    if let Some(callback) = stage {
        callback(value);
    }
}

pub(crate) fn render_inner(
    editlist_path: &Path,
    temp_output_path: &Path,
    final_output_path: &Path,
    options: &RenderOptions,
    progress: Option<RenderProgressCallback>,
) -> Result<RenderReport> {
    let edit_text = std::fs::read_to_string(editlist_path)
        .with_context(|| format!("read EditList {}", editlist_path.display()))?;
    let edit: EditList = serde_json::from_str(&edit_text)
        .with_context(|| format!("parse EditList {}", editlist_path.display()))?;
    // Packet-copy smart rendering is the higher-value path: it preserves
    // compressed source bytes. An EditList that opts into smartRender therefore
    // uses the serial smart/full-reencode path rather than lossy parallel encode.
    if options.parallel_encode
        && options.parallel_segments >= 2
        && edit.smart_render != Some(hl_editlist::SmartRender::Auto)
        && edit.transitions.is_empty()
        && edit.delivery.is_none()
    {
        return crate::parallel::render_parallel_inner(
            editlist_path,
            temp_output_path,
            final_output_path,
            options,
            render_inner,
            progress,
        );
    }
    let base_dir = editlist_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    render_serial_inner(
        edit,
        &base_dir,
        temp_output_path,
        final_output_path,
        options,
        progress,
        None,
    )
}

fn render_serial_inner(
    mut edit: EditList,
    base_dir: &Path,
    temp_output_path: &Path,
    final_output_path: &Path,
    options: &RenderOptions,
    progress: Option<RenderProgressCallback>,
    stage: Option<RenderStageCallback>,
) -> Result<RenderReport> {
    let wall = Instant::now();
    emit_stage(&stage, RenderStage::Preparation);
    let validation = validate_editlist(&edit);
    if !validation.errors.is_empty() {
        let details = validation
            .errors
            .iter()
            .map(|e| format!("{}: {}", e.path, e.message))
            .collect::<Vec<_>>()
            .join("\n");
        bail!("EditList validation failed:\n{details}");
    }
    let mut warnings: Vec<String> = validation
        .warnings
        .iter()
        .map(|w| format!("{}: {}", w.path, w.message))
        .collect();
    if let Some(dir) = &options.frames_png_dir {
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }

    if let Some((width, height)) = options.output_size_override {
        edit.project.output.width = width;
        edit.project.output.height = height;
    }
    if let Some(fps) = options.output_fps_override {
        edit.project.output.fps = fps;
    }

    // AMD loads part of its AMF encode driver stack according to the first
    // D3D11 adapter initialized in the process.  When the experimental iGPU
    // encoder is requested, create its AMF context/component before probing
    // inputs or creating the rendering dGPU device; attach the cross-adapter
    // copy machinery to the dGPU later.
    let mut early_cross_encoder = if matches!(options.encoder_adapter, EncoderAdapter::Igpu)
        && !matches!(options.video_encoder_backend, VideoEncoderBackend::Mf)
        && edit.project.output.codec == Codec::H264
        && amf_unsupported_reason(&edit.project.output).is_none()
        && !options.amf_force_init_failure
    {
        let settings = amf_encoder_settings(&edit.project.output, options);
        Some(
            CrossAmfEncoderInit::new(temp_output_path, settings)
                .map_err(|error| format!("{error:#}")),
        )
    } else {
        None
    };

    let mut inputs = HashMap::new();
    for source in edit.sources.iter().filter(|source| {
        edit.tracks
            .iter()
            .flat_map(|track| track.clips.iter())
            .any(|clip| clip.source_id == source.id)
    }) {
        let path = resolve_source_path(base_dir, source);
        let input = VideoInput::open(&path)?;
        check_source_matches(&edit, source, &input, &mut warnings)?;
        inputs.insert(source.id.clone(), input);
    }

    let gpu = Gpu::create()?;
    let output = &edit.project.output;
    let output_fps = output.fps.fps();
    let expected_frames = timeline_frame_layout(&edit).total_frames;
    let expected_duration = expected_frames as f64 / output_fps;
    let output_needs_full_color_render =
        output.bit_depth != 8 || output.transfer != OutputTransfer::Sdr;
    if output_needs_full_color_render && edit.smart_render == Some(hl_editlist::SmartRender::Auto) {
        warnings.push(
            "smart render is disabled for 10-bit/HDR output because packet copying cannot change the compressed color format".to_string(),
        );
    }
    let smart_evaluation = if edit.smart_render == Some(hl_editlist::SmartRender::Auto)
        && !output_needs_full_color_render
    {
        let probe_dir = crate::pipeline::jobtemp::ExclusiveTempDir::create(
            temp_output_path.parent().unwrap_or_else(|| Path::new(".")),
            "encoder-profile-probe",
        )?;
        let profile = crate::smartrender::probe_output_profile(&gpu, &edit, probe_dir.path())?;
        Some(crate::smartrender::evaluate_sources(
            &edit,
            &inputs,
            Some(&profile),
        ))
    } else {
        None
    };
    if let Some(evaluation) = smart_evaluation.clone()
        && (evaluation.copy_clips > 0
            || evaluation
                .clips
                .iter()
                .any(|clip| clip.bridge_possible && clip.bridge_reencode_seconds > 0.0))
    {
        match crate::smartrender::try_smart_render(crate::smartrender::SmartRenderRequest {
            edit: &edit,
            inputs: &inputs,
            base_dir,
            temp_output_path,
            final_output_path,
            options,
            evaluation,
            serial_render: render_inner,
            wall,
        })? {
            crate::smartrender::SmartRenderOutcome::Rendered(report) => return Ok(*report),
            crate::smartrender::SmartRenderOutcome::FallBack(reason) => {
                warnings.push(format!(
                    "smart render fell back to full re-encode: {reason}"
                ));
            }
        }
    }
    let audio_timeline = crate::audio::prepare_audio(&edit, base_dir, expected_duration)?;
    let video_settings = Nv12EncoderSettings {
        codec: match output.codec {
            Codec::H264 => "h264",
            Codec::Hevc => "hevc",
            Codec::Av1 => "av1",
        }
        .into(),
        width: output.width,
        height: output.height,
        fps_num: output.fps.num,
        fps_den: output.fps.den,
        bitrate: output.bitrate,
        use_hardware: output.encoder == EncoderKind::Hardware,
    };
    let mut encoder = create_render_encoder(
        &gpu,
        temp_output_path,
        output,
        &video_settings,
        options,
        audio_timeline.is_some(),
        &mut warnings,
        early_cross_encoder.take(),
    )?;
    let encoder_name = encoder.encoder_name();
    let mut total_frames = 0usize;
    let project_lut = match &edit.project.lut {
        Some(lut) => Some(load_lut_binding(&gpu, base_dir, lut)?),
        None => None,
    };
    let mut audio_feeder = audio_timeline.as_ref().map(AudioFeeder::new);

    emit_stage(&stage, RenderStage::Synthesis);
    let mut input_colors = Vec::with_capacity(edit.tracks[0].clips.len());
    for clip in &edit.tracks[0].clips {
        let input = inputs
            .get(&clip.source_id)
            .ok_or_else(|| anyhow!("missing probed source '{}'", clip.source_id))?;
        let source = edit
            .sources
            .iter()
            .find(|source| source.id == clip.source_id)
            .ok_or_else(|| anyhow!("missing source '{}'", clip.source_id))?;
        let input_color = effective_colorimetry(source, input, Some(&mut warnings));
        if input_color.transfer != OutputTransfer::Sdr && output.transfer == OutputTransfer::Sdr {
            warnings.push(format!(
                "clip '{}': {:?} HDR input is tone-mapped to SDR BT.709 with a simple reference-white clip; use 10-bit HEVC PQ/HLG output to preserve HDR",
                clip.id, input_color.transfer
            ));
        }
        input_colors.push(input_color);
    }
    let mut stage_profiler = GpuStageProfiler::new(options.profile_stages);
    if edit.delivery.is_some() || !edit.transitions.is_empty() {
        render_composited_timeline(
            &edit,
            &inputs,
            &gpu,
            output_fps,
            &mut encoder,
            options,
            &mut total_frames,
            &progress,
            expected_frames,
            base_dir,
            project_lut.clone(),
            &input_colors,
            audio_feeder.as_mut(),
            &mut stage_profiler,
        )?;
    } else {
        let mut clip_pipeline = None;
        for (clip_index, clip) in edit.tracks[0].clips.iter().enumerate() {
            let input = inputs
                .get(&clip.source_id)
                .ok_or_else(|| anyhow!("missing probed source '{}'", clip.source_id))?;
            render_clip(
                &mut ClipRenderContext {
                    gpu: &gpu,
                    input,
                    output_fps,
                    output_size: (output.width, output.height),
                    encoder: &mut encoder,
                    options,
                    total_frames: &mut total_frames,
                    progress: &progress,
                    total_expected_frames: expected_frames,
                    base_dir,
                    project_lut: project_lut.clone(),
                    input_color: input_colors[clip_index],
                    output_transfer: output.transfer,
                    output_bit_depth: output.bit_depth,
                    stage_profiler: &mut stage_profiler,
                },
                clip,
                clip_index,
                audio_feeder.as_mut(),
                &mut clip_pipeline,
            )?;
        }
    }
    if let Some(feeder) = audio_feeder.as_mut() {
        feeder.finish(&mut encoder)?;
    }
    if total_frames != expected_frames {
        bail!("rendered {total_frames} frames, expected {expected_frames}");
    }

    emit_stage(&stage, RenderStage::Encoding);
    let finalize_started = Instant::now();
    let amf_stats = encoder.finalize().context("finalize encoder")?;
    stage_profiler.add_cpu_seconds(
        CpuStage::FinalizeMux,
        finalize_started.elapsed().as_secs_f64(),
    );
    // MF finalizes its MP4 inside the encoder; AMF/audio uses the packet mux in
    // finalize. Expose the container boundary even though those implementations
    // keep their detailed ownership inside the encoder backends.
    emit_stage(&stage, RenderStage::Mux);
    emit_stage(&stage, RenderStage::Validation);
    validate_encoded_output(
        temp_output_path,
        total_frames,
        output_fps,
        audio_timeline.is_some(),
    )?;

    let elapsed = wall.elapsed().as_secs_f64();
    let stage_profile = if options.profile_stages {
        Some(stage_profiler.finish(&gpu)?)
    } else {
        None
    };
    let output_duration = total_frames as f64 / output_fps;
    Ok(RenderReport {
        output_path: final_output_path.to_string_lossy().to_string(),
        frames: total_frames,
        output_duration_seconds: output_duration,
        elapsed_seconds: elapsed,
        realtime_multiplier: if elapsed > 0.0 {
            output_duration / elapsed
        } else {
            0.0
        },
        width: output.width,
        height: output.height,
        fps: output_fps,
        encoder_name,
        amf_stats,
        warnings,
        parallel: None,
        smart_render: smart_evaluation,
        stage_profile,
    })
}

pub(crate) fn load_lut_binding(
    gpu: &Gpu,
    base_dir: &Path,
    lut: &hl_editlist::Lut,
) -> Result<LutBinding> {
    let path = resolve_path(base_dir, &lut.path);
    let cube = load_cube_lut(&path)?;
    Ok(LutBinding {
        lut: GpuLut::new(gpu, &cube)?,
        intensity: lut.intensity as f32,
    })
}

/// Direct AMF HEVC/AV1 is still unstable on RX 9070 XT (HEVC output crashes,
/// AV1 stalls), so it is opt-in until fixed; otherwise those codecs use MF.
fn experimental_amf_codecs_enabled() -> bool {
    std::env::var_os("CLIPTRIM_EXPERIMENTAL_AMF_CODECS").is_some()
}

fn amf_unsupported_reason(output: &OutputSettings) -> Option<String> {
    if output.codec != Codec::H264 && !experimental_amf_codecs_enabled() {
        return Some(format!(
            "{:?} output uses Media Foundation (direct AMF HEVC/AV1 is experimental)",
            output.codec
        ));
    }
    if output.codec == Codec::H264
        && (output.bit_depth != 8 || output.transfer != OutputTransfer::Sdr)
    {
        return Some(
            "10-bit/HDR H.264 output is not supported by the direct AMF encoder".to_string(),
        );
    }
    if output.encoder != EncoderKind::Hardware {
        return Some(
            "software encoder output cannot use the direct AMF hardware encoder".to_string(),
        );
    }
    None
}

fn mf_render_encoder(
    gpu: &Gpu,
    output_path: &Path,
    output: &OutputSettings,
    video_settings: &Nv12EncoderSettings,
    has_audio: bool,
) -> Result<RenderVideoEncoder> {
    Ok(RenderVideoEncoder::Mf(
        Nv12Encoder::new_with_audio_and_color(
            gpu,
            output_path,
            video_settings,
            has_audio.then_some(AacEncoderSettings {
                sample_rate: AUDIO_SAMPLE_RATE,
                channels: AUDIO_CHANNELS,
                bitrate: AAC_BITRATE,
            }),
            output.bit_depth,
            output.transfer,
        )?,
    ))
}

fn amf_encoder_settings(output: &OutputSettings, options: &RenderOptions) -> AmfEncoderSettings {
    AmfEncoderSettings {
        codec: match output.codec {
            Codec::H264 => AmfCodec::H264,
            Codec::Hevc => AmfCodec::Hevc,
            Codec::Av1 => AmfCodec::Av1,
        },
        bit_depth: output.bit_depth,
        transfer: output.transfer,
        width: output.width,
        height: output.height,
        fps_num: output.fps.num,
        fps_den: output.fps.den,
        bitrate: output.bitrate,
        preset: if output.encoder_quality == EncoderQuality::Quality
            && matches!(options.amf_preset, AmfPreset::TranscodingSpeed)
        {
            AmfPreset::TranscodingQuality
        } else {
            options.amf_preset
        },
        queue_depth: options.amf_queue_depth,
    }
}

fn amf_render_encoder(
    gpu: &Gpu,
    output_path: &Path,
    output: &OutputSettings,
    options: &RenderOptions,
    has_audio: bool,
    warnings: &mut Vec<String>,
    early_cross_encoder: Option<Result<CrossAmfEncoderInit, String>>,
) -> Result<RenderVideoEncoder> {
    if options.amf_force_init_failure {
        bail!("forced AMF encoder initialization failure");
    }
    let settings = amf_encoder_settings(output, options);
    let preset = settings.preset;
    let video = if settings.codec != AmfCodec::H264
        && matches!(options.encoder_adapter, EncoderAdapter::Igpu)
    {
        warnings.push("iGPU cross-adapter encoding is H.264-only; using dGPU AMF encoding".into());
        AmfVideoEncoder::Direct(AmfH264Encoder::new(gpu, output_path, settings)?)
    } else if matches!(options.encoder_adapter, EncoderAdapter::Igpu) {
        let cross = match early_cross_encoder {
            Some(Ok(init)) => match init.attach_dgpu(gpu) {
                Ok(encoder) => Some(encoder),
                Err(error) => {
                    warnings.push(format!(
                        "iGPU cross-adapter attach failed; using dGPU AMF encoding: {error:#}"
                    ));
                    None
                }
            },
            Some(Err(error)) => {
                warnings.push(format!(
                    "early iGPU AMF initialization failed; using dGPU AMF encoding: {error}"
                ));
                None
            }
            None => None,
        };
        match cross {
            Some(encoder) => AmfVideoEncoder::Cross(encoder),
            None => AmfVideoEncoder::Direct(AmfH264Encoder::new(gpu, output_path, settings)?),
        }
    } else {
        AmfVideoEncoder::Direct(AmfH264Encoder::new(gpu, output_path, settings)?)
    };
    let audio_path = amf_auxiliary_path(output_path, "amf-audio");
    let audio = if has_audio {
        Some(crate::encoder::AacEncoder::new(
            &audio_path,
            AacEncoderSettings {
                sample_rate: AUDIO_SAMPLE_RATE,
                channels: AUDIO_CHANNELS,
                bitrate: AAC_BITRATE,
            },
        )?)
    } else {
        None
    };
    Ok(RenderVideoEncoder::Amf(Box::new(AmfRenderEncoder {
        video,
        preset,
        audio,
        output_path: output_path.to_path_buf(),
        audio_path,
    })))
}

#[allow(clippy::too_many_arguments)]
fn create_render_encoder(
    gpu: &Gpu,
    output_path: &Path,
    output: &OutputSettings,
    video_settings: &Nv12EncoderSettings,
    options: &RenderOptions,
    has_audio: bool,
    warnings: &mut Vec<String>,
    early_cross_encoder: Option<Result<CrossAmfEncoderInit, String>>,
) -> Result<RenderVideoEncoder> {
    match options.video_encoder_backend {
        VideoEncoderBackend::Mf => {
            mf_render_encoder(gpu, output_path, output, video_settings, has_audio)
        }
        VideoEncoderBackend::Amf => {
            if let Some(reason) = amf_unsupported_reason(output) {
                bail!("direct AMF encoder cannot be used: {reason}");
            }
            amf_render_encoder(
                gpu,
                output_path,
                output,
                options,
                has_audio,
                warnings,
                early_cross_encoder,
            )
        }
        VideoEncoderBackend::Auto => {
            if let Some(reason) = amf_unsupported_reason(output) {
                warnings.push(format!(
                    "AMF direct encoder skipped ({reason}); using Media Foundation video encoding"
                ));
                return mf_render_encoder(gpu, output_path, output, video_settings, has_audio);
            }
            match amf_render_encoder(
                gpu,
                output_path,
                output,
                options,
                has_audio,
                warnings,
                early_cross_encoder,
            ) {
                Ok(encoder) => Ok(encoder),
                Err(error) => {
                    warnings.push(format!(
                        "AMF direct encoder initialization failed; using Media Foundation video encoding: {error:#}"
                    ));
                    let _ = std::fs::remove_file(output_path);
                    let _ = std::fs::remove_file(amf_auxiliary_path(output_path, "amf-audio"));
                    mf_render_encoder(gpu, output_path, output, video_settings, has_audio)
                }
            }
        }
    }
}

fn amf_auxiliary_path(output_path: &Path, suffix: &str) -> PathBuf {
    let stem = output_path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("render");
    output_path.with_file_name(format!("{stem}.{suffix}.mp4"))
}

enum AmfVideoEncoder {
    Direct(AmfH264Encoder),
    Cross(CrossAmfEncoder),
}

impl AmfVideoEncoder {
    fn is_cross(&self) -> bool {
        matches!(self, Self::Cross(_))
    }

    fn write_frame(&mut self, texture: &ID3D11Texture2D) -> Result<()> {
        match self {
            Self::Direct(encoder) => encoder.write_frame(texture),
            Self::Cross(encoder) => encoder.write_frame(texture),
        }
    }

    fn take_recycled_textures(&self) -> Vec<ID3D11Texture2D> {
        match self {
            Self::Direct(encoder) => encoder.take_recycled_textures(),
            // Cross-adapter AMF owns different iGPU-local textures; the input
            // surface produced by the renderer is copied, not retained there.
            Self::Cross(_) => Vec::new(),
        }
    }

    fn finalize(self) -> Result<(usize, crate::amf::AmfEncoderStats)> {
        match self {
            Self::Direct(encoder) => encoder.finalize(),
            Self::Cross(encoder) => encoder.finalize(),
        }
    }
}

struct AmfRenderEncoder {
    video: AmfVideoEncoder,
    preset: AmfPreset,
    audio: Option<crate::encoder::AacEncoder>,
    output_path: PathBuf,
    audio_path: PathBuf,
}

impl AmfRenderEncoder {
    fn finalize(self) -> Result<(usize, crate::amf::AmfEncoderStats)> {
        let Self {
            video,
            audio,
            output_path,
            audio_path,
            ..
        } = self;
        let result = video.finalize()?;
        if let Some(audio) = audio {
            audio
                .finalize()
                .context("finalize AMF companion AAC stream")?;
            mux_amf_video_and_audio(&output_path, &audio_path)?;
        }
        Ok(result)
    }
}

fn mux_amf_video_and_audio(video_path: &Path, audio_path: &Path) -> Result<()> {
    use crate::packetmux::{
        PacketAudioCopySegment, PacketCopySegment, PacketMuxInput, mux_copy_segments_with_audio,
    };

    let donor_path = amf_auxiliary_path(video_path, "amf-video-donor");
    if donor_path.exists() {
        std::fs::remove_file(&donor_path)
            .with_context(|| format!("remove stale AMF donor {}", donor_path.display()))?;
    }
    std::fs::rename(video_path, &donor_path).with_context(|| {
        format!(
            "move AMF video {} aside as {}",
            video_path.display(),
            donor_path.display()
        )
    })?;
    let result = (|| {
        let video_input = PacketMuxInput::open(&donor_path)?;
        let audio_input = PacketMuxInput::open(audio_path)?;
        let video_count = video_input.video_track().sample_count();
        let audio_count = audio_input
            .audio_track()
            .ok_or_else(|| anyhow!("AMF companion AAC output has no audio track"))?
            .sample_count();
        let video_segments = vec![PacketCopySegment {
            input: 0,
            video_first: 0,
            video_count,
            video_indices: None,
            audio_first: None,
            audio_count: 0,
            inject_video_parameter_sets: false,
        }];
        let audio_segments = vec![PacketAudioCopySegment {
            input: 1,
            audio_first: 0,
            audio_count,
            presentation_start_ticks: 0,
            presentation_duration_ticks: 0,
        }];
        mux_copy_segments_with_audio(
            &[video_input, audio_input],
            &video_segments,
            &audio_segments,
            video_path,
            true,
        )?;
        Ok::<(), anyhow::Error>(())
    })();
    let _ = std::fs::remove_file(&donor_path);
    let _ = std::fs::remove_file(audio_path);
    result
}

enum RenderVideoEncoder {
    Mf(Nv12Encoder),
    Amf(Box<AmfRenderEncoder>),
}

impl RenderVideoEncoder {
    fn encoder_name(&self) -> String {
        match self {
            Self::Mf(encoder) => encoder.encoder_name.clone(),
            Self::Amf(encoder) => {
                if encoder.video.is_cross() {
                    format!("{}_igpu_cross", encoder.preset.label())
                } else {
                    encoder.preset.label().to_string()
                }
            }
        }
    }

    fn write_frame(&mut self, texture: &ID3D11Texture2D) -> Result<()> {
        match self {
            Self::Mf(encoder) => encoder.write_frame(texture),
            Self::Amf(encoder) => encoder.video.write_frame(texture),
        }
    }

    fn take_recycled_textures(&self) -> Vec<ID3D11Texture2D> {
        match self {
            Self::Mf(_) => Vec::new(),
            Self::Amf(encoder) => encoder.video.take_recycled_textures(),
        }
    }

    fn write_audio_pcm(&mut self, samples: &[i16]) -> Result<()> {
        match self {
            Self::Mf(encoder) => encoder.write_audio_pcm(samples),
            Self::Amf(encoder) => {
                let audio = encoder
                    .audio
                    .as_mut()
                    .ok_or_else(|| anyhow!("AMF render has no companion AAC encoder"))?;
                audio.write_pcm(samples)
            }
        }
    }

    fn finalize(self) -> Result<Option<crate::amf::AmfEncoderStats>> {
        match self {
            Self::Mf(encoder) => {
                encoder.finalize()?;
                Ok(None)
            }
            Self::Amf(encoder) => encoder.finalize().map(|(_, stats)| Some(stats)),
        }
    }
}

struct AudioFeeder<'a> {
    timeline: &'a AudioTimeline,
    next_frame: usize,
}

impl<'a> AudioFeeder<'a> {
    fn new(timeline: &'a AudioTimeline) -> Self {
        Self {
            timeline,
            next_frame: 0,
        }
    }

    fn write_until(&mut self, encoder: &mut RenderVideoEncoder, output_time: f64) -> Result<()> {
        let total = self.timeline.frame_count();
        let target = ((output_time * self.timeline.sample_rate as f64) + 1e-6)
            .floor()
            .max(0.0) as usize;
        let target = target.min(total);
        if target <= self.next_frame {
            return Ok(());
        }
        self.write_range(encoder, self.next_frame, target)?;
        self.next_frame = target;
        Ok(())
    }

    fn finish(&mut self, encoder: &mut RenderVideoEncoder) -> Result<()> {
        let total = self.timeline.frame_count();
        if self.next_frame < total {
            let start = self.next_frame;
            self.write_range(encoder, start, total)?;
            self.next_frame = total;
        }
        Ok(())
    }

    fn write_range(
        &self,
        encoder: &mut RenderVideoEncoder,
        start_frame: usize,
        end_frame: usize,
    ) -> Result<()> {
        let channels = self.timeline.channels as usize;
        let start = start_frame * channels;
        let end = end_frame * channels;
        encoder.write_audio_pcm(&self.timeline.samples[start..end])
    }
}

struct ClipRenderContext<'a> {
    gpu: &'a Gpu,
    input: &'a VideoInput,
    output_fps: f64,
    output_size: (u32, u32),
    encoder: &'a mut RenderVideoEncoder,
    options: &'a RenderOptions,
    total_frames: &'a mut usize,
    progress: &'a Option<RenderProgressCallback>,
    total_expected_frames: usize,
    base_dir: &'a Path,
    project_lut: Option<LutBinding>,
    input_color: InputColorimetry,
    output_transfer: OutputTransfer,
    output_bit_depth: u8,
    stage_profiler: &'a mut GpuStageProfiler,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ClipPipelineKey {
    input_width: u32,
    input_height: u32,
    input_format: YuvPixelFormat,
    input_color: InputColorimetry,
    output_size: (u32, u32),
    output_bit_depth: u8,
    output_transfer: OutputTransfer,
    clip_lut: Option<(String, u64)>,
}

struct ClipPipeline {
    key: ClipPipelineKey,
    store: FrameStore,
    blender: Blender,
    converter: Option<Nv12Converter>,
    stream: ClipFrameStream<'static>,
}

impl ClipPipeline {
    #[allow(clippy::too_many_arguments)]
    fn new(
        gpu: &Gpu,
        input: &VideoInput,
        key: ClipPipelineKey,
        cache_slots: usize,
        decode_start: usize,
        clip_lut: Option<LutBinding>,
        project_lut: Option<LutBinding>,
        with_converter: bool,
    ) -> Result<Self> {
        let store = FrameStore::new_with_format(
            gpu,
            input.width,
            input.height,
            cache_slots.max(1) as u32,
            key.input_format,
        )?;
        let blender = Blender::new_with_color(
            gpu,
            input.width,
            input.height,
            key.input_color,
            key.output_transfer,
            clip_lut,
            project_lut,
        )?;
        let converter = if with_converter {
            Some(Nv12Converter::new_with_format(
                gpu,
                &blender.float_texture(),
                (input.width, input.height),
                key.output_size,
                YuvPixelFormat::for_bit_depth(key.output_bit_depth),
                key.output_transfer,
            )?)
        } else {
            None
        };
        let stream = ClipFrameStream::new_owned(
            gpu,
            input.clone(),
            decode_start,
            cache_slots.saturating_add(1).min(u32::MAX as usize) as u32,
            None,
        )?;
        Ok(Self {
            key,
            store,
            blender,
            converter,
            stream,
        })
    }
}

fn clip_lut_key(clip: &Clip) -> Option<(String, u64)> {
    clip.lut
        .as_ref()
        .map(|lut| (lut.path.clone(), lut.intensity.to_bits()))
}

fn render_clip(
    context: &mut ClipRenderContext<'_>,
    clip: &Clip,
    clip_index: usize,
    audio_feeder: Option<&mut AudioFeeder<'_>>,
    pipeline_slot: &mut Option<ClipPipeline>,
) -> Result<()> {
    let gpu = context.gpu;
    let input = context.input;
    let output_fps = context.output_fps;
    let output_size = context.output_size;
    let options = context.options;
    let source_duration = clip.source_range.duration.seconds();
    let clip_frames = clip_output_frame_count(clip, output_fps);
    let input_fps = input.fps;
    let start_frame = (clip.source_range.start.seconds() * input_fps + 1e-7).floor() as usize;
    let range_frames = (source_duration * input_fps).round().max(1.0) as usize;
    let end_frame = (start_frame + range_frames - 1).min(input.frame_count.saturating_sub(1));
    if start_frame >= input.frame_count || end_frame < start_frame {
        bail!(
            "clip {} source range resolves to invalid frame span {}..={} of {} frames",
            clip_index,
            start_frame,
            end_frame,
            input.frame_count
        );
    }
    let (tap_start_frame, tap_end_frame) =
        match context.options.parallel_tap_source_ranges.get(&clip.id) {
            Some((original_start, original_duration)) => {
                let original_start_frame = (*original_start * input_fps + 1e-7).floor() as usize;
                let original_frames = (*original_duration * input_fps).round().max(1.0) as usize;
                (
                    original_start_frame,
                    (original_start_frame + original_frames - 1)
                        .min(input.frame_count.saturating_sub(1)),
                )
            }
            None => (start_frame, end_frame),
        };

    let clip_lut = match &clip.lut {
        Some(lut) => Some(load_lut_binding(gpu, context.base_dir, lut)?),
        None => None,
    };
    let cache_slots = required_cache_slots(
        clip,
        clip_frames,
        input_fps,
        output_fps,
        start_frame,
        end_frame,
        input.max_reorder_ahead(),
    )?;
    let has_parallel_tap_bounds = context
        .options
        .parallel_tap_source_ranges
        .contains_key(&clip.id);
    let lookback = synthesis_lookback_frames(
        &clip.frame_synthesis,
        clip.time_map.speed_at(0.0),
        input_fps,
        output_fps,
    )?;
    let decode_start = if has_parallel_tap_bounds {
        tap_start_frame.max(start_frame.saturating_sub(lookback))
    } else {
        start_frame
    };
    let key = ClipPipelineKey {
        input_width: input.width,
        input_height: input.height,
        input_format: YuvPixelFormat::for_bit_depth(input.codec().bit_depth()),
        input_color: context.input_color,
        output_size,
        output_bit_depth: context.output_bit_depth,
        output_transfer: context.output_transfer,
        clip_lut: clip_lut_key(clip),
    };
    let reusable = pipeline_slot.as_ref().is_some_and(|pipeline| {
        pipeline.key == key && pipeline.store.slot_count as usize >= cache_slots
    });
    if reusable {
        let pipeline = pipeline_slot.as_mut().expect("checked pipeline");
        if pipeline.stream.can_continue_with(input, decode_start) {
            pipeline.stream.continue_from(decode_start);
            pipeline
                .stream
                .release_below(&mut pipeline.store, decode_start);
        } else {
            pipeline.store.reset();
            pipeline.stream = ClipFrameStream::new_owned(
                gpu,
                input.clone(),
                decode_start,
                pipeline.store.slot_count + 1,
                None,
            )?;
        }
    } else {
        *pipeline_slot = Some(ClipPipeline::new(
            gpu,
            input,
            key,
            cache_slots,
            decode_start,
            clip_lut,
            context.project_lut.clone(),
            true,
        )?);
    }
    let pipeline = pipeline_slot
        .as_mut()
        .ok_or_else(|| anyhow!("clip pipeline was not initialized"))?;
    let mut audio_feeder = audio_feeder;

    for local_output_frame in 0..clip_frames {
        let output_time = local_output_frame as f64 / output_fps;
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
            tap_start_frame,
            tap_end_frame,
        )?;
        let indices: Vec<usize> = wanted.iter().map(|(index, _)| *index).collect();
        let frame_cpu = Instant::now();
        context.stage_profiler.begin_frame(gpu)?;
        let inputs_cpu = Instant::now();
        let slots = pipeline.stream.slots(gpu, &mut pipeline.store, &indices)?;
        context
            .stage_profiler
            .add_cpu_seconds(CpuStage::Inputs, inputs_cpu.elapsed().as_secs_f64());
        context.stage_profiler.mark(gpu, GpuStageMark::Inputs);
        let taps: Vec<(u32, f64)> = slots
            .iter()
            .copied()
            .zip(wanted.iter().map(|(_, weight)| *weight))
            .collect();
        let transforms = tap_transforms(clip, &wanted, input_fps, output_fps);
        let blend_cpu = Instant::now();
        pipeline
            .blender
            .blend(gpu, &pipeline.store, &taps, &transforms)?;
        context
            .stage_profiler
            .add_cpu_seconds(CpuStage::BlendLut, blend_cpu.elapsed().as_secs_f64());
        context.stage_profiler.mark(gpu, GpuStageMark::Blend);
        context.stage_profiler.mark(gpu, GpuStageMark::Composite);
        let converter = pipeline
            .converter
            .as_mut()
            .ok_or_else(|| anyhow!("clip pipeline has no NV12 converter"))?;
        for texture in context.encoder.take_recycled_textures() {
            converter.recycle_surface(texture);
        }
        let convert_cpu = Instant::now();
        let nv12 = converter.convert(gpu)?;
        context
            .stage_profiler
            .add_cpu_seconds(CpuStage::Convert, convert_cpu.elapsed().as_secs_f64());
        context.stage_profiler.mark(gpu, GpuStageMark::Convert);
        if let Some(dir) = &options.frames_png_dir
            && options.png_every > 0
            && (*context.total_frames).is_multiple_of(options.png_every)
        {
            let path = dir.join(format!("frame{:06}.png", *context.total_frames));
            save_nv12_png(gpu, &nv12, &path)?;
        }
        let encode_cpu = Instant::now();
        context.encoder.write_frame(&nv12)?;
        context
            .stage_profiler
            .add_cpu_seconds(CpuStage::EncodeSubmit, encode_cpu.elapsed().as_secs_f64());
        context.stage_profiler.mark(gpu, GpuStageMark::Submit);
        *context.total_frames += 1;
        if let Some(progress) = context.progress.as_ref() {
            progress(*context.total_frames, context.total_expected_frames);
        }
        let audio_cpu = Instant::now();
        if let Some(feeder) = audio_feeder.as_mut() {
            feeder.write_until(context.encoder, *context.total_frames as f64 / output_fps)?;
        }
        context
            .stage_profiler
            .add_cpu_seconds(CpuStage::Audio, audio_cpu.elapsed().as_secs_f64());
        context
            .stage_profiler
            .add_cpu_seconds(CpuStage::Total, frame_cpu.elapsed().as_secs_f64());
        context.stage_profiler.end_frame(gpu)?;
        let minimum = indices.iter().copied().min().unwrap_or(start_frame);
        pipeline.stream.release_below(&mut pipeline.store, minimum);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments, clippy::needless_range_loop)]
fn render_composited_timeline(
    edit: &EditList,
    inputs: &HashMap<String, VideoInput>,
    gpu: &Gpu,
    output_fps: f64,
    encoder: &mut RenderVideoEncoder,
    options: &RenderOptions,
    total_frames: &mut usize,
    progress: &Option<RenderProgressCallback>,
    total_expected_frames: usize,
    base_dir: &Path,
    project_lut: Option<LutBinding>,
    input_colors: &[InputColorimetry],
    mut audio_feeder: Option<&mut AudioFeeder<'_>>,
    stage_profiler: &mut GpuStageProfiler,
) -> Result<()> {
    let output = &edit.project.output;
    let output_size = (output.width, output.height);
    let layout = timeline_frame_layout(edit);
    let mode = edit
        .delivery
        .as_ref()
        .map(|delivery| delivery.mode)
        .unwrap_or(hl_editlist::DeliveryMode::CropCenter);
    let mut compositor = FrameCompositor::new(gpu, output.width, output.height, mode)?;
    let mut converter = Nv12Converter::new_with_format(
        gpu,
        &compositor.output_texture(),
        output_size,
        output_size,
        YuvPixelFormat::for_bit_depth(output.bit_depth),
        output.transfer,
    )?;
    let mut active: Vec<ActiveClipRender> = Vec::new();
    // Transitions need at most two live clips. Retired pipelines keep their
    // shaders, frame-store textures, and direct converter here so cutting back
    // to the same input shape/LUT does not compile and allocate everything again.
    let mut pipeline_pool: Vec<ClipPipeline> = Vec::new();
    let clips = &edit.tracks[0].clips;
    for frame in 0..layout.total_frames {
        for clip_index in 0..clips.len() {
            if layout.clip_starts.get(clip_index).copied() != Some(frame) {
                continue;
            }
            let global_end = frame + layout.clip_frames[clip_index];
            active.push(open_active_clip(
                gpu,
                edit,
                inputs,
                clip_index,
                frame,
                global_end,
                output_fps,
                output_size,
                base_dir,
                project_lut.clone(),
                input_colors[clip_index],
                output.transfer,
                output.bit_depth,
                &mut pipeline_pool,
            )?);
        }
        if active.is_empty() {
            bail!("timeline frame {frame} has no active clip");
        }
        active.sort_by_key(|state| state.clip_index);
        let mut adjustment = hl_editlist::TransformSample::IDENTITY;
        let mut second_mix = None;
        if active.len() >= 2 {
            let older = &active[0];
            let younger = &active[1];
            let overlap = layout
                .overlap_frames
                .get(older.clip_index)
                .copied()
                .unwrap_or(0)
                .max(1);
            let weight = ((frame as f64 + 0.5) - younger.global_start as f64) / overlap as f64;
            let weight = weight.clamp(0.0, 1.0);
            if let Some(transition) = transition_after_clip(edit, &clips[older.clip_index].id) {
                adjustment = evaluate_transition(transition, weight, output_fps);
            }
            second_mix = Some(weight);
        }
        let frame_cpu = Instant::now();
        stage_profiler.begin_frame(gpu)?;
        for state in &mut active {
            let local_frame = frame.saturating_sub(state.global_start);
            let clip = &clips[state.clip_index];
            render_active_clip_frame(
                state,
                gpu,
                clip,
                local_frame,
                output_fps,
                adjustment,
                stage_profiler,
            )?;
        }
        let first_state = &active[0];
        let first_texture = first_state.pipeline.blender.float_texture();
        let first = LayerCompositeInput {
            texture: &first_texture,
            width: first_state.pipeline.key.input_width,
            height: first_state.pipeline.key.input_height,
        };
        let second_texture = if active.len() >= 2 {
            Some(active[1].pipeline.blender.float_texture())
        } else {
            None
        };
        let second = second_texture.as_ref().map(|texture| {
            (
                LayerCompositeInput {
                    texture,
                    width: active[1].pipeline.key.input_width,
                    height: active[1].pipeline.key.input_height,
                },
                second_mix.unwrap_or(0.0),
            )
        });
        let recycled_surfaces = encoder.take_recycled_textures();
        let nv12 = if active.len() == 1
            && edit.delivery.is_none()
            && first_state.pipeline.key.input_width as u64 * output.height as u64
                == output.width as u64 * first_state.pipeline.key.input_height as u64
        {
            // Outside overlap regions the compositor is an aspect-preserving
            // identity for matching aspect ratios. Use the clip's direct NV12
            // converter so the common non-overlap path does not pay an extra
            // full-frame FP16 pass.
            let direct = active[0]
                .pipeline
                .converter
                .as_mut()
                .ok_or_else(|| anyhow!("active clip has no direct NV12 converter"))?;
            for texture in recycled_surfaces {
                direct.recycle_surface(texture);
            }
            stage_profiler.mark(gpu, GpuStageMark::Composite);
            let convert_cpu = Instant::now();
            let nv12 = direct.convert(gpu)?;
            stage_profiler.add_cpu_seconds(CpuStage::Convert, convert_cpu.elapsed().as_secs_f64());
            nv12
        } else {
            for texture in recycled_surfaces {
                converter.recycle_surface(texture);
            }
            let composite_cpu = Instant::now();
            let _composed = compositor.composite(gpu, first, second)?;
            stage_profiler
                .add_cpu_seconds(CpuStage::Composite, composite_cpu.elapsed().as_secs_f64());
            stage_profiler.mark(gpu, GpuStageMark::Composite);
            let convert_cpu = Instant::now();
            let nv12 = converter.convert(gpu)?;
            stage_profiler.add_cpu_seconds(CpuStage::Convert, convert_cpu.elapsed().as_secs_f64());
            nv12
        };
        stage_profiler.mark(gpu, GpuStageMark::Convert);
        if let Some(dir) = &options.frames_png_dir
            && options.png_every > 0
            && (*total_frames).is_multiple_of(options.png_every)
        {
            let path = dir.join(format!("frame{:06}.png", *total_frames));
            save_nv12_png(gpu, &nv12, &path)?;
        }
        let encode_cpu = Instant::now();
        encoder.write_frame(&nv12)?;
        stage_profiler.add_cpu_seconds(CpuStage::EncodeSubmit, encode_cpu.elapsed().as_secs_f64());
        stage_profiler.mark(gpu, GpuStageMark::Submit);
        *total_frames += 1;
        if let Some(progress) = progress.as_ref() {
            progress(*total_frames, total_expected_frames);
        }
        let audio_cpu = Instant::now();
        if let Some(feeder) = audio_feeder.as_mut() {
            feeder.write_until(encoder, *total_frames as f64 / output_fps)?;
        }
        stage_profiler.add_cpu_seconds(CpuStage::Audio, audio_cpu.elapsed().as_secs_f64());
        stage_profiler.add_cpu_seconds(CpuStage::Total, frame_cpu.elapsed().as_secs_f64());
        stage_profiler.end_frame(gpu)?;
        let next_frame = frame + 1;
        let mut index = 0usize;
        while index < active.len() {
            if next_frame < active[index].global_end {
                index += 1;
                continue;
            }
            let retired = active.remove(index);
            if pipeline_pool.len() < 2 {
                pipeline_pool.push(retired.pipeline);
            }
        }
    }
    Ok(())
}

struct ActiveClipRender {
    pipeline: ClipPipeline,
    clip_index: usize,
    input_fps: f64,
    start_frame: usize,
    end_frame: usize,
    global_start: usize,
    global_end: usize,
}

#[allow(clippy::too_many_arguments)]
fn open_active_clip(
    gpu: &Gpu,
    edit: &EditList,
    inputs: &HashMap<String, VideoInput>,
    clip_index: usize,
    global_start: usize,
    global_end: usize,
    output_fps: f64,
    output_size: (u32, u32),
    base_dir: &Path,
    project_lut: Option<LutBinding>,
    input_color: InputColorimetry,
    output_transfer: OutputTransfer,
    output_bit_depth: u8,
    pipeline_pool: &mut Vec<ClipPipeline>,
) -> Result<ActiveClipRender> {
    let clip = &edit.tracks[0].clips[clip_index];
    let input = inputs
        .get(&clip.source_id)
        .ok_or_else(|| anyhow!("missing probed source '{}'", clip.source_id))?;
    let input_fps = input.fps;
    let source_duration = clip.source_range.duration.seconds();
    let start_frame = (clip.source_range.start.seconds() * input_fps + 1e-7).floor() as usize;
    let range_frames = (source_duration * input_fps).round().max(1.0) as usize;
    let end_frame = (start_frame + range_frames - 1).min(input.frame_count.saturating_sub(1));
    if start_frame >= input.frame_count || end_frame < start_frame {
        bail!(
            "clip {} source range resolves to invalid frame span {}..={} of {} frames",
            clip_index,
            start_frame,
            end_frame,
            input.frame_count
        );
    }
    let clip_lut = match &clip.lut {
        Some(lut) => Some(load_lut_binding(gpu, base_dir, lut)?),
        None => None,
    };
    let clip_frames = clip_output_frame_count(clip, output_fps);
    let cache_slots = required_cache_slots(
        clip,
        clip_frames,
        input_fps,
        output_fps,
        start_frame,
        end_frame,
        input.max_reorder_ahead(),
    )?;
    let key = ClipPipelineKey {
        input_width: input.width,
        input_height: input.height,
        input_format: YuvPixelFormat::for_bit_depth(input.codec().bit_depth()),
        input_color,
        output_size,
        output_bit_depth,
        output_transfer,
        clip_lut: clip_lut_key(clip),
    };
    let reusable_index = pipeline_pool.iter().position(|pipeline| {
        pipeline.key == key && pipeline.store.slot_count as usize >= cache_slots
    });
    let pipeline = if let Some(index) = reusable_index {
        let mut pipeline = pipeline_pool.remove(index);
        if pipeline.stream.can_continue_with(input, start_frame) {
            pipeline.stream.continue_from(start_frame);
            pipeline
                .stream
                .release_below(&mut pipeline.store, start_frame);
        } else {
            pipeline.store.reset();
            pipeline.stream = ClipFrameStream::new_owned(
                gpu,
                input.clone(),
                start_frame,
                pipeline.store.slot_count + 1,
                None,
            )?;
        }
        pipeline
    } else {
        ClipPipeline::new(
            gpu,
            input,
            key,
            cache_slots,
            start_frame,
            clip_lut,
            project_lut,
            edit.delivery.is_none(),
        )?
    };
    Ok(ActiveClipRender {
        pipeline,
        clip_index,
        input_fps,
        start_frame,
        end_frame,
        global_start,
        global_end,
    })
}

fn render_active_clip_frame(
    state: &mut ActiveClipRender,
    gpu: &Gpu,
    clip: &Clip,
    local_frame: usize,
    output_fps: f64,
    adjustment: hl_editlist::TransformSample,
    stage_profiler: &mut GpuStageProfiler,
) -> Result<()> {
    let output_time = local_frame as f64 / output_fps;
    let mapped_seconds = clip.time_map.map_output_time(output_time);
    let source_time = clip.source_range.start.seconds() + mapped_seconds;
    let source_position = source_time * state.input_fps;
    let speed = clip.time_map.speed_at(output_time);
    let wanted = tap_indices(
        &clip.frame_synthesis,
        source_position,
        speed,
        state.input_fps,
        output_fps,
        state.start_frame,
        state.end_frame,
    )?;
    let indices: Vec<usize> = wanted.iter().map(|(index, _)| *index).collect();
    let minimum = indices.iter().copied().min().unwrap_or(state.start_frame);
    let inputs_cpu = Instant::now();
    let slots =
        state
            .pipeline
            .stream
            .slots_releasing(gpu, &mut state.pipeline.store, &indices, minimum)?;
    stage_profiler.add_cpu_seconds(CpuStage::Inputs, inputs_cpu.elapsed().as_secs_f64());
    stage_profiler.mark(gpu, GpuStageMark::Inputs);
    let taps: Vec<(u32, f64)> = slots
        .iter()
        .copied()
        .zip(wanted.iter().map(|(_, weight)| *weight))
        .collect();
    let mut transforms = tap_transforms(clip, &wanted, state.input_fps, output_fps);
    if adjustment != hl_editlist::TransformSample::IDENTITY {
        for transform in &mut transforms {
            transform.add(adjustment);
        }
    }
    let blend_cpu = Instant::now();
    state
        .pipeline
        .blender
        .blend(gpu, &state.pipeline.store, &taps, &transforms)?;
    stage_profiler.add_cpu_seconds(CpuStage::BlendLut, blend_cpu.elapsed().as_secs_f64());
    stage_profiler.mark(gpu, GpuStageMark::Blend);
    state
        .pipeline
        .stream
        .release_below(&mut state.pipeline.store, minimum);
    Ok(())
}

fn synthesis_lookback_frames(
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

fn add_weight(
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

fn resolve_path(base_dir: &Path, raw: &str) -> PathBuf {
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

fn output_transfer_for_editlist(editlist_path: &Path) -> OutputTransfer {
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

fn required_cache_slots(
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

fn check_source_matches(
    edit: &EditList,
    source: &Source,
    input: &VideoInput,
    warnings: &mut Vec<String>,
) -> Result<()> {
    if input.width != source.width || input.height != source.height {
        bail!(
            "source '{}' dimensions differ from the EditList: probe {}x{}, schema {}x{}",
            source.id,
            input.width,
            input.height,
            source.width,
            source.height
        );
    }
    if (input.fps - source.fps).abs() > 0.25 {
        bail!(
            "source '{}' fps differs from the EditList: probe {:.3}, schema {:.3}",
            source.id,
            input.fps,
            source.fps
        );
    }
    if (input.fps - source.fps).abs() > 0.005 {
        warnings.push(format!(
            "sources['{}']: probed fps {:.6} differs slightly from schema fps {:.6}; using the probed value",
            source.id, input.fps, source.fps
        ));
    }
    for clip in edit.tracks[0]
        .clips
        .iter()
        .filter(|clip| clip.source_id == source.id)
    {
        if clip.source_range.end_seconds() > input.duration_seconds + 0.02 {
            bail!(
                "clip '{}' ends at {:.6}s but probed source duration is {:.6}s",
                clip.id,
                clip.source_range.end_seconds(),
                input.duration_seconds
            );
        }
    }
    Ok(())
}

pub(crate) fn validate_encoded_output(
    path: &Path,
    expected_frames: usize,
    fps: f64,
    expect_audio: bool,
) -> Result<()> {
    let probe = VideoInput::open(path).context("encoded output cannot be probed")?;
    if probe.frame_count != expected_frames {
        bail!(
            "encoded frame count {} != expected {}",
            probe.frame_count,
            expected_frames
        );
    }
    let expected_duration = expected_frames as f64 / fps;
    if (probe.duration_seconds - expected_duration).abs() > 0.12 {
        bail!(
            "encoded duration {:.6}s differs from expected {:.6}s",
            probe.duration_seconds,
            expected_duration
        );
    }
    let expected_audio_tracks = usize::from(expect_audio);
    if probe.audio_track_count != expected_audio_tracks {
        bail!(
            "encoded output has {} audio tracks, expected {}",
            probe.audio_track_count,
            expected_audio_tracks
        );
    }
    Ok(())
}

#[cfg(windows)]
fn rename_no_overwrite(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW};

    let from_wide: Vec<u16> = from
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let to_wide: Vec<u16> = to
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        MoveFileExW(
            windows::core::PCWSTR::from_raw(from_wide.as_ptr()),
            windows::core::PCWSTR::from_raw(to_wide.as_ptr()),
            MOVEFILE_WRITE_THROUGH,
        )
    }
    .map_err(|error| std::io::Error::from_raw_os_error(error.code().0))
}

#[cfg(not(windows))]
fn rename_no_overwrite(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::hard_link(from, to)?;
    std::fs::remove_file(from)
}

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
            let weight = ((frame as f64 + 0.5) - younger_start as f64) / overlap as f64;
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

fn read_nv12_bgra(gpu: &Gpu, texture: &ID3D11Texture2D) -> Result<PreviewFrame> {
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
                let yy = *base.add(y * pitch + x) as f32;
                let uvx = x / 2 * 2;
                let uvy = height + y / 2;
                let u = *base.add(uvy * pitch + uvx) as f32 - 128.0;
                let v = *base.add(uvy * pitch + uvx + 1) as f32 - 128.0;
                let c = 1.164 * (yy - 16.0);
                let r = (c + 1.5748 * v).clamp(0.0, 255.0) as u8;
                let g = (c - 0.1873 * u - 0.4681 * v).clamp(0.0, 255.0) as u8;
                let b = (c + 1.8556 * u).clamp(0.0, 255.0) as u8;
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

fn create_texture(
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
                let yy = *base.add(y * pitch + x) as f32;
                let uvx = x / 2 * 2;
                let uvy = height + y / 2;
                let u = *base.add(uvy * pitch + uvx) as f32 - 128.0;
                let v = *base.add(uvy * pitch + uvx + 1) as f32 - 128.0;
                let c = 1.164 * (yy - 16.0);
                let r = (c + 1.5748 * v).clamp(0.0, 255.0) as u8;
                let g = (c - 0.1873 * u - 0.4681 * v).clamp(0.0, 255.0) as u8;
                let b = (c + 1.8556 * u).clamp(0.0, 255.0) as u8;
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

#[cfg(test)]
mod tests {
    use super::*;
    use hl_editlist::{FrameSynthesis, Weighting};

    #[test]
    fn output_quality_selects_transcoding_quality_unless_cli_overrides() {
        let mut output = OutputSettings {
            encoder_quality: EncoderQuality::Quality,
            ..Default::default()
        };
        let options = RenderOptions::default();
        assert_eq!(
            amf_encoder_settings(&output, &options).preset,
            AmfPreset::TranscodingQuality
        );
        let explicit = RenderOptions {
            amf_preset: AmfPreset::TranscodingBalanced,
            ..Default::default()
        };
        assert_eq!(
            amf_encoder_settings(&output, &explicit).preset,
            AmfPreset::TranscodingBalanced
        );
        output.encoder_quality = EncoderQuality::Speed;
        assert_eq!(
            amf_encoder_settings(&output, &options).preset,
            AmfPreset::TranscodingSpeed
        );
    }

    #[test]
    fn nearest_selects_rounded_source_frame() {
        let taps = tap_indices(&FrameSynthesis::Nearest, 4.49, 1.0, 60.0, 60.0, 0, 100).unwrap();
        assert_eq!(taps, vec![(4, 1.0)]);
        let taps = tap_indices(&FrameSynthesis::Nearest, 4.51, 1.0, 60.0, 60.0, 0, 100).unwrap();
        assert_eq!(taps, vec![(5, 1.0)]);
    }

    #[test]
    fn blend2_interpolates_neighboring_frames() {
        let taps = tap_indices(&FrameSynthesis::Blend2, 4.25, 1.0, 60.0, 60.0, 0, 100).unwrap();
        assert_eq!(taps.len(), 2);
        assert_eq!(taps[0].0, 4);
        assert_eq!(taps[1].0, 5);
        assert!((taps[0].1 - 0.75).abs() < 1e-12);
        assert!((taps[1].1 - 0.25).abs() < 1e-12);
    }

    fn commit_test_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "hl-render-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn no_overwrite_commit_moves_output() {
        let dir = commit_test_dir("commit-success");
        let source = dir.join("source.mp4");
        let dest = dir.join("dest.mp4");
        std::fs::write(&source, b"completed").unwrap();
        rename_no_overwrite(&source, &dest).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"completed");
        assert!(!source.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_overwrite_commit_preserves_existing_destination_and_source() {
        let dir = commit_test_dir("commit-no-overwrite");
        let source = dir.join("source.mp4");
        let dest = dir.join("dest.mp4");
        std::fs::write(&source, b"new").unwrap();
        std::fs::write(&dest, b"existing").unwrap();
        assert!(rename_no_overwrite(&source, &dest).is_err());
        assert_eq!(std::fs::read(&dest).unwrap(), b"existing");
        assert_eq!(std::fs::read(&source).unwrap(), b"new");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_no_overwrite_commits_have_exactly_one_winner() {
        let dir = commit_test_dir("commit-race");
        for round in 0..32 {
            let first = dir.join(format!("first-{round}.mp4"));
            let second = dir.join(format!("second-{round}.mp4"));
            let dest = dir.join(format!("dest-{round}.mp4"));
            std::fs::write(&first, format!("first-{round}")).unwrap();
            std::fs::write(&second, format!("second-{round}")).unwrap();
            let first_dest = dest.clone();
            let second_dest = dest.clone();
            let a = std::thread::spawn(move || rename_no_overwrite(&first, &first_dest).is_ok());
            let b = std::thread::spawn(move || rename_no_overwrite(&second, &second_dest).is_ok());
            let wins = usize::from(a.join().unwrap()) + usize::from(b.join().unwrap());
            assert_eq!(wins, 1, "round {round}");
            assert!(dest.exists());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_overwrite_commit_fails_when_destination_is_unusable() {
        let dir = commit_test_dir("commit-denied");
        let source = dir.join("source.mp4");
        let dest = dir.join("dest.mp4");
        std::fs::write(&source, b"new").unwrap();
        std::fs::create_dir(&dest).unwrap();
        assert!(rename_no_overwrite(&source, &dest).is_err());
        assert!(dest.is_dir());
        assert_eq!(std::fs::read(&source).unwrap(), b"new");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn windowed_window_depends_on_speed() {
        let synthesis = FrameSynthesis::Windowed {
            blur_amount: 1.0,
            weighting: Weighting::Equal,
        };
        let fast = tap_indices(&synthesis, 100.0, 1.0, 240.0, 60.0, 0, 200).unwrap();
        let slow = tap_indices(&synthesis, 100.0, 0.25, 240.0, 60.0, 0, 200).unwrap();
        assert_eq!(fast.len(), 5);
        assert_eq!(slow.len(), 1);
    }

    fn cache_plan_clip(synthesis: FrameSynthesis) -> Clip {
        Clip {
            id: "clip".into(),
            source_id: "src".into(),
            source_range: hl_editlist::TimeRange {
                start: hl_editlist::RationalTime::ZERO,
                duration: hl_editlist::RationalTime::new(10, 1),
            },
            time_map: hl_editlist::TimeMap::constant(1.0),
            frame_synthesis: synthesis,
            effects: Vec::new(),
            interpolate: None,
            lut: None,
            analysis_ref: None,
        }
    }

    #[test]
    fn export_cache_slots_are_the_live_window_plus_one_output_step() {
        let clip = cache_plan_clip(FrameSynthesis::Windowed {
            blur_amount: 1.0,
            weighting: Weighting::Equal,
        });
        assert_eq!(
            required_cache_slots(&clip, 600, 240.0, 60.0, 0, 2400, 0).unwrap(),
            9
        );
        assert_eq!(
            required_cache_slots(&clip, 600, 240.0, 60.0, 0, 2400, 2).unwrap(),
            11
        );
    }

    #[test]
    fn playback_cache_plan_adds_only_the_output_ring_lookahead() {
        let clip = cache_plan_clip(FrameSynthesis::Windowed {
            blur_amount: 1.0,
            weighting: Weighting::Equal,
        });
        assert_eq!(
            playback_cache_plan(&clip, 600, 240.0, 60.0, 0, 2400, 2, 0).unwrap(),
            (13, 8)
        );
        assert_eq!(
            playback_cache_plan(&clip, 600, 240.0, 60.0, 0, 2400, 0, 0).unwrap(),
            (5, 0)
        );
    }
}
