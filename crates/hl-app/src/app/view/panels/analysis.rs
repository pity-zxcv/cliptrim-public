use crate::app::analysis::{KillCandidateRowLike, kill_row_label, needs_review_lane};
use crate::app::*;

fn precise_source_time(seconds: f64) -> String {
    let minutes = (seconds.max(0.0) / 60.0).floor() as u64;
    let rest = seconds.max(0.0) - minutes as f64 * 60.0;
    format!("{minutes}:{rest:05.2}")
}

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
                    .text_color(p.label_3)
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
                    // 件数は素材一覧・レビュー行と同じ候補一覧の総数で出す（監査 hl#3）。
                    let scene = entry
                        .document
                        .video
                        .as_ref()
                        .map(|video| video.scene_changes.len())
                        .unwrap_or(0);
                    let cache = if entry.from_cache { "・cache" } else { "" };
                    Some(format!(
                        "解析済み{cache}・キル候補 {} 件・シーン {scene} 件",
                        rows.len()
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
                        .child(format!("要確認 {review_count} 件"))
                        .into_any_element(),
                );
            }
            let row_index = candidate_index + 1;
            let click_row = row.clone();
            let active = self.selected_kill.as_ref().is_some_and(|selected| {
                selected.source_index == row.source_index && selected.stable_key == row.stable_key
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
                "{}-{}",
                crate::accessibility::automation_key(source_stable_id),
                crate::accessibility::automation_key(&row.stable_key),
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
            let fallback_key = format!("kill-thumb:{}:{:.3}", row.source_key, row.source_time);
            let fallback_image = if evidence_image.is_none()
                && let Some((path, _, _, _, _)) = self.model.source_info(row.source_index)
            {
                self.ensure_thumbnail(
                    fallback_key.clone(),
                    PathBuf::from(path),
                    row.source_time,
                    176,
                );
                self.thumbnail(&fallback_key)
            } else {
                None
            };
            let thumb_content = if let Some(image) = evidence_image {
                Some(
                    div()
                        .absolute()
                        .left(px(-293.))
                        .top(px(-3.))
                        .w(px(407.))
                        .h(px(229.))
                        .child(img(image).size_full().object_fit(ObjectFit::Cover))
                        .into_any_element(),
                )
            } else {
                fallback_image.map(|image| {
                    div()
                        .absolute()
                        .left(px(-293.))
                        .top(px(-3.))
                        .w(px(407.))
                        .h(px(229.))
                        .child(img(image).size_full().object_fit(ObjectFit::Cover))
                        .into_any_element()
                })
            };
            let human_label = if row.manual {
                "手動のキル".to_string()
            } else if row.own && row.cluster_size >= 2 {
                format!("{} 連続キル", row.cluster_size)
            } else if row.own {
                "自分のキル".to_string()
            } else {
                "味方のキル".to_string()
            };
            let (status_text, status_dot) = match row.status {
                KillReviewStatus::Confirmed => ("採用", p.ok),
                KillReviewStatus::Hold => ("保留", p.warn),
                KillReviewStatus::Unreviewed => ("未確認", p.label_3),
                KillReviewStatus::Rejected => ("却下", p.label_3),
            };
            let detail = active.then(|| {
                v_flex()
                    .mt(px(8.))
                    .gap(px(6.))
                    .child(self.stepper_row(
                        "kill-pre",
                        "前",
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
                        "後",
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
                                if self.playing && self.playback_audition.is_some() {
                                    "停止"
                                } else {
                                    "試聴"
                                },
                                false,
                                true,
                                cx,
                                |this, _, cx| {
                                    this.toggle_kill_audition();
                                    cx.notify();
                                },
                            ))
                            .child(self.button(
                                "kill-make-clip",
                                "クリップにする",
                                true,
                                true,
                                cx,
                                |this, _, cx| {
                                    this.create_clip_from_selected_kill();
                                    cx.notify();
                                },
                            )),
                    )
                    .into_any_element()
            });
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
                    .px(px(8.))
                    .py(px(8.))
                    .rounded(theme::R12)
                    .cursor_pointer()
                    .bg(if active {
                        p.fill_2
                    } else {
                        theme::alpha(p.fill, 0.0)
                    })
                    .border_1()
                    .border_color(if active {
                        p.glass_line
                    } else {
                        theme::alpha(p.glass_line, 0.0)
                    })
                    .hover(move |style| {
                        if active {
                            style.bg(p.fill_2)
                        } else {
                            style.bg(p.fill)
                        }
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.stop_playback_for_seek();
                        this.select_kill_candidate(click_row.clone());
                        if click_row.output_time.is_some() {
                            this.request_preview();
                        }
                        cx.notify();
                    }))
                    .child(
                        v_flex()
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap(px(12.))
                                    .child(
                                        div()
                                            .relative()
                                            .w(px(112.))
                                            .h(px(40.))
                                            .flex_shrink_0()
                                            .rounded(theme::R8)
                                            .overflow_hidden()
                                            .bg(p.fill_2)
                                            .children(thumb_content),
                                    )
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .child(
                                                h_flex()
                                                    .items_center()
                                                    .gap(px(8.))
                                                    .child(
                                                        div()
                                                            .w(px(16.))
                                                            .h(px(16.))
                                                            .rounded(px(8.))
                                                            .bg(theme::alpha(p.kill, 0.20))
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .child(if row.own {
                                                                div()
                                                                    .w(px(8.))
                                                                    .h(px(8.))
                                                                    .rounded(px(4.))
                                                                    .bg(p.kill)
                                                            } else {
                                                                div()
                                                                    .w(px(8.))
                                                                    .h(px(8.))
                                                                    .rounded(px(4.))
                                                                    .border_1()
                                                                    .border_color(p.kill)
                                                            }),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(theme::T13)
                                                            .font_weight(theme::W500)
                                                            .text_ellipsis()
                                                            .child(human_label),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .mt(px(2.))
                                                    .font_family(theme::MONO)
                                                    .text_size(theme::T12)
                                                    .text_color(p.label_3)
                                                    .text_ellipsis()
                                                    .child(format!(
                                                        "{}・素材 {}・{:.2}",
                                                        precise_source_time(row.source_time),
                                                        row.source_index + 1,
                                                        row.confidence
                                                    )),
                                            ),
                                    )
                                    .child(
                                        h_flex()
                                            .px(px(8.))
                                            .h(px(20.))
                                            .rounded(theme::R10)
                                            .items_center()
                                            .gap(px(4.))
                                            .bg(p.fill)
                                            .child(
                                                div()
                                                    .w(px(6.))
                                                    .h(px(6.))
                                                    .rounded(px(3.))
                                                    .bg(status_dot),
                                            )
                                            .child(
                                                div()
                                                    .text_size(theme::T12)
                                                    .text_color(p.label_2)
                                                    .whitespace_nowrap()
                                                    .child(status_text),
                                            ),
                                    ),
                            )
                            .children(detail),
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
        let deviation_color = p.label_3;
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
            .child(
                div()
                    .p(px(12.))
                    .rounded(theme::R16)
                    .bg(p.fill)
                    .border_1()
                    .border_color(p.glass_line)
                    .child(self.render_auto_draft_section(cx)),
            )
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
                    ))
                    // 絞り込みの効いている数と全体の数を並べる（監査 hl#3）。
                    .children((total_count > 0).then(|| {
                        div()
                            .text_size(theme::T12)
                            .text_color(p.label_3)
                            .whitespace_nowrap()
                            .child(format!("{visible_count} / {total_count} 件"))
                            .into_any_element()
                    })),
            )
            .child(
                div()
                    .relative()
                    .h(px(264.))
                    .child(
                        div()
                            .id("kill-candidate-list")
                            .role(Role::List)
                            .accessibility_id("hl.kill-candidate-list")
                            .aria_label("キル候補")
                            .h_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.kill_scroll)
                            .child(v_flex().children(row_elements)),
                    )
                    .child(
                        canvas(
                            |_, _, _| {},
                            move |bounds, _, window, _| {
                                window.paint_quad(fill(
                                    bounds,
                                    linear_gradient(
                                        180.,
                                        linear_color_stop(theme::alpha(p.glass_2, 0.0), 0.),
                                        linear_color_stop(theme::alpha(p.glass_2, 0.94), 1.),
                                    ),
                                ));
                            },
                        )
                        .absolute()
                        .left(px(0.))
                        .right(px(0.))
                        .bottom(px(0.))
                        .h(px(32.)),
                    ),
            )
            .child(
                h_flex()
                    .gap(px(4.))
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
