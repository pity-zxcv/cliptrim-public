use crate::app::*;

impl HlAppView {
    pub(in crate::app) fn auto_draft_analyses(&self) -> Vec<hl_editlist::AutoDraftAnalysis> {
        let mut out = Vec::new();
        for source_index in 0..self.model.source_count() {
            let Some((entry, _key)) = self.analysis_entry_for_source(source_index) else {
                continue;
            };
            let rows = self.kill_rows_for_source(source_index);
            if rows.is_empty() {
                continue;
            }
            let Some(source_id) = self.model.source_id(source_index).map(str::to_owned) else {
                continue;
            };
            let media_path = self
                .model
                .source_path(source_index)
                .unwrap_or_default()
                .to_string();
            let analysis_path = (!entry.cache_path.as_os_str().is_empty())
                .then(|| entry.cache_path.to_string_lossy().replace('\\', "/"));
            out.push(hl_editlist::AutoDraftAnalysis {
                source_id: Some(source_id.clone()),
                media_path,
                analysis_path,
                events: rows
                    .into_iter()
                    .map(|row| hl_editlist::AutoDraftEvent {
                        // 種別・検出レーン・検出時刻を含む安定キーで、同時刻の
                        // 別候補と衝突しない（監査 hl#19）。強制/除外の指定は
                        // このキーを文字列のまま往復する。
                        key: Some(format!("{}:{}", source_id, row.stable_key)),
                        time: row.source_time,
                        kind: row.kind,
                        confidence: if row.status == KillReviewStatus::Confirmed {
                            row.confidence.max(1.0)
                        } else {
                            row.confidence
                        },
                        own_kill: row.own,
                        manual: row.manual,
                        rejected: row.status == KillReviewStatus::Rejected,
                    })
                    .collect(),
            });
        }
        out
    }

    pub(in crate::app) fn auto_draft_beats(&self) -> Vec<(f64, MarkerKind, f64)> {
        if !self.model.markers().is_empty() {
            return Vec::new();
        }
        self.audio_output_beats()
            .into_iter()
            .map(|(time, downbeat, strength)| {
                (
                    time,
                    if downbeat {
                        MarkerKind::Downbeat
                    } else {
                        MarkerKind::Snare
                    },
                    strength.clamp(0.2, 2.0),
                )
            })
            .collect()
    }

    pub(in crate::app) fn auto_draft_available(&self) -> bool {
        let has_kill = (0..self.model.source_count()).any(|source_index| {
            self.kill_rows_for_source(source_index).iter().any(|row| {
                row.own && row.status != KillReviewStatus::Rejected && row.confidence >= 0.45
            })
        });
        let has_beats = !self.model.markers().is_empty() || !self.audio_output_beats().is_empty();
        has_kill && has_beats
    }

    fn rebuild_auto_draft_with_mods(
        &mut self,
        excluded_cluster_keys: BTreeSet<String>,
        force_event_keys: BTreeSet<String>,
        style_overrides: BTreeMap<String, String>,
        hero_overrides: BTreeMap<String, String>,
    ) {
        let restart_preview = self
            .auto_draft
            .as_ref()
            .is_some_and(|state| state.is_previewing());
        if restart_preview && self.playing {
            self.stop_playback();
        }
        let analyses = self.auto_draft_analyses();
        let beats = self.auto_draft_beats();
        let options = hl_editlist::AutoDraftOptions {
            pre_seconds: self.kill_pad_before,
            post_seconds: self.kill_pad_after,
            excluded_cluster_keys: excluded_cluster_keys.clone(),
            force_event_keys: force_event_keys.clone(),
            style_overrides: style_overrides.clone(),
            hero_overrides: hero_overrides.clone(),
            ..Default::default()
        };
        let base_project_generation = self.project_generation;
        let base_edit_revision = self.model.revision();
        match hl_editlist::build_auto_draft(
            &self.model.editlist(),
            &analyses,
            &beats,
            &self.style_library,
            &options,
        ) {
            Ok(plan) => {
                let clip_count = plan.clips.len();
                let skipped = plan
                    .candidates
                    .iter()
                    .filter(|candidate| {
                        !matches!(
                            candidate.status,
                            hl_editlist::AutoDraftCandidateStatus::AdoptedHero
                                | hl_editlist::AutoDraftCandidateStatus::AdoptedCluster
                        )
                    })
                    .count();
                let draft_id = self.next_auto_draft_id;
                self.next_auto_draft_id = self.next_auto_draft_id.wrapping_add(1);
                // 一覧の表示状態は修正をまたいで保つ（監査 hl#4。確認状態は
                // 引き継がず、現版の自然終了でだけ立てる）。
                let list_open = self
                    .auto_draft
                    .as_ref()
                    .is_some_and(|state| state.list_open());
                self.auto_draft = Some(AutoDraftUiState::new(
                    draft_id,
                    base_project_generation,
                    base_edit_revision,
                    plan,
                    excluded_cluster_keys,
                    force_event_keys,
                    style_overrides,
                    hero_overrides,
                ));
                if list_open && let Some(state) = &mut self.auto_draft {
                    state.open_list();
                }
                self.notice = format!(
                    "下書き {clip_count} クリップ・見送り {skipped} 件・プレビューで確認してください"
                );
                if restart_preview {
                    self.preview_auto_draft();
                }
            }
            Err(error) => {
                if let Some(state) = &mut self.auto_draft {
                    state.replace_mods(
                        excluded_cluster_keys,
                        force_event_keys,
                        style_overrides,
                        hero_overrides,
                    );
                    state.note_generation_failed();
                }
                // 操作内容と再生対象が食い違わないよう、古い案の再生は止める（監査 hl#5）。
                if self.playing {
                    self.stop_playback();
                }
                self.notice = format!("下書きを作れません: {error}・条件を戻すと作り直せます");
            }
        }
    }

    pub(in crate::app) fn generate_auto_draft(&mut self) {
        self.rebuild_auto_draft_with_mods(
            BTreeSet::new(),
            BTreeSet::new(),
            BTreeMap::new(),
            BTreeMap::new(),
        );
    }

    pub(in crate::app) fn preview_auto_draft(&mut self) {
        if self.playing {
            self.stop_playback();
            self.request_preview();
            return;
        }
        if self
            .auto_draft
            .as_ref()
            .is_some_and(|state| state.generation_failed())
        {
            self.notice = "下書きの生成に失敗しています・条件を戻すと作り直せます".into();
            return;
        }
        let payload = self
            .auto_draft
            .as_ref()
            .and_then(|state| serde_json::to_string_pretty(state.draft_edit()).ok());
        let Some(edit_json) = payload else {
            self.notice = "先に下書きを作ってください".into();
            return;
        };
        let playback_generation = self.start_playback_session(edit_json, 0.0, None, None);
        if let Some(state) = &mut self.auto_draft {
            state.begin_preview(playback_generation);
        }
    }

    pub(in crate::app) fn adopt_auto_draft(&mut self) {
        let Some(state) = self.auto_draft.as_ref() else {
            return;
        };
        if state.generation_failed() {
            self.notice = "下書きの生成に失敗しています・条件を戻すと作り直せます".into();
            return;
        }
        let project_generation = self.project_generation;
        let edit_revision = self.model.revision();
        if !state.matches_edit_generation(project_generation, edit_revision) {
            self.notice = "下書きの元の編集が変わっています・作り直してください".into();
            return;
        }
        if !state.previewed_for(project_generation, edit_revision) {
            self.notice = "採用前に最後までプレビューを確認してください".into();
            return;
        }
        let edit = state.draft_edit().clone();
        let clip_count = state.clip_count();
        match self.model.adopt_auto_draft(edit) {
            Ok(()) => {
                if self.playing {
                    self.stop_playback();
                }
                self.auto_draft = None;
                self.selected_kill = None;
                self.selected_impact = None;
                self.model.fit_view();
                self.request_preview();
                self.notice = format!(
                    "下書きを採用しました・{} クリップ・Undo で戻せます",
                    clip_count
                );
            }
            Err(error) => {
                self.notice = format!("下書きを採用できません: {error:#}");
            }
        }
    }

    pub(in crate::app) fn discard_auto_draft(&mut self) {
        if self.auto_draft.is_some() {
            if self.playing {
                self.stop_playback();
                self.request_preview();
            }
            self.auto_draft = None;
            self.notice = "下書きを破棄しました".into();
        }
    }

    pub(in crate::app) fn toggle_auto_draft_cluster(&mut self, cluster_key: String) {
        let Some(state) = self.auto_draft.as_ref() else {
            return;
        };
        let mut excluded = state.excluded_cluster_keys.clone();
        if !excluded.remove(&cluster_key) {
            excluded.insert(cluster_key);
        }
        self.rebuild_auto_draft_with_mods(
            excluded,
            state.force_event_keys.clone(),
            state.style_overrides_snapshot(),
            state.hero_overrides.clone(),
        );
    }

    pub(in crate::app) fn force_auto_draft_event(&mut self, event_key: String) {
        let Some(state) = self.auto_draft.as_ref() else {
            return;
        };
        let mut forced = state.force_event_keys.clone();
        forced.insert(event_key);
        self.rebuild_auto_draft_with_mods(
            state.excluded_cluster_keys.clone(),
            forced,
            state.style_overrides_snapshot(),
            state.hero_overrides.clone(),
        );
    }

    pub(in crate::app) fn cycle_auto_draft_style(&mut self, cluster_key: String) {
        let Some(state) = self.auto_draft.as_ref() else {
            return;
        };
        let ids = self
            .style_library
            .styles
            .iter()
            .map(|style| style.id.clone())
            .collect::<Vec<_>>();
        if ids.is_empty() {
            return;
        }
        let current = state.cluster_style(&cluster_key);
        let next = current
            .as_deref()
            .and_then(|current| ids.iter().position(|id| id == current))
            .map(|index| ids[(index + 1) % ids.len()].clone())
            .unwrap_or_else(|| ids[0].clone());
        let overrides = state.style_overrides_with(cluster_key, next);
        self.rebuild_auto_draft_with_mods(
            state.excluded_cluster_keys.clone(),
            state.force_event_keys.clone(),
            overrides,
            state.hero_overrides.clone(),
        );
    }

    pub(in crate::app) fn cycle_auto_draft_hero(&mut self, cluster_key: String) {
        let Some(state) = self.auto_draft.as_ref() else {
            return;
        };
        let events = state.cluster_hero_choices(&cluster_key);
        if events.len() < 2 {
            return;
        }
        let current = state.cluster_hero(&cluster_key);
        let next = current
            .as_deref()
            .and_then(|current| events.iter().position(|key| key == current))
            .map(|index| events[(index + 1) % events.len()].clone())
            .unwrap_or_else(|| events[0].clone());
        let mut overrides = state.hero_overrides.clone();
        overrides.insert(cluster_key, next);
        self.rebuild_auto_draft_with_mods(
            state.excluded_cluster_keys.clone(),
            state.force_event_keys.clone(),
            state.style_overrides_snapshot(),
            overrides,
        );
    }
}
