//! Highlight editor GUI crate.
//!
//! `model` is deliberately independent of GPUI: placement, trimming, splitting,
//! timeMap editing, persistence, and undo/redo are unit-tested there.

pub mod analysis;
pub mod app;
pub mod frame;
pub mod kill_review;
pub mod media;
pub mod media_key;
pub mod model;
pub mod preview_audio;
pub(crate) mod qpc;
pub mod startup;
pub mod theme;
pub mod ui;
