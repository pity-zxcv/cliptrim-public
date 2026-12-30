//! 素材実体の識別。相対表記ではなく、プロジェクト基準で解決したパスと
//! サイズ・更新時刻へ waveform / 解析結果を結び付ける。

use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

pub fn resolve_media_path(base: &Path, path: &str) -> PathBuf {
    let path = PathBuf::from(path);
    let joined = if path.is_absolute() {
        path
    } else {
        base.join(path)
    };
    normalize_absolute(&joined)
}

fn normalize_absolute(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
    };
    let mut out = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

pub fn normalized_path_text(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    text.strip_prefix("//?/")
        .unwrap_or(&text)
        .to_ascii_lowercase()
}

/// 実体キー。メタデータを読めない素材でもパスだけは安定させ、
/// 後から実体ができた/差し替わったときは別キーになる。
pub fn media_key_for_path(path: &Path) -> String {
    let path_key = normalized_path_text(path);
    let Ok(meta) = std::fs::metadata(path) else {
        return format!("v1|{path_key}|missing");
    };
    let modified = meta.modified().unwrap_or(UNIX_EPOCH);
    let since = modified.duration_since(UNIX_EPOCH).unwrap_or_default();
    format!(
        "v1|{path_key}|{}|{}.{:09}",
        meta.len(),
        since.as_secs(),
        since.subsec_nanos()
    )
}

pub fn media_key_for_text(base: &Path, path: &str) -> String {
    media_key_for_path(&resolve_media_path(base, path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_entity_key_is_shared_across_relative_spellings() {
        let root = std::env::temp_dir().join(format!("hl-media-key-{}", std::process::id()));
        let project = root.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let media = project.join("media.wav");
        std::fs::write(&media, b"abc").unwrap();
        let a = media_key_for_text(&project, "media.wav");
        let b = media_key_for_text(&project, "./sub/../media.wav");
        assert_eq!(a, b);
        assert!(a.contains("|3|"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn same_relative_name_in_other_project_and_content_changes_have_other_keys() {
        let root = std::env::temp_dir().join(format!("hl-media-key-ab-{}", std::process::id()));
        let a_dir = root.join("a");
        let b_dir = root.join("b");
        std::fs::create_dir_all(&a_dir).unwrap();
        std::fs::create_dir_all(&b_dir).unwrap();
        std::fs::write(a_dir.join("music.wav"), b"a").unwrap();
        std::fs::write(b_dir.join("music.wav"), b"b").unwrap();
        let a = media_key_for_text(&a_dir, "music.wav");
        let b = media_key_for_text(&b_dir, "music.wav");
        assert_ne!(a, b);
        std::fs::write(a_dir.join("music.wav"), b"longer").unwrap();
        assert_ne!(a, media_key_for_text(&a_dir, "music.wav"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn resolve_media_path_is_idempotent_for_cache_tokens() {
        // 監査 hl#10: 登録時と描画時で同じトークンになることがキャッシュ命中の前提。
        let base = std::path::Path::new("D:/obs");
        let once = resolve_media_path(base, "D:/obs/a/../clip.mp4");
        let twice = resolve_media_path(base, &once.to_string_lossy());
        assert_eq!(normalized_path_text(&once), normalized_path_text(&twice));
    }
}
