use crate::app::*;

impl HlAppView {
    pub(in crate::app) fn preview_request_key(&self) -> Option<PreviewKey> {
        let (clip, _, _, _) = self.model.clip_at_time(self.model.playhead())?;
        let frame = (self.model.playhead() * self.model.output_fps())
            .round()
            .max(0.0) as u64;
        Some(PreviewKey {
            project_generation: self.project_generation,
            clip,
            frame,
            revision: self.model.revision(),
        })
    }

    pub(in crate::app) fn request_preview(&mut self) {
        if self.playing || self.drag.is_some() {
            return;
        }
        let Some(key) = self.preview_request_key() else {
            return;
        };
        if self.preview_key == Some(key) {
            return;
        }
        if let Some(start) = self.preview_queue.request(key) {
            self.start_preview_job(start);
        }
    }

    pub(in crate::app) fn start_preview_job(&mut self, key: PreviewKey) {
        self.preview_generation += 1;
        let generation = self.preview_generation;
        let edit_json = match self.model.editlist_json() {
            Ok(json) => json,
            Err(error) => {
                self.preview_error = Some(format!("EditList を準備できません: {error}"));
                if let Some(next) = self.preview_queue.finish(key, false) {
                    self.start_preview_job(next);
                }
                return;
            }
        };
        let base = self.model.base_dir();
        let tx = self.wake_tx.clone();
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                serde_json::from_str::<hl_editlist::EditList>(&edit_json)
                    .map_err(|e| format!("EditList を解釈できません: {e}"))
                    .and_then(|edit| {
                        render_timeline_preview_frame(
                            &edit,
                            &base,
                            key.frame as f64 / edit.project.output.fps.fps(),
                        )
                        .map_err(|e| format!("{e:#}"))
                    })
            }))
            .unwrap_or_else(|_| Err("合成プレビュー worker が途中で終了しました".to_string()));
            let _ = tx.send_blocking(WorkEvent::Preview {
                key,
                generation,
                result,
            });
        });
    }
}

impl HlAppView {
    pub(in crate::app) fn reset_project_preview_generation(&mut self) {
        self.project_generation = self.project_generation.wrapping_add(1);
        self.preview_queue.reset_for_project();
        self.preview_key = None;
    }
}
