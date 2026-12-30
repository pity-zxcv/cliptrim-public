use crate::app::*;

impl HlAppView {
    pub(in crate::app) fn button(
        &self,
        id: &'static str,
        label: impl Into<SharedString>,
        primary: bool,
        enabled: bool,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let p = self.pal;
        let label = label.into();
        let mut el = div()
            .id(id)
            .role(Role::Button)
            .accessibility_id(format!("hl.{id}"))
            .aria_label(label.clone())
            .h(px(32.))
            .px(px(12.))
            .rounded(theme::R8)
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .text_size(theme::T12)
            .font_weight(theme::W500)
            .whitespace_nowrap()
            .bg(if primary { p.primary_bg } else { p.fill_2 })
            .text_color(if primary { p.primary_fg } else { p.label })
            .child(label);
        if enabled {
            el = el
                .focusable()
                .tab_stop(true)
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)));
        } else {
            el = el.opacity(0.4);
        }
        el
    }

    pub(in crate::app) fn ghost_button(
        &self,
        id: &'static str,
        label: impl Into<SharedString>,
        enabled: bool,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let p = self.pal;
        let label = label.into();
        let mut el = div()
            .id(id)
            .role(Role::Button)
            .accessibility_id(format!("hl.{id}"))
            .aria_label(label.clone())
            .h(px(28.))
            .px(px(12.))
            .rounded(theme::R16)
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .text_size(theme::T12)
            .text_color(p.label_2)
            .child(label);
        if enabled {
            el = el
                .focusable()
                .tab_stop(true)
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)));
        } else {
            el = el.opacity(0.4);
        }
        el
    }

    pub(in crate::app) fn choice_button(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        active: bool,
        enabled: bool,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        self.choice_button_with_role(id, label, active, enabled, Role::RadioButton, cx, on_click)
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::app) fn choice_button_with_role(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        active: bool,
        enabled: bool,
        role: Role,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let p = self.pal;
        let label = label.into();
        let element_id = id.into();
        let automation_id = format!("hl.{}", element_id);
        let mut el = div()
            .id(element_id)
            .role(role)
            .accessibility_id(automation_id)
            .aria_label(label.clone())
            .h(px(24.))
            .px(px(8.))
            .rounded(theme::R8)
            .flex()
            .items_center()
            .justify_center()
            .text_size(theme::T12)
            .text_color(if active { p.inv_fg } else { p.label })
            .bg(if active { p.inv } else { p.fill })
            .child(label);
        if role == Role::Tab {
            el = el.aria_selected(active);
        } else if role == Role::RadioButton {
            el = el.aria_toggled(if active {
                Toggled::True
            } else {
                Toggled::False
            });
        }
        if enabled {
            el = el
                .focusable()
                .tab_stop(true)
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)));
        } else {
            el = el.opacity(0.4);
        }
        el
    }

    pub(in crate::app) fn render_export_confirm(&mut self, cx: &mut Context<Self>) -> AnyElement {
        // 確認を開いたあとの編集（Undo など）で内容が古くならないよう、
        // 表示のたびに現在の編集へ組み直す（監査 hl#6）。
        self.refresh_pending_export_if_stale();
        let Some(pending) = &self.pending_export else {
            return div().into_any_element();
        };
        let p = self.pal;
        let can_start = pending.preflight.can_start();
        let rows: Vec<AnyElement> = pending
            .preflight
            .items
            .iter()
            .map(|item| {
                let (mark, color) = match item.severity {
                    PreflightSeverity::Ok => ("確認済み", p.label_3),
                    PreflightSeverity::Warning => ("注意", p.label_2),
                    PreflightSeverity::Error => ("不足", p.label),
                };
                h_flex()
                    .items_start()
                    .gap(px(8.))
                    .child(
                        div().w(px(64.)).flex_shrink_0().child(
                            div()
                                .text_size(theme::T12)
                                .font_weight(theme::W500)
                                .text_color(color)
                                .child(mark),
                        ),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(theme::T12)
                                    .font_weight(theme::W500)
                                    .text_color(p.label)
                                    .child(item.label.clone()),
                            )
                            .child(
                                div()
                                    .text_size(theme::T12)
                                    .text_color(p.label_2)
                                    .child(item.detail.clone()),
                            ),
                    )
                    .into_any_element()
            })
            .collect();
        div()
            .id("export-confirm")
            .role(Role::Dialog)
            .accessibility_id("hl.export-confirm")
            .aria_label("書き出し前の確認")
            .absolute()
            .top(px(60.))
            .right(px(324.))
            .w(px(420.))
            .p(px(12.))
            .rounded(theme::R20)
            .bg(p.glass_2)
            .border_1()
            .border_color(p.float_line)
            .child(
                v_flex()
                    .gap(px(12.))
                    .child(
                        v_flex()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(theme::T14)
                                    .font_weight(theme::W500)
                                    .text_color(p.label)
                                    .child("書き出し前の確認"),
                            )
                            .child(
                                div()
                                    .text_size(theme::T12)
                                    .text_color(p.label_2)
                                    .text_ellipsis()
                                    .child(pending.output.display().to_string()),
                            ),
                    )
                    .child(
                        v_flex()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(theme::T12)
                                    .text_color(p.label_2)
                                    .child("形式"),
                            )
                            .child(
                                h_flex()
                                    .gap(px(4.))
                                    .child(self.choice_button(
                                        "export-format-current",
                                        "現在",
                                        pending.choice == ExportFormatChoice::Current,
                                        true,
                                        cx,
                                        |this, _, cx| {
                                            this.set_pending_export_format(
                                                ExportFormatChoice::Current,
                                            );
                                            cx.notify();
                                        },
                                    ))
                                    .child(self.choice_button(
                                        "export-format-wide",
                                        "16:9",
                                        pending.choice == ExportFormatChoice::Wide16x9,
                                        true,
                                        cx,
                                        |this, _, cx| {
                                            this.set_pending_export_format(
                                                ExportFormatChoice::Wide16x9,
                                            );
                                            cx.notify();
                                        },
                                    ))
                                    .child(self.choice_button(
                                        "export-format-vertical",
                                        "9:16",
                                        pending.choice == ExportFormatChoice::Vertical9x16,
                                        true,
                                        cx,
                                        |this, _, cx| {
                                            this.set_pending_export_format(
                                                ExportFormatChoice::Vertical9x16,
                                            );
                                            cx.notify();
                                        },
                                    ))
                                    .child(self.choice_button(
                                        "export-format-both",
                                        "両方",
                                        pending.choice == ExportFormatChoice::Both,
                                        true,
                                        cx,
                                        |this, _, cx| {
                                            this.set_pending_export_format(
                                                ExportFormatChoice::Both,
                                            );
                                            cx.notify();
                                        },
                                    )),
                            ),
                    )
                    .child(v_flex().gap(px(8.)).children(rows))
                    .child(
                        h_flex()
                            .justify_end()
                            .gap(px(8.))
                            .child(self.button(
                                "export-cancel",
                                "やめる",
                                false,
                                true,
                                cx,
                                |this, _, cx| {
                                    this.cancel_pending_export();
                                    cx.notify();
                                },
                            ))
                            .child(self.button(
                                "export-start",
                                "書き出す",
                                true,
                                can_start,
                                cx,
                                |this, _, cx| {
                                    this.confirm_pending_export();
                                    cx.notify();
                                },
                            )),
                    ),
            )
            .into_any_element()
    }

    pub(in crate::app) fn vector_icon_button(
        &self,
        id: &'static str,
        label: impl Into<SharedString>,
        icon: ui::FrostIcon,
        enabled: bool,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let p = self.pal;
        let label = label.into();
        let mut el = div()
            .id(id)
            .role(Role::Button)
            .accessibility_id(format!("hl.{id}"))
            .aria_label(label)
            .w(px(32.))
            .h(px(32.))
            .rounded(theme::R16)
            .flex()
            .items_center()
            .justify_center()
            .child(ui::frost_icon(icon, p.label_2));
        if enabled {
            el = el
                .focusable()
                .tab_stop(true)
                .cursor_pointer()
                .hover(move |style| style.bg(p.fill_2))
                .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)));
        } else {
            el = el.opacity(0.32);
        }
        el
    }

    pub(in crate::app) fn theme_icon_button(
        &self,
        id: &'static str,
        label: &'static str,
        icon: ui::FrostIcon,
        active: bool,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let p = self.pal;
        div()
            .id(id)
            .role(Role::RadioButton)
            .accessibility_id(format!("hl.{id}"))
            .aria_label(label)
            .aria_toggled(if active {
                Toggled::True
            } else {
                Toggled::False
            })
            .w(px(28.))
            .h(px(24.))
            .rounded(theme::R12)
            .flex()
            .items_center()
            .justify_center()
            .bg(if active {
                p.inv
            } else {
                theme::alpha(p.fill, 0.0)
            })
            .hover(move |style| if active { style } else { style.bg(p.fill_2) })
            .focusable()
            .tab_stop(true)
            .cursor_pointer()
            .child(ui::frost_icon(
                icon,
                if active { p.inv_fg } else { p.label_3 },
            ))
            .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
    }

    pub(in crate::app) fn render_toolbar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.pal;
        let file = self
            .model
            .file_path()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "新規 EditList".into());
        let dirty = self.model.dirty();
        let export_running = self.export.as_ref().is_some_and(|e| e.running);
        let export_retry_count = self
            .export
            .as_ref()
            .filter(|export| !export.running)
            .map_or(0, |export| export.retry_jobs.len());
        let export_text = self.export.as_ref().map(|e| {
            if e.running {
                let pct = if e.total > 0 {
                    e.done as f64 / e.total as f64 * 100.0
                } else {
                    0.0
                };
                format!(
                    "書き出し中・{}・{}/{}・{:.0}%",
                    export_stage_label(e.stage),
                    e.job_index + 1,
                    e.job_count,
                    pct
                )
            } else {
                e.status.clone()
            }
        });
        let meta = format!(
            "{} 素材・{} クリップ・{}{}",
            self.bin.len().max(self.model.source_count()),
            self.model.video_clips().len(),
            format_time(self.model.timeline_duration(), true),
            if dirty { "・未保存" } else { "" }
        );
        let undo_button = self.vector_icon_button(
            "undo",
            "元に戻す",
            ui::FrostIcon::Undo,
            self.model.undo_depth() > 0,
            cx,
            |this, _, cx| {
                if this.model.apply_edit(crate::model::Edit::Undo) {
                    this.synchronize_bin_with_model();
                    this.preview_key = None;
                    this.preview_queue.invalidate_completed();
                    this.request_preview();
                }
                cx.notify();
            },
        );
        let redo_button = self.vector_icon_button(
            "redo",
            "やり直す",
            ui::FrostIcon::Redo,
            self.model.redo_depth() > 0,
            cx,
            |this, _, cx| {
                if this.model.apply_edit(crate::model::Edit::Redo) {
                    this.synchronize_bin_with_model();
                    this.preview_key = None;
                    this.preview_queue.invalidate_completed();
                    this.request_preview();
                }
                cx.notify();
            },
        );
        let dark_active = self.pal.dark;
        let theme_dark = self.theme_icon_button(
            "theme-dark",
            "ダーク",
            ui::FrostIcon::Moon,
            dark_active,
            cx,
            |this, _, cx| {
                this.pal = Palette::dark();
                crate::ui_prefs::set_theme_dark(Some(true));
                cx.notify();
            },
        );
        let theme_light = self.theme_icon_button(
            "theme-light",
            "ライト",
            ui::FrostIcon::Sun,
            !dark_active,
            cx,
            |this, _, cx| {
                this.pal = Palette::light();
                crate::ui_prefs::set_theme_dark(Some(false));
                cx.notify();
            },
        );
        h_flex()
            .id("main-toolbar")
            .role(Role::Toolbar)
            .accessibility_id("hl.main-toolbar")
            .aria_label("主操作")
            .h(px(52.))
            .px(px(12.))
            .gap(px(8.))
            .items_center()
            .child(
                h_flex()
                    .w(px(260.))
                    .gap(px(8.))
                    .items_center()
                    .child(
                        h_flex()
                            .w(px(16.))
                            .h(px(16.))
                            .items_end()
                            .gap(px(2.))
                            .child(
                                div()
                                    .w(px(4.))
                                    .h(px(8.))
                                    .rounded(px(2.))
                                    .bg(p.label)
                                    .opacity(0.45),
                            )
                            .child(div().w(px(4.)).h(px(16.)).rounded(px(2.)).bg(p.label))
                            .child(
                                div()
                                    .w(px(4.))
                                    .h(px(12.))
                                    .rounded(px(2.))
                                    .bg(p.label)
                                    .opacity(0.7),
                            ),
                    )
                    .child(
                        div()
                            .text_size(theme::T14)
                            .font_weight(theme::W500)
                            .child("Highlight"),
                    ),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(theme::T13)
                            .font_weight(theme::W500)
                            .whitespace_nowrap()
                            .child(file),
                    )
                    .child(div().w(px(6.)).h(px(6.)).rounded(px(3.)).bg(p.label_3))
                    .child(
                        div()
                            .text_size(theme::T12)
                            .text_color(p.label_3)
                            .text_ellipsis()
                            .child(meta),
                    )
                    .child(undo_button)
                    .child(redo_button),
            )
            .children(export_text.map(|text| {
                div()
                    .max_w(px(220.))
                    .text_size(theme::T12)
                    .text_color(p.label_3)
                    .text_ellipsis()
                    .child(text)
                    .into_any_element()
            }))
            .children((export_retry_count > 0).then(|| {
                self.button(
                    "export-retry-failed",
                    format!("失敗分を再試行・{export_retry_count} 件"),
                    false,
                    true,
                    cx,
                    |this, _, cx| {
                        this.retry_failed_export();
                        cx.notify();
                    },
                )
                .into_any_element()
            }))
            .child(
                self.ghost_button("new", "新規", true, cx, |this, window, cx| {
                    this.confirm_unsaved_then(PendingProjectAction::New, window, cx);
                    cx.notify();
                }),
            )
            .child(
                self.ghost_button("open", "開く", true, cx, |this, window, cx| {
                    this.confirm_unsaved_then(PendingProjectAction::Open, window, cx)
                }),
            )
            .child(
                self.button("save", "保存", false, true, cx, |this, window, cx| {
                    this.save_current(window, cx)
                }),
            )
            .child(self.button(
                "export",
                "書き出し",
                true,
                export_button_enabled(!self.model.video_clips().is_empty(), export_running),
                cx,
                |this, _, cx| this.export_dialog(cx),
            ))
            .child(
                h_flex()
                    .p(px(2.))
                    .rounded(theme::R16)
                    .bg(p.fill)
                    .child(theme_dark)
                    .child(theme_light),
            )
    }

    pub(in crate::app) fn render_bin(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.pal;
        let row_count = self.bin.len();
        // 実体キーは登録時の保持値を使い、描画では stat しない（監査 hl#10）。
        let thumb_requests = self
            .bin
            .iter()
            .map(|meta| {
                let key = self.cached_media_key(&meta.path);
                (
                    format!("src:{key}:poster"),
                    meta.path.clone(),
                    (meta.duration_seconds * 0.5).max(0.0),
                )
            })
            .collect::<Vec<_>>();
        for (thumb_key, path, time) in thumb_requests {
            self.ensure_thumbnail(thumb_key, path, time, 176);
        }
        let rows: Vec<AnyElement> = self
            .bin
            .iter()
            .enumerate()
            .map(|(i, meta)| {
                let selected = self.selected_bin == Some(i);
                let key = self.cached_media_key(&meta.path);
                let chip = if self.analysis.contains_key(&key) {
                    ("解析済み".to_string(), p.ok)
                } else if let Some(status) = self.analysis_status.get(&key) {
                    if status.error.is_some() {
                        ("失敗".to_string(), p.warn)
                    } else if status.active {
                        (format!("解析中 {:.0}%", status.progress * 100.0), p.warn)
                    } else if status.queued {
                        ("解析待ち".to_string(), p.label_3)
                    } else {
                        ("未解析".to_string(), p.label_3)
                    }
                } else {
                    ("未解析".to_string(), p.label_3)
                };
                let thumb_key = format!("src:{key}:poster");
                let thumb = self.thumbnail(&thumb_key);
                // 件数はレビュー行と同じ候補一覧から出す（監査 hl#3）。
                // イベントの生数はシーン変化などを含むので使わない。
                let kill_count = (0..self.model.source_count())
                    .find(|&si| {
                        self.model
                            .source_path(si)
                            .map(|path| self.analysis_key_for_text(path) == key)
                            .unwrap_or(false)
                    })
                    .map_or(0, |si| self.kill_rows_for_source(si).len());
                let progress = self.analysis_status.get(&key).map_or(
                    if self.analysis.contains_key(&key) {
                        1.0
                    } else {
                        0.0
                    },
                    |status| status.progress.clamp(0.0, 1.0) as f32,
                );
                let name = meta
                    .path
                    .file_stem()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| meta.path.display().to_string());
                let name = name.strip_prefix("Replay ").unwrap_or(&name).to_string();
                let source_stable_id = self
                    .source_index_for_path(&meta.path.to_string_lossy())
                    .and_then(|source_index| self.model.source_id(source_index))
                    .map(str::to_string)
                    .unwrap_or_else(|| key.clone());
                let source_key = crate::accessibility::automation_key(&source_stable_id);
                let a11y_label = format!(
                    "{}・{}x{}・{:.0}fps・{}・{}",
                    name,
                    meta.width,
                    meta.height,
                    meta.fps,
                    format_time(meta.duration_seconds, false),
                    chip.0
                );
                div()
                    .id(format!("source-{source_key}"))
                    .role(Role::ListItem)
                    .accessibility_id(format!("hl.source.{source_key}"))
                    .aria_label(a11y_label)
                    .aria_selected(selected)
                    .aria_position_in_set(i)
                    .aria_size_of_set(row_count)
                    .focusable()
                    .tab_stop(true)
                    .mx(px(8.))
                    .mb(px(4.))
                    .p(px(8.))
                    .rounded(theme::R12)
                    .bg(if selected {
                        p.fill_2
                    } else {
                        theme::alpha(p.fill, 0.0)
                    })
                    .border_1()
                    .border_color(if selected {
                        p.glass_line
                    } else {
                        theme::alpha(p.glass_line, 0.0)
                    })
                    .hover(move |style| {
                        if selected {
                            style.bg(p.fill_2)
                        } else {
                            style.bg(p.fill)
                        }
                    })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select_bin(i);
                        cx.notify();
                    }))
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(12.))
                            .child(
                                div()
                                    .relative()
                                    .h(px(52.))
                                    .w(px(88.))
                                    .flex_shrink_0()
                                    .rounded(theme::R8)
                                    .overflow_hidden()
                                    .border_1()
                                    .border_color(p.glass_line)
                                    .bg(p.fill_2)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .children(thumb.clone().map(|image| {
                                        img(image)
                                            .size_full()
                                            .object_fit(ObjectFit::Cover)
                                            .into_any_element()
                                    }))
                                    .children(thumb.is_none().then(|| {
                                        div()
                                            .text_size(theme::T12)
                                            .text_color(p.label_3)
                                            .child("読込中")
                                            .into_any_element()
                                    }))
                                    .child(
                                        div()
                                            .absolute()
                                            .right(px(4.))
                                            .bottom(px(4.))
                                            .px(px(4.))
                                            .h(px(16.))
                                            .rounded(px(4.))
                                            .bg(theme::rgba(0, 0, 0, 0.56))
                                            .flex()
                                            .items_center()
                                            .font_family(theme::MONO)
                                            .text_size(theme::T12)
                                            .text_color(theme::hex(0xffffff))
                                            .child(format_time(meta.duration_seconds, false)),
                                    ),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_size(theme::T13)
                                            .font_weight(theme::W500)
                                            .text_ellipsis()
                                            .child(name),
                                    )
                                    .child(
                                        div()
                                            .mt(px(2.))
                                            .font_family(theme::MONO)
                                            .text_size(theme::T12)
                                            .text_color(p.label_3)
                                            .text_ellipsis()
                                            .child(format!(
                                                "{}x{}・{:.0} fps",
                                                meta.width, meta.height, meta.fps
                                            )),
                                    )
                                    .child(
                                        h_flex()
                                            .mt(px(4.))
                                            .items_center()
                                            .gap(px(8.))
                                            .child(
                                                h_flex()
                                                    .px(px(8.))
                                                    .h(px(20.))
                                                    .rounded(theme::R10)
                                                    .items_center()
                                                    .gap(px(4.))
                                                    .bg(p.fill_2)
                                                    .child(
                                                        div()
                                                            .w(px(6.))
                                                            .h(px(6.))
                                                            .rounded(px(3.))
                                                            .bg(chip.1),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(theme::T12)
                                                            .text_color(p.label_2)
                                                            .child(chip.0.clone()),
                                                    ),
                                            )
                                            .children((kill_count > 0).then(|| {
                                                div()
                                                    .text_size(theme::T12)
                                                    .text_color(p.label_3)
                                                    .whitespace_nowrap()
                                                    .child(format!("キル候補 {kill_count} 件"))
                                                    .into_any_element()
                                            }))
                                            .children((progress > 0.0 && progress < 1.0).then(
                                                || {
                                                    div()
                                                        .flex_1()
                                                        .h(px(4.))
                                                        .rounded(px(2.))
                                                        .bg(p.fill_2)
                                                        .child(
                                                            div()
                                                                .h_full()
                                                                .w(relative(progress))
                                                                .rounded(px(2.))
                                                                .bg(p.label_2),
                                                        )
                                                        .into_any_element()
                                                },
                                            )),
                                    ),
                            ),
                    )
                    .into_any_element()
            })
            .collect();
        self.panel(
            v_flex()
                .size_full()
                .child(
                    h_flex()
                        .h(px(48.))
                        .px(px(12.))
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(theme::T14)
                                .font_weight(theme::W500)
                                .child("素材"),
                        )
                        .child(div().text_size(theme::T12).text_color(p.label_3).child(
                            if self.scanning {
                                "読み込み中".to_string()
                            } else {
                                format!("{row_count} 本")
                            },
                        )),
                )
                .child(
                    div().px(px(12.)).pb(px(8.)).child(
                        h_flex()
                            .gap(px(8.))
                            .child(self.button(
                                "pick-folder",
                                "フォルダー",
                                false,
                                true,
                                cx,
                                |this, _, cx| this.folder_dialog(cx),
                            ))
                            .child(self.button(
                                "pick-media-file",
                                "ファイル",
                                false,
                                true,
                                cx,
                                |this, _, cx| this.media_file_dialog(cx),
                            )),
                    ),
                )
                .child(
                    v_flex()
                        .id("source-list")
                        .role(Role::List)
                        .accessibility_id("hl.source-list")
                        .aria_label("素材一覧")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .children(rows),
                )
                .children((!self.scanning && !self.scan_pending.is_empty()).then(|| {
                    div().px(px(12.)).pb(px(8.)).child(self.button(
                        "scan-more",
                        format!("さらに読む・{} 件", self.scan_pending.len()),
                        false,
                        true,
                        cx,
                        |this, _, cx| {
                            this.load_more_scanned_media();
                            cx.notify();
                        },
                    ))
                }))
                .children(self.selected_bin.is_some().then(|| {
                    div().px(px(12.)).pb(px(4.)).child(self.button(
                        "add-clip",
                        "タイムラインに追加",
                        true,
                        true,
                        cx,
                        |this, _, cx| {
                            this.add_selected_clip();
                            cx.notify();
                        },
                    ))
                }))
                .child(
                    div().px(px(12.)).pb(px(12.)).child(
                        div()
                            .h(px(48.))
                            .rounded(theme::R12)
                            .border_1()
                            .border_dashed()
                            .border_color(p.glass_line)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(theme::T12)
                            .text_color(p.label_3)
                            .child("録画をここにドロップ"),
                    ),
                )
                .into_any_element(),
        )
    }

    pub(in crate::app) fn panel(&self, content: AnyElement) -> Div {
        div()
            .relative()
            .size_full()
            .rounded(theme::R20)
            .overflow_hidden()
            .child(ui::glass_surface(self.pal, theme::R20, self.glass))
            .child(content)
    }

    pub(in crate::app) fn current_player_image(&mut self) -> Option<Arc<RenderImage>> {
        self.player_img.clone()
    }

    pub(in crate::app) fn render_preview(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.pal;
        let img = if self.playing {
            self.current_player_image()
        } else {
            self.preview_img
                .clone()
                .or_else(|| self.current_player_image())
        };
        let status = if self.playing {
            if self.playback_audio_error.is_some() {
                "音声なし".to_string()
            } else {
                "".to_string()
            }
        } else if let Some(e) = &self.playback_error {
            format!("再生プレビュー: {e}")
        } else if let Some(e) = &self.preview_error {
            format!("合成プレビュー: {e}")
        } else if !self.preview_queue.has_pending() {
            "".to_string()
        } else {
            "プレビューを作っています".to_string()
        };
        let time = format_time(self.model.playhead(), true);
        let total = format_time(self.model.timeline_duration(), true);
        let canvas_img = img.clone();
        let playing = self.playing;
        let playback_ring = self.playback_ring.clone();
        let playback_sync_control = self.playback_sync_control.clone();
        let scanout_sync = self.scanout_sync.clone();
        let playback_started_at = self.playback_started_at;
        let output_fps = self.model.output_fps();
        let scrub_paint = PreviewScrubPaint {
            duration: self.model.timeline_duration(),
            spans: self.model.clip_spans(),
            kills: self
                .kill_occurrences()
                .into_iter()
                .filter_map(|row| row.output_time)
                .collect(),
            playhead: self.model.playhead(),
        };
        let scrub_bounds = self.preview_scrub_bounds.clone();
        let paint_p = p;
        let current_clip_chip =
            self.model
                .clip_at_time(self.model.playhead())
                .and_then(|(clip_index, _, local, _)| {
                    let clip = &self.model.video_clips()[clip_index];
                    let speed = clip.time_map.speed_at(local);
                    ((speed - 1.0).abs() >= 0.05)
                        .then(|| format!("クリップ {}・{:.2}×", clip_index + 1, speed))
                });
        let show_safe_area = matches!(
            self.model.delivery_aspect(),
            Some(hl_editlist::DeliveryAspect::Vertical9x16)
        );
        let video = div()
            .id("preview-video")
            .role(Role::Video)
            .accessibility_id("hl.preview-video")
            .aria_label("プレビュー")
            .relative()
            .w_full()
            .aspect_ratio(16.0 / 9.0)
            .rounded(theme::R12)
            .overflow_hidden()
            .bg(p.video_bg)
            .child(
                canvas(
                    move |_, _, _| {},
                    move |b, _, window, _| {
                        window.paint_quad(fill(b, theme::hex(0x000000)));
                        let mut paint_img = canvas_img.clone();
                        let mut scanout_measurement = None;
                        if playing {
                            let selection_qpc = crate::util::qpc::now_ticks();
                            let prediction = playback_sync_control.scanout_latency_seconds();
                            let predicted_scanout_nanos =
                                crate::util::qpc::ticks_to_nanos(selection_qpc)
                                    + (prediction * 1_000_000_000.0) as u128;
                            if let Some(target_position) = playback_ring.position_at_qpc_nanos(
                                predicted_scanout_nanos,
                                &playback_sync_control,
                            ) && let Some(frame) = playback_ring.nearest(target_position)
                            {
                                playback_ring
                                    .mark_selected(frame.timeline_frame, frame.output_time);
                                paint_img = Some(frame.image.clone());
                                if let Some(audio_clock) = playback_ring.audio_clock() {
                                    scanout_measurement = Some((
                                        PresentSyncMeasurement {
                                            timeline_frame: frame.timeline_frame,
                                            output_time: frame.output_time,
                                            output_fps,
                                            emitted_qpc_ticks: selection_qpc,
                                            audio_clock,
                                        },
                                        selection_qpc,
                                    ));
                                }
                            }
                        }
                        if let Some(img) = &paint_img {
                            let size0 = img.size(0);
                            let iw = i32::from(size0.width).max(1) as f32;
                            let ih = i32::from(size0.height).max(1) as f32;
                            let bw = f32::from(b.size.width);
                            let bh = f32::from(b.size.height);
                            let scale = (bw / iw).min(bh / ih);
                            let tw = iw * scale;
                            let th = ih * scale;
                            let x = f32::from(b.origin.x) + (bw - tw) / 2.0;
                            let y = f32::from(b.origin.y) + (bh - th) / 2.0;
                            let target = Bounds::new(point(px(x), px(y)), size(px(tw), px(th)));
                            let _ = window.paint_image(
                                target,
                                target,
                                Corners::all(theme::R16),
                                img.clone(),
                                0,
                                false,
                            );
                            if show_safe_area {
                                // Platform UI overlays vary, but 5% side and 10%
                                // top/bottom margins are the practical editing
                                // safe area for vertical short-form posts.
                                let color = theme::alpha(theme::hex(0xffffff), 0.42);
                                let left = x + tw * 0.05;
                                let right = x + tw * 0.95;
                                let top = y + th * 0.10;
                                let bottom = y + th * 0.90;
                                for (lx, ly, lw, lh) in [
                                    (left, top, right - left, 1.0),
                                    (left, bottom, right - left, 1.0),
                                    (left, top, 1.0, bottom - top),
                                    (right, top, 1.0, bottom - top),
                                ] {
                                    window.paint_quad(fill(
                                        Bounds::new(point(px(lx), px(ly)), size(px(lw), px(lh))),
                                        color,
                                    ));
                                }
                            }
                        }
                        if let Some((measurement, selection_qpc)) = scanout_measurement
                            && let Some(hwnd) = raw_hwnd(window)
                        {
                            let observe_sync = playback_started_at
                                .map(|started| started.elapsed() >= Duration::from_secs(1))
                                .unwrap_or(false);
                            scanout_sync.submit(
                                hwnd,
                                selection_qpc,
                                measurement,
                                playback_sync_control.clone(),
                                observe_sync,
                            );
                        }
                    },
                )
                .size_full(),
            )
            .children(current_clip_chip.map(|label| {
                div()
                    .absolute()
                    .left(px(12.))
                    .bottom(px(12.))
                    .px(px(8.))
                    .h(px(24.))
                    .rounded(theme::R8)
                    .bg(theme::alpha(p.glass_2, 0.85))
                    .flex()
                    .items_center()
                    .font_family(theme::MONO)
                    .text_size(theme::T12)
                    .text_color(p.label)
                    .child(label)
                    .into_any_element()
            }));
        let play_label = if self.playing { "停止" } else { "再生" };
        let play_icon = if self.playing {
            ui::FrostIcon::Pause
        } else {
            ui::FrostIcon::Play
        };
        let play_button = div()
            .id("play")
            .role(Role::Button)
            .accessibility_id("hl.play")
            .aria_label(play_label)
            .w(px(40.))
            .h(px(40.))
            .rounded(px(20.))
            .bg(p.inv)
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .child(ui::frost_icon(play_icon, p.inv_fg))
            .on_click(cx.listener(|this, _, _, cx| {
                this.toggle_play();
                cx.notify();
            }));
        let prev_kill = self.vector_icon_button(
            "prev-kill",
            "前のキル",
            ui::FrostIcon::PrevKill,
            true,
            cx,
            |this, _, cx| {
                this.seek_adjacent_kill(false);
                cx.notify();
            },
        );
        let next_kill = self.vector_icon_button(
            "next-kill",
            "次のキル",
            ui::FrostIcon::NextKill,
            true,
            cx,
            |this, _, cx| {
                this.seek_adjacent_kill(true);
                cx.notify();
            },
        );
        self.panel(
            v_flex()
                .size_full()
                .child(
                    h_flex().h(px(48.)).px(px(12.)).items_center().child(
                        div()
                            .text_size(theme::T14)
                            .font_weight(theme::W500)
                            .child("プレビュー"),
                    ),
                )
                .child(
                    // 映像・シークバー・再生操作をまとめて縦の中央に置き、余りを上下に分ける
                    v_flex()
                        .flex_1()
                        .min_h_0()
                        .justify_center()
                        .child(
                            div()
                                .px(px(12.))
                                .flex()
                                .justify_center()
                                .child(video.into_any_element()),
                        )
                        .child(
                            div()
                                .id("preview-scrub")
                                .role(Role::Slider)
                                .accessibility_id("hl.preview-scrub")
                                .aria_label("プレビューのシーク")
                                .h(px(20.))
                                .mt(px(8.))
                                .mx(px(12.))
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                                        let b = this.preview_scrub_bounds.get();
                                        let x = f32::from(ev.position.x - b.origin.x);
                                        this.stop_playback_for_seek();
                                        this.model.seek(this.preview_scrub_time_at(x));
                                        this.request_preview();
                                        cx.notify();
                                    }),
                                )
                                .child(
                                    canvas(
                                        move |bounds, _, _| {
                                            scrub_bounds.set(bounds);
                                            bounds
                                        },
                                        move |b, _, window, _| {
                                            ui::paint_preview_scrub(
                                                window,
                                                b,
                                                &scrub_paint,
                                                &paint_p,
                                            );
                                        },
                                    )
                                    .size_full(),
                                ),
                        )
                        .child(
                            h_flex()
                                .h(px(52.))
                                .px(px(12.))
                                .pb(px(12.))
                                .gap(px(8.))
                                .items_center()
                                .child(
                                    h_flex()
                                        .flex_1()
                                        .items_center()
                                        .font_family(theme::MONO)
                                        .text_size(theme::T16)
                                        .font_weight(theme::W500)
                                        .child(format!("{time} "))
                                        .child(
                                            div()
                                                .text_size(theme::T12)
                                                .font_weight(theme::W400)
                                                .text_color(p.label_3)
                                                .child(format!("/ {total}")),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap(px(4.))
                                        .child(prev_kill)
                                        .child(play_button)
                                        .child(next_kill),
                                )
                                .child(
                                    h_flex()
                                        .flex_1()
                                        .items_center()
                                        .justify_end()
                                        .gap(px(8.))
                                        .children((!status.is_empty()).then(|| {
                                            div()
                                                .text_size(theme::T12)
                                                .text_color(p.label_2)
                                                .text_ellipsis()
                                                .child(status.clone())
                                                .into_any_element()
                                        }))
                                        .child(self.button(
                                            "playback-quality",
                                            if self.playback_fast {
                                                "画質 1/2"
                                            } else {
                                                "画質 フル"
                                            },
                                            false,
                                            true,
                                            cx,
                                            |this, _, cx| {
                                                this.toggle_playback_quality();
                                                cx.notify();
                                            },
                                        ))
                                        .child(self.button(
                                            "playback-prefetch",
                                            if self.playback_prefetch {
                                                "先読み あり"
                                            } else {
                                                "先読み なし"
                                            },
                                            false,
                                            true,
                                            cx,
                                            |this, _, cx| {
                                                this.toggle_playback_prefetch();
                                                cx.notify();
                                            },
                                        ))
                                        .child(self.effective_fps_label().into_any_element()),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    pub(in crate::app) fn effective_fps_label(&self) -> Div {
        let p = self.pal;
        let output_fps = self.model.output_fps();
        let degraded =
            self.playing && self.playback_fps > 0.0 && self.playback_fps + 1.0 < output_fps;
        let text = if degraded {
            format!("{output_fps} fps・低下 {:.0}", self.playback_fps)
        } else {
            format!("{output_fps} fps")
        };
        div()
            .h(px(24.))
            .px(px(8.))
            .rounded(theme::R8)
            .bg(p.fill)
            .flex()
            .items_center()
            .font_family(theme::MONO)
            .text_size(theme::T12)
            .text_color(p.label_2)
            .child(text)
    }

    pub(in crate::app) fn mini_button(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        enabled: bool,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let p = self.pal;
        let label = label.into();
        let element_id = id.into();
        let automation_id = format!("hl.{}", element_id);
        let mut el = div()
            .id(element_id)
            .role(Role::Button)
            .accessibility_id(automation_id)
            .aria_label(label.clone())
            .h(px(24.))
            .px(px(8.))
            .rounded(theme::R8)
            .flex()
            .items_center()
            .justify_center()
            .text_size(theme::T12)
            .text_color(p.label)
            .bg(p.fill)
            .child(label);
        if enabled {
            el = el
                .focusable()
                .tab_stop(true)
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)));
        } else {
            el = el.opacity(0.4);
        }
        el
    }
}
