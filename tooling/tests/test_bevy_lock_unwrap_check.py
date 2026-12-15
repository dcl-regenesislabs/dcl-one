"""A std lock taken with unwrap or expect fails outside test code in the Explorer's own sources."""
import importlib.util
from pathlib import Path
import tempfile
import unittest

SPEC = importlib.util.spec_from_file_location('bevy_lock_unwrap_check', Path(__file__).parents[1] / 'bevy-lock-unwrap-check.py')
check = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(check)

LIB = '''use std::sync::{Mutex, PoisonError};
mod inner;
#[cfg(test)]
mod tests;
#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "elsewhere_tests.rs"]
mod elsewhere;
pub fn take(m: &Mutex<u8>) -> u8 {
    *m.lock().unwrap()
}
pub fn recover(m: &Mutex<u8>) -> u8 {
    *m.lock().unwrap_or_else(PoisonError::into_inner)
}
pub fn reader(r: &mut Reader) -> u8 {
    r.read().unwrap() // not a std lock
}
// m.lock().unwrap() in a comment
#[cfg(test)]
mod inline {
    fn t(m: &std::sync::Mutex<u8>) {
        m.lock().unwrap();
        include!("included_tests.rs");
    }
}
#[test]
fn a_test() {
    LOCK.write().expect("poisoned");
}
#[cfg(any(test, feature = "x"))]
fn maybe(m: &std::sync::RwLock<u8>) {
    m
        .read()
        .expect("poisoned");
}
'''
TEST_ONLY = 'fn t(m: &std::sync::Mutex<u8>) { m.lock().unwrap(); }\n'


def write(root, rel, text):
    path = root / check.SOURCE / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding='utf-8')


class LockUnwrapCheckTest(unittest.TestCase):
    def offenders(self, added=None):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write(root, 'crates/x/src/lib.rs', LIB)
            write(root, 'crates/x/src/inner.rs', 'fn i(m: &std::sync::Mutex<u8>) { m.lock().unwrap(); }\n')
            for rel in ('crates/x/src/tests.rs', 'crates/x/src/elsewhere_tests.rs', 'crates/x/src/included_tests.rs',
                        'crates/x/tests/it.rs', 'crates/pipeline_test/src/lib.rs'):
                write(root, rel, TEST_ONLY)
            return check.offenders(root, added)

    def test_every_case_outside_test_code(self):
        lib, inner = check.SOURCE + '/crates/x/src/lib.rs', check.SOURCE + '/crates/x/src/inner.rs'
        self.assertEqual([(path, line) for path, line, _ in self.offenders()],
                         [(inner, 1), (lib, 9), (lib, 32)])

    def test_only_added_lines_with_a_comparison(self):
        lib = check.SOURCE + '/crates/x/src/lib.rs'
        self.assertEqual([(path, line) for path, line, _ in self.offenders({lib: {33}})], [(lib, 32)])
        self.assertEqual(self.offenders({lib: {10, 12}}), [])


if __name__ == '__main__':
    unittest.main()
