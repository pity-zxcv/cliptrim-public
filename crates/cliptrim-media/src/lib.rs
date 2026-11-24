//! cliptrim-media: MP4 読み取り（shiguredo_mp4）・パケット索引・適格性・
//! 無劣化書き出し（ffmpeg.exe `-c copy`）・検証・強検証・mpv IPC・
//! サムネイル・波形・音声特徴（symphonia）。
//!
//! R0 では枠だけ。実装は R3（読み取り）・R4（書き出し・検証）・R5（再生・特徴）で行う
//! （docs/rust-rewrite-plan.md §5）。feature の予約:
//! - `tools-cli`（既定予定）: ffmpeg/ffprobe/mpv を子プロセスで使う経路
//! - `rust-mux`: shiguredo_mp4 mux 経路（実験。差分試験で一致してから）
//! - `rust-hevc`: rust_h265 デコード（実験。境界単発のみ）
