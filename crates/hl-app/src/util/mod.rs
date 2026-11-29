//! 小さな補助（原子的なファイル置換、QueryPerformanceCounter の換算）。

pub(crate) mod atomic_replace;
pub(crate) mod qpc;

pub(crate) fn draft_source_label(path: &str) -> String {
    let file = path
        .rsplit(['/', '\\'])
        .next()
        .filter(|part| !part.is_empty())
        .unwrap_or(path);
    file.strip_suffix(".mp4")
        .or_else(|| file.strip_suffix(".mov"))
        .unwrap_or(file)
        .to_string()
}

pub(crate) fn draft_clip_detail(
    source_label: &str,
    time_label: &str,
    style_name: &str,
    cluster_size: usize,
    density_thinned: bool,
) -> String {
    format!(
        "{}・{}・{}・{}{}",
        source_label,
        time_label,
        style_name,
        if cluster_size >= 2 {
            format!("{} 連・", cluster_size)
        } else {
            String::new()
        },
        if density_thinned {
            "演出を間引き"
        } else {
            "ずれ 0.0ms"
        }
    )
}

#[cfg(test)]
mod tests {
    use super::{draft_clip_detail, draft_source_label};

    #[test]
    fn draft_source_label_uses_file_stem_for_any_separator() {
        assert_eq!(
            draft_source_label("//?/D:/obs/Replay 2026-11-29 10-34-28.mp4"),
            "Replay 2026-11-29 10-34-28"
        );
        assert_eq!(
            draft_source_label(r"D:\obs\Replay 2026-11-25 06-24-32.mov"),
            "Replay 2026-11-25 06-24-32"
        );
    }

    #[test]
    fn draft_clip_detail_identifies_source_before_time_and_style() {
        let detail = draft_clip_detail("Replay A", "2:29.750", "frost velocity", 2, false);
        assert!(detail.starts_with("Replay A・"));
        assert!(detail.contains("frost velocity"));
        assert!(detail.contains("2 連"));
    }
}
