use std::path::PathBuf;

fn main() -> anyhow::Result<()> {
    let root = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(std::env::temp_dir)
                .join("ClipTrim-dev-artifacts")
                .join("preview-av-sync")
                .join(format!("run-{}", std::process::id()))
        });
    let meta = hl_app::app::measure_preview_av_sync(&root)?;
    println!("{}", meta.trim());
    if !meta.contains("\"within_one_output_frame\":true") {
        anyhow::bail!("preview A/V sync exceeded one output frame");
    }
    Ok(())
}
