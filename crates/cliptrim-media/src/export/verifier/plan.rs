//! 計画と元動画を結び付け、全クリップの照合が終わるまで保持する。
use super::*;

/// ファイルの書き換えと改名を禁止し、保持中の実体から指紋を計算する。
pub(in crate::export) fn lock_source(plan: &ExportPlan) -> Result<File, String> {
    let source = &plan.source;
    let path = &source.canonical_path;
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ);
    }
    let mut file = options
        .open(path)
        .map_err(|e| format!("元動画を読み取り専用で保持できません: {path}（{e}）"))?;
    #[cfg(windows)]
    let id = win32::read_file(&file).map_err(|e| e.to_string())?;
    #[cfg(not(windows))]
    let id = win32::read(path).map_err(|e| e.to_string())?;
    if (!source.volume_serial.is_empty()
        && !id.volume_serial.eq_ignore_ascii_case(&source.volume_serial))
        || (!source.file_id.is_empty() && !id.file_id.eq_ignore_ascii_case(&source.file_id))
        || id.size != source.size
    {
        return Err("元動画のファイル実体またはサイズが保存計画の作成時と変わっています。".into());
    }
    if !source.sha256.is_empty() {
        if source.sha256.len() != 64
            || !crate::probe::fingerprint::hash_reader(&mut file, None)
                .map_err(|e| e.to_string())?
                .eq_ignore_ascii_case(&source.sha256)
        {
            return Err("元動画の内容指紋が保存計画の作成時と変わっています。".into());
        }
    } else if source.last_write_utc_ticks != 0
        && id
            .last_write_utc_ticks
            .abs_diff(source.last_write_utc_ticks)
            > 10_000
    {
        return Err("元動画の更新時刻が保存計画の作成時と変わっています。".into());
    }
    Ok(file)
}

pub(super) fn build_no_residual_files_check(
    clip: &ExportClip,
    output_path: &str,
) -> VerificationCheck {
    let result = (|| -> std::io::Result<VerificationCheck> {
        let full = full_path(output_path)?;
        let directory = full.parent().map(|p| p.to_path_buf());
        let Some(directory) = directory else {
            return Ok(check(
                VerificationCheckCode::NoResidualFiles,
                true,
                "出力先に残骸はありません",
                0,
            ));
        };
        if !directory.is_dir() {
            return Ok(check(
                VerificationCheckCode::NoResidualFiles,
                true,
                "出力先に残骸はありません",
                0,
            ));
        }

        let range_tag = clip.range_id.simple().to_string();
        let output_full = full.to_string_lossy().to_lowercase();
        let mut residuals = Vec::new();
        for entry in std::fs::read_dir(&directory)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().to_string();
            let Some((prefix, nonce)) = name
                .strip_suffix(".cliptrim-partial.mp4")
                .and_then(|s| s.rsplit_once('.'))
            else {
                continue;
            };
            if !prefix.starts_with('.')
                || !prefix.ends_with(&format!(".{range_tag}"))
                || nonce.len() != 32
                || uuid::Uuid::parse_str(nonce).is_err()
            {
                continue;
            }
            if full_path(entry.path().to_string_lossy().as_ref())
                .map(|p| p.to_string_lossy().to_lowercase() == output_full)
                .unwrap_or(false)
            {
                continue;
            }
            residuals.push(name);
        }
        residuals.sort();
        if residuals.is_empty() {
            Ok(check(
                VerificationCheckCode::NoResidualFiles,
                true,
                "同じ範囲の残骸 partial はありません",
                0,
            ))
        } else {
            Ok(check(
                VerificationCheckCode::NoResidualFiles,
                false,
                truncate(&format!("残骸 partial: {}", residuals.join(", "))),
                residuals.len() as i64,
            ))
        }
    })();
    match result {
        Ok(check) => check,
        Err(error) => check(
            VerificationCheckCode::NoResidualFiles,
            false,
            format!("残骸を確認できません: {error}"),
            1,
        ),
    }
}
