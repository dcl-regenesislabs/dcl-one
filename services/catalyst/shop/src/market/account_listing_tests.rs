use super::*;
use crate::market::tests::support::OwnDb;
use sqlx::{Connection, Executor};

const SELLER: &str = "0x00000000000000000000000000000000000000a1";
const OTHER: &str = "0x00000000000000000000000000000000000000b2";
const COLLECTION: &str = "0x00000000000000000000000000000000000000c1";
const PAYMENT: &str = "0x000000000000000000000000000000000000aaaa";
/// A Polygon marketplace that cancels by digest.
const VENUE: &str = "0xe38ef22abe871513555cba89adfe45ab4f548ada";

async fn connect(pool: &PgPool) -> PgConnection {
    PgConnection::connect_with(&pool.connect_options())
        .await
        .unwrap()
}

fn market_state(pool: &PgPool) -> crate::market::MarketplaceState {
    crate::market::MarketplaceState::new(
        pool.clone(),
        crate::http::Outbound::for_tests(),
        crate::market::Settings::for_tests(),
    )
}

/// One Polygon collection with item 0, and its tokens 1..=5 owned by SELLER.
async fn seed(pool: &PgPool) {
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed,
             is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at)
         VALUES ('matic', '{COLLECTION}', 137, 'c', '{SELLER}', '{SELLER}', 'urn:test:{COLLECTION}', true, true, false, 1, 1, 1, now());
         INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity,
             total_supply, max_supply, available, price, name, category, created_at, updated_at, reviewed_at, mirrored_at)
         VALUES ('matic', '{COLLECTION}', 0, 137, 'wearable_v2', 'urn:test:{COLLECTION}:0', '{SELLER}', 'rare', 1, 9, 1, 1,
             'hat', 'hat', 1, 1, 1, now());
         INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, issued_id, minted_block, minted_at,
             transferred_block, transferred_log, transferred_at)
         SELECT 'matic', '{COLLECTION}', g, '{SELLER}', 0, g, 1, 1000 - g, 1, 0, 1 FROM generate_series(1, 5) g"
    )))
    .execute(pool)
    .await
    .unwrap();
}

/// A complete v3 NFT order `n` by `signer` on token `token` of COLLECTION.
fn trade(n: u32, signer: &str, token: u32) -> String {
    format!(
        "INSERT INTO shop.trades (id, network, chain_id, signature, hashed_signature, checks, signer, type, expires_at,
             effective_since, contract, created_at)
         VALUES (md5('t{n}')::uuid, 'MATIC', 137, 's{n}', 'h{n}', '{{}}', '{signer}', 'public_nft_order',
             '2100-01-01', '2020-01-01', '{VENUE}', timestamp '2025-11-01' + {n} * interval '1 second');
         INSERT INTO shop.trade_assets (id, trade_id, direction, asset_type, contract_address, extra) VALUES
             (md5('s{n}')::uuid, md5('t{n}')::uuid, 'sent', 3, '{COLLECTION}', '0x'),
             (md5('r{n}')::uuid, md5('t{n}')::uuid, 'received', 1, '{PAYMENT}', '0x');
         INSERT INTO shop.trade_assets_erc721 (asset_id, token_id) VALUES (md5('s{n}')::uuid, '{token}');
         INSERT INTO shop.trade_assets_erc20 (asset_id, amount) VALUES (md5('r{n}')::uuid, 100);
         INSERT INTO shop.trade_chain_state (trade_id, network, digest, status, folded_block)
         VALUES (md5('t{n}')::uuid, 'matic', 'd{n}', 'open', 1);"
    )
}

fn order(token: u32, seller: &str, expires_ms: i64) -> String {
    format!(
        "INSERT INTO shop.nft_order (network, contract_address, token_id, order_id, marketplace_address, status, seller,
             price, expires_at, created_at, updated_at, updated_block, updated_log)
         VALUES ('matic', '{COLLECTION}', {token}, 'o{token}', '{VENUE}', 'open', '{seller}', 1, {expires_ms}, 1, 1, 1, 0)"
    )
}

async fn exec(conn: impl sqlx::PgExecutor<'_>, sql: &str) {
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()))
        .execute(conn)
        .await
        .unwrap();
}

/// The rows as text: token rows without the bounds (with the legacy order's
/// price and creation time), offers, and the missing entries some row
/// references.
async fn rows(pool: &PgPool) -> (Vec<String>, Vec<String>, Vec<String>) {
    let tokens = sqlx::query_scalar(
        "SELECT format('%s %s %s %s %s %s %s %s %s %s %s %s %s %s %s %s', encode(seller, 'hex'), network, contract,
                token_id, kind, chain_id, owner_match, minted, item_key, transferred_block, max_transfer_block,
                backing_owner_match, legacy_expires_ms, v3_max_expires, legacy_price, legacy_created_at)
         FROM shop.account_listing_token ORDER BY 1",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    let offers = sqlx::query_scalar(
        "SELECT format('%s %s %s %s %s %s %s %s %s %s %s', encode(seller, 'hex'), network, contract, token_id, trade_id,
                recv_id, expires_at, verdict_block, excl_block, amount, venue_bit)
         FROM shop.account_listing_offer ORDER BY 1",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    let missing = sqlx::query_scalar(
        "SELECT m.item_key FROM shop.account_listing_missing m
         WHERE EXISTS (SELECT FROM shop.account_listing_token t WHERE t.item_key = m.item_key AND t.kind = 'collection')
         ORDER BY 1",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    (tokens, offers, missing)
}

/// The maintained rows equal a rebuild from the sources: the same rows,
/// bounds never below the exact ones, and no entry for a present key.
async fn assert_rebuilds(pool: &PgPool) {
    let maintained = rows(pool).await;
    let low: i64 = sqlx::query_scalar(
        "WITH exact AS (
           SELECT o.seller, o.network, o.contract, o.token_id, max(o.effective_since) AS eff, max(o.verdict_block) AS verdict,
                  max(o.excl_block) AS excl, bool_or(o.mirrored_from IS NOT NULL) AS mirrored, bit_or(o.venue_bit) AS venues
           FROM shop.account_listing_offer o GROUP BY 1, 2, 3, 4)
         SELECT count(*) FROM shop.account_listing_token t JOIN exact x USING (seller, network, contract, token_id)
         WHERE t.v3_max_effective < x.eff OR t.v3_max_verdict < x.verdict OR t.v3_max_excl < x.excl
            OR (x.mirrored AND NOT t.v3_any_mirrored) OR (t.v3_venue_mask & x.venues) <> x.venues",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(low, 0, "a bound below the exact one");
    let present: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM shop.account_listing_missing m WHERE NOT shop.account_listing_item_absent(m.item_key)",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(present, 0, "a missing entry for a present key");
    exec(
        pool,
        "DELETE FROM shop.account_listing_offer; DELETE FROM shop.account_listing_token;
         DELETE FROM shop.account_listing_missing",
    )
    .await;
    build(pool).await.unwrap();
    assert_eq!(maintained, rows(pool).await);
}

/// A writer's commit; on a serialization failure, its statements again in a
/// new transaction, as the real writers retry.
async fn committed(pool: &PgPool, result: sqlx::Result<()>, iso: &str, statements: &str) {
    match result {
        Ok(()) => {}
        Err(e) if e.as_database_error().and_then(|d| d.code()).as_deref() == Some("40001") => {
            let mut conn = connect(pool).await;
            exec(
                &mut conn,
                &format!("BEGIN ISOLATION LEVEL {iso}; {statements}; COMMIT"),
            )
            .await;
        }
        Err(e) => panic!("{e}"),
    }
}

async fn wait_blocked(pool: &PgPool, pid: i32) {
    for _ in 0..500 {
        let blocked: bool = sqlx::query_scalar("SELECT cardinality(pg_blocking_pids($1)) > 0")
            .bind(pid)
            .fetch_one(pool)
            .await
            .unwrap();
        if blocked {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let state: Option<(String, String)> = sqlx::query_as(
        "SELECT coalesce(state, ''), coalesce(left(query, 200), '') FROM pg_stat_activity WHERE pid = $1",
    )
    .bind(pid)
    .fetch_optional(pool)
    .await
    .unwrap();
    panic!("session {pid} never blocked: {state:?}");
}

async fn pid(conn: &mut PgConnection) -> i32 {
    sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(conn)
        .await
        .unwrap()
}

/// A writer that also inserts `k` into this table after a holder of `k`
/// finishes its commit phase, then waits at the deferred uniqueness check
/// while the holder keeps its row uncommitted: a pause after the commit
/// phase, identities still held.
async fn pause_table(pool: &PgPool) {
    exec(
        pool,
        "CREATE TABLE public.commit_pause (k integer, CONSTRAINT commit_pause_k UNIQUE (k) DEFERRABLE INITIALLY DEFERRED)",
    )
    .await;
}

async fn hold_pause(pool: &PgPool, k: i32) -> PgConnection {
    let mut holder = connect(pool).await;
    exec(
        &mut holder,
        &format!("BEGIN; INSERT INTO public.commit_pause VALUES ({k})"),
    )
    .await;
    holder
}

#[tokio::test]
async fn capture_starts_with_the_first_build_and_reads_switch_on_activation() {
    let Some(db) = OwnDb::create("account_capture").await else {
        return;
    };
    let pool = &db.pool;
    seed(pool).await;
    exec(pool, &order(1, SELLER, 4102444800000)).await;
    let count = async || {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM shop.account_listing_token")
            .fetch_one(pool)
            .await
            .unwrap()
    };
    // Before the first build nothing is captured.
    assert_eq!(count().await, 0);
    let mut conn = pool.acquire().await.unwrap();
    assert!(matches!(
        mode(&mut conn, Utc::now()).await.unwrap(),
        Mode::Exact("pre_cutover")
    ));

    // A repeatable-read writer whose snapshot predates the build start fails
    // to serialize on its first captured write.
    let mut stale = connect(pool).await;
    stale
        .execute("BEGIN ISOLATION LEVEL REPEATABLE READ")
        .await
        .unwrap();
    stale.execute("SELECT 1").await.unwrap();
    let epoch = build(pool).await.unwrap();
    assert_eq!(count().await, 1);
    let late = sqlx::raw_sql(sqlx::AssertSqlSafe(order(2, SELLER, 4102444800000)))
        .execute(&mut stale)
        .await
        .unwrap_err();
    assert_eq!(
        late.as_database_error().unwrap().code().as_deref(),
        Some("40001")
    );
    stale.execute("ROLLBACK").await.unwrap();

    assert!(matches!(
        mode(&mut conn, Utc::now()).await.unwrap(),
        Mode::Exact("not_activated")
    ));
    activate(pool, epoch).await.unwrap();
    assert!(matches!(mode(&mut conn, Utc::now()).await.unwrap(), Mode::Serving(e) if e == epoch));
    // Constants that are not this binary's turn the reader off.
    exec(
        &mut *conn,
        "UPDATE shop.account_listing_venue SET requires_digest = NOT requires_digest WHERE bit = 1",
    )
    .await;
    assert!(matches!(
        mode(&mut conn, Utc::now()).await.unwrap(),
        Mode::Exact("configuration_cutover")
    ));
    exec(
        &mut *conn,
        "UPDATE shop.account_listing_venue SET requires_digest = NOT requires_digest WHERE bit = 1",
    )
    .await;
    deactivate(pool).await.unwrap();
    assert!(matches!(
        mode(&mut conn, Utc::now()).await.unwrap(),
        Mode::Exact("not_activated")
    ));
    // A manual build of a served deployment is not served until activated.
    activate(pool, epoch).await.unwrap();
    let next = build(pool).await.unwrap();
    assert!(matches!(
        mode(&mut conn, Utc::now()).await.unwrap(),
        Mode::Exact("not_activated")
    ));
    activate(pool, next).await.unwrap();
    assert!(matches!(mode(&mut conn, Utc::now()).await.unwrap(), Mode::Serving(e) if e == next));
    drop(conn);
    db.drop().await;
}

#[tokio::test]
async fn maintained_rows_equal_a_rebuild_after_source_writes() {
    let Some(db) = OwnDb::create("account_rebuild").await else {
        return;
    };
    let pool = &db.pool;
    seed(pool).await;
    build(pool).await.unwrap();
    for sql in [
        order(1, SELLER, 4102444800000),
        // Re-listed at the same expiry: the commit phase rewrites the row
        // with an unchanged `legacy_expires_ms`, and the token row trigger
        // reprices it all the same.
        "UPDATE shop.nft_order SET price = 5, created_at = 2 WHERE token_id = 1".to_owned(),
        trade(1, SELLER, 2),
        trade(2, SELLER, 2),
        trade(3, OTHER, 3),
        order(4, SELLER, 1),
        // A transfer away and the new owner's own listing.
        format!("UPDATE shop.nft SET owner = '{OTHER}', transferred_block = 2 WHERE token_id = 3"),
        // A cancellation, a verdict and an excluding event.
        format!(
            "INSERT INTO shop.trade_cancellations (target_hashed_signature, kind, signer, signature) VALUES ('h2', 'signer', '{SELLER}', 'c2')"
        ),
        "UPDATE shop.trade_chain_state SET folded_block = 7 WHERE trade_id = md5('t1')::uuid"
            .to_owned(),
        // A received leg's price edit and a closed legacy order.
        "UPDATE shop.trade_assets_erc20 SET amount = 7 WHERE asset_id = md5('r1')::uuid".to_owned(),
        "UPDATE shop.nft_order SET status = 'cancelled' WHERE token_id = 4".to_owned(),
        // The item goes: the rows on it reference an absent key.
        format!("DELETE FROM shop.items WHERE contract_address = '{COLLECTION}'"),
    ] {
        exec(pool, &sql).await;
    }
    let missing: Vec<String> =
        sqlx::query_scalar("SELECT item_key FROM shop.account_listing_missing")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(missing, vec![format!("matic:{COLLECTION}:0")]);
    assert_rebuilds(pool).await;
    db.drop().await;
}

/// The v3.3 verdict's schedule: a new reference to a catalogue key while the
/// only other one goes and the item is deleted. One writer is held after its
/// commit phase, its collection identity still held: the token writer
/// (shared) while the reference's removal and the item delete commit, or the
/// catalogue writer (exclusive) while the token writer commits. The entry
/// must exist at the end in both orders and at both isolations.
#[tokio::test]
async fn a_new_reference_and_an_item_delete_meet_on_the_collection() {
    for (token_first, catalogue_iso) in [
        (true, "READ COMMITTED"),
        (false, "READ COMMITTED"),
        (true, "REPEATABLE READ"),
        (false, "REPEATABLE READ"),
        (true, "SERIALIZABLE"),
        (false, "SERIALIZABLE"),
    ] {
        let Some(db) = OwnDb::create("account_reference_race").await else {
            return;
        };
        let pool = &db.pool;
        seed(pool).await;
        pause_table(pool).await;
        build(pool).await.unwrap();
        exec(pool, &trade(41, SELLER, 1)).await;

        let (mut a, mut b) = (connect(pool).await, connect(pool).await);
        let (a_pid, b_pid) = (pid(&mut a).await, pid(&mut b).await);
        let pause = "INSERT INTO public.commit_pause VALUES (1)";
        let (a_writes, b_writes) = {
            let a = trade(42, SELLER, 2);
            let b = format!("DELETE FROM shop.items WHERE contract_address = '{COLLECTION}'");
            if token_first {
                (format!("{a}; {pause}"), b)
            } else {
                (a, format!("{b}; {pause}"))
            }
        };
        // The holder's row comes first: a deferred uniqueness recheck is
        // queued only for an insert that met a conflict.
        let holder = hold_pause(pool, 1).await;
        a.execute("BEGIN").await.unwrap();
        exec(&mut a, &a_writes).await;
        let remove_first = "BEGIN; DELETE FROM shop.trades WHERE id = md5('t41')::uuid; COMMIT;";
        let begin_b = format!("BEGIN ISOLATION LEVEL {catalogue_iso}; {b_writes}");
        // The held writer's retry runs without the pause row.
        let a_retry = trade(42, SELLER, 2);
        let b_retry = format!("DELETE FROM shop.items WHERE contract_address = '{COLLECTION}'");
        if token_first {
            let commit_a = tokio::spawn(async move { a.execute("COMMIT").await.map(|_| ()) });
            wait_blocked(pool, a_pid).await;
            exec(pool, remove_first).await;
            // B's snapshot sees neither the old reference nor A's new one.
            exec(&mut b, &begin_b).await;
            let commit_b = tokio::spawn(async move { b.execute("COMMIT").await.map(|_| ()) });
            wait_blocked(pool, b_pid).await;
            drop(holder);
            committed(pool, commit_a.await.unwrap(), "READ COMMITTED", &a_retry).await;
            committed(pool, commit_b.await.unwrap(), catalogue_iso, &b_retry).await;
        } else {
            exec(&mut b, &begin_b).await;
            let commit_b = tokio::spawn(async move { b.execute("COMMIT").await.map(|_| ()) });
            wait_blocked(pool, b_pid).await;
            let commit_a = tokio::spawn(async move { a.execute("COMMIT").await.map(|_| ()) });
            wait_blocked(pool, a_pid).await;
            drop(holder);
            committed(pool, commit_b.await.unwrap(), catalogue_iso, &b_retry).await;
            committed(pool, commit_a.await.unwrap(), "READ COMMITTED", &a_retry).await;
            exec(pool, remove_first).await;
        }
        let missing: Vec<String> =
            sqlx::query_scalar("SELECT item_key FROM shop.account_listing_missing")
                .fetch_all(pool)
                .await
                .unwrap();
        assert_eq!(
            missing,
            vec![format!("matic:{COLLECTION}:0")],
            "token_first={token_first} {catalogue_iso}"
        );
        assert_rebuilds(pool).await;
        db.drop().await;
    }
}

/// Shared holders do not starve an exclusive one: with two token writers
/// holding the collection shared and a catalogue writer waiting for it, a
/// third token writer waits behind the catalogue writer.
#[tokio::test]
async fn a_waiting_catalogue_writer_is_not_overtaken_by_new_shared_holders() {
    let Some(db) = OwnDb::create("account_fair_collection").await else {
        return;
    };
    let pool = &db.pool;
    seed(pool).await;
    pause_table(pool).await;
    build(pool).await.unwrap();
    let (h1, h2) = (hold_pause(pool, 1).await, hold_pause(pool, 2).await);
    let mut writers = Vec::new();
    for (n, k) in [(51, 1), (52, 2)] {
        let mut w = connect(pool).await;
        let p = pid(&mut w).await;
        exec(
            &mut w,
            &format!(
                "BEGIN; {}; INSERT INTO public.commit_pause VALUES ({k})",
                trade(n, SELLER, n - 50)
            ),
        )
        .await;
        writers.push(tokio::spawn(async move {
            w.execute("COMMIT").await.map(|_| ())
        }));
        wait_blocked(pool, p).await;
    }
    let mut catalogue = connect(pool).await;
    let catalogue_pid = pid(&mut catalogue).await;
    exec(
        &mut catalogue,
        &format!("BEGIN; DELETE FROM shop.items WHERE contract_address = '{COLLECTION}'"),
    )
    .await;
    let catalogue = tokio::spawn(async move { catalogue.execute("COMMIT").await.map(|_| ()) });
    wait_blocked(pool, catalogue_pid).await;
    let mut third = connect(pool).await;
    let third_pid = pid(&mut third).await;
    exec(&mut third, &format!("BEGIN; {}", trade(53, SELLER, 3))).await;
    let third = tokio::spawn(async move { third.execute("COMMIT").await.map(|_| ()) });
    wait_blocked(pool, third_pid).await;
    let behind: bool = sqlx::query_scalar("SELECT $2 = ANY (pg_blocking_pids($1))")
        .bind(third_pid)
        .bind(catalogue_pid)
        .fetch_one(pool)
        .await
        .unwrap();
    assert!(
        behind,
        "the third shared request was not queued behind the waiting exclusive one"
    );
    drop((h1, h2));
    for w in writers {
        w.await.unwrap().unwrap();
    }
    catalogue.await.unwrap().unwrap();
    third.await.unwrap().unwrap();
    assert_rebuilds(pool).await;
    db.drop().await;
}

/// A catalogue key the catalogue lacks turns the narrow reader off; the wide
/// one hides the collection rows on it, and only those.
#[tokio::test]
async fn the_wide_reader_hides_rows_on_missing_catalogue_keys() {
    let Some(db) = OwnDb::create("account_wide").await else {
        return;
    };
    let pool = &db.pool;
    seed(pool).await;
    exec(pool, &order(1, SELLER, 4102444800000)).await;
    exec(pool, &order(2, SELLER, 4102444800000)).await;
    build(pool).await.unwrap();
    let sources = crate::market::nft_reads::Sources {
        collections: true,
        ..Default::default()
    };
    let mut conn = pool.acquire().await.unwrap();
    let total = async |conn: &mut PgConnection| {
        page_keys(conn, SELLER, sources, &[], Utc::now(), None)
            .await
            .unwrap()
            .1
    };
    assert_eq!(total(&mut conn).await, 2);
    // Token 2 moves to an item the catalogue lacks.
    exec(pool, &format!("UPDATE shop.nft SET item_id = 7 WHERE contract_address = '{COLLECTION}' AND token_id = 2")).await;
    let missing: Vec<String> =
        sqlx::query_scalar("SELECT item_key FROM shop.account_listing_missing")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(missing, vec![format!("matic:{COLLECTION}:7")]);
    let (keys, n) = page_keys(&mut conn, SELLER, sources, &[], Utc::now(), None)
        .await
        .unwrap();
    assert_eq!((keys.len(), n), (1, 1));
    assert_eq!(keys[0].token_id, "1");
    drop(conn);
    assert_rebuilds(pool).await;
    db.drop().await;
}

#[tokio::test]
async fn online_truncate_is_refused_and_an_offline_reset_needs_a_new_build() {
    let Some(db) = OwnDb::create("account_reset").await else {
        return;
    };
    let pool = &db.pool;
    seed(pool).await;
    exec(pool, &order(1, SELLER, 4102444800000)).await;
    let epoch = build(pool).await.unwrap();
    activate(pool, epoch).await.unwrap();
    for table in [
        "shop.nft_order",
        "shop.account_listing_token",
        "shop.land_data",
    ] {
        let mut tx = pool.begin().await.unwrap();
        exec(
            &mut *tx,
            "SET LOCAL shop.account_listing_offline_reset = on",
        )
        .await;
        let err = sqlx::raw_sql(sqlx::AssertSqlSafe(format!("TRUNCATE {table} CASCADE")))
            .execute(&mut *tx)
            .await
            .unwrap_err();
        assert_eq!(
            err.as_database_error().unwrap().code().as_deref(),
            Some("55000"),
            "{table}"
        );
        assert!(
            err.to_string().contains("account-listings-stop"),
            "{table}: {err}"
        );
        tx.rollback().await.unwrap();
    }
    // Offline: capture stopped. The Account guard fires before the table's
    // own and names its setting; with both set, the reset goes through and
    // the next build starts clean.
    assert!(stop(pool).await.unwrap());
    assert!(!stop(pool).await.unwrap());
    let mut tx = pool.begin().await.unwrap();
    exec(&mut *tx, "SET LOCAL shop.trade_listing_offline_reset = on").await;
    let err = sqlx::raw_sql("TRUNCATE shop.nft_order")
        .execute(&mut *tx)
        .await
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("set shop.account_listing_offline_reset = on"),
        "{err}"
    );
    tx.rollback().await.unwrap();
    exec(
        pool,
        "BEGIN; SET LOCAL shop.account_listing_offline_reset = on; SET LOCAL shop.trade_listing_offline_reset = on;
         TRUNCATE shop.nft_order, shop.account_listing_token, shop.account_listing_offer; COMMIT;",
    )
    .await;
    let mut conn = pool.acquire().await.unwrap();
    assert!(matches!(
        mode(&mut conn, Utc::now()).await.unwrap(),
        Mode::Exact("pre_cutover")
    ));
    let next = build(pool).await.unwrap();
    assert!(next > epoch);
    assert_eq!(rows(pool).await.0.len(), 0);
    drop(conn);
    db.drop().await;
}

/// `ACCOUNT_LISTINGS=off` stops capture as well as serving: source writes
/// capture nothing, the pruner names nothing, and turning it on again
/// rebuilds from the sources.
#[tokio::test]
async fn the_off_switch_stops_capture_and_turning_it_on_rebuilds() {
    let Some(db) = OwnDb::create("account_off").await else {
        return;
    };
    let pool = &db.pool;
    let state = market_state(pool);
    seed(pool).await;
    exec(pool, &order(1, SELLER, 4102444800000)).await;
    ensure(&state, Switch::Serve).await.unwrap();
    assert_eq!(rows(pool).await.0.len(), 1);

    ensure(&state, Switch::Off).await.unwrap();
    let state_row: (bool, bool, bool) =
        sqlx::query_as("SELECT capturing, built, serving FROM shop.account_listing_state")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(state_row, (false, false, false));
    let mut conn = pool.acquire().await.unwrap();
    assert!(matches!(
        mode(&mut conn, Utc::now()).await.unwrap(),
        Mode::Exact("pre_cutover")
    ));
    exec(pool, &order(2, SELLER, 4102444800000)).await;
    exec(pool, &trade(3, SELLER, 3)).await;
    let captured: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM shop.account_listing_capture) + (SELECT count(*) FROM shop.account_listing_commit_marker)",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(captured, 0);
    assert_eq!(rows(pool).await.0.len(), 1);
    // Every row is expired by this clock, yet nothing is named or pruned.
    let far = chrono::NaiveDate::from_ymd_opt(2200, 1, 1)
        .unwrap()
        .and_hms_opt(0, 0, 0)
        .unwrap();
    assert_eq!(prune(pool, far).await.unwrap(), 0);
    assert_eq!(rows(pool).await.0.len(), 1);
    // A second pass changes nothing.
    ensure(&state, Switch::Off).await.unwrap();

    ensure(&state, Switch::Serve).await.unwrap();
    assert!(matches!(
        mode(&mut conn, Utc::now()).await.unwrap(),
        Mode::Serving(_)
    ));
    assert_eq!(rows(pool).await.0.len(), 3);
    drop(conn);
    assert_rebuilds(pool).await;
    db.drop().await;
}

/// The fast reader takes the default Account page (an owner, on sale, 24
/// from 0) and every seller's on-sale page up to `first + skip` = 1,000,
/// social emotes not excluded, on a mainnet catalogue. Any other filter,
/// page or catalogue goes to the exact reader. Every page of those filters,
/// in or past the window, keeps the account order.
#[test]
fn only_the_account_pages_take_the_rows() {
    use crate::land_authz::{LAND_MAINNET, LAND_SEPOLIA};
    use crate::market::nft_reads::{account_on_sale_filters, account_on_sale_page};
    let base = format!("owner={SELLER}&isOnSale=true&first=24&skip=0");
    let parse = |query: &str| {
        let pairs: Vec<(String, String)> = url::form_urlencoded::parse(query.as_bytes())
            .into_owned()
            .collect();
        crate::market::nfts::parse_filters(&pairs)
            .unwrap_or_else(|_| panic!("{query} does not parse"))
    };
    let gate = |query: &str, land| {
        let f = parse(query);
        let (first, skip) = crate::market::nfts::index_page(&f);
        account_on_sale_page(&f, first, skip, land)
    };
    let ordered = |query: &str| account_on_sale_filters(&parse(query), None);
    assert!(gate(&base, None));
    assert!(gate(&base, Some(LAND_MAINNET)));
    assert!(gate(&format!("{base}&includeSocialEmotes=true"), None));
    // `newest` is the default sort, named or not.
    assert!(gate(&format!("{base}&sortBy=newest"), None));
    assert!(gate("isOnSale=true&first=24&skip=0&sortBy=newest", None));
    assert!(ordered("isOnSale=true&first=24&skip=1000&sortBy=newest"));
    // `skip` defaults to 0; `first` defaults to 100.
    assert!(gate(
        &format!("owner={SELLER}&isOnSale=true&first=24"),
        None
    ));
    assert!(!gate(&base, Some(LAND_SEPOLIA)));
    for query in [
        format!("owner={SELLER}&isOnSale=true"),
        format!("owner={SELLER}&isOnSale=true&first=25&skip=0"),
        format!("owner={SELLER}&isOnSale=true&first=12&skip=0"),
        format!("owner={SELLER}&isOnSale=true&first=24&skip=24"),
        format!("owner={SELLER}&isOnSale=false&first=24&skip=0"),
        format!("owner={SELLER}&first=24&skip=0"),
    ] {
        assert!(!gate(&query, None), "{query}");
    }
    // Every seller's page: any window up to first + skip = 1,000, `first`
    // capped at 100 as every read caps it.
    for query in [
        "isOnSale=true",
        "isOnSale=true&first=24&skip=0",
        "isOnSale=true&first=1&skip=999",
        "isOnSale=true&first=100&skip=900",
        "isOnSale=true&first=500&skip=900",
        "isOnSale=true&first=24&skip=48&includeSocialEmotes=true",
    ] {
        assert!(gate(query, None), "{query}");
        assert!(gate(query, Some(LAND_MAINNET)), "{query}");
        assert!(!gate(query, Some(LAND_SEPOLIA)), "{query}");
    }
    for query in [
        "isOnSale=true&first=0&skip=0",
        "isOnSale=true&first=2&skip=999",
        "isOnSale=true&first=100&skip=901",
        "isOnSale=false&first=24&skip=0",
        "first=24&skip=0",
    ] {
        assert!(!gate(query, None), "{query}");
    }
    // Past the window the exact reader keeps the account order, so paging
    // across the edge reads one order.
    for query in [
        "isOnSale=true&first=2&skip=999",
        "isOnSale=true&first=24&skip=5000",
        "isOnSale=true&first=0&skip=0",
        &format!("owner={SELLER}&isOnSale=true&first=24&skip=24"),
        &format!("owner={SELLER}&isOnSale=true"),
    ] {
        assert!(ordered(query), "{query}");
    }
    for query in [
        "isOnSale=false&first=24&skip=1000",
        "first=24&skip=1000",
        "isOnSale=true&first=24&skip=1000&sortBy=recently_listed",
        "isOnSale=true&first=24&skip=1000&includeSocialEmotes=false",
    ] {
        assert!(!ordered(query), "{query}");
    }
    for extra in [
        "includeSocialEmotes=false",
        "sortBy=recently_listed",
        "sortBy=cheapest",
        "sortBy=name",
        "sortBy=recently_sold",
        "category=wearable",
        "category=parcel",
        "network=MATIC",
        "network=ETHEREUM",
        "contractAddress=0x00000000000000000000000000000000000000c1",
        "contractAddress=0x00000000000000000000000000000000000000c1&tokenId=1",
        "itemId=0",
        "itemRarity=rare",
        "search=hat",
        "creator=0x00000000000000000000000000000000000000c2",
        "isLand=true",
        "isWearableHead=true",
        "isWearableAccessory=true",
        "isWearableSmart=true",
        "wearableCategory=hat",
        "wearableGender=male",
        "emoteCategory=dance",
        "emoteGender=female",
        "emotePlayMode=loop",
        "emoteHasGeometry=true",
        "emoteHasSound=true",
        "emoteOutcomeType=simple_outcome",
        "isOnRent=true",
        "rentalStatus=open",
        "rentalDays=1",
        "adjacentToRoad=true",
        "minDistanceToPlaza=1",
        "maxDistanceToPlaza=1",
        "minEstateSize=1",
        "maxEstateSize=1",
        "minPrice=1",
        "maxPrice=1",
        "id=0x00000000000000000000000000000000000000c1-1",
    ] {
        assert!(!gate(&format!("{base}&{extra}"), None), "{extra}");
        assert!(
            !gate(&format!("isOnSale=true&first=24&skip=0&{extra}"), None),
            "{extra}"
        );
        assert!(
            !ordered(&format!("isOnSale=true&first=24&skip=1000&{extra}")),
            "{extra}"
        );
    }
}

#[tokio::test]
async fn pruning_drops_expired_rows_and_an_older_clock_reads_exact() {
    let Some(db) = OwnDb::create("account_prune").await else {
        return;
    };
    let pool = &db.pool;
    seed(pool).await;
    let now = Utc::now();
    exec(
        pool,
        &order(
            1,
            SELLER,
            (now - chrono::Duration::days(2)).timestamp_millis(),
        ),
    )
    .await;
    exec(
        pool,
        &order(
            2,
            SELLER,
            (now + chrono::Duration::days(2)).timestamp_millis(),
        ),
    )
    .await;
    exec(
        pool,
        &trade(3, SELLER, 3).replace("'2100-01-01'", "now() - interval '2 days'"),
    )
    .await;
    let epoch = build(pool).await.unwrap();
    activate(pool, epoch).await.unwrap();
    assert_eq!(rows(pool).await.0.len(), 3);
    let before = (now - chrono::Duration::days(1)).naive_utc();
    assert_eq!(prune(pool, before).await.unwrap(), 2);
    let tokens: Vec<String> =
        sqlx::query_scalar("SELECT token_id::text FROM shop.account_listing_token ORDER BY 1")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(tokens, vec!["2"]);
    assert_eq!(rows(pool).await.1.len(), 0);
    let mut conn = pool.acquire().await.unwrap();
    assert!(matches!(
        mode(&mut conn, now).await.unwrap(),
        Mode::Serving(_)
    ));
    assert!(matches!(
        mode(&mut conn, now - chrono::Duration::days(3))
            .await
            .unwrap(),
        Mode::Exact("pruned_clock")
    ));
    // An extension after the prune brings the row back.
    exec(
        pool,
        &format!(
            "UPDATE shop.nft_order SET expires_at = {} WHERE token_id = 1",
            (now + chrono::Duration::days(3)).timestamp_millis()
        ),
    )
    .await;
    assert_eq!(rows(pool).await.0.len(), 2);
    drop(conn);
    assert_rebuilds(pool).await;
    db.drop().await;
}

/// Nothing is installed by the schema: the index role's job installs, builds
/// and serves under `ACCOUNT_LISTINGS`, and rebuilds when the built rows'
/// constants are not this binary's.
#[tokio::test]
async fn the_index_job_installs_builds_and_serves_by_its_switch() {
    let Some(db) = OwnDb::create("account_job").await else {
        return;
    };
    let pool = &db.pool;
    let state = market_state(pool);
    seed(pool).await;
    exec(pool, &order(1, SELLER, 4102444800000)).await;
    let triggers = async || {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM pg_trigger WHERE tgname IN ('account_listing_capture', 'account_listing_online_reset')",
        )
        .fetch_one(pool)
        .await
        .unwrap()
    };
    assert_eq!(triggers().await, 0);
    let mut conn = pool.acquire().await.unwrap();
    ensure(&state, Switch::Off).await.unwrap();
    assert_eq!(triggers().await, 0);
    assert!(matches!(
        mode(&mut conn, Utc::now()).await.unwrap(),
        Mode::Exact("pre_cutover")
    ));

    ensure(&state, Switch::Serve).await.unwrap();
    let expected: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM shop.account_listing_installs() WHERE object <> 'nft_contract_refold_owed_idx'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(triggers().await, expected);
    let Mode::Serving(epoch) = mode(&mut conn, Utc::now()).await.unwrap() else {
        panic!("not serving after the job");
    };
    assert_eq!(rows(pool).await.0.len(), 1);
    // A second pass changes nothing.
    ensure(&state, Switch::Serve).await.unwrap();
    assert!(matches!(mode(&mut conn, Utc::now()).await.unwrap(), Mode::Serving(e) if e == epoch));

    ensure(&state, Switch::Build).await.unwrap();
    assert!(matches!(
        mode(&mut conn, Utc::now()).await.unwrap(),
        Mode::Exact("not_activated")
    ));
    // An operator's rollback holds: the job builds but does not serve.
    ensure(&state, Switch::Serve).await.unwrap();
    assert!(matches!(mode(&mut conn, Utc::now()).await.unwrap(), Mode::Serving(e) if e == epoch));
    rollback(pool).await.unwrap();
    ensure(&state, Switch::Serve).await.unwrap();
    assert!(matches!(
        mode(&mut conn, Utc::now()).await.unwrap(),
        Mode::Exact("rollback")
    ));
    activate(pool, epoch).await.unwrap();
    ensure(&state, Switch::Serve).await.unwrap();
    assert!(matches!(mode(&mut conn, Utc::now()).await.unwrap(), Mode::Serving(e) if e == epoch));

    // Constants that are not this binary's: the next pass rebuilds and serves.
    exec(
        &mut *conn,
        "UPDATE shop.account_listing_state SET registrar = 'other'",
    )
    .await;
    ensure(&state, Switch::Serve).await.unwrap();
    assert!(matches!(mode(&mut conn, Utc::now()).await.unwrap(), Mode::Serving(e) if e > epoch));
    drop(conn);
    assert_rebuilds(pool).await;
    db.drop().await;
}

/// The job serves rows only when the sampled sellers' pages read the same
/// through both readers: a row that differs keeps the exact reader.
#[tokio::test]
async fn a_row_that_differs_from_the_exact_reader_is_not_served() {
    let Some(db) = OwnDb::create("account_parity").await else {
        return;
    };
    let pool = &db.pool;
    let state = market_state(pool);
    seed(pool).await;
    exec(pool, &order(1, SELLER, 4102444800000)).await;
    ensure(&state, Switch::Build).await.unwrap();
    let mut conn = pool.acquire().await.unwrap();
    assert!(matches!(
        mode(&mut conn, Utc::now()).await.unwrap(),
        Mode::Exact("not_activated")
    ));
    let epoch: i64 = sqlx::query_scalar("SELECT epoch FROM shop.account_listing_state")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(parity(&state, epoch).await.unwrap(), None);

    // The seller's only listed token, lost by the rows: the seller is
    // picked from the orders and its total differs.
    exec(
        pool,
        "DELETE FROM shop.account_listing_token WHERE token_id = 1",
    )
    .await;
    let difference = parity(&state, epoch).await.unwrap().unwrap();
    assert!(difference.contains(SELLER), "{difference}");
    assert!(ensure(&state, Switch::Serve).await.is_err());
    assert!(matches!(
        mode(&mut conn, Utc::now()).await.unwrap(),
        Mode::Exact("not_activated")
    ));

    // A rebuild restores the row; the next pass serves it.
    exec(
        pool,
        "UPDATE shop.account_listing_state SET registrar = 'other'",
    )
    .await;
    ensure(&state, Switch::Serve).await.unwrap();
    assert!(matches!(mode(&mut conn, Utc::now()).await.unwrap(), Mode::Serving(e) if e > epoch));
    drop(conn);
    db.drop().await;
}

/// An install waits at most its lock timeout for a table's writer and
/// retries; the build that follows reads what that writer committed.
#[tokio::test]
async fn a_writer_in_flight_at_install_is_read_by_the_build() {
    let Some(db) = OwnDb::create("account_install_busy").await else {
        return;
    };
    let pool = &db.pool;
    seed(pool).await;
    let mut writer = connect(pool).await;
    exec(
        &mut writer,
        &format!("BEGIN; {}", order(1, SELLER, 4102444800000)),
    )
    .await;
    // nft_order is busy: its trigger waits, the others go in.
    let (created, missing) = install(pool).await.unwrap();
    assert!(
        created > 0 && missing >= 1,
        "{created} created, {missing} missing"
    );
    let build = tokio::spawn({
        let pool = pool.clone();
        async move { build(&pool).await }
    });
    tokio::time::sleep(Duration::from_secs(3)).await;
    exec(&mut writer, "COMMIT").await;
    build.await.unwrap().unwrap();
    assert_eq!(install(pool).await.unwrap(), (0, 0));
    assert_eq!(rows(pool).await.0.len(), 1);
    assert_rebuilds(pool).await;
    db.drop().await;
}

/// The enumeration and the pages wait for every writer whose transaction is
/// older than the capture start: it may have written without capture.
#[tokio::test]
async fn build_pages_wait_for_writers_older_than_the_capture_start() {
    let Some(db) = OwnDb::create("account_settle").await else {
        return;
    };
    let pool = &db.pool;
    seed(pool).await;
    assert_eq!(install(pool).await.unwrap().1, 0);
    // A writer with an id, uncaptured (capture is off), still open.
    let mut writer = connect(pool).await;
    exec(
        &mut writer,
        &format!("BEGIN; {}", order(1, SELLER, 4102444800000)),
    )
    .await;
    let c = constants();
    let (build_id, epoch): (i64, i64) = sqlx::query_as(
        "SELECT build_id, epoch FROM shop.account_listing_begin($1, $2, $3, $4, $5, $6)",
    )
    .bind(&c.registrar)
    .bind(&c.land_registry)
    .bind(&c.estate_registry)
    .bind(&c.land_backed)
    .bind(c.eth_chain)
    .bind(c.matic_chain)
    .fetch_one(pool)
    .await
    .unwrap();
    let settled = async || {
        sqlx::query_scalar::<_, bool>("SELECT shop.account_listing_capture_settled()")
            .fetch_one(pool)
            .await
            .unwrap()
    };
    // No point yet: nothing is settled.
    assert!(!settled().await);
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT shop.account_listing_capture_mark()")
            .fetch_one(pool)
            .await
            .unwrap()
    );
    assert!(!settled().await);
    for refused in [
        "SELECT shop.account_listing_build_enumerate($1, $2)",
        "SELECT shop.account_listing_build_page($1, $2, 16)",
    ] {
        let refused = sqlx::query(refused)
            .bind(build_id)
            .bind(epoch)
            .execute(pool)
            .await
            .unwrap_err();
        assert_eq!(
            refused.as_database_error().unwrap().code().as_deref(),
            Some("55000")
        );
    }
    exec(&mut writer, "COMMIT").await;
    // Other sessions on the cluster may hold older transactions for a while.
    let started = Instant::now();
    while !settled().await {
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "never settled after the writer ended"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    db.drop().await;
}

/// A READ COMMITTED writer whose trigger reads capture off while the build
/// start is still open, and that stays open after the start commits, is
/// waited for: its id may follow the start's, so only a point taken after
/// the start committed covers it. The build then reads its write.
#[tokio::test]
async fn a_writer_that_read_capture_off_inside_the_start_is_read_by_the_build() {
    let Some(db) = OwnDb::create("account_start_window").await else {
        return;
    };
    let pool = &db.pool;
    seed(pool).await;
    assert_eq!(install(pool).await.unwrap().1, 0);
    // The start, held between its first write and its commit.
    let mut start = connect(pool).await;
    exec(&mut start, "BEGIN").await;
    let c = constants();
    sqlx::query("SELECT build_id, epoch FROM shop.account_listing_begin($1, $2, $3, $4, $5, $6)")
        .bind(&c.registrar)
        .bind(&c.land_registry)
        .bind(&c.estate_registry)
        .bind(&c.land_backed)
        .bind(c.eth_chain)
        .bind(c.matic_chain)
        .execute(&mut start)
        .await
        .unwrap();
    // In the start's transaction there is no point to take.
    let early = sqlx::query("SELECT shop.account_listing_capture_mark()")
        .execute(&mut start)
        .await
        .unwrap_err();
    assert_eq!(
        early.as_database_error().unwrap().code().as_deref(),
        Some("55000")
    );
    exec(&mut start, "ROLLBACK; BEGIN").await;
    sqlx::query("SELECT build_id, epoch FROM shop.account_listing_begin($1, $2, $3, $4, $5, $6)")
        .bind(&c.registrar)
        .bind(&c.land_registry)
        .bind(&c.estate_registry)
        .bind(&c.land_backed)
        .bind(c.eth_chain)
        .bind(c.matic_chain)
        .execute(&mut start)
        .await
        .unwrap();
    // Its trigger reads capture off (the start is uncommitted); it stays open.
    let mut writer = connect(pool).await;
    exec(
        &mut writer,
        &format!("BEGIN; {}", order(2, SELLER, 4102444800000)),
    )
    .await;
    exec(&mut start, "COMMIT").await;
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT shop.account_listing_capture_mark()")
            .fetch_one(pool)
            .await
            .unwrap()
    );
    let settled = async || {
        sqlx::query_scalar::<_, bool>("SELECT shop.account_listing_capture_settled()")
            .fetch_one(pool)
            .await
            .unwrap()
    };
    assert!(
        !settled().await,
        "settled while a writer that read capture off is open"
    );
    let building = tokio::spawn({
        let pool = pool.clone();
        async move { build(&pool).await }
    });
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(
        !building.is_finished(),
        "the build ran while that writer was open"
    );
    exec(&mut writer, "COMMIT").await;
    building.await.unwrap().unwrap();
    let listed: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM shop.account_listing_token WHERE token_id = 2 AND owner_match",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(listed, 1, "the build missed the writer's order");
    drop((start, writer));
    assert_rebuilds(pool).await;
    db.drop().await;
}

/// Polygon tokens owned by OTHER with no order: one transaction that touches
/// them all writes more capture rows than the commit phase's bound.
const FILLER: &str = "0x00000000000000000000000000000000000000f1";

async fn seed_filler(pool: &PgPool) {
    exec(
        pool,
        &format!(
            "INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, issued_id, minted_block, minted_at,
                 transferred_block, transferred_log, transferred_at)
             SELECT 'matic', '{FILLER}', g, '{OTHER}', 0, g, 1, 1, 1, 0, 1 FROM generate_series(1, 4100) g"
        ),
    )
    .await;
}

/// One capture row per filler token: past the bound.
fn overflow_filler() -> String {
    format!(
        "UPDATE shop.nft SET transferred_block = transferred_block + 1 WHERE contract_address = '{FILLER}'"
    )
}

/// Token 1 of COLLECTION changes hands to OTHER.
fn transfer_away() -> String {
    format!(
        "UPDATE shop.nft SET owner = '{OTHER}' WHERE contract_address = '{COLLECTION}' AND token_id = 1"
    )
}

/// Each network's (dirty, clean).
async fn networks(pool: &PgPool) -> Vec<(String, i64, i64)> {
    sqlx::query_as(
        "SELECT network::text, dirty, clean FROM shop.account_listing_network ORDER BY network",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

fn net_state(eth: (i64, i64), matic: (i64, i64)) -> Vec<(String, i64, i64)> {
    vec![
        ("ethereum".to_owned(), eth.0, eth.1),
        ("matic".to_owned(), matic.0, matic.1),
    ]
}

/// Whether SELLER's row on token `token` of `contract` is the page row.
async fn owner_match(pool: &PgPool, contract: &str, token: u32) -> Option<bool> {
    sqlx::query_scalar(
        "SELECT owner_match FROM shop.account_listing_token
         WHERE seller = shop.account_listing_address($1) AND contract = $2 AND token_id = $3",
    )
    .bind(SELLER)
    .bind(contract)
    .bind(i64::from(token))
    .fetch_optional(pool)
    .await
    .unwrap()
}

/// A transaction past the capture bound marks its network dirty in its
/// commit phase without taking an identity or recomputing; the reader falls
/// back until the recompute job's pass, after which the rows are exact.
#[tokio::test]
async fn a_transaction_past_the_capture_bound_marks_its_network_dirty() {
    let Some(db) = OwnDb::create("account_overflow_captures").await else {
        return;
    };
    let pool = &db.pool;
    seed(pool).await;
    seed_filler(pool).await;
    pause_table(pool).await;
    exec(pool, &order(1, SELLER, 4102444800000)).await;
    let epoch = build(pool).await.unwrap();
    activate(pool, epoch).await.unwrap();
    assert_eq!(owner_match(pool, COLLECTION, 1).await, Some(true));

    // Held after its commit phase, before its commit.
    let holder = hold_pause(pool, 1).await;
    let mut w = connect(pool).await;
    let w_pid = pid(&mut w).await;
    exec(
        &mut w,
        &format!(
            "BEGIN; {}; {}; INSERT INTO public.commit_pause VALUES (1)",
            transfer_away(),
            overflow_filler()
        ),
    )
    .await;
    let commit = tokio::spawn(async move { w.execute("COMMIT").await.map(|_| ()) });
    wait_blocked(pool, w_pid).await;
    let (advisory, fence): (i64, i64) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE locktype = 'advisory'),
                count(*) FILTER (WHERE locktype = 'relation' AND relation = 'shop.account_listing_fence'::regclass)
         FROM pg_locks WHERE pid = $1",
    )
    .bind(w_pid)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(
        (advisory, fence),
        (0, 0),
        "the overflowing commit phase took identities"
    );
    drop(holder);
    commit.await.unwrap().unwrap();

    assert_eq!(networks(pool).await, net_state((0, 0), (1, 0)));
    let (captures, overflows): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM shop.account_listing_capture),
                (SELECT overflow_captures FROM shop.account_listing_network WHERE network = 'matic')",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!((captures, overflows), (0, 1));
    // Nothing was recomputed: the row is stale, and the reader falls back.
    assert_eq!(owner_match(pool, COLLECTION, 1).await, Some(true));
    let mut conn = pool.acquire().await.unwrap();
    assert!(matches!(
        mode(&mut conn, Utc::now()).await.unwrap(),
        Mode::Exact("network_recompute")
    ));
    recompute(pool).await.unwrap();
    assert_eq!(networks(pool).await, net_state((0, 0), (1, 1)));
    assert_eq!(owner_match(pool, COLLECTION, 1).await, Some(false));
    assert!(matches!(mode(&mut conn, Utc::now()).await.unwrap(), Mode::Serving(e) if e == epoch));
    drop(conn);
    assert_rebuilds(pool).await;
    db.drop().await;
}

/// The LAND rights time fill changes no column the listing reads, so the
/// capture records none of its updates, at any batch size: with the capture
/// on, 5,000 rights filled leave Ethereum clean, with no overflow. What
/// bounds a statement is the walk's batch size (here 6 batches of
/// [`crate::land_authz::indexer::TOKEN_TIME_FILL_BATCH`] keys), which the
/// land-authz fill tests pin; the capture does not.
#[tokio::test]
async fn the_land_rights_time_fill_leaves_the_account_listing_clean() {
    let Some(db) = OwnDb::create("account_land_time_fill").await else {
        return;
    };
    let pool = &db.pool;
    seed(pool).await;
    // 5,000 rights and their mints, written before the build installs the
    // capture, as step 0132 leaves them.
    let land = crate::land_authz::LAND_REGISTRY_MAINNET;
    exec(
        pool,
        &format!(
            "INSERT INTO land_authz.authz_event (block_number, log_index, block_time, token_address, kind, token_id, account)
             SELECT 100 + g, 0, 1700000000 + g, '{land}', 'transfer', g, '{SELLER}' FROM generate_series(1, 5000) g;
             INSERT INTO land_authz.token_right (token_address, token_id, owner, updated_block, updated_log)
             SELECT '{land}', g, '{SELLER}', 100 + g, 0 FROM generate_series(1, 5000) g"
        ),
    )
    .await;
    let epoch = build(pool).await.unwrap();
    activate(pool, epoch).await.unwrap();
    let overflows = || {
        sqlx::query_scalar::<_, i64>(
            "SELECT overflow_captures FROM shop.account_listing_network WHERE network = 'ethereum'",
        )
        .fetch_one(pool)
    };
    assert_eq!(
        networks(pool).await,
        net_state((0, 0), (0, 0)),
        "clean before"
    );
    assert_eq!(overflows().await.unwrap(), 0);
    let state = crate::land_authz::LandAuthzState::new(
        pool.clone(),
        crate::http::Outbound::for_tests(),
        crate::land_authz::Settings::for_tests(),
    );
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(120);
    let pass = crate::land_authz::indexer::fill_token_times(&state, deadline)
        .await
        .unwrap();
    assert_eq!((pass.batches, pass.filled, pass.done), (6, 5_000, true));
    assert_eq!(
        networks(pool).await,
        net_state((0, 0), (0, 0)),
        "Ethereum stays clean"
    );
    assert_eq!(overflows().await.unwrap(), 0);
    db.drop().await;
}

/// A transaction whose identities span more collections than the bound
/// overflows too, and marks every network it named: here a Polygon token of
/// each of 257 collections and an Ethereum NAME change hands together. The
/// NAME's row is exact after the pass.
#[tokio::test]
async fn a_transaction_past_the_collection_bound_marks_every_named_network_dirty() {
    let Some(db) = OwnDb::create("account_overflow_collections").await else {
        return;
    };
    let pool = &db.pool;
    let registrar = super::super::nft_index::DCL_REGISTRAR;
    seed(pool).await;
    exec(
        pool,
        &format!(
            "INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, issued_id, minted_block, minted_at,
                 transferred_block, transferred_log, transferred_at)
             SELECT 'matic', '0x' || lpad(to_hex(4096 + g), 40, '0'), 1, '{SELLER}', 0, 1, 1, 1, 1, 0, 1
             FROM generate_series(1, 257) g;
             INSERT INTO shop.nft (network, contract_address, token_id, owner, ens_subdomain, minted_block, minted_at,
                 transferred_block, transferred_log, transferred_at)
             VALUES ('ethereum', '{registrar}', 7, '{SELLER}', 'seven', 1, 1, 1, 0, 1);
             INSERT INTO shop.nft_order (network, contract_address, token_id, order_id, marketplace_address, status,
                 seller, price, expires_at, created_at, updated_at, updated_block, updated_log)
             VALUES ('ethereum', '{registrar}', 7, 'name7', '{VENUE}', 'open', '{SELLER}', 1, 4102444800000, 1, 1, 1, 0)"
        ),
    )
    .await;
    build(pool).await.unwrap();
    assert_eq!(owner_match(pool, registrar, 7).await, Some(true));
    exec(
        pool,
        &format!(
            "BEGIN;
             UPDATE shop.nft SET owner = '{OTHER}' WHERE network = 'matic' AND token_id = 1 AND contract_address <> '{COLLECTION}';
             UPDATE shop.nft SET owner = '{OTHER}' WHERE contract_address = '{registrar}';
             COMMIT"
        ),
    )
    .await;
    assert_eq!(networks(pool).await, net_state((1, 0), (1, 0)));
    let overflows: Vec<i64> = sqlx::query_scalar(
        "SELECT overflow_collections FROM shop.account_listing_network ORDER BY network",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(overflows, vec![1, 1]);
    assert_eq!(owner_match(pool, registrar, 7).await, Some(true));
    recompute(pool).await.unwrap();
    assert_eq!(networks(pool).await, net_state((1, 1), (1, 1)));
    assert_eq!(owner_match(pool, registrar, 7).await, Some(false));
    assert_rebuilds(pool).await;
    db.drop().await;
}

/// The bound counts what a transaction keeps: a savepoint rolled back past it
/// leaves the transaction captured as usual, and a later transaction on the
/// same connection starts from zero (its settings read as '').
#[tokio::test]
async fn a_savepoint_rollback_and_a_later_transaction_reset_the_capture_bound() {
    let Some(db) = OwnDb::create("account_overflow_savepoint").await else {
        return;
    };
    let pool = &db.pool;
    seed(pool).await;
    seed_filler(pool).await;
    build(pool).await.unwrap();
    let mut conn = connect(pool).await;
    exec(
        &mut conn,
        &format!(
            "BEGIN; SAVEPOINT s; {}; ROLLBACK TO SAVEPOINT s; {}; COMMIT",
            overflow_filler(),
            order(2, SELLER, 4102444800000)
        ),
    )
    .await;
    assert_eq!(networks(pool).await, net_state((0, 0), (0, 0)));
    assert_eq!(owner_match(pool, COLLECTION, 2).await, Some(true));
    exec(&mut conn, &format!("BEGIN; {}; COMMIT", overflow_filler())).await;
    assert_eq!(networks(pool).await, net_state((0, 0), (1, 0)));
    exec(
        &mut conn,
        &format!("BEGIN; {}; COMMIT", order(3, SELLER, 4102444800000)),
    )
    .await;
    assert_eq!(networks(pool).await, net_state((0, 0), (1, 0)));
    assert_eq!(owner_match(pool, COLLECTION, 3).await, Some(true));
    recompute(pool).await.unwrap();
    assert_eq!(networks(pool).await, net_state((0, 0), (1, 1)));
    drop(conn);
    assert_rebuilds(pool).await;
    db.drop().await;
}

/// The pass's steps, without its settle, for tests that interleave writers.
async fn pass_pages(pool: &PgPool, net: &'static str, pass_id: i64) -> u64 {
    run_pages(pool, move |conn| {
        Box::pin(async move {
            sqlx::query_scalar("SELECT shop.account_listing_pass_page($1, $2, $3)")
                .bind(net)
                .bind(pass_id)
                .bind(PAGE_KEYS)
                .fetch_one(conn)
                .await
        })
    })
    .await
    .unwrap()
}

async fn pass_start(pool: &PgPool, net: &str) -> (i64, i64) {
    sqlx::query_as("SELECT pass, dirty FROM shop.account_listing_pass_start($1)")
        .bind(net)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn pass_finish(pool: &PgPool, net: &str, pass_id: i64, dirty: i64) -> bool {
    sqlx::query_scalar("SELECT shop.account_listing_pass_finish($1, $2, $3)")
        .bind(net)
        .bind(pass_id)
        .bind(dirty)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// An overflow during a pass leaves the network dirty: the pass's finish
/// misses, and the next pass covers it.
#[tokio::test]
async fn an_overflow_during_a_pass_leaves_the_network_dirty_for_the_next() {
    let Some(db) = OwnDb::create("account_overflow_during_pass").await else {
        return;
    };
    let pool = &db.pool;
    seed(pool).await;
    seed_filler(pool).await;
    exec(pool, &order(1, SELLER, 4102444800000)).await;
    build(pool).await.unwrap();
    exec(pool, &format!("BEGIN; {}; COMMIT", overflow_filler())).await;
    let (pass_id, dirty) = pass_start(pool, "matic").await;
    assert_eq!(dirty, 1);
    exec(
        pool,
        &format!("BEGIN; {}; {}; COMMIT", transfer_away(), overflow_filler()),
    )
    .await;
    let keys: i64 = sqlx::query_scalar("SELECT shop.account_listing_pass_enumerate('matic', $1)")
        .bind(pass_id)
        .fetch_one(pool)
        .await
        .unwrap();
    assert!(keys > 0);
    pass_pages(pool, "matic", pass_id).await;
    assert!(!pass_finish(pool, "matic", pass_id, dirty).await);
    assert_eq!(networks(pool).await, net_state((0, 0), (2, 0)));
    recompute(pool).await.unwrap();
    assert_eq!(networks(pool).await, net_state((0, 0), (2, 2)));
    assert_eq!(owner_match(pool, COLLECTION, 1).await, Some(false));
    assert_rebuilds(pool).await;
    db.drop().await;
}

/// A network whose passes keep failing still exports its dirty age: the
/// recompute exports the gauges before its passes and after a failed one.
#[test]
fn a_failing_pass_still_exports_the_dirty_age() {
    let recorder = dcl_metrics::PrometheusBuilder::new().build_recorder();
    let handle = recorder.handle();
    let age = || {
        handle.render().lines().find_map(|l| {
            l.strip_prefix("catalyst_account_listing_dirty_age_seconds{network=\"matic\"} ")
                .map(|v| v.parse::<f64>().unwrap())
        })
    };
    dcl_metrics::with_local_recorder(&recorder, || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let Some(db) = OwnDb::create("account_dirty_age_failing_pass").await else {
                    return;
                };
                let pool = &db.pool;
                seed(pool).await;
                seed_filler(pool).await;
                exec(pool, &order(1, SELLER, 4102444800000)).await;
                build(pool).await.unwrap();
                exec(pool, &format!("BEGIN; {}; COMMIT", overflow_filler())).await;
                exec(
                    pool,
                    "UPDATE shop.account_listing_network SET dirty_since = clock_timestamp() - interval '1 hour'
                     WHERE network = 'matic'",
                )
                .await;
                exec(
                    pool,
                    "CREATE OR REPLACE FUNCTION shop.account_listing_pass_start(p_net text)
                     RETURNS TABLE (pass bigint, dirty bigint) LANGUAGE plpgsql AS $$
                     BEGIN RAISE EXCEPTION 'the pass fails'; END $$",
                )
                .await;
                assert!(recompute(pool).await.is_err());
                assert!(age().is_some_and(|a| a >= 3600.0), "dirty age {:?}", age());
                db.drop().await;
            });
    });
}

/// A READ COMMITTED writer whose commit phase read token 1 before an
/// overflowing transfer of it committed, and that commits only later: the
/// pass's settle waits for it, so its first order on the token is
/// enumerated and recomputed with the transfer.
#[tokio::test]
async fn a_pass_waits_for_a_writer_whose_commit_phase_read_before_the_overflow() {
    let Some(db) = OwnDb::create("account_pass_settle").await else {
        return;
    };
    let pool = &db.pool;
    seed(pool).await;
    seed_filler(pool).await;
    pause_table(pool).await;
    build(pool).await.unwrap();
    let holder = hold_pause(pool, 1).await;
    let mut w = connect(pool).await;
    let w_pid = pid(&mut w).await;
    exec(
        &mut w,
        &format!(
            "BEGIN; {}; INSERT INTO public.commit_pause VALUES (1)",
            order(1, SELLER, 4102444800000)
        ),
    )
    .await;
    let commit_w = tokio::spawn(async move { w.execute("COMMIT").await.map(|_| ()) });
    wait_blocked(pool, w_pid).await;
    exec(
        pool,
        &format!("BEGIN; {}; {}; COMMIT", transfer_away(), overflow_filler()),
    )
    .await;
    let passing = tokio::spawn({
        let pool = pool.clone();
        async move { pass(&pool, "matic").await }
    });
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(
        !passing.is_finished(),
        "the pass ran while a writer older than the overflow was open"
    );
    drop(holder);
    commit_w.await.unwrap().unwrap();
    assert!(passing.await.unwrap().unwrap());
    assert_eq!(owner_match(pool, COLLECTION, 1).await, Some(false));
    assert_rebuilds(pool).await;
    db.drop().await;
}

/// A REPEATABLE READ writer whose snapshot predates an overflow, and whose
/// commit phase runs after the pass, would write from sources older than the
/// overflow: it fails to serialize instead, and its retry reads them.
#[tokio::test]
async fn a_repeatable_read_writer_older_than_an_overflow_fails_to_serialize() {
    let Some(db) = OwnDb::create("account_overflow_rr").await else {
        return;
    };
    let pool = &db.pool;
    seed(pool).await;
    seed_filler(pool).await;
    build(pool).await.unwrap();
    let mut w = connect(pool).await;
    exec(&mut w, "BEGIN ISOLATION LEVEL REPEATABLE READ; SELECT 1").await;
    exec(
        pool,
        &format!("BEGIN; {}; {}; COMMIT", transfer_away(), overflow_filler()),
    )
    .await;
    recompute(pool).await.unwrap();
    assert_eq!(networks(pool).await, net_state((0, 0), (1, 1)));
    // Its snapshot still has SELLER owning token 1.
    let first = order(1, SELLER, 4102444800000);
    exec(&mut w, &first).await;
    let late = w.execute("COMMIT").await.map(|_| ());
    assert_eq!(
        late.as_ref()
            .unwrap_err()
            .as_database_error()
            .unwrap()
            .code()
            .as_deref(),
        Some("40001")
    );
    committed(pool, late, "REPEATABLE READ", &first).await;
    assert_eq!(owner_match(pool, COLLECTION, 1).await, Some(false));
    assert_rebuilds(pool).await;
    db.drop().await;
}

/// The build's stamp and settle: a captured writer whose commit phase read
/// token 1 before an uncaptured start-window transfer of it committed, and
/// that commits after the capture settle, is waited for before the
/// enumeration, so the build recomputes its order with the transfer.
#[tokio::test]
async fn a_build_waits_for_a_captured_writer_that_read_before_a_start_window_writer() {
    let Some(db) = OwnDb::create("account_build_stamp").await else {
        return;
    };
    let pool = &db.pool;
    seed(pool).await;
    pause_table(pool).await;
    assert_eq!(install(pool).await.unwrap().1, 0);
    // U: uncaptured (capture is off), open across the start.
    let mut u = connect(pool).await;
    exec(&mut u, &format!("BEGIN; {}", transfer_away())).await;
    let building = tokio::spawn({
        let pool = pool.clone();
        async move { build(&pool).await }
    });
    // The point is taken once the start has committed.
    let started = Instant::now();
    while sqlx::query_scalar::<_, Option<i64>>(
        "SELECT capture_point FROM shop.account_listing_state WHERE singleton",
    )
    .fetch_one(pool)
    .await
    .unwrap()
    .is_none()
    {
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "no capture point"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // W: captured, its commit phase reads SELLER as the owner; held after it.
    let holder = hold_pause(pool, 1).await;
    let mut w = connect(pool).await;
    let w_pid = pid(&mut w).await;
    exec(
        &mut w,
        &format!(
            "BEGIN; {}; INSERT INTO public.commit_pause VALUES (1)",
            order(1, SELLER, 4102444800000)
        ),
    )
    .await;
    let commit_w = tokio::spawn(async move { w.execute("COMMIT").await.map(|_| ()) });
    wait_blocked(pool, w_pid).await;
    exec(&mut u, "COMMIT").await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(
        !building.is_finished(),
        "the build enumerated while a writer older than its stamp was open"
    );
    drop(holder);
    commit_w.await.unwrap().unwrap();
    building.await.unwrap().unwrap();
    assert_eq!(owner_match(pool, COLLECTION, 1).await, Some(false));
    drop(u);
    assert_rebuilds(pool).await;
    db.drop().await;
}

/// Prune and the missing-set sweep cut each batch at the collection bound,
/// mark no network dirty, and drop everything over their batches: 300
/// collections, each with a token on an expired order and an unreferenced
/// missing entry.
#[tokio::test]
async fn prune_and_the_missing_sweep_cut_their_batches_at_the_collection_bound() {
    let Some(db) = OwnDb::create("account_prune_bound").await else {
        return;
    };
    let pool = &db.pool;
    seed(pool).await;
    exec(
        pool,
        &format!(
            "INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, issued_id, minted_block, minted_at,
                 transferred_block, transferred_log, transferred_at)
             SELECT 'matic', '0x' || lpad(to_hex(8192 + g), 40, '0'), 1, '{SELLER}', 0, 1, 1, 1, 1, 0, 1
             FROM generate_series(1, 300) g;
             INSERT INTO shop.nft_order (network, contract_address, token_id, order_id, marketplace_address, status,
                 seller, price, expires_at, created_at, updated_at, updated_block, updated_log)
             SELECT 'matic', '0x' || lpad(to_hex(8192 + g), 40, '0'), 1, 'x' || g, '{VENUE}', 'open', '{SELLER}', 1,
                 1000, 1, 1, 1, 0
             FROM generate_series(1, 300) g"
        ),
    )
    .await;
    build(pool).await.unwrap();
    assert_eq!(rows(pool).await.0.len(), 300);
    let before = Utc::now().naive_utc();
    let mut tx = pool.begin().await.unwrap();
    let first: (i32, bool) =
        sqlx::query_as("SELECT named, more FROM shop.account_listing_prune($1, 512)")
            .bind(before)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(first, (256, true));
    assert_eq!(prune(pool, before).await.unwrap(), 44);
    assert_eq!(rows(pool).await.0.len(), 0);

    exec(
        pool,
        "INSERT INTO shop.account_listing_missing
         SELECT 'matic:0x' || lpad(to_hex(8192 + g), 40, '0') || ':9' FROM generate_series(1, 300) g",
    )
    .await;
    let mut tx = pool.begin().await.unwrap();
    let first: (i32, bool) =
        sqlx::query_as("SELECT named, more FROM shop.account_listing_gc_missing()")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(first, (256, true));
    recompute_missing(pool).await.unwrap();
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM shop.account_listing_missing")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
    assert_eq!(networks(pool).await, net_state((0, 0), (0, 0)));
    db.drop().await;
}

/// A page captures more rows than a source transaction may (1,024 keys and
/// 4 trades on each) and still recomputes them itself: bounded maintenance
/// never marks a network dirty.
#[tokio::test]
async fn a_page_past_the_capture_bound_does_not_dirty_its_network() {
    let Some(db) = OwnDb::create("account_large_page").await else {
        return;
    };
    let pool = &db.pool;
    seed(pool).await;
    exec(
        pool,
        &format!(
            "INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, issued_id, minted_block, minted_at,
                 transferred_block, transferred_log, transferred_at)
             SELECT 'matic', '{COLLECTION}', g, '{SELLER}', 0, g, 1, 1000 + g, 1, 0, 1 FROM generate_series(6, 1100) g;
             INSERT INTO shop.trades (id, network, chain_id, signature, hashed_signature, checks, signer, type, expires_at,
                 effective_since, contract, created_at)
             SELECT md5('bt' || g)::uuid, 'MATIC', 137, 'bs' || g, 'bh' || g, '{{}}', '{SELLER}', 'public_nft_order',
                 '2100-01-01', '2020-01-01', '{VENUE}', timestamp '2025-11-01' + g * interval '1 second'
             FROM generate_series(1, 4400) g;
             INSERT INTO shop.trade_assets (id, trade_id, direction, asset_type, contract_address, extra)
             SELECT md5('bs' || g)::uuid, md5('bt' || g)::uuid, 'sent', 3, '{COLLECTION}', '0x' FROM generate_series(1, 4400) g;
             INSERT INTO shop.trade_assets (id, trade_id, direction, asset_type, contract_address, extra)
             SELECT md5('br' || g)::uuid, md5('bt' || g)::uuid, 'received', 1, '{PAYMENT}', '0x' FROM generate_series(1, 4400) g;
             INSERT INTO shop.trade_assets_erc721 (asset_id, token_id)
             SELECT md5('bs' || g)::uuid, ((g - 1) / 4 + 1)::text FROM generate_series(1, 4400) g;
             INSERT INTO shop.trade_assets_erc20 (asset_id, amount) SELECT md5('br' || g)::uuid, 100 FROM generate_series(1, 4400) g;
             INSERT INTO shop.trade_chain_state (trade_id, network, digest, status, folded_block)
             SELECT md5('bt' || g)::uuid, 'matic', 'bd' || g, 'open', 1 FROM generate_series(1, 4400) g"
        ),
    )
    .await;
    build(pool).await.unwrap();
    assert_eq!(networks(pool).await, net_state((0, 0), (0, 0)));
    let (tokens, offers): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM shop.account_listing_token), (SELECT count(*) FROM shop.account_listing_offer)",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!((tokens, offers), (1100, 4400));
    db.drop().await;
}

/// A rebuild while capturing drops a row whose source went while its capture
/// trigger was missing: the build also enumerates the existing rows' keys.
#[tokio::test]
async fn a_rebuild_while_capturing_drops_a_row_whose_source_went_uncaptured() {
    let Some(db) = OwnDb::create("account_stale_row").await else {
        return;
    };
    let pool = &db.pool;
    let state = market_state(pool);
    seed(pool).await;
    exec(pool, &order(1, SELLER, 4102444800000)).await;
    exec(pool, &order(2, SELLER, 4102444800000)).await;
    ensure(&state, Switch::Build).await.unwrap();
    assert_eq!(rows(pool).await.0.len(), 2);
    exec(
        pool,
        "DROP TRIGGER account_listing_capture ON shop.nft_order;
         DELETE FROM shop.nft_order WHERE token_id = 1",
    )
    .await;
    assert_eq!(rows(pool).await.0.len(), 2);
    // The job reinstalls the trigger while capturing, and rebuilds.
    ensure(&state, Switch::Build).await.unwrap();
    assert_eq!(owner_match(pool, COLLECTION, 1).await, None);
    assert_eq!(owner_match(pool, COLLECTION, 2).await, Some(true));
    assert_rebuilds(pool).await;
    db.drop().await;
}

/// An overflowing catalogue change that makes a missing key present leaves
/// its entry; the pass's page drops it under the collection's shared lock.
#[tokio::test]
async fn a_pass_drops_the_missing_entry_of_a_key_an_overflow_made_present() {
    let Some(db) = OwnDb::create("account_overflow_missing").await else {
        return;
    };
    let pool = &db.pool;
    seed(pool).await;
    seed_filler(pool).await;
    exec(pool, &order(2, SELLER, 4102444800000)).await;
    build(pool).await.unwrap();
    exec(
        pool,
        &format!("UPDATE shop.nft SET item_id = 7 WHERE contract_address = '{COLLECTION}' AND token_id = 2"),
    )
    .await;
    let missing = async || {
        sqlx::query_scalar::<_, String>("SELECT item_key FROM shop.account_listing_missing")
            .fetch_all(pool)
            .await
            .unwrap()
    };
    assert_eq!(missing().await, vec![format!("matic:{COLLECTION}:7")]);
    exec(
        pool,
        &format!(
            "BEGIN;
             INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity,
                 total_supply, max_supply, available, price, name, category, created_at, updated_at, reviewed_at, mirrored_at)
             VALUES ('matic', '{COLLECTION}', 7, 137, 'wearable_v2', 'urn:test:{COLLECTION}:7', '{SELLER}', 'rare', 1, 9, 1,
                 1, 'cap', 'hat', 1, 1, 1, now());
             {};
             COMMIT",
            overflow_filler()
        ),
    )
    .await;
    assert_eq!(networks(pool).await, net_state((0, 0), (1, 0)));
    assert_eq!(missing().await, vec![format!("matic:{COLLECTION}:7")]);
    recompute(pool).await.unwrap();
    assert!(missing().await.is_empty());
    assert_rebuilds(pool).await;
    db.drop().await;
}

/// Two runners on one network: a page of the first holds the second's start
/// until it commits; the first is then superseded on its next page and at
/// its finish, which only the second's can pass, and only with an empty list.
#[tokio::test]
async fn a_second_runner_supersedes_the_first_pass() {
    let Some(db) = OwnDb::create("account_two_runners").await else {
        return;
    };
    let pool = &db.pool;
    seed(pool).await;
    seed_filler(pool).await;
    for token in 1..=3 {
        exec(pool, &order(token, SELLER, 4102444800000)).await;
    }
    build(pool).await.unwrap();
    exec(
        pool,
        &format!("BEGIN; {}; {}; COMMIT", transfer_away(), overflow_filler()),
    )
    .await;
    let (a_pass, dirty) = pass_start(pool, "matic").await;
    sqlx::query("SELECT shop.account_listing_pass_enumerate('matic', $1)")
        .bind(a_pass)
        .execute(pool)
        .await
        .unwrap();
    // A page of the first runner, open.
    let mut a = connect(pool).await;
    exec(&mut a, "BEGIN ISOLATION LEVEL READ COMMITTED").await;
    let taken: i32 = sqlx::query_scalar("SELECT shop.account_listing_pass_page('matic', $1, 1)")
        .bind(a_pass)
        .fetch_one(&mut a)
        .await
        .unwrap();
    assert_eq!(taken, 1);
    let mut b = connect(pool).await;
    let b_pid = pid(&mut b).await;
    let b_start = tokio::spawn(async move {
        let started: (i64, i64) =
            sqlx::query_as("SELECT pass, dirty FROM shop.account_listing_pass_start('matic')")
                .fetch_one(&mut b)
                .await
                .unwrap();
        started
    });
    wait_blocked(pool, b_pid).await;
    exec(&mut a, "COMMIT").await;
    let (b_pass, b_dirty) = b_start.await.unwrap();
    assert_eq!((b_pass, b_dirty), (a_pass + 1, dirty));
    let superseded = sqlx::query("SELECT shop.account_listing_pass_page('matic', $1, 1)")
        .bind(a_pass)
        .execute(pool)
        .await
        .unwrap_err();
    assert_eq!(
        superseded.as_database_error().unwrap().code().as_deref(),
        Some("40001")
    );
    sqlx::query("SELECT shop.account_listing_pass_enumerate('matic', $1)")
        .bind(b_pass)
        .execute(pool)
        .await
        .unwrap();
    // The list is not empty yet: no finish passes.
    assert!(!pass_finish(pool, "matic", b_pass, dirty).await);
    pass_pages(pool, "matic", b_pass).await;
    assert!(!pass_finish(pool, "matic", a_pass, dirty).await);
    assert!(pass_finish(pool, "matic", b_pass, dirty).await);
    assert_eq!(networks(pool).await, net_state((0, 0), (1, 1)));
    assert_eq!(owner_match(pool, COLLECTION, 1).await, Some(false));
    assert_rebuilds(pool).await;
    db.drop().await;
}

/// The scalars after the every-seller page's six parameters: each
/// network's bumped signers as `(caller, bits)`, the caller as 40 hex digits
/// (strictly increasing for the joined shape), with the trade cursors caught
/// up or not.
fn listed_scalars(eth: &[(String, i16)], matic: &[(String, i16)], caught: bool) -> String {
    let list = |signers: &[(String, i16)]| {
        let callers: Vec<String> = signers
            .iter()
            .map(|(caller, _)| format!("\"\\\\x{caller}\""))
            .collect();
        let bits: Vec<String> = signers.iter().map(|(_, bits)| bits.to_string()).collect();
        format!(
            "'{{{}}}'::bytea[], '{{{}}}'::smallint[]",
            callers.join(","),
            bits.join(",")
        )
    };
    format!(
        "100, 100, 100, 100, {caught}, {caught}, 100, 0, 0, '{{}}', '{{}}', {}, {}",
        list(eth),
        list(matic)
    )
}

/// One execution of the every-seller page ([`listed_page_sql`]), prepared in
/// a transaction after `settings` (`SET LOCAL` statements) with `scalars`
/// ([`listed_scalars`]): its plan, `EXPLAIN (FORMAT JSON)`, and its total.
async fn listed_run(
    pool: &PgPool,
    wide: bool,
    joined: bool,
    settings: &str,
    scalars: &str,
) -> (serde_json::Value, i64) {
    let types: Vec<&str> = LISTED_SCALARS.iter().map(|(_, ty)| *ty).collect();
    let mut tx = pool.begin().await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "{settings}
         PREPARE listed_plan(bigint, timestamp, timestamp, smallint[], bigint, bigint, {}) AS {}",
        types.join(", "),
        listed_page_sql(wide, TOTAL_CAP, joined)
    )))
    .execute(&mut *tx)
    .await
    .unwrap();
    // Literals: EXECUTE takes no subquery.
    let execute = format!(
        "EXECUTE listed_plan(4102444800000 - 1, '2026-01-01', NULL, '{{0,1,2}}', 24, 0, {scalars})"
    );
    let plan: serde_json::Value = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "EXPLAIN (FORMAT JSON) {execute}"
    )))
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let total: i64 = sqlx::query(sqlx::AssertSqlSafe(execute))
        .fetch_one(&mut *tx)
        .await
        .unwrap()
        .get("total");
    // A prepared statement outlives the transaction.
    sqlx::raw_sql("DEALLOCATE listed_plan")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    (plan[0]["Plan"].clone(), total)
}

/// The every-seller page's plans, `EXPLAIN (FORMAT JSON)`, and its total,
/// for the narrow and wide statements under both plan cache modes, at the
/// default `random_page_cost` (4, as on the dev database) and at an
/// SSD-tuned 1.1, where a full index-only scan of a covering index would
/// cost less than the table's scan. `joined` names the shape
/// ([`listed_page_sql`]); `signers` synthetic callers per network, matching
/// no seller, are bumped past trade cursors that aren't caught up (with
/// none, the cursors are).
async fn listed_plans(
    pool: &PgPool,
    joined: bool,
    signers: usize,
) -> Vec<(String, serde_json::Value, i64)> {
    let synthetic: Vec<(String, i16)> = (1..=signers).map(|g| (format!("ff{g:038x}"), 1)).collect();
    let scalars = listed_scalars(&synthetic, &synthetic, signers == 0);
    let mut plans = Vec::new();
    for wide in [false, true] {
        for mode in ["force_custom_plan", "force_generic_plan"] {
            for page_cost in ["4", "1.1"] {
                let settings = format!(
                    "SET LOCAL plan_cache_mode = {mode}; SET LOCAL random_page_cost = {page_cost};"
                );
                let (plan, total) = listed_run(pool, wide, joined, &settings, &scalars).await;
                plans.push((
                    format!("wide={wide} {mode} random_page_cost={page_cost}"),
                    plan,
                    total,
                ));
            }
        }
    }
    plans
}

/// The node types under the CTE `listed` of `plan` that read
/// `shop.account_listing_token`.
fn token_reads(plan: &serde_json::Value) -> String {
    fn walk(node: &serde_json::Value, under: bool, out: &mut Vec<String>) {
        let under = under || node["Subplan Name"].as_str() == Some("CTE listed");
        if under && node["Relation Name"].as_str() == Some("account_listing_token") {
            out.push(node["Node Type"].as_str().unwrap_or_default().to_owned());
        }
        for child in node["Plans"].as_array().into_iter().flatten() {
            walk(child, under, out);
        }
    }
    let mut nodes = Vec::new();
    walk(plan, false, &mut nodes);
    nodes.join(", ")
}

/// Each function scan under the CTE `listed` of `plan`, by alias, with the
/// node type of the join nearest above it, sorted.
fn function_scan_joins(plan: &serde_json::Value) -> Vec<(String, String)> {
    fn walk(node: &serde_json::Value, under: bool, join: &str, out: &mut Vec<(String, String)>) {
        let under = under || node["Subplan Name"].as_str() == Some("CTE listed");
        let kind = node["Node Type"].as_str().unwrap_or_default();
        if under && kind == "Function Scan" {
            let alias = node["Alias"].as_str().unwrap_or_default().to_owned();
            out.push((alias, join.to_owned()));
        }
        let join = match kind {
            "Hash Join" | "Nested Loop" | "Merge Join" => kind,
            _ => join,
        };
        for child in node["Plans"].as_array().into_iter().flatten() {
            walk(child, under, join, out);
        }
    }
    let mut scans = Vec::new();
    walk(plan, false, "none", &mut scans);
    scans.sort();
    scans
}

/// Production-shaped rows, written directly (the plan is the subject):
/// 2,000 sellers, nearly every row on sale by a live legacy order. The
/// others are on sale by a v3 offer that only the probe decides: its bounds
/// don't witness it (`v3_max_effective` is past the page's clock), and the
/// offer row passes.
async fn seed_listed_plan_rows(pool: &PgPool) {
    exec(
        pool,
        "INSERT INTO shop.account_listing_token (seller, network, contract, token_id, kind, chain_id, owner_match,
             minted, item_key, transferred_block, backing_owner_match, legacy_expires_ms, v3_max_expires,
             v3_max_effective, v3_max_verdict)
         SELECT decode(lpad(to_hex(g % 2000), 40, '0'), 'hex'), 'matic', '0x' || lpad(to_hex(g % 300), 40, '0'), g,
             'collection', 137, true, 1000000 + g, 'matic:0x' || lpad(to_hex(g % 300), 40, '0') || ':0', 1, true,
             CASE WHEN g % 33 = 0 THEN NULL ELSE 4102444800000 END,
             CASE WHEN g % 33 = 0 THEN timestamp '2100-01-01' END,
             CASE WHEN g % 33 = 0 THEN timestamp '2100-01-01' END,
             CASE WHEN g % 33 = 0 THEN 0 END
         FROM generate_series(1, 30000) g;
         INSERT INTO shop.account_listing_offer (seller, network, contract, token_id, trade_id, recv_id, sent_id,
             hashed_signature, chain_id, marketplace, venue_bit, created_at, expires_at, effective_since,
             verdict_block, amount)
         SELECT decode(lpad(to_hex(g % 2000), 40, '0'), 'hex'), 'matic', '0x' || lpad(to_hex(g % 300), 40, '0'), g,
             gen_random_uuid(), gen_random_uuid(), gen_random_uuid(), 'sig-' || g, 137,
             '0x' || lpad('ab', 40, '0'), 1, timestamp '2025-01-01', timestamp '2100-01-01',
             timestamp '2025-01-01', 0, 1
         FROM generate_series(33, 30000, 33) g",
    )
    .await;
    // One statement each: VACUUM refuses a multi-statement string.
    exec(pool, "VACUUM ANALYZE shop.account_listing_token").await;
    exec(pool, "VACUUM ANALYZE shop.account_listing_offer").await;
}

/// The every-seller page reads the table once under `listed`, by its
/// sequential scan, which reads ahead: a full scan of a page index reads its
/// pages one at a time (about 1.2 s cold on a production-sized table). The
/// plan holds while the CTE selects `kind`, which no index covers, not by a
/// cost margin: with a covering index, or `kind_code` in its place, the
/// narrow statement turns to an index-only scan at `random_page_cost` 1.1.
/// Each plan also runs once: all 30,000 rows are on sale, the probe-decided
/// ones included. It doesn't guard the `OFFSET 0` fence: with the fence
/// removed, these rows still plan as the sequential scan, where the dev
/// database's rows didn't.
#[tokio::test]
async fn every_sellers_page_reads_the_table_by_one_sequential_scan() {
    let Some(db) = OwnDb::create("account_listed_plan").await else {
        return;
    };
    let pool = &db.pool;
    seed_listed_plan_rows(pool).await;
    let reads: Vec<_> = listed_plans(pool, false, 0)
        .await
        .into_iter()
        .map(|(label, plan, total)| (label, token_reads(&plan), total))
        .collect();
    let wrong: Vec<_> = reads
        .iter()
        .filter(|(_, nodes, total)| nodes != "Seq Scan" || *total != 30_000)
        .collect();
    assert!(wrong.is_empty(), "{reads:#?}");
    db.drop().await;
}

/// The joined shape reads each network's signers once: each `unnest` is
/// joined by a hash join, or a merge join, never by a nested loop (rows
/// times signers again), under both plan cache modes, past the lookup's
/// limit and at the cap. The generic plan estimates an `unnest` of a
/// parameter at 10 rows whatever its length, and the runtime's prepared
/// statements may turn generic after five executions. Here every plan
/// hashes but the custom ones at the cap, which merge on a sort of the
/// fenced rows (as on the dev database, see METRICS.md). The table is still
/// read by one sequential scan, and the total is the lookup's.
#[tokio::test]
async fn every_sellers_joined_page_hashes_each_networks_signers() {
    let Some(db) = OwnDb::create("account_listed_joined_plan").await else {
        return;
    };
    let pool = &db.pool;
    seed_listed_plan_rows(pool).await;
    let mut plans = Vec::new();
    for signers in [LISTED_SIGNER_LOOKUP + 1, LISTED_SIGNER_CAP] {
        for (label, plan, total) in listed_plans(pool, true, signers).await {
            let reads = token_reads(&plan);
            plans.push((signers, label, reads, function_scan_joins(&plan), total));
        }
    }
    assert_eq!(plans.len(), 16);
    let joined = |joins: &[(String, String)]| {
        joins
            .iter()
            .map(|(alias, _)| alias.as_str())
            .eq(["jeth", "jmatic"])
            && joins
                .iter()
                .all(|(_, join)| join == "Hash Join" || join == "Merge Join")
    };
    let wrong: Vec<_> = plans
        .iter()
        .filter(|(_, _, reads, joins, total)| {
            reads != "Seq Scan" || !joined(joins) || *total != 30_000
        })
        .collect();
    assert!(wrong.is_empty(), "{plans:#?}");
    db.drop().await;
}

/// At the cap, the joined page decides every row as the lookup does, merged
/// and hashed. Each network's 10,000 signers hold every seller of the plan
/// rows, ahead of synthetic ones, with bits that differ by network: on
/// Polygon, the rows' network, a third of the sellers bumped the offers'
/// venue and a third another venue; on Ethereum, a fifth bumped the offers'
/// venue. The lookup's total drops exactly the probe-decided rows of the
/// first third, and with the two lists swapped the joined page drops those
/// of the fifth: each row reads its own network's bits.
#[tokio::test]
async fn every_sellers_joined_page_decides_as_the_lookup_at_the_cap() {
    let Some(db) = OwnDb::create("account_listed_joined_cap").await else {
        return;
    };
    let pool = &db.pool;
    seed_listed_plan_rows(pool).await;
    // The plan rows' sellers are 0 to 1,999; the probe decides rows 33, 66,
    // up to 29,997, whose offers are at venue bit 1.
    let sellers = 2000;
    let list = |bits: &dyn Fn(usize) -> i16| -> Vec<(String, i16)> {
        (0..sellers)
            .map(|s| (format!("{s:040x}"), bits(s)))
            .chain((1..=LISTED_SIGNER_CAP - sellers).map(|g| (format!("ff{g:038x}"), 1)))
            .collect()
    };
    let matic = list(&|s| [1, 2, 0][s % 3]);
    let eth = list(&|s| i16::from(s % 5 == 0));
    assert_eq!(
        (eth.len(), matic.len()),
        (LISTED_SIGNER_CAP, LISTED_SIGNER_CAP)
    );
    let dropped = |bumped: &dyn Fn(usize) -> bool| -> i64 {
        (33..=30_000)
            .step_by(33)
            .filter(|g| bumped(g % sellers))
            .count()
            .try_into()
            .unwrap()
    };
    let custom = "SET LOCAL plan_cache_mode = force_custom_plan;";
    let merged =
        format!("{custom} SET LOCAL enable_hashjoin = off; SET LOCAL enable_nestloop = off;");
    let hashed =
        format!("{custom} SET LOCAL enable_mergejoin = off; SET LOCAL enable_nestloop = off;");
    let joins = |plan: &serde_json::Value| -> Vec<String> {
        function_scan_joins(plan)
            .into_iter()
            .map(|(_, join)| join)
            .collect()
    };
    let scalars = listed_scalars(&eth, &matic, false);
    let (_, lookup) = listed_run(pool, false, false, custom, &scalars).await;
    assert_eq!(lookup, 30_000 - dropped(&|s| s % 3 == 0));
    let (plan, total) = listed_run(pool, false, true, &merged, &scalars).await;
    assert_eq!(joins(&plan), ["Merge Join", "Merge Join"]);
    assert_eq!(total, lookup, "merged");
    let (plan, total) = listed_run(pool, false, true, &hashed, &scalars).await;
    assert_eq!(joins(&plan), ["Hash Join", "Hash Join"]);
    assert_eq!(total, lookup, "hashed");
    let swapped = listed_scalars(&matic, &eth, false);
    for settings in [&merged, &hashed] {
        let (_, total) = listed_run(pool, false, true, settings, &swapped).await;
        assert_eq!(
            total,
            30_000 - dropped(&|s| s % 5 == 0),
            "swapped, {settings}"
        );
    }
    db.drop().await;
}

/// The larger network's count of bumped signers picks the page statement:
/// either network past the lookup's limit joins both, either past the cap
/// reads exactly.
#[test]
fn the_larger_networks_signers_pick_the_every_seller_statement() {
    let (lookup, cap) = (LISTED_SIGNER_LOOKUP, LISTED_SIGNER_CAP);
    assert_eq!((lookup, cap), (16, 10_000));
    for (eth, matic, shape) in [
        (0, 0, ListedShape::Lookup),
        (lookup, lookup, ListedShape::Lookup),
        (lookup + 1, 0, ListedShape::Joined),
        (0, lookup + 1, ListedShape::Joined),
        (lookup + 1, lookup, ListedShape::Joined),
        (lookup, lookup + 1, ListedShape::Joined),
        (cap, cap, ListedShape::Joined),
        (cap + 1, 0, ListedShape::Exact),
        (0, cap + 1, ListedShape::Exact),
    ] {
        assert_eq!(listed_shape(eth, matic), shape, "{eth} and {matic} signers");
    }
}

/// The join reads only strictly increasing callers, in `bytea` order (a
/// common prefix first, the shorter before the longer): a repeated or
/// misordered list sends the page to the exact reader. The lookup takes
/// any list.
#[test]
fn only_strictly_increasing_signers_are_joined() {
    let list = |items: &[&[u8]]| -> Vec<Vec<u8>> { items.iter().map(|b| b.to_vec()).collect() };
    assert!(strictly_increasing(&[]));
    assert!(strictly_increasing(&list(&[&[1]])));
    assert!(strictly_increasing(&list(&[&[1], &[1, 0], &[2]])));
    assert!(!strictly_increasing(&list(&[&[1], &[1]])));
    assert!(!strictly_increasing(&list(&[&[2], &[1]])));
    assert!(!strictly_increasing(&list(&[&[1, 0], &[1]])));
    let many = |n: u8| -> Vec<Vec<u8>> { (0..n).map(|i| vec![i]).collect() };
    let past = u8::try_from(LISTED_SIGNER_LOOKUP + 1).unwrap();
    let mut repeated = many(past);
    repeated[1] = repeated[0].clone();
    let mut swapped = many(past);
    swapped.swap(0, 1);
    assert_eq!(listed_statement(&many(past), &[]), Some(true));
    assert_eq!(listed_statement(&[], &many(past)), Some(true));
    assert_eq!(listed_statement(&repeated, &[]), None);
    assert_eq!(listed_statement(&[], &swapped), None);
    assert_eq!(
        listed_statement(&repeated[..16], &swapped[..16]),
        Some(false)
    );
    // Past the cap with strictly increasing lists: the cap alone sends the
    // page to the exact reader.
    let over: Vec<Vec<u8>> = (0..=u32::try_from(LISTED_SIGNER_CAP).unwrap())
        .map(|i| i.to_be_bytes().to_vec())
        .collect();
    assert!(strictly_increasing(&over));
    assert_eq!(listed_statement(&over, &[]), None);
    assert_eq!(listed_statement(&[], &over), None);
}

/// Whether `plan` groups `shop.trade_event`'s rows by hash: a hashed
/// aggregate with a read of that table below it.
fn hashes_trade_events(plan: &serde_json::Value) -> bool {
    fn reads(node: &serde_json::Value) -> bool {
        node["Relation Name"].as_str() == Some("trade_event")
            || node["Plans"].as_array().into_iter().flatten().any(reads)
    }
    let hashed = plan["Node Type"].as_str() == Some("Aggregate")
        && plan["Strategy"].as_str() == Some("Hashed");
    (hashed && reads(plan))
        || plan["Plans"]
            .as_array()
            .into_iter()
            .flatten()
            .any(hashes_trade_events)
}

/// The scalars give each network's bumped signers once each, strictly
/// increasing, with the bits of every venue that bumped them: one caller
/// bumps through two venues and twice through one, two others once (the
/// higher first), and 64 lower signers written highest first, on each
/// network; read as planned and with sorts priced out.
#[tokio::test]
async fn every_sellers_signer_arrays_are_unique_and_ordered_per_network() {
    let Some(db) = OwnDb::create("account_signer_arrays").await else {
        return;
    };
    let pool = &db.pool;
    crate::market::trade_events::tests::publish_cursors_at(pool, None).await;
    build(pool).await.unwrap();
    let callers = [
        "0x00000000000000000000000000000000000000f0",
        "0x00000000000000000000000000000000000000e0",
        "0x00000000000000000000000000000000000000d0",
    ];
    let extra: Vec<String> = (0x10..0x50).map(|i| format!("0x{i:040x}")).collect();
    let mut bits = std::collections::HashMap::new();
    for net in [ChainNet::Ethereum, ChainNet::Matic] {
        let venues = crate::market::trade_events::marketplaces(net);
        for (block, venue, caller) in [
            (11, 0, callers[0]),
            (12, 1, callers[0]),
            (13, 0, callers[0]),
            (14, 1, callers[1]),
            (15, 0, callers[2]),
        ] {
            sqlx::query(
                "INSERT INTO shop.trade_event (network, block_number, log_index, block_time, marketplace_address, kind, caller, new_index, tx_hash)
                 VALUES ($1, $2, 0, 1, $3, 'signer_index_increased', $4, 1, '0x1')",
            )
            .bind(net.db_name())
            .bind(block)
            .bind(venues[venue].0)
            .bind(caller)
            .execute(pool)
            .await
            .unwrap();
        }
        // Enough other signers, written highest first, that a grouping by
        // hash would come back out of caller order.
        for (block, caller) in (20_i32..).zip(extra.iter().rev()) {
            sqlx::query(
                "INSERT INTO shop.trade_event (network, block_number, log_index, block_time, marketplace_address, kind, caller, new_index, tx_hash)
                 VALUES ($1, $2, 0, 1, $3, 'signer_index_increased', $4, 1, '0x1')",
            )
            .bind(net.db_name())
            .bind(block)
            .bind(venues[0].0)
            .bind(caller.as_str())
            .execute(pool)
            .await
            .unwrap();
        }
        for venue in &venues[..2] {
            let bit: i16 = sqlx::query_scalar(
                "SELECT bit FROM shop.account_listing_venue WHERE network = $1 AND address = $2",
            )
            .bind(net.db_name())
            .bind(venue.0)
            .fetch_one(pool)
            .await
            .unwrap();
            bits.insert((net, venue.0), bit);
        }
    }
    let bytes = |a: &str| hex::decode(a.trim_start_matches("0x")).unwrap();
    // The order comes from the aggregate, not from the plan: once as
    // planned, once with sorts priced out so the grouping hashes.
    for sorts in [true, false] {
        let mut tx = pool.begin().await.unwrap();
        if !sorts {
            sqlx::query("SET LOCAL enable_sort = off")
                .execute(&mut *tx)
                .await
                .unwrap();
        }
        let sql = scalars_sql("$1", "NULL::text", "NULL::text", true);
        let clock = page_clock(Utc::now());
        if !sorts {
            // Priced out, the sort is gone: the signers are grouped by hash.
            let plan: serde_json::Value =
                sqlx::query_scalar(sqlx::AssertSqlSafe(format!("EXPLAIN (FORMAT JSON) {sql}")))
                    .bind(clock)
                    .fetch_one(&mut *tx)
                    .await
                    .unwrap();
            assert!(hashes_trade_events(&plan[0]["Plan"]), "{plan:#}");
        }
        let sc = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(clock)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        tx.rollback().await.unwrap();
        for (net, prefix) in [(ChainNet::Ethereum, "s_eth"), (ChainNet::Matic, "s_matic")] {
            let venues = crate::market::trade_events::marketplaces(net);
            let bit = |i: usize| bits[&(net, venues[i].0)];
            let got: Vec<Vec<u8>> = sc.get(format!("{prefix}_callers").as_str());
            let got_bits: Vec<i16> = sc.get(format!("{prefix}_bits").as_str());
            assert!(strictly_increasing(&got), "{net:?} sorts={sorts}");
            let mut want: Vec<Vec<u8>> = extra.iter().map(|a| bytes(a)).collect();
            want.extend([bytes(callers[2]), bytes(callers[1]), bytes(callers[0])]);
            assert_eq!(got, want, "{net:?} sorts={sorts}");
            assert_ne!(bit(0), bit(1));
            let mut want_bits = vec![bit(0); extra.len()];
            want_bits.extend([bit(0), bit(1), bit(0) | bit(1)]);
            assert_eq!(got_bits, want_bits, "{net:?} sorts={sorts}");
        }
    }
    db.drop().await;
}

/// The older rows' price, standing in for rows written before the token row
/// trigger existed: an UPDATE that does not name `legacy_expires_ms` fires
/// no trigger, so the price stays NULL.
async fn unshape(pool: &PgPool) {
    exec(
        pool,
        "UPDATE shop.account_listing_token SET legacy_price = NULL, legacy_created_at = NULL;
         UPDATE shop.account_listing_state SET rows_version = NULL",
    )
    .await;
}

/// The rows of an older shape (a legacy order without its price).
async fn unshaped(pool: &PgPool) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM shop.account_listing_token WHERE legacy_expires_ms IS NOT NULL AND legacy_price IS NULL",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

/// (mode, catalog_mode) now: `Serving` or the exact reason.
async fn modes(pool: &PgPool) -> (String, String) {
    let mut conn = connect(pool).await;
    let name = |m: Mode| match m {
        Mode::Serving(_) => "serving".to_owned(),
        Mode::Exact(reason) => reason.to_owned(),
    };
    (
        name(mode(&mut conn, Utc::now()).await.unwrap()),
        name(catalog_mode(&mut conn, Utc::now()).await.unwrap()),
    )
}

/// A build prices every legacy row (the order's price and creation time,
/// the token row trigger) and records the shape when it finishes. Rows of
/// an older shape are priced by the build job's reshape exactly as a build
/// prices them, and the whole table then equals a rebuild. Throughout,
/// interrupted or not, the account pages keep serving and no network goes
/// dirty: only the catalogue reads live (`rows_version`) until the finish,
/// which refuses while an older row or a key of its list is left, or once
/// the epoch is superseded. A reshape skips rows already shaped, and yields
/// to a running build.
#[tokio::test]
async fn a_reshape_prices_older_rows_as_a_build_while_the_pages_serve() {
    let Some(db) = OwnDb::create("account_reshape").await else {
        return;
    };
    let pool = &db.pool;
    seed(pool).await;
    for sql in [
        order(1, SELLER, 4102444800000),
        order(3, SELLER, 4102444800000),
        order(4, OTHER, 4102444800000),
        trade(1, SELLER, 2),
        "UPDATE shop.nft_order SET price = token_id * 10, created_at = 100 + token_id".to_owned(),
    ] {
        exec(pool, &sql).await;
    }
    let epoch = build(pool).await.unwrap();
    activate(pool, epoch).await.unwrap();
    let shaped: Vec<(String, Option<String>, Option<i64>)> = sqlx::query_as(
        "SELECT token_id::text, legacy_price::text, legacy_created_at FROM shop.account_listing_token ORDER BY token_id",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(
        shaped,
        vec![
            ("1".to_owned(), Some("10".to_owned()), Some(101)),
            ("2".to_owned(), None, None),
            ("3".to_owned(), Some("30".to_owned()), Some(103)),
            ("4".to_owned(), Some("40".to_owned()), Some(104)),
        ]
    );
    let version: Option<i32> =
        sqlx::query_scalar("SELECT rows_version FROM shop.account_listing_state")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(version, Some(ROWS_VERSION));
    assert_eq!(
        modes(pool).await,
        ("serving".to_owned(), "serving".to_owned())
    );
    let fresh = rows(pool).await;

    unshape(pool).await;
    assert_eq!(unshaped(pool).await, 3);
    assert_eq!(
        modes(pool).await,
        ("serving".to_owned(), "rows_version".to_owned())
    );
    // Interrupted after one page: the pages serve, the finish refuses.
    let keys: i64 = sqlx::query_scalar("SELECT shop.account_listing_reshape_enumerate($1)")
        .bind(epoch)
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(keys, 3);
    let mut tx = pool.begin().await.unwrap();
    let taken: i32 = sqlx::query_scalar("SELECT shop.account_listing_reshape_page($1, 1)")
        .bind(epoch)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(taken, 1);
    tx.commit().await.unwrap();
    assert_eq!(unshaped(pool).await, 2);
    assert_eq!(
        modes(pool).await,
        ("serving".to_owned(), "rows_version".to_owned())
    );
    assert_eq!(networks(pool).await, net_state((0, 0), (0, 0)));
    let finish = |epoch: i64| async move {
        sqlx::query_scalar::<_, bool>("SELECT shop.account_listing_reshape_finish($1, $2)")
            .bind(epoch)
            .bind(ROWS_VERSION)
            .fetch_one(pool)
            .await
            .unwrap()
    };
    assert!(!finish(epoch).await, "keys of its list are left");
    exec(
        pool,
        "DELETE FROM shop.account_listing_todo WHERE scope = 'reshape'",
    )
    .await;
    assert!(!finish(epoch).await, "older rows are left");
    // A running build holds the lock: the reshape waits for a later run.
    let mut holder = connect(pool).await;
    sqlx::query("SELECT pg_advisory_lock(hashtextextended('shop.account_listing_build', 0))")
        .execute(&mut holder)
        .await
        .unwrap();
    assert_eq!(reshape(pool, epoch).await.unwrap(), None);
    // Released here: a dropped connection frees its session lock only once
    // the server sees it close, which the next reshape could race.
    let released: bool = sqlx::query_scalar(
        "SELECT pg_advisory_unlock(hashtextextended('shop.account_listing_build', 0))",
    )
    .fetch_one(&mut holder)
    .await
    .unwrap();
    assert!(released, "the holder held the build lock");
    drop(holder);
    // The job's reshape: enumerates again, then finishes.
    let pages = reshape(pool, epoch).await.unwrap().expect("a reshape ran");
    assert!(pages >= 1);
    assert_eq!(unshaped(pool).await, 0);
    assert_eq!(
        modes(pool).await,
        ("serving".to_owned(), "serving".to_owned())
    );
    assert_eq!(networks(pool).await, net_state((0, 0), (0, 0)));
    assert_eq!(rows(pool).await, fresh);
    assert_eq!(reshape(pool, epoch).await.unwrap(), None, "already shaped");
    // A superseded epoch is refused.
    assert!(!finish(epoch - 1).await);
    assert!(
        sqlx::query("SELECT shop.account_listing_reshape_enumerate($1)")
            .bind(epoch - 1)
            .execute(pool)
            .await
            .is_err()
    );
    assert_rebuilds(pool).await;
    db.drop().await;
}

/// The step that puts the guard on the token_right capture function.
macro_rules! guard_step {
    () => {
        "0134_shop_account_listing_token_right_guard"
    };
}

/// The contract of the rights rows the token_right capture tests write: a
/// registry no listing reads, so only the capture is under test.
const RIGHTS: &str = "0x00000000000000000000000000000000000001a1";

/// What `sql` captures, run alone in a transaction rolled back: each
/// capture's (kind, key, who), sorted.
async fn token_right_captures(pool: &PgPool, sql: &str) -> Vec<(String, String, Option<String>)> {
    let mut tx = pool.begin().await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()))
        .execute(&mut *tx)
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"));
    let mut captured: Vec<(String, String, Option<String>)> = sqlx::query_as(
        "SELECT kind, key, who FROM shop.account_listing_capture WHERE txid = txid_current()",
    )
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    tx.rollback().await.unwrap();
    captured.sort();
    captured
}

/// Rights rows 1..=4,100 of RIGHTS, every tenth unowned, written before the
/// build turns capture on; the rows are built and served.
async fn seed_rights_and_serve(pool: &PgPool) -> i64 {
    seed(pool).await;
    exec(
        pool,
        &format!(
            "INSERT INTO land_authz.token_right (token_address, token_id, owner, updated_block, updated_log)
             SELECT '{RIGHTS}', g, CASE WHEN g % 10 <> 0 THEN '{OTHER}' END, g, 0
             FROM generate_series(1, 4100) g"
        ),
    )
    .await;
    let epoch = build(pool).await.unwrap();
    activate(pool, epoch).await.unwrap();
    epoch
}

/// An update of land_authz.token_right that leaves the four columns the
/// rows read (its key, owner and updated_block) as they were captures
/// nothing: one of any other column, alone; the four set to their own
/// values, on an owned row and on an unowned one (whose owner is NULL on
/// both sides); the fold's upsert rewriting rows with their values, its
/// event time included; and two backfills of every row, past the capture
/// bound (another column, then only the event time and its block, as the
/// land-authz time fill writes them), which leave both networks clean and
/// the rows served.
#[tokio::test]
async fn a_token_right_update_that_keeps_the_read_columns_captures_nothing() {
    let Some(db) = OwnDb::create("account_token_right_guard").await else {
        return;
    };
    let pool = &db.pool;
    let epoch = seed_rights_and_serve(pool).await;
    let row = |set: &str, token: u32| {
        format!(
            "UPDATE land_authz.token_right SET {set} WHERE token_address = '{RIGHTS}' AND token_id = {token}"
        )
    };
    for set in [
        "x = 7",
        "y = 8",
        "operator = '0x00000000000000000000000000000000000000c3'",
        "update_operator = '0x00000000000000000000000000000000000000c4'",
        "updated_log = 5",
        "minted_block = 3",
        "minted_log = 1",
        "estate_size = 2",
        "updated_time = 9",
        "updated_time_block = 1",
        "token_address = token_address, token_id = token_id, owner = owner, updated_block = updated_block",
    ] {
        for token in [1, 10] {
            assert_eq!(
                token_right_captures(pool, &row(set, token)).await,
                [],
                "{set} on {token}"
            );
        }
    }
    let fold = format!(
        "INSERT INTO land_authz.token_right
             (token_address, token_id, x, y, owner, operator, update_operator, updated_block, updated_log,
              minted_block, minted_log, updated_time, updated_time_block)
         SELECT token_address, token_id, x, y, owner, operator, update_operator, updated_block, updated_log,
                minted_block, minted_log, 1700000000 + updated_block, updated_block
         FROM land_authz.token_right WHERE token_address = '{RIGHTS}' AND token_id IN (1, 10)
         ON CONFLICT (token_address, token_id) DO UPDATE SET
             owner = EXCLUDED.owner, operator = EXCLUDED.operator, update_operator = EXCLUDED.update_operator,
             x = EXCLUDED.x, y = EXCLUDED.y, updated_block = EXCLUDED.updated_block,
             updated_log = EXCLUDED.updated_log, minted_block = EXCLUDED.minted_block,
             minted_log = EXCLUDED.minted_log, updated_time = EXCLUDED.updated_time,
             updated_time_block = EXCLUDED.updated_time_block"
    );
    assert_eq!(token_right_captures(pool, &fold).await, []);
    // Two backfills of all 4,100 rows, unowned ones included, each in one
    // transaction: one capture each would be past the bound. The second
    // writes only the event time and its block, as the time fill does.
    for set in [
        "minted_block = coalesce(minted_block, 0) + 1",
        "updated_time = 1700000000 + updated_block, updated_time_block = updated_block",
    ] {
        exec(
            pool,
            &format!("UPDATE land_authz.token_right SET {set} WHERE token_address = '{RIGHTS}'"),
        )
        .await;
    }
    assert_eq!(networks(pool).await, net_state((0, 0), (0, 0)));
    let overflows: i64 = sqlx::query_scalar(
        "SELECT sum(overflow_captures)::bigint FROM shop.account_listing_network",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(overflows, 0);
    let mut conn = pool.acquire().await.unwrap();
    assert!(matches!(mode(&mut conn, Utc::now()).await.unwrap(), Mode::Serving(e) if e == epoch));
    drop(conn);
    db.drop().await;
}

/// Each of the four columns the rows read, set to a new value, still
/// captures as before: an owner change captures the key under both owners
/// (from none, too), an updated_block change under its owner, and a new key
/// both keys and both identities; an insert and a delete capture their key
/// and its identity.
#[tokio::test]
async fn each_read_column_of_a_token_right_still_captures() {
    let Some(db) = OwnDb::create("account_token_right_reads").await else {
        return;
    };
    let pool = &db.pool;
    seed_rights_and_serve(pool).await;
    let key = |contract: &str, token: u32| format!("ethereum:{contract}:{token}");
    let capture = |kind: &str, key: &str, who: Option<&str>| {
        (kind.to_owned(), key.to_owned(), who.map(str::to_owned))
    };
    let row = |set: &str, token: u32| {
        format!(
            "UPDATE land_authz.token_right SET {set} WHERE token_address = '{RIGHTS}' AND token_id = {token}"
        )
    };
    let elsewhere = "0x00000000000000000000000000000000000001a2";
    let (k1, k2, k10) = (key(RIGHTS, 1), key(RIGHTS, 2), key(RIGHTS, 10));
    for (sql, want) in [
        (
            row(&format!("owner = '{SELLER}'"), 1),
            vec![capture("token", &k1, Some(OTHER)), capture("token", &k1, Some(SELLER))],
        ),
        (
            row(&format!("owner = '{SELLER}'"), 10),
            vec![capture("token", &k10, None), capture("token", &k10, Some(SELLER))],
        ),
        (row("owner = NULL", 1), vec![capture("token", &k1, None), capture("token", &k1, Some(OTHER))]),
        (row("updated_block = updated_block + 1", 1), vec![capture("token", &k1, Some(OTHER))]),
        (
            row("token_id = 9999", 1),
            vec![
                capture("identity", &k1, None),
                capture("identity", &key(RIGHTS, 9999), None),
                capture("token", &k1, Some(OTHER)),
                capture("token", &key(RIGHTS, 9999), Some(OTHER)),
            ],
        ),
        (
            row(&format!("token_address = '{elsewhere}'"), 1),
            vec![
                capture("identity", &k1, None),
                capture("identity", &key(elsewhere, 1), None),
                capture("token", &k1, Some(OTHER)),
                capture("token", &key(elsewhere, 1), Some(OTHER)),
            ],
        ),
        (
            format!(
                "INSERT INTO land_authz.token_right (token_address, token_id, owner, updated_block, updated_log)
                 VALUES ('{RIGHTS}', 9999, '{SELLER}', 1, 0)"
            ),
            vec![
                capture("identity", &key(RIGHTS, 9999), None),
                capture("token", &key(RIGHTS, 9999), Some(SELLER)),
            ],
        ),
        (
            format!("DELETE FROM land_authz.token_right WHERE token_address = '{RIGHTS}' AND token_id = 2"),
            vec![capture("identity", &k2, None), capture("token", &k2, Some(OTHER))],
        ),
    ] {
        let mut want = want;
        want.sort();
        assert_eq!(token_right_captures(pool, &sql).await, want, "{sql}");
    }
    db.drop().await;
}

/// Compare the identity reads and both sides of the NULL-safe update guard.
fn capture_columns(
    table: &str,
    alias: &str,
    expected_reads: usize,
    capture_name: &str,
) -> std::collections::BTreeSet<String> {
    const SCHEMA: &str = include_str!(concat!(
        env!("DCL_ONE_ROOT"),
        "/schemas/35_shop_account_listing.sql"
    ));
    let function = |name: &str| {
        let start = SCHEMA
            .find(&format!("CREATE FUNCTION {name}("))
            .unwrap_or_else(|| panic!("the schema creates {name}"));
        let len = SCHEMA[start..].find("\n$$;").expect("the function ends");
        (start, &SCHEMA[start..start + len])
    };
    let (at, identities) = function("shop.account_listing_identities");
    let prefix = format!("{alias}.");
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let columns = |text: &str, prefix: &str| -> std::collections::BTreeSet<String> {
        text.match_indices(prefix)
            .filter(|(i, _)| !text[..*i].ends_with(word))
            .map(|(i, _)| {
                let rest = &text[i + prefix.len()..];
                rest[..rest.find(|c: char| !word(c)).unwrap_or(rest.len())].to_owned()
            })
            .collect()
    };
    let (mut rows, mut triggers) = (0, 0);
    let mut read = std::collections::BTreeSet::new();
    let mut subqueries = 0;
    for (i, _) in SCHEMA.match_indices(table) {
        let after = &SCHEMA[i + table.len()..];
        if SCHEMA[..i].ends_with("('") && after.starts_with("', '") {
            rows += 1;
        } else if SCHEMA[..i].ends_with(" ON ") && after.starts_with(" FOR EACH ") {
            triggers += 1;
        } else if (at..at + identities.len()).contains(&i)
            && after
                .strip_prefix(&format!(" {alias}"))
                .is_some_and(|rest| !rest.starts_with(word))
        {
            if alias == "tr" {
                // Only token_right uses this alias throughout the function.
                read.extend(columns(identities, &prefix));
                subqueries += 1;
                continue;
            }
            // Other tables also use e. Scope this read from (SELECT to
            // the parenthesis that closes it.
            let start = SCHEMA[..i].rfind("(SELECT").expect("a subquery");
            let mut depth = 0;
            let end = SCHEMA[start..]
                .char_indices()
                .find_map(|(j, c)| {
                    match c {
                        '(' => depth += 1,
                        ')' => depth -= 1,
                        _ => {}
                    }
                    (depth == 0).then_some(start + j)
                })
                .expect("the subquery closes");
            let subquery = &SCHEMA[start..end];
            assert!(
                !subquery.contains("e.*"),
                "an `e.*` read takes every column"
            );
            read.extend(columns(subquery, &prefix));
            subqueries += 1;
        } else {
            panic!(
                "{table} named outside its install rows and account_listing_identities' `{alias}`: {}",
                &SCHEMA[i.saturating_sub(80)..i + table.len()]
            );
        }
    }
    assert_eq!(
        (rows, triggers, subqueries),
        (2, 2, expected_reads),
        "a new reference to {table}: check the columns the guard compares"
    );
    assert!(!read.contains(""), "a wildcard reads every column");
    let (_, capture) = function(capture_name);
    let compared = capture
        .split_once("IF (NEW.")
        .and_then(|(_, rest)| rest.split_once(')'))
        .map(|(list, _)| format!("NEW.{list}"))
        .expect("the guard compares NEW's columns");
    let guard: std::collections::BTreeSet<String> = compared
        .split(", ")
        .map(|c| c.trim_start_matches("NEW.").to_owned())
        .collect();
    assert_eq!(read, guard);

    assert!(
        capture.contains(&format!(
            "IS NOT DISTINCT FROM ({})",
            compared.replace("NEW.", "OLD.")
        )),
        "the guard compares OLD's same columns, NULL as a value"
    );
    let own: std::collections::BTreeSet<String> = columns(capture, "OLD.")
        .union(&columns(capture, "NEW."))
        .cloned()
        .collect();
    assert!(
        own.is_subset(&guard),
        "the capture reads {own:?}, the guard compares {guard:?}"
    );
    guard
}

#[test]
fn the_token_right_guard_compares_every_column_the_rows_read() {
    capture_columns(
        "land_authz.token_right",
        "tr",
        2,
        "shop.account_listing_capture_token_right",
    );
}

/// A capture migration replaces exactly one function with the full fresh
/// definition, including its language, volatility and security settings.
fn assert_capture_definition(function: &str, name: &str, step: &str) {
    const SCHEMA: &str = include_str!(concat!(
        env!("DCL_ONE_ROOT"),
        "/schemas/35_shop_account_listing.sql"
    ));
    let head = format!("CREATE FUNCTION {function}");
    let start = SCHEMA.find(&head).expect("the bootstrap creates it");
    let len = SCHEMA[start..].find("\n$$;").expect("it ends") + "\n$$;".len();
    let definition = &SCHEMA[start + "CREATE FUNCTION ".len()..start + len];
    assert!(
        step.contains(&format!("CREATE OR REPLACE FUNCTION {definition}\n")),
        "{} must replace the function with the bootstrap's definition exactly:\n\n{definition}\n",
        name
    );
    assert_eq!(step.matches("CREATE OR REPLACE FUNCTION").count(), 1);
    assert!(
        !step.contains("CREATE FUNCTION "),
        "{} creates nothing",
        name
    );
}

/// A database migrated from the capture function without its guard, the
/// guard's step unrecorded, ends with the definition a fresh one has, as
/// PostgreSQL prints it whole (language, volatility, security, settings and
/// body).
async fn assert_capture_upgrade(label: &'static str, function: &str, step: &str) {
    let Some(db) = OwnDb::create(label).await else {
        return;
    };
    let pool = &db.pool;
    let definition = || async {
        sqlx::query_scalar::<_, String>("SELECT pg_get_functiondef($1::text::regprocedure)")
            .bind(function)
            .fetch_one(pool)
            .await
            .unwrap()
    };
    let fresh = definition().await;
    let guard = fresh
        .find("    IF TG_OP = 'UPDATE' THEN")
        .expect("the update guard");
    let after = fresh
        .find("    IF shop.account_listing_overflowed('ethereum')")
        .expect("the body after the guard");
    let older = format!("{}{}", &fresh[..guard], &fresh[after..]);
    exec(pool, &older).await;
    sqlx::query("DELETE FROM meta.schema_steps WHERE step = $1")
        .bind(step)
        .execute(pool)
        .await
        .unwrap();
    assert_ne!(definition().await, fresh);
    let done =
        crate::db::schema_migrate::migrate(pool, crate::db::SCHEMA_SQL, crate::db::MIGRATIONS_SQL)
            .await
            .unwrap();
    assert_eq!(done.steps, [step]);
    assert_eq!(definition().await, fresh);
    db.drop().await;
}

#[test]
fn the_token_right_guard_step_carries_the_bootstrap_definition() {
    assert_capture_definition(
        "shop.account_listing_capture_token_right()",
        guard_step!(),
        include_str!(concat!(
            env!("DCL_ONE_ROOT"),
            "/schemas/migrations/",
            guard_step!(),
            ".sql"
        )),
    );
}

#[tokio::test]
async fn the_token_right_guard_step_brings_a_migrated_database_to_the_bootstrap() {
    assert_capture_upgrade(
        "account_token_right_step",
        "shop.account_listing_capture_token_right()",
        guard_step!(),
    )
    .await;
}

/// Transfers of RIGHTS tokens 1..=5,000 in land_authz.authz_event at blocks
/// 101..=5,100, indexed without their sender and transaction (as rows indexed
/// before step 0073 are), and an approval of token 1 at block 99, written
/// before the build turns capture on; the rows are built and served.
async fn seed_transfers_and_serve(pool: &PgPool) -> i64 {
    seed(pool).await;
    exec(
        pool,
        &format!(
            "INSERT INTO land_authz.authz_event (block_number, log_index, block_time, token_address, kind, token_id, account)
             SELECT 100 + g, 0, 1700000000 + g, '{RIGHTS}', 'transfer', g, '{OTHER}' FROM generate_series(1, 5000) g;
             INSERT INTO land_authz.authz_event (block_number, log_index, block_time, token_address, kind, token_id, account)
             VALUES (99, 0, 1700000000, '{RIGHTS}', 'approval', 1, '{OTHER}')"
        ),
    )
    .await;
    let epoch = build(pool).await.unwrap();
    activate(pool, epoch).await.unwrap();
    epoch
}

/// An update of land_authz.authz_event that leaves the six columns the rows
/// read (token_address, token_id, kind, block_number, log_index, block_time)
/// as they were captures nothing: one of any other column, alone; the
/// transfer-parties repair's sender and transaction together; the six set to
/// their own values; on a transfer and on an approval. The repair of every
/// transfer in one transaction, past the capture bound, leaves both networks
/// clean and the rows served.
#[tokio::test]
async fn an_authz_event_update_that_keeps_the_read_columns_captures_nothing() {
    let Some(db) = OwnDb::create("account_authz_event_guard").await else {
        return;
    };
    let pool = &db.pool;
    let epoch = seed_transfers_and_serve(pool).await;
    let row = |set: &str, block: u32| {
        format!(
            "UPDATE land_authz.authz_event SET {set} WHERE block_number = {block} AND log_index = 0"
        )
    };
    for set in [
        format!("from_address = '{SELLER}'"),
        "tx_hash = '0x01'".to_owned(),
        format!("from_address = '{SELLER}', tx_hash = '0x01'"),
        format!("account = '{SELLER}'"),
        "operator = '0x00000000000000000000000000000000000000c3'".to_owned(),
        "approved = true".to_owned(),
        "token_address = token_address, token_id = token_id, kind = kind, block_number = block_number, \
         log_index = log_index, block_time = block_time"
            .to_owned(),
    ] {
        for block in [101, 99] {
            assert_eq!(
                token_right_captures(pool, &row(&set, block)).await,
                [],
                "{set} on {block}"
            );
        }
    }
    // The transfer-parties repair of all 5,000 transfers in one transaction,
    // as `repair_transfer_parties` writes them: two captures each would be
    // past the bound.
    exec(
        pool,
        "UPDATE land_authz.authz_event e SET from_address = '0x0000000000000000000000000000000000000000',
             tx_hash = '0x' || lpad(to_hex(e.block_number), 64, '0')
         WHERE e.kind = 'transfer' AND (e.from_address IS NULL OR e.tx_hash IS NULL)",
    )
    .await;
    assert_eq!(networks(pool).await, net_state((0, 0), (0, 0)));
    let overflows: i64 = sqlx::query_scalar(
        "SELECT sum(overflow_captures)::bigint FROM shop.account_listing_network",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(overflows, 0);
    let mut conn = pool.acquire().await.unwrap();
    assert!(matches!(mode(&mut conn, Utc::now()).await.unwrap(), Mode::Serving(e) if e == epoch));
    drop(conn);
    db.drop().await;
}

/// Each of the six columns the rows read, set to a new value, still captures
/// as before: the block time (the block-time repair), the position and the
/// token capture the transfer's key twice (old and new), a kind change only
/// the side that is a transfer, a new key both keys; an insert and a delete
/// of a transfer capture its key.
#[tokio::test]
async fn each_read_column_of_an_authz_event_still_captures() {
    let Some(db) = OwnDb::create("account_authz_event_reads").await else {
        return;
    };
    let pool = &db.pool;
    seed_transfers_and_serve(pool).await;
    let key = |contract: &str, token: u32| format!("ethereum:{contract}:{token}");
    let token = |key: &str| ("token".to_owned(), key.to_owned(), None::<String>);
    let row = |set: &str, block: u32| {
        format!(
            "UPDATE land_authz.authz_event SET {set} WHERE block_number = {block} AND log_index = 0"
        )
    };
    let elsewhere = "0x00000000000000000000000000000000000001a2";
    let (k1, k2) = (key(RIGHTS, 1), key(RIGHTS, 2));
    for (sql, want) in [
        (row("block_time = block_time + 1", 101), vec![token(&k1), token(&k1)]),
        (row("block_number = 90000", 101), vec![token(&k1), token(&k1)]),
        (row("log_index = 7", 101), vec![token(&k1), token(&k1)]),
        (row("kind = 'approval'", 101), vec![token(&k1)]),
        (row("kind = 'transfer'", 99), vec![token(&k1)]),
        (row("token_id = 9999", 101), vec![token(&k1), token(&key(RIGHTS, 9999))]),
        (
            row(&format!("token_address = '{elsewhere}'"), 101),
            vec![token(&k1), token(&key(elsewhere, 1))],
        ),
        (
            format!(
                "INSERT INTO land_authz.authz_event (block_number, log_index, block_time, token_address, kind, token_id, account)
                 VALUES (90000, 0, 1800000000, '{RIGHTS}', 'transfer', 9999, '{SELLER}')"
            ),
            vec![token(&key(RIGHTS, 9999))],
        ),
        (
            "DELETE FROM land_authz.authz_event WHERE block_number = 102 AND log_index = 0".to_owned(),
            vec![token(&k2)],
        ),
    ] {
        let mut want = want;
        want.sort();
        assert_eq!(token_right_captures(pool, &sql).await, want, "{sql}");
    }
    db.drop().await;
}

#[test]
fn the_authz_event_guard_compares_every_column_the_rows_read() {
    let guard = capture_columns(
        "land_authz.authz_event",
        "e",
        3,
        "shop.account_listing_capture_authz_event",
    );
    assert!(
        guard.contains("block_time"),
        "the block-time repair is a change"
    );
}

/// The step that puts the guard on the authz_event capture function.
macro_rules! authz_event_guard_step {
    () => {
        "0136_shop_account_listing_authz_event_guard"
    };
}

#[test]
fn the_authz_event_guard_step_carries_the_bootstrap_definition() {
    assert_capture_definition(
        "shop.account_listing_capture_authz_event()",
        authz_event_guard_step!(),
        include_str!(concat!(
            env!("DCL_ONE_ROOT"),
            "/schemas/migrations/",
            authz_event_guard_step!(),
            ".sql"
        )),
    );
}

#[tokio::test]
async fn the_authz_event_guard_step_brings_a_migrated_database_to_the_bootstrap() {
    assert_capture_upgrade(
        "account_authz_event_step",
        "shop.account_listing_capture_authz_event()",
        authz_event_guard_step!(),
    )
    .await;
}
