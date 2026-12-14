use sqlx::PgPool;

async fn assert_slots(pool: &PgPool) {
    assert_eq!(slot_mismatches(pool).await, 0);
}

async fn slot_mismatches(pool: &PgPool) -> i64 {
    sqlx::query_scalar(
        "WITH ranked AS (
            SELECT network, account AS factory,
                   row_number() OVER (PARTITION BY network, account ORDER BY block_number, log_index)-1 AS slot,
                   contract_address AS address, block_number, log_index
            FROM shop.collection_event WHERE kind='proxy_created' AND account IS NOT NULL),
         expected AS (
             SELECT network, factory, slot, address, block_number,
                    CASE WHEN slot%32=0 THEN log_index END FROM ranked),
         actual AS (
             SELECT network, factory, slot_group*32 + i-1 AS slot, addresses[i], blocks[i], CASE WHEN i=1 THEN first_log END
             FROM shop.collection_factory_slots CROSS JOIN LATERAL generate_subscripts(addresses,1) i),
         differences AS (
             (TABLE expected EXCEPT ALL TABLE actual)
             UNION ALL (TABLE actual EXCEPT ALL TABLE expected))
         SELECT count(*) FROM differences",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

/// A drained truncation with every user trigger disabled skips the AFTER
/// TRUNCATE triggers of `shop.collection_event`; DATABASE.md's documented
/// reseed rebuilds the factory slots and clears the curation repair
/// projection, as those triggers do.
#[tokio::test]
async fn the_documented_reseed_repairs_a_truncate_with_every_trigger_disabled() {
    let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
        return;
    };
    sqlx::raw_sql(
        "INSERT INTO shop.collection_event(network,block_number,log_index,block_time,kind,account,contract_address)
         SELECT 'matic',10+i,0,1,'proxy_created','factory','old-'||i FROM generate_series(1,40) i;
         INSERT INTO shop.collection_event(network,block_number,log_index,block_time,kind,account,contract_address)
         SELECT 'ethereum',10+i,0,1,'proxy_created','factory','old-'||i FROM generate_series(1,3) i;
         INSERT INTO shop.curation_repair_projection (singleton, rescue_start) VALUES (true, 0)
         ON CONFLICT (singleton) DO NOTHING",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_slots(&pool).await;
    let projection = "SELECT count(*) FROM shop.curation_repair_projection";
    let revision = "SELECT revision FROM shop.collection_factory_revision WHERE network='matic' AND factory='factory'";
    let before: i64 = sqlx::query_scalar(revision).fetch_one(&pool).await.unwrap();
    // The CASCADE also truncates `shop.collection_event_tx`, whose own
    // TRUNCATE trigger clears the curation repair projection too.
    sqlx::raw_sql(
        "BEGIN;
         ALTER TABLE shop.collection_event DISABLE TRIGGER USER;
         ALTER TABLE shop.collection_event_tx DISABLE TRIGGER USER;
         TRUNCATE shop.collection_event CASCADE;
         INSERT INTO shop.collection_event(network,block_number,log_index,block_time,kind,account,contract_address)
         SELECT 'matic',10+i,0,1,'proxy_created','factory','new-'||i FROM generate_series(1,5) i;
         ALTER TABLE shop.collection_event_tx ENABLE TRIGGER USER;
         ALTER TABLE shop.collection_event ENABLE TRIGGER USER;
         COMMIT",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert!(
        slot_mismatches(&pool).await > 0,
        "the groups outlived the truncation"
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(projection)
            .fetch_one(&pool)
            .await
            .unwrap(),
        1,
        "the curation repair projection outlived the truncation"
    );

    let docs = include_str!(concat!(env!("DCL_ONE_ROOT"), "/DATABASE.md"));
    let marker = "-- The factory slots, rebuilt from the factory log.";
    let at = docs
        .find(marker)
        .expect("DATABASE.md gives the slots' reseed");
    let from = docs[..at].rfind("BEGIN;").unwrap();
    let to = at + docs[at..].find("COMMIT;").unwrap() + "COMMIT;".len();
    sqlx::raw_sql(&docs[from..to]).execute(&pool).await.unwrap();
    assert_slots(&pool).await;
    let after: i64 = sqlx::query_scalar(revision).fetch_one(&pool).await.unwrap();
    assert!(after > before, "the reseed moves the revision on");
    assert_eq!(
        sqlx::query_scalar::<_, i64>(projection)
            .fetch_one(&pool)
            .await
            .unwrap(),
        0,
        "the reseed clears the curation repair projection"
    );
}

#[tokio::test]
async fn factory_slots_seed_once_and_follow_changes_to_chain_positions() {
    let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
        return;
    };
    sqlx::raw_sql(
        "DROP FUNCTION shop.refresh_collection_factory_slots() CASCADE;
         DROP INDEX shop.collection_event_factory_position_idx, shop.collection_hint_pending_proof_idx;
         DROP FUNCTION shop.collection_hint_proof_height(text, bigint);
         DROP TABLE shop.collection_factory_slots, shop.collection_factory_revision;
         INSERT INTO shop.collection_event(network, block_number, log_index, block_time, kind, account, contract_address)
         VALUES ('matic',8,2,1,'proxy_created','factory','same'),
                ('matic',8,3,1,'proxy_created','factory','same'),
                ('matic',9,0,1,'proxy_created','factory','last'),
                ('matic',2,1,1,'proxy_created','other','first'),
                ('ethereum',2,1,1,'proxy_created','factory','first'),
                ('matic',5,0,1,'proxy_created',NULL,'unknown'),
                ('matic',5,1,1,'add_item','factory','unrelated');
         INSERT INTO shop.collection_event(network,block_number,log_index,block_time,kind,account,contract_address)
         SELECT 'matic',100,i*2,1,'proxy_created','batch','batch-'||i FROM generate_series(1,63) i",
    )
    .execute(&pool)
    .await
    .unwrap();
    for _ in 0..2 {
        crate::db::schema_migrate::migrate(&pool, crate::db::SCHEMA_SQL, crate::db::MIGRATIONS_SQL)
            .await
            .unwrap();
        assert_slots(&pool).await;
    }
    for change in [
        "INSERT INTO shop.collection_event(network,block_number,log_index,block_time,kind,account,contract_address)
         VALUES ('matic',8,1,1,'proxy_created','factory','earlier'),('matic',10,1,1,'proxy_created','other','later')",
        "UPDATE shop.collection_event SET account='other',block_number=7,contract_address='moved'
         WHERE network='matic' AND block_number=8 AND log_index=2",
        "UPDATE shop.collection_event SET kind='proxy_created' WHERE contract_address='unrelated'",
        "UPDATE shop.collection_event SET account='factory' WHERE contract_address='unknown'",
        "UPDATE shop.collection_event SET kind='add_item' WHERE contract_address='earlier'",
        "DELETE FROM shop.collection_event WHERE network='matic' AND block_number>=8",
        "INSERT INTO shop.collection_event(network,block_number,log_index,block_time,kind,account,contract_address)
         VALUES ('matic',8,1,1,'proxy_created','factory','replacement')",
        "INSERT INTO shop.collection_event(network,block_number,log_index,block_time,kind,account,contract_address)
         SELECT 'matic',100,i*2,1,'proxy_created','batch','fresh-'||i FROM generate_series(1,63) i",
        "INSERT INTO shop.collection_event(network,block_number,log_index,block_time,kind,account,contract_address)
         VALUES ('matic',100,65,1,'proxy_created','batch','crosses-boundary')",
        "DELETE FROM shop.collection_event WHERE block_number=100 AND log_index IN (2,65,64,96)",
        "UPDATE shop.collection_event SET log_index=1 WHERE block_number=100 AND log_index=90",
        // Online the guard refuses a TRUNCATE; drained maintenance lifts
        // it, and the slots' own TRUNCATE trigger still clears the groups.
        "BEGIN;
         ALTER TABLE shop.collection_event DISABLE TRIGGER collection_event_refuse_truncate;
         TRUNCATE shop.collection_event CASCADE;
         ALTER TABLE shop.collection_event ENABLE TRIGGER collection_event_refuse_truncate;
         COMMIT",
    ] {
        sqlx::raw_sql(change).execute(&pool).await.unwrap();
        assert_slots(&pool).await;
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM shop.collection_factory_slots")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
}

/// The writer tests use ethereum. On matic, every factory creation first
/// claims the store sale issue fence without waiting, and that trigger fires
/// before the slots' trigger: a second writer fails there at once (55P03, or
/// 40001 from a stale snapshot), so it never reaches the factory revision.
fn refused_by_the_factory_revision(err: &sqlx::Error) -> bool {
    err.as_database_error()
        .and_then(|d| d.try_downcast_ref::<sqlx::postgres::PgDatabaseError>())
        .and_then(|d| d.r#where())
        .is_some_and(|w| w.contains("refresh_collection_factory_slots"))
}

#[tokio::test]
async fn a_stale_factory_writer_retries_against_the_committed_prefix() {
    let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
        return;
    };
    let append = "INSERT INTO shop.collection_event(network,block_number,log_index,block_time,kind,account,contract_address)
                  VALUES ('ethereum',$1,1,1,'proxy_created','factory','same')";
    let mut stale = pool.begin().await.unwrap();
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *stale)
        .await
        .unwrap();
    sqlx::query("SELECT count(*) FROM shop.collection_factory_slots")
        .execute(&mut *stale)
        .await
        .unwrap();
    sqlx::query(append)
        .bind(10_i64)
        .execute(&pool)
        .await
        .unwrap();
    let err = sqlx::query(append)
        .bind(20_i64)
        .execute(&mut *stale)
        .await
        .unwrap_err();
    assert_eq!(
        err.as_database_error().and_then(|e| e.code()).as_deref(),
        Some("40001")
    );
    assert!(refused_by_the_factory_revision(&err), "{err:?}");
    stale.rollback().await.unwrap();
    sqlx::query(append)
        .bind(20_i64)
        .execute(&pool)
        .await
        .unwrap();
    assert_slots(&pool).await;
    sqlx::query("UPDATE shop.collection_event SET block_time=123 WHERE kind='proxy_created'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT revision FROM shop.collection_factory_revision WHERE network='ethereum' AND factory='factory'")
            .fetch_one(&pool).await.unwrap(),
        2
    );
}

#[tokio::test]
async fn overlapping_factory_writes_number_the_committed_events() {
    let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
        return;
    };
    let insert = "INSERT INTO shop.collection_event(network,block_number,log_index,block_time,kind,account,contract_address)
                  VALUES ('ethereum',$1,1,1,'proxy_created','factory','same')";
    let mut first = pool.begin().await.unwrap();
    sqlx::query(insert)
        .bind(10_i64)
        .execute(&mut *first)
        .await
        .unwrap();
    let mut second = pool.begin().await.unwrap();
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *second)
        .await
        .unwrap();
    let writer = tokio::spawn(async move {
        sqlx::query(insert)
            .bind(20_i64)
            .execute(&mut *second)
            .await
            .unwrap();
        second.commit().await.unwrap();
    });
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while !sqlx::query_scalar::<_, bool>("SELECT cardinality(pg_blocking_pids($1)) > 0")
            .bind(pid)
            .fetch_one(&pool)
            .await
            .unwrap()
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the second factory writer reaches the fence");
    first.commit().await.unwrap();
    writer.await.unwrap();
    assert_slots(&pool).await;
}

#[tokio::test]
async fn a_live_rewind_finishes_before_the_factory_slots_are_seeded() {
    use super::{ChainIndex, CollectionsIndex};

    let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
        return;
    };
    // Restore the deployed schema and pause the real rewind between its seed
    // delete and hint update. The pause uses a key unique to this database.
    sqlx::raw_sql(
        "DROP FUNCTION shop.refresh_collection_factory_slots() CASCADE;
         DROP INDEX shop.collection_event_factory_position_idx, shop.collection_hint_pending_proof_idx;
         DROP FUNCTION shop.collection_hint_proof_height(text, bigint);
         DROP TABLE shop.collection_factory_slots, shop.collection_factory_revision;
         CREATE FUNCTION shop.pause_test_rewind() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN PERFORM pg_advisory_xact_lock(84726); RETURN NULL; END $$;
         CREATE TRIGGER pause_test_rewind AFTER DELETE ON shop.collection_seed FOR EACH STATEMENT
             EXECUTE FUNCTION shop.pause_test_rewind();
         INSERT INTO shop.collection_event(network,block_number,log_index,block_time,kind,account,contract_address)
         VALUES ('matic',10,0,1,'proxy_created','factory','kept'),('matic',20,0,1,'proxy_created','factory','removed');
         INSERT INTO shop.collection_hint(network,factory,idx,address,finalized,verified,read_block)
         VALUES ('matic','factory',1,'removed',true,true,20)",
    )
    .execute(&pool)
    .await
    .unwrap();
    let mut pause = pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(84726)")
        .execute(&mut *pause)
        .await
        .unwrap();
    let mut rewind = pool.begin().await.unwrap();
    let rewind_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *rewind)
        .await
        .unwrap();
    let writer = tokio::spawn(async move {
        CollectionsIndex::new()
            .rewind(&mut rewind, 10)
            .await
            .unwrap();
        rewind.commit().await.unwrap();
    });
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while !sqlx::query_scalar::<_, bool>("SELECT pg_backend_pid() = ANY(pg_blocking_pids($1))")
            .bind(rewind_pid)
            .fetch_one(&mut *pause)
            .await
            .unwrap()
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let migrating = pool.clone();
        let upgrade = tokio::spawn(async move {
            crate::db::schema_migrate::migrate(
                &migrating,
                crate::db::SCHEMA_SQL,
                crate::db::MIGRATIONS_SQL,
            )
            .await
            .unwrap()
        });
        while !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT FROM pg_locks WHERE relation='shop.collection_event'::regclass
                 AND NOT granted AND $1 = ANY(pg_blocking_pids(pid)))",
        )
        .bind(rewind_pid)
        .fetch_one(&mut *pause)
        .await
        .unwrap()
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        pause.commit().await.unwrap();
        writer.await.unwrap();
        upgrade.await.unwrap();
    })
    .await
    .expect("the rewind and the factory-slot upgrade both commit");
    assert_slots(&pool).await;
    let surviving: Vec<String> =
        sqlx::query_scalar("SELECT unnest(addresses) FROM shop.collection_factory_slots")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(surviving, ["kept"]);
    let demoted: bool = sqlx::query_scalar("SELECT NOT finalized AND NOT verified AND read_block IS NULL FROM shop.collection_hint WHERE address='removed'")
        .fetch_one(&pool).await.unwrap();
    assert!(demoted);
    let replay =
        crate::db::schema_migrate::migrate(&pool, crate::db::SCHEMA_SQL, crate::db::MIGRATIONS_SQL)
            .await
            .unwrap();
    assert!(replay.created.is_empty());
    assert_slots(&pool).await;
}

#[tokio::test]
async fn future_only_hints_do_not_scan_the_pending_network() {
    let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
        return;
    };
    let mut tx = pool.begin().await.unwrap();
    sqlx::raw_sql(
        "INSERT INTO shop.chain_cursor(indexer,network,start_block,last_block,full_history)
         VALUES ('collections','matic',0,10,true);
         INSERT INTO shop.collection_hint(network,factory,idx,address,finalized,verified,read_block,read_hash)
         SELECT 'matic','factory',i,'addr-'||i,true,true,20000+i,'stored' FROM generate_series(1,6250) i;
         ANALYZE shop.collection_hint;
         UPDATE shop.collection_hint SET verified=false;
         SET LOCAL plan_cache_mode=force_generic_plan;",
    ).execute(&mut *tx).await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "PREPARE future_proof AS {}",
        super::DECIDE_FACTORY_HINTS
    )))
    .execute(&mut *tx)
    .await
    .unwrap();
    let plan: serde_json::Value = sqlx::query_scalar(
        "EXPLAIN (ANALYZE, FORMAT JSON) EXECUTE future_proof('matic', 'collections')",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    // An empty proof can filter the cursor. Scanning the competing raw-height
    // index would discard all 6,250 hints at execution time.
    let mut nodes = vec![&plan[0]["Plan"]];
    while let Some(node) = nodes.pop() {
        if node["Relation Name"] == "collection_hint" {
            assert_eq!(node["Actual Rows"].as_f64(), Some(0.0), "{node}");
            assert_eq!(
                node["Rows Removed by Filter"].as_f64().unwrap_or(0.0),
                0.0,
                "{node}"
            );
        }
        if let Some(children) = node["Plans"].as_array() {
            nodes.extend(children);
        }
    }
}
