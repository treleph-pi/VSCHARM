mod ui;

use anyhow::Result;
use gpui::{
    App, AppContext, Application, Bounds, TitlebarOptions, WindowBounds, WindowDecorations,
    WindowOptions, point, px, size,
};
use std::{path::PathBuf, time::Instant};
use vela_editor::{APP_NAME, extensions::Store, workspace};

fn main() -> Result<()> {
    let launched = Instant::now();
    let config = workspace::config_path();
    let mut arguments = std::env::args_os().skip(1);
    let first = arguments.next();
    let store = Store(config.join("extensions"));
    match first.as_deref().and_then(|arg| arg.to_str()) {
        Some("--help" | "-h") => {
            println!(
                "{APP_NAME}\n  vela [folder|files...]\n  vela --install-extension <publisher.name|file.vsix>\n  vela --list-extensions\n  vela --disable-extension <publisher.name>\n  vela --enable-extension <publisher.name>\n  vela --remove-extension <publisher.name>"
            );
            return Ok(());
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
            return Ok(());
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
            return Ok(());
        }
        Some("--enable-extension" | "--disable-extension" | "--remove-extension") => {
            let id = arguments
                .next()
                .and_then(|arg| arg.into_string().ok())
                .ok_or_else(|| anyhow::anyhow!("Extension identifier required"))?;
            match first.as_deref().and_then(|arg| arg.to_str()).unwrap() {
                "--enable-extension" => store.set_enabled(&id, true)?,
                "--disable-extension" => store.set_enabled(&id, false)?,
                _ => store.remove(&id)?,
            }
            return Ok(());
        }
        Some(arg) if arg.starts_with("--") => anyhow::bail!("Unknown option {arg}"),
        _ => {}
    }
    let paths = first
        .into_iter()
        .chain(arguments)
        .map(PathBuf::from)
        .collect();
    Application::new()
        .with_assets(ui::icons::IconAssets)
        .run(move |cx: &mut App| {
            let bounds = Bounds::centered(None, size(px(1260.), px(820.)), cx);
            let result = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some(APP_NAME.into()),
                        appears_transparent: true,
                        traffic_light_position: Some(point(px(18.), px(11.))),
                    }),
                    app_id: Some(APP_NAME.into()),
                    window_decorations: Some(WindowDecorations::Client),
                    window_min_size: Some(size(px(720.), px(470.))),
                    ..Default::default()
                },
                |window, cx| {
                    window.set_window_title(APP_NAME);
                    let editor =
                        cx.new(|cx| ui::Workbench::new(config, paths, launched, window, cx));
                    editor.update(cx, |editor, cx| editor.focus(window, cx));
                    editor
                },
            );
            if let Err(error) = result {
                eprintln!("Could not open {APP_NAME}: {error:#}");
                cx.quit();
            }
            cx.on_window_closed(|cx| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            cx.activate(true);
        });
    Ok(())
}
