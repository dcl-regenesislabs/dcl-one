//! The upstream communities mirror: pages through an upstream social API's
//! public listing (`GET /v1/communities?limit=100&offset=N`, the public,
//! active communities an anonymous viewer sees) into `social.communities`,
//! keyed by the upstream id, the way the explore mirrors copy places and
//! events (`crate::explore::events::mirror`): a durable cursor per source
//! (`social.community_mirror_state`) so a killed pass resumes at its page
//! with the same start, and a sweep gated on a complete pass behind a volume
//! fuse. A failed page is skipped and the cursor moves past it, and the
//! cursor does not record that skip, so a resumed pass never counts as
//! complete: it neither advances `last_complete_pass_at` nor sweeps, and the
//! next fresh pass restores the marker. On a database the mirror never
//! completed a pass into, the communities copy answers that it has none
//! until one completes (`copies.rs`), so an interrupted first pass keeps the
//! copy unavailable for one more interval.
//!
//! A mirrored community (`communities.origin = 'upstream'`) is not local
//! authority. The pass writes no owner or moderator row for it, so no wallet
//! manages it here (the upstream owner included: its `owner_address` is
//! display data, and every authority check reads `community_members`). A
//! join or leave is a local member row keyed by the upstream id, which the
//! member count adds to the upstream's; [`refuse_mirrored_writes`] answers
//! 409 naming the upstream to every other community-scoped write; and the
//! pass never overwrites a local community (a colliding id). The local
//! operator axes (`suspended`, `editors_choice`, `ranking_score`) are never
//! written by the pass, so a local suspension holds.
//!
//! What the pass copies: name, description, owner, privacy and active; the
//! upstream `membersCount` and the source land in the provenance row
//! (`social.community_mirror`); the thumbnail is the upstream CDN's
//! `/social/communities/{id}/raw-thumbnail.png` once a HEAD finds it. A
//! community the upstream stopped listing (deleted, made private) is
//! deactivated (`active = false`, reversible: a later listing reactivates
//! it) after it was missed for the grace window, never deleted. Its local
//! members stay, inert while it is inactive (every member read requires an
//! active community), and come back with it; the rows go only with the
//! community itself (`ON DELETE CASCADE`).

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use axum::extract::{Request, State};
use axum::http::{Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use chrono::{NaiveDateTime, Utc};
use serde_json::Value;
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::SharedState;
use super::http::err_json;
use crate::Address;
use crate::explore::MirrorSource;
use crate::http::{Outbound, read_body_capped};
use crate::jobs::{Fence, FenceError, Jobs, PeriodicCfg, check_fence};

/// Upstream clamps `limit` to 100.
pub const PAGE: i64 = 100;
const MAX_CONSECUTIVE_PAGE_FAILURES: u32 = 3;
/// The live listing is ~150 communities; this ceiling means a misbehaving
/// upstream, not growth.
const MAX_OFFSET: i64 = 50_000;
const MAX_PAGE_BYTES: usize = 8 * 1024 * 1024;
/// Thumbnails probed per pass (only rows without a found one).
const THUMBNAIL_PROBES: i64 = 500;
/// The sweep refuses when its candidates exceed max(this, 20% of the active
/// mirrored rows): a truncated but well-formed listing must not deactivate
/// the catalogue.
const SWEEP_FUSE_MIN_CANDIDATES: i64 = 10;

/// Where a pass reads from.
#[derive(Debug, Clone)]
pub struct MirrorConfig {
    pub source: MirrorSource,
    /// The base the upstream serves thumbnails under
    /// (`{base}/social/communities/{id}/raw-thumbnail.png`).
    pub thumbnail_base: MirrorSource,
    pub interval: Duration,
}

/// One upstream community as the pass stores it.
#[derive(Debug, Clone, PartialEq)]
pub struct UpstreamCommunity {
    pub id: Uuid,
    pub name: String,
    pub description: String,
    pub owner_address: String,
    pub private: bool,
    pub active: bool,
    pub members_count: i64,
}

#[derive(Debug, Default, serde::Serialize)]
pub struct PassOutcome {
    pub upserted: usize,
    /// Rows the listing carried that could not be read (bad id or owner).
    pub skipped_rows: usize,
    /// Rows whose id names a local (non-mirrored) community; left alone.
    pub local_conflicts: usize,
    pub failed_pages: usize,
    pub thumbnails_found: usize,
    pub deactivated: u64,
    /// The communities the sweep deactivated, for the worlds that list them.
    #[serde(skip)]
    pub deactivated_ids: Vec<Uuid>,
    pub sweep_refused: bool,
    pub resumed_from: Option<i64>,
    pub cancelled: bool,
    /// This run fetched every page it asked for and ended at the listing's
    /// end, not at the offset ceiling; what it cannot know is whether an
    /// interrupted run before it skipped a page.
    pub fetched_all: bool,
    /// Every page fetched and stored; the sweep runs only then. A resumed
    /// pass is never complete: what it skipped before the interruption is not
    /// persisted.
    pub complete: bool,
}

pub fn parse_page(body: &Value) -> Result<(Vec<Value>, Option<i64>)> {
    let data = body
        .get("data")
        .ok_or_else(|| anyhow!("communities upstream response has no data"))?;
    let results = data
        .get("results")
        .and_then(Value::as_array)
        .cloned()
        .ok_or_else(|| anyhow!("communities upstream response has no data.results array"))?;
    Ok((results, data.get("total").and_then(Value::as_i64)))
}

/// `None` for a row the pass cannot store: no uuid id, no well-formed owner
/// or no name.
pub fn extract(row: &Value) -> Option<UpstreamCommunity> {
    let id = Uuid::parse_str(row.get("id")?.as_str()?).ok()?;
    let owner = Address::parse(row.get("ownerAddress")?.as_str()?).ok()?;
    let name = row.get("name")?.as_str()?.trim();
    if name.is_empty() {
        return None;
    }
    Some(UpstreamCommunity {
        id,
        name: name.to_string(),
        description: row
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        owner_address: owner.as_str().to_string(),
        private: row.get("privacy").and_then(Value::as_str) == Some("private"),
        active: row.get("active").and_then(Value::as_bool).unwrap_or(true),
        members_count: row
            .get("membersCount")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .max(0),
    })
}

/// The upstream thumbnail URL of a community.
pub fn upstream_thumbnail(base: &MirrorSource, id: Uuid) -> String {
    super::thumbnail_url(base.base(), &id.to_string())
}

/// Communities copied in: inserted new, or updated only where the row is
/// already mirrored (a local community with the same id is left as is and
/// gets no provenance row). `updated_at` moves only when a copied field
/// changed. One statement: the provenance rows reference the communities
/// the same statement wrote (the FK is checked at its end).
const UPSERT: &str = r#"
    WITH input AS (
        SELECT * FROM unnest($1::uuid[], $2::text[], $3::text[], $4::text[], $5::boolean[],
                             $6::boolean[], $7::int8[])
            AS u(id, name, description, owner_address, private, active, members_count)
    ), written AS (
        INSERT INTO social.communities AS c
            (id, name, description, owner_address, private, active, created_at, updated_at, origin)
        SELECT id, name, description, owner_address, private, active, $8, $8, 'upstream' FROM input
        ON CONFLICT (id) DO UPDATE SET
            name          = EXCLUDED.name,
            description   = EXCLUDED.description,
            owner_address = EXCLUDED.owner_address,
            private       = EXCLUDED.private,
            active        = EXCLUDED.active,
            updated_at    = CASE
                WHEN (c.name, c.description, c.owner_address, c.private, c.active)
                     IS DISTINCT FROM (EXCLUDED.name, EXCLUDED.description,
                                       EXCLUDED.owner_address, EXCLUDED.private, EXCLUDED.active)
                THEN EXCLUDED.updated_at ELSE c.updated_at END
        WHERE c.origin = 'upstream'
        RETURNING c.id
    )
    INSERT INTO social.community_mirror (community_id, source_url, members_count, fetched_at)
    SELECT i.id, $9, i.members_count, $8 FROM input i JOIN written w ON w.id = i.id
    ON CONFLICT (community_id) DO UPDATE SET
        source_url    = EXCLUDED.source_url,
        members_count = EXCLUDED.members_count,
        fetched_at    = EXCLUDED.fetched_at
"#;

/// Upserts one page; returns how many rows landed (the rest named local
/// communities).
pub async fn upsert_page(
    pool: &PgPool,
    source: &str,
    rows: &[UpstreamCommunity],
    now: NaiveDateTime,
) -> sqlx::Result<u64> {
    upsert_page_on(&mut *pool.acquire().await?, source, rows, now).await
}

async fn upsert_page_on(
    conn: &mut PgConnection,
    source: &str,
    rows: &[UpstreamCommunity],
    now: NaiveDateTime,
) -> sqlx::Result<u64> {
    let mut by_id: HashMap<Uuid, usize> = HashMap::new();
    let mut unique: Vec<&UpstreamCommunity> = Vec::with_capacity(rows.len());
    for r in rows {
        match by_id.get(&r.id) {
            Some(&i) => unique[i] = r,
            None => {
                by_id.insert(r.id, unique.len());
                unique.push(r);
            }
        }
    }
    if unique.is_empty() {
        return Ok(0);
    }
    let res = sqlx::query(UPSERT)
        .bind(unique.iter().map(|r| r.id).collect::<Vec<_>>())
        .bind(unique.iter().map(|r| r.name.as_str()).collect::<Vec<_>>())
        .bind(
            unique
                .iter()
                .map(|r| r.description.as_str())
                .collect::<Vec<_>>(),
        )
        .bind(
            unique
                .iter()
                .map(|r| r.owner_address.as_str())
                .collect::<Vec<_>>(),
        )
        .bind(unique.iter().map(|r| r.private).collect::<Vec<_>>())
        .bind(unique.iter().map(|r| r.active).collect::<Vec<_>>())
        .bind(unique.iter().map(|r| r.members_count).collect::<Vec<_>>())
        .bind(now)
        .bind(source)
        .execute(conn)
        .await?;
    Ok(res.rows_affected())
}

struct PassStart {
    started_at: NaiveDateTime,
    offset: i64,
    rows: i64,
    resumed: bool,
}

async fn commit(mut tx: Transaction<'_, Postgres>, fence: Option<&Fence>) -> Result<()> {
    check_fence(fence, &mut tx).await?;
    tx.commit().await?;
    Ok(())
}

fn lease_was_replaced(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<FenceError>()
        .is_some_and(FenceError::is_fenced)
}

async fn begin_pass(
    pool: &PgPool,
    source: &str,
    now: NaiveDateTime,
    fence: Option<&Fence>,
) -> Result<PassStart> {
    let mut tx = pool.begin().await?;
    let row: Option<(Option<NaiveDateTime>, Option<i64>, i64)> = sqlx::query_as(
        "SELECT pass_started_at, next_offset, pass_rows \
         FROM social.community_mirror_state WHERE source_url = $1",
    )
    .bind(source)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some((Some(started_at), Some(offset), rows)) = row {
        commit(tx, fence).await?;
        return Ok(PassStart {
            started_at,
            offset,
            rows,
            resumed: true,
        });
    }
    sqlx::query(
        "INSERT INTO social.community_mirror_state \
           (source_url, pass_started_at, next_offset, pass_rows, updated_at) \
         VALUES ($1, $2, 0, 0, $2) \
         ON CONFLICT (source_url) DO UPDATE SET \
           pass_started_at = EXCLUDED.pass_started_at, next_offset = 0, pass_rows = 0, \
           updated_at = EXCLUDED.updated_at",
    )
    .bind(source)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    commit(tx, fence).await?;
    Ok(PassStart {
        started_at: now,
        offset: 0,
        rows: 0,
        resumed: false,
    })
}

async fn advance(
    conn: &mut PgConnection,
    source: &str,
    next_offset: i64,
    rows: i64,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE social.community_mirror_state \
         SET next_offset = $2, pass_rows = $3, updated_at = $4 WHERE source_url = $1",
    )
    .bind(source)
    .bind(next_offset)
    .bind(rows)
    .bind(Utc::now().naive_utc())
    .execute(conn)
    .await?;
    Ok(())
}

async fn record_page_error(
    pool: &PgPool,
    source: &str,
    error: &str,
    next_offset: Option<i64>,
    fence: Option<&Fence>,
) -> Result<()> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "UPDATE social.community_mirror_state SET last_error = $2, updated_at = $3, \
         next_offset = COALESCE($4, next_offset) WHERE source_url = $1",
    )
    .bind(source)
    .bind(error)
    .bind(Utc::now().naive_utc())
    .bind(next_offset)
    .execute(&mut *tx)
    .await?;
    commit(tx, fence).await
}

async fn finish_pass(
    pool: &PgPool,
    source: &str,
    out: &mut PassOutcome,
    cutoff: Option<NaiveDateTime>,
    fence: Option<&Fence>,
) -> Result<()> {
    let mut tx = pool.begin().await?;
    if let Some(cutoff) = cutoff {
        match sweep_unlisted_on(&mut tx, cutoff).await? {
            SweepOutcome::Deactivated(ids) => {
                out.deactivated = ids.len() as u64;
                out.deactivated_ids = ids;
            }
            SweepOutcome::Refused { .. } => out.sweep_refused = true,
        }
    }

    let error = (!out.complete).then(|| {
        let mut reason = format!(
            "{} failed pages{}",
            out.failed_pages,
            if out.cancelled { ", cancelled" } else { "" }
        );
        if let Some(offset) = out.resumed_from {
            reason.push_str(&format!("; resumed at offset {offset}"));
        }
        reason
    });
    sqlx::query(
        "UPDATE social.community_mirror_state SET \
           next_offset = NULL, pass_rows = 0, \
           last_pass_at = $2, last_pass_complete = $3, last_pass_rows = $4, \
           last_pass_deactivated = $5, last_error = $6, \
           last_complete_pass_at = CASE WHEN $3 THEN $2 ELSE last_complete_pass_at END, \
           updated_at = $2 \
         WHERE source_url = $1",
    )
    .bind(source)
    .bind(Utc::now().naive_utc())
    .bind(out.complete)
    .bind(crate::casts::len_i64(out.upserted))
    .bind(crate::casts::count_i64(out.deactivated))
    .bind(error)
    .execute(&mut *tx)
    .await?;
    commit(tx, fence).await
}

async fn fetch_page(client: &Outbound, url: &str) -> Result<(Vec<Value>, Option<i64>)> {
    let resp = client
        .get(url)
        .send()
        .await
        .with_context(|| format!("GET {url}"))?
        .error_for_status()
        .with_context(|| format!("GET {url}"))?;
    let body = read_body_capped(resp, MAX_PAGE_BYTES)
        .await
        .with_context(|| format!("reading {url}"))?;
    let body: Value = serde_json::from_slice(&body).with_context(|| format!("decoding {url}"))?;
    parse_page(&body)
}

/// One full pass. `grace`: a mirrored community last listed before the
/// pass start minus this is deactivated by a complete pass (the periodic
/// job uses two intervals, so one flaky page never hides a community).
pub async fn run_pass(
    client: &Outbound,
    pool: &PgPool,
    cfg: &MirrorConfig,
    grace: Duration,
    cancel: &CancellationToken,
) -> Result<PassOutcome> {
    run_pass_fenced(client, pool, cfg, grace, cancel, None).await
}

async fn run_pass_fenced(
    client: &Outbound,
    pool: &PgPool,
    cfg: &MirrorConfig,
    grace: Duration,
    cancel: &CancellationToken,
    fence: Option<&Fence>,
) -> Result<PassOutcome> {
    let base = cfg.source.base();
    let start = begin_pass(pool, base, Utc::now().naive_utc(), fence).await?;
    let mut out = PassOutcome {
        // The cursor does not record the pages skipped before the
        // interruption, so a resumed pass never counts as complete.
        complete: !start.resumed,
        fetched_all: true,
        resumed_from: start.resumed.then_some(start.offset),
        upserted: crate::casts::page(start.rows),
        ..Default::default()
    };
    let mut offset = start.offset;
    let mut failures = 0u32;
    loop {
        if cancel.is_cancelled() {
            out.cancelled = true;
            out.complete = false;
            return Ok(out);
        }
        if offset >= MAX_OFFSET {
            tracing::warn!(
                offset,
                "community mirror: offset ceiling reached; ending pass"
            );
            out.fetched_all = false;
            out.complete = false;
            break;
        }
        let url = format!("{base}/v1/communities?limit={PAGE}&offset={offset}");
        let fetched = tokio::select! {
            _ = cancel.cancelled() => {
                out.cancelled = true;
                out.complete = false;
                return Ok(out);
            }
            fetched = fetch_page(client, &url) => fetched,
        };
        match fetched {
            Ok((rows, total)) => {
                failures = 0;
                let listed = crate::casts::len_i64(rows.len());
                let parsed: Vec<UpstreamCommunity> = rows.iter().filter_map(extract).collect();
                out.skipped_rows += rows.len() - parsed.len();
                let mut tx = pool.begin().await?;
                let landed = upsert_page_on(&mut tx, base, &parsed, Utc::now().naive_utc()).await?;
                let unique = parsed.iter().map(|r| r.id).collect::<HashSet<_>>().len();
                out.local_conflicts += unique.saturating_sub(crate::casts::to_usize(landed));
                out.upserted += crate::casts::to_usize(landed);
                offset += PAGE;
                advance(&mut tx, base, offset, crate::casts::len_i64(out.upserted)).await?;
                commit(tx, fence).await?;
                if listed < PAGE || total.is_some_and(|t| offset >= t) {
                    break;
                }
            }
            Err(e) => {
                out.failed_pages += 1;
                out.fetched_all = false;
                out.complete = false;
                failures += 1;
                tracing::warn!(error = %e, url = %url, "community mirror: page fetch failed");
                let next = (failures < MAX_CONSECUTIVE_PAGE_FAILURES).then_some(offset + PAGE);
                if let Err(err) =
                    record_page_error(pool, base, &format!("{e:#}"), next, fence).await
                {
                    if next.is_some() || lease_was_replaced(&err) {
                        return Err(err);
                    }
                    tracing::warn!(error = %err, "community mirror: final page diagnostic write failed");
                }
                let Some(next) = next else { break };
                offset = next;
            }
        }
    }

    out.thumbnails_found =
        probe_thumbnails(client, pool, &cfg.thumbnail_base, cancel, fence).await?;
    let cutoff = (out.complete && out.upserted > 0).then(|| {
        let grace = chrono::Duration::from_std(grace).unwrap_or(chrono::Duration::hours(2));
        start.started_at - grace
    });
    finish_pass(pool, base, &mut out, cutoff, fence).await?;
    Ok(out)
}

/// HEADs the upstream thumbnail of the mirrored rows that have none yet;
/// a 2xx image answer stores its URL. Anything else leaves the row for the
/// next pass (the read path answers no thumbnail meanwhile).
async fn probe_thumbnails(
    client: &Outbound,
    pool: &PgPool,
    base: &MirrorSource,
    cancel: &CancellationToken,
    fence: Option<&Fence>,
) -> Result<usize> {
    let ids: Vec<Uuid> = match sqlx::query_scalar(
        "SELECT community_id FROM social.community_mirror WHERE thumbnail_url IS NULL \
         ORDER BY community_id LIMIT $1",
    )
    .bind(THUMBNAIL_PROBES)
    .fetch_all(pool)
    .await
    {
        Ok(ids) => ids,
        Err(e) => {
            tracing::warn!(error = %e, "community mirror: thumbnail candidates query failed");
            return Ok(0);
        }
    };
    let mut found = 0;
    for id in ids {
        if cancel.is_cancelled() {
            break;
        }
        let url = upstream_thumbnail(base, id);
        let is_image = match client.request(Method::HEAD, &url).send().await {
            Ok(resp) => {
                resp.status().is_success()
                    && resp
                        .headers()
                        .get(axum::http::header::CONTENT_TYPE)
                        .and_then(|v| v.to_str().ok())
                        .is_some_and(|ct| ct.starts_with("image/"))
            }
            Err(e) => {
                tracing::debug!(error = %e, url = %url, "community mirror: thumbnail probe failed");
                false
            }
        };
        if is_image {
            let stored = async {
                let mut tx = pool.begin().await?;
                sqlx::query(
                    "UPDATE social.community_mirror SET thumbnail_url = $2 WHERE community_id = $1",
                )
                .bind(id)
                .bind(&url)
                .execute(&mut *tx)
                .await?;
                commit(tx, fence).await
            }
            .await;
            match stored {
                Ok(()) => found += 1,
                Err(e) if lease_was_replaced(&e) => return Err(e),
                Err(e) => tracing::warn!(error = %e, "community mirror: thumbnail write failed"),
            }
        }
    }
    Ok(found)
}

#[derive(Debug, PartialEq, Eq)]
pub enum SweepOutcome {
    Deactivated(Vec<Uuid>),
    Refused { candidates: i64, mirrored: i64 },
}

/// Deactivates the active mirrored communities last listed before `cutoff`,
/// keeping their local members, behind the volume fuse. Local communities
/// are never candidates.
pub async fn sweep_unlisted(pool: &PgPool, cutoff: NaiveDateTime) -> sqlx::Result<SweepOutcome> {
    sweep_unlisted_on(&mut *pool.acquire().await?, cutoff).await
}

async fn sweep_unlisted_on(
    conn: &mut PgConnection,
    cutoff: NaiveDateTime,
) -> sqlx::Result<SweepOutcome> {
    let (candidates, mirrored): (i64, i64) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE m.fetched_at < $1), count(*) \
         FROM social.community_mirror m JOIN social.communities c ON c.id = m.community_id \
         WHERE c.active AND c.origin = 'upstream'",
    )
    .bind(cutoff)
    .fetch_one(&mut *conn)
    .await?;
    let threshold = SWEEP_FUSE_MIN_CANDIDATES.max(mirrored / 5);
    if candidates > threshold {
        tracing::warn!(
            candidates,
            mirrored,
            threshold,
            "community mirror: sweep would deactivate too many communities; skipped"
        );
        return Ok(SweepOutcome::Refused {
            candidates,
            mirrored,
        });
    }
    let deactivated = sqlx::query_scalar(
        "UPDATE social.communities c SET active = false, updated_at = $2 \
         FROM social.community_mirror m \
         WHERE m.community_id = c.id AND m.fetched_at < $1 AND c.active AND c.origin = 'upstream' \
         RETURNING c.id",
    )
    .bind(cutoff)
    .bind(Utc::now().naive_utc())
    .fetch_all(&mut *conn)
    .await?;
    Ok(SweepOutcome::Deactivated(deactivated))
}

/// The upstream `id` is mirrored from (its provenance row's source), or
/// `None` for a local community or no community at all.
pub async fn mirrored_from(pool: &PgPool, id: Uuid) -> sqlx::Result<Option<String>> {
    let row: Option<(String, Option<String>)> = sqlx::query_as(
        "SELECT c.origin, m.source_url FROM social.communities c \
         LEFT JOIN social.community_mirror m ON m.community_id = c.id WHERE c.id = $1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    Ok(match row {
        Some((origin, source)) if origin == "upstream" => {
            Some(source.unwrap_or_else(|| "its upstream".to_string()))
        }
        _ => None,
    })
}

/// The 409 body of a refused write on a community mirrored from `upstream`.
pub fn mirrored_message(upstream: &str) -> String {
    format!(
        "This community is mirrored from {upstream} and is read-only on this node; manage it there"
    )
}

/// The community a write path names (`/v1/communities/{id}[/...]`), when
/// that segment is a uuid, and whether the write is a join or a leave
/// (`POST .../members`, `DELETE .../members/{address}`), the one local
/// interaction a mirrored community takes.
fn written_community(method: &Method, path: &str) -> Option<(Uuid, bool)> {
    let rest = path.strip_prefix("/v1/communities/")?;
    let mut segments = rest.split('/');
    let id = Uuid::parse_str(segments.next()?).ok()?;
    let tail: Vec<&str> = segments.collect();
    let membership = match (method, tail.as_slice()) {
        (&Method::POST, ["members"]) => true,
        (&Method::DELETE, ["members", address]) => !address.is_empty(),
        _ => false,
    };
    Some((id, membership))
}

/// Router middleware: a mutating request on a mirrored community's routes
/// (members, bans, places, posts, requests, the community itself; client or
/// federated envelope) answers 409 naming the upstream before any handler
/// runs, so no local write lands on data another node is the authority for;
/// a join or a leave passes, to the handlers that keep it a local member
/// row. A lookup fault answers 500, never lets the write through.
pub async fn refuse_mirrored_writes(
    State(state): State<SharedState>,
    request: Request,
    next: Next,
) -> Response {
    if matches!(
        *request.method(),
        Method::GET | Method::HEAD | Method::OPTIONS
    ) {
        return next.run(request).await;
    }
    let Some((id, membership)) = written_community(request.method(), request.uri().path()) else {
        return next.run(request).await;
    };
    if membership {
        return next.run(request).await;
    }
    match mirrored_from(&state.pool, id).await {
        Ok(None) => next.run(request).await,
        Ok(Some(upstream)) => err_json(StatusCode::CONFLICT, mirrored_message(&upstream)),
        Err(e) => {
            tracing::error!(error = %e, "community mirror: provenance lookup failed");
            if super::http::is_social_api(&request) {
                super::http::database_error(e).into_response()
            } else {
                err_json(StatusCode::INTERNAL_SERVER_ERROR, "database error")
            }
        }
    }
}

/// Attaches the periodic, leased mirror job (`COMMUNITIES_MIRROR_UPSTREAM`):
/// the first pass right away (jittered), then every interval, backing off
/// to an hour after a failed pass.
/// A deactivated community closes the worlds listing it (`state`'s hook).
pub fn spawn_job(state: SharedState, client: Outbound, cfg: MirrorConfig, jobs: &Jobs) {
    let pool = state.pool.clone();
    tracing::info!(
        upstream = cfg.source.base(),
        interval_secs = cfg.interval.as_secs(),
        "communities: mirroring from upstream"
    );
    let periodic = PeriodicCfg::every(cfg.interval)
        .with_jitter(Duration::from_secs(30))
        .with_error_backoff(Duration::from_secs(3600));
    jobs.spawn_periodic_leased("communities-mirror", periodic, move |ctx| {
        let (client, pool, cfg, state) = (client.clone(), pool.clone(), cfg.clone(), state.clone());
        async move {
            let grace = cfg.interval.saturating_mul(2);
            let out =
                run_pass_fenced(&client, &pool, &cfg, grace, &ctx.cancel, ctx.fence()).await?;
            for id in &out.deactivated_ids {
                state.community_closed_to_worlds(crate::shared::identity::CommunityId::from_uuid(
                    *id,
                ));
            }
            ctx.progress(format!(
                "upserted {} deactivated {} failed_pages {} complete {}",
                out.upserted, out.deactivated, out.failed_pages, out.complete
            ));
            tracing::info!(?out, "communities mirrored from upstream");
            if pass_failed(&out) {
                anyhow::bail!(
                    "communities pass incomplete: {} failed pages",
                    out.failed_pages
                );
            }
            Ok(())
        }
    });
}

/// A pass the periodic job reports as an error: it skipped a page or stopped
/// at the offset ceiling. A resumed pass that fetched every page it asked for
/// is incomplete only for want of proof, and a cancelled one was stopped.
fn pass_failed(out: &PassOutcome) -> bool {
    !out.fetched_all && !out.cancelled
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "test fixtures use small literal values"
)]
#[cfg(test)]
mod tests;
