#[path = "../cli.rs"]
mod cli;

fn main() -> anyhow::Result<()> {
    let mut arguments = std::env::args_os().skip(1);
    let first = arguments.next();
    let option = first.as_deref().and_then(|arg| arg.to_str());
    let handled = cli::handle(
        &vela_editor::workspace::config_path(),
        "VSCHARM-cli",
        option.or(Some("--help")),
        &mut arguments,
    )?;
    anyhow::ensure!(handled, "Open files or folders with VSCHARM.exe");
    Ok(())
}
