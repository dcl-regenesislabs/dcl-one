#!/usr/bin/env python3
"""Run a compiled Cargo lib test binary recorded in --message-format=json output.

Avoids re-invoking Cargo with a narrower package/feature selection (which triggers a
second feature-unification compile of the workspace) after an unfiltered `cargo test --all`
already compiled and recorded every lib test executable in a `.jsonl` log.

Usage:
  bevy-test-bin.py <messages.jsonl> <crate-name> [test-args ...]

A standalone `--` separator (as in `cargo test <filter> -- --ignored --exact`) is
stripped before forwarding arguments to the test harness, so invocations mirror Cargo.
"""
import json
import os
from pathlib import Path
import subprocess
import sys


def resolve_lib_test(messages_path, crate_name):
    """Return (executable, manifest_dir) for the unique lib test artifact of crate_name."""
    path = Path(messages_path)
    if not path.is_file():
        raise ValueError(f'Cargo message log not found: {path}')
    matches = []
    # Match tooling/bevy-target-cache.py: serde_json leaves U+2028/U+2029 unescaped.
    for line in path.read_text(encoding='utf-8', errors='replace').split('\n'):
        if not line.strip():
            continue
        try:
            message = json.loads(line)
        except ValueError:
            continue
        if not isinstance(message, dict) or message.get('reason') != 'compiler-artifact':
            continue
        executable = message.get('executable')
        target = message.get('target') or {}
        profile = message.get('profile') or {}
        if (
            executable
            and profile.get('test') is True
            and target.get('name') == crate_name
            and 'lib' in (target.get('kind') or ())
        ):
            manifest_path = message.get('manifest_path')
            manifest_dir = Path(manifest_path).parent if manifest_path else None
            matches.append((Path(executable), manifest_dir))
    unique = list(dict.fromkeys(matches))
    if not unique:
        raise ValueError(f'No compiled lib test binary for {crate_name!r} in {path}')
    if len(unique) > 1:
        names = ', '.join(str(exe) for exe, _ in unique)
        raise ValueError(f'Multiple lib test binaries for {crate_name!r} in {path}: {names}')
    executable, manifest_dir = unique[0]
    if not executable.is_file():
        raise ValueError(f'Compiled lib test binary missing on disk: {executable}')
    return executable, manifest_dir


def normalize_args(args):
    """Strip a single Cargo-style `--` separator when present."""
    args = list(args)
    if '--' in args:
        idx = args.index('--')
        return args[:idx] + args[idx + 1 :]
    return args


def main(argv=None):
    argv = list(sys.argv[1:] if argv is None else argv)
    if len(argv) < 2:
        print('usage: bevy-test-bin.py <messages.jsonl> <crate-name> [test-args ...]', file=sys.stderr)
        return 2
    messages_path, crate_name, *rest = argv
    try:
        executable, manifest_dir = resolve_lib_test(messages_path, crate_name)
    except ValueError as error:
        print(f'bevy-test-bin.py: {error}', file=sys.stderr)
        return 1
    env = os.environ.copy()
    env.setdefault('RUST_BACKTRACE', '1')
    cwd = None
    if manifest_dir is not None and manifest_dir.is_dir():
        cwd = str(manifest_dir)
        env['CARGO_MANIFEST_DIR'] = cwd
    result = subprocess.run([str(executable), *normalize_args(rest)], cwd=cwd, env=env)
    return result.returncode


if __name__ == '__main__':
    sys.exit(main())
