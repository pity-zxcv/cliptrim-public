use crate::app::*;

impl HlAppView {
    pub fn new(opts: Options, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let prefs = crate::ui_prefs::load();
        let theme_dark = opts.dark.or(prefs.theme_dark);
        let pal = match theme_dark {
            Some(true) => Palette::dark(),
            Some(false) => Palette::light(),
            None => Palette::for_appearance(window.appearance()),
        };
        let glass = opts.glass.unwrap_or(prefs.glass);
        let mut model = if let Some(path) = &opts.editlist {
            EditorModel::open(path).unwrap_or_else(|e| {
                eprintln!("hl-app: EditList を開けません: {e:#}");
                EditorModel::new()
            })
        } else {
            EditorModel::new()
        };
        if opts.demo && model.video_clips().is_empty() {
            make_demo_model(&mut model);
        }
        if let Some(i) = opts.select_clip
            && i < model.video_clips().len()
        {
            model.set_selected_clip(Some(i));
        }
        if let Some(t) = opts.seek {
            model.seek(t);
        }
        model.fit_view();
        if !model.audio_tracks().is_empty() {
            model.set_selected_audio_track(Some(0));
        }
        if !model.markers().is_empty() {
            model.apply_edit(crate::model::Edit::SelectMarker(0, false));
        }
        let initial_impact = model.selected_clip().and_then(|clip| {
            model
                .video_clips()
                .get(clip)
                .filter(|clip| !clip.effects.is_empty())
                .map(|_| (clip, 0))
        });

        let initial_panel = match opts.panel.as_deref() {
            Some("analysis") => PanelTab::Analysis,
            Some("markers") => PanelTab::Markers,
            Some("effects") => PanelTab::Effects,
            Some("settings") => PanelTab::Settings,
            _ => PanelTab::Audio,
        };
        let (wake_tx, wake_rx) = async_channel::unbounded();
        let startup = Rc::new(std::cell::RefCell::new(StartupPerf::new(
            opts.main_ms_since_process,
            opts.startup_report.clone(),
        )));
        let mut this = Self {
            model,
            pal,
            glass,
            ambient: crate::background::Ambient::default(),
            focus: cx.focus_handle(),
            opts,
            bin: Vec::new(),
            selected_bin: None,
            scanning: false,
            scan_generation: 0,
            scan_pending: Vec::new(),
            notice: "素材を足すとここに表示します".into(),
            waveforms: HashMap::new(),
            waveform_jobs: HashMap::new(),
            audio_beds: HashMap::new(),
            thumbnails: HashMap::new(),
            thumbnail_jobs: std::collections::HashSet::new(),
            thumbnail_failed: std::collections::HashSet::new(),
            media_keys: HashMap::new(),
            audio_bed_pending: HashMap::new(),
            next_audio_bed_job: 0,
            analysis: HashMap::new(),
            analysis_status: HashMap::new(),
            analysis_queue: AnalysisQueue::default(),
            analysis_active_key: None,
            auto_draft: None,
            next_auto_draft_id: 1,
            selected_kill: None,
            kill_pad_before: 3.0,
            kill_pad_after: 2.0,
            show_rejected_kills: false,
            kill_filter: KillCandidateFilter::All,
            kill_scroll: ScrollHandle::new(),
            marker_lane_expanded: false,
            numeric_input: None,
            preview_img: None,
            preview_key: None,
            preview_queue: PreviewQueue::default(),
            project_generation: 1,
            preview_error: None,
            player_img: None,
            player_img_pts: None,
            retired_images: Vec::new(),
            playing: false,
            playback_stop: None,
            playback_generation: 0,
            playback_ring_generation: 0,
            playback_fast: true,
            playback_prefetch: true,
            playback_fps: 0.0,
            playback_skipped_frames: 0,
            playback_audition: None,
            playback_output_position: None,
            playback_ring: Arc::new(PlaybackFrameRing::new()),
            scanout_sync: ScanoutSyncDispatcher::new(),
            window_hwnd: None,
            playback_sync_control: Arc::new(PlaybackSyncControl::new()),
            playback_started_at: None,
            playback_error: None,
            playback_audio_error: None,
            export: None,
            pending_export: None,
            drag: None,
            drag_undo: DragUndoRecorder::default(),
            unsaved_prompt_active: false,
            external_change_notified: false,
            speed_focus: false,
            selected_speed_key: None,
            panel_tab: initial_panel,
            marker_kind: MarkerKind::Downbeat,
            selected_impact: initial_impact,
            selected_ducking: 0,
            style_library: builtin_style_library(),
            style_path: None,
            style_grade: KillGrade::Normal,
            clip_lut_bounds: Rc::new(Cell::new(Bounds::default())),
            project_lut_bounds: Rc::new(Cell::new(Bounds::default())),
            tl_bounds: Rc::new(Cell::new(Bounds::default())),
            preview_scrub_bounds: Rc::new(Cell::new(Bounds::default())),
            speed_bounds: Rc::new(Cell::new(Bounds::default())),
            preview_generation: 0,
            wake_tx,
            startup,
            _tasks: Vec::new(),
        };
        this.populate_bin_from_model();
        // EditList の analysisRef を先に読む。実データを開いたときに同じ解析を
        // 毎回やり直さず、キル候補と拍をすぐ画面へ出す。
        for clip in this.model.video_clips() {
            let Some(analysis_ref) = &clip.analysis_ref else {
                continue;
            };
            let Some(source_path) = this.model.source_path_by_id(&clip.source_id) else {
                continue;
            };
            let key = media_key_for_path(Path::new(source_path));
            if this.analysis.contains_key(&key) {
                continue;
            }
            let cache_path = PathBuf::from(&analysis_ref.path);
            if let Some((document, review_store)) =
                hl_analysis::read_analysis_cache_file(&cache_path)
            {
                this.analysis.insert(
                    key.clone(),
                    AnalysisEntry {
                        document,
                        cache_path,
                        from_cache: true,
                        review_store,
                    },
                );
                this.analysis_status.insert(
                    key,
                    AnalysisStatus {
                        queued: false,
                        active: false,
                        elapsed_seconds: 0.0,
                        progress: 1.0,
                        error: None,
                    },
                );
            }
        }
        if !this.opts.background {
            this.focus.focus(window, cx);
        }
        this.start_listening(wake_rx, cx);
        let external_watch_tx = this.wake_tx.clone();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(std::time::Duration::from_secs(1));
                if external_watch_tx
                    .send_blocking(WorkEvent::ExternalWatchTick)
                    .is_err()
                {
                    break;
                }
            }
        });
        for i in 0..this.model.source_count() {
            if let Some(path) = this.model.source_path(i).map(str::to_owned) {
                let duration = this
                    .model
                    .source_info(i)
                    .map(|(_, _, _, _, duration)| duration)
                    .unwrap_or(1.0);
                this.request_waveform(&path, duration);
                this.enqueue_video_analysis(&path);
            }
        }
        for i in 0..this.model.audio_tracks().len() {
            if let Some(path) = this.model.audio_tracks().get(i).map(|t| t.path.clone()) {
                this.request_audio_bed(&path);
                this.enqueue_audio_analysis(&path);
            }
        }
        if let Some(dir) = this.opts.dir.clone() {
            this.scan_folder(dir);
        }
        this.request_preview();
        if this.opts.play {
            this.toggle_play();
        }
        if let Some(out) = this.opts.auto_export.clone() {
            // --auto-export is a non-interactive regression/automation path; the
            // interactive export dialog remains behind the preflight confirmation.
            let base_dir = this.model.base_dir();
            let jobs = plan_export_jobs(
                &this.model.editlist(),
                &out,
                ExportFormatChoice::Current,
                &base_dir,
            );
            this.start_export(jobs);
        }
        this
    }

    pub(in crate::app) fn start_listening(
        &mut self,
        rx: async_channel::Receiver<WorkEvent>,
        cx: &mut Context<Self>,
    ) {
        self._tasks.push(cx.spawn(async move |this, cx| {
            while let Ok(ev) = rx.recv().await {
                if this
                    .update(cx, |v, cx| v.handle_work_event(ev, cx))
                    .is_err()
                {
                    break;
                }
            }
        }));
    }
}
