"""The migration engine resumes, dry-runs and re-imports from a point, and every manifest compiles."""
import contextlib
import dataclasses
import datetime
import gzip
import hashlib
import io
import itertools
import json
import os
from pathlib import Path
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import textwrap
import unittest
import urllib.error
import urllib.parse

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT))

from tooling.tests.migration_comms_cases import CommsMigrationCases
from tooling.tests.migration_social_cases import SocialMigrationCases, ingest_id, ingest_namespace, NW_SOURCE
from tooling.tests.migration_worlds_cases import WorldsMigrationCases
from tooling.tests.migration_financial_cases import FinancialMigrationCases
from tooling.tests.migration_content_cases import ContentMigrationCases

from tooling.tests.migration_harness import blobs, migrate, pattern, private_postgres_cluster, validate_test_server
CHUNK = blobs.CHUNK_SIZE


def put_upstream(root, key, data):
    (root / blobs.shard(key)).mkdir(parents=True, exist_ok=True)
    (root / blobs.shard(key) / key).write_bytes(data)

MANIFEST = textwrap.dedent('''
    name = "toy"
    repository = "example/toy"
    revision = "0"
    database_env = "TOY_DATABASE_URL"

    [[step]]
    name = "things"
    targets = ["app.things"]
    extract = "things.extract.sql"
    load = "things.load.sql"
    key = ["id"]
    watermark = "updated_at"
    columns = [
      { name = "id", type = "integer" },
      { name = "title", type = "text" },
      { name = "updated_at", type = "timestamptz" },
    ]

    [[step]]
    name = "tags"
    targets = ["app.tags"]
    extract = "tags.extract.sql"
    load = "tags.load.sql"
    key = ["name"]
    columns = [{ name = "name", type = "text" }, { name = "n", type = "integer" }]
''')

FILES = {
    'source.toml': MANIFEST,
    'things.extract.sql': "SELECT id, title, updated_at AT TIME ZONE 'UTC' AS updated_at FROM things\n",
    'things.load.sql': textwrap.dedent('''
        -- upsert
        INSERT INTO app.things (id, title, updated_at)
        SELECT id, title, updated_at FROM stage
        ON CONFLICT (id) DO UPDATE SET title = EXCLUDED.title, updated_at = EXCLUDED.updated_at;
    '''),
    'tags.extract.sql': 'SELECT name, n FROM tags\n',
    'tags.load.sql': 'INSERT INTO app.tags SELECT name, n FROM stage ON CONFLICT (name) DO UPDATE SET n = EXCLUDED.n;\n',
}


def write_source(root, files=FILES, name='toy'):
    directory = root / name
    directory.mkdir(parents=True)
    for file, text in files.items():
        (directory / file).write_text(text)
    return directory


class HarnessImports(unittest.TestCase):
    def test_when_imported_both_ways_it_should_share_one_engine(self):
        script = ("import importlib, sys\n"
                  "sys.path[:0] = ['tooling/tests', '.']\n"
                  "first = importlib.import_module(sys.argv[1])\n"
                  "second = importlib.import_module(sys.argv[2])\n"
                  "assert first.migrate.MigrationError is second.migrate.MigrationError\n"
                  "camera = importlib.import_module('tooling.tests.test_camera_migration')\n"
                  "assert camera.migrate is first.migrate\n")
        names = ('test_migration', 'tooling.tests.migration_harness')
        for order in (names, names[::-1]):
            with self.subTest(first=order[0]):
                subprocess.run([sys.executable, '-c', script, *order], cwd=ROOT, check=True)


class Manifests(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)

    def test_when_a_manifest_is_valid_it_should_load_with_its_cursor(self):
        source = migrate.load_source(write_source(self.tmp))
        self.assertEqual([s.cursor for s in source.steps], [['updated_at', 'id'], ['name']])

    def test_when_the_builder_collections_load_it_should_take_the_forum_origin_from_forum_url(self):
        step = next(s for s in migrate.load_source(migrate.SOURCES / 'builder-server').steps if s.name == 'collection')
        with unittest.mock.patch.dict(os.environ, FORUM_URL='https://forum.example.test'):
            self.assertIn("\\set forum_url 'https://forum.example.test'", migrate.step_vars(step, False))
        for refused in ('', 'forum.example.test', 'ftp://forum.example.test', 'https://forum.example.test/',
                        'https://forum.example.test/t', 'https://forum.example.test?x', 'https://user@forum.example.test',
                        'https://forum.example.test#x', "https://forum.example.test'"):
            with unittest.mock.patch.dict(os.environ, FORUM_URL=refused):
                with self.assertRaisesRegex(migrate.MigrationError, 'FORUM_URL', msg=refused):
                    migrate.step_vars(step, False)
        other = next(s for s in migrate.load_source(migrate.SOURCES / 'builder-server').steps if s.name == 'item')
        with unittest.mock.patch.dict(os.environ, FORUM_URL=''):
            self.assertFalse(any('forum_url' in v for v in migrate.step_vars(other, False)))

    def test_when_a_step_requires_a_relation_it_should_name_it_and_read_nothing_without_it(self):
        write_source(self.tmp, {**FILES, 'source.toml': MANIFEST.replace('key = ["id"]', 'key = ["id"]\nrequires = 1')})
        with self.assertRaisesRegex(migrate.MigrationError, '`requires` must name a source relation'):
            migrate.discover(self.tmp)
        step = migrate.load_source(write_source(self.tmp / 'valid')).steps[0]
        self.assertIsNone(step.requires)
        empty = migrate.extract_text(dataclasses.replace(step, extract=None))
        self.assertTrue(empty.startswith('SELECT ') and empty.endswith(' WHERE false'), empty)
        self.assertIn(empty, migrate.extract_sql(dataclasses.replace(step, extract=None), None, None))

    def test_when_shared_window_is_not_a_boolean_it_should_refuse(self):
        write_source(self.tmp, {**FILES, 'source.toml': MANIFEST.replace('database_env = "TOY_DATABASE_URL"',
                                                                         'database_env = "TOY_DATABASE_URL"\nshared_window = 1')})
        with self.assertRaisesRegex(migrate.MigrationError, '`shared_window` must be a boolean'):
            migrate.discover(self.tmp)

    def test_when_loading_the_builder_manifest_every_step_but_the_whole_ones_should_walk_by_a_watermark(self):
        source = migrate.load_source(migrate.SOURCES / 'builder-server')
        self.assertTrue(source.shared_window)
        self.assertEqual({s.name: s.watermark for s in source.steps},
                         {'collection': 'updated_at', 'item': 'changed_at', 'item_content': 'changed_at',
                          'virtual_third_party': 'updated_at', 'collection_curation': None, 'item_curation': None,
                          'collection_event': 'changed_at', 'slot_usage_cheque': None})

    def test_when_a_cursor_column_is_undeclared_it_should_refuse(self):
        write_source(self.tmp, {**FILES, 'source.toml': MANIFEST.replace('key = ["id"]', 'key = ["uuid"]')})
        with self.assertRaisesRegex(migrate.MigrationError, "cursor column 'uuid'"):
            migrate.discover(self.tmp)

    def test_when_the_watermark_is_not_timestamptz_it_should_refuse(self):
        manifest = MANIFEST.replace('name = "updated_at", type = "timestamptz"', 'name = "updated_at", type = "timestamp"')
        write_source(self.tmp, {**FILES, 'source.toml': manifest})
        with self.assertRaisesRegex(migrate.MigrationError, 'must be typed timestamptz'):
            migrate.discover(self.tmp)

    def test_when_a_whole_step_has_a_watermark_it_should_refuse(self):
        manifest = MANIFEST.replace('watermark = "updated_at"', 'watermark = "updated_at"\nwhole = true')
        write_source(self.tmp, {**FILES, 'source.toml': manifest})
        with self.assertRaisesRegex(migrate.MigrationError, 'takes no watermark'):
            migrate.discover(self.tmp)

    def test_when_a_load_controls_the_transaction_it_should_refuse(self):
        write_source(self.tmp, {**FILES, 'tags.load.sql': 'COMMIT;\nINSERT INTO app.tags SELECT * FROM stage;\n'})
        with self.assertRaisesRegex(migrate.MigrationError, 'must not control the transaction'):
            migrate.discover(self.tmp)

    def test_when_an_extract_has_two_statements_it_should_refuse(self):
        write_source(self.tmp, {**FILES, 'tags.extract.sql': 'SELECT name, n FROM tags; SELECT 1\n'})
        with self.assertRaisesRegex(migrate.MigrationError, 'single statement'):
            migrate.discover(self.tmp)

    def test_when_sources_depend_on_each_other_it_should_order_them(self):
        write_source(self.tmp)
        write_source(self.tmp, {**FILES, 'source.toml': MANIFEST.replace('name = "toy"', 'name = "aaa"')
                                .replace('database_env = "TOY_DATABASE_URL"', 'database_env = "AAA_URL"\nafter = ["toy"]')},
                     name='aaa')
        self.assertEqual([s.name for s in migrate.ordered(migrate.discover(self.tmp), ['all'])], ['toy', 'aaa'])

    def test_when_an_unrelated_manifest_is_broken_it_should_still_load_the_selected_one(self):
        write_source(self.tmp)
        write_source(self.tmp, {**FILES, 'source.toml': MANIFEST.replace('name = "toy"', 'name = "wip"')
                                .replace('database_env = "TOY_DATABASE_URL"', 'database_env = "WIP_URL"'),
                                'tags.load.sql': 'COMMIT;\n'}, name='wip')
        self.assertEqual(list(migrate.discover(self.tmp, ['toy'])), ['toy'])
        with self.assertRaisesRegex(migrate.MigrationError, 'wip'):
            migrate.discover(self.tmp, ['all'])

    def test_when_sources_form_a_cycle_it_should_refuse(self):
        write_source(self.tmp, {**FILES, 'source.toml': MANIFEST.replace('database_env = "TOY_DATABASE_URL"',
                                                                         'database_env = "TOY_URL"\nafter = ["toy"]')})
        with self.assertRaisesRegex(migrate.MigrationError, 'cycle'):
            migrate.ordered(migrate.discover(self.tmp), ['all'])


class CutoverSelection(unittest.TestCase):
    def setUp(self):
        self.sources = migrate.discover(migrate.SOURCES)
        self.env = unittest.mock.patch.dict(os.environ, {
            'TARGET_DATABASE_URL': 'postgres://target/test',
            'SHOP_SERVER_DATABASE_URL': 'postgres://shop/test',
        }, clear=True)
        self.env.start()
        self.addCleanup(self.env.stop)

    def test_when_running_all_it_should_exclude_all_shop_and_credits_steps(self):
        args = migrate.parser().parse_args(['run', 'all', '--skip-unconfigured'])
        with unittest.mock.patch.object(migrate, 'ensure_checkpoint_table'), \
                unittest.mock.patch.object(migrate, 'read_checkpoints', return_value={}), \
                unittest.mock.patch.object(migrate, 'run_step', return_value=(0, 'no writes')) as run, \
                contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(migrate.cmd_run(args, self.sources), 0)
        self.assertEqual([(c.args[0].source, c.args[0].name) for c in run.call_args_list],
                         [])

    def test_when_dry_running_all_since_last_it_should_still_exclude_financial_steps(self):
        args = migrate.parser().parse_args(['run', 'all', '--dry-run', '--since', 'last', '--skip-unconfigured'])
        os.environ['CREDITS_SERVER_DATABASE_URL'] = 'postgres://credits/test'
        with unittest.mock.patch.object(migrate, 'read_checkpoints', return_value={}), \
                unittest.mock.patch.object(migrate, 'dry_run') as dry, \
                contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(migrate.cmd_run(args, self.sources), 0)
        self.assertEqual([step.name for step, _, _ in dry.call_args.args[0]],
                         [])

    def test_when_all_explicitly_selects_a_financial_step_it_should_fail_before_connecting(self):
        for step in ('ledger', 'treasury_ledger', 'treasury_guard'):
            with self.subTest(step=step), unittest.mock.patch.object(migrate, 'database_url') as connect:
                args = migrate.parser().parse_args(['run', 'all', '--step', step])
                with self.assertRaisesRegex(migrate.MigrationError, 'cutover steps require an explicit source'):
                    migrate.cmd_run(args, self.sources)
                connect.assert_not_called()

    def test_when_running_all_it_should_exclude_every_shop_schema_source(self):
        selected = migrate.run_sources(self.sources, ['all'])
        self.assertTrue(selected)
        self.assertFalse(set(migrate.EXCLUDED_FROM_ALL) & {source.name for source in selected})
        for source in selected:
            for step in source.steps:
                self.assertFalse(any(target.startswith(('shop.', 'credits.')) for target in step.targets))

    def test_when_world_blocking_configuration_is_unavailable_it_should_refuse(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / 'blocked.json'
            for value in (None, {}, ['blocked.eth']):
                with self.subTest(value=value):
                    path.write_text(json.dumps(value))
                    with self.assertRaises(migrate.MigrationError):
                        migrate.validate_worlds_blocked_names(path)
            path.write_text('[]')
            self.assertIsNone(migrate.validate_worlds_blocked_names(path))
        with self.assertRaises(migrate.MigrationError):
            migrate.validate_worlds_blocked_names(None)

    def test_when_world_blocklist_export_is_missing_it_should_stop_before_connecting(self):
        source = self.sources['worlds-content-server']
        os.environ[source.database_env] = 'postgres://worlds/test'
        for flags in ([], ['--dry-run']):
            with self.subTest(flags=flags), unittest.mock.patch.object(migrate, 'database_url') as connect:
                args = migrate.parser().parse_args(['run', 'worlds-content-server', *flags])
                with self.assertRaisesRegex(migrate.MigrationError, 'worlds-blocked-names'):
                    migrate.cmd_run(args, self.sources)
                connect.assert_not_called()

    def test_world_blocklist_accepts_the_effective_target_exact_name_set(self):
        with tempfile.TemporaryDirectory() as folder:
            source = Path(folder) / 'source.json'
            target = Path(folder) / 'target.json'
            source.write_text(json.dumps([' blocked.eth ', 'BLOCKED.ETH', 'other.eth']))
            target.write_text(json.dumps(['BLOCKED.ETH', ' other.eth ', 'target-only.eth']))
            self.assertIsNone(migrate.validate_worlds_blocked_names(source, target))

    def test_world_blocklist_refuses_target_blocks_with_different_matching_semantics(self):
        source = self.sources['worlds-content-server']
        os.environ[source.database_env] = 'postgres://worlds/test'
        with tempfile.TemporaryDirectory() as folder:
            origin = Path(folder) / 'source.json'
            target = Path(folder) / 'target.json'
            origin.write_text(json.dumps(['blocked.eth']))
            target.write_text(json.dumps(['blocked', 'block']))
            args = migrate.parser().parse_args(['run', source.name, '--dry-run',
                                                 '--worlds-blocked-names', str(origin),
                                                 '--target-worlds-blocked-names', str(target)])
            with unittest.mock.patch.object(migrate, 'database_url') as connect:
                with self.assertRaisesRegex(migrate.MigrationError, 'omits 1 source exact-name block'):
                    migrate.cmd_run(args, self.sources)
                connect.assert_not_called()

    def test_world_retention_applies_to_settings_scenes_and_places_extracts(self):
        with tempfile.TemporaryDirectory() as folder:
            source = Path(folder) / 'blocked.json'
            source.write_text('[]')
            preserved = Path(folder) / 'preserved.json'
            preserved.write_text('[" Local.ETH "]')
            for name in ('worlds-content-server', 'places'):
                os.environ[self.sources[name].database_env] = 'postgres://upstream/test'
            args = migrate.parser().parse_args(['run', 'places', 'worlds-content-server', '--dry-run',
                                                 '--worlds-blocked-names', str(source),
                                                 '--worlds-preserve-target-names', str(preserved)])
            with unittest.mock.patch.object(migrate, 'database_url', return_value='postgres://target/test'), \
                    unittest.mock.patch.object(migrate, 'read_checkpoints', return_value={}), \
                    unittest.mock.patch.object(migrate, 'dry_run') as dry, \
                    contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(migrate.cmd_run(args, self.sources), 0)
            by_name = {(step.source, step.name): step for step, _, _ in dry.call_args.args[0]}
            for key, column in migrate.PRESERVED_WORLD_COLUMNS.items():
                self.assertIn(f"""NOT coalesce(lower(btrim(e."{column}")) IN ('local.eth'), false)""",
                              migrate.extract_sql(by_name[key], None, None))
            self.assertEqual(by_name['worlds-content-server', 'quota_block'].preserve_worlds, ())

    def test_later_places_walk_requires_a_preserve_file_after_a_scoped_worlds_checkpoint(self):
        os.environ[self.sources['places'].database_env] = 'postgres://upstream/test'
        args = migrate.parser().parse_args(['run', 'places', '--step', 'place', '--dry-run'])
        with unittest.mock.patch.object(migrate, 'database_url', return_value='postgres://target/test'), \
                unittest.mock.patch.object(migrate, 'read_checkpoints',
                                           return_value={('worlds-content-server', 'world@abcd'): None}), \
                unittest.mock.patch.object(migrate, 'dry_run') as dry, \
                contextlib.redirect_stdout(io.StringIO()):
            with self.assertRaisesRegex(migrate.MigrationError, 'scoped Places or Worlds checkpoint'):
                migrate.cmd_run(args, self.sources)
            dry.assert_not_called()
            with tempfile.TemporaryDirectory() as folder:
                preserve = Path(folder) / 'preserve.json'
                preserve.write_text('[]')
                args.worlds_preserve_target_names = preserve
                self.assertEqual(migrate.cmd_run(args, self.sources), 0)
            dry.assert_called_once()

    def test_when_a_cutover_step_is_explicitly_selected_it_should_include_its_guard_first(self):
        for source, step, guard in [('credits-server', 'ledger', 'cutover_guard'),
                                    ('credits-server', 'card_dispute', 'cutover_guard'),
                                    ('shop-server', 'treasury_ledger', 'treasury_guard')]:
            with self.subTest(source=source):
                selected = migrate.run_sources(self.sources, [source], [step])
                self.assertEqual([s.name for s in selected[0].steps], [guard, step])

    def test_when_allowing_an_empty_upstream_it_should_mark_only_the_named_step(self):
        selected = migrate.allow_empty_steps(migrate.run_sources(self.sources, ['credits-server']),
                                             ['credits-server/wallet_flag'])
        self.assertEqual([s.name for s in selected[0].steps if s.allow_empty], ['wallet_flag'])
        self.assertIn("set_config('dcl_migration.allow_empty', 'on', false)",
                      '\n'.join(migrate.step_vars(next(s for s in selected[0].steps if s.allow_empty), False)))

    def test_when_allowing_an_empty_upstream_for_an_unselected_step_it_should_refuse(self):
        with self.assertRaisesRegex(migrate.MigrationError, '--allow-empty names no selected step'):
            migrate.allow_empty_steps(migrate.run_sources(self.sources, ['credits-server']),
                                      ['social-service-ea/community_members'])

    def test_when_explicitly_running_a_source_it_should_retain_all_steps_and_checks_should_still_cover_all(self):
        for source in ('credits-server', 'shop-server'):
            with self.subTest(source=source):
                self.assertEqual(migrate.run_sources(self.sources, [source])[0].steps, self.sources[source].steps)
        self.assertIn('credits-server', [s.name for s in migrate.ordered(self.sources, ['all'])])


class WorldStorageScope(unittest.TestCase):
    def test_every_world_storage_load_should_scope_rows_the_same_way(self):
        folder = migrate.SOURCES / 'world-storage-service'
        blocks = {f.name: re.search(r'-- ── scope .*?-- ── end scope ──', f.read_text(), re.S)
                  for f in sorted(folder.glob('*_storage.load.sql')) + [folder / 'env_variable.load.sql']}
        self.assertTrue(all(blocks.values()), blocks)
        self.assertEqual(len({b.group(0) for b in blocks.values()}), 1)


class IngestIds(unittest.TestCase):
    def test_every_notification_load_should_derive_ingest_ids_the_same_way(self):
        blocks = {name: re.search(r'-- ── ingest id .*?-- ── end ingest id ──', (NW_SOURCE / name).read_text(), re.S)
                  for name in ('notification.load.sql', 'broadcast_read.load.sql', 'broadcast.load.sql')}
        self.assertTrue(all(blocks.values()), blocks)
        self.assertEqual(len({b.group(0) for b in blocks.values()}), 1)

    def test_the_loads_should_hash_in_the_ingest_endpoint_namespace(self):
        sql = (NW_SOURCE / 'notification.load.sql').read_text()
        self.assertIn(f"'\\x{ingest_namespace().hex}'::bytea", sql)

    def test_the_reference_ids_should_stay_pinned(self):
        self.assertEqual(ingest_id('governance_proposal_enacted', '0x' + 'b' * 40, 'prop-1'),
                         '919ae02f-94a8-5a7e-892a-a08fce1d56fa')
        self.assertEqual(ingest_id('governance_announcement', None, 'ann-1'), 'f7f21e31-00d8-505f-8435-7d054405305c')


class Connections(unittest.TestCase):
    def test_when_given_a_url_it_should_keep_credentials_out_of_argv(self):
        env = migrate.connection_env('postgres://reader:s%40cret@db.example:6543/places?sslmode=require',
                                     read_only=True)
        self.assertEqual((env['PGHOST'], env['PGPORT'], env['PGUSER'], env['PGPASSWORD'], env['PGDATABASE'],
                          env['PGSSLMODE']), ('db.example', '6543', 'reader', 's@cret', 'places', 'require'))
        self.assertIn('default_transaction_read_only=on', env['PGOPTIONS'])
        self.assertIn('TimeZone=UTC', env['PGOPTIONS'])

    def test_when_a_remote_url_names_no_sslmode_it_should_verify_the_certificate(self):
        with unittest.mock.patch.dict(os.environ, {}, clear=True):
            env = migrate.connection_env('postgres://reader@db.example/places')
        self.assertEqual(env['PGSSLMODE'], 'verify-full')

    def test_when_the_operator_sets_pgsslmode_it_should_keep_it(self):
        with unittest.mock.patch.dict(os.environ, {'PGSSLMODE': 'require', 'PGPASSWORD': 'stale'}, clear=True):
            env = migrate.connection_env('postgres://reader@db.example/places')
        self.assertEqual((env['PGSSLMODE'], env.get('PGPASSWORD')), ('require', None))

    def test_when_the_host_is_local_it_should_leave_sslmode_to_libpq(self):
        with unittest.mock.patch.dict(os.environ, {}, clear=True):
            env = migrate.connection_env('postgres://postgres@127.0.0.1:5432/places')
        self.assertNotIn('PGSSLMODE', env)

    def test_when_quoting_a_path_for_psql_it_should_survive_quotes_and_spaces(self):
        self.assertEqual(migrate.psql_path("/tmp/a b/it's.sql"), "'/tmp/a b/it''s.sql'")

    def test_when_given_an_unknown_parameter_it_should_refuse(self):
        with self.assertRaisesRegex(migrate.MigrationError, 'unsupported'):
            migrate.connection_env('postgres://h/db?weird=1')

    def test_when_quoting_a_literal_it_should_double_single_quotes(self):
        self.assertEqual(migrate.literal("it's"), "'it''s'")

    def test_when_psql_exits_before_reading_the_extract_it_should_report_it_and_clean_up(self):
        proc = unittest.mock.Mock(returncode=2)
        proc.stdin.write.side_effect = BrokenPipeError
        proc.wait.return_value = 2
        proc.poll.return_value = 2
        step = migrate.load_source(write_source(Path(self.enterContext(tempfile.TemporaryDirectory())))).steps[0]
        with unittest.mock.patch.object(migrate.subprocess, 'Popen', return_value=proc):
            with self.assertRaisesRegex(migrate.MigrationError, 'psql exited 2'):
                migrate.ExtractStream(step, 'postgres://127.0.0.1/x', 'SELECT 1;')
        proc.stdout.close.assert_called_once()


class AfterOrder(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)
        write_source(self.tmp)
        child = {**FILES, 'source.toml': MANIFEST.replace('name = "toy"', 'name = "child"\nafter = ["toy"]')
                 .replace('TOY_DATABASE_URL', 'CHILD_DATABASE_URL')}
        write_source(self.tmp, child, 'child')
        self.sources = migrate.discover(self.tmp)
        env = unittest.mock.patch.dict(os.environ, {'TOY_DATABASE_URL': 'postgres://toy/x',
                                                    'CHILD_DATABASE_URL': 'postgres://child/x',
                                                    'TARGET_DATABASE_URL': 'postgres://target/x'})
        env.start()
        self.addCleanup(env.stop)

    def run_child(self, checkpoints, *extra):
        args = migrate.parser().parse_args(['run', 'child', *extra])
        with unittest.mock.patch.object(migrate, 'ensure_checkpoint_table'), \
                unittest.mock.patch.object(migrate, 'read_checkpoints', return_value=checkpoints), \
                unittest.mock.patch.object(migrate, 'run_step', return_value=(0, 'no writes')) as run, \
                contextlib.redirect_stdout(io.StringIO()):
            migrate.cmd_run(args, self.sources)
        return [(c.args[0].source, c.args[0].name) for c in run.call_args_list]

    def test_when_the_parent_never_completed_it_should_refuse(self):
        with self.assertRaisesRegex(migrate.MigrationError, 'child runs after toy'):
            self.run_child({})

    def test_when_the_parent_completed_earlier_it_should_run_alone(self):
        done = migrate.Checkpoint(walk_started_at='2026-01-01T00:00:00Z', completed_at='2026-01-01T00:01:00Z',
                                  last_completed_walk_started_at='2026-01-01T00:00:00Z')
        self.assertEqual(self.run_child({('toy', 'things'): done, ('toy', 'tags'): done}),
                         [('child', 'things'), ('child', 'tags')])

    def test_when_the_parent_is_skipped_as_unconfigured_it_should_refuse(self):
        with unittest.mock.patch.dict(os.environ, {'TOY_DATABASE_URL': ''}):
            args = migrate.parser().parse_args(['run', 'toy', 'child', '--skip-unconfigured'])
            with unittest.mock.patch.object(migrate, 'ensure_checkpoint_table'), \
                    unittest.mock.patch.object(migrate, 'read_checkpoints', return_value={}), \
                    contextlib.redirect_stdout(io.StringIO()), \
                    self.assertRaisesRegex(migrate.MigrationError, 'child runs after toy'):
                migrate.cmd_run(args, self.sources)


class Walks(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)
        steps = migrate.load_source(write_source(self.tmp)).steps
        self.watermarked, self.plain = steps
        self.overlap = datetime.timedelta(minutes=10)

    def plan(self, step, checkpoint, since=None, since_last=False, restart=False, floor=None):
        return migrate.plan_walk(step, checkpoint, since=since, since_last=since_last, overlap=self.overlap,
                                 restart=restart, floor=floor)

    def test_when_a_walk_was_interrupted_it_should_resume_its_cursor(self):
        cp = migrate.Checkpoint(cursor=['2026-01-01 00:00:00+00', '7'], walk_started_at='2026-02-01T00:00:00Z',
                                walk_rows=10)
        walk = self.plan(self.watermarked, cp)
        self.assertEqual((walk.cursor, walk.fresh, walk.rows), (cp.cursor, False, 10))

    def test_when_a_different_since_is_given_after_a_completed_walk_it_should_start_a_new_walk(self):
        cp = migrate.Checkpoint(cursor=['2026-01-31 00:00:00+00', '1'], walk_started_at='2026-02-01T00:00:00Z',
                                completed_at='2026-02-01T01:00:00Z',
                                last_completed_walk_started_at='2026-02-01T00:00:00Z')
        walk = self.plan(self.watermarked, cp, since='2026-01-01T00:00:00Z')
        self.assertEqual((walk.cursor, walk.since, walk.fresh), (None, '2026-01-01T00:00:00Z', True))

    def test_when_a_different_since_is_given_over_an_interrupted_walk_it_should_refuse(self):
        cp = migrate.Checkpoint(cursor=['2026-01-31 00:00:00+00', '1'], walk_started_at='2026-02-01T00:00:00Z')
        with self.assertRaisesRegex(migrate.MigrationError, 'interrupted.*--restart'):
            self.plan(self.watermarked, cp, since='2026-01-01T00:00:00Z')

    def test_when_since_is_last_it_should_subtract_the_overlap(self):
        cp = migrate.Checkpoint(cursor=['2026-02-01 00:30:00+00', '1'], walk_started_at='2026-02-01T00:00:00Z',
                                completed_at='2026-02-01T01:00:00Z',
                                last_completed_walk_started_at='2026-02-01T00:00:00Z')
        self.assertEqual(self.plan(self.watermarked, cp, since_last=True).since, '2026-01-31T23:50:00Z')

    def test_when_continuing_a_completed_walk_it_should_reread_the_overlap(self):
        cp = migrate.Checkpoint(cursor=['2026-02-01 00:30:00+00', '1'], walk_started_at='2026-02-01T00:00:00Z',
                                completed_at='2026-02-01T01:00:00Z',
                                last_completed_walk_started_at='2026-02-01T00:00:00Z')
        walk = self.plan(self.watermarked, cp)
        self.assertEqual((walk.cursor, walk.since, walk.fresh), (None, '2026-01-31T23:50:00Z', True))

    def test_when_the_last_cursor_is_older_than_the_walk_it_should_reread_from_the_cursor(self):
        cp = migrate.Checkpoint(cursor=['2026-01-01 06:00:00+00', '1'], walk_started_at='2026-02-01T00:00:00Z',
                                completed_at='2026-02-01T01:00:00Z',
                                last_completed_walk_started_at='2026-02-01T00:00:00Z')
        self.assertEqual(self.plan(self.watermarked, cp).since, '2026-01-01T05:50:00Z')

    def test_when_since_is_last_before_any_walk_completed_it_should_resume_the_interrupted_one(self):
        cp = migrate.Checkpoint(cursor=['2026-01-01 00:00:00+00', '7'], walk_started_at='2026-02-01T00:00:00Z',
                                walk_rows=10)
        walk = self.plan(self.watermarked, cp, since_last=True)
        self.assertEqual((walk.cursor, walk.fresh, walk.rows), (cp.cursor, False, 10))

    def test_when_the_last_watermark_is_infinity_it_should_reread_from_the_walk_start(self):
        cp = migrate.Checkpoint(cursor=['infinity', '1'], walk_started_at='2026-02-01T00:00:00Z',
                                completed_at='2026-02-01T01:00:00Z',
                                last_completed_walk_started_at='2026-02-01T00:00:00Z')
        self.assertEqual(self.plan(self.watermarked, cp).since, '2026-01-31T23:50:00Z')

    def test_when_the_last_watermark_is_before_the_common_era_it_should_walk_everything(self):
        cp = migrate.Checkpoint(cursor=['0044-03-15 00:00:00+00 BC', '1'], walk_started_at='2026-02-01T00:00:00Z',
                                completed_at='2026-02-01T01:00:00Z',
                                last_completed_walk_started_at='2026-02-01T00:00:00Z')
        walk = self.plan(self.watermarked, cp)
        self.assertEqual((walk.since, walk.cursor, walk.fresh), (None, None, True))

    def test_when_the_source_shares_its_window_it_should_reread_from_the_earliest_step_start(self):
        cp = migrate.Checkpoint(cursor=['2026-02-01 00:30:00+00', '1'], walk_started_at='2026-02-01T00:20:00Z',
                                completed_at='2026-02-01T01:00:00Z',
                                last_completed_walk_started_at='2026-02-01T00:20:00Z')
        self.assertEqual(self.plan(self.watermarked, cp).since, '2026-02-01T00:10:00Z')
        self.assertEqual(self.plan(self.watermarked, cp, floor='2026-02-01T00:00:00Z').since, '2026-01-31T23:50:00Z')
        self.assertEqual(self.plan(self.watermarked, cp, floor='2026-02-01T00:40:00Z').since, '2026-02-01T00:10:00Z')

    def test_when_a_step_gained_a_watermark_its_old_key_cursor_should_catch_up_from_the_last_walk(self):
        cp = migrate.Checkpoint(cursor=['11111111-1111-4111-8111-111111111111'], walk_started_at='2026-02-01T00:00:00Z',
                                completed_at='2026-02-01T01:00:00Z',
                                last_completed_walk_started_at='2026-02-01T00:00:00Z')
        walk = self.plan(self.watermarked, cp)
        self.assertEqual((walk.cursor, walk.since, walk.fresh), (None, '2026-01-31T23:50:00Z', True))
        interrupted = migrate.Checkpoint(cursor=['11111111-1111-4111-8111-111111111111'],
                                         walk_started_at='2026-02-01T00:00:00Z')
        with self.assertRaisesRegex(migrate.MigrationError, 'does not match.*--restart'):
            migrate.extract_sql(self.watermarked, None, self.plan(self.watermarked, interrupted).cursor)

    def test_when_a_step_has_no_watermark_it_should_rescan_after_completing(self):
        cp = migrate.Checkpoint(cursor=['T9'], walk_started_at='2026-02-01T00:00:00Z', completed_at='2026-02-01T00:01:00Z')
        self.assertIsNone(self.plan(self.plain, cp).cursor)
        self.assertIsNone(self.plan(self.plain, cp, since='2026-01-01T00:00:00Z').since)

    def test_when_a_whole_step_was_left_part_way_it_should_read_the_whole_set_again(self):
        whole = dataclasses.replace(self.plain, whole=True)
        cp = migrate.Checkpoint(cursor=['T9'], walk_started_at='2026-02-01T00:00:00Z', walk_rows=9)
        walk = self.plan(whole, cp, since_last=True)
        self.assertEqual((walk.cursor, walk.since, walk.fresh), (None, None, True))


class Cids(unittest.TestCase):
    """The golden vectors of library/dcl-auth/src/hash.rs."""

    def test_when_hashing_v1_it_should_match_the_node(self):
        self.assertEqual(blobs.hash_bytes_v1(b''), 'bafkreihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku')
        self.assertEqual(blobs.hash_bytes_v1(b'hello world'),
                         'bafkreifzjut3te2nhyekklss27nh3k72ysco7y32koao5eei66wof36n5e')
        self.assertTrue(blobs.hash_bytes_v1(b'\xaa' * CHUNK).startswith('bafkrei'))
        self.assertTrue(blobs.hash_bytes_v1(b'\xaa' * (CHUNK + 1)).startswith('bafy'))

    def test_when_hashing_v1_past_one_tree_level_it_should_match_the_node(self):
        self.assertEqual(blobs.hash_bytes_v1(pattern(175 * CHUNK + 7)),
                         'bafybeihh7afuh5inawukv67gg6vxlpvb3zgw6rkpw7tymous2idoydpxpi')

    def test_when_hashing_v0_it_should_match_both_upstream_spellings(self):
        hasher = blobs.Hasher(unixfs_v0=True)
        hasher.update(b'hello world')
        self.assertEqual(hasher.v0(), 'QmaozNR7DZHQK1ZcU9p7QdrshMvXqWK6gpu5rmrkPdT3L4')
        self.assertEqual(hasher.v0_unixfs(), 'Qmf412jQZiuVUtdgnB36FXFX7xg5V6KEbSJ4dpQuhkLyfD')
        self.assertEqual(blobs.hash_bytes_v0_unixfs(b''), 'QmbFMke1KXqnYyBBWxB74N4c5SBnJMVAiMNRcGu6x1AwQH')
        self.assertEqual(blobs.hash_bytes_v0_unixfs(pattern(CHUNK + 1)), 'QmUSjGawaz4ptvREcMKSMJneWCa5j8dAz2wSAAvHtW2rnB')
        self.assertEqual(blobs.hash_bytes_v0_unixfs(pattern(CHUNK * 3)), 'QmSuzytMNMmTQC6hL7FG7CtoqWKoZpDiMHbcGeoDakJvAg')
        self.assertEqual(blobs.hash_bytes_v0_unixfs(pattern(CHUNK * 175)),
                         'Qmbp67kThKoJFnWu7pUgwCu81WttemMnD13oG4uj9DiY5E')

    def test_when_fed_in_pieces_it_should_hash_as_the_whole_buffer(self):
        for size in (0, 1, CHUNK - 1, CHUNK, CHUNK + 1, 3 * CHUNK + 5):
            data = pattern(size)
            for piece in (7, 4096, CHUNK - 1, CHUNK + 5):
                hasher = blobs.Hasher(unixfs_v0=True)
                for i in range(0, len(data), piece):
                    hasher.update(data[i:i + piece])
                self.assertEqual((hasher.v1(), hasher.v0_unixfs()),
                                 (blobs.hash_bytes_v1(data), blobs.hash_bytes_v0_unixfs(data)), (size, piece))


class BlobCopy(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)
        self.upstream = self.tmp / 'wcs'
        self.store = blobs.Store(self.tmp / 'node')

    def put(self, key, data, sharded=True, gzipped=False):
        directory = self.upstream / blobs.shard(key) if sharded else self.upstream
        directory.mkdir(parents=True, exist_ok=True)
        if gzipped:
            (directory / f'{key}.gzip').write_bytes(gzip.compress(data))
        else:
            (directory / key).write_bytes(data)

    def copy(self, key):
        return blobs.copy_one(blobs.FolderSource(self.upstream), self.store, key)

    def staging_files(self):
        return list((self.tmp / 'node').rglob('*.tmp'))

    def test_when_copying_a_cid_it_should_store_it_in_the_node_layout(self):
        data = pattern(CHUNK + 10)
        cid = blobs.hash_bytes_v1(data)
        self.put(cid, data)
        outcome = self.copy(cid)
        self.assertEqual((outcome.status, outcome.cid, outcome.size), ('copied', cid, len(data)))
        stored = self.tmp / 'node' / 'contents' / hashlib.sha1(cid.encode()).hexdigest()[:4] / cid
        self.assertEqual(stored.read_bytes(), data)
        self.assertEqual(self.staging_files(), [])

    def test_when_the_blob_is_already_stored_it_should_not_read_upstream(self):
        cid = blobs.hash_bytes_v1(b'x')
        self.put(cid, b'x')
        self.copy(cid)
        shutil.rmtree(self.upstream)
        self.upstream.mkdir()
        self.assertEqual(self.copy(cid).status, 'present')

    def test_when_the_stored_file_is_truncated_it_should_copy_it_again(self):
        data = pattern(CHUNK + 10)
        cid = blobs.hash_bytes_v1(data)
        self.put(cid, data)
        self.store.path(cid).parent.mkdir(parents=True)
        self.store.path(cid).write_bytes(data[:100])
        outcome = self.copy(cid)
        self.assertEqual((outcome.status, outcome.size), ('copied', len(data)))
        self.assertEqual(self.store.path(cid).read_bytes(), data)

    def test_when_a_thumbnail_destination_is_corrupt_it_should_replace_it(self):
        data = b'correct thumbnail'
        key = hashlib.sha256(data).hexdigest()
        cid = blobs.hash_bytes_v1(data)
        self.put(key, data)
        self.store.path(cid).parent.mkdir(parents=True)
        for damaged in (b'bad', b'x' * len(data)):
            with self.subTest(size=len(damaged)):
                self.store.path(cid).write_bytes(damaged)
                outcome = self.copy(key)
                self.assertEqual((outcome.status, outcome.cid, outcome.size), ('copied', cid, len(data)))
                self.assertEqual(self.store.path(cid).read_bytes(), data)
                self.assertEqual(self.store.intact(cid), len(data))
                self.assertEqual(self.staging_files(), [])

    def test_when_the_stored_file_has_its_recorded_size_it_should_count_as_held(self):
        cid = blobs.hash_bytes_v1(b'abc')
        self.put(cid, b'abc')
        self.copy(cid)
        self.assertTrue(self.store.has(cid, 3))
        self.assertFalse(self.store.has(cid, 4))

    def test_when_probing_a_wrong_folder_it_should_find_nothing_readable(self):
        self.upstream.mkdir()
        keys = [blobs.hash_bytes_v1(str(i).encode()) for i in range(40)]
        result = blobs.probe(blobs.FolderSource(self.upstream), keys + ['not a key'])
        self.assertEqual((result.readable, len(result.unreadable)), (0, blobs.PROBE_KEYS))

    def test_when_probing_a_folder_holding_some_keys_it_should_count_them(self):
        keys = [blobs.hash_bytes_v1(str(i).encode()) for i in range(4)]
        self.put(keys[2], b'2')
        result = blobs.probe(blobs.FolderSource(self.upstream), keys)
        self.assertEqual((result.readable, len(result.unreadable)), (1, 3))

    def test_when_every_new_key_is_lost_but_an_earlier_key_reads_it_should_count_the_source_readable(self):
        earlier = [blobs.hash_bytes_v1(str(i).encode()) for i in range(10)]
        for i, key in enumerate(earlier):
            self.put(key, str(i).encode())
        lost = blobs.hash_bytes_v1(b'lost')
        result = blobs.probe(blobs.FolderSource(self.upstream), [lost], reference=earlier)
        self.assertEqual((result.readable, list(result.unreadable)),
                         (blobs.PROBE_REFERENCE_KEYS, [lost]))

    def test_when_upstream_is_flat_or_gzipped_it_should_find_the_bytes(self):
        flat, packed = b'flat file', b'packed file'
        self.put(blobs.hash_bytes_v1(flat), flat, sharded=False)
        self.put(blobs.hash_bytes_v1(packed), packed, gzipped=True)
        self.assertEqual(self.copy(blobs.hash_bytes_v1(flat)).status, 'copied')
        self.assertEqual(self.copy(blobs.hash_bytes_v1(packed)).status, 'copied')

    def test_when_a_cidv0_names_unixfs_bytes_it_should_accept_them(self):
        data = b'legacy'
        key = blobs.hash_bytes_v0_unixfs(data)
        self.put(key, data)
        self.assertEqual(self.copy(key).cid, key)

    def test_when_a_thumbnail_is_keyed_by_sha256_it_should_store_it_under_its_cid(self):
        data = pattern(CHUNK * 2 + 3)
        key = hashlib.sha256(data).hexdigest()
        self.put(key, data)
        outcome = self.copy(key)
        self.assertEqual((outcome.status, outcome.cid), ('copied', blobs.hash_bytes_v1(data)))
        self.assertTrue(self.store.has(outcome.cid))
        self.assertEqual(self.staging_files(), [])

    def test_when_the_bytes_do_not_hash_to_the_key_it_should_store_nothing(self):
        key = blobs.hash_bytes_v1(b'expected')
        self.put(key, b'tampered')
        self.assertEqual(self.copy(key).status, 'corrupt')
        self.assertFalse(self.store.has(key))
        self.assertEqual(self.staging_files(), [])

    def test_when_upstream_lacks_the_object_or_the_key_is_no_id_it_should_say_so(self):
        self.upstream.mkdir()
        self.assertEqual(self.copy(blobs.hash_bytes_v1(b'gone')).status, 'missing')
        self.assertEqual(self.copy('../escape').status, 'invalid')

    def test_when_a_key_only_starts_with_an_id_it_should_be_invalid(self):
        self.upstream.mkdir()
        cid, sha = blobs.hash_bytes_v1(b'x'), hashlib.sha256(b'x').hexdigest()
        for key in (cid + '\n', cid + '\nmore', sha + '\n', 'Qm' + 'a' * 44 + '\n'):
            self.assertEqual(self.copy(key).status, 'invalid', repr(key))

    def test_when_a_read_keeps_failing_mid_stream_it_should_remove_the_staging_file(self):
        retry = unittest.mock.patch.object(blobs, 'RETRY_DELAY', 0)
        retry.start()
        self.addCleanup(retry.stop)
        data = pattern(blobs.READ_SIZE * 2)
        source = FakeFolder({blobs.hash_bytes_v1(data): data}, fail_reads={blobs.hash_bytes_v1(data): 99})
        outcome = blobs.copy_one(source, self.store, blobs.hash_bytes_v1(data))
        self.assertEqual(outcome.status, 'failed')
        self.assertIn('read failed 3 times', outcome.reason)
        self.assertEqual(source.opened, 3)
        self.assertEqual(self.staging_files(), [])

    def test_when_the_store_has_a_staging_file_of_that_name_it_should_not_follow_or_reuse_it(self):
        target = self.tmp / 'elsewhere'
        target.write_bytes(b'keep')
        cid = blobs.hash_bytes_v1(b'x')
        directory = self.tmp / 'node' / 'contents' / blobs.shard(cid)
        directory.mkdir(parents=True)
        seq = next(blobs._seq) + 1
        (directory / f'{cid}.{blobs.STAGING_TOKEN}.{seq}.tmp').symlink_to(target)
        with self.assertRaises(FileExistsError):
            self.store.staging(cid)
        self.assertEqual(target.read_bytes(), b'keep')

    def test_when_a_killed_run_left_staging_files_it_should_stage_under_new_names(self):
        cid = blobs.hash_bytes_v1(b'x')
        directory = self.tmp / 'node' / 'contents' / blobs.shard(cid)
        directory.mkdir(parents=True)
        for seq in range(4):
            (directory / f'{cid}.{os.getpid()}.{seq}.tmp').write_bytes(b'left by a killed run')
        path, out = self.store.staging(cid)
        out.close()
        self.assertRegex(path.name, rf'^{cid}\.import-[0-9a-f]{{16}}\.[0-9]+\.tmp$')

    def test_when_copying_many_keys_it_should_submit_a_bounded_window_in_order(self):
        keys = [blobs.hash_bytes_v1(str(i).encode()) for i in range(200)]
        source = FakeFolder({k: str(i).encode() for i, k in enumerate(keys)})
        consumed = []

        def feed():
            for k in keys:
                consumed.append(k)
                yield k

        outcomes = blobs.copy_all(source, self.store, feed(), workers=2)
        first = next(outcomes)
        self.assertLessEqual(len(consumed), 2 * 4 + 1)
        rest = list(outcomes)
        self.assertEqual([o.key for o in [first, *rest]], keys)
        self.assertTrue(all(o.status == 'copied' for o in [first, *rest]))


class FakeFolder:
    """An upstream whose reads can fail: `fail_reads[key]` reads raise after the first chunk."""

    def __init__(self, objects, fail_reads=None):
        self.objects, self.fail_reads, self.opened = objects, dict(fail_reads or {}), 0

    def open(self, key):
        self.opened += 1
        if key not in self.objects:
            raise blobs.Missing('absent upstream')
        body = FakeBody(self.objects[key], fail=self.fail_reads.get(key, 0) > 0)
        if key in self.fail_reads:
            self.fail_reads[key] -= 1
        return body


class FakeBody:
    def __init__(self, data, fail=False):
        self.stream, self.fail, self.reads = io.BytesIO(data), fail, 0

    def read(self, n=-1):
        self.reads += 1
        if self.fail and self.reads > 1:
            raise TimeoutError('read timed out')
        return self.stream.read(n)

    def close(self):
        pass


class FakeClientError(Exception):
    def __init__(self, code, status):
        super().__init__(code)
        self.response = {'Error': {'Code': code}, 'ResponseMetadata': {'HTTPStatusCode': status}}


class FakeS3:
    """get_object as boto3 answers it: ClientError with `response`, a streaming Body."""

    def __init__(self):
        self.objects, self.errors, self.calls = {}, {}, 0

    def get_object(self, Bucket, Key):
        self.calls += 1
        queued = self.errors.get(Key)
        if queued:
            error = queued.pop(0)
            if error is not None:
                raise error
        if Key not in self.objects:
            raise FakeClientError('NoSuchKey', 404)
        data, encoding, fail = self.objects[Key]
        body = FakeBody(data, fail=fail and self.calls == 1)
        return {'Body': body, **({'ContentEncoding': encoding} if encoding else {})}


class S3Copy(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)
        self.store = blobs.Store(self.tmp / 'node')
        self.client = FakeS3()
        self.source = blobs.S3Source('bucket', 'prefix/', client=self.client)
        retry = unittest.mock.patch.object(blobs, 'RETRY_DELAY', 0)
        retry.start()
        self.addCleanup(retry.stop)

    def copy(self, key):
        return blobs.copy_one(self.source, self.store, key)

    def test_when_the_key_is_absent_it_should_record_it_missing(self):
        outcome = self.copy(blobs.hash_bytes_v1(b'gone'))
        self.assertEqual((outcome.status, outcome.reason), ('missing', 'absent upstream'))

    def test_when_access_is_denied_after_the_bucket_read_it_should_record_it_missing_with_the_reason(self):
        key = blobs.hash_bytes_v1(b'hidden')
        self.client.errors['prefix/' + key] = [FakeClientError('AccessDenied', 403)]
        self.source.readable = True
        outcome = self.copy(key)
        self.assertEqual(outcome.status, 'missing')
        self.assertIn('access denied', outcome.reason)

    def test_when_access_is_denied_before_any_key_read_it_should_stop_the_copy(self):
        key = blobs.hash_bytes_v1(b'hidden')
        self.client.errors['prefix/' + key] = [FakeClientError('AccessDenied', 403)]
        with self.assertRaises(blobs.Denied):
            self.copy(key)

    def test_when_every_probed_key_is_denied_it_should_leave_the_source_unreadable(self):
        keys = [blobs.hash_bytes_v1(str(i).encode()) for i in range(3)]
        for k in keys:
            self.client.errors['prefix/' + k] = [FakeClientError('AccessDenied', 403)]
        result = blobs.probe(self.source, keys)
        self.assertEqual((result.readable, len(result.unreadable), self.source.readable), (0, 3, False))

    def test_when_a_probed_key_reads_it_should_mark_the_source_readable(self):
        data = b'present'
        key = blobs.hash_bytes_v1(data)
        self.client.objects['prefix/' + key] = (data, None, False)
        result = blobs.probe(self.source, [key, blobs.hash_bytes_v1(b'gone')])
        self.assertEqual((result.readable, self.source.readable), (1, True))

    def test_when_s3_throttles_or_fails_once_it_should_retry_and_store_the_object(self):
        for error in (FakeClientError('SlowDown', 503), FakeClientError('InternalError', 500),
                      FakeClientError('Unrecognized', 502)):
            data = repr(error.response).encode()
            key = blobs.hash_bytes_v1(data)
            self.client.objects['prefix/' + key] = (data, None, False)
            self.client.errors['prefix/' + key] = [error]
            self.assertEqual(self.copy(key).status, 'copied', error)

    def test_when_s3_keeps_failing_with_5xx_it_should_report_the_key_failed(self):
        key = blobs.hash_bytes_v1(b'x')
        self.client.errors['prefix/' + key] = [FakeClientError('ServiceUnavailable', 503)] * 3
        outcome = self.copy(key)
        self.assertEqual(outcome.status, 'failed')
        self.assertIn('ServiceUnavailable', outcome.reason)

    def test_when_the_clock_is_skewed_it_should_stop_the_copy_without_retrying(self):
        key = blobs.hash_bytes_v1(b'x')
        self.client.errors['prefix/' + key] = [FakeClientError('RequestTimeTooSkewed', 403)]
        with self.assertRaisesRegex(blobs.SourceError, 'sync the system clock'):
            self.copy(key)
        self.assertEqual(self.client.calls, 1)

    def test_when_another_s3_error_occurs_it_should_stop_the_copy(self):
        key = blobs.hash_bytes_v1(b'x')
        self.client.errors['prefix/' + key] = [FakeClientError('InvalidAccessKeyId', 400)]
        with self.assertRaisesRegex(blobs.SourceError, 'InvalidAccessKeyId'):
            self.copy(key)

    def test_when_the_object_is_gzip_encoded_it_should_store_the_inflated_bytes(self):
        data = pattern(5000)
        key = blobs.hash_bytes_v1(data)
        self.client.objects['prefix/' + key] = (gzip.compress(data), 'gzip', False)
        outcome = self.copy(key)
        self.assertEqual(outcome.status, 'copied')
        self.assertEqual(self.store.path(key).read_bytes(), data)

    def test_when_a_stream_fails_once_it_should_retry_and_store_the_object(self):
        data = pattern(blobs.READ_SIZE + 10)
        key = blobs.hash_bytes_v1(data)
        self.client.objects['prefix/' + key] = (data, None, True)
        outcome = self.copy(key)
        self.assertEqual((outcome.status, self.client.calls), ('copied', 2))
        self.assertEqual(self.store.path(key).read_bytes(), data)
        self.assertEqual(list((self.tmp / 'node').rglob('*.tmp')), [])


class FakeResponse(io.BytesIO):
    pass


class ShortResponse(io.BytesIO):
    """An HTTP body whose connection dropped: `length` still counts what its Content-Length promised."""

    def __init__(self, sent, promised):
        super().__init__(sent)
        self.promised = promised

    @property
    def length(self):
        return self.promised - self.tell()


class HeadedResponse(io.BytesIO):
    """An HTTP body with its headers and the `length` http.client counts down."""

    def __init__(self, data, headers=None, length=True):
        super().__init__(data)
        self.headers = headers or {}
        self.counted = length

    @property
    def length(self):
        return len(self.getvalue()) - self.tell() if self.counted else None


class FakeHttp:
    """`urlopen` for `HttpSource`: answers per URL, in order; an int is an HTTP error status."""

    def __init__(self):
        self.answers, self.requests = {}, []

    def __call__(self, request, timeout):
        self.requests.append(request)
        answers = self.answers.get(request.full_url) or [404]
        answer = answers.pop(0) if len(answers) > 1 else answers[0]
        if isinstance(answer, int):
            raise urllib.error.HTTPError(request.full_url, answer, 'x', {}, None)
        if isinstance(answer, Exception):
            raise answer
        return HeadedResponse(answer) if isinstance(answer, bytes) else answer


class HttpBlobCopy(unittest.TestCase):
    BASE = 'https://bucket.example.test/contents'

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)
        self.store = blobs.Store(self.tmp / 'node', tree='item-files')
        self.http = FakeHttp()
        self.source = blobs.HttpSource(self.BASE + '/', opener=self.http)
        retry = unittest.mock.patch.object(blobs, 'RETRY_DELAY', 0)
        retry.start()
        self.addCleanup(retry.stop)

    def serve(self, key, *answers):
        self.http.answers[f'{self.BASE}/{key}'] = list(answers)

    def copy(self, key):
        return blobs.copy_one(self.source, self.store, key)

    def test_when_the_file_is_served_it_should_store_it_by_hash_asking_with_a_fixed_user_agent(self):
        data = pattern(blobs.READ_SIZE + 10)
        key = blobs.hash_bytes_v1(data)
        self.serve(key, data)
        self.assertEqual(self.copy(key).status, 'copied')
        self.assertEqual(self.store.path(key).read_bytes(), data)
        request = self.http.requests[0]
        self.assertEqual((request.full_url, request.get_header('User-agent'), request.get_header('Accept-encoding')),
                         (f'{self.BASE}/{key}', 'dcl-migration', 'identity'))

    def test_when_the_url_answers_404_it_should_record_the_file_missing_as_an_absent_s3_key(self):
        outcome = self.copy(blobs.hash_bytes_v1(b'gone'))
        self.assertEqual((outcome.status, outcome.reason), ('missing', 'absent upstream'))

    def test_when_the_url_answers_403_before_any_file_read_it_should_stop_the_copy_and_after_one_record_it_missing(self):
        key = blobs.hash_bytes_v1(b'hidden')
        self.serve(key, 403)
        with self.assertRaises(blobs.Denied):
            self.copy(key)
        self.source.readable = True
        outcome = self.copy(key)
        self.assertEqual(outcome.status, 'missing')
        self.assertIn('access denied', outcome.reason)

    def test_when_a_probed_file_reads_it_should_mark_the_source_readable(self):
        data = b'present'
        self.serve(blobs.hash_bytes_v1(data), data)
        result = blobs.probe(self.source, [blobs.hash_bytes_v1(data), blobs.hash_bytes_v1(b'gone')])
        self.assertEqual((result.readable, self.source.readable), (1, True))

    def test_when_the_server_fails_or_times_out_once_it_should_retry_and_store_the_file(self):
        for answer in (503, 429, urllib.error.URLError(TimeoutError('timed out'))):
            data = repr(answer).encode()
            key = blobs.hash_bytes_v1(data)
            self.serve(key, answer, data)
            self.assertEqual(self.copy(key).status, 'copied', answer)

    def test_when_the_server_keeps_failing_it_should_report_the_file_failed(self):
        key = blobs.hash_bytes_v1(b'x')
        self.serve(key, 502)
        outcome = self.copy(key)
        self.assertEqual(outcome.status, 'failed')
        self.assertIn('HTTP 502', outcome.reason)
        self.assertEqual(len(self.http.requests), blobs.READ_ATTEMPTS)

    def test_when_the_server_answers_another_client_error_it_should_stop_the_copy(self):
        key = blobs.hash_bytes_v1(b'x')
        self.serve(key, 400)
        with self.assertRaisesRegex(blobs.SourceError, 'HTTP 400'):
            self.copy(key)

    def test_when_the_body_ends_before_its_content_length_it_should_retry_rather_than_call_it_corrupt(self):
        data = pattern(5000)
        key = blobs.hash_bytes_v1(data)
        self.serve(key, ShortResponse(data[:100], len(data)), data)
        self.assertEqual(self.copy(key).status, 'copied')
        self.serve(key, *(ShortResponse(data[:100], len(data)) for _ in range(blobs.READ_ATTEMPTS)))
        self.store.path(key).unlink()
        outcome = self.copy(key)
        self.assertEqual(outcome.status, 'failed')
        self.assertIn('cut short', outcome.reason)

    def test_when_the_bytes_do_not_hash_to_the_name_it_should_report_the_file_corrupt(self):
        key = blobs.hash_bytes_v1(b'expected')
        self.serve(key, b'something else')
        self.assertEqual(self.copy(key).status, 'corrupt')
        self.assertFalse(self.store.path(key).exists())

    def test_when_the_file_is_gzip_encoded_it_should_store_the_inflated_bytes(self):
        data = pattern(5000)
        key = blobs.hash_bytes_v1(data)
        self.serve(key, HeadedResponse(gzip.compress(data), {'Content-Encoding': 'gzip'}))
        self.assertEqual(self.copy(key).status, 'copied')
        self.assertEqual(self.store.path(key).read_bytes(), data)

    def test_when_a_file_is_over_the_largest_the_node_keeps_it_should_fail_without_reading_it_again(self):
        source = blobs.HttpSource(self.BASE, opener=self.http, cap=10)
        for counted in (True, False):
            with self.subTest(content_length=counted):
                self.http.requests.clear()
                data = pattern(11 + counted)
                key = blobs.hash_bytes_v1(data)
                self.serve(key, HeadedResponse(data, length=counted))
                outcome = blobs.copy_one(source, self.store, key)
                self.assertEqual(outcome.status, 'failed')
                self.assertIn('over 10 bytes, the largest file the node keeps', outcome.reason)
                self.assertEqual(len(self.http.requests), 1)
                self.assertEqual(list((self.tmp / 'node').rglob('*.tmp')), [])
                self.assertFalse(self.store.path(key).exists())

    def test_when_the_base_is_not_an_http_url_it_should_refuse_it(self):
        for base in ('s3://bucket/contents', 'bucket.example.test/contents', 'https://b.example.test/c?x=1', ''):
            with self.assertRaises(ValueError, msg=base):
                blobs.HttpSource(base)

    def test_when_the_base_carries_a_query_or_fragment_it_should_refuse_it_without_naming_it(self):
        for base in ('https://bucket.example.test/contents?X-Amz-Signature=sk-example123',
                     'https://bucket.example.test/contents#sk-example123'):
            with self.subTest(base=base), self.assertRaisesRegex(ValueError, 'query or fragment') as refused:
                blobs.HttpSource(base, opener=self.http)
            self.assertNotIn('sk-example123', str(refused.exception))
        self.assertEqual(self.http.requests, [])

    def test_when_the_base_carries_credentials_it_should_refuse_it_without_naming_them(self):
        for base in ('https://jane:sk-example123@bucket.example.test/contents',
                     'https://sk-example123@bucket.example.test/contents',
                     'https://:sk-example123@bucket.example.test/contents', 'https://@bucket.example.test/contents'):
            with self.subTest(base=base), self.assertRaisesRegex(ValueError, 'user or password') as refused:
                blobs.HttpSource(base, opener=self.http)
            self.assertNotIn('sk-example123', str(refused.exception))
        self.assertEqual(self.http.requests, [])


class BadgeArt(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)
        (self.tmp / 'art').mkdir()
        self.art = blobs.ArtDir(self.tmp / 'art')
        self.calls = []
        self.answers = {}
        self.source = blobs.HttpArtSource('https://cdn.example/', opener=self.open)

    def open(self, request, timeout):
        self.calls.append(request.full_url)
        answer = self.answers[request.full_url].pop(0)
        if isinstance(answer, int):
            raise urllib.error.HTTPError(request.full_url, answer, 'x', {}, None)
        return FakeResponse(answer)

    def test_when_a_value_is_a_texture_path_or_a_url_under_the_cdn_base_it_should_give_its_path(self):
        self.assertEqual(blobs.art_path('traveler/starter/2d/normal.png'), 'traveler/starter/2d/normal.png')
        self.assertEqual(blobs.art_path('https://assets-cdn.decentraland.org/traveler/starter/2d/normal.png'),
                         'traveler/starter/2d/normal.png')

    def test_when_a_value_is_elsewhere_or_escapes_the_directory_it_should_give_no_path(self):
        for url in ('https://badges.decentraland.org/assets/walkabout/2d/normal.png',
                    'https://assets-cdn.decentraland.org/../etc/2d/x.png', '../x/2d/normal.png', '/x/2d/normal.png',
                    'https://assets-cdn.decentraland.org/x/2d/normal.png?y', ''):
            self.assertIsNone(blobs.art_path(url), url)

    def test_when_the_cdn_answers_a_png_it_should_store_it_by_path(self):
        self.answers['https://cdn.example/a/2d/normal.png'] = [blobs.PNG_MAGIC + b'x']
        outcome = blobs.copy_art(self.source, self.art, 'a/2d/normal.png')
        self.assertEqual(outcome.status, 'copied')
        self.assertEqual((self.tmp / 'art/a/2d/normal.png').read_bytes(), blobs.PNG_MAGIC + b'x')
        self.assertEqual(list((self.tmp / 'art/a/2d').iterdir()), [self.tmp / 'art/a/2d/normal.png'])

    def test_when_the_texture_is_already_there_it_should_not_fetch_it(self):
        (self.tmp / 'art/a/2d').mkdir(parents=True)
        (self.tmp / 'art/a/2d/normal.png').write_bytes(b'held')
        self.assertEqual(blobs.copy_art(self.source, self.art, 'a/2d/normal.png').status, 'present')
        self.assertEqual(self.calls, [])

    def test_when_the_cdn_answers_404_it_should_report_the_texture_missing(self):
        self.answers['https://cdn.example/a/2d/normal.png'] = [404]
        outcome = blobs.copy_art(self.source, self.art, 'a/2d/normal.png')
        self.assertEqual((outcome.status, outcome.reason), ('missing', 'HTTP 404 upstream'))

    def test_when_the_cdn_fails_once_it_should_retry_and_store_the_texture(self):
        self.answers['https://cdn.example/a/2d/normal.png'] = [503, blobs.PNG_MAGIC]
        with unittest.mock.patch.object(blobs, 'RETRY_DELAY', 0):
            self.assertEqual(blobs.copy_art(self.source, self.art, 'a/2d/normal.png').status, 'copied')
        self.assertEqual(len(self.calls), 2)

    def test_when_the_cdn_answers_something_else_than_a_png_it_should_store_nothing(self):
        self.answers['https://cdn.example/a/2d/normal.png'] = [b'<html>']
        self.assertEqual(blobs.copy_art(self.source, self.art, 'a/2d/normal.png').status, 'corrupt')
        self.assertFalse((self.tmp / 'art/a').exists())

    def test_when_the_art_directory_is_missing_it_should_store_nothing_and_not_create_it(self):
        self.answers['https://cdn.example/a/2d/normal.png'] = [blobs.PNG_MAGIC]
        missing = blobs.ArtDir(self.tmp / 'unmounted')
        self.assertEqual(blobs.copy_art(self.source, missing, 'a/2d/normal.png').status, 'failed')
        self.assertFalse((self.tmp / 'unmounted').exists())

    def test_when_a_directory_on_the_path_is_a_link_it_should_write_nothing_outside(self):
        outside = self.tmp / 'outside'
        (outside / '2d').mkdir(parents=True)
        (outside / '2d/normal.png').write_bytes(b'theirs')
        (self.tmp / 'art/a').symlink_to(outside)
        self.answers['https://cdn.example/a/2d/normal.png'] = [blobs.PNG_MAGIC + b'x']
        self.assertFalse(self.art.has('a/2d/normal.png'))
        outcome = blobs.copy_art(self.source, self.art, 'a/2d/normal.png')
        self.assertEqual(outcome.status, 'failed')
        self.assertEqual((outside / '2d/normal.png').read_bytes(), b'theirs')
        self.assertEqual(sorted(p.name for p in (outside / '2d').iterdir()), ['normal.png'])

    def test_when_the_texture_is_a_link_it_should_replace_the_link_and_not_its_target(self):
        (self.tmp / 'art/a/2d').mkdir(parents=True)
        (self.tmp / 'theirs.png').write_bytes(b'theirs')
        (self.tmp / 'art/a/2d/normal.png').symlink_to(self.tmp / 'theirs.png')
        self.assertFalse(self.art.has('a/2d/normal.png'))
        self.answers['https://cdn.example/a/2d/normal.png'] = [blobs.PNG_MAGIC + b'x']
        self.assertEqual(blobs.copy_art(self.source, self.art, 'a/2d/normal.png').status, 'copied')
        self.assertEqual((self.tmp / 'theirs.png').read_bytes(), b'theirs')
        self.assertFalse((self.tmp / 'art/a/2d/normal.png').is_symlink())
        self.assertEqual(self.art.read('a/2d/normal.png'), blobs.PNG_MAGIC + b'x')

    def test_when_the_directory_sync_fails_it_should_not_report_the_texture_copied(self):
        def refuse(directory):
            raise OSError('sync refused')
        art = blobs.ArtDir(self.tmp / 'art', refresh=True, sync_dir=refuse)
        (self.tmp / 'art/a/2d').mkdir(parents=True)
        self.answers['https://cdn.example/a/2d/normal.png'] = [blobs.PNG_MAGIC + b'x']
        outcome = blobs.copy_art(self.source, art, 'a/2d/normal.png')
        self.assertEqual((outcome.status, outcome.reason), ('failed', 'not stored: sync refused'))

    def test_when_refreshing_it_should_replace_the_whole_file_and_leave_no_staging(self):
        art = blobs.ArtDir(self.tmp / 'art', refresh=True)
        for body in (blobs.PNG_MAGIC + b'old' * 100, blobs.PNG_MAGIC + b'new'):
            self.answers['https://cdn.example/a/2d/normal.png'] = [body]
            self.assertEqual(blobs.copy_art(self.source, art, 'a/2d/normal.png').status, 'copied')
            self.assertEqual(art.read('a/2d/normal.png'), body)
        self.assertEqual([p.name for p in (self.tmp / 'art/a/2d').iterdir()], ['normal.png'])


class BadgeCutoverRule(unittest.TestCase):
    """cutover.sql repeats names and bounds the badge processor holds in Rust; a drift would seed a cursor no job
    reads (the job then starts at the head) or check a different readiness than the sales job's."""

    def test_the_badge_cutover_should_seed_the_cursors_and_check_the_indexes_the_processor_reads(self):
        jobs = ROOT / 'services/catalyst/social/src/badges/jobs'
        sources = {re.search(r'pub const SOURCE: &str = "([^"]+)"', (jobs / f'{name}.rs').read_text()).group(1)
                   for name in ('deployments', 'client_events')}
        sales = (jobs / 'sales.rs').read_text()
        logs = re.search(r'fn source\(self\).*?\n    }\n', sales, re.S).group(0)
        indexers = re.search(r'fn indexer\(self\).*?\n    }\n', sales, re.S).group(0)
        sources |= set(re.findall(r'=> "([^"]+)"', logs))
        script = (migrate.SOURCES / 'badges' / 'cutover.sql').read_text()
        self.assertEqual(len(sources), 5)
        for name in sources:
            self.assertIn(f"'{name}'", script)
        for indexer in re.findall(r'=> "([^"]+)"', indexers):
            self.assertIn(f"('{indexer}')", script)

    def test_the_badge_cutover_should_use_the_publish_markers_bounds_and_chain(self):
        catalogue = (ROOT / 'services/catalyst/chain-index/src/catalogue.rs').read_text()
        window = int(re.search(r'READY_WINDOW: ChronoDuration = ChronoDuration::minutes\((\d+)\)', catalogue).group(1))
        skew = int(re.search(r'MAX_CLOCK_SKEW: ChronoDuration = ChronoDuration::minutes\((\d+)\)', catalogue).group(1))
        chain = re.search(r'const POLYGON_CHAIN: i64 = (\d+);',
                          (ROOT / 'services/catalyst/social/src/badges/jobs/mod.rs').read_text()).group(1)
        script = (migrate.SOURCES / 'badges' / 'cutover.sql').read_text()
        self.assertIn(f"interval '{window * 60} seconds'", script)
        self.assertIn(f"interval '{skew * 60} seconds'", script)
        self.assertIn(f'c.chain_id = {chain}', script)
        self.assertIn(f'IS DISTINCT FROM {chain}', script)


class CommunityThumbnails(unittest.TestCase):
    ID = '0b0e2c3a-1111-4222-8333-444455556666'
    URL = f'https://cdn.example/social/communities/{ID}/raw-thumbnail.png'

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)
        self.store = blobs.Store(self.tmp / 'node')
        self.answers = {}
        self.source = blobs.HttpArtSource('https://cdn.example/', opener=self.open)

    def open(self, request, timeout):
        answer = self.answers[request.full_url].pop(0)
        if isinstance(answer, int):
            raise urllib.error.HTTPError(request.full_url, answer, 'x', {}, None)
        return answer if isinstance(answer, ShortResponse) else FakeResponse(answer)

    def copy(self):
        return blobs.copy_community_thumbnail(self.source, self.store, self.ID)

    def test_when_hashing_a_thumbnail_it_should_mint_the_nodes_key(self):
        # hash.rs::hash_bytes, which the node's thumbnail upload keys the blob by
        self.assertEqual(blobs.hash_bytes_v0(b'hello world'), 'QmaozNR7DZHQK1ZcU9p7QdrshMvXqWK6gpu5rmrkPdT3L4')

    def test_when_upstream_has_a_thumbnail_it_should_store_it_under_its_hash(self):
        image = blobs.PNG_MAGIC + b'x' * 2000
        self.answers[self.URL] = [image]
        outcome = self.copy()
        cid = blobs.hash_bytes_v0(image)
        self.assertEqual((outcome.status, outcome.cid, outcome.size), ('copied', cid, len(image)))
        self.assertEqual(self.store.path(cid).read_bytes(), image)
        self.assertEqual(list(self.store.contents.rglob('*.tmp')), [])
        self.answers[self.URL] = [image]
        self.assertEqual(self.copy().status, 'present')

    def test_when_upstream_has_none_it_should_say_so_and_store_nothing(self):
        self.answers[self.URL] = [404]
        self.assertEqual(self.copy().status, 'missing')
        self.assertFalse(self.store.contents.exists())

    def test_when_upstream_answers_something_else_than_an_image_it_should_store_nothing(self):
        self.answers[self.URL] = [b'<html>not found</html>']
        self.assertEqual(self.copy().status, 'corrupt')
        self.assertFalse(self.store.contents.exists())

    def test_when_upstream_fails_once_it_should_retry(self):
        self.answers[self.URL] = [503, b'\xff\xd8\xff' + b'j' * 10]
        with unittest.mock.patch.object(blobs, 'RETRY_DELAY', 0):
            self.assertEqual(self.copy().status, 'copied')

    def test_when_the_body_is_cut_short_it_should_retry_and_never_store_the_part(self):
        image = blobs.PNG_MAGIC + b'x' * 2000
        self.answers[self.URL] = [ShortResponse(image[:100], len(image)), ShortResponse(image[:100], len(image)),
                                  ShortResponse(image[:100], len(image))]
        with unittest.mock.patch.object(blobs, 'RETRY_DELAY', 0):
            outcome = self.copy()
        self.assertEqual(outcome.status, 'failed', outcome.reason)
        self.assertIn('cut short', outcome.reason)
        self.assertFalse(self.store.contents.exists())
        self.answers[self.URL] = [ShortResponse(image[:100], len(image)), ShortResponse(image, len(image))]
        with unittest.mock.patch.object(blobs, 'RETRY_DELAY', 0):
            self.assertEqual(self.copy().status, 'copied')

    def test_when_the_id_is_not_a_community_id_it_should_read_nothing(self):
        self.assertEqual(blobs.copy_community_thumbnail(self.source, self.store, '../x').status, 'invalid')


class EventPosters(unittest.TestCase):
    KEY = 'poster/1ad0d5dd6a03ac29.png'
    URL = f'https://bucket.example/{KEY}'

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)
        self.store = blobs.Store(self.tmp / 'node')
        self.answers = {}
        self.source = blobs.HttpArtSource('https://bucket.example', opener=self.open)

    def open(self, request, timeout):
        answer = self.answers[request.full_url].pop(0)
        if isinstance(answer, int):
            raise urllib.error.HTTPError(request.full_url, answer, 'x', {}, None)
        return FakeResponse(answer)

    def copy(self, key=KEY):
        return blobs.copy_event_poster(self.source, self.store, key)

    @staticmethod
    def avif(major=b'avif', compatible=(b'mif1',), size=None):
        payload = major + b'\0\0\0\0' + b''.join(compatible)
        return (size if size is not None else 8 + len(payload)).to_bytes(4, 'big') + b'ftyp' + payload

    def test_when_upstream_has_the_poster_it_should_store_it_under_the_read_throughs_key(self):
        image = blobs.PNG_MAGIC + b'x' * 2000
        self.answers[self.URL] = [image]
        outcome = self.copy()
        cid = blobs.hash_bytes_v1(image)
        self.assertEqual((outcome.status, outcome.cid, outcome.size, outcome.content_type),
                         ('copied', cid, len(image), 'image/png'))
        self.assertEqual(self.store.path(cid).read_bytes(), image)
        self.answers[self.URL] = [image]
        self.assertEqual(self.copy().status, 'present')

    def test_when_the_poster_is_avif_it_should_record_its_media_type(self):
        image = self.avif(major=b'mif1', compatible=(b'avif',)) + b'data'
        self.answers[self.URL] = [image]
        self.assertEqual(self.copy().content_type, 'image/avif')

    def test_when_checking_avif_it_should_require_a_complete_file_type_box(self):
        self.assertTrue(blobs.avif_file_type(self.avif()))
        self.assertTrue(blobs.avif_file_type(self.avif(major=b'mif1', compatible=(b'avis',))))
        self.assertFalse(blobs.avif_file_type(self.avif(major=b'mif1')))
        self.assertFalse(blobs.avif_file_type(self.avif()[:-1]))
        self.assertFalse(blobs.avif_file_type(self.avif(compatible=(b'mif',))))
        self.assertFalse(blobs.avif_file_type(self.avif(size=0)))

    def test_when_upstream_has_none_it_should_say_so_and_store_nothing(self):
        self.answers[self.URL] = [404]
        self.assertEqual(self.copy().status, 'missing')
        self.assertFalse(self.store.contents.exists())

    def test_when_upstream_answers_something_else_than_an_image_it_should_store_nothing(self):
        self.answers[self.URL] = [b'<html>not found</html>']
        self.assertEqual(self.copy().status, 'corrupt')
        self.assertFalse(self.store.contents.exists())

    def test_when_the_path_is_not_a_poster_it_should_read_nothing(self):
        for key in ('poster/../x', 'other/a.png', 'poster/_a.png', 'poster/'):
            self.assertEqual(self.copy(key).status, 'invalid', key)


class ItemFilesTreeSelection(unittest.TestCase):
    """The builder's copy, `--verify` and `run`'s check open the item-files tree the node does: the
    `STORAGE_ITEM_FILES_DIR` directory itself when set, else `<STORAGE_ROOT_FOLDER>/item-files`."""

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)
        env = unittest.mock.patch.dict(os.environ)
        env.start()
        self.addCleanup(env.stop)
        for name in ('STORAGE_CONTENT_DIR', 'STORAGE_ITEM_FILES_DIR', 'STORAGE_ROOT_FOLDER'):
            os.environ.pop(name, None)
        self.item_files = self.tmp / 'shared' / 'item-files'
        self.item_files.mkdir(parents=True)

    def args(self, **kw):
        return migrate.argparse.Namespace(**kw)

    def run_cli(self, *argv):
        err = io.StringIO()
        with contextlib.redirect_stderr(err), contextlib.redirect_stdout(io.StringIO()):
            code = migrate.main(list(argv))
        return code, err.getvalue()

    def test_when_storage_item_files_dir_is_set_it_should_win_over_the_storage_root_as_the_node_reads_them(self):
        os.environ['STORAGE_ROOT_FOLDER'] = str(self.tmp / 'local' / 'storage')
        os.environ['STORAGE_ITEM_FILES_DIR'] = str(self.item_files)
        for args in (self.args(to=None), self.args(storage_root=None, item_files_dir=None)):
            store = migrate.blob_store('builder-server', args)
            self.assertEqual((store.contents, store.direct), (self.item_files, True))
        self.assertFalse((self.tmp / 'local').exists())

    def test_when_only_a_storage_root_is_named_it_should_keep_the_legacy_item_files_tree(self):
        store = migrate.blob_store('builder-server', self.args(to=str(self.tmp / 'node')))
        self.assertEqual((store.contents, store.direct), (self.tmp / 'node' / 'item-files', False))
        os.environ['STORAGE_ROOT_FOLDER'] = str(self.tmp / 'root')
        self.assertEqual(migrate.blob_store('builder-server', self.args(to=None)).contents,
                         self.tmp / 'root' / 'item-files')

    def test_when_the_item_files_dir_is_missing_or_relative_it_should_refuse_without_creating_it(self):
        missing = self.tmp / 'unmounted' / 'item-files'
        for args in (self.args(item_files_dir=str(missing)), self.args(item_files_dir='shared/item-files')):
            with self.subTest(args=args), self.assertRaisesRegex(migrate.MigrationError, '--item-files-dir'):
                migrate.item_files_store(args)
        os.environ['STORAGE_ITEM_FILES_DIR'] = str(missing)
        with self.assertRaisesRegex(migrate.MigrationError, 'STORAGE_ITEM_FILES_DIR'):
            migrate.item_files_store(self.args(to=None))
        self.assertFalse(missing.parent.exists())

    def test_when_a_root_flag_meets_a_named_item_files_tree_it_should_refuse_both(self):
        for args, flag in ((self.args(to=str(self.tmp), item_files_dir=str(self.item_files)), '--to'),
                           (self.args(storage_root=str(self.tmp), item_files_dir=str(self.item_files)), '--storage-root')):
            with self.subTest(flag=flag), self.assertRaisesRegex(migrate.MigrationError, f'--item-files-dir or {flag}'):
                migrate.item_files_store(args)
        os.environ['STORAGE_ITEM_FILES_DIR'] = str(self.item_files)
        with self.assertRaisesRegex(migrate.MigrationError, 'STORAGE_ITEM_FILES_DIR names'):
            migrate.item_files_store(self.args(to=str(self.tmp)))

    def test_when_the_item_files_tree_overlaps_the_content_tree_it_should_refuse(self):
        os.environ['STORAGE_CONTENT_DIR'] = str(self.tmp / 'shared')
        with self.assertRaisesRegex(migrate.MigrationError, 'overlaps the node\'s content tree'):
            migrate.item_files_store(self.args(item_files_dir=str(self.item_files)))
        os.environ['STORAGE_CONTENT_DIR'] = str(self.item_files / 'contents')
        with self.assertRaisesRegex(migrate.MigrationError, 'overlaps'):
            migrate.item_files_store(self.args(item_files_dir=str(self.item_files)))
        os.environ['STORAGE_CONTENT_DIR'] = str(self.tmp / 'shared' / 'content')
        self.assertEqual(migrate.item_files_store(self.args(item_files_dir=str(self.item_files))).contents,
                         self.item_files)

    def test_when_a_builder_blobs_command_names_the_wrong_tree_it_should_refuse_before_any_database(self):
        missing = str(self.tmp / 'missing')
        with unittest.mock.patch.object(migrate, 'psql', side_effect=AssertionError('no database access')):
            for argv, message in (
                    (('blobs', 'builder-server', '--content-dir', str(self.item_files)), 'not --content-dir'),
                    (('blobs', 'builder-server', '--to', str(self.tmp), '--item-files-dir', str(self.item_files)),
                     'pass either --item-files-dir or --to'),
                    (('blobs', 'builder-server', '--item-files-dir', missing), 'does not exist'),
                    (('blobs', 'builder-server', '--verify', '--item-files-dir', missing), 'does not exist'),
                    (('blobs', 'worlds-content-server', '--item-files-dir', str(self.item_files)),
                     'only to `blobs builder-server`')):
                with self.subTest(argv=argv):
                    code, err = self.run_cli(*argv)
                    self.assertEqual((code, message in err), (1, True), err)
        self.assertFalse(Path(missing).exists())

    def test_when_a_builder_copy_names_no_source_or_more_than_one_it_should_refuse_before_any_database(self):
        os.environ['TARGET_DATABASE_URL'] = 'postgres://localhost/unused'
        tree = ('--item-files-dir', str(self.item_files))
        with unittest.mock.patch.object(migrate, 'psql', side_effect=AssertionError('no database access')):
            for argv, message in (
                    (('blobs', 'builder-server', *tree), 'exactly one of --from-dir DIR, --from-s3 BUCKET or --from-url BASE'),
                    (('blobs', 'builder-server', *tree, '--from-url', 'https://b.example.test/contents',
                      '--from-s3', 'bucket'), 'exactly one of'),
                    (('blobs', 'builder-server', *tree, '--from-url', 'https://b.example.test/contents',
                      '--from-dir', str(self.tmp)), 'exactly one of'),
                    (('blobs', 'builder-server', *tree, '--from-url', 'https://b.example.test/contents',
                      '--s3-prefix', 'contents/'), '--s3-prefix applies to --from-s3'),
                    (('blobs', 'builder-server', *tree, '--from-url', 'ftp://b.example.test/contents'),
                     'is not an http(s) base URL'),
                    (('blobs', 'worlds-content-server', '--to', str(self.tmp), '--from-url', 'https://b.example.test'),
                     '--from-url applies to `blobs badges`, `blobs builder-server`, `blobs events`, '
                     '`blobs social-service-ea` only'),
                    (('blobs', 'worlds-content-server', '--to', str(self.tmp), '--refresh'),
                     '--refresh applies to `blobs badges` and `blobs shop-server` only'),
                    (('blobs', 'builder-server', *tree, '--verify', '--from-url', 'https://b.example.test/contents'),
                     '--verify reads only the node'),
                    (('blobs', 'builder-server', *tree, '--verify', '--from-dir', str(self.tmp)), '--verify reads only the node'),
                    (('blobs', 'worlds-content-server', '--to', str(self.tmp), '--verify', '--from-s3', 'bucket'),
                     '--verify reads only the node')):
                with self.subTest(argv=argv):
                    code, err = self.run_cli(*argv)
                    self.assertEqual((code, message in err), (1, True), err)

    def test_when_a_run_checks_builder_and_worlds_blobs_it_should_open_each_tree_from_its_own_setting(self):
        content = self.tmp / 'shared' / 'content'
        content.mkdir()
        os.environ['STORAGE_ROOT_FOLDER'] = str(self.tmp / 'local' / 'storage')
        os.environ['STORAGE_CONTENT_DIR'] = str(content)
        os.environ['STORAGE_ITEM_FILES_DIR'] = str(self.item_files)
        args = self.args(storage_root=None, content_dir=None, item_files_dir=None)
        self.assertEqual({source: migrate.blob_store(source, args).contents
                          for source in ('builder-server', 'worlds-content-server')},
                         {'builder-server': self.item_files, 'worlds-content-server': content})

    def test_when_repair_is_asked_of_a_set_copied_by_its_own_command_it_should_refuse_before_any_database(self):
        with unittest.mock.patch.object(migrate, 'psql', side_effect=AssertionError('no database access')):
            for source in ('shop-server', migrate.CAMERA):
                with self.subTest(source=source):
                    code, err = self.run_cli('blobs', source, '--to', str(self.tmp), '--repair')
                    self.assertEqual((code, '--repair applies only to a copy of builder-server, worlds-content-server'
                                      in err), (1, True), err)

    def test_when_checking_presence_it_should_fail_on_a_missing_or_resized_file_without_rehashing(self):
        store = blobs.Store(content_dir=self.item_files, tree='item-files')
        data = b'item file'
        cid = blobs.hash_bytes_v1(data)
        store.path(cid).parent.mkdir(parents=True)
        store.path(cid).write_bytes(b'same size')  # bytes are not rehashed: --verify does that
        inventory = self.tmp / 'inventory.csv'
        inventory.write_text(f'{cid},{len(data)}\n')
        check = lambda: subprocess.run([sys.executable, str(migrate.HERE / 'blobs.py'), 'verify-presence',  # noqa: E731
                                        str(inventory), *store.verify_args()], capture_output=True, text=True)
        done = check()
        self.assertEqual((done.returncode, done.stdout.strip()), (0, f'{cid},{len(data)}'), done.stderr)
        for change in (lambda: store.path(cid).write_bytes(b'shorter'), lambda: store.path(cid).unlink()):
            change()
            done = check()
            self.assertEqual((done.returncode != 0, done.stdout, 'was the storage GC run' in done.stderr),
                             (True, '', True), done.stderr)
        lines = migrate.item_files_presence(store, inventory)
        self.assertEqual(lines[0], f'SELECT pg_advisory_xact_lock_shared({migrate.STORE_LOCK_KEY});')
        self.assertIn(migrate.shlex.join(['verify-presence', str(inventory), *store.verify_args()]), lines[3])

    def test_when_verifying_a_publication_in_the_legacy_item_files_tree_it_should_open_that_tree(self):
        store = blobs.Store(self.tmp / 'node', tree='item-files')
        self.assertEqual(store.verify_args(), [str((self.tmp / 'node').resolve()), '--tree', 'item-files'])
        data = b'item file'
        cid = blobs.hash_bytes_v1(data)
        store.path(cid).parent.mkdir(parents=True)
        store.path(cid).write_bytes(data)
        inventory = self.tmp / 'inventory.csv'
        inventory.write_text(f'{cid},{len(data)}\n')
        done = subprocess.run([sys.executable, str(migrate.HERE / 'blobs.py'), 'verify-publication',
                               str(inventory), *store.verify_args()], capture_output=True, text=True)
        self.assertEqual((done.returncode, done.stdout.strip()), (0, f'{cid},{len(data)}'), done.stderr)


class ContentTreeSelection(unittest.TestCase):
    """Every blob copy, check and publication verification opens the tree the node does: the
    `STORAGE_CONTENT_DIR` directory itself when set, else `<STORAGE_ROOT_FOLDER>/contents`."""

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)
        env = unittest.mock.patch.dict(os.environ)
        env.start()
        self.addCleanup(env.stop)
        for name in ('STORAGE_CONTENT_DIR', 'STORAGE_ROOT_FOLDER', 'BADGES_ASSETS_DIR'):
            os.environ.pop(name, None)
        self.content = self.tmp / 'shared' / 'content'
        self.content.mkdir(parents=True)
        self.upstream = self.tmp / 'wcs'

    def args(self, **kw):
        return migrate.argparse.Namespace(**kw)

    def copy(self, store, data):
        cid = blobs.hash_bytes_v1(data)
        put_upstream(self.upstream, cid, data)
        self.assertEqual(blobs.copy_one(blobs.FolderSource(self.upstream), store, cid).status, 'copied')
        return cid

    def run_cli(self, *argv):
        err = io.StringIO()
        with contextlib.redirect_stderr(err), contextlib.redirect_stdout(io.StringIO()):
            code = migrate.main(list(argv))
        return code, err.getvalue()

    def test_when_a_content_dir_is_named_it_should_store_shards_directly_in_it_with_the_legacy_keys(self):
        data = pattern(CHUNK + 10)
        legacy = blobs.Store(self.tmp / 'node')
        direct = migrate.content_store(self.args(content_dir=str(self.content)))
        cid = self.copy(direct, data)
        self.copy(legacy, data)
        self.assertEqual((self.content / blobs.shard(cid) / cid).read_bytes(), data)
        self.assertEqual(direct.path(cid).relative_to(direct.contents), legacy.path(cid).relative_to(legacy.contents))
        self.assertFalse((self.content / 'contents').exists())
        self.assertEqual(direct.intact(cid), len(data))

    def test_when_storage_content_dir_is_set_it_should_win_over_the_storage_root_as_the_node_reads_them(self):
        os.environ['STORAGE_ROOT_FOLDER'] = str(self.tmp / 'node')
        os.environ['STORAGE_CONTENT_DIR'] = str(self.content)
        for args in (self.args(to=None), self.args(storage_root=None, content_dir=None)):
            store = migrate.content_store(args)
            self.assertEqual((store.contents, store.direct), (self.content, True))
        self.assertEqual(migrate.content_store(self.args(content_dir=str(self.tmp))).contents, self.tmp)

    def test_when_only_a_storage_root_is_named_it_should_keep_the_legacy_layout(self):
        for args, root in ((self.args(to=str(self.tmp / 'a'), content_dir=None), 'a'),
                           (self.args(storage_root=str(self.tmp / 'b'), content_dir=None), 'b')):
            store = migrate.content_store(args)
            self.assertEqual((store.contents, store.direct), (self.tmp / root / 'contents', False))
            self.copy(store, root.encode())
            self.assertTrue(store.contents.is_dir())
        os.environ['STORAGE_ROOT_FOLDER'] = str(self.tmp / 'c')
        self.assertEqual(migrate.content_store(self.args(to=None)).contents, self.tmp / 'c' / 'contents')
        os.environ.pop('STORAGE_ROOT_FOLDER')
        with self.assertRaisesRegex(migrate.MigrationError, 'STORAGE_CONTENT_DIR or STORAGE_ROOT_FOLDER'):
            migrate.content_store(self.args(to=None))

    def test_when_the_content_dir_is_missing_or_relative_it_should_refuse_without_creating_or_falling_back(self):
        missing = self.tmp / 'unmounted' / 'content'
        os.environ['STORAGE_ROOT_FOLDER'] = str(self.tmp / 'node')
        a_file = self.tmp / 'file'
        a_file.write_bytes(b'')
        for args in (self.args(content_dir=str(missing)), self.args(content_dir='shared/content'),
                     self.args(content_dir=str(a_file))):
            with self.subTest(args=args), self.assertRaisesRegex(migrate.MigrationError, '--content-dir'):
                migrate.content_store(args)
        os.environ['STORAGE_CONTENT_DIR'] = str(missing)
        with self.assertRaisesRegex(migrate.MigrationError, 'STORAGE_CONTENT_DIR'):
            migrate.content_store(self.args(to=None))
        self.assertFalse(missing.parent.exists())
        self.assertFalse((self.tmp / 'node').exists())
        with self.assertRaises(ValueError):
            blobs.Store(self.tmp, content_dir=self.content)
        with self.assertRaises(ValueError):
            blobs.Store()

    def test_when_the_content_dir_vanishes_after_opening_it_should_fail_the_copy_instead_of_recreating_it(self):
        store = blobs.Store(content_dir=self.content)
        self.content.rmdir()
        data = b'after unmount'
        put_upstream(self.upstream, blobs.hash_bytes_v1(data), data)
        with self.assertRaises(FileNotFoundError):
            blobs.copy_one(blobs.FolderSource(self.upstream), store, blobs.hash_bytes_v1(data))
        self.assertFalse(self.content.exists())

    def test_when_a_root_flag_meets_a_content_dir_it_should_refuse_both(self):
        for args, flag in ((self.args(to=str(self.tmp), content_dir=str(self.content)), '--to'),
                           (self.args(storage_root=str(self.tmp), content_dir=str(self.content)), '--storage-root')):
            with self.subTest(flag=flag), self.assertRaisesRegex(migrate.MigrationError, f'--content-dir or {flag}'):
                migrate.content_store(args)
        os.environ['STORAGE_CONTENT_DIR'] = str(self.content)
        with self.assertRaisesRegex(migrate.MigrationError, 'STORAGE_CONTENT_DIR names'):
            migrate.content_store(self.args(to=str(self.tmp)))

    def test_when_a_blobs_command_names_conflicting_trees_it_should_refuse_before_any_database(self):
        missing = str(self.tmp / 'missing')
        with unittest.mock.patch.object(migrate, 'psql', side_effect=AssertionError('no database access')):
            for source in ('worlds-content-server', 'events', 'social-service-ea'):
                with self.subTest(source=source):
                    code, err = self.run_cli('blobs', source, '--to', str(self.tmp), '--content-dir', str(self.content))
                    self.assertEqual((code, 'pass either --content-dir or --to' in err), (1, True), err)
                    code, err = self.run_cli('blobs', source, '--content-dir', missing)
                    self.assertEqual((code, 'does not exist' in err), (1, True), err)
            code, err = self.run_cli('blobs', 'worlds-content-server', '--verify', '--content-dir', missing)
            self.assertEqual((code, 'does not exist' in err), (1, True), err)
        self.assertFalse(Path(missing).exists())

    def test_when_badge_art_is_aimed_at_the_content_tree_it_should_refuse(self):
        code, err = self.run_cli('blobs', 'badges', '--content-dir', str(self.content))
        self.assertEqual(code, 1)
        self.assertIn('never to --content-dir', err)
        os.environ['STORAGE_CONTENT_DIR'] = str(self.content)
        for art in (self.content, self.content / 'badges', self.content.parent):
            with self.subTest(art=art):
                code, err = self.run_cli('blobs', 'badges', '--to', str(art))
                self.assertEqual(code, 1)
                self.assertIn('overlaps the node\'s content tree', err)
        os.environ.pop('STORAGE_CONTENT_DIR')
        os.environ['STORAGE_ROOT_FOLDER'] = str(self.tmp / 'node')
        os.environ['BADGES_ASSETS_DIR'] = str(self.tmp / 'node' / 'contents' / 'art')
        code, err = self.run_cli('blobs', 'badges')
        self.assertIn('overlaps the node\'s content tree', err)
        # Art beside the content tree is badge art's own directory: the copy goes ahead.
        os.environ['BADGES_ASSETS_DIR'] = str(self.tmp / 'node' / 'badges')
        with unittest.mock.patch.object(migrate, 'cmd_badge_art', return_value=0) as badge_art:
            self.assertEqual(self.run_cli('blobs', 'badges'), (0, ''))
        badge_art.assert_called_once()

    def test_when_verifying_a_publication_it_should_open_the_same_tree_as_the_copy(self):
        os.environ['CAMERA_REEL_IMPORT_API_URL'] = 'https://camera.example.test'
        data = b'published'
        inventory = self.tmp / 'inventory.csv'
        for store in (blobs.Store(content_dir=self.content), blobs.Store(self.tmp / 'node')):
            with self.subTest(direct=store.direct):
                cid = self.copy(store, data)
                inventory.write_text(f'{cid},{len(data)}\n')
                done = subprocess.run([sys.executable, str(migrate.HERE / 'blobs.py'), 'verify-publication',
                                       str(inventory), *store.verify_args()], capture_output=True, text=True)
                self.assertEqual((done.returncode, done.stdout.strip()), (0, f'{cid},{len(data)}'), done.stderr)
                command = next(line for line in migrate.camera_publication(store, inventory) if 'FROM PROGRAM' in line)
                self.assertIn(migrate.shlex.join(store.verify_args()), command)
                store.path(cid).unlink()
                done = subprocess.run([sys.executable, str(migrate.HERE / 'blobs.py'), 'verify-publication',
                                       str(inventory), *store.verify_args()], capture_output=True, text=True)
                self.assertNotEqual(done.returncode, 0)
                self.assertEqual(done.stdout, '')
        self.assertEqual(blobs.Store(content_dir=self.content).verify_args(), ['--content-dir', str(self.content.resolve())])
        self.assertEqual(blobs.Store(self.tmp / 'node').verify_args(), [str((self.tmp / 'node').resolve())])
        done = subprocess.run([sys.executable, str(migrate.HERE / 'blobs.py'), 'verify-publication', str(inventory),
                               '--content-dir', str(self.tmp / 'missing')], capture_output=True, text=True)
        self.assertNotEqual(done.returncode, 0)
        self.assertFalse((self.tmp / 'missing').exists())


class MissingThreshold(unittest.TestCase):
    def setUp(self):
        self.args = migrate.parser().parse_args(['blobs', 'worlds-content-server'])

    def test_when_a_small_batch_loses_a_few_keys_it_should_stay_under_the_count_floor(self):
        self.assertFalse(migrate.too_many_missing(1, 5, self.args))
        self.assertFalse(migrate.too_many_missing(10, 10, self.args))

    def test_when_a_batch_loses_more_than_both_limits_it_should_fail(self):
        self.assertTrue(migrate.too_many_missing(11, 100, self.args))
        self.assertFalse(migrate.too_many_missing(11, 2000, self.args))


class RecordOutcomes(unittest.TestCase):
    def test_when_there_are_more_than_a_batch_of_outcomes_it_should_flush_in_batches(self):
        outcomes = [blobs.Outcome(f'k{i}', 'copied', f'c{i}', 1) if i % 3 else
                    blobs.Outcome(f'k{i}', 'missing', reason='absent upstream') for i in range(2500)]
        outcomes.append(blobs.Outcome('flaky', 'failed', reason='read failed 3 times'))
        flushed = []
        counts, report, missing = migrate.record_outcomes(
            iter(outcomes), lambda s, m: flushed.append((len(s), len(m))), len(outcomes), lambda line: None)
        self.assertEqual(flushed, [(1000, 0), (666, 0)])
        self.assertEqual(len(missing), 834)
        self.assertEqual(counts['failed'], 1)
        self.assertIn("  'flaky': read failed 3 times", report)
        migrate.record_missing(lambda s, m: flushed.append((len(s), len(m))), missing)
        self.assertEqual(flushed[2:], [(0, 834)])

    def test_when_the_copy_stops_part_way_it_should_record_what_it_finished(self):
        def outcomes():
            yield blobs.Outcome('a', 'copied', 'ca', 1)
            raise blobs.SourceError('expired credentials')
        flushed = []
        with self.assertRaises(blobs.SourceError):
            migrate.record_outcomes(outcomes(), lambda s, m: flushed.append(s), 1, lambda line: None)
        self.assertEqual(flushed, [[('a', 'ca', 1)]])


class WhitelistRows(unittest.TestCase):
    def test_when_an_entry_sets_limits_it_should_convert_megabytes(self):
        rows = migrate.whitelist_rows({'big.dcl.eth': {'max_parcels': 50, 'max_size_in_mb': 200}}, None)
        self.assertEqual(rows, {'big.dcl.eth': (50, 200 * 1024 * 1024)})

    def test_when_an_entry_has_no_size_it_should_take_the_old_max_size(self):
        rows = migrate.whitelist_rows({'a.dcl.eth': {'allow_sdk6': True}, 'b.dcl.eth': {'max_size_in_mb': 0}}, 100)
        self.assertEqual(rows, {'a.dcl.eth': (None, 100 * 1024 * 1024), 'b.dcl.eth': (None, 100 * 1024 * 1024)})

    def test_when_an_entry_has_no_size_and_no_max_size_is_given_it_should_refuse(self):
        with self.assertRaisesRegex(migrate.MigrationError, '--max-size-mb'):
            migrate.whitelist_rows({'a.dcl.eth': {'max_parcels': 9}}, None)

    def test_when_an_ens_world_is_listed_it_should_keep_only_its_parcels(self):
        rows = migrate.whitelist_rows({'x.eth': {'max_parcels': 9, 'max_size_in_mb': 500}, 'y.eth': {}}, None)
        self.assertEqual(rows, {'x.eth': (9, None)})

    def test_when_a_key_is_not_lowercase_and_trimmed_it_should_warn_and_skip_it(self):
        warnings = []
        rows = migrate.whitelist_rows({'Big.dcl.eth': {'max_parcels': 50, 'max_size_in_mb': 200},
                                       ' big.dcl.eth': {'max_parcels': 60, 'max_size_in_mb': 300},
                                       'big.dcl.eth': {'max_parcels': 10, 'max_size_in_mb': 20}}, None,
                                      warn=warnings.append)
        self.assertEqual(rows, {'big.dcl.eth': (10, 20 * 1024 * 1024)})
        self.assertEqual(len(warnings), 2)

    def test_when_a_limit_exceeds_the_column_range_it_should_cap_it(self):
        rows = migrate.whitelist_rows({'a.dcl.eth': {'max_parcels': 2 ** 40, 'max_size_in_mb': str(2 ** 60)}}, None)
        self.assertEqual(rows, {'a.dcl.eth': (2 ** 31 - 1, (2 ** 63 - 1) // (1024 * 1024) * 1024 * 1024)})

    def test_when_limits_are_integer_strings_it_should_read_them_as_upstream_does(self):
        rows = migrate.whitelist_rows({'a.dcl.eth': {'max_parcels': '12', 'max_size_in_mb': '30'},
                                       'b.dcl.eth': {'max_parcels': '1.5', 'max_size_in_mb': 'big'}}, 100)
        self.assertEqual(rows, {'a.dcl.eth': (12, 30 * 1024 * 1024), 'b.dcl.eth': (None, 100 * 1024 * 1024)})


def free_port():
    with socket.socket() as s:
        s.bind(('127.0.0.1', 0))
        return s.getsockname()[1]


# A throwaway server to use instead of initdb (e.g. a disposable container). Tests create and drop
# databases there, so a non-local one also needs DISPOSABLE_ENV=1.
SERVER_ENV = 'MIGRATION_TEST_SERVER_URL'
DISPOSABLE_ENV = 'MIGRATION_TEST_SERVER_DISPOSABLE'
# CI must run these tests: there a missing binary or a schema that does not apply fails instead of skipping.
IN_CI = bool(os.environ.get('CI'))


@unittest.skipUnless(IN_CI or (shutil.which('psql') and (os.environ.get(SERVER_ENV) or
                                                        (shutil.which('initdb') and shutil.which('pg_ctl')))),
                     'PostgreSQL binaries are not on PATH')
class AgainstPostgres(CommsMigrationCases, SocialMigrationCases, WorldsMigrationCases, FinancialMigrationCases,
                      ContentMigrationCases, unittest.TestCase):
    """A throwaway cluster: the toy source end to end, and every real manifest's load against the schema."""

    @classmethod
    def setUpClass(cls):
        if not shutil.which('psql'):
            raise RuntimeError('psql is not on PATH')
        cls.tmp = Path(tempfile.mkdtemp())
        cls.addClassCleanup(shutil.rmtree, cls.tmp)
        # Per-run database names, so concurrent runs on one server never touch each other's.
        cls.suffix = f'_t{os.getpid()}_{os.urandom(3).hex()}'
        server = os.environ.get(SERVER_ENV)
        if server:
            validate_test_server(server)
            cls.base = server.rstrip('/').rsplit('/', 1)[0] if server.count('/') > 2 else server.rstrip('/')
            cls.addClassCleanup(cls.drop_fixture_databases)
        else:
            cls.base = cls.enterClassContext(private_postgres_cluster())

    @classmethod
    def drop_fixture_databases(cls):
        names = migrate.psql(f'{cls.base}/postgres', "SELECT datname FROM pg_database WHERE datname LIKE"
                             f" {migrate.literal('%' + cls.suffix)};\n").split()
        for name in names:
            migrate.psql(f'{cls.base}/postgres', f'DROP DATABASE IF EXISTS {name} WITH (FORCE);\n')

    @classmethod
    def db_name(cls, db):
        return db if db == 'postgres' else f'{db}{cls.suffix}'

    def url(self, db):
        return f'{self.base}/{self.db_name(db)}'

    def mark_parents_completed(self, db, source):
        """Records every source `source` runs after as completed on `db`, so it may run alone."""
        self.seed_parents(self.url(db), [source])

    @staticmethod
    def seed_parents(target_url, names):
        sources = migrate.discover(migrate.SOURCES)
        values = ', '.join(f'({migrate.literal(dep)}, {migrate.literal(step.name)}, now(), now(), now())'
                           for name in names if name in sources for dep in sources[name].after
                           if dep not in names for step in sources[dep].steps)
        if values:
            migrate.ensure_checkpoint_table(target_url)
            migrate.psql(target_url, 'INSERT INTO dcl_migration.checkpoint (source, step, walk_started_at,'
                         f' completed_at, last_completed_walk_started_at) VALUES {values} ON CONFLICT DO NOTHING;\n')

    def schema_unavailable(self, message):
        if IN_CI:
            self.fail(message)
        self.skipTest(message)

    def sql(self, db, script):
        return migrate.psql(self.url(db), script)

    def fresh_db(self, name):
        real = self.db_name(name)
        self.sql('postgres', f'DROP DATABASE IF EXISTS {real};\nCREATE DATABASE {real};\n')
        return name

    def test_when_the_role_holds_no_privilege_on_an_existing_ledger_table_the_setup_should_not_alter_it(self):
        db = self.fresh_db('ddl_unprivileged')
        migrate.ensure_checkpoint_table(self.url(db))
        role = f'ddl_unprivileged{self.suffix}'
        self.sql(db, f"""CREATE ROLE {role} LOGIN PASSWORD 'test';
                         GRANT CREATE ON DATABASE {self.db_name(db)} TO {role};
                         GRANT USAGE, CREATE ON SCHEMA dcl_migration TO {role};\n""")
        self.addCleanup(self.sql, 'postgres', f'DROP ROLE IF EXISTS {role};\n')
        self.addCleanup(self.sql, db, f'DROP OWNED BY {role};\n')
        host = urllib.parse.urlsplit(self.base).netloc.rsplit('@', 1)[-1]
        migrate.ensure_checkpoint_table(f'postgres://{role}:test@{host}/{self.db_name(db)}')
        with self.assertRaisesRegex(migrate.MigrationError, 'permission denied'):
            migrate.psql(f'postgres://{role}:test@{host}/{self.db_name(db)}',
                         'SELECT count(*) FROM dcl_migration.builder_imported;\n')

    def migrate(self, *args, sources_dir, seed_parents=True):
        """Runs the CLI. A `run` of real sources first records the sources they run after as
        completed (the order rule has its own tests), unless `seed_parents` is false."""
        target = os.environ.get('TARGET_DATABASE_URL')
        if args and args[0] == 'run' and seed_parents and target and sources_dir == migrate.SOURCES:
            names = list(itertools.takewhile(lambda a: not a.startswith('-'), args[1:]))
            self.seed_parents(target, names)
        if args and args[0] == 'run' and '--worlds-blocked-names' not in args:
            fixture = self.tmp / 'empty-world-blocklist.json'
            fixture.write_text('[]')
            args = (*args, '--worlds-blocked-names', str(fixture))
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = migrate.main(['--sources-dir', str(sources_dir), *args])
        return code, out.getvalue()

    def toy(self):
        sources = self.tmp / 'sources'
        if not sources.exists():
            write_source(sources)
        src, tgt = self.fresh_db('toy_src'), self.fresh_db('toy_tgt')
        self.sql(src, textwrap.dedent('''
            CREATE TABLE things (id int PRIMARY KEY, title text, updated_at timestamp NOT NULL);
            INSERT INTO things SELECT g, 'it''s ' || g || E'\\n"q",x', timestamp '2026-01-01' + (g % 7) * interval '1 hour'
              FROM generate_series(1, 250) g;
            CREATE TABLE tags (name text PRIMARY KEY, n int);
            INSERT INTO tags SELECT 't' || g, g FROM generate_series(1, 30) g;
        '''))
        self.sql(tgt, 'CREATE SCHEMA app;\nCREATE TABLE app.things (id int PRIMARY KEY, title text, updated_at timestamp);\n'
                      'CREATE TABLE app.tags (name text PRIMARY KEY, n int);\n')
        env = {'TOY_DATABASE_URL': self.url(src), 'TARGET_DATABASE_URL': self.url(tgt)}
        patcher = unittest.mock.patch.dict(os.environ, env)
        patcher.start()
        self.addCleanup(patcher.stop)
        return sources, src, tgt

    def count(self, db, table):
        return int(self.sql(db, f'SELECT count(*) FROM {table};\n').strip())

    def test_when_dry_running_it_should_write_nothing(self):
        sources, _, tgt = self.toy()
        code, out = self.migrate('run', 'toy', '--dry-run', '--batch-size', '100', sources_dir=sources)
        self.assertEqual(code, 0, out)
        self.assertIn('inserted or upserted 250', out)
        self.assertEqual(self.count(tgt, 'app.things'), 0)
        self.assertEqual(self.sql(tgt, "SELECT to_regnamespace('dcl_migration') IS NULL;\n").strip(), 't')

    def test_when_dry_running_a_step_that_needs_an_earlier_one_it_should_see_its_rows(self):
        sources, _, tgt = self.toy()
        self.sql(tgt, 'ALTER TABLE app.tags ADD COLUMN thing int REFERENCES app.things (id);\n')
        dependent = {**FILES, 'tags.load.sql': 'INSERT INTO app.tags SELECT name, n, n FROM stage '
                                               'ON CONFLICT (name) DO UPDATE SET n = EXCLUDED.n;\n'}
        dep_dir = self.tmp / 'dependent'
        if not dep_dir.exists():
            write_source(dep_dir, dependent)
        code, out = self.migrate('run', 'toy', '--dry-run', sources_dir=dep_dir)
        self.assertEqual(code, 0, out)
        self.assertIn('toy/tags: first walk: 30 rows', out)
        self.assertEqual(self.count(tgt, 'app.tags'), 0)

    def test_when_the_source_lacks_a_steps_required_relation_it_should_read_nothing_dry_or_not(self):
        _, src, tgt = self.toy()
        optional = {**FILES, 'source.toml': MANIFEST.replace('name = "tags"', 'name = "tags"\nrequires = "tags"')}
        opt_dir = self.tmp / 'optional'
        if not opt_dir.exists():
            write_source(opt_dir, optional)
        self.sql(src, 'DROP TABLE tags;\n')
        for dry in (('--dry-run',), ()):
            code, out = self.migrate('run', 'toy', *dry, sources_dir=opt_dir)
            self.assertEqual(code, 0, out)
            self.assertIn('toy/tags: first walk: 0 rows' if dry else 'tags: done, 0 rows', out)
        self.assertEqual((self.count(tgt, 'app.things'), self.count(tgt, 'app.tags')), (250, 0))

    def test_when_a_batch_fails_it_should_resume_after_the_last_committed_one(self):
        sources, _, tgt = self.toy()
        self.sql(tgt, 'ALTER TABLE app.things ADD CONSTRAINT stop_here CHECK (id <> 150);\n')
        code, _ = self.migrate('run', 'toy', '--step', 'things', '--batch-size', '100', sources_dir=sources)
        self.assertEqual(code, 1)
        committed = self.count(tgt, 'app.things')
        self.assertEqual(committed, 100)
        self.sql(tgt, 'ALTER TABLE app.things DROP CONSTRAINT stop_here;\n')
        code, out = self.migrate('run', 'toy', '--batch-size', '100', sources_dir=sources)
        self.assertEqual(code, 0, out)
        self.assertIn('resuming interrupted walk', out)
        self.assertEqual(self.count(tgt, 'app.things'), 250)
        self.assertEqual(self.sql(tgt, 'SELECT walk_rows FROM dcl_migration.checkpoint WHERE step = \'things\';\n')
                         .strip(), '250')

    def test_when_rows_change_it_should_reimport_from_since(self):
        sources, src, tgt = self.toy()
        self.assertEqual(self.migrate('run', 'toy', sources_dir=sources)[0], 0)
        self.sql(src, "UPDATE things SET title = 'changed', updated_at = timestamp '2026-03-01' WHERE id <= 3;\n"
                      "UPDATE tags SET n = -1 WHERE name = 't1';\n")
        code, out = self.migrate('run', 'toy', '--since', '2026-02-01T00:00:00Z', sources_dir=sources)
        self.assertEqual(code, 0, out)
        self.assertIn('batch 1: 3 rows', out)
        self.assertEqual(self.sql(tgt, "SELECT count(*) FROM app.things WHERE title = 'changed';\n").strip(), '3')
        self.assertEqual(self.sql(tgt, "SELECT n FROM app.tags WHERE name = 't1';\n").strip(), '-1')

    def test_when_continuing_without_since_it_should_pick_up_rows_past_the_cursor(self):
        sources, src, tgt = self.toy()
        self.assertEqual(self.migrate('run', 'toy', sources_dir=sources)[0], 0)
        self.sql(src, "INSERT INTO things VALUES (999, 'late', timestamp '2026-04-01');\n")
        code, out = self.migrate('run', 'toy', '--step', 'things', sources_dir=sources)
        self.assertEqual(code, 0, out)
        self.assertIn('catching up: since 2026-01-01T05:50:00Z', out)
        self.assertEqual(self.count(tgt, 'app.things'), 251)

    def test_when_a_row_commits_late_below_the_cursor_it_should_be_read_by_the_next_run(self):
        sources, src, tgt = self.toy()
        self.assertEqual(self.migrate('run', 'toy', '--step', 'things', sources_dir=sources)[0], 0)
        self.sql(src, "INSERT INTO things VALUES (998, 'late', timestamp '2026-01-01 05:55');\n")
        code, out = self.migrate('run', 'toy', '--step', 'things', sources_dir=sources)
        self.assertEqual(code, 0, out)
        self.assertEqual(self.sql(tgt, 'SELECT title FROM app.things WHERE id = 998;\n').strip(), 'late')

    def test_when_two_extract_rows_share_a_cursor_it_should_stop_before_loading_them(self):
        sources, src, tgt = self.toy()
        self.sql(src, 'ALTER TABLE tags DROP CONSTRAINT tags_pkey;\n'
                      "INSERT INTO tags VALUES ('t5', 99);\n")
        code, _ = self.migrate('run', 'toy', '--step', 'tags', '--batch-size', '4', sources_dir=sources)
        self.assertEqual(code, 1)
        self.assertLess(self.count(tgt, 'app.tags'), 30)

    def test_when_a_resumed_walk_repeats_the_committed_key_it_should_stop(self):
        sources, src, tgt = self.toy()
        self.sql(tgt, "ALTER TABLE app.tags ADD CONSTRAINT stop_here CHECK (name <> 't13');\n")
        self.assertEqual(self.migrate('run', 'toy', '--step', 'tags', '--batch-size', '4', sources_dir=sources)[0], 1)
        self.sql(tgt, 'ALTER TABLE app.tags DROP CONSTRAINT stop_here;\n')
        self.sql(src, "ALTER TABLE tags DROP CONSTRAINT tags_pkey;\nINSERT INTO tags VALUES ('t12', 99);\n")
        code, out = self.migrate('run', 'toy', '--step', 'tags', '--batch-size', '4', sources_dir=sources)
        self.assertEqual(code, 1, out)
        self.assertEqual(self.count(tgt, 'app.tags'), 4)

    def test_when_keys_are_equal_but_render_differently_it_should_stop(self):
        sources, src, _ = self.toy()
        numeric = {**FILES, 'tags.extract.sql': 'SELECT name, n FROM tags\n',
                   'source.toml': MANIFEST.replace('key = ["name"]', 'key = ["k"]').replace(
                       '{ name = "name", type = "text" }, { name = "n", type = "integer" }',
                       '{ name = "k", type = "numeric" }, { name = "name", type = "text" }, '
                       '{ name = "n", type = "integer" }')}
        numeric['tags.extract.sql'] = 'SELECT k, name, n FROM tags\n'
        numeric['tags.load.sql'] = 'INSERT INTO app.tags SELECT name, n FROM stage ON CONFLICT DO NOTHING;\n'
        num_dir = self.tmp / 'numeric'
        if not num_dir.exists():
            write_source(num_dir, numeric)
        self.sql(src, "ALTER TABLE tags ADD COLUMN k numeric;\nUPDATE tags SET k = n;\n"
                      "UPDATE tags SET k = 1.00 WHERE name = 't2';\nUPDATE tags SET k = 1.0 WHERE name = 't1';\n")
        code, out = self.migrate('run', 'toy', '--step', 'tags', sources_dir=num_dir)
        self.assertEqual(code, 1, out)

    def test_when_the_source_database_sets_session_timeouts_it_should_not_cut_the_walk(self):
        sources, src, tgt = self.toy()
        slow = {**FILES, 'things.extract.sql': "SELECT id, title, updated_at AT TIME ZONE 'UTC' AS updated_at"
                                               " FROM things CROSS JOIN (SELECT pg_sleep(0.5)) AS s\n"}
        slow_dir = self.tmp / 'slow'
        if not slow_dir.exists():
            write_source(slow_dir, slow)
        real = self.db_name(src)
        self.sql('postgres', f"ALTER DATABASE {real} SET statement_timeout = '200ms';\n"
                             f"ALTER DATABASE {real} SET transaction_timeout = '200ms';\n")
        code, out = self.migrate('run', 'toy', '--step', 'things', sources_dir=slow_dir)
        self.assertEqual(code, 0, out)
        self.assertEqual(self.count(tgt, 'app.things'), 250)

    def test_when_the_source_fails_mid_walk_it_should_not_complete_the_walk(self):
        sources, src, tgt = self.toy()
        self.sql(src, "UPDATE things SET title = 'boom' WHERE id = 230;\n")
        failing = {**FILES, 'things.extract.sql': "SELECT id, CASE WHEN title = 'boom' THEN (1/0)::text"
                                                  " ELSE title END AS title, updated_at AT TIME ZONE 'UTC'"
                                                  " AS updated_at FROM things\n"}
        fail_dir = self.tmp / 'failing'
        if not fail_dir.exists():
            write_source(fail_dir, failing)
        code, _ = self.migrate('run', 'toy', '--step', 'things', sources_dir=fail_dir)
        self.assertEqual(code, 1)
        self.assertEqual(self.sql(tgt, "SELECT to_regclass('dcl_migration.checkpoint') IS NULL OR NOT EXISTS ("
                                       "SELECT 1 FROM dcl_migration.checkpoint WHERE step = 'things'"
                                       " AND completed_at IS NOT NULL);\n").strip(), 't')

    def test_when_restarting_it_should_walk_everything_again(self):
        sources, _, tgt = self.toy()
        self.assertEqual(self.migrate('run', 'toy', '--step', 'things', sources_dir=sources)[0], 0)
        self.sql(tgt, 'DELETE FROM app.things WHERE id <= 10;\n')
        code, out = self.migrate('run', 'toy', '--step', 'things', '--restart', sources_dir=sources)
        self.assertEqual(code, 0, out)
        self.assertIn('restart', out)
        self.assertEqual(self.count(tgt, 'app.things'), 250)

    def test_when_running_since_last_it_should_reread_from_the_last_walk(self):
        sources, src, tgt = self.toy()
        self.assertEqual(self.migrate('run', 'toy', '--step', 'things', sources_dir=sources)[0], 0)
        self.sql(src, "UPDATE things SET title = 'again' WHERE id = 6;\n")
        code, out = self.migrate('run', 'toy', '--step', 'things', '--since', 'last', sources_dir=sources)
        self.assertEqual(code, 0, out)
        self.assertIn('since last', out)
        self.assertEqual(self.sql(tgt, 'SELECT title FROM app.things WHERE id = 6;\n').strip(), 'again')

    def test_when_a_checkpoint_moves_under_a_run_it_should_stop(self):
        sources, _, tgt = self.toy()
        self.assertEqual(self.migrate('run', 'toy', '--step', 'things', sources_dir=sources)[0], 0)
        step = migrate.load_source(sources / 'toy').steps[0]
        walk = migrate.Walk(None, ['2026-01-01 06:00:00+00', '250'], '2026-01-01T00:00:00Z', 0, False, '')
        script = migrate.batch_script(step, walk, batch_size=10,
                                      expected=(['stale', '1'], '2026-01-01T00:00:00Z'))
        with tempfile.NamedTemporaryFile('w', suffix='.sql') as f, open(os.devnull, 'rb') as empty:
            f.write(script)
            f.flush()
            with self.assertRaisesRegex(migrate.MigrationError, 'changed under this run'):
                migrate.psql(self.url(tgt), None, stdin=empty, extra=['-f', f.name])

    def test_every_manifest_should_load_into_the_current_schema(self):
        sources = migrate.discover(migrate.SOURCES)
        if not sources:
            self.skipTest('no manifests')
        db = self.fresh_db('catalyst_schema')
        self.sql('postgres', "SELECT 1;\n")
        schema = ''.join(p.read_text() + '\n' for p in sorted((ROOT / 'schemas').glob('*.sql')))
        try:
            self.sql(db, schema)
        except migrate.MigrationError as e:
            self.schema_unavailable(f'schemas/ does not apply on this cluster: {str(e)[:200]}')
        env = {s.database_env: '' for s in sources.values()}
        env['TARGET_DATABASE_URL'] = self.url(db)
        env['CAMERA_REEL_IMPORT_API_URL'] = 'https://camera.example.test'
        env['FORUM_URL'] = 'https://forum.example.test'
        # This mapping depends on the additive runtime filename and MIME capabilities.
        self.sql(db, 'ALTER TABLE camera_reel.images ADD COLUMN IF NOT EXISTS original_filename text; '
                     'ALTER TABLE camera_reel.images ADD COLUMN IF NOT EXISTS image_content_type text;')
        with unittest.mock.patch.dict(os.environ, env):
            code, out = self.migrate('check', sources_dir=migrate.SOURCES)
        self.assertEqual(code, 0, out)

    def shop_pictures(self):
        src, tgt = self.fresh_db('shop_picture_src'), self.catalyst_db('shop_picture_tgt')
        self.sql(src, """CREATE TABLE outfit_thumbnails (
            hash text PRIMARY KEY, size integer NOT NULL, bytes bytea NOT NULL,
            content_type text NOT NULL DEFAULT 'image/png',
            author_address text NOT NULL DEFAULT '0x0000000000000000000000000000000000000001',
            created_at bigint NOT NULL DEFAULT 1700000000000);
        """)
        node = self.tmp / 'shop-picture-store'
        self.addCleanup(shutil.rmtree, node, True)
        patcher = unittest.mock.patch.dict(os.environ, {
            'SHOP_SERVER_DATABASE_URL': self.url(src), 'TARGET_DATABASE_URL': self.url(tgt),
            'STORAGE_ROOT_FOLDER': str(node)})
        patcher.start()
        self.addCleanup(patcher.stop)
        return src, tgt, node

    def test_shop_pictures_copy_load_verify_and_repair(self):
        src, tgt, node = self.shop_pictures()
        data = blobs.PNG_MAGIC + bytes(range(256))
        key, cid = hashlib.sha256(data).hexdigest(), blobs.hash_bytes_v1(data)
        self.sql(src, f"INSERT INTO outfit_thumbnails(hash, size, bytes) VALUES ('{key}', {len(data)}, decode('{data.hex()}', 'hex'));")
        def command(*args):
            return self.migrate(*args, sources_dir=migrate.SOURCES)
        code, out = command('blobs', 'shop-server')
        self.assertEqual(code, 0, out)
        self.assertEqual(blobs.Store(node).path(cid).read_bytes(), data)
        self.assertEqual(self.sql(tgt, "SELECT object_key, hash, size FROM dcl_migration.blob_inventory WHERE source='shop-server';").strip(),
                         f'{key}\t{cid}\t{len(data)}')
        code, out = command('run', 'shop-server', '--step', 'outfit_thumbnail')
        self.assertEqual(code, 0, out)
        self.assertEqual(self.sql(tgt, 'SELECT hash, blob_cid, size FROM shop.outfit_thumbnails;').strip(),
                         f'{key}\t{cid}\t{len(data)}')
        code, out = command('blobs', 'shop-server')
        self.assertEqual(code, 0, out)
        self.assertIn('already there 1', out)
        self.assertEqual(self.count(tgt, 'shop.outfit_thumbnails'), 1)
        # Verify uses the target alone and detects same-size corruption as well as missing files.
        with unittest.mock.patch.dict(os.environ, {'SHOP_SERVER_DATABASE_URL': ''}):
            self.assertEqual(command('blobs', 'shop-server', '--verify')[0], 0)
            blobs.Store(node).path(cid).write_bytes(b'x' * len(data))
            self.assertEqual(command('blobs', 'shop-server', '--verify')[0], 1)
        self.assertEqual(command('blobs', 'shop-server')[0], 0)
        self.assertEqual(blobs.Store(node).path(cid).read_bytes(), data)
        blobs.Store(node).path(cid).unlink()
        self.assertEqual(command('run', 'shop-server', '--step', 'outfit_thumbnail', '--restart')[0], 1)
        self.assertEqual(command('blobs', 'shop-server')[0], 0)
        self.assertEqual(command('blobs', 'shop-server', '--verify')[0], 0)
        self.assertEqual(self.sql(src, 'SELECT count(*) FROM outfit_thumbnails;').strip(), '1')

    def test_shop_pictures_reject_invalid_bytes_and_resume(self):
        src, tgt, node = self.shop_pictures()
        def copy():
            return self.migrate('blobs', 'shop-server', sources_dir=migrate.SOURCES)
        self.assertEqual(copy()[0], 0)  # Empty source is a valid no-op.
        for data, size, key in [(b'', 0, '0' * 64), (b'x', 2, hashlib.sha256(b'x').hexdigest()),
                                (b'x', 1, '0' * 64), (b'x', 1, '../invalid'),
                                (b'x' * (1048576 + 1), 1, '0' * 64),
                                (b'x' * (1048576 + 1), 1048576 + 1,
                                 hashlib.sha256(b'x' * (1048576 + 1)).hexdigest()),
                                (b'x', 1, 'bad\n' * 100)]:
            with self.subTest(size=size, key=key):
                self.sql(src, "TRUNCATE outfit_thumbnails; INSERT INTO outfit_thumbnails(hash, size, bytes) "
                             f"VALUES ({migrate.literal(key)}, {size}, decode('{data.hex()}', 'hex'));")
                errors = io.StringIO()
                with contextlib.redirect_stderr(errors):
                    self.assertEqual(copy()[0], 1)
                self.assertIn(repr(key[:80]), errors.getvalue())
                self.assertIn(f'declared size {size}, actual size {len(data)}', errors.getvalue())
                self.assertLess(len(errors.getvalue()), 600)
                self.assertEqual(self.count(tgt, 'dcl_migration.blob_inventory'), 0)
        data = b'valid picture bytes'
        key = hashlib.sha256(data).hexdigest()
        self.sql(src, "TRUNCATE outfit_thumbnails; INSERT INTO outfit_thumbnails(hash, size, bytes) "
                     f"VALUES ('{key}', {len(data)}, decode('{data.hex()}', 'hex')), ('{'f' * 64}', 1, decode('78', 'hex'));")
        self.assertEqual(copy()[0], 1)
        self.assertEqual(self.count(tgt, 'dcl_migration.blob_inventory'), 1)
        self.sql(src, f"DELETE FROM outfit_thumbnails WHERE hash = '{'f' * 64}';")
        code, out = copy()
        self.assertEqual(code, 0, out)
        self.assertIn('already there 1', out)
        self.assertEqual(self.count(tgt, 'dcl_migration.blob_inventory'), 1)

    def test_shop_pictures_batch_inventory_and_accept_exact_size_limit(self):
        src, tgt, node = self.shop_pictures()
        pictures = [b'x' * 1048576] + [f'picture {i}'.encode() for i in range(17)]
        values = ','.join(f"('{hashlib.sha256(data).hexdigest()}', {len(data)}, decode('{data.hex()}', 'hex'))"
                          for data in pictures)
        self.sql(src, f'INSERT INTO outfit_thumbnails(hash, size, bytes) VALUES {values};')
        record = migrate.record_blobs
        def record_after_files(target_url, source, stored, missing):
            for _, cid, size in stored:
                self.assertEqual(blobs.Store(node).intact(cid), size)
            return record(target_url, source, stored, missing)
        with unittest.mock.patch.object(migrate, 'record_blobs', side_effect=record_after_files) as writes, \
                unittest.mock.patch.object(migrate, 'psql', wraps=migrate.psql) as queries:
            code, out = self.migrate('blobs', 'shop-server', sources_dir=migrate.SOURCES)
        self.assertEqual(code, 0, out)
        self.assertEqual([len(call.args[2]) for call in writes.call_args_list], [16, 2])
        reads = [call for call in queries.call_args_list if 'FROM outfit_thumbnails ' in call.args[1]]
        self.assertEqual(len(reads), 5)  # Three metadata queries and two bounded payload queries.
        self.assertTrue(all(call.kwargs.get('read_only') for call in reads))
        self.assertEqual(self.count(tgt, 'dcl_migration.blob_inventory'), 18)
        self.assertEqual(blobs.Store(node).path(blobs.hash_bytes_v1(pictures[0])).read_bytes(), pictures[0])

    def test_shop_pictures_rerun_skips_source_bytes_and_renews_gc_grace(self):
        src, _, node = self.shop_pictures()
        data = b'cached picture'
        key, cid = hashlib.sha256(data).hexdigest(), blobs.hash_bytes_v1(data)
        self.sql(src, f"INSERT INTO outfit_thumbnails(hash, size, bytes) VALUES ('{key}', {len(data)}, decode('{data.hex()}', 'hex'));")
        def copy(*flags):
            return self.migrate('blobs', 'shop-server', *flags, sources_dir=migrate.SOURCES)
        self.assertEqual(copy()[0], 0)
        path = blobs.Store(node).path(cid)
        os.utime(path, (1, 1))
        inode = path.stat().st_ino
        with unittest.mock.patch.object(migrate, 'psql', wraps=migrate.psql) as queries:
            self.assertEqual(copy()[0], 0)
        payloads = [call for call in queries.call_args_list if "encode(bytes, 'hex')" in call.args[1]]
        self.assertEqual(payloads, [])
        self.assertGreater(path.stat().st_mtime, 1)
        self.assertEqual(path.stat().st_ino, inode)
        self.assertEqual(path.read_bytes(), data)
        fresh = b'new picture'
        fresh_key = hashlib.sha256(fresh).hexdigest()
        self.sql(src, f"INSERT INTO outfit_thumbnails(hash, size, bytes) VALUES ('{fresh_key}', {len(fresh)}, decode('{fresh.hex()}', 'hex'));")
        with unittest.mock.patch.object(migrate, 'psql', wraps=migrate.psql) as queries:
            self.assertEqual(copy()[0], 0)
        payloads = [call for call in queries.call_args_list if "encode(bytes, 'hex')" in call.args[1]]
        self.assertEqual(len(payloads), 1)
        self.assertIn(fresh_key, payloads[0].args[1])
        self.assertNotIn(key, payloads[0].args[1])
        os.utime(path, (1, 1))
        with unittest.mock.patch.object(migrate, 'psql', wraps=migrate.psql) as queries:
            self.assertEqual(copy('--refresh')[0], 0)
        self.assertEqual(sum("encode(bytes, 'hex')" in call.args[1] for call in queries.call_args_list), 1)
        self.assertGreater(path.stat().st_mtime, 1)
        self.assertEqual(path.stat().st_ino, inode)
        with unittest.mock.patch.dict(os.environ, {'STORAGE_ROOT_FOLDER': ''}):
            self.assertEqual(copy('--content-dir', str(path.parents[1]))[0], 0)

    def test_shop_pictures_verify_uses_a_read_only_database_connection(self):
        _, tgt, _ = self.shop_pictures()
        self.assertEqual(self.migrate('blobs', 'shop-server', sources_dir=migrate.SOURCES)[0], 0)
        readonly = self.url(tgt) + '?' + urllib.parse.urlencode({'options': '-c default_transaction_read_only=on'})
        with unittest.mock.patch.dict(os.environ, {'TARGET_DATABASE_URL': readonly, 'SHOP_SERVER_DATABASE_URL': ''}):
            code, out = self.migrate('blobs', 'shop-server', '--verify', sources_dir=migrate.SOURCES)
        self.assertEqual(code, 0, out)

    def test_shop_pictures_rejects_unsupported_options(self):
        self.shop_pictures()
        for flags in [('--allow-missing',), ('--retry-missing',), ('--skip-probe',),
                      ('--max-missing', '2'), ('--max-missing-count', '20'), ('--workers', '2'),
                      ('--s3-prefix', 'ignored'), ('--verify', '--refresh')]:
            with self.subTest(flags=flags), contextlib.redirect_stderr(io.StringIO()) as errors:
                code, _ = self.migrate('blobs', 'shop-server', *flags, sources_dir=migrate.SOURCES)
                self.assertEqual(code, 1)
                self.assertIn('Shop pictures', errors.getvalue())

    def test_shop_pictures_fails_before_any_full_import_step(self):
        src, _, node = self.shop_pictures()
        data = b'picture before treasury'
        key, cid = hashlib.sha256(data).hexdigest(), blobs.hash_bytes_v1(data)
        self.sql(src, f"INSERT INTO outfit_thumbnails(hash, size, bytes) VALUES ('{key}', {len(data)}, decode('{data.hex()}', 'hex'));")
        self.assertEqual(self.migrate('blobs', 'shop-server', sources_dir=migrate.SOURCES)[0], 0)
        blobs.Store(node).path(cid).write_bytes(b'x' * len(data))
        with unittest.mock.patch.object(migrate, 'run_step') as run, contextlib.redirect_stderr(io.StringIO()) as errors:
            code, _ = self.migrate('run', 'shop-server', sources_dir=migrate.SOURCES)
        self.assertEqual(code, 1)
        run.assert_not_called()
        self.assertIn('missing or corrupt', errors.getvalue())
        # Loss after the first check is reported accurately at the closing check too.
        with unittest.mock.patch.object(migrate, 'verify_shop_pictures', side_effect=[0, 1]), \
                unittest.mock.patch.object(migrate, 'run_step', return_value=(0, 'no writes')), \
                contextlib.redirect_stderr(io.StringIO()) as errors:
            self.assertEqual(self.migrate('run', 'shop-server', sources_dir=migrate.SOURCES)[0], 1)
        self.assertIn('missing or corrupt', errors.getvalue())
        # Financial steps alone never open or inspect the blob store.
        with unittest.mock.patch.object(migrate, 'verify_blobs', side_effect=AssertionError('unexpected picture check')), \
                unittest.mock.patch.object(migrate, 'run_step', return_value=(0, 'no writes')), \
                unittest.mock.patch.dict(os.environ, {'STORAGE_ROOT_FOLDER': ''}):
            self.assertEqual(self.migrate('run', 'shop-server', '--step', 'treasury_ledger',
                                         '--step', 'treasury_pending_refill', sources_dir=migrate.SOURCES)[0], 0)

    def test_shop_pictures_reports_null_size_and_disk_errors_without_tracebacks(self):
        src, _, _ = self.shop_pictures()
        data = b'picture'
        key = hashlib.sha256(data).hexdigest()
        self.sql(src, 'ALTER TABLE outfit_thumbnails ALTER COLUMN size DROP NOT NULL;'
                     f"INSERT INTO outfit_thumbnails(hash, size, bytes) VALUES ('{key}', NULL, decode('{data.hex()}', 'hex'));")
        with contextlib.redirect_stderr(io.StringIO()) as errors:
            code, _ = self.migrate('blobs', 'shop-server', sources_dir=migrate.SOURCES)
        self.assertEqual(code, 1)
        self.assertIn(key, errors.getvalue())
        self.assertIn('error:', errors.getvalue())
        self.sql(src, f'UPDATE outfit_thumbnails SET size = {len(data)};')
        with unittest.mock.patch.object(blobs, '_store_bytes', side_effect=OSError('disk full')), \
                contextlib.redirect_stderr(io.StringIO()) as errors:
            code, _ = self.migrate('blobs', 'shop-server', sources_dir=migrate.SOURCES)
        self.assertEqual(code, 1)
        self.assertIn('disk full', errors.getvalue())
        self.assertIn(key, errors.getvalue())

    def test_shop_pictures_reports_decode_errors_without_tracebacks(self):
        src, _, _ = self.shop_pictures()
        data = b'picture with malformed transport'
        key = hashlib.sha256(data).hexdigest()
        self.sql(src, f"INSERT INTO outfit_thumbnails(hash, size, bytes) VALUES ('{key}', {len(data)}, decode('{data.hex()}', 'hex'));")
        query = migrate.psql
        for malformed_key in (False, True):
            def malformed(url, script, **kwargs):
                result = query(url, script, **kwargs)
                if url == self.url(src):
                    if malformed_key and 'octet_length(bytes)' not in script:
                        return 'ff\t1\n'  # Invalid UTF-8 key from the transport.
                    if not malformed_key and "encode(bytes, 'hex')" in script:
                        return f'{key.encode().hex()}\t{len(data)}\t{len(data)}\tzz\n'
                return result
            with self.subTest(malformed_key=malformed_key), \
                    unittest.mock.patch.object(migrate, 'psql', side_effect=malformed), \
                    contextlib.redirect_stderr(io.StringIO()) as errors:
                code, _ = self.migrate('blobs', 'shop-server', sources_dir=migrate.SOURCES)
            self.assertEqual(code, 1)
            self.assertIn('error: shop-server:', errors.getvalue())
            self.assertNotIn('Traceback', errors.getvalue())

    def test_shop_pictures_preserves_picture_error_when_inventory_write_fails(self):
        src, _, _ = self.shop_pictures()
        data = b'valid prefix'
        key = hashlib.sha256(data).hexdigest()
        self.sql(src, f"INSERT INTO outfit_thumbnails(hash, size, bytes) VALUES ('{key}', {len(data)}, decode('{data.hex()}', 'hex')), ('{'f' * 64}', 1, decode('78', 'hex'));")
        with unittest.mock.patch.object(migrate, 'record_blobs', side_effect=migrate.MigrationError('inventory unavailable')), \
                contextlib.redirect_stderr(io.StringIO()) as errors:
            code, out = self.migrate('blobs', 'shop-server', sources_dir=migrate.SOURCES)
        self.assertEqual(code, 1)
        self.assertIn('f' * 64, errors.getvalue())
        self.assertIn('inventory unavailable', errors.getvalue() + out)

    # ── worlds-content-server: blobs, quota blocks, limits ──

    WCS_SCHEMA = textwrap.dedent('''
        CREATE TABLE worlds (name text PRIMARY KEY, owner text, access jsonb, spawn_coordinates text, title text,
          description text, content_rating text, skybox_time int, categories text[], single_player boolean,
          show_in_places boolean, thumbnail_hash text, settings_version bigint, created_at timestamp NOT NULL,
          updated_at timestamp NOT NULL);
        CREATE TABLE world_scenes (world_name text, entity_id text, status text, deployment_auth_chain json,
          entity jsonb, deployer text, parcels text[], size bigint, created_at timestamp NOT NULL,
          updated_at timestamp NOT NULL);
        CREATE TABLE blocked (wallet text PRIMARY KEY, created_at timestamp NOT NULL, updated_at timestamp NOT NULL);
    ''')

    # The worlds storage-quota tables, for a schemas/ that predates them (a no-op once it has them).
    QUOTA_BLOCKS = ('CREATE TABLE IF NOT EXISTS worlds.quota_blocks (wallet text PRIMARY KEY, '
                    'created_at timestamp NOT NULL, updated_at timestamp NOT NULL);\n')
    LIMIT_OVERRIDES = ('CREATE TABLE IF NOT EXISTS worlds.world_limit_overrides (world_name text PRIMARY KEY, '
                       'max_parcels integer, max_size_bytes bigint, created_at timestamp NOT NULL DEFAULT now(), '
                       'updated_at timestamp NOT NULL DEFAULT now());\n')

    def catalyst_db(self, name):
        """A fresh database holding schemas/, cloned from a template built once per class."""
        cls = type(self)
        if not getattr(cls, 'template_ready', False):
            self.fresh_db('catalyst_template')
            schema = ''.join(p.read_text() + '\n' for p in sorted((ROOT / 'schemas').glob('*.sql')))
            try:
                self.sql('catalyst_template', schema)
            except migrate.MigrationError as e:
                self.schema_unavailable(f'schemas/ does not apply on this cluster: {str(e)[:200]}')
            cls.template_ready = True
        real, template = self.db_name(name), self.db_name('catalyst_template')
        self.sql('postgres', f'DROP DATABASE IF EXISTS {real};\nCREATE DATABASE {real} TEMPLATE {template};\n')
        return name

    def wcs(self):
        src, tgt = self.fresh_db('wcs_src'), self.catalyst_db('wcs_tgt')
        self.sql(src, self.WCS_SCHEMA)
        env = {'WORLDS_CONTENT_SERVER_DATABASE_URL': self.url(src), 'TARGET_DATABASE_URL': self.url(tgt)}
        patcher = unittest.mock.patch.dict(os.environ, env)
        patcher.start()
        self.addCleanup(patcher.stop)
        return src, tgt

    def test_when_importing_worlds_it_should_copy_their_blobs_and_rewrite_thumbnails(self):
        src, tgt = self.wcs()
        upstream, node = self.tmp / 'wcs-store', self.tmp / 'node-store'
        self.addCleanup(shutil.rmtree, upstream, True)
        self.addCleanup(shutil.rmtree, node, True)

        def put(data, key=None):
            key = key or blobs.hash_bytes_v1(data)
            (upstream / blobs.shard(key)).mkdir(parents=True, exist_ok=True)
            (upstream / blobs.shard(key) / key).write_bytes(data)
            return key

        upload = pattern(CHUNK + 99)
        upload_key = put(upload, hashlib.sha256(upload).hexdigest())
        model, picture = put(b'glb bytes'), put(b'png bytes')
        lost = blobs.hash_bytes_v1(b'never stored upstream')
        lost_thumbnail = hashlib.sha256(b'thumbnail upstream lost').hexdigest()
        bad = f'{model}\nbroken'
        scenes = {}
        for world, content in (('alpha.dcl.eth', {'a.glb': model, 'lost.png': lost, 'bad.png': bad}),
                               ('beta.dcl.eth', {'thumb.png': picture})):
            entity = json.dumps({'type': 'scene', 'pointers': ['0,0'],
                                 'content': [{'file': f, 'hash': h} for f, h in content.items()]}).encode()
            scenes[world] = put(entity)
            self.sql(src, f"INSERT INTO world_scenes VALUES ('{world}', '{scenes[world]}', 'DEPLOYED', '[]', "
                          f"'{entity.decode()}', '0x{'1' * 40}', '{{0,0}}', 10, now(), now());\n")
        self.sql(src, f"INSERT INTO worlds (name, owner, thumbnail_hash, created_at, updated_at) VALUES "
                      f"('alpha.dcl.eth', '0x{'1' * 40}', '{upload_key}', now(), now()), "
                      f"('beta.dcl.eth', '0x{'1' * 40}', '{picture}', now(), now()), "
                      f"('gamma.dcl.eth', '0x{'1' * 40}', '{lost_thumbnail}', now(), now());\n")
        steps = ('run', 'worlds-content-server', '--step', 'world', '--step', 'world_scene',
                 '--storage-root', str(node))

        code, out = self.migrate(*steps, sources_dir=migrate.SOURCES)
        self.assertEqual(code, 1)
        copy = ('blobs', 'worlds-content-server', '--from-dir', str(upstream), '--to', str(node))
        code, out = self.migrate(*copy, '--max-missing-count', '0', sources_dir=migrate.SOURCES)
        self.assertEqual(code, 1, out)
        self.assertIn('2 of 8 new objects absent or unreadable upstream, over --max-missing 1%'
                      ' and --max-missing-count 0', out)
        self.assertEqual(self.count(tgt, 'dcl_migration.blob_missing'), 0)
        code, out = self.migrate(*copy, '--allow-missing', sources_dir=migrate.SOURCES)
        self.assertEqual(code, 0, out)
        self.assertIn('copied 0, already in the store 0, absent or unreadable upstream 2, hash mismatch 0,'
                      ' not a content id 1', out)
        # A re-run neither retries nor counts the keys recorded missing.
        code, out = self.migrate(*copy, '--max-missing-count', '0', sources_dir=migrate.SOURCES)
        self.assertEqual(code, 0, out)
        self.assertIn('8 objects named, 5 already copied, 3 recorded missing; copying 0', out)
        missing = self.sql(tgt, 'SELECT reason FROM dcl_migration.blob_missing WHERE object_key IN '
                                f'({migrate.literal(lost)}, {migrate.literal(lost_thumbnail)}, {migrate.literal(bad)})'
                                ' ORDER BY 1;\n')
        self.assertEqual(missing.splitlines(), ['absent upstream', 'absent upstream', 'not a content id'])
        code, out = self.migrate(*steps, sources_dir=migrate.SOURCES)
        self.assertEqual(code, 0, out)
        self.assertIn('0 rows with missing blobs', out)

        thumbs = self.sql(tgt, 'SELECT name, thumbnail_hash FROM worlds.worlds ORDER BY 1;\n').splitlines()
        self.assertEqual(thumbs, [f'alpha.dcl.eth\t{blobs.hash_bytes_v1(upload)}', f'beta.dcl.eth\t{picture}',
                                  'gamma.dcl.eth\t'])
        aliases = self.sql(tgt, 'SELECT legacy_sha256, blob_cid FROM worlds.thumbnail_aliases;\n').splitlines()
        self.assertEqual(aliases, [f'{upload_key}\t{blobs.hash_bytes_v1(upload)}'])
        self.assertEqual(self.count(tgt, 'worlds.world_scenes'), 2)

        # A verified import pins an existing mirror alias, even over newer local settings.
        self.sql(tgt, "UPDATE worlds.thumbnail_aliases SET mirror_expires_at = now() - interval '1 day';\n"
                      "UPDATE worlds.worlds SET title = 'local edit', settings_version = settings_version + 1, "
                      "updated_at = updated_at + interval '1 day' WHERE name = 'alpha.dcl.eth';\n")
        code, out = self.migrate('run', 'worlds-content-server', '--step', 'world',
                                 '--since', '2000-01-01T00:00:00Z', '--storage-root', str(node),
                                 sources_dir=migrate.SOURCES)
        self.assertEqual(code, 0, out)
        self.assertEqual(self.sql(tgt, 'SELECT legacy_sha256, blob_cid FROM worlds.thumbnail_aliases '
                                       'WHERE mirror_expires_at IS NULL;\n').splitlines(), aliases)
        self.assertEqual(self.sql(tgt, "SELECT title FROM worlds.worlds WHERE name = 'alpha.dcl.eth';\n").strip(),
                         'local edit')

        code, out = self.migrate('blobs', 'worlds-content-server', '--verify', '--to', str(node),
                                 sources_dir=migrate.SOURCES)
        self.assertEqual(code, 1, out)
        self.assertIn(f'alpha.dcl.eth/{scenes["alpha.dcl.eth"]}: 2 missing: ', out)
        self.assertIn(lost, out)
        self.assertNotIn('beta.dcl.eth', out)

        # A GC between `blobs` and `run` deletes copied blobs: the run fails instead of loading.
        blobs.Store(node).path(picture).unlink()
        code, out = self.migrate(*steps, sources_dir=migrate.SOURCES)
        self.assertEqual(code, 1, out)
        self.assertIn(f'beta.dcl.eth/{scenes["beta.dcl.eth"]}: 1 missing: {picture}', out)

    def test_when_a_content_dir_is_named_it_should_copy_run_and_verify_worlds_blobs_in_that_tree(self):
        src, tgt = self.wcs()
        upstream, root, content = self.tmp / 'wcs-direct', self.tmp / 'node-direct', self.tmp / 'shared-content'
        for d in (upstream, root, content):
            self.addCleanup(shutil.rmtree, d, True)
        env = unittest.mock.patch.dict(os.environ)
        env.start()
        self.addCleanup(env.stop)
        os.environ.pop('STORAGE_CONTENT_DIR', None)
        os.environ.pop('STORAGE_ROOT_FOLDER', None)
        keys = []
        for i in range(2):
            keys.append(blobs.hash_bytes_v1(f'direct thumbnail {i}'.encode()))
            put_upstream(upstream, keys[-1], f'direct thumbnail {i}'.encode())
            self.sql(src, f"INSERT INTO worlds (name, owner, thumbnail_hash, created_at, updated_at) VALUES "
                          f"('d{i}.dcl.eth', '0x{'1' * 40}', '{keys[-1]}', now(), now());\n")
        run = ('run', 'worlds-content-server', '--step', 'world')

        # An unmounted content directory stops the run before it loads a row, and nothing creates it.
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            code, out = self.migrate(*run, '--content-dir', str(content), sources_dir=migrate.SOURCES)
        self.assertEqual(code, 1, out)
        self.assertIn('does not exist', err.getvalue())
        self.assertFalse(content.exists())
        self.assertEqual(self.count(tgt, 'worlds.worlds'), 0)

        content.mkdir()
        code, out = self.migrate('blobs', 'worlds-content-server', '--from-dir', str(upstream),
                                 '--content-dir', str(content), sources_dir=migrate.SOURCES)
        self.assertEqual(code, 0, out)
        for i, key in enumerate(keys):
            self.assertEqual((content / blobs.shard(key) / key).read_bytes(), f'direct thumbnail {i}'.encode())
        self.assertFalse((content / 'contents').exists())

        # The node's environment names both: the content directory wins, as it does for the node.
        os.environ.update(STORAGE_ROOT_FOLDER=str(root), STORAGE_CONTENT_DIR=str(content))
        code, out = self.migrate(*run, sources_dir=migrate.SOURCES)
        self.assertEqual(code, 0, out)
        self.assertIn(f'2 blobs checked in {content}, 0 rows with missing blobs', out)
        self.assertEqual(self.count(tgt, 'worlds.worlds'), 2)
        code, out = self.migrate('blobs', 'worlds-content-server', '--verify', sources_dir=migrate.SOURCES)
        self.assertEqual(code, 0, out)
        with contextlib.redirect_stderr(err := io.StringIO()):
            code, out = self.migrate('blobs', 'worlds-content-server', '--verify', '--to', str(root),
                                     sources_dir=migrate.SOURCES)
        self.assertEqual(code, 1)
        self.assertIn('STORAGE_CONTENT_DIR names the node\'s content tree', err.getvalue())

        # The legacy root is another tree: its check finds none of the blobs.
        os.environ.pop('STORAGE_CONTENT_DIR')
        code, out = self.migrate('blobs', 'worlds-content-server', '--verify', sources_dir=migrate.SOURCES)
        self.assertEqual(code, 1, out)
        self.assertIn(f'checked in {root / "contents"}', out)
        code, out = self.migrate('blobs', 'worlds-content-server', '--verify', '--content-dir', str(content),
                                 sources_dir=migrate.SOURCES)
        self.assertEqual(code, 0, out)

    def test_when_the_blob_source_is_wrong_it_should_fail_and_record_nothing(self):
        src, tgt = self.wcs()
        empty, node = self.tmp / 'wcs-wrong', self.tmp / 'node-wrong'
        empty.mkdir()
        self.addCleanup(shutil.rmtree, empty, True)
        self.addCleanup(shutil.rmtree, node, True)
        thumbs = [blobs.hash_bytes_v1(str(i).encode()) for i in range(3)]
        self.sql(src, 'INSERT INTO worlds (name, owner, thumbnail_hash, created_at, updated_at) VALUES '
                      + ', '.join(f"('w{i}.dcl.eth', '0x{'1' * 40}', '{t}', now(), now())" for i, t in enumerate(thumbs))
                      + ';\n')
        copy = ('blobs', 'worlds-content-server', '--from-dir', str(empty), '--to', str(node))
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            code, out = self.migrate(*copy, sources_dir=migrate.SOURCES)
        self.assertEqual(code, 1, out)
        self.assertIn('none of 3 sampled objects reads', err.getvalue())
        self.assertEqual(self.count(tgt, 'dcl_migration.blob_missing'), 0)
        with contextlib.redirect_stderr(io.StringIO()):
            code, out = self.migrate(*copy, '--allow-missing', sources_dir=migrate.SOURCES)
        self.assertEqual(code, 1, out)
        self.assertEqual(self.count(tgt, 'dcl_migration.blob_missing'), 0)
        code, out = self.migrate(*copy, '--skip-probe', sources_dir=migrate.SOURCES)
        self.assertEqual(code, 0, out)
        self.assertEqual(self.count(tgt, 'dcl_migration.blob_missing'), 3)

    def test_when_rerunning_blobs_it_should_count_only_new_keys_and_still_probe_the_source(self):
        src, tgt = self.wcs()
        upstream, empty, node = self.tmp / 'wcs-rerun', self.tmp / 'wcs-rerun-wrong', self.tmp / 'node-rerun'
        empty.mkdir()
        for d in (upstream, empty, node):
            self.addCleanup(shutil.rmtree, d, True)

        def world(i, stored):
            key = blobs.hash_bytes_v1(f'thumbnail {i}'.encode())
            if stored:
                put_upstream(upstream, key, f'thumbnail {i}'.encode())
            self.sql(src, f"INSERT INTO worlds (name, owner, thumbnail_hash, created_at, updated_at) VALUES "
                          f"('w{i}.dcl.eth', '0x{'1' * 40}', '{key}', now(), now());\n")
            return key

        def copy(*extra, source=upstream):
            err = io.StringIO()
            with contextlib.redirect_stderr(err):
                code, out = self.migrate('blobs', 'worlds-content-server', '--from-dir', str(source),
                                         '--to', str(node), *extra, sources_dir=migrate.SOURCES)
            return code, out + err.getvalue()

        def missing():
            return set(self.sql(tgt, 'SELECT object_key FROM dcl_migration.blob_missing;\n').split())

        for i in range(3):
            world(i, stored=True)
        lost = world(3, stored=False)
        code, out = copy()
        self.assertEqual(code, 0, out)
        self.assertEqual(missing(), {lost})

        code, out = copy('--max-missing-count', '0')
        self.assertEqual(code, 0, out)
        self.assertIn('copying 0', out)

        # One new key, absent upstream: the probe reads keys copied before.
        lost_again = world(4, stored=False)
        code, out = copy()
        self.assertEqual(code, 0, out)
        self.assertEqual(missing(), {lost, lost_again})

        later = world(5, stored=False)
        for extra in ((), ('--allow-missing',), ('--retry-missing',)):
            code, out = copy(*extra, source=empty)
            self.assertEqual(code, 1, (extra, out))
            self.assertIn('none of 4 sampled objects reads', out)
        self.assertEqual(missing(), {lost, lost_again})

        put_upstream(upstream, lost, b'thumbnail 3')
        code, out = copy('--retry-missing')
        self.assertEqual(code, 0, out)
        self.assertIn('2 recorded missing (retrying); copying 3', out)
        self.assertEqual(missing(), {lost_again, later})
        self.assertTrue(blobs.Store(node).has(lost))

    def test_when_a_places_world_image_names_a_copied_thumbnail_it_should_name_its_cid(self):
        tgt = self.catalyst_db('places_images')
        step = next(s for s in migrate.load_source(migrate.SOURCES / 'places').steps if s.name == 'place')
        data = b'uploaded thumbnail'
        key, cid = hashlib.sha256(data).hexdigest(), blobs.hash_bytes_v1(data)
        unknown = hashlib.sha256(b'not copied').hexdigest()
        base = 'https://worlds.example.org/contents/'
        defs = ', '.join(f'{migrate.ident(c)} {t}' for c, t in step.columns)
        rows = []
        for name, image in (('copied.dcl.eth', base + key), ('pending.dcl.eth', base + unknown),
                            ('scene.dcl.eth', base + 'bafkreiexample')):
            raw = json.dumps({'id': name, 'world_name': name, 'image': image, 'world': True, 'source': 'places'})
            rows.append(f"('{name}', '0,0', 't', '', NULL, NULL, '{{}}', now(), false, false, '{name}', "
                        f"'{raw}'::jsonb, false, NULL, NULL)")
        self.sql(tgt, migrate.CHECKPOINT_DDL
                 + f"INSERT INTO dcl_migration.blob_inventory VALUES ('worlds-content-server', '{key}', '{cid}', 1);\n"
                 + 'BEGIN;\n' + '\n'.join(migrate.step_vars(step, False))
                 + f'\nCREATE TEMP TABLE stage ({defs});\nINSERT INTO stage VALUES {", ".join(rows)};\n'
                 + f'\\i {step.load}\nCOMMIT;\n')
        images = self.sql(tgt, "SELECT id, raw->>'image' FROM explore.place ORDER BY 1;\n").splitlines()
        self.assertEqual(images, [f'copied.dcl.eth\t{base}{cid}', f'pending.dcl.eth\t{base}{unknown}',
                                  f'scene.dcl.eth\t{base}bafkreiexample'])

    def test_preserved_places_world_names_match_mixed_case_upstream_rows(self):
        db = self.fresh_db('places_world_preservation')
        extracts = self.tmp / 'places-world-preservation.sql'
        extracts.write_text("""
            SELECT id, '0,0' AS base_position, 'Title' AS title, '' AS description,
                   NULL::text AS creator_address, NULL::text AS content_rating,
                   '{}'::text[] AS categories, current_timestamp AS deployed_at,
                   false AS disabled, false AS highlighted, world_name, '{}'::jsonb AS raw,
                   false AS mod_disabled, NULL::text AS mod_rating, NULL::jsonb AS ranking_overlay
            FROM (VALUES ('scope.eth', ' Scope.ETH '), ('other.eth', 'Other.eth'),
                         ('genesis-spot', NULL)) AS source(id, world_name)
        """)
        step = next(step for step in migrate.load_source(migrate.SOURCES / 'places').steps
                    if step.name == 'place')
        step = dataclasses.replace(step, extract=extracts, preserve_worlds=('scope.eth',))
        copied = self.sql(db, migrate.extract_sql(step, None, None, flagged=False))
        self.assertEqual([line.split('\t', 1)[0] for line in copied.splitlines()],
                         ['genesis-spot', 'other.eth'])

    def test_when_an_operator_set_a_highlight_image_a_places_reimport_should_keep_it(self):
        tgt = self.catalyst_db('places_highlight_image')
        step = next(s for s in migrate.load_source(migrate.SOURCES / 'places').steps if s.name == 'place')
        defs = ', '.join(f'{migrate.ident(c)} {t}' for c, t in step.columns)
        operated, imported = '11111111-1111-4111-8111-111111111111', '22222222-2222-4222-8222-222222222222'
        rows = []
        for pid in (operated, imported):
            raw = json.dumps({'id': pid, 'highlighted_image': '/images/places/upstream.jpg', 'ranking': 5,
                              'source': 'places', 'local': True})
            rows.append(f"('{pid}', '1,1', 't', '', NULL, 'E', '{{}}', now(), false, true, NULL, "
                        f"'{raw}'::jsonb, false, NULL, '{{\"ranking\": 5}}'::jsonb)")
        self.sql(tgt, "INSERT INTO explore.place_ranking (place_id, overlay, set_by) VALUES "
                      f"('{operated}', '{{\"ranking\": 5, \"highlighted_image\": \"https://img.example.org/op.jpg\"}}', "
                      "'0xoperator');\n")
        self.sql(tgt, migrate.CHECKPOINT_DDL + 'BEGIN;\n' + '\n'.join(migrate.step_vars(step, False))
                 + f'\nCREATE TEMP TABLE stage ({defs});\nINSERT INTO stage VALUES {", ".join(rows)};\n'
                 + f'\\i {step.load}\nCOMMIT;\n')
        images = self.sql(tgt, "SELECT p.id, p.raw->>'highlighted_image', r.set_by FROM explore.place p "
                               "JOIN explore.place_ranking r ON r.place_id = p.id ORDER BY 1;\n").splitlines()
        self.assertEqual(images, [f'{operated}\thttps://img.example.org/op.jpg\t0xoperator',
                                  f'{imported}\t/images/places/upstream.jpg\tmigration:places'])

    def test_when_the_bookkeeping_ddl_is_replayed_in_a_transaction_it_should_hold_no_blocking_table_lock(self):
        db = self.fresh_db('bookkeeping_ddl_locks')
        self.sql(db, migrate.CHECKPOINT_DDL)
        held = self.sql(db, 'BEGIN;\n' + migrate.CHECKPOINT_DDL
                        + "SELECT count(*) FROM pg_locks l JOIN pg_class c ON c.oid = l.relation "
                          "JOIN pg_namespace n ON n.oid = c.relnamespace WHERE l.pid = pg_backend_pid() "
                          "AND n.nspname = 'dcl_migration' AND l.mode IN ('ShareLock', 'AccessExclusiveLock');\n"
                          "ROLLBACK;\n")
        self.assertEqual(held.splitlines()[-2], '0')

    def test_when_unbanning_quota_blocks_it_should_delete_only_the_former_steps_rows(self):
        src, tgt = self.wcs()
        imported, node_ban, other = f'0x{"a" * 40}', f'0x{"b" * 40}', f'0x{"c" * 40}'
        self.sql(src, f"INSERT INTO blocked VALUES ('{imported}', '2026-01-01 00:00:00.123456', '2026-01-02'), "
                      f"('{node_ban}', '2026-01-01', '2026-01-01');\n")
        migrate.ensure_checkpoint_table(self.url(tgt))
        self.sql(tgt, f"INSERT INTO worlds.blocked_wallets VALUES ('{imported}', '2026-01-01 00:00:00.123456', "
                      f"'2026-01-02'), ('{node_ban}', '2026-05-05', '2026-05-05'), ('{other}', now(), now());\n")
        code, out = self.migrate('worlds-unban-quota-blocks', sources_dir=migrate.SOURCES)
        self.assertIn('nothing to do', out)
        self.sql(tgt, "INSERT INTO dcl_migration.checkpoint (source, step, walk_started_at) "
                      "VALUES ('worlds-content-server', 'blocked_wallet', now());\n")
        code, out = self.migrate('worlds-unban-quota-blocks', '--dry-run', sources_dir=migrate.SOURCES)
        self.assertEqual(code, 0, out)
        self.assertIn('deleted 1 quota blocks loaded as bans (rolled back)', out)
        self.assertEqual(self.count(tgt, 'worlds.blocked_wallets'), 3)
        code, out = self.migrate('worlds-unban-quota-blocks', sources_dir=migrate.SOURCES)
        self.assertEqual(code, 0, out)
        self.assertIn('kept 1 rows', out)
        self.assertEqual(self.sql(tgt, 'SELECT wallet FROM worlds.blocked_wallets ORDER BY 1;\n').split(),
                         [node_ban, other])
        self.assertEqual(self.count(tgt, 'dcl_migration.checkpoint'), 0)

    def test_when_a_wallet_was_banned_again_on_the_node_it_should_keep_the_ban(self):
        src, tgt = self.wcs()
        imported, rebanned = f'0x{"a" * 40}', f'0x{"d" * 40}'
        self.sql(src, f"INSERT INTO blocked VALUES ('{imported}', '2026-01-01', '2026-01-02'), "
                      f"('{rebanned}', '2026-01-01', '2026-01-02');\n")
        migrate.ensure_checkpoint_table(self.url(tgt))
        # The admin ban upsert keeps created_at and bumps updated_at.
        self.sql(tgt, f"INSERT INTO worlds.blocked_wallets VALUES ('{imported}', '2026-01-01', '2026-01-02'), "
                      f"('{rebanned}', '2026-01-01', '2026-06-01');\n"
                      "INSERT INTO dcl_migration.checkpoint (source, step, walk_started_at) "
                      "VALUES ('worlds-content-server', 'blocked_wallet', '2026-03-01T00:00:00Z');\n")
        code, out = self.migrate('worlds-unban-quota-blocks', sources_dir=migrate.SOURCES)
        self.assertEqual(code, 0, out)
        self.assertIn('deleted 1 quota blocks', out)
        self.assertIn(f'kept 1 rows written on the node after the former step ran (a ban made there): {rebanned}',
                      out)
        self.assertEqual(self.sql(tgt, 'SELECT wallet FROM worlds.blocked_wallets;\n').split(), [rebanned])

    def test_when_importing_quota_blocks_it_should_not_ban_the_wallet(self):
        src, tgt = self.wcs()
        self.sql(src, f"INSERT INTO blocked VALUES ('0x{'AB' * 20}', now(), now());\n")
        self.sql(tgt, self.QUOTA_BLOCKS + 'ALTER TABLE worlds.quota_blocks RENAME TO quota_blocks_aside;\n')
        code, out = self.migrate('run', 'worlds-content-server', '--step', 'quota_block', sources_dir=migrate.SOURCES)
        self.assertEqual(code, 1, out)
        self.sql(tgt, 'ALTER TABLE worlds.quota_blocks_aside RENAME TO quota_blocks;\n')
        code, out = self.migrate('run', 'worlds-content-server', '--step', 'quota_block', '--restart',
                                 sources_dir=migrate.SOURCES)
        self.assertEqual(code, 0, out)
        self.assertEqual(self.sql(tgt, 'SELECT wallet FROM worlds.quota_blocks;\n').strip(), f'0x{"ab" * 20}')
        self.assertEqual(self.count(tgt, 'worlds.blocked_wallets'), 0)

    def test_when_the_node_already_holds_a_quota_block_it_should_keep_its_start(self):
        src, tgt = self.wcs()
        node_first, upstream_first = f'0x{"a" * 40}', f'0x{"b" * 40}'
        self.sql(src, f"INSERT INTO blocked VALUES ('{node_first}', '2026-05-01', '2026-05-01'), "
                      f"('{upstream_first}', '2026-01-01', '2026-01-01');\n")
        self.sql(tgt, self.QUOTA_BLOCKS
                      + f"INSERT INTO worlds.quota_blocks VALUES ('{node_first}', '2026-03-01', '2026-06-01'), "
                      f"('{upstream_first}', '2026-03-01', '2026-03-01');\n")
        code, out = self.migrate('run', 'worlds-content-server', '--step', 'quota_block', sources_dir=migrate.SOURCES)
        self.assertEqual(code, 0, out)
        rows = self.sql(tgt, 'SELECT wallet, created_at, updated_at FROM worlds.quota_blocks ORDER BY 1;\n')
        self.assertEqual(rows.splitlines(), [f'{node_first}\t2026-03-01 00:00:00\t2026-06-01 00:00:00',
                                             f'{upstream_first}\t2026-01-01 00:00:00\t2026-03-01 00:00:00'])

    def test_when_seeding_limits_it_should_upsert_the_whitelist(self):
        _, tgt = self.wcs()
        self.sql(tgt, self.LIMIT_OVERRIDES)
        whitelist = self.tmp / 'whitelist.json'
        whitelist.write_text(json.dumps({'big.dcl.eth': {'max_parcels': 50, 'max_size_in_mb': 200}}))
        code, out = self.migrate('worlds-limits', str(whitelist), '--dry-run', sources_dir=migrate.SOURCES)
        self.assertEqual(code, 0, out)
        self.assertEqual(self.count(tgt, 'worlds.world_limit_overrides'), 0)
        code, out = self.migrate('worlds-limits', str(whitelist), sources_dir=migrate.SOURCES)
        self.assertEqual(code, 0, out)
        rows = self.sql(tgt, 'SELECT world_name, max_parcels, max_size_bytes FROM worlds.world_limit_overrides;\n')
        self.assertEqual(rows.strip(), f'big.dcl.eth\t50\t{200 * 1024 * 1024}')

    def test_when_seeding_limits_again_it_should_keep_overrides_set_on_the_node(self):
        _, tgt = self.wcs()
        self.sql(tgt, self.LIMIT_OVERRIDES
                      + "INSERT INTO worlds.world_limit_overrides VALUES ('node.dcl.eth', 7, 7, now(), now());\n")
        whitelist = self.tmp / 'whitelist-again.json'
        entries = {'seeded.dcl.eth': {'max_parcels': 50, 'max_size_in_mb': 1},
                   'edited.dcl.eth': {'max_parcels': 50, 'max_size_in_mb': 1},
                   'node.dcl.eth': {'max_parcels': 50, 'max_size_in_mb': 1}}
        whitelist.write_text(json.dumps(entries))
        code, out = self.migrate('worlds-limits', str(whitelist), sources_dir=migrate.SOURCES)
        self.assertEqual(code, 0, out)
        self.assertIn('2 rows written', out)
        self.assertIn('kept 1 rows set on the node that differ from the whitelist: node.dcl.eth', out)
        self.sql(tgt, "UPDATE worlds.world_limit_overrides SET max_parcels = 9 WHERE world_name = 'edited.dcl.eth';\n")
        whitelist.write_text(json.dumps({n: {**e, 'max_parcels': 60} for n, e in entries.items()}))
        code, out = self.migrate('worlds-limits', str(whitelist), sources_dir=migrate.SOURCES)
        self.assertEqual(code, 0, out)
        self.assertIn('1 rows written', out)
        rows = self.sql(tgt, 'SELECT world_name, max_parcels FROM worlds.world_limit_overrides ORDER BY 1;\n')
        self.assertEqual(rows.splitlines(), ['edited.dcl.eth\t9', 'node.dcl.eth\t7', 'seeded.dcl.eth\t60'])


    # ── notifications-workers: broadcast audience, deletions ──

    NW_SCHEMA = textwrap.dedent("""
        CREATE TABLE notifications (id uuid PRIMARY KEY, event_key varchar NOT NULL, type varchar NOT NULL,
          address varchar, metadata jsonb NOT NULL, "timestamp" bigint NOT NULL, read_at bigint,
          created_at bigint NOT NULL, updated_at bigint NOT NULL);
        CREATE TABLE broadcast_read (notification_id uuid NOT NULL REFERENCES notifications, address varchar NOT NULL,
          read_at bigint NOT NULL, PRIMARY KEY (notification_id, address));
        CREATE TABLE subscriptions (address varchar PRIMARY KEY, email varchar, details jsonb NOT NULL,
          created_at bigint NOT NULL, updated_at bigint NOT NULL);
        CREATE TABLE unconfirmed_emails (address varchar PRIMARY KEY, email varchar NOT NULL, code varchar NOT NULL,
          created_at bigint NOT NULL, updated_at bigint NOT NULL);
        CREATE TABLE notification_opt_outs (address varchar NOT NULL, scope varchar NOT NULL, scope_id varchar NOT NULL,
          created_at bigint NOT NULL, updated_at bigint NOT NULL, PRIMARY KEY (address, scope, scope_id));
    """)
    BROADCAST = '00000000-0000-4000-8000-0000000000b1'
    COMMUNITY = '00000000-0000-4000-8000-0000000000c1'

    @staticmethod
    def wallet(digit):
        return f'0x{digit * 40}'

    def notifications_dbs(self):
        src, tgt = self.fresh_db('nw_src'), self.catalyst_db('nw_tgt')
        self.sql(src, self.NW_SCHEMA)
        w = self.wallet
        t = 1767225600000  # 2026-01-01
        self.sql(src, textwrap.dedent(f"""
            INSERT INTO subscriptions VALUES ('{w("a")}', NULL, '{{}}', {t}, {t});
            INSERT INTO notifications VALUES
              ('00000000-0000-4000-8000-0000000000a1', 'k1', 'item_sold', '{w("b")}', '{{}}', {t}, NULL, {t}, {t}),
              ('{self.BROADCAST}', 'news', 'announcement', NULL, '{{"title": "hi"}}', {t}, NULL, {t}, {t});
            INSERT INTO broadcast_read VALUES ('{self.BROADCAST}', '{w("1")}', {t + 1000});
            INSERT INTO notification_opt_outs VALUES
              ('{w("c")}', 'community', '{self.COMMUNITY}', {t}, {t}),
              ('{w("d")}', 'community', '{self.COMMUNITY}', {t}, {t});
            INSERT INTO unconfirmed_emails VALUES
              ('{w("e")}', 'e@example.com', '{"e" * 32}', {t}, {t}),
              ('{w("f")}', 'f@example.com', '{"f" * 32}', {t}, {t});
        """))
        # A wallet only the node has seen: it polled the node's bell.
        self.sql(tgt, f"INSERT INTO social.notification_reader_seen VALUES ('{w('2')}', now());\n")
        env = {'NOTIFICATIONS_DATABASE_URL': self.url(src), 'TARGET_DATABASE_URL': self.url(tgt)}
        patcher = unittest.mock.patch.dict(os.environ, env)
        patcher.start()
        self.addCleanup(patcher.stop)
        return src, tgt

    def test_when_importing_a_broadcast_it_should_remain_global_and_keep_reads(self):
        _, tgt = self.notifications_dbs()
        code, out = self.migrate('run', 'notifications-workers', sources_dir=migrate.SOURCES)
        self.assertEqual(code, 0, out)
        self.assertEqual(self.count(tgt, 'social.broadcast_notifications'), 1)
        self.assertEqual(self.count(tgt, 'social.notifications'), 1)
        self.assertEqual(self.sql(tgt, 'SELECT address FROM social.broadcast_reads;').strip(), self.wallet('1'))
        # An unseen wallet gets the same global entry without any stored audience row.
        self.assertEqual(self.sql(tgt, "SELECT count(*) FROM social.broadcast_notifications b "
                                 "LEFT JOIN social.broadcast_reads r ON r.broadcast_id = b.id "
                                 f"AND r.address = '{self.wallet('9')}' WHERE r.broadcast_id IS NULL;").strip(), '1')
        code, out = self.migrate('run', 'notifications-workers', '--step', 'broadcast', '--restart',
                                 sources_dir=migrate.SOURCES)
        self.assertEqual(code, 0, out)
        self.assertEqual(self.count(tgt, 'social.broadcast_notifications'), 1)
        self.assertEqual(self.count(tgt, 'social.broadcast_reads'), 1)

    def test_when_upstream_drops_an_opt_out_or_pending_email_it_should_delete_only_the_imported_row(self):
        src, tgt = self.notifications_dbs()
        w = self.wallet
        self.assertEqual(self.migrate('run', 'notifications-workers', sources_dir=migrate.SOURCES)[0], 0)
        # The node's own opt-out, and a code the node issued for f after the import.
        self.sql(tgt, f"INSERT INTO social.subscription_opt_outs VALUES ('{w('9')}', 'community', "
                      f"'{self.COMMUNITY}', now());\n"
                      f"UPDATE social.unconfirmed_emails SET code = '{'9' * 32}' WHERE address = '{w('f')}';\n")
        self.sql(src, f"DELETE FROM notification_opt_outs WHERE address = '{w('d')}';\n"
                      f"DELETE FROM unconfirmed_emails;\n"
                      f"INSERT INTO unconfirmed_emails VALUES ('{w('3')}', 'g@example.com', '{'3' * 32}', "
                      f"1767225600000, (extract(epoch from now()) * 1000)::bigint);\n")
        code, out = self.migrate('run', 'notifications-workers', '--since', 'last', sources_dir=migrate.SOURCES)
        self.assertEqual(code, 0, out)
        self.assertEqual(self.sql(tgt, 'SELECT address FROM social.subscription_opt_outs ORDER BY 1;\n').split(),
                         [w('9'), w('c')])
        self.assertEqual(self.sql(tgt, 'SELECT address FROM social.unconfirmed_emails ORDER BY 1;\n').split(),
                         [w('3'), w('f')])
        self.assertEqual(self.sql(tgt, 'SELECT address FROM dcl_migration.unconfirmed_email_loaded;\n').split(),
                         [w('3')])

    def test_when_upstream_lists_no_opt_outs_it_should_refuse_to_delete_the_imported_ones(self):
        src, tgt = self.notifications_dbs()
        self.assertEqual(self.migrate('run', 'notifications-workers', sources_dir=migrate.SOURCES)[0], 0)
        self.sql(src, 'DELETE FROM notification_opt_outs;\n')
        code, out = self.migrate('run', 'notifications-workers', '--step', 'opt_out_reconcile',
                                 sources_dir=migrate.SOURCES)
        self.assertEqual(code, 1, out)
        self.assertEqual(self.count(tgt, 'social.subscription_opt_outs'), 2)


    # ── world-storage-service: Genesis scopes, deletions ──

    WSS_SCHEMA = textwrap.dedent("""
        CREATE TABLE world_storage (world_name text NOT NULL, place_id uuid NOT NULL, key text NOT NULL,
          value jsonb NOT NULL, value_size integer, created_at timestamp NOT NULL, updated_at timestamp NOT NULL,
          PRIMARY KEY (world_name, place_id, key));
        CREATE TABLE player_storage (world_name text NOT NULL, place_id uuid NOT NULL, player_address text NOT NULL,
          key text NOT NULL, value jsonb NOT NULL, value_size integer, created_at timestamp NOT NULL,
          updated_at timestamp NOT NULL, PRIMARY KEY (world_name, place_id, player_address, key));
        CREATE TABLE env_variables (world_name text NOT NULL, place_id uuid NOT NULL, key text NOT NULL,
          value_enc bytea NOT NULL, value_size integer, created_at timestamp NOT NULL, updated_at timestamp NOT NULL,
          PRIMARY KEY (world_name, place_id, key));
    """)
    # Genesis places: base outside its footprint, base in it (non-canonical), stale positions, disabled.
    OUTSIDE = '00000000-0000-4000-8000-00000000000a'
    INSIDE = '00000000-0000-4000-8000-00000000000b'
    STALE = '00000000-0000-4000-8000-00000000000c'
    DISABLED = '00000000-0000-4000-8000-00000000000d'
    WORLD_PLACE = '00000000-0000-4000-8000-00000000000e'

    def wss_dbs(self):
        src, tgt = self.fresh_db('wss_src'), self.catalyst_db('wss_tgt')
        self.sql(src, self.WSS_SCHEMA)
        t = "timestamp '2026-01-01'"
        rows = [('main', self.OUTSIDE, 'a'), ('main', self.OUTSIDE, 'gone'), ('main', self.INSIDE, 'b'),
                ('main', self.STALE, 'c'), ('main', self.DISABLED, 'd'), ('w.dcl.eth', self.WORLD_PLACE, 'e'),
                ('w.dcl.eth', self.WORLD_PLACE, 'edited')]
        values = ', '.join(f"('{w}', '{p}', '{k}', '\"{k}\"', 3, {t}, {t})" for w, p, k in rows)
        self.sql(src, f"INSERT INTO world_storage VALUES {values};\n"
                      f"INSERT INTO player_storage VALUES ('main', '{self.OUTSIDE}', '0x{'A' * 40}', 'p', '1', 1, {t}, {t}),"
                      f" ('main', '{self.OUTSIDE}', '0x{'b' * 40}', 'p', '1', 1, {t}, {t});\n"
                      f"INSERT INTO env_variables VALUES ('main', '{self.INSIDE}', 'K', '\\x01', 1, {t}, {t}),"
                      f" ('main', '{self.INSIDE}', 'GONE', '\\x01', 1, {t}, {t});\n")
        place = ("INSERT INTO explore.place (id, base_position, disabled, raw) VALUES "
                 "('{0}', '5,5', false, '{{\"positions\": [\"1,2\", \"0,7\", \"0,3\"]}}'),"
                 "('{1}', ' 01 , 2', false, '{{\"positions\": [\"0,0\", \"1,2\"]}}'),"
                 "('{2}', '30,30', false, '{{\"positions\": [\"20,20\", \"21,20\"]}}'),"
                 "('{3}', '9,9', true, '{{\"positions\": [\"9,9\"]}}');\n")
        # The stale place's active scene moved west; it declares the same (outside) base.
        content = ("INSERT INTO content.deployments (deployer_address, version, entity_type, entity_id, entity_metadata,"
                   " entity_timestamp, entity_pointers, local_timestamp, auth_chain) VALUES ('0x0', 'v3', 'scene', 'bafy1',"
                   " '{\"v\": {\"scene\": {\"base\": \"30,30\"}}}', now(), ARRAY['19,20', '20,20'], now(), '[]');\n"
                   "INSERT INTO content.active_pointers (pointer, entity_id) VALUES ('19,20', 'bafy1'), ('20,20', 'bafy1');\n")
        self.sql(tgt, place.format(self.OUTSIDE, self.INSIDE, self.STALE, self.DISABLED) + content)
        env = {'WORLD_STORAGE_DATABASE_URL': self.url(src), 'TARGET_DATABASE_URL': self.url(tgt)}
        patcher = unittest.mock.patch.dict(os.environ, env)
        patcher.start()
        self.addCleanup(patcher.stop)
        return src, tgt

    def world_rows(self, tgt):
        return self.sql(tgt, "SELECT realm, scene_namespace, key FROM worlds.world_storage ORDER BY 1, 2, 3;\n").splitlines()

    def test_when_importing_genesis_storage_it_should_scope_it_by_the_effective_base(self):
        _, tgt = self.wss_dbs()
        code, out = self.migrate('run', 'world-storage-service', sources_dir=migrate.SOURCES)
        self.assertEqual(code, 0, out)
        self.assertEqual(self.world_rows(tgt), [
            'main\t0,3\ta', 'main\t0,3\tgone', 'main\t1,2\tb', 'main\t19,20\tc',
            f'main\tlegacy:{self.DISABLED}\td',
            f'w.dcl.eth\t{self.WORLD_PLACE}\te', f'w.dcl.eth\t{self.WORLD_PLACE}\tedited'])
        self.assertEqual(self.sql(tgt, 'SELECT scene_namespace, player_address FROM worlds.player_storage ORDER BY 2;\n')
                         .splitlines(), [f'0,3\t0x{"a" * 40}', f'0,3\t0x{"b" * 40}'])
        self.assertEqual(self.sql(tgt, 'SELECT scene_namespace, key FROM worlds.env_variables ORDER BY 2;\n')
                         .splitlines(), ['1,2\tGONE', '1,2\tK'])

    def test_when_upstream_deletes_storage_it_should_delete_only_unchanged_imported_rows(self):
        src, tgt = self.wss_dbs()
        self.assertEqual(self.migrate('run', 'world-storage-service', sources_dir=migrate.SOURCES)[0], 0)
        # The node's own key, and a node write to an imported one.
        self.sql(tgt, "INSERT INTO worlds.world_storage (realm, scene_namespace, key, value, value_size) "
                      "VALUES ('main', '0,3', 'native', '1', 1);\n"
                      f"UPDATE worlds.world_storage SET value = '\"node\"', updated_at = timezone('UTC', now()) "
                      f"WHERE key = 'edited';\n")
        self.sql(src, "DELETE FROM world_storage WHERE key IN ('gone', 'edited', 'd');\n"
                      f"DELETE FROM player_storage WHERE player_address = '0x{'A' * 40}';\n"
                      "DELETE FROM env_variables WHERE key = 'GONE';\n")
        code, out = self.migrate('run', 'world-storage-service', '--since', 'last', sources_dir=migrate.SOURCES)
        self.assertEqual(code, 0, out)
        self.assertEqual(self.world_rows(tgt), [
            'main\t0,3\ta', 'main\t0,3\tnative', 'main\t1,2\tb', 'main\t19,20\tc',
            f'w.dcl.eth\t{self.WORLD_PLACE}\te', f'w.dcl.eth\t{self.WORLD_PLACE}\tedited'])
        self.assertEqual(self.sql(tgt, 'SELECT player_address FROM worlds.player_storage;\n').split(), [f'0x{"b" * 40}'])
        self.assertEqual(self.sql(tgt, 'SELECT key FROM worlds.env_variables;\n').split(), ['K'])
        self.assertEqual(self.count(tgt, 'dcl_migration.wss_world_storage_loaded'), 4)

    def test_when_one_of_two_collapsed_keys_is_deleted_upstream_it_should_keep_the_row(self):
        src, tgt = self.wss_dbs()
        # A second place on the same effective base: both upstream keys land on main/0,3/a.
        other = '00000000-0000-4000-8000-0000000000aa'
        self.sql(tgt, f"INSERT INTO explore.place (id, base_position, raw) VALUES ('{other}', '0,3', "
                      "'{\"positions\": [\"0,3\"]}');\n")
        self.sql(src, f"INSERT INTO world_storage VALUES ('main', '{other}', 'a', '\"old\"', 5, "
                      "timestamp '2025-01-01', timestamp '2025-01-01');\n")
        self.assertEqual(self.migrate('run', 'world-storage-service', sources_dir=migrate.SOURCES)[0], 0)
        self.sql(src, f"DELETE FROM world_storage WHERE place_id = '{self.OUTSIDE}' AND key = 'a';\n")
        self.assertEqual(self.migrate('run', 'world-storage-service', '--since', 'last',
                                      sources_dir=migrate.SOURCES)[0], 0)
        self.assertIn('main\t0,3\ta', self.world_rows(tgt))

    def test_when_upstream_lists_no_storage_it_should_refuse_to_delete_the_imported_rows(self):
        src, tgt = self.wss_dbs()
        self.assertEqual(self.migrate('run', 'world-storage-service', sources_dir=migrate.SOURCES)[0], 0)
        self.sql(src, 'DELETE FROM world_storage;\n')
        code, out = self.migrate('run', 'world-storage-service', '--step', 'world_storage_reconcile',
                                 sources_dir=migrate.SOURCES)
        self.assertEqual(code, 1, out)
        self.assertEqual(self.count(tgt, 'worlds.world_storage'), 7)


    # ── badges: catalog, presence configuration, progress ──

    BADGES_SCHEMA = textwrap.dedent("""
        CREATE TABLE badge_definitions (id text PRIMARY KEY, name text NOT NULL, category text NOT NULL,
          description text NOT NULL, has_3d boolean NOT NULL, published_at timestamptz, archived_at timestamptz,
          created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
          updated_at timestamptz NOT NULL DEFAULT clock_timestamp());
        CREATE TABLE badge_tiers (badge_id text NOT NULL REFERENCES badge_definitions ON DELETE CASCADE,
          tier_id text NOT NULL, position integer NOT NULL, name text NOT NULL, description text NOT NULL,
          steps integer NOT NULL, asset_slot text NOT NULL, PRIMARY KEY (badge_id, tier_id));
        CREATE TABLE presence_badges (badge_id text PRIMARY KEY REFERENCES badge_definitions,
          location_kind varchar(16) NOT NULL, parcel varchar(32), world_name varchar(255),
          window_start timestamptz NOT NULL, window_end timestamptz NOT NULL, mode varchar(16) NOT NULL,
          required_seconds integer NOT NULL DEFAULT 0, created_at timestamptz NOT NULL DEFAULT now());
        CREATE TABLE user_progress (user_address varchar(255) NOT NULL, badge_id varchar(255) NOT NULL,
          progress jsonb NOT NULL, achieved_tiers jsonb, completed_at bigint, updated_at bigint NOT NULL,
          PRIMARY KEY (user_address, badge_id));
    """)

    T0 = 1767225600000  # 2026-01-01T00:00:00Z

    @staticmethod
    def tiered(badge, slots):
        prefix = badge.replace('_', '-')
        return ', '.join(f"('{badge}', '{prefix}-{slot}', {i + 1}, '{slot.title()}', '{slot}', {steps}, '{slot}')"
                         for i, (slot, steps) in enumerate(slots))

    def badges_dbs(self):
        src, tgt = self.fresh_db('badges_src'), self.catalyst_db('badges_tgt')
        self.sql(src, self.BADGES_SCHEMA)
        t = self.T0
        self.sql(src, textwrap.dedent(f"""
            INSERT INTO badge_definitions (id, name, category, description, has_3d, published_at, archived_at,
                                           created_at) VALUES
              ('dclcitizen', 'Decentraland Citizen', 'Explorer', 'Landed', true, to_timestamp({t} / 1000.0), NULL,
               to_timestamp({t} / 1000.0)),
              ('open_for_business', 'Open for Business', 'Creator', 'Store and collection', true,
               to_timestamp({t} / 1000.0), NULL, to_timestamp(({t} + 1) / 1000.0)),
              ('emotionista', 'Emotionista', 'Collector', 'Emotes purchased', true, to_timestamp({t} / 1000.0), NULL,
               to_timestamp(({t} + 2) / 1000.0)),
              ('walkabout_wanderer', 'Walkabout Wanderer', 'Explorer', 'Steps', true, to_timestamp({t} / 1000.0),
               NULL, to_timestamp(({t} + 3) / 1000.0)),
              ('halloweeks_2026', 'Halloweeks 2026', 'Explorer', 'Visited', true, to_timestamp({t} / 1000.0),
               timestamptz '2026-11-08 12:00:00+00', to_timestamp(({t} + 4) / 1000.0)),
              ('stay_fest', 'Stay Fest', 'Explorer', 'Stayed', true, NULL, NULL, to_timestamp(({t} + 5) / 1000.0));
            INSERT INTO badge_tiers VALUES
              ('dclcitizen', 'dclcitizen-root', 1, 'Decentraland Citizen', 'Landed', 1, 'root'),
              ('open_for_business', 'open-for-business-root', 1, 'Open for Business', 'x', 2, 'root'),
              ('halloweeks_2026', 'halloweeks-2026-root', 1, 'Halloweeks 2026', 'Visited', 1, 'root'),
              ('stay_fest', 'stay-fest-root', 1, 'Stay Fest', 'Stayed', 600, 'root'),
              {self.tiered('emotionista', [('starter', 1), ('bronze', 5), ('silver', 10)])},
              {self.tiered('walkabout_wanderer', [('starter', 10000), ('bronze', 50000)])};
            INSERT INTO presence_badges VALUES
              ('stay_fest', 'scene', '10,-20', NULL, '2026-11-01 00:00:00+00', '2026-11-02 00:00:00+00', 'stay', 600,
               '2026-10-30 00:00:00+00');
        """))
        # Only the seed rows the import replaces or deletes, whichever catalog the schema seeds.
        self.sql(tgt, "DELETE FROM social.badge_definitions WHERE id NOT IN ('dclcitizen', 'open_for_business', "
                      "'emotionista', 'decentraland_citizen', 'walkabout');\n")
        env = {'BADGES_DATABASE_URL': self.url(src), 'TARGET_DATABASE_URL': self.url(tgt)}
        patcher = unittest.mock.patch.dict(os.environ, env)
        patcher.start()
        self.addCleanup(patcher.stop)
        return src, tgt

    def progress(self, src, address, badge, document, tiers=None, completed=None, updated=0):
        tiers_sql = 'NULL' if tiers is None else "'" + json.dumps(
            [{'tier_id': k, 'completed_at': self.T0 + v} for k, v in tiers]) + "'"
        completed_sql = 'NULL' if completed is None else str(self.T0 + completed)
        self.sql(src, f"INSERT INTO user_progress VALUES ('{address}', '{badge}', '{json.dumps(document)}', "
                      f"{tiers_sql}, {completed_sql}, {self.T0 + updated});\n")

    def test_when_importing_the_catalog_it_should_keep_publication_steps_and_upstream_asset_urls(self):
        _, tgt = self.badges_dbs()
        code, out = self.migrate('run', 'badges', '--step', 'catalog', sources_dir=migrate.SOURCES)
        self.assertEqual(code, 0, out)
        rows = self.sql(tgt, "SELECT id, is_tier, criteria_steps, published_at IS NOT NULL, archived_at, "
                             "to_char(created_at, 'YYYY-MM-DD HH24:MI:SS.MS') FROM social.badge_definitions "
                             "ORDER BY created_at, id;\n").splitlines()
        self.assertEqual(rows, [
            'dclcitizen\tf\t1\tt\t\t2026-01-01 00:00:00.000',
            'open_for_business\tf\t2\tt\t\t2026-01-01 00:00:00.001',
            'emotionista\tt\t\tt\t\t2026-01-01 00:00:00.002',
            'walkabout_wanderer\tt\t\tt\t\t2026-01-01 00:00:00.003',
            'halloweeks_2026\tf\t1\tt\t2026-11-08 12:00:00\t2026-01-01 00:00:00.004',
            'stay_fest\tf\t600\tf\t\t2026-01-01 00:00:00.005',
        ])
        assets = self.sql(tgt, "SELECT id, assets FROM social.badge_definitions WHERE id IN "
                               "('dclcitizen', 'emotionista') ORDER BY id;\n").splitlines()
        self.assertEqual(json.loads(assets[0].split('\t')[1]), {
            '2d': {'normal': 'dclcitizen/2d/normal.png'},
            '3d': {'normal': 'dclcitizen/3d/normal.png', 'hrm': 'dclcitizen/3d/hrm.png',
                   'basecolor': 'dclcitizen/3d/basecolor.png'}})
        self.assertEqual(assets[1], 'emotionista\t{}')
        tiers = self.sql(tgt, "SELECT tier_id, ordinal, criteria_steps, assets->'2d'->>'normal' FROM social.badge_tiers "
                              "WHERE badge_id = 'emotionista' ORDER BY ordinal;\n").splitlines()
        self.assertEqual(tiers, ['emotionista-starter\t0\t1\temotionista/starter/2d/normal.png',
                                 'emotionista-bronze\t1\t5\temotionista/bronze/2d/normal.png',
                                 'emotionista-silver\t2\t10\temotionista/silver/2d/normal.png'])
        self.assertEqual(self.sql(tgt, "SELECT count(*) FROM social.badge_tiers WHERE badge_id IN "
                                       "('dclcitizen', 'open_for_business', 'halloweeks_2026');\n").strip(), '0')
        self.assertEqual(self.sql(tgt, "SELECT count(*) FROM social.badge_definitions WHERE id IN "
                                       "('decentraland_citizen', 'walkabout');\n").strip(), '0')
        code, out = self.migrate('run', 'badges', '--step', 'catalog', sources_dir=migrate.SOURCES)
        self.assertEqual(code, 0, out)
        self.assertIn('catalog: done, 6 rows in this walk; no writes', out)

    def test_when_importing_presence_badges_it_should_copy_their_configuration(self):
        _, tgt = self.badges_dbs()
        code, out = self.migrate('run', 'badges', '--step', 'catalog', '--step', 'presence_badge',
                                 sources_dir=migrate.SOURCES)
        self.assertEqual(code, 0, out)
        # Epoch seconds: the same instants whether the node's columns carry a time zone or hold UTC.
        self.assertEqual(self.sql(tgt, 'SELECT badge_id, location_kind, parcel, world_name, extract(epoch FROM '
                                       'window_start)::bigint, extract(epoch FROM window_end)::bigint, mode, '
                                       'required_seconds, extract(epoch FROM created_at)::bigint '
                                       'FROM social.presence_badges;\n').strip(),
                         'stay_fest\tscene\t10,-20\t\t1793491200\t1793577600\tstay\t600\t1793318400')

    def test_when_a_presence_configuration_does_not_match_its_badge_it_should_skip_it_and_report_it(self):
        src, tgt = self.badges_dbs()
        t = self.T0
        self.sql(src, textwrap.dedent(f"""
            INSERT INTO badge_definitions (id, name, category, description, has_3d, published_at, created_at) VALUES
              ('visit_fest', 'Visit Fest', 'Explorer', 'Visited', true, to_timestamp({t} / 1000.0),
               to_timestamp(({t} + 6) / 1000.0)),
              ('tier_fest', 'Tier Fest', 'Explorer', 'Stayed', true, to_timestamp({t} / 1000.0),
               to_timestamp(({t} + 7) / 1000.0));
            INSERT INTO badge_tiers VALUES
              ('visit_fest', 'visit-fest-root', 1, 'Visit Fest', 'Visited', 3, 'root'),
              {self.tiered('tier_fest', [('starter', 600), ('bronze', 1200)])};
            INSERT INTO presence_badges (badge_id, location_kind, world_name, window_start, window_end, mode,
                                         required_seconds) VALUES
              ('visit_fest', 'world', 'fest.dcl.eth', '2026-11-01', '2026-11-02', 'visit', 0),
              ('tier_fest', 'world', 'fest.dcl.eth', '2026-11-01', '2026-11-02', 'stay', 600),
              ('dclcitizen', 'world', 'fest.dcl.eth', '2026-11-01', '2026-11-02', 'visit', 0);
        """))
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            code, out = self.migrate('run', 'badges', '--step', 'catalog', '--step', 'presence_badge',
                                     sources_dir=migrate.SOURCES)
        self.assertEqual(code, 0, out + err.getvalue())
        self.assertEqual(self.sql(tgt, 'SELECT badge_id FROM social.presence_badges;\n').split(), ['stay_fest'])
        self.assertEqual(self.sql(tgt, "SELECT id, published_at IS NOT NULL FROM social.badge_definitions "
                                       "WHERE id IN ('dclcitizen', 'visit_fest', 'tier_fest') ORDER BY id;\n")
                         .splitlines(), ['dclcitizen\tt', 'tier_fest\tf', 'visit_fest\tf'])
        notices = err.getvalue()
        for notice in ('badges/catalog: badge tier_fest not published', 'badges/catalog: badge visit_fest not published',
                       'skipped the presence configuration of dclcitizen: it has an observer',
                       'skipped the presence configuration of tier_fest: it is not a single badge asking for 600 steps',
                       'skipped the presence configuration of visit_fest: it is not a single badge asking for 1 steps'):
            self.assertIn(notice, notices)
        self.assertNotIn('badge dclcitizen not published', notices)

    def test_when_importing_progress_it_should_keep_the_document_partial_steps_and_archived_badges(self):
        src, tgt = self.badges_dbs()
        w1, w2 = self.wallet('1'), self.wallet('2')
        self.progress(src, w1, 'open_for_business', {'steps': 1, 'store_completed': True})
        self.progress(src, w1, 'emotionista', {'steps': 6, 'transactions_emotes_purchase': ['0xa', '0xb']},
                      tiers=[('emotionista-starter', 10), ('emotionista-bronze', 20)], updated=30)
        self.progress(src, w2, 'halloweeks_2026', {'steps': 1}, completed=5, updated=5)
        self.progress(src, w2, 'stay_fest', {'steps': 120, 'intervals': [[1, 121]]}, updated=7)
        code, out = self.migrate('run', 'badges', sources_dir=migrate.SOURCES)
        self.assertEqual(code, 0, out)
        rows = self.sql(tgt, 'SELECT address, badge_id, steps_done, progress, completed_at IS NOT NULL, '
                             'last_completed_tier_id FROM social.user_badge_progress ORDER BY 1, 2;\n').splitlines()
        self.assertEqual([r.split('\t') for r in rows], [
            [w1, 'emotionista', '6', '{"steps": 6, "transactions_emotes_purchase": ["0xa", "0xb"]}', 'f',
             'emotionista-bronze'],
            [w1, 'open_for_business', '1', '{"steps": 1, "store_completed": true}', 'f', ''],
            [w2, 'halloweeks_2026', '1', '{"steps": 1}', 't', ''],
            [w2, 'stay_fest', '120', '{"steps": 120, "intervals": [[1, 121]]}', 'f', ''],
        ])
        self.assertEqual(self.sql(tgt, 'SELECT tier_id FROM social.user_achieved_tiers ORDER BY 1;\n').split(),
                         ['emotionista-bronze', 'emotionista-starter'])

    def test_when_progress_has_malformed_addresses_or_unknown_tiers_it_should_report_what_it_skips(self):
        src, tgt = self.badges_dbs()
        w1, w2 = self.wallet('1'), self.wallet('2')
        self.progress(src, 'not-a-wallet', 'dclcitizen', {'steps': 1}, completed=1, updated=1)
        for w in (w1, w2):
            self.progress(src, w, 'emotionista', {'steps': 1},
                          tiers=[('emotionista-starter', 10), ('emotionista-gold', 20)], updated=30)
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            code, out = self.migrate('run', 'badges', sources_dir=migrate.SOURCES)
        self.assertEqual(code, 0, out + err.getvalue())
        notices = err.getvalue()
        self.assertIn('badges/user_progress: skipped 1 rows of malformed addresses', notices)
        self.assertIn('badges/user_progress: skipped achieved tiers not in the catalog: emotionista/emotionista-gold (2)',
                      notices)
        self.assertNotIn('not-a-wallet', notices)
        self.assertEqual(self.sql(tgt, 'SELECT address, tier_id FROM social.user_achieved_tiers ORDER BY 1;\n')
                         .splitlines(), [f'{w1}\temotionista-starter', f'{w2}\temotionista-starter'])
        self.assertEqual(self.count(tgt, 'social.user_badge_progress'), 2)

    def test_when_a_wallet_has_rows_in_two_cases_it_should_merge_them(self):
        src, tgt = self.badges_dbs()
        lower = self.wallet('a')
        mixed = '0x' + 'A' * 40
        self.progress(src, lower, 'emotionista', {'steps': 2, 'transactions_emotes_purchase': ['0xa', '0xb']},
                      tiers=[('emotionista-starter', 10)], updated=40)
        self.progress(src, mixed, 'emotionista',
                      {'steps': 7, 'transactions_emotes_purchase': ['0xc', '0xa'], 'note': 'mixed'},
                      tiers=[('emotionista-starter', 5), ('emotionista-bronze', 30)], updated=35)
        code, out = self.migrate('run', 'badges', sources_dir=migrate.SOURCES)
        self.assertEqual(code, 0, out)
        row = self.sql(tgt, "SELECT address, steps_done, progress, last_completed_tier_id, "
                            "extract(epoch FROM updated_at) * 1000 FROM social.user_badge_progress;\n").strip()
        address, steps, document, last, updated = row.split('\t')
        self.assertEqual((address, steps, last, int(float(updated))), (lower, '7', 'emotionista-bronze', self.T0 + 40))
        self.assertEqual(json.loads(document),
                         {'steps': 7, 'note': 'mixed', 'transactions_emotes_purchase': ['0xa', '0xb', '0xc']})
        tiers = self.sql(tgt, "SELECT tier_id, (extract(epoch FROM completed_at) * 1000)::bigint "
                              "FROM social.user_achieved_tiers ORDER BY 1;\n").splitlines()
        self.assertEqual(tiers, [f'emotionista-bronze\t{self.T0 + 30}', f'emotionista-starter\t{self.T0 + 5}'])

    def test_when_the_node_holds_more_steps_it_should_merge_the_document_and_keep_its_counter(self):
        src, tgt = self.badges_dbs()
        w = self.wallet('3')
        self.assertEqual(self.migrate('run', 'badges', '--step', 'catalog', sources_dir=migrate.SOURCES)[0], 0)
        self.sql(tgt, f"INSERT INTO social.user_badge_progress (address, badge_id, steps_done, granted_by) "
                      f"VALUES ('{w}', 'open_for_business', 2, 'console');\n")
        self.progress(src, w, 'open_for_business', {'steps': 1, 'collection_submitted': True})
        code, out = self.migrate('run', 'badges', sources_dir=migrate.SOURCES)
        self.assertEqual(code, 0, out)
        self.assertEqual(self.sql(tgt, 'SELECT steps_done, progress, granted_by FROM social.user_badge_progress;\n')
                         .strip(), '2\t{"steps": 2, "collection_submitted": true}\tconsole')

    def test_when_wallet_spellings_cross_batches_or_since_it_should_keep_the_complete_progress(self):
        src, tgt = self.badges_dbs()
        lower, mixed = self.wallet('a'), '0x' + 'A' * 40
        self.progress(src, mixed, 'emotionista',
                      {'steps': 7, 'transactions_emotes_purchase': ['first'], 'extra': []}, updated=35)
        self.progress(src, lower, 'emotionista',
                      {'steps': 2, 'transactions_emotes_purchase': ['second'], 'other': ['value']}, updated=40)
        query = 'SELECT steps_done, progress FROM social.user_badge_progress;\n'
        expected = {'steps': 7, 'transactions_emotes_purchase': ['first', 'second'],
                    'extra': [], 'other': ['value']}
        for size in ('1', '5000'):
            with self.subTest(batch_size=size):
                self.sql(tgt, 'DELETE FROM social.user_badge_progress;\n')
                code, out = self.migrate('run', 'badges', '--restart', '--batch-size', size,
                                         sources_dir=migrate.SOURCES)
                self.assertEqual(code, 0, out)
                steps, document = self.sql(tgt, query).strip().split('\t')
                self.assertEqual((steps, json.loads(document)), ('7', expected))
        self.sql(src, f"UPDATE user_progress SET updated_at = {self.T0 + 50} "
                      f"WHERE user_address = '{lower}';\n")
        code, out = self.migrate('run', 'badges', '--step', 'user_progress',
                                 '--since', '2026-01-01T00:00:00.045Z', sources_dir=migrate.SOURCES)
        self.assertEqual(code, 0, out)
        steps, document = self.sql(tgt, query).strip().split('\t')
        self.assertEqual((steps, json.loads(document)), ('7', expected))
        # A node-side evaluator has progressed further since the import.
        self.sql(tgt, "UPDATE social.user_badge_progress SET steps_done = 9, "
                      "progress = '{\"steps\":9,\"transactions_emotes_purchase\":[\"node\"]}', "
                      "updated_at = timestamp '2026-02-01';\n")
        code, out = self.migrate('run', 'badges', '--step', 'user_progress', '--restart',
                                 sources_dir=migrate.SOURCES)
        self.assertEqual(code, 0, out)
        steps, document = self.sql(tgt, query).strip().split('\t')
        expected.update(steps=9, transactions_emotes_purchase=['first', 'node', 'second'])
        self.assertEqual((steps, json.loads(document)), ('9', expected))

    def test_when_the_schema_lacks_the_badge_columns_it_should_stop_instead_of_dropping_data(self):
        src, tgt = self.badges_dbs()
        self.progress(src, self.wallet('4'), 'dclcitizen', {'steps': 1}, completed=1, updated=1)
        self.sql(tgt, 'ALTER TABLE social.badge_definitions DROP COLUMN archived_at;\n')
        code, out = self.migrate('run', 'badges', '--step', 'catalog', sources_dir=migrate.SOURCES)
        self.assertEqual(code, 1, out)
        self.assertEqual(self.sql(tgt, "SELECT count(*) FROM social.badge_definitions WHERE id = 'stay_fest';\n")
                         .strip(), '0')
        self.sql(tgt, 'ALTER TABLE social.badge_definitions ADD COLUMN archived_at timestamp;\n'
                      'ALTER TABLE social.user_badge_progress DROP COLUMN progress;\n'
                      'ALTER TABLE social.presence_badges RENAME TO presence_badges_aside;\n')
        self.assertEqual(self.migrate('run', 'badges', '--step', 'catalog', sources_dir=migrate.SOURCES)[0], 0)
        code, out = self.migrate('run', 'badges', '--step', 'presence_badge', sources_dir=migrate.SOURCES)
        self.assertEqual(code, 1, out)
        code, out = self.migrate('run', 'badges', '--step', 'user_progress', sources_dir=migrate.SOURCES)
        self.assertEqual(code, 1, out)
        self.assertEqual(self.count(tgt, 'social.user_badge_progress'), 0)

    def badge_activity(self, db, key):
        self.sql(db, f"""
            INSERT INTO content.deployments (deployer_address, version, entity_type, entity_id, entity_timestamp,
                                             entity_pointers, local_timestamp, auth_chain)
            VALUES ('0x' || repeat('b', 40), 'v3', 'scene', '{key}', now(), '{{}}', now(), '[]');
            INSERT INTO social.client_events (key, source, sub_type, address, reported_at, received_at)
            VALUES ('{key}', 'client', 'logged-in', '0x' || repeat('a', 40), now(), now());
        """)

    def badge_sales_ready(self, db, block=100, owned=True):
        """The three Polygon log indexes published at `block`, and the collections index serving the catalogue
        (`owned`) or the items mirror with a complete pass."""
        self.sql(db, f"""
            INSERT INTO shop.chain_cursor (indexer, network, start_block, last_block, folded_block, fold_through,
                                           folded_at, full_history, chain_id)
            SELECT idx, 'matic', 0, {block}, {block}, {block}, timezone('UTC', now()), true, 137
            FROM unnest(ARRAY['sales', 'trade_events', 'nft', 'collections']) idx;
        """)
        if owned:
            self.sql(db, f"INSERT INTO shop.collection_projection (network, owned_at, projected_through) "
                         f"VALUES ('matic', timezone('UTC', now()), {block});\n")
        else:
            self.sql(db, "INSERT INTO shop.mirror_state (mirror, network, source_url, last_complete_pass_at) "
                         "VALUES ('items', 'matic', '', timezone('UTC', now()));\n")

    def badge_cutover(self, db, deployments, client_events, block, *extra):
        script = migrate.SOURCES / 'badges' / 'cutover.sql'
        return migrate.psql(self.url(db), f'\\i {migrate.psql_path(script)}\n', extra=(
            '-v', f'deployments_position={deployments}', '-v', f'client_events_position={client_events}',
            '-v', f'last_covered_block={block}', *extra))

    def badge_cursors(self, db):
        return self.sql(db, 'SELECT source, position, log_index FROM social.badge_cursors ORDER BY source;\n') \
            .splitlines()

    def test_when_capturing_and_seeding_the_badge_cutover_it_should_start_all_five_cursors_at_the_boundary(self):
        db = self.catalyst_db('badge_cutover_seed')
        for key in ('one', 'two'):
            self.badge_activity(db, key)
        positions = self.sql(db, f"\\i {migrate.psql_path(migrate.SOURCES / 'badges' / 'cutover_positions.sql')}\n")
        deployments, client_events = re.search(r'^(\d+)\t(\d+)$', positions, re.M).groups()
        self.badge_activity(db, 'after-the-stop')
        self.badge_sales_ready(db, block=120)
        self.badge_cutover(db, deployments, client_events, 95)
        dep_id, seq = self.sql(db, "SELECT (SELECT id FROM content.deployments WHERE entity_id = 'two'), "
                                   "(SELECT seq FROM social.client_events WHERE key = 'two');\n").strip().split('\t')
        self.assertEqual((deployments, client_events), (dep_id, seq))
        self.assertEqual(self.badge_cursors(db), [
            f'client_events\t{seq}\t0', f'deployments\t{dep_id}\t0', 'sales:nft_event:matic\t95\t2147483647',
            'sales:sale_event:matic\t95\t2147483647', 'sales:trade_event:matic\t95\t2147483647'])

    def test_when_seeding_the_badge_cutover_under_the_items_mirror_it_should_need_a_complete_pass(self):
        db = self.catalyst_db('badge_cutover_mirror')
        self.badge_sales_ready(db, owned=False)
        self.sql(db, "UPDATE shop.mirror_state SET last_complete_pass_at = NULL;\n")
        with self.assertRaisesRegex(migrate.MigrationError, 'items mirror has no complete pass'):
            self.badge_cutover(db, 0, 0, 90)
        self.assertEqual(self.count(db, 'social.badge_cursors'), 0)
        self.sql(db, "UPDATE shop.mirror_state SET last_complete_pass_at = timezone('UTC', now());\n")
        self.badge_cutover(db, 0, 0, 90)
        self.assertEqual(self.count(db, 'social.badge_cursors'), 5)

    def test_when_the_sales_inputs_are_not_ready_the_badge_cutover_should_refuse_and_seed_nothing(self):
        db = self.catalyst_db('badge_cutover_unready')
        self.badge_activity(db, 'one')
        cases = [
            ("UPDATE shop.chain_cursor SET folded_at = timezone('UTC', now()) - interval '31 minutes' "
             "WHERE indexer = 'trade_events'", 'trade_events'),
            ("DELETE FROM shop.chain_cursor WHERE indexer = 'nft'", 'nft'),
            ("UPDATE shop.chain_cursor SET folded_block = 90, fold_through = 90 WHERE indexer = 'sales'",
             'sales'),
            ("UPDATE shop.chain_cursor SET chain_id = 80002 WHERE indexer = 'sales'", 'sales'),
            ("UPDATE shop.chain_cursor SET quarantined_at = now(), quarantine_reason = 'test' "
             "WHERE indexer = 'trade_events'", 'trade_events'),
            ("UPDATE shop.chain_cursor SET full_history = false WHERE indexer = 'nft'", 'nft'),
            ("UPDATE shop.chain_cursor SET diverged_at = now() WHERE indexer = 'collections'", 'another branch'),
            ("UPDATE shop.collection_projection SET projected_through = 99", 'does not stand at'),
            ("UPDATE shop.collection_projection SET pending = 1", 'creation read'),
            ("DELETE FROM shop.chain_cursor WHERE indexer = 'collections'", 'has no cursor'),
            ("UPDATE shop.collection_projection SET owned_at = NULL", 'items mirror has no complete pass'),
        ]
        for change, refusal in cases:
            with self.subTest(change=change):
                self.sql(db, 'DELETE FROM shop.chain_cursor; DELETE FROM shop.collection_projection;\n')
                self.badge_sales_ready(db, block=100)
                self.sql(db, change + ';\n')
                with self.assertRaisesRegex(migrate.MigrationError, refusal):
                    self.badge_cutover(db, 1, 1, 95)
                self.assertEqual(self.count(db, 'social.badge_cursors'), 0)
        # A pass walking past the publication leaves it standing, as the sales job reads it.
        self.sql(db, 'DELETE FROM shop.chain_cursor; DELETE FROM shop.collection_projection;\n')
        self.badge_sales_ready(db, block=100)
        self.sql(db, "UPDATE shop.chain_cursor SET last_block = 140;\n")
        self.badge_cutover(db, 1, 1, 95)
        self.assertEqual(self.count(db, 'social.badge_cursors'), 5)

    def test_when_a_badge_cutover_position_is_missing_or_past_the_head_it_should_refuse(self):
        db = self.catalyst_db('badge_cutover_inputs')
        self.badge_activity(db, 'one')
        self.badge_sales_ready(db)
        with self.assertRaisesRegex(migrate.MigrationError, 'deployments_position 5 is past the last deployment'):
            self.badge_cutover(db, 5, 1, 95)
        with self.assertRaisesRegex(migrate.MigrationError, 'client_events_position 7 is past'):
            self.badge_cutover(db, 1, 7, 95)
        script = migrate.SOURCES / 'badges' / 'cutover.sql'
        with self.assertRaisesRegex(migrate.MigrationError, 'pass -v last_covered_block'):
            migrate.psql(self.url(db), f'\\i {migrate.psql_path(script)}\n',
                         extra=('-v', 'deployments_position=1', '-v', 'client_events_position=1'))
        self.assertEqual(self.count(db, 'social.badge_cursors'), 0)

    def test_when_the_badge_cutover_runs_again_it_should_change_nothing_and_never_move_a_cursor_back(self):
        db = self.catalyst_db('badge_cutover_again')
        for key in ('one', 'two', 'three'):
            self.badge_activity(db, key)
        self.badge_sales_ready(db, block=100)
        self.badge_cutover(db, 2, 2, 95)
        seeded = self.badge_cursors(db)
        stamps = self.sql(db, 'SELECT source, updated_at FROM social.badge_cursors ORDER BY source;\n')
        self.badge_cutover(db, 2, 2, 95)
        self.assertEqual(self.badge_cursors(db), seeded)
        self.assertEqual(self.sql(db, 'SELECT source, updated_at FROM social.badge_cursors ORDER BY source;\n'),
                         stamps)
        # A processor ran past the boundary: the run refuses and writes nothing, not even the cursor behind its seed
        # (a sales cursor inside the seed block is behind it).
        self.sql(db, """UPDATE social.badge_cursors SET position = 3 WHERE source IN ('deployments', 'client_events');
                        UPDATE social.badge_cursors SET position = 96, log_index = 0
                        WHERE source IN ('sales:sale_event:matic', 'sales:trade_event:matic');
                        UPDATE social.badge_cursors SET position = 95, log_index = 5
                        WHERE source = 'sales:nft_event:matic';
                        INSERT INTO social.badge_cursor_gaps (source, lo, hi, horizon, seen_at)
                        VALUES ('deployments', 1, 1, 1, timezone('UTC', now()));""")
        ahead = ['client_events\t3\t0', 'deployments\t3\t0', 'sales:nft_event:matic\t95\t5',
                 'sales:sale_event:matic\t96\t0', 'sales:trade_event:matic\t96\t0']
        with self.assertRaisesRegex(migrate.MigrationError, r'(?s)already ahead of their seed: '
                                    r'client_events at \(3, 0\), seed \(2, 0\); deployments at \(3, 0\).*'
                                    r'sales:sale_event:matic at \(96, 0\), seed \(95, 2147483647\)'):
            self.badge_cutover(db, 2, 2, 95)
        self.assertEqual(self.badge_cursors(db), ahead)
        self.assertEqual(self.count(db, 'social.badge_cursor_gaps'), 1)
        # allow_ahead=0 is not an override.
        with self.assertRaisesRegex(migrate.MigrationError, 'already ahead of their seed'):
            self.badge_cutover(db, 2, 2, 95, '-v', 'allow_ahead=0')
        # With the override the cursors ahead stay, with a warning, and the one behind moves up to its seed.
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            self.badge_cutover(db, 2, 2, 95, '-v', 'allow_ahead=1')
        self.assertIn('keeping cursors ahead of their seed (allow_ahead)', err.getvalue())
        self.assertNotIn('sales:nft_event:matic at', err.getvalue())
        self.assertEqual(self.badge_cursors(db), [*ahead[:2], 'sales:nft_event:matic\t95\t2147483647', *ahead[3:]])
        self.assertEqual(self.count(db, 'social.badge_cursor_gaps'), 1)
        # A cursor behind the boundary (one a processor started at its head earlier) moves forward, and the gaps it
        # held, all below the boundary, go with it.
        self.sql(db, "UPDATE social.badge_cursors SET position = 1 WHERE source = 'deployments';\n")
        self.badge_cutover(db, 2, 2, 95, '-v', 'allow_ahead=1')
        self.assertIn('deployments\t2\t0', self.badge_cursors(db))
        self.assertEqual(self.count(db, 'social.badge_cursor_gaps'), 0)

    def test_when_a_badge_cutover_seed_is_rolled_back_it_should_seed_again_at_the_corrected_boundary(self):
        db = self.catalyst_db('badge_cutover_rollback')
        for key in ('one', 'two', 'three'):
            self.badge_activity(db, key)
        self.badge_sales_ready(db, block=100)
        self.badge_cutover(db, 3, 3, 99)
        self.sql(db, "INSERT INTO social.badge_cursor_gaps (source, lo, hi, horizon, seen_at) "
                     "VALUES ('client_events', 2, 2, 1, timezone('UTC', now()));\n")
        # A seed too late refuses a corrected, earlier one; the runbook's rollback deletes the cursors, and their gaps
        # go with them.
        with self.assertRaisesRegex(migrate.MigrationError, 'already ahead of their seed'):
            self.badge_cutover(db, 2, 2, 95)
        self.sql(db, "DELETE FROM social.badge_cursors WHERE source IN ('deployments', 'client_events', "
                     "'sales:sale_event:matic', 'sales:trade_event:matic', 'sales:nft_event:matic');\n")
        self.assertEqual(self.count(db, 'social.badge_cursor_gaps'), 0)
        self.badge_cutover(db, 2, 2, 95)
        self.assertEqual(self.badge_cursors(db), [
            'client_events\t2\t0', 'deployments\t2\t0', 'sales:nft_event:matic\t95\t2147483647',
            'sales:sale_event:matic\t95\t2147483647', 'sales:trade_event:matic\t95\t2147483647'])

    def test_when_mirroring_badge_art_it_should_copy_every_texture_the_catalog_names(self):
        _, tgt = self.badges_dbs()
        self.assertEqual(self.migrate('run', 'badges', '--step', 'catalog', sources_dir=migrate.SOURCES)[0], 0)
        upstream, art = self.tmp / 'badge-cdn', self.tmp / 'badge-art'
        self.addCleanup(shutil.rmtree, upstream, True)
        self.addCleanup(shutil.rmtree, art, True)
        dirs = ['dclcitizen', 'open_for_business', 'halloweeks_2026', 'stay_fest',
                *[f'emotionista/{s}' for s in ('starter', 'bronze', 'silver')],
                *[f'walkabout_wanderer/{s}' for s in ('starter', 'bronze')]]
        textures = ['2d/normal.png', '3d/normal.png', '3d/hrm.png', '3d/basecolor.png']
        expected = sorted(f'{d}/{t}' for d in dirs for t in textures)
        for path in expected[1:]:
            (upstream / path).parent.mkdir(parents=True, exist_ok=True)
            (upstream / path).write_bytes(blobs.PNG_MAGIC + path.encode())
        code, out = self.migrate('blobs', 'badges', '--to', str(art), '--verify', sources_dir=migrate.SOURCES)
        self.assertEqual(code, 1, out)
        self.assertIn(f'{len(expected)} textures checked', out)
        with contextlib.redirect_stderr(io.StringIO()) as err:
            code, out = self.migrate('blobs', 'badges', '--to', str(art), '--from-dir', str(upstream),
                                     sources_dir=migrate.SOURCES)
        self.assertEqual(code, 1, out)
        self.assertIn('is missing', err.getvalue())
        self.assertFalse(art.exists())
        art.mkdir()
        code, out = self.migrate('blobs', 'badges', '--to', str(art), '--from-dir', str(upstream),
                                 sources_dir=migrate.SOURCES)
        self.assertEqual(code, 1, out)
        self.assertIn(f'copied {len(expected) - 1}', out)
        self.assertIn(f'{expected[0]} (', out)
        stored = sorted(str(p.relative_to(art)) for p in art.rglob('*.png'))
        self.assertEqual(stored, expected[1:])
        self.assertEqual((art / expected[1]).read_bytes(), blobs.PNG_MAGIC + expected[1].encode())
        (upstream / expected[0]).parent.mkdir(parents=True, exist_ok=True)
        (upstream / expected[0]).write_bytes(blobs.PNG_MAGIC)
        code, out = self.migrate('blobs', 'badges', '--to', str(art), '--from-dir', str(upstream),
                                 sources_dir=migrate.SOURCES)
        self.assertEqual(code, 0, out)
        self.assertIn(f'copied 1, already there {len(expected) - 1}', out)
        code, out = self.migrate('blobs', 'badges', '--to', str(art), '--verify', sources_dir=migrate.SOURCES)
        self.assertEqual(code, 0, out)


import unittest.mock  # noqa: E402

if __name__ == '__main__':
    unittest.main()
