use super::*;
use chrono::Duration;
use serde_json::{Value, json};

async fn community(pool: &PgPool, now: NaiveDateTime) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO social.communities(id,name,owner_address,ranking_tracking_since) VALUES($1,'Ranking scanner',$2,$3)")
        .bind(id).bind(format!("0x{}00000000", Uuid::new_v4().simple()))
        .bind(now-Duration::days(30)).execute(pool).await.unwrap();
    id
}

async fn event(
    pool: &PgPool,
    community: Uuid,
    id: &str,
    starts: &[NaiveDateTime],
    duration_ms: i64,
) {
    let dates: Vec<_> = starts
        .iter()
        .map(|start| start.and_utc().to_rfc3339())
        .collect();
    let raw = json!({"start_at":dates[0],"recurrent_dates":dates});
    sqlx::query("INSERT INTO explore.event(id,name,start_at,finish_at,duration_ms,approved,community_id,raw,origin) VALUES($1,'Ranking scanner',$2,$3,$4,true,$5,$6,'local')")
        .bind(id).bind(starts[0]).bind(*starts.iter().max().unwrap()+Duration::milliseconds(duration_ms))
        .bind(duration_ms).bind(community.to_string()).bind(raw).execute(pool).await.unwrap();
}

async fn counts(pool: &PgPool, community: Uuid) -> (i32, i32, i64) {
    sqlx::query_as("SELECT ranking_events_count,ranking_events_total_attendees,(SELECT count(*) FROM social.community_ranking_events r WHERE r.community_id=c.id AND kind='event') FROM social.communities c WHERE id=$1")
        .bind(community).fetch_one(pool).await.unwrap()
}

async fn remove(pool: &PgPool, community: Uuid) {
    sqlx::query("DELETE FROM explore.event_attendance_local WHERE event_id IN (SELECT id FROM explore.event WHERE community_id=$1)")
        .bind(community.to_string()).execute(pool).await.unwrap();
    sqlx::query("DELETE FROM explore.event WHERE community_id=$1")
        .bind(community.to_string())
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM social.communities WHERE id=$1")
        .bind(community)
        .execute(pool)
        .await
        .unwrap();
}

/// Whole seconds, so a key built here reads as PostgreSQL prints it.
fn seconds(at: NaiveDateTime) -> NaiveDateTime {
    chrono::DateTime::from_timestamp(at.and_utc().timestamp(), 0)
        .unwrap()
        .naive_utc()
}

/// An event of `community` whose dates are `raw`'s (`start_at`, or
/// `recurrent_dates`), as the events service stores a local one.
async fn event_raw(pool: &PgPool, community: Uuid, id: &str, raw: Value, duration_ms: i64) {
    let now = Utc::now().naive_utc();
    sqlx::query("INSERT INTO explore.event(id,name,start_at,finish_at,duration_ms,approved,community_id,raw,origin) VALUES($1,'Ranking scanner',$2,$3,$4,true,$5,$6,'local')")
        .bind(id).bind(now - Duration::days(1)).bind(now + Duration::days(1))
        .bind(duration_ms).bind(community.to_string()).bind(raw).execute(pool).await.unwrap();
}

async fn drained(pool: &PgPool) {
    assert!(
        drain(
            pool,
            tokio::time::Instant::now() + std::time::Duration::from_secs(120),
            &mut 0
        )
        .await
        .unwrap(),
        "the journal empties"
    );
}

/// The event's pending occurrences, and the expansion the scan this replaced
/// would read for it (every deterministic date, no clock, less receipts), in
/// the job's settings.
async fn pending_and_expansion(pool: &PgPool, event: &str) -> (Vec<String>, Vec<String>) {
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SET LOCAL DateStyle='ISO, MDY'; ")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("SET LOCAL TimeZone='UTC'")
        .execute(&mut *tx)
        .await
        .unwrap();
    let pending = sqlx::query_scalar("SELECT event_key||'@'||ends_at::text FROM social.community_ranking_due WHERE event_id=$1 ORDER BY 1")
        .bind(event).fetch_all(&mut *tx).await.unwrap();
    let expansion = sqlx::query_scalar("SELECT event_key||'@'||ends_at::text FROM social.ranking_rows(ARRAY[$1], 0, 2000000, false) ORDER BY 1")
        .bind(event).fetch_all(&mut *tx).await.unwrap();
    tx.rollback().await.unwrap();
    (pending, expansion)
}

async fn assert_pending_matches(pool: &PgPool, event: &str, label: &str) {
    drained(pool).await;
    let (pending, expansion) = pending_and_expansion(pool, event).await;
    assert_eq!(pending, expansion, "{label}");
}

async fn receipts(pool: &PgPool, like: &str) -> Vec<String> {
    sqlx::query_scalar("SELECT event_key FROM social.community_ranking_events WHERE kind='event' AND event_key LIKE $1 ORDER BY 1")
        .bind(like).fetch_all(pool).await.unwrap()
}

async fn held_lock(pool: &PgPool, community: Uuid) -> sqlx::Transaction<'static, sqlx::Postgres> {
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM social.communities WHERE id=$1 FOR UPDATE")
        .bind(community)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx
}

/// What one credit call reads, warm (its statements planned): shared buffers
/// of the second call in a transaction that is rolled back.
async fn credit_buffers(pool: &PgPool, now: NaiveDateTime) -> i64 {
    let mut tx = pool.begin().await.unwrap();
    let mut hits = 0;
    for _ in 0..2 {
        let plan: Value = sqlx::query_scalar("EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) SELECT * FROM social.ranking_credit($1, 100, '{}', NULL, NULL, 100)")
            .bind(now).fetch_one(&mut *tx).await.unwrap();
        let top = &plan[0]["Plan"];
        hits = top["Shared Hit Blocks"].as_i64().unwrap()
            + top["Shared Read Blocks"].as_i64().unwrap();
    }
    tx.rollback().await.unwrap();
    hits
}

/// The writers' schedules of the design's review: the pending set equals the
/// expansion after each drain, whatever the commit order, the writer's
/// settings, or a reset of the derived tables.
#[tokio::test]
async fn the_pending_set_follows_every_writer_schedule() {
    let _serial = ENDED_SCAN_TESTS.lock().await;
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let now = seconds(Utc::now().naive_utc());
    let community = community(&pool, now).await;
    let start = now - Duration::days(2);
    // A community promoted to local while its first event is inserted, both orders.
    sqlx::query("UPDATE social.communities SET origin='upstream' WHERE id=$1")
        .bind(community)
        .execute(&pool)
        .await
        .unwrap();
    let mut promotion = pool.begin().await.unwrap();
    sqlx::query("UPDATE social.communities SET origin='local' WHERE id=$1")
        .bind(community)
        .execute(&mut *promotion)
        .await
        .unwrap();
    event(&pool, community, "promoted", &[start], 1000).await;
    promotion.commit().await.unwrap();
    assert_pending_matches(&pool, "promoted", "promotion held, event commits first").await;
    sqlx::query("UPDATE social.communities SET origin='upstream' WHERE id=$1")
        .bind(community)
        .execute(&pool)
        .await
        .unwrap();
    let mut writer = pool.begin().await.unwrap();
    sqlx::query("INSERT INTO explore.event(id,name,start_at,finish_at,duration_ms,approved,community_id,raw,origin) VALUES('promoted-2','x',$1,$2,1000,true,$3,$4,'local')")
        .bind(start).bind(now + Duration::days(1)).bind(community.to_string()).bind(json!({"start_at": start.and_utc().to_rfc3339()}))
        .execute(&mut *writer).await.unwrap();
    sqlx::query("UPDATE social.communities SET origin='local' WHERE id=$1")
        .bind(community)
        .execute(&pool)
        .await
        .unwrap();
    writer.commit().await.unwrap();
    assert_pending_matches(&pool, "promoted-2", "event held, promotion commits first").await;
    // A drain held while the event is reapproved; a duration edit across a held drain.
    event(&pool, community, "reapproved", &[start], 1000).await;
    sqlx::query("UPDATE explore.event SET approved=false WHERE id='reapproved'")
        .execute(&pool)
        .await
        .unwrap();
    drained(&pool).await;
    let mut held = pool.begin().await.unwrap();
    sqlx::query("SELECT social.ranking_drain(1000)")
        .execute(&mut *held)
        .await
        .unwrap();
    sqlx::query("UPDATE explore.event SET approved=true WHERE id='reapproved'")
        .execute(&pool)
        .await
        .unwrap();
    held.commit().await.unwrap();
    assert_pending_matches(&pool, "reapproved", "drain held across a reapproval").await;
    let mut held = pool.begin().await.unwrap();
    sqlx::query("SELECT social.ranking_drain(1000)")
        .execute(&mut *held)
        .await
        .unwrap();
    sqlx::query("UPDATE explore.event SET duration_ms=5000 WHERE id='reapproved'")
        .execute(&pool)
        .await
        .unwrap();
    held.commit().await.unwrap();
    assert_pending_matches(&pool, "reapproved", "duration edit across a held drain").await;
    assert!(
        pending_and_expansion(&pool, "reapproved").await.0[0]
            .ends_with(&(start + Duration::seconds(5)).to_string())
    );
    // A date appended to the series.
    sqlx::query("UPDATE explore.event SET raw=jsonb_set(raw,'{recurrent_dates}',(raw->'recurrent_dates') || to_jsonb($1::text)) WHERE id='reapproved'")
        .bind((start + Duration::hours(6)).and_utc().to_rfc3339())
        .execute(&pool).await.unwrap();
    assert_pending_matches(&pool, "reapproved", "a date appended").await;
    assert_eq!(pending_and_expansion(&pool, "reapproved").await.0.len(), 2);
    // A writer in other date settings: the key is the job's.
    let mut styled = pool.begin().await.unwrap();
    sqlx::query("SET LOCAL DateStyle='SQL, DMY'")
        .execute(&mut *styled)
        .await
        .unwrap();
    sqlx::query("SET LOCAL TimeZone='Asia/Tokyo'")
        .execute(&mut *styled)
        .await
        .unwrap();
    sqlx::query("INSERT INTO explore.event(id,name,start_at,finish_at,duration_ms,approved,community_id,raw,origin) VALUES('styled','x',$1,$2,1000,true,$3,$4,'local')")
        .bind(start).bind(now + Duration::days(1)).bind(community.to_string()).bind(json!({"start_at": start.and_utc().to_rfc3339()}))
        .execute(&mut *styled).await.unwrap();
    styled.commit().await.unwrap();
    assert_pending_matches(&pool, "styled", "SQL, DMY writer in Tokyo").await;
    let styled_key = format!("styled:{start}");
    assert_eq!(
        pending_and_expansion(&pool, "styled").await.0,
        [format!("{styled_key}@{}", start + Duration::seconds(1))]
    );
    // Resets of the derived tables and the journal rebuild them.
    for reset in [
        "TRUNCATE social.community_ranking_due",
        "TRUNCATE social.community_ranking_dirty",
        "TRUNCATE social.community_ranking_live",
        "TRUNCATE social.community_ranking_dirty, social.community_ranking_live, social.community_ranking_due",
    ] {
        sqlx::query(reset).execute(&pool).await.unwrap();
        assert_pending_matches(&pool, "styled", reset).await;
        assert!(
            !pending_and_expansion(&pool, "styled").await.0.is_empty(),
            "{reset}"
        );
    }
    // A receipt written or removed by another writer.
    sqlx::query("INSERT INTO social.community_ranking_events VALUES('event',$1,$2,$3)")
        .bind(&styled_key)
        .bind(community)
        .bind(start + Duration::seconds(1))
        .execute(&pool)
        .await
        .unwrap();
    assert_pending_matches(&pool, "styled", "receipt inserted by another writer").await;
    assert!(pending_and_expansion(&pool, "styled").await.0.is_empty());
    sqlx::query("DELETE FROM social.community_ranking_events WHERE event_key=$1")
        .bind(&styled_key)
        .execute(&pool)
        .await
        .unwrap();
    assert_pending_matches(&pool, "styled", "receipt deleted by another writer").await;
    assert_eq!(pending_and_expansion(&pool, "styled").await.0.len(), 1);
    // A clock-relative date is evaluated live, never stored.
    event_raw(
        &pool,
        community,
        "relative",
        json!({"start_at": "today"}),
        1000,
    )
    .await;
    drained(&pool).await;
    let live: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM social.community_ranking_live WHERE event_id='relative'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let stored: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM social.community_ranking_due WHERE event_id='relative'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((live, stored), (1, 0));
    remove(&pool, community).await;
}

/// A held community never holds the others' credits, and is credited once
/// after its release; an event's end moved into the future before its drain
/// is not credited, before or after the drain.
#[tokio::test]
async fn a_held_community_waits_and_an_end_moved_into_the_future_is_not_credited() {
    let _serial = ENDED_SCAN_TESTS.lock().await;
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let now = seconds(Utc::now().naive_utc());
    let (held, free) = (community(&pool, now).await, community(&pool, now).await);
    event(&pool, held, "a", &[now - Duration::days(3)], 1000).await;
    event(&pool, free, "b", &[now - Duration::days(2)], 1000).await;
    drained(&pool).await;
    let lock = held_lock(&pool, held).await;
    let mut scan = EndedScan::default();
    let mut credited = 0;
    for _ in 0..3 {
        credited += credit(&pool, now, &mut scan).await.unwrap();
    }
    assert_eq!(
        (credited, receipts(&pool, "%").await),
        (1, vec![format!("b:{}", now - Duration::days(2))])
    );
    lock.commit().await.unwrap();
    credit(&pool, now, &mut scan).await.unwrap();
    credit(&pool, now, &mut scan).await.unwrap();
    assert_eq!(receipts(&pool, "a:%").await.len(), 1);
    assert_eq!(counts(&pool, held).await.0, 1);
    event(&pool, free, "moved", &[now - Duration::days(1)], 1000).await;
    drained(&pool).await;
    sqlx::query("UPDATE explore.event SET duration_ms=3000000000 WHERE id='moved'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        credit(&pool, now, &mut scan).await.unwrap(),
        0,
        "before its drain"
    );
    drained(&pool).await;
    assert_eq!(
        credit(&pool, now, &mut scan).await.unwrap(),
        0,
        "after its drain"
    );
    remove(&pool, held).await;
    remove(&pool, free).await;
}

/// Edits committed between a drain and the credit are judged on the event as
/// it is now: a relative date whose duration or start moved into the future
/// is not credited, one whose end moved but stays due records the current
/// end, and an event moved to another community is credited once, there.
#[tokio::test]
async fn edits_before_their_drain_are_judged_on_the_event_as_it_is_now() {
    let _serial = ENDED_SCAN_TESTS.lock().await;
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let now = seconds(Utc::now().naive_utc());
    let (first, second) = (community(&pool, now).await, community(&pool, now).await);
    for (id, change, credited) in [
        ("future-end", "duration_ms=345600000", 0),
        (
            "future-start",
            "start_at=timezone('UTC', now()) + interval '4 days'",
            0,
        ),
        ("moved-end", "duration_ms=60000", 1),
    ] {
        event_raw(&pool, first, id, json!({"start_at": "yesterday"}), 1000).await;
        drained(&pool).await;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE explore.event SET {change} WHERE id='{id}'"
        )))
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(
            credit(&pool, now, &mut EndedScan::default()).await.unwrap(),
            credited,
            "{id} before its drain"
        );
        drained(&pool).await;
        assert_eq!(
            credit(&pool, now, &mut EndedScan::default()).await.unwrap(),
            0,
            "{id} after its drain"
        );
    }
    let recorded: String = sqlx::query_scalar("SELECT (occurred_at - substr(event_key, length('moved-end')+2)::timestamp)::text FROM social.community_ranking_events WHERE event_key LIKE 'moved-end:%'")
        .fetch_one(&pool).await.unwrap();
    assert_eq!(recorded, "00:01:00", "the receipt records the verified end");
    assert_eq!(counts(&pool, first).await.0, 1);
    for (id, raw) in [
        (
            "moved-stored",
            json!({"start_at": (now - Duration::days(1)).and_utc().to_rfc3339()}),
        ),
        ("moved-live", json!({"start_at": "yesterday"})),
    ] {
        event_raw(&pool, first, id, raw, 1000).await;
        drained(&pool).await;
        sqlx::query("UPDATE explore.event SET community_id=$2 WHERE id=$1")
            .bind(id)
            .bind(second.to_string())
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            credit(&pool, now, &mut EndedScan::default()).await.unwrap(),
            0,
            "{id} before its drain"
        );
        drained(&pool).await;
        assert_eq!(
            credit(&pool, now, &mut EndedScan::default()).await.unwrap(),
            1,
            "{id} after its drain"
        );
        assert_eq!(
            credit(&pool, now, &mut EndedScan::default()).await.unwrap(),
            0,
            "{id} once"
        );
    }
    assert_eq!(
        (counts(&pool, first).await.0, counts(&pool, second).await.0),
        (1, 2)
    );
    remove(&pool, first).await;
    remove(&pool, second).await;
}

/// Another writer's uncommitted receipt defers its key: the rest is credited,
/// and once the writer commits the key is not credited again, once it rolls
/// back it is credited once.
#[tokio::test]
async fn an_uncommitted_receipt_defers_its_key_until_it_resolves() {
    let _serial = ENDED_SCAN_TESTS.lock().await;
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let now = seconds(Utc::now().naive_utc());
    for ending in ["COMMIT", "ROLLBACK"] {
        let (first, other) = (community(&pool, now).await, community(&pool, now).await);
        let (a, b) = (format!("first-{ending}"), format!("independent-{ending}"));
        let start = now - Duration::days(3);
        event(&pool, first, &a, &[start], 1000).await;
        event(&pool, other, &b, &[start + Duration::days(1)], 1000).await;
        drained(&pool).await;
        let key = format!("{a}:{start}");
        let mut writer = pool.begin().await.unwrap();
        sqlx::query("INSERT INTO social.community_ranking_events VALUES('event',$1,$2,$3)")
            .bind(&key)
            .bind(first)
            .bind(start)
            .execute(&mut *writer)
            .await
            .unwrap();
        let mut scan = EndedScan::default();
        let mut credited = 0;
        for _ in 0..3 {
            credited += credit(&pool, now, &mut scan).await.unwrap();
        }
        assert_eq!(credited, 1, "{ending}: the independent key");
        assert!(
            scan.deferred.contains_key(&key),
            "{ending}: the held key is deferred"
        );
        if ending == "COMMIT" {
            writer.commit().await.unwrap();
        } else {
            writer.rollback().await.unwrap();
        }
        drained(&pool).await;
        let mut later = 0;
        for _ in 0..5 {
            later += credit(&pool, now, &mut scan).await.unwrap();
        }
        let want = if ending == "COMMIT" { (0, 0) } else { (1, 1) };
        assert_eq!((later, counts(&pool, first).await.0), want, "{ending}");
        remove(&pool, first).await;
        remove(&pool, other).await;
    }
}

/// A long series drains in windows, a head that times out shrinks without
/// holding the rest, and the credits reach its last window, each once.
#[tokio::test]
async fn a_long_series_drains_in_windows_and_is_credited_to_its_end() {
    let _serial = ENDED_SCAN_TESTS.lock().await;
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let now = seconds(Utc::now().naive_utc());
    let community = community(&pool, now).await;
    let dates: Vec<String> = (0..5000)
        .map(|k| {
            (now - Duration::days(29) + Duration::minutes(k))
                .and_utc()
                .to_rfc3339()
        })
        .collect();
    event_raw(
        &pool,
        community,
        "huge",
        json!({"start_at": dates[0], "recurrent_dates": dates}),
        1000,
    )
    .await;
    drained(&pool).await;
    assert_pending_matches(&pool, "huge", "5,000 dates across windows").await;
    assert_eq!(pending_and_expansion(&pool, "huge").await.0.len(), 5000);
    sqlx::query("UPDATE explore.event SET duration_ms=2000 WHERE id='huge'")
        .execute(&pool)
        .await
        .unwrap();
    event(&pool, community, "behind", &[now - Duration::days(1)], 1000).await;
    for _ in 0..3 {
        sqlx::query("SELECT social.ranking_shrink_head()")
            .execute(&pool)
            .await
            .unwrap();
    }
    drained(&pool).await;
    assert_pending_matches(&pool, "huge", "after shrinking the head").await;
    assert_eq!(pending_and_expansion(&pool, "behind").await.0.len(), 1);
    let mut scan = EndedScan::default();
    let (mut credited, mut passes) = (0, 0);
    while credited < 5001 {
        passes += 1;
        assert!(passes <= 60, "5,001 occurrences in passes of at most 100");
        let got = credit(&pool, now, &mut scan).await.unwrap();
        assert!(got <= 100);
        credited += got;
    }
    assert_eq!(credit(&pool, now, &mut scan).await.unwrap(), 0);
    assert_eq!(credited, 5001);
    assert_eq!(counts(&pool, community).await, (5001, 0, 5001));
    remove(&pool, community).await;
}

/// `count` dates from `first`, `step` minutes apart and offset by `offset_s`
/// seconds, as the events service stores them.
fn minute_dates(first: NaiveDateTime, count: i64, step: i64, offset_s: i64) -> Vec<String> {
    (0..count)
        .map(|k| {
            (first + Duration::minutes(k * step) + Duration::seconds(offset_s))
                .and_utc()
                .to_rfc3339()
        })
        .collect()
}

/// An old snapshot on another connection holds the xmin horizon for the whole
/// run, so no row version can be pruned. 5,000 occurrences of one community,
/// interleaved with 50 of another, are credited 100 a pass on one session, as
/// a long-lived job session runs them (from the sixth call, with its cached
/// generic plans):
/// - no pass reaches the statement timeout (a timed-out pass credits none);
/// - each pass writes each credited community's counters once (a write per
///   credit made 100 versions of the busy row a pass, and the passes grew to
///   about 0.9 s by the end);
/// - the receipt checks read next to nothing from the receipt index, whatever
///   plan the session settles on: a probe reads only the receipt it finds,
///   and none of the verified keys has one yet (an anti-join that read the
///   community's receipts for each ordinal grew the passes the same way).
#[tokio::test]
async fn under_a_held_horizon_a_pass_writes_each_community_once() {
    let _serial = ENDED_SCAN_TESTS.lock().await;
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let now = seconds(Utc::now().naive_utc());
    let (busy, other) = (community(&pool, now).await, community(&pool, now).await);
    let first = now - Duration::days(29);
    let busy_dates = minute_dates(first, 5000, 1, 0);
    let other_dates = minute_dates(first, 50, 100, 30);
    event_raw(
        &pool,
        busy,
        "busy",
        json!({"start_at": busy_dates[0], "recurrent_dates": busy_dates}),
        1000,
    )
    .await;
    event_raw(
        &pool,
        other,
        "other",
        json!({"start_at": other_dates[0], "recurrent_dates": other_dates}),
        1000,
    )
    .await;
    drained(&pool).await;
    for statement in [
        "CREATE TABLE public.counter_writes(community_id uuid NOT NULL, xact xid8 NOT NULL)",
        "CREATE FUNCTION public.note_counter_write() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN INSERT INTO public.counter_writes VALUES (NEW.id, pg_current_xact_id()); RETURN NULL; END $$",
        "CREATE TRIGGER counter_writes AFTER UPDATE OF ranking_events_count, ranking_events_total_attendees
         ON social.communities FOR EACH ROW EXECUTE FUNCTION public.note_counter_write()",
    ] {
        sqlx::query(statement).execute(&pool).await.unwrap();
    }
    let mut snapshot = pool.begin().await.unwrap();
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *snapshot)
        .await
        .unwrap();
    sqlx::query("SELECT 1")
        .execute(&mut *snapshot)
        .await
        .unwrap();
    let session = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    // The receipt index's entries read, as this session flushes them.
    const RECEIPTS_READ: &str = "SELECT idx_tup_read FROM pg_stat_user_indexes WHERE indexrelid = 'social.community_ranking_events_pkey'::regclass";
    let receipts_read_before: i64 = sqlx::query_scalar(RECEIPTS_READ)
        .fetch_one(&session)
        .await
        .unwrap();
    let mut scan = EndedScan::default();
    let (mut credited, mut passes) = (0, 0);
    while credited < 5050 {
        passes += 1;
        assert!(passes <= 51, "5,050 occurrences in passes of 100");
        let got = credit(&session, now, &mut scan).await.unwrap();
        assert_eq!(
            got,
            100.min(5050 - credited),
            "pass {passes} credits a full batch (a timed-out pass credits none)"
        );
        credited += got;
    }
    assert_eq!(credit(&session, now, &mut scan).await.unwrap(), 0);
    let mut conn = session.acquire().await.unwrap();
    sqlx::query("SELECT pg_stat_force_next_flush()")
        .execute(&mut *conn)
        .await
        .unwrap();
    let receipts_read = sqlx::query_scalar::<_, i64>(RECEIPTS_READ)
        .fetch_one(&mut *conn)
        .await
        .unwrap()
        - receipts_read_before;
    drop(conn);
    assert!(
        receipts_read <= 100,
        "one receipt probe per ordinal, never the community's receipts: {receipts_read} entries read"
    );
    let old: bool = sqlx::query_scalar("SELECT NOT EXISTS (SELECT 1 FROM public.counter_writes)")
        .fetch_one(&mut *snapshot)
        .await
        .unwrap();
    assert!(old, "the snapshot open throughout predates every pass");
    let per_pass: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT count(*), count(DISTINCT community_id) FROM public.counter_writes GROUP BY xact",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    snapshot.rollback().await.unwrap();
    assert_eq!(per_pass.len(), passes, "every pass wrote counters");
    assert!(
        per_pass
            .iter()
            .all(|(writes, communities)| writes == communities),
        "one counter write per community a pass: {per_pass:?}"
    );
    assert!(
        per_pass
            .iter()
            .filter(|(_, communities)| *communities == 2)
            .count()
            >= 25,
        "most passes credit both communities: {per_pass:?}"
    );
    assert_eq!(counts(&pool, busy).await, (5000, 0, 5000));
    assert_eq!(counts(&pool, other).await, (50, 0, 50));
    for statement in [
        "DROP TRIGGER counter_writes ON social.communities",
        "DROP FUNCTION public.note_counter_write()",
        "DROP TABLE public.counter_writes",
    ] {
        sqlx::query(statement).execute(&pool).await.unwrap();
    }
    remove(&pool, busy).await;
    remove(&pool, other).await;
}

/// A table lock on the communities (SHARE, as a non-concurrent `CREATE
/// INDEX` in a migration holds) defers every due key, and the pass still
/// returns its cursor row: with nothing credited, the counters are not
/// written, so the pass takes no table lock it would wait for.
#[tokio::test]
async fn a_table_lock_on_the_communities_defers_the_pass_without_failing_it() {
    let _serial = ENDED_SCAN_TESTS.lock().await;
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let now = seconds(Utc::now().naive_utc());
    let community = community(&pool, now).await;
    let starts = [now - Duration::days(2), now - Duration::days(1)];
    event(&pool, community, "locked-out", &starts, 1000).await;
    drained(&pool).await;
    let mut ddl = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE social.communities IN SHARE MODE")
        .execute(&mut *ddl)
        .await
        .unwrap();
    let mut scan = EndedScan::default();
    assert_eq!(
        credit(&pool, now, &mut scan).await.unwrap(),
        0,
        "the pass returns"
    );
    assert_eq!(
        scan.deferred.len(),
        2,
        "every due key is deferred: {:?}",
        scan.deferred
    );
    let mut tx = pool.begin().await.unwrap();
    let outcomes: Vec<String> = sqlx::query_scalar(
        "SELECT outcome FROM social.ranking_credit($1, 100, '{}', NULL, NULL, 100)",
    )
    .bind(now)
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    tx.rollback().await.unwrap();
    assert_eq!(outcomes, ["deferred", "deferred", "cursor"]);
    ddl.rollback().await.unwrap();
    assert_eq!(
        credit(&pool, now, &mut EndedScan::default()).await.unwrap(),
        2
    );
    assert_eq!(counts(&pool, community).await, (2, 0, 2));
    remove(&pool, community).await;
}

/// The journal's entries, `(event, from, max)`, in order.
async fn journal(pool: &PgPool) -> Vec<(Option<String>, i32, i32)> {
    sqlx::query_as("SELECT event_id, from_ordinal, max_ordinals FROM social.community_ranking_dirty ORDER BY id")
        .fetch_all(pool)
        .await
        .unwrap()
}

/// A head entry slower than the statement timeout stops nothing: passes of
/// the real budget keep halving the drain's chunk down to one entry, the head
/// goes to the tail with half its window, and the entry behind it is drained.
/// The statement timeout here is 600 ms, so a pass's 3 s budget has room for
/// five halvings, short of the seven from 200 to one: a chunk restarted on
/// every pass never got there.
#[tokio::test]
async fn a_slow_head_is_shrunk_across_passes_and_the_journal_moves_on() {
    let _serial = ENDED_SCAN_TESTS.lock().await;
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let now = seconds(Utc::now().naive_utc());
    let community = community(&pool, now).await;
    event_raw(
        &pool,
        community,
        "wide",
        json!({"start_at": "yesterday"}),
        1000,
    )
    .await;
    sqlx::query("UPDATE explore.event SET raw=jsonb_build_object('recurrent_dates',(SELECT jsonb_agg(to_char($1::timestamp + n * interval '1 second','YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') ORDER BY n) FROM generate_series(1,200000) n)) WHERE id='wide'")
        .bind(now - Duration::days(29))
        .execute(&pool).await.unwrap();
    event(&pool, community, "behind", &[now - Duration::days(1)], 1000).await;
    // The head: 199,999 dates in one window; behind it, an ordinary event.
    sqlx::raw_sql(
        "DELETE FROM social.community_ranking_dirty; \
         INSERT INTO social.community_ranking_dirty (event_id, from_ordinal, max_ordinals) VALUES ('wide', 1, 200000); \
         INSERT INTO social.community_ranking_dirty (event_id) VALUES ('behind')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let mut scan = EndedScan::default();
    let passes = ENDED_STATEMENT_TIMEOUT
        .scope("600ms", async {
            for pass in 1..=8 {
                scan_ended(&pool, now, &mut scan).await.unwrap();
                // Drained: pending, or already credited by the same pass.
                let behind = pending_and_expansion(&pool, "behind").await.0.len()
                    + receipts(&pool, "behind:%").await.len();
                if behind == 1 {
                    return Some(pass);
                }
            }
            None
        })
        .await;
    // Pass 1 cannot reach one entry (five halvings at most), so the head took
    // longer than the timeout and the shrink path drained what was behind it.
    assert!(
        passes.is_some_and(|pass| pass >= 2),
        "the entry behind the slow head is drained from the second pass on: {passes:?} {:?}",
        journal(&pool).await
    );
    let wide: Vec<i32> = journal(&pool)
        .await
        .into_iter()
        .filter(|(e, _, _)| e.as_deref() == Some("wide"))
        .map(|(_, _, max)| max)
        .collect();
    assert!(
        wide.iter().all(|max| *max <= 100_000),
        "the slow head went back with half its window: {wide:?}"
    );
    remove(&pool, community).await;
}

/// A pass whose credit fails (here its statement timeout, waiting on a held
/// drain lock) credits nothing, and the next credits each occurrence once.
#[tokio::test]
async fn a_failed_pass_credits_nothing_and_the_next_credits_once() {
    let _serial = ENDED_SCAN_TESTS.lock().await;
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let now = seconds(Utc::now().naive_utc());
    let community = community(&pool, now).await;
    event(
        &pool,
        community,
        "retried",
        &[now - Duration::days(2)],
        1000,
    )
    .await;
    drained(&pool).await;
    let mut lock = pool.begin().await.unwrap();
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended('social.community_ranking_due', 0))",
    )
    .execute(&mut *lock)
    .await
    .unwrap();
    let mut scan = EndedScan::default();
    let failed = ENDED_STATEMENT_TIMEOUT
        .scope("200ms", credit(&pool, now, &mut scan))
        .await
        .unwrap();
    assert_eq!(failed, 0);
    assert!(receipts(&pool, "retried:%").await.is_empty());
    lock.rollback().await.unwrap();
    assert_eq!(credit(&pool, now, &mut scan).await.unwrap(), 1);
    assert_eq!(credit(&pool, now, &mut scan).await.unwrap(), 0);
    assert_eq!(counts(&pool, community).await, (1, 0, 1));
    remove(&pool, community).await;
}

/// A journal entry the drain fails on every pass (an event whose date plus
/// its duration overflows `timestamp`) holds the journal, never the credit:
/// the pass credits what is due, then returns the drain's error.
#[tokio::test]
async fn a_failing_drain_still_lets_the_pass_credit() {
    let _serial = ENDED_SCAN_TESTS.lock().await;
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let now = seconds(Utc::now().naive_utc());
    let community = community(&pool, now).await;
    event(&pool, community, "fine", &[now - Duration::days(2)], 1000).await;
    drained(&pool).await;
    event_raw(
        &pool,
        community,
        "overflow",
        json!({"start_at": "294276-12-31T23:59:59Z"}),
        1000,
    )
    .await;
    let mut scan = EndedScan::default();
    let failed = scan_ended(&pool, now, &mut scan).await.unwrap_err();
    assert!(
        format!("{failed:#}").contains("still credited 1"),
        "{failed:#}"
    );
    assert_eq!(receipts(&pool, "fine:%").await.len(), 1);
    sqlx::query("DELETE FROM explore.event WHERE id='overflow'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(scan_ended(&pool, now, &mut scan).await.unwrap(), 0);
    remove(&pool, community).await;
}

/// An edit while a long series' continuation is queued starts one chain, not
/// two: the new window 0 drops the earlier chain's queued continuation.
#[tokio::test]
async fn a_window_zero_drops_the_earlier_chains_continuations() {
    let _serial = ENDED_SCAN_TESTS.lock().await;
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let now = seconds(Utc::now().naive_utc());
    let community = community(&pool, now).await;
    drained(&pool).await;
    let starts: Vec<_> = (0..10_000)
        .map(|k| now - Duration::days(20) + Duration::minutes(k))
        .collect();
    event(&pool, community, "chained", &starts, 1000).await;
    let drain_one = || async {
        sqlx::query("SELECT social.ranking_drain(1)")
            .execute(&pool)
            .await
            .unwrap();
    };
    let continuations = || async {
        journal(&pool)
            .await
            .into_iter()
            .filter(|(e, from, _)| e.as_deref() == Some("chained") && *from > 0)
            .count()
    };
    drain_one().await;
    assert_eq!(continuations().await, 1, "window 0 queued its continuation");
    sqlx::query("UPDATE explore.event SET duration_ms=2000 WHERE id='chained'")
        .execute(&pool)
        .await
        .unwrap();
    drain_one().await;
    assert_eq!(continuations().await, 1, "the old chain went on");
    drain_one().await;
    assert_eq!(
        continuations().await,
        1,
        "the edit's window 0 dropped the old chain's continuation"
    );
    assert_pending_matches(&pool, "chained", "one chain to the end").await;
    remove(&pool, community).await;
}

/// A shrunk window 0 (under 1,000 ordinals, run in the drain's loop) and an
/// earlier chain's continuation of the same event claimed by the same batch:
/// the continuation is skipped, so one chain goes on, not two.
#[tokio::test]
async fn a_batch_skips_an_earlier_chains_continuation_after_a_window_zero() {
    let _serial = ENDED_SCAN_TESTS.lock().await;
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let now = seconds(Utc::now().naive_utc());
    let community = community(&pool, now).await;
    let starts: Vec<_> = (0..10_000)
        .map(|k| now - Duration::days(20) + Duration::minutes(k))
        .collect();
    event(&pool, community, "batched", &starts, 1000).await;
    drained(&pool).await;
    sqlx::raw_sql(
        "INSERT INTO social.community_ranking_dirty (event_id, from_ordinal, max_ordinals) VALUES ('batched', 0, 500); \
         INSERT INTO social.community_ranking_dirty (event_id, from_ordinal, max_ordinals) VALUES ('batched', 2000, 1000)",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("SELECT social.ranking_drain(10)")
        .execute(&pool)
        .await
        .unwrap();
    let chains: Vec<(i32, i32)> = journal(&pool)
        .await
        .into_iter()
        .filter(|(e, from, _)| e.as_deref() == Some("batched") && *from > 0)
        .map(|(_, from, max)| (from, max))
        .collect();
    assert_eq!(chains.len(), 1, "one chain: {chains:?}");
    assert_eq!(chains[0].0, 500, "the window 0's continuation: {chains:?}");
    assert_pending_matches(&pool, "batched", "one chain to the end").await;
    remove(&pool, community).await;
}

/// A deleted community takes its live rows with it, so none holds a slot of
/// the live page afterwards.
#[tokio::test]
async fn a_deleted_community_leaves_no_live_rows() {
    let _serial = ENDED_SCAN_TESTS.lock().await;
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let now = seconds(Utc::now().naive_utc());
    let community = community(&pool, now).await;
    event_raw(
        &pool,
        community,
        "relative",
        json!({"start_at": "yesterday"}),
        1000,
    )
    .await;
    drained(&pool).await;
    let live = || async {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM social.community_ranking_live")
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    assert_eq!(live().await, 1);
    sqlx::query("DELETE FROM social.communities WHERE id=$1")
        .bind(community)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(live().await, 0);
    remove(&pool, community).await;
}

/// Stored and live credits share one cap of 100 with a held community; a
/// live credit removes the pending row of the same key, even behind a
/// prefix of 400 stale pending rows.
#[tokio::test]
async fn stored_and_live_credits_share_the_cap_and_a_live_credit_clears_its_pending_row() {
    let _serial = ENDED_SCAN_TESTS.lock().await;
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let now = seconds(Utc::now().naive_utc());
    let (held, stored, live) = (
        community(&pool, now).await,
        community(&pool, now).await,
        community(&pool, now).await,
    );
    for k in 0..80 {
        event(
            &pool,
            stored,
            &format!("s{k:02}"),
            &[now - Duration::days(2) + Duration::minutes(k)],
            1000,
        )
        .await;
        event_raw(
            &pool,
            if k < 79 { live } else { held },
            &format!("l{k:02}"),
            json!({"start_at": "yesterday"}),
            1000 + k,
        )
        .await;
    }
    sqlx::query("INSERT INTO explore.event_attendance_local(event_id,signer,action) SELECT 's00','0x'||lpad(to_hex(i),40,'0'),'going' FROM generate_series(1,1500) i")
        .execute(&pool).await.unwrap();
    drained(&pool).await;
    let lock = held_lock(&pool, held).await;
    let mut scan = EndedScan::default();
    let p1 = credit(&pool, now, &mut scan).await.unwrap();
    let p2 = credit(&pool, now, &mut scan).await.unwrap();
    assert_eq!((p1, p2), (100, 59));
    lock.commit().await.unwrap();
    assert_eq!(
        credit(&pool, now, &mut scan).await.unwrap(),
        1,
        "the held live event after release"
    );
    assert_eq!(credit(&pool, now, &mut scan).await.unwrap(), 0);
    assert_eq!(
        counts(&pool, stored).await,
        (80, 1000, 80),
        "attendance is capped at 1,000 per occurrence"
    );
    // A key named by a stored and a live date, behind 400 stale pending rows.
    let dup = community(&pool, now).await;
    sqlx::query("UPDATE social.communities SET ranking_tracking_since='2020-01-01' WHERE id=$1")
        .bind(dup)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO explore.event(id,name,start_at,finish_at,duration_ms,approved,community_id,raw,origin) SELECT 'early-'||i,'x',$1,$2,1000,true,$3,jsonb_build_object('start_at','2025-01-01'),'local' FROM generate_series(1,400) i")
        .bind(now - Duration::days(1)).bind(now + Duration::days(1)).bind(dup.to_string()).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO explore.event(id,name,start_at,finish_at,duration_ms,approved,community_id,raw,origin) SELECT 'dup-'||i,'x',$1,$2,1000,true,$3,jsonb_build_object('recurrent_dates',jsonb_build_array('yesterday',(timezone('UTC', now())::date-1)::text)),'local' FROM generate_series(1,100) i")
        .bind(now - Duration::days(1)).bind(now + Duration::days(1)).bind(dup.to_string()).execute(&pool).await.unwrap();
    drained(&pool).await;
    sqlx::query("UPDATE explore.event SET approved=false WHERE id LIKE 'early-%'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        credit(&pool, now, &mut EndedScan::default()).await.unwrap(),
        100
    );
    drained(&pool).await;
    let receipted: i64 = sqlx::query_scalar("SELECT count(*) FROM social.community_ranking_due d WHERE EXISTS (SELECT 1 FROM social.community_ranking_events r WHERE r.event_key=d.event_key AND r.community_id=d.community_id AND r.kind='event')")
        .fetch_one(&pool).await.unwrap();
    assert_eq!(receipted, 0, "no receipted pending row is left");
    assert_eq!(counts(&pool, dup).await.0, 100);
    for c in [held, stored, live, dup] {
        remove(&pool, c).await;
    }
}

/// A large live set: 150,000 equal relative dates are one candidate, 150,000
/// distinct ones never keep an independent event from the first batch, and
/// every distinct due value is eventually credited, once.
#[tokio::test]
async fn a_large_live_set_is_paged_and_eventually_served() {
    let _serial = ENDED_SCAN_TESTS.lock().await;
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let now = seconds(Utc::now().naive_utc());
    let community = community(&pool, now).await;
    event(
        &pool,
        community,
        "stored-independent",
        &[now - Duration::days(20)],
        1000,
    )
    .await;
    event_raw(
        &pool,
        community,
        "equal",
        json!({"start_at": "yesterday"}),
        1000,
    )
    .await;
    sqlx::query("UPDATE explore.event SET raw=jsonb_build_object('recurrent_dates',(SELECT jsonb_agg('yesterday'::text) FROM generate_series(1,150000))) WHERE id='equal'")
        .execute(&pool).await.unwrap();
    drained(&pool).await;
    let live: i64 = sqlx::query_scalar("SELECT count(*) FROM social.community_ranking_live")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(live, 1);
    assert_eq!(
        credit(&pool, now, &mut EndedScan::default()).await.unwrap(),
        2
    );
    event(
        &pool,
        community,
        "stored-later",
        &[now - Duration::days(19)],
        1000,
    )
    .await;
    event_raw(
        &pool,
        community,
        "distinct",
        json!({"start_at": "yesterday"}),
        1000,
    )
    .await;
    sqlx::query("UPDATE explore.event SET raw=jsonb_build_object('recurrent_dates',(SELECT jsonb_agg('yesterday ' || to_char(time '00:00' + n * interval '1 second','HH24:MI:SS') ORDER BY n) FROM generate_series(1,20000) n)) WHERE id='distinct'")
        .execute(&pool).await.unwrap();
    drained(&pool).await;
    let mut scan = EndedScan::default();
    assert_eq!(credit(&pool, now, &mut scan).await.unwrap(), 100);
    assert_eq!(
        receipts(&pool, "stored-later:%").await.len(),
        1,
        "the independent event goes in the first batch"
    );
    // The 100th live key of the first pass lost the cap to the stored event:
    // the cursor has passed it, so it is credited on the next cycle (as the
    // scan this replaced credited at most 100 a pass).
    let (mut credited, mut passes) = (100, 1);
    while credited < 20001 {
        passes += 1;
        assert!(
            passes <= 210,
            "every value within a cycle of the cursor and a pass"
        );
        let got = credit(&pool, now, &mut scan).await.unwrap();
        assert!(got <= 100);
        credited += got;
    }
    assert_eq!(credit(&pool, now, &mut scan).await.unwrap(), 0);
    assert_eq!(receipts(&pool, "distinct:%").await.len(), 20000);
    assert_eq!(counts(&pool, community).await.0, 20003);
    remove(&pool, community).await;
}

/// A held community costs the live page its keys, never a scan: under
/// 150,000 held values of one event, or 350 held events, the credit call
/// reads a bounded number of buffers, the next community's key and an
/// independent stored event are credited within a few passes, and the held
/// keys are credited after the release, each once.
#[tokio::test]
async fn a_held_community_costs_the_live_page_only_its_keys() {
    let _serial = ENDED_SCAN_TESTS.lock().await;
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let now = seconds(Utc::now().naive_utc());
    let (held, free) = (community(&pool, now).await, community(&pool, now).await);
    event_raw(
        &pool,
        held,
        "a-locked",
        json!({"start_at": "yesterday"}),
        1000,
    )
    .await;
    sqlx::query("UPDATE explore.event SET raw=jsonb_build_object('recurrent_dates',(SELECT jsonb_agg('yesterday ' || to_char(time '00:00' + n * interval '1 millisecond','HH24:MI:SS.MS') ORDER BY n) FROM generate_series(1,150000) n)) WHERE id='a-locked'")
        .execute(&pool).await.unwrap();
    event_raw(
        &pool,
        free,
        "b-live",
        json!({"start_at": "yesterday"}),
        1000,
    )
    .await;
    event(
        &pool,
        free,
        "independent",
        &[now - Duration::days(20)],
        1000,
    )
    .await;
    drained(&pool).await;
    sqlx::query("ANALYZE social.community_ranking_live")
        .execute(&pool)
        .await
        .unwrap();
    let lock = held_lock(&pool, held).await;
    let buffers = credit_buffers(&pool, now).await;
    assert!(
        buffers < 1000,
        "the warm credit call under the held community read {buffers} buffers"
    );
    let mut scan = EndedScan::default();
    assert_eq!(credit(&pool, now, &mut scan).await.unwrap(), 1);
    assert_eq!(receipts(&pool, "independent:%").await.len(), 1);
    assert_eq!(
        scan.live_after
            .as_ref()
            .map(|(e, v)| (e.as_str(), v.as_str())),
        Some(("a-locked", "yesterday 00:02:30.000"))
    );
    assert_eq!(credit(&pool, now, &mut scan).await.unwrap(), 1);
    assert_eq!(receipts(&pool, "b-live:%").await.len(), 1);
    lock.commit().await.unwrap();
    assert_eq!(
        credit(&pool, now, &mut scan).await.unwrap(),
        99,
        "the held keys come back on the wrap"
    );
    sqlx::query("DELETE FROM explore.event WHERE id IN ('a-locked','b-live','independent')")
        .execute(&pool)
        .await
        .unwrap();
    drained(&pool).await;
    // 350 small held events: the event skip does not help, the page bound does.
    sqlx::query("INSERT INTO explore.event(id,name,start_at,finish_at,duration_ms,approved,community_id,raw,origin) SELECT 'held-'||lpad(i::text,3,'0'),'x',$1,$2,1000,true,$3,jsonb_build_object('start_at','yesterday'),'local' FROM generate_series(1,350) i")
        .bind(now - Duration::days(1)).bind(now + Duration::days(1)).bind(held.to_string()).execute(&pool).await.unwrap();
    event_raw(
        &pool,
        free,
        "zz-free",
        json!({"start_at": "yesterday"}),
        1000,
    )
    .await;
    drained(&pool).await;
    let lock = held_lock(&pool, held).await;
    let mut scan = EndedScan::default();
    let mut passes = 0;
    while receipts(&pool, "zz-free:%").await.is_empty() {
        passes += 1;
        assert!(passes <= 4, "the free key is reached in four passes of 100");
        credit(&pool, now, &mut scan).await.unwrap();
    }
    lock.commit().await.unwrap();
    for _ in 0..6 {
        credit(&pool, now, &mut scan).await.unwrap();
    }
    assert_eq!(receipts(&pool, "held-%").await.len(), 350);
    assert_eq!(counts(&pool, held).await.0, 99 + 350);
    remove(&pool, held).await;
    remove(&pool, free).await;
}

/// The job's pass: a drain then one credit, the live cursor and deferrals
/// carried across passes.
#[tokio::test]
async fn a_pass_drains_then_credits() {
    let _serial = ENDED_SCAN_TESTS.lock().await;
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let now = seconds(Utc::now().naive_utc());
    let community = community(&pool, now).await;
    event(
        &pool,
        community,
        "pass",
        &[now - Duration::days(1), now - Duration::hours(1)],
        1000,
    )
    .await;
    event_raw(
        &pool,
        community,
        "pass-live",
        json!({"start_at": "yesterday"}),
        1000,
    )
    .await;
    let mut scan = EndedScan::default();
    assert_eq!(scan_ended(&pool, now, &mut scan).await.unwrap(), 3);
    assert_eq!(scan_ended(&pool, now, &mut scan).await.unwrap(), 0);
    assert_eq!(counts(&pool, community).await, (3, 0, 3));
    remove(&pool, community).await;
}

#[tokio::test]
async fn hourly_ranking_retry_only_visits_failed_ids_and_daily_refresh_still_runs() {
    let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
        return;
    };
    let now = Utc::now().naive_utc();
    sqlx::query("INSERT INTO social.communities(id,name,owner_address,ranking_score)
       SELECT lpad(to_hex(i),32,'0')::uuid,'test', '0x'||repeat('a',40),-1 FROM generate_series(1,101) i").execute(&pool).await.unwrap();
    sqlx::raw_sql("CREATE FUNCTION social.fail_one_rank() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN IF NEW.id='00000000-0000-0000-0000-000000000001' THEN RAISE EXCEPTION 'busy'; END IF; RETURN NEW; END; $$;
        CREATE TRIGGER reject_one BEFORE UPDATE OF ranking_score ON social.communities FOR EACH ROW EXECUTE FUNCTION social.fail_one_rank()").execute(&pool).await.unwrap();
    let mut schedule = RankingSchedule::default();
    assert!(schedule.run(&pool, now).await.is_err());
    assert_eq!(schedule.failed.len(), 100);
    let last = Uuid::from_u128(101);
    sqlx::query("UPDATE social.communities SET ranking_score=-2 WHERE id=$1")
        .bind(last)
        .execute(&pool)
        .await
        .unwrap();
    assert!(schedule.run(&pool, now + Duration::hours(1)).await.is_err());
    assert_eq!(schedule.failed, [Uuid::from_u128(1)].into_iter().collect());
    assert_eq!(
        sqlx::query_scalar::<_, f32>("SELECT ranking_score FROM social.communities WHERE id=$1")
            .bind(last)
            .fetch_one(&pool)
            .await
            .unwrap(),
        -2.0
    );
    sqlx::query("DROP TRIGGER reject_one ON social.communities")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        schedule.run(&pool, now + Duration::hours(2)).await.unwrap(),
        1
    );
    assert_eq!(
        schedule.run(&pool, now + Duration::hours(3)).await.unwrap(),
        0
    );
    assert_eq!(
        schedule.run(&pool, now + Duration::days(1)).await.unwrap(),
        101
    );
}
