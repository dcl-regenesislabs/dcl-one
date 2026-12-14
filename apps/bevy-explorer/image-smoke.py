#!/usr/bin/env python3
"""Exercise the exact local Bevy image without host ports or external networking."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import time
import uuid


def docker(*args, check=True):
    return subprocess.run(['docker', *args], check=check, text=True, capture_output=True, timeout=120)


def run_headless_container(name, log, *args):
    try:
        result = docker('run', '--name', name, *args, check=False)
    except subprocess.TimeoutExpired:
        result = docker('logs', name, check=False)
        log.write(result.stdout + result.stderr)
        raise
    log.write(result.stdout + result.stderr)
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('product', choices=('web', 'headless'))
    parser.add_argument('--revision', required=True)
    parser.add_argument('--arch', required=True, choices=('amd64', 'arm64'))
    args = parser.parse_args()
    image = f'bevy-explorer-{args.product}:ci'
    info = json.loads(docker('image', 'inspect', image).stdout)[0]
    assert info['Architecture'] == args.arch and info['Os'] == 'linux'
    assert info['Config']['Labels']['org.opencontainers.image.revision'] == args.revision
    assert info['Config']['User'] in ('101:101', '1000:1000')
    name = 'bevy-image-smoke-' + uuid.uuid4().hex[:12]
    logs = Path(__file__).parent / 'dist' / f'image-smoke-{args.product}.log'
    logs.parent.mkdir(parents=True, exist_ok=True)
    hardened = ['--network', 'none', '--read-only', '--cap-drop', 'ALL',
                '--security-opt', 'no-new-privileges', '--tmpfs', '/tmp:rw,nosuid,nodev,noexec,size=512m']
    container_names = [name]
    try:
        if args.product == 'headless':
            data = ['--tmpfs', '/data:rw,nosuid,nodev,noexec,size=1g,uid=1000,gid=1000']
            self_test_name = f'{name}-selftest'
            container_names.append(self_test_name)
            with logs.open('w', encoding='utf-8') as log:
                # The init process lets the scene host check the policy as a child.
                test = run_headless_container(
                    self_test_name, log, '--rm', '--init', *hardened, *data,
                    '--entrypoint', '/usr/local/bin/dcl_deno_ipc', image, '--sandbox-self-test', '--require',
                )
                assert test.returncode == 0, test.stdout + test.stderr
                sandbox = json.loads(test.stdout)
                assert sandbox['holds'] is True and sandbox['ubuntuCaBundleReadable'] is True, test.stdout
                status = sandbox['status']
                assert status['seccomp'] is True and status['noNewPrivs'] is True, test.stdout
                assert status['landlock'] in ('fullyEnforced', 'partiallyEnforced'), test.stdout
                log.write('\n')
                # The engine exits 78 if its scene host cannot sandbox itself.
                result = run_headless_container(
                    name, log, *hardened, *data, image, '--realm', 'http://127.0.0.1:1', '--preview',
                    '--server-mode', '--scene-host-sandbox', 'require', '--timeout', '20',
                )
            output = result.stdout + result.stderr
            if result.returncode:
                raise AssertionError(f'Headless exited with {result.returncode}:\n{output[-4000:]}')
            assert '[headless]' in output and 'panicked at' not in output, output[-4000:]
        else:
            docker('run', '-d', '--name', name, *hardened, image)
            for _ in range(30):
                ready = docker('exec', name, 'wget', '-q', '-O', '-', 'http://127.0.0.1:8080/healthz', check=False)
                if ready.returncode == 0:
                    break
                time.sleep(1)
            else:
                raise AssertionError('Web image never became ready')
            headers = {}
            for path in ('/', '/app.html', '/engine/headless.html', '/service_worker.js'):
                response = docker('exec', name, 'wget', '-S', '-O', '/dev/null', f'http://127.0.0.1:8080{path}')
                headers[path] = response.stderr.lower()
            assert 'cross-origin-opener-policy:' not in headers['/']
            assert 'document-isolation-policy: isolate-and-credentialless' in headers['/app.html']
            assert 'document-isolation-policy: isolate-and-credentialless' in headers['/engine/headless.html']
            assert 'cross-origin-embedder-policy: credentialless' in headers['/service_worker.js']
            for path in ('engine/pkg/webgpu_build_bg.wasm', 'engine/pkg-scene/dcl_scene_wasm_bg.wasm'):
                docker('exec', name, 'wget', '-q', '-O', '/tmp/smoke.wasm', f'http://127.0.0.1:8080/{path}')
                actual = docker('exec', name, 'sha256sum', '/tmp/smoke.wasm').stdout.split()[0]
                expected = hashlib.sha256((Path(__file__).parent / 'dist/web' / path).read_bytes()).hexdigest()
                assert actual == expected, f'WASM bytes differ: {path}'
            logs.write_text(docker('logs', name).stdout + '\n' + json.dumps(headers, indent=2))
        sandboxed = ', scene host sandboxed' if args.product == 'headless' else ''
        print(f'Image smoke passed: bevy-explorer-{args.product}, linux/{args.arch}, non-root, read-only, '
              f'network isolated{sandboxed}')
    finally:
        if not logs.exists():
            result = docker('logs', name, check=False)
            logs.write_text(result.stdout + result.stderr)
        docker('rm', '-f', *container_names, check=False)


if __name__ == '__main__':
    main()
