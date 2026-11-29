use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use hl_analysis::{
    AnalyzeOptions, KillfeedAnalysisMode, KillfeedEvaluationSetDocument, KillfeedLabelDocument,
    analyze_media, evaluate_killfeed, summarize_evaluations,
};

fn main() -> Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.len() < 2 || args.len() > 6 {
        anyhow::bail!(
            "usage: hl_killfeed_eval_set <sets-json> <set-name> [artifact-dir] [sample-width] [sample-fps] [legacy|tracker|roi|v6]"
        );
    }
    let sets_path = PathBuf::from(&args[0]);
    let set_name = &args[1];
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

    let manifest: KillfeedEvaluationSetDocument = serde_json::from_str(
        &std::fs::read_to_string(&sets_path)
            .with_context(|| format!("read {}", sets_path.display()))?,
    )?;
    let set = manifest
        .set(set_name)
        .with_context(|| format!("evaluation set not found: {set_name}"))?;
    let fixture_root = sets_path.parent().unwrap_or_else(|| Path::new("."));

    let mut evaluations = Vec::new();
    let mut per_media = Vec::new();
    for label_file in &set.labels {
        let labels_path = fixture_root.join(label_file);
        let labels: KillfeedLabelDocument = serde_json::from_str(
            &std::fs::read_to_string(&labels_path)
                .with_context(|| format!("read {}", labels_path.display()))?,
        )?;
        let media_path = PathBuf::from(&labels.media_root).join(&labels.media_file);
        let media_slug = slugify(&labels.media_file);
        let media_artifact_dir = artifact_dir.as_ref().map(|dir| dir.join(&media_slug));
        let evidence_dir = media_artifact_dir.as_ref().map(|dir| dir.join("evidence"));
        if let Some(dir) = &media_artifact_dir {
            std::fs::create_dir_all(dir)?;
        }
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
        )
        .with_context(|| format!("analyze {}", media_path.display()))?;
        let evaluation = evaluate_killfeed(&labels, &analysis.events, 0.5);
        let detail = serde_json::json!({
            "labels": labels_path,
            "media": media_path,
            "evaluation": evaluation.clone(),
            "eventCounts": {
                "killFeedLineCandidate": analysis.events.iter().filter(|event| event.kind == "killFeedLineCandidate").count(),
                "ownKillCandidate": analysis.events.iter().filter(|event| event.kind == "ownKillCandidate").count(),
            },
            "events": analysis.events.iter().filter(|event| {
                event.kind == "killFeedLineCandidate" || event.kind == "ownKillCandidate"
            }).collect::<Vec<_>>(),
        });
        if let Some(dir) = &media_artifact_dir {
            std::fs::write(
                dir.join("analysis.json"),
                serde_json::to_string_pretty(&analysis)?,
            )?;
            std::fs::write(
                dir.join("killfeed-evaluation.json"),
                serde_json::to_string_pretty(&detail)?,
            )?;
        }
        per_media.push(serde_json::json!({
            "labels": label_file,
            "mediaFile": labels.media_file,
            "evaluation": evaluation.clone(),
        }));
        evaluations.push(evaluation);
    }

    let aggregate = summarize_evaluations(&evaluations);
    let output = serde_json::json!({
        "setName": set.name,
        "toleranceSeconds": 0.5,
        "sampleWidth": sample_width,
        "sampleFps": sample_fps,
        "killfeedMode": killfeed_mode.as_str(),
        "aggregate": aggregate,
        "perMedia": per_media,
    });
    if let Some(dir) = artifact_dir {
        std::fs::create_dir_all(&dir)?;
        std::fs::write(
            dir.join("killfeed-set-evaluation.json"),
            serde_json::to_string_pretty(&output)?,
        )?;
    }
    println!("{}", serde_json::to_string_pretty(&output)?);
    Ok(())
}

fn slugify(media_file: &str) -> String {
    let stem = Path::new(media_file)
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| media_file.to_string());
    let mut slug = String::new();
    let mut last_was_dash = false;
    for ch in stem.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            last_was_dash = false;
        } else if !last_was_dash {
            slug.push('-');
            last_was_dash = true;
        }
    }
    slug.trim_matches('-').to_string()
}
