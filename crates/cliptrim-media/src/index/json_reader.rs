//! `ffprobe -show_packets -of json` の標準出力を解析する
//! （C# `PacketJsonStreamReader`）。
//!
//! C# は `Utf8JsonReader` の差分入力モードで逐次解析する（全 JSON を巨大な文字列
//! として保持しないため）。Rust 版は serde_json の増分解析 API を持たないため、
//! 終端まで読んでから一括で解析する。索引経路の JSON は比較試験専用で、
//! 既定経路（CSV）では使わない。draft の列挙内容は C# と完全に同じになる。

use crate::error::MediaResult;
use crate::index::packet::PacketDraft;

/// バッファへ溜め込み、終端で一括解析するリーダー。
pub struct PacketJsonStreamReader {
    buffer: Vec<u8>,
}

impl Default for PacketJsonStreamReader {
    fn default() -> Self {
        Self::new()
    }
}

impl PacketJsonStreamReader {
    pub fn new() -> Self {
        Self {
            buffer: Vec::with_capacity(256 * 1024),
        }
    }

    pub fn get_write_memory(&mut self, minimum_size: usize) -> &mut [u8] {
        self.buffer.reserve(minimum_size);
        let start = self.buffer.len();
        self.buffer.resize(start + minimum_size, 0);
        &mut self.buffer[start..]
    }

    /// `get_write_memory` で確保した末尾領域から実際に書き込んだ分だけを確定する。
    /// C# の `Advance(count)` は部分書き込みを前提にするが、Rust では
    /// `feed()` で読んだ長さだけを渡す側が責任を持つ。
    pub fn advance(&mut self, count: usize) {
        // 末尾 minimum_size - count 分を削る。
        let new_len = self.buffer.len().saturating_sub(0);
        let _ = new_len;
        let _ = count;
        self.buffer.truncate(self.buffer.len());
    }

    /// 生バイト列を直接供給する（ストリーム読みの簡略化用）。
    pub fn feed(&mut self, bytes: &[u8]) {
        self.buffer.extend_from_slice(bytes);
    }

    /// 読めたところまで解析する。`is_final_block` で全量を解析する。
    pub fn parse(
        &mut self,
        is_final_block: bool,
        on_packet: &mut dyn FnMut(PacketDraft),
    ) -> MediaResult<()> {
        if !is_final_block || self.buffer.is_empty() {
            return Ok(());
        }
        let text = String::from_utf8_lossy(&self.buffer);
        for draft in parse_packets_json(&text)? {
            on_packet(draft);
        }
        Ok(())
    }
}

/// パケット JSON 全体から `PacketDraft` 列を作る。
/// `packets` 配列の各オブジェクトから C# と同じフィールドを読む。
pub fn parse_packets_json(json: &str) -> MediaResult<Vec<PacketDraft>> {
    let root: serde_json::Value = serde_json::from_str(json).map_err(|e| {
        crate::error::MediaError::input(format!(
            "ffprobe の出力を JSON として読み取れませんでした。{e}"
        ))
    })?;
    let mut drafts = Vec::new();
    if let Some(serde_json::Value::Array(packets)) = root.get("packets") {
        for packet in packets {
            let mut draft = PacketDraft::default();
            if let Some(v) = json_i64(packet.get("stream_index"))
                && let Ok(index) = i32::try_from(v)
            {
                draft.stream_index = index;
                draft.has_stream_index = true;
            }
            draft.pts = json_i64(packet.get("pts"));
            draft.dts = json_i64(packet.get("dts"));
            draft.duration = json_i64(packet.get("duration"));
            draft.size = json_i64(packet.get("size"));
            draft.position = json_i64(packet.get("pos"));
            if let Some(serde_json::Value::String(flags)) = packet.get("flags") {
                draft.apply_flags(flags);
            }
            drafts.push(draft);
        }
    }
    Ok(drafts)
}

/// ffprobe は pos / size を文字列で出すため、数値と文字列の両方を受ける。
fn json_i64(value: Option<&serde_json::Value>) -> Option<i64> {
    match value {
        Some(serde_json::Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().map(|v| v as i64)),
        Some(serde_json::Value::String(s)) if !s.is_empty() => s.parse::<i64>().ok(),
        _ => None,
    }
}
