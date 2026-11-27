use std::path::PathBuf;
use std::time::Instant;

fn main() {
    let Some(path) = std::env::args().nth(1).map(PathBuf::from) else {
        eprintln!("usage: measure_waveform_decode <media>");
        std::process::exit(2);
    };
    let started = Instant::now();
    let legacy = hl_app::media::waveform_peaks_full_legacy(&path);
    let legacy_seconds = started.elapsed().as_secs_f64();

    let duration = hl_app::media::probe_audio_duration(&path)
        .or_else(|| {
            hl_app::media::probe_source(&path)
                .ok()
                .map(|m| m.duration_seconds)
        })
        .unwrap_or(0.0);
    let started = Instant::now();
    let waveform = hl_app::media::WaveformPeaks::new(duration);
    let mut decoded = 0usize;
    let visible_end = duration.min(10.0);
    for chunk in 0..waveform.chunk_count() {
        let (start, end) = waveform.chunk_time_range(chunk);
        if start >= visible_end {
            break;
        }
        if let Some(peaks) = hl_app::media::decode_waveform_chunk(&path, start, end) {
            decoded += peaks.len();
        }
    }
    let progressive_seconds = started.elapsed().as_secs_f64();
    println!(
        "{{\"path\":{:?},\"duration_seconds\":{duration:.3},\"legacy_seconds\":{legacy_seconds:.3},\"legacy_peak_count\":{},\"progressive_initial_seconds\":{progressive_seconds:.3},\"progressive_peak_count\":{decoded}}}",
        path.display().to_string(),
        legacy.map(|peaks| peaks.len()).unwrap_or(0)
    );
}
