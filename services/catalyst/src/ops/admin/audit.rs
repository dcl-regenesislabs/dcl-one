//! The `ops.admin_audit` read side (`GET /admin/api/audit`). The ONE writer
//! ([`record`], [`record_after`]) lives in `shared::audit` so every domain
//! can record without depending on ops.

use serde_json::Value;
use sqlx::{FromRow, PgPool, Row as _};

pub use crate::shared::audit::{Entry, record, record_after};

/// `GET /admin/api/audit`: newest first, each filter one of the table's
/// indexes (`admin_audit_at_idx`, `_domain_action_idx`, `_actor_idx`, the
/// partial `_target_idx`); `before` is the id of the oldest row already
/// seen. A missing cursor row returns HTTP 400.
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct Filter {
    pub domain: Option<String>,
    pub action: Option<String>,
    pub actor: Option<String>,
    pub target: Option<String>,
    pub before: Option<i64>,
    pub limit: Option<i64>,
}

pub const MAX_PAGE: i64 = 500;
pub const DEFAULT_PAGE: i64 = 100;

#[derive(Debug, Clone, serde::Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub id: i64,
    pub at: chrono::NaiveDateTime,
    pub actor: String,
    pub domain: String,
    pub action: String,
    pub target: Option<String>,
    pub detail: Value,
    pub result: String,
}

/// Returns a page for a valid or omitted cursor, and `None` when its row is missing.
pub async fn list(pool: &PgPool, filter: &Filter) -> sqlx::Result<Option<(Vec<Row>, Option<i64>)>> {
    let limit = filter.limit.unwrap_or(DEFAULT_PAGE).clamp(1, MAX_PAGE);
    let blank = |v: &Option<String>| {
        v.as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    // The anchor supplies one row even when the page is empty. Its timestamp
    // distinguishes an exhausted page from a deleted cursor in the same snapshot.
    let records = sqlx::query(
        "WITH anchor AS MATERIALIZED (
             SELECT (SELECT at FROM ops.admin_audit WHERE id = $5) AS cursor_at
         )
         SELECT ($5::bigint IS NOT NULL AND anchor.cursor_at IS NULL) AS missing_cursor, page.*
         FROM anchor LEFT JOIN LATERAL (
             SELECT id, at, actor, domain, action, target, detail, result
             FROM ops.admin_audit
             WHERE ($5::bigint IS NULL OR anchor.cursor_at IS NOT NULL)
               AND ($1::text IS NULL OR domain = $1)
               AND ($2::text IS NULL OR action = $2)
               AND ($3::text IS NULL OR actor = $3)
               AND ($4::text IS NULL OR target = $4)
               AND ($5::bigint IS NULL OR (at, id) < (anchor.cursor_at, $5))
             ORDER BY at DESC, id DESC
             LIMIT $6
         ) page ON true
         ORDER BY page.at DESC, page.id DESC",
    )
    .bind(blank(&filter.domain))
    .bind(blank(&filter.action))
    .bind(blank(&filter.actor))
    .bind(blank(&filter.target))
    .bind(filter.before)
    .bind(limit + 1)
    .fetch_all(pool)
    .await?;
    let mut rows = Vec::with_capacity(records.len());
    for record in &records {
        if record.try_get::<Option<i64>, _>("id")?.is_some() {
            rows.push(Row::from_row(record)?);
        } else if record.try_get::<bool, _>("missing_cursor")? {
            return Ok(None);
        }
    }
    let next_before = if crate::shared::casts::len_i64(rows.len()) > limit {
        rows.pop();
        rows.last().map(|row| row.id)
    } else {
        None
    };
    Ok(Some((rows, next_before)))
}
