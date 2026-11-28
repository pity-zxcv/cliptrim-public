//! ファイル選択ダイアログ（EditList・書き出し先・フォルダー・素材・BGM・LUT）。

use crate::app::*;

impl HlAppView {
    /// 保存・書き出しダイアログの初期フォルダー（EditList の場所 → 選択中の素材 → 最初の素材 → 作業フォルダー）。
    pub(in crate::app) fn suggested_save_dir(&self) -> PathBuf {
        if let Some(dir) = self
            .model
            .file_path()
            .and_then(|path| path.parent().map(Path::to_path_buf))
        {
            return dir;
        }
        if let Some(dir) = self
            .selected_bin
            .and_then(|index| self.bin.get(index))
            .and_then(|meta| meta.path.parent().map(Path::to_path_buf))
        {
            return dir;
        }
        if let Some(dir) = self
            .model
            .source_path(0)
            .map(|path| resolve_media_path(&self.model.base_dir(), path))
            .and_then(|path| path.parent().map(Path::to_path_buf))
        {
            return dir;
        }
        std::env::current_dir().unwrap_or_else(|_| std::env::temp_dir())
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
                    Ok(()) => v.notice = "保存しました".into(),
                    Err(e) => v.notice = format!("保存できません: {e:#}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(in crate::app) fn export_dialog(&mut self, cx: &mut Context<Self>) {
        let dir = self.model.base_dir();
        let rx = cx.prompt_for_new_path(&dir, Some("highlight.mp4"));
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
            multiple: false,
            prompt: Some("素材のフォルダーを選ぶ".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(dir) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |v, cx| {
                v.scan_folder(dir);
                cx.notify();
            });
        })
        .detach();
    }

    pub(in crate::app) fn media_file_dialog(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("素材ファイルを選ぶ".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |v, cx| {
                v.probe_media_file(path);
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
                let text = path.to_string_lossy().replace('\\', "/");
                let index = v.model.add_audio_track(&text, v.model.playhead());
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
                let text = path.to_string_lossy().replace('\\', "/");
                if v.model.set_lut_path(target, &text) {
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
                self.media_keys.clear();
                self.populate_bin_from_model();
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
                self.notice = "EditList を開きました".into();
                self.request_preview();
            }
            Err(e) => self.notice = format!("EditList を開けません: {e:#}"),
        }
    }

    pub(in crate::app) fn save_current(&mut self, cx: &mut Context<Self>) {
        if self.model.file_path().is_none() {
            self.save_dialog(cx);
            return;
        }
        match self.model.save() {
            Ok(()) => self.notice = "保存しました".into(),
            Err(e) => self.notice = format!("保存できません: {e:#}"),
        }
    }
}
