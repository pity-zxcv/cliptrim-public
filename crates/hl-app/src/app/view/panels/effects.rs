use crate::app::*;

impl HlAppView {
    pub(in crate::app) fn render_effects_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.pal;
        let selected_clip = self.model.selected_clip();
        let selected_effect = self
            .selected_impact
            .filter(|(clip, _)| Some(*clip) == selected_clip)
            .map(|(_, effect)| effect);
        let mut rows: Vec<AnyElement> = Vec::new();
        if let Some(clip_index) = selected_clip
            && let Some(clip) = self.model.video_clips().get(clip_index)
        {
            for (ei, effect) in clip.effects.iter().enumerate() {
                let hl_editlist::Effect::Impact { at, intensity, .. } = effect;
                let active = selected_effect == Some(ei);
                rows.push(
                    div()
                        .id(("impact", ei))
                        .h(px(24.))
                        .px(px(6.))
                        .rounded(theme::R8)
                        .flex()
                        .items_center()
                        .justify_between()
                        .cursor_pointer()
                        .bg(if active { p.fill } else { p.bg })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.selected_impact = Some((clip_index, ei));
                            cx.notify();
                        }))
                        .child(
                            div()
                                .font_family(theme::MONO)
                                .text_size(theme::T12)
                                .child(format!("impact  {:.2}s", at.seconds())),
                        )
                        .child(
                            div()
                                .text_size(theme::T12)
                                .text_color(p.label_3)
                                .child(format!("{:.0}%", intensity * 100.0)),
                        )
                        .into_any_element(),
                );
            }
        }
        if rows.is_empty() {
            rows.push(
                div()
                    .text_size(theme::T12)
                    .text_color(p.label_3)
                    .child("クリップを選ぶと impact を表示します")
                    .into_any_element(),
            );
        }

        let density_report = self.model.effect_density_report();
        let has_target = selected_clip.is_some()
            || self.selected_kill.is_some()
            || self.kill_for_selected_clip().is_some();
        let grade_buttons = [
            ("通常", KillGrade::Normal),
            ("マルチ", KillGrade::Multi),
            ("クラッチ", KillGrade::Clutch),
            ("最終", KillGrade::Final),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (label, grade))| {
            self.choice_button(
                ("style-grade", i),
                label,
                self.style_grade == grade,
                true,
                cx,
                move |this, _, cx| {
                    this.style_grade = grade;
                    cx.notify();
                },
            )
            .into_any_element()
        })
        .collect::<Vec<_>>();
        let mut style_rows: Vec<AnyElement> = Vec::new();
        let style_entries = self
            .style_library
            .styles
            .iter()
            .enumerate()
            .map(|(i, style)| {
                (
                    i,
                    style.name.clone(),
                    crate::accessibility::automation_key(&style.name),
                )
            })
            .collect::<Vec<_>>();
        for pair in style_entries.chunks(2) {
            let buttons =
                pair.iter()
                    .map(|(i, name, key)| {
                        let index = *i;
                        let curve = self
                            .style_library
                            .styles
                            .get(index)
                            .map(|style| style_curve_samples(&style.speed_curve, 18))
                            .unwrap_or_default();
                        let curve_color = p.accent;
                        let label = name.clone();
                        let element_id = format!("style-apply-{key}");
                        let mut el = div()
                            .id(element_id.clone())
                            .role(Role::Button)
                            .accessibility_id(format!("hl.{element_id}"))
                            .aria_label(label.clone())
                            .h(px(32.))
                            .px(px(6.))
                            .rounded(theme::R8)
                            .bg(p.fill)
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div().w(px(48.)).h(px(20.)).child(
                                    canvas(
                                        |_, _, _| {},
                                        move |b, _, window, _| {
                                            ui::paint_sparkline(window, b, &curve, curve_color);
                                        },
                                    )
                                    .size_full(),
                                ),
                            )
                            .child(div().text_size(theme::T12).child(label));
                        if has_target {
                            el = el.focusable().tab_stop(true).cursor_pointer().on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.apply_highlight_style(index);
                                    cx.notify();
                                }),
                            );
                        } else {
                            el = el.opacity(0.4);
                        }
                        el.into_any_element()
                    })
                    .collect::<Vec<_>>();
            style_rows.push(h_flex().gap(px(4.)).children(buttons).into_any_element());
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
                            .child("演出"),
                    )
                    .child(self.button(
                        "impact-add",
                        "追加",
                        false,
                        selected_clip.is_some(),
                        cx,
                        |this, _, cx| {
                            let playhead = this.model.playhead();
                            if let Some((clip, _, local, _)) = this.model.clip_at_time(playhead) {
                                this.model.set_selected_clip(Some(clip));
                                if let Some(effect) = this.model.add_impact(clip, local) {
                                    this.selected_impact = Some((clip, effect));
                                    this.request_preview();
                                }
                            }
                            cx.notify();
                        },
                    )),
            )
            .child(
                div()
                    .text_size(theme::T12)
                    .text_color(p.label_3)
                    .child(format!(
                        "密度 {:.1}/10秒・shake {:.1}・flash {:.1}・速度 {:.1}",
                        density_report.effects_per_10_seconds,
                        density_report.shakes_per_10_seconds,
                        density_report.flashes_per_10_seconds,
                        density_report.speed_changes_per_10_seconds
                    )),
            )
            .child(
                div()
                    .h(px(168.))
                    .flex_shrink_0()
                    .child(self.render_speed(cx).into_any_element()),
            )
            .child(
                div()
                    .pt(px(4.))
                    .text_size(theme::T12)
                    .text_color(p.label_2)
                    .child("型"),
            )
            .child(h_flex().gap(px(4.)).children(grade_buttons))
            .child(
                v_flex()
                    .id("style-list")
                    .role(Role::List)
                    .accessibility_id("hl.style-list")
                    .aria_label("型一覧")
                    .gap(px(4.))
                    .children(style_rows),
            )
            .child(
                h_flex()
                    .gap(px(4.))
                    .child(self.mini_button(
                        "style-open",
                        "型を開く",
                        true,
                        cx,
                        |this, _, cx| this.open_style_dialog(cx),
                    ))
                    .child(self.mini_button(
                        "style-save",
                        "型を保存",
                        true,
                        cx,
                        |this, _, cx| this.save_style_dialog(cx),
                    )),
            )
            .child(v_flex().gap(px(4.)).children(rows));

        let Some(clip_index) = selected_clip else {
            return panel.into_any_element();
        };
        let Some(effect_index) = selected_effect else {
            return panel.into_any_element();
        };
        let Some(clip) = self.model.video_clips().get(clip_index) else {
            return panel.into_any_element();
        };
        let Some(hl_editlist::Effect::Impact {
            at,
            punch,
            punch_kind,
            shake,
            flash,
            intensity,
            ..
        }) = clip.effects.get(effect_index)
        else {
            return panel.into_any_element();
        };
        let values = (*punch, *shake, *flash, *intensity);
        let at = at.seconds();
        let kind = *punch_kind;

        panel = panel
            .child(self.stepper_row(
                "impact-at",
                "時刻",
                format!("{at:.2}s"),
                0.1,
                true,
                cx,
                move |this, delta| {
                    if let Some(effect) = this
                        .model
                        .video_clips()
                        .get(clip_index)
                        .and_then(|c| c.effects.get(effect_index))
                    {
                        let hl_editlist::Effect::Impact { at, .. } = effect;
                        this.model.apply_edit(crate::model::Edit::MoveImpact(
                            clip_index,
                            effect_index,
                            at.seconds() + delta,
                        ));
                        this.request_preview();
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
                            .child("パンチ"),
                    )
                    .child(self.choice_button(
                        ("punch-kind", 0usize),
                        "impact",
                        kind == PunchKind::Impact,
                        true,
                        cx,
                        move |this, _, cx| {
                            this.model
                                .apply_edit(crate::model::Edit::SetImpactPunchKind(
                                    clip_index,
                                    effect_index,
                                    PunchKind::Impact,
                                ));
                            this.request_preview();
                            cx.notify();
                        },
                    ))
                    .child(self.choice_button(
                        ("punch-kind", 1usize),
                        "cinematicPush",
                        kind == PunchKind::CinematicPush,
                        true,
                        cx,
                        move |this, _, cx| {
                            this.model
                                .apply_edit(crate::model::Edit::SetImpactPunchKind(
                                    clip_index,
                                    effect_index,
                                    PunchKind::CinematicPush,
                                ));
                            this.request_preview();
                            cx.notify();
                        },
                    )),
            )
            .child(self.stepper_row(
                "impact-punch",
                "パンチ量",
                format!("{:.2}", values.0),
                0.1,
                true,
                cx,
                move |this, delta| {
                    let v = values;
                    this.model.apply_edit(crate::model::Edit::SetImpactValues(
                        clip_index,
                        effect_index,
                        v.0 + delta,
                        v.1,
                        v.2,
                        v.3,
                    ));
                    this.request_preview();
                },
            ))
            .child(self.stepper_row(
                "impact-shake",
                "シェイク",
                format!("{:.2}", values.1),
                0.1,
                true,
                cx,
                move |this, delta| {
                    let v = values;
                    this.model.apply_edit(crate::model::Edit::SetImpactValues(
                        clip_index,
                        effect_index,
                        v.0,
                        v.1 + delta,
                        v.2,
                        v.3,
                    ));
                    this.request_preview();
                },
            ))
            .child(self.stepper_row(
                "impact-flash",
                "フラッシュ",
                format!("{:.2}", values.2),
                0.1,
                true,
                cx,
                move |this, delta| {
                    let v = values;
                    this.model.apply_edit(crate::model::Edit::SetImpactValues(
                        clip_index,
                        effect_index,
                        v.0,
                        v.1,
                        v.2 + delta,
                        v.3,
                    ));
                    this.request_preview();
                },
            ))
            .child(self.stepper_row(
                "impact-intensity",
                "強さ",
                format!("{:.2}", values.3),
                0.05,
                true,
                cx,
                move |this, delta| {
                    let v = values;
                    this.model.apply_edit(crate::model::Edit::SetImpactValues(
                        clip_index,
                        effect_index,
                        v.0,
                        v.1,
                        v.2,
                        v.3 + delta,
                    ));
                    this.request_preview();
                },
            ))
            .child(self.button(
                "impact-delete",
                "impact を削除",
                false,
                true,
                cx,
                move |this, _, cx| {
                    this.model
                        .apply_edit(crate::model::Edit::DeleteImpact(clip_index, effect_index));
                    this.selected_impact = None;
                    this.request_preview();
                    cx.notify();
                },
            ));
        panel.into_any_element()
    }
}

/// 型の approach/brake/hold/release 値を 0..1 の表示用系列へ写す。
/// 実際の編集では timeMap が使われる。ここは型カードの形状表示専用。
fn style_curve_samples(curve: &hl_editlist::SpeedCurveStyle, count: usize) -> Vec<f32> {
    if count < 2 {
        return Vec::new();
    }
    let brake = curve.brake_seconds.max(0.0);
    let hold = curve.hold_seconds.max(0.0);
    let release = curve.release_seconds.max(0.0);
    let total = (brake + hold + release).max(0.001);
    let max_speed = curve
        .approach_speed
        .max(curve.slow_speed)
        .max(curve.exit_speed)
        .max(0.001);
    (0..count)
        .map(|index| {
            let t = total * index as f64 / (count - 1) as f64;
            let speed = if t < brake {
                let u = if brake == 0.0 { 1.0 } else { t / brake };
                curve.approach_speed + (curve.slow_speed - curve.approach_speed) * u
            } else if t < brake + hold {
                curve.slow_speed
            } else {
                let u = if release == 0.0 {
                    1.0
                } else {
                    (t - brake - hold) / release
                };
                curve.slow_speed + (curve.exit_speed - curve.slow_speed) * u.clamp(0.0, 1.0)
            };
            (speed / max_speed).clamp(0.0, 1.0) as f32
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::style_curve_samples;

    #[test]
    fn style_curve_has_slow_valley_and_exit_recovery() {
        let curve = hl_editlist::SpeedCurveStyle {
            approach_speed: 1.0,
            slow_speed: 0.2,
            exit_speed: 1.4,
            brake_seconds: 1.0,
            hold_seconds: 1.0,
            release_seconds: 2.0,
            brake_ease: hl_editlist::Ease::Linear,
            release_ease: hl_editlist::Ease::EaseOut,
        };
        let samples = style_curve_samples(&curve, 17);
        assert_eq!(samples.len(), 17);
        assert!(samples[0] > samples[8]);
        assert!(samples[16] >= samples[8]);
        assert!(samples.iter().all(|v| (0.0..=1.0).contains(v)));
    }
}
