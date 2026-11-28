use crate::app::*;

impl HlAppView {
    /// 出力先が決まった時点で診断を表示し、開始は利用者の確認まで待つ。
    pub(in crate::app) fn prepare_export(&mut self, output: PathBuf) {
        if self.export.as_ref().is_some_and(|e| e.running) {
            return;
        }
        let preflight = build_export_preflight(&self.model, &output);
        self.pending_export = Some(PendingExport { output, preflight });
    }

    pub(in crate::app) fn cancel_pending_export(&mut self) {
        self.pending_export = None;
    }

    pub(in crate::app) fn confirm_pending_export(&mut self) {
        let Some(pending) = self.pending_export.take() else {
            return;
        };
        if !pending.preflight.can_start() {
            self.pending_export = Some(pending);
            self.notice = "書き出し前の問題を解決してください".into();
            return;
        }
        self.start_export(pending.output);
    }

    pub(in crate::app) fn start_export(&mut self, output: PathBuf) {
        if self.export.as_ref().is_some_and(|e| e.running) {
            return;
        }
        let total = self
            .model
            .video_clips()
            .iter()
            .map(|c| {
                (EditorModel::clip_output_duration(c) * self.model.output_fps())
                    .round()
                    .max(1.0) as usize
            })
            .sum();
        self.export = Some(ExportState {
            done: 0,
            total,
            status: "書き出しを準備しています".into(),
            running: true,
            stage: Some(RenderStage::Preparation),
        });
        let edit = self.model.editlist();
        let base = self.model.base_dir();
        let tx = self.wake_tx.clone();
        let progress_tx = tx.clone();
        let stage_tx = tx.clone();
        std::thread::spawn(move || {
            let progress = Arc::new(move |done: usize, total: usize| {
                let _ = progress_tx.send_blocking(WorkEvent::ExportProgress { done, total });
            });
            let stage = Arc::new(move |stage: RenderStage| {
                let _ = stage_tx.send_blocking(WorkEvent::ExportStage { stage });
            });
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                render_typed_editlist_with_progress(
                    &edit,
                    &base,
                    &output,
                    &RenderOptions::default(),
                    Some(progress),
                    Some(stage),
                )
                .map(Box::new)
                .map_err(|e| format!("{e:#}"))
            }))
            .unwrap_or_else(|_| Err("書き出し worker が途中で終了しました".to_string()));
            let _ = tx.send_blocking(WorkEvent::ExportDone { result });
        });
    }
}
