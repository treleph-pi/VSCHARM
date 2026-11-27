"""Measure process start to the first GPUI paint and Linux resident memory."""

import argparse
import os
from pathlib import Path
import select
import statistics
import subprocess
import tempfile
import time


def memory(pid):
    fields = {}
    for line in Path(f"/proc/{pid}/status").read_text().splitlines():
        key, _, value = line.partition(":")
        if key in {"VmRSS", "VmHWM"}:
            fields[key] = int(value.split()[0]) / 1024
    return fields


def run(binary, path):
    with tempfile.TemporaryDirectory(prefix="vela-benchmark-") as home:
        env = dict(os.environ, VELA_HOME=home, VELA_MEASURE_STARTUP="1")
        child = subprocess.Popen(
            [binary, *([path] if path else [])],
            env=env, stdout=subprocess.PIPE, bufsize=0,
        )
        try:
            wanted = {"first_paint_ms", "first_document_ms"} if path else {"first_paint_ms"}
            seen = {}
            while not wanted <= seen.keys():
                if not select.select([child.stdout], [], [], 25)[0]:
                    raise RuntimeError(f"Vela did not report all paints within 25 seconds: {seen}")
                line = child.stdout.readline().decode().strip()
                if not line:
                    raise RuntimeError("Vela quit before reporting a paint")
                key, _, value = line.partition("=")
                if key in wanted:
                    seen[key] = float(value)
                if path and key == "first_paint_ms" and "first_document_ms" not in seen:
                    windows = subprocess.run(["xdotool", "search", "--onlyvisible", "--pid", str(child.pid)],
                                             capture_output=True, text=True, timeout=5).stdout.split()
                    if windows:
                        subprocess.run(["xdotool", "windowfocus", "--sync", windows[0]], check=True, timeout=5)
            time.sleep(1)
            fields = memory(child.pid)
            return seen["first_paint_ms"], fields["VmRSS"], fields["VmHWM"], seen.get("first_document_ms")
        finally:
            if child.poll() is None:
                child.terminate()
                try:
                    child.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    child.kill()
                    child.wait()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--samples", type=int, default=5)
    parser.add_argument("--file", type=Path)
    args = parser.parse_args()
    if args.samples < 1:
        parser.error("--samples must be positive")
    binary = str(args.binary.resolve(strict=True))
    path = str(args.file.resolve(strict=True)) if args.file else None
    results = []
    for index in range(args.samples):
        result = run(binary, path)
        results.append(result)
        document = f", document {result[3]:.2f} ms" if result[3] is not None else ""
        print(f"{index + 1}: {result[0]:.2f} ms, RSS {result[1]:.1f} MiB, "
              f"peak {result[2]:.1f} MiB{document}", flush=True)
    medians = tuple(statistics.median(col) for col in list(zip(*results))[:3])
    document_median = f", document {statistics.median(row[3] for row in results):.2f} ms" if path else ""
    print(f"Median: {medians[0]:.2f} ms, RSS {medians[1]:.1f} MiB, peak {medians[2]:.1f} MiB{document_median}")


if __name__ == "__main__":
    main()
