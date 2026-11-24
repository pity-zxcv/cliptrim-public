//! 圧縮 payload の SHA-256 をまとめて計算する（C# `PayloadHashing.cs` の移植）。
//!
//! パケットを 1 件ずつ read すると syscall とファイル位置の移動が支配的になるため、
//! 近接する範囲を 1 つの extent にまとめて大きなブロックで読み、その中を切り出して
//! パケット単位の SHA-256 を並列に計算する。戻り値の並びは入力の並びと同じで、
//! 比較は呼び出し側が ordinal で行う。
//!
//! 読み出しに失敗した範囲は `None` を返す。`None` は「一致」ではなく「取得できなかった」
//! として呼び出し側が不一致に数える（安全側）。

use std::fs::File;
use std::sync::atomic::{AtomicUsize, Ordering};

use sha2::{Digest, Sha256};

/// 読み出す payload の範囲（file offset と bytes。C# `PayloadRange`）。
#[derive(Debug, Clone, Copy)]
pub struct PayloadRange {
    pub position: i64,
    pub size: i32,
}

/// 1 つの extent としてまとめて読む上限（メモリーと read 回数のバランス）。
const MAX_CHUNK_BYTES: i64 = 8 * 1024 * 1024;

/// この隙間までは同じ extent に含める（MP4 の interleave の小さい隙間を埋める）。
const GAP_TOLERANCE_BYTES: i64 = 64 * 1024;

/// 連続する範囲をまとめて読む既定の並列度。
pub fn default_degree_of_parallelism() -> usize {
    let cpus = std::thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(12);
    (cpus / 6).clamp(2, 4)
}

pub fn hash(
    file: &File,
    ranges: &[PayloadRange],
    degree_of_parallelism: usize,
) -> Vec<Option<String>> {
    let mut result: Vec<Option<String>> = vec![None; ranges.len()];
    if ranges.is_empty() {
        return result;
    }

    let mut order: Vec<usize> = (0..ranges.len()).collect();
    order.sort_by_key(|&index| ranges[index].position);

    let chunks = build_chunks(ranges, &order);
    if chunks.is_empty() {
        return result;
    }

    let next_chunk = AtomicUsize::new(0);
    let workers = degree_of_parallelism.max(1).min(chunks.len());
    let gathered: Vec<Vec<(usize, String)>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                scope.spawn(|| {
                    let mut found = Vec::new();
                    loop {
                        let chunk_index = next_chunk.fetch_add(1, Ordering::Relaxed);
                        if chunk_index >= chunks.len() {
                            return found;
                        }
                        hash_chunk(file, ranges, &chunks[chunk_index], &mut found);
                    }
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap_or_default())
            .collect()
    });
    for entries in gathered {
        for (index, hex) in entries {
            result[index] = Some(hex);
        }
    }
    result
}

struct Chunk {
    start: i64,
    length: usize,
    members: Vec<usize>,
}

fn build_chunks(ranges: &[PayloadRange], order: &[usize]) -> Vec<Chunk> {
    let mut chunks = Vec::new();
    let mut members: Vec<usize> = Vec::new();
    let mut start: i64 = 0;
    let mut end: i64 = 0;
    for &index in order {
        let range = ranges[index];
        if range.size <= 0 {
            continue;
        }
        let range_end = range.position + i64::from(range.size);
        if members.is_empty() {
            start = range.position;
            end = range_end;
            members.push(index);
            continue;
        }

        let grows = end.max(range_end) - start;
        if range.position <= end + GAP_TOLERANCE_BYTES && grows <= MAX_CHUNK_BYTES {
            if range_end > end {
                end = range_end;
            }
            members.push(index);
            continue;
        }

        chunks.push(Chunk {
            start,
            length: usize::try_from(end - start).unwrap_or(0),
            members: std::mem::take(&mut members),
        });
        start = range.position;
        end = range_end;
        members.push(index);
    }

    if !members.is_empty() {
        chunks.push(Chunk {
            start,
            length: usize::try_from(end - start).unwrap_or(0),
            members,
        });
    }
    chunks
}

fn hash_chunk(
    file: &File,
    ranges: &[PayloadRange],
    chunk: &Chunk,
    found: &mut Vec<(usize, String)>,
) {
    let mut buffer = vec![0u8; chunk.length];
    let mut filled = 0usize;
    while filled < chunk.length {
        match read_at(
            file,
            &mut buffer[filled..],
            (chunk.start + filled as i64) as u64,
        ) {
            Ok(0) | Err(_) => return,
            Ok(read) => filled += read,
        }
    }

    for &index in &chunk.members {
        let range = ranges[index];
        let offset = match usize::try_from(range.position - chunk.start) {
            Ok(value) => value,
            Err(_) => return,
        };
        let end = offset + range.size as usize;
        if end > chunk.length {
            return;
        }
        let digest = Sha256::digest(&buffer[offset..end]);
        // C# `Convert.ToHexString(...).ToLowerInvariant()` と同じ小文字 hex。
        let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
        found.push((index, hex));
    }
}

#[cfg(windows)]
fn read_at(file: &File, buffer: &mut [u8], offset: u64) -> std::io::Result<usize> {
    use std::os::windows::fs::FileExt;
    file.seek_read(buffer, offset)
}

#[cfg(not(windows))]
fn read_at(file: &File, buffer: &mut [u8], offset: u64) -> std::io::Result<usize> {
    use std::os::unix::fs::FileExt;
    file.read_at(buffer, offset)
}
