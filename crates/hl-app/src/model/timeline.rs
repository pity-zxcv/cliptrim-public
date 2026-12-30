use super::*;

impl EditorModel {
    pub fn video_clips(&self) -> &[Clip] {
        &self.edit.tracks[0].clips
    }

    /// 遷移の一覧（接続の検査用。監査 hl#15）。
    pub fn editlist_transitions(&self) -> &[hl_editlist::TransitionEdge] {
        &self.edit.transitions
    }

    /// 遷移の可変参照（テスト・下書き適用用）。
    pub fn editlist_transitions_mut(&mut self) -> &mut Vec<hl_editlist::TransitionEdge> {
        &mut self.edit.transitions
    }

    pub(super) fn video_clips_mut(&mut self) -> &mut Vec<Clip> {
        &mut self.edit.tracks[0].clips
    }

    pub fn source_of(&self, clip_index: usize) -> Option<&Source> {
        let clip = self.video_clips().get(clip_index)?;
        self.edit.sources.iter().find(|s| s.id == clip.source_id)
    }

    pub fn clip_output_duration(clip: &Clip) -> f64 {
        clip.time_map
            .output_duration_for_source_duration(clip.source_range.duration.seconds())
    }

    pub fn clip_start_time(&self, index: usize) -> f64 {
        hl_editlist::clip_start_times(&self.edit)
            .get(index)
            .copied()
            .unwrap_or_else(|| hl_editlist::timeline_duration(&self.edit))
    }

    pub fn clip_span(&self, index: usize) -> Option<(f64, f64)> {
        let clip = self.video_clips().get(index)?;
        let start = self.clip_start_time(index);
        Some((start, Self::clip_output_duration(clip)))
    }

    /// 全クリップの開始時刻と尺を 1 回の前方累積で返す。
    /// 描画や可視範囲の計算がクリップごとに先頭から再集計するのを避ける。
    pub fn clip_spans(&self) -> Vec<(f64, f64)> {
        let starts = hl_editlist::clip_start_times(&self.edit);
        self.video_clips()
            .iter()
            .enumerate()
            .map(|(index, clip)| {
                (
                    starts.get(index).copied().unwrap_or(0.0),
                    Self::clip_output_duration(clip),
                )
            })
            .collect()
    }

    pub fn timeline_duration(&self) -> f64 {
        hl_editlist::timeline_duration(&self.edit).max(0.001)
    }

    pub fn clip_at_time(&self, time: f64) -> Option<(usize, f64, f64, f64)> {
        let starts = hl_editlist::clip_start_times(&self.edit);
        let mut selected = None;
        for (index, clip) in self.video_clips().iter().enumerate() {
            let start = starts.get(index).copied()?;
            let duration = Self::clip_output_duration(clip);
            if time >= start && (time < start + duration || index + 1 == self.video_clips().len()) {
                // During a transition two clips are active. Select the newer one
                // for editing while the preview compositor still draws both.
                selected = Some((index, start, (time - start).clamp(0.0, duration), duration));
            }
        }
        selected
    }

    pub fn seek(&mut self, time: f64) {
        self.playhead = time.clamp(0.0, self.timeline_duration());
    }

    pub fn clamp_view(&mut self) {
        let duration = self.timeline_duration().max(0.001);
        let min_len = (duration / 400.0).max(0.1).min(duration);
        self.view_len = self.view_len.clamp(min_len, duration);
        self.view_start = self
            .view_start
            .clamp(0.0, (duration - self.view_len).max(0.0));
    }

    pub fn zoom_at(&mut self, factor: f64, anchor: f64) {
        let frac = ((anchor - self.view_start) / self.view_len).clamp(0.0, 1.0);
        self.view_len *= factor;
        self.clamp_view();
        self.view_start = anchor - frac * self.view_len;
        self.clamp_view();
    }
}
