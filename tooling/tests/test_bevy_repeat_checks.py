"""Each repeat check fires on an added line and leaves existing code alone."""
import importlib.util
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest

SPEC = importlib.util.spec_from_file_location('bevy_repeat_checks', Path(__file__).parents[1] / 'bevy-repeat-checks.py')
check = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(check)

SOURCE = 'rendering/bevy-explorer/source/'
BASE = {
    SOURCE + 'Cargo.toml': '[package]\nname = "x"\n\n[features]\ndefault = []\n',
    SOURCE + 'crates/a/src/lib.rs': 'pub const STEP_HEIGHT: f32 = 1.8;\n// as in Unity\n',
    SOURCE + 'crates/a/src/shader.wgsl': 'const LIMIT: u32 = 4u;\n',
    SOURCE + 'crates/b/src/lib.rs': 'fn f() {}\n',
    SOURCE + 'crates/b/src/tests.rs': 'const STEP_HEIGHT: f32 = 1.8;\n',
    'rendering/bevy-explorer/docs/guidelines/decisions.md': '# Decisions\n',
}
ADDED = {
    SOURCE + 'Cargo.toml': '[package]\nname = "x"\n\n[features]\ndefault = []\ngen-tests = []\n',
    SOURCE + 'crates/b/src/lib.rs': (
        'fn f() {}\n'
        '// ported from unity-explorer\n'
        'const STEP_HEIGHT: f32 = 1.8;\n'
        '// must match shader.wgsl\n'
        'const LIMIT_X: u32 = 5;\n'
        'static CELL: OnceLock<u8> = OnceLock::new();\n'
        '#[cfg(feature = "unit-tests")]\n'
        'fn g() {}\n'
        '#[cfg(test)]\n'
        'mod tests {\n'
        '    const STEP_HEIGHT: f32 = 1.8;\n'
        '    #[test]\n'
        '    fn reads() {\n'
        '        let shader = include_str!("shader.wgsl");\n'
        '        assert!(shader.contains("LIMIT"));\n'
        '        assert!(descriptor.shader_defs.contains(&def));\n'
        '    }\n'
        '}\n'),
    SOURCE + 'crates/c/src/lib.rs': 'static CELL: OnceLock<u8> = OnceLock::new();\nconst LIMIT: u32 = 4u;\n',
    SOURCE + 'crates/c/src/abi.rs': '// must match guest.js\npub const EVENT_PING: u32 = 4;\n',
    SOURCE + 'deploy/web/guest.js': '// must match abi.rs\nconst EVENT_PING = 4;\n',
    'rendering/bevy-explorer/docs/guidelines/decisions.md': '# Decisions\nUnity does the same.\n',
    'rendering/bevy-explorer/docs/guidelines/running.md': 'See [Porting](porting-from-unity.md); Foo.cs differs.\n',
}


def git(root, *args):
    subprocess.run(['git', *args], cwd=root, check=True, capture_output=True)


def write(root, files):
    for rel, text in files.items():
        path = root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding='utf-8')


MOVED_FROM = 'pub const OLD_LIMIT: u32 = 77;\n// as in Unity\nfn kept() {}\n'
MOVED_TO = 'pub const OLD_LIMIT: u32 = 77;\n// as in Unity\nconst LIMIT: u32 = 4u;\n'
SPLIT = {
    SOURCE + 'crates/d/src/lib.rs': (
        '#[cfg(\n    feature = "test-only"\n)]\n'
        'fn h() {}\n'
        'const OLD_LIMIT: u32 = 77;\n'
        '// see [Porting from Unity](porting-from-unity.md)\n'
        'const URL: &str = "https://github.com/decentraland/unity-explorer";\n'
        '#[test]\n'
        'fn reads() {\n'
        '    let text = include_str!(\n        concat!(env!("CARGO_MANIFEST_DIR"), "/assets/foo.wgsl")\n    );\n'
        '    assert!(shader\n        .contains("LIMIT"));\n'
        '    assert!(descriptor.shader_defs.contains(&def));\n'
        '}\n'),
}


NOTES = {
    SOURCE + 'crates/ipfs/src/web_cache.rs': "// must match the worker's CONTENT_CACHE_KEY_MAX\nconst USED_KEY_MAX: usize = 2048;\n",
    SOURCE + 'deploy/web/service_worker.js': '// keep in sync with USED_KEY_MAX\nconst CONTENT_CACHE_KEY_MAX = 2048;\n',
    SOURCE + 'deploy/web/a.js': '// keep in sync with b.js\nconst RETRY_MS = 500;\n',
    SOURCE + 'deploy/web/b.js': 'const RETRY_DELAY = 500;\n',
    SOURCE + 'crates/ipfs/src/latest.rs': '#[cfg(feature = "latest")]\nfn newest() {}\n',
}


def run(root):
    script = Path(__file__).parents[1] / 'bevy-repeat-checks.py'
    return subprocess.run([sys.executable, script, '--root', root, '--base', 'HEAD'], capture_output=True, text=True)


def commit(root, files):
    write(root, files)
    git(root, 'init', '-q')
    git(root, 'add', '.')
    git(root, '-c', 'user.name=ci', '-c', 'user.email=ci@example.com', 'commit', '-qm', 'base')


class RepeatChecksTest(unittest.TestCase):
    def test_moved_lines_and_split_forms(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            commit(root, {**BASE, SOURCE + 'crates/a/src/old.rs': MOVED_FROM})
            write(root, {SOURCE + 'crates/a/src/old.rs': 'fn kept() {}\n', SOURCE + 'crates/e/src/lib.rs': MOVED_TO, **SPLIT})
            git(root, 'add', '.')
            found = check.hits(root, check.added_lines(root, 'HEAD'))
        self.assertEqual([(rel.removeprefix(SOURCE), line, name) for rel, line, name, _ in found], [
            ('crates/d/src/lib.rs', 1, 'test-feature'),
            ('crates/d/src/lib.rs', 5, 'repeated-const'),
            ('crates/d/src/lib.rs', 10, 'shader-text-test'),
            ('crates/d/src/lib.rs', 13, 'shader-text-test'),
            ('crates/e/src/lib.rs', 3, 'repeated-const'),
        ])

    def test_values_keep_their_strings(self):
        def values(path, text):
            return [(name, value) for name, value, _ in check.constants(path, check.code_of(path, text))]
        self.assertEqual(values('a.rs', (
            'const MESSAGE: &str = "a \\\n    b";\n'
            'const SEMI: &str = "a;b";\n'
            'const SPACED: &str = "a b";\n'
            'const TABLE: [u8; 2] = [\n    1,\n    2,\n];\n'
            'const EDGE: &str = "\nx\n";\n'
            'const BLANK: &str = "x\n\ny";\n')), [
            ('MESSAGE', '"a \\\n    b"'), ('SEMI', '"a;b"'), ('SPACED', '"a b"'), ('TABLE', '[1,2,]'),
            ('EDGE', '"\nx\n"'), ('BLANK', '"x\n\ny"')])
        self.assertEqual(values('a.js', "const SEMI = 'a;b'\nconst SPACED = `a b`\nconst EDGE = `\nx\n`\n"
                                        "const QUOTE = /['\"; ]/g\nconst HALF = WIDTH / 2\n"
                                        "const VIEW = <div></div>\nconst NEXT = 3\n"
                                        "function f() { return" + " " * 80 + "/;/ }\nconst LAST = 4\n"),
                         [('SEMI', "'a;b'"), ('SPACED', '`a b`'), ('EDGE', '`\nx\n`'), ('QUOTE', '/[\'"; ]/g'),
                          ('HALF', 'WIDTH/2'), ('VIEW', '<div></div>'), ('NEXT', '3'), ('LAST', '4')])

    def test_added_lines_only(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            commit(root, BASE)
            self.assertEqual(check.hits(root, check.added_lines(root, 'HEAD')), [])
            write(root, ADDED)
            git(root, 'add', '.')
            found = check.hits(root, check.added_lines(root, 'HEAD'))
            listed = check.hits(root, None)
        self.assertEqual([(rel.removeprefix(SOURCE), line, name) for rel, line, name, _ in found], [
            ('rendering/bevy-explorer/docs/guidelines/running.md', 1, 'other-client'),
            ('Cargo.toml', 6, 'test-feature'),
            ('crates/b/src/lib.rs', 2, 'other-client'),
            ('crates/b/src/lib.rs', 3, 'repeated-const'),
            ('crates/b/src/lib.rs', 4, 'repeated-const-note'),
            ('crates/b/src/lib.rs', 7, 'test-feature'),
            ('crates/b/src/lib.rs', 14, 'shader-text-test'),
            ('crates/b/src/lib.rs', 15, 'shader-text-test'),
            ('crates/c/src/abi.rs', 1, 'repeated-const-note'),
            ('crates/c/src/lib.rs', 2, 'repeated-const'),
            ('deploy/web/guest.js', 1, 'repeated-const-note'),
        ])
        self.assertIn((SOURCE + 'crates/a/src/lib.rs', 2, 'other-client', ''), listed)
        self.assertEqual(check.exit_status(found), 1)

    def test_sync_notes_only_warn(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            commit(root, BASE)
            write(root, NOTES)
            git(root, 'add', '.')
            result = run(root)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(sorted(re.findall(r'::warning file=(\S+?),line=(\d+)::\[([\w-]+)\]', result.stdout)), [
                (SOURCE + 'crates/ipfs/src/web_cache.rs', '1', 'repeated-const-note'),
                (SOURCE + 'deploy/web/a.js', '1', 'repeated-const-note'),
                (SOURCE + 'deploy/web/service_worker.js', '1', 'repeated-const-note'),
            ])
            write(root, {SOURCE + 'crates/x/src/lib.rs': 'const LIMIT: u32 = 4u;\n'})
            git(root, 'add', '.')
            result = run(root)
        self.assertEqual(result.returncode, 1)
        self.assertIn('crates/x/src/lib.rs:1: [repeated-const]', result.stderr)


if __name__ == '__main__':
    unittest.main()
