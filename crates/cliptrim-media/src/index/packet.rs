//! ffprobe が出力するパケット1件分の生値（C# `PacketDraft` / `PacketIndexFormat`）。

use cliptrim_core::PacketFlags;

/// ffprobe のパケット出力をどう扱うか。既定は CSV。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacketIndexFormat {
    /// `-of csv=p=0`。列は stream_index, pts, dts, duration, size, pos, flags の順。
    Csv = 0,
    /// `-of json`。
    Json = 1,
}

/// ffprobe が出力しているパケット1件分の生値（C# `PacketDraft`）。
#[derive(Debug, Clone)]
pub struct PacketDraft {
    pub stream_index: i32,
    pub pts: Option<i64>,
    pub dts: Option<i64>,
    pub duration: Option<i64>,
    pub size: Option<i64>,
    pub position: Option<i64>,
    pub flags: PacketFlags,
    pub has_stream_index: bool,
}

impl Default for PacketDraft {
    fn default() -> Self {
        Self {
            stream_index: 0,
            pts: None,
            dts: None,
            duration: None,
            size: None,
            position: None,
            flags: PacketFlags::empty(),
            has_stream_index: false,
        }
    }
}

impl PacketDraft {
    /// `K` → Key、`D`（2 文字目）→ Discard（C# `ParseFlags`）。
    pub fn apply_flags(&mut self, flags: &str) {
        let bytes = flags.as_bytes();
        if bytes.is_empty() {
            return;
        }
        if !bytes.is_empty() && bytes[0] == b'K' {
            self.flags |= PacketFlags::KEY;
        }
        if bytes.len() >= 2 && bytes[1] == b'D' {
            self.flags |= PacketFlags::DISCARD;
        }
    }
}
