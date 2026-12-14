//! The profile image jobs (`social.profile_image_jobs`): which profile
//! entities are to be drawn. While a worker serves the database
//! ([`worker_seen`]), a profile deployment queues its own job inside its
//! transaction (the trigger `profile_image_job_trigger`). A request that
//! found nothing stored queues one for its reader ([`enqueue`]), and
//! `catalyst profile-images-backfill` queues the profiles that have none
//! ([`backfill_page`]). `catalyst profile-images` claims them ([`claim`]) and
//! closes each with what became of it.
//!
//! A claim is a lease: the row turns `rendering`, takes the claim's token and
//! `next_attempt_at` moves to the lease's end, so a worker that dies gives
//! its jobs back when the lease ends, and several workers never hold one job
//! at once (`FOR UPDATE SKIP LOCKED`). What ends a claim names its token, so
//! a worker that outran its lease cannot touch a job another has taken
//! since. Every write also sends an empty message on [`CHANNEL`]; the message
//! only wakes a worker early, the rows are the queue.

use std::time::Duration;

use chrono::NaiveDateTime;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

/// The channel a queued job is announced on.
pub const CHANNEL: &str = "profile_image_jobs";

/// A reader is waiting for the picture.
pub const PRIORITY_READER: i16 = 0;
/// The profile was just deployed.
pub const PRIORITY_DEPLOYMENT: i16 = 1;
/// The profile was here before the jobs were.
pub const PRIORITY_BACKFILL: i16 = 2;

/// Jobs that ended with pictures, or failed, are kept this long: a drawn job
/// is what a profile with the same avatar takes its pictures from.
pub const DRAWN_RETENTION: Duration = Duration::from_secs(30 * 86_400);
/// Jobs closed with nothing drawn (`skipped`, `superseded`) are kept this long.
pub const UNDRAWN_RETENTION: Duration = Duration::from_secs(86_400);
/// A deployment or backfill job nobody drew in this time is dropped: the
/// profile is drawn when it is first asked for.
pub const OPEN_RETENTION: Duration = Duration::from_secs(7 * 86_400);
/// A reader's job nobody drew in this time is dropped: the reader left long
/// ago, and the next one queues it again.
pub const READER_RETENTION: Duration = Duration::from_secs(86_400);
/// The first retry waits this long; each later one twice the one before, up
/// to [`RETRY_DOUBLINGS`] times.
const RETRY_BASE_SECONDS: f64 = 60.0;
const RETRY_DOUBLINGS: i32 = 10;

/// How many runs in a row may end on a file that could not be downloaded
/// before the next such run counts as an attempt on the avatar.
pub const DOWNLOAD_RETRIES: i32 = 8;
/// The wait after the first such run; it doubles with each further one.
const DOWNLOAD_RETRY_BASE_SECONDS: f64 = 60.0;
/// How often that wait doubles: 1, 2, 4, 8, 16, then 32 minutes.
const DOWNLOAD_RETRY_DOUBLINGS: i32 = 5;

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
    /// The token of this claim: what ends the claim must name it.
    pub claim: Uuid,
}

/// Which open jobs a claim takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Take {
    /// Deployment and backfill jobs that may share a renderer run.
    Shared,
    /// A deployment or backfill job that runs alone, after a shared run wrote
    /// nothing for it.
    Alone,
    /// A reader's job. It always runs alone.
    Reader,
}

/// Records that a worker serves this database. The deployment trigger queues
/// jobs only while one was seen in the last seven days, so a database no
/// worker serves collects none.
pub async fn worker_seen(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO social.profile_image_worker (only_row, seen_at) \
         VALUES (true, timezone('UTC', now())) \
         ON CONFLICT (only_row) DO UPDATE SET seen_at = EXCLUDED.seen_at",
    )
    .execute(pool)
    .await?;
    Ok(())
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

/// Returns jobs whose run ended on a file that could not be downloaded, with
/// no attempt counted: the avatar is not to blame. Each waits longer than
/// after its last such run (a minute, doubling up to 32) and runs alone next.
/// After [`DOWNLOAD_RETRIES`] such runs in a row a job is not returned: the
/// caller counts the run against it, so a file a server never sends ends the
/// job like any other failure. The entities returned are the ones given back.
pub async fn retry_download(
    pool: &PgPool,
    entities: &[String],
    claim: Uuid,
    error: &str,
    now: NaiveDateTime,
) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        "UPDATE social.profile_image_jobs \
         SET status = 'queued', alone = true, attempts = GREATEST(attempts - 1, 0), \
             download_retries = download_retries + 1, \
             next_attempt_at = GREATEST($3, timezone('UTC', now())) + make_interval( \
                 secs => $4 * power(2, LEAST(download_retries, $5))), \
             last_error = $6, updated_at = $3 \
         WHERE entity_id = ANY($1) AND status = 'rendering' AND claim = $2 \
           AND download_retries < $7 \
         RETURNING entity_id",
    )
    .bind(entities)
    .bind(claim)
    .bind(now)
    .bind(DOWNLOAD_RETRY_BASE_SECONDS)
    .bind(DOWNLOAD_RETRY_DOUBLINGS)
    .bind(error)
    .bind(DOWNLOAD_RETRIES)
    .fetch_all(pool)
    .await
}

/// Returns a reader's job that nobody waits for any more to the deployment
/// line. A reader who asks again raises it again. True when a job moved.
pub async fn demote(pool: &PgPool, entity: &str) -> Result<bool, sqlx::Error> {
    let moved = sqlx::query(
        "UPDATE social.profile_image_jobs SET priority = $2 \
         WHERE entity_id = $1 AND status = 'queued' AND priority < $2",
    )
    .bind(entity)
    .bind(PRIORITY_DEPLOYMENT)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(moved > 0)
}

/// The claim, for one kind of job. The kind is spelled out in each statement
/// and not bound, so the planner can use it: a reader's claim is a probe of
/// `profile_image_jobs_open_idx` at priority 0, a retry's a probe of
/// `profile_image_jobs_alone_idx`, and shared work reads the newest open
/// jobs. Bound, the first two would read every open job to find none.
macro_rules! claim_statement {
    ($kind:literal) => {
        concat!(
            "UPDATE social.profile_image_jobs j \
             SET status = 'rendering', attempts = j.attempts + 1, claim = $4, \
                 next_attempt_at = GREATEST($1, timezone('UTC', now())) \
                     + make_interval(secs => $2), \
                 updated_at = $1 \
             WHERE j.entity_id IN ( \
                 SELECT entity_id FROM social.profile_image_jobs \
                 WHERE status IN ('queued', 'rendering') \
                   AND next_attempt_at <= GREATEST($1, timezone('UTC', now())) \
                   AND ",
            $kind,
            " ORDER BY priority, entity_timestamp DESC \
                 LIMIT $3 \
                 FOR UPDATE SKIP LOCKED) \
             RETURNING j.entity_id, j.priority, j.attempts, j.alone, j.claim"
        )
    };
}

/// Claims up to `limit` due jobs of one kind for `lease`, the newest profile
/// first. Every job of the call carries one new token. A job is due by the
/// later of `now` and the database's clock: a queued job is stamped by the
/// database, and a worker whose clock runs behind it would otherwise find
/// the job it was just woken for not due yet. The lease, and the delay of a
/// failed or returned job, count from that same later clock, so such a
/// worker's leases are not cut short by its lag.
pub async fn claim(
    pool: &PgPool,
    now: NaiveDateTime,
    lease: Duration,
    take: Take,
    limit: i64,
) -> Result<Vec<Claimed>, sqlx::Error> {
    let statement = match take {
        Take::Reader => claim_statement!("priority = 0"),
        Take::Alone => claim_statement!("alone AND priority > 0"),
        Take::Shared => claim_statement!("NOT alone AND priority > 0"),
    };
    sqlx::query_as(statement)
        .bind(now)
        .bind(lease.as_secs_f64())
        .bind(limit)
        .bind(Uuid::new_v4())
        .fetch_all(pool)
        .await
}

/// Closes the job a worker holds under `claim`, on the connection that
/// stored its pictures. A job that closes has not failed: its count of
/// failures starts again. `false`: the claim no longer holds the job (its
/// lease ran out and another worker took it), and nothing changed.
pub async fn close(
    conn: &mut PgConnection,
    entity: &str,
    claim: Uuid,
    closed: Closed,
    avatar_hash: Option<&str>,
    now: NaiveDateTime,
) -> Result<bool, sqlx::Error> {
    let done = sqlx::query(
        "UPDATE social.profile_image_jobs \
         SET status = $3, avatar_hash = COALESCE($4, avatar_hash), last_error = NULL, \
             failures = 0, updated_at = $5 \
         WHERE entity_id = $1 AND status = 'rendering' AND claim = $2",
    )
    .bind(entity)
    .bind(claim)
    .bind(closed.label())
    .bind(avatar_hash)
    .bind(now)
    .execute(conn)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// These jobs of `claim` failed and the attempt counts: each waits for its
/// retry alone (60 s, then twice as long each time) or, after `max_attempts`
/// claims, ends `failed`.
pub async fn fail(
    pool: &PgPool,
    entities: &[String],
    claim: Uuid,
    max_attempts: i32,
    error: &str,
    now: NaiveDateTime,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE social.profile_image_jobs \
         SET status = CASE WHEN attempts >= $3 THEN 'failed' ELSE 'queued' END, alone = true, \
             attempts = LEAST(attempts, $3), \
             failures = failures + CASE WHEN attempts >= $3 THEN 1 ELSE 0 END, \
             next_attempt_at = GREATEST($4, timezone('UTC', now())) + make_interval( \
                 secs => $6 * power(2, LEAST(GREATEST(attempts, 1) - 1, $7))), \
             last_error = $5, updated_at = $4 \
         WHERE entity_id = ANY($1) AND status = 'rendering' AND claim = $2",
    )
    .bind(entities)
    .bind(claim)
    .bind(max_attempts)
    .bind(now)
    .bind(error)
    .bind(RETRY_BASE_SECONDS)
    .bind(RETRY_DOUBLINGS)
    .execute(pool)
    .await?;
    Ok(())
}

/// Gives these jobs of `claim` back without counting the claim, due after
/// `delay`: the run failed, not necessarily their avatars. `alone` makes each
/// run alone next time (a shared run wrote nothing for it); a renderer that
/// could not start and a worker that stops leave them as they were. Answers
/// how many jobs went back: one the claim no longer holds is left alone.
pub async fn put_back(
    pool: &PgPool,
    entities: &[String],
    claim: Uuid,
    alone: bool,
    delay: Duration,
    error: &str,
    now: NaiveDateTime,
) -> Result<u64, sqlx::Error> {
    let back = sqlx::query(
        "UPDATE social.profile_image_jobs \
         SET status = 'queued', alone = alone OR $3, attempts = GREATEST(attempts - 1, 0), \
             next_attempt_at = GREATEST($4, timezone('UTC', now())) + make_interval(secs => $5), \
             last_error = $6, updated_at = $4 \
         WHERE entity_id = ANY($1) AND status = 'rendering' AND claim = $2",
    )
    .bind(entities)
    .bind(claim)
    .bind(alone)
    .bind(now)
    .bind(delay.as_secs_f64())
    .bind(error)
    .execute(pool)
    .await?;
    Ok(back.rows_affected())
}

/// The job's status, for the reader that queued it.
pub async fn status(pool: &PgPool, entity: &str) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT status FROM social.profile_image_jobs WHERE entity_id = $1")
        .bind(entity)
        .fetch_optional(pool)
        .await
}

/// Entities drawn with this avatar whose two stored pictures are still the
/// drawn ones, the newest first. A picture the byte budget dropped and a
/// reader then filled from the origin is a copy of the origin's: it ages
/// out, so it is not handed on as a drawn one.
pub async fn drawn_with(
    pool: &PgPool,
    avatar_hash: &str,
    not_entity: &str,
) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT j.entity_id FROM social.profile_image_jobs j \
         WHERE j.avatar_hash = $1 AND j.status IN ('done', 'reused') AND j.entity_id <> $2 \
           AND (SELECT count(*) FROM social.profile_images p \
                WHERE p.entity_id = j.entity_id AND p.source = 'render') = 2 \
         ORDER BY j.updated_at DESC LIMIT 4",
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

/// One retention pass: drops up to `limit` jobs of each kind that is past
/// its time. Jobs closed with nothing drawn go after [`UNDRAWN_RETENTION`],
/// drawn and failed ones after [`DRAWN_RETENTION`], deployment and backfill
/// jobs nobody claimed after [`OPEN_RETENTION`] and readers' jobs nobody
/// claimed after [`READER_RETENTION`]. Each delete checks the row again as
/// it takes it, so a job a reader reopened meanwhile stays. Answers the most
/// rows one kind lost: a caller repeats the pass while that reaches `limit`.
pub async fn retain(pool: &PgPool, now: NaiveDateTime, limit: i64) -> Result<u64, sqlx::Error> {
    let mut most = 0;
    for (statuses, kept) in [
        (&["skipped", "superseded"][..], UNDRAWN_RETENTION),
        (&["done", "reused", "failed"][..], DRAWN_RETENTION),
    ] {
        let dropped = sqlx::query(
            "DELETE FROM social.profile_image_jobs j WHERE j.entity_id IN ( \
                 SELECT entity_id FROM social.profile_image_jobs \
                 WHERE status = ANY($1) AND updated_at < $2 - make_interval(secs => $3) \
                 LIMIT $4) \
               AND j.status = ANY($1) AND j.updated_at < $2 - make_interval(secs => $3)",
        )
        .bind(statuses)
        .bind(now)
        .bind(kept.as_secs_f64())
        .bind(limit)
        .execute(pool)
        .await?
        .rows_affected();
        most = most.max(dropped);
    }
    let unclaimed = sqlx::query(
        "DELETE FROM social.profile_image_jobs j WHERE j.entity_id IN ( \
             SELECT entity_id FROM social.profile_image_jobs \
             WHERE status = 'queued' \
               AND ((priority > 0 AND created_at < $1 - make_interval(secs => $2)) \
                 OR (priority = 0 AND updated_at < $1 - make_interval(secs => $3))) \
             LIMIT $4) \
           AND j.status = 'queued' \
           AND ((j.priority > 0 AND j.created_at < $1 - make_interval(secs => $2)) \
             OR (j.priority = 0 AND j.updated_at < $1 - make_interval(secs => $3)))",
    )
    .bind(now)
    .bind(OPEN_RETENTION.as_secs_f64())
    .bind(READER_RETENTION.as_secs_f64())
    .bind(limit)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(most.max(unclaimed))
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

    /// A scratch database a worker serves, so deployments queue jobs.
    async fn pool() -> Option<PgPool> {
        let pool = crate::db::scratch::isolated_pool(4).await?;
        worker_seen(&pool).await.unwrap();
        Some(pool)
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
    async fn a_database_no_worker_serves_queues_nothing_for_a_deployment() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        // No worker was ever seen: a sync of any size leaves the table empty.
        let never = entity("n");
        deploy(&pool, &never, "profile", "0x1", 1_700_000_000).await;
        assert_eq!(row(&pool, &never).await, None);

        // A worker last seen over seven days ago counts as none.
        worker_seen(&pool).await.unwrap();
        sqlx::query("UPDATE social.profile_image_worker SET seen_at = seen_at - interval '8 days'")
            .execute(&pool)
            .await
            .unwrap();
        let stale = entity("s");
        deploy(&pool, &stale, "profile", "0x2", 1_700_000_000).await;
        assert_eq!(row(&pool, &stale).await, None);

        // A reader's request queues its job all the same, and a seen worker
        // turns the deployments' jobs on.
        enqueue(&pool, &never, "0x1", now(), PRIORITY_READER)
            .await
            .unwrap();
        assert_eq!(row(&pool, &never).await.unwrap().1, PRIORITY_READER);
        worker_seen(&pool).await.unwrap();
        let seen = entity("w");
        deploy(&pool, &seen, "profile", "0x3", 1_700_000_000).await;
        assert_eq!(row(&pool, &seen).await.unwrap().1, PRIORITY_DEPLOYMENT);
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
    async fn a_call_that_queues_nothing_announces_nothing() {
        let Some(pool) = pool().await else { return };
        let queued = entity("p");
        deploy(&pool, &queued, "profile", "0xabc", 1_700_000_000).await;
        let mut listener = sqlx::postgres::PgListener::connect_with(&pool)
            .await
            .unwrap();
        listener.listen(CHANNEL).await.unwrap();
        // Already queued at this priority: the call changes no row.
        enqueue(&pool, &queued, "0xabc", now(), PRIORITY_DEPLOYMENT)
            .await
            .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(500), listener.recv())
                .await
                .is_err(),
            "a call that changed nothing woke the workers"
        );
        // A reader raises its priority: that one is announced.
        enqueue(&pool, &queued, "0xabc", now(), PRIORITY_READER)
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), listener.recv())
            .await
            .expect("a message within five seconds")
            .unwrap();
    }

    #[tokio::test]
    async fn a_failed_download_is_not_counted_until_it_has_happened_too_often() {
        let Some(pool) = pool().await else { return };
        let waiting = entity("p");
        deploy(&pool, &waiting, "profile", "0xabc", 1_700_000_000).await;
        let lease = Duration::from_secs(120);
        let row = |pool: PgPool, entity: String| async move {
            sqlx::query_as::<_, (String, i32, i32, bool, i64)>(
                "SELECT status, attempts, download_retries, alone, \
                        round(EXTRACT(EPOCH FROM next_attempt_at - updated_at))::bigint \
                 FROM social.profile_image_jobs WHERE entity_id = $1",
            )
            .bind(entity)
            .fetch_one(&pool)
            .await
            .unwrap()
        };
        // The worker's clock leads the database's, so the waits are exact.
        let mut at = now() + chrono::Duration::seconds(1);
        let mut waits = Vec::new();
        for run in 1..=DOWNLOAD_RETRIES {
            let claimed = claim(&pool, at, lease, Take::Shared, 1).await.unwrap();
            let claimed = match claimed.first() {
                Some(job) => job.claim,
                None => claim(&pool, at, lease, Take::Alone, 1).await.unwrap()[0].claim,
            };
            let back = retry_download(&pool, std::slice::from_ref(&waiting), claimed, "520", at)
                .await
                .unwrap();
            assert_eq!(back, vec![waiting.clone()]);
            let (status, attempts, retries, alone, wait) = row(pool.clone(), waiting.clone()).await;
            assert_eq!(
                (status.as_str(), attempts, retries, alone),
                ("queued", 0, run, true)
            );
            waits.push(wait);
            at += chrono::Duration::seconds(wait);
        }
        assert_eq!(waits, [60, 120, 240, 480, 960, 1920, 1920, 1920]);

        // Once more: the job is not returned, and the caller counts the run.
        let again = claim(&pool, at, lease, Take::Alone, 1).await.unwrap()[0].claim;
        let back = retry_download(&pool, std::slice::from_ref(&waiting), again, "520", at)
            .await
            .unwrap();
        assert!(back.is_empty());
        assert_eq!(row(pool.clone(), waiting.clone()).await.0, "rendering");
        fail(&pool, std::slice::from_ref(&waiting), again, 1, "520", at)
            .await
            .unwrap();
        assert_eq!(row(pool.clone(), waiting.clone()).await.0, "failed");

        // A reader who reopens it after its wait starts the count again (the row's stamps are this test's clock, hours ahead).
        sqlx::query(
            "UPDATE social.profile_image_jobs SET updated_at = updated_at - interval '6 hours' \
             WHERE entity_id = $1",
        )
        .bind(&waiting)
        .execute(&pool)
        .await
        .unwrap();
        enqueue(&pool, &waiting, "0xabc", now(), PRIORITY_READER)
            .await
            .unwrap();
        let (status, _, retries, ..) = row(pool.clone(), waiting.clone()).await;
        assert_eq!((status.as_str(), retries), ("queued", 0));
    }

    #[tokio::test]
    async fn a_readers_job_nobody_waits_for_returns_to_the_deployment_line() {
        let Some(pool) = pool().await else { return };
        let asked = entity("p");
        deploy(&pool, &asked, "profile", "0xabc", 1_700_000_000).await;
        enqueue(&pool, &asked, "0xabc", now(), PRIORITY_READER)
            .await
            .unwrap();
        let priority = |pool: PgPool, entity: String| async move {
            sqlx::query_scalar::<_, i16>(
                "SELECT priority FROM social.profile_image_jobs WHERE entity_id = $1",
            )
            .bind(entity)
            .fetch_one(&pool)
            .await
            .unwrap()
        };
        assert_eq!(priority(pool.clone(), asked.clone()).await, PRIORITY_READER);
        assert!(demote(&pool, &asked).await.unwrap());
        assert_eq!(
            priority(pool.clone(), asked.clone()).await,
            PRIORITY_DEPLOYMENT
        );
        // Already there: nothing moves, and a backfill job is never raised to it.
        assert!(!demote(&pool, &asked).await.unwrap());
        // A job being drawn keeps its place.
        enqueue(&pool, &asked, "0xabc", now(), PRIORITY_READER)
            .await
            .unwrap();
        let claimed = claim(&pool, now(), Duration::from_secs(120), Take::Reader, 1)
            .await
            .unwrap();
        assert_eq!(claimed.len(), 1);
        assert!(!demote(&pool, &asked).await.unwrap());
        assert_eq!(priority(pool.clone(), asked.clone()).await, PRIORITY_READER);
    }

    #[tokio::test]
    async fn a_worker_whose_clock_lags_keeps_its_whole_lease() {
        let Some(pool) = pool().await else { return };
        let lagging = entity("p");
        deploy(&pool, &lagging, "profile", "0xabc", 1_700_000_000).await;
        let behind = now() - chrono::Duration::hours(1);
        let claimed = claim(&pool, behind, Duration::from_secs(120), Take::Shared, 1)
            .await
            .unwrap();
        assert_eq!(claimed.len(), 1);
        // By the database's clock, which every other worker's claim reads.
        let (held,): (bool,) = sqlx::query_as(
            "SELECT next_attempt_at > timezone('UTC', now()) + interval '100 seconds'              FROM social.profile_image_jobs WHERE entity_id = $1",
        )
        .bind(&lagging)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(held, "the lease ended early by the worker's lag");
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
        assert!(
            a.iter().all(|c| c.claim == a[0].claim),
            "one token per claim"
        );
        assert_ne!(a[0].claim, b[0].claim);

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

        // The first holders outran their lease: what they do to the jobs now
        // changes nothing, the new claim still holds them.
        let stale: Vec<String> = a.iter().map(|c| c.entity_id.clone()).collect();
        let mut conn = pool.acquire().await.unwrap();
        assert!(
            !close(&mut conn, &stale[0], a[0].claim, Closed::Done, None, later)
                .await
                .unwrap()
        );
        drop(conn);
        fail(&pool, &stale, a[0].claim, 1, "late", later)
            .await
            .unwrap();
        put_back(
            &pool,
            &stale,
            a[0].claim,
            true,
            Duration::ZERO,
            "late",
            later,
        )
        .await
        .unwrap();
        for id in &stale {
            let r = row(&pool, id).await.unwrap();
            assert_eq!((r.0.as_str(), r.2, r.3), ("rendering", 2, false));
        }
        let mut conn = pool.acquire().await.unwrap();
        assert!(
            close(
                &mut conn,
                &stale[0],
                again[0].claim,
                Closed::Done,
                None,
                later
            )
            .await
            .unwrap()
        );
    }

    #[tokio::test]
    async fn a_reader_is_claimed_alone_and_never_into_a_shared_run() {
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
        // The newest profile first; the reader's job is left for a run of its own.
        let first = claim(&pool, t, lease, Take::Shared, 1).await.unwrap();
        assert_eq!(first[0].entity_id, new);
        let second = claim(&pool, t, lease, Take::Shared, 10).await.unwrap();
        assert_eq!(second.len(), 1);
        assert_eq!(second[0].entity_id, old);
        assert!(
            claim(&pool, t, lease, Take::Alone, 10)
                .await
                .unwrap()
                .is_empty()
        );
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
    }

    #[tokio::test]
    async fn a_closed_job_is_reopened_by_a_reader_only() {
        let Some(pool) = pool().await else { return };
        let e = entity("p");
        deploy(&pool, &e, "profile", "0x1", 1_700_000_000).await;
        let t = now();
        let held = claim(&pool, t, Duration::from_secs(60), Take::Shared, 1)
            .await
            .unwrap();
        let mut conn = pool.acquire().await.unwrap();
        assert!(
            close(&mut conn, &e, held[0].claim, Closed::Done, Some("hash"), t)
                .await
                .unwrap()
        );
        drop(conn);
        assert_eq!(row(&pool, &e).await.unwrap().0, "done");
        // Its pictures are handed on only while both stored ones are the
        // drawn ones, not a copy of the origin's that ages out.
        assert!(drawn_with(&pool, "hash", "other").await.unwrap().is_empty());
        for kind in ["face", "body"] {
            sqlx::query(
                "INSERT INTO social.profile_images (entity_id, kind, blob_cid, byte_size, source, stored_at) \
                 VALUES ($1, $2, 'bafkreiblob', 10, 'render', timezone('UTC', now()))",
            )
            .bind(&e)
            .bind(kind)
            .execute(&pool)
            .await
            .unwrap();
        }
        assert_eq!(
            drawn_with(&pool, "hash", "other").await.unwrap(),
            vec![e.clone()]
        );
        assert!(drawn_with(&pool, "hash", &e).await.unwrap().is_empty());
        sqlx::query(
            "UPDATE social.profile_images SET source = 'origin' WHERE entity_id = $1 AND kind = 'face'",
        )
        .bind(&e)
        .execute(&pool)
        .await
        .unwrap();
        assert!(drawn_with(&pool, "hash", "other").await.unwrap().is_empty());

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
        let held = claim(&pool, t, lease, Take::Shared, 2).await.unwrap();
        assert_eq!(held.len(), 2);
        let mut token = held[0].claim;

        // The shared run wrote nothing for one entry: alone, at once, uncounted.
        put_back(
            &pool,
            std::slice::from_ref(&shared),
            token,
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
        // A delay counts from the later of the worker's clock and the
        // database's: this worker's is a second ahead, so the waits are exact.
        let mut at = t + chrono::Duration::seconds(1);
        for (attempt, wait) in [(1, 60), (2, 120)] {
            fail(&pool, std::slice::from_ref(&lonely), token, 3, "boom", at)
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
            let again = due.iter().find(|c| c.entity_id == lonely).unwrap();
            assert_eq!(again.attempts, attempt + 1);
            token = again.claim;
        }
        fail(&pool, std::slice::from_ref(&lonely), token, 3, "boom", at)
            .await
            .unwrap();
        assert_eq!(row(&pool, &lonely).await.unwrap().0, "failed");
        assert_eq!(
            status(&pool, &lonely).await.unwrap().as_deref(),
            Some("failed")
        );

        // A reader reopens a failed job only after an hour, for one more try.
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
        assert_eq!(
            (reopened.0.as_str(), reopened.2, reopened.3),
            ("queued", 2, true)
        );
        let once = claim(&pool, at, lease, Take::Reader, 1).await.unwrap();
        fail(
            &pool,
            std::slice::from_ref(&lonely),
            once[0].claim,
            3,
            "boom",
            at,
        )
        .await
        .unwrap();
        assert_eq!(row(&pool, &lonely).await.unwrap().0, "failed");

        // It failed twice now: the next reopen waits two hours, not one.
        let failures: i32 = sqlx::query_scalar(
            "SELECT failures FROM social.profile_image_jobs WHERE entity_id = $1",
        )
        .bind(&lonely)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(failures, 2);
        for (age, state) in [("90 minutes", "failed"), ("90 minutes", "queued")] {
            sqlx::query(
                "UPDATE social.profile_image_jobs SET updated_at = updated_at - $2::interval \
                 WHERE entity_id = $1",
            )
            .bind(&lonely)
            .bind(age)
            .execute(&pool)
            .await
            .unwrap();
            enqueue(&pool, &lonely, "0x2", t, PRIORITY_READER)
                .await
                .unwrap();
            assert_eq!(row(&pool, &lonely).await.unwrap().0, state);
        }
    }

    #[tokio::test]
    async fn a_retry_wait_stops_doubling() {
        let Some(pool) = pool().await else { return };
        let e = entity("p");
        deploy(&pool, &e, "profile", "0x1", 1_700_000_000).await;
        // As after many leases nobody ended: far more claims than attempts allowed.
        sqlx::query("UPDATE social.profile_image_jobs SET attempts = 5000 WHERE entity_id = $1")
            .bind(&e)
            .execute(&pool)
            .await
            .unwrap();
        let t = now();
        let held = claim(&pool, t, Duration::from_secs(60), Take::Shared, 1)
            .await
            .unwrap();
        fail(
            &pool,
            std::slice::from_ref(&e),
            held[0].claim,
            i32::MAX,
            "boom",
            t,
        )
        .await
        .unwrap();
        let wait: f64 = sqlx::query_scalar(
            "SELECT EXTRACT(EPOCH FROM next_attempt_at - updated_at)::float8 \
             FROM social.profile_image_jobs WHERE entity_id = $1",
        )
        .bind(&e)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!((wait - 60.0 * 1024.0).abs() < 1.0, "{wait}");
    }

    #[tokio::test]
    async fn retention_bounds_the_table_where_no_worker_runs() {
        let Some(pool) = pool().await else { return };
        let (fresh, stale, asked, drawn, undrawn, recent, left) = (
            entity("f"),
            entity("s"),
            entity("a"),
            entity("d"),
            entity("u"),
            entity("r"),
            entity("l"),
        );
        for (e, pointer) in [
            (&fresh, "0x1"),
            (&stale, "0x2"),
            (&asked, "0x3"),
            (&drawn, "0x4"),
            (&undrawn, "0x5"),
            (&recent, "0x6"),
            (&left, "0x7"),
        ] {
            deploy(&pool, e, "profile", pointer, 1_700_000_000).await;
        }
        enqueue(&pool, &asked, "0x3", now(), PRIORITY_READER)
            .await
            .unwrap();
        // A reader asked two days ago and nobody drew it.
        enqueue(&pool, &left, "0x7", now(), PRIORITY_READER)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE social.profile_image_jobs SET updated_at = updated_at - interval '2 days' \
             WHERE entity_id = $1",
        )
        .bind(&left)
        .execute(&pool)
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
        for (e, status, age) in [
            (&drawn, "done", "31 days"),
            (&undrawn, "superseded", "2 days"),
            (&recent, "done", "2 days"),
        ] {
            sqlx::query(
                "UPDATE social.profile_image_jobs \
                 SET status = $2, updated_at = updated_at - $3::interval WHERE entity_id = $1",
            )
            .bind(e)
            .bind(status)
            .bind(age)
            .execute(&pool)
            .await
            .unwrap();
        }

        assert_eq!(retain(&pool, now(), 100).await.unwrap(), 2);
        assert!(row(&pool, &fresh).await.is_some());
        assert!(
            row(&pool, &asked).await.is_some(),
            "a reader's job is kept a day"
        );
        assert!(row(&pool, &left).await.is_none(), "and no longer");
        assert!(
            row(&pool, &recent).await.is_some(),
            "a drawn job is kept a month"
        );
        assert!(row(&pool, &stale).await.is_none());
        assert!(row(&pool, &drawn).await.is_none());
        assert!(row(&pool, &undrawn).await.is_none(), "an undrawn one a day");

        // A pass that reaches its limit says so, and the next takes the rest.
        for at in 0..5 {
            deploy(&pool, &entity("x"), "profile", "0x9", 1_700_000_100 + at).await;
        }
        sqlx::query(
            "UPDATE social.profile_image_jobs \
             SET status = 'skipped', updated_at = updated_at - interval '2 days' \
             WHERE pointer = '0x9'",
        )
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(retain(&pool, now(), 3).await.unwrap(), 3);
        assert_eq!(retain(&pool, now(), 3).await.unwrap(), 2);
    }

    #[tokio::test]
    async fn the_backfill_queues_each_active_profile_once() {
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            return;
        };
        // A node that held its profiles before a worker served it: no jobs.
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
        let none: i64 = sqlx::query_scalar("SELECT count(*) FROM social.profile_image_jobs")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(none, 0);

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
