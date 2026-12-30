//! キーフレーム復号コストの実測スパイク（N4 の判断材料。実素材）。

use std::io::{Read, Seek, SeekFrom};

use crate::export::sample_table;

/// 実素材のキーフレームを連続復号し 1 枚あたりのコストを測る。
/// `CLIPTRIM_MEDIA_TESTS=1` と実素材があるときだけ走る。
#[test]
fn measure_keyframe_decode_cost() {
    if std::env::var("CLIPTRIM_CI").ok().as_deref() == Some("1") {
        eprintln!("SKIP: CLIPTRIM_CI=1 では実素材を使う試験を実行しません");
        return;
    }
    if std::env::var("CLIPTRIM_MEDIA_TESTS").is_err() {
        return;
    }
    let source = std::env::var("CLIPTRIM_REAL_SOURCE")
        .unwrap_or_else(|_| "D:/obs/Replay 2026-11-07 15-13-25.mp4".to_string());
    if !std::path::Path::new(&source).is_file() {
        return;
    }
    let table = sample_table::try_read(&source).expect("table");
    let binding = table.video_tracks();
    let track = binding[0].clone();
    let keys: Vec<usize> = (0..track.sample_count())
        .filter(|&i| track.sample_at(i).is_key)
        .collect();
    eprintln!(
        "総サンプル {} / キーフレーム {}（間隔 {:.0}）",
        track.sample_count(),
        keys.len(),
        track.sample_count() as f64 / keys.len().max(1) as f64
    );

    let mut file = std::fs::File::open(&source).unwrap();
    let mut decoder = rust_h265::decoder::Decoder::new()
        .with_display_order()
        .with_threads(1);
    let n = 20.min(keys.len());
    let mut buffer = Vec::new();
    let mut decoded = 0u64;
    let ((), elapsed) = cliptrim_test_support::measure(|| {
        for &k in keys.iter().take(n) {
            let sample = track.sample_at(k);
            buffer.resize(sample.size as usize, 0);
            file.seek(SeekFrom::Start(sample.position as u64)).unwrap();
            file.read_exact(&mut buffer).unwrap();
            for nal in rust_h265::nal::parse_hvcc(&buffer, 4) {
                if let Ok(Some(_)) = decoder.decode_nal(&nal) {
                    decoded += 1;
                }
                while decoder.next_output().is_some() {
                    decoded += 1;
                }
            }
        }
    });
    let per = elapsed.as_secs_f64() / n as f64;
    eprintln!(
        "{} キーフレーム復号: {:?}（1枚 {:.1}ms、出力 {} フレーム）/ 3600枚なら直列 {:.0}s・8並列 {:.0}s",
        n,
        elapsed,
        per * 1000.0,
        decoded,
        per * 3600.0,
        per * 3600.0 / 8.0
    );
}
