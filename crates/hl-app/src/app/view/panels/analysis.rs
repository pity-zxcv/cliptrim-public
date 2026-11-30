use crate::app::analysis::{KillCandidateRowLike, kill_row_label, needs_review_lane};
use crate::app::*;
use gpui_kit::prelude::FluentBuilder;

impl HlAppView {
    pub(in crate::app) fn render_analysis_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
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
                        .filter(|event| media_analysis::is_kill_event(&event.kind))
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

        let label_counts =
            hl_analysis::count_label_candidates(&media_analysis::default_cache_dir());
        if label_counts.events > 0 {
            status_lines.push(
                div()
                    .id("label-counts")
                    .text_size(theme::T12)
                    .text_color(p.label_3)
                    .accessibility_id("hl.label-counts")
                    .child(format!(
                        "正解候補 {} 件・採用 {}・却下 {}・手動 {}・修正 {}",
                        label_counts.events,
                        label_counts.confirmed,
                        label_counts.rejected,
                        label_counts.manual,
                        label_counts.corrected
                    ))
                    .into_any_element(),
            );
        }

        rows.sort_by(|a, b| {
            b.sort_weight
                .total_cmp(&a.sort_weight)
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
        rows = self.filtered_kill_rows(&rows);
        let visible_count = rows.len();
        let mut primary_rows = Vec::new();
        let mut review_rows = Vec::new();
        for row in rows {
            let review = needs_review_lane(&KillCandidateRowLike {
                own: row.own,
                confidence: row.confidence,
                status: row.status,
                manual: row.manual,
            });
            if review {
                review_rows.push(row);
            } else {
                primary_rows.push(row);
            }
        }
        let review_count = review_rows.len();
        let display_rows = primary_rows
            .into_iter()
            .map(|row| (false, row))
            .chain(review_rows.into_iter().map(|row| (true, row)))
            .collect::<Vec<_>>();
        let mut row_elements: Vec<AnyElement> = Vec::new();
        let mut review_heading_added = false;
        for (candidate_index, (salvage, row)) in display_rows.into_iter().enumerate() {
            if salvage && !review_heading_added {
                review_heading_added = true;
                row_elements.push(
                    div()
                        .text_size(theme::T12)
                        .text_color(p.label_3)
                        .child(format!("要確認 {review_count} 件・採用は利用者が決めます"))
                        .into_any_element(),
                );
            }
            let row_index = candidate_index + 1;
            let click_row = row.clone();
            let active = self.selected_kill.as_ref().is_some_and(|selected| {
                selected.source_index == row.source_index
                    && (selected.source_time - row.source_time).abs() < 0.02
            });
            let output = row
                .output_time
                .map(|time| format!("出力 {time:.2}s"))
                .unwrap_or_else(|| "未配置".to_string());
            let base_label = kill_row_label(row.manual, row.own, row.cluster_size);
            let label = if salvage {
                format!("要確認・{base_label}")
            } else {
                base_label.to_string()
            };
            let source_stable_id = self
                .model
                .source_id(row.source_index)
                .unwrap_or(row.source_key.as_str());
            let row_key = format!(
                "{}-{}-{}",
                crate::accessibility::automation_key(source_stable_id),
                crate::accessibility::automation_key(&row.kind),
                crate::accessibility::time_key(row.source_time)
            );
            let a11y_label = format!(
                "{} {:.2} 秒・信頼度 {:.2}・{}・{}",
                label,
                row.source_time,
                row.confidence,
                row.status.label(),
                output
            );
            let evidence_image = row
                .contact_strip_path
                .clone()
                .or_else(|| row.evidence_path.clone())
                .filter(|path| Path::new(path).is_file())
                .map(PathBuf::from);
            row_elements.push(
                div()
                    .id(format!("kill-row-{row_key}"))
                    .role(Role::ListItem)
                    .accessibility_id(format!("hl.kill.{row_key}"))
                    .aria_label(a11y_label)
                    .aria_selected(active)
                    .aria_position_in_set(row_index)
                    .aria_size_of_set(visible_count)
                    .focusable()
                    .tab_stop(true)
                    .min_h(px(64.))
                    .px(px(8.))
                    .rounded(theme::R8)
                    .flex()
                    .items_center()
                    .justify_between()
                    .cursor_pointer()
                    .bg(if active {
                        p.fill_3
                    } else if salvage {
                        p.glass_2
                    } else {
                        p.bg
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.stop_playback_for_seek();
                        this.select_kill_candidate(click_row.clone());
                        if click_row.output_time.is_some() {
                            this.request_preview();
                        }
                        cx.notify();
                    }))
                    .when_some(evidence_image, |row, image| {
                        row.child(
                            div()
                                .w(px(92.))
                                .h(px(28.))
                                .rounded(theme::R8)
                                .overflow_hidden()
                                .child(img(image).size_full().object_fit(ObjectFit::Cover)),
                        )
                    })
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
            .map(|(kill, marker, ms)| {
                let offset = if ms.abs() < 0.05 {
                    "0.0".into()
                } else {
                    format!("{ms:+.1}")
                };
                format!("キル {kill:.3}s・拍 {marker:.3}s・ずれ {offset}ms")
            })
            .unwrap_or_else(|| "キルと拍マーカーを選ぶとずれを表示します".to_string());
        let has_kill = self.selected_kill.is_some();
        let selected_needs_review = self.selected_kill.as_ref().is_some_and(|row| {
            needs_review_lane(&KillCandidateRowLike {
                own: row.own,
                confidence: row.confidence,
                status: row.status,
                manual: row.manual,
            })
        });
        let confirm_label = if selected_needs_review {
            "採用"
        } else {
            "確認済み"
        };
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
                    .child(
                        h_flex()
                            .gap(px(4.))
                            .child(self.button(
                                "source-audition",
                                "素材試聴",
                                false,
                                source_index.is_some(),
                                cx,
                                |this, _, cx| {
                                    this.start_source_audition();
                                    cx.notify();
                                },
                            ))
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
                    ),
            )
            .children(status_lines)
            .child(self.render_auto_draft_section(cx))
            .child(
                h_flex()
                    .gap(px(4.))
                    .child(self.choice_button(
                        "kill-filter-all",
                        "全部",
                        self.kill_filter == KillCandidateFilter::All,
                        true,
                        cx,
                        |this, _, cx| {
                            this.kill_filter = KillCandidateFilter::All;
                            this.kill_scroll.set_offset(point(px(0.), px(0.)));
                            cx.notify();
                        },
                    ))
                    .child(self.choice_button(
                        "kill-filter-own",
                        "自分だけ",
                        self.kill_filter == KillCandidateFilter::OwnOnly,
                        true,
                        cx,
                        |this, _, cx| {
                            this.kill_filter = KillCandidateFilter::OwnOnly;
                            this.kill_scroll.set_offset(point(px(0.), px(0.)));
                            cx.notify();
                        },
                    ))
                    .child(self.choice_button(
                        "kill-filter-unreviewed",
                        "未確認だけ",
                        self.kill_filter == KillCandidateFilter::Unreviewed,
                        true,
                        cx,
                        |this, _, cx| {
                            this.kill_filter = KillCandidateFilter::Unreviewed;
                            this.kill_scroll.set_offset(point(px(0.), px(0.)));
                            cx.notify();
                        },
                    )),
            )
            .child(
                div()
                    .id("kill-candidate-list")
                    .role(Role::List)
                    .accessibility_id("hl.kill-candidate-list")
                    .aria_label("キル候補")
                    .h(px(208.))
                    .overflow_y_scroll()
                    .track_scroll(&self.kill_scroll)
                    .child(v_flex().gap(px(4.)).children(row_elements)),
            )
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
                        confirm_label,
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
                    ))
                    .child(self.mini_button(
                        "kill-time-minus",
                        "-1f",
                        has_kill,
                        cx,
                        |this, _, cx| {
                            let delta = -1.0 / this.model.output_fps();
                            this.correct_selected_kill_time(delta);
                            cx.notify();
                        },
                    ))
                    .child(self.mini_button(
                        "kill-time-plus",
                        "+1f",
                        has_kill,
                        cx,
                        |this, _, cx| {
                            let delta = 1.0 / this.model.output_fps();
                            this.correct_selected_kill_time(delta);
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
                    ))
                    .child(self.button(
                        "beat-align-all",
                        "すべて拍に",
                        false,
                        !self.model.markers().is_empty(),
                        cx,
                        |this, _, cx| {
                            this.align_all_placed_kills_to_nearest_beats();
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
                        "キル候補 {total_count} 件・表示 {visible_count} 件・非表示 {hidden_count} 件"
                    )),
            )
            .into_any_element()
    }
}
