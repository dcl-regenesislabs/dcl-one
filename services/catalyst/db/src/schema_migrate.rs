//! The layout this binary's `schema.sql` declares, checked against a stamped
//! database, and the additive migration that brings an older one up to it.
//!
//! `schema apply` runs `schema.sql` once, on an empty database; a node
//! stamped by an earlier binary lacks every relation, type, function and
//! trigger added since (the closure pass alone added 38 tables and the
//! hash-named content write functions), and its existing tables lack the
//! columns later releases declared on them (the closure base's
//! `credits.purchases` has no `quantity` or `source`). `catalyst schema
//! migrate` (the administrative role, the schema oneshot on every activation)
//! first compares `meta.schema` with this binary's identity and version (a
//! different one is the explicit data-safe release procedure, never this
//! command), then, in one transaction: applies the active steps of
//! `schemas/migrations/` the database has not recorded in `meta.schema_steps`
//! (each one additive by construction, see [`classify_step`]; a recorded
//! step whose text changed is refused; release-retired SQL never runs or gains
//! a new receipt), creates each object of `schema.sql`
//! the database does not have, statement by statement in file order, with
//! the statements that only make sense for a new object (`ALTER SEQUENCE ...
//! OWNED BY`, seed `INSERT`s) applied only when that object was created in
//! the same run, with the layout checked between the two: a column an
//! existing table still lacks after the steps is drift no step covers,
//! reported with the table and column names, and the whole transaction is
//! rolled back. The exact pending receipt-retirement step can first create its
//! missing canonical receipt prerequisites; these share the same transaction
//! and object accounting, so drift rolls them back too. It never
//! alters, drops or resets anything a step does not spell out, and a step
//! may not drop, rename, retype or delete. `db::bootstrap` refuses to start
//! serve on a database missing any relation, type, function or column of the
//! layout or retaining the exact release-retired voice objects (indexes only
//! warn when missing), naming them and `catalyst schema migrate`;
//! `catalyst schema status` prints the same comparison for an operator.

use std::collections::{HashMap, HashSet};

use sha2::{Digest, Sha256};
use sqlx::PgPool;
use thiserror::Error;

/// What a span of SQL text is to PostgreSQL's lexer, where it differs from
/// plain words and punctuation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Span {
    /// `--` to the end of the line (a `\n` or a bare `\r`, [`pg_newline`]),
    /// or `/* … */`: block comments nest, so `/* a /* b */ c */` is one
    /// comment.
    Comment,
    /// A string (`'…'`) or a quoted identifier (`"…"`): a doubled quote
    /// inside it (`'it''s'`, `"a""b"`) does not end it, and neither does a
    /// backslash-escaped quote in an escape string (`E'it\'s'`).
    Quoted,
    /// A dollar-quoted body (`$tag$ … $tag$`).
    Dollar,
}

/// PostgreSQL's `newline` (scan.l: `[\n\r]`): what ends a `--` comment,
/// whose body is `non_newline`, every other byte.
fn pg_newline(c: u8) -> bool {
    matches!(c, b'\n' | b'\r')
}

/// PostgreSQL's `space` (scan.l: `[ \t\n\r\f\v]`, `\v` from PostgreSQL
/// 16 on): what separates words outside every span.
fn pg_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0x0C | 0x0B)
}

/// The [`Span`] that starts at byte `i` of `sql` and the byte just past it,
/// or `None` when `i` starts none. `i` must be outside every span; one left
/// open runs to the end of `sql`.
fn span_at(sql: &str, i: usize) -> Option<(Span, usize)> {
    let b = sql.as_bytes();
    match b[i] {
        b'-' if b.get(i + 1) == Some(&b'-') => Some((
            Span::Comment,
            b[i..]
                .iter()
                .position(|&c| pg_newline(c))
                .map_or(b.len(), |p| i + p),
        )),
        b'/' if b.get(i + 1) == Some(&b'*') => {
            let (mut depth, mut j) = (1usize, i + 2);
            while depth > 0 && j < b.len() {
                match (b[j], b.get(j + 1)) {
                    (b'/', Some(b'*')) => (depth, j) = (depth + 1, j + 2),
                    (b'*', Some(b'/')) => (depth, j) = (depth - 1, j + 2),
                    _ => j += 1,
                }
            }
            Some((Span::Comment, j.min(b.len())))
        }
        q @ (b'\'' | b'"') => {
            // `E'…'` (any case) when the E is a word of its own.
            let escapes = q == b'\''
                && i > 0
                && matches!(b[i - 1], b'E' | b'e')
                && (i < 2
                    || !(b[i - 2].is_ascii_alphanumeric() || matches!(b[i - 2], b'_' | b'$')));
            let mut j = i + 1;
            while j < b.len() {
                match b[j] {
                    b'\\' if escapes => j += 2,
                    c if c == q && b.get(j + 1) == Some(&q) => j += 2,
                    c if c == q => return Some((Span::Quoted, j + 1)),
                    _ => j += 1,
                }
            }
            Some((Span::Quoted, b.len()))
        }
        b'$' => {
            let tag_end = b[i + 1..]
                .iter()
                .position(|c| !(c.is_ascii_alphanumeric() || *c == b'_'))
                .map(|p| i + 1 + p)
                .filter(|&e| b[e] == b'$')?;
            let tag = &sql[i..=tag_end];
            Some((
                Span::Dollar,
                sql[tag_end + 1..]
                    .find(tag)
                    .map_or(b.len(), |close| tag_end + 1 + close + tag.len()),
            ))
        }
        _ => None,
    }
}

/// The top-level statements of `sql` (comments stripped at the edges, no
/// trailing `;`): quotes, quoted identifiers, dollar-quoted bodies and
/// comments never split a statement.
pub fn statements(sql: &str) -> Vec<String> {
    let mut out = Vec::new();
    let (mut start, mut i) = (0, 0);
    while i < sql.len() {
        if let Some((_, end)) = span_at(sql, i) {
            i = end;
            continue;
        }
        if sql.as_bytes()[i] == b';' {
            push_statement(&mut out, &sql[start..i]);
            start = i + 1;
        }
        i += 1;
    }
    push_statement(&mut out, &sql[start..]);
    out
}

fn push_statement(out: &mut Vec<String>, raw: &str) {
    let text = strip_leading_comments(raw).trim();
    if !text.is_empty() {
        out.push(text.to_string());
    }
}

fn strip_leading_comments(s: &str) -> &str {
    let mut s = s.trim_start();
    while let Some((Span::Comment, end)) = (!s.is_empty()).then(|| span_at(s, 0)).flatten() {
        s = s[end..].trim_start();
    }
    s
}

/// One object `schema.sql` creates, by the name its catalog lookup needs.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Object {
    Schema(String),
    /// A table, view or sequence (`schema.name`).
    Relation(String),
    /// An index, qualified with its table's schema.
    Index(String),
    Type(String),
    Function {
        schema: String,
        name: String,
    },
    Trigger {
        name: String,
        table: String,
    },
}

impl std::fmt::Display for Object {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Object::Schema(s) => write!(f, "schema {s}"),
            Object::Relation(r) => write!(f, "relation {r}"),
            Object::Index(r) => write!(f, "index {r}"),
            Object::Type(t) => write!(f, "type {t}"),
            Object::Function { schema, name } => write!(f, "function {schema}.{name}"),
            Object::Trigger { name, table } => write!(f, "trigger {name} on {table}"),
        }
    }
}

/// What a statement is to the migration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Creates `object`; a `CREATE TABLE` also names its columns.
    Create {
        object: Object,
        columns: Vec<String>,
    },
    /// Belongs to the object (`ALTER SEQUENCE ... OWNED BY`, a seed `INSERT`,
    /// `COMMENT ON`): applied only in the run that created it.
    FollowUp(Object),
    /// Idempotent by construction (the database-default `DO` block).
    Always,
}

#[derive(Debug, Clone)]
pub struct Planned {
    pub step: Step,
    pub sql: String,
}

/// The words of `stmt`, split at PostgreSQL's whitespace ([`pg_space`]),
/// parentheses and commas, inside strings and dollar-quoted bodies too. A
/// comment outside them separates words and is dropped, and a quoted
/// identifier is a word boundary on both sides unless a `.` joins it into a
/// qualified name (`"a"."t"`): so `t/**/CASCADE` and `"t"CASCADE` are two
/// words each, as PostgreSQL reads them.
fn words(stmt: &str) -> Vec<&str> {
    let b = stmt.as_bytes();
    let separator = |c: u8| pg_space(c) || matches!(c, b'(' | b')' | b',');
    let mut out = Vec::new();
    let mut word = |from: usize, to: usize| {
        if from < to {
            out.push(&stmt[from..to]);
        }
    };
    let (mut start, mut i) = (0, 0);
    while i < b.len() {
        let (span, end) = match span_at(stmt, i) {
            Some((Span::Comment, end)) => {
                word(start, i);
                (i, start) = (end, end);
                continue;
            }
            Some((span, end)) => (Some(span), end),
            None => (None, i + 1),
        };
        let identifier = span == Some(Span::Quoted) && b[i] == b'"';
        if identifier && i > start && b[i - 1] != b'.' {
            word(start, i);
            start = i;
        }
        for (j, &c) in b.iter().enumerate().take(end).skip(i) {
            if separator(c) {
                word(start, j);
                start = j + 1;
            }
        }
        if identifier && end < b.len() && b[end] != b'.' && !separator(b[end]) {
            word(start, end);
            start = end;
        }
        i = end;
    }
    word(start, b.len());
    out
}

fn upper(w: &str) -> String {
    w.to_ascii_uppercase()
}

/// A column or table name as PostgreSQL stores it: unquoted, folded to lower
/// case; quoted, as written.
fn identifier(w: &str) -> String {
    let w = w.trim_end_matches(';');
    match w.strip_prefix('"').and_then(|w| w.strip_suffix('"')) {
        Some(quoted) => quoted.replace("\"\"", "\""),
        None => w.to_ascii_lowercase(),
    }
}

/// Whether the parenthesized list that ends `stmt` (`ALTER TABLE t SET (…)`
/// or `RESET (…)`) names only autovacuum storage parameters, each set to a
/// number or a boolean (`set`) or named alone (reset), with nothing after
/// the list.
fn autovacuum_parameters(stmt: &str, set: bool) -> bool {
    let Some((_, rest)) = stmt.split_once('(') else {
        return false;
    };
    let Some((list, after)) = rest.split_once(')') else {
        return false;
    };
    let key = |k: &str| {
        let k = k.trim().to_ascii_lowercase();
        let name = k.strip_prefix("toast.").unwrap_or(&k);
        name.strip_prefix("autovacuum_").is_some_and(|rest| {
            !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
        })
    };
    let literal = |v: &str| {
        let v = v.trim();
        let v = v
            .strip_prefix('\'')
            .and_then(|v| v.strip_suffix('\''))
            .unwrap_or(v);
        let number = v.strip_prefix(['-', '+']).unwrap_or(v);
        let digits = number.bytes().filter(u8::is_ascii_digit).count();
        let points = number.bytes().filter(|&b| b == b'.').count();
        (digits > 0 && points <= 1 && digits + points == number.len())
            || matches!(
                v.to_ascii_lowercase().as_str(),
                "true" | "false" | "on" | "off"
            )
    };
    after.trim().trim_end_matches(';').trim().is_empty()
        && list.split(',').all(|part| match part.split_once('=') {
            Some((k, v)) => set && key(k) && literal(v),
            None => !set && key(part),
        })
}

/// `stmt` split at its top-level commas (outside parentheses and quotes).
fn top_level_comma_parts(stmt: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let (mut depth, mut start, mut quote) = (0i32, 0usize, None::<u8>);
    for (i, c) in stmt.bytes().enumerate() {
        match c {
            _ if quote == Some(c) => quote = None,
            _ if quote.is_some() => {}
            b'\'' | b'"' => quote = Some(c),
            b'(' => depth += 1,
            b')' => depth -= 1,
            b',' if depth == 0 => {
                parts.push(&stmt[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&stmt[start..]);
    parts
}

/// `name` qualified with `schema_of`'s schema when it has none.
fn qualify(name: &str, schema_of: &str) -> String {
    if name.contains('.') {
        name.to_string()
    } else {
        format!(
            "{}.{name}",
            schema_of
                .split_once('.')
                .map(|(s, _)| s)
                .unwrap_or("public")
        )
    }
}

fn split_qualified(name: &str) -> (String, String) {
    match name.split_once('.') {
        Some((s, n)) => (s.to_string(), n.to_string()),
        None => ("public".to_string(), name.to_string()),
    }
}

/// The column names a `CREATE TABLE` body declares at its top level (table
/// constraints aside).
pub fn table_columns(stmt: &str) -> Vec<String> {
    let Some(open) = stmt.find('(') else {
        return Vec::new();
    };
    let body = &stmt[open + 1..];
    let mut items = Vec::new();
    let (mut depth, mut start, mut quote) = (0i32, 0usize, None::<u8>);
    let b = body.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match c {
            b'-' if b.get(i + 1) == Some(&b'-') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'\'' | b'"' => quote = Some(c),
            b'(' => depth += 1,
            b')' if depth == 0 => {
                items.push(&body[start..i]);
                break;
            }
            b')' => depth -= 1,
            b',' if depth == 0 => {
                items.push(&body[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    const CONSTRAINTS: [&str; 7] = [
        "CONSTRAINT",
        "PRIMARY",
        "UNIQUE",
        "CHECK",
        "FOREIGN",
        "EXCLUDE",
        "LIKE",
    ];
    items
        .into_iter()
        .filter_map(|item| {
            let item = strip_leading_comments(item.trim());
            let first = item.split_whitespace().next()?;
            (!CONSTRAINTS.contains(&upper(first).as_str()))
                .then(|| first.trim_matches('"').to_string())
        })
        .collect()
}

/// `stmt`'s role in the migration, or `None` for a statement the migration
/// does not know (refused: the layout must be fully classified).
pub fn classify(stmt: &str) -> Option<Step> {
    let w = words(stmt);
    let kw: Vec<String> = w.iter().take(6).map(|x| upper(x)).collect();
    let at = |i: usize| w.get(i).map(|s| s.trim_end_matches(';').to_string());
    let create = |object: Object| {
        Some(Step::Create {
            object,
            columns: Vec::new(),
        })
    };
    match kw.as_slice() {
        [a, b, ..] if a == "CREATE" && b == "SCHEMA" => create(Object::Schema(at(2)?)),
        [a, b, ..] if a == "CREATE" && b == "TABLE" => Some(Step::Create {
            object: Object::Relation(at(2)?),
            columns: table_columns(stmt),
        }),
        [a, b, c, ..] if a == "CREATE" && b == "UNLOGGED" && c == "TABLE" => Some(Step::Create {
            object: Object::Relation(at(3)?),
            columns: table_columns(stmt),
        }),
        [a, b, ..] if a == "CREATE" && (b == "SEQUENCE" || b == "VIEW") => {
            create(Object::Relation(at(2)?))
        }
        [a, b, c, ..] if a == "CREATE" && b == "MATERIALIZED" && c == "VIEW" => {
            create(Object::Relation(at(3)?))
        }
        [a, b, ..] if a == "CREATE" && b == "TYPE" => create(Object::Type(at(2)?)),
        [a, b, c, ..] if a == "CREATE" && (b == "INDEX" || (b == "UNIQUE" && c == "INDEX")) => {
            let name_at = if b == "UNIQUE" { 3 } else { 2 };
            let on = w.iter().position(|x| upper(x) == "ON")?;
            let mut table = at(on + 1)?;
            if upper(&table) == "ONLY" {
                table = at(on + 2)?;
            }
            create(Object::Index(qualify(&at(name_at)?, &table)))
        }
        [a, b, ..] if a == "CREATE" && b == "FUNCTION" => {
            let head = stmt.split('(').next()?;
            let name = head.split_whitespace().last()?;
            let (schema, name) = split_qualified(name);
            create(Object::Function { schema, name })
        }
        [a, b, c, d, ..] if a == "CREATE" && b == "OR" && c == "REPLACE" && d == "FUNCTION" => {
            let head = stmt.split('(').next()?;
            let name = head.split_whitespace().last()?;
            let (schema, name) = split_qualified(name);
            create(Object::Function { schema, name })
        }
        [a, b, c, ..]
            if a == "CREATE" && (b == "TRIGGER" || (b == "CONSTRAINT" && c == "TRIGGER")) =>
        {
            let on = w.iter().position(|x| upper(x) == "ON")?;
            create(Object::Trigger {
                name: at(if b == "CONSTRAINT" { 3 } else { 2 })?,
                table: at(on + 1)?,
            })
        }
        [a, b, ..] if a == "ALTER" && b == "SEQUENCE" => {
            Some(Step::FollowUp(Object::Relation(at(2)?)))
        }
        [a, b, ..] if a == "INSERT" && b == "INTO" => {
            Some(Step::FollowUp(Object::Relation(at(2)?)))
        }
        [a, b, c, ..] if a == "COMMENT" && b == "ON" && (c == "TABLE" || c == "VIEW") => {
            Some(Step::FollowUp(Object::Relation(at(3)?)))
        }
        [a, b, c, ..] if a == "COMMENT" && b == "ON" && c == "COLUMN" => {
            let col = at(3)?;
            let table = col.rsplit_once('.').map(|(t, _)| t.to_string())?;
            Some(Step::FollowUp(Object::Relation(table)))
        }
        [a, ..] if a == "DO" => Some(Step::Always),
        _ => None,
    }
}

const STEP_MARKER: &str = "-- ════ step ";

/// One file of `schemas/migrations/`, as build.rs rendered it into
/// `db::MIGRATIONS_SQL`: its name (the file stem, `NNNN_<what>`), its text
/// and the digest `meta.schema_steps` records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationStep {
    pub name: String,
    pub sql: String,
    pub sha256: String,
}

/// The steps of the rendering, in the order they apply (build.rs sorts the
/// files by name, so the `NNNN_` prefix is the order).
pub fn parse_steps(rendered: &str) -> Vec<MigrationStep> {
    let mut steps: Vec<MigrationStep> = Vec::new();
    for line in rendered.lines() {
        if let Some(rest) = line.strip_prefix(STEP_MARKER) {
            let name = rest.trim().trim_end_matches('═').trim().to_string();
            steps.push(MigrationStep {
                name,
                sql: String::new(),
                sha256: String::new(),
            });
        } else if let Some(step) = steps.last_mut() {
            step.sql.push_str(line);
            step.sql.push('\n');
        }
    }
    for step in &mut steps {
        step.sql = format!("{}\n", step.sql.trim());
        step.sha256 = hex::encode(Sha256::digest(step.sql.as_bytes()));
    }
    steps
}

/// What a build migrates a database to, one line each: the identity and
/// version it stamps, the digest of its schema.sql and each step's name and
/// digest. Two builds with the same layout migrate a database alike; one
/// whose layout differs may need `schema migrate` before it serves
/// (`catalyst schema layout`; local.sh compares the dev build's with the
/// commit build's before the dev build may touch a shared database).
pub fn layout(identity: &str, version: i32, schema_sql: &str, migrations_sql: &str) -> String {
    let mut out = format!(
        "identity {identity}\nversion {version}\nschema {}\n",
        hex::encode(Sha256::digest(schema_sql.as_bytes()))
    );
    for step in parse_steps(migrations_sql) {
        out.push_str(&format!("step {} {}\n", step.name, step.sha256));
    }
    out
}

/// How one statement of a step runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepStatement {
    /// Idempotent as written (`DROP CONSTRAINT IF EXISTS`, a default, a
    /// backfill `UPDATE`, ...): run as is.
    Plain,
    /// `ALTER TABLE [IF EXISTS] t ADD COLUMN IF NOT EXISTS c …[, ADD COLUMN IF
    /// NOT EXISTS d …]`: skipped when the table is absent and the statement
    /// says `IF EXISTS`, or when the table already has every named column, so
    /// it takes no lock there; otherwise its table is locked up front
    /// ([`lock_up_front`]).
    /// `table` is as written (`to_regclass` reads it), `columns` as PostgreSQL
    /// names them (folded to lower case unless quoted).
    AddColumns {
        table: String,
        columns: Vec<String>,
        if_exists: bool,
    },
    /// `ALTER TABLE t ADD CONSTRAINT name ...`: skipped when a constraint of
    /// that name is already on the table (a database whose schema.sql
    /// already declared it, recorded or not).
    AddConstraint { table: String, name: String },
    /// `ALTER TABLE t DROP CONSTRAINT IF EXISTS name`: skipped when no
    /// constraint of that name is on the table. PostgreSQL takes the table's
    /// ACCESS EXCLUSIVE lock before it checks `IF EXISTS`, so the statement
    /// would lock the table even with nothing to drop.
    DropConstraint { table: String, name: String },
    /// `ALTER TABLE t SET UNLOGGED` on a table of [`DISPOSABLE`]: skipped
    /// when the table is already unlogged, so it takes no lock there;
    /// otherwise its table is locked up front ([`lock_up_front`]).
    SetUnlogged { table: String },
    /// `CREATE FUNCTION s.name_<hash>(...)`: a hash-named function the
    /// step's columns call, skipped when the schema already has it (the
    /// name pins the definition, so it is the same function).
    CreateFunction { schema: String, name: String },
}

/// The tables a step may make unlogged: their rows may be lost whole with
/// no effect but the one their owner states. An unlogged table is empty
/// after a database crash or a failover, so no table of durable rows
/// belongs here.
const DISPOSABLE: &[&str] = &["ops.rate_limit_buckets"];

/// How long a step statement other than an `UPDATE` waits for any lock
/// ([`run_step_statement`]) before the migration fails, applying and
/// recording nothing, and can be run again. A lock the up-front set holds
/// ([`lock_up_front`]) is granted at once, so the bound only ever fires on
/// one the set missed: a view's, a table's whose state changed between the
/// run's start and the statement, or a form whose locks the targets don't
/// name. Every statement of a running binary on that table queues behind
/// the waiting step, so an unbounded wait behind one long reader would
/// stall them all.
const EXCLUSIVE_LOCK_TIMEOUT: &str = "5s";

/// Whether a run checks its step statements' locks strictly: in this
/// crate's tests and in the dependents' tests that enable `test-support`
/// (the catalyst crate's upgrade tests apply every step on main from an old
/// schema). A statement whose table the set misses then panics instead of
/// taking the bound, and after each statement every lock above ROW
/// EXCLUSIVE it took on a table that predates the run must be one the set
/// covers ([`uncovered_locks`]). A lock the run held before the statement
/// (a schema release, the ledger's creation) isn't the statement's.
const STRICT_LOCKS: bool = cfg!(any(test, feature = "test-support"));

/// The forms a step may take. Additive only: a step adds a column (with `IF
/// NOT EXISTS`), a constraint, a default, an enum value, drops a constraint,
/// a default or a NOT NULL (`IF EXISTS` where the syntax has it), drops an
/// index (`DROP INDEX IF EXISTS`; a constraint or index drop with `CASCADE`
/// is refused: what the cascade drops on other tables is outside the step's
/// table locks), creates a hash-named function (`name_<12 hex digits>`, skipped when present),
/// replaces a function body, comments, backfills with `UPDATE`, sets or
/// resets a table's autovacuum storage parameters (`SET (autovacuum_… = 0,
/// …)` or `RESET (…)`, `toast.autovacuum_…` too, each set to a number or a
/// boolean, as the statement's only action: they take a SHARE UPDATE
/// EXCLUSIVE lock and touch no row; any other storage parameter, alone or
/// mixed in, is refused), or makes a
/// table of [`DISPOSABLE`] unlogged (`SET UNLOGGED`: the rows stay and a
/// binary still running reads and writes it as before; the table is
/// rewritten under its exclusive lock, which is held until the migration's
/// transaction commits, the layout pass included). Dropping, renaming or
/// retyping a table, column, schema or type, `DELETE`, `TRUNCATE`, `SET NOT
/// NULL` (fails on rows the step did not backfill) and `DO` blocks are
/// refused with the reason: those are the explicit data-safe release
/// procedure, reviewed as their own change, never a step the oneshot runs
/// on every activation. An `ALTER TABLE` with several actions is taken when
/// every one is `ADD COLUMN IF NOT EXISTS` (one rewrite of the table for all
/// of them) and refused when any is another action. An `ADD COLUMN IF NOT
/// EXISTS` statement, of one action or several, takes no lock when it has
/// nothing to add ([`StepStatement::AddColumns`]). The table locks the
/// pending statements take are taken up front, in bounded attempts
/// ([`lock_up_front`]).
pub fn classify_step(stmt: &str) -> Result<StepStatement, String> {
    let w = words(stmt);
    let kw: Vec<String> = w.iter().map(|x| upper(x)).collect();
    let k = |i: usize| kw.get(i).map(String::as_str).unwrap_or("");
    let at = |i: usize| {
        w.get(i)
            .map(|s| s.trim_end_matches(';').to_string())
            .unwrap_or_default()
    };
    let refuse = |why: &str| {
        Err(format!(
            "{why}: {}",
            stmt.chars().take(100).collect::<String>()
        ))
    };
    match (k(0), k(1)) {
        ("ALTER", "TABLE") => {
            let mut i = 2;
            if k(i) == "IF" && k(i + 1) == "EXISTS" {
                i += 2;
            }
            if k(i) == "ONLY" {
                i += 1;
            }
            let table = at(i);
            let if_exists = k(2) == "IF" && k(3) == "EXISTS";
            // An action's words from its `ADD`: the column follows `IF NOT EXISTS`.
            let added = |ws: &[&str]| identifier(ws.get(5).copied().unwrap_or(""));
            let actions = top_level_comma_parts(stmt);
            if actions.len() > 1 {
                let add_column = |ws: &[&str]| {
                    ws.len() >= 5
                        && ws
                            .iter()
                            .zip(["ADD", "COLUMN", "IF", "NOT", "EXISTS"])
                            .all(|(word, expected)| upper(word) == expected)
                };
                let first = w.get(i + 1..).unwrap_or(&[]);
                return if add_column(first) && actions[1..].iter().all(|a| add_column(&words(a))) {
                    let mut columns = vec![added(first)];
                    columns.extend(actions[1..].iter().map(|a| added(&words(a))));
                    Ok(StepStatement::AddColumns {
                        table,
                        columns,
                        if_exists,
                    })
                } else {
                    refuse(
                        "an ALTER TABLE with several actions is every one ADD COLUMN IF NOT EXISTS (the table is rewritten once for all of them); any other action takes its own statement",
                    )
                };
            }
            let action = (k(i + 1), k(i + 2));
            match action {
                ("ADD", "COLUMN")
                    if k(i + 3) == "IF" && k(i + 4) == "NOT" && k(i + 5) == "EXISTS" =>
                {
                    Ok(StepStatement::AddColumns {
                        columns: vec![added(w.get(i + 1..).unwrap_or(&[]))],
                        table,
                        if_exists,
                    })
                }
                ("ADD", "COLUMN") => refuse(
                    "a step adds a column with ADD COLUMN IF NOT EXISTS, so a database that already has it (schema.sql declared it) takes the step too",
                ),
                ("ADD", "CONSTRAINT") => Ok(StepStatement::AddConstraint {
                    table,
                    name: identifier(&at(i + 3)),
                }),
                ("ADD", _) => refuse("ADD without COLUMN or CONSTRAINT is not a step"),
                ("DROP", "CONSTRAINT")
                    if k(i + 3) == "IF"
                        && k(i + 4) == "EXISTS"
                        && kw.iter().any(|x| x.trim_end_matches(';') == "CASCADE") =>
                {
                    refuse(
                        "a step drops a constraint without CASCADE: what a cascade drops on other tables is outside the step's table locks",
                    )
                }
                ("DROP", "CONSTRAINT") if k(i + 3) == "IF" && k(i + 4) == "EXISTS" => {
                    Ok(StepStatement::DropConstraint {
                        table,
                        name: identifier(&at(i + 5)),
                    })
                }
                ("DROP", "CONSTRAINT") => {
                    refuse("a step drops a constraint with DROP CONSTRAINT IF EXISTS")
                }
                ("DROP", _) => refuse(
                    "a step never drops a column or a table; that is the data-safe release procedure",
                ),
                ("ALTER", "COLUMN") => match (k(i + 4), k(i + 5)) {
                    ("SET", "DEFAULT") | ("DROP", "DEFAULT") | ("DROP", "NOT") => {
                        Ok(StepStatement::Plain)
                    }
                    ("SET", "NOT") => refuse(
                        "SET NOT NULL fails on rows the step did not backfill; it needs its own reviewed release",
                    ),
                    ("TYPE", _) | ("SET", "DATA") => refuse(
                        "a step never retypes a column; that is the data-safe release procedure",
                    ),
                    _ => refuse("ALTER COLUMN form the migration does not know"),
                },
                ("RENAME", _) => refuse(
                    "a step never renames: the binary being replaced still runs against the old names",
                ),
                // `SET (` or `RESET (`: the first parenthesis follows the keyword.
                ("SET" | "RESET", _)
                    if stmt
                        .find('(')
                        .is_some_and(|open| words(&stmt[..open]).len() == i + 2) =>
                {
                    if autovacuum_parameters(stmt, k(i + 1) == "SET") {
                        Ok(StepStatement::Plain)
                    } else {
                        refuse(
                            "a step sets or resets only autovacuum storage parameters (autovacuum_* or toast.autovacuum_*), each set to a number or a boolean, as the statement's only action; any other storage parameter is its own reviewed change",
                        )
                    }
                }
                ("SET", "UNLOGGED") if k(i + 3).is_empty() => {
                    let table = table.replace('"', "");
                    if DISPOSABLE.contains(&table.as_str()) {
                        Ok(StepStatement::SetUnlogged { table })
                    } else {
                        refuse(
                            "a step makes unlogged only a table of disposable rows listed in DISPOSABLE: an unlogged table is empty after a crash or a failover",
                        )
                    }
                }
                ("SET", "UNLOGGED") | ("SET", "LOGGED") => refuse(
                    "a step changes a table's persistence only with SET UNLOGGED alone, on a table of disposable rows",
                ),
                _ => refuse("ALTER TABLE form the migration does not know"),
            }
        }
        ("ALTER", "TYPE")
            if !k(2).is_empty()
                && k(3) == "ADD"
                && k(4) == "VALUE"
                && k(5) == "IF"
                && k(6) == "NOT"
                && k(7) == "EXISTS" =>
        {
            Ok(StepStatement::Plain)
        }
        ("ALTER", "TYPE") => refuse(
            "a step extends an enum with ALTER TYPE ... ADD VALUE IF NOT EXISTS and changes a type in no other way",
        ),
        ("CREATE", "OR") if k(2) == "REPLACE" && k(3) == "FUNCTION" => Ok(StepStatement::Plain),
        ("CREATE", "OR") if k(2) == "REPLACE" && k(3) == "TRIGGER" => Ok(StepStatement::Plain),
        ("CREATE", "FUNCTION") => match at(2).split_once('.') {
            Some((schema, name)) if hash_named_prefix(name).is_some() => {
                Ok(StepStatement::CreateFunction {
                    schema: schema.to_string(),
                    name: name.to_string(),
                })
            }
            _ => refuse(
                "a step creates a function only under the hash of its definition (schema.name_<12 hex digits>)",
            ),
        },
        ("CREATE", _) => refuse(
            "a step does not create objects: every object of schema.sql the database lacks is created by the object pass that follows the steps",
        ),
        ("UPDATE", _) => Ok(StepStatement::Plain),
        ("COMMENT", "ON") => Ok(StepStatement::Plain),
        ("DROP", "INDEX")
            if k(2) == "IF"
                && k(3) == "EXISTS"
                && kw.iter().any(|x| x.trim_end_matches(';') == "CASCADE") =>
        {
            refuse(
                "a step drops an index without CASCADE: what a cascade drops (a constraint that depends on the index, and that constraint's other table) is outside the step's table locks",
            )
        }
        ("DROP", "INDEX") if k(2) == "IF" && k(3) == "EXISTS" => Ok(StepStatement::Plain),
        ("DROP", _) => refuse(
            "a step never drops a table, column, schema, type or function; that is the data-safe release procedure",
        ),
        ("DELETE", _) | ("TRUNCATE", _) => {
            refuse("a step never deletes rows; that is the data-safe release procedure")
        }
        ("DO", _) => refuse("a DO block cannot be reviewed as additive; spell the statements out"),
        _ => refuse("statement form the migration does not know"),
    }
}

/// A step's name and its statements, each with its text.
pub type LintedStep = (String, Vec<(String, StepStatement)>);

/// Every statement of every step, classified; the first refused one names
/// its step.
pub fn lint_steps(steps: &[MigrationStep]) -> Result<Vec<LintedStep>, MigrateError> {
    let mut names: HashSet<&str> = HashSet::new();
    let mut out = Vec::new();
    let mut previous = "";
    for step in steps {
        if !names.insert(&step.name) || step.name.as_str() <= previous {
            return Err(MigrateError::StepRefused {
                step: step.name.clone(),
                why: "steps are named NNNN_<what>, unique and in increasing order".into(),
            });
        }
        previous = &step.name;
        let mut classified = Vec::new();
        for stmt in statements(&step.sql) {
            let kind = classify_step(&stmt).map_err(|why| MigrateError::StepRefused {
                step: step.name.clone(),
                why,
            })?;
            classified.push((stmt, kind));
        }
        if classified.is_empty() {
            return Err(MigrateError::StepRefused {
                step: step.name.clone(),
                why: "the step holds no statement".into(),
            });
        }
        out.push((step.name.clone(), classified));
    }
    Ok(out)
}

#[derive(Debug, Error)]
pub enum LayoutError {
    #[error("schema.sql has a statement the migration cannot classify: {0}")]
    Unclassified(String),
    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),
}

/// Every statement of `sql`, classified.
pub fn plan(sql: &str) -> Result<Vec<Planned>, LayoutError> {
    statements(sql)
        .into_iter()
        .map(|s| match classify(&s) {
            Some(step) => Ok(Planned { step, sql: s }),
            None => Err(LayoutError::Unclassified(s.chars().take(120).collect())),
        })
        .collect()
}

async fn exists(pool: &mut sqlx::PgConnection, object: &Object) -> sqlx::Result<bool> {
    match object {
        Object::Schema(s) => sqlx::query_scalar("SELECT to_regnamespace($1) IS NOT NULL").bind(s).fetch_one(pool).await,
        Object::Relation(r) => sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL").bind(r).fetch_one(pool).await,
        // An invalid index (a failed or interrupted concurrent build) is missing.
        Object::Index(r) => sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_catalog.pg_index WHERE indexrelid = to_regclass($1) AND indisvalid)").bind(r).fetch_one(pool).await,
        Object::Type(t) => sqlx::query_scalar("SELECT to_regtype($1) IS NOT NULL").bind(t).fetch_one(pool).await,
        Object::Function { schema, name } => {
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_catalog.pg_proc p JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace WHERE n.nspname = $1 AND p.proname = $2)")
                .bind(schema)
                .bind(name)
                .fetch_one(pool)
                .await
        }
        Object::Trigger { name, table } => {
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_catalog.pg_trigger WHERE tgname = $1 AND tgrelid = to_regclass($2))")
                .bind(name)
                .bind(table)
                .fetch_one(pool)
                .await
        }
    }
}

async fn constraint_exists(
    conn: &mut sqlx::PgConnection,
    table: &str,
    name: &str,
) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_catalog.pg_constraint WHERE conname = $1 AND conrelid = to_regclass($2))")
        .bind(name)
        .bind(table)
        .fetch_one(conn)
        .await
}

/// Whether a `DROP CONSTRAINT IF EXISTS` statement has nothing to drop: its
/// table is there and holds no constraint of that name. An absent table is
/// not skipped: the statement then fails as PostgreSQL fails it, or does
/// nothing and locks nothing when it says `ALTER TABLE IF EXISTS`.
async fn nothing_to_drop(
    conn: &mut sqlx::PgConnection,
    table: &str,
    name: &str,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT to_regclass($2) IS NOT NULL AND NOT EXISTS (
             SELECT 1 FROM pg_catalog.pg_constraint WHERE conname = $1 AND conrelid = to_regclass($2))",
    )
    .bind(name)
    .bind(table)
    .fetch_one(conn)
    .await
}

/// Whether an `ADD COLUMN IF NOT EXISTS` statement has nothing to add: its
/// table is absent and it says `IF EXISTS`, or the table already has every
/// column it names. One missing column is enough to run it; the others stay
/// no-ops under their own `IF NOT EXISTS`.
async fn nothing_to_add(
    conn: &mut sqlx::PgConnection,
    table: &str,
    columns: &[String],
    if_exists: bool,
) -> sqlx::Result<bool> {
    let present: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
        .bind(table)
        .fetch_one(&mut *conn)
        .await?;
    if !present {
        return Ok(if_exists);
    }
    Ok(missing_columns(conn, table, columns).await?.is_empty())
}

/// Runs `stmt`, a step statement other than an `UPDATE`, waiting at most
/// [`EXCLUSIVE_LOCK_TIMEOUT`] for any lock it takes, then puts the
/// transaction's own `lock_timeout` back for the statements after it. Not
/// `SET LOCAL lock_timeout TO DEFAULT`: that is the value without any `SET` of
/// the session's (the server's, the database's or the role's), so a session
/// that set its own would lose it for the rest of the migration.
async fn run_exclusive(conn: &mut sqlx::PgConnection, stmt: &str) -> sqlx::Result<()> {
    let own: String = sqlx::query_scalar("SELECT current_setting('lock_timeout')")
        .fetch_one(&mut *conn)
        .await?;
    sqlx::query("SELECT set_config('lock_timeout', $1, true)")
        .bind(EXCLUSIVE_LOCK_TIMEOUT)
        .execute(&mut *conn)
        .await?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(stmt.to_owned()))
        .execute(&mut *conn)
        .await?;
    sqlx::query("SELECT set_config('lock_timeout', $1, true)")
        .bind(own)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

async fn missing_columns(
    conn: &mut sqlx::PgConnection,
    table: &str,
    columns: &[String],
) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(
        "SELECT c FROM unnest($2::text[]) AS c WHERE NOT EXISTS (
             SELECT 1 FROM pg_catalog.pg_attribute a
              WHERE a.attrelid = to_regclass($1) AND a.attname = c AND a.attnum > 0 AND NOT a.attisdropped)",
    )
    .bind(table)
    .bind(columns)
    .fetch_all(conn)
    .await
}

/// Whether `table` is unlogged already (a `SET UNLOGGED` step then has
/// nothing to do and takes no lock).
async fn is_unlogged(conn: &mut sqlx::PgConnection, table: &str) -> sqlx::Result<bool> {
    let persistence: Option<String> =
        sqlx::query_scalar("SELECT relpersistence::text FROM pg_class WHERE oid = to_regclass($1)")
            .bind(table)
            .fetch_optional(conn)
            .await?;
    Ok(persistence.as_deref() == Some("u"))
}

// ─── Table locks taken up front ──────────────────────────────────────────────
//
// Before the first pending step, the run locks every table its pending
// statements will lock, each once, in its strongest mode, in bounded attempts
// (`lock_up_front`). One step that alters two tables then never holds the
// first while it waits for the second, and no statement after it waits on a
// table lock it doesn't already hold. DATABASE.md, "Schema migrations",
// describes what this lock spans and its rules.

/// A table lock a step statement takes, weakest first. Each one's conflicts
/// include the weaker ones', so a table is taken once, in the strongest mode
/// its statements need.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[allow(
    clippy::enum_variant_names,
    reason = "PostgreSQL's own names for the lock modes"
)]
enum TableLock {
    /// Autovacuum storage parameters and `COMMENT ON`: conflicts with no
    /// reader or writer, only with autovacuum and DDL.
    ShareUpdateExclusive,
    /// `CREATE TRIGGER`, and a foreign key's two tables: conflicts with every
    /// writer, not with readers.
    ShareRowExclusive,
    /// Every other `ALTER TABLE` form a step takes, and `DROP INDEX`'s table:
    /// conflicts with everything.
    AccessExclusive,
}

impl TableLock {
    /// The mode as `LOCK TABLE … IN <mode> MODE` spells it.
    fn sql(self) -> &'static str {
        match self {
            TableLock::ShareUpdateExclusive => "SHARE UPDATE EXCLUSIVE",
            TableLock::ShareRowExclusive => "SHARE ROW EXCLUSIVE",
            TableLock::AccessExclusive => "ACCESS EXCLUSIVE",
        }
    }

    /// The mode as `pg_locks.mode` names it.
    fn mode(self) -> &'static str {
        match self {
            TableLock::ShareUpdateExclusive => "ShareUpdateExclusiveLock",
            TableLock::ShareRowExclusive => "ShareRowExclusiveLock",
            TableLock::AccessExclusive => "AccessExclusiveLock",
        }
    }

    /// The `pg_locks.mode` of every granted lock this one waits for: the
    /// rows of PostgreSQL's conflict table ("Table-Level Lock Modes").
    fn conflicting_modes(self) -> &'static [&'static str] {
        mode_conflicts(self.mode()).unwrap_or(&[])
    }

    /// Whether holding this lock covers a lock of `mode` (a `pg_locks.mode`)
    /// on the same table: every session that `mode` would wait for, this
    /// one waits for too, so with this one held, `mode` is granted at once.
    fn covers(self, mode: &str) -> bool {
        mode_conflicts(mode)
            .is_some_and(|waits| waits.iter().all(|m| self.conflicting_modes().contains(m)))
    }
}

/// The `pg_locks.mode` of every granted lock a request of table lock `mode`
/// waits for: PostgreSQL's conflict table ("Table-Level Lock Modes"). None
/// for a name that isn't a table lock mode.
fn mode_conflicts(mode: &str) -> Option<&'static [&'static str]> {
    Some(match mode {
        "AccessShareLock" => &["AccessExclusiveLock"],
        "RowShareLock" => &["ExclusiveLock", "AccessExclusiveLock"],
        "RowExclusiveLock" => &[
            "ShareLock",
            "ShareRowExclusiveLock",
            "ExclusiveLock",
            "AccessExclusiveLock",
        ],
        "ShareUpdateExclusiveLock" => &[
            "ShareUpdateExclusiveLock",
            "ShareLock",
            "ShareRowExclusiveLock",
            "ExclusiveLock",
            "AccessExclusiveLock",
        ],
        "ShareLock" => &[
            "RowExclusiveLock",
            "ShareUpdateExclusiveLock",
            "ShareRowExclusiveLock",
            "ExclusiveLock",
            "AccessExclusiveLock",
        ],
        "ShareRowExclusiveLock" => &[
            "RowExclusiveLock",
            "ShareUpdateExclusiveLock",
            "ShareLock",
            "ShareRowExclusiveLock",
            "ExclusiveLock",
            "AccessExclusiveLock",
        ],
        "ExclusiveLock" => &[
            "RowShareLock",
            "RowExclusiveLock",
            "ShareUpdateExclusiveLock",
            "ShareLock",
            "ShareRowExclusiveLock",
            "ExclusiveLock",
            "AccessExclusiveLock",
        ],
        "AccessExclusiveLock" => &[
            "AccessShareLock",
            "RowShareLock",
            "RowExclusiveLock",
            "ShareUpdateExclusiveLock",
            "ShareLock",
            "ShareRowExclusiveLock",
            "ExclusiveLock",
            "AccessExclusiveLock",
        ],
        _ => return None,
    })
}

/// A table lock a step statement takes, as its text names it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum LockTarget {
    /// A table as the statement writes it (`to_regclass` reads it).
    Table { table: String, lock: TableLock },
    /// `DROP CONSTRAINT IF EXISTS name` on `table`: ACCESS EXCLUSIVE on the
    /// table and, for a foreign key, on the table it references (its
    /// triggers are dropped there), when the constraint is there.
    Constraint { table: String, name: String },
    /// `DROP INDEX IF EXISTS index`: ACCESS EXCLUSIVE on the index's table,
    /// when the index is there.
    Index { index: String },
}

/// The table locks `stmt`, classified as `kind`, takes when it runs. The
/// `UPDATE` backfills lock their table too (ROW EXCLUSIVE), but their real
/// waits are on rows, which no table lock taken ahead can cover; they keep
/// their own waits. The other forms lock no table.
fn lock_targets(stmt: &str, kind: &StepStatement) -> Vec<LockTarget> {
    let table = |table: &String, lock| LockTarget::Table {
        table: table.clone(),
        lock,
    };
    match kind {
        // An inline `REFERENCES r` adds a foreign key: SHARE ROW EXCLUSIVE on r.
        StepStatement::AddColumns { table: t, .. } => {
            let mut locks = vec![table(t, TableLock::AccessExclusive)];
            locks.extend(
                referenced_tables(stmt)
                    .iter()
                    .map(|r| table(r, TableLock::ShareRowExclusive)),
            );
            locks
        }
        StepStatement::SetUnlogged { table: t } => vec![table(t, TableLock::AccessExclusive)],
        StepStatement::AddConstraint { table: t, .. } => match foreign_key_reference(stmt) {
            Some(referenced) => vec![
                table(t, TableLock::ShareRowExclusive),
                table(&referenced, TableLock::ShareRowExclusive),
            ],
            None => vec![table(t, TableLock::AccessExclusive)],
        },
        StepStatement::DropConstraint { table, name } => vec![LockTarget::Constraint {
            table: table.clone(),
            name: name.clone(),
        }],
        StepStatement::CreateFunction { .. } => Vec::new(),
        StepStatement::Plain => plain_lock_targets(stmt),
    }
}

/// The table an `ADD CONSTRAINT … FOREIGN KEY … REFERENCES r` names, or None
/// for any other constraint.
fn foreign_key_reference(stmt: &str) -> Option<String> {
    let w = words(stmt);
    let kw: Vec<String> = w.iter().map(|x| upper(x)).collect();
    let foreign = kw.windows(2).any(|p| p[0] == "FOREIGN" && p[1] == "KEY");
    let at = kw.iter().position(|k| k == "REFERENCES")?;
    // `REFERENCES r (id)` or `REFERENCES r(id)`: the table ends at the `(`.
    let table = w.get(at + 1)?.split('(').next()?.trim_end_matches(';');
    (foreign && !table.is_empty()).then(|| table.to_string())
}

/// Every table a `REFERENCES r` of `stmt` names, in order.
fn referenced_tables(stmt: &str) -> Vec<String> {
    let w = words(stmt);
    w.iter()
        .enumerate()
        .filter(|(_, word)| upper(word) == "REFERENCES")
        .filter_map(|(at, _)| {
            let table = w
                .get(at + 1)?
                .split('(')
                .next()?
                .trim_end_matches([';', ',']);
            (!table.is_empty()).then(|| table.to_string())
        })
        .collect()
}

/// The locks of a statement [`classify_step`] takes as [`StepStatement::Plain`].
fn plain_lock_targets(stmt: &str) -> Vec<LockTarget> {
    let w = words(stmt);
    let kw: Vec<String> = w.iter().map(|x| upper(x)).collect();
    let k = |i: usize| kw.get(i).map(String::as_str).unwrap_or("");
    let at = |i: usize| {
        w.get(i)
            .map(|s| s.trim_end_matches(';').to_string())
            .unwrap_or_default()
    };
    let table = |table: String, lock| vec![LockTarget::Table { table, lock }];
    match (k(0), k(1)) {
        // `ALTER COLUMN`'s defaults and `DROP NOT NULL`, or the autovacuum
        // storage parameters (`SET (…)`, `RESET (…)`).
        ("ALTER", "TABLE") => {
            let mut i = 2;
            if k(i) == "IF" && k(i + 1) == "EXISTS" {
                i += 2;
            }
            if k(i) == "ONLY" {
                i += 1;
            }
            let lock = match k(i + 1) {
                "SET" | "RESET" => TableLock::ShareUpdateExclusive,
                _ => TableLock::AccessExclusive,
            };
            table(at(i), lock)
        }
        // `CREATE OR REPLACE TRIGGER name … ON t …`: an event list never
        // holds the word ON, so the first one after the name is the table's.
        ("CREATE", "OR") if k(2) == "REPLACE" && k(3) == "TRIGGER" => {
            match (5..kw.len()).find(|&i| k(i) == "ON") {
                Some(on) => table(at(on + 1), TableLock::ShareRowExclusive),
                None => Vec::new(),
            }
        }
        ("COMMENT", "ON") => match k(2) {
            "TABLE" => table(at(3), TableLock::ShareUpdateExclusive),
            "COLUMN" => match at(3).rsplit_once('.') {
                Some((t, _column)) => table(t.to_string(), TableLock::ShareUpdateExclusive),
                None => Vec::new(),
            },
            // `COMMENT ON CONSTRAINT|TRIGGER|POLICY|RULE name ON t` takes its
            // SHARE UPDATE EXCLUSIVE on the object, and only ACCESS SHARE on t.
            _ => Vec::new(),
        },
        ("DROP", "INDEX") if k(2) == "IF" && k(3) == "EXISTS" => (4..kw.len())
            .take_while(|&i| !matches!(k(i), "CASCADE" | "RESTRICT"))
            .map(|i| LockTarget::Index { index: at(i) })
            .filter(|t| !matches!(t, LockTarget::Index { index } if index.is_empty()))
            .collect(),
        _ => Vec::new(),
    }
}

/// A table lock resolved against the catalog.
#[derive(Debug, Clone, PartialEq, Eq)]
struct HeldLock {
    oid: i64,
    /// The table as `regclass` prints it (quoted where it must be).
    name: String,
    lock: TableLock,
    /// A view or a materialized view: `LOCK TABLE` on one also locks its
    /// base tables, recursively, while a statement on it locks only the
    /// view, so it stays out of the up-front set.
    view: bool,
}

/// `targets` resolved against the catalog now: a table that doesn't exist,
/// a constraint or an index that isn't there, resolves to nothing.
async fn resolve_locks(
    conn: &mut sqlx::PgConnection,
    targets: &[LockTarget],
) -> sqlx::Result<Vec<HeldLock>> {
    let mut out = Vec::new();
    for target in targets {
        match target {
            LockTarget::Table { table, lock } => {
                let row: Option<(i64, String, String)> = sqlx::query_as(
                    "SELECT c.oid::int8, c.oid::regclass::text, c.relkind::text \
                     FROM pg_catalog.pg_class c WHERE c.oid = to_regclass($1)",
                )
                .bind(table)
                .fetch_optional(&mut *conn)
                .await?;
                if let Some((oid, name, relkind)) = row {
                    out.push(HeldLock {
                        oid,
                        name,
                        lock: *lock,
                        view: matches!(relkind.as_str(), "v" | "m"),
                    });
                }
            }
            LockTarget::Constraint { table, name } => {
                let rows: Vec<(i64, String)> = sqlx::query_as(
                    "SELECT t.oid::int8, t.oid::regclass::text \
                     FROM pg_catalog.pg_constraint k \
                     CROSS JOIN LATERAL (VALUES (k.conrelid, 0), (k.confrelid, 1)) AS t (oid, ord) \
                     WHERE k.conname = $2 AND k.conrelid = to_regclass($1) AND t.oid <> 0 \
                     ORDER BY t.ord",
                )
                .bind(table)
                .bind(name)
                .fetch_all(&mut *conn)
                .await?;
                out.extend(rows.into_iter().map(|(oid, name)| HeldLock {
                    oid,
                    name,
                    lock: TableLock::AccessExclusive,
                    view: false,
                }));
            }
            LockTarget::Index { index } => {
                let row: Option<(i64, String)> = sqlx::query_as(
                    "SELECT i.indrelid::int8, i.indrelid::regclass::text \
                     FROM pg_catalog.pg_index i WHERE i.indexrelid = to_regclass($1)",
                )
                .bind(index)
                .fetch_optional(&mut *conn)
                .await?;
                if let Some((oid, name)) = row {
                    out.push(HeldLock {
                        oid,
                        name,
                        lock: TableLock::AccessExclusive,
                        view: false,
                    });
                }
            }
        }
    }
    Ok(out)
}

/// The constraints the pending statements already read add or drop, as the
/// run will find them when it reaches the next one: by (table oid, name),
/// `Some(references)` for one an earlier statement adds (`references`, the
/// table a foreign key names), `None` for one an earlier statement drops.
/// A constraint no earlier statement names is read from the catalog. Steps
/// never create tables or drop columns, so constraints are the only state a
/// pending statement's skip check can see change before it runs.
type ConstraintsInRun = HashMap<(i64, String), Option<Option<String>>>;

/// The oid of `table` (a name `to_regclass` reads), None when it's absent.
async fn table_oid(conn: &mut sqlx::PgConnection, table: &str) -> sqlx::Result<Option<i64>> {
    sqlx::query_scalar("SELECT to_regclass($1)::oid::int8")
        .bind(table)
        .fetch_one(conn)
        .await
}

/// The table locks a pending statement will take when the run reaches it,
/// by the same checks the run makes there: nothing when it will be skipped.
/// A constraint an earlier pending statement adds or drops is judged as that
/// statement leaves it (`in_run`), not as the catalog has it now: a drop of
/// a CHECK followed by an add of a foreign key of the same name runs the
/// add, and a drop of a foreign key an earlier step adds locks both its
/// tables.
async fn pending_statement_locks(
    conn: &mut sqlx::PgConnection,
    stmt: &str,
    kind: &StepStatement,
    in_run: &mut ConstraintsInRun,
) -> sqlx::Result<Vec<HeldLock>> {
    let runs = match kind {
        StepStatement::AddColumns {
            table,
            columns,
            if_exists,
        } => !nothing_to_add(conn, table, columns, *if_exists).await?,
        StepStatement::SetUnlogged { table } => !is_unlogged(conn, table).await?,
        StepStatement::AddConstraint { table, name } => {
            let Some(oid) = table_oid(conn, table).await? else {
                // An absent table: the statement fails, or does nothing under
                // `IF EXISTS`; its targets resolve to the tables that exist.
                return resolve_locks(conn, &lock_targets(stmt, kind)).await;
            };
            let key = (oid, name.clone());
            let present = match in_run.get(&key) {
                Some(state) => state.is_some(),
                None => constraint_exists(conn, table, name).await?,
            };
            if !present {
                in_run.insert(key, Some(foreign_key_reference(stmt)));
            }
            !present
        }
        StepStatement::DropConstraint { table, name } => {
            if let Some(oid) = table_oid(conn, table).await? {
                let key = (oid, name.clone());
                if let Some(state) = in_run.insert(key, None) {
                    // Added or dropped by an earlier pending statement.
                    let Some(references) = state else {
                        return Ok(Vec::new());
                    };
                    let mut targets = vec![LockTarget::Table {
                        table: table.clone(),
                        lock: TableLock::AccessExclusive,
                    }];
                    targets.extend(references.map(|r| LockTarget::Table {
                        table: r,
                        lock: TableLock::AccessExclusive,
                    }));
                    return resolve_locks(conn, &targets).await;
                }
            }
            // As the catalog has it: nothing when the constraint isn't there.
            true
        }
        StepStatement::CreateFunction { .. } | StepStatement::Plain => true,
    };
    if !runs {
        return Ok(Vec::new());
    }
    resolve_locks(conn, &lock_targets(stmt, kind)).await
}

/// Adds `locks` to the up-front `set`: a table once, by oid, at its first
/// appearance, in the strongest mode any statement needs. Views stay out.
fn merge_locks(set: &mut Vec<HeldLock>, locks: Vec<HeldLock>) {
    for lock in locks.into_iter().filter(|l| !l.view) {
        match set.iter_mut().find(|held| held.oid == lock.oid) {
            Some(held) => held.lock = held.lock.max(lock.lock),
            None => set.push(lock),
        }
    }
}

/// The steps of `pending` (linted, in order) with a statement that
/// backfills (`UPDATE`) or rewrites (`SET UNLOGGED`) a table. Run with a
/// non-empty up-front set, such a statement holds every table of the set for
/// its whole length; the run warns and logs them with its commit line.
fn backfills<'a>(pending: impl Iterator<Item = &'a LintedStep>) -> Vec<String> {
    pending
        .filter(|(_, statements)| {
            statements.iter().any(|(stmt, kind)| {
                matches!(kind, StepStatement::SetUnlogged { .. })
                    || words(stmt).first().is_some_and(|w| upper(w) == "UPDATE")
            })
        })
        .map(|(name, _)| name.clone())
        .collect()
}

/// The up-front set of `statements`, the pending steps' in order: every
/// table that exists now and that one of them will lock, once, in the
/// strongest mode they need, in order of first appearance. Each statement
/// is judged as the earlier ones leave the constraints
/// ([`pending_statement_locks`]).
async fn up_front_set<'a>(
    conn: &mut sqlx::PgConnection,
    statements: impl Iterator<Item = &'a (String, StepStatement)>,
) -> sqlx::Result<Vec<HeldLock>> {
    let mut set = Vec::new();
    let mut in_run = ConstraintsInRun::new();
    for (stmt, kind) in statements {
        let locks = pending_statement_locks(conn, stmt, kind, &mut in_run).await?;
        merge_locks(&mut set, locks);
    }
    Ok(set)
}

/// How many attempts the up-front lock makes before the run fails, probes
/// included, and how long the writers go on after a failed attempt.
const EXCLUSIVE_LOCK_ATTEMPTS: u32 = 10;
const EXCLUSIVE_LOCK_PAUSE: std::time::Duration = if cfg!(test) {
    std::time::Duration::from_millis(300)
} else {
    std::time::Duration::from_secs(1)
};
/// Each table's share of an attempt's budget ([`attempt_budget_ms`]).
const EXCLUSIVE_LOCK_PER_TABLE_MS: u64 = 400;
/// What the autovacuum cancel probe waits past `deadlock_timeout`: the
/// worker's time to abort and release ([`probe_timeout_ms`]).
const EXCLUSIVE_LOCK_PROBE_MARGIN_MS: u64 = 200;

/// The most one attempt waits for the whole set: n shares of
/// [`EXCLUSIVE_LOCK_PER_TABLE_MS`], never past 0.8 × `deadlock_timeout`
/// (`dt_ms`), and at least 1 ms. Each `LOCK` waits for what is left of it,
/// so one slow holder can use all of it. Below `deadlock_timeout`, a
/// session that starts waiting on one of our tables during the attempt
/// can't have its deadlock check run before the attempt ends.
fn attempt_budget_ms(n: usize, dt_ms: u64) -> u64 {
    let shares = u64::try_from(n)
        .unwrap_or(u64::MAX)
        .saturating_mul(EXCLUSIVE_LOCK_PER_TABLE_MS);
    shares.min(dt_ms.saturating_mul(4) / 5).max(1)
}

/// How long the autovacuum cancel probe waits: past `deadlock_timeout`, so
/// our own deadlock check runs and cancels the worker blocking us.
fn probe_timeout_ms(dt_ms: u64) -> u64 {
    dt_ms.saturating_add(EXCLUSIVE_LOCK_PROBE_MARGIN_MS)
}

/// Whether an attempt that failed with SQLSTATE `code` is tried again:
/// 55P03 (`lock_not_available`, our `lock_timeout`) and 40P01
/// (`deadlock_detected`). Anything else, a cancel (57014) or a lost
/// connection included, fails the run.
fn retryable_code(code: Option<&str>) -> bool {
    matches!(code, Some("55P03" | "40P01"))
}

/// The SQLSTATE of a database error, None for any other error.
fn sqlstate(e: &sqlx::Error) -> Option<String> {
    e.as_database_error()
        .and_then(|d| d.code())
        .map(|c| c.into_owned())
}

fn retryable(e: &sqlx::Error) -> bool {
    retryable_code(sqlstate(e).as_deref())
}

/// A session holding a lock on a table, as the holders report reads it, or
/// a prepared transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Holder {
    /// None for a prepared transaction: it holds its locks with no backend.
    pid: Option<i32>,
    /// A prepared transaction's gid (`pg_prepared_xacts`); None for a
    /// session. It holds its locks until `COMMIT PREPARED` or `ROLLBACK
    /// PREPARED` ends it, so it is never a worker to cancel.
    prepared: Option<String>,
    application: String,
    mode: String,
    age: String,
    /// `pg_stat_activity.backend_type`, NULL when PostgreSQL hides the row
    /// (no `pg_read_all_stats`, a role the caller isn't a member of).
    backend_type: Option<String>,
    /// No role (`usesysid` NULL): a server process, never a client session
    /// ([`CLIENT_SESSION`]).
    server_process: bool,
    /// An autovacuum to prevent wraparound, which PostgreSQL never cancels;
    /// None when the query is hidden.
    wraparound: Option<bool>,
}

impl std::fmt::Display for Holder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.pid.is_none() {
            let gid = self.prepared.as_deref().unwrap_or("?");
            return write!(
                f,
                "prepared transaction '{gid}' {} {} (COMMIT PREPARED or ROLLBACK PREPARED '{gid}' ends it)",
                self.mode, self.age
            );
        }
        let kind = match (&self.backend_type, self.server_process) {
            (Some(t), _) => t.as_str(),
            (None, true) => "hidden server process",
            (None, false) => "hidden session",
        };
        let wraparound = match self.wraparound {
            Some(true) => " (to prevent wraparound)",
            None if self.server_process => " (wraparound unknown)",
            _ => "",
        };
        write!(
            f,
            "{} {} {} {} {kind}{wraparound}",
            self.pid.unwrap_or_default(),
            self.application,
            self.mode,
            self.age
        )
    }
}

/// Whether `holder` is an autovacuum worker PostgreSQL would cancel for a
/// waiter: `autovacuum worker`, not to prevent wraparound. A hidden row
/// without a role is a server process, which on a primary is almost always
/// an autovacuum worker; its query is hidden too, so it counts as
/// cancellable. A wrong guess costs one probe that times out: its run time,
/// with no reader or writer stall. A prepared transaction never is.
fn cancellable_worker(holder: &Holder) -> bool {
    if holder.pid.is_none() {
        return false;
    }
    match holder.backend_type.as_deref() {
        Some("autovacuum worker") => holder.wraparound != Some(true),
        Some(_) => false,
        None => holder.server_process,
    }
}

/// Whether a failed attempt's table takes the autovacuum cancel probe: of
/// its `holders`, those whose granted mode conflicts with the probe's
/// (SHARE UPDATE EXCLUSIVE) are at least one, and every one is a worker
/// `is_worker` accepts ([`cancellable_worker`] in production). Readers and
/// writers don't conflict with the probe, so they neither block it nor rule
/// it out: on a busy table they are always among the holders, granted the
/// instant the failed attempt's wait ends.
fn probe_wanted(holders: &[Holder], is_worker: &dyn Fn(&Holder) -> bool) -> bool {
    let probe = TableLock::ShareUpdateExclusive.conflicting_modes();
    let mut blocking = holders
        .iter()
        .filter(|h| probe.contains(&h.mode.as_str()))
        .peekable();
    blocking.peek().is_some() && blocking.all(is_worker)
}

/// One `table_holders` row: pid, prepared gid, application, granted mode,
/// transaction age, backend type, server process (no user), wraparound
/// marker.
type HolderRow = (
    Option<i32>,
    Option<String>,
    String,
    String,
    String,
    Option<String>,
    bool,
    Option<bool>,
);

/// The sessions, and the prepared transactions, holding a granted lock on
/// `table` (a name `to_regclass` reads) that conflicts with `lock`. A
/// prepared transaction's locks have no pid: its gid is found through the
/// lock it holds on its own transaction id, which shares the relation
/// lock's virtual transaction. The query text is never returned.
async fn table_holders(
    conn: &mut sqlx::PgConnection,
    table: &str,
    lock: TableLock,
) -> sqlx::Result<Vec<Holder>> {
    let modes: Vec<&str> = lock.conflicting_modes().to_vec();
    // A diagnostic: in its own savepoint, so that its failure (a statement
    // timeout, say) leaves the run's transaction usable and its own error is
    // the one reported. PostgreSQL reads `pg_stat_activity` once per
    // transaction and keeps that copy: without the clear, a session that
    // connected after the run's first read of it (the release's
    // other-sessions check, an earlier attempt's report) has no row, and
    // reads as a hidden session.
    sqlx::raw_sql("SAVEPOINT table_holders; SELECT pg_stat_clear_snapshot()")
        .execute(&mut *conn)
        .await?;
    let read: sqlx::Result<Vec<HolderRow>> =
        sqlx::query_as(
            "SELECT l.pid, p.gid, coalesce(nullif(a.application_name, ''), '-'), l.mode, \
                    coalesce((now() - coalesce(a.xact_start, p.prepared))::text, '-'), a.backend_type, \
                    a.pid IS NOT NULL AND a.usesysid IS NULL, \
                    CASE WHEN a.backend_type IS NULL THEN NULL \
                         ELSE coalesce(a.query LIKE '%(to prevent wraparound)%', false) END \
             FROM pg_locks l \
             LEFT JOIN pg_stat_activity a ON a.pid = l.pid \
             LEFT JOIN LATERAL ( \
                 SELECT x.gid, x.prepared FROM pg_prepared_xacts x \
                 WHERE l.pid IS NULL AND x.transaction IN ( \
                     SELECT t.transactionid FROM pg_locks t \
                     WHERE t.pid IS NULL AND t.locktype = 'transactionid' \
                       AND t.virtualtransaction = l.virtualtransaction) \
                 LIMIT 1) p ON true \
             WHERE l.locktype = 'relation' AND l.relation = to_regclass($1) AND l.granted \
               AND l.database = (SELECT oid FROM pg_catalog.pg_database WHERE datname = current_database()) \
               AND l.mode = ANY ($2) AND l.pid IS DISTINCT FROM pg_backend_pid() \
             ORDER BY coalesce(a.xact_start, p.prepared)",
        )
        .bind(table)
        .bind(&modes)
        .fetch_all(&mut *conn)
        .await;
    sqlx::raw_sql(if read.is_ok() {
        "RELEASE SAVEPOINT table_holders"
    } else {
        "ROLLBACK TO SAVEPOINT table_holders; RELEASE SAVEPOINT table_holders"
    })
    .execute(&mut *conn)
    .await?;
    Ok(read?
        .into_iter()
        .map(
            |(pid, prepared, application, mode, age, backend_type, server_process, wraparound)| {
                Holder {
                    pid,
                    prepared,
                    application,
                    mode,
                    age,
                    backend_type,
                    server_process,
                    wraparound,
                }
            },
        )
        .collect())
}

fn holders_text(holders: &sqlx::Result<Vec<Holder>>) -> String {
    match holders {
        Ok(rows) => rows
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; "),
        Err(e) => format!("(not read: {e})"),
    }
}

/// One attempt of [`lock_up_front`]. A run counts them for its commit line;
/// the tests read each one.
#[derive(Debug, Clone)]
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "a run counts the attempts; the tests read each one"
    )
)]
struct LockAttempt {
    /// The autovacuum cancel probe of one table, or the whole set.
    probe: bool,
    started: std::time::Instant,
    ended: std::time::Instant,
    /// The table it failed on (for a probe: wasn't granted on), and the
    /// SQLSTATE; `None` for a timeout before the `LOCK` was sent.
    failed: Option<(String, Option<String>)>,
}

/// Locks `set` in order, in one savepoint per attempt, each `LOCK` waiting
/// for what is left of `budget_ms`. A failed attempt (55P03 or 40P01) is
/// rolled back to its savepoint, which releases its locks and its
/// `lock_timeout`; the holders of every table are logged, and the writers go
/// on for [`EXCLUSIVE_LOCK_PAUSE`]. When the failed table's holders call for
/// it ([`probe_wanted`] with `is_worker`), the next attempt is the
/// autovacuum cancel probe: that table alone, in SHARE UPDATE EXCLUSIVE
/// whatever its mode in the set, so no reader or writer waits on it,
/// waiting [`probe_timeout_ms`], so our deadlock check cancels the worker
/// blocking us. It is rolled back whatever the outcome, and the normal
/// attempt follows with no pause. A probe holds no table of the set, so no
/// cycle can form through it; it counts as an attempt and is never the last.
/// Any other error, in an attempt or in the probe (a cancel, a lost
/// connection), fails the run at once. `dt_ms` is the server's
/// `deadlock_timeout` in production; a test passes its own, as it passes
/// `budget_ms`. On success the session's own `lock_timeout` is put back.
async fn lock_up_front(
    conn: &mut sqlx::PgConnection,
    set: &[HeldLock],
    budget_ms: u64,
    dt_ms: u64,
    is_worker: &(dyn Fn(&Holder) -> bool + Sync),
) -> Result<Vec<LockAttempt>, MigrateError> {
    let own: String = sqlx::query_scalar("SELECT current_setting('lock_timeout')")
        .fetch_one(&mut *conn)
        .await?;
    let tables = set
        .iter()
        .map(|l| l.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let budget = std::time::Duration::from_millis(budget_ms);
    let mut attempts: Vec<LockAttempt> = Vec::new();
    // The table to probe, and the pids of the workers that blocked it.
    let mut probe: Option<(&HeldLock, String)> = None;
    for attempt in 1..=EXCLUSIVE_LOCK_ATTEMPTS {
        sqlx::raw_sql("SAVEPOINT exclusive_lock")
            .execute(&mut *conn)
            .await?;
        if let Some((lock, workers)) = probe.take()
            && attempt < EXCLUSIVE_LOCK_ATTEMPTS
        {
            let started = std::time::Instant::now();
            sqlx::query("SELECT set_config('lock_timeout', $1, true)")
                .bind(format!("{}ms", probe_timeout_ms(dt_ms)))
                .execute(&mut *conn)
                .await?;
            let outcome = sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
                "LOCK TABLE ONLY {} IN {} MODE",
                lock.name,
                TableLock::ShareUpdateExclusive.sql()
            )))
            .execute(&mut *conn)
            .await;
            // Whatever the outcome: the probe's lock is never held out of
            // the set's order.
            sqlx::raw_sql("ROLLBACK TO SAVEPOINT exclusive_lock; RELEASE SAVEPOINT exclusive_lock")
                .execute(&mut *conn)
                .await?;
            let failed = match outcome {
                Ok(_) => None,
                Err(e) if retryable(&e) => Some((lock.name.clone(), sqlstate(&e))),
                Err(e) => return Err(e.into()),
            };
            tracing::warn!(%tables, table = %lock.name, attempt, attempts = EXCLUSIVE_LOCK_ATTEMPTS,
                %workers, probe_ms = probe_timeout_ms(dt_ms), granted = failed.is_none(),
                "schema migrate: probed an autovacuum blocking the up-front table lock; the full attempt follows");
            attempts.push(LockAttempt {
                probe: true,
                started,
                ended: std::time::Instant::now(),
                failed,
            });
            continue;
        }
        let started = std::time::Instant::now();
        let mut failed: Option<(&HeldLock, Option<String>)> = None;
        for lock in set {
            let left = budget.saturating_sub(started.elapsed()).as_millis();
            if left < 1 {
                failed = Some((lock, None));
                break;
            }
            sqlx::query("SELECT set_config('lock_timeout', $1, true)")
                .bind(format!("{left}ms"))
                .execute(&mut *conn)
                .await?;
            match sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
                "LOCK TABLE ONLY {} IN {} MODE",
                lock.name,
                lock.lock.sql()
            )))
            .execute(&mut *conn)
            .await
            {
                Ok(_) => {}
                Err(e) if retryable(&e) => {
                    let code = sqlstate(&e);
                    failed = Some((lock, code));
                    break;
                }
                Err(e) => return Err(e.into()),
            }
        }
        let Some((at, code)) = failed else {
            sqlx::query("SELECT set_config('lock_timeout', $1, true)")
                .bind(&own)
                .execute(&mut *conn)
                .await?;
            sqlx::raw_sql("RELEASE SAVEPOINT exclusive_lock")
                .execute(&mut *conn)
                .await?;
            attempts.push(LockAttempt {
                probe: false,
                started,
                ended: std::time::Instant::now(),
                failed: None,
            });
            return Ok(attempts);
        };
        // Also undoes the attempt's set_config.
        sqlx::raw_sql("ROLLBACK TO SAVEPOINT exclusive_lock; RELEASE SAVEPOINT exclusive_lock")
            .execute(&mut *conn)
            .await?;
        let ended = std::time::Instant::now();
        for lock in set {
            let holders = table_holders(conn, &lock.name, lock.lock).await;
            if lock.oid == at.oid
                && let Ok(rows) = &holders
                && probe_wanted(rows, &|row| is_worker(row))
            {
                let conflicting = TableLock::ShareUpdateExclusive.conflicting_modes();
                let workers = rows
                    .iter()
                    .filter(|h| conflicting.contains(&h.mode.as_str()))
                    .filter_map(|h| h.pid)
                    .map(|pid| pid.to_string())
                    .collect::<Vec<_>>()
                    .join(", ");
                probe = Some((at, workers));
            }
            tracing::warn!(%tables, table = %lock.name, failed_on = %at.name, mode = lock.lock.sql(),
                sqlstate = code.as_deref().unwrap_or("budget"), attempt, attempts = EXCLUSIVE_LOCK_ATTEMPTS,
                budget_ms, holders = %holders_text(&holders),
                "schema migrate: the up-front table lock wasn't granted; retrying after the writers go on");
        }
        attempts.push(LockAttempt {
            probe: false,
            started,
            ended,
            failed: Some((at.name.clone(), code)),
        });
        if attempt < EXCLUSIVE_LOCK_ATTEMPTS {
            tokio::time::sleep(EXCLUSIVE_LOCK_PAUSE).await;
        }
    }
    Err(MigrateError::ExclusiveLock {
        tables,
        attempts: EXCLUSIVE_LOCK_ATTEMPTS,
    })
}

/// `deadlock_timeout` in milliseconds, as this session runs it.
async fn deadlock_timeout_ms(conn: &mut sqlx::PgConnection) -> sqlx::Result<u64> {
    let ms: i64 = sqlx::query_scalar(
        "SELECT setting::int8 FROM pg_catalog.pg_settings WHERE name = 'deadlock_timeout'",
    )
    .fetch_one(conn)
    .await?;
    Ok(u64::try_from(ms).unwrap_or(0))
}

/// Runs a step statement that was not skipped. Every one but an `UPDATE`
/// runs with [`run_exclusive`]'s bound: a lock the up-front set holds in
/// its mode or a stronger one is granted at once, and so is one on a table
/// the run created (a 0013/0016 prerequisite, invisible to other sessions),
/// so the bound only fires on a lock the set missed, and then the statement
/// waits at most that long, never without a bound. An `UPDATE` keeps the
/// session's own `lock_timeout`: its waits are on rows.
///
/// Its predicted table locks are checked first, by oid, against the set:
/// one the set doesn't hold means drift in the skip checks (a table whose
/// state changed between the run's start and this statement) and is logged.
/// A view stays out of the set without a warning. `strict`
/// ([`STRICT_LOCKS`]) makes such a miss a panic instead, and after the
/// statement checks the locks it really took ([`uncovered_locks`]), so a
/// test whose steps the set misses, or whose targets misread a statement,
/// fails.
async fn run_step_statement(
    conn: &mut sqlx::PgConnection,
    step: &str,
    stmt: &str,
    kind: &StepStatement,
    set: &[HeldLock],
    made: &HashSet<Object>,
    strict: bool,
) -> sqlx::Result<()> {
    let locks = resolve_locks(conn, &lock_targets(stmt, kind)).await?;
    for lock in &locks {
        if lock.view
            || set
                .iter()
                .any(|held| held.oid == lock.oid && held.lock >= lock.lock)
        {
            continue;
        }
        let mut created = false;
        for object in made {
            if let Object::Relation(r) = object {
                let oid: Option<i64> = sqlx::query_scalar("SELECT to_regclass($1)::oid::int8")
                    .bind(r)
                    .fetch_one(&mut *conn)
                    .await?;
                if oid == Some(lock.oid) {
                    created = true;
                    break;
                }
            }
        }
        if created {
            continue;
        }
        tracing::warn!(%step, table = %lock.name, mode = lock.lock.sql(),
            "schema migrate: a step statement locks a table the up-front lock doesn't hold in its mode; it waits at most the bounded time");
        if strict {
            panic!(
                "step {step}: {} in {} mode is not in the up-front set",
                lock.name,
                lock.lock.sql()
            );
        }
    }
    // What the run already holds outside the set (a schema release, the
    // ledger's creation) isn't this statement's.
    let before = if strict {
        uncovered_locks(conn, set, made).await?
    } else {
        Vec::new()
    };
    if words(stmt).first().is_some_and(|w| upper(w) == "UPDATE") {
        sqlx::raw_sql(sqlx::AssertSqlSafe(stmt.to_owned()))
            .execute(&mut *conn)
            .await?;
    } else {
        run_exclusive(conn, stmt).await?;
    }
    if strict {
        let missed: Vec<_> = uncovered_locks(conn, set, made)
            .await?
            .into_iter()
            .filter(|lock| !before.contains(lock))
            .collect();
        assert!(
            missed.is_empty(),
            "step {step}: the statement took locks the up-front set doesn't cover: {missed:?}\n{stmt}"
        );
    }
    Ok(())
}

/// The locks this session holds above ROW EXCLUSIVE on a table (or a
/// partitioned table) that the run didn't create and that `set` doesn't
/// cover ([`TableLock::covers`]), as `(table, pg_locks.mode)`. The forms a
/// step takes reach no other relation kind with such a lock but the index a
/// `DROP INDEX` drops, whose table the set holds. ROW EXCLUSIVE and weaker
/// (a backfill's writes and reads) stay outside the set by design.
async fn uncovered_locks(
    conn: &mut sqlx::PgConnection,
    set: &[HeldLock],
    made: &HashSet<Object>,
) -> sqlx::Result<Vec<(String, String)>> {
    let created: Vec<String> = made
        .iter()
        .filter_map(|object| match object {
            Object::Relation(r) => Some(r.clone()),
            _ => None,
        })
        .collect();
    let held: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT l.relation::int8, l.relation::regclass::text, l.mode \
         FROM pg_catalog.pg_locks l JOIN pg_catalog.pg_class c ON c.oid = l.relation \
         WHERE l.pid = pg_backend_pid() AND l.locktype = 'relation' AND l.granted \
           AND c.relkind IN ('r', 'p') AND l.relation::int8 >= 16384 \
           AND l.mode IN ('ShareUpdateExclusiveLock', 'ShareLock', 'ShareRowExclusiveLock', \
                          'ExclusiveLock', 'AccessExclusiveLock') \
           AND l.relation NOT IN (SELECT to_regclass(n)::oid FROM unnest($1::text[]) AS n \
                                  WHERE to_regclass(n) IS NOT NULL) \
         ORDER BY 2, 3",
    )
    .bind(&created)
    .fetch_all(conn)
    .await?;
    Ok(held
        .into_iter()
        .filter(|(oid, _, mode)| {
            !set.iter()
                .any(|lock| lock.oid == *oid && lock.lock.covers(mode))
        })
        .map(|(_, table, mode)| (table, mode))
        .collect())
}

/// What a database lacks of the layout: objects absent, and columns absent
/// from tables that exist.
#[derive(Debug, Default)]
pub struct Gaps {
    pub objects: Vec<Object>,
    pub columns: Vec<String>,
    /// Exact objects retired by a reviewed schema release, still present.
    pub retired: Vec<String>,
}

impl Gaps {
    /// The gaps serve cannot run with (every missing object but an index).
    pub fn fatal(&self) -> Vec<String> {
        self.objects
            .iter()
            .filter(|o| !matches!(o, Object::Index(_)))
            .map(|o| o.to_string())
            .chain(self.columns.iter().map(|c| format!("column {c}")))
            .chain(self.retired.iter().map(|c| format!("retired {c}")))
            .collect()
    }

    pub fn indexes(&self) -> Vec<String> {
        self.objects
            .iter()
            .filter(|o| matches!(o, Object::Index(_)))
            .map(|o| o.to_string())
            .collect()
    }
}

/// The layout's gaps in the database `pool` reaches (read-only).
pub async fn gaps(pool: &PgPool, sql: &str) -> Result<Gaps, LayoutError> {
    let plan = plan(sql)?;
    let mut conn = pool.acquire().await?;
    Ok(gaps_on(&mut conn, &plan).await?)
}

async fn gaps_on(conn: &mut sqlx::PgConnection, plan: &[Planned]) -> sqlx::Result<Gaps> {
    let mut out = Gaps {
        retired: retired_voice_objects(conn).await?,
        ..Default::default()
    };
    for p in plan {
        if let Step::Create { object, columns } = &p.step {
            if !exists(&mut *conn, object).await? {
                out.objects.push(object.clone());
            } else if let Object::Relation(table) = object
                && !columns.is_empty()
            {
                for c in missing_columns(&mut *conn, table, columns).await? {
                    out.columns.push(format!("{table}.{c}"));
                }
            }
        }
    }
    Ok(out)
}

const LEDGER: &str = "meta.schema_steps";

// Release 3 retires exactly this immutable historical step. Missing receipt
// means it never ran, not permission to recreate columns the release removed.
const RETIRED_VOICE_STEP: &str = "0020_social_voice_notifications";
const RETIRED_VOICE_SHA256: &str =
    "41c5172fe07ee74acad62a9e1fa3ae74e5eaeb51d2a13262146f20034faaef17";
const VOICE_RETIRED_SINCE: i32 = 3;

fn step_retired(step: &MigrationStep, version: i32) -> Result<bool, MigrateError> {
    if step.name != RETIRED_VOICE_STEP {
        return Ok(false);
    }
    if step.sha256 != RETIRED_VOICE_SHA256 {
        return Err(MigrateError::StepDrift {
            step: step.name.clone(),
            recorded: RETIRED_VOICE_SHA256.into(),
            embedded: step.sha256.clone(),
        });
    }
    Ok(version >= VOICE_RETIRED_SINCE)
}

/// Fresh bootstrap records only steps whose effects the current schema carries.
/// Retired SQL and any genuine historical receipt remain immutable.
pub fn fresh_steps(steps: Vec<MigrationStep>) -> Result<Vec<MigrationStep>, MigrateError> {
    let mut active = Vec::new();
    for step in steps {
        if !step_retired(&step, crate::SCHEMA_VERSION)? {
            active.push(step);
        }
    }
    Ok(active)
}

async fn retired_voice_objects(conn: &mut sqlx::PgConnection) -> sqlx::Result<Vec<String>> {
    if !matches!(read_stamp(conn).await?, Some((identity, version))
        if identity == crate::SCHEMA_IDENTITY && version >= VOICE_RETIRED_SINCE)
    {
        return Ok(Vec::new());
    }
    sqlx::query_scalar(
        "SELECT 'column social.communities.' || attname FROM pg_attribute \
         WHERE attrelid=to_regclass('social.communities') AND NOT attisdropped \
         AND attname IN ('voice_notification_scope','voice_notification_generation','voice_notification_expires_at') \
         UNION ALL SELECT 'constraint social.communities.communities_voice_notification_scope_check' \
         WHERE EXISTS (SELECT 1 FROM pg_constraint WHERE conrelid=to_regclass('social.communities') \
         AND conname='communities_voice_notification_scope_check') \
         UNION ALL SELECT 'index social.communities_voice_notifications_idx' \
         WHERE to_regclass('social.communities_voice_notifications_idx') IS NOT NULL ORDER BY 1",
    ).fetch_all(conn).await
}

/// The steps `meta.schema_steps` records, by name, with the digest recorded;
/// empty when the ledger table does not exist yet (a database stamped before
/// it: every step is pending there).
async fn recorded_steps(conn: &mut sqlx::PgConnection) -> sqlx::Result<HashMap<String, String>> {
    let ledger: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
        .bind(LEDGER)
        .fetch_one(&mut *conn)
        .await?;
    if !ledger {
        return Ok(HashMap::new());
    }
    let rows: Vec<(String, String)> = sqlx::query_as("SELECT step, sha256 FROM meta.schema_steps")
        .fetch_all(conn)
        .await?;
    Ok(rows.into_iter().collect())
}

/// Records `steps` as taken: `created_fresh` for a database `schema apply`
/// just created (their effects came with schema.sql), false for a step
/// `migrate` ran.
pub async fn record_steps<'e, E>(
    executor: E,
    steps: &[MigrationStep],
    created_fresh: bool,
) -> sqlx::Result<()>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let names: Vec<&str> = steps.iter().map(|s| s.name.as_str()).collect();
    let digests: Vec<&str> = steps.iter().map(|s| s.sha256.as_str()).collect();
    sqlx::query("INSERT INTO meta.schema_steps (step, sha256, created_fresh) SELECT n, d, $3 FROM unnest($1::text[], $2::text[]) AS t(n, d) ON CONFLICT (step) DO NOTHING")
        .bind(&names)
        .bind(&digests)
        .bind(created_fresh)
        .execute(executor)
        .await?;
    Ok(())
}

#[derive(Debug, Error)]
pub enum MigrateError {
    #[error(transparent)]
    Encoding(#[from] crate::EncodingError),
    #[error(transparent)]
    Layout(#[from] LayoutError),
    #[error("meta.schema is missing: an empty database takes `catalyst schema apply`, not migrate")]
    NotStamped,
    #[error(
        "the database is stamped {identity:?} version {version}; this binary's schema is {expected_identity:?} \
         version {expected_version}. `schema migrate` only brings a database of the same identity and version up \
         to this binary's layout; a database one version behind takes `schema migrate --release` with every \
         writer stopped, and any other version change is the explicit data-safe release procedure (DATABASE.md). \
         Nothing was applied."
    )]
    Incompatible {
        identity: String,
        version: i32,
        expected_identity: &'static str,
        expected_version: i32,
    },
    #[error(
        "the release to version {version} needs every other session of this database closed (stop every \
         writer, poller and administrative path first); {count} connected, applications: {applications}. \
         Nothing was applied.",
        version = crate::SCHEMA_VERSION
    )]
    SessionsConnected { count: usize, applications: String },
    #[error(
        "the database has these tables without columns this binary's schema.sql declares, and no step of \
         schemas/migrations/ adds them: {0}. `schema migrate` only creates missing objects and applies the recorded \
         additive steps, never an ALTER a step does not spell out; add a step (ADD COLUMN IF NOT EXISTS) for a column \
         a release added, or take the data-safe release procedure for a change that is not additive. Nothing was applied."
    )]
    Drift(String),
    #[error(
        "the concurrent build of index {0} ended invalid and was dropped; the steps and every other object are \
         applied. Run `catalyst schema migrate` again."
    )]
    InvalidIndex(String),
    #[error(
        "the steps and every object but the listed concurrent indexes are committed; building those concurrently \
         failed: {0}. Run `catalyst schema migrate` again."
    )]
    AfterCommit(Box<MigrateError>),
    #[error("{0} is listed in CONCURRENT_INDEXES, but {1}. Nothing was applied.")]
    NotConcurrent(String, &'static str),
    #[error(
        "the database retains objects retired by schema release 3: {0}. Inspect the release state; nothing was applied."
    )]
    RetiredDrift(String),
    #[error("schemas/migrations/{step}.sql is not an additive step: {why}. Nothing was applied.")]
    StepRefused { step: String, why: String },
    #[error(
        "meta.schema_steps records {step} with digest {recorded}, this binary's schemas/migrations/{step}.sql has {embedded}: \
         a step that already ran must never change (add a new one). Nothing was applied."
    )]
    StepDrift {
        step: String,
        recorded: String,
        embedded: String,
    },
    #[error("the layout has no {LEDGER} (schemas/00_content.sql) to record steps in")]
    NoLedger,
    #[error(
        "0013_island_receipt_retirement requires exactly the canonical CREATEs for social, social.island_admission_fences, social.island_cleanup_dispatches and social.island_takeover_receipts, in dependency order. Nothing was applied."
    )]
    ReceiptPrerequisites,
    #[error(
        "0016_report_upload_capabilities requires the canonical CREATE for explore.place_reports. Nothing was applied."
    )]
    ReportPrerequisite,
    #[error(
        "trigger {trigger} on {table}: its lock was not granted in {attempts} attempts (a write or a vacuum held {table} each time; the log names the sessions). Nothing was applied; the next run tries again."
    )]
    TriggerLock {
        trigger: String,
        table: String,
        attempts: u32,
    },
    #[error(
        "the steps' tables {tables}: their locks were not granted in {attempts} attempts (a session held one of them each time; the log names the sessions). Nothing was applied; the next run tries again."
    )]
    ExclusiveLock { tables: String, attempts: u32 },
    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),
}

/// What one `migrate` run did.
#[derive(Debug, Default)]
pub struct Migrated {
    /// The steps applied, in order.
    pub steps: Vec<String>,
    /// The objects created, including any explicit step prerequisites, once each.
    pub created: Vec<Object>,
    /// The views re-created in place (`CREATE OR REPLACE VIEW`).
    pub views: Vec<Object>,
    /// The version the run released the database to, when `--release` found it one version behind.
    pub released: Option<i32>,
    /// The indexes of [`CONCURRENT_INDEXES`] built with `CREATE INDEX
    /// CONCURRENTLY` after the transaction.
    pub built_concurrently: Vec<Object>,
    /// Invalid indexes of the layout that are not listed, left as they are:
    /// a concurrent build by hand that failed or is still running. Status
    /// reports each as missing; once it is dropped (`DROP INDEX
    /// CONCURRENTLY`), the next run creates it.
    pub invalid_kept: Vec<Object>,
    /// When the first trigger created on a table that was there before the
    /// run took its lock ([`create_trigger_bounded`]): the lock is held from
    /// then until the commit, and the run logs that span.
    pub trigger_lock_since: Option<std::time::Instant>,
    /// When the run took the up-front table locks of its pending steps
    /// ([`lock_up_front`]): they're held from then until the commit, and the
    /// run logs that span with the steps it ran under them.
    pub exclusive_lock_since: Option<std::time::Instant>,
    /// The tables locked up front, in the order they were taken.
    pub exclusive_lock_tables: Vec<String>,
    /// The attempts the up-front lock took, probes included.
    pub exclusive_lock_attempts: u32,
    /// The pending steps that backfill (`UPDATE`) or rewrite (`SET
    /// UNLOGGED`) a table while the up-front set is held: the set stays
    /// locked for their whole length ([`backfills`]).
    pub backfills_under_lock: Vec<String>,
}

impl Migrated {
    pub fn is_empty(&self) -> bool {
        self.released.is_none()
            && self.steps.is_empty()
            && self.created.is_empty()
            && self.built_concurrently.is_empty()
    }
}

/// A stamp one version behind this binary's: what `RELEASE_SQL` accepts.
fn release_pending(stamp: &Option<(String, i32)>) -> bool {
    matches!(stamp, Some((identity, version))
        if identity == crate::SCHEMA_IDENTITY && *version == crate::SCHEMA_VERSION - 1)
}

/// The `pg_stat_activity` predicate for a client session, the sessions that
/// block the release. PostgreSQL hides `backend_type` (NULL) for a session of
/// a role the caller is not a member of, unless the caller has
/// `pg_read_all_stats`; such a row counts as a client session. A hidden row
/// without a role (`usesysid` NULL) is a server process, such as an
/// autovacuum worker, never a client session.
pub const CLIENT_SESSION: &str = "(backend_type = 'client backend' \
     OR (backend_type IS NULL AND usesysid IS NOT NULL))";

/// The application name of every other client session of this database
/// (`-` when unset or hidden).
async fn other_sessions(conn: &mut sqlx::PgConnection) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT coalesce(nullif(application_name, ''), '-') \
         FROM pg_stat_activity \
         WHERE datname = current_database() AND pid <> pg_backend_pid() \
           AND {CLIENT_SESSION} \
         ORDER BY 1"
    )))
    .fetch_all(conn)
    .await
}

async fn read_stamp(conn: &mut sqlx::PgConnection) -> sqlx::Result<Option<(String, i32)>> {
    let stamped: bool = sqlx::query_scalar("SELECT to_regclass('meta.schema') IS NOT NULL")
        .fetch_one(&mut *conn)
        .await?;
    if !stamped {
        return Ok(None);
    }
    sqlx::query_as("SELECT identity, version FROM meta.schema WHERE id = 1")
        .fetch_optional(conn)
        .await
}

fn check_stamp(stamp: Option<(String, i32)>) -> Result<(), MigrateError> {
    match stamp {
        None => Err(MigrateError::NotStamped),
        Some((identity, version))
            if identity == crate::SCHEMA_IDENTITY && version == crate::SCHEMA_VERSION =>
        {
            Ok(())
        }
        Some((identity, version)) => Err(MigrateError::Incompatible {
            identity,
            version,
            expected_identity: crate::SCHEMA_IDENTITY,
            expected_version: crate::SCHEMA_VERSION,
        }),
    }
}

/// Shared by the planner regression and executor: recorded identical steps never replay.
fn step_needs_apply(step: &MigrationStep, recorded: Option<&str>) -> Result<bool, MigrateError> {
    match recorded {
        Some(digest) if digest == step.sha256 => Ok(false),
        Some(digest) => Err(MigrateError::StepDrift {
            step: step.name.clone(),
            recorded: digest.into(),
            embedded: step.sha256.clone(),
        }),
        None => Ok(true),
    }
}

// This one step can meet a database older than the receipt tables themselves.
// Keep its bounded dependency chain in the canonical plan, never alternate DDL.
const RECEIPT_RETIREMENT: &str = "0013_island_receipt_retirement";
const RECEIPTS: &str = "social.island_takeover_receipts";

fn receipt_prerequisites(plan: &[Planned]) -> Result<Vec<&Planned>, MigrateError> {
    let expected = [
        Object::Schema("social".into()),
        Object::Relation("social.island_admission_fences".into()),
        Object::Relation("social.island_cleanup_dispatches".into()),
        Object::Relation(RECEIPTS.into()),
    ];
    let selected: Vec<_> = plan
        .iter()
        .filter(|p| matches!(&p.step, Step::Create { object, .. } if expected.contains(object)))
        .collect();
    let actual: Vec<_> = selected
        .iter()
        .filter_map(|p| {
            if let Step::Create { object, .. } = &p.step {
                Some(object)
            } else {
                None
            }
        })
        .collect();
    if actual != expected.iter().collect::<Vec<_>>() {
        return Err(MigrateError::ReceiptPrerequisites);
    }
    Ok(selected)
}

const REPORT_CAPABILITIES: &str = "0016_report_upload_capabilities";
const REPORTS: &str = "explore.place_reports";

fn report_prerequisite(plan: &[Planned]) -> Result<&Planned, MigrateError> {
    let mut selected = plan.iter().filter(|p| matches!(&p.step, Step::Create { object: Object::Relation(name), .. } if name == REPORTS));
    let report = selected.next().ok_or(MigrateError::ReportPrerequisite)?;
    if selected.next().is_some() {
        return Err(MigrateError::ReportPrerequisite);
    }
    Ok(report)
}

async fn create_missing(
    conn: &mut sqlx::PgConnection,
    object: &Object,
    sql: &str,
    made: &mut HashSet<Object>,
    done: &mut Migrated,
) -> Result<(), MigrateError> {
    if !exists(conn, object).await? {
        if let Object::Index(name) = object
            && present(conn, name).await?
        {
            // An invalid index of that name: a concurrent build by hand that
            // failed or still runs. Dropping it here would hold ACCESS
            // EXCLUSIVE on its table until the commit, and wait behind a
            // running build that waits for this transaction.
            tracing::warn!(index = %name, "schema migrate: an invalid index is left as it is; \
                drop it (DROP INDEX CONCURRENTLY) once no build of it runs, and the next run creates it");
            done.invalid_kept.push(object.clone());
            return Ok(());
        }
        match object {
            Object::Trigger { name, table } if !made.contains(&Object::Relation(table.clone())) => {
                create_trigger_bounded(conn, name, table, sql).await?;
                done.trigger_lock_since
                    .get_or_insert_with(std::time::Instant::now);
            }
            _ => {
                sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()))
                    .execute(conn)
                    .await?;
            }
        }
        made.insert(object.clone());
        done.created.push(object.clone());
    } else if let Some(replace) = view_replacement(sql) {
        sqlx::raw_sql(sqlx::AssertSqlSafe(replace))
            .execute(conn)
            .await?;
        done.views.push(object.clone());
    }
    Ok(())
}

/// How long one attempt at a trigger on a table that was there before the
/// run waits for the table's lock, how many attempts a run makes, and how
/// long the writers go on between two attempts ([`create_trigger_bounded`]).
const TRIGGER_LOCK_TIMEOUT: &str = if cfg!(test) { "300ms" } else { "5s" };
const TRIGGER_LOCK_ATTEMPTS: u32 = 6;
const TRIGGER_LOCK_PAUSE: std::time::Duration = if cfg!(test) {
    std::time::Duration::from_millis(300)
} else {
    std::time::Duration::from_secs(5)
};

/// Creates trigger `name` on `table`, a table that was there before the run.
/// CREATE TRIGGER takes SHARE ROW EXCLUSIVE: it waits for every write in
/// flight on the table, every new write waits behind it, and once taken it is
/// held until the run commits. Each attempt waits at most
/// [`TRIGGER_LOCK_TIMEOUT`]; one that times out is rolled back to its
/// savepoint, the sessions holding a lock on the table are logged, the
/// writers go on for [`TRIGGER_LOCK_PAUSE`], and the next attempt starts.
/// After [`TRIGGER_LOCK_ATTEMPTS`] the run fails and applies nothing; the
/// next activation tries again. A write is thus held at most one attempt's
/// wait, never the whole of a long writer (an anti-wraparound vacuum, a bulk
/// load). The statements after it wait with the session's own
/// `lock_timeout` again, as after [`run_exclusive`].
async fn create_trigger_bounded(
    conn: &mut sqlx::PgConnection,
    name: &str,
    table: &str,
    sql: &str,
) -> Result<(), MigrateError> {
    let own: String = sqlx::query_scalar("SELECT current_setting('lock_timeout')")
        .fetch_one(&mut *conn)
        .await?;
    for attempt in 1..=TRIGGER_LOCK_ATTEMPTS {
        sqlx::raw_sql("SAVEPOINT trigger_lock")
            .execute(&mut *conn)
            .await?;
        sqlx::query("SELECT set_config('lock_timeout', $1, true)")
            .bind(TRIGGER_LOCK_TIMEOUT)
            .execute(&mut *conn)
            .await?;
        match sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()))
            .execute(&mut *conn)
            .await
        {
            Ok(_) => {
                sqlx::query("SELECT set_config('lock_timeout', $1, true)")
                    .bind(&own)
                    .execute(&mut *conn)
                    .await?;
                sqlx::raw_sql("RELEASE SAVEPOINT trigger_lock")
                    .execute(&mut *conn)
                    .await?;
                tracing::info!(trigger = %name, %table, attempt,
                    "schema migrate: trigger created; its table's writes wait for this run's commit");
                return Ok(());
            }
            Err(e) if is_lock_timeout(&e) => {
                // Also undoes the attempt's set_config: the next statement
                // waits with the session's own value.
                sqlx::raw_sql("ROLLBACK TO SAVEPOINT trigger_lock")
                    .execute(&mut *conn)
                    .await?;
                report_table_lockers(conn, name, table, attempt).await;
                if attempt < TRIGGER_LOCK_ATTEMPTS {
                    tokio::time::sleep(TRIGGER_LOCK_PAUSE).await;
                }
            }
            Err(e) => return Err(e.into()),
        }
    }
    Err(MigrateError::TriggerLock {
        trigger: name.to_owned(),
        table: table.to_owned(),
        attempts: TRIGGER_LOCK_ATTEMPTS,
    })
}

/// SQLSTATE 55P03, `lock_not_available`: what `lock_timeout` raises.
fn is_lock_timeout(e: &sqlx::Error) -> bool {
    sqlstate(e).as_deref() == Some("55P03")
}

/// Logs the sessions holding a lock on `table` that a trigger's attempt
/// timed out behind: every mode that conflicts with SHARE ROW EXCLUSIVE, so
/// not the readers ([`table_holders`]).
async fn report_table_lockers(
    conn: &mut sqlx::PgConnection,
    name: &str,
    table: &str,
    attempt: u32,
) {
    let holders = table_holders(conn, table, TableLock::ShareRowExclusive).await;
    tracing::warn!(trigger = %name, %table, attempt, attempts = TRIGGER_LOCK_ATTEMPTS,
        timeout = TRIGGER_LOCK_TIMEOUT, holders = %holders_text(&holders),
        "schema migrate: a trigger's lock wait timed out; retrying after the writers go on");
}

/// A `CREATE VIEW` as the `CREATE OR REPLACE VIEW` that brings an existing
/// view to the layout. A view holds no rows, and PostgreSQL refuses a
/// replacement that drops, renames or retypes a column, so the run is
/// additive by construction: a view that needs one of those is a reviewed
/// release.
fn view_replacement(sql: &str) -> Option<String> {
    let w = words(sql);
    (w.len() > 2 && upper(w[0]) == "CREATE" && upper(w[1]) == "VIEW")
        .then(|| format!("CREATE OR REPLACE{}", sql.trim_start()[6..].to_owned()))
}

/// Brings a stamped database of this binary's identity and version up to its
/// layout, in one transaction: the steps of `migrations` it has not recorded
/// (in order, each recorded as it goes), the layout check that rolls
/// everything back when a column is still missing (including any explicit
/// canonical receipt prerequisites created for pending 0013), then every object of
/// `sql` it lacks (and the follow-ups of the ones it creates); a view it has
/// is re-created in place, so a column a step added reaches the view. Returns
/// what it did. `sql` and `migrations` are this binary's own texts (`db::SCHEMA_SQL`,
/// `db::MIGRATIONS_SQL`), never input.
pub async fn migrate(pool: &PgPool, sql: &str, migrations: &str) -> Result<Migrated, MigrateError> {
    migrate_in_one(pool, sql, migrations, None, CONCURRENT_INDEXES).await
}

/// `migrate`, preceded by `release` (this binary's `db::RELEASE_SQL`) when the
/// database is stamped one version behind, all in the same transaction: a
/// refusal or failure anywhere leaves the database as it was. The release
/// runs only when no other client session is connected to the database, so
/// every writer, poller and administrative path is stopped first. A database
/// already at this binary's version takes the plain `migrate`.
pub async fn migrate_with_release(
    pool: &PgPool,
    sql: &str,
    migrations: &str,
    release: &str,
) -> Result<Migrated, MigrateError> {
    migrate_in_one(pool, sql, migrations, Some(release), CONCURRENT_INDEXES).await
}

async fn migrate_in_one(
    pool: &PgPool,
    sql: &str,
    migrations: &str,
    release: Option<&str>,
    concurrent: &[&str],
) -> Result<Migrated, MigrateError> {
    crate::require_utf8(pool).await?;
    let steps = parse_steps(migrations);
    let linted = lint_steps(&steps)?;
    let plan = plan(sql)?;
    for name in concurrent {
        if let Some(p) = plan
            .iter()
            .find(|p| matches!(&p.step, Step::Create { object: Object::Index(i), .. } if i == name))
        {
            concurrent_build(&p.sql)
                .map_err(|why| MigrateError::NotConcurrent((*name).to_string(), why))?;
        }
    }
    let mut tx = pool.begin().await?;
    // Each statement takes its own snapshot whatever the database's or the
    // role's default: a seed that follows a `CREATE TRIGGER` must see every
    // row committed while the trigger waited for its lock, and REPEATABLE
    // READ would fix the snapshot at the stamp's read, before that lock.
    sqlx::query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
        .execute(&mut *tx)
        .await?;
    let mut stamp = read_stamp(&mut tx).await?;
    let mut done = Migrated::default();
    if let Some(release) = release
        && release_pending(&stamp)
    {
        let mut sessions = other_sessions(&mut tx).await?;
        if !sessions.is_empty() {
            let count = sessions.len();
            sessions.dedup();
            return Err(MigrateError::SessionsConnected {
                count,
                applications: sessions.join(", "),
            });
        }
        // The release backfills and builds indexes; the pool's per-statement
        // limit is for serving, not for this.
        sqlx::query("SET LOCAL statement_timeout = 0")
            .execute(&mut *tx)
            .await?;
        sqlx::raw_sql(sqlx::AssertSqlSafe(release.to_owned()))
            .execute(&mut *tx)
            .await?;
        stamp = read_stamp(&mut tx).await?;
        done.released = Some(crate::SCHEMA_VERSION);
    }
    check_stamp(stamp.clone())?;
    let version = stamp.expect("checked stamp").1;
    let retired = retired_voice_objects(&mut tx).await?;
    if !retired.is_empty() {
        return Err(MigrateError::RetiredDrift(retired.join(", ")));
    }
    let mut made: HashSet<Object> = HashSet::new();

    // 1. the steps, recorded in the ledger (created first on a database
    //    stamped before it, from the layout's own CREATE)
    if !exists(&mut tx, &Object::Relation(LEDGER.into())).await? {
        let create = plan
            .iter()
            .find(|p| matches!(&p.step, Step::Create { object: Object::Relation(r), .. } if r == LEDGER))
            .ok_or(MigrateError::NoLedger)?;
        sqlx::raw_sql(sqlx::AssertSqlSafe(create.sql.clone()))
            .execute(&mut *tx)
            .await?;
    }
    let recorded = recorded_steps(&mut tx).await?;
    // Verify both the embedded immutable bytes and any genuine receipt, even
    // when this version deliberately carries no effect of the step.
    let mut pending: Vec<bool> = Vec::with_capacity(steps.len());
    for step in &steps {
        let retired = step_retired(step, version)?;
        let needed = step_needs_apply(step, recorded.get(&step.name).map(String::as_str))?;
        pending.push(!retired && needed);
    }
    // The table locks of every pending statement, taken up front, before the
    // first pending step and its prerequisites (`lock_up_front`).
    let set = up_front_set(
        &mut tx,
        linted
            .iter()
            .zip(&pending)
            .filter(|(_, p)| **p)
            .flat_map(|((_, statements), _)| statements),
    )
    .await?;
    if !set.is_empty() {
        done.backfills_under_lock = backfills(
            linted
                .iter()
                .zip(&pending)
                .filter(|(_, p)| **p)
                .map(|(linted, _)| linted),
        );
        if !done.backfills_under_lock.is_empty() {
            let steps = done.backfills_under_lock.join(", ");
            let tables = set
                .iter()
                .map(|l| l.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            tracing::warn!(%steps, %tables,
                "schema migrate: {steps} backfill or rewrite a table with {tables} locked up front; \
                 those stay locked for the whole backfill (ship a backfill in a deploy of its own)");
        }
        let dt = deadlock_timeout_ms(&mut tx).await?;
        let attempts = lock_up_front(
            &mut tx,
            &set,
            attempt_budget_ms(set.len(), dt),
            dt,
            &cancellable_worker,
        )
        .await?;
        done.exclusive_lock_since = Some(std::time::Instant::now());
        done.exclusive_lock_tables = set.iter().map(|l| l.name.clone()).collect();
        done.exclusive_lock_attempts = u32::try_from(attempts.len()).unwrap_or(u32::MAX);
    }
    for ((step, statements), _) in steps
        .iter()
        .zip(linted.iter().map(|(_, s)| s))
        .zip(&pending)
        .filter(|(_, p)| **p)
    {
        if step.name == RECEIPT_RETIREMENT
            && !exists(&mut tx, &Object::Relation(RECEIPTS.into())).await?
        {
            for p in receipt_prerequisites(&plan)? {
                if let Step::Create { object, .. } = &p.step {
                    create_missing(&mut tx, object, &p.sql, &mut made, &mut done).await?;
                }
            }
        }
        // Closure-base databases predate this table. Create its canonical empty
        // shape before 0016's scrub; existing rows still take the normal migration.
        if step.name == REPORT_CAPABILITIES
            && !exists(&mut tx, &Object::Relation(REPORTS.into())).await?
        {
            let p = report_prerequisite(&plan)?;
            if let Step::Create { object, .. } = &p.step {
                create_missing(&mut tx, object, &p.sql, &mut made, &mut done).await?;
            }
        }
        for (stmt, kind) in statements {
            let skip = match kind {
                StepStatement::AddConstraint { table, name } => {
                    constraint_exists(&mut tx, table, name).await?
                }
                StepStatement::DropConstraint { table, name } => {
                    nothing_to_drop(&mut tx, table, name).await?
                }
                StepStatement::CreateFunction { schema, name } => {
                    exists(
                        &mut tx,
                        &Object::Function {
                            schema: schema.clone(),
                            name: name.clone(),
                        },
                    )
                    .await?
                }
                StepStatement::SetUnlogged { table } => is_unlogged(&mut tx, table).await?,
                StepStatement::AddColumns {
                    table,
                    columns,
                    if_exists,
                } => nothing_to_add(&mut tx, table, columns, *if_exists).await?,
                StepStatement::Plain => false,
            };
            if skip {
                continue;
            }
            run_step_statement(&mut tx, &step.name, stmt, kind, &set, &made, STRICT_LOCKS).await?;
        }
        record_steps(&mut *tx, std::slice::from_ref(step), false).await?;
        done.steps.push(step.name.clone());
    }

    // 2. the layout, after the steps and before any object: a column an
    //    existing table still lacks is drift no step covers, and the
    //    transaction is dropped unapplied (an index over such a column would
    //    otherwise fail the run with a bare SQL error).
    let left = gaps_on(&mut tx, &plan).await?;
    if !left.columns.is_empty() {
        return Err(MigrateError::Drift(left.columns.join(", ")));
    }

    // 3. the remaining objects, sharing accounting with any prerequisites.
    //    A listed index of a table that was there before this run is checked,
    //    and built if missing, invalid or of another definition, after the
    //    commit, concurrently (`build_concurrently`).
    let mut deferred: Vec<(String, String)> = Vec::new();
    for p in &plan {
        match &p.step {
            Step::Create { object, .. } => {
                if let Object::Index(name) = object
                    && concurrent.contains(&name.as_str())
                    && index_table(&p.sql).is_some_and(|t| !made.contains(&Object::Relation(t)))
                {
                    deferred.push((name.clone(), p.sql.clone()));
                    continue;
                }
                create_missing(&mut tx, object, &p.sql, &mut made, &mut done).await?;
            }
            Step::FollowUp(object) => {
                if made.contains(object) {
                    sqlx::raw_sql(sqlx::AssertSqlSafe(p.sql.clone()))
                        .execute(&mut *tx)
                        .await?;
                }
            }
            Step::Always => {
                sqlx::raw_sql(sqlx::AssertSqlSafe(p.sql.clone()))
                    .execute(&mut *tx)
                    .await?;
            }
        }
    }

    tx.commit().await?;
    if let Some(since) = done.exclusive_lock_since {
        let held_ms = u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX);
        let tables = done.exclusive_lock_tables.join(", ");
        tracing::info!(
            steps = done.steps.len(),
            %tables,
            held_ms,
            attempts = done.exclusive_lock_attempts,
            "schema migrate: committed {} steps; {tables} were locked up front for {held_ms} ms (attempts {}){}",
            done.steps.len(),
            done.exclusive_lock_attempts,
            if done.backfills_under_lock.is_empty() {
                String::new()
            } else {
                format!(
                    "; backfills under the lock: {}",
                    done.backfills_under_lock.join(", ")
                )
            },
        );
    }
    if let Some(since) = done.trigger_lock_since {
        tracing::info!(
            held_ms = u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX),
            "schema migrate: committed; writes to a table that took a trigger waited for the run at most this long"
        );
    }
    build_concurrently(pool, &deferred, &mut done)
        .await
        .map_err(|e| match e {
            MigrateError::InvalidIndex(_) => e,
            other => MigrateError::AfterCommit(Box::new(other)),
        })?;
    Ok(done)
}

/// The layout's indexes the migration builds with `CREATE INDEX CONCURRENTLY`,
/// after its transaction commits, when their table was there before the run
/// (a table the run creates is empty and takes its indexes in the
/// transaction). A deploy stops the writers only for a release, so an
/// ordinary migration runs beside them: building a large table's index in
/// the transaction would hold their writes on its SHARE lock for the whole
/// build. A fresh `catalyst schema apply` builds them as the layout spells
/// them, in its one transaction. A unique index, or an `ON ONLY` one, is
/// never listed ([`concurrent_build`]).
pub const CONCURRENT_INDEXES: &[&str] = &[
    "credits.alerts_activity_created_idx",
    "credits.alerts_activity_sent_idx",
    "credits.shop_activity_reversal_source_idx",
    "shop.broker_activity_released_idx",
    "shop.broker_activity_buy_idx",
    "shop.nft_owner_items_idx",
    "shop.nft_named_owner_idx",
    "shop.trade_listing_legs_offer_item",
    "explore.place_source_fetched_idx",
    "explore.place_local_upstream_idx",
];

/// The session advisory lock two migrations' concurrent builds share.
const CONCURRENT_BUILD_LOCK: &str =
    "hashtextextended('catalyst schema concurrent index builds', 0)";

/// How often a waiting or running concurrent build logs where it is.
const CONCURRENT_BUILD_REPORT: std::time::Duration = std::time::Duration::from_secs(30);

/// Checks each of `deferred` (an index's qualified name, the layout's `CREATE
/// INDEX` and its table) and builds those missing, invalid or of another
/// definition than the layout's, one at a time with `CREATE INDEX
/// CONCURRENTLY`: SHARE UPDATE EXCLUSIVE, so the table's readers and writers
/// go on. It runs on a connection of its own that never returns to the pool,
/// with no statement or lock timeout, under [`CONCURRENT_BUILD_LOCK`], and
/// logs every [`CONCURRENT_BUILD_REPORT`] while it waits for that lock or for
/// a build. An index valid and of the layout's definition (built meanwhile,
/// or prebuilt by hand) is kept; any other of that name is dropped first. A
/// build that fails or ends invalid is dropped, and the migration fails with
/// the transaction's work committed; the next run builds it again. The
/// session checks its client every 10 s, so the build of a migration whose
/// process died stops and leaves an invalid index for the next run to drop.
/// A build of the index another session runs (a prebuild by hand) is waited
/// for, then its result checked like any other. Neither wait has a bound of
/// its own: the deploy's controller bounds the Job.
async fn build_concurrently(
    pool: &PgPool,
    deferred: &[(String, String)],
    done: &mut Migrated,
) -> Result<(), MigrateError> {
    if deferred.is_empty() {
        return Ok(());
    }
    let mut conn = pool.acquire().await?.detach();
    // The client check is a startup option of the pool's connections too;
    // set here so this session's never depends on it.
    sqlx::raw_sql(
        "SET statement_timeout = 0; SET lock_timeout = 0; SET client_connection_check_interval = '10s'",
    )
    .execute(&mut conn)
    .await?;
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut conn)
        .await?;
    let locked = format!("SELECT pg_try_advisory_lock({CONCURRENT_BUILD_LOCK})");
    let mut reported = tokio::time::Instant::now();
    while !sqlx::query_scalar::<_, bool>(sqlx::AssertSqlSafe(locked.clone()))
        .fetch_one(&mut conn)
        .await?
    {
        if reported.elapsed() >= CONCURRENT_BUILD_REPORT {
            reported = tokio::time::Instant::now();
            report_lock_holder(pool).await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
    for (name, sql) in deferred {
        let object = Object::Index(name.clone());
        let (table, build) = concurrent_build(sql).map_err(|_| unclassified(sql))?;
        wait_for_other_build(&mut conn, pool, name).await?;
        let wanted = layout_definition(&mut conn, sql, &table).await?;
        if exists(&mut conn, &object).await? && index_definition(&mut conn, name).await? == wanted {
            continue;
        }
        let drop = format!("DROP INDEX CONCURRENTLY IF EXISTS {name}");
        if present(&mut conn, name).await? {
            sqlx::raw_sql(sqlx::AssertSqlSafe(drop.clone()))
                .execute(&mut conn)
                .await?;
        }
        tracing::info!(index = %name, "schema migrate: building the index concurrently");
        let built = {
            let run = sqlx::raw_sql(sqlx::AssertSqlSafe(build)).execute(&mut conn);
            tokio::pin!(run);
            let mut ticks = tokio::time::interval(CONCURRENT_BUILD_REPORT);
            ticks.tick().await;
            loop {
                tokio::select! {
                    result = &mut run => break result,
                    _ = ticks.tick() => report_build(pool, pid, name).await,
                }
            }
        };
        if built.is_err()
            || !exists(&mut conn, &object).await?
            || index_definition(&mut conn, name).await? != wanted
        {
            if let Err(error) = sqlx::raw_sql(sqlx::AssertSqlSafe(drop))
                .execute(&mut conn)
                .await
            {
                tracing::warn!(index = %name, %error,
                    "schema migrate: the failed concurrent build's index could not be dropped; the next run drops it");
            }
            built?;
            return Err(MigrateError::InvalidIndex(name.clone()));
        }
        done.built_concurrently.push(object);
    }
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "SELECT pg_advisory_unlock({CONCURRENT_BUILD_LOCK})"
    )))
    .execute(&mut conn)
    .await?;
    Ok(())
}

/// Waits while another session builds the index `name` concurrently
/// (`pg_stat_progress_create_index` names it once its build began), logging
/// every [`CONCURRENT_BUILD_REPORT`].
async fn wait_for_other_build(
    conn: &mut sqlx::PgConnection,
    pool: &PgPool,
    name: &str,
) -> sqlx::Result<()> {
    let mut reported = tokio::time::Instant::now();
    loop {
        let builder: Option<i32> = sqlx::query_scalar(
            "SELECT pid FROM pg_stat_progress_create_index \
             WHERE index_relid = to_regclass($1) AND pid <> pg_backend_pid() LIMIT 1",
        )
        .bind(name)
        .fetch_optional(&mut *conn)
        .await?;
        let Some(pid) = builder else {
            return Ok(());
        };
        if reported.elapsed() >= CONCURRENT_BUILD_REPORT {
            reported = tokio::time::Instant::now();
            tracing::info!(index = %name, pid, "schema migrate: waiting for another session's build of the index");
            report_build(pool, pid, name).await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
}

/// The table and the `CREATE INDEX CONCURRENTLY` of a listed index's layout
/// statement, or why it is never built that way.
fn concurrent_build(sql: &str) -> Result<(String, String), &'static str> {
    let w = words(sql);
    let name_at = match w.as_slice() {
        [c, i, ..] if upper(c) == "CREATE" && upper(i) == "INDEX" => 2,
        [c, u, i, ..] if upper(c) == "CREATE" && upper(u) == "UNIQUE" && upper(i) == "INDEX" => {
            return Err(
                "it is a unique index: between dropping a stale one and the end of its concurrent build, \
                 nothing would enforce it",
            );
        }
        _ => return Err("it is not a CREATE INDEX"),
    };
    match w.get(name_at + 1..name_at + 3) {
        Some([on, only]) if upper(on) == "ON" && upper(only) == "ONLY" => {
            Err("it is an ON ONLY index, which PostgreSQL never builds concurrently")
        }
        Some([on, table]) if upper(on) == "ON" => {
            let build = concurrently(sql).ok_or("it is not a CREATE INDEX")?;
            Ok(((*table).to_string(), build))
        }
        _ => Err("its name is not followed by ON and its table"),
    }
}

/// [`words`], each with its byte offset in `stmt`.
fn word_spans(stmt: &str) -> Vec<(usize, &str)> {
    let mut spans = Vec::new();
    let mut start = None;
    for (at, c) in stmt.char_indices() {
        let separator = c.is_whitespace() || c == '(' || c == ')' || c == ',';
        match (separator, start) {
            (true, Some(from)) => {
                spans.push((from, &stmt[from..at]));
                start = None;
            }
            (false, None) => start = Some(at),
            _ => {}
        }
    }
    if let Some(from) = start {
        spans.push((from, &stmt[from..]));
    }
    spans
}

fn unclassified(sql: &str) -> MigrateError {
    MigrateError::Layout(LayoutError::Unclassified(sql.chars().take(120).collect()))
}

/// The session holding [`CONCURRENT_BUILD_LOCK`]: its pid, application and
/// how long its statement has run.
fn lock_holder_sql() -> String {
    format!(
        "SELECT a.pid, coalesce(nullif(a.application_name, ''), '-'), coalesce((now() - a.query_start)::text, '-') \
         FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid \
         WHERE l.locktype = 'advisory' AND l.granted \
           AND l.database = (SELECT oid FROM pg_catalog.pg_database WHERE datname = current_database()) \
           AND ((l.classid::bigint << 32) | l.objid::bigint) = {CONCURRENT_BUILD_LOCK}"
    )
}

/// Where the concurrent build on backend `$1` is ([`BuildProgress`]).
const BUILD_PROGRESS_SQL: &str = "SELECT p.phase, p.blocks_done, p.blocks_total, \
        nullif(p.current_locker_pid, 0)::int4 AS waiting_for_pid, \
        a.application_name AS waiting_for, (now() - a.xact_start)::text AS transaction_age \
     FROM pg_stat_progress_create_index p \
     LEFT JOIN pg_stat_activity a ON a.pid = nullif(p.current_locker_pid, 0) \
     WHERE p.pid = $1";

/// Logs the session holding [`CONCURRENT_BUILD_LOCK`]: another migration's
/// concurrent build.
async fn report_lock_holder(pool: &PgPool) {
    let holder: Result<Option<(i32, String, String)>, _> =
        sqlx::query_as(sqlx::AssertSqlSafe(lock_holder_sql()))
            .fetch_optional(pool)
            .await;
    match holder {
        Ok(Some((pid, application, running))) => tracing::info!(pid, %application, %running,
            "schema migrate: waiting for another migration's concurrent index build"),
        _ => {
            tracing::info!("schema migrate: waiting for another migration's concurrent index build")
        }
    }
}

/// Where a concurrent build is (`pg_stat_progress_create_index`), with the
/// transaction it waits for, if any.
#[derive(Debug, sqlx::FromRow)]
struct BuildProgress {
    phase: String,
    blocks_done: i64,
    blocks_total: i64,
    waiting_for_pid: Option<i32>,
    waiting_for: Option<String>,
    transaction_age: Option<String>,
}

/// Logs where the concurrent build of `name` on backend `pid` is: its phase,
/// its blocks, and the transaction it waits for, if any.
async fn report_build(pool: &PgPool, pid: i32, name: &str) {
    let progress: Result<Option<BuildProgress>, _> = sqlx::query_as(BUILD_PROGRESS_SQL)
        .bind(pid)
        .fetch_optional(pool)
        .await;
    if let Ok(Some(p)) = progress {
        tracing::info!(index = %name, phase = %p.phase, blocks_done = p.blocks_done,
            blocks_total = p.blocks_total, waiting_for_pid = ?p.waiting_for_pid,
            waiting_for = ?p.waiting_for, transaction_age = ?p.transaction_age,
            "schema migrate: concurrent index build");
    }
}

/// `pg_get_indexdef` of the index named `name` from its access method on
/// (`USING ...`, its columns, `INCLUDE` and predicate), with `UNIQUE` when
/// it is: what two indexes of different names and tables share when they
/// are the same definition.
async fn index_definition(
    conn: &mut sqlx::PgConnection,
    name: &str,
) -> sqlx::Result<Option<String>> {
    let def: Option<String> = sqlx::query_scalar(
        "SELECT pg_get_indexdef(indexrelid) FROM pg_catalog.pg_index WHERE indexrelid = to_regclass($1)",
    )
    .bind(name)
    .fetch_optional(conn)
    .await?;
    Ok(def.map(|d| definition_body(&d)))
}

fn definition_body(def: &str) -> String {
    let unique = def.starts_with("CREATE UNIQUE INDEX ");
    let body = def.find(" USING ").map_or(def, |at| &def[at..]);
    format!("{}{body}", if unique { "UNIQUE" } else { "" })
}

/// The definition the layout's `sql` gives an index of `table`, as
/// [`index_definition`] reads it: the statement run on an empty temporary
/// copy of the table's columns, then dropped.
async fn layout_definition(
    conn: &mut sqlx::PgConnection,
    sql: &str,
    table: &str,
) -> Result<Option<String>, MigrateError> {
    let w = word_spans(sql);
    let name_at = match w.as_slice() {
        [_, (_, u), ..] if upper(u) == "UNIQUE" => 3,
        _ => 2,
    };
    let (Some(&(name_at, name)), Some(&(_, on)), Some(&(table_at, on_table))) =
        (w.get(name_at), w.get(name_at + 1), w.get(name_at + 2))
    else {
        return Err(unclassified(sql));
    };
    if upper(on) != "ON" || on_table != table {
        return Err(unclassified(sql));
    }
    let probe = format!(
        "{}catalyst_index_probe_idx{}pg_temp.catalyst_index_probe{}",
        &sql[..name_at],
        &sql[name_at + name.len()..table_at],
        &sql[table_at + table.len()..]
    );
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "DROP TABLE IF EXISTS pg_temp.catalyst_index_probe; CREATE TEMP TABLE catalyst_index_probe (LIKE {table})"
    )))
    .execute(&mut *conn)
    .await?;
    let made = sqlx::raw_sql(sqlx::AssertSqlSafe(probe))
        .execute(&mut *conn)
        .await;
    let def = match made {
        Ok(_) => index_definition(&mut *conn, "pg_temp.catalyst_index_probe_idx").await,
        Err(e) => Err(e),
    };
    sqlx::raw_sql("DROP TABLE IF EXISTS pg_temp.catalyst_index_probe")
        .execute(&mut *conn)
        .await?;
    Ok(def?)
}

/// Whether a relation named `name` exists, valid or not.
async fn present(conn: &mut sqlx::PgConnection, name: &str) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
        .bind(name)
        .fetch_one(conn)
        .await
}

/// The table a `CREATE [UNIQUE] INDEX ... ON [ONLY] t ...` indexes. It reads
/// an index statement only: on any other statement the first `ON` it finds
/// may belong to something else, and what follows is no table.
fn index_table(sql: &str) -> Option<String> {
    let w = words(sql);
    let on = w.iter().position(|x| upper(x) == "ON")?;
    let table = match w.get(on + 1) {
        Some(t) if upper(t) == "ONLY" => w.get(on + 2)?,
        t => t?,
    };
    Some((*table).to_string())
}

/// `CREATE [UNIQUE] INDEX ...` as `CREATE [UNIQUE] INDEX CONCURRENTLY ...`.
fn concurrently(sql: &str) -> Option<String> {
    let w = word_spans(sql);
    let (at, keyword) = match w.as_slice() {
        [(_, c), i, ..] if upper(c) == "CREATE" && upper(i.1) == "INDEX" => *i,
        [(_, c), (_, u), i, ..]
            if upper(c) == "CREATE" && upper(u) == "UNIQUE" && upper(i.1) == "INDEX" =>
        {
            *i
        }
        _ => return None,
    };
    let end = at + keyword.len();
    Some(format!("{} CONCURRENTLY{}", &sql[..end], &sql[end..]))
}

/// The comparison `catalyst schema status` prints: the stamp against this
/// binary's, the steps pending or drifted, the layout's gaps.
#[derive(Debug, Default)]
pub struct SchemaStatus {
    pub stamp: Option<(String, i32)>,
    pub pending_steps: Vec<String>,
    pub drifted_steps: Vec<String>,
    pub refused_step: Option<String>,
    pub gaps: Gaps,
    /// Hash-named functions an earlier layout created and this one no longer
    /// declares (`schema.name(args)`); informational, the exit code ignores them.
    pub superseded_functions: Vec<String>,
}

impl SchemaStatus {
    pub fn compatible(&self) -> bool {
        check_stamp(self.stamp.clone()).is_ok()
    }

    /// 0: this binary can serve the database as it is. 3: `schema migrate`
    /// has work (steps to apply, objects to create) and nothing stands in
    /// its way. 4: no stamp, another identity or version, a drifted or
    /// refused step, or a missing column no pending step adds. 5: the
    /// database is one version behind and `schema migrate --release` takes
    /// it to this binary's version once every writer is stopped.
    pub fn exit_code(&self) -> i32 {
        if release_pending(&self.stamp)
            && self.drifted_steps.is_empty()
            && self.refused_step.is_none()
        {
            return 5;
        }
        if !self.compatible()
            || !self.drifted_steps.is_empty()
            || self.refused_step.is_some()
            || !self.gaps.retired.is_empty()
        {
            return 4;
        }
        if !self.gaps.columns.is_empty() && self.pending_steps.is_empty() {
            return 4;
        }
        if !self.pending_steps.is_empty()
            || !self.gaps.objects.is_empty()
            || !self.gaps.columns.is_empty()
        {
            return 3;
        }
        0
    }

    pub fn lines(&self) -> Vec<String> {
        let mut out = Vec::new();
        match &self.stamp {
            Some((identity, version)) => out.push(format!(
                "stamp: database {identity} version {version}, binary {} version {}: {}",
                crate::SCHEMA_IDENTITY,
                crate::SCHEMA_VERSION,
                if self.compatible() {
                    "compatible"
                } else if release_pending(&self.stamp) {
                    "one version behind (`schema migrate --release` with every writer stopped)"
                } else {
                    "INCOMPATIBLE (the data-safe release procedure, not migrate)"
                }
            )),
            None => {
                out.push("stamp: none (an empty database takes `catalyst schema apply`)".into())
            }
        }
        out.push(format!(
            "steps pending: {}",
            if self.pending_steps.is_empty() {
                "none".to_string()
            } else {
                self.pending_steps.join(", ")
            }
        ));
        if !self.drifted_steps.is_empty() {
            out.push(format!(
                "steps whose recorded text differs from this binary's: {}",
                self.drifted_steps.join(", ")
            ));
        }
        if let Some(why) = &self.refused_step {
            out.push(format!("step refused: {why}"));
        }
        if !self.gaps.retired.is_empty() {
            out.push(format!(
                "retired objects present: {}",
                self.gaps.retired.join(", ")
            ));
        }
        out.push(format!("objects missing: {}", self.gaps.objects.len()));
        out.push(format!(
            "columns missing: {}",
            if self.gaps.columns.is_empty() {
                "none".to_string()
            } else {
                self.gaps.columns.join(", ")
            }
        ));
        if !self.superseded_functions.is_empty() {
            out.push(format!(
                "functions superseded after migrate (drop once no process runs an older binary): {}",
                self.superseded_functions.join(", ")
            ));
        }
        out.push(format!(
            "verdict: {}",
            match self.exit_code() {
                0 => "up to date",
                3 => "catalyst schema migrate brings it up to date",
                5 => "catalyst schema migrate --release brings it up to date once every writer is stopped",
                _ => "not this binary's layout and migrate cannot make it so",
            }
        ));
        out
    }
}

/// Read-only: what `migrate` would find.
pub async fn status(
    pool: &PgPool,
    sql: &str,
    migrations: &str,
) -> Result<SchemaStatus, MigrateError> {
    let mut conn = pool.acquire().await?;
    let mut out = SchemaStatus {
        stamp: read_stamp(&mut conn).await?,
        ..Default::default()
    };
    let steps = parse_steps(migrations);
    if let Err(e) = lint_steps(&steps) {
        out.refused_step = Some(e.to_string());
    }
    if let Some(stamp) = &out.stamp {
        let recorded = recorded_steps(&mut conn).await?;
        for step in &steps {
            let version = stamp.1;
            let retired = match step_retired(step, version) {
                Ok(retired) => retired,
                Err(error) => {
                    out.refused_step = Some(error.to_string());
                    continue;
                }
            };
            match step_needs_apply(step, recorded.get(&step.name).map(String::as_str)) {
                Ok(true) if !retired => out.pending_steps.push(step.name.clone()),
                Ok(_) => {}
                Err(_) => out.drifted_steps.push(step.name.clone()),
            }
        }
        let plan = plan(sql)?;
        out.gaps = gaps_on(&mut conn, &plan).await?;
        out.superseded_functions = superseded_functions(&mut conn, &plan).await?;
    }
    Ok(out)
}

/// `name` split into its prefix when it ends in `_` and 12 hex digits, the
/// body-hash suffix of the write path's functions.
fn hash_named_prefix(name: &str) -> Option<&str> {
    let (prefix, hash) = name.rsplit_once('_')?;
    (!prefix.is_empty()
        && hash.len() == 12
        && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
    .then_some(prefix)
}

/// Functions in the database named like a hash-named function of the layout
/// (same schema and prefix, another hash) that the layout does not declare
/// and no column default, generated column or index still calls
/// (`pg_depend`: a step replaced such a function's body in place, and
/// dropping it would take the column or the index with it).
async fn superseded_functions(
    conn: &mut sqlx::PgConnection,
    plan: &[Planned],
) -> sqlx::Result<Vec<String>> {
    let declared: Vec<(String, String)> = plan
        .iter()
        .filter_map(|p| match &p.step {
            Step::Create {
                object: Object::Function { schema, name },
                ..
            } => Some((schema.clone(), name.clone())),
            _ => None,
        })
        .collect();
    let mut families: Vec<(String, String)> = declared
        .iter()
        .filter_map(|(schema, name)| {
            hash_named_prefix(name).map(|prefix| (schema.clone(), prefix.to_string()))
        })
        .collect();
    families.sort();
    families.dedup();
    let mut out = Vec::new();
    for (schema, prefix) in families {
        let found: Vec<(String, String)> = sqlx::query_as(
            "SELECT p.proname::text, format('%I.%I(%s)', n.nspname, p.proname, pg_get_function_identity_arguments(p.oid))
             FROM pg_catalog.pg_proc p JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
             WHERE n.nspname = $1 AND starts_with(p.proname, $2 || '_')
               AND NOT EXISTS (
                 SELECT 1 FROM pg_catalog.pg_depend d
                 WHERE d.refclassid = 'pg_catalog.pg_proc'::regclass AND d.refobjid = p.oid
                   AND d.classid IN ('pg_catalog.pg_attrdef'::regclass, 'pg_catalog.pg_class'::regclass))
             ORDER BY 2",
        )
        .bind(&schema)
        .bind(&prefix)
        .fetch_all(&mut *conn)
        .await?;
        out.extend(found.into_iter().filter_map(|(name, signature)| {
            (hash_named_prefix(&name) == Some(prefix.as_str())
                && !declared.iter().any(|(s, n)| *s == schema && *n == name))
            .then_some(signature)
        }));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receipt_prerequisites_are_exact_canonical_creates_with_bounded_dependencies() {
        let plan = plan(crate::SCHEMA_SQL).unwrap();
        let selected = receipt_prerequisites(&plan).unwrap();
        assert_eq!(selected.len(), 4);
        let expected_refs: [&[&str]; 4] = [
            &[],
            &[],
            &["social.island_admission_fences"],
            &[
                "social.island_admission_fences",
                "social.island_cleanup_dispatches",
            ],
        ];
        for (p, expected) in selected.iter().zip(expected_refs) {
            let Step::Create { object, .. } = &p.step else {
                panic!("not CREATE")
            };
            let tokens = words(&p.sql);
            let references: Vec<_> = tokens
                .windows(2)
                .filter(|w| upper(w[0]) == "REFERENCES")
                .map(|w| w[1])
                .collect();
            assert_eq!(
                references, expected,
                "review any new prerequisite dependency: {object}"
            );
            assert!(
                !plan
                    .iter()
                    .any(|p| matches!(&p.step, Step::FollowUp(o) if o == object)),
                "review any new prerequisite follow-up: {object}"
            );
        }
        for missing in selected {
            let incomplete: Vec<_> = plan
                .iter()
                .filter(|p| !std::ptr::eq(*p, missing))
                .cloned()
                .collect();
            assert!(matches!(
                receipt_prerequisites(&incomplete),
                Err(MigrateError::ReceiptPrerequisites)
            ));
        }
        let mut duplicated = plan.clone();
        duplicated.push(receipt_prerequisites(&plan).unwrap()[0].clone());
        assert!(matches!(
            receipt_prerequisites(&duplicated),
            Err(MigrateError::ReceiptPrerequisites)
        ));
    }

    #[test]
    fn report_prerequisite_has_no_external_dependencies_or_followups() {
        let plan = plan(crate::SCHEMA_SQL).unwrap();
        let report = report_prerequisite(&plan).unwrap();
        assert!(
            !words(&report.sql)
                .iter()
                .any(|word| upper(word) == "REFERENCES")
        );
        assert!(
            !plan.iter().any(
                |p| matches!(&p.step, Step::FollowUp(Object::Relation(name)) if name == REPORTS)
            )
        );
        let missing: Vec<_> = plan
            .iter()
            .filter(|p| !std::ptr::eq(*p, report))
            .cloned()
            .collect();
        assert!(matches!(
            report_prerequisite(&missing),
            Err(MigrateError::ReportPrerequisite)
        ));
        let mut duplicate = plan.clone();
        duplicate.push(report.clone());
        assert!(matches!(
            report_prerequisite(&duplicate),
            Err(MigrateError::ReportPrerequisite)
        ));
    }

    #[test]
    fn statements_split_on_top_level_semicolons_only() {
        let sql = "-- a; comment\nCREATE TABLE a.b (x text DEFAULT 'a;b', \"y;\" int);\nCREATE FUNCTION a.f() RETURNS int AS $body$ SELECT 1; SELECT 2; $body$ LANGUAGE sql;\n/* c; */ DO $$ BEGIN PERFORM 1; END $$;\n";
        let s = statements(sql);
        assert_eq!(s.len(), 3, "{s:?}");
        assert!(s[0].starts_with("CREATE TABLE a.b"));
        assert!(s[1].contains("SELECT 2;"));
        assert!(s[2].starts_with("DO $$"));
    }

    /// Block comments nest, as in PostgreSQL: a `;` inside a nested comment
    /// splits nothing, and a nested comment at a statement's edge is
    /// stripped whole. An escape string's `\'` doesn't end it.
    #[test]
    fn nested_comments_and_escape_strings_split_nothing() {
        let s = statements(
            "/* a /* b */ c; */ SELECT 1; SELECT /* d /* e; */ f */ 2;\n\
             COMMENT ON TABLE a.t IS E'it\\'s; fine'; SELECT 3",
        );
        assert_eq!(
            s,
            [
                "SELECT 1",
                "SELECT /* d /* e; */ f */ 2",
                "COMMENT ON TABLE a.t IS E'it\\'s; fine'",
                "SELECT 3",
            ],
        );
        assert_eq!(
            strip_leading_comments("/* a /* b */ c */ -- d\n/* e */ SELECT 1"),
            "SELECT 1"
        );
    }

    /// A `--` comment ends at a bare `\r` as at a `\n`: what follows on
    /// that line is the statement, split and classified as PostgreSQL
    /// reads it.
    #[test]
    fn a_comment_ended_by_a_carriage_return_leaves_the_statement_after_it() {
        let s =
            statements("-- x\rALTER TABLE a.t ADD COLUMN IF NOT EXISTS c integer;\r-- y\rSELECT 1");
        assert_eq!(
            s,
            [
                "ALTER TABLE a.t ADD COLUMN IF NOT EXISTS c integer",
                "SELECT 1"
            ]
        );
        assert_eq!(
            classify_step(&s[0]),
            Ok(StepStatement::AddColumns {
                table: "a.t".into(),
                columns: vec!["c".into()],
                if_exists: false,
            })
        );
        assert_eq!(strip_leading_comments("-- x\rSELECT 1"), "SELECT 1");
    }

    /// A comment separates words and is dropped; a quoted identifier is a
    /// word of its own unless `.` joins it into a qualified name, and a
    /// doubled quote stays inside it.
    #[test]
    fn words_split_where_postgresql_does() {
        for (sql, expected) in [
            (
                "DROP INDEX IF EXISTS a.t_key/**/CASCADE",
                &["DROP", "INDEX", "IF", "EXISTS", "a.t_key", "CASCADE"][..],
            ),
            (
                "DROP INDEX IF EXISTS \"a\".\"t_key\"CASCADE",
                &[
                    "DROP",
                    "INDEX",
                    "IF",
                    "EXISTS",
                    "\"a\".\"t_key\"",
                    "CASCADE",
                ],
            ),
            (
                "DROP INDEX IF EXISTS a.\"t\"\"key\"CASCADE",
                &["DROP", "INDEX", "IF", "EXISTS", "a.\"t\"\"key\"", "CASCADE"],
            ),
            (
                "DROP INDEX IF EXISTS a.t_key /* a /* b */ CASCADE */ -- CASCADE",
                &["DROP", "INDEX", "IF", "EXISTS", "a.t_key"],
            ),
        ] {
            assert_eq!(words(sql), expected, "{sql}");
        }
    }

    #[test]
    fn a_commented_index_name_locks_only_the_index() {
        assert_eq!(
            plain_lock_targets(
                "DROP INDEX IF EXISTS /* the old pair */ a.t_idx, -- and its key\n a.t_key"
            ),
            [
                LockTarget::Index {
                    index: "a.t_idx".into()
                },
                LockTarget::Index {
                    index: "a.t_key".into()
                },
            ],
        );
        // A nested comment hides its CASCADE: the drop is plain.
        assert_eq!(
            classify_step("DROP INDEX IF EXISTS a.t_key /* a /* b */ CASCADE */"),
            Ok(StepStatement::Plain)
        );
    }

    #[test]
    fn deferred_constraint_trigger_is_installed_as_a_named_table_trigger() {
        let sql = "CREATE CONSTRAINT TRIGGER maintain AFTER INSERT ON shop.changed
                   DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION shop.maintain()";
        assert_eq!(
            classify(sql),
            Some(Step::Create {
                object: Object::Trigger {
                    name: "maintain".into(),
                    table: "shop.changed".into()
                },
                columns: vec![],
            }),
        );
    }

    #[test]
    fn an_unlogged_table_is_a_relation_with_its_columns() {
        assert_eq!(
            classify("CREATE UNLOGGED TABLE a.b (x text NOT NULL, y int, PRIMARY KEY (x))"),
            Some(Step::Create {
                object: Object::Relation("a.b".into()),
                columns: vec!["x".into(), "y".into()],
            })
        );
        let buckets = StepStatement::SetUnlogged {
            table: "ops.rate_limit_buckets".into(),
        };
        for accepted in [
            "ALTER TABLE IF EXISTS ops.rate_limit_buckets SET UNLOGGED",
            "alter table only \"ops\".\"rate_limit_buckets\" set unlogged",
        ] {
            assert_eq!(classify_step(accepted), Ok(buckets.clone()), "{accepted}");
        }
        // Only a listed table of disposable rows, only unlogged, and alone.
        for refused in [
            "ALTER TABLE shop.x SET UNLOGGED",
            "ALTER TABLE ops.rate_limit_buckets SET LOGGED",
            "ALTER TABLE ops.rate_limit_buckets SET UNLOGGED foo",
            "ALTER TABLE ops.rate_limit_buckets SET UNLOGGED, DROP COLUMN c",
        ] {
            assert!(classify_step(refused).is_err(), "{refused}");
        }
    }

    /// Both forms of an `ADD COLUMN IF NOT EXISTS` step name their table as
    /// written and every column as PostgreSQL stores it; a statement mixing
    /// another action in stays refused, never bounded as if it only added.
    #[test]
    fn an_add_columns_step_names_its_table_and_every_column() {
        let add = |table: &str, columns: &[&str], if_exists: bool| StepStatement::AddColumns {
            table: table.into(),
            columns: columns.iter().map(|c| (*c).to_owned()).collect(),
            if_exists,
        };
        for (stmt, expected) in [
            (
                "ALTER TABLE a.t ADD COLUMN IF NOT EXISTS c integer NOT NULL DEFAULT 0;",
                add("a.t", &["c"], false),
            ),
            (
                "alter table if exists only a.t add column if not exists \"Mixed\" text",
                add("a.t", &["Mixed"], true),
            ),
            (
                "ALTER TABLE IF EXISTS shop.account_listing_token\n    ADD COLUMN IF NOT EXISTS legacy_price numeric(78,0),\n    ADD COLUMN IF NOT EXISTS Legacy_Created_At bigint;",
                add(
                    "shop.account_listing_token",
                    &["legacy_price", "legacy_created_at"],
                    true,
                ),
            ),
            (
                "ALTER TABLE a.t ADD COLUMN IF NOT EXISTS c integer GENERATED ALWAYS AS (CASE WHEN d ~ '^[0-9]{1,3}$' THEN (d)::int END) STORED, ADD COLUMN IF NOT EXISTS e text",
                add("a.t", &["c", "e"], false),
            ),
        ] {
            assert_eq!(classify_step(stmt), Ok(expected), "{stmt}");
        }
        for refused in [
            "ALTER TABLE a.t ADD COLUMN IF NOT EXISTS c int, ALTER COLUMN d SET DEFAULT 1",
            "ALTER TABLE a.t ADD COLUMN IF NOT EXISTS c int, DROP CONSTRAINT IF EXISTS t_check",
            "ALTER TABLE a.t ADD COLUMN IF NOT EXISTS c int, ADD COLUMN d int",
        ] {
            let why = classify_step(refused).expect_err(refused);
            assert!(why.contains("several actions"), "{refused}: {why}");
        }
    }

    #[test]
    fn a_table_declares_its_columns_not_its_constraints() {
        let cols = table_columns(
            "CREATE TABLE a.t (\n  id integer NOT NULL DEFAULT nextval('a.s'::regclass), -- the id (a, b\n  -- note, with (parens\n  name text CHECK (name <> ''),\n  n numeric(78, 0),\n  CONSTRAINT t_pkey PRIMARY KEY (id),\n  UNIQUE (name)\n)",
        );
        assert_eq!(cols, vec!["id", "name", "n"]);
    }

    #[test]
    fn every_statement_of_this_binarys_schema_is_classified() {
        let plan = plan(crate::SCHEMA_SQL).expect("schema.sql fully classified");
        let creates = plan
            .iter()
            .filter(|p| matches!(p.step, Step::Create { .. }))
            .count();
        assert!(creates > 300, "{creates}");
        let tables: Vec<&Planned> = plan.iter().filter(|p| matches!(&p.step, Step::Create { object: Object::Relation(r), .. } if r == "content.deployments")).collect();
        assert_eq!(tables.len(), 1);
        let Step::Create { columns, .. } = &tables[0].step else {
            unreachable!()
        };
        assert!(
            columns.contains(&"deleter_deployment".to_string())
                && columns.contains(&"auth_chain".to_string()),
            "{columns:?}"
        );
        assert!(plan.iter().any(|p| matches!(&p.step, Step::Create { object: Object::Function { name, .. }, .. } if name.starts_with("deploy_entity_"))));
        assert!(plan.iter().any(|p| matches!(&p.step, Step::Create { object: Object::Index(i), .. } if i.starts_with("content."))));
        assert!(plan.iter().any(|p| matches!(&p.step, Step::Create { object: Object::Relation(r), .. } if r == LEDGER)), "the steps ledger is part of the layout");
    }

    #[test]
    fn removal_feed_objects_and_seeds_are_in_the_existing_database_plan() {
        let planned = plan(crate::SCHEMA_SQL).unwrap();
        for name in [
            "explore.place_removal_pending",
            "explore.place_removal_state",
        ] {
            assert!(planned.iter().any(
                |p| matches!(&p.step, Step::Create { object: Object::Relation(n), .. } if n == name)
            ));
            assert!(
                planned
                    .iter()
                    .any(|p| matches!(&p.step, Step::FollowUp(Object::Relation(n)) if n == name))
            );
        }
        assert!(planned.iter().any(|p| matches!(&p.step, Step::Create { object: Object::Function {schema,name}, .. } if schema == "explore" && name == "capture_place_removal")));
        for (name, table) in [
            ("place_removal_capture", "explore.place"),
            ("local_world_removal_capture", "explore.place_world_local"),
        ] {
            assert!(planned.iter().any(|p| matches!(&p.step, Step::Create { object: Object::Trigger {name:n,table:t}, .. } if n == name && t == table)));
        }
    }

    /// The trades mirror counts' triggers are planned before their seed, a
    /// follow-up of `shop.trades_count_deltas` (the order the seed's lock
    /// argument rests on; the upgrade test runs it against a held writer).
    #[test]
    fn trades_count_triggers_precede_their_seed() {
        let planned = plan(crate::SCHEMA_SQL).unwrap();
        let seed = planned
            .iter()
            .position(|p| matches!(&p.step, Step::FollowUp(Object::Relation(n)) if n == "shop.trades_count_deltas"))
            .expect("the seed is planned");
        for name in [
            "trades_count_insert",
            "trades_count_delete",
            "trades_count_update",
            "trades_count_truncate",
        ] {
            let trigger = planned
                .iter()
                .position(|p| matches!(&p.step, Step::Create { object: Object::Trigger { name: n, table: t }, .. } if n == name && t == "shop.trades"))
                .unwrap_or_else(|| panic!("{name} is planned"));
            assert!(trigger < seed, "{name} precedes the seed");
        }
    }

    /// A stamped database gains the stream key notifications with no step.
    #[test]
    fn world_authority_notifications_are_in_the_existing_database_plan() {
        let planned = plan(crate::SCHEMA_SQL).unwrap();
        assert!(planned.iter().any(|p| matches!(&p.step, Step::Create { object: Object::Function {schema,name}, .. } if schema == "worlds" && name == "notify_world_authority")));
        for (name, table) in [
            (
                "world_scenes_deployed_authority_notify",
                "worlds.world_scenes",
            ),
            (
                "world_scenes_removed_authority_notify",
                "worlds.world_scenes",
            ),
            ("worlds_owner_authority_notify", "worlds.worlds"),
            (
                "world_permissions_authority_notify",
                "worlds.world_permissions",
            ),
            (
                "world_permission_parcels_authority_notify",
                "worlds.world_permission_parcels",
            ),
        ] {
            assert!(planned.iter().any(|p| matches!(&p.step, Step::Create { object: Object::Trigger {name:n,table:t}, .. } if n == name && t == table)), "{name}");
        }
    }

    #[tokio::test]
    async fn streaming_binding_objects_preserve_existing_identity_and_transaction_history() {
        let Some(pool) = crate::scratch::pool(2).await else {
            return;
        };
        let schema = format!("binding_upgrade_{}", uuid::Uuid::new_v4().simple());
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}; CREATE TABLE {schema}.world_scene_place(world_name text,identity uuid,entity_id text,active boolean); INSERT INTO {schema}.world_scene_place VALUES ('test.eth','11111111-1111-4111-8111-111111111111','old',true)")))
            .execute(&pool).await.unwrap();
        let objects = plan(crate::SCHEMA_SQL)
            .unwrap()
            .into_iter()
            .filter(|p| match &p.step {
                Step::Create {
                    object: Object::Relation(name),
                    ..
                } => name == "explore.world_scene_binding",
                Step::Create {
                    object: Object::Function { schema, name },
                    ..
                } => schema == "explore" && name == "retain_world_scene_binding",
                Step::Create {
                    object: Object::Trigger { name, table },
                    ..
                } => name == "world_scene_binding_retained" && table == "explore.world_scene_place",
                _ => false,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            objects.len(),
            3,
            "all recovery objects must be in the upgrade plan"
        );
        for object in objects {
            sqlx::raw_sql(sqlx::AssertSqlSafe(
                object.sql.replace("explore.", &format!("{schema}.")),
            ))
            .execute(&pool)
            .await
            .unwrap();
        }
        let mut tx = pool.begin().await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE {schema}.world_scene_place SET entity_id='rolled-back'"
        )))
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.rollback().await.unwrap();
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT count(*) FROM {schema}.world_scene_binding"
        )))
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            count, 0,
            "rolled-back publication must not leave recovery evidence"
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!("UPDATE {schema}.world_scene_place SET entity_id='new'; UPDATE {schema}.world_scene_place SET active=false,entity_id=NULL; UPDATE {schema}.world_scene_place SET active=true,entity_id='new'; DELETE FROM {schema}.world_scene_place")))
            .execute(&pool).await.unwrap();
        let bindings: Vec<(String, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT entity_id,identity::text FROM {schema}.world_scene_binding ORDER BY entity_id"
        )))
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            bindings,
            vec![
                ("new".into(), "11111111-1111-4111-8111-111111111111".into()),
                ("old".into(), "11111111-1111-4111-8111-111111111111".into())
            ]
        );
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
            .execute(&pool)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn schema_migrate_installs_the_pulse_world_avatar_admission_objects() {
        let Some(pool) = crate::scratch::isolated_pool(2).await else {
            return;
        };
        // Reconstruct the prior layout in the isolated fixture. No step is
        // added to the ledger for a table created by the additive object pass.
        sqlx::raw_sql(
            "DROP TABLE social.pulse_world_password_admissions;
             DROP INDEX worlds.worlds_realm_name_override_idx;",
        )
        .execute(&pool)
        .await
        .unwrap();
        migrate(&pool, crate::SCHEMA_SQL, crate::MIGRATIONS_SQL)
            .await
            .unwrap();
        let indexes_exist: bool = sqlx::query_scalar(
            "SELECT to_regclass('social.pulse_world_password_admissions_expiry_idx') IS NOT NULL
                 AND to_regclass('worlds.worlds_realm_name_override_idx') IS NOT NULL",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(indexes_exist);
        let replay = migrate(&pool, crate::SCHEMA_SQL, crate::MIGRATIONS_SQL)
            .await
            .unwrap();
        assert!(replay.created.is_empty());
    }

    #[tokio::test]
    async fn existing_catalogue_migration_installs_removal_triggers_and_seeds_once() {
        let Some(pool) = crate::scratch::pool(2).await else {
            return;
        };
        let schema = format!("removal_mig_{}", uuid::Uuid::new_v4().simple());
        let columns = "id text PRIMARY KEY, creator_address text, world boolean NOT NULL DEFAULT false, world_name text, base_position text NOT NULL DEFAULT '0,0', raw jsonb NOT NULL DEFAULT '{}', removal_admin_keys text[] NOT NULL DEFAULT '{}', disabled boolean NOT NULL DEFAULT false";
        let older = format!(
            "CREATE SCHEMA {schema}; CREATE TABLE {schema}.place ({columns}); CREATE TABLE {schema}.place_world_local ({columns}); CREATE TABLE {schema}.place_moderation (place_id text PRIMARY KEY, disabled boolean, reason text); CREATE TABLE {schema}.world_scene_place (identity uuid PRIMARY KEY, world_name text, active boolean); CREATE TABLE {schema}.scene_admins (place_id text, admin_address text, added_by text, active boolean); CREATE VIEW {schema}.place_indexed AS SELECT * FROM {schema}.place UNION ALL SELECT * FROM {schema}.place_world_local; INSERT INTO {schema}.place (id, disabled) VALUES ('existing-disabled', true), ('existing-active', false);"
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(older.clone()))
            .execute(&pool)
            .await
            .unwrap();
        let schema_statements = statements(crate::SCHEMA_SQL);
        let first = schema_statements
            .iter()
            .position(|sql| sql.starts_with("CREATE TABLE explore.place_removal_pending ("))
            .unwrap();
        let last = schema_statements
            .iter()
            .position(|sql| sql.starts_with("CREATE TRIGGER local_world_removal_capture "))
            .unwrap();
        let additions = schema_statements[first..=last].join(";\n");
        let newer = format!("{older}\n{additions};")
            .replace("explore.", &format!("{schema}."))
            .replace("social.", &format!("{schema}."));
        let done = migrate(&pool, &newer, "").await.unwrap();
        assert!(
            done.created.iter().any(
                |o| matches!(o, Object::Trigger { name, .. } if name == "place_removal_capture")
            )
        );
        let seeded: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT count(*) FROM {schema}.place_removal_pending"
        )))
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(seeded, 1);
        let notify: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT notify FROM {schema}.place_removal_pending WHERE place_id='existing-disabled'"
        )))
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(
            !notify,
            "first-activation seed must retain cleanup without historical notices"
        );
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM {schema}.place WHERE id = 'existing-active'"
        )))
        .execute(&pool)
        .await
        .unwrap();
        let captured: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT count(*) FROM {schema}.place_removal_pending"
        )))
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            captured, 2,
            "trigger captures removals from preexisting tables"
        );
        let notify: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT notify FROM {schema}.place_removal_pending WHERE place_id='existing-active'"
        )))
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(
            notify,
            "live removals remain enabled after historical seeding"
        );
        assert!(migrate(&pool, &newer, "").await.unwrap().is_empty());
        let after: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT count(*) FROM {schema}.place_removal_pending"
        )))
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(after, 2, "migration does not replay the initial seed");
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
            .execute(&pool)
            .await
            .unwrap();
    }

    #[test]
    fn every_step_of_this_binary_is_additive_and_named_in_order() {
        let steps = parse_steps(crate::MIGRATIONS_SQL);
        assert!(
            !steps.is_empty(),
            "schemas/migrations/ holds the closure base's upgrade at least"
        );
        assert_eq!(steps[0].name, "0001_credits_purchases_quantity_source");
        let linted = lint_steps(&steps).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(linted[0].1.len(), 4, "{:?}", linted[0].1);
        assert!(
            matches!(&linted[0].1[2].1, StepStatement::AddConstraint { table, name } if table == "credits.purchases" && name == "purchases_quantity_check")
        );
        assert!(steps.iter().all(|s| s.sha256.len() == 64));
    }

    #[test]
    fn retirement_is_bound_to_the_exact_immutable_step_and_schema_version() {
        let steps = parse_steps(crate::MIGRATIONS_SQL);
        let step = steps.iter().find(|s| s.name == RETIRED_VOICE_STEP).unwrap();
        assert!(!step_retired(step, 2).unwrap());
        assert!(step_retired(step, 3).unwrap());
        assert!(step_retired(step, 4).unwrap());
        assert!(
            !fresh_steps(steps.clone())
                .unwrap()
                .iter()
                .any(|s| s.name == RETIRED_VOICE_STEP)
        );
        let mut changed = step.clone();
        changed.sql.push_str(" -- changed");
        changed.sha256 = hex::encode(Sha256::digest(changed.sql.as_bytes()));
        assert!(matches!(
            step_retired(&changed, 3),
            Err(MigrateError::StepDrift { .. })
        ));
        changed.name.push_str("_another");
        assert!(!step_retired(&changed, 3).unwrap());
    }

    #[tokio::test]
    async fn streaming_recipient_upgrade_preserves_scalar_intents_and_delivery_progress() {
        let Some(pool) = crate::scratch::pool(2).await else {
            return;
        };
        let schema = format!("stream_notice_mig_{}", uuid::Uuid::new_v4().simple());
        let older = format!(
            "CREATE SCHEMA {schema}; CREATE TABLE {schema}.scene_stream_cleanup (recipient text,metadata jsonb); CREATE TABLE {schema}.place_removal_pending (owner_address text); INSERT INTO {schema}.scene_stream_cleanup VALUES ('saved-owner','{{\"title\":\"saved\"}}'); INSERT INTO {schema}.place_removal_pending VALUES ('place-owner');"
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(older))
            .execute(&pool)
            .await
            .unwrap();
        let steps = parse_steps(crate::MIGRATIONS_SQL);
        let step = steps
            .iter()
            .find(|s| s.name == "0058_streaming_notification_recipients")
            .unwrap();
        lint_steps(std::slice::from_ref(step)).unwrap();
        let sql = step
            .sql
            .replace("social.", &format!("{schema}."))
            .replace("explore.", &format!("{schema}."));
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql.clone()))
            .execute(&pool)
            .await
            .unwrap();
        let state:(String,String,Vec<String>,bool,i32)=sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT recipient,metadata->>'title',recipients,recipients_resolved,recipient_cursor FROM {schema}.scene_stream_cleanup")))
            .fetch_one(&pool).await.unwrap();
        assert_eq!(
            state,
            ("saved-owner".into(), "saved".into(), vec![], false, 0)
        );
        let state:(String,bool,bool,i32)=sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT owner_address,notify,recipients_resolved,recipient_cursor FROM {schema}.place_removal_pending")))
            .fetch_one(&pool).await.unwrap();
        assert_eq!(state, ("place-owner".into(), true, false, 0));
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!("UPDATE {schema}.scene_stream_cleanup SET recipients='{{saved-owner,admin}}',recipients_resolved=true,recipient_cursor=1; UPDATE {schema}.place_removal_pending SET recipients='{{place-owner,admin}}',recipients_resolved=true,recipient_cursor=1,notify=false;")))
            .execute(&pool).await.unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&pool)
            .await
            .unwrap();
        let state: (bool, i32) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT recipients_resolved,recipient_cursor FROM {schema}.scene_stream_cleanup"
        )))
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(state, (true, 1));
        let state: (bool, i32, bool) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT recipients_resolved,recipient_cursor,notify FROM {schema}.place_removal_pending"
        )))
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(state, (true, 1, false));
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
            .execute(&pool)
            .await
            .unwrap();
    }

    #[test]
    fn streaming_upgrade_uses_actual_additive_step_and_bootstrap_objects() {
        let steps = parse_steps(crate::MIGRATIONS_SQL);
        let step = steps
            .iter()
            .find(|s| s.name == "0008_comms_stream_cleanup")
            .expect("actual streaming migration is embedded");
        let linted = lint_steps(std::slice::from_ref(step)).unwrap();
        assert_eq!(linted[0].1.len(), 3);
        assert!(
            linted[0]
                .1
                .iter()
                .all(|(_, kind)| matches!(kind, StepStatement::AddColumns { table, .. } if table == "social.scene_stream_access"))
        );
        // Production classification accepts replay against already-present columns
        // only with PostgreSQL's IF NOT EXISTS no-op semantics.
        for (statement, kind) in &linted[0].1 {
            assert_eq!(&classify_step(statement).unwrap(), kind);
            assert!(classify_step(&statement.replace(" IF NOT EXISTS", "")).is_err());
        }
        assert!(step_needs_apply(step, None).unwrap());
        assert!(!step_needs_apply(step, Some(&step.sha256)).unwrap());
        assert!(matches!(
            step_needs_apply(step, Some("different")),
            Err(MigrateError::StepDrift { .. })
        ));
        let objects = plan(crate::SCHEMA_SQL).unwrap();
        let access=objects.iter().find(|p|matches!(&p.step,Step::Create{object:Object::Relation(r),..}if r=="social.scene_stream_access")).unwrap();
        let Step::Create { columns, .. } = &access.step else {
            unreachable!()
        };
        for column in [
            "streaming_state_version",
            "streaming_checked_at",
            "cleanup_retry_at",
        ] {
            assert!(columns.iter().any(|c| c == column));
        }
        assert!(objects.iter().any(|p|matches!(&p.step,Step::Create{object:Object::Relation(r),..}if r=="social.scene_stream_cleanup")));
        assert!(objects.iter().any(|p|matches!(&p.step,Step::Create{object:Object::Index(i),..}if i=="social.scene_stream_access_reconcile_idx")));
    }

    #[test]
    fn a_view_is_replaced_in_place_and_nothing_else_is() {
        assert_eq!(
            view_replacement("CREATE VIEW a.v AS\n    SELECT 1;").as_deref(),
            Some("CREATE OR REPLACE VIEW a.v AS\n    SELECT 1;")
        );
        assert!(view_replacement("CREATE TABLE a.t (c int)").is_none());
        assert!(view_replacement("CREATE MATERIALIZED VIEW a.v AS SELECT 1").is_none());
    }

    #[test]
    fn a_step_sets_or_resets_autovacuum_storage_parameters_and_no_other() {
        for ok in [
            "ALTER TABLE a.t SET (autovacuum_vacuum_threshold = 10000)",
            "ALTER TABLE IF EXISTS a.t SET (autovacuum_vacuum_scale_factor = 0, autovacuum_vacuum_threshold = 10000,\n    autovacuum_analyze_scale_factor = 0.05, autovacuum_vacuum_insert_threshold = -1)",
            "ALTER TABLE a.t SET (toast.autovacuum_enabled = false)",
            "ALTER TABLE ONLY a.t SET (autovacuum_enabled = on)",
            "alter table if exists only a.t set(AUTOVACUUM_VACUUM_COST_DELAY='2', autovacuum_enabled = 'true');",
            "ALTER TABLE a.t RESET (autovacuum_vacuum_threshold)",
            "ALTER TABLE IF EXISTS a.t RESET (autovacuum_vacuum_threshold, toast.autovacuum_enabled)",
        ] {
            assert_eq!(classify_step(ok), Ok(StepStatement::Plain), "{ok}");
        }
        // The commas inside the parentheses separate parameters, not actions.
        assert_eq!(
            top_level_comma_parts(
                "ALTER TABLE a.t SET (autovacuum_vacuum_threshold = 1, autovacuum_analyze_threshold = 2)"
            )
            .len(),
            1
        );
        let parameters = "only autovacuum storage parameters";
        for (bad, why) in [
            ("ALTER TABLE a.t SET (fillfactor = 90)", parameters),
            ("ALTER TABLE a.t SET (parallel_workers = 4)", parameters),
            (
                "ALTER TABLE a.t SET (toast.vacuum_truncate = false)",
                parameters,
            ),
            (
                "ALTER TABLE a.t SET (autovacuum_vacuum_threshold = 10000, fillfactor = 90)",
                parameters,
            ),
            (
                "ALTER TABLE a.t RESET (autovacuum_vacuum_threshold, fillfactor)",
                parameters,
            ),
            ("ALTER TABLE a.t SET (autovacuum_enabled)", parameters),
            (
                "ALTER TABLE a.t SET (autovacuum_vacuum_threshold = current_setting('x'))",
                parameters,
            ),
            (
                "ALTER TABLE a.t SET (autovacuum_vacuum_threshold = 1.2.3)",
                parameters,
            ),
            (
                "ALTER TABLE a.t SET (autovacuum_vacuum_threshold = '')",
                parameters,
            ),
            (
                "ALTER TABLE a.t RESET (autovacuum_vacuum_threshold = 1)",
                parameters,
            ),
            (
                "ALTER TABLE a.t SET (\"autovacuum_enabled\" = false)",
                parameters,
            ),
            ("ALTER TABLE a.t SET ()", parameters),
            (
                "ALTER TABLE a.t SET (autovacuum_vacuum_threshold = 1) NOWAIT",
                parameters,
            ),
            (
                "ALTER TABLE a.t SET (autovacuum_vacuum_threshold = 10000), ADD COLUMN IF NOT EXISTS c int",
                "several actions",
            ),
            (
                "ALTER TABLE a.t ADD COLUMN IF NOT EXISTS c int, SET (autovacuum_vacuum_threshold = 10000)",
                "several actions",
            ),
            (
                "ALTER TABLE a.t SET (autovacuum_enabled = false), SET UNLOGGED",
                "several actions",
            ),
            ("ALTER TABLE a.t SET LOGGED", "persistence"),
            ("ALTER TABLE a.t SET UNLOGGED", "DISPOSABLE"),
            ("ALTER TABLE a.t SET SCHEMA b", "does not know"),
            ("ALTER TABLE a.t SET TABLESPACE b", "does not know"),
        ] {
            let err = classify_step(bad).expect_err(bad);
            assert!(err.contains(why), "{bad}: {err}");
        }
    }

    #[test]
    fn a_step_lint_takes_the_additive_forms_and_refuses_the_rest() {
        for ok in [
            "ALTER TABLE a.t ADD COLUMN IF NOT EXISTS c integer NOT NULL DEFAULT 0",
            "ALTER TABLE IF EXISTS a.t ADD COLUMN IF NOT EXISTS c text",
            "ALTER TABLE IF EXISTS a.t ADD COLUMN IF NOT EXISTS c integer GENERATED ALWAYS AS (CASE WHEN d ~ '^[0-9]{1,3}$' THEN (d)::int END) STORED, ADD COLUMN IF NOT EXISTS e text",
            "ALTER TABLE a.t DROP CONSTRAINT IF EXISTS t_check",
            "ALTER TABLE a.t ALTER COLUMN c SET DEFAULT 1",
            "ALTER TABLE a.t ALTER COLUMN c DROP NOT NULL",
            "ALTER TYPE a.kind ADD VALUE IF NOT EXISTS 'x'",
            "CREATE OR REPLACE FUNCTION a.f() RETURNS int LANGUAGE sql AS $f$ SELECT 1 $f$",
            "CREATE OR REPLACE TRIGGER a_t AFTER INSERT ON a.t FOR EACH ROW EXECUTE FUNCTION a.f()",
            "CREATE FUNCTION a.f_47d21316abf2(text) RETURNS int LANGUAGE sql RETURN 1",
            "UPDATE a.t SET c = 1 WHERE c IS NULL",
            "COMMENT ON COLUMN a.t.c IS 'x'",
            "DROP INDEX IF EXISTS a.t_idx",
            "DROP INDEX IF EXISTS a.t_idx, a.u_idx RESTRICT;",
        ] {
            assert!(classify_step(ok).is_ok(), "{ok}: {:?}", classify_step(ok));
        }
        assert_eq!(
            classify_step("ALTER TABLE a.t ADD CONSTRAINT t_c_check CHECK (c >= 0)"),
            Ok(StepStatement::AddConstraint {
                table: "a.t".into(),
                name: "t_c_check".into()
            })
        );
        // The name as PostgreSQL stores it, as `DROP CONSTRAINT` reads it.
        assert_eq!(
            classify_step("ALTER TABLE a.t ADD CONSTRAINT T_C_Check CHECK (c >= 0)"),
            Ok(StepStatement::AddConstraint {
                table: "a.t".into(),
                name: "t_c_check".into()
            })
        );
        assert_eq!(
            classify_step("ALTER TABLE a.t DROP CONSTRAINT IF EXISTS \"T_C\";"),
            Ok(StepStatement::DropConstraint {
                table: "a.t".into(),
                name: "T_C".into()
            })
        );
        assert_eq!(
            classify_step(
                "CREATE FUNCTION a.f_47d21316abf2(text) RETURNS int LANGUAGE sql RETURN 1"
            ),
            Ok(StepStatement::CreateFunction {
                schema: "a".into(),
                name: "f_47d21316abf2".into()
            })
        );
        for (bad, why) in [
            ("ALTER TABLE a.t ADD COLUMN c integer", "IF NOT EXISTS"),
            (
                "ALTER TABLE IF EXISTS a.t ADD COLUMN IF NOT EXISTS c integer GENERATED ALWAYS AS (CASE WHEN d ~ '^[0-9]{1,3}$' THEN (d)::int END) STORED, ADD COLUMN e text",
                "several actions",
            ),
            (
                "ALTER TABLE a.t ADD COLUMN IF NOT EXISTS c integer, ADD CONSTRAINT t_c_check CHECK (c >= 0)",
                "several actions",
            ),
            ("ALTER TABLE a.t DROP COLUMN c", "never drops a column"),
            ("ALTER TABLE a.t DROP CONSTRAINT t_check", "IF EXISTS"),
            (
                "ALTER TABLE a.t DROP CONSTRAINT IF EXISTS t_pkey CASCADE",
                "without CASCADE",
            ),
            (
                "ALTER TABLE a.t DROP CONSTRAINT IF EXISTS t_pkey cascade;",
                "without CASCADE",
            ),
            ("DROP INDEX IF EXISTS a.t_key CASCADE", "without CASCADE"),
            (
                "DROP INDEX IF EXISTS a.t_idx, a.t_key cascade;",
                "without CASCADE",
            ),
            // CASCADE glued to what precedes it, as PostgreSQL reads it.
            (
                "ALTER TABLE a.t DROP CONSTRAINT IF EXISTS t_pkey/**/CASCADE",
                "without CASCADE",
            ),
            (
                "ALTER TABLE a.t DROP CONSTRAINT IF EXISTS \"t_pkey\"CASCADE",
                "without CASCADE",
            ),
            (
                "ALTER TABLE a.t DROP CONSTRAINT IF EXISTS \"t\"\"pkey\"CASCADE",
                "without CASCADE",
            ),
            ("DROP INDEX IF EXISTS a.t_key/**/CASCADE", "without CASCADE"),
            (
                "DROP INDEX IF EXISTS \"a\".\"t_key\"CASCADE",
                "without CASCADE",
            ),
            (
                "DROP INDEX IF EXISTS a.\"t\"\"key\"CASCADE",
                "without CASCADE",
            ),
            // A bare `\r` ends a `--` comment, and `\v` is whitespace.
            (
                "DROP INDEX IF EXISTS a.t_key -- x\rCASCADE",
                "without CASCADE",
            ),
            ("DROP INDEX IF EXISTS a.t_key\x0BCASCADE", "without CASCADE"),
            (
                "ALTER TABLE a.t DROP CONSTRAINT IF EXISTS c -- x\rCASCADE",
                "without CASCADE",
            ),
            (
                "ALTER TABLE a.t DROP CONSTRAINT IF EXISTS c\x0BCASCADE",
                "without CASCADE",
            ),
            (
                "ALTER TABLE a.t ALTER COLUMN c TYPE bigint",
                "never retypes",
            ),
            (
                "ALTER TABLE a.t ALTER COLUMN c SET NOT NULL",
                "SET NOT NULL",
            ),
            ("ALTER TABLE a.t RENAME COLUMN c TO d", "never renames"),
            ("ALTER TABLE a.t RENAME TO u", "never renames"),
            ("DROP TABLE a.t", "never drops"),
            ("DROP SCHEMA a CASCADE", "never drops"),
            ("DELETE FROM a.t WHERE c = 1", "never deletes"),
            ("TRUNCATE a.t", "never deletes"),
            ("CREATE TABLE a.u (id int)", "does not create"),
            (
                "CREATE FUNCTION a.f(text) RETURNS int LANGUAGE sql RETURN 1",
                "hash of its definition",
            ),
            (
                "CREATE FUNCTION f_47d21316abf2(text) RETURNS int LANGUAGE sql RETURN 1",
                "hash of its definition",
            ),
            ("CREATE INDEX IF NOT EXISTS i ON a.t (c)", "does not create"),
            ("DO $$ BEGIN PERFORM 1; END $$", "DO block"),
            (
                "ALTER TYPE a.kind RENAME VALUE 'x' TO 'y'",
                "ADD VALUE IF NOT EXISTS",
            ),
            ("SELECT 1", "does not know"),
        ] {
            let err = classify_step(bad).expect_err(bad);
            assert!(err.contains(why), "{bad}: {err}");
        }
        let unordered = vec![
            MigrationStep {
                name: "0002_b".into(),
                sql: "UPDATE a.t SET c = 1;\n".into(),
                sha256: String::new(),
            },
            MigrationStep {
                name: "0001_a".into(),
                sql: "UPDATE a.t SET c = 1;\n".into(),
                sha256: String::new(),
            },
        ];
        assert!(
            matches!(lint_steps(&unordered), Err(MigrateError::StepRefused { step, .. }) if step == "0001_a")
        );
    }

    #[test]
    fn steps_are_parsed_from_the_rendering_by_marker_and_digested() {
        let rendered = "-- header\n-- more\n\n-- ════ step 0001_a ════\n\n-- why\nUPDATE a.t SET c = 1;\n\n-- ════ step 0002_b ════\n\nALTER TABLE a.t ADD COLUMN IF NOT EXISTS d text;\n";
        let steps = parse_steps(rendered);
        assert_eq!(
            steps.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            ["0001_a", "0002_b"]
        );
        assert_eq!(steps[0].sql, "-- why\nUPDATE a.t SET c = 1;\n");
        assert_eq!(
            steps[1].sql,
            "ALTER TABLE a.t ADD COLUMN IF NOT EXISTS d text;\n"
        );
        assert_eq!(
            steps[1].sha256,
            hex::encode(Sha256::digest(steps[1].sql.as_bytes()))
        );
        assert!(parse_steps("-- nothing\n").is_empty());
    }

    #[test]
    fn the_layout_names_the_stamp_the_schema_digest_and_every_step() {
        let rendered = "-- ════ step 0001_a ════\nUPDATE a.t SET c = 1;\n";
        let base = layout("catalyst", 2, "CREATE TABLE a.t ();\n", rendered);
        let lines: Vec<&str> = base.lines().collect();
        assert_eq!(lines[0], "identity catalyst");
        assert_eq!(lines[1], "version 2");
        assert_eq!(
            lines[2],
            format!(
                "schema {}",
                hex::encode(Sha256::digest(b"CREATE TABLE a.t ();\n"))
            )
        );
        assert_eq!(
            lines[3],
            format!("step 0001_a {}", parse_steps(rendered)[0].sha256)
        );
        assert_eq!(lines.len(), 4);
        // a new step, a new table or a new version is another layout
        let ahead = format!("{rendered}-- ════ step 0002_b ════\nUPDATE a.t SET c = 2;\n");
        assert_ne!(
            layout("catalyst", 2, "CREATE TABLE a.t ();\n", &ahead),
            base
        );
        assert_ne!(
            layout(
                "catalyst",
                2,
                "CREATE TABLE a.t (); CREATE TABLE a.u ();\n",
                rendered
            ),
            base
        );
        assert_ne!(
            layout("catalyst", 3, "CREATE TABLE a.t ();\n", rendered),
            base
        );
        assert_eq!(
            layout("catalyst", 2, "CREATE TABLE a.t ();\n", rendered),
            base
        );
    }

    #[test]
    fn hash_named_prefixes_need_twelve_lowercase_hex_digits() {
        assert_eq!(
            hash_named_prefix("unpublish_scene_47d21316abf2"),
            Some("unpublish_scene")
        );
        assert_eq!(hash_named_prefix("decode_coord"), None);
        assert_eq!(hash_named_prefix("f_47D21316ABF2"), None);
        assert_eq!(hash_named_prefix("f_47d21316abf"), None);
    }

    /// A hash-named function the layout replaced is listed for the operator to
    /// drop; the layout's own functions and unrelated ones are not.
    #[tokio::test]
    async fn status_lists_hash_named_functions_the_layout_superseded() {
        let Some(pool) = crate::scratch::pool(2).await else {
            return;
        };
        let schema = format!("fns_{}", uuid::Uuid::new_v4().simple());
        let body = "RETURNS int LANGUAGE sql AS $f$ SELECT 1; $f$";
        let layout = format!(
            "CREATE SCHEMA {schema};\nCREATE FUNCTION {schema}.unpublish_scene_bbbbbbbbbbbb(text, text) {body};\n\
             CREATE FUNCTION {schema}.helper() {body};"
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "{layout}\nCREATE FUNCTION {schema}.unpublish_scene_aaaaaaaaaaaa(text) {body};\n\
             CREATE FUNCTION {schema}.unpublish_scene_notes() {body};\n\
             CREATE FUNCTION {schema}.helper_aaaaaaaaaaaa() {body};"
        )))
        .execute(&pool)
        .await
        .unwrap();
        let mut conn = pool.acquire().await.unwrap();
        let found = superseded_functions(&mut conn, &plan(&layout).unwrap())
            .await
            .unwrap();
        assert_eq!(
            found,
            vec![format!("{schema}.unpublish_scene_aaaaaaaaaaaa(text)")]
        );
        drop(conn);
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
            .execute(&pool)
            .await
            .unwrap();
    }

    /// A hash-named function the layout no longer declares stays off the list
    /// while a generated column, a column default or an index calls it: a step
    /// replaced its body in place, and dropping it would drop the column.
    #[tokio::test]
    async fn status_keeps_hash_named_functions_a_generated_column_or_index_calls() {
        let Some(pool) = crate::scratch::pool(2).await else {
            return;
        };
        let schema = format!("fns_{}", uuid::Uuid::new_v4().simple());
        let body = "RETURNS int LANGUAGE sql IMMUTABLE AS $f$ SELECT length($1); $f$";
        let layout = format!(
            "CREATE SCHEMA {schema};\nCREATE FUNCTION {schema}.live_until_bbbbbbbbbbbb(text) {body};"
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "{layout}\n\
             CREATE FUNCTION {schema}.live_until_aaaaaaaaaaaa(text) {body};\n\
             CREATE FUNCTION {schema}.live_until_cccccccccccc(text) {body};\n\
             CREATE FUNCTION {schema}.live_until_dddddddddddd(text) {body};\n\
             CREATE FUNCTION {schema}.live_until_eeeeeeeeeeee(text) {body};\n\
             CREATE TABLE {schema}.event (\
               raw text, \
               live_until int GENERATED ALWAYS AS ({schema}.live_until_aaaaaaaaaaaa(raw)) STORED, \
               size int DEFAULT {schema}.live_until_cccccccccccc('default'));\n\
             CREATE INDEX event_live_until_idx ON {schema}.event (({schema}.live_until_dddddddddddd(raw)));"
        )))
        .execute(&pool)
        .await
        .unwrap();
        let mut conn = pool.acquire().await.unwrap();
        let found = superseded_functions(&mut conn, &plan(&layout).unwrap())
            .await
            .unwrap();
        assert_eq!(
            found,
            vec![format!("{schema}.live_until_eeeeeeeeeeee(text)")]
        );
        drop(conn);
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
            .execute(&pool)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn an_older_database_is_brought_up_to_the_layout_and_drift_is_refused() {
        let Some(pool) = crate::scratch::pool(2).await else {
            return;
        };
        let schema = format!("mig_{}", uuid::Uuid::new_v4().simple());
        let older = format!(
            "CREATE SCHEMA {schema};\nCREATE TABLE {schema}.kept (id integer PRIMARY KEY);\nINSERT INTO {schema}.kept VALUES (1);"
        );
        let newer = format!(
            "CREATE SCHEMA {schema};\nCREATE TABLE {schema}.kept (id integer PRIMARY KEY);\nINSERT INTO {schema}.kept VALUES (1);\n\
             CREATE SEQUENCE {schema}.s;\nCREATE TABLE {schema}.added (id integer NOT NULL DEFAULT nextval('{schema}.s'::regclass), note text);\n\
             ALTER SEQUENCE {schema}.s OWNED BY {schema}.added.id;\nINSERT INTO {schema}.added (note) VALUES ('seed');\n\
             CREATE INDEX added_note_idx ON {schema}.added (note);\n\
             CREATE FUNCTION {schema}.f() RETURNS int LANGUAGE sql AS $f$ SELECT 1; $f$;"
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(older.clone()))
            .execute(&pool)
            .await
            .unwrap();
        let before = gaps(&pool, &newer).await.unwrap();
        assert_eq!(before.fatal().len(), 3, "{:?}", before.fatal());
        assert_eq!(before.indexes().len(), 1);
        let done = migrate(&pool, &newer, "").await.unwrap();
        assert_eq!(done.created.len(), 4, "{done:?}");
        assert!(done.steps.is_empty());
        let seeded: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT count(*) FROM {schema}.added"
        )))
        .fetch_one(&pool)
        .await
        .unwrap();
        let kept: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT count(*) FROM {schema}.kept"
        )))
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            (seeded, kept),
            (1, 1),
            "a new table's seed runs, an existing table's never again"
        );
        assert!(gaps(&pool, &newer).await.unwrap().fatal().is_empty());
        assert!(
            migrate(&pool, &newer, "").await.unwrap().is_empty(),
            "idempotent"
        );
        let drifted = newer.replace("note text)", "note text, extra boolean)");
        match migrate(&pool, &drifted, "").await {
            Err(MigrateError::Drift(cols)) => assert_eq!(cols, format!("{schema}.added.extra")),
            other => panic!("{other:?}"),
        }
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
            .execute(&pool)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn sale_accounting_records_the_step_when_the_bid_fee_check_already_exists() {
        use crate::scratch::{OwnedDatabase, Schema};

        let Some(db) = OwnedDatabase::new("sale_step", Schema::Full, 2).await else {
            return;
        };
        let pool = &db.pool;
        let step = "0064_shop_sale_accounting";
        let migration = parse_steps(crate::MIGRATIONS_SQL)
            .into_iter()
            .find(|migration| migration.name == step)
            .unwrap();
        // Start the fee column from its pre-0064 state, then apply the real step
        // outside the ledger so its NOT VALID check exists when migrate runs.
        sqlx::query("ALTER TABLE shop.sale_event DROP COLUMN bid_fee")
            .execute(pool)
            .await
            .unwrap();
        sqlx::query("DELETE FROM meta.schema_steps WHERE step=$1")
            .bind(step)
            .execute(pool)
            .await
            .unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(migration.sql.as_str()))
            .execute(pool)
            .await
            .unwrap();
        let constraint = || {
            sqlx::query_as::<_, (i64, bool)>(
                "SELECT oid::bigint, convalidated FROM pg_constraint
                 WHERE conrelid='shop.sale_event'::regclass AND conname='sale_event_bid_fee_check'",
            )
            .fetch_one(pool)
        };
        let before = constraint().await.unwrap();
        assert!(!before.1, "0064 leaves validation to the operator");

        let applied = migrate(pool, crate::SCHEMA_SQL, crate::MIGRATIONS_SQL)
            .await
            .unwrap();
        assert_eq!(applied.steps, [step]);
        assert_eq!(constraint().await.unwrap(), before);
        let receipt = || {
            sqlx::query_as::<_, (String, bool, chrono::NaiveDateTime)>(
                "SELECT sha256, created_fresh, applied_at FROM meta.schema_steps WHERE step=$1",
            )
            .bind(step)
            .fetch_one(pool)
        };
        let recorded = receipt().await.unwrap();
        assert_eq!(recorded.0, migration.sha256);
        assert!(!recorded.1, "the runner records the step as migrated");

        assert!(
            migrate(pool, crate::SCHEMA_SQL, crate::MIGRATIONS_SQL)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(receipt().await.unwrap(), recorded);
        assert_eq!(constraint().await.unwrap(), before);
        db.drop().await;
    }

    /// A column a release added to an existing table arrives through a step:
    /// applied once, recorded with its digest, skipped on the next run, the
    /// constraint it adds skipped where schema.sql already declared it; a
    /// recorded step whose text changed is refused, a refused statement stops
    /// the run before anything is applied, and a drift no step covers rolls
    /// the whole transaction back, steps included.
    #[tokio::test]
    async fn steps_apply_once_are_recorded_and_the_refusals_leave_nothing_applied() {
        let Some(pool) = crate::scratch::pool(2).await else {
            return;
        };
        let schema = format!("stp_{}", uuid::Uuid::new_v4().simple());
        let tag = &schema[4..12];
        let older = format!(
            "CREATE SCHEMA {schema};\nCREATE TABLE {schema}.t (id integer PRIMARY KEY);\nINSERT INTO {schema}.t VALUES (1), (2);"
        );
        let newer = format!(
            "CREATE SCHEMA {schema};\nCREATE TABLE {schema}.t (id integer PRIMARY KEY, n integer NOT NULL DEFAULT 0, CONSTRAINT t_n_{tag}_check CHECK (n >= 0));\nINSERT INTO {schema}.t VALUES (1), (2);\nCREATE INDEX t_n_{tag}_idx ON {schema}.t (n);"
        );
        let step = |name: &str, body: &str| format!("-- ════ step {name} ════\n\n{body}\n");
        let body = format!(
            "ALTER TABLE {schema}.t ADD COLUMN IF NOT EXISTS n integer NOT NULL DEFAULT 0;\nALTER TABLE {schema}.t ADD CONSTRAINT t_n_{tag}_check CHECK (n >= 0);\nUPDATE {schema}.t SET n = id WHERE n = 0;"
        );
        let name = format!("9001_{tag}");
        let migrations = step(&name, &body);
        sqlx::raw_sql(sqlx::AssertSqlSafe(older))
            .execute(&pool)
            .await
            .unwrap();

        // without the step the column is drift, and nothing is applied
        match migrate(&pool, &newer, "").await {
            Err(MigrateError::Drift(cols)) => assert_eq!(cols, format!("{schema}.t.n")),
            other => panic!("{other:?}"),
        }
        // a refused statement stops the run before the transaction
        let bad = step(
            &format!("9002_{tag}"),
            &format!("ALTER TABLE {schema}.t DROP COLUMN id;"),
        );
        match migrate(&pool, &newer, &format!("{migrations}\n{bad}")).await {
            Err(MigrateError::StepRefused { step, why }) => {
                assert_eq!(step, format!("9002_{tag}"));
                assert!(why.contains("never drops a column"), "{why}");
            }
            other => panic!("{other:?}"),
        }
        let recorded: i64 =
            sqlx::query_scalar("SELECT count(*) FROM meta.schema_steps WHERE step LIKE $1")
                .bind(format!("900%_{tag}"))
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(recorded, 0, "a refused run records nothing");
        let has_n: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_attribute WHERE attrelid = to_regclass($1) AND attname = 'n')").bind(format!("{schema}.t")).fetch_one(&pool).await.unwrap();
        assert!(!has_n, "a refused run applies nothing");

        // a drift the steps do not cover rolls the applied steps back too
        let more_drift = newer.replace(
            "n integer NOT NULL DEFAULT 0,",
            "n integer NOT NULL DEFAULT 0, m integer,",
        );
        match migrate(&pool, &more_drift, &migrations).await {
            Err(MigrateError::Drift(cols)) => assert_eq!(cols, format!("{schema}.t.m")),
            other => panic!("{other:?}"),
        }
        let has_n: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_attribute WHERE attrelid = to_regclass($1) AND attname = 'n')").bind(format!("{schema}.t")).fetch_one(&pool).await.unwrap();
        assert!(
            !has_n,
            "the step's column was rolled back with the drift refusal"
        );

        // the upgrade: step, then the objects, recorded
        let done = migrate(&pool, &newer, &migrations).await.unwrap();
        assert_eq!(done.steps, vec![name.clone()]);
        assert_eq!(done.created.len(), 1, "{:?}", done.created);
        let rows: Vec<(i32, i32)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT id, n FROM {schema}.t ORDER BY id"
        )))
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            rows,
            vec![(1, 1), (2, 2)],
            "the rows survive and the backfill ran"
        );
        let (digest, fresh): (String, bool) =
            sqlx::query_as("SELECT sha256, created_fresh FROM meta.schema_steps WHERE step = $1")
                .bind(&name)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(digest, parse_steps(&migrations)[0].sha256);
        assert!(!fresh);
        assert!(gaps(&pool, &newer).await.unwrap().fatal().is_empty());
        assert!(
            migrate(&pool, &newer, &migrations)
                .await
                .unwrap()
                .is_empty(),
            "idempotent: the recorded step is skipped"
        );
        let st = status(&pool, &newer, &migrations).await.unwrap();
        assert_eq!((st.exit_code(), st.pending_steps.len()), (0, 0), "{st:?}");

        // a recorded step whose text changed is refused
        let changed = step(&name, &format!("{body}\nUPDATE {schema}.t SET n = 0;"));
        match migrate(&pool, &newer, &changed).await {
            Err(MigrateError::StepDrift { step, .. }) => assert_eq!(step, name),
            other => panic!("{other:?}"),
        }
        let st = status(&pool, &newer, &changed).await.unwrap();
        assert_eq!(
            (st.exit_code(), st.drifted_steps.clone()),
            (4, vec![name.clone()])
        );

        // a database that already declares the constraint (created by schema.sql) takes the step without a duplicate
        let fresh_schema = format!("{schema}_f");
        let fresh_sql = newer.replace(&schema, &fresh_schema);
        sqlx::raw_sql(sqlx::AssertSqlSafe(fresh_sql.clone()))
            .execute(&pool)
            .await
            .unwrap();
        let fresh_step = step(
            &format!("9003_{tag}"),
            &body.replace(&schema, &fresh_schema),
        );
        let done = migrate(&pool, &fresh_sql, &fresh_step).await.unwrap();
        assert_eq!(done.steps.len(), 1);
        let constraints: i64 =
            sqlx::query_scalar("SELECT count(*) FROM pg_constraint WHERE conname = $1")
                .bind(format!("t_n_{tag}_check"))
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(constraints, 2, "one per table, none duplicated");

        sqlx::query("DELETE FROM meta.schema_steps WHERE step LIKE $1")
            .bind(format!("900%_{tag}"))
            .execute(&pool)
            .await
            .unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "DROP SCHEMA {schema} CASCADE; DROP SCHEMA {fresh_schema} CASCADE"
        )))
        .execute(&pool)
        .await
        .unwrap();
    }

    /// A step with nothing to do (every column there, an absent table under
    /// `IF EXISTS`, a constraint to add already there, one to drop already
    /// gone) is recorded without waiting for the lock another session holds,
    /// and takes no up-front lock (test 5). A step with a column to add tries
    /// [`EXCLUSIVE_LOCK_ATTEMPTS`] bounded attempts, then fails with nothing
    /// applied or recorded and no lock kept (test 3), and the next run, once
    /// the holder is gone, applies it.
    #[tokio::test]
    async fn an_add_columns_step_takes_no_lock_with_nothing_to_add_and_waits_at_most_the_bound() {
        let Some(db) =
            crate::scratch::OwnedDatabase::new("add-columns", crate::scratch::Schema::Full, 4)
                .await
        else {
            return;
        };
        let pool = db.pool.clone();
        sqlx::raw_sql(
            "CREATE SCHEMA ac; CREATE TABLE ac.t (id int PRIMARY KEY, a text, CONSTRAINT ac_t_id_check CHECK (id > 0)); INSERT INTO ac.t VALUES (1)",
        )
        .execute(&pool)
        .await
        .unwrap();
        let layout = |columns: &str| {
            format!(
                "{}\nCREATE SCHEMA ac;\nCREATE TABLE ac.t (id int PRIMARY KEY{columns});",
                crate::SCHEMA_SQL
            )
        };
        let step = |name: &str, body: &str| format!("-- ════ step {name} ════\n\n{body}\n");
        let recorded = |name: &'static str| {
            let pool = pool.clone();
            async move {
                sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS (SELECT 1 FROM meta.schema_steps WHERE step = $1)",
                )
                .bind(name)
                .fetch_one(&pool)
                .await
                .unwrap()
            }
        };
        // A reader's open transaction: its ACCESS SHARE blocks ACCESS EXCLUSIVE.
        let mut holder = pool.begin().await.unwrap();
        let holder_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid() FROM ac.t LIMIT 1")
            .fetch_one(&mut *holder)
            .await
            .unwrap();

        let present = step(
            "9101_nothing_to_add",
            "ALTER TABLE ac.t ADD COLUMN IF NOT EXISTS a text;\nALTER TABLE IF EXISTS ac.gone ADD COLUMN IF NOT EXISTS x int, ADD COLUMN IF NOT EXISTS y int;\nALTER TABLE ac.t ADD CONSTRAINT ac_t_id_check CHECK (id > 0);\nALTER TABLE ac.t DROP CONSTRAINT IF EXISTS ac_t_gone_check;",
        );
        let done = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            migrate(&pool, &layout(", a text"), &present),
        )
        .await
        .expect("nothing to add waits for no lock")
        .unwrap();
        assert_eq!(done.steps, ["9101_nothing_to_add"]);
        assert!(recorded("9101_nothing_to_add").await);
        assert_eq!(
            (
                done.exclusive_lock_since.is_some(),
                done.exclusive_lock_tables.len(),
                done.exclusive_lock_attempts
            ),
            (false, 0, 0),
            "nothing to do takes no up-front lock"
        );

        let missing = step(
            "9102_one_missing",
            "ALTER TABLE ac.t ADD COLUMN IF NOT EXISTS a text, ADD COLUMN IF NOT EXISTS b text;",
        );
        let dt = {
            let mut conn = pool.acquire().await.unwrap();
            deadlock_timeout_ms(&mut conn).await.unwrap()
        };
        let attempts = std::time::Duration::from_millis(attempt_budget_ms(1, dt))
            * EXCLUSIVE_LOCK_ATTEMPTS
            + EXCLUSIVE_LOCK_PAUSE * (EXCLUSIVE_LOCK_ATTEMPTS - 1);
        let started = std::time::Instant::now();
        let err = migrate(&pool, &layout(", a text, b text"), &missing)
            .await
            .expect_err("the held lock outlasts every attempt");
        let waited = started.elapsed();
        assert!(
            matches!(
                &err,
                MigrateError::ExclusiveLock { tables, attempts: EXCLUSIVE_LOCK_ATTEMPTS } if tables == "ac.t"
            ),
            "{err:?}"
        );
        assert!(
            waited >= attempts.mul_f64(0.95) && waited < std::time::Duration::from_secs(30),
            "waited {waited:?} for attempts of {attempts:?}"
        );
        assert!(!recorded("9102_one_missing").await, "nothing recorded");
        let (has_b, others): (bool, i64) = sqlx::query_as(
            "SELECT EXISTS (SELECT 1 FROM pg_attribute WHERE attrelid = 'ac.t'::regclass AND attname = 'b'),
                    (SELECT count(*) FROM pg_locks WHERE relation = 'ac.t'::regclass
                       AND pid NOT IN ($1, pg_backend_pid()))",
        )
        .bind(holder_pid)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!((has_b, others), (false, 0), "nothing applied, no lock kept");

        holder.commit().await.unwrap();
        let done = migrate(&pool, &layout(", a text, b text"), &missing)
            .await
            .unwrap();
        assert_eq!(done.steps, ["9102_one_missing"]);
        assert!(recorded("9102_one_missing").await);
        db.drop().await;
    }

    /// The bounded statements put back the session's own `lock_timeout` for
    /// the statements after them, not the database's default: a session that
    /// set `0` against a database default of 7 s reads `0` after a `SET
    /// UNLOGGED`, after an `ADD COLUMN` and after a trigger the object pass
    /// creates on a table that was there before the run.
    #[tokio::test]
    async fn a_bounded_step_puts_back_the_sessions_own_lock_timeout() {
        let Some(db) =
            crate::scratch::OwnedDatabase::new("lock-restore", crate::scratch::Schema::Full, 2)
                .await
        else {
            return;
        };
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "ALTER DATABASE \"{}\" SET lock_timeout = '7s'; \
             ALTER TABLE ops.rate_limit_buckets SET LOGGED; \
             CREATE SCHEMA lt; \
             CREATE TABLE lt.t (id int PRIMARY KEY, after_unlogged text, after_trigger text); \
             INSERT INTO lt.t VALUES (1)",
            db.name()
        )))
        .execute(&db.pool)
        .await
        .unwrap();
        let options: sqlx::postgres::PgConnectOptions = db.url.parse().unwrap();
        let session = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .after_connect(|conn, _| {
                Box::pin(async move {
                    sqlx::query("SET lock_timeout = '0'").execute(conn).await?;
                    Ok(())
                })
            })
            .connect_with(options.options(crate::SESSION_OPTIONS.iter().copied()))
            .await
            .unwrap();
        let own: String = sqlx::query_scalar("SELECT current_setting('lock_timeout')")
            .fetch_one(&session)
            .await
            .unwrap();
        assert_eq!(own, "0", "the session's own value differs from the default");
        // The trigger is on a table that was there before the run, so the
        // object pass creates it through `create_trigger_bounded`; the
        // layout's DO block after it runs in the same transaction.
        let layout = format!(
            "{}\nCREATE SCHEMA lt;\n\
             CREATE TABLE lt.t (id int PRIMARY KEY, after_unlogged text, after_trigger text, after_add text);\n\
             CREATE FUNCTION lt.noop() RETURNS trigger AS $$ BEGIN RETURN NULL; END; $$ LANGUAGE plpgsql;\n\
             CREATE TRIGGER lt_noop AFTER INSERT ON lt.t FOR EACH STATEMENT EXECUTE FUNCTION lt.noop();\n\
             DO $$ BEGIN UPDATE lt.t SET after_trigger = current_setting('lock_timeout'); END $$;",
            crate::SCHEMA_SQL
        );
        let migrations = "-- ════ step 9201_bounded ════\n\n\
             ALTER TABLE ops.rate_limit_buckets SET UNLOGGED;\n\
             UPDATE lt.t SET after_unlogged = current_setting('lock_timeout');\n\
             ALTER TABLE lt.t ADD COLUMN IF NOT EXISTS after_add text;\n\
             UPDATE lt.t SET after_add = current_setting('lock_timeout');\n";
        let done = migrate(&session, &layout, migrations).await.unwrap();
        assert_eq!(done.steps, ["9201_bounded"]);
        // Both tables were locked up front, and the statements after
        // the steps still read the session's own value.
        assert_eq!(
            (
                done.exclusive_lock_tables.clone(),
                done.exclusive_lock_attempts
            ),
            (
                vec!["ops.rate_limit_buckets".to_owned(), "lt.t".to_owned()],
                1
            )
        );
        assert!(
            done.trigger_lock_since.is_some(),
            "the trigger went through create_trigger_bounded"
        );
        let read: (String, String, String, String) = sqlx::query_as(
            "SELECT after_unlogged, after_add, after_trigger,
                    (SELECT relpersistence::text FROM pg_class WHERE oid = 'ops.rate_limit_buckets'::regclass)
             FROM lt.t",
        )
        .fetch_one(&session)
        .await
        .unwrap();
        assert_eq!(read, ("0".into(), "0".into(), "0".into(), "u".into()));
        session.close().await;
        db.drop().await;
    }

    /// A database that held world scenes before `worlds.world_scene_identity`:
    /// the real step (0010) moves each world's 'world' rows to its newest
    /// scene's identity and the object pass seeds one identity per scene with
    /// the same derived id; a world without a scene keeps its rows parked.
    #[tokio::test]
    async fn the_world_scene_identity_backfill_moves_each_world_scope_to_its_newest_scene() {
        let Some(pool) = crate::scratch::pool(2).await else {
            return;
        };
        let schema = format!("wsi_{}", uuid::Uuid::new_v4().simple());
        let tag = &schema[4..12];
        let older = format!(
            "CREATE SCHEMA {schema};
CREATE TABLE {schema}.world_scenes (world_name text NOT NULL, entity_id text NOT NULL, parcels text[] NOT NULL, created_at timestamp without time zone NOT NULL, PRIMARY KEY (world_name, entity_id));
CREATE TABLE {schema}.world_storage (realm text NOT NULL, scene_namespace text NOT NULL, key text NOT NULL, PRIMARY KEY (realm, scene_namespace, key));
CREATE TABLE {schema}.player_storage (realm text NOT NULL, scene_namespace text NOT NULL, player_address text NOT NULL, key text NOT NULL, PRIMARY KEY (realm, scene_namespace, player_address, key));
CREATE TABLE {schema}.env_variables (realm text NOT NULL, scene_namespace text NOT NULL, key text NOT NULL, PRIMARY KEY (realm, scene_namespace, key));
INSERT INTO {schema}.world_scenes VALUES ('solo.dcl.eth', 'bafysolo', '{{0,0}}', '2026-01-01'), ('multi.dcl.eth', 'bafyold', '{{0,0}}', '2026-01-01'), ('multi.dcl.eth', 'bafynew', '{{5,5}}', '2026-02-01');
INSERT INTO {schema}.world_storage VALUES ('solo.dcl.eth', 'world', 'k'), ('multi.dcl.eth', 'world', 'k'), ('gone.dcl.eth', 'world', 'k'), ('main', '1,1', 'k');
INSERT INTO {schema}.player_storage VALUES ('solo.dcl.eth', 'world', '0xabc', 'k');
INSERT INTO {schema}.env_variables VALUES ('multi.dcl.eth', 'world', 'secret');"
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(older.clone()))
            .execute(&pool)
            .await
            .unwrap();
        let from = crate::SCHEMA_SQL
            .find("CREATE TABLE worlds.world_scene_identity")
            .unwrap();
        let seed_end = "WHERE cardinality(parcels) > 0;";
        let to = from + crate::SCHEMA_SQL[from..].find(seed_end).unwrap() + seed_end.len();
        let shared = include_str!(concat!(
            env!("DCL_ONE_ROOT"),
            "/schemas/21_world_scene_places.sql"
        ));
        let newer = format!("{older}\n{}\n{shared}", &crate::SCHEMA_SQL[from..to])
            .replace("worlds.", &format!("{schema}."))
            .replace("explore.", &format!("{schema}."));
        let step = parse_steps(crate::MIGRATIONS_SQL)
            .into_iter()
            .find(|s| s.name == "0010_world_scene_storage_identity")
            .expect("the backfill step is embedded");
        let migrations = format!(
            "-- ════ step 9101_{tag} ════\n\n{}\n",
            step.sql.replace("worlds.", &format!("{schema}."))
        );
        let done = migrate(&pool, &newer, &migrations).await.unwrap();
        assert_eq!(done.steps, vec![format!("9101_{tag}")]);

        let scope = |table: &'static str, realm: &'static str| {
            let (pool, schema) = (pool.clone(), schema.clone());
            async move {
                sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(format!(
                    "SELECT scene_namespace FROM {schema}.{table} WHERE realm = $1"
                )))
                .bind(realm)
                .fetch_one(&pool)
                .await
                .unwrap()
            }
        };
        let identity = |world: &'static str, entity: &'static str| {
            let (pool, schema) = (pool.clone(), schema.clone());
            async move {
                let derived: String = sqlx::query_scalar("SELECT md5($1 || '/' || $2)::uuid::text")
                    .bind(world)
                    .bind(entity)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
                let seeded: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                    "SELECT EXISTS (SELECT 1 FROM {schema}.world_scene_place WHERE world_name = $1 AND identity::text = $2 AND active AND entity_id = $3)"
                )))
                .bind(world)
                .bind(&derived)
                .bind(entity)
                .fetch_one(&pool)
                .await
                .unwrap();
                assert!(seeded, "{world}/{entity} seeded");
                derived
            }
        };
        let (solo, multi_new) = (
            identity("solo.dcl.eth", "bafysolo").await,
            identity("multi.dcl.eth", "bafynew").await,
        );
        identity("multi.dcl.eth", "bafyold").await;
        assert_eq!(scope("world_storage", "solo.dcl.eth").await, solo);
        assert_eq!(scope("player_storage", "solo.dcl.eth").await, solo);
        assert_eq!(
            scope("world_storage", "multi.dcl.eth").await,
            multi_new,
            "a multi-scene world's rows go to its newest scene"
        );
        assert_eq!(scope("env_variables", "multi.dcl.eth").await, multi_new);
        assert_eq!(
            scope("world_storage", "gone.dcl.eth").await,
            "world",
            "parked"
        );
        assert_eq!(scope("world_storage", "main").await, "1,1");
        assert!(
            migrate(&pool, &newer, &migrations)
                .await
                .unwrap()
                .is_empty()
        );
        sqlx::query("DELETE FROM meta.schema_steps WHERE step = $1")
            .bind(format!("9101_{tag}"))
            .execute(&pool)
            .await
            .unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
            .execute(&pool)
            .await
            .unwrap();
    }
    /// Upgrading an already-used 0010 database preserves random identities and
    /// every storage namespace, while installing an exact deployment binding.
    #[tokio::test]
    async fn shared_places_copy_legacy_identities_once_and_refuse_ambiguous_bindings() {
        let Some(pool) = crate::scratch::pool(2).await else {
            return;
        };
        let schema = format!("place_upgrade_{}", uuid::Uuid::new_v4().simple());
        let older = format!(
            r#"
CREATE SCHEMA {schema};
CREATE TABLE {schema}.world_scenes (world_name text NOT NULL, entity_id text NOT NULL, parcels text[] NOT NULL, PRIMARY KEY(world_name, entity_id));
CREATE TABLE {schema}.world_scene_identity (world_name text NOT NULL, identity uuid PRIMARY KEY, parcels text[] NOT NULL, active boolean NOT NULL, created_at timestamp NOT NULL DEFAULT now(), updated_at timestamp NOT NULL DEFAULT now());
CREATE TABLE {schema}.world_storage (realm text NOT NULL, scene_namespace text NOT NULL, key text NOT NULL, PRIMARY KEY(realm, scene_namespace, key));
CREATE TABLE {schema}.player_storage (realm text NOT NULL, scene_namespace text NOT NULL, key text NOT NULL, PRIMARY KEY(realm, scene_namespace, key));
CREATE TABLE {schema}.env_variables (realm text NOT NULL, scene_namespace text NOT NULL, key text NOT NULL, PRIMARY KEY(realm, scene_namespace, key));
INSERT INTO {schema}.world_scenes VALUES ('a.dcl.eth', 'same-cid', ARRAY['0,0']), ('b.dcl.eth', 'same-cid', ARRAY['0,0']);
INSERT INTO {schema}.world_scene_identity VALUES
 ('a.dcl.eth', '11111111-1111-4111-8111-111111111111', ARRAY['0,0'], true, now(), now()),
 ('b.dcl.eth', '22222222-2222-4222-8222-222222222222', ARRAY['0,0'], true, now(), now()),
 ('a.dcl.eth', '33333333-3333-4333-8333-333333333333', ARRAY['8,8'], false, now(), now()),
 ('gone.dcl.eth', '44444444-4444-4444-8444-444444444444', ARRAY['9,9'], true, now(), now());
INSERT INTO {schema}.world_storage SELECT world_name, identity::text, 'kept' FROM {schema}.world_scene_identity;
INSERT INTO {schema}.player_storage SELECT * FROM {schema}.world_storage;
INSERT INTO {schema}.env_variables SELECT * FROM {schema}.world_storage;
"#
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(older.clone()))
            .execute(&pool)
            .await
            .unwrap();
        let shared = include_str!(concat!(
            env!("DCL_ONE_ROOT"),
            "/schemas/21_world_scene_places.sql"
        ))
        .replace("worlds.", &format!("{schema}."))
        .replace("explore.", &format!("{schema}."));
        let newer = format!("{older}\n{shared}");
        // A duplicate candidate aborts the whole object pass; it never guesses
        // which live deployment should gain the retained values.
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO {schema}.world_scenes VALUES ('a.dcl.eth','ambiguous',ARRAY['0,0'])"
        )))
        .execute(&pool)
        .await
        .unwrap();
        assert!(migrate(&pool, &newer, "").await.is_err());
        let absent: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NULL")
            .bind(format!("{schema}.world_scene_place"))
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(absent, "a failed seed rolls back its new table");
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM {schema}.world_scenes WHERE entity_id = 'ambiguous'"
        )))
        .execute(&pool)
        .await
        .unwrap();
        migrate(&pool, &newer, "").await.unwrap();
        let rows: Vec<(String, String, Option<String>, bool)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT world_name, identity::text, entity_id, active FROM {schema}.world_scene_place ORDER BY identity")))
            .fetch_all(&pool).await.unwrap();
        assert_eq!(rows.len(), 4);
        assert_eq!(
            (&rows[0].0, rows[0].2.as_deref(), rows[0].3),
            (&"a.dcl.eth".to_string(), Some("same-cid"), true)
        );
        assert_eq!(
            (&rows[1].0, rows[1].2.as_deref(), rows[1].3),
            (&"b.dcl.eth".to_string(), Some("same-cid"), true)
        );
        assert_ne!(
            rows[0].1, rows[1].1,
            "the same CID in different worlds has different places"
        );
        assert!(rows[2..].iter().all(|r| r.2.is_none() && !r.3));
        for table in ["world_storage", "player_storage", "env_variables"] {
            let matching: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT count(*) FROM {schema}.{table} s JOIN {schema}.world_scene_place p ON p.world_name = s.realm AND p.identity::text = s.scene_namespace")))
                .fetch_one(&pool).await.unwrap();
            assert_eq!(matching, 4, "every retained {table} namespace survives");
        }
        let duplicate = sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO {schema}.world_scene_place (world_name, identity, entity_id, parcels) VALUES ('a.dcl.eth',$1,'same-cid',ARRAY['7,7'])")))
            .bind(uuid::Uuid::new_v4()).execute(&pool).await.unwrap_err();
        assert_eq!(
            duplicate.as_database_error().unwrap().code().as_deref(),
            Some("23505")
        );
        // Runtime state is authoritative after the one-time copy: no replay
        // from a frozen legacy row can resurrect a retired identity.
        sqlx::query(sqlx::AssertSqlSafe(format!("UPDATE {schema}.world_scene_place SET active=false, entity_id=NULL WHERE world_name='a.dcl.eth'"))).execute(&pool).await.unwrap();
        assert!(migrate(&pool, &newer, "").await.unwrap().is_empty());
        let active: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {schema}.world_scene_place WHERE world_name='a.dcl.eth' AND active"))).fetch_one(&pool).await.unwrap();
        assert_eq!(active, 0);
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
            .execute(&pool)
            .await
            .unwrap();
    }

    /// A database with this binary's schema plus a table `cx.t` holding rows,
    /// and the layout that declares that table and `index`.
    async fn concurrent_fixture(
        tag: &str,
        index: &str,
    ) -> Option<(crate::scratch::OwnedDatabase, String)> {
        let db = crate::scratch::OwnedDatabase::new(tag, crate::scratch::Schema::Full, 4).await?;
        sqlx::raw_sql(
            "CREATE SCHEMA cx; CREATE TABLE cx.t (id int PRIMARY KEY, v int NOT NULL); \
             INSERT INTO cx.t SELECT i, i FROM generate_series(1, 1000) i",
        )
        .execute(&db.pool)
        .await
        .unwrap();
        let layout = format!(
            "{}\nCREATE SCHEMA cx;\nCREATE TABLE cx.t (id int PRIMARY KEY, v int NOT NULL);\n{index};",
            crate::SCHEMA_SQL
        );
        Some((db, layout))
    }

    async fn valid_index(pool: &PgPool, name: &str) -> Option<bool> {
        sqlx::query_scalar("SELECT indisvalid FROM pg_index WHERE indexrelid = to_regclass($1)")
            .bind(name)
            .fetch_optional(pool)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn shop_alert_indexes_bootstrap_and_upgrade_populated_sources_once() {
        let Some(db) =
            crate::scratch::OwnedDatabase::new("activity-upgrade", crate::scratch::Schema::Full, 4)
                .await
        else {
            return;
        };
        let pool = &db.pool;
        let names = [
            "credits.alerts_activity_created_idx",
            "credits.alerts_activity_sent_idx",
            "credits.shop_activity_reversal_source_idx",
            "shop.broker_activity_released_idx",
            "shop.broker_activity_buy_idx",
        ];
        for name in names {
            assert_eq!(valid_index(pool, name).await, Some(true));
        }
        sqlx::raw_sql("INSERT INTO credits.alerts(kind,dedupe_key,payload) VALUES ('pack_credited','test','{}');
            INSERT INTO credits.stripe_events(event_id,type,payload,processed_at) VALUES ('test','charge.refunded','{}',now());
            INSERT INTO shop.broker_purchases(collection,escrow_address,price_wei,chain_id,mode) VALUES ('test','test',1,137,'primary');")
            .execute(pool).await.unwrap();
        sqlx::query("DROP INDEX credits.alerts_activity_sent_idx,credits.alerts_activity_created_idx,credits.shop_activity_reversal_source_idx,
          shop.broker_activity_released_idx,shop.broker_activity_buy_idx").execute(pool).await.unwrap();
        let migrate = || {
            migrate_in_one(
                pool,
                crate::SCHEMA_SQL,
                crate::MIGRATIONS_SQL,
                None,
                CONCURRENT_INDEXES,
            )
        };
        let done = migrate().await.unwrap();
        assert_eq!(done.built_concurrently.len(), names.len());
        for name in names {
            assert!(
                done.built_concurrently
                    .contains(&Object::Index(name.into()))
            );
            assert_eq!(valid_index(pool, name).await, Some(true));
        }
        let again = migrate().await.unwrap();
        assert!(again.is_empty(), "{again:?}");
        db.drop().await;
    }

    /// A listed index of a table that holds rows is built concurrently after
    /// the transaction: while the build waits for a writer's open
    /// transaction, another writer's insert takes no wait (no SHARE lock is
    /// held), and once the first commits the index ends valid.
    #[tokio::test]
    async fn a_listed_index_is_built_concurrently_beside_the_writers() {
        let Some((db, layout)) =
            concurrent_fixture("cx-build", "CREATE INDEX t_v_idx ON cx.t (v)").await
        else {
            return;
        };
        let pool = db.pool.clone();
        let mut writer = pool.begin().await.unwrap();
        sqlx::query("INSERT INTO cx.t VALUES (1001, 1001)")
            .execute(&mut *writer)
            .await
            .unwrap();
        let migrating = tokio::spawn({
            let (pool, layout) = (pool.clone(), layout.clone());
            async move {
                migrate_in_one(&pool, &layout, crate::MIGRATIONS_SQL, None, &["cx.t_v_idx"]).await
            }
        });
        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            loop {
                let waiting: bool = sqlx::query_scalar(
                    "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE query LIKE 'CREATE INDEX CONCURRENTLY t_v_idx%')",
                )
                .fetch_one(&pool)
                .await
                .unwrap();
                if waiting {
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the concurrent build starts after the transaction");
        let mut other = pool.acquire().await.unwrap();
        sqlx::raw_sql("SET lock_timeout = '1s'; INSERT INTO cx.t VALUES (1002, 1002)")
            .execute(&mut *other)
            .await
            .expect("a writer takes no wait while the index builds");
        drop(other);
        writer.commit().await.unwrap();
        let done = migrating.await.unwrap().unwrap();
        assert_eq!(
            done.built_concurrently,
            [Object::Index("cx.t_v_idx".into())]
        );
        assert!(!done.created.contains(&Object::Index("cx.t_v_idx".into())));
        assert_eq!(valid_index(&pool, "cx.t_v_idx").await, Some(true));
        let again = migrate_in_one(&pool, &layout, crate::MIGRATIONS_SQL, None, &["cx.t_v_idx"])
            .await
            .unwrap();
        assert!(again.is_empty(), "{again:?}");
        db.drop().await;
    }

    /// An invalid leftover (a failed concurrent build by hand) is a gap. A
    /// migration that lists it drops and rebuilds it concurrently; one that
    /// does not leaves it as it is, never taking its table's ACCESS EXCLUSIVE
    /// lock in the transaction, and creates it once it is dropped.
    #[tokio::test]
    async fn an_invalid_index_is_a_gap_rebuilt_when_listed_and_left_otherwise() {
        let index = "CREATE INDEX t_r_idx ON cx.t ((100 / v))";
        let Some((db, layout)) = concurrent_fixture("cx-invalid", index).await else {
            return;
        };
        let pool = db.pool.clone();
        let object = Object::Index("cx.t_r_idx".into());
        for listed in [true, false] {
            assert!(
                sqlx::raw_sql("CREATE INDEX CONCURRENTLY t_r_idx ON cx.t ((100 / (v - v)))")
                    .execute(&pool)
                    .await
                    .is_err(),
                "every row divides by zero"
            );
            assert_eq!(valid_index(&pool, "cx.t_r_idx").await, Some(false));
            assert!(
                gaps(&pool, &layout)
                    .await
                    .unwrap()
                    .indexes()
                    .contains(&"index cx.t_r_idx".to_string()),
                "an invalid index is missing"
            );
            let concurrent: &[&str] = if listed { &["cx.t_r_idx"] } else { &[] };
            let done = migrate_in_one(&pool, &layout, crate::MIGRATIONS_SQL, None, concurrent)
                .await
                .unwrap();
            assert!(!done.created.contains(&object));
            if listed {
                assert_eq!(done.built_concurrently, std::slice::from_ref(&object));
                assert!(done.invalid_kept.is_empty());
            } else {
                assert!(done.built_concurrently.is_empty());
                assert_eq!(done.invalid_kept, std::slice::from_ref(&object));
                assert_eq!(valid_index(&pool, "cx.t_r_idx").await, Some(false));
                sqlx::raw_sql("DROP INDEX CONCURRENTLY cx.t_r_idx")
                    .execute(&pool)
                    .await
                    .unwrap();
                let done = migrate_in_one(&pool, &layout, crate::MIGRATIONS_SQL, None, concurrent)
                    .await
                    .unwrap();
                assert!(done.created.contains(&object), "{done:?}");
            }
            assert_eq!(valid_index(&pool, "cx.t_r_idx").await, Some(true));
            sqlx::raw_sql("DROP INDEX cx.t_r_idx")
                .execute(&pool)
                .await
                .unwrap();
        }
        db.drop().await;
    }

    /// A concurrent build another session still runs (a prebuild by hand,
    /// here waiting for a writer) is never dropped. Unlisted, the migration
    /// leaves the invalid index as it is and returns without waiting on the
    /// build; listed, it waits for that build after its commit and keeps the
    /// index the build leaves valid.
    #[tokio::test]
    async fn a_build_another_session_runs_is_left_alone_or_waited_for() {
        let Some((db, layout)) =
            concurrent_fixture("cx-running", "CREATE INDEX t_v_idx ON cx.t (v)").await
        else {
            return;
        };
        let pool = db.pool.clone();
        let mut writer = pool.begin().await.unwrap();
        sqlx::query("INSERT INTO cx.t VALUES (2000, 2000)")
            .execute(&mut *writer)
            .await
            .unwrap();
        let mut by_hand = pool.acquire().await.unwrap().detach();
        let building = tokio::spawn(async move {
            sqlx::raw_sql("CREATE INDEX CONCURRENTLY t_v_idx ON cx.t (v)")
                .execute(&mut by_hand)
                .await
                .map(|_| ())
        });
        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            loop {
                let running: bool = sqlx::query_scalar(
                    "SELECT EXISTS (SELECT 1 FROM pg_stat_progress_create_index WHERE index_relid = to_regclass('cx.t_v_idx'))",
                )
                .fetch_one(&pool)
                .await
                .unwrap();
                if running {
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the build by hand waits for the writer");
        let object = Object::Index("cx.t_v_idx".into());
        let unlisted = tokio::time::timeout(
            std::time::Duration::from_secs(30),
            migrate_in_one(&pool, &layout, crate::MIGRATIONS_SQL, None, &[]),
        )
        .await
        .expect("an unlisted migration never waits on the running build")
        .unwrap();
        assert_eq!(unlisted.invalid_kept, std::slice::from_ref(&object));
        assert!(!building.is_finished(), "the build by hand still runs");
        let listed = tokio::spawn({
            let (pool, layout) = (pool.clone(), layout.clone());
            async move {
                migrate_in_one(&pool, &layout, crate::MIGRATIONS_SQL, None, &["cx.t_v_idx"]).await
            }
        });
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        assert!(
            !listed.is_finished(),
            "a listed migration waits for the running build"
        );
        writer.commit().await.unwrap();
        building.await.unwrap().unwrap();
        let done = listed.await.unwrap().unwrap();
        assert!(
            done.built_concurrently.is_empty(),
            "the build by hand is kept: {done:?}"
        );
        assert_eq!(valid_index(&pool, "cx.t_v_idx").await, Some(true));
        db.drop().await;
    }

    /// A listed build that fails (a row its expression divides by zero on) is
    /// dropped, and the migration's error says the rest is committed; the
    /// next run builds it.
    #[tokio::test]
    async fn a_failed_listed_build_is_dropped_and_reported_after_commit() {
        let Some((db, layout)) =
            concurrent_fixture("cx-fail", "CREATE INDEX t_r_idx ON cx.t ((100 / v))").await
        else {
            return;
        };
        let layout = format!("{layout}\nCREATE TABLE cx.other (id int);");
        let pool = db.pool.clone();
        sqlx::raw_sql("INSERT INTO cx.t VALUES (5000, 0)")
            .execute(&pool)
            .await
            .unwrap();
        let failed =
            migrate_in_one(&pool, &layout, crate::MIGRATIONS_SQL, None, &["cx.t_r_idx"]).await;
        let Err(MigrateError::AfterCommit(inner)) = &failed else {
            panic!("an error after the commit: {failed:?}");
        };
        assert!(inner.to_string().contains("division by zero"), "{inner}");
        assert!(failed.unwrap_err().to_string().contains("are committed"));
        assert_eq!(
            valid_index(&pool, "cx.t_r_idx").await,
            None,
            "the failed build's index is dropped"
        );
        let other: bool = sqlx::query_scalar("SELECT to_regclass('cx.other') IS NOT NULL")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(other, "the transaction's objects are committed");
        sqlx::raw_sql("DELETE FROM cx.t WHERE id = 5000")
            .execute(&pool)
            .await
            .unwrap();
        let done = migrate_in_one(&pool, &layout, crate::MIGRATIONS_SQL, None, &["cx.t_r_idx"])
            .await
            .unwrap();
        assert_eq!(
            done.built_concurrently,
            [Object::Index("cx.t_r_idx".into())]
        );
        assert_eq!(valid_index(&pool, "cx.t_r_idx").await, Some(true));
        db.drop().await;
    }

    /// A unique index is refused from the list before anything is applied.
    #[tokio::test]
    async fn a_unique_index_is_refused_from_the_list() {
        let Some((db, layout)) =
            concurrent_fixture("cx-unique", "CREATE UNIQUE INDEX t_v_key ON cx.t (v)").await
        else {
            return;
        };
        let pool = db.pool.clone();
        let refused =
            migrate_in_one(&pool, &layout, crate::MIGRATIONS_SQL, None, &["cx.t_v_key"]).await;
        assert!(
            matches!(&refused, Err(MigrateError::NotConcurrent(name, _)) if name == "cx.t_v_key"),
            "{refused:?}"
        );
        assert_eq!(valid_index(&pool, "cx.t_v_key").await, None);
        db.drop().await;
    }

    /// The layout's definition, read off the probe, equals the built index's
    /// for any spelling: lowercase, line breaks and tabs, expressions,
    /// INCLUDE, another method, NULLS NOT DISTINCT.
    #[tokio::test]
    async fn the_layout_definition_reads_any_spelling() {
        let Some((db, _)) =
            concurrent_fixture("cx-spell", "CREATE INDEX t_v_idx ON cx.t (v)").await
        else {
            return;
        };
        let mut conn = db.pool.acquire().await.unwrap();
        for (name, sql) in [
            ("cx.t_a", "create index t_a on cx.t (v)"),
            (
                "cx.t_b",
                "CREATE INDEX t_b\n    ON cx.t\t(v DESC NULLS LAST)",
            ),
            ("cx.t_c", "CREATE INDEX t_c ON cx.t ((v * 2)) WHERE v > 3"),
            ("cx.t_d", "CREATE INDEX t_d ON cx.t (v) INCLUDE (id)"),
            ("cx.t_e", "CREATE INDEX t_e ON cx.t USING hash (v)"),
            (
                "cx.t_f",
                "CREATE UNIQUE INDEX t_f ON cx.t (v) NULLS NOT DISTINCT",
            ),
        ] {
            let wanted = layout_definition(&mut conn, sql, "cx.t").await.unwrap();
            assert!(wanted.is_some(), "{sql}");
            sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
                .execute(&mut *conn)
                .await
                .unwrap();
            assert_eq!(
                index_definition(&mut conn, name).await.unwrap(),
                wanted,
                "{sql}"
            );
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP INDEX {name}")))
                .execute(&mut *conn)
                .await
                .unwrap();
        }
        drop(conn);
        db.drop().await;
    }

    /// A listed index of a table the run creates is built in the
    /// transaction (the table is empty); one already valid is kept.
    #[tokio::test]
    async fn a_listed_index_of_a_new_table_is_built_in_the_transaction_and_a_valid_one_is_kept() {
        let Some(db) =
            crate::scratch::OwnedDatabase::new("cx-new", crate::scratch::Schema::Full, 4).await
        else {
            return;
        };
        let pool = db.pool.clone();
        let layout = format!(
            "{}\nCREATE SCHEMA cx;\nCREATE TABLE cx.n (id int PRIMARY KEY, v int);\nCREATE INDEX n_v_idx ON cx.n (v);",
            crate::SCHEMA_SQL
        );
        let done = migrate_in_one(&pool, &layout, crate::MIGRATIONS_SQL, None, &["cx.n_v_idx"])
            .await
            .unwrap();
        assert!(done.created.contains(&Object::Index("cx.n_v_idx".into())));
        assert!(done.built_concurrently.is_empty());
        sqlx::raw_sql("DROP INDEX cx.n_v_idx; CREATE INDEX n_v_idx ON cx.n (v)")
            .execute(&pool)
            .await
            .unwrap();
        let again = migrate_in_one(&pool, &layout, crate::MIGRATIONS_SQL, None, &["cx.n_v_idx"])
            .await
            .unwrap();
        assert!(
            again.is_empty(),
            "a valid index of that name is kept: {again:?}"
        );
        db.drop().await;
    }

    /// Every listed index is a `CREATE INDEX` of the layout that can be built
    /// concurrently, and no follow-up of the layout targets one (a deferred
    /// build never runs follow-ups).
    #[test]
    fn concurrent_indexes_are_indexes_of_the_layout() {
        let planned = plan(crate::SCHEMA_SQL).unwrap();
        for name in CONCURRENT_INDEXES {
            let created = planned
                .iter()
                .find(|p| matches!(&p.step, Step::Create { object: Object::Index(i), .. } if i == name))
                .unwrap_or_else(|| panic!("{name} is a CREATE INDEX of schema.sql"));
            concurrent_build(&created.sql).unwrap_or_else(|why| panic!("{name}: {why}"));
            assert!(
                !planned
                    .iter()
                    .any(|p| matches!(&p.step, Step::FollowUp(Object::Index(i)) if i == name)),
                "{name} has no follow-up"
            );
        }
        assert!(concurrent_build("CREATE UNIQUE INDEX a ON s.t (c)").is_err());
        assert!(concurrent_build("CREATE INDEX a ON ONLY s.t (c)").is_err());
        assert_eq!(
            concurrent_build("create index a\n\ton s.t (c)"),
            Ok((
                "s.t".into(),
                "create index CONCURRENTLY a\n\ton s.t (c)".into()
            ))
        );
        assert_eq!(
            concurrently("CREATE INDEX a_idx ON s.t (c) WHERE c > 0").as_deref(),
            Some("CREATE INDEX CONCURRENTLY a_idx ON s.t (c) WHERE c > 0")
        );
        assert_eq!(
            concurrently("create unique index a_key on s.t (c)").as_deref(),
            Some("create unique index CONCURRENTLY a_key on s.t (c)")
        );
        assert_eq!(concurrently("CREATE TABLE s.t (c int)"), None);
        assert_eq!(
            index_table("CREATE INDEX a ON ONLY s.t (c)").as_deref(),
            Some("s.t")
        );
        assert_eq!(
            index_table("CREATE INDEX a ON s.t USING gin (c)").as_deref(),
            Some("s.t")
        );
    }

    /// A valid index of the listed name but another definition (here a
    /// narrower predicate, as a prebuild by hand could give it) is dropped
    /// and built to the layout's definition.
    #[tokio::test]
    async fn a_listed_index_of_another_definition_is_rebuilt() {
        let Some((db, layout)) =
            concurrent_fixture("cx-def", "CREATE INDEX t_v_idx ON cx.t (v) WHERE v >= 0").await
        else {
            return;
        };
        let pool = db.pool.clone();
        sqlx::raw_sql("CREATE INDEX t_v_idx ON cx.t (v) WHERE v > 10")
            .execute(&pool)
            .await
            .unwrap();
        let done = migrate_in_one(&pool, &layout, crate::MIGRATIONS_SQL, None, &["cx.t_v_idx"])
            .await
            .unwrap();
        assert_eq!(
            done.built_concurrently,
            [Object::Index("cx.t_v_idx".into())]
        );
        let def: String = sqlx::query_scalar("SELECT pg_get_indexdef('cx.t_v_idx'::regclass)")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(def.ends_with("WHERE (v >= 0)"), "{def}");
        db.drop().await;
    }

    /// A migration whose concurrent build finds another holding the build
    /// lock waits for it, then keeps the index that build left valid, or
    /// drops and rebuilds the one it left invalid; through the release entry
    /// point too (a database already at this version takes the plain path).
    #[tokio::test]
    async fn a_second_migration_waits_for_the_running_build() {
        let Some((db, layout)) =
            concurrent_fixture("cx-wait", "CREATE INDEX t_r_idx ON cx.t ((100 / v))").await
        else {
            return;
        };
        let pool = db.pool.clone();
        for left_valid in [true, false] {
            let mut first = pool.acquire().await.unwrap().detach();
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
                "SELECT pg_advisory_lock({CONCURRENT_BUILD_LOCK})"
            )))
            .execute(&mut first)
            .await
            .unwrap();
            let second = tokio::spawn({
                let (pool, layout) = (pool.clone(), layout.clone());
                async move {
                    migrate_in_one(
                        &pool,
                        &layout,
                        crate::MIGRATIONS_SQL,
                        Some(crate::RELEASE_SQL),
                        &["cx.t_r_idx"],
                    )
                    .await
                }
            });
            tokio::time::timeout(std::time::Duration::from_secs(30), async {
                loop {
                    let waiting: bool = sqlx::query_scalar(
                        "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE query LIKE 'SELECT pg_try_advisory_lock(%')",
                    )
                    .fetch_one(&pool)
                    .await
                    .unwrap();
                    if waiting {
                        return;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("the second migration waits for the build lock");
            if left_valid {
                sqlx::raw_sql("CREATE INDEX t_r_idx ON cx.t ((100 / v))")
                    .execute(&mut first)
                    .await
                    .unwrap();
            } else {
                assert!(
                    sqlx::raw_sql("CREATE INDEX CONCURRENTLY t_r_idx ON cx.t ((100 / (v - v)))")
                        .execute(&mut first)
                        .await
                        .is_err()
                );
            }
            assert!(!second.is_finished(), "the second migration still waits");
            drop(first);
            let done = second.await.unwrap().unwrap();
            assert_eq!(
                done.built_concurrently.is_empty(),
                left_valid,
                "a valid index is kept, an invalid one rebuilt: {done:?}"
            );
            assert_eq!(valid_index(&pool, "cx.t_r_idx").await, Some(true));
            sqlx::raw_sql("DROP INDEX cx.t_r_idx")
                .execute(&pool)
                .await
                .unwrap();
        }
        db.drop().await;
    }

    /// A trigger on a table that was there before the run waits for the
    /// table's lock one bounded attempt at a time. A run whose every attempt
    /// times out behind an open write fails and applies nothing: the new
    /// table of the same layout is not there either. A run that starts behind
    /// an open write holds a writer that comes after it for one attempt at
    /// most, and creates the trigger and the table once the write commits.
    #[tokio::test]
    async fn a_trigger_on_a_table_in_use_waits_a_bounded_time_per_attempt() {
        let objects = "CREATE TABLE cx.u (id int PRIMARY KEY);\n\
            CREATE FUNCTION cx.queue() RETURNS trigger AS $$ BEGIN RETURN NULL; END; $$ LANGUAGE plpgsql;\n\
            CREATE TRIGGER t_queue AFTER INSERT ON cx.t FOR EACH STATEMENT EXECUTE FUNCTION cx.queue()";
        let Some((db, layout)) = concurrent_fixture("cx-trigger", objects).await else {
            return;
        };
        let pool = db.pool.clone();
        let applied = || async {
            sqlx::query_as::<_, (bool, bool)>(
                "SELECT EXISTS (SELECT 1 FROM pg_trigger WHERE tgname = 't_queue'), \
                        to_regclass('cx.u') IS NOT NULL",
            )
            .fetch_one(&pool)
            .await
            .unwrap()
        };

        // The writer stays open until the test ends it: the pool's 30 s
        // idle_in_transaction_session_timeout would otherwise end it (and
        // release its lock) whenever a loaded host makes the run slower.
        let mut writer = pool.begin().await.unwrap();
        sqlx::raw_sql(
            "SET LOCAL idle_in_transaction_session_timeout = 0; \
             INSERT INTO cx.t VALUES (1001, 1001)",
        )
        .execute(&mut *writer)
        .await
        .unwrap();
        // An unbounded wait never returns while the writer is open.
        let failed = tokio::time::timeout(
            std::time::Duration::from_secs(120),
            migrate_in_one(&pool, &layout, crate::MIGRATIONS_SQL, None, &[]),
        )
        .await
        .expect("the run gives up after its attempts")
        .unwrap_err();
        assert!(
            matches!(
                failed,
                MigrateError::TriggerLock {
                    attempts: TRIGGER_LOCK_ATTEMPTS,
                    ..
                }
            ),
            "{failed}"
        );
        assert_eq!(applied().await, (false, false), "nothing was applied");

        let migrating = tokio::spawn({
            let (pool, layout) = (pool.clone(), layout.clone());
            async move { migrate_in_one(&pool, &layout, crate::MIGRATIONS_SQL, None, &[]).await }
        });
        tokio::time::timeout(std::time::Duration::from_secs(120), async {
            loop {
                let waiting: bool = sqlx::query_scalar(
                    "SELECT EXISTS (SELECT 1 FROM pg_stat_activity \
                     WHERE wait_event_type = 'Lock' AND query LIKE 'CREATE TRIGGER t_queue%')",
                )
                .fetch_one(&pool)
                .await
                .unwrap();
                if waiting {
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the run waits for the table's lock");
        let mut other = pool.acquire().await.unwrap();
        let held = std::time::Instant::now();
        sqlx::raw_sql("SET lock_timeout = '5s'; INSERT INTO cx.t VALUES (1002, 1002)")
            .execute(&mut *other)
            .await
            .expect("a writer behind the run gets its lock");
        assert!(
            held.elapsed() < std::time::Duration::from_secs(1),
            "a writer was held {:?}, more than one attempt",
            held.elapsed()
        );
        drop(other);
        writer.commit().await.unwrap();
        let done = migrating.await.unwrap().unwrap();
        assert!(
            done.created
                .iter()
                .any(|o| matches!(o, Object::Trigger { name, .. } if name == "t_queue")),
            "{done:?}"
        );
        assert!(done.trigger_lock_since.is_some());
        assert_eq!(applied().await, (true, true));
        db.drop().await;
    }

    /// Serve starts with a layout index invalid, as with one missing: an
    /// index is never a fatal gap.
    #[tokio::test]
    async fn serve_starts_with_an_invalid_index() {
        let Some(db) =
            crate::scratch::OwnedDatabase::new("cx-serve", crate::scratch::Schema::Full, 2).await
        else {
            return;
        };
        let pool = db.pool.clone();
        sqlx::raw_sql(
            "INSERT INTO explore.event (id, name, raw) VALUES ('x', 'x', '{}'); \
             DROP INDEX explore.event_coords_idx",
        )
        .execute(&pool)
        .await
        .unwrap();
        assert!(
            sqlx::raw_sql(
                "CREATE INDEX CONCURRENTLY event_coords_idx ON explore.event ((1 / (length(id) - length(id))))"
            )
                .execute(&pool)
                .await
                .is_err()
        );
        assert_eq!(
            valid_index(&pool, "explore.event_coords_idx").await,
            Some(false)
        );
        let gaps = gaps(&pool, crate::SCHEMA_SQL).await.unwrap();
        assert_eq!(gaps.indexes(), ["index explore.event_coords_idx"]);
        assert!(gaps.fatal().is_empty());
        crate::bootstrap(&pool).await.expect("serve starts");
        db.drop().await;
    }

    /// The two reports a waiting migration logs read their views: the build
    /// lock's holder, and a build's progress (none for a backend not building).
    #[tokio::test]
    async fn the_build_reports_read_their_views() {
        let Some(pool) = crate::scratch::pool(2).await else {
            return;
        };
        let mut holder = pool.acquire().await.unwrap().detach();
        let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut holder)
            .await
            .unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "SELECT pg_advisory_lock({CONCURRENT_BUILD_LOCK})"
        )))
        .execute(&mut holder)
        .await
        .unwrap();
        let found: Option<(i32, String, String)> =
            sqlx::query_as(sqlx::AssertSqlSafe(lock_holder_sql()))
                .fetch_optional(&pool)
                .await
                .unwrap();
        assert_eq!(found.map(|(p, _, _)| p), Some(pid));
        drop(holder);
        let none: Option<BuildProgress> = sqlx::query_as(BUILD_PROGRESS_SQL)
            .bind(pid)
            .fetch_optional(&pool)
            .await
            .unwrap();
        assert!(none.is_none());
    }
}

#[cfg(test)]
#[path = "schema_migrate_lock_tests.rs"]
mod lock_tests;
