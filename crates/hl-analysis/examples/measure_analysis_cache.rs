use std::path::PathBuf;
use std::time::Instant;

use anyhow::Result;
use hl_analysis::{AnalyzeOptions, analyze_cached};

fn main() -> Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if !(2..=3).contains(&args.len()) {
        anyhow::bail!("usage: measure_analysis_cache <media> <artifact-dir> [sample-fps]");
    }
    let media = PathBuf::from(&args[0]);
    let artifact = PathBuf::from(&args[1]);
    let cache = artifact.join("cache");
    std::fs::create_dir_all(&cache)?;
    let mut options = AnalyzeOptions::highlight_video();
    if let Some(fps) = args.get(2) {
        options.sample_fps = fps.parse::<f64>()?;
    }

    let started = Instant::now();
    let cold = analyze_cached(&media, &options, &cache)?;
    let cold_ms = started.elapsed().as_secs_f64() * 1000.0;
    let started = Instant::now();
    let warm = analyze_cached(&media, &options, &cache)?;
    let warm_ms = started.elapsed().as_secs_f64() * 1000.0;

    let kill_count = warm
        .document
        .events
        .iter()
        .filter(|event| hl_analysis::is_kill_event(&event.kind))
        .count();
    let summary = serde_json::json!({
        "media": media,
        "mediaBytes": std::fs::metadata(&media).map(|m| m.len()).ok(),
        "options": {
            "sampleFps": options.sample_fps,
            "sampleWidth": options.sample_width,
            "sourceType": options.source_type,
        },
        "coldAnalysisMs": cold_ms,
        "warmCacheMs": warm_ms,
        "coldFromCache": cold.from_cache,
        "warmFromCache": warm.from_cache,
        "warmCachePath": warm.cache_path,
        "killCandidateCount": kill_count,
        "eventCount": warm.document.events.len(),
        "note": "coldAnalysisMs は cache miss でキル候補がそろうまで、warmCacheMs は事前解析済み cache hit で同じ候補がそろうまでの proxy 計測"
    });
    let path = artifact.join("analysis-cache-measurement.json");
    std::fs::write(&path, serde_json::to_string_pretty(&summary)?)?;
    println!("{}", serde_json::to_string_pretty(&summary)?);
    Ok(())
}
