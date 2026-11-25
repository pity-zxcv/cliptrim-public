//! MF ネイティブサムネイルの実素材検証（N4）。

use std::time::Instant;

use cliptrim_media::cancel::CancelToken;
use cliptrim_media::imaging::mf_thumbnail;

fn enabled() -> bool {
    std::env::var("CLIPTRIM_MEDIA_TESTS").is_ok()
}

fn source() -> String {
    std::env::var("CLIPTRIM_REAL_SOURCE")
        .unwrap_or_else(|_| "D:/obs/Replay 2026-11-07 15-13-25.mp4".to_string())
}

/// 0〜31 秒のキーフレームを復号し、枚数・寸法・画素の健全性と速度を見る。
#[test]
fn native_keyframe_thumbnails_are_valid() {
    if !enabled() {
        return;
    }
    let src = source();
    if !std::path::Path::new(&src).is_file() {
        return;
    }
    let started = Instant::now();
    let result = mf_thumbnail::decode_keyframes_native(&src, 320, 0.0, 31.0, &CancelToken::new());
    let elapsed = started.elapsed();
    let frames = result.expect("MF 復号の前提が合いません");
    eprintln!("{} フレームを {:?} で復号+変換", frames.len(), elapsed);
    assert!(
        frames.len() >= 25,
        "キーフレームが足りない: {}",
        frames.len()
    );
    eprintln!(
        "1枚あたり {:.1}ms",
        elapsed.as_secs_f64() * 1000.0 / frames.len() as f64
    );

    for (pts, frame) in &frames {
        assert_eq!(320, frame.width, "pts={pts}");
        assert!(
            frame.height > 0 && frame.height % 2 == 0,
            "pts={pts} height={}",
            frame.height
        );
        assert_eq!(
            (frame.width * frame.height * 4) as usize,
            frame.bgra_pixels.len(),
            "pts={pts}"
        );
        // 画素の健全性: 真っ黒・真っ白でないこと（分散が 0 でない）
        let mean = frame.bgra_pixels.iter().map(|&b| b as u64).sum::<u64>() as f64
            / frame.bgra_pixels.len() as f64;
        let var = frame
            .bgra_pixels
            .iter()
            .map(|&b| (b as f64 - mean).powi(2))
            .sum::<f64>()
            / frame.bgra_pixels.len() as f64;
        assert!(var > 10.0, "pts={pts} が無地の疑い（分散 {var}）");
    }
    eprintln!("全フレーム健全（寸法・分散）");
}
