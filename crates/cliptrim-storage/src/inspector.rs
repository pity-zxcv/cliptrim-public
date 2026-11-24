//! 保存先の空き容量・書き込み可否・前回の未完成出力の案内
//! （C# `StorageInspector`、`IStorageService` の実装）。
//! 見積もりは絶対保証ではないため、書き込み中の容量不足は保存側で別途失敗として扱う。

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use cliptrim_core::StorageStatus;

use crate::journal::ExportJournal;
use crate::pathutil;
use crate::win32;

/// 保存先の点検（C# `StorageInspector`）。
pub struct StorageInspector {
    journal: Option<Arc<ExportJournal>>,
}

impl StorageInspector {
    pub fn new(journal: Option<Arc<ExportJournal>>) -> Self {
        Self { journal }
    }

    /// 初期保存先: 元動画と同じフォルダーの Clips（ui-spec §6）。
    pub fn get_default_output_directory(&self, source_path: &str) -> io::Result<String> {
        if source_path.trim().is_empty() {
            return Err(invalid_input("sourcePath が空です"));
        }
        let full = pathutil::full_path(source_path);
        let directory = pathutil::directory_name(&full)
            .ok_or_else(|| invalid_input("元動画のフォルダーを特定できません"))?;
        Ok(Path::new(&directory)
            .join("Clips")
            .to_string_lossy()
            .into_owned())
    }

    /// 保存先フォルダーを作る。
    pub fn ensure_directory(&self, output_directory: &str) -> io::Result<()> {
        if output_directory.trim().is_empty() {
            return Err(invalid_input("outputDirectory が空です"));
        }
        fs::create_dir_all(output_directory)
    }

    /// 保存先を点検する（C# `InspectAsync`）。
    pub fn inspect(
        &self,
        output_directory: &str,
        required_bytes: i64,
    ) -> io::Result<StorageStatus> {
        if output_directory.trim().is_empty() {
            return Err(invalid_input("outputDirectory が空です"));
        }
        if required_bytes < 0 {
            return Err(invalid_input("requiredBytes must not be negative"));
        }
        let full_path = pathutil::full_path_string(output_directory);
        let Some(directory) = find_existing_directory(&full_path) else {
            return Ok(StorageStatus {
                directory: full_path,
                free_bytes: 0,
                required_bytes,
                can_write: false,
                problem: Some("保存先のドライブを特定できません".to_string()),
            });
        };

        let mut free_bytes = 0i64;
        let mut problem: Option<String> = None;
        // GetDiskFreeSpaceExW はフォルダーパスからボリュームの空きを取れる
        // （C# の Path.GetPathRoot + DriveInfo.AvailableFreeSpace と同じ値）。
        match win32::available_free_space(Path::new(&directory)) {
            Ok(free) => free_bytes = free,
            Err(e) => problem = Some(format!("空き容量を取得できません: {}", e)),
        }

        let can_write = can_write(&directory);
        if !can_write && problem.is_none() {
            problem = Some(
                "保存先に書き込めません（権限または読み取り専用の可能性があります）".to_string(),
            );
        }

        Ok(StorageStatus {
            directory: full_path,
            free_bytes,
            required_bytes,
            can_write,
            problem,
        })
    }

    /// アプリが作ったと確認できる残骸 partial だけを返す（technical-spec §8）。
    pub fn find_residual_partial_files(&self, output_directory: &str) -> Vec<String> {
        match &self.journal {
            Some(journal) => journal.find_residual(output_directory),
            None => Vec::new(),
        }
    }
}

fn invalid_input(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.to_string())
}

/// 存在する最も近い祖先フォルダー。
fn find_existing_directory(path: &str) -> Option<String> {
    let mut current = PathBuf::from(path);
    loop {
        if current.is_dir() {
            return Some(current.to_string_lossy().into_owned());
        }
        if !current.pop() {
            return None;
        }
    }
}

/// 実際に 1 バイト書いて試す（C# `CanWrite`）。
fn can_write(directory: &str) -> bool {
    let probe =
        Path::new(directory).join(format!(".cliptrim-write-test-{}.tmp", pathutil::guid_n()));
    use std::os::windows::fs::OpenOptionsExt;
    let result = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .share_mode(0)
        .custom_flags(win32::FILE_FLAG_DELETE_ON_CLOSE)
        .open(&probe)
        .and_then(|mut f| {
            f.write_all(&[0])?;
            f.sync_all()
        });
    result.is_ok()
}
