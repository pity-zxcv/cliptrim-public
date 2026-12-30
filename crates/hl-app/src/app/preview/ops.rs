use std::path::PathBuf;

use crate::app::*;
use hl_render::preview_playback::{PlaybackPreviewQuality, TimelinePreviewRenderer};

struct StillRequest {
    key: PreviewKey,
    generation: u64,
    edit: hl_editlist::EditList,
    base_dir: PathBuf,
    wake_tx: async_channel::Sender<WorkEvent>,
}

/// 停止画専用のワーカースレッド。型付きの編集と GPU・入力・合成器を保持し、
/// コマ送りで初期化と BGRA 変換を繰り返さない（監査 hl#13）。
/// 再生側と同じ TimelinePreviewRenderer を全品質で使うため、停止画の
/// 色・LUT・遷移は再生プレビューと一致する。
fn preview_worker_tx() -> async_channel::Sender<StillRequest> {
    static TX: std::sync::OnceLock<async_channel::Sender<StillRequest>> =
        std::sync::OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = async_channel::unbounded::<StillRequest>();
        std::thread::spawn(move || preview_worker_loop(rx));
        tx
    })
    .clone()
}

struct WorkerState {
    renderer: Option<TimelinePreviewRenderer>,
    key: Option<(u64, u64, PathBuf)>,
}

impl WorkerState {
    fn renderer_for(&mut self, req: &StillRequest) -> Result<&mut TimelinePreviewRenderer, String> {
        let want = (
            req.key.project_generation,
            req.key.revision,
            req.base_dir.clone(),
        );
        if self.key.as_ref() != Some(&want) || self.renderer.is_none() {
            // 先に破棄して GPU メモリを解放してから作り直す。
            self.renderer = None;
            let built = TimelinePreviewRenderer::new(
                &req.edit,
                &req.base_dir,
                PlaybackPreviewQuality::full(),
            )
            .map_err(|error| format!("{error:#}"))?;
            self.renderer = Some(built);
            self.key = Some(want);
        }
        Ok(self.renderer.as_mut().expect("renderer was just built"))
    }
}

fn render_still_frame(
    state: &mut WorkerState,
    req: &StillRequest,
) -> Result<hl_render::render::PreviewFrame, String> {
    let renderer = state.renderer_for(req)?;
    match renderer.render_frame_at(req.key.frame as usize) {
        Ok(Some(frame)) => Ok(frame.frame),
        Ok(None) => Err("タイムラインに出力フレームがありません".to_string()),
        Err(error) => Err(format!("{error:#}")),
    }
}

fn preview_worker_loop(rx: async_channel::Receiver<StillRequest>) {
    let mut state = WorkerState {
        renderer: None,
        key: None,
    };
    while let Ok(req) = rx.recv_blocking() {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            render_still_frame(&mut state, &req)
        }))
        .unwrap_or_else(|_| Err("合成プレビュー worker が途中で終了しました".to_string()));
        let _ = req.wake_tx.send_blocking(WorkEvent::Preview {
            key: req.key,
            generation: req.generation,
            result,
        });
    }
}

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
        let request = StillRequest {
            key,
            generation,
            edit: self.model.editlist(),
            base_dir: self.model.base_dir(),
            wake_tx: self.wake_tx.clone(),
        };
        if preview_worker_tx().send_blocking(request).is_err() {
            self.preview_error = Some("合成プレビュー worker を起動できません".to_string());
            if let Some(next) = self.preview_queue.finish(key, false) {
                self.start_preview_job(next);
            }
        }
    }
}

impl HlAppView {
    pub(in crate::app) fn reset_project_preview_generation(&mut self) {
        self.project_generation = self.project_generation.wrapping_add(1);
        self.preview_queue.reset_for_project();
        self.preview_key = None;
    }
}
