//! ごみ箱 API には録画元のパスを渡さない。照合したハンドルで同じフォルダー内に
//! 一意な名前を確保し、元の名前を OBS が再利用しても別の録画を巻き込まない。
use std::fs::File;
use std::io;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use cliptrim_core::{SourceIdentity, Timestamp};
use cliptrim_storage::{atomic_json, win32};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
    FILE_RENAME_INFO, FILE_SHARE_READ, FileRenameInfo, SetFileInformationByHandle,
};

use crate::backend::REASON_SOURCE_CHANGED;

fn checked_file(path: &Path, source: &SourceIdentity) -> io::Result<File> {
    let file = win32::create_file(
        path,
        win32::DELETE_ACCESS | FILE_READ_ATTRIBUTES,
        FILE_SHARE_READ,
        FILE_FLAG_OPEN_REPARSE_POINT,
    )?;
    let meta = file.metadata()?;
    // SAFETY: file は照合と改名が終わるまで所有する。
    let id = unsafe { win32::identity_of_handle(win32::raw_handle(&file)) }?;
    if !meta.is_file()
        || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || !id.volume_serial.eq_ignore_ascii_case(&source.volume_serial)
        || !id.file_id.eq_ignore_ascii_case(&source.file_id)
        || id.size != source.size
        || id.last_write_utc_ticks != source.last_write_utc_ticks
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            REASON_SOURCE_CHANGED,
        ));
    }
    Ok(file)
}

fn rename_without_replace(file: &File, dest: &Path) -> io::Result<()> {
    let name = win32::wide_path(dest);
    let bytes = std::mem::size_of::<FILE_RENAME_INFO>() + name.len() * 2;
    let mut buffer = vec![0u64; bytes.div_ceil(8)];
    let info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    // SAFETY: x64 の FILE_RENAME_INFO に必要な長さと 8 バイト境界を確保。
    // ゼロ初期化で ReplaceIfExists は偽。文字数には末尾の NUL を含めない。
    unsafe {
        (*info).FileNameLength = ((name.len() - 1) * 2) as u32;
        std::ptr::copy_nonoverlapping(
            name.as_ptr(),
            (&raw mut (*info).FileName).cast(),
            name.len(),
        );
        if SetFileInformationByHandle(
            win32::raw_handle(file),
            FileRenameInfo,
            info.cast(),
            bytes as u32,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct PendingRecycle {
    staged: PathBuf,
    canonical_path: String,
    volume_serial: String,
    file_id: String,
    size: i64,
    last_write_utc_ticks: i64,
}

impl PendingRecycle {
    fn from_source(staged: &Path, source: &SourceIdentity) -> Self {
        Self {
            staged: staged.to_path_buf(),
            canonical_path: source.canonical_path.clone(),
            volume_serial: source.volume_serial.clone(),
            file_id: source.file_id.clone(),
            size: source.size,
            last_write_utc_ticks: source.last_write_utc_ticks,
        }
    }

    fn to_source(&self) -> SourceIdentity {
        let time = Timestamp::from_utc_ticks(self.last_write_utc_ticks);
        SourceIdentity::new(
            &self.canonical_path,
            &self.volume_serial,
            &self.file_id,
            self.size,
            time,
            time,
            "",
        )
    }
}

/// 改名〜ごみ箱移動の途中で異常終了した録画を、実体照合のうえ元の名前へ戻す。
pub(super) fn recover_interrupted(pending_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(pending_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let record_path = entry.path();
        if record_path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(raw) = std::fs::read(&record_path) else {
            continue;
        };
        let Ok(record) = serde_json::from_slice::<PendingRecycle>(&raw) else {
            let _ = std::fs::remove_file(&record_path);
            continue;
        };
        if !record.staged.exists() {
            let _ = std::fs::remove_file(&record_path);
            continue;
        }
        let original = Path::new(&record.canonical_path);
        if original.exists() {
            continue;
        }
        let source = record.to_source();
        if checked_file(&record.staged, &source)
            .and_then(|f| rename_without_replace(&f, original))
            .is_ok()
        {
            let _ = std::fs::remove_file(&record_path);
        }
    }
}

fn transfer(
    source: &SourceIdentity,
    pending_dir: Option<&Path>,
    recycle: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<PathBuf, String> {
    let path = Path::new(&source.canonical_path);
    if !path.is_absolute() {
        return Err(REASON_SOURCE_CHANGED.into());
    }
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let extension = path.extension().unwrap_or_default().to_string_lossy();
    let id = Uuid::new_v4().simple();
    let staged = path.with_file_name(if extension.is_empty() {
        format!("{stem} (ClipTrim-{id})")
    } else {
        format!("{stem} (ClipTrim-{id}).{extension}")
    });
    // 改名前に元の名前と実体 ID を控えておき、途中クラッシュ時に起動時復元できるようにする。
    let record_path = pending_dir.map(|dir| dir.join(format!("{id}.json")));
    if let Some(ref rec) = record_path {
        let _ = atomic_json::write(rec, &PendingRecycle::from_source(&staged, source));
    }
    // プレーヤーの解放は非同期。再試行でもファイル ID から照合し直す。
    for attempt in 0..=10 {
        match checked_file(path, source).and_then(|f| rename_without_replace(&f, &staged)) {
            Ok(()) => break,
            Err(e) if attempt < 10 && win32::is_sharing_violation(&e) => {
                std::thread::sleep(Duration::from_millis(300));
            }
            Err(e) => {
                if let Some(ref rec) = record_path {
                    let _ = std::fs::remove_file(rec);
                }
                return Err(e.to_string());
            }
        }
    }
    // Shell はパスを再オープンする。失敗したら照合した同じ録画だけを戻す。
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| recycle(&staged)))
        .unwrap_or_else(|_| Err("ごみ箱に移せませんでした".into()));
    if let Err(reason) = result {
        if checked_file(&staged, source)
            .and_then(|f| rename_without_replace(&f, path))
            .is_err()
        {
            return Err(format!(
                "{reason}・元の名前に戻せませんでした・{}",
                staged.display()
            ));
        }
        if let Some(ref rec) = record_path {
            let _ = std::fs::remove_file(rec);
        }
        return Err(reason);
    }
    if let Some(ref rec) = record_path {
        let _ = std::fs::remove_file(rec);
    }
    Ok(staged)
}

/// ごみ箱に移した録画。元に戻すとき、この一意な名前でごみ箱の中から探す。
#[derive(Clone)]
pub(crate) struct Trashed {
    source: SourceIdentity,
    staged: PathBuf,
}

fn normalize_parent_key(path: &Path) -> String {
    let text = path.to_string_lossy();
    let trimmed = text.strip_prefix(r"\\?\").unwrap_or(&text);
    let slashes = trimmed.replace('/', "\\");
    let without_trailing = if slashes.len() > 3 {
        slashes.trim_end_matches('\\')
    } else {
        slashes.as_str()
    };
    without_trailing.to_ascii_lowercase()
}

impl Trashed {
    /// ごみ箱から出して元の名前に戻す。同じ名前の別の録画があれば何も動かさない。
    pub(super) fn restore(&self) -> Result<(), String> {
        self.put_back(|staged| {
            let items = trash::os_limited::list().map_err(|e| e.to_string())?;
            let staged_parent = staged.parent().map(normalize_parent_key);
            let item = items
                .into_iter()
                .find(|i| {
                    Some(i.name.as_os_str()) == staged.file_name()
                        && staged_parent.as_deref()
                            == Some(normalize_parent_key(&i.original_parent).as_str())
                })
                .ok_or("ごみ箱に見つかりません")?;
            trash::os_limited::restore_all([item]).map_err(|e| e.to_string())
        })
    }

    fn put_back(&self, take_out: impl FnOnce(&Path) -> Result<(), String>) -> Result<(), String> {
        let path = Path::new(&self.source.canonical_path);
        if path.exists() {
            return Err("同じ名前のファイルがあります".into());
        }
        // 前回、名前を戻すところだけ失敗していれば、もう出してある。
        if !self.staged.exists() {
            take_out(&self.staged)?;
        }
        checked_file(&self.staged, &self.source)
            .and_then(|f| rename_without_replace(&f, path))
            .map_err(|e| e.to_string())
    }
}

pub(super) fn move_recording(
    source: &SourceIdentity,
    pending_dir: &Path,
) -> Result<Trashed, String> {
    transfer(source, Some(pending_dir), |p| {
        // Shell に渡す直前も元のパスに戻らず、一意名の実体を確認する。
        drop(checked_file(p, source).map_err(|e| e.to_string())?);
        trash::delete(p).map_err(|e| e.to_string())
    })
    .map(|staged| Trashed {
        source: source.clone(),
        staged,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cliptrim_core::Timestamp;
    use std::fs;

    fn fixture() -> (tempfile::TempDir, SourceIdentity) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("録画 01.mp4");
        fs::write(&path, b"original").unwrap();
        let id = win32::read_file_identity(&path).unwrap();
        let time = Timestamp::from_utc_ticks(id.last_write_utc_ticks);
        let source = SourceIdentity::new(
            path.to_string_lossy(),
            id.volume_serial,
            id.file_id,
            id.size,
            time,
            time,
            "",
        );
        (dir, source)
    }

    #[test]
    fn same_size_and_timestamp_do_not_authorize_another_file() {
        let (_dir, source) = fixture();
        let path = Path::new(&source.canonical_path);
        let time = fs::metadata(path).unwrap().modified().unwrap();
        fs::rename(path, path.with_extension("old")).unwrap();
        fs::write(path, b"replaced").unwrap();
        File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(time)
            .unwrap();
        assert_eq!(
            checked_file(path, &source).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(fs::read(path).unwrap(), b"replaced");
    }

    #[test]
    fn shell_failure_restores_original_name() {
        let (_dir, source) = fixture();
        let path = Path::new(&source.canonical_path);
        let error = transfer(&source, None, |staged| {
            assert!(!path.exists());
            assert_eq!(fs::read(staged).unwrap(), b"original");
            Err("refused".into())
        })
        .unwrap_err();
        assert_eq!(error, "refused");
        assert_eq!(fs::read(path).unwrap(), b"original");
    }

    #[test]
    fn putting_back_restores_the_name_and_never_replaces_another_file() {
        let (dir, source) = fixture();
        let path = Path::new(&source.canonical_path).to_path_buf();
        let bin = dir.path().join("bin");
        let staged = transfer(&source, None, |p| {
            fs::rename(p, &bin).map_err(|e| e.to_string())
        })
        .unwrap();
        let trashed = Trashed { source, staged };
        fs::write(&path, b"new").unwrap();
        assert!(trashed.put_back(|_| panic!("取り出さない")).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert!(bin.exists());
        fs::remove_file(&path).unwrap();
        trashed
            .put_back(|p| fs::rename(&bin, p).map_err(|e| e.to_string()))
            .unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"original");
        assert!(!trashed.staged.exists());
    }

    #[test]
    fn reuse_of_recording_name_cannot_redirect_recycling_or_rollback() {
        for success in [true, false] {
            let (dir, source) = fixture();
            let path = Path::new(&source.canonical_path);
            let mut original = dir.path().join("recycled");
            let outcome = transfer(&source, None, |staged| {
                fs::write(path, b"new").unwrap();
                if success {
                    fs::rename(staged, &original).unwrap();
                    Ok(())
                } else {
                    original = staged.to_owned();
                    Err("full".into())
                }
            });
            assert_eq!(outcome.is_ok(), success);
            if let Err(message) = outcome {
                assert!(message.contains(&original.display().to_string()));
            }
            assert_eq!(fs::read(&original).unwrap(), b"original");
            assert_eq!(fs::read(path).unwrap(), b"new");
        }
    }

    #[test]
    fn recover_interrupted_restores_staged_recording_on_startup() {
        let (dir, source) = fixture();
        let pending = dir.path().join("pending");
        let path = Path::new(&source.canonical_path);
        let staged = path.with_file_name("録画 01 (ClipTrim-interrupted).mp4");
        fs::rename(path, &staged).unwrap();
        atomic_json::write(
            &pending.join("interrupted.json"),
            &PendingRecycle::from_source(&staged, &source),
        )
        .unwrap();

        recover_interrupted(&pending);

        assert!(!staged.exists());
        assert_eq!(fs::read(path).unwrap(), b"original");
        assert!(!pending.join("interrupted.json").exists());
    }
}
