use super::*;

impl EditorModel {
    /// 素材を足す。同じパスは二重に足さず、既存の index を返す。
    pub fn add_source(&mut self, meta: SourceMeta) -> usize {
        let path_text = meta.path.to_string_lossy().replace('\\', "/");
        if let Some(index) = self
            .edit
            .sources
            .iter()
            .position(|s| s.path == path_text || s.path == meta.path.to_string_lossy().as_ref())
        {
            self.selected_source = Some(index);
            return index;
        }
        let index = self.edit.sources.len();
        let id = format!("src-{}", self.next_source);
        self.next_source += 1;
        self.record_undo();
        self.edit.sources.push(Source {
            id,
            path: path_text,
            fps: meta.fps,
            width: meta.width,
            height: meta.height,
            duration: rational(meta.duration_seconds),
            color_space: ColorSpace::Bt709Limited,
            source_type: SourceType::ReplayPov,
        });
        self.selected_source = Some(index);
        self.mark_dirty();
        index
    }

    /// 素材からクリップを末尾へ足す。`duration` が None なら残り 5 秒まで。
    pub fn add_clip_from_source(
        &mut self,
        source_index: usize,
        source_start: f64,
        duration: Option<f64>,
    ) -> Result<usize> {
        self.record_undo();
        self.add_clip_from_source_no_record(source_index, source_start, duration)
    }

    pub fn add_clip_from_source_no_record(
        &mut self,
        source_index: usize,
        source_start: f64,
        duration: Option<f64>,
    ) -> Result<usize> {
        let Some(source) = self.edit.sources.get(source_index).cloned() else {
            bail!("素材がありません");
        };
        let source_duration = source.duration.seconds();
        let start = source_start.clamp(0.0, source_duration);
        let len = duration
            .unwrap_or_else(|| (source_duration - start).min(5.0))
            .clamp(0.1, (source_duration - start).max(0.1));
        if len <= 0.0 {
            bail!("素材の末尾です");
        }
        let id = format!("clip-{}", self.next_clip);
        self.next_clip += 1;
        let clip = Clip {
            id,
            source_id: source.id,
            source_range: TimeRange {
                start: rational(start),
                duration: rational(len),
            },
            time_map: TimeMap::constant(1.0),
            frame_synthesis: FrameSynthesis::Blend2,
            effects: Vec::new(),
            interpolate: None,
            lut: None,
            analysis_ref: None,
        };
        self.video_clips_mut().push(clip);
        let index = self.video_clips().len() - 1;
        self.selected_clip = Some(index);
        self.mark_dirty();
        self.after_edit_restore();
        Ok(index)
    }

    pub fn delete_clip(&mut self, index: usize) -> bool {
        if index >= self.video_clips().len() {
            return false;
        }
        self.record_undo();
        self.delete_clip_no_record(index)
    }

    pub fn delete_clip_no_record(&mut self, index: usize) -> bool {
        if index >= self.video_clips().len() {
            return false;
        }
        self.video_clips_mut().remove(index);
        self.mark_dirty();
        self.after_edit_restore();
        true
    }

    pub fn reorder_clip(&mut self, from: usize, to: usize) -> bool {
        let len = self.video_clips().len();
        if from >= len || to >= len || from == to {
            return false;
        }
        self.record_undo();
        self.reorder_clip_no_record(from, to)
    }

    pub fn reorder_clip_no_record(&mut self, from: usize, to: usize) -> bool {
        let len = self.video_clips().len();
        if from >= len || to >= len || from == to {
            return false;
        }
        let clip = self.video_clips_mut().remove(from);
        self.video_clips_mut().insert(to, clip);
        self.selected_clip = Some(to);
        self.mark_dirty();
        self.after_edit_restore();
        true
    }

    /// 出力タイムライン上の delta 秒だけ端を動かす。クリップは連結なので、
    /// 先頭側の変更は後続全体の開始位置へ波及する。
    pub fn trim_clip_output_edge(
        &mut self,
        index: usize,
        edge: ClipEdge,
        delta_output: f64,
    ) -> bool {
        self.record_undo();
        self.trim_clip_output_edge_no_record(index, edge, delta_output)
    }

    pub fn trim_clip_output_edge_no_record(
        &mut self,
        index: usize,
        edge: ClipEdge,
        delta_output: f64,
    ) -> bool {
        if delta_output.abs() < 1e-9 || index >= self.video_clips().len() {
            return false;
        }
        let Some((clip, source)) = self.video_clips().get(index).cloned().and_then(|clip| {
            self.edit
                .sources
                .iter()
                .find(|s| s.id == clip.source_id)
                .cloned()
                .map(|source| (clip, source))
        }) else {
            return false;
        };
        let output_duration = Self::clip_output_duration(&clip);
        let source_start = clip.source_range.start.seconds();
        let source_end = clip.source_range.end_seconds();
        let source_limit = source.duration.seconds();
        let (new_start, new_duration) = match edge {
            ClipEdge::End => {
                let new_output = (output_duration + delta_output).max(MIN_CLIP_OUTPUT_SECONDS);
                let wanted_source = clip.time_map.map_output_time(new_output);
                let max_source = (source_limit - source_start).max(0.0);
                (source_start, wanted_source.min(max_source))
            }
            ClipEdge::Start => {
                let new_output = (output_duration - delta_output).max(MIN_CLIP_OUTPUT_SECONDS);
                let actual_delta = output_duration - new_output;
                // 先頭付近では現在の先頭速度でソース時間へ換算する。timeMap を厳密に
                // ずらす表現はスキーマ上不可なので、近似であることを結果文書へ書く。
                let speed0 = clip.time_map.speed_at(0.0);
                let wanted_start = source_start + actual_delta * speed0;
                let start = wanted_start.clamp(0.0, source_end - 0.01);
                (start, source_end - start)
            }
        };
        if new_duration < 0.01 {
            return false;
        }
        let clip = &mut self.video_clips_mut()[index];
        clip.source_range.start = rational(new_start);
        clip.source_range.duration = rational(new_duration);
        self.mark_dirty();
        self.after_edit_restore();
        true
    }

    /// 再生位置でクリップを 2 つに分ける。timeMap は hl-editlist の共通分割を使い、
    /// easing 区間の途中でも速度と積分済み写像を保つ。
    pub fn split_clip_at(&mut self, timeline_time: f64) -> Option<usize> {
        let (index, _, local, duration) = self.clip_at_time(timeline_time)?;
        if local <= 0.01 || local >= duration - 0.01 {
            return None;
        }
        self.record_undo();
        self.split_clip_no_record(index, local)
    }

    pub fn split_clip_no_record(&mut self, index: usize, local_output: f64) -> Option<usize> {
        let clip = self.video_clips().get(index)?.clone();
        let duration = Self::clip_output_duration(&clip);
        if local_output <= 0.01 || local_output >= duration - 0.01 {
            return None;
        }
        let consumed = clip.time_map.map_output_time(local_output);
        let source_duration = clip.source_range.duration.seconds();
        if consumed <= 0.0 || consumed >= source_duration {
            return None;
        }
        let (first_map, second_map) = clip.time_map.split_at(local_output)?;
        let second_id = format!("clip-{}", self.next_clip);
        self.next_clip += 1;
        let mut second = clip.clone();
        let (first_effects, second_effects) = split_effects(&clip.effects, local_output);
        second.id = second_id;
        second.source_range.start = rational(clip.source_range.start.seconds() + consumed);
        second.source_range.duration = rational(source_duration - consumed);
        second.time_map = second_map;
        second.effects = second_effects;
        let first = &mut self.video_clips_mut()[index];
        first.source_range.duration = rational(consumed);
        first.time_map = first_map;
        first.effects = first_effects;
        self.video_clips_mut().insert(index + 1, second);
        self.selected_clip = Some(index + 1);
        self.mark_dirty();
        self.after_edit_restore();
        Some(index + 1)
    }
}
