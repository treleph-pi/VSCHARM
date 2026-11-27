use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
};
use url::Url;
use wry::{
    NewWindowResponse, PageLoadEvent, WebViewBuilder,
    http::{Method, Request, Response, header},
};

const SCHEME: &str = "vela-resource";
pub const INTERNAL: &str = "vela-resource://localhost/panel";
const WINDOWS_INTERNAL: &str = "http://vela-resource.localhost/panel";

const SCRIPT: &str = r#"
(() => {
  const send = window.ipc.postMessage.bind(window.ipc);
  let state, acquired = false;
  const binaryTypes = { ArrayBuffer, DataView, Int8Array, Uint8Array, Uint8ClampedArray,
    Int16Array, Uint16Array, Int32Array, Uint32Array, Float32Array, Float64Array,
    BigInt64Array, BigUint64Array };
  function encode(_key, value) {
    if (!(value instanceof ArrayBuffer) && !ArrayBuffer.isView(value)) return value;
    const bytes = value instanceof ArrayBuffer
      ? new Uint8Array(value) : new Uint8Array(value.buffer, value.byteOffset, value.byteLength);
    let text = "";
    for (let index = 0; index < bytes.length; index += 8192) {
      text += String.fromCharCode(...bytes.subarray(index, index + 8192));
    }
    return { $velaBuffer: [value.constructor.name, btoa(text)] };
  }
  function decode(_key, value) {
    if (!value || typeof value !== "object" || Object.keys(value).length !== 1 ||
        !Array.isArray(value.$velaBuffer)) return value;
    const [name, base64] = value.$velaBuffer;
    if (!Object.hasOwn(binaryTypes, name) || typeof base64 !== "string") return value;
    try {
      const bytes = Uint8Array.from(atob(base64), char => char.charCodeAt(0));
      return name === "ArrayBuffer" ? bytes.buffer : new binaryTypes[name](bytes.buffer);
    } catch { return value; }
  }
  Object.defineProperty(window, "__velaReceiveMessage", { value: wire =>
    window.dispatchEvent(new MessageEvent("message", {
      data: JSON.parse(wire, decode), origin: window.location.origin, source: window
    })) });
  Object.defineProperty(window, "acquireVsCodeApi", {
    value: () => {
      if (acquired) throw new Error("The VS Code API was already acquired");
      acquired = true;
      return Object.freeze({
        postMessage: message => send(JSON.stringify({type: "message", message}, encode)),
        getState: () => state,
        setState: value => (state = value)
      });
    }, writable: false, configurable: false
  });
})();
"#;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    pub title: String,
    html: String,
    pub enable_scripts: bool,
    pub light: Option<bool>,
    roots: Vec<PathBuf>,
}

pub struct Resources {
    html: String,
    roots: Vec<PathBuf>,
}

impl Resources {
    pub fn new(config: &Config) -> Arc<RwLock<Self>> {
        Arc::new(RwLock::new(Self {
            html: config.html.clone(),
            roots: config
                .roots
                .iter()
                .filter_map(|path| path.canonicalize().ok())
                .collect(),
        }))
    }

    pub fn replace_html(&mut self, html: &str) {
        self.html = html.to_owned();
    }
}

fn theme_script(light: bool) -> String {
    let (kind, foreground, background, sidebar, button, button_text) = if light {
        (
            "vscode-light",
            "#253040",
            "#fbfcf9",
            "#f3f5f1",
            "#426132",
            "#ffffff",
        )
    } else {
        (
            "vscode-dark",
            "#d6e2f0",
            "#10161f",
            "#141b25",
            "#c9ec9c",
            "#23371a",
        )
    };
    let scheme = if light { "light" } else { "dark" };
    format!(
        r#"
        (() => {{
            const theme = () => {{
                if (!document.body) return false;
                document.body.classList.add("{kind}");
                document.body.dataset.vscodeThemeKind = "{kind}";
                const style = document.documentElement.style;
                style.backgroundColor = "{sidebar}";
                style.colorScheme = "{scheme}";
                style.setProperty("--vscode-foreground", "{foreground}");
                style.setProperty("--vscode-editor-foreground", "{foreground}");
                style.setProperty("--vscode-editor-background", "{background}");
                style.setProperty("--vscode-sideBar-background", "{sidebar}");
                style.setProperty("--vscode-button-background", "{button}");
                style.setProperty("--vscode-button-foreground", "{button_text}");
                return true;
            }};
            if (!theme()) {{
                const observer = new MutationObserver(() => {{ if (theme()) observer.disconnect(); }});
                observer.observe(document, {{ childList: true, subtree: true }});
            }}
        }})();
    "#
    )
}

pub fn builder(
    resources: &Arc<RwLock<Resources>>,
    enable_scripts: bool,
    light: Option<bool>,
    events: impl Fn(Value) + Clone + 'static,
) -> WebViewBuilder<'static> {
    let handler_resources = Arc::clone(resources);
    let on_load = events.clone();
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
                on_load(json!({"method": "page.loaded"}));
            }
        })
        .with_url(INTERNAL);
    let builder = match light {
        Some(true) => builder.with_background_color((0xf3, 0xf5, 0xf1, 0xff)),
        Some(false) => builder.with_background_color((0x14, 0x1b, 0x25, 0xff)),
        None => builder,
    };
    if enable_scripts {
        let builder = if let Some(light) = light {
            builder.with_initialization_script_for_main_only(&theme_script(light), true)
        } else {
            builder
        };
        builder
            .with_initialization_script_for_main_only(SCRIPT, true)
            .with_ipc_handler(move |request| {
                if request.body().len() <= 1024 * 1024
                    && let Ok(value) = serde_json::from_str::<Value>(request.body())
                    && value["type"] == "message"
                    && let Some(message) = value.get("message")
                {
                    events(json!({"method": "message", "message": message}));
                }
            })
    } else {
        builder.with_javascript_disabled()
    }
}

pub fn deliver(webview: &wry::WebView, value: &Value) -> Result<()> {
    // Transport JSON as data, including embedded quotes, slashes and unicode.
    let json = serde_json::to_string(&value.to_string())?;
    webview.evaluate_script(&format!("window.__velaReceiveMessage({json});"))?;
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
        let resource = target.strip_prefix("/file/").context("Unknown resource")?;
        let (encoded, relative) = resource.split_once('/').unwrap_or((resource, ""));
        ensure!(
            encoded.len() <= 16_384 && encoded.len().is_multiple_of(2),
            "Invalid resource path"
        );
        let mut bytes = Vec::with_capacity(encoded.len() / 2);
        for chunk in encoded.as_bytes().chunks_exact(2) {
            bytes.push(u8::from_str_radix(std::str::from_utf8(chunk)?, 16)?);
        }
        let mut file_url = Url::parse(std::str::from_utf8(&bytes)?)?;
        if !relative.is_empty() {
            let base_url = file_url.clone();
            file_url
                .path_segments_mut()
                .map_err(|()| anyhow::anyhow!("Invalid resource URL"))?
                .pop_if_empty()
                .push("");
            file_url = file_url.join(relative)?;
            ensure!(
                file_url.scheme() == "file" && file_url.host_str() == base_url.host_str(),
                "Expected a local resource"
            );
        }
        let path = file_url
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
