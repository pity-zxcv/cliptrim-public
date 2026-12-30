use crate::app::*;

impl HlAppView {
    pub(in crate::app) fn render_audio_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.pal;
        let selected = self.model.selected_audio_track();
        let mut list: Vec<AnyElement> = Vec::new();
        for (i, track) in self.model.audio_tracks().iter().enumerate() {
            let active = selected == Some(i);
            let duration = self.audio_effective_duration(i);
            let track_key = crate::accessibility::automation_key(&track.id);
            let row = div()
                .id(format!("audio-track-{track_key}"))
                .role(Role::ListItem)
                .accessibility_id(format!("hl.audio-track.{track_key}"))
                .aria_label(format!(
                    "{}・{:.1} 秒・音量 {:.2} 倍",
                    track.id, duration, track.volume
                ))
                .aria_selected(active)
                .focusable()
                .tab_stop(true)
                .h(px(28.))
                .px(px(8.))
                .rounded(theme::R8)
                .flex()
                .items_center()
                .justify_between()
                .cursor_pointer()
                .bg(if active { p.fill } else { p.bg })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.model.set_selected_audio_track(Some(i));
                    this.selected_ducking = 0;
                    cx.notify();
                }))
                .child(
                    div()
                        .text_size(theme::T12)
                        .text_color(p.label)
                        .child(format!("{}  {:.1}s", track.id, duration)),
                )
                .child(
                    div()
                        .text_size(theme::T12)
                        .text_color(p.label_3)
                        .child(format!("{:.2}x", track.volume)),
                )
                .into_any_element();
            list.push(row);
        }
        if list.is_empty() {
            list.push(
                div()
                    .text_size(theme::T12)
                    .text_color(p.label_3)
                    .child("音声トラックはまだありません")
                    .into_any_element(),
            );
        }

        let mut panel = v_flex()
            .gap(px(8.))
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(theme::T14)
                            .font_weight(theme::W500)
                            .child("音声"),
                    )
                    .child(
                        self.button("add-audio", "追加", false, true, cx, |this, _, cx| {
                            this.audio_file_dialog(cx);
                        }),
                    ),
            )
            .child(
                v_flex()
                    .id("audio-track-list")
                    .role(Role::List)
                    .accessibility_id("hl.audio-track-list")
                    .aria_label("音声トラック")
                    .gap(px(4.))
                    .children(list),
            );

        let Some(index) = selected else {
            return panel.into_any_element();
        };
        let Some(track) = self.model.audio_tracks().get(index).cloned() else {
            return panel.into_any_element();
        };
        let effective = self.audio_effective_duration(index);

        panel = panel
            .child(
                div()
                    .pt(px(4.))
                    .text_size(theme::T12)
                    .text_color(p.label_3)
                    .child(format!("選択: {}", track.id)),
            )
            .child(self.stepper_row(
                "audio-start",
                "開始",
                format!("{:.2}s", track.start.seconds()),
                0.1,
                true,
                cx,
                move |this, delta| {
                    if let Some(current) = this.model.audio_tracks().get(index) {
                        let t = current.start.seconds() + delta;
                        this.model
                            .apply_edit(crate::model::Edit::MoveAudioTrack(index, t));
                    }
                },
            ))
            .child(
                h_flex()
                    .gap(px(4.))
                    .child(self.mini_button(
                        "audio-start-input",
                        "開始を数値入力",
                        true,
                        cx,
                        move |this, window, cx| {
                            this.focus.focus(window, cx);
                            this.numeric_input = Some(NumericInput {
                                target: NumericInputTarget::AudioStart(index),
                                text: String::new(),
                            });
                            cx.notify();
                        },
                    ))
                    .child(
                        div()
                            .text_size(theme::T12)
                            .font_family(theme::MONO)
                            .text_color(if self.numeric_input.is_some() {
                                p.label
                            } else {
                                p.label_3
                            })
                            .child(
                                self.numeric_input
                                    .as_ref()
                                    .filter(|input| {
                                        input.target == NumericInputTarget::AudioStart(index)
                                    })
                                    .map(|input| format!("入力中 {}_", input.text))
                                    .unwrap_or_else(|| "Enter で確定・Esc で取消".to_string()),
                            ),
                    ),
            )
            .child(self.stepper_row(
                "audio-source",
                "ソース",
                format!("{:.2}s", track.source_start.seconds()),
                0.1,
                true,
                cx,
                move |this, delta| {
                    if let Some(current) = this.model.audio_tracks().get(index) {
                        let t = current.source_start.seconds() + delta;
                        this.model
                            .apply_edit(crate::model::Edit::SetAudioSourceStart(index, t));
                    }
                },
            ))
            .child(self.stepper_row(
                "audio-duration",
                "長さ",
                format!("{:.2}s", effective),
                0.5,
                true,
                cx,
                move |this, delta| {
                    if let Some(current) = this.model.audio_tracks().get(index).cloned() {
                        let base = this.audio_effective_duration(index);
                        let _ = current;
                        this.model.apply_edit(crate::model::Edit::SetAudioDuration(
                            index,
                            Some((base + delta).max(0.1)),
                        ));
                    }
                },
            ))
            .child(
                h_flex()
                    .h(px(28.))
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .w(px(84.))
                            .text_size(theme::T12)
                            .text_color(p.label_2)
                            .child("トリム"),
                    )
                    .child(self.mini_button(
                        "audio-duration-clear",
                        "全体",
                        track.duration.is_some(),
                        cx,
                        move |this, _, cx| {
                            this.model
                                .apply_edit(crate::model::Edit::SetAudioDuration(index, None));
                            cx.notify();
                        },
                    ))
                    .child(div().text_size(theme::T12).text_color(p.label_3).child(
                        if track.duration.is_some() {
                            "長さを固定"
                        } else {
                            "ファイル終端まで"
                        },
                    )),
            )
            .child(self.stepper_row(
                "audio-volume",
                "音量",
                format!("{:.2}x", track.volume),
                0.1,
                true,
                cx,
                move |this, delta| {
                    if let Some(current) = this.model.audio_tracks().get(index) {
                        this.model.apply_edit(crate::model::Edit::SetAudioVolume(
                            index,
                            current.volume + delta,
                        ));
                    }
                },
            ))
            .child(self.stepper_row(
                "audio-fade-in",
                "フェードイン",
                format!("{:.2}s", track.fade_in.seconds()),
                0.1,
                true,
                cx,
                move |this, delta| {
                    if let Some(current) = this.model.audio_tracks().get(index) {
                        this.model.apply_edit(crate::model::Edit::SetAudioFades(
                            index,
                            current.fade_in.seconds() + delta,
                            current.fade_out.seconds(),
                        ));
                    }
                },
            ))
            .child(self.stepper_row(
                "audio-fade-out",
                "フェードアウト",
                format!("{:.2}s", track.fade_out.seconds()),
                0.1,
                true,
                cx,
                move |this, delta| {
                    if let Some(current) = this.model.audio_tracks().get(index) {
                        this.model.apply_edit(crate::model::Edit::SetAudioFades(
                            index,
                            current.fade_in.seconds(),
                            current.fade_out.seconds() + delta,
                        ));
                    }
                },
            ));

        let ducking_len = track.ducking.len();
        if self.selected_ducking >= ducking_len {
            self.selected_ducking = ducking_len.saturating_sub(1);
        }
        let selected_duck = self.selected_ducking;
        let mut duck_rows: Vec<AnyElement> = Vec::new();
        for (di, region) in track.ducking.iter().enumerate() {
            let active = di == selected_duck;
            duck_rows.push(
                div()
                    .id(("duck", di))
                    .h(px(24.))
                    .px(px(6.))
                    .rounded(theme::R8)
                    .flex()
                    .items_center()
                    .justify_between()
                    .cursor_pointer()
                    .bg(if active { p.fill } else { p.bg })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected_ducking = di;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .font_family(theme::MONO)
                            .text_size(theme::T12)
                            .child(format!(
                                "{:.2}s +{:.2}s ×{:.2}",
                                region.start.seconds(),
                                region.duration.seconds(),
                                region.gain
                            )),
                    )
                    .child(
                        div()
                            .text_size(theme::T12)
                            .text_color(p.label_3)
                            .child("選ぶ"),
                    )
                    .into_any_element(),
            );
        }
        panel = panel.child(
            v_flex()
                .gap(px(4.))
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(theme::T12)
                                .text_color(p.label_2)
                                .child("ダッキング"),
                        )
                        .child(self.mini_button(
                            "duck-add",
                            "追加",
                            true,
                            cx,
                            move |this, _, cx| {
                                let at = this.model.playhead();
                                if this
                                    .model
                                    .add_ducking_region(index, at, 2.0, 0.25)
                                    .is_some()
                                {
                                    this.selected_ducking = this
                                        .model
                                        .audio_tracks()
                                        .get(index)
                                        .map(|t| t.ducking.len().saturating_sub(1))
                                        .unwrap_or(0);
                                }
                                cx.notify();
                            },
                        )),
                )
                .children(duck_rows),
        );

        if let Some(region) = track.ducking.get(selected_duck).copied() {
            panel = panel
                .child(self.stepper_row(
                    "duck-start",
                    "開始",
                    format!("{:.2}s", region.start.seconds()),
                    0.1,
                    true,
                    cx,
                    move |this, delta| {
                        if let Some(r) = this
                            .model
                            .audio_tracks()
                            .get(index)
                            .and_then(|t| t.ducking.get(selected_duck))
                        {
                            this.model
                                .apply_edit(crate::model::Edit::UpdateDuckingRegion(
                                    index,
                                    selected_duck,
                                    r.start.seconds() + delta,
                                    r.duration.seconds(),
                                    r.gain,
                                ));
                        }
                    },
                ))
                .child(self.stepper_row(
                    "duck-duration",
                    "長さ",
                    format!("{:.2}s", region.duration.seconds()),
                    0.1,
                    true,
                    cx,
                    move |this, delta| {
                        if let Some(r) = this
                            .model
                            .audio_tracks()
                            .get(index)
                            .and_then(|t| t.ducking.get(selected_duck))
                        {
                            this.model
                                .apply_edit(crate::model::Edit::UpdateDuckingRegion(
                                    index,
                                    selected_duck,
                                    r.start.seconds(),
                                    r.duration.seconds() + delta,
                                    r.gain,
                                ));
                        }
                    },
                ))
                .child(self.stepper_row(
                    "duck-gain",
                    "音量",
                    format!("{:.2}x", region.gain),
                    0.05,
                    true,
                    cx,
                    move |this, delta| {
                        if let Some(r) = this
                            .model
                            .audio_tracks()
                            .get(index)
                            .and_then(|t| t.ducking.get(selected_duck))
                        {
                            this.model
                                .apply_edit(crate::model::Edit::UpdateDuckingRegion(
                                    index,
                                    selected_duck,
                                    r.start.seconds(),
                                    r.duration.seconds(),
                                    r.gain + delta,
                                ));
                        }
                    },
                ))
                .child(self.button(
                    "duck-remove",
                    "ダッキングを削除",
                    false,
                    true,
                    cx,
                    move |this, _, cx| {
                        this.model
                            .apply_edit(crate::model::Edit::RemoveDuckingRegion(
                                index,
                                selected_duck,
                            ));
                        this.selected_ducking = 0;
                        cx.notify();
                    },
                ));
        }

        panel
            .child(self.button(
                "audio-remove",
                "音声トラックを削除",
                false,
                true,
                cx,
                move |this, _, cx| {
                    this.model
                        .apply_edit(crate::model::Edit::RemoveAudioTrack(index));
                    cx.notify();
                },
            ))
            .into_any_element()
    }
}
