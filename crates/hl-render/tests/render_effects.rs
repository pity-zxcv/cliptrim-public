mod ci_skip;

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use hl_editlist::{
    AudioPolicy, Clip, Codec, ColorSpace, EditList, Effect, EncoderKind, FrameSynthesis,
    OutputSettings, Project, PunchKind, RationalRate, RationalTime, Source, SourceType, TimeMap,
    TimeRange, Track, TrackKind, Weighting,
};
use hl_render::encoder::{Nv12Encoder, Nv12EncoderSettings};
use hl_render::gpu::Gpu;
use hl_render::lut::CubeLut;
use hl_render::render::{RenderOptions, render_editlist};
use hl_render::synthetic::{CpuNv12Frame, decode_nv12_frames, write_transform_probe_video};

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

fn editlist(source_path: &Path, clips: Vec<Clip>) -> EditList {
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
            clips,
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

fn write_and_render(edit: &EditList, dir: &Path, name: &str) -> PathBuf {
    let edit_path = dir.join(format!("{name}.json"));
    std::fs::write(&edit_path, serde_json::to_string_pretty(edit).unwrap()).unwrap();
    let output = dir.join(format!("{name}.mp4"));
    render_editlist(
        &edit_path,
        &output,
        &RenderOptions {
            parallel_encode: false,
            ..RenderOptions::default()
        },
    )
    .unwrap();
    output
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

fn stripe_centroid_x(frame: &CpuNv12Frame) -> f64 {
    let mut weighted = 0.0;
    let mut weight_sum = 0.0;
    for y in frame.height as usize / 2..frame.height as usize {
        for x in 0..frame.width as usize {
            let weight = (frame.y_at(x, y) as f64 - 145.0).max(0.0);
            weighted += x as f64 * weight;
            weight_sum += weight;
        }
    }
    weighted / weight_sum
}

fn lower_mean(frame: &CpuNv12Frame) -> f64 {
    frame.mean_luma_rows(frame.height as usize / 2, frame.height as usize)
}

#[test]
fn windowed_impact_punch_transforms_the_composited_frame() {
    if ci_skip::should_skip_gpu() {
        return;
    }
    let _guard = gpu_test_lock().lock().unwrap();
    let dir = test_dir("effect-punch");
    let input = dir.join("probe240.mp4");
    write_transform_probe_video(&input, 320, 192, 240, 240).unwrap();

    let plain = editlist(&input, vec![clip(Vec::new())]);
    let plain_output = write_and_render(&plain, &dir, "plain");
    let punched = editlist(&input, vec![clip(vec![impact_at_zero()])]);
    let punched_output = write_and_render(&punched, &dir, "punched");

    let plain_frames = decode_nv12_frames(&plain_output, 30).unwrap();
    let punched_frames = decode_nv12_frames(&punched_output, 30).unwrap();
    // Frame 3 is the punch peak (3 output frames after t=0). Its five windowed
    // taps have different scales because the warp is evaluated at each tap time.
    let plain_x = stripe_centroid_x(&plain_frames[3]);
    let punched_x = stripe_centroid_x(&punched_frames[3]);
    assert!(
        punched_x < plain_x - 15.0,
        "punch centroid {punched_x:.2} should move outward left from plain centroid {plain_x:.2}"
    );
}

fn write_alternating_solid_video(path: &Path, frames: usize) {
    let gpu = Gpu::create().unwrap();
    let mut encoder = Nv12Encoder::new(
        &gpu,
        path,
        &Nv12EncoderSettings {
            codec: "h264".into(),
            width: 320,
            height: 192,
            fps_num: 60,
            fps_den: 1,
            bitrate: 4_000_000,
            use_hardware: true,
        },
    )
    .unwrap();
    for frame in 0..frames {
        let mut nv12 = vec![128u8; 320 * 192 * 3 / 2];
        let luma = if frame % 2 == 0 { 112 } else { 144 };
        for v in &mut nv12[..320 * 192] {
            *v = luma;
        }
        encoder.write_nv12_bytes(&nv12).unwrap();
    }
    encoder.finalize().unwrap();
}

#[test]
fn windowed_uniform_frames_do_not_bleed_across_atlas_slot_edges() {
    if ci_skip::should_skip_gpu() {
        return;
    }
    let _guard = gpu_test_lock().lock().unwrap();
    let dir = test_dir("atlas-edge");
    let input = dir.join("alternating60.mp4");
    write_alternating_solid_video(&input, 36);
    let mut effect = impact_at_zero();
    let Effect::Impact {
        punch,
        shake,
        intensity,
        ..
    } = &mut effect;
    *punch = 0.0;
    *shake = 1.0;
    *intensity = 1.0;
    let mut edit = editlist(&input, vec![clip(vec![effect])]);
    edit.sources[0].fps = 60.0;
    let edit_path = dir.join("uniform-windowed.json");
    std::fs::write(&edit_path, serde_json::to_string_pretty(&edit).unwrap()).unwrap();
    let output = dir.join("uniform-windowed.mp4");
    render_editlist(
        &edit_path,
        &output,
        &RenderOptions {
            parallel_encode: false,
            output_size_override: Some((320, 192)),
            ..RenderOptions::default()
        },
    )
    .unwrap();
    let frames = decode_nv12_frames(&output, 30).unwrap();
    let frame = &frames[15];
    let w = frame.width as usize;
    let h = frame.height as usize;
    let mut border_min = u8::MAX;
    for y in 0..h {
        for x in 0..w {
            if x < 2 || y < 2 || x + 2 >= w || y + 2 >= h {
                border_min = border_min.min(frame.y_at(x, y));
            }
        }
    }
    assert!(
        border_min > 80,
        "mirrored edges must not expose black atlas padding, minimum border luma {border_min}"
    );
}

#[test]
fn gpu_lut_intensity_zero_is_bypass_and_one_applies() {
    if ci_skip::should_skip_gpu() {
        return;
    }
    let _guard = gpu_test_lock().lock().unwrap();
    let dir = test_dir("effect-lut");
    let input = dir.join("probe240.mp4");
    write_transform_probe_video(&input, 320, 192, 240, 240).unwrap();
    let white = CubeLut {
        size: 17,
        colors: vec![[1.0, 1.0, 1.0]; 17 * 17 * 17],
    };
    std::fs::write(dir.join("white.cube"), white.to_cube_text()).unwrap();

    let plain = editlist(&input, vec![clip(Vec::new())]);
    let plain_output = write_and_render(&plain, &dir, "plain");

    let mut bypass_clip = clip(Vec::new());
    bypass_clip.lut = Some(hl_editlist::Lut {
        path: "white.cube".into(),
        intensity: 0.0,
    });
    let bypass = editlist(&input, vec![bypass_clip]);
    let bypass_output = write_and_render(&bypass, &dir, "bypass");

    let mut white_clip = clip(Vec::new());
    white_clip.lut = Some(hl_editlist::Lut {
        path: "white.cube".into(),
        intensity: 1.0,
    });
    let white_edit = editlist(&input, vec![white_clip]);
    let white_output = write_and_render(&white_edit, &dir, "white");

    let plain_frame = decode_nv12_frames(&plain_output, 1).unwrap()[0].clone();
    let bypass_frame = decode_nv12_frames(&bypass_output, 1).unwrap()[0].clone();
    let white_frame = decode_nv12_frames(&white_output, 1).unwrap()[0].clone();
    let plain_mean = lower_mean(&plain_frame);
    let bypass_mean = lower_mean(&bypass_frame);
    let white_mean = lower_mean(&white_frame);
    assert!(
        (plain_mean - bypass_mean).abs() < 5.0,
        "intensity 0 should bypass the LUT: plain {plain_mean}, bypass {bypass_mean}"
    );
    assert!(
        white_mean > plain_mean + 30.0,
        "white LUT at intensity 1 should raise mean luma: plain {plain_mean}, white {white_mean}"
    );
}
