//! MF ネイティブサムネイルの実素材検証（N4）。

use cliptrim_media::cancel::CancelToken;
use cliptrim_media::imaging::mf_thumbnail;

fn enabled() -> bool {
    if std::env::var("CLIPTRIM_CI").ok().as_deref() == Some("1") {
        eprintln!(
            "SKIP: CLIPTRIM_CI=1 では GPU/Media Foundation または実素材を使う試験を実行しません"
        );
        return false;
    }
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
    let (result, elapsed) = cliptrim_test_support::measure(|| {
        mf_thumbnail::decode_keyframes_native(&src, 320, 0.0, 31.0, &CancelToken::new())
    });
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

/// 10-bit（P010 出力）入力でもサムネイルが健全に生成されること。
/// 素材は開発用 ffmpeg でその場生成する（配布物には ffmpeg は無いが試験は開発用）。
#[test]
fn native_keyframe_thumbnails_support_10bit() {
    if !enabled() {
        return;
    }
    let dir = std::env::temp_dir().join("cliptrim-mf-10bit");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("test10bit.mp4");
    if !path.is_file() {
        let status = std::process::Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=1280x720:rate=60:duration=3",
                "-c:v",
                "libx265",
                "-pix_fmt",
                "yuv420p10le",
                "-x265-params",
                "keyint=30:min-keyint=30",
                "-tag:v",
                "hvc1",
                "-y",
            ])
            .arg(&path)
            .status();
        if !matches!(status, Ok(s) if s.success()) {
            eprintln!("ffmpeg が無いので 10-bit 試験を飛ばす（開発環境依存）");
            return;
        }
    }
    let result = mf_thumbnail::decode_keyframes_native(
        path.to_str().unwrap(),
        320,
        0.0,
        10.0,
        &CancelToken::new(),
    );
    let frames = result.expect("10-bit 入力で MF 復号の前提が合いません（P010 経路が壊れている）");
    assert!(!frames.is_empty(), "10-bit でフレームが取れない");
    for (pts, frame) in &frames {
        assert_eq!(320, frame.width, "pts={pts}");
        assert_eq!(180, frame.height, "pts={pts}");
        // testsrc2 はカラフルなので、壊れた画像でなければ分散が十分ある
        let mean = frame.bgra_pixels.iter().map(|&b| b as f64).sum::<f64>()
            / frame.bgra_pixels.len() as f64;
        let variance = frame
            .bgra_pixels
            .iter()
            .map(|&b| (b as f64 - mean).powi(2))
            .sum::<f64>()
            / frame.bgra_pixels.len() as f64;
        assert!(
            variance > 100.0,
            "pts={pts} 分散が低すぎる（壊れた画像の可能性）: {variance}"
        );
        assert!(
            mean > 20.0 && mean < 235.0,
            "pts={pts} 平均輝度が異常: {mean}"
        );
    }
    eprintln!("10-bit: {} フレーム健全", frames.len());
}

/// 疎キー復号は要求に最も近いキーだけを返し、窓での復号と画素が一致する（監査 perf#8）。
#[test]
fn sparse_keys_decode_only_nearest_and_match_windowed() {
    if !enabled() {
        return;
    }
    let dir = std::env::temp_dir().join("cliptrim-mf-sparse");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("sparse8bit.mp4");
    if !path.is_file() {
        // 10 秒・keyint=30（60fps で 0.5 秒ごとにキー。計 20 キー）。
        let status = std::process::Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=1280x720:rate=60:duration=10",
                "-c:v",
                "libx265",
                "-pix_fmt",
                "yuv420p",
                "-x265-params",
                "keyint=30:min-keyint=30",
                "-tag:v",
                "hvc1",
                "-y",
            ])
            .arg(&path)
            .status();
        if !matches!(status, Ok(s) if s.success()) {
            eprintln!("ffmpeg が無いので疎キー試験を飛ばす（開発環境依存）");
            return;
        }
    }
    let src = path.to_str().unwrap();
    let cancel = CancelToken::new();
    // 疎な要求（1.0s・5.0s・9.0s）は 3 キーだけを返す。窓なら 20 キー。
    let sparse = mf_thumbnail::decode_sparse_keys_native(src, 320, &[1.0, 5.0, 9.0], &cancel)
        .expect("MF 復号の前提が合いません");
    assert_eq!(sparse.len(), 3, "疎キーは要求分だけ: {}", sparse.len());
    // 窓での復号と同じ pts の画素が一致する。
    let windowed = mf_thumbnail::decode_keyframes_native(src, 320, 0.0, 10.5, &cancel)
        .expect("MF 復号の前提が合いません");
    assert!(windowed.len() >= 15, "窓には全キー: {}", windowed.len());
    for (pts, frame) in &sparse {
        let reference = windowed.get(pts).expect("疎キーの pts は窓にもある");
        assert_eq!(
            frame.bgra_pixels, reference.bgra_pixels,
            "pts={pts} の画素が窓と一致しない"
        );
    }
}
