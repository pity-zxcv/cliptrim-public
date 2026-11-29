use std::path::PathBuf;

use anyhow::{Context, Result};
use hl_analysis::{AnalyzeOptions, analyze_media};
use hl_render::audio::{AUDIO_CHANNELS, AUDIO_SAMPLE_RATE, synthetic_click_track, write_wav_pcm16};

fn main() -> Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.len() != 2 {
        anyhow::bail!("usage: phase3_demo <replay-mp4> <artifact-dir>");
    }
    let media = PathBuf::from(&args[0]);
    let out = PathBuf::from(&args[1]);
    std::fs::create_dir_all(&out)?;
    let evidence = out.join("evidence");
    let analysis = analyze_media(
        &media,
        &AnalyzeOptions {
            sample_fps: 2.0,
            max_duration_seconds: Some(180.0),
            sample_width: 480,
            evidence_dir: Some(evidence.clone()),
            source_type: Some("replayPov".into()),
            killfeed_mode: Default::default(),
        },
    )?;
    let analysis_path = out.join("replay-analysis.json");
    std::fs::write(&analysis_path, serde_json::to_string_pretty(&analysis)?)?;

    let click = synthetic_click_track(30.0, 128.0);
    let bgm_path = out.join("synthetic-click-128bpm.wav");
    write_wav_pcm16(&bgm_path, &click, AUDIO_SAMPLE_RATE, AUDIO_CHANNELS as u16)?;
    let pcm =
        hl_render::audio::decode_audio_file(&bgm_path).context("decode synthetic click BGM")?;
    let bgm_analysis = hl_analysis::analyze_pcm(&pcm);
    let bgm_path_json = out.join("click-bgm-analysis.json");
    std::fs::write(&bgm_path_json, serde_json::to_string_pretty(&bgm_analysis)?)?;

    let kill_events = analysis
        .events
        .iter()
        .filter(|e| e.kind.contains("killFeed"))
        .count();
    let gunshots = analysis
        .events
        .iter()
        .filter(|e| e.kind == "gunshotCandidate")
        .count();
    let hits = analysis
        .events
        .iter()
        .filter(|e| e.kind == "hitSoundCandidate")
        .count();
    let summary = serde_json::json!({
        "media": media,
        "analysisJson": analysis_path,
        "evidenceDir": evidence,
        "analyzedSeconds": analysis.video.as_ref().map(|v| v.analyzed_frame_count as f64 / v.sample_fps),
        "eventCounts": {
            "killFeed": kill_events,
            "gunshotCandidate": gunshots,
            "hitSoundCandidate": hits,
            "sceneChange": analysis.events.iter().filter(|e| e.kind == "sceneChange").count(),
        },
        "firstEvents": analysis.events.iter().take(30).collect::<Vec<_>>(),
        "bgm": {
            "path": bgm_path,
            "analysisJson": bgm_path_json,
            "targetBpm": 128.0,
            "estimatedBpm": bgm_analysis.tempo.bpm,
            "tempoConfidence": bgm_analysis.tempo.confidence,
            "beatCount": bgm_analysis.beats.len(),
            "downbeatCount": bgm_analysis.downbeats.len(),
        }
    });
    let summary_path = out.join("demo-summary.json");
    std::fs::write(&summary_path, serde_json::to_string_pretty(&summary)?)?;
    println!("{}", serde_json::to_string_pretty(&summary)?);
    Ok(())
}
