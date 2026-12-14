"""Loads the migration engine once, so every test module raises and catches the same classes.

`unittest discover -s tooling/tests` imports test files as top-level modules while the case
mixins import `tooling.tests...`; the engine is registered in `sys.modules` under one name so
either import path reuses it.
"""
import contextlib
import importlib.util
import io
import itertools
import os
import shutil
import socket
import subprocess
import tempfile
import unittest
import urllib.parse
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
MODULE = 'dcl_migration_engine'


def _load():
    module = sys.modules.get(MODULE)
    if module is None:
        spec = importlib.util.spec_from_file_location(MODULE, ROOT / 'tooling/migration/migrate.py')
        module = importlib.util.module_from_spec(spec)
        sys.modules[MODULE] = module
        try:
            spec.loader.exec_module(module)
        except BaseException:
            del sys.modules[MODULE]
            raise
    return module


migrate = _load()
blobs = migrate.load_blobs_module()


SERVER_ENV = 'MIGRATION_TEST_SERVER_URL'
DISPOSABLE_ENV = 'MIGRATION_TEST_SERVER_DISPOSABLE'


def pattern(n):
    return (bytes(range(251)) * (n // 251 + 1))[:n]


def validate_test_server(server):
    parsed = urllib.parse.urlsplit(server)
    host = dict(urllib.parse.parse_qsl(parsed.query)).get('host', parsed.hostname or '')
    local = host in ('', 'localhost', '127.0.0.1', '::1') or host.startswith('/')
    if not local and os.environ.get(DISPOSABLE_ENV) != '1':
        raise RuntimeError('test server is non-local; set MIGRATION_TEST_SERVER_DISPOSABLE=1 only for a disposable server')


@contextlib.contextmanager
def private_postgres_cluster():
    """A caller-owned cluster; fixed fixture database names never reach another suite's server."""
    if not all(shutil.which(binary) for binary in ('psql', 'initdb', 'pg_ctl')):
        if os.environ.get('CI'):
            raise RuntimeError('PostgreSQL binaries are not on PATH')
        raise unittest.SkipTest('PostgreSQL binaries are not on PATH')
    with tempfile.TemporaryDirectory(prefix='migration-pg-') as tmp:
        root = Path(tmp)
        data = root / 'pg'
        initdb = subprocess.run(['initdb', '-D', str(data), '-U', 'postgres', '--auth=trust', '-E', 'UTF8',
                                 '--locale=C'], capture_output=True, text=True)
        if initdb.returncode != 0:
            if os.environ.get('CI'):
                raise RuntimeError(f'initdb failed: {initdb.stderr.strip()}')
            raise unittest.SkipTest(f'initdb cannot create a cluster here: {initdb.stderr.strip()[:200]}')
        with socket.socket() as sock:
            sock.bind(('127.0.0.1', 0))
            port = sock.getsockname()[1]
        with (data / 'postgresql.conf').open('a') as conf:
            conf.write(f"port={port}\nlisten_addresses='127.0.0.1'\nunix_socket_directories=''\nfsync=off\n")
        try:
            subprocess.run(['pg_ctl', '-D', str(data), '-l', str(root / 'log'), '-w', 'start'],
                           check=True, capture_output=True)
            yield f'postgres://postgres@127.0.0.1:{port}'
        finally:
            subprocess.run(['pg_ctl', '-D', str(data), '-m', 'immediate', 'stop'], capture_output=True)


# CI must fail on missing binaries or a schema that does not apply.
IN_CI = bool(os.environ.get('CI'))


@unittest.skipUnless(IN_CI or (shutil.which('psql') and (os.environ.get(SERVER_ENV) or
                                                        (shutil.which('initdb') and shutil.which('pg_ctl')))),
                     'PostgreSQL binaries are not on PATH')
class PostgresCase(unittest.TestCase):
    """Each migration suite owns a temporary cluster or a distinct set of fixture databases."""

    @classmethod
    def setUpClass(cls):
        if not shutil.which('psql'):
            raise RuntimeError('psql is not on PATH')
        cls.template_ready = False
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

    def count(self, db, table):
        return int(self.sql(db, f'SELECT count(*) FROM {table};\n').strip())

    def catalyst_db(self, name):
        """A fresh database holding schemas/, cloned from a template built once per class."""
        cls = type(self)
        if not cls.template_ready:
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
