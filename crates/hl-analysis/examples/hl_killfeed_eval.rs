use std::path::PathBuf;

use anyhow::{Context, Result};
use hl_analysis::{
    AnalyzeOptions, KillfeedAnalysisMode, KillfeedLabelDocument, analyze_media, evaluate_killfeed,
};

fn main() -> Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.len() < 2 || args.len() > 6 {
        anyhow::bail!(
            "usage: hl_killfeed_eval <labels-json> <media-mp4> [artifact-dir] [sample-width] [sample-fps] [legacy|tracker|roi|v6]"
        );
    }
    let labels_path = PathBuf::from(&args[0]);
    let media_path = PathBuf::from(&args[1]);
    let artifact_dir = args.get(2).map(PathBuf::from);
    let sample_width = args
        .get(3)
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or(480);
    let sample_fps = args
        .get(4)
        .and_then(|value| value.parse::<f64>().ok())
        .unwrap_or(4.0);
    let killfeed_mode = args
        .get(5)
        .map(|value| {
            KillfeedAnalysisMode::parse(value)
                .unwrap_or_else(|| panic!("unknown killfeed mode: {value}"))
        })
        .unwrap_or_default();
    let labels: KillfeedLabelDocument = serde_json::from_str(
        &std::fs::read_to_string(&labels_path)
            .with_context(|| format!("read {}", labels_path.display()))?,
    )?;
    let evidence_dir = artifact_dir.as_ref().map(|dir| dir.join("evidence"));
    let analysis = analyze_media(
        &media_path,
        &AnalyzeOptions {
            sample_fps,
            max_duration_seconds: Some(180.0),
            sample_width,
            evidence_dir,
            source_type: Some("replayPov".into()),
            killfeed_mode,
        },
    )?;
    let evaluation = evaluate_killfeed(&labels, &analysis.events, 0.5);
    let output = serde_json::json!({
        "evaluation": evaluation,
        "eventCounts": {
            "killFeedLineCandidate": analysis.events.iter().filter(|event| event.kind == "killFeedLineCandidate").count(),
            "ownKillCandidate": analysis.events.iter().filter(|event| event.kind == "ownKillCandidate").count(),
        },
        "events": analysis.events.iter().filter(|event| {
            event.kind == "killFeedLineCandidate" || event.kind == "ownKillCandidate"
        }).collect::<Vec<_>>(),
    });
    if let Some(dir) = artifact_dir {
        std::fs::create_dir_all(&dir)?;
        std::fs::write(
            dir.join("analysis.json"),
            serde_json::to_string_pretty(&analysis)?,
        )?;
        std::fs::write(
            dir.join("killfeed-evaluation.json"),
            serde_json::to_string_pretty(&output)?,
        )?;
    }
    println!("{}", serde_json::to_string_pretty(&output)?);
    Ok(())
}
