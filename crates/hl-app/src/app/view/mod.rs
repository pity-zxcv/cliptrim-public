mod layout;
mod panels;
mod speed;
mod timeline;

use crate::app::*;

impl HlAppView {
    pub(in crate::app) fn render_center(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .gap(px(12.))
            .child(div().flex_1().min_h_0().child(self.render_preview(cx)))
            .child(
                div()
                    .h(px(SPEED_H))
                    .flex_shrink_0()
                    .child(self.render_speed(cx)),
            )
            .child(
                div()
                    .h(px(ui::timeline_layout(self.marker_lane_expanded).timeline_h))
                    .flex_shrink_0()
                    .child(self.render_timeline(cx)),
            )
    }
}

impl Render for HlAppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        for img in self.retired_images.drain(..) {
            let _ = window.drop_image(img);
        }
        for img in self.playback_ring.drain_retired() {
            let _ = window.drop_image(img);
        }
        if self.window_hwnd.is_none() {
            self.window_hwnd = raw_hwnd(window);
        }
        if self.playing {
            // 再生中は scanout ごとに完成済みリングから選び直す。映像の合成は
            // ここでは行わず、再描画自体は表示系の垂直同期に合わせる。
            window.request_animation_frame();
        }
        let p = self.pal;
        let startup = self.startup.clone();
        crate::frame::client_frame(p.dark).child(
            div()
                .id("root")
                .role(Role::Application)
                .accessibility_id("hl.root")
                .aria_label("Highlight")
                .relative()
                .size_full()
                .bg(p.bg)
                .text_color(p.label)
                .font_family(theme::FONT)
                .text_size(theme::T13)
                .line_height(px(20.))
                .track_focus(&self.focus)
                .on_key_down(cx.listener(Self::on_key))
                .child(
                    v_flex().size_full().child(self.render_toolbar(cx)).child(
                        h_flex()
                            .flex_1()
                            .min_h_0()
                            .gap(px(12.))
                            .px(px(12.))
                            .pb(px(12.))
                            .child(
                                div()
                                    .w(px(288.))
                                    .h_full()
                                    .flex_shrink_0()
                                    .child(self.render_bin(cx)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .child(self.render_center(cx)),
                            )
                            .child(
                                div()
                                    .w(px(300.))
                                    .h_full()
                                    .flex_shrink_0()
                                    .child(self.render_side_panel(cx)),
                            ),
                    ),
                )
                .child(self.render_export_confirm(cx))
                .child(
                    div()
                        .absolute()
                        .left(px(312.))
                        .bottom(px(4.))
                        .text_size(theme::T12)
                        .text_color(p.label_3)
                        .child(self.notice.clone()),
                )
                .child(
                    canvas(
                        |_, _, _| {},
                        move |_, _, _, _| startup.borrow_mut().on_paint_end(),
                    )
                    .absolute()
                    .size_0(),
                ),
        )
    }
}

impl Focusable for HlAppView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
