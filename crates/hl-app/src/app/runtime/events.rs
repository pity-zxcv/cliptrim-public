use crate::app::*;

impl HlAppView {
    pub(in crate::app) fn handle_work_event(&mut self, ev: WorkEvent, cx: &mut Context<Self>) {
        match ev {
            WorkEvent::ExternalWatchTick => {
                let external = self.model.external_change_detected();
                if external == self.external_change_notified {
                    return;
                }
                if external {
                    self.notice = "EditList が外部で変更されています・保存時に確認します".into();
                }
                self.external_change_notified = external;
                cx.notify();
                return;
            }
            WorkEvent::ScanInventory {
                generation,
                remaining,
            } => {
                if generation != self.scan_generation {
                    return;
                }
                self.scan_pending = remaining;
                self.scanning = false;
                self.notice = if self.bin.is_empty() {
                    "mp4 が見つかりません".into()
                } else if self.scan_pending.is_empty() {
                    "素材を選んでタイムラインへ追加".into()
                } else {
                    format!(
                        "素材を選んでタイムラインへ追加・残り {} 件",
                        self.scan_pending.len()
                    )
                };
            }
            WorkEvent::ScanBatchDone { generation } => {
                if generation == self.scan_generation {
                    self.scanning = false;
                    self.notice = if self.scan_pending.is_empty() {
                        "素材を選んでタイムラインへ追加".into()
                    } else {
                        format!(
                            "素材を選んでタイムラインへ追加・残り {} 件",
                            self.scan_pending.len()
                        )
                    };
                }
            }
            WorkEvent::Probe {
                project_generation,
                generation,
                result,
            } => {
                if project_generation != self.project_generation
                    || !scan::is_current_scan_event(generation, self.scan_generation)
                {
                    return;
                }
                match result {
                    Ok(meta) => {
                        let path = meta.path.to_string_lossy();
                        if self.source_index_for_path(&path).is_none() {
                            self.model.add_source(meta.clone());
                        }
                        let i = self.push_bin_unique(meta);
                        if scan::should_select_probe_result(generation, self.selected_bin.is_some())
                        {
                            self.select_bin(i);
                        }
                    }
                    Err(e) => self.notice = format!("素材を読めません: {e}"),
                }
            }
            WorkEvent::Waveform {
                key,
                chunk,
                job_id,
                peaks,
            } => {
                let current = self
                    .waveform_jobs
                    .get_mut(&key)
                    .is_some_and(|state| state.finish(chunk, job_id));
                if !current {
                    return;
                }
                if let Some(peaks) = peaks {
                    if let Some(existing) = self.waveforms.get(&key) {
                        let updated = existing.with_chunk(chunk, &peaks);
                        let onsets = self
                            .audio_beds
                            .get(&key)
                            .map(|_| media::waveform_onset_candidates(&updated));
                        self.waveforms.insert(key.clone(), updated);
                        if let (Some(info), Some(onsets)) = (self.audio_beds.get_mut(&key), onsets)
                        {
                            info.onsets = onsets;
                        }
                    }
                } else if let Some(state) = self.waveform_jobs.get_mut(&key) {
                    state.mark_failed(chunk);
                }
                self.pump_waveform_jobs(&key);
            }
            WorkEvent::AudioBed {
                key,
                job_id,
                duration_seconds,
            } => {
                if self.audio_bed_pending.get(&key) != Some(&job_id) {
                    return;
                }
                self.audio_bed_pending.remove(&key);
                if let Some(duration_seconds) = duration_seconds {
                    self.waveforms
                        .entry(key.clone())
                        .or_insert_with(|| WaveformPeaks::new(duration_seconds));
                    let onsets = self
                        .waveforms
                        .get(&key)
                        .map(media::waveform_onset_candidates)
                        .unwrap_or_default();
                    self.audio_beds.insert(
                        key,
                        AudioBedInfo {
                            duration_seconds,
                            onsets,
                        },
                    );
                }
            }
            WorkEvent::AnalysisStarted { key } => {
                let status = self.analysis_status.entry(key).or_default();
                status.queued = false;
                status.active = true;
                status.elapsed_seconds = 0.0;
                status.progress = 0.0;
            }
            WorkEvent::AnalysisProgress {
                key,
                elapsed_seconds,
                progress,
            } => {
                if let Some(status) = self.analysis_status.get_mut(&key) {
                    status.elapsed_seconds = elapsed_seconds;
                    if progress.is_finite() {
                        status.progress = status.progress.max(progress.clamp(0.0, 1.0));
                    }
                }
            }
            WorkEvent::AnalysisDone { key, result } => {
                if self.analysis_active_key.as_deref() == Some(&key) {
                    self.analysis_active_key = None;
                }
                match result {
                    Ok(success) => {
                        let success = *success;
                        let events = success.document.events.len();
                        let scene_count = success
                            .document
                            .video
                            .as_ref()
                            .map(|v| v.scene_changes.len())
                            .unwrap_or(0);
                        let beat_count = success
                            .document
                            .audio
                            .as_ref()
                            .map(|a| a.beats.len())
                            .unwrap_or(0);
                        let from_cache = success.from_cache;
                        let media_path = success.document.media.path.clone();
                        let cache_path = success.cache_path.clone();
                        self.analysis_status.insert(
                            key.clone(),
                            AnalysisStatus {
                                queued: false,
                                active: false,
                                elapsed_seconds: 0.0,
                                progress: 1.0,
                                error: None,
                            },
                        );
                        self.analysis.insert(
                            key,
                            AnalysisEntry {
                                document: success.document,
                                cache_path: success.cache_path,
                                from_cache: success.from_cache,
                                review_store: success.review_store,
                            },
                        );
                        if !cache_path.as_os_str().is_empty() {
                            let attached = self.model.attach_analysis_ref_for_source_path(
                                &media_path,
                                &media_analysis::cache_path_text(&cache_path),
                            );
                            if attached > 0 {
                                self.notice =
                                    format!("解析をクリップ {attached} 件へ関連付けました");
                            }
                        }
                        let cache = if from_cache { "・cache" } else { "" };
                        self.notice = format!(
                            "解析完了{cache}・イベント {events} 件・シーン {scene_count} 件・拍 {beat_count} 件"
                        );
                    }
                    Err(error) => {
                        self.analysis_status.insert(
                            key,
                            AnalysisStatus {
                                error: Some(error.clone()),
                                ..Default::default()
                            },
                        );
                        self.notice = format!("解析できません: {error}");
                    }
                }
            }
            WorkEvent::Thumbnail { key, result } => {
                self.finish_thumbnail(key, result);
            }
            WorkEvent::Preview {
                key,
                generation,
                result,
            } => {
                let success = result.is_ok();
                let next = self.preview_queue.finish(key, success);
                if generation == self.preview_generation
                    && key.project_generation == self.project_generation
                {
                    match result {
                        Ok(frame) => {
                            if let Some(buf) =
                                image::RgbaImage::from_raw(frame.width, frame.height, frame.bgra)
                            {
                                let img = Arc::new(RenderImage::new(vec![image::Frame::new(buf)]));
                                if let Some(old) = self.preview_img.replace(img) {
                                    self.retired_images.push(old);
                                }
                                // 停止画が用意できたら再生フォールバック用の最終フレームは
                                // もう表示経路に無いので、CPU 側の参照と atlas entry を外す。
                                if let Some(old) = self.player_img.take() {
                                    self.retired_images.push(old);
                                }
                                self.player_img_pts = None;
                                self.preview_key = Some(key);
                                self.preview_error = None;
                            }
                        }
                        Err(e) => self.preview_error = Some(e),
                    }
                }
                if let Some(next) = next {
                    self.start_preview_job(next);
                }
            }
            WorkEvent::PlaybackRingReady { generation } => {
                if generation != self.playback_generation {
                    return;
                }
                self.playback_ring.clear_wake_pending();
                let stats = self.playback_ring.stats();
                if let Some((timeline_frame, output_time, image)) =
                    self.playback_ring.newest_image()
                {
                    if let Some(old) = self.player_img.replace(image) {
                        self.retired_images.push(old);
                    }
                    self.player_img_pts = Some(timeline_frame as f64);
                    let position = stats.selected_output_time.unwrap_or(output_time);
                    self.playback_output_position = Some(position);
                    if self.playback_audition.is_none() {
                        self.model.seek(position);
                    }
                    if let Some(state) = &mut self.auto_draft {
                        state.note_preview_frame(generation);
                    }
                }
                self.playback_fps = stats.effective_fps;
                self.playback_skipped_frames = stats.skipped_frames;
                self.playback_error = None;
            }
            WorkEvent::PlaybackAudio { generation, result } => {
                if generation == self.playback_generation {
                    self.playback_audio_error = result.err();
                }
            }
            WorkEvent::PlaybackFinished {
                generation,
                error,
                completed,
            } => {
                // 停止操作で playback_generation が先に進んでいても、イベントが今の ring の
                // ものなら遅れて届いた最後の frame までここで外す。試聴ループの停止もこの経路。
                if generation == self.playback_ring_generation {
                    self.release_playback_ring();
                }
                if generation == self.playback_generation {
                    self.playing = false;
                    self.playback_stop = None;
                    self.playback_audition = None;
                    let succeeded = error.is_none();
                    if let Some(state) = &mut self.auto_draft {
                        state.finish_preview(generation, completed, succeeded);
                    }
                    if let Some(error) = error {
                        self.playback_error = Some(error);
                    }
                    self.request_preview();
                }
            }
            WorkEvent::ExportJobStarted { job_index, label } => {
                if let Some(export) = &mut self.export {
                    export.job_index = job_index;
                    export.job_label = label;
                    export.stage = Some(RenderStage::Preparation);
                }
            }
            WorkEvent::ExportProgress { job_index, done } => {
                if let Some(export) = &mut self.export {
                    let before: usize = export.frame_counts.iter().take(job_index).sum();
                    export.done = (before + done).min(export.total);
                }
            }
            WorkEvent::ExportStage { stage } => {
                if let Some(export) = &mut self.export {
                    export.stage = Some(stage);
                }
            }
            WorkEvent::ExportDone { outcomes } => {
                if let Some(export) = &mut self.export {
                    export.running = false;
                    export.retry_jobs = failed_export_retry_jobs(&export.attempt_jobs, &outcomes);
                    export.status = export_outcome_summary(&outcomes);
                }
            }
        }
        self.pump_analysis_queue();
        cx.notify();
    }
}
