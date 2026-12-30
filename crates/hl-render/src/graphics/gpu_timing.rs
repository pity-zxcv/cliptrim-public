use std::collections::VecDeque;

use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Serialize};
use windows::Win32::Graphics::Direct3D11::*;

use crate::gpu::Gpu;

pub const GPU_STAGE_MARK_COUNT: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuStageMark {
    Inputs = 0,
    Blend = 1,
    Composite = 2,
    Convert = 3,
    Submit = 4,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RenderStageProfile {
    pub frames: usize,
    pub gpu_frames: usize,
    pub gpu_disjoint_frames: usize,
    pub cpu_seconds: StageSeconds,
    pub gpu_seconds: StageSeconds,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct StageSeconds {
    pub inputs: f64,
    pub blend_lut: f64,
    pub composite: f64,
    pub convert: f64,
    pub encode_submit: f64,
    pub audio: f64,
    pub finalize_mux: f64,
    pub total: f64,
}

impl StageSeconds {
    fn add_gpu_interval(&mut self, mark: GpuStageMark, seconds: f64) {
        match mark {
            GpuStageMark::Inputs => self.inputs += seconds,
            GpuStageMark::Blend => self.blend_lut += seconds,
            GpuStageMark::Composite => self.composite += seconds,
            GpuStageMark::Convert => self.convert += seconds,
            GpuStageMark::Submit => self.encode_submit += seconds,
        }
    }
}

struct FrameQueries {
    disjoint: ID3D11Query,
    timestamps: Vec<ID3D11Query>,
    emitted: [bool; GPU_STAGE_MARK_COUNT],
}

impl FrameQueries {
    fn new(gpu: &Gpu) -> Result<Self> {
        let disjoint = create_query(gpu, D3D11_QUERY_TIMESTAMP_DISJOINT)?;
        let mut timestamps = Vec::with_capacity(GPU_STAGE_MARK_COUNT + 1);
        for _ in 0..=GPU_STAGE_MARK_COUNT {
            timestamps.push(create_query(gpu, D3D11_QUERY_TIMESTAMP)?);
        }
        Ok(Self {
            disjoint,
            timestamps,
            emitted: [false; GPU_STAGE_MARK_COUNT],
        })
    }
}

fn create_query(gpu: &Gpu, kind: D3D11_QUERY) -> Result<ID3D11Query> {
    unsafe {
        let desc = D3D11_QUERY_DESC {
            Query: kind,
            MiscFlags: 0,
        };
        let mut query = None;
        gpu.device()
            .CreateQuery(&desc, Some(&mut query))
            .context("create D3D11 timestamp query")?;
        query.ok_or_else(|| anyhow!("CreateQuery returned no query"))
    }
}

#[derive(Clone, Copy)]
pub enum CpuStage {
    Inputs,
    BlendLut,
    Composite,
    Convert,
    EncodeSubmit,
    Audio,
    FinalizeMux,
    Total,
}

/// D3D11 timestamp-query recorder for one output frame at a time. Queries are
/// read several frames later so the renderer does not flush the command stream
/// just to collect profiling data. The intervals are GPU-timeline durations;
/// AMF/VCN encode itself is outside the D3D11 queue and is represented by the
/// encoder statistics rather than by these timestamps.
pub struct GpuStageProfiler {
    enabled: bool,
    current: Option<FrameQueries>,
    pending: VecDeque<FrameQueries>,
    profile: RenderStageProfile,
}

impl GpuStageProfiler {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            current: None,
            pending: VecDeque::new(),
            profile: RenderStageProfile::default(),
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn begin_frame(&mut self, gpu: &Gpu) -> Result<()> {
        if !self.enabled {
            return Ok(());
        }
        self.profile.frames += 1;
        let frame = FrameQueries::new(gpu)?;
        unsafe {
            gpu.context().Begin(&frame.disjoint);
            gpu.context().End(&frame.timestamps[0]);
        }
        self.current = Some(frame);
        Ok(())
    }

    pub fn mark(&mut self, gpu: &Gpu, mark: GpuStageMark) {
        if !self.enabled {
            return;
        }
        if let Some(frame) = &mut self.current {
            let index = mark as usize;
            if !frame.emitted[index] {
                unsafe {
                    gpu.context().End(&frame.timestamps[index + 1]);
                }
                frame.emitted[index] = true;
            }
        }
    }

    pub fn end_frame(&mut self, gpu: &Gpu) -> Result<()> {
        if !self.enabled {
            return Ok(());
        }
        for mark in [
            GpuStageMark::Inputs,
            GpuStageMark::Blend,
            GpuStageMark::Composite,
            GpuStageMark::Convert,
            GpuStageMark::Submit,
        ] {
            self.mark(gpu, mark);
        }
        let Some(frame) = self.current.take() else {
            return Ok(());
        };
        unsafe {
            gpu.context().End(&frame.disjoint);
        }
        self.pending.push_back(frame);
        // Eight frames of distance is normally enough for the GPU to retire
        // the oldest queries without a measurable wait. If it is not, this
        // opt-in diagnostic may block; production rendering leaves it off.
        while self.pending.len() > 8 {
            let frame = self.pending.pop_front().expect("pending frame");
            self.read_frame(gpu, frame)?;
        }
        Ok(())
    }

    pub fn finish(mut self, gpu: &Gpu) -> Result<RenderStageProfile> {
        while let Some(frame) = self.pending.pop_front() {
            self.read_frame(gpu, frame)?;
        }
        Ok(self.profile)
    }

    pub fn add_cpu_seconds(&mut self, stage: CpuStage, seconds: f64) {
        let cpu = &mut self.profile.cpu_seconds;
        match stage {
            CpuStage::Inputs => cpu.inputs += seconds,
            CpuStage::BlendLut => cpu.blend_lut += seconds,
            CpuStage::Composite => cpu.composite += seconds,
            CpuStage::Convert => cpu.convert += seconds,
            CpuStage::EncodeSubmit => cpu.encode_submit += seconds,
            CpuStage::Audio => cpu.audio += seconds,
            CpuStage::FinalizeMux => cpu.finalize_mux += seconds,
            CpuStage::Total => cpu.total += seconds,
        }
    }

    fn read_frame(&mut self, gpu: &Gpu, frame: FrameQueries) -> Result<()> {
        unsafe {
            let mut disjoint = D3D11_QUERY_DATA_TIMESTAMP_DISJOINT::default();
            gpu.context()
                .GetData(
                    &frame.disjoint,
                    Some((&mut disjoint as *mut D3D11_QUERY_DATA_TIMESTAMP_DISJOINT).cast()),
                    size_of::<D3D11_QUERY_DATA_TIMESTAMP_DISJOINT>() as u32,
                    0,
                )
                .context("read D3D11 timestamp-disjoint query")?;
            let mut timestamps = Vec::with_capacity(frame.timestamps.len());
            for query in &frame.timestamps {
                let mut value = 0u64;
                gpu.context()
                    .GetData(
                        query,
                        Some((&mut value as *mut u64).cast()),
                        size_of::<u64>() as u32,
                        0,
                    )
                    .context("read D3D11 timestamp query")?;
                timestamps.push(value);
            }
            self.profile.gpu_frames += 1;
            if disjoint.Disjoint.as_bool() || disjoint.Frequency == 0 {
                self.profile.gpu_disjoint_frames += 1;
                return Ok(());
            }
            let frequency = disjoint.Frequency as f64;
            let total =
                (timestamps[GPU_STAGE_MARK_COUNT] as f64 - timestamps[0] as f64) / frequency;
            self.profile.gpu_seconds.total += total.max(0.0);
            for mark in [
                GpuStageMark::Inputs,
                GpuStageMark::Blend,
                GpuStageMark::Composite,
                GpuStageMark::Convert,
                GpuStageMark::Submit,
            ] {
                let index = mark as usize;
                let seconds = (timestamps[index + 1] as f64 - timestamps[index] as f64) / frequency;
                self.profile
                    .gpu_seconds
                    .add_gpu_interval(mark, seconds.max(0.0));
            }
        }
        Ok(())
    }
}
