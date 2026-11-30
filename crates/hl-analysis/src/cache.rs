//! 解析結果の永続キャッシュ。素材実体（パス・サイズ・更新時刻）と解析条件が
//! 一致したときだけ結果を再利用する。ClipTrim の保存後解析とハイライトエディタが
//! 同じ入口を使い、形式や場所を二重に持たない。

use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::{Context, Result, bail};
use cliptrim_media::CancelToken;
use serde::{Deserialize, Serialize};

use crate::video::{extract_analysis_frames, write_evidence_contact_strip, write_rgb_png};
use crate::{AnalysisDocument, AnalyzeOptions, analyze_media_with_cancel_and_progress};

const CACHE_VERSION: u32 = 3;

#[derive(Clone, Debug)]
pub struct CachedAnalysis {
    pub document: AnalysisDocument,
    pub cache_path: PathBuf,
    pub from_cache: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CacheEnvelope {
    cache_version: u32,
    key: String,
    document: AnalysisDocument,
}

/// ハイライトエディタと保存後解析が共有する既定のキャッシュ先。
pub fn default_cache_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("HL_APP_ANALYSIS_CACHE") {
        return PathBuf::from(dir);
    }
    let local = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    local.join("ClipTrim").join("cache").join("analysis")
}

pub fn normalized_path(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    text.strip_prefix("//?/")
        .unwrap_or(&text)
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
/// 永続キャッシュには単純な FNV-1a を使う。実体の材料はパス・サイズ・更新時刻。
pub fn cache_key(path: &Path, options: &AnalyzeOptions) -> Result<String> {
    let (size, secs, nanos) = file_signature(path)?;
    let text = format!(
        "{}|{}|{}.{:09}|fps={:.6}|width={}|max={:?}|type={:?}|kf={}|v{}",
        normalized_path(path),
        size,
        secs,
        nanos,
        options.sample_fps,
        options.sample_width,
        options.max_duration_seconds,
        options.source_type,
        options.killfeed_mode.as_str(),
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

/// EditList の analysisRef が指す cache ファイルをそのまま読む。
/// key 検証は呼び出し側が素材実体を持たない参照解決で使うため行わない。
pub fn read_analysis_cache_file(path: &Path) -> Option<(AnalysisDocument, crate::KillReviewStore)> {
    let text = std::fs::read_to_string(path).ok()?;
    let envelope: CacheEnvelope = serde_json::from_str(&text).ok()?;
    if envelope.cache_version != CACHE_VERSION {
        return None;
    }
    Some((envelope.document, crate::load_kill_review(path)))
}

fn read_cache(path: &Path, key: &str) -> Option<AnalysisDocument> {
    let text = std::fs::read_to_string(path).ok()?;
    let envelope: CacheEnvelope = serde_json::from_str(&text).ok()?;
    (envelope.cache_version == CACHE_VERSION && envelope.key == key).then_some(envelope.document)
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

fn write_cache(path: &Path, key: &str, document: &AnalysisDocument) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("解析キャッシュを作れません: {}", parent.display()))?;
    }
    let envelope = CacheEnvelope {
        cache_version: CACHE_VERSION,
        key: key.into(),
        document: without_evidence_paths(document),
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
    match replace_file_overwrite(&tmp, path) {
        Ok(()) => Ok(()),
        Err(replace_error) => {
            // 別プロセスが先に同じキャッシュを完成させた場合はそれを使う。
            let _ = std::fs::remove_file(&tmp);
            if read_cache(path, key).is_some() {
                Ok(())
            } else {
                Err(replace_error).with_context(|| {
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

fn without_evidence_paths(document: &AnalysisDocument) -> AnalysisDocument {
    let mut document = document.clone();
    for event in &mut document.events {
        event.evidence_frame_path = None;
        event.details.remove("contactStripPath");
    }
    document
}

fn evidence_prefix(kind: &str) -> &'static str {
    match kind {
        "sceneChange" => "scene",
        "ownKillCandidate" => "ownkill",
        "killFeedLineCandidate" | "killConfirmed" => "killfeed",
        _ => "audio-event",
    }
}

fn evidence_is_missing(event: &crate::AnalysisEvent) -> bool {
    event
        .evidence_frame_path
        .as_deref()
        .is_none_or(|path| !Path::new(path).is_file())
}

fn contact_strip_missing(event: &crate::AnalysisEvent) -> bool {
    if !matches!(
        event.kind.as_str(),
        "killFeedLineCandidate" | "ownKillCandidate" | "killConfirmed"
    ) {
        return false;
    }
    event
        .details
        .get("contactStripPath")
        .and_then(|value| value.as_str())
        .is_none_or(|path| !Path::new(path).is_file())
}

fn materialize_missing_evidence(
    media_path: &Path,
    options: &AnalyzeOptions,
    document: AnalysisDocument,
) -> AnalysisDocument {
    let Some(dir) = options.evidence_dir.as_deref() else {
        return document;
    };
    let mut missing_times = Vec::new();
    for event in &document.events {
        if evidence_is_missing(event) || contact_strip_missing(event) {
            missing_times.push(event.time);
            if contact_strip_missing(event) {
                missing_times.extend([
                    (event.time - 0.5).max(0.0),
                    (event.time - 0.25).max(0.0),
                    event.time + 0.25,
                    event.time + 0.5,
                ]);
            }
        }
    }
    missing_times.sort_by(|a, b| a.total_cmp(b));
    missing_times.dedup_by(|a, b| (*a - *b).abs() < 0.01);
    if missing_times.is_empty() {
        return document;
    }
    let Ok(frames) = extract_analysis_frames(media_path, &missing_times, options.sample_width)
    else {
        return document;
    };
    if frames.is_empty() {
        return document;
    }
    let mut document = document;
    for event in &mut document.events {
        if !evidence_is_missing(event) {
            continue;
        }
        let Some(sample) = frames.iter().min_by(|a, b| {
            (a.time - event.time)
                .abs()
                .partial_cmp(&(b.time - event.time).abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        }) else {
            continue;
        };
        let filename = format!(
            "cache-{}-{:.3}-f{}.png",
            evidence_prefix(&event.kind),
            sample.time,
            sample.frame_index
        )
        .replace([':', '\\', '/'], "-");
        let path = dir.join(filename);
        let killfeed_evidence = matches!(
            event.kind.as_str(),
            "killFeedLineCandidate" | "ownKillCandidate" | "killConfirmed"
        );
        if write_rgb_png(sample.evidence_image(killfeed_evidence), &path).is_ok() {
            event.evidence_frame_path = Some(path.to_string_lossy().to_string());
        }
    }
    for event in &mut document.events {
        if !contact_strip_missing(event) {
            continue;
        }
        let prefix = evidence_prefix(&event.kind);
        if let Ok(strip) = write_evidence_contact_strip(dir, prefix, &frames, event.time, true) {
            event
                .details
                .insert("contactStripPath".into(), strip.into());
        }
    }

    let visual_evidence = document
        .events
        .iter()
        .filter(|event| {
            matches!(
                event.kind.as_str(),
                "killFeedLineCandidate" | "ownKillCandidate"
            )
        })
        .filter_map(|event| {
            event
                .evidence_frame_path
                .as_ref()
                .map(|path| (event.time, path.clone()))
        })
        .collect::<Vec<_>>();
    for event in &mut document.events {
        if event.kind != "killConfirmed" || event.evidence_frame_path.is_some() {
            continue;
        }
        if let Some((_, path)) = visual_evidence
            .iter()
            .min_by(|a, b| {
                (a.0 - event.time)
                    .abs()
                    .partial_cmp(&(b.0 - event.time).abs())
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .filter(|(time, _)| (*time - event.time).abs() <= 0.5)
        {
            event.evidence_frame_path = Some(path.clone());
        }
    }
    document
}

/// キャッシュ命中なら解析を走らせず、外れたときだけ解析を呼ぶ。
/// 書き込みに失敗しても解析結果自体は返す（fail-open）。
pub fn analyze_cached(
    path: &Path,
    options: &AnalyzeOptions,
    cache_dir: &Path,
) -> Result<CachedAnalysis> {
    analyze_cached_with_cancel(path, options, cache_dir, CancelToken::none())
}

/// `analyze_cached` の中止つき。中止時は未完成のキャッシュを書かない。
pub fn analyze_cached_with_cancel(
    path: &Path,
    options: &AnalyzeOptions,
    cache_dir: &Path,
    cancel: &CancelToken,
) -> Result<CachedAnalysis> {
    analyze_cached_with_cancel_and_progress(path, options, cache_dir, cancel, None)
}

/// `analyze_cached` の中止・進行率つき。進行率は 0.0..=1.0 の単調増加を目安に送る。
pub fn analyze_cached_with_cancel_and_progress(
    path: &Path,
    options: &AnalyzeOptions,
    cache_dir: &Path,
    cancel: &CancelToken,
    progress: Option<&dyn Fn(f64)>,
) -> Result<CachedAnalysis> {
    if !path.is_file() {
        bail!("素材がありません: {}", path.display());
    }
    let key = cache_key(path, options)?;
    let cache_path = cache_file_path(cache_dir, &key);
    if let Some(document) = read_cache(&cache_path, &key) {
        if let Some(progress) = progress {
            progress(1.0);
        }
        return Ok(CachedAnalysis {
            document: materialize_missing_evidence(path, options, document),
            cache_path,
            from_cache: true,
        });
    }
    let document = analyze_media_with_cancel_and_progress(path, options, cancel, progress)?;
    let canonical = without_evidence_paths(&document);
    let write_ok = write_cache(&cache_path, &key, &canonical).is_ok();
    let cache_path = if write_ok { cache_path } else { PathBuf::new() };
    Ok(CachedAnalysis {
        document,
        cache_path,
        from_cache: false,
    })
}

pub fn cache_path_text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

pub fn is_kill_event(kind: &str) -> bool {
    matches!(kind, "ownKillCandidate" | "killFeedLineCandidate")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MediaInfo;

    fn test_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("hl-analysis-cache-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn document(path: &Path) -> AnalysisDocument {
        AnalysisDocument {
            schema_version: 1,
            media: MediaInfo {
                path: path.to_string_lossy().into_owned(),
                file_size: 4,
                duration_seconds: 1.0,
                container: "mp4".into(),
                video: None,
                audio: None,
            },
            audio: None,
            video: None,
            events: Vec::new(),
        }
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
        let with_evidence = AnalyzeOptions {
            evidence_dir: Some(dir.join("evidence")),
            ..AnalyzeOptions::default()
        };
        assert_eq!(first, cache_key(&path, &with_evidence).unwrap());
        let missing = dir.join("missing.mp4");
        assert!(cache_key(&missing, &options).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn existing_cache_is_used_without_decoding_media() {
        let dir = test_dir("hit");
        let path = dir.join("clip.mp4");
        std::fs::write(&path, b"not a real mp4").unwrap();
        let options = AnalyzeOptions::default();
        let key = cache_key(&path, &options).unwrap();
        let cache_path = cache_file_path(&dir, &key);
        let document = document(&path);
        write_cache(&cache_path, &key, &document).unwrap();

        let cached = analyze_cached(&path, &options, &dir).unwrap();
        assert!(cached.from_cache);
        assert_eq!(cached.document, document);
        assert_eq!(cached.cache_path, cache_path);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cached_document_drops_evidence_paths_but_keeps_analysis_events() {
        let dir = test_dir("evidence-canonical");
        let path = dir.join("clip.mp4");
        std::fs::write(&path, b"not a real mp4").unwrap();
        let options = AnalyzeOptions::default();
        let key = cache_key(&path, &options).unwrap();
        let cache_path = cache_file_path(&dir, &key);
        let mut document = document(&path);
        document.events.push(crate::AnalysisEvent {
            time: 1.25,
            kind: "ownKillCandidate".into(),
            confidence: 0.9,
            evidence_frame_path: Some("missing/evidence.png".into()),
            details: serde_json::Map::from_iter([(
                "contactStripPath".to_string(),
                serde_json::Value::String("missing/strip.png".into()),
            )]),
        });
        write_cache(&cache_path, &key, &document).unwrap();
        let cached = read_cache(&cache_path, &key).unwrap();
        assert_eq!(cached.events.len(), 1);
        assert_eq!(cached.events[0].kind, "ownKillCandidate");
        assert!(cached.events[0].evidence_frame_path.is_none());
        assert!(!cached.events[0].details.contains_key("contactStripPath"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn changed_file_signature_has_another_key() {
        let dir = test_dir("signature");
        let path = dir.join("clip.mp4");
        std::fs::write(&path, b"a").unwrap();
        let options = AnalyzeOptions::default();
        let first = cache_key(&path, &options).unwrap();
        std::fs::write(&path, b"longer").unwrap();
        assert_ne!(first, cache_key(&path, &options).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn kill_event_names_are_accepted() {
        assert!(is_kill_event("ownKillCandidate"));
        assert!(is_kill_event("killFeedLineCandidate"));
        assert!(!is_kill_event("gunshotCandidate"));
    }
}
