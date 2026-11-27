use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use hl_editlist::{
    AudioPolicy, Clip, Codec, ColorSpace, EditList, Effect, EncoderKind, FrameSynthesis, Lut,
    OutputSettings, Project, PunchKind, RationalRate, RationalTime, Source, SourceType, TimeMap,
    TimeRange, Track, TrackKind, Weighting,
};
use hl_render::lut::CubeLut;
use hl_render::render::{PreviewFrame, render_preview_frame};
use hl_render::synthetic::write_transform_probe_video;

fn gpu_test_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn test_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "hl-render-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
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
    }
}

#[test]
fn preview_applies_clip_and_project_luts() {
    let _guard = gpu_test_lock().lock().unwrap();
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
    let _guard = gpu_test_lock().lock().unwrap();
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
