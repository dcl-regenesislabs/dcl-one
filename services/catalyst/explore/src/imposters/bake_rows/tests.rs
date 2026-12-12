use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::*;

const REALM: &str = "main";

fn tile(x: i32) -> TileKey {
    TileKey::new(0, x, 7).unwrap()
}

fn policy() -> Policy {
    Policy {
        cooldown: Duration::from_secs(600),
        max_failures: 2,
        refusal: Duration::from_secs(86_400),
        lease: Duration::from_secs(2100),
        realm_retry: Duration::from_secs(60),
        poll: Duration::from_millis(20),
    }
}

/// What every store of the queue keeps, across two handles on it (two
/// replicas): a tile is queued once, claimed once, fenced by its claim,
/// rested, queued again past its rest with its failures kept, and counted
/// against the depth while queued or baking.
async fn queue_contract(a: &dyn BakeRows, b: &dyn BakeRows) {
    let lease = Duration::from_secs(600);
    assert!(a.enqueue(REALM, tile(1), false, 2).await.unwrap().queued());
    assert!(
        !b.enqueue(REALM, tile(1), false, 2).await.unwrap().queued(),
        "a tile once"
    );
    assert!(b.enqueue(REALM, tile(2), false, 2).await.unwrap().queued());
    assert_eq!(
        a.enqueue(REALM, tile(3), false, 2).await.unwrap(),
        Enqueued::Full,
        "the depth"
    );
    assert_eq!(
        b.enqueue(REALM, tile(1), false, 2).await.unwrap(),
        Enqueued::Present,
        "a tile's own row is told before the depth"
    );
    assert!(a.claim("other", lease).await.unwrap().is_none());
    assert!(
        a.enqueue("other", tile(3), false, 1)
            .await
            .unwrap()
            .queued(),
        "each realm has its own depth"
    );
    assert_eq!(
        a.enqueue("other", tile(4), false, 1).await.unwrap(),
        Enqueued::Full
    );

    let first = a.claim(REALM, lease).await.unwrap().unwrap();
    assert_eq!((first.tile, first.failures), (tile(1), 0));
    assert!(first.claims > 0, "0 is a row never claimed");
    let snapshot = b.snapshot(REALM, 2).await.unwrap();
    assert_eq!(
        (snapshot.queued, snapshot.baking),
        (vec![tile(2)], vec![tile(1)])
    );
    assert!(
        !b.enqueue(REALM, tile(3), false, 2).await.unwrap().queued(),
        "a baking row counts against the depth"
    );
    assert!(!b.enqueue(REALM, tile(1), false, 2).await.unwrap().queued());
    assert_eq!(a.reclaim(&policy()).await.unwrap(), 0, "the claim is live");

    // A failed bake rests with its count; the tile is not queued before its time.
    assert!(
        a.rest(
            REALM,
            &first,
            1,
            Duration::from_secs(600),
            Some("bake failed")
        )
        .await
        .unwrap()
    );
    assert!(
        !a.rest(REALM, &first, 0, Duration::ZERO, None)
            .await
            .unwrap(),
        "a second finish of one claim writes nothing"
    );
    assert!(!a.release(REALM, &first, Duration::ZERO).await.unwrap());
    let Enqueued::Resting(rest) = b.enqueue(REALM, tile(1), false, 2).await.unwrap() else {
        panic!("resting before its time");
    };
    assert!(
        rest > Duration::from_secs(590) && rest <= Duration::from_secs(600),
        "{rest:?}"
    );
    assert!(
        b.enqueue(REALM, tile(3), false, 2).await.unwrap().queued(),
        "a slot is free"
    );

    // Given back, a tile keeps its place and its failures, and waits.
    let second = b.claim(REALM, lease).await.unwrap().unwrap();
    assert_eq!(second.tile, tile(2));
    assert!(
        b.release(REALM, &second, Duration::from_secs(60))
            .await
            .unwrap()
    );
    let third = a.claim(REALM, lease).await.unwrap().unwrap();
    assert_eq!(third.tile, tile(3), "the released tile is not due yet");
    assert!(a.claim(REALM, lease).await.unwrap().is_none());
    assert!(a.release(REALM, &third, Duration::ZERO).await.unwrap());
    let again = b.claim(REALM, lease).await.unwrap().unwrap();
    assert_eq!(again.tile, tile(3));
    assert!(again.claims > third.claims, "a claim no claim had before");
    assert!(
        !a.rest(REALM, &third, 0, Duration::ZERO, None)
            .await
            .unwrap(),
        "the earlier claim of the row is fenced"
    );
    assert!(
        b.rest(REALM, &again, 0, Duration::ZERO, None)
            .await
            .unwrap()
    );
    assert!(
        b.enqueue(REALM, tile(3), false, 2).await.unwrap().queued(),
        "a rested tile past its time is queued again"
    );
}

/// An expired claim is rested as a failed bake on any handle, refused at
/// the failure limit, and the dead baker's late writes change nothing.
async fn expiry_contract(a: &dyn BakeRows, b: &dyn BakeRows) {
    let mut policy = policy();
    policy.cooldown = Duration::ZERO;
    assert!(a.enqueue(REALM, tile(4), false, 1).await.unwrap().queued());
    let dead = a.claim(REALM, Duration::ZERO).await.unwrap().unwrap();
    assert!(
        b.claim(REALM, Duration::ZERO).await.unwrap().is_none(),
        "a baking row is not claimable, expired or not"
    );
    assert_eq!(b.reclaim(&policy).await.unwrap(), 1);
    assert_eq!(b.reclaim(&policy).await.unwrap(), 0);
    assert!(
        !a.rest(REALM, &dead, 0, Duration::ZERO, None).await.unwrap(),
        "a reclaimed bake's finish writes nothing"
    );
    assert!(!a.release(REALM, &dead, Duration::ZERO).await.unwrap());
    assert!(
        b.snapshot(REALM, 2).await.unwrap().refused.is_empty(),
        "one failure is below the limit"
    );

    // Past its cooldown the tile is queued again with its failure kept.
    assert!(b.enqueue(REALM, tile(4), false, 1).await.unwrap().queued());
    let retry = b.claim(REALM, Duration::ZERO).await.unwrap().unwrap();
    assert_eq!(retry.failures, 1);
    assert!(retry.claims > dead.claims);
    assert_eq!(a.reclaim(&policy).await.unwrap(), 1);
    let snapshot = a.snapshot(REALM, 2).await.unwrap();
    assert_eq!(
        (snapshot.queued.len(), snapshot.baking.len()),
        (0, 0),
        "{snapshot:?}"
    );
    let [refused] = snapshot.refused.as_slice() else {
        panic!("{snapshot:?}");
    };
    assert_eq!((refused.tile, refused.failures), (tile(4), 2));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    assert!(
        refused.until > now + 86_000 && refused.until < now + 87_000,
        "{refused:?} at {now}"
    );
    assert!(
        matches!(a.enqueue(REALM, tile(4), false, 1).await.unwrap(), Enqueued::Resting(rest) if rest > Duration::from_secs(86_000)),
        "refused"
    );
    assert!(
        a.enqueue(REALM, tile(5), false, 1).await.unwrap().queued(),
        "the slot is free"
    );
}

/// An enqueue that waits out [`Enqueued::Busy`]: an enqueue that ends
/// without a commit releases the realm's lock only when its connection is
/// next used.
async fn ask(rows: &dyn BakeRows, tile: TileKey, rebake: bool, depth: usize) -> Enqueued {
    for _ in 0..200 {
        match rows.enqueue(REALM, tile, rebake, depth).await.unwrap() {
            Enqueued::Busy => tokio::time::sleep(Duration::from_millis(10)).await,
            done => return done,
        }
    }
    panic!("the realm's enqueue lock stayed busy");
}

/// Tiles never baked come before rebakes: rebakes are claimed only when no
/// tile never baked is due, fill at most the depth, and never keep a tile
/// never baked from being queued, however many are asked for.
async fn class_contract(a: &dyn BakeRows, b: &dyn BakeRows) {
    let lease = Duration::from_secs(600);
    // Nothing never baked waits: rebakes are queued and claimed.
    assert!(ask(a, tile(10), true, 2).await.queued());
    assert!(ask(b, tile(11), true, 2).await.queued());
    assert_eq!(
        ask(a, tile(12), true, 2).await,
        Enqueued::Full,
        "rebakes fill the depth"
    );
    let snapshot = a.snapshot(REALM, 2).await.unwrap();
    assert_eq!(snapshot.queued, vec![tile(10), tile(11)]);
    assert_eq!(snapshot.rebakes, vec![tile(10), tile(11)]);
    let rebake = a.claim(REALM, lease).await.unwrap().unwrap();
    assert_eq!(
        rebake.tile,
        tile(10),
        "a rebake when nothing never baked waits"
    );

    // A flood of rebakes is refused while the queue holds rebakes; a tile
    // never baked is queued past them and claimed before the older rebake.
    for x in 100..164 {
        let rows = if x % 2 == 0 { a } else { b };
        assert_eq!(
            ask(rows, tile(x), true, 2).await,
            Enqueued::Full,
            "rebake {x}"
        );
    }
    assert!(ask(b, tile(20), false, 2).await.queued());
    let snapshot = b.snapshot(REALM, 2).await.unwrap();
    assert_eq!(snapshot.queued, vec![tile(20), tile(11)], "claim order");
    assert_eq!(snapshot.rebakes, vec![tile(11)]);
    assert_eq!(snapshot.baking, vec![tile(10)]);
    let next = b.claim(REALM, lease).await.unwrap().unwrap();
    assert_eq!(next.tile, tile(20), "the tile never baked goes first");

    // Never-baked rows have a depth of their own.
    assert!(ask(a, tile(21), false, 2).await.queued());
    assert_eq!(
        ask(a, tile(22), false, 2).await,
        Enqueued::Full,
        "two tiles never baked are open"
    );
    assert!(a.rest(REALM, &next, 0, Duration::ZERO, None).await.unwrap());
    assert_eq!(a.claim(REALM, lease).await.unwrap().unwrap().tile, tile(21));
    assert_eq!(
        a.claim(REALM, lease).await.unwrap().unwrap().tile,
        tile(11),
        "the rebake once no tile never baked waits"
    );
    assert!(a.claim(REALM, lease).await.unwrap().is_none());

    // A rested row is queued again in the class its new ask reads.
    assert!(ask(b, tile(20), true, 9).await.queued());
    assert_eq!(b.snapshot(REALM, 2).await.unwrap().rebakes, vec![tile(20)]);
}

#[tokio::test]
async fn the_memory_rows_keep_the_queue_contracts() {
    let rows = MemoryBakeRows::shared();
    queue_contract(&*rows, &*rows).await;
    let rows = MemoryBakeRows::shared();
    expiry_contract(&*rows, &*rows).await;
    let rows = MemoryBakeRows::shared();
    class_contract(&*rows, &*rows).await;
}

/// Two pools standing for two replicas on one database.
async fn two_replicas() -> Option<(sqlx::PgPool, PgBakeRows, PgBakeRows)> {
    let Some(pool) = crate::db::scratch::isolated_pool(8).await else {
        eprintln!("skipping: CATALYST_TEST_DATABASE_URL not set");
        return None;
    };
    let other = sqlx::postgres::PgPoolOptions::new()
        .max_connections(8)
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    Some((pool.clone(), PgBakeRows::new(pool), PgBakeRows::new(other)))
}

type Stored = (String, i32, i64, Option<String>);

async fn stored(pool: &sqlx::PgPool, x: i32) -> Option<Stored> {
    sqlx::query_as(
        "SELECT status, failures, claims, last_error FROM ops.imposter_bakes \
         WHERE realm = $1 AND level = 0 AND x = $2 AND y = 7",
    )
    .bind(REALM)
    .bind(x)
    .fetch_optional(pool)
    .await
    .unwrap()
}

/// Moves a row's times into the past, as waiting would.
async fn backdate(pool: &sqlx::PgPool, x: i32, secs: f64) {
    let moved = sqlx::query(
        "UPDATE ops.imposter_bakes \
            SET not_before = not_before - make_interval(secs => $2), \
                queued_at = queued_at - make_interval(secs => $2) \
          WHERE realm = $1 AND level = 0 AND x = $3 AND y = 7",
    )
    .bind(REALM)
    .bind(secs)
    .bind(x)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(moved.rows_affected(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_postgres_rows_keep_the_queue_contracts_across_two_pools() {
    let Some((pool, a, b)) = two_replicas().await else {
        return;
    };
    queue_contract(&a, &b).await;
    let (status, failures, claims, error) = stored(&pool, 1).await.unwrap();
    assert_eq!((status.as_str(), failures), ("resting", 1));
    assert!(claims > 0);
    assert_eq!(error.as_deref(), Some("bake failed"));
    sqlx::query("DELETE FROM ops.imposter_bakes")
        .execute(&pool)
        .await
        .unwrap();
    expiry_contract(&a, &b).await;
    let (status, failures, later, error) = stored(&pool, 4).await.unwrap();
    assert_eq!((status.as_str(), failures), ("resting", 2));
    assert!(
        later > claims,
        "the claims of a deleted row are not given again"
    );
    assert_eq!(error.as_deref(), Some("its baker died during the bake"));
    sqlx::query("DELETE FROM ops.imposter_bakes")
        .execute(&pool)
        .await
        .unwrap();
    class_contract(&a, &b).await;
    let classes: Vec<(i32, bool)> =
        sqlx::query_as("SELECT x, rebake FROM ops.imposter_bakes WHERE realm = $1 ORDER BY x")
            .bind(REALM)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        classes,
        [(10, true), (11, true), (20, true), (21, false)],
        "each row keeps the class it was queued with"
    );

    // The table's own bounds, whatever a writer checked.
    for (column, value, check) in [
        ("status", "'done'", "imposter_bakes_status_check"),
        ("level", "6", "imposter_bakes_level_check"),
        ("failures", "-1", "imposter_bakes_failures_check"),
        ("realm", "''", "imposter_bakes_realm_check"),
    ] {
        let refused = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE ops.imposter_bakes SET {column} = {value}"
        )))
        .execute(&pool)
        .await
        .unwrap_err();
        assert!(refused.to_string().contains(check), "{refused}");
    }
}

/// Bakers on two pools claiming at once take one queued tile exactly once,
/// round after round, and the loser's late writes change nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn of_two_bakers_claiming_one_tile_exactly_one_takes_it() {
    let Some((pool, a, b)) = two_replicas().await else {
        return;
    };
    let (a, b) = (Arc::new(a), Arc::new(b));
    let mut last = 0;
    for round in 1..=30 {
        assert!(
            a.enqueue(REALM, tile(1), false, 1).await.unwrap().queued(),
            "round {round}"
        );
        let claim = |rows: Arc<PgBakeRows>| {
            tokio::spawn(async move { rows.claim(REALM, Duration::from_secs(600)).await.unwrap() })
        };
        let (first, second) = (claim(a.clone()), claim(b.clone()));
        let claims = [first.await.unwrap(), second.await.unwrap()];
        let [claimed] = claims.iter().flatten().collect::<Vec<_>>()[..] else {
            panic!("round {round}: {claims:?}");
        };
        assert_eq!(claimed.tile, tile(1));
        assert!(claimed.claims > last, "round {round}");
        let stale = Claim {
            claims: last,
            ..*claimed
        };
        last = claimed.claims;
        assert!(
            !b.rest(REALM, &stale, 9, Duration::ZERO, None)
                .await
                .unwrap()
        );
        assert!(
            a.rest(REALM, claimed, 0, Duration::ZERO, None)
                .await
                .unwrap()
        );
    }
    assert_eq!(
        stored(&pool, 1).await.unwrap(),
        ("resting".to_string(), 0, last, None)
    );
}

/// A claim whose baker's process is gone (its pool closed mid-bake) stays
/// unclaimable and keeps its slot until it expires; then any replica rests
/// it as a failed bake, and the tile is refused at the limit.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bake_whose_baker_died_is_reclaimed_at_its_expiry_and_counted() {
    let Some((pool, _a, b)) = two_replicas().await else {
        return;
    };
    let dying = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    let baker = PgBakeRows::new(dying.clone());
    let mut policy = policy();
    policy.max_failures = 1;
    assert!(b.enqueue(REALM, tile(1), false, 1).await.unwrap().queued());
    let claim = baker.claim(REALM, policy.lease).await.unwrap().unwrap();
    dying.close().await;
    assert!(
        baker
            .rest(REALM, &claim, 0, Duration::ZERO, None)
            .await
            .is_err()
    );

    assert_eq!(
        b.reclaim(&policy).await.unwrap(),
        0,
        "not before its expiry"
    );
    assert!(b.claim(REALM, policy.lease).await.unwrap().is_none());
    assert!(!b.enqueue(REALM, tile(1), false, 1).await.unwrap().queued());
    assert!(
        !b.enqueue(REALM, tile(2), false, 1).await.unwrap().queued(),
        "the dead baker's row holds its slot until it expires"
    );
    assert_eq!(stored(&pool, 1).await.unwrap().0, "baking");

    backdate(&pool, 1, policy.lease.as_secs_f64() + 1.0).await;
    assert_eq!(b.reclaim(&policy).await.unwrap(), 1);
    let (status, failures, claims, error) = stored(&pool, 1).await.unwrap();
    assert_eq!(
        (status.as_str(), failures, claims),
        ("resting", 1, claim.claims)
    );
    assert_eq!(error.as_deref(), Some("its baker died during the bake"));
    let refused = b.snapshot(REALM, 1).await.unwrap().refused;
    assert_eq!(refused.len(), 1, "refused at the limit: {refused:?}");
    assert!(!b.enqueue(REALM, tile(1), false, 1).await.unwrap().queued());
    assert!(
        b.enqueue(REALM, tile(2), false, 1).await.unwrap().queued(),
        "its slot is free"
    );

    // The refusal ends: the next miss queues the tile with its failures.
    backdate(&pool, 1, policy.refusal.as_secs_f64() + 1.0).await;
    sqlx::query("DELETE FROM ops.imposter_bakes WHERE x = 2")
        .execute(&pool)
        .await
        .unwrap();
    assert!(b.enqueue(REALM, tile(1), false, 1).await.unwrap().queued());
    assert_eq!(
        stored(&pool, 1).await.unwrap(),
        (
            "queued".to_string(),
            1,
            claim.claims,
            Some("its baker died during the bake".to_string())
        )
    );
}

/// A resting row suppresses its tile on every replica until its time, and
/// only then is it queued again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cooldown_row_suppresses_the_tile_on_every_replica() {
    let Some((pool, a, b)) = two_replicas().await else {
        return;
    };
    assert!(a.enqueue(REALM, tile(1), false, 2).await.unwrap().queued());
    let claim = a
        .claim(REALM, Duration::from_secs(600))
        .await
        .unwrap()
        .unwrap();
    assert!(
        a.rest(REALM, &claim, 0, Duration::from_secs(600), None)
            .await
            .unwrap()
    );
    for rows in [&a, &b] {
        assert!(
            !rows
                .enqueue(REALM, tile(1), false, 2)
                .await
                .unwrap()
                .queued()
        );
        assert!(
            rows.claim(REALM, Duration::from_secs(600))
                .await
                .unwrap()
                .is_none()
        );
    }
    backdate(&pool, 1, 540.0).await;
    assert!(
        !b.enqueue(REALM, tile(1), false, 2).await.unwrap().queued(),
        "a minute early"
    );
    backdate(&pool, 1, 61.0).await;
    assert!(b.enqueue(REALM, tile(1), false, 2).await.unwrap().queued());
    assert_eq!(stored(&pool, 1).await.unwrap().0, "queued");
}

/// Replicas enqueueing different tiles at once never pass the depth, and
/// the queue fills to it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_depth_holds_across_replicas_enqueueing_at_once() {
    let Some((pool, a, b)) = two_replicas().await else {
        return;
    };
    let (a, b) = (Arc::new(a), Arc::new(b));
    let open = || async {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM ops.imposter_bakes WHERE status IN ('queued', 'baking')",
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    for round in 0..10 {
        let asks: Vec<_> = (0..16)
            .map(|i| {
                let rows = if i % 2 == 0 { a.clone() } else { b.clone() };
                tokio::spawn(async move {
                    rows.enqueue(REALM, tile(round * 16 + i), false, 2)
                        .await
                        .unwrap()
                        .queued()
                })
            })
            .collect();
        let mut queued = 0;
        for ask in asks {
            queued += i64::from(ask.await.unwrap());
        }
        let open = open().await;
        assert!((1..=2).contains(&open), "round {round}: {open} open");
        assert_eq!(queued, open, "round {round}");
        sqlx::query("DELETE FROM ops.imposter_bakes")
            .execute(&pool)
            .await
            .unwrap();
    }
    // One at a time the queue fills to the depth, and a claim keeps its slot.
    assert!(a.enqueue(REALM, tile(1), false, 2).await.unwrap().queued());
    assert!(b.enqueue(REALM, tile(2), false, 2).await.unwrap().queued());
    assert!(!a.enqueue(REALM, tile(3), false, 2).await.unwrap().queued());
    b.claim(REALM, Duration::from_secs(600))
        .await
        .unwrap()
        .unwrap();
    assert!(!a.enqueue(REALM, tile(3), false, 2).await.unwrap().queued());
    assert_eq!(open().await, 2);
}

/// An enqueue that queues nothing has let go of the realm's lock when it
/// answers: the next ask, from any replica, is never told `Busy` by it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answered_enqueue_no_longer_holds_the_lock() {
    let Some((pool, a, b)) = two_replicas().await else {
        return;
    };
    assert!(a.enqueue(REALM, tile(1), false, 2).await.unwrap().queued());
    assert!(a.enqueue(REALM, tile(2), false, 2).await.unwrap().queued());
    let claim = a
        .claim(REALM, Duration::from_secs(600))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claim.tile, tile(1));
    assert!(
        a.rest(REALM, &claim, 1, Duration::from_secs(600), None)
            .await
            .unwrap()
    );
    for round in 0..100 {
        assert_eq!(
            a.enqueue(REALM, tile(3), false, 1).await.unwrap(),
            Enqueued::Full
        );
        assert_eq!(
            b.enqueue(REALM, tile(2), false, 1).await.unwrap(),
            Enqueued::Present,
            "round {round}: after a full queue"
        );
        assert!(
            matches!(
                a.enqueue(REALM, tile(1), false, 1).await.unwrap(),
                Enqueued::Resting(_)
            ),
            "round {round}: after a row present"
        );
        assert_eq!(
            b.enqueue(REALM, tile(3), false, 1).await.unwrap(),
            Enqueued::Full,
            "round {round}: after a resting row"
        );
        let held: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_locks l JOIN pg_database d ON d.oid = l.database \
              WHERE l.locktype = 'advisory' AND d.datname = current_database()",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(held, 0, "round {round}");
    }
}

/// The sweep deletes rested rows without failures, failed rows a week past
/// their time and queued rows an hour old, and queues again as new a baking
/// row an hour past its expiry, whose old claim then writes nothing; it
/// keeps the rest.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_sweep_deletes_only_rows_past_their_use() {
    let Some((pool, a, b)) = two_replicas().await else {
        return;
    };
    let lease = Duration::from_secs(600);
    // 1: rested clean, due. 2: rested clean, not due. 3: failed, due.
    // 4: failed, a week past. 5: baking, expired half an hour ago. 6: queued.
    // 7: queued an hour ago. 8: baking, expired over an hour ago.
    for (x, failures, rest) in [(1, 0, 0), (2, 0, 600), (3, 1, 0), (4, 1, 0)] {
        assert!(a.enqueue(REALM, tile(x), false, 9).await.unwrap().queued());
        let claim = a.claim(REALM, lease).await.unwrap().unwrap();
        assert!(
            a.rest(REALM, &claim, failures, Duration::from_secs(rest), None)
                .await
                .unwrap()
        );
    }
    backdate(&pool, 4, FAILURE_RETENTION.as_secs_f64() + 1.0).await;
    assert!(a.enqueue(REALM, tile(5), false, 9).await.unwrap().queued());
    a.claim(REALM, lease).await.unwrap().unwrap();
    backdate(&pool, 5, 600.0 + 1800.0).await;
    assert!(a.enqueue(REALM, tile(8), false, 9).await.unwrap().queued());
    let abandoned = a.claim(REALM, lease).await.unwrap().unwrap();
    assert_eq!(abandoned.tile, tile(8));
    backdate(&pool, 8, 600.0 + BAKING_RETENTION.as_secs_f64() + 1.0).await;
    assert!(a.enqueue(REALM, tile(6), false, 9).await.unwrap().queued());
    assert!(a.enqueue(REALM, tile(7), false, 9).await.unwrap().queued());
    backdate(&pool, 7, QUEUED_RETENTION.as_secs_f64() + 1.0).await;

    assert_eq!(
        b.sweep().await.unwrap(),
        Swept {
            deleted: 3,
            requeued: 1
        }
    );
    let left: Vec<(i32, String)> =
        sqlx::query_as("SELECT x, status FROM ops.imposter_bakes ORDER BY x")
            .fetch_all(&pool)
            .await
            .unwrap();
    let left: Vec<(i32, &str)> = left.iter().map(|(x, s)| (*x, s.as_str())).collect();
    assert_eq!(
        left,
        [
            (2, "resting"),
            (3, "resting"),
            (5, "baking"),
            (6, "queued"),
            (8, "queued")
        ]
    );
    assert_eq!(b.sweep().await.unwrap(), Swept::default());
    assert!(
        !a.rest(REALM, &abandoned, 0, Duration::ZERO, None)
            .await
            .unwrap(),
        "the abandoned claim writes nothing"
    );
    // Queued as new, the row is claimed under another fence.
    let mut next = b.claim(REALM, lease).await.unwrap().unwrap();
    if next.tile != tile(8) {
        next = b.claim(REALM, lease).await.unwrap().unwrap();
    }
    assert_eq!(next.tile, tile(8));
    assert!(next.claims > abandoned.claims);
}

/// Queues `tile` again after one failed bake, so its queued row carries a
/// failure.
async fn queue_with_a_failure(rows: &dyn BakeRows, x: i32) {
    assert!(
        rows.enqueue(REALM, tile(x), false, 9)
            .await
            .unwrap()
            .queued()
    );
    let claim = rows
        .claim(REALM, Duration::from_secs(600))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claim.tile, tile(x));
    assert!(
        rows.rest(REALM, &claim, 1, Duration::ZERO, None)
            .await
            .unwrap()
    );
    assert!(
        rows.enqueue(REALM, tile(x), false, 9)
            .await
            .unwrap()
            .queued()
    );
}

/// A queued row that carries failures outlives the hour after which a clean
/// queued row is swept, and goes only once it was queued a week ago, so a
/// tile that keeps failing keeps its count.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_sweep_keeps_the_failures_of_a_queued_row() {
    let Some((pool, a, b)) = two_replicas().await else {
        return;
    };
    queue_with_a_failure(&a, 1).await;
    assert!(a.enqueue(REALM, tile(2), false, 9).await.unwrap().queued());
    backdate(&pool, 1, QUEUED_RETENTION.as_secs_f64() + 1.0).await;
    backdate(&pool, 2, QUEUED_RETENTION.as_secs_f64() + 1.0).await;
    assert_eq!(
        b.sweep().await.unwrap(),
        Swept {
            deleted: 1,
            requeued: 0
        }
    );
    assert_eq!(stored(&pool, 2).await, None, "a clean queued row goes");
    let (status, failures, _, _) = stored(&pool, 1).await.unwrap();
    assert_eq!((status.as_str(), failures), ("queued", 1), "its count kept");
    backdate(&pool, 1, FAILURE_RETENTION.as_secs_f64()).await;
    assert_eq!(b.sweep().await.unwrap().deleted, 1);
    assert_eq!(stored(&pool, 1).await, None);
}

/// The memory rows keep a queued row's failures as the table does.
#[tokio::test]
async fn the_memory_sweep_keeps_the_failures_of_a_queued_row() {
    let rows = MemoryBakeRows::shared();
    queue_with_a_failure(&*rows, 1).await;
    assert!(
        rows.enqueue(REALM, tile(2), false, 9)
            .await
            .unwrap()
            .queued()
    );
    rows.advance(QUEUED_RETENTION + Duration::from_secs(1));
    assert_eq!(rows.sweep().await.unwrap().deleted, 1);
    assert_eq!(rows.row(REALM, tile(2)), None, "a clean queued row goes");
    assert_eq!(
        rows.row(REALM, tile(1)).map(|(failures, _)| failures),
        Some(1)
    );
    rows.advance(FAILURE_RETENTION);
    assert_eq!(rows.sweep().await.unwrap().deleted, 1);
    assert_eq!(rows.row(REALM, tile(1)), None);
}

/// The memory rows sweep as the table does.
#[tokio::test]
async fn the_memory_sweep_queues_an_abandoned_bake_again() {
    let rows = MemoryBakeRows::shared();
    let lease = Duration::from_secs(600);
    assert!(
        rows.enqueue(REALM, tile(1), false, 1)
            .await
            .unwrap()
            .queued()
    );
    let abandoned = rows.claim(REALM, lease).await.unwrap().unwrap();
    rows.age(lease + BAKING_RETENTION - Duration::from_secs(60));
    assert_eq!(rows.sweep().await.unwrap(), Swept::default());
    rows.age(Duration::from_secs(61));
    assert_eq!(
        rows.sweep().await.unwrap(),
        Swept {
            deleted: 0,
            requeued: 1
        }
    );
    let next = rows.claim(REALM, lease).await.unwrap().unwrap();
    assert!(next.claims > abandoned.claims);
    assert!(
        !rows
            .rest(REALM, &abandoned, 0, Duration::ZERO, None)
            .await
            .unwrap()
    );
}

fn asking(rows: Arc<MemoryBakeRows>, depth: usize) -> Arc<RowBakes> {
    RowBakes::new(rows, REALM.to_string(), depth, policy(), None)
}

/// A replica asks without waiting on the store, once per tile. Only a full
/// queue or a failed ask pauses it; a tile that is queued, baking or resting
/// costs the others nothing, and a resting one is not asked for again
/// before its time.
#[tokio::test]
async fn only_a_full_queue_or_a_failed_ask_pauses_a_replica() {
    let rows = MemoryBakeRows::shared();
    let bakes = asking(rows.clone(), 1);
    let forget = |tile| bakes.guards[0].lock().ask_after.remove(&tile);
    bakes.enqueue(tile(1), false);
    bakes.enqueue(tile(1), false);
    assert_eq!(bakes.settled().await.queued, vec![tile(1)]);
    assert!(bakes.guards[0].lock().paused_until.is_none());

    // Already queued, then baking: nothing queued, no pause.
    forget(tile(1));
    bakes.enqueue(tile(1), false);
    bakes.settled().await;
    let claim = rows
        .claim(REALM, Duration::from_secs(60))
        .await
        .unwrap()
        .unwrap();
    forget(tile(1));
    bakes.enqueue(tile(1), false);
    bakes.settled().await;
    assert!(bakes.guards[0].lock().paused_until.is_none());

    // The queue is full: the ask pauses the replica and forgets the tile.
    bakes.enqueue(tile(2), false);
    assert!(bakes.settled().await.queued.is_empty());
    assert!(bakes.guards[0].lock().paused_until.is_some());
    assert!(!bakes.guards[0].lock().ask_after.contains_key(&tile(2)));
    bakes.enqueue(tile(3), false);
    bakes.settled().await;
    assert!(
        !bakes.guards[0].lock().ask_after.contains_key(&tile(3)),
        "paused: not even asked"
    );
    bakes.guards[0].lock().paused_until = None;

    // Resting: remembered until its time, and the next tile is asked at once.
    assert!(
        rows.rest(REALM, &claim, 0, Duration::from_secs(600), None)
            .await
            .unwrap()
    );
    forget(tile(1));
    bakes.enqueue(tile(1), false);
    bakes.settled().await;
    assert!(bakes.guards[0].lock().paused_until.is_none());
    let until = bakes.guards[0].lock().ask_after[&tile(1)];
    assert!(
        until > Instant::now() + Duration::from_secs(500),
        "not asked again before its rest ends"
    );
    bakes.enqueue(tile(3), false);
    assert_eq!(bakes.settled().await.queued, vec![tile(3)]);
    bakes.enqueue(tile(3), false);
    assert!(
        bakes.guards[0].lock().paused_until.is_none(),
        "asked for within the last 30 s"
    );

    // A store that is down costs the request nothing and pauses the replica.
    let down = MemoryBakeRows::shared();
    down.down.store(true, Ordering::Relaxed);
    let bakes = asking(down.clone(), 1);
    bakes.enqueue(tile(1), false);
    drop(bakes.slots[0].acquire_many(2).await.unwrap());
    assert!(bakes.guards[0].lock().paused_until.is_some());
    assert_eq!(bakes.snapshot().await, Snapshot::default());
    assert!(down.row(REALM, tile(1)).is_none());
}

/// An ask that finds the enqueue lock taken is tried once more; taken again,
/// it is dropped without a pause and the next miss asks.
#[tokio::test]
async fn a_busy_enqueue_lock_is_retried_once_and_never_pauses() {
    let rows = MemoryBakeRows::shared();
    let bakes = asking(rows.clone(), 2);
    rows.busy.store(1, Ordering::Relaxed);
    bakes.enqueue(tile(1), false);
    assert_eq!(bakes.settled().await.queued, vec![tile(1)]);

    rows.busy.store(2, Ordering::Relaxed);
    bakes.enqueue(tile(2), false);
    assert_eq!(bakes.settled().await.queued, vec![tile(1)]);
    assert!(bakes.guards[0].lock().paused_until.is_none());
    bakes.enqueue(tile(2), false);
    assert_eq!(bakes.settled().await.queued, vec![tile(1), tile(2)]);
}

/// Status callers arriving during a read share it, a failed read is not
/// repeated before the interval, and a caller that goes away mid-read
/// leaves the next one free to read.
#[tokio::test]
async fn status_reads_are_shared_and_a_failed_one_is_not_repeated() {
    let rows = MemoryBakeRows::shared();
    let bakes = asking(rows.clone(), 1);
    assert!(
        rows.enqueue(REALM, tile(1), false, 1)
            .await
            .unwrap()
            .queued()
    );
    rows.slow_reads.store(true, Ordering::Relaxed);
    let reader = {
        let bakes = bakes.clone();
        tokio::spawn(async move { bakes.snapshot().await })
    };
    assert!(
        crate::shared::test_wait::until(async || rows.reads.load(Ordering::Relaxed) == 1).await
    );
    for _ in 0..5 {
        assert_eq!(
            bakes.snapshot().await,
            Snapshot::default(),
            "answered at once"
        );
    }
    assert_eq!(reader.await.unwrap().queued, vec![tile(1)]);
    assert_eq!(bakes.snapshot().await.queued, vec![tile(1)]);
    assert_eq!(rows.reads.load(Ordering::Relaxed), 1);

    // A failed read is stamped too.
    let down = MemoryBakeRows::shared();
    down.down.store(true, Ordering::Relaxed);
    let bakes = asking(down.clone(), 1);
    for _ in 0..3 {
        assert_eq!(bakes.snapshot().await, Snapshot::default());
    }
    assert_eq!(down.reads.load(Ordering::Relaxed), 1);

    // A dropped read does not leave the status marked as being read.
    let rows = MemoryBakeRows::shared();
    rows.slow_reads.store(true, Ordering::Relaxed);
    let bakes = asking(rows.clone(), 1);
    let reader = {
        let bakes = bakes.clone();
        tokio::spawn(async move { bakes.snapshot().await })
    };
    assert!(
        crate::shared::test_wait::until(async || rows.reads.load(Ordering::Relaxed) == 1).await
    );
    reader.abort();
    let _ = reader.await;
    assert!(!bakes.status.lock().reading);
    rows.slow_reads.store(false, Ordering::Relaxed);
    assert!(
        rows.enqueue(REALM, tile(2), false, 1)
            .await
            .unwrap()
            .queued()
    );
    assert_eq!(bakes.snapshot().await.queued, vec![tile(2)]);
}

/// A replica asks in the class its read of the publications answers: a
/// flood of misses of published tiles pauses only the rebakes, so a tile
/// never baked asked meanwhile is queued and claimed first. A class that
/// cannot be read asks nothing.
#[tokio::test]
async fn a_flood_of_rebake_asks_leaves_a_tile_never_baked_its_place() {
    let rows = MemoryBakeRows::shared();
    let bakes = asking(rows.clone(), 1);
    let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let flood = async |bakes: &Arc<RowBakes>| {
        for x in 100..400 {
            let reads = reads.clone();
            bakes.enqueue_classified(tile(x), async move {
                reads.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                Ok(true)
            });
            tokio::task::yield_now().await;
        }
        bakes.settled().await;
    };
    flood(&bakes).await;
    let snapshot = bakes.settled().await;
    assert_eq!(snapshot.queued.len(), 1, "{snapshot:?}");
    assert_eq!(snapshot.rebakes, snapshot.queued);
    assert!(
        bakes.guards[1].lock().paused_until.is_some(),
        "rebakes paused"
    );
    assert!(bakes.guards[0].lock().paused_until.is_none());
    // Each published tile is read once: a later miss of it reads nothing,
    // past its pause too.
    let read = reads.load(std::sync::atomic::Ordering::Relaxed);
    assert_eq!(read, 300);
    bakes.guards[1].lock().ask_after.clear();
    flood(&bakes).await;
    assert_eq!(reads.load(std::sync::atomic::Ordering::Relaxed), read);

    bakes.enqueue_classified(tile(1), async { Ok(false) });
    bakes.enqueue_classified(tile(2), async { anyhow::bail!("the ledger is down") });
    let snapshot = bakes.settled().await;
    assert_eq!(snapshot.queued.first(), Some(&tile(1)), "{snapshot:?}");
    assert_eq!(snapshot.queued.len(), 2);
    assert!(
        rows.row(REALM, tile(2)).is_none(),
        "an unread class asks nothing"
    );
    let claim = rows
        .claim(REALM, Duration::from_secs(60))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claim.tile, tile(1));
}

/// At most two enqueue statements of a replica run at once; a miss beyond
/// them is dropped, not queued behind them.
#[tokio::test]
async fn a_replica_runs_two_enqueues_at_once_and_drops_the_rest() {
    let rows = MemoryBakeRows::shared();
    let bakes = asking(rows, 9);
    let held = bakes.slots[0].clone().acquire_many_owned(2).await.unwrap();
    bakes.enqueue(tile(1), false);
    assert!(
        !bakes.guards[0].lock().ask_after.contains_key(&tile(1)),
        "a dropped ask is not remembered"
    );
    drop(held);
    bakes.enqueue(tile(1), false);
    assert_eq!(bakes.settled().await.queued, vec![tile(1)]);
}

/// The memory at its cap takes no other tile while every entry is live: the
/// ask is dropped whole. Entries past their time are pruned first, and the
/// ask then goes through.
#[tokio::test]
async fn a_full_ask_memory_drops_the_ask_until_its_entries_expire() {
    let rows = MemoryBakeRows::shared();
    let bakes = asking(rows.clone(), 9);
    let remembered = |x: usize| TileKey::new(0, i32::try_from(x).unwrap(), 9).unwrap();
    let live = Instant::now() + Duration::from_secs(3600);
    bakes.guards[0]
        .lock()
        .ask_after
        .extend((0..MAX_ASKED).map(|x| (remembered(x), live)));

    bakes.enqueue(tile(1), false);
    assert!(bakes.settled().await.queued.is_empty());
    assert!(rows.row(REALM, tile(1)).is_none());
    {
        let guards = bakes.guards[0].lock();
        assert_eq!(guards.ask_after.len(), MAX_ASKED);
        assert!(!guards.ask_after.contains_key(&tile(1)));
        assert!(
            guards.paused_until.is_none(),
            "a dropped ask pauses nothing"
        );
    }
    assert_eq!(bakes.slots[0].available_permits(), ENQUEUES_IN_FLIGHT);

    // Half of the entries are past their time.
    let past = Instant::now().checked_sub(Duration::from_secs(1)).unwrap();
    for x in (0..MAX_ASKED).step_by(2) {
        bakes.guards[0].lock().ask_after.insert(remembered(x), past);
    }
    bakes.enqueue(tile(1), false);
    assert_eq!(bakes.settled().await.queued, vec![tile(1)]);
    let guards = bakes.guards[0].lock();
    assert_eq!(guards.ask_after.len(), MAX_ASKED / 2 + 1);
    assert!(guards.ask_after.contains_key(&tile(1)));
    assert!(guards.ask_after.contains_key(&remembered(1)));
    assert!(!guards.ask_after.contains_key(&remembered(0)));
}

/// The memory rows behind switches that fail the reclaim or the claim alone,
/// counting the calls.
#[derive(Debug, Default)]
struct FlakyRows {
    rows: MemoryBakeRows,
    fail_reclaim: AtomicBool,
    fail_claim: AtomicBool,
    reclaims: AtomicUsize,
    claims: AtomicUsize,
    /// Outcome writes asked for, written or not.
    writes: AtomicUsize,
    /// Refuses outcome writes with an error of their own: every one, or
    /// only those that carry an error text.
    refuse_writes: parking_lot::Mutex<Option<Refuse>>,
    /// The error text of the last outcome written.
    last_error: parking_lot::Mutex<Option<String>>,
    called: tokio::sync::Notify,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Refuse {
    Every,
    WithError,
}

impl FlakyRows {
    fn refused(&self, error: Option<&str>) -> Result<()> {
        let refuse = *self.refuse_writes.lock();
        anyhow::ensure!(
            !(refuse == Some(Refuse::Every)
                || refuse == Some(Refuse::WithError) && error.is_some()),
            "invalid byte sequence for encoding \"UTF8\": 0x00"
        );
        Ok(())
    }

    /// Resolves once `counter` reached `calls`.
    async fn reached(&self, counter: &AtomicUsize, calls: usize) {
        let reached = async {
            loop {
                let called = self.called.notified();
                if counter.load(Ordering::Relaxed) >= calls {
                    return;
                }
                called.await;
            }
        };
        tokio::time::timeout(Duration::from_secs(60), reached)
            .await
            .expect("the rows were not called in time");
    }

    fn count(&self, counter: &AtomicUsize) {
        counter.fetch_add(1, Ordering::Relaxed);
        self.called.notify_waiters();
    }
}

#[async_trait::async_trait]
impl BakeRows for FlakyRows {
    async fn enqueue(
        &self,
        realm: &str,
        tile: TileKey,
        rebake: bool,
        depth: usize,
    ) -> Result<Enqueued> {
        self.rows.enqueue(realm, tile, rebake, depth).await
    }

    async fn reclaim(&self, policy: &Policy) -> Result<u64> {
        self.count(&self.reclaims);
        anyhow::ensure!(
            !self.fail_reclaim.load(Ordering::Relaxed),
            "the reclaim failed"
        );
        self.rows.reclaim(policy).await
    }

    async fn claim(&self, realm: &str, lease: Duration) -> Result<Option<Claim>> {
        self.count(&self.claims);
        anyhow::ensure!(!self.fail_claim.load(Ordering::Relaxed), "the claim failed");
        self.rows.claim(realm, lease).await
    }

    async fn rest(
        &self,
        realm: &str,
        claim: &Claim,
        failures: u32,
        rest: Duration,
        error: Option<&str>,
    ) -> Result<bool> {
        self.count(&self.writes);
        self.refused(error)?;
        *self.last_error.lock() = error.map(String::from);
        self.rows.rest(realm, claim, failures, rest, error).await
    }

    async fn release(&self, realm: &str, claim: &Claim, after: Duration) -> Result<bool> {
        self.count(&self.writes);
        self.refused(None)?;
        self.rows.release(realm, claim, after).await
    }

    async fn sweep(&self) -> Result<Swept> {
        self.rows.sweep().await
    }

    async fn snapshot(&self, realm: &str, max_failures: u32) -> Result<Snapshot> {
        self.rows.snapshot(realm, max_failures).await
    }
}

/// A baker over `rows` whose renderer is never run.
fn baking(rows: Arc<FlakyRows>) -> (crate::filecache::tests::TempDir, Arc<RowBakes>) {
    let dir = crate::filecache::tests::tempdir("bake-rows");
    let store = Arc::new(crate::filecache::FileCache::new(
        dir.0.join("root"),
        u64::MAX,
    ));
    let cfg = BakeConfig {
        wrapper: String::new(),
        confined: None,
        bin: "/nonexistent/impost".to_string(),
        server: "http://127.0.0.1:1".to_string(),
        content_server: String::new(),
        sdk6_adaption_layer: String::new(),
        timeout: Duration::from_secs(30),
        queue_depth: 2,
        poll: policy().poll,
    };
    let baker = Some((cfg, BakeTarget::legacy(store)));
    (
        dir,
        RowBakes::new(rows, REALM.to_string(), 2, policy(), baker),
    )
}

/// A replica without a renderer runs no baker: its worker ends at once and
/// claims nothing.
#[tokio::test(start_paused = true)]
async fn a_replica_without_a_renderer_claims_nothing() {
    let rows = Arc::new(FlakyRows::default());
    let bakes = RowBakes::new(rows.clone(), REALM.to_string(), 2, policy(), None);
    assert!(!bakes.bakes());
    assert!(
        rows.enqueue(REALM, tile(1), false, 2)
            .await
            .unwrap()
            .queued()
    );
    let started = tokio::time::Instant::now();
    bakes.worker(CancellationToken::new()).await;
    assert_eq!(started.elapsed(), Duration::ZERO);
    assert_eq!(rows.reclaims.load(Ordering::Relaxed), 0);
    assert_eq!(rows.claims.load(Ordering::Relaxed), 0);
    assert_eq!(rows.rows.row(REALM, tile(1)), Some((0, 0)));
}

/// A reclaim that fails does not stop the baker from claiming, and a claim
/// that fails is asked again a poll later, until the baker is stopped.
#[tokio::test(start_paused = true)]
async fn the_baker_survives_a_failed_reclaim_and_a_failed_claim() {
    let rows = Arc::new(FlakyRows::default());
    let (_dir, bakes) = baking(rows.clone());
    assert!(bakes.bakes());
    rows.fail_reclaim.store(true, Ordering::Relaxed);
    let cancel = CancellationToken::new();
    let started = tokio::time::Instant::now();
    let worker = tokio::spawn(bakes.worker(cancel.clone()));

    // The reclaim fails each turn; the claim is asked all the same.
    rows.reached(&rows.claims, 3).await;
    assert_eq!(
        rows.reclaims.load(Ordering::Relaxed),
        rows.claims.load(Ordering::Relaxed)
    );
    assert!(
        started.elapsed() >= policy().poll * 2,
        "a poll between two turns"
    );

    // The claim fails too: the queued tile stays unclaimed and is asked for again.
    rows.fail_claim.store(true, Ordering::Relaxed);
    assert!(
        rows.enqueue(REALM, tile(1), false, 2)
            .await
            .unwrap()
            .queued()
    );
    let asked = rows.claims.load(Ordering::Relaxed);
    let waited = tokio::time::Instant::now();
    rows.reached(&rows.claims, asked + 3).await;
    assert!(waited.elapsed() >= policy().poll * 2);
    assert_eq!(rows.rows.row(REALM, tile(1)), Some((0, 0)));
    assert_eq!(rows.snapshot(REALM, 2).await.unwrap().queued, vec![tile(1)]);
    assert_eq!(rows.writes.load(Ordering::Relaxed), 0);

    cancel.cancel();
    worker.await.unwrap();
    assert_eq!(rows.rows.row(REALM, tile(1)), Some((0, 0)));
}

/// An outcome whose claim was taken over is tried once and dropped: the row
/// keeps what the reclaim wrote.
#[tokio::test(start_paused = true)]
async fn an_outcome_of_a_claim_taken_over_is_written_once_and_dropped() {
    let rows = Arc::new(FlakyRows::default());
    let (_dir, bakes) = baking(rows.clone());
    assert!(
        rows.enqueue(REALM, tile(1), false, 2)
            .await
            .unwrap()
            .queued()
    );
    let claim = rows.claim(REALM, Duration::ZERO).await.unwrap().unwrap();
    assert_eq!(rows.reclaim(&policy()).await.unwrap(), 1);
    assert_eq!(rows.rows.row(REALM, tile(1)), Some((1, claim.claims)));

    let cancel = CancellationToken::new();
    let started = tokio::time::Instant::now();
    let kept = End::Rest {
        failures: 0,
        rest: Duration::ZERO,
        error: None,
    };
    bakes.settle(&claim, &kept, &cancel).await;
    assert_eq!(rows.writes.load(Ordering::Relaxed), 1);
    bakes
        .settle(&claim, &End::Release(Duration::ZERO), &cancel)
        .await;
    assert_eq!(rows.writes.load(Ordering::Relaxed), 2);
    assert_eq!(started.elapsed(), Duration::ZERO, "no retry, no wait");
    assert_eq!(rows.rows.row(REALM, tile(1)), Some((1, claim.claims)));
    assert!(
        matches!(
            rows.enqueue(REALM, tile(1), false, 2).await.unwrap(),
            Enqueued::Resting(_)
        ),
        "still resting from the reclaim"
    );
}

/// A baker already stopped tries its outcome once and returns; one stopped
/// while it waits to retry tries exactly once more.
#[tokio::test(start_paused = true)]
async fn a_stopped_baker_gives_a_failed_outcome_one_try() {
    let rows = Arc::new(FlakyRows::default());
    let (_dir, bakes) = baking(rows.clone());
    assert!(
        rows.enqueue(REALM, tile(1), false, 2)
            .await
            .unwrap()
            .queued()
    );
    let claim = rows.claim(REALM, policy().lease).await.unwrap().unwrap();
    rows.rows.unwritable.store(true, Ordering::Relaxed);
    let failed = || End::Rest {
        failures: 1,
        rest: Duration::from_secs(600),
        error: Some("bake failed".to_string()),
    };

    let stopped = CancellationToken::new();
    stopped.cancel();
    let started = tokio::time::Instant::now();
    bakes.settle(&claim, &failed(), &stopped).await;
    assert_eq!(rows.writes.load(Ordering::Relaxed), 1);
    assert_eq!(started.elapsed(), Duration::ZERO);

    let cancel = CancellationToken::new();
    let settling = {
        let (bakes, cancel) = (bakes.clone(), cancel.clone());
        tokio::spawn(async move { bakes.settle(&claim, &failed(), &cancel).await })
    };
    rows.reached(&rows.writes, 3).await;
    assert!(!settling.is_finished(), "it retries while it runs");
    let tried = rows.writes.load(Ordering::Relaxed);
    cancel.cancel();
    settling.await.unwrap();
    assert_eq!(rows.writes.load(Ordering::Relaxed), tried + 1);
    assert_eq!(rows.rows.row(REALM, tile(1)), Some((0, claim.claims)));
    assert_eq!(
        rows.snapshot(REALM, 2).await.unwrap().baking,
        vec![tile(1)],
        "the row is left to its expiry"
    );
}

fn failed_bake() -> End {
    End::Rest {
        failures: 1,
        rest: Duration::from_secs(600),
        error: Some("bake exited with 1; impost: \0 boom".to_string()),
    }
}

/// An outcome whose error text the store refuses is written without it
/// after [`SETTLE_ATTEMPTS`] tries, and the baker goes on.
#[tokio::test(start_paused = true)]
async fn an_outcome_whose_error_text_is_refused_is_written_without_it() {
    let rows = Arc::new(FlakyRows::default());
    let (_dir, bakes) = baking(rows.clone());
    assert!(
        rows.enqueue(REALM, tile(1), false, 2)
            .await
            .unwrap()
            .queued()
    );
    let claim = rows.claim(REALM, policy().lease).await.unwrap().unwrap();
    *rows.refuse_writes.lock() = Some(Refuse::WithError);
    *rows.last_error.lock() = Some("unwritten".to_string());

    let started = tokio::time::Instant::now();
    bakes
        .settle(&claim, &failed_bake(), &CancellationToken::new())
        .await;
    let tries = usize::try_from(SETTLE_ATTEMPTS).unwrap();
    assert_eq!(rows.writes.load(Ordering::Relaxed), tries + 1);
    assert_eq!(started.elapsed(), policy().poll * SETTLE_ATTEMPTS);
    assert_eq!(rows.rows.row(REALM, tile(1)), Some((1, claim.claims)));
    assert_eq!(*rows.last_error.lock(), None, "written without its text");
    assert!(rows.snapshot(REALM, 2).await.unwrap().baking.is_empty());
}

/// An outcome the store refuses whatever it carries is given up after the
/// one try without its error text: the row stays `baking` for the reclaim
/// at its claim's expiry, and the baker is free for the next tile. A
/// release is given up the same way.
#[tokio::test(start_paused = true)]
async fn an_outcome_refused_for_good_is_left_to_the_reclaim() {
    let rows = Arc::new(FlakyRows::default());
    let (_dir, bakes) = baking(rows.clone());
    assert!(
        rows.enqueue(REALM, tile(1), false, 2)
            .await
            .unwrap()
            .queued()
    );
    let claim = rows.claim(REALM, policy().lease).await.unwrap().unwrap();
    *rows.refuse_writes.lock() = Some(Refuse::Every);
    let tries = usize::try_from(SETTLE_ATTEMPTS).unwrap();
    let cancel = CancellationToken::new();

    bakes.settle(&claim, &failed_bake(), &cancel).await;
    assert_eq!(rows.writes.load(Ordering::Relaxed), tries + 1);
    bakes
        .settle(&claim, &End::Release(Duration::ZERO), &cancel)
        .await;
    assert_eq!(rows.writes.load(Ordering::Relaxed), 2 * (tries + 1));
    assert_eq!(rows.rows.row(REALM, tile(1)), Some((0, claim.claims)));
    assert_eq!(rows.snapshot(REALM, 2).await.unwrap().baking, vec![tile(1)]);

    // Past the claim's expiry the reclaim rests the row, counted.
    rows.rows.age(policy().lease);
    assert_eq!(rows.reclaim(&policy()).await.unwrap(), 1);
    assert_eq!(rows.rows.row(REALM, tile(1)), Some((1, claim.claims)));
}

/// An outage is not the write's own failure: the outcome is tried every
/// poll for as long as it lasts and written whole when it ends, however
/// many refusals came before.
#[tokio::test(start_paused = true)]
async fn an_outcome_is_retried_through_an_outage_without_end() {
    let rows = Arc::new(FlakyRows::default());
    let (_dir, bakes) = baking(rows.clone());
    assert!(
        rows.enqueue(REALM, tile(1), false, 2)
            .await
            .unwrap()
            .queued()
    );
    let claim = rows.claim(REALM, policy().lease).await.unwrap().unwrap();
    rows.rows.unwritable.store(true, Ordering::Relaxed);
    let settling = {
        let bakes = bakes.clone();
        tokio::spawn(async move {
            bakes
                .settle(&claim, &failed_bake(), &CancellationToken::new())
                .await
        })
    };
    let tries = usize::try_from(SETTLE_ATTEMPTS).unwrap();
    rows.reached(&rows.writes, tries * 4).await;
    assert!(!settling.is_finished());
    rows.rows.unwritable.store(false, Ordering::Relaxed);
    settling.await.unwrap();
    assert_eq!(rows.rows.row(REALM, tile(1)), Some((1, claim.claims)));
    assert!(
        rows.last_error
            .lock()
            .as_deref()
            .is_some_and(|e| e.contains("boom"))
    );
}

#[test]
fn only_connection_and_server_state_errors_are_transient() {
    let wrapped = |e: sqlx::Error| anyhow::Error::new(e).context("recording the bake");
    assert!(transient(&wrapped(sqlx::Error::PoolTimedOut)));
    assert!(transient(&wrapped(sqlx::Error::PoolClosed)));
    assert!(transient(&wrapped(sqlx::Error::Io(
        std::io::ErrorKind::ConnectionReset.into()
    ))));
    assert!(!transient(&wrapped(sqlx::Error::RowNotFound)));
    assert!(!transient(&wrapped(sqlx::Error::Protocol("bad".into()))));
    assert!(!transient(&anyhow::anyhow!("an error of no known kind")));
}

/// The stored error text has no control character: a NUL, which a `text`
/// value refuses, is stored as a space and the write succeeds.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_postgres_rows_store_an_error_text_with_control_characters() {
    let Some((pool, a, _)) = two_replicas().await else {
        return;
    };
    assert!(a.enqueue(REALM, tile(1), false, 2).await.unwrap().queued());
    let claim = a.claim(REALM, policy().lease).await.unwrap().unwrap();
    let raw: Result<_, sqlx::Error> =
        sqlx::query("UPDATE ops.imposter_bakes SET last_error = $1 WHERE realm = $2")
            .bind("a\0b")
            .bind(REALM)
            .execute(&pool)
            .await;
    let raw = anyhow::Error::new(raw.unwrap_err());
    assert!(
        !transient(&raw),
        "a NUL is the write's own failure: {raw:#}"
    );

    let error = "bake exited with 1; impost: a\0b\u{1b}[31mred\tc\r\nd\u{7f}";
    let rested = a
        .rest(REALM, &claim, 1, Duration::from_secs(600), Some(error))
        .await
        .unwrap();
    assert!(rested);
    let (status, failures, _, stored) = stored(&pool, 1).await.unwrap();
    assert_eq!((status.as_str(), failures), ("resting", 1));
    assert_eq!(
        stored.as_deref(),
        Some("bake exited with 1; impost: a b [31mred c  d ")
    );
}
