use crate::app::*;

use super::{is_kill_row_event, kill_sort_weight, summarize_kill_events};

impl HlAppView {
    /// 映像素材または音声床の解析を 1 本の worker に直列化して投げる。
    /// 実際の順序は OS の mutex 取得ではなくアプリ側の FIFO で決めるので、
    /// 選択した素材を確実に先頭へ寄せられる。
    pub(in crate::app) fn enqueue_analysis(&mut self, path: PathBuf, video: bool) {
        let key = media_key_for_path(&path);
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

    pub(in crate::app) fn prioritize_analysis_path(&mut self, path: &Path) {
        let key = media_key_for_path(path);
        if self.analysis.contains_key(&key) || self.analysis_active_key.as_deref() == Some(&key) {
            return;
        }
        if !self.analysis_queue.contains(&key) {
            self.enqueue_analysis(path.to_path_buf(), true);
        }
        self.analysis_queue.prioritize(&key);
        self.pump_analysis_queue();
    }

    pub(in crate::app) fn pump_analysis_queue(&mut self) {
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

    pub(in crate::app) fn spawn_analysis_worker(&self, job: AnalysisJob) {
        let tx = self.wake_tx.clone();
        std::thread::spawn(move || {
            let AnalysisJob { key, path, video } = job;
            let cache_dir = media_analysis::default_cache_dir();
            // 証拠画像のフォルダー名は 16 進のキャッシュキーを使う。
            // 実体キー（v1|パス|…）は縦棒・コロンを含み Windows のフォルダー名に
            // 使えず、PNG 保存が必ず失敗していた（監査 hl#9）。
            let mut options = AnalyzeOptions {
                source_type: video.then(|| "replayPov".to_string()),
                evidence_dir: None,
                ..AnalyzeOptions::highlight_video()
            };
            if video {
                options.evidence_dir = media_analysis::cache_key(&path, &options)
                    .ok()
                    .map(|hex| cache_dir.join("evidence").join(hex));
            }
            let _ = tx.send_blocking(WorkEvent::AnalysisStarted { key: key.clone() });
            // 停止通知で起こせる recv_timeout にし、解析完了時に sleep の
            // 満了を待たない（監査 hl#11）。
            let (ticker_stop_tx, ticker_stop_rx) = std::sync::mpsc::channel::<()>();
            let ticker_tx = tx.clone();
            let ticker_key = key.clone();
            let started = Instant::now();
            let ticker = std::thread::spawn(move || {
                loop {
                    match ticker_stop_rx.recv_timeout(Duration::from_secs(2)) {
                        Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                            let _ = ticker_tx.send_blocking(WorkEvent::AnalysisProgress {
                                key: ticker_key.clone(),
                                elapsed_seconds: started.elapsed().as_secs_f64(),
                                progress: f64::NAN,
                            });
                        }
                    }
                }
            });
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let progress_tx = tx.clone();
                let progress_key = key.clone();
                let progress_started = started;
                media_analysis::analyze_cached_with_progress(
                    &path,
                    &options,
                    &cache_dir,
                    Some(&move |progress| {
                        let _ = progress_tx.send_blocking(WorkEvent::AnalysisProgress {
                            key: progress_key.clone(),
                            elapsed_seconds: progress_started.elapsed().as_secs_f64(),
                            progress,
                        });
                    }),
                )
                .map(|cached: CachedAnalysis| {
                    Box::new(AnalysisSuccess {
                        document: cached.document,
                        cache_path: cached.cache_path,
                        from_cache: cached.from_cache,
                        review_store: cached.review_store,
                    })
                })
                .map_err(|e| format!("{e:#}"))
            }))
            .unwrap_or_else(|_| Err("解析 worker が途中で終了しました".to_string()));
            let _ = ticker_stop_tx.send(());
            let _ = ticker.join();
            let _ = tx.send_blocking(WorkEvent::AnalysisDone { key, result });
        });
    }

    pub(in crate::app) fn enqueue_video_analysis(&mut self, source_path: &str) {
        let path = resolve_path(&self.model.base_dir(), source_path);
        self.enqueue_analysis(path, true);
    }

    pub(in crate::app) fn enqueue_audio_analysis(&mut self, track_path: &str) {
        let path = resolve_path(&self.model.base_dir(), track_path);
        self.enqueue_analysis(path, false);
    }

    pub(in crate::app) fn source_index_for_clip(&self, clip_index: usize) -> Option<usize> {
        let source = self.model.source_of(clip_index)?;
        self.source_index_for_path(&source.path)
    }

    pub(in crate::app) fn clip_matches_source(
        &self,
        clip_index: usize,
        source_index: usize,
    ) -> bool {
        self.source_index_for_clip(clip_index) == Some(source_index)
    }

    pub(in crate::app) fn analysis_entry_for_source(
        &self,
        source_index: usize,
    ) -> Option<(&AnalysisEntry, String)> {
        let source_path = self.model.source_path(source_index)?.to_owned();
        let key = self.analysis_key_for_text(&source_path);
        self.analysis.get(&key).map(|entry| (entry, key))
    }

    pub(in crate::app) fn clip_output_for_source_event(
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

    pub(in crate::app) fn kill_rows_for_source(
        &self,
        source_index: usize,
    ) -> Vec<KillCandidateRow> {
        let Some((entry, key)) = self.analysis_entry_for_source(source_index) else {
            return Vec::new();
        };
        let events = entry
            .document
            .events
            .iter()
            .filter(|event| is_kill_row_event(event))
            .collect::<Vec<_>>();
        let lane_of = |event: &hl_analysis::AnalysisEvent| {
            event.details.get("lane").and_then(|value| value.as_i64())
        };
        let mut rows = Vec::new();
        for summary in summarize_kill_events(&events) {
            let representative = summary.representative;
            let stable_key = hl_analysis::kill_candidate_key(
                &representative.kind,
                lane_of(representative),
                representative.time,
            );
            let display_time = entry
                .review_store
                .meta_for_keyed(
                    &stable_key,
                    representative.time,
                    &representative.kind,
                    false,
                )
                .map(|meta| meta.effective_time())
                .unwrap_or(representative.time);
            let occurrence = self.clip_output_for_source_event(source_index, display_time);
            let status = summary
                .events
                .iter()
                .map(|event| {
                    let event_key =
                        hl_analysis::kill_candidate_key(&event.kind, lane_of(event), event.time);
                    entry
                        .review_store
                        .status_for_keyed(&event_key, event.time, &event.kind, false)
                })
                .find(|status| *status != KillReviewStatus::Unreviewed)
                .unwrap_or_else(|| {
                    entry.review_store.status_for_keyed(
                        &stable_key,
                        representative.time,
                        &representative.kind,
                        false,
                    )
                });
            rows.push(KillCandidateRow {
                source_index,
                source_key: key.clone(),
                stable_key,
                source_time: display_time,
                identity_time: representative.time,
                kind: representative.kind.clone(),
                confidence: representative.confidence,
                sort_weight: kill_sort_weight(&summary),
                own: summary.own,
                cluster_size: summary.cluster_size,
                clip_index: occurrence.map(|(clip, _)| clip),
                output_time: occurrence.map(|(_, output)| output),
                status,
                manual: false,
                evidence_path: summary
                    .events
                    .iter()
                    .find_map(|event| event.evidence_frame_path.clone()),
                contact_strip_path: summary.events.iter().find_map(|event| {
                    event
                        .details
                        .get("contactStripPath")
                        .and_then(|value| value.as_str())
                        .map(str::to_string)
                }),
            });
        }
        for manual in entry.review_store.manual_candidates() {
            if rows.iter().any(|row| {
                (row.source_time - manual.effective_time()).abs()
                    <= KILL_REVIEW_TIME_TOLERANCE_SECONDS
            }) {
                continue;
            }
            let display_time = manual.effective_time();
            let occurrence = self.clip_output_for_source_event(source_index, display_time);
            rows.push(KillCandidateRow {
                source_index,
                source_key: key.clone(),
                stable_key: hl_analysis::kill_candidate_key(&manual.kind, None, manual.time),
                source_time: display_time,
                identity_time: manual.time,
                kind: manual.kind.clone(),
                confidence: 1.0,
                sort_weight: 2.0,
                own: true,
                cluster_size: 1,
                clip_index: occurrence.map(|(clip, _)| clip),
                output_time: occurrence.map(|(_, output)| output),
                status: manual.status,
                manual: true,
                evidence_path: None,
                contact_strip_path: None,
            });
        }
        rows.sort_by(|a, b| {
            b.sort_weight
                .total_cmp(&a.sort_weight)
                .then(a.source_time.total_cmp(&b.source_time))
        });
        rows
    }

    pub(in crate::app) fn filtered_kill_rows(
        &self,
        rows: &[KillCandidateRow],
    ) -> Vec<KillCandidateRow> {
        rows.iter()
            .filter(|row| match self.kill_filter {
                KillCandidateFilter::All => true,
                KillCandidateFilter::OwnOnly => row.manual || row.own,
                KillCandidateFilter::Unreviewed => row.status == KillReviewStatus::Unreviewed,
            })
            .cloned()
            .collect()
    }

    pub(in crate::app) fn kill_occurrences(&self) -> Vec<KillCandidateRow> {
        let mut out = Vec::new();
        for source_index in 0..self.model.source_count() {
            out.extend(
                self.kill_rows_for_source(source_index)
                    .into_iter()
                    .filter(|row| row.clip_index.is_some() && row.output_time.is_some()),
            );
        }
        out.sort_by(|a, b| {
            a.output_time
                .unwrap_or(f64::INFINITY)
                .total_cmp(&b.output_time.unwrap_or(f64::INFINITY))
        });
        out
    }

    pub(in crate::app) fn seek_adjacent_kill(&mut self, forward: bool) {
        let now = self.model.playhead();
        let epsilon = 0.001;
        let rows = self.kill_occurrences();
        let target = if forward {
            rows.iter()
                .find(|row| row.output_time.is_some_and(|time| time > now + epsilon))
                .or_else(|| rows.first())
        } else {
            rows.iter()
                .rev()
                .find(|row| row.output_time.is_some_and(|time| time < now - epsilon))
                .or_else(|| rows.last())
        }
        .cloned();
        if let Some(row) = target
            && let Some(time) = row.output_time
        {
            if self.playing {
                self.stop_playback();
            }
            self.model.seek(time);
            self.selected_kill = Some(row);
            self.request_preview();
        }
    }

    pub(in crate::app) fn current_analysis_source_index(&self) -> Option<usize> {
        if let Some(bin) = self.selected_bin.and_then(|i| self.bin.get(i))
            && let Some(source) = self.source_index_for_path(&bin.path.to_string_lossy())
        {
            return Some(source);
        }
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
        (self.model.source_count() > 0).then_some(0)
    }

    pub(in crate::app) fn analyze_current_source(&mut self) {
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

    pub(in crate::app) fn refresh_kill_output(
        &self,
        row: &KillCandidateRow,
    ) -> Option<(usize, f64)> {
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

    fn record_kill_label_for_row(
        &self,
        row: &KillCandidateRow,
        action: hl_analysis::KillLabelAction,
    ) {
        let Some(media_text) = self.model.source_path(row.source_index) else {
            return;
        };
        let media = resolve_path(&self.model.base_dir(), media_text);
        if !media.exists() {
            return;
        }
        let event = hl_analysis::KillLabelCandidate {
            time: row.source_time,
            kind: if row.own || row.manual {
                "ownKill"
            } else {
                "otherKill"
            }
            .to_string(),
            action,
            source_time: Some(row.identity_time),
            source_kind: Some(row.kind.clone()),
            confidence: row.confidence,
            manual: row.manual,
            certainty: String::new(),
            note: String::new(),
        };
        // fail-open: ラベル保存に失敗しても確認操作や編集は止めない。
        let _ = hl_analysis::record_kill_label(&media_analysis::default_cache_dir(), &media, event);
    }

    fn persist_kill_review_key(&self, source_key: &str) -> Result<(), String> {
        let entry = self
            .analysis
            .get(source_key)
            .ok_or_else(|| "解析結果がありません".to_string())?;
        if entry.cache_path.as_os_str().is_empty() {
            return Ok(());
        }
        media_analysis::save_kill_review(&entry.cache_path, &entry.review_store)
            .map_err(|error| format!("{error:#}"))
    }

    fn set_kill_status_for_row(
        &mut self,
        row: &KillCandidateRow,
        status: KillReviewStatus,
    ) -> Result<(), String> {
        {
            let Some(entry) = self.analysis.get_mut(&row.source_key) else {
                return Err("解析結果がありません".to_string());
            };
            entry.review_store.set_status_keyed(
                &row.stable_key,
                row.identity_time,
                &row.kind,
                row.manual,
                status,
            );
        }
        self.persist_kill_review_key(&row.source_key)?;
        match status {
            KillReviewStatus::Confirmed => {
                self.record_kill_label_for_row(row, hl_analysis::KillLabelAction::Confirmed)
            }
            KillReviewStatus::Rejected => {
                self.record_kill_label_for_row(row, hl_analysis::KillLabelAction::Rejected)
            }
            _ => {}
        }
        if let Some(selected) = &mut self.selected_kill
            && selected.source_index == row.source_index
            && selected.kind == row.kind
            && (selected.source_time - row.source_time).abs() <= KILL_REVIEW_TIME_TOLERANCE_SECONDS
        {
            selected.status = status;
        }
        Ok(())
    }

    pub(in crate::app) fn set_selected_kill_status(&mut self, status: KillReviewStatus) {
        self.validate_kill_selection();
        let Some(row) = self.selected_kill.clone() else {
            self.notice = "キル候補を選んでください".into();
            return;
        };
        match self.set_kill_status_for_row(&row, status) {
            Ok(()) => {
                self.notice = format!("キル候補を{}にしました", status.label());
            }
            Err(error) => {
                self.notice = format!("候補の状態を保存できません・{error}");
            }
        }
    }

    fn mark_kill_confirmed(&mut self, row: &KillCandidateRow) {
        if let Err(error) = self.set_kill_status_for_row(row, KillReviewStatus::Confirmed) {
            self.notice = format!("候補の状態を保存できません・{error}");
        }
    }

    /// 選択候補の表示・編集時刻だけを補正する。検出時刻は同一性キーとして残す。
    pub(in crate::app) fn correct_selected_kill_time(&mut self, delta_seconds: f64) {
        self.validate_kill_selection();
        let Some(row) = self.selected_kill.clone() else {
            self.notice = "キル候補を選んでください".into();
            return;
        };
        let corrected = (row.source_time + delta_seconds).max(0.0);
        {
            let Some(entry) = self.analysis.get_mut(&row.source_key) else {
                self.notice = "解析結果がありません".into();
                return;
            };
            entry.review_store.correct_time_keyed(
                &row.stable_key,
                row.identity_time,
                &row.kind,
                row.manual,
                corrected,
            );
        }
        if let Err(error) = self.persist_kill_review_key(&row.source_key) {
            self.notice = format!("候補の時刻を保存できません・{error}");
        }
        let occurrence = self.clip_output_for_source_event(row.source_index, corrected);
        let corrected_row = KillCandidateRow {
            source_time: corrected,
            clip_index: occurrence.map(|(clip, _)| clip).or(row.clip_index),
            output_time: occurrence.map(|(_, output)| output),
            ..row
        };
        self.record_kill_label_for_row(&corrected_row, hl_analysis::KillLabelAction::Corrected);
        self.selected_kill = Some(corrected_row);
        self.notice = format!("候補時刻を {corrected:.3}s に修正しました");
    }

    /// 選択中のキル候補が、今表示している素材のものか確かめる。
    /// 素材が切り替わっていたら選択を解除する（監査 hl#2。解除しないままだと
    /// 「却下」などが前の素材の確認メタに書き込まれる）。
    /// 実体キーで照合するので、素材の並べ替えや差し替えでも誤適用しない。
    pub(in crate::app) fn validate_kill_selection(&mut self) {
        let valid = match &self.selected_kill {
            None => return,
            Some(row) => self
                .current_analysis_source_index()
                .filter(|index| *index == row.source_index)
                .and_then(|index| self.model.source_path(index))
                .is_some_and(|text| self.analysis_key_for_text(text) == row.source_key),
        };
        if !valid {
            self.selected_kill = None;
        }
    }

    pub(in crate::app) fn select_kill_candidate(&mut self, row: KillCandidateRow) {
        if let Some(clip) = row.clip_index {
            self.model.set_selected_clip(Some(clip));
            if let Some(output) = row.output_time {
                self.model.seek(output);
            }
        }
        self.selected_kill = Some(row);
    }

    pub(in crate::app) fn start_kill_audition(&mut self) {
        self.validate_kill_selection();
        let Some(row) = self.selected_kill.clone() else {
            self.notice = "キル候補を選んでください".into();
            return;
        };
        let cache_path = self
            .analysis
            .get(&row.source_key)
            .map(|entry| media_analysis::cache_path_text(&entry.cache_path))
            .filter(|path| !path.is_empty());
        let prepared = if let Some(clip_index) = row.clip_index {
            self.model
                .audition_editlist_for_placed_event(
                    clip_index,
                    row.source_time,
                    self.kill_pad_before,
                    self.kill_pad_after,
                )
                .ok_or_else(|| "候補を含むクリップがありません".to_string())
        } else {
            self.model
                .audition_editlist_for_event(
                    row.source_index,
                    row.source_time,
                    self.kill_pad_before,
                    self.kill_pad_after,
                    cache_path.as_deref(),
                )
                .map_err(|error| format!("{error:#}"))
        };
        let (edit, start, end) = match prepared {
            Ok(value) => value,
            Err(error) => {
                self.notice = format!("試聴を準備できません・{error}");
                return;
            }
        };
        let edit_json = match serde_json::to_string_pretty(&edit) {
            Ok(json) => json,
            Err(error) => {
                self.notice = format!("試聴を準備できません・{error}");
                return;
            }
        };
        self.stop_playback();
        let audition = if row.clip_index.is_some() {
            // 配置済みクリップでは時間伸縮があり得るため、手動追加には使わない。
            PlaybackAudition {
                source_key: row.source_key.clone(),
                source_time: row.source_time,
                output_start: start,
                output_end: end,
                source_start: row.source_time,
                source_end: row.source_time,
            }
        } else {
            PlaybackAudition {
                source_key: row.source_key.clone(),
                source_time: row.source_time,
                output_start: start,
                output_end: end,
                source_start: (row.source_time - self.kill_pad_before).max(0.0),
                source_end: row.source_time + self.kill_pad_after,
            }
        };
        self.start_playback_session(edit_json, start, Some((start, end)), Some(audition));
        self.notice = format!(
            "候補をループ試聴しています・前 {:.1}s・後 {:.1}s",
            self.kill_pad_before, self.kill_pad_after
        );
    }

    pub(in crate::app) fn toggle_kill_audition(&mut self) {
        if self.playing && self.playback_audition.is_some() {
            self.stop_playback();
            self.request_preview();
            return;
        }
        self.start_kill_audition();
    }

    fn source_index_for_analysis_key(&self, source_key: &str) -> Option<usize> {
        (0..self.model.source_count()).find(|source_index| {
            self.analysis_entry_for_source(*source_index)
                .is_some_and(|(_, key)| key == source_key)
        })
    }

    fn add_manual_kill_for_source(
        &mut self,
        source_index: usize,
        source_key: String,
        source_time: f64,
        clip_index: Option<usize>,
        output_time: Option<f64>,
    ) {
        if !source_time.is_finite() || source_time < 0.0 {
            self.notice = "手動キルの時刻を決められません".into();
            return;
        }
        if let Some(row) = self
            .kill_rows_for_source(source_index)
            .into_iter()
            .filter(|row| {
                (row.source_time - source_time).abs() <= KILL_REVIEW_TIME_TOLERANCE_SECONDS
            })
            .min_by(|a, b| {
                (a.source_time - source_time)
                    .abs()
                    .total_cmp(&(b.source_time - source_time).abs())
            })
        {
            self.select_kill_candidate(row);
            self.notice = "近いキル候補を選びました".into();
            return;
        }
        let added = {
            let Some(entry) = self.analysis.get_mut(&source_key) else {
                self.notice = "解析結果がありません".into();
                return;
            };
            entry.review_store.upsert_manual(source_time)
        };
        if !added {
            self.notice = "同じ手動候補は既にあります".into();
            return;
        }
        if let Err(error) = self.persist_kill_review_key(&source_key) {
            // fail-open: sidecar を書けなくても編集操作は止めない。
            self.notice = format!("候補の状態を保存できません・{error}");
        }
        let label_row = KillCandidateRow {
            source_index,
            source_key: source_key.clone(),
            stable_key: hl_analysis::kill_candidate_key(MANUAL_KILL_KIND, None, source_time),
            source_time,
            identity_time: source_time,
            kind: MANUAL_KILL_KIND.into(),
            confidence: 1.0,
            sort_weight: 2.0,
            own: true,
            cluster_size: 1,
            clip_index,
            output_time,
            status: KillReviewStatus::Unreviewed,
            manual: true,
            evidence_path: None,
            contact_strip_path: None,
        };
        self.record_kill_label_for_row(&label_row, hl_analysis::KillLabelAction::Manual);
        let row = label_row;
        self.select_kill_candidate(row);
        self.notice = "手動のキル候補を足しました・内容を確認してください".into();
    }

    /// K キー 1 つで、タイムライン上の再生位置か、素材/候補試聴中の再生位置に
    /// 手動キルを足す。足した直後は未確認候補として選択し、人の確認を残す。
    pub(in crate::app) fn add_manual_kill_at_playhead(&mut self) {
        if let Some(audition) = self.playback_audition.clone()
            && let Some(output) = self.playback_output_position
            && let Some(source_time) = audition.source_time_at_output(output)
            && let Some(source_index) = self.source_index_for_analysis_key(&audition.source_key)
        {
            self.add_manual_kill_for_source(
                source_index,
                audition.source_key,
                source_time,
                None,
                None,
            );
            return;
        }
        let Some((clip_index, source_index, source_time)) =
            self.model.output_time_to_source(self.model.playhead())
        else {
            self.notice = "再生位置がクリップにありません・素材試聴中にも K で足せます".into();
            return;
        };
        let Some((_, key)) = self.analysis_entry_for_source(source_index) else {
            self.notice = "先に素材を解析してください".into();
            return;
        };
        let output = self.model.source_time_to_output(clip_index, source_time);
        self.add_manual_kill_for_source(source_index, key, source_time, Some(clip_index), output);
    }

    /// 選択した素材全体を一時クリップとして試聴する。試聴中の K で
    /// まだタイムラインへ置いていない素材にも手動キルを足せる。
    pub(in crate::app) fn start_source_audition(&mut self) {
        if self.playing && self.playback_audition.is_some() {
            self.stop_playback();
            self.request_preview();
            return;
        }
        let Some(source_index) = self.current_analysis_source_index() else {
            self.notice = "試聴する素材を選んでください".into();
            return;
        };
        let Some((_, key)) = self.analysis_entry_for_source(source_index) else {
            self.notice = "先に素材を解析してください".into();
            return;
        };
        let base_edit = self.model.editlist();
        let Some(source) = base_edit.sources.get(source_index) else {
            self.notice = "素材がありません".into();
            return;
        };
        let duration = source.duration.seconds();
        if duration <= 0.1 {
            self.notice = "素材の長さを読めません".into();
            return;
        }
        let source_id = source.id.clone();
        let mut edit = self.model.editlist();
        edit.project.audio_policy = AudioPolicy::Keep;
        if let Err(error) = hl_editlist::create_clip_for_event(
            &mut edit, &source_id, 0.0, 0.0, duration, None, false,
        ) {
            self.notice = format!("素材試聴を準備できません・{error}");
            return;
        }
        let output_start = hl_editlist::timeline_duration(&self.model.editlist());
        let output_end = hl_editlist::timeline_duration(&edit);
        let edit_json = match serde_json::to_string_pretty(&edit) {
            Ok(json) => json,
            Err(error) => {
                self.notice = format!("素材試聴を準備できません・{error}");
                return;
            }
        };
        self.stop_playback();
        self.start_playback_session(
            edit_json,
            output_start,
            None,
            Some(PlaybackAudition {
                source_key: key,
                source_time: 0.0,
                output_start,
                output_end,
                source_start: 0.0,
                source_end: duration,
            }),
        );
        self.notice = "素材を試聴しています・K で手動キルを足せます".into();
    }

    pub(in crate::app) fn selected_kill_cluster(&self) -> Vec<KillCandidateRow> {
        let Some(selected) = &self.selected_kill else {
            return Vec::new();
        };
        if selected.status == KillReviewStatus::Rejected {
            return Vec::new();
        }
        let mut rows = self
            .kill_rows_for_source(selected.source_index)
            .into_iter()
            .filter(|row| row.status != KillReviewStatus::Rejected)
            .collect::<Vec<_>>();
        rows.sort_by(|a, b| a.source_time.total_cmp(&b.source_time));
        let times = rows.iter().map(|row| row.source_time).collect::<Vec<_>>();
        let Some((first, last)) =
            contiguous_cluster(&times, selected.source_time, KILL_CLUSTER_GAP_SECONDS)
        else {
            return Vec::new();
        };
        rows[first..=last].to_vec()
    }

    pub(in crate::app) fn create_clip_from_selected_kill_group(&mut self) {
        self.validate_kill_selection();
        let Some(selected) = self.selected_kill.clone() else {
            self.notice = "キル候補を選んでください".into();
            return;
        };
        let rows = self.selected_kill_cluster();
        if rows.len() < 2 {
            self.notice = "近いキル候補がありません".into();
            return;
        }
        let first = rows.first().expect("cluster first").source_time;
        let last = rows.last().expect("cluster last").source_time;
        let cache_path = self
            .analysis
            .get(&selected.source_key)
            .map(|entry| media_analysis::cache_path_text(&entry.cache_path))
            .filter(|path| !path.is_empty());
        match self.model.create_clip_from_event_span(
            selected.source_index,
            first,
            last,
            self.kill_pad_before,
            self.kill_pad_after,
            cache_path.as_deref(),
        ) {
            Ok(clip_index) => {
                self.stop_playback();
                {
                    if let Some(entry) = self.analysis.get_mut(&selected.source_key) {
                        for row in &rows {
                            entry.review_store.set_status_keyed(
                                &row.stable_key,
                                row.identity_time,
                                &row.kind,
                                row.manual,
                                KillReviewStatus::Confirmed,
                            );
                        }
                    }
                }
                if let Err(error) = self.persist_kill_review_key(&selected.source_key) {
                    self.notice = format!("候補の状態を保存できません・{error}");
                }
                for row in &rows {
                    self.record_kill_label_for_row(row, hl_analysis::KillLabelAction::Confirmed);
                }
                let output = self
                    .model
                    .source_time_to_output(clip_index, selected.source_time);
                self.selected_kill = Some(KillCandidateRow {
                    clip_index: Some(clip_index),
                    output_time: output,
                    status: KillReviewStatus::Confirmed,
                    ..selected
                });
                if let Some(output) = output {
                    self.model.seek(output);
                }
                self.model.set_selected_clip(Some(clip_index));
                self.request_preview();
                self.notice = format!("近いキル {} 件を 1 区間にしました", rows.len());
            }
            Err(error) => self.notice = format!("クリップを作れません: {error:#}"),
        }
    }

    pub(in crate::app) fn create_clip_from_selected_kill(&mut self) {
        let Some(row) = self.selected_kill.clone() else {
            self.notice = "キル候補を選んでください".into();
            return;
        };
        let cache_path = self
            .analysis
            .get(&row.source_key)
            .map(|entry| media_analysis::cache_path_text(&entry.cache_path))
            .filter(|path| !path.is_empty());
        match self.model.create_clip_from_event(
            row.source_index,
            row.source_time,
            self.kill_pad_before,
            self.kill_pad_after,
            cache_path.as_deref(),
        ) {
            Ok(clip_index) => {
                self.stop_playback();
                self.mark_kill_confirmed(&row);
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

    pub(in crate::app) fn place_impact_for_selected_kill(&mut self) {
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
            self.stop_playback();
            self.mark_kill_confirmed(&row);
            self.model.set_selected_clip(Some(clip_index));
            self.selected_impact = Some((clip_index, effect_index));
            self.model.seek(output);
            self.request_preview();
            self.notice = "キル候補へ impact を置きました".into();
        } else {
            self.notice = "impact を置けません".into();
        }
    }

    pub(in crate::app) fn audio_output_beats(&self) -> Vec<(f64, bool, f64)> {
        let mut out = Vec::new();
        for track in self.model.audio_tracks() {
            if let Some(audio) = self
                .analysis_entry_for_text(&track.path)
                .and_then(|entry| entry.document.audio.as_ref())
            {
                out.extend(hl_analysis::audio_track_output_beats(
                    track,
                    audio,
                    self.model.timeline_duration(),
                ));
            }
        }
        out.sort_by(|a, b| a.0.total_cmp(&b.0));
        out.dedup_by(|a, b| (a.0 - b.0).abs() < 0.012 && a.1 == b.1);
        out
    }

    pub(in crate::app) fn import_analyzed_beats(&mut self) {
        let imported = self
            .model
            .audio_tracks()
            .iter()
            .filter_map(|track| {
                let audio = self
                    .analysis_entry_for_text(&track.path)?
                    .document
                    .audio
                    .as_ref()?;
                Some(hl_analysis::audio_track_marker_beats(
                    track,
                    audio,
                    self.model.timeline_duration(),
                ))
            })
            .flatten()
            .collect::<Vec<_>>();
        if imported.is_empty() {
            self.notice = "音楽の拍解析がまだありません".into();
            return;
        }
        let count = self.model.import_beat_markers(&imported);
        self.notice = if count > 0 {
            format!("拍をマーカーへ {count} 件取り込みました")
        } else {
            "拍マーカーは取り込み済みです".into()
        };
    }

    pub(in crate::app) fn nearest_marker_time(&self, output_time: f64) -> Option<f64> {
        self.model.nearest_marker_time(output_time)
    }

    pub(in crate::app) fn beat_anchor_for_clip(
        &self,
        clip_index: usize,
        rows: &[KillCandidateRow],
    ) -> Option<KillCandidateRow> {
        let clip = self.model.video_clips().get(clip_index)?;
        let start = clip.source_range.start.seconds();
        let end = clip.source_range.end_seconds();
        let matches = |row: &KillCandidateRow| {
            row.status != KillReviewStatus::Rejected
                && self.clip_matches_source(clip_index, row.source_index)
                && start < row.source_time
                && row.source_time < end
        };
        let resolve = |row: &KillCandidateRow| KillCandidateRow {
            clip_index: Some(clip_index),
            output_time: self
                .model
                .source_time_to_output(clip_index, row.source_time),
            ..row.clone()
        };
        if let Some(row) = self.selected_kill.as_ref()
            && row.clip_index == Some(clip_index)
            && matches(row)
        {
            return Some(resolve(row));
        }
        rows.iter()
            .filter(|row| matches(row))
            .max_by(|a, b| {
                (a.status == KillReviewStatus::Confirmed)
                    .cmp(&(b.status == KillReviewStatus::Confirmed))
                    .then(a.sort_weight.total_cmp(&b.sort_weight))
                    .then(b.source_time.total_cmp(&a.source_time))
            })
            .map(resolve)
    }

    pub(in crate::app) fn kill_for_selected_clip(&self) -> Option<KillCandidateRow> {
        let clip_index = self.model.selected_clip()?;
        let source_index = self.source_index_for_clip(clip_index)?;
        self.beat_anchor_for_clip(clip_index, &self.kill_rows_for_source(source_index))
    }

    pub(in crate::app) fn selected_kill_deviation(&self) -> Option<(f64, f64, f64)> {
        let output = self.kill_for_selected_clip()?.output_time?;
        let marker = self.nearest_marker_time(output)?;
        Some((output, marker, (output - marker) * 1000.0))
    }

    pub(in crate::app) fn align_selected_clip_to_nearest_beat(&mut self) {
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
                    "拍に合わせました・ずれ {:+.1}ms → 0.0ms・速度 {:.2}x",
                    result.before_deviation_ms, result.speed_scale
                );
            }
            Err(e) => self.notice = format!("拍に合わせられません: {e:#}"),
        }
    }
    pub(in crate::app) fn align_all_placed_kills_to_nearest_beats(&mut self) {
        let rows = self.kill_occurrences();
        let events = (0..self.model.video_clips().len())
            .filter_map(|index| {
                let row = self.beat_anchor_for_clip(index, &rows)?;
                Some((index, row.source_time))
            })
            .collect::<Vec<_>>();
        match self.model.align_clip_events_to_nearest_markers(&events) {
            Ok(reports) => {
                let worst = reports
                    .iter()
                    .map(|report| report.after_deviation_ms.abs())
                    .fold(0.0_f64, f64::max);
                if let Some(anchor) = self.kill_for_selected_clip()
                    && let Some(output) = anchor.output_time
                {
                    self.model.seek(output);
                }
                self.request_preview();
                self.notice = format!(
                    "{} クリップを拍に合わせました・最大ずれ {:.1}ms",
                    reports.len(),
                    worst
                );
            }
            Err(e) => self.notice = format!("一括で拍に合わせられません: {e:#}"),
        }
    }

    pub(in crate::app) fn apply_highlight_style(&mut self, style_index: usize) {
        let Some(style) = self.style_library.styles.get(style_index).cloned() else {
            return;
        };
        let result = if let Some(row) = self
            .selected_kill
            .clone()
            .or_else(|| self.kill_for_selected_clip())
        {
            let placed_clip = row
                .clip_index
                .filter(|clip_index| {
                    self.clip_matches_source(*clip_index, row.source_index)
                        && self
                            .model
                            .source_time_to_output(*clip_index, row.source_time)
                            .is_some()
                })
                .or_else(|| {
                    self.refresh_kill_output(&row)
                        .map(|(clip_index, _)| clip_index)
                });
            if let Some(clip_index) = placed_clip {
                self.model.apply_style_to_clip(
                    &style,
                    clip_index,
                    row.source_time,
                    self.style_grade,
                )
            } else if let Some((source_id, _, _, _, _)) = self.model.source_info(row.source_index) {
                self.model.apply_style(
                    &style,
                    hl_editlist::StyleTarget::Kill {
                        source_id,
                        source_time: row.source_time,
                        pre_seconds: self.kill_pad_before,
                        post_seconds: self.kill_pad_after,
                        grade: self.style_grade,
                        create_if_missing: true,
                    },
                )
            } else {
                Err(anyhow::anyhow!("キル候補の素材を特定できません"))
            }
        } else if let Some(clip_index) = self.model.selected_clip() {
            let Some(clip) = self.model.video_clips().get(clip_index) else {
                return;
            };
            let anchor =
                clip.source_range.start.seconds() + clip.source_range.duration.seconds() * 0.5;
            self.model
                .apply_style_to_clip(&style, clip_index, anchor, self.style_grade)
        } else {
            self.notice = "先にクリップかキル候補を選んでください".into();
            return;
        };
        match result {
            Ok(application) => {
                let event_output_time = self.model.clip_start_time(application.clip_index)
                    + application.event_output_time;
                self.model.seek(event_output_time);
                self.selected_impact = Some((application.clip_index, application.effect_index));
                if let Some(row) = self.selected_kill.clone() {
                    self.selected_kill = Some(KillCandidateRow {
                        clip_index: Some(application.clip_index),
                        output_time: Some(event_output_time),
                        ..row
                    });
                }
                self.request_preview();
                self.notice = format!(
                    "型を当てました・{}・密度 {:.1}/10秒",
                    style.name, application.density.effects_per_10_seconds
                );
            }
            Err(e) => self.notice = format!("型を当てられません: {e:#}"),
        }
    }
}
