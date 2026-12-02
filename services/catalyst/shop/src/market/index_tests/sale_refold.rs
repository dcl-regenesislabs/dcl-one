use super::*;
use crate::market::{sale_fold, sale_history};

async fn seed(pool: &PgPool, chain: &FakeChain, first: u64, count: u64) {
    let tip = first + count;
    sqlx::query("INSERT INTO shop.chain_cursor(indexer,network,chain_id,start_block,last_block,last_block_hash,
        full_history,folded_block,folded_at,sale_input_version,sale_verified_through,sale_covered_rewinds)
        SELECT name,'matic',137,1,$1,$2,true,$1,timezone('UTC',now()),1,$1,0
        FROM unnest(ARRAY['nft','sales','trade_events']) name")
        .bind(tip as i64).bind(chain.hash_of(tip)).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO shop.nft_contract(network,contract_address,walked_from_block) VALUES('matic',$1,1)")
        .bind(CARL).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO shop.nft_event(network,block_number,log_index,block_time,kind,emitter,
         contract_address,token_id,from_address,to_address,amount,tx_hash)
         SELECT 'matic',$1::bigint+i,1,86400*i,'order_successful',$3,$4,i,$5,$6,75,'0x'||lpad(to_hex(i),64,'0')
         FROM generate_series(1::bigint,$2) i")
        .bind(first as i64).bind(count as i64).bind(nft_index::deployments::Deployments::mainnet(ChainNet::Matic).markets[0].0)
        .bind(CARL).bind(DAVE).bind(BOB).execute(pool).await.unwrap();
    for i in 1..=count {
        order_receipt(chain, first + i, i, DAVE);
    }
}

fn order_receipt(chain: &FakeChain, block: u64, token: u64, seller: &str) {
    let hash = format!("0x{token:064x}");
    let venue = nft_index::deployments::Deployments::mainnet(ChainNet::Matic).markets[0].0;
    let transfer = log_at(
        listings::mana_token(137).unwrap(),
        vec![
            nft_index::TOPIC_TRANSFER.into(),
            topic_addr(BOB),
            topic_addr(seller),
        ],
        (U256::from(75),).abi_encode_params(),
        block,
        0,
    );
    let order = log_at(
        venue,
        vec![
            nft_index::TOPIC_ORDER_SUCCESSFUL.into(),
            topic_word(U256::from(token)),
            topic_addr(seller),
            topic_addr(BOB),
        ],
        (
            FixedBytes::<32>::repeat_byte(1),
            Address::from_str(CARL).unwrap(),
            U256::from(75),
        )
            .abi_encode_params(),
        block,
        1,
    );
    let logs = [transfer, order]
        .iter()
        .map(|l| {
            let mut v = log_json(l);
            v["transactionHash"] = json!(hash);
            v["blockHash"] = json!(chain.hash_of(block));
            v
        })
        .collect::<Vec<_>>();
    chain.receipts.lock().insert(
        hash.clone(),
        json!({"status":"0x1","transactionHash":hash,
        "blockNumber":format!("0x{block:x}"),"blockHash":chain.hash_of(block),"logs":logs}),
    );
}

// A row-by-row economic comparison preserves duplicates. Retry timestamps
// vary independently between the two databases.
async fn economic_rows(pool: &PgPool, table: &str) -> Vec<String> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT (to_jsonb(r)-'receipt_attempted_at'-'creator_attempted_at')::text
         FROM shop.{table} r WHERE network='matic' ORDER BY 1"
    )))
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn assert_same_accounting(candidate: &PgPool, reference: &PgPool) {
    for table in [
        "sale_execution",
        "sale_asset",
        "sale_payment",
        "sale_payout",
        "sale_analytics_day",
        "sale_item_day",
        "sale_account_day",
        "sale_account_total",
        "sale_first_purchase",
        "nft_last_sale",
        "sale_covered_collection",
    ] {
        assert_eq!(
            economic_rows(candidate, table).await,
            economic_rows(reference, table).await,
            "{table}"
        );
    }
}

#[tokio::test]
async fn version_linked_refold_matches_a_full_replay_after_a_sale_moves_days() {
    let Some(candidate) = ScratchDb::create().await else {
        return;
    };
    let reference = ScratchDb::create().await.unwrap();
    let first = nft_index::deployments::Deployments::mainnet(ChainNet::Matic).start + 1000;
    let tip = first + 4;
    let chain = FakeChain::new(tip + 4, vec![], 1000, 100);
    let url = serve(chain.clone()).await;
    let st = state_over(
        candidate.pool.clone(),
        &url,
        index_settings(100, 100),
        false,
    );
    let rpc = Rpc::at(&st.http, &url);
    for db in [&candidate, &reference] {
        seed(&db.pool, &chain, first, 4).await;
        sale_fold::pass(&db.pool, &rpc, ChainNet::Matic)
            .await
            .unwrap();
        assert_eq!(economic_rows(&db.pool, "sale_payment").await.len(), 4);
    }
    let xmin = |pool: PgPool| async move {
        sqlx::query_scalar::<_, String>(
            "SELECT xmin::text FROM shop.sale_execution ORDER BY block_number LIMIT 1",
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let original = xmin(candidate.pool.clone()).await;
    let old_tip = chain.hash_of(tip);
    let old_predecessor = chain.hash_of(tip - 1);
    chain.fork(tip - 1, 0xee, vec![]);
    order_receipt(&chain, tip - 1, 3, ALICE);
    order_receipt(&chain, tip, 4, DAVE);
    for db in [&candidate, &reference] {
        let mut tx = db.pool.begin().await.unwrap();
        sqlx::query(
            "UPDATE shop.nft_event SET block_time=86400*4,from_address=$1 WHERE block_number=$2",
        )
        .bind(ALICE)
        .bind(tip as i64 - 1)
        .execute(&mut *tx)
        .await
        .unwrap();
        let old: uuid::Uuid = sqlx::query_scalar(
            "SELECT sale_input_epoch FROM shop.chain_cursor WHERE indexer='nft'",
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        sqlx::query("UPDATE shop.chain_cursor SET sale_input_epoch=gen_random_uuid(),sale_history_revision=sale_history_revision+1 WHERE indexer='nft'")
            .execute(&mut *tx).await.unwrap();
        sale_history::record_change(
            &mut tx,
            "nft",
            ChainNet::Matic,
            Some(old),
            tip as i64 - 1,
            Some(&old_predecessor),
        )
        .await
        .unwrap();
        // A rewind to an earlier common block supersedes the first boundary.
        crate::market::chain_walk::rewind(
            &mut tx,
            "nft",
            ChainNet::Matic,
            (tip as i64, Some(&old_tip)),
            tip as i64 - 2,
            Some((&chain.hash_of(tip - 2), 86400 * 2)),
        )
        .await
        .unwrap();
        let boundary: (i64, String) = sqlx::query_as(
            "SELECT through_block,through_hash FROM shop.sale_input_change WHERE network='matic' AND indexer='nft'",
        ).fetch_one(&mut *tx).await.unwrap();
        assert_eq!(boundary, (tip as i64 - 2, chain.hash_of(tip - 2)));
        // All three producers finish the replacement branch before accounting resumes.
        sqlx::query(
            "UPDATE shop.chain_cursor SET last_block=$1,last_block_hash=$2,folded_block=$1,
              folded_at=timezone('UTC',now()),sale_verified_through=$1 WHERE network='matic'",
        )
        .bind(tip as i64)
        .bind(chain.hash_of(tip))
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        assert!(
            sale_fold::snapshot(&db.pool, &[ChainNet::Matic], chrono::Utc::now())
                .await
                .unwrap()
                .is_none()
        );
    }
    sqlx::query("DELETE FROM shop.sale_input_change")
        .execute(&reference.pool)
        .await
        .unwrap();
    for db in [&candidate, &reference] {
        sale_fold::pass(&db.pool, &rpc, ChainNet::Matic)
            .await
            .unwrap();
        assert!(
            sale_fold::snapshot(&db.pool, &[ChainNet::Matic], chrono::Utc::now())
                .await
                .unwrap()
                .is_some()
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM shop.sale_input_change")
                .fetch_one(&db.pool)
                .await
                .unwrap(),
            0
        );
    }
    assert_eq!(xmin(candidate.pool.clone()).await, original);
    assert_same_accounting(&candidate.pool, &reference.pool).await;
    let mut replies = Vec::new();
    for db in [&candidate, &reference] {
        assert!(
            !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM shop.sale_analytics_day WHERE day=3*86400)"
            )
            .fetch_one(&db.pool)
            .await
            .unwrap()
        );
        sale_fold::test_support::publish(&db.pool, ChainNet::Ethereum, tip as i64).await;
        sqlx::query("INSERT INTO shop.chain_cursor(indexer,network,chain_id,start_block,last_block,last_block_hash,
             full_history,folded_block,folded_at)
             SELECT name,'matic',137,1,$1,$2,true,$1,timezone('UTC',now())
             FROM unnest(ARRAY['collections','committee']) name")
            .bind(tip as i64).bind(chain.hash_of(tip)).execute(&db.pool).await.unwrap();
        sqlx::query("INSERT INTO shop.mirror_state(mirror,network,source_url,last_complete_pass_at)
            SELECT 'items',net,'fixture',timezone('UTC',now()) FROM unnest(ARRAY['ethereum','matic']) net")
            .execute(&db.pool).await.unwrap();
        let state = state_over(
            db.pool.clone(),
            &url,
            IndexSettings {
                sales_enabled: true,
                collections_enabled: true,
                committee_enabled: true,
                ..index_settings(100, 100)
            },
            false,
        );
        let app = crate::market::market_router(state);
        let mut results = Vec::new();
        for path in [
            "/v1/sales?network=matic".into(),
            format!("/v1/sales/summary?network=matic&seller={ALICE}"),
            format!("/v1/accounts?address={BOB}"),
            "/v1/rankings/collectors/all".into(),
        ] {
            let (status, result) = get_json(&app, &path).await;
            assert_eq!(status, StatusCode::OK, "{path}: {result}");
            results.push(result);
        }
        replies.push(results);
    }
    assert_eq!(replies[0], replies[1]);
    // A linked but noncanonical predecessor must force a full replay.
    let mut tx = candidate.pool.begin().await.unwrap();
    sqlx::query("UPDATE shop.chain_cursor SET sale_history_revision=sale_history_revision+1 WHERE network='matic' AND indexer='nft'").execute(&mut *tx).await.unwrap();
    sale_history::record_change(
        &mut tx,
        "nft",
        ChainNet::Matic,
        None,
        tip as i64 - 1,
        Some(&format!("0x{:064x}", 0xbad)),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    sale_fold::pass(&candidate.pool, &rpc, ChainNet::Matic)
        .await
        .unwrap();
    assert_ne!(xmin(candidate.pool.clone()).await, original);
    assert_same_accounting(&candidate.pool, &reference.pool).await;
    let before_missing = xmin(candidate.pool.clone()).await;
    let mut tx = candidate.pool.begin().await.unwrap();
    sqlx::query(
        "UPDATE shop.chain_cursor SET sale_history_revision=sale_history_revision+1
        WHERE indexer='nft' AND network='matic'",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sale_history::record_change(
        &mut tx,
        "nft",
        ChainNet::Matic,
        None,
        first as i64 - 1,
        Some(&chain.hash_of(first - 1)),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let valid_header = json!({"number": format!("0x{:x}", first-1), "hash": chain.hash_of(first-1), "timestamp": "0x1"});
    for (status, id, result) in [
        (StatusCode::SERVICE_UNAVAILABLE, 1, Value::Null),
        (StatusCode::OK, 97, Value::Null),
        (StatusCode::OK, 97, valid_header),
    ] {
        *chain.header_envelope.lock() = Some((first - 1, status, id, result));
        assert!(
            sale_fold::pass(&candidate.pool, &rpc, ChainNet::Matic)
                .await
                .is_err()
        );
        assert_eq!(xmin(candidate.pool.clone()).await, before_missing);
    }
    *chain.header_envelope.lock() = None;
    *chain.unavailable_http_header.lock() = Some(first - 1);
    assert!(
        sale_fold::pass(&candidate.pool, &rpc, ChainNet::Matic)
            .await
            .is_err()
    );
    assert_eq!(xmin(candidate.pool.clone()).await, before_missing);
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT FROM shop.sale_input_change)")
            .fetch_one(&candidate.pool)
            .await
            .unwrap()
    );
    *chain.unavailable_http_header.lock() = None;
    *chain.missing_headers.lock() = vec![first - 1, tip];
    assert!(
        sale_fold::pass(&candidate.pool, &rpc, ChainNet::Matic)
            .await
            .is_err()
    );
    assert_eq!(xmin(candidate.pool.clone()).await, before_missing);
    assert!(
        sale_fold::snapshot(&candidate.pool, &[ChainNet::Matic], chrono::Utc::now())
            .await
            .unwrap()
            .is_none()
    );
    *chain.missing_headers.lock() = vec![first - 1];
    sale_fold::pass(&candidate.pool, &rpc, ChainNet::Matic)
        .await
        .unwrap();
    assert_ne!(xmin(candidate.pool.clone()).await, before_missing);
    assert_same_accounting(&candidate.pool, &reference.pool).await;
    candidate.drop().await;
    reference.drop().await;
}

#[tokio::test]
async fn full_replay_reasons_count_each_committed_restart_once() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let recorder = dcl_metrics::Registry::new(&[sale_history::FAMILIES])
        .unwrap()
        .build_recorder(dcl_metrics::PrometheusBuilder::new())
        .unwrap();
    let handle = recorder.handle();
    let _local = dcl_metrics::set_default_local_recorder(&recorder);
    let net = ChainNet::Matic;
    let first = nft_index::deployments::Deployments::mainnet(net).start + 1000;
    let chain = FakeChain::new(first + 5, vec![], 1000, 100);
    let url = serve(chain.clone()).await;
    let st = state_over(db.pool.clone(), &url, index_settings(100, 100), false);
    let rpc = Rpc::at(&st.http, &url);
    seed(&db.pool, &chain, first, 1).await;

    for (change, reason) in [
        (None, "missing_publication"),
        (
            Some("UPDATE shop.sale_publication SET input_version=999"),
            "incompatible_publication",
        ),
        (
            Some(
                "UPDATE shop.chain_cursor SET sale_input_epoch=gen_random_uuid() WHERE indexer='sales'",
            ),
            "epoch_change",
        ),
        (
            Some(
                "UPDATE shop.chain_cursor SET sale_history_revision=sale_history_revision+1 WHERE indexer='sales'",
            ),
            "revision_without_boundary",
        ),
        (
            Some("WITH changed AS (UPDATE shop.chain_cursor SET sale_history_revision=sale_history_revision+1,
                 sale_dirty_from=last_block WHERE indexer IN ('sales','nft') RETURNING *) INSERT INTO shop.sale_input_change
                 SELECT network,indexer,sale_input_epoch,sale_history_revision-1,sale_input_epoch,
                 sale_history_revision,last_block-CASE indexer WHEN 'nft' THEN 2 ELSE 1 END,'0x'||lpad(to_hex(last_block-1),64,'0') FROM changed"),
            "boundary_hash_mismatch",
        ),
        (
            Some("WITH changed AS (UPDATE shop.chain_cursor SET sale_history_revision=sale_history_revision+1
                 WHERE indexer='sales' RETURNING *) INSERT INTO shop.sale_input_change
                 SELECT network,indexer,sale_input_epoch,sale_history_revision-1,sale_input_epoch,
                 sale_history_revision,last_block-1,'0x'||lpad(to_hex(last_block-1),64,'0') FROM changed"),
            "boundary_hash_unavailable",
        ),
        (
            Some("UPDATE shop.chain_cursor SET sale_history_revision=sale_history_revision+1,sale_dirty_from=1 WHERE indexer='sales'"),
            "no_surviving_prefix",
        ),
    ] {
        if reason == "boundary_hash_mismatch" {
            // The first sales answer contradicts the stored hash. A repeat
            // would agree, but another input's null must not erase the first.
            chain.first_header_hash.lock().insert(first, format!("0x{:064x}",0xbad));
            chain.missing_headers.lock().push(first-1);
        }
        if reason == "boundary_hash_unavailable" {
            chain.missing_headers.lock().push(first);
        }
        if let Some(change) = change {
            sqlx::query(change).execute(&db.pool).await.unwrap();
        }
        sale_fold::pass(&db.pool, &rpc, net).await.unwrap();
        sale_fold::pass(&db.pool, &rpc, net).await.unwrap();
        let series = format!(
            "catalyst_index_sales_full_replays_total{{network=\"matic\",reason=\"{reason}\"}} 1"
        );
        assert!(
            handle.render().lines().any(|line| line == series),
            "{}",
            handle.render()
        );
    }
    db.drop().await;
}

#[tokio::test]
async fn rewind_then_hashless_repair_keeps_the_prefix_with_a_legacy_writer() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let net = ChainNet::Matic;
    let first = nft_index::deployments::Deployments::mainnet(net).start + 1000;
    let tip = first + 4;
    let through = tip - 2;
    let chain = FakeChain::new(tip + 4, vec![], 1000, 100);
    let url = serve(chain.clone()).await;
    let settings = index_settings(4, 100);
    let st = state_over(db.pool.clone(), &url, settings.clone(), false);
    let rpc = Rpc::at(&st.http, &url);
    let reference = ScratchDb::create().await.unwrap();
    seed(&reference.pool, &chain, first, 4).await;
    seed(&db.pool, &chain, first, 4).await;
    sale_fold::pass(&db.pool, &rpc, net).await.unwrap();
    let oldest = || {
        sqlx::query_scalar::<_, String>(
            "SELECT xmin::text FROM shop.sale_execution ORDER BY block_number LIMIT 1",
        )
        .fetch_one(&db.pool)
    };
    let original = oldest().await.unwrap();
    let ix = NftIndex::new(net);
    let owner = chain_walk::test_owner(&db.pool, &ix, &settings).await;
    let mut tx = db.pool.begin().await.unwrap();
    chain_walk::rewind(
        &mut tx,
        "nft",
        net,
        (tip as i64, Some(&chain.hash_of(tip))),
        through as i64,
        Some((&chain.hash_of(through), 86400 * 2)),
    )
    .await
    .unwrap();
    sqlx::query(
        "UPDATE shop.chain_cursor SET last_block=$1,last_block_hash=$2,folded_block=$1,
          folded_at=timezone('UTC',now()) WHERE indexer='nft' AND network='matic'",
    )
    .bind(tip as i64)
    .bind(chain.hash_of(tip))
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let spent = sale_history::repair(
        &db.pool,
        &chain_walk::RpcSource::new(rpc),
        &ix,
        &owner,
        Some((tip, &chain.hash_of(tip))),
        4,
        &mut 100,
    )
    .await
    .unwrap();
    assert_eq!(spent.requests, 3, "two tip headers and one archive window");
    let proof: (i64,String,bool) = sqlx::query_as("SELECT p.through_block,p.through_hash,
        p.end_revision=c.sale_history_revision FROM shop.sale_input_change p JOIN shop.chain_cursor c USING(network,indexer)
        WHERE p.network='matic' AND p.indexer='nft'").fetch_one(&db.pool).await.unwrap();
    assert_eq!(proof, (through as i64, chain.hash_of(through), true));
    order_receipt(&chain, tip - 1, 3, ALICE);
    for pool in [&db.pool, &reference.pool] {
        sqlx::query(
            "UPDATE shop.nft_event SET from_address=$1,block_time=4*86400 WHERE block_number=$2",
        )
        .bind(ALICE)
        .bind(tip as i64 - 1)
        .execute(pool)
        .await
        .unwrap();
    }
    sale_fold::pass(&reference.pool, &rpc, net).await.unwrap();
    // An older same-epoch writer still accumulates the dirty block and leaves
    // this proof's end revision behind. The independently bounded prefix survives.
    sqlx::query(
        "UPDATE shop.chain_cursor SET sale_history_revision=sale_history_revision+1,
         sale_dirty_from=least(sale_dirty_from,$1) WHERE network='matic' AND indexer='nft'",
    )
    .bind(tip as i64)
    .execute(&db.pool)
    .await
    .unwrap();
    sale_fold::pass(&db.pool, &rpc, net).await.unwrap();
    assert_eq!(oldest().await.unwrap(), original);
    assert!(
        sale_fold::snapshot(&db.pool, &[net], chrono::Utc::now())
            .await
            .unwrap()
            .is_some()
    );
    assert_same_accounting(&db.pool, &reference.pool).await;
    // A linked witness can also be pruned while the same-epoch dirty block
    // still independently proves the suffix.
    let mut tx = db.pool.begin().await.unwrap();
    sqlx::query(
        "UPDATE shop.chain_cursor SET sale_history_revision=sale_history_revision+1,
        sale_dirty_from=$1 WHERE network='matic' AND indexer='nft'",
    )
    .bind(through as i64 + 1)
    .execute(&mut *tx)
    .await
    .unwrap();
    sale_history::record_change(
        &mut tx,
        "nft",
        net,
        None,
        through as i64,
        Some(&chain.hash_of(through)),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    chain.missing_headers.lock().push(through);
    sale_fold::pass(&db.pool, &rpc, net).await.unwrap();
    assert_eq!(oldest().await.unwrap(), original);
    assert_same_accounting(&db.pool, &reference.pool).await;
    // This window has spare budget but the predecessor is pruned. The
    // ordinary tip brackets and versioned dirty block still cover the repair.
    chain.missing_headers.lock().push(through);
    sqlx::query("UPDATE shop.chain_cursor SET sale_verified_through=$1 WHERE network='matic' AND indexer='nft'")
        .bind(through as i64).execute(&db.pool).await.unwrap();
    *chain.unavailable_http_header.lock() = Some(through);
    assert!(
        sale_history::repair(
            &db.pool,
            &chain_walk::RpcSource::new(rpc),
            &ix,
            &owner,
            Some((tip, &chain.hash_of(tip))),
            10,
            &mut 100
        )
        .await
        .is_err()
    );
    assert_eq!(
        sale_history::pending(&db.pool, &ix).await.unwrap(),
        Some(through as i64 + 1)
    );
    *chain.unavailable_http_header.lock() = None;
    let spent = sale_history::repair(
        &db.pool,
        &chain_walk::RpcSource::new(rpc),
        &ix,
        &owner,
        Some((tip, &chain.hash_of(tip))),
        10,
        &mut 100,
    )
    .await
    .unwrap();
    assert_eq!(spent.requests, 4);
    assert!(
        sale_history::pending(&db.pool, &ix)
            .await
            .unwrap()
            .is_none()
    );
    sale_fold::pass(&db.pool, &rpc, net).await.unwrap();
    assert_eq!(oldest().await.unwrap(), original);
    reference.drop().await;
    db.drop().await;
}

#[tokio::test]
async fn a_disputed_blocks_sales_are_replaced_across_writer_handovers() {
    let Some(reference) = ScratchDb::create().await else {
        return;
    };
    let net = ChainNet::Matic;
    let first = nft_index::deployments::Deployments::mainnet(net).start + 1000;
    let disputed = first + 2;
    let chain = FakeChain::new(first + 8, vec![], 1000, 100);
    let url = serve(chain.clone()).await;
    let state = state_over(
        reference.pool.clone(),
        &url,
        index_settings(100, 100),
        false,
    );
    let rpc = Rpc::at(&state.http, &url);
    let correct = |pool: PgPool| async move {
        sqlx::query(
            "UPDATE shop.nft_event SET from_address=$1,block_time=3*86400 WHERE block_number=$2",
        )
        .bind(ALICE)
        .bind(disputed as i64)
        .execute(&pool)
        .await
        .unwrap();
    };
    seed(&reference.pool, &chain, first, 4).await;
    correct(reference.pool.clone()).await;
    order_receipt(&chain, disputed, 2, ALICE);
    sale_fold::pass(&reference.pool, &rpc, net).await.unwrap();
    let canonical = chain.hash_of(disputed);
    let other = format!("0x{:064x}", 0xbad);
    for (gap_before_disagreement, later_window, another_new_writer) in [
        (false, false, false),
        (false, false, true),
        (true, false, false),
        (true, true, true),
    ] {
        let db = ScratchDb::create().await.unwrap();
        seed(&db.pool, &chain, first, 4).await;
        sale_fold::pass(&db.pool, &rpc, net).await.unwrap();
        correct(db.pool.clone()).await;
        order_receipt(&chain, disputed, 2, ALICE);
        let mut tx = db.pool.begin().await.unwrap();
        for observation in [Some(canonical.as_str()), None, Some(other.as_str())] {
            if gap_before_disagreement && observation == Some(other.as_str()) {
                sqlx::query(
                    "UPDATE shop.chain_cursor SET sale_history_revision=sale_history_revision+1
                     WHERE indexer='nft' AND network='matic'",
                )
                .execute(&mut *tx)
                .await
                .unwrap();
                if later_window {
                    sqlx::query(
                        "UPDATE shop.chain_cursor SET sale_history_revision=sale_history_revision+1
                         WHERE indexer='nft' AND network='matic'",
                    )
                    .execute(&mut *tx)
                    .await
                    .unwrap();
                    sale_history::record_change(
                        &mut tx,
                        "nft",
                        net,
                        None,
                        disputed as i64 + 1,
                        Some(&chain.hash_of(disputed + 1)),
                    )
                    .await
                    .unwrap();
                }
            }
            sqlx::query(
                "UPDATE shop.chain_cursor SET sale_history_revision=sale_history_revision+1,
                 sale_dirty_from=least(sale_dirty_from,$1) WHERE indexer='nft' AND network='matic'",
            )
            .bind(disputed as i64 + 1)
            .execute(&mut *tx)
            .await
            .unwrap();
            sale_history::record_change(&mut tx, "nft", net, None, disputed as i64, observation)
                .await
                .unwrap();
        }
        // A legacy consumer also sees a full replay boundary.
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT sale_dirty_from FROM shop.chain_cursor
             WHERE indexer='nft' AND network='matic'"
            )
            .fetch_one(&mut *tx)
            .await
            .unwrap(),
            0
        );
        // Model the narrower legacy state from before the disagreement was
        // reflected in sale_dirty_from: it cannot erase the stored dispute.
        sqlx::query(
            "UPDATE shop.chain_cursor SET sale_history_revision=sale_history_revision+1,
             sale_dirty_from=$1 WHERE indexer='nft' AND network='matic'",
        )
        .bind(disputed as i64 + 1)
        .execute(&mut *tx)
        .await
        .unwrap();
        if another_new_writer {
            sqlx::query(
                "UPDATE shop.chain_cursor SET sale_history_revision=sale_history_revision+1
                 WHERE indexer='nft' AND network='matic'",
            )
            .execute(&mut *tx)
            .await
            .unwrap();
            sale_history::record_change(
                &mut tx,
                "nft",
                net,
                None,
                disputed as i64 + 1,
                Some(&chain.hash_of(disputed + 1)),
            )
            .await
            .unwrap();
        }
        assert!(
            sqlx::query_scalar::<_, bool>(
                "SELECT through_hash IS NULL FROM shop.sale_input_change
             WHERE indexer='nft' AND network='matic'"
            )
            .fetch_one(&mut *tx)
            .await
            .unwrap()
        );
        tx.commit().await.unwrap();
        sale_fold::pass(&db.pool, &rpc, net).await.unwrap();
        assert_same_accounting(&db.pool, &reference.pool).await;
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM shop.sale_input_change")
                .fetch_one(&db.pool)
                .await
                .unwrap(),
            0
        );
        db.drop().await;
    }
    reference.drop().await;
}

#[tokio::test]
async fn a_pruned_input_keeps_the_other_epoch_proof_and_a_missing_marker_retries() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let net = ChainNet::Matic;
    let first = nft_index::deployments::Deployments::mainnet(net).start + 1000;
    let tip = first + 4;
    let chain = FakeChain::new(tip + 8, vec![], 1000, 100);
    let url = serve(chain.clone()).await;
    let state = state_over(db.pool.clone(), &url, index_settings(100, 100), false);
    let rpc = Rpc::at(&state.http, &url);
    seed(&db.pool, &chain, first, 4).await;
    sale_fold::pass(&db.pool, &rpc, net).await.unwrap();
    let oldest = || {
        sqlx::query_scalar::<_, String>(
            "SELECT xmin::text FROM shop.sale_execution ORDER BY block_number LIMIT 1",
        )
        .fetch_one(&db.pool)
    };
    let original = oldest().await.unwrap();
    for boundary in [tip - 1, tip + 1] {
        let mut tx = db.pool.begin().await.unwrap();
        let prior=sqlx::query_scalar("SELECT sale_input_epoch FROM shop.chain_cursor WHERE indexer='trade_events' AND network='matic'")
            .fetch_one(&mut *tx).await.unwrap();
        sqlx::query("UPDATE shop.chain_cursor SET sale_input_epoch=gen_random_uuid(),sale_history_revision=sale_history_revision+1
            WHERE indexer='trade_events' AND network='matic'").execute(&mut *tx).await.unwrap();
        sale_history::record_change(
            &mut tx,
            "trade_events",
            net,
            Some(prior),
            boundary as i64,
            Some(&chain.hash_of(boundary)),
        )
        .await
        .unwrap();
        if boundary < tip {
            let through = tip - 2;
            sqlx::query("UPDATE shop.chain_cursor SET sale_history_revision=sale_history_revision+1,sale_dirty_from=$1
                WHERE indexer='nft' AND network='matic'").bind(through as i64+1).execute(&mut *tx).await.unwrap();
            sale_history::record_change(
                &mut tx,
                "nft",
                net,
                None,
                through as i64,
                Some(&chain.hash_of(through)),
            )
            .await
            .unwrap();
            *chain.missing_headers.lock() = vec![through];
        } else {
            // The new deployment lies ahead of the old accounting marker.
            // A lagging provider can temporarily withhold the marker itself.
            sqlx::query("UPDATE shop.chain_cursor SET last_block=$1,last_block_hash=$2,folded_block=$1,sale_verified_through=$1
                WHERE network='matic'").bind(tip as i64+2).bind(chain.hash_of(tip+2)).execute(&mut *tx).await.unwrap();
            *chain.missing_headers.lock() = vec![tip];
        }
        tx.commit().await.unwrap();
        if boundary > tip {
            assert!(sale_fold::pass(&db.pool, &rpc, net).await.is_err());
            assert!(
                sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS(SELECT FROM shop.sale_input_change WHERE indexer='trade_events')"
                )
                .fetch_one(&db.pool)
                .await
                .unwrap()
            );
            chain.missing_headers.lock().clear();
        }
        sale_fold::pass(&db.pool, &rpc, net).await.unwrap();
        assert_eq!(oldest().await.unwrap(), original);
        assert!(
            sale_fold::snapshot(&db.pool, &[net], chrono::Utc::now())
                .await
                .unwrap()
                .is_some()
        );
    }
    db.drop().await;
}

#[tokio::test]
async fn conflicting_inputs_at_a_pruned_height_and_at_the_tip_match_full_replay() {
    let net = ChainNet::Matic;
    let first = nft_index::deployments::Deployments::mainnet(net).start + 1000;
    let tip = first + 4;
    for (changed, cursor_tip) in [(tip - 1, tip), (tip, tip), (tip, tip + 1)] {
        let Some(candidate) = ScratchDb::create().await else {
            return;
        };
        let reference = ScratchDb::create().await.unwrap();
        let chain = FakeChain::new(tip + 8, vec![], 1000, 100);
        let url = serve(chain.clone()).await;
        let state = state_over(
            candidate.pool.clone(),
            &url,
            index_settings(100, 100),
            false,
        );
        let rpc = Rpc::at(&state.http, &url);
        for db in [&candidate, &reference] {
            seed(&db.pool, &chain, first, 4).await;
        }
        sale_fold::pass(&candidate.pool, &rpc, net).await.unwrap();
        let old_hash = chain.hash_of(changed);
        chain.fork(changed, 0xee, vec![]);
        for height in changed..=tip {
            order_receipt(
                &chain,
                height,
                height - first,
                if height == changed { ALICE } else { DAVE },
            );
        }
        for db in [&candidate, &reference] {
            let mut tx = db.pool.begin().await.unwrap();
            sqlx::query("UPDATE shop.nft_event SET block_time=block_time+86400,from_address=$1 WHERE network='matic' AND block_number=$2")
                .bind(ALICE).bind(changed as i64).execute(&mut *tx).await.unwrap();
            sqlx::query("UPDATE shop.chain_cursor SET last_block_hash=$1,last_block=$2 WHERE network='matic'")
                .bind(chain.hash_of(cursor_tip)).bind(cursor_tip as i64)
                .execute(&mut *tx)
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }
        sale_fold::pass(&reference.pool, &rpc, net).await.unwrap();
        let mut tx = candidate.pool.begin().await.unwrap();
        let new_hash = chain.hash_of(changed);
        for (indexer, hash) in [("nft", &old_hash), ("sales", &new_hash)] {
            if indexer == "sales" && changed == tip {
                continue;
            }
            sqlx::query("UPDATE shop.chain_cursor SET sale_history_revision=sale_history_revision+1, sale_dirty_from=$1 WHERE network='matic' AND indexer=$2")
                .bind(changed as i64+1).bind(indexer).execute(&mut *tx).await.unwrap();
            sale_history::record_change(&mut tx, indexer, net, None, changed as i64, Some(hash))
                .await
                .unwrap();
        }
        tx.commit().await.unwrap();
        if changed == tip {
            // The provider serves the old fork once at the output block.
            // Also cover an output below every cursor tip, where only
            // the mandatory window read can expose the contradiction.
            chain.first_header_hash.lock().insert(tip, old_hash);
        } else {
            // Two stored predecessors already disagree before the RPC read.
            chain.missing_headers.lock().push(changed);
        }
        // A full replay needs the changed sale's receipt header. Until it
        // is available, both the proof and the closed read gate survive.
        assert!(sale_fold::pass(&candidate.pool, &rpc, net).await.is_err());
        assert!(
            sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT FROM shop.sale_input_change)")
                .fetch_one(&candidate.pool)
                .await
                .unwrap()
        );
        assert!(
            sale_fold::snapshot(&candidate.pool, &[net], chrono::Utc::now())
                .await
                .unwrap()
                .is_none()
        );
        chain.missing_headers.lock().clear();
        sale_fold::pass(&candidate.pool, &rpc, net).await.unwrap();
        assert_same_accounting(&candidate.pool, &reference.pool).await;
        assert!(
            sale_fold::snapshot(&candidate.pool, &[net], chrono::Utc::now())
                .await
                .unwrap()
                .is_some()
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM shop.sale_input_change")
                .fetch_one(&candidate.pool)
                .await
                .unwrap(),
            0
        );
        reference.drop().await;
        candidate.drop().await;
    }
}
