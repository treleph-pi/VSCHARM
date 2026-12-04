use super::{Choice, CommandAction, Panel, Prompt, PromptMode, Side, Workbench};
use gpui::{
    Bounds, ClipboardItem, Context, EntityInputHandler, KeyDownEvent, Pixels, Point,
    UTF16Selection, Window,
};
use regex::Regex;
use serde_json::{Value, json};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;
use vela_editor::editor::{Document, Selection};

pub(super) const COMMANDS: &[(&str, &str, &str)] = &[
    ("new", "New file", "Primary+N"),
    ("open", "Open file…", "Primary+O"),
    ("folder", "Open folder…", "Primary+Shift+O"),
    ("save", "Save file", "Primary+S"),
    ("save_as", "Save file as…", "Primary+Shift+S"),
    ("close", "Close tab", "Primary+W"),
    ("discard", "Discard changes and close tab", ""),
    ("select_all", "Select all", "Primary+A"),
    ("copy", "Copy", "Primary+C"),
    ("cut", "Cut", "Primary+X"),
    ("paste", "Paste", "Primary+V"),
    ("undo", "Undo", "Primary+Z"),
    ("redo", "Redo", "Primary+Shift+Z"),
    ("find", "Find regular expression…", "Primary+F"),
    ("find_again", "Find next match", "F3"),
    ("replace", "Replace regular expression…", "Primary+H"),
    ("split", "Toggle split editor", "Primary+Backslash"),
    ("minimap", "Toggle minimap", ""),
    ("sidebar_position", "Move sidebar to the opposite side", ""),
    ("terminal", "Toggle terminal", "Primary+Backtick"),
    ("git", "Open source control", ""),
    ("diff", "Show working tree diff", ""),
    ("diff_staged", "Show staged diff", ""),
    ("git_stage", "Stage active file", ""),
    ("git_unstage", "Unstage active file", ""),
    ("git_commit", "Commit staged changes…", ""),
    ("extensions", "Open extensions", ""),
    ("install", "Install or update by extension ID…", ""),
    ("vsix", "Install VSIX…", ""),
    ("restart_host", "Restart extension host", ""),
    ("views", "Open extension views", ""),
    ("theme", "Switch light or dark theme", ""),
    ("icons_reset", "Restore built-in file icons", ""),
    ("motion", "Toggle animations", ""),
    ("complete", "Show completions", "Ctrl+Space"),
    ("hover", "Show hover information", "Primary+K"),
    ("definition", "Go to definition", "F12"),
    ("format", "Format using language provider", "Shift+Alt+F"),
    ("problems", "Show problems", ""),
    ("settings", "Open VSCHARM settings file", ""),
    ("debug", "Start debug adapter…", ""),
    ("run", "Run active file", ""),
    ("continue", "Debug continue / Run active file", "F5"),
    ("step_over", "Debug step over", "F10"),
    ("step_in", "Debug step into", "F11"),
    ("step_out", "Debug step out", "Shift+F11"),
    ("debug_stop", "Stop debugging", "Shift+F5"),
];

impl Workbench {
    pub(super) fn key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.as_str();
        let modifiers = event.keystroke.modifiers;
        let primary = if cfg!(target_os = "macos") {
            modifiers.platform
        } else {
            modifiers.control
        };
        let shift = modifiers.shift;
        let alt = modifiers.alt;
        if self.terminal_focus.is_focused(window) && self.prompt.is_none() {
            if primary && (key == "`" || key == "backtick") {
                self.toggle_terminal(window, cx);
            } else if primary && shift && key == "p" {
                self.prompt(PromptMode::Commands, "Command palette", "", window, cx);
            } else if shortcut(
                self.settings
                    .keys
                    .get("continue")
                    .map_or("F5", String::as_str),
                event,
            ) {
                self.run_or_continue(window, cx);
            } else if shortcut(
                self.settings
                    .keys
                    .get("debug_stop")
                    .map_or("Shift+F5", String::as_str),
                event,
            ) {
                self.stop_or_disconnect(window, cx);
            } else if let Some(terminal) = self.visible_terminal().process.as_ref() {
                let bytes = match key {
                    "enter" => Some(vec![13]),
                    "backspace" => Some(vec![127]),
                    "tab" => Some(vec![9]),
                    "escape" => Some(vec![27]),
                    "up" => Some(b"\x1b[A".to_vec()),
                    "down" => Some(b"\x1b[B".to_vec()),
                    "right" => Some(b"\x1b[C".to_vec()),
                    "left" => Some(b"\x1b[D".to_vec()),
                    "home" => Some(b"\x1b[H".to_vec()),
                    "end" => Some(b"\x1b[F".to_vec()),
                    "delete" => Some(b"\x1b[3~".to_vec()),
                    "v" if primary && shift => cx
                        .read_from_clipboard()
                        .and_then(|item| item.text())
                        .map(|value| value.into_bytes()),
                    key if modifiers.control
                        && key.len() == 1
                        && key.as_bytes()[0].is_ascii_lowercase() =>
                    {
                        Some(vec![key.as_bytes()[0] - b'a' + 1])
                    }
                    _ => event
                        .keystroke
                        .key_char
                        .as_ref()
                        .map(|value| value.as_bytes().to_vec()),
                };
                if let Some(bytes) = bytes {
                    terminal.input(bytes);
                    self.visible_terminal_mut()
                        .screen
                        .screen_mut()
                        .set_scrollback(0);
                    cx.notify();
                }
            }
            cx.stop_propagation();
            return;
        }

        if self.prompt.is_some() {
            if self.prompt.as_ref().is_some_and(|prompt| prompt.disabled) && key != "escape" {
                cx.stop_propagation();
                return;
            }
            match key {
                "escape" => self.finish_prompt(Value::Null, window, cx),
                "enter" => self.submit_prompt(None, window, cx),
                "backspace" => {
                    if let Some(prompt) = self.prompt.as_mut() {
                        let start = prompt
                            .value
                            .grapheme_indices(true)
                            .next_back()
                            .map(|(i, _)| i)
                            .unwrap_or(0);
                        prompt.value.truncate(start);
                        prompt.selected = 0;
                    }
                    self.prompt_changed("value");
                    cx.notify();
                }
                "up" | "down" => {
                    let count = self.prompt_choices().len();
                    let prompt = self.prompt.as_mut().unwrap();
                    if count > 0 {
                        prompt.selected = if key == "up" {
                            (prompt.selected + count - 1) % count
                        } else {
                            (prompt.selected + 1) % count
                        };
                    }
                    self.prompt_changed("active");
                    cx.notify();
                }
                "tab" => {
                    if matches!(
                        self.prompt.as_ref().unwrap().mode,
                        PromptMode::ExtPick { many: true, .. }
                    ) {
                        let lookup = self.pick_indices();
                        let prompt = self.prompt.as_mut().unwrap();
                        if let Some(&index) = lookup.get(prompt.selected) {
                            if let Some(at) =
                                prompt.checked.iter().position(|&checked| checked == index)
                            {
                                prompt.checked.remove(at);
                            } else {
                                prompt.checked.push(index);
                            }
                        }
                        cx.notify();
                    }
                }
                "v" if primary => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        self.append_prompt(&text, cx);
                    }
                }
                "a" if primary => {
                    if let Some(prompt) = self.prompt.as_mut() {
                        prompt.value.clear();
                        prompt.selected = 0;
                    }
                    self.prompt_changed("value");
                    cx.notify();
                }
                _ => return,
            }
            cx.stop_propagation();
            return;
        }

        if let Some(menu) = self
            .completion
            .as_mut()
            .filter(|_| !primary && !shift && !alt)
        {
            match key {
                "up" | "down" => {
                    let count = menu.items.len();
                    menu.selected = if key == "up" {
                        (menu.selected + count - 1) % count
                    } else {
                        (menu.selected + 1) % count
                    };
                }
                "enter" | "tab" => {
                    let selected = menu.selected;
                    self.accept_completion(selected, window, cx);
                }
                "escape" => self.dismiss_completion(),
                _ => {}
            }
            if matches!(key, "up" | "down" | "enter" | "tab" | "escape") {
                cx.notify();
                cx.stop_propagation();
                return;
            }
        }
        if self.context_menu.is_some() {
            self.context_menu = None;
            cx.notify();
            if key == "escape" {
                cx.stop_propagation();
                return;
            }
        }
        if primary && shift && key == "p" {
            self.prompt(PromptMode::Commands, "Command palette", "", window, cx);
            cx.stop_propagation();
            return;
        }
        let custom = self.settings.keys.iter().find_map(|(action, binding)| {
            shortcut(binding, event)
                .then(|| {
                    COMMANDS
                        .iter()
                        .find(|(id, _, _)| id == action)
                        .map(|(id, _, _)| *id)
                })
                .flatten()
        });
        let builtin = custom.or_else(|| {
            COMMANDS
                .iter()
                .find(|(id, _, binding)| {
                    !self.settings.keys.contains_key(*id) && shortcut(binding, event)
                })
                .map(|(id, _, _)| *id)
        });
        if let Some(action) = builtin {
            self.execute(CommandAction::Builtin(action), window, cx);
            cx.stop_propagation();
            return;
        }
        if let Some(id) = self
            .installed
            .iter()
            .filter(|item| item.enabled)
            .find_map(|item| {
                item.manifest.contributes["keybindings"]
                    .as_array()?
                    .iter()
                    .find_map(|binding| {
                        let platform_key = if cfg!(target_os = "macos") {
                            "mac"
                        } else if cfg!(windows) {
                            "win"
                        } else {
                            "linux"
                        };
                        let key = binding[platform_key]
                            .as_str()
                            .or_else(|| binding["key"].as_str())?;
                        let when = binding["when"].as_str().unwrap_or("");
                        (self.context_matches(when) && shortcut(key, event))
                            .then(|| binding["command"].as_str().map(str::to_owned))
                            .flatten()
                    })
            })
        {
            self.execute(CommandAction::Extension(id, Vec::new()), window, cx);
            cx.stop_propagation();
            return;
        }
        let document_move = primary && !alt && matches!(key, "home" | "end" | "up" | "down");
        let word_move = if cfg!(target_os = "macos") {
            alt && !primary
        } else {
            primary && !alt
        };
        let word_action = word_move && matches!(key, "left" | "right" | "backspace" | "delete");
        if (primary || alt || modifiers.platform) && !document_move && !word_action {
            return;
        }

        let Some(tab) = self.active_mut() else {
            return;
        };
        let old = tab.document.version;
        match key {
            "home" | "up" if document_move => tab.document.select(0, shift, false),
            "end" | "down" if document_move => {
                tab.document
                    .select(tab.document.text.len_chars(), shift, false)
            }
            "left" | "right" if word_action => tab.document.move_word(key == "right", shift),
            "backspace" | "delete" if word_action => tab.document.delete_word(key == "delete"),
            "left" => tab.document.move_horizontal(false, shift),
            "right" => tab.document.move_horizontal(true, shift),
            "up" => tab.document.move_vertical(-1, shift),
            "down" => tab.document.move_vertical(1, shift),
            "pageup" => tab.document.move_vertical(-24, shift),
            "pagedown" => tab.document.move_vertical(24, shift),
            "home" | "end" => {
                let selection = tab.document.primary();
                let bounds = tab
                    .document
                    .line_bounds(tab.document.text.char_to_line(selection.head));
                tab.document.select(
                    if key == "home" {
                        bounds.start
                    } else {
                        bounds.end
                    },
                    shift,
                    false,
                );
            }
            "delete" => tab.document.delete(true),
            "backspace" => tab.document.delete(false),
            "enter" => {
                let at = tab.document.primary().range().start;
                let line = tab.document.line_bounds(tab.document.text.char_to_line(at));
                let indent: String = tab
                    .document
                    .text
                    .slice(line.start..at)
                    .chars()
                    .take_while(|ch| *ch == ' ' || *ch == '\t')
                    .collect();
                let eol = if tab
                    .document
                    .text
                    .chars()
                    .take(4096)
                    .collect::<String>()
                    .contains("\r\n")
                {
                    "\r\n"
                } else {
                    "\n"
                };
                tab.document.replace_selections(&format!("{eol}{indent}"));
            }
            "tab" => tab.document.replace_selections("    "),
            "escape" => tab
                .document
                .select(tab.document.primary().head, false, false),
            _ => return,
        }
        cx.stop_propagation();
        let changed = tab.document.version != old;
        self.marked = None;
        if changed {
            self.changed(window, cx);
        } else {
            self.selection_changed(window, cx);
        }
    }

    pub(super) fn context_matches(&self, condition: &str) -> bool {
        condition.is_empty()
            || condition.split("||").any(|choice| {
                choice.split("&&").all(|condition| {
                    let condition = condition.trim();
                    let get = |key: &str| -> Value {
                        match key {
                            "editorTextFocus" => json!(self.active != 0 && self.prompt.is_none()),
                            "editorReadonly" => json!(false),
                            "isMac" => json!(cfg!(target_os = "macos")),
                            "isWindows" => json!(cfg!(windows)),
                            "isLinux" => json!(cfg!(target_os = "linux")),
                            _ => self.context_keys.get(key).cloned().unwrap_or(Value::Null),
                        }
                    };
                    if let Some((key, value)) = condition.split_once("!=") {
                        return get(key.trim()) != parse_context_value(value);
                    }
                    if let Some((key, value)) = condition.split_once("==") {
                        return get(key.trim()) == parse_context_value(value);
                    }
                    let key = condition.strip_prefix('!').unwrap_or(condition).trim();
                    let truthy = match get(key) {
                        Value::Null | Value::Bool(false) => false,
                        Value::Number(value) => value.as_f64().is_some_and(|value| value != 0.),
                        Value::String(value) => !value.is_empty(),
                        _ => true,
                    };
                    truthy != condition.starts_with('!')
                })
            })
    }

    pub(super) fn selection_changed(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.dismiss_completion();
        if let Some(tab) = self.active_mut() {
            tab.changed_at = std::time::Instant::now();
        }
        self.reveal_caret();
        self.queue_sync(window, cx);
        self.queue_session(window, cx);
        cx.notify();
    }

    pub(super) fn execute(
        &mut self,
        action: CommandAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            CommandAction::Extension(id, args) => {
                self.execute_extension(id, args);
                cx.notify();
            }
            CommandAction::Completion { tab, version, item } => {
                self.apply_completion(tab, version, &item, window, cx)
            }
            CommandAction::Location(value) => self.go_to_location(&value, window, cx),
            CommandAction::Install(id) => self.manage_extension(
                super::integration::ExtensionOperation::Registry(id),
                window,
                cx,
            ),
            CommandAction::Theme(path) => self.apply_theme(path, window, cx),
            CommandAction::IconTheme(path) => self.apply_icon_theme(path, window, cx),
            CommandAction::Builtin(id) => {
                match id {
                    "new" => self.new_file(window, cx),
                    "open" => self.prompt(PromptMode::Open, "Open file", "", window, cx),
                    "folder" => self.prompt(PromptMode::Folder, "Open folder", "", window, cx),
                    "save" => self.save(None, window, cx),
                    "save_as" => {
                        let current = self
                            .active_tab()
                            .and_then(|tab| tab.document.path.as_ref())
                            .map(|path| path.display().to_string())
                            .unwrap_or_default();
                        self.prompt(PromptMode::SaveAs, "Save file as", &current, window, cx);
                    }
                    "close" | "discard" => self.close_tab(self.active, id == "discard", window, cx),
                    "copy" | "cut" => {
                        if let Some(tab) = self.active_mut() {
                            let selected: Vec<_> = tab
                                .document
                                .selections
                                .iter()
                                .map(|s| s.range())
                                .filter(|range| !range.is_empty())
                                .map(|range| tab.document.text.slice(range).to_string())
                                .collect();
                            if !selected.is_empty() {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    selected.join("\n"),
                                ));
                                if id == "cut" {
                                    tab.document.replace_selections("");
                                    self.changed(window, cx);
                                }
                            }
                        }
                    }
                    "paste" => {
                        if let Some(value) = cx.read_from_clipboard().and_then(|item| item.text())
                            && let Some(tab) = self.active_mut()
                        {
                            tab.document.replace_selections(&value);
                            self.changed(window, cx);
                        }
                    }
                    "undo" | "redo" => {
                        if let Some(tab) = self.active_mut() {
                            tab.document.undo(id == "redo");
                            self.changed(window, cx);
                        }
                    }
                    "select_all" => {
                        if let Some(tab) = self.active_mut() {
                            tab.document.selections = vec![Selection {
                                anchor: 0,
                                head: tab.document.text.len_chars(),
                            }];
                            self.selection_changed(window, cx);
                        }
                    }
                    "find" | "replace" => {
                        let text = self
                            .active_tab()
                            .and_then(|tab| {
                                let range = tab.document.primary().range();
                                (!range.is_empty() && range.end - range.start < 300).then(|| {
                                    regex::escape(&tab.document.text.slice(range).to_string())
                                })
                            })
                            .unwrap_or_default();
                        let title = if id == "find" {
                            "Find regular expression"
                        } else {
                            "Replace · find regular expression"
                        };
                        self.prompt(PromptMode::Find, title, &text, window, cx);
                    }
                    "find_again" => {
                        if let Some(pattern) = self.last_search.clone() {
                            self.search(pattern, None, window, cx);
                        } else {
                            self.prompt(
                                PromptMode::Find,
                                "Find regular expression",
                                "",
                                window,
                                cx,
                            );
                        }
                    }
                    "split" => {
                        if self.secondary.take().is_none() {
                            let other = self
                                .tabs
                                .iter()
                                .rev()
                                .find(|tab| tab.id != self.active)
                                .map(|tab| tab.id)
                                .unwrap_or_else(|| {
                                    self.push_tab(Document::new(None, ropey::Rope::new()))
                                });
                            if self.active == other {
                                let fresh = self.push_tab(Document::new(None, ropey::Rope::new()));
                                self.secondary = Some(fresh);
                            } else {
                                self.secondary = Some(other);
                            }
                        }
                        self.queue_session(window, cx);
                    }
                    "minimap" => self.minimap = !self.minimap,
                    "sidebar_position" => {
                        self.sidebar_right = !self.sidebar_right;
                        self.queue_session(window, cx);
                    }
                    "terminal" => self.toggle_terminal(window, cx),
                    "git" => {
                        self.side = Side::Git;
                        self.git_update(None, window, cx);
                    }
                    "diff" | "diff_staged" => {
                        self.git_update(Some(id == "diff_staged"), window, cx)
                    }
                    "git_stage" | "git_unstage" => self.git_stage(id == "git_stage", window, cx),
                    "git_commit" => {
                        self.prompt(PromptMode::Commit, "Git commit message", "", window, cx)
                    }
                    "extensions" => self.open_extensions(window, cx),
                    "install" => self.prompt(
                        PromptMode::Extension,
                        "Install from Open VSX",
                        "",
                        window,
                        cx,
                    ),
                    "vsix" => {
                        self.prompt(PromptMode::Vsix, "Install VSIX from disk", "", window, cx)
                    }
                    "restart_host" => {
                        self.host_restarts = 0;
                        self.start_host(window, cx);
                    }
                    "views" => self.side = Side::Views,
                    "theme" => {
                        self.theme = None;
                        self.color_theme_path = None;
                        self.light = !self.light;
                        if let Some(path) = self.icon_theme_path.clone() {
                            self.apply_icon_theme(path, window, cx);
                        }
                        self.queue_session(window, cx);
                    }
                    "icons_reset" => {
                        self.icon_theme = None;
                        self.icon_theme_path = None;
                        self.queue_session(window, cx);
                    }
                    "motion" => self.settings.animations = !self.settings.animations,
                    "complete" | "hover" | "definition" | "format" => self.request_language(
                        if id == "complete" { "completion" } else { id },
                        window,
                        cx,
                    ),
                    "problems" => self.panel = Some(Panel::Problems),
                    "settings" => self.edit_settings(window, cx),
                    "debug" => self.prompt(
                        PromptMode::Adapter,
                        "Open debug adapter configuration (JSON)",
                        "",
                        window,
                        cx,
                    ),
                    "run" => self.run_active_file(window, cx),
                    "continue" => self.run_or_continue(window, cx),
                    "step_over" => self.debug_action("next", window, cx),
                    "step_in" => self.debug_action("stepIn", window, cx),
                    "step_out" => self.debug_action("stepOut", window, cx),
                    "debug_stop" => self.stop_or_disconnect(window, cx),
                    _ => {}
                }
                cx.notify();
            }
        }
    }

    fn edit_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.config.join("settings.json");
        let config = self.config.clone();
        let worker = cx.background_executor().spawn(async move {
            let create = (|| -> anyhow::Result<()> {
                std::fs::create_dir_all(config)?;
                match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
                    Ok(mut file) => {
                        serde_json::to_writer_pretty(&mut file, &json!({
                            "animations": true, "corner_radius": 7, "opacity": 1, "blur": false,
                            "font_family": vela_editor::workspace::Settings::default().font_family,
                            "font_size": 14, "git": "git", "keys": {}, "language_servers": {}
                        }))?;
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(err) => return Err(err.into()),
                }
                Ok(())
            })();
            (create, path)
        });
        cx.spawn_in(window, async move |entity, cx| {
            let (result, path) = worker.await;
            let _ = entity.update_in(cx, |this, window, cx| {
                if let Err(err) = result {
                    this.status = format!("{err:#}");
                    cx.notify();
                } else {
                    this.open_file(path, None, None, window, cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn prompt(
        &mut self,
        mode: PromptMode,
        title: &str,
        initial: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_completion();
        let prompt = Prompt {
            title: title.to_owned(),
            mode,
            value: initial.to_owned(),
            selected: 0,
            checked: Vec::new(),
            disabled: false,
        };
        let is_extension = |prompt: &Prompt| {
            matches!(
                prompt.mode,
                PromptMode::ExtInput { .. } | PromptMode::ExtPick { .. }
            )
        };
        if self.prompt.as_ref().is_some_and(is_extension) {
            self.suspended_prompts.push_back(prompt);
        } else {
            if is_extension(&prompt)
                && let Some(previous) = self.prompt.take()
            {
                self.suspended_prompts.push_front(previous);
            }
            self.prompt = Some(prompt);
        }
        self.context_menu = None;
        self.focus(window, cx);
        cx.notify();
    }

    fn finish_prompt(&mut self, result: Value, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(old) = self.prompt.take() {
            if let PromptMode::ExtInput { id, .. } | PromptMode::ExtPick { id, .. } = old.mode {
                self.prompt_keys.retain(|_, current| current != &id);
                self.host_response(&id, result, None);
            }
        }
        self.prompt = self.suspended_prompts.pop_front();
        self.focus(window, cx);
        cx.notify();
    }

    fn append_prompt(&mut self, text: &str, cx: &mut Context<Self>) {
        if let Some(prompt) = self.prompt.as_mut().filter(|prompt| !prompt.disabled) {
            prompt.value.push_str(&text.replace(['\n', '\r'], ""));
            prompt.selected = 0;
            self.prompt_changed("value");
            cx.notify();
        }
    }

    fn prompt_changed(&self, event: &str) {
        let Some(prompt) = &self.prompt else {
            return;
        };
        let id = match &prompt.mode {
            PromptMode::ExtInput { id, .. } | PromptMode::ExtPick { id, .. } => id,
            _ => return,
        };
        if let Some((key, _)) = self.prompt_keys.iter().find(|(_, value)| *value == id) {
            let value = if event == "value" {
                json!(prompt.value)
            } else {
                json!(self.pick_indices().get(prompt.selected))
            };
            self.host_send(
                "prompt.event",
                json!({"key": key, "event": event, "value": value}),
            );
        }
    }

    pub(super) fn prompt_choices(&self) -> Vec<Choice> {
        let Some(prompt) = &self.prompt else {
            return Vec::new();
        };
        let query = prompt.value.to_lowercase();
        let matches = |label: &str, detail: &str| {
            query.split_whitespace().all(|word| {
                label.to_lowercase().contains(word) || detail.to_lowercase().contains(word)
            })
        };
        let mut rows = Vec::new();
        match &prompt.mode {
            PromptMode::Commands => {
                rows.extend(
                    COMMANDS
                        .iter()
                        .filter(|(id, name, _)| matches(name, id))
                        .map(|(id, name, key)| Choice {
                            label: (*name).to_owned(),
                            detail: self
                                .settings
                                .keys
                                .get(*id)
                                .cloned()
                                .unwrap_or_else(|| key.to_string()),
                            action: CommandAction::Builtin(id),
                        }),
                );
                let mut ext: Vec<_> = self
                    .ext_commands
                    .iter()
                    .filter(|(id, title)| matches(title, id))
                    .collect();
                ext.sort_by_key(|(_, title)| title.to_lowercase());
                rows.extend(ext.into_iter().map(|(id, title)| Choice {
                    label: title.clone(),
                    detail: id.clone(),
                    action: CommandAction::Extension(id.clone(), Vec::new()),
                }));
                rows.extend(
                    self.extension_themes()
                        .into_iter()
                        .filter(|(label, _)| matches(label, "theme"))
                        .map(|(label, path)| Choice {
                            label,
                            detail: "Color theme".to_owned(),
                            action: CommandAction::Theme(path),
                        }),
                );
                rows.extend(
                    self.extension_icon_themes()
                        .into_iter()
                        .filter(|(label, _)| matches(label, "file icon theme"))
                        .map(|(label, path)| Choice {
                            label,
                            detail: "File icon theme".to_owned(),
                            action: CommandAction::IconTheme(path),
                        }),
                );
                if !query.is_empty() {
                    rows.extend(self.extension_snippets(&query));
                }
            }
            PromptMode::Results(items) => rows.extend(
                items
                    .iter()
                    .filter(|choice| matches(&choice.label, &choice.detail))
                    .cloned(),
            ),
            PromptMode::ExtPick { items, .. } => {
                rows.extend(self.pick_indices().into_iter().map(|index| {
                    let item = &items[index];
                    let label = item["label"].as_str().unwrap_or("");
                    let checked = if prompt.checked.contains(&index) {
                        "✓ "
                    } else {
                        ""
                    };
                    Choice {
                        label: format!("{checked}{label}"),
                        detail: item["description"]
                            .as_str()
                            .or_else(|| item["detail"].as_str())
                            .unwrap_or("")
                            .to_owned(),
                        action: CommandAction::Builtin(""),
                    }
                }))
            }
            _ => {}
        }
        rows
    }

    fn pick_indices(&self) -> Vec<usize> {
        let Some(prompt) = &self.prompt else {
            return Vec::new();
        };
        let PromptMode::ExtPick { items, .. } = &prompt.mode else {
            return Vec::new();
        };
        let query = prompt.value.to_lowercase();
        items
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                ["label", "description", "detail"].iter().any(|key| {
                    item[*key]
                        .as_str()
                        .unwrap_or("")
                        .to_lowercase()
                        .contains(&query)
                })
            })
            .map(|(index, _)| index)
            .collect()
    }

    pub(super) fn submit_prompt(
        &mut self,
        selected: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(prompt) = self.prompt.as_ref().filter(|prompt| !prompt.disabled) else {
            return;
        };
        let selected = selected.unwrap_or(prompt.selected);
        match &prompt.mode {
            PromptMode::Commands | PromptMode::Results(_) => {
                if let Some(action) = self
                    .prompt_choices()
                    .get(selected)
                    .map(|choice| choice.action.clone())
                {
                    self.finish_prompt(Value::Null, window, cx);
                    self.execute(action, window, cx);
                }
                return;
            }
            PromptMode::ExtInput { .. } => {
                let result = json!(prompt.value);
                self.finish_prompt(result, window, cx);
                return;
            }
            PromptMode::ExtPick { many, .. } => {
                let current = self.pick_indices().get(selected).copied();
                let result = if *many {
                    if prompt.checked.is_empty() {
                        json!(current.into_iter().collect::<Vec<_>>())
                    } else {
                        json!(prompt.checked)
                    }
                } else {
                    json!(current)
                };
                self.finish_prompt(result, window, cx);
                return;
            }
            _ => {}
        }
        let Some(prompt) = self.prompt.take() else {
            return;
        };
        let value = prompt.value;
        let file = || self.resolve_path(value.trim());
        match prompt.mode {
            PromptMode::Open => self.open_file(file(), None, None, window, cx),
            PromptMode::Folder => self.open_folder(file(), window, cx),
            PromptMode::SaveAs => self.save(Some(file()), window, cx),
            PromptMode::SaveAndRun => self.save_then(Some(file()), true, window, cx),
            PromptMode::Vsix => self.manage_extension(
                super::integration::ExtensionOperation::Vsix(file()),
                window,
                cx,
            ),
            PromptMode::CatalogSearch => {
                self.load_catalog(Some(value.trim().to_owned()), window, cx)
            }
            PromptMode::Extension => self.manage_extension(
                super::integration::ExtensionOperation::Registry(value.trim().to_owned()),
                window,
                cx,
            ),
            PromptMode::Find => {
                if prompt.title.starts_with("Replace") {
                    self.prompt(
                        PromptMode::Replace(value),
                        "Replace all matches with",
                        "",
                        window,
                        cx,
                    );
                } else {
                    self.last_search = Some(value.clone());
                    self.search(value, None, window, cx);
                }
            }
            PromptMode::Replace(pattern) => self.search(pattern, Some(value), window, cx),
            PromptMode::Adapter => self.start_debug(file(), window, cx),
            PromptMode::Commit => self.git_commit(value, window, cx),
            _ => {}
        }
        cx.notify();
    }

    fn search(
        &mut self,
        pattern: String,
        replacement: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.active_tab() else {
            return;
        };
        if pattern.is_empty() {
            return;
        }
        let id = tab.id;
        let version = tab.document.version;
        let text = tab.document.text.clone();
        let range = tab.document.primary().range();
        let from = if range.is_empty() && self.last_match == Some((id, version, range.start)) {
            range.end.saturating_add(1)
        } else {
            range.end
        };
        let replacing = replacement.is_some();
        let worker = cx.background_executor().spawn(async move {
            let regex = Regex::new(&pattern)?;
            let buffer = Document::new(None, text);
            if let Some(replacement) = replacement {
                let text = buffer.text.to_string();
                Ok::<_, regex::Error>(
                    regex
                        .captures_iter(&text)
                        .map(|capture| {
                            let found = capture.get(0).unwrap();
                            let mut value = String::new();
                            capture.expand(&replacement, &mut value);
                            (
                                buffer.text.byte_to_char(found.start())
                                    ..buffer.text.byte_to_char(found.end()),
                                value,
                            )
                        })
                        .collect::<Vec<_>>(),
                )
            } else {
                Ok(buffer
                    .find(&regex, from)
                    .map(|range| (range, String::new()))
                    .into_iter()
                    .collect())
            }
        });
        cx.spawn_in(window, async move |entity, cx| {
            let result = worker.await;
            let _ = entity.update_in(cx, |this, window, cx| {
                if this.active != id
                    || this
                        .active_tab()
                        .is_none_or(|tab| tab.document.version != version)
                {
                    return;
                }
                match result {
                    Ok(matches) if matches.is_empty() => this.status = "No matches".to_owned(),
                    Ok(matches) if replacing => {
                        this.status = format!("Replaced {} matches", matches.len());
                        if let Some(tab) = this.active_mut() {
                            tab.document.apply(matches);
                        }
                        this.changed(window, cx);
                    }
                    Ok(matches) => {
                        let range = matches[0].0.clone();
                        this.last_match = Some((id, version, range.start));
                        if let Some(tab) = this.active_mut() {
                            tab.document.selections = vec![Selection {
                                anchor: range.start,
                                head: range.end,
                            }];
                        }
                        this.status = "Match selected".to_owned();
                        this.selection_changed(window, cx);
                    }
                    Err(error) => this.status = format!("Invalid regular expression: {error}"),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

fn parse_context_value(value: &str) -> Value {
    let value = value.trim();
    serde_json::from_str(value).unwrap_or_else(|_| json!(value.trim_matches('\'')))
}

fn shortcut(binding: &str, event: &KeyDownEvent) -> bool {
    if binding.is_empty() {
        return false;
    }
    let mut parts = binding
        .split('+')
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>();
    let Some(key) = parts.pop() else {
        return false;
    };
    let modifiers = event.keystroke.modifiers;
    let expected = |choices: &[&str]| parts.iter().any(|part| choices.contains(&part.as_str()));
    let actual = match event.keystroke.key.as_str() {
        "`" => "backtick",
        "\\" => "backslash",
        "space" | " " => "space",
        key => key,
    };
    key == actual
        && modifiers.shift == expected(&["shift"])
        && modifiers.alt == expected(&["alt"])
        && modifiers.control
            == (expected(&["ctrl", "control"])
                || (!cfg!(target_os = "macos") && expected(&["primary"])))
        && modifiers.platform
            == (expected(&["cmd", "super", "meta"])
                || (cfg!(target_os = "macos") && expected(&["primary"])))
}

impl EntityInputHandler for Workbench {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        if let Some(prompt) = &self.prompt {
            let units: Vec<_> = prompt.value.encode_utf16().collect();
            let start = range.start.min(units.len());
            let end = range.end.max(start).min(units.len());
            *actual = Some(start..end);
            return Some(String::from_utf16_lossy(&units[start..end]));
        }
        let doc = &self.active_tab()?.document;
        let start = doc.from_utf16(range.start);
        let end = doc.from_utf16(range.end).max(start);
        *actual = Some(doc.to_utf16(start)..doc.to_utf16(end));
        Some(doc.text.slice(start..end).to_string())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        if let Some(prompt) = &self.prompt {
            let len = prompt.value.encode_utf16().count();
            return Some(UTF16Selection {
                range: len..len,
                reversed: false,
            });
        }
        let doc = &self.active_tab()?.document;
        let selection = doc.primary();
        let range = selection.range();
        Some(UTF16Selection {
            range: doc.to_utf16(range.start)..doc.to_utf16(range.end),
            reversed: selection.anchor > selection.head,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.clone()
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.marked = None;
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let marked = self.marked.take();
        let range = range.or(marked);
        let plain_input = range.is_none();
        if let Some(prompt) = self.prompt.as_mut() {
            if prompt.disabled {
                return;
            }
            if let Some(range) = range {
                let mut units: Vec<_> = prompt.value.encode_utf16().collect();
                let start = range.start.min(units.len());
                let end = range.end.min(units.len()).max(start);
                units.splice(start..end, text.replace(['\n', '\r'], "").encode_utf16());
                prompt.value = String::from_utf16_lossy(&units);
                prompt.selected = 0;
                self.prompt_changed("value");
                cx.notify();
            } else {
                self.append_prompt(text, cx);
            }
            return;
        }
        if self.active == 0 {
            self.new_file(window, cx);
        }
        let Some(tab) = self.active_mut() else {
            return;
        };
        let version = tab.document.version;
        if let Some(range) = range {
            let start = tab.document.from_utf16(range.start);
            let end = tab.document.from_utf16(range.end).max(start);
            tab.document.apply(vec![(start..end, text.to_owned())]);
        } else {
            tab.document.type_text(text);
        }
        if tab.document.version != version {
            self.changed(window, cx);
            if plain_input
                && text.chars().count() == 1
                && text
                    .chars()
                    .all(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '.'))
            {
                self.schedule_completion(window, cx);
            }
        } else {
            self.selection_changed(window, cx);
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range
            .or(self.marked.clone())
            .or_else(|| self.selected_text_range(false, window, cx).map(|s| s.range));
        let start = range.as_ref().map(|r| r.start).unwrap_or(0);
        self.replace_text_in_range(range, text, window, cx);
        let length = text.encode_utf16().count();
        self.marked = (length > 0).then_some(start..start + length);
        if let Some(range) = selection
            && let Some(tab) = self.active_mut()
        {
            tab.document.selections = vec![Selection {
                anchor: tab.document.from_utf16(start + range.start.min(length)),
                head: tab.document.from_utf16(start + range.end.min(length)),
            }];
            cx.notify();
        }
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        if self.prompt.is_some() {
            return Some(bounds);
        }
        let tab = self.active_tab()?;
        tab.layout
            .range_bounds(tab.document.from_utf16(range.start)..tab.document.from_utf16(range.end))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let tab = self.active_tab()?;
        Some(tab.document.to_utf16(tab.layout.at(point)?))
    }
}
