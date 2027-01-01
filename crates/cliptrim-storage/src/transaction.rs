//! 一時ファイル（.cliptrim-partial.mp4）の作成と、正式名への上書きなし commit
//! （C# `ExportTransactionFactory` / `ExportTransaction`、technical-spec §8.4〜§8.6）。
//!
//! 冪等性は「commit 済みなら何もしない」「成功扱いにしない」で担保する。
//! receipt は rename の前に残す（rename と記録の間でプロセスが落ちても
//! 「出力があるのに記録が無い」状態にならないようにするため）。

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use uuid::Uuid;

use crate::atomic_json;
use crate::domain::CommittedOutput;
use crate::dotnet_time::DateTimeOffset;
use crate::journal::{ExportJournal, ExportJournalEntry};
use crate::pathutil;
use crate::win32;

/// 保存トランザクションの入口（C# `ExportTransactionFactory`）。
pub struct ExportTransactionFactory {
    journal: Option<std::sync::Arc<ExportJournal>>,
}

impl ExportTransactionFactory {
    pub fn new(journal: Option<std::sync::Arc<ExportJournal>>) -> Self {
        Self { journal }
    }

    /// ファイル名として使えない文字を `_` に置き換える（C# `SanitizeFileName`）。
    pub fn sanitize_file_name(name: &str) -> String {
        pathutil::sanitize_file_name(name)
    }

    /// 一時ファイルを作り、実行中 lease と journal 記録を残してトランザクションを返す。
    pub fn begin(
        &self,
        output_directory: &str,
        plan_id: &str,
        range_id: Uuid,
        desired_file_name: &str,
    ) -> io::Result<ExportTransaction> {
        if output_directory.trim().is_empty() {
            return Err(invalid_input("outputDirectory が空です"));
        }
        if desired_file_name.trim().is_empty() {
            return Err(invalid_input("desiredFileName が空です"));
        }

        fs::create_dir_all(output_directory)?;
        let stem = pathutil::file_name_without_extension(desired_file_name);
        let safe_base = Self::sanitize_file_name(&stem);
        let range_tag = range_id.simple().to_string();
        let partial_name = format!(
            ".{safe_base}.{range_tag}.{}.cliptrim-partial.mp4",
            crate::pathutil::guid_n()
        );
        let partial_path = pathutil::full_path(Path::new(output_directory).join(&partial_name));

        // partial より先に lease を取る。別プロセスが stale 判定を始める直前の隙間にも、
        // この範囲が実行中であることを見せる。
        let active_lease_path = Path::new(output_directory).join(format!(
            ".cliptrim-active-{range_tag}-{}.lock",
            crate::pathutil::guid_n()
        ));
        let active_lease = create_delete_on_close_lease(&active_lease_path)?;

        let result = (|| {
            // 作成記録のないものは、名前が似ていても消さない。
            self.remove_stale_partials(output_directory, range_id, &active_lease_path);

            // 排他的作成: 既存ファイルがあれば失敗する（上書きしない）。
            {
                let mut stream = atomic_json::open_temp_file_for_write(&partial_path)?;
                stream.sync_disk()?;
            }

            let identity = win32::read_file_identity(&partial_path)?;
            if let Some(journal) = &self.journal {
                journal
                    .add(ExportJournalEntry {
                        plan_id: plan_id.to_string(),
                        range_id: range_id.hyphenated().to_string(),
                        output_directory: pathutil::full_path_string(output_directory),
                        partial_path: Some(partial_path.to_string_lossy().into_owned()),
                        desired_file_name: desired_file_name.to_string(),
                        volume_serial: identity.volume_serial.clone(),
                        file_id: identity.file_id.clone(),
                        size_at_begin: identity.size,
                        created_at: DateTimeOffset::utc_now().to_o_string(),
                    })
                    .map_err(|e| io::Error::other(e.to_string()))?;
            }
            Ok::<(), io::Error>(())
        })();

        if let Err(e) = result {
            drop(active_lease);
            try_delete(&partial_path);
            return Err(e);
        }

        Ok(ExportTransaction {
            partial_path: partial_path.to_string_lossy().into_owned(),
            desired_file_name: desired_file_name.to_string(),
            journal: self.journal.clone(),
            active_lease: Some(active_lease),
            committed: false,
            aborted: false,
        })
    }

    fn remove_stale_partials(&self, directory: &str, range_id: Uuid, own: &Path) {
        let Some(journal) = &self.journal else { return };
        let tag = range_id.simple().to_string();
        let (entries, error) = journal.try_load();
        if error.is_some() || Self::has_active_lease(directory, &tag, Some(own)) {
            return;
        }
        let directory = pathutil::full_path(directory);
        for entry in entries {
            let Some(partial) = entry.partial_path.as_deref() else {
                continue;
            };
            let path = Path::new(partial);
            if entry.range_id != range_id.to_string()
                || Path::new(&entry.output_directory) != directory
                || path.parent() != Some(directory.as_path())
            {
                continue;
            }
            let stem = pathutil::file_name_without_extension(&entry.desired_file_name);
            let prefix = format!(".{}.{tag}.", Self::sanitize_file_name(&stem));
            let name = pathutil::file_name(path);
            let Some(nonce) = name
                .strip_prefix(&prefix)
                .and_then(|s| s.strip_suffix(".cliptrim-partial.mp4"))
            else {
                continue;
            };
            if nonce.len() != 32 || Uuid::parse_str(nonce).is_err() {
                continue;
            }
            if delete_matching_partial(path, &entry.volume_serial, &entry.file_id).is_ok() {
                let _ = journal.remove(partial);
            }
        }
    }

    /// 停電等で残った未使用の `.cliptrim-active-*.lock` ファイルを掃除する。
    /// 排他オープンできたものだけを削除するため、実行中の lease は絶対に消さない。
    pub fn cleanup_stale_leases(output_directory: &str) {
        let Ok(entries) = fs::read_dir(output_directory) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = pathutil::file_name(&path);
            if !name.starts_with(".cliptrim-active-") || !name.ends_with(".lock") {
                continue;
            }
            if let Ok(file) = open_exclusive_existing(&path) {
                drop(file);
                try_delete(&path);
            }
        }
    }

    /// 実行中 lease が残っているか（自分の lease は除く）。
    /// 排他オープンできた古い lease（停電等の残骸）はその場で掃除する。
    fn has_active_lease(
        output_directory: &str,
        range_tag: &str,
        ignore_lease_path: Option<&Path>,
    ) -> bool {
        let Ok(entries) = fs::read_dir(output_directory) else {
            return true;
        };
        let prefix = format!(".cliptrim-active-{range_tag}-");
        for entry in entries {
            let Ok(entry) = entry else { return true };
            let path = entry.path();
            let name = pathutil::file_name(&path);
            if !name.starts_with(&prefix) || !name.ends_with(".lock") {
                continue;
            }
            if let Some(ignore) = ignore_lease_path
                && pathutil::eq_ignore_case(&path.to_string_lossy(), &ignore.to_string_lossy())
            {
                continue;
            }
            match open_exclusive_existing(&path) {
                Ok(file) => {
                    drop(file);
                    try_delete(&path);
                }
                Err(_) => return true,
            }
        }
        false
    }
}

/// DeleteOnClose・共有なしの lease ファイル（`FileOptions.DeleteOnClose` 相当）。
fn create_delete_on_close_lease(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .share_mode(0)
        .custom_flags(win32::FILE_FLAG_DELETE_ON_CLOSE)
        .open(path)
}

/// `FileShare.None` で既存ファイルを開けるか試す。
fn open_exclusive_existing(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .open(path)
}

// 照合したハンドルで削除する。リンク先への追従と照合後の差し替えを防ぐ。
fn delete_matching_partial(path: &Path, volume: &str, id: &str) -> io::Result<()> {
    let file = win32::create_file(
        path,
        win32::GENERIC_READ | win32::DELETE_ACCESS,
        0,
        windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT,
    )?;
    let handle = win32::raw_handle(&file);
    // SAFETY: file は実体照合と削除予約の間生存し、DELETE 権限を持つ。
    let identity = unsafe { win32::identity_of_handle(handle) }?;
    if !identity.volume_serial.eq_ignore_ascii_case(volume)
        || !identity.file_id.eq_ignore_ascii_case(id)
    {
        return Err(invalid_input("未完成ファイルの実体が変わりました"));
    }
    // SAFETY: 上で照合した同一の排他ハンドル。
    unsafe { win32::mark_handle_for_delete(handle) }
}

/// 消せない残骸は起動時の検出に任せる（C# `TryDelete`）。
pub fn try_delete(path: &Path) {
    if path.exists() {
        let _ = fs::remove_file(path);
    }
}

fn invalid_input(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.to_string())
}

/// commit 前に receipt を残すコールバック（rename の前に呼ぶ）。
pub type PersistRecord<'a> = &'a mut dyn FnMut(&CommittedOutput) -> io::Result<()>;

/// 1 クリップ分の保存トランザクション（C# `ExportTransaction`）。
pub struct ExportTransaction {
    partial_path: String,
    desired_file_name: String,
    journal: Option<std::sync::Arc<ExportJournal>>,
    active_lease: Option<File>,
    committed: bool,
    aborted: bool,
}

impl ExportTransaction {
    /// 試験用: 外側で作った partial をトランザクションに載せる。
    pub fn from_parts(
        partial_path: String,
        desired_file_name: String,
        journal: Option<std::sync::Arc<ExportJournal>>,
        active_lease: Option<File>,
    ) -> Self {
        Self {
            partial_path,
            desired_file_name,
            journal,
            active_lease,
            committed: false,
            aborted: false,
        }
    }

    pub fn partial_path(&self) -> &str {
        &self.partial_path
    }

    pub fn desired_file_name(&self) -> &str {
        &self.desired_file_name
    }

    /// 正式名へ commit する（receipt を先に残す版）。
    /// `persist_record` は rename の前に呼ばれ、失敗したら commit は中止する。
    pub fn commit(
        &mut self,
        mut persist_record: Option<PersistRecord<'_>>,
    ) -> io::Result<CommittedOutput> {
        if self.committed {
            return Err(invalid_input("既に commit 済みです。"));
        }
        if self.aborted {
            return Err(invalid_input(
                "中止済みのトランザクションは commit できません。",
            ));
        }
        let partial = PathBuf::from(&self.partial_path);
        if !partial.exists() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("未完成の出力が見つかりません: {}", self.partial_path),
            ));
        }

        // FlushFileBuffers: OS の書き込みバッファをディスクへ押し出す（§8.6）。
        {
            use std::os::windows::fs::OpenOptionsExt;
            let stream = OpenOptions::new()
                .read(true)
                .write(true)
                .share_mode(windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ)
                .open(&partial)?;
            stream.sync_all()?;
        }

        let directory = partial
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_default();
        let mut file_name = self.desired_file_name.clone();
        let mut final_path = pathutil::full_path(directory.join(&file_name));
        let mut attempt = 0;
        let committed;
        loop {
            attempt += 1;

            // rename は実体（volume serial / file id / サイズ）を変えないので、
            // partial の時点で正式名と記録の中身を確定できる。
            let identity = win32::read_file_identity(&partial)?;
            let candidate = CommittedOutput {
                path: final_path.to_string_lossy().into_owned(),
                file_name: pathutil::file_name(&final_path),
                identity,
            };

            // 記録（receipt）を rename の前に残す（§8.6）。
            if let Some(record) = persist_record.as_deref_mut() {
                record(&candidate)?;
            }

            match win32::move_file_no_overwrite(&partial, &final_path) {
                Ok(()) => {
                    committed = candidate;
                    break;
                }
                Err(e) if final_path.exists() && attempt < 1000 => {
                    // 名前が衝突したら別名にして、記録も新しい名前で書き直す。
                    let _ = e;
                    file_name = make_unique_name(&self.desired_file_name, attempt + 1);
                    final_path = pathutil::full_path(directory.join(&file_name));
                }
                Err(e) => return Err(e),
            }
        }

        // rename は既に成立している。journal の後片付けに失敗しても保存自体を失敗扱いにしない。
        self.committed = true;
        self.release_lease();
        if let Some(journal) = &self.journal {
            let _ = journal.remove(&self.partial_path);
        }
        Ok(committed)
    }

    /// partial を消して中止する。journal の記録削除に失敗した場合はエラーを返すが、
    /// partial と実行中 lease は必ず後始末する（C# `AbortAsync` と同じ）。
    pub fn abort(&mut self) -> io::Result<()> {
        if self.committed {
            return Ok(());
        }
        self.aborted = true;
        try_delete(Path::new(&self.partial_path));
        self.release_lease();
        if let Some(journal) = &self.journal {
            journal
                .remove(&self.partial_path)
                .map_err(|e| io::Error::other(e.to_string()))?;
        }
        Ok(())
    }

    fn release_lease(&mut self) {
        self.active_lease = None;
    }
}

impl Drop for ExportTransaction {
    fn drop(&mut self) {
        if !self.committed {
            let _ = self.abort();
        }
    }
}

/// 衝突時の別名（`base_2.mp4` → `base_3.mp4` …）（C# `MakeUniqueName`）。
fn make_unique_name(desired_file_name: &str, suffix: i32) -> String {
    let extension = pathutil::extension(desired_file_name);
    let base = pathutil::file_name_without_extension(desired_file_name);
    format!("{base}_{suffix}{extension}")
}
