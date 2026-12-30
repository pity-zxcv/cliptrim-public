//! 全ファイルの SHA-256（C# `ClipTrim.Media.Probe.FileFingerprint`）。
//! 必要な場面だけ全読みする。ストリーミングで読み、進捗を報告する。

use std::io::Read;

use sha2::{Digest, Sha256};

use crate::error::{MediaError, MediaResult};

/// 指紋未計算の印（C# `FileFingerprint.NotComputed`）。
pub const NOT_COMPUTED: &str = "";

const BUFFER_SIZE: usize = 256 * 1024;

/// ファイル全体を読んで SHA-256 を計算する。`progress` には読み済みバイト数を渡す。
pub fn compute_sha256(
    path: &str,
    mut progress: Option<&mut dyn FnMut(i64)>,
) -> MediaResult<String> {
    let mut file = std::fs::File::open(path)
        .map_err(|e| MediaError::input(format!("ファイルを開けませんでした: {path}（{e}）")))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; BUFFER_SIZE];
    let mut total: i64 = 0;
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        total += read as i64;
        if let Some(report) = progress.as_deref_mut() {
            report(total);
        }
    }
    Ok(hex_lower(&hasher.finalize()))
}

pub fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        text.push(HEX[(byte >> 4) as usize] as char);
        text.push(HEX[(byte & 0x0f) as usize] as char);
    }
    text
}
