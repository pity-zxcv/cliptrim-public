use std::time::Instant;

use hl_render::preview_playback::{PlaybackPreviewQuality, TimelinePreviewRenderer};

fn main() -> anyhow::Result<()> {
    let path = std::env::args()
        .nth(1)
        .ok_or_else(|| anyhow::anyhow!("usage: playback_bench <editlist.json> [frames]"))?;
    let frames: usize = std::env::args()
        .nth(2)
        .and_then(|v| v.parse().ok())
        .unwrap_or(120);
    let text = std::fs::read_to_string(&path)?;
    let edit: hl_editlist::EditList = serde_json::from_str(&text)?;
    let base = std::path::Path::new(&path)
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."));
    for (name, quality) in [
        ("fast", PlaybackPreviewQuality::fast()),
        ("full", PlaybackPreviewQuality::full()),
    ] {
        let mut renderer = TimelinePreviewRenderer::new(&edit, base, quality)?;
        renderer.seek_output_frame(0);
        // Prime the decoder and shader pipeline outside the measured loop.
        if renderer.render_next()?.is_none() {
            anyhow::bail!("no frames");
        }
        let start = Instant::now();
        let mut rendered = 0usize;
        for _ in 1..frames {
            if renderer.render_next()?.is_none() {
                break;
            }
            rendered += 1;
        }
        let elapsed = start.elapsed().as_secs_f64();
        println!(
            "{name}: frames={rendered} elapsed={elapsed:.3}s fps={:.2} ms/frame={:.2}",
            rendered as f64 / elapsed,
            elapsed * 1000.0 / rendered.max(1) as f64
        );
    }
    Ok(())
}
