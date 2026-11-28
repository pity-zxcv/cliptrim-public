use super::*;

impl HlAppView {
    pub(super) fn button(
        &self,
        id: &'static str,
        label: impl Into<SharedString>,
        primary: bool,
        enabled: bool,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let p = self.pal;
        let mut el = div()
            .id(id)
            .h(px(32.))
            .px(px(12.))
            .rounded(theme::R8)
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .text_size(theme::T12)
            .font_weight(theme::W500)
            .whitespace_nowrap()
            .bg(if primary { p.primary_bg } else { p.fill_2 })
            .text_color(if primary { p.primary_fg } else { p.label })
            .child(label.into());
        if enabled {
            el = el
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)));
        } else {
            el = el.opacity(0.4);
        }
        el
    }

    pub(super) fn render_export_confirm(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(pending) = &self.pending_export else {
            return div().into_any_element();
        };
        let p = self.pal;
        let can_start = pending.preflight.can_start();
        let rows: Vec<AnyElement> = pending
            .preflight
            .items
            .iter()
            .map(|item| {
                let (mark, color) = match item.severity {
                    PreflightSeverity::Ok => ("確認済み", p.label_3),
                    PreflightSeverity::Warning => ("注意", p.trim_text),
                    PreflightSeverity::Error => ("不足", p.red),
                };
                h_flex()
                    .items_start()
                    .gap(px(8.))
                    .child(
                        div().w(px(64.)).flex_shrink_0().child(
                            div()
                                .text_size(theme::T12)
                                .font_weight(theme::W500)
                                .text_color(color)
                                .child(mark),
                        ),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(theme::T12)
                                    .font_weight(theme::W500)
                                    .text_color(p.label)
                                    .child(item.label.clone()),
                            )
                            .child(
                                div()
                                    .text_size(theme::T12)
                                    .text_color(p.label_2)
                                    .child(item.detail.clone()),
                            ),
                    )
                    .into_any_element()
            })
            .collect();
        div()
            .absolute()
            .top(px(60.))
            .right(px(324.))
            .w(px(420.))
            .p(px(12.))
            .rounded(theme::R20)
            .bg(p.glass_2)
            .border_1()
            .border_color(p.float_line)
            .child(
                v_flex()
                    .gap(px(12.))
                    .child(
                        v_flex()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(theme::T14)
                                    .font_weight(theme::W500)
                                    .text_color(p.label)
                                    .child("書き出し前の確認"),
                            )
                            .child(
                                div()
                                    .text_size(theme::T12)
                                    .text_color(p.label_2)
                                    .text_ellipsis()
                                    .child(pending.output.display().to_string()),
                            ),
                    )
                    .child(v_flex().gap(px(8.)).children(rows))
                    .child(
                        h_flex()
                            .justify_end()
                            .gap(px(8.))
                            .child(self.button(
                                "export-cancel",
                                "やめる",
                                false,
                                true,
                                cx,
                                |this, _, cx| {
                                    this.cancel_pending_export();
                                    cx.notify();
                                },
                            ))
                            .child(self.button(
                                "export-start",
                                "書き出す",
                                true,
                                can_start,
                                cx,
                                |this, _, cx| {
                                    this.confirm_pending_export();
                                    cx.notify();
                                },
                            )),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn render_toolbar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.pal;
        let file = self
            .model
            .file_path()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "新規 EditList".into());
        let dirty = if self.model.dirty() {
            "・未保存"
        } else {
            ""
        };
        let export_text = self.export.as_ref().map(|e| {
            if e.running {
                let pct = if e.total > 0 {
                    e.done as f64 / e.total as f64 * 100.0
                } else {
                    0.0
                };
                format!("{} {:.0}%", export_stage_label(e.stage), pct)
            } else {
                e.status.clone()
            }
        });
        h_flex()
            .h(px(48.))
            .px(px(12.))
            .gap(px(8.))
            .items_center()
            .child(
                div()
                    .text_size(theme::T14)
                    .font_weight(theme::W500)
                    .child("Highlight"),
            )
            .child(
                self.button("new", "新規", false, true, cx, |this, window, cx| {
                    this.confirm_unsaved_then(super::PendingProjectAction::New, window, cx);
                    cx.notify();
                }),
            )
            .child(
                self.button("open", "開く", false, true, cx, |this, window, cx| {
                    this.confirm_unsaved_then(super::PendingProjectAction::Open, window, cx)
                }),
            )
            .child(self.button("save", "保存", false, true, cx, |this, _, cx| {
                this.save_current(cx)
            }))
            .child(
                div()
                    .ml(px(8.))
                    .text_size(theme::T12)
                    .text_color(p.label_2)
                    .text_ellipsis()
                    .child(format!("{file}{dirty}")),
            )
            .child(div().flex_1())
            .children(export_text.map(|text| {
                let export = self.export.as_ref().unwrap();
                let frac = if export.total > 0 {
                    export.done as f32 / export.total as f32
                } else {
                    0.0
                };
                h_flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .w(px(120.))
                            .h(px(4.))
                            .rounded(px(2.))
                            .bg(p.fill_2)
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(frac.clamp(0.0, 1.0)))
                                    .rounded(px(2.))
                                    .bg(p.trim),
                            ),
                    )
                    .child(
                        div()
                            .text_size(theme::T12)
                            .text_color(p.label_2)
                            .child(text),
                    )
                    .into_any_element()
            }))
            .child(self.button(
                "export",
                "書き出し",
                true,
                !self.model.video_clips().is_empty(),
                cx,
                |this, _, cx| this.export_dialog(cx),
            ))
    }

    pub(super) fn render_bin(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.pal;
        let rows: Vec<AnyElement> = self
            .bin
            .iter()
            .enumerate()
            .map(|(i, meta)| {
                let selected = self.selected_bin == Some(i);
                let name = meta
                    .path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| meta.path.display().to_string());
                div()
                    .id(("source", i))
                    .mx(px(8.))
                    .mb(px(4.))
                    .p(px(8.))
                    .rounded(theme::R12)
                    .bg(if selected { p.inv } else { p.fill })
                    .text_color(if selected { p.inv_fg } else { p.label })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select_bin(i);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .text_size(theme::T13)
                            .font_weight(theme::W500)
                            .text_ellipsis()
                            .child(name),
                    )
                    .child(
                        div()
                            .mt(px(4.))
                            .font_family(theme::MONO)
                            .text_size(theme::T12)
                            .text_color(if selected { p.inv_fg } else { p.label_2 })
                            .child(format!(
                                "{}x{}・{:.0}fps・{}",
                                meta.width,
                                meta.height,
                                meta.fps,
                                format_time(meta.duration_seconds, false)
                            )),
                    )
                    .into_any_element()
            })
            .collect();
        self.panel(
            v_flex()
                .size_full()
                .child(
                    h_flex()
                        .h(px(48.))
                        .px(px(12.))
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(theme::T14)
                                .font_weight(theme::W500)
                                .child("素材"),
                        )
                        .child(
                            div()
                                .text_size(theme::T12)
                                .text_color(p.label_3)
                                .child(if self.scanning { "読み込み中" } else { "" }),
                        ),
                )
                .child(
                    div().px(px(12.)).pb(px(8.)).child(
                        h_flex()
                            .gap(px(8.))
                            .child(self.button(
                                "pick-folder",
                                "フォルダー",
                                false,
                                true,
                                cx,
                                |this, _, cx| this.folder_dialog(cx),
                            ))
                            .child(self.button(
                                "pick-media-file",
                                "ファイル",
                                false,
                                true,
                                cx,
                                |this, _, cx| this.media_file_dialog(cx),
                            )),
                    ),
                )
                .child(v_flex().flex_1().min_h_0().children(rows))
                .child(div().px(px(12.)).pb(px(8.)).child(self.button(
                    "scan-more",
                    format!("さらに読む・{} 件", self.scan_pending.len()),
                    false,
                    !self.scanning && !self.scan_pending.is_empty(),
                    cx,
                    |this, _, cx| {
                        this.load_more_scanned_media();
                        cx.notify();
                    },
                )))
                .child(div().p(px(12.)).child(self.button(
                    "add-clip",
                    "タイムラインに追加",
                    true,
                    self.selected_bin.is_some(),
                    cx,
                    |this, _, cx| {
                        this.add_selected_clip();
                        cx.notify();
                    },
                )))
                .into_any_element(),
        )
    }

    pub(super) fn panel(&self, content: AnyElement) -> Div {
        div()
            .relative()
            .size_full()
            .rounded(theme::R20)
            .overflow_hidden()
            .child(ui::glass_surface(self.pal, theme::R20, true))
            .child(content)
    }

    pub(super) fn current_player_image(&mut self) -> Option<Arc<RenderImage>> {
        self.player_img.clone()
    }

    pub(super) fn render_preview(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.pal;
        let img = if self.playing {
            self.current_player_image()
        } else {
            self.preview_img
                .clone()
                .or_else(|| self.current_player_image())
        };
        let status = if self.playing {
            let quality = if self.playback_fast {
                "1/2・少tap"
            } else {
                "フル"
            };
            let audio = if self.playback_audio_error.is_some() {
                "・音声なし"
            } else {
                ""
            };
            format!(
                "合成再生・{quality}・{:.1} fps・落 {} fr{}",
                self.playback_fps, self.playback_skipped_frames, audio
            )
        } else if let Some(e) = &self.playback_error {
            format!("再生プレビュー: {e}")
        } else if let Some(e) = &self.preview_error {
            format!("合成プレビュー: {e}")
        } else if !self.preview_queue.has_pending() {
            "停止フレームは hl-render の合成です".to_string()
        } else {
            "合成プレビューを作っています".to_string()
        };
        let time = format_time(self.model.playhead(), true);
        let total = format_time(self.model.timeline_duration(), true);
        let canvas_img = img.clone();
        let playing = self.playing;
        let playback_ring = self.playback_ring.clone();
        let playback_sync_control = self.playback_sync_control.clone();
        let scanout_sync = self.scanout_sync.clone();
        let playback_started_at = self.playback_started_at;
        let output_fps = self.model.output_fps();
        let video = div()
            .relative()
            .flex_1()
            .min_h_0()
            .m(px(12.))
            .rounded(theme::R16)
            .overflow_hidden()
            .bg(p.video_bg)
            .child(
                canvas(
                    move |_, _, _| {},
                    move |b, _, window, _| {
                        window.paint_quad(fill(b, theme::hex(0x000000)));
                        let mut paint_img = canvas_img.clone();
                        let mut scanout_measurement = None;
                        if playing {
                            let selection_qpc = crate::util::qpc::now_ticks();
                            let prediction = playback_sync_control.scanout_latency_seconds();
                            let predicted_scanout_nanos =
                                crate::util::qpc::ticks_to_nanos(selection_qpc)
                                    + (prediction * 1_000_000_000.0) as u128;
                            if let Some(target_position) = playback_ring.position_at_qpc_nanos(
                                predicted_scanout_nanos,
                                &playback_sync_control,
                            ) && let Some(frame) = playback_ring.nearest(target_position)
                            {
                                playback_ring
                                    .mark_selected(frame.timeline_frame, frame.output_time);
                                paint_img = Some(frame.image.clone());
                                if let Some(audio_clock) = playback_ring.audio_clock() {
                                    scanout_measurement = Some((
                                        PresentSyncMeasurement {
                                            timeline_frame: frame.timeline_frame,
                                            output_time: frame.output_time,
                                            output_fps,
                                            emitted_qpc_ticks: selection_qpc,
                                            audio_clock,
                                        },
                                        selection_qpc,
                                    ));
                                }
                            }
                        }
                        if let Some(img) = &paint_img {
                            let size0 = img.size(0);
                            let iw = i32::from(size0.width).max(1) as f32;
                            let ih = i32::from(size0.height).max(1) as f32;
                            let bw = f32::from(b.size.width);
                            let bh = f32::from(b.size.height);
                            let scale = (bw / iw).min(bh / ih);
                            let tw = iw * scale;
                            let th = ih * scale;
                            let x = f32::from(b.origin.x) + (bw - tw) / 2.0;
                            let y = f32::from(b.origin.y) + (bh - th) / 2.0;
                            let target = Bounds::new(point(px(x), px(y)), size(px(tw), px(th)));
                            let _ = window.paint_image(
                                target,
                                target,
                                Corners::all(theme::R16),
                                img.clone(),
                                0,
                                false,
                            );
                        }
                        if let Some((measurement, selection_qpc)) = scanout_measurement
                            && let Some(hwnd) = raw_hwnd(window)
                        {
                            let observe_sync = playback_started_at
                                .map(|started| started.elapsed() >= Duration::from_secs(1))
                                .unwrap_or(false);
                            scanout_sync.submit(
                                hwnd,
                                selection_qpc,
                                measurement,
                                playback_sync_control.clone(),
                                observe_sync,
                            );
                        }
                    },
                )
                .size_full(),
            )
            .child(
                div()
                    .absolute()
                    .left(px(12.))
                    .bottom(px(12.))
                    .px(px(8.))
                    .h(px(24.))
                    .rounded(theme::R8)
                    .bg(theme::alpha(p.glass_2, 0.85))
                    .flex()
                    .items_center()
                    .font_family(theme::MONO)
                    .text_size(theme::T12)
                    .text_color(p.label)
                    .child(format!("{time} / {total}")),
            );
        let play_label = if self.playing { "停止" } else { "再生" };
        self.panel(
            v_flex()
                .size_full()
                .child(video.into_any_element())
                .child(
                    h_flex()
                        .h(px(52.))
                        .px(px(12.))
                        .pb(px(12.))
                        .gap(px(8.))
                        .items_center()
                        .child(self.button(
                            "play",
                            play_label,
                            false,
                            !self.model.video_clips().is_empty(),
                            cx,
                            |this, _, cx| {
                                this.toggle_play();
                                cx.notify();
                            },
                        ))
                        .child(
                            div()
                                .text_size(theme::T12)
                                .text_color(p.label_2)
                                .text_ellipsis()
                                .child(status),
                        )
                        .child(div().flex_1())
                        .child(self.button(
                            "playback-quality",
                            if self.playback_fast {
                                "画質 1/2"
                            } else {
                                "画質 フル"
                            },
                            false,
                            true,
                            cx,
                            |this, _, cx| {
                                this.toggle_playback_quality();
                                cx.notify();
                            },
                        ))
                        .child(self.button(
                            "playback-prefetch",
                            if self.playback_prefetch {
                                "先読み あり"
                            } else {
                                "先読み なし"
                            },
                            false,
                            true,
                            cx,
                            |this, _, cx| {
                                this.toggle_playback_prefetch();
                                cx.notify();
                            },
                        ))
                        .child(self.effective_fps_label().into_any_element()),
                )
                .into_any_element(),
        )
    }

    pub(super) fn effective_fps_label(&self) -> Div {
        let p = self.pal;
        let text = if self.playing {
            format!(
                "再生 {:.1} fps・落 {}",
                self.playback_fps, self.playback_skipped_frames
            )
        } else if let Some((clip, _, local, _)) = self.model.clip_at_time(self.model.playhead()) {
            match self.model.effective_fps_at(clip, local) {
                Some(fps) => {
                    let warn = self.model.low_fps_at(clip, local);
                    format!("実効 {:.1} fps{}", fps, if warn { "・低い" } else { "" })
                }
                None => "実効 fps なし".into(),
            }
        } else {
            "実効 fps なし".into()
        };
        div()
            .h(px(24.))
            .px(px(8.))
            .rounded(theme::R8)
            .bg(p.fill)
            .flex()
            .items_center()
            .font_family(theme::MONO)
            .text_size(theme::T12)
            .text_color(p.label_2)
            .child(text)
    }

    pub(super) fn audio_output_onsets(&self) -> Vec<f64> {
        let mut out = Vec::new();
        for (index, track) in self.model.audio_tracks().iter().enumerate() {
            let duration = self.audio_effective_duration(index);
            let start = track.start.seconds();
            let source_start = track.source_start.seconds();
            if let Some(entry) = self.analysis_entry_for_text(&track.path)
                && let Some(audio) = &entry.document.audio
            {
                out.extend(
                    audio
                        .onsets
                        .iter()
                        .filter(|onset| onset.strength >= 0.18)
                        .map(|onset| onset.time)
                        .filter(|onset| *onset >= source_start && *onset - source_start <= duration)
                        .map(|onset| start + onset - source_start),
                );
                continue;
            }
            let Some(info) = self.audio_beds.get(&self.project_media_key(&track.path)) else {
                continue;
            };
            out.extend(
                info.onsets
                    .iter()
                    .copied()
                    .filter(|onset| *onset >= source_start && *onset - source_start <= duration)
                    .map(|onset| start + onset - source_start),
            );
        }
        out.sort_by(|a, b| a.total_cmp(b));
        out
    }

    fn analysis_paint_points(&self) -> Vec<AnalysisPointPaint> {
        let mut points = Vec::new();
        for clip_index in 0..self.model.video_clips().len() {
            let Some(source_index) = self.source_index_for_clip(clip_index) else {
                continue;
            };
            let Some((entry, _)) = self.analysis_entry_for_source(source_index) else {
                continue;
            };
            for event in &entry.document.events {
                if !analysis::is_kill_event(&event.kind) {
                    continue;
                }
                let Some(output) = self.model.source_time_to_output(clip_index, event.time) else {
                    continue;
                };
                let selected = self.selected_kill.as_ref().is_some_and(|row| {
                    row.source_index == source_index
                        && row.clip_index == Some(clip_index)
                        && (row.source_time - event.time).abs() < 0.02
                });
                points.push(AnalysisPointPaint {
                    time: output,
                    kind: if event.kind == "ownKillCandidate" {
                        AnalysisPointKind::OwnKill
                    } else {
                        AnalysisPointKind::Kill
                    },
                    selected,
                });
            }
            if let Some(video) = &entry.document.video {
                for scene in &video.scene_changes {
                    if let Some(output) = self.model.source_time_to_output(clip_index, scene.time) {
                        points.push(AnalysisPointPaint {
                            time: output,
                            kind: AnalysisPointKind::Scene,
                            selected: false,
                        });
                    }
                }
            }
            if let Some(audio) = &entry.document.audio {
                for onset in audio.onsets.iter().filter(|onset| onset.strength >= 0.28) {
                    if let Some(output) = self.model.source_time_to_output(clip_index, onset.time) {
                        points.push(AnalysisPointPaint {
                            time: output,
                            kind: AnalysisPointKind::Onset,
                            selected: false,
                        });
                    }
                }
            }
        }
        for (time, downbeat, _) in self.audio_output_beats() {
            points.push(AnalysisPointPaint {
                time,
                kind: if downbeat {
                    AnalysisPointKind::Downbeat
                } else {
                    AnalysisPointKind::Beat
                },
                selected: false,
            });
        }
        for onset in self.audio_output_onsets() {
            points.push(AnalysisPointPaint {
                time: onset,
                kind: AnalysisPointKind::Onset,
                selected: false,
            });
        }
        points
    }

    pub(super) fn timeline_paint_data(&self, spans: &[(f64, f64)]) -> TimelinePaint {
        let mut clips = Vec::new();
        for (index, clip) in self.model.video_clips().iter().enumerate() {
            let Some((start, duration)) = spans.get(index).copied() else {
                continue;
            };
            let Some(source) = self.model.source_of(index) else {
                continue;
            };
            let peaks = self
                .waveforms
                .get(&self.project_media_key(&source.path))
                .cloned();
            let impacts = clip
                .effects
                .iter()
                .enumerate()
                .map(|(effect_index, effect)| {
                    let hl_editlist::Effect::Impact { at, intensity, .. } = effect;
                    ImpactPaint {
                        t: at.seconds(),
                        selected: self.selected_impact == Some((index, effect_index)),
                        intensity: *intensity,
                    }
                })
                .collect();
            clips.push(TimelineClipPaint {
                index,
                start,
                duration,
                source_start: clip.source_range.start.seconds(),
                source_end: clip.source_range.end_seconds(),
                source_duration: source.duration.seconds(),
                selected: self.model.selected_clip() == Some(index),
                label: clip.id.clone(),
                peaks,
                time_map: clip.time_map.clone(),
                impacts,
            });
        }
        let audio_tracks = self
            .model
            .audio_tracks()
            .iter()
            .enumerate()
            .map(|(index, track)| {
                let key = self.project_media_key(&track.path);
                let info = self.audio_beds.get(&key);
                AudioTrackPaint {
                    index,
                    start: track.start.seconds(),
                    duration: self.audio_effective_duration(index),
                    source_start: track.source_start.seconds(),
                    source_duration: info.map(|i| i.duration_seconds).unwrap_or(1.0),
                    selected: self.model.selected_audio_track() == Some(index),
                    label: track.id.clone(),
                    peaks: self.waveforms.get(&key).cloned(),
                    ducking: track
                        .ducking
                        .iter()
                        .map(|d| (d.start.seconds(), d.duration.seconds(), d.gain))
                        .collect(),
                }
            })
            .collect();
        let onsets = self.audio_output_onsets();
        let analysis_points = self.analysis_paint_points();
        let markers = self
            .model
            .markers()
            .iter()
            .enumerate()
            .map(|(index, marker)| {
                let deviation = marker_deviation_ms(marker.at.seconds(), &onsets);
                MarkerPaint {
                    index,
                    time: marker.at.seconds(),
                    kind: marker.kind,
                    selected: self.model.marker_selected(index),
                    deviation_ms: deviation,
                    deviation_level: deviation
                        .map(|ms| marker_deviation_level(ms, self.model.output_fps())),
                }
            })
            .collect();
        TimelinePaint {
            duration: self.model.timeline_duration(),
            view_start: self.model.view_start(),
            view_len: self.model.view_len(),
            playhead: self.model.playhead(),
            clips,
            audio_tracks,
            markers,
            onset_candidates: onsets,
            analysis_points,
        }
    }

    pub(super) fn render_timeline(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.pal;
        let spans = self.model.clip_spans();
        self.ensure_visible_waveform_chunks(&spans);
        let data = self.timeline_paint_data(&spans);
        let label_data = data.clips.clone();
        let view_start = self.model.view_start();
        let view_len = self.model.view_len();
        let entity = cx.entity();
        let tl_cell = self.tl_bounds.clone();
        let ent_move = entity.clone();
        let canvas_el = canvas(
            move |b, window, _| {
                let old = tl_cell.replace(b);
                if old.size != b.size {
                    window.refresh();
                }
                b
            },
            move |_, bounds, window, _| {
                ui::paint_timeline(window, bounds, &data, &p);
                let ent = ent_move.clone();
                window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                    if phase != DispatchPhase::Bubble
                        || ev.pressed_button != Some(MouseButton::Left)
                    {
                        return;
                    }
                    ent.update(cx, |this, cx| this.on_drag_move(ev.position, cx));
                });
                let ent = ent_move.clone();
                window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
                    if phase != DispatchPhase::Bubble || ev.button != MouseButton::Left {
                        return;
                    }
                    ent.update(cx, |this, cx| this.on_drag_up(cx));
                });
            },
        )
        .absolute()
        .size_full();

        let labels: Vec<AnyElement> = label_data
            .iter()
            .filter_map(|clip| {
                let f0 = ((clip.start - view_start) / view_len) as f32;
                let f1 = ((clip.start + clip.duration - view_start) / view_len) as f32;
                if f1 < 0.0 || f0 > 1.0 {
                    return None;
                }
                Some(
                    div()
                        .absolute()
                        .left(relative(f0.max(0.0)))
                        .top(px(CLIP_Y + 12.0))
                        .ml(px(12.))
                        .text_size(theme::T12)
                        .font_family(theme::MONO)
                        .text_color(p.label)
                        .child(clip.label.clone())
                        .into_any_element(),
                )
            })
            .collect();

        let marker_label = div()
            .absolute()
            .left(px(12.))
            .top(px(MARKER_Y + 5.0))
            .text_size(theme::T12)
            .text_color(p.label_3)
            .child("オンセット / マーカー")
            .into_any_element();
        let analysis_label = div()
            .absolute()
            .left(px(12.))
            .top(px(ui::ANALYSIS_Y + 5.0))
            .text_size(theme::T12)
            .text_color(p.label_3)
            .child("キル / シーン")
            .into_any_element();
        let beat_label = div()
            .absolute()
            .left(px(12.))
            .top(px(ui::BEAT_Y + 5.0))
            .text_size(theme::T12)
            .text_color(p.label_3)
            .child("ビート / オンセット")
            .into_any_element();
        let header = h_flex()
            .h(px(32.))
            .px(px(12.))
            .gap(px(8.))
            .items_center()
            .child(
                div()
                    .text_size(theme::T14)
                    .font_weight(theme::W500)
                    .child("タイムライン"),
            )
            .child(div().flex_1())
            .child(self.mini_button(
                "clip-left",
                "←",
                self.model.selected_clip().is_some_and(|i| i > 0),
                cx,
                |this, _, cx| {
                    if let Some(i) = this.model.selected_clip() {
                        this.model.reorder_clip(i, i - 1);
                    }
                    cx.notify();
                },
            ))
            .child(
                self.mini_button(
                    "clip-right",
                    "→",
                    self.model
                        .selected_clip()
                        .is_some_and(|i| i + 1 < self.model.video_clips().len()),
                    cx,
                    |this, _, cx| {
                        if let Some(i) = this.model.selected_clip() {
                            this.model.reorder_clip(i, i + 1);
                        }
                        cx.notify();
                    },
                ),
            )
            .child(self.mini_button(
                "split",
                "分割",
                self.model.clip_at_time(self.model.playhead()).is_some(),
                cx,
                |this, _, cx| {
                    this.model.split_clip_at(this.model.playhead());
                    this.request_preview();
                    cx.notify();
                },
            ))
            .child(self.mini_button("zoom-out", "−", true, cx, |this, _, cx| {
                this.model.zoom_at(2.0, this.model.playhead());
                cx.notify();
            }))
            .child(self.mini_button("zoom-in", "+", true, cx, |this, _, cx| {
                this.model.zoom_at(0.5, this.model.playhead());
                cx.notify();
            }))
            .into_any_element();

        self.panel(
            v_flex()
                .size_full()
                .child(header)
                .child(
                    div().flex_1().min_h_0().px(px(12.)).pb(px(12.)).child(
                        div()
                            .id("timeline-body")
                            .relative()
                            .size_full()
                            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                                let delta = ev.delta.pixel_delta(px(16.));
                                let (dx, dy) = (f32::from(delta.x), f32::from(delta.y));
                                if ev.modifiers.shift || dx.abs() > dy.abs() {
                                    let w =
                                        f32::from(this.tl_bounds.get().size.width).max(1.0) as f64;
                                    let amount = if dx.abs() > dy.abs() { dx } else { dy } as f64;
                                    this.model
                                        .pan_view_seconds(-amount / w * this.model.view_len());
                                    this.model.clamp_view();
                                } else {
                                    let b = this.tl_bounds.get();
                                    let x = f32::from(ev.position.x - b.origin.x);
                                    let t = this.timeline_time_at(x);
                                    this.model.zoom_at((1.0015f64).powf(-dy as f64), t);
                                }
                                cx.notify();
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, ev, window, cx| {
                                    this.on_timeline_down(ev, window, cx)
                                }),
                            )
                            .child(canvas_el)
                            .children(labels)
                            .child(marker_label)
                            .child(analysis_label)
                            .child(beat_label)
                            .into_any_element(),
                    ),
                )
                .into_any_element(),
        )
    }

    pub(super) fn mini_button(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        enabled: bool,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let p = self.pal;
        let mut el = div()
            .id(id)
            .h(px(24.))
            .px(px(8.))
            .rounded(theme::R8)
            .flex()
            .items_center()
            .justify_center()
            .text_size(theme::T12)
            .text_color(p.label)
            .bg(p.fill)
            .child(label.into());
        if enabled {
            el = el
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)));
        } else {
            el = el.opacity(0.4);
        }
        el
    }

    pub(super) fn speed_paint_data(&self) -> Option<SpeedPaint> {
        let clip_index = self.model.selected_clip()?;
        let clip = self.model.video_clips().get(clip_index)?;
        let duration = EditorModel::clip_output_duration(clip);
        let mut samples = Vec::new();
        for i in 0..=120 {
            let t = duration * i as f64 / 120.0;
            samples.push((t, clip.time_map.speed_at(t)));
        }
        let keys = clip
            .time_map
            .keyframes
            .iter()
            .enumerate()
            .map(|(i, k)| SpeedKeyPaint {
                t: clip.time_map.output_time_for_curve(k.t.seconds()),
                speed: k.speed,
                selected: self.selected_speed_key == Some(i),
            })
            .collect();
        let local = self
            .model
            .clip_at_time(self.model.playhead())
            .and_then(|(i, _, local, _)| (i == clip_index).then_some(local));
        Some(SpeedPaint {
            duration,
            samples,
            keys,
            source_fps: self.model.source_of(clip_index)?.fps,
            output_fps: self.model.output_fps(),
            playhead_local: local,
        })
    }

    pub(super) fn render_speed(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.pal;
        let data = self.speed_paint_data();
        let entity = cx.entity();
        let speed_cell = self.speed_bounds.clone();
        let content: AnyElement = if let Some(data) = data {
            let duration = data.duration;
            let canvas_el = canvas(
                move |b, window, _| {
                    let old = speed_cell.replace(b);
                    if old.size != b.size {
                        window.refresh();
                    }
                    b
                },
                move |_, bounds, window, _| {
                    ui::paint_speed_graph(window, bounds, &data, &p);
                    let ent = entity.clone();
                    window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                        if phase != DispatchPhase::Bubble
                            || ev.pressed_button != Some(MouseButton::Left)
                        {
                            return;
                        }
                        ent.update(cx, |this, cx| this.on_drag_move(ev.position, cx));
                    });
                    let ent = entity.clone();
                    window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
                        if phase != DispatchPhase::Bubble || ev.button != MouseButton::Left {
                            return;
                        }
                        ent.update(cx, |this, cx| this.on_drag_up(cx));
                    });
                },
            )
            .absolute()
            .size_full();
            let key_count = self
                .model
                .selected_clip()
                .and_then(|i| self.model.video_clips().get(i))
                .map(|c| c.time_map.keyframes.len())
                .unwrap_or(0);
            let can_delete = self
                .selected_speed_key
                .is_some_and(|i| i > 0 && i < key_count);
            let ease_row = h_flex()
                .h(px(32.))
                .px(px(12.))
                .gap(px(4.))
                .items_center()
                .child(self.mini_button(
                    "key-add",
                    "再生位置にキー",
                    true,
                    cx,
                    |this, _, cx| {
                        if let Some(clip_index) = this.model.selected_clip()
                            && let Some((i, _, local, _)) =
                                this.model.clip_at_time(this.model.playhead())
                            && i == clip_index
                        {
                            let speed = this.model.video_clips()[i].time_map.speed_at(local);
                            this.selected_speed_key = this.model.add_speed_key(i, local, speed);
                        }
                        cx.notify();
                    },
                ))
                .child(self.mini_button(
                    "key-del",
                    "キーを削除",
                    can_delete,
                    cx,
                    |this, _, cx| {
                        if let (Some(c), Some(k)) =
                            (this.model.selected_clip(), this.selected_speed_key)
                        {
                            this.model.delete_speed_key(c, k);
                            this.selected_speed_key = None;
                            this.request_preview();
                        }
                        cx.notify();
                    },
                ))
                .child(div().w(px(8.)))
                .children(self.ease_buttons(cx))
                .child(div().flex_1())
                .child(
                    div()
                        .font_family(theme::MONO)
                        .text_size(theme::T12)
                        .text_color(p.label_3)
                        .child(format!("クリップ {:.2} 秒", duration)),
                )
                .into_any_element();
            v_flex()
                .size_full()
                .child(
                    h_flex()
                        .h(px(32.))
                        .px(px(12.))
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .text_size(theme::T14)
                                .font_weight(theme::W500)
                                .child("速度"),
                        )
                        .child(self.effective_fps_label()),
                )
                .child(ease_row)
                .child(
                    div().flex_1().min_h_0().px(px(12.)).pb(px(12.)).child(
                        div()
                            .id("speed-body")
                            .relative()
                            .size_full()
                            .rounded(theme::R12)
                            .overflow_hidden()
                            .bg(p.fill)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, ev, window, cx| {
                                    this.on_speed_down(ev, window, cx)
                                }),
                            )
                            .child(canvas_el)
                            .into_any_element(),
                    ),
                )
                .into_any_element()
        } else {
            v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .text_color(p.label_3)
                        .child("クリップを選ぶと速度グラフを表示します"),
                )
                .into_any_element()
        };
        self.panel(content)
    }

    pub(super) fn ease_buttons(&self, cx: &mut Context<Self>) -> Vec<Stateful<Div>> {
        const ITEMS: [(&str, &str, Ease); 5] = [
            ("ease-hold", "hold", Ease::Hold),
            ("ease-linear", "linear", Ease::Linear),
            ("ease-smooth", "smooth", Ease::Smooth),
            ("ease-in", "easeIn", Ease::EaseIn),
            ("ease-out", "easeOut", Ease::EaseOut),
        ];
        ITEMS
            .into_iter()
            .map(|(id, label, ease)| {
                self.mini_button(
                    id,
                    label,
                    self.selected_speed_key.is_some(),
                    cx,
                    move |this, _, cx| {
                        if let (Some(c), Some(k)) =
                            (this.model.selected_clip(), this.selected_speed_key)
                        {
                            this.model.set_speed_key_ease(c, k, ease);
                            this.request_preview();
                        }
                        cx.notify();
                    },
                )
            })
            .collect()
    }

    pub(super) fn render_center(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .gap(px(12.))
            .child(div().flex_1().min_h_0().child(self.render_preview(cx)))
            .child(
                div()
                    .h(px(SPEED_H))
                    .flex_shrink_0()
                    .child(self.render_speed(cx)),
            )
            .child(
                div()
                    .h(px(TIMELINE_H))
                    .flex_shrink_0()
                    .child(self.render_timeline(cx)),
            )
    }
}
