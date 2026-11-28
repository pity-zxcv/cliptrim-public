mod density;
mod effects;
mod model;
mod paths;
mod rational;
mod smart;
mod style;
mod timemap;
mod validate;
mod weights;

pub use density::{EffectDensity, effect_density};
pub use effects::{TransformSample, evaluate_effect, evaluate_effects};
pub use model::{
    AnalysisRef, AudioPolicy, AudioTrack, Clip, Codec, ColorSpace, Delivery, DuckingRegion,
    EditList, Effect, EncoderKind, EncoderQuality, FrameSynthesis, Interpolate, Lut, Marker,
    MarkerKind, OutputSettings, OutputTransfer, Project, PunchKind, SCHEMA_VERSION, ShakeParams,
    SmartRender, Source, SourceType, TimeRange, Track, TrackKind,
};
pub use paths::{absolutize_editlist_paths, rebase_editlist_paths, resolve_editlist_path};
pub use rational::{RationalRate, RationalTime};
pub use smart::{
    SmartRenderBlock, SmartRenderBlockReason, SmartRenderClipDecision, SmartRenderEvaluation,
    SmartRenderSourceInfo, evaluate_smart_render,
};
pub use style::{
    EffectBudget, GradeEffectBudget, HighlightStyle, HighlightStyleLibrary, ImpactStyle, KillGrade,
    STYLE_SCHEMA_VERSION, SpeedCurveStyle, StyleApplication, StyleError, StyleTarget,
    apply_style_to_editlist, builtin_style_library, load_style_library, parse_style_library,
    resolve_style_paths, save_style_library, serialize_style_library, validate_style_library,
};
pub use timemap::{Ease, SpeedKeyframe, TimeMap};
pub use validate::{ValidationIssue, ValidationReport, validate_editlist};
pub use weights::{Weighting, window_frame_count, window_weights};

/// JSON Schema for the current EditList version.
pub fn json_schema() -> serde_json::Value {
    let schema = schemars::schema_for!(EditList);
    serde_json::to_value(schema).expect("EditList JSON Schema must serialize")
}
