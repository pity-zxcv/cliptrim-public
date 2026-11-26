use std::io::Write;

fn main() -> std::io::Result<()> {
    let mut out = std::io::stdout().lock();
    serde_json::to_writer_pretty(&mut out, &hl_editlist::json_schema())?;
    writeln!(out)?;
    Ok(())
}
