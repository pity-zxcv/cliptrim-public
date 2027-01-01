use super::*;

impl EditorModel {
    pub fn add_impact(&mut self, clip_index: usize, at: f64) -> Option<usize> {
        self.record_undo();
        self.add_impact_no_record(clip_index, at)
    }

    pub fn add_impact_no_record(&mut self, clip_index: usize, at: f64) -> Option<usize> {
        let clip = self.video_clips_mut().get_mut(clip_index)?;
        let duration = Self::clip_output_duration(clip);
        let effect = Effect::Impact {
            at: rational(at.clamp(0.0, duration)),
            punch: 0.9,
            punch_kind: PunchKind::Impact,
            shake: 0.7,
            shake_params: Some(ShakeParams::default()),
            flash: 0.5,
            intensity: 0.85,
            radial_blur: 0.0,
            chromatic_aberration: 0.0,
        };
        let pos = clip
            .effects
            .partition_point(|effect| effect_time(effect) < at);
        clip.effects.insert(pos, effect);
        self.after_edit_restore();
        Some(pos)
    }

    pub fn delete_impact(&mut self, clip_index: usize, effect_index: usize) -> bool {
        let Some(clip) = self.video_clips().get(clip_index) else {
            return false;
        };
        if effect_index >= clip.effects.len() {
            return false;
        }
        self.record_undo();
        self.video_clips_mut()[clip_index]
            .effects
            .remove(effect_index);
        self.after_edit_restore();
        true
    }

    pub fn move_impact(&mut self, clip_index: usize, effect_index: usize, at: f64) -> bool {
        let Some(clip) = self.video_clips().get(clip_index) else {
            return false;
        };
        if effect_index >= clip.effects.len() {
            return false;
        }
        let duration = Self::clip_output_duration(clip);
        self.record_undo();
        let clip = &mut self.video_clips_mut()[clip_index];
        let Effect::Impact { at: effect_at, .. } = &mut clip.effects[effect_index];
        *effect_at = rational(at.clamp(0.0, duration));
        self.after_edit_restore();
        true
    }

    pub fn set_impact_values(
        &mut self,
        clip_index: usize,
        effect_index: usize,
        punch: f64,
        shake: f64,
        flash: f64,
        intensity: f64,
    ) -> bool {
        let Some(clip) = self.video_clips().get(clip_index) else {
            return false;
        };
        if effect_index >= clip.effects.len() {
            return false;
        }
        self.record_undo();
        let clip = &mut self.video_clips_mut()[clip_index];
        let Effect::Impact {
            punch: effect_punch,
            shake: effect_shake,
            shake_params,
            flash: effect_flash,
            intensity: effect_intensity,
            ..
        } = &mut clip.effects[effect_index];
        *effect_punch = punch.clamp(0.0, 4.0);
        *effect_shake = shake.clamp(0.0, 4.0);
        if *effect_shake > 0.0 && shake_params.is_none() {
            *shake_params = Some(ShakeParams::default());
        }
        *effect_flash = flash.clamp(0.0, 4.0);
        *effect_intensity = intensity.clamp(0.0, 1.0);
        self.after_edit_restore();
        true
    }

    pub fn set_impact_punch_kind(
        &mut self,
        clip_index: usize,
        effect_index: usize,
        kind: PunchKind,
    ) -> bool {
        if kind == PunchKind::TrackPunch {
            return false;
        }
        let Some(clip) = self.video_clips().get(clip_index) else {
            return false;
        };
        if effect_index >= clip.effects.len() {
            return false;
        }
        self.record_undo();
        let clip = &mut self.video_clips_mut()[clip_index];
        let Effect::Impact { punch_kind, .. } = &mut clip.effects[effect_index];
        *punch_kind = kind;
        self.after_edit_restore();
        true
    }

    pub fn effect_density_per_10s(&self) -> f64 {
        let count: usize = self
            .video_clips()
            .iter()
            .map(|clip| clip.effects.len())
            .sum();
        count as f64 / self.timeline_duration().max(0.001) * 10.0
    }

    pub fn lut(&self, target: LutTarget) -> Option<&Lut> {
        match target {
            LutTarget::Clip(index) => self.video_clips().get(index)?.lut.as_ref(),
            LutTarget::Project => self.edit.project.lut.as_ref(),
        }
    }

    fn lut_slot(&mut self, target: LutTarget) -> Option<&mut Option<Lut>> {
        match target {
            LutTarget::Clip(index) => self
                .video_clips_mut()
                .get_mut(index)
                .map(|clip| &mut clip.lut),
            LutTarget::Project => Some(&mut self.edit.project.lut),
        }
    }

    pub fn set_lut_path(&mut self, target: LutTarget, path: &str) -> bool {
        if path.trim().is_empty() {
            return false;
        }
        let valid_target = match target {
            LutTarget::Clip(index) => index < self.video_clips().len(),
            LutTarget::Project => true,
        };
        if !valid_target {
            return false;
        }
        self.record_undo();
        let intensity = self.lut(target).map(|lut| lut.intensity).unwrap_or(0.6);
        let Some(slot) = self.lut_slot(target) else {
            return false;
        };
        *slot = Some(Lut {
            path: hl_editlist::normalize_editlist_path_text(path),
            intensity,
        });
        self.after_edit_restore();
        true
    }

    pub fn clear_lut(&mut self, target: LutTarget) -> bool {
        if self.lut(target).is_none() {
            return false;
        }
        self.record_undo();
        let Some(slot) = self.lut_slot(target) else {
            return false;
        };
        *slot = None;
        self.after_edit_restore();
        true
    }

    pub fn set_lut_intensity(&mut self, target: LutTarget, intensity: f64) -> bool {
        if self.lut(target).is_none() {
            return false;
        }
        self.record_undo();
        self.set_lut_intensity_no_record(target, intensity)
    }

    pub fn set_lut_intensity_no_record(&mut self, target: LutTarget, intensity: f64) -> bool {
        let Some(slot) = self.lut_slot(target) else {
            return false;
        };
        let Some(lut) = slot.as_mut() else {
            return false;
        };
        lut.intensity = intensity.clamp(0.0, 1.0);
        self.after_edit_restore();
        true
    }

    pub fn effect_density_report(&self) -> hl_editlist::EffectDensity {
        effect_density(&self.edit)
    }

    pub fn set_encoder_quality(&mut self, quality: EncoderQuality) {
        if self.edit.project.output.encoder_quality == quality {
            return;
        }
        self.record_undo();
        self.edit.project.output.encoder_quality = quality;
        self.mark_dirty();
    }

    pub fn apply_style_no_record(
        &mut self,
        style: &HighlightStyle,
        target: StyleTarget,
    ) -> Result<StyleApplication> {
        let mut edit = self.edit.clone();
        let application =
            apply_style_to_editlist(&mut edit, style, target).map_err(|e| anyhow!("{e}"))?;
        let report = validate_editlist_for_editing(&edit);
        if !report.errors.is_empty() {
            bail!("スタイル適用後の EditList が不正です");
        }
        self.edit = edit;
        self.selected_clip = Some(application.clip_index);
        self.mark_dirty();
        Ok(application)
    }

    pub fn apply_style(
        &mut self,
        style: &HighlightStyle,
        target: StyleTarget,
    ) -> Result<StyleApplication> {
        let before = self.edit.clone();
        match self.apply_style_no_record(style, target) {
            Ok(application) => {
                self.undo.push(before);
                self.redo.clear();
                Ok(application)
            }
            Err(error) => Err(error),
        }
    }

    pub fn apply_style_to_clip(
        &mut self,
        style: &HighlightStyle,
        clip_index: usize,
        anchor_source_time: f64,
        grade: KillGrade,
    ) -> Result<StyleApplication> {
        let clip_id = self
            .video_clips()
            .get(clip_index)
            .map(|clip| clip.id.clone())
            .ok_or_else(|| anyhow!("clip index out of range"))?;
        self.apply_style(
            style,
            StyleTarget::Clip {
                clip_id,
                anchor_source_time,
                grade,
            },
        )
    }
}
