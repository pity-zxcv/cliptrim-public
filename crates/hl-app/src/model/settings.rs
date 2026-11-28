use super::*;

impl EditorModel {
    pub fn output_settings(&self) -> &OutputSettings {
        &self.edit.project.output
    }

    pub fn audio_policy(&self) -> AudioPolicy {
        self.edit.project.audio_policy
    }

    pub fn set_output_resolution(&mut self, width: u32, height: u32) -> bool {
        if !matches!((width, height), (1920, 1080) | (2560, 1440)) {
            return false;
        }
        self.record_undo();
        self.edit.project.output.width = width;
        self.edit.project.output.height = height;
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

    pub fn set_audio_policy(&mut self, policy: AudioPolicy) -> bool {
        self.record_undo();
        self.edit.project.audio_policy = policy;
        self.after_edit_restore();
        true
    }
}
