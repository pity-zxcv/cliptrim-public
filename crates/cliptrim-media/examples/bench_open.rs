//! 録画を開いたときにそろえるデータ（索引・サムネイル・波形・音声特徴）の所要時間を測る。
//! 使い方: cargo run -p cliptrim-media --example bench_open -- <mp4>

use std::collections::HashMap;
use std::time::Instant;

use cliptrim_core::{ThumbnailRequest, TimeBase};
use cliptrim_media::CancelToken;
use cliptrim_media::analysis::{AudioFeatureExtractor, FfmpegAudioFeatureExtractor};
use cliptrim_media::imaging::{FfmpegThumbnailService, SymphoniaWaveformService};
use cliptrim_media::native::NativePacketIndexer;

const STRIP_COUNT: usize = 24;
const STRIP_WIDTH: i32 = 192;
const HOVER_MAX: usize = 480;
const WAVE_BUCKETS: i32 = 1200;

fn main() {
    let path = std::env::args().nth(1).expect("usage: bench_open <mp4>");
    let cancel = CancelToken::none();

    let clock = Instant::now();
    let index = NativePacketIndexer::new()
        .build(&path, None)
        .expect("index");
    let index_ms = clock.elapsed().as_secs_f64() * 1000.0;

    let tb = index.video().time_base();
    let bounds = index.safe_boundary_pts().to_vec();
    let duration = index
        .video()
        .descriptor()
        .duration_ticks
        .unwrap_or_else(|| bounds.last().copied().unwrap_or(0));
    let mut strip_pts: Vec<i64> = (0..STRIP_COUNT)
        .filter_map(|i| {
            let at = duration * (2 * i as i64 + 1) / (2 * STRIP_COUNT as i64);
            let k = bounds.partition_point(|b| *b <= at);
            (k > 0).then(|| bounds[k - 1])
        })
        .collect();
    strip_pts.dedup();

    let step = bounds.len().div_ceil(HOVER_MAX).max(1);
    let hover_pts: Vec<i64> = bounds.iter().step_by(step).copied().collect();
    let missing_pts: Vec<i64> = hover_pts
        .iter()
        .copied()
        .filter(|pts| !strip_pts.contains(pts))
        .collect();

    let cache_dir = std::env::temp_dir().join(format!(
        "cliptrim-bench-open-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let thumbs = FfmpegThumbnailService::with(None, Some(cache_dir.clone()), None);

    let clock = Instant::now();
    let strip_items = thumbs
        .batch(&requests(&path, tb, &strip_pts), None, cancel)
        .expect("strip thumbnails");
    let strip_ms = clock.elapsed().as_secs_f64() * 1000.0;

    let clock = Instant::now();
    let hover_items = thumbs
        .batch(&requests(&path, tb, &missing_pts), None, cancel)
        .expect("hover thumbnails");
    let hover_ms = clock.elapsed().as_secs_f64() * 1000.0;

    let clock = Instant::now();
    let waveform = SymphoniaWaveformService::new()
        .get(&path, WAVE_BUCKETS, cancel)
        .expect("waveform");
    let waveform_ms = clock.elapsed().as_secs_f64() * 1000.0;

    let audio_indices: Vec<i32> = index
        .audio_tracks()
        .map(|track| track.descriptor().index)
        .collect();
    let audio_time_bases: HashMap<i32, TimeBase> = index
        .audio_tracks()
        .map(|track| (track.descriptor().index, track.time_base()))
        .collect();
    let clock = Instant::now();
    let audio = FfmpegAudioFeatureExtractor::new()
        .extract(
            &path,
            &audio_indices,
            &audio_time_bases,
            index.video().time_base(),
            cancel,
        )
        .expect("audio features");
    let audio_ms = clock.elapsed().as_secs_f64() * 1000.0;

    assert!(
        strip_items
            .iter()
            .chain(&hover_items)
            .all(|item| item.actual_video_pts == item.request.video_pts),
        "安全境界のサムネイル PTS が要求と一致しません"
    );
    let packets: usize = index
        .tracks()
        .iter()
        .map(|track| track.packets().len())
        .sum();
    println!(
        "{{\"index_ms\":{index_ms:.3},\"thumb_strip_ms\":{strip_ms:.3},\"thumb_hover_ms\":{hover_ms:.3},\"thumb_total_ms\":{:.3},\"waveform_ms\":{waveform_ms:.3},\"audio_features_ms\":{audio_ms:.3},\"sequential_total_ms\":{:.3},\"packets\":{packets},\"boundaries\":{},\"strip_items\":{},\"hover_items\":{},\"strip_cache_hits\":{},\"hover_cache_hits\":{},\"waveform_buckets\":{},\"audio_tracks\":{}}}",
        strip_ms + hover_ms,
        index_ms + strip_ms + hover_ms + waveform_ms + audio_ms,
        bounds.len(),
        strip_items.len(),
        hover_items.len(),
        strip_items.iter().filter(|item| item.from_cache).count(),
        hover_items.iter().filter(|item| item.from_cache).count(),
        waveform.map(|w| w.peaks.len()).unwrap_or(0),
        audio.len()
    );

    let _ = std::fs::remove_dir_all(cache_dir);
}

fn requests(path: &str, tb: TimeBase, pts: &[i64]) -> Vec<ThumbnailRequest> {
    pts.iter()
        .map(|pts| ThumbnailRequest {
            path: path.to_string(),
            video_pts: *pts,
            video_time_base: tb,
            max_width: STRIP_WIDTH,
        })
        .collect()
}
