#!/usr/bin/env python3
"""Plan isolated image caches from exact Nix identities."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess


PACKAGES = {
    'catalyst': ('catalyst-deps', 'catalyst-vendor'),
    'sites': ('sites-deps', 'sites-runtime-deps', 'sites-toolchain'),
    # The node, the cast-bot it starts (CAST_BOT_BIN) and the message router, all in the APIs image.
    'apis': ('catalyst', 'cast-bot', 'message-router'),
    'sites-app': ('sites-app', 'sites-app-polygon-credits'),
    # The hosted component gallery Sites serves under /ui-gallery/, in its own entry: a change to
    # apps/sites or the gallery alone misses only its own entry. A change to library/ui's components,
    # foundations, apps/hud or library/explorer-core, tests included, is an input of both, so it misses both.
    'ui-gallery': ('ui-gallery',),
}
# Compiled runtime closures restore under exact identities only; a stale entry
# would not spare a single build step.
RUNTIME = ('apis', 'sites-app', 'ui-gallery')


def cache_plan(arch, event, ref, derivations, groups=tuple(PACKAGES)):
    if arch not in ('amd64', 'arm64'):
        raise ValueError('Unsupported image architecture')
    pr = re.fullmatch(r'refs/pull/([1-9][0-9]*)/merge', ref)
    pr_scope = event == 'pull_request' and pr is not None
    scope = f'pr-{pr[1]}' if pr_scope else 'main'
    save = (event == 'push' and ref == 'refs/heads/main') or pr_scope
    result = {'save': str(save).lower()}
    for group in groups:
        inputs = [(package, derivations[package]) for package in PACKAGES[group]]
        if any(not re.fullmatch(r'/nix/store/[a-z0-9]+-[^/\n]+\.drv', drv) for _, drv in inputs):
            raise ValueError('Invalid Nix derivation identity')
        digest = hashlib.sha256(json.dumps(inputs, separators=(',', ':')).encode()).hexdigest()
        suffix = f'{group}-{arch}-{digest}'
        result[f'{group}-key'] = f'images-v2-{scope}-{suffix}'
        result[f'{group}-main-key'] = f'images-v2-main-{suffix}'
        result[f'{group}-main-prefix'] = (
            f'images-v2-main-{group}-{arch}-' if pr_scope and group not in RUNTIME else '')
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('command', choices=('keys',))
    parser.add_argument('--arch', choices=('amd64', 'arm64'), required=True)
    # A workflow that reuses some groups' entries plans only those, and evaluates only their
    # packages: the profile-images image takes the APIs image's `catalyst` and nothing of Sites.
    parser.add_argument('--group', dest='groups', action='append', choices=tuple(PACKAGES),
                        help='plan only this group (repeatable); every group by default')
    args = parser.parse_args()
    groups = tuple(dict.fromkeys(args.groups)) if args.groups else tuple(PACKAGES)
    system = {'amd64': 'x86_64-linux', 'arm64': 'aarch64-linux'}[args.arch]
    # Evaluate the flake once, not once per package. These are fixed package
    # names; no event or branch text is interpolated into the Nix expression.
    fields = ' '.join(f'"{package}" = packages."{package}".drvPath;'
                      for group in groups for package in PACKAGES[group])
    derivations = json.loads(subprocess.check_output(
        ['nix', 'eval', '--json', f'.#packages.{system}', '--apply', f'packages: {{ {fields} }}'],
        text=True))
    plan = cache_plan(args.arch, os.environ['GITHUB_EVENT_NAME'], os.environ['GITHUB_REF'], derivations, groups)
    with Path(os.environ['GITHUB_OUTPUT']).open('a') as output:
        for key, value in plan.items():
            print(f'{key}={value}', file=output)
    print(json.dumps(plan, indent=2))


if __name__ == '__main__':
    main()
