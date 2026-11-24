//! cliptrim-app: GPUI + gpui-kit による画面（docs/rust-rewrite-plan.md §3、
//! design/mock/index.html v3 が画面の正本）。
//!
//! 構成:
//! - [`model`]: 画面の状態と更新（GPUI に依存しない。状態遷移の試験はここ）
//! - [`controller`]: Model と [`Backend`] の受け渡し（GPUI に依存しない）
//! - `ui`: GPUI の描画と入力（Model を描くだけ）
//! - `player`: mpv を子 HWND に埋め込む（prototypes/gpui から移植）
//!
//! 画面から見た口は `Backend` trait にまとめ、試験・U1 では `FakeBackend` に差し替える。
//! 本物の実装（media/storage/cli を組み立てる backend）は U2 で作る。

pub mod backend;
pub mod controller;
pub mod fake;
pub mod model;
pub mod player;
pub mod theme;
pub mod ui;

pub use backend::*;
pub use fake::FakeBackend;
