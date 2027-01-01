use crate::app::*;

impl HlAppView {
    /// 出力先が決まった時点で診断を表示し、開始は利用者の確認まで待つ。
    pub(in crate::app) fn prepare_export(&mut self, output: PathBuf) {
        if self.export.as_ref().is_some_and(|e| e.running) {
            return;
        }
        let choice = ExportFormatChoice::Current;
        let base_dir = self.model.base_dir();
        let jobs = plan_export_jobs(&self.model.editlist(), &output, choice, &base_dir);
        let outputs = jobs
            .iter()
            .map(|job| job.output.clone())
            .collect::<Vec<_>>();
        let preflight = build_export_preflight_multi(&self.model, &outputs);
        self.pending_export = Some(PendingExport {
            output,
            choice,
            jobs,
            preflight,
            project_generation: self.project_generation,
            edit_revision: self.model.revision(),
        });
    }

    /// 確認を開いたあとに編集が変わっていたら、出力先と形式は保ったまま
    /// 確認内容を現在の編集で組み直す（監査 hl#6。Undo 中に古い版を
    /// 出力しない）。変わっていなければ何もしない。
    pub(in crate::app) fn refresh_pending_export_if_stale(&mut self) {
        let Some(pending) = &self.pending_export else {
            return;
        };
        if pending.project_generation == self.project_generation
            && pending.edit_revision == self.model.revision()
        {
            return;
        }
        let output = pending.output.clone();
        let choice = pending.choice;
        let base_dir = self.model.base_dir();
        let jobs = plan_export_jobs(&self.model.editlist(), &output, choice, &base_dir);
        let outputs = jobs
            .iter()
            .map(|job| job.output.clone())
            .collect::<Vec<_>>();
        let preflight = build_export_preflight_multi(&self.model, &outputs);
        if let Some(pending) = &mut self.pending_export {
            pending.jobs = jobs;
            pending.preflight = preflight;
            pending.project_generation = self.project_generation;
            pending.edit_revision = self.model.revision();
        }
    }

    pub(in crate::app) fn set_pending_export_format(&mut self, choice: ExportFormatChoice) {
        let Some(output) = self
            .pending_export
            .as_ref()
            .map(|pending| pending.output.clone())
        else {
            return;
        };
        let base_dir = self.model.base_dir();
        let jobs = plan_export_jobs(&self.model.editlist(), &output, choice, &base_dir);
        let outputs = jobs
            .iter()
            .map(|job| job.output.clone())
            .collect::<Vec<_>>();
        let preflight = build_export_preflight_multi(&self.model, &outputs);
        if let Some(pending) = &mut self.pending_export {
            pending.choice = choice;
            pending.jobs = jobs;
            pending.preflight = preflight;
            pending.project_generation = self.project_generation;
            pending.edit_revision = self.model.revision();
        }
    }

    /// 新規・開くで前の確認と再試行を切り離す（監査 hl#6）。
    /// 実行中のジョブは基準ディレクトリが固定済みなので進行表示は残すが、
    /// 終わっている状態は世代と一緒に畳む。
    pub(in crate::app) fn detach_project_scoped_export_state(&mut self) {
        self.pending_export = None;
        if self.export.as_ref().is_some_and(|export| !export.running) {
            self.export = None;
        }
    }

    pub(in crate::app) fn cancel_pending_export(&mut self) {
        self.pending_export = None;
    }

    pub(in crate::app) fn confirm_pending_export(&mut self) {
        self.refresh_pending_export_if_stale();
        let Some(pending) = self.pending_export.take() else {
            return;
        };
        if !pending.preflight.can_start() {
            self.pending_export = Some(pending);
            self.notice = "書き出し前の問題を解決してください".into();
            return;
        }
        self.start_export(pending.jobs);
    }

    pub(in crate::app) fn retry_failed_export(&mut self) {
        let Some(export) = &self.export else {
            return;
        };
        if export.running || export.retry_jobs.is_empty() {
            return;
        }
        if export.project_generation != self.project_generation
            || export.edit_revision != self.model.revision()
        {
            // 別プロジェクトへ切り替わっている。基準はジョブに固定済みだが、
            // 前の編集の再試行を新しいプロジェクトへ紛れ込ませない（監査 hl#6）。
            if let Some(export) = &mut self.export {
                export.retry_jobs.clear();
            }
            self.notice = "前の編集の再試行はできません・書き出しをやり直してください".into();
            return;
        }
        let jobs = export.retry_jobs.clone();
        self.start_export(jobs);
    }

    pub(in crate::app) fn start_export(&mut self, jobs: Vec<ExportJobPlan>) {
        if self.export.as_ref().is_some_and(|e| e.running) || jobs.is_empty() {
            return;
        }
        let frame_counts = jobs
            .iter()
            .map(|job| hl_editlist::timeline_frame_layout(&job.edit).total_frames)
            .collect::<Vec<_>>();
        let total = frame_counts.iter().sum();
        let job_count = jobs.len();
        self.export = Some(ExportState {
            project_generation: self.project_generation,
            edit_revision: self.model.revision(),
            done: 0,
            total,
            frame_counts,
            status: "書き出しを準備しています".into(),
            running: true,
            stage: Some(RenderStage::Preparation),
            job_index: 0,
            job_count,
            job_label: jobs[0].label.clone(),
            attempt_jobs: jobs.clone(),
            retry_jobs: Vec::new(),
        });
        let tx = self.wake_tx.clone();
        std::thread::spawn(move || {
            let mut outcomes = Vec::new();
            for (job_index, job) in jobs.into_iter().enumerate() {
                let label = job.label.clone();
                let _ = tx.send_blocking(WorkEvent::ExportJobStarted {
                    job_index,
                    label: label.clone(),
                });
                let progress_tx = tx.clone();
                let stage_tx = tx.clone();
                let progress = Arc::new(move |done: usize, _total: usize| {
                    let _ =
                        progress_tx.send_blocking(WorkEvent::ExportProgress { job_index, done });
                });
                let stage = Arc::new(move |stage: RenderStage| {
                    let _ = stage_tx.send_blocking(WorkEvent::ExportStage { stage });
                });
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    render_typed_editlist_with_progress(
                        &job.edit,
                        &job.base_dir,
                        &job.output,
                        &RenderOptions::default(),
                        Some(progress),
                        Some(stage),
                    )
                    .map_err(|e| format!("{e:#}"))
                }))
                .unwrap_or_else(|_| Err("書き出し worker が途中で終了しました".to_string()));
                outcomes.push(ExportJobOutcome { label, result });
            }
            let _ = tx.send_blocking(WorkEvent::ExportDone { outcomes });
        });
    }
}
