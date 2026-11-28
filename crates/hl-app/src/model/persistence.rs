use super::*;

impl EditorModel {
    pub fn new() -> Self {
        let edit = EditList {
            schema_version: SCHEMA_VERSION,
            project: Project {
                output: OutputSettings {
                    width: 2560,
                    height: 1440,
                    fps: hl_editlist::RationalRate::FPS_60,
                    codec: Codec::H264,
                    bitrate: 24_000_000,
                    encoder: EncoderKind::Hardware,
                    ..Default::default()
                },
                audio_policy: AudioPolicy::Mute,
                lut: None,
            },
            sources: Vec::new(),
            markers: Vec::new(),
            tracks: vec![Track {
                id: "video".into(),
                kind: TrackKind::Video,
                clips: Vec::new(),
            }],
            audio_tracks: Vec::new(),
            delivery: None,
            smart_render: None,
        };
        let clean_edit = edit.clone();
        Self {
            edit,
            clean_edit,
            file_path: None,
            dirty: false,
            selected_clip: None,
            selected_source: None,
            selected_audio_track: None,
            selected_marker_ids: HashSet::new(),
            playhead: 0.0,
            view_start: 0.0,
            view_len: 1.0,
            undo: Vec::new(),
            redo: Vec::new(),
            next_clip: 1,
            next_source: 1,
            next_audio: 1,
            next_marker: 1,
            revision: 0,
        }
    }

    pub fn open(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("EditList を読めません: {}", path.display()))?;
        let edit: EditList = serde_json::from_str(&text)
            .with_context(|| format!("EditList を解釈できません: {}", path.display()))?;
        let report = validate_editlist(&edit);
        if !report.errors.is_empty() {
            let details = report
                .errors
                .iter()
                .map(|e| format!("{}: {}", e.path, e.message))
                .collect::<Vec<_>>()
                .join("\n");
            bail!("EditList の検証に失敗しました:\n{details}");
        }
        let mut model = Self::new();
        model.next_clip = next_number(edit.tracks[0].clips.iter().map(|c| c.id.as_str()), "clip-");
        model.next_source = next_number(edit.sources.iter().map(|s| s.id.as_str()), "src-");
        model.next_audio = next_number(edit.audio_tracks.iter().map(|t| t.id.as_str()), "audio-");
        model.next_marker = next_number(edit.markers.iter().map(|m| m.id.as_str()), "marker-");
        model.edit = edit;
        model.clean_edit = model.edit.clone();
        model.file_path = Some(path.to_path_buf());
        model.selected_clip = (!model.edit.tracks[0].clips.is_empty()).then_some(0);
        model.view_len = model.timeline_duration().max(1.0);
        model.clamp_view();
        Ok(model)
    }

    /// EditList を原子的に近い手順で保存する（完成した一時ファイルを rename）。
    pub fn save(&mut self) -> Result<()> {
        let path = self
            .file_path
            .clone()
            .ok_or_else(|| anyhow!("保存先が決まっていません"))?;
        self.save_to(&path)
    }

    pub fn save_to(&mut self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("保存先を作れません: {}", parent.display()))?;
        }
        // 相対パスの基準は EditList のあるディレクトリ。別フォルダーへ保存するときは
        // 映像・BGM・LUT・解析参照が同じ実体を指すよう、書き込む複製だけを先に張り替える。
        // 書き込みや rename に失敗した場合、編集中モデルは元の基準のまま残す。
        let old_base = self.base_dir();
        let new_base = path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let mut write_edit = self.edit.clone();
        rebase_editlist_paths(&mut write_edit, &old_base, &new_base);
        let json = serde_json::to_string_pretty(&write_edit)?;
        write_json_atomically(path, json.as_bytes())
            .with_context(|| format!("保存済みファイルを置けません: {}", path.display()))?;
        for snapshot in self.undo.iter_mut().chain(self.redo.iter_mut()) {
            rebase_editlist_paths(snapshot, &old_base, &new_base);
        }
        self.clean_edit = write_edit.clone();
        self.edit = write_edit;
        self.file_path = Some(path.to_path_buf());
        self.dirty = false;
        Ok(())
    }

    pub fn base_dir(&self) -> PathBuf {
        self.file_path
            .as_ref()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from("."))
    }
}
