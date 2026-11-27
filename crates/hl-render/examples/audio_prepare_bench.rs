use std::time::Instant;

fn main() -> anyhow::Result<()> {
    let path = std::env::args()
        .nth(1)
        .expect("usage: audio_prepare_bench <editlist> [iterations]");
    let iterations = std::env::args()
        .nth(2)
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(3);
    let path = std::path::Path::new(&path);
    let text = std::fs::read_to_string(path)?;
    let edit: hl_editlist::EditList = serde_json::from_str(&text)?;
    let base = path.parent().unwrap_or_else(|| std::path::Path::new("."));
    for i in 0..iterations {
        let started = Instant::now();
        let audio = hl_render::preview_playback::build_preview_audio_timeline(&edit, base)?;
        let elapsed = started.elapsed().as_secs_f64();
        println!(
            "iteration={i} elapsed_seconds={elapsed:.6} timeline_seconds={:?}",
            audio.as_ref().map(|a| a.duration_seconds())
        );
    }
    Ok(())
}
