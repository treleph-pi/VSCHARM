use ropey::Rope;
use std::{ops::Range, sync::OnceLock};
use tree_sitter::{Language, Parser, Query, QueryCursor, StreamingIterator, Tree};

pub fn language(path: Option<&std::path::Path>) -> &'static str {
    match path.and_then(|p| p.extension()).and_then(|s| s.to_str()) {
        Some("rs") => "rust",
        Some("json" | "jsonc") => "json",
        Some("js" | "mjs" | "cjs") => "javascript",
        Some("jsx") => "javascriptreact",
        Some("ts" | "mts" | "cts") => "typescript",
        Some("tsx") => "typescriptreact",
        Some("py") => "python",
        Some("md") => "markdown",
        Some("toml") => "toml",
        Some("html" | "htm") => "html",
        Some("xml" | "svg") => "xml",
        Some("css") => "css",
        Some("sh") => "shellscript",
        _ => "plaintext",
    }
}

pub struct Syntax {
    tree: Tree,
    query: Query,
}

impl Syntax {
    pub fn parse(language: &str, text: &Rope) -> Option<Self> {
        let (grammar, highlights): (Language, &str) = match language {
            "rust" => (
                tree_sitter_rust::LANGUAGE.into(),
                tree_sitter_rust::HIGHLIGHTS_QUERY,
            ),
            "json" => (
                tree_sitter_json::LANGUAGE.into(),
                tree_sitter_json::HIGHLIGHTS_QUERY,
            ),
            "javascript" | "javascriptreact" => (
                tree_sitter_javascript::LANGUAGE.into(),
                tree_sitter_javascript::HIGHLIGHT_QUERY,
            ),
            "typescript" => (
                tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
                typescript_query(false),
            ),
            "typescriptreact" => (
                tree_sitter_typescript::LANGUAGE_TSX.into(),
                typescript_query(true),
            ),
            "python" => (
                tree_sitter_python::LANGUAGE.into(),
                tree_sitter_python::HIGHLIGHTS_QUERY,
            ),
            "html" => (
                tree_sitter_html::LANGUAGE.into(),
                tree_sitter_html::HIGHLIGHTS_QUERY,
            ),
            "css" => (
                tree_sitter_css::LANGUAGE.into(),
                tree_sitter_css::HIGHLIGHTS_QUERY,
            ),
            _ => return None,
        };
        let mut parser = Parser::new();
        parser.set_language(&grammar).ok()?;
        let tree = parser.parse_with_options(
            &mut |byte, _| {
                if byte >= text.len_bytes() {
                    return &[] as &[u8];
                }
                let (chunk, start, _, _) = text.chunk_at_byte(byte);
                &chunk.as_bytes()[byte - start..]
            },
            None,
            None,
        )?;
        Some(Self {
            tree,
            query: Query::new(&grammar, highlights).ok()?,
        })
    }

    pub fn spans(&self, text: &Rope, bytes: Range<usize>) -> Vec<(Range<usize>, &str)> {
        let mut cursor = QueryCursor::new();
        cursor.set_byte_range(bytes);
        let mut captures = cursor.captures(
            &self.query,
            self.tree.root_node(),
            |node: tree_sitter::Node| {
                let slice = text.byte_slice(node.byte_range());
                slice.chunks().map(str::as_bytes)
            },
        );
        let mut spans = Vec::new();
        while let Some((found, index)) = captures.next() {
            let capture = found.captures[*index];
            spans.push((
                capture.node.byte_range(),
                self.query.capture_names()[capture.index as usize],
            ));
        }
        spans
    }

    pub fn fold(&self, row: usize, text: &Rope) -> Option<usize> {
        self.folds(text, row..row.saturating_add(1))
            .into_iter()
            .map(|(_, end)| end)
            .max()
    }

    pub fn folds(&self, text: &Rope, rows: Range<usize>) -> Vec<(usize, usize)> {
        let mut cursor = self.tree.walk();
        let mut result = Vec::new();
        loop {
            let node = cursor.node();
            let start = text.byte_to_line(node.start_byte().min(text.len_bytes()));
            let end = text.byte_to_line(node.end_byte().min(text.len_bytes()));
            let intersects = start < rows.end && end >= rows.start;
            if intersects
                && rows.contains(&start)
                && end > start + 1
                && matches!(
                    node.kind(),
                    "block"
                        | "object"
                        | "array"
                        | "declaration_list"
                        | "block_comment"
                        | "class_body"
                        | "statement_block"
                        | "element"
                        | "function_definition"
                        | "class_definition"
                        | "rule_set"
                )
            {
                result.push((start, end));
            }
            if intersects && cursor.goto_first_child() {
                continue;
            }
            loop {
                if cursor.goto_next_sibling() {
                    break;
                }
                if !cursor.goto_parent() {
                    return result;
                }
            }
        }
    }
}

fn typescript_query(jsx: bool) -> &'static str {
    static TS: OnceLock<String> = OnceLock::new();
    static TSX: OnceLock<String> = OnceLock::new();
    let cache = if jsx { &TSX } else { &TS };
    cache.get_or_init(|| {
        let common = r#"
          ["const" "let" "var" "function" "return" "class" "new" "if" "else" "await" "import" "from" "throw"] @keyword
          [(string) (template_string) (regex)] @string
          (number) @number
          (comment) @comment
          [(true) (false) (null)] @constant
          (function_declaration name: (identifier) @function)
          (property_identifier) @property
          (call_expression function: (identifier) @function)
        "#;
        let mut query = [tree_sitter_typescript::HIGHLIGHTS_QUERY, common].join("
");
        if jsx {
            query.push_str(r#"
              (jsx_opening_element name: (identifier) @tag)
              (jsx_closing_element name: (identifier) @tag)
              (jsx_self_closing_element name: (identifier) @tag)
            "#);
        }
        query
    })
}
