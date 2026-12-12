"""Tests for tooling/run-unittest-parallel.py."""
import importlib.util
from pathlib import Path
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location('run_unittest_parallel', ROOT / 'tooling/run-unittest-parallel.py')
mod = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(mod)


class RunUnittestParallelTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.dir = Path(self.tmp.name)

    def write(self, name, body):
        (self.dir / name).write_text(body, encoding='utf-8')

    def test_runs_matching_modules_in_parallel_and_deduplicates_patterns(self):
        self.write('test_alpha.py', 'import unittest\nclass A(unittest.TestCase):\n def test_ok(self): pass\n')
        self.write('test_beta.py', 'import unittest\nclass B(unittest.TestCase):\n def test_ok(self): pass\n')
        self.assertEqual(
            mod.main(['-s', str(self.dir), '-p', 'test_alpha.py', '-p', 'test_*.py', '-j', '2']),
            0,
        )

    def test_fails_closed_on_missing_pattern_zero_tests_or_test_failure(self):
        self.write('test_empty.py', '# no TestCase classes here\n')
        self.assertEqual(mod.main(['-s', str(self.dir), '-p', 'test_missing_*.py']), 1)
        self.assertEqual(mod.main(['-s', str(self.dir), '-p', 'test_empty.py']), 1)
        self.write('test_fail.py', 'import unittest\nclass F(unittest.TestCase):\n def test_bad(self): self.fail("boom")\n')
        self.assertEqual(mod.main(['-s', str(self.dir), '-p', 'test_fail.py']), 1)


    def test_discovers_nested_subpackages_like_unittest_discover(self):
        sub = self.dir / 'nested'
        sub.mkdir()
        (sub / '__init__.py').write_text('', encoding='utf-8')
        (sub / 'test_sub.py').write_text(
            'import unittest\nclass S(unittest.TestCase):\n def test_ok(self): pass\n',
            encoding='utf-8',
        )
        non_pkg = self.dir / 'not_a_package'
        non_pkg.mkdir()
        (non_pkg / 'test_ignored.py').write_text('raise RuntimeError("must not run")\n', encoding='utf-8')
        files = mod.discover_files(self.dir, ['test_*.py'])
        self.assertEqual([p.name for p in files], ['test_sub.py'])
        self.assertEqual(mod.main(['-s', str(self.dir), '-p', 'test_*.py', '-j', '2']), 0)


if __name__ == '__main__':
    unittest.main()
