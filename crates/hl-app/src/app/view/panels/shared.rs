use crate::app::*;

impl HlAppView {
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

    #[allow(clippy::too_many_arguments)]
    pub(in crate::app) fn stepper_row(
        &self,
        id: &'static str,
        label: &str,
        value: String,
        step: f64,
        enabled: bool,
        cx: &mut Context<Self>,
        on_delta: impl Fn(&mut Self, f64) + 'static,
    ) -> Stateful<Div> {
        let p = self.pal;
        let action = Rc::new(on_delta);
        let minus = action.clone();
        let plus = action.clone();
        let numeric_value = crate::accessibility::stepper_numeric_value(&value);
        let mut row = h_flex()
            .id(id)
            .role(Role::SpinButton)
            .accessibility_id(format!("hl.{id}"))
            .aria_label(label.to_string())
            .aria_value(value.clone())
            .aria_numeric_value_step(step)
            .h(px(28.))
            .items_center()
            .gap(px(4.));
        if let Some(value) = numeric_value {
            row = row.aria_numeric_value(value);
        }
        if enabled {
            row = row.focusable().tab_stop(true);
            let weak = cx.entity().downgrade();
            let increment = action.clone();
            row = row.on_a11y_action(AccessibleAction::Increment, move |_, _, cx| {
                let increment = increment.clone();
                weak.update(cx, |this, cx| {
                    increment(this, step);
                    cx.notify();
                })
                .ok();
            });
            let weak = cx.entity().downgrade();
            let decrement = action.clone();
            row = row.on_a11y_action(AccessibleAction::Decrement, move |_, _, cx| {
                let decrement = decrement.clone();
                weak.update(cx, |this, cx| {
                    decrement(this, -step);
                    cx.notify();
                })
                .ok();
            });
            if let Some(current) = numeric_value {
                let weak = cx.entity().downgrade();
                let set_value = action.clone();
                row = row.on_a11y_action(AccessibleAction::SetValue, move |data, _, cx| {
                    let Some(target) = crate::accessibility::action_numeric_value(data) else {
                        return;
                    };
                    let set_value = set_value.clone();
                    weak.update(cx, |this, cx| {
                        set_value(this, target - current);
                        cx.notify();
                    })
                    .ok();
                });
            }
        }
        row.child(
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

    pub(in crate::app) fn lut_slider(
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
        let (element_id, automation_id, label) = match target {
            LutTarget::Clip(_) => (
                ElementId::from("lut-slider-clip"),
                "hl.lut-slider.clip",
                "クリップ LUT の強さ",
            ),
            LutTarget::Project => (
                ElementId::from("lut-slider-project"),
                "hl.lut-slider.project",
                "プロジェクト LUT の強さ",
            ),
        };
        let mut slider = div()
            .id(element_id)
            .role(Role::Slider)
            .accessibility_id(automation_id)
            .aria_label(label)
            .aria_numeric_value(intensity)
            .aria_min_numeric_value(0.0)
            .aria_max_numeric_value(1.0)
            .aria_numeric_value_step(0.05)
            .aria_orientation(Orientation::Horizontal)
            .relative()
            .h(px(24.))
            .w_full()
            .cursor_pointer();
        if enabled {
            slider = slider.focusable().tab_stop(true);
            for action in [AccessibleAction::Increment, AccessibleAction::Decrement] {
                let weak = cx.entity().downgrade();
                slider = slider.on_a11y_action(action, move |_, _, cx| {
                    let delta = if action == AccessibleAction::Increment {
                        0.05
                    } else {
                        -0.05
                    };
                    weak.update(cx, |this, cx| {
                        if this.model.set_lut_intensity(target, intensity + delta) {
                            this.request_preview();
                        }
                        cx.notify();
                    })
                    .ok();
                });
            }
            let weak = cx.entity().downgrade();
            slider = slider.on_a11y_action(AccessibleAction::SetValue, move |data, _, cx| {
                let Some(value) = crate::accessibility::action_numeric_value(data) else {
                    return;
                };
                weak.update(cx, |this, cx| {
                    if this.model.set_lut_intensity(target, value) {
                        this.request_preview();
                    }
                    cx.notify();
                })
                .ok();
            });
        }
        slider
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

    pub(in crate::app) fn lut_editor(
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
}
