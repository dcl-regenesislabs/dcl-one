#!/usr/bin/env python3
"""The profile-pictures pipeline end to end, from the images, as a node runs it.

`catalyst serve` and the profile-images worker (`foundation-profile-images:nix`, the image's own
renderer under lavapipe) share one PostgreSQL and one blob volume, each in its own container with
a read-only root. Two real profiles from a content server are deployed as rows (their metadata,
no snapshot files, so only the worker can draw them). Some real avatars wear an item the engine
cannot load, and this check is about the pipeline, so each candidate is first drawn once on its
own by the image's renderer: the two used are the newest that it draws, and the ones it does not
are listed with the renderer's exit:

- the deployed one: inserted after the worker started, so the deployment trigger queues its job;
- the asked one: inserted before any worker was seen, so it has no job until a reader asks
  `serve` for it and the route queues one.

Both must come back from `serve`'s /profile-images route as PNGs that `serve` read from the shared
volume (it never draws), their jobs done and their blobs in the volume. The renderer downloads the
wearables from the content server, so the containers need the network.
"""
import argparse
import json
import secrets
import subprocess
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

POSTGRES = 'postgres:18.6-bookworm@sha256:afc7e2d441324c0388fa80c3d24f733b4194a4eb7f47dd8ee2b08eb1a24a647c'
ROOT = Path(__file__).resolve().parents[1]
PNG = b'\x89PNG\r\n\x1a\n'


def docker(*args, check=True):
    result = subprocess.run(['docker', *args], capture_output=True, text=True)
    if check and result.returncode:
        raise RuntimeError(f'Docker {args[0]} failed: {result.stderr or result.stdout}')
    return result


def wait_until(check, description, timeout=90):
    deadline = time.monotonic() + timeout
    delay = .1
    while True:
        value = check()
        if value:
            return value
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            break
        time.sleep(min(delay, remaining))
        delay = min(delay * 2, 2)
    raise RuntimeError(f'Timed out: {description}')


def fetch_json(url):
    # The content servers refuse urllib's default User-Agent.
    request = urllib.request.Request(url, headers={'User-Agent': 'dcl-one-profile-images-smoke'})
    with urllib.request.urlopen(request, timeout=30) as response:
        return json.load(response)


def renderer_exit(image, content, cpus, scratch, entity, avatar):
    """The exit of the image's renderer drawing one avatar on its own, as a worker pod runs it."""
    payload = scratch / 'candidate.json'
    payload.write_text(json.dumps({'baseUrl': content, 'payload': [{
        'entity': entity, 'destPath': '/tmp/body.png', 'width': 256, 'height': 512,
        'faceDestPath': '/tmp/face.png', 'faceWidth': 256, 'faceHeight': 256, 'avatar': avatar}]}))
    realm = content.removesuffix('/content')
    try:
        return subprocess.run(
            ['docker', 'run', '--rm', '--read-only', '--cap-drop', 'ALL', '--tmpfs', '/tmp:rw,exec,size=2g',
             '--cpus', cpus, '-e', f'LP_NUM_THREADS={cpus}', '-e', 'DCL_PROFILE_DIR=/tmp/engine',
             '-v', f'{payload}:/candidate.json:ro', '--entrypoint', '/bin/avatar_render', image,
             '--avatars', '/candidate.json', '--realm', realm, '--content-server', realm],
            capture_output=True, text=True, timeout=600).returncode
    except subprocess.TimeoutExpired:
        return 'no exit in 600 s'


def profiles(content, draws, wanted=2, tries=8):
    """The newest profiles of `content` with an avatar that `draws` (entity, avatar -> the renderer's
    exit) draws, with distinct looks, and the candidates it did not draw with their exits."""
    listing = fetch_json(f'{content}/pointer-changes?entityType=profile&limit=40')
    found, undrawn, looks = [], [], set()
    for delta in listing['deltas']:
        entity = delta['entityId']
        if any(entity == known for known, _, _ in found):
            continue
        metadata = fetch_json(f'{content}/contents/{entity}')['metadata']
        avatar = (metadata.get('avatars') or [{}])[0].get('avatar')
        look = json.dumps(avatar, sort_keys=True)
        if not avatar or look in looks:
            continue
        looks.add(look)
        code = draws(entity, avatar)
        print(f'Candidate {entity}: the renderer exited {code}', flush=True)
        if code != 0:
            undrawn.append((entity, code))
            if len(undrawn) == tries:
                break
            continue
        found.append((entity, (delta.get('pointers') or ['0x0'])[0].lower(), metadata))
        if len(found) == wanted:
            return found, undrawn
    raise RuntimeError(f'{content}: fewer than {wanted} of the newest profiles were drawn; not drawn: {undrawn}')


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--worker', default='foundation-profile-images:nix')
    parser.add_argument('--apis', help='the image that runs `catalyst serve` (default: the worker image, '
                                       'which carries the same catalyst binary)')
    parser.add_argument('--content', default='https://peer.decentraland.org/content')
    parser.add_argument('--cpus', default='2', help="the worker container's CPU limit, and LP_NUM_THREADS")
    parser.add_argument('--timeout', type=int, default=900, help='seconds each picture may take')
    parser.add_argument('--logs', type=Path, default=ROOT / '.cache/profile-images-smoke')
    parser.add_argument('--summary', type=Path, help='a Markdown file to append the result to')
    args = parser.parse_args()
    apis = args.apis or args.worker
    content = args.content.rstrip('/')

    name = 'profile-images-smoke-' + secrets.token_hex(5)
    db, api, worker = (name + suffix for suffix in ('-db', '-api', '-worker'))
    volumes = [name + suffix for suffix in ('-pgdata', '-data')]
    password = secrets.token_hex(24)
    database = f'postgresql://foundation:{password}@db:5432/catalyst'
    args.logs.mkdir(parents=True, exist_ok=True)
    picked, undrawn = profiles(content, lambda entity, avatar: renderer_exit(
        args.worker, content, args.cpus, args.logs.resolve(), entity, avatar))
    (asked, asked_pointer, asked_metadata), (deployed, deployed_pointer, deployed_metadata) = picked
    print(f'Profiles: asked {asked}, deployed {deployed}', flush=True)
    docker('pull', POSTGRES)
    try:
        docker('network', 'create', name)
        for volume in volumes:
            docker('volume', 'create', volume)
        docker('run', '-d', '--name', db, '--network', name, '--network-alias', 'db',
               '-e', 'POSTGRES_USER=foundation', '-e', f'POSTGRES_PASSWORD={password}',
               '-e', 'POSTGRES_DB=catalyst', '-e', 'POSTGRES_INITDB_ARGS=--locale=en_US.utf8',
               '-v', f'{volumes[0]}:/var/lib/postgresql', POSTGRES)

        def sql(query, *values):
            # psql substitutes :'vN' (quoted as a literal) in what it reads from stdin, not in -c.
            variables = [item for n, value in enumerate(values, 1) for item in ('-v', f'v{n}={value}')]
            result = subprocess.run(['docker', 'exec', '-i', db, 'psql', '-U', 'foundation', '-d', 'catalyst',
                                     '-AtX', '-v', 'ON_ERROR_STOP=1', *variables],
                                    input=query + ';\n', text=True, capture_output=True)
            if result.returncode:
                raise RuntimeError(f'psql failed: {result.stderr}')
            return result.stdout.strip()

        def deploy(entity, pointer, metadata):
            sql("INSERT INTO content.deployments (deployer_address, version, entity_type, entity_id, "
                "entity_metadata, entity_timestamp, entity_pointers, local_timestamp, auth_chain) "
                "VALUES (:'v2', 'v3', 'profile', :'v1', (:'v3')::json, timezone('UTC', now()), "
                "ARRAY[:'v2'], timezone('UTC', now()), '[]'::json)",
                entity, pointer, json.dumps({'v': metadata}))

        wait_until(lambda: docker('exec', db, 'pg_isready', '-U', 'foundation', '-d', 'catalyst',
                                 '-h', '127.0.0.1', check=False).returncode == 0, 'PostgreSQL')
        hardened = ['--network', name, '--read-only', '--cap-drop', 'ALL', '--security-opt', 'no-new-privileges',
                    '-v', f'{volumes[1]}:/data', '-e', f'DATABASE_URL={database}']
        docker('run', '--rm', *hardened, '--tmpfs', '/tmp:rw,size=64m', '--entrypoint', '/bin/catalyst',
               apis, 'schema', 'apply')
        # Before any worker was seen: the trigger queues nothing for it.
        deploy(asked, asked_pointer, asked_metadata)
        assert sql("SELECT count(*) FROM social.profile_image_jobs") == '0', 'No worker yet, so no job'

        serve_env = {
            'NODE_POSTURE': 'journey', 'SERVE_UNSYNCED': 'true', 'SCENE_HOST_ENABLED': 'false',
            'LIVEKIT_ALLOW_DEV_CREDS': 'true', 'LIVEKIT_HOST': '127.0.0.1:7880',
            'ENCRYPTION_KEY': secrets.token_hex(32), 'PG_POOL_SIZE': '8',
            'PUBLIC_URL': 'http://localhost:5210', 'HTTP_SERVER_HOST': '0.0.0.0', 'HTTP_SERVER_PORT': '5210',
            # The APIs image's paths (infra/containers/images.nix), for a serve run from the worker image.
            'STORAGE_ROOT_FOLDER': '/data/content', 'PROFILE_IMAGES_CACHE_DIR': '/data/profile-images',
            'AB_CDN_CACHE_DIR': '/data/ab-cdn', 'BVIMPOSTERS_STORE_ROOT': '/data/imposters',
            # A worker serves this node: a picture nothing else has is queued and waited for.
            'PROFILE_IMAGES_RENDER_ENABLED': 'true',
            # One `serve` and no broker: it refuses to start without NATS_URL unless told so.
            'SERVE_STANDALONE': 'true',
        }
        docker('run', '-d', '--name', api, *hardened, '--tmpfs', '/tmp:rw,size=64m', '-p', '127.0.0.1::5210',
               *[item for key, value in serve_env.items() for item in ('-e', f'{key}={value}')],
               '--entrypoint', '/bin/catalyst', apis, 'serve')
        port = docker('port', api, '5210/tcp').stdout.split(':')[-1].strip()
        base = f'http://127.0.0.1:{port}'

        def status(path):
            try:
                with urllib.request.urlopen(base + path, timeout=60) as response:
                    return response.status, response.read()
            except urllib.error.HTTPError as error:
                return error.code, b''
            except (urllib.error.URLError, ConnectionError, TimeoutError):
                return None, b''

        wait_until(lambda: status('/about')[0] == 200, 'serve HTTP readiness', timeout=180)

        # The worker as a pod with a CPU limit runs it: the image's entrypoint and settings, lavapipe
        # told how many processors it has, the renderer's wearables from the content server.
        docker('run', '-d', '--name', worker, *hardened, '--tmpfs', '/tmp:rw,exec,size=2g',
               '--cpus', args.cpus, '-e', f'LP_NUM_THREADS={args.cpus}', '-e', f'CONTENT_URL={content}/',
               args.worker)
        wait_until(lambda: sql("SELECT count(*) FROM social.profile_image_worker") == '1', 'the worker seen')
        deploy(deployed, deployed_pointer, deployed_metadata)
        queued = sql("SELECT priority FROM social.profile_image_jobs WHERE entity_id = :'v1'", deployed)
        assert queued == '1', f'The deployment must queue its own job at deployment priority, got {queued!r}'

        def worker_processes():
            # Every renderer run, drawn or not, leaves its script sidecar an orphan of the container's
            # process 1, which has to reap it: no process of the worker may be a zombie after its runs.
            states = docker('run', '--rm', '--pid', f'container:{worker}', '--entrypoint', 'sh', POSTGRES, '-c',
                            'cat /proc/[0-9]*/status 2>/dev/null | grep "^State:"').stdout.splitlines()
            first = docker('run', '--rm', '--pid', f'container:{worker}', '--entrypoint', 'cat', POSTGRES,
                           '/proc/1/comm').stdout.strip()
            return sum('Z' in state.split()[1] for state in states), first

        sizes = {}
        for entity, label in ((asked, 'asked'), (deployed, 'deployed')):
            for kind in ('face', 'body'):
                def drawn():
                    code, body = status(f'/profile-images/entities/{entity}/{kind}.png')
                    if code == 200:
                        return body
                    # 503 while no worker drew it within the route's budget; the job stays queued.
                    if code == 503 and sql("SELECT status FROM social.profile_image_jobs "
                                           "WHERE entity_id = :'v1'", entity) == 'failed':
                        raise RuntimeError(f'The {label} profile failed to draw')
                    return None

                try:
                    body = wait_until(drawn, f'the {label} profile {kind}', timeout=args.timeout)
                except RuntimeError:
                    # A profile that failed to draw still ran the renderer: say what its runs left,
                    # and never let this report replace the failure.
                    try:
                        zombies, first = worker_processes()
                        runs = sql("SELECT COALESCE(sum(attempts), 0) FROM social.profile_image_jobs")
                        print(f'After {runs} renderer runs of both profiles: {zombies} zombie processes in the '
                              f'worker container, its process 1 is {first}.', flush=True)
                    except Exception as error:
                        print(f'The worker container could not be inspected: {error}', flush=True)
                    raise
                assert body.startswith(PNG), f'The {label} {kind} is not a PNG'
                sizes[label, kind] = len(body)
                print(f'{label} {kind}: {len(body)} bytes', flush=True)
        reader = sql("SELECT priority FROM social.profile_image_jobs WHERE entity_id = :'v1'", asked)
        assert reader == '0', f'The asked profile must have been queued by its reader, got {reader!r}'
        done = sql("SELECT string_agg(status, ',' ORDER BY entity_id) FROM social.profile_image_jobs")
        assert done == 'done,done', f'Both jobs must be done, got {done!r}'
        rows = sql("SELECT string_agg(entity_id || ':' || kind || ':' || source || ':' || blob_cid, ' ') "
                   "FROM social.profile_images").split()
        assert len(rows) == 4 and all(row.split(':')[2] == 'render' for row in rows), f'Stored images: {rows}'
        cids = sorted({row.split(':')[3] for row in rows})
        found = docker('run', '--rm', '-v', f'{volumes[1]}:/data:ro', '--entrypoint', 'sh', POSTGRES, '-c',
                       'for cid in "$@"; do find /data/content -name "$cid" -type f | grep -q . || echo "$cid"; done',
                       'sh', *cids).stdout.split()
        assert not found, f'Blobs missing from the shared volume: {found}'
        # The worker's home directory is the shared volume and Mesa's shader cache defaults to a
        # folder under it: the image points that cache at the worker's own /tmp.
        strays = docker('run', '--rm', '-v', f'{volumes[1]}:/data:ro', '--entrypoint', 'sh', POSTGRES, '-c',
                        'find /data -maxdepth 3 -iname "*mesa*"').stdout.split()
        assert not strays, f'A Mesa cache on the shared volume: {strays}'
        # Evidence, not a check: the worker's /tmp is its own, read through its process's root. The
        # worker runs as another user, so the helper needs SYS_PTRACE to enter that root.
        listing = docker('run', '--rm', '--pid', f'container:{worker}', '--cap-add', 'SYS_PTRACE',
                         '--entrypoint', 'sh', POSTGRES, '-c',
                         'ls -A /proc/1/root/tmp && '
                         'find /proc/1/root/tmp/mesa-shader-cache -type f 2>/dev/null | wc -l',
                         check=False)
        *names, cached = listing.stdout.split() or ['']
        worker_tmp = (f"{', '.join(names) or 'nothing'}; Mesa's cache folder holds {cached} files"
                      if listing.returncode == 0 else f'not readable ({listing.stderr.strip()[:200]})')
        zombies, first = worker_processes()
        assert first == 'tini', f'Process 1 of the worker container is {first}, not the image\'s init'
        assert not zombies, f'{zombies} zombie processes in the worker container (process 1 is {first})'
        # From each job's row: queued (by the trigger or by the route) to its pictures stored.
        seconds = dict(line.split('|') for line in sql(
            "SELECT entity_id, round(EXTRACT(EPOCH FROM updated_at - created_at)) "
            "FROM social.profile_image_jobs").splitlines())
        lines = ['### Profile pictures end to end (images)', '',
                 f'`serve` and `catalyst profile-images` ({args.worker}, --cpus {args.cpus}, '
                 f'LP_NUM_THREADS={args.cpus}) on one PostgreSQL and one blob volume; profiles from {content}.', '',
                 '| Profile | Queued by | Queued to stored (s) | Face bytes | Body bytes |',
                 '| --- | --- | ---: | ---: | ---: |',
                 *[f'| `{entity}` | {by} | {seconds[entity]} | {sizes[label, "face"]} | {sizes[label, "body"]} |'
                   for entity, label, by in ((asked, 'asked', 'reader'), (deployed, 'deployed', 'deployment'))], '',
                 f'No Mesa cache on the shared volume. The worker\'s `/tmp` holds: {worker_tmp}.', '',
                 f'No zombie process in the worker container after its runs; its process 1 is `{first}`.', '',
                 *([f'Candidates the renderer did not draw on its own, with its exit: '
                    + ', '.join(f'`{entity}` ({code})' for entity, code in undrawn) + '.', ''] if undrawn else [])]
        print('\n'.join(lines))
        if args.summary:
            with args.summary.open('a', encoding='utf-8') as summary:
                summary.write('\n'.join(lines) + '\n')
        print('Profile-images smoke passed: deployment trigger and reader queued the jobs, the worker image drew '
              'both profiles, serve answered from the shared volume.')
    finally:
        for container, label in ((api, 'serve'), (worker, 'worker'), (db, 'postgres')):
            result = docker('logs', container, check=False)
            (args.logs / f'{label}.log').write_text(result.stdout + result.stderr, encoding='utf-8')
            docker('rm', '-f', container, check=False)
        docker('network', 'rm', name, check=False)
        for volume in volumes:
            docker('volume', 'rm', volume, check=False)


if __name__ == '__main__':
    sys.exit(main())
