use super::*;

impl EditorModel {
    pub fn audio_tracks(&self) -> &[AudioTrack] {
        &self.edit.audio_tracks
    }

    pub fn selected_audio_track(&self) -> Option<usize> {
        self.selected_audio_track
    }

    pub fn set_selected_audio_track(&mut self, index: Option<usize>) {
        self.selected_audio_track = index.filter(|i| *i < self.edit.audio_tracks.len());
    }

    pub fn add_audio_track(&mut self, path: &str, start: f64) -> usize {
        self.record_undo();
        let index = self.edit.audio_tracks.len();
        let id = format!("audio-{}", self.next_audio);
        self.next_audio += 1;
        self.edit.audio_tracks.push(AudioTrack {
            id,
            path: hl_editlist::normalize_editlist_path_text(path),
            start: rational(start.max(0.0)),
            source_start: RationalTime::ZERO,
            duration: None,
            volume: 1.0,
            fade_in: RationalTime::ZERO,
            fade_out: RationalTime::ZERO,
            ducking: Vec::new(),
        });
        self.selected_audio_track = Some(index);
        self.after_edit_restore();
        index
    }

    pub fn remove_audio_track(&mut self, index: usize) -> bool {
        if index >= self.edit.audio_tracks.len() {
            return false;
        }
        self.record_undo();
        self.edit.audio_tracks.remove(index);
        self.after_edit_restore();
        true
    }

    pub fn move_audio_track(&mut self, index: usize, start: f64) -> bool {
        self.record_undo();
        self.move_audio_track_no_record(index, start)
    }

    pub fn move_audio_track_no_record(&mut self, index: usize, start: f64) -> bool {
        let Some(track) = self.edit.audio_tracks.get_mut(index) else {
            return false;
        };
        track.start = rational(start.max(0.0));
        self.selected_audio_track = Some(index);
        self.after_edit_restore();
        true
    }

    pub fn trim_audio_track_edge(
        &mut self,
        index: usize,
        edge: ClipEdge,
        delta: f64,
        effective_duration: f64,
    ) -> bool {
        self.record_undo();
        self.trim_audio_track_edge_no_record(index, edge, delta, effective_duration)
    }

    pub fn trim_audio_track_edge_no_record(
        &mut self,
        index: usize,
        edge: ClipEdge,
        delta: f64,
        effective_duration: f64,
    ) -> bool {
        if delta.abs() < 1e-9 {
            return false;
        }
        let Some(track) = self.edit.audio_tracks.get_mut(index) else {
            return false;
        };
        let current_duration = track
            .duration
            .map(|d| d.seconds())
            .unwrap_or(effective_duration)
            .max(0.1);
        match edge {
            ClipEdge::Start => {
                let start = track.start.seconds();
                let source_start = track.source_start.seconds();
                let negative_room = start.min(source_start);
                let delta = delta.clamp(-negative_room, (current_duration - 0.1).max(0.0));
                if delta.abs() < 1e-9 {
                    return false;
                }
                track.start = rational(start + delta);
                track.source_start = rational(source_start + delta);
                track.duration = Some(rational((current_duration - delta).max(0.1)));
            }
            ClipEdge::End => {
                track.duration = Some(rational((current_duration + delta).max(0.1)));
            }
        }
        self.selected_audio_track = Some(index);
        self.after_edit_restore();
        true
    }

    pub fn set_audio_source_start(&mut self, index: usize, source_start: f64) -> bool {
        if index >= self.edit.audio_tracks.len() {
            return false;
        }
        self.record_undo();
        self.edit.audio_tracks[index].source_start = rational(source_start.max(0.0));
        self.after_edit_restore();
        true
    }

    pub fn set_audio_duration(&mut self, index: usize, duration: Option<f64>) -> bool {
        if index >= self.edit.audio_tracks.len() {
            return false;
        }
        self.record_undo();
        self.edit.audio_tracks[index].duration = duration.map(|d| rational(d.max(0.1)));
        self.after_edit_restore();
        true
    }

    pub fn set_audio_volume(&mut self, index: usize, volume: f64) -> bool {
        if index >= self.edit.audio_tracks.len() {
            return false;
        }
        self.record_undo();
        self.edit.audio_tracks[index].volume = volume.clamp(0.0, 4.0);
        self.after_edit_restore();
        true
    }

    pub fn set_audio_fades(&mut self, index: usize, fade_in: f64, fade_out: f64) -> bool {
        if index >= self.edit.audio_tracks.len() {
            return false;
        }
        self.record_undo();
        self.edit.audio_tracks[index].fade_in = rational(fade_in.clamp(0.0, 30.0));
        self.edit.audio_tracks[index].fade_out = rational(fade_out.clamp(0.0, 30.0));
        self.after_edit_restore();
        true
    }

    pub fn add_ducking_region(
        &mut self,
        index: usize,
        start: f64,
        duration: f64,
        gain: f64,
    ) -> Option<usize> {
        if index >= self.edit.audio_tracks.len() {
            return None;
        }
        self.record_undo();
        let duck = DuckingRegion {
            start: rational(start.max(0.0)),
            duration: rational(duration.clamp(0.05, 600.0)),
            gain: gain.clamp(0.0, 1.0),
        };
        let track = &mut self.edit.audio_tracks[index];
        let pos = track
            .ducking
            .partition_point(|d| d.start.seconds() < duck.start.seconds());
        track.ducking.insert(pos, duck);
        self.after_edit_restore();
        Some(pos)
    }

    pub fn update_ducking_region(
        &mut self,
        index: usize,
        duck_index: usize,
        start: f64,
        duration: f64,
        gain: f64,
    ) -> bool {
        let Some(track) = self.edit.audio_tracks.get_mut(index) else {
            return false;
        };
        if duck_index >= track.ducking.len() {
            return false;
        }
        self.record_undo();
        let track = &mut self.edit.audio_tracks[index];
        track.ducking[duck_index] = DuckingRegion {
            start: rational(start.max(0.0)),
            duration: rational(duration.clamp(0.05, 600.0)),
            gain: gain.clamp(0.0, 1.0),
        };
        self.after_edit_restore();
        true
    }

    pub fn remove_ducking_region(&mut self, index: usize, duck_index: usize) -> bool {
        let Some(track) = self.edit.audio_tracks.get_mut(index) else {
            return false;
        };
        if duck_index >= track.ducking.len() {
            return false;
        }
        self.record_undo();
        self.edit.audio_tracks[index].ducking.remove(duck_index);
        self.after_edit_restore();
        true
    }
}
