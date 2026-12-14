#!/usr/bin/env python3
"""Exercise the production images against an isolated, disposable PostgreSQL."""
import argparse
import hashlib
import json
import re
import secrets
import subprocess
import time
import urllib.parse
from pathlib import Path

POSTGRES = 'postgres:18.6-bookworm@sha256:afc7e2d441324c0388fa80c3d24f733b4194a4eb7f47dd8ee2b08eb1a24a647c'
ROOT = Path(__file__).resolve().parents[1]


def docker(*args, check=True):
    result = subprocess.run(['docker', *args], capture_output=True, text=True)
    if check and result.returncode:
        raise RuntimeError(f'Docker {args[0]} failed: {result.stderr or result.stdout}')
    return result


def wait_until(check, description, timeout=90):
    deadline = time.monotonic() + timeout
    delay = .1
    while True:
        if check():
            return
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            break
        time.sleep(min(delay, remaining))
        delay = min(delay * 2, 2)
    raise RuntimeError(f'Timed out: {description}')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--apis', default='foundation-apis:nix')
    parser.add_argument('--sites', default='foundation-sites:nix')
    parser.add_argument('--revision')
    parser.add_argument('--play', type=Path, default=ROOT / '.cache/play/current')
    args = parser.parse_args()
    for image in (args.apis, args.sites):
        config = json.loads(docker('image', 'inspect', image).stdout)[0]['Config']
        assert config['User'] == '1000:1000', 'Production images must run as the unprivileged user'
        if args.revision:
            assert config['Labels']['org.opencontainers.image.revision'] == args.revision
            assert f'COMMIT_HASH={args.revision}' in config['Env'], 'Images must report their build revision'
    # The Cast presenter's process (CAST_BOT_BIN) loads in the APIs image: on an empty stdin it exits 0.
    apis_env = dict(item.split('=', 1) for item in
                    json.loads(docker('image', 'inspect', args.apis).stdout)[0]['Config']['Env'])
    assert 'CAST_BOT_BIN' in apis_env, 'The APIs image must name its cast-bot'
    docker('run', '--rm', '--read-only', '--network', 'none', '--entrypoint', apis_env['CAST_BOT_BIN'], args.apis)
    # The message router, run as its own container from the APIs image, loads: its help exits 0.
    docker('run', '--rm', '--read-only', '--network', 'none', '--entrypoint', '/bin/catalyst-message-router',
           args.apis, '--help')

    name = 'foundation-image-smoke-' + secrets.token_hex(5)
    db, api, sites = (name + suffix for suffix in ('-db', '-api', '-sites'))
    volumes = [name + suffix for suffix in ('-pgdata', '-content', '-webdata')]
    password = secrets.token_hex(24)
    database = f'postgresql://foundation:{password}@db:5432/catalyst'
    logs = ROOT / '.cache/image-smoke'
    logs.mkdir(parents=True, exist_ok=True)
    docker('pull', POSTGRES)
    try:
        # No upstream data or network access is available to these services.
        docker('network', 'create', '--internal', name)
        for volume in volumes:
            docker('volume', 'create', volume)
        docker('run', '-d', '--name', db, '--network', name, '--network-alias', 'db',
               '-e', 'POSTGRES_USER=foundation', '-e', f'POSTGRES_PASSWORD={password}',
               '-e', 'POSTGRES_DB=catalyst', '-e', 'POSTGRES_INITDB_ARGS=--locale=en_US.utf8',
               '-v', f'{volumes[0]}:/var/lib/postgresql', POSTGRES)
        def sql(query):
            return docker('exec', db, 'psql', '-U', 'foundation', '-d', 'catalyst',
                          '-AtX', '-v', 'ON_ERROR_STOP=1', '-c', query)
        wait_until(lambda: docker('exec', db, 'pg_isready', '-U', 'foundation', '-d', 'catalyst',
                                 '-h', '127.0.0.1', check=False).returncode == 0, 'PostgreSQL')
        isolated = ['--network', name, '--read-only', '--tmpfs', '/tmp:rw,size=64m',
                    '--cap-drop', 'ALL', '--security-opt', 'no-new-privileges']
        schema = ['run', '--rm', *isolated, '-e', f'DATABASE_URL={database}', args.apis, 'schema']
        docker(*schema, 'apply')
        sql("CREATE TABLE public.image_smoke(value text); INSERT INTO public.image_smoke VALUES ('preserved')")
        assert docker(*schema, 'apply', check=False).returncode != 0, 'A second bootstrap must be refused'
        docker(*schema, 'migrate')
        env = {
            'DATABASE_URL': database, 'NODE_POSTURE': 'journey', 'SERVE_UNSYNCED': 'true',
            'SERVE_STANDALONE': 'true',
            'LIVEKIT_ALLOW_DEV_CREDS': 'true', 'LIVEKIT_HOST': '127.0.0.1:7880',
            'ENCRYPTION_KEY': secrets.token_hex(32), 'SCENE_HOST_ENABLED': 'false',
            'PG_POOL_SIZE': '8', 'PUBLIC_URL': 'http://localhost:5212',
        }
        api_env = [item for key, value in env.items() for item in ('-e', f'{key}={value}')]
        docker('run', '-d', '--name', api, '--network-alias', 'api', *isolated,
               '-v', f'{volumes[1]}:/data', *api_env, args.apis)
        docker('run', '-d', '--name', sites, '--network-alias', 'sites', *isolated,
               '-v', f'{volumes[2]}:/data', '-e', 'CATALYST_URL=http://api:5210',
               '-e', f'CATALYST_DATABASE_URL={database}', '-e', f'SESSION_SECRET={secrets.token_hex(32)}',
               args.sites)
        # Internal networks need no host port forwarding. Use the shipped Node
        # runtime as the HTTP client, exercising DNS and container listeners.
        def get(url, body=False):
            result = docker('exec', sites, 'node', '-e', '''
                fetch(process.argv[1], {signal: AbortSignal.timeout(30000)}).then(async r => {
                    if (!r.ok) process.exit(1);
                    const data = Buffer.from(await r.arrayBuffer());
                    console.log(JSON.stringify({bytes: data.length, cacheControl: r.headers.get('cache-control'), etag: r.headers.get('etag'), lastModified: r.headers.get('last-modified'),
                        sha256: require('crypto').createHash('sha256').update(data).digest('hex'),
                        body: process.argv[2] === 'json' ? JSON.parse(data.toString())
                            : process.argv[2] === 'text' ? data.toString() : null}));
                }).catch(() => process.exit(1));
            ''', url, 'text' if body == 'text' else 'json' if body else '', check=False)
            return json.loads(result.stdout) if result.returncode == 0 else None
        api_url, sites_url = 'http://api:5210', 'http://sites:5212'
        wait_until(lambda: get(api_url + '/health'), 'API HTTP readiness')
        wait_until(lambda: get(sites_url + '/'), 'Sites HTTP readiness')
        # The API and Sites ship one canonical error document. Use HTTP directly
        # so the test can send the navigation metadata a browser gives nginx.
        page = get(sites_url + '/errors/404.html')
        assert page and page['bytes'] > 0, 'Sites must ship its generated error page'
        delivered = docker('exec', sites, 'node', '-e', """
            const {createHash} = require('node:crypto');
            require('node:http').get(process.argv[1], {signal: AbortSignal.timeout(30000), headers: {
                'X-Dcl-Site-Error-Document': '1', 'Sec-Fetch-Mode': 'navigate', 'Sec-Fetch-Dest': 'document'
            }}, r => {
                const hash = createHash('sha256');
                r.on('data', data => hash.update(data));
                r.on('end', () => console.log(JSON.stringify({status: r.statusCode, headers: r.headers,
                    sha256: hash.digest('hex')})));
            });
        """, api_url + '/image-smoke-missing-page')
        document = json.loads(delivered.stdout)
        assert document['status'] == 404, 'The error document must retain HTTP 404'
        assert document['headers'].get('content-type', '').split(';')[0] == 'text/html', 'Expected an HTML error document'
        assert 'x-accel-redirect' not in document['headers'], 'An error document must be an ordinary HTTP response'
        assert document['sha256'] == page['sha256'], 'APIs and Sites must ship identical error documents'
        assert get(api_url + '/places/api/places?limit=1'), 'Places must read the database'
        if args.revision:
            status = get(api_url + '/content/status', body=True)
            assert status and status['body']['commitHash'] == args.revision, 'APIs must report the build revision'
            page = get(sites_url + '/', body='text')
            assert page and f'"commitHash":"{args.revision}"' in page['body'], 'Sites must hand the page its build revision'
        assert get(sites_url + '/docs/index.md'), 'Docs Markdown must ship in the image'
        media = json.loads((ROOT / 'apps/sites/content/docs/_media.json').read_text())
        path, entry = next(iter(media.items()))
        body = get(sites_url + urllib.parse.quote(path, safe='/'))
        assert body and body['bytes'] == entry['bytes'], 'Docs media must contain its bytes, not Git LFS pointers'
        manifest = (args.play / 'sites-play.json').read_bytes()
        delivered = get(sites_url + '/play/sites-play.json')
        assert delivered and delivered['sha256'] == hashlib.sha256(manifest).hexdigest(), 'Wrong Explorer build manifest'
        play = json.loads(manifest)
        # Compare actual HTTP bytes to the verified producer, including both WASM
        # modules and the worker/bridge that must share their protocol.
        for path in ('engine/pkg/webgpu_build_bg.wasm', 'engine/pkg/webgpu_build.js',
                     'engine/pkg-scene/dcl_scene_wasm_bg.wasm', 'bridge-scene/static/BevyExplorerUI/about',
                     'service_worker.js', 'preview_realm.js'):
            delivered = get(sites_url + '/play/' + path)
            assert delivered and delivered['sha256'] == play['files'][path], f'Sites serves different Explorer bytes: {path}'
            # Revalidated files of a fixed length (the JS glue) change between builds: the validator
            # names the bytes, never the size and the image's one modification time.
            assert delivered['etag'] == f'W/"{play["files"][path][:32]}"', f"Sites must validate {path} by its bytes: {delivered['etag']}"
            # The image's one modification time is a validator too, for a cache that revalidates by date.
            assert delivered['lastModified'] is None, f"Sites must send {path} without a date: {delivered['lastModified']}"
        print(f"Sites serves verified Bevy producer {play['build_revision']}")
        # The avatar preview from the same build: its page revalidates, the files it loads are
        # content-hashed and immutable (the Sites server's /assets/).
        page = get(sites_url + '/avatar-preview/', body='text')
        assert page and page['sha256'] == play['files']['avatar-preview/index.html'], 'Sites serves a different avatar preview page'
        assert 'max-age=0' in (page['cacheControl'] or ''), f"The avatar preview page must revalidate: {page['cacheControl']}"
        module = next(name for name in play['files']
                      if re.fullmatch(r'avatar-preview/assets/pkg\.[0-9a-f]{16}/dcl_avatar_preview_bg\.wasm', name))
        script = re.search(r"\.\./assets/avatar-preview/(preview\.[0-9a-f]{16}\.js)", page['body'])
        assert script and 'avatar-preview/assets/' + script[1] in play['files'], 'The avatar preview page must load its own build'
        delivered = get(sites_url + '/assets/avatar-preview/' + module.removeprefix('avatar-preview/assets/'))
        assert delivered and delivered['sha256'] == play['files'][module], f'Sites serves different avatar preview bytes: {module}'
        assert 'immutable' in (delivered['cacheControl'] or ''), f"Avatar preview modules must be immutable: {delivered['cacheControl']}"
        # The component gallery (infra/packages/ui-gallery.nix): static files ahead of the Sites routes.
        gallery = get(sites_url + '/ui-gallery/', body='text')
        assert gallery and 'name="robots" content="noindex"' in gallery['body'], 'Sites must serve the UI gallery at /ui-gallery/'
        script = re.search(r'src="\./(assets/[^"]+\.js)"', gallery['body'])
        assert script and get(sites_url + '/ui-gallery/' + script[1]), 'UI gallery assets must resolve under /ui-gallery/'
        assert get(sites_url + '/ui-gallery/hud.html'), 'The UI gallery must ship its HUD canvas'
        realm = get(sites_url + '/play/bridge/about', body=True)
        assert realm, 'Sites must expose the bundled bridge realm'
        urn = realm['body']['configurations']['scenesUrn'][0]
        entity, base = urn.removeprefix('urn:decentraland:entity:').split('?=&baseUrl=', 1)
        assert base == sites_url + '/play/bridge-scene/static/', 'Bridge content must resolve under this Sites origin'
        delivered = get(base + entity)
        assert delivered and delivered['sha256'] == play['files']['bridge-scene/static/' + entity], 'Bridge entity is not the compiled bundle'
        # The engine's default portable on /play (MOVEMENT_SCENE,
        # apps/bevy-explorer/src/play/lib/engineLaunch.ts):
        # the realm as built, whose relative content url resolves beside it under /play/.
        movement = 'movement-scene/static/'
        realm = get(sites_url + '/play/' + movement + 'MovementScene/about', body=True)
        assert realm and realm['sha256'] == play['files'][movement + 'MovementScene/about'], 'Sites must serve the bundled movement scene'
        urn = realm['body']['configurations']['scenesUrn'][0]
        entity, base = urn.removeprefix('urn:decentraland:entity:').split('?=&baseUrl=', 1)
        assert base == '../', 'Movement scene content must resolve beside its realm'
        delivered = get(sites_url + '/play/' + movement + entity)
        assert delivered and delivered['sha256'] == play['files'][movement + entity], 'Movement scene entity is not the compiled bundle'
        docker('restart', db)
        wait_until(lambda: docker('exec', db, 'pg_isready', '-U', 'foundation', '-d', 'catalyst',
                                 '-h', '127.0.0.1', check=False).returncode == 0, 'restarted PostgreSQL')
        wait_until(lambda: get(api_url + '/places/api/places?limit=1'), 'API database reconnection')
        docker('restart', api)
        wait_until(lambda: get(api_url + '/health'), 'restarted API')
        assert sql('SELECT value FROM public.image_smoke').stdout.strip() == 'preserved'
        print('Image smoke passed: non-root, read-only root, schema guards, API/Sites/docs/media, database and API restart.')
    finally:
        for container, label in ((api, 'api'), (sites, 'sites'), (db, 'postgres')):
            result = docker('logs', container, check=False)
            (logs / f'{label}.log').write_text(result.stdout + result.stderr)
            docker('rm', '-f', container, check=False)
        docker('network', 'rm', name, check=False)
        for volume in volumes:
            docker('volume', 'rm', volume, check=False)


if __name__ == '__main__':
    main()
