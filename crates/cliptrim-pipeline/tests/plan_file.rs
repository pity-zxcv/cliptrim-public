//! `plan_file`（C# `PlanFile`）の読み書きの試験。実素材・ffmpeg は使わない。

mod common;

use cliptrim_pipeline::plan_file;
use common::{TestWorkspace, create_synthetic_plan};

#[test]
fn load_accepts_utf8_bom() {
    // BOM 付き UTF-8 で保存された計画も読める（C# File.ReadAllText と同じ扱い）。
    let workspace = TestWorkspace::new();
    let plan = create_synthetic_plan(&workspace, "bom");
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
