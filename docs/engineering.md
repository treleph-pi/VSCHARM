# Engineering notes

## Architecture

| Component | Responsibility |
| --- | --- |
| `src/editor.rs` | Ropey documents, Unicode editing coordinates, selection sets, undo and redo, and versioned edit batches. |
| `src/syntax.rs` | Tree-sitter parsing, highlight queries and fold ranges. |
| `src/ui` | GPUI workbench, text shaping, visible-line drawing, virtualized explorer and extension trees, and desktop input. |
| `src/workspace.rs` | Folder entries, UTF-8 file reads, atomic file writes and session snapshots. |
| `src/services` | PTY with VT parsing, Git subprocesses, and framed stdio sessions for LSP and DAP. |
| `src/extensions.rs`, `extension-host` | VSIX and registry management, Node process lifecycle, `vscode` API adapters and contributed TextMate grammars. |
| `src/bin/webview.rs` | Optional separate system WebView, per-panel resources and extension message transport. |

File loading and saving, Git operations, package updates, syntax parsing and process startup use background workers. GPUI owns UI state on the main thread. Cross-process IO uses bounded queues. Rust checks document versions before applying asynchronous extension or language-server edits. Normal edits send incremental UTF-16 changes to the Node host. Across editors the viewport shapes visible rows, the explorer renders visible child rows, and the minimap samples the document.

LSP and DAP use the public stdio framing and lifecycle. The native LSP client advertises UTF-16 coordinates and negotiates full or incremental document synchronization. DAP uses a launch or attach configuration that selects a standalone adapter. [LSP specification](https://microsoft.github.io/language-server-protocol/specifications/lsp/3.17/specification/) · [DAP specification](https://microsoft.github.io/debug-adapter-protocol/specification)

## Measurements

Linux Ubuntu 26.04, Xvfb X11 at 1500×980, Rust 1.93.1, local development build, empty isolated VSCHARM profiles without extensions. A probe records entry into the first GPUI paint callback. Linux reports VmRSS and VmHWM one second after the requested paint. Each sample starts a fresh process with normal OS file caching.

| Workload | Samples | First paint median | Largest first paint | RSS median | First document paint median |
| --- | ---: | ---: | ---: | ---: | ---: |
| Empty window | 5 | 219.21 ms | 387.02 ms | 124.8 MiB | — |
| 35,000,000-byte plain-text file, 1,000,000 lines | 3 | 219.19 ms | 374.75 ms | 194.5 MiB | 1,091.35 ms |

The large-file run focuses the X11 window after it maps to drive repaint on the virtual display. These measurements cover CPU-side paint and resident memory in a headless environment. Physical display presentation latency and sustained 144 FPS require a hardware display. Windows and macOS have build jobs and still need native runtime verification. No release-profile figures were collected.

## Verification scope

- The Rust behavior tests cover multi-selection Unicode edits, undo and redo, regex capture replacement, built-in grammars, file and session persistence, transport framing, VSIX update integrity and real Node provider and prompt calls.
- External compatibility uses original VSIX packages. Sort Lines 1.12.0 executes a command and edits the native document. Auto Close Tag 0.5.15 reacts to a document-change event. Wholroyd Jinja 0.0.10 supplies a grammar to the Oniguruma tokenizer. Ayu 1.6.0 supplies a native color theme.
- A real TypeScript Language Server supplied completions and diagnostics. A debugpy 1.8.19 session stopped on entry, supplied a stack and variables, and resumed from the Debug panel.
- The WebKitGTK test checks a loaded stylesheet, denial of a resource outside the declared root and a Unicode message in both directions. The Windows and macOS system WebViews require native testing.

## Remaining work

The extension API has partial compatibility. Full language-client parity, per-extension memory and CPU attribution, in-editor WebView views and interactive snippet tab stops are still open. The [compatibility matrix](compatibility.md) details coverage.

The editor offers two panes, native panels and lightweight transitions. Panel closing and movement, long-line editing, general editing ergonomics, and hardware refresh-rate testing need further work for broad daily use. Built-in Tree-sitter parsing and standard document synchronization are capped at 8 MiB. Contributed TextMate grammars use a tighter size, line and time budget to keep the extension host responsive.

In the Xvfb run, DAP Continue succeeded through the panel and command palette. The F5 binding did not resume the session in that environment.
