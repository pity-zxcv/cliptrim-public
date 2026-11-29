//! Direct AMD AMF H.264 encoder.
//!
//! Compressed Annex-B access units are converted directly to length-prefixed
//! MP4 samples as they arrive. No ffmpeg or donor elementary-stream pass is
//! part of the production AMF path.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use amffi::components::colorspace::{
    AMFColorPrimaries, AMFColorTransferCharacteristics, AMFVideoConvertColorProfileEnum,
};
use amffi::components::component::AMFComponent;
use amffi::components::video_encoder_vce::*;
use amffi::core::buffer::AMFBuffer;
use amffi::core::context::AMFContext;
use amffi::core::data::AMFData;
use amffi::core::interface::Interface;
use amffi::core::platform::{AMFRate, AMFSize};
use amffi::core::result::AMFError;
use amffi::core::surface::{AMFSurface, AMFSurfaceFormat};
use amffi::core::variant::AMFVariants;
use amffi::core::version::AMF_VERSION;
use anyhow::{Context as _, Result, anyhow, bail};
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;

use crate::gpu::Gpu;
use crate::pipeline::avcmux::H264Mp4Muxer;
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

trait AmfOutputWriter: Send + 'static {
    fn write_access_unit(&mut self, bytes: &[u8]) -> Result<()>;
    fn finish(self) -> Result<()>;
}

trait AmfOutputData {
    fn pts(&self) -> i64;
    fn write_access_unit<W: AmfOutputWriter + ?Sized>(&self, writer: &mut W) -> Result<()>;
}

trait AmfComponentIo: Clone + Send + 'static {
    type Surface: Clone + Send + 'static;
    type Output: AmfOutputData;

    fn submit_input(&self, surface: &Self::Surface) -> Result<(), AMFError>;
    fn query_output(&self) -> Result<Self::Output, AMFError>;
    fn drain(&self) -> Result<(), AMFError>;
    fn terminate(&self) -> Result<(), AMFError>;
}

trait AmfInputContext<T> {
    type Surface;

    fn create_surface(&self, texture: &T, pts: i64, duration: i64) -> Result<Self::Surface>;
    fn terminate(&self) -> Result<(), AMFError>;
}

#[derive(Clone)]
struct FfiInputSurface {
    inner: AMFSurface,
}

// The surface is only an ownership token while AMF asynchronously consumes the
// input. No surface method is invoked on the output worker; it only drops the
// reference after the encoded output for that input arrives.
unsafe impl Send for FfiInputSurface {}

#[derive(Clone)]
struct FfiAmfComponent {
    component: AMFComponent,
}

impl AmfComponentIo for FfiAmfComponent {
    type Surface = FfiInputSurface;
    type Output = AMFData;

    fn submit_input(&self, surface: &Self::Surface) -> Result<(), AMFError> {
        self.component.submit_input(&surface.inner)
    }

    fn query_output(&self) -> Result<Self::Output, AMFError> {
        self.component.query_output()
    }

    fn drain(&self) -> Result<(), AMFError> {
        self.component.drain()
    }

    fn terminate(&self) -> Result<(), AMFError> {
        self.component.terminate()
    }
}

struct FfiAmfInputContext {
    context: AMFContext,
    idr_period_frames: i64,
}

impl AmfInputContext<ID3D11Texture2D> for FfiAmfInputContext {
    type Surface = FfiInputSurface;

    fn create_surface(
        &self,
        texture: &ID3D11Texture2D,
        pts: i64,
        duration: i64,
    ) -> Result<Self::Surface> {
        let surface = self
            .context
            .create_surface_from_dx11_native(texture)
            .context("wrap NV12 texture as AMFSurface")?;
        surface.set_pts(pts);
        surface.set_duration(duration);
        if duration > 0 && pts % (duration * self.idr_period_frames.max(1)) == 0 {
            // FFmpeg's AMF path pairs forced IDRs with sequence headers. Some
            // AMD drivers otherwise emit a non-random-access I slice despite
            // accepting ForcePictureType.
            surface
                .set_property(AMF_VIDEO_ENCODER_INSERT_SPS, true)
                .context("force AMF IDR SPS insertion")?;
            surface
                .set_property(AMF_VIDEO_ENCODER_INSERT_PPS, true)
                .context("force AMF IDR PPS insertion")?;
            surface
                .set_property(
                    AMF_VIDEO_ENCODER_FORCE_PICTURE_TYPE,
                    AMFVideoEncoderPictureType::Idr as i64,
                )
                .context("force AMF IDR picture type")?;
        }
        Ok(FfiInputSurface { inner: surface })
    }

    fn terminate(&self) -> Result<(), AMFError> {
        self.context.terminate()
    }
}

struct Mp4OutputWriter {
    muxer: H264Mp4Muxer,
}

impl AmfOutputWriter for Mp4OutputWriter {
    fn write_access_unit(&mut self, bytes: &[u8]) -> Result<()> {
        self.muxer
            .write_access_unit(bytes)
            .context("mux AMF access unit directly into MP4")
    }

    fn finish(self) -> Result<()> {
        self.muxer
            .finish()
            .map(|_| ())
            .context("finalize direct AMF MP4 mux")
    }
}

impl AmfOutputData for AMFData {
    fn pts(&self) -> i64 {
        self.get_pts()
    }

    fn write_access_unit<W: AmfOutputWriter + ?Sized>(&self, writer: &mut W) -> Result<()> {
        let buffer = self
            .cast::<AMFBuffer>()
            .context("AMF output is not a buffer")?;
        let size = buffer.get_size().max(0) as usize;
        let native = buffer.get_native();
        if native.is_null() || size == 0 {
            bail!("AMF output buffer is not host-visible");
        }
        let bytes = unsafe { std::slice::from_raw_parts(native.cast::<u8>(), size) };
        writer.write_access_unit(bytes)
    }
}

struct PendingInput<T, S> {
    texture: T,
    _surface: S,
}

// The D3D11 texture is only an ownership token while the encoder asynchronously
// consumes the input. The production renderer's device is created with
// multithread protection, and no rendering method is invoked on it here.

struct SharedState<T, S> {
    output_frames: usize,
    pending_inputs: BTreeMap<i64, PendingInput<T, S>>,
    recycled_inputs: Vec<T>,
    output_error: Option<String>,
    output_empty_polls: u64,
    in_flight: usize,
    drain_requested: bool,
    worker_exited: bool,
}

struct Shared<T, S> {
    state: Mutex<SharedState<T, S>>,
    changed: Condvar,
}

impl<T, S> Shared<T, S> {
    fn new() -> Self {
        Self {
            state: Mutex::new(SharedState {
                output_frames: 0,
                pending_inputs: BTreeMap::new(),
                recycled_inputs: Vec::new(),
                output_error: None,
                output_empty_polls: 0,
                in_flight: 0,
                drain_requested: false,
                worker_exited: false,
            }),
            changed: Condvar::new(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, SharedState<T, S>> {
        self.state.lock().expect("poisoned AMF state")
    }

    fn set_output_error(&self, message: String) {
        let mut state = self.lock();
        if state.output_error.is_none() {
            state.output_error = Some(message);
        }
        drop(state);
        self.changed.notify_all();
    }

    fn mark_worker_exited(&self) {
        self.lock().worker_exited = true;
        self.changed.notify_all();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FinalizeStage {
    Active,
    DrainRequested,
    WorkerJoined,
    OutputFinalized,
}

const WAIT_SLICE: Duration = Duration::from_millis(10);
const STALL_TIMEOUT: Duration = Duration::from_secs(10);
const WORKER_JOIN_TIMEOUT: Duration = Duration::from_secs(10);

pub struct AmfH264Encoder {
    core: ProductionAmfCore,
}

type ProductionAmfCore = AmfEncoderCore<FfiAmfComponent, FfiAmfInputContext, ID3D11Texture2D>;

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
        // Keep automatic insertion disabled after Init as well. Usage/Init can
        // restore the million-frame default; forcing is done per input surface.
        set_i64(&component, AMF_VIDEO_ENCODER_IDR_PERIOD, 0)?;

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
            ("vbaq", AMF_VIDEO_ENCODER_ENABLE_VBAQ),
            (
                "high_motion_quality_boost",
                AMF_VIDEO_ENCODER_HIGH_MOTION_QUALITY_BOOST_ENABLE,
            ),
            ("cabac", AMF_VIDEO_ENCODER_CABAC_ENABLE),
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

        let muxer = H264Mp4Muxer::create(path, settings.fps_num, settings.fps_den)?;
        let stats = AmfEncoderStats {
            runtime_version: format!(
                "{}.{}.{}.{}",
                version >> 48,
                (version >> 32) & 0xffff,
                (version >> 16) & 0xffff,
                version & 0xffff
            ),
            readback,
            ..AmfEncoderStats::default()
        };
        let core: ProductionAmfCore = AmfEncoderCore::from_parts(
            FfiAmfInputContext {
                context,
                idr_period_frames: ((settings.fps_num as f64 / settings.fps_den as f64) * 2.0)
                    .round()
                    .max(1.0) as i64,
            },
            FfiAmfComponent { component },
            Mp4OutputWriter { muxer },
            path.to_path_buf(),
            settings,
            stats,
            STALL_TIMEOUT,
            WORKER_JOIN_TIMEOUT,
        )?;
        Ok(Self { core })
    }

    pub fn in_flight(&self) -> usize {
        self.core.in_flight()
    }

    pub fn wait_for_in_flight_below(&self, limit: usize) -> Result<()> {
        self.core.wait_for_in_flight_below(limit)
    }

    pub fn write_frame(&mut self, texture: &ID3D11Texture2D) -> Result<()> {
        self.core.write_frame(texture)
    }

    pub fn take_recycled_textures(&self) -> Vec<ID3D11Texture2D> {
        self.core.take_recycled_textures()
    }

    pub fn finalize(self) -> Result<(usize, AmfEncoderStats)> {
        self.core.finalize()
    }
}

struct AmfEncoderCore<C, F, T>
where
    C: AmfComponentIo,
    F: AmfInputContext<T, Surface = <C as AmfComponentIo>::Surface>,
    T: Clone + Send + 'static,
{
    input_context: F,
    component: C,
    output_thread: Option<JoinHandle<Result<()>>>,
    shared: Arc<Shared<T, <C as AmfComponentIo>::Surface>>,
    path: PathBuf,
    settings: AmfEncoderSettings,
    frame_index: i64,
    frame_duration_100ns: i64,
    stats: AmfEncoderStats,
    finalize_stage: FinalizeStage,
    stall_timeout: Duration,
    worker_join_timeout: Duration,
}

impl<C, F, T> AmfEncoderCore<C, F, T>
where
    C: AmfComponentIo,
    F: AmfInputContext<T, Surface = <C as AmfComponentIo>::Surface>,
    T: Clone + Send + 'static,
{
    #[allow(clippy::too_many_arguments)]
    fn from_parts<W>(
        input_context: F,
        component: C,
        output_writer: W,
        path: PathBuf,
        settings: AmfEncoderSettings,
        stats: AmfEncoderStats,
        stall_timeout: Duration,
        worker_join_timeout: Duration,
    ) -> Result<Self>
    where
        W: AmfOutputWriter,
    {
        if settings.queue_depth == 0 || settings.fps_num == 0 || settings.fps_den == 0 {
            bail!("invalid AMF encoder queue depth or frame rate");
        }
        let frame_duration_100ns = ((10_000_000u128 * settings.fps_den as u128
            + settings.fps_num as u128 / 2)
            / settings.fps_num as u128) as i64;
        let shared: Arc<Shared<T, <C as AmfComponentIo>::Surface>> = Arc::new(Shared::new());
        let output_thread = {
            let component = component.clone();
            let shared = Arc::clone(&shared);
            std::thread::spawn(move || {
                let result = output_loop(component, Arc::clone(&shared), output_writer);
                if let Err(error) = &result {
                    shared.set_output_error(format!("{error:#}"));
                }
                shared.mark_worker_exited();
                result
            })
        };
        Ok(Self {
            input_context,
            component,
            output_thread: Some(output_thread),
            shared,
            path,
            settings,
            frame_index: 0,
            frame_duration_100ns,
            stats,
            finalize_stage: FinalizeStage::Active,
            stall_timeout,
            worker_join_timeout,
        })
    }

    fn in_flight(&self) -> usize {
        self.shared.lock().in_flight
    }

    fn take_recycled_textures(&self) -> Vec<T> {
        std::mem::take(&mut self.shared.lock().recycled_inputs)
    }

    fn wait_for_in_flight_below(&self, limit: usize) -> Result<()> {
        let started = Instant::now();
        loop {
            let state = self.shared.lock();
            self.check_input_side_state(&state)?;
            if state.in_flight < limit {
                return Ok(());
            }
            if started.elapsed() > self.stall_timeout {
                bail!("AMF input queue did not drain for {:?}", self.stall_timeout);
            }
            drop(state);
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn write_frame(&mut self, texture: &T) -> Result<()> {
        self.wait_for_input_credit()?;
        self.check_input_side()?;
        let pts = self.frame_index * self.frame_duration_100ns;
        let surface = self
            .input_context
            .create_surface(texture, pts, self.frame_duration_100ns)?;
        {
            let mut state = self.shared.lock();
            state.pending_inputs.insert(
                pts,
                PendingInput {
                    texture: texture.clone(),
                    _surface: surface.clone(),
                },
            );
            state.in_flight += 1;
        }
        let mut input_full_since: Option<Instant> = None;
        loop {
            if let Err(error) = self.check_input_side() {
                self.rollback_unsubmitted(pts);
                return Err(error);
            }
            match self.component.submit_input(&surface) {
                Ok(()) => break,
                Err(AMFError::InputFull) => {
                    let since = input_full_since.get_or_insert_with(Instant::now);
                    if since.elapsed() > self.stall_timeout {
                        self.rollback_unsubmitted(pts);
                        bail!("AMF InputFull persisted for {:?}", self.stall_timeout);
                    }
                    self.stats.input_full_waits += 1;
                    let wait = Instant::now();
                    let state = self.shared.lock();
                    let _ = self
                        .shared
                        .changed
                        .wait_timeout(state, WAIT_SLICE)
                        .expect("poisoned AMF state");
                    self.stats.input_full_wait_seconds += wait.elapsed().as_secs_f64();
                }
                Err(error) => {
                    self.rollback_unsubmitted(pts);
                    return Err(anyhow!("AMF SubmitInput: {error:?}"));
                }
            }
        }
        self.stats.max_in_flight = self.stats.max_in_flight.max(self.in_flight());
        self.frame_index += 1;
        Ok(())
    }

    fn rollback_unsubmitted(&self, pts: i64) {
        let mut state = self.shared.lock();
        if state.pending_inputs.remove(&pts).is_some() {
            state.in_flight = state.in_flight.saturating_sub(1);
        }
        drop(state);
        self.shared.changed.notify_all();
    }

    fn wait_for_input_credit(&mut self) -> Result<()> {
        let started = Instant::now();
        loop {
            let state = self.shared.lock();
            self.check_input_side_state(&state)?;
            if state.in_flight < self.settings.queue_depth {
                self.stats.queue_blocked_seconds += started.elapsed().as_secs_f64();
                return Ok(());
            }
            if started.elapsed() > self.stall_timeout {
                bail!(
                    "AMF input queue made no progress for {:?}",
                    self.stall_timeout
                );
            }
            let (state, _) = self
                .shared
                .changed
                .wait_timeout(state, WAIT_SLICE)
                .expect("poisoned AMF state");
            drop(state);
        }
    }

    fn check_input_side(&self) -> Result<()> {
        let state = self.shared.lock();
        self.check_input_side_state(&state)
    }

    fn check_input_side_state(
        &self,
        state: &SharedState<T, <C as AmfComponentIo>::Surface>,
    ) -> Result<()> {
        if let Some(error) = &state.output_error {
            bail!("AMF output thread: {error}");
        }
        let thread_finished = self
            .output_thread
            .as_ref()
            .is_some_and(JoinHandle::is_finished);
        if state.worker_exited || thread_finished {
            bail!("AMF output worker stopped before drain was requested");
        }
        Ok(())
    }

    fn finalize(mut self) -> Result<(usize, AmfEncoderStats)> {
        if self.finalize_stage != FinalizeStage::Active {
            bail!("AMF encoder finalized twice");
        }
        self.finalize_stage = FinalizeStage::DrainRequested;
        self.request_drain();
        if let Err(error) = self.component.drain() {
            let message = format!("AMF Drain: {error:?}");
            self.shared.set_output_error(message.clone());
            let _ = self.join_output_worker();
            return Err(anyhow!(message));
        }
        self.join_output_worker()?;
        self.finalize_stage = FinalizeStage::WorkerJoined;
        let shared = self.shared.lock();
        if let Some(error) = &shared.output_error {
            bail!("AMF output thread: {error}");
        }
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
        crate::input::mp4color::ensure_output_colr(&self.path, hl_editlist::OutputTransfer::Sdr)
            .context("write AMF output color metadata")?;
        self.finalize_stage = FinalizeStage::OutputFinalized;
        Ok((self.frame_index as usize, self.stats.clone()))
    }

    fn request_drain(&self) {
        self.shared.lock().drain_requested = true;
        self.shared.changed.notify_all();
    }

    fn join_output_worker(&mut self) -> Result<()> {
        let Some(thread) = self.output_thread.take() else {
            return Ok(());
        };
        let started = Instant::now();
        let mut terminate_requested = false;
        while !thread.is_finished() {
            if started.elapsed() > self.worker_join_timeout {
                if terminate_requested {
                    drop(thread);
                    bail!("AMF output worker did not finish after terminate; detached worker");
                }
                terminate_requested = true;
                let _ = self.component.terminate();
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        thread
            .join()
            .map_err(|_| anyhow!("AMF output thread panicked"))??;
        Ok(())
    }
}

impl<C, F, T> Drop for AmfEncoderCore<C, F, T>
where
    C: AmfComponentIo,
    F: AmfInputContext<T, Surface = <C as AmfComponentIo>::Surface>,
    T: Clone + Send + 'static,
{
    fn drop(&mut self) {
        if self.finalize_stage != FinalizeStage::OutputFinalized {
            self.request_drain();
            let _ = self.component.drain();
            let _ = self.join_output_worker();
        }
        let _ = self.component.terminate();
        let _ = self.input_context.terminate();
        if self.finalize_stage != FinalizeStage::OutputFinalized {
            let _ = std::fs::remove_file(&self.path);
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
        AmfPreset::TranscodingQuality => (
            AMFVideoEncoderUsage::Transcoding as i64,
            AMFVideoEncoderQualityPreset::Quality as i64,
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
        if matches!(settings.preset, AmfPreset::TranscodingQuality) {
            AMFVideoEncoderProfile::High as i64
        } else {
            AMFVideoEncoderProfile::Baseline as i64
        },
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
        if matches!(settings.preset, AmfPreset::TranscodingQuality) {
            AMFVideoEncoderRateControlMethod::PeakConstrainedVbr as i64
        } else {
            AMFVideoEncoderRateControlMethod::Cbr as i64
        },
    )?;
    set_i64(
        component,
        AMF_VIDEO_ENCODER_TARGET_BITRATE,
        i64::from(settings.bitrate),
    )?;
    set_i64(
        component,
        AMF_VIDEO_ENCODER_PEAK_BITRATE,
        if matches!(settings.preset, AmfPreset::TranscodingQuality) {
            i64::from(settings.bitrate.saturating_mul(3) / 2)
        } else {
            i64::from(settings.bitrate)
        },
    )?;
    set_i64(
        component,
        AMF_VIDEO_ENCODER_VBV_BUFFER_SIZE,
        if matches!(settings.preset, AmfPreset::TranscodingQuality) {
            i64::from(settings.bitrate.saturating_mul(2))
        } else {
            i64::from(settings.bitrate)
        },
    )?;
    set_i64(component, AMF_VIDEO_ENCODER_INITIAL_VBV_BUFFER_FULLNESS, 64)?;
    let quality_priority = matches!(settings.preset, AmfPreset::TranscodingQuality);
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
    set_i64(
        component,
        AMF_VIDEO_ENCODER_MAX_NUM_REFRAMES,
        if quality_priority { 2 } else { 1 },
    )?;
    set_i64(component, AMF_VIDEO_ENCODER_MAX_LTR_FRAMES, 0)?;
    set_bool(
        component,
        AMF_VIDEO_ENCODER_RATE_CONTROL_SKIP_FRAME_ENABLE,
        false,
    )?;
    set_bool(
        component,
        AMF_VIDEO_ENCODER_FILLER_DATA_ENABLE,
        !quality_priority,
    )?;
    set_bool(component, AMF_VIDEO_ENCODER_ENFORCE_HRD, !quality_priority)?;
    set_bool(component, AMF_VIDEO_ENCODER_ENABLE_VBAQ, false)?;
    set_bool(
        component,
        AMF_VIDEO_ENCODER_HIGH_MOTION_QUALITY_BOOST_ENABLE,
        false,
    )?;
    if quality_priority {
        set_i64(
            component,
            AMF_VIDEO_ENCODER_CABAC_ENABLE,
            AMFVideoEncoderCoding::Cabac as i64,
        )?;
    }
    set_bool(component, AMF_VIDEO_ENCODER_MOTION_HALF_PIXEL, true)?;
    set_bool(component, AMF_VIDEO_ENCODER_MOTION_QUARTERPIXEL, true)?;
    // Disable automatic IDR insertion. AMF documents ForcePictureType as the
    // per-input-surface escape hatch and requires IDRPeriod=0 for it; the
    // two-second cadence is therefore driven explicitly when each surface is
    // wrapped below. Merely setting IDRPeriod is unreliable because Usage and
    // Init can overwrite it.
    set_i64(component, AMF_VIDEO_ENCODER_IDR_PERIOD, 0)?;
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

fn output_loop<C, W, T, S>(component: C, shared: Arc<Shared<T, S>>, mut writer: W) -> Result<()>
where
    C: AmfComponentIo<Surface = S>,
    W: AmfOutputWriter,
{
    loop {
        match component.query_output() {
            Ok(data) => {
                let pts = data.pts();
                data.write_access_unit(&mut writer)?;
                let mut state = shared.lock();
                state.output_frames += 1;
                let Some(pending) = state.pending_inputs.remove(&pts) else {
                    bail!("AMF output PTS {pts} has no pending input");
                };
                state.in_flight = state.in_flight.saturating_sub(1);
                if state.recycled_inputs.len() < 32 {
                    state.recycled_inputs.push(pending.texture);
                }
                drop(state);
                shared.changed.notify_all();
            }
            Err(AMFError::Repeat) => {
                shared.lock().output_empty_polls += 1;
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(AMFError::Eof) => {
                if !shared.lock().drain_requested {
                    bail!("AMF QueryOutput: EOF before drain was requested");
                }
                break;
            }
            Err(error) => return Err(anyhow!("AMF QueryOutput: {error:?}")),
        }
        let state = shared.lock();
        if state.drain_requested && state.in_flight == 0 && state.pending_inputs.is_empty() {
            break;
        }
    }
    writer.finish()?;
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

#[cfg(test)]
#[path = "amf_tests.rs"]
mod tests;
