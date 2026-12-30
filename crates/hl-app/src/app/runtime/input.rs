use crate::app::*;

impl HlAppView {
    pub(in crate::app) fn preview_scrub_time_at(&self, x: f32) -> f64 {
        let b = self.preview_scrub_bounds.get();
        let w = f32::from(b.size.width).max(1.0) as f64;
        ((x as f64 / w).clamp(0.0, 1.0)) * self.model.timeline_duration()
    }

    pub(in crate::app) fn timeline_time_at(&self, x: f32) -> f64 {
        let b = self.tl_bounds.get();
        let w = f32::from(b.size.width).max(1.0) as f64;
        let graph_w = (w - 96.0).max(1.0);
        self.model.view_start()
            + (((x - 96.0).max(0.0) as f64) / graph_w).clamp(0.0, 1.0) * self.model.view_len()
    }

    pub(in crate::app) fn x_of_timeline(&self, t: f64, w: f32) -> f32 {
        96.0 + ((t - self.model.view_start()) / self.model.view_len()
            * ((w - 96.0).max(1.0)) as f64) as f32
    }

    pub(in crate::app) fn hit_clip(&self, x: f32, y: f32, w: f32) -> Option<(usize, bool, bool)> {
        if !(CLIP_Y..CLIP_Y + CLIP_H).contains(&y) {
            return None;
        }
        let spans = self.model.clip_spans();
        for (i, (start, duration)) in spans.iter().copied().enumerate() {
            let x0 = self.x_of_timeline(start, w);
            let x1 = self.x_of_timeline(start + duration, w);
            if (x - x0).abs() <= 6.0 {
                return Some((i, true, false));
            }
            if (x - x1).abs() <= 6.0 {
                return Some((i, false, true));
            }
            if x > x0 && x < x1 {
                return Some((i, false, false));
            }
        }
        None
    }

    pub(in crate::app) fn hit_analysis_kill(
        &self,
        x: f32,
        y: f32,
        w: f32,
    ) -> Option<KillCandidateRow> {
        let layout = ui::timeline_layout(self.marker_lane_expanded);
        if !(layout.analysis_y..layout.analysis_y + layout.analysis_h).contains(&y) {
            return None;
        }
        self.kill_occurrences()
            .into_iter()
            .filter_map(|row| {
                let output = row.output_time?;
                let distance = (x - self.x_of_timeline(output, w)).abs();
                (distance <= 7.0).then_some((row, distance))
            })
            .min_by(|(_, a), (_, b)| a.total_cmp(b))
            .map(|(row, _)| row)
    }

    pub(in crate::app) fn hit_audio(
        &self,
        x: f32,
        y: f32,
        w: f32,
    ) -> Option<(usize, bool, bool, f64)> {
        if !(AUDIO_Y..AUDIO_Y + AUDIO_H).contains(&y) {
            return None;
        }
        for (index, track) in self.model.audio_tracks().iter().enumerate() {
            let duration = self.audio_effective_duration(index);
            let start = track.start.seconds();
            let x0 = self.x_of_timeline(start, w);
            let x1 = self.x_of_timeline(start + duration, w);
            if (x - x0).abs() <= 6.0 {
                return Some((index, true, false, duration));
            }
            if (x - x1).abs() <= 6.0 {
                return Some((index, false, true, duration));
            }
            if x > x0 && x < x1 {
                return Some((index, false, false, duration));
            }
        }
        None
    }

    pub(in crate::app) fn hit_marker(&self, x: f32, y: f32, w: f32) -> Option<usize> {
        let layout = ui::timeline_layout(self.marker_lane_expanded);
        if !(layout.marker_y..layout.marker_y + layout.marker_h).contains(&y) {
            return None;
        }
        self.model
            .markers()
            .iter()
            .enumerate()
            .map(|(index, marker)| {
                let mx = self.x_of_timeline(marker.at.seconds(), w);
                (index, (x - mx).abs())
            })
            .filter(|(_, distance)| *distance <= 7.0)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(index, _)| index)
    }

    pub(in crate::app) fn on_timeline_down(
        &mut self,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let b = self.tl_bounds.get();
        let x = f32::from(ev.position.x - b.origin.x);
        let y = f32::from(ev.position.y - b.origin.y);
        let w = f32::from(b.size.width);
        let t = self.timeline_time_at(x);
        self.focus.focus(window, cx);
        self.drag_undo.begin_drag();
        self.speed_focus = false;
        self.selected_speed_key = None;
        if y >= ui::timeline_layout(self.marker_lane_expanded).scroll_y {
            let d = self.model.timeline_duration();
            let graph_w = (w - 96.0).max(1.0) as f64;
            let abs = (((x - 96.0).max(0.0) as f64) / graph_w).clamp(0.0, 1.0) * d;
            let inside = abs >= self.model.view_start()
                && abs <= self.model.view_start() + self.model.view_len();
            let grab = if inside {
                abs - self.model.view_start()
            } else {
                self.model.view_len() / 2.0
            };
            self.drag = Some(Drag::ScrollTimeline { grab_offset: grab });
            self.model.scroll_view_to(abs - grab);
            self.model.clamp_view();
        } else if let Some(row) = self.hit_analysis_kill(x, y, w) {
            if let Some(output) = row.output_time {
                self.stop_playback_for_seek();
                self.model.seek(output);
                self.request_preview();
            }
            if let Some(clip) = row.clip_index {
                self.model.set_selected_clip(Some(clip));
            }
            self.panel_tab = PanelTab::Analysis;
            self.selected_kill = Some(row);
        } else if let Some(marker) = self.hit_marker(x, y, w) {
            let additive = ev.modifiers.control;
            self.model
                .apply_edit(crate::model::Edit::SelectMarker(marker, additive));
            let mut indices = self.model.selected_marker_indices();
            if indices.is_empty() {
                indices.push(marker);
            }
            self.drag = Some(Drag::MoveMarkers { last_t: t });
        } else if let Some((i, left, right, duration)) = self.hit_audio(x, y, w) {
            self.model.set_selected_audio_track(Some(i));
            self.drag = Some(if left || right {
                Drag::TrimAudio {
                    index: i,
                    edge: if left { ClipEdge::Start } else { ClipEdge::End },
                    last_t: t,
                    effective_duration: duration,
                }
            } else {
                Drag::MoveAudio {
                    index: i,
                    grab_offset: t - self.model.audio_tracks()[i].start.seconds(),
                }
            });
        } else if let Some((i, left, right)) = self.hit_clip(x, y, w) {
            self.selected_bin = None;
            self.model.set_selected_clip(Some(i));
            if left || right {
                self.drag = Some(Drag::Trim {
                    index: i,
                    edge: if left { ClipEdge::Start } else { ClipEdge::End },
                    last_t: t,
                });
            } else {
                self.drag = Some(Drag::MoveClip {
                    index: i,
                    moved: false,
                });
            }
        } else {
            self.stop_playback_for_seek();
            self.model.seek(t);
            self.drag = Some(Drag::SeekTimeline);
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub(in crate::app) fn activate_timeline_a11y_item(
        &mut self,
        item: &crate::accessibility::TimelineA11yItem,
    ) {
        match item.kind {
            crate::accessibility::TimelineItemKind::Clip => {
                self.selected_bin = None;
                self.speed_focus = false;
                self.selected_speed_key = None;
                self.model.set_selected_clip(Some(item.index));
            }
            crate::accessibility::TimelineItemKind::Marker => {
                self.speed_focus = false;
                self.selected_speed_key = None;
                self.model
                    .apply_edit(crate::model::Edit::SelectMarker(item.index, false));
            }
        }
    }

    pub(in crate::app) fn stop_playback_for_seek(&mut self) {
        if self.playing {
            self.stop_playback();
        }
    }

    pub(in crate::app) fn on_drag_move(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.clone() else {
            return;
        };
        match drag {
            Drag::SeekTimeline => {
                let b = self.tl_bounds.get();
                let t = self.timeline_time_at(f32::from(pos.x - b.origin.x));
                self.model.seek(t);
            }
            Drag::ScrollTimeline { grab_offset } => {
                let b = self.tl_bounds.get();
                let w = f32::from(b.size.width).max(1.0) as f64;
                let x = f32::from(pos.x - b.origin.x) as f64;
                let abs = x / w * self.model.timeline_duration();
                self.model.scroll_view_to(abs - grab_offset);
                self.model.clamp_view();
            }
            Drag::Trim {
                index,
                edge,
                last_t,
            } => {
                let b = self.tl_bounds.get();
                let t = self.timeline_time_at(f32::from(pos.x - b.origin.x));
                let delta = t - last_t;
                self.drag_undo.record_once(&mut self.model);
                if self
                    .model
                    .apply_edit(crate::model::Edit::TrimClipOutputEdgeNoRecord(
                        index, edge, delta,
                    ))
                {
                    self.drag = Some(Drag::Trim {
                        index,
                        edge,
                        last_t: t,
                    });
                    self.model.seek(match edge {
                        ClipEdge::Start => self.model.clip_start_time(index),
                        ClipEdge::End => {
                            self.model.clip_start_time(index)
                                + EditorModel::clip_output_duration(
                                    &self.model.video_clips()[index],
                                )
                        }
                    });
                }
            }
            Drag::MoveClip { index, moved } => {
                let b = self.tl_bounds.get();
                let x = f32::from(pos.x - b.origin.x);
                let mut new_index = index;
                if x < -12.0 && index > 0 {
                    new_index = index - 1;
                } else if x > f32::from(b.size.width) + 12.0
                    && index + 1 < self.model.video_clips().len()
                {
                    new_index = index + 1;
                } else {
                    // クリップの中央を越えたら左右へ 1 つ入れ替える。
                    let t = self.timeline_time_at(x);
                    let spans = self.model.clip_spans();
                    for (i, (s, d)) in spans.iter().copied().enumerate() {
                        if i == index {
                            continue;
                        }
                        let center = s + d / 2.0;
                        if i < index && t < center {
                            new_index = i;
                            break;
                        }
                        if i > index && t > center {
                            new_index = i;
                        }
                    }
                }
                if new_index != index {
                    if !moved {
                        self.drag_undo.record_once(&mut self.model);
                    }
                    if self
                        .model
                        .apply_edit(crate::model::Edit::ReorderClipNoRecord(index, new_index))
                    {
                        self.drag = Some(Drag::MoveClip {
                            index: new_index,
                            moved: true,
                        });
                    }
                }
            }
            Drag::SpeedKey { clip, key } => {
                let b = self.speed_bounds.get();
                let x = f32::from(pos.x - b.origin.x);
                let y = f32::from(pos.y - b.origin.y);
                let w = f32::from(b.size.width).max(1.0) as f64;
                let h = f32::from(b.size.height);
                if let Some((_, duration)) = self.model.clip_span(clip) {
                    let t = (x as f64 / w).clamp(0.0, 1.0) * duration;
                    let speed = ui::y_to_speed(y, h);
                    self.drag_undo.record_once(&mut self.model);
                    if let Some(new_key) = self.model.move_speed_key_no_record(clip, key, t, speed)
                    {
                        self.drag = Some(Drag::SpeedKey { clip, key: new_key });
                        self.selected_speed_key = Some(new_key);
                    }
                }
            }
            Drag::MoveAudio { index, grab_offset } => {
                let b = self.tl_bounds.get();
                let x = f32::from(pos.x - b.origin.x);
                let t = self.timeline_time_at(x);
                self.drag_undo.record_once(&mut self.model);
                self.model
                    .apply_edit(crate::model::Edit::MoveAudioTrackNoRecord(
                        index,
                        t - grab_offset,
                    ));
            }
            Drag::TrimAudio {
                index,
                edge,
                last_t,
                effective_duration,
            } => {
                let b = self.tl_bounds.get();
                let t = self.timeline_time_at(f32::from(pos.x - b.origin.x));
                self.drag_undo.record_once(&mut self.model);
                if self
                    .model
                    .apply_edit(crate::model::Edit::TrimAudioTrackEdgeNoRecord(
                        index,
                        edge,
                        t - last_t,
                        effective_duration,
                    ))
                {
                    self.drag = Some(Drag::TrimAudio {
                        index,
                        edge,
                        last_t: t,
                        effective_duration,
                    });
                }
            }
            Drag::MoveMarkers { last_t } => {
                let b = self.tl_bounds.get();
                let t = self.timeline_time_at(f32::from(pos.x - b.origin.x));
                let indices = self.model.selected_marker_indices();
                self.drag_undo.record_once(&mut self.model);
                if self
                    .model
                    .apply_edit(crate::model::Edit::MoveMarkersNoRecord(
                        &indices,
                        t - last_t,
                    ))
                {
                    self.drag = Some(Drag::MoveMarkers { last_t: t });
                }
            }
            Drag::LutIntensity { target } => {
                let cell = match target {
                    LutTarget::Clip(_) => &self.clip_lut_bounds,
                    LutTarget::Project => &self.project_lut_bounds,
                };
                let b = cell.get();
                let x = f32::from(pos.x - b.origin.x);
                let value = (x / f32::from(b.size.width).max(1.0)).clamp(0.0, 1.0) as f64;
                self.model
                    .apply_edit(crate::model::Edit::SetLutIntensityNoRecord(target, value));
            }
        }
        cx.notify();
    }

    pub(in crate::app) fn on_drag_up(&mut self, cx: &mut Context<Self>) {
        if self.drag.take().is_some() {
            self.drag_undo.finish_drag();
            self.request_preview();
            cx.notify();
        }
    }

    pub(in crate::app) fn speed_hit_key(&self, x: f32, y: f32, w: f32, h: f32) -> Option<usize> {
        let clip_index = self.model.selected_clip()?;
        let clip = self.model.video_clips().get(clip_index)?;
        let duration = EditorModel::clip_output_duration(clip);
        clip.time_map
            .keyframes
            .iter()
            .enumerate()
            .find_map(|(i, k)| {
                let local_t = clip.time_map.output_time_for_curve(k.t.seconds());
                let kx = (local_t / duration) as f32 * w;
                let ky = ui::speed_to_y(k.speed, h);
                ((x - kx).hypot(y - ky) <= 9.0).then_some(i)
            })
    }

    pub(in crate::app) fn on_speed_down(
        &mut self,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(clip_index) = self.model.selected_clip() else {
            return;
        };
        let b = self.speed_bounds.get();
        let x = f32::from(ev.position.x - b.origin.x);
        let y = f32::from(ev.position.y - b.origin.y);
        let w = f32::from(b.size.width).max(1.0);
        let h = f32::from(b.size.height).max(1.0);
        self.focus.focus(window, cx);
        self.speed_focus = true;
        if let Some(key) = self.speed_hit_key(x, y, w, h) {
            self.selected_speed_key = Some(key);
            self.drag = Some(Drag::SpeedKey {
                clip: clip_index,
                key,
            });
        } else if let Some((_, duration)) = self.model.clip_span(clip_index) {
            let t = (x as f64 / w as f64).clamp(0.0, 1.0) * duration;
            let speed = ui::y_to_speed(y, h);
            if let Some(key) = self.model.add_speed_key(clip_index, t, speed) {
                self.selected_speed_key = Some(key);
                self.drag = Some(Drag::SpeedKey {
                    clip: clip_index,
                    key,
                });
                self.drag_undo.mark_already_recorded();
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub(in crate::app) fn on_key(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let k = &ev.keystroke;
        if self.numeric_input.is_some() {
            let mut finish = false;
            let mut cancel = false;
            match k.key.as_str() {
                "enter" => finish = true,
                "escape" => cancel = true,
                "backspace" => {
                    if let Some(input) = &mut self.numeric_input {
                        input.text.pop();
                    }
                }
                key if key.len() == 1 && (key.as_bytes()[0].is_ascii_digit() || key == ".") => {
                    if let Some(input) = &mut self.numeric_input
                        && (key != "." || !input.text.contains('.'))
                    {
                        input.text.push_str(key);
                    }
                }
                _ => {}
            }
            if cancel {
                self.numeric_input = None;
            } else if finish && let Some(input) = self.numeric_input.take() {
                match input.text.parse::<f64>() {
                    Ok(value) if value.is_finite() => {
                        match input.target {
                            NumericInputTarget::AudioStart(index) => {
                                self.model
                                    .apply_edit(crate::model::Edit::MoveAudioTrack(index, value));
                            }
                        }
                        self.request_preview();
                    }
                    _ => {
                        self.notice = "開始位置を数字で入れてください".into();
                        self.numeric_input = Some(input);
                    }
                }
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if k.key == "tab" && !k.modifiers.control && !k.modifiers.alt && !k.modifiers.platform {
            if k.modifiers.shift {
                window.focus_prev(cx);
            } else {
                window.focus_next(cx);
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if k.modifiers.control {
            match k.key.as_str() {
                "s" => self.save_current(window, cx),
                "z" if !k.modifiers.shift => {
                    self.model.apply_edit(crate::model::Edit::Undo);
                    self.synchronize_bin_with_model();
                    self.preview_key = None;
                    self.preview_queue.invalidate_completed();
                    self.request_preview();
                }
                "y" | "z" => {
                    self.model.apply_edit(crate::model::Edit::Redo);
                    self.synchronize_bin_with_model();
                    self.preview_key = None;
                    self.preview_queue.invalidate_completed();
                    self.request_preview();
                }
                "o" => self.confirm_unsaved_then(PendingProjectAction::Open, window, cx),
                _ => return,
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if k.modifiers.alt || k.modifiers.platform {
            return;
        }
        match k.key.as_str() {
            "space" => self.toggle_play(),
            "k" => self.add_manual_kill_at_playhead(),
            "l" => self.toggle_kill_audition(),
            "," => {
                let delta = -1.0 / self.model.output_fps();
                self.correct_selected_kill_time(delta);
            }
            "." => {
                let delta = 1.0 / self.model.output_fps();
                self.correct_selected_kill_time(delta);
            }
            "s" => {
                if let Some(index) = self.model.split_clip_at(self.model.playhead()) {
                    self.notice = format!("クリップ {} に分割しました", index + 1);
                    self.request_preview();
                }
            }
            "delete" => {
                if self.speed_focus {
                    if let (Some(clip), Some(key)) =
                        (self.model.selected_clip(), self.selected_speed_key)
                        && self
                            .model
                            .apply_edit(crate::model::Edit::DeleteSpeedKey(clip, key))
                    {
                        self.selected_speed_key = None;
                        self.request_preview();
                    }
                } else if let Some(index) = self.model.selected_clip()
                    && self.model.apply_edit(crate::model::Edit::DeleteClip(index))
                {
                    self.stop_playback();
                    self.request_preview();
                }
            }
            "left" => {
                self.stop_playback_for_seek();
                self.model
                    .seek(self.model.playhead() - 1.0 / self.model.output_fps());
                self.request_preview();
            }
            "right" => {
                self.stop_playback_for_seek();
                self.model
                    .seek(self.model.playhead() + 1.0 / self.model.output_fps());
                self.request_preview();
            }
            "+" | "=" => self.model.zoom_at(0.5, self.model.playhead()),
            "-" => self.model.zoom_at(2.0, self.model.playhead()),
            "0" => {
                self.model.fit_view();
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }
}
