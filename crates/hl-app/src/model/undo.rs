use super::*;

impl EditorModel {
    pub(super) fn mark_dirty(&mut self) {
        self.dirty = self.edit != self.clean_edit;
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// 取り消し単位を手動で始める（ドラッグ中の連続変更の直前に 1 回呼ぶ）。
    pub fn record_undo(&mut self) {
        self.undo.push(self.edit.clone());
        self.redo.clear();
    }

    pub fn undo(&mut self) -> bool {
        let Some(previous) = self.undo.pop() else {
            return false;
        };
        self.redo.push(self.edit.clone());
        self.edit = previous;
        self.after_edit_restore();
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo.pop() else {
            return false;
        };
        self.undo.push(self.edit.clone());
        self.edit = next;
        self.after_edit_restore();
        true
    }

    pub fn undo_depth(&self) -> usize {
        self.undo.len()
    }

    pub fn redo_depth(&self) -> usize {
        self.redo.len()
    }

    pub(super) fn after_edit_restore(&mut self) {
        self.mark_dirty();
        let len = self.video_clips().len();
        self.selected_clip = self.selected_clip.filter(|i| *i < len);
        if self.selected_clip.is_none() && len > 0 {
            self.selected_clip = Some(len - 1);
        }
        self.selected_audio_track = self
            .selected_audio_track
            .filter(|i| *i < self.edit.audio_tracks.len());
        let marker_ids: HashSet<&str> = self
            .edit
            .markers
            .iter()
            .map(|marker| marker.id.as_str())
            .collect();
        self.selected_marker_ids
            .retain(|id| marker_ids.contains(id.as_str()));
        self.seek(self.playhead);
        self.clamp_view();
    }
}
