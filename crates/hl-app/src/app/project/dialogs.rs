//! ファイル選択ダイアログ（EditList・書き出し先・フォルダー・素材・BGM・LUT）。

use crate::app::*;

fn dir_is_writable(dir: &Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(format!(".hl-write-test-{}", std::process::id()));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = std::fs::remove_file(probe);
            true
        }
        Err(_) => false,
    }
}

fn default_edit_dir() -> PathBuf {
    let root = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = root.join("Videos").join("ClipTrim Edits");
    if dir_is_writable(&dir) {
        dir
    } else {
        std::env::temp_dir()
    }
}

fn save_preference_path() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("ClipTrim")
        .join("highlight-editor.json")
}

fn read_last_save_dir() -> Option<PathBuf> {
    let text = std::fs::read_to_string(save_preference_path()).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    value
        .get("lastSaveDir")
        .and_then(|value| value.as_str())
        .map(PathBuf::from)
}

pub(super) fn write_last_save_dir(file: &Path) {
    let Some(dir) = file.parent() else { return };
    let pref = save_preference_path();
    if let Some(parent) = pref.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let json = serde_json::json!({ "lastSaveDir": dir.to_string_lossy().replace('\\', "/") });
    let _ = std::fs::write(
        pref,
        serde_json::to_string_pretty(&json).unwrap_or_default(),
    );
}

impl HlAppView {
    pub(in crate::app) fn suggested_save_dir(&self) -> PathBuf {
        if let Some(dir) = read_last_save_dir().filter(|dir| dir_is_writable(dir)) {
            return dir;
        }
        default_edit_dir()
    }

    pub(in crate::app) fn open_dialog(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("EditList を開く".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |v, cx| {
                v.open_editlist(path);
                cx.notify();
            });
        })
        .detach();
    }

    pub(in crate::app) fn save_dialog(&mut self, cx: &mut Context<Self>) {
        let dir = self.suggested_save_dir();
        let rx = cx.prompt_for_new_path(&dir, Some("editlist.json"));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(mut path))) = rx.await else {
                return;
            };
            if path.extension().is_none() {
                path.set_extension("json");
            }
            let _ = this.update(cx, |v, cx| {
                match v.model.save_to(&path) {
                    Ok(()) => {
                        write_last_save_dir(&path);
                        v.notice = "保存しました".into();
                    }
                    Err(e) => v.notice = format!("保存できません: {e:#}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(in crate::app) fn export_dialog(&mut self, cx: &mut Context<Self>) {
        let dir = self.model.base_dir();
        let default_name = self
            .model
            .file_path()
            .and_then(|path| path.file_stem())
            .map(|stem| format!("{}-highlight.mp4", stem.to_string_lossy()))
            .unwrap_or_else(|| "highlight.mp4".to_string());
        let rx = cx.prompt_for_new_path(&dir, Some(&default_name));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(mut path))) = rx.await else {
                return;
            };
            if path.extension().is_none() {
                path.set_extension("mp4");
            }
            let _ = this.update(cx, |v, cx| {
                v.prepare_export(path);
                cx.notify();
            });
        })
        .detach();
    }

    pub(in crate::app) fn folder_dialog(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: true,
            prompt: Some("素材のフォルダーを選ぶ".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let dirs = paths;
            let _ = this.update(cx, |v, cx| {
                v.scan_folders(dirs);
                cx.notify();
            });
        })
        .detach();
    }

    pub(in crate::app) fn media_file_dialog(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("素材ファイルを選ぶ".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let files = paths;
            let _ = this.update(cx, |v, cx| {
                for path in files {
                    v.probe_media_file(path);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(in crate::app) fn audio_file_dialog(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("音声ファイルを選ぶ".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |v, cx| {
                let text = hl_editlist::editlist_path_text(&path);
                let index = v.model.add_audio_track(&text, 0.0);
                v.model.set_selected_audio_track(Some(index));
                v.request_audio_bed(&text);
                v.enqueue_audio_analysis(&text);
                v.notice = "音声トラックを追加しました".into();
                cx.notify();
            });
        })
        .detach();
    }

    pub(in crate::app) fn lut_file_dialog(&mut self, target: LutTarget, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(".cube LUT を選ぶ".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |v, cx| {
                let text = hl_editlist::editlist_path_text(&path);
                if v.model
                    .apply_edit(crate::model::Edit::SetLutPath(target, &text))
                {
                    v.notice = "LUT を設定しました".into();
                    v.request_preview();
                }
                cx.notify();
            });
        })
        .detach();
    }
    pub(in crate::app) fn open_style_dialog(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("スタイル JSON を開く".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |v, cx| {
                match load_style_library(&path) {
                    Ok(mut library) => {
                        let base = path.parent().map(Path::to_path_buf);
                        for style in &mut library.styles {
                            *style = hl_editlist::resolve_style_paths(style, base.as_deref());
                        }
                        v.notice = format!("スタイルを読みました・{} 件", library.styles.len());
                        v.style_library = library;
                        v.style_path = Some(path);
                    }
                    Err(e) => v.notice = format!("スタイルを読めません: {e}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(in crate::app) fn save_style_dialog(&mut self, cx: &mut Context<Self>) {
        let dir = self
            .style_path
            .as_ref()
            .and_then(|path| path.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| self.suggested_save_dir());
        let rx = cx.prompt_for_new_path(&dir, Some("highlight-styles.json"));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(mut path))) = rx.await else {
                return;
            };
            if path.extension().is_none() {
                path.set_extension("json");
            }
            let _ = this.update(cx, |v, cx| {
                match save_style_library(&path, &v.style_library) {
                    Ok(()) => {
                        v.style_path = Some(path);
                        v.notice = "スタイルを保存しました".into();
                    }
                    Err(e) => v.notice = format!("スタイルを保存できません: {e:#}"),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl HlAppView {
    pub(in crate::app) fn open_editlist(&mut self, path: PathBuf) {
        match EditorModel::open(&path) {
            Ok(model) => {
                self.model = model;
                self.auto_draft = None;
                self.media_keys.clear();
                self.reset_project_bin();
                for i in 0..self.model.source_count() {
                    if let Some(p) = self.model.source_path(i).map(str::to_owned) {
                        let duration = self
                            .model
                            .source_info(i)
                            .map(|(_, _, _, _, duration)| duration)
                            .unwrap_or(1.0);
                        self.request_waveform(&p, duration);
                        self.enqueue_video_analysis(&p);
                    }
                }
                let beds: Vec<String> = self
                    .model
                    .audio_tracks()
                    .iter()
                    .map(|track| track.path.clone())
                    .collect();
                for path in beds {
                    self.request_audio_bed(&path);
                    self.enqueue_audio_analysis(&path);
                }
                self.reset_project_preview_generation();
                self.stop_playback();
                self.detach_project_scoped_export_state();
                self.notice = "EditList を開きました".into();
                self.request_preview();
            }
            Err(e) => self.notice = format!("EditList を開けません: {e:#}"),
        }
    }

    pub(in crate::app) fn save_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.file_path().is_none() {
            self.save_dialog(cx);
            return;
        }
        if self.model.external_change_detected() {
            if self.unsaved_prompt_active {
                return;
            }
            self.unsaved_prompt_active = true;
            let path = self.model.file_path().map(Path::to_path_buf);
            let rx = window.prompt(
                PromptLevel::Warning,
                "EditList が外部で変更されています",
                Some("MCP などによる変更があります。上書きすると外部側の変更は失われます"),
                &["上書きして保存", "外部版を開き直す", "キャンセル"],
                cx,
            );
            cx.spawn(async move |this, cx| {
                let answer = rx.await.ok();
                let _ = this.update(cx, |v, cx| {
                    v.unsaved_prompt_active = false;
                    match (answer, path.clone()) {
                        (Some(0), Some(path)) => {
                            match v.model.save_to_allowing_external_overwrite(&path) {
                                Ok(()) => {
                                    write_last_save_dir(&path);
                                    v.notice = "外部変更を上書きして保存しました".into();
                                }
                                Err(e) => v.notice = format!("保存できません: {e:#}"),
                            }
                        }
                        (Some(1), Some(path)) => v.open_editlist(path),
                        _ => v.notice = "保存を取りやめました".into(),
                    }
                    cx.notify();
                });
            })
            .detach();
            return;
        }
        match self.model.save() {
            Ok(()) => {
                if let Some(path) = self.model.file_path().map(Path::to_path_buf) {
                    write_last_save_dir(&path);
                }
                self.notice = "保存しました".into();
            }
            Err(e) => self.notice = format!("保存できません: {e:#}"),
        }
    }
}
