mod ci_skip;

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use hl_editlist::{
    AudioPolicy, AudioTrack, Clip, Codec, ColorSpace, EditList, EncoderKind, FrameSynthesis, Lut,
    OutputSettings, Project, RationalRate, RationalTime, Source, SourceType, TimeMap, TimeRange,
    Track, TrackKind,
};
use hl_render::audio::{AUDIO_CHANNELS, AUDIO_SAMPLE_RATE, write_wav_pcm16};
use hl_render::lut::CubeLut;
use hl_render::render::{
    RenderOptions, RenderStage, render_editlist, render_typed_editlist_with_progress,
};
use hl_render::synthetic::write_synthetic_av_video;

fn gpu_test_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn test_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "hl-render-typed-paths-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_tone(path: &std::path::Path) {
    let frames = AUDIO_SAMPLE_RATE as usize;
    let mut pcm = vec![0i16; frames * AUDIO_CHANNELS as usize];
    for frame in 0..frames {
        let t = frame as f64 / AUDIO_SAMPLE_RATE as f64;
        let value = (2.0 * std::f64::consts::PI * 220.0 * t).sin() * 0.2 * 32767.0;
        let base = frame * AUDIO_CHANNELS as usize;
        pcm[base] = value as i16;
        pcm[base + 1] = value as i16;
    }
    write_wav_pcm16(path, &pcm, AUDIO_SAMPLE_RATE, AUDIO_CHANNELS as u16).unwrap();
}

fn relative_editlist() -> EditList {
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
            audio_policy: AudioPolicy::Keep,
            lut: Some(Lut {
                path: "luts/identity.cube".into(),
                intensity: 0.25,
            }),
        },
        sources: vec![Source {
            id: "src".into(),
            path: "media/input.mp4".into(),
            fps: 60.0,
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
            clips: vec![Clip {
                id: "clip".into(),
                source_id: "src".into(),
                source_range: TimeRange {
                    start: RationalTime::ZERO,
                    duration: RationalTime::new(1, 1),
                },
                time_map: TimeMap::constant(1.0),
                frame_synthesis: FrameSynthesis::Nearest,
                effects: Vec::new(),
                interpolate: None,
                lut: Some(Lut {
                    path: "luts/identity.cube".into(),
                    intensity: 0.25,
                }),
                analysis_ref: None,
            }],
        }],
        audio_tracks: vec![AudioTrack {
            id: "bed".into(),
            path: "music/bed.wav".into(),
            start: RationalTime::ZERO,
            source_start: RationalTime::ZERO,
            duration: Some(RationalTime::new(1, 1)),
            volume: 0.5,
            fade_in: RationalTime::ZERO,
            fade_out: RationalTime::ZERO,
            ducking: Vec::new(),
        }],
        transitions: Vec::new(),
        sfx_events: Vec::new(),
        delivery: None,
        smart_render: None,
    }
}

#[test]
fn typed_and_file_entries_resolve_the_same_relative_video_audio_and_lut() {
    if ci_skip::should_skip_gpu() {
        return;
    }
    let _guard = gpu_test_lock().lock().unwrap();
    let dir = test_dir();
    std::fs::create_dir_all(dir.join("media")).unwrap();
    std::fs::create_dir_all(dir.join("music")).unwrap();
    std::fs::create_dir_all(dir.join("luts")).unwrap();
    write_synthetic_av_video(&dir.join("media/input.mp4"), 320, 192, 60, 60).unwrap();
    write_tone(&dir.join("music/bed.wav"));
    let lut = CubeLut::identity(17).unwrap();
    std::fs::write(dir.join("luts/identity.cube"), lut.to_cube_text()).unwrap();

    let edit = relative_editlist();
    let predictable_temp = dir.join("typed.tmp.mp4");
    std::fs::write(&predictable_temp, b"not owned by this render job").unwrap();
    let edit_path = dir.join("edit.json");
    std::fs::write(&edit_path, serde_json::to_string_pretty(&edit).unwrap()).unwrap();
    let options = RenderOptions {
        parallel_encode: false,
        ..RenderOptions::default()
    };

    // GUI uses the typed entry. The legacy file entry is kept for parallel child
    // processes; both must resolve the same document-relative inputs.
    let stages = Arc::new(Mutex::new(Vec::new()));
    let stage_sink = stages.clone();
    let stage_callback = Arc::new(move |stage: RenderStage| {
        stage_sink.lock().unwrap().push(stage);
    });
    let typed_report = render_typed_editlist_with_progress(
        &edit,
        &dir,
        &dir.join("typed.mp4"),
        &options,
        None,
        Some(stage_callback),
    )
    .expect("typed relative render");
    let file_report =
        render_editlist(&edit_path, &dir.join("file.mp4"), &options).expect("file relative render");

    assert_eq!(typed_report.frames, file_report.frames);
    assert_eq!(
        typed_report.output_duration_seconds,
        file_report.output_duration_seconds
    );
    assert_eq!(typed_report.encoder_name, file_report.encoder_name);
    assert_eq!(typed_report.warnings, file_report.warnings);
    let stages = stages.lock().unwrap();
    let position = |stage| stages.iter().position(|seen| *seen == stage).unwrap();
    assert!(
        position(RenderStage::Preparation) < position(RenderStage::Synthesis)
            && position(RenderStage::Synthesis) < position(RenderStage::Encoding)
            && position(RenderStage::Encoding) < position(RenderStage::Mux)
            && position(RenderStage::Mux) < position(RenderStage::Validation),
        "unexpected stage order: {stages:?}"
    );
    drop(stages);
    assert!(dir.join("typed.mp4").is_file());
    assert!(dir.join("file.mp4").is_file());
    assert_eq!(
        std::fs::read(&predictable_temp).unwrap(),
        b"not owned by this render job",
        "typed rendering must use an exclusive job directory rather than the old predictable temp path"
    );
    assert!(
        !std::fs::read_dir(&dir).unwrap().any(|entry| entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".hl-render-job-")),
        "exclusive render job directories are removed when rendering finishes"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
