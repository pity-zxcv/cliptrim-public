use super::*;

impl EditorModel {
    /// 自動下書きの採用。EditList 全体を 1 回だけ履歴へ積んで差し替えるので、
    /// 採用後の Undo 1 回で採用前の編集へ戻る。
    pub fn adopt_auto_draft(&mut self, draft: EditList) -> Result<()> {
        let report = validate_editlist_for_editing(&draft);
        if !report.errors.is_empty() {
            let details = report
                .errors
                .iter()
                .map(|issue| format!("{}: {}", issue.path, issue.message))
                .collect::<Vec<_>>()
                .join("\n");
            bail!("自動下書きの検証に失敗しました:\n{details}");
        }
        self.record_undo();
        self.next_clip = self.next_clip.max(next_number(
            draft
                .tracks
                .iter()
                .flat_map(|track| track.clips.iter().map(|clip| clip.id.as_str())),
            "clip-",
        ));
        self.next_source = self.next_source.max(next_number(
            draft.sources.iter().map(|source| source.id.as_str()),
            "src-",
        ));
        self.next_audio = self.next_audio.max(next_number(
            draft.audio_tracks.iter().map(|track| track.id.as_str()),
            "audio-",
        ));
        self.next_marker = self.next_marker.max(next_number(
            draft.markers.iter().map(|marker| marker.id.as_str()),
            "marker-",
        ));
        self.edit = draft;
        self.selected_clip = (!self.video_clips().is_empty()).then_some(0);
        self.seek(0.0);
        self.after_edit_restore();
        Ok(())
    }
}
