//! cliptrim-app: GPUI + gpui-kit による画面（docs/rust-rewrite-plan.md §3、
//! design/mock/index.html v3 が画面の正本）。
//!
//! 画面から見た口は `Backend` trait にまとめ、試験・U1 では `FakeBackend` に差し替える。
//! 本物の実装（media/storage/cli を組み立てる backend）は U2 で作る。

pub mod backend;
pub mod fake;
pub mod theme;

pub use backend::*;
pub use fake::FakeBackend;
