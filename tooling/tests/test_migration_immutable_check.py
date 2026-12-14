"""A step under schemas/migrations/ that the base has is byte-identical on the branch."""
import contextlib
import importlib.util
import io
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

SPEC = importlib.util.spec_from_file_location(
    'migration_immutable_check', Path(__file__).parents[1] / 'migration-immutable-check.py')
check = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(check)

STEP = 'schemas/migrations/0001_a.sql'
OTHER = 'schemas/migrations/0002_b.sql'
# No identity, signing or hooks from the machine's configuration.
GIT_ENV = {
    'GIT_CONFIG_GLOBAL': os.devnull, 'GIT_CONFIG_SYSTEM': os.devnull, 'GIT_CONFIG_NOSYSTEM': '1',
    'GIT_AUTHOR_NAME': 'test', 'GIT_AUTHOR_EMAIL': 'test@example.com',
    'GIT_COMMITTER_NAME': 'test', 'GIT_COMMITTER_EMAIL': 'test@example.com',
}


def git(root, *args):
    env = {key: value for key, value in os.environ.items() if not key.startswith('GIT_')}
    subprocess.run(['git', '-C', str(root), '-c', 'commit.gpgsign=false', *args],
                   check=True, capture_output=True, env={**env, **GIT_ENV})


def write(root, rel, data):
    path = root / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)


def commit(root, message):
    git(root, 'add', '-A')
    git(root, 'commit', '--allow-empty', '-m', message)


class MigrationImmutableCheck(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        git(self.root, 'init', '-b', 'main')
        write(self.root, STEP, b'CREATE TABLE a.t ();\n')
        write(self.root, OTHER, b'CREATE TABLE a.u ();\n')
        write(self.root, 'schemas/00_all.sql', b'-- fresh\n')
        commit(self.root, 'base')
        git(self.root, 'checkout', '-b', 'branch')

    def run_main(self, *args, env=None):
        err = io.StringIO()
        environ = {key: value for key, value in os.environ.items() if key != check.BASE_ENV}
        with mock.patch.object(sys, 'argv', ['check', '--root', str(self.root), *args]), \
                mock.patch.dict(os.environ, {**environ, **(env or {})}, clear=True), \
                contextlib.redirect_stderr(err):
            code = check.main()
        return code, err.getvalue()

    def test_an_unchanged_tree_passes(self):
        self.assertEqual(check.problems(self.root, 'main'), [])

    def test_an_added_step_passes_committed_or_not(self):
        write(self.root, 'schemas/migrations/0003_c.sql', b'CREATE TABLE a.v ();\n')
        self.assertEqual(check.problems(self.root, 'main'), [])
        commit(self.root, 'add a step')
        self.assertEqual(check.problems(self.root, 'main'), [])

    def test_a_change_outside_the_steps_passes(self):
        write(self.root, 'schemas/00_all.sql', b'-- fresh, edited\n')
        commit(self.root, 'edit the fresh schema')
        self.assertEqual(check.problems(self.root, 'main'), [])

    def test_a_committed_edit_fails_and_names_the_step(self):
        write(self.root, STEP, b'CREATE TABLE a.t (x int);\n')
        commit(self.root, 'edit a step')
        out = check.problems(self.root, 'main')
        self.assertEqual(len(out), 1)
        self.assertTrue(out[0].startswith(f'{STEP}: modified'), out)

    def test_an_uncommitted_edit_fails(self):
        write(self.root, STEP, b'CREATE TABLE a.t ();\n-- note\n')
        self.assertTrue(check.problems(self.root, 'main')[0].startswith(f'{STEP}: modified'))

    def test_a_line_ending_change_fails(self):
        write(self.root, STEP, b'CREATE TABLE a.t ();\r\n')
        self.assertTrue(check.problems(self.root, 'main')[0].startswith(f'{STEP}: modified'))

    def test_a_deleted_step_fails(self):
        (self.root / OTHER).unlink()
        commit(self.root, 'delete a step')
        out = check.problems(self.root, 'main')
        self.assertEqual(len(out), 1)
        self.assertTrue(out[0].startswith(f'{OTHER}: deleted'), out)

    def test_a_renamed_step_fails_as_deleted(self):
        git(self.root, 'mv', OTHER, 'schemas/migrations/0009_b.sql')
        commit(self.root, 'rename a step')
        self.assertTrue(check.problems(self.root, 'main')[0].startswith(f'{OTHER}: deleted'))

    def test_every_changed_step_is_listed(self):
        write(self.root, STEP, b'x\n')
        (self.root / OTHER).unlink()
        self.assertEqual([line.split(':')[0] for line in check.problems(self.root, 'main')], [STEP, OTHER])

    def test_steps_are_those_of_the_merge_base_not_the_tip_of_the_base(self):
        git(self.root, 'checkout', 'main')
        write(self.root, 'schemas/migrations/0003_main.sql', b'CREATE TABLE a.w ();\n')
        write(self.root, STEP, b'edited on main\n')
        commit(self.root, 'main moves on')
        git(self.root, 'checkout', 'branch')
        self.assertEqual(check.problems(self.root, 'main'), [])

    def test_a_missing_base_fails_unless_allowed(self):
        code, err = self.run_main('--base', 'origin/absent')
        self.assertEqual(code, 1)
        self.assertIn("base 'origin/absent' is not available", err)
        code, err = self.run_main('--base', 'origin/absent', '--allow-missing-base')
        self.assertEqual(code, 0)
        self.assertIn('nothing checked', err)

    def test_a_pass_that_checked_nothing_can_have_its_own_code(self):
        code, _ = self.run_main('--base', 'origin/absent', '--allow-missing-base', '--unchecked-exit', '75')
        self.assertEqual(code, 75)
        code, _ = self.run_main('--base', 'main', '--allow-missing-base', '--unchecked-exit', '75')
        self.assertEqual(code, 0, 'a base that resolves is checked')

    def test_a_mode_only_change_passes(self):
        # The migration runner records the digest of the step's text, not its mode.
        (self.root / STEP).chmod(0o755)
        commit(self.root, 'mode')
        self.assertEqual(check.problems(self.root, 'main'), [])

    def test_allowing_a_missing_base_does_not_hide_an_edit(self):
        write(self.root, STEP, b'x\n')
        code, err = self.run_main('--base', 'main', '--allow-missing-base')
        self.assertEqual(code, 1)
        self.assertIn(f'{STEP}: modified', err)

    def test_a_hook_s_repository_variables_do_not_move_the_check(self):
        elsewhere = tempfile.TemporaryDirectory()
        self.addCleanup(elsewhere.cleanup)
        git(Path(elsewhere.name), 'init', '-b', 'main')
        write(self.root, STEP, b'x\n')
        code, err = self.run_main('--base', 'main', env={'GIT_DIR': str(Path(elsewhere.name) / '.git')})
        self.assertEqual(code, 1)
        self.assertIn(f'{STEP}: modified', err)

    def test_the_base_defaults_to_origin_main_and_reads_the_environment(self):
        code, err = self.run_main()
        self.assertEqual(code, 1)
        self.assertIn("base 'origin/main'", err)
        self.assertEqual(self.run_main(env={check.BASE_ENV: 'main'}), (0, ''))
        write(self.root, STEP, b'x\n')
        self.assertEqual(self.run_main(env={check.BASE_ENV: 'main'})[0], 1)
        self.assertEqual(self.run_main('--base', 'HEAD', env={check.BASE_ENV: 'absent'})[0], 1)


if __name__ == '__main__':
    unittest.main()
