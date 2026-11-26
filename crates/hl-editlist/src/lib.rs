mod model;
mod rational;
mod timemap;
mod validate;
mod weights;

pub use model::{
    AnalysisRef, AudioPolicy, Clip, Codec, ColorSpace, Delivery, EditList, Effect, EncoderKind,
    FrameSynthesis, Interpolate, Lut, OutputSettings, Project, SCHEMA_VERSION, SmartRender, Source,
    SourceType, TimeRange, Track, TrackKind,
};
pub use rational::{RationalRate, RationalTime};
pub use timemap::{Ease, SpeedKeyframe, TimeMap};
pub use validate::{ValidationIssue, ValidationReport, validate_editlist};
pub use weights::{Weighting, window_frame_count, window_weights};

/// JSON Schema for the current EditList version.
pub fn json_schema() -> serde_json::Value {
    let schema = schemars::schema_for!(EditList);
    serde_json::to_value(schema).expect("EditList JSON Schema must serialize")
}
