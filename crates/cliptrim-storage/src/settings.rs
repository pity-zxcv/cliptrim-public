//! 端末内の小さな設定（`%LOCALAPPDATA%\ClipTrim\settings.json`）
//! （C# `AppSettingsStore`）。失敗しても例外にしない。
//!
//! 保存は atomic_json（一時ファイル → flush → 置換）で行う。
//! 保存の失敗は例外にせず `log` フックへ流す。既定の保存先に戻るだけでアプリの動作は続く。
//!
//! Rust 側で新しく `PreviewVolume` / `PreviewMuted`（既定 0.8 / false）を足した。
//! キーが無い古い設定は既定値で読める。

use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::atomic_json;
use crate::paths::ClipTrimPaths;

/// 自動化レベルの上限の値域（C# `AutomationLevel.Collecting` 〜 `Queue`）。
pub const AUTOMATION_LEVEL_MIN: i32 = 0;
pub const AUTOMATION_LEVEL_MAX: i32 = 3;
/// 既定の上限（`AutomationLevel.Queue`）。
pub const AUTOMATION_LEVEL_DEFAULT: i32 = 3;

/// 自動化レベルのしきい値の設定（C# `AutomationThresholds`、計画書 §5.7）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AutomationThresholds {
    /// レベル 1 に必要な学習例の数。
    pub suggest_examples: i32,
    /// レベル 1 に必要なクリップ再現率。
    pub suggest_recall: f64,
    /// レベル 2 に必要な学習例の数。
    pub draft_examples: i32,
    /// レベル 2 に必要なクリップ再現率。
    pub draft_recall: f64,
    /// レベル 2 に必要な境界誤差の中央値の上限。
    pub draft_maximum_boundary_error: f64,
    /// レベル 2 に必要な直近の却下率の上限。
    pub draft_maximum_rejection_rate: f64,
    /// レベル 3 に必要な学習例の数。
    pub queue_examples: i32,
    /// レベル 3 に必要な直近の無修正率の下限。
    pub queue_minimum_unchanged_rate: f64,
    /// レベル 3 に必要な直近の手動追加の上限。
    pub queue_maximum_manual_added: i32,
}

impl Default for AutomationThresholds {
    /// 計画書 §5.7 の表の既定値。
    fn default() -> Self {
        Self {
            suggest_examples: 5,
            suggest_recall: 0.60,
            draft_examples: 15,
            draft_recall: 0.85,
            draft_maximum_boundary_error: 1.0,
            draft_maximum_rejection_rate: 0.2,
            queue_examples: 30,
            queue_minimum_unchanged_rate: 0.6,
            queue_maximum_manual_added: 1,
        }
    }
}

impl AutomationThresholds {
    /// 範囲外・非有限の値はその項目だけ既定へ戻す（C# `Normalized`）。
    pub fn normalized(&self) -> Self {
        let d = Self::default();
        Self {
            suggest_examples: at_least_one(self.suggest_examples, d.suggest_examples),
            suggest_recall: ratio(self.suggest_recall, d.suggest_recall),
            draft_examples: at_least_one(self.draft_examples, d.draft_examples),
            draft_recall: ratio(self.draft_recall, d.draft_recall),
            draft_maximum_boundary_error: not_negative(
                self.draft_maximum_boundary_error,
                d.draft_maximum_boundary_error,
            ),
            draft_maximum_rejection_rate: ratio(
                self.draft_maximum_rejection_rate,
                d.draft_maximum_rejection_rate,
            ),
            queue_examples: at_least_one(self.queue_examples, d.queue_examples),
            queue_minimum_unchanged_rate: ratio(
                self.queue_minimum_unchanged_rate,
                d.queue_minimum_unchanged_rate,
            ),
            queue_maximum_manual_added: not_negative_int(
                self.queue_maximum_manual_added,
                d.queue_maximum_manual_added,
            ),
        }
    }
}

fn at_least_one(value: i32, fallback: i32) -> i32 {
    if value >= 1 { value } else { fallback }
}
fn not_negative_int(value: i32, fallback: i32) -> i32 {
    if value >= 0 { value } else { fallback }
}
fn not_negative(value: f64, fallback: f64) -> f64 {
    if value.is_finite() && value >= 0.0 {
        value
    } else {
        fallback
    }
}
fn ratio(value: f64, fallback: f64) -> f64 {
    if value.is_finite() && (0.0..=1.0).contains(&value) {
        value
    } else {
        fallback
    }
}

/// しきい値の保存形式（C# `AutomationThresholdsFile`）。未設定の項目は null。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct AutomationThresholdsFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    suggest_examples: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    suggest_recall: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    draft_examples: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    draft_recall: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    draft_maximum_boundary_error: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    draft_maximum_rejection_rate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    queue_examples: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    queue_minimum_unchanged_rate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    queue_maximum_manual_added: Option<i32>,
}

impl AutomationThresholdsFile {
    fn from_thresholds(t: &AutomationThresholds) -> Self {
        Self {
            suggest_examples: Some(t.suggest_examples),
            suggest_recall: Some(t.suggest_recall),
            draft_examples: Some(t.draft_examples),
            draft_recall: Some(t.draft_recall),
            draft_maximum_boundary_error: Some(t.draft_maximum_boundary_error),
            draft_maximum_rejection_rate: Some(t.draft_maximum_rejection_rate),
            queue_examples: Some(t.queue_examples),
            queue_minimum_unchanged_rate: Some(t.queue_minimum_unchanged_rate),
            queue_maximum_manual_added: Some(t.queue_maximum_manual_added),
        }
    }

    /// 未設定の項目を既定値で埋めてしきい値にする（C# `ToThresholds`）。
    fn to_thresholds(&self) -> AutomationThresholds {
        let d = AutomationThresholds::default();
        AutomationThresholds {
            suggest_examples: self.suggest_examples.unwrap_or(d.suggest_examples),
            suggest_recall: self.suggest_recall.unwrap_or(d.suggest_recall),
            draft_examples: self.draft_examples.unwrap_or(d.draft_examples),
            draft_recall: self.draft_recall.unwrap_or(d.draft_recall),
            draft_maximum_boundary_error: self
                .draft_maximum_boundary_error
                .unwrap_or(d.draft_maximum_boundary_error),
            draft_maximum_rejection_rate: self
                .draft_maximum_rejection_rate
                .unwrap_or(d.draft_maximum_rejection_rate),
            queue_examples: self.queue_examples.unwrap_or(d.queue_examples),
            queue_minimum_unchanged_rate: self
                .queue_minimum_unchanged_rate
                .unwrap_or(d.queue_minimum_unchanged_rate),
            queue_maximum_manual_added: self
                .queue_maximum_manual_added
                .unwrap_or(d.queue_maximum_manual_added),
        }
        .normalized()
    }
}

/// 設定ファイルの形（C# `AppSettingsFile`。PascalCase）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct AppSettingsFile {
    schema_version: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_output_directory: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    keep_last_seconds: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    level_one_notice_shown: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    automation_level_cap: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    automation_thresholds: Option<AutomationThresholdsFile>,
    /// プレビュー音量 0.0〜1.0（Rust 版で追加。古いファイルは既定値で読む）。
    #[serde(
        default,
        alias = "previewVolume",
        skip_serializing_if = "Option::is_none"
    )]
    preview_volume: Option<f64>,
    /// プレビューのミュート（Rust 版で追加）。
    #[serde(
        default,
        alias = "previewMuted",
        skip_serializing_if = "Option::is_none"
    )]
    preview_muted: Option<bool>,
    /// 最後に開いたリプレイのフォルダー（Rust 版で追加。次回の起動はここから始める）。
    #[serde(
        default,
        alias = "lastRecordingsDirectory",
        skip_serializing_if = "Option::is_none"
    )]
    last_recordings_directory: Option<String>,
}

/// 保存の失敗を伝える先の型（ホストがログへ差し込む。C# `Log` プロパティ相当）。
pub type LogSink = Arc<dyn Fn(&str) + Send + Sync>;

/// `settings.json` の保存先（C# `AppSettingsStore`）。失敗は例外にしない。
pub struct AppSettingsStore {
    paths: ClipTrimPaths,
    gate: Mutex<AppSettingsFile>,
    log: Mutex<Option<LogSink>>,
}

/// プレビュー音量の既定（C# 側の再生の既定に合わせて 0.8）。
pub const DEFAULT_PREVIEW_VOLUME: f64 = 0.8;

impl AppSettingsStore {
    pub fn new(paths: ClipTrimPaths) -> Self {
        let file = Self::load_file(&paths);
        Self {
            paths,
            gate: Mutex::new(file),
            log: Mutex::new(None),
        }
    }

    /// 保存の失敗を伝える先（C# `Log`）。
    pub fn set_log(&self, log: Option<LogSink>) {
        *self.log.lock().unwrap() = log;
    }

    pub fn settings_path(paths: &ClipTrimPaths) -> PathBuf {
        paths.base_directory().join("settings.json")
    }

    /// 最後に使った保存先。未設定・空白なら None。
    pub fn last_output_directory(&self) -> Option<String> {
        let file = self.gate.lock().unwrap();
        file.last_output_directory
            .as_deref()
            .filter(|d| !d.trim().is_empty())
            .map(|d| d.to_string())
    }

    pub fn set_last_output_directory(&self, directory: Option<&str>) {
        let mut file = self.gate.lock().unwrap();
        file.last_output_directory = directory
            .filter(|d| !d.trim().is_empty())
            .map(|d| d.to_string());
    }

    /// 「末尾から N 秒を残す」の N（秒）。未設定・範囲外は 30。
    pub fn keep_last_seconds(&self) -> i32 {
        let file = self.gate.lock().unwrap();
        match file.keep_last_seconds {
            Some(v) if (1..=3600).contains(&v) => v,
            _ => 30,
        }
    }

    pub fn set_keep_last_seconds(&self, seconds: i32) {
        let mut file = self.gate.lock().unwrap();
        file.keep_last_seconds = Some(seconds.clamp(1, 3600));
    }

    /// レベル 1（提案）到達の案内を出し終えたか。未設定は false。
    pub fn level_one_notice_shown(&self) -> bool {
        self.gate
            .lock()
            .unwrap()
            .level_one_notice_shown
            .unwrap_or(false)
    }

    pub fn set_level_one_notice_shown(&self, shown: bool) {
        self.gate.lock().unwrap().level_one_notice_shown = Some(shown);
    }

    /// 自動化レベルの上限（0 収集中 〜 3 連続確認）。範囲外・未設定は Queue(3)。
    pub fn automation_level_cap(&self) -> i32 {
        normalize_cap(self.gate.lock().unwrap().automation_level_cap)
    }

    pub fn set_automation_level_cap(&self, cap: i32) {
        let mut file = self.gate.lock().unwrap();
        file.automation_level_cap = Some(normalize_cap(Some(cap)));
    }

    /// `IAutomationLevelStore.Cap` と同じ値。
    pub fn cap(&self) -> i32 {
        self.automation_level_cap()
    }

    pub fn set_cap(&self, cap: i32) {
        self.set_automation_level_cap(cap);
    }

    /// 自動化レベルのしきい値の設定（未設定なら計画書 §5.7 の表の既定値）。
    pub fn automation_thresholds(&self) -> AutomationThresholds {
        self.gate
            .lock()
            .unwrap()
            .automation_thresholds
            .as_ref()
            .map(AutomationThresholdsFile::to_thresholds)
            .unwrap_or_default()
    }

    /// しきい値を設定する。None で既定に戻す。
    pub fn set_automation_thresholds(&self, thresholds: Option<&AutomationThresholds>) {
        let mut file = self.gate.lock().unwrap();
        file.automation_thresholds = thresholds.map(AutomationThresholdsFile::from_thresholds);
    }

    /// プレビュー音量 0.0〜1.0（Rust 版で追加。未設定・範囲外は 0.8）。
    pub fn preview_volume(&self) -> f64 {
        match self.gate.lock().unwrap().preview_volume {
            Some(v) if v.is_finite() && (0.0..=1.0).contains(&v) => v,
            _ => DEFAULT_PREVIEW_VOLUME,
        }
    }

    pub fn set_preview_volume(&self, volume: f64) {
        let mut file = self.gate.lock().unwrap();
        file.preview_volume = Some(if volume.is_finite() {
            volume.clamp(0.0, 1.0)
        } else {
            DEFAULT_PREVIEW_VOLUME
        });
    }

    /// 保存したプレビュー音量そのもの（未設定・範囲外は None）。画面が自分の既定値を
    /// 使い分けるための口（ui-spec v4 §4 の既定は 40%）。
    pub fn preview_volume_setting(&self) -> Option<f64> {
        self.gate
            .lock()
            .unwrap()
            .preview_volume
            .filter(|v| v.is_finite() && (0.0..=1.0).contains(v))
    }

    /// 最後に開いたリプレイのフォルダー（Rust 版で追加。未設定・空白なら None）。
    pub fn last_recordings_directory(&self) -> Option<String> {
        self.gate
            .lock()
            .unwrap()
            .last_recordings_directory
            .as_deref()
            .filter(|d| !d.trim().is_empty())
            .map(|d| d.to_string())
    }

    pub fn set_last_recordings_directory(&self, directory: Option<&str>) {
        self.gate.lock().unwrap().last_recordings_directory = directory
            .filter(|d| !d.trim().is_empty())
            .map(|d| d.to_string());
    }

    /// プレビューのミュート（Rust 版で追加。未設定は false）。
    pub fn preview_muted(&self) -> bool {
        self.gate.lock().unwrap().preview_muted.unwrap_or(false)
    }

    pub fn set_preview_muted(&self, muted: bool) {
        self.gate.lock().unwrap().preview_muted = Some(muted);
    }

    /// 設定を書く。失敗は例外にせず log へ流す（C# `SaveAsync`）。
    pub fn save(&self) {
        let mut snapshot = self.gate.lock().unwrap().clone();
        snapshot.schema_version = 1;
        let path = Self::settings_path(&self.paths);
        if let Err(e) = atomic_json::write(&path, &snapshot) {
            let log = self.log.lock().unwrap().clone();
            if let Some(log) = log {
                log(&format!(
                    "settings: 保存できませんでした ({}): {}: {}",
                    path.file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    io_kind_name(&e),
                    e
                ));
            }
        }
    }

    /// 設定を読む。壊れた設定は既定値で開き直す（消さずに上書きで回復させる）。
    fn load_file(paths: &ClipTrimPaths) -> AppSettingsFile {
        let path = Self::settings_path(paths);
        if !path.exists() {
            return AppSettingsFile::default();
        }
        match fs::read_to_string(&path) {
            // C# の File.ReadAllText 相当: UTF-8 BOM 付きでも読む（書き込みは BOM なし）。
            Ok(json) => serde_json::from_str::<AppSettingsFile>(
                cliptrim_core::serde_util::strip_utf8_bom(&json),
            )
            .unwrap_or_default(),
            Err(_) => AppSettingsFile::default(),
        }
    }
}

fn normalize_cap(value: Option<i32>) -> i32 {
    match value {
        Some(v) if (AUTOMATION_LEVEL_MIN..=AUTOMATION_LEVEL_MAX).contains(&v) => v,
        _ => AUTOMATION_LEVEL_DEFAULT,
    }
}

fn io_kind_name(_e: &io::Error) -> &'static str {
    "IOException"
}
