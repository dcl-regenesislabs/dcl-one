#!/usr/bin/env python3
"""Decide which Creator Hub e2e suites a pull request requires, and whether its label runs them."""
import argparse
from dataclasses import dataclass, field
from datetime import datetime
import importlib.util
import json
import os
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parents[1]
SELECTION = ROOT / 'apps/creator-hub/e2e-selection.json'
STATUS_LIMIT = 140
ALL = frozenset({'*'})
SAFE_SPEC = re.compile(r'[\w./-]+')

_PATHS = importlib.util.spec_from_file_location('ci_paths', Path(__file__).with_name('ci_paths.py'))
paths = importlib.util.module_from_spec(_PATHS)
_PATHS.loader.exec_module(paths)


@dataclass
class Required:
    creator_hub: bool = False
    inspector: set = field(default_factory=set)
    offline: bool = False
    live: bool = False
    rows: list = field(default_factory=list)


def load_selection(path=SELECTION):
    return json.loads(Path(path).read_text())


def patterns(selection):
    """Every glob list in the selection file, named."""
    inspector = selection['inspector']
    return [('creator-hub', selection['creator-hub']), ('skip', selection['skip']),
            ('every-suite', selection['every-suite']), ('inspector.all', inspector['all']), ('creator-hub-live', selection['creator-hub-live']),
            ('creator-hub-offline', selection['creator-hub-offline'])]


def matches(path, globs):
    return bool(paths.matching_paths([path], globs))


def e2e_importers(selection=None):
    """Map each file of the inspector e2e tree to the specs that import it, directly or through others."""
    e2e = ROOT / (selection or load_selection())['inspector']['e2e']
    package = e2e.parents[1]
    files = [p for p in e2e.rglob('*.ts') if p.is_file()]
    imports = {}
    for file in files:
        found = set()
        for target in re.findall(r"from '(\.{1,2}/[^']+)'", file.read_text()):
            resolved = (file.parent / target).resolve()
            for candidate in (resolved.with_suffix('.ts'), resolved / 'index.ts'):
                if candidate in files:
                    found.add(candidate)
        imports[file] = found
    importers = {}
    for spec in (f for f in files if f.name.endswith('.spec.ts')):
        name = spec.relative_to(package).as_posix()
        seen, stack = set(), [spec]
        while stack:
            current = stack.pop()
            if current not in seen:
                seen.add(current)
                stack.extend(imports[current])
        for reached in seen:
            importers.setdefault(reached.relative_to(ROOT).as_posix(), set()).add(name)
    return importers


def _inspector(path, selection, importers):
    if path in importers:
        return set(importers[path]), 'e2e import'
    if path.startswith(selection['inspector']['e2e'] + '/'):
        return ALL, 'e2e file no spec imports'
    if matches(path, selection['inspector']['all']):
        return ALL, 'inspector bundle input'
    return set(), ''


def resolve(changed, selection, importers):
    """What the changed files require of each suite, with one summary row per file."""
    required = Required()
    for path in changed:
        if not matches(path, selection['creator-hub']):
            continue
        required.creator_hub = True
        if matches(path, selection['skip']):
            required.rows.append((path, 'no e2e'))
            continue
        outcomes = []
        if matches(path, selection['every-suite']):
            inspector, reason, offline, live = ALL, 'every suite', True, True
        else:
            inspector, reason = _inspector(path, selection, importers)
            live = matches(path, selection['creator-hub-live'])
            offline = live or reason == 'inspector bundle input' or matches(path, selection['creator-hub-offline'])
        live = live and selection['live']
        if inspector:
            outcomes.append(f"inspector {'all' if inspector == ALL else ', '.join(sorted(inspector))} ({reason})")
            required.inspector = ALL if ALL in (inspector, required.inspector) else required.inspector | inspector
        if offline:
            outcomes.append('creator-hub offline')
            required.offline = True
        if live:
            outcomes.append('creator-hub live')
            required.live = True
        required.rows.append((path, '; '.join(outcomes) or 'no e2e'))
    return required


def _suites(required):
    names = []
    if required.inspector:
        count = len(required.inspector)
        names.append('inspector' if required.inspector == ALL else f"inspector ({count} spec{'s' * (count > 1)})")
    names += ['Creator Hub offline'] * required.offline + ['Creator Hub live'] * required.live
    return ' + '.join(names)


def _spec_args(specs):
    if specs == ALL or not all(SAFE_SPEC.fullmatch(spec) for spec in specs):
        return ''
    return ' '.join(sorted(specs))


def _added_after(labelled_at, event_at):
    if not labelled_at or not event_at:
        return False
    moment = lambda value: datetime.fromisoformat(value.replace('Z', '+00:00'))
    return moment(labelled_at) > moment(event_at)


def _read(read_labels):
    try:
        return read_labels()
    except subprocess.CalledProcessError as error:
        print(f'::warning::Could not read the pull request labels ({error}), so it counts as unlabelled.')
        return [], None


def plan(event, action, changed, read_labels, selection, importers, event_at=None):
    """Outputs for the workflow: what to run and what the `Creator Hub e2e` status says.

    `read_labels()` returns the labels and when the e2e label was added; it is called only when
    the Creator Hub changed, and a failed read counts as no label. A push or a reopen at
    `event_at` takes off a label added before it.
    """
    label = selection['label']
    if event != 'pull_request':
        return {'creator-hub': 'true', 'required': 'true', 'run': 'true', 'inspector': 'true',
                'inspector-specs': '', 'creator-hub-offline': 'true',
                'creator-hub-live': 'true' if selection['live'] else 'false',
                'remove-label': 'false', 'state': 'pending', 'description': 'Running every suite', 'rows': []}
    required = resolve(changed, selection, importers)
    labels, labelled_at = _read(read_labels) if required.creator_hub else ([], None)
    stale = label in labels and action in ('synchronize', 'reopened') and not _added_after(labelled_at, event_at)
    labelled = label in labels and not stale
    needed = bool(required.inspector or required.offline or required.live)
    run = needed and labelled
    if not needed:
        description = 'Not required for these changes'
    elif run:
        description = f'Running {_suites(required)}'
    else:
        description = f'Required: add label {label} to run {_suites(required)}'
    flag = lambda value: 'true' if value else 'false'
    return {
        'creator-hub': flag(required.creator_hub), 'required': flag(needed), 'run': flag(run),
        'inspector': flag(run and required.inspector),
        'inspector-specs': _spec_args(required.inspector),
        'creator-hub-offline': flag(run and required.offline), 'creator-hub-live': flag(run and required.live),
        'remove-label': flag(stale),
        'state': 'pending' if needed else 'success', 'description': description[:STATUS_LIMIT],
        'rows': required.rows,
    }


def _changed(base, head):
    out = subprocess.check_output(['git', 'diff', '--name-only', '--no-renames', '-z', f'{base}...{head}'],
                                  cwd=ROOT, text=True)
    return [path for path in out.split('\0') if path]


def _labels(repo, number):
    out = subprocess.check_output(['gh', 'api', '--paginate', f'repos/{repo}/issues/{number}/labels', '--jq',
                                   '.[].name'], text=True)
    return out.splitlines()


def _labelled_at(repo, number, label):
    out = subprocess.check_output(['gh', 'api', '--paginate', f'repos/{repo}/issues/{number}/events', '--jq',
                                   f'.[] | select(.event == "labeled" and .label.name == "{label}") | .created_at'],
                                  text=True)
    return max(out.split(), default=None)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('command', choices=['plan'])
    args = parser.parse_args()
    env = os.environ
    event = env['GITHUB_EVENT_NAME']
    pull_request = event == 'pull_request'
    selection = load_selection()
    def read_labels():
        labels = _labels(env['GITHUB_REPOSITORY'], env['PR'])
        label = selection['label']
        return labels, _labelled_at(env['GITHUB_REPOSITORY'], env['PR'], label) if label in labels else None

    out = plan(event, env.get('ACTION', ''), _changed(env['BASE'], env['HEAD']) if pull_request else [],
               read_labels, selection, e2e_importers(selection), event_at=env.get('EVENT_AT'))
    rows = out.pop('rows')
    with open(env['GITHUB_OUTPUT'], 'a') as output:
        output.writelines(f'{key}={value}\n' for key, value in out.items())
    if pull_request and env.get('GITHUB_STEP_SUMMARY'):
        with open(env['GITHUB_STEP_SUMMARY'], 'a') as summary:
            summary.write(f"### Creator Hub e2e\n\n{out['description']}\n\n")
            if rows:
                summary.write('| changed file | requires |\n|---|---|\n')
                summary.writelines(f'| `{path}` | {outcome} |\n' for path, outcome in rows)
    print(out['description'])


if __name__ == '__main__':
    main()
