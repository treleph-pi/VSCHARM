use anyhow::Result;
use gpui::{Bounds, Pixels, Window};
use serde_json::Value;
use std::{
    cell::Cell,
    rc::Rc,
    sync::{Arc, RwLock},
};
use vela_editor::services::webview::{self, Config, Resources};
#[cfg(not(target_os = "linux"))]
use wry::dpi::{LogicalPosition, LogicalSize};

pub(super) struct DockedWebview {
    native: wry::WebView,
    resources: Arc<RwLock<Resources>>,
    pub bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    previous_bounds: Option<Bounds<Pixels>>,
    loaded: bool,
    placement_failed: bool,
    created: std::time::Instant,
    pending: Vec<Value>,
    enable_scripts: bool,
    #[cfg(target_os = "linux")]
    child: X11Child,
}

impl DockedWebview {
    pub fn new(
        config: Value,
        window: &Window,
        events: async_channel::Sender<Value>,
    ) -> Result<Self> {
        let config: Config = serde_json::from_value(config)?;
        let resources = Resources::new(&config);
        let builder = webview::builder(
            &resources,
            config.enable_scripts,
            config.light,
            move |event| {
                let _ = events.try_send(event);
            },
        )
        .with_visible(false)
        .with_focused(false);
        #[cfg(target_os = "linux")]
        let (native, child) = {
            let _ = window;
            X11Child::new(builder)?
        };
        #[cfg(windows)]
        clip_native_children(window)?;
        #[cfg(not(target_os = "linux"))]
        let native = builder.build_as_child(window)?;
        Ok(Self {
            native,
            resources,
            bounds: Default::default(),
            previous_bounds: None,
            loaded: false,
            placement_failed: false,
            created: std::time::Instant::now(),
            pending: Vec::new(),
            enable_scripts: config.enable_scripts,
            #[cfg(target_os = "linux")]
            child,
        })
    }

    pub fn position(&mut self) {
        let bounds = self.bounds.get().filter(|bounds| {
            f32::from(bounds.size.width) > 0. && f32::from(bounds.size.height) > 0.
        });
        if bounds == self.previous_bounds && !self.placement_failed {
            return;
        }
        #[cfg(target_os = "linux")]
        self.child.position(bounds);
        #[cfg(not(target_os = "linux"))]
        {
            if let Some(bounds) = bounds {
                let result = self.native.set_bounds(wry::Rect {
                    position: LogicalPosition::new(
                        f64::from(bounds.origin.x),
                        f64::from(bounds.origin.y),
                    )
                    .into(),
                    size: LogicalSize::new(
                        f64::from(bounds.size.width),
                        f64::from(bounds.size.height),
                    )
                    .into(),
                });
                if result.is_err() {
                    self.placement_failed = true;
                    return;
                }
            }
            if (self.placement_failed || bounds.is_some() != self.previous_bounds.is_some())
                && self.native.set_visible(bounds.is_some()).is_err()
            {
                self.placement_failed = true;
                return;
            }
            self.placement_failed = false;
        }
        self.previous_bounds = bounds;
    }

    pub fn status_message(&self) -> Option<&'static str> {
        if self.placement_failed {
            Some("Couldn’t display this extension panel.")
        } else if self.loaded {
            None
        } else if self.created.elapsed() >= std::time::Duration::from_secs(15) {
            Some("This extension panel is taking longer than expected.")
        } else {
            Some("Opening extension…")
        }
    }

    pub fn update(&mut self, event: &Value) {
        if event["method"] == "html" {
            if let Ok(mut resources) = self.resources.write() {
                resources.replace_html(event["html"].as_str().unwrap_or_default());
            }
            self.loaded = false;
            self.created = std::time::Instant::now();
            let _ = self.native.load_url(webview::INTERNAL);
        }
    }

    pub fn send(&mut self, message: Value) -> bool {
        if !self.enable_scripts {
            return false;
        }
        if self.loaded {
            webview::deliver(&self.native, &message).is_ok()
        } else if self.pending.len() < 128 {
            self.pending.push(message);
            true
        } else {
            false
        }
    }

    pub fn ready(&mut self) {
        self.loaded = true;
        for message in self.pending.drain(..) {
            let _ = webview::deliver(&self.native, &message);
        }
    }
}

#[cfg(windows)]
fn clip_native_children(window: &Window) -> Result<()> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GWL_STYLE, GetWindowLongW, SetWindowLongW, WS_CLIPCHILDREN,
    };

    let handle = HasWindowHandle::window_handle(window)?;
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        anyhow::bail!("Expected a Windows parent window");
    };
    let hwnd = handle.hwnd.get() as _;
    unsafe {
        let style = GetWindowLongW(hwnd, GWL_STYLE);
        if style == 0
            || (style & WS_CLIPCHILDREN as i32 == 0
                && SetWindowLongW(hwnd, GWL_STYLE, style | WS_CLIPCHILDREN as i32) == 0)
        {
            return Err(std::io::Error::last_os_error().into());
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
struct X11Child {
    window: gtk::Window,
    connection: x11rb::rust_connection::RustConnection,
    xid: u32,
}

#[cfg(target_os = "linux")]
impl X11Child {
    fn new(builder: wry::WebViewBuilder<'_>) -> Result<(wry::WebView, Self)> {
        use gtk::prelude::*;
        use wry::WebViewBuilderExtUnix;
        use x11rb::protocol::xproto::ConnectionExt;

        // GPUI 0.2.2 leaves its Linux X11 handle method unimplemented.
        let (connection, screen) = x11rb::connect(None)?;
        let parent = find_x11_window(&connection, screen)?;
        if !gtk::is_initialized() {
            gtk::gdk::set_allowed_backends("x11");
            gtk::init().map_err(|error| anyhow::anyhow!("{error}"))?;
        }
        anyhow::ensure!(
            gtk::is_initialized_main_thread(),
            "GTK must run on the main thread"
        );
        let window = gtk::Window::new(gtk::WindowType::Popup);
        window.set_default_size(1, 1);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        window.add(&content);
        let native = builder.with_visible(true).build_gtk(&content)?;
        window.realize();
        let raw = window
            .window()
            .and_downcast::<gdkx11::X11Window>()
            .ok_or_else(|| anyhow::anyhow!("Expected a GTK X11 window"))?;
        let xid = u32::try_from(raw.xid())?;
        gtk::gdk::Display::default()
            .ok_or_else(|| anyhow::anyhow!("Missing GTK display"))?
            .sync();
        connection.reparent_window(xid, parent, 0, 0)?.check()?;
        Ok((
            native,
            Self {
                window,
                connection,
                xid,
            },
        ))
    }

    fn position(&self, bounds: Option<Bounds<Pixels>>) {
        use gtk::prelude::*;
        use x11rb::{
            connection::Connection,
            protocol::xproto::{ConfigureWindowAux, ConnectionExt},
        };
        let Some(bounds) = bounds else {
            self.window.hide();
            return;
        };
        let width = f32::from(bounds.size.width).round() as i32;
        let height = f32::from(bounds.size.height).round() as i32;
        let scale = self.window.scale_factor() as f32;
        self.window.resize(width, height);
        self.window.show_all();
        let geometry = ConfigureWindowAux::new()
            .x((f32::from(bounds.origin.x) * scale).round() as i32)
            .y((f32::from(bounds.origin.y) * scale).round() as i32)
            .width((width as f32 * scale).round() as u32)
            .height((height as f32 * scale).round() as u32);
        let _ = self.connection.configure_window(self.xid, &geometry);
        let _ = self.connection.flush();
    }
}

#[cfg(target_os = "linux")]
impl Drop for X11Child {
    fn drop(&mut self) {
        use gtk::prelude::GtkWindowExt;
        self.window.close();
    }
}

#[cfg(target_os = "linux")]
fn find_x11_window(
    connection: &x11rb::rust_connection::RustConnection,
    screen: usize,
) -> Result<u32> {
    use x11rb::{
        connection::Connection,
        protocol::xproto::{AtomEnum, ConnectionExt},
    };

    let root = connection.setup().roots[screen].root;
    let pid = connection.intern_atom(false, b"_NET_WM_PID")?.reply()?.atom;
    let clients = connection
        .intern_atom(false, b"_NET_CLIENT_LIST")?
        .reply()?
        .atom;
    let managed = connection
        .get_property(false, root, clients, AtomEnum::WINDOW, 0, 4096)?
        .reply()?;
    let mut windows: Vec<_> = managed.value32().into_iter().flatten().collect();
    windows.extend(connection.query_tree(root)?.reply()?.children);
    windows.sort_unstable();
    windows.dedup();
    for window in windows {
        let Ok(property) = connection
            .get_property(false, window, pid, AtomEnum::CARDINAL, 0, 1)?
            .reply()
        else {
            continue;
        };
        if property.value32().and_then(|mut value| value.next()) != Some(std::process::id()) {
            continue;
        }
        let class = connection
            .get_property(false, window, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 64)?
            .reply()?;
        if class
            .value
            .split(|&byte| byte == 0)
            .any(|part| part == vela_editor::APP_NAME.as_bytes())
        {
            return Ok(window);
        }
    }
    anyhow::bail!("Embedded extension panels on Linux require an X11 VSCHARM window")
}
