"""The path dependencies keep their cached build across CI checkouts, and only unchanged files count."""
import contextlib
import importlib.util
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import unittest

SPEC = importlib.util.spec_from_file_location('bevy_mtimes', Path(__file__).parents[1] / 'bevy-mtimes.py')
mtimes = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(mtimes)

SECOND = 10**9
VENDOR = 'rendering/bevy-explorer/vendor'
RPC, DUI = VENDOR + '/rpc-rust/rpc/src/lib.rs', VENDOR + '/bevy_dui/src/lib.rs'


class BevyMtimesTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.git('init', '-q')
        self.git('config', 'maintenance.auto', 'false')
        self.git('config', 'gc.auto', '0')
        self.write('.gitignore', 'target/\n/rendering/bevy-explorer/bevy/\n')
        self.write(RPC, 'pub fn import() {}\n')
        self.write(DUI, 'pub fn layout() {}\n')
        self.write('rendering/bevy-explorer/source/src/lib.rs', 'fn main() {}\n')
        self.write('library/vendor/rusty_enet/src/lib.rs', 'pub fn host() {}\n')
        self.commit()
        self.target = self.root / 'rendering/bevy-explorer/source/target'
        self.profiles = [self.target / 'ci-test', self.target / 'x86_64-unknown-linux-gnu' / 'release']
        for profile in self.profiles:
            (profile / '.fingerprint').mkdir(parents=True)

    def git(self, *args):
        return subprocess.check_output(['git', '-c', 'user.name=CI', '-c', 'user.email=ci@example.invalid', '-c', 'commit.gpgsign=false', *args],
                                       cwd=self.root, text=True).strip()

    def write(self, name, value):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(value)
        return path

    def commit(self):
        self.git('add', '.')
        self.git('commit', '-qm', 'fixture')

    def set_mtime(self, name, ns):
        os.utime(self.root / name, ns=(ns, ns))

    def mtime(self, name):
        return (self.root / name).stat().st_mtime_ns

    def checkout_now(self):
        """What a CI job does: the checkout writes every file and directory again, so every mtime is now."""
        now = time.time_ns()
        tracked = self.git('ls-files').splitlines()
        for name in {*tracked, *(parent.as_posix() for name in tracked for parent in Path(name).parents)}:
            self.set_mtime(name, now)
        return now

    def preview_target(self):
        preview = self.root / 'rendering/avatar-preview/target'
        (preview / 'wasm32-unknown-unknown/debug/.fingerprint').mkdir(parents=True, exist_ok=True)
        return preview

    def test_unchanged_files_get_their_recorded_time_back(self):
        self.set_mtime(RPC, 1_700_000_000 * SECOND + 750_000_000)
        mtimes.record(self.root, self.target)
        self.checkout_now()
        self.assertEqual(mtimes.restore(self.root, self.target), (4, 0))
        self.assertEqual(self.mtime(RPC), 1_700_000_000 * SECOND + 750_000_000)

    def test_changed_files_keep_their_checkout_time(self):
        # Path dependencies tracked as exact bytes: Cargo judges them by file times.
        self.set_mtime(DUI, 1_700_000_000 * SECOND)
        mtimes.record(self.root, self.target)
        self.write(RPC, 'pub fn import_changed() {}\n')
        self.commit()
        now = self.checkout_now()
        self.assertEqual(mtimes.restore(self.root, self.target), (3, 1))
        self.assertEqual(self.mtime(RPC), now)
        self.assertEqual(self.mtime(DUI), 1_700_000_000 * SECOND)

    def test_recorded_times_keep_their_nanoseconds(self):
        # Cargo stores the newest file time of a package to the nanosecond: a rounded time is a change to it.
        self.set_mtime(DUI, 1_700_000_000 * SECOND + 1)
        mtimes.record(self.root, self.target)
        manifest = json.loads((self.profiles[0] / '.fingerprint' / mtimes.MANIFEST).read_text())
        self.assertEqual(manifest['files'][DUI][1], 1_700_000_000 * SECOND + 1)

    def test_a_directory_keeps_its_cached_time_while_it_holds_the_same_names(self):
        # A build script may name a directory; Cargo then reads the time of every directory below it.
        proto = 'library/protocol/proto'
        kept, grown, shrunk = (f'{proto}/decentraland/{name}' for name in ('common', 'kernel', 'sdk'))
        for directory in (kept, grown, shrunk):
            self.write(directory + '/first.proto', 'message First {}\n')
        self.write(shrunk + '/second.proto', 'message Second {}\n')
        self.commit()
        for name in (proto, proto + '/decentraland', kept, grown, shrunk):
            self.set_mtime(name, 1_700_000_000 * SECOND + 7)
        mtimes.record(self.root, self.target)
        self.write(kept + '/first.proto', 'message Changed {}\n')
        self.write(grown + '/second.proto', 'message Second {}\n')
        self.git('rm', '-q', shrunk + '/second.proto')
        self.commit()
        now = self.checkout_now()
        for name in (grown, shrunk):
            self.set_mtime(name, now)
        mtimes.restore(self.root, self.target)
        for name in (proto, proto + '/decentraland', kept):
            self.assertEqual(self.mtime(name), 1_700_000_000 * SECOND + 7)
        for name in (grown, shrunk, kept + '/first.proto'):
            self.assertEqual(self.mtime(name), now)

    def test_directories_above_the_trees_are_left_alone(self):
        self.set_mtime('rendering/bevy-explorer', 1_700_000_000 * SECOND)
        mtimes.record(self.root, self.target)
        now = self.checkout_now()
        mtimes.restore(self.root, self.target)
        self.assertEqual(self.mtime('rendering/bevy-explorer'), now)

    def test_a_manifest_without_directories_restores_the_files(self):
        source = 'rendering/bevy-explorer/source/src/lib.rs'
        self.set_mtime(source, 1_700_000_000 * SECOND)
        mtimes.record(self.root, self.target)
        for profile in self.profiles:
            manifest = profile / '.fingerprint' / mtimes.MANIFEST
            recorded = json.loads(manifest.read_text())
            del recorded['directories']
            manifest.write_text(json.dumps(recorded))
        now = self.checkout_now()
        self.assertEqual(mtimes.restore(self.root, self.target), (4, 0))
        self.assertEqual(self.mtime(source), 1_700_000_000 * SECOND)
        self.assertEqual(self.mtime('rendering/bevy-explorer/source/src'), now)

    def test_every_profile_gets_the_manifest(self):
        self.assertEqual(mtimes.record(self.root, self.target), 2)
        for profile in self.profiles:
            self.assertTrue((profile / '.fingerprint' / mtimes.MANIFEST).is_file())

    def test_restore_without_a_manifest_changes_nothing(self):
        now = self.checkout_now()
        self.assertEqual(mtimes.restore(self.root, self.target), (0, 4))
        self.assertEqual(self.mtime(DUI), now)

    def test_unchanged_engine_sources_keep_their_cached_time(self):
        source = 'rendering/bevy-explorer/source/src/lib.rs'
        self.set_mtime(source, 1_700_000_000 * SECOND)
        mtimes.record(self.root, self.target)
        now = self.checkout_now()
        mtimes.restore(self.root, self.target)
        self.assertEqual(self.mtime(source), 1_700_000_000 * SECOND)

    def test_changed_engine_and_protocol_sources_keep_the_checkout_time(self):
        engine = 'rendering/bevy-explorer/source/src/lib.rs'
        proto = 'library/protocol/proto/example.proto'
        self.write(proto, 'message Example {}\n')
        self.commit()
        mtimes.record(self.root, self.target)
        self.write(engine, 'fn changed() {}\n')
        self.write(proto, 'message Changed {}\n')
        self.commit()
        now = self.checkout_now()
        self.assertEqual(mtimes.restore(self.root, self.target), (3, 2))
        self.assertEqual(self.mtime(engine), now)
        self.assertEqual(self.mtime(proto), now)

    def test_a_changed_proto_stays_newer_than_every_target_that_compiled_other_bytes(self):
        # Two targets, two manifests: the preview's was recorded before a protocol change, the engine's after it.
        # The branch has the old bytes, so only the preview's manifest matches; the engine's generated code is
        # stale, so the file must stay newer than the engine's build.
        proto = 'library/protocol/proto/decentraland/sdk/components/common/explorer_ui.proto'
        preview = self.preview_target()
        self.write(proto, 'enum ExplorerUi { EU_MAP = 0; }\n')
        self.commit()
        old = self.git('rev-parse', 'HEAD')
        self.set_mtime(proto, 1_700_000_000 * SECOND)
        mtimes.record(self.root, preview)
        self.write(proto, 'enum ExplorerUi { EU_MAP = 0; EU_SHOP = 1; }\n')
        self.commit()
        self.set_mtime(proto, 1_700_000_100 * SECOND)
        mtimes.record(self.root, self.target)
        self.git('checkout', '-q', old)
        now = self.checkout_now()
        self.assertEqual(mtimes.restore(self.root, self.target, preview), (4, 1))
        self.assertEqual(self.mtime(proto), now)
        # A restore per target is what rewound the file below the engine's build.
        mtimes.restore(self.root, preview)
        self.assertLess(self.mtime(proto), 1_700_000_100 * SECOND)

    def test_inputs_every_manifest_records_unchanged_take_the_newest_time(self):
        # No target sees a time older than its own record, so none of its kept units can look fresh.
        preview = self.preview_target()
        self.set_mtime(DUI, 1_700_000_000 * SECOND)
        mtimes.record(self.root, preview)
        self.set_mtime(DUI, 1_700_000_100 * SECOND)
        mtimes.record(self.root, self.target)
        self.checkout_now()
        self.assertEqual(mtimes.restore(self.root, self.target, preview), (4, 0))
        self.assertEqual(self.mtime(DUI), 1_700_000_100 * SECOND)

    def test_the_newest_matching_time_must_beat_every_disagreeing_record(self):
        engine, preview, third = self.target, self.preview_target(), self.root / 'rendering/bevy-explorer/source/target-third'
        (third / 'debug/.fingerprint').mkdir(parents=True)
        for target, mtime in ((engine, 1_700_000_100), (preview, 1_700_000_300)):
            self.set_mtime(RPC, mtime * SECOND)
            mtimes.record(self.root, target)
        self.edit_manifest(engine, lambda m: m.update(recorded=1_700_000_150 * SECOND))
        self.edit_manifest(preview, lambda m: m.update(recorded=1_700_000_350 * SECOND))
        self.write(RPC, 'pub fn import_changed() {}\n')
        self.git('add', '.')
        self.set_mtime(RPC, 1_700_000_200 * SECOND)
        mtimes.record(self.root, third)
        self.edit_manifest(third, lambda m: m.update(recorded=1_700_000_250 * SECOND))
        self.git('reset', '-q', '--hard')
        self.checkout_now()
        # The newest matching time (the preview's 300) is later than the third target's record (250).
        mtimes.restore(self.root, engine, preview, third)
        self.assertEqual(self.mtime(RPC), 1_700_000_300 * SECOND)

    def changed_after(self, *records):
        """RPC recorded unchanged by the engine at 100, and changed by targets recorded at `records`; returns them."""
        self.set_mtime(RPC, 1_700_000_100 * SECOND)
        mtimes.record(self.root, self.target)
        self.write(RPC, 'pub fn import_changed() {}\n')
        self.git('add', '.')
        others = []
        for index, recorded in enumerate(records):
            other = self.root / f'rendering/bevy-explorer/source/target-{index}'
            (other / 'debug/.fingerprint').mkdir(parents=True)
            mtimes.record(self.root, other)
            self.edit_manifest(other, lambda m, recorded=recorded: m.update(recorded=recorded * SECOND))
            others.append(other)
        self.git('reset', '-q', '--hard')
        return others

    def test_a_time_equal_to_a_disagreeing_record_keeps_the_checkout_time(self):
        # Cargo treats an input as new as its output as fresh: the time must be strictly later.
        others = self.changed_after(1_700_000_100)
        now = self.checkout_now()
        mtimes.restore(self.root, self.target, *others)
        self.assertEqual(self.mtime(RPC), now)

    def test_the_time_must_beat_every_disagreeing_record(self):
        others = self.changed_after(1_700_000_050, 1_700_000_150)
        now = self.checkout_now()
        mtimes.restore(self.root, self.target, *others)
        self.assertEqual(self.mtime(RPC), now)
        mtimes.restore(self.root, self.target, others[0])
        self.assertEqual(self.mtime(RPC), 1_700_000_100 * SECOND)

    def test_a_restored_build_without_a_manifest_disagrees_with_every_other(self):
        self.set_mtime(DUI, 1_700_000_000 * SECOND)
        mtimes.record(self.root, self.target)
        now = self.checkout_now()
        self.assertEqual(mtimes.restore(self.root, self.target, self.preview_target()), (0, 4))
        self.assertEqual(self.mtime(DUI), now)

    def test_a_target_without_a_manifest_leaves_the_others_in_charge(self):
        self.set_mtime(DUI, 1_700_000_000 * SECOND)
        mtimes.record(self.root, self.target)
        self.checkout_now()
        self.assertEqual(mtimes.restore(self.root, self.target, self.root / 'rendering/avatar-preview/target'), (4, 0))
        self.assertEqual(self.mtime(DUI), 1_700_000_000 * SECOND)

    def edit_manifest(self, target, change):
        for manifest in Path(target).glob('**/.fingerprint/' + mtimes.MANIFEST):
            recorded = json.loads(manifest.read_text())
            change(recorded)
            manifest.write_text(json.dumps(recorded))

    def test_a_file_changed_after_an_older_manifest_keeps_the_newer_build_time(self):
        # The preview's manifest predates a change the engine compiled: the engine keeps its time, the preview
        # sees the file newer than its build.
        preview = self.preview_target()
        mtimes.record(self.root, preview)
        self.edit_manifest(preview, lambda m: m.update(recorded=1_700_000_050 * SECOND))
        self.write(RPC, 'pub fn import_changed() {}\n')
        self.commit()
        self.set_mtime(RPC, 1_700_000_100 * SECOND)
        mtimes.record(self.root, self.target)
        self.checkout_now()
        self.assertEqual(mtimes.restore(self.root, self.target, preview), (4, 0))
        self.assertEqual(self.mtime(RPC), 1_700_000_100 * SECOND)

    def test_a_disagreeing_manifest_without_a_record_time_leaves_the_checkout_time(self):
        preview = self.preview_target()
        mtimes.record(self.root, preview)
        self.edit_manifest(preview, lambda m: m.pop('recorded'))
        self.write(RPC, 'pub fn import_changed() {}\n')
        self.commit()
        self.set_mtime(RPC, 1_700_000_100 * SECOND)
        mtimes.record(self.root, self.target)
        now = self.checkout_now()
        self.assertEqual(mtimes.restore(self.root, self.target, preview), (3, 1))
        self.assertEqual(self.mtime(RPC), now)

    def test_a_path_one_manifest_lacks_counts_as_disagreeing(self):
        preview = self.preview_target()
        self.set_mtime(DUI, 1_700_000_000 * SECOND)
        mtimes.record(self.root, preview)
        mtimes.record(self.root, self.target)
        self.edit_manifest(preview, lambda m: m['files'].pop(DUI))
        now = self.checkout_now()
        self.assertEqual(mtimes.restore(self.root, self.target, preview), (3, 1))
        self.assertEqual(self.mtime(DUI), now)
        self.edit_manifest(preview, lambda m: m.update(recorded=1_600_000_000 * SECOND))
        mtimes.restore(self.root, self.target, preview)
        self.assertEqual(self.mtime(DUI), 1_700_000_000 * SECOND)

    def test_directories_follow_the_same_rule_across_manifests(self):
        same, grown = (f'library/protocol/proto/decentraland/{name}' for name in ('common', 'sdk'))
        for directory in (same, grown):
            self.write(directory + '/first.proto', 'message First {}\n')
        self.commit()
        preview = self.preview_target()
        for name in (same, grown):
            self.set_mtime(name, 1_700_000_000 * SECOND)
        mtimes.record(self.root, preview)
        self.write(grown + '/second.proto', 'message Second {}\n')
        self.commit()
        for name in (same, grown):
            self.set_mtime(name, 1_700_000_100 * SECOND)
        mtimes.record(self.root, self.target)
        now = self.checkout_now()
        mtimes.restore(self.root, self.target, preview)
        # The same names: the newest time. Other names in a manifest recorded later than this time: the checkout's.
        self.assertEqual(self.mtime(same), 1_700_000_100 * SECOND)
        self.assertEqual(self.mtime(grown), now)

    def test_a_manifest_without_directories_leaves_them_the_checkout_time(self):
        folder = 'rendering/bevy-explorer/source/src'
        preview = self.preview_target()
        self.set_mtime(folder, 1_700_000_000 * SECOND)
        mtimes.record(self.root, preview)
        mtimes.record(self.root, self.target)
        self.edit_manifest(preview, lambda m: (m.pop('directories'), m.pop('recorded')))
        now = self.checkout_now()
        self.assertEqual(mtimes.restore(self.root, self.target, preview), (4, 0))
        self.assertEqual(self.mtime(folder), now)

    def test_the_command_line_restores_several_targets_and_records_one(self):
        preview = self.preview_target()
        self.set_mtime(DUI, 1_700_000_000 * SECOND)
        root, argv = mtimes.ROOT, sys.argv
        self.addCleanup(setattr, mtimes, 'ROOT', root)
        self.addCleanup(setattr, sys, 'argv', argv)
        mtimes.ROOT = self.root
        for target in (self.target, preview):
            sys.argv = ['bevy-mtimes.py', 'record', str(target)]
            with contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(mtimes.main(), 0)
        self.checkout_now()
        sys.argv = ['bevy-mtimes.py', 'restore', str(self.target), str(preview)]
        with contextlib.redirect_stdout(io.StringIO()) as out:
            self.assertEqual(mtimes.main(), 0)
        self.assertIn('4 unchanged input(s)', out.getvalue())
        self.assertEqual(self.mtime(DUI), 1_700_000_000 * SECOND)
        sys.argv = ['bevy-mtimes.py', 'record', str(self.target), str(preview)]
        with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            mtimes.main()

    def materialise(self):
        """What `tooling/patched-sources.py materialise bevy` leaves for the Bevy crate tests: an ignored tree and its stamp."""
        (self.root / mtimes.TREE / 'crates/bevy_image/src').mkdir(parents=True)
        (self.root / mtimes.TREE / 'crates/bevy_image/src/lib.rs').write_bytes(b'pub fn decode() {}\r\n')
        self.write(mtimes.TREE + '/.patched-stamp.json', '{"tree": "1"}\n')
        return [mtimes.TREE + '/crates/bevy_image/src/lib.rs', mtimes.TREE + '/.patched-stamp.json']

    def rewrite(self, names):
        """A new materialise on a fresh checkout: the same bytes, written now."""
        now = self.checkout_now()
        for name in names:
            path = self.root / name
            path.write_bytes(path.read_bytes())
            self.set_mtime(name, now)
        return now

    def test_the_rebuilt_bevy_tree_is_matched_by_its_bytes(self):
        written = self.materialise()
        self.assertEqual(self.git('ls-files', mtimes.TREE), '')
        for name in written:
            self.set_mtime(name, 1_700_000_000 * SECOND + 5)
        mtimes.record(self.root, self.target)
        manifest = json.loads((self.profiles[0] / '.fingerprint' / mtimes.MANIFEST).read_text())
        source = written[0]
        self.assertEqual(manifest['files'][source], [self.git('hash-object', '--no-filters', source), 1_700_000_000 * SECOND + 5])
        self.rewrite(written)
        self.assertEqual(mtimes.restore(self.root, self.target), (6, 0))
        for name in written:
            self.assertEqual(self.mtime(name), 1_700_000_000 * SECOND + 5)

    def test_changed_rebuilt_files_keep_the_time_they_were_written(self):
        written = self.materialise()
        for name in written:
            self.set_mtime(name, 1_700_000_000 * SECOND)
        mtimes.record(self.root, self.target)
        now = self.rewrite(written)
        source, stamp = written
        (self.root / source).write_bytes(b'pub fn decode() {}\n')
        self.write(stamp, '{"tree": "2"}\n')
        self.write(mtimes.TREE + '/crates/bevy_image/src/new.rs', '')
        for name in (source, stamp, mtimes.TREE + '/crates/bevy_image/src/new.rs'):
            self.set_mtime(name, now)
        self.assertEqual(mtimes.restore(self.root, self.target), (4, 3))
        self.assertEqual(self.mtime(source), now)
        self.assertEqual(self.mtime(stamp), now)

    def test_unchanged_vendored_enet_sources_keep_their_cached_time(self):
        source = 'library/vendor/rusty_enet/src/lib.rs'
        self.set_mtime(source, 1_700_000_000 * SECOND)
        mtimes.record(self.root, self.target)
        self.checkout_now()
        mtimes.restore(self.root, self.target)
        self.assertEqual(self.mtime(source), 1_700_000_000 * SECOND)

    def test_a_tracked_link_is_no_input(self):
        # The id of a link is its text, and its time would be the one of the file it names: a changed
        # file behind an unchanged link must not get an old time back through the link.
        link = self.root / VENDOR / 'rpc-rust/rpc/src/alias.rs'
        link.symlink_to('lib.rs')
        self.commit()
        self.assertNotIn(VENDOR + '/rpc-rust/rpc/src/alias.rs', mtimes.blobs(self.root))
        self.set_mtime(RPC, 1_700_000_000 * SECOND)
        mtimes.record(self.root, self.target)
        manifest = json.loads((self.profiles[0] / '.fingerprint' / mtimes.MANIFEST).read_text())
        self.assertNotIn(VENDOR + '/rpc-rust/rpc/src/alias.rs', manifest['files'])
        now = self.checkout_now()
        self.write(RPC, 'pub fn import() { /* changed */ }\n')
        self.set_mtime(RPC, now)
        self.git('add', '.')
        mtimes.restore(self.root, self.target)
        self.assertEqual(self.mtime(RPC), now)

    def test_a_path_of_the_index_that_is_not_on_disk_is_left_out(self):
        self.set_mtime(DUI, 1_700_000_000 * SECOND)
        (self.root / RPC).unlink()
        mtimes.record(self.root, self.target)
        manifest = json.loads((self.profiles[0] / '.fingerprint' / mtimes.MANIFEST).read_text())
        self.assertNotIn(RPC, manifest['files'])
        self.assertIn(DUI, manifest['files'])
        self.git('checkout', '-q', '--', RPC)
        mtimes.record(self.root, self.target)
        self.checkout_now()
        shutil.rmtree(self.root / VENDOR / 'rpc-rust')
        restored, _ = mtimes.restore(self.root, self.target)
        self.assertEqual(restored, 3)
        self.assertEqual(self.mtime(DUI), 1_700_000_000 * SECOND)

    def test_a_directory_of_the_rebuilt_tree_keeps_its_cached_time(self):
        # The rebuilt tree is not tracked: its directories are named by the files on disk.
        self.write(mtimes.TREE + '/crates/bevy_ecs/src/lib.rs', 'pub struct World;\n')
        folder = mtimes.TREE + '/crates/bevy_ecs/src'
        self.set_mtime(folder, 1_700_000_000 * SECOND + 250_000_000)
        mtimes.record(self.root, self.target)
        now = time.time_ns()
        self.set_mtime(folder, now)
        mtimes.restore(self.root, self.target)
        self.assertEqual(self.mtime(folder), 1_700_000_000 * SECOND + 250_000_000)
        self.write(mtimes.TREE + '/crates/bevy_ecs/src/world.rs', 'pub fn spawn() {}\n')
        after = self.mtime(folder)
        mtimes.restore(self.root, self.target)
        self.assertEqual(self.mtime(folder), after)

    def test_the_manifest_survives_the_native_cache_pruning(self):
        # tooling/bevy-target-cache.py removes only units' hashed entries from a profile's .fingerprint directory.
        spec = importlib.util.spec_from_file_location('bevy_target_cache', Path(__file__).parents[1] / 'bevy-target-cache.py')
        cache = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(cache)
        manifest = self.target / 'release/.fingerprint' / mtimes.MANIFEST
        manifest.parent.mkdir(parents=True, exist_ok=True)
        manifest.write_text('{}')
        (self.target / 'release/deps').mkdir(parents=True, exist_ok=True)
        (self.target / 'release/decentra-bevy').write_text('binary')
        cache.prune_target(self.target, [])
        cache.prune_generations(self.target, set(), [])
        self.assertTrue(manifest.is_file())
        self.assertFalse((self.target / 'release/decentra-bevy').exists())


if __name__ == '__main__':
    unittest.main()
