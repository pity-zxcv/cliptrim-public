use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::ops::Deref;

use anyhow::{Context, Result, anyhow, bail};
use windows::Win32::Media::MediaFoundation::IMFSample;

use crate::decoder::{DecodedFrame, Decoder};
use crate::framestore::FrameStore;
use crate::gpu::Gpu;
use crate::input::VideoInput;

// Hardware decoders can stop accepting input instead of returning
// MF_E_NOTACCEPTING when too many output surfaces stay pinned. Keep only a
// small zero-copy working set; older frames in large temporal windows are
// materialized into renderer-owned surfaces before that blocking point.
const ZERO_COPY_DECODER_SLOT_LIMIT: usize = 8;

/// Forward-only decode stream for one clip.
///
/// Packets are fed in decode order from the closest preceding keyframe. The
/// small presentation-ordered cache is backed by NV12 atlas slots and is
/// enough for decoder reordering plus the temporal synthesis window.
enum StreamInput<'a> {
    Borrowed(&'a VideoInput),
    Owned(Box<VideoInput>),
}

impl Deref for StreamInput<'_> {
    type Target = VideoInput;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Borrowed(input) => input,
            Self::Owned(input) => input,
        }
    }
}

pub struct ClipFrameStream<'a> {
    input: StreamInput<'a>,
    decoder: Decoder,
    file: File,
    read_buffer: Vec<u8>,
    packet: Vec<u8>,
    next_decode: usize,
    timestamp_to_decode: BTreeMap<i64, usize>,
    /// Presentation frames whose packets were fed to the decoder but whose
    /// output sample has not been received yet. A decoder returns one output
    /// per input in presentation order, so this also identifies the frame when
    /// the hardware decoder corrupts the sample timestamp.
    pending_presentations: BTreeSet<usize>,
    cache: BTreeMap<usize, u32>,
    cache_filter: Option<BTreeSet<usize>>,
    drop_before: usize,
    drain_started: bool,
    drained: bool,
}

fn create_stream<'a>(
    gpu: &Gpu,
    input: StreamInput<'a>,
    start_presentation: usize,
    minimum_output_samples: u32,
    cache_filter: Option<BTreeSet<usize>>,
) -> Result<ClipFrameStream<'a>> {
    let target_decode = input.presentation_to_decode(start_presentation);
    // Open-GOP leading pictures appear after the next random-access keyframe
    // in decode order even though their presentation time belongs to the
    // previous GOP. Decode-order keyframe selection would start at that next
    // keyframe and make the leading pictures undecodable. Random access for a
    // presentation target therefore starts at the latest keyframe whose
    // presentation time is not after the target; frames before the target are
    // still dropped after decoding.
    let key_decode = input
        .keyframe_presentation_ordinals()
        .iter()
        .copied()
        .filter(|presentation| *presentation <= start_presentation as u64)
        .max()
        .map(|presentation| input.presentation_to_decode(presentation as usize))
        .unwrap_or_else(|| input.keyframe_decode_before(target_decode));
    let decoder = Decoder::new_with_output_sample_count(
        gpu,
        &input.codec(),
        input.width,
        input.height,
        input.fps.round().max(1.0) as u32,
        minimum_output_samples,
    )?;
    let file =
        File::open(input.path()).with_context(|| format!("open {}", input.path().display()))?;
    Ok(ClipFrameStream {
        input,
        decoder,
        file,
        read_buffer: Vec::new(),
        packet: Vec::new(),
        next_decode: key_decode,
        timestamp_to_decode: BTreeMap::new(),
        pending_presentations: BTreeSet::new(),
        cache: BTreeMap::new(),
        cache_filter,
        // Frames decoded while walking forward from a keyframe to the clip
        // start can never be referenced by the edit: taps are clamped to
        // the clip range. Dropping them avoids overflowing the fixed-size
        // atlas when the keyframe is a long GOP behind the clip start.
        drop_before: start_presentation,
        drain_started: false,
        drained: false,
    })
}

impl<'a> ClipFrameStream<'a> {
    pub fn new(
        gpu: &Gpu,
        input: &'a VideoInput,
        start_presentation: usize,
        minimum_output_samples: u32,
    ) -> Result<Self> {
        create_stream(
            gpu,
            StreamInput::Borrowed(input),
            start_presentation,
            minimum_output_samples,
            None,
        )
    }

    /// Own the probed input inside the stream. Playback preview uses this so a
    /// clip decoder, its metadata, and its forward-only cache move together;
    /// rendering keeps the borrowed constructor above. Samples outside the
    /// demand set still decode but return to the decoder pool immediately.
    pub fn new_owned(
        gpu: &Gpu,
        input: VideoInput,
        start_presentation: usize,
        minimum_output_samples: u32,
        presentations: Option<BTreeSet<usize>>,
    ) -> Result<ClipFrameStream<'static>> {
        create_stream(
            gpu,
            StreamInput::Owned(Box::new(input)),
            start_presentation,
            minimum_output_samples,
            presentations,
        )
    }

    pub fn can_continue_with(&self, input: &VideoInput, start_presentation: usize) -> bool {
        let same_input = match &self.input {
            StreamInput::Borrowed(existing) => std::ptr::eq(*existing, input),
            StreamInput::Owned(existing) => existing.path() == input.path(),
        };
        same_input
            && (self.cache.contains_key(&start_presentation)
                || input.presentation_to_decode(start_presentation) >= self.next_decode)
    }

    pub fn continue_from(&mut self, start_presentation: usize) {
        self.drop_before = self.drop_before.max(start_presentation);
    }

    pub fn ensure(&mut self, gpu: &Gpu, store: &mut FrameStore, presentation: usize) -> Result<()> {
        let mut guard = 0usize;
        while !self.cache.contains_key(&presentation) {
            guard += 1;
            if guard > 20_000 {
                bail!("decoder made no progress while waiting for frame {presentation}");
            }
            if self.feed_one(gpu, store, presentation)? {
                continue;
            }
            self.finish_drain(gpu, store, presentation)?;
            if !self.cache.contains_key(&presentation) {
                bail!(
                    "source ended before presentation frame {presentation} was decoded (cached {} frames)",
                    self.cache.len()
                );
            }
        }
        Ok(())
    }

    pub fn slots(
        &mut self,
        gpu: &Gpu,
        store: &mut FrameStore,
        presentations: &[usize],
    ) -> Result<Vec<u32>> {
        let max = presentations
            .iter()
            .copied()
            .max()
            .ok_or_else(|| anyhow!("no frame indices requested"))?;
        self.ensure(gpu, store, max)?;
        presentations
            .iter()
            .map(|presentation| {
                self.cache.get(presentation).copied().ok_or_else(|| {
                    anyhow!("presentation frame {presentation} is missing from the decode cache")
                })
            })
            .collect()
    }

    /// Fetch one sparse set of frames for random-access preview. Unlike the
    /// forward render loop there is no per-output-frame opportunity to release
    /// old slots, so frames below `min_keep` are returned to the atlas while
    /// decoding advances. `min_keep` must not be greater than the smallest
    /// requested presentation frame.
    pub fn slots_releasing(
        &mut self,
        gpu: &Gpu,
        store: &mut FrameStore,
        presentations: &[usize],
        min_keep: usize,
    ) -> Result<Vec<u32>> {
        let max = presentations
            .iter()
            .copied()
            .max()
            .ok_or_else(|| anyhow!("no frame indices requested"))?;
        let mut guard = 0usize;
        while !self.cache.contains_key(&max) {
            guard += 1;
            if guard > 20_000 {
                bail!("decoder made no progress while waiting for frame {max}");
            }
            // Release before feeding: with a cache exactly as large as the
            // temporal window, allocating the next frame before releasing the
            // retired one overflows the atlas by a single slot.
            self.release_below(store, min_keep);
            if self.feed_one(gpu, store, max)? {
                continue;
            }
            self.finish_drain(gpu, store, max)?;
            self.release_below(store, min_keep);
            if !self.cache.contains_key(&max) {
                bail!(
                    "source ended before presentation frame {max} was decoded (cached {} frames)",
                    self.cache.len()
                );
            }
        }
        presentations
            .iter()
            .map(|presentation| {
                self.cache.get(presentation).copied().ok_or_else(|| {
                    anyhow!("presentation frame {presentation} is missing from the decode cache")
                })
            })
            .collect()
    }

    /// Drop frames that monotonically advancing synthesis can never need again.
    pub fn release_below(&mut self, store: &mut FrameStore, min_presentation: usize) {
        let keys: Vec<usize> = self
            .cache
            .range(..min_presentation)
            .map(|(k, _)| *k)
            .collect();
        for key in keys {
            if let Some(slot) = self.cache.remove(&key) {
                store.release(slot);
            }
        }
    }

    fn feed_one(
        &mut self,
        gpu: &Gpu,
        store: &mut FrameStore,
        needed_presentation: usize,
    ) -> Result<bool> {
        if self.next_decode >= self.input.frame_count {
            return Ok(false);
        }
        let decode = self.next_decode;
        let (pts, duration) = self.input.read_annexb_packet(
            &mut self.file,
            decode,
            &mut self.read_buffer,
            &mut self.packet,
        )?;
        let pts_100ns = self.input.time_to_100ns(pts);
        let duration_100ns = self.input.time_to_100ns(duration).max(1);
        let presentation = self.input.decode_to_presentation(decode);
        let sample = self
            .decoder
            .make_sample(&self.packet, pts_100ns, duration_100ns)?;
        let mut input_rejections = 0usize;
        loop {
            if self.cache.contains_key(&needed_presentation) {
                return Ok(true);
            }
            if self.decoder.process_input(&sample)? {
                break;
            }
            let received = self.receive_available(gpu, store, needed_presentation)?;
            input_rejections = if received == 0 {
                input_rejections + 1
            } else {
                0
            };
            if input_rejections >= 32 {
                // Decoder-backed slots pin IMFSamples. If the decoder's
                // surface pool is smaller than this temporal window it can
                // stop accepting input while every output surface is pinned;
                // copy one pinned frame into renderer memory and retry. Large
                // windows degrade toward the old copy path instead of
                // deadlocking, while small windows remain zero-copy.
                if !self.materialize_oldest_decoder_slot(gpu, store)? {
                    bail!("decoder stopped accepting input without decoder-pinned frames");
                }
            }
        }
        self.timestamp_to_decode.insert(pts_100ns, decode);
        if presentation != usize::MAX {
            self.pending_presentations.insert(presentation);
        }
        self.next_decode += 1;
        self.receive_available(gpu, store, needed_presentation)?;
        Ok(true)
    }

    fn finish_drain(
        &mut self,
        gpu: &Gpu,
        store: &mut FrameStore,
        needed_presentation: usize,
    ) -> Result<()> {
        if !self.drain_started {
            self.decoder.drain();
            self.drain_started = true;
        }
        if self.drained {
            return Ok(());
        }
        for _ in 0..4096 {
            match self.decoder.receive_sample()? {
                Some(sample) => {
                    self.insert_sample(gpu, store, sample)?;
                    if self.cache.contains_key(&needed_presentation) {
                        return Ok(());
                    }
                }
                None => {
                    self.drained = true;
                    return Ok(());
                }
            }
        }
        bail!("decoder drain did not finish after 4096 outputs")
    }

    fn receive_available(
        &mut self,
        gpu: &Gpu,
        store: &mut FrameStore,
        needed_presentation: usize,
    ) -> Result<usize> {
        let mut received = 0usize;
        for _ in 0..64 {
            match self.decoder.receive_sample()? {
                Some(sample) => {
                    self.insert_sample(gpu, store, sample)?;
                    received += 1;
                    // Leave frames after the requested time window inside the
                    // decoder. Pulling a whole hardware-decoder burst into the
                    // fixed atlas can fill all slots before playback has a
                    // chance to release older frames.
                    if self.cache.contains_key(&needed_presentation) {
                        return Ok(received);
                    }
                }
                None => return Ok(received),
            }
        }
        Ok(received)
    }

    fn materialize_oldest_decoder_slot(
        &mut self,
        gpu: &Gpu,
        store: &mut FrameStore,
    ) -> Result<bool> {
        let slots: Vec<u32> = self.cache.values().copied().collect();
        for slot in slots {
            if store.materialize_decoder_slot(gpu, slot)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn decode_for_timestamp(&self, timestamp: i64) -> Option<usize> {
        if let Some(decode) = self.timestamp_to_decode.get(&timestamp) {
            return Some(*decode);
        }
        // Hardware decoders occasionally move an output timestamp by a few
        // 100 ns units while propagating it. Treat that as clock jitter, but
        // never pair frames across a real presentation-time distance.
        const TIMESTAMP_JITTER_100NS: u64 = 2_000;
        self.timestamp_to_decode
            .range(
                timestamp.saturating_sub(TIMESTAMP_JITTER_100NS as i64)
                    ..=timestamp.saturating_add(TIMESTAMP_JITTER_100NS as i64),
            )
            .min_by_key(|(input_timestamp, _)| (*input_timestamp).abs_diff(timestamp))
            .map(|(_, decode)| *decode)
    }

    fn insert_sample(
        &mut self,
        gpu: &Gpu,
        store: &mut FrameStore,
        sample: IMFSample,
    ) -> Result<()> {
        let timestamp = unsafe { sample.GetSampleTime() }
            .map_err(|e| anyhow!("decoded frame has no sample time: {e}"))?;
        // A matching timestamp is only usable while that frame is still
        // outstanding. The driver can corrupt a timestamp into an already
        // consumed one; in that case use the next presentation-order output.
        let matched = self.decode_for_timestamp(timestamp).and_then(|decode| {
            let presentation = self.input.decode_to_presentation(decode);
            (presentation != usize::MAX && self.pending_presentations.contains(&presentation))
                .then_some(presentation)
        });
        let presentation = match matched {
            Some(presentation) => {
                // Output order is presentation order, so any earlier
                // outstanding frame was dropped by the decoder and must not
                // linger at the head of the fallback set.
                self.pending_presentations
                    .retain(|&pending| pending > presentation);
                presentation
            }
            None => {
                // Output order is still presentation order, so consume the
                // earliest outstanding input rather than failing or pairing
                // pixels with the wrong source frame.
                let Some(presentation) = self.pending_presentations.pop_first() else {
                    return Err(anyhow!(
                        "decoded frame timestamp {timestamp} does not match any outstanding input packet"
                    ));
                };
                presentation
            }
        };
        if presentation < self.drop_before {
            return Ok(());
        }
        if let Some(filter) = &self.cache_filter
            && !filter.contains(&presentation)
        {
            return Ok(());
        }
        if self.cache.contains_key(&presentation) {
            return Ok(());
        }
        let slot = store.allocate_decoded(gpu, DecodedFrame::from_sample(sample)?)?;
        self.cache.insert(presentation, slot);
        if store.decoder_backed_count() > ZERO_COPY_DECODER_SLOT_LIMIT {
            self.materialize_oldest_decoder_slot(gpu, store)?;
        }
        Ok(())
    }
}
