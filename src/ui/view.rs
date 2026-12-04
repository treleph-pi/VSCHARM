use super::{
    CommandAction, Panel, PromptMode, Side, Workbench, canvas,
    icons::{ExtensionLogo, extension_logo, icon},
    integration::ExtensionOperation,
    window_chrome,
};
use gpui::{
    Animation, AnimationExt, AnyElement, Context, Div, FontWeight, Hsla, MouseButton, Render,
    SharedString, Stateful, Window, div, ease_out_quint, linear_color_stop, linear_gradient,
    prelude::*, px, rgb, rgba, uniform_list,
};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    time::Duration,
};
use vela_editor::APP_NAME;

const RAIL_WIDTH: f32 = 66.;
const SIDEBAR_WIDTH: f32 = 240.;
const WORKBENCH_GAP: f32 = 8.;

#[derive(Clone, Copy)]
pub(super) struct Theme {
    pub text: Hsla,
    pub muted: Hsla,
    pub subtle: Hsla,
    pub accent: Hsla,
    pub base: Hsla,
    pub surface: Hsla,
    pub rail: Hsla,
    pub raised: Hsla,
    pub line: Hsla,
    pub border: Hsla,
    pub selection: Hsla,
    pub danger: Hsla,
    pub string: Hsla,
    keyword: Hsla,
    function: Hsla,
    numeric: Hsla,
}

impl Theme {
    fn new(light: bool) -> Self {
        let [
            text,
            muted,
            subtle,
            accent,
            base,
            surface,
            rail,
            raised,
            line,
            border,
            selection,
            danger,
            string,
            keyword,
            function,
            numeric,
        ] = if light {
            [
                0x202d29, 0x485a54, 0x576d64, 0x16684c, 0xfcfdfb, 0xf4f7f4, 0xe8eeea, 0xe5eee9,
                0xeff5f0, 0xd8e3db, 0xd5eadc, 0xa93953, 0x42773c, 0x743aaa, 0x1f6a91, 0x9a531f,
            ]
        } else {
            [
                0xe6eaf1, 0xaeb8c8, 0x8794a7, 0xb9f38d, 0x10151e, 0x151b26, 0x0d1119, 0x222c3a,
                0x192332, 0x293445, 0x293e36, 0xff929f, 0xb9dbab, 0xc9a9ff, 0x96caff, 0xf3be97,
            ]
        }
        .map(|hex| -> Hsla { rgb(hex).into() });
        Self {
            text,
            muted,
            subtle,
            accent,
            base,
            surface,
            rail,
            raised,
            line,
            border,
            selection,
            danger,
            string,
            keyword,
            function,
            numeric,
        }
    }

    pub fn syntax(self, name: &str) -> Hsla {
        match name.split('.').next().unwrap_or(name) {
            "comment" => self.subtle,
            "string" | "escape" => self.string,
            "attribute" | "keyword" | "operator" => self.keyword,
            "function" | "method" | "type" | "constructor" | "property" | "tag" => self.function,
            "number" | "constant" | "boolean" => self.numeric,
            "punctuation" => self.muted,
            _ => self.text,
        }
    }

    pub fn textmate(self, scope: &str) -> Hsla {
        if scope.starts_with("constant.numeric") {
            return self.numeric;
        }
        if scope.starts_with("entity.name")
            || scope.starts_with("support.type")
            || scope.starts_with("meta.tag")
        {
            return self.function;
        }
        if scope.starts_with("storage") {
            return self.keyword;
        }
        self.syntax(scope)
    }

    pub fn from_file(path: &Path, light: bool) -> anyhow::Result<Self> {
        let value = read_jsonc(path)?;
        let colors = &value["colors"];
        let mut theme = Self::new(light);
        for (key, target) in [
            ("editor.background", &mut theme.base),
            ("editor.foreground", &mut theme.text),
            ("sideBar.background", &mut theme.surface),
            ("activityBar.background", &mut theme.rail),
            ("focusBorder", &mut theme.accent),
            ("panel.border", &mut theme.border),
            ("editor.selectionBackground", &mut theme.selection),
            ("editor.lineHighlightBackground", &mut theme.line),
            ("editorLineNumber.foreground", &mut theme.subtle),
            ("list.hoverBackground", &mut theme.raised),
            ("errorForeground", &mut theme.danger),
        ] {
            if let Some(color) = colors[key].as_str().and_then(parse_color) {
                *target = color;
            }
        }
        for token in value["tokenColors"].as_array().into_iter().flatten() {
            let Some(color) = token["settings"]["foreground"]
                .as_str()
                .and_then(parse_color)
            else {
                continue;
            };
            let scopes = token["scope"]
                .as_str()
                .map(|scope| scope.split(',').collect::<Vec<_>>())
                .unwrap_or_else(|| {
                    token["scope"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .collect()
                });
            for scope in scopes {
                match scope.trim() {
                    "comment" => theme.subtle = color,
                    "string" => theme.string = color,
                    "keyword" | "storage.type" => theme.keyword = color,
                    "entity.name.function" => theme.function = color,
                    "constant.numeric" => theme.numeric = color,
                    _ => {}
                }
            }
        }
        Ok(theme)
    }
}

pub(super) struct IconTheme {
    paths: HashMap<String, PathBuf>,
    files: HashMap<String, String>,
    extensions: HashMap<String, String>,
    folders: HashMap<String, String>,
    expanded_folders: HashMap<String, String>,
    defaults: [String; 3],
}

impl IconTheme {
    pub fn from_file(path: &Path, package: &Path, light: bool) -> anyhow::Result<Self> {
        let value = read_jsonc(path)?;
        let parent = path
            .parent()
            .ok_or_else(|| anyhow::anyhow!("Missing theme folder"))?;
        let package = package.canonicalize()?;
        let paths = value["iconDefinitions"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(id, definition)| {
                let path = parent
                    .join(definition["iconPath"].as_str()?)
                    .canonicalize()
                    .ok()?;
                path.starts_with(&package).then(|| (id.clone(), path))
            })
            .collect();
        let override_values = if light { &value["light"] } else { &Value::Null };
        let mappings = |key: &str| -> HashMap<String, String> {
            [value[key].as_object(), override_values[key].as_object()]
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|(name, id)| Some((name.to_lowercase(), id.as_str()?.to_owned())))
                .collect()
        };
        let ids = |key: &str| {
            override_values[key]
                .as_str()
                .or_else(|| value[key].as_str())
                .unwrap_or_default()
                .to_owned()
        };
        Ok(Self {
            paths,
            files: mappings("fileNames"),
            extensions: mappings("fileExtensions"),
            folders: mappings("folderNames"),
            expanded_folders: mappings("folderNamesExpanded"),
            defaults: [ids("file"), ids("folder"), ids("folderExpanded")],
        })
    }

    fn icon(&self, name: &str, directory: bool, expanded: bool) -> Option<PathBuf> {
        let name = name.to_lowercase();
        let id = if directory {
            if expanded {
                self.expanded_folders
                    .get(&name)
                    .or_else(|| self.folders.get(&name))
                    .unwrap_or(&self.defaults[2])
            } else {
                self.folders.get(&name).unwrap_or(&self.defaults[1])
            }
        } else {
            self.files
                .get(&name)
                .or_else(|| {
                    name.match_indices('.')
                        .find_map(|(index, _)| self.extensions.get(&name[index + 1..]))
                })
                .unwrap_or(&self.defaults[0])
        };
        self.paths.get(id).cloned()
    }
}

fn parse_color(value: &str) -> Option<Hsla> {
    let hex = value.strip_prefix('#')?;
    match hex.len() {
        6 => Some(rgb(u32::from_str_radix(hex, 16).ok()?).into()),
        8 => Some(rgba(u32::from_str_radix(hex, 16).ok()?).into()),
        _ => None,
    }
}

pub(super) fn read_jsonc(path: &Path) -> anyhow::Result<Value> {
    let data = std::fs::read_to_string(path)?;
    let mut chars = data.trim_start_matches('\u{feff}').chars().peekable();
    let mut clean = String::with_capacity(data.len());
    let mut quoted = false;
    while let Some(ch) = chars.next() {
        if quoted && ch == '\\' {
            clean.push(ch);
            if let Some(next) = chars.next() {
                clean.push(next);
            }
        } else if ch == '"' {
            quoted = !quoted;
            clean.push(ch);
        } else if !quoted && ch == '/' && chars.peek() == Some(&'/') {
            for next in chars.by_ref() {
                if next == '\n' {
                    clean.push('\n');
                    break;
                }
            }
        } else if !quoted && ch == '/' && chars.peek() == Some(&'*') {
            chars.next();
            while let Some(next) = chars.next() {
                if next == '*' && chars.peek() == Some(&'/') {
                    chars.next();
                    break;
                }
            }
            clean.push(' ');
        } else {
            clean.push(ch);
        }
    }
    let mut chars = clean.chars().peekable();
    let mut clean = String::new();
    while let Some(ch) = chars.next() {
        if quoted && ch == '\\' {
            clean.push(ch);
            if let Some(next) = chars.next() {
                clean.push(next);
            }
        } else if ch == '"' {
            quoted = !quoted;
            clean.push(ch);
        } else if !quoted && ch == ',' {
            while chars.peek().is_some_and(|ch| ch.is_whitespace()) {
                chars.next();
            }
            if !matches!(chars.peek(), Some('}' | ']')) {
                clean.push(ch);
            }
        } else {
            clean.push(ch);
        }
    }
    Ok(serde_json::from_str(&clean)?)
}

#[derive(Clone)]
struct DragTab {
    id: u64,
    label: String,
    theme: Theme,
}

impl Render for DragTab {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .h(px(34.))
            .px_3()
            .rounded(px(7.))
            .flex()
            .items_center()
            .border_1()
            .border_color(self.theme.accent.opacity(0.6))
            .bg(self.theme.raised)
            .text_color(self.theme.accent)
            .text_size(px(12.))
            .child(self.label.clone())
    }
}

impl Workbench {
    pub(super) fn colors(&self) -> Theme {
        self.theme.unwrap_or_else(|| Theme::new(self.light))
    }

    fn toolbar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.colors();
        let workspace = self
            .workspace_name()
            .unwrap_or_else(|| "No folder open".into());
        let key = if cfg!(target_os = "macos") {
            "⌘ ⇧ P"
        } else {
            "Ctrl+Shift+P"
        };
        let glow = if self.light {
            rgb(0xc5ebad)
        } else {
            rgb(0x47744c)
        };
        let glow_peak = if self.light {
            rgb(0x81aa65)
        } else {
            rgb(0xa1e875)
        };
        div()
            .h(px(window_chrome::HEADER_HEIGHT))
            .flex_shrink_0()
            .relative()
            .flex()
            .flex_col()
            .bg(theme.rail)
            .border_b_1()
            .border_color(theme.border)
            .child(div().absolute().inset_0().bg(linear_gradient(
                90.,
                linear_color_stop(glow, 0.),
                linear_color_stop(theme.rail, 0.66),
            )))
            .child(div().absolute().inset_0().bg(linear_gradient(
                180.,
                linear_color_stop(theme.rail.opacity(0.05), 0.),
                linear_color_stop(theme.rail, 1.),
            )))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(1.))
                    .bg(linear_gradient(
                        90.,
                        linear_color_stop(glow_peak, 0.),
                        linear_color_stop(theme.rail, 0.72),
                    )),
            )
            .child(window_chrome::titlebar(window, theme, brand_mark(18.), cx))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_4()
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap_3()
                            .child(icon("folder.svg", 15., theme.accent))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(theme.text)
                                    .child(workspace),
                            ),
                    )
                    .child(
                        control("palette", theme, cx, |this, window, cx| {
                            this.prompt(PromptMode::Commands, "Command palette", "", window, cx)
                        })
                        .h(px(40.))
                        .w(px(300.))
                        .max_w(gpui::relative(0.33))
                        .px_3()
                        .bg(theme.base.opacity(0.88))
                        .border_1()
                        .border_color(theme.border)
                        .child(icon("search.svg", 16., theme.accent))
                        .child(div().flex_1().min_w_0().truncate().child("Commands…"))
                        .child(
                            div()
                                .flex_shrink_0()
                                .px_1()
                                .rounded(px(4.))
                                .bg(theme.raised)
                                .text_size(px(10.))
                                .text_color(theme.muted)
                                .child(key),
                        ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .justify_end()
                            .items_center()
                            .gap_1()
                            .child(action("run-top", "Run", "run", theme, cx).h(px(40.)))
                            .child(action("split-top", "Split", "split", theme, cx).h(px(40.)))
                            .child(
                                action("terminal-top", "Terminal", "terminal", theme, cx)
                                    .h(px(40.))
                                    .when(matches!(self.panel, Some(Panel::Terminal)), |row| {
                                        row.bg(theme.selection).text_color(theme.accent)
                                    }),
                            )
                            .child(
                                control("theme-top", theme, cx, |this, window, cx| {
                                    this.execute(CommandAction::Builtin("theme"), window, cx);
                                })
                                .h(px(40.))
                                .child(icon(
                                    if self.light { "moon.svg" } else { "sun.svg" },
                                    15.,
                                    theme.muted,
                                ))
                                .child(if self.light {
                                    "Dark"
                                } else {
                                    "Light"
                                }),
                            ),
                    ),
            )
    }

    fn workspace_name(&self) -> Option<String> {
        self.folder
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().into_owned())
    }

    fn rail(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.colors();
        let buttons = [
            ("files", "Files", "folder.svg", Side::Files),
            ("git", "Git", "branch.svg", Side::Git),
            ("ext", "Extensions", "extensions.svg", Side::Extensions),
            ("views", "Views", "views.svg", Side::Views),
        ];
        div()
            .w(px(RAIL_WIDTH))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .justify_between()
            .pt_2()
            .pb_2()
            .px(px(5.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(buttons.into_iter().map(|(id, title, glyph, side)| {
                        let selected = self.side == side;
                        rail_button(
                            id,
                            title,
                            glyph,
                            selected,
                            theme,
                            cx,
                            move |this, window, cx| {
                                this.side = if this.side == side {
                                    Side::Hidden
                                } else {
                                    side
                                };
                                match this.side {
                                    Side::Git => this.git_update(None, window, cx),
                                    Side::Extensions => this.open_extensions(window, cx),
                                    _ => {}
                                }
                                cx.notify();
                            },
                        )
                    })),
            )
            .child(rail_button(
                "settings-rail",
                "Settings",
                "settings.svg",
                false,
                theme,
                cx,
                |this, window, cx| this.execute(CommandAction::Builtin("settings"), window, cx),
            ))
    }

    fn extensions_panel(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let tabs = div().flex().gap_1().children(
            [
                ("open-vsx-tab", "Open VSX", false),
                ("installed-tab", "Installed", true),
            ]
            .into_iter()
            .map(|(id, label, installed)| {
                button(id, label, theme, cx, move |this, _, cx| {
                    this.show_installed_extensions = installed;
                    cx.notify();
                })
                .flex_1()
                .justify_center()
                .h(px(40.))
                .when(self.show_installed_extensions == installed, |tab| {
                    tab.bg(theme.selection).text_color(theme.accent)
                })
            }),
        );
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .p_2()
            .gap_2()
            .child(tabs)
            .child(if self.show_installed_extensions {
                self.installed_extensions(theme, cx)
            } else {
                self.catalog_panel(theme, cx)
            })
    }

    fn catalog_panel(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let catalog = &self.catalog;
        let search = control("catalog-search", theme, cx, |this, window, cx| {
            let query = this.catalog.query.clone();
            this.prompt(
                PromptMode::CatalogSearch,
                "Search Open VSX",
                &query,
                window,
                cx,
            );
        })
        .h(px(40.))
        .flex_1()
        .min_w_0()
        .bg(theme.raised)
        .child(icon("search.svg", 15., theme.muted))
        .child(div().truncate().child(if catalog.query.is_empty() {
            "Search extensions…".to_owned()
        } else {
            catalog.query.clone()
        }));
        let mut list = div()
            .id("catalog-list")
            .track_scroll(&catalog.scroll)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        let installed = self
            .installed
            .iter()
            .map(|item| item.manifest.id())
            .collect::<HashSet<_>>();
        list = list.children(catalog.entries.iter().map(|entry| {
            let id = entry.id();
            let installed = installed.contains(&id.to_ascii_lowercase());
            let name = entry
                .display_name
                .clone()
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| entry.name.clone());
            let logo = entry
                .icon_url()
                .map(|url| ExtensionLogo::Registry(url.to_owned()));
            let description = entry
                .description
                .clone()
                .filter(|description| !description.is_empty());
            div()
                .flex()
                .flex_col()
                .gap_1()
                .px_2()
                .py_2()
                .border_b_1()
                .border_color(theme.border)
                .child(extension_heading(name, id.clone(), logo, theme))
                .when_some(description, |row, description| {
                    row.child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme.muted)
                            .line_clamp(2)
                            .child(description),
                    )
                })
                .child(if installed {
                    div()
                        .h(px(40.))
                        .flex()
                        .items_center()
                        .text_size(px(11.))
                        .text_color(theme.muted)
                        .child("Installed")
                        .into_any_element()
                } else {
                    button(
                        format!("catalog-install:{id}"),
                        "Install",
                        theme,
                        cx,
                        move |this, window, cx| {
                            this.manage_extension(
                                ExtensionOperation::Registry(id.clone()),
                                window,
                                cx,
                            );
                        },
                    )
                    .h(px(40.))
                    .w(px(66.))
                    .justify_center()
                    .bg(theme.raised)
                    .text_size(px(12.))
                    .text_color(theme.accent)
                    .when(self.extension_busy, |button| button.opacity(0.55))
                    .into_any_element()
                })
        }));
        let message = if catalog.failed {
            Some("Couldn’t load extensions.")
        } else if catalog.loading {
            Some("Loading extensions…")
        } else if catalog.entries.is_empty() {
            Some("No extensions found.")
        } else {
            None
        };
        if let Some(message) = message {
            list = list.child(div().p_2().text_color(theme.muted).child(message));
        }
        if !catalog.loading && catalog.next_offset.is_some() {
            list = list.child(
                button(
                    "catalog-next",
                    if catalog.failed { "Retry" } else { "Load more" },
                    theme,
                    cx,
                    |this, window, cx| this.load_catalog(None, window, cx),
                )
                .h(px(40.))
                .text_color(theme.accent),
            );
        }
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap_2()
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(search)
                    .when(!catalog.query.is_empty(), |row| {
                        row.child(
                            button("catalog-clear", "Clear", theme, cx, |this, window, cx| {
                                this.load_catalog(Some(String::new()), window, cx);
                            })
                            .h(px(40.)),
                        )
                    }),
            )
            .child(list)
    }

    fn installed_extensions(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .when(self.installed.is_empty(), |row| {
                row.child(
                    div()
                        .text_color(theme.muted)
                        .text_size(px(12.))
                        .px_1()
                        .child("No installed extensions"),
                )
            })
            .child(
                div()
                    .id("extension-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(self.installed.iter().map(|item| {
                        let id = item.manifest.id();
                        let toggle = id.clone();
                        let update = id.clone();
                        let panel = self
                            .extension_views
                            .iter()
                            .filter(|view| {
                                view.owner.as_deref() == Some(id.as_str())
                                    && self.context_matches(&view.condition)
                            })
                            .max_by_key(|view| view.webview)
                            .map(|view| view.id.clone());
                        let enabled = item.enabled;
                        let name = item
                            .manifest
                            .display_name
                            .clone()
                            .unwrap_or_else(|| id.clone());
                        let logo =
                            item.manifest
                                .icon
                                .clone()
                                .map(|icon| ExtensionLogo::Installed {
                                    root: item.path.clone(),
                                    icon,
                                    version: item.manifest.version.clone(),
                                });
                        div()
                            .flex()
                            .flex_col()
                            .p_2()
                            .gap_1()
                            .border_b_1()
                            .border_color(theme.border)
                            .child(extension_heading(
                                name,
                                format!("{} · {}", id, item.manifest.version),
                                logo,
                                theme,
                            ))
                            .when_some(panel, |card, panel| {
                                card.child(
                                    button(
                                        format!("open-panel:{id}"),
                                        "Open panel",
                                        theme,
                                        cx,
                                        move |this, _, cx| {
                                            this.show_extension_view(panel.clone(), cx)
                                        },
                                    )
                                    .h(px(40.))
                                    .text_color(theme.accent),
                                )
                            })
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_1()
                                    .child(
                                        button(
                                            format!("toggle:{toggle}"),
                                            if enabled { "Disable" } else { "Enable" },
                                            theme,
                                            cx,
                                            move |this, window, cx| {
                                                this.manage_extension(
                                                    ExtensionOperation::Toggle(
                                                        toggle.clone(),
                                                        !enabled,
                                                    ),
                                                    window,
                                                    cx,
                                                );
                                            },
                                        )
                                        .h(px(30.))
                                        .text_size(px(11.)),
                                    )
                                    .child(
                                        button(
                                            format!("update:{update}"),
                                            "Update",
                                            theme,
                                            cx,
                                            move |this, window, cx| {
                                                this.execute(
                                                    CommandAction::Install(update.clone()),
                                                    window,
                                                    cx,
                                                );
                                            },
                                        )
                                        .h(px(30.))
                                        .text_size(px(11.)),
                                    )
                                    .child(
                                        button(
                                            format!("remove:{id}"),
                                            "Remove",
                                            theme,
                                            cx,
                                            move |this, window, cx| {
                                                this.manage_extension(
                                                    ExtensionOperation::Remove(id.clone()),
                                                    window,
                                                    cx,
                                                );
                                            },
                                        )
                                        .h(px(30.))
                                        .text_size(px(11.)),
                                    ),
                            )
                    })),
            )
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.colors();
        let title = match self.side {
            Side::Files => "Explorer",
            Side::Git => "Source control",
            Side::Extensions => "Extensions",
            Side::Views => "Extension views",
            Side::Hidden => "",
        };
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .h(px(45.))
            .flex_shrink_0()
            .px_3()
            .border_b_1()
            .border_color(theme.border)
            .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
            .when(self.side == Side::Files, |row| {
                row.child(action("sidebar-new", "File", "new", theme, cx).text_size(px(11.)))
            })
            .when(self.side == Side::Git, |row| {
                row.child(
                    control("refresh-git", theme, cx, |this, window, cx| {
                        this.git_update(None, window, cx)
                    })
                    .text_size(px(11.))
                    .child(icon("refresh.svg", 14., theme.muted))
                    .child("Refresh"),
                )
            })
            .when(self.side == Side::Extensions, |row| {
                row.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(action("sidebar-vsix", "VSIX", "vsix", theme, cx).text_size(px(11.)))
                        .child(
                            action(
                                "sidebar-move",
                                if self.sidebar_right {
                                    "Move left"
                                } else {
                                    "Move right"
                                },
                                "sidebar_position",
                                theme,
                                cx,
                            )
                            .text_size(px(11.)),
                        ),
                )
            });
        let content = match self.side {
            Side::Files => {
                if self.folder.is_none() {
                    div()
                        .min_h_0()
                        .flex_1()
                        .p_3()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .text_color(theme.muted)
                        .child("Open a workspace to browse its files.")
                        .child(
                            action("sidebar-open", "Open folder…", "folder", theme, cx)
                                .bg(theme.raised)
                                .text_color(theme.accent),
                        )
                        .into_any_element()
                } else {
                    uniform_list(
                        "files-list",
                        self.files.len(),
                        cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                            let theme = this.colors();
                            range
                                .map(|index| {
                                    let entry = this.files[index].clone();
                                    let active = this
                                        .active_tab()
                                        .and_then(|tab| tab.document.path.as_ref())
                                        == Some(&entry.path);
                                    let expanded = this
                                        .files
                                        .get(index + 1)
                                        .is_some_and(|child| child.depth > entry.depth);
                                    let name = entry.name.clone();
                                    let left = entry.depth.min(10) as f32 * 13.;
                                    let directory = entry.directory;
                                    let file_icon =
                                        this.file_icon(Some(&entry.path), directory, expanded);
                                    button(
                                        format!("file-{index}"),
                                        "",
                                        theme,
                                        cx,
                                        move |this, window, cx| {
                                            if entry.directory {
                                                this.toggle_folder(entry.clone(), window, cx);
                                            } else {
                                                this.open_file(
                                                    entry.path.clone(),
                                                    None,
                                                    None,
                                                    window,
                                                    cx,
                                                );
                                            }
                                        },
                                    )
                                    .w_full()
                                    .h(px(30.))
                                    .px_2()
                                    .pl(px(8. + left))
                                    .rounded(px(this.settings.corner_radius))
                                    .gap(px(6.))
                                    .min_w_0()
                                    .when(active, |row| {
                                        row.bg(theme.selection).text_color(theme.accent)
                                    })
                                    .child(div().w(px(12.)).flex_shrink_0().when(
                                        directory,
                                        |row| {
                                            row.child(icon(
                                                if expanded { "down.svg" } else { "right.svg" },
                                                12.,
                                                theme.subtle,
                                            ))
                                        },
                                    ))
                                    .child(file_icon)
                                    .child(div().truncate().child(name))
                                })
                                .collect::<Vec<_>>()
                        }),
                    )
                    .flex_1()
                    .min_h_0()
                    .into_any_element()
                }
            }
            Side::Git => div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .gap_1()
                .p_2()
                .child(action("diff-side", "Working tree diff", "diff", theme, cx))
                .child(action(
                    "diff-staged-side",
                    "Staged diff",
                    "diff_staged",
                    theme,
                    cx,
                ))
                .child(button(
                    "stage",
                    "Stage active file",
                    theme,
                    cx,
                    |this, window, cx| this.git_stage(true, window, cx),
                ))
                .child(button(
                    "unstage",
                    "Unstage active file",
                    theme,
                    cx,
                    |this, window, cx| this.git_stage(false, window, cx),
                ))
                .child(action(
                    "commit",
                    "Commit staged changes…",
                    "git_commit",
                    theme,
                    cx,
                ))
                .child(
                    div()
                        .id("git-status-text")
                        .flex_1()
                        .min_h_0()
                        .overflow_scroll()
                        .px_1()
                        .text_size(px(11.))
                        .font_family(self.settings.font_family.clone())
                        .text_color(theme.muted)
                        .children(
                            self.git_text
                                .lines()
                                .take(1000)
                                .map(|line| div().whitespace_nowrap().child(line.to_owned())),
                        ),
                )
                .into_any_element(),
            Side::Extensions => self.extensions_panel(theme, cx).into_any_element(),
            Side::Views => self.views(cx).into_any_element(),
            Side::Hidden => div().into_any_element(),
        };
        div()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .child(header)
            .when(self.side == Side::Files, |column| {
                column.when_some(self.workspace_name(), |column, name| {
                    column.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .h(px(38.))
                            .flex_shrink_0()
                            .px_3()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(icon("folder-open.svg", 16., theme.accent))
                            .child(div().truncate().child(name)),
                    )
                })
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .when(self.side == Side::Files, |body| body.px(px(5.)))
                    .child(content),
            )
    }

    fn file_icon(&self, path: Option<&Path>, directory: bool, expanded: bool) -> AnyElement {
        let theme = self.colors();
        let name = path
            .and_then(Path::file_name)
            .and_then(|part| part.to_str());
        if let Some(asset) =
            name.and_then(|name| self.icon_theme.as_ref()?.icon(name, directory, expanded))
        {
            return gpui::img(asset)
                .size(px(15.))
                .flex_shrink_0()
                .into_any_element();
        }
        let extension = path
            .and_then(Path::extension)
            .and_then(|part| part.to_str())
            .map(str::to_ascii_lowercase);
        let (glyph, tone) = if directory {
            (
                if expanded {
                    "folder-open.svg"
                } else {
                    "folder.svg"
                },
                theme.function,
            )
        } else {
            match extension.as_deref() {
                Some("rs") => ("code.svg", theme.numeric),
                Some("py") => ("code.svg", theme.function),
                Some("js" | "jsx" | "ts" | "tsx") => ("code.svg", theme.string),
                Some("html" | "css" | "scss" | "jinja" | "j2") => ("code.svg", theme.keyword),
                Some("json" | "toml" | "yaml" | "yml") => ("braces.svg", theme.keyword),
                Some("md" | "txt" | "rst") => ("document.svg", theme.function),
                Some("lock") => ("package.svg", theme.subtle),
                _ => ("file.svg", theme.subtle),
            }
        };
        icon(glyph, 15., tone).into_any_element()
    }

    fn views(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.colors();
        let mut views = self
            .extension_views
            .iter()
            .filter(|view| self.context_matches(&view.condition))
            .peekable();
        div()
            .id("extension-view-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .when(views.peek().is_none(), |row| {
                row.child(div().text_color(theme.muted).child("No extension views"))
            })
            .children(views.map(|view| {
                let id = view.id.clone();
                let selected = Some(&id) == self.current_view.as_ref();
                button(
                    format!("ext-view:{id}"),
                    view.title.clone(),
                    theme,
                    cx,
                    move |this, _, cx| this.show_extension_view(id.clone(), cx),
                )
                .when(selected, |button| {
                    button.bg(theme.raised).text_color(theme.accent)
                })
            }))
    }

    fn extension_dock(&self, width: f32, cx: &mut Context<Self>) -> Option<Div> {
        let theme = self.colors();
        let view = self
            .extension_views
            .iter()
            .find(|view| Some(&view.id) == self.current_view.as_ref())?;
        let content = if view.webview {
            self.webview_dock_body(view, theme)
        } else {
            self.tree_dock_body(view, cx)
        };
        Some(
            div()
                .w(px(width))
                .h_full()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .rounded(px(self.settings.corner_radius + 2.))
                .overflow_hidden()
                .border_1()
                .border_color(theme.border)
                .bg(theme.surface)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .h(px(45.))
                        .flex_shrink_0()
                        .pl_3()
                        .pr_1()
                        .border_b_1()
                        .border_color(theme.border)
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(view.title.clone()),
                        )
                        .child(
                            button("close-extension-view", "Close", theme, cx, |this, _, cx| {
                                this.close_extension_view(cx);
                            })
                            .h(px(40.)),
                        ),
                )
                .child(content),
        )
    }

    fn webview_dock_body(&self, view: &super::ExtensionView, theme: Theme) -> Div {
        let body = div().flex_1().min_h_0();
        #[cfg(feature = "webviews")]
        if let Some(panel) = view
            .key
            .as_ref()
            .and_then(|key| self.docked_webviews.get(key))
            && self.prompt.is_none()
            && self.context_menu.is_none()
        {
            let placement = panel.bounds.clone();
            return body
                .relative()
                .when_some(panel.status_message(), |body, message| {
                    body.child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .right_0()
                            .p_3()
                            .text_color(theme.muted)
                            .child(message),
                    )
                })
                .child(
                    gpui::canvas(
                        move |bounds, _, _| {
                            placement.set(Some(bounds));
                        },
                        |_, _, _, _| {},
                    )
                    .size_full(),
                );
        }
        if view.key.is_some() {
            return body;
        }
        body.p_3()
            .text_color(theme.muted)
            .child(if view.message.is_empty() {
                "Opening extension…".to_owned()
            } else {
                view.message.clone()
            })
    }

    fn tree_dock_body(&self, view: &super::ExtensionView, cx: &mut Context<Self>) -> Div {
        let theme = self.colors();
        let key = view.key.clone().unwrap_or_default();
        let rows = view.rows.len();
        let current = Some(view);
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .when_some(
                current.filter(|view| !view.message.is_empty()),
                |row, view| row.child(div().text_color(theme.muted).child(view.message.clone())),
            )
            .when(rows > 0, |container| {
                container.child(
                    uniform_list(
                        "tree-list",
                        rows,
                        cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                            let Some(view) = this
                                .extension_views
                                .iter()
                                .find(|view| view.key.as_deref() == Some(&key))
                            else {
                                return Vec::new();
                            };
                            let theme = this.colors();
                            range
                                .filter_map(|index| {
                                    let (depth, row) = view.rows.get(index)?;
                                    let id = row["id"].as_str()?.to_owned();
                                    let select_id = id.clone();
                                    let tree = key.clone();
                                    let select_tree = tree.clone();
                                    let label = row["label"].as_str().unwrap_or("").to_owned();
                                    let state = row["state"].as_u64().unwrap_or(0);
                                    let expanded = view
                                        .rows
                                        .get(index + 1)
                                        .is_some_and(|(child, _)| child > depth);
                                    Some(
                                        div()
                                            .h(px(33.))
                                            .pl(px(depth.min(&8).to_owned() as f32 * 12.))
                                            .flex()
                                            .items_center()
                                            .child(
                                                button(
                                                    format!("tree-exp-{index}"),
                                                    if state > 0 {
                                                        if expanded { "⌄" } else { "›" }
                                                    } else {
                                                        "·"
                                                    },
                                                    theme,
                                                    cx,
                                                    move |this, _, cx| {
                                                        this.tree_interact(
                                                            tree.clone(),
                                                            id.clone(),
                                                            true,
                                                            cx,
                                                        )
                                                    },
                                                )
                                                .w(px(25.))
                                                .h(px(32.))
                                                .p_0()
                                                .justify_center(),
                                            )
                                            .child(
                                                button(
                                                    format!("tree-row-{index}"),
                                                    label,
                                                    theme,
                                                    cx,
                                                    move |this, _, cx| {
                                                        this.tree_interact(
                                                            select_tree.clone(),
                                                            select_id.clone(),
                                                            false,
                                                            cx,
                                                        )
                                                    },
                                                )
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .h(px(32.)),
                                            ),
                                    )
                                })
                                .collect::<Vec<_>>()
                        }),
                    )
                    .flex_1()
                    .min_h_0(),
                )
            })
    }

    fn tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.colors();
        div()
            .id("tabs")
            .h(px(45.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .px_2()
            .gap_1()
            .overflow_x_scroll()
            .bg(theme.surface)
            .border_b_1()
            .border_color(theme.border)
            .children(self.tabs.iter().map(|tab| {
                let id = tab.id;
                let selected = self.active == id;
                let name = tab
                    .document
                    .path
                    .as_ref()
                    .and_then(|path| path.file_name())
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| format!("Untitled-{id}"));
                let dirty = tab.document.dirty();
                let drag = DragTab {
                    id,
                    label: if dirty {
                        format!("•  {name}")
                    } else {
                        name.clone()
                    },
                    theme,
                };
                div()
                    .id(("tab-drop", id))
                    .h(px(34.))
                    .max_w(px(255.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .rounded(px(self.settings.corner_radius))
                    .overflow_hidden()
                    .border_1()
                    .border_color(if selected {
                        theme.accent.opacity(0.38)
                    } else {
                        theme.surface
                    })
                    .bg(if selected {
                        theme.selection
                    } else {
                        theme.surface
                    })
                    .on_drop(cx.listener(move |this, source: &DragTab, window, cx| {
                        if source.id != id
                            && let Some(from) = this.tab_index(source.id)
                            && let Some(to) = this.tab_index(id)
                        {
                            let tab = this.tabs.remove(from);
                            this.tabs.insert(to, tab);
                            this.queue_session(window, cx);
                            cx.notify();
                        }
                    }))
                    .child(
                        control(format!("tab-{id}"), theme, cx, move |this, window, cx| {
                            this.activate_tab(id, window, cx)
                        })
                        .on_drag(drag, |drag: &DragTab, _, _, cx| cx.new(|_| drag.clone()))
                        .h_full()
                        .min_w_0()
                        .text_color(if selected { theme.text } else { theme.muted })
                        .child(self.file_icon(tab.document.path.as_deref(), false, false))
                        .child(div().truncate().child(name))
                        .when(dirty, |row| {
                            row.child(
                                div()
                                    .size(px(5.))
                                    .flex_shrink_0()
                                    .rounded_full()
                                    .bg(theme.accent),
                            )
                        }),
                    )
                    .child(
                        control(format!("close-{id}"), theme, cx, move |this, window, cx| {
                            this.close_tab(id, false, window, cx)
                        })
                        .h_full()
                        .w(px(31.))
                        .p_0()
                        .justify_center()
                        .child(icon("close.svg", 13., theme.muted)),
                    )
            }))
            .child(
                action("tab-new", "", "new", theme, cx)
                    .h(px(34.))
                    .w(px(35.))
                    .p_0()
                    .justify_center(),
            )
    }

    fn breadcrumbs(&self) -> Option<Div> {
        let theme = self.colors();
        let path = self.active_tab()?.document.path.as_deref()?;
        let relative = self
            .folder
            .as_ref()
            .and_then(|root| path.strip_prefix(root).ok());
        let items: Vec<_> = relative
            .unwrap_or_else(|| Path::new(path.file_name().unwrap_or_default()))
            .components()
            .map(|part| part.as_os_str().to_string_lossy().into_owned())
            .collect();
        Some(
            div()
                .h(px(31.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .overflow_hidden()
                .border_b_1()
                .border_color(theme.border.opacity(0.75))
                .text_size(px(11.))
                .text_color(theme.muted)
                .child(icon("folder.svg", 13., theme.subtle))
                .children(items.into_iter().enumerate().map(|(index, name)| {
                    div()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap_2()
                        .when(index > 0, |row| {
                            row.child(icon("right.svg", 11., theme.subtle))
                        })
                        .child(div().truncate().child(name))
                })),
        )
    }

    fn welcome(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.colors();
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .w(px(390.))
                    .max_w_full()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap_3()
                    .p_6()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(brand_mark(47.))
                            .child(
                                div()
                                    .text_size(px(30.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(APP_NAME),
                            ),
                    )
                    .child(div().text_color(theme.muted).child(if self.booting {
                        "Restoring workspace…"
                    } else {
                        "Open a file or choose a workspace."
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                action("welcome-new", "New file", "new", theme, cx)
                                    .bg(theme.raised)
                                    .text_color(theme.accent),
                            )
                            .child(
                                action("welcome-file", "Open file…", "open", theme, cx)
                                    .bg(theme.raised),
                            )
                            .child(
                                action("welcome-folder", "Open folder…", "folder", theme, cx)
                                    .bg(theme.raised),
                            ),
                    ),
            )
    }

    fn status(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.colors();
        let location = self
            .active_tab()
            .map(|tab| {
                let (line, column) = tab.document.position(tab.document.primary().head);
                format!("Ln {}, Col {}", line + 1, column + 1)
            })
            .unwrap_or_default();
        let language = self
            .active_tab()
            .map(|tab| self.language(tab))
            .unwrap_or_default();
        let problems: usize = self.diagnostics.values().map(Vec::len).sum();
        let git_label = self
            .git_text
            .lines()
            .next()
            .and_then(|line| line.strip_prefix("## "))
            .unwrap_or("Git");
        div()
            .h(px(32.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px_2()
            .bg(theme.rail)
            .border_t_1()
            .border_color(theme.border)
            .text_size(px(11.))
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        action("status-git", git_label.to_owned(), "git", theme, cx)
                            .h(px(29.))
                            .text_color(theme.accent),
                    )
                    .child(
                        action(
                            "status-problems",
                            format!("Problems {problems}"),
                            "problems",
                            theme,
                            cx,
                        )
                        .h(px(29.)),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_color(theme.muted)
                            .child(self.status.clone()),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_3()
                    .text_color(theme.muted)
                    .children(self.ext_status.iter().map(|(key, data)| {
                        let label = data["text"].as_str().unwrap_or_default().to_owned();
                        let command = data["command"]
                            .as_str()
                            .or_else(|| data["command"]["command"].as_str())
                            .map(str::to_owned);
                        let args = data["command"]["arguments"]
                            .as_array()
                            .cloned()
                            .unwrap_or_default();
                        if let Some(command) = command {
                            button(
                                format!("status:{key}"),
                                label,
                                theme,
                                cx,
                                move |this, window, cx| {
                                    this.execute(
                                        CommandAction::Extension(command.clone(), args.clone()),
                                        window,
                                        cx,
                                    );
                                },
                            )
                            .h(px(29.))
                            .into_any_element()
                        } else {
                            div().child(label).into_any_element()
                        }
                    }))
                    .when_some(self.host_metrics, |row, (rss, cpu)| {
                        row.child(div().text_color(theme.subtle).child(format!(
                            "Node {:.0} MiB · {:.1}%",
                            rss as f64 / 1_048_576.,
                            cpu
                        )))
                    })
                    .child(location)
                    .child(language)
                    .child("UTF-8"),
            )
    }

    fn panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.colors();
        let (name, text) = match self.panel {
            Some(Panel::Terminal) => ("Terminal".to_owned(), String::new()),
            Some(Panel::Run) => ("Run".to_owned(), String::new()),
            Some(Panel::Output) => (
                self.output_name.clone(),
                self.output
                    .get(&self.output_name)
                    .cloned()
                    .unwrap_or_default(),
            ),
            Some(Panel::Debug) => ("Debug".to_owned(), self.debug_text.clone()),
            Some(Panel::Problems) => ("Problems".to_owned(), String::new()),
            None => (String::new(), String::new()),
        };
        let focus = self.terminal_focus.clone();
        div()
            .h(px(238.))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .bg(theme.surface)
            .border_t_1()
            .border_color(theme.border)
            .child(
                div()
                    .h(px(41.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .mr_3()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(icon(
                                        match self.panel {
                                            Some(Panel::Terminal) => "terminal.svg",
                                            Some(Panel::Problems) => "alert.svg",
                                            Some(Panel::Debug | Panel::Run) => "play.svg",
                                            _ => "document.svg",
                                        },
                                        16.,
                                        theme.accent,
                                    ))
                                    .child(name),
                            )
                            .when(matches!(self.panel, Some(Panel::Run)), |row| {
                                row.child(button(
                                    "run-shell",
                                    "Terminal",
                                    theme,
                                    cx,
                                    |this, window, cx| {
                                        this.show_terminal(window, cx);
                                    },
                                ))
                                .when(self.run.busy, |row| {
                                    row.child(button(
                                        "run-stop",
                                        "Stop",
                                        theme,
                                        cx,
                                        |this, _, cx| {
                                            this.stop_run(cx);
                                        },
                                    ))
                                })
                            })
                            .when(matches!(self.panel, Some(Panel::Terminal)), |row| {
                                row.child(action("terminal-run", "Run file", "run", theme, cx))
                                    .when(self.run.has_output(), |row| {
                                        row.child(button(
                                            "terminal-show-run",
                                            "Run output",
                                            theme,
                                            cx,
                                            |this, window, cx| {
                                                this.panel = Some(Panel::Run);
                                                this.terminal_focus.focus(window);
                                                cx.notify();
                                            },
                                        ))
                                    })
                            })
                            .when(matches!(self.panel, Some(Panel::Debug)), |row| {
                                row.child(action(
                                    "debug-continue",
                                    "Continue",
                                    "continue",
                                    theme,
                                    cx,
                                ))
                                .child(action("debug-step", "Step over", "step_over", theme, cx))
                                .child(action("debug-in", "Step in", "step_in", theme, cx))
                                .child(action("debug-out", "Step out", "step_out", theme, cx))
                                .child(action(
                                    "debug-stop",
                                    "Stop",
                                    "debug_stop",
                                    theme,
                                    cx,
                                ))
                            }),
                    )
                    .child(
                        control("panel-close", theme, cx, |this, window, cx| {
                            this.panel = None;
                            this.focus(window, cx);
                            cx.notify();
                        })
                        .child(icon("close.svg", 15., theme.muted)),
                    ),
            )
            .when(matches!(self.panel, Some(Panel::Problems)), |column| {
                column.child(
                    div()
                        .id("problems-list")
                        .min_h_0()
                        .flex_1()
                        .overflow_y_scroll()
                        .p_2()
                        .when(self.diagnostics.is_empty(), |row| {
                            row.child(div().text_color(theme.muted).child("No problems reported"))
                        })
                        .children(
                            self.diagnostics
                                .values()
                                .flatten()
                                .enumerate()
                                .take(2000)
                                .map(|(i, (uri, value))| {
                                    let location =
                                        serde_json::json!({"uri": uri, "range": value["range"]});
                                    let name = uri.rsplit('/').next().unwrap_or(uri);
                                    let message = value["message"].as_str().unwrap_or_default();
                                    button(
                                        format!("problem-{i}"),
                                        format!("{name}  ·  {message}"),
                                        theme,
                                        cx,
                                        move |this, window, cx| {
                                            this.go_to_location(&location, window, cx)
                                        },
                                    )
                                    .w_full()
                                    .h(px(31.))
                                    .truncate()
                                }),
                        ),
                )
            })
            .when(!matches!(self.panel, Some(Panel::Problems)), |column| {
                let terminal = self.terminal_panel();
                let lines = if terminal {
                    text.lines().collect::<Vec<_>>()
                } else {
                    text.lines()
                        .rev()
                        .take(1000)
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .collect()
                };
                column.child(
                    div()
                        .id("panel-content")
                        .flex_1()
                        .min_h_0()
                        .overflow_scroll()
                        .p_2()
                        .when(terminal, |row| {
                            row.track_focus(&focus)
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, window, _| {
                                        this.terminal_focus.focus(window)
                                    }),
                                )
                                .on_scroll_wheel(cx.listener(
                                    |this, event: &gpui::ScrollWheelEvent, _, cx| {
                                        let delta = (event.delta.pixel_delta(px(38.)).y / px(17.))
                                            .round()
                                            as isize;
                                        let session = this.visible_terminal_mut();
                                        let rows = session
                                            .screen
                                            .screen()
                                            .scrollback()
                                            .saturating_add_signed(delta);
                                        session.screen.screen_mut().set_scrollback(rows);
                                        cx.stop_propagation();
                                        cx.notify();
                                    },
                                ))
                                .children(terminal_rows(
                                    self.visible_terminal().screen.screen(),
                                    theme,
                                ))
                        })
                        .font_family(self.settings.font_family.clone())
                        .text_size(px(12.))
                        .line_height(px(17.))
                        .children(
                            lines
                                .into_iter()
                                .map(|line| div().whitespace_nowrap().child(line.to_owned())),
                        ),
                )
            })
    }

    fn palette(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = self.colors();
        let prompt = self.prompt.as_ref()?;
        let choices = self.prompt_choices();
        let is_picker = matches!(
            prompt.mode,
            PromptMode::Commands | PromptMode::Results(_) | PromptMode::ExtPick { .. }
        );
        let password = matches!(prompt.mode, PromptMode::ExtInput { password: true, .. });
        let value = if password {
            "•".repeat(prompt.value.chars().count())
        } else {
            prompt.value.clone()
        };
        let selected = prompt.selected;
        let start = selected.saturating_sub(7);
        let palette =
            div()
                .w(px(590.))
                .max_w_full()
                .bg(theme.surface)
                .border_1()
                .border_color(theme.border)
                .rounded(px(self.settings.corner_radius + 5.))
                .shadow_lg()
                .p_2()
                .gap_1()
                .flex()
                .flex_col()
                .child(
                    div()
                        .px_2()
                        .pt_1()
                        .text_color(theme.muted)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(prompt.title.clone()),
                )
                .child(
                    div()
                        .relative()
                        .h(px(42.))
                        .mt_1()
                        .flex()
                        .gap_1()
                        .items_center()
                        .px_3()
                        .overflow_hidden()
                        .rounded(px(self.settings.corner_radius))
                        .bg(theme.base)
                        .border_1()
                        .border_color(theme.accent.opacity(0.55))
                        .child(icon("search.svg", 16., theme.accent))
                        .child(
                            div()
                                .truncate()
                                .when(value.is_empty(), |text| text.text_color(theme.subtle))
                                .child(if value.is_empty() {
                                    if is_picker {
                                        "Type to filter".to_owned()
                                    } else {
                                        "Type a value".to_owned()
                                    }
                                } else {
                                    value
                                }),
                        )
                        .child(canvas::prompt_input(cx)),
                )
                .when(is_picker && choices.is_empty(), |container| {
                    container.child(
                        div()
                            .px_2()
                            .pb_2()
                            .pt_1()
                            .text_color(theme.subtle)
                            .child("No matching items"),
                    )
                })
                .children(choices.into_iter().enumerate().skip(start).take(8).map(
                    |(index, choice)| {
                        button(
                            format!("choice-{index}"),
                            choice.label,
                            theme,
                            cx,
                            move |this, window, cx| this.submit_prompt(Some(index), window, cx),
                        )
                        .justify_between()
                        .gap_2()
                        .when(index == selected, |row| {
                            row.bg(theme.raised).text_color(theme.accent)
                        })
                        .child(
                            div()
                                .truncate()
                                .max_w(px(240.))
                                .text_size(px(11.))
                                .text_color(theme.subtle)
                                .child(choice.detail),
                        )
                    },
                ))
                .when(!is_picker, |row| {
                    row.child(
                        button("prompt-accept", "Submit", theme, cx, |this, window, cx| {
                            this.submit_prompt(None, window, cx)
                        })
                        .text_color(theme.accent),
                    )
                });
        let element = if self.settings.animations {
            palette
                .with_animation(
                    "palette-open",
                    Animation::new(Duration::from_millis(120)).with_easing(ease_out_quint()),
                    |panel, progress| panel.opacity(0.45 + 0.55 * progress),
                )
                .into_any_element()
        } else {
            palette.into_any_element()
        };
        Some(
            div()
                .absolute()
                .inset_0()
                .pt(px(window_chrome::HEADER_HEIGHT + 12.))
                .px_4()
                .flex()
                .justify_center()
                .items_start()
                .bg(rgba(0x04080c66))
                .child(element)
                .into_any_element(),
        )
    }

    fn completion_popup(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.completion.as_ref()?;
        let tab = self.active_tab().filter(|tab| {
            tab.id == menu.tab
                && tab.document.version == menu.version
                && tab.document.primary().head == menu.caret
        })?;
        let caret = tab.layout.range_bounds(menu.caret..menu.caret)?;
        if caret.top() < tab.layout.bounds.top() || caret.bottom() > tab.layout.bounds.bottom() {
            return None;
        }
        let viewport = window.viewport_size();
        let width = px(320.);
        let height = px(6. + menu.items.len() as f32 * 25.);
        let top = if caret.bottom() + height < viewport.height {
            caret.bottom()
        } else {
            (caret.top() - height).max(px(0.))
        };
        let theme = self.colors();
        Some(
            div()
                .id("completion-popup")
                .absolute()
                .left(caret.left().min(viewport.width - width).max(px(0.)))
                .top(top)
                .w(width)
                .flex()
                .flex_col()
                .p(px(2.))
                .bg(theme.surface)
                .border_1()
                .border_color(theme.border)
                .rounded(px(5.))
                .shadow_lg()
                .children(menu.items.iter().enumerate().map(|(index, choice)| {
                    div()
                        .id(("completion-item", index))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .h(px(25.))
                        .px_2()
                        .rounded(px(3.))
                        .when(index == menu.selected, |row| row.bg(theme.raised))
                        .hover(|style| style.bg(theme.raised))
                        .child(div().truncate().child(choice.label.clone()))
                        .child(
                            div()
                                .truncate()
                                .text_color(theme.muted)
                                .child(choice.detail.clone()),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                this.accept_completion(index, window, cx);
                                cx.stop_propagation();
                            }),
                        )
                }))
                .into_any_element(),
        )
    }

    fn context_menu(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let point = self.context_menu?;
        let theme = self.colors();
        let viewport = window.viewport_size();
        let mut root = div()
            .id("context-overlay")
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.context_menu = None;
                    cx.notify();
                }),
            );
        let menu = div()
            .absolute()
            .left(point.x.min(viewport.width - px(192.)).max(px(0.)))
            .top(point.y.min(viewport.height - px(250.)).max(px(0.)))
            .w(px(180.))
            .flex()
            .flex_col()
            .p_1()
            .bg(theme.surface)
            .border_1()
            .border_color(theme.border)
            .rounded(px(self.settings.corner_radius + 3.))
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .children(
                [
                    ("Cut", "cut"),
                    ("Copy", "copy"),
                    ("Paste", "paste"),
                    ("Select all", "select_all"),
                    ("Go to definition", "definition"),
                    ("Format document", "format"),
                ]
                .into_iter()
                .map(|(label, id)| {
                    button(
                        format!("menu-{id}"),
                        label,
                        theme,
                        cx,
                        move |this, window, cx| {
                            this.context_menu = None;
                            this.execute(CommandAction::Builtin(id), window, cx);
                        },
                    )
                    .h(px(37.))
                }),
            );
        root = root.child(menu);
        Some(root.into_any_element())
    }
}

impl Render for Workbench {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.colors();
        let viewport_width = f32::from(window.viewport_size().width);
        let sidebar_width = (viewport_width * 0.26).clamp(182., SIDEBAR_WIDTH);
        let opaque = self.settings.opacity == 1.;
        if self.terminal_panel() {
            let side = if self.side == Side::Hidden {
                0.
            } else {
                sidebar_width + WORKBENCH_GAP
            };
            let dock = if self.current_view.is_some() {
                (viewport_width * 0.42).min(370.) + WORKBENCH_GAP
            } else {
                0.
            };
            let width = viewport_width - RAIL_WIDTH - WORKBENCH_GAP - 18. - side - dock;
            let columns = (width / 7.3).floor().clamp(12., 320.) as u16;
            let session = self.visible_terminal_mut();
            if session.screen.screen().size() != (10, columns)
                && session
                    .process
                    .as_ref()
                    .is_none_or(|terminal| terminal.resize(10, columns).is_ok())
            {
                session.screen.screen_mut().set_size(10, columns);
            }
        }
        #[cfg(feature = "webviews")]
        for panel in self.docked_webviews.values() {
            panel.bounds.set(None);
        }
        let dock_width = (viewport_width * 0.42).min(370.);
        let extension_dock = self.extension_dock(dock_width, cx);
        let editor = if self.active_tab().is_some() {
            div()
                .size_full()
                .flex()
                .min_w_0()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .child(canvas::pane(self.active, cx)),
                )
                .when_some(self.secondary, |row, id| {
                    row.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .border_l_1()
                            .border_color(theme.border)
                            .child(canvas::pane(id, cx)),
                    )
                })
                .into_any_element()
        } else {
            self.welcome(cx).into_any_element()
        };
        let sidebar = (self.side != Side::Hidden).then(|| {
            let sidebar = self.sidebar(cx).into_any_element();
            let element = div()
                .w(px(sidebar_width))
                .h_full()
                .flex_shrink_0()
                .rounded(px(self.settings.corner_radius + 2.))
                .overflow_hidden()
                .border_1()
                .border_color(theme.border)
                .bg(theme.surface)
                .child(sidebar);
            if self.settings.animations {
                element
                    .with_animation(
                        "sidebar-appear",
                        Animation::new(Duration::from_millis(145)).with_easing(ease_out_quint()),
                        |element, progress| element.opacity(0.65 + 0.35 * progress),
                    )
                    .into_any_element()
            } else {
                element.into_any_element()
            }
        });
        let (left_sidebar, right_sidebar) = if self.sidebar_right {
            (None, sidebar)
        } else {
            (sidebar, None)
        };
        let panel = self.panel.is_some().then(|| {
            let element = div().flex_shrink_0().child(self.panel(cx));
            if self.settings.animations {
                element
                    .with_animation(
                        "panel-appear",
                        Animation::new(Duration::from_millis(145)).with_easing(ease_out_quint()),
                        |element, progress| element.opacity(0.65 + 0.35 * progress),
                    )
                    .into_any_element()
            } else {
                element.into_any_element()
            }
        });
        let palette = self.palette(cx);
        let menu = self.context_menu(window, cx);
        let completion = self.completion_popup(window, cx);
        let startup = self.startup_probe.take().map(|started| {
            gpui::canvas(
                |_, _, _| (),
                move |_, _, _, _| {
                    println!(
                        "first_paint_ms={:.3}",
                        started.elapsed().as_secs_f64() * 1000.
                    );
                },
            )
            .absolute()
            .size(px(1.))
        });
        div()
            .id("workbench")
            .size_full()
            .relative()
            .overflow_hidden()
            .flex()
            .flex_col()
            .bg(if opaque {
                theme.rail
            } else {
                theme.base.opacity(self.settings.opacity)
            })
            .text_color(theme.text)
            .text_size(px(13.))
            .track_focus(&self.focus)
            .key_context("Workbench")
            .on_key_down(cx.listener(Self::key_down))
            .child(self.toolbar(window, cx))
            .child(
                div().flex_1().min_h_0().flex().child(self.rail(cx)).child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .flex()
                        .gap(px(WORKBENCH_GAP))
                        .pr(px(WORKBENCH_GAP))
                        .py(px(WORKBENCH_GAP))
                        .children(left_sidebar)
                        .child(
                            div()
                                .flex_1()
                                .flex()
                                .flex_col()
                                .min_w_0()
                                .min_h_0()
                                .rounded(px(self.settings.corner_radius + 2.))
                                .overflow_hidden()
                                .border_1()
                                .border_color(theme.border)
                                .when(opaque, |body| body.bg(theme.base))
                                .child(self.tabs(cx))
                                .children(self.breadcrumbs())
                                .child(
                                    div()
                                        .min_h_0()
                                        .min_w_0()
                                        .flex_1()
                                        .pt(px(4.))
                                        .overflow_hidden()
                                        .child(editor),
                                )
                                .children(panel),
                        )
                        .children(right_sidebar)
                        .children(extension_dock),
                ),
            )
            .child(self.status(cx))
            .children(completion)
            .children(menu)
            .children(palette)
            .children(startup)
            .children(window_chrome::resize_handles(window))
    }
}

fn terminal_rows(screen: &vt100::Screen, theme: Theme) -> Vec<Div> {
    let (row_count, columns) = screen.size();
    let cursor =
        (screen.scrollback() == 0 && !screen.hide_cursor()).then(|| screen.cursor_position());
    (0..row_count)
        .map(|row| {
            let mut segments: Vec<(Hsla, Hsla, bool, String)> = Vec::new();
            for column in 0..columns {
                let Some(cell) = screen.cell(row, column) else {
                    continue;
                };
                if cell.is_wide_continuation() {
                    continue;
                }
                let mut fg = ansi_color(cell.fgcolor(), theme.text);
                let mut bg = ansi_color(cell.bgcolor(), theme.surface);
                if cell.inverse() {
                    std::mem::swap(&mut fg, &mut bg);
                }
                if cell.dim() {
                    fg = fg.opacity(0.58);
                }
                if cursor == Some((row, column)) {
                    bg = theme.selection;
                    fg = theme.text;
                }
                let glyphs = if cell.has_contents() {
                    cell.contents()
                } else {
                    " "
                };
                if let Some((previous_fg, previous_bg, bold, text)) = segments.last_mut()
                    && (*previous_fg, *previous_bg, *bold) == (fg, bg, cell.bold())
                {
                    text.push_str(glyphs);
                } else {
                    segments.push((fg, bg, cell.bold(), glyphs.to_owned()));
                }
            }
            div()
                .h(px(17.))
                .flex()
                .children(segments.into_iter().map(|(fg, bg, bold, text)| {
                    div()
                        .whitespace_nowrap()
                        .text_color(fg)
                        .bg(bg)
                        .when(bold, |row| row.font_weight(FontWeight::BOLD))
                        .child(text)
                }))
        })
        .collect()
}

fn ansi_color(color: vt100::Color, default: Hsla) -> Hsla {
    const COLORS: [u32; 16] = [
        0x1b212a, 0xe47084, 0x90c58b, 0xe5bd75, 0x83b9f4, 0xc0a1e8, 0x81c7c3, 0xbac4ce, 0x727e8b,
        0xff899c, 0xb2dca0, 0xffce89, 0x94caff, 0xcdb3ff, 0xa6eddf, 0xe8eff5,
    ];
    let pack = |r, g, b| ((r as u32) << 16) | ((g as u32) << 8) | b as u32;
    let value = match color {
        vt100::Color::Default => return default,
        vt100::Color::Rgb(r, g, b) => pack(r, g, b),
        vt100::Color::Idx(index @ 0..=15) => COLORS[index as usize],
        vt100::Color::Idx(index @ 16..=231) => {
            let index = index - 16;
            let level = |value: u8| if value == 0 { 0 } else { 55 + value * 40 };
            pack(level(index / 36), level(index / 6 % 6), level(index % 6))
        }
        vt100::Color::Idx(index) => {
            let gray = 8 + (index - 232) * 10;
            pack(gray, gray, gray)
        }
    };
    rgb(value).into()
}

fn brand_mark(size: f32) -> Div {
    div()
        .size(px(size))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(size / 4.))
        .bg(linear_gradient(
            128.,
            linear_color_stop(rgb(0xd0f78b), 0.),
            linear_color_stop(rgb(0x60d9a6), 1.),
        ))
        .child(icon("mark.svg", size * 0.56, rgb(0x162b20).into()))
}

fn rail_button(
    id: &'static str,
    title: &'static str,
    glyph: &'static str,
    selected: bool,
    theme: Theme,
    cx: &mut Context<Workbench>,
    listener: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> Stateful<Div> {
    let color = if selected { theme.accent } else { theme.muted };
    control(id, theme, cx, listener)
        .w_full()
        .h(px(54.))
        .p_0()
        .flex_col()
        .justify_center()
        .gap(px(4.))
        .text_size(px(10.))
        .text_color(color)
        .when(selected, |tile| {
            tile.bg(theme.selection)
                .border_1()
                .border_color(theme.accent.opacity(0.26))
        })
        .child(icon(glyph, 19., color))
        .child(div().whitespace_nowrap().child(title))
}

fn extension_heading(
    name: String,
    subtitle: String,
    logo: Option<ExtensionLogo>,
    theme: Theme,
) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(extension_logo(logo, theme.muted))
        .child(
            div()
                .min_w_0()
                .flex_1()
                .flex()
                .flex_col()
                .child(
                    div()
                        .line_clamp(2)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(name),
                )
                .child(
                    div()
                        .line_clamp(2)
                        .text_size(px(11.))
                        .text_color(theme.muted)
                        .child(subtitle),
                ),
        )
}

fn control(
    id: impl Into<SharedString>,
    theme: Theme,
    cx: &mut Context<Workbench>,
    listener: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> Stateful<Div> {
    div()
        .id(id.into())
        .h(px(36.))
        .rounded(px(6.))
        .px_2()
        .flex()
        .items_center()
        .gap_2()
        .cursor_pointer()
        .text_color(theme.muted)
        .hover(move |row| row.bg(theme.raised).text_color(theme.text))
        .active(move |row| row.bg(theme.selection))
        .on_click(cx.listener(move |this, _, window, cx| listener(this, window, cx)))
}

fn button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    theme: Theme,
    cx: &mut Context<Workbench>,
    listener: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> Stateful<Div> {
    control(id, theme, cx, listener).child(label.into())
}

fn action(
    id: &'static str,
    label: impl Into<SharedString>,
    command: &'static str,
    theme: Theme,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    let glyph = match command {
        "new" => Some("plus.svg"),
        "folder" => Some("folder-open.svg"),
        "open" => Some("file.svg"),
        "split" => Some("split.svg"),
        "terminal" => Some("terminal.svg"),
        "run" => Some("play.svg"),
        "git" => Some("branch.svg"),
        "problems" => Some("alert.svg"),
        "vsix" => Some("package.svg"),
        "continue" => Some("play.svg"),
        "debug_stop" => Some("stop.svg"),
        _ => None,
    };
    let label = label.into();
    control(id, theme, cx, move |this, window, cx| {
        this.execute(CommandAction::Builtin(command), window, cx)
    })
    .when_some(glyph, |row, glyph| row.child(icon(glyph, 15., theme.muted)))
    .when(!label.is_empty(), |row| row.child(label))
}
