use crate::app::*;

impl HlAppView {
    pub(in crate::app) fn render_markers_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.pal;
        let onsets = self.audio_output_onsets();
        let selected = self.model.selected_marker_indices();
        let has_selection = !selected.is_empty();
        let frame_ms = 1000.0 / self.model.output_fps();
        let mut rows: Vec<AnyElement> = Vec::new();
        for index in selected.iter().copied().take(8) {
            let Some(marker) = self.model.markers().get(index) else {
                continue;
            };
            let deviation = marker_deviation_ms(marker.at.seconds(), &onsets);
            let level = deviation.map(|ms| marker_deviation_level(ms, self.model.output_fps()));
            let color = match level {
                Some(crate::model::MarkerDeviationLevel::Green) => theme::rgba(70, 190, 110, 1.0),
                Some(crate::model::MarkerDeviationLevel::Yellow) => theme::rgba(225, 175, 55, 1.0),
                Some(crate::model::MarkerDeviationLevel::Red) => theme::rgba(225, 85, 80, 1.0),
                None => p.label_3,
            };
            rows.push(
                h_flex()
                    .h(px(24.))
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .font_family(theme::MONO)
                            .text_size(theme::T12)
                            .child(format!("{}  {:.3}s", marker.id, marker.at.seconds())),
                    )
                    .child(
                        div()
                            .font_family(theme::MONO)
                            .text_size(theme::T12)
                            .text_color(color)
                            .child(
                                deviation
                                    .map(|ms| format!("{ms:+.1}ms"))
                                    .unwrap_or_else(|| "--".to_string()),
                            ),
                    )
                    .into_any_element(),
            );
        }
        if rows.is_empty() {
            rows.push(
                div()
                    .text_size(theme::T12)
                    .text_color(p.label_3)
                    .child("マーカーを選ぶとずれを表示します")
                    .into_any_element(),
            );
        }

        let kind = self.marker_kind;
        v_flex()
            .gap(px(8.))
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(theme::T14)
                            .font_weight(theme::W500)
                            .child("マーカー"),
                    )
                    .child(self.button(
                        "marker-add",
                        "追加",
                        false,
                        true,
                        cx,
                        move |this, _, cx| {
                            let at = this.model.playhead();
                            this.model.add_marker(at, kind);
                            cx.notify();
                        },
                    )),
            )
            .child(
                h_flex().gap(px(4.)).children(
                    [
                        ("downbeat", MarkerKind::Downbeat),
                        ("snare", MarkerKind::Snare),
                        ("bassDrop", MarkerKind::BassDrop),
                        ("manual", MarkerKind::Manual),
                    ]
                    .into_iter()
                    .enumerate()
                    .map(|(i, (label, k))| {
                        self.choice_button(
                            ("marker-kind", i),
                            label,
                            self.marker_kind == k,
                            true,
                            cx,
                            move |this, _, cx| {
                                this.marker_kind = k;
                                if !this.model.selected_marker_indices().is_empty() {
                                    this.model
                                        .apply_edit(crate::model::Edit::SetSelectedMarkerKind(k));
                                }
                                cx.notify();
                            },
                        )
                        .into_any_element()
                    })
                    .collect::<Vec<_>>(),
                ),
            )
            .child(self.stepper_row(
                "marker-frame",
                "移動",
                format!("±1f ({frame_ms:.1}ms)"),
                1.0,
                has_selection,
                cx,
                move |this, frames| {
                    this.model
                        .apply_edit(crate::model::Edit::MoveSelectedMarkersFrames(frames as i32));
                },
            ))
            .child(
                h_flex()
                    .gap(px(4.))
                    .child(self.button(
                        "marker-delete",
                        "削除",
                        false,
                        has_selection,
                        cx,
                        |this, _, cx| {
                            this.model
                                .apply_edit(crate::model::Edit::DeleteSelectedMarkers);
                            cx.notify();
                        },
                    ))
                    .child(self.button(
                        "marker-clear",
                        "選択解除",
                        false,
                        has_selection,
                        cx,
                        |this, _, cx| {
                            this.model.clear_marker_selection();
                            cx.notify();
                        },
                    )),
            )
            .child(
                div()
                    .text_size(theme::T12)
                    .text_color(p.label_3)
                    .child(format!(
                        "オンセット候補 {} 件・Ctrl で複数選択",
                        onsets.len()
                    )),
            )
            .child(v_flex().gap(px(4.)).children(rows))
            .into_any_element()
    }
}
