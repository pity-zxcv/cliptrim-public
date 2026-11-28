use super::*;

impl HlAppView {
    pub(super) fn choice_button(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        active: bool,
        enabled: bool,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let p = self.pal;
        let mut el = div()
            .id(id)
            .h(px(24.))
            .px(px(8.))
            .rounded(theme::R8)
            .flex()
            .items_center()
            .justify_center()
            .text_size(theme::T12)
            .text_color(if active { p.inv_fg } else { p.label })
            .bg(if active { p.inv } else { p.fill })
            .child(label.into());
        if enabled {
            el = el
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)));
        } else {
            el = el.opacity(0.4);
        }
        el
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn stepper_row(
        &self,
        id: &'static str,
        label: &str,
        value: String,
        step: f64,
        enabled: bool,
        cx: &mut Context<Self>,
        on_delta: impl Fn(&mut Self, f64) + 'static,
    ) -> Div {
        let p = self.pal;
        let action = Rc::new(on_delta);
        let minus = action.clone();
        let plus = action.clone();
        h_flex()
            .h(px(28.))
            .items_center()
            .gap(px(4.))
            .child(
                div()
                    .w(px(84.))
                    .text_size(theme::T12)
                    .text_color(p.label_2)
                    .child(label.to_string()),
            )
            .child(
                self.mini_button((id, 1usize), "−", enabled, cx, move |this, _, cx| {
                    minus(this, -step);
                    cx.notify();
                }),
            )
            .child(
                div()
                    .w(px(64.))
                    .text_align(TextAlign::Center)
                    .font_family(theme::MONO)
                    .text_size(theme::T12)
                    .child(value),
            )
            .child(
                self.mini_button((id, 2usize), "+", enabled, cx, move |this, _, cx| {
                    plus(this, step);
                    cx.notify();
                }),
            )
    }

    pub(super) fn render_analysis_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.pal;
        let source_index = self.current_analysis_source_index();
        let active_count = self
            .analysis_status
            .values()
            .filter(|status| status.active)
            .count();
        let queued_count = self
            .analysis_status
            .values()
            .filter(|status| status.queued)
            .count();
        let mut status_lines: Vec<AnyElement> = Vec::new();
        if active_count > 0 || queued_count > 0 {
            status_lines.push(
                div()
                    .text_size(theme::T12)
                    .text_color(p.trim_text)
                    .child(format!("解析中 {active_count} 件・待ち {queued_count} 件"))
                    .into_any_element(),
            );
        }
        let mut rows = source_index
            .map(|index| self.kill_rows_for_source(index))
            .unwrap_or_default();
        let source_status = source_index
            .and_then(|index| {
                let path = self.model.source_path(index)?;
                let key = self.analysis_key_for_text(path);
                if let Some(entry) = self.analysis.get(&key) {
                    let kill = entry
                        .document
                        .events
                        .iter()
                        .filter(|event| analysis::is_kill_event(&event.kind))
                        .count();
                    let scene = entry
                        .document
                        .video
                        .as_ref()
                        .map(|video| video.scene_changes.len())
                        .unwrap_or(0);
                    let cache = if entry.from_cache { "・cache" } else { "" };
                    Some(format!(
                        "解析済み{cache}・キル {kill} 件・シーン {scene} 件"
                    ))
                } else if let Some(status) = self.analysis_status.get(&key) {
                    if let Some(error) = &status.error {
                        Some(format!("解析失敗・{error}"))
                    } else if status.active {
                        Some(format!("解析中・{:.0} 秒", status.elapsed_seconds))
                    } else {
                        Some("解析待ち".to_string())
                    }
                } else {
                    Some("未解析".to_string())
                }
            })
            .unwrap_or_else(|| "素材を選んでください".to_string());
        status_lines.push(
            div()
                .text_size(theme::T12)
                .text_color(p.label_3)
                .child(source_status)
                .into_any_element(),
        );

        rows.sort_by(|a, b| {
            b.confidence
                .total_cmp(&a.confidence)
                .then(a.source_time.total_cmp(&b.source_time))
        });
        let total_count = rows.len();
        let hidden_count = rows
            .iter()
            .filter(|row| row.status == KillReviewStatus::Rejected)
            .count();
        if !self.show_rejected_kills {
            rows.retain(|row| row.status != KillReviewStatus::Rejected);
        }
        let mut row_elements: Vec<AnyElement> = Vec::new();
        for (row_index, row) in rows.iter().take(8).cloned().enumerate() {
            let click_row = row.clone();
            let active = self.selected_kill.as_ref().is_some_and(|selected| {
                selected.source_index == row.source_index
                    && (selected.source_time - row.source_time).abs() < 0.02
            });
            let output = row
                .output_time
                .map(|time| format!("出力 {time:.2}s"))
                .unwrap_or_else(|| "未配置".to_string());
            let label = if row.manual {
                "手動"
            } else if row.kind == "ownKillCandidate" {
                "自分"
            } else {
                "キル"
            };
            row_elements.push(
                div()
                    .id(("kill-row", row_index))
                    .h(px(28.))
                    .px(px(8.))
                    .rounded(theme::R8)
                    .flex()
                    .items_center()
                    .justify_between()
                    .cursor_pointer()
                    .bg(if active { p.fill_3 } else { p.bg })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select_kill_candidate(click_row.clone());
                        cx.notify();
                    }))
                    .child(
                        div()
                            .font_family(theme::MONO)
                            .text_size(theme::T12)
                            .child(format!(
                                "{label} {:.2}s  {:.2}",
                                row.source_time, row.confidence
                            )),
                    )
                    .child(
                        div()
                            .text_size(theme::T12)
                            .text_color(p.label_3)
                            .child(format!("{}・{output}", row.status.label())),
                    )
                    .into_any_element(),
            );
        }
        if row_elements.is_empty() {
            row_elements.push(
                div()
                    .text_size(theme::T12)
                    .text_color(p.label_3)
                    .child("キル候補はまだありません")
                    .into_any_element(),
            );
        }

        let deviation = self.selected_kill_deviation();
        let deviation_color = deviation
            .map(
                |(_, _, ms)| match marker_deviation_level(ms, self.model.output_fps()) {
                    crate::model::MarkerDeviationLevel::Green => p.green,
                    crate::model::MarkerDeviationLevel::Yellow => p.trim,
                    crate::model::MarkerDeviationLevel::Red => p.red,
                },
            )
            .unwrap_or(p.label_3);
        let deviation_text = deviation
            .map(|(kill, marker, ms)| format!("キル {kill:.3}s・拍 {marker:.3}s・ずれ {ms:+.1}ms"))
            .unwrap_or_else(|| "キルと拍マーカーを選ぶとずれを表示します".to_string());
        let has_kill = self.selected_kill.is_some();
        let auditioning = self.playing && self.playback_audition.is_some();
        let cluster_count = self.selected_kill_cluster().len();
        let can_import = !self.audio_output_beats().is_empty();
        let can_align = self.kill_for_selected_clip().is_some() && !self.model.markers().is_empty();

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
                            .child("解析"),
                    )
                    .child(self.button(
                        "analysis-run",
                        "解析",
                        false,
                        true,
                        cx,
                        |this, _, cx| {
                            this.analyze_current_source();
                            cx.notify();
                        },
                    )),
            )
            .children(status_lines)
            .child(self.stepper_row(
                "kill-pre",
                "前の余白",
                format!("{:.1}s", self.kill_pad_before),
                0.5,
                true,
                cx,
                move |this, delta| {
                    this.kill_pad_before = (this.kill_pad_before + delta).clamp(0.0, 10.0);
                },
            ))
            .child(self.stepper_row(
                "kill-post",
                "後の余白",
                format!("{:.1}s", self.kill_pad_after),
                0.5,
                true,
                cx,
                move |this, delta| {
                    this.kill_pad_after = (this.kill_pad_after + delta).clamp(0.0, 10.0);
                },
            ))
            .child(
                h_flex()
                    .gap(px(4.))
                    .child(self.button(
                        "kill-audition",
                        if auditioning { "停止" } else { "試聴" },
                        false,
                        has_kill,
                        cx,
                        |this, _, cx| {
                            this.toggle_kill_audition();
                            cx.notify();
                        },
                    ))
                    .child(self.button(
                        "kill-manual-add",
                        "再生位置をキルに",
                        false,
                        true,
                        cx,
                        |this, _, cx| {
                            this.add_manual_kill_at_playhead();
                            cx.notify();
                        },
                    )),
            )
            .child(
                h_flex()
                    .gap(px(4.))
                    .child(self.mini_button(
                        "kill-unreviewed",
                        "未確認",
                        has_kill,
                        cx,
                        |this, _, cx| {
                            this.set_selected_kill_status(KillReviewStatus::Unreviewed);
                            cx.notify();
                        },
                    ))
                    .child(self.mini_button(
                        "kill-confirm",
                        "確認済み",
                        has_kill,
                        cx,
                        |this, _, cx| {
                            this.set_selected_kill_status(KillReviewStatus::Confirmed);
                            cx.notify();
                        },
                    ))
                    .child(
                        self.mini_button("kill-hold", "保留", has_kill, cx, |this, _, cx| {
                            this.set_selected_kill_status(KillReviewStatus::Hold);
                            cx.notify();
                        }),
                    )
                    .child(self.mini_button(
                        "kill-reject",
                        "却下",
                        has_kill,
                        cx,
                        |this, _, cx| {
                            this.set_selected_kill_status(KillReviewStatus::Rejected);
                            cx.notify();
                        },
                    )),
            )
            .child(
                h_flex()
                    .gap(px(4.))
                    .child(self.mini_button(
                        "kill-group",
                        if cluster_count >= 2 {
                            format!("近い {cluster_count} 件を 1 区間に")
                        } else {
                            "近いキルを 1 区間に".to_string()
                        },
                        cluster_count >= 2,
                        cx,
                        |this, _, cx| {
                            this.create_clip_from_selected_kill_group();
                            cx.notify();
                        },
                    ))
                    .child(self.mini_button(
                        "kill-show-rejected",
                        if self.show_rejected_kills {
                            "却下を隠す"
                        } else {
                            "却下も表示"
                        },
                        true,
                        cx,
                        |this, _, cx| {
                            this.show_rejected_kills = !this.show_rejected_kills;
                            cx.notify();
                        },
                    )),
            )
            .child(
                h_flex()
                    .gap(px(4.))
                    .child(self.button(
                        "kill-make-clip",
                        "クリップを作る",
                        true,
                        has_kill,
                        cx,
                        |this, _, cx| {
                            this.create_clip_from_selected_kill();
                            cx.notify();
                        },
                    ))
                    .child(self.button(
                        "kill-impact",
                        "ここに impact",
                        false,
                        has_kill,
                        cx,
                        |this, _, cx| {
                            this.place_impact_for_selected_kill();
                            cx.notify();
                        },
                    )),
            )
            .child(
                h_flex()
                    .gap(px(4.))
                    .child(self.button(
                        "beat-import",
                        "拍をマーカーへ",
                        false,
                        can_import,
                        cx,
                        |this, _, cx| {
                            this.import_analyzed_beats();
                            cx.notify();
                        },
                    ))
                    .child(self.button(
                        "beat-align",
                        "選択クリップを拍に",
                        false,
                        can_align,
                        cx,
                        |this, _, cx| {
                            this.align_selected_clip_to_nearest_beat();
                            cx.notify();
                        },
                    )),
            )
            .child(
                div()
                    .font_family(theme::MONO)
                    .text_size(theme::T12)
                    .text_color(deviation_color)
                    .child(deviation_text),
            )
            .child(
                div()
                    .text_size(theme::T12)
                    .text_color(p.label_3)
                    .child(format!(
                        "キル候補 {total_count} 件・confidence 上位 8 件・非表示 {hidden_count} 件"
                    )),
            )
            .child(v_flex().gap(px(4.)).children(row_elements))
            .into_any_element()
    }

    pub(super) fn render_audio_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.pal;
        let selected = self.model.selected_audio_track();
        let mut list: Vec<AnyElement> = Vec::new();
        for (i, track) in self.model.audio_tracks().iter().enumerate() {
            let active = selected == Some(i);
            let duration = self.audio_effective_duration(i);
            let row = div()
                .id(("audio-track", i))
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
            .child(v_flex().gap(px(4.)).children(list));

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
                        this.model.move_audio_track(index, t);
                    }
                },
            ))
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
                        this.model.set_audio_source_start(index, t);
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
                        this.model
                            .set_audio_duration(index, Some((base + delta).max(0.1)));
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
                            this.model.set_audio_duration(index, None);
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
                        this.model.set_audio_volume(index, current.volume + delta);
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
                        this.model.set_audio_fades(
                            index,
                            current.fade_in.seconds() + delta,
                            current.fade_out.seconds(),
                        );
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
                        this.model.set_audio_fades(
                            index,
                            current.fade_in.seconds(),
                            current.fade_out.seconds() + delta,
                        );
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
                            this.model.update_ducking_region(
                                index,
                                selected_duck,
                                r.start.seconds() + delta,
                                r.duration.seconds(),
                                r.gain,
                            );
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
                            this.model.update_ducking_region(
                                index,
                                selected_duck,
                                r.start.seconds(),
                                r.duration.seconds() + delta,
                                r.gain,
                            );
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
                            this.model.update_ducking_region(
                                index,
                                selected_duck,
                                r.start.seconds(),
                                r.duration.seconds(),
                                r.gain + delta,
                            );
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
                        this.model.remove_ducking_region(index, selected_duck);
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
                    this.model.remove_audio_track(index);
                    cx.notify();
                },
            ))
            .into_any_element()
    }

    pub(super) fn render_markers_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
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
                                    this.model.set_selected_marker_kind(k);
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
                    this.model.move_selected_markers_frames(frames as i32);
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
                            this.model.delete_selected_markers();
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

    pub(super) fn render_effects_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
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
            .map(|(i, style)| (i, style.name.clone()))
            .collect::<Vec<_>>();
        for pair in style_entries.chunks(2) {
            let buttons = pair
                .iter()
                .map(|(i, name)| {
                    let index = *i;
                    self.mini_button(
                        ("style-apply", index),
                        name.clone(),
                        has_target,
                        cx,
                        move |this, _, cx| {
                            this.apply_highlight_style(index);
                            cx.notify();
                        },
                    )
                    .into_any_element()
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
                    .pt(px(4.))
                    .text_size(theme::T12)
                    .text_color(p.label_2)
                    .child("型"),
            )
            .child(h_flex().gap(px(4.)).children(grade_buttons))
            .child(v_flex().gap(px(4.)).children(style_rows))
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
                        this.model
                            .move_impact(clip_index, effect_index, at.seconds() + delta);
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
                            this.model.set_impact_punch_kind(
                                clip_index,
                                effect_index,
                                PunchKind::Impact,
                            );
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
                            this.model.set_impact_punch_kind(
                                clip_index,
                                effect_index,
                                PunchKind::CinematicPush,
                            );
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
                    this.model.set_impact_values(
                        clip_index,
                        effect_index,
                        v.0 + delta,
                        v.1,
                        v.2,
                        v.3,
                    );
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
                    this.model.set_impact_values(
                        clip_index,
                        effect_index,
                        v.0,
                        v.1 + delta,
                        v.2,
                        v.3,
                    );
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
                    this.model.set_impact_values(
                        clip_index,
                        effect_index,
                        v.0,
                        v.1,
                        v.2 + delta,
                        v.3,
                    );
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
                    this.model.set_impact_values(
                        clip_index,
                        effect_index,
                        v.0,
                        v.1,
                        v.2,
                        v.3 + delta,
                    );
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
                    this.model.delete_impact(clip_index, effect_index);
                    this.selected_impact = None;
                    this.request_preview();
                    cx.notify();
                },
            ));
        panel.into_any_element()
    }

    pub(super) fn lut_slider(
        &mut self,
        target: LutTarget,
        intensity: f64,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.pal;
        let cell = match target {
            LutTarget::Clip(_) => self.clip_lut_bounds.clone(),
            LutTarget::Project => self.project_lut_bounds.clone(),
        };
        let prepaint_cell = cell.clone();
        let entity = cx.entity();
        let canvas_el = canvas(
            move |b, window, _| {
                let old = prepaint_cell.replace(b);
                if old.size != b.size {
                    window.refresh();
                }
                b
            },
            move |_, bounds, window, _| {
                let w = f32::from(bounds.size.width);
                let h = f32::from(bounds.size.height);
                let y = h / 2.0 - 2.0;
                let track = Bounds::new(
                    point(bounds.origin.x, bounds.origin.y + px(y)),
                    size(px(w), px(4.)),
                );
                window.paint_quad(fill(track, p.fill).corner_radii(px(2.)));
                let fw = (w * intensity as f32).clamp(0.0, w);
                let fill_bounds = Bounds::new(
                    point(bounds.origin.x, bounds.origin.y + px(y)),
                    size(px(fw), px(4.)),
                );
                window.paint_quad(fill(fill_bounds, p.label_3).corner_radii(px(2.)));
                let knob_x = (fw - 6.0).clamp(0.0, (w - 12.0).max(0.0));
                let knob = Bounds::new(
                    point(
                        bounds.origin.x + px(knob_x),
                        bounds.origin.y + px(h / 2.0 - 6.0),
                    ),
                    size(px(12.), px(12.)),
                );
                window.paint_quad(
                    fill(knob, if enabled { p.label } else { p.label_3 }).corner_radii(px(6.)),
                );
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
        let down_cell = cell.clone();
        div()
            .id(match target {
                LutTarget::Clip(_) => ElementId::from("lut-slider-clip"),
                LutTarget::Project => ElementId::from("lut-slider-project"),
            })
            .relative()
            .h(px(24.))
            .w_full()
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    if !enabled {
                        return;
                    }
                    let b = down_cell.get();
                    let x = f32::from(ev.position.x - b.origin.x);
                    let value = (x / f32::from(b.size.width).max(1.0)).clamp(0.0, 1.0) as f64;
                    if this.model.set_lut_intensity(target, value) {
                        this.drag = Some(Drag::LutIntensity { target });
                    }
                    cx.notify();
                }),
            )
            .child(canvas_el)
            .into_any_element()
    }

    pub(super) fn lut_editor(
        &mut self,
        target: Option<LutTarget>,
        title: &str,
        empty: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.pal;
        let lut = target.and_then(|target| self.model.lut(target).cloned());
        let enabled = target.is_some();
        let intensity = lut.as_ref().map(|l| l.intensity).unwrap_or(0.6);
        let path_text = lut
            .as_ref()
            .map(|l| l.path.clone())
            .unwrap_or_else(|| empty.to_string());
        let choose_target = target;
        let clear_target = target;
        let lut_slot = match target {
            Some(LutTarget::Project) => 1usize,
            _ => 0usize,
        };
        let mut col = v_flex()
            .gap(px(4.))
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(theme::T12)
                            .text_color(p.label_2)
                            .child(title.to_string()),
                    )
                    .child(
                        h_flex()
                            .gap(px(4.))
                            .child(self.mini_button(
                                ("lut-open", lut_slot),
                                "選択",
                                enabled,
                                cx,
                                move |this, _, cx| {
                                    if let Some(target) = choose_target {
                                        this.lut_file_dialog(target, cx);
                                    }
                                },
                            ))
                            .child(self.mini_button(
                                ("lut-clear", lut_slot),
                                "クリア",
                                lut.is_some(),
                                cx,
                                move |this, _, cx| {
                                    if let Some(target) = clear_target {
                                        this.model.clear_lut(target);
                                        this.request_preview();
                                    }
                                    cx.notify();
                                },
                            )),
                    ),
            )
            .child(
                div()
                    .h(px(20.))
                    .text_size(theme::T12)
                    .text_color(p.label_3)
                    .overflow_hidden()
                    .child(path_text),
            );
        if let Some(target) = target {
            col = col
                .child(self.lut_slider(target, intensity, lut.is_some(), cx))
                .child(
                    div()
                        .text_size(theme::T12)
                        .text_color(p.label_3)
                        .child(format!("強さ {:.0}%", intensity * 100.0)),
                );
        }
        col.into_any_element()
    }

    pub(super) fn render_settings_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.pal;
        let output = self.model.output_settings().clone();
        let audio_policy = self.model.audio_policy();
        let clip_target = self.model.selected_clip().map(LutTarget::Clip);
        let fps = output.fps.fps();
        let mbps = output.bitrate as f64 / 1_000_000.0;

        let resolution_buttons = [(1920, 1080, "1920×1080"), (2560, 1440, "2560×1440")]
            .into_iter()
            .enumerate()
            .map(|(i, (w, h, label))| {
                self.choice_button(
                    ("out-resolution", i),
                    label,
                    output.width == w && output.height == h,
                    true,
                    cx,
                    move |this, _, cx| {
                        this.model.set_output_resolution(w, h);
                        this.request_preview();
                        cx.notify();
                    },
                )
                .into_any_element()
            })
            .collect::<Vec<_>>();
        let fps_buttons = [30.0, 60.0, 120.0]
            .into_iter()
            .enumerate()
            .map(|(i, value)| {
                self.choice_button(
                    ("out-fps", i),
                    format!("{value:.0}"),
                    (fps - value).abs() < 0.01,
                    true,
                    cx,
                    move |this, _, cx| {
                        this.model.set_output_fps(value as u32, 1);
                        this.request_preview();
                        cx.notify();
                    },
                )
                .into_any_element()
            })
            .collect::<Vec<_>>();
        let bitrate_buttons = [12u32, 24, 48, 80]
            .into_iter()
            .enumerate()
            .map(|(i, value)| {
                self.choice_button(
                    ("out-bitrate", i),
                    format!("{value}M"),
                    output.bitrate == value * 1_000_000,
                    true,
                    cx,
                    move |this, _, cx| {
                        this.model.set_output_bitrate(value * 1_000_000);
                        cx.notify();
                    },
                )
                .into_any_element()
            })
            .collect::<Vec<_>>();

        v_flex()
            .gap(px(8.))
            .child(
                div()
                    .text_size(theme::T14)
                    .font_weight(theme::W500)
                    .child("設定"),
            )
            .child(
                div()
                    .text_size(theme::T12)
                    .text_color(p.label_3)
                    .child("LUT は停止中プレビューに反映されます"),
            )
            .child(self.lut_editor(clip_target, "クリップ LUT", "クリップを選んでください", cx))
            .child(self.lut_editor(Some(LutTarget::Project), "プロジェクト LUT", "未設定", cx))
            .child(div().h(px(1.)).w_full().bg(p.sep))
            .child(
                div()
                    .text_size(theme::T12)
                    .text_color(p.label_2)
                    .child("解像度"),
            )
            .child(h_flex().gap(px(4.)).children(resolution_buttons))
            .child(
                div()
                    .text_size(theme::T12)
                    .text_color(p.label_2)
                    .child("fps"),
            )
            .child(h_flex().gap(px(4.)).children(fps_buttons))
            .child(
                div()
                    .text_size(theme::T12)
                    .text_color(p.label_2)
                    .child(format!("ビットレート（現在 {mbps:.0} Mbps）")),
            )
            .child(h_flex().gap(px(4.)).children(bitrate_buttons))
            .child(
                div()
                    .text_size(theme::T12)
                    .text_color(p.label_2)
                    .child("エンコーダ"),
            )
            .child(
                h_flex()
                    .gap(px(4.))
                    .child(self.choice_button(
                        ("encoder", 0usize),
                        "HW",
                        output.encoder == EncoderKind::Hardware,
                        true,
                        cx,
                        |this, _, cx| {
                            this.model.set_output_encoder(EncoderKind::Hardware);
                            cx.notify();
                        },
                    ))
                    .child(self.choice_button(
                        ("encoder", 1usize),
                        "SW",
                        output.encoder == EncoderKind::Software,
                        true,
                        cx,
                        |this, _, cx| {
                            this.model.set_output_encoder(EncoderKind::Software);
                            cx.notify();
                        },
                    )),
            )
            .child(
                div()
                    .text_size(theme::T12)
                    .text_color(p.label_2)
                    .child("書き出し"),
            )
            .child(
                h_flex()
                    .gap(px(4.))
                    .child(self.choice_button(
                        ("encoder-quality", 0usize),
                        "速さ優先",
                        output.encoder_quality == EncoderQuality::Speed,
                        output.encoder == EncoderKind::Hardware,
                        cx,
                        |this, _, cx| {
                            this.model.set_encoder_quality(EncoderQuality::Speed);
                            cx.notify();
                        },
                    ))
                    .child(self.choice_button(
                        ("encoder-quality", 1usize),
                        "品質優先",
                        output.encoder_quality == EncoderQuality::Quality,
                        output.encoder == EncoderKind::Hardware,
                        cx,
                        |this, _, cx| {
                            this.model.set_encoder_quality(EncoderQuality::Quality);
                            cx.notify();
                        },
                    )),
            )
            .child(
                div()
                    .text_size(theme::T12)
                    .text_color(p.label_2)
                    .child("音声ポリシー"),
            )
            .child(
                h_flex()
                    .gap(px(4.))
                    .child(self.choice_button(
                        ("audio-policy", 0usize),
                        "mute",
                        audio_policy == AudioPolicy::Mute,
                        true,
                        cx,
                        |this, _, cx| {
                            this.model.set_audio_policy(AudioPolicy::Mute);
                            cx.notify();
                        },
                    ))
                    .child(self.choice_button(
                        ("audio-policy", 1usize),
                        "keep",
                        audio_policy == AudioPolicy::Keep,
                        true,
                        cx,
                        |this, _, cx| {
                            this.model.set_audio_policy(AudioPolicy::Keep);
                            cx.notify();
                        },
                    )),
            )
            .into_any_element()
    }

    pub(super) fn render_side_panel(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.pal;
        let tab = self.panel_tab;
        let tabs = [
            (PanelTab::Analysis, "解析"),
            (PanelTab::Audio, "音声"),
            (PanelTab::Markers, "マーカー"),
            (PanelTab::Effects, "演出"),
            (PanelTab::Settings, "設定"),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (value, label))| {
            self.choice_button(
                ("panel-tab", i),
                label,
                tab == value,
                true,
                cx,
                move |this, _, cx| {
                    this.panel_tab = value;
                    cx.notify();
                },
            )
            .into_any_element()
        })
        .collect::<Vec<_>>();
        let content = match self.panel_tab {
            PanelTab::Analysis => self.render_analysis_panel(cx),
            PanelTab::Audio => self.render_audio_panel(cx),
            PanelTab::Markers => self.render_markers_panel(cx),
            PanelTab::Effects => self.render_effects_panel(cx),
            PanelTab::Settings => self.render_settings_panel(cx),
        };
        self.panel(
            v_flex()
                .size_full()
                .child(
                    h_flex()
                        .h(px(36.))
                        .px(px(8.))
                        .gap(px(4.))
                        .items_center()
                        .children(tabs),
                )
                .child(div().h(px(1.)).w_full().bg(p.sep))
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .px(px(12.))
                        .py(px(12.))
                        .overflow_hidden()
                        .child(content),
                )
                .into_any_element(),
        )
    }
}
