"""Each repeat check fires on an added line and leaves existing code alone."""
import importlib.util
from pathlib import Path
import subprocess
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


class RepeatChecksTest(unittest.TestCase):
    def test_added_lines_only(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write(root, BASE)
            git(root, 'init', '-q')
            git(root, 'add', '.')
            git(root, '-c', 'user.name=ci', '-c', 'user.email=ci@example.com', 'commit', '-qm', 'base')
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
            ('crates/b/src/lib.rs', 4, 'repeated-const'),
            ('crates/b/src/lib.rs', 7, 'test-feature'),
            ('crates/b/src/lib.rs', 14, 'shader-text-test'),
            ('crates/b/src/lib.rs', 15, 'shader-text-test'),
            ('crates/c/src/lib.rs', 2, 'repeated-const'),
        ])
        self.assertIn((SOURCE + 'crates/a/src/lib.rs', 2, 'other-client', ''), listed)


if __name__ == '__main__':
    unittest.main()
