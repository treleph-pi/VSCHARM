#![cfg_attr(windows, windows_subsystem = "windows")]

use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::io::{self, BufReader};
use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    window::WindowBuilder,
};
use vela_editor::services::{
    protocol::{read_message, write_message},
    webview::{self, Config, INTERNAL, deliver},
};

#[cfg(target_os = "linux")]
use {tao::platform::unix::WindowExtUnix, wry::WebViewBuilderExtUnix};

enum Input {
    Message(Value),
    Page(Value),
    Eof,
}

fn main() -> Result<()> {
    let mut input = BufReader::new(io::stdin());
    let init = read_message(&mut input)?.context("Missing WebView configuration")?;
    let config: Config = serde_json::from_value(init)?;
    let resources = webview::Resources::new(&config);
    let event_loop = EventLoopBuilder::<Input>::with_user_event().build();
    let mut window_builder = WindowBuilder::new()
        .with_title(&config.title)
        .with_inner_size(LogicalSize::new(850., 600.))
        .with_min_inner_size(LogicalSize::new(440., 300.));
    if std::env::var_os("VELA_WEBVIEW_TEST_HIDDEN").is_some() {
        window_builder = window_builder.with_visible(false);
    }
    let window = window_builder.build(&event_loop)?;
    let page_loaded = event_loop.create_proxy();
    let builder = webview::builder(
        &resources,
        config.enable_scripts,
        config.light,
        move |event| {
            let _ = page_loaded.send_event(Input::Page(event));
        },
    );
    #[cfg(target_os = "linux")]
    let webview = builder.build_gtk(window.default_vbox().context("Missing Gtk container")?)?;
    #[cfg(not(target_os = "linux"))]
    let webview = builder.build(&window)?;

    let proxy = event_loop.create_proxy();
    std::thread::spawn(move || {
        while let Ok(Some(value)) = read_message(&mut input) {
            if proxy.send_event(Input::Message(value)).is_err() {
                return;
            }
        }
        let _ = proxy.send_event(Input::Eof);
    });
    let mut loaded = false;
    let mut pending = Vec::new();
    event_loop.run(move |event, _, control| {
        *control = ControlFlow::Wait;
        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            }
            | Event::UserEvent(Input::Eof) => *control = ControlFlow::Exit,
            Event::UserEvent(Input::Page(value)) => match value["method"].as_str() {
                Some("message") => {
                    let _ = report(value);
                }
                Some("page.loaded") => {
                    loaded = true;
                    let _ = report(json!({"method": "ready"}));
                    for message in pending.drain(..) {
                        let _ = deliver(&webview, &message);
                    }
                }
                _ => {}
            },
            Event::UserEvent(Input::Message(value)) => match value["method"].as_str() {
                Some("html") => {
                    if let Ok(mut resources) = resources.write() {
                        resources.replace_html(value["html"].as_str().unwrap_or_default());
                    }
                    loaded = false;
                    let _ = webview.load_url(INTERNAL);
                }
                Some("title") => {
                    window.set_title(value["title"].as_str().unwrap_or("Extension WebView"))
                }
                Some("reveal") => {
                    window.set_visible(true);
                    window.set_focus();
                }
                Some("message") if config.enable_scripts => {
                    let message = value["message"].clone();
                    if loaded {
                        let _ = deliver(&webview, &message);
                    } else if pending.len() < 128 {
                        pending.push(message);
                    }
                }
                Some("dispose") => *control = ControlFlow::Exit,
                _ => {}
            },
            _ => {}
        }
    });
}

fn report(value: Value) -> Result<()> {
    write_message(io::stdout().lock(), &value)
}
