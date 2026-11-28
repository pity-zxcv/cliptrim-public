use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PendingProjectAction {
    New,
    Open,
    Close,
}

impl HlAppView {
    fn new_project(&mut self) {
        self.model = EditorModel::new();
        self.media_keys.clear();
        self.stop_playback();
        self.preview_img = None;
        self.reset_project_preview_generation();
        self.notice = "新規 EditList".into();
    }

    /// 完了時にウィンドウを閉じる場合だけ true を返す。実際の close は
    /// async continuation 側が Window へ対して行う。
    fn perform_project_action(
        &mut self,
        action: PendingProjectAction,
        cx: &mut Context<Self>,
    ) -> bool {
        match action {
            PendingProjectAction::New => {
                self.new_project();
                false
            }
            PendingProjectAction::Open => {
                self.open_dialog(cx);
                false
            }
            PendingProjectAction::Close => true,
        }
    }

    pub(super) fn suggested_save_dir(&self) -> PathBuf {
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

    fn save_then_perform_project_action(
        &mut self,
        action: PendingProjectAction,
        window: AnyWindowHandle,
        cx: &mut Context<Self>,
    ) {
        if self.model.file_path().is_some() {
            let close = match self.model.save() {
                Ok(()) => {
                    self.notice = "保存しました".into();
                    self.perform_project_action(action, cx)
                }
                Err(e) => {
                    self.notice = format!("保存できません: {e:#}");
                    false
                }
            };
            if close {
                close_window_later(window, cx);
            }
            return;
        }

        let dir = self.suggested_save_dir();
        let rx = cx.prompt_for_new_path(&dir, Some("editlist.json"));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(mut path))) = rx.await else {
                return;
            };
            if path.extension().is_none() {
                path.set_extension("json");
            }
            let close = this
                .update(cx, |v, cx| match v.model.save_to(&path) {
                    Ok(()) => {
                        v.notice = "保存しました".into();
                        v.perform_project_action(action, cx)
                    }
                    Err(e) => {
                        v.notice = format!("保存できません: {e:#}");
                        false
                    }
                })
                .unwrap_or(false);
            if close {
                let _ = cx.update_window(window, |_, window, _| window.remove_window());
            }
        })
        .detach();
    }

    pub(super) fn confirm_unsaved_then(
        &mut self,
        action: PendingProjectAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.model.dirty() {
            let close = self.perform_project_action(action, cx);
            if close {
                close_window_later(Window::window_handle(window), cx);
            }
            return;
        }
        if self.unsaved_prompt_active {
            return;
        }
        self.unsaved_prompt_active = true;
        let rx = window.prompt(
            PromptLevel::Warning,
            "未保存の変更があります",
            Some("保存しないで進むと、この EditList への変更は失われます"),
            &["保存して続ける", "破棄して続ける", "キャンセル"],
            cx,
        );
        let window_handle = Window::window_handle(window);
        cx.spawn(async move |this, cx| {
            let answer = rx.await.ok();
            let close = this
                .update(cx, |v, cx| {
                    v.unsaved_prompt_active = false;
                    match answer {
                        Some(0) => {
                            v.save_then_perform_project_action(action, window_handle, cx);
                            false
                        }
                        Some(1) => v.perform_project_action(action, cx),
                        _ => {
                            v.notice = "操作を取りやめました".into();
                            false
                        }
                    }
                })
                .unwrap_or(false);
            if close {
                let _ = cx.update_window(window_handle, |_, window, _| window.remove_window());
            }
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    pub fn should_close_window(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.model.dirty() {
            return true;
        }
        self.confirm_unsaved_then(PendingProjectAction::Close, window, cx);
        false
    }
}

fn close_window_later<T: 'static>(window: AnyWindowHandle, cx: &mut Context<T>) {
    cx.spawn(async move |_, cx| {
        let _ = cx.update_window(window, |_, window, _| window.remove_window());
    })
    .detach();
}
