use anyhow::{Context, Result, ensure};
use std::path::Path;

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    ensure!(
        args.len() == 3,
        "usage: hl-audio-template <media> <seconds> <slot: 0=hit, 1..15=kill>"
    );
    let path = hl_analysis::register_audio_template(
        Path::new(&args[0]),
        args[1].parse().context("invalid time")?,
        args[2].parse().context("invalid slot")?,
    )?;
    println!("{} (restart ClipTrim to load)", path.display());
    Ok(())
}
