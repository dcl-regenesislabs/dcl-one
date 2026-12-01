//! The profile image jobs (`social.profile_image_jobs`): which profile
//! entities are to be drawn. A profile deployment queues its own job inside
//! its transaction (the trigger `profile_image_job_trigger`), a request that
//! found nothing stored queues one for its reader ([`enqueue`]), and
//! `catalyst profile-images-backfill` queues the profiles that were here
//! before ([`backfill_page`]). `catalyst profile-images` claims them
//! ([`claim`]) and closes each with what became of it.
//!
//! A claim is a lease: the row turns `rendering` and `next_attempt_at` moves
//! to the lease's end, so a worker that dies gives its jobs back when the
//! lease ends, and several workers never hold one job at once (`FOR UPDATE
//! SKIP LOCKED`). Every write also sends an empty message on [`CHANNEL`]; the
//! message only wakes a worker early, the rows are the queue.

use std::time::Duration;

use chrono::NaiveDateTime;
use sqlx::{PgConnection, PgPool};

/// The channel a queued job is announced on.
pub const CHANNEL: &str = "profile_image_jobs";

/// A reader is waiting for the picture.
pub const PRIORITY_READER: i16 = 0;
/// The profile was just deployed.
pub const PRIORITY_DEPLOYMENT: i16 = 1;
/// The profile was here before the jobs were.
pub const PRIORITY_BACKFILL: i16 = 2;

/// Closed jobs are kept this long.
pub const CLOSED_RETENTION: Duration = Duration::from_secs(30 * 86_400);
/// A deployment or backfill job nobody drew in this time is dropped: the
/// profile is drawn when it is first asked for.
pub const OPEN_RETENTION: Duration = Duration::from_secs(7 * 86_400);
/// The first retry waits this long; each later one twice the one before.
const RETRY_BASE_SECONDS: f64 = 60.0;

pub fn now() -> NaiveDateTime {
    chrono::Utc::now().naive_utc()
}

/// What became of a job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Closed {
    /// Both pictures were drawn and stored.
    Done,
    /// Both pictures were taken from an entity with the same avatar.
    Reused,
    /// Nothing to draw: the pictures are stored already, the profile carries
    /// its own, it has no avatar, or the store withholds it.
    Skipped,
    /// The profile was replaced before it was drawn, or is no profile here.
    Superseded,
}

impl Closed {
    pub fn label(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Reused => "reused",
            Self::Skipped => "skipped",
            Self::Superseded => "superseded",
        }
    }
}

/// A job a worker holds until its lease ends.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Claimed {
    pub entity_id: String,
    pub priority: i16,
    /// Claims so far, this one included.
    pub attempts: i32,
    pub alone: bool,
}

/// Which open jobs a claim takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Take {
    /// Jobs that may share a renderer run.
    Shared,
    /// A job that runs alone after a shared run wrote nothing for it.
    Alone,
    /// A reader's job, shared or alone.
    Reader,
}

/// Queues `entity`'s pictures, or raises a queued job's priority; a reader
/// reopens a closed job (`social.enqueue_profile_image_job`).
pub async fn enqueue(
    pool: &PgPool,
    entity: &str,
    pointer: &str,
    entity_timestamp: NaiveDateTime,
    priority: i16,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT social.enqueue_profile_image_job($1, $2, $3, $4)")
        .bind(entity)
        .bind(pointer)
        .bind(entity_timestamp)
        .bind(priority)
        .execute(pool)
        .await?;
    Ok(())
}

/// Claims up to `limit` due jobs for `lease`, readers first, then the newest
/// profile. One probe of `profile_image_jobs_open_idx`. A job is due by the
/// later of `now` and the database's clock: a queued job is stamped by the
/// database, and a worker whose clock runs behind it would otherwise find the
/// job it was just woken for not due yet.
pub async fn claim(
    pool: &PgPool,
    now: NaiveDateTime,
    lease: Duration,
    take: Take,
    limit: i64,
) -> Result<Vec<Claimed>, sqlx::Error> {
    let (alone, readers_only) = match take {
        Take::Shared => (Some(false), false),
        Take::Alone => (Some(true), false),
        Take::Reader => (None, true),
    };
    sqlx::query_as(
        "UPDATE social.profile_image_jobs j \
         SET status = 'rendering', attempts = j.attempts + 1, \
             next_attempt_at = $1 + make_interval(secs => $2), updated_at = $1 \
         WHERE j.entity_id IN ( \
             SELECT entity_id FROM social.profile_image_jobs \
             WHERE status IN ('queued', 'rendering') \
               AND next_attempt_at <= GREATEST($1, timezone('UTC', now())) \
               AND ($3::boolean IS NULL OR alone = $3) AND (NOT $4 OR priority = 0) \
             ORDER BY priority, entity_timestamp DESC \
             LIMIT $5 \
             FOR UPDATE SKIP LOCKED) \
         RETURNING j.entity_id, j.priority, j.attempts, j.alone",
    )
    .bind(now)
    .bind(lease.as_secs_f64())
    .bind(alone)
    .bind(readers_only)
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// How many jobs that may share a run are due, counted up to `limit`.
pub async fn due_shared(pool: &PgPool, now: NaiveDateTime, limit: i64) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT count(*) FROM (SELECT 1 FROM social.profile_image_jobs \
         WHERE status IN ('queued', 'rendering') \
           AND next_attempt_at <= GREATEST($1, timezone('UTC', now())) AND NOT alone \
         LIMIT $2) due",
    )
    .bind(now)
    .bind(limit)
    .fetch_one(pool)
    .await
}

/// Closes the job a worker holds, on the connection that stored its pictures.
pub async fn close(
    conn: &mut PgConnection,
    entity: &str,
    closed: Closed,
    avatar_hash: Option<&str>,
    now: NaiveDateTime,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE social.profile_image_jobs \
         SET status = $2, avatar_hash = COALESCE($3, avatar_hash), last_error = NULL, updated_at = $4 \
         WHERE entity_id = $1 AND status = 'rendering'",
    )
    .bind(entity)
    .bind(closed.label())
    .bind(avatar_hash)
    .bind(now)
    .execute(conn)
    .await?;
    Ok(())
}

/// A run of these jobs alone failed: each waits for its retry (60 s, then
/// twice as long each time) or, after `max_attempts` claims, ends `failed`.
pub async fn fail(
    pool: &PgPool,
    entities: &[String],
    max_attempts: i32,
    error: &str,
    now: NaiveDateTime,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE social.profile_image_jobs \
         SET status = CASE WHEN attempts >= $2 THEN 'failed' ELSE 'queued' END, alone = true, \
             next_attempt_at = $3 + make_interval(secs => $5 * power(2, GREATEST(attempts, 1) - 1)), \
             last_error = $4, updated_at = $3 \
         WHERE entity_id = ANY($1) AND status = 'rendering'",
    )
    .bind(entities)
    .bind(max_attempts)
    .bind(now)
    .bind(error)
    .bind(RETRY_BASE_SECONDS)
    .execute(pool)
    .await?;
    Ok(())
}

/// Gives these jobs back without counting the claim, due after `delay`: the
/// run failed, not necessarily their avatars. `alone` makes each run alone
/// next time (a shared run wrote nothing for it); a renderer that could not
/// start leaves them as they were.
pub async fn put_back(
    pool: &PgPool,
    entities: &[String],
    alone: bool,
    delay: Duration,
    error: &str,
    now: NaiveDateTime,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE social.profile_image_jobs \
         SET status = 'queued', alone = alone OR $2, attempts = GREATEST(attempts - 1, 0), \
             next_attempt_at = $3 + make_interval(secs => $4), last_error = $5, updated_at = $3 \
         WHERE entity_id = ANY($1) AND status = 'rendering'",
    )
    .bind(entities)
    .bind(alone)
    .bind(now)
    .bind(delay.as_secs_f64())
    .bind(error)
    .execute(pool)
    .await?;
    Ok(())
}

/// The job's status, for the reader that queued it.
pub async fn status(pool: &PgPool, entity: &str) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT status FROM social.profile_image_jobs WHERE entity_id = $1")
        .bind(entity)
        .fetch_optional(pool)
        .await
}

/// A drawn entity with this avatar, the newest first.
pub async fn drawn_with(
    pool: &PgPool,
    avatar_hash: &str,
    not_entity: &str,
) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT entity_id FROM social.profile_image_jobs \
         WHERE avatar_hash = $1 AND status IN ('done', 'reused') AND entity_id <> $2 \
         ORDER BY updated_at DESC LIMIT 4",
    )
    .bind(avatar_hash)
    .bind(not_entity)
    .fetch_all(pool)
    .await
}

/// Open jobs by priority and the age in seconds of the oldest due one, for
/// the worker's gauges.
pub async fn backlog(pool: &PgPool, now: NaiveDateTime) -> Result<([i64; 3], f64), sqlx::Error> {
    let rows: Vec<(i16, i64, Option<f64>)> = sqlx::query_as(
        "SELECT priority, count(*), \
                EXTRACT(EPOCH FROM $1 - min(next_attempt_at) FILTER (WHERE next_attempt_at <= $1))::float8 \
         FROM social.profile_image_jobs WHERE status IN ('queued', 'rendering') GROUP BY priority",
    )
    .bind(now)
    .fetch_all(pool)
    .await?;
    let mut open = [0_i64; 3];
    let mut oldest = 0.0_f64;
    for (priority, count, age) in rows {
        if let Some(slot) = usize::try_from(priority).ok().and_then(|p| open.get_mut(p)) {
            *slot = count;
        }
        oldest = oldest.max(age.unwrap_or(0.0));
    }
    Ok((open, oldest))
}

/// Drops closed jobs older than [`CLOSED_RETENTION`] and undrawn deployment
/// and backfill jobs older than [`OPEN_RETENTION`], at most `limit` of each,
/// so the table stays bounded on a node no worker serves.
pub async fn retain(pool: &PgPool, now: NaiveDateTime, limit: i64) -> Result<u64, sqlx::Error> {
    let closed = sqlx::query(
        "DELETE FROM social.profile_image_jobs WHERE entity_id IN ( \
             SELECT entity_id FROM social.profile_image_jobs \
             WHERE status NOT IN ('queued', 'rendering') AND updated_at < $1 - make_interval(secs => $2) \
             ORDER BY updated_at LIMIT $3)",
    )
    .bind(now)
    .bind(CLOSED_RETENTION.as_secs_f64())
    .bind(limit)
    .execute(pool)
    .await?
    .rows_affected();
    let open = sqlx::query(
        "DELETE FROM social.profile_image_jobs WHERE entity_id IN ( \
             SELECT entity_id FROM social.profile_image_jobs \
             WHERE status = 'queued' AND priority > 0 AND created_at < $1 - make_interval(secs => $2) \
             LIMIT $3)",
    )
    .bind(now)
    .bind(OPEN_RETENTION.as_secs_f64())
    .bind(limit)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(closed + open)
}

/// Queues one page of the active profiles after `after_pointer` as backfill
/// jobs; a profile that has a job keeps it. Answers how many profiles the
/// page held and its last pointer, `None` when no profile is left.
pub async fn backfill_page(
    pool: &PgPool,
    after_pointer: &str,
    since: Option<NaiveDateTime>,
    limit: i64,
) -> Result<(i64, Option<String>), sqlx::Error> {
    sqlx::query_as(
        "WITH page AS ( \
             SELECT ap.pointer, d.entity_id, d.entity_timestamp \
             FROM content.active_pointers ap \
             JOIN content.deployments d ON d.entity_id = ap.entity_id \
             WHERE ap.entity_type = 'profile' AND ap.pointer > $1 \
             ORDER BY ap.pointer LIMIT $3), \
         queued AS ( \
             SELECT social.enqueue_profile_image_job(entity_id, pointer, entity_timestamp, $4) \
             FROM page WHERE $2::timestamp IS NULL OR entity_timestamp >= $2) \
         SELECT (SELECT count(*) FROM page), (SELECT max(pointer) FROM page) \
         FROM (SELECT count(*) FROM queued) run",
    )
    .bind(after_pointer)
    .bind(since)
    .bind(limit)
    .bind(PRIORITY_BACKFILL)
    .fetch_one(pool)
    .await
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::cast_precision_loss,
    reason = "tests use small literal values"
)]
mod tests {
    use super::*;
    use serde_json::json;

    async fn pool() -> Option<PgPool> {
        crate::db::scratch::isolated_pool(4).await
    }

    fn entity(tag: &str) -> String {
        format!("bafkrei{tag}{}", uuid::Uuid::new_v4().simple())
    }

    async fn deploy(pool: &PgPool, entity: &str, entity_type: &str, pointer: &str, at: i64) -> i32 {
        sqlx::query_scalar(
            "INSERT INTO content.deployments (deployer_address, version, entity_type, entity_id, \
                 entity_metadata, entity_timestamp, entity_pointers, local_timestamp, auth_chain) \
             VALUES ($3, 'v3', $2, $1, $4, to_timestamp($5::float8) AT TIME ZONE 'UTC', ARRAY[$3], \
                     timezone('UTC', now()), '[]'::json) RETURNING id",
        )
        .bind(entity)
        .bind(entity_type)
        .bind(pointer)
        .bind(
            json!({ "v": { "avatars": [ { "avatar": { "bodyShape": "x", "wearables": [] } } ] } }),
        )
        .bind(at as f64)
        .fetch_one(pool)
        .await
        .unwrap()
    }

    async fn row(pool: &PgPool, entity: &str) -> Option<(String, i16, i32, bool, String)> {
        sqlx::query_as(
            "SELECT status, priority, attempts, alone, pointer FROM social.profile_image_jobs \
             WHERE entity_id = $1",
        )
        .bind(entity)
        .fetch_optional(pool)
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn a_profile_deployment_queues_one_job_in_its_own_transaction() {
        let Some(pool) = pool().await else { return };
        let (profile, scene, rolled_back) = (entity("p"), entity("s"), entity("r"));
        deploy(&pool, &profile, "profile", "0xABC", 1_700_000_000).await;
        deploy(&pool, &scene, "scene", "0,0", 1_700_000_000).await;
        let mut tx = pool.begin().await.unwrap();
        sqlx::query(
            "INSERT INTO content.deployments (deployer_address, version, entity_type, entity_id, \
                 entity_timestamp, entity_pointers, local_timestamp, auth_chain) \
             VALUES ('0xd', 'v3', 'profile', $1, timezone('UTC', now()), ARRAY['0xd'], \
                     timezone('UTC', now()), '[]'::json)",
        )
        .bind(&rolled_back)
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.rollback().await.unwrap();

        assert_eq!(
            row(&pool, &profile).await,
            Some((
                "queued".into(),
                PRIORITY_DEPLOYMENT,
                0,
                false,
                "0xabc".into()
            ))
        );
        assert_eq!(row(&pool, &scene).await, None);
        assert_eq!(row(&pool, &rolled_back).await, None);
    }

    #[tokio::test]
    async fn a_queued_job_is_announced_to_a_listener() {
        let Some(pool) = pool().await else { return };
        let mut listener = sqlx::postgres::PgListener::connect_with(&pool)
            .await
            .unwrap();
        listener.listen(CHANNEL).await.unwrap();
        deploy(&pool, &entity("p"), "profile", "0xabc", 1_700_000_000).await;
        let message = tokio::time::timeout(Duration::from_secs(5), listener.recv())
            .await
            .expect("a message within five seconds")
            .unwrap();
        assert_eq!((message.channel(), message.payload()), (CHANNEL, ""));
    }

    #[tokio::test]
    async fn two_claims_never_hold_one_job_and_a_lease_gives_it_back() {
        let Some(pool) = pool().await else { return };
        for at in 0..6 {
            deploy(&pool, &entity("p"), "profile", "0xabc", 1_700_000_000 + at).await;
        }
        let t0 = now();
        let lease = Duration::from_secs(120);
        let (a, b) = tokio::join!(
            claim(&pool, t0, lease, Take::Shared, 4),
            claim(&pool, t0, lease, Take::Shared, 4)
        );
        let (a, b) = (a.unwrap(), b.unwrap());
        assert_eq!(a.len() + b.len(), 6, "{a:?} {b:?}");
        assert!(
            a.iter()
                .all(|x| !b.iter().any(|y| y.entity_id == x.entity_id))
        );
        assert!(a.iter().chain(&b).all(|c| c.attempts == 1 && !c.alone));

        // Held: nothing is due before the lease ends, everything after it.
        assert!(
            claim(&pool, t0, lease, Take::Shared, 10)
                .await
                .unwrap()
                .is_empty()
        );
        let later = t0 + chrono::Duration::seconds(121);
        let again = claim(&pool, later, lease, Take::Shared, 10).await.unwrap();
        assert_eq!(again.len(), 6);
        assert!(again.iter().all(|c| c.attempts == 2));
    }

    #[tokio::test]
    async fn readers_come_first_then_the_newest_profile() {
        let Some(pool) = pool().await else { return };
        let (old, new, asked) = (entity("o"), entity("n"), entity("a"));
        deploy(&pool, &old, "profile", "0x1", 1_700_000_000).await;
        deploy(&pool, &new, "profile", "0x2", 1_700_000_500).await;
        deploy(&pool, &asked, "profile", "0x3", 1_600_000_000).await;
        enqueue(&pool, &asked, "0x3", now(), PRIORITY_READER)
            .await
            .unwrap();

        let t = now();
        let lease = Duration::from_secs(60);
        assert_eq!(due_shared(&pool, t, 10).await.unwrap(), 3);
        let reader = claim(&pool, t, lease, Take::Reader, 1).await.unwrap();
        assert_eq!(reader.len(), 1);
        assert_eq!(
            (reader[0].entity_id.as_str(), reader[0].priority),
            (asked.as_str(), 0)
        );
        assert!(
            claim(&pool, t, lease, Take::Reader, 1)
                .await
                .unwrap()
                .is_empty()
        );
        let next = claim(&pool, t, lease, Take::Shared, 1).await.unwrap();
        assert_eq!(next[0].entity_id, new);
    }

    #[tokio::test]
    async fn a_closed_job_is_reopened_by_a_reader_only() {
        let Some(pool) = pool().await else { return };
        let e = entity("p");
        deploy(&pool, &e, "profile", "0x1", 1_700_000_000).await;
        let t = now();
        claim(&pool, t, Duration::from_secs(60), Take::Shared, 1)
            .await
            .unwrap();
        let mut conn = pool.acquire().await.unwrap();
        close(&mut conn, &e, Closed::Done, Some("hash"), t)
            .await
            .unwrap();
        drop(conn);
        assert_eq!(row(&pool, &e).await.unwrap().0, "done");
        assert_eq!(
            drawn_with(&pool, "hash", "other").await.unwrap(),
            vec![e.clone()]
        );
        assert!(drawn_with(&pool, "hash", &e).await.unwrap().is_empty());

        enqueue(&pool, &e, "0x1", t, PRIORITY_BACKFILL)
            .await
            .unwrap();
        enqueue(&pool, &e, "0x1", t, PRIORITY_DEPLOYMENT)
            .await
            .unwrap();
        assert_eq!(row(&pool, &e).await.unwrap().0, "done");
        enqueue(&pool, &e, "0x1", t, PRIORITY_READER).await.unwrap();
        let reopened = row(&pool, &e).await.unwrap();
        assert_eq!(
            (reopened.0.as_str(), reopened.1, reopened.2),
            ("queued", 0, 0)
        );
    }

    #[tokio::test]
    async fn a_failed_run_backs_off_then_ends_failed_and_a_shared_one_retries_alone() {
        let Some(pool) = pool().await else { return };
        let (shared, lonely) = (entity("s"), entity("l"));
        deploy(&pool, &shared, "profile", "0x1", 1_700_000_000).await;
        deploy(&pool, &lonely, "profile", "0x2", 1_700_000_001).await;
        let lease = Duration::from_secs(60);
        let t = now();
        assert_eq!(
            claim(&pool, t, lease, Take::Shared, 2).await.unwrap().len(),
            2
        );

        // The shared run wrote nothing for one entry: alone, at once, uncounted.
        put_back(
            &pool,
            std::slice::from_ref(&shared),
            true,
            Duration::ZERO,
            "run failed",
            t,
        )
        .await
        .unwrap();
        let after = row(&pool, &shared).await.unwrap();
        assert_eq!((after.0.as_str(), after.2, after.3), ("queued", 0, true));
        assert!(
            claim(&pool, t, lease, Take::Shared, 5)
                .await
                .unwrap()
                .is_empty()
        );
        let alone = claim(&pool, t, lease, Take::Alone, 1).await.unwrap();
        assert_eq!(
            (alone[0].entity_id.as_str(), alone[0].attempts),
            (shared.as_str(), 1)
        );

        // Alone, a failure waits 60 s, then 120 s, and the third ends the job.
        let mut at = t;
        for (attempt, wait) in [(1, 60), (2, 120)] {
            fail(&pool, std::slice::from_ref(&lonely), 3, "boom", at)
                .await
                .unwrap();
            let r = row(&pool, &lonely).await.unwrap();
            assert_eq!((r.0.as_str(), r.2), ("queued", attempt));
            let early = at + chrono::Duration::seconds(wait - 1);
            assert!(
                claim(&pool, early, lease, Take::Alone, 5)
                    .await
                    .unwrap()
                    .iter()
                    .all(|c| c.entity_id != lonely)
            );
            at += chrono::Duration::seconds(wait);
            let due = claim(&pool, at, lease, Take::Alone, 5).await.unwrap();
            assert!(
                due.iter()
                    .any(|c| c.entity_id == lonely && c.attempts == attempt + 1)
            );
        }
        fail(&pool, std::slice::from_ref(&lonely), 3, "boom", at)
            .await
            .unwrap();
        assert_eq!(row(&pool, &lonely).await.unwrap().0, "failed");
        assert_eq!(
            status(&pool, &lonely).await.unwrap().as_deref(),
            Some("failed")
        );

        // A reader reopens a failed job only after an hour.
        enqueue(&pool, &lonely, "0x2", t, PRIORITY_READER)
            .await
            .unwrap();
        assert_eq!(row(&pool, &lonely).await.unwrap().0, "failed");
        sqlx::query(
            "UPDATE social.profile_image_jobs SET updated_at = updated_at - interval '2 hours' \
             WHERE entity_id = $1",
        )
        .bind(&lonely)
        .execute(&pool)
        .await
        .unwrap();
        enqueue(&pool, &lonely, "0x2", t, PRIORITY_READER)
            .await
            .unwrap();
        let reopened = row(&pool, &lonely).await.unwrap();
        assert_eq!((reopened.0.as_str(), reopened.2), ("queued", 0));
    }

    #[tokio::test]
    async fn retention_bounds_the_table_where_no_worker_runs() {
        let Some(pool) = pool().await else { return };
        let (fresh, stale, asked, closed) = (entity("f"), entity("s"), entity("a"), entity("c"));
        for (e, pointer) in [
            (&fresh, "0x1"),
            (&stale, "0x2"),
            (&asked, "0x3"),
            (&closed, "0x4"),
        ] {
            deploy(&pool, e, "profile", pointer, 1_700_000_000).await;
        }
        enqueue(&pool, &asked, "0x3", now(), PRIORITY_READER)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE social.profile_image_jobs SET created_at = created_at - interval '8 days' \
             WHERE entity_id = ANY($1)",
        )
        .bind(vec![stale.clone(), asked.clone()])
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "UPDATE social.profile_image_jobs SET status = 'done', updated_at = updated_at - interval '31 days' \
             WHERE entity_id = $1",
        )
        .bind(&closed)
        .execute(&pool)
        .await
        .unwrap();

        assert_eq!(retain(&pool, now(), 100).await.unwrap(), 2);
        assert!(row(&pool, &fresh).await.is_some());
        assert!(row(&pool, &asked).await.is_some(), "a reader's job is kept");
        assert!(row(&pool, &stale).await.is_none());
        assert!(row(&pool, &closed).await.is_none());
    }

    #[tokio::test]
    async fn the_backfill_queues_each_active_profile_once() {
        let Some(pool) = pool().await else { return };
        let mut entities = Vec::new();
        for i in 0..5 {
            let e = entity("p");
            let pointer = format!("0x{i:040x}");
            deploy(&pool, &e, "profile", &pointer, 1_700_000_000 + i).await;
            sqlx::query(
                "INSERT INTO content.active_pointers (pointer, entity_id, entity_type) VALUES ($1, $2, 'profile')",
            )
            .bind(&pointer)
            .bind(&e)
            .execute(&pool)
            .await
            .unwrap();
            entities.push(e);
        }
        // As on a node that held its profiles before the jobs existed.
        sqlx::query("DELETE FROM social.profile_image_jobs")
            .execute(&pool)
            .await
            .unwrap();

        let since = chrono::DateTime::from_timestamp(1_700_000_002, 0)
            .unwrap()
            .naive_utc();
        let (mut after, mut seen) = (String::new(), 0);
        loop {
            let (count, last) = backfill_page(&pool, &after, Some(since), 2).await.unwrap();
            seen += count;
            let Some(last) = last else { break };
            after = last;
        }
        assert_eq!(seen, 5);
        let queued: Vec<(String, i16)> = sqlx::query_as(
            "SELECT entity_id, priority FROM social.profile_image_jobs ORDER BY entity_timestamp",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            queued,
            entities[2..]
                .iter()
                .map(|e| (e.clone(), PRIORITY_BACKFILL))
                .collect::<Vec<_>>()
        );

        // A second run changes nothing.
        backfill_page(&pool, "", None, 100).await.unwrap();
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM social.profile_image_jobs")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 5);
        let (open, oldest) = backlog(&pool, now()).await.unwrap();
        assert_eq!(open, [0, 0, 5]);
        assert!(oldest >= 0.0);
    }
}
