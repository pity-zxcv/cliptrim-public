use super::*;

impl HlAppView {
    /// 映像素材または音声床の解析を 1 本の worker に直列化して投げる。
    /// 実際の順序は OS の mutex 取得ではなくアプリ側の FIFO で決めるので、
    /// 選択した素材を確実に先頭へ寄せられる。
    pub(super) fn enqueue_analysis(&mut self, path: PathBuf, video: bool) {
        let key = analysis::normalized_path(&path);
        if self.analysis.contains_key(&key) {
            return;
        }
        {
            let status = self.analysis_status.entry(key.clone()).or_default();
            if status.queued || status.active {
                return;
            }
            status.queued = true;
            status.active = false;
            status.elapsed_seconds = 0.0;
            status.error = None;
        }
        self.analysis_queue
            .enqueue(AnalysisJob { key, path, video });
        self.pump_analysis_queue();
    }

    pub(super) fn prioritize_analysis_path(&mut self, path: &Path) {
        let key = analysis::normalized_path(path);
        if self.analysis.contains_key(&key) || self.analysis_active_key.as_deref() == Some(&key) {
            return;
        }
        if !self.analysis_queue.contains(&key) {
            self.enqueue_analysis(path.to_path_buf(), true);
        }
        self.analysis_queue.prioritize(&key);
        self.pump_analysis_queue();
    }

    pub(super) fn pump_analysis_queue(&mut self) {
        if self.analysis_active_key.is_some() {
            return;
        }
        while let Some(job) = self.analysis_queue.pop_front() {
            if self.analysis.contains_key(&job.key) {
                continue;
            }
            {
                let status = self.analysis_status.entry(job.key.clone()).or_default();
                status.queued = false;
                status.active = true;
                status.elapsed_seconds = 0.0;
                status.error = None;
            }
            self.analysis_active_key = Some(job.key.clone());
            self.spawn_analysis_worker(job);
            return;
        }
    }

    pub(super) fn spawn_analysis_worker(&self, job: AnalysisJob) {
        let tx = self.wake_tx.clone();
        std::thread::spawn(move || {
            let AnalysisJob { key, path, video } = job;
            let options = AnalyzeOptions {
                sample_fps: 2.0,
                max_duration_seconds: None,
                sample_width: 480,
                evidence_dir: None,
                source_type: video.then(|| "replayPov".to_string()),
            };
            let cache_dir = analysis::default_cache_dir();
            let _ = tx.send_blocking(WorkEvent::AnalysisStarted { key: key.clone() });
            let ticker_stop = Arc::new(AtomicBool::new(false));
            let ticker_tx = tx.clone();
            let ticker_key = key.clone();
            let ticker_stop_thread = ticker_stop.clone();
            let started = Instant::now();
            let ticker = std::thread::spawn(move || {
                while !ticker_stop_thread.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_secs(2));
                    if ticker_stop_thread.load(Ordering::Relaxed) {
                        break;
                    }
                    let _ = ticker_tx.send_blocking(WorkEvent::AnalysisProgress {
                        key: ticker_key.clone(),
                        elapsed_seconds: started.elapsed().as_secs_f64(),
                    });
                }
            });
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                analysis::analyze_cached(&path, &options, &cache_dir)
                    .map(|cached: CachedAnalysis| {
                        Box::new(AnalysisSuccess {
                            document: cached.document,
                            cache_path: cached.cache_path,
                            from_cache: cached.from_cache,
                        })
                    })
                    .map_err(|e| format!("{e:#}"))
            }))
            .unwrap_or_else(|_| Err("解析 worker が途中で終了しました".to_string()));
            ticker_stop.store(true, Ordering::Relaxed);
            let _ = ticker.join();
            let _ = tx.send_blocking(WorkEvent::AnalysisDone { key, result });
        });
    }

    pub(super) fn enqueue_video_analysis(&mut self, source_path: &str) {
        let path = resolve_path(&self.model.base_dir(), source_path);
        self.enqueue_analysis(path, true);
    }

    pub(super) fn enqueue_audio_analysis(&mut self, track_path: &str) {
        let path = resolve_path(&self.model.base_dir(), track_path);
        self.enqueue_analysis(path, false);
    }

    pub(super) fn media_paths_equal(&self, a: &str, b: &str) -> bool {
        let base = self.model.base_dir();
        same_path(&resolve_path(&base, a), &resolve_path(&base, b))
    }

    pub(super) fn source_index_for_clip(&self, clip_index: usize) -> Option<usize> {
        let source = self.model.source_of(clip_index)?;
        (0..self.model.source_count()).find(|index| {
            self.model
                .source_path(*index)
                .is_some_and(|path| self.media_paths_equal(path, &source.path))
        })
    }

    pub(super) fn clip_matches_source(&self, clip_index: usize, source_index: usize) -> bool {
        self.source_index_for_clip(clip_index) == Some(source_index)
    }

    pub(super) fn analysis_entry_for_source(
        &self,
        source_index: usize,
    ) -> Option<(&AnalysisEntry, String)> {
        let source_path = self.model.source_path(source_index)?.to_owned();
        let key = self.analysis_key_for_text(&source_path);
        self.analysis.get(&key).map(|entry| (entry, key))
    }

    pub(super) fn clip_output_for_source_event(
        &self,
        source_index: usize,
        source_time: f64,
    ) -> Option<(usize, f64)> {
        (0..self.model.video_clips().len()).find_map(|clip_index| {
            if !self.clip_matches_source(clip_index, source_index) {
                return None;
            }
            self.model
                .source_time_to_output(clip_index, source_time)
                .map(|output| (clip_index, output))
        })
    }

    pub(super) fn kill_rows_for_source(&self, source_index: usize) -> Vec<KillCandidateRow> {
        let Some((entry, key)) = self.analysis_entry_for_source(source_index) else {
            return Vec::new();
        };
        let mut rows = entry
            .document
            .events
            .iter()
            .filter(|event| analysis::is_kill_event(&event.kind))
            .map(|event| {
                let occurrence = self.clip_output_for_source_event(source_index, event.time);
                KillCandidateRow {
                    source_index,
                    source_key: key.clone(),
                    source_time: event.time,
                    kind: event.kind.clone(),
                    confidence: event.confidence,
                    clip_index: occurrence.map(|(clip, _)| clip),
                    output_time: occurrence.map(|(_, output)| output),
                }
            })
            .collect::<Vec<_>>();
        rows.sort_by(|a, b| a.source_time.total_cmp(&b.source_time));
        rows
    }

    pub(super) fn kill_occurrences(&self) -> Vec<KillCandidateRow> {
        let mut out = Vec::new();
        for clip_index in 0..self.model.video_clips().len() {
            let Some(source_index) = self.source_index_for_clip(clip_index) else {
                continue;
            };
            let Some((entry, key)) = self.analysis_entry_for_source(source_index) else {
                continue;
            };
            for event in &entry.document.events {
                if !analysis::is_kill_event(&event.kind) {
                    continue;
                }
                let Some(output) = self.model.source_time_to_output(clip_index, event.time) else {
                    continue;
                };
                out.push(KillCandidateRow {
                    source_index,
                    source_key: key.clone(),
                    source_time: event.time,
                    kind: event.kind.clone(),
                    confidence: event.confidence,
                    clip_index: Some(clip_index),
                    output_time: Some(output),
                });
            }
        }
        out.sort_by(|a, b| {
            a.output_time
                .unwrap_or(f64::INFINITY)
                .total_cmp(&b.output_time.unwrap_or(f64::INFINITY))
        });
        out
    }

    pub(super) fn hit_analysis_kill(&self, x: f32, y: f32, w: f32) -> Option<KillCandidateRow> {
        if !(ANALYSIS_Y..ANALYSIS_Y + ANALYSIS_H).contains(&y) {
            return None;
        }
        self.kill_occurrences().into_iter().find_map(|row| {
            let output = row.output_time?;
            let mx = self.x_of_timeline(output, w);
            ((x - mx).abs() <= 7.0).then_some(row)
        })
    }

    pub(super) fn current_analysis_source_index(&self) -> Option<usize> {
        if let Some(clip) = self.model.selected_clip()
            && let Some(source) = self.source_index_for_clip(clip)
        {
            return Some(source);
        }
        if let Some(source) = self
            .model
            .selected_source()
            .filter(|index| *index < self.model.source_count())
        {
            return Some(source);
        }
        if let Some(bin) = self.selected_bin.and_then(|i| self.bin.get(i)) {
            return (0..self.model.source_count()).find(|index| {
                self.model
                    .source_path(*index)
                    .is_some_and(|path| self.media_paths_equal(path, &bin.path.to_string_lossy()))
            });
        }
        (self.model.source_count() > 0).then_some(0)
    }

    pub(super) fn analyze_current_source(&mut self) {
        if let Some(index) = self.current_analysis_source_index()
            && let Some(path) = self.model.source_path(index).map(str::to_owned)
        {
            self.enqueue_video_analysis(&path);
            self.notice = "素材の解析を開始しました".into();
            return;
        }
        if let Some(meta) = self.selected_bin.and_then(|i| self.bin.get(i)).cloned() {
            self.enqueue_analysis(meta.path, true);
            self.notice = "素材の解析を開始しました".into();
        }
    }

    pub(super) fn refresh_kill_output(&self, row: &KillCandidateRow) -> Option<(usize, f64)> {
        if let Some(clip_index) = row.clip_index
            && self.clip_matches_source(clip_index, row.source_index)
            && let Some(output) = self
                .model
                .source_time_to_output(clip_index, row.source_time)
        {
            return Some((clip_index, output));
        }
        self.clip_output_for_source_event(row.source_index, row.source_time)
    }

    pub(super) fn create_clip_from_selected_kill(&mut self) {
        let Some(row) = self.selected_kill.clone() else {
            self.notice = "キル候補を選んでください".into();
            return;
        };
        let cache_path = self
            .analysis
            .get(&row.source_key)
            .map(|entry| analysis::cache_path_text(&entry.cache_path))
            .filter(|path| !path.is_empty());
        match self.model.create_clip_from_event(
            row.source_index,
            row.source_time,
            self.kill_pad_before,
            self.kill_pad_after,
            cache_path.as_deref(),
        ) {
            Ok(clip_index) => {
                let output = self
                    .model
                    .source_time_to_output(clip_index, row.source_time);
                self.selected_kill = Some(KillCandidateRow {
                    clip_index: Some(clip_index),
                    output_time: output,
                    ..row
                });
                if let Some(output) = output {
                    self.model.seek(output);
                }
                self.model.set_selected_clip(Some(clip_index));
                self.request_preview();
                self.notice = format!(
                    "キル候補からクリップを作りました（前 {:.1}s・後 {:.1}s）",
                    self.kill_pad_before, self.kill_pad_after
                );
            }
            Err(e) => self.notice = format!("クリップを作れません: {e:#}"),
        }
    }

    pub(super) fn place_impact_for_selected_kill(&mut self) {
        let Some(row) = self.selected_kill.clone() else {
            self.notice = "キル候補を選んでください".into();
            return;
        };
        if self.refresh_kill_output(&row).is_none() {
            self.create_clip_from_selected_kill();
        }
        let Some(row) = self.selected_kill.clone() else {
            return;
        };
        let Some((clip_index, output)) = self.refresh_kill_output(&row) else {
            self.notice = "キル候補を含むクリップがありません".into();
            return;
        };
        if let Some(effect_index) = self
            .model
            .add_impact_for_source_event(clip_index, row.source_time)
        {
            self.model.set_selected_clip(Some(clip_index));
            self.selected_impact = Some((clip_index, effect_index));
            self.model.seek(output);
            self.request_preview();
            self.notice = "キル候補へ impact を置きました".into();
        } else {
            self.notice = "impact を置けません".into();
        }
    }

    pub(super) fn audio_output_beats(&self) -> Vec<(f64, bool, f64)> {
        let mut out = Vec::new();
        for (index, track) in self.model.audio_tracks().iter().enumerate() {
            let Some(entry) = self.analysis_entry_for_text(&track.path) else {
                continue;
            };
            let Some(audio) = &entry.document.audio else {
                continue;
            };
            let duration = self.audio_effective_duration(index);
            let start = track.start.seconds();
            let source_start = track.source_start.seconds();
            let downbeats = audio
                .downbeats
                .iter()
                .map(|beat| beat.time)
                .collect::<Vec<_>>();
            for beat in &audio.beats {
                if beat.time < source_start || beat.time - source_start > duration {
                    continue;
                }
                let output = start + beat.time - source_start;
                let downbeat = downbeats
                    .iter()
                    .any(|down| (down - beat.time).abs() < 0.012);
                out.push((output, downbeat, beat.strength));
            }
        }
        out.sort_by(|a, b| a.0.total_cmp(&b.0));
        out.dedup_by(|a, b| (a.0 - b.0).abs() < 0.012 && a.1 == b.1);
        out
    }

    pub(super) fn import_analyzed_beats(&mut self) {
        let beats = self.audio_output_beats();
        if beats.is_empty() {
            self.notice = "音楽の拍解析がまだありません".into();
            return;
        }
        let imported = beats
            .iter()
            .map(|(time, downbeat, strength)| {
                (
                    *time,
                    if *downbeat {
                        MarkerKind::Downbeat
                    } else {
                        MarkerKind::Snare
                    },
                    strength.clamp(0.2, 2.0),
                )
            })
            .collect::<Vec<_>>();
        let count = self.model.import_beat_markers(&imported);
        self.notice = if count > 0 {
            format!("拍をマーカーへ {count} 件取り込みました")
        } else {
            "拍マーカーは取り込み済みです".into()
        };
    }

    pub(super) fn nearest_marker_time(&self, output_time: f64) -> Option<f64> {
        self.model
            .markers()
            .iter()
            .map(|marker| marker.at.seconds())
            .min_by(|a, b| {
                (*a - output_time)
                    .abs()
                    .total_cmp(&(*b - output_time).abs())
            })
    }

    pub(super) fn kill_for_selected_clip(&self) -> Option<KillCandidateRow> {
        let selected_clip = self.model.selected_clip()?;
        if let Some(row) = &self.selected_kill
            && row.clip_index == Some(selected_clip)
        {
            return Some(row.clone());
        }
        let mut rows = self
            .kill_occurrences()
            .into_iter()
            .filter(|row| row.clip_index == Some(selected_clip))
            .collect::<Vec<_>>();
        rows.sort_by(|a, b| {
            b.confidence
                .total_cmp(&a.confidence)
                .then(a.source_time.total_cmp(&b.source_time))
        });
        rows.into_iter().next()
    }

    pub(super) fn selected_kill_deviation(&self) -> Option<(f64, f64, f64)> {
        let row = self
            .kill_for_selected_clip()
            .or(self.selected_kill.clone())?;
        let (_, output) = self.refresh_kill_output(&row)?;
        let marker = self.nearest_marker_time(output)?;
        Some((output, marker, (output - marker) * 1000.0))
    }

    pub(super) fn align_selected_clip_to_nearest_beat(&mut self) {
        let Some(row) = self.kill_for_selected_clip() else {
            self.notice = "選択クリップにキル候補がありません".into();
            return;
        };
        let Some((clip_index, output)) = self.refresh_kill_output(&row) else {
            self.notice = "キル候補の出力位置を計算できません".into();
            return;
        };
        let Some(target) = self.nearest_marker_time(output) else {
            self.notice = "先に拍をマーカーへ取り込んでください".into();
            return;
        };
        match self
            .model
            .align_clip_event_to_output_time(clip_index, row.source_time, target)
        {
            Ok(result) => {
                self.selected_kill = Some(KillCandidateRow {
                    clip_index: Some(clip_index),
                    output_time: Some(result.event_output_time),
                    ..row
                });
                self.model.seek(result.event_output_time);
                self.request_preview();
                self.notice = format!(
                    "拍に合わせました・ずれ {:+.1}ms → {:+.1}ms・速度 {:.2}x",
                    result.before_deviation_ms, result.after_deviation_ms, result.speed_scale
                );
            }
            Err(e) => self.notice = format!("拍に合わせられません: {e:#}"),
        }
    }
}
