mod ci_skip;

use std::path::{Path, PathBuf};

use anyhow::Result;
use hl_analysis::{
    KillfeedAnalysisMode, analyze_video_samples, extract_analysis_frames, extract_video_frames,
};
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

fn paint_rgb_nv12(data: &mut [u8], width: usize, height: usize, x: usize, y: usize, rgb: [u8; 3]) {
    let r = f64::from(rgb[0]) / 255.0;
    let g = f64::from(rgb[1]) / 255.0;
    let b = f64::from(rgb[2]) / 255.0;
    let full_y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let limited_y = full_y / 1.16438356 + 0.0625;
    let u = (b - full_y) / 1.8556;
    let v = (r - full_y) / 1.5748;
    data[y * width + x] = (limited_y.clamp(0.0, 1.0) * 255.0).round() as u8;
    let uv_offset = width * height;
    let uv_index = uv_offset + (y / 2) * width + (x / 2) * 2;
    data[uv_index] = ((u + 0.5).clamp(0.0, 1.0) * 255.0).round() as u8;
    data[uv_index + 1] = ((v + 0.5).clamp(0.0, 1.0) * 255.0).round() as u8;
}

#[test]
fn synthetic_scene_change_video_is_detected() -> Result<()> {
    if ci_skip::should_skip_gpu() {
        return Ok(());
    }
    let dir = test_dir("scene");
    let video = dir.join("scene.mp4");
    write_test_video(&video, 30, |frame, data, width, height| {
        fill_gray(data, width, height, if frame < 15 { 42 } else { 190 });
    })?;
    let times = (0..30).map(|i| i as f64 / 10.0 + 0.02).collect::<Vec<_>>();
    let frames = extract_video_frames(&video, &times, 160)?;
    let (analysis, events) = analyze_video_samples(&frames, 10.0, None, None, Default::default())?;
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
    if ci_skip::should_skip_gpu() {
        return Ok(());
    }
    let dir = test_dir("roi");
    let video = dir.join("roi.mp4");
    write_test_video(&video, 35, |frame, data, width, height| {
        fill_gray(data, width, height, 70);
        if (12..30).contains(&frame) {
            let x0 = (0.68 * width as f64) as usize;
            let x1 = width - 1;
            let y0 = (0.088 * height as f64) as usize;
            let y1 = (0.119 * height as f64) as usize;
            let middle = x0 + (x1 - x0) / 2;
            for y in y0..y1 {
                for x in x0..x1 {
                    let color = if (x0 + 28..x0 + 31).contains(&x) {
                        [236, 231, 119]
                    } else if x < middle {
                        [102, 192, 167]
                    } else {
                        [239, 91, 84]
                    };
                    paint_rgb_nv12(data, width, height, x, y, color);
                }
            }
        }
    })?;
    let times = (0..35).map(|i| i as f64 / 10.0 + 0.02).collect::<Vec<_>>();
    let frames = extract_video_frames(&video, &times, 480)?;
    let (_, events) = analyze_video_samples(&frames, 10.0, None, None, Default::default())?;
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
    assert!(
        events
            .iter()
            .any(|event| event.kind == "ownKillCandidate" && (event.time - 1.2).abs() < 0.35),
        "events: {events:?}"
    );
    Ok(())
}

#[test]
fn analysis_frames_include_gpu_killfeed_roi_and_sparse_targets_decode() -> Result<()> {
    if ci_skip::should_skip_gpu() {
        return Ok(());
    }
    let dir = test_dir("analysis-roi");
    let video = dir.join("analysis-roi.mp4");
    write_test_video(&video, 80, |_, data, width, height| {
        fill_gray(data, width, height, 70);
    })?;

    // 0.02s から 7.52s まで 4s 以上空いている。長区間シークが壊れると
    // 後ろの時刻が欠けるか、全フレームデコード待ちでここが異常に遅くなる。
    let times = [0.02, 7.52];
    let frames = extract_analysis_frames(&video, &times, 160)?;
    assert_eq!(frames.len(), 2);
    assert!(frames.iter().all(|frame| frame.killfeed_roi.is_some()));
    let roi = frames[0].killfeed_roi.as_ref().expect("analysis ROI frame");
    assert_eq!((roi.width, roi.height), (54, 20));

    // 既定経路は phase3f と同じく full-frame legacy のままで、ROI が抽出結果に
    // 乗っていてもキルフィード検出へ使わない。ROI/v6 tracker は明示 opt-in。
    let (legacy_analysis, _) =
        analyze_video_samples(&frames, 10.0, None, None, KillfeedAnalysisMode::default())?;
    assert_eq!(
        legacy_analysis.roi_summary.kill_feed_frame_width,
        Some(frames[0].frame.width)
    );
    assert!(legacy_analysis.roi_summary.kill_feed_source_roi.is_none());

    let (analysis, _) =
        analyze_video_samples(&frames, 10.0, None, None, KillfeedAnalysisMode::RoiV6)?;
    assert_eq!(analysis.roi_summary.kill_feed_frame_width, Some(54));
    assert_eq!(analysis.roi_summary.kill_feed_frame_height, Some(20));
    assert!(analysis.roi_summary.kill_feed_source_roi.is_some());
    Ok(())
}
