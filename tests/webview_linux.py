"""Check WebKitGTK rendering, restricted local resources, and two-way IPC."""

import json
import os
from pathlib import Path
import select
import subprocess
import sys
import tempfile


def run(binary, light):
    with tempfile.TemporaryDirectory(prefix="vela-webview-") as root:
        assets = Path(root) / "assets"
        assets.mkdir()
        css = assets / "color.css"
        css.write_text("body { color: rgb(1, 2, 3) }")
        resource = "vela-resource://localhost/file/" + css.as_uri().encode().hex()
        private = Path(root) / "private.css"
        private.write_text("body { color: rgb(9, 9, 9) !important }")
        blocked = "vela-resource://localhost/file/" + private.as_uri().encode().hex()
        base = "vela-resource://localhost/file/" + assets.as_uri().encode().hex() + "/"
        modules = assets / "modules"
        modules.mkdir()
        (modules / "message.js").write_text('export const message = "module-loaded";')
        (modules / "entry.js").write_text("""
            import { message } from './message.js';
            const vscode = acquireVsCodeApi();
            addEventListener("load", () => vscode.postMessage({
                color: getComputedStyle(document.body).color, module: message,
                background: getComputedStyle(document.documentElement).backgroundColor,
                theme: document.body.dataset.vscodeThemeKind
            }));
            addEventListener("message", event => {
                if (event.origin !== window.location.origin) return;
                const sample = event.data.binary;
                if (sample) {
                    vscode.postMessage({receivedBinary: sample instanceof Uint8Array, binary: sample.subarray(1)});
                } else {
                    vscode.postMessage(event.data);
                }
            });
        """)
        child = subprocess.Popen(
            [binary], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            env=os.environ, bufsize=0,
        )

        def send(value):
            body = json.dumps(value).encode()
            child.stdin.write(f"Content-Length: {len(body)}\r\n\r\n".encode() + body)

        def receive():
            if not select.select([child.stdout], [], [], 15)[0]:
                raise RuntimeError("WebView timed out")
            head = child.stdout.readline()
            if not head or child.stdout.readline() != b"\r\n":
                raise RuntimeError("WebView closed or emitted invalid framing")
            length = int(head.split(b":")[1])
            data = b""
            while len(data) < length:
                chunk = child.stdout.read(length - len(data))
                if not chunk:
                    raise RuntimeError("WebView closed before sending a complete message")
                data += chunk
            return json.loads(data)

        try:
            send({
                "title": "Vela WebView test", "roots": [str(assets)], "enableScripts": True, "light": light,
                "html": f'''<base href="{base}">
                  <link rel="stylesheet" href="{resource}">
                  <link rel="stylesheet" href="{blocked}">
                  <script type="module" src="./modules/entry.js"></script>
                  <body>Companion test</body>''',
            })
            events = [receive(), receive()]
            assert {"method": "ready"} in events, events
            assert {"method": "message", "message": {
                "color": "rgb(1, 2, 3)", "module": "module-loaded",
                "background": "rgb(243, 245, 241)" if light else "rgb(20, 27, 37)",
                "theme": "vscode-light" if light else "vscode-dark",
            }} in events, events
            message = {"roundtrip": '雪 & "⛄"'}
            send({"method": "message", "message": message})
            assert receive() == {"method": "message", "message": message}
            send({"method": "message", "message": {"binary": {"$velaBuffer": ["Uint8Array", "BwgJ"]}}})
            assert receive() == {"method": "message", "message": {
                "receivedBinary": True, "binary": {"$velaBuffer": ["Uint8Array", "CAk="]}
            }}
            send({"method": "dispose"})
            assert child.wait(timeout=8) == 0
        finally:
            if child.poll() is None:
                child.kill()
                child.wait()
    print("WebView local stylesheet, denied resource, and bidirectional messages passed.")


if __name__ == "__main__":
    for light in (False, True):
        run(str(Path(sys.argv[1]).resolve(strict=True)), light)
