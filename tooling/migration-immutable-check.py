#!/usr/bin/env python3
"""Hold the steps under schemas/migrations/ that the base revision has byte-identical.

A step that may have run on a database is never edited or deleted: a change to the schema
is a new step. The check compares every file the base revision has under
schemas/migrations/ with the working tree and fails listing each one that is modified or
gone (a renamed step is gone). Steps the base does not have pass.

The base is the merge base of HEAD with a ref: --base, else MIGRATION_BASE, else
origin/main. CI (structure.yml) sets MIGRATION_BASE to the pull request's base commit, so
there a step the pull request's base already has is held; locally, without MIGRATION_BASE,
one the merge base with origin/main has. The checkout needs that ref and the history down
to the merge base (actions/checkout with fetch-depth: 0). A base that cannot be resolved
is an error, or a notice and a pass with --allow-missing-base (exit 0, or --unchecked-exit's
code, so a runner can tell a pass that checked nothing).

Only a step's bytes count: a change of its file mode passes, since the migration runner
records the digest of the step's text.

  tooling/migration-immutable-check.py                        check against origin/main
  tooling/migration-immutable-check.py --base <ref>           check against another ref
  tooling/migration-immutable-check.py --allow-missing-base   pass when the base is unavailable
  tooling/migration-immutable-check.py --allow-missing-base --unchecked-exit 75
                                                              exit 75 when nothing was checked
"""
import argparse
import os
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
STEPS = 'schemas/migrations'
DEFAULT_BASE = 'origin/main'
BASE_ENV = 'MIGRATION_BASE'


class MissingBase(Exception):
    pass


# What a hook's git sets to name its repository; --root names the one checked.
HOOK_ENV = ('GIT_DIR', 'GIT_WORK_TREE', 'GIT_COMMON_DIR', 'GIT_INDEX_FILE', 'GIT_PREFIX')


def git(root, *args):
    env = {key: value for key, value in os.environ.items() if key not in HOOK_ENV}
    return subprocess.run(['git', '-C', str(root), *args], check=True, capture_output=True, env=env).stdout


def merge_base(root, ref):
    """The merge base of HEAD with ref."""
    try:
        git(root, 'rev-parse', '--verify', '--quiet', '--end-of-options', f'{ref}^{{commit}}')
        return git(root, 'merge-base', 'HEAD', ref).decode().strip()
    except subprocess.CalledProcessError as e:
        raise MissingBase(f'base {ref!r} is not available, or shares no history with HEAD '
                          '(fetch it with its history, or pass --base)') from e


def base_steps(root, base):
    """Each file the base has under schemas/migrations/, with its blob."""
    out = git(root, 'ls-tree', '-r', '-z', base, '--', STEPS).decode()
    steps = {}
    for entry in filter(None, out.split('\0')):
        meta, path = entry.split('\t', 1)
        steps[path] = meta.split()[2]
    return steps


def problems(root, ref):
    base = merge_base(root, ref)
    out = []
    for path, blob in sorted(base_steps(root, base).items()):
        file = root / path
        if not file.is_file():
            out.append(f'{path}: deleted; a step {ref} has stays (base {base[:12]})')
        elif file.read_bytes() != git(root, 'cat-file', 'blob', blob):
            out.append(f'{path}: modified; a step {ref} has is never edited, add a new step (base {base[:12]})')
    return out


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--root', type=Path, default=ROOT)
    parser.add_argument('--base', default=os.environ.get(BASE_ENV) or DEFAULT_BASE,
                        help=f'the ref whose merge base with HEAD holds the steps (default: ${BASE_ENV}, else {DEFAULT_BASE})')
    parser.add_argument('--allow-missing-base', action='store_true',
                        help='pass with a notice when the base cannot be resolved')
    parser.add_argument('--unchecked-exit', type=int, default=0, metavar='CODE',
                        help='exit code of that pass, which checked nothing (default 0)')
    args = parser.parse_args()
    try:
        out = problems(args.root.resolve(), args.base)
    except MissingBase as e:
        if args.allow_missing_base:
            print(f'migration steps: {e}; nothing checked', file=sys.stderr)
            return args.unchecked_exit
        print(f'migration steps: {e}', file=sys.stderr)
        return 1
    for line in out:
        print(line, file=sys.stderr)
    return 1 if out else 0


if __name__ == '__main__':
    sys.exit(main())
