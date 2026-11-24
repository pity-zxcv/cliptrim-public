//! mpv 再生（C# `ClipTrim.Media.Playback`）。
//!
//! - [`options`]: 起動条件（--wid 埋め込み・hwdec・タイムアウト）。
//! - [`ipc`]: 名前付きパイプ JSON IPC。要求 ID 対応付け・段階別タイムアウト・
//!   切断検知・読み取りスレッドからのイベント配信。
//! - [`controller`]: 再生制御。`observe_property` のイベント駆動で位置を通知する
//!   （ポーリングではない）。音量・消音は mpv の volume / mute プロパティ
//!   （出力ファイルには影響しない）。

mod controller;
mod ipc;
mod options;

pub use controller::{MpvPlaybackController, PlaybackRecoveryKind, PositionHandler, StateHandler};
pub use ipc::{MpvCommandResult, MpvEvent, MpvIpcClient, flag, ipc_request_stage, to_pipe_name};
pub use options::MpvLaunchOptions;
