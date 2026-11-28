mod effects;
mod model;
mod paths;
mod rational;
mod smart;
mod timemap;
mod validate;
mod weights;

pub use effects::{TransformSample, evaluate_effect, evaluate_effects};
pub use model::{
    AnalysisRef, AudioPolicy, AudioTrack, Clip, Codec, ColorSpace, Delivery, DuckingRegion,
    EditList, Effect, EncoderKind, FrameSynthesis, Interpolate, Lut, Marker, MarkerKind,
    OutputSettings, OutputTransfer, Project, PunchKind, SCHEMA_VERSION, ShakeParams, SmartRender,
    Source, SourceType, TimeRange, Track, TrackKind,
};
pub use paths::{absolutize_editlist_paths, rebase_editlist_paths, resolve_editlist_path};
pub use rational::{RationalRate, RationalTime};
pub use smart::{
    SmartRenderBlock, SmartRenderBlockReason, SmartRenderClipDecision, SmartRenderEvaluation,
    SmartRenderSourceInfo, evaluate_smart_render,
};
pub use timemap::{Ease, SpeedKeyframe, TimeMap};
pub use validate::{ValidationIssue, ValidationReport, validate_editlist};
pub use weights::{Weighting, window_frame_count, window_weights};

/// JSON Schema for the current EditList version.
pub fn json_schema() -> serde_json::Value {
    let schema = schemars::schema_for!(EditList);
    serde_json::to_value(schema).expect("EditList JSON Schema must serialize")
}
