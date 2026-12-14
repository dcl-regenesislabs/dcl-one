#!/usr/bin/env python3
"""Pin the launcher only after the platform archives agree on a version: the four required
ones, plus Linux ARM64 when it was built (it is not required until its lane has passed on main
once; without it, or when it could not be published, the launcher does not name it)."""
import argparse
import json
import re
from pathlib import Path
import tarfile

# Not required until its packaging lane has passed on main once.
OPTIONAL = ('linux-arm64',)


def pin_launcher(archives, launcher, revision, unpublished=()):
    if not re.fullmatch(r"[0-9a-f]{40}", revision):
        raise ValueError("Invalid source revision")
    package = json.loads(launcher.read_text())
    expected = {package['name'] + '-' + platform for platform in
                ('darwin-arm64', 'darwin-x64', 'linux-x64', 'win32-x64')}
    optional = {package['name'] + '-' + platform for platform in OPTIONAL}
    if set(package['optionalDependencies']) != expected | optional:
        raise ValueError('The launcher must declare exactly the five supported platforms')
    if not set(unpublished) <= optional:
        raise ValueError('Only an optional platform package may stay unpublished')
    versions = {}
    for path in sorted(archives.glob('*.tgz')):
        with tarfile.open(path, 'r:gz') as archive:
            members = [m for m in archive.getmembers() if m.name == 'package/package.json']
            if len(members) != 1 or not members[0].isfile() or members[0].size > 1024 * 1024:
                raise ValueError(f'Invalid package manifest: {path.name}')
            info = json.load(archive.extractfile(members[0]))
        name, version = info['name'], info['version']
        if name not in expected | optional or name in versions or not isinstance(version, str) or not version:
            raise ValueError(f'Unexpected or duplicate platform package: {name}')
        versions[name] = version
    if not expected <= set(versions) or len(set(versions.values())) != 1:
        raise ValueError('The four required platform packages must exist, all with the same version')
    version = next(iter(versions.values()))
    commit = re.search(r'\.commit-([0-9a-f]{7,40})$', version)
    if not commit or not revision.startswith(commit[1]):
        raise ValueError('Platform version does not identify the checked-out source revision')
    package['version'] = version
    package['commit'] = revision
    # a platform that was not built or not published is left out rather than pinned to a version
    # never published
    package['optionalDependencies'] = {name: version for name in package['optionalDependencies']
                                       if name in versions and name not in unpublished}
    launcher.write_text(json.dumps(package, indent=2) + '\n')
    return package['version']


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('archives', type=Path)
    parser.add_argument('launcher', type=Path)
    parser.add_argument('--revision', required=True)
    parser.add_argument('--unpublished', action='append', default=[], metavar='PACKAGE',
                        help='optional platform package that could not be published')
    args = parser.parse_args()
    version = pin_launcher(args.archives, args.launcher, args.revision, args.unpublished)
    print(f'Validated the platform packages at {version}')


if __name__ == '__main__':
    main()
