//! `hl-analysis` の共有キャッシュに、キル候補の確認状態 sidecar だけを足す GUI 側の入口。
//! 解析本文の形式・場所・実体キーは `hl-analysis` 側の公開 API が正本。

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use hl_analysis::{AnalysisDocument, AnalyzeOptions};

use crate::kill_review::KillReviewStore;

#[derive(Clone, Debug)]
pub struct CachedAnalysis {
    pub document: AnalysisDocument,
    pub cache_path: PathBuf,
    pub from_cache: bool,
    pub review_store: KillReviewStore,
}

pub fn default_cache_dir() -> PathBuf {
    hl_analysis::default_cache_dir()
}

pub fn cache_key(path: &Path, options: &AnalyzeOptions) -> Result<String> {
    hl_analysis::cache_key(path, options)
}

pub fn analyze_cached(
    path: &Path,
    options: &AnalyzeOptions,
    cache_dir: &Path,
) -> Result<CachedAnalysis> {
    analyze_cached_with_progress(path, options, cache_dir, None)
}

pub fn analyze_cached_with_progress(
    path: &Path,
    options: &AnalyzeOptions,
    cache_dir: &Path,
    progress: Option<&dyn Fn(f64)>,
) -> Result<CachedAnalysis> {
    let cached = hl_analysis::analyze_cached_with_cancel_and_progress(
        path,
        options,
        cache_dir,
        cliptrim_media::CancelToken::none(),
        progress,
    )?;
    let review_store = load_kill_review(&cached.cache_path);
    Ok(CachedAnalysis {
        document: cached.document,
        cache_path: cached.cache_path,
        from_cache: cached.from_cache,
        review_store,
    })
}

/// 候補の確認状態だけを持つ小さな利用者メタ。解析本文を書き換えず、
/// キャッシュ実体キーごとの sidecar として置く。
pub fn review_meta_path(cache_path: &Path) -> PathBuf {
    let stem = cache_path
        .file_stem()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "analysis".to_string());
    cache_path.with_file_name(format!("{stem}.user.json"))
}

pub fn load_kill_review(cache_path: &Path) -> KillReviewStore {
    if cache_path.as_os_str().is_empty() {
        return KillReviewStore::default();
    }
    let path = review_meta_path(cache_path);
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

#[cfg(windows)]
fn wide_path(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;

    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(windows)]
fn replace_file_overwrite(source: &Path, destination: &Path) -> std::io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;

    const MOVEFILE_REPLACE_EXISTING: u32 = 0x0000_0001;
    const MOVEFILE_COPY_ALLOWED: u32 = 0x0000_0002;
    let source = wide_path(source);
    let destination = wide_path(destination);
    let ok = unsafe {
        MoveFileExW(
            source.as_ptr(),
            destination.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_COPY_ALLOWED,
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(windows))]
fn replace_file_overwrite(source: &Path, destination: &Path) -> std::io::Result<()> {
    let _ = std::fs::remove_file(destination);
    std::fs::rename(source, destination)
}

pub fn save_kill_review(cache_path: &Path, store: &KillReviewStore) -> Result<()> {
    let path = review_meta_path(cache_path);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("候補メタを作れません: {}", parent.display()))?;
    }
    let json = serde_json::to_string_pretty(store)?;
    let tmp = path.with_file_name(format!(
        "{}.{}.tmp",
        path.file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "analysis.user.json".into()),
        uuid::Uuid::new_v4()
    ));
    std::fs::write(&tmp, json)
        .with_context(|| format!("候補メタを書けません: {}", tmp.display()))?;
    replace_file_overwrite(&tmp, &path).with_context(|| {
        format!(
            "候補メタを置けません: {} -> {}",
            tmp.display(),
            path.display()
        )
    })
}

pub fn is_kill_event(kind: &str) -> bool {
    hl_analysis::is_kill_event(kind)
}

pub fn cache_path_text(path: &Path) -> String {
    hl_analysis::cache_path_text(path)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkerDeviationLevel {
    Green,
    Yellow,
    Red,
}

pub fn marker_deviation_ms(time: f64, references: &[f64]) -> Option<f64> {
    references
        .iter()
        .map(|reference| (time - reference) * 1000.0)
        .min_by(|a, b| a.abs().total_cmp(&b.abs()))
}

pub fn marker_deviation_level(deviation_ms: f64, output_fps: f64) -> MarkerDeviationLevel {
    let frame_ms = 1000.0 / output_fps.max(1.0);
    let abs = deviation_ms.abs();
    if abs <= frame_ms * 2.0 + 1e-6 {
        MarkerDeviationLevel::Green
    } else if abs <= frame_ms * 4.0 + 1e-6 {
        MarkerDeviationLevel::Yellow
    } else {
        MarkerDeviationLevel::Red
    }
}

pub fn onset_candidates(peaks: &[f32], duration_seconds: f64) -> Vec<f64> {
    if peaks.len() < 3 || duration_seconds <= 0.0 {
        return Vec::new();
    }
    let mean = peaks.iter().copied().sum::<f32>() / peaks.len() as f32;
    let threshold = (mean * 1.35).max(0.16);
    let bucket_seconds = duration_seconds / peaks.len() as f64;
    let minimum_separation = 0.08_f64;
    let mut out: Vec<f64> = Vec::new();
    for i in 1..peaks.len() - 1 {
        let peak = peaks[i];
        if peak < threshold || peak <= peaks[i - 1] || peak < peaks[i + 1] {
            continue;
        }
        let time = (i as f64 + 0.5) * bucket_seconds;
        if out
            .last()
            .is_some_and(|last| time - *last < minimum_separation)
        {
            continue;
        }
        out.push(time);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("hl-app-analysis-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn cache_key_is_stable_and_depends_on_options() {
        let dir = test_dir("key");
        let path = dir.join("source.mp4");
        std::fs::write(&path, b"test").unwrap();
        let options = AnalyzeOptions::default();
        let first = cache_key(&path, &options).unwrap();
        assert_eq!(first, cache_key(&path, &options).unwrap());
        let altered = AnalyzeOptions {
            sample_width: options.sample_width + 1,
            ..AnalyzeOptions::default()
        };
        assert_ne!(first, cache_key(&path, &altered).unwrap());
        let missing = dir.join("missing.mp4");
        assert!(cache_key(&missing, &options).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shared_cache_is_used_before_decoding() {
        let dir = test_dir("shared-hit");
        let path = dir.join("clip.mp4");
        std::fs::write(&path, b"not a real mp4").unwrap();
        let options = AnalyzeOptions::default();
        let key = cache_key(&path, &options).unwrap();
        let cache_path = hl_analysis::cache_file_path(&dir, &key);
        let document = serde_json::json!({
            "schemaVersion": 1,
            "media": {
                "path": path.to_string_lossy(),
                "fileSize": 15,
                "durationSeconds": 1.0,
                "container": "mp4"
            },
            "events": []
        });
        let envelope = serde_json::json!({
            "cacheVersion": 3,
            "key": key,
            "document": document,
        });
        std::fs::write(
            &cache_path,
            serde_json::to_string_pretty(&envelope).unwrap(),
        )
        .unwrap();

        let cached = analyze_cached(&path, &options, &dir).unwrap();
        assert!(cached.from_cache);
        assert_eq!(cached.document.media.container, "mp4");
        assert_eq!(cached.review_store, KillReviewStore::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn kill_event_names_are_accepted() {
        assert!(is_kill_event("ownKillCandidate"));
        assert!(is_kill_event("killFeedLineCandidate"));
        assert!(!is_kill_event("gunshotCandidate"));
    }
}
