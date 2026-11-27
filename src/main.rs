#![cfg_attr(windows, windows_subsystem = "windows")]
#![allow(non_snake_case)]

mod cli;
mod ui;

use anyhow::Result;
use gpui::{
    App, AppContext, Application, Bounds, TitlebarOptions, WindowBounds, WindowDecorations,
    WindowOptions, px, size,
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
    Application::new()
        .with_assets(ui::icons::IconAssets)
        .run(move |cx: &mut App| {
            let bounds = Bounds::centered(None, size(px(1260.), px(820.)), cx);
            let result = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some(APP_NAME.into()),
                        appears_transparent: !ui::NATIVE_TITLEBAR,
                        traffic_light_position: None,
                    }),
                    app_id: Some(APP_NAME.into()),
                    window_decorations: (!ui::NATIVE_TITLEBAR).then_some(WindowDecorations::Client),
                    window_min_size: Some(size(px(720.), px(470.))),
                    ..Default::default()
                },
                |window, cx| {
                    window.set_window_title(APP_NAME);
                    #[cfg(windows)]
                    schedule_windows_caption(window, cx);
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

#[cfg(windows)]
fn schedule_windows_caption(window: &gpui::Window, cx: &App) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };

    // Applying the style sends resize messages. Wait until GPUI has registered the window.
    let hwnd = handle.hwnd;
    cx.spawn(async move |_| {
        if let Err(error) = add_windows_caption(hwnd.get() as _) {
            eprintln!("Could not show the {APP_NAME} title bar: {error:#}");
        }
    })
    .detach();
}

// GPUI 0.2.2 leaves WS_CAPTION out of its Windows window style even when
// appears_transparent is false. Add it so Windows owns the title bar and drag.
#[cfg(windows)]
fn add_windows_caption(hwnd: windows_sys::Win32::Foundation::HWND) -> Result<()> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GWL_STYLE, GetWindowLongW, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        SWP_NOZORDER, SetWindowLongW, SetWindowPos, WS_CAPTION,
    };

    unsafe {
        let style = GetWindowLongW(hwnd, GWL_STYLE);
        if style == 0 || SetWindowLongW(hwnd, GWL_STYLE, style | WS_CAPTION as i32) == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        if SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        ) == 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
    }
    Ok(())
}
