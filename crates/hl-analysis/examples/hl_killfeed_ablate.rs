use std::path::PathBuf;

use anyhow::Result;
use hl_analysis::{
    KillfeedAnalysisMode, KillfeedLabelDocument, analyze_video_samples, evaluate_killfeed,
    extract_analysis_frames,
};
use hl_render::input::VideoInput;

fn main() -> Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.len() != 3 {
        anyhow::bail!("usage: hl_killfeed_ablate <labels-json> <media-mp4> <artifact-dir>");
    }
    let labels_path = PathBuf::from(&args[0]);
    let media_path = PathBuf::from(&args[1]);
    let artifact_dir = PathBuf::from(&args[2]);
    let labels: KillfeedLabelDocument =
        serde_json::from_str(&std::fs::read_to_string(&labels_path)?)?;
    let input = VideoInput::open(&media_path)?;
    let duration = input.duration_seconds.min(180.0);
    let sample_fps = 4.0;
    let count = (duration * sample_fps).floor().max(1.0) as usize;
    let times = (0..count)
        .map(|index| (index as f64 / sample_fps).min(input.duration_seconds - 1e-6))
        .collect::<Vec<_>>();
    let frames = extract_analysis_frames(&media_path, &times, 480)?;
    let modes = [
        KillfeedAnalysisMode::LegacyFullFrame,
        KillfeedAnalysisMode::TrackerV6FullFrame,
        KillfeedAnalysisMode::LegacyRoi,
        KillfeedAnalysisMode::RoiV6,
    ];
    let mut summary = Vec::new();
    for mode in modes {
        let (_, events) =
            analyze_video_samples(&frames, sample_fps, Some("replayPov"), None, mode)?;
        let evaluation = evaluate_killfeed(&labels, &events, 0.5);
        let out = serde_json::json!({
            "mode": mode.as_str(),
            "evaluation": evaluation,
            "eventCounts": {
                "killFeedLineCandidate": events.iter().filter(|event| event.kind == "killFeedLineCandidate").count(),
                "ownKillCandidate": events.iter().filter(|event| event.kind == "ownKillCandidate").count(),
            },
            "events": events.iter().filter(|event| {
                event.kind == "killFeedLineCandidate" || event.kind == "ownKillCandidate"
            }).collect::<Vec<_>>(),
        });
        let mode_dir = artifact_dir.join(mode.as_str());
        std::fs::create_dir_all(&mode_dir)?;
        std::fs::write(
            mode_dir.join("killfeed-evaluation.json"),
            serde_json::to_string_pretty(&out)?,
        )?;
        summary.push(out);
    }
    std::fs::create_dir_all(&artifact_dir)?;
    std::fs::write(
        artifact_dir.join("ablation-summary.json"),
        serde_json::to_string_pretty(&summary)?,
    )?;
    for row in &summary {
        println!(
            "{} rows={}/{}/{} own={}/{}/{}",
            row["mode"].as_str().unwrap_or("?"),
            row["evaluation"]["allRows"]["truePositives"],
            row["evaluation"]["allRows"]["falsePositives"],
            row["evaluation"]["allRows"]["falseNegatives"],
            row["evaluation"]["ownKills"]["truePositives"],
            row["evaluation"]["ownKills"]["falsePositives"],
            row["evaluation"]["ownKills"]["falseNegatives"],
        );
    }
    Ok(())
}
