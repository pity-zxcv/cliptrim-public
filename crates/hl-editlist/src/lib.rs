mod density;
mod draft;
mod effects;
mod layout;
mod model;
mod operations;
mod paths;
mod rational;
mod smart;
mod style;
mod timemap;
mod validate;
mod weights;

pub use density::{EffectDensity, effect_density};
pub use draft::{
    AutoDraftAnalysis, AutoDraftCandidate, AutoDraftCandidateStatus, AutoDraftClipPlan,
    AutoDraftError, AutoDraftEvent, AutoDraftOptions, AutoDraftPlan, build_auto_draft,
};
pub use effects::{TransformSample, evaluate_effect, evaluate_effects, evaluate_transition};
pub use layout::{
    TimelineFrameLayout, clip_output_duration, clip_start_times, timeline_duration,
    timeline_frame_layout, transition_after_clip,
};
pub use model::{
    AnalysisRef, AudioPolicy, AudioTrack, Clip, Codec, ColorSpace, Delivery, DeliveryAspect,
    DeliveryMode, DuckingRegion, EditList, Effect, EncoderKind, EncoderQuality, FrameSynthesis,
    Interpolate, Lut, Marker, MarkerKind, OutputSettings, OutputTransfer, Project, PunchKind,
    SCHEMA_VERSION, SfxEvent, SfxKind, ShakeParams, SmartRender, Source, SourceType, TimeRange,
    Track, TrackKind, TransitionEdge, TransitionKind, TransitionSegmentProgress,
    editlist_has_audio,
};
pub use operations::{
    BeatImportResult, EditOperationError, EventAlignmentResult, EventClipPlacement, MAX_SPEED,
    MIN_SPEED, TIME_RATE, align_clip_event_to_output_time, create_clip_for_event,
    import_beat_markers, nearest_marker_time, output_clip_durations, rational_time,
    source_time_to_output,
};
pub use paths::{
    absolutize_editlist_paths, editlist_path_text, normalize_editlist_path_text,
    rebase_editlist_paths, relative_editlist_path, resolve_editlist_path,
};
pub use rational::{RationalRate, RationalTime};
pub use smart::{
    SmartRenderBlock, SmartRenderBlockReason, SmartRenderClipDecision, SmartRenderEvaluation,
    SmartRenderSourceInfo, evaluate_smart_render,
};
pub use style::{
    EffectBudget, GradeEffectBudget, HighlightStyle, HighlightStyleLibrary, ImpactStyle, KillGrade,
    STYLE_SCHEMA_VERSION, SpeedCurveStyle, StyleApplication, StyleError, StyleSfx, StyleTarget,
    StyleTransition, apply_style_to_editlist, builtin_style_library, load_style_library,
    parse_style_library, resolve_style_paths, save_style_library, serialize_style_library,
    validate_style_library,
};
pub use timemap::{Ease, SpeedKeyframe, TimeMap};
pub use validate::{
    ValidationIssue, ValidationMode, ValidationReport, validate_editlist,
    validate_editlist_for_editing, validate_editlist_with_mode,
};
pub use weights::{Weighting, window_frame_count, window_weights};

/// JSON Schema for the current EditList version.
pub fn json_schema() -> serde_json::Value {
    let schema = schemars::schema_for!(EditList);
    serde_json::to_value(schema).expect("EditList JSON Schema must serialize")
}
