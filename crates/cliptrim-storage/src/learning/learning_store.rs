//! 学習例（`learning/examples/{sourceSha256}.json`）の保存と読み込み、
//! および記録対象外の録画（`learning/exclusions.json`）（C# `LearningExampleStore`）。
//!
//! 1 録画 1 ファイル。読めないファイルは消さずに「無いもの」として扱う（fail-open）。
//!
//! exclusions.json は C# 版と同じ `{ "SchemaVersion": 1, "Sources": [...] }` を保ち、
//! 区別したい除外理由は任意項目 `Reasons`（{ キー: "Manual" | "MultipleRanges" }）に書く。
//! C# 版は未知プロパティを無視して読むので、Rust が書いたファイルも C# で読める。

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::atomic_json;
use crate::dotnet_time::{self, DateTimeOffset};
use crate::learning_domain::{
    ExclusionReason, LearningCommit, LearningExample, LearningOutcome, LearningOutcomeResult,
    LearningRange, LearningSuggestion,
};
use crate::learning_metrics_store::LearningMetricsStore;
use crate::paths::ClipTrimPaths;

const CURRENT_SCHEMA_VERSION: i32 = LearningExample::SCHEMA_VERSION;

/// 学習例のキーとして使える SHA-256（16 進 64 文字）（C# `IsUsableKey`）。
pub fn is_usable_key(sha256: Option<&str>) -> bool {
    matches!(sha256, Some(s) if !s.trim().is_empty() && s.len() == 64 && s.chars().all(|c| c.is_ascii_hexdigit()))
}

/// 学習例の保存先（C# `LearningExampleStore`）。
pub struct LearningExampleStore {
    paths: ClipTrimPaths,
    gate: Mutex<()>,
}

impl LearningExampleStore {
    pub fn new(paths: ClipTrimPaths) -> io::Result<Self> {
        fs::create_dir_all(paths.examples_directory())?;
        Ok(Self {
            paths,
            gate: Mutex::new(()),
        })
    }

    pub fn paths(&self) -> &ClipTrimPaths {
        &self.paths
    }

    /// 学習例のファイルパス。SHA が空（未確定）のときは None。
    pub fn get_path(&self, source_sha256: &str) -> Option<PathBuf> {
        if !is_usable_key(Some(source_sha256)) {
            return None;
        }
        Some(
            self.paths
                .examples_directory()
                .join(format!("{}.json", source_sha256.to_lowercase())),
        )
    }

    pub fn try_load(&self, source_sha256: &str) -> Option<LearningExample> {
        let path = self.get_path(source_sha256)?;
        if !path.exists() {
            return None;
        }
        let _lock = self.gate.lock().unwrap();
        Self::try_read_example(&path)
    }

    /// すべての学習例。読めないファイルは飛ばす（削除はしない）。
    pub fn load_all(&self) -> Vec<LearningExample> {
        let mut examples = Vec::new();
        let dir = self.paths.examples_directory();
        if !dir.exists() {
            return examples;
        }
        let _lock = self.gate.lock().unwrap();
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().map(|e| e == "json").unwrap_or(false)
                    && let Some(example) = Self::try_read_example(&path)
                {
                    examples.push(example);
                }
            }
        }
        examples
    }

    /// 学習例を書く。保存の失敗は呼び出し側へ返す（保存自体は止めない。I5）。
    pub fn save(&self, example: &LearningExample) -> io::Result<()> {
        let path = self.get_path(&example.source_sha256).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "学習例の SHA-256 が空です")
        })?;
        let _lock = self.gate.lock().unwrap();
        atomic_json::write(&path, &Self::to_file(example))
    }

    /// 既存の学習例を読み、更新関数を当てて書き戻す。更新関数が None を返したときは何も書かない。
    /// 読みと書きを同じロックで行い、後から保存した別クリップの記録を失わない。
    pub fn update(
        &self,
        source_sha256: &str,
        update: &dyn Fn(Option<&LearningExample>) -> Option<LearningExample>,
    ) -> io::Result<Option<LearningExample>> {
        if source_sha256.trim().is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "sourceSha256 が空です",
            ));
        }
        let path = self.get_path(source_sha256).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "学習例の SHA-256 が空です")
        })?;
        let _lock = self.gate.lock().unwrap();
        let current = if path.exists() {
            Self::try_read_example(&path)
        } else {
            None
        };
        let next = update(current.as_ref());
        match next {
            None => Ok(current),
            Some(next) => {
                atomic_json::write(&path, &Self::to_file(&next))?;
                Ok(Some(next))
            }
        }
    }

    /// 学習例をすべて消す（学習パネルの「学習データを消去」）。
    /// この録画の編集状態や保存結果には触らない（I7）。記録対象外の指定もいっしょに消す。
    pub fn forget_all(&self) {
        let _lock = self.gate.lock().unwrap();
        let dir = self.paths.examples_directory();
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().map(|e| e == "json").unwrap_or(false) {
                    let _ = fs::remove_file(path);
                }
            }
        }
        // 指標も学習データの一部なのでいっしょに消す。作れなければ例の消去は止めない（I5）。
        if let Ok(metrics) = LearningMetricsStore::new(self.paths.clone()) {
            metrics.forget_all();
        }
        let _ = self.save_exclusions(&ExclusionSet::default());
    }

    /// 学習例を消す（「この録画を学習から除外」で使う）。無ければ何もしない。
    pub fn delete(&self, source_sha256: &str) -> bool {
        let Some(path) = self.get_path(source_sha256) else {
            return false;
        };
        if !path.exists() {
            return false;
        }
        let _lock = self.gate.lock().unwrap();
        fs::remove_file(path).is_ok()
    }

    /// 学習の記録対象外か（`learning/exclusions.json`）。
    /// `source_key` は `SourceIdentity::key_of` と同じ基準のキー。
    pub fn is_source_excluded(&self, source_key: &str) -> bool {
        if source_key.is_empty() {
            return false;
        }
        let _lock = self.gate.lock().unwrap();
        self.load_exclusions().contains(source_key)
    }

    /// 録画の記録対象外フラグを立てる・戻す（手動除外）。
    pub fn set_source_excluded(&self, source_key: &str, excluded: bool) {
        self.set_source_excluded_reason(source_key, excluded.then_some(ExclusionReason::Manual));
    }

    /// 除外理由つきで対象外フラグを立てる。`reason` が None なら除外解除。
    /// C# 互換: `Sources` には全除外キーを書き、`Reasons` には理由を併記する。
    pub fn set_source_excluded_reason(&self, source_key: &str, reason: Option<ExclusionReason>) {
        if source_key.trim().is_empty() {
            return;
        }
        let _lock = self.gate.lock().unwrap();
        let mut set = self.load_exclusions();
        let changed = match reason {
            Some(r) => match set.reason(source_key) {
                // 手動除外は利用者の意思なので、複数範囲の自動除外で理由を上書きしない。
                Some(ExclusionReason::Manual) if r == ExclusionReason::MultipleRanges => false,
                Some(existing) if existing == r => false,
                _ => {
                    set.insert(source_key.to_string(), r);
                    true
                }
            },
            None => set.remove(source_key),
        };
        if changed {
            let _ = self.save_exclusions(&set);
        }
    }

    /// 除外理由を返す。除外されていなければ None。
    pub fn exclusion_reason(&self, source_key: &str) -> Option<ExclusionReason> {
        if source_key.is_empty() {
            return None;
        }
        let _lock = self.gate.lock().unwrap();
        let set = self.load_exclusions();
        set.reason(source_key)
    }

    fn exclusions_path(&self) -> PathBuf {
        self.paths.learning_directory().join("exclusions.json")
    }

    fn load_exclusions(&self) -> ExclusionSet {
        let mut set = ExclusionSet::default();
        let path = self.exclusions_path();
        if !path.exists() {
            return set;
        }
        if let Ok(Some(file)) = atomic_json::read::<ExclusionsFile>(&path) {
            for key in file.sources.unwrap_or_default() {
                if !key.trim().is_empty() {
                    // C# 版のファイルには理由が無い。手動除外として読む。
                    let reason = file
                        .reasons
                        .as_ref()
                        .and_then(|m| {
                            m.iter()
                                .find(|(k, _)| crate::pathutil::eq_ignore_case(k, &key))
                        })
                        .map(|(_, r)| ExclusionReason::parse(Some(r)))
                        .unwrap_or(ExclusionReason::Manual);
                    set.insert(key, reason);
                }
            }
        }
        set
    }

    fn save_exclusions(&self, set: &ExclusionSet) -> io::Result<()> {
        fs::create_dir_all(self.paths.learning_directory())?;
        // C# 版は OrdinalIgnoreCase で並べて書く。
        let mut keys: Vec<String> = set.sorted_keys();
        keys.sort_by_key(|a| a.to_lowercase());
        let reasons = if set
            .entries
            .iter()
            .all(|(_, r)| *r == ExclusionReason::Manual)
        {
            // 全部手動なら C# と同じ最小の形に保つ。
            None
        } else {
            Some(set.reason_map())
        };
        atomic_json::write(
            &self.exclusions_path(),
            &ExclusionsFile {
                schema_version: 1,
                sources: Some(keys),
                reasons,
            },
        )
    }

    fn try_read_example(path: &std::path::Path) -> Option<LearningExample> {
        let file: LearningExampleFile = atomic_json::read(path).ok()??;
        Self::to_example(file)
    }

    fn to_file(example: &LearningExample) -> LearningExampleFile {
        LearningExampleFile {
            schema_version: CURRENT_SCHEMA_VERSION,
            source: Some(SourceFile {
                sha256: Some(example.source_sha256.clone()),
                file_name: Some(example.file_name.clone()),
                directory: Some(example.directory.clone()),
                size: 0,
            }),
            profile_key: Some(example.profile_key.clone()),
            feature_schema_version: example.feature_schema_version,
            seconds_per_tick: example.seconds_per_tick,
            kept_ranges: Some(
                example
                    .kept_ranges
                    .iter()
                    .map(|r| {
                        Some(RangeFile {
                            start_pts: r.start_pts.to_string(),
                            end_pts: r.end_pts.to_string(),
                        })
                    })
                    .collect(),
            ),
            commits: Some(
                example
                    .commits
                    .iter()
                    .map(|c| {
                        Some(CommitFile {
                            plan_id: Some(c.plan_id.clone()),
                            committed_at: Some(c.committed_at.to_o_string()),
                            suggestion: c.suggestion.as_ref().map(|s| SuggestionFile {
                                model_id: Some(s.model_id.clone()),
                                level: Some(s.level.clone()),
                                ranges: Some(
                                    s.ranges
                                        .iter()
                                        .map(|r| RangeFile {
                                            start_pts: r.start_pts.to_string(),
                                            end_pts: r.end_pts.to_string(),
                                        })
                                        .collect(),
                                ),
                            }),
                            outcomes: Some(
                                c.outcomes
                                    .iter()
                                    .map(|o| {
                                        Some(OutcomeFile {
                                            suggestion_id: cliptrim_core::editing::format_uuid_d(
                                                o.suggestion_id,
                                            ),
                                            result: Some(o.result.name().to_string()),
                                            start_shift_segments: o.start_shift_segments,
                                            end_shift_segments: o.end_shift_segments,
                                        })
                                    })
                                    .collect(),
                            ),
                            manual_added: c.manual_added,
                            ranges: Some(
                                c.ranges
                                    .iter()
                                    .map(|r| {
                                        Some(RangeFile {
                                            start_pts: r.start_pts.to_string(),
                                            end_pts: r.end_pts.to_string(),
                                        })
                                    })
                                    .collect(),
                            ),
                            is_resave: c.is_resave,
                        })
                    })
                    .collect(),
            ),
            excluded_from_training: example.excluded_from_training,
            first_recorded_at: Some(example.first_recorded_at.to_o_string()),
            updated_at: Some(example.updated_at.to_o_string()),
        }
    }

    fn to_example(file: LearningExampleFile) -> Option<LearningExample> {
        if file.schema_version != CURRENT_SCHEMA_VERSION {
            return None;
        }
        let source = file.source?;
        let sha = source.sha256?;
        if !is_usable_key(Some(&sha)) {
            return None;
        }

        let mut kept = Vec::new();
        for range in file.kept_ranges.unwrap_or_default().into_iter().flatten() {
            let start = parse_long(Some(&range.start_pts));
            let end = parse_long(Some(&range.end_pts));
            if end > start {
                kept.push(LearningRange::new(start, end));
            }
        }

        let mut commits = Vec::new();
        for commit in file.commits.unwrap_or_default().into_iter().flatten() {
            let mut outcomes = Vec::new();
            for outcome in commit.outcomes.unwrap_or_default().into_iter().flatten() {
                let Some(id) = Uuid::parse_str(&outcome.suggestion_id).ok() else {
                    continue;
                };
                outcomes.push(LearningOutcome {
                    suggestion_id: id,
                    result: LearningOutcomeResult::parse(outcome.result.as_deref()),
                    start_shift_segments: outcome.start_shift_segments,
                    end_shift_segments: outcome.end_shift_segments,
                });
            }

            let suggestion = commit.suggestion.map(|s| {
                let mut ranges = Vec::new();
                for range in s.ranges.unwrap_or_default() {
                    let start = parse_long(Some(&range.start_pts));
                    let end = parse_long(Some(&range.end_pts));
                    if end > start {
                        ranges.push(LearningRange::new(start, end));
                    }
                }
                LearningSuggestion {
                    model_id: s.model_id.unwrap_or_default(),
                    level: s.level.unwrap_or_default(),
                    ranges,
                }
            });

            let mut commit_ranges = Vec::new();
            for range in commit.ranges.unwrap_or_default().into_iter().flatten() {
                let start = parse_long(Some(&range.start_pts));
                let end = parse_long(Some(&range.end_pts));
                if end > start {
                    commit_ranges.push(LearningRange::new(start, end));
                }
            }

            commits.push(LearningCommit {
                plan_id: commit.plan_id.unwrap_or_default(),
                committed_at: dotnet_time::parse_o(commit.committed_at.as_deref())
                    .unwrap_or(DateTimeOffset::MIN),
                suggestion,
                outcomes,
                manual_added: commit.manual_added,
                ranges: commit_ranges,
                is_resave: commit.is_resave,
            });
        }

        Some(LearningExample {
            source_sha256: sha,
            file_name: source.file_name.unwrap_or_default(),
            directory: source.directory.unwrap_or_default(),
            profile_key: file.profile_key.unwrap_or_default(),
            feature_schema_version: file.feature_schema_version,
            seconds_per_tick: file.seconds_per_tick.filter(|v| v.is_finite() && *v > 0.0),
            kept_ranges: kept,
            commits,
            excluded_from_training: file.excluded_from_training,
            first_recorded_at: dotnet_time::parse_o(file.first_recorded_at.as_deref())
                .unwrap_or(DateTimeOffset::MIN),
            updated_at: dotnet_time::parse_o(file.updated_at.as_deref())
                .unwrap_or(DateTimeOffset::MIN),
        })
    }
}

/// 除外キーと理由の集合（キーは OrdinalIgnoreCase で比較）。
#[derive(Default)]
struct ExclusionSet {
    entries: Vec<(String, ExclusionReason)>,
}

impl ExclusionSet {
    fn contains(&self, key: &str) -> bool {
        self.entries
            .iter()
            .any(|(k, _)| crate::pathutil::eq_ignore_case(k, key))
    }

    fn insert(&mut self, key: String, reason: ExclusionReason) {
        if let Some(entry) = self
            .entries
            .iter_mut()
            .find(|(k, _)| crate::pathutil::eq_ignore_case(k, &key))
        {
            entry.1 = reason;
        } else {
            self.entries.push((key, reason));
        }
    }

    fn remove(&mut self, key: &str) -> bool {
        let before = self.entries.len();
        self.entries
            .retain(|(k, _)| !crate::pathutil::eq_ignore_case(k, key));
        self.entries.len() != before
    }

    fn reason(&self, key: &str) -> Option<ExclusionReason> {
        self.entries
            .iter()
            .find(|(k, _)| crate::pathutil::eq_ignore_case(k, key))
            .map(|(_, r)| *r)
    }

    fn sorted_keys(&self) -> Vec<String> {
        self.entries.iter().map(|(k, _)| k.clone()).collect()
    }

    fn reason_map(&self) -> std::collections::HashMap<String, String> {
        self.entries
            .iter()
            .map(|(k, r)| (k.clone(), r.name().to_string()))
            .collect()
    }
}

fn parse_long(text: Option<&str>) -> i64 {
    text.and_then(|t| t.trim().parse::<i64>().ok()).unwrap_or(0)
}

// ---- 保存形式（C# の private DTO と同じ PascalCase の形）----

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ExclusionsFile {
    schema_version: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sources: Option<Vec<String>>,
    /// 除外理由（C# 版には無い任意項目。手動以外があるときだけ書く）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reasons: Option<std::collections::HashMap<String, String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct SourceFile {
    #[serde(default)]
    sha256: Option<String>,
    #[serde(default)]
    file_name: Option<String>,
    #[serde(default)]
    directory: Option<String>,
    #[serde(default)]
    size: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RangeFile {
    start_pts: String,
    end_pts: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct SuggestionFile {
    #[serde(default)]
    model_id: Option<String>,
    #[serde(default)]
    level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ranges: Option<Vec<RangeFile>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct OutcomeFile {
    suggestion_id: String,
    #[serde(default)]
    result: Option<String>,
    #[serde(default)]
    start_shift_segments: i32,
    #[serde(default)]
    end_shift_segments: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct CommitFile {
    #[serde(default)]
    plan_id: Option<String>,
    #[serde(default)]
    committed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    suggestion: Option<SuggestionFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    outcomes: Option<Vec<Option<OutcomeFile>>>,
    #[serde(default)]
    manual_added: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ranges: Option<Vec<Option<RangeFile>>>,
    #[serde(default)]
    is_resave: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct LearningExampleFile {
    schema_version: i32,
    #[serde(default)]
    source: Option<SourceFile>,
    #[serde(default)]
    profile_key: Option<String>,
    #[serde(default)]
    feature_schema_version: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    seconds_per_tick: Option<f64>,
    #[serde(default)]
    kept_ranges: Option<Vec<Option<RangeFile>>>,
    #[serde(default)]
    commits: Option<Vec<Option<CommitFile>>>,
    #[serde(default)]
    excluded_from_training: bool,
    #[serde(default)]
    first_recorded_at: Option<String>,
    #[serde(default)]
    updated_at: Option<String>,
}

// HashSet 未使用警告を避けるための使用宣言。
#[allow(dead_code)]
type _Unused = HashSet<String>;
