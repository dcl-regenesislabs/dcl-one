#!/usr/bin/env python3
"""Fail on a std lock taken with unwrap or expect on a line the change adds to the Explorer's own sources.
Test code is exempt; `--all` lists every case in the tree instead."""
import argparse
import importlib.util
import os
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
_SPEC = importlib.util.spec_from_file_location('bevy_dead_code_check', Path(__file__).with_name('bevy-dead-code-check.py'))
_dead_code = importlib.util.module_from_spec(_SPEC)
_SPEC.loader.exec_module(_dead_code)
without_comments, closing, attributes = _dead_code.without_comments, _dead_code.closing, _dead_code.attributes
SOURCE, SCANNED, SKIP_DIRS = _dead_code.SOURCE, _dead_code.SCANNED, _dead_code.SKIP_DIRS

# Shared test setup lives in a dev-only crate (review.md, R17).
DEV_ONLY = ('crates/pipeline_test/',)
TEST_DIRS = {'tests', 'benches', 'examples'}
# A line holding this comment calls a `read()` or `write()` that is not a std lock.
NOT_A_LOCK = 'not a std lock'
LOCK_UNWRAP = re.compile(r'\.\s*(lock|read|write)\s*\(\s*\)\s*\.\s*(unwrap|expect)\s*\(')
TEST_ATTRIBUTE = re.compile(r'^#\[\s*(?:[\w:]+::)?(?:test|bench|wasm_bindgen_test)\b')
CFG = re.compile(r'^#!?\[\s*cfg\s*\((.*)\)\s*\]$', re.S)
PATH_ATTRIBUTE = re.compile(r'#\[\s*path\s*=\s*"([^"]+)"\s*\]')
MOD_DECLARATION = re.compile(r'(?:pub\s*(?:\([^)]*\))?\s*)?mod\s+(\w+)\s*;')
INCLUDE = re.compile(r'\binclude!\s*\(\s*"([^"]+)"\s*\)')
HUNK = re.compile(r'^@@ -\d+(?:,\d+)? \+(\d+)(?:,(\d+))? @@', re.M)
ADVICE = ('use common::sync::{MutexExt, RwLockExt}, or unwrap_or_else(PoisonError::into_inner) in a crate '
          f'without common (docs/guidelines/code-style.md); a call that is not a std lock carries `// {NOT_A_LOCK}`')


def top_level(arguments):
    """`arguments`, a cfg argument list without spaces, split at its top-level commas."""
    parts, depth, start = [], 0, 0
    for i, c in enumerate(arguments):
        depth += (c == '(') - (c == ')')
        if c == ',' and depth == 0:
            parts.append(arguments[start:i])
            start = i + 1
    parts.append(arguments[start:])
    return [part for part in parts if part]


def test_only(attribute):
    """True when `attribute`, whitespace-collapsed, compiles its item only under test."""
    if TEST_ATTRIBUTE.match(attribute):
        return True
    match = CFG.match(attribute)
    if not match:
        return False
    predicate = re.sub(r'\s+', '', match.group(1))
    if predicate == 'test':
        return True
    return predicate.startswith('all(') and predicate.endswith(')') and 'test' in top_level(predicate[4:-1])


def item_end(code, i):
    """The end of the item that follows the attributes at `code[i:]`."""
    while True:
        while i < len(code) and code[i].isspace():
            i += 1
        if not code.startswith(('#[', '#!['), i):
            break
        i = closing(code, code.index('[', i), '[', ']') + 1
    brace, semicolon = code.find('{', i), code.find(';', i)
    if semicolon >= 0 and (brace < 0 or semicolon < brace):
        return semicolon + 1
    return len(code) if brace < 0 else closing(code, brace, '{', '}') + 1


def leading(code, start):
    """Where the run of outer attributes that holds the one at `code[start]` begins."""
    while True:
        i = start - 1
        while i >= 0 and code[i].isspace():
            i -= 1
        if i < 0 or code[i] != ']':
            return start
        depth = 0
        while i >= 0:
            depth += (code[i] == ']') - (code[i] == '[')
            if depth == 0:
                break
            i -= 1
        if i < 1 or code[i - 1] != '#':
            return start
        start = i - 1


def module_dir(file):
    return file.parent if file.name in ('lib.rs', 'main.rs', 'mod.rs') else file.parent / file.stem


def scan(file):
    """(text, code, test spans, test paths) of `file`; test paths are the files and folders its test-only
    `mod name;` declarations and test-only `include!`s bring in."""
    text = file.read_text(encoding='utf-8', errors='replace')
    commentless, code = without_comments(text), without_comments(text, blank_literals=True)
    spans, paths = [], []
    for start, end, inner, attribute in attributes(commentless, code):
        if not test_only(' '.join(attribute.split())):
            continue
        if inner:
            opening = code.rfind('{', 0, start)
            spans.append((0, len(code)) if opening < 0 else (opening, closing(code, opening, '{', '}') + 1))
            continue
        stop = item_end(code, end)
        spans.append((start, stop))
        paths += [file.parent / match.group(1) for match in INCLUDE.finditer(commentless, start, stop)]
        declaration = MOD_DECLARATION.search(code, end, stop)
        if declaration and code[stop - 1] == ';':
            path = PATH_ATTRIBUTE.search(commentless, leading(code, start), declaration.start())
            if path:
                paths.append(file.parent / path.group(1))
            else:
                folder = module_dir(file) / declaration.group(1)
                paths += [folder.with_suffix('.rs'), folder / 'mod.rs', folder]
    return text, code, spans, paths


def rust_files(source):
    for entry in SCANNED:
        path = source / entry
        for file in ([path] if path.is_file() else sorted(path.rglob('*.rs'))):
            if not SKIP_DIRS & set(file.relative_to(source).parts[:-1]):
                yield file


def offenders(root, added=None):
    """(path, line, call) for each lock unwrap outside test code; with `added` (path to added line
    numbers), only the ones that touch an added line."""
    source = root / SOURCE
    if not source.is_dir():
        raise FileNotFoundError(f'{source}: no Explorer sources to check')
    scanned = {file.resolve(): scan(file) for file in rust_files(source)}
    test_paths = {path.resolve() for *_, paths in scanned.values() for path in paths}
    found = []
    for file, (text, code, spans, _) in scanned.items():
        rel = file.relative_to(source.resolve())
        if rel.as_posix().startswith(DEV_ONLY) or TEST_DIRS & set(rel.parts[:-1]):
            continue
        if file in test_paths or test_paths & set(file.parents):
            continue
        shown = (SOURCE / rel).as_posix()
        lines = None if added is None else added.get(shown)
        if added is not None and not lines:
            continue
        text_lines = text.splitlines()
        for match in LOCK_UNWRAP.finditer(code):
            if any(start <= match.start() < stop for start, stop in spans):
                continue
            first = code.count('\n', 0, match.start()) + 1
            last = first + code.count('\n', match.start(), match.end())
            touched = range(first, last + 1)
            if any(NOT_A_LOCK in text_lines[n - 1] for n in touched):
                continue
            if lines is None or lines & set(touched):
                found.append((shown, first, re.sub(r'\s+', '', match.group(0)) + ')'))
    return found


def git(root, *args):
    return subprocess.run(['git', *args], cwd=root, check=True, capture_output=True, text=True, timeout=120).stdout


def comparison_base(root, fallback):
    """The first parent when HEAD is a merge (a pull request's merge commit), else `fallback`, fetched
    when missing; None without one."""
    try:
        header = git(root, 'cat-file', 'commit', 'HEAD').split('\n\n', 1)[0]
    except subprocess.CalledProcessError:
        header = ''
    # A shallow checkout grafts the parents away from `rev-list`, not from the commit object.
    parents = [line.split()[1] for line in header.splitlines() if line.startswith('parent ')]
    base = parents[0] if len(parents) == 2 else fallback
    if base and not re.fullmatch(r'[0-9a-f]{40}', base):
        base = subprocess.run(['git', 'rev-parse', '--verify', '--quiet', f'{base}^{{commit}}'], cwd=root,
                              capture_output=True, text=True).stdout.strip()
    if not base or not re.fullmatch(r'[0-9a-f]{40}', base) or base == '0' * 40:
        return None
    if subprocess.run(['git', 'cat-file', '-e', f'{base}^{{commit}}'], cwd=root, capture_output=True).returncode:
        subprocess.run(['git', 'fetch', '--no-tags', '--depth=1', 'origin', base], cwd=root, check=True, timeout=120)
    return base


def added_lines(root, base):
    """Each Rust path under the sources mapped to the line numbers the working tree adds over `base`."""
    diff = git(root, 'diff', '-U0', '--no-renames', '--no-color', base, '--', f'{SOURCE}/*.rs')
    added, path = {}, None
    for line in diff.splitlines():
        if line.startswith('+++ '):
            path = line[6:] if line.startswith('+++ b/') else None
        elif path and (hunk := HUNK.match(line)):
            start, count = int(hunk.group(1)), int(hunk.group(2) or 1)
            added.setdefault(path, set()).update(range(start, start + count))
    return added


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument('--root', type=Path, default=ROOT)
    parser.add_argument('--base', default=os.environ.get('BASE_SHA', ''), help='commit to compare with')
    parser.add_argument('--all', action='store_true', help='list every case in the tree, not only added lines')
    args = parser.parse_args()
    added = None
    if not args.all:
        base = comparison_base(args.root, args.base)
        if base is None:
            print('No commit to compare with; nothing checked. --all lists every case.')
            return 0
        added = added_lines(args.root, base)
    try:
        found = offenders(args.root, added)
    except FileNotFoundError as error:
        print(error, file=sys.stderr)
        return 2
    for rel, line, call in found:
        print(f'{rel}:{line}: {call}: {ADVICE}', file=sys.stderr)
    return 1 if found else 0


if __name__ == '__main__':
    sys.exit(main())
