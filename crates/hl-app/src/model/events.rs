use super::*;

impl EditorModel {
    /// 出力時刻を含むクリップと、その位置に対応するソース時刻を返す。
    /// 手動のキル候補を、再生中に見た場面から同じ候補経路へ足すために使う。
    pub fn output_time_to_source(&self, output_time: f64) -> Option<(usize, usize, f64)> {
        let (clip_index, _, local_output, _) = self.clip_at_time(output_time)?;
        let clip = self.video_clips().get(clip_index)?;
        let consumed = clip.time_map.map_output_time(local_output);
        let source_time = clip.source_range.start.seconds() + consumed;
        let source_index = self
            .edit
            .sources
            .iter()
            .position(|source| source.id == clip.source_id)?;
        Some((clip_index, source_index, source_time))
    }

    /// ソース時刻がこのクリップ内で出力タイムラインのどこへ出るかを返す。
    /// timeMap は output -> source 消費量なので、ここでは逆写像を使う。
    pub fn source_time_to_output(&self, clip_index: usize, source_time: f64) -> Option<f64> {
        let clip = self.video_clips().get(clip_index)?;
        let rel = source_time - clip.source_range.start.seconds();
        if rel < -1e-7 || rel > clip.source_range.duration.seconds() + 1e-7 {
            return None;
        }
        let local_output = clip.time_map.invert(rel.max(0.0));
        Some(self.clip_start_time(clip_index) + local_output)
    }

    /// キル候補などのソース時刻を中心に、前後の余白付きクリップを末尾へ作る。
    /// 端では素材範囲へクランプする（前 3 秒・後 2 秒は呼び出し側の既定）。
    pub fn create_clip_from_event(
        &mut self,
        source_index: usize,
        event_time: f64,
        pre_seconds: f64,
        post_seconds: f64,
        analysis_path: Option<&str>,
    ) -> Result<usize> {
        let Some(source) = self.edit.sources.get(source_index).cloned() else {
            bail!("素材がありません");
        };
        let source_duration = source.duration.seconds();
        if source_duration <= 0.0 || !(0.0..=source_duration).contains(&event_time) {
            bail!("イベント時刻が素材の範囲外です");
        }
        let start = (event_time - pre_seconds.max(0.0)).clamp(0.0, event_time);
        let end = (event_time + post_seconds.max(0.0)).clamp(event_time, source_duration);
        let duration = end - start;
        if duration < 0.1 {
            bail!("素材端ではクリップを作れません");
        }
        let index = self.add_clip_from_source(source_index, start, Some(duration))?;
        if let Some(path) = analysis_path.filter(|p| !p.trim().is_empty()) {
            self.video_clips_mut()[index].analysis_ref = Some(AnalysisRef {
                path: path.replace('\\', "/"),
            });
        }
        Ok(index)
    }

    /// 近接した複数イベントをまたぐ 1 本のクリップを末尾へ作る。
    /// 先頭イベントの前余白から末尾イベントの後余白までを素材範囲へクランプして含める。
    pub fn create_clip_from_event_span(
        &mut self,
        source_index: usize,
        first_event_time: f64,
        last_event_time: f64,
        pre_seconds: f64,
        post_seconds: f64,
        analysis_path: Option<&str>,
    ) -> Result<usize> {
        let first = first_event_time.min(last_event_time);
        let last = first_event_time.max(last_event_time);
        let Some(source) = self.edit.sources.get(source_index).cloned() else {
            bail!("素材がありません");
        };
        let source_duration = source.duration.seconds();
        if source_duration <= 0.0
            || !(0.0..=source_duration).contains(&first)
            || !(0.0..=source_duration).contains(&last)
        {
            bail!("イベント時刻が素材の範囲外です");
        }
        let start = (first - pre_seconds.max(0.0)).clamp(0.0, first);
        let end = (last + post_seconds.max(0.0)).clamp(last, source_duration);
        let duration = end - start;
        if duration < 0.1 {
            bail!("素材端ではクリップを作れません");
        }
        let index = self.add_clip_from_source(source_index, start, Some(duration))?;
        if let Some(path) = analysis_path.filter(|p| !p.trim().is_empty()) {
            self.video_clips_mut()[index].analysis_ref = Some(AnalysisRef {
                path: path.replace('\\', "/"),
            });
        }
        Ok(index)
    }

    /// 追加前のキル候補を試聴するための一時 EditList を作る。
    /// 実際に `create_clip_from_event` したときと同じ末尾位置へ仮のクリップを足し、
    /// 素材音声を確認できるよう複製側だけ audioPolicy を Keep にする。
    pub fn audition_editlist_for_event(
        &self,
        source_index: usize,
        event_time: f64,
        pre_seconds: f64,
        post_seconds: f64,
        analysis_path: Option<&str>,
    ) -> Result<(EditList, f64, f64)> {
        let Some(source) = self.edit.sources.get(source_index).cloned() else {
            bail!("素材がありません");
        };
        let source_duration = source.duration.seconds();
        if source_duration <= 0.0 || !(0.0..=source_duration).contains(&event_time) {
            bail!("イベント時刻が素材の範囲外です");
        }
        let start = (event_time - pre_seconds.max(0.0)).clamp(0.0, event_time);
        let end = (event_time + post_seconds.max(0.0)).clamp(event_time, source_duration);
        let duration = end - start;
        if duration < 0.1 {
            bail!("素材端では試聴できません");
        }
        let mut edit = self.edit.clone();
        edit.project.audio_policy = AudioPolicy::Keep;
        edit.tracks[0].clips.push(Clip {
            id: "audition-kill".into(),
            source_id: source.id,
            source_range: TimeRange {
                start: rational(start),
                duration: rational(duration),
            },
            time_map: TimeMap::constant(1.0),
            frame_synthesis: FrameSynthesis::Blend2,
            effects: Vec::new(),
            interpolate: None,
            lut: None,
            analysis_ref: analysis_path
                .filter(|path| !path.trim().is_empty())
                .map(|path| AnalysisRef {
                    path: path.replace('\\', "/"),
                }),
        });
        let output_start = self.timeline_duration();
        let output_end = output_start + duration;
        Ok((edit, output_start, output_end))
    }

    /// 既にクリップへ配置済みの候補を、現在の編集内容込みでループ試聴するための
    /// EditList と出力範囲を返す。時間伸縮済みのクリップでは出力時間の前後パッドになる。
    pub fn audition_editlist_for_placed_event(
        &self,
        clip_index: usize,
        source_time: f64,
        pre_seconds: f64,
        post_seconds: f64,
    ) -> Option<(EditList, f64, f64)> {
        let output = self.source_time_to_output(clip_index, source_time)?;
        let (clip_start, duration) = self.clip_span(clip_index)?;
        let clip_end = clip_start + duration;
        let start = (output - pre_seconds.max(0.0)).clamp(clip_start, output);
        let end = (output + post_seconds.max(0.0)).clamp(output, clip_end);
        if end - start < 1.0 / self.output_fps() {
            return None;
        }
        let mut edit = self.edit.clone();
        edit.project.audio_policy = AudioPolicy::Keep;
        Some((edit, start, end))
    }

    /// クリップに含まれるソースイベントへ impact を置く。`at` は clip-local 出力秒。
    pub fn add_impact_for_source_event(
        &mut self,
        clip_index: usize,
        source_time: f64,
    ) -> Option<usize> {
        let clip = self.video_clips().get(clip_index)?;
        let rel = source_time - clip.source_range.start.seconds();
        if rel < -1e-7 || rel > clip.source_range.duration.seconds() + 1e-7 {
            return None;
        }
        let at = clip.time_map.invert(rel.max(0.0));
        self.add_impact(clip_index, at)
    }

    /// 選択クリップ中のソースイベントを指定した出力時刻（多くは最寄りの拍）へ合わせる。
    /// クリップの配置は連結リストなので動かせず、timeMap の全キー速度を同じ比で
    /// スケールする。カーブ形状は保たれるが、クリップ出力長と後続クリップの開始は動く。
    pub fn align_clip_event_to_output_time(
        &mut self,
        clip_index: usize,
        source_time: f64,
        target_output_time: f64,
    ) -> Result<EventAlignmentResult> {
        let Some(clip) = self.video_clips().get(clip_index).cloned() else {
            bail!("クリップがありません");
        };
        let rel = source_time - clip.source_range.start.seconds();
        if rel <= 0.0 || rel >= clip.source_range.duration.seconds() {
            bail!("イベントがクリップの内側にありません");
        }
        let clip_start = self.clip_start_time(clip_index);
        let current_pre_output = clip.time_map.invert(rel);
        if current_pre_output <= 1.0e-6 {
            bail!("イベントの出力位置を計算できません");
        }
        let desired_pre_output = target_output_time - clip_start;
        if desired_pre_output <= 1.0 / self.output_fps() {
            bail!("拍がクリップ開始より前なので timeMap では合わせられません");
        }
        let scale = current_pre_output / desired_pre_output;
        if !scale.is_finite() || scale <= 0.0 {
            bail!("速度スケールを計算できません");
        }
        let max_speed = clip
            .time_map
            .keyframes
            .iter()
            .map(|key| key.speed)
            .fold(0.0_f64, f64::max);
        let min_speed = clip
            .time_map
            .keyframes
            .iter()
            .map(|key| key.speed)
            .fold(f64::INFINITY, f64::min);
        let allowed_low = MIN_SPEED / min_speed.max(1e-9);
        let allowed_high = MAX_SPEED / max_speed.max(1e-9);
        if scale < allowed_low || scale > allowed_high {
            bail!(
                "速度が {:.2}x..{:.2}x の範囲を外れます",
                MIN_SPEED,
                MAX_SPEED
            );
        }
        let current_output = clip_start + current_pre_output;
        let before_ms = (current_output - target_output_time) * 1000.0;
        self.record_undo();
        let clip = &mut self.video_clips_mut()[clip_index];
        for key in &mut clip.time_map.keyframes {
            key.speed = (key.speed * scale).clamp(MIN_SPEED, MAX_SPEED);
        }
        self.selected_clip = Some(clip_index);
        self.after_edit_restore();
        let clip = self.video_clips().get(clip_index).cloned().unwrap();
        let output_duration = Self::clip_output_duration(&clip);
        let after_output = self.clip_start_time(clip_index) + clip.time_map.invert(rel);
        Ok(EventAlignmentResult {
            before_deviation_ms: before_ms,
            after_deviation_ms: (after_output - target_output_time) * 1000.0,
            speed_scale: scale,
            event_output_time: after_output,
            target_output_time,
            output_duration,
        })
    }

    /// 解析済みの拍列を確定マーカーへ取り込む。既存マーカーに 25ms 以内の
    /// ものは重複登録しない。戻り値は新規に足した件数。
    pub fn import_beat_markers(&mut self, beats: &[(f64, MarkerKind, f64)]) -> usize {
        let mut sorted = beats
            .iter()
            .copied()
            .filter(|(time, _, _)| time.is_finite() && *time >= 0.0)
            .collect::<Vec<_>>();
        sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut additions = Vec::new();
        for (time, kind, weight) in sorted {
            let duplicate = self
                .edit
                .markers
                .iter()
                .any(|marker| (marker.at.seconds() - time).abs() <= 0.025)
                || additions
                    .iter()
                    .any(|(added, _, _): &(f64, MarkerKind, f64)| (*added - time).abs() <= 0.025);
            if !duplicate {
                additions.push((time, kind, weight.clamp(0.0, 2.0)));
            }
        }
        if additions.is_empty() {
            return 0;
        }
        self.record_undo();
        let count = additions.len();
        for (time, kind, weight) in additions {
            let id = format!("marker-{}", self.next_marker);
            self.next_marker += 1;
            self.edit.markers.push(Marker {
                id,
                at: rational(time),
                kind,
                weight,
            });
        }
        self.edit
            .markers
            .sort_by(|a, b| a.at.seconds().total_cmp(&b.at.seconds()));
        self.after_edit_restore();
        count
    }

    /// 素材パスに対応するクリップへ解析 JSON への参照を付ける。既に持つクリップは変えない。
    pub fn attach_analysis_ref_for_source_path(
        &mut self,
        source_path: &str,
        analysis_path: &str,
    ) -> usize {
        if analysis_path.trim().is_empty() {
            return 0;
        }
        fn normalize_media_path(path: &str) -> String {
            let path = path.replace('\\', "/");
            path.strip_prefix("//?/")
                .unwrap_or(&path)
                .to_ascii_lowercase()
        }
        let wanted = normalize_media_path(source_path);
        let source_ids: HashSet<String> = self
            .edit
            .sources
            .iter()
            .filter(|source| normalize_media_path(&source.path) == wanted)
            .map(|source| source.id.clone())
            .collect();
        if source_ids.is_empty() {
            return 0;
        }
        let count = self
            .video_clips()
            .iter()
            .filter(|clip| source_ids.contains(&clip.source_id) && clip.analysis_ref.is_none())
            .count();
        if count == 0 {
            return 0;
        }
        self.record_undo();
        let path = analysis_path.replace('\\', "/");
        for clip in self.video_clips_mut() {
            if source_ids.contains(&clip.source_id) && clip.analysis_ref.is_none() {
                clip.analysis_ref = Some(AnalysisRef { path: path.clone() });
            }
        }
        self.after_edit_restore();
        count
    }

    pub fn effective_fps_at(&self, clip_index: usize, local_output: f64) -> Option<f64> {
        let clip = self.video_clips().get(clip_index)?;
        let source = self.source_of(clip_index)?;
        Some(source.fps * clip.time_map.speed_at(local_output))
    }

    pub fn output_fps(&self) -> f64 {
        self.edit.project.output.fps.fps()
    }

    pub fn low_fps_at(&self, clip_index: usize, local_output: f64) -> bool {
        self.effective_fps_at(clip_index, local_output)
            .is_some_and(|fps| fps < self.output_fps() * 0.5)
    }
}
