use std::path::PathBuf;

use anyhow::{Context, Result};
use hl_analysis::{
    AnalyzeOptions, AudioLabelDocument, analyze_media, evaluate_audio_events,
    summarize_audio_evaluations,
};

fn main() -> Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.len() < 2 {
        anyhow::bail!(
            "usage: hl_audio_eval <labels-json> <media> [<labels-json> <media> ...] [artifact-dir]"
        );
    }
    let mut pairs = Vec::new();
    let mut artifact_dir = None;
    let mut index = 0;
    while index + 1 < args.len() {
        pairs.push((PathBuf::from(&args[index]), PathBuf::from(&args[index + 1])));
        index += 2;
    }
    if index < args.len() {
        artifact_dir = Some(PathBuf::from(&args[index]));
    }

    let mut evaluations = Vec::new();
    let mut per_media = Vec::new();
    for (labels_path, media_path) in pairs {
        let labels: AudioLabelDocument = serde_json::from_str(
            &std::fs::read_to_string(&labels_path)
                .with_context(|| format!("read {}", labels_path.display()))?,
        )?;
        let analysis = analyze_media(
            &media_path,
            &AnalyzeOptions {
                sample_fps: 4.0,
                max_duration_seconds: Some(180.0),
                sample_width: 480,
                evidence_dir: None,
                source_type: Some("replayPov".into()),
                killfeed_mode: Default::default(),
            },
        )?;
        let evaluation = evaluate_audio_events(&labels, &analysis.events, 0.05);
        per_media.push(serde_json::json!({
            "media": media_path,
            "evaluation": evaluation,
            "acceptedAudioEvents": analysis.events.iter().filter(|event| {
                matches!(event.kind.as_str(), "fireCandidate" | "hitCandidate" | "killConfirmSoundCandidate")
                    && event.confidence >= 0.50
            }).collect::<Vec<_>>(),
        }));
        evaluations.push(evaluation);
    }
    let aggregate = summarize_audio_evaluations(&evaluations);
    let output = serde_json::json!({
        "toleranceSeconds": 0.05,
        "aggregate": aggregate,
        "perMedia": per_media,
    });
    if let Some(dir) = artifact_dir {
        std::fs::create_dir_all(&dir)?;
        std::fs::write(
            dir.join("audio-evaluation.json"),
            serde_json::to_string_pretty(&output)?,
        )?;
    }
    println!("{}", serde_json::to_string_pretty(&output)?);
    Ok(())
}
