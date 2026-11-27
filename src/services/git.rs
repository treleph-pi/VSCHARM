use anyhow::{Result, ensure};
use std::{path::Path, process::Command};

pub fn run(binary: &str, folder: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new(binary)
        .arg("-C")
        .arg(folder)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()?;
    ensure!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub fn status(binary: &str, folder: &Path) -> Result<String> {
    run(
        binary,
        folder,
        &["status", "--short", "--branch", "--untracked-files=normal"],
    )
}

pub fn diff(binary: &str, folder: &Path, cached: bool) -> Result<String> {
    if cached {
        run(
            binary,
            folder,
            &["diff", "--cached", "--no-ext-diff", "--no-color"],
        )
    } else {
        run(binary, folder, &["diff", "--no-ext-diff", "--no-color"])
    }
}
