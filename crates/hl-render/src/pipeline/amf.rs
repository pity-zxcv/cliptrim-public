//! Direct AMD AMF H.264 encoder.
//!
//! Compressed Annex-B output is streamed to a temporary `.h264` file as it
//! arrives. ffmpeg is used only to parse that elementary stream into a donor
//! MP4; the final output is written by the repository's packet mux.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use amffi::components::colorspace::{
    AMFColorPrimaries, AMFColorTransferCharacteristics, AMFVideoConvertColorProfileEnum,
};
use amffi::components::component::AMFComponent;
use amffi::components::video_encoder_vce::*;
use amffi::core::buffer::AMFBuffer;
use amffi::core::context::AMFContext;
use amffi::core::interface::Interface;
use amffi::core::platform::{AMFRate, AMFSize};
use amffi::core::result::AMFError;
use amffi::core::surface::{AMFSurface, AMFSurfaceFormat};
use amffi::core::variant::AMFVariants;
use amffi::core::version::AMF_VERSION;
use anyhow::{Context as _, Result, anyhow, bail};
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;

use crate::gpu::Gpu;
pub use crate::render_types::{AmfEncoderStats, AmfPreset};

#[derive(Clone, Debug)]
pub struct AmfEncoderSettings {
    pub width: u32,
    pub height: u32,
    pub fps_num: u32,
    pub fps_den: u32,
    pub bitrate: u32,
    pub preset: AmfPreset,
    pub queue_depth: usize,
}

struct PendingInput {
    _texture: ID3D11Texture2D,
    _surface: AMFSurface,
}

// These objects are only ownership tokens while AMF asynchronously consumes
// the input. The renderer's D3D11 device is created with multithread
// protection, and no rendering method is invoked on the textures here.
unsafe impl Send for PendingInput {}

struct SharedState {
    output_frames: usize,
    pending_inputs: BTreeMap<i64, PendingInput>,
    output_error: Option<String>,
    output_empty_polls: u64,
}

pub struct AmfH264Encoder {
    context: AMFContext,
    component: AMFComponent,
    output_thread: Option<JoinHandle<Result<()>>>,
    shared: Arc<Mutex<SharedState>>,
    in_flight: Arc<AtomicUsize>,
    draining: Arc<AtomicBool>,
    path: PathBuf,
    elementary_path: PathBuf,
    settings: AmfEncoderSettings,
    frame_index: i64,
    frame_duration_100ns: i64,
    pub stats: AmfEncoderStats,
    finished: bool,
}

impl AmfH264Encoder {
    pub fn new(gpu: &Gpu, path: &Path, settings: AmfEncoderSettings) -> Result<Self> {
        if settings.queue_depth == 0 || settings.fps_num == 0 || settings.fps_den == 0 {
            bail!("invalid AMF encoder queue depth or frame rate");
        }
        let library = amffi::amf_init().context("load amfrt64.dll")?;
        let version = library.query_version().unwrap_or(0);
        let factory = library
            .init_factory(AMF_VERSION)
            .map_err(|error| anyhow!("AMFInit: {error:?}"))?;
        let context = factory.create_context().context("AMF CreateContext")?;
        context
            .init_dx11(Some(gpu.device()), amffi::core::data::AMFDXVersion::DX11_0)
            .context("AMF InitDX11")?;
        let component = factory
            .create_component(&context, AMF_VIDEO_ENCODER_VCE_AVC)
            .context("AMF create H.264 encoder")?;
        configure(&component, &settings)?;
        component
            .init(
                AMFSurfaceFormat::Nv12,
                settings.width as i32,
                settings.height as i32,
            )
            .context("AMF encoder Init")?;

        let mut readback = BTreeMap::new();
        for (key, name) in [
            ("usage", AMF_VIDEO_ENCODER_USAGE),
            ("quality_preset", AMF_VIDEO_ENCODER_QUALITY_PRESET),
            ("rate_control_method", AMF_VIDEO_ENCODER_RATE_CONTROL_METHOD),
            ("target_bitrate", AMF_VIDEO_ENCODER_TARGET_BITRATE),
            ("peak_bitrate", AMF_VIDEO_ENCODER_PEAK_BITRATE),
            ("vbv_buffer_size", AMF_VIDEO_ENCODER_VBV_BUFFER_SIZE),
            ("max_num_ref_frames", AMF_VIDEO_ENCODER_MAX_NUM_REFRAMES),
            ("b_pic_pattern", AMF_VIDEO_ENCODER_B_PIC_PATTERN),
            (
                "max_consecutive_b_pictures",
                AMF_VIDEO_ENCODER_MAX_CONSECUTIVE_BPICTURES,
            ),
            ("pre_analysis", AMF_VIDEO_ENCODER_PRE_ANALYSIS_ENABLE),
            ("preencode", AMF_VIDEO_ENCODER_PREENCODE_ENABLE),
            ("adaptive_minigop", AMF_VIDEO_ENCODER_ADAPTIVE_MINIGOP),
            ("profile", AMF_VIDEO_ENCODER_PROFILE),
            ("profile_level", AMF_VIDEO_ENCODER_PROFILE_LEVEL),
            ("idr_period", AMF_VIDEO_ENCODER_IDR_PERIOD),
            (
                "num_hw_instances",
                AMF_VIDEO_ENCODER_CAP_NUM_OF_HW_INSTANCES,
            ),
            ("max_throughput", AMF_VIDEO_ENCODER_CAP_MAX_THROUGHPUT),
            (
                "requested_throughput",
                AMF_VIDEO_ENCODER_CAP_REQUESTED_THROUGHPUT,
            ),
        ] {
            if let Ok(value) = component.get_property(name) {
                readback.insert(key.to_string(), variant_string(&value));
            }
        }

        let elementary_path = path.with_extension("h264");
        let elementary_file = File::create(&elementary_path).with_context(|| {
            format!("create AMF elementary stream {}", elementary_path.display())
        })?;
        let shared = Arc::new(Mutex::new(SharedState {
            output_frames: 0,
            pending_inputs: BTreeMap::new(),
            output_error: None,
            output_empty_polls: 0,
        }));
        let in_flight = Arc::new(AtomicUsize::new(0));
        let draining = Arc::new(AtomicBool::new(false));
        let output_thread = {
            let component = component.clone();
            let shared = Arc::clone(&shared);
            let in_flight = Arc::clone(&in_flight);
            let draining = Arc::clone(&draining);
            std::thread::spawn(move || {
                output_loop(component, shared, in_flight, draining, elementary_file)
            })
        };
        Ok(Self {
            context,
            component,
            output_thread: Some(output_thread),
            shared,
            in_flight,
            draining,
            path: path.to_path_buf(),
            elementary_path,
            frame_duration_100ns: ((10_000_000u128 * settings.fps_den as u128
                + settings.fps_num as u128 / 2)
                / settings.fps_num as u128) as i64,
            settings,
            frame_index: 0,
            stats: AmfEncoderStats {
                runtime_version: format!(
                    "{}.{}.{}.{}",
                    version >> 48,
                    (version >> 32) & 0xffff,
                    (version >> 16) & 0xffff,
                    version & 0xffff
                ),
                readback,
                ..AmfEncoderStats::default()
            },
            finished: false,
        })
    }

    pub fn in_flight(&self) -> usize {
        self.in_flight.load(Ordering::Acquire)
    }

    pub fn write_frame(&mut self, texture: &ID3D11Texture2D) -> Result<()> {
        while self.in_flight.load(Ordering::Acquire) >= self.settings.queue_depth {
            let wait = Instant::now();
            std::thread::sleep(Duration::from_millis(1));
            self.stats.queue_blocked_seconds += wait.elapsed().as_secs_f64();
        }
        self.check_output_error()?;
        let pts = self.frame_index * self.frame_duration_100ns;
        let surface = self
            .context
            .create_surface_from_dx11_native(texture)
            .context("wrap NV12 texture as AMFSurface")?;
        surface.set_pts(pts);
        surface.set_duration(self.frame_duration_100ns);
        self.shared
            .lock()
            .expect("poisoned AMF state")
            .pending_inputs
            .insert(
                pts,
                PendingInput {
                    _texture: texture.clone(),
                    _surface: surface.clone(),
                },
            );
        self.in_flight.fetch_add(1, Ordering::AcqRel);
        loop {
            match self.component.submit_input(&surface) {
                Ok(()) => break,
                Err(AMFError::InputFull) => {
                    let wait = Instant::now();
                    self.stats.input_full_waits += 1;
                    std::thread::sleep(Duration::from_millis(1));
                    self.stats.input_full_wait_seconds += wait.elapsed().as_secs_f64();
                }
                Err(error) => {
                    self.in_flight.fetch_sub(1, Ordering::AcqRel);
                    self.shared
                        .lock()
                        .expect("poisoned AMF state")
                        .pending_inputs
                        .remove(&pts);
                    return Err(anyhow!("AMF SubmitInput: {error:?}"));
                }
            }
        }
        self.stats.max_in_flight = self
            .stats
            .max_in_flight
            .max(self.in_flight.load(Ordering::Acquire));
        self.frame_index += 1;
        Ok(())
    }

    pub fn finalize(mut self) -> Result<(usize, AmfEncoderStats)> {
        if self.finished {
            bail!("AMF encoder finalized twice");
        }
        self.finished = true;
        self.component.drain().context("AMF Drain")?;
        self.draining.store(true, Ordering::Release);
        if let Some(thread) = self.output_thread.take() {
            thread
                .join()
                .map_err(|_| anyhow!("AMF output thread panicked"))??;
        }
        self.check_output_error()?;
        let shared = self.shared.lock().expect("poisoned AMF state");
        if !shared.pending_inputs.is_empty() {
            bail!(
                "AMF finished with {} pending inputs",
                shared.pending_inputs.len()
            );
        }
        if shared.output_frames != self.frame_index as usize {
            bail!(
                "AMF encoded {} frames for {} inputs",
                shared.output_frames,
                self.frame_index
            );
        }
        self.stats.output_empty_polls = shared.output_empty_polls;
        drop(shared);
        mux_annexb_with_ffmpeg(
            &self.elementary_path,
            &self.path,
            self.settings.fps_num,
            self.settings.fps_den,
        )?;
        crate::input::mp4color::ensure_output_colr(&self.path, hl_editlist::OutputTransfer::Sdr)
            .context("write AMF output color metadata")?;
        Ok((self.frame_index as usize, self.stats.clone()))
    }

    fn check_output_error(&self) -> Result<()> {
        if let Some(error) = self
            .shared
            .lock()
            .expect("poisoned AMF state")
            .output_error
            .clone()
        {
            bail!("AMF output thread: {error}");
        }
        Ok(())
    }
}

impl Drop for AmfH264Encoder {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.component.drain();
            self.draining.store(true, Ordering::Release);
            if let Some(thread) = self.output_thread.take() {
                let _ = thread.join();
            }
        }
        let _ = self.component.terminate();
        let _ = self.context.terminate();
        if !self.finished {
            let _ = std::fs::remove_file(&self.elementary_path);
        }
    }
}

fn usage_quality(preset: AmfPreset) -> (i64, i64) {
    match preset {
        AmfPreset::TranscodingBalanced => (
            AMFVideoEncoderUsage::Transcoding as i64,
            AMFVideoEncoderQualityPreset::Balanced as i64,
        ),
        AmfPreset::TranscodingSpeed => (
            AMFVideoEncoderUsage::Transcoding as i64,
            AMFVideoEncoderQualityPreset::Speed as i64,
        ),
        AmfPreset::LowLatencySpeed => (
            AMFVideoEncoderUsage::LowLatency as i64,
            AMFVideoEncoderQualityPreset::Speed as i64,
        ),
    }
}

fn configure(component: &AMFComponent, settings: &AmfEncoderSettings) -> Result<()> {
    let (usage, quality) = usage_quality(settings.preset);
    set_i64(component, AMF_VIDEO_ENCODER_USAGE, usage)?;
    set_i64(component, AMF_VIDEO_ENCODER_QUALITY_PRESET, quality)?;
    component
        .set_property(
            AMF_VIDEO_ENCODER_FRAMESIZE,
            AMFSize::new(settings.width as i32, settings.height as i32),
        )
        .context("set FrameSize")?;
    component
        .set_property(
            AMF_VIDEO_ENCODER_FRAMERATE,
            AMFRate::new(settings.fps_num, settings.fps_den),
        )
        .context("set FrameRate")?;
    set_i64(
        component,
        AMF_VIDEO_ENCODER_PROFILE,
        AMFVideoEncoderProfile::Baseline as i64,
    )?;
    set_i64(
        component,
        AMF_VIDEO_ENCODER_PROFILE_LEVEL,
        if settings.height > 1080 {
            AMFVideoEncoderH264Level::_5_2 as i64
        } else {
            AMFVideoEncoderH264Level::_4_2 as i64
        },
    )?;
    set_i64(
        component,
        AMF_VIDEO_ENCODER_SCANTYPE,
        AMFVideoEncoderScantype::Progressive as i64,
    )?;
    set_i64(
        component,
        AMF_VIDEO_ENCODER_RATE_CONTROL_METHOD,
        AMFVideoEncoderRateControlMethod::Cbr as i64,
    )?;
    set_i64(
        component,
        AMF_VIDEO_ENCODER_TARGET_BITRATE,
        i64::from(settings.bitrate),
    )?;
    set_i64(
        component,
        AMF_VIDEO_ENCODER_PEAK_BITRATE,
        i64::from(settings.bitrate),
    )?;
    set_i64(
        component,
        AMF_VIDEO_ENCODER_VBV_BUFFER_SIZE,
        i64::from(settings.bitrate),
    )?;
    set_i64(component, AMF_VIDEO_ENCODER_INITIAL_VBV_BUFFER_FULLNESS, 64)?;
    set_bool(component, AMF_VIDEO_ENCODER_PRE_ANALYSIS_ENABLE, false)?;
    set_i64(
        component,
        AMF_VIDEO_ENCODER_PREENCODE_ENABLE,
        AMFVideoEncoderPreencodeMode::Disable as i64,
    )?;
    set_bool(component, AMF_VIDEO_ENCODER_ADAPTIVE_MINIGOP, false)?;
    set_i64(component, AMF_VIDEO_ENCODER_B_PIC_PATTERN, 0)?;
    set_i64(component, AMF_VIDEO_ENCODER_MAX_CONSECUTIVE_BPICTURES, 0)?;
    set_bool(component, AMF_VIDEO_ENCODER_B_REFERENCE_ENABLE, false)?;
    set_i64(component, AMF_VIDEO_ENCODER_MAX_NUM_REFRAMES, 1)?;
    set_i64(component, AMF_VIDEO_ENCODER_MAX_LTR_FRAMES, 0)?;
    set_bool(
        component,
        AMF_VIDEO_ENCODER_RATE_CONTROL_SKIP_FRAME_ENABLE,
        false,
    )?;
    set_bool(component, AMF_VIDEO_ENCODER_FILLER_DATA_ENABLE, true)?;
    set_bool(component, AMF_VIDEO_ENCODER_ENFORCE_HRD, true)?;
    // MF's AMD H.264 output in the Phase 0/4 baseline contains only the
    // initial keyframe in a 60 second export. Use a period far beyond the
    // benchmark length so both encoders are compared at the same effective
    // GOP instead of giving AMF a different four-second GOP.
    set_i64(component, AMF_VIDEO_ENCODER_IDR_PERIOD, 1_000_000)?;
    set_i64(component, AMF_VIDEO_ENCODER_SLICES_PER_FRAME, 1)?;
    set_i64(
        component,
        AMF_VIDEO_ENCODER_OUTPUT_MODE,
        AMFVideoEncoderOutputMode::Frame as i64,
    )?;
    set_bool(component, AMF_VIDEO_ENCODER_FULL_RANGE_COLOR, false)?;
    set_bool(component, AMF_VIDEO_ENCODER_INSERT_AUD, false)?;
    set_i64(
        component,
        AMF_VIDEO_ENCODER_INPUT_COLOR_PROFILE,
        AMFVideoConvertColorProfileEnum::_709 as i64,
    )?;
    set_i64(
        component,
        AMF_VIDEO_ENCODER_OUTPUT_COLOR_PROFILE,
        AMFVideoConvertColorProfileEnum::_709 as i64,
    )?;
    set_i64(
        component,
        AMF_VIDEO_ENCODER_INPUT_COLOR_PRIMARIES,
        AMFColorPrimaries::BT709 as i64,
    )?;
    set_i64(
        component,
        AMF_VIDEO_ENCODER_OUTPUT_COLOR_PRIMARIES,
        AMFColorPrimaries::BT709 as i64,
    )?;
    set_i64(
        component,
        AMF_VIDEO_ENCODER_INPUT_TRANSFER_CHARACTERISTIC,
        AMFColorTransferCharacteristics::BT709 as i64,
    )?;
    set_i64(
        component,
        AMF_VIDEO_ENCODER_OUTPUT_TRANSFER_CHARACTERISTIC,
        AMFColorTransferCharacteristics::BT709 as i64,
    )?;
    if matches!(settings.preset, AmfPreset::LowLatencySpeed) {
        set_bool(component, AMF_VIDEO_ENCODER_LOWLATENCY_MODE, true)?;
    }
    Ok(())
}

fn set_i64(component: &AMFComponent, name: &widestring::WideCStr, value: i64) -> Result<()> {
    component
        .set_property(name, value)
        .with_context(|| format!("set {}", name.to_string_lossy()))
}

fn set_bool(component: &AMFComponent, name: &widestring::WideCStr, value: bool) -> Result<()> {
    component
        .set_property(name, value)
        .with_context(|| format!("set {}", name.to_string_lossy()))
}

fn output_loop(
    component: AMFComponent,
    shared: Arc<Mutex<SharedState>>,
    in_flight: Arc<AtomicUsize>,
    draining: Arc<AtomicBool>,
    mut elementary_file: File,
) -> Result<()> {
    loop {
        match component.query_output() {
            Ok(data) => {
                let pts = data.get_pts();
                let buffer = data
                    .cast::<AMFBuffer>()
                    .context("AMF output is not a buffer")?;
                let size = buffer.get_size().max(0) as usize;
                let native = buffer.get_native();
                if native.is_null() || size == 0 {
                    bail!("AMF output buffer is not host-visible");
                }
                let bytes = unsafe { std::slice::from_raw_parts(native.cast::<u8>(), size) };
                if let Err(error) = elementary_file.write_all(bytes) {
                    let message = format!("write AMF elementary stream: {error}");
                    shared.lock().expect("poisoned AMF state").output_error = Some(message.clone());
                    return Err(anyhow!(message));
                }
                let mut shared = shared.lock().expect("poisoned AMF state");
                shared.output_frames += 1;
                shared.pending_inputs.remove(&pts);
                in_flight.fetch_sub(1, Ordering::AcqRel);
            }
            Err(AMFError::Repeat) => {
                shared
                    .lock()
                    .expect("poisoned AMF state")
                    .output_empty_polls += 1;
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(AMFError::Eof) => break,
            Err(error) => {
                shared.lock().expect("poisoned AMF state").output_error =
                    Some(format!("QueryOutput: {error:?}"));
                break;
            }
        }
        if draining.load(Ordering::Acquire)
            && in_flight.load(Ordering::Acquire) == 0
            && shared
                .lock()
                .expect("poisoned AMF state")
                .pending_inputs
                .is_empty()
        {
            // AMF normally reports EOF after Drain. This condition is a guard
            // for drivers which instead just become quiet after the last frame.
            break;
        }
    }
    Ok(())
}

fn mux_annexb_with_ffmpeg(
    es_path: &Path,
    mp4_path: &Path,
    fps_num: u32,
    fps_den: u32,
) -> Result<()> {
    if std::fs::metadata(es_path)
        .with_context(|| format!("stat AMF elementary stream {}", es_path.display()))?
        .len()
        == 0
    {
        bail!("AMF produced an empty elementary stream");
    }
    if let Some(parent) = mp4_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let fps = if fps_den == 1 {
        fps_num.to_string()
    } else {
        format!("{fps_num}/{fps_den}")
    };
    // ffmpeg is used only to parse the Annex-B elementary stream into a
    // standards-compliant donor MP4. The production-facing final file is then
    // written by the existing fail-closed packet mux, copying compressed
    // packets without re-encoding.
    let donor_path = mp4_path.with_extension("packetmux-donor.mp4");
    let output = std::process::Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "h264",
            "-framerate",
            &fps,
            "-i",
        ])
        .arg(es_path)
        .args(["-c", "copy"])
        .arg(&donor_path)
        .output()
        .context("run ffmpeg for AMF donor MP4 mux")?;
    if !output.status.success() {
        bail!(
            "ffmpeg could not mux AMF elementary stream: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let donor = crate::pipeline::packetmux::PacketMuxInput::open(&donor_path)
        .context("open AMF donor MP4 for packet mux")?;
    crate::pipeline::packetmux::mux_whole_files(std::slice::from_ref(&donor), mp4_path, true)
        .context("packet-mux AMF H.264 output")?;
    let _ = std::fs::remove_file(&donor_path);
    let _ = std::fs::remove_file(es_path);
    Ok(())
}

fn variant_string(value: &AMFVariants<'_, amffi::core::interface::AMFInterface>) -> String {
    match value {
        AMFVariants::Empty => "empty".into(),
        AMFVariants::Bool(value) => value.to_string(),
        AMFVariants::I64(value) => value.to_string(),
        AMFVariants::F64(value) => value.to_string(),
        AMFVariants::Size(_) | AMFVariants::Rate(_) | AMFVariants::Ratio(_) => "non-scalar".into(),
        _ => "non-scalar".into(),
    }
}
