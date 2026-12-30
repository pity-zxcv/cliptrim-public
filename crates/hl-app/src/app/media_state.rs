use crate::app::*;

impl HlAppView {
    pub(in crate::app) fn media_paths_equal(&self, a: &str, b: &str) -> bool {
        let base = self.model.base_dir();
        same_path(&resolve_path(&base, a), &resolve_path(&base, b))
    }

    pub(in crate::app) fn source_index_for_path(&self, path: &str) -> Option<usize> {
        (0..self.model.source_count()).find(|index| {
            self.model
                .source_path(*index)
                .is_some_and(|source| self.media_paths_equal(source, path))
        })
    }

    pub(in crate::app) fn reset_project_bin(&mut self) {
        self.scan_generation = self.scan_generation.wrapping_add(1);
        self.scan_pending.clear();
        self.scanning = false;
        self.bin.clear();
        self.selected_bin = None;
        self.selected_kill = None;
        self.numeric_input = None;
        self.populate_bin_from_model();
    }

    pub(in crate::app) fn synchronize_bin_with_model(&mut self) {
        let selected = self.selected_bin.and_then(|index| self.bin.get(index));
        let previous = selected.map(|meta| meta.path.clone());
        self.bin.clear();
        self.populate_bin_from_model();
        self.selected_bin = previous.and_then(|path| {
            self.bin
                .iter()
                .position(|meta| same_path(&meta.path, &path))
        });
    }

    pub(in crate::app) fn populate_bin_from_model(&mut self) {
        let base = self.model.base_dir();
        for i in 0..self.model.source_count() {
            if let Some((source_path, fps, width, height, duration_seconds)) =
                self.model.source_info(i)
            {
                let path = resolve_path(&base, &source_path);
                self.push_bin_unique(SourceMeta {
                    path,
                    fps,
                    width,
                    height,
                    duration_seconds,
                });
            }
        }
    }

    pub(in crate::app) fn push_bin_unique(&mut self, meta: SourceMeta) -> usize {
        // 実体キーは登録・更新時にだけ stat し、描画では保持値を使う（監査 hl#10）。
        let path_text = meta.path.to_string_lossy().into_owned();
        self.remember_media_key(&path_text);
        if let Some(i) = self.bin.iter().position(|m| same_path(&m.path, &meta.path)) {
            return i;
        }
        self.bin.push(meta);
        self.bin.len() - 1
    }

    /// 描画用の実体キー。登録済みならキャッシュを返し、stat しない。
    /// 未登録のパスだけ従来どおり計算する（描画経路では通常起きない）。
    pub(in crate::app) fn cached_media_key(&self, path: &Path) -> String {
        // 登録時と同じ正規化を通さないとトークンが食い違う。
        let token = self.media_token(&path.to_string_lossy());
        self.media_keys
            .get(&token)
            .cloned()
            .unwrap_or_else(|| media_key_for_path(path))
    }

    pub(in crate::app) fn scan_folder(&mut self, dir: PathBuf) {
        self.scan_folders(vec![dir]);
    }

    pub(in crate::app) fn scan_folders(&mut self, dirs: Vec<PathBuf>) {
        if dirs.is_empty() {
            return;
        }
        self.scan_generation = self.scan_generation.wrapping_add(1);
        let generation = self.scan_generation;
        let project_generation = self.project_generation;
        self.scanning = true;
        self.scan_pending.clear();
        self.notice = "素材を読んでいます".into();
        let tx = self.wake_tx.clone();
        std::thread::spawn(move || {
            let scanned = dirs
                .iter()
                .map(|dir| media::scan_mp4s(dir, usize::MAX))
                .collect::<Vec<_>>();
            let (initial, paths) = scan::split_scan_page(scan::merge_scan_paths(scanned), 12);
            for path in initial {
                let result = media::probe_source(&path).map_err(|e| format!("{e:#}"));
                let _ = tx.send_blocking(WorkEvent::Probe {
                    project_generation,
                    generation: Some(generation),
                    result,
                });
            }
            let _ = tx.send_blocking(WorkEvent::ScanInventory {
                generation,
                remaining: paths,
            });
        });
    }

    pub(in crate::app) fn load_more_scanned_media(&mut self) {
        if self.scanning || self.scan_pending.is_empty() {
            return;
        }
        let generation = self.scan_generation;
        let project_generation = self.project_generation;
        let (page, rest) = scan::split_scan_page(std::mem::take(&mut self.scan_pending), 12);
        self.scan_pending = rest;
        self.scanning = true;
        self.notice = "追加の素材を読んでいます".into();
        let tx = self.wake_tx.clone();
        std::thread::spawn(move || {
            for path in page {
                let result = media::probe_source(&path).map_err(|e| format!("{e:#}"));
                let _ = tx.send_blocking(WorkEvent::Probe {
                    project_generation,
                    generation: Some(generation),
                    result,
                });
            }
            let _ = tx.send_blocking(WorkEvent::ScanBatchDone { generation });
        });
    }

    pub(in crate::app) fn probe_media_file(&mut self, path: PathBuf) {
        self.notice = "素材を読んでいます".into();
        let tx = self.wake_tx.clone();
        let project_generation = self.project_generation;
        std::thread::spawn(move || {
            let result = media::probe_source(&path).map_err(|e| format!("{e:#}"));
            let _ = tx.send_blocking(WorkEvent::Probe {
                project_generation,
                generation: None,
                result,
            });
        });
    }

    pub(in crate::app) fn media_token(&self, path: &str) -> String {
        normalized_path_text(&resolve_media_path(&self.model.base_dir(), path))
    }

    pub(in crate::app) fn remember_media_key(&mut self, path: &str) -> String {
        let resolved = resolve_media_path(&self.model.base_dir(), path);
        let token = normalized_path_text(&resolved);
        let key = media_key_for_path(&resolved);
        self.media_keys.insert(token, key.clone());
        key
    }

    pub(in crate::app) fn project_media_key(&self, path: &str) -> String {
        let token = self.media_token(path);
        self.media_keys
            .get(&token)
            .cloned()
            .unwrap_or_else(|| media_key_for_text(&self.model.base_dir(), path))
    }

    pub(in crate::app) fn request_waveform(&mut self, source_path: &str, duration_seconds: f64) {
        let key = self.remember_media_key(source_path);
        self.waveforms
            .entry(key)
            .or_insert_with(|| WaveformPeaks::new(duration_seconds));
    }

    pub(in crate::app) fn request_audio_bed(&mut self, track_path: &str) {
        let path = resolve_media_path(&self.model.base_dir(), track_path);
        let key = self.remember_media_key(track_path);
        if self.audio_beds.contains_key(&key) || self.audio_bed_pending.contains_key(&key) {
            return;
        }
        self.next_audio_bed_job = self.next_audio_bed_job.wrapping_add(1);
        let job_id = self.next_audio_bed_job;
        self.audio_bed_pending.insert(key.clone(), job_id);
        let tx = self.wake_tx.clone();
        std::thread::spawn(move || {
            let duration_seconds = media::probe_audio_duration(&path);
            let _ = tx.send_blocking(WorkEvent::AudioBed {
                key,
                job_id,
                duration_seconds,
            });
        });
    }

    pub(in crate::app) fn ensure_visible_waveform_chunks(&mut self, spans: &[(f64, f64)]) {
        let mut requests = Vec::new();
        let margin = self.model.view_len() * 0.25;
        let view_start = self.model.view_start() - margin;
        let view_end = self.model.view_start() + self.model.view_len() + margin;
        for (index, clip) in self.model.video_clips().iter().enumerate() {
            let Some((clip_start, duration)) = spans.get(index).copied() else {
                continue;
            };
            let clip_end = clip_start + duration;
            if clip_end < view_start || clip_start > view_end {
                continue;
            }
            let Some(source) = self.model.source_of(index) else {
                continue;
            };
            let local0 = (view_start - clip_start).clamp(0.0, duration);
            let local1 = (view_end - clip_start).clamp(0.0, duration);
            if local1 <= local0 {
                continue;
            }
            let source_start = clip.source_range.start.seconds();
            let st0 = source_start + clip.time_map.map_output_time(local0);
            let st1 = source_start + clip.time_map.map_output_time(local1);
            let (st0, st1) = if st0 <= st1 { (st0, st1) } else { (st1, st0) };
            let path = resolve_media_path(&self.model.base_dir(), &source.path);
            requests.push((self.project_media_key(&source.path), path, st0, st1));
        }
        for (index, track) in self.model.audio_tracks().iter().enumerate() {
            let duration = self.audio_effective_duration(index);
            let start = track.start.seconds();
            let end = start + duration;
            if end < view_start || start > view_end {
                continue;
            }
            let local0 = (view_start - start).clamp(0.0, duration);
            let local1 = (view_end - start).clamp(0.0, duration);
            if local1 <= local0 {
                continue;
            }
            let st0 = track.source_start.seconds() + local0;
            let st1 = track.source_start.seconds() + local1;
            let path = resolve_media_path(&self.model.base_dir(), &track.path);
            requests.push((self.project_media_key(&track.path), path, st0, st1));
        }
        for (key, path, start, end) in requests {
            self.request_waveform_range(&key, path, start, end);
        }
    }

    pub(in crate::app) fn request_waveform_range(
        &mut self,
        key: &str,
        path: PathBuf,
        start_seconds: f64,
        end_seconds: f64,
    ) {
        if end_seconds <= start_seconds {
            return;
        }
        let Some(waveform) = self.waveforms.get(key) else {
            return;
        };
        let first = waveform.chunk_at_time(start_seconds);
        let last = waveform.chunk_at_time((end_seconds - 1e-9).max(start_seconds));
        let priority = waveform.chunk_at_time((start_seconds + end_seconds) * 0.5);
        let missing: Vec<usize> = (first..=last)
            .filter(|chunk| !waveform.chunk_loaded(*chunk))
            .collect();
        if missing.is_empty() {
            return;
        }
        self.waveform_jobs
            .entry(key.to_string())
            .or_default()
            .queue_missing(path, priority, missing);
        self.pump_waveform_jobs(key);
    }

    pub(in crate::app) fn pump_waveform_jobs(&mut self, key: &str) {
        loop {
            if !self.waveforms.contains_key(key) {
                return;
            }
            let Some((chunk, job_id)) = self
                .waveform_jobs
                .get_mut(key)
                .and_then(WaveformJobState::begin_next)
            else {
                return;
            };
            let Some(waveform) = self.waveforms.get(key) else {
                return;
            };
            let (start, end) = waveform.chunk_time_range(chunk);
            let Some(state) = self.waveform_jobs.get(key) else {
                return;
            };
            let path = state.path();
            let key_owned = key.to_string();
            let tx = self.wake_tx.clone();
            std::thread::spawn(move || {
                let peaks = media::decode_waveform_chunk(&path, start, end);
                let _ = tx.send_blocking(WorkEvent::Waveform {
                    key: key_owned,
                    chunk,
                    job_id,
                    peaks,
                });
            });
        }
    }

    pub(in crate::app) fn analysis_key_for_text(&self, path: &str) -> String {
        // 登録・更新時に保持した実体キーを優先し、描画で stat しない（監査 hl#10）。
        let token = self.media_token(path);
        self.media_keys
            .get(&token)
            .cloned()
            .unwrap_or_else(|| media_key_for_text(&self.model.base_dir(), path))
    }

    pub(in crate::app) fn analysis_entry_for_text(&self, path: &str) -> Option<&AnalysisEntry> {
        let key = self.analysis_key_for_text(path);
        self.analysis.get(&key)
    }

    pub(in crate::app) fn audio_effective_duration(&self, track_index: usize) -> f64 {
        let Some(track) = self.model.audio_tracks().get(track_index) else {
            return 0.0;
        };
        let explicit = track.duration.map(|d| d.seconds());
        let key = self.project_media_key(&track.path);
        let file_remaining = self
            .audio_beds
            .get(&key)
            .map(|info| (info.duration_seconds - track.source_start.seconds()).max(0.0));
        match (explicit, file_remaining) {
            (Some(duration), Some(file)) => duration.min(file).max(0.1),
            (Some(duration), None) => duration.max(0.1),
            (None, Some(file)) => file.max(0.1),
            (None, None) => (self.model.timeline_duration() - track.start.seconds()).max(1.0),
        }
    }
}
