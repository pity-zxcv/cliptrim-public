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
        hl_editlist::source_time_to_output(&self.edit, clip_index, source_time)
    }

    pub fn nearest_marker_time(&self, output_time: f64) -> Option<f64> {
        hl_editlist::nearest_marker_time(&self.edit, output_time)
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
        let source = self
            .edit
            .sources
            .get(source_index)
            .context("素材がありません")?;
        let mut edited = self.edit.clone();
        let placement = hl_editlist::create_clip_for_event(
            &mut edited,
            &source.id,
            event_time,
            pre_seconds,
            post_seconds,
            analysis_path,
            false,
        )?;
        self.next_clip = self.next_clip.max(next_number(
            std::iter::once(placement.clip_id.as_str()),
            "clip-",
        ));
        self.record_undo();
        self.edit = edited;
        self.selected_clip = Some(placement.clip_index);
        self.after_edit_restore();
        Ok(placement.clip_index)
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
        let source = self
            .edit
            .sources
            .get(source_index)
            .context("素材がありません")?;
        if !(0.0..=source.duration.seconds()).contains(&last) {
            bail!("イベント時刻が素材の範囲外です");
        }
        self.create_clip_from_event(
            source_index,
            first,
            pre_seconds,
            last - first + post_seconds.max(0.0),
            analysis_path,
        )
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
        let source = self
            .edit
            .sources
            .get(source_index)
            .context("素材がありません")?;
        let mut edit = self.edit.clone();
        edit.project.audio_policy = AudioPolicy::Keep;
        hl_editlist::create_clip_for_event(
            &mut edit,
            &source.id,
            event_time,
            pre_seconds,
            post_seconds,
            analysis_path,
            false,
        )?;
        let output_end = hl_editlist::timeline_duration(&edit);
        Ok((edit, self.timeline_duration(), output_end))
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

    pub fn align_clip_event_to_output_time(
        &mut self,
        clip_index: usize,
        source_time: f64,
        target_output_time: f64,
    ) -> Result<EventAlignmentResult> {
        let mut edited = self.edit.clone();
        let report = hl_editlist::align_clip_event_to_output_time(
            &mut edited,
            clip_index,
            source_time,
            target_output_time,
        )?;
        self.record_undo();
        self.edit = edited;
        self.selected_clip = Some(clip_index);
        self.after_edit_restore();
        Ok(report)
    }

    /// 前のクリップの変更を反映した位置から、各クリップの最寄り拍を選ぶ。
    /// 全件の計算が成功してから 1 回の編集として適用する。
    pub fn align_clip_events_to_nearest_markers(
        &mut self,
        events: &[(usize, f64)],
    ) -> Result<Vec<EventAlignmentResult>> {
        if events.is_empty() {
            bail!("拍に合わせるクリップがありません");
        }
        if self.edit.markers.is_empty() {
            bail!("マーカーがありません");
        }
        let mut unique = std::collections::BTreeMap::new();
        for &(clip_index, source_time) in events {
            unique.entry(clip_index).or_insert(source_time);
        }
        let mut edited = self.edit.clone();
        let mut reports = Vec::with_capacity(unique.len());
        for (clip_index, source_time) in unique {
            let output = hl_editlist::source_time_to_output(&edited, clip_index, source_time)
                .context("キル候補の出力位置を計算できません")?;
            let target = hl_editlist::nearest_marker_time(&edited, output)
                .context("マーカーがありません")?;
            let report = hl_editlist::align_clip_event_to_output_time(
                &mut edited,
                clip_index,
                source_time,
                target,
            )
            .with_context(|| format!("クリップ {} を拍に合わせられません", clip_index + 1))?;
            reports.push(report);
        }
        self.record_undo();
        self.edit = edited;
        self.after_edit_restore();
        Ok(reports)
    }

    pub fn import_beat_markers(&mut self, beats: &[(f64, MarkerKind, f64)]) -> usize {
        let mut edited = self.edit.clone();
        let imported = hl_editlist::import_beat_markers(&mut edited, beats);
        if imported.added > 0 {
            self.next_marker = self.next_marker.max(next_number(
                imported.marker_ids.iter().map(String::as_str),
                "marker-",
            ));
            self.record_undo();
            self.edit = edited;
            self.after_edit_restore();
        }
        imported.added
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
