use super::*;

/// 遷移は「after_clip_id のクリップとその次のクリップの接続」を表す。
/// 編集前に各遷移の接続先（次クリップの id）を記録し、編集後も同じ接続が
/// 残っているものだけを残す（監査 hl#15）。
fn capture_transition_targets(
    clips: &[Clip],
    transitions: &[TransitionEdge],
) -> Vec<(String, Option<String>)> {
    transitions
        .iter()
        .map(|transition| {
            let next = clips
                .iter()
                .position(|clip| clip.id == transition.after_clip_id)
                .and_then(|index| clips.get(index + 1))
                .map(|clip| clip.id.clone());
            (transition.after_clip_id.clone(), next)
        })
        .collect()
}

fn prune_broken_transitions(
    clips: &[Clip],
    transitions: &mut Vec<TransitionEdge>,
    before: &[(String, Option<String>)],
) {
    let mut index = 0usize;
    transitions.retain(|transition| {
        let expected = before.get(index).map(|(_, next)| next.clone());
        index += 1;
        let Some(expected_next) = expected.flatten() else {
            return false;
        };
        let current_next = clips
            .iter()
            .position(|clip| clip.id == transition.after_clip_id)
            .and_then(|pos| clips.get(pos + 1))
            .map(|clip| clip.id.clone());
        current_next.as_deref() == Some(expected_next.as_str())
    })
}

/// 先頭トリムの変形指定（速度カーブと演出を正確に保つための状態。監査 hl#14）。
enum TrimStart {
    /// 出力時間で cut_output 秒だけ先頭を落とす。
    Shorten { cut_output: f64 },
    /// 出力時間で prepend 秒だけ先頭に足す。
    Extend { prepend: f64 },
}

/// 先頭 cut 秒を落としたあとの演出。落ちた区間の演出は消し、
/// 残りは cut だけ前へずらす。
fn trim_effects_head(effects: &[Effect], cut: f64) -> Vec<Effect> {
    let mut out = Vec::new();
    for effect in effects {
        let at = effect_time(effect);
        if at < cut - 1e-7 {
            continue;
        }
        let mut shifted = effect.clone();
        let Effect::Impact { at, .. } = &mut shifted;
        *at = rational((at.seconds() - cut).max(0.0));
        out.push(shifted);
    }
    out
}

/// 先頭に d 秒足したあとの演出。すべて d だけ後ろへずらす。
fn shift_effects(effects: &[Effect], d: f64) -> Vec<Effect> {
    effects
        .iter()
        .map(|effect| {
            let mut shifted = effect.clone();
            let Effect::Impact { at, .. } = &mut shifted;
            *at = rational(at.seconds() + d);
            shifted
        })
        .collect()
}

impl EditorModel {
    /// 素材を足す。同じパスは二重に足さず、既存の index を返す。
    pub fn add_source(&mut self, meta: SourceMeta) -> usize {
        let path_text = hl_editlist::editlist_path_text(&meta.path);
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
        let before = capture_transition_targets(self.video_clips(), &self.edit.transitions);
        self.video_clips_mut().remove(index);
        let mut transitions = std::mem::take(&mut self.edit.transitions);
        prune_broken_transitions(self.video_clips(), &mut transitions, &before);
        self.edit.transitions = transitions;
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
        let before = capture_transition_targets(self.video_clips(), &self.edit.transitions);
        let clip = self.video_clips_mut().remove(from);
        self.video_clips_mut().insert(to, clip);
        let mut transitions = std::mem::take(&mut self.edit.transitions);
        prune_broken_transitions(self.video_clips(), &mut transitions, &before);
        self.edit.transitions = transitions;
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
        #[allow(unused_assignments)]
        let mut trim_state: Option<TrimStart> = None;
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
                if actual_delta > 0.0 {
                    // 短縮: 速度カーブの積分で正確な消費量を求める（監査 hl#14。
                    // 先頭速度だけの近似だと、加速区間で消費量を過小に取り、
                    // カーブと演出の位置もずれていた）。
                    let max_consumable = (source_end - 0.01 - source_start).max(0.0);
                    let mut cut_output = actual_delta;
                    let mut consumed = clip.time_map.map_output_time(cut_output);
                    if consumed > max_consumable {
                        consumed = max_consumable;
                        cut_output = clip.time_map.invert(consumed);
                    }
                    let start = source_start + consumed;
                    trim_state = Some(TrimStart::Shorten { cut_output });
                    (start, source_end - start)
                } else {
                    // 延長: 保存されているカーブの履歴へ戻し、足りない分は
                    // 先頭速度の等速で補う。往復で元に戻る。
                    let d = -actual_delta;
                    trim_state = Some(TrimStart::Extend { prepend: d });
                    // 先頭方向の延長は素材の先頭までしかできない。消費量は
                    // 変換後のカーブで求める（下の適用部）。
                    (source_start, source_end - source_start)
                }
            }
        };
        if new_duration < 0.01 {
            return false;
        }
        let clip = &mut self.video_clips_mut()[index];
        if let Some(state) = trim_state {
            match state {
                TrimStart::Shorten { cut_output } => {
                    // output_offset を進めて窓をずらす。キーは残すので
                    // 延長で元のカーブへ正確に戻れる。
                    clip.time_map.output_offset =
                        rational(clip.time_map.output_offset.seconds() + cut_output);
                    clip.effects = trim_effects_head(&clip.effects, cut_output);
                }
                TrimStart::Extend { prepend: requested } => {
                    let available = source_start;
                    if available <= 1e-9 {
                        // すでに素材の先頭。カーブや演出だけ動かさない。
                        return false;
                    }
                    let old_map = clip.time_map.clone();
                    let build = |prepend: f64| -> Option<(hl_editlist::TimeMap, f64)> {
                        let mut map = old_map.clone();
                        let offset = map.output_offset.seconds();
                        let rollback = prepend.min(offset);
                        if rollback > 0.0 {
                            map.output_offset = rational(offset - rollback);
                        }
                        let beyond = prepend - rollback;
                        if beyond > 0.0 {
                            map = map.prepend_fill(beyond)?;
                        }
                        let consumed = map.map_output_time(prepend);
                        consumed.is_finite().then_some((map, consumed))
                    };
                    let Some((mut chosen_map, mut consumed)) = build(requested) else {
                        return false;
                    };
                    let mut prepend = requested;
                    if consumed > available + 1e-9 {
                        // 素材の先頭で止まる分だけ延ばす。chosen_map は t=0 が延長後先頭、
                        // t=requested が元のクリップ先頭なので、後ろ向きに available 秒戻る
                        // 位置は invert(consumed - available) になる。
                        let capped = requested - chosen_map.invert((consumed - available).max(0.0));
                        if !capped.is_finite() || capped <= 1e-6 {
                            return false;
                        }
                        let Some((capped_map, capped_consumed)) = build(capped) else {
                            return false;
                        };
                        chosen_map = capped_map;
                        consumed = capped_consumed;
                        prepend = capped;
                    }
                    let start = (source_start - consumed).clamp(0.0, source_start);
                    clip.time_map = chosen_map;
                    clip.source_range.start = rational(start);
                    clip.source_range.duration = rational(source_end - start);
                    clip.effects = shift_effects(&clip.effects, prepend);
                    self.mark_dirty();
                    self.after_edit_restore();
                    return true;
                }
            }
        }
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
        let first_next_id = second_id.clone();
        self.next_clip += 1;
        let mut second = clip.clone();
        let (first_effects, second_effects) = split_effects(&clip.effects, local_output);
        second.id = second_id;
        second.source_range.start = rational(clip.source_range.start.seconds() + consumed);
        second.source_range.duration = rational(source_duration - consumed);
        second.time_map = second_map;
        second.effects = second_effects;
        let original_id = clip.id.clone();
        let moved_id = first_next_id.clone();
        let first = &mut self.video_clips_mut()[index];
        first.source_range.duration = rational(consumed);
        first.time_map = first_map;
        first.effects = first_effects;
        self.video_clips_mut().insert(index + 1, second);
        // 出口の遷移は後半へ移す（接続は後半と次クリップの間に残る。監査 hl#15）。
        // 入口側（前クリップ→前半）の接続は変わらないのでそのまま残る。
        for transition in &mut self.edit.transitions {
            if transition.after_clip_id == original_id {
                transition.after_clip_id = moved_id.clone();
            }
        }
        self.selected_clip = Some(index + 1);
        self.mark_dirty();
        self.after_edit_restore();
        Some(index + 1)
    }
}
