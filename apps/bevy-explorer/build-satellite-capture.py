#!/usr/bin/env python3
"""Package the windowless map renderer and its matching scene sidecar."""
import argparse
import json
from pathlib import Path
import shutil
import subprocess
import sys

APP = Path(__file__).resolve().parent
ROOT = APP.parents[1]
SOURCE = ROOT / "rendering/bevy-explorer/source"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, default=APP / "dist/satellite")
    parser.add_argument("--scene-runtime-cache", type=Path,
                        help="Previously built scene runtime for this checkout")
    args = parser.parse_args()
    runtime = [sys.executable, APP / "build-scene-runtime.py", "--native", "--sdk"]
    if args.scene_runtime_cache:
        runtime.extend(["--cache", args.scene_runtime_cache.resolve(), "--require-cache"])
    subprocess.run(runtime, cwd=SOURCE, check=True)
    # Cargo can set its target via either configuration or environment. Read the actual artifacts
    # from its build messages, including when a cross target or another profile directory is in use.
    args.out.mkdir(parents=True, exist_ok=True)
    for binary, flags in (
        ("dcl_deno_ipc", ["-p", "dcl_deno_ipc", "--features", "embed-scene-runtime"]),
        ("satellite_capture", ["--no-default-features", "--features", "satellite_capture"]),
    ):
        command = ["cargo", "build", "--release", "--locked", "--bin", binary,
                   "--message-format=json-render-diagnostics", *flags]
        result = subprocess.run(command, cwd=SOURCE, check=True, stdout=subprocess.PIPE, text=True)
        artifacts = (json.loads(line) for line in result.stdout.splitlines())
        executable = next((Path(a["executable"]) for a in artifacts
                           if a.get("executable") and a["target"]["name"] == binary), None)
        if executable is None:
            raise SystemExit(f"cargo produced no {binary} executable")
        shutil.copy2(executable, args.out / executable.name)
    shutil.copy2(SOURCE / "LICENSE", args.out / "LICENSE")


if __name__ == "__main__":
    main()
