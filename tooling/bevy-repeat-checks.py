#!/usr/bin/env python3
"""Fail on lines a change adds to the Explorer that repeat findings its reviews keep raising.
Only added lines count, against the merge base with origin/main or `--base`; `--all` lists every existing hit."""
import argparse
import importlib.util
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
EXPLORER = 'rendering/bevy-explorer/'
SOURCE = EXPLORER + 'source/'
SKIP_PARTS = {'vendor', 'patches', 'target', 'node_modules', 'dist'}
GUIDELINES = EXPLORER + 'docs/guidelines/'
# Pages the public-prose rule lets name the other client, the rule itself and legal notices.
PROSE_EXEMPT = {GUIDELINES + name for name in ('contributing.md', 'decisions.md', 'oddities.md',
                                                'porting-from-unity.md', 'benchmark.md')}
LEGAL = re.compile(r'(^|/)(LICEN[CS]E[^/]*|[A-Z_]*NOTICE[^/]*)$')
OTHER_CLIENT = re.compile(r'\bunity(?:\b|[-_])|unity-explorer|\b[A-Z]\w*\.cs\b(?!\.\w)', re.I)
PORTING_LINK = re.compile(r'porting-from-unity\.md', re.I)
CODE_SUFFIXES = {'.rs', '.wgsl', '.ts', '.tsx', '.js', '.mjs', '.cjs', '.jsx'}
HASH_COMMENT_SUFFIXES = {'.toml', '.yml', '.yaml', '.sh', '.py', '.nix'}
JS_SUFFIXES = {'.ts', '.tsx', '.js', '.mjs', '.cjs', '.jsx'}
CONST_SUFFIXES = {'.rs', '.wgsl'} | JS_SUFFIXES
RUST_CONST = re.compile(r'(?m)^[ \t]*(?:pub(?:\s*\([^)]*\))?\s+)?(?:const|static)\s+(?:mut\s+)?([A-Z][A-Z0-9_]+)\s*:[^=;]*=')
WGSL_CONST = re.compile(r'(?m)^[ \t]*const\s+([A-Z][A-Z0-9_]+)\s*(?::[^=;]*)?=')
# Per-file state, empty lists and references to another constant are not shared values.
UNSHARED_VALUE = re.compile(r'^(?:[\w:<>]*::new\(\)|(?:\w+::)+\w+|&?\[\]|""|\'\'|[A-Z_][A-Z0-9_]*)$')
JS_CONST = re.compile(r'(?m)^[ \t]*(?:export\s+)?const\s+([A-Z][A-Z0-9_]+)\s*(?::[^=;\n]*)?=')
SYNC_NOTE = re.compile(r'\bmust\s+(?:match|equal|mirror)|\bkeep\w*\s+(?:\w+\s+)?in\s+sync|\bkept\s+in\s+sync|\bin\s+sync\s+with', re.I)
TEST_PART = re.compile(r'(^|[_-])(tests?|fixtures?|__tests__)($|[_-])|\.(test|spec)$')
TEST_ITEM = re.compile(r'#\s*\[\s*(?:cfg\s*\(\s*(?:all\s*\(\s*)?test\b|(?:\w+\s*::\s*)*test\b)')
TEST_FEATURE_CFG = re.compile(r'\bcfg(?:_attr)?\s*!?\s*\(.*\bfeature\s*=\s*"[^"]*test[^"]*"', re.I)
WGSL_TEXT = re.compile(r'(?:include_str!|read_to_string)\s*\([^)]*\.wgsl')
SHADER_SEARCH = re.compile(r'\b(\w*(?:shader|wgsl)\w*)\s*\.\s*contains\s*\(', re.I)
CHECKS = {
    'other-client': 'names the other Decentraland client: apply the public-prose rule in docs/guidelines/contributing.md',
    'repeated-const': 'reuse the existing constant instead of a copy kept in step by hand',
    'test-feature': 'a cargo feature for tests: test through the shipped code path instead (review rule R17)',
    'shader-text-test': 'a test reads shader text: write a pipeline-compile test instead (review rule R20)',
}

_spec = importlib.util.spec_from_file_location('bevy_dead_code_check', Path(__file__).with_name('bevy-dead-code-check.py'))
_dead_code = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(_dead_code)


def git(root, *args):
    return subprocess.run(['git', *args], cwd=root, check=True, capture_output=True, text=True).stdout


def in_scope(path):
    return path.startswith(EXPLORER) and not SKIP_PARTS & set(path.split('/')[:-1])


def added_lines(root, base):
    """Map each Explorer path the diff from `base` to the working tree adds lines to, to those line numbers."""
    diff = git(root, 'diff', '-U0', '--find-renames', '--no-color', '--no-ext-diff', base, '--', EXPLORER)
    added, path = {}, None
    for line in diff.splitlines():
        if line.startswith('+++ '):
            path = line[6:] if line.startswith('+++ b/') else None
        elif line.startswith('@@') and path:
            start, _, count = re.match(r'@@ -\S+ \+(\d+)(,(\d+))? @@', line).groups()
            count = 1 if count is None else int(count)
            added.setdefault(path, set()).update(range(int(start), int(start) + count))
    return {path: lines for path, lines in added.items() if in_scope(path) and lines}


def tracked(root):
    return [path for path in git(root, 'ls-files', '-z', '--', EXPLORER).split('\0') if path and in_scope(path)]


def suffix(path):
    return Path(path).suffix.lower()


def without_js_comments(text):
    """`text` with JS/TS comments blanked to spaces, keeping offsets and newlines."""
    out, i, n = [], 0, len(text)
    while i < n:
        c = text[i]
        if c in '"\'`':
            end = i + 1
            while end < n and text[end] != c and not (c != '`' and text[end] == '\n'):
                end += 2 if text[end] == '\\' else 1
            end = min(end + 1, n)
        elif text.startswith('//', i) or text.startswith('/*', i):
            end = text.find('\n' if text[i + 1] == '/' else '*/', i + 2)
            end = n if end < 0 else end + (0 if text[i + 1] == '/' else 2)
            out.append(re.sub(r'[^\n]', ' ', text[i:end]))
            i = end
            continue
        else:
            end = i + 1
        out.append(text[i:end])
        i = end
    return ''.join(out)


def code_of(path, text):
    """`path`'s text with comments blanked, or None for a file that is not engine code."""
    if suffix(path) in JS_SUFFIXES:
        return without_js_comments(text)
    if suffix(path) in {'.rs', '.wgsl'}:
        return _dead_code.without_comments(text)
    return None


def line_of(text, offset):
    return text.count('\n', 0, offset) + 1


def test_lines(path, code):
    """None for a test or fixture file, else the lines of Rust items under #[test] or #[cfg(test)]."""
    parts = [Path(part).stem if index == len(path.split('/')) - 1 else part for index, part in enumerate(path.split('/'))]
    if any(TEST_PART.search(part) for part in parts):
        return None
    lines = set()
    if suffix(path) == '.rs':
        blank = _dead_code.without_comments(code, blank_literals=True)
        for match in TEST_ITEM.finditer(blank):
            brace, semicolon = blank.find('{', match.end()), blank.find(';', match.end())
            if brace < 0 or 0 <= semicolon < brace:
                end = semicolon if semicolon >= 0 else len(blank)
            else:
                end = _dead_code.closing(blank, brace, '{', '}')
            lines.update(range(line_of(blank, match.start()), line_of(blank, end) + 1))
    return lines


def is_test(tests, number):
    return tests is None or number in tests


def constants(path, code):
    """Yield (name, value, line) for each upper-case const or static `code` defines."""
    pattern = {'.rs': RUST_CONST, '.wgsl': WGSL_CONST}.get(suffix(path), JS_CONST)
    for match in pattern.finditer(code):
        i, depth = match.end(), 0
        while i < len(code):
            c = code[i]
            if c in '([{':
                depth += 1
            elif c in ')]}':
                depth -= 1
            elif depth <= 0 and (c == ';' or (c == '\n' and suffix(path) in JS_SUFFIXES and code[match.end():i].strip())):
                break
            i += 1
        value = re.sub(r'\s+', '', code[match.end():i])
        if value and not UNSHARED_VALUE.match(value):
            yield match.group(1), value, line_of(code, match.start())


def comment_text(path, line):
    """The part of `line` a reader takes as prose: all of a document, the comment of a code line."""
    if suffix(path) in CODE_SUFFIXES:
        stripped = line.lstrip()
        if stripped.startswith(('*', '/*')):
            return line
        index = line.find('//')
        return line[index:] if index >= 0 else ''
    if suffix(path) in HASH_COMMENT_SUFFIXES:
        index = line.find('#')
        return line[index:] if index >= 0 else ''
    return line


def check_other_client(path, lines, added):
    if path in PROSE_EXEMPT or LEGAL.search(path):
        return
    for number in added:
        if OTHER_CLIENT.search(PORTING_LINK.sub('', comment_text(path, lines[number - 1]))):
            yield number, 'other-client'


def check_test_feature(path, lines, added):
    if path.startswith(SOURCE) and Path(path).name == 'Cargo.toml':
        table = None
        for number, line in enumerate(lines, 1):
            header = re.match(r'\s*\[([^\]]+)\]', line)
            if header:
                table = header.group(1).strip()
            elif number in added and table == 'features' and re.match(r'\s*"?[\w-]*test[\w-]*"?\s*=', line, re.I):
                yield number, 'test-feature'
    elif path.startswith(SOURCE) and suffix(path) == '.rs':
        for number in added:
            if TEST_FEATURE_CFG.search(lines[number - 1]):
                yield number, 'test-feature'


def check_shader_text(path, code_lines, added, tests):
    if suffix(path) != '.rs':
        return
    for number in added:
        if not is_test(tests, number):
            continue
        line = code_lines[number - 1]
        searches = [m for m in SHADER_SEARCH.finditer(line) if not m.group(1).lower().endswith('defs')]
        if WGSL_TEXT.search(line) or searches:
            yield number, 'shader-text-test'


def check_repeated_consts(files, added):
    """Hits for an added const whose name and value another file defines, or an added sync note beside a const."""
    defined = {}
    for path, (_, code, tests) in files.items():
        for name, value, number in constants(path, code):
            if not is_test(tests, number):
                defined.setdefault((name, value), []).append((path, number))
    for places in defined.values():
        for path, number in places:
            others = [f'{other}:{line}' for other, line in places if other != path]
            if number in added.get(path, ()) and others:
                yield path, number, 'repeated-const', f'same name and value at {others[0]}'
    for path, numbers in added.items():
        if path not in files:
            continue
        lines, code, tests = files[path]
        starts = {number for _, _, number in constants(path, code) if not is_test(tests, number)}
        for number in numbers:
            if SYNC_NOTE.search(comment_text(path, lines[number - 1])) and starts & set(range(number, number + 4)):
                yield path, number, 'repeated-const', ''


def read(root, path):
    """(lines, comment-free code or None, test lines) of a tracked text file, or None for binary or missing."""
    file = root / path
    if not file.is_file():
        return None
    data = file.read_bytes()
    if b'\0' in data:
        return None
    text = data.decode('utf-8', errors='replace')
    code = code_of(path, text)
    return text.splitlines(), code, test_lines(path, code) if code is not None else set()


def hits(root, added):
    """(path, line, check, note) for each hit on the `added` lines, or on every line when `added` is None."""
    paths = [path for path in tracked(root) if added is None or path in added
             or (path.startswith(SOURCE) and suffix(path) in CONST_SUFFIXES)]
    files = {path: read(root, path) for path in paths}
    files = {path: parsed for path, parsed in files.items() if parsed is not None}
    if added is None:
        added = {path: set(range(1, len(lines) + 1)) for path, (lines, _, _) in files.items()}
    found = []
    for path, numbers in sorted(added.items()):
        if path not in files:
            continue
        lines, code, tests = files[path]
        numbers = {number for number in numbers if number <= len(lines)}
        found += [(path, n, check, '') for n, check in check_other_client(path, lines, numbers)]
        found += [(path, n, check, '') for n, check in check_test_feature(path, lines, numbers)]
        if code is not None:
            found += [(path, n, check, '') for n, check in check_shader_text(path, code.splitlines(), numbers, tests)]
    consts = {path: parsed for path, parsed in files.items()
              if path.startswith(SOURCE) and suffix(path) in CONST_SUFFIXES and parsed[1] is not None}
    found += list(check_repeated_consts(consts, added))
    return sorted(set(found))


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument('--root', type=Path, default=ROOT)
    parser.add_argument('--base', help='compare with this commit instead of the merge base with origin/main')
    parser.add_argument('--all', action='store_true', help='list every existing hit and exit 0')
    args = parser.parse_args()
    if args.all:
        found = hits(args.root, None)
    else:
        base = args.base or git(args.root, 'merge-base', 'origin/main', 'HEAD').strip()
        found = hits(args.root, added_lines(args.root, base))
    for path, number, check, note in found:
        print(f'{path}:{number}: [{check}] {CHECKS[check]}' + (f' ({note})' if note else ''), file=sys.stderr)
    if args.all:
        for check in CHECKS:
            print(f'{check}: {sum(1 for hit in found if hit[2] == check)}')
        return 0
    return 1 if found else 0


if __name__ == '__main__':
    sys.exit(main())
