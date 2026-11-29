use std::path::PathBuf;

use anyhow::{Context, Result};
use hl_analysis::extract_video_frames;
use hl_render::input::VideoInput;

// 480px/4fps の legacy killfeed 解析と同じ縮小フレームを、右上行の周辺だけ
// 生 RGB で保存する診断用。検出器を変えた再実験で decode を繰り返さないための
// 入力であり、評価や既定検出の結果キャッシュには使わない。
fn main() -> Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.len() < 2 || args.len() > 5 {
        anyhow::bail!(
            "usage: hl_dump_killfeed_frames <media-mp4> <output-dir> [sample-width] [sample-fps] [max-duration-seconds]"
        );
    }
    let media_path = PathBuf::from(&args[0]);
    let output_dir = PathBuf::from(&args[1]);
    let sample_width = args
        .get(2)
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or(480);
    let sample_fps = args
        .get(3)
        .and_then(|value| value.parse::<f64>().ok())
        .unwrap_or(4.0);
    let max_duration_seconds = args
        .get(4)
        .and_then(|value| value.parse::<f64>().ok())
        .unwrap_or(180.0);

    let input =
        VideoInput::open(&media_path).with_context(|| format!("open {}", media_path.display()))?;
    let duration = max_duration_seconds.min(input.duration_seconds);
    let count = (duration * sample_fps).floor().max(1.0) as usize;
    let times = (0..count)
        .map(|index| (index as f64 / sample_fps).min(input.duration_seconds - 1e-6))
        .collect::<Vec<_>>();
    let frames = extract_video_frames(&media_path, &times, sample_width)
        .with_context(|| format!("extract {}", media_path.display()))?;
    if frames.is_empty() {
        anyhow::bail!("no frames extracted");
    }

    let full_width = frames[0].frame.width as usize;
    let full_height = frames[0].frame.height as usize;
    // legacy detector は x=0.66..1.0, y=0.088..0.271 だけを見る。
    // 480x270 では x316..480, y24..73。視認と将来の座標調査用に少し広げる。
    let crop_x = (full_width as f64 * 0.625).floor() as usize;
    let crop_y = (full_height as f64 * 0.055).floor() as usize;
    let crop_right = full_width;
    let crop_bottom = (full_height as f64 * 0.32).ceil() as usize;
    let crop_width = crop_right - crop_x;
    let crop_height = crop_bottom - crop_y;

    std::fs::create_dir_all(&output_dir)
        .with_context(|| format!("create {}", output_dir.display()))?;
    let rgb_path = output_dir.join("frames.rgb");
    let mut rgb = Vec::with_capacity(frames.len() * crop_width * crop_height * 3);
    for timed in &frames {
        if timed.frame.width as usize != full_width || timed.frame.height as usize != full_height {
            anyhow::bail!("frame size changed during extraction");
        }
        for y in crop_y..crop_bottom {
            let row = y * full_width;
            for x in crop_x..crop_right {
                let src = (row + x) * 3;
                rgb.extend_from_slice(&timed.frame.rgb[src..src + 3]);
            }
        }
    }
    std::fs::write(&rgb_path, rgb).with_context(|| format!("write {}", rgb_path.display()))?;

    let manifest = serde_json::json!({
        "schemaVersion": 1,
        "mediaFile": media_path,
        "sampleWidth": sample_width,
        "sampleFps": sample_fps,
        "maxDurationSeconds": max_duration_seconds,
        "fullWidth": full_width,
        "fullHeight": full_height,
        "cropX": crop_x,
        "cropY": crop_y,
        "cropWidth": crop_width,
        "cropHeight": crop_height,
        "frameCount": frames.len(),
        "times": frames.iter().map(|frame| frame.time).collect::<Vec<_>>(),
        "frameIndices": frames.iter().map(|frame| frame.frame_index).collect::<Vec<_>>(),
        "rgbFile": "frames.rgb",
        "pixelFormat": "rgb24-row-major-no-padding",
    });
    let manifest_path = output_dir.join("manifest.json");
    std::fs::write(&manifest_path, serde_json::to_string_pretty(&manifest)?)
        .with_context(|| format!("write {}", manifest_path.display()))?;
    println!(
        "wrote {} frames ({}x{} crop from {}x{}) to {}",
        frames.len(),
        crop_width,
        crop_height,
        full_width,
        full_height,
        output_dir.display()
    );
    Ok(())
}
