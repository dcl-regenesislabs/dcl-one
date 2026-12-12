"""Tests for tooling/bevy-test-bin.py."""
import importlib.util
import json
import os
from pathlib import Path
import stat
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location('bevy_test_bin', ROOT / 'tooling/bevy-test-bin.py')
mod = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(mod)


class BevyTestBinTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name).resolve()
        self.crate_dir = self.root / 'crates/common'
        self.crate_dir.mkdir(parents=True)
        self.manifest = self.crate_dir / 'Cargo.toml'
        self.manifest.write_text('[package]\nname = "common"\n')
        self.bin = self.root / 'target/ci-test/deps/common-0123456789abcdef'
        self.bin.parent.mkdir(parents=True)
        self.bin.write_text(
            f'#!{sys.executable}\n'
            'import json, os, sys\n'
            'print(json.dumps({"cwd": os.getcwd(), "manifest_dir": os.environ.get("CARGO_MANIFEST_DIR"), "argv": sys.argv[1:]}))\n'
        )
        self.bin.chmod(self.bin.stat().st_mode | stat.S_IXUSR)
        self.log = self.root / 'native-tests.jsonl'

    def write_messages(self, *messages):
        self.log.write_text('\n'.join(json.dumps(m) for m in messages) + '\n', encoding='utf-8')

    def artifact(self, name='common', kind=('lib',), test=True, executable=None, manifest_path=None):
        return {
            'reason': 'compiler-artifact',
            'manifest_path': str(manifest_path or self.manifest),
            'target': {'name': name, 'kind': list(kind)},
            'profile': {'test': test},
            'executable': str(executable) if executable is not None else str(self.bin),
        }

    def test_resolves_unique_lib_test_and_ignores_non_test_or_bin_targets(self):
        other = self.root / 'target/ci-test/deps/common-bin'
        other.write_text('x')
        self.write_messages(
            {'reason': 'build-script-executed', 'out_dir': '/tmp/out'},
            self.artifact(name='common', kind=('lib',), test=False, executable=None),
            self.artifact(name='common', kind=('bin',), test=True, executable=other),
            self.artifact(name='visuals', kind=('lib',), test=True, executable=other),
            self.artifact(name='common', kind=('lib',), test=True, executable=self.bin),
            # Duplicate identical entry (e.g. re-emitted) deduplicates cleanly.
            self.artifact(name='common', kind=('lib',), test=True, executable=self.bin),
        )
        exe, manifest_dir = mod.resolve_lib_test(self.log, 'common')
        self.assertEqual(exe, self.bin)
        self.assertEqual(manifest_dir, self.crate_dir)

    def test_fails_closed_when_missing_ambiguous_or_absent_on_disk(self):
        self.write_messages(self.artifact(name='visuals'))
        with self.assertRaisesRegex(ValueError, 'No compiled lib test binary'):
            mod.resolve_lib_test(self.log, 'common')

        second = self.root / 'target/ci-test/deps/common-fedcba9876543210'
        second.write_text('x')
        self.write_messages(self.artifact(executable=self.bin), self.artifact(executable=second))
        with self.assertRaisesRegex(ValueError, 'Multiple lib test binaries'):
            mod.resolve_lib_test(self.log, 'common')

        missing = self.root / 'target/ci-test/deps/missing'
        self.write_messages(self.artifact(executable=missing))
        with self.assertRaisesRegex(ValueError, 'missing on disk'):
            mod.resolve_lib_test(self.log, 'common')

    def test_main_runs_binary_in_manifest_dir_and_strips_cargo_separator(self):
        if os.name == 'nt':
            self.skipTest('POSIX shebang fixture')
        self.write_messages(self.artifact())
        import io
        from unittest.mock import patch
        # Capture via subprocess directly so we see the child's stdout.
        import subprocess
        result = subprocess.run(
            [sys.executable, str(ROOT / 'tooling/bevy-test-bin.py'), str(self.log), 'common',
             'gateway::gateway_tests::gateway_routes_match_deployment', '--', '--ignored', '--exact'],
            capture_output=True, text=True, check=True,
        )
        payload = json.loads(result.stdout)
        self.assertEqual(Path(payload['cwd']).resolve(), self.crate_dir)
        self.assertEqual(Path(payload['manifest_dir']).resolve(), self.crate_dir)
        self.assertEqual(
            payload['argv'],
            ['gateway::gateway_tests::gateway_routes_match_deployment', '--ignored', '--exact'],
        )


if __name__ == '__main__':
    unittest.main()
