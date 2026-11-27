"""Drive the GPUI editor through X11 with an original Open VSX extension."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time


def wait_for(condition, description, timeout=12):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        if condition():
            return
        time.sleep(0.08)
    raise RuntimeError(f"Timed out waiting for {description}")


def xdotool(*args):
    return subprocess.run(["xdotool", *args], stdout=subprocess.PIPE,
                          stderr=subprocess.DEVNULL, text=True, timeout=6).stdout.strip()


def key(*args):
    xdotool("key", "--clearmodifiers", *args)


def enter_text(text):
    xdotool("type", "--clearmodifiers", "--delay", "12", "--", text)


def palette(query):
    key("ctrl+shift+p")
    time.sleep(0.15)
    enter_text(query)
    time.sleep(0.1)
    key("Return")
    time.sleep(0.12)


def pid_window(child):
    return xdotool("search", "--onlyvisible", "--pid", str(child.pid)).splitlines()


def close(child):
    if child.poll() is None:
        child.terminate()
        try:
            child.wait(timeout=5)
        except subprocess.TimeoutExpired:
            child.kill()
            child.wait()


def open_file(path):
    palette("open file")
    enter_text(str(path))
    key("Return")
    time.sleep(0.12)


def verify_language_server(work):
    source = work / "server.js"
    source.write_text("const example = { value: 42, vector: 3 };\nexample.")
    open_file(source)
    time.sleep(3)
    key("ctrl+End", "ctrl+space")
    time.sleep(1)
    enter_text("value")
    key("Return")
    time.sleep(0.12)
    time.sleep(0.25)
    key("ctrl+s")
    wait_for(lambda: source.read_text().endswith("example.value"), "LSP completion applied to disk")


def verify_debug_adapter(work):
    marker = work / "debug-output.txt"
    source = work / "debuggee.py"
    source.write_text(f"from pathlib import Path\nPath({str(marker)!r}).write_text('resumed')\n")
    config = work / "debug.json"
    config.write_text(json.dumps({
        "adapter": [sys.executable, "-Xfrozen_modules=off", "-m", "debugpy.adapter"],
        "arguments": {"program": str(source), "console": "internalConsole", "stopOnEntry": True},
    }))
    palette("start debug adapter")
    enter_text(str(config))
    key("Return")
    time.sleep(0.12)
    time.sleep(4)
    assert not marker.exists(), "Debuggee ran past stopOnEntry"
    palette("debug continue")
    wait_for(lambda: marker.is_file() and marker.read_text() == "resumed", "DAP continue after stopOnEntry")

def main(binary):
    with tempfile.TemporaryDirectory(prefix="vela-ui-") as directory:
        root = Path(directory)
        home = root / "home"
        work = root / "work"
        home.mkdir()
        work.mkdir()
        subprocess.run(["git", "-C", work, "init", "--quiet"], check=True)
        subprocess.run(["git", "-C", work, "config", "user.name", "Vela Test"], check=True)
        subprocess.run(["git", "-C", work, "config", "user.email", "test@example.invalid"], check=True)
        session = home / "session.json"
        language_server = os.environ.get("VELA_TYPESCRIPT_LANGUAGE_SERVER")
        settings = {"animations": False}
        if language_server:
            settings["language_servers"] = {"javascript": [language_server, "--stdio"]}
        (home / "settings.json").write_text(json.dumps(settings))
        env = dict(os.environ, VELA_HOME=str(home))
        cache = os.environ.get("VELA_TEST_VSIX_DIR")
        for extension, archive in (
            ("Tyriar.sort-lines@1.12.0", "sort.vsix"),
            ("formulahendry.auto-close-tag@0.5.15", "close-tag.vsix"),
            ("teabyii.ayu@1.6.0", "ayu.vsix"),
        ):
            target = Path(cache) / archive if cache else extension
            subprocess.run([binary, "--install-extension", target], env=env, check=True, timeout=70)
        sorted_file = work / "list.txt"
        sorted_file.write_text("zebra\napple\nmiddle")
        tag_file = work / "tags.xml"
        tag_file.write_text("<main")
        child = subprocess.Popen([binary, sorted_file, tag_file], env=env)
        try:
            wait_for(lambda: pid_window(child), "Vela window")
            xdotool("windowfocus", "--sync", pid_window(child)[0])
            time.sleep(0.8)
            key("ctrl+a")
            palette("sort lines ascending case sensitive")
            time.sleep(0.35)
            key("ctrl+s")
            wait_for(lambda: sorted_file.read_text() == "apple\nmiddle\nzebra", "Sort Lines edit and save")
            palette("open file")
            enter_text(str(tag_file))
            key("Return")
            time.sleep(0.12)
            time.sleep(0.25)
            key("End")
            enter_text(">")
            time.sleep(0.35)
            key("ctrl+s")
            wait_for(lambda: tag_file.read_text() == "<main></main>", "Auto Close Tag editor delta")
            palette("Ayu Mirage Unbordered")
            wait_for(lambda: session.is_file() and "ayu-mirage-unbordered" in session.read_text(), "Ayu color theme")
            palette("replace regular expression")
            enter_text("main")
            key("Return")
            time.sleep(0.12)
            enter_text("article")
            key("Return")
            time.sleep(0.12)
            time.sleep(0.35)
            key("ctrl+s")
            wait_for(lambda: tag_file.read_text() == "<article></article>", "regular expression replacement")
            palette("stage active file")
            def staged():
                paths = subprocess.check_output(["git", "-C", work, "diff", "--cached", "--name-only"], text=True)
                return "tags.xml" in paths.splitlines()
            wait_for(staged, "Git staged file")
            palette("commit staged changes")
            enter_text("Vela test commit")
            key("Return")
            time.sleep(0.12)
            def committed():
                result = subprocess.run(["git", "-C", work, "log", "-1", "--format=%s"],
                                        capture_output=True, text=True)
                return result.returncode == 0 and result.stdout.strip() == "Vela test commit"
            wait_for(committed, "Git commit from palette")
            key("ctrl+grave")
            time.sleep(0.35)
            enter_text("printf NativePTY > terminal-result.txt")
            key("Return")
            time.sleep(0.12)
            terminal_file = work / "terminal-result.txt"
            wait_for(lambda: terminal_file.is_file() and terminal_file.read_text() == "NativePTY", "PTY command")
            key("ctrl+grave")
            if language_server:
                verify_language_server(work)
            if os.environ.get("VELA_TEST_DEBUGPY"):
                verify_debug_adapter(work)
            key("ctrl+n")
            enter_text("unsaved")
            wait_for(lambda: session.is_file() and any(
                item["recovery"] == "unsaved" for item in json.loads(session.read_text())["documents"]
            ), "unsaved session")
        finally:
            close(child)

        restored = work / "recovered.txt"
        child = subprocess.Popen([binary], env=env)
        try:
            wait_for(lambda: pid_window(child), "restored Vela window")
            xdotool("windowfocus", "--sync", pid_window(child)[0])
            time.sleep(0.75)
            key("ctrl+s")
            enter_text(str(restored))
            key("Return")
            time.sleep(0.12)
            wait_for(lambda: restored.is_file() and restored.read_text() == "unsaved", "unsaved buffer restored and saved")
        finally:
            close(child)
    print("Desktop file edits, regex, Git, PTY, recovery and three Open VSX packages passed.")


if __name__ == "__main__":
    main(str(Path(sys.argv[1]).resolve(strict=True)))
