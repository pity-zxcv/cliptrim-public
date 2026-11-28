use std::path::PathBuf;

pub(in crate::app) fn split_scan_page(
    mut paths: Vec<PathBuf>,
    page_size: usize,
) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let len = paths.len().min(page_size);
    let page = paths.drain(..len).collect();
    (page, paths)
}

pub(in crate::app) fn is_current_scan_event(
    event_generation: Option<u64>,
    current_generation: u64,
) -> bool {
    // None is an explicitly chosen file, not output from a folder scan generation.
    event_generation.is_none_or(|generation| generation == current_generation)
}

pub(in crate::app) fn should_select_probe_result(
    event_generation: Option<u64>,
    has_selection: bool,
) -> bool {
    // A folder scan may fill an empty selection, but must not move an explicit
    // user selection. A file deliberately picked through the file dialog is not
    // part of a scan generation and still becomes selected.
    event_generation.is_none() || !has_selection
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_pages_keep_first_twelve_initial_and_remainder_for_more() {
        let paths: Vec<PathBuf> = (0..30)
            .map(|index| PathBuf::from(format!("clip-{index:02}.mp4")))
            .collect();
        let (first, rest) = split_scan_page(paths, 12);
        assert_eq!(first.len(), 12);
        assert_eq!(rest.len(), 18);
        assert_eq!(first[0], PathBuf::from("clip-00.mp4"));
        assert_eq!(rest[0], PathBuf::from("clip-12.mp4"));
        let (second, rest) = split_scan_page(rest, 12);
        assert_eq!(second.len(), 12);
        assert_eq!(rest.len(), 6);
    }

    #[test]
    fn scan_generation_drops_stale_events_but_keeps_explicit_file_probes() {
        assert!(is_current_scan_event(Some(2), 2));
        assert!(!is_current_scan_event(Some(1), 2));
        assert!(is_current_scan_event(None, 2));
    }

    #[test]
    fn scan_probe_does_not_move_existing_selection_but_explicit_file_does() {
        assert!(should_select_probe_result(Some(2), false));
        assert!(!should_select_probe_result(Some(2), true));
        assert!(should_select_probe_result(None, true));
    }
}
