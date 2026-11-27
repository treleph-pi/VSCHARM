#![cfg_attr(windows, windows_subsystem = "windows")]
#![allow(non_snake_case)]

mod cli;
mod ui;

use anyhow::Result;
use gpui::{
    App, AppContext, Application, Bounds, TitlebarOptions, WindowBounds, WindowDecorations,
    WindowOptions, point, px, size,
};
use std::{path::PathBuf, time::Instant};
use vela_editor::{APP_NAME, workspace};

fn main() -> Result<()> {
    let launched = Instant::now();
    let config = workspace::config_path();
    let mut arguments = std::env::args_os().skip(1);
    let first = arguments.next();
    if cli::handle(
        &config,
        "VSCHARM",
        first.as_deref().and_then(|arg| arg.to_str()),
        &mut arguments,
    )? {
        return Ok(());
    }
    let paths = first
        .into_iter()
        .chain(arguments)
        .map(PathBuf::from)
        .collect();
    // GPUI's composition surface can cover embedded WebView2 child windows.
    #[cfg(all(windows, feature = "webviews"))]
    unsafe {
        // Windows provides thread-safe environment variable access.
        std::env::set_var("GPUI_DISABLE_DIRECT_COMPOSITION", "1");
    }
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
