use std::path::PathBuf;
use std::time::{Duration, Instant};

use hl_editlist::{
    Clip, Codec, ColorSpace, EditList, EncoderKind, FrameSynthesis, OutputSettings, Project,
    RationalRate, RationalTime, Source, SourceType, TimeMap, TimeRange, Track, TrackKind,
};
use hl_render::preview_playback::{PlaybackPreviewQuality, TimelinePreviewRenderer};

fn main() -> anyhow::Result<()> {
    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "samples/sample-15.mp4".into());
    let output = std::env::args()
        .nth(2)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("boundary.csv"));
    let fps = RationalRate::FPS_60;
    let make_clip = |id: &str, start: f64, duration: f64, speed: f64| Clip {
        id: id.into(),
        source_id: "src".into(),
        source_range: TimeRange {
            start: RationalTime::new(start.round() as i64, 1),
            duration: RationalTime::new(duration.round() as i64, 1),
        },
        time_map: TimeMap::constant(speed),
        frame_synthesis: FrameSynthesis::Nearest,
        effects: Vec::new(),
        interpolate: None,
        lut: None,
        analysis_ref: None,
    };
    let edit = EditList {
        schema_version: 1,
        project: Project {
            output: OutputSettings {
                width: 1920,
                height: 1080,
                fps,
                codec: Codec::H264,
                bitrate: 12_000_000,
                encoder: EncoderKind::Hardware,
                ..Default::default()
            },
            audio_policy: hl_editlist::AudioPolicy::Keep,
            lut: None,
        },
        sources: vec![Source {
            id: "src".into(),
            path: path.clone(),
            fps: 240.0,
            width: 2560,
            height: 1440,
            duration: RationalTime::new(179, 1),
            color_space: ColorSpace::Bt709Limited,
            source_type: SourceType::LiveRecording,
        }],
        markers: Vec::new(),
        tracks: vec![Track {
            id: "video".into(),
            kind: TrackKind::Video,
            clips: vec![
                make_clip("opening", 0.0, 2.0, 1.0),
                make_clip("slow-hit", 8.0, 4.0, 0.5),
            ],
        }],
        audio_tracks: Vec::new(),
        transitions: Vec::new(),
        sfx_events: Vec::new(),
        delivery: None,
        smart_render: None,
    };
    let base = PathBuf::from(".");
    let mut renderer = TimelinePreviewRenderer::new(&edit, &base, PlaybackPreviewQuality::fast())?;
    let fps = renderer.output_fps();
    let boundary_frame = 120usize;
    let stop_frame = boundary_frame + 120;
    let mut rows = String::from("frame,offset_from_boundary,render_ms\n");
    let clock_started = Instant::now();
    while renderer.next_output_frame() < stop_frame {
        let frame_index = renderer.next_output_frame();
        let due = Duration::from_secs_f64(frame_index as f64 / fps);
        if let Some(wait) = due.checked_sub(clock_started.elapsed()) {
            std::thread::sleep(wait);
        }
        let started = Instant::now();
        if renderer.render_next()?.is_none() {
            break;
        }
        let ms = started.elapsed().as_secs_f64() * 1000.0;
        rows.push_str(&format!(
            "{},{},{ms:.3}\n",
            frame_index,
            frame_index as isize - boundary_frame as isize
        ));
    }
    if let Some(parent) = output.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&output, rows)?;
    println!("wrote {} fps={fps}", output.display());
    Ok(())
}
