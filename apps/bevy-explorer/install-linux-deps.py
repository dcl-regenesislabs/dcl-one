#!/usr/bin/env python3
"""Install CI packages from Ubuntu's archive without the slow Azure mirror."""
import argparse
import os
from pathlib import Path
import re
import signal
import socket
import subprocess
import sys
from threading import Timer
import time

FALLBACK_MIRROR = 'https://mirrors.edge.kernel.org/ubuntu/'
APT_TRANSFER_TIMEOUT = 10 * 60
UBUNTU_MIRROR = re.compile(
    r'https?://(?:archive\.ubuntu\.com|security\.ubuntu\.com|'
    r'[a-z0-9-]+\.ec2\.archive\.ubuntu\.com|mirrors\.edge\.kernel\.org)/ubuntu/')
# Mirror sync errors such as unexpected sizes, hash mismatches and 404s remain fatal.
TRANSFER_ERROR = re.compile(
    r'(?:Could not (?:connect|handshake|resolve|wait for server fd)\b'
    r'|Connection (?:failed|timed out|reset)\b|Error reading from server\b'
    r'|Cannot initiate the connection\b|Unable to connect to\b|Network is unreachable\b'
    r'|(?:Temporary failure|System error|Something wicked happened) resolving\b'
    r'|(?:Operation |Read )?timed out\b|Timeout\b|(?:408|429|5[0-9]{2})(?:\s|$))', re.IGNORECASE)
APT_FETCH_SUMMARIES = {
    'E: Some index files failed to download. They have been ignored, or old ones used instead.',
    'E: Some files failed to download',
}


def resolves(host):
    try:
        socket.getaddrinfo(host, 443)
    except OSError:
        return False
    return True


def prefer_fallback(mirrors):
    if not mirrors.is_file():
        return False
    listed = mirrors.read_text()
    preferred = f'{FALLBACK_MIRROR}\tpriority:0\n'
    if listed.startswith(preferred):
        return False
    retained = [line for line in listed.splitlines(keepends=True)
                if line.split()[:1] != [FALLBACK_MIRROR]]
    mirrors.write_text(preferred + ''.join(retained))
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
    if mirrors.is_file() and not resolves('archive.ubuntu.com') and prefer_fallback(mirrors):
        print('archive.ubuntu.com does not resolve; trying mirrors.edge.kernel.org first', flush=True)


def ubuntu_transfer_failed(line, mirrors):
    prefix = 'E: Failed to fetch '
    if not line.startswith(prefix):
        return False
    parts = line.removeprefix(prefix).split(maxsplit=1)
    if len(parts) != 2:
        return False
    url, reason = parts
    return ((url.startswith(f'mirror+file:{mirrors}/') or UBUNTU_MIRROR.match(url) is not None)
            and TRANSFER_ERROR.match(reason) is not None
            and 'certificate verification' not in reason.lower())


class RetryableAptError(subprocess.CalledProcessError):
    """The transfer can be attempted again with a fresh APT process."""


def run_transfer(command, env, mirrors, timeout=APT_TRANSFER_TIMEOUT):
    with subprocess.Popen(command, env=env, stderr=subprocess.PIPE, text=True,
                          errors='replace', start_new_session=True) as apt:
        expired = False

        def stop_transfer():
            nonlocal expired
            try:
                os.killpg(apt.pid, signal.SIGKILL)
            except ProcessLookupError:
                return
            expired = True

        timer = Timer(timeout, stop_transfer)
        timer.start()

        transfer_error = False
        other_error = False
        try:
            for line in apt.stderr:
                print(line, end='', file=sys.stderr, flush=True)
                if line.startswith('E:'):
                    if ubuntu_transfer_failed(line, mirrors):
                        transfer_error = True
                    elif line.rstrip() not in APT_FETCH_SUMMARIES:
                        other_error = True
            returncode = apt.wait()
        except BaseException:
            # APT's separate session may still have running helpers on interruption.
            stop_transfer()
            raise
        finally:
            timer.cancel()
            timer.join()

        if expired:
            message = (f'APT transfer exceeded {timeout}s' if returncode else
                       f'Cleaned up the APT transfer process group at the {timeout}s deadline')
            print(message, file=sys.stderr, flush=True)
        if returncode:
            if not other_error and (transfer_error or expired):
                raise RetryableAptError(returncode, command)
            raise subprocess.CalledProcessError(returncode, command)


def install(packages, apt_root=Path('/etc/apt')):
    configure(apt_root)
    # The runner is disposable: needrestart's scan and service restarts after the install only use time.
    env = {**os.environ, 'LC_ALL': 'C', 'DEBIAN_FRONTEND': 'noninteractive', 'NEEDRESTART_SUSPEND': '1'}
    started = time.monotonic()
    mirrors = apt_root / 'apt-mirrors.txt'
    update = ['apt-get', '-o', 'APT::Update::Error-Mode=any', 'update']
    get_packages = ['apt-get', 'install', '--yes', '--no-install-recommends']
    download = [*get_packages, '--download-only', *packages]

    try:
        run_transfer(update, env, mirrors)
        run_transfer(download, env, mirrors)
    except RetryableAptError:
        if prefer_fallback(mirrors):
            print(f'Preferring {FALLBACK_MIRROR} in {mirrors.name}', flush=True)
        print('APT transfer failed; retrying the signed index update and package download', flush=True)
        run_transfer(update, env, mirrors)
        run_transfer(download, env, mirrors)

    subprocess.run([*get_packages, '--no-download', *packages], env=env, check=True)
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
