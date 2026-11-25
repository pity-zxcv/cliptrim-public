//! ffmpeg / symphonia 両抽出器で実素材の音声特徴を比較する数値互換試験（N5）。

mod common;

use std::sync::Arc;

use cliptrim_media::analysis::{BaseSignalExtractor, SymphoniaAudioFeatureExtractor};
use cliptrim_media::cancel::CancelToken;
use cliptrim_media::index::ffprobe_indexer::FfprobePacketIndexer;
use cliptrim_media::probe::FfprobeProbe;
use cliptrim_media::tools::MediaToolLocator;

use common::{media_tests_enabled, real_source_path};

/// 実素材の音声特徴を両経路で取り、差を実測して記録する。
#[test]
fn compare_ffmpeg_and_symphonia_audio_features() {
    if !media_tests_enabled() {
        return;
    }
    let source = real_source_path();
    if !std::path::Path::new(&source).is_file() {
        return;
    }
    let cancel = CancelToken::new();
    let locator = MediaToolLocator::create_default();
    let probe = FfprobeProbe::new(Some(locator));
    let indexer = FfprobePacketIndexer::new(Some(probe), None);
    let index = indexer.build(&source, None).expect("index");

    let ff = BaseSignalExtractor::with_ffmpeg()
        .extract(&index, None, &cancel)
        .expect("ffmpeg extract");
    let sy = BaseSignalExtractor::new(Arc::new(SymphoniaAudioFeatureExtractor::new()), true)
        .extract(&index, None, &cancel)
        .expect("symphonia extract");
    assert_eq!(ff.audio.len(), sy.audio.len(), "トラック数が一致しない");

    for (ordinal, (f, s)) in ff.audio.iter().zip(sy.audio.iter()).enumerate() {
        let n = f.rms_db.len().min(s.rms_db.len());
        eprintln!(
            "track{ordinal} フレーム数: ffmpeg={} symphonia={} 比較={}",
            f.rms_db.len(),
            s.rms_db.len(),
            n
        );
        assert!(n > 0, "フレームが無い");
        let mut rms_diffs = Vec::new();
        let mut peak_diffs = Vec::new();
        for i in 0..n {
            if f.rms_db[i] <= -90.0 && s.rms_db[i] <= -90.0 {
                continue;
            }
            rms_diffs.push((f.rms_db[i] - s.rms_db[i]).abs());
            peak_diffs.push((f.peak[i] - s.peak[i]).abs());
        }
        rms_diffs.sort_by(f32::total_cmp);
        peak_diffs.sort_by(f32::total_cmp);
        let median_rms = rms_diffs[rms_diffs.len() / 2];
        let p99_rms = rms_diffs[rms_diffs.len() * 99 / 100];
        let max_rms = rms_diffs[rms_diffs.len() - 1];
        let median_peak = peak_diffs[peak_diffs.len() / 2];
        let max_peak = peak_diffs[peak_diffs.len() - 1];
        eprintln!(
            "rms 差: median {median_rms:.3}dB p99 {p99_rms:.3}dB max {max_rms:.3}dB / peak 差: median {median_peak:.4} max {max_peak:.4}"
        );
        assert!(median_rms < 1.0, "rms 中央値差が大きい: {median_rms}");
        assert!(p99_rms < 5.0, "rms p99 差が大きい: {p99_rms}");
    }
}
