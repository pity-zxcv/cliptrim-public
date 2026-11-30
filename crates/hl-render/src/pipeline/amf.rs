//! Direct AMD AMF video encoder.
//!
//! Compressed H.264/HEVC Annex-B access units and AV1 temporal units are
//! converted directly to MP4 samples as they arrive. No ffmpeg or donor
//! elementary-stream pass is part of the production AMF path.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use amffi::components::colorspace::{
    AMFColorPrimaries, AMFColorTransferCharacteristics, AMFVideoConvertColorProfileEnum,
};
use amffi::components::component::{AMFComponent, AMFComponentVtbl};
use amffi::components::video_encoder_av1 as av1;
use amffi::components::video_encoder_hevc as hevc;
use amffi::components::video_encoder_vce::*;
use amffi::core::buffer::AMFBuffer;
use amffi::core::context::AMFContext;
use amffi::core::data::AMFData;
use amffi::core::interface::Interface;
use amffi::core::platform::{AMFRate, AMFSize};
use amffi::core::property_storage_ext::AMFPropertyStorageExVtbl;
use amffi::core::result::{AMFError, AMFResult};
use amffi::core::surface::{AMFSurface, AMFSurfaceFormat};
use amffi::core::variant::AMFVariants;
use amffi::core::version::AMF_VERSION;
use anyhow::{Context as _, Result, anyhow, bail};
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;

use hl_editlist::OutputTransfer;

use crate::gpu::Gpu;
pub use crate::pipeline::codecmux::AmfCodec;
use crate::pipeline::codecmux::VideoMp4Muxer;
pub use crate::render_types::{AmfEncoderStats, AmfPreset};

#[derive(Clone, Debug)]
pub struct AmfEncoderSettings {
    pub codec: AmfCodec,
    pub bit_depth: u8,
    pub transfer: OutputTransfer,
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
    codec: AmfCodec,
}

// AMFComponent's Windows vtable prefix through QueryOutput (Component.h).
// amffi 0.1.0 passes an uninitialized output slot to QueryOutput and assumes
// it has been written whenever AMF returns OK.
#[repr(C)]
struct QueryOutputVtbl {
    base: AMFPropertyStorageExVtbl,
    // Init, ReInit, Terminate, Drain, Flush, SubmitInput.
    methods_before_query: [unsafe extern "system" fn(); 6],
    query_output:
        unsafe extern "system" fn(*mut *const AMFComponentVtbl, *mut AMFData) -> AMFResult,
}

impl AmfComponentIo for FfiAmfComponent {
    type Surface = FfiInputSurface;
    type Output = AMFData;

    fn submit_input(&self, surface: &Self::Surface) -> Result<(), AMFError> {
        // AMF components are thread-safe and explicitly support querying
        // output on a separate thread while input submission continues.
        self.component.submit_input(&surface.inner)
    }

    fn query_output(&self) -> Result<Self::Output, AMFError> {
        let raw = self.component.as_raw();
        // SAFETY: AMFData is a transparent wrapper around the interface
        // pointer. A null pointer is safe to drop. QueryOutput transfers an
        // owned reference when it writes a non-null pointer to this slot.
        let mut output: AMFData = unsafe { std::mem::zeroed() };
        // SAFETY: raw points to the live AMFComponent. The repr(C) prefix
        // preserves the SDK's QueryOutput slot and Windows calling convention.
        let result =
            unsafe { ((**raw.cast::<*const QueryOutputVtbl>()).query_output)(raw, &mut output) };
        if !output.as_raw_interface().is_null() {
            return Ok(output);
        }
        match result.into_error() {
            Ok(()) => Err(AMFError::Repeat),
            // FFmpeg treats any no-buffer HEVC/AV1 query as output-not-ready.
            // AMF 1.5.3 indeed returns InvalidArg while those components are
            // priming instead of the documented Repeat used by H.264.
            Err(AMFError::InvalidArg) if self.codec != AmfCodec::H264 => Err(AMFError::Repeat),
            Err(error) => Err(error),
        }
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
    codec: AmfCodec,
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
            match self.codec {
                AmfCodec::H264 => {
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
                AmfCodec::Hevc => {
                    surface
                        .set_property(hevc::AMF_VIDEO_ENCODER_HEVC_INSERT_HEADER, true)
                        .context("force AMF HEVC header insertion")?;
                    surface
                        .set_property(
                            hevc::AMF_VIDEO_ENCODER_HEVC_FORCE_PICTURE_TYPE,
                            hevc::AMFVideoEncoderHevcPictureType::Idr as i64,
                        )
                        .context("force AMF HEVC IDR picture type")?;
                }
                AmfCodec::Av1 => {
                    surface
                        .set_property(
                            av1::AMF_VIDEO_ENCODER_AV1_FORCE_INSERT_SEQUENCE_HEADER,
                            true,
                        )
                        .context("force AMF AV1 sequence header insertion")?;
                    surface
                        .set_property(
                            av1::AMF_VIDEO_ENCODER_AV1_FORCE_FRAME_TYPE,
                            av1::AMFVideoEncoderAv1ForceFrameType::Key as i64,
                        )
                        .context("force AMF AV1 key frame type")?;
                }
            }
        }
        Ok(FfiInputSurface { inner: surface })
    }

    fn terminate(&self) -> Result<(), AMFError> {
        self.context.terminate()
    }
}

struct Mp4OutputWriter {
    muxer: VideoMp4Muxer,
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

const INPUT_FULL_RETRY: Duration = Duration::from_millis(1);
const QUERY_TIMEOUT_MS: i64 = 50;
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
        if settings.bit_depth != 8 && settings.codec == AmfCodec::H264 {
            bail!("direct AMF H.264 output supports only 8-bit NV12 input");
        }
        let component_id = match settings.codec {
            AmfCodec::H264 => AMF_VIDEO_ENCODER_VCE_AVC,
            AmfCodec::Hevc => hevc::AMF_VIDEO_ENCODER_HEVC,
            AmfCodec::Av1 => av1::AMF_VIDEO_ENCODER_AV1,
        };
        let component = factory
            .create_component(&context, component_id)
            .context("AMF create video encoder")?;
        configure(&component, &settings)?;
        component
            .init(
                if settings.bit_depth > 8 {
                    AMFSurfaceFormat::P010
                } else {
                    AMFSurfaceFormat::Nv12
                },
                settings.width as i32,
                settings.height as i32,
            )
            .context("AMF encoder Init")?;
        // Keep automatic insertion disabled after Init as well. Usage/Init can
        // restore defaults; forcing is done per input surface.
        match settings.codec {
            AmfCodec::H264 => set_i64(&component, AMF_VIDEO_ENCODER_IDR_PERIOD, 0)?,
            // HEVC/AV1 use codec-specific GOP properties whose zero semantics
            // differ between AMF releases. Leave the automatic cadence in
            // place; per-input forced keyframes below are authoritative for
            // the two-second random-access cadence.
            AmfCodec::Hevc | AmfCodec::Av1 => {}
        }

        let mut readback = BTreeMap::new();
        readback.insert(
            "codec".into(),
            format!("{:?}", settings.codec).to_lowercase(),
        );
        readback.insert("bit_depth".into(), settings.bit_depth.to_string());
        if settings.codec == AmfCodec::H264 {
            for (key, name) in [
                ("usage", AMF_VIDEO_ENCODER_USAGE),
                ("quality_preset", AMF_VIDEO_ENCODER_QUALITY_PRESET),
                ("query_timeout", AMF_VIDEO_ENCODER_QUERY_TIMEOUT),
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
        }
        let muxer =
            VideoMp4Muxer::create(path, settings.codec, settings.fps_num, settings.fps_den)?;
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
                codec: settings.codec,
            },
            FfiAmfComponent {
                component,
                codec: settings.codec,
            },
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
            let output_frames = {
                let state = self.shared.lock();
                if let Err(error) = self.check_input_side_state(&state) {
                    drop(state);
                    self.rollback_unsubmitted(pts);
                    return Err(error);
                }
                state.output_frames
            };
            match self.component.submit_input(&surface) {
                Ok(()) => {
                    self.shared.changed.notify_one();
                    break;
                }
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
                        .wait_timeout_while(state, INPUT_FULL_RETRY, |state| {
                            state.output_frames == output_frames
                                && state.output_error.is_none()
                                && !state.worker_exited
                        })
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
            let remaining = self.stall_timeout.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                bail!(
                    "AMF input queue made no progress for {:?}",
                    self.stall_timeout
                );
            }
            let (state, _) = self
                .shared
                .changed
                .wait_timeout(state, remaining)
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
        crate::input::mp4color::ensure_output_colr(&self.path, self.settings.transfer)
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
    match settings.codec {
        AmfCodec::H264 => configure_h264(component, settings),
        AmfCodec::Hevc => configure_hevc(component, settings),
        AmfCodec::Av1 => configure_av1(component, settings),
    }
}

fn configure_h264(component: &AMFComponent, settings: &AmfEncoderSettings) -> Result<()> {
    let (usage, quality) = usage_quality(settings.preset);
    set_i64(component, AMF_VIDEO_ENCODER_USAGE, usage)?;
    set_i64(component, AMF_VIDEO_ENCODER_QUALITY_PRESET, quality)?;
    set_query_timeout(component, AMF_VIDEO_ENCODER_QUERY_TIMEOUT);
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

fn matrix_coefficients(settings: &AmfEncoderSettings) -> i64 {
    if matches!(settings.transfer, OutputTransfer::Sdr) {
        1 // BT.709
    } else {
        9 // BT.2020 non-constant luminance
    }
}

fn color_values(settings: &AmfEncoderSettings) -> (i64, i64, i64) {
    let hdr = !matches!(settings.transfer, OutputTransfer::Sdr);
    (
        if hdr {
            AMFVideoConvertColorProfileEnum::_2020 as i64
        } else {
            AMFVideoConvertColorProfileEnum::_709 as i64
        },
        if hdr {
            AMFColorPrimaries::BT2020 as i64
        } else {
            AMFColorPrimaries::BT709 as i64
        },
        match settings.transfer {
            OutputTransfer::Sdr => AMFColorTransferCharacteristics::BT709 as i64,
            OutputTransfer::Pq => AMFColorTransferCharacteristics::SMPTE2084 as i64,
            OutputTransfer::Hlg => AMFColorTransferCharacteristics::ARIB_STD_B67 as i64,
        },
    )
}

fn configure_hevc(component: &AMFComponent, settings: &AmfEncoderSettings) -> Result<()> {
    let quality_priority = matches!(settings.preset, AmfPreset::TranscodingQuality);
    // Keep the measured ffmpeg configuration: even the quality preset uses
    // Transcoding usage. HighQuality usage enables a much deeper RDNA4
    // encoder pipeline and does not produce output in the direct DX11 path.
    set_i64(
        component,
        hevc::AMF_VIDEO_ENCODER_HEVC_USAGE,
        hevc::AMFVideoEncoderHevcUsage::Transcoding as i64,
    )?;
    set_i64(
        component,
        hevc::AMF_VIDEO_ENCODER_HEVC_QUALITY_PRESET,
        match settings.preset {
            AmfPreset::TranscodingQuality => hevc::AMFVideoEncoderHevcQualityPreset::Quality as i64,
            AmfPreset::TranscodingBalanced => {
                hevc::AMFVideoEncoderHevcQualityPreset::Balanced as i64
            }
            _ => hevc::AMFVideoEncoderHevcQualityPreset::Speed as i64,
        },
    )?;
    set_query_timeout(component, hevc::AMF_VIDEO_ENCODER_HEVC_QUERY_TIMEOUT);
    component
        .set_property(
            hevc::AMF_VIDEO_ENCODER_HEVC_FRAMESIZE,
            AMFSize::new(settings.width as i32, settings.height as i32),
        )
        .context("set HEVC FrameSize")?;
    component
        .set_property(
            hevc::AMF_VIDEO_ENCODER_HEVC_FRAMERATE,
            AMFRate::new(settings.fps_num, settings.fps_den),
        )
        .context("set HEVC FrameRate")?;
    set_i64(
        component,
        hevc::AMF_VIDEO_ENCODER_HEVC_PROFILE,
        if settings.bit_depth > 8 {
            hevc::AMFVideoEncoderHevcProfile::Main10 as i64
        } else {
            hevc::AMFVideoEncoderHevcProfile::Main as i64
        },
    )?;
    set_i64(
        component,
        hevc::AMF_VIDEO_ENCODER_HEVC_TIER,
        hevc::AMFVideoEncoderHevcTier::Main as i64,
    )?;
    set_i64(
        component,
        hevc::AMF_VIDEO_ENCODER_HEVC_PROFILE_LEVEL,
        hevc::AMFVideoEncoderLevel::_5_1 as i64,
    )?;
    set_i64(
        component,
        hevc::AMF_VIDEO_ENCODER_HEVC_COLOR_BIT_DEPTH,
        i64::from(settings.bit_depth),
    )?;
    set_i64(
        component,
        hevc::AMF_VIDEO_ENCODER_HEVC_RATE_CONTROL_METHOD,
        if quality_priority {
            hevc::AMFVideoEncoderHevcRateControlMethod::PeakConstrainedVbr as i64
        } else {
            hevc::AMFVideoEncoderHevcRateControlMethod::Cbr as i64
        },
    )?;
    set_i64(
        component,
        hevc::AMF_VIDEO_ENCODER_HEVC_TARGET_BITRATE,
        i64::from(settings.bitrate),
    )?;
    set_i64(
        component,
        hevc::AMF_VIDEO_ENCODER_HEVC_PEAK_BITRATE,
        if quality_priority {
            i64::from(settings.bitrate.saturating_mul(3) / 2)
        } else {
            i64::from(settings.bitrate)
        },
    )?;
    set_i64(
        component,
        hevc::AMF_VIDEO_ENCODER_HEVC_VBV_BUFFER_SIZE,
        if quality_priority {
            i64::from(settings.bitrate.saturating_mul(2))
        } else {
            i64::from(settings.bitrate)
        },
    )?;
    set_i64(
        component,
        hevc::AMF_VIDEO_ENCODER_HEVC_INITIAL_VBV_BUFFER_FULLNESS,
        64,
    )?;
    set_bool(
        component,
        hevc::AMF_VIDEO_ENCODER_HEVC_PRE_ANALYSIS_ENABLE,
        false,
    )?;
    set_i64(
        component,
        hevc::AMF_VIDEO_ENCODER_HEVC_PREENCODE_ENABLE,
        AMFVideoEncoderPreencodeMode::Disable as i64,
    )?;
    set_bool(
        component,
        hevc::AMF_VIDEO_ENCODER_HEVC_ENABLE_VBAQ,
        quality_priority,
    )?;
    set_bool(
        component,
        hevc::AMF_VIDEO_ENCODER_HEVC_HIGH_MOTION_QUALITY_BOOST_ENABLE,
        quality_priority,
    )?;
    set_bool(
        component,
        hevc::AMF_VIDEO_ENCODER_HEVC_RATE_CONTROL_SKIP_FRAME_ENABLE,
        false,
    )?;
    set_bool(
        component,
        hevc::AMF_VIDEO_ENCODER_HEVC_FILLER_DATA_ENABLE,
        !quality_priority,
    )?;
    set_bool(
        component,
        hevc::AMF_VIDEO_ENCODER_HEVC_ENFORCE_HRD,
        !quality_priority,
    )?;
    set_i64(
        component,
        hevc::AMF_VIDEO_ENCODER_HEVC_MAX_NUM_REFRAMES,
        if quality_priority { 2 } else { 1 },
    )?;
    set_i64(component, hevc::AMF_VIDEO_ENCODER_HEVC_MAX_LTR_FRAMES, 0)?;
    set_i64(component, hevc::AMF_VIDEO_ENCODER_HEVC_SLICES_PER_FRAME, 1)?;
    set_i64(
        component,
        hevc::AMF_VIDEO_ENCODER_HEVC_OUTPUT_MODE,
        hevc::AMFVideoEncoderHevcOutputMode::Frame as i64,
    )?;
    set_i64(
        component,
        hevc::AMF_VIDEO_ENCODER_HEVC_HEADER_INSERTION_MODE,
        hevc::AMFVideoHeaderInsertionMode::IdrAligned as i64,
    )?;
    let (profile, primaries, transfer) = color_values(settings);
    set_i64(
        component,
        hevc::AMF_VIDEO_ENCODER_HEVC_INPUT_COLOR_PROFILE,
        profile,
    )?;
    set_i64(
        component,
        hevc::AMF_VIDEO_ENCODER_HEVC_OUTPUT_COLOR_PROFILE,
        profile,
    )?;
    set_i64(
        component,
        hevc::AMF_VIDEO_ENCODER_HEVC_INPUT_COLOR_PRIMARIES,
        primaries,
    )?;
    set_i64(
        component,
        hevc::AMF_VIDEO_ENCODER_HEVC_OUTPUT_COLOR_PRIMARIES,
        primaries,
    )?;
    set_i64(
        component,
        hevc::AMF_VIDEO_ENCODER_HEVC_INPUT_TRANSFER_CHARACTERISTIC,
        transfer,
    )?;
    set_i64(
        component,
        hevc::AMF_VIDEO_ENCODER_HEVC_OUTPUT_TRANSFER_CHARACTERISTIC,
        transfer,
    )?;
    let matrix = matrix_coefficients(settings);
    set_i64(
        component,
        hevc::AMF_VIDEO_ENCODER_HEVC_INPUT_MATRIX_COEFF,
        matrix,
    )?;
    set_i64(
        component,
        hevc::AMF_VIDEO_ENCODER_HEVC_OUTPUT_MATRIX_COEFF,
        matrix,
    )?;
    set_bool(
        component,
        hevc::AMF_VIDEO_ENCODER_HEVC_INPUT_FULL_RANGE_COLOR,
        false,
    )?;
    set_bool(
        component,
        hevc::AMF_VIDEO_ENCODER_HEVC_OUTPUT_FULL_RANGE_COLOR,
        false,
    )?;
    Ok(())
}

fn configure_av1(component: &AMFComponent, settings: &AmfEncoderSettings) -> Result<()> {
    let quality_priority = matches!(settings.preset, AmfPreset::TranscodingQuality);
    set_i64(
        component,
        av1::AMF_VIDEO_ENCODER_AV1_USAGE,
        // Match ffmpeg's measured encoder configuration. HighQuality usage is
        // not equivalent to the Quality preset on RDNA4 and stalls direct
        // DX11 submission; Quality/Balanced/Speed remain controlled below.
        av1::AMFVideoEncoderAv1Usage::Transcoding as i64,
    )?;
    set_i64(
        component,
        av1::AMF_VIDEO_ENCODER_AV1_QUALITY_PRESET,
        match settings.preset {
            AmfPreset::TranscodingQuality => av1::AMFVideoEncoderAv1QualityPreset::Quality as i64,
            AmfPreset::TranscodingBalanced => av1::AMFVideoEncoderAv1QualityPreset::Balanced as i64,
            _ => av1::AMFVideoEncoderAv1QualityPreset::Speed as i64,
        },
    )?;
    set_query_timeout(component, av1::AMF_VIDEO_ENCODER_AV1_QUERY_TIMEOUT);
    component
        .set_property(
            av1::AMF_VIDEO_ENCODER_AV1_FRAMESIZE,
            AMFSize::new(settings.width as i32, settings.height as i32),
        )
        .context("set AV1 FrameSize")?;
    component
        .set_property(
            av1::AMF_VIDEO_ENCODER_AV1_FRAMERATE,
            AMFRate::new(settings.fps_num, settings.fps_den),
        )
        .context("set AV1 FrameRate")?;
    set_i64(
        component,
        av1::AMF_VIDEO_ENCODER_AV1_PROFILE,
        av1::AMFVideoEncoderAv1Profile::Main as i64,
    )?;
    set_i64(
        component,
        av1::AMF_VIDEO_ENCODER_AV1_COLOR_BIT_DEPTH,
        i64::from(settings.bit_depth),
    )?;
    set_i64(
        component,
        av1::AMF_VIDEO_ENCODER_AV1_RATE_CONTROL_METHOD,
        if quality_priority {
            av1::AMFVideoEncoderAv1RateControlMethod::PeakConstrainedVbr as i64
        } else {
            av1::AMFVideoEncoderAv1RateControlMethod::Cbr as i64
        },
    )?;
    set_i64(
        component,
        av1::AMF_VIDEO_ENCODER_AV1_TARGET_BITRATE,
        i64::from(settings.bitrate),
    )?;
    set_i64(
        component,
        av1::AMF_VIDEO_ENCODER_AV1_PEAK_BITRATE,
        if quality_priority {
            i64::from(settings.bitrate.saturating_mul(3) / 2)
        } else {
            i64::from(settings.bitrate)
        },
    )?;
    set_i64(
        component,
        av1::AMF_VIDEO_ENCODER_AV1_VBV_BUFFER_SIZE,
        if quality_priority {
            i64::from(settings.bitrate.saturating_mul(2))
        } else {
            i64::from(settings.bitrate)
        },
    )?;
    set_i64(
        component,
        av1::AMF_VIDEO_ENCODER_AV1_INITIAL_VBV_BUFFER_FULLNESS,
        64,
    )?;
    set_bool(
        component,
        av1::AMF_VIDEO_ENCODER_AV1_PRE_ANALYSIS_ENABLE,
        false,
    )?;
    set_bool(
        component,
        av1::AMF_VIDEO_ENCODER_AV1_RATE_CONTROL_PREENCODE,
        false,
    )?;
    set_bool(
        component,
        av1::AMF_VIDEO_ENCODER_AV1_HIGH_MOTION_QUALITY_BOOST,
        quality_priority,
    )?;
    set_i64(
        component,
        av1::AMF_VIDEO_ENCODER_AV1_AQ_MODE,
        if quality_priority {
            av1::AMFVideoEncoderAv1AqMode::Caq as i64
        } else {
            av1::AMFVideoEncoderAv1AqMode::None as i64
        },
    )?;
    set_bool(
        component,
        av1::AMF_VIDEO_ENCODER_AV1_RATE_CONTROL_SKIP_FRAME,
        false,
    )?;
    set_bool(
        component,
        av1::AMF_VIDEO_ENCODER_AV1_FILLER_DATA,
        !quality_priority,
    )?;
    set_bool(
        component,
        av1::AMF_VIDEO_ENCODER_AV1_ENFORCE_HRD,
        !quality_priority,
    )?;
    set_i64(
        component,
        av1::AMF_VIDEO_ENCODER_AV1_MAX_NUM_REFRAMES,
        if quality_priority { 2 } else { 1 },
    )?;
    set_i64(component, av1::AMF_VIDEO_ENCODER_AV1_MAX_LTR_FRAMES, 0)?;
    set_i64(
        component,
        av1::AMF_VIDEO_ENCODER_AV1_HEADER_INSERTION_MODE,
        av1::AMFVideoEncoderAv1HeaderInsertionMode::KeyFrameAligned as i64,
    )?;
    set_i64(
        component,
        av1::AMF_VIDEO_ENCODER_AV1_OUTPUT_MODE,
        av1::AMFVideoEncoderAv1OutputMode::Frame as i64,
    )?;
    set_i64(
        component,
        av1::AMF_VIDEO_ENCODER_AV1_ALIGNMENT_MODE,
        av1::AMFVideoEncoderAv1AlignmentMode::NoRestrictions as i64,
    )?;
    let (profile, primaries, transfer) = color_values(settings);
    set_i64(
        component,
        av1::AMF_VIDEO_ENCODER_AV1_INPUT_COLOR_PROFILE,
        profile,
    )?;
    set_i64(
        component,
        av1::AMF_VIDEO_ENCODER_AV1_OUTPUT_COLOR_PROFILE,
        profile,
    )?;
    set_i64(
        component,
        av1::AMF_VIDEO_ENCODER_AV1_INPUT_COLOR_PRIMARIES,
        primaries,
    )?;
    set_i64(
        component,
        av1::AMF_VIDEO_ENCODER_AV1_OUTPUT_COLOR_PRIMARIES,
        primaries,
    )?;
    set_i64(
        component,
        av1::AMF_VIDEO_ENCODER_AV1_INPUT_TRANSFER_CHARACTERISTIC,
        transfer,
    )?;
    set_i64(
        component,
        av1::AMF_VIDEO_ENCODER_AV1_OUTPUT_TRANSFER_CHARACTERISTIC,
        transfer,
    )?;
    let matrix = matrix_coefficients(settings);
    set_i64(
        component,
        av1::AMF_VIDEO_ENCODER_AV1_INPUT_MATRIX_COEFF,
        matrix,
    )?;
    set_i64(
        component,
        av1::AMF_VIDEO_ENCODER_AV1_OUTPUT_MATRIX_COEFF,
        matrix,
    )?;
    set_bool(
        component,
        av1::AMF_VIDEO_ENCODER_AV1_INPUT_FULL_RANGE_COLOR,
        false,
    )?;
    set_bool(
        component,
        av1::AMF_VIDEO_ENCODER_AV1_OUTPUT_FULL_RANGE_COLOR,
        false,
    )?;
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

fn set_query_timeout(component: &AMFComponent, name: &widestring::WideCStr) {
    // Runtime support varies. The output worker still handles a nonblocking
    // QueryOutput when the property is unavailable.
    let _ = set_i64(component, name, QUERY_TIMEOUT_MS);
}

fn output_loop<C, W, T, S>(component: C, shared: Arc<Shared<T, S>>, mut writer: W) -> Result<()>
where
    C: AmfComponentIo<Surface = S>,
    W: AmfOutputWriter,
{
    loop {
        {
            let guard = shared
                .changed
                .wait_while(shared.lock(), |state| {
                    state.in_flight == 0 && !state.drain_requested && state.output_error.is_none()
                })
                .expect("poisoned AMF state");
            if let Some(error) = &guard.output_error {
                bail!("{error}");
            }
        }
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
