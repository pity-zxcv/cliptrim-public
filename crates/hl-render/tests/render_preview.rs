mod ci_skip;

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use hl_editlist::{
    AudioPolicy, Clip, Codec, ColorSpace, EditList, Effect, EncoderKind, FrameSynthesis, Lut,
    OutputSettings, Project, PunchKind, RationalRate, RationalTime, Source, SourceType, TimeMap,
    TimeRange, Track, TrackKind, TransitionEdge, Weighting,
};
use hl_render::lut::CubeLut;
use hl_render::preview_playback::{PlaybackPreviewQuality, TimelinePreviewRenderer};
use hl_render::render::{PreviewFrame, render_preview_frame, render_timeline_preview_frame};
use hl_render::synthetic::write_transform_probe_video;

fn gpu_test_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn test_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "hl-render-{name}-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn editlist(source_path: &Path, clip: Clip) -> EditList {
    EditList {
        schema_version: 1,
        project: Project {
            output: OutputSettings {
                width: 1920,
                height: 1080,
                fps: RationalRate::FPS_60,
                codec: Codec::H264,
                bitrate: 12_000_000,
                encoder: EncoderKind::Hardware,
                ..Default::default()
            },
            audio_policy: AudioPolicy::Mute,
            lut: None,
        },
        sources: vec![Source {
            id: "src".into(),
            path: source_path.to_string_lossy().to_string(),
            fps: 240.0,
            width: 320,
            height: 192,
            duration: RationalTime::new(1, 1),
            color_space: ColorSpace::Bt709Limited,
            source_type: SourceType::LiveRecording,
        }],
        markers: Vec::new(),
        tracks: vec![Track {
            id: "video".into(),
            kind: TrackKind::Video,
            clips: vec![clip],
        }],
        audio_tracks: Vec::new(),
        transitions: Vec::new(),
        sfx_events: Vec::new(),
        delivery: None,
        smart_render: None,
    }
}

fn clip(effects: Vec<Effect>) -> Clip {
    Clip {
        id: "clip".into(),
        source_id: "src".into(),
        source_range: TimeRange {
            start: RationalTime::ZERO,
            duration: RationalTime::new(1, 2),
        },
        time_map: TimeMap::constant(1.0),
        frame_synthesis: FrameSynthesis::Windowed {
            blur_amount: 1.0,
            weighting: Weighting::Equal,
        },
        effects,
        interpolate: None,
        lut: None,
        analysis_ref: None,
    }
}

fn solid_lut(path: &Path, color: [f32; 3]) {
    let lut = CubeLut {
        size: 17,
        colors: vec![color; 17 * 17 * 17],
    };
    std::fs::write(path, lut.to_cube_text()).unwrap();
}

fn channel_means(frame: &PreviewFrame) -> [f64; 3] {
    let mut sums = [0u64; 3];
    let count = frame.width as u64 * frame.height as u64;
    for px in frame.bgra.as_chunks::<4>().0 {
        sums[0] += u64::from(px[0]);
        sums[1] += u64::from(px[1]);
        sums[2] += u64::from(px[2]);
    }
    sums.map(|sum| sum as f64 / count as f64)
}

fn stripe_centroid_x(frame: &PreviewFrame) -> f64 {
    let mut weighted = 0.0;
    let mut weight_sum = 0.0;
    let mut max_luma = 0.0f64;
    let width = frame.width as usize;
    for y in frame.height as usize / 2..frame.height as usize {
        for x in 0..width {
            let p = (y * width + x) * 4;
            let b = f64::from(frame.bgra[p]);
            let g = f64::from(frame.bgra[p + 1]);
            let r = f64::from(frame.bgra[p + 2]);
            let luma = 0.114 * b + 0.587 * g + 0.299 * r;
            max_luma = max_luma.max(luma);
            let weight = (luma - 145.0).max(0.0);
            weighted += x as f64 * weight;
            weight_sum += weight;
        }
    }
    assert!(
        weight_sum > 0.0,
        "the bright stripe should be visible (max lower-half luma {max_luma:.1})"
    );
    weighted / weight_sum
}

fn impact_at_zero() -> Effect {
    Effect::Impact {
        at: RationalTime::ZERO,
        punch: 1.0,
        punch_kind: PunchKind::Impact,
        shake: 0.0,
        shake_params: None,
        flash: 0.0,
        intensity: 1.0,
        radial_blur: 0.0,
        chromatic_aberration: 0.0,
    }
}

#[test]
fn preview_applies_clip_and_project_luts() {
    if ci_skip::should_skip_gpu() {
        return;
    }
    let _guard = gpu_test_lock().lock().unwrap_or_else(|e| e.into_inner());
    let dir = test_dir("preview-lut");
    let input = dir.join("probe240.mp4");
    write_transform_probe_video(&input, 320, 192, 240, 240).unwrap();
    solid_lut(&dir.join("red.cube"), [1.0, 0.0, 0.0]);
    solid_lut(&dir.join("green.cube"), [0.0, 1.0, 0.0]);

    let mut clip_with_lut = clip(Vec::new());
    clip_with_lut.lut = Some(Lut {
        path: "red.cube".into(),
        intensity: 1.0,
    });
    let edit = editlist(&input, clip_with_lut);
    let red = render_preview_frame(&edit, &dir, 0, 0.0).unwrap();
    let [red_b, red_g, red_r] = channel_means(&red);
    assert!(
        red_r > red_g + 25.0 && red_r > red_b + 25.0,
        "clip LUT should make the preview red: b={red_b:.1}, g={red_g:.1}, r={red_r:.1}"
    );

    let mut edit = editlist(&input, clip(Vec::new()));
    edit.project.lut = Some(Lut {
        path: "green.cube".into(),
        intensity: 1.0,
    });
    let green = render_preview_frame(&edit, &dir, 0, 0.0).unwrap();
    let [green_b, green_g, green_r] = channel_means(&green);
    assert!(
        green_g > green_r + 25.0 && green_g > green_b + 25.0,
        "project LUT should make the preview green: b={green_b:.1}, g={green_g:.1}, r={green_r:.1}"
    );
}

#[test]
fn preview_applies_impact_transform() {
    if ci_skip::should_skip_gpu() {
        return;
    }
    let _guard = gpu_test_lock().lock().unwrap_or_else(|e| e.into_inner());
    let dir = test_dir("preview-impact");
    let input = dir.join("probe240.mp4");
    write_transform_probe_video(&input, 320, 192, 240, 240).unwrap();

    let plain_edit = editlist(&input, clip(Vec::new()));
    let plain = render_preview_frame(&plain_edit, &dir, 0, 3.0 / 60.0).unwrap();
    let punched_edit = editlist(&input, clip(vec![impact_at_zero()]));
    let punched = render_preview_frame(&punched_edit, &dir, 0, 3.0 / 60.0).unwrap();

    let plain_x = stripe_centroid_x(&plain);
    let punched_x = stripe_centroid_x(&punched);
    assert!(
        punched_x < plain_x - 10.0,
        "impact punch should move the stripe outward left in preview: plain {plain_x:.2}, punched {punched_x:.2}"
    );
}

#[test]
fn playback_preview_sequences_frames_and_applies_luts() {
    if ci_skip::should_skip_gpu() {
        return;
    }
    let _guard = gpu_test_lock().lock().unwrap_or_else(|e| e.into_inner());
    let dir = test_dir("playback-preview");
    let input = dir.join("probe240.mp4");
    write_transform_probe_video(&input, 320, 192, 240, 240).unwrap();
    solid_lut(&dir.join("red.cube"), [1.0, 0.0, 0.0]);

    let mut clip_with_lut = clip(Vec::new());
    clip_with_lut.lut = Some(Lut {
        path: "red.cube".into(),
        intensity: 1.0,
    });
    let edit = editlist(&input, clip_with_lut);
    let mut renderer =
        TimelinePreviewRenderer::new(&edit, &dir, PlaybackPreviewQuality::fast()).unwrap();
    assert_eq!(renderer.output_size(), (960, 540));
    renderer.seek_output_frame(2);

    let first = renderer.render_next().unwrap().expect("frame 2");
    assert_eq!(first.timeline_frame, 2);
    assert_eq!((first.frame.width, first.frame.height), (960, 540));
    let [b, g, r] = channel_means(&first.frame);
    assert!(
        r > g + 20.0 && r > b + 20.0,
        "playback LUT should make the frame red: b={b:.1}, g={g:.1}, r={r:.1}"
    );

    assert_eq!(renderer.skip_next().unwrap(), Some(3));
    let fifth = renderer.render_next().unwrap().expect("frame 4");
    assert_eq!(fifth.timeline_frame, 4);
}

#[test]
fn playback_preview_full_quality_matches_still_preview() {
    if ci_skip::should_skip_gpu() {
        return;
    }
    let _guard = gpu_test_lock().lock().unwrap_or_else(|e| e.into_inner());
    let dir = test_dir("playback-preview-match");
    let input = dir.join("probe240.mp4");
    write_transform_probe_video(&input, 320, 192, 240, 240).unwrap();
    let edit = editlist(&input, clip(vec![impact_at_zero()]));
    let output_time = 3.0 / 60.0;
    let reference = render_preview_frame(&edit, &dir, 0, output_time).unwrap();

    let mut renderer =
        TimelinePreviewRenderer::new(&edit, &dir, PlaybackPreviewQuality::full()).unwrap();
    renderer.seek_output_frame(3);
    let playback = renderer.render_next().unwrap().expect("frame 3").frame;
    assert_eq!(
        (playback.width, playback.height),
        (reference.width, reference.height)
    );

    // Playback intentionally reads back directly from the composited FP16
    // surface instead of round-tripping through the lossy NV12 encode input.
    // Compare the compositing geometry rather than exact encoded chroma.
    let reference_x = stripe_centroid_x(&reference);
    let playback_x = stripe_centroid_x(&playback);
    assert!(
        (playback_x - reference_x).abs() < 12.0,
        "playback transform should match the still preview: reference x {reference_x:.2}, playback x {playback_x:.2}"
    );
}

#[test]
fn playback_preview_composites_transition_overlap_like_still_preview() {
    if ci_skip::should_skip_gpu() {
        return;
    }
    let _guard = gpu_test_lock().lock().unwrap_or_else(|e| e.into_inner());
    let dir = test_dir("playback-transition-overlap");
    let input = dir.join("probe240.mp4");
    write_transform_probe_video(&input, 320, 192, 240, 240).unwrap();
    solid_lut(&dir.join("red.cube"), [1.0, 0.0, 0.0]);
    solid_lut(&dir.join("green.cube"), [0.0, 1.0, 0.0]);

    let mut first = clip(Vec::new());
    first.id = "clip-a".into();
    first.lut = Some(Lut {
        path: "red.cube".into(),
        intensity: 1.0,
    });
    let mut second = clip(Vec::new());
    second.id = "clip-b".into();
    second.source_range = TimeRange {
        start: RationalTime::new(1, 4),
        duration: RationalTime::new(1, 2),
    };
    second.lut = Some(Lut {
        path: "green.cube".into(),
        intensity: 1.0,
    });
    let mut edit = editlist(&input, first);
    edit.tracks[0].clips.push(second);
    edit.transitions
        .push(TransitionEdge::crossfade("clip-a", RationalTime::new(1, 5)));

    // 30-frame clips overlap for 12 frames, so the second starts at frame 18.
    // Frame 24 is slightly past the middle of the crossfade.
    let frame_index = 24usize;
    let reference = render_timeline_preview_frame(&edit, &dir, frame_index as f64 / 60.0).unwrap();
    let mut renderer =
        TimelinePreviewRenderer::new(&edit, &dir, PlaybackPreviewQuality::full()).unwrap();
    renderer.seek_output_frame(frame_index);
    let playback = renderer
        .render_next()
        .unwrap()
        .expect("overlap frame")
        .frame;

    let reference_means = channel_means(&reference);
    let playback_means = channel_means(&playback);
    assert!(
        playback_means[1] > 35.0 && playback_means[2] > 35.0,
        "overlap playback should contain both green and red layers: {playback_means:?}"
    );
    // Frames are BGRA: channel 1/2 carry the green/red LUT layers and must
    // match the still-rendered reference closely. Channel 0 is not driven by
    // either LUT; the still path leaks a small amount of source chroma there
    // (mean ~13/255) that the playback path does not, so it gets a wider
    // tolerance. A missing layer would move channel 1/2 by over 100.
    for (channel, tolerance) in [(0usize, 20.0f64), (1, 12.0), (2, 12.0)] {
        assert!(
            (playback_means[channel] - reference_means[channel]).abs() < tolerance,
            "channel {channel} should match still compositing: playback {playback_means:?}, reference {reference_means:?}"
        );
    }
}

/// 監査 hl#13: 保持したレンダラーでのコマ送り（±1 フレーム）と遠距離シークが、
/// 毎回新規に作ったレンダラーの冷態合成と画素一致することを照合する。
/// 色・LUT・遷移を含むフレームを対象にする。
#[test]
fn render_frame_at_reuse_matches_cold_renders() {
    if ci_skip::should_skip_gpu() {
        return;
    }
    let _guard = gpu_test_lock().lock().unwrap_or_else(|e| e.into_inner());
    let dir = test_dir("still-seek-reuse");
    let input = dir.join("probe240.mp4");
    write_transform_probe_video(&input, 320, 192, 240, 240).unwrap();
    solid_lut(&dir.join("red.cube"), [1.0, 0.0, 0.0]);
    solid_lut(&dir.join("green.cube"), [0.0, 1.0, 0.0]);

    let mut first = clip(Vec::new());
    first.id = "clip-a".into();
    first.lut = Some(Lut {
        path: "red.cube".into(),
        intensity: 1.0,
    });
    let mut second = clip(Vec::new());
    second.id = "clip-b".into();
    second.source_range = TimeRange {
        start: RationalTime::new(1, 4),
        duration: RationalTime::new(1, 2),
    };
    second.lut = Some(Lut {
        path: "green.cube".into(),
        intensity: 1.0,
    });
    let mut edit = editlist(&input, first);
    edit.tracks[0].clips.push(second);
    edit.transitions
        .push(TransitionEdge::crossfade("clip-a", RationalTime::new(1, 5)));

    // クリップは 30 フレームずつ・12 フレーム重なりで計 48 フレーム。
    // 遷移途中（24-26）・遷移後（45-46）・先頭付近（2, 7）を、前進 +1、
    // 閾値内の前進、後退 -1、遠距離の往復でたどる。
    let sequence = [24usize, 25, 26, 46, 45, 2, 7, 26];

    let cold_render = |frame: usize| -> Vec<u8> {
        let mut renderer =
            TimelinePreviewRenderer::new(&edit, &dir, PlaybackPreviewQuality::full()).unwrap();
        renderer.seek_output_frame(frame);
        renderer
            .render_next()
            .unwrap()
            .expect("cold frame")
            .frame
            .bgra
    };

    let mut warm =
        TimelinePreviewRenderer::new(&edit, &dir, PlaybackPreviewQuality::full()).unwrap();
    let mut warm_frames = Vec::new();
    let ((), warm_elapsed) = cliptrim_test_support::measure(|| {
        for &frame in &sequence {
            let rendered = warm
                .render_frame_at(frame)
                .unwrap()
                .expect("warm frame")
                .frame;
            assert_eq!(rendered.width, 1920);
            warm_frames.push(rendered.bgra);
        }
    });

    let (cold_frames, cold_elapsed) = cliptrim_test_support::measure(|| {
        sequence
            .iter()
            .map(|&frame| cold_render(frame))
            .collect::<Vec<_>>()
    });
    println!(
        "still seek reuse: warm {warm_elapsed:?} vs cold {cold_elapsed:?} for {} frames",
        sequence.len()
    );

    for (index, (&frame, (warm, cold))) in sequence
        .iter()
        .zip(warm_frames.iter().zip(cold_frames.iter()))
        .enumerate()
    {
        assert_eq!(
            warm.len(),
            cold.len(),
            "frame {frame} size mismatch (step {index})"
        );
        let differing = warm.iter().zip(cold.iter()).filter(|(a, b)| a != b).count();
        assert_eq!(
            differing, 0,
            "frame {frame} (step {index}) should be pixel-identical between retained and cold renders"
        );
    }
}

#[test]
fn playback_preview_quality_degrades_in_stages() {
    assert_eq!(
        PlaybackPreviewQuality::full().degraded(),
        Some(PlaybackPreviewQuality {
            resolution_denominator: 2,
            max_taps: 3,
        })
    );
    assert_eq!(
        PlaybackPreviewQuality::fast().degraded(),
        Some(PlaybackPreviewQuality {
            resolution_denominator: 2,
            max_taps: 2,
        })
    );
    assert_eq!(
        PlaybackPreviewQuality {
            resolution_denominator: 2,
            max_taps: 1,
        }
        .degraded(),
        Some(PlaybackPreviewQuality {
            resolution_denominator: 3,
            max_taps: 1,
        })
    );
    assert_eq!(
        PlaybackPreviewQuality {
            resolution_denominator: 3,
            max_taps: 1,
        }
        .degraded(),
        None
    );
}
