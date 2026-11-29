//! EditList が持つ素材パスの基準ディレクトリ変換。
//!
//! JSON の相対パスは「保存された EditList のあるディレクトリ」から解決する。
//! 別ディレクトリへ保存するときは、同じ実体を指すように相対パスだけを張り替える。

use std::path::{Component, Path, PathBuf};

use crate::EditList;

/// `raw` を EditList の基準ディレクトリから解決する。絶対パスはそのまま返す。
pub fn resolve_editlist_path(base_dir: &Path, raw: &str) -> PathBuf {
    let path = PathBuf::from(normalize_editlist_path_text(raw));
    if path.is_absolute() {
        path
    } else {
        base_dir.join(path)
    }
}

/// EditList 内の相対パスを、基準ディレクトリからの絶対パスへ変換する。
/// レンダラー内部で別ディレクトリへ一時的に写す経路でも解決基準がずれないようにする。
pub fn absolutize_editlist_paths(edit: &mut EditList, base_dir: &Path) -> usize {
    rewrite_editlist_paths(edit, |raw| {
        let normalized = normalize_editlist_path_text(raw);
        if normalized.trim().is_empty() || PathBuf::from(&normalized).is_absolute() {
            return normalized;
        }
        slash_path(&normalize_lexical(&absolute_lexical(
            &base_dir.join(&normalized),
        )))
    })
}

/// EditList を `old_base` から `new_base` へ移すとき、相対パスが同じ実体を
/// 指すように張り替える。絶対パスは利用者が明示した値なので変えない。
pub fn rebase_editlist_paths(edit: &mut EditList, old_base: &Path, new_base: &Path) -> usize {
    let old_base = absolute_lexical(old_base);
    let new_base = absolute_lexical(new_base);
    rewrite_editlist_paths(edit, |raw| {
        let normalized = normalize_editlist_path_text(raw);
        if normalized.trim().is_empty() || PathBuf::from(&normalized).is_absolute() {
            return normalized;
        }
        let target = normalize_lexical(&absolute_lexical(&old_base.join(&normalized)));
        if let Some(relative) = relative_path(&new_base, &target) {
            slash_path(&relative)
        } else {
            slash_path(&target)
        }
    })
}

fn rewrite_editlist_paths(edit: &mut EditList, mut rewrite: impl FnMut(&str) -> String) -> usize {
    let mut changed = 0;
    for source in &mut edit.sources {
        changed += rewrite_path(&mut source.path, &mut rewrite) as usize;
    }
    for track in &mut edit.audio_tracks {
        changed += rewrite_path(&mut track.path, &mut rewrite) as usize;
    }
    if let Some(lut) = &mut edit.project.lut {
        changed += rewrite_path(&mut lut.path, &mut rewrite) as usize;
    }
    for track in &mut edit.tracks {
        for clip in &mut track.clips {
            if let Some(lut) = &mut clip.lut {
                changed += rewrite_path(&mut lut.path, &mut rewrite) as usize;
            }
            if let Some(analysis) = &mut clip.analysis_ref {
                changed += rewrite_path(&mut analysis.path, &mut rewrite) as usize;
            }
        }
    }
    changed
}

fn rewrite_path(path: &mut String, rewrite: &mut impl FnMut(&str) -> String) -> bool {
    let next = rewrite(path);
    if next == *path {
        return false;
    }
    *path = next;
    true
}

fn slash_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// EditList / renderer / MCP が共有するパス表記。Windows の canonical path が
/// verbatim (`//?/C:/...`) になっても、Media Foundation とファイル dialog が
/// 受け取る通常表記 (`C:/...`) へそろえる。比較用に小文字化はしない。
pub fn normalize_editlist_path_text(raw: &str) -> String {
    let text = raw.replace('\\', "/");
    if let Some(rest) = text.strip_prefix("//?/UNC/") {
        return format!("//{rest}");
    }
    text.strip_prefix("//?/").unwrap_or(&text).to_string()
}

pub fn editlist_path_text(path: &Path) -> String {
    normalize_editlist_path_text(&path.to_string_lossy())
}

fn absolute_lexical(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    normalize_lexical(&absolute)
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn component_key(component: Component<'_>) -> String {
    component.as_os_str().to_string_lossy().to_ascii_lowercase()
}

/// `from_dir` から `target` への相対パスを EditList JSON 用の `/` 区切りで返す。
/// ドライブやルートが違うときは None。
pub fn relative_editlist_path(from_dir: &Path, target: &Path) -> Option<String> {
    relative_path(from_dir, target).map(|path| slash_path(&path))
}

/// `from_dir` から `target` への相対パス。ドライブやルートが違うときは None。
fn relative_path(from_dir: &Path, target: &Path) -> Option<PathBuf> {
    let from = normalize_lexical(&absolute_lexical(from_dir));
    let target = normalize_lexical(&absolute_lexical(target));
    let from_components: Vec<_> = from.components().collect();
    let target_components: Vec<_> = target.components().collect();
    if from_components.is_empty() || target_components.is_empty() {
        return None;
    }
    if component_key(from_components[0]) != component_key(target_components[0]) {
        return None;
    }
    let mut common = 0usize;
    while common < from_components.len()
        && common < target_components.len()
        && component_key(from_components[common]) == component_key(target_components[common])
    {
        common += 1;
    }
    // ルート自体を越える相対パスは作らない。
    if common < 2 && from.is_absolute() && target.is_absolute() {
        return None;
    }
    let mut out = PathBuf::new();
    for component in &from_components[common..] {
        if matches!(component, Component::Normal(_)) {
            out.push("..");
        }
    }
    for component in &target_components[common..] {
        if matches!(component, Component::Normal(_)) {
            out.push(component.as_os_str());
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        AnalysisRef, AudioPolicy, AudioTrack, Clip, Codec, ColorSpace, FrameSynthesis, Lut,
        OutputSettings, Project, RationalTime, SCHEMA_VERSION, Source, SourceType, TimeMap,
        TimeRange, Track, TrackKind,
    };

    fn edit_with_paths() -> EditList {
        EditList {
            schema_version: SCHEMA_VERSION,
            project: Project {
                output: OutputSettings {
                    width: 1920,
                    height: 1080,
                    fps: crate::RationalRate::FPS_60,
                    codec: Codec::H264,
                    bitrate: 1_000_000,
                    encoder: crate::EncoderKind::Hardware,
                    encoder_quality: crate::EncoderQuality::Speed,
                    bit_depth: 8,
                    transfer: crate::OutputTransfer::Sdr,
                },
                audio_policy: AudioPolicy::Mute,
                lut: Some(Lut {
                    path: "luts/project.cube".into(),
                    intensity: 0.6,
                }),
            },
            sources: vec![Source {
                id: "src-1".into(),
                path: "media/input.mp4".into(),
                fps: 60.0,
                width: 320,
                height: 192,
                duration: RationalTime::new(2, 1),
                color_space: ColorSpace::Bt709Limited,
                source_type: SourceType::LiveRecording,
            }],
            markers: Vec::new(),
            tracks: vec![Track {
                id: "video".into(),
                kind: TrackKind::Video,
                clips: vec![Clip {
                    id: "clip-1".into(),
                    source_id: "src-1".into(),
                    source_range: TimeRange {
                        start: RationalTime::ZERO,
                        duration: RationalTime::new(1, 1),
                    },
                    time_map: TimeMap::constant(1.0),
                    frame_synthesis: FrameSynthesis::Nearest,
                    effects: Vec::new(),
                    interpolate: None,
                    lut: Some(Lut {
                        path: "luts/clip.cube".into(),
                        intensity: 0.6,
                    }),
                    analysis_ref: Some(AnalysisRef {
                        path: "analysis/input.json".into(),
                    }),
                }],
            }],
            audio_tracks: vec![AudioTrack {
                id: "audio-1".into(),
                path: "music/bed.wav".into(),
                start: RationalTime::ZERO,
                source_start: RationalTime::ZERO,
                duration: None,
                volume: 1.0,
                fade_in: RationalTime::ZERO,
                fade_out: RationalTime::ZERO,
                ducking: Vec::new(),
            }],
            transitions: Vec::new(),
            sfx_events: Vec::new(),
            delivery: None,
            smart_render: None,
        }
    }

    fn normalized(path: &Path) -> PathBuf {
        normalize_lexical(&absolute_lexical(path))
    }

    #[test]
    fn rebase_keeps_video_audio_lut_and_analysis_targets() {
        let root = std::env::temp_dir().join(format!(
            "hl-editlist-paths-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let old_base = root.join("old/project");
        let new_base = root.join("shared/elsewhere");
        let mut edit = edit_with_paths();
        let changed = rebase_editlist_paths(&mut edit, &old_base, &new_base);
        assert_eq!(changed, 5);
        let expectations = [
            (&edit.sources[0].path, "media/input.mp4"),
            (&edit.audio_tracks[0].path, "music/bed.wav"),
            (
                &edit.project.lut.as_ref().unwrap().path,
                "luts/project.cube",
            ),
            (
                &edit.tracks[0].clips[0].lut.as_ref().unwrap().path,
                "luts/clip.cube",
            ),
            (
                &edit.tracks[0].clips[0].analysis_ref.as_ref().unwrap().path,
                "analysis/input.json",
            ),
        ];
        for (rebased, original) in expectations {
            assert!(
                !PathBuf::from(rebase_or_panic(rebased)).is_absolute(),
                "rebased path should stay relative: {rebased}"
            );
            assert_eq!(
                normalized(&resolve_editlist_path(&new_base, rebased)),
                normalized(&old_base.join(original)),
                "{rebased} no longer points at {original}"
            );
        }
    }

    fn rebase_or_panic(value: &str) -> &str {
        assert!(!value.is_empty());
        value
    }

    #[test]
    fn absolute_paths_are_not_rewritten_on_save_as() {
        let root = std::env::temp_dir().join(format!(
            "hl-editlist-paths-abs-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let absolute = root.join("media/input.mp4");
        let mut edit = edit_with_paths();
        edit.sources[0].path = absolute.to_string_lossy().replace('\\', "/");
        let before = edit.sources[0].path.clone();
        rebase_editlist_paths(&mut edit, &root.join("old"), &root.join("new"));
        assert_eq!(edit.sources[0].path, before);
    }

    #[test]
    fn absolutize_resolves_every_relative_path_once() {
        let base = std::env::temp_dir().join(format!(
            "hl-editlist-absolutize-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut edit = edit_with_paths();
        let changed = absolutize_editlist_paths(&mut edit, &base);
        assert_eq!(changed, 5);
        assert!(PathBuf::from(&edit.sources[0].path).is_absolute());
        assert_eq!(
            normalized(&PathBuf::from(&edit.sources[0].path)),
            normalized(&base.join("media/input.mp4"))
        );
    }

    #[test]
    fn editlist_path_text_removes_windows_verbatim_prefixes() {
        assert_eq!(
            normalize_editlist_path_text(r"\\?\C:\media\clip.mp4"),
            "C:/media/clip.mp4"
        );
        assert_eq!(
            normalize_editlist_path_text("//?/C:/media/clip.mp4"),
            "C:/media/clip.mp4"
        );
        assert_eq!(
            normalize_editlist_path_text(r"\\?\UNC\server\share\clip.mp4"),
            "//server/share/clip.mp4"
        );
        assert_eq!(
            normalize_editlist_path_text(r"D:\obs\clip.mp4"),
            "D:/obs/clip.mp4"
        );
        assert_eq!(
            resolve_editlist_path(Path::new("edits"), "//?/D:/obs/clip.mp4"),
            PathBuf::from("D:/obs/clip.mp4")
        );
    }
}
