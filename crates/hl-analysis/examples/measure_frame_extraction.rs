use std::path::PathBuf;
use std::time::Instant;

use anyhow::Result;
use hl_analysis::extract_analysis_frames;
use hl_render::input::VideoInput;

fn main() -> Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.len() != 2 {
        anyhow::bail!("usage: measure_frame_extraction <media-mp4> <artifact-dir>");
    }
    let media = PathBuf::from(&args[0]);
    let artifact = PathBuf::from(&args[1]);
    std::fs::create_dir_all(&artifact)?;
    let input = VideoInput::open(&media)?;
    let end = (input.duration_seconds - 1.0).max(0.0);
    let sparse_times = [0.1, end * 0.33, end * 0.66, end]
        .into_iter()
        .map(|time| time.max(0.0))
        .collect::<Vec<_>>();
    let dense_times = (0..((end * 4.0).floor() as usize + 1))
        .map(|index| index as f64 / 4.0)
        .collect::<Vec<_>>();

    let started = Instant::now();
    let sparse = extract_analysis_frames(&media, &sparse_times, 160)?;
    let sparse_ms = started.elapsed().as_secs_f64() * 1000.0;
    let started = Instant::now();
    let dense = extract_analysis_frames(&media, &dense_times, 160)?;
    let dense_ms = started.elapsed().as_secs_f64() * 1000.0;

    let summary = serde_json::json!({
        "media": media,
        "durationSeconds": input.duration_seconds,
        "fps": input.fps,
        "frameCount": input.frame_count,
        "sparseTimes": sparse_times,
        "sparseFrameCount": sparse.len(),
        "sparseExtractionMs": sparse_ms,
        "denseSampleCount": dense_times.len(),
        "denseFrameCount": dense.len(),
        "denseExtractionMs": dense_ms,
        "speedupVsDenseDecode": dense_ms / sparse_ms.max(0.001),
        "note": "denseExtractionMs は旧実装が離れた sparse target でも最初から最後まで連続デコードした場合の近似的な上限。dense 側は縮小/readback 対象フレーム数も多いため、デコード量だけの差ではない",
    });
    let path = artifact.join("frame-extraction-measurement.json");
    std::fs::write(&path, serde_json::to_string_pretty(&summary)?)?;
    println!("{}", serde_json::to_string_pretty(&summary)?);
    Ok(())
}
