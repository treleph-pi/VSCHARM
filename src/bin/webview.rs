use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    io::{self, BufReader},
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
};
use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    window::WindowBuilder,
};
use url::Url;
use vela_editor::services::protocol::{read_message, write_message};
use wry::{
    NewWindowResponse, PageLoadEvent, WebViewBuilder,
    http::{Method, Request, Response, header},
};

#[cfg(target_os = "linux")]
use {tao::platform::unix::WindowExtUnix, wry::WebViewBuilderExtUnix};

const SCHEME: &str = "vela-resource";
const INTERNAL: &str = "vela-resource://localhost/panel";
const WINDOWS_INTERNAL: &str = "http://vela-resource.localhost/panel";

const SCRIPT: &str = r#"
(() => {
  const send = window.ipc.postMessage.bind(window.ipc);
  let state, acquired = false;
  Object.defineProperty(window, "acquireVsCodeApi", {
    value: () => {
      if (acquired) throw new Error("The VS Code API was already acquired");
      acquired = true;
      return Object.freeze({
        postMessage: message => send(JSON.stringify({type: "message", message})),
        getState: () => state,
        setState: value => (state = value)
      });
    }, writable: false, configurable: false
  });
})();
"#;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Config {
    title: String,
    html: String,
    enable_scripts: bool,
    roots: Vec<PathBuf>,
}

struct Resources {
    html: String,
    roots: Vec<PathBuf>,
}

enum Input {
    Message(Value),
    Eof,
}

fn main() -> Result<()> {
    let mut input = BufReader::new(io::stdin());
    let init = read_message(&mut input)?.context("Missing WebView configuration")?;
    let config: Config = serde_json::from_value(init)?;
    let resources = Arc::new(RwLock::new(Resources {
        html: config.html,
        roots: config
            .roots
            .into_iter()
            .filter_map(|path| path.canonicalize().ok())
            .collect(),
    }));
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
    let handler_resources = Arc::clone(&resources);
    let builder = WebViewBuilder::new()
        .with_incognito(true)
        .with_devtools(false)
        .with_navigation_handler(|url| {
            matches!(url.as_str(), INTERNAL | WINDOWS_INTERNAL | "about:blank")
        })
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_custom_protocol(SCHEME.to_owned(), move |_, request| {
            serve(&handler_resources, request)
        })
        .with_on_page_load_handler(move |event, url| {
            if matches!(event, PageLoadEvent::Finished)
                && matches!(url.as_str(), INTERNAL | WINDOWS_INTERNAL)
            {
                let _ = page_loaded.send_event(Input::Message(json!({"method": "page.loaded"})));
            }
        })
        .with_url(INTERNAL);
    let builder = if config.enable_scripts {
        builder
            .with_initialization_script_for_main_only(SCRIPT, true)
            .with_ipc_handler(|request| {
                if request.body().len() <= 1024 * 1024
                    && let Ok(value) = serde_json::from_str::<Value>(request.body())
                    && value["type"] == "message"
                    && let Some(message) = value.get("message")
                {
                    let _ = report(json!({"method": "message", "message": message}));
                }
            })
    } else {
        builder.with_javascript_disabled()
    };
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
            Event::UserEvent(Input::Message(value)) => match value["method"].as_str() {
                Some("page.loaded") => {
                    loaded = true;
                    let _ = report(json!({"method": "ready"}));
                    for message in pending.drain(..) {
                        let _ = deliver(&webview, &message);
                    }
                }
                Some("html") => {
                    if let Ok(mut resources) = resources.write() {
                        resources.html = value["html"].as_str().unwrap_or_default().to_owned();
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

fn deliver(webview: &wry::WebView, value: &Value) -> Result<()> {
    // Transport JSON as data, including embedded quotes, slashes and unicode.
    let json = serde_json::to_string(&value.to_string())?;
    webview.evaluate_script(&format!(
        "window.dispatchEvent(new MessageEvent('message', {{data: JSON.parse({json})}}));"
    ))?;
    Ok(())
}

fn serve(resources: &RwLock<Resources>, request: Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
    let handle = || -> Result<(String, Vec<u8>)> {
        ensure!(request.method() == Method::GET, "Expected GET");
        let resources = resources
            .read()
            .map_err(|_| anyhow::anyhow!("Resources locked"))?;
        let target = request.uri().path();
        if target == "/panel" {
            return Ok((
                "text/html; charset=utf-8".to_owned(),
                resources.html.as_bytes().to_vec(),
            ));
        }
        let encoded = target.strip_prefix("/file/").context("Unknown resource")?;
        ensure!(
            encoded.len() <= 16_384 && encoded.len().is_multiple_of(2),
            "Invalid resource path"
        );
        let mut bytes = Vec::with_capacity(encoded.len() / 2);
        for chunk in encoded.as_bytes().chunks_exact(2) {
            bytes.push(u8::from_str_radix(std::str::from_utf8(chunk)?, 16)?);
        }
        let path = Url::parse(std::str::from_utf8(&bytes)?)?
            .to_file_path()
            .map_err(|_| anyhow::anyhow!("Expected file path"))?;
        let path = path.canonicalize()?;
        ensure!(
            resources.roots.iter().any(|root| path.starts_with(root)),
            "Resource outside allowed roots"
        );
        read_asset(&path)
    };
    let builder = Response::builder()
        .header(header::CACHE_CONTROL, "no-store")
        .header("X-Content-Type-Options", "nosniff");
    match handle() {
        Ok((mime, bytes)) => builder
            .header(header::CONTENT_TYPE, mime)
            .body(Cow::Owned(bytes))
            .unwrap(),
        Err(_) => builder
            .status(404)
            .body(Cow::Borrowed(b"" as &[u8]))
            .unwrap(),
    }
}

fn read_asset(path: &Path) -> Result<(String, Vec<u8>)> {
    use std::io::Read;
    const LIMIT: u64 = 32 * 1024 * 1024;
    let file = std::fs::File::open(path)?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.len() <= LIMIT,
        "Unsupported resource"
    );
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= LIMIT as usize, "Resource exceeds limit");
    Ok((
        mime_guess::from_path(path)
            .first_or_octet_stream()
            .to_string(),
        bytes,
    ))
}
