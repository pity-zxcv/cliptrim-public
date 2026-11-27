use std::path::PathBuf;

use anyhow::Result;

#[tokio::main(flavor = "multi_thread", worker_threads = 4)]
async fn main() -> Result<()> {
    let mut workspace = std::env::current_dir()?;
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--workspace" if index + 1 < args.len() => {
                workspace = PathBuf::from(&args[index + 1]);
                index += 2;
            }
            "--help" | "-h" => {
                eprintln!("hl-mcp [--workspace <project-directory>]");
                return Ok(());
            }
            other => anyhow::bail!("unknown argument: {other}"),
        }
    }
    hl_mcp::serve_stdio(workspace).await
}
