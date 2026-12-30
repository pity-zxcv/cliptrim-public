use crate::app::*;
use crate::util::{draft_clip_detail, draft_source_label};

impl HlAppView {
    pub(in crate::app) fn render_auto_draft_section(
        &mut self,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.pal;
        let can_generate = self.auto_draft_available();
        let snapshot = self.auto_draft.as_ref().map(|state| {
            (
                state.plan(),
                state.previewed_for(self.project_generation, self.model.revision()),
                state.is_previewing(),
                state.excluded_cluster_keys.clone(),
                state.list_open(),
                state.generation_failed(),
            )
        });

        let mut body = v_flex().gap(px(8.));

        let Some((plan, previewed, previewing, excluded, list_open, generation_failed)) = snapshot
        else {
            return body
                .child(
                    div()
                        .text_size(theme::T13)
                        .font_weight(theme::W500)
                        .child("自動下書き"),
                )
                .child(
                    div()
                        .text_size(theme::T12)
                        .text_color(p.label_3)
                        .child("キル解析と拍があると使えます"),
                )
                .child(self.button(
                    "draft-generate",
                    "下書きを作る",
                    false,
                    can_generate,
                    cx,
                    |this, _, cx| {
                        this.generate_auto_draft();
                        cx.notify();
                    },
                ))
                .into_any_element();
        };

        let adopted = plan
            .candidates
            .iter()
            .filter(|candidate| {
                matches!(
                    candidate.status,
                    hl_editlist::AutoDraftCandidateStatus::AdoptedHero
                        | hl_editlist::AutoDraftCandidateStatus::AdoptedCluster
                )
            })
            .count();
        let skipped = plan.candidates.len().saturating_sub(adopted);
        let chip: Option<(&str, gpui::Hsla)> = if previewed {
            Some(("確認済み", p.label_3))
        } else if list_open {
            Some(("変更あり・再確認", p.label))
        } else {
            None
        };
        let mut title_row = h_flex().items_center().gap(px(8.)).child(
            div()
                .text_size(theme::T13)
                .font_weight(theme::W500)
                .child("自動下書き"),
        );
        if let Some((label, color)) = chip {
            title_row = title_row.child(div().text_size(theme::T12).text_color(color).child(label));
        }
        body = body.child(title_row);
        let duration = plan
            .clips
            .iter()
            .map(|clip| clip.output_end)
            .fold(0.0f64, f64::max);
        let stat = |value: String, label: &'static str| {
            v_flex()
                .flex_1()
                .h(px(56.))
                .rounded(theme::R12)
                .bg(p.fill)
                .items_center()
                .justify_center()
                .child(
                    div()
                        .font_family(theme::MONO)
                        .text_size(theme::T16)
                        .font_weight(theme::W500)
                        .child(value),
                )
                .child(
                    div()
                        .text_size(theme::T12)
                        .text_color(p.label_3)
                        .child(label),
                )
        };
        body = body.child(
            h_flex()
                .gap(px(8.))
                .child(stat(plan.clips.len().to_string(), "クリップ"))
                .child(stat(skipped.to_string(), "見送り"))
                .child(stat(format!("{duration:.0}s"), "長さ")),
        );
        let mut strip = Vec::new();
        for clip in &plan.clips {
            let thumb_key = format!("draft:{}:{:.3}", clip.clip_id, clip.hero_source_time);
            if let Some(path) = self.model.source_path_by_id(&clip.source_id) {
                self.ensure_thumbnail(
                    thumb_key.clone(),
                    PathBuf::from(path),
                    clip.hero_source_time,
                    112,
                );
            }
            let image = self.thumbnail(&thumb_key);
            let clip_duration = (clip.output_end - clip.output_start).max(0.1);
            let hero_fraction = ((clip.target_beat_time - clip.output_start) / clip_duration)
                .clamp(0.0, 1.0) as f32;
            strip.push(
                div()
                    .relative()
                    .h(px(32.))
                    .flex_basis(relative(0.))
                    .flex_grow(clip_duration as f32)
                    .flex_shrink(1.)
                    .min_w_0()
                    .rounded(theme::R8)
                    .overflow_hidden()
                    .border_1()
                    .border_color(p.glass_line)
                    .bg(p.fill_2)
                    .flex()
                    .items_center()
                    .justify_center()
                    .children(image.map(|image| {
                        img(image)
                            .size_full()
                            .object_fit(ObjectFit::Cover)
                            .into_any_element()
                    }))
                    .child(
                        div()
                            .absolute()
                            .left(relative(hero_fraction))
                            .top(px(0.))
                            .w(px(1.))
                            .h_full()
                            .bg(p.kill),
                    )
                    .into_any_element(),
            );
        }
        if !strip.is_empty() {
            body = body.child(
                h_flex()
                    .id("draft-strip")
                    .accessibility_id("hl.draft-strip")
                    .aria_label("自動下書きの縮小画像")
                    .h(px(32.))
                    .gap(px(2.))
                    .overflow_hidden()
                    .children(strip),
            );
        }

        body = body.child(
            h_flex()
                .gap(px(4.))
                .items_center()
                .child(self.button(
                    "draft-generate",
                    "作り直す",
                    false,
                    can_generate,
                    cx,
                    |this, _, cx| {
                        this.generate_auto_draft();
                        cx.notify();
                    },
                ))
                .child(self.button(
                    "draft-preview",
                    if previewing {
                        "停止"
                    } else {
                        "プレビュー"
                    },
                    false,
                    !generation_failed,
                    cx,
                    |this, _, cx| {
                        this.preview_auto_draft();
                        cx.notify();
                    },
                ))
                .child(self.button(
                    "draft-adopt",
                    "採用",
                    true,
                    previewed,
                    cx,
                    |this, _, cx| {
                        this.adopt_auto_draft();
                        cx.notify();
                    },
                ))
                .child(div().flex_1())
                .child(
                    self.mini_button("draft-discard", "破棄", true, cx, |this, _, cx| {
                        this.discard_auto_draft();
                        cx.notify();
                    }),
                ),
        );

        // 候補の整列と行生成は一覧を開いているときだけ行う（監査 hl#10）。
        let mut rows = Vec::new();
        if list_open {
            for (index, clip) in plan.clips.iter().enumerate() {
                let cluster_key = clip.cluster_key.clone();
                let style_name = self
                    .style_library
                    .styles
                    .iter()
                    .find(|style| style.id == clip.style_id)
                    .map(|style| style.name.clone())
                    .unwrap_or_else(|| clip.style_id.clone());
                let source_label = self
                    .model
                    .source_path_by_id(&clip.source_id)
                    .map(draft_source_label)
                    .unwrap_or_else(|| clip.source_id.clone());
                let detail = draft_clip_detail(
                    &source_label,
                    &format_time(clip.hero_source_time, true),
                    &style_name,
                    clip.cluster_size,
                    clip.density_thinned,
                );
                let exclude_key = cluster_key.clone();
                let style_key = cluster_key.clone();
                let hero_key = cluster_key.clone();
                rows.push(
                    h_flex()
                        .items_center()
                        .gap(px(4.))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .text_size(theme::T12)
                                        .font_weight(theme::W500)
                                        .child(format!("クリップ {}", index + 1)),
                                )
                                .child(
                                    div()
                                        .text_size(theme::T12)
                                        .text_color(p.label_3)
                                        .text_ellipsis()
                                        .child(detail),
                                ),
                        )
                        .child(self.mini_button(
                            format!("draft-hero-{index}"),
                            "主キル",
                            clip.cluster_size >= 2,
                            cx,
                            move |this, _, cx| {
                                this.cycle_auto_draft_hero(hero_key.clone());
                                cx.notify();
                            },
                        ))
                        .child(self.mini_button(
                            format!("draft-style-{index}"),
                            "型を変える",
                            true,
                            cx,
                            move |this, _, cx| {
                                this.cycle_auto_draft_style(style_key.clone());
                                cx.notify();
                            },
                        ))
                        .child(self.mini_button(
                            format!("draft-exclude-{index}"),
                            "除外",
                            true,
                            cx,
                            move |this, _, cx| {
                                this.toggle_auto_draft_cluster(exclude_key.clone());
                                cx.notify();
                            },
                        ))
                        .into_any_element(),
                );
            }
            // 除外中はクラスタ単位で全件出し、素材名と時刻を付ける（監査 hl#5）。
            for key in excluded.iter() {
                let key = key.clone();
                // 主キル（クラスタの先頭候補）の素材名と時刻を出す。
                let label = plan
                    .candidates
                    .iter()
                    .filter(|c| c.cluster_key.as_deref() == Some(key.as_str()))
                    .min_by(|a, b| a.source_time.total_cmp(&b.source_time))
                    .map(|c| {
                        let source = self
                            .model
                            .source_path_by_id(&c.source_id)
                            .map(draft_source_label)
                            .unwrap_or_else(|| c.source_id.clone());
                        format!("{source}・{}", format_time(c.source_time, true))
                    })
                    .unwrap_or_else(|| "除外中のクリップ".to_string());
                rows.push(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(theme::T12)
                                .text_color(p.label_3)
                                .text_ellipsis()
                                .child(format!("除外中・{label}")),
                        )
                        .child(self.mini_button(
                            format!("draft-restore-{}", rows.len()),
                            "戻す",
                            true,
                            cx,
                            move |this, _, cx| {
                                this.toggle_auto_draft_cluster(key.clone());
                                cx.notify();
                            },
                        ))
                        .into_any_element(),
                );
            }
            let skipped_candidates = sorted_skipped_auto_draft_candidates(&plan.candidates);
            for (index, candidate) in skipped_candidates.into_iter().enumerate() {
                let status = match candidate.status {
                    hl_editlist::AutoDraftCandidateStatus::SkippedNotOwn => "自分以外",
                    hl_editlist::AutoDraftCandidateStatus::SkippedLowConfidence => "低確度",
                    hl_editlist::AutoDraftCandidateStatus::SkippedRejected => "却下",
                    hl_editlist::AutoDraftCandidateStatus::SkippedDuplicate => "重複",
                    hl_editlist::AutoDraftCandidateStatus::SkippedExcluded => "除外中",
                    _ => "見送り",
                };
                let event_key = candidate.key.clone();
                // 見送り行にも素材名を付ける（監査 hl#5）。
                let source = self
                    .model
                    .source_path_by_id(&candidate.source_id)
                    .map(draft_source_label)
                    .unwrap_or_else(|| candidate.source_id.clone());
                rows.push(
                    h_flex()
                        .items_center()
                        .gap(px(4.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(theme::T12)
                                .text_color(p.label_3)
                                .text_ellipsis()
                                .child(format!(
                                    "{source}・{}・{:.2}・{}",
                                    format_time(candidate.source_time, true),
                                    candidate.confidence,
                                    status
                                )),
                        )
                        .child(self.mini_button(
                            format!("draft-force-{index}"),
                            "追加",
                            true,
                            cx,
                            move |this, _, cx| {
                                this.force_auto_draft_event(event_key.clone());
                                cx.notify();
                            },
                        ))
                        .into_any_element(),
                );
            }
        }
        if list_open {
            body = body.child(
                div()
                    .id("draft-candidate-list")
                    .role(Role::List)
                    .accessibility_id("hl.draft-candidate-list")
                    .aria_label("自動下書き候補")
                    .max_h(px(280.))
                    .overflow_y_scroll()
                    .child(v_flex().gap(px(4.)).children(rows)),
            );
        }
        if !plan.warnings.is_empty() {
            body = body.child(
                div()
                    .text_size(theme::T12)
                    .text_color(p.label_3)
                    .child(plan.warnings[0].clone()),
            );
        }
        body.into_any_element()
    }
}

fn sorted_skipped_auto_draft_candidates(
    candidates: &[hl_editlist::AutoDraftCandidate],
) -> Vec<&hl_editlist::AutoDraftCandidate> {
    let mut skipped = candidates
        .iter()
        .filter(|candidate| {
            !matches!(
                candidate.status,
                hl_editlist::AutoDraftCandidateStatus::AdoptedHero
                    | hl_editlist::AutoDraftCandidateStatus::AdoptedCluster
                    | hl_editlist::AutoDraftCandidateStatus::SkippedNotKill
            )
        })
        .collect::<Vec<_>>();
    skipped.sort_by(|a, b| {
        b.confidence
            .total_cmp(&a.confidence)
            .then_with(|| a.source_time.total_cmp(&b.source_time))
    });
    skipped
}

#[cfg(test)]
mod tests {
    use super::sorted_skipped_auto_draft_candidates;

    fn candidate(index: usize, confidence: f64) -> hl_editlist::AutoDraftCandidate {
        hl_editlist::AutoDraftCandidate {
            key: format!("event-{index}"),
            source_id: "source".into(),
            source_time: index as f64,
            kind: "ownKillCandidate".into(),
            confidence,
            manual: false,
            status: hl_editlist::AutoDraftCandidateStatus::SkippedLowConfidence,
            cluster_key: None,
        }
    }

    #[test]
    fn skipped_candidate_list_is_not_truncated_for_large_drafts() {
        let candidates = (0..16)
            .map(|index| candidate(index, (16 - index) as f64 / 16.0))
            .collect::<Vec<_>>();
        let skipped = sorted_skipped_auto_draft_candidates(&candidates);
        assert_eq!(skipped.len(), 16);
        assert_eq!(skipped[0].key, "event-0");
        assert_eq!(skipped[15].key, "event-15");
    }
}
