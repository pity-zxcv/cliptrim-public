use crate::app::*;

impl HlAppView {
    pub(in crate::app) fn speed_paint_data(&self) -> Option<SpeedPaint> {
        let clip_index = self.model.selected_clip()?;
        let clip = self.model.video_clips().get(clip_index)?;
        let duration = EditorModel::clip_output_duration(clip);
        let mut samples = Vec::new();
        for i in 0..=120 {
            let t = duration * i as f64 / 120.0;
            samples.push((t, clip.time_map.speed_at(t)));
        }
        let keys = clip
            .time_map
            .keyframes
            .iter()
            .enumerate()
            .map(|(i, k)| SpeedKeyPaint {
                t: clip.time_map.output_time_for_curve(k.t.seconds()),
                speed: k.speed,
                selected: self.selected_speed_key == Some(i),
            })
            .collect();
        let local = self
            .model
            .clip_at_time(self.model.playhead())
            .and_then(|(i, _, local, _)| (i == clip_index).then_some(local));
        Some(SpeedPaint {
            duration,
            samples,
            keys,
            source_fps: self.model.source_of(clip_index)?.fps,
            output_fps: self.model.output_fps(),
            playhead_local: local,
        })
    }

    pub(in crate::app) fn render_speed(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.pal;
        let data = self.speed_paint_data();
        let entity = cx.entity();
        let speed_cell = self.speed_bounds.clone();
        let content: AnyElement = if let Some(data) = data {
            let duration = data.duration;
            let canvas_el = canvas(
                move |b, window, _| {
                    let old = speed_cell.replace(b);
                    if old.size != b.size {
                        window.refresh();
                    }
                    b
                },
                move |_, bounds, window, _| {
                    ui::paint_speed_graph(window, bounds, &data, &p);
                    let ent = entity.clone();
                    window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                        if phase != DispatchPhase::Bubble
                            || ev.pressed_button != Some(MouseButton::Left)
                        {
                            return;
                        }
                        ent.update(cx, |this, cx| this.on_drag_move(ev.position, cx));
                    });
                    let ent = entity.clone();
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
            let key_count = self
                .model
                .selected_clip()
                .and_then(|i| self.model.video_clips().get(i))
                .map(|c| c.time_map.keyframes.len())
                .unwrap_or(0);
            let can_delete = self
                .selected_speed_key
                .is_some_and(|i| i > 0 && i < key_count);
            let ease_row = h_flex()
                .h(px(32.))
                .px(px(12.))
                .gap(px(4.))
                .items_center()
                .child(self.mini_button(
                    "key-add",
                    "再生位置にキー",
                    true,
                    cx,
                    |this, _, cx| {
                        if let Some(clip_index) = this.model.selected_clip()
                            && let Some((i, _, local, _)) =
                                this.model.clip_at_time(this.model.playhead())
                            && i == clip_index
                        {
                            let speed = this.model.video_clips()[i].time_map.speed_at(local);
                            this.selected_speed_key = this.model.add_speed_key(i, local, speed);
                        }
                        cx.notify();
                    },
                ))
                .child(self.mini_button(
                    "key-del",
                    "キーを削除",
                    can_delete,
                    cx,
                    |this, _, cx| {
                        if let (Some(c), Some(k)) =
                            (this.model.selected_clip(), this.selected_speed_key)
                        {
                            this.model
                                .apply_edit(crate::model::Edit::DeleteSpeedKey(c, k));
                            this.selected_speed_key = None;
                            this.request_preview();
                        }
                        cx.notify();
                    },
                ))
                .child(div().w(px(8.)))
                .children(self.ease_buttons(cx))
                .child(div().flex_1())
                .child(
                    div()
                        .font_family(theme::MONO)
                        .text_size(theme::T12)
                        .text_color(p.label_3)
                        .child(format!("クリップ {:.2} 秒", duration)),
                )
                .into_any_element();
            v_flex()
                .size_full()
                .child(
                    h_flex()
                        .h(px(32.))
                        .px(px(12.))
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .text_size(theme::T14)
                                .font_weight(theme::W500)
                                .child("速度"),
                        )
                        .child(self.effective_fps_label()),
                )
                .child(ease_row)
                .child(
                    div().flex_1().min_h_0().px(px(12.)).pb(px(12.)).child(
                        div()
                            .id("speed-body")
                            .relative()
                            .size_full()
                            .rounded(theme::R12)
                            .overflow_hidden()
                            .bg(p.fill)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, ev, window, cx| {
                                    this.on_speed_down(ev, window, cx)
                                }),
                            )
                            .child(canvas_el)
                            .into_any_element(),
                    ),
                )
                .into_any_element()
        } else {
            v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .text_color(p.label_3)
                        .child("クリップを選ぶと速度グラフを表示します"),
                )
                .into_any_element()
        };
        div().size_full().child(content)
    }

    pub(in crate::app) fn ease_buttons(&self, cx: &mut Context<Self>) -> Vec<Stateful<Div>> {
        const ITEMS: [(&str, &str, Ease); 5] = [
            ("ease-hold", "hold", Ease::Hold),
            ("ease-linear", "linear", Ease::Linear),
            ("ease-smooth", "smooth", Ease::Smooth),
            ("ease-in", "easeIn", Ease::EaseIn),
            ("ease-out", "easeOut", Ease::EaseOut),
        ];
        ITEMS
            .into_iter()
            .map(|(id, label, ease)| {
                self.mini_button(
                    id,
                    label,
                    self.selected_speed_key.is_some(),
                    cx,
                    move |this, _, cx| {
                        if let (Some(c), Some(k)) =
                            (this.model.selected_clip(), this.selected_speed_key)
                        {
                            this.model
                                .apply_edit(crate::model::Edit::SetSpeedKeyEase(c, k, ease));
                            this.request_preview();
                        }
                        cx.notify();
                    },
                )
            })
            .collect()
    }
}
