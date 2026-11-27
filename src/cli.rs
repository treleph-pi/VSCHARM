use anyhow::Result;
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};
use vela_editor::{APP_NAME, extensions::Store};

pub fn handle(
    config: &Path,
    program: &str,
    option: Option<&str>,
    arguments: &mut impl Iterator<Item = OsString>,
) -> Result<bool> {
    let store = Store(config.join("extensions"));
    match option {
        Some("--help" | "-h") => {
            println!("{APP_NAME}");
            if program == APP_NAME {
                println!("  {program} [folder|files...]");
            }
            println!(
                "  {program} --install-extension <publisher.name|file.vsix>\n  {program} --list-extensions\n  {program} --disable-extension <publisher.name>\n  {program} --enable-extension <publisher.name>\n  {program} --remove-extension <publisher.name>"
            );
            return Ok(true);
        }
        Some("--list-extensions") => {
            for entry in store.list() {
                println!(
                    "{}@{}{}",
                    entry.manifest.id(),
                    entry.manifest.version,
                    if entry.enabled { "" } else { " (disabled)" }
                );
            }
            return Ok(true);
        }
        Some("--install-extension" | "--update-extension") => {
            let target = arguments
                .next()
                .ok_or_else(|| anyhow::anyhow!("Extension identifier or VSIX path required"))?;
            let candidate = PathBuf::from(&target);
            let result = if candidate.extension().is_some_and(|ext| ext == "vsix") {
                store.install_vsix(&candidate)?
            } else {
                let name = target
                    .to_str()
                    .ok_or_else(|| anyhow::anyhow!("Invalid extension identifier"))?;
                let (id, version) = name
                    .split_once('@')
                    .map(|(id, version)| (id, Some(version)))
                    .unwrap_or((name, None));
                store.install(id, version)?
            };
            println!("Installed {}@{}", result.id(), result.version);
            return Ok(true);
        }
        Some("--enable-extension" | "--disable-extension" | "--remove-extension") => {
            let id = arguments
                .next()
                .and_then(|arg| arg.into_string().ok())
                .ok_or_else(|| anyhow::anyhow!("Extension identifier required"))?;
            match option.unwrap() {
                "--enable-extension" => store.set_enabled(&id, true)?,
                "--disable-extension" => store.set_enabled(&id, false)?,
                _ => store.remove(&id)?,
            }
            return Ok(true);
        }
        Some(arg) if arg.starts_with("--") => anyhow::bail!("Unknown option {arg}"),
        _ => {}
    }
    Ok(false)
}
