use crate::app::*;

impl HlAppView {
    pub(in crate::app) fn release_playback_ring(&mut self) {
        // 停止中は先読み済みの合成画像を保持しない。最新の 1 枚だけ停止画面の
        // フォールバックとして残し、残りは次の描画で atlas から外す。
        let keep = self.player_img.clone();
        self.retired_images
            .extend(self.playback_ring.drain_all_except(keep.as_ref()));
    }

    pub(in crate::app) fn start_playback_session(
        &mut self,
        edit_json: String,
        start_time: f64,
        loop_range: Option<(f64, f64)>,
        audition: Option<PlaybackAudition>,
    ) -> u64 {
        self.playback_generation += 1;
        let generation = self.playback_generation;
        let base = self.model.base_dir();
        let quality = if self.playback_fast {
            PlaybackPreviewQuality::fast()
        } else {
            PlaybackPreviewQuality::full()
        };
        let prefetch = self.playback_prefetch;
        let stop = Arc::new(AtomicBool::new(false));
        let sync_control = Arc::new(PlaybackSyncControl::new());
        self.playback_sync_control = sync_control.clone();
        self.playback_started_at = Some(Instant::now());
        self.playback_stop = Some(stop.clone());
        self.playing = true;
        self.preview_error = None;
        self.playback_error = None;
        self.playback_audio_error = None;
        self.playback_fps = 0.0;
        self.playback_skipped_frames = 0;
        self.playback_audition = audition;
        self.playback_output_position = None;
        self.playback_ring = Arc::new(PlaybackFrameRing::new());
        self.playback_ring_generation = generation;
        reset_present_sync_log();
        let ring = self.playback_ring.clone();
        let tx = self.wake_tx.clone();
        std::thread::spawn(move || {
            playback_worker(PlaybackWorkerParams {
                edit_json,
                base,
                start_time,
                loop_range,
                quality,
                prefetch,
                generation,
                stop,
                sync_control,
                ring,
                tx,
                av_sync_log_path: None,
            });
        });
        generation
    }

    pub(in crate::app) fn stop_playback(&mut self) {
        self.playing = false;
        self.playback_generation += 1;
        self.playback_started_at = None;
        self.playback_audition = None;
        self.playback_output_position = None;
        if let Some(state) = &mut self.auto_draft {
            state.cancel_preview();
        }
        if let Some(stop) = self.playback_stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
        self.release_playback_ring();
    }

    pub(in crate::app) fn toggle_play(&mut self) {
        if self.playing {
            self.stop_playback();
            self.request_preview();
            return;
        }
        if self.model.clip_at_time(self.model.playhead()).is_none() {
            return;
        }
        let Ok(edit_json) = self.model.editlist_json() else {
            return;
        };
        let start_time = self.model.playhead();
        self.start_playback_session(edit_json, start_time, None, None);
    }

    pub(in crate::app) fn toggle_playback_quality(&mut self) {
        self.playback_fast = !self.playback_fast;
        self.restart_playback_if_needed();
    }

    pub(in crate::app) fn toggle_playback_prefetch(&mut self) {
        self.playback_prefetch = !self.playback_prefetch;
        self.restart_playback_if_needed();
    }

    pub(in crate::app) fn restart_playback_if_needed(&mut self) {
        let restart = self.playing;
        if restart {
            self.stop_playback();
            self.toggle_play();
        }
    }
}
