#!/usr/bin/env python3
"""Check that every copy of a tool version listed in tooling/versions-copies.toml agrees with
tooling/versions.toml. Exits 1 when a copy differs, or when a listed file or glob holds no copy."""
from pathlib import Path
import re
import subprocess
import sys
import tomllib

ROOT = Path(__file__).resolve().parents[1]
MANIFEST = 'tooling/versions.toml'
COPIES = 'tooling/versions-copies.toml'
TRIMMED = '.,;:)+_-'


def glob_regex(glob):
    """`*` matches within a path segment, `**` any number of segments."""
    parts = []
    for index, segment in enumerate(glob.split('/')):
        last = index == glob.count('/')
        if segment == '**':
            parts.append('.*' if last else '(?:[^/]+/)*')
            continue
        parts.append('[^/]*'.join(re.escape(piece) for piece in segment.split('*')))
        if not last:
            parts.append('/')
    return re.compile(''.join(parts) + r'\Z')


def dotted_agree(copy, version):
    """Equal, or one extends the other by dotted parts (24 and 24.16.0)."""
    return copy == version or copy.startswith(version + '.') or version.startswith(copy + '.')


def agrees(value, version, entry, exact):
    """Whether the copy's `value` writes `version`. Only a tool compared by major version or as a
    minimum may be written shorter; an exact pin is written whole."""
    if 'separator' in entry:
        value = value.replace(entry['separator'], '.')
    if entry.get('part') == 'suffix':
        suffix = re.split('[-+]', version, maxsplit=1)
        return len(suffix) == 2 and suffix[1] == value
    return value == version if exact else dotted_agree(value, version)


def occurrences(text, regex):
    """(line, version) for each match; the version without its trailing punctuation."""
    for match in re.finditer(regex, text):
        line = text.count('\n', 0, match.start('version')) + 1
        yield line, match.group('version').rstrip(TRIMMED)


def check(root, manifest, copies, tracked):
    """The problems, and the number of copies that agree."""
    tools = manifest['tools']
    problems = []
    agreeing = 0
    for entry in copies['copies']:
        unknown = [name for name in entry['tools'] if name not in tools]
        if unknown:
            problems.append(f'{COPIES}: unknown tool {", ".join(unknown)}')
            continue
        regex = re.compile(entry['regex'])
        if 'version' not in regex.groupindex:
            problems.append(f'{COPIES}: `{entry["regex"]}` has no `version` group')
            continue
        pins = [(tools[name]['version'], tools[name].get('match', 'exact') == 'exact') for name in entry['tools']]
        pinned = ' or '.join(version for version, _ in pins)
        includes = [glob_regex(glob) for glob in entry['files']]
        excludes = [glob_regex(glob) for glob in entry.get('exclude', [])]
        matched = set()
        for path in tracked:
            if not any(glob.match(path) for glob in includes) or any(glob.match(path) for glob in excludes):
                continue
            try:
                text = (root / path).read_text(encoding='utf-8').replace('\r\n', '\n')
            except (OSError, UnicodeDecodeError):
                continue
            for line, value in occurrences(text, regex):
                matched.add(path)
                if any(agrees(value, version, entry, exact) for version, exact in pins):
                    agreeing += 1
                else:
                    problems.append(f'{path}:{line}: `{value}`; {MANIFEST} pins {pinned}')
        lost = [glob for glob, compiled in zip(entry['files'], includes) if not any(compiled.match(p) for p in matched)]
        if lost:
            problems.append(f'no copy of {", ".join(entry["tools"])} matches `{entry["regex"]}` in {", ".join(lost)}; update {COPIES}')
    return problems, agreeing


def main():
    manifest = tomllib.loads((ROOT / MANIFEST).read_text(encoding='utf-8'))
    copies = tomllib.loads((ROOT / COPIES).read_text(encoding='utf-8'))
    listing = subprocess.run(['git', 'ls-files', '-z'], cwd=ROOT, check=True, capture_output=True, text=True).stdout
    tracked = [path for path in listing.split('\0') if path]
    problems, agreeing = check(ROOT, manifest, copies, tracked)
    if not problems:
        print(f'{agreeing} copies of the pinned versions agree with {MANIFEST}.')
        return 0
    for problem in problems:
        print(problem)
    print(f'\n{len(problems)} disagree with {MANIFEST}. Change a version in the manifest and every copy together.')
    return 1


if __name__ == '__main__':
    sys.exit(main())
