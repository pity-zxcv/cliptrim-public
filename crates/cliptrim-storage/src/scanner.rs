//! 起動時に前回の未完成出力を案内するための走査（C# `ResidualOutputScanner`、
//! technical-spec §8、design §7）。
//!
//! 対象にするのは、アプリが作ったと確認できるファイルだけ —— ExportJournal に
//! 記録があり、記録した volume serial / file id と実体が一致する partial。
//! このクラスは検出と、利用者が承認した分の削除だけを行う。起動時に勝手に消さない。

use std::fs;
use std::path::Path;
use std::sync::Arc;

use cliptrim_core::Timestamp;

use crate::dotnet_time::DateTimeOffset;
use crate::inspector::StorageInspector;
use crate::journal::ExportJournal;
use crate::pathutil;
use crate::session::SessionStore;

/// 前回の未完成出力（アプリが作ったと確認できる partial）1 件。
#[derive(Debug, Clone, PartialEq)]
pub struct ResidualOutputFile {
    pub path: String,
    pub size: i64,
    pub last_write_time: DateTimeOffset,
    pub output_directory: String,
}

/// 起動時の残骸走査の結果（C# `ResidualOutputScan`）。
#[derive(Debug, Clone)]
pub struct ResidualOutputScan {
    pub files: Vec<ResidualOutputFile>,
    pub scanned_directories: Vec<String>,
    pub warnings: Vec<String>,
}

impl ResidualOutputScan {
    pub fn has_residuals(&self) -> bool {
        !self.files.is_empty()
    }

    pub fn total_bytes(&self) -> i64 {
        self.files.iter().map(|f| f.size).sum()
    }

    /// 通知帯に出す 1 行の説明。
    pub fn summary(&self) -> String {
        if self.has_residuals() {
            format!(
                "前回の未完成出力が {} 件あります（合計 {}）",
                self.files.len(),
                format_bytes(self.total_bytes())
            )
        } else {
            "前回の未完成出力はありません".to_string()
        }
    }
}

/// バイト数の表示（C# `FormatBytes`）。
pub fn format_bytes(bytes: i64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    } else if bytes < 1024 * 1024 * 1024 {
        format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.2} GiB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    }
}

/// 残骸の整理結果（C# `ResidualCleanupResult`）。
#[derive(Debug, Clone)]
pub struct ResidualCleanupResult {
    pub deleted: i32,
    pub freed_bytes: i64,
    pub failed: Vec<String>,
}

/// 残骸の走査・承認削除（C# `ResidualOutputScanner`）。
pub struct ResidualOutputScanner {
    journal: Arc<ExportJournal>,
    storage: StorageInspector,
    sessions: Option<Arc<SessionStore>>,
}

/// 既定で参照する最近のセッション数（C# `DefaultRecentSessionCount`）。
pub const DEFAULT_RECENT_SESSION_COUNT: i32 = 10;

impl ResidualOutputScanner {
    pub fn new(
        journal: Arc<ExportJournal>,
        storage: Option<StorageInspector>,
        sessions: Option<Arc<SessionStore>>,
    ) -> Self {
        Self {
            storage: storage.unwrap_or_else(|| StorageInspector::new(Some(journal.clone()))),
            journal,
            sessions,
        }
    }

    /// 残骸を検出する。ファイルは消さない。
    pub fn scan(&self) -> ResidualOutputScan {
        let mut warnings = Vec::new();
        let mut directories: Vec<String> = Vec::new();

        // 参照用の寛容な読み込み。読めない場合は空として扱うが、理由は案内に出す。
        let (entries, error) = self.journal.try_load();
        if let Some(error) = error {
            warnings.push(format!("未完成出力の記録を読めません: {error}"));
        }
        for entry in &entries {
            add_directory(&mut directories, Some(&entry.output_directory));
        }

        if let Some(sessions) = &self.sessions {
            let recent = sessions.load_recent(DEFAULT_RECENT_SESSION_COUNT as usize);
            for state in recent {
                if state.source_path.trim().is_empty() {
                    continue;
                }
                match self
                    .storage
                    .get_default_output_directory(&state.source_path)
                {
                    Ok(dir) => add_directory(&mut directories, Some(&dir)),
                    Err(_) => {
                        // パスが壊れているセッションは無視する。
                    }
                }
            }
        }

        let mut files = Vec::new();
        let mut seen: Vec<String> = Vec::new();
        for directory in &directories {
            let residuals = self.storage.find_residual_partial_files(directory);
            for path in residuals {
                if seen.iter().any(|s| pathutil::eq_ignore_case(s, &path)) {
                    continue;
                }
                seen.push(path.clone());
                let Some((size, last_write)) = file_info(&path) else {
                    continue;
                };
                files.push(ResidualOutputFile {
                    path,
                    size,
                    last_write_time: last_write,
                    output_directory: directory.clone(),
                });
            }
        }

        ResidualOutputScan {
            files,
            scanned_directories: directories,
            warnings,
        }
    }

    /// 利用者が承認した分だけを削除する。削除の直前に journal の記録と実体の一致を
    /// 再確認するため、走査後に差し替えられたファイルやアプリが作っていない
    /// ファイルは削除しない。
    pub fn delete_approved(&self, approved_paths: &[String]) -> ResidualCleanupResult {
        let mut deleted = 0;
        let mut freed = 0i64;
        let mut failed = Vec::new();
        // ディレクトリごとの検証結果キャッシュ（OrdinalIgnoreCase）。
        let mut verified_by_directory: Vec<(String, Option<Vec<String>>)> = Vec::new();

        // Distinct(OrdinalIgnoreCase)
        let mut deduped: Vec<String> = Vec::new();
        for approved in approved_paths {
            if !deduped
                .iter()
                .any(|s| pathutil::eq_ignore_case(s, approved))
            {
                deduped.push(approved.clone());
            }
        }

        for approved in deduped {
            let full_path = pathutil::full_path_string(&approved);
            let Some(directory) = Path::new(&full_path)
                .parent()
                .map(|p| p.to_string_lossy().into_owned())
            else {
                failed.push(full_path);
                continue;
            };

            let verified_index = verified_by_directory
                .iter()
                .position(|(d, _)| pathutil::eq_ignore_case(d, &directory));
            let verified = match verified_index {
                Some(i) => verified_by_directory[i].1.clone(),
                None => {
                    let v = Some(self.journal.find_residual(&directory));
                    verified_by_directory.push((directory.clone(), v.clone()));
                    v
                }
            };

            let is_verified = verified
                .as_ref()
                .map(|list| list.iter().any(|v| pathutil::eq_ignore_case(v, &full_path)))
                .unwrap_or(false);
            if !is_verified {
                // アプリが作ったと確認できない（または記録後に差し替えられた）ので触らない。
                failed.push(full_path);
                continue;
            }

            let size = file_info(&full_path).map(|(s, _)| s).unwrap_or(0);
            match fs::remove_file(&full_path) {
                Ok(()) => {
                    let _ = self.journal.remove(&full_path);
                    if let Some(i) = verified_index {
                        verified_by_directory[i].1 = None;
                    }
                    deleted += 1;
                    freed += size;
                }
                Err(_) => failed.push(full_path),
            }
        }

        ResidualCleanupResult {
            deleted,
            freed_bytes: freed,
            failed,
        }
    }
}

fn add_directory(directories: &mut Vec<String>, directory: Option<&str>) {
    let Some(dir) = directory else {
        return;
    };
    if dir.trim().is_empty() {
        return;
    }
    let full = pathutil::full_path_string(dir);
    if directories
        .iter()
        .any(|d| pathutil::eq_ignore_case(d, &full))
    {
        return;
    }
    directories.push(full);
}

fn file_info(path: &str) -> Option<(i64, DateTimeOffset)> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let modified = meta.modified().ok()?;
    let ticks = Timestamp::from_system_time(modified).utc_ticks();
    Some((
        meta.len() as i64,
        // C# `FileInfo.LastWriteTime`（ローカル時刻）→ DateTimeOffset 相当。
        DateTimeOffset::new(ticks, crate::dotnet_time::local_offset_minutes()),
    ))
}
