mod ci_skip;

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use hl_editlist::{
    AudioPolicy, Clip, Codec, ColorSpace, EditList, EncoderKind, FrameSynthesis, OutputSettings,
    OutputTransfer, Project, RationalRate, RationalTime, Source, SourceType, TimeMap, TimeRange,
    Track, TrackKind,
};
use hl_render::input::VideoInput;
use hl_render::preview_playback::{PlaybackPreviewQuality, TimelinePreviewRenderer};
use hl_render::render::{RenderOptions, render_editlist};
use hl_render::synthetic::write_synthetic_video;

fn gpu_test_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn test_dir(name: &str) -> PathBuf {
    let root = std::env::var("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir())
        .join("ClipTrim-dev-artifacts")
        .join("hl-render-hdr-tests");
    let dir = root.join(format!(
        "{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn clip(id: &str, synthesis: FrameSynthesis) -> Clip {
    Clip {
        id: id.into(),
        source_id: "src".into(),
        source_range: TimeRange {
            start: RationalTime::ZERO,
            duration: RationalTime::new(1, 1),
        },
        time_map: TimeMap::constant(1.0),
        frame_synthesis: synthesis,
        effects: Vec::new(),
        interpolate: None,
        lut: None,
        analysis_ref: None,
    }
}

fn editlist(
    source_path: &Path,
    source_color: ColorSpace,
    codec: Codec,
    bit_depth: u8,
    transfer: OutputTransfer,
) -> EditList {
    EditList {
        schema_version: 1,
        project: Project {
            output: OutputSettings {
                width: 1920,
                height: 1080,
                fps: RationalRate::FPS_60,
                codec,
                bitrate: 4_000_000,
                encoder: EncoderKind::Hardware,
                encoder_quality: hl_editlist::EncoderQuality::Speed,
                bit_depth,
                transfer,
            },
            audio_policy: AudioPolicy::Mute,
            lut: None,
        },
        sources: vec![Source {
            id: "src".into(),
            path: source_path.to_string_lossy().to_string(),
            fps: 60.0,
            width: 320,
            height: 192,
            duration: RationalTime::new(1, 1),
            color_space: source_color,
            source_type: SourceType::LiveRecording,
        }],
        markers: Vec::new(),
        tracks: vec![Track {
            id: "video".into(),
            kind: TrackKind::Video,
            clips: vec![clip("clip", FrameSynthesis::Nearest)],
        }],
        audio_tracks: Vec::new(),
        transitions: Vec::new(),
        sfx_events: Vec::new(),
        delivery: None,
        smart_render: None,
    }
}

fn render(edit: &EditList, dir: &Path, name: &str) -> (PathBuf, hl_render::render::RenderReport) {
    let edit_path = dir.join(format!("{name}.json"));
    std::fs::write(&edit_path, serde_json::to_string_pretty(edit).unwrap()).unwrap();
    let output = dir.join(format!("{name}.mp4"));
    let report = render_editlist(
        &edit_path,
        &output,
        &RenderOptions {
            parallel_encode: false,
            ..RenderOptions::default()
        },
    )
    .unwrap();
    (output, report)
}

#[test]
fn hevc_main10_pq_output_is_tagged_and_p010_input_tone_maps_to_sdr() {
    if ci_skip::should_skip_gpu() {
        return;
    }
    let _guard = gpu_test_lock().lock().unwrap_or_else(|e| e.into_inner());
    let dir = test_dir("main10");
    let input = dir.join("input-sdr.mp4");
    write_synthetic_video(&input, 320, 192, 60, 60).unwrap();

    let hdr_edit = editlist(
        &input,
        ColorSpace::Bt709Limited,
        Codec::Hevc,
        10,
        OutputTransfer::Pq,
    );
    let (hdr_output, hdr_report) = render(&hdr_edit, &dir, "out-pq10");
    assert_eq!(hdr_report.frames, 60);
    let probe = VideoInput::open(&hdr_output).unwrap();
    assert_eq!(probe.codec().bit_depth(), 10);
    let color = probe
        .colorimetry()
        .expect("PQ output must carry nclx color");
    assert_eq!(color.space, ColorSpace::Bt2020Limited);
    assert_eq!(color.transfer, OutputTransfer::Pq);
    assert_eq!(color.bit_depth, 10);

    // Reopen the Main10/P010 file as input. The second render must decode it
    // successfully and report the explicit simple HDR->SDR tone-map warning.
    let mut sdr_edit = editlist(
        &hdr_output,
        ColorSpace::Bt2020Limited,
        Codec::H264,
        8,
        OutputTransfer::Sdr,
    );
    sdr_edit.sources[0].width = 1920;
    sdr_edit.sources[0].height = 1080;
    let (_, sdr_report) = render(&sdr_edit, &dir, "pq10-to-sdr");
    assert_eq!(sdr_report.frames, 60);
    assert!(
        sdr_report
            .warnings
            .iter()
            .any(|warning| warning.contains("tone-mapped to SDR BT.709")),
        "missing HDR tone-map warning: {:?}",
        sdr_report.warnings
    );

    let mut playback =
        TimelinePreviewRenderer::new(&sdr_edit, &dir, PlaybackPreviewQuality::full()).unwrap();
    playback.seek_output_frame(0);
    let preview = playback
        .render_next()
        .unwrap()
        .expect("P010 playback preview frame");
    assert!(preview.frame.width > 0 && preview.frame.height > 0);
    assert!(
        preview
            .frame
            .bgra
            .as_chunks::<4>()
            .0
            .iter()
            .any(|px| px[..3].iter().any(|channel| *channel > 0)),
        "P010 playback preview should not be black"
    );

    let hlg_edit = editlist(
        &input,
        ColorSpace::Bt709Limited,
        Codec::Hevc,
        10,
        OutputTransfer::Hlg,
    );
    let (hlg_output, _) = render(&hlg_edit, &dir, "out-hlg10");
    let hlg_color = VideoInput::open(&hlg_output)
        .unwrap()
        .colorimetry()
        .expect("HLG output must carry nclx color");
    assert_eq!(hlg_color.space, ColorSpace::Bt2020Limited);
    assert_eq!(hlg_color.transfer, OutputTransfer::Hlg);
}
