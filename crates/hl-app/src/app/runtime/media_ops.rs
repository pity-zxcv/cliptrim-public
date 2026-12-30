use crate::app::*;

impl HlAppView {
    pub(in crate::app) fn select_bin(&mut self, index: usize) {
        self.selected_bin = Some(index);
        self.validate_kill_selection();
        if let Some(path) = self.bin.get(index).map(|meta| meta.path.clone()) {
            self.prioritize_analysis_path(&path);
        }
    }

    pub(in crate::app) fn add_selected_clip(&mut self) {
        let Some(bin_index) = self.selected_bin else {
            return;
        };
        let Some(meta) = self.bin.get(bin_index).cloned() else {
            return;
        };
        let Some(source) = self.source_index_for_path(&meta.path.to_string_lossy()) else {
            return;
        };
        match self.model.add_clip_from_source(source, 0.0, None) {
            Ok(index) => {
                self.notice = "クリップを追加しました".into();
                self.model.seek(self.model.clip_start_time(index));
                self.request_waveform(&meta.path.to_string_lossy(), meta.duration_seconds);
                self.enqueue_video_analysis(&meta.path.to_string_lossy());
                self.request_preview();
            }
            Err(e) => self.notice = format!("クリップを追加できません: {e}"),
        }
    }
}
