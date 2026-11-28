use super::*;

impl EditorModel {
    pub fn add_speed_key(&mut self, clip_index: usize, t: f64, speed: f64) -> Option<usize> {
        self.record_undo();
        self.add_speed_key_no_record(clip_index, t, speed)
    }

    pub fn add_speed_key_no_record(
        &mut self,
        clip_index: usize,
        t: f64,
        speed: f64,
    ) -> Option<usize> {
        let clip = self.video_clips_mut().get_mut(clip_index)?;
        let duration = Self::clip_output_duration(clip);
        let t = t.clamp(0.0, duration);
        let curve_t = clip.time_map.curve_time_for_output(t);
        let speed = speed.clamp(MIN_SPEED, MAX_SPEED);
        let key = SpeedKeyframe {
            t: rational(curve_t),
            speed,
            ease: Ease::Linear,
        };
        let pos = clip
            .time_map
            .keyframes
            .iter()
            .position(|k| (k.t.seconds() - curve_t).abs() < 0.005)
            .or_else(|| {
                let pos = clip
                    .time_map
                    .keyframes
                    .partition_point(|k| k.t.seconds() < curve_t);
                Some(pos)
            })?;
        if pos < clip.time_map.keyframes.len()
            && (clip.time_map.keyframes[pos].t.seconds() - curve_t).abs() < 0.005
        {
            clip.time_map.keyframes[pos].speed = speed;
        } else {
            clip.time_map.keyframes.insert(pos, key);
        }
        sort_time_keys(&mut clip.time_map);
        self.mark_dirty();
        self.after_edit_restore();
        clip_index_key_pos(self.video_clips().get(clip_index)?, t)
    }

    pub fn move_speed_key(
        &mut self,
        clip_index: usize,
        key_index: usize,
        t: f64,
        speed: f64,
    ) -> Option<usize> {
        self.record_undo();
        self.move_speed_key_no_record(clip_index, key_index, t, speed)
    }

    pub fn move_speed_key_no_record(
        &mut self,
        clip_index: usize,
        key_index: usize,
        t: f64,
        speed: f64,
    ) -> Option<usize> {
        let clip = self.video_clips_mut().get_mut(clip_index)?;
        if key_index >= clip.time_map.keyframes.len() {
            return None;
        }
        sort_time_keys(&mut clip.time_map);
        let duration = Self::clip_output_duration(clip);
        let mut t = t.clamp(0.0, duration);
        if key_index == 0 && clip.time_map.output_offset.is_zero() {
            t = 0.0;
        } else {
            t = t.max(0.005);
        }
        let curve_t = clip.time_map.curve_time_for_output(t);
        clip.time_map.keyframes[key_index].t = rational(curve_t);
        clip.time_map.keyframes[key_index].speed = speed.clamp(MIN_SPEED, MAX_SPEED);
        sort_time_keys(&mut clip.time_map);
        self.mark_dirty();
        self.after_edit_restore();
        clip_index_key_pos(self.video_clips().get(clip_index)?, t)
    }

    pub fn delete_speed_key(&mut self, clip_index: usize, key_index: usize) -> bool {
        self.record_undo();
        self.delete_speed_key_no_record(clip_index, key_index)
    }

    pub fn delete_speed_key_no_record(&mut self, clip_index: usize, key_index: usize) -> bool {
        let Some(clip) = self.video_clips_mut().get_mut(clip_index) else {
            return false;
        };
        if key_index == 0 || key_index >= clip.time_map.keyframes.len() {
            return false;
        }
        clip.time_map.keyframes.remove(key_index);
        self.mark_dirty();
        self.after_edit_restore();
        true
    }

    pub fn set_speed_key_ease(&mut self, clip_index: usize, key_index: usize, ease: Ease) -> bool {
        let Some(clip) = self.video_clips().get(clip_index) else {
            return false;
        };
        if key_index >= clip.time_map.keyframes.len() {
            return false;
        }
        self.record_undo();
        let clip = &mut self.video_clips_mut()[clip_index];
        clip.time_map.keyframes[key_index].ease = ease;
        self.mark_dirty();
        true
    }
}
