use std::path::PathBuf;

use anyhow::Result;
use hl_analysis::{AnalyzeOptions, analyze_media};

fn main() -> Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.len() != 3 {
        anyhow::bail!("usage: hl_audio_probe <media> <start> <end>");
    }
    let analysis = analyze_media(
        &PathBuf::from(&args[0]),
        &AnalyzeOptions {
            sample_fps: 1.0,
            max_duration_seconds: Some(180.0),
            sample_width: 320,
            evidence_dir: None,
            source_type: Some("replayPov".into()),
            killfeed_mode: Default::default(),
        },
    )?;
    let start = args[1].parse::<f64>()?;
    let end = args[2].parse::<f64>()?;
    let rows = analysis
        .audio
        .as_ref()
        .map(|audio| {
            audio
                .onsets
                .iter()
                .filter(|onset| onset.time >= start && onset.time <= end)
                .map(|onset| {
                    serde_json::json!({
                        "time": onset.time,
                        "strength": onset.strength,
                        "tonePairScore": onset.tone_pair_score,
                        "hitTemplateCorrelation": onset.hit_template_correlation,
                        "killTemplateCorrelation": onset.kill_template_correlation,
                        "peakRms": onset.peak_rms,
                        "decay150Ms": onset.decay_150ms,
                        "centroidHz": onset.spectral_centroid_hz,
                        "peakFraction": onset.spectral_peak_fraction,
                        "flatness": onset.spectral_flatness,
                        "durationMs": onset.duration_ms,
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    println!("{}", serde_json::to_string_pretty(&rows)?);
    Ok(())
}
