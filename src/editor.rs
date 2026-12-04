use regex::Regex;
use ropey::Rope;
use serde::{Deserialize, Serialize};
use std::{ops::Range, path::PathBuf};
use unicode_segmentation::UnicodeSegmentation;

pub fn completion_words(doc: &Document, python: bool) -> Vec<String> {
    let caret = doc.primary().head;
    let start = doc
        .text
        .chars_at(caret)
        .reversed()
        .take_while(|ch| ch.is_alphanumeric() || *ch == '_')
        .count();
    if start == 0 {
        return Vec::new();
    }
    let prefix = doc.text.slice(caret - start..caret).to_string();
    let nearby = doc
        .text
        .slice(caret.saturating_sub(65_536)..(caret + 65_536).min(doc.text.len_chars()))
        .to_string();
    let builtins = if python {
        "abs all any ascii bin bool breakpoint bytearray bytes callable chr classmethod compile complex delattr dict dir divmod enumerate eval exec filter float format frozenset getattr globals hasattr hash help hex id input int isinstance issubclass iter len list locals map max memoryview min next object oct open ord pow print property range repr reversed round set setattr slice sorted staticmethod str sum super tuple type vars zip"
    } else {
        ""
    };
    let mut seen = std::collections::HashSet::new();
    nearby
        .split(|ch: char| !ch.is_alphanumeric() && ch != '_')
        .chain(builtins.split_whitespace())
        .filter(|word| word.starts_with(&prefix) && *word != prefix && seen.insert(*word))
        .take(20)
        .map(str::to_owned)
        .collect()
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Selection {
    pub anchor: usize,
    pub head: usize,
}

impl Selection {
    pub fn caret(at: usize) -> Self {
        Self {
            anchor: at,
            head: at,
        }
    }

    pub fn range(self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }
}

#[derive(Clone)]
struct Snapshot {
    text: Rope,
    selections: Vec<Selection>,
    revision: u64,
}

pub struct ChangeSet {
    pub previous: u64,
    pub edits: Vec<TextChange>,
    pub selections_before: Vec<WireSelection>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TextChange {
    pub range: TextRange,
    pub range_offset: usize,
    pub range_length: usize,
    pub text: String,
}

#[derive(Serialize)]
pub struct TextRange {
    pub start: TextPosition,
    pub end: TextPosition,
}

#[derive(Serialize)]
pub struct WireSelection {
    pub anchor: TextPosition,
    pub active: TextPosition,
}

#[derive(Serialize)]
pub struct TextPosition {
    pub line: usize,
    pub character: usize,
}

pub struct Document {
    pub path: Option<PathBuf>,
    pub text: Rope,
    pub selections: Vec<Selection>,
    pub version: u64,
    pub change: Option<ChangeSet>,
    pub undo_reason: Option<u8>,
    revision: u64,
    saved_revision: u64,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
}

impl Document {
    pub fn new(path: Option<PathBuf>, text: Rope) -> Self {
        Self {
            path,
            text,
            selections: vec![Selection::default()],
            version: 0,
            revision: 0,
            saved_revision: 0,
            undo: Vec::new(),
            redo: Vec::new(),
            change: None,
            undo_reason: None,
        }
    }

    pub fn dirty(&self) -> bool {
        self.revision != self.saved_revision
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn mark_saved(&mut self, revision: u64) {
        self.saved_revision = revision;
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            text: self.text.clone(),
            selections: self.selections.clone(),
            revision: self.revision,
        }
    }

    pub fn primary(&self) -> Selection {
        self.selections[0]
    }

    pub fn select(&mut self, at: usize, extend: bool, add: bool) {
        let at = at.min(self.text.len_chars());
        if add {
            self.selections.push(Selection::caret(at));
        } else if extend {
            self.selections[0].head = at;
            self.selections.truncate(1);
        } else {
            self.selections = vec![Selection::caret(at)];
        }
    }

    pub fn line_bounds(&self, line: usize) -> Range<usize> {
        let start = self.text.line_to_char(line);
        let mut end = self.text.line_to_char(line + 1);
        while end > start && matches!(self.text.char(end - 1), '\r' | '\n') {
            end -= 1;
        }
        start..end
    }

    pub fn move_horizontal(&mut self, forward: bool, extend: bool) {
        let moved = self
            .selections
            .iter()
            .map(|&selection| {
                let range = selection.range();
                let head = if !extend && !range.is_empty() {
                    if forward { range.end } else { range.start }
                } else {
                    self.grapheme_step(selection.head, forward)
                };
                Selection {
                    anchor: if extend { selection.anchor } else { head },
                    head,
                }
            })
            .collect();
        self.selections = moved;
    }

    pub fn move_word(&mut self, forward: bool, extend: bool) {
        self.selections = self
            .selections
            .iter()
            .map(|&selection| {
                let head = self.word_step(selection.head, forward);
                Selection {
                    anchor: if extend { selection.anchor } else { head },
                    head,
                }
            })
            .collect();
    }

    pub fn delete_word(&mut self, forward: bool) {
        let edits = self
            .selections
            .iter()
            .map(|&selection| {
                let mut range = selection.range();
                if range.is_empty() {
                    let adjacent = self.word_step(selection.head, forward);
                    range = adjacent.min(selection.head)..adjacent.max(selection.head);
                }
                (range, String::new())
            })
            .collect();
        self.apply(edits);
    }

    fn word_step(&self, at: usize, forward: bool) -> usize {
        let mut at = at;
        let classify = |ch: char| {
            if ch.is_whitespace() {
                0
            } else if ch.is_alphanumeric() || ch == '_' {
                1
            } else {
                2
            }
        };
        let inspect = |pos: usize| {
            if forward {
                self.text.get_char(pos)
            } else {
                pos.checked_sub(1).and_then(|pos| self.text.get_char(pos))
            }
        };
        let step = |pos: usize| if forward { pos + 1 } else { pos - 1 };
        while inspect(at).is_some_and(|ch| ch.is_whitespace()) {
            at = step(at);
        }
        if let Some(group) = inspect(at).map(classify) {
            while inspect(at).is_some_and(|ch| classify(ch) == group) {
                at = step(at);
            }
        }
        at
    }

    pub fn move_vertical(&mut self, delta: isize, extend: bool) {
        let moved = self
            .selections
            .iter()
            .map(|&selection| {
                let line = self.text.char_to_line(selection.head);
                let column = selection.head - self.text.line_to_char(line);
                let target = line
                    .saturating_add_signed(delta)
                    .min(self.text.len_lines() - 1);
                let bounds = self.line_bounds(target);
                let head = (bounds.start + column).min(bounds.end);
                Selection {
                    anchor: if extend { selection.anchor } else { head },
                    head,
                }
            })
            .collect();
        self.selections = moved;
    }

    pub fn grapheme_step(&self, at: usize, forward: bool) -> usize {
        let line = self.text.char_to_line(at);
        let start = self.text.line_to_char(line);
        let end = self.text.line_to_char(line + 1);
        if forward && at == end {
            return at;
        }
        if !forward && at == start {
            if line == 0 {
                return 0;
            }
            return self.line_bounds(line - 1).end;
        }

        let local = self.text.slice(start..end);
        if local.len_chars() > 16_384 {
            return if forward { at + 1 } else { at - 1 };
        }
        let content = local.to_string();
        let column = local.char_to_byte(at - start);
        let index = if forward {
            content
                .grapheme_indices(true)
                .map(|(i, _)| i)
                .find(|&i| i > column)
                .unwrap_or(content.len())
        } else {
            content
                .grapheme_indices(true)
                .rev()
                .map(|(i, _)| i)
                .find(|&i| i < column)
                .unwrap_or(0)
        };
        start + local.byte_to_char(index)
    }

    pub fn replace_selections(&mut self, replacement: &str) {
        self.apply(
            self.selections
                .iter()
                .map(|s| (s.range(), replacement.to_owned()))
                .collect(),
        );
    }

    pub fn type_text(&mut self, text: &str) {
        let mut chars = text.chars();
        let Some(typed) = chars.next().filter(|_| chars.next().is_none()) else {
            self.replace_selections(text);
            return;
        };
        let closing = closing_for(typed);
        if closing.is_none() && !matches!(typed, ')' | ']' | '}') {
            self.replace_selections(text);
            return;
        }

        let mut ranges: Vec<Range<usize>> = self.selections.iter().map(|s| s.range()).collect();
        ranges.sort_by_key(|range| (range.start, range.end));
        let mut normalized: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
        for range in ranges {
            if let Some(previous) = normalized.last_mut()
                && (range.start < previous.end || range.start == previous.start)
            {
                previous.end = previous.end.max(range.end);
            } else {
                normalized.push(range);
            }
        }

        let mut delta = 0_isize;
        let mut edits = Vec::new();
        let mut selections = Vec::with_capacity(normalized.len());
        for range in normalized {
            let at = range.start.saturating_add_signed(delta);
            let next = self.text.get_char(range.start);
            let previous = range
                .start
                .checked_sub(1)
                .and_then(|at| self.text.get_char(at));
            let quote = closing == Some(typed);
            let escaped = quote
                && self
                    .text
                    .chars_at(range.start)
                    .reversed()
                    .take_while(|&ch| ch == '\\')
                    .count()
                    % 2
                    == 1;
            if range.is_empty() && !escaped && next == Some(typed) && (quote || closing.is_none()) {
                selections.push(Selection::caret(at + 1));
                continue;
            }
            let pair = closing.filter(|_| {
                !range.is_empty()
                    || (!escaped
                        && (!quote || previous.is_none_or(|ch| !ch.is_alphanumeric() && ch != '_'))
                        && next.is_none_or(|ch| ch.is_whitespace() || ")]},:;".contains(ch)))
            });
            let mut value = typed.to_string();
            let selected = range.end - range.start;
            let head = if let Some(closing) = pair {
                value.extend(self.text.slice(range.clone()).chars());
                value.push(closing);
                delta += 2;
                at + 1 + selected
            } else {
                delta += 1 - selected as isize;
                at + 1
            };
            selections.push(Selection {
                anchor: at + 1,
                head,
            });
            edits.push((range, value));
        }
        self.apply(edits);
        self.selections = selections;
    }

    pub fn delete(&mut self, forward: bool) {
        self.apply(
            self.selections
                .iter()
                .map(|&selection| {
                    let mut range = selection.range();
                    if range.is_empty() {
                        let adjacent = self.grapheme_step(selection.head, forward);
                        range = adjacent.min(selection.head)..adjacent.max(selection.head);
                        if !forward
                            && selection.head == adjacent + 1
                            && let Some(closing) =
                                self.text.get_char(adjacent).and_then(closing_for)
                            && self.text.get_char(selection.head) == Some(closing)
                        {
                            range.end += 1;
                        }
                    }
                    (range, String::new())
                })
                .collect(),
        );
    }

    pub fn apply(&mut self, mut edits: Vec<(Range<usize>, String)>) {
        edits.retain(|(r, replacement)| {
            r.start <= r.end
                && r.end <= self.text.len_chars()
                && (!r.is_empty() || !replacement.is_empty())
        });
        edits.sort_by_key(|(r, _)| (r.start, r.end));
        let mut merged: Vec<(Range<usize>, String)> = Vec::with_capacity(edits.len());
        for (range, value) in edits {
            if let Some((previous, previous_value)) = merged.last_mut()
                && (range.start < previous.end || range.start == previous.start)
            {
                previous.end = previous.end.max(range.end);
                if previous_value.is_empty() {
                    *previous_value = value;
                }
                continue;
            }
            merged.push((range, value));
        }
        if merged.is_empty() {
            return;
        }
        self.undo.push(self.snapshot());
        if self.undo.len() > 256 {
            self.undo.remove(0);
        }
        self.redo.clear();

        self.undo_reason = None;
        let to_position = |at| {
            let (line, character) = self.position(at);
            TextPosition { line, character }
        };
        self.change = Some(ChangeSet {
            previous: self.version,
            selections_before: self
                .selections
                .iter()
                .map(|selection| WireSelection {
                    anchor: to_position(selection.anchor),
                    active: to_position(selection.head),
                })
                .collect(),
            edits: merged
                .iter()
                .map(|(range, text)| {
                    let start = self.to_utf16(range.start);
                    TextChange {
                        range: TextRange {
                            start: to_position(range.start),
                            end: to_position(range.end),
                        },
                        range_offset: start,
                        range_length: self.to_utf16(range.end) - start,
                        text: text.clone(),
                    }
                })
                .collect(),
        });
        let mut delta = 0_isize;
        let mut selections = Vec::with_capacity(merged.len());
        for (range, value) in &merged {
            let inserted = value.chars().count();
            selections.push(Selection::caret(
                range.start.saturating_add_signed(delta) + inserted,
            ));
            delta += inserted as isize - (range.end - range.start) as isize;
        }
        for (range, value) in merged.into_iter().rev() {
            self.text.remove(range.clone());
            self.text.insert(range.start, &value);
        }
        self.selections = selections;
        self.version += 1;
        self.revision = self.version;
    }

    pub fn undo(&mut self, redo: bool) {
        let snapshot = self.snapshot();
        let next = if redo {
            self.redo.pop().inspect(|_| self.undo.push(snapshot))
        } else {
            self.undo.pop().inspect(|_| self.redo.push(snapshot))
        };
        if let Some(next) = next {
            self.change = None;
            self.undo_reason = Some(if redo { 2 } else { 1 });
            self.text = next.text;
            self.selections = next.selections;
            self.revision = next.revision;
            self.version += 1;
        }
    }

    pub fn find(&self, regex: &Regex, from: usize) -> Option<Range<usize>> {
        let text = self.text.to_string();
        let from = self.text.char_to_byte(from.min(self.text.len_chars()));
        let found = regex.find_at(&text, from).or_else(|| regex.find(&text))?;
        Some(self.text.byte_to_char(found.start())..self.text.byte_to_char(found.end()))
    }

    pub fn replace_all(&mut self, regex: &Regex, replacement: &str) -> usize {
        let text = self.text.to_string();
        let edits: Vec<_> = regex
            .captures_iter(&text)
            .map(|capture| {
                let found = capture.get(0).expect("regex match");
                let mut value = String::new();
                capture.expand(replacement, &mut value);
                (
                    self.text.byte_to_char(found.start())..self.text.byte_to_char(found.end()),
                    value,
                )
            })
            .collect();
        let count = edits.len();
        self.apply(edits);
        count
    }

    pub fn from_utf16(&self, offset: usize) -> usize {
        self.text
            .utf16_cu_to_char(offset.min(self.text.len_utf16_cu()))
    }

    pub fn to_utf16(&self, offset: usize) -> usize {
        self.text.char_to_utf16_cu(offset)
    }

    pub fn position(&self, offset: usize) -> (usize, usize) {
        let line = self.text.char_to_line(offset);
        let column = self.to_utf16(offset) - self.to_utf16(self.text.line_to_char(line));
        (line, column)
    }

    pub fn offset(&self, line: usize, column: usize) -> usize {
        let bounds = self.line_bounds(line.min(self.text.len_lines() - 1));
        self.from_utf16(self.to_utf16(bounds.start).saturating_add(column))
            .min(bounds.end)
    }
}

fn closing_for(open: char) -> Option<char> {
    Some(match open {
        '(' => ')',
        '[' => ']',
        '{' => '}',
        '"' | '\'' | '`' => open,
        _ => return None,
    })
}
