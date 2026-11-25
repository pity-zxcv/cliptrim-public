//! 再生成可能キャッシュ（索引・サムネイル・波形）の上限管理（C# `CacheManager`、
//! technical-spec §10）。上限は初期値 256 MiB で、古いものから削除する。
//! セッションと receipt は対象外。

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::paths::ClipTrimPaths;
use crate::pathutil;
use crate::win32;

/// 既定のキャッシュ上限（256 MiB）（C# `DefaultLimitBytes`）。
pub const DEFAULT_LIMIT_BYTES: i64 = 256 * 1024 * 1024;

/// 再生成可能キャッシュの上限管理（C# `CacheManager`）。
pub struct CacheManager {
    paths: ClipTrimPaths,
    limit_bytes: i64,
}

impl CacheManager {
    pub const DEFAULT_LIMIT_BYTES: i64 = DEFAULT_LIMIT_BYTES;

    /// `limit_bytes` は正の値が必要（C# と同じ検査）。
    pub fn new(paths: ClipTrimPaths, limit_bytes: i64) -> io::Result<Self> {
        if limit_bytes <= 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "limitBytes must be positive",
            ));
        }
        fs::create_dir_all(paths.cache_directory())?;
        Ok(Self { paths, limit_bytes })
    }

    pub fn paths(&self) -> &ClipTrimPaths {
        &self.paths
    }

    pub fn cache_directory(&self) -> PathBuf {
        self.paths.cache_directory().clone()
    }

    pub fn limit_bytes(&self) -> i64 {
        self.limit_bytes
    }

    /// キャッシュ 1 件分のパス。カテゴリは index / thumbnail / waveform。
    pub fn get_path(&self, category: &str, key: &str) -> io::Result<PathBuf> {
        if category.trim().is_empty() {
            return Err(invalid_input("category が空です"));
        }
        if key.trim().is_empty() {
            return Err(invalid_input("key が空です"));
        }
        let safe_category = category_directory(category)?;
        let safe_key = pathutil::sanitize_file_name(key);
        let directory = self.paths.cache_directory().join(safe_category);
        fs::create_dir_all(&directory)?;
        Ok(directory.join(safe_key))
    }

    /// キャッシュを書き込む。書き込み後に上限を超えた場合は古いものから削除する。
    pub fn try_put(&self, category: &str, key: &str, content: &[u8]) -> io::Result<bool> {
        if content.len() as i64 > self.limit_bytes {
            return Ok(false);
        }
        let path = self.get_path(category, key)?;
        let temp_path = PathBuf::from(format!(
            "{}.tmp-{}",
            path.to_string_lossy(),
            pathutil::guid_n()
        ));
        let result = (|| {
            {
                let mut stream = atomic_open(&temp_path)?;
                stream.write_all(content)?;
                stream.flush()?;
            }
            // File.Move(overwrite: true) 相当。
            win32::move_file_overwrite(&temp_path, &path)
        })();
        if temp_path.exists() {
            let _ = fs::remove_file(&temp_path);
        }
        result?;
        let _ = self.enforce_limit();
        Ok(path.exists())
    }

    /// 現在の合計サイズ。
    pub fn get_total_bytes(&self) -> i64 {
        enumerate_entries(self.paths.cache_directory().as_path())
            .iter()
            .filter_map(|entry| entry.size)
            .sum()
    }

    /// 上限を超えた分を、更新時刻の古い順に削除する。削除件数を返す。
    pub fn enforce_limit(&self) -> i32 {
        let dir = self.paths.cache_directory();
        if !dir.exists() {
            return 0;
        }
        let mut files: Vec<(PathBuf, i64, SystemTime)> = enumerate_entries(dir.as_path())
            .into_iter()
            .filter_map(|entry| entry.size.map(|size| (entry.path, size, entry.modified)))
            .collect();
        let mut total: i64 = files.iter().map(|f| f.1).sum();
        if total <= self.limit_bytes {
            return 0;
        }
        files.sort_by_key(|f| f.2);
        let mut removed = 0;
        for (path, size, _) in files {
            if total <= self.limit_bytes {
                break;
            }
            if fs::remove_file(&path).is_ok() {
                total -= size;
                removed += 1;
            }
        }
        removed
    }

    /// キャッシュだけを全部消す（sessions / receipts は消さない）。
    pub fn clear(&self) -> i32 {
        let mut removed = 0;
        for entry in enumerate_entries(self.paths.cache_directory().as_path()) {
            if fs::remove_file(&entry.path).is_ok() {
                removed += 1;
            }
        }
        removed
    }
}

fn invalid_input(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.to_string())
}

fn category_directory(category: &str) -> io::Result<&'static str> {
    match category {
        "index" => Ok("index"),
        "thumbnail" => Ok("thumbnail"),
        "waveform" => Ok("waveform"),
        _ => Err(invalid_input(
            "カテゴリは index / thumbnail / waveform のいずれかです",
        )),
    }
}

fn atomic_open(path: &Path) -> io::Result<std::fs::File> {
    crate::atomic_json::open_exclusive_write(path)
}

struct CacheEntry {
    path: PathBuf,
    size: Option<i64>,
    modified: SystemTime,
}

/// `Directory.EnumerateFiles(dir, "*", AllDirectories)` 相当。
fn enumerate_entries(dir: &std::path::Path) -> Vec<CacheEntry> {
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        if let Ok(entries) = fs::read_dir(&current) {
            for entry in entries.flatten() {
                let path = entry.path();
                let file_type = entry.file_type().ok();
                if file_type.map(|t| t.is_dir()).unwrap_or(false) {
                    stack.push(path);
                    continue;
                }

                let metadata = if file_type.map(|t| t.is_symlink()).unwrap_or(false) {
                    fs::metadata(&path).ok()
                } else {
                    entry.metadata().or_else(|_| fs::metadata(&path)).ok()
                };
                if let Some(meta) = metadata {
                    if meta.is_dir() {
                        stack.push(path);
                        continue;
                    }
                    files.push(CacheEntry {
                        path,
                        size: Some(meta.len() as i64),
                        modified: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                    });
                } else {
                    files.push(CacheEntry {
                        path,
                        size: None,
                        modified: SystemTime::UNIX_EPOCH,
                    });
                }
            }
        }
    }
    files
}
