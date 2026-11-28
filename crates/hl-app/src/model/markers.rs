use super::*;

impl EditorModel {
    pub fn markers(&self) -> &[Marker] {
        &self.edit.markers
    }

    pub fn add_marker(&mut self, time: f64, kind: MarkerKind) -> usize {
        self.record_undo();
        let id = format!("marker-{}", self.next_marker);
        self.next_marker += 1;
        let marker = Marker {
            id,
            at: rational(time.max(0.0)),
            kind,
            weight: 1.0,
        };
        let pos = self
            .edit
            .markers
            .partition_point(|m| m.at.seconds() < marker.at.seconds());
        self.edit.markers.insert(pos, marker);
        self.selected_marker_ids.clear();
        self.selected_marker_ids
            .insert(self.edit.markers[pos].id.clone());
        self.after_edit_restore();
        pos
    }

    pub fn select_marker(&mut self, index: usize, additive: bool) -> bool {
        let Some(marker) = self.edit.markers.get(index) else {
            return false;
        };
        let id = marker.id.clone();
        if additive {
            if !self.selected_marker_ids.remove(&id) {
                self.selected_marker_ids.insert(id);
            }
        } else {
            self.selected_marker_ids.clear();
            self.selected_marker_ids.insert(id);
        }
        true
    }

    pub fn clear_marker_selection(&mut self) {
        self.selected_marker_ids.clear();
    }

    pub fn marker_selected(&self, index: usize) -> bool {
        self.edit
            .markers
            .get(index)
            .is_some_and(|m| self.selected_marker_ids.contains(&m.id))
    }

    pub fn selected_marker_indices(&self) -> Vec<usize> {
        self.edit
            .markers
            .iter()
            .enumerate()
            .filter_map(|(i, marker)| self.selected_marker_ids.contains(&marker.id).then_some(i))
            .collect()
    }

    pub fn delete_selected_markers(&mut self) -> bool {
        let indices = self.selected_marker_indices();
        if indices.is_empty() {
            return false;
        }
        self.record_undo();
        for index in indices.into_iter().rev() {
            self.edit.markers.remove(index);
        }
        self.selected_marker_ids.clear();
        self.after_edit_restore();
        true
    }

    pub fn move_markers_no_record(&mut self, indices: &[usize], delta: f64) -> bool {
        let mut moved = false;
        for &index in indices {
            if let Some(marker) = self.edit.markers.get_mut(index) {
                marker.at = rational((marker.at.seconds() + delta).max(0.0));
                moved = true;
            }
        }
        if moved {
            self.edit
                .markers
                .sort_by(|a, b| a.at.seconds().total_cmp(&b.at.seconds()));
            self.after_edit_restore();
        }
        moved
    }

    pub fn move_markers(&mut self, indices: &[usize], delta: f64) -> bool {
        self.record_undo();
        self.move_markers_no_record(indices, delta)
    }

    pub fn move_selected_markers_frames(&mut self, frames: i32) -> bool {
        let indices = self.selected_marker_indices();
        if indices.is_empty() {
            return false;
        }
        self.record_undo();
        self.move_markers_no_record(&indices, frames as f64 / self.output_fps())
    }

    pub fn set_selected_marker_kind(&mut self, kind: MarkerKind) -> bool {
        let indices = self.selected_marker_indices();
        if indices.is_empty() {
            return false;
        }
        self.record_undo();
        for index in indices {
            if let Some(marker) = self.edit.markers.get_mut(index) {
                marker.kind = kind;
            }
        }
        self.after_edit_restore();
        true
    }
}
