use crate::app::*;

impl HlAppView {
    pub(in crate::app) fn audio_output_onsets(&self) -> Vec<f64> {
        let mut out = Vec::new();
        for (index, track) in self.model.audio_tracks().iter().enumerate() {
            let duration = self.audio_effective_duration(index);
            let start = track.start.seconds();
            let source_start = track.source_start.seconds();
            if let Some(entry) = self.analysis_entry_for_text(&track.path)
                && let Some(audio) = &entry.document.audio
            {
                out.extend(
                    audio
                        .onsets
                        .iter()
                        .filter(|onset| onset.strength >= 0.18)
                        .map(|onset| onset.time)
                        .filter(|onset| *onset >= source_start && *onset - source_start <= duration)
                        .map(|onset| start + onset - source_start),
                );
                continue;
            }
            let Some(info) = self.audio_beds.get(&self.project_media_key(&track.path)) else {
                continue;
            };
            out.extend(
                info.onsets
                    .iter()
                    .copied()
                    .filter(|onset| *onset >= source_start && *onset - source_start <= duration)
                    .map(|onset| start + onset - source_start),
            );
        }
        out.sort_by(|a, b| a.total_cmp(b));
        out
    }

    fn analysis_paint_points(&self, kills: &[KillCandidateRow]) -> Vec<AnalysisPointPaint> {
        let mut points = Vec::new();
        for row in kills {
            let Some(output) = row.output_time else {
                continue;
            };
            let selected = self.selected_kill.as_ref().is_some_and(|selected| {
                selected.source_index == row.source_index
                    && selected.clip_index == row.clip_index
                    && (selected.source_time - row.source_time).abs() < 0.02
            });
            points.push(AnalysisPointPaint {
                time: output,
                kind: if row.own {
                    AnalysisPointKind::OwnKill
                } else {
                    AnalysisPointKind::Kill
                },
                selected,
            });
        }
        for clip_index in 0..self.model.video_clips().len() {
            let Some(source_index) = self.source_index_for_clip(clip_index) else {
                continue;
            };
            let Some((entry, _)) = self.analysis_entry_for_source(source_index) else {
                continue;
            };
            if let Some(video) = &entry.document.video {
                for scene in &video.scene_changes {
                    if let Some(output) = self.model.source_time_to_output(clip_index, scene.time) {
                        points.push(AnalysisPointPaint {
                            time: output,
                            kind: AnalysisPointKind::Scene,
                            selected: false,
                        });
                    }
                }
            }
            if let Some(audio) = &entry.document.audio {
                for onset in audio.onsets.iter().filter(|onset| onset.strength >= 0.28) {
                    if let Some(output) = self.model.source_time_to_output(clip_index, onset.time) {
                        points.push(AnalysisPointPaint {
                            time: output,
                            kind: AnalysisPointKind::Onset,
                            selected: false,
                        });
                    }
                }
            }
        }
        for (time, downbeat, _) in self.audio_output_beats() {
            points.push(AnalysisPointPaint {
                time,
                kind: if downbeat {
                    AnalysisPointKind::Downbeat
                } else {
                    AnalysisPointKind::Beat
                },
                selected: false,
            });
        }
        for onset in self.audio_output_onsets() {
            points.push(AnalysisPointPaint {
                time: onset,
                kind: AnalysisPointKind::Onset,
                selected: false,
            });
        }
        points
    }

    pub(in crate::app) fn timeline_paint_data(&self, spans: &[(f64, f64)]) -> TimelinePaint {
        let mut clips = Vec::new();
        for (index, clip) in self.model.video_clips().iter().enumerate() {
            let Some((start, duration)) = spans.get(index).copied() else {
                continue;
            };
            let Some(source) = self.model.source_of(index) else {
                continue;
            };
            let peaks = self
                .waveforms
                .get(&self.project_media_key(&source.path))
                .cloned();
            let impacts = clip
                .effects
                .iter()
                .enumerate()
                .map(|(effect_index, effect)| {
                    let hl_editlist::Effect::Impact { at, intensity, .. } = effect;
                    ImpactPaint {
                        t: at.seconds(),
                        selected: self.selected_impact == Some((index, effect_index)),
                        intensity: *intensity,
                    }
                })
                .collect();
            clips.push(TimelineClipPaint {
                index,
                start,
                duration,
                source_start: clip.source_range.start.seconds(),
                source_end: clip.source_range.end_seconds(),
                source_duration: source.duration.seconds(),
                selected: self.model.selected_clip() == Some(index),
                label: clip.id.clone(),
                peaks,
                thumbnail: self.thumbnail(&format!(
                    "clip:{}:{:.3}",
                    clip.id,
                    clip.source_range.start.seconds()
                )),
                time_map: clip.time_map.clone(),
                impacts,
            });
        }
        let audio_tracks = self
            .model
            .audio_tracks()
            .iter()
            .enumerate()
            .map(|(index, track)| {
                let key = self.project_media_key(&track.path);
                let info = self.audio_beds.get(&key);
                AudioTrackPaint {
                    index,
                    start: track.start.seconds(),
                    duration: self.audio_effective_duration(index),
                    source_start: track.source_start.seconds(),
                    source_duration: info.map(|i| i.duration_seconds).unwrap_or(1.0),
                    selected: self.model.selected_audio_track() == Some(index),
                    label: track.id.clone(),
                    peaks: self.waveforms.get(&key).cloned(),
                    ducking: track
                        .ducking
                        .iter()
                        .map(|d| (d.start.seconds(), d.duration.seconds(), d.gain))
                        .collect(),
                }
            })
            .collect();
        let onsets = self.audio_output_onsets();
        let kills = self.kill_occurrences();
        let analysis_points = self.analysis_paint_points(&kills);
        let focus_time = self
            .model
            .selected_clip()
            .and_then(|index| self.beat_anchor_for_clip(index, &kills))
            .and_then(|row| row.output_time)
            .unwrap_or_else(|| self.model.playhead());
        let nearest_marker = self
            .model
            .markers()
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| {
                (a.at.seconds() - focus_time)
                    .abs()
                    .total_cmp(&(b.at.seconds() - focus_time).abs())
            })
            .map(|(index, _)| index);
        let markers = self
            .model
            .markers()
            .iter()
            .enumerate()
            .map(|(index, marker)| {
                let deviation = marker_deviation_ms(marker.at.seconds(), &onsets);
                MarkerPaint {
                    index,
                    time: marker.at.seconds(),
                    kind: marker.kind,
                    selected: self.model.marker_selected(index),
                    nearest: nearest_marker == Some(index),
                    deviation_ms: deviation,
                    deviation_level: deviation
                        .map(|ms| marker_deviation_level(ms, self.model.output_fps())),
                }
            })
            .collect();
        TimelinePaint {
            layout: ui::timeline_layout(self.marker_lane_expanded),
            duration: self.model.timeline_duration(),
            view_start: self.model.view_start(),
            view_len: self.model.view_len(),
            playhead: self.model.playhead(),
            clips,
            audio_tracks,
            markers,
            onset_candidates: onsets,
            analysis_points,
        }
    }

    pub(in crate::app) fn render_timeline(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.pal;
        let spans = self.model.clip_spans();
        self.ensure_visible_waveform_chunks(&spans);
        let thumb_requests = self
            .model
            .video_clips()
            .iter()
            .enumerate()
            .filter_map(|(index, clip)| {
                let source = self.model.source_of(index)?;
                Some((
                    format!("clip:{}:{:.3}", clip.id, clip.source_range.start.seconds()),
                    source.path.clone(),
                    clip.source_range.start.seconds()
                        + (clip.source_range.end_seconds() - clip.source_range.start.seconds())
                            * 0.5,
                ))
            })
            .collect::<Vec<_>>();
        for (key, path, time) in thumb_requests {
            self.ensure_thumbnail(key, PathBuf::from(path), time, 128);
        }
        let data = self.timeline_paint_data(&spans);
        let layout = data.layout;
        let label_data = data.clips.clone();
        let view_start = self.model.view_start();
        let view_len = self.model.view_len();
        let measured_w = f32::from(self.tl_bounds.get().size.width);
        let overlay_w = if measured_w > 96.0 {
            measured_w
        } else {
            1200.0
        };
        let graph_w = (overlay_w - 96.0).max(1.0);
        let x_at = |time: f64| 96.0 + ((time - view_start) / view_len) as f32 * graph_w;
        let mut timeline_items = Vec::new();
        for clip in &data.clips {
            let end = clip.start + clip.duration;
            if end >= view_start && clip.start <= view_start + view_len {
                timeline_items.push(crate::accessibility::TimelineA11yItem {
                    kind: crate::accessibility::TimelineItemKind::Clip,
                    index: clip.index,
                    stable_id: clip.label.clone(),
                    time: clip.start,
                    end_time: Some(end),
                    selected: clip.selected,
                });
            }
        }
        for marker in &data.markers {
            if marker.time >= view_start && marker.time <= view_start + view_len {
                timeline_items.push(crate::accessibility::TimelineA11yItem {
                    kind: crate::accessibility::TimelineItemKind::Marker,
                    index: marker.index,
                    stable_id: self
                        .model
                        .markers()
                        .get(marker.index)
                        .map(|marker| marker.id.clone())
                        .unwrap_or_else(|| format!("marker-{}", marker.index + 1)),
                    time: marker.time,
                    end_time: None,
                    selected: marker.selected,
                });
            }
        }
        let timeline_items = crate::accessibility::ordered_timeline_items(timeline_items);
        let timeline_item_count = timeline_items.len();
        let timeline_a11y_elements = timeline_items
            .iter()
            .cloned()
            .enumerate()
            .map(|(position, item)| {
                let stable_key = crate::accessibility::automation_key(&item.stable_id);
                let (kind_key, role_label) = match item.kind {
                    crate::accessibility::TimelineItemKind::Clip => ("clip", "クリップ"),
                    crate::accessibility::TimelineItemKind::Marker => ("marker", "マーカー"),
                };
                let label = match item.end_time {
                    Some(end) => format!(
                        "{} {}・{:.2} 秒から {:.2} 秒",
                        role_label, item.stable_id, item.time, end
                    ),
                    None => format!("{} {}・{:.2} 秒", role_label, item.stable_id, item.time),
                };
                let weak = cx.entity().downgrade();
                let click_item = item.clone();
                let key_item = item.clone();
                let key_weak = cx.entity().downgrade();
                let mut el = div()
                    .id((
                        ElementId::from("timeline-a11y-item"),
                        format!("{kind_key}-{stable_key}"),
                    ))
                    .role(Role::ListItem)
                    .accessibility_id(format!("hl.timeline.{kind_key}.{stable_key}"))
                    .aria_label(label)
                    .aria_selected(item.selected)
                    .aria_position_in_set(position)
                    .aria_size_of_set(timeline_item_count)
                    .focusable()
                    .tab_stop(true)
                    .absolute();
                el = match item.kind {
                    crate::accessibility::TimelineItemKind::Clip => {
                        let end = item.end_time.unwrap_or(item.time);
                        let f0 = ((item.time - view_start) / view_len).clamp(0.0, 1.0) as f32;
                        let f1 = ((end - view_start) / view_len).clamp(0.0, 1.0) as f32;
                        el.left(relative(f0))
                            .top(px(CLIP_Y))
                            .w(relative((f1 - f0).max(0.005)))
                            .h(px(CLIP_H))
                    }
                    crate::accessibility::TimelineItemKind::Marker => {
                        let f = ((item.time - view_start) / view_len).clamp(0.0, 1.0) as f32;
                        el.left(relative(f))
                            .top(px(layout.marker_y))
                            .w(px(8.))
                            .h(px(layout.marker_h))
                    }
                };
                el.on_a11y_action(AccessibleAction::Click, move |_, _, cx| {
                    weak.update(cx, |this, cx| {
                        this.activate_timeline_a11y_item(&click_item);
                        cx.notify();
                    })
                    .ok();
                })
                .on_key_down(move |ev, window, cx| {
                    let key = ev.keystroke.key.as_str();
                    let handled = match key {
                        "left" | "up" if position > 0 => {
                            window.focus_prev(cx);
                            true
                        }
                        "right" | "down" if position + 1 < timeline_item_count => {
                            window.focus_next(cx);
                            true
                        }
                        "enter" => {
                            key_weak
                                .update(cx, |this, cx| {
                                    this.activate_timeline_a11y_item(&key_item);
                                    cx.notify();
                                })
                                .ok();
                            true
                        }
                        _ => false,
                    };
                    if handled {
                        cx.stop_propagation();
                    }
                })
                .into_any_element()
            })
            .collect::<Vec<_>>();
        let entity = cx.entity();
        let tl_cell = self.tl_bounds.clone();
        let ent_move = entity.clone();
        let canvas_el = canvas(
            move |b, window, _| {
                let old = tl_cell.replace(b);
                if old.size != b.size {
                    window.refresh();
                }
                b
            },
            move |_, bounds, window, _| {
                ui::paint_timeline(window, bounds, &data, &p);
                let ent = ent_move.clone();
                window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                    if phase != DispatchPhase::Bubble
                        || ev.pressed_button != Some(MouseButton::Left)
                    {
                        return;
                    }
                    ent.update(cx, |this, cx| this.on_drag_move(ev.position, cx));
                });
                let ent = ent_move.clone();
                window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
                    if phase != DispatchPhase::Bubble || ev.button != MouseButton::Left {
                        return;
                    }
                    ent.update(cx, |this, cx| this.on_drag_up(cx));
                });
            },
        )
        .absolute()
        .size_full();

        let lane_row = |label: &'static str, color: Hsla, y: f32, h: f32| {
            h_flex()
                .absolute()
                .left(px(0.))
                .top(px(y))
                .h(px(h))
                .w(px(96.))
                .items_center()
                .gap(px(8.))
                .child(if color == p.label_3 {
                    div().w(px(8.))
                } else {
                    div().w(px(8.)).h(px(8.)).rounded(px(2.)).bg(color)
                })
                .child(
                    div()
                        .text_size(theme::T12)
                        .text_color(p.label_3)
                        .child(label),
                )
        };
        let lane_head = div()
            .absolute()
            .left(px(0.))
            .top(px(0.))
            .w(px(96.))
            .h(px(204.))
            .child(lane_row("クリップ", p.label_3, CLIP_Y, CLIP_H))
            .child(lane_row("キル / シーン", p.kill, KILL_Y, KILL_H))
            .child(lane_row("ビート", p.beat_bar, BEAT_Y, BEAT_H))
            .child(lane_row("BGM", p.wave_on, BGM_Y, BGM_H));
        let clip_text: Vec<AnyElement> = label_data
            .iter()
            .filter_map(|clip| {
                let f0 = ((clip.start - view_start) / view_len) as f32;
                let f1 = ((clip.start + clip.duration - view_start) / view_len) as f32;
                if f1 < 0.0 || f0 > 1.0 {
                    return None;
                }
                let x = x_at(clip.start.max(view_start)) + 8.0;
                Some(
                    div()
                        .absolute()
                        .left(px(x))
                        .top(px(CLIP_Y + CLIP_H - 21.0))
                        .text_size(theme::T12)
                        .font_weight(theme::W500)
                        .text_color(theme::rgba(255, 255, 255, 0.95))
                        .child(format!("{}・{:.1}s", clip.label, clip.duration))
                        .into_any_element(),
                )
            })
            .collect();
        let playhead_x = x_at(self.model.playhead());
        let playhead_label_x = (playhead_x - 32.0).clamp(96.0, (overlay_w - 64.0).max(96.0));
        let playhead_label = div()
            .absolute()
            .left(px(playhead_label_x))
            .top(px(0.))
            .w(px(64.))
            .h(px(20.))
            .flex()
            .items_center()
            .justify_center()
            .font_family(theme::MONO)
            .text_size(theme::T12)
            .font_weight(theme::W500)
            .text_color(p.inv_fg)
            .child(format_time(self.model.playhead(), true))
            .into_any_element();
        let mut measure_label_elements = Vec::new();
        let mut measure_index = 0usize;
        for marker in self
            .model
            .markers()
            .iter()
            .filter(|marker| marker.kind == hl_editlist::MarkerKind::Downbeat)
        {
            measure_index += 1;
            if measure_index % 4 != 1 {
                continue;
            }
            let f = ((marker.at.seconds() - view_start) / view_len) as f32;
            if (0.0..=1.0).contains(&f) {
                measure_label_elements.push(
                    div()
                        .absolute()
                        .left(px(x_at(marker.at.seconds()) + 4.0))
                        .top(px(BEAT_Y + 8.0))
                        .font_family(theme::MONO)
                        .text_size(theme::T12)
                        .text_color(p.label_3)
                        .child(measure_index.to_string())
                        .into_any_element(),
                );
            }
        }

        let mut ruler_label_elements = Vec::new();
        let ruler_step = ui::timeline_ruler_step(view_len, graph_w);
        let first_tick = (view_start / ruler_step).floor() as i64;
        let last_tick = ((view_start + view_len) / ruler_step).ceil() as i64;
        for tick in first_tick..=last_tick {
            let time = tick as f64 * ruler_step;
            let x = x_at(time);
            if x < 96.0 || x > overlay_w - 40.0 {
                continue;
            }
            let pill_right = playhead_label_x + 64.0;
            if x < pill_right && x + 42.0 > playhead_label_x {
                continue;
            }
            let text = if ruler_step < 1.0 {
                format!("{time:.1}")
            } else {
                format_time(time, false)
            };
            ruler_label_elements.push(
                div()
                    .absolute()
                    .left(px(x + 3.0))
                    .top(px(0.))
                    .font_family(theme::MONO)
                    .text_size(theme::T12)
                    .text_color(p.label_3)
                    .child(text)
                    .into_any_element(),
            );
        }

        let header = h_flex()
            .h(px(32.))
            .px(px(12.))
            .gap(px(8.))
            .items_center()
            .child(
                div()
                    .text_size(theme::T14)
                    .font_weight(theme::W500)
                    .child("タイムライン"),
            )
            .child(
                div()
                    .text_size(theme::T12)
                    .text_color(p.label_3)
                    .text_ellipsis()
                    .child(if self.notice.is_empty() {
                        format!(
                            "{} クリップ・{} 拍",
                            self.model.video_clips().len(),
                            self.model.markers().len()
                        )
                    } else {
                        self.notice.clone()
                    }),
            )
            .child(div().flex_1())
            .child(self.mini_button(
                "clip-left",
                "←",
                self.model.selected_clip().is_some_and(|i| i > 0),
                cx,
                |this, _, cx| {
                    if let Some(i) = this.model.selected_clip() {
                        this.model
                            .apply_edit(crate::model::Edit::ReorderClip(i, i - 1));
                    }
                    cx.notify();
                },
            ))
            .child(
                self.mini_button(
                    "clip-right",
                    "→",
                    self.model
                        .selected_clip()
                        .is_some_and(|i| i + 1 < self.model.video_clips().len()),
                    cx,
                    |this, _, cx| {
                        if let Some(i) = this.model.selected_clip() {
                            this.model
                                .apply_edit(crate::model::Edit::ReorderClip(i, i + 1));
                        }
                        cx.notify();
                    },
                ),
            )
            .child(self.mini_button(
                "split",
                "分割",
                self.model.clip_at_time(self.model.playhead()).is_some(),
                cx,
                |this, _, cx| {
                    this.model.split_clip_at(this.model.playhead());
                    this.request_preview();
                    cx.notify();
                },
            ))
            .child(self.mini_button(
                "marker-lane-expand",
                if self.marker_lane_expanded {
                    "マーカー縮小"
                } else {
                    "マーカー拡大"
                },
                true,
                cx,
                |this, _, cx| {
                    this.marker_lane_expanded = !this.marker_lane_expanded;
                    cx.notify();
                },
            ))
            .child(self.mini_button("zoom-out", "−", true, cx, |this, _, cx| {
                this.model.zoom_at(2.0, this.model.playhead());
                cx.notify();
            }))
            .child(self.mini_button("zoom-in", "+", true, cx, |this, _, cx| {
                this.model.zoom_at(0.5, this.model.playhead());
                cx.notify();
            }))
            .into_any_element();

        self.panel(
            v_flex()
                .size_full()
                .child(header)
                .child(
                    div().flex_1().min_h_0().px(px(12.)).pb(px(12.)).child(
                        div()
                            .id("timeline-body")
                            .role(Role::List)
                            .accessibility_id("hl.timeline")
                            .aria_label("タイムライン")
                            .relative()
                            .size_full()
                            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                                let delta = ev.delta.pixel_delta(px(16.));
                                let (dx, dy) = (f32::from(delta.x), f32::from(delta.y));
                                if ev.modifiers.shift || dx.abs() > dy.abs() {
                                    let w =
                                        f32::from(this.tl_bounds.get().size.width).max(1.0) as f64;
                                    let amount = if dx.abs() > dy.abs() { dx } else { dy } as f64;
                                    this.model
                                        .pan_view_seconds(-amount / w * this.model.view_len());
                                    this.model.clamp_view();
                                } else {
                                    let b = this.tl_bounds.get();
                                    let x = f32::from(ev.position.x - b.origin.x);
                                    let t = this.timeline_time_at(x);
                                    this.model.zoom_at((1.0015f64).powf(-dy as f64), t);
                                }
                                cx.notify();
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, ev, window, cx| {
                                    this.on_timeline_down(ev, window, cx)
                                }),
                            )
                            .child(canvas_el)
                            .child(lane_head)
                            .children(clip_text)
                            .children(ruler_label_elements)
                            .child(playhead_label)
                            .children(measure_label_elements)
                            .children(timeline_a11y_elements)
                            .into_any_element(),
                    ),
                )
                .into_any_element(),
        )
    }
}
