mod canvas;
#[cfg(feature = "webviews")]
mod extension_webview;
pub(crate) mod icons;
mod input;
mod integration;
mod terminal;
mod view;
mod window_chrome;

use anyhow::Result;
use gpui::{Context, FocusHandle, Pixels, ScrollHandle, Task, Window, px};
use ropey::Rope;
use serde_json::Value;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use vela_editor::{
    editor::Document,
    extensions::{CatalogEntry, Host, Installed, Store},
    services::protocol::Client,
    syntax::{self, Syntax},
    workspace::{self, Entry, SavedDocument, Session, Settings},
};

const MAX_SYNTAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_SYNC_BYTES: usize = 8 * 1024 * 1024;

struct Tab {
    id: u64,
    document: Document,
    saving: bool,
    scroll: Pixels,
    scroll_target: Option<(Pixels, Instant)>,
    x_scroll: Pixels,
    layout: canvas::Geometry,
    syntax: Option<Syntax>,
    textmate: Vec<Vec<(usize, usize, String)>>,
    folds: Vec<(usize, usize)>,
    syntax_task: Option<Task<()>>,
    changed_at: Instant,
    caret_motion: Option<canvas::CaretMotion>,
}

impl Tab {
    fn new(id: u64, document: Document) -> Self {
        Self {
            id,
            document,
            saving: false,
            scroll: px(0.),
            scroll_target: None,
            x_scroll: px(0.),
            layout: Default::default(),
            syntax: None,
            textmate: Vec::new(),
            folds: Vec::new(),
            syntax_task: None,
            changed_at: Instant::now(),
            caret_motion: None,
        }
    }

    fn line_at(&self, index: usize) -> usize {
        visible_line(&self.folds, index).min(self.document.text.len_lines() - 1)
    }

    fn visible_index(&self, line: usize) -> usize {
        let mut hidden = 0;
        let mut covered = 0;
        for &(start, end) in &self.folds {
            if start >= line {
                break;
            }
            if start < covered {
                continue;
            }
            hidden += end.min(line) - start;
            covered = end + 1;
        }
        line - hidden
    }

    fn line_count(&self) -> usize {
        self.visible_index(self.document.text.len_lines() - 1) + 1
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Files,
    Git,
    Extensions,
    Views,
    Hidden,
}

#[derive(Default)]
struct ExtensionCatalog {
    query: String,
    entries: Vec<CatalogEntry>,
    next_offset: Option<usize>,
    loading: bool,
    failed: bool,
    generation: u64,
    scroll: ScrollHandle,
}

struct Prompt {
    title: String,
    value: String,
    mode: PromptMode,
    selected: usize,
    checked: Vec<usize>,
    disabled: bool,
}
enum PromptMode {
    Commands,
    Open,
    Folder,
    SaveAs,
    SaveAndRun,
    Find,
    Replace(String),
    Extension,
    CatalogSearch,
    Vsix,
    Adapter,
    Commit,
    ExtInput {
        id: Value,
        password: bool,
    },
    ExtPick {
        id: Value,
        items: Vec<Value>,
        many: bool,
    },
    Results(Vec<Choice>),
}

#[derive(Clone)]
struct Choice {
    label: String,
    detail: String,
    action: CommandAction,
}

#[derive(Clone)]
enum CommandAction {
    Builtin(&'static str),
    Extension(String, Vec<Value>),
    Completion { tab: u64, version: u64, item: Value },
    Location(Value),
    Install(String),
    Theme(PathBuf),
    IconTheme(PathBuf),
}

struct LanguageServer {
    client: Client,
    initialized: bool,
    document_versions: HashMap<String, (u64, Rope)>,
    sync_kind: u64,
    pending: HashMap<u64, LanguageRequest>,
}

#[derive(Clone)]
struct LanguageRequest {
    tab: u64,
    version: u64,
    kind: String,
    completion: Option<u64>,
}

struct CompletionList {
    tab: u64,
    version: u64,
    caret: usize,
    items: Vec<Choice>,
    selected: usize,
}

struct ExtensionView {
    id: String,
    owner: Option<String>,
    condition: String,
    webview: bool,
    key: Option<String>,
    title: String,
    message: String,
    rows: Vec<(usize, Value)>,
}

enum ExtensionRequest {
    Command,
    Language(LanguageRequest),
    Tree { key: String, parent: Option<String> },
}

enum Panel {
    Terminal,
    Run,
    Output,
    Problems,
    Debug,
}

pub struct Workbench {
    config: PathBuf,
    settings: Settings,
    focus: FocusHandle,
    terminal_focus: FocusHandle,
    folder: Option<PathBuf>,
    files: Vec<Entry>,
    tabs: Vec<Tab>,
    active: u64,
    secondary: Option<u64>,
    next_tab: u64,
    light: bool,
    theme: Option<view::Theme>,
    color_theme_path: Option<PathBuf>,
    icon_theme: Option<view::IconTheme>,
    icon_theme_path: Option<PathBuf>,
    startup_probe: Option<Instant>,
    document_probe: Option<Instant>,
    side: Side,
    sidebar_right: bool,
    minimap: bool,
    prompt: Option<Prompt>,
    suspended_prompts: std::collections::VecDeque<Prompt>,
    context_menu: Option<gpui::Point<Pixels>>,
    completion: Option<CompletionList>,
    completion_request: u64,
    completion_task: Option<Task<()>>,
    status: String,
    last_search: Option<String>,
    last_match: Option<(u64, u64, usize)>,
    marked: Option<std::ops::Range<usize>>,
    selecting: bool,
    booting: bool,
    session_task: Option<Task<()>>,
    extension_sync_task: Option<Task<()>>,
    session_lock: std::sync::Arc<std::sync::Mutex<()>>,
    session_generation: std::sync::Arc<std::sync::atomic::AtomicU64>,
    terminal: terminal::Session,
    run: terminal::Session,
    panel: Option<Panel>,
    git_text: String,
    output: HashMap<String, String>,
    output_name: String,
    store: Store,
    installed: Vec<Installed>,
    catalog: ExtensionCatalog,
    show_installed_extensions: bool,
    extension_busy: bool,
    host: Option<Host>,
    host_versions: HashMap<String, u64>,
    host_generation: u64,
    host_restarts: usize,
    host_metrics: Option<(u64, f64)>,
    ext_commands: HashMap<String, String>,
    ext_status: std::collections::BTreeMap<String, Value>,
    context_keys: HashMap<String, Value>,
    ext_requests: HashMap<u64, ExtensionRequest>,
    extension_views: Vec<ExtensionView>,
    current_view: Option<String>,
    request_sequence: u64,
    prompt_keys: HashMap<String, Value>,
    snippets: Vec<(String, String, Value)>,
    diagnostics: HashMap<String, Vec<(String, Value)>>,
    servers: HashMap<String, LanguageServer>,
    starting_servers: std::collections::HashSet<String>,
    debug_generation: u64,
    webviews: HashMap<String, integration::WebviewPanel>,
    #[cfg(feature = "webviews")]
    docked_webviews: HashMap<String, extension_webview::DockedWebview>,
    #[cfg(feature = "webviews")]
    docked_task: Option<Task<()>>,
    debugger: Option<integration::Debugger>,
    debug_text: String,
    breakpoints: HashMap<PathBuf, Vec<usize>>,
}

impl Workbench {
    pub fn new(
        config: PathBuf,
        paths: Vec<PathBuf>,
        launched: Instant,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let settings_result = Settings::read(&config);
        let status = settings_result
            .as_ref()
            .err()
            .map(|err| format!("Settings: {err:#}"))
            .unwrap_or_else(|| "Ready".to_owned());
        let mut settings = settings_result.unwrap_or_default();
        settings.font_size = settings.font_size.clamp(10., 32.);
        settings.corner_radius = settings.corner_radius.clamp(0., 20.);
        settings.opacity = settings.opacity.clamp(0.35, 1.);
        let background = if settings.blur {
            gpui::WindowBackgroundAppearance::Blurred
        } else if settings.opacity < 1. {
            gpui::WindowBackgroundAppearance::Transparent
        } else {
            gpui::WindowBackgroundAppearance::Opaque
        };
        window.set_background_appearance(background);
        let store = Store(config.join("extensions"));
        let workspace_config = config.clone();
        let worker_store = store.clone();
        let loading = cx.background_executor().spawn(async move {
            let mut session = Session::read(&workspace_config);
            let mut folder = session.folder.take().filter(|path| path.is_dir());
            if !paths.is_empty() {
                session.documents.clear();
                session.active = 0;
                session.split = None;
                folder = None;
                for path in paths {
                    let absolute = std::path::absolute(&path).unwrap_or(path);
                    if absolute.is_dir() {
                        folder = Some(absolute);
                    } else {
                        if folder.is_none() {
                            folder = absolute.parent().map(Path::to_path_buf);
                        }
                        session.documents.push(SavedDocument {
                            path: Some(absolute),
                            recovery: None,
                            cursor: 0,
                        });
                    }
                }
            }
            let files = folder
                .as_deref()
                .map(|p| workspace::entries(p, 0))
                .transpose();
            let mut errors = Vec::new();
            let docs = session
                .documents
                .into_iter()
                .filter_map(|saved| {
                    let (text, dirty) = if let Some(recovery) = saved.recovery {
                        (Rope::from_str(&recovery), true)
                    } else if let Some(path) = &saved.path {
                        match workspace::read(path) {
                            Ok(text) => (text, false),
                            Err(error) => {
                                errors.push(error.to_string());
                                return None;
                            }
                        }
                    } else {
                        (Rope::new(), false)
                    };
                    let mut document = Document::new(saved.path, text);
                    if dirty {
                        document.mark_saved(u64::MAX);
                    }
                    document.select(saved.cursor, false, false);
                    Some(document)
                })
                .collect::<Vec<_>>();
            (
                folder,
                files,
                docs,
                session.active,
                session.split,
                session.light,
                session.sidebar_right,
                session.color_theme,
                session.icon_theme,
                worker_store.list(),
                errors,
            )
        });
        cx.spawn_in(window, async move |entity, cx| {
            let (
                folder,
                files,
                docs,
                active,
                secondary,
                light,
                sidebar_right,
                color_theme,
                icon_theme,
                installed,
                errors,
            ) = loading.await;
            let _ = entity.update_in(cx, |this, window, cx| {
                this.folder = folder;
                match files {
                    Ok(files) => this.files = files.unwrap_or_default(),
                    Err(error) => this.status = format!("Explorer: {error}"),
                }
                if let Some(error) = errors.first() {
                    this.status.clone_from(error);
                }
                this.light = light;
                this.sidebar_right = sidebar_right;
                this.installed = installed;
                this.load_contributions();
                this.booting = false;
                for document in docs {
                    this.push_tab(document);
                }
                if let Some(tab) = this.tabs.get(active) {
                    this.active = tab.id;
                }
                this.secondary = secondary
                    .and_then(|index| this.tabs.get(index).map(|tab| tab.id))
                    .filter(|&id| id != this.active);
                let ids: Vec<_> = this.tabs.iter().map(|tab| tab.id).collect();
                for id in ids {
                    this.schedule_syntax(id, window, cx);
                }
                if let Some(index) = this.tab_index(this.active) {
                    this.tabs[index].scroll = px(0.);
                }
                this.start_host(window, cx);
                if let Some(path) = color_theme.filter(|path| {
                    this.extension_themes()
                        .iter()
                        .any(|(_, candidate)| candidate == path)
                }) {
                    this.apply_theme(path, window, cx);
                }
                if let Some(path) = icon_theme.filter(|path| {
                    this.extension_icon_themes()
                        .iter()
                        .any(|(_, candidate)| candidate == path)
                }) {
                    this.apply_icon_theme(path, window, cx);
                }
                this.open_language_server(window, cx);
                cx.notify();
            });
        })
        .detach();
        let clock = cx.background_executor().clone();
        cx.spawn_in(window, async move |entity, cx| {
            loop {
                clock.timer(Duration::from_millis(220)).await;
                if entity
                    .update_in(cx, |this, window, cx| {
                        if this.settings.animations
                            && this.active != 0
                            && this.focus.is_focused(window)
                            && this.prompt.is_none()
                        {
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        cx.observe_window_activation(window, |this, window, cx| {
            this.update_extension_window_state(window);
            cx.notify();
        })
        .detach();
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            if let Ok(()) = weak.update(cx, |this, _| {
                this.persist_session_now();
            }) {}
            true
        });
        Self {
            config,
            settings,
            focus: cx.focus_handle(),
            terminal_focus: cx.focus_handle(),
            folder: None,
            files: Vec::new(),
            tabs: Vec::new(),
            active: 0,
            secondary: None,
            next_tab: 1,
            light: false,
            theme: None,
            color_theme_path: None,
            icon_theme: None,
            icon_theme_path: None,
            startup_probe: std::env::var_os("VELA_MEASURE_STARTUP").map(|_| launched),
            document_probe: std::env::var_os("VELA_MEASURE_STARTUP").map(|_| launched),
            side: Side::Files,
            sidebar_right: false,
            minimap: true,
            prompt: None,
            suspended_prompts: Default::default(),
            context_menu: None,
            completion: None,
            completion_request: 0,
            completion_task: None,
            status,
            last_search: None,
            last_match: None,
            marked: None,
            selecting: false,
            booting: true,
            session_task: None,
            extension_sync_task: None,
            session_lock: Default::default(),
            session_generation: Default::default(),
            terminal: terminal::Session::new(),
            run: terminal::Session::new(),
            panel: None,
            git_text: String::new(),
            output: HashMap::new(),
            output_name: String::new(),
            store,
            installed: Vec::new(),
            catalog: ExtensionCatalog::default(),
            show_installed_extensions: false,
            extension_busy: false,
            host: None,
            host_versions: HashMap::new(),
            host_generation: 0,
            host_restarts: 0,
            host_metrics: None,
            ext_commands: HashMap::new(),
            ext_status: Default::default(),
            context_keys: HashMap::new(),
            ext_requests: HashMap::new(),
            extension_views: Vec::new(),
            current_view: None,
            request_sequence: 0,
            prompt_keys: HashMap::new(),
            snippets: Vec::new(),
            diagnostics: HashMap::new(),
            servers: HashMap::new(),
            starting_servers: Default::default(),
            debug_generation: 0,
            webviews: HashMap::new(),
            #[cfg(feature = "webviews")]
            docked_webviews: HashMap::new(),
            #[cfg(feature = "webviews")]
            docked_task: None,
            debugger: None,
            debug_text: String::new(),
            breakpoints: HashMap::new(),
        }
    }

    pub fn focus(&mut self, window: &mut Window, _cx: &mut Context<Self>) {
        self.focus.focus(window);
    }

    fn tab_index(&self, id: u64) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.id == id)
    }

    fn active_tab(&self) -> Option<&Tab> {
        self.tab_index(self.active).map(|index| &self.tabs[index])
    }

    fn active_mut(&mut self) -> Option<&mut Tab> {
        let index = self.tab_index(self.active)?;
        Some(&mut self.tabs[index])
    }

    fn push_tab(&mut self, document: Document) -> u64 {
        let id = self.next_tab;
        self.next_tab += 1;
        self.tabs.push(Tab::new(id, document));
        if self.active == 0 {
            self.active = id;
        }
        id
    }

    fn new_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.push_tab(Document::new(None, Rope::new()));
        self.activate_tab(id, window, cx);
    }

    fn activate_tab(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if self.active != id {
            self.dismiss_completion();
            if self.secondary == Some(id) {
                self.secondary = Some(self.active);
            }
            self.active = id;
            self.marked = None;
        }
        self.focus(window, cx);
        self.open_language_server(window, cx);
        self.sync_active(false);
        self.queue_session(window, cx);
        cx.notify();
    }

    fn close_tab(&mut self, id: u64, discard: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index(id) else {
            return;
        };
        if !discard && self.tabs[index].document.dirty() {
            self.status =
                "Unsaved changes. Save or use Discard and close in the command palette.".to_owned();
            cx.notify();
            return;
        }
        let uri = self.tab_uri(&self.tabs[index]);
        self.host_send("document.close", serde_json::json!({ "uri": uri }));
        self.host_versions.remove(&uri);
        for server in self.servers.values_mut() {
            if server.document_versions.remove(&uri).is_some() {
                let _ = server.client.lsp_notify(
                    "textDocument/didClose",
                    serde_json::json!({"textDocument": {"uri": uri}}),
                );
            }
        }
        self.tabs.remove(index);
        if self.secondary == Some(id) {
            self.secondary = None;
        }
        if self.active == id {
            self.active = self
                .secondary
                .take()
                .or_else(|| {
                    self.tabs
                        .get(index.min(self.tabs.len().saturating_sub(1)))
                        .map(|t| t.id)
                })
                .unwrap_or(0);
        }
        self.activate_tab(self.active, window, cx);
    }

    fn open_file(
        &mut self,
        path: PathBuf,
        location: Option<(usize, usize)>,
        reply: Option<Value>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = std::path::absolute(&path).unwrap_or(path);
        if let Some(id) = self
            .tabs
            .iter()
            .find(|tab| tab.document.path.as_ref() == Some(&path))
            .map(|tab| tab.id)
        {
            self.select_location(id, location, window, cx);
            if let Some(reply) = reply {
                self.host_response(
                    &reply,
                    self.document_payload(id, false).unwrap_or(Value::Null),
                    None,
                );
            }
            return;
        }
        let load = cx
            .background_executor()
            .spawn(async move { (workspace::read(&path), path) });
        cx.spawn_in(window, async move |entity, cx| {
            let (result, path) = load.await;
            let _ = entity.update_in(cx, |this, window, cx| {
                match result {
                    Ok(text) => {
                        let id = this
                            .tabs
                            .iter()
                            .find(|tab| tab.document.path.as_ref() == Some(&path))
                            .map(|tab| tab.id)
                            .unwrap_or_else(|| this.push_tab(Document::new(Some(path), text)));
                        this.select_location(id, location, window, cx);
                        this.schedule_syntax(id, window, cx);
                        if let Some(reply) = reply {
                            this.host_response(
                                &reply,
                                this.document_payload(id, false).unwrap_or(Value::Null),
                                None,
                            );
                        }
                    }
                    Err(error) => {
                        this.status = format!("{error:#}");
                        if let Some(reply) = reply {
                            this.host_response(&reply, Value::Null, Some(this.status.clone()));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn select_location(
        &mut self,
        id: u64,
        location: Option<(usize, usize)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.activate_tab(id, window, cx);
        if let Some((line, column)) = location
            && let Some(tab) = self.active_mut()
        {
            let at = tab.document.offset(line, column);
            tab.document.select(at, false, false);
            self.reveal_caret();
        }
    }

    fn open_folder(&mut self, folder: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let folder = std::path::absolute(&folder).unwrap_or(folder);
        let load = cx
            .background_executor()
            .spawn(async move { (workspace::entries(&folder, 0), folder) });
        cx.spawn_in(window, async move |entity, cx| {
            let (result, folder) = load.await;
            let _ = entity.update_in(cx, |this, window, cx| {
                match result {
                    Ok(files) => {
                        this.folder = Some(folder);
                        this.files = files;
                        this.side = Side::Files;
                        this.terminal.reset();
                        this.run.reset();
                        this.panel = None;
                        this.servers.clear();
                        this.host_restarts = 0;
                        this.start_host(window, cx);
                        this.open_language_server(window, cx);
                        this.queue_session(window, cx);
                        this.status = "Workspace opened".to_owned();
                    }
                    Err(error) => this.status = format!("Could not open folder: {error:#}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle_folder(&mut self, entry: Entry, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.files.iter().position(|other| other.path == entry.path) else {
            return;
        };
        let child_end = self.files[index + 1..]
            .iter()
            .position(|child| child.depth <= entry.depth)
            .map(|n| n + index + 1)
            .unwrap_or(self.files.len());
        if child_end > index + 1 {
            self.files.drain(index + 1..child_end);
            cx.notify();
            return;
        }
        let task = cx
            .background_executor()
            .spawn(async move { (workspace::entries(&entry.path, entry.depth + 1), entry) });
        cx.spawn_in(window, async move |entity, cx| {
            let (result, entry) = task.await;
            let _ = entity.update_in(cx, |this, _, cx| {
                match result {
                    Ok(entries) => {
                        if let Some(index) =
                            this.files.iter().position(|item| item.path == entry.path)
                            && !this
                                .files
                                .get(index + 1)
                                .is_some_and(|child| child.depth > entry.depth)
                        {
                            this.files.splice(index + 1..index + 1, entries);
                        }
                    }
                    Err(error) => this.status = format!("{error:#}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save(&mut self, target: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.save_then(target, false, window, cx);
    }

    fn save_then(
        &mut self,
        target: Option<PathBuf>,
        run: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.active_tab() else {
            return;
        };
        let Some(path) = target.or_else(|| tab.document.path.clone()) else {
            let mode = if run {
                PromptMode::SaveAndRun
            } else {
                PromptMode::SaveAs
            };
            self.prompt(mode, "Save file as", "", window, cx);
            return;
        };
        let path = std::path::absolute(&path).unwrap_or(path);
        let id = tab.id;
        if tab.saving {
            self.status = "Save in progress".to_owned();
            cx.notify();
            return;
        }
        if self
            .tabs
            .iter()
            .any(|other| other.id != id && other.document.path.as_ref() == Some(&path))
        {
            self.status = "File is already open in another tab".to_owned();
            cx.notify();
            return;
        }
        let revision = tab.document.revision();
        let text = tab.document.text.clone();
        if let Some(tab) = self.active_mut() {
            tab.saving = true;
        }
        let task = cx
            .background_executor()
            .spawn(async move { (workspace::write(&path, &text), path) });
        cx.spawn_in(window, async move |entity, cx| {
            let (result, path) = task.await;
            let _ = entity.update_in(cx, |this, window, cx| {
                if let Some(index) = this.tab_index(id) {
                    this.tabs[index].saving = false;
                }
                match result {
                    Ok(()) => {
                        if let Some(index) = this.tab_index(id) {
                            let old_uri = this.tab_uri(&this.tabs[index]);
                            let tab = &mut this.tabs[index];
                            tab.document.path = Some(path.clone());
                            tab.document.mark_saved(revision);
                            let uri = this.tab_uri(&this.tabs[index]);
                            if old_uri != uri {
                                this.host_send(
                                    "document.close",
                                    serde_json::json!({ "uri": old_uri }),
                                );
                                this.host_versions.remove(&old_uri);
                                this.schedule_syntax(id, window, cx);
                                this.open_language_server(window, cx);
                            }
                            this.sync_document(id, true);
                            this.queue_session(window, cx);
                        }
                        this.status = format!(
                            "Saved {}",
                            path.file_name().unwrap_or_default().to_string_lossy()
                        );
                        if run && this.tab_index(id).is_some() {
                            this.launch_file(path, window, cx);
                        }
                    }
                    Err(error) => this.status = format!("Save: {error:#}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn snapshot(&self) -> (Session, Vec<Option<Rope>>) {
        let recovery = self
            .tabs
            .iter()
            .map(|tab| tab.document.dirty().then(|| tab.document.text.clone()))
            .collect();
        let documents = self
            .tabs
            .iter()
            .map(|tab| SavedDocument {
                path: tab.document.path.clone(),
                recovery: None,
                cursor: tab.document.primary().head,
            })
            .collect();
        let session = Session {
            folder: self.folder.clone(),
            documents,
            active: self.tab_index(self.active).unwrap_or(0),
            split: self.secondary.and_then(|id| self.tab_index(id)),
            light: self.light,
            sidebar_right: self.sidebar_right,
            color_theme: self.color_theme_path.clone(),
            icon_theme: self.icon_theme_path.clone(),
        };
        (session, recovery)
    }

    fn queue_session(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.booting {
            return;
        }
        use std::sync::atomic::Ordering::SeqCst;
        let generation = self.session_generation.fetch_add(1, SeqCst) + 1;
        let snapshot = self.snapshot();
        let lock = self.session_lock.clone();
        let current = self.session_generation.clone();
        let config = self.config.clone();
        let worker = cx.background_executor().clone();
        self.session_task = Some(cx.spawn_in(window, async move |_, _| {
            worker.timer(Duration::from_millis(500)).await;
            worker
                .spawn(async move {
                    let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    if current.load(SeqCst) == generation
                        && let Err(error) = save_snapshot(snapshot, &config)
                    {
                        eprintln!("Save session: {error:#}");
                    }
                })
                .await;
        }));
    }

    fn persist_session_now(&mut self) {
        if self.booting {
            return;
        }
        self.session_generation
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.session_task.take();
        let _guard = self
            .session_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Err(error) = save_snapshot(self.snapshot(), &self.config) {
            eprintln!("Save session: {error:#}");
        }
    }

    fn schedule_syntax(&mut self, id: u64, window: &Window, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index(id) else {
            return;
        };
        let tab = &mut self.tabs[index];
        let language = syntax::language(tab.document.path.as_deref());
        tab.syntax.take();
        if tab.document.text.len_bytes() > MAX_SYNTAX_BYTES {
            return;
        }
        let text = tab.document.text.clone();
        let version = tab.document.version;
        let background = cx.background_executor().clone();
        tab.syntax_task = Some(cx.spawn_in(window, async move |entity, cx| {
            background.timer(Duration::from_millis(80)).await;
            let syntax = background
                .spawn(async move { Syntax::parse(language, &text) })
                .await;
            let _ = entity.update_in(cx, |this, _, cx| {
                if let Some(index) = this.tab_index(id)
                    && this.tabs[index].document.version == version
                {
                    this.tabs[index].syntax = syntax;
                    cx.notify();
                }
            });
        }));
    }

    fn changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_completion();
        let id = self.active;
        if let Some(tab) = self.active_mut() {
            tab.changed_at = Instant::now();
            tab.folds.clear();
            tab.textmate.clear();
        }
        self.schedule_syntax(id, window, cx);
        self.sync_host_document(id, false);
        self.reveal_caret();
        self.queue_session(window, cx);
        self.queue_sync(window, cx);
        cx.notify();
    }

    fn reveal_caret(&mut self) {
        let line_height = px(self.settings.font_size + 9.);
        if let Some(tab) = self.active_mut() {
            tab.scroll_target = None;
            let caret = tab.document.primary().head;
            let row = tab.document.text.char_to_line(caret);
            tab.folds
                .retain(|&(start, end)| !(row > start && row <= end));
            let y = line_height * tab.visible_index(row) as f32;
            let viewport = tab.layout.bounds.size.height;
            if y < tab.scroll {
                tab.scroll = y;
            } else if viewport > px(0.) && y + line_height > tab.scroll + viewport {
                tab.scroll = (y + line_height - viewport).max(px(0.));
            }
            if let Some((x, usable)) = tab.layout.caret_x(caret, row) {
                let left = tab.x_scroll;
                if x < left {
                    tab.x_scroll = x.max(px(0.));
                } else if x > left + usable {
                    tab.x_scroll = x - usable + px(20.);
                }
            }
        }
    }

    fn fold_row(&mut self, id: u64, line: usize, cx: &mut Context<Self>) {
        if let Some(index) = self.tab_index(id) {
            let tab = &mut self.tabs[index];
            if let Some(index) = tab.folds.iter().position(|&(start, _)| start == line) {
                tab.folds.remove(index);
            } else if let Some(end) = tab
                .syntax
                .as_ref()
                .and_then(|syntax| syntax.fold(line, &tab.document.text))
            {
                tab.folds.push((line, end));
                tab.folds.sort_unstable();
            }
            cx.notify();
        }
    }

    fn resolve_path(&self, value: &str) -> PathBuf {
        let path = if let Some(rest) = value.strip_prefix("~/") {
            directories::BaseDirs::new()
                .map(|dirs| dirs.home_dir().join(rest))
                .unwrap_or_else(|| PathBuf::from(value))
        } else {
            PathBuf::from(value)
        };
        self.folder
            .as_ref()
            .map_or_else(|| path.clone(), |folder| folder.join(&path))
    }
}

fn save_snapshot((mut session, text): (Session, Vec<Option<Rope>>), config: &Path) -> Result<()> {
    for (document, recovery) in session.documents.iter_mut().zip(text) {
        document.recovery = recovery.map(|text| text.to_string());
    }
    session.save(config)
}

fn visible_line(folds: &[(usize, usize)], index: usize) -> usize {
    let mut line = index;
    let mut covered = 0;
    for &(start, end) in folds {
        if start >= covered && line > start {
            line += end - start;
            covered = end + 1;
        }
    }
    line
}
