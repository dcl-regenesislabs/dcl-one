#!/usr/bin/env python3
"""Run the GitHub workflows' checks locally, on exactly the content being committed or pushed.

  python3 tooling/ci-local.py install      make pre-commit and pre-push the git hooks of every worktree
  python3 tooling/ci-local.py pre-commit   fast checks on the staged tree
  python3 tooling/ci-local.py pre-push     every triggered workflow job on each pushed commit
  python3 tooling/ci-local.py run [REV]    the pre-push checks on REV (default HEAD), without pushing

Checks run in a detached worktree under .cache/ci-local/tree, so unstaged edits in the
main checkout never leak in, and its Rust target, node_modules and dev database persist
between runs. The Nix shell environment is cached per flake.lock/toolchain, and a step
that passed on a tree is not repeated for that tree. Workflow path filters are read from
.github/workflows, so a workflow GitHub would skip is skipped here too. Without Nix
(e.g. Windows) the steps whose tools are on PATH run and the rest are reported skipped.
CI_LOCAL_SKIP=1 skips the hooks' checks; pre-push still uploads the Git LFS objects, which
`git push --no-verify` skips too.
"""
import contextlib
import errno
import fnmatch
import hashlib
import importlib.util
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[1]
STATE = ROOT / '.cache/ci-local'
TREE = STATE / 'tree'
ZERO = '0' * 40
NODE_CRATES = ('--workspace --exclude dcl-scene-cli --exclude dcl-scene-authoring --exclude dcl-scene-build '
               '--exclude dcl-preview-tunnel --exclude dcl-preview-tunnel-protocol')
SHELL_INPUTS = ('flake.nix', 'flake.lock', 'services/catalyst/rust-toolchain.toml', 'infra/dev/shell-hook.sh')
LINUX = platform.system() == 'Linux'
WINDOWS = os.name == 'nt'
_paths_spec = importlib.util.spec_from_file_location('ci_paths', Path(__file__).with_name('ci_paths.py'))
paths = importlib.util.module_from_spec(_paths_spec)
_paths_spec.loader.exec_module(paths)
glob_regex = paths.glob_regex
matching_paths = paths.matching_paths
non_documentation = paths.non_documentation


def git(*args, cwd=None, env=None, check=True, input=None):
    result = subprocess.run(['git', *args], cwd=cwd or ROOT, env=env, input=input, capture_output=True, text=True)
    if check and result.returncode:
        sys.exit(f'git {" ".join(args)} failed:\n{result.stderr}')
    return result.stdout.strip()


def clean_env():
    """What a hook's git sets (GIT_DIR, GIT_INDEX_FILE, GIT_EXEC_PATH, ...) must not reach the worktree's commands."""
    return {k: v for k, v in os.environ.items()
            if not k.startswith('GIT_') or k.startswith('GIT_LFS_')
            or k in ('GIT_CONFIG_GLOBAL', 'GIT_CONFIG_SYSTEM', 'GIT_CONFIG_NOSYSTEM')}


def workflow_paths(name, event='pull_request', source=None):
    """The `paths:` list of a workflow's event (as checked out for the run), or None when it runs on every change."""
    source = source or (TREE if (TREE / '.github/workflows' / name).exists() else ROOT)
    if name in ('apis-sites-images.yml', 'bevy-explorer-headless.yml'):
        spec = importlib.util.spec_from_file_location('bevy_selection', source / 'tooling/bevy-ci.py')
        selection = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(selection)
        if name == 'apis-sites-images.yml':
            return list(selection.IMAGES_INPUTS)
        return ['.cargo/**', 'rust-toolchain*',
                'rendering/bevy-explorer/source/.cargo/**', 'rendering/bevy-explorer/source/build.rs',
                'rendering/bevy-explorer/source/src/**', 'rendering/bevy-explorer/source/crates/**',
                'rendering/bevy-explorer/source/Cargo.*', 'rendering/bevy-explorer/source/deploy/headless/**',
                'rendering/bevy-explorer/vendor/**',
                'apps/bevy-explorer/build-headless.py', 'apps/bevy-explorer/headless-packages.py',
                'apps/bevy-explorer/install-*.py', 'apps/bevy-explorer/prepare-native-cache.py',
                '.github/workflows/bevy-explorer-headless*.yml', 'tooling/ci-publication.py']
    lines = (source / '.github/workflows' / name).read_text().splitlines()
    paths, section = None, None
    for line in lines:
        stripped = line.strip()
        indent = len(line) - len(line.lstrip())
        if indent == 2 and stripped.endswith(':'):
            section = stripped[:-1]
        elif section == event and stripped == 'paths:':
            paths = []
        elif paths is not None and section == event and stripped.startswith('- '):
            paths.append(stripped[2:].strip('\'"'))
        elif stripped and indent == 0:
            section = None
    return paths


def triggered(name, changed, event='pull_request'):
    paths = workflow_paths(name, event)
    if paths is None:
        return True
    matched = matching_paths(changed, paths)
    if name == 'apis-sites-images.yml':
        matched = non_documentation(matched)
    return bool(matched)


def touches(changed, *patterns):
    return any(fnmatch.fnmatch(f, p) for f in changed for p in patterns)


class Step:
    # unchecked: an exit code meaning the step passed having checked nothing; it is not cached.
    def __init__(self, name, command, nix=True, tools=(), unchecked=None):
        self.name, self.command, self.nix, self.tools = name, command, nix, tools
        self.unchecked = unchecked


# The Sites /play web host: a package of its own that Sites compiles, which also runs library/shop's and
# library/web-core's tests (web_steps).
PLAY_HOST = 'apps/bevy-explorer/src/play'


def web_steps(changed_play=True):
    install = Step('web install', f'pnpm --dir {PLAY_HOST} install --frozen-lockfile --prefer-offline && '
                   'pnpm --dir apps/sites install --frozen-lockfile --prefer-offline', tools=('pnpm',))
    steps = [install]
    if changed_play:
        steps.append(Step('/play web host unit tests', f'pnpm --dir {PLAY_HOST} test', tools=('pnpm',)))
    steps.append(Step('sites unit tests', 'pnpm --dir apps/sites test', tools=('pnpm',)))
    return steps


# Without Nix, the steps that need the dev shell (Python 3.11+, bash 4+) are skipped rather than failed.
STRUCTURE = [Step('ownership catalogue', 'python3 tooling/owners.py --check', tools=('python3',)),
             Step('module layers', 'bash services/catalyst/scripts/check-module-dag.sh', tools=('nix',))]
# Pre-push only: it reads the merge base of HEAD, which the worktree holds only for a pushed commit.
# A clone without origin/main checks nothing here, and that pass is not cached, so a run after a fetch
# checks; structure.yml always has its base.
UNCHECKED = 75
MIGRATION_STEPS = Step('migration steps', 'python3 tooling/migration-immutable-check.py --allow-missing-base '
                       f'--unchecked-exit {UNCHECKED}', tools=('python3',), unchecked=UNCHECKED)
# The nix shell's prebuilt V8 for catalyst's pin (flake.nix); left unset outside it.
CATALYST_V8 = '{ [ -z "${CATALYST_RUSTY_V8_ARCHIVE:-}" ] || export RUSTY_V8_ARCHIVE="$CATALYST_RUSTY_V8_ARCHIVE"; }'
# The development workflow's unused-dependency check, from the flake's nixpkgs.
MACHETE = ('nix build --inputs-from . nixpkgs#cargo-machete -o .cache/cargo-machete && '
           '.cache/cargo-machete/bin/cargo-machete services/catalyst library/dcl-* apps/dcl-scene-cli')
# sdk.yml's check for the scene CLI alone.
SCENE_CLI_MACHETE = ('nix build --inputs-from . nixpkgs#cargo-machete -o .cache/cargo-machete && '
                     '.cache/cargo-machete/bin/cargo-machete apps/dcl-scene-cli')
TOOLING_TESTS = Step('tooling tests', 'python3 -m unittest discover -s tooling/tests', tools=('nix',))
# The Changes job runs these on every pull request.
WORKFLOW_TESTS = Step('workflow tests', 'python3 -m unittest tooling.tests.test_dev_workflow tooling.tests.test_ci_local '
                      'tooling.tests.test_ui_gallery_receipt.WorkflowTest tooling.tests.test_image_cache.CompileWorkflowTest',
                      tools=('nix',))


# What the /play web host (PLAY_HOST) builds from. Its `@dcl/one-ui` root import reaches every shared
# component and foundation, and its Sites chrome imports reach the rest of library/ui/apps/sites;
# tooling/tests/test_ci_local.py checks that every library/ui module either imports falls under one of these.
PLAY_SOURCES = (f'{PLAY_HOST}/*', 'library/catalyst-api/*', 'library/shop/*', 'library/web-core/*',
               'library/explorer-core/*', 'apps/sites/src/features/shop/market/lib/*',
               'apps/sites/src/features/shop/discovery/*', 'apps/sites/src/features/shop/names/reads.ts',
               'apps/sites/src/features/test-utils/browser/*',
               'library/ui/index.ts', 'library/ui/components/*', 'library/ui/foundations/*', 'library/ui/hooks/*',
               'library/ui/apps/hud/*', 'library/ui/apps/shop/*', 'library/ui/apps/sites/*',
               'library/ui/figma/review/scripts/*')


def pre_commit_steps(changed):
    steps = [*STRUCTURE, WORKFLOW_TESTS]
    if touches(changed, 'tooling/*', 'flake.*', 'infra/dev/*'):
        steps.append(TOOLING_TESTS)
    if touches(changed, 'infra/gateway/*', '.github/workflows/gateway-images.yml'):
        steps.append(Step('gateway configuration', 'python3 -m unittest discover -s infra/gateway/tests',
                          tools=('python3',)))
    if touches(changed, 'services/catalyst/*', 'schemas/*', 'apps/dcl-scene-cli/*', 'library/*', '.cargo/*'):
        steps.append(Step('cargo check (node)', f'cd services/catalyst && {CATALYST_V8} && cargo check --locked {NODE_CRATES} --all-targets',
                          tools=('cargo',)))
    if touches(changed, 'apps/dcl-scene-cli/*', 'library/*', '.cargo/*'):
        steps.append(Step('cargo check (sdk)', 'cd services/catalyst && cargo check --locked -p dcl-scene-cli --all-targets',
                          tools=('cargo',)))
    if touches(changed, *PLAY_SOURCES):
        steps += web_steps()
    elif touches(changed, 'apps/sites/*', 'library/ui/*'):
        steps += web_steps(changed_play=False)
    return steps


def image_system():
    """The Linux system to build production images for: native, or (with CI_LOCAL_IMAGES=1) a remote builder."""
    if LINUX:
        return f'{platform.machine().replace("arm64", "aarch64")}-linux'
    if os.environ.get('CI_LOCAL_IMAGES') != '1':
        return None
    builders = subprocess.run(['nix', 'config', 'show', 'builders'], capture_output=True, text=True).stdout.strip()
    if builders.startswith('@'):
        with contextlib.suppress(OSError):
            builders = Path(builders[1:]).read_text()
    for system in ('aarch64-linux', 'x86_64-linux'):
        if system in builders:
            return system
    return None


def pre_push_steps(changed):
    steps = [*STRUCTURE, MIGRATION_STEPS, WORKFLOW_TESTS]
    # Pull requests run it unfiltered (its CI gate always reports); what it tests is its push.paths.
    development = triggered('development.yml', changed, event='push')
    images = triggered('apis-sites-images.yml', changed)
    gateway = triggered('gateway-images.yml', changed)
    if gateway:
        steps.append(Step('gateway configuration', 'python3 -m unittest discover -s infra/gateway/tests',
                          tools=('python3',)))
        system = image_system()
        if system is None:
            steps.append(Step('gateway image', None))
        else:
            steps.append(Step('gateway image', f'nix build .#packages.{system}.image-gateway '
                              '--out-link .cache/gateway-image -L', tools=('nix',)))
            if LINUX and shutil.which('docker'):
                arch = 'arm64' if platform.machine() in ('aarch64', 'arm64') else 'amd64'
                steps.append(Step('gateway smoke', 'docker load --input .cache/gateway-image && '
                                  'python3 infra/gateway/smoke.py --revision "$(git rev-parse HEAD)" '
                                  f'--arch {arch}', tools=('docker',)))
    # Its full build runs in CI; locally the image's own inputs are checked to evaluate.
    if touches(changed, 'infra/packages/multiplayer.nix', 'infra/packages/default.nix',
               'infra/containers/images.nix', '.github/workflows/multiplayer-images.yml'):
        system = image_system()
        steps.append(Step('multiplayer image', None if system is None else
                          f'nix eval --raw .#packages.{system}.image-multiplayer.drvPath',
                          tools=('nix',)))
    if touches(changed, 'infra/packages/scene-insights.nix', 'infra/packages/default.nix',
               'infra/containers/images.nix', '.github/workflows/scene-insights-images.yml'):
        system = image_system()
        steps.append(Step('scene-insights image', None if system is None else
                          f'nix eval --raw .#packages.{system}.image-scene-insights.drvPath',
                          tools=('nix',)))
    bevy = triggered('bevy-explorer-ci.yml', changed, event='push')
    if bevy:
        steps.append(Step('bevy-explorer formatting', 'cd rendering/bevy-explorer/source && cargo fmt --all -- --check', tools=('cargo',)))
    if development or images or bevy:
        steps.append(TOOLING_TESTS)
    if development:
        steps.append(Step('dev stack smoke', 'bash tooling/dev-smoke.sh', tools=('nix',)))
        steps += web_steps()
        steps.append(Step('catalyst formatting', 'bash tooling/dev-fmt.sh --check', tools=('cargo',)))
        steps.append(Step('catalyst clippy', f'cd services/catalyst && {CATALYST_V8} && cargo clippy --locked '
                          '--workspace --all-targets -- -D warnings', tools=('cargo',)))
        steps.append(Step('catalyst clippy (ts)', f'cd services/catalyst && {CATALYST_V8} && cargo clippy --locked '
                          '--workspace --all-targets --features catalyst/ts -- -D warnings', tools=('cargo',)))
        steps.append(Step('unused dependencies', MACHETE, tools=('nix',)))
        steps.append(Step('rust and sites e2e suites', 'bash tooling/dev-test.sh', tools=('nix',)))
    elif triggered('sdk.yml', changed):
        # the workspace clippy above covers it otherwise
        steps.append(Step('scene cli formatting', 'bash tooling/dev-fmt.sh --check -p dcl-scene-cli',
                          tools=('cargo',)))
        steps.append(Step('scene cli clippy', 'cd services/catalyst && cargo clippy --locked '
                          '-p dcl-scene-cli --all-targets -- -D warnings', tools=('cargo',)))
        steps.append(Step('scene cli unused dependencies', SCENE_CLI_MACHETE, tools=('nix',)))
    if images:
        system = image_system()
        if system is None:
            steps.append(Step('production images', None))
        else:
            native = LINUX and shutil.which('docker')
            apis_link, sites_link = (f'--out-link .cache/images/{n}' if native else '--no-link'
                                    for n in ('apis', 'sites'))
            steps.append(Step(f'packaged docs ({system})',
                              f"nix build 'git+file:.?lfs=1#packages.{system}.sites.docsContent' --no-link -L",
                              tools=('nix',)))
            steps.append(Step(f'Sites toolchain ({system})',
                              f'nix build .#packages.{system}.sites-toolchain --no-link -L',
                              tools=('nix',)))
            steps.append(Step('Sites Explorer artifact', 'python3 tooling/fetch-play.py --production', tools=('python3',)))
            steps.append(Step(f'production images ({system})',
                              f'mkdir -p .cache/images && '
                              f'nix build .#packages.{system}.image-apis {apis_link} -L && '
                              f"PLAY_WEB_DIR=\"$(python3 tooling/fetch-play.py --print-directory)\" "
                              f"nix build --impure 'git+file:.?lfs=1#packages.{system}.image-sites' {sites_link} -L",
                              tools=('nix',)))
            if native:
                steps.append(Step('image smoke', 'for i in apis sites; do docker load --input .cache/images/$i; done && '
                                  'python3 tooling/image-smoke.py --revision "$(git rev-parse HEAD)"', tools=('docker',)))
    return steps


@contextlib.contextmanager
def locked():
    STATE.mkdir(parents=True, exist_ok=True)
    with open(STATE / 'lock', 'w') as handle:
        if WINDOWS:
            import msvcrt
            delay = .1
            announced = False
            while True:
                try:
                    msvcrt.locking(handle.fileno(), msvcrt.LK_NBLCK, 1)
                    break
                except OSError as error:
                    if error.errno not in (errno.EACCES, errno.EAGAIN, errno.EDEADLK):
                        raise
                    if not announced:
                        print('Waiting for another local CI run to finish; Ctrl-C cancels this queued run.', file=sys.stderr)
                        announced = True
                    time.sleep(delay)
                    delay = min(delay * 2, 2)
        else:
            import fcntl
            try:
                fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                print('Waiting for another local CI run to finish; Ctrl-C cancels this queued run.', file=sys.stderr)
                fcntl.flock(handle, fcntl.LOCK_EX)
        yield


def sync_tree(treeish, commit=None):
    """Make the worktree hold exactly `treeish`; ignored build caches survive."""
    env = clean_env()
    if not (TREE / '.git').exists():
        git('worktree', 'prune', env=env)
        git('worktree', 'add', '--detach', '--no-checkout', str(TREE), 'HEAD', env=env)
    if commit:
        git('update-ref', '--no-deref', 'HEAD', commit, cwd=TREE, env=env)
    git('read-tree', '-u', '--reset', treeish, cwd=TREE, env=env)
    git('clean', '-fdq', cwd=TREE, env=env)


def nix_env():
    """A cached `nix print-dev-env` for the worktree's flake inputs, or None without Nix."""
    if not shutil.which('nix'):
        return None
    digest = hashlib.sha256(platform.system().encode())
    for name in SHELL_INPUTS:
        digest.update((TREE / name).read_bytes())
    path = STATE / f'dev-env-{digest.hexdigest()[:16]}.sh'
    if not path.exists():
        print('ci-local: evaluating the development shell (cached until the flake inputs change)')
        result = subprocess.run(['nix', 'print-dev-env'], cwd=TREE, env=clean_env(), capture_output=True, text=True)
        if result.returncode:
            sys.exit(f'nix print-dev-env failed:\n{result.stderr}')
        for old in STATE.glob('dev-env-*.sh'):
            old.unlink()
        path.write_text(result.stdout)
    return path


def run_steps(label, treeish, steps):
    tree = git('rev-parse', f'{treeish}^{{tree}}', cwd=TREE, env=clean_env())
    passed_dir = STATE / 'passed' / tree
    env_file = nix_env()
    env = clean_env()
    env['CI_LOCAL'] = '1'
    failures, skipped, timings = [], [], []
    for step in steps:
        stamp = passed_dir / hashlib.sha256(f'{step.name}\0{step.command}\0{env_file}'.encode()).hexdigest()[:16]
        if step.command is None:
            skipped.append(f'{step.name}: not on Linux; CI_LOCAL_IMAGES=1 builds them on a remote Linux builder')
            continue
        if stamp.exists():
            timings.append((step.name, 'cached'))
            continue
        if env_file is None:
            missing = [t for t in step.tools if not shutil.which(t)]
            if 'nix' in step.tools or missing:
                skipped.append(f'{step.name}: needs {", ".join(missing or ["nix"])}')
                continue
        print(f'\n━━ ci-local {label}: {step.name}', flush=True)
        started = time.monotonic()
        if env_file:
            script = (f'source "{env_file.as_posix()}" >/dev/null; trap \'rm -rf "$NIX_BUILD_TOP"\' EXIT; '
                      f'set -eo pipefail; {step.command}')
            code = subprocess.run(['bash', '-c', script], cwd=TREE, env=env).returncode
        else:
            code = subprocess.run(['bash', '-c', f'set -e; {step.command}'], cwd=TREE, env=env).returncode
        timings.append((step.name, f'{time.monotonic() - started:.0f}s'))
        if step.unchecked is not None and code == step.unchecked:
            skipped.append(f'{step.name}: nothing checked; not cached')
            continue
        if code:
            failures.append(step.name)
            break
        passed_dir.mkdir(parents=True, exist_ok=True)
        stamp.touch()
    print(f'\n━━ ci-local {label} summary')
    for name, took in timings:
        print(f'  {"FAIL" if name in failures else "ok  "} {name} ({took})')
    for reason in skipped:
        print(f'  skip {reason}')
    if failures:
        print(f'  Worktree with the failing content: {TREE}')
    return not failures


def changed_files(*diff_args, env=None):
    return set(filter(None, git('diff', '--name-only', '--no-renames', *diff_args, env=env).splitlines()))


def skipping():
    if os.environ.get('CI_LOCAL_SKIP') != '1':
        return False
    print('ci-local: CI_LOCAL_SKIP=1, checks skipped', file=sys.stderr)
    return True


def pre_commit():
    if skipping():
        return True
    # write-tree/diff use the hook's environment so a partial `git commit <paths>` index is honoured.
    tree = git('write-tree')
    has_head = git('rev-parse', '--verify', '-q', 'HEAD', check=False)
    changed = changed_files('--cached', *(['HEAD'] if has_head else ['4b825dc642cb6eb9a060e54bf8d69288fbee4904']))
    with locked():
        sync_tree(tree)
        ok = run_steps('pre-commit', tree, pre_commit_steps(changed))
    if not ok:
        print('  Bypass (not recommended): CI_LOCAL_SKIP=1 git commit ..., or git commit --no-verify')
    return ok


def changes_for_push(sha, remote_sha):
    env = clean_env()
    changed = set()
    if remote_sha != ZERO:
        changed |= changed_files(remote_sha, sha, env=env)
    base = git('merge-base', sha, 'origin/main', check=False, env=env)
    if base:
        changed |= changed_files(base, sha, env=env)
    elif not changed:
        changed = set(git('ls-tree', '-r', '--name-only', sha, env=env).splitlines())
    return changed


def check_commit(sha, changed, label):
    with locked():
        sync_tree(sha, commit=sha)
        return run_steps(label, sha, pre_push_steps(changed))


def peel(sha):
    """The commit a pushed sha names (an annotated tag's target), or '' for a deletion or a tree or blob tag."""
    return git('rev-parse', '--verify', '-q', f'{sha}^{{commit}}', check=False, env=clean_env())


def pre_push(args):
    updates = sys.stdin.read()
    if not skipping():
        seen = set()
        for line in updates.splitlines():
            _, sha, _, remote_sha = line.split()
            commit = peel(sha)
            if not commit or commit in seen:
                continue
            seen.add(commit)
            if not check_commit(commit, changes_for_push(commit, peel(remote_sha) or ZERO), f'pre-push {commit[:10]}'):
                print('  Bypass (not recommended): CI_LOCAL_SKIP=1 git push ..., which still uploads the Git LFS '
                      'objects that git push --no-verify skips')
                return False
    return subprocess.run(['git', 'lfs', 'pre-push', *args], input=updates, text=True).returncode == 0


MARKER = '# Written by tooling/ci-local.py install, which overwrites this file.'
HOOKS = {'pre-commit': f'#!/bin/sh\n{MARKER}\n[ -f tooling/ci-local.py ] || exit 0\n'
                       'exec python3 tooling/ci-local.py pre-commit\n',
         # The check covers worktrees on older branches too, whose ci-local skips the upload without git-lfs.
         'pre-push': f'#!/bin/sh\n{MARKER}\n'
                     'command -v git-lfs >/dev/null 2>&1 || { echo >&2 "ci-local: git-lfs is not on PATH, '
                     'so this push would not upload its Git LFS objects"; exit 2; }\n'
                     '[ -f tooling/ci-local.py ] || exec git lfs pre-push "$@"\n'
                     'exec python3 tooling/ci-local.py pre-push "$@"\n'}


def is_stock_lfs_hook(path):
    """git-lfs's own hook: whatever its message, line 2 only prints it and exits."""
    if not path.is_file():
        return False
    lines = [line for line in path.read_bytes().decode(errors='replace').splitlines() if line.strip()]
    return (len(lines) == 3 and lines[0] == '#!/bin/sh' and lines[2] == f'git lfs {path.name} "$@"' and re.fullmatch(
        r'command -v git-lfs >/dev/null 2>&1 \|\| \{ (echo >&2 "\\n[^"$`\\]*\\n"|printf >&2 "\\n%s\\n\\n" "[^"$`\\]*"); '
        r'exit 2; \}', lines[1]) is not None)


def hooks_path(*scope, cwd=None):
    return git('config', '-z', *scope, '--get-all', 'core.hooksPath', cwd=cwd, check=False).split('\0')[:-1]


def install():
    # Windows ships a python3 stub that only opens the Store, so run it rather than look it up.
    try:
        usable = subprocess.run(['python3', '-c', ''], capture_output=True).returncode == 0
    except OSError:
        usable = False
    if not usable:
        print('ci-local: the hooks run python3, which does not run here', file=sys.stderr)
        return False
    trees = [Path(line[9:]) for line in git('worktree', 'list', '--porcelain').splitlines()
             if line.startswith('worktree ')]
    # --local skips includes, worktree, global, system and -c values; -z keeps an empty one, which turns hooks off.
    local = hooks_path('--local')
    everywhere = [hooks_path(cwd=tree) for tree in trees if (tree / '.git').exists()]
    if local not in ([], ['.githooks']) or any(values != local for values in everywhere):
        shown = sorted({value for values in everywhere for value in values})
        print(f'ci-local: core.hooksPath is set ({", ".join(map(repr, shown))}), so git runs hooks from there '
              'instead of the repository\'s hooks folder; install changed nothing', file=sys.stderr)
        return False
    hooks = ROOT / git('rev-parse', '--git-common-dir') / 'hooks'
    for name in HOOKS:
        path = hooks / name
        if path.is_symlink() or path.exists() and not (
                path.is_file() and MARKER.encode() in path.read_bytes().split(b'\n')
                or name == 'pre-push' and is_stock_lfs_hook(path)):
            print(f'ci-local: {path} is another hook, so install changed nothing; remove it and run install again',
                  file=sys.stderr)
            return False
    started = []
    if local:
        # Unsetting it swaps each worktree's untracked .githooks, where only git-lfs writes hooks, for the shared folder.
        stopped = [path for tree in trees for path in sorted((tree / '.githooks').glob('*')) if not is_stock_lfs_hook(path)]
        if stopped:
            print(f'ci-local: core.hooksPath is .githooks, and unsetting it would stop git running '
                  f'{", ".join(map(str, stopped))}; install changed nothing. Move them into {hooks} or remove them, '
                  'then run install again', file=sys.stderr)
            return False
        started = [path for path in sorted(hooks.glob('*'))
                   if path.suffix != '.sample' and path.name not in HOOKS and not is_stock_lfs_hook(path)]
        git('config', '--local', '--unset-all', 'core.hooksPath')
    hooks.mkdir(exist_ok=True)
    for name, text in HOOKS.items():
        (hooks / name).write_bytes(text.encode())
        (hooks / name).chmod(0o755)
    print(f'ci-local: pre-commit and pre-push installed in {hooks}. `git lfs install` now stops at this pre-push '
          '(exit 2), so run `git lfs pull` on its own.')
    if started:
        print(f'ci-local: with core.hooksPath unset, git runs these hooks again: {", ".join(map(str, started))}')
    return True


def main():
    command = sys.argv[1] if len(sys.argv) > 1 else ''
    if command == 'install':
        ok = install()
    elif command == 'pre-commit':
        ok = pre_commit()
    elif command == 'pre-push':
        ok = pre_push(sys.argv[2:])
    elif command == 'run':
        sha = git('rev-parse', '--verify', (sys.argv[2] if len(sys.argv) > 2 else 'HEAD') + '^{commit}')
        ok = check_commit(sha, changes_for_push(sha, ZERO), f'run {sha[:10]}')
    else:
        print(__doc__, file=sys.stderr)
        return 2
    return 0 if ok else 1


if __name__ == '__main__':
    sys.exit(main())
