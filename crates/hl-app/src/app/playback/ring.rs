use std::collections::{BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use gpui_kit::RenderImage;

use crate::preview_audio::{AudioClockAnchor, PlaybackSyncControl};

pub(crate) const PLAYBACK_RING_CAPACITY: usize = 3;
pub(crate) const PLAYBACK_RING_AHEAD_FRAMES: usize = 2;
const RETIRED_IMAGES_RETAINED: usize = 16;
const SELECTED_FRAMES_RETAINED: usize = 32;

#[derive(Clone)]
pub(crate) struct PlaybackRingFrame {
    pub(crate) timeline_frame: usize,
    pub(crate) output_time: f64,
    pub(crate) image: Arc<RenderImage>,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PlaybackRingStats {
    pub(crate) effective_fps: f64,
    pub(crate) skipped_frames: usize,
    pub(crate) newest_frame: Option<usize>,
    pub(crate) selected_frame: Option<usize>,
    pub(crate) selected_output_time: Option<f64>,
}

struct PlaybackRingInner {
    frames: VecDeque<PlaybackRingFrame>,
    retired: Vec<Arc<RenderImage>>,
    selected_frames: BTreeSet<usize>,
    audio_clock: Option<AudioClockAnchor>,
    clock_start_qpc_nanos: Option<u128>,
    clock_start_time: f64,
    stats: PlaybackRingStats,
}

/// Small triple-buffered queue of fully composited playback frames. The
/// producer owns decode/composition; the UI only chooses the completed frame
/// nearest to the scanout time it is about to present for.
pub(crate) struct PlaybackFrameRing {
    inner: Mutex<PlaybackRingInner>,
    wake_pending: AtomicBool,
}

impl PlaybackFrameRing {
    pub(crate) fn new() -> Self {
        Self {
            inner: Mutex::new(PlaybackRingInner {
                frames: VecDeque::new(),
                retired: Vec::new(),
                selected_frames: BTreeSet::new(),
                audio_clock: None,
                clock_start_qpc_nanos: None,
                clock_start_time: 0.0,
                stats: PlaybackRingStats::default(),
            }),
            wake_pending: AtomicBool::new(false),
        }
    }

    pub(crate) fn insert(&self, frame: PlaybackRingFrame) {
        if let Ok(mut inner) = self.inner.lock() {
            while inner.frames.len() >= PLAYBACK_RING_CAPACITY {
                if let Some(evicted) = inner.frames.pop_front() {
                    retire_evicted(&mut inner, evicted);
                }
            }
            inner.stats.newest_frame = Some(frame.timeline_frame);
            inner.frames.push_back(frame);
        }
    }

    pub(crate) fn retire_before(&self, output_time: f64) {
        if let Ok(mut inner) = self.inner.lock() {
            while inner
                .frames
                .front()
                .is_some_and(|frame| frame.output_time < output_time)
            {
                let evicted = inner.frames.pop_front().expect("ring front missing");
                retire_evicted(&mut inner, evicted);
            }
        }
    }

    pub(crate) fn nearest(&self, output_time: f64) -> Option<PlaybackRingFrame> {
        let inner = self.inner.lock().ok()?;
        inner
            .frames
            .iter()
            .min_by(|a, b| {
                (a.output_time - output_time)
                    .abs()
                    .partial_cmp(&(b.output_time - output_time).abs())
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .cloned()
    }

    pub(crate) fn newest_image(&self) -> Option<(usize, f64, Arc<RenderImage>)> {
        let inner = self.inner.lock().ok()?;
        inner
            .frames
            .back()
            .map(|frame| (frame.timeline_frame, frame.output_time, frame.image.clone()))
    }

    pub(crate) fn mark_selected(&self, timeline_frame: usize, output_time: f64) -> bool {
        if let Ok(mut inner) = self.inner.lock() {
            let first_selection = inner.selected_frames.insert(timeline_frame);
            inner.stats.selected_frame = Some(timeline_frame);
            inner.stats.selected_output_time = Some(output_time);
            while inner.selected_frames.len() > SELECTED_FRAMES_RETAINED {
                let oldest = inner
                    .selected_frames
                    .iter()
                    .next()
                    .copied()
                    .expect("selected frame set is empty");
                inner.selected_frames.remove(&oldest);
            }
            return first_selection;
        }
        false
    }

    pub(crate) fn set_audio_clock(&self, audio_clock: AudioClockAnchor) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.audio_clock = Some(audio_clock);
        }
    }

    pub(crate) fn audio_clock(&self) -> Option<AudioClockAnchor> {
        self.inner.lock().ok()?.audio_clock
    }

    /// ループの先頭へ戻るときに、末尾側の完成画と旧い選択記録を外す。
    /// 同じ output frame 番号が次の周で再度使われるため、選択済み集合もここで切る。
    pub(crate) fn reset_for_loop(&self) {
        if let Ok(mut inner) = self.inner.lock() {
            while let Some(evicted) = inner.frames.pop_front() {
                retire_evicted(&mut inner, evicted);
            }
            inner.selected_frames.clear();
            inner.audio_clock = None;
        }
    }

    pub(crate) fn start_clock(&self, start_time: f64, start_qpc_nanos: u128) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.clock_start_time = start_time;
            inner.clock_start_qpc_nanos = Some(start_qpc_nanos);
        }
    }

    pub(crate) fn position_at_qpc_nanos(
        &self,
        qpc_nanos: u128,
        sync_control: &PlaybackSyncControl,
    ) -> Option<f64> {
        let inner = self.inner.lock().ok()?;
        if let Some(audio_clock) = inner.audio_clock {
            return Some(audio_clock.position_at_qpc_nanos(qpc_nanos, sync_control));
        }
        let start_qpc = inner.clock_start_qpc_nanos?;
        let elapsed = (qpc_nanos as i128 - start_qpc as i128) as f64 / 1_000_000_000.0;
        Some(inner.clock_start_time + elapsed)
    }

    pub(crate) fn set_rates(&self, effective_fps: f64, skipped_frames: usize) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.stats.effective_fps = effective_fps;
            inner.stats.skipped_frames = skipped_frames;
        }
    }

    pub(crate) fn stats(&self) -> PlaybackRingStats {
        self.inner
            .lock()
            .map(|inner| inner.stats)
            .unwrap_or_default()
    }

    pub(crate) fn drain_retired(&self) -> Vec<Arc<RenderImage>> {
        self.inner
            .lock()
            .map(|mut inner| std::mem::take(&mut inner.retired))
            .unwrap_or_default()
    }

    /// 再生停止時にリング中の画像をすべて外し、atlas 掃除が必要なものを返す。
    /// 停止画面に残す最新画像だけは描画中なので除外する。
    pub(crate) fn drain_all_except(
        &self,
        keep: Option<&Arc<RenderImage>>,
    ) -> Vec<Arc<RenderImage>> {
        self.inner
            .lock()
            .map(|mut inner| {
                inner.selected_frames.clear();
                let mut images: Vec<Arc<RenderImage>> = std::mem::take(&mut inner.retired);
                images.extend(inner.frames.drain(..).map(|frame| frame.image));
                images.retain(|image| keep.is_none_or(|keep| !Arc::ptr_eq(image, keep)));
                inner.stats.newest_frame = None;
                images
            })
            .unwrap_or_default()
    }

    /// Returns true only for the first producer wake that is not already
    /// queued for the UI. This coalesces 60 fps production into at most one
    /// pending UI invalidation instead of a backlog of stale frame events.
    pub(crate) fn mark_wake_sent(&self) -> bool {
        !self.wake_pending.swap(true, Ordering::AcqRel)
    }

    pub(crate) fn clear_wake_pending(&self) {
        self.wake_pending.store(false, Ordering::Release);
    }
}

fn retire_evicted(inner: &mut PlaybackRingInner, evicted: PlaybackRingFrame) {
    // Images that never reached paint have no atlas entry and can be dropped
    // immediately. Selected frames may have an atlas tile, so the UI must
    // remove that entry on its next render pass.
    if inner.selected_frames.remove(&evicted.timeline_frame) {
        inner.retired.push(evicted.image);
        while inner.retired.len() > RETIRED_IMAGES_RETAINED {
            inner.retired.remove(0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_image() -> Arc<RenderImage> {
        let buf = image::RgbaImage::from_pixel(1, 1, image::Rgba([0, 0, 0, 255]));
        Arc::new(RenderImage::new(vec![image::Frame::new(buf)]))
    }

    #[test]
    fn drain_all_except_releases_every_unkept_frame() {
        let ring = PlaybackFrameRing::new();
        let keep = test_image();
        let other = test_image();
        ring.insert(PlaybackRingFrame {
            timeline_frame: 0,
            output_time: 0.0,
            image: keep.clone(),
        });
        ring.insert(PlaybackRingFrame {
            timeline_frame: 1,
            output_time: 1.0 / 60.0,
            image: other,
        });
        let drained = ring.drain_all_except(Some(&keep));
        assert_eq!(drained.len(), 1);
        assert!(ring.nearest(0.0).is_none());
    }
}
