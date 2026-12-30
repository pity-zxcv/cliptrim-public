use super::*;

impl EditorModel {
    pub fn delivery_mode(&self) -> Option<DeliveryMode> {
        self.edit.delivery.as_ref().map(|delivery| delivery.mode)
    }

    pub fn delivery_aspect(&self) -> Option<DeliveryAspect> {
        self.edit.delivery.as_ref().map(|delivery| delivery.aspect)
    }

    pub fn output_settings(&self) -> &OutputSettings {
        &self.edit.project.output
    }

    pub fn audio_policy(&self) -> AudioPolicy {
        self.edit.project.audio_policy
    }

    pub fn set_output_resolution(&mut self, width: u32, height: u32) -> bool {
        self.set_output_layout(width, height, None)
    }

    pub fn set_output_layout(
        &mut self,
        width: u32,
        height: u32,
        delivery_mode: Option<DeliveryMode>,
    ) -> bool {
        let horizontal = matches!((width, height), (1920, 1080) | (2560, 1440));
        let vertical = matches!((width, height), (1080, 1920) | (1440, 2560));
        if (!horizontal && !vertical) || (vertical && delivery_mode.is_none()) {
            return false;
        }
        self.record_undo();
        self.edit.project.output.width = width;
        self.edit.project.output.height = height;
        self.edit.delivery = if vertical {
            Some(Delivery {
                aspect: DeliveryAspect::Vertical9x16,
                mode: delivery_mode.unwrap_or(DeliveryMode::CropCenter),
            })
        } else {
            None
        };
        self.after_edit_restore();
        true
    }

    pub fn set_output_fps(&mut self, num: u32, den: u32) -> bool {
        if num == 0 || den == 0 || !(24.0..=240.0).contains(&(num as f64 / den as f64)) {
            return false;
        }
        self.record_undo();
        self.edit.project.output.fps = hl_editlist::RationalRate::new(num, den);
        self.after_edit_restore();
        true
    }

    pub fn set_output_bitrate(&mut self, bitrate: u32) -> bool {
        if !(1_000_000..=200_000_000).contains(&bitrate) {
            return false;
        }
        self.record_undo();
        self.edit.project.output.bitrate = bitrate;
        self.after_edit_restore();
        true
    }

    pub fn set_output_encoder(&mut self, encoder: EncoderKind) -> bool {
        self.record_undo();
        self.edit.project.output.encoder = encoder;
        self.after_edit_restore();
        true
    }

    pub fn set_output_codec(&mut self, codec: Codec) -> bool {
        if self.edit.project.output.codec == codec {
            return false;
        }
        self.record_undo();
        self.edit.project.output.codec = codec;
        // AV1 は Media Foundation が受け付けないのでソフトウェアでは書き出せない
        // （監査 hl#8）。SW 指定のまま残さずハードウェアに合わせる。
        if codec == Codec::Av1 && self.edit.project.output.encoder == EncoderKind::Software {
            self.edit.project.output.encoder = EncoderKind::Hardware;
        }
        self.after_edit_restore();
        true
    }

    pub fn set_audio_policy(&mut self, policy: AudioPolicy) -> bool {
        self.record_undo();
        self.edit.project.audio_policy = policy;
        self.after_edit_restore();
        true
    }
}
