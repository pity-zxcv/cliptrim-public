//! cliptrim-app: GPUI + gpui-kit による画面（docs/rust-rewrite-plan.md §3、
//! design/mock/index.html v3 が画面の正本）。
//!
//! 構成:
//! - [`model`]: 画面の状態と更新（GPUI に依存しない。状態遷移の試験はここ）
//! - [`controller`]: Model と [`Backend`] の受け渡し（GPUI に依存しない）
//! - `ui`: GPUI の描画と入力（Model を描くだけ）
//! - `player`: mpv を子 HWND に埋め込む（prototypes/gpui から移植）
//!
//! - [`real`]: 本物の Backend（media / storage / learn / pipeline を組み立てる。U2）
//!
//! 画面から見た口は `Backend` trait にまとめ、試験・画面の場面づくりでは `FakeBackend` に差し替える。

pub mod backend;
pub mod controller;
pub mod estimate;
pub mod fake;
pub mod model;
pub mod player;
pub mod real;
mod recording;
pub mod review;
pub mod ui;

pub use backend::*;
pub use fake::FakeBackend;
pub use real::RealBackend;

mod presentation;
pub use presentation::tl;
pub use ui::{frame, theme, ui_prefs};
mod queries;
