//! Highlight editor GUI crate.
//!
//! `model` is deliberately independent of GPUI: placement, trimming, splitting,
//! timeMap editing, persistence, and undo/redo are unit-tested there.

pub mod analysis;
pub mod app;
pub mod media;
pub mod model;
pub mod player;
pub mod preview_audio;
pub(crate) mod qpc;
pub mod theme;
pub mod ui;
