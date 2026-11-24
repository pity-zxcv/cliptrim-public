//! `ffprobe -show_packets -of csv=p=0` の標準出力を逐次解析する
//! （C# `PacketCsvStreamReader`）。
//!
//! 先頭 7 列（stream_index, pts, dts, duration, size, pos, flags）を読み、
//! 8 列目以降（side data 例: "Skip Samples"）は読み飛ばす。
//! 想定と違う出力では黙って誤った索引を作らず `MediaToolException` 相当を投げる。
//! 引用符 `"..."` は区切り判定にだけ考慮する。

use crate::error::{MediaError, MediaResult};
use crate::index::packet::PacketDraft;

/// 索引に使う列数。8 列目以降は side data として読み飛ばす。
const FIELD_COUNT: usize = 7;

const INITIAL_BUFFER_SIZE: usize = 128 * 1024;

/// バッファを再利用しながら逐次解析するリーダー。
pub struct PacketCsvStreamReader {
    buffer: Vec<u8>,
    filled: usize,
    lines_read: i64,
}

impl Default for PacketCsvStreamReader {
    fn default() -> Self {
        Self::new()
    }
}

impl PacketCsvStreamReader {
    pub fn new() -> Self {
        Self {
            buffer: vec![0; INITIAL_BUFFER_SIZE],
            filled: 0,
            lines_read: 0,
        }
    }

    /// 未解析データを残したまま書き込み可能領域を返す。
    pub fn get_write_memory(&mut self, minimum_size: usize) -> &mut [u8] {
        if self.buffer.len() - self.filled < minimum_size {
            let required = (self.buffer.len() * 2).max(self.filled + minimum_size);
            self.buffer.resize(required, 0);
        }
        &mut self.buffer[self.filled..]
    }

    /// 使った領域を後退させる（先読みの取り消し用）。
    pub fn advance(&mut self, count: usize) {
        self.filled += count;
    }

    pub fn pending_bytes(&self) -> usize {
        self.filled
    }

    /// 改行まで解析する。パケット1件を読み終えるたびに `on_packet` を呼ぶ。
    pub fn parse(
        &mut self,
        is_final_block: bool,
        on_packet: &mut dyn FnMut(PacketDraft),
    ) -> MediaResult<()> {
        if self.filled == 0 {
            return Ok(());
        }

        let mut consumed = 0usize;
        while consumed < self.filled {
            let mut line_end = find_line_end(&self.buffer[consumed..self.filled]);
            if line_end < 0 {
                if !is_final_block {
                    break;
                }
                // 最終行が改行で終わっていない場合は行として扱う。
                line_end = (self.filled - consumed) as isize;
            }
            let line_end = line_end as usize;
            let mut line = &self.buffer[consumed..consumed + line_end];
            if !line.is_empty() && line[line.len() - 1] == b'\r' {
                line = &line[..line.len() - 1];
            }
            // `line` は self.buffer を借りるため、&mut self を取る parse_line の
            // 呼び出し前に所有へ写す（1 行は数十バイト程度）。
            let line_owned = line.to_vec();
            self.parse_line(&line_owned, on_packet)?;
            consumed += line_end;
            if consumed < self.filled && self.buffer[consumed] == b'\n' {
                consumed += 1;
            }
        }

        if consumed > 0 {
            let remaining = self.filled - consumed;
            self.buffer.copy_within(consumed..self.filled, 0);
            self.filled = remaining;
        }
        Ok(())
    }

    /// 引用符の中の改行を無視して行の終わり（改行の位置）を返す。
    fn parse_line(
        &mut self,
        line: &[u8],
        on_packet: &mut dyn FnMut(PacketDraft),
    ) -> MediaResult<()> {
        if line.is_empty() {
            return Ok(());
        }
        self.lines_read += 1;

        let mut starts = [0usize; FIELD_COUNT];
        let mut lengths = [0usize; FIELD_COUNT];
        let mut fields = 0usize;
        let mut in_quotes = false;
        let mut field_start = 0usize;
        for i in 0..=line.len() {
            if i < line.len() {
                let value = line[i];
                if value == b'"' {
                    in_quotes = !in_quotes;
                    continue;
                }
                if value != b',' || in_quotes {
                    continue;
                }
            }

            if fields < FIELD_COUNT {
                starts[fields] = field_start;
                lengths[fields] = i - field_start;
            }
            fields += 1;
            field_start = i + 1;
        }

        if fields < FIELD_COUNT {
            return Err(MediaError::tool(format!(
                "ffprobe の CSV 出力の列数が想定（{FIELD_COUNT}）より少なくなりました（{} 行目、{fields} 列）。\
                 ffprobe の出力形式が変わった可能性があります。",
                self.lines_read
            )));
        }

        let mut draft = PacketDraft::default();
        if let Some(stream_index) =
            parse_i64(&line[starts[0]..starts[0] + lengths[0]]).and_then(|v| i32::try_from(v).ok())
        {
            draft.stream_index = stream_index;
            draft.has_stream_index = true;
        }
        draft.pts = parse_i64(&line[starts[1]..starts[1] + lengths[1]]);
        draft.dts = parse_i64(&line[starts[2]..starts[2] + lengths[2]]);
        draft.duration = parse_i64(&line[starts[3]..starts[3] + lengths[3]]);
        draft.size = parse_i64(&line[starts[4]..starts[4] + lengths[4]]);
        draft.position = parse_i64(&line[starts[5]..starts[5] + lengths[5]]);

        let flags = &line[starts[6]..starts[6] + lengths[6]];
        if !flags.is_empty() {
            if !flags.is_empty() && flags[0] == b'K' {
                draft.flags |= cliptrim_core::PacketFlags::KEY;
            }
            if flags.len() >= 2 && flags[1] == b'D' {
                draft.flags |= cliptrim_core::PacketFlags::DISCARD;
            }

            if flags.len() > 4 {
                return Err(MediaError::tool(
                    "ffprobe の CSV 出力の flags 列が想定より長くなりました。出力形式が変わった可能性があります。",
                ));
            }

            for &value in flags {
                let is_upper = value.is_ascii_uppercase();
                if is_upper || value == b'_' {
                    continue;
                }
                return Err(MediaError::tool(
                    "ffprobe の CSV 出力の flags 列に想定外の文字がありました。出力形式が変わった可能性があります。",
                ));
            }
        }

        on_packet(draft);
        Ok(())
    }
}

/// 引用符の中の改行を無視して、改行の位置を返す。見つからなければ -1。
fn find_line_end(span: &[u8]) -> isize {
    let mut in_quotes = false;
    for (i, &value) in span.iter().enumerate() {
        if value == b'"' {
            in_quotes = !in_quotes;
            continue;
        }
        if value == b'\n' && !in_quotes {
            return i as isize;
        }
    }
    -1
}

/// 数値列を読む。空列は「値なし」として None を返す。
fn parse_i64(field: &[u8]) -> Option<i64> {
    if field.is_empty() {
        return None;
    }
    let text = std::str::from_utf8(field).ok()?.trim();
    if text.is_empty() {
        return None;
    }
    text.parse::<i64>().ok()
}
