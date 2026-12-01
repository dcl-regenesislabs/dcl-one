"""Tests for tooling/versions-pins.py."""
import importlib.util
from pathlib import Path
import tempfile
import unittest

spec = importlib.util.spec_from_file_location('versions_pins', Path(__file__).resolve().parents[1] / 'versions-pins.py')
pins = importlib.util.module_from_spec(spec)
spec.loader.exec_module(pins)

MANIFEST = {'tools': {
    'rust': {'version': '1.99.1'},
    'nightly': {'version': 'nightly-2026-04-15'},
    'node': {'version': '24.16.0', 'match': 'major'},
    'bindgen': {'version': '0.2.114'},
}}


class Globs(unittest.TestCase):
    def test_segments(self):
        self.assertTrue(pins.glob_regex('.github/workflows/*.yml').match('.github/workflows/structure.yml'))
        self.assertFalse(pins.glob_regex('.github/workflows/*.yml').match('.github/workflows/x/structure.yml'))
        self.assertTrue(pins.glob_regex('**/package.json').match('package.json'))
        self.assertTrue(pins.glob_regex('**/package.json').match('apps/ui3/package.json'))
        self.assertTrue(pins.glob_regex('**/fixtures/**').match('library/ui/test/fixtures/library/package.json'))
        self.assertFalse(pins.glob_regex('**/Makefile').match('apps/Makefile.inc'))


class Agreement(unittest.TestCase):
    def test_exact_and_shorter(self):
        self.assertTrue(pins.agrees('1.99.1', '1.99.1', {}, True))
        self.assertFalse(pins.agrees('1.99', '1.99.1', {}, True))
        self.assertTrue(pins.agrees('24', '24.16.0', {}, False))
        self.assertFalse(pins.agrees('22', '24.16.0', {}, False))
        self.assertFalse(pins.dotted_agree('1.99', '1.9'))

    def test_suffix_and_separator(self):
        suffix = {'part': 'suffix'}
        self.assertTrue(pins.agrees('2026-04-15', 'nightly-2026-04-15', suffix, True))
        self.assertFalse(pins.agrees('04-15', 'nightly-2026-04-15', suffix, True))
        self.assertTrue(pins.agrees('g465474a+chromium-139.0.7258.139', '139.0.40+g465474a+chromium-139.0.7258.139', suffix, True))
        self.assertTrue(pins.agrees('0_2_114', '0.2.114', {'separator': '_'}, True))
        self.assertFalse(pins.agrees('0_2_113', '0.2.114', {'separator': '_'}, True))


class Occurrences(unittest.TestCase):
    def test_trims_trailing_punctuation(self):
        found = list(pins.occurrences('need Node 24. Scenes\nPython 3.12+, Rust', r'(?:Node|Python) (?P<version>[0-9.+]+)'))
        self.assertEqual(found, [(1, '24'), (2, '3.12')])

    def test_anchored_yaml(self):
        regex = r'''(?m)^[ \t]*(?:-[ \t]*)?toolchain:[ \t]*['"]?(?P<version>[^\s'"#]+)'''
        text = "  toolchain: 1.99.1\n  - toolchain: '1.97.0'\n  # toolchain: 1.0.0\n  toolchain: ${{ matrix.rust }}\n"
        self.assertEqual([v for _, v in pins.occurrences(text, regex)], ['1.99.1', '1.97.0', '${{'])


class Check(unittest.TestCase):
    def run_check(self, files, entries):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for path, text in files.items():
                (root / path).parent.mkdir(parents=True, exist_ok=True)
                (root / path).write_text(text)
            return pins.check(root, MANIFEST, {'copies': entries}, sorted(files))

    def test_agreeing_and_differing(self):
        problems, agreeing = self.run_check(
            {'a.yml': 'toolchain: 1.99.1\ntoolchain: 1.98.0\n', 'flake.nix': 'wasm-bindgen-cli_0_2_114'},
            [
                {'tools': ['rust', 'nightly'], 'files': ['*.yml'], 'regex': r'toolchain: (?P<version>\S+)'},
                {'tools': ['bindgen'], 'files': ['flake.nix'], 'regex': r'cli_(?P<version>[0-9_]+)', 'separator': '_'},
            ])
        self.assertEqual(agreeing, 2)
        self.assertEqual(problems, ['a.yml:2: `1.98.0`; tooling/versions.toml pins 1.99.1 or nightly-2026-04-15'])

    def test_lost_copy_and_bad_entries(self):
        problems, _ = self.run_check({'a.yml': 'nothing\n'}, [
            {'tools': ['rust'], 'files': ['a.yml', 'b.yml'], 'regex': r'toolchain: (?P<version>\S+)'},
            {'tools': ['rust'], 'files': ['a.yml'], 'regex': r'toolchain: \S+'},
            {'tools': ['nope'], 'files': ['a.yml'], 'regex': r'(?P<version>x)'},
        ])
        self.assertEqual(len(problems), 3)
        self.assertIn('a.yml, b.yml', problems[0])
        self.assertIn('no `version` group', problems[1])
        self.assertIn('unknown tool nope', problems[2])

    def test_crlf_and_exclude(self):
        problems, agreeing = self.run_check(
            {'a/package.json': '"node": ">=24"\r\n', 'a/fixtures/package.json': '"node": ">=20"'},
            [{'tools': ['node'], 'files': ['**/package.json'], 'exclude': ['**/fixtures/**'], 'regex': r'">=(?P<version>[^"]+)"'}])
        self.assertEqual((problems, agreeing), ([], 1))


if __name__ == '__main__':
    unittest.main()
