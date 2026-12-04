use super::{
    Choice, CommandAction, CompletionList, ExtensionRequest, ExtensionView, LanguageRequest,
    LanguageServer, MAX_SYNC_BYTES, Panel, PromptMode, Side, Tab, Workbench,
    view::{IconTheme, Theme},
};
use anyhow::{Context as _, Result, anyhow, ensure};
use gpui::{ClipboardItem, Context, Window};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::Duration,
};
use url::Url;
use vela_editor::{
    editor::{Document, Selection},
    extensions::{Host, HostEvent, search_catalog},
    services::{
        git,
        protocol::{Client, Event},
    },
    syntax,
};

pub(super) enum ExtensionOperation {
    Vsix(PathBuf),
    Registry(String),
    Toggle(String, bool),
    Remove(String),
}

impl Workbench {
    pub(super) fn language(&self, tab: &Tab) -> String {
        let path = tab.document.path.as_deref();
        let standard = syntax::language(path);
        let Some(name) = path
            .and_then(Path::file_name)
            .and_then(|name| name.to_str())
        else {
            return standard.to_owned();
        };
        let name = name.to_lowercase();
        self.installed
            .iter()
            .filter(|item| item.enabled)
            .flat_map(|item| {
                item.manifest.contributes["languages"]
                    .as_array()
                    .into_iter()
                    .flatten()
            })
            .filter_map(|language| {
                let id = language["id"].as_str()?;
                let exact = language["filenames"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .any(|filename| name.eq_ignore_ascii_case(filename));
                if exact {
                    return Some((usize::MAX, id));
                }
                language["extensions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .filter(|suffix| name.ends_with(&suffix.to_lowercase()))
                    .map(str::len)
                    .max()
                    .map(|length| (length, id))
            })
            .max_by_key(|(length, _)| *length)
            .map(|(_, id)| id)
            .unwrap_or(standard)
            .to_owned()
    }

    pub(super) fn tab_uri(&self, tab: &Tab) -> String {
        tab.document
            .path
            .as_ref()
            .and_then(|path| Url::from_file_path(path).ok())
            .map(|url| url.to_string())
            .unwrap_or_else(|| format!("untitled:Untitled-{}", tab.id))
    }

    fn tab_for_uri(&self, uri: &str) -> Option<usize> {
        let file = Url::parse(uri).ok().and_then(|url| url.to_file_path().ok());
        self.tabs.iter().position(|tab| {
            if let Some(file) = &file {
                tab.document.path.as_ref() == Some(file)
            } else {
                self.tab_uri(tab) == uri
            }
        })
    }

    pub(super) fn document_payload(&self, id: u64, saved: bool) -> Option<Value> {
        let tab = self.tabs.get(self.tab_index(id)?)?;
        let document = &tab.document;
        if document.text.len_bytes() > MAX_SYNC_BYTES {
            return None;
        }
        Some(json!({
            "uri": self.tab_uri(tab), "languageId": self.language(tab), "version": document.version,
            "text": document.text.to_string(), "dirty": document.dirty(), "active": id == self.active,
            "selections": selections(document), "saved": saved, "reason": document.undo_reason,
        }))
    }

    pub(super) fn queue_sync(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.host.is_none() && self.servers.is_empty() {
            return;
        }
        let worker = cx.background_executor().clone();
        self.extension_sync_task = Some(cx.spawn_in(window, async move |entity, cx| {
            worker.timer(Duration::from_millis(65)).await;
            let _ = entity.update_in(cx, |this, _, _| this.sync_active(false));
        }));
    }

    pub(super) fn sync_active(&mut self, saved: bool) {
        self.sync_document(self.active, saved);
    }

    pub(super) fn sync_host_document(&mut self, id: u64, saved: bool) {
        if self.host.is_none() {
            return;
        }
        let Some(tab) = self.tab_index(id).map(|index| &self.tabs[index]) else {
            return;
        };
        let document = &tab.document;
        if document.text.len_bytes() > MAX_SYNC_BYTES {
            return;
        }
        let uri = self.tab_uri(tab);
        let version = document.version;
        let active = id == self.active;
        let previous = self.host_versions.get(&uri).copied();
        if previous == Some(version) && !saved {
            self.host_send("document.cursor", json!({"uri": uri, "version": version, "active": active, "selections": selections(document)}));
            return;
        }
        let mut attempted_delta = false;
        let mut sent = false;
        if let Some(change) = &document.change
            && previous == Some(change.previous)
            && version != change.previous
        {
            attempted_delta = true;
            sent = self.host_send("document.delta", json!({
                "uri": uri, "version": version, "previous": change.previous, "active": active,
                "selections": selections(document), "selectionsBefore": change.selections_before,
                    "contentChanges": change.edits, "dirty": document.dirty(), "saved": saved
            }));
        }
        if !sent
            && !attempted_delta
            && let Some(payload) = self.document_payload(id, saved)
        {
            sent = self.host_send("document.sync", payload);
        }
        if sent {
            self.host_versions.insert(uri, version);
        }
    }

    pub(super) fn sync_document(&mut self, id: u64, saved: bool) {
        self.sync_host_document(id, saved);
        let Some(tab) = self.tab_index(id).map(|index| &self.tabs[index]) else {
            return;
        };
        if tab.document.text.len_bytes() > MAX_SYNC_BYTES {
            return;
        }
        let uri = self.tab_uri(tab);
        let version = tab.document.version;
        let language = self.language(tab);
        if self.servers.get(&language).is_some_and(|server| {
            server.initialized
                && (server
                    .document_versions
                    .get(&uri)
                    .map(|(version, _)| *version)
                    != Some(version)
                    || saved)
        }) {
            let rope = tab.document.text.clone();
            let text = rope.to_string();
            let server = self.servers.get_mut(&language).unwrap();
            let previous = server.document_versions.get(&uri);
            let send = match previous {
                None => server.client.lsp_notify("textDocument/didOpen",
                    json!({"textDocument": {"uri": uri, "version": version, "languageId": language, "text": text}})),
                Some((old_version, old_text)) if *old_version != version && server.sync_kind != 0 => {
                    let change = if server.sync_kind == 2 {
                        let last = old_text.len_lines() - 1;
                        let character = old_text.len_utf16_cu() - old_text.char_to_utf16_cu(old_text.line_to_char(last));
                        json!({"range": {"start":{"line":0,"character":0}, "end":{"line":last,"character":character}}, "text": text})
                    } else { json!({"text": text}) };
                    server.client.lsp_notify("textDocument/didChange",
                        json!({"textDocument": {"uri": uri, "version": version}, "contentChanges": [change]}))
                }
                _ => Ok(()),
            };
            if send.is_ok() {
                server
                    .document_versions
                    .insert(uri.clone(), (version, rope));
            }
            if saved {
                let _ = server.client.lsp_notify(
                    "textDocument/didSave",
                    json!({"textDocument": {"uri": uri}, "text": text}),
                );
            }
        }
    }

    pub(super) fn load_contributions(&mut self) {
        self.ext_commands.clear();
        self.extension_views.clear();
        self.current_view = None;
        for item in self.installed.iter().filter(|item| item.enabled) {
            if let Some(commands) = item.manifest.contributes["commands"].as_array() {
                for command in commands {
                    if let Some(id) = command["command"].as_str() {
                        let title = command["title"]
                            .as_str()
                            .or_else(|| command["title"]["value"].as_str())
                            .unwrap_or(id);
                        self.ext_commands.insert(id.to_owned(), title.to_owned());
                    }
                }
            }
            if let Some(groups) = item.manifest.contributes["views"].as_object() {
                for view in groups.values().filter_map(Value::as_array).flatten() {
                    if let Some(id) = view["id"].as_str() {
                        self.extension_views.push(ExtensionView {
                            id: id.to_owned(),
                            owner: Some(item.manifest.id()),
                            condition: view["when"].as_str().unwrap_or_default().to_owned(),
                            webview: view["type"] == "webview",
                            key: None,
                            title: view["name"].as_str().unwrap_or(id).to_owned(),
                            message: String::new(),
                            rows: Vec::new(),
                        });
                    }
                }
            }
        }
    }

    pub(super) fn open_extensions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.side = Side::Extensions;
        if self.catalog.generation == 0 {
            self.load_catalog(Some(String::new()), window, cx);
        }
        cx.notify();
    }

    pub(super) fn load_catalog(
        &mut self,
        new_query: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(query) = new_query {
            self.catalog.query = query;
            self.catalog.entries.clear();
            self.catalog.next_offset = Some(0);
            self.catalog
                .scroll
                .set_offset(gpui::point(gpui::px(0.), gpui::px(0.)));
        } else if self.catalog.loading {
            return;
        }
        let Some(offset) = self.catalog.next_offset else {
            return;
        };
        self.catalog.loading = true;
        self.catalog.failed = false;
        self.catalog.generation += 1;
        let generation = self.catalog.generation;
        let query = self.catalog.query.clone();
        let worker = cx
            .background_executor()
            .spawn(async move { search_catalog(&query, offset) });
        cx.spawn_in(window, async move |entity, cx| {
            let result = worker.await;
            let _ = entity.update_in(cx, |this, _, cx| {
                let catalog = &mut this.catalog;
                if catalog.generation != generation {
                    return;
                }
                catalog.loading = false;
                match result {
                    Ok(page) => {
                        catalog.next_offset = page.next_offset(offset);
                        catalog.entries.extend(page.extensions);
                    }
                    Err(_) => catalog.failed = true,
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn manage_extension(
        &mut self,
        op: ExtensionOperation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.extension_busy {
            return;
        }
        self.extension_busy = true;
        self.status = "Updating extensions…".to_owned();
        let store = self.store.clone();
        let worker = cx.background_executor().spawn(async move {
            let result = match op {
                ExtensionOperation::Vsix(path) => store
                    .install_vsix(&path)
                    .map(|item| format!("Installed {}@{}", item.id(), item.version)),
                ExtensionOperation::Registry(target) => {
                    let (id, version) = target
                        .split_once('@')
                        .map(|(id, version)| (id, Some(version)))
                        .unwrap_or((&target, None));
                    store
                        .install(id, version)
                        .map(|item| format!("Installed {}@{}", item.id(), item.version))
                }
                ExtensionOperation::Toggle(id, enabled) => store
                    .set_enabled(&id, enabled)
                    .map(|_| format!("{} {id}", if enabled { "Enabled" } else { "Disabled" })),
                ExtensionOperation::Remove(id) => {
                    store.remove(&id).map(|_| format!("Removed {id}"))
                }
            };
            (result, store.list())
        });
        cx.spawn_in(window, async move |entity, cx| {
            let (result, installed) = worker.await;
            let _ = entity.update_in(cx, |this, window, cx| {
                this.extension_busy = false;
                this.installed = installed;
                this.host_restarts = 0;
                this.start_host(window, cx);
                this.status = result.unwrap_or_else(|error| format!("Extension: {error:#}"));
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn start_host(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.host.take();
        self.webviews.clear();
        #[cfg(feature = "webviews")]
        {
            self.docked_task = None;
            self.docked_webviews.clear();
        }
        self.host_generation += 1;
        self.host_versions.clear();
        self.host_metrics = None;
        self.ext_requests.clear();
        for tab in &mut self.tabs {
            tab.textmate.clear();
        }
        self.ext_status.clear();
        self.context_keys.clear();
        self.diagnostics.retain(|name, _| name.starts_with("lsp:"));
        self.load_contributions();
        self.load_snippets(window, cx);
        self.prompt_keys.clear();
        if self.prompt.as_ref().is_some_and(|prompt| {
            matches!(
                prompt.mode,
                PromptMode::ExtInput { .. } | PromptMode::ExtPick { .. }
            )
        }) {
            self.prompt = None;
        }
        self.suspended_prompts.retain(|prompt| {
            !matches!(
                prompt.mode,
                PromptMode::ExtInput { .. } | PromptMode::ExtPick { .. }
            )
        });
        if !self.installed.iter().any(|item| {
            item.enabled
                && (item.manifest.main.is_some()
                    || item.manifest.contributes["grammars"].is_array())
        }) {
            return;
        }
        let generation = self.host_generation;
        let (events, inbox) = async_channel::bounded(128);
        let folder = self.folder.clone();
        let store = self.store.clone();
        let spawn = cx
            .background_executor()
            .spawn(async move { Host::start(&store, folder.as_deref(), events) });
        cx.spawn_in(window, async move |entity, cx| {
            let result = spawn.await;
            let started = entity
                .update_in(cx, move |this, _, cx| {
                    if generation != this.host_generation {
                        return false;
                    }
                    match result {
                        Ok(host) => {
                            this.host = Some(host);
                            true
                        }
                        Err(error) => {
                            this.status = format!("Extension host: {error:#}");
                            cx.notify();
                            false
                        }
                    }
                })
                .unwrap_or(false);
            if !started {
                return;
            }
            while let Ok(event) = inbox.recv().await {
                let keep = entity
                    .update_in(cx, |this, window, cx| {
                        if this.host_generation != generation {
                            return false;
                        }
                        match event {
                            HostEvent::Message(message) => this.host_event(message, window, cx),
                            HostEvent::Exit => {
                                this.host.take();
                                this.host_metrics = None;
                                this.status = "Extension host exited".to_owned();
                                if this.host_restarts < 2 {
                                    this.host_restarts += 1;
                                    let worker = cx.background_executor().clone();
                                    cx.spawn_in(window, async move |entity, cx| {
                                        worker.timer(Duration::from_millis(500)).await;
                                        let _ = entity.update_in(cx, |this, window, cx| {
                                            if this.host_generation == generation
                                                && this.host.is_none()
                                            {
                                                this.start_host(window, cx);
                                            }
                                        });
                                    })
                                    .detach();
                                }
                                cx.notify();
                                return false;
                            }
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn host_send(&self, method: &str, params: Value) -> bool {
        self.host.as_ref().is_some_and(|host| {
            if let Err(error) = host.send(method, params) {
                eprintln!("Extension host {method}: {error}");
                false
            } else {
                true
            }
        })
    }

    pub(super) fn host_response(&self, id: &Value, value: Value, error: Option<String>) {
        if let Some(host) = &self.host
            && let Err(error) = host.respond(id, value, error)
        {
            eprintln!("Extension host response: {error}");
        }
    }

    fn host_request(&mut self, method: &str, mut params: Value, request: ExtensionRequest) -> bool {
        self.request_sequence += 1;
        let id = self.request_sequence;
        params["request"] = json!(id);
        if !self.host_send(method, params) {
            return false;
        }
        self.ext_requests.insert(id, request);
        true
    }

    pub(super) fn execute_extension(&mut self, id: String, args: Vec<Value>) {
        self.sync_active(false);
        if !self.host_request(
            "command.execute",
            json!({"id": id, "args": args}),
            ExtensionRequest::Command,
        ) {
            self.status = "Extension host is unavailable".to_owned();
        }
    }

    pub(super) fn update_extension_window_state(&self, window: &Window) {
        self.host_send(
            "window.state",
            json!({"focused": window.is_window_active()}),
        );
    }

    fn host_event(&mut self, event: Value, window: &mut Window, cx: &mut Context<Self>) {
        let p = &event["params"];
        let key = p["key"].as_str().unwrap_or_default();
        let method = event["method"].as_str().unwrap_or_default();
        match method {
            "ready" => {
                self.update_extension_window_state(window);
                let ids: Vec<_> = self.tabs.iter().map(|tab| tab.id).collect();
                for id in ids {
                    self.sync_document(id, false);
                }
            }
            "document.resync" => {
                if let Some(uri) = p["uri"].as_str() {
                    self.host_versions.remove(uri);
                    if let Some(index) = self.tab_for_uri(uri) {
                        self.sync_host_document(self.tabs[index].id, false);
                    }
                }
            }
            "command.register" => {
                if let Some(id) = p["id"].as_str() {
                    self.ext_commands
                        .entry(id.to_owned())
                        .or_insert_with(|| id.to_owned());
                }
            }
            "command.remove" => {
                if let Some(id) = p["id"].as_str() {
                    self.ext_commands.remove(id);
                }
            }
            "result" => {
                let Some(id) = p["request"].as_u64() else {
                    return;
                };
                let Some(request) = self.ext_requests.remove(&id) else {
                    return;
                };
                if let Some(error) = p["error"].as_str() {
                    self.status = error.to_owned();
                } else {
                    match request {
                        ExtensionRequest::Command => {}
                        ExtensionRequest::Language(request) => {
                            self.language_result(request, p["result"].clone(), window, cx)
                        }
                        ExtensionRequest::Tree { key, parent } => {
                            self.apply_tree(&key, parent, &p["result"])
                        }
                    }
                }
            }
            "notice" | "host.error" | "extension.error" => {
                self.status =
                    if let Some(id) = p["id"].as_str().filter(|_| method == "extension.error") {
                        let name = self
                            .installed
                            .iter()
                            .find(|item| item.manifest.id() == id)
                            .and_then(|item| item.manifest.display_name.as_deref())
                            .unwrap_or(id);
                        format!("Couldn’t start the {name} extension")
                    } else {
                        p["message"].as_str().unwrap_or_default().to_owned()
                    };
                if let Some(stack) = p["stack"].as_str() {
                    self.output
                        .entry("Extension Host".to_owned())
                        .or_default()
                        .push_str(&format!("{stack}\n"));
                }
            }
            "host.metrics" => self.host_metrics = p["rss"].as_u64().zip(p["cpu"].as_f64()),
            "editor.open" => {
                let path = p["uri"]
                    .as_str()
                    .and_then(|value| Url::parse(value).ok())
                    .and_then(|url| url.to_file_path().ok());
                if let Some(path) = path {
                    self.open_file(path, None, Some(event["id"].clone()), window, cx);
                } else {
                    self.host_response(
                        &event["id"],
                        Value::Null,
                        Some("Expected a file URI".to_owned()),
                    );
                }
            }
            "editor.apply" => {
                let result = self.apply_extension_edits(p, window, cx);
                if let Err(error) = &result {
                    self.status = error.to_string();
                }
                self.host_response(&event["id"], json!(result.is_ok()), None);
            }
            "editor.selections" | "editor.reveal" => {
                if let Some(index) = p["uri"].as_str().and_then(|uri| self.tab_for_uri(uri)) {
                    let tab = &mut self.tabs[index];
                    if let Some(items) = p["selections"].as_array() {
                        let new: Vec<_> = items
                            .iter()
                            .filter_map(|item| {
                                Some(Selection {
                                    anchor: read_position(&tab.document, &item["anchor"])?,
                                    head: read_position(&tab.document, &item["active"])?,
                                })
                            })
                            .collect();
                        if !new.is_empty() {
                            tab.document.selections = new;
                        }
                    } else if let Some(at) = read_position(&tab.document, &p["range"]["start"]) {
                        // Reveal the requested line while preserving the selection.
                        tab.scroll = gpui::px(self.settings.font_size + 9.)
                            * tab.visible_index(tab.document.text.char_to_line(at)) as f32;
                    }
                }
            }
            "clipboard.read" => self.host_response(
                &event["id"],
                json!(
                    cx.read_from_clipboard()
                        .and_then(|item| item.text())
                        .unwrap_or_default()
                ),
                None,
            ),
            "clipboard.write" => {
                let text = p["text"].as_str().unwrap_or_default();
                cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
                self.host_response(&event["id"], Value::Null, None);
            }
            "external.open" => {
                let url = p["url"]
                    .as_str()
                    .and_then(|value| Url::parse(value).ok())
                    .filter(|url| matches!(url.scheme(), "http" | "https") && url.host().is_some());
                if let Some(url) = &url {
                    cx.open_url(url.as_str());
                }
                self.host_response(&event["id"], json!(url.is_some()), None);
            }
            "command.builtin" => {
                let id = p["id"].as_str().unwrap_or_default();
                let alias = match id {
                    "workbench.action.files.save" => Some("save"),
                    "workbench.action.files.newUntitledFile" => Some("new"),
                    "editor.action.selectAll" | "selectAll" => Some("select_all"),
                    "undo" => Some("undo"),
                    "redo" => Some("redo"),
                    _ => None,
                };
                if id == "setContext" {
                    if let (Some(key), Some(value)) = (p["args"][0].as_str(), p["args"].get(1)) {
                        self.context_keys.insert(key.to_owned(), value.clone());
                        self.host_response(&event["id"], Value::Null, None);
                    } else {
                        self.host_response(
                            &event["id"],
                            Value::Null,
                            Some("Context key required".to_owned()),
                        );
                    }
                } else if let Some(action) = alias {
                    self.execute(CommandAction::Builtin(action), window, cx);
                    self.host_response(&event["id"], Value::Null, None);
                } else {
                    self.host_response(
                        &event["id"],
                        Value::Null,
                        Some(format!("Unsupported built-in command: {id}")),
                    );
                }
            }
            "prompt.input" => {
                let id = event["id"].clone();
                if !key.is_empty() {
                    self.prompt_keys.insert(key.to_owned(), id.clone());
                }
                let title = p["title"]
                    .as_str()
                    .or_else(|| p["prompt"].as_str())
                    .or_else(|| p["placeHolder"].as_str())
                    .unwrap_or("Extension");
                let value = p["value"].as_str().unwrap_or_default();
                let mode = if p["kind"] == "pick" {
                    PromptMode::ExtPick {
                        id,
                        items: p["items"].as_array().cloned().unwrap_or_default(),
                        many: p["canPickMany"] == true,
                    }
                } else {
                    PromptMode::ExtInput {
                        id,
                        password: p["password"] == true,
                    }
                };
                self.prompt(mode, title, value, window, cx);
                if p["disabled"] == true {
                    self.update_extension_prompt(&event["id"], p);
                }
            }
            "prompt.update" => {
                if let Some(id) = self.prompt_keys.get(key).cloned() {
                    self.update_extension_prompt(&id, p);
                }
            }
            "prompt.cancel" => {
                if let Some(id) = self.prompt_keys.remove(key) {
                    self.cancel_extension_prompt(&id, window, cx);
                }
            }
            "status.set" => {
                if p["value"].is_null() {
                    self.ext_status.remove(key);
                } else {
                    self.ext_status.insert(key.to_owned(), p["value"].clone());
                }
            }
            "syntax.tokens" => {
                if let Some(index) = p["uri"].as_str().and_then(|uri| self.tab_for_uri(uri)) {
                    let tab = &mut self.tabs[index];
                    if p["version"].as_u64() == Some(tab.document.version) {
                        tab.textmate =
                            serde_json::from_value(p["rows"].clone()).unwrap_or_default();
                    }
                }
            }
            "diagnostics.set" => {
                let entries: Vec<_> = p["entries"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .flat_map(|entry| {
                        let uri = entry[0].as_str().unwrap_or_default();
                        entry[1]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .map(move |diagnostic| (uri.to_owned(), diagnostic.clone()))
                    })
                    .collect();
                if entries.is_empty() {
                    self.diagnostics.remove(key);
                } else {
                    self.diagnostics.insert(key.to_owned(), entries);
                }
            }
            "tree.register" => {
                let id = p["id"].as_str().unwrap_or_default();
                if let Some(view) = self.extension_views.iter_mut().find(|view| view.id == id) {
                    view.key = Some(key.to_owned());
                } else {
                    self.extension_views.push(ExtensionView {
                        id: id.to_owned(),
                        owner: None,
                        condition: String::new(),
                        webview: false,
                        key: Some(key.to_owned()),
                        title: id.to_owned(),
                        message: String::new(),
                        rows: Vec::new(),
                    });
                }
                if self.current_view.as_deref() == Some(id) {
                    self.host_send(
                        "tree.interact",
                        json!({"key": key, "action": "visible", "visible": true}),
                    );
                    self.tree_request(key.to_owned(), None);
                }
            }
            "tree.refresh" => {
                if self.extension_views.iter().any(|view| {
                    view.key.as_deref() == Some(key)
                        && self.current_view.as_deref() == Some(view.id.as_str())
                }) {
                    self.tree_request(key.to_owned(), None);
                }
            }
            "tree.title" | "tree.message" => {
                if let Some(view) = self
                    .extension_views
                    .iter_mut()
                    .find(|view| view.key.as_deref() == Some(key))
                {
                    let value = p["value"].as_str().unwrap_or_default().to_owned();
                    if event["method"] == "tree.title" {
                        view.title = value;
                    } else {
                        view.message = value;
                    }
                }
            }
            "tree.remove" => {
                if let Some(view) = self
                    .extension_views
                    .iter_mut()
                    .find(|view| view.key.as_deref() == Some(key))
                {
                    view.key = None;
                    view.rows.clear();
                }
            }
            "view.show" => {
                if let Some(id) = p["id"].as_str()
                    && self.current_view.as_deref() != Some(id)
                {
                    self.show_extension_view(id.to_owned(), cx);
                }
            }
            "view.title" | "view.unavailable" => {
                if let Some(view) = self
                    .extension_views
                    .iter_mut()
                    .find(|view| p["id"].as_str() == Some(view.id.as_str()))
                {
                    if method == "view.title" {
                        if let Some(title) = p["title"].as_str() {
                            view.title = title.to_owned();
                        }
                    } else {
                        view.message = "Couldn’t open this extension panel.".to_owned();
                    }
                }
            }
            "webview.open" => {
                if let Some(id) = p["viewId"].as_str() {
                    let mut config = p.clone();
                    config["light"] = json!(self.light);
                    self.open_docked_webview(id, key, config, event["id"].clone(), window, cx);
                } else {
                    self.open_webview(key.to_owned(), p.clone(), event["id"].clone(), window, cx);
                }
            }
            "webview.update" => {
                if let Some(panel) = self.webviews.get_mut(key) {
                    panel.send(p.clone());
                }
                #[cfg(feature = "webviews")]
                if p["method"] == "dispose" {
                    self.docked_webviews.remove(key);
                    for view in &mut self.extension_views {
                        if view.key.as_deref() == Some(key) {
                            view.key = None;
                        }
                    }
                } else if let Some(panel) = self.docked_webviews.get_mut(key) {
                    panel.update(p);
                }
            }
            "webview.message" => {
                let sent = self.webviews.get_mut(key).is_some_and(|panel| {
                    panel.send(json!({"method": "message", "message": p["message"]}))
                });
                #[cfg(feature = "webviews")]
                let sent = sent
                    || self
                        .docked_webviews
                        .get_mut(key)
                        .is_some_and(|panel| panel.send(p["message"].clone()));
                self.host_response(&event["id"], json!(sent), None);
            }
            "output.append" => {
                let name = p["name"].as_str().unwrap_or("Extension Host");
                let output = self.output.entry(name.to_owned()).or_default();
                output.push_str(p["text"].as_str().unwrap_or_default());
                if output.len() > 512_000 {
                    output.drain(..output.ceil_char_boundary(output.len() - 384_000));
                }
            }
            "output.clear" | "output.remove" => {
                self.output.remove(p["name"].as_str().unwrap_or_default());
            }
            "output.show" => {
                self.output_name = p["name"].as_str().unwrap_or_default().to_owned();
                self.panel = Some(Panel::Output);
            }
            "output.hide" => {
                if matches!(self.panel, Some(Panel::Output)) {
                    self.panel = None;
                }
            }
            _ => {}
        }
        cx.notify();
    }

    fn apply_extension_edits(
        &mut self,
        p: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let changes = p["changes"]
            .as_array()
            .ok_or_else(|| anyhow!("Invalid workspace edits"))?;
        let mut seen = std::collections::HashSet::new();
        let mut batches = Vec::new();
        for change in changes {
            let index = change["uri"]
                .as_str()
                .and_then(|uri| self.tab_for_uri(uri))
                .ok_or_else(|| anyhow!("Apply edit to open file"))?;
            let doc = &self.tabs[index].document;
            ensure!(seen.insert(index), "Duplicate edit target");
            ensure!(
                change["version"]
                    .as_u64()
                    .is_none_or(|version| version == doc.version),
                "File changed while extension was editing"
            );
            let edits = edit_list(doc, &change["edits"])?;
            batches.push((index, edits));
        }
        for (index, edits) in batches {
            let id = self.tabs[index].id;
            self.tabs[index].document.apply(edits);
            self.tabs[index].folds.clear();
            self.tabs[index].textmate.clear();
            self.schedule_syntax(id, window, cx);
            self.sync_document(id, false);
        }
        self.reveal_caret();
        self.queue_session(window, cx);
        Ok(())
    }

    fn update_extension_prompt(&mut self, id: &Value, params: &Value) {
        let matching = |prompt: &&mut super::Prompt| match &prompt.mode {
            PromptMode::ExtInput { id: current, .. } | PromptMode::ExtPick { id: current, .. } => {
                current == id
            }
            _ => false,
        };
        if let Some(prompt) = self
            .prompt
            .iter_mut()
            .chain(self.suspended_prompts.iter_mut())
            .find(matching)
        {
            if let Some(title) = params["title"]
                .as_str()
                .or_else(|| params["prompt"].as_str())
                .or_else(|| params["placeHolder"].as_str())
            {
                prompt.title = title.to_owned();
            }
            if let Some(value) = params["value"].as_str()
                && value != prompt.value
            {
                prompt.value = value.to_owned();
                prompt.selected = 0;
            }
            prompt.disabled = params["disabled"] == true;
            if let PromptMode::ExtPick { items, many, .. } = &mut prompt.mode {
                if let Some(update) = params["items"].as_array().filter(|update| *update != items) {
                    items.clone_from(update);
                    prompt.selected = 0;
                    prompt.checked.clear();
                }
                *many = params["canPickMany"] == true;
            }
        }
    }

    pub(super) fn cancel_extension_prompt(
        &mut self,
        id: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let same = |prompt: &super::Prompt| match &prompt.mode {
            PromptMode::ExtInput { id: current, .. } | PromptMode::ExtPick { id: current, .. } => {
                current == id
            }
            _ => false,
        };
        if self.prompt.as_ref().is_some_and(same) {
            self.prompt = self.suspended_prompts.pop_front();
            self.focus(window, cx);
        } else {
            self.suspended_prompts.retain(|prompt| !same(prompt));
        }
        self.host_response(id, Value::Null, None);
        cx.notify();
    }

    pub(super) fn close_extension_view(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.current_view.take()
            && let Some(view) = self.extension_views.iter().find(|view| view.id == id)
        {
            if view.webview {
                self.host_send("view.visible", json!({"id": id, "visible": false}));
            } else if let Some(key) = view.key.as_deref() {
                self.host_send(
                    "tree.interact",
                    json!({"key": key, "action": "visible", "visible": false}),
                );
            }
        }
        cx.notify();
    }

    pub(super) fn show_extension_view(&mut self, id: String, cx: &mut Context<Self>) {
        if self.current_view.as_deref() == Some(id.as_str()) {
            return;
        }
        self.close_extension_view(cx);
        let Some(view) = self.extension_views.iter_mut().find(|view| view.id == id) else {
            return;
        };
        self.current_view = Some(id.clone());
        if view.webview {
            view.message.clear();
            if !self.host_send("view.open", json!({"id": id}))
                && let Some(view) = self.extension_views.iter_mut().find(|view| view.id == id)
            {
                view.message = "Couldn’t start this extension.".to_owned();
            }
        } else if let Some(key) = view.key.clone() {
            self.host_send(
                "tree.interact",
                json!({"key": key, "action": "visible", "visible": true}),
            );
            self.tree_request(key, None);
        } else {
            self.host_send("tree.activate", json!({"id": id}));
        }
        cx.notify();
    }

    fn tree_request(&mut self, key: String, parent: Option<String>) {
        self.host_request(
            "tree.list",
            json!({"key": key, "parent": parent}),
            ExtensionRequest::Tree { key, parent },
        );
    }

    pub(super) fn tree_interact(
        &mut self,
        key: String,
        id: String,
        open: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(view) = self
            .extension_views
            .iter_mut()
            .find(|view| view.key.as_deref() == Some(&key))
        else {
            return;
        };
        let Some(index) = view.rows.iter().position(|(_, row)| row["id"] == id) else {
            return;
        };
        let (depth, row) = &view.rows[index];
        let action = if !open || row["state"] == 0 {
            "select"
        } else if view
            .rows
            .get(index + 1)
            .is_some_and(|(next, _)| next > depth)
        {
            let end = view.rows[index + 1..]
                .iter()
                .position(|(next, _)| next <= depth)
                .map(|n| n + index + 1)
                .unwrap_or(view.rows.len());
            view.rows.drain(index + 1..end);
            "collapse"
        } else {
            "expand"
        };
        self.host_send(
            "tree.interact",
            json!({"key": key, "id": id, "action": action}),
        );
        if action == "expand" {
            self.tree_request(key, Some(id));
        }
        cx.notify();
    }

    fn apply_tree(&mut self, key: &str, parent: Option<String>, items: &Value) {
        let Some(view) = self
            .extension_views
            .iter_mut()
            .find(|view| view.key.as_deref() == Some(key))
        else {
            return;
        };
        let items = items.as_array().into_iter().flatten();
        if let Some(parent) = parent {
            if let Some(index) = view.rows.iter().position(|(_, row)| row["id"] == parent) {
                let depth = view.rows[index].0;
                if !view
                    .rows
                    .get(index + 1)
                    .is_some_and(|(next, _)| *next > depth)
                {
                    view.rows.splice(
                        index + 1..index + 1,
                        items.cloned().map(|item| (depth + 1, item)),
                    );
                }
            }
        } else {
            view.rows = items.cloned().map(|item| (0, item)).collect();
        }
    }

    pub(super) fn extension_themes(&self) -> Vec<(String, PathBuf)> {
        let mut themes = Vec::new();
        for item in self.installed.iter().filter(|item| item.enabled) {
            for theme in item.manifest.contributes["themes"]
                .as_array()
                .into_iter()
                .flatten()
            {
                if let (Some(label), Some(path)) = (theme["label"].as_str(), theme["path"].as_str())
                    && let Some(path) = package_path(&item.path, path)
                {
                    themes.push((label.to_owned(), path));
                }
            }
        }
        themes
    }

    pub(super) fn extension_icon_themes(&self) -> Vec<(String, PathBuf)> {
        let mut themes = Vec::new();
        for item in self.installed.iter().filter(|item| item.enabled) {
            for theme in item.manifest.contributes["iconThemes"]
                .as_array()
                .into_iter()
                .flatten()
            {
                if let (Some(label), Some(path)) = (theme["label"].as_str(), theme["path"].as_str())
                    && let Some(path) = package_path(&item.path, path)
                {
                    themes.push((label.to_owned(), path));
                }
            }
        }
        themes
    }

    pub(super) fn apply_theme(&mut self, path: PathBuf, window: &Window, cx: &mut Context<Self>) {
        let light = self
            .installed
            .iter()
            .find_map(|item| {
                item.manifest.contributes["themes"]
                    .as_array()?
                    .iter()
                    .find(|value| {
                        value["path"]
                            .as_str()
                            .and_then(|relative| package_path(&item.path, relative))
                            .as_ref()
                            == Some(&path)
                    })
                    .map(|value| matches!(value["uiTheme"].as_str(), Some("vs" | "hc-light")))
            })
            .unwrap_or(self.light);
        let worker = cx
            .background_executor()
            .spawn(async move { (Theme::from_file(&path, light), path) });
        cx.spawn_in(window, async move |entity, cx| {
            let (result, path) = worker.await;
            let _ = entity.update_in(cx, |this, window, cx| {
                match result {
                    Ok(theme) => {
                        this.light = light;
                        this.theme = Some(theme);
                        this.color_theme_path = Some(path);
                        this.status = "Extension theme applied".to_owned();
                        this.queue_session(window, cx);
                    }
                    Err(error) => this.status = format!("Theme: {error:#}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn apply_icon_theme(
        &mut self,
        path: PathBuf,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(package) = self
            .installed
            .iter()
            .find(|item| item.enabled && path.starts_with(&item.path))
            .map(|item| item.path.clone())
        else {
            return;
        };
        let light = self.light;
        let worker = cx
            .background_executor()
            .spawn(async move { (IconTheme::from_file(&path, &package, light), path) });
        cx.spawn_in(window, async move |entity, cx| {
            let (result, path) = worker.await;
            let _ = entity.update_in(cx, |this, window, cx| {
                match result {
                    Ok(theme) => {
                        this.icon_theme = Some(theme);
                        this.icon_theme_path = Some(path);
                        this.queue_session(window, cx);
                    }
                    Err(error) => this.status = format!("Icon theme: {error:#}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn extension_snippets(&self, query: &str) -> Vec<Choice> {
        let Some(tab) = self.active_tab() else {
            return Vec::new();
        };
        let lang = self.language(tab);
        self.snippets
            .iter()
            .filter(|(language, name, entry)| {
                (language.is_empty() || language == &lang)
                    && (name.to_lowercase().contains(query)
                        || entry["prefix"]
                            .as_str()
                            .is_some_and(|prefix| prefix.to_lowercase().contains(query)))
            })
            .map(|(_, name, entry)| {
                let text = entry["body"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| {
                        entry["body"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join("\n")
                    });
                Choice {
                    label: name.clone(),
                    detail: "Snippet".to_owned(),
                    action: CommandAction::Completion {
                        tab: tab.id,
                        version: tab.document.version,
                        item: json!({"insertText": {"value": text}}),
                    },
                }
            })
            .collect()
    }

    pub(super) fn load_snippets(&mut self, window: &Window, cx: &mut Context<Self>) {
        let installed = self.installed.clone();
        let worker = cx.background_executor().spawn(async move {
            let mut snippets = Vec::new();
            for item in installed.iter().filter(|item| item.enabled) {
                for entry in item.manifest.contributes["snippets"]
                    .as_array()
                    .into_iter()
                    .flatten()
                {
                    let Some(path) = entry["path"]
                        .as_str()
                        .and_then(|path| package_path(&item.path, path))
                    else {
                        continue;
                    };
                    let language = entry["language"].as_str().unwrap_or_default();
                    if let Ok(value) = super::view::read_jsonc(&path)
                        && let Some(values) = value.as_object()
                    {
                        snippets.extend(values.iter().map(|(name, value)| {
                            (language.to_owned(), name.to_owned(), value.clone())
                        }));
                    }
                }
            }
            snippets
        });
        let generation = self.host_generation;
        cx.spawn_in(window, async move |entity, cx| {
            let snippets = worker.await;
            let _ = entity.update_in(cx, |this, _, cx| {
                if this.host_generation == generation {
                    this.snippets = snippets;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn git_update(
        &mut self,
        diff: Option<bool>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(folder) = self.folder.clone() else {
            self.git_text = "Open a folder to see Git status.".to_owned();
            cx.notify();
            return;
        };
        let git_binary = self.settings.git.clone();
        let job = cx.background_executor().spawn(async move {
            match diff {
                Some(cached) => git::diff(&git_binary, &folder, cached),
                None => git::status(&git_binary, &folder),
            }
        });
        cx.spawn_in(window, async move |entity, cx| {
            let result = job.await;
            let _ = entity.update_in(cx, |this, _, cx| {
                let text = result.unwrap_or_else(|error| format!("Git: {error:#}"));
                if let Some(cached) = diff {
                    let name = if cached {
                        "Staged diff"
                    } else {
                        "Working tree diff"
                    };
                    this.output.insert(
                        name.to_owned(),
                        if text.is_empty() {
                            "No changes".to_owned()
                        } else {
                            text
                        },
                    );
                    this.output_name = name.to_owned();
                    this.panel = Some(Panel::Output);
                } else {
                    this.git_text = text;
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn git_stage(&mut self, stage: bool, window: &Window, cx: &mut Context<Self>) {
        let Some(folder) = self.folder.clone() else {
            return;
        };
        let Some(relative) = self
            .active_tab()
            .and_then(|tab| tab.document.path.as_ref())
            .and_then(|path| path.strip_prefix(&folder).ok())
            .and_then(Path::to_str)
            .map(str::to_owned)
        else {
            self.status = "Open a workspace file to stage or unstage it.".to_owned();
            cx.notify();
            return;
        };
        let git_binary = self.settings.git.clone();
        let job = cx.background_executor().spawn(async move {
            if stage {
                git::run(&git_binary, &folder, &["add", "--", &relative])
            } else {
                git::run(&git_binary, &folder, &["reset", "HEAD", "--", &relative])
            }
        });
        cx.spawn_in(window, async move |entity, cx| {
            let result = job.await;
            let _ = entity.update_in(cx, |this, window, cx| {
                this.status = result
                    .map(|_| {
                        if stage {
                            "File staged".to_owned()
                        } else {
                            "File unstaged".to_owned()
                        }
                    })
                    .unwrap_or_else(|error| format!("Git: {error:#}"));
                this.git_update(None, window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn git_commit(&mut self, message: String, window: &Window, cx: &mut Context<Self>) {
        let Some(folder) = self.folder.clone() else {
            self.status = "Open a Git workspace first".to_owned();
            cx.notify();
            return;
        };
        if message.trim().is_empty() {
            self.status = "Enter a commit message".to_owned();
            cx.notify();
            return;
        }
        let git_binary = self.settings.git.clone();
        let job = cx
            .background_executor()
            .spawn(async move { git::run(&git_binary, &folder, &["commit", "-m", &message]) });
        cx.spawn_in(window, async move |entity, cx| {
            let result = job.await;
            let _ = entity.update_in(cx, |this, window, cx| {
                this.status = result
                    .map(|output| output.lines().next().unwrap_or("Commit created").to_owned())
                    .unwrap_or_else(|error| format!("Git: {error:#}"));
                this.git_update(None, window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn open_language_server(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else {
            return;
        };
        let name = self.language(tab);
        if self.servers.contains_key(&name) || self.starting_servers.contains(&name) {
            return;
        }
        let Some(argv) = self.settings.language_servers.get(&name).cloned() else {
            return;
        };
        self.starting_servers.insert(name.clone());
        let (events, inbox) = async_channel::bounded(64);
        let root = self.folder.clone();
        let worker_root = root.clone();
        let worker = cx
            .background_executor()
            .spawn(async move { Client::start(&argv, worker_root.as_deref(), events) });
        cx.spawn_in(window, async move |entity, cx| {
            let result = worker.await;
            let id = entity.update_in(cx, |this, _, cx| {
                this.starting_servers.remove(&name);
                if root != this.folder { return None; }
                match result {
                    Ok(mut client) => {
                        let root_uri = root.as_ref().and_then(|path| Url::from_directory_path(path).ok()).map(|url| url.to_string());
                        let folders = root.as_ref().zip(root_uri.as_ref()).map(|(path, uri)| vec![json!({"uri": uri, "name": path.file_name().unwrap_or_default().to_string_lossy()})]);
                        let start = client.lsp_request("initialize", json!({
                            "processId": std::process::id(), "rootUri": root_uri, "workspaceFolders": folders,
                            "clientInfo": {"name": vela_editor::APP_NAME, "version": env!("CARGO_PKG_VERSION")},
                            "capabilities": {
                                "general": {"positionEncodings": ["utf-16"]},
                                "workspace": {"workspaceFolders": true, "configuration": true},
                                "textDocument": {
                                    "synchronization": {"didSave": true},
                                    "completion": {"completionItem": {"snippetSupport": true}},
                                    "hover": {"contentFormat": ["plaintext", "markdown"]},
                                    "publishDiagnostics": {"relatedInformation": true}
                                }
                            }
                        }));
                        match start {
                            Ok(id) => {
                                this.servers.insert(name.clone(), LanguageServer {
                                    client, initialized: false, document_versions: HashMap::new(), sync_kind: 1, pending: HashMap::new(),
                                });
                                Some(id)
                            }
                            Err(error) => { this.status = format!("Language server: {error:#}"); cx.notify(); None }
                        }
                    }
                    Err(error) => { this.status = format!("Language server: {error:#}"); cx.notify(); None }
                }
            }).ok().flatten();
            let Some(initialize) = id else { return; };
            while let Ok(event) = inbox.recv().await {
                let keep = entity.update_in(cx, |this, window, cx| {
                    if this.folder != root || !this.servers.contains_key(&name) { return false; }
                    match event {
                        Event::Message(value) => this.language_event(&name, initialize, value, window, cx),
                        Event::End(error) => {
                            this.servers.remove(&name);
                            this.status = format!("Language server {name} ended{}", error.map(|err| format!(": {err}")).unwrap_or_default());
                            this.diagnostics.remove(&format!("lsp:{name}"));
                            cx.notify();
                            return false;
                        }
                    }
                    true
                }).unwrap_or(false);
                if !keep { break; }
            }
        }).detach();
    }

    fn language_event(
        &mut self,
        name: &str,
        initialize: u64,
        value: Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(server) = self.servers.get_mut(name) else {
            return;
        };
        if let Some(method) = value["method"].as_str() {
            let params = &value["params"];
            match method {
                "textDocument/publishDiagnostics" => {
                    let uri = params["uri"].as_str().unwrap_or_default().to_owned();
                    let diagnostics = self.diagnostics.entry(format!("lsp:{name}")).or_default();
                    diagnostics.retain(|(key, _)| key != &uri);
                    diagnostics.extend(
                        params["diagnostics"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .map(|item| (uri.clone(), item.clone())),
                    );
                }
                "window/showMessage" => {
                    self.status = params["message"].as_str().unwrap_or_default().to_owned()
                }
                _ if !value["id"].is_null() => {
                    let response = match method {
                        "workspace/configuration" => json!(vec![Value::Null; params["items"].as_array().map_or(0, Vec::len)]),
                        "workspace/workspaceFolders" => self.folder.as_ref().and_then(|path| Url::from_directory_path(path).ok().map(|uri| {
                            json!([{"uri": uri.as_str(), "name": path.file_name().unwrap_or_default().to_string_lossy()}])
                        })).unwrap_or(Value::Null),
                        _ => Value::Null,
                    };
                    let _ = server
                        .client
                        .transmit(json!({"jsonrpc": "2.0", "id": value["id"], "result": response}));
                }
                _ => {}
            }
        } else if let Some(id) = value["id"].as_u64() {
            if id == initialize {
                if value["error"].is_null() {
                    server.initialized = true;
                    let sync = &value["result"]["capabilities"]["textDocumentSync"];
                    server.sync_kind = sync
                        .as_u64()
                        .or_else(|| sync["change"].as_u64())
                        .unwrap_or(0);
                    let _ = server.client.lsp_notify("initialized", json!({}));
                    self.sync_active(false);
                } else {
                    self.status =
                        format!("Language server initialization failed: {}", value["error"]);
                }
            } else if let Some(request) = server.pending.remove(&id) {
                if !value["error"].is_null() {
                    self.status = value["error"]["message"]
                        .as_str()
                        .unwrap_or("Language server request failed")
                        .to_owned();
                } else {
                    self.language_result(request, value["result"].clone(), window, cx);
                }
            }
        }
        cx.notify();
    }

    pub(super) fn dismiss_completion(&mut self) {
        self.completion = None;
        self.completion_task = None;
        self.completion_request = self.completion_request.wrapping_add(1);
    }

    pub(super) fn schedule_completion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else {
            return;
        };
        if tab.document.selections.len() != 1 || !tab.document.primary().range().is_empty() {
            return;
        }
        let (id, version, caret) = (tab.id, tab.document.version, tab.document.primary().head);
        let background = cx.background_executor().clone();
        self.completion_task = Some(cx.spawn_in(window, async move |entity, cx| {
            background.timer(Duration::from_millis(95)).await;
            let _ = entity.update_in(cx, |this, window, cx| {
                if this.focus.is_focused(window)
                    && this.prompt.is_none()
                    && this.active_tab().is_some_and(|tab| {
                        tab.id == id
                            && tab.document.version == version
                            && tab.document.primary().head == caret
                    })
                {
                    this.request_language("completion", window, cx);
                }
            });
        }));
    }

    pub(super) fn accept_completion(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let choice = self.completion.take().and_then(|menu| {
            self.active_tab().filter(|tab| {
                tab.id == menu.tab
                    && tab.document.version == menu.version
                    && tab.document.primary().head == menu.caret
            })?;
            menu.items.into_iter().nth(index)
        });
        self.dismiss_completion();
        if let Some(choice) = choice {
            self.execute(choice.action, window, cx);
        }
    }

    pub(super) fn request_language(
        &mut self,
        kind: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sync_active(false);
        if kind == "completion" {
            self.completion_request = self.completion_request.wrapping_add(1);
        }
        let Some(tab) = self.active_tab() else {
            return;
        };
        let request = LanguageRequest {
            tab: tab.id,
            version: tab.document.version,
            kind: kind.to_owned(),
            completion: (kind == "completion").then_some(self.completion_request),
        };
        let uri = self.tab_uri(tab);
        let position = position(&tab.document, tab.document.primary().head);
        let key = self.language(tab);
        if kind == "completion" {
            self.language_result(request.clone(), Value::Null, window, cx);
        }
        if let Some(server) = self
            .servers
            .get_mut(&key)
            .filter(|server| server.initialized && server.document_versions.contains_key(&uri))
        {
            let method = format!(
                "textDocument/{}",
                if kind == "format" { "formatting" } else { kind }
            );
            let params = if kind == "format" {
                json!({"textDocument": {"uri": uri}, "options": {"tabSize": 4, "insertSpaces": true}})
            } else {
                json!({"textDocument": {"uri": uri}, "position": position})
            };
            if let Ok(id) = server.client.lsp_request(&method, params) {
                server.pending.insert(id, request);
            }
        } else if !self.host_request(
            "language.provide",
            json!({"uri": uri, "position": position, "version": request.version, "kind": kind}),
            ExtensionRequest::Language(request),
        ) && kind != "completion"
        {
            self.status = "No language provider is ready for this file".to_owned();
        }
        if kind != "completion" {
            self.focus(window, cx);
        }
        cx.notify();
    }

    fn language_result(
        &mut self,
        request: LanguageRequest,
        result: Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self
            .active_tab()
            .filter(|tab| tab.id == request.tab && tab.document.version == request.version)
        else {
            return;
        };
        let mut items =
            if let Some(items) = result.as_array().or_else(|| result["items"].as_array()) {
                items.clone()
            } else if result.is_null() {
                Vec::new()
            } else {
                vec![result]
            };
        if items.is_empty() && request.completion.is_none() {
            self.status = "No results from the language provider".to_owned();
            return;
        }
        match request.kind.as_str() {
            "completion" => {
                if request.completion != Some(self.completion_request)
                    || self.prompt.is_some()
                    || !self.focus.is_focused(window)
                {
                    return;
                }
                let caret = tab.document.primary().head;
                let local = vela_editor::editor::completion_words(
                    &tab.document,
                    self.language(tab) == "python",
                );
                let previous = self
                    .completion
                    .as_ref()
                    .and_then(|menu| menu.items.get(menu.selected))
                    .map(|choice| choice.label.clone());
                let mut seen = std::collections::HashSet::new();
                let choices: Vec<_> = items
                    .into_iter()
                    .chain(local.into_iter().map(|label| json!({"label": label})))
                    .filter_map(|item| {
                        let label = item["label"]
                            .as_str()
                            .or_else(|| item["label"]["label"].as_str())?
                            .to_owned();
                        if !seen.insert(label.clone()) {
                            return None;
                        }
                        Some(Choice {
                            label,
                            detail: item["detail"].as_str().unwrap_or_default().to_owned(),
                            action: CommandAction::Completion {
                                tab: request.tab,
                                version: request.version,
                                item,
                            },
                        })
                    })
                    .take(8)
                    .collect();
                self.completion = (!choices.is_empty()).then(|| CompletionList {
                    tab: request.tab,
                    version: request.version,
                    caret,
                    selected: previous
                        .and_then(|label| choices.iter().position(|choice| choice.label == label))
                        .unwrap_or(0),
                    items: choices,
                });
                cx.notify();
            }
            "hover" => {
                let text = items
                    .iter()
                    .flat_map(|item| {
                        let content = &item["contents"];
                        if let Some(parts) = content.as_array() {
                            parts.iter().map(markdown).collect::<Vec<_>>()
                        } else {
                            vec![markdown(content)]
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\n\n");
                self.output_name = "Hover".to_owned();
                self.output.insert(self.output_name.clone(), text);
                self.panel = Some(Panel::Output);
            }
            "definition" => {
                if items.len() == 1 {
                    self.go_to_location(&items.remove(0), window, cx);
                } else {
                    let choices = items
                        .into_iter()
                        .filter_map(|item| {
                            let uri = item["uri"]
                                .as_str()
                                .or_else(|| item["targetUri"].as_str())?;
                            let label = uri.rsplit('/').next().unwrap_or(uri).to_owned();
                            Some(Choice {
                                label,
                                detail: uri.to_owned(),
                                action: CommandAction::Location(item),
                            })
                        })
                        .collect();
                    self.prompt(PromptMode::Results(choices), "Definitions", "", window, cx);
                }
            }
            "format" => match edit_list(&tab.document, &json!(items)) {
                Ok(edits) => {
                    if let Some(tab) = self.active_mut() {
                        tab.document.apply(edits);
                    }
                    self.changed(window, cx);
                }
                Err(error) => self.status = format!("Formatting: {error:#}"),
            },
            _ => {}
        }
    }

    pub(super) fn go_to_location(
        &mut self,
        value: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let uri = value["uri"]
            .as_str()
            .or_else(|| value["targetUri"].as_str());
        let location = value
            .pointer("/targetSelectionRange/start")
            .or_else(|| value.pointer("/range/start"))
            .and_then(read_coordinates);
        if let Some(path) = uri.and_then(|uri| Url::parse(uri).ok()?.to_file_path().ok()) {
            self.open_file(path, location, None, window, cx);
        }
    }

    pub(super) fn apply_completion(
        &mut self,
        id: u64,
        version: u64,
        item: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self
            .active_mut()
            .filter(|tab| tab.id == id && tab.document.version == version)
        else {
            return;
        };
        let doc = &mut tab.document;
        let edit = &item["textEdit"];
        let insert = edit["newText"]
            .as_str()
            .or_else(|| item["insertText"].as_str())
            .or_else(|| item["insertText"]["value"].as_str())
            .or_else(|| item["label"].as_str())
            .or_else(|| item["label"]["label"].as_str())
            .unwrap_or_default();
        let is_snippet = item["insertTextFormat"] == 2 || item["insertText"].is_object();
        let text = if is_snippet {
            render_snippet(insert)
        } else {
            insert.to_owned()
        };
        let range = [
            edit.get("range"),
            edit.get("replace"),
            item.get("range"),
            item.pointer("/range/replacing"),
        ]
        .into_iter()
        .flatten()
        .find_map(|value| edit_range(doc, value))
        .unwrap_or_else(|| {
            let mut range = doc.primary().range();
            if range.is_empty() && !is_snippet {
                while range.start > 0
                    && (doc.text.char(range.start - 1).is_alphanumeric()
                        || doc.text.char(range.start - 1) == '_')
                {
                    range.start -= 1;
                }
            }
            range
        });
        let mut edits = edit_list(doc, &item["additionalTextEdits"]).unwrap_or_default();
        edits.push((range, text));
        doc.apply(edits);
        self.changed(window, cx);
    }
}

fn markdown(value: &Value) -> String {
    value
        .as_str()
        .or_else(|| value["value"].as_str())
        .unwrap_or_default()
        .to_owned()
}

fn selections(doc: &Document) -> Vec<Value> {
    doc.selections.iter().map(|selection| json!({"anchor": position(doc, selection.anchor), "active": position(doc, selection.head)})).collect()
}
fn position(doc: &Document, at: usize) -> Value {
    let (line, character) = doc.position(at);
    json!({"line": line, "character": character})
}
fn read_coordinates(value: &Value) -> Option<(usize, usize)> {
    Some((
        value["line"].as_u64()? as usize,
        value["character"].as_u64()? as usize,
    ))
}
fn read_position(doc: &Document, value: &Value) -> Option<usize> {
    let (line, character) = read_coordinates(value)?;
    Some(doc.offset(line, character))
}
fn edit_range(doc: &Document, value: &Value) -> Option<std::ops::Range<usize>> {
    let start = read_position(doc, &value["start"])?;
    let end = read_position(doc, &value["end"])?;
    (end >= start).then_some(start..end)
}
fn edit_list(doc: &Document, value: &Value) -> Result<Vec<(std::ops::Range<usize>, String)>> {
    let mut edits = Vec::new();
    for edit in value.as_array().into_iter().flatten() {
        if let Some(eol) = edit["newEol"].as_u64() {
            let raw = doc.text.to_string();
            let lf = raw.replace("\r\n", "\n");
            edits.push((
                0..doc.text.len_chars(),
                if eol == 2 {
                    lf.replace('\n', "\r\n")
                } else {
                    lf
                },
            ));
        } else {
            let range =
                edit_range(doc, &edit["range"]).ok_or_else(|| anyhow!("Invalid edit range"))?;
            let text = edit["newText"]
                .as_str()
                .ok_or_else(|| anyhow!("Missing replacement text"))?
                .to_owned();
            edits.push((range, text));
        }
    }
    edits.sort_by_key(|edit| (edit.0.start, edit.0.end));
    ensure!(
        !edits
            .windows(2)
            .any(|edits| edits[0].0.end > edits[1].0.start || edits[0].0.start == edits[1].0.start),
        "Overlapping text edits"
    );
    Ok(edits)
}

fn package_path(root: &Path, value: &str) -> Option<PathBuf> {
    let path = Path::new(value);
    path.components()
        .all(|c| {
            matches!(
                c,
                std::path::Component::Normal(_) | std::path::Component::CurDir
            )
        })
        .then(|| root.join(path))
}

fn render_snippet(value: &str) -> String {
    let regex = regex::Regex::new(r"\\([\\$}])|\$\{\d+:([^}]*)\}|\$\{\d+\}|\$\d+").unwrap();
    regex
        .replace_all(value, |captures: &regex::Captures<'_>| {
            captures
                .get(1)
                .or_else(|| captures.get(2))
                .map(|part| part.as_str())
                .unwrap_or_default()
                .to_owned()
        })
        .into_owned()
}

#[derive(Deserialize)]
struct DebugConfig {
    adapter: Vec<String>,
    #[serde(default = "default_launch")]
    request: String,
    arguments: Value,
}

fn default_launch() -> String {
    "launch".to_owned()
}

pub(super) struct Debugger {
    client: Client,
    config: DebugConfig,
    thread: Option<u64>,
    initial: u64,
    launch: Option<u64>,
    configuration_done: bool,
}

impl Workbench {
    pub(super) fn start_debug(&mut self, path: PathBuf, window: &Window, cx: &mut Context<Self>) {
        let (events, inbox) = async_channel::bounded(64);
        let cwd = self.folder.clone();
        self.debug_generation += 1;
        let generation = self.debug_generation;
        self.debugger.take();
        let task = cx.background_executor().spawn(async move {
            let config: DebugConfig = serde_json::from_reader(std::fs::File::open(&path)?)
                .context("Read debug configuration")?;
            ensure!(
                matches!(config.request.as_str(), "launch" | "attach"),
                "DAP request must be launch or attach"
            );
            let client = Client::start(&config.adapter, cwd.as_deref(), events)?;
            Ok::<_, anyhow::Error>((config, client))
        });
        self.panel = Some(Panel::Debug);
        self.debug_text = "Starting debug adapter…".to_owned();
        cx.spawn_in(window, async move |entity, cx| {
            let result = task.await;
            let started = entity
                .update_in(cx, |this, _, cx| {
                    if this.debug_generation != generation {
                        return false;
                    }
                    let state = result.and_then(|(config, mut client)| {
                        let initial = client.dap_request("initialize", json!({
                        "clientID": "vela", "clientName": vela_editor::APP_NAME, "adapterID": "generic",
                        "linesStartAt1": true, "columnsStartAt1": true, "pathFormat": "path",
                    }))?;
                        Ok(Debugger {
                            client,
                            config,
                            thread: None,
                            initial,
                            launch: None,
                            configuration_done: false,
                        })
                    });
                    match state {
                        Ok(debugger) => {
                            this.debugger = Some(debugger);
                            true
                        }
                        Err(error) => {
                            this.debug_text = format!("Debug adapter: {error:#}");
                            cx.notify();
                            false
                        }
                    }
                })
                .unwrap_or(false);
            if !started {
                return;
            }
            while let Ok(event) = inbox.recv().await {
                let alive = entity
                    .update_in(cx, |this, window, cx| {
                        if this.debug_generation != generation {
                            return false;
                        }
                        match event {
                            Event::Message(event) => {
                                this.debug_event(event, window, cx);
                                true
                            }
                            Event::End(error) => {
                                this.debugger.take();
                                this.debug_text.push_str(&format!(
                                    "\nAdapter exited. {}",
                                    error.unwrap_or_default()
                                ));
                                cx.notify();
                                false
                            }
                        }
                    })
                    .unwrap_or(false);
                if !alive {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    pub(super) fn debug_action(&mut self, command: &str, _: &Window, cx: &mut Context<Self>) {
        let Some(debugger) = self.debugger.as_mut() else {
            self.status = "Start a debug adapter first".to_owned();
            cx.notify();
            return;
        };
        let arguments = if command == "disconnect" {
            json!({"terminateDebuggee": true})
        } else {
            json!({"threadId": debugger.thread.unwrap_or(1)})
        };
        if let Err(error) = debugger.client.dap_request(command, arguments) {
            self.debug_text.push_str(&format!("\n{error:#}"));
        }
        cx.notify();
    }

    pub(super) fn toggle_breakpoint(&mut self, line: usize, cx: &mut Context<Self>) {
        let Some(path) = self.active_tab().and_then(|tab| tab.document.path.clone()) else {
            return;
        };
        let rows = self.breakpoints.entry(path.clone()).or_default();
        if let Some(index) = rows.iter().position(|&row| row == line) {
            rows.remove(index);
        } else {
            rows.push(line);
            rows.sort_unstable();
        }
        if let Some(debugger) = self.debugger.as_mut() {
            set_breakpoints(&mut debugger.client, &path, rows);
        }
        cx.notify();
    }

    fn debug_event(&mut self, event: Value, window: &mut Window, cx: &mut Context<Self>) {
        let Some(debugger) = self.debugger.as_mut() else {
            return;
        };
        match event["type"].as_str() {
            Some("event") => match event["event"].as_str() {
                Some("initialized") => {
                    for (path, lines) in &self.breakpoints {
                        set_breakpoints(&mut debugger.client, path, lines);
                    }
                    if debugger.configuration_done {
                        let _ = debugger.client.dap_request("configurationDone", json!({}));
                    }
                }
                Some("stopped") => {
                    let thread = event["body"]["threadId"].as_u64().unwrap_or(1);
                    debugger.thread = Some(thread);
                    let reason = event["body"]["reason"].as_str().unwrap_or("stopped");
                    self.debug_text
                        .push_str(&format!("\nStopped · {reason} · thread {thread}"));
                    let _ = debugger
                        .client
                        .dap_request("stackTrace", json!({"threadId": thread, "levels": 20}));
                }
                Some("output") => self
                    .debug_text
                    .push_str(event["body"]["output"].as_str().unwrap_or_default()),
                Some("terminated" | "exited") => self.debug_text.push_str("\nDebuggee exited"),
                _ => {}
            },
            Some("response") => {
                let seq = event["request_seq"].as_u64();
                let command = event["command"].as_str().unwrap_or_default();
                if event["success"] != true {
                    self.debug_text.push_str(&format!(
                        "\n{command}: {}",
                        event["message"].as_str().unwrap_or("failed")
                    ));
                } else if seq == Some(debugger.initial) {
                    debugger.configuration_done = event
                        .pointer("/body/supportsConfigurationDoneRequest")
                        == Some(&Value::Bool(true));
                    debugger.launch = debugger
                        .client
                        .dap_request(&debugger.config.request, debugger.config.arguments.clone())
                        .ok();
                    self.debug_text = "Debug session started".to_owned();
                } else if command == "stackTrace" {
                    if let Some(frames) = event["body"]["stackFrames"].as_array() {
                        for frame in frames {
                            self.debug_text.push_str(&format!(
                                "\n{}:{}",
                                frame["name"].as_str().unwrap_or("frame"),
                                frame["line"].as_u64().unwrap_or(0)
                            ));
                        }
                        if let Some(frame) = frames.first() {
                            if let Some(id) = frame["id"].as_u64() {
                                let _ = debugger
                                    .client
                                    .dap_request("scopes", json!({"frameId": id}));
                            }
                            if let Some(path) = frame["source"]["path"].as_str() {
                                let line =
                                    frame["line"].as_u64().unwrap_or(1).saturating_sub(1) as usize;
                                let col = frame["column"].as_u64().unwrap_or(1).saturating_sub(1)
                                    as usize;
                                self.open_file(
                                    PathBuf::from(path),
                                    Some((line, col)),
                                    None,
                                    window,
                                    cx,
                                );
                            }
                        }
                    }
                } else if command == "scopes" {
                    for scope in event["body"]["scopes"].as_array().into_iter().flatten() {
                        if scope["expensive"] != true
                            && let Some(reference) = scope["variablesReference"].as_u64()
                        {
                            let _ = debugger
                                .client
                                .dap_request("variables", json!({"variablesReference": reference}));
                        }
                    }
                } else if command == "variables" {
                    for value in event["body"]["variables"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .take(128)
                    {
                        self.debug_text.push_str(&format!(
                            "\n  {} = {}",
                            value["name"].as_str().unwrap_or("?"),
                            value["value"].as_str().unwrap_or("?")
                        ));
                    }
                } else if command == "disconnect" {
                    self.debugger.take();
                }
            }
            Some("request") => {
                let _ = debugger.client.transmit(json!({"seq": 0, "type": "response", "request_seq": event["seq"], "command": event["command"], "success": false, "message": "Reverse requests are unsupported"}));
            }
            _ => {}
        }
        if self.debug_text.len() > 512_000 {
            self.debug_text.drain(
                ..self
                    .debug_text
                    .ceil_char_boundary(self.debug_text.len() - 384_000),
            );
        }
        cx.notify();
    }
}

fn set_breakpoints(client: &mut Client, path: &Path, lines: &[usize]) {
    let breakpoints: Vec<_> = lines.iter().map(|line| json!({"line": line + 1})).collect();
    let _ = client.dap_request(
        "setBreakpoints",
        json!({"source": {"path": path}, "breakpoints": breakpoints}),
    );
}

pub(super) struct WebviewPanel {
    client: Option<Client>,
    pending: Vec<Value>,
}

impl WebviewPanel {
    fn send(&mut self, message: Value) -> bool {
        if let Some(client) = &self.client {
            client.transmit(message).is_ok()
        } else if self.pending.len() < 128 {
            self.pending.push(message);
            true
        } else {
            false
        }
    }
}

impl Workbench {
    fn open_docked_webview(
        &mut self,
        id: &str,
        key: &str,
        config: Value,
        request: Value,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(feature = "webviews")]
        let result = self.start_docked_webview(id, key, config, window, cx);
        #[cfg(not(feature = "webviews"))]
        let result = {
            let _ = (key, config, window, cx);
            Err(anyhow!("This build can’t open this extension panel."))
        };
        match result {
            Ok(()) => self.host_response(&request, json!(true), None),
            Err(error) => {
                if let Some(view) = self.extension_views.iter_mut().find(|view| view.id == id) {
                    view.message = "Couldn’t open this extension panel.".to_owned();
                }
                self.output
                    .entry("Extensions".to_owned())
                    .or_default()
                    .push_str(&format!("{id}: {error:#}\n"));
                self.host_response(
                    &request,
                    Value::Null,
                    Some("Couldn’t open the extension panel".to_owned()),
                );
            }
        }
    }

    #[cfg(feature = "webviews")]
    fn start_docked_webview(
        &mut self,
        id: &str,
        key: &str,
        config: Value,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        ensure!(
            self.docked_webviews.len() < 16 && !self.docked_webviews.contains_key(key),
            "Too many open panels or duplicate panel"
        );
        let view = self
            .extension_views
            .iter_mut()
            .find(|view| view.id == id && view.webview)
            .ok_or_else(|| anyhow!("Unknown extension panel"))?;
        let (sender, events) = async_channel::bounded(128);
        let panel = super::extension_webview::DockedWebview::new(config, window, sender)?;
        view.key = Some(key.to_owned());
        view.message.clear();
        self.docked_webviews.insert(key.to_owned(), panel);
        if self.docked_task.is_none() {
            let clock = cx.background_executor().clone();
            self.docked_task = Some(cx.spawn_in(window, async move |entity, cx| {
                loop {
                    clock.timer(Duration::from_millis(16)).await;
                    #[cfg(target_os = "linux")]
                    for _ in 0..16 {
                        if !gtk::events_pending() {
                            break;
                        }
                        gtk::main_iteration_do(false);
                    }
                    if entity
                        .update_in(cx, |this, _, cx| {
                            for panel in this.docked_webviews.values_mut() {
                                let previous = panel.status_message();
                                panel.position();
                                if previous != panel.status_message() {
                                    cx.notify();
                                }
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            }));
        }
        let clock = cx.background_executor().clone();
        cx.spawn_in(window, async move |entity, cx| {
            clock.timer(Duration::from_secs(15)).await;
            let _ = entity.update_in(cx, |_, _, cx| cx.notify());
        })
        .detach();
        let key = key.to_owned();
        let generation = self.host_generation;
        cx.spawn_in(window, async move |entity, cx| {
            while let Ok(value) = events.recv().await {
                let active = entity
                    .update_in(cx, |this, _, cx| {
                        if generation != this.host_generation {
                            return false;
                        }
                        let Some(panel) = this.docked_webviews.get_mut(&key) else {
                            return false;
                        };
                        match value["method"].as_str() {
                            Some("page.loaded") => {
                                panel.ready();
                                cx.notify();
                            }
                            Some("message") => {
                                panel.ready();
                                cx.notify();
                                this.host_send(
                                    "webview.received",
                                    json!({"key": key, "message": value["message"]}),
                                );
                            }
                            _ => {}
                        }
                        true
                    })
                    .unwrap_or(false);
                if !active {
                    break;
                }
            }
        })
        .detach();
        Ok(())
    }

    fn open_webview(
        &mut self,
        key: String,
        config: Value,
        request: Value,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.webviews.len() >= 16 || self.webviews.contains_key(&key) {
            self.host_response(
                &request,
                Value::Null,
                Some("WebView limit or duplicate panel".to_owned()),
            );
            return;
        }
        self.webviews.insert(
            key.clone(),
            WebviewPanel {
                client: None,
                pending: Vec::new(),
            },
        );
        let generation = self.host_generation;
        let (events, inbox) = async_channel::bounded(64);
        let worker = cx.background_executor().spawn(async move {
            let executable = std::env::current_exe()?
                .with_file_name(format!("vela-webview{}", std::env::consts::EXE_SUFFIX));
            ensure!(
                executable.is_file(),
                "Build and install the vela-webview companion with --features webviews"
            );
            let client = Client::start(&[executable.to_string_lossy().into_owned()], None, events)?;
            client.transmit(config)?;
            Ok::<_, anyhow::Error>(client)
        });
        cx.spawn_in(window, async move |entity, cx| {
            let result = worker.await;
            let started = entity
                .update_in(cx, |this, _, cx| {
                    if this.host_generation != generation {
                        return false;
                    }
                    let Some(panel) = this.webviews.get_mut(&key) else {
                        return false;
                    };
                    match result {
                        Ok(client) => {
                            for pending in std::mem::take(&mut panel.pending) {
                                let _ = client.transmit(pending);
                            }
                            panel.client = Some(client);
                            this.host_response(&request, json!(true), None);
                            true
                        }
                        Err(error) => {
                            this.webviews.remove(&key);
                            this.host_response(&request, Value::Null, Some(error.to_string()));
                            this.status = format!("WebView: {error:#}");
                            cx.notify();
                            false
                        }
                    }
                })
                .unwrap_or(false);
            if !started {
                return;
            }
            while let Ok(event) = inbox.recv().await {
                let alive = entity
                    .update_in(cx, |this, _, cx| {
                        if this.host_generation != generation {
                            return false;
                        }
                        match event {
                            Event::Message(value) => {
                                if value["method"] == "message" {
                                    this.host_send(
                                        "webview.received",
                                        json!({"key": key, "message": value["message"]}),
                                    );
                                }
                            }
                            Event::End(error) => {
                                this.webviews.remove(&key);
                                this.host_send("webview.closed", json!({"key": key}));
                                if let Some(error) = error {
                                    this.status = format!("WebView: {error}");
                                    cx.notify();
                                }
                                return false;
                            }
                        }
                        true
                    })
                    .unwrap_or(false);
                if !alive {
                    break;
                }
            }
        })
        .detach();
    }
}
