use crate::app::*;

impl HlAppView {
    pub(in crate::app) fn render_settings_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.pal;
        let output = self.model.output_settings().clone();
        let audio_policy = self.model.audio_policy();
        let clip_target = self.model.selected_clip().map(LutTarget::Clip);
        let fps = output.fps.fps();
        let mbps = output.bitrate as f64 / 1_000_000.0;
        let codec_buttons = vec![
            self.choice_button(
                ("codec", 0usize),
                "H.264",
                output.codec == hl_editlist::Codec::H264,
                true,
                cx,
                |this, _, cx| {
                    this.model
                        .apply_edit(crate::model::Edit::SetOutputCodec(hl_editlist::Codec::H264));
                    cx.notify();
                },
            )
            .into_any_element(),
            self.choice_button(
                ("codec", 1usize),
                "HEVC",
                output.codec == hl_editlist::Codec::Hevc,
                true,
                cx,
                |this, _, cx| {
                    this.model
                        .apply_edit(crate::model::Edit::SetOutputCodec(hl_editlist::Codec::Hevc));
                    cx.notify();
                },
            )
            .into_any_element(),
            self.choice_button(
                ("codec", 2usize),
                "AV1",
                output.codec == hl_editlist::Codec::Av1,
                true,
                cx,
                |this, _, cx| {
                    this.model
                        .apply_edit(crate::model::Edit::SetOutputCodec(hl_editlist::Codec::Av1));
                    cx.notify();
                },
            )
            .into_any_element(),
        ];

        let delivery_mode = self.model.delivery_mode();
        let resolution_buttons = [
            (1920, 1080, "1920×1080", None),
            (2560, 1440, "2560×1440", None),
            (
                1080,
                1920,
                "1080×1920 中央",
                Some(hl_editlist::DeliveryMode::CropCenter),
            ),
            (
                1080,
                1920,
                "1080×1920 ぼかし",
                Some(hl_editlist::DeliveryMode::FitOverBlur),
            ),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (w, h, label, mode))| {
            let selected = output.width == w && output.height == h && delivery_mode == mode;
            self.choice_button(
                ("out-resolution", i),
                label,
                selected,
                true,
                cx,
                move |this, _, cx| {
                    this.model
                        .apply_edit(crate::model::Edit::SetOutputLayout(w, h, mode));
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
                        this.model
                            .apply_edit(crate::model::Edit::SetOutputFps(value as u32, 1));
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
                        this.model
                            .apply_edit(crate::model::Edit::SetOutputBitrate(value * 1_000_000));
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
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(theme::T12)
                            .text_color(p.label_2)
                            .child("すりガラスを使う"),
                    )
                    .child(
                        h_flex()
                            .gap(px(4.))
                            .child(self.choice_button(
                                "glass-on",
                                "あり",
                                self.glass,
                                true,
                                cx,
                                |this, _, cx| {
                                    this.glass = true;
                                    crate::ui_prefs::set_glass(true);
                                    cx.notify();
                                },
                            ))
                            .child(self.choice_button(
                                "glass-off",
                                "なし",
                                !self.glass,
                                true,
                                cx,
                                |this, _, cx| {
                                    this.glass = false;
                                    crate::ui_prefs::set_glass(false);
                                    cx.notify();
                                },
                            )),
                    ),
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
                    .child("コーデック"),
            )
            .child(h_flex().gap(px(4.)).children(codec_buttons))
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
                            this.model.apply_edit(crate::model::Edit::SetOutputEncoder(
                                EncoderKind::Hardware,
                            ));
                            cx.notify();
                        },
                    ))
                    .child(self.choice_button(
                        ("encoder", 1usize),
                        "SW",
                        output.encoder == EncoderKind::Software,
                        // AV1 はソフトウェアでは書き出せない（監査 hl#8）。
                        output.codec != hl_editlist::Codec::Av1,
                        cx,
                        |this, _, cx| {
                            this.model.apply_edit(crate::model::Edit::SetOutputEncoder(
                                EncoderKind::Software,
                            ));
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
                            this.model
                                .apply_edit(crate::model::Edit::SetAudioPolicy(AudioPolicy::Mute));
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
                            this.model
                                .apply_edit(crate::model::Edit::SetAudioPolicy(AudioPolicy::Keep));
                            cx.notify();
                        },
                    )),
            )
            .into_any_element()
    }
}
