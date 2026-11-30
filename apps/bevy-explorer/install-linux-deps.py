#!/usr/bin/env python3
"""Install CI packages from Ubuntu's archive without the slow Azure mirror."""
import argparse
import os
from pathlib import Path
import re
import socket
import subprocess
import sys
import time

FALLBACK_MIRROR = 'https://mirrors.edge.kernel.org/ubuntu/\tpriority:0\n'


def resolves(host):
    try:
        socket.getaddrinfo(host, 443)
    except OSError:
        return False
    return True


def prefer_fallback_mirror(mirrors):
    listed = mirrors.read_text()
    if FALLBACK_MIRROR in listed:
        return False
    mirrors.write_text(FALLBACK_MIRROR + listed)
    return True


def configure(apt_root):
    # Hosted runners point both source formats at mirror+file:.../apt-mirrors.txt.
    # Replace the Azure entry there as well as direct URLs in older images.
    # Keep suites, components, signing keys, security and third-party sources.
    sources = [apt_root / 'apt-mirrors.txt', apt_root / 'sources.list',
               *sorted((apt_root / 'sources.list.d').glob('*.list')),
               *sorted((apt_root / 'sources.list.d').glob('*.sources'))]
    for path in sources:
        if not path.is_file():
            continue
        original = path.read_text()
        updated = re.sub(r'https?://azure\.archive\.ubuntu\.com/ubuntu(?=[/\s]|$)',
                         'https://archive.ubuntu.com/ubuntu', original)
        if updated != original:
            path.write_text(updated)
            print(f'Using the Ubuntu archive in {path.name}', flush=True)
    mirrors = apt_root / 'apt-mirrors.txt'
    if mirrors.is_file() and not resolves('archive.ubuntu.com') and prefer_fallback_mirror(mirrors):
        print('archive.ubuntu.com does not resolve; trying mirrors.edge.kernel.org first', flush=True)
    config = apt_root / 'apt.conf.d/80-bevy-ci-network'
    config.write_text('Acquire::Retries "3";\n'
                      'Acquire::http::Timeout "30";\n'
                      'Acquire::https::Timeout "30";\n')


def archive_connection_failure(stderr, mirrors):
    if not mirrors.is_file() or 'https://archive.ubuntu.com/ubuntu' not in mirrors.read_text():
        return False
    errors = [line for line in stderr.splitlines() if line.startswith('E:')]
    summary = 'E: Some index files failed to download. They have been ignored, or old ones used instead.'
    failures = [line for line in errors if line != summary]
    connection_error = re.compile(
        rf'E: Failed to fetch mirror\+file:{re.escape(str(mirrors))}/dists/\S+\s+'
        r'(?:Could not wait for server fd|Could not connect to|Connection timed out)\b.*'
    )
    return bool(failures) and all(connection_error.fullmatch(line) for line in failures)


def update_indexes(env):
    try:
        result = subprocess.run(['apt-get', '-o', 'APT::Update::Error-Mode=any', 'update'],
                                env={**env, 'LC_ALL': 'C'}, check=True, stderr=subprocess.PIPE, text=True)
    except subprocess.CalledProcessError as error:
        print(error.stderr or '', end='', file=sys.stderr)
        raise
    print(result.stderr, end='', file=sys.stderr)


def install(packages, apt_root=Path('/etc/apt')):
    configure(apt_root)
    # The runner is disposable: needrestart's scan and service restarts after the install only use time.
    env = {**os.environ, 'DEBIAN_FRONTEND': 'noninteractive', 'NEEDRESTART_SUSPEND': '1'}
    started = time.monotonic()
    # Do not proceed with stale indexes when any repository update fails.
    try:
        update_indexes(env)
    except subprocess.CalledProcessError as error:
        mirrors = apt_root / 'apt-mirrors.txt'
        if not (archive_connection_failure(error.stderr or '', mirrors) and prefer_fallback_mirror(mirrors)):
            raise
        print('Ubuntu archive connection failed; retrying with mirrors.edge.kernel.org first', flush=True)
        update_indexes(env)
    subprocess.run(['apt-get', 'install', '--yes', '--no-install-recommends', *packages],
                   env=env, check=True)
    print(f'Linux dependency installation: {time.monotonic() - started:.1f}s', flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('packages', nargs='+')
    args = parser.parse_args()
    if os.geteuid() != 0:
        parser.error('Run with sudo on the disposable Ubuntu CI runner')
    install(args.packages)


if __name__ == '__main__':
    main()
