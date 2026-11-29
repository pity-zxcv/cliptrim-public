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
    // dense 側は 0.25 秒格子なので、sparse 側も同じ格子に合わせる。
    // これにより再シーク抽出と連続抽出で同じ presentation index を直接比較できる。
    let dense_last_index = (end * 4.0).floor().max(0.0) as usize;
    let sparse_times = [
        0,
        dense_last_index / 3,
        dense_last_index * 2 / 3,
        dense_last_index,
    ]
    .into_iter()
    .map(|index| index as f64 / 4.0)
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

    let mut matching_indices = 0usize;
    let mut mismatched_indices = Vec::new();
    for sparse_frame in &sparse {
        if let Some(dense_frame) = dense
            .iter()
            .find(|frame| frame.frame_index == sparse_frame.frame_index)
        {
            matching_indices += 1;
            if frame_hash(&sparse_frame.frame) != frame_hash(&dense_frame.frame)
                || sparse_frame.killfeed_roi.as_ref().map(frame_hash)
                    != dense_frame.killfeed_roi.as_ref().map(frame_hash)
            {
                mismatched_indices.push(sparse_frame.frame_index);
            }
        }
    }

    let sparse_matches_dense = mismatched_indices.is_empty() && matching_indices == sparse.len();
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
        "matchingSparseFrameCount": matching_indices,
        "sparseDensePixelMismatches": mismatched_indices,
        "sparseMatchesDenseDecode": sparse_matches_dense,
        "note": "denseExtractionMs は旧実装が離れた sparse target でも最初から最後まで連続デコードした場合の近似的な上限。dense 側は縮小/readback 対象フレーム数も多いため、デコード量だけの差ではない",
    });
    let path = artifact.join("frame-extraction-measurement.json");
    std::fs::write(&path, serde_json::to_string_pretty(&summary)?)?;
    println!("{}", serde_json::to_string_pretty(&summary)?);
    Ok(())
}

fn frame_hash(frame: &hl_analysis::RgbFrame) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in frame
        .width
        .to_le_bytes()
        .into_iter()
        .chain(frame.height.to_le_bytes())
        .chain(frame.rgb.iter().copied())
    {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}
