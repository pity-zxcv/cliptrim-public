use std::path::PathBuf;
use std::time::Instant;

use hl_app::model::{EditorModel, SourceMeta};
use hl_editlist::TimeMap;

fn legacy_invert(map: &TimeMap, source_seconds: f64) -> f64 {
    if source_seconds <= 0.0 {
        return 0.0;
    }
    let min_speed = map
        .keyframes
        .iter()
        .map(|key| key.speed)
        .fold(f64::INFINITY, f64::min)
        .max(1.0e-6);
    let mut lo = 0.0;
    let mut hi = source_seconds / min_speed + 1.0;
    for _ in 0..90 {
        let mid = (lo + hi) * 0.5;
        if map.map_output_time(mid) < source_seconds {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    (lo + hi) * 0.5
}

fn make_model(clips: usize) -> EditorModel {
    let mut model = EditorModel::new();
    let source = model.add_source(SourceMeta {
        path: PathBuf::from("D:/obs/bench-source.mp4"),
        fps: 240.0,
        width: 2560,
        height: 1440,
        duration_seconds: clips as f64 * 4.0 + 20.0,
    });
    for index in 0..clips {
        let start = index as f64 * 4.0;
        let clip = model
            .add_clip_from_source_no_record(source, start, Some(3.5))
            .unwrap();
        if index % 8 == 0 {
            model.add_speed_key(clip, 1.0, 0.5);
            model.add_speed_key(clip, 2.0, 2.0);
        }
    }
    model
}

fn legacy_paint_layout(model: &EditorModel) -> Vec<(f64, f64)> {
    // The pre-fix code evaluated clip_span in both the paint-data pass and the
    // visible-waveform pass. clip_span itself re-summed every preceding clip.
    let mut inverse_calls = 0usize;
    let mut spans = Vec::with_capacity(model.video_clips().len());
    for _pass in 0..2 {
        spans.clear();
        for index in 0..model.video_clips().len() {
            let mut start = 0.0;
            for prior in &model.video_clips()[..index] {
                inverse_calls += 1;
                start += legacy_invert(&prior.time_map, prior.source_range.duration.seconds());
            }
            inverse_calls += 1;
            let duration = legacy_invert(
                &model.video_clips()[index].time_map,
                model.video_clips()[index].source_range.duration.seconds(),
            );
            spans.push((start, duration));
        }
    }
    std::hint::black_box(inverse_calls);
    spans
}

fn optimized_paint_layout(model: &EditorModel) -> Vec<(f64, f64)> {
    model.clip_spans()
}

fn p95_ms(mut samples: Vec<f64>) -> f64 {
    samples.sort_by(f64::total_cmp);
    samples[(samples.len() * 95 / 100).min(samples.len() - 1)]
}

fn measure(mut f: impl FnMut() -> Vec<(f64, f64)>) -> (f64, Vec<(f64, f64)>) {
    let mut samples = Vec::new();
    let mut last = Vec::new();
    for _ in 0..160 {
        let start = Instant::now();
        last = std::hint::black_box(f());
        samples.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    (p95_ms(samples), last)
}

fn main() {
    let clips = 100;
    let model = make_model(clips);
    let (legacy_p95, legacy) = measure(|| legacy_paint_layout(&model));
    let (optimized_p95, optimized) = measure(|| optimized_paint_layout(&model));
    let max_boundary_diff = legacy
        .iter()
        .zip(&optimized)
        .map(|(a, b)| (a.0 - b.0).abs().max((a.1 - b.1).abs()))
        .fold(0.0_f64, f64::max);
    let legacy_inverse_calls = 2 * clips * (clips + 1) / 2;
    let optimized_inverse_calls = clips;
    let report = format!(
        "{{\"clips\":{clips},\"legacy_p95_ms\":{legacy_p95:.6},\"optimized_p95_ms\":{optimized_p95:.6},\"legacy_inverse_calls\":{legacy_inverse_calls},\"optimized_inverse_calls\":{optimized_inverse_calls},\"max_boundary_diff_seconds\":{max_boundary_diff:.12}}}\n"
    );
    print!("{report}");
    let dir = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("ClipTrim-dev-artifacts");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("highlight-astra-rank8-timeline.json"), report).unwrap();
}
