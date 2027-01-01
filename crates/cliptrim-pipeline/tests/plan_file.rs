//! `plan_file`（C# `PlanFile`）の読み書きの試験。実素材・ffmpeg は使わない。

mod common;

use cliptrim_pipeline::plan_file;
use common::{TestWorkspace, create_synthetic_plan};

#[test]
fn new_plan_never_replaces_an_existing_file() {
    let workspace = TestWorkspace::new();
    let plan = create_synthetic_plan(&workspace, "new");
    let path = workspace.root.join("new.JSON");
    let path = path.to_str().unwrap();
    plan_file::save_new(path, &plan).unwrap();
    std::fs::write(path, b"keep").unwrap();
    assert!(plan_file::save_new(path, &plan).is_err());
    assert_eq!(std::fs::read(path).unwrap(), b"keep");
}

#[test]
fn plan_publish_loses_a_creation_race_without_replacing_the_winner() {
    use cliptrim_storage::atomic_json;
    let workspace = TestWorkspace::new();
    let plan = create_synthetic_plan(&workspace, "race");
    let path = workspace.root.join("race.json");
    let winner = path.clone();
    atomic_json::set_temp_stream_factory(Some(std::sync::Arc::new(move |temp| {
        if temp.parent() == winner.parent() {
            std::fs::write(&winner, b"first writer")?;
        }
        atomic_json::open_exclusive_write(temp)
            .map(|file| Box::new(file) as Box<dyn atomic_json::TempWrite>)
    })));
    let result = plan_file::save_new(path.to_str().unwrap(), &plan);
    atomic_json::set_temp_stream_factory(None);
    assert!(result.is_err());
    assert_eq!(std::fs::read(path).unwrap(), b"first writer");
}

#[test]
fn load_rejects_repeated_range_even_with_different_names() {
    let workspace = TestWorkspace::new();
    let mut plan = create_synthetic_plan(&workspace, &uuid::Uuid::new_v4().to_string());
    let mut second = plan.clips[0].clone();
    second.output_file_name = "other.mp4".into();
    plan.clips.push(second);
    let path = workspace.root.join("plan.json");
    let path = path.to_str().unwrap();
    plan_file::save(path, &plan).unwrap();
    assert!(plan_file::load(path).unwrap_err().contains("rangeId"));
}

#[test]
fn load_accepts_utf8_bom() {
    // BOM 付き UTF-8 で保存された計画も読める（C# File.ReadAllText と同じ扱い）。
    let workspace = TestWorkspace::new();
    let plan = create_synthetic_plan(&workspace, &uuid::Uuid::new_v4().to_string());
    let path = workspace
        .root
        .join("plan.json")
        .to_string_lossy()
        .into_owned();
    plan_file::save(&path, &plan).unwrap();

    let mut bytes = std::fs::read(&path).unwrap();
    bytes.splice(0..0, [0xEF, 0xBB, 0xBF]);
    std::fs::write(&path, &bytes).unwrap();

    let loaded = plan_file::load(&path).unwrap();
    assert_eq!(plan.plan_id, loaded.plan_id);
    assert_eq!(plan.clips.len(), loaded.clips.len());
    assert_eq!(plan.source.sha256, loaded.source.sha256);
}

#[test]
fn load_refuses_invalid_keys_and_overflow_before_export() {
    let workspace = TestWorkspace::new();
    let valid = create_synthetic_plan(&workspace, &uuid::Uuid::new_v4().to_string());
    let path = workspace.root.join("invalid.json");
    let reject = |plan: &cliptrim_core::ExportPlan| {
        plan_file::save(path.to_str().unwrap(), plan).unwrap();
        assert!(plan_file::load(path.to_str().unwrap()).is_err());
    };
    for id in ["", " ", "not-a-guid"] {
        let mut plan = valid.clone();
        plan.plan_id = id.into();
        reject(&plan);
    }
    let mut plan = valid.clone();
    plan.clips[0].video.first_ordinal = i32::MAX;
    reject(&plan);
    let mut plan = valid.clone();
    plan.clips[0].video_in_pts = i64::MIN;
    reject(&plan);
    let mut plan = valid;
    plan.clips[0].estimated_bytes = i64::MAX;
    let mut second = plan.clips[0].clone();
    second.range_id = uuid::Uuid::new_v4();
    plan.clips.push(second);
    reject(&plan);
}

#[test]
fn concurrent_replay_reserves_distinct_receipt_keys() {
    let workspace = TestWorkspace::new();
    let services =
        cliptrim_pipeline::services::ExportServices::new(workspace.paths.clone()).unwrap();
    let mut first = create_synthetic_plan(&workspace, &uuid::Uuid::new_v4().to_string());
    let mut other = first.clone();
    let lease = services.reserve_plan_id(&mut first).unwrap();
    let _other_lease = services.reserve_plan_id(&mut other).unwrap();
    assert_ne!(first.plan_id, other.plan_id);
    drop(lease);
    let mut retry = first.clone();
    let _retry_lease = services.reserve_plan_id(&mut retry).unwrap();
    assert_eq!(first.plan_id, retry.plan_id);
}
