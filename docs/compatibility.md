# VS Code extension compatibility

| Contract | Scope in VSCHARM | Verification |
| --- | --- | --- |
| VSIX and Open VSX | Reads original manifests, installs required dependencies, updates from a VSIX or Open VSX, enables, disables and removes packages. Package replacement uses a staging directory. | VSIX lifecycle test, original Open VSX packages |
| Node extension entry points | CommonJS `main` and package-scoped `require('vscode')`, activation on `*`, startup, language, command, view, and installed dependencies. Commands and views can activate implicitly from contributions. | Sort Lines and Auto Close Tag execute their shipped JavaScript |
| Commands and keybindings | Registered extension commands, extension-to-extension commands, command palette contributions and single-step keybindings. A subset of built-in commands and when-clause expressions is supported. | Sort Lines in the GPUI desktop workflow |
| Documents and edits | URI, Position, Range, Selection and UTF-16 offsets, open/change/save/close notifications, active editor and selection notifications, text edits with version checks. Workspace edits currently target open files. | Unicode and document change tests, Sort Lines and Auto Close Tag |
| Language contributions | Filename and extension matching, TextMate grammars with Oniguruma, Tree-sitter for built-in grammars, basic snippet insertion. Tokenization uses a size and time budget. | Built-in grammar tests and original Jinja grammar |
| Language providers | Completion, hover, definition and formatting are accessible from the editor. Diagnostic collections populate the problems panel. Code-action providers can be registered in the host and have no command-palette entry yet. | Node provider fixture, TypeScript Language Server in the desktop |
| Configuration | Manifest defaults, inspection, workspace overrides and updates in `.vela/settings.json`. Scope-specific and language-specific precedence is partial. | Sort Lines and Auto Close Tag read manifest defaults |
| Themes, icons, snippets | Workbench color subset, common token-color groups, file and folder icon assets, snippet insertion with placeholder defaults. Interactive snippet tab stops, product icons and full theme inheritance remain open. | Ayu original theme in the desktop |
| TreeView | Contributed views open in the right dock with lazy provider activation, children and items, expand/collapse/select events, item commands, and refresh. Drag-and-drop and all view features remain open. | Provider event bridge |
| StatusBarItem | Text, visibility, disposal and command execution. Alignment, priority ordering and rich tooltips remain open. | Host-to-workbench status updates |
| QuickPick and InputBox | Direct and stateful creation, native prompts, filtering, choice and cancellation. Quick input buttons, full validation parity and all model events remain open. | Node provider fixture for showQuickPick and showInputBox |
| WebView | WebviewView providers open in the right dock, with lazy resolution, visibility events, relative local assets, same-origin messages and binary payloads. Editor WebviewPanel uses a separate companion. Embedded panels on Linux use X11. Custom editors and serializers remain open. | WebKitGTK resource checks, provider lifecycle and message tests |
| Process isolation and metrics | Background Node process, capped automatic restart, aggregate RSS and CPU. Individual extension resource attribution and an OS sandbox for Node remain open. | Host protocol and live metrics |
| Remaining API families | Proposed APIs, browser-only entry points, notebooks, testing, remote hosts, authentication, tasks, SCM extension API and complete VS Code language-client compatibility remain open. | Outside verified coverage |

## Extension panels

The official Codex extension (`openai.chatgpt` 26.51120.50957) installs and shows its sign-in screen in the right dock on Linux/X11. The host provides the startup snapshot handshake when Codex establishes WebView RPC, which lets the Windows WebView renderer finish mounting. The signed-in workflow remains unverified. Claude Code (`anthropic.claude-code` 2.1.332) installs and stops during activation on VS Code APIs outside the current host.

## Python

VSCHARM recognizes `.py` files and highlights Python syntax. Run a script with an installed Python interpreter from the integrated terminal. The debugger can connect to an installed debugpy adapter using the configuration in the README.

Microsoft Python (`ms-python.python` 2026.10.0) installs from Open VSX. Its activation requires VS Code APIs beyond the current extension host, so commands such as the extension’s Run Python File are unavailable.

The public extension contract and VS Code implementation guided the API shapes, activation and contributions. [VS Code Extension API](https://code.visualstudio.com/api/references/vscode-api) · [Activation events](https://code.visualstudio.com/api/references/activation-events) · [Contribution points](https://code.visualstudio.com/api/references/contribution-points) · [VS Code extension-host source](https://github.com/microsoft/vscode/blob/main/src/vs/workbench/api/common/extHost.api.impl.ts) · [Open VSX Registry API](https://github.com/eclipse-openvsx/openvsx/wiki/Registry-API)
