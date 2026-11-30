mod analysis;
mod audio;
mod draft;
mod effects;
mod markers;
mod settings;
mod shared;

use crate::app::*;

impl HlAppView {
    pub(in crate::app) fn render_side_panel(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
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
            self.choice_button_with_role(
                ("panel-tab", i),
                label,
                tab == value,
                true,
                Role::Tab,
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
                        .id("panel-tablist")
                        .role(Role::TabList)
                        .accessibility_id("hl.panel-tablist")
                        .aria_label("編集パネル")
                        .h(px(36.))
                        .px(px(8.))
                        .gap(px(4.))
                        .items_center()
                        .children(tabs),
                )
                .child(div().h(px(1.)).w_full().bg(p.sep))
                .child(
                    div()
                        .id("panel-content")
                        .flex_1()
                        .min_h_0()
                        .px(px(12.))
                        .py(px(12.))
                        .overflow_y_scroll()
                        .child(content),
                )
                .into_any_element(),
        )
    }
}
