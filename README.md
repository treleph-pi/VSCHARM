# VSCHARM

VSCHARM is a native code editor written in Rust. GPUI renders the editor, explorer, terminal and command palette. Installed extensions run as original Node.js packages over a process boundary. An optional companion displays extension WebViews using WebKitGTK, WKWebView, or WebView2.

## Build and run

Use Rust 1.93 or later and a C toolchain. Node.js 22 or later is required for JavaScript extensions and contributed TextMate grammars. Git is used for the source-control panel.

On Debian and Ubuntu install the GPUI build dependencies first.

```sh
sudo apt-get install build-essential pkg-config libfontconfig1-dev libfreetype6-dev \
  libx11-dev libxcb1-dev libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev \
  libvulkan1 mesa-vulkan-drivers fonts-dejavu-core
cargo build --locked
cargo run --locked -- .
```

On macOS install Xcode and its command-line tools. On Windows use the Rust MSVC toolchain and the Desktop development with C++ workload from Visual Studio Build Tools. The native app has been exercised on Linux. The other platforms are included in the build matrix.

To build VSCHARM and its WebView companion, use the following command. On Linux this additionally requires `libgtk-3-dev` and `libwebkit2gtk-4.1-dev`. On Windows the companion needs the installed WebView2 Evergreen runtime. Keep the executables next to each other.

```sh
cargo build --locked --features webviews
```

## Workbench

Open a folder or pass file paths on the command line. Open the command palette with **Ctrl+Shift+P** on Linux and Windows or **Cmd+Shift+P** on macOS. See the palette for available commands and shortcuts. Alt-click the editor to add a cursor. The gutter contains fold toggles and breakpoints. Drag tabs to reorder them. Use **Split** to show two tabs side by side. Search and replace accept regular expressions and replacement captures such as `$1`. The terminal runs the platform shell through a PTY. The Git panel shows status and diffs and stages or unstages the active file and commits staged changes.

Typing an opening quote, parenthesis, bracket or brace inserts its matching closer. Typing the closer moves past it. With animations enabled, the caret moves smoothly as you type.

Code suggestions appear as you type. Use the arrow keys to select a suggestion and Enter or Tab to insert it. Ctrl+Space opens the list on demand.

### Run a file

Press **F5** to save and run the current file. The **Run** panel shows setup progress, standard output and errors, accepts input, and keeps the output after the program exits. Use **Shift+F5** or **Stop** to stop the program. F5 continues an active debug session. **Run active file** in the command palette starts the built-in runner directly.

The runner supports Python, JavaScript, TypeScript, Go, Ruby, PHP, Java, Lua, Bash, Rust, C and C++. Single-file C and C++ programs compile to temporary executables. Rust uses Cargo when it finds a project manifest. TypeScript uses Node's native type stripping, which requires Node.js 22.6 or newer and supports erasable type syntax.

On the first Python run, VSCHARM reuses the project's `.venv` or creates one with pip. If it needs a Python runtime with Tk support, it can download a managed Python through uv. Python programs can open normal desktop windows, including `turtle` graphics. Open **Terminal** from the **Run** panel to install packages into the same environment with `python -m pip install flask`. Then return to the file and press F5 again.

Other runners look for an installed tool first and offer installation through a supported package manager when the tool is missing. Available installers depend on the platform and may prompt for confirmation. On Windows the automatic installers cover Node.js, Go, Java and Rust in addition to managed Python. Other tools must be available on PATH. Rust and C/C++ also need the platform's linker and build tools.

Settings and session data use the platform's local application directory. Set `VELA_HOME` to select another directory. **Open VSCHARM settings file** creates and opens `settings.json`. Restart after editing this file.

```json
{
  "animations": true,
  "corner_radius": 7,
  "opacity": 1,
  "blur": false,
  "font_size": 14,
  "keys": { "find": "Primary+F" },
  "language_servers": {
    "rust": ["rust-analyzer"],
    "javascript": ["typescript-language-server", "--stdio"]
  }
}
```

`Primary` is Cmd on macOS and Ctrl elsewhere. Blur uses the platform compositor where GPUI supports it. Unsaved text, open tabs, the active cursor, split state and the selected theme are restored from the local session.

LSP binaries are installed independently. Use **Show completions**, **Show hover information**, **Go to definition**, **Format using language provider**, and **Show problems** to interact with a server or registered extension provider.

The debugger launches a stdio adapter from a JSON file selected via **Start debug adapter…**. For example, with the installed Python debugpy package:

```json
{
  "adapter": ["python3", "-m", "debugpy.adapter"],
  "request": "launch",
  "arguments": {
    "program": "/absolute/path/to/main.py",
    "console": "internalConsole",
    "stopOnEntry": true
  }
}
```

The debug panel exposes continue, step over, step in, step out and disconnect. It shows stack frames, variables and debuggee output and opens the stopped source location.

## Extensions

Open the **Extensions** sidebar to browse popular packages or search **Open VSX**, then choose **Install**. Use the **Installed** tab to update, disable or remove packages. The **VSIX** button installs a local package. **Open panel** in Installed or a selection in Views opens a compatible extension view on the right of the editor. This requires a build with WebViews enabled and an X11 session on Linux for extensions that use HTML panels. **Move right** and **Move left** change the sidebar position and remember it for the next launch.

Use `VSCHARM` for command-line operations on Linux and macOS. On Windows, launch the editor with `VSCHARM.exe` and use `VSCHARM-cli.exe` from a terminal for extension commands. To build the Windows command-line tool, run `cargo build --locked --no-default-features --features windows-cli --bin VSCHARM-cli`. Open VSX accepts an optional version after `@`.

```sh
VSCHARM --install-extension Tyriar.sort-lines@1.12.0
VSCHARM --install-extension ./example.vsix
VSCHARM --list-extensions
VSCHARM --disable-extension tyriar.sort-lines
VSCHARM --enable-extension tyriar.sort-lines
VSCHARM --remove-extension tyriar.sort-lines
```

The extension host starts when an enabled extension needs Node or supplies a grammar. Extensions run with the user's operating-system permissions. They can use Node's filesystem, network and process APIs. The process boundary isolates host exits from the editor. WebView documents run in a separate system WebView, with asset access restricted to the panel's local roots. See the [API compatibility matrix](docs/compatibility.md).

## Verification

```sh
cargo test --locked --no-default-features
cargo test --locked --no-default-features --test behavior -- --ignored
xvfb-run -s '-screen 0 1500x980x24' python3 tests/desktop_linux.py target/debug/VSCHARM
xvfb-run python3 tests/webview_linux.py target/debug/vela-webview
xvfb-run -s '-screen 0 1500x980x24' python3 tests/measure_linux.py target/debug/VSCHARM
```

The ignored Rust tests and desktop script download pinned Open VSX packages. The desktop script additionally requires `xdotool`. Architecture, measurements and limitations are documented in [engineering notes](docs/engineering.md). Bundled component licenses and origins are listed in [third-party notices](docs/third-party.md).

Set `VELA_TEST_VSIX_DIR` to reuse downloaded packages named `sort.vsix`, `close-tag.vsix`, `ayu.vsix` and `jinja.vsix`. Set `VELA_TYPESCRIPT_LANGUAGE_SERVER` to the installed server executable and `VELA_TEST_DEBUGPY=1` to include the desktop LSP and debugger exercises.
