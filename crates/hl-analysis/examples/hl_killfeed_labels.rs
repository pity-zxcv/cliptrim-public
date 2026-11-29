use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use hl_analysis::{
    KILL_FEED_ROI, KillLabelAction, count_label_candidates, crop_normalized, default_cache_dir,
    extract_video_frames, load_label_candidates, nearest_frame, promote_label_candidates,
    write_rgb_png,
};

fn usage() -> ! {
    eprintln!(
        "usage:\n  hl_killfeed_labels count [cache-root]\n  hl_killfeed_labels promote <candidate-json> <output-fixture-json> --confirm <reviewer>\n  hl_killfeed_labels export <output-dir> <candidate-json>... [--sample-width <px>]"
    );
    std::process::exit(2);
}

fn media_path(document: &hl_analysis::KillLabelCandidateDocument) -> PathBuf {
    let direct = PathBuf::from(&document.identity.path);
    if direct.exists() {
        direct
    } else {
        PathBuf::from(&document.media_root).join(&document.media_file)
    }
}

fn count(args: &[String]) -> Result<()> {
    let root = args
        .first()
        .map(PathBuf::from)
        .unwrap_or_else(default_cache_dir);
    let counts = count_label_candidates(&root);
    println!("{}", serde_json::to_string_pretty(&counts)?);
    Ok(())
}

fn promote(args: &[String]) -> Result<()> {
    if args.len() < 4 || args[2] != "--confirm" {
        bail!("promote requires: <candidate-json> <output-fixture-json> --confirm <reviewer>");
    }
    let document = promote_label_candidates(Path::new(&args[0]), Path::new(&args[1]), &args[3])?;
    println!("promoted {} events to {}", document.events.len(), args[1]);
    Ok(())
}

fn export(args: &[String]) -> Result<()> {
    if args.len() < 2 {
        usage();
    }
    let output_dir = PathBuf::from(&args[0]);
    let mut label_paths = Vec::new();
    let mut sample_width = 480_u32;
    let mut index = 1;
    while index < args.len() {
        if args[index] == "--sample-width" {
            sample_width = args
                .get(index + 1)
                .and_then(|value| value.parse().ok())
                .context("--sample-width requires pixels")?;
            index += 2;
        } else {
            label_paths.push(PathBuf::from(&args[index]));
            index += 1;
        }
    }
    std::fs::create_dir_all(&output_dir)?;
    let mut rows = Vec::new();
    for label_path in label_paths {
        let document = load_label_candidates(&label_path)
            .with_context(|| format!("read {}", label_path.display()))?;
        let media = media_path(&document);
        let times = document
            .events
            .iter()
            .map(|event| event.time)
            .collect::<Vec<_>>();
        let frames = extract_video_frames(&media, &times, sample_width)
            .with_context(|| format!("extract {}", media.display()))?;
        let media_slug = document
            .media_file
            .chars()
            .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
            .collect::<String>()
            .trim_matches('-')
            .to_string();
        for (event_index, event) in document.events.iter().enumerate() {
            let Some(frame) = nearest_frame(&frames, event.time) else {
                continue;
            };
            let crop = crop_normalized(
                &frame.frame,
                KILL_FEED_ROI.x,
                KILL_FEED_ROI.y,
                KILL_FEED_ROI.width,
                KILL_FEED_ROI.height,
            );
            let image_name = format!(
                "{}-{:04}-{}.png",
                media_slug,
                event_index,
                event.action.as_str()
            );
            let image_path = output_dir.join(&image_name);
            write_rgb_png(&crop, &image_path)?;
            rows.push(serde_json::json!({
                "imagePath": image_name,
                "mediaFile": document.media_file.clone(),
                "mediaIdentity": document.identity.clone(),
                "time": event.time,
                "kind": event.kind,
                "action": event.action,
                "negative": event.action == KillLabelAction::Rejected,
                "manual": event.manual,
                "confidence": event.confidence,
                "sourceTime": event.source_time,
                "sourceKind": event.source_kind,
                "certainty": event.certainty,
                "note": event.note,
            }));
        }
    }
    std::fs::write(
        output_dir.join("labels.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "schemaVersion": 1,
            "purpose": "shadow model row-crop export; no training is performed here",
            "rows": rows,
        }))?,
    )?;
    println!("wrote export to {}", output_dir.display());
    Ok(())
}

fn main() -> Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.is_empty() {
        usage();
    }
    match args[0].as_str() {
        "count" => count(&args[1..]),
        "promote" => promote(&args[1..]),
        "export" | "export-crops" => export(&args[1..]),
        _ => usage(),
    }
}
