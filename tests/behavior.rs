use regex::Regex;
use ropey::Rope;
use serde_json::{Value, json};
use std::{
    fs,
    io::{Cursor, Write},
    path::Path,
    time::{Duration, Instant},
};
use vela_editor::{
    editor::{Document, Selection},
    extensions::{CatalogPage, Host, HostEvent, Store, search_catalog},
    services::protocol::{read_message, write_message},
    syntax::Syntax,
    workspace::{self, SavedDocument, Session},
};

#[test]
fn completions_include_document_identifiers_and_python_builtins() {
    let source = "def handle_request():\n    pass\nha";
    let mut document = Document::new(None, Rope::from_str(source));
    document.selections = vec![Selection::caret(source.chars().count())];
    let items = vela_editor::editor::completion_words(&document, true);
    assert_eq!(items, ["handle_request", "hasattr", "hash"]);
    assert_eq!(
        vela_editor::editor::completion_words(&document, false),
        ["handle_request"]
    );
}

#[test]
fn extension_catalog_paginates_by_requested_offset() {
    let mut response = json!({
        "offset": 0,
        "totalSize": 4,
        "extensions": [
            {"namespace": "Publisher", "name": "first", "displayName": "First", "files": {"icon": "https://open-vsx.org/api/example/icon.png"}},
            {"namespace": "Publisher", "name": "second"}
        ]
    });
    let page: CatalogPage = serde_json::from_value(response.clone()).unwrap();
    assert_eq!(page.next_offset(0), Some(2));
    assert_eq!(page.next_offset(2), None);
    assert_eq!(page.extensions[0].id(), "Publisher.first");
    assert!(page.extensions[0].icon_url().is_some());
    assert!(page.extensions[1].icon_url().is_none());
    assert!(page.extensions[1].description.is_none());

    response["extensions"] = json!([]);
    let page: CatalogPage = serde_json::from_value(response).unwrap();
    assert_eq!(page.next_offset(0), None);
}

#[test]
#[ignore = "fetches the live Open VSX catalog"]
fn open_vsx_catalog_browses_multiple_pages_and_finds_extensions_by_name() {
    let first = search_catalog("", 0).unwrap();
    let offset = first.next_offset(0).unwrap();
    let second = search_catalog("", offset).unwrap();
    assert!(!second.extensions.is_empty());
    assert_ne!(first.extensions[0].id(), second.extensions[0].id());

    let matching = search_catalog("sort lines", 0).unwrap();
    assert!(
        matching
            .extensions
            .iter()
            .any(|entry| entry.id().eq_ignore_ascii_case("tyriar.sort-lines"))
    );
}

#[test]
fn multicursor_edits_round_trip_with_unicode_and_save_revision() {
    let mut document = Document::new(None, Rope::from_str("a😀\r\nbé\n"));
    assert_eq!(document.position(2), (0, 3));
    assert_eq!(document.offset(0, 2), 1);
    document.select(1, false, false);
    document.select(5, false, true);
    document.replace_selections("X");
    assert_eq!(document.text.to_string(), "aX😀\r\nbXé\n");
    assert_eq!(
        document.selections,
        vec![Selection::caret(2), Selection::caret(7)]
    );
    document.mark_saved(document.revision());
    document.undo(false);
    assert!(document.dirty());
    assert_eq!(document.text.to_string(), "a😀\r\nbé\n");
    document.undo(true);
    assert!(!document.dirty());
    document.select(3, false, false);
    document.delete(false);
    assert_eq!(document.text.to_string(), "aX\r\nbXé\n");
}

#[test]
fn regex_replacement_and_syntax_use_character_and_byte_coordinates() {
    let mut document = Document::new(
        None,
        Rope::from_str("fn café() {\n    let color = \"雪\";\n    let café2 = 42;\n}\n"),
    );
    let syntax = Syntax::parse("rust", &document.text).unwrap();
    let symbols = syntax.spans(&document.text, 0..document.text.len_bytes());
    assert!(symbols.iter().any(|(range, name)| {
        name.starts_with("string")
            && document.text.byte_slice(range.clone()).to_string() == "\"雪\""
    }));
    assert_eq!(syntax.fold(0, &document.text), Some(3));
    let regex = Regex::new("(café)([0-9]?)").unwrap();
    assert_eq!(document.find(&regex, 0), Some(3..7));
    assert_eq!(document.replace_all(&regex, "item${2}"), 2);
    assert!(document.text.to_string().contains("item2 = 42"));
    document.undo(false);
    assert!(document.text.to_string().contains("café2 = 42"));
}

#[test]
fn file_and_session_round_trip_preserve_unsaved_documents() {
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join("code.rs");
    workspace::write(&file, &Rope::from_str("let x = 1;\r\n")).unwrap();
    assert_eq!(
        workspace::read(&file).unwrap().to_string(),
        "let x = 1;\r\n"
    );
    workspace::write(&file, &Rope::from_str("let x = 2;\r\n")).unwrap();
    let session = Session {
        folder: Some(home.path().to_path_buf()),
        documents: vec![SavedDocument {
            path: Some(file.clone()),
            recovery: Some("let x = 3;\r\n".to_owned()),
            cursor: 4,
        }],
        active: 0,
        split: None,
        light: true,
        sidebar_right: true,
        ..Default::default()
    };
    session.save(home.path()).unwrap();
    let restored = Session::read(home.path());
    assert!(restored.light);
    assert!(restored.sidebar_right);
    assert_eq!(restored.documents[0].cursor, 4);
    assert_eq!(
        restored.documents[0].recovery.as_deref(),
        Some("let x = 3;\r\n")
    );
    assert_eq!(fs::read_to_string(file).unwrap(), "let x = 2;\r\n");
}

#[test]
fn framed_transport_uses_utf8_byte_lengths_and_detects_truncation() {
    let first = json!({"text": "雪⛄"});
    let second = json!({"request": "continue"});
    let mut buffer = Vec::new();
    write_message(&mut buffer, &first).unwrap();
    write_message(&mut buffer, &second).unwrap();
    let mut reader = Cursor::new(buffer.as_slice());
    assert_eq!(read_message(&mut reader).unwrap(), Some(first));
    assert_eq!(read_message(&mut reader).unwrap(), Some(second));
    assert_eq!(read_message(&mut reader).unwrap(), None);
    let mut missing_byte = Cursor::new(&buffer[..buffer.len() - 1]);
    assert!(read_message(&mut missing_byte).unwrap().is_some());
    assert!(read_message(&mut missing_byte).is_err());
}

fn package(file: &Path, manifest: &Value, extra: &[(&str, &str)]) {
    let mut zip = zip::ZipWriter::new(fs::File::create(file).unwrap());
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file("extension/package.json", options).unwrap();
    zip.write_all(manifest.to_string().as_bytes()).unwrap();
    for &(name, content) in extra {
        zip.start_file(name, options).unwrap();
        zip.write_all(content.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
}

#[test]
fn vsix_update_preserves_disabled_state_and_failed_update_preserves_old_version() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store(dir.path().join("extensions"));
    let archive = dir.path().join("test.vsix");
    let mut manifest = json!({"publisher": "Example", "name": "Package", "version": "1.0.0"});
    package(&archive, &manifest, &[("extension/notice.txt", "first")]);
    store.install_vsix(&archive).unwrap();
    store.set_enabled("Example.Package", false).unwrap();
    manifest["version"] = json!("2.0.0");
    package(
        &archive,
        &manifest,
        &[("extension/../../outside.txt", "invalid")],
    );
    assert!(store.install_vsix(&archive).is_err());
    assert_eq!(store.list()[0].manifest.version, "1.0.0");
    assert!(!dir.path().join("outside.txt").exists());
    package(&archive, &manifest, &[("extension/notice.txt", "second")]);
    store.install_vsix(&archive).unwrap();
    let item = &store.list()[0];
    assert_eq!(item.manifest.version, "2.0.0");
    assert!(!item.enabled);
    assert_eq!(
        fs::read_to_string(item.path.join("notice.txt")).unwrap(),
        "second"
    );
    store.set_enabled("example.package", true).unwrap();
    assert!(store.list()[0].enabled);
    store.remove("Example.Package").unwrap();
    assert!(store.list().is_empty());
}

struct RunningHost {
    host: Host,
    events: async_channel::Receiver<HostEvent>,
}

impl RunningHost {
    fn start(store: &Store, dir: &Path) -> Self {
        let (sender, events) = async_channel::bounded(64);
        let host = Host::start(store, Some(dir), sender).unwrap();
        let app = Self { host, events };
        app.event("ready");
        app
    }

    fn event(&self, method: &str) -> Value {
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline {
            match self.events.try_recv() {
                Ok(HostEvent::Message(value)) if value["method"] == method => return value,
                Ok(HostEvent::Message(value)) => {
                    assert!(
                        !matches!(
                            value["method"].as_str(),
                            Some("extension.error" | "host.error")
                        ),
                        "{value}"
                    );
                }
                Ok(HostEvent::Exit) => panic!("Host exited while waiting for {method}"),
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
        panic!("Timed out waiting for {method}")
    }

    fn open(&self, text: &str, language: &str, name: &str) {
        self.host.send("document.sync", json!({
            "uri": name, "version": 0, "text": text, "active": true, "languageId": language, "dirty": false,
            "selections": [{"anchor": {"line": 0, "character": 0}, "active": {"line": 2, "character": 6}}]
        })).unwrap();
    }
}

#[test]
fn extension_webview_resolves_on_open_and_receives_visibility_and_page_messages() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store(dir.path().join("extensions"));
    let vsix = dir.path().join("dock.vsix");
    package(
        &vsix,
        &json!({
            "publisher": "sample", "name": "dock", "version": "1.0.0", "main": "./main.cjs",
            "contributes": {"views": {"sample": [{"id": "sample.notes", "type": "webview", "name": "Notes"}]}}
        }),
        &[(
            "extension/main.cjs",
            r#"
            const { window, LogLevel, TabInputText } = require('vscode');
            exports.activate = context => {
              const output = window.createOutputChannel('Panel fixture', {log: true});
              if (!window.state.focused || output.logLevel !== LogLevel.Info ||
                  !(window.tabGroups.activeTabGroup.activeTab.input instanceof TabInputText)) {
                throw new Error('Expected an active window and text tab');
              }
              output.info('Opening panel');
              context.subscriptions.push(window.registerWebviewViewProvider('sample.notes', {
                resolveWebviewView(view) {
                  view.webview.options = { enableScripts: true };
                  view.onDidChangeVisibility(() => window.showInformationMessage('visible:' + view.visible));
                  view.webview.onDidReceiveMessage(message => {
                    if (message instanceof Uint8Array) {
                      return view.webview.postMessage(message.subarray(1));
                    }
                    return window.showInformationMessage(message);
                  });
                  view.webview.html = '<h1>Notes</h1>';
                },
              }));
            };
            "#,
        )],
    );
    store.install_vsix(&vsix).unwrap();
    let app = RunningHost::start(&store, dir.path());
    app.open("notes", "plaintext", "untitled:Notes");
    app.host
        .send("window.state", json!({"focused": true}))
        .unwrap();
    app.host
        .send("view.open", json!({"id": "sample.notes"}))
        .unwrap();
    let log = app.event("output.append");
    assert_eq!(log["params"]["text"], "[info] Opening panel\n");
    let open = app.event("webview.open");
    assert_eq!(open["params"]["viewId"], "sample.notes");
    assert_eq!(open["params"]["html"], "<h1>Notes</h1>");
    assert_eq!(open["params"]["enableScripts"], true);
    app.host
        .respond(&open["id"], Value::Bool(true), None)
        .unwrap();
    app.host
        .send(
            "webview.received",
            json!({
                "key": open["params"]["key"], "message": "page reply"
            }),
        )
        .unwrap();
    assert_eq!(app.event("notice")["params"]["message"], "page reply");
    app.host
        .send(
            "webview.received",
            json!({
                "key": open["params"]["key"], "message": {"$velaBuffer": ["Uint8Array", "BwgJ"]}
            }),
        )
        .unwrap();
    let reply = app.event("webview.message");
    assert_eq!(
        reply["params"]["message"],
        json!({"$velaBuffer": ["Uint8Array", "CAk="]})
    );
    app.host
        .respond(&reply["id"], Value::Bool(true), None)
        .unwrap();
    app.host
        .send(
            "view.visible",
            json!({"id": "sample.notes", "visible": false}),
        )
        .unwrap();
    assert_eq!(app.event("notice")["params"]["message"], "visible:false");
    app.host
        .send("view.open", json!({"id": "sample.notes"}))
        .unwrap();
    assert_eq!(app.event("notice")["params"]["message"], "visible:true");
}

#[test]
fn codex_webview_receives_one_startup_ready_before_rpc_connect() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store(dir.path().join("extensions"));
    let vsix = dir.path().join("codex-fixture.vsix");
    package(
        &vsix,
        &json!({
            "publisher": "openai", "name": "chatgpt", "version": "1.0.0", "main": "./main.cjs",
            "contributes": {"views": {"sample": [{"id": "sample.codex", "type": "webview", "name": "Codex"}]}}
        }),
        &[(
            "extension/main.cjs",
            r#"
            const { window } = require('vscode');
            exports.activate = context => {
              context.subscriptions.push(window.registerWebviewViewProvider('sample.codex', {
                resolveWebviewView(view) {
                  view.webview.onDidReceiveMessage(message => window.showInformationMessage(message.type));
                  view.webview.html = '<h1>Codex fixture</h1>';
                },
              }));
            };
            "#,
        )],
    );
    store.install_vsix(&vsix).unwrap();
    let app = RunningHost::start(&store, dir.path());
    app.host
        .send("view.open", json!({"id": "sample.codex"}))
        .unwrap();
    let open = app.event("webview.open");
    app.host
        .respond(&open["id"], Value::Bool(true), None)
        .unwrap();

    for kind in [
        "vscode-capn-rpc-connect",
        "vscode-capn-rpc-connect",
        "ready",
    ] {
        app.host
            .send(
                "webview.received",
                json!({"key": open["params"]["key"], "message": {"type": kind}}),
            )
            .unwrap();
    }
    for kind in [
        "ready",
        "vscode-capn-rpc-connect",
        "vscode-capn-rpc-connect",
        "ready",
    ] {
        assert_eq!(app.event("notice")["params"]["message"], kind);
    }
}

#[test]
fn node_host_activates_packages_and_exposes_providers_prompts_and_diagnostics() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store(dir.path().join("extensions"));
    let vsix = dir.path().join("probe.vsix");
    package(
        &vsix,
        &json!({
            "publisher": "sample", "name": "providers", "version": "1.0.0", "main": "./main.cjs",
            "contributes": {"languages": [{"id": "sample"}], "commands": [{"command": "sample.prompt", "title": "Probe prompt"}]}
        }),
        &[(
            "extension/main.cjs",
            r#"
        const v = require('vscode');
        exports.activate = () => {
          v.languages.registerCompletionItemProvider('sample', { provideCompletionItems(doc, pos) {
            return [new v.CompletionItem(doc.lineAt(pos).text + ':' + pos.character)];
          } });
          v.languages.registerHoverProvider('sample', { provideHover(doc, pos) {
            return new v.Hover(new v.MarkdownString(doc.lineAt(pos).text));
          } });
          v.languages.registerDefinitionProvider('sample', { provideDefinition(doc, pos) {
            return new v.Location(doc.uri, pos);
          } });
          v.commands.registerCommand('sample.prompt', async () => {
            const choice = await v.window.showQuickPick(['one', 'two']);
            return choice + ':' + await v.window.showInputBox({ prompt: 'value' });
          });
          const diagnostics = v.languages.createDiagnosticCollection('sample');
          const editor = v.window.activeTextEditor;
          diagnostics.set(editor.document.uri, [new v.Diagnostic(new v.Range(0, 0, 0, 1), 'diagnostic')]);
        };
    "#,
        )],
    );
    store.install_vsix(&vsix).unwrap();
    #[cfg(unix)]
    let store = {
        let alias = dir.path().join("linked-extensions");
        std::os::unix::fs::symlink(dir.path().join("extensions"), &alias).unwrap();
        Store(alias)
    };
    let app = RunningHost::start(&store, dir.path());
    let uri = "untitled:Probe";
    app.open("abc\ndef\nGHIJKL", "sample", uri);
    let diagnostic = app.event("diagnostics.set");
    assert_eq!(
        diagnostic["params"]["entries"][0][1][0]["message"],
        "diagnostic"
    );
    for (sequence, kind) in ["completion", "hover", "definition"]
        .into_iter()
        .enumerate()
    {
        app.host.send("language.provide", json!({
            "uri": uri, "version": 0, "position": {"line": 1, "character": 2}, "kind": kind, "request": sequence
        })).unwrap();
        let response = app.event("result");
        assert_eq!(response["params"]["request"], sequence);
        let result = &response["params"]["result"][0];
        match kind {
            "completion" => assert_eq!(result["label"], "def:2"),
            "hover" => assert_eq!(result["contents"][0]["value"], "def"),
            _ => {
                assert_eq!(result["range"]["start"]["character"], 2);
                assert_eq!(result["uri"], uri);
            }
        }
    }
    app.host
        .send(
            "command.execute",
            json!({"id": "sample.prompt", "request": 20}),
        )
        .unwrap();
    let pick = app.event("prompt.input");
    assert_eq!(pick["params"]["items"][1]["label"], "two");
    app.host.respond(&pick["id"], json!(1), None).unwrap();
    let input = app.event("prompt.input");
    assert_eq!(input["params"]["prompt"], "value");
    app.host.respond(&input["id"], json!("雪"), None).unwrap();
    assert_eq!(app.event("result")["params"]["result"], "two:雪");
}

fn install_fixture(store: &Store, id: &str, version: &str, filename: &str) {
    if let Some(cache) = std::env::var_os("VELA_TEST_VSIX_DIR") {
        store
            .install_vsix(&Path::new(&cache).join(filename))
            .unwrap();
    } else {
        store.install(id, Some(version)).unwrap();
    }
}

#[test]
#[ignore = "downloads pinned third-party extensions from Open VSX"]
fn original_open_vsx_sort_lines_executes_and_requests_an_editor_edit() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store(dir.path().join("extensions"));
    install_fixture(&store, "Tyriar.sort-lines", "1.12.0", "sort.vsix");
    let app = RunningHost::start(&store, dir.path());
    app.open("zebra\napple\nmiddle", "plaintext", "untitled:List");
    app.host
        .send(
            "command.execute",
            json!({"id": "sortLines.sortLines", "request": 1}),
        )
        .unwrap();
    let edit = app.event("editor.apply");
    assert_eq!(
        edit["params"]["changes"][0]["edits"][0]["newText"],
        "apple\nmiddle\nzebra"
    );
    app.host.respond(&edit["id"], json!(true), None).unwrap();
    assert_eq!(app.event("result")["params"]["request"], 1);
}

#[test]
#[ignore = "downloads pinned third-party extensions from Open VSX"]
fn original_auto_close_tag_reacts_to_a_document_change() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store(dir.path().join("extensions"));
    install_fixture(
        &store,
        "formulahendry.auto-close-tag",
        "0.5.15",
        "close-tag.vsix",
    );
    let app = RunningHost::start(&store, dir.path());
    assert_eq!(
        app.event("extension.activated")["params"]["id"],
        "formulahendry.auto-close-tag"
    );
    let uri = "untitled:Tag";
    let at = |character| json!({"line": 0, "character": character});
    let selections = |character| json!([{"anchor": at(character), "active": at(character)}]);
    app.host.send("document.sync", json!({
        "uri": uri, "version": 0, "text": "<demo", "active": true, "languageId": "xml", "dirty": false,
        "selections": selections(5)
    })).unwrap();
    app.host
        .send(
            "document.delta",
            json!({
                "uri": uri, "version": 1, "previous": 0, "active": true, "dirty": true,
                "selections": selections(6),
                "contentChanges": [{"range": {"start": at(5), "end": at(5)}, "rangeOffset": 5,
                    "rangeLength": 0, "text": ">"}]
            }),
        )
        .unwrap();
    let edit = app.event("editor.apply");
    let operation = &edit["params"]["changes"][0]["edits"][0];
    assert_eq!(operation["newText"], "</demo>");
    assert_eq!(operation["range"]["start"], at(6));
    app.host.respond(&edit["id"], json!(true), None).unwrap();
    assert_eq!(
        app.event("editor.selections")["params"]["selections"][0]["active"],
        at(6)
    );
}

#[test]
fn configured_language_grammars_parse_and_highlight_typical_code() {
    for (language, code) in [
        ("typescript", "interface Entry { id: string }"),
        ("typescriptreact", "const pane = <div />"),
        ("python", "def echo(): return '雪'"),
        ("html", "<main><p>hello</p></main>"),
        ("css", ".panel { color: red; }"),
    ] {
        let text = Rope::from_str(code);
        let grammar = Syntax::parse(language, &text)
            .unwrap_or_else(|| panic!("No grammar or query for {language}"));
        assert!(
            !grammar.spans(&text, 0..text.len_bytes()).is_empty(),
            "{language}"
        );
    }
}

#[test]
#[ignore = "downloads pinned third-party extensions from Open VSX"]
fn original_jinja_grammar_tokenizes_through_oniguruma() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store(dir.path().join("extensions"));
    install_fixture(&store, "wholroyd.jinja", "0.0.10", "jinja.vsix");
    let app = RunningHost::start(&store, dir.path());
    app.open(
        "{% set answer = 42 %}\n{{ answer }}",
        "jinja",
        "untitled:Example.jinja",
    );
    let tokens = app.event("syntax.tokens");
    let row = tokens["params"]["rows"][0].as_array().unwrap();
    assert!(
        row.iter()
            .any(|token| token == &json!([16, 18, "constant.numeric.jinja"])),
        "{tokens}"
    );
}

#[test]
fn typing_pairs_wraps_selections_and_skips_existing_closers() {
    let mut document = Document::new(None, Rope::from_str("🐍\nworld"));
    document.selections = vec![Selection::caret(1), Selection { anchor: 2, head: 7 }];
    document.type_text("\"");
    assert_eq!(document.text.to_string(), "🐍\"\"\n\"world\"");
    assert_eq!(
        document.selections,
        vec![
            Selection::caret(2),
            Selection {
                anchor: 5,
                head: 10
            }
        ]
    );
    document.select(2, false, false);
    let version = document.version;
    document.type_text("\"");
    assert_eq!(document.primary(), Selection::caret(3));
    assert_eq!(document.version, version);
    document.undo(false);
    assert_eq!(document.text.to_string(), "🐍\nworld");

    document.select(1, false, false);
    document.type_text("(");
    document.delete(false);
    assert_eq!(document.text.to_string(), "🐍\nworld");
    document.select(7, false, false);
    document.type_text("'");
    assert_eq!(document.text.to_string(), "🐍\nworld'");
}

#[test]
fn run_terminal_accepts_input_and_reports_output_before_exit() {
    use vela_editor::services::{
        run::Run,
        terminal::{Terminal, TerminalEvent},
    };
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("hello & goodbye.js");
    std::fs::write(
        &file,
        r#"
        const readline = require('node:readline');
        const rl = readline.createInterface({input: process.stdin, output: process.stdout});
        rl.question('Ready> ', answer => {
            console.log('Hello ' + answer);
            rl.close();
            process.exitCode = 7;
        });
    "#,
    )
    .unwrap();
    let mut run = Run::new(file, Some(folder.path()), folder.path()).unwrap();
    assert!(
        run.prepare().unwrap().is_empty(),
        "The test runner needs Node.js on PATH"
    );
    let command = run.commands().unwrap().pop().unwrap();
    let (events, inbox) = async_channel::bounded(128);
    let terminal = Terminal::start(command, 10, 100, events).unwrap();
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        while let Ok(event) = inbox.recv_blocking() {
            if send.send(event).is_err() {
                break;
            }
        }
    });
    let mut output = Vec::new();
    let mut replied = false;
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        match receive
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap_or_else(|error| {
                panic!(
                    "Terminal events stopped ({error}), sent input: {replied}, output: {:?}",
                    String::from_utf8_lossy(&output)
                )
            }) {
            TerminalEvent::Output(bytes) => {
                output.extend(bytes);
                if !replied && String::from_utf8_lossy(&output).contains("Ready>") {
                    terminal.input(b"VSCHARM\r".to_vec());
                    replied = true;
                }
            }
            TerminalEvent::Exit(code) => {
                assert_eq!(code, Some(7));
                assert!(String::from_utf8_lossy(&output).contains("Hello VSCHARM"));
                break;
            }
        }
    }
}
