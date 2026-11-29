//! 手動確認で得られた正解候補ラベルの蓄積・昇格・shadow model 用書き出し。
//! 検出ロジックには入らず、保存失敗は呼び出し側で編集を止めない fail-open 前提にする。

use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::eval::KillfeedLabel;
use crate::{KillfeedLabelDocument, RgbFrame, TimedRgbFrame};

pub const LABEL_CANDIDATE_SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaIdentity {
    pub path: String,
    pub file_size: u64,
    pub modified_unix_ms: u128,
}

impl MediaIdentity {
    pub fn from_path(path: &Path) -> Result<Self> {
        let metadata = std::fs::metadata(path)
            .with_context(|| format!("media metadata unavailable: {}", path.display()))?;
        let modified = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_millis())
            .unwrap_or(0);
        Ok(Self {
            path: normalized_path_text(path),
            file_size: metadata.len(),
            modified_unix_ms: modified,
        })
    }

    /// パス+サイズ+更新時刻だけから作る安定キー。解析オプションは含めない。
    pub fn stable_key(&self) -> String {
        fnv1a64(format!(
            "{}|{}|{}",
            self.path.to_ascii_lowercase(),
            self.file_size,
            self.modified_unix_ms
        ))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum KillLabelAction {
    Confirmed,
    Rejected,
    Manual,
    Corrected,
}

impl KillLabelAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Confirmed => "confirmed",
            Self::Rejected => "rejected",
            Self::Manual => "manual",
            Self::Corrected => "corrected",
        }
    }
}

/// fixture の events[] に近い形に、採否の由来と時刻修正だけを足す。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KillLabelCandidate {
    pub time: f64,
    pub kind: String,
    pub action: KillLabelAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_time: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_kind: Option<String>,
    #[serde(default)]
    pub confidence: f64,
    #[serde(default)]
    pub manual: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub certainty: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KillLabelCandidateDocument {
    pub schema_version: u32,
    pub media_file: String,
    pub media_root: String,
    pub identity: MediaIdentity,
    #[serde(default)]
    pub events: Vec<KillLabelCandidate>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LabelCandidateCounts {
    pub files: usize,
    pub events: usize,
    pub confirmed: usize,
    pub rejected: usize,
    pub manual: usize,
    pub corrected: usize,
}

pub fn normalized_path_text(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "/")
        .trim_start_matches("//?/")
        .to_string()
}

fn fnv1a64(text: String) -> String {
    let mut hash = 0xcbf29ce484222325_u64;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

pub fn label_candidate_root(cache_root: &Path) -> PathBuf {
    cache_root.join("label-candidates")
}

pub fn label_candidate_path(cache_root: &Path, identity: &MediaIdentity) -> PathBuf {
    label_candidate_root(cache_root).join(format!("{}.labels.json", identity.stable_key()))
}

pub fn load_label_candidates(path: &Path) -> Result<KillLabelCandidateDocument> {
    serde_json::from_str(
        &std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?,
    )
    .with_context(|| format!("parse {}", path.display()))
}

fn atomic_write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    std::fs::write(&tmp, serde_json::to_string_pretty(value)?)?;
    #[cfg(windows)]
    {
        if path.exists() {
            std::fs::remove_file(path)?;
        }
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

pub fn load_or_create_label_document(
    cache_root: &Path,
    media_path: &Path,
) -> Result<(PathBuf, KillLabelCandidateDocument)> {
    let identity = MediaIdentity::from_path(media_path)?;
    let path = label_candidate_path(cache_root, &identity);
    if path.exists() {
        let document = load_label_candidates(&path)?;
        return Ok((path, document));
    }
    let file_name = media_path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| media_path.to_string_lossy().into_owned());
    let root = media_path
        .parent()
        .map(normalized_path_text)
        .unwrap_or_default();
    Ok((
        path,
        KillLabelCandidateDocument {
            schema_version: LABEL_CANDIDATE_SCHEMA_VERSION,
            media_file: file_name,
            media_root: root,
            identity,
            events: Vec::new(),
        },
    ))
}

/// 1 件の確認操作を正解候補へ追記する。同じ action/source/time/kind は上書きして
/// 繰り返し操作で件数が増殖しないようにする。
pub fn record_kill_label(
    cache_root: &Path,
    media_path: &Path,
    mut event: KillLabelCandidate,
) -> Result<PathBuf> {
    if !event.time.is_finite() || event.time < 0.0 {
        bail!("label event time must be finite and non-negative");
    }
    let (path, mut document) = load_or_create_label_document(cache_root, media_path)?;
    event.certainty = match event.action {
        KillLabelAction::Rejected => "negative".into(),
        _ if event.certainty.is_empty() => "reviewed".into(),
        _ => event.certainty,
    };
    if let Some(existing) = document.events.iter_mut().find(|existing| {
        let same_moment = if event.action == KillLabelAction::Corrected {
            // 連続した ±1f 修正は同じ候補への修正として最新だけを残す。
            true
        } else {
            (existing.time - event.time).abs() <= 0.02
        };
        existing.action == event.action
            && existing.kind == event.kind
            && same_moment
            && existing.source_time == event.source_time
            && existing.source_kind == event.source_kind
    }) {
        *existing = event;
    } else {
        document.events.push(event);
        document.events.sort_by(|a, b| a.time.total_cmp(&b.time));
    }
    atomic_write_json(&path, &document)?;
    Ok(path)
}

pub fn count_label_candidates(cache_root: &Path) -> LabelCandidateCounts {
    let root = label_candidate_root(cache_root);
    let mut counts = LabelCandidateCounts::default();
    let Ok(entries) = std::fs::read_dir(root) else {
        return counts;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|value| value.to_str()) != Some("json") {
            continue;
        }
        let Ok(document) = load_label_candidates(&path) else {
            continue;
        };
        counts.files += 1;
        counts.events += document.events.len();
        counts.confirmed += document
            .events
            .iter()
            .filter(|event| event.action == KillLabelAction::Confirmed)
            .count();
        counts.rejected += document
            .events
            .iter()
            .filter(|event| event.action == KillLabelAction::Rejected)
            .count();
        counts.manual += document
            .events
            .iter()
            .filter(|event| event.action == KillLabelAction::Manual)
            .count();
        counts.corrected += document
            .events
            .iter()
            .filter(|event| event.action == KillLabelAction::Corrected)
            .count();
    }
    counts
}

/// 人が確認して昇格する評価 fixture。却下は評価の正解行ではないので除くが、
/// corrected/manual は正解時刻で入れる。
pub fn promote_label_candidates(
    candidate_path: &Path,
    output_path: &Path,
    confirmed_by: &str,
) -> Result<KillfeedLabelDocument> {
    let candidates = load_label_candidates(candidate_path)?;
    let events = candidates
        .events
        .iter()
        .filter(|event| event.action != KillLabelAction::Rejected)
        .map(|event| KillfeedLabel {
            time: event.time,
            kind: event.kind.clone(),
            certainty: event.certainty.clone(),
            note: format!("promoted:{} by {}", event.action.as_str(), confirmed_by),
        })
        .collect();
    let document = KillfeedLabelDocument {
        schema_version: 1,
        media_file: candidates.media_file,
        media_root: candidates.media_root,
        events,
    };
    atomic_write_json(output_path, &document)?;
    Ok(document)
}

pub fn crop_normalized(frame: &RgbFrame, x: f64, y: f64, width: f64, height: f64) -> RgbFrame {
    let left = ((frame.width as f64) * x)
        .floor()
        .clamp(0.0, frame.width as f64 - 1.0) as usize;
    let top = ((frame.height as f64) * y)
        .floor()
        .clamp(0.0, frame.height as f64 - 1.0) as usize;
    let right = ((frame.width as f64) * (x + width))
        .ceil()
        .clamp((left + 1) as f64, frame.width as f64) as usize;
    let bottom = ((frame.height as f64) * (y + height))
        .ceil()
        .clamp((top + 1) as f64, frame.height as f64) as usize;
    let out_width = right - left;
    let out_height = bottom - top;
    let mut rgb = Vec::with_capacity(out_width * out_height * 3);
    for row in top..bottom {
        let start = (row * frame.width as usize + left) * 3;
        rgb.extend_from_slice(&frame.rgb[start..start + out_width * 3]);
    }
    RgbFrame {
        width: out_width as u32,
        height: out_height as u32,
        rgb,
    }
}

pub fn nearest_frame(frames: &[TimedRgbFrame], time: f64) -> Option<&TimedRgbFrame> {
    frames
        .iter()
        .min_by(|a, b| (a.time - time).abs().total_cmp(&(b.time - time).abs()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_key_uses_path_size_and_mtime_not_analysis_options() {
        let identity = MediaIdentity {
            path: "D:/obs/a.mp4".into(),
            file_size: 42,
            modified_unix_ms: 99,
        };
        assert_eq!(identity.stable_key(), identity.stable_key());
        let changed = MediaIdentity {
            file_size: 43,
            ..identity.clone()
        };
        assert_ne!(identity.stable_key(), changed.stable_key());
    }

    #[test]
    fn crop_extracts_normalized_region() {
        let frame = RgbFrame {
            width: 4,
            height: 4,
            rgb: (0..48).collect(),
        };
        let crop = crop_normalized(&frame, 0.5, 0.5, 0.5, 0.5);
        assert_eq!((crop.width, crop.height), (2, 2));
        assert_eq!(&crop.rgb[..3], &[30, 31, 32]);
    }

    #[test]
    fn promotion_writes_fixture_shaped_positive_truth() {
        let root = std::env::temp_dir().join(format!("hl-promote-{}", std::process::id()));
        let media = root.join("a.mp4");
        let candidate = root.join("candidate.labels.json");
        let output = root.join("promoted.killfeed-labels.json");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(&media, b"abc").unwrap();
        let base = KillLabelCandidate {
            time: 2.0,
            kind: "ownKill".into(),
            action: KillLabelAction::Confirmed,
            source_time: Some(2.0),
            source_kind: Some("ownKillCandidate".into()),
            confidence: 1.0,
            manual: false,
            certainty: String::new(),
            note: String::new(),
        };
        let candidate_path = record_kill_label(&root, &media, base).unwrap();
        std::fs::copy(&candidate_path, &candidate).unwrap();
        let promoted = promote_label_candidates(&candidate, &output, "tester").unwrap();
        assert_eq!(promoted.schema_version, 1);
        assert_eq!(promoted.events.len(), 1);
        assert_eq!(promoted.events[0].time, 2.0);
        assert_eq!(promoted.events[0].kind, "ownKill");
        assert!(promoted.events[0].note.contains("tester"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn repeated_review_action_replaces_itself() {
        let root = std::env::temp_dir().join(format!("hl-labels-{}", std::process::id()));
        let media = root.join("a.mp4");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(&media, b"abc").unwrap();
        let event = KillLabelCandidate {
            time: 2.0,
            kind: "ownKill".into(),
            action: KillLabelAction::Confirmed,
            source_time: None,
            source_kind: None,
            confidence: 1.0,
            manual: false,
            certainty: String::new(),
            note: String::new(),
        };
        record_kill_label(&root, &media, event.clone()).unwrap();
        record_kill_label(&root, &media, event).unwrap();
        let counts = count_label_candidates(&root);
        assert_eq!(counts.events, 1);
        assert_eq!(counts.confirmed, 1);
        let _ = std::fs::remove_dir_all(&root);
    }
}
