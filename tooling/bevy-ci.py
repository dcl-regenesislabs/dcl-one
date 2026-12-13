#!/usr/bin/env python3
"""Select Explorer jobs from their inputs and validate image-producing runs."""
import argparse
import importlib.util
import json
import os
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
WORKFLOW = '.github/workflows/bevy-explorer-ci.yml'
SOURCE = 'rendering/bevy-explorer/source/'
SCENES_WORKFLOW = '.github/workflows/bevy-explorer-scenes.yml'
SCENE_SUITE = 'apps/bevy-explorer/scene-tests.txt'
# The Sites /play web host. Sites compiles it into its image; no Explorer lane or scene builds it.
PLAY_HOST = 'apps/bevy-explorer/src/play/'
SNAPSHOT_SCENES = ('52,-62', '52,-64', '52,-66')
PRODUCERS = {'web': 'Web engine, HUD and bridge scene', 'headless': 'Headless Smoke'}
LANES = ('clippy', 'test', 'headless', 'web')
# On a draft these jobs on larger runners wait for ready for review or this label. The web job is on a
# larger runner too, but it is not held: the development smoke job and the images need its output.
HELD_ON_DRAFT = ('test', 'headless')
ENGINE_LABEL = 'ci:engine'
NATIVE_JOBS = {'Test Suite (ubuntu-24.04)', 'Test Suite (windows-2025)', 'Test Suite (macos-15)'}
GATEWAY_HUD_INPUTS = (PLAY_HOST + 'lib/baseDomain.ts',
                      'rendering/bevy-explorer/source/react-web/src/lib/baseDomain.ts',
                      'rendering/bevy-explorer/source/react-web/src/lib/bootMode.ts',
                      'rendering/bevy-explorer/source/react-web/src/lib/loopbackHost.ts',
                      'library/explorer-core/lib/gateway.ts',
                      'library/explorer-core/engine/generated/serviceTable.ts')
# Sources the web HUD compiles from library/: the ones tooling/play-artifact.py fingerprints with it.
_ARTIFACT = importlib.util.spec_from_file_location('play_artifact', Path(__file__).with_name('play-artifact.py'))
_artifact = importlib.util.module_from_spec(_ARTIFACT)
_ARTIFACT.loader.exec_module(_artifact)
# Website pages under the shared UI. The HUD reaches them only through the entry's re-export, so a
# change to them alone, with its rows in the HUD manifest, starts no Explorer lane.
SITE_PAGES = 'library/ui/apps/sites/'
SITE_ENTRY_EDGE = ('library/ui/index.ts', SITE_PAGES + 'index.ts')
IMPORT_EDGE_KINDS = ('runtime', 'dynamic', 'css', 'composes')
# The flake's tool packages (bevy-tools: protoc, taplo and wasm-pack for the Linux lanes; bevy-ffmpeg
# for the macOS Test Suite) and the action that delivers them; Windows, headless packaging and
# scenes run install-protoc.py instead.
PATCHES = 'rendering/bevy-explorer/patches'
PATCH_TOOL = 'tooling/patched-sources.py'
# The in-tree exact-bytes crates and the tools that prove them against their public repositories.
PROVENANCE_INPUTS = ('rendering/bevy-explorer/vendor', 'tooling/vendor-provenance.py', 'tooling/enet-provenance.py')
TOOLS_INPUTS = ('flake.nix', 'flake.lock', 'infra/packages/default.nix', 'infra/packages/tools.nix', '.github/actions/bevy-explorer-tools')
# What scenes run in (rendering/bevy-explorer/scene-runtime) is built from that folder, the
# protocol and the SDK: tooling/play-artifact.py lists the inputs, and the folder also holds the
# scenes and tools the container's tests play.
SCENE_RUNTIME = _artifact.RUNTIME.rstrip('/')
SCENE_RUNTIME_INPUTS = tuple(path for path in _artifact.SCENE_RUNTIME
                             if not path.startswith((_artifact.RUNTIME, _artifact.SOURCE, _artifact.PROTO, 'apps/')))
INPUTS = ('rendering/bevy-explorer/source', PATCHES + '/bevy', 'rendering/bevy-explorer/vendor', 'library/vendor/rusty_enet', 'library/vendor/basisu', 'library/dcl-satellite-tiles', 'tooling/dev-regressions*', 'library/protocol/proto', 'apps/bevy-explorer',
          SCENE_RUNTIME, *SCENE_RUNTIME_INPUTS,
          _artifact.COMMERCE_WIRE, _artifact.TRUSTED_REALM_CASES, 'infra/gateway', *GATEWAY_HUD_INPUTS, *TOOLS_INPUTS,
          'tooling/bevy-ci.py', 'tooling/hud_shared_inputs.py', 'tooling/ci_paths.py', 'tooling/bevy-mtimes.py', 'tooling/bevy-target-cache.py', 'tooling/bevy-test-bin.py', PATCH_TOOL, 'tooling/play-artifact.py', 'tooling/tests/test_play_*.py',
          'library/hashing', 'tooling/check-local-hashing.mjs', 'apps/creator-hub/packages/zip-extract',
          'rendering/avatar-preview',
          'tooling/tests/test_bevy_*.py', 'tooling/tests/test_hud_shared_inputs.py', 'tooling/tests/hud_manifest_fixture.py', 'tooling/tests/hud_manifest_invalid_cases.json', 'tooling/tests/check_hud_manifest_nix.py', WORKFLOW, SCENES_WORKFLOW,
          '.github/workflows/bevy-explorer-images.yml',
          '.github/workflows/bevy-explorer-headless.yml',
          '.github/workflows/bevy-explorer-headless-build.yml',
          'tooling/ci-publication.py', '.cargo', 'rust-toolchain*')
# Web files that the Test Suite's harness tests read: the benchmark runner's
# (rendering/bevy-explorer/source/local-harness/benchmark/tests) and the web driver's
# (local-harness/web-driver), which loads the HUD's test commands into Chrome. A change to one is
# also an input of the Test Suite.
HARNESS_WEB_READS = ('rendering/bevy-explorer/source/deploy/web/engine/perf_stream.js',
                     'rendering/bevy-explorer/source/react-web/src/shell/localGuest.ts',
                     'library/explorer-core/lib/hudAutomation.ts')
IMAGES_INPUTS = (
    'flake.*',
    'rendering/bevy-explorer/source/**',
    'rendering/bevy-explorer/vendor/**',
    'rendering/bevy-explorer/scene-runtime/**',
    # Sites serves the avatar preview from the same Explorer build (infra/packages/sites.nix), so a
    # change to its page or crate alone has to rebuild the image too.
    'rendering/avatar-preview/**',
    'apps/bevy-explorer/build-web.py',
    'apps/bevy-explorer/build-scene-runtime.py',
    'apps/bevy-explorer/install-*',
    '.github/workflows/bevy-explorer-ci.yml',
    '.github/actions/bevy-explorer-tools/**',
    '.github/actions/bevy-explorer-scene-runtime/**',
    'tooling/fetch-play.py',
    'tooling/bevy-ci.py',
    'tooling/play-artifact.py',
    'tooling/hud_shared_inputs.py',
    'tooling/check-local-hashing.mjs',
    'tooling/tests/hud_manifest_fixture.py',
    'tooling/tests/hud_manifest_invalid_cases.json',
    'tooling/tests/check_hud_manifest_nix.py',
    'tooling/tests/test_play_*.py',
    'rust-toolchain*',
    'infra/packages/**',
    'infra/containers/**',
    'services/catalyst/**',
    'schemas/**',
    'library/**',
    ':(exclude)library/js-sdk-toolchain',
    '.cargo/**',
    'apps/sites/**',
    PLAY_HOST + '**',
    'apps/creator-hub/packages/zip-extract/**',
    'tooling/image-*',
    'tooling/ci-publication.py',
    'tooling/ci_paths.py',
    'tooling/tests/test_ci_publication.py',
    'tooling/tests/test_image_publish.py',
    '.github/workflows/apis-sites-images.yml',
    '.github/workflows/apis-sites-compile.yml',
)
# How the images are built and published, and what the fixed dependency hashes in infra/packages
# follow (manifests, lockfiles, toolchain). A PR builds the images only for these; main builds
# them for every input above. The architecture choice in apis-sites-images.yml reads a subset.
IMAGES_PACKAGING = (
    'flake.*', 'rust-toolchain*', 'infra/packages/**', 'infra/containers/**', '.cargo/**',
    'services/catalyst/rust-toolchain*', 'services/catalyst/Cargo.*', 'services/catalyst/**/Cargo.toml',
    'library/**/Cargo.toml', 'apps/dcl-scene-cli/Cargo.toml',
    # cast-bot's lock, and the patched LiveKit SDK it builds from (infra/packages/cast-bot.nix).
    'services/catalyst/cast-bot/Cargo.lock', 'rendering/bevy-explorer/patches/client-sdk-rust/**',
    'tooling/patched-sources.py',
    'apps/sites/package.json', 'apps/sites/pnpm-lock.yaml', 'apps/sites/pnpm-workspace.yaml', 'apps/sites/.npmrc',
    PLAY_HOST + 'package.json', PLAY_HOST + 'pnpm-lock.yaml',
    # The UI gallery Sites serves (infra/packages/ui-gallery.nix) pins library/ui's dependency set.
    'library/ui/package.json', 'library/ui/pnpm-lock.yaml', 'library/ui/pnpm-workspace.yaml',
    'tooling/image-*', 'tooling/ci-publication.py', 'tooling/ci_paths.py', 'tooling/bevy-ci.py',
    'tooling/fetch-play.py', 'tooling/play-artifact.py', 'tooling/hud_shared_inputs.py',
    'tooling/tests/check_hud_manifest_nix.py',
    'tooling/tests/test_ci_publication.py', 'tooling/tests/test_image_publish.py',
    '.github/workflows/bevy-explorer-ci.yml', '.github/workflows/apis-sites-images.yml',
    '.github/workflows/apis-sites-compile.yml',
)
IMAGES_JOBS = {'APIs + Sites / build (amd64, ubuntu-26.04)',
               'APIs + Sites / build (arm64, ubuntu-26.04-arm)'}
# Main's packaging matrix builds the Linux ARM64 engine; the headless image takes it from there.
HEADLESS_ARM64_JOB = 'Headless packages / build (linux-arm64, linux-arm64, ubuntu-22.04-arm, aarch64-unknown-linux-gnu)'
HEADLESS_JOBS = {
    'Headless packages / build (macos-arm64, darwin-arm64, macos-15, aarch64-apple-darwin)',
    'Headless packages / build (macos-amd64, darwin-x64, macos-15, x86_64-apple-darwin)',
    'Headless packages / build (windows-amd64, win32-x64, windows-2025, x86_64-pc-windows-msvc)',
}
# Not required until it has passed on main once (then move it into HEADLESS_JOBS): its failure
# blocks neither the npm release nor the AMD64 headless image.
HEADLESS_OPTIONAL_JOBS = {HEADLESS_ARM64_JOB}
# What the browser test of the relay wake (job "Relay wake in the browser") compiles and runs with:
# its crate and every path dependency it reaches, in the workspace or vendored (the selection tests
# derive this list from Cargo.lock), the protocol that dcl_component's build script compiles, the
# Bevy fork's patch series (its web_worker crate; Cargo.toml and Cargo.lock name the fork's
# revision), the workspace's manifests and Cargo configuration, the tools, the cache tools that
# restore the build and its file times before Cargo runs, and the workflow. It is not a lane: on
# main it follows the web lane's baseline.
RELAY_WAKE_CRATE_DIRS = (*(SOURCE + 'crates/' + crate + '/' for crate in (
    'dcl_wasm', 'common', 'console', 'dcl_component', 'dcl_js', 'dcl_types', 'platform', 'system_api_types',
    'system_bridge')), 'rendering/bevy-explorer/vendor/rpc-rust/rpc/')
RELAY_WAKE_INPUTS = (*RELAY_WAKE_CRATE_DIRS, 'library/protocol/proto/',
                     PATCHES + '/bevy/', SOURCE + 'Cargo.toml', SOURCE + 'Cargo.lock', SOURCE + '.cargo/',
                     '.cargo/', 'apps/bevy-explorer/install-web-tools.py', 'apps/bevy-explorer/install-tools.sh',
                     'tooling/bevy-target-cache.py', 'tooling/bevy-mtimes.py', WORKFLOW, *TOOLS_INPUTS)
# What the movement scene's checks (job "Movement scene": its type check and unit tests) read: the scene's directory
# and the workflow. It is not a lane: on main it follows the web lane's baseline.
MOVEMENT_SCENE_INPUTS = (SOURCE + 'movement-scene/', WORKFLOW)
# Unknown app inputs remain conservative. Only named integration boundaries narrow work.
APP_INPUTS = {
    'README.md': (),
    'Dockerfile.web': ('web',),
    'nginx.conf': ('web',),
    'Dockerfile.headless': ('headless',),
    'image-smoke.py': ('web', 'headless'),
    'Makefile': ('web', 'headless'),
    # Each producer has its own build script; web edits must not rebuild headless.
    'build-web.py': ('web',),
    # What scenes run in: the web package carries it, the headless engine runs scenes in it and
    # the Test Suite holds it to V8.
    'build-scene-runtime.py': ('test', 'headless', 'web', 'scenes'),
    'install-web-tools.py': ('web',),
    'build-headless.py': ('headless',),
    'install-linux-deps.py': (*LANES, 'scenes'),
    # The Test Suite on each platform and the graphical scenes link CEF.
    'install-cef.py': ('test', 'native-matrix', 'scenes'),
    'install-tools.sh': (*LANES, 'native-matrix'),
    'prepare-native-cache.py': ('headless', 'native-matrix', 'scenes'),
    'scene-tests.txt': ('scenes',),
}


def git(*args):
    return subprocess.check_output(['git', *args], cwd=ROOT, text=True, env={**os.environ, 'GIT_GLOB_PATHSPECS': '1'})


def tested_base(merge, pr_head, fallback):
    """GitHub tests a PR as `Merge <head> into <base tip>`; pull_request.base.sha goes stale when only main moves."""
    try:
        header = subprocess.run(['git', 'cat-file', 'commit', merge], cwd=ROOT, capture_output=True,
                                check=True, timeout=60).stdout.decode(errors='replace').split('\n\n', 1)[0]
    except (OSError, subprocess.SubprocessError):
        return fallback
    parents = [line.split()[1] for line in header.splitlines() if line.startswith('parent ')]
    return parents[0] if len(parents) == 2 and parents[1] == pr_head else fallback


def event_pull_request():
    try:
        pull_request = json.loads(Path(os.environ['GITHUB_EVENT_PATH']).read_text())['pull_request']
        return pull_request if isinstance(pull_request, dict) else {}
    except (KeyError, OSError, TypeError, ValueError):
        return {}


def event_pr_head():
    try:
        return event_pull_request()['head']['sha']
    except (KeyError, TypeError):
        return None


def hold_for_draft(result, pull_request):
    """A draft does not run the held jobs; they wait until it is ready for review or labelled.

    An unreadable event holds nothing.
    """
    try:
        draft = pull_request.get('draft') is True
        labelled = any(label.get('name') == ENGINE_LABEL for label in pull_request.get('labels') or [])
    except (AttributeError, TypeError):
        return result
    held = [lane for lane in HELD_ON_DRAFT if result.get(lane) is True]
    if not draft or labelled or not held:
        return result
    print(f'::notice::This draft does not run these engine jobs on larger runners: {", ".join(held)}. '
          f'Mark it ready for review, or add the {ENGINE_LABEL} label and push, to run them.')
    return {**result, **dict.fromkeys((*HELD_ON_DRAFT, 'native-matrix'), False), 'held': True,
            'reason': result['reason'] + '; draft: ' + ', '.join(held) + ' wait until it is ready for review'}


def api(path):
    return json.loads(subprocess.check_output(['gh', 'api', path], text=True, timeout=60))


def trusted_run(run, repo):
    return (run['status'] == 'completed' and run['conclusion'] == 'success'
            and run['head_branch'] == 'main' and run['event'] in ('push', 'workflow_dispatch')
            and run['head_repository']['full_name'] == repo and run['path'] == WORKFLOW
            and re.fullmatch(r'[0-9a-f]{40}', run['head_sha']))


def produced_artifacts(jobs):
    """Each product needs its own successful producer; explicit skips preserve its tags."""
    products = []
    for product, name in PRODUCERS.items():
        selected = [job for job in jobs if job['name'] == name]
        if len(selected) != 1:
            raise ValueError(f'Missing or duplicate Explorer artifact producer: {name}')
        job = selected[0]
        if job['status'] != 'completed' or job['conclusion'] not in ('success', 'skipped'):
            raise ValueError(f'Explorer artifact producer must succeed or explicitly skip: {name}')
        if job['conclusion'] == 'success':
            products.append(product)
    return products


def headless_arm64(jobs):
    """The headless image gets its ARM64 variant only from a passed ARM64 package job."""
    arm64 = [job for job in jobs if job['name'] == HEADLESS_ARM64_JOB]
    if len(arm64) > 1:
        raise ValueError('Duplicate Linux ARM64 headless package job')
    return bool(arm64) and arm64[0]['status'] == 'completed' and arm64[0]['conclusion'] == 'success'


def run_jobs(repo, run_id):
    data = api(f'repos/{repo}/actions/runs/{run_id}/jobs?per_page=100')
    if data['total_count'] != len(data['jobs']):
        raise ValueError('Incomplete source job list')
    return data['jobs']


def passed_lane(jobs, lane):
    if lane == 'test':
        selected = [job for job in jobs if job['name'].startswith('Test Suite (')]
        names = {job['name'] for job in selected}
        if names not in ({'Test Suite (ubuntu-24.04)'}, NATIVE_JOBS) or len(names) != len(selected):
            return False
    else:
        name = 'Clippy' if lane == 'clippy' else PRODUCERS[lane]
        selected = [job for job in jobs if job['name'] == name]
        if len(selected) != 1:
            return False
    return all(job['status'] == 'completed' and job['conclusion'] == 'success' for job in selected)


def main_baselines(repo):
    """A web-only pass cannot advance the baseline of unexecuted native jobs."""
    runs = api(f'repos/{repo}/actions/workflows/bevy-explorer-ci.yml/runs'
               '?branch=main&status=success&per_page=20')['workflow_runs']
    baselines = {}
    for run in runs:
        if not trusted_run(run, repo):
            continue
        jobs = run_jobs(repo, run['id'])
        for lane in LANES:
            if lane not in baselines and passed_lane(jobs, lane):
                baselines[lane] = run['head_sha']
        if len(baselines) == len(LANES):
            break
    return baselines


def ensure_commit(sha):
    if not sha or not re.fullmatch(r'[0-9a-f]{40}', sha) or sha == '0' * 40:
        raise ValueError('Missing comparison commit')
    found = subprocess.run(['git', 'cat-file', '-e', f'{sha}^{{commit}}'], cwd=ROOT,
                           capture_output=True).returncode == 0
    if not found:
        subprocess.run(['git', 'fetch', '--no-tags', '--depth=1', 'origin', sha], cwd=ROOT,
                       check=True, timeout=60)


def full_selection(reason):
    return {**dict.fromkeys((*LANES, 'native-matrix', 'scenes', 'relay-wake', 'movement-scene'), True),
            'benchmark': False, 'reason': reason}


def platform_input(path):
    """A source path whose change can behave differently on Windows or macOS."""
    path = path.removeprefix(SOURCE)
    return (path == 'Cargo.toml' or re.fullmatch(r'build\w*\.rs', path.rsplit('/', 1)[-1]) is not None
            or path.startswith(('.cargo/', 'rust-toolchain', 'local-harness/benchmark/', 'local-harness/web-driver/',
                                # The native platform layer: OS paths, profiles, files and deep links.
                                'crates/platform/src/native.rs', 'crates/platform/src/native/'))
            or re.search(r'(^|/)(windows|macos)(\.rs$|/)', path) is not None)


def locked_packages(rev):
    """The engine's locked (name, version, source) set at rev, or None when it cannot be read."""
    try:
        import tomllib
        lock = tomllib.loads(git('show', f'{rev}:{SOURCE}Cargo.lock'))
        return {(package['name'], package['version'], package.get('source')) for package in lock['package']}
    except (ImportError, ValueError, KeyError, TypeError, subprocess.CalledProcessError):
        return None


def changed_inputs(base, head, inputs):
    spec = importlib.util.spec_from_file_location('ci_paths', Path(__file__).with_name('ci_paths.py'))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    changed = git('diff', '--name-only', '--no-renames', '-z', base, head, '--', *inputs).split('\0')
    removed = git('diff', '--name-only', '--no-renames', '--diff-filter=D', '-z',
                  base, head, '--', *inputs).split('\0')
    removed = module.matching_paths(removed, ('**/*.md', *('!' + path for path in module.PROSE_TREES)))
    return set(module.non_documentation(filter(None, changed))) | set(removed)


def manifest_hashes(manifest):
    return {row['path']: row['sha256'] for group in ('controls', 'files') for row in manifest[group]}


def site_pages_imported(manifest):
    """Whether a HUD module imports a website page other than through the shared entry's re-export."""
    return any(edge['to'].startswith(SITE_PAGES) and not edge['from'].startswith(SITE_PAGES)
               and (edge['from'], edge['to']) != SITE_ENTRY_EDGE
               and edge['kind'].rsplit(':', 1)[-1] in IMPORT_EDGE_KINDS
               for edge in manifest['edges'])


def without_site_pages(manifest):
    """The HUD manifest without the website pages' files, edges and directory listings."""
    site = lambda name: (name + '/').startswith(SITE_PAGES)
    return {'controls': manifest['controls'], 'roots': manifest['roots'],
            'files': [row for row in manifest['files'] if not site(row['path'])],
            'edges': [edge for edge in manifest['edges'] if not site(edge['from']) and not site(edge['to'])],
            'resolutionDirectories': [entry for entry in manifest['resolutionDirectories'] if not site(entry['path'])]}


def select(base, head):
    ensure_commit(base)
    ensure_commit(head)
    head_manifest = _artifact.shared_inputs.read_manifest(ROOT, head)
    shared = manifest_hashes(head_manifest)
    bootstrap = False
    try:
        base_manifest = _artifact.shared_inputs.read_manifest(ROOT, base)
        previous = manifest_hashes(base_manifest)
    except _artifact.shared_inputs.ManifestError:
        base_manifest, previous, bootstrap = None, {}, True
    site_pages_apart = (base_manifest is not None and not site_pages_imported(head_manifest)
                        and not site_pages_imported(base_manifest))
    shared_paths = set(shared) | set(previous)
    paths = changed_inputs(base, head, (*INPUTS, *(':(literal)' + path for path in sorted(shared_paths | set(HARNESS_WEB_READS)))))
    selected = dict.fromkeys((*LANES, 'native-matrix', 'scenes', 'relay-wake', 'movement-scene'), False)
    benchmark = False
    if bootstrap:
        selected['web'] = True
    for path in paths:
        if site_pages_apart and (path.startswith(SITE_PAGES) or (
                path == _artifact.shared_inputs.MANIFEST
                and without_site_pages(base_manifest) == without_site_pages(head_manifest))):
            # The site's own checks cover its pages; the HUD only carries them through the entry.
            affected = ()
        elif path == SCENES_WORKFLOW:
            affected = ('scenes',)
        elif path in ('.github/workflows/bevy-explorer-headless.yml',
                      '.github/workflows/bevy-explorer-headless-build.yml', 'tooling/ci-publication.py'):
            affected = ('headless',)
        elif path == WORKFLOW:
            affected = (*LANES, 'native-matrix')
        elif path == '.github/workflows/bevy-explorer-images.yml':
            affected = ('web', 'headless')
        elif path in ('tooling/play-artifact.py', 'tooling/hud_shared_inputs.py'):
            affected = ('web',)
        elif path == 'tooling/bevy-test-bin.py':
            affected = ('test',)
        elif path.startswith(('library/hashing/', 'apps/creator-hub/packages/zip-extract/')) or path == 'tooling/check-local-hashing.mjs':
            # The bridge scene's SDK commands load library/hashing and its install copies
            # Creator Hub's zip-extract (pnpm-workspace.yaml); play-artifact.py fingerprints
            # these paths with the web app.
            affected = ('web',)
        elif path in TOOLS_INPUTS or path.startswith('.github/actions/bevy-explorer-tools/'):
            # The Linux lanes compile with the flake's protoc and build the web engine with its
            # wasm-pack; the macOS Test Suite, in the native matrix, links the flake's ffmpeg; scenes
            # install protoc with install-protoc.py.
            affected = (*LANES, 'native-matrix')
        elif path.startswith(('tooling/tests/test_bevy_', 'tooling/tests/test_play_')) or path in (
                'tooling/tests/test_hud_shared_inputs.py', 'tooling/tests/hud_manifest_fixture.py',
                'tooling/tests/hud_manifest_invalid_cases.json', 'tooling/tests/check_hud_manifest_nix.py'):
            # The always-run source job executes these tests; they aren't build inputs.
            affected = ()
        elif path == PATCH_TOOL or path.startswith(PATCHES + '/bevy/'):
            # The Test Suite rebuilds the Bevy tree from its series with the tool and tests its crates
            # on each system; Clippy rebuilds it for a shader that `common`'s tests include. Every
            # build takes a patched source by the revision that Cargo.lock names.
            affected = ('test', 'clippy', 'native-matrix')
        elif path.startswith('infra/gateway/') or path in GATEWAY_HUD_INPUTS:
            # Gateway inputs select the Test Suite; shared or Explorer source paths select the web
            # lane too.
            affected = ('test', 'web') if path in shared_paths or path.startswith(SOURCE) else ('test',)
        elif path.startswith(SCENE_RUNTIME + '/') or path.startswith(SCENE_RUNTIME_INPUTS):
            # The scene runtime is wasm and text, the same on every system: Linux builds it once
            # for the web package, the headless engine, the container's tests and the scene tests.
            affected = ('test', 'headless', 'web', 'scenes')
        elif path in HARNESS_WEB_READS:
            # The web lane builds and tests these files; the Test Suite runs the harness tests,
            # which read them (the sender the benchmark runner's receiver must accept, the guest's
            # root-key name its reset page keeps, the HUD commands the web driver gives real input).
            affected = ('web', 'test')
        elif path == _artifact.COMMERCE_WIRE:
            affected = (*LANES, 'scenes')
        elif path == _artifact.TRUSTED_REALM_CASES:
            # The HUD imports the cases and `common`'s tests include them (trusted_realm.rs), so a
            # change checks both rules; no engine build compiles them.
            affected = ('test', 'clippy', 'web')
        elif path in shared_paths and not path.startswith(SOURCE):
            # Shared library inputs are web-only; owned source keeps its existing lane rules.
            affected = ('web',)
        elif path.startswith('rendering/avatar-preview/'):
            # The avatar preview is built, packaged and published with the web app
            # (play-artifact.py); no native lane compiles it.
            affected = ('web',)
        elif path.startswith(('rendering/bevy-explorer/source/react-web/',
                              'rendering/bevy-explorer/source/deploy/web/')):
            # These are runtime web assets, not inputs to Cargo's native tests
            # or headless engine. The web producer builds/tests the HUD and bridge.
            affected = ('web',)
        elif path.startswith(SOURCE + 'movement-scene/') or path == SOURCE + 'scripts/scene-export.mjs':
            # The web app exports the movement scene beside the engine, which compiles none of it,
            # with the script that exports the bridge scene; the scene's own checks are the
            # "Movement scene" job.
            affected = ('web',)
        elif path.startswith('rendering/bevy-explorer/source/deploy/headless/'):
            # Launcher/package assembly cannot affect web or graphical/native tests.
            # Keep the headless build/smoke; main also packages all five platforms.
            affected = ('headless',)
        elif path.startswith('apps/bevy-explorer/e2e/'):
            # The end-to-end suite drives a built client; its own workflow (bevy-explorer-e2e.yml)
            # checks it and runs it against the web app this workflow built.
            affected = ()
        elif path.startswith(PLAY_HOST):
            # Sites compiles the /play web host into its image (IMAGES_INPUTS); the Explorer's
            # lanes, its web artifact and the scenes do not read it.
            affected = ()
        elif path.startswith('apps/bevy-explorer/') and path.removeprefix('apps/bevy-explorer/') in APP_INPUTS:
            affected = APP_INPUTS[path.removeprefix('apps/bevy-explorer/')]
        elif path == SOURCE + 'Cargo.lock':
            old, new = locked_packages(base), locked_packages(head)
            affected = (*LANES, 'scenes') if old is not None and old == new else (*LANES, 'native-matrix', 'scenes')
        elif path.startswith('library/protocol/proto/') or (path.startswith(SOURCE) and not platform_input(path)):
            # Linux validates platform-neutral source on PRs; main pushes and ci:macos add Windows and macOS.
            affected = (*LANES, 'scenes')
        else:
            # Source, selector and unknown input changes validate all jobs.
            affected = (*LANES, 'native-matrix', 'scenes')
        for lane in affected:
            selected[lane] = True
        # A fallback web build or removal of prose can validate CI without using a laptop.
        if 'web' in affected and not path.lower().endswith('.md'):
            benchmark = True
        if path.startswith(RELAY_WAKE_INPUTS):
            selected['relay-wake'] = True
        if path.startswith(MOVEMENT_SCENE_INPUTS):
            selected['movement-scene'] = True
    names = [name for name, enabled in selected.items() if enabled]
    return {**selected, 'benchmark': benchmark, 'base': base,
            'reason': 'Selected: ' + ', '.join(names) if names else 'Inputs unchanged; integrity checks only'}


def plan(event, base, head, repo):
    if event == 'workflow_dispatch':
        return full_selection('Manual full run')
    try:
        if event == 'push':
            baselines = main_baselines(repo)
            selections = {}
            result = {}
            for lane in LANES:
                previous = baselines.get(lane)
                if previous not in selections:
                    selections[previous] = select(previous, head) if previous else full_selection('Missing lane baseline')
                result[lane] = selections[previous][lane]
            result['native-matrix'] = result['test']
            result['relay-wake'] = selections[baselines.get('web')]['relay-wake']
            result['movement-scene'] = selections[baselines.get('web')]['movement-scene']
            result['reason'] = 'Compared each job with its latest successful main execution'
            return result
        if event not in ('pull_request', 'local'):
            raise ValueError('Unknown event')
        return select(base, head)
    except _artifact.shared_inputs.ManifestError as exc:
        print(_artifact.shared_inputs.validation_message(exc), file=sys.stderr)
        raise
    except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError) as exc:
        print(f'Conservative full build: {exc}')
        return full_selection('Comparison unavailable; full run')


def pin_names(paths):
    """The patched sources whose pin file, patches/<name>/source.toml, is among the paths."""
    pin = re.compile(re.escape(PATCHES) + r'/([A-Za-z0-9_.-]+)/source\.toml')
    return sorted({match.group(1) for match in map(pin.fullmatch, paths) if match})


def guards_plan(event, base, head):
    """The online guards of the `source` job that a change needs. `pins`: the patched sources whose
    source.toml the change adds or edits; each is then proved to be on the ref it names.
    `verify`: the patched sources to rebuild from their upstream commit and patch series, which
    proves the `tree` and the `rev` that Cargo takes: each source with a change under
    patches/<name>/, and every source when the tool that rebuilds them changes.
    `provenance`: whether the change touches an in-tree crate or the tools that prove them against
    their public repositories. Without a comparison every guard runs; the daily upstream workflow
    runs them for the whole tree."""
    sources = pin_names(git('ls-files', '--', PATCHES).splitlines())
    try:
        if event not in ('push', 'pull_request', 'local'):
            raise ValueError('No comparison for this event')
        ensure_commit(base)
        ensure_commit(head)
        pins = pin_names(git('diff', '--name-only', '--no-renames', '--diff-filter=d', '-z', base, head, '--', PATCHES).split('\0'))
        changed = git('diff', '--name-only', '--no-renames', '-z', base, head, '--', PATCHES, PATCH_TOOL).split('\0')
        touched = {path.removeprefix(PATCHES + '/').split('/', 1)[0] for path in changed if path.startswith(PATCHES + '/')}
        verify = sources if PATCH_TOOL in changed else [name for name in sources if name in touched]
        provenance = bool(git('diff', '--name-only', '--no-renames', '-z', base, head, '--', *PROVENANCE_INPUTS).strip('\0'))
        reason = (f'{len(pins)} changed pin(s) to prove on their refs; {len(verify)} patch series to prove; '
                  f'in-tree crates {"changed" if provenance else "unchanged"}')
    except (OSError, ValueError, subprocess.SubprocessError) as exc:
        print(f'Every online guard runs: {exc}')
        pins = verify = sources
        provenance, reason = True, 'Comparison unavailable; every online source guard runs'
    return {'pins': ' '.join(pins), 'verify': ' '.join(verify), 'provenance': provenance, 'reason': reason}


def scenes_plan(event, base, head):
    if event == 'workflow_dispatch':
        return {'scenes': True, 'sha': head, 'reason': 'Manual or nightly graphical run'}
    try:
        if event not in ('push', 'pull_request', 'local'):
            raise ValueError('Unknown graphical event')
        selected = select(base, head)
        return {'scenes': selected['scenes'], 'sha': head, 'reason': selected['reason']}
    except _artifact.shared_inputs.ManifestError as exc:
        print(_artifact.shared_inputs.validation_message(exc), file=sys.stderr)
        raise
    except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError) as exc:
        print(f'Conservative graphical run: {exc}')
        return {'scenes': True, 'sha': head, 'reason': 'Comparison unavailable; run graphical tests'}


def scene_suite(suite):
    """The --test_scenes argument: each scene's parcel, then the failures it allows."""
    scenes = []
    for line in (ROOT / SCENE_SUITE).read_text().splitlines():
        if not line or line.startswith('#'):
            continue
        parcel, *allowed = line.split('/')
        if (not re.fullmatch(r'-?[0-9]+,-?[0-9]+', parcel) or ';' in line
                or any(not name or name != name.strip() for name in allowed)):
            raise ValueError(f'Malformed scene suite line: {line!r}')
        scenes.append(line)
    if suite == 'snapshots':
        scenes = [scene for scene in scenes if scene.split('/')[0] in SNAPSHOT_SCENES]
    if not scenes:
        raise ValueError(f'Empty {suite} scene suite')
    return ';'.join(scenes)


def unescape(text):
    """The text of a Rust `{:?}` string literal body."""
    escapes = {'n': '\n', 'r': '\r', 't': '\t', '0': '\0'}
    return re.sub(r'\\u\{([0-9a-fA-F]+)\}|\\(.)',
                  lambda m: chr(int(m[1], 16)) if m[1] else escapes.get(m[2], m[2]), text)


def scene_summary(suite, outcome, log):
    """One step-summary line: assertion counts, failures the suite does not list, listed ones
    that pass again, and that acceptance stays open while any failure is listed."""
    log = re.sub(r'\x1b\[[0-9;]*[A-Za-z]', '', log)
    verdicts = re.findall(r'automatic_testing: test .*: (true|false) \[[0-9]+ remaining\]', log)
    passed, failed = verdicts.count('true'), verdicts.count('false')
    # The runner prints its failure block only when it reaches the end of the suite. The block
    # omits failures from scenes outside the suite, which the runner discards.
    finished = 'all tests passed!' in log or 'some tests failed:' in log
    failures = {(parcel, unescape(name)): expected == 'true' for parcel, name, expected in
                re.findall(r'"\[\((-?[0-9]+,-?[0-9]+)\) : (.*)\]",\n\s*".*",\n\s*(true|false),', log)}
    listed = {(scene.split('/')[0], name) for scene in scene_suite(suite).split(';')
              for name in scene.split('/')[1:]}
    unexpected = sorted(f'({parcel}) {name}' for (parcel, name), expected in failures.items() if not expected)
    stale = sorted(f'({parcel}) {name}' for parcel, name in listed - failures.keys()) if finished else []
    discarded = failed - len(failures) if finished else 0
    text = (f'Graphical scene tests ({suite}): **{outcome}**. '
            f'{passed} assertion{"s" if passed != 1 else ""} passed, {failed - discarded} failed')
    if not verdicts:
        text += '; no assertion ran, see the scene-test log artifact'
    elif not finished:
        text += f'; the run stopped before its end, so which failures `{SCENE_SUITE}` lists is not determined'
    elif failed - discarded:
        text += f'; {len(failures) - len(unexpected)} of them are listed in `{SCENE_SUITE}`, so graphical acceptance stays open'
    else:
        text += '; graphical acceptance holds for this suite' if not listed else f'; `{SCENE_SUITE}` still lists failures'
    if discarded:
        text += f'; the runner discarded {discarded} failure{"s" if discarded != 1 else ""} outside the suite'
    if unexpected:
        text += '. Not listed: ' + ', '.join(unexpected)
    if stale:
        text += '. Listed but passing, remove them: ' + ', '.join(stale)
    return text + '. Only the full suite establishes graphical acceptance; see the scene-test log artifact.\n'


def image_matrix(products, with_headless_arm64=False):
    return {'include': [
        {'product': product, 'arch': arch, 'runner': 'ubuntu-26.04' + ('-arm' if arch == 'arm64' else '')}
        for product in products
        for arch in (('amd64', 'arm64') if product == 'web' or (product == 'headless' and with_headless_arm64)
                     else ('amd64',))]}


def consumer_ready(jobs, consumer):
    expected = IMAGES_JOBS if consumer == 'images' else HEADLESS_JOBS
    optional = set() if consumer == 'images' else HEADLESS_OPTIONAL_JOBS
    prefix = 'APIs + Sites / build (' if consumer == 'images' else 'Headless packages / build ('
    selected = [job for job in jobs if job['name'].startswith(prefix)]
    if not selected or all(job['conclusion'] == 'skipped' for job in selected):
        return False
    names = [job['name'] for job in selected]
    if len(set(names)) != len(names) or not expected <= set(names) <= expected | optional:
        raise ValueError(f'Incomplete or duplicate {consumer} build matrix')
    # an optional platform's result never decides publication
    selected = [job for job in selected if job['name'] in expected]
    if consumer == 'headless':
        selected += [job for job in jobs if job['name'] == PRODUCERS['headless']]
        if len(selected) != len(expected) + 1:
            raise ValueError('Missing Linux headless producer')
    if not all(job['status'] == 'completed' and job['conclusion'] == 'success' for job in selected):
        raise ValueError(f'Every {consumer} platform must pass before publication')
    return True


def consumer_changed(base, head, consumer):
    if consumer == 'headless':
        return select(base, head)['headless']
    if consumer != 'images':
        raise ValueError('Unknown publication consumer')
    ensure_commit(base)
    ensure_commit(head)
    return bool(changed_inputs(base, head, IMAGES_INPUTS))


def consumer_plan(event, base, head, repo):
    if event == 'workflow_dispatch':
        return {'images': False, 'reason': 'Manual Explorer run; consumers have their own manual entrypoints'}
    try:
        if event == 'push':
            # Compare against a successful image build, never a canceled push
            # whose changes have not been validated. Pre-migration runs contain
            # no image jobs, so the first coordinated push builds both images.
            base = None
            runs = api(f'repos/{repo}/actions/workflows/bevy-explorer-ci.yml/runs'
                       '?branch=main&status=success&per_page=20')['workflow_runs']
            for run in runs:
                if trusted_run(run, repo) and consumer_ready(run_jobs(repo, run['id']), 'images'):
                    base = run['head_sha']
                    break
        elif event not in ('pull_request', 'local'):
            raise ValueError('Unknown image selection event')
        ensure_commit(base)
        ensure_commit(head)
        changed = changed_inputs(base, head, IMAGES_INPUTS if event == 'push' else IMAGES_PACKAGING)
        return {'images': bool(changed), 'reason': 'Image consumer inputs changed' if changed else 'Image consumer inputs unchanged'}
    except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError) as exc:
        print(f'Conservative image build: {exc}')
        return {'images': True, 'reason': 'Image comparison unavailable; build both architectures'}


def consumer_source(run, repo, consumer):
    ready = consumer_ready(run_jobs(repo, run['id']), consumer)
    if ready:
        if consumer == 'images':
            names = {f'apis-sites-{kind}-{arch}' for kind in ('images', 'producer') for arch in ('amd64', 'arm64')}
        else:
            names = {f'bevy-headless-{platform}-{run["head_sha"]}' for platform in
                     ('linux-x64', 'darwin-x64', 'darwin-arm64', 'win32-x64')}
        # the optional ARM64 package ships when it was built, never holds the others back
        optional = set() if consumer == 'images' else {f'bevy-headless-linux-arm64-{run["head_sha"]}'}
        data = api(f'repos/{repo}/actions/runs/{run["id"]}/artifacts?per_page=100')
        found = [row['name'] for row in data['artifacts']
                 if row['name'] in names | optional and not row['expired']]
        if (data['total_count'] != len(data['artifacts']) or not names <= set(found)
                or len(found) != len(set(found))):
            raise ValueError(f'Missing, expired or duplicate {consumer} artifacts')
    return {'sha': run['head_sha'], 'run_id': str(run['id']), 'attempt': str(run['run_attempt']), 'build': ready,
            'reason': f'{consumer} builds passed' if ready else f'{consumer} builds were not selected'}


def write_outputs(values):
    print(json.dumps(values, indent=2))
    if os.environ.get('GITHUB_OUTPUT'):
        with open(os.environ['GITHUB_OUTPUT'], 'a') as output:
            for key, value in values.items():
                encoded = json.dumps(value, separators=(',', ':')) if not isinstance(value, str) else value
                output.write(f'{key}={encoded}\n')
    if os.environ.get('GITHUB_STEP_SUMMARY'):
        with open(os.environ['GITHUB_STEP_SUMMARY'], 'a') as summary:
            summary.write(f"Explorer CI: {values['reason']}.\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('command', choices=('plan', 'source', 'scenes-plan', 'consumer-plan', 'guards-plan',
                                            'scene-suite', 'scene-summary'))
    parser.add_argument('--consumer', choices=('images', 'headless'))
    parser.add_argument('--base', default=os.environ.get('BASE_SHA', ''))
    parser.add_argument('--head', default=os.environ.get('GITHUB_SHA', 'HEAD'))
    parser.add_argument('--suite', choices=('full', 'snapshots'), default='full')
    parser.add_argument('--outcome', default='')
    parser.add_argument('--log', default='scene-tests.log')
    args = parser.parse_args()
    if args.command == 'scene-suite':
        print(scene_suite(args.suite))
        return
    if args.command == 'scene-summary':
        log = Path(args.log).read_text() if Path(args.log).exists() else ''
        print(scene_summary(args.suite, args.outcome, log), end='')
        return
    if args.command != 'source':
        head = git('rev-parse', args.head).strip()
        event = os.environ.get('GITHUB_EVENT_NAME', 'local')
        base = args.base
        if event == 'pull_request':
            base = tested_base(head, event_pr_head(), args.base)
            print(f'Comparing with {base} (BASE_SHA {args.base or "unset"})')
        if args.command == 'consumer-plan':
            write_outputs(consumer_plan(event, base, head, os.environ.get('GH_REPO', '')))
            return
        if args.command == 'guards-plan':
            write_outputs(guards_plan(event, base, head))
            return
        result = (scenes_plan(event, base, head) if args.command == 'scenes-plan' else
                  plan(event, base, head, os.environ.get('GH_REPO', '')))
        if args.command == 'plan' and event == 'pull_request':
            result = hold_for_draft(result, event_pull_request())
        write_outputs(result)
    else:
        repo, run_id = os.environ['GH_REPO'], os.environ['SOURCE_RUN']
        if not re.fullmatch(r'[0-9]+', run_id):
            raise ValueError('Invalid run ID')
        run = api(f'repos/{repo}/actions/runs/{run_id}')
        if not trusted_run(run, repo):
            raise ValueError('Source must be a successful main Explorer CI run in this repository')
        if args.consumer:
            write_outputs(consumer_source(run, repo, args.consumer))
            return
        jobs = run_jobs(repo, run_id)
        products = produced_artifacts(jobs)
        values = {'sha': run['head_sha'], 'run_id': run_id, 'build': bool(products), 'products': products,
                  'headless-arm64': 'headless' in products and headless_arm64(jobs)}
        write_outputs({**values, 'build-matrix': image_matrix(products, values['headless-arm64']),
                       'reason': 'Build images from successful producers: ' + ', '.join(products) if products else
                       'Both producers explicitly skipped; image tags stay unchanged'})


if __name__ == '__main__':
    main()
