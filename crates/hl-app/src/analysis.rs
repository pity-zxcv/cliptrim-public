//! `hl-analysis` の GUI 側キャッシュ。解析そのものは hl-analysis の公開 API に任せ、
//! ここでは素材実体（パス・サイズ・更新時刻）と解析条件が一致したときだけ結果を再利用する。

use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::{Context, Result, bail};
use hl_analysis::{AnalysisDocument, AnalyzeOptions, analyze_media};
use serde::{Deserialize, Serialize};

use crate::kill_review::KillReviewStore;

const CACHE_VERSION: u32 = 1;

#[derive(Clone, Debug)]
pub struct CachedAnalysis {
    pub document: AnalysisDocument,
    pub cache_path: PathBuf,
    pub from_cache: bool,
    pub review_store: KillReviewStore,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CacheEnvelope {
    cache_version: u32,
    key: String,
    document: AnalysisDocument,
}

pub fn default_cache_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("HL_APP_ANALYSIS_CACHE") {
        return PathBuf::from(dir);
    }
    let local = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    local
        .join("ClipTrim-dev-artifacts")
        .join("gui-analysis")
        .join("cache")
}

pub fn normalized_path(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase()
}

fn file_signature(path: &Path) -> Result<(u64, u64, u32)> {
    let meta =
        std::fs::metadata(path).with_context(|| format!("素材を読めません: {}", path.display()))?;
    let modified = meta.modified().unwrap_or(UNIX_EPOCH);
    let since = modified.duration_since(UNIX_EPOCH).unwrap_or_default();
    Ok((meta.len(), since.as_secs(), since.subsec_nanos()))
}

/// 解析オプションを含む cache key。DefaultHasher は版で変わりうるので、
/// 永続キャッシュには単純な FNV-1a を使う。
pub fn cache_key(path: &Path, options: &AnalyzeOptions) -> Result<String> {
    let (size, secs, nanos) = file_signature(path)?;
    let text = format!(
        "{}|{}|{}.{:09}|fps={:.6}|width={}|max={:?}|type={:?}|v{}",
        normalized_path(path),
        size,
        secs,
        nanos,
        options.sample_fps,
        options.sample_width,
        options.max_duration_seconds,
        options.source_type,
        CACHE_VERSION
    );
    let mut hash = 0xcbf29ce484222325u64;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    Ok(format!("{hash:016x}"))
}

pub fn cache_file_path(cache_dir: &Path, key: &str) -> PathBuf {
    cache_dir.join(format!("analysis-{key}.json"))
}

fn read_cache(path: &Path, key: &str) -> Option<AnalysisDocument> {
    let text = std::fs::read_to_string(path).ok()?;
    let envelope: CacheEnvelope = serde_json::from_str(&text).ok()?;
    (envelope.cache_version == CACHE_VERSION && envelope.key == key).then_some(envelope.document)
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

fn write_cache(path: &Path, key: &str, document: &AnalysisDocument) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("解析キャッシュを作れません: {}", parent.display()))?;
    }
    let envelope = CacheEnvelope {
        cache_version: CACHE_VERSION,
        key: key.into(),
        document: document.clone(),
    };
    let json = serde_json::to_string_pretty(&envelope)?;
    let tmp = path.with_file_name(format!(
        "{}.{}.tmp",
        path.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "analysis.json".into()),
        uuid::Uuid::new_v4()
    ));
    std::fs::write(&tmp, json)
        .with_context(|| format!("解析キャッシュを書けません: {}", tmp.display()))?;
    match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(rename_error) => {
            // 別プロセスが先に同じキャッシュを完成させた場合はそれを使う。
            if read_cache(path, key).is_some() {
                let _ = std::fs::remove_file(&tmp);
                Ok(())
            } else {
                let _ = std::fs::remove_file(&tmp);
                Err(rename_error).with_context(|| {
                    format!(
                        "解析キャッシュを置けません: {} -> {}",
                        tmp.display(),
                        path.display()
                    )
                })
            }
        }
    }
}

/// キャッシュ命中なら解析を走らせず、外れたときだけ `analyze_media` を呼ぶ。
/// 書き込みに失敗しても解析結果自体は返す（fail-open）。
pub fn analyze_cached(
    path: &Path,
    options: &AnalyzeOptions,
    cache_dir: &Path,
) -> Result<CachedAnalysis> {
    if !path.is_file() {
        bail!("素材がありません: {}", path.display());
    }
    let key = cache_key(path, options)?;
    let cache_path = cache_file_path(cache_dir, &key);
    if let Some(document) = read_cache(&cache_path, &key) {
        let review_store = load_kill_review(&cache_path);
        return Ok(CachedAnalysis {
            document,
            cache_path,
            from_cache: true,
            review_store,
        });
    }
    let document = analyze_media(path, options)?;
    let write_ok = write_cache(&cache_path, &key, &document).is_ok();
    let cache_path = if write_ok { cache_path } else { PathBuf::new() };
    let review_store = load_kill_review(&cache_path);
    Ok(CachedAnalysis {
        document,
        cache_path,
        from_cache: false,
        review_store,
    })
}

pub fn is_kill_event(kind: &str) -> bool {
    matches!(kind, "ownKillCandidate" | "killFeedLineCandidate")
}

pub fn cache_path_text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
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

    #[test]
    fn cache_key_is_stable_and_depends_on_options() {
        let dir = std::env::temp_dir().join(format!("hl-app-analysis-key-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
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
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn kill_event_names_are_accepted() {
        assert!(is_kill_event("ownKillCandidate"));
        assert!(is_kill_event("killFeedLineCandidate"));
        assert!(!is_kill_event("gunshotCandidate"));
    }
}
