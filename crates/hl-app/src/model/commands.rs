//! 画面から渡す編集操作。結果は編集が適用されたかどうか。
//! NoRecord はドラッグ開始時に履歴を確保した呼び出し元が使う。
use super::*;

pub(crate) enum Edit<'a> {
    SetOutputLayout(u32, u32, Option<DeliveryMode>),
    SetOutputFps(u32, u32),
    SetOutputBitrate(u32),
    SetOutputEncoder(EncoderKind),
    SetOutputCodec(Codec),
    SetAudioPolicy(AudioPolicy),
    DeleteSpeedKey(usize, usize),
    SetSpeedKeyEase(usize, usize, Ease),
    RemoveAudioTrack(usize),
    MoveAudioTrack(usize, f64),
    MoveAudioTrackNoRecord(usize, f64),
    TrimAudioTrackEdgeNoRecord(usize, ClipEdge, f64, f64),
    SetAudioSourceStart(usize, f64),
    SetAudioDuration(usize, Option<f64>),
    SetAudioVolume(usize, f64),
    SetAudioFades(usize, f64, f64),
    UpdateDuckingRegion(usize, usize, f64, f64, f64),
    RemoveDuckingRegion(usize, usize),
    SelectMarker(usize, bool),
    MoveMarkersNoRecord(&'a [usize], f64),
    MoveSelectedMarkersFrames(i32),
    SetSelectedMarkerKind(MarkerKind),
    DeleteImpact(usize, usize),
    MoveImpact(usize, usize, f64),
    SetImpactValues(usize, usize, f64, f64, f64, f64),
    SetImpactPunchKind(usize, usize, PunchKind),
    SetLutPath(LutTarget, &'a str),
    ClearLut(LutTarget),
    SetLutIntensity(LutTarget, f64),
    SetLutIntensityNoRecord(LutTarget, f64),
    DeleteClip(usize),
    ReorderClip(usize, usize),
    ReorderClipNoRecord(usize, usize),
    TrimClipOutputEdgeNoRecord(usize, ClipEdge, f64),
    Undo,
    Redo,
    DeleteSelectedMarkers,
}
impl EditorModel {
    pub(crate) fn apply_edit(&mut self, change: Edit<'_>) -> bool {
        match change {
            Edit::SetOutputLayout(width, height, delivery_mode) => {
                self.set_output_layout(width, height, delivery_mode)
            }
            Edit::SetOutputFps(num, den) => self.set_output_fps(num, den),
            Edit::SetOutputBitrate(bitrate) => self.set_output_bitrate(bitrate),
            Edit::SetOutputEncoder(encoder) => self.set_output_encoder(encoder),
            Edit::SetOutputCodec(codec) => self.set_output_codec(codec),
            Edit::SetAudioPolicy(policy) => self.set_audio_policy(policy),
            Edit::DeleteSpeedKey(clip_index, key_index) => {
                self.delete_speed_key(clip_index, key_index)
            }
            Edit::SetSpeedKeyEase(clip_index, key_index, ease) => {
                self.set_speed_key_ease(clip_index, key_index, ease)
            }
            Edit::RemoveAudioTrack(index) => self.remove_audio_track(index),
            Edit::MoveAudioTrack(index, start) => self.move_audio_track(index, start),
            Edit::MoveAudioTrackNoRecord(index, start) => {
                self.move_audio_track_no_record(index, start)
            }
            Edit::TrimAudioTrackEdgeNoRecord(index, edge, delta, effective_duration) => {
                self.trim_audio_track_edge_no_record(index, edge, delta, effective_duration)
            }
            Edit::SetAudioSourceStart(index, source_start) => {
                self.set_audio_source_start(index, source_start)
            }
            Edit::SetAudioDuration(index, duration) => self.set_audio_duration(index, duration),
            Edit::SetAudioVolume(index, volume) => self.set_audio_volume(index, volume),
            Edit::SetAudioFades(index, fade_in, fade_out) => {
                self.set_audio_fades(index, fade_in, fade_out)
            }
            Edit::UpdateDuckingRegion(index, duck_index, start, duration, gain) => {
                self.update_ducking_region(index, duck_index, start, duration, gain)
            }
            Edit::RemoveDuckingRegion(index, duck_index) => {
                self.remove_ducking_region(index, duck_index)
            }
            Edit::SelectMarker(index, additive) => self.select_marker(index, additive),
            Edit::MoveMarkersNoRecord(indices, delta) => {
                self.move_markers_no_record(indices, delta)
            }
            Edit::MoveSelectedMarkersFrames(frames) => self.move_selected_markers_frames(frames),
            Edit::SetSelectedMarkerKind(kind) => self.set_selected_marker_kind(kind),
            Edit::DeleteImpact(clip_index, effect_index) => {
                self.delete_impact(clip_index, effect_index)
            }
            Edit::MoveImpact(clip_index, effect_index, at) => {
                self.move_impact(clip_index, effect_index, at)
            }
            Edit::SetImpactValues(clip_index, effect_index, punch, shake, flash, intensity) => {
                self.set_impact_values(clip_index, effect_index, punch, shake, flash, intensity)
            }
            Edit::SetImpactPunchKind(clip_index, effect_index, kind) => {
                self.set_impact_punch_kind(clip_index, effect_index, kind)
            }
            Edit::SetLutPath(target, path) => self.set_lut_path(target, path),
            Edit::ClearLut(target) => self.clear_lut(target),
            Edit::SetLutIntensity(target, intensity) => self.set_lut_intensity(target, intensity),
            Edit::SetLutIntensityNoRecord(target, intensity) => {
                self.set_lut_intensity_no_record(target, intensity)
            }
            Edit::DeleteClip(index) => self.delete_clip(index),
            Edit::ReorderClip(from, to) => self.reorder_clip(from, to),
            Edit::ReorderClipNoRecord(from, to) => self.reorder_clip_no_record(from, to),
            Edit::TrimClipOutputEdgeNoRecord(index, edge, delta_output) => {
                self.trim_clip_output_edge_no_record(index, edge, delta_output)
            }
            Edit::Undo => self.undo(),
            Edit::Redo => self.redo(),
            Edit::DeleteSelectedMarkers => self.delete_selected_markers(),
        }
    }
}
