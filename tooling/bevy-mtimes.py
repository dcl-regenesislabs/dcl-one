#!/usr/bin/env python3
"""Keep unchanged engine, in-tree crate and protocol inputs fresh across CI checkouts.

Cargo decides whether a path dependency is fresh by file times, and a fresh checkout gives
every file the current time, so path dependencies in a CI cache would be rebuilt by every job
of every run, changed or not. Crates from git or crates.io are judged by version instead: Bevy
and the forked crates are git dependencies; the one path copy is the Bevy tree that the Bevy crate
tests build and that `common`'s tests read.

  record <target-dir>   after the build: each build input's git blob id and mtime, each
                        directory's mtime with the id of the input names it holds, and the time
                        of the record itself, which no output of the build is newer than, into
                        every profile's .fingerprint directory, so the manifest travels in the
                        same cache archive as the artifacts it vouches for
  restore <target-dir>...
                        after the checkout and the cache restores, before Cargo runs: each file
                        whose blob id still matches gets its recorded mtime back, and so does each
                        directory that holds the same input names; a changed or new file keeps
                        the checkout's time, so Cargo rebuilds what depends on it. A job that
                        builds several targets names them all in one restore. A file or directory
                        then takes the newest time of the manifests that record it unchanged, when
                        that time is later than the record of every manifest that does not: a
                        target built from other bytes sees it newer than its build, and no target
                        sees it older than the time it recorded itself, which is later than any
                        unit it built from earlier bytes. Otherwise it keeps the checkout's time.
                        A restore per target would let an older manifest that matches the
                        checkout give a file a time older than the build of another target that
                        compiled different bytes, and that target would keep its stale output.

A tracked file's blob id comes from the index. The Bevy tree that `tooling/patched-sources.py` writes for
the Bevy crate tests and `common`'s tests is not tracked, so its blob ids are those of the bytes on disk, stamp included.

To Cargo this is a checkout that never moved. Times are kept to the nanosecond: for a package
whose build script names no input, Cargo stores the time of the newest file as it reads it, so a
rounded time is a change, and it makes many files equally new, where the one Cargo names
depends on the order of a directory listing. A build script that names a directory makes Cargo
read the time of every directory below it, and a checkout writes those too. In CI the tree is
only ever written at checkout, before any build. Without a manifest (a cold cache) restore
changes nothing; a target that holds a build but no manifest disagrees with every other.

The script is for CI checkouts. A tracked file's id is the one of the index, so a local edit that
is not staged would get the recorded time back. A tracked link is no input: its id is the text of
the link and its time would be the one of the file it names. A path of the index that is not on
disk is left out.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[1]
TREE = 'rendering/bevy-explorer/bevy'
TREES = (TREE, 'rendering/bevy-explorer/vendor', 'library/vendor/rusty_enet', 'library/vendor/basisu', 'library/dcl-satellite-tiles',
         'rendering/bevy-explorer/source', 'library/protocol/proto',
         'rendering/bevy-explorer/scene-runtime/scene_rewrite', 'rendering/avatar-preview',
         'library/explorer-core/features/shop/commerceWire.json',
         'library/explorer-core/lib/trustedRealmCases.json')
# A hashless file in .fingerprint: tooling/bevy-target-cache.py removes only units' hashed entries, so the manifest stays cached.
MANIFEST = 'bevy-mtimes.json'


def blobs(root):
    """{path: id} for every input under TREES: a file's blob id from the index, or from the bytes of the tree git does
    not track."""
    out = subprocess.check_output(['git', 'ls-files', '--stage', '-z', '--', *TREES], cwd=root)
    result = {}
    for record in filter(None, out.split(b'\0')):
        meta, path = record.split(b'\t', 1)
        mode, blob = meta.split()[:2]
        if mode != b'120000':
            result[path.decode('utf-8')] = blob.decode('ascii')
    result.update(hashed(root, TREE))
    return result


def directories(paths):
    """{directory/: id of the input names it holds} for every directory of TREES above an input in `paths`."""
    names = {}
    for path in paths:
        parts = path.rstrip('/').split('/')
        for depth in range(1, len(parts)):
            names.setdefault('/'.join(parts[:depth]) + '/', set()).add(parts[depth])
    return {directory: hashlib.sha1('\0'.join(sorted(held)).encode('utf-8')).hexdigest()
            for directory, held in names.items()
            if any(directory.startswith(tree + '/') for tree in TREES)}


def hashed(root, tree):
    """{path: blob id} of the bytes of every file under an untracked tree; no filter, so no line-ending conversion."""
    paths = sorted(Path(directory, name).relative_to(root).as_posix()
                   for directory, _dirs, names in os.walk(Path(root) / tree) for name in names)
    # git reads one path per line and unquotes a line that starts with a quote.
    paths = [path for path in paths if '\n' not in path and not path.startswith('"') and not (Path(root) / path).is_symlink()]
    if not paths:
        return {}
    out = subprocess.check_output(['git', 'hash-object', '--no-filters', '--stdin-paths'], cwd=root,
                                  input=''.join(path + '\n' for path in paths).encode('utf-8'))
    return dict(zip(paths, out.decode('ascii').split(), strict=True))


def fingerprint_dirs(target):
    """The .fingerprint directory of every profile: target/<profile> and target/<triple>/<profile>."""
    target = Path(target)
    if not target.is_dir():
        return []
    return sorted(p for p in [*target.glob('*/.fingerprint'), *target.glob('*/*/.fingerprint')] if p.is_dir())


def record(root, target):
    """Write the manifest into every profile; returns how many profiles got it."""
    inputs = blobs(root)
    files, folders = ({path: [name, (Path(root) / path).stat().st_mtime_ns] for path, name in group.items()
                       if (Path(root) / path).exists()}
                      for group in (inputs, directories(inputs)))
    text = json.dumps({'trees': TREES, 'files': files, 'directories': folders, 'recorded': time.time_ns()}, sort_keys=True)
    profiles = fingerprint_dirs(target)
    for profile in profiles:
        (profile / MANIFEST).write_text(text)
    return len(profiles)


def restore(root, *targets):
    """Give unchanged files, and directories that hold the same names, their recorded mtime; returns the files
    (restored, left with the checkout's time)."""
    manifests = []
    for target in targets:
        profiles = fingerprint_dirs(target)
        found = [d / MANIFEST for d in profiles if (d / MANIFEST).is_file()]
        if found:
            manifests.append(json.loads(found[0].read_text()))
        elif profiles:
            # A build of unknown inputs: it disagrees on every path, and no record is later than it.
            manifests.append({})

    def agreed(group, path, name):
        """The newest time of the manifests that record `path` as `name`, when it is later than the record of every
        manifest that does not; otherwise None. A manifest from before records were timed never yields to one."""
        matching, other = [], []
        for manifest in manifests:
            entry = manifest.get(group, {}).get(path)
            if entry and entry[0] == name:
                matching.append(entry[1])
            else:
                other.append(manifest.get('recorded', float('inf')))
        # Newest, not oldest: an older time another target recorded for these bytes can predate a unit this target
        # built from earlier bytes and kept, which would then look fresh.
        if not matching:
            return None
        mtime = max(matching)
        return mtime if all(mtime > recorded for recorded in other) else None

    inputs = blobs(root)
    restored = left = 0
    for path, blob in inputs.items():
        mtime = agreed('files', path, blob)
        if mtime is not None and (Path(root) / path).exists():
            os.utime(Path(root) / path, ns=(mtime, mtime))
            restored += 1
        else:
            left += 1
    # A manifest from before directories were recorded has none: they keep the checkout's time.
    for path, names in directories(inputs).items():
        mtime = agreed('directories', path, names)
        if mtime is not None and (Path(root) / path).is_dir():
            os.utime(Path(root) / path, ns=(mtime, mtime))
    return restored, left


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('command', choices=('record', 'restore'))
    parser.add_argument('targets', nargs='+', metavar='target',
                        help="a Cargo target directory; restore takes every target the job builds")
    args = parser.parse_args()
    if args.command == 'record':
        if len(args.targets) != 1:
            parser.error('record takes one target')
        print(f'{", ".join(TREES)}: mtimes recorded in {record(ROOT, args.targets[0])} profile(s) of {args.targets[0]}')
    else:
        restored, left = restore(ROOT, *args.targets)
        print(f'{", ".join(TREES)}: {restored} unchanged input(s) and the directories with the same names keep their cached mtime; {left} changed or unrecorded')
    return 0


if __name__ == '__main__':
    sys.exit(main())
