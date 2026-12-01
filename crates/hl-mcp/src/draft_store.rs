//! Workspace-persisted preview drafts.
//!
//! Preview tokens are only accepted while their record exists inside the MCP
//! workspace. This lets a token-only adoption survive an MCP server restart
//! without making an unauthenticated hash token a capability outside its TTL.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use cliptrim_storage::atomic_json;
use serde::{Deserialize, Serialize};

use crate::tool_support::StoredDraft;

pub(crate) const PREVIEW_DRAFT_TTL_SECONDS: u64 = 24 * 60 * 60;
const PREVIEW_DRAFT_SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredDraftRecord {
    schema_version: u32,
    token: String,
    created_at_unix_seconds: u64,
    expires_at_unix_seconds: u64,
    draft: StoredDraft,
}

#[derive(Clone, Debug)]
pub(crate) enum PreviewDraftLookup {
    Missing,
    Expired {
        expires_at_unix_seconds: u64,
    },
    Found {
        draft: Box<StoredDraft>,
        expires_at_unix_seconds: u64,
    },
}

pub(crate) fn unix_seconds_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn token_file_name(token: &str) -> Option<String> {
    (token.len() >= 16 && token.len() <= 128 && token.chars().all(|ch| ch.is_ascii_hexdigit()))
        .then(|| format!("{token}.json"))
}

pub(crate) fn preview_draft_dir(workspace: &Path) -> PathBuf {
    workspace.join("previews").join("drafts")
}

pub(crate) fn persist_preview_draft(
    workspace: &Path,
    token: &str,
    draft: &StoredDraft,
) -> Result<(PathBuf, u64)> {
    let file_name = token_file_name(token).context("preview token is not a safe file name")?;
    let now = unix_seconds_now();
    let expires = now.saturating_add(PREVIEW_DRAFT_TTL_SECONDS);
    let path = preview_draft_dir(workspace).join(file_name);
    atomic_json::write(
        &path,
        &StoredDraftRecord {
            schema_version: PREVIEW_DRAFT_SCHEMA_VERSION,
            token: token.to_string(),
            created_at_unix_seconds: now,
            expires_at_unix_seconds: expires,
            draft: draft.clone(),
        },
    )?;
    Ok((path, expires))
}

pub(crate) fn load_preview_draft(workspace: &Path, token: &str) -> PreviewDraftLookup {
    let Some(file_name) = token_file_name(token) else {
        return PreviewDraftLookup::Missing;
    };
    let path = preview_draft_dir(workspace).join(file_name);
    let record = match atomic_json::read::<StoredDraftRecord>(&path) {
        Ok(Some(record)) => record,
        _ => return PreviewDraftLookup::Missing,
    };
    if record.schema_version != PREVIEW_DRAFT_SCHEMA_VERSION || record.token != token {
        return PreviewDraftLookup::Missing;
    }
    if unix_seconds_now() >= record.expires_at_unix_seconds {
        return PreviewDraftLookup::Expired {
            expires_at_unix_seconds: record.expires_at_unix_seconds,
        };
    }
    PreviewDraftLookup::Found {
        draft: Box::new(record.draft),
        expires_at_unix_seconds: record.expires_at_unix_seconds,
    }
}
