//! Artifact collection helpers for generated MCP outputs.

use std::path::{Path, PathBuf};

use anyhow::Result;
use rmcp::handler::server::wrapper::Json;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::export_tools::normalized_compare_path;
use crate::tool_support::{ToolError, invalid_input};

fn copy_file_atomically(
    source: &Path,
    destination: &Path,
    overwrite: bool,
) -> std::io::Result<u64> {
    let temp_path = PathBuf::from(format!(
        "{}.tmp-{}",
        destination.to_string_lossy(),
        cliptrim_storage::guid_n()
    ));
    let result = (|| {
        let bytes = std::fs::copy(source, &temp_path)?;
        if let Ok(file) = std::fs::OpenOptions::new().read(true).open(&temp_path) {
            let _ = file.sync_all();
        }
        if overwrite {
            if destination.exists() {
                cliptrim_storage::win32::replace_file(&temp_path, destination)?;
            } else {
                cliptrim_storage::win32::move_file(&temp_path, destination)?;
            }
        } else {
            cliptrim_storage::win32::move_file_no_overwrite(&temp_path, destination)?;
        }
        Ok(bytes)
    })();
    if temp_path.exists() {
        let _ = std::fs::remove_file(&temp_path);
    }
    result
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CopyArtifactsInput {
    /// Files or directories to copy. Relative paths resolve inside the workspace; absolute paths may point at generated artifacts elsewhere.
    pub sources: Vec<String>,
    /// Destination directory. It may be outside the workspace because these are generated artifacts, not authored EditLists.
    pub output_dir: String,
    /// Replace existing files with the same names. Default false: collisions fail before any copy starts.
    pub overwrite: Option<bool>,
}

fn file_name(path: &Path) -> std::result::Result<String, ToolError> {
    path.file_name()
        .and_then(|name| name.to_str())
        .map(str::to_string)
        .ok_or_else(|| {
            invalid_input(
                "sources",
                format!("artifact path '{}' has no file name", path.display()),
                "Pass files or directories with normal file names",
                Some(json!({"code": "invalid_artifact_name"})),
            )
        })
}

fn copy_tree(
    source: &Path,
    destination: &Path,
    copied: &mut Vec<Value>,
    planned: &mut Vec<(PathBuf, PathBuf)>,
) -> std::result::Result<(), ToolError> {
    let metadata = std::fs::symlink_metadata(source).map_err(|error| {
        invalid_input(
            "sources",
            format!("cannot read artifact '{}': {error}", source.display()),
            "Pass readable files or directories returned by MCP tools",
            Some(json!({"code": "artifact_read_failed"})),
        )
    })?;
    if metadata.file_type().is_symlink() {
        return Err(invalid_input(
            "sources",
            format!("symbolic links are not copied: {}", source.display()),
            "Pass the real generated artifact path instead",
            Some(json!({"code": "artifact_symlink"})),
        ));
    }
    if metadata.is_dir() {
        for entry in std::fs::read_dir(source).map_err(|error| {
            invalid_input(
                "sources",
                format!(
                    "cannot list artifact directory '{}': {error}",
                    source.display()
                ),
                "Pass a readable generated artifact directory",
                Some(json!({"code": "artifact_read_failed"})),
            )
        })? {
            let entry = entry.map_err(|error| {
                invalid_input(
                    "sources",
                    format!(
                        "cannot list artifact directory '{}': {error}",
                        source.display()
                    ),
                    "Pass a readable generated artifact directory",
                    Some(json!({"code": "artifact_read_failed"})),
                )
            })?;
            copy_tree(
                &entry.path(),
                &destination.join(entry.file_name()),
                copied,
                planned,
            )?;
        }
        return Ok(());
    }
    if !metadata.is_file() {
        return Err(invalid_input(
            "sources",
            format!("artifact is not a regular file: {}", source.display()),
            "Pass regular generated files or directories",
            Some(json!({"code": "invalid_artifact_type"})),
        ));
    }
    planned.push((source.to_path_buf(), destination.to_path_buf()));
    if planned.len() > 2_000 {
        return Err(invalid_input(
            "sources",
            "copy_artifacts is limited to 2000 files per call",
            "Copy a smaller artifact directory or call copy_artifacts in batches",
            Some(json!({"code": "copy_batch_too_large"})),
        ));
    }
    copied.push(json!({
        "sourcePath": source.to_string_lossy(),
        "outputPath": destination.to_string_lossy(),
        "bytes": metadata.len(),
    }));
    Ok(())
}

pub(crate) fn copy_artifacts_response(
    input: CopyArtifactsInput,
    read_path: impl Fn(&str) -> Result<PathBuf>,
    artifact_write_path: impl Fn(&str) -> Result<PathBuf>,
) -> std::result::Result<Json<Value>, ToolError> {
    if input.sources.is_empty() || input.sources.len() > 200 {
        return Err(invalid_input(
            "sources",
            "sources must contain 1..=200 entries",
            "Pass generated files or artifact directories returned by MCP tools",
            Some(json!({"code": "invalid_copy_batch_size"})),
        ));
    }
    let output_dir = artifact_write_path(&input.output_dir).map_err(|error| {
        invalid_input(
            "outputDir",
            error.to_string(),
            "Pass a writable destination directory for generated artifacts",
            Some(json!({"code": "invalid_output_dir"})),
        )
    })?;
    let overwrite = input.overwrite.unwrap_or(false);
    let mut entries = Vec::new();
    let mut planned = Vec::new();
    for source_input in &input.sources {
        let source = read_path(source_input).map_err(|error| {
            invalid_input(
                "sources",
                error.to_string(),
                "Pass existing artifact files or directories",
                Some(json!({"code": "artifact_not_found"})),
            )
        })?;
        let destination = output_dir.join(file_name(&source)?);
        copy_tree(&source, &destination, &mut entries, &mut planned)?;
    }
    if !overwrite
        && let Some((_, destination)) = planned.iter().find(|(_, destination)| destination.exists())
    {
        return Err(invalid_input(
            "outputDir",
            format!("destination '{}' already exists", destination.display()),
            "Choose an empty outputDir or pass overwrite=true when replacing copied artifacts is intended; no copy was started",
            Some(json!({"code": "copy_destination_exists", "atomic": true, "written": false})),
        ));
    }
    let mut seen_destinations = std::collections::HashSet::new();
    for (source, destination) in &planned {
        let src_key = normalized_compare_path(source);
        let dst_key = normalized_compare_path(destination);
        if src_key == dst_key {
            return Err(invalid_input(
                "outputDir",
                format!(
                    "destination '{}' is the same file as source '{}'",
                    destination.display(),
                    source.display()
                ),
                "Choose a different outputDir; source artifacts are not copied onto themselves",
                Some(
                    json!({"code": "copy_source_equals_destination", "atomic": true, "written": false}),
                ),
            ));
        }
        if !seen_destinations.insert(dst_key) {
            return Err(invalid_input(
                "sources",
                format!(
                    "multiple sources would copy to the same destination: '{}'",
                    destination.display()
                ),
                "Pass distinct artifact names or copy them in separate calls; no copy was started",
                Some(json!({"code": "copy_destination_exists", "atomic": true, "written": false})),
            ));
        }
    }
    std::fs::create_dir_all(&output_dir).map_err(|error| {
        invalid_input(
            "outputDir",
            format!(
                "cannot create output directory '{}': {error}",
                output_dir.display()
            ),
            "Check destination permissions",
            Some(json!({"code": "output_directory_failed"})),
        )
    })?;
    let mut copied = Vec::new();
    let mut total_bytes = 0u64;
    for (source, destination) in &planned {
        if let Some(parent) = destination.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                invalid_input(
                    "outputDir",
                    format!(
                        "cannot create output directory '{}': {error}",
                        parent.display()
                    ),
                    "Check destination permissions",
                    Some(json!({"code": "output_directory_failed"})),
                )
            })?;
        }
        let bytes = copy_file_atomically(source, destination, overwrite).map_err(|error| {
            invalid_input(
                "outputDir",
                format!("copy '{}' to '{}' failed: {error}", source.display(), destination.display()),
                "Check destination free space and permissions; earlier files in this batch may already have been copied",
                Some(json!({"code": "artifact_copy_failed", "retryable": true})),
            )
        })?;
        total_bytes = total_bytes.saturating_add(bytes);
        copied.push(json!({
            "sourcePath": source.to_string_lossy(),
            "outputPath": destination.to_string_lossy(),
            "bytes": bytes,
        }));
    }
    Ok(Json(json!({
        "copied": true,
        "outputDir": output_dir.to_string_lossy(),
        "fileCount": copied.len(),
        "totalBytes": total_bytes,
        "files": copied,
        "plannedFiles": entries,
    })))
}
