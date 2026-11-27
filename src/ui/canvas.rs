use super::{Tab, Workbench, view::Theme};
use gpui::{
    App, Bounds, ContentMask, Context, ElementInputHandler, Font, Hsla, IntoElement, MouseButton,
    Pixels, Point, ShapedLine, Styled, TextRun, Window, canvas, div, fill, font, point, prelude::*,
    px, size,
};
use std::{
    collections::HashMap,
    ops::Range,
    time::{Duration, Instant},
};

const GUTTER: Pixels = px(65.);
const MINI_WIDTH: Pixels = px(70.);
const MAX_LINE_CHARS: usize = 8192;
const CARET_TRAVEL: Duration = Duration::from_millis(85);

pub(super) struct CaretMotion {
    line: usize,
    version: u64,
    from: Pixels,
    to: Pixels,
    started: Instant,
}

impl CaretMotion {
    fn position(&self, now: Instant) -> Pixels {
        let fraction =
            (now.duration_since(self.started).as_secs_f32() / CARET_TRAVEL.as_secs_f32()).min(1.);
        self.to + (self.from - self.to) * (1. - fraction).powi(3)
    }

    fn update(tab: &mut Tab, geometry: &Geometry, enabled: bool) -> Option<Pixels> {
        let head = tab.document.primary().head;
        let line = tab.document.text.char_to_line(head);
        let version = tab.document.version;
        let Some((to, _)) = geometry.caret_x(head, line).filter(|_| enabled) else {
            tab.caret_motion = None;
            return None;
        };
        let now = Instant::now();
        let motion = tab.caret_motion.get_or_insert(Self {
            line,
            version,
            from: to,
            to,
            started: now,
        });
        if motion.line != line || motion.to != to {
            let current = motion.position(now);
            let from = if motion.line == line
                && motion.version != version
                && (current - to).abs() <= px(48.)
            {
                current
            } else {
                to
            };
            *motion = Self {
                line,
                version,
                from,
                to,
                started: now,
            };
        }
        motion.version = version;
        (motion.from != motion.to && now.duration_since(motion.started) < CARET_TRAVEL)
            .then(|| motion.position(now))
    }
}

struct Row {
    line: usize,
    chars: Range<usize>,
    display_offsets: Vec<usize>,
    shape: ShapedLine,
    number: ShapedLine,
    y: Pixels,
    foldable: bool,
    folded: bool,
    problem: bool,
    breakpoint: bool,
}

impl Row {
    fn x(&self, index: usize) -> Pixels {
        let column = index
            .saturating_sub(self.chars.start)
            .min(self.display_offsets.len() - 1);
        self.shape.x_for_index(self.display_offsets[column])
    }

    fn at(&self, x: Pixels) -> usize {
        let byte = self.shape.closest_index_for_x(x);
        let column = match self.display_offsets.binary_search(&byte) {
            Ok(column) => column,
            Err(column) => column.saturating_sub(1),
        };
        self.chars.start + column
    }
}

#[derive(Default)]
pub struct Geometry {
    pub bounds: Bounds<Pixels>,
    rows: Vec<Row>,
    height: Pixels,
    x_scroll: Pixels,
    scroll: Pixels,
    mini: bool,
}

impl Geometry {
    pub fn at(&self, position: Point<Pixels>) -> Option<usize> {
        let row = self.row(position.y)?;
        Some(row.at(position.x - self.bounds.left() - GUTTER + self.x_scroll))
    }

    fn row(&self, y: Pixels) -> Option<&Row> {
        self.rows
            .iter()
            .find(|row| y >= row.y && y < row.y + self.height)
            .or_else(|| {
                if y < self.bounds.top() {
                    self.rows.first()
                } else {
                    self.rows.last()
                }
            })
    }

    pub fn line_at(&self, y: Pixels) -> Option<usize> {
        self.row(y).map(|row| row.line)
    }

    pub fn is_gutter(&self, x: Pixels) -> bool {
        x < self.bounds.left() + GUTTER - px(7.)
    }

    pub fn is_minimap(&self, x: Pixels) -> bool {
        self.mini && x >= self.bounds.right() - MINI_WIDTH
    }

    pub fn caret_x(&self, caret: usize, row: usize) -> Option<(Pixels, Pixels)> {
        let row = self
            .rows
            .iter()
            .find(|value| value.line == row && caret <= value.chars.end)?;
        Some((
            row.x(caret),
            self.bounds.size.width - GUTTER - if self.mini { MINI_WIDTH } else { px(0.) },
        ))
    }

    pub fn range_bounds(&self, range: Range<usize>) -> Option<Bounds<Pixels>> {
        let row = self
            .rows
            .iter()
            .find(|row| row.chars.contains(&range.start) || row.chars.end == range.start)?;
        let x = self.bounds.left() + GUTTER - self.x_scroll;
        Some(Bounds::new(
            point(x + row.x(range.start), row.y),
            size(
                (row.x(range.end) - row.x(range.start)).max(px(1.)),
                self.height,
            ),
        ))
    }
}

pub fn pane(id: u64, cx: &mut Context<Workbench>) -> impl IntoElement {
    let prepare = cx.entity();
    let main = prepare.clone();
    div()
        .id(("editor-pane", id))
        .size_full()
        .min_h_0()
        .min_w_0()
        .overflow_hidden()
        .cursor(gpui::CursorStyle::IBeam)
        .on_scroll_wheel(
            cx.listener(move |this, event: &gpui::ScrollWheelEvent, window, cx| {
                let height = px(this.settings.font_size + 9.);
                if let Some(index) = this.tab_index(id) {
                    let tab = &mut this.tabs[index];
                    let delta = event.delta.pixel_delta(height * 3.);
                    let max = (height * tab.line_count() as f32 - tab.layout.bounds.size.height
                        + height * 2.)
                        .max(px(0.));
                    if event.modifiers.shift {
                        tab.x_scroll = (tab.x_scroll - delta.y - delta.x).max(px(0.));
                    } else {
                        if this.settings.animations && !event.delta.precise() && delta.y != px(0.) {
                            let current_target =
                                tab.scroll_target.map_or(tab.scroll, |(goal, _)| goal);
                            let start = tab.scroll_target.is_none();
                            tab.scroll_target = Some((
                                (current_target - delta.y).clamp(px(0.), max),
                                Instant::now(),
                            ));
                            if start {
                                cx.on_next_frame(window, move |this, window, cx| {
                                    this.scroll_tick(id, window, cx)
                                });
                            }
                        } else {
                            tab.scroll_target = None;
                            tab.scroll = (tab.scroll - delta.y).clamp(px(0.), max);
                        }
                        tab.x_scroll = (tab.x_scroll - delta.x).max(px(0.));
                    }
                    cx.stop_propagation();
                    cx.notify();
                }
            }),
        )
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                this.editor_mouse(id, event, window, cx);
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                if this.active != id {
                    this.activate_tab(id, window, cx);
                }
                this.context_menu = Some(event.position);
                cx.notify();
            }),
        )
        .on_mouse_move(
            cx.listener(move |this, event: &gpui::MouseMoveEvent, window, cx| {
                if this.active == id
                    && this.selecting
                    && let Some(tab) = this.active_mut()
                    && let Some(at) = tab.layout.at(event.position)
                {
                    tab.document.select(at, true, false);
                    this.queue_sync(window, cx);
                    cx.notify();
                }
            }),
        )
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|this, _, _, _| this.selecting = false),
        )
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(|this, _, _, _| this.selecting = false),
        )
        .child(
            canvas(
                move |bounds, window, cx| {
                    let editor = prepare.read(cx);
                    let tab = &editor.tabs[editor.tab_index(id).unwrap()];
                    let state = PaintState {
                        theme: editor.colors(),
                        text: tab.document.text.clone(),
                        selections: tab.document.selections.clone(),
                        active: tab.id == editor.active,
                        focus: editor.focus.clone(),
                        animations: editor.settings.animations,
                        prompt: editor.prompt.is_some(),
                        cursor_on: !editor.settings.animations
                            || (tab.changed_at.elapsed().as_millis() / 550).is_multiple_of(2),
                        line_count: tab.line_count(),
                        folds: tab.folds.clone(),
                    };
                    (prepare_geometry(editor, tab, bounds, window), state)
                },
                move |bounds, (geometry, state), window, cx| {
                    if state.active && !state.prompt {
                        window.handle_input(
                            &state.focus,
                            ElementInputHandler::new(bounds, main.clone()),
                            cx,
                        );
                    }
                    let animate = state.animations
                        && state.active
                        && !state.prompt
                        && state.focus.is_focused(window);
                    let animated_x = main.update(cx, |editor, _| {
                        let index = editor.tab_index(id).unwrap();
                        CaretMotion::update(&mut editor.tabs[index], &geometry, animate)
                    });
                    if animated_x.is_some() {
                        window.request_animation_frame();
                    }
                    paint_geometry(&state, &geometry, animated_x, window, cx);
                    main.update(cx, |editor, _| {
                        if state.active
                            && let Some(started) = editor.document_probe.take()
                        {
                            println!(
                                "first_document_ms={:.3}",
                                started.elapsed().as_secs_f64() * 1000.
                            );
                        }
                        if let Some(index) = editor.tab_index(id) {
                            editor.tabs[index].layout = geometry;
                        }
                    });
                },
            )
            .size_full(),
        )
}

fn prepare_geometry(
    editor: &Workbench,
    tab: &Tab,
    bounds: Bounds<Pixels>,
    window: &mut Window,
) -> Geometry {
    let theme = editor.colors();
    let height = px(editor.settings.font_size + 9.);
    let mut geometry = Geometry {
        bounds,
        height,
        scroll: tab.scroll,
        x_scroll: tab.x_scroll,
        mini: editor.minimap && bounds.size.width > px(370.),
        ..Default::default()
    };
    let max = (height * tab.line_count() as f32 - bounds.size.height + height * 2.).max(px(0.));
    geometry.scroll = geometry.scroll.min(max);
    let first = (geometry.scroll / height).floor() as usize;
    let end = (first + (bounds.size.height / height).ceil() as usize + 2).min(tab.line_count());
    let text = &tab.document.text;
    let actual_first = tab.line_at(first);
    let actual_end = if end <= first {
        actual_first
    } else {
        tab.line_at(end - 1)
    };
    let spans = tab
        .syntax
        .as_ref()
        .map(|syntax| {
            syntax.spans(
                text,
                text.line_to_byte(actual_first)..text.line_to_byte(actual_end + 1),
            )
        })
        .unwrap_or_default();
    let folds: HashMap<_, _> = tab
        .syntax
        .as_ref()
        .map(|syntax| syntax.folds(text, actual_first..actual_end + 1))
        .unwrap_or_default()
        .into_iter()
        .collect();
    let uri = editor.tab_uri(tab);
    let diagnostics: Vec<_> = editor
        .diagnostics
        .values()
        .flatten()
        .filter_map(|(key, value)| (key == &uri).then_some(value))
        .collect();
    let breaks = tab
        .document
        .path
        .as_ref()
        .and_then(|path| editor.breakpoints.get(path));
    let font = font(editor.settings.font_family.clone());
    for index in first..end {
        let line = tab.line_at(index);
        let y = bounds.top() + height * index as f32 - geometry.scroll;
        let mut chars = tab.document.line_bounds(line);
        chars.end = chars.end.min(chars.start + MAX_LINE_CHARS);
        let slice = text.slice(chars.clone());
        let byte = text.char_to_byte(chars.start);
        let mut display = String::with_capacity(slice.len_bytes());
        let mut offsets = Vec::with_capacity(slice.len_chars() + 1);
        let mut current = 0;
        let mut column = 0;
        let mut runs: Vec<TextRun> = Vec::new();
        let mut highlights = Vec::new();
        for (range, name) in &spans {
            if range.start < byte + slice.len_bytes() && range.end > byte {
                highlights.push((range, *name));
            }
        }
        let textmate = tab.textmate.get(line).map(|tokens| {
            tokens
                .iter()
                .map(|(start, end, scope)| {
                    let start = text.char_to_byte(tab.document.offset(line, *start));
                    let end = text.char_to_byte(tab.document.offset(line, *end));
                    (start..end, scope.as_str())
                })
                .collect::<Vec<_>>()
        });
        highlights.sort_by_key(|(range, _)| range.end - range.start);
        for ch in slice.chars() {
            offsets.push(display.len());
            let color = textmate
                .as_ref()
                .and_then(|items| {
                    items.iter().find_map(|(range, scope)| {
                        range
                            .contains(&(byte + current))
                            .then(|| theme.textmate(scope))
                    })
                })
                .or_else(|| {
                    highlights.iter().find_map(|(range, name)| {
                        range
                            .contains(&(byte + current))
                            .then(|| theme.syntax(name))
                    })
                })
                .unwrap_or(theme.text);
            current += ch.len_utf8();
            let previous = display.len();
            if ch == '\t' {
                let spaces = 4 - column % 4;
                display.extend(std::iter::repeat_n(' ', spaces));
                column += spaces;
            } else {
                display.push(ch);
                column += 1;
            }
            let len = display.len() - previous;
            if let Some(run) = runs.last_mut()
                && run.color == color
            {
                run.len += len;
            } else {
                runs.push(text_run(&font, len, color));
            }
        }
        offsets.push(display.len());
        let folded = tab.folds.iter().any(|&(start, _)| start == line);
        if folded {
            let marker = "  …";
            display.push_str(marker);
            runs.push(text_run(&font, marker.len(), theme.accent));
        }
        let shape = window.text_system().shape_line(
            display.into(),
            px(editor.settings.font_size),
            &runs,
            None,
        );
        let problem = diagnostics.iter().any(|item| {
            item.pointer("/range/start/line")
                .and_then(serde_json::Value::as_u64)
                .is_some_and(|row| row as usize == line)
        });
        let breakpoint = breaks.is_some_and(|rows| rows.contains(&line));
        let label = format!("{}", line + 1);
        let number = window.text_system().shape_line(
            label.clone().into(),
            px(editor.settings.font_size - 2.),
            &[text_run(
                &font,
                label.len(),
                if problem { theme.danger } else { theme.subtle },
            )],
            None,
        );
        geometry.rows.push(Row {
            line,
            chars,
            display_offsets: offsets,
            shape,
            number,
            y,
            foldable: folds.contains_key(&line),
            folded,
            problem,
            breakpoint,
        });
    }
    geometry
}

fn text_run(font: &Font, len: usize, color: Hsla) -> TextRun {
    TextRun {
        len,
        font: font.clone(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    }
}

fn rect(window: &mut Window, x: Pixels, y: Pixels, width: Pixels, height: Pixels, color: Hsla) {
    if width > px(0.) && height > px(0.) {
        window.paint_quad(fill(Bounds::new(point(x, y), size(width, height)), color));
    }
}

struct PaintState {
    theme: Theme,
    text: ropey::Rope,
    selections: Vec<vela_editor::editor::Selection>,
    active: bool,
    focus: gpui::FocusHandle,
    prompt: bool,
    cursor_on: bool,
    animations: bool,
    line_count: usize,
    folds: Vec<(usize, usize)>,
}

fn paint_geometry(
    state: &PaintState,
    geometry: &Geometry,
    animated_x: Option<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let theme = state.theme;
    let bounds = geometry.bounds;
    let left = bounds.left() + GUTTER;
    let right = bounds.right() - if geometry.mini { MINI_WIDTH } else { px(0.) };
    let text_width = (right - left).max(px(0.));
    let focus = state.active && state.focus.is_focused(window) && !state.prompt;
    let caret_row = state.text.char_to_line(state.selections[0].head);
    let cursor_on = state.cursor_on;
    for row in &geometry.rows {
        if row.line == caret_row && state.active {
            rect(
                window,
                bounds.left(),
                row.y,
                (right - bounds.left()).max(px(0.)),
                geometry.height,
                theme.line,
            );
        }
        let origin = point(bounds.left() + px(46.) - row.number.width, row.y);
        let _ = row.number.paint(origin, geometry.height, window, cx);
        if row.breakpoint {
            rect(
                window,
                bounds.left() + px(7.),
                row.y + px(8.),
                px(7.),
                px(7.),
                theme.danger,
            );
        }
        if row.foldable || row.folded {
            let glyph = if row.folded { "›" } else { "⌄" };
            let run = text_run(&font("monospace"), glyph.len(), theme.subtle);
            let mark = window
                .text_system()
                .shape_line(glyph.into(), px(13.), &[run], None);
            let _ = mark.paint(
                point(bounds.left() + px(50.), row.y),
                geometry.height,
                window,
                cx,
            );
        }
    }
    let text_clip = Bounds::new(
        point(left, bounds.top()),
        size(text_width, bounds.size.height),
    );
    window.with_content_mask(Some(ContentMask { bounds: text_clip }), |window| {
        for row in &geometry.rows {
            let x = left - geometry.x_scroll;
            for (index, selection) in state.selections.iter().enumerate() {
                let range = selection.range();
                if range.start <= row.chars.end && range.end >= row.chars.start && !range.is_empty()
                {
                    let start = row.x(range.start.max(row.chars.start));
                    let end = row.x(range.end);
                    if end > start || range.end > row.chars.end {
                        rect(
                            window,
                            x + start,
                            row.y + px(1.),
                            (end - start)
                                + if range.end > row.chars.end {
                                    px(7.)
                                } else {
                                    px(0.)
                                },
                            geometry.height - px(2.),
                            theme.selection,
                        );
                    }
                }
                if focus
                    && cursor_on
                    && selection.head >= row.chars.start
                    && selection.head <= row.chars.end
                {
                    let caret_x = if index == 0 { animated_x } else { None }
                        .unwrap_or_else(|| row.x(selection.head));
                    rect(
                        window,
                        x + caret_x,
                        row.y + px(3.),
                        px(1.5),
                        geometry.height - px(6.),
                        theme.accent,
                    );
                }
            }
            let _ = row
                .shape
                .paint(point(x, row.y), geometry.height, window, cx);
            if row.problem {
                rect(
                    window,
                    x,
                    row.y + geometry.height - px(2.),
                    row.shape.width.max(px(10.)),
                    px(1.),
                    theme.danger.opacity(0.8),
                );
            }
        }
    });
    if geometry.mini && geometry.bounds.size.height >= px(25.) {
        paint_minimap(state, geometry, window);
    }
}

fn paint_minimap(state: &PaintState, geometry: &Geometry, window: &mut Window) {
    let bounds = geometry.bounds;
    let theme = state.theme;
    let left = bounds.right() - MINI_WIDTH;
    rect(
        window,
        left,
        bounds.top(),
        MINI_WIDTH,
        bounds.size.height,
        theme.surface,
    );
    rect(
        window,
        left,
        bounds.top(),
        px(1.),
        bounds.size.height,
        theme.border,
    );
    let height = f32::from(bounds.size.height);
    let count = state.line_count;
    let rows = count.min((height / 2.).floor() as usize).max(1);
    let stride = 2.;
    for i in 0..rows {
        let line = state.text.line(
            super::visible_line(&state.folds, i * count / rows).min(state.text.len_lines() - 1),
        );
        let indent = line
            .chars()
            .take(22)
            .take_while(|&ch| ch == '\t' || ch == ' ')
            .count();
        let width = line.len_chars().saturating_sub(indent).min(56 - indent);
        if width < 2 {
            continue;
        }
        let color = match line.get_char(indent) {
            Some('/' | '#') => theme.subtle.opacity(0.32),
            Some('"' | '\'') => theme.string.opacity(0.42),
            _ => theme.text.opacity(0.25),
        };
        rect(
            window,
            left + px(7. + indent as f32),
            bounds.top() + px(i as f32 * stride),
            px(width as f32),
            px(1.),
            color,
        );
    }
    let viewport_top = (geometry.scroll / geometry.height) * rows as f32 / count as f32 * stride;
    let visible = (bounds.size.height / geometry.height) * rows as f32 / count as f32 * stride;
    rect(
        window,
        left + px(2.),
        bounds.top() + px(viewport_top),
        MINI_WIDTH - px(4.),
        px(visible.max(5.)).min((bounds.size.height - px(viewport_top)).max(px(0.))),
        theme.accent.opacity(0.13),
    );
}

impl Workbench {
    fn scroll_tick(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index(id) else {
            return;
        };
        let tab = &mut self.tabs[index];
        let Some((target, last)) = tab.scroll_target else {
            return;
        };
        let now = Instant::now();
        let delta = target - tab.scroll;
        if f32::from(delta).abs() < 0.6 || !self.settings.animations {
            tab.scroll = target;
            tab.scroll_target = None;
        } else {
            let elapsed = now.duration_since(last).as_secs_f32().clamp(0.004, 0.1);
            tab.scroll += delta * (1. - (-elapsed / 0.032).exp());
            tab.scroll_target = Some((target, now));
            cx.on_next_frame(window, move |this, window, cx| {
                this.scroll_tick(id, window, cx)
            });
        }
        cx.notify();
    }

    fn editor_mouse(
        &mut self,
        id: u64,
        event: &gpui::MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.prompt.is_some() {
            return;
        }
        self.context_menu = None;
        if self.active != id {
            self.activate_tab(id, window, cx);
        }
        self.focus(window, cx);
        let height = px(self.settings.font_size + 9.);
        let Some(tab) = self.active_mut() else {
            return;
        };
        let position = event.position;
        tab.scroll_target = None;
        if tab.layout.is_minimap(position.x) {
            let rows = tab
                .line_count()
                .min((f32::from(tab.layout.bounds.size.height) / 2.).floor() as usize)
                .max(1);
            let ratio =
                ((position.y - tab.layout.bounds.top()) / px(rows as f32 * 2.)).clamp(0., 1.);
            let max = (height * tab.line_count() as f32 - tab.layout.bounds.size.height
                + height * 2.)
                .max(px(0.));
            tab.scroll = (height * (ratio * tab.line_count() as f32)
                - tab.layout.bounds.size.height / 2.)
                .clamp(px(0.), max);
        } else if tab.layout.is_gutter(position.x) {
            if let Some(line) = tab.layout.line_at(position.y) {
                if position.x < tab.layout.bounds.left() + px(18.) {
                    self.toggle_breakpoint(line, cx);
                } else {
                    self.fold_row(id, line, cx);
                }
            }
        } else if let Some(at) = tab.layout.at(position) {
            tab.document
                .select(at, event.modifiers.shift, event.modifiers.alt);
            if event.click_count == 2 {
                let bounds = tab.document.line_bounds(tab.document.text.char_to_line(at));
                let mut start = at;
                let mut end = at;
                let word = |ch: char| ch.is_alphanumeric() || ch == '_';
                while start > bounds.start && word(tab.document.text.char(start - 1)) {
                    start -= 1;
                }
                while end < bounds.end && word(tab.document.text.char(end)) {
                    end += 1;
                }
                tab.document.select(start, false, false);
                tab.document.select(end, true, false);
            }
            tab.changed_at = Instant::now();
            self.selecting = !event.modifiers.alt;
            self.queue_sync(window, cx);
            self.queue_session(window, cx);
        }
        cx.notify();
    }
}

pub fn prompt_input(cx: &mut Context<Workbench>) -> impl IntoElement {
    let editor = cx.entity();
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            let focus = editor.read(cx).focus.clone();
            window.handle_input(&focus, ElementInputHandler::new(bounds, editor.clone()), cx);
        },
    )
    .absolute()
    .size_full()
}
