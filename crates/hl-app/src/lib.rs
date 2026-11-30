//! Highlight editor GUI crate.
//!
//! `model` is deliberately independent of GPUI: placement, trimming, splitting,
//! timeMap editing, persistence, and undo/redo are unit-tested there.

pub mod accessibility;
pub mod analysis;
pub mod app;
pub mod background;
pub mod frame;
pub mod kill_review;
#[path = "media/media.rs"]
pub mod media;
#[path = "media/media_key.rs"]
pub mod media_key;
pub mod model;
#[path = "media/preview_audio.rs"]
pub mod preview_audio;
pub mod startup;
pub mod theme;
pub mod ui;
pub mod ui_prefs;
mod util;
