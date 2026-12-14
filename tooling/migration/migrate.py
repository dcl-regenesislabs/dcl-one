#!/usr/bin/env python3
"""Copies rows from the TypeScript services' Postgres databases into catalyst.

One engine, one manifest per source under sources/<name>/source.toml (README.md
holds the contract). Each step is a keyset walk over its extract query; every
batch commits its rows and its checkpoint in one target transaction, so a run
resumes after the last committed batch. Talks to Postgres through `psql` only.
"""
import argparse
import contextlib
import csv
import dataclasses
import datetime
import hashlib
import importlib.util
import itertools
import json
import os
import re
import shlex
import sqlite3
import subprocess
import sys
import tempfile
import tomllib
import urllib.parse
import uuid
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

HERE = Path(__file__).resolve().parent
SOURCES = HERE / 'sources'
TARGET_ENV = 'TARGET_DATABASE_URL'
# psql error verbosity: `terse` keeps failing rows (personal data) out of logs; --verbose-errors lifts it.
VERBOSITY = 'terse'
NAME = re.compile(r'^[a-z0-9][a-z0-9_-]*$')
STEP_NAME = re.compile(r'^[a-z0-9_]+$')
IDENT = re.compile(r'^[a-z_][a-z0-9_]*$')
QUALIFIED = re.compile(r'^[a-z_][a-z0-9_]*\.[a-z_][a-z0-9_]*$')
# Statements a load must not run: the engine owns the transaction and the session.
FORBIDDEN_LOAD = re.compile(
    r'^\s*(COMMIT|ROLLBACK|ABORT|START\s+TRANSACTION|VACUUM|TRUNCATE)\b'
    # BEGIN/END only as transaction statements: PL/pgSQL blocks use both words
    r'|^\s*(BEGIN|END)(\s+(TRANSACTION|WORK))?\s*;'
    r'|^\s*\\',
    re.I | re.M)
URL_PARAMS = {
    'sslmode': 'PGSSLMODE', 'sslrootcert': 'PGSSLROOTCERT', 'sslcert': 'PGSSLCERT',
    'sslkey': 'PGSSLKEY', 'connect_timeout': 'PGCONNECT_TIMEOUT',
    'application_name': 'PGAPPNAME', 'target_session_attrs': 'PGTARGETSESSIONATTRS',
    'options': 'PGOPTIONS',
}

# Idempotent and lock-free once applied: a dry run replays it inside its open transaction, so a
# column or index that already exists must not take a table lock held until the rollback.
CHECKPOINT_DDL = """
SET client_min_messages = warning;
CREATE SCHEMA IF NOT EXISTS dcl_migration;
CREATE TABLE IF NOT EXISTS dcl_migration.checkpoint (
    source text NOT NULL,
    step text NOT NULL,
    since timestamptz,
    cursor jsonb,
    walk_started_at timestamptz NOT NULL,
    walk_rows bigint NOT NULL DEFAULT 0,
    completed_at timestamptz,
    last_completed_walk_started_at timestamptz,
    total_rows bigint NOT NULL DEFAULT 0,
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (source, step)
);
-- Filled by the blob copy (`blobs`, or an external job for sources it does not cover): every
-- upstream object it stored, under the hash the blob store now holds it by. Loads of blob-backed
-- rows join it and refuse objects in neither table.
CREATE TABLE IF NOT EXISTS dcl_migration.blob_inventory (
    source text NOT NULL,
    object_key text NOT NULL,
    hash text NOT NULL,
    size bigint NOT NULL CHECK (size >= 0),
    content_type text,
    PRIMARY KEY (source, object_key)
);
-- Column checks read pg_catalog: information_schema hides a table the role holds no privilege on.
DO $ddl$ BEGIN
  IF NOT EXISTS (SELECT 1 FROM pg_catalog.pg_attribute a JOIN pg_catalog.pg_class c ON c.oid = a.attrelid
                 JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
                 WHERE n.nspname = 'dcl_migration' AND c.relname = 'blob_inventory' AND a.attname = 'content_type'
                 AND a.attnum > 0 AND NOT a.attisdropped) THEN
    ALTER TABLE dcl_migration.blob_inventory ADD COLUMN content_type text;
  END IF;
END $ddl$;
-- Objects the blob copy could not store: absent upstream, bytes that do not hash to the key, or a
-- key that is no content id. The node serves them as missing, as upstream did.
CREATE TABLE IF NOT EXISTS dcl_migration.blob_missing (
    source text NOT NULL,
    object_key text NOT NULL,
    reason text NOT NULL,
    PRIMARY KEY (source, object_key)
);
-- `adopted`: a row of the node's own that a `run builder-server --keep-node-rows` recorded, not one
-- the import wrote.
CREATE TABLE IF NOT EXISTS dcl_migration.builder_imported (
    step text NOT NULL,
    id text NOT NULL,
    fingerprint text,
    adopted boolean NOT NULL DEFAULT false,
    PRIMARY KEY (step, id)
);
DO $ddl$ BEGIN
  IF NOT EXISTS (SELECT 1 FROM pg_catalog.pg_attribute a JOIN pg_catalog.pg_class c ON c.oid = a.attrelid
                 JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
                 WHERE n.nspname = 'dcl_migration' AND c.relname = 'builder_imported' AND a.attname = 'adopted'
                 AND a.attnum > 0 AND NOT a.attisdropped) THEN
    ALTER TABLE dcl_migration.builder_imported ADD COLUMN adopted boolean NOT NULL DEFAULT false;
  END IF;
END $ddl$;
-- The worlds.world_limit_overrides values `worlds-limits` last wrote; a row that no longer
-- matches them was changed on the node and is left alone.
CREATE TABLE IF NOT EXISTS dcl_migration.world_limit_seeded (
    world_name text PRIMARY KEY,
    max_parcels integer,
    max_size_bytes bigint
);
-- Exact attendance rows written by the import; later local changes retain ownership.
CREATE TABLE IF NOT EXISTS dcl_migration.event_attendance_loaded (
    event_id text NOT NULL,
    signer text NOT NULL,
    signed_at timestamp NOT NULL,
    signed_payload jsonb NOT NULL,
    PRIMARY KEY (event_id, signer)
);
-- What the notifications-workers loads wrote, so its reconcile steps delete only imported rows that
-- upstream no longer holds; a row whose values no longer match was changed on the node and is kept.
CREATE TABLE IF NOT EXISTS dcl_migration.notification_opt_out_loaded (
    address text NOT NULL,
    scope text NOT NULL,
    scope_id text NOT NULL,
    created_at timestamp NOT NULL,
    PRIMARY KEY (address, scope, scope_id)
);
CREATE TABLE IF NOT EXISTS dcl_migration.unconfirmed_email_loaded (
    address text PRIMARY KEY,
    code text NOT NULL
);
-- What the world-storage-service loads wrote: per upstream key, the target row and the updated_at
-- it got. Its reconcile steps delete only those rows, and only while that updated_at still holds.
CREATE TABLE IF NOT EXISTS dcl_migration.wss_world_storage_loaded (
    world_name text NOT NULL,
    place_id uuid NOT NULL,
    key text NOT NULL,
    realm text NOT NULL,
    scene_namespace text NOT NULL,
    updated_at timestamp NOT NULL,
    PRIMARY KEY (world_name, place_id, key)
);
DO $ddl$ BEGIN
  IF to_regclass('dcl_migration.wss_world_storage_loaded_target') IS NULL THEN
    CREATE INDEX wss_world_storage_loaded_target ON dcl_migration.wss_world_storage_loaded (realm, scene_namespace, key);
  END IF;
END $ddl$;
CREATE TABLE IF NOT EXISTS dcl_migration.wss_player_storage_loaded (
    world_name text NOT NULL,
    place_id uuid NOT NULL,
    player_address text NOT NULL,
    key text NOT NULL,
    realm text NOT NULL,
    scene_namespace text NOT NULL,
    player text NOT NULL,
    updated_at timestamp NOT NULL,
    PRIMARY KEY (world_name, place_id, player_address, key)
);
DO $ddl$ BEGIN
  IF to_regclass('dcl_migration.wss_player_storage_loaded_target') IS NULL THEN
    CREATE INDEX wss_player_storage_loaded_target ON dcl_migration.wss_player_storage_loaded (realm, scene_namespace, player, key);
  END IF;
END $ddl$;
CREATE TABLE IF NOT EXISTS dcl_migration.wss_env_variable_loaded (
    world_name text NOT NULL,
    place_id uuid NOT NULL,
    key text NOT NULL,
    realm text NOT NULL,
    scene_namespace text NOT NULL,
    updated_at timestamp NOT NULL,
    PRIMARY KEY (world_name, place_id, key)
);
DO $ddl$ BEGIN
  IF to_regclass('dcl_migration.wss_env_variable_loaded_target') IS NULL THEN
    CREATE INDEX wss_env_variable_loaded_target ON dcl_migration.wss_env_variable_loaded (realm, scene_namespace, key);
  END IF;
END $ddl$;
-- The camera_reel.images.is_public each image import last wrote; a row that no longer matches was
-- toggled on the node and keeps its value.
CREATE TABLE IF NOT EXISTS dcl_migration.camera_reel_image_loaded (
    id uuid PRIMARY KEY,
    is_public boolean NOT NULL
);
-- Per badge, a fingerprint of the definition and tiers the catalog import last wrote; a badge that
-- no longer matches was edited on the node and is kept.
CREATE TABLE IF NOT EXISTS dcl_migration.badge_catalog_loaded (
    id text PRIMARY KEY,
    fingerprint text NOT NULL
);
-- What world_permission wrote per grant; a grant revoked upstream is deleted only while the node
-- row still holds these timestamps and parcels (sorted; NULL: recorded before parcels were).
CREATE TABLE IF NOT EXISTS dcl_migration.world_permission_loaded (
    world_name text NOT NULL,
    permission text NOT NULL,
    address text NOT NULL,
    created_at timestamp NOT NULL,
    updated_at timestamp NOT NULL,
    parcels text[],
    PRIMARY KEY (world_name, permission, address)
);
DO $ddl$ BEGIN
  IF NOT EXISTS (SELECT 1 FROM pg_catalog.pg_attribute a JOIN pg_catalog.pg_class c ON c.oid = a.attrelid
                 JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
                 WHERE n.nspname = 'dcl_migration' AND c.relname = 'world_permission_loaded' AND a.attname = 'parcels'
                 AND a.attnum > 0 AND NOT a.attisdropped) THEN
    ALTER TABLE dcl_migration.world_permission_loaded ADD COLUMN parcels text[];
  END IF;
END $ddl$;
-- What the social-service-ea loads last wrote per key: a target row that no longer matches was
-- changed on the node and is kept, a recorded row the node removed is not re-added, and the
-- reconcile loads delete only recorded rows upstream no longer holds.
CREATE TABLE IF NOT EXISTS dcl_migration.social_user_settings_loaded (
    address text PRIMARY KEY,
    private_messages_privacy text NOT NULL,
    blocked_users_messages_visibility text NOT NULL,
    show_situation_reactions text NOT NULL
);
CREATE TABLE IF NOT EXISTS dcl_migration.social_block_loaded (
    blocker_address text NOT NULL,
    blocked_address text NOT NULL,
    blocked_at timestamp NOT NULL,
    PRIMARY KEY (blocker_address, blocked_address)
);
CREATE TABLE IF NOT EXISTS dcl_migration.social_user_mute_loaded (
    muter_address text NOT NULL,
    muted_address text NOT NULL,
    muted_at timestamp NOT NULL,
    PRIMARY KEY (muter_address, muted_address)
);
CREATE TABLE IF NOT EXISTS dcl_migration.social_community_member_loaded (
    community_id uuid NOT NULL,
    member_address text NOT NULL,
    role text NOT NULL,
    joined_at timestamp NOT NULL,
    PRIMARY KEY (community_id, member_address)
);
CREATE TABLE IF NOT EXISTS dcl_migration.social_community_ban_loaded (
    community_id uuid NOT NULL,
    banned_address text NOT NULL,
    active boolean NOT NULL,
    unbanned_at timestamp,
    banned_at timestamp,
    PRIMARY KEY (community_id, banned_address)
);
DO $ddl$ BEGIN
  IF NOT EXISTS (SELECT 1 FROM pg_catalog.pg_attribute a JOIN pg_catalog.pg_class c ON c.oid = a.attrelid
                 JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
                 WHERE n.nspname = 'dcl_migration' AND c.relname = 'social_community_ban_loaded' AND a.attname = 'banned_at'
                 AND a.attnum > 0 AND NOT a.attisdropped) THEN
    ALTER TABLE dcl_migration.social_community_ban_loaded ADD COLUMN banned_at timestamp;
  END IF;
END $ddl$;
CREATE TABLE IF NOT EXISTS dcl_migration.social_community_post_loaded (
    id uuid PRIMARY KEY,
    content text NOT NULL
);
-- Upstream's ranking counters as last loaded: unchanged, the node's are left alone; the node's own
-- photo/stream count is what it holds above them.
CREATE TABLE IF NOT EXISTS dcl_migration.social_community_ranking_loaded (
    community_id uuid PRIMARY KEY,
    events_count integer NOT NULL,
    photos_count integer NOT NULL,
    streams_count integer NOT NULL,
    events_total_attendees integer NOT NULL,
    streams_total_participants integer NOT NULL,
    ranking_score real NOT NULL
);
DO $ddl$ BEGIN
  IF EXISTS (SELECT 1 FROM pg_catalog.pg_attribute a JOIN pg_catalog.pg_class c ON c.oid = a.attrelid
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
             WHERE n.nspname = 'dcl_migration' AND c.relname = 'social_community_ranking_loaded' AND a.attname = 'written_photos_count'
             AND a.attnum > 0 AND NOT a.attisdropped) THEN
    ALTER TABLE dcl_migration.social_community_ranking_loaded
        DROP COLUMN written_photos_count, DROP COLUMN written_streams_count,
        DROP COLUMN written_streams_total_participants;
  END IF;
END $ddl$;
-- The has_started_program the wallet import last wrote; a wallet that no longer matches started
-- the program on the node.
CREATE TABLE IF NOT EXISTS dcl_migration.credit_wallet_loaded (
    address text PRIMARY KEY,
    has_started_program boolean NOT NULL
);
-- The studio operators the studio import added. Only these follow an upstream removal; an operator
-- added on the node is never recorded, and one the node removed is not added back.
CREATE TABLE IF NOT EXISTS dcl_migration.credit_studio_operator_loaded (
    studio_id uuid NOT NULL,
    address text NOT NULL,
    PRIMARY KEY (studio_id, address)
);
RESET client_min_messages;
"""


class MigrationError(Exception):
    pass


# ── manifests ───────────────────────────────────────────────────────────────

@dataclasses.dataclass
class Step:
    source: str
    name: str
    targets: list
    extract: Path
    load: Path
    key: list
    watermark: str | None
    columns: list
    notes: str = ''
    whole: bool = False
    allow_empty: bool = False
    requires: str | None = None
    preserve_worlds: tuple[str, ...] = ()
    community_ids: tuple[str, ...] = ()
    keep_node_rows: bool = False

    @property
    def cursor(self):
        return ([self.watermark] if self.watermark else []) + self.key

    @property
    def checkpoint_name(self):
        if not self.preserve_worlds and not self.community_ids:
            return self.name
        scope = json.dumps([self.preserve_worlds, self.community_ids]).encode()
        return f'{self.name}@{hashlib.sha256(scope).hexdigest()[:16]}'


@dataclasses.dataclass
class Source:
    name: str
    directory: Path
    repository: str
    revision: str
    database_env: str
    after: list
    steps: list
    notes: str = ''
    shared_window: bool = False


def load_source(directory):
    path = directory / 'source.toml'
    try:
        data = tomllib.loads(path.read_text())
    except (OSError, tomllib.TOMLDecodeError) as e:
        raise MigrationError(f'{path}: {e}') from e
    problems = []

    def need(table, field, kind, where):
        value = table.get(field)
        if not isinstance(value, kind):
            problems.append(f'{where}: `{field}` must be a {kind.__name__}')
            return kind()
        return value

    name = need(data, 'name', str, path)
    if name != directory.name:
        problems.append(f'{path}: name {name!r} must match its directory {directory.name!r}')
    if not NAME.match(name or ''):
        problems.append(f'{path}: name {name!r} must match {NAME.pattern}')
    database_env = need(data, 'database_env', str, path)
    if not re.match(r'^[A-Z][A-Z0-9_]*$', database_env or ''):
        problems.append(f'{path}: database_env {database_env!r} must be an environment variable name')
    if database_env == TARGET_ENV:
        problems.append(f'{path}: database_env must not be {TARGET_ENV}')
    after = data.get('after', [])
    if not isinstance(after, list) or not all(isinstance(a, str) for a in after):
        problems.append(f'{path}: `after` must be a list of source names')
        after = []
    shared_window = data.get('shared_window', False)
    if not isinstance(shared_window, bool):
        problems.append(f'{path}: `shared_window` must be a boolean')
        shared_window = False
    steps = []
    seen = set()
    raw_steps = data.get('step', [])
    if not isinstance(raw_steps, list) or not raw_steps:
        problems.append(f'{path}: declares no [[step]]')
        raw_steps = []
    for index, raw in enumerate(raw_steps):
        where = f'{path} step {raw.get("name", index)!r}'
        step_name = need(raw, 'name', str, where)
        if not STEP_NAME.match(step_name or ''):
            problems.append(f'{where}: name must match {STEP_NAME.pattern}')
        if step_name in seen:
            problems.append(f'{where}: duplicate step name')
        seen.add(step_name)
        targets = need(raw, 'targets', list, where)
        for t in targets:
            if not isinstance(t, str) or not QUALIFIED.match(t):
                problems.append(f'{where}: target {t!r} must be schema.table')
        columns = []
        for c in need(raw, 'columns', list, where):
            if not (isinstance(c, dict) and isinstance(c.get('name'), str) and isinstance(c.get('type'), str)):
                problems.append(f'{where}: each column needs `name` and `type`')
                continue
            if not IDENT.match(c['name']) or c['name'] == '_ord':
                problems.append(f'{where}: column {c["name"]!r} is not a plain lowercase identifier')
            if ';' in c['type'] or '--' in c['type']:
                problems.append(f'{where}: column type {c["type"]!r} is not a type')
            columns.append((c['name'], c['type']))
        names = [c for c, _ in columns]
        if len(set(names)) != len(names):
            problems.append(f'{where}: duplicate column names')
        key = need(raw, 'key', list, where)
        if not key:
            problems.append(f'{where}: `key` must name at least one column')
        watermark = raw.get('watermark')
        if watermark is not None and not isinstance(watermark, str):
            problems.append(f'{where}: `watermark` must be a column name')
            watermark = None
        for c in key + ([watermark] if watermark else []):
            if c not in names:
                problems.append(f'{where}: cursor column {c!r} is not in `columns`')
        whole = raw.get('whole', False)
        if not isinstance(whole, bool):
            problems.append(f'{where}: `whole` must be a boolean')
            whole = False
        if whole and watermark:
            problems.append(f'{where}: a `whole` step reads the full set every run and takes no watermark')
        requires = raw.get('requires')
        if requires is not None and not (isinstance(requires, str) and IDENT.match(requires)):
            problems.append(f'{where}: `requires` must name a source relation')
            requires = None
        if watermark and dict(columns).get(watermark, '').lower() not in ('timestamptz', 'timestamp with time zone'):
            problems.append(f'{where}: watermark {watermark!r} must be typed timestamptz')
        files = {}
        for field in ('extract', 'load'):
            rel = need(raw, field, str, where)
            file = (directory / rel).resolve()
            if directory.resolve() not in file.parents or not file.is_file():
                problems.append(f'{where}: {field} file {rel!r} is missing or outside {directory.name}/')
            files[field] = file
        steps.append(Step(name, step_name, targets, files['extract'], files['load'], key, watermark,
                          columns, raw.get('notes', ''), whole, requires=requires))
    if problems:
        raise MigrationError('\n'.join(problems))
    source = Source(name, directory, data.get('repository', ''), data.get('revision', ''), database_env,
                    after, steps, data.get('notes', ''), shared_window)
    for step in source.steps:
        problems.extend(lint_sql(step))
    if problems:
        raise MigrationError('\n'.join(problems))
    return source


def strip_sql_comments(sql):
    sql = re.sub(r'/\*.*?\*/', ' ', sql, flags=re.S)
    return re.sub(r'--[^\n]*', ' ', sql)


def lint_sql(step):
    problems = []
    where = f'{step.source}/{step.name}'
    extract = strip_sql_comments(step.extract.read_text()).strip()
    if not re.match(r'^(SELECT|WITH)\b', extract, re.I):
        problems.append(f'{where}: extract must be one SELECT (or WITH ... SELECT)')
    if extract.endswith(';') or ';' in extract:
        problems.append(f'{where}: extract must be a single statement without `;`')
    if re.search(r'^\s*\\', extract, re.M):
        problems.append(f'{where}: extract must not contain psql backslash commands')
    load = strip_sql_comments(step.load.read_text())
    if FORBIDDEN_LOAD.search(load):
        problems.append(f'{where}: load must not control the transaction, truncate or use psql commands')
    if re.search(r'\b(CREATE|ALTER|DROP)\s+(SCHEMA|TABLE)\s+(IF\s+(NOT\s+)?EXISTS\s+)?dcl_migration\b', load, re.I):
        problems.append(f'{where}: load must not define dcl_migration objects; the engine owns them')
    if not re.search(r'\bstage\b', load):
        problems.append(f'{where}: load never reads `stage`')
    return problems


def discover(sources_dir, names=('all',)):
    """The valid manifests. Problems fail only for the sources `names` selects and the sources they
    run after, so an unfinished manifest blocks its own runs, not every other source's."""
    sources, problems = {}, {}
    if not sources_dir.is_dir():
        return sources
    for directory in sorted(p for p in sources_dir.iterdir() if p.is_dir()):
        if not (directory / 'source.toml').exists():
            continue
        try:
            source = load_source(directory)
            sources[source.name] = source
        except MigrationError as e:
            problems[directory.name] = str(e)
    for source in sources.values():
        for dep in source.after:
            if dep not in sources and dep not in problems:
                problems.setdefault(source.name, f'{source.name}: `after` names unknown source {dep!r}')
    names = list(names)
    if names == ['all'] or not names:
        needed = set(sources) | set(problems)
    else:
        needed, queue = set(), list(names)
        while queue:
            name = queue.pop()
            if name not in needed:
                needed.add(name)
                queue += sources[name].after if name in sources else []
    failing = [problems[n] for n in sorted(needed) if n in problems]
    if failing:
        raise MigrationError('\n'.join(failing))
    return {n: src for n, src in sources.items() if n not in problems}


def ordered(sources, names):
    """`names` and nothing else, each after the sources it names in `after`."""
    selected = set(sources) if names == ['all'] else set(names)
    unknown = selected - set(sources)
    if unknown:
        raise MigrationError(f'unknown source(s): {", ".join(sorted(unknown))}')
    out, state = [], {}

    def visit(name, chain):
        if state.get(name) == 'done':
            return
        if state.get(name) == 'visiting':
            raise MigrationError(f'`after` cycle: {" -> ".join(chain + [name])}')
        state[name] = 'visiting'
        for dep in sources[name].after:
            if dep in selected:
                visit(dep, chain + [name])
        state[name] = 'done'
        out.append(sources[name])

    for name in sorted(selected):
        visit(name, [])
    return out


# ── psql ────────────────────────────────────────────────────────────────────

# Operator TLS settings survive; every other PG* variable is replaced by the URL.
KEPT_PG_ENV = {'PGSSLMODE', 'PGSSLROOTCERT', 'PGSSLCERT', 'PGSSLKEY', 'PGSSLCRL', 'PGSSLCRLDIR',
               'PGSSLNEGOTIATION', 'PGSSLMINPROTOCOLVERSION', 'PGSSLMAXPROTOCOLVERSION'}
LOCAL_HOSTS = {'localhost', '127.0.0.1', '::1'}


def connection_env(url, read_only=False, extra_options=()):
    """libpq environment for `url`, so credentials never appear in argv.

    A remote host without an sslmode (URL or PGSSLMODE) gets `verify-full`, trusting the system CA
    store unless PGSSLROOTCERT or ~/.postgresql/root.crt names one; libpq's own default, `prefer`,
    checks no certificate and falls back to plaintext.
    """
    env = {k: v for k, v in os.environ.items() if not k.startswith('PG') or k in KEPT_PG_ENV}
    parsed = urllib.parse.urlsplit(url)
    options = []
    if parsed.scheme in ('postgres', 'postgresql'):
        if parsed.hostname:
            env['PGHOST'] = parsed.hostname
        if parsed.port:
            env['PGPORT'] = str(parsed.port)
        if parsed.username:
            env['PGUSER'] = urllib.parse.unquote(parsed.username)
        if parsed.password:
            env['PGPASSWORD'] = urllib.parse.unquote(parsed.password)
        database = urllib.parse.unquote(parsed.path.lstrip('/'))
        if database:
            env['PGDATABASE'] = database
        for key, value in urllib.parse.parse_qsl(parsed.query):
            if key == 'host':
                env['PGHOST'] = value
            elif key == 'options':
                options.append(value)
            elif key in URL_PARAMS:
                env[URL_PARAMS[key]] = value
            else:
                raise MigrationError(f'unsupported connection parameter {key!r}')
    else:
        raise MigrationError('database URLs must be postgres:// or postgresql:// URIs')
    host = env.get('PGHOST', '')
    remote = host and not host.startswith('/') and not all(h in LOCAL_HOSTS for h in host.split(','))
    if remote and 'PGSSLMODE' not in env:
        env['PGSSLMODE'] = 'verify-full'
        if 'PGSSLROOTCERT' not in env and not (Path.home() / '.postgresql/root.crt').exists():
            env['PGSSLROOTCERT'] = 'system'
    options += ['-c TimeZone=UTC', '-c standard_conforming_strings=on', '-c DateStyle=ISO', *extra_options]
    if read_only:
        options.append('-c default_transaction_read_only=on')
    env['PGOPTIONS'] = ' '.join(options)
    return env


@dataclasses.dataclass(frozen=True)
class Timeouts:
    """Session limits, in milliseconds (0: none). The extract stream stays open for the whole walk, so
    it overrides any role or database statement, idle or transaction timeout with none."""
    lock_ms: int = 60_000
    statement_ms: int = 1_800_000

    @property
    def source(self):
        return (f'-c lock_timeout={self.lock_ms}', '-c statement_timeout=0',
                '-c idle_in_transaction_session_timeout=0')

    @property
    def target(self):
        return (f'-c lock_timeout={self.lock_ms}', f'-c statement_timeout={self.statement_ms}')


# transaction_timeout exists from Postgres 17; a startup option naming it fails on older servers.
SOURCE_SESSION = ('\\set QUIET on\n'
                  "DO $$ BEGIN IF current_setting('server_version_num')::int >= 170000 THEN"
                  " PERFORM set_config('transaction_timeout', '0', false); END IF; END $$;\n")


def psql_args(extra=()):
    return ['psql', '-X', '-At', '-F', '\t', '-v', 'ON_ERROR_STOP=1', '-v', f'VERBOSITY={VERBOSITY}', *extra]


def psql(url, script=None, *, read_only=False, stdin=None, stdout=None, extra=(), options=()):
    """Runs `script` through psql -f - (or stdin passthrough when stdin is a file)."""
    args = psql_args(extra)
    env = connection_env(url, read_only, options)
    try:
        if stdin is not None:
            proc = subprocess.run(args, stdin=stdin, stdout=stdout or subprocess.PIPE,
                                  stderr=subprocess.PIPE, env=env)
        else:
            proc = subprocess.run(args + ['-f', '-'], input=script.encode(), stdout=stdout or subprocess.PIPE,
                                  stderr=subprocess.PIPE, env=env)
    except FileNotFoundError as e:
        raise MigrationError('psql is not on PATH') from e
    if proc.returncode != 0:
        raise MigrationError(proc.stderr.decode(errors='replace').strip() or f'psql exited {proc.returncode}')
    for line in proc.stderr.decode(errors='replace').splitlines():
        if line.strip():
            print(f'    {line.split("NOTICE:  ", 1)[-1] if "NOTICE:" in line else line}', file=sys.stderr, flush=True)
    return proc.stdout.decode(errors='replace') if stdout is None else ''


def literal(value):
    if value is None:
        return 'NULL'
    return "'" + str(value).replace("'", "''") + "'"


def ident(name):
    return '"' + name.replace('"', '""') + '"'


def psql_path(path):
    """`path` as a single-quoted psql meta-command argument."""
    return "'" + str(path).replace('\\', '\\\\').replace("'", "''") + "'"


def database_url(env_name):
    url = os.environ.get(env_name)
    if not url:
        raise MigrationError(f'{env_name} is not set')
    return url


# ── checkpoints ─────────────────────────────────────────────────────────────

@dataclasses.dataclass
class Checkpoint:
    since: str | None = None
    cursor: list | None = None
    walk_started_at: str | None = None
    walk_rows: int = 0
    completed_at: str | None = None
    last_completed_walk_started_at: str | None = None
    total_rows: int = 0


def read_checkpoints(target_url, source=None):
    exists = psql(target_url, "SELECT to_regclass('dcl_migration.checkpoint') IS NOT NULL;\n").strip()
    if exists != 't':
        return {}
    where = f' WHERE source = {literal(source)}' if source else ''
    out = psql(target_url, f"""SELECT source, step, json_build_object(
        'since', since, 'cursor', cursor, 'walk_started_at', walk_started_at, 'walk_rows', walk_rows,
        'completed_at', completed_at, 'last_completed_walk_started_at', last_completed_walk_started_at,
        'total_rows', total_rows) FROM dcl_migration.checkpoint{where} ORDER BY 1, 2;\n""")
    checkpoints = {}
    for line in out.splitlines():
        if line:
            src, step, payload = line.split('\t', 2)
            checkpoints[(src, step)] = Checkpoint(**json.loads(payload))
    return checkpoints


def same_instant(a, b):
    if a is None or b is None:
        return a is b
    return parse_timestamp(a) == parse_timestamp(b)


def parse_timestamp(value):
    text = value.strip().replace(' ', 'T', 1)
    if text.endswith('Z'):
        text = text[:-1] + '+00:00'
    text = re.sub(r'([+-]\d\d)$', r'\1:00', text)
    try:
        moment = datetime.datetime.fromisoformat(text)
    except ValueError as e:
        raise MigrationError(f'not an ISO 8601 timestamp: {value!r}') from e
    if moment.tzinfo is None:
        raise MigrationError(f'timestamp {value!r} needs a time zone (e.g. Z)')
    return moment.astimezone(datetime.timezone.utc)


def parse_duration(text):
    match = re.fullmatch(r'(\d+)([smhd])', text.strip())
    if not match:
        raise argparse.ArgumentTypeError(f'duration {text!r}: use e.g. 30s, 10m, 2h, 1d')
    unit = {'s': 'seconds', 'm': 'minutes', 'h': 'hours', 'd': 'days'}[match.group(2)]
    return datetime.timedelta(**{unit: int(match.group(1))})


def iso(moment):
    return moment.astimezone(datetime.timezone.utc).isoformat().replace('+00:00', 'Z')


@dataclasses.dataclass
class Walk:
    """Where one run of a step starts: a fresh walk or the resumption of one."""
    since: str | None
    cursor: list | None
    started_at: str | None  # None: take the source clock when the walk begins
    rows: int
    fresh: bool
    reason: str


def plan_walk(step, checkpoint, *, since, since_last, overlap, restart, floor=None):
    """The walk a run takes for `step`, given its stored checkpoint (or None).

    `floor` (a source with `shared_window`) is the earliest last walk start of the source's watermark
    steps: a catch-up re-reads from it too, so a row stamped while an earlier step of the last run was
    walking is read by every later step.

    A completed watermark step is never continued from its bare cursor: a row stamped before the
    last read but committed after it (or stamped by a lagging app clock) sorts below that cursor.
    A plain run, like `--since last`, therefore re-reads from the last walk minus `overlap`. An
    interrupted walk is resumed, never silently replaced.
    """
    if step.whole:
        # Never a partial set: its load treats what the extract lacks as gone upstream.
        return Walk(None, None, None, 0, True, 'whole set')
    since_note = ''
    if since is not None and not step.watermark:
        since, since_note = None, ' (step has no watermark: full walk)'
    if restart or checkpoint is None:
        if restart:
            return Walk(since, None, None, 0, True, 'restart' + since_note)
        return Walk(since, None, None, 0, True, (f'since {since}' if since else 'first walk') + since_note)
    if not checkpoint.completed_at:
        if since is None or same_instant(since, checkpoint.since):
            return Walk(checkpoint.since, checkpoint.cursor, checkpoint.walk_started_at, checkpoint.walk_rows,
                        False, 'resuming interrupted walk' + since_note)
        raise MigrationError(f'{step.source}/{step.name}: a walk since {checkpoint.since or "the start"} was'
                             f' interrupted; rerun without --since to finish it, or pass --restart to drop it')
    if not step.watermark:
        return Walk(None, None, None, 0, True, 'full re-scan (no watermark)' + since_note)
    if since is not None:
        return Walk(since, None, None, 0, True, f'since {since}')
    # From the earlier of the last walk's start and the highest watermark it read, so a row
    # stamped below either (a slow commit, a lagging app clock) is read again within `overlap`.
    starts = [parse_timestamp(checkpoint.last_completed_walk_started_at or checkpoint.walk_started_at)]
    if floor is not None:
        starts.append(parse_timestamp(floor))
    if checkpoint.cursor:
        mark = str(checkpoint.cursor[0])
        try:
            starts.append(parse_timestamp(mark))
        except MigrationError:
            # infinity or a year past 9999 sorts above the walk start; -infinity or BC needs a full walk.
            if mark.startswith('-') or mark.endswith(' BC'):
                return Walk(None, None, None, 0, True, f'full walk (watermark {mark} has no ISO form)')
    since = iso(min(starts) - overlap)
    how = 'since last' if since_last else 'catching up'
    return Walk(since, None, None, 0, True, f'{how}: since {since} (last walk minus overlap)')


# ── a step's batches ────────────────────────────────────────────────────────

def extract_text(step):
    """The step's extract, or a typed empty set for a step whose source lacks the relation it requires."""
    if step.extract is None:
        return 'SELECT ' + ', '.join(f'NULL::{t} AS {ident(c)}' for c, t in step.columns) + ' WHERE false'
    return strip_sql_comments(step.extract.read_text()).strip()


def without_missing_source(step, source_url):
    """`step`, reading nothing when the source lacks the relation the step requires."""
    if step.requires is None:
        return step
    present = psql(source_url, f'SELECT to_regclass({literal(step.requires)}) IS NOT NULL;\n', read_only=True)
    return step if present.strip() == 't' else dataclasses.replace(step, extract=None)


PRESERVED_WORLD_COLUMNS = {
    ('places', 'place'): 'world_name',
    ('places', 'world_scene_place'): 'world_name',
    ('worlds-content-server', 'world'): 'name',
    ('worlds-content-server', 'world_scene'): 'world_name',
    ('worlds-content-server', 'world_scene_place'): 'world_name',
    ('worlds-content-server', 'world_permission'): 'world_name',
}
SCOPED_COMMUNITY_COLUMNS = {
    'communities': 'id',
    'community_bans': 'community_id',
    'community_members': 'community_id',
    'community_places': 'community_id',
}


def extract_sql(step, walk_since, cursor, flagged=True):
    """The walk's one COPY: every row from `cursor` on, in cursor order, in a single snapshot. Text
    format keeps one row per line (newlines in values are escaped), so batches split on lines.

    A trailing flag compares keys in SQL, not as text: `d` repeats the previous row's key, `c` is
    the committed cursor row itself (skipped), `n` is any other row. Unflagged, it reads past
    `cursor` with no flag column.
    """
    extract = extract_text(step)
    cols = ', '.join(f'e.{ident(c)}' for c, _ in step.columns)
    conditions = []
    if step.preserve_worlds:
        column = ident(PRESERVED_WORLD_COLUMNS[step.source, step.name])
        names = ', '.join(literal(name) for name in step.preserve_worlds)
        conditions.append(f'NOT coalesce(lower(btrim(e.{column})) IN ({names}), false)')
    if step.community_ids:
        column = ident(SCOPED_COMMUNITY_COLUMNS[step.name])
        communities = ', '.join(literal(community) for community in step.community_ids)
        conditions.append(f'e.{column} IN ({communities})')
    order = ', '.join(f'e.{ident(c)}' for c in step.cursor)
    key = f'ROW({order})' if len(step.cursor) > 1 else order
    at_cursor = 'false'
    if cursor is not None:
        if len(cursor) != len(step.cursor):
            raise MigrationError(f'{step.source}/{step.name}: stored cursor {cursor} does not match {step.cursor};'
                                 ' rerun with --restart')
        right = ', '.join(literal(v) for v in cursor)
        right = f'ROW({right})' if len(cursor) > 1 else right
        conditions.append(f'{key} {">=" if flagged else ">"} {right}')
        at_cursor = f'{key} = {right}'
    if walk_since is not None:
        conditions.append(f'e.{ident(step.watermark)} >= {literal(walk_since)}::timestamptz')
    where = f' WHERE {" AND ".join(conditions)}' if conditions else ''
    if not flagged:
        return SOURCE_SESSION + f'COPY (SELECT {cols} FROM (\n{extract}\n) AS e{where} ORDER BY {order}) TO STDOUT;\n'
    flag = (f"CASE WHEN row_number() OVER w > 1 AND {key} = lag({key}) OVER w THEN 'd'"
            f" WHEN {at_cursor} THEN 'c' ELSE 'n' END")
    return (SOURCE_SESSION + f'COPY (SELECT {cols}, {flag} FROM (\n{extract}\n) AS e{where}'
            f' WINDOW w AS (ORDER BY {order}) ORDER BY {order}) TO STDOUT;\n')


class ExtractStream:
    """A walk's extract, read once from one psql and cut into batches on the client.

    Every full batch is a prefix of the ordered snapshot, so it can commit while the rest still
    streams; the last (short) batch commits only after psql exits cleanly, so a source failing
    mid-stream never ends a walk early. A repeated key (see `extract_sql`) means it is not unique.
    """

    def __init__(self, step, url, sql, options=()):
        self.step = step
        self.err = tempfile.TemporaryFile()
        try:
            self.proc = subprocess.Popen(psql_args(['-f', '-']), stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                         stderr=self.err, env=connection_env(url, True, options))
        except FileNotFoundError as e:
            self.err.close()
            raise MigrationError('psql is not on PATH') from e
        try:
            self.proc.stdin.write(sql.encode())
            self.proc.stdin.close()
        except BrokenPipeError:
            # psql exited before reading the query (bad credentials, unreachable host).
            try:
                self.finish()
                raise MigrationError(f'psql exited {self.proc.returncode} before reading the extract')
            finally:
                self.__exit__()

    def __enter__(self):
        return self

    def __exit__(self, *_):
        if self.proc.poll() is None:
            self.proc.kill()
        self.proc.wait()
        self.proc.stdout.close()
        self.err.close()

    def finish(self):
        if self.proc.wait() != 0:
            self.err.seek(0)
            raise MigrationError(self.err.read().decode(errors='replace').strip()
                                 or f'psql exited {self.proc.returncode}')

    def take(self, fh, limit):
        """Copies up to `limit` rows (None: all) into `fh`; returns how many."""
        n = 0
        while limit is None or n < limit:
            line = self.proc.stdout.readline()
            if not line or not line.endswith(b'\n'):
                self.finish()
                if line:
                    raise MigrationError(f'{self.step.source}/{self.step.name}: extract ended mid-row')
                break
            tab = line.rindex(b'\t')
            flag = line[tab + 1:-1]
            if flag == b'd':
                raise MigrationError(f'{self.step.source}/{self.step.name}: two extract rows share one cursor'
                                     f' ({", ".join(self.step.cursor)}); the key must be unique')
            if flag == b'c':
                continue
            fh.write(line[:tab] + b'\n')
            n += 1
        return n


def null_check(step):
    cols = ' OR '.join(f'{ident(c)} IS NULL' for c in step.cursor)
    return ('DO $nulls$ BEGIN\n'
            f'  IF EXISTS (SELECT 1 FROM stage WHERE {cols}) THEN\n'
            f"    RAISE EXCEPTION 'a cursor column ({', '.join(step.cursor)}) is null in the extract';\n"
            '  END IF;\n'
            'END $nulls$;')


def camera_extract_sql(step, since, cursor):
    sql = extract_sql(step, since, cursor, flagged=False)
    suffix = 'TO STDOUT;\n'
    assert sql.endswith(suffix)
    return sql[:-len(suffix)] + 'TO STDOUT WITH (FORMAT csv);\n'


CAMERA = 'camera-reel-service'
CAMERA_BATCH = 100
# Pinned uploads share 2 MiB of in-memory multipart data. Allow 4x headroom
# for PostgreSQL JSONB whitespace/numeric rendering in the exported CSV field.
CAMERA_CSV_FIELD_LIMIT = 8 * 1024 * 1024
STORE_LOCK_KEY = 0x53544F52455F4743  # services/catalyst/storage/src/gc.rs


def camera_api_url():
    value = os.environ.get('CAMERA_REEL_IMPORT_API_URL', '')
    parsed = urllib.parse.urlsplit(value)
    if (parsed.scheme not in ('http', 'https') or not parsed.netloc or parsed.query or parsed.fragment
            or parsed.username or parsed.password or '?' in value or '#' in value
            or any(ord(c) < 33 for c in value)):
        raise MigrationError('set CAMERA_REEL_IMPORT_API_URL to the exact literal source and target API base')
    return value


def forum_url():
    """The forum origin builder-server is deployed with (`FORUM_URL`): an imported forum link is kept only
    under it."""
    value = os.environ.get('FORUM_URL', '')
    parsed = urllib.parse.urlsplit(value)
    if (parsed.scheme not in ('http', 'https') or not parsed.netloc or parsed.path or parsed.query
            or parsed.fragment or parsed.username or parsed.password or any(c in value for c in "?#'\\")
            or any(ord(c) < 33 for c in value)):
        raise MigrationError('set FORUM_URL to the forum origin builder-server is deployed with, such as '
                             'https://forum.example.test')
    return value


def camera_rows(data, report=None):
    """Validate canonical source facts without changing opaque metadata or URL bytes."""
    prefix = camera_api_url() + '/api/images/'
    blobs = load_blobs_module()
    with Path(data).open(newline='') as stream:
        reader = csv.reader(stream, strict=True)
        while True:
            # csv's limit is process-global: restore it before validating or
            # yielding each row, including EOF, malformed input and exceptions.
            previous_limit = csv.field_size_limit()
            try:
                csv.field_size_limit(CAMERA_CSV_FIELD_LIMIT)
                try:
                    row = next(reader)
                except StopIteration:
                    return
                except csv.Error as error:
                    raise MigrationError(f'camera CSV record {reader.line_num}: {error}') from error
            finally:
                csv.field_size_limit(previous_limit)
            if len(row) != 7:
                raise MigrationError(f'camera CSV record {reader.line_num}: expected 7 columns, got {len(row)}')
            photo, owner, url, thumbnail, public, metadata, created = row
            reason = None
            if not created or public not in ('t', 'f'):
                reason = 'NULL timestamp or privacy'
            elif not re.fullmatch(r'0x[0-9a-f]{40}', owner):
                reason = 'owner is not a normalized wallet'
            elif not url.startswith(prefix + photo + '-'):
                reason = 'noncanonical image URL or different API origin'
            else:
                filename = url[len(prefix + photo + '-'):]
                if (not filename or not blobs.safe_filename(photo + '-' + filename)
                        or not blobs.safe_filename(photo + '-thumbnail-' + filename)):
                    reason = 'unsupported or ambiguous filename'
                elif thumbnail != prefix + photo + '-thumbnail-' + filename:
                    reason = 'missing or noncanonical thumbnail URL'
            try:
                doc = json.loads(metadata)
                strings = ('userName', 'userAddress', 'dateTime', 'realm', 'placeId')
                valid = (isinstance(doc, dict) and all(isinstance(doc.get(k), str) for k in strings)
                         and doc['userAddress'].lower() == owner
                         and isinstance(doc.get('scene'), dict) and isinstance(doc['scene'].get('name'), str)
                         and isinstance(doc['scene'].get('location'), dict)
                         and all(isinstance(doc['scene']['location'].get(k), str) for k in ('x', 'y'))
                         and isinstance(doc.get('visiblePeople'), list))
                if valid:
                    for person in doc['visiblePeople']:
                        valid = (isinstance(person, dict)
                                 and all(isinstance(person.get(k), str) for k in ('userName', 'userAddress'))
                                 and isinstance(person.get('wearables'), list)
                                 and all(isinstance(w, str) for w in person['wearables'])
                                 and isinstance(person.get('isGuest', False), bool)
                                 and (person.get('isEmoting') is None or isinstance(person['isEmoting'], bool)))
                        if valid and person.get('screenRect') is not None:
                            rect = person['screenRect']
                            valid = (isinstance(rect, dict) and all(
                                isinstance(rect.get(k), (int, float)) and not isinstance(rect.get(k), bool)
                                and abs(rect[k]) <= 3.4028234663852886e38
                                for k in ('x', 'y', 'width', 'height')))
                        if not valid:
                            break
                if not valid:
                    reason = reason or 'metadata cannot decode as Camera Metadata or owner differs'
            except (ValueError, TypeError):
                reason = reason or 'invalid metadata'
            if reason:
                if report is not None:
                    report(photo, reason)
                    continue
                raise MigrationError(f'camera photo {photo}: {reason}; inventory required, no fabricated values')
            yield row, (url[len(prefix):], thumbnail[len(prefix):])


CAMERA_CONTENT_TYPES = frozenset(('image/png', 'image/jpeg'))
CAMERA_METADATA_LINE_BYTES = 4096


def unique_json_fields(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError('duplicate JSON field')
        result[key] = value
    return result


@contextlib.contextmanager
def camera_object_metadata(path, directory, *, allow_unknown=False):
    """Index a literal-key JSONL manifest on disk, with a 2 MiB SQLite page cache."""
    if path is None:
        raise MigrationError('camera blobs require --object-metadata JSONL from the original object snapshot')
    blobs = load_blobs_module()
    path = Path(path)
    database = sqlite3.connect(Path(directory) / 'object-metadata.sqlite')
    try:
        database.execute('PRAGMA cache_size=-2048')
        database.execute('PRAGMA temp_store=FILE')
        database.execute('CREATE TABLE object_metadata (object_key TEXT PRIMARY KEY, content_type TEXT) WITHOUT ROWID')
        try:
            source = blobs.FolderSource(path.parent, exact_names=True)
            with source.open(path.name) as stream, database:
                line_number = 0
                while line := stream.readline(CAMERA_METADATA_LINE_BYTES + 1):
                    line_number += 1
                    if len(line) > CAMERA_METADATA_LINE_BYTES:
                        raise ValueError('record exceeds 4096 bytes')
                    record = json.loads(line, object_pairs_hook=unique_json_fields)
                    if not isinstance(record, dict) or set(record) != {'object_key', 'content_type'}:
                        raise ValueError('expected exactly object_key and content_type')
                    key, mime = record['object_key'], record['content_type']
                    if not isinstance(key, str) or not blobs.safe_filename(key):
                        raise ValueError('unsafe literal object key')
                    if mime not in CAMERA_CONTENT_TYPES and not (allow_unknown and mime is None):
                        raise ValueError('content_type must be image/png or image/jpeg')
                    database.execute('INSERT INTO object_metadata VALUES (?, ?)', (key, mime))
        except (blobs.Missing, OSError) as error:
            raise MigrationError('object metadata must be a readable regular snapshot file, not a symlink') from error
        except (ValueError, TypeError, sqlite3.IntegrityError) as error:
            raise MigrationError(f'object metadata line {line_number}: {error}') from error
        yield database
    finally:
        database.close()


def object_content_type(metadata, key):
    result = metadata.execute('SELECT content_type FROM object_metadata WHERE object_key=?', (key,)).fetchone()
    return result[0] if result else None


def camera_preflight(data, log=print, *, object_metadata=None):
    errors = 0
    def report(photo, reason):
        nonlocal errors
        errors += 1
        log(f'camera photo {photo}: {reason}')
    for row, keys in camera_rows(data, report):
        if object_metadata is not None:
            original, thumbnail = (object_content_type(object_metadata, key) for key in keys)
            if original not in CAMERA_CONTENT_TYPES or thumbnail not in CAMERA_CONTENT_TYPES:
                report(row[0], 'missing original-object MIME metadata; no byte sniffing or defaults')
            elif original != thumbnail:
                report(row[0], 'original and thumbnail object MIME metadata differ')
    if errors:
        raise MigrationError(f'camera preflight rejected {errors} rows; no fabricated values or skipped photos')


def camera_source_preflight(source_url, step, target_url, work_dir=None, timeouts=Timeouts()):
    with tempfile.TemporaryDirectory(prefix='dcl-camera-preflight-', dir=work_dir) as tmp:
        data = Path(tmp) / 'source.csv'
        with data.open('wb') as stream:
            psql(source_url, camera_extract_sql(step, None, None), read_only=True, stdout=stream, options=timeouts.source)
        camera_preflight(data)
        capability = psql(target_url, "SELECT EXISTS (SELECT 1 FROM information_schema.columns WHERE "
                          "table_schema='dcl_migration' AND table_name='blob_inventory' AND column_name='content_type');",
                          read_only=True, options=timeouts.target).strip()
        if capability != 't':
            raise MigrationError('Camera MIME inventory absent; run blobs camera-reel-service with --object-metadata first')
        inventory = Path(tmp) / 'inventory.jsonl'
        # Read-only: absence of the additive bookkeeping field requires a fresh
        # explicit blob+metadata copy, never a guessed header during run.
        with inventory.open('wb') as stream:
            psql(target_url, "SELECT json_build_object('object_key', object_key, 'content_type', content_type) "
                 "FROM dcl_migration.blob_inventory WHERE source='camera-reel-service';",
                 read_only=True, stdout=stream, options=timeouts.target)
        with camera_object_metadata(inventory, tmp, allow_unknown=True) as metadata:
            camera_preflight(data, object_metadata=metadata)


def camera_publication(store, inventory):
    """psql client-side file validation while its transaction holds the shared GC lock."""
    prefix = camera_api_url() + '/api/images/'
    command = shlex.join([sys.executable, str(HERE / 'blobs.py'), 'verify-publication',
                          str(inventory), *store.verify_args()])
    query = ("SELECT DISTINCT b.hash, b.size FROM stage s JOIN dcl_migration.blob_inventory b"
             " ON b.source = 'camera-reel-service' AND b.object_key IN"
             f" (substring(s.url FROM {len(prefix) + 1}), substring(s.thumbnail_url FROM {len(prefix) + 1}))")
    return [f'SELECT pg_advisory_xact_lock_shared({STORE_LOCK_KEY});',
            f"\\copy ({query}) TO {psql_path(inventory)} WITH (FORMAT csv)",
            'CREATE TEMP TABLE camera_verified (hash text, size bigint) ON COMMIT DROP;',
            f"\\copy camera_verified FROM PROGRAM {literal(command)} WITH (FORMAT csv)",
            'DROP TABLE camera_verified;']


def item_files_presence(store, inventory):
    """psql lines that take the shared GC lock, then check that every file the batch's items name
    (their contents and videos, but for those recorded missing) is in the store at its recorded
    size. The lock is held until the batch commits its `uploaded_contents` rows, which the
    collector counts, so a GC can no longer remove a copied file the batch is about to reference."""
    command = shlex.join([sys.executable, str(HERE / 'blobs.py'), 'verify-presence',
                          str(inventory), *store.verify_args()])
    query = ("SELECT DISTINCT b.hash, b.size FROM dcl_migration.blob_inventory b"
             " WHERE b.source = 'builder-server' AND b.object_key IN (SELECT hash FROM stage UNION"
             " SELECT i.video FROM builder.items i WHERE i.id IN (SELECT item_id FROM stage) AND i.video IS NOT NULL)"
             " AND NOT EXISTS (SELECT 1 FROM dcl_migration.blob_missing m"
             " WHERE m.source = b.source AND m.object_key = b.object_key)")
    return [f'SELECT pg_advisory_xact_lock_shared({STORE_LOCK_KEY});',
            f"\\copy ({query}) TO {psql_path(inventory)} WITH (FORMAT csv)",
            'CREATE TEMP TABLE item_files_present (hash text, size bigint) ON COMMIT DROP;',
            f"\\copy item_files_present FROM PROGRAM {literal(command)} WITH (FORMAT csv)",
            'DROP TABLE item_files_present;']


def step_vars(step, dry_run):
    variables = [f'\\set source {literal(step.source)}', f'\\set step {literal(step.name)}',
                 f"\\set dry_run {'true' if dry_run else 'false'}",
                 f"SELECT set_config('dcl_migration.allow_empty', '{'on' if step.allow_empty else 'off'}', false)"
                 ' \\g /dev/null']
    if step.source == CAMERA:
        variables.append(f'\\set camera_api_url {literal(camera_api_url())}')
    if step.source == 'builder-server' and step.name == 'collection':
        variables.append(f'\\set forum_url {literal(forum_url())}')
    if step.source == 'builder-server':
        variables.append(f"SELECT set_config('dcl_migration.keep_node_rows', '{'on' if step.keep_node_rows else 'off'}',"
                         " false) \\g /dev/null")
        if step.keep_node_rows:
            # A dry run's DDL raises the level to warning; a rehearsal shows what it would keep and delete.
            variables.append('SET client_min_messages = notice;')
    if (step.source, step.name) == ('worlds-content-server', 'world_permission'):
        value = literal(json.dumps(step.preserve_worlds))
        variables.append(f"SELECT set_config('dcl_migration.preserve_worlds', {value}, false) \\g /dev/null")
    if (step.source, step.name) == ('social-service-ea', 'community_members'):
        value = literal(json.dumps(step.community_ids) if step.community_ids else '')
        variables.append(f"SELECT set_config('dcl_migration.community_ids', {value}, false) \\g /dev/null")
    return variables


def builder_checks(step, first):
    """The lines a builder-server load runs after: its shared fingerprints and, on a step's first batch,
    the refusal of a node holding builder rows the import did not leave there."""
    if step.source != 'builder-server':
        return []
    here = step.load.parent
    return [f'\\i {psql_path(here / "fingerprint.sql")}'] + ([f'\\i {psql_path(here / "node_untouched.sql")}'] if first else [])


def batch_script(step, walk, *, batch_size, expected, publication=(), dry=False, first=False):
    """The target-side script of one batch; the batch's CSV arrives on psql's stdin.

    `expected` is the checkpoint row this batch must find, (cursor, walk_started_at), or None
    for no row: a run that finds anything else stops instead of overwriting another run's work.
    """
    defs = ', '.join(f'{ident(c)} {t}' for c, t in step.columns)
    col_list = ', '.join(ident(c) for c, _ in step.columns)
    last_cursor = ', '.join(f'{ident(c)}::text' for c in step.cursor)
    src, name = literal(step.source), literal(step.checkpoint_name)
    lines = ['\\set ON_ERROR_STOP 1', *step_vars(step, dry), "\\set batch_cursor ''", 'BEGIN;']
    if dry:
        lines.append(CHECKPOINT_DDL)
    if expected is None:
        found = 'NOT EXISTS (SELECT 1 FROM dcl_migration.checkpoint WHERE source = {0} AND step = {1})'
    else:
        cursor = literal(json.dumps(expected[0])) + '::jsonb' if expected[0] is not None else 'NULL'
        found = ('EXISTS (SELECT 1 FROM dcl_migration.checkpoint WHERE source = {0} AND step = {1}'
                 f' AND cursor IS NOT DISTINCT FROM {cursor}'
                 f' AND walk_started_at = {literal(expected[1])}::timestamptz)')
    lines += [
        f"SELECT pg_advisory_xact_lock(hashtextextended('dcl_migration:' || {src} || ':' || {literal(step.name)}, 0)) \\g /dev/null",
        'DO $guard$ BEGIN\n'
        f'  IF NOT {found.format(src, name)} THEN\n'
        f"    RAISE EXCEPTION 'checkpoint of %/% changed under this run; is another run active?', {src}, {name};\n"
        '  END IF;\n'
        'END $guard$;',
    ]
    lines += [
        f'CREATE TEMP TABLE stage ({defs}, _ord bigint GENERATED ALWAYS AS IDENTITY) ON COMMIT DROP;',
        f'\\copy stage ({col_list}) FROM pstdin' + (' WITH (FORMAT csv)' if step.source == CAMERA else ''),
        null_check(step),
        "SELECT '@@rows', count(*) FROM stage;",
        f"SELECT COALESCE((SELECT json_build_array({last_cursor})::text FROM stage ORDER BY _ord DESC LIMIT 1), '')"
        ' AS batch_cursor \\gset',
        "\\echo '@@cursor' :batch_cursor",
        'ALTER TABLE stage DROP COLUMN _ord;',
        *publication,
        *builder_checks(step, first),
        "\\echo '@@load'",
        f'\\i {psql_path(step.load)}',
        "\\echo '@@loaded'",
    ]
    if not dry:
        lines.append(checkpoint_upsert(step, walk, batch_size, first_batch=expected is None or walk.fresh))
    lines.append('ROLLBACK;' if dry else 'COMMIT;')
    return '\n'.join(lines) + '\n'


def checkpoint_upsert(step, walk, batch_size, first_batch):
    """Records the batch staged in `stage` (its last cursor is :'batch_cursor')."""
    src, name = literal(step.source), literal(step.checkpoint_name)
    since = f'{literal(walk.since)}::timestamptz' if walk.since else 'NULL'
    started = f'{literal(walk.started_at)}::timestamptz'
    prior = literal(json.dumps(walk.cursor)) + '::jsonb' if walk.cursor is not None else 'NULL'
    rows = '(SELECT count(*) FROM stage)'
    done = 'true' if batch_size is None else f'({rows} < {int(batch_size)})'
    walk_rows = 'EXCLUDED.walk_rows' if first_batch else 'c.walk_rows + EXCLUDED.walk_rows'
    return f"""INSERT INTO dcl_migration.checkpoint AS c
  (source, step, since, cursor, walk_started_at, walk_rows, completed_at, last_completed_walk_started_at,
   total_rows, updated_at)
SELECT {src}, {name}, {since}, COALESCE(NULLIF(:'batch_cursor', '')::jsonb, {prior}), {started}, {rows},
       CASE WHEN {done} THEN now() END, CASE WHEN {done} THEN {started} END, {rows}, now()
ON CONFLICT (source, step) DO UPDATE SET
  since = EXCLUDED.since,
  cursor = EXCLUDED.cursor,
  walk_started_at = EXCLUDED.walk_started_at,
  walk_rows = {walk_rows},
  completed_at = EXCLUDED.completed_at,
  last_completed_walk_started_at = COALESCE(EXCLUDED.last_completed_walk_started_at,
                                            c.last_completed_walk_started_at),
  total_rows = c.total_rows + EXCLUDED.total_rows,
  updated_at = now();"""


def parse_batch_output(out):
    rows, cursor, tags, in_load = 0, None, [], False
    for line in out.splitlines():
        if line.startswith('@@rows\t'):
            rows = int(line.split('\t', 1)[1])
        elif line == '@@cursor' or line.startswith('@@cursor '):
            value = line[len('@@cursor'):].strip()
            cursor = json.loads(value) if value else None
        elif line == '@@load':
            in_load = True
        elif line == '@@loaded':
            in_load = False
        elif in_load and re.match(r'^(INSERT \d+ \d+|UPDATE \d+|DELETE \d+|MERGE \d+)$', line):
            tags.append(line)
    return rows, cursor, tags


def summarize_tags(tags):
    totals = {}
    for tag in tags:
        verb, *nums = tag.split()
        totals[verb] = totals.get(verb, 0) + int(nums[-1])
    labels = {'INSERT': 'inserted or upserted', 'UPDATE': 'updated', 'DELETE': 'deleted', 'MERGE': 'merged'}
    return ', '.join(f'{labels[v]} {n}' for v, n in totals.items()) or 'no writes'


def source_now(source_url):
    return psql(source_url, 'SELECT now();\n', read_only=True).strip()


def run_step(step, source_url, target_url, walk, checkpoint, *, batch_size, log, store=None, dry=False,
             work_dir=None, timeouts=Timeouts()):
    """One source snapshot per walk, then bounded atomic target batches."""
    if step.whole:
        batch_size = None
    step = without_missing_source(step, source_url)
    camera = step.source == CAMERA
    if camera:
        if store is None:
            raise MigrationError('camera import requires access to the target blob root')
        batch_size = min(batch_size, CAMERA_BATCH)
    started_at = walk.started_at or iso(parse_timestamp(source_now(source_url)))
    walk = dataclasses.replace(walk, started_at=started_at)
    expected = (checkpoint.cursor, checkpoint.walk_started_at) if checkpoint else None
    cursor, rows_total, batch_no, tag_totals = walk.cursor, walk.rows, 0, []
    with tempfile.TemporaryDirectory(prefix='dcl-migration-', dir=work_dir) as tmp, contextlib.ExitStack() as stack:
        data, script = Path(tmp) / 'batch.data', Path(tmp) / 'batch.sql'
        if camera:
            snapshot = Path(tmp) / 'source.csv'
            with snapshot.open('wb') as fh:
                psql(source_url, camera_extract_sql(step, walk.since, walk.cursor), read_only=True,
                     stdout=fh, options=timeouts.source)
            records = camera_rows(snapshot)
            previous = None
        else:
            stream = stack.enter_context(ExtractStream(step, source_url,
                                         extract_sql(step, walk.since, walk.cursor), timeouts.source))
        while True:
            batch_no += 1
            batch_walk = dataclasses.replace(walk, cursor=cursor, fresh=walk.fresh and batch_no == 1)
            publication = ()
            if camera:
                with data.open('w', newline='') as fh:
                    writer = csv.writer(fh)
                    for row, _ in itertools.islice(records, batch_size):
                        if row[0] == previous:
                            raise MigrationError('camera-reel-service/image: two extract rows share one cursor (id)')
                        previous = row[0]
                        writer.writerow(row)
                publication = camera_publication(store, Path(tmp) / 'verify.csv')
            else:
                with data.open('wb') as fh:
                    stream.take(fh, batch_size)
                if store is not None and not dry and step.name in BLOB_SETS.get(step.source, {}).get('steps', ()) \
                        and BLOB_SETS[step.source].get('tree') == 'item-files':
                    publication = item_files_presence(store, Path(tmp) / 'present.csv')
            script.write_text(batch_script(step, batch_walk, batch_size=batch_size, expected=expected,
                                           publication=publication, dry=dry, first=batch_no == 1))
            with data.open('rb') as fh:
                out = psql(target_url, None, stdin=fh, extra=['-f', str(script)], options=timeouts.target)
            rows, last, tags = parse_batch_output(out)
            tag_totals += tags
            rows_total += rows
            if last is not None:
                cursor = last
            if not dry:
                expected = (cursor, started_at)
            log(f'    batch {batch_no}: {rows} rows ({summarize_tags(tags)})'
                + (f', cursor {json.dumps(cursor)}' if cursor else ''))
            if batch_size is None or rows < batch_size:
                return rows_total, summarize_tags(tag_totals)


def dry_run(plans, target_url, log, work_dir=None, timeouts=Timeouts()):
    """Loads every planned step in one target transaction and rolls it back, so a step (or a source
    named in `after`) sees the rows the steps before it would have written. Extracts are whole
    walks, staged on disk first; `--batch-size` does not apply."""
    with tempfile.TemporaryDirectory(prefix='dcl-migration-dry-', dir=work_dir) as tmp:
        lines = ['\\set ON_ERROR_STOP 1', 'BEGIN;', CHECKPOINT_DDL.strip()]
        for index, (step, source_url, walk) in enumerate(plans):
            step = without_missing_source(step, source_url)
            data = Path(tmp) / f'{index}.tsv'
            with data.open('wb') as fh, \
                    ExtractStream(step, source_url, extract_sql(step, walk.since, walk.cursor), timeouts.source) as stream:
                stream.take(fh, None)
            defs = ', '.join(f'{ident(c)} {t}' for c, t in step.columns)
            col_list = ', '.join(ident(c) for c, _ in step.columns)
            lines += [
                *step_vars(step, True),
                f"\\echo '@@step' {step.source}/{step.name}",
                f'CREATE TEMP TABLE stage ({defs});',
                f'\\copy stage ({col_list}) FROM {psql_path(data)}',
                null_check(step),
                "SELECT '@@rows', count(*) FROM stage;",
                *builder_checks(step, True),
                "\\echo '@@load'",
                f'\\i {psql_path(step.load)}',
                "\\echo '@@loaded'",
                'DROP TABLE stage;',
            ]
        lines.append('ROLLBACK;')
        script = Path(tmp) / 'dry-run.sql'
        script.write_text('\n'.join(lines) + '\n')
        out = psql(target_url, None, stdin=subprocess.DEVNULL, extra=['-f', str(script)], options=timeouts.target)
    segments, current = {}, None
    for line in out.splitlines():
        if line.startswith('@@step '):
            current = line.split(' ', 1)[1]
            segments[current] = []
        elif current:
            segments[current].append(line)
    for step, _, walk in plans:
        key = f'{step.source}/{step.name}'
        rows, _, tags = parse_batch_output('\n'.join(segments.get(key, [])))
        log(f'  {key}: {walk.reason}: {rows} rows ({summarize_tags(tags)}, rolled back)')


# Financial state is imported only by explicitly naming its source. The
# guard must accompany any selected financial step, even with --step.
EXCLUDED_FROM_ALL = {'credits-server', 'shop-server', 'marketplace-server', 'marketplace-favorites-server'}
CUTOVER_STEPS = {
    'credits-server': {'cutover_guard', 'wallet', 'wallet_flag', 'purchase', 'card_dispute', 'ledger'},
    'shop-server': {'treasury_guard', 'treasury_ledger', 'treasury_pending_refill'},
}
CUTOVER_GUARDS = {'credits-server': 'cutover_guard', 'shop-server': 'treasury_guard'}


def run_sources(sources, names, steps=None):
    selected = ordered(sources, names)
    if names == ['all']:
        selected = [src for src in selected if src.name not in EXCLUDED_FROM_ALL]
    unknown = set(steps or []) - {step.name for src in selected for step in src.steps}
    if unknown:
        raise MigrationError(f'unknown or excluded step(s): {", ".join(sorted(unknown))};'
                             ' cutover steps require an explicit source, not `all`')
    if steps:
        filtered = []
        for src in selected:
            wanted = set(steps)
            if wanted & CUTOVER_STEPS.get(src.name, set()):
                wanted.add(CUTOVER_GUARDS[src.name])
            filtered.append(dataclasses.replace(src, steps=[step for step in src.steps if step.name in wanted]))
        selected = [src for src in filtered if src.steps]
    return selected


# ── commands ────────────────────────────────────────────────────────────────

def ensure_checkpoint_table(target_url):
    psql(target_url, CHECKPOINT_DDL)


def cmd_list(args, sources):
    for source in ordered(sources, ['all']):
        configured = 'set' if os.environ.get(source.database_env) else 'unset'
        after = f' (after {", ".join(source.after)})' if source.after else ''
        print(f'{source.name}{after}: {source.repository} @ {source.revision[:12] or "?"}'
              f' [{source.database_env} {configured}]')
        for step in source.steps:
            mode = (f'watermark {step.watermark}' if step.watermark
                    else 'whole set, one batch' if step.whole else 'full re-scan')
            cutover = ' [cutover only; excluded from run all]' if source.name in EXCLUDED_FROM_ALL else ''
            print(f'  {step.name}: {", ".join(step.targets)} (key {", ".join(step.key)}; {mode}){cutover}')
    return 0


def cmd_check(args, sources):
    selected = ordered(sources, args.sources or ['all'])
    target_url = os.environ.get(args.target_env)
    failures = 0
    for source in selected:
        source_url = os.environ.get(source.database_env)
        for step in source.steps:
            where = f'{source.name}/{step.name}'
            if source_url:
                try:
                    extract = extract_text(without_missing_source(step, source_url))
                    out = psql(source_url, f'{extract} \\gdesc\n', read_only=True)
                    got = [line.split('\t')[0] for line in out.splitlines() if line]
                    want = [c for c, _ in step.columns]
                    if got != want:
                        raise MigrationError(f'extract returns {got}, manifest declares {want}')
                    print(f'ok   {where}: extract matches columns')
                except MigrationError as e:
                    failures += 1
                    print(f'FAIL {where}: extract: {e}')
            else:
                print(f'skip {where}: extract ({source.database_env} unset)')
            if target_url:
                try:
                    defs = ', '.join(f'{ident(c)} {t}' for c, t in step.columns)
                    psql(target_url, f'BEGIN;\n{CHECKPOINT_DDL}\n' + '\n'.join(step_vars(step, True))
                         + f'\nCREATE TEMP TABLE stage ({defs});\n'
                         + ''.join(line + '\n' for line in builder_checks(step, True))
                         + f'\\i {psql_path(step.load)}\nROLLBACK;\n')
                    print(f'ok   {where}: load runs on an empty stage')
                except MigrationError as e:
                    failures += 1
                    print(f'FAIL {where}: load: {e}')
            else:
                print(f'skip {where}: load ({args.target_env} unset)')
    print(f'{len(selected)} source(s) checked, {failures} failure(s)')
    return 1 if failures else 0


def read_world_name_export(path, option):
    try:
        names = json.loads(Path(path).read_text())
    except (OSError, ValueError) as error:
        raise MigrationError(f'cannot read {option} export: {error}') from error
    if not isinstance(names, list) or any(not isinstance(name, str) or ',' in name for name in names):
        raise MigrationError(f'{option} must be a JSON array with one world name per entry')
    return {name.strip().lower() for name in names if name.strip()}


def validate_worlds_blocked_names(source_path, target_path=None):
    if source_path is None:
        raise MigrationError('worlds-content-server requires --worlds-blocked-names: export BLOCKED_WORLD_NAMES as a JSON array (including [] when empty)')
    source = read_world_name_export(source_path, '--worlds-blocked-names')
    if target_path is None:
        if source:
            raise MigrationError('a nonempty source BLOCKED_WORLD_NAMES requires --target-worlds-blocked-names from the running target')
        return
    target = read_world_name_export(target_path, '--target-worlds-blocked-names')
    missing = source - target
    if missing:
        raise MigrationError(f'target BLOCKED_WORLD_NAMES omits {len(missing)} source exact-name blocks; configure the target before importing')


def read_community_ids(path):
    try:
        values = json.loads(path.read_text())
        if not isinstance(values, list) or not values or any(not isinstance(value, str) for value in values):
            raise ValueError('expected a nonempty JSON array of UUIDs')
        return tuple(sorted({str(uuid.UUID(value)) for value in values}))
    except (OSError, ValueError) as error:
        raise MigrationError('--community-ids requires a nonempty JSON array of valid community UUIDs') from error


def completed(source, checkpoints):
    """Whether every step of `source` has completed a walk on this target."""
    return source is not None and all(
        (cp := checkpoints.get((source.name, step.name))) and (cp.last_completed_walk_started_at or cp.completed_at)
        for step in source.steps)


def allow_empty_steps(selected, names):
    """Marks the named `source/step`s so their empty-upstream guard lets an empty set through."""
    wanted = set(names or [])
    known = {f'{step.source}/{step.name}' for src in selected for step in src.steps}
    unknown = wanted - known
    if unknown:
        raise MigrationError(f'--allow-empty names no selected step: {", ".join(sorted(unknown))}'
                             ' (use <source>/<step>)')
    return [dataclasses.replace(src, steps=[dataclasses.replace(step, allow_empty=True)
                                            if f'{step.source}/{step.name}' in wanted else step
                                            for step in src.steps])
            for src in selected]


def cmd_run(args, sources):
    selected = allow_empty_steps(run_sources(sources, args.sources, args.step), args.allow_empty)
    if args.sources == ['all']:
        print('run all: excluding credits-server, shop-server and both marketplace sources; explicitly name the source at cutover',
              flush=True)
    if any(source.name == 'worlds-content-server' and os.environ.get(source.database_env)
           for source in selected):
        validate_worlds_blocked_names(args.worlds_blocked_names, args.target_worlds_blocked_names)
    preserve_worlds = ()
    if args.worlds_preserve_target_names is not None:
        preserve_worlds = tuple(sorted(read_world_name_export(args.worlds_preserve_target_names,
                                                             '--worlds-preserve-target-names')))
    community_ids = ()
    if args.community_ids is not None:
        social = next((src for src in selected if src.name == 'social-service-ea'), None)
        if social is None or any(step.name not in SCOPED_COMMUNITY_COLUMNS for step in social.steps):
            raise MigrationError('--community-ids requires explicit community steps from social-service-ea')
        community_ids = read_community_ids(args.community_ids)
    if args.keep_node_rows and not any(source.name == 'builder-server' for source in selected):
        raise MigrationError('--keep-node-rows applies only to a run of builder-server')
    timeouts = Timeouts(int(args.lock_timeout.total_seconds() * 1000),
                        int(args.statement_timeout.total_seconds() * 1000))
    for source in selected:
        if source.name == CAMERA and os.environ.get(source.database_env):
            camera_source_preflight(database_url(source.database_env), source.steps[0], database_url(args.target_env),
                                    args.work_dir, timeouts)
    target_url = database_url(args.target_env)
    missing = [s.database_env for s in selected if not os.environ.get(s.database_env)]
    if missing and not args.skip_unconfigured:
        raise MigrationError(f'unset: {", ".join(missing)} (or pass --skip-unconfigured)')
    since = None
    if args.since and args.since != 'last':
        since = iso(parse_timestamp(args.since))
    if not args.dry_run:
        ensure_checkpoint_table(target_url)
    checkpoints = read_checkpoints(target_url)
    if args.worlds_preserve_target_names is None and any(
        (source.name, step.name) in PRESERVED_WORLD_COLUMNS
        for source in selected if os.environ.get(source.database_env) for step in source.steps
    ) and any(
        '@' in step and (source, step.split('@', 1)[0]) in PRESERVED_WORLD_COLUMNS
        for source, step in checkpoints
    ):
        raise MigrationError('target has a scoped Places or Worlds checkpoint; pass --worlds-preserve-target-names')
    log = lambda line: print(line, flush=True)  # noqa: E731
    plans, running = [], set()
    for source in selected:
        if not os.environ.get(source.database_env):
            log(f'{source.name}: skipped ({source.database_env} unset)')
            continue
        pending = [dep for dep in source.after if dep not in running and not completed(sources.get(dep), checkpoints)]
        if pending:
            raise MigrationError(f'{source.name} runs after {", ".join(pending)}, which has not completed a run;'
                                 ' run it first or in the same run')
        running.add(source.name)
        source_url = database_url(source.database_env)
        floor = None
        if source.shared_window:
            # every step of the manifest, also those --step leaves out
            watermarked = {st.checkpoint_name for st in sources[source.name].steps if st.watermark}
            marks = [cp.last_completed_walk_started_at for (src, name), cp in checkpoints.items()
                     if src == source.name and name in watermarked and cp.last_completed_walk_started_at]
            floor = min(marks, key=parse_timestamp) if marks else None
        for step in source.steps:
            if preserve_worlds and (step.source, step.name) in PRESERVED_WORLD_COLUMNS:
                step = dataclasses.replace(step, preserve_worlds=preserve_worlds)
            if community_ids and source.name == 'social-service-ea':
                step = dataclasses.replace(step, community_ids=community_ids)
            if args.keep_node_rows and source.name == 'builder-server':
                step = dataclasses.replace(step, keep_node_rows=True)
            walk = plan_walk(step, checkpoints.get((source.name, step.checkpoint_name)), since=since,
                             since_last=args.since == 'last', overlap=args.overlap, restart=args.restart,
                             floor=floor)
            plans.append((step, source_url, walk))
    # Sources whose loaded rows name blobs end with the --verify check: a store GC'd or copied
    # into the wrong root since `blobs` fails the run instead of serving missing files.
    verify = sorted({step.source for step, _, _ in plans
                     if step.name in BLOB_SETS.get(step.source, {}).get('steps', ())})
    stores = {}
    if verify and (not args.dry_run or any(step.source == CAMERA for step, _, _ in plans)):
        stores = {name: blob_store(name, args) for name in verify}
    if 'shop-server' in verify and not args.dry_run:
        log('shop-server: checking pictures before any import step commits')
        if verify_shop_pictures(stores['shop-server'], target_url, log):
            raise MigrationError('shop-server: missing or corrupt pictures; re-run `blobs shop-server` '
                                 'before importing (no import steps were run)')
    if args.dry_run:
        for step, source_url, walk in plans:
            if step.source == CAMERA:
                run_step(step, source_url, target_url, walk, checkpoints.get((step.source, step.checkpoint_name)),
                         batch_size=args.batch_size, log=log, store=stores.get(step.source), dry=True, work_dir=args.work_dir, timeouts=timeouts)
        other = [plan for plan in plans if plan[0].source != CAMERA]
        if other or not plans:
            log('dry run (one transaction, rolled back):')
            dry_run(other, target_url, log, args.work_dir, timeouts)
    else:
        current = None
        for step, source_url, walk in plans:
            if step.source != current:
                current = step.source
                log(f'{current}:')
            log(f'  {step.name}: {walk.reason}')
            rows, writes = run_step(step, source_url, target_url, walk,
                                    checkpoints.get((step.source, step.checkpoint_name)), batch_size=args.batch_size, log=log,
                                    store=stores.get(step.source), work_dir=args.work_dir, timeouts=timeouts)
            log(f'  {step.name}: done, {rows} rows in this walk; {writes}')
        for name in verify:
            if name == CAMERA:
                continue  # Each bounded Camera batch was hash-verified before publication.
            log(f'{name}: checking that the store holds every imported blob')
            # Objects upstream itself lost are served as missing, as upstream did.
            failed = (verify_shop_pictures(stores[name], target_url, log) if name == 'shop-server' else
                      verify_blobs(name, stores[name], target_url, log, recorded_missing(name, target_url)))
            if failed:
                problem = 'missing or corrupt' if name == 'shop-server' else 'missing'
                raise MigrationError(f'{name}: imported rows name blobs {problem} from {stores[name].contents};'
                                     ' re-run `blobs` (and never run the storage GC between `blobs` and `run`)')
    return 0


def cmd_status(args, sources):
    target_url = database_url(args.target_env)
    checkpoints = read_checkpoints(target_url)
    for source in ordered(sources, args.sources or ['all']):
        for step in source.steps:
            matching = [(name, cp) for (src, name), cp in checkpoints.items()
                        if src == source.name and (name == step.name or name.startswith(step.name + '@'))]
            if not matching:
                print(f'{source.name}/{step.name}: never run')
            for name, cp in sorted(matching):
                state = f'complete at {cp.completed_at}' if cp.completed_at else 'interrupted'
                since = f', since {cp.since}' if cp.since else ''
                print(f'{source.name}/{name}: {state}; walk started {cp.walk_started_at}{since},'
                      f' {cp.walk_rows} rows this walk, {cp.total_rows} rows loaded in all,'
                      f' cursor {json.dumps(cp.cursor)}')
    return 0


# ── blobs ───────────────────────────────────────────────────────────────────

def load_blobs_module():
    # Cached, so every caller sees one module and one set of its classes.
    module = sys.modules.get('dcl_migration_blobs')
    if module is None:
        spec = importlib.util.spec_from_file_location('dcl_migration_blobs', HERE / 'blobs.py')
        module = importlib.util.module_from_spec(spec)
        sys.modules['dcl_migration_blobs'] = module
        try:
            spec.loader.exec_module(module)
        except BaseException:
            del sys.modules['dcl_migration_blobs']
            raise
    return module


# Per source: the upstream object keys its imported rows name (on the source), the (owner, key)
# pairs its imported rows name now (on the target), for --verify, and the steps whose rows name
# blobs (a `run` of one of them ends with the --verify check). Output is hex-encoded so a key
# holding a line or field separator stays one value.
BLOB_SETS = {
    'shop-server': {
        'target': "SELECT encode(convert_to(hash, 'UTF8'), 'hex'), encode(convert_to(blob_cid, 'UTF8'), 'hex') "
                  "FROM shop.outfit_thumbnails UNION SELECT encode(convert_to(object_key, 'UTF8'), 'hex'), "
                  "encode(convert_to(hash, 'UTF8'), 'hex') FROM dcl_migration.blob_inventory WHERE source = 'shop-server'",
        'steps': {'outfit_thumbnail', 'outfit'},
    },
    CAMERA: {
        'target': "SELECT encode(convert_to(id::text, 'UTF8'), 'hex'), encode(convert_to(h, 'UTF8'), 'hex') "
                  "FROM camera_reel.images CROSS JOIN LATERAL (VALUES (image_hash), (thumbnail_hash)) b(h)",
        'steps': {'image'},
    },
    'worlds-content-server': {
        'source': """
SELECT encode(convert_to(k, 'UTF8'), 'hex') FROM (
    SELECT DISTINCT k FROM (
        SELECT entity_id::text AS k FROM world_scenes WHERE status = 'DEPLOYED'
        UNION ALL
        SELECT c->>'hash' FROM world_scenes s
        CROSS JOIN LATERAL jsonb_array_elements(CASE WHEN jsonb_typeof(s.entity::jsonb->'content') = 'array'
                                                     THEN s.entity::jsonb->'content' ELSE '[]'::jsonb END) c
        WHERE s.status = 'DEPLOYED'
        UNION ALL
        SELECT thumbnail_hash::text FROM worlds WHERE coalesce(thumbnail_hash::text, '') <> ''
    ) x WHERE coalesce(k, '') <> ''
) y ORDER BY k""",
        'target': """
SELECT encode(convert_to(o, 'UTF8'), 'hex'), encode(convert_to(k, 'UTF8'), 'hex') FROM (
    SELECT ws.world_name || '/' || ws.entity_id AS o, h.k
    FROM worlds.world_scenes ws
    CROSS JOIN LATERAL (
        SELECT ws.entity_id
        UNION
        SELECT c->>'hash' FROM jsonb_array_elements(CASE WHEN jsonb_typeof(ws.entity->'content') = 'array'
                                                         THEN ws.entity->'content' ELSE '[]'::jsonb END) c
    ) h(k)
    WHERE ws.mirror_source IS NULL AND coalesce(h.k, '') <> ''
    UNION ALL
    SELECT name || ' (thumbnail)', thumbnail_hash FROM worlds.worlds
    WHERE mirror_source IS NULL AND coalesce(thumbnail_hash, '') <> ''
    UNION ALL
    SELECT legacy_sha256 || ' (legacy thumbnail)', blob_cid FROM worlds.thumbnail_aliases
    WHERE mirror_expires_at IS NULL
) x ORDER BY o, k""",
        'steps': {'world', 'world_scene'},
    },
    'builder-server': {
        'source': """
SELECT encode(convert_to(k, 'UTF8'), 'hex') FROM (
    SELECT DISTINCT k FROM (
        SELECT f.value AS k FROM items i
        CROSS JOIN LATERAL json_each_text(CASE WHEN json_typeof(i.contents) = 'object' THEN i.contents ELSE '{}'::json END) f
        UNION ALL
        SELECT NULLIF(video, 'video.mp4') FROM items
    ) x WHERE coalesce(k, '') <> ''
) y ORDER BY k""",
        # A node that keeps its own rows (`run --keep-node-rows`) names files uploaded on it too: only
        # the rows the ledger records as the import's are checked there.
        'target': """
WITH node AS (SELECT EXISTS (SELECT 1 FROM dcl_migration.builder_imported WHERE adopted) AS kept)
SELECT encode(convert_to(o, 'UTF8'), 'hex'), encode(convert_to(k, 'UTF8'), 'hex') FROM (
    SELECT c.item_id || '/' || c.file AS o, c.hash AS k FROM builder.item_contents c
    WHERE NOT (SELECT kept FROM node) OR EXISTS (SELECT 1 FROM dcl_migration.builder_imported m
        WHERE m.step = 'item_content' AND m.id = c.item_id || ':' || c.file AND NOT m.adopted)
    UNION ALL
    SELECT i.id || ' (video)', i.video FROM builder.items i
    WHERE coalesce(i.video, '') <> '' AND (NOT (SELECT kept FROM node) OR EXISTS (
        SELECT 1 FROM dcl_migration.builder_imported m WHERE m.step = 'item' AND m.id = i.id::text AND NOT m.adopted))
) x ORDER BY o, k""",
        'steps': {'item_content'},
        'tree': 'item-files',
        's3_prefix': 'contents/',
        'from_url': True,
        'verify_bytes': True,
        'corrupt_named_by': """
SELECT encode(convert_to(k, 'UTF8'), 'hex'), encode(convert_to(id::text, 'UTF8'), 'hex') FROM (
    SELECT f.value AS k, i.id FROM items i
    CROSS JOIN LATERAL json_each_text(CASE WHEN json_typeof(i.contents) = 'object' THEN i.contents ELSE '{{}}'::json END) f
    UNION
    SELECT video, id FROM items
) x WHERE k = ANY({keys}) ORDER BY k, id""",
    },
}
# The sets `cmd_blobs`' own copy serves; Shop and Camera copy through their own commands.
GENERIC_BLOB_SETS = frozenset(BLOB_SETS) - {'shop-server', CAMERA}
RECORD_BATCH = 1000


def hex_rows(out, width):
    """psql rows of hex-encoded columns, decoded."""
    rows = []
    for line in out.splitlines():
        if line:
            fields = line.split('\t')
            if len(fields) != width:
                raise MigrationError(f'unexpected psql row with {len(fields)} fields')
            rows.append([bytes.fromhex(f).decode() for f in fields])
    return rows


def blob_store(source, args, blobs=None):
    """The store a source's blobs go to: the item-files tree (`item_files_store`) for a set that
    names it, else the content tree (`content_store`)."""
    if BLOB_SETS.get(source, {}).get('tree') == 'item-files':
        return item_files_store(args, blobs)
    return content_store(args, blobs)


def storage_root(args):
    root = getattr(args, 'to', None) or getattr(args, 'storage_root', None) or os.environ.get('STORAGE_ROOT_FOLDER')
    if not root:
        raise MigrationError('pass the node\'s content directory (--content-dir) or storage root (--to for blobs,'
                             ' --storage-root for run), or set STORAGE_CONTENT_DIR or STORAGE_ROOT_FOLDER')
    return Path(root)


def content_store(args, blobs=None):
    """The node's content tree, the one every blob copy, `--verify`, Camera publication check and
    `run`'s closing check opens. `--content-dir`, else `STORAGE_CONTENT_DIR`, names the tree
    itself, as the node reads it; it must be absolute and exist, and nothing falls back to the
    legacy layout. Without either, the tree is `<root>/contents` under `--to` (blobs) or
    `--storage-root` (run), else `STORAGE_ROOT_FOLDER`. A legacy root flag is refused while a
    content directory is named too, so the copy and the node never open different trees."""
    blobs = blobs or load_blobs_module()
    flag = getattr(args, 'content_dir', None)
    root_flag = '--to' if getattr(args, 'to', None) else '--storage-root' if getattr(args, 'storage_root', None) else None
    variable = os.environ.get('STORAGE_CONTENT_DIR')
    if flag and root_flag:
        raise MigrationError(f'pass either --content-dir or {root_flag}, not both')
    if root_flag and variable:
        raise MigrationError(f'STORAGE_CONTENT_DIR names the node\'s content tree, so {root_flag} would import'
                             ' elsewhere; pass --content-dir, or unset STORAGE_CONTENT_DIR to import under the root')
    if flag or variable:
        try:
            return blobs.Store(content_dir=flag or variable)
        except ValueError as e:
            raise MigrationError(f'{e} ({"--content-dir" if flag else "STORAGE_CONTENT_DIR"}); mount or create'
                                 ' it first: the importer never creates the content tree') from e
    return blobs.Store(storage_root(args))


def item_files_store(args, blobs=None):
    """The node's item-files tree, the one `blobs builder-server`, its `--verify` and `run`'s
    builder check open. `--item-files-dir`, else `STORAGE_ITEM_FILES_DIR`, names the tree itself,
    as the node reads it; it must be absolute and exist, and nothing falls back to the legacy
    layout. Without either, the tree is `<root>/item-files` under `--to` (blobs) or
    `--storage-root` (run), else `STORAGE_ROOT_FOLDER`. As in `content_store`, a root flag is
    refused while the tree is named; a tree that is, holds or sits inside the content tree is
    refused, as the node refuses it."""
    blobs = blobs or load_blobs_module()
    flag = getattr(args, 'item_files_dir', None)
    root_flag = '--to' if getattr(args, 'to', None) else '--storage-root' if getattr(args, 'storage_root', None) else None
    variable = os.environ.get('STORAGE_ITEM_FILES_DIR')
    if flag and root_flag:
        raise MigrationError(f'pass either --item-files-dir or {root_flag}, not both')
    if root_flag and variable:
        raise MigrationError(f'STORAGE_ITEM_FILES_DIR names the node\'s item-files tree, so {root_flag} would import'
                             ' elsewhere; pass --item-files-dir, or unset STORAGE_ITEM_FILES_DIR to import under the root')
    if flag or variable:
        try:
            store = blobs.Store(content_dir=flag or variable, tree='item-files')
        except ValueError as e:
            raise MigrationError(f'{e} ({"--item-files-dir" if flag else "STORAGE_ITEM_FILES_DIR"}); mount or'
                                 ' create it first: the importer never creates the item-files tree') from e
    else:
        store = blobs.Store(storage_root(args), tree='item-files')
    content = getattr(args, 'content_dir', None) or os.environ.get('STORAGE_CONTENT_DIR')
    if not content and (root_flag or os.environ.get('STORAGE_ROOT_FOLDER')):
        content = storage_root(args) / 'contents'
    if content:
        tree, content = store.contents.resolve(), Path(content).resolve()
        if tree.is_relative_to(content) or content.is_relative_to(tree):
            raise MigrationError(f'the item-files tree {tree} overlaps the node\'s content tree {content};'
                                 ' the node keeps them apart')
    return store


def badge_art_apart(args):
    """Badge art stays in its own directory (`--to` or `BADGES_ASSETS_DIR`): refuses `--content-dir`
    and an art directory that is, holds or sits inside the node's content tree."""
    if getattr(args, 'content_dir', None):
        raise MigrationError('badge art goes to --to or BADGES_ASSETS_DIR, never to --content-dir')
    art = args.to or os.environ.get('BADGES_ASSETS_DIR')
    content = os.environ.get('STORAGE_CONTENT_DIR') or (
        os.environ.get('STORAGE_ROOT_FOLDER') and str(Path(os.environ['STORAGE_ROOT_FOLDER']) / 'contents'))
    if art and content:
        art, content = Path(art).resolve(), Path(content).resolve()
        if art.is_relative_to(content) or content.is_relative_to(art):
            raise MigrationError(f'the badge art directory {art} overlaps the node\'s content tree {content};'
                                 ' badge art needs its own directory')


def record_blobs(target_url, source, stored, missing, *, content_types=None):
    if not stored and not missing:
        return
    lines = ['BEGIN;']
    if stored:
        if source == CAMERA:
            if content_types is None or any(content_types.get(key) not in CAMERA_CONTENT_TYPES for key, _, _ in stored):
                raise MigrationError('Camera inventory writes require explicit original-object MIME metadata')
            lines.append("SELECT pg_advisory_xact_lock(hashtextextended('dcl_migration:camera-blobs', 0));")
            values = ',\n'.join(f'({literal(source)}, {literal(k)}, {literal(h)}, {int(n)}, {literal(content_types[k])})'
                                for k, h, n in stored)
            lines.append('INSERT INTO dcl_migration.blob_inventory AS b (source, object_key, hash, size, content_type) '
                         f'VALUES {values} ON CONFLICT (source, object_key) DO UPDATE SET content_type=EXCLUDED.content_type '
                         'WHERE b.content_type IS NULL AND (b.hash, b.size)=(EXCLUDED.hash, EXCLUDED.size);')
            lines.append(f"DO $conflict$ BEGIN IF EXISTS (SELECT 1 FROM (VALUES {values}) AS v(source, object_key, hash, size, content_type) "
                         "JOIN dcl_migration.blob_inventory b USING (source, object_key) "
                         "WHERE (b.hash, b.size, b.content_type) IS DISTINCT FROM (v.hash, v.size::bigint, v.content_type)) THEN "
                         "RAISE EXCEPTION 'camera source object or MIME changed; inventory not overwritten'; END IF; END $conflict$;")
        else:
            values = ',\n'.join(f'({literal(source)}, {literal(k)}, {literal(h)}, {int(n)})' for k, h, n in stored)
            lines.append('INSERT INTO dcl_migration.blob_inventory (source, object_key, hash, size) '
                         f'VALUES {values} ON CONFLICT (source, object_key) DO UPDATE SET hash=EXCLUDED.hash, size=EXCLUDED.size;')
        lines.append(f'DELETE FROM dcl_migration.blob_missing WHERE source = {literal(source)} AND object_key IN '
                     f'({", ".join(literal(k) for k, _, _ in stored)});')
    if missing:
        values = ',\n'.join(f'({literal(source)}, {literal(k)}, {literal(r)})' for k, r in missing)
        lines.append(f'INSERT INTO dcl_migration.blob_missing (source, object_key, reason) VALUES\n{values}\n'
                     'ON CONFLICT (source, object_key) DO UPDATE SET reason = EXCLUDED.reason;')
    lines.append('COMMIT;')
    psql(target_url, '\n'.join(lines) + '\n')


def record_outcomes(outcomes, record, total, log, batch=RECORD_BATCH):
    """Records stored objects through `record(stored, [])` every `batch` and at the end, also when
    the copy stops part-way. Objects not stored are returned, for the caller to record once the
    run is known sound; a `failed` read is reported, never returned, so the next run retries it.
    Returns (counts, report lines, [(key, reason)] not stored)."""
    counts = dict.fromkeys(['copied', 'present', 'missing', 'corrupt', 'invalid', 'failed'], 0)
    report, stored, missing = [], [], []
    try:
        for n, outcome in enumerate(outcomes, 1):
            counts[outcome.status] += 1
            if outcome.cid:
                stored.append((outcome.key, outcome.cid, outcome.size))
            else:
                if outcome.status != 'failed':
                    missing.append((outcome.key, outcome.reason))
                report.append(f'  {outcome.key!r}: {outcome.reason}')
            if len(stored) >= batch:
                record(stored, [])
                stored = []
            if n % 10000 == 0:
                log(f'  {n}/{total}')
    finally:
        record(stored, [])
    return counts, report, missing


def record_missing(record, missing, batch=RECORD_BATCH):
    for i in range(0, len(missing), batch):
        record([], missing[i:i + batch])


def cmd_camera_blobs(args, sources):
    """Bounded filename extension of the existing copy/inventory pipeline, from an offline snapshot."""
    if not args.from_dir or args.from_s3 or args.from_url or args.refresh:
        raise MigrationError('camera blobs require --from-dir with an offline original-object snapshot')
    camera_api_url()
    blobs = load_blobs_module()
    upstream, store = blobs.FolderSource(args.from_dir, exact_names=True), content_store(args, blobs)
    source = sources[CAMERA]
    step = source.steps[0]
    source_url, target_url = database_url(source.database_env), database_url(args.target_env)
    # Complete read-only preflight first. Disk spool bounds memory and fixes the row
    # set for this copy; the source snapshot must be quiescent for the later run.
    with tempfile.TemporaryDirectory(prefix='dcl-camera-blobs-') as tmp:
        data = Path(tmp) / 'source.csv'
        with data.open('wb') as stream:
            psql(source_url, camera_extract_sql(step, None, None), read_only=True, stdout=stream)
        with camera_object_metadata(args.object_metadata, tmp) as metadata:
            camera_preflight(data, object_metadata=metadata)
            ensure_checkpoint_table(target_url)
            outcomes = (blobs.copy_filename(upstream, store, key)
                        for _, keys in camera_rows(data) for key in keys)
            counts = dict.fromkeys(('copied', 'present', 'missing', 'corrupt', 'invalid', 'failed'), 0)
            record = lambda stored, absent: record_blobs(target_url, CAMERA, stored, absent,
                            content_types={key: object_content_type(metadata, key) for key, _, _ in stored})
            while batch := list(itertools.islice(outcomes, CAMERA_BATCH)):
                batch_counts, report, missing = record_outcomes(batch, record, len(batch), print, batch=CAMERA_BATCH)
                for key, count in batch_counts.items():
                    counts[key] += count
                record_missing(record, missing)
                for line in report:
                    print(line)
            print(f'camera objects: {dict(counts)}; inventory of unreferenced objects is a separate cutover prerequisite')
            return int(any(counts[k] for k in ('missing', 'corrupt', 'invalid', 'failed')))


SOCIAL = 'social-service-ea'
# Upstream's communities (on the source) and those of them the node holds without a thumbnail (on the target).
COMMUNITY_IDS_SOURCE = "SELECT id::text FROM communities ORDER BY id"
COMMUNITY_THUMBNAIL_BATCH = 200


def cmd_community_thumbnails(args, sources):
    """`blobs social-service-ea`: each imported community's upstream thumbnail into the store, then its
    `social.community_thumbnails` row. A thumbnail the node already holds stays (a newer one set here);
    a community upstream has no thumbnail for keeps none, as upstream answers it."""
    # Not --from-s3: without s3:ListBucket a community with no picture answers 403, which S3Source reads
    # as unreadable credentials until a probe succeeds, and most communities have none.
    if args.verify or args.object_metadata or args.refresh or args.retry_missing or args.allow_missing or args.from_s3:
        raise MigrationError(f'{SOCIAL} blobs take only --to or --content-dir and one of --from-url or --from-dir')
    if args.from_url and args.from_dir:
        raise MigrationError('pass at most one of --from-url or --from-dir DIR')
    blobs = load_blobs_module()
    store = content_store(args, blobs)
    try:
        if args.from_dir:
            upstream = blobs.FolderArtSource(args.from_dir)
        else:
            upstream = blobs.HttpArtSource(args.from_url or blobs.COMMUNITY_THUMBNAIL_BASE)
    except (OSError, RuntimeError) as e:
        raise MigrationError(str(e)) from e
    source_url, target_url = database_url(sources[SOCIAL].database_env), database_url(args.target_env)
    upstream_ids = {line.strip() for line in psql(source_url, COMMUNITY_IDS_SOURCE + ';\n', read_only=True).splitlines() if line.strip()}
    lacking = [line.strip() for line in psql(target_url, (
        "SELECT c.id::text FROM social.communities c WHERE c.origin = 'local' AND NOT EXISTS"
        " (SELECT 1 FROM social.community_thumbnails t WHERE t.community_id = c.id) ORDER BY c.id;\n")).splitlines() if line.strip()]
    todo = [i for i in lacking if i in upstream_ids]
    print(f'{SOCIAL}: {len(upstream_ids)} upstream communities, {len(todo)} imported without a thumbnail here;'
          f' reading theirs from {upstream.describe()} into {store.contents}', flush=True)
    counts = dict.fromkeys(('copied', 'present', 'missing', 'corrupt', 'invalid', 'failed'), 0)
    stored = []

    def flush():
        # Right after the copy, so the storage GC never sees these blobs unreferenced for long. A row the node
        # wrote since (a new thumbnail set here) wins.
        if stored:
            values = ', '.join(f'({literal(i)}::uuid, {literal(cid)}, timezone(\'UTC\', now()))' for i, cid in stored)
            psql(target_url, 'INSERT INTO social.community_thumbnails (community_id, thumbnail_hash, updated_at)'
                             f' VALUES {values} ON CONFLICT (community_id) DO NOTHING;\n')
            stored.clear()

    try:
        for outcome in blobs.copy_all(upstream, store, todo, args.workers, copy=blobs.copy_community_thumbnail):
            counts[outcome.status] += 1
            if outcome.status in ('copied', 'present'):
                stored.append((outcome.key, outcome.cid))
                if len(stored) >= COMMUNITY_THUMBNAIL_BATCH:
                    flush()
            elif outcome.status != 'missing':
                print(f'  {outcome.key}: {outcome.status}: {outcome.reason}', flush=True)
        flush()
    except blobs.SourceError as e:
        flush()
        raise MigrationError(f'upstream storage: {e}') from e
    print(f'{SOCIAL}: thumbnails copied {counts["copied"]}, already in the store {counts["present"]},'
          f' none upstream {counts["missing"]}, not an image {counts["corrupt"] + counts["invalid"]},'
          f' read failed {counts["failed"]} (a re-run retries every community still without one)', flush=True)
    # most communities have no picture upstream: only a picture that could not be taken fails the run
    return int(any(counts[k] for k in ('corrupt', 'invalid', 'failed')))


EVENTS = 'events'
# The upstream posters the node's events name, (kind, file) as `explore.poster` keys them: the imported
# `/poster[-vertical]/<file>` path, or the bucket's full URL that mirror-written rows keep.
EVENT_POSTERS_NAMED = (
    "WITH named AS (SELECT DISTINCT m[1] AS kind, m[2] AS file FROM explore.event e,"
    " LATERAL (VALUES (e.raw->>'image'), (e.raw->>'image_vertical')) v(url),"
    " LATERAL regexp_match(v.url, '^(?:https://events-assets-099ac00\\.decentraland\\.org)?"
    "/(poster|poster-vertical)/([A-Za-z0-9][A-Za-z0-9._-]{0,199})$') m"
    " WHERE m IS NOT NULL)\n")
EVENT_POSTER_BATCH = 200


def cmd_event_posters(args):
    """`blobs events`: each poster the node's events name on upstream's bucket into the store, then its
    `explore.poster` row, as the read-through writes it. A row already indexed stays (a local upload or an
    earlier read-through). `--verify` lists named posters the node cannot serve."""
    if args.object_metadata or args.refresh or args.retry_missing or args.from_s3:
        raise MigrationError(f'{EVENTS} blobs take only --to or --content-dir, --verify, --allow-missing and one of'
                             ' --from-url or --from-dir')
    if args.from_url and args.from_dir:
        raise MigrationError('pass at most one of --from-url or --from-dir DIR')
    blobs = load_blobs_module()
    store = content_store(args, blobs)
    target_url = database_url(args.target_env)
    if args.verify:
        rows = [line.split('\t') for line in psql(target_url, EVENT_POSTERS_NAMED + (
            "SELECT n.kind || '/' || n.file, COALESCE(p.blob_cid, '') FROM named n"
            " LEFT JOIN explore.poster p ON p.kind = n.kind AND p.file = n.file ORDER BY 1;\n")).splitlines() if line]
        unindexed = [key for key, cid in rows if not cid]
        unstored = [key for key, cid in rows if cid and not store.has(cid)]
        for key in unindexed:
            print(f'  {key}: not indexed', flush=True)
        for key in unstored:
            print(f'  {key}: indexed, blob missing from {store.contents}', flush=True)
        print(f'{EVENTS}: {len(rows)} posters named, {len(unindexed)} not indexed,'
              f' {len(unstored)} with their blob missing', flush=True)
        return int(bool(unindexed or unstored))
    try:
        if args.from_dir:
            upstream = blobs.FolderArtSource(args.from_dir)
        else:
            upstream = blobs.HttpArtSource(args.from_url or blobs.EVENT_POSTER_BASE)
    except (OSError, RuntimeError) as e:
        raise MigrationError(str(e)) from e
    # Not indexed, or indexed by a read-through or an earlier copy whose blob the store no longer holds.
    rows = [line.split('\t') for line in psql(target_url, EVENT_POSTERS_NAMED + (
        "SELECT n.kind || '/' || n.file, COALESCE(p.blob_cid, '') FROM named n LEFT JOIN explore.poster p"
        " ON p.kind = n.kind AND p.file = n.file WHERE p.kind IS NULL OR p.origin = 'upstream'"
        " ORDER BY 1;\n")).splitlines() if line]
    todo = [key for key, cid in rows if not cid or not store.has(cid)]
    print(f'{EVENTS}: {len(todo)} posters named by events and not served here;'
          f' reading them from {upstream.describe()} into {store.contents}', flush=True)
    counts = dict.fromkeys(('copied', 'present', 'missing', 'corrupt', 'invalid', 'failed'), 0)
    stored = []

    def flush():
        # Right after the copy, so the storage GC never sees these blobs unreferenced for long. A local upload
        # indexed since wins; an upstream row is repointed, as the read-through does.
        if stored:
            values = ', '.join(
                f"({literal(kind)}, {literal(file)}, {literal(o.cid)}, {literal(o.content_type)}, {o.size},"
                " 'upstream', timezone('UTC', now()))"
                for o in stored for kind, file in [o.key.split('/', 1)])
            psql(target_url, 'INSERT INTO explore.poster (kind, file, blob_cid, content_type, byte_size, origin,'
                             f' fetched_at) VALUES {values} ON CONFLICT (kind, file) DO UPDATE SET blob_cid = EXCLUDED.blob_cid,'
                             ' content_type = EXCLUDED.content_type, byte_size = EXCLUDED.byte_size,'
                             " fetched_at = EXCLUDED.fetched_at WHERE explore.poster.origin = 'upstream';\n")
            stored.clear()

    try:
        for outcome in blobs.copy_all(upstream, store, todo, args.workers, copy=blobs.copy_event_poster):
            counts[outcome.status] += 1
            if outcome.status in ('copied', 'present'):
                stored.append(outcome)
                if len(stored) >= EVENT_POSTER_BATCH:
                    flush()
            else:
                print(f'  {outcome.key}: {outcome.status}: {outcome.reason}', flush=True)
        flush()
    except blobs.SourceError as e:
        flush()
        raise MigrationError(f'upstream poster bucket: {e}') from e
    print(f'{EVENTS}: posters copied {counts["copied"]}, already in the store {counts["present"]},'
          f' absent upstream {counts["missing"]}, not an image {counts["corrupt"] + counts["invalid"]},'
          f' read failed {counts["failed"]} (a re-run retries every poster still not served)', flush=True)
    # a wrong bucket answers every poster absent: absent ones fail the run until reviewed (--allow-missing)
    return int(any(counts[k] for k in ('corrupt', 'invalid', 'failed'))
               or (counts['missing'] > 0 and not args.allow_missing))


SHOP_PICTURE_BATCH_ROWS = 16  # At most 16 MiB of picture bytes before hex encoding.


def verify_shop_pictures(store, target_url, log):
    try:
        return verify_blobs('shop-server', store, target_url, log)
    except (OSError, ValueError) as e:
        raise MigrationError(f'shop-server: cannot verify picture files: {e}') from e


def cmd_shop_pictures(args, sources):
    """Walk immutable thumbnail metadata; fetch only pictures not confirmed in the store."""
    if (args.from_dir or args.from_s3 or args.from_url or args.allow_missing or args.retry_missing
            or args.skip_probe or args.max_missing != 1.0 or args.max_missing_count != 10
            or args.workers != 8 or args.s3_prefix):
        raise MigrationError('Shop pictures accept only --to or --content-dir, --verify and --refresh; '
                             'pictures are read from SHOP_SERVER_DATABASE_URL')
    target_url = database_url(args.target_env)
    blobs = load_blobs_module()
    store = content_store(args, blobs)
    if args.verify and args.refresh:
        raise MigrationError('Shop pictures: --verify and --refresh cannot be combined')
    log = lambda line: print(line, flush=True)  # noqa: E731
    if args.verify:
        return verify_shop_pictures(store, target_url, log)
    ensure_checkpoint_table(target_url)
    source_url = database_url(sources['shop-server'].database_env)
    cursor = None
    counts = {'copied': 0, 'present': 0}
    while True:
        stored = []
        key = '<unreadable key>'
        try:
            predicate = '' if cursor is None else f'WHERE hash > {literal(cursor)}'
            rows = psql(source_url, "SELECT encode(convert_to(hash, 'UTF8'), 'hex'), size "
                        f'FROM outfit_thumbnails {predicate} ORDER BY hash LIMIT {SHOP_PICTURE_BATCH_ROWS};\n',
                        read_only=True).splitlines()
            if not rows:
                break
            metadata = [(bytes.fromhex(k).decode(), n) for k, n in (row.split('\t') for row in rows)]
            keys = ', '.join(literal(k) for k, _ in metadata)
            inventory = {k: (cid, n) for k, cid, n in hex_rows(psql(
                target_url, "SELECT encode(convert_to(object_key, 'UTF8'), 'hex'), "
                            "encode(convert_to(hash, 'UTF8'), 'hex'), encode(convert_to(size::text, 'UTF8'), 'hex') "
                            f"FROM dcl_migration.blob_inventory WHERE source = 'shop-server' AND object_key IN ({keys});\n",
                read_only=True), 3)}
            held = {}
            for key, size in metadata:
                entry = inventory.get(key)
                if (not args.refresh and re.fullmatch(r'[0-9a-f]{64}', key) and entry
                        and entry[1] == size and size.isdecimal() and 1 <= int(size) <= 1048576
                        and blobs.is_canonical_cid(entry[0]) and store.intact(entry[0]) == int(size)):
                    held[key] = entry[0]
            needed = [k for k, _ in metadata if k not in held]
            payloads = {}
            if needed:
                wanted = ', '.join(literal(k) for k in needed)
                # Oversized bytea values never cross the connection, even with false size metadata.
                payloads = {k: (n, actual, data) for k, n, actual, data in (
                    row.split('\t') for row in psql(
                        source_url, "SELECT encode(convert_to(hash, 'UTF8'), 'hex'), size, octet_length(bytes), "
                                    "CASE WHEN octet_length(bytes) BETWEEN 1 AND 1048576 THEN encode(bytes, 'hex') ELSE '' END "
                                    f'FROM outfit_thumbnails WHERE hash IN ({wanted});\n', read_only=True).splitlines())}
            for key, size in metadata:
                if key in held:
                    cid, status = held[key], 'present'
                else:
                    raw = payloads.get(key.encode().hex())
                    if raw is None:
                        raise MigrationError(f'shop-server: thumbnail {key[:80]!r}: source row disappeared; stop writers and retry')
                    size, actual, data_hex = raw
                    data = bytes.fromhex(data_hex)
                    if (not re.fullmatch(r'[0-9a-f]{64}', key) or not data or not size.isdecimal()
                            or len(data) != int(size) or hashlib.sha256(data).hexdigest() != key):
                        label = repr(key[:80]) + ('...' if len(key) > 80 else '')
                        raise MigrationError(f'shop-server: thumbnail {label}: declared size {size}, '
                                             f'actual size {actual}; bytes do not match their SHA-256 or size '
                                             '(or exceed 1 MiB); copy stopped')
                    cid = blobs.hash_bytes_v1(data)
                    status = blobs._store_bytes(store, cid, data)
                if status == 'present':
                    # Renew the GC orphan grace without rewriting already confirmed picture bytes.
                    os.utime(store.path(cid), None, follow_symlinks=False)
                stored.append((key, cid, int(size)))
                counts[status] += 1
                cursor = key
        except (MigrationError, OSError, ValueError) as e:
            # Preserve the original failure even when checkpointing the durable prefix also fails.
            try:
                record_blobs(target_url, 'shop-server', stored, [])
            except (MigrationError, OSError) as inventory_error:
                log(f'shop-server: could not record completed pictures: {inventory_error}')
            if isinstance(e, MigrationError):
                raise
            raise MigrationError(f'shop-server: thumbnail {key[:80]!r}: copy failed: {e}') from e
        try:
            record_blobs(target_url, 'shop-server', stored, [])
        except OSError as e:
            raise MigrationError(f'shop-server: cannot record completed pictures: {e}') from e
    log(f'shop-server: copied {counts["copied"]}, already there {counts["present"]}')
    return verify_shop_pictures(store, target_url, log)


def cmd_blobs(args, sources):
    if args.accept_corrupt and (args.verify or not BLOB_SETS.get(args.source, {}).get('corrupt_named_by')):
        raise MigrationError('--accept-corrupt applies only to a copy of `blobs builder-server`')
    if args.repair and (args.verify or args.source not in GENERIC_BLOB_SETS):
        raise MigrationError(f'--repair applies only to a copy of {", ".join(sorted(GENERIC_BLOB_SETS))}, not --verify')
    item_files = BLOB_SETS.get(args.source, {}).get('tree') == 'item-files'
    if getattr(args, 'item_files_dir', None) and not item_files:
        raise MigrationError('--item-files-dir applies only to `blobs builder-server`')
    if item_files and args.content_dir:
        raise MigrationError(f'{args.source} blobs go to the item-files tree: pass --item-files-dir, not --content-dir')
    if getattr(args, 'object_metadata', None) and args.source != CAMERA:
        raise MigrationError('--object-metadata applies only to Camera snapshot objects')
    if args.source == 'shop-server':
        return cmd_shop_pictures(args, sources)
    if args.source == CAMERA and not args.verify:
        return cmd_camera_blobs(args, sources)
    if args.source == 'badges':
        badge_art_apart(args)
        return cmd_badge_art(args)
    if args.source == SOCIAL:
        return cmd_community_thumbnails(args, sources)
    if args.source == EVENTS:
        return cmd_event_posters(args)
    if args.source not in BLOB_SETS:
        raise MigrationError(f'no blob set for {args.source!r}; known: {", ".join(sorted(BLOB_SETS))}')
    by_url = BLOB_SETS[args.source].get('from_url', False)
    if args.from_url and not by_url:
        takers = sorted({'badges', SOCIAL, EVENTS, *(s for s, v in BLOB_SETS.items() if v.get('from_url'))})
        raise MigrationError(f'--from-url applies to {", ".join(f"`blobs {s}`" for s in takers)} only')
    if args.refresh:
        raise MigrationError('--refresh applies to `blobs badges` and `blobs shop-server` only')
    if args.verify and (args.from_dir or args.from_s3 or args.from_url or args.s3_prefix is not None):
        raise MigrationError('--verify reads only the node; it takes no --from-dir, --from-s3, --from-url or --s3-prefix')
    blobs = load_blobs_module()
    store = blob_store(args.source, args, blobs)
    target_url = database_url(args.target_env)
    log = lambda line: print(line, flush=True)  # noqa: E731
    if args.verify:
        if args.source == 'builder-server':
            ensure_checkpoint_table(target_url)  # the ledger, which names the rows the import wrote
        return verify_blobs(args.source, store, target_url, log,
                            rehash=BLOB_SETS[args.source].get('verify_bytes', False))
    if by_url:
        if sum(map(bool, (args.from_dir, args.from_s3, args.from_url))) != 1:
            raise MigrationError('pass exactly one of --from-dir DIR, --from-s3 BUCKET or --from-url BASE')
        if args.from_url and args.s3_prefix is not None:
            raise MigrationError('--s3-prefix applies to --from-s3; --from-url BASE already ends at the prefix')
    elif bool(args.from_dir) == bool(args.from_s3):
        raise MigrationError('pass exactly one of --from-dir DIR or --from-s3 BUCKET')
    prefix = args.s3_prefix if args.s3_prefix is not None else BLOB_SETS[args.source].get('s3_prefix', '')
    try:
        if args.from_url:
            upstream = blobs.HttpSource(args.from_url)
        else:
            upstream = blobs.FolderSource(args.from_dir) if args.from_dir else blobs.S3Source(args.from_s3, prefix)
    except (OSError, RuntimeError, ValueError) as e:
        raise MigrationError(str(e)) from e
    source_url = database_url(sources[args.source].database_env)
    keys = [k for (k,) in hex_rows(psql(source_url, BLOB_SETS[args.source]['source'] + ';\n', read_only=True), 1)]
    ensure_checkpoint_table(target_url)
    inventory = {k: (h, int(n)) for k, h, n in hex_rows(psql(
        target_url, "SELECT encode(convert_to(object_key, 'UTF8'), 'hex'), encode(convert_to(hash, 'UTF8'), 'hex'),"
                    " encode(convert_to(size::text, 'UTF8'), 'hex')"
                    f' FROM dcl_migration.blob_inventory WHERE source = {literal(args.source)};\n'), 3)}
    # A recorded object counts only while the store holds a file of its recorded size.
    held = [k for k in keys if k in inventory and store.has(*inventory[k])]
    known_missing = recorded_missing(args.source, target_url)
    fresh = [k for k in keys if k not in inventory and k not in known_missing
             or k in inventory and not store.has(*inventory[k])]
    retried = [k for k in keys if k in known_missing and k not in inventory] if args.retry_missing else []
    todo = fresh + retried + (held if args.repair else [])
    log(f'{args.source}: {len(keys)} objects named, {len(held)} already copied,'
        f' {len(known_missing.intersection(keys))} recorded missing{" (retrying)" if retried else ""};'
        f' copying {len(todo)} from {upstream.describe()} into {store.contents}')
    record = lambda stored, missing: record_blobs(target_url, args.source, stored, missing)  # noqa: E731
    newly = {'missing': 0}
    repairs = set(held) if args.repair else set()
    unrepaired = []

    renew = [k for k in held if k not in repairs] if item_files else []

    def tally(outcomes):
        for outcome in outcomes:
            if item_files and outcome.status == 'present':
                renew.append(outcome.cid)
            if outcome.key in repairs and not outcome.cid and outcome.status != 'failed':
                unrepaired.append((outcome.key, outcome.reason))
                continue
            if outcome.status == 'missing' and outcome.key not in known_missing:
                newly['missing'] += 1
            yield outcome

    try:
        if todo:
            # Keys already recorded missing say nothing about the source; keys copied before do.
            probe_source(blobs, upstream, fresh, held, args.skip_probe, log)
        counts, report, missing = record_outcomes(tally(blobs.copy_all(upstream, store, todo, args.workers)),
                                                  record, len(todo), log)
    except blobs.SourceError as e:
        raise MigrationError(f'upstream storage: {e}') from e
    log(f'{args.source}: copied {counts["copied"]}, already in the store {counts["present"]},'
        f' absent or unreadable upstream {counts["missing"]}, hash mismatch {counts["corrupt"]},'
        f' not a content id {counts["invalid"]}, read failed {counts["failed"]}')
    if renew:
        renew_ages(store, renew, args.workers)
        log(f'{args.source}: restarted the GC age of {len(renew)} files copied before')
    if too_many_missing(newly['missing'], len(fresh), args) and not args.allow_missing:
        for line in report[:20]:
            log(line)
        log(f'{args.source}: {newly["missing"]} of {len(fresh)} new objects absent or unreadable upstream, over'
            f' --max-missing {args.max_missing:g}% and --max-missing-count {args.max_missing_count};'
            ' none recorded missing. Check the source and credentials, or pass --allow-missing to record them')
        return 1
    for key, reason in unrepaired:
        log(f'{args.source}: {key}: the stored copy does not hash to its name and upstream has none to replace it'
            f' ({reason}); left recorded as copied, not marked missing')
    if refuse_corrupt(args, blobs, source_url, missing, log):
        return 1
    record_missing(record, missing)
    if report:
        log('not stored (recorded in dcl_migration.blob_missing, which the node serves as missing,'
            ' except read failures, which the next run retries):')
        for line in report:
            log(line)
    return 1 if counts['failed'] or unrepaired else 0


# Every string in the badges' and tiers' `assets` documents (on the target).
BADGE_ART_URLS = """
SELECT encode(convert_to(o, 'UTF8'), 'hex'), encode(convert_to(u, 'UTF8'), 'hex') FROM (
    SELECT DISTINCT o, v #>> '{}' AS u FROM (
        SELECT id AS o, assets FROM social.badge_definitions
        UNION ALL
        SELECT badge_id || '/' || tier_id, assets FROM social.badge_tiers
    ) a CROSS JOIN LATERAL jsonb_path_query(a.assets, 'strict $.**') v
    WHERE jsonb_typeof(v) = 'string'
) x ORDER BY u, o"""


def renew_ages(store, keys, workers):
    """Restarts the age of files already in the store, as the node does when a write meets a file
    it holds, so the GC's one-hour orphan grace counts from this copy, not from an earlier one."""
    def touch(key):
        try:
            os.utime(store.path(key), None, follow_symlinks=False)
        except FileNotFoundError:
            pass  # gone since it was found; `run`'s check reports it
        except PermissionError as e:
            raise MigrationError(f'{store.path(key)}: cannot restart its age ({e.strerror}); run the copy as the'
                                 ' uid that owns the tree, as the node must (services/catalyst/docs/storage.md)') from e
    with ThreadPoolExecutor(max_workers=workers) as pool:
        list(pool.map(touch, keys))


def badge_art_paths(target_url, base):
    """{path: [owner, ...]} for every texture path the catalog names (relative, or under `base`)."""
    paths = {}
    blobs = load_blobs_module()
    for owner, url in hex_rows(psql(target_url, BADGE_ART_URLS + ';\n'), 2):
        path = blobs.art_path(url, base)
        if path:
            paths.setdefault(path, []).append(owner)
    return paths


def cmd_badge_art(args):
    """Mirrors the art the imported badge catalog names from upstream's CDN into BADGES_ASSETS_DIR."""
    blobs = load_blobs_module()
    root = args.to or os.environ.get('BADGES_ASSETS_DIR')
    if not root:
        raise MigrationError("pass the node's badge art directory (--to) or set BADGES_ASSETS_DIR")
    art_dir = blobs.ArtDir(root, refresh=args.refresh)
    log = lambda line: print(line, flush=True)  # noqa: E731
    paths = badge_art_paths(database_url(args.target_env), blobs.BADGE_ART_BASE)
    if not paths:
        raise MigrationError('no badge names art to mirror; run `run badges` first')
    if args.verify:
        lacking = [p for p in paths if not art_dir.has(p)]
        for path in lacking:
            log(f'{", ".join(paths[path][:3])}: missing {path}')
        log(f'badges: {len(paths)} textures checked in {art_dir.root}, {len(lacking)} missing')
        return 1 if lacking else 0
    if args.from_s3:
        raise MigrationError('badge art reads from the CDN (--from-url) or a local copy (--from-dir)')
    if not art_dir.root.is_dir():
        raise MigrationError(f'{art_dir.root} is missing: mount or create the badge art directory first')
    try:
        upstream = blobs.FolderArtSource(args.from_dir) if args.from_dir else blobs.HttpArtSource(
            args.from_url or blobs.BADGE_ART_BASE)
    except OSError as e:
        raise MigrationError(str(e)) from e
    log(f'badges: {len(paths)} textures named; copying from {upstream.describe()} into {art_dir.root}')
    counts = dict.fromkeys(['copied', 'present', 'missing', 'corrupt', 'invalid', 'failed'], 0)
    report = []
    try:
        for outcome in blobs.copy_all(upstream, art_dir, sorted(paths), args.workers, copy=blobs.copy_art):
            counts[outcome.status] += 1
            if outcome.status not in ('copied', 'present'):
                report.append(f'  {outcome.key} ({", ".join(paths[outcome.key][:3])}): {outcome.reason}')
    except blobs.SourceError as e:
        raise MigrationError(f'upstream art: {e}') from e
    log(f'badges: copied {counts["copied"]}, already there {counts["present"]},'
        f' absent upstream {counts["missing"]}, not a PNG {counts["corrupt"]}, read failed {counts["failed"]}')
    for line in report:
        log(line)
    if counts['failed'] or (report and not args.allow_missing):
        return 1
    return 0


def too_many_missing(newly, fresh, args):
    """Newly missing keys over both the --max-missing share of new keys and --max-missing-count."""
    return newly > args.max_missing_count and newly > args.max_missing / 100 * fresh


def probe_source(blobs, upstream, keys, reference, skip_probe, log):
    """Fails before copying when no sampled key reads: a wrong folder or bucket, or credentials
    that cannot read it, would otherwise record every object missing. `reference` keys were read
    by an earlier run, so they read from the right source even when every new key is lost."""
    result = blobs.probe(upstream, keys, reference=reference)
    if result.readable or not result.unreadable:
        return
    reasons = sorted(set(result.unreadable.values()))
    if not skip_probe:
        raise MigrationError(f'none of {len(result.unreadable)} sampled objects reads from {upstream.describe()}'
                             f' ({"; ".join(reasons[:3])}); check the source and credentials, or pass'
                             ' --skip-probe when these objects are lost upstream')
    log(f'warning: none of {len(result.unreadable)} sampled objects reads from {upstream.describe()};'
        ' copying anyway (--skip-probe)')
    upstream.readable = True


def recorded_missing(source, target_url):
    return {k for (k,) in hex_rows(psql(
        target_url, "SELECT encode(convert_to(object_key, 'UTF8'), 'hex') FROM dcl_migration.blob_missing"
                    f' WHERE source = {literal(source)};\n'), 1)}


def refuse_corrupt(args, blobs, source_url, missing, log):
    """For a set that names `corrupt_named_by`, logs each upstream object whose bytes do not hash to its
    name, with the source rows naming it, unless --accept-corrupt names it; True when any is left."""
    named_by = BLOB_SETS[args.source].get('corrupt_named_by')
    corrupt = [key for key, reason in missing if reason == blobs.REASONS['corrupt'] and key not in args.accept_corrupt]
    if not named_by or not corrupt:
        return False
    keys = 'ARRAY[' + ', '.join(literal(k) for k in corrupt) + ']::text[]'
    owners = {}
    for key, owner in hex_rows(psql(source_url, named_by.format(keys=keys) + ';\n', read_only=True), 2):
        owners.setdefault(key, []).append(owner)
    for key in corrupt:
        log(f'{args.source}: {key}: {blobs.REASONS["corrupt"]}, named by items {", ".join(owners.get(key, [])) or "none"}')
    log(f'{args.source}: {len(corrupt)} upstream objects do not hash to their names; none recorded missing. Repair'
        f' the source and run again, or pass --accept-corrupt {corrupt[0]} (repeatable) to record a reviewed one'
        ' as lost, which leaves out the items naming it')
    return True


def verify_blobs(source, store, target_url, log, skip=frozenset(), rehash=False):
    """Check imported blob references, excluding `skip`; with `rehash` (always for Shop), also
    those whose stored bytes do not hash to their name."""
    if source == CAMERA:
        # Do not retain an unbounded target reference set in client memory.
        with tempfile.TemporaryDirectory(prefix='dcl-camera-verify-') as tmp:
            refs = Path(tmp) / 'refs.csv'
            with refs.open('wb') as stream:
                psql(target_url, f"COPY ({BLOB_SETS[source]['target']}) TO STDOUT WITH (FORMAT csv);",
                     read_only=True, stdout=stream)
            checked = missing = 0
            with refs.open(newline='') as stream:
                for owner, key in csv.reader(stream):
                    owner, key = bytes.fromhex(owner).decode(), bytes.fromhex(key).decode()
                    checked += 1
                    if not store.has(key) or store.intact(key) is None:
                        missing += 1
                        log(f'{owner}: missing or corrupt Camera blob {key}')
            log(f'{source}: {checked} references checked, {missing} missing or corrupt')
            return int(missing > 0)
    rehash = rehash or source == 'shop-server'
    lacking, checked = {}, {}
    for owner, key in hex_rows(psql(target_url, BLOB_SETS[source]['target'] + ';\n', read_only=True), 2):
        if key in skip:
            continue
        if key not in checked:
            checked[key] = store.has(key) and (not rehash or store.intact(key) is not None)
        if not checked[key]:
            lacking.setdefault(owner, []).append(key)
    problem = "missing or corrupt" if rehash else "missing"
    for owner, keys in lacking.items():
        log(f'{owner}: {len(keys)} {problem}: {", ".join(keys[:5])}{" ..." if len(keys) > 5 else ""}')
    log(f'{source}: {len(checked)} blobs checked in {store.contents}, {len(lacking)} rows with {problem} blobs')
    return 1 if lacking else 0


# ── worlds limits ───────────────────────────────────────────────────────────

MIB = 1024 * 1024
DIGITS = re.compile(r'\s*[0-9]+\s*')
INT_MAX, BIGINT_MAX = 2 ** 31 - 1, 2 ** 63 - 1


def positive_int(value, ceiling=None):
    """A limit as upstream's JS reads it (`x || default`, then BigInt(x)): a positive integer number
    or integer string; 0, null and anything else mean "the default". Capped at `ceiling`."""
    if isinstance(value, str) and DIGITS.fullmatch(value):
        value = int(value)
    if isinstance(value, float) and value.is_integer():
        value = int(value)
    if isinstance(value, bool) or not isinstance(value, int) or value <= 0:
        return None
    return min(int(value), ceiling) if ceiling else int(value)


def whitelist_rows(whitelist, max_size_mb, warn=lambda line: print(line, file=sys.stderr)):
    """WCS `WHITELIST_URL` entries as worlds.world_limit_overrides rows (limits-manager semantics:
    a listed world's size cap is `max_size_in_mb || MAX_SIZE`, fixed, and ENS worlds keep
    ENS_MAX_SIZE; `max_parcels || MAX_PARCELS`). Upstream looks entries up by the lowercased world
    name, so a key that is not already lowercase and trimmed never applied and is skipped."""
    if not isinstance(whitelist, dict):
        raise MigrationError('the whitelist must be a JSON object keyed by world name')
    rows, unsized = {}, []
    for name, entry in whitelist.items():
        if not name or name != name.strip().lower():
            warn(f'skipped whitelist key {name!r}: upstream only matched lowercase, trimmed names')
            continue
        if not isinstance(entry, dict):
            continue
        # Capped to the columns' range; a larger cap was unlimited in practice.
        parcels = positive_int(entry.get('max_parcels'), INT_MAX)
        size_mb = positive_int(entry.get('max_size_in_mb'), BIGINT_MAX // MIB)
        if name.endswith('.eth') and not name.endswith('.dcl.eth'):
            size = None
        elif size_mb:
            size = size_mb * MIB
        elif max_size_mb:
            size = max_size_mb * MIB
        else:
            size = None
            unsized.append(name)
        if parcels or size:
            rows[name] = (parcels, size)
    if unsized:
        raise MigrationError(f'{len(unsized)} entries have no max_size_in_mb ({", ".join(sorted(unsized)[:5])}...);'
                             ' pass --max-size-mb with the old service\'s MAX_SIZE')
    return rows


def cmd_worlds_limits(args, sources):
    try:
        whitelist = json.loads(Path(args.whitelist).read_text())
    except (OSError, ValueError) as e:
        raise MigrationError(f'{args.whitelist}: {e}') from e
    rows = whitelist_rows(whitelist, args.max_size_mb)
    target_url = database_url(args.target_env)
    if not rows:
        print('no limit overrides in the whitelist')
        return 0
    values = ',\n'.join(f'({literal(n)}, {literal(p)}, {literal(s)})' for n, (p, s) in sorted(rows.items()))
    ensure_checkpoint_table(target_url)
    out = psql(target_url, f"""BEGIN;
DO $t$ BEGIN
  IF to_regclass('worlds.world_limit_overrides') IS NULL THEN
    RAISE EXCEPTION 'worlds.world_limit_overrides is not in this schema';
  END IF;
END $t$;
CREATE TEMP TABLE wl ON COMMIT DROP AS
SELECT n, p::integer AS p, s::bigint AS s FROM (VALUES
{values}) v(n, p, s);
CREATE TEMP TABLE written (n text PRIMARY KEY) ON COMMIT DROP;
-- Only rows this command wrote and nobody changed since; any other existing row is the node's.
WITH u AS (
    UPDATE worlds.world_limit_overrides o SET max_parcels = wl.p, max_size_bytes = wl.s,
        updated_at = timezone('UTC', now())
    FROM wl JOIN dcl_migration.world_limit_seeded m ON m.world_name = wl.n
    WHERE o.world_name = wl.n
      AND (o.max_parcels, o.max_size_bytes) IS NOT DISTINCT FROM (m.max_parcels, m.max_size_bytes)
    RETURNING o.world_name)
INSERT INTO written SELECT world_name FROM u;
WITH i AS (
    INSERT INTO worlds.world_limit_overrides (world_name, max_parcels, max_size_bytes)
    SELECT n, p, s FROM wl ON CONFLICT (world_name) DO NOTHING RETURNING world_name)
INSERT INTO written SELECT world_name FROM i;
INSERT INTO dcl_migration.world_limit_seeded (world_name, max_parcels, max_size_bytes)
SELECT n, p, s FROM wl JOIN written USING (n)
ON CONFLICT (world_name) DO UPDATE SET max_parcels = EXCLUDED.max_parcels, max_size_bytes = EXCLUDED.max_size_bytes;
SELECT '@@written', count(*) FROM written;
SELECT '@@kept', wl.n FROM wl JOIN worlds.world_limit_overrides o ON o.world_name = wl.n
WHERE wl.n NOT IN (SELECT n FROM written)
  AND (o.max_parcels, o.max_size_bytes) IS DISTINCT FROM (wl.p, wl.s) ORDER BY 2;
{'ROLLBACK' if args.dry_run else 'COMMIT'};
""")
    marks = [line.split('\t') for line in out.splitlines() if line.startswith('@@')]
    written = next(v for k, v in marks if k == '@@written')
    kept = [v for k, v in marks if k == '@@kept']
    print(f'worlds.world_limit_overrides: {written} rows written' + (' (rolled back)' if args.dry_run else ''))
    if kept:
        print(f'kept {len(kept)} rows set on the node that differ from the whitelist: {", ".join(kept)}')
    return 0


# ── one-off: quota blocks an older mapping loaded as bans ───────────────────

def cmd_worlds_unban_quota_blocks(args, sources):
    """Deletes from worlds.blocked_wallets the rows the former `blocked_wallet` step loaded there.

    The tool records no per-wallet provenance, so a row counts as that step's when upstream
    `blocked` still holds its wallet with the same created_at (the step copied it verbatim; a ban
    made on the node carries its own) and the row was last written before that step's last walk
    started (a later ban on the node bumps updated_at). Runs only where that step's checkpoint
    exists, and drops it."""
    source = sources['worlds-content-server']
    target_url = database_url(args.target_env)
    old = psql(target_url, "SELECT to_regclass('dcl_migration.checkpoint') IS NOT NULL AND EXISTS ("
                           "SELECT 1 FROM dcl_migration.checkpoint WHERE source = 'worlds-content-server'"
                           " AND step = 'blocked_wallet');\n").strip()
    if old != 't':
        print('no worlds-content-server/blocked_wallet checkpoint: the former step never ran here; nothing to do')
        return 0
    step = next(s for s in source.steps if s.name == 'quota_block')
    source_url = database_url(source.database_env)
    with tempfile.TemporaryDirectory(prefix='dcl-migration-') as tmp:
        data = Path(tmp) / 'blocked.tsv'
        with data.open('wb') as fh, ExtractStream(step, source_url, extract_sql(step, None, None)) as stream:
            stream.take(fh, None)
        script = Path(tmp) / 'unban.sql'
        script.write_text(f"""\\set ON_ERROR_STOP 1
BEGIN;
CREATE TEMP TABLE upstream_blocked (wallet text, created_at timestamptz, updated_at timestamptz) ON COMMIT DROP;
\\copy upstream_blocked FROM pstdin
CREATE TEMP TABLE walk ON COMMIT DROP AS
SELECT walk_started_at AT TIME ZONE 'UTC' AS started FROM dcl_migration.checkpoint
WHERE source = 'worlds-content-server' AND step = 'blocked_wallet';
WITH d AS (
    DELETE FROM worlds.blocked_wallets b USING upstream_blocked u, walk w
    WHERE b.wallet = u.wallet AND b.created_at = u.created_at AT TIME ZONE 'UTC' AND b.updated_at <= w.started
    RETURNING 1)
SELECT '@@deleted', count(*) FROM d;
SELECT '@@rebanned', b.wallet FROM worlds.blocked_wallets b JOIN upstream_blocked u ON u.wallet = b.wallet
WHERE b.created_at = u.created_at AT TIME ZONE 'UTC' ORDER BY 2;
SELECT '@@kept', count(*) FROM worlds.blocked_wallets b JOIN upstream_blocked u ON u.wallet = b.wallet
WHERE b.created_at <> u.created_at AT TIME ZONE 'UTC';
DELETE FROM dcl_migration.checkpoint WHERE source = 'worlds-content-server' AND step = 'blocked_wallet';
{'ROLLBACK' if args.dry_run else 'COMMIT'};
""")
        with data.open('rb') as fh:
            out = psql(target_url, None, stdin=fh, extra=['-f', str(script)])
    marks = [line.split('\t') for line in out.splitlines() if line.startswith('@@')]
    counts = {k: v for k, v in marks if k != '@@rebanned'}
    rebanned = [v for k, v in marks if k == '@@rebanned']
    print(f'worlds.blocked_wallets: deleted {counts["@@deleted"]} quota blocks loaded as bans'
          + (' (rolled back)' if args.dry_run else ''))
    if rebanned:
        print(f'kept {len(rebanned)} rows written on the node after the former step ran (a ban made there):'
              f' {", ".join(rebanned)}')
    if counts['@@kept'] != '0':
        print(f'kept {counts["@@kept"]} rows whose wallet is blocked upstream but whose created_at differs'
              ' (a ban made on the node); review them by hand')
    print('a wallet whose upstream block was lifted after the former step ran is no longer in `blocked`'
          ' and cannot be told apart from a node ban; review worlds.blocked_wallets by hand')
    return 0


def parser():
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    p.add_argument('--sources-dir', type=Path, default=SOURCES, help=argparse.SUPPRESS)
    p.add_argument('--verbose-errors', action='store_true',
                   help='include DETAIL in database errors (may print row values)')
    p.add_argument('--target-env', default=TARGET_ENV,
                   help=f'environment variable holding the target URL (default {TARGET_ENV})')
    sub = p.add_subparsers(dest='command', required=True)
    sub.add_parser('list', help='sources, steps and their environment variables')
    check = sub.add_parser('check', help='validate manifests; with URLs set, compile extracts and loads')
    check.add_argument('sources', nargs='*')
    status = sub.add_parser('status', help='checkpoints in the target')
    status.add_argument('sources', nargs='*')
    run = sub.add_parser('run', help='migrate sources (`all` excludes credits, shop and marketplace)')
    run.add_argument('sources', nargs='+')
    run.add_argument('--worlds-blocked-names', type=Path, help='JSON export of the source BLOCKED_WORLD_NAMES')
    run.add_argument('--target-worlds-blocked-names', type=Path,
                     help='JSON export of the effective target BLOCKED_WORLD_NAMES; required when the source list is nonempty')
    run.add_argument('--worlds-preserve-target-names', type=Path,
                     help='JSON array of Worlds whose target settings, scenes, permissions and Places rows should be kept')
    run.add_argument('--community-ids', type=Path,
                     help='JSON array of community UUIDs for selected communities, community_bans, community_members and community_places steps')
    run.add_argument('--dry-run', action='store_true', help='load every batch, then roll it back')
    run.add_argument('--step', action='append', help='only this step (repeatable)')
    run.add_argument('--since', help="ISO 8601 timestamp, or 'last'")
    run.add_argument('--overlap', type=parse_duration, default=datetime.timedelta(minutes=10),
                     help="margin subtracted for --since last (default 10m)")
    run.add_argument('--restart', action='store_true', help='ignore stored checkpoints')
    run.add_argument('--keep-node-rows', action='store_true',
                     help='builder-server: import into a node that took builder writes, keeping its own rows;'
                          ' upstream wins on a shared id or key (MAPPING.md, "Keeping the node\'s rows")')
    run.add_argument('--allow-empty', action='append', metavar='SOURCE/STEP',
                     help='let this step apply an empty upstream set, deleting every row it imported'
                          ' (repeatable; only when upstream really is empty)')
    run.add_argument('--batch-size', type=int, default=5000)
    run.add_argument('--lock-timeout', type=parse_duration, default=datetime.timedelta(minutes=1),
                     help='give up waiting for a lock after this long, on both sides (default 1m; 0s: never)')
    run.add_argument('--statement-timeout', type=parse_duration, default=datetime.timedelta(minutes=30),
                     help='cancel a target statement after this long (default 30m; 0s: never)')
    run.add_argument('--work-dir', type=Path,
                     help='where batches (and a dry run\'s whole extracts) are staged (default: system temp)')
    run.add_argument('--skip-unconfigured', action='store_true',
                     help='skip sources whose database variable is unset')
    run.add_argument('--storage-root',
                     help="the node's STORAGE_ROOT_FOLDER (default: that variable); runs of steps whose rows"
                          ' name blobs end by checking the store holds them, in <root>/contents'
                          ' (builder-server: <root>/item-files)')
    run.add_argument('--content-dir',
                     help="the node's STORAGE_CONTENT_DIR, an existing absolute directory (default: that variable);"
                          ' the content tree itself, in place of --storage-root')
    run.add_argument('--item-files-dir',
                     help="the node's STORAGE_ITEM_FILES_DIR, an existing absolute directory (default: that"
                          ' variable); the item-files tree builder-server\'s check opens, in place of --storage-root')
    blobs = sub.add_parser('blobs', help="copy a source's blobs into the node's store, or --verify them")
    blobs.add_argument('source', help=f'one of: {", ".join(sorted([*BLOB_SETS, "badges", SOCIAL, EVENTS]))}')
    blobs.add_argument('--to', help='the node\'s STORAGE_ROOT_FOLDER (default: that variable), written below'
                                    ' <root>/contents (builder-server: <root>/item-files); for badges, its'
                                    ' BADGES_ASSETS_DIR (default: that variable)')
    blobs.add_argument('--content-dir', help="the node's STORAGE_CONTENT_DIR, an existing absolute directory"
                                             ' (default: that variable); the content tree itself, in place of'
                                             ' --to; not for badges or builder-server')
    blobs.add_argument('--item-files-dir', help="builder-server: the node's STORAGE_ITEM_FILES_DIR, an existing"
                                                ' absolute directory (default: that variable); the item-files tree'
                                                ' itself, in place of --to')
    blobs.add_argument('--object-metadata', type=Path, help='Camera: required JSONL with literal object_key and original content_type')
    blobs.add_argument('--from-dir', help='upstream storage folder (or a local sync of its bucket)')
    blobs.add_argument('--from-url', help='badges, social-service-ea and events: upstream CDN or bucket base URL'
                                          ' (default: its production one); builder-server: the base URL that serves'
                                          ' each file publicly at <BASE>/<hash>, such as the bucket\'s contents/'
                                          ' prefix, in place of --from-s3 or --from-dir')
    blobs.add_argument('--refresh', action='store_true',
                       help='badges: copy every texture again; shop-server: recheck every source picture, including confirmed ones')
    blobs.add_argument('--from-s3', metavar='BUCKET', help='upstream S3 bucket (needs boto3)')
    blobs.add_argument('--s3-prefix', help='the key prefix of the objects in --from-s3 (default: the source\'s;'
                                           ' builder-server: contents/, the others: none)')
    blobs.add_argument('--workers', type=int, default=8)
    blobs.add_argument('--allow-missing', action='store_true',
                       help='record objects absent or unreadable upstream as missing however many there are'
                            ' (the probe still runs)')
    blobs.add_argument('--max-missing', type=float, default=1.0, metavar='PERCENT',
                       help='fail, recording none missing, when more of the new keys are absent or'
                            ' unreadable upstream (default 1) ...')
    blobs.add_argument('--max-missing-count', type=int, default=10, metavar='N',
                       help='... and more than N of them (default 10)')
    blobs.add_argument('--retry-missing', action='store_true',
                       help='also retry keys recorded missing by an earlier run (never counted against'
                            ' --max-missing)')
    blobs.add_argument('--skip-probe', action='store_true',
                       help='copy even when none of the sampled objects reads upstream')
    blobs.add_argument('--accept-corrupt', action='append', default=[], metavar='KEY',
                       help='builder-server: record this upstream object, whose bytes do not hash to its name, as'
                            ' lost, leaving out the items naming it (repeatable); otherwise the copy fails on it')
    blobs.add_argument('--repair', action='store_true',
                       help='also hash the objects already copied, and copy again those whose bytes do not hash to'
                            ' their name')
    blobs.add_argument('--verify', action='store_true',
                       help='list imported rows whose blobs are missing from the store (builder-server: or whose'
                            ' bytes do not hash to their name); copies nothing')
    limits = sub.add_parser('worlds-limits', help='seed worlds.world_limit_overrides from a WCS whitelist JSON')
    limits.add_argument('whitelist', help='a copy of the document at the old service\'s WHITELIST_URL')
    limits.add_argument('--max-size-mb', type=int,
                        help="the old service's MAX_SIZE: the cap of a listed world without max_size_in_mb")
    limits.add_argument('--dry-run', action='store_true', help='write, then roll back')
    unban = sub.add_parser('worlds-unban-quota-blocks',
                           help='one-off: delete the quota blocks the former blocked_wallet step loaded as bans')
    unban.add_argument('--dry-run', action='store_true', help='delete, report, then roll back')
    return p


def main(argv=None):
    global VERBOSITY
    args = parser().parse_args(argv)
    if args.verbose_errors:
        VERBOSITY = 'default'
    if getattr(args, 'batch_size', 1) < 1 or getattr(args, 'workers', 1) < 1:
        print('--batch-size and --workers must be positive', file=sys.stderr)
        return 2
    try:
        selected = [args.source] if getattr(args, 'source', None) else getattr(args, 'sources', None)
        if args.command == 'worlds-unban-quota-blocks':
            selected = ['worlds-content-server']
        sources = discover(args.sources_dir, selected or ['all'])
        return {'list': cmd_list, 'check': cmd_check, 'run': cmd_run, 'status': cmd_status, 'blobs': cmd_blobs,
                'worlds-limits': cmd_worlds_limits,
                'worlds-unban-quota-blocks': cmd_worlds_unban_quota_blocks}[args.command](args, sources)
    except MigrationError as e:
        print(f'error: {e}', file=sys.stderr)
        return 1


if __name__ == '__main__':
    with contextlib.suppress(KeyboardInterrupt):
        sys.exit(main())
    sys.exit(130)
