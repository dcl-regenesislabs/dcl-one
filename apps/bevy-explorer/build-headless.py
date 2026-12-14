#!/usr/bin/env python3
"""Build and collect the Explorer headless engine and scene sidecar."""
import argparse
import os
from pathlib import Path
import shutil
import subprocess
import sys

APP = Path(__file__).resolve().parent
ROOT = APP.parents[1]
SOURCE = ROOT / 'rendering/bevy-explorer/source'


def run(*args):
    subprocess.run(args, cwd=SOURCE, check=True)


def cargo_build(*args):
    messages = os.environ.get('CARGO_MESSAGES')
    if not messages:
        run('cargo', 'build', *args)
        return
    Path(messages).parent.mkdir(parents=True, exist_ok=True)
    with open(messages, 'a', encoding='utf-8') as output:
        subprocess.run(('cargo', 'build', *args, '--message-format=json-render-diagnostics'),
                       cwd=SOURCE, check=True, stdout=output)


def headless(target=None, scene_runtime_cache=None):
    flags = ['--target', target] if target else []
    # The sidecar carries what scenes run in (assets/scene-runtime): built here, or taken from a
    # build CI made for the same inputs. It is wasm and text, the same for every target.
    run(sys.executable, str(APP / 'build-scene-runtime.py'), '--native', '--sdk',
        *(['--cache', str(scene_runtime_cache), '--require-cache'] if scene_runtime_cache else []))
    cargo_build('--release', '--locked', *flags, '-p', 'dcl_deno_ipc', '--features', 'embed-scene-runtime')
    cargo_build('--release', '--locked', *flags, '--bin', 'headless',
                '--no-default-features', '--features', 'headless,livekit')
    directory = SOURCE / 'target' / (target or '') / 'release'
    output = APP / 'dist/headless' / (target or 'native')
    output.mkdir(parents=True, exist_ok=True)
    suffix = '.exe' if 'windows' in (target or '') or os.name == 'nt' else ''
    for name in ('headless', 'dcl_deno_ipc'):
        shutil.copy2(directory / (name + suffix), output / (name + suffix))
    shutil.copy2(SOURCE / 'LICENSE', output / 'LICENSE')
    print(output)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--target', help='Rust target triple')
    parser.add_argument('--scene-runtime-cache', type=Path,
                        help='CI-only scene runtime (build-scene-runtime.py --cache), required to be for this tree')
    args = parser.parse_args()
    headless(args.target, args.scene_runtime_cache.resolve() if args.scene_runtime_cache else None)


if __name__ == '__main__':
    main()
