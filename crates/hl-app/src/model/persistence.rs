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
            transitions: Vec::new(),
            sfx_events: Vec::new(),
            delivery: None,
            smart_render: None,
        };
        let clean_edit = edit.clone();
        Self {
            edit,
            clean_edit,
            file_path: None,
            file_fingerprint: None,
            file_watch_state: Cell::new(None),
            external_file_changed: Cell::new(false),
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
        let bytes = std::fs::read(path)
            .with_context(|| format!("EditList を読めません: {}", path.display()))?;
        let fingerprint = FileFingerprint::of(&bytes);
        let text = String::from_utf8(bytes)
            .with_context(|| format!("EditList を解釈できません: {}", path.display()))?;
        let edit: EditList = serde_json::from_str(&text)
            .with_context(|| format!("EditList を解釈できません: {}", path.display()))?;
        let report = validate_editlist_for_editing(&edit);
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
        model.file_fingerprint = Some(fingerprint);
        model.file_watch_state.set(Some(FileWatchState::read(path)));
        model.external_file_changed.set(false);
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
        self.save_to_internal(path, false)
    }

    pub fn save_to_allowing_external_overwrite(&mut self, path: &Path) -> Result<()> {
        self.save_to_internal(path, true)
    }

    pub fn external_change_detected(&self) -> bool {
        self.external_change_check().changed
    }

    fn external_change_check(&self) -> ExternalChangeCheck {
        let (Some(path), Some(expected)) = (&self.file_path, self.file_fingerprint) else {
            return ExternalChangeCheck::default();
        };
        let stamp = FileWatchState::read(path);
        if self.file_watch_state.get() == Some(stamp) {
            return ExternalChangeCheck {
                changed: self.external_file_changed.get(),
                read_contents: false,
            };
        }
        let actual = FileFingerprint::read(path);
        let changed = actual != Some(expected);
        self.file_watch_state.set(Some(stamp));
        self.external_file_changed.set(changed);
        ExternalChangeCheck {
            changed,
            read_contents: true,
        }
    }

    fn save_to_internal(&mut self, path: &Path, allow_external_overwrite: bool) -> Result<()> {
        let same_file = self.file_path.as_deref().is_some_and(|current| {
            current == path
                || matches!((current.canonicalize(), path.canonicalize()),
                (Ok(a), Ok(b)) if a == b)
        });
        if !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
            || path
                .file_name()
                .is_none_or(|n| n.to_string_lossy().contains(':'))
        {
            bail!("EditList の保存先は .json を指定してください");
        }
        if same_file && !allow_external_overwrite && self.external_change_detected() {
            bail!("EditList は外部で変更されています。上書きせず中断しました");
        }
        let exists = path.try_exists()?;
        // 外部変更を明示的に上書きする際も、置き換えるのは同じ形式の EditList だけ。
        // 編集中に不正になった出力設定は、今回保存する正しい設定で修復できる。
        if exists
            && !cliptrim_storage::atomic_json::read::<EditList>(path)
                .context("既存の EditList 以外には上書きできません")?
                .is_some_and(|old| old.schema_version == self.edit.schema_version)
        {
            bail!("同じ版の EditList 以外には上書きできません");
        }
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
        let target = path.canonicalize().unwrap_or_else(|_| path.to_owned());
        let references_target = |raw: &str| {
            let input = hl_editlist::resolve_editlist_path(&new_base, raw);
            input.canonicalize().unwrap_or(input) == target
        };
        if write_edit
            .sources
            .iter()
            .any(|v| references_target(&v.path))
            || write_edit
                .audio_tracks
                .iter()
                .any(|v| references_target(&v.path))
            || write_edit
                .project
                .lut
                .as_ref()
                .is_some_and(|lut| references_target(&lut.path))
            || write_edit.tracks.iter().flat_map(|t| &t.clips).any(|c| {
                c.analysis_ref
                    .as_ref()
                    .is_some_and(|v| references_target(&v.path))
                    || c.lut
                        .as_ref()
                        .is_some_and(|lut| references_target(&lut.path))
            })
        {
            bail!("素材・解析結果と同じ場所には保存できません");
        }
        let report = validate_editlist_for_editing(&write_edit);
        if !report.errors.is_empty() {
            let details = report
                .errors
                .iter()
                .map(|issue| format!("{}: {}", issue.path, issue.message))
                .collect::<Vec<_>>()
                .join("\n");
            bail!("EditList の検証に失敗しました:\n{details}");
        }
        let json = serde_json::to_string_pretty(&write_edit)?;
        if exists {
            write_json_atomically(path, json.as_bytes())
        } else {
            cliptrim_storage::atomic_json::create_bytes(path, json.as_bytes())
        }
        .with_context(|| format!("保存済みファイルを置けません: {}", path.display()))?;
        for snapshot in self.undo.iter_mut().chain(self.redo.iter_mut()) {
            rebase_editlist_paths(snapshot, &old_base, &new_base);
        }
        self.clean_edit = write_edit.clone();
        self.edit = write_edit;
        self.file_path = Some(path.to_path_buf());
        self.file_fingerprint = Some(FileFingerprint::of(json.as_bytes()));
        self.file_watch_state.set(Some(FileWatchState::read(path)));
        self.external_file_changed.set(false);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_editlist_change_blocks_save_until_explicitly_allowed() {
        let dir =
            std::env::temp_dir().join(format!("hl-app-external-change-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("project.editlist.json");
        let mut model = EditorModel::new();
        model.save_to(&path).unwrap();
        assert!(!model.external_change_detected());

        let mut external = model.editlist();
        external.project.output.width = 1280;
        std::fs::write(&path, serde_json::to_string_pretty(&external).unwrap()).unwrap();
        assert!(model.external_change_detected());
        assert!(model.save().is_err());
        let after_blocked = std::fs::read_to_string(&path).unwrap();
        assert!(after_blocked.contains("1280"));

        model.save_to_allowing_external_overwrite(&path).unwrap();
        assert!(!model.external_change_detected());
        let overwritten: EditList =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(overwritten.project.output.width, 2560);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn external_watch_reads_contents_only_after_size_or_mtime_changes() {
        let dir = std::env::temp_dir().join(format!(
            "hl-app-external-watch-metadata-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("project.editlist.json");
        let mut model = EditorModel::new();
        model.save_to(&path).unwrap();

        let initial = model.external_change_check();
        assert!(!initial.changed);
        assert!(!initial.read_contents);

        std::fs::write(&path, "{}").unwrap();
        let changed = model.external_change_check();
        assert!(changed.changed);
        assert!(changed.read_contents);

        let cached = model.external_change_check();
        assert!(cached.changed);
        assert!(!cached.read_contents);
        assert!(model.external_change_detected());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn opened_model_detects_mcp_or_other_external_rewrite() {
        let dir = std::env::temp_dir().join(format!(
            "hl-app-open-external-change-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("project.editlist.json");
        let mut writer = EditorModel::new();
        writer.edit.sources.push(hl_editlist::Source {
            id: "src-1".into(),
            path: "source.mp4".into(),
            fps: 60.0,
            width: 1920,
            height: 1080,
            duration: hl_editlist::rational_time(20.0),
            color_space: hl_editlist::ColorSpace::Bt709Limited,
            source_type: hl_editlist::SourceType::ReplayPov,
        });
        hl_editlist::create_clip_for_event(&mut writer.edit, "src-1", 5.0, 3.0, 2.0, None, false)
            .unwrap();
        writer.clean_edit = writer.edit.clone();
        writer.dirty = false;
        writer.save_to(&path).unwrap();
        let model = EditorModel::open(&path).unwrap();
        assert!(!model.external_change_detected());
        std::fs::write(&path, "{}").unwrap();
        assert!(model.external_change_detected());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
