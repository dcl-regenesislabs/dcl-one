#!/usr/bin/env python3
"""Build and collect the Explorer headless engine, its scene sidecar and the movement scene."""
import argparse
import os
from pathlib import Path
import shutil
import subprocess

APP = Path(__file__).resolve().parent
ROOT = APP.parents[1]
SOURCE = ROOT / 'rendering/bevy-explorer/source'


def run(*args):
    subprocess.run(args, cwd=SOURCE, check=True)


def pnpm(*args):
    # A shell with pnpm on its PATH sets PNPM=pnpm, as build-web.py and the justfile read it. Windows
    # starts corepack (corepack.cmd) only by its full path.
    program, *command = tuple(os.environ.get('PNPM', '').split()) or ('corepack', 'pnpm@12.21.0')
    if os.name == 'nt':
        program = shutil.which(program) or program
    run(program, *command, *args)


def movement_scene():
    """Export the movement scene into assets/movement-scene: a client run's default portable, found
    beside the executable (src/bundled.rs) as the desktop bundle's is."""
    pnpm('--dir', 'movement-scene', 'install', '--frozen-lockfile', '--ignore-scripts')
    pnpm('--dir', 'movement-scene', 'run', 'export-native')
    export = SOURCE / 'assets/movement-scene'
    if not (export / 'MovementScene/about').is_file():
        raise SystemExit(f'Missing movement scene export: {export}/MovementScene/about')
    return export


def cargo_build(*args):
    messages = os.environ.get('CARGO_MESSAGES')
    if not messages:
        run('cargo', 'build', *args)
        return
    Path(messages).parent.mkdir(parents=True, exist_ok=True)
    with open(messages, 'a', encoding='utf-8') as output:
        subprocess.run(('cargo', 'build', *args, '--message-format=json-render-diagnostics'),
                       cwd=SOURCE, check=True, stdout=output)


def headless(target=None):
    flags = ['--target', target] if target else []
    scene = movement_scene()
    cargo_build('--release', '--locked', *flags, '-p', 'dcl_deno_ipc')
    cargo_build('--release', '--locked', *flags, '--bin', 'headless',
                '--no-default-features', '--features', 'headless,livekit')
    directory = SOURCE / 'target' / (target or '') / 'release'
    output = APP / 'dist/headless' / (target or 'native')
    output.mkdir(parents=True, exist_ok=True)
    suffix = '.exe' if 'windows' in (target or '') or os.name == 'nt' else ''
    for name in ('headless', 'dcl_deno_ipc'):
        shutil.copy2(directory / (name + suffix), output / (name + suffix))
    shutil.copy2(SOURCE / 'LICENSE', output / 'LICENSE')
    shutil.rmtree(output / 'assets/movement-scene', ignore_errors=True)
    shutil.copytree(scene, output / 'assets/movement-scene')
    print(output)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--target', help='Rust target triple')
    args = parser.parse_args()
    headless(args.target)


if __name__ == '__main__':
    main()
