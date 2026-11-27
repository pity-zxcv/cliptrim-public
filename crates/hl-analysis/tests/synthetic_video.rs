use std::path::{Path, PathBuf};

use anyhow::Result;
use hl_analysis::{KILL_FEED_ROI, analyze_video_samples, extract_video_frames};
use hl_render::encoder::{Nv12Encoder, Nv12EncoderSettings};
use hl_render::gpu::Gpu;

fn test_dir(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("hl-analysis-test-{}-{}", name, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_test_video(
    path: &Path,
    frame_count: usize,
    mut paint: impl FnMut(usize, &mut [u8], usize, usize),
) -> Result<()> {
    let width = 320u32;
    let height = 192u32;
    let gpu = Gpu::create()?;
    let mut encoder = Nv12Encoder::new(
        &gpu,
        path,
        &Nv12EncoderSettings {
            codec: "h264".into(),
            width,
            height,
            fps_num: 10,
            fps_den: 1,
            bitrate: 1_000_000,
            use_hardware: true,
        },
    )?;
    let mut nv12 = vec![0u8; width as usize * height as usize * 3 / 2];
    for frame in 0..frame_count {
        paint(frame, &mut nv12, width as usize, height as usize);
        encoder.write_nv12_bytes(&nv12)?;
    }
    encoder.finalize()?;
    Ok(())
}

fn fill_gray(data: &mut [u8], width: usize, height: usize, y_value: u8) {
    let y_size = width * height;
    data[..y_size].fill(y_value);
    data[y_size..].fill(128);
}

#[test]
fn synthetic_scene_change_video_is_detected() -> Result<()> {
    let dir = test_dir("scene");
    let video = dir.join("scene.mp4");
    write_test_video(&video, 30, |frame, data, width, height| {
        fill_gray(data, width, height, if frame < 15 { 42 } else { 190 });
    })?;
    let times = (0..30).map(|i| i as f64 / 10.0 + 0.02).collect::<Vec<_>>();
    let frames = extract_video_frames(&video, &times, 160)?;
    let (analysis, events) = analyze_video_samples(&frames, 10.0, None, None)?;
    assert!(
        analysis
            .scene_changes
            .iter()
            .any(|s| (s.time - 1.5).abs() < 0.25),
        "scene changes: {:?}",
        analysis.scene_changes
    );
    assert!(events.iter().any(|e| e.kind == "sceneChange"));
    Ok(())
}

#[test]
fn synthetic_roi_rectangle_is_detected() -> Result<()> {
    let dir = test_dir("roi");
    let video = dir.join("roi.mp4");
    write_test_video(&video, 35, |frame, data, width, height| {
        fill_gray(data, width, height, 70);
        if (12..30).contains(&frame) {
            let x0 = ((KILL_FEED_ROI.x + 0.02) * width as f64) as usize;
            let x1 = ((KILL_FEED_ROI.x + 0.17) * width as f64) as usize;
            let y0 = ((KILL_FEED_ROI.y + 0.01) * height as f64) as usize;
            let y1 = ((KILL_FEED_ROI.y + 0.055) * height as f64) as usize;
            for y in y0..y1 {
                for x in x0..x1 {
                    data[y * width + x] = 225;
                }
            }
        }
    })?;
    let times = (0..35).map(|i| i as f64 / 10.0 + 0.02).collect::<Vec<_>>();
    let frames = extract_video_frames(&video, &times, 160)?;
    let (_, events) = analyze_video_samples(&frames, 10.0, None, None)?;
    let kills = events
        .iter()
        .filter(|event| event.kind == "killFeedLineCandidate")
        .collect::<Vec<_>>();
    assert!(!kills.is_empty(), "events: {events:?}");
    assert!(
        kills.iter().any(|event| (event.time - 1.2).abs() < 0.35),
        "kill events: {kills:?}"
    );
    assert!(kills.iter().all(|event| event.confidence > 0.2));
    Ok(())
}
