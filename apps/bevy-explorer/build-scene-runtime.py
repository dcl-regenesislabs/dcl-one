#!/usr/bin/env python3
"""Build what scenes run in, and put it where a client reads it.

The interpreter guest (js_guest.wasm), what a deployed scene is rewritten onto the guest's
native core with (tables.txt, library.js), and that rewrite as a module of its own
(scene_rewrite.wasm), which both hosts run a scene's bundle through. rendering/bevy-explorer/scene-runtime/README.md says what each is built
from and what the build needs.

  build-scene-runtime.py             build, then place for a native client and for the web
  build-scene-runtime.py --native    place for a native client only (assets/scene-runtime)
  build-scene-runtime.py --web       place for the web only (deploy/web/engine/pkg-guest, pkg-rewrite)
  build-scene-runtime.py key         the key of what the files are built from

With --cache <directory> a build that the directory already holds for the same inputs is
placed without building, and a new build is left there. CI keeps that directory between jobs.
"""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

APP = Path(__file__).resolve().parent
ROOT = APP.parents[1]
SOURCE = ROOT / 'rendering/bevy-explorer/source'
RUNTIME = ROOT / 'rendering/bevy-explorer/scene-runtime'
SDK = ROOT / 'library/js-sdk-toolchain'
spec = importlib.util.spec_from_file_location('play_artifact', ROOT / 'tooling/play-artifact.py')
artifact = importlib.util.module_from_spec(spec)
spec.loader.exec_module(artifact)

MANIFEST = 'scene-runtime.json'
FILES = ('js_guest.wasm', 'tables.txt', 'library.js', 'scene_rewrite.wasm')
# Where a native client looks (crates/dcl_wasmtime) and where the page fetches from (deploy/web/engine).
NATIVE = {'js_guest.wasm': 'assets/scene-runtime/js_guest.wasm',
          'scene_rewrite.wasm': 'assets/scene-runtime/scene_rewrite.wasm',
          'tables.txt': 'assets/scene-runtime/tables.txt',
          'library.js': 'assets/scene-runtime/library.js'}
WEB = {'js_guest.wasm': 'deploy/web/engine/pkg-guest/js_guest.wasm',
       'scene_rewrite.wasm': 'deploy/web/engine/pkg-rewrite/scene_rewrite.wasm',
       'tables.txt': 'deploy/web/engine/pkg-rewrite/tables.txt',
       'library.js': 'deploy/web/engine/pkg-rewrite/library.js'}
WASM = b'\0asm\x01\0\0\0'
# 512 MiB: what the hosts hold a guest's memory to (crates/dcl_wasmtime, deploy/web/engine/scene_guest.js).
# A browser refuses the interpreter guest more only past what its module declares.
GUEST_MEMORY_PAGES = 8192


def run(*args, cwd, env=None):
    started = time.monotonic()
    subprocess.run([str(arg) for arg in args], cwd=cwd, env=env, check=True)
    print(f'{" ".join(map(str, args))}: {time.monotonic() - started:.1f}s', flush=True)


def key(root=ROOT):
    """Identical inputs give identical keys on every system: a file is its blob in the index, so a
    checkout's line endings do not matter. An edit that is not staged is not seen, which is why a
    build is only reused from a --cache directory."""
    listed = subprocess.check_output(
        ['git', 'ls-files', '--stage', '-z', '--', *artifact.SCENE_RUNTIME], cwd=root).decode()
    blobs = {}
    for row in filter(None, listed.split('\0')):
        attributes, path = row.split('\t', 1)
        if not path.endswith('.md'):
            blobs[path] = attributes.split()[1]
    if not any(path.startswith(artifact.SCENE_RUNTIME[0]) for path in blobs):
        raise SystemExit('The scene runtime has no tracked inputs here: run from a checkout')
    return hashlib.sha256(json.dumps(blobs, sort_keys=True).encode()).hexdigest()


def memory_maximum(module):
    """The pages a module lets its memory grow to: None unless its memory section declares one
    memory with a maximum and nothing else (not shared, not 64-bit)."""
    def number(at):
        value = shift = 0
        while True:
            value |= (module[at] & 0x7f) << shift
            shift += 7
            at += 1
            if not module[at - 1] & 0x80:
                return value, at
    try:
        at = len(WASM)
        while at < len(module):
            section = module[at]
            size, at = number(at + 1)
            if section == 5:
                if module[at:at + 2] != b'\x01\x01':
                    return None
                _, at = number(at + 2)
                return number(at)[0]
            at += size
    except IndexError:
        pass
    return None


def inventory(directory):
    files = {}
    for name in FILES:
        path = directory / name
        if path.is_symlink() or not path.is_file() or not path.stat().st_size:
            raise ValueError(f'The scene runtime is missing {name}')
        data = path.read_bytes()
        if name.endswith('.wasm') and data[:8] != WASM:
            raise ValueError(f'Invalid WASM module: {name}')
        if name == 'js_guest.wasm' and not 0 < (memory_maximum(data) or 0) <= GUEST_MEMORY_PAGES:
            raise ValueError(f'{name} does not declare a memory maximum within 512 MiB')
        files[name] = hashlib.sha256(data).hexdigest()
    return files


def verify(directory, inputs):
    if directory.is_symlink() or (directory / MANIFEST).is_symlink():
        raise ValueError('Linked scene runtime cache or manifest')
    meta = json.loads((directory / MANIFEST).read_text())
    if meta.get('format') != 1 or meta.get('inputs') != inputs:
        raise ValueError('Scene runtime inputs differ; rebuild it')
    if meta.get('files') != inventory(directory):
        raise ValueError('Scene runtime checksum or file inventory mismatch')
    return meta


def sdk(env):
    """The rewrite's library is built from this repository's SDK, with the SDK's own bundler."""
    run('make', 'install', cwd=SDK, env=env)
    run('make', 'build', cwd=SDK, env=env)


def sdk_lacks():
    """What the SDK is not, of what the library's build needs: installed (sdk-commands' bundler, in
    that package's folder or hoisted to the SDK's) and built (the generated components)."""
    bundler = [SDK / 'packages/@dcl/sdk-commands/node_modules/esbuild', SDK / 'node_modules/esbuild']
    needed = {'installed': any(path.exists() for path in bundler),
              'built': (SDK / 'packages/@dcl/ecs/src/components/generated').exists()}
    return [why for why, there in needed.items() if not there]


def build(output, with_sdk):
    env = {**os.environ}
    if with_sdk and sdk_lacks():
        sdk(env)
    for why in sdk_lacks():
        raise SystemExit(f'The SDK in library/js-sdk-toolchain is not {why} (make install, then make build), '
                         'or pass --sdk to have that done')
    run('sh', RUNTIME / 'build_js_guest.sh', '--locked', cwd=RUNTIME, env=env)
    output.mkdir(parents=True, exist_ok=True)
    shutil.copy2(RUNTIME / 'built/js_guest.wasm', output / 'js_guest.wasm')
    rewrite = RUNTIME / 'scene_rewrite'
    run('cargo', 'run', '--release', '--locked', '--', 'pack', rewrite / 'tables', output / 'tables.txt',
        cwd=rewrite, env=env)
    run('node', RUNTIME / 'rewrite-library/build.js', cwd=RUNTIME, env=env)
    shutil.copy2(RUNTIME / 'rewrite-library/out/library.js', output / 'library.js')
    # Built from its own folder: built from the engine's it would take the engine's wasm flags
    # (threads, a memory handed in).
    run('cargo', 'build', '--release', '--locked', '--lib', '--target', 'wasm32-unknown-unknown',
        cwd=rewrite, env=env)
    shutil.copy2(rewrite / 'target/wasm32-unknown-unknown/release/scene_rewrite.wasm', output / 'scene_rewrite.wasm')


def pack(directory, inputs):
    meta = {'format': 1, 'inputs': inputs, 'files': inventory(directory)}
    (directory / MANIFEST).write_text(json.dumps(meta, sort_keys=True, indent=2) + '\n')
    return verify(directory, inputs)


def place(directory, places):
    for layout in places:
        # Only what is built: a file of an earlier layout must not stay beside it.
        for folder in {(SOURCE / target).parent for target in layout.values()}:
            if folder.exists():
                shutil.rmtree(folder)
            folder.mkdir(parents=True)
        for name, target in layout.items():
            shutil.copy2(directory / name, SOURCE / target)
            print(f'{name} -> {(SOURCE / target).relative_to(ROOT).as_posix()}', flush=True)


def runtime(cache, require_cache, with_sdk, places):
    inputs = key()
    if cache:
        try:
            verify(cache, inputs)
            print(f'Reusing the scene runtime built for {inputs[:16]}', flush=True)
            return place(cache, places)
        except (OSError, ValueError) as error:
            if require_cache:
                raise SystemExit(f'No scene runtime for these inputs in {cache}: {error}')
    elif require_cache:
        raise SystemExit('--require-cache needs --cache')
    with tempfile.TemporaryDirectory(dir=cache.parent if cache else None) as temporary:
        staged = Path(temporary) / 'scene-runtime'
        build(staged, with_sdk)
        pack(staged, inputs)
        place(staged, places)
        if cache:
            # One disposable slot: a partial write cannot become a valid cache hit.
            if cache.exists():
                shutil.rmtree(cache)
            staged.rename(cache)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('command', nargs='?', choices=('key',), help='print the key of the inputs and stop')
    parser.add_argument('--cache', type=Path, help='a build kept for its exact inputs: reused when it matches')
    parser.add_argument('--require-cache', action='store_true',
                        help='fail where --cache holds no build for these inputs, instead of building')
    parser.add_argument('--sdk', action='store_true',
                        help='install and build the SDK in library/js-sdk-toolchain where that has not been done')
    parser.add_argument('--native', action='store_true', help='place for a native client only')
    parser.add_argument('--web', action='store_true', help='place for the web only')
    args = parser.parse_args()
    if args.command == 'key':
        print(key())
        return
    places = [layout for layout, chosen in ((NATIVE, args.native), (WEB, args.web)) if chosen] or [NATIVE, WEB]
    if args.cache:
        args.cache.parent.mkdir(parents=True, exist_ok=True)
    runtime(args.cache.resolve() if args.cache else None, args.require_cache, args.sdk, places)


if __name__ == '__main__':
    main()
