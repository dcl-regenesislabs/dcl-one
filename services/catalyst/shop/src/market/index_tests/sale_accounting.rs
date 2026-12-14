use super::*;

#[tokio::test]
async fn sales_replay_backfills_only_the_transaction_hash_on_a_transfer() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let mut conn = db.pool.acquire().await.unwrap();
    let log = nft_index::tests::transfer_log(CARL, ALICE, BOB, U256::from(12), 100, 2);
    let mut row = nft_index::decode_log(&log, 0).unwrap().unwrap();
    row.tx_hash = None;
    nft_index::insert_events(&mut conn, ChainNet::Matic, std::slice::from_ref(&row))
        .await
        .unwrap();
    row.tx_hash = Some(format!("0x{:064x}", 2));
    row.block_time = 200;
    // Another receiver is another log: it never supplies the hash.
    let other = nft_index::NftEvent {
        to_address: Some(DAVE.into()),
        ..row.clone()
    };
    assert_eq!(
        nft_index::insert_events(&mut conn, ChainNet::Matic, std::slice::from_ref(&other))
            .await
            .unwrap(),
        0
    );
    for count in [1, 0] {
        assert_eq!(
            nft_index::insert_events(&mut conn, ChainNet::Matic, std::slice::from_ref(&row))
                .await
                .unwrap(),
            count
        );
    }
    let kept: (String, i64, String) =
        sqlx::query_as("SELECT tx_hash,block_time,to_address FROM shop.nft_event")
            .fetch_one(&mut *conn)
            .await
            .unwrap();
    assert_eq!(kept, (row.tx_hash.unwrap(), 0, BOB.into()));
    drop(conn);
    db.drop().await;
}

#[tokio::test]
async fn sales_trade_replay_completes_old_payment_data_only_for_the_same_execution() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let mut conn = db.pool.acquire().await.unwrap();
    let net = ChainNet::Matic;
    let market = trade_events::marketplaces(net)[1].0;
    let log = trade_events::tests::traded_log(100, 1, market, ALICE, BOB, "0x01", 1, false);
    let execution = trade_events::decode_log(&log, 123).unwrap().unwrap();
    let mut old = execution.clone();
    old.assets.as_mut().unwrap()["received"][0]
        .as_object_mut()
        .unwrap()
        .remove("extra");
    assert_eq!(
        trade_events::insert_events(&mut conn, net, &[old])
            .await
            .unwrap(),
        1
    );
    let mut fork = execution.clone();
    fork.tx_hash = format!("0x{:064x}", 55);
    assert_eq!(
        trade_events::insert_events(&mut conn, net, &[fork])
            .await
            .unwrap(),
        0
    );
    for expected in [1, 0] {
        assert_eq!(
            trade_events::insert_events(&mut conn, net, std::slice::from_ref(&execution))
                .await
                .unwrap(),
            expected
        );
    }
    let assets: Value = sqlx::query_scalar("SELECT assets FROM shop.trade_event")
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    assert_eq!(Some(assets), execution.assets);
    drop(conn);
    db.drop().await;
}

#[tokio::test]
async fn ethereum_sales_preserve_name_fees_and_bids_across_replay_and_rewind() {
    use crate::market::ethereum_sales::{
        ERC721_BID, EthereumSalesIndex, NAME_CONTROLLER, TOPIC_NAME_BOUGHT,
    };

    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let mut conn = db.pool.acquire().await.unwrap();
    let price = U256::from(100u8).pow(U256::from(10u8));
    let name = log_at(
        NAME_CONTROLLER,
        vec![TOPIC_NAME_BOUGHT.into(), topic_addr(ALICE), topic_addr(BOB)],
        (price, "alice").abi_encode_params(),
        100,
        3,
    );
    let mut bid =
        sales_index::tests::bid_accepted_log(ALICE, U256::from(4), BOB, CARL, 0x11, 20, 100, 4);
    bid.address = ERC721_BID.into();
    let logs = [name, bid];
    let times = HashMap::from([(100, 1_700_000_000)]);
    let index = EthereumSalesIndex;
    assert_eq!(index.write(&mut conn, &logs, &times).await.unwrap(), 2);
    assert_eq!(index.write(&mut conn, &logs, &times).await.unwrap(), 0);
    let row: (String, String, String, String) =
        sqlx::query_as("SELECT name, caller, beneficiary, price::text FROM shop.name_purchase")
            .fetch_one(&mut *conn)
            .await
            .unwrap();
    assert_eq!(
        row,
        ("alice".into(), ALICE.into(), BOB.into(), price.to_string())
    );
    sqlx::query("UPDATE shop.sale_event SET bid_fee = NULL")
        .execute(&mut *conn)
        .await
        .unwrap();
    assert_eq!(index.write(&mut conn, &logs, &times).await.unwrap(), 1);
    let fee: String =
        sqlx::query_scalar("SELECT bid_fee::text FROM shop.sale_event WHERE network = 'ethereum'")
            .fetch_one(&mut *conn)
            .await
            .unwrap();
    assert_eq!(fee, "0");
    index.rewind(&mut conn, 99).await.unwrap();
    let remaining: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM shop.name_purchase) + (SELECT count(*) FROM shop.sale_event)",
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    assert_eq!(remaining, 0);
    drop(conn);
    db.drop().await;
}

#[tokio::test]
async fn ethereum_sales_walk_withdraws_name_fees_on_a_reorg_and_publishes_the_refill() {
    use crate::market::ethereum_sales::{EthereumSalesIndex, NAME_CONTROLLER, TOPIC_NAME_BOUGHT};
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let ix = EthereumSalesIndex;
    let start = ix.start_block();
    let block = start + 20;
    let purchase = |amount: u64| {
        log_at(
            NAME_CONTROLLER,
            vec![TOPIC_NAME_BOUGHT.into(), topic_addr(ALICE), topic_addr(BOB)],
            (U256::from(amount), "alice").abi_encode_params(),
            block,
            1,
        )
    };
    let chain = FakeChain::new(block + 16, vec![purchase(100)], 1000, 10);
    chain.chain_id.store(1, Ordering::SeqCst);
    let url = serve(chain.clone()).await;
    let st = state_over(db.pool.clone(), &url, index_settings(100, 10), false);
    assert!(publish(&st, &url, &ix).await.published);
    assert_eq!(
        sales_index::status(&db.pool, &IndexSettings::default()).await["ethereum"]["ready"],
        true
    );
    chain.fork(block, 0xee, vec![purchase(200)]);
    assert!(pass(&st, &url, &ix).await.reorg_rewound_to.is_some());
    assert_eq!(
        sales_index::status(&db.pool, &IndexSettings::default()).await["ethereum"]["ready"],
        false
    );
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM shop.name_purchase")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
    assert!(publish(&st, &url, &ix).await.published);
    let fees: Vec<String> = sqlx::query_scalar("SELECT price::text FROM shop.name_purchase")
        .fetch_all(&db.pool)
        .await
        .unwrap();
    assert_eq!(fees, ["200"]);
    db.drop().await;
}

#[tokio::test]
async fn sales_accounting_publishes_one_common_prefix_and_rechecks_inputs_after_folding() {
    use crate::market::{ethereum_sales, sale_fold};
    use chrono::{Duration, Utc};
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let net = ChainNet::Ethereum;
    let block = nft_index::deployments::Deployments::mainnet(net).start + 60;
    let chain = FakeChain::new(block + 14, vec![], 1000, 10);
    chain.chain_id.store(1, Ordering::SeqCst);
    let url = serve(chain.clone()).await;
    let st = state_over(db.pool.clone(), &url, index_settings(100, 10), false);
    let rpc = Rpc::at(&st.http, &url);
    for (name, tip) in [
        ("nft", block + 1),
        ("sales", block),
        ("trade_events", block + 2),
    ] {
        sqlx::query("INSERT INTO shop.chain_cursor(indexer,network,chain_id,start_block,last_block,last_block_hash,
              full_history,folded_block,folded_at,sale_input_version,sale_verified_through,sale_covered_rewinds)
            VALUES ($1,'ethereum',1,1,$2,$3,true,$2,timezone('UTC',now()),1,$2,0)")
            .bind(name).bind(tip as i64).bind(chain.hash_of(tip)).execute(&db.pool).await.unwrap();
    }
    let price: U256 = U256::from(1u8) << 190;
    let log = log_at(
        ethereum_sales::BURNING_NAME_CONTROLLER,
        vec![
            ethereum_sales::TOPIC_NAME_BOUGHT.into(),
            topic_addr(ALICE),
            topic_addr(BOB),
        ],
        (price, "alice").abi_encode_params(),
        block,
        8,
    );
    let mut conn = db.pool.acquire().await.unwrap();
    ethereum_sales::EthereumSalesIndex
        .write(
            &mut conn,
            &[log],
            &HashMap::from([(block as i64, 1700000000)]),
        )
        .await
        .unwrap();
    drop(conn);
    sale_fold::pass(&db.pool, &rpc, net).await.unwrap();
    let fees: (String, String, i64) =
        sqlx::query_as("SELECT name_fees::text,burn_fees::text,sales FROM shop.sale_analytics_day")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(fees, (price.to_string(), price.to_string(), 0));
    let p: (i64,String,String,String,i64) = sqlx::query_as(
        "SELECT m.block_number,m.block_hash,p.gross::text,p.payer,(SELECT count(*) FROM shop.sale_asset)
         FROM shop.sale_publication m JOIN shop.sale_payment p USING (network)")
        .fetch_one(&db.pool).await.unwrap();
    assert_eq!(
        p,
        (
            block as i64,
            chain.hash_of(block),
            price.to_string(),
            ALICE.into(),
            0
        )
    );
    assert!(
        sale_fold::snapshot(&db.pool, &[net], Utc::now())
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        sale_fold::snapshot(&db.pool, &ChainNet::ALL, Utc::now())
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        sale_fold::snapshot(&db.pool, &[net], Utc::now() + Duration::minutes(31))
            .await
            .unwrap()
            .is_none()
    );
    let earlier = block as i64 - 10;
    sqlx::query("INSERT INTO shop.sale_execution(network,block_number,log_index,tx_hash,venue,kind,block_time,receipt_read)
        VALUES('ethereum',$1,1,$2,$3,'order',86400,true)").bind(earlier).bind(format!("0x{:064x}",97)).bind(ALICE).execute(&db.pool).await.unwrap();
    sqlx::query("INSERT INTO shop.nft_contract(network,contract_address,walked_from_block,backfill_from_block,backfilled_to_block)
        VALUES('ethereum',$1,$2,$2::bigint-2,$2::bigint-1)").bind(BOB).bind(block as i64).execute(&db.pool).await.unwrap();
    assert!(
        sale_fold::snapshot(&db.pool, &[net], Utc::now())
            .await
            .unwrap()
            .is_none()
    );
    sale_fold::pass(&db.pool, &rpc, net).await.unwrap();
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM shop.sale_execution WHERE block_number=$1)"
        )
        .bind(earlier)
        .fetch_one(&db.pool)
        .await
        .unwrap()
    );
    // A second late arrival must preserve a confirmed receipt between the
    // old discovery boundary and the new one.
    let between = block as i64 - 2;
    sqlx::query("INSERT INTO shop.sale_execution(network,block_number,log_index,tx_hash,venue,kind,block_time,receipt_read)
        VALUES('ethereum',$1,2,$2,$3,'order',86400,true)").bind(between).bind(format!("0x{:064x}",98)).bind(ALICE).execute(&db.pool).await.unwrap();
    sqlx::query("INSERT INTO shop.nft_contract(network,contract_address,walked_from_block,backfill_from_block,backfilled_to_block)
        VALUES('ethereum',$1,$2,$2::bigint-1,$2::bigint-1)").bind(DAVE).bind(block as i64).execute(&db.pool).await.unwrap();
    sale_fold::pass(&db.pool, &rpc, net).await.unwrap();
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM shop.sale_execution WHERE block_number=$1 AND receipt_read)"
        )
        .bind(between)
        .fetch_one(&db.pool)
        .await
        .unwrap()
    );
    // The walk can advance between folds while the recent common prefix stands.
    sqlx::query("UPDATE shop.chain_cursor SET last_block=$1,last_block_hash=$2,sale_verified_through=$1 WHERE indexer='nft'")
        .bind(block as i64+5).bind(chain.hash_of(block+5)).execute(&db.pool).await.unwrap();
    assert!(
        sale_fold::snapshot(&db.pool, &[net], Utc::now())
            .await
            .unwrap()
            .is_some()
    );
    // Hold the second branch check after rows are staged and before input locks.
    // Exercise both a same-height repair and a rewind by an independent owner.
    for change in ["proof", "revision", "rewind"] {
        let rewind = change == "rewind";
        let warm = sale_fold::snapshot(&db.pool, &[net], Utc::now())
            .await
            .unwrap()
            .unwrap();
        let token = warm.generations.clone();
        assert!(warm.expires_at > Utc::now());
        drop(warm);
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        *chain.gate_at.lock() = Some((block, gate.clone()));
        let waiting = chain.probes_waiting.load(Ordering::SeqCst);
        let (pool, http, endpoint) = (db.pool.clone(), st.http.clone(), url.clone());
        let task =
            tokio::spawn(
                async move { sale_fold::pass(&pool, &Rpc::at(&http, &endpoint), net).await },
            );
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while chain.probes_waiting.load(Ordering::SeqCst) == waiting {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        if change == "proof" {
            // A proof written after selection must survive the losing transaction.
            let mut tx = db.pool.begin().await.unwrap();
            chain_walk::rewind(
                &mut tx,
                "nft",
                net,
                (block as i64 + 5, Some(&chain.hash_of(block + 5))),
                block as i64,
                Some((&chain.hash_of(block), 86400)),
            )
            .await
            .unwrap();
            sqlx::query("UPDATE shop.chain_cursor SET folded_block=last_block,folded_at=timezone('UTC',now())
                WHERE network='ethereum' AND indexer='nft'").execute(&mut *tx).await.unwrap();
            tx.commit().await.unwrap();
        } else if rewind {
            sqlx::query("UPDATE shop.chain_cursor SET last_block=last_block-10,folded_block=NULL,folded_at=NULL,
                         sale_history_revision=sale_history_revision+1,reorg_rewinds=reorg_rewinds+1 WHERE indexer='nft'")
                .execute(&db.pool).await.unwrap();
        } else {
            sqlx::query("UPDATE shop.chain_cursor SET sale_history_revision=sale_history_revision+1 WHERE indexer='nft'")
                .execute(&db.pool).await.unwrap();
        }
        *chain.gate_at.lock() = None;
        gate.add_permits(1);
        let error = task.await.unwrap().unwrap_err().to_string();
        if change == "proof" {
            assert!(error.contains("proof moved"), "{error}");
            assert_eq!(
                sqlx::query_as::<_, (i64, String)>(
                    "SELECT through_block,through_hash FROM shop.sale_input_change
                WHERE network='ethereum' AND indexer='nft'"
                )
                .fetch_one(&db.pool)
                .await
                .unwrap(),
                (block as i64, chain.hash_of(block))
            );
            sale_fold::pass(&db.pool, &rpc, net).await.unwrap();
            assert_eq!(
                sqlx::query_scalar::<_, i64>("SELECT count(*) FROM shop.sale_input_change")
                    .fetch_one(&db.pool)
                    .await
                    .unwrap(),
                0
            );
            continue;
        }
        assert!(
            error.contains(if rewind {
                "withdrawn"
            } else {
                "history changed"
            }),
            "{error}"
        );
        assert!(
            sale_fold::snapshot(&db.pool, &[net], Utc::now())
                .await
                .unwrap()
                .is_none()
        );
        if !rewind {
            sale_fold::pass(&db.pool, &rpc, net).await.unwrap();
            assert_ne!(
                sale_fold::snapshot(&db.pool, &[net], Utc::now())
                    .await
                    .unwrap()
                    .unwrap()
                    .generations,
                token
            );
        }
    }
    db.drop().await;
}

#[tokio::test]
async fn sales_accounting_replays_fees_in_log_order_and_removes_empty_reorg_groups() {
    use crate::market::{sale_fold, sale_terms};
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let net = ChainNet::Ethereum;
    let venue = nft_index::deployments::Deployments::mainnet(net).markets[0].0;
    let block = nft_index::deployments::Deployments::mainnet(net).start + 15;
    let chain = FakeChain::new(block + 17, Vec::new(), 1_000, 100);
    chain.chain_id.store(1, Ordering::SeqCst);
    let url = serve(chain.clone()).await;
    let state = state_over(db.pool.clone(), &url, index_settings(100, 10), false);
    let rpc = Rpc::at(&state.http, &url);
    let token = listings::mana_token(net.chain_id()).unwrap();
    let sale_price: U256 = U256::from(1u8) << 190;
    let tx_hash = format!("0x{:064x}", 73);
    let asset = "0x1234000000000000000000000000000000000000";
    sqlx::query("INSERT INTO shop.nft_contract(network,contract_address,walked_from_block) VALUES($1,$2,$3)")
        .bind(net.db_name()).bind(asset).bind(block as i64).execute(&db.pool).await.unwrap();
    let market_event = |seller: &str, token_id: u64, log| {
        log_at(
            venue,
            vec![
                nft_index::TOPIC_ORDER_SUCCESSFUL.into(),
                topic_word(U256::from(token_id)),
                topic_addr(seller),
                topic_addr(BOB),
            ],
            (
                FixedBytes::<32>::repeat_byte(5),
                Address::from_str(asset).unwrap(),
                sale_price,
            )
                .abi_encode_params(),
            block,
            log,
        )
    };
    let fee_change = |rate: u64, index: u64| {
        log_at(
            venue,
            vec![format!(
                "{:#x}",
                keccak256("ChangedOwnerCutPerMillion(uint256)")
            )],
            U256::from(rate).abi_encode(),
            block,
            index,
        )
    };
    let transfer = |to: &str, amount: U256, index: u64| {
        log_at(
            token,
            vec![
                nft_index::TOPIC_TRANSFER.into(),
                topic_addr(BOB),
                topic_addr(to),
            ],
            amount.abi_encode(),
            block,
            index,
        )
    };
    for (fork, seller, id, time) in [(false, ALICE, 1, 86400_i64), (true, CARL, 2, 172800)] {
        if fork {
            chain.fork(block, 0xba, vec![]);
        }
        if fork {
            // An earlier execution survives even when two cursor revisions arrive before the fold.
            sqlx::query("INSERT INTO shop.sale_execution(network,block_number,log_index,tx_hash,venue,kind,block_time,receipt_read)
                VALUES('ethereum',$1,0,$2,$3,'order',0,true)")
                .bind(block as i64-1).bind(format!("0x{:064x}",5)).bind(venue).execute(&db.pool).await.unwrap();
            sqlx::query("UPDATE shop.chain_cursor SET sale_dirty_from=$1,sale_history_revision=sale_history_revision+1")
                .bind(block as i64+2).execute(&db.pool).await.unwrap();
        }
        let hash = chain.hash_of(block);
        let mut dbtx = db.pool.begin().await.unwrap();
        if fork {
            sqlx::query("DELETE FROM shop.nft_event")
                .execute(&mut *dbtx)
                .await
                .unwrap();
            sqlx::query("DELETE FROM shop.sale_fee_change")
                .execute(&mut *dbtx)
                .await
                .unwrap();
        }
        for name in ["nft", "sales", "trade_events"] {
            sqlx::query("INSERT INTO shop.chain_cursor(indexer,network,chain_id,start_block,last_block,last_block_hash,
                full_history,folded_block,folded_at,sale_input_version,sale_verified_through,sale_covered_rewinds)
             VALUES ($1,'ethereum',1,1,$2,$3,true,$2,timezone('UTC',now()),1,$2,0)
             ON CONFLICT(indexer,network) DO UPDATE SET last_block_hash=excluded.last_block_hash,
                sale_dirty_from=least(chain_cursor.sale_dirty_from,excluded.last_block),sale_history_revision=chain_cursor.sale_history_revision+1")
                .bind(name).bind(block as i64).bind(&hash).execute(&mut *dbtx).await.unwrap();
        }
        sqlx::query("INSERT INTO shop.nft(network,contract_address,token_id,item_id,minted_block,minted_at,transferred_block,transferred_log,transferred_at)
          VALUES('ethereum',$1,$2::bigint,$2::bigint,1,1,1,0,1)")
            .bind(asset).bind(id as i64).execute(&mut *dbtx).await.unwrap();
        let fee1 = sale_price / U256::from(100u8);
        let fee2 = sale_price / U256::from(50u8);
        let mut logs = vec![
            fee_change(10_000, 0),
            transfer(DAVE, fee1, 1),
            transfer(seller, sale_price - fee1, 2),
            market_event(seller, id, 3),
        ];
        if !fork {
            logs.extend([
                fee_change(20_000, 4),
                transfer(DAVE, fee2, 5),
                transfer(seller, sale_price - fee2, 6),
                market_event(seller, id, 7),
            ]);
        }
        let mut receipt = Vec::new();
        for log in &mut logs {
            log.transaction_hash = Some(tx_hash.clone());
            let mut raw = log_json(log);
            raw["blockHash"] = json!(hash);
            receipt.push(raw);
            if log.topics[0] == nft_index::TOPIC_ORDER_SUCCESSFUL {
                let e = nft_index::decode_log(log, time).unwrap().unwrap();
                nft_index::insert_events(&mut dbtx, net, &[e])
                    .await
                    .unwrap();
            }
        }
        sale_terms::write(&mut dbtx, net, &logs).await.unwrap();
        dbtx.commit().await.unwrap();
        chain.receipts.lock().insert(
            tx_hash.clone(),
            json!({"status":"0x1","blockNumber":format!("0x{block:x}"),
            "blockHash":hash,"transactionHash":tx_hash,"logs":receipt}),
        );
        sale_fold::pass(&db.pool, &rpc, net).await.unwrap();
        if fork {
            assert!(
                sqlx::query_scalar::<_, bool>(
                    "SELECT receipt_read FROM shop.sale_execution WHERE block_number=$1"
                )
                .bind(block as i64 - 1)
                .fetch_one(&db.pool)
                .await
                .unwrap()
            );
            let firsts: Vec<(String, i64)> =
                sqlx::query_as("SELECT seller,first_day FROM shop.sale_first_purchase")
                    .fetch_all(&db.pool)
                    .await
                    .unwrap();
            assert_eq!(firsts, [(seller.to_string(), time)]);
        }
        let n = if fork { 1 } else { 2 };
        let fees = if fork { fee1 } else { fee1 + fee2 };
        let expected_volume = (sale_price * U256::from(n as u64)).to_string();
        let days:Vec<(i64,i64,String,String,i64)>=sqlx::query_as("SELECT day,sales,volume::text,venue_fees::text,unknown_splits FROM shop.sale_analytics_day")
            .fetch_all(&db.pool).await.unwrap();
        assert_eq!(
            days,
            [(time, n, expected_volume.clone(), fees.to_string(), 0)]
        );
        let items: Vec<(i64, String, String)> =
            sqlx::query_as("SELECT day,item_id::text,volume::text FROM shop.sale_item_day")
                .fetch_all(&db.pool)
                .await
                .unwrap();
        assert_eq!(items, [(time, id.to_string(), expected_volume.clone())]);
        let totals: Vec<(String, i64, String)> = sqlx::query_as(
            "SELECT address,sales,gross_sold::text FROM shop.sale_account_total WHERE sales>0",
        )
        .fetch_all(&db.pool)
        .await
        .unwrap();
        assert_eq!(totals, [(seller.into(), n, expected_volume)]);
        let per_fill: Vec<String> = sqlx::query_scalar(
            "SELECT amount::text FROM shop.sale_payout WHERE role='venue_fee' ORDER BY log_index",
        )
        .fetch_all(&db.pool)
        .await
        .unwrap();
        assert_eq!(
            per_fill,
            if fork {
                vec![fee1.to_string()]
            } else {
                vec![fee1.to_string(), fee2.to_string()]
            }
        );
    }
    // The canonical receipt can be complete while payment attribution is not.
    // Two identical transfer sequences for one venue event have no unique split.
    let ambiguous_hash = format!("0x{:064x}", 77);
    let mut order = market_event(CARL, 2, 15);
    order.transaction_hash = Some(ambiguous_hash.clone());
    let fee = sale_price / U256::from(100u8);
    let mut c = db.pool.acquire().await.unwrap();
    nft_index::insert_events(
        &mut c,
        net,
        &[nft_index::decode_log(&order, 172800).unwrap().unwrap()],
    )
    .await
    .unwrap();
    drop(c);
    let receipt: Vec<_> = [
        transfer(DAVE, fee, 10),
        transfer(CARL, sale_price - fee, 11),
        transfer(DAVE, fee, 12),
        transfer(CARL, sale_price - fee, 13),
        order,
    ]
    .iter()
    .map(|log| {
        let mut v = log_json(log);
        v["blockHash"] = json!(chain.hash_of(block));
        v["transactionHash"] = json!(ambiguous_hash);
        v
    })
    .collect();
    chain.receipts.lock().insert(
        ambiguous_hash.clone(),
        json!({"status":"0x1","blockNumber":format!("0x{block:x}"),
        "blockHash":chain.hash_of(block),"transactionHash":ambiguous_hash,"logs":receipt}),
    );
    sqlx::query("UPDATE shop.chain_cursor SET sale_dirty_from=$1, sale_history_revision=sale_history_revision+1 WHERE indexer='nft'")
        .bind(block as i64).execute(&db.pool).await.unwrap();
    sale_fold::pass(&db.pool, &rpc, net).await.unwrap();
    let observed:(bool,bool,i64)=sqlx::query_as("SELECT receipt_read,settled,(SELECT count(*) FROM shop.sale_payout WHERE log_index=15)
        FROM shop.sale_execution JOIN shop.sale_payment USING(network,block_number,log_index) WHERE tx_hash=$1")
        .bind(ambiguous_hash).fetch_one(&db.pool).await.unwrap();
    assert_eq!(observed, (true, false, 0));
    db.drop().await;
}

#[tokio::test]
async fn sales_history_repair_resumes_at_the_next_window_and_discovers_store_issues_from_bought() {
    use crate::market::sale_history;
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let s = sales_index::POLYGON.start_block();
    let b = s + 10_020;
    seed_collection(
        &db.pool,
        "matic",
        CARL,
        s,
        "factory-collection",
        "Factory collection",
    )
    .await;
    // A catalogue entry created after the purchase cannot attest to its issuer.
    seed_collection(
        &db.pool,
        "matic",
        DAVE,
        b + 1,
        "future-collection",
        "Future collection",
    )
    .await;
    let tip = b + 15;
    let hash = format!("0x{:064x}", 317);
    let mut one = sales_index::tests::issue_log(
        CARL,
        ALICE,
        v2_token(4, 1),
        4,
        sales_index::STORE_MATIC,
        b,
        0,
    );
    let mut two = sales_index::tests::issue_log(
        CARL,
        ALICE,
        v2_token(4, 2),
        4,
        sales_index::STORE_MATIC,
        b,
        2,
    );
    one.transaction_hash = Some(hash.clone());
    two.transaction_hash = Some(hash.clone());
    let buy1 = sales_index::tests::bought_log(&[(CARL, 4, 25, ALICE)], &hash, b, 1);

    let mut malformed = two.clone();
    malformed.log_index = "0x4".into();
    malformed.data = "0x12".into();
    let orphan = sales_index::tests::bought_log(&[(CARL, 5, 17, BOB)], &hash, b, 5);
    // An ordinary catalogue exclusion in both a mixed and a standalone purchase.
    let mixed =
        sales_index::tests::bought_log(&[(CARL, 4, 63, ALICE), (DAVE, 8, 13, ALICE)], &hash, b, 3);
    let outside = sales_index::tests::bought_log(&[(DAVE, 9, 14, BOB)], &hash, b, 7);
    let changed = log_at(
        CARL,
        vec![
            format!(
                "{:#x}",
                alloy_primitives::keccak256("CreatorshipTransferred(address,address)")
            ),
            topic_addr(BOB),
            topic_addr(DAVE),
        ],
        vec![],
        b,
        6,
    );
    let chain = FakeChain::new(
        tip + 64,
        vec![one, buy1, two, mixed, malformed, orphan, changed, outside],
        100_000,
        100,
    );
    chain.strip_timestamps.store(true, Ordering::SeqCst);
    chain
        .creators_at_hash
        .lock()
        .insert((CARL.into(), chain.hash_of(b)), DAVE.into());
    let url = serve(chain.clone()).await;
    let mut settings = index_settings(100, 100_000);
    settings.sales_enabled = true;
    let st = state_over(db.pool.clone(), &url, settings.clone(), false);
    let anchor = chain.hash_of(tip);
    sqlx::query("INSERT INTO shop.chain_cursor(indexer,network,chain_id,start_block,last_block,last_block_hash,folded_block,folded_at,full_history)
        VALUES ('sales','matic',137,$1,$2,$3,$2,timezone('UTC',now()),true)")
        .bind(s as i64).bind(tip as i64).bind(&anchor).execute(&db.pool).await.unwrap();
    let source = chain_walk::RpcSource::new(Rpc::at(&st.http, &url));
    assert_eq!(
        sale_history::pending(&db.pool, &sales_index::POLYGON)
            .await
            .unwrap(),
        Some(s as i64)
    );
    // Multiple address chunks share one archive budget, even if a later
    // chunk would ordinarily issue another request.
    let before_reads = chain.get_logs.load(Ordering::SeqCst);
    let groups = [chain_walk::LogGroup {
        addresses: vec![CARL.into(), DAVE.into()],
        topics: json!([[sales_index::TOPIC_ISSUE]]),
    }];
    let budget_error = chain_walk::LogSource::archive_window(&source, s, s, &groups, &mut 1, 1)
        .await
        .unwrap_err();
    assert!(matches!(
        budget_error,
        crate::chain_index::rpc::RpcError::Budget { requests: 1, .. }
    ));
    assert_eq!(chain.get_logs.load(Ordering::SeqCst) - before_reads, 1);
    let owner = chain_walk::test_owner(&db.pool, &sales_index::POLYGON, &settings).await;
    let charged = sale_history::repair(
        &db.pool,
        &source,
        &sales_index::POLYGON,
        &owner,
        Some((tip, &anchor)),
        2,
        &mut 100,
    )
    .await
    .unwrap();
    assert_eq!(charged, chain_walk::Spent::default());
    for (expected, calls) in [(Some((s + 10_000) as i64), 0), (None, 5)] {
        let owner = chain_walk::test_owner(&db.pool, &sales_index::POLYGON, &settings).await;
        sale_history::repair(
            &db.pool,
            &source,
            &sales_index::POLYGON,
            &owner,
            Some((tip, &anchor)),
            150,
            &mut 100,
        )
        .await
        .unwrap();
        assert_eq!(
            sale_history::pending(&db.pool, &sales_index::POLYGON)
                .await
                .unwrap(),
            expected
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM shop.store_sale_line")
                .fetch_one(&db.pool)
                .await
                .unwrap(),
            calls
        );
    }
    let pairs: Vec<(i32, i32, String)> = sqlx::query_as(
        "SELECT bought_log,issue_log,price::text FROM shop.store_sale_line WHERE issue_log IS NOT NULL ORDER BY bought_log",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap();
    assert_eq!(pairs, [(1, 0, "25".into()), (3, 2, "63".into())]);
    assert!(sqlx::query_scalar::<_,bool>("SELECT issue_checked AND issue_log IS NULL FROM shop.store_sale_line WHERE bought_log=5")
        .fetch_one(&db.pool).await.unwrap());
    // A newly owed line at this height invalidates the old semantic revision,
    // even though the cursor never moved.
    sqlx::query("UPDATE shop.store_sale_line SET issue_log=NULL WHERE bought_log=3 AND ordinal=0")
        .execute(&db.pool)
        .await
        .unwrap();
    let before: i64 = sqlx::query_scalar("SELECT sale_history_revision FROM shop.chain_cursor")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(
        sale_history::pending(&db.pool, &sales_index::POLYGON)
            .await
            .unwrap(),
        Some(b as i64)
    );
    sqlx::query("INSERT INTO shop.sale_publication(network,block_number,block_hash,input_version,input_epochs,input_revisions,late_collections)
        SELECT 'matic',$1,$2,4,ARRAY[gen_random_uuid(),sale_input_epoch,gen_random_uuid()],
        ARRAY[0::bigint,sale_history_revision,0],0 FROM shop.chain_cursor WHERE indexer='sales'")
        .bind(tip as i64).bind(&anchor).execute(&db.pool).await.unwrap();
    let owner = chain_walk::test_owner(&db.pool, &sales_index::POLYGON, &settings).await;
    sale_history::repair(
        &db.pool,
        &source,
        &sales_index::POLYGON,
        &owner,
        Some((tip, &anchor)),
        100,
        &mut 100,
    )
    .await
    .unwrap();
    let after: (i64, i64) =
        sqlx::query_as("SELECT sale_history_revision,last_block FROM shop.chain_cursor")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(after, (before + 1, tip as i64));
    let proof:(i64,i64,i64,String)=sqlx::query_as("SELECT base_revision,end_revision,through_block,through_hash FROM shop.sale_input_change WHERE indexer='sales'")
        .fetch_one(&db.pool).await.unwrap();
    assert_eq!(
        proof,
        (before, before + 1, b as i64 - 1, chain.hash_of(b - 1))
    );
    // Prove the neighbouring independent walks on the same branch.
    for name in ["nft", "trade_events"] {
        sqlx::query("INSERT INTO shop.chain_cursor(indexer,network,chain_id,start_block,last_block,last_block_hash,
            full_history,folded_block,folded_at,sale_input_version,sale_verified_through,sale_covered_rewinds)
            VALUES($1,'matic',137,1,$2,$3,true,$2,timezone('UTC',now()),1,$2,0)")
            .bind(name).bind(tip as i64).bind(&anchor).execute(&db.pool).await.unwrap();
    }
    *chain.head.lock() = tip + 5;
    let rpc = Rpc::at(&st.http, &url);
    crate::market::sale_fold::pass(&db.pool, &rpc, ChainNet::Matic)
        .await
        .unwrap();
    assert!(
        crate::market::sale_fold::snapshot(&db.pool, &[ChainNet::Matic], chrono::Utc::now())
            .await
            .unwrap()
            .is_none(),
        "a complete factory walk must distinguish a late collection from an unrelated issuer"
    );
    sqlx::query("INSERT INTO shop.chain_cursor(indexer,network,chain_id,start_block,last_block,last_block_hash,folded_block,folded_at,full_history)
        VALUES('collections','matic',137,1,$1,$2,$1,timezone('UTC',now()),true)")
        .bind(tip as i64).bind(&anchor).execute(&db.pool).await.unwrap();
    crate::market::sale_fold::pass(&db.pool, &rpc, ChainNet::Matic)
        .await
        .unwrap();
    assert!(
        crate::market::sale_fold::snapshot(&db.pool, &[ChainNet::Matic], chrono::Utc::now())
            .await
            .unwrap()
            .is_some()
    );
    let generation: uuid::Uuid = sqlx::query_scalar("SELECT generation FROM shop.sale_publication")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    let proof: i64 = sqlx::query_scalar(
        "SELECT sale_verified_through FROM shop.chain_cursor WHERE indexer='collections'",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(proof, b as i64);
    let net = ChainNet::Matic;
    for (old, target, ready) in [(tip, b + 1, true), (b + 1, b - 1, false)] {
        let mut tx = db.pool.begin().await.unwrap();
        chain_walk::rewind(
            &mut tx,
            "collections",
            net,
            (old as i64, Some(&chain.hash_of(old))),
            target as i64,
            Some((&chain.hash_of(target), time_of(target))),
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        // A tip rewind withdraws the factory cursor. Only a rewind reaching
        // the excluded purchase withdraws the sales proof.
        assert_eq!(
            crate::market::sale_fold::snapshot(&db.pool, &[net], chrono::Utc::now())
                .await
                .unwrap()
                .is_some(),
            ready
        );
        crate::market::sale_fold::pass(&db.pool, &rpc, net)
            .await
            .unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, uuid::Uuid>("SELECT generation FROM shop.sale_publication")
                .fetch_one(&db.pool)
                .await
                .unwrap(),
            generation
        );
    }
    sqlx::query(
        "UPDATE shop.chain_cursor SET last_block=$1,last_block_hash=$2,
         folded_block=$1,folded_at=timezone('UTC',now()) WHERE indexer='collections'",
    )
    .bind(tip as i64)
    .bind(&anchor)
    .execute(&db.pool)
    .await
    .unwrap();
    crate::market::sale_fold::pass(&db.pool, &rpc, net)
        .await
        .unwrap();
    assert!(
        crate::market::sale_fold::snapshot(&db.pool, &[net], chrono::Utc::now())
            .await
            .unwrap()
            .is_some()
    );
    assert_eq!(
        sqlx::query_scalar::<_, uuid::Uuid>("SELECT generation FROM shop.sale_publication")
            .fetch_one(&db.pool)
            .await
            .unwrap(),
        generation,
        "revalidation preserves settled history"
    );
    let canonical: (i64, i64, String) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM shop.sale_execution),
        (SELECT count(*) FROM shop.sale_asset),sum(gross)::text FROM shop.sale_payment",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(canonical, (3, 2, "105".into()));
    let excluded: (bool, bool, bool, bool, String) = sqlx::query_as(
        "SELECT EXISTS(SELECT FROM shop.sale_execution WHERE log_index=7),
            EXISTS(SELECT FROM shop.sale_item_day WHERE contract_address=$1),
            EXISTS(SELECT FROM shop.sale_first_purchase WHERE contract_address=$1),
            EXISTS(SELECT FROM shop.sale_account_day WHERE address=$1),
            (SELECT sum(volume)::text FROM shop.sale_analytics_day)",
    )
    .bind(DAVE)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(
        excluded,
        (false, false, false, false, "88".into()),
        "only the two issued NFTs contribute volume; the unmatched 17 remains payment evidence"
    );

    let sellers: Vec<String> =
        sqlx::query_scalar("SELECT seller FROM shop.sale_asset ORDER BY log_index")
            .fetch_all(&db.pool)
            .await
            .unwrap();
    assert_eq!(
        sellers,
        [BOB, BOB],
        "both mints preceded the same-block change to DAVE"
    );
    assert_eq!(
        sale_history::pending(&db.pool, &sales_index::POLYGON)
            .await
            .unwrap(),
        None
    );
    // Historical discovery behind that attested prefix reopens the line.
    sqlx::query(
        "UPDATE shop.collections SET created_at=$2 WHERE network='matic' AND contract_address=$1",
    )
    .bind(DAVE)
    .bind(time_of(b))
    .execute(&db.pool)
    .await
    .unwrap();
    assert_eq!(
        sale_history::pending(&db.pool, &sales_index::POLYGON)
            .await
            .unwrap(),
        Some(b as i64)
    );
    assert!(
        crate::market::sale_fold::snapshot(&db.pool, &[net], chrono::Utc::now())
            .await
            .unwrap()
            .is_none()
    );
    db.drop().await;
}

#[tokio::test]
async fn sales_accounting_keeps_unallocated_evidence_out_of_public_totals() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let net = ChainNet::Ethereum;
    let b = nft_index::deployments::Deployments::mainnet(net).start + 20;
    let chain = FakeChain::new(b + 12, vec![], 1000, 100);
    chain.chain_id.store(1, Ordering::SeqCst);
    let url = serve(chain.clone()).await;
    let st = state_over(db.pool.clone(), &url, index_settings(100, 10), false);
    let rpc = Rpc::at(&st.http, &url);
    for name in ["nft", "sales", "trade_events"] {
        sqlx::query("INSERT INTO shop.chain_cursor(indexer,network,chain_id,start_block,last_block,last_block_hash,
          full_history,folded_block,folded_at,sale_input_version,sale_verified_through,sale_covered_rewinds)
          VALUES($1,'ethereum',1,1,$2,$3,true,$2,timezone('UTC',now()),1,$2,0)")
          .bind(name).bind(b as i64).bind(chain.hash_of(b)).execute(&db.pool).await.unwrap();
    }
    let venue = trade_events::marketplaces(net)[0].0;
    let mana = listings::mana_token(net.chain_id()).unwrap();
    sqlx::query("INSERT INTO shop.nft_contract(network,contract_address,walked_from_block) VALUES($1,$2,$3)")
        .bind(net.db_name()).bind(DAVE).bind(b as i64).execute(&db.pool).await.unwrap();
    let asset = |ty: &str, contract: &str, value: &str, beneficiary: &str| json!({"assetType":ty,"contractAddress":contract,"value":value,"beneficiary":beneficiary,"extra":"0x"});
    let mut log = trade_events::tests::traded_log(b, 8, venue, BOB, ALICE, "0x01", 1, false);
    let hash = format!("0x{:064x}", 431);
    log.transaction_hash = Some(hash.clone());
    let mut event = trade_events::decode_log(&log, 86400).unwrap().unwrap();
    event.signer = Some(ALICE.into());
    event.caller = BOB.into();
    event.assets = Some(
        json!({"sent":[asset("3",DAVE,"12",CARL),asset("3",DAVE,"13",BOB)],
        "received":[asset("1",mana,"115",DAVE),asset("1",mana,"3",BOB),asset("2",mana,"8",ALICE),asset("1",CARL,"99",ALICE),asset("2",DAVE,"10",ALICE)],"uses":"1"}),
    );
    let mut c = db.pool.acquire().await.unwrap();
    // Source rows remain available to the primary indexes even when their
    // NFT contract is outside the economic catalogue.
    let mut outside = event.clone();
    outside.log_index = 9;
    outside.tx_hash = format!("0x{:064x}", 432);
    outside.assets = Some(json!({"sent":[asset("4", CARL, "1", BOB)],
        "received":[asset("1",mana,"500",ALICE)],"uses":"1"}));
    let mut mixed = outside.clone();
    mixed.log_index = 12;
    mixed.tx_hash = format!("0x{:064x}", 433);
    mixed.assets = Some(
        json!({"sent":[asset("3",DAVE,"2",BOB),asset("3",CARL,"4",BOB)],
        "received":[asset("1",mana,"255",ALICE)],"uses":"1"}),
    );
    let mut bundled = mixed.clone();
    bundled.log_index = 13;
    bundled.tx_hash = format!("0x{:064x}", 434);
    bundled.assets.as_mut().unwrap()["sent"][1]["contractAddress"] = json!(DAVE);
    sqlx::query("INSERT INTO shop.nft_event(network,block_number,log_index,block_time,kind,emitter,contract_address,token_id,from_address,to_address,amount,tx_hash)
        VALUES('ethereum',$1,10,86400,'order_successful',$2,$3,1,$3,$4,500,$5)")
        .bind(b as i64).bind(nft_index::deployments::Deployments::mainnet(net).markets[0].0).bind(CARL).bind(BOB).bind(&outside.tx_hash)
        .execute(&mut *c).await.unwrap();
    sqlx::query("INSERT INTO shop.sale_event(network,block_number,log_index,block_time,kind,emitter,contract_address,token_id,bid_id,buyer,seller,price,tx_hash)
        VALUES('ethereum',$1,11,86400,'bid_accepted',$2,$3,1,$5,$4,$3,500,$5)")
        .bind(b as i64).bind(crate::market::ethereum_sales::ERC721_BID).bind(CARL).bind(BOB).bind(&outside.tx_hash)
        .execute(&mut *c).await.unwrap();
    let mut trades = vec![event.clone(), outside, mixed, bundled];
    for (index, payments) in [
        (14, vec![asset("1", CARL, "70", ALICE)]),
        (
            15,
            vec![asset("1", listings::mana_token(137).unwrap(), "80", ALICE)],
        ),
        (
            16,
            vec![asset("1", mana, "10", ALICE), asset("1", CARL, "90", ALICE)],
        ),
    ] {
        let mut trade = event.clone();
        trade.log_index = index;
        trade.tx_hash = format!("0x{:064x}", 440 + index);
        trade.assets = Some(json!({"sent":[asset("3",DAVE,"25",BOB)],"received":payments}));
        trades.push(trade);
    }
    trade_events::insert_events(&mut c, net, &trades)
        .await
        .unwrap();
    drop(c);
    crate::market::sale_fold::pass(&db.pool, &rpc, net)
        .await
        .unwrap();
    let executions: Vec<i32> =
        sqlx::query_scalar("SELECT log_index FROM shop.sale_execution ORDER BY log_index")
            .fetch_all(&db.pool)
            .await
            .unwrap();
    assert_eq!(
        executions,
        [8, 13, 14, 15, 16],
        "catalogue trades retain their execution even when no price qualifies"
    );
    let counts: (i64,i64,i64,i64,i64,i64) = sqlx::query_as("SELECT
         (SELECT count(*) FROM shop.trade_event), (SELECT count(*) FROM shop.sale_asset WHERE price>0),
         (SELECT count(*) FROM shop.sale_payment),(SELECT count(*) FROM shop.sale_analytics_day WHERE sales>0 OR volume>0),
         (SELECT count(*) FROM shop.sale_account_day),(SELECT count(*) FROM shop.sale_item_day)")
        .fetch_one(&db.pool).await.unwrap();
    assert_eq!(counts, (7, 0, 10, 0, 0, 0));
    let excluded = || {
        sqlx::query_as::<_, (String, i64)>(
            "SELECT currency,unallocated_executions FROM shop.sale_analytics_day
         WHERE network='ethereum' AND unallocated_executions>0 ORDER BY currency",
        )
        .fetch_all(&db.pool)
    };
    let diagnostics = excluded().await.unwrap();
    let mut expected = vec![
        (mana.to_owned(), 3),
        (CARL.to_owned(), 3),
        (listings::mana_token(137).unwrap().to_owned(), 1),
        ("usd".into(), 1),
    ];
    expected.sort();
    assert_eq!(diagnostics, expected);
    // An older writer can leave these counters absent or zero, first without
    // coverage and later by advancing the block or correcting the generation.
    let publication = || {
        sqlx::query_as::<_, (i32,i64,uuid::Uuid)>(
        "SELECT input_version,block_number,generation FROM shop.sale_publication WHERE network='ethereum'",
    ).fetch_one(&db.pool)
    };
    let public = publication().await.unwrap();
    assert_eq!((public.0, public.1), (5, b as i64));
    for stale_proof in [
        "DELETE FROM shop.sale_exclusion_coverage WHERE network='ethereum'",
        "UPDATE shop.sale_exclusion_coverage SET block_number=block_number-1 WHERE network='ethereum'",
        "UPDATE shop.sale_exclusion_coverage SET generation=gen_random_uuid() WHERE network='ethereum'",
    ] {
        sqlx::query(sqlx::AssertSqlSafe(stale_proof))
            .execute(&db.pool)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE shop.sale_analytics_day SET unallocated_executions=0 WHERE network='ethereum'",
        )
        .execute(&db.pool)
        .await
        .unwrap();
        crate::market::sale_fold::pass(&db.pool, &rpc, net)
            .await
            .unwrap();
        assert_eq!(excluded().await.unwrap(), expected);
        assert_eq!(publication().await.unwrap(), public);
        let covered: (i64, uuid::Uuid) = sqlx::query_as(
            "SELECT block_number,generation FROM shop.sale_exclusion_coverage WHERE network='ethereum'",
        ).fetch_one(&db.pool).await.unwrap();
        assert_eq!(covered, (public.1, public.2));
    }
    crate::market::sale_fold::pass(&db.pool, &rpc, net)
        .await
        .unwrap();
    assert_eq!(excluded().await.unwrap(), expected);
    sqlx::query(
        "INSERT INTO shop.mirror_state(mirror,network,source_url,last_complete_pass_at)
        VALUES('items','ethereum','test',timezone('UTC',now())),('collections','ethereum','test',timezone('UTC',now()))",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    let mut settings = index_settings(100, 10);
    settings.sales_enabled = true;
    let app = crate::market::market_router(state_over(db.pool.clone(), &url, settings, false));
    let (code, page) = get_json(&app, "/v1/sales?network=ETHEREUM").await;
    assert_eq!(code, StatusCode::OK, "{page}");
    assert_eq!(page["total"], 0);
    let (code, proceeds) = get_json(
        &app,
        &format!("/v1/proceeds/summary?seller={ALICE}&network=ETHEREUM"),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{proceeds}");
    assert_eq!(proceeds["data"]["sales"], 0);
    assert_eq!(proceeds["data"]["netWei"], "0");

    // A single catalogue NFT has an exact price when several payments in
    // the same currency cross from the opposite side.
    let mut bid = trade_events::decode_log(&log, 86401).unwrap().unwrap();
    bid.block_number = (b + 1) as i64;
    bid.log_index = 2;
    bid.tx_hash = format!("0x{:064x}", 435);
    bid.signer = Some(BOB.into());
    bid.caller = ALICE.into();
    bid.assets = Some(
        json!({"sent":[asset("1",mana,"10",DAVE),asset("1",mana,"15",CARL)],
        "received":[asset("3",DAVE,"99",BOB)],"uses":"1"}),
    );
    let mut c = db.pool.acquire().await.unwrap();
    trade_events::insert_events(&mut c, net, &[bid])
        .await
        .unwrap();
    drop(c);
    *chain.head.lock() = b + 13;
    sqlx::query("UPDATE shop.chain_cursor SET last_block=$1,last_block_hash=$2,folded_block=$1,sale_verified_through=$1")
        .bind((b+1) as i64).bind(chain.hash_of(b+1)).execute(&db.pool).await.unwrap();
    crate::market::sale_fold::pass(&db.pool, &rpc, net)
        .await
        .unwrap();
    let (code, page) = get_json(
        &app,
        &format!("/v1/sales?network=ETHEREUM&type=bid&seller={DAVE}"),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{page}");
    assert_eq!(page["total"], 1);
    assert_eq!(page["data"][0]["price"], "25");
    assert_eq!(page["data"][0]["buyer"], BOB);
    let endpoint = format!("/v1/proceeds?seller={DAVE}&network=ETHEREUM");
    assert_eq!(
        get_json(&app, &endpoint).await.0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    sqlx::query("WITH paid AS (UPDATE shop.sale_payment SET settled=true WHERE network='ethereum' AND block_number=$1
        RETURNING network,block_number,log_index,ordinal,gross)
        INSERT INTO shop.sale_payout(network,block_number,log_index,payment_ordinal,ordinal,role,recipient,amount)
        SELECT network,block_number,log_index,ordinal,0,'seller',CASE WHEN ordinal=0 THEN $2 ELSE $3 END,gross FROM paid")
        .bind((b+1) as i64).bind(DAVE).bind(CARL).execute(&db.pool).await.unwrap();
    let (code, proceeds) = get_json(&app, &endpoint).await;
    assert_eq!(code, StatusCode::OK, "{proceeds}");
    assert_eq!(proceeds["total"], 1);
    assert_eq!(proceeds["data"][0]["netWei"], "25");
    // A v4 publication recorded the raw caller as the first seller. The
    // upgrade refolds this day even though the input cursors did not advance.
    sqlx::query("UPDATE shop.sale_first_purchase SET seller=$1 WHERE seller=$2")
        .bind(ALICE)
        .bind(DAVE)
        .execute(&db.pool)
        .await
        .unwrap();
    let old = sqlx::query_scalar::<_, uuid::Uuid>(
        "UPDATE shop.sale_publication SET input_version=4
        WHERE network='ethereum' RETURNING generation",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    crate::market::sale_fold::pass(&db.pool, &rpc, net)
        .await
        .unwrap();
    let firsts: Vec<String> = sqlx::query_scalar("SELECT seller FROM shop.sale_first_purchase")
        .fetch_all(&db.pool)
        .await
        .unwrap();
    assert_eq!(firsts, [DAVE]);
    let (version, generation): (i32, uuid::Uuid) = sqlx::query_as(
        "SELECT input_version,generation FROM shop.sale_publication WHERE network='ethereum'",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(version, crate::market::sale_fold::PUBLICATION_VERSION);
    assert_ne!(generation, old);
    db.drop().await;
}

#[tokio::test]
async fn pegged_trade_prices_follow_receipt_proof_and_repair_latest_sales() {
    use crate::market::sale_fold;
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let net = ChainNet::Ethereum;
    let tip = nft_index::deployments::Deployments::mainnet(net).start + 30;
    let chain = FakeChain::new(tip + net.confirmations(), vec![], 1000, 100);
    chain.chain_id.store(1, Ordering::SeqCst);
    let url = serve(chain.clone()).await;
    let mut settings = index_settings(100, 20);
    settings.sales_enabled = true;
    let state = state_over(db.pool.clone(), &url, settings, false);
    let app = crate::market::market_router(state.clone());
    let rpc = Rpc::at(&state.http, &url);
    let venue = trade_events::marketplaces(net)[0].0;
    let mana = listings::mana_token(1).unwrap();
    let other_token = listings::mana_token(137).unwrap();
    sqlx::query("INSERT INTO shop.chain_cursor(indexer,network,chain_id,start_block,last_block,last_block_hash,
          full_history,folded_block,folded_at,sale_input_version,sale_verified_through,sale_covered_rewinds)
          SELECT ix,'ethereum',1,1,$1,$2,true,$1,timezone('UTC',now()),$3,$1,0
          FROM unnest(ARRAY['nft','sales','trade_events']) ix")
        .bind(tip as i64).bind(chain.hash_of(tip)).bind(crate::market::sale_history::VERSION)
        .execute(&db.pool).await.unwrap();
    sqlx::query(
        "INSERT INTO shop.nft_contract(network,contract_address,walked_from_block) VALUES('ethereum',$1,$2)",
    )
    .bind(CARL)
    .bind(tip as i64 - 1)
    .execute(&db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO shop.sale_fee_change(network,venue,field,block_number,log_index,value)
        VALUES('ethereum',$1,'collector',1,0,$2),('ethereum',$1,'fee_ppm',1,1,'50000')",
    )
    .bind(venue)
    .bind(DAVE)
    .execute(&db.pool)
    .await
    .unwrap();

    let build_trade = |block: u64,
                       index: u64,
                       token: u64,
                       kind: &str,
                       currency: &str,
                       amount: u64| {
        let event_log =
            trade_events::tests::traded_log(block, index, venue, BOB, ALICE, "0x01", 1, false);
        let mut event = trade_events::decode_log(&event_log, 86401 + (block as i64 - tip as i64))
            .unwrap()
            .unwrap();
        event.assets = Some(json!({
            "sent":[{"assetType":"3","contractAddress":CARL,"value":token.to_string(),"beneficiary":BOB}],
            "received":[{"assetType":kind,"contractAddress":currency,"value":amount.to_string(),"beneficiary":ALICE}]
        }));
        (event_log, event)
    };
    let earlier = build_trade(tip - 1, 10, 1, "1", mana, 100);
    let wrong_amount = build_trade(tip, 10, 1, "2", mana, 500);
    let wrong_emitter = build_trade(tip, 20, 2, "2", mana, 500);
    let observed = build_trade(tip, 30, 3, "2", mana, 500);
    let delayed = build_trade(tip, 40, 4, "2", mana, 500);
    // This leg still carries the signed USD amount and an unconverted token.
    let quoted = build_trade(tip, 50, 5, "2", ZERO, 10);
    let unsupported = build_trade(tip, 60, 6, "1", other_token, 150);
    let free = build_trade(tip, 70, 7, "1", mana, 0);
    let make_receipt = |log: &crate::chain_index::rpc::RpcLog,
                        block: u64,
                        index: u64,
                        token: &str,
                        seller_amount: u64,
                        fee: u64| {
        let transfer = |to: &str, amount: u64, at| {
            log_at(
                token,
                vec![
                    nft_index::TOPIC_TRANSFER.into(),
                    topic_addr(BOB),
                    topic_addr(to),
                ],
                U256::from(amount).abi_encode(),
                block,
                at,
            )
        };
        let tx_hash = log.transaction_hash.as_deref().unwrap();
        let hash = chain.hash_of(block);
        let logs: Vec<_> = [
            transfer(ALICE, seller_amount, index - 2),
            transfer(DAVE, fee, index - 1),
            log.clone(),
        ]
        .iter()
        .map(|l| {
            let mut raw = log_json(l);
            raw["blockHash"] = json!(hash);
            raw["transactionHash"] = json!(tx_hash);
            raw
        })
        .collect();
        json!({"status":"0x1","blockNumber":format!("0x{block:x}"),"blockHash":hash,
               "transactionHash":tx_hash,"logs":logs})
    };
    for (trade, index, token, amount, fee) in [
        (&wrong_amount, 10, mana, 474, 25),
        (&wrong_emitter, 20, other_token, 475, 25),
        (&observed, 30, mana, 475, 25),
        (&quoted, 50, mana, 475, 25),
        (&unsupported, 60, other_token, 143, 7),
        (&free, 70, mana, 0, 0),
    ] {
        chain.receipts.lock().insert(
            trade.1.tx_hash.clone(),
            make_receipt(&trade.0, tip, index, token, amount, fee),
        );
    }
    let mut conn = db.pool.acquire().await.unwrap();
    trade_events::insert_events(
        &mut conn,
        net,
        &[
            earlier.1,
            wrong_amount.1,
            wrong_emitter.1,
            observed.1,
            delayed.1.clone(),
            quoted.1,
            unsupported.1,
            free.1,
        ],
    )
    .await
    .unwrap();
    drop(conn);
    sale_fold::pass(&db.pool, &rpc, net).await.unwrap();
    let prices = || {
        sqlx::query_as::<_, (i64, Option<String>, Option<String>, bool)>(
            "SELECT a.token_id::bigint,a.price::text,a.currency,e.receipt_read
             FROM shop.sale_asset a JOIN shop.sale_execution e USING(network,block_number,log_index)
             WHERE a.block_number=$1 ORDER BY a.token_id",
        )
        .bind(tip as i64)
        .fetch_all(&db.pool)
    };
    let fresh_prices = prices().await.unwrap();
    assert_eq!(
        fresh_prices,
        [
            (1, None, None, true),
            (2, None, None, true),
            (3, Some("500".into()), Some(mana.into()), true),
            (4, None, None, false),
            (5, None, None, true),
            (6, None, None, true),
            (7, None, None, true),
        ]
    );
    let last = || {
        sqlx::query_as::<_, (i64, i64)>(
            "SELECT token_id::bigint,block_number FROM shop.nft_last_sale ORDER BY token_id",
        )
        .fetch_all(&db.pool)
    };
    let expected = [(1, tip as i64 - 1), (3, tip as i64)];
    assert_eq!(last().await.unwrap(), expected);
    let generation = || {
        sqlx::query_scalar::<_, uuid::Uuid>("SELECT generation FROM shop.sale_publication")
            .fetch_one(&db.pool)
    };

    // Simulate the pre-upgrade price assignments. The latest-sale table was
    // already MANA-only. Tokens 1 and 2 nevertheless had unproved MANA prices.
    sqlx::query(
        "UPDATE shop.sale_asset SET price=CASE token_id WHEN 6 THEN 150 WHEN 7 THEN 0 ELSE 500 END,
        currency=CASE WHEN token_id=6 THEN $3 ELSE $2 END
        WHERE block_number=$1 AND token_id IN (1,2,6,7)",
    )
    .bind(tip as i64)
    .bind(mana)
    .bind(other_token)
    .execute(&db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO shop.nft_last_sale(network,contract_address,token_id,sold_at,block_number)
        SELECT 'ethereum',$1,t,86401,$2 FROM unnest(ARRAY[1,2]) t
        ON CONFLICT(network,contract_address,token_id)
        DO UPDATE SET sold_at=excluded.sold_at,block_number=excluded.block_number",
    )
    .bind(CARL)
    .bind(tip as i64)
    .execute(&db.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE shop.sale_publication SET input_version=3")
        .execute(&db.pool)
        .await
        .unwrap();
    // An incomplete trade record cannot prove direct MANA. The settled
    // control retains its price when the payment side is absent.
    sqlx::query(
        "UPDATE shop.trade_event SET assets=assets-(CASE WHEN log_index=20 THEN 'sent' ELSE 'received' END)
         WHERE block_number=$1 AND log_index IN (10,20,30)",
    )
    .bind(tip as i64)
    .execute(&db.pool)
    .await
    .unwrap();
    let before = generation().await.unwrap();
    sale_fold::rollups(&mut db.pool.acquire().await.unwrap(), net, &[86400])
        .await
        .unwrap();
    let route = "/v1/sales?network=ETHEREUM";
    assert_eq!(
        get_json(&app, route).await.0,
        StatusCode::SERVICE_UNAVAILABLE
    );

    sale_fold::pass(&db.pool, &rpc, net).await.unwrap();
    let after = generation().await.unwrap();
    assert_ne!(after, before);
    assert_eq!(prices().await.unwrap(), fresh_prices);
    let free_payment: (String, String) = sqlx::query_as(
        "SELECT gross::text,currency FROM shop.sale_payment WHERE block_number=$1 AND log_index=70",
    )
    .bind(tip as i64)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(free_payment, ("0".into(), mana.into()));
    assert_eq!(last().await.unwrap(), expected);
    let currencies: Vec<String> = sqlx::query_scalar(
        "SELECT currency FROM shop.sale_analytics_day WHERE sales>0 OR volume>0 UNION SELECT currency FROM shop.sale_item_day
         UNION SELECT currency FROM shop.sale_account_day UNION SELECT currency FROM shop.sale_account_total
         UNION SELECT currency FROM shop.sale_first_purchase",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap();
    assert_eq!(currencies, [mana]);

    let excluded = || {
        sqlx::query_scalar::<_, i64>("SELECT sum(unallocated_executions)::bigint FROM shop.sale_analytics_day WHERE network='ethereum'").fetch_one(&db.pool)
    };
    let before_receipt = excluded().await.unwrap();
    let (status, published) = get_json(&app, route).await;
    assert_eq!(status, StatusCode::OK, "{published}");
    assert_eq!(published["total"], 2);
    chain.receipts.lock().insert(
        delayed.1.tx_hash.clone(),
        make_receipt(&delayed.0, tip, 40, mana, 475, 25),
    );
    sqlx::query("UPDATE shop.sale_execution SET receipt_attempted_at=NULL WHERE tx_hash=$1")
        .bind(&delayed.1.tx_hash)
        .execute(&db.pool)
        .await
        .unwrap();
    sale_fold::pass(&db.pool, &rpc, net).await.unwrap();
    assert_ne!(generation().await.unwrap(), after);
    assert_eq!(
        last().await.unwrap(),
        [expected[0], expected[1], (4, tip as i64)]
    );
    let (status, published) = get_json(&app, route).await;
    assert_eq!(status, StatusCode::OK, "{published}");
    assert_eq!(published["total"], 3);
    assert_eq!(excluded().await.unwrap(), before_receipt - 1);
    let totals: (i64, String, String) = sqlx::query_as(
        "SELECT sales,volume::text,venue_fees::text FROM shop.sale_analytics_day WHERE currency=$1",
    )
    .bind(mana)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(totals, (3, "1100".into(), "50".into()));
    db.drop().await;
}

#[tokio::test]
async fn sales_delayed_receipt_corrects_checkout_buyer_and_first_purchase_day() {
    use crate::market::sale_fold;
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    const CHECKOUT: &str = "0xed038688ecf1193f8d9717eb3930f0bf0d745cb4";
    let net = ChainNet::Matic;
    let b = nft_index::deployments::Deployments::mainnet(net).start + 12;
    let chain = FakeChain::new(b + 5, vec![], 1000, 100);
    let url = serve(chain.clone()).await;
    let st = state_over(db.pool.clone(), &url, index_settings(100, 10), false);
    let rpc = Rpc::at(&st.http, &url);
    for name in ["nft", "sales", "trade_events"] {
        sqlx::query("INSERT INTO shop.chain_cursor(indexer,network,chain_id,start_block,last_block,last_block_hash,
            full_history,folded_block,folded_at,sale_input_version,sale_verified_through,sale_covered_rewinds)
            VALUES($1,'matic',137,1,$2,$3,true,$2,timezone('UTC',now()),1,$2,0)")
            .bind(name).bind(b as i64+1).bind(chain.hash_of(b+1)).execute(&db.pool).await.unwrap();
    }
    let venue = trade_events::marketplaces(net)[0].0;
    let mana = listings::mana_token(net.chain_id()).unwrap();
    sqlx::query(
        "INSERT INTO shop.sale_fee_change(network,venue,field,block_number,log_index,value)
        VALUES('matic',$1,'collector',1,0,$2),('matic',$1,'fee_ppm',1,1,'50000')",
    )
    .bind(venue)
    .bind(DAVE)
    .execute(&db.pool)
    .await
    .unwrap();
    let split = format!(
        "0x{}",
        hex::encode((true, U256::ZERO, Vec::<Address>::new()).abi_encode_params())
    );
    sqlx::query("INSERT INTO shop.nft_contract(network,contract_address,walked_from_block) VALUES($1,$2,$3)")
        .bind(net.db_name()).bind(DAVE).bind((b-2) as i64).execute(&db.pool).await.unwrap();
    let tx_hash = |block: u64| format!("0x{block:064x}");
    let traded = |block| {
        let mut log =
            trade_events::tests::traded_log(block, 9, venue, BOB, ALICE, "0x01", 1, false);
        log.transaction_hash = Some(tx_hash(block));
        log
    };
    for (block, day) in [(b, 86400), (b + 1, 172800)] {
        let mut e = trade_events::decode_log(&traded(block), day)
            .unwrap()
            .unwrap();
        e.signer = Some(ALICE.into());
        e.caller = BOB.into();
        e.assets = Some(
            json!({"sent":[{"assetType":"4","contractAddress":DAVE,"value":"3","beneficiary":CHECKOUT,"extra":"0x"}],
            "received":[{"assetType":"1","contractAddress":mana,"value":"500","beneficiary":ALICE,"extra":split}]}),
        );
        let mut c = db.pool.acquire().await.unwrap();
        trade_events::insert_events(&mut c, net, &[e])
            .await
            .unwrap();
    }
    sqlx::query("INSERT INTO shop.nft_event(network,block_number,log_index,block_time,kind,emitter,contract_address,token_id,from_address,to_address)
        VALUES('matic',$1,2,86400,'transfer',$2,$2,123,$3,$5),
              ('matic',$1,10,86400,'transfer',$2,$2,123,$3,$4),
              ('matic',$1,12,86400,'transfer',$2,$2,123,$4,$5)")
        .bind(b as i64).bind(DAVE).bind(CHECKOUT).bind(CARL).bind(BOB).execute(&db.pool).await.unwrap();
    let barter = b - 1;
    let mut gift = trade_events::decode_log(&traded(barter), 86400)
        .unwrap()
        .unwrap();
    gift.signer = Some(ALICE.into());
    gift.caller = BOB.into();
    gift.assets = Some(
        json!({"sent":[{"assetType":"4","contractAddress":DAVE,"value":"3","beneficiary":CARL,"extra":"0x"}],
        "received":[{"assetType":"3","contractAddress":DAVE,"value":"24","beneficiary":ALICE,"extra":"0x"}]}),
    );
    let mut c = db.pool.acquire().await.unwrap();
    let swap_block = barter - 1;
    let mut swap = trade_events::decode_log(&traded(swap_block), 86400)
        .unwrap()
        .unwrap();
    swap.signer = Some(ALICE.into());
    swap.caller = BOB.into();
    swap.assets = Some(json!({
        "sent":[{"assetType":"3","contractAddress":DAVE,"value":"11","beneficiary":BOB,"extra":"0x"}],
        "received":[{"assetType":"3","contractAddress":DAVE,"value":"24","beneficiary":ALICE,"extra":"0x"}]
    }));
    let swap_assets = swap.assets.clone();
    trade_events::insert_events(&mut c, net, &[gift, swap])
        .await
        .unwrap();
    drop(c);
    let barter_logs: Vec<_> = [
        sales_index::tests::issue_log(DAVE, CARL, U256::from(122), 3, venue, barter, 3),
        traded(barter),
    ]
    .iter()
    .map(|l| {
        let mut v = log_json(l);
        v["blockHash"] = json!(chain.hash_of(barter));
        v["transactionHash"] = json!(tx_hash(barter));
        v
    })
    .collect();
    chain.receipts.lock().insert(tx_hash(barter),json!({"status":"0x1","blockNumber":format!("0x{barter:x}"),"blockHash":chain.hash_of(barter),"transactionHash":tx_hash(barter),"logs":barter_logs}));
    let firsts = || {
        sqlx::query_as::<_, (String, i64)>(
            "SELECT buyer,first_day FROM shop.sale_first_purchase ORDER BY first_day",
        )
        .fetch_all(&db.pool)
    };
    sale_fold::pass(&db.pool, &rpc, net).await.unwrap();
    assert_eq!(firsts().await.unwrap(), [(CHECKOUT.into(), 86400)]);
    let generation = || {
        sqlx::query_scalar::<_, uuid::Uuid>(
            "SELECT generation FROM shop.sale_publication WHERE network='matic'",
        )
        .fetch_one(&db.pool)
    };
    let initial = generation().await.unwrap();
    let barter_fact: (bool, String, i64) = sqlx::query_as(
        "SELECT e.receipt_read,a.token_id::text,
        (SELECT count(*) FROM shop.sale_payment WHERE block_number=$1)
        FROM shop.sale_execution e JOIN shop.sale_asset a USING(network,block_number,log_index)
        WHERE e.block_number=$1 AND a.kind='mint'",
    )
    .bind(barter as i64)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(barter_fact, (true, "122".into(), 0));
    // The swap has no receipt in the RPC fixture. Its event already supplied
    // both token IDs, so the first fold completes it without a receipt request.
    let swap: (bool, bool, Vec<String>) = sqlx::query_as(
        "SELECT e.receipt_read,e.receipt_attempted_at IS NULL,
                ARRAY(SELECT a.token_id::text FROM shop.sale_asset a
                      WHERE (a.network,a.block_number,a.log_index)=(e.network,e.block_number,e.log_index)
                      ORDER BY a.ordinal)
         FROM shop.sale_execution e WHERE e.network='matic' AND e.block_number=$1",
    )
    .bind(swap_block as i64)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(swap, (true, true, vec!["11".into(), "24".into()]));
    // Older folds can leave the same swap queued.
    sqlx::query("UPDATE shop.sale_execution SET receipt_read=false WHERE network='matic' AND block_number=$1")
        .bind(swap_block as i64).execute(&db.pool).await.unwrap();
    let publish_receipt = |block: u64, token_id: u64| {
        let issue =
            sales_index::tests::issue_log(DAVE, CHECKOUT, U256::from(token_id), 3, venue, block, 3);
        let mut malformed = issue.clone();
        malformed.address = BOB.into();
        malformed.data = "0x01".into();
        malformed.log_index = "0x1".into();
        let transfer = |to: &str, amount: u64, index| {
            log_at(
                mana,
                vec![
                    nft_index::TOPIC_TRANSFER.into(),
                    topic_addr(BOB),
                    topic_addr(to),
                ],
                U256::from(amount).abi_encode(),
                block,
                index,
            )
        };
        let receipt = [
            malformed,
            issue,
            transfer(DAVE, 25, 5),
            transfer(ALICE, 475, 6),
            traded(block),
        ]
        .iter()
        .map(|l| {
            let mut v = log_json(l);
            v["blockHash"] = json!(chain.hash_of(block));
            v["transactionHash"] = json!(tx_hash(block));
            v
        })
        .collect::<Vec<_>>();
        chain.receipts.lock().insert(
            tx_hash(block),
            json!({"status":"0x1","transactionHash":tx_hash(block),
        "blockNumber":format!("0x{block:x}"),"blockHash":chain.hash_of(block),"logs":receipt}),
        );
    };
    publish_receipt(b, 123);
    sqlx::query("UPDATE shop.sale_execution SET receipt_attempted_at=timezone('UTC',now())-interval '6 minutes' WHERE block_number=$1")
        .bind(b as i64).execute(&db.pool).await.unwrap();
    let last_sales = || {
        sqlx::query_as::<_, (String, i64, i64)>(
            "SELECT token_id::text,sold_at,block_number FROM shop.nft_last_sale
             WHERE network='matic' AND contract_address=$1 ORDER BY token_id",
        )
        .bind(DAVE)
        .fetch_all(&db.pool)
    };
    let covered: Option<i64> = sqlx::query_scalar(
        "SELECT last_sale_through FROM shop.sale_publication WHERE network='matic'",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert!(covered >= Some(b as i64), "the latest sales cover block b");
    assert_eq!(
        last_sales().await.unwrap(),
        [],
        "the mint's token is unknown"
    );
    sale_fold::pass(&db.pool, &rpc, net).await.unwrap();
    // The retried receipt set the mint's token below the covered block: the
    // same pass took its sale into the latest sales.
    assert_eq!(
        last_sales().await.unwrap(),
        [("123".into(), 86400, b as i64)]
    );
    assert_eq!(
        firsts().await.unwrap(),
        [(CARL.into(), 86400), (CHECKOUT.into(), 172800)]
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT receipt_read AND receipt_attempted_at IS NULL FROM shop.sale_execution
             WHERE network='matic' AND block_number=$1",
        )
        .bind(swap_block as i64)
        .fetch_one(&db.pool)
        .await
        .unwrap()
    );
    let paid:(bool,String,String,String)=sqlx::query_as("SELECT p.settled,p.gross::text,a.token_id::text,a.beneficiary FROM shop.sale_asset a
        JOIN shop.sale_payment p USING(network,block_number,log_index,ordinal) WHERE block_number=$1")
        .bind(b as i64).fetch_one(&db.pool).await.unwrap();
    assert_eq!(paid, (true, "500".into(), "123".into(), CHECKOUT.into()));
    assert_ne!(generation().await.unwrap(), initial);
    publish_receipt(b + 1, 124);
    sqlx::query("UPDATE shop.sale_execution SET receipt_attempted_at=NULL WHERE network='matic' AND block_number=$1")
        .bind((b+1) as i64).execute(&db.pool).await.unwrap();
    sale_fold::pass(&db.pool, &rpc, net).await.unwrap();
    assert_eq!(
        firsts().await.unwrap(),
        [(CARL.into(), 86400), (CHECKOUT.into(), 172800)]
    );
    let settled = generation().await.unwrap();

    // The provider's remaining purchase is delivered to the same buyer on
    // the second day. Refolding it removes the provider's final relationship
    // and preserves the buyer's earlier first day.
    sqlx::query(
        "INSERT INTO shop.nft_event(network,block_number,log_index,block_time,kind,emitter,
         contract_address,token_id,from_address,to_address)
         VALUES('matic',$1,10,172800,'transfer',$2,$2,124,$3,$4)",
    )
    .bind((b + 1) as i64)
    .bind(DAVE)
    .bind(CHECKOUT)
    .bind(CARL)
    .execute(&db.pool)
    .await
    .unwrap();
    // A new swap refolds the same UTC day without revising any old receipt.
    let mut next = trade_events::decode_log(&traded(b + 2), 172800)
        .unwrap()
        .unwrap();
    next.caller = BOB.into();
    next.signer = Some(ALICE.into());
    next.assets = swap_assets;
    let mut c = db.pool.acquire().await.unwrap();
    trade_events::insert_events(&mut c, net, &[next])
        .await
        .unwrap();
    sqlx::query("UPDATE shop.chain_cursor SET last_block=$1,folded_block=$1,sale_verified_through=$1,last_block_hash=$2 WHERE network='matic'")
        .bind((b + 2) as i64).bind(chain.hash_of(b + 2)).execute(&mut *c).await.unwrap();
    drop(c);
    sale_fold::pass(&db.pool, &rpc, net).await.unwrap();
    assert_eq!(firsts().await.unwrap(), [(CARL.into(), 86400)]);

    assert_ne!(generation().await.unwrap(), settled, "corrected buyer");
    db.drop().await;
}

#[tokio::test]
async fn incomplete_sales_evidence_keeps_the_primary_walk_live_and_the_proof_at_the_gap() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let net = ChainNet::Matic;
    let b = sales_index::BID_V2_MATIC_START_BLOCK + 150;
    let mut bought =
        sales_index::tests::bought_log(&[(CARL, 4, 25, ALICE)], &format!("0x{:064x}", 317), b, 1);
    bought.data.clear();
    let mut incomplete_bid =
        sales_index::tests::bid_accepted_log(CARL, U256::from(4), BOB, ALICE, 1, 400, b, 2);
    incomplete_bid.data.clear();
    let good_bid =
        sales_index::tests::bid_accepted_log(CARL, U256::from(5), BOB, ALICE, 2, 800, b, 3);
    let order = log_at(
        nft_index::deployments::Deployments::mainnet(net).markets[0].0,
        vec![
            nft_index::TOPIC_ORDER_SUCCESSFUL.into(),
            topic_word(U256::from(7)),
            topic_addr(ALICE),
            topic_addr(BOB),
        ],
        (
            FixedBytes::<32>::repeat_byte(5),
            Address::from_str(CARL).unwrap(),
            U256::from(400),
        )
            .abi_encode_params(),
        b,
        4,
    );
    let mut partial_order = order.clone();
    partial_order.topics[2] = "0x".into();
    let chain = FakeChain::new(
        b + 64,
        vec![bought, incomplete_bid, good_bid, partial_order],
        1000,
        100,
    );
    let url = serve(chain.clone()).await;
    let disabled = state_over(db.pool.clone(), &url, index_settings(100, 100), false);
    let mut settings = index_settings(100, 100);
    settings.sales_enabled = true;
    let enabled = state_over(db.pool.clone(), &url, settings, false);
    let nft = NftIndex::new(net);
    for ix in [&sales_index::POLYGON as &dyn ChainIndex, &nft] {
        sqlx::query("INSERT INTO shop.chain_cursor(indexer,network,chain_id,start_block,last_block,last_block_hash,full_history,folded_block,folded_at,sale_input_version,sale_verified_through,sale_covered_rewinds)
            VALUES($1,'matic',137,$2,$3,$4,true,$3,timezone('UTC',now()),1,$3,0)")
            .bind(ix.indexer()).bind(ix.start_block() as i64).bind(b as i64-1).bind(chain.hash_of(b-1)).execute(&db.pool).await.unwrap();
    }
    // A Polygon sale with its fee evidence missing must still allow a valid
    // bid in the same window to reach the existing notice and badge readers.
    assert!(
        try_pass(&disabled, &url, &sales_index::POLYGON)
            .await
            .unwrap()
            .published
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM shop.sale_event WHERE kind='bid_accepted'"
        )
        .fetch_one(&db.pool)
        .await
        .unwrap(),
        1
    );
    // Start with an unverified old window, then advance live again. A failing
    // sales replay cannot keep either projection at its previous checkpoint.
    *chain.head.lock() += 1;
    for ix in [&sales_index::POLYGON as &dyn ChainIndex, &nft] {
        let out = try_pass(&enabled, &url, ix).await.unwrap();
        assert_eq!(out.indexed_to, b as i64 + 1);
        let row:(i64,Option<i64>, Option<i64>)=sqlx::query_as("SELECT last_block,folded_block,sale_verified_through FROM shop.chain_cursor WHERE network='matic' AND indexer=$1")
            .bind(ix.indexer()).fetch_one(&db.pool).await.unwrap();
        assert_eq!(
            row,
            (b as i64 + 1, Some(b as i64 + 1), Some(b as i64 - 1)),
            "{}",
            ix.indexer()
        );
    }
    // Once the endpoint supplies a complete window, the repair can certify
    // the gap at the same tip.
    assert_eq!(
        sqlx::query_scalar::<_, Option<String>>(
            "SELECT from_address FROM shop.nft_event WHERE kind='order_successful'"
        )
        .fetch_one(&db.pool)
        .await
        .unwrap(),
        None
    );
    chain.logs.lock().retain(|log| log["logIndex"] == "0x3");
    chain.logs.lock().push(log_json(&order));
    for ix in [&sales_index::POLYGON as &dyn ChainIndex, &nft] {
        try_pass(&enabled, &url, ix).await.unwrap();
        assert_eq!(sqlx::query_scalar::<_,Option<i64>>("SELECT sale_verified_through FROM shop.chain_cursor WHERE network='matic' AND indexer=$1")
            .bind(ix.indexer()).fetch_one(&db.pool).await.unwrap(),Some(b as i64+1));
    }
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT from_address FROM shop.nft_event WHERE kind='order_successful'"
        )
        .fetch_one(&db.pool)
        .await
        .unwrap(),
        ALICE
    );
    db.drop().await;
}

#[tokio::test]
async fn capped_sales_advance_preserves_the_published_prefix_deadline() {
    use crate::market::{ethereum_sales, sale_fold};
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let net = ChainNet::Ethereum;
    let first = nft_index::deployments::Deployments::mainnet(net).start + 10;
    let chain = FakeChain::new(first + 12, vec![], 1000, 100);
    chain.chain_id.store(1, Ordering::SeqCst);
    let url = serve(chain.clone()).await;
    let st = state_over(db.pool.clone(), &url, index_settings(100, 100), false);
    let rpc = Rpc::at(&st.http, &url);
    sqlx::query("INSERT INTO shop.chain_cursor(indexer,network,chain_id,start_block,last_block,last_block_hash,
        full_history,folded_block,folded_at,sale_input_version,sale_verified_through,sale_covered_rewinds)
        SELECT ix,'ethereum',1,1,$1,$2,true,$1,timezone('UTC',now()),$3,$1,0
        FROM unnest(ARRAY['nft','sales','trade_events']) ix")
        .bind(first as i64).bind(chain.hash_of(first)).bind(crate::market::sale_history::VERSION).execute(&db.pool).await.unwrap();
    sale_fold::pass(&db.pool, &rpc, net).await.unwrap();
    let deadline = sale_fold::snapshot(&db.pool, &[net], chrono::Utc::now())
        .await
        .unwrap()
        .unwrap()
        .expires_at;
    let tip = first + 300;
    *chain.head.lock() = tip + 12;
    sqlx::query(
        "UPDATE shop.chain_cursor SET last_block=$1,last_block_hash=$2,folded_block=$1,
        sale_verified_through=$1,folded_at=timezone('UTC',now())",
    )
    .bind(tip as i64)
    .bind(chain.hash_of(tip))
    .execute(&db.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO shop.name_purchase(venue,block_number,log_index,block_time,caller,beneficiary,price,name,tx_hash)
        SELECT $1,$2::bigint+i,1,172800,$3,$3,1,'name-'||i,'0x'||lpad(to_hex(i),64,'0') FROM generate_series(1,97) i")
        .bind(ethereum_sales::BURNING_NAME_CONTROLLER).bind(first as i64).bind(ALICE).execute(&db.pool).await.unwrap();
    let old_stamp: chrono::NaiveDateTime =
        sqlx::query_scalar("SELECT published_at FROM shop.sale_publication")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    sale_fold::pass(&db.pool, &rpc, net).await.unwrap();
    let (height, stamp): (i64, chrono::NaiveDateTime) =
        sqlx::query_as("SELECT block_number,published_at FROM shop.sale_publication")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!((height, stamp), ((first + 96) as i64, old_stamp));
    assert!(
        sale_fold::snapshot(&db.pool, &[net], chrono::Utc::now())
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        sale_fold::snapshot(&db.pool, &[net], deadline + chrono::Duration::minutes(1))
            .await
            .unwrap()
            .is_none()
    );
    sale_fold::pass(&db.pool, &rpc, net).await.unwrap();
    assert!(
        sale_fold::snapshot(&db.pool, &[net], chrono::Utc::now())
            .await
            .unwrap()
            .unwrap()
            .expires_at
            > deadline
    );
    db.drop().await;
}

#[tokio::test]
async fn a_pending_sales_replay_leaves_budget_for_ethereum_estate_repair() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let tip = 6_236_559;
    let net = ChainNet::Ethereum;
    let chain = FakeChain::new(tip + net.confirmations(), vec![], 2_000_000, 100);
    chain.chain_id.store(1, Ordering::SeqCst);
    let url = serve(chain.clone()).await;
    let old = state_over(db.pool.clone(), &url, index_settings(100, 2_000_000), false);
    let nft = NftIndex::new(net);
    assert!(publish_nft(&old, &url, &nft).await.published);
    sqlx::query("DELETE FROM shop.worker_progress WHERE worker='nft_estate_creations'")
        .execute(&db.pool)
        .await
        .unwrap();
    let mut settings = index_settings(20, 2);
    settings.sales_enabled = true;
    let current = state_over(db.pool.clone(), &url, settings, false);
    assert!(pass(&current, &url, &NftIndex::new(net)).await.published);
    let progress: (i64, i64) = sqlx::query_as(
        "SELECT c.sale_verified_through,p.position FROM shop.chain_cursor c
        JOIN shop.worker_progress p ON p.worker='nft_estate_creations' AND p.scope=1
        WHERE c.indexer='nft' AND c.network='ethereum'",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert!(
        progress.0 >= nft_index::deployments::Deployments::mainnet(net).start as i64
            && progress.0 < (tip as i64)
    );
    assert!(
        progress.1 >= 6_236_547 && progress.1 < tip as i64,
        "{progress:?}"
    );
    db.drop().await;
}

#[tokio::test]
async fn archive_repair_carries_a_narrowed_range_across_passes() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let first = sales_index::POLYGON.start_block();
    let tip = first + 500;
    let chain = FakeChain::new(tip + 64, vec![], 1, 100);
    chain.omit_range_hint.store(true, Ordering::SeqCst);
    let url = serve(chain.clone()).await;
    let settings = index_settings(100, 100_000);
    let st = state_over(db.pool.clone(), &url, settings.clone(), false);
    let hash = chain.hash_of(tip);
    sqlx::query("INSERT INTO shop.chain_cursor(indexer,network,chain_id,start_block,last_block,last_block_hash,full_history)
        VALUES('sales','matic',137,$1,$2,$3,true)")
        .bind(first as i64).bind(tip as i64).bind(&hash).execute(&db.pool).await.unwrap();
    let source = chain_walk::RpcSource::new(Rpc::at(&st.http, &url));
    let mut previous = tip as i64;
    for _ in 0..8 {
        let owner = chain_walk::test_owner(&db.pool, &sales_index::POLYGON, &settings).await;
        let spent = crate::market::sale_history::repair(
            &db.pool,
            &source,
            &sales_index::POLYGON,
            &owner,
            Some((tip, &hash)),
            7,
            &mut 100,
        )
        .await
        .unwrap();
        assert!(spent.charge <= 7);
        let (hint, through): (Option<i64>, Option<i64>) =
            sqlx::query_as("SELECT sale_repair_upper,sale_verified_through FROM shop.chain_cursor")
                .fetch_one(&db.pool)
                .await
                .unwrap();
        if through.is_some() {
            assert!(previous < tip as i64);
            assert_eq!((hint, through), (None, Some(first as i64)));
            db.drop().await;
            return;
        }
        let hint = hint.expect("next pass retains a smaller archive interval");
        assert!(hint < previous);
        previous = hint;
    }
    panic!("a one-block window must make progress on this budget");
}

#[tokio::test]
async fn trade_verdict_survives_an_incomplete_sales_window_and_its_repair() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let net = ChainNet::Matic;
    let ix = TradeEventsIndex::mainnet(net);
    let (venue, start, _) = trade_events::marketplaces(net)[0];
    let block = start + 100;
    let (id, signature) = seed_trade(
        &db.pool,
        "public_item_order",
        ALICE,
        venue,
        1,
        0,
        (4, CARL, "1"),
        (1, listings::mana_token(137).unwrap(), "100"),
    )
    .await;
    let log = traded(block, 1, venue, BOB, ALICE, &signature);
    let chain = FakeChain::new(block + 64, vec![log], 1000, 100);
    let tx_hash = format!("0x{:064x}", 79);
    chain.logs.lock()[0]["transactionHash"] = Value::Null;
    let url = serve(chain.clone()).await;
    let mut settings = index_settings(100, 1000);
    settings.sales_enabled = true;
    let st = state_over(db.pool.clone(), &url, settings, false);
    sqlx::query("INSERT INTO shop.chain_cursor(indexer,network,chain_id,start_block,last_block,last_block_hash,
        full_history,folded_block,folded_at,sale_input_version,sale_verified_through,sale_covered_rewinds)
        VALUES('trade_events','matic',137,$1,$2,$3,true,$2,timezone('UTC',now()),1,$2,0)")
        .bind(ix.start_block() as i64).bind(block as i64-1).bind(chain.hash_of(block-1)).execute(&db.pool).await.unwrap();
    for repaired in [false, true] {
        if repaired {
            chain.logs.lock()[0]["transactionHash"] = json!(tx_hash);
        }
        try_pass(&st, &url, &ix).await.unwrap();
        let (status,executions,hash,through):(String,i64,String,i64)=sqlx::query_as(
            "SELECT t.status,t.executions::bigint,e.tx_hash,c.sale_verified_through FROM shop.trade_chain_state t
             CROSS JOIN shop.trade_event e CROSS JOIN shop.chain_cursor c WHERE t.trade_id::text=$1 AND c.indexer='trade_events'")
            .bind(&id).fetch_one(&db.pool).await.unwrap();
        assert_eq!((status.as_str(), executions), ("sold", 1));
        assert_eq!(hash, if repaired { tx_hash.as_str() } else { "" });
        assert_eq!(through >= block as i64, repaired);
    }
    db.drop().await;
}

#[tokio::test]
async fn a_store_purchase_and_order_in_one_receipt_settle_after_a_failed_batch() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let net = ChainNet::Matic;
    let (order_venue, deployed) = nft_index::deployments::Deployments::mainnet(net).markets[0];
    let block = deployed.max(sales_index::POLYGON.start_block()) + 100;
    let chain = FakeChain::new(block + 5, vec![], 1000, 100);
    let url = serve(chain.clone()).await;
    let st = state_over(db.pool.clone(), &url, index_settings(100, 100), false);
    let rpc = Rpc::at(&st.http, &url);
    let hash = format!("0x{:064x}", 82);
    let mana = listings::mana_token(137).unwrap();
    let store = sales_index::STORE_MATIC;
    seed_collection(
        &db.pool,
        "matic",
        CARL,
        block - 10,
        "store-collection",
        "Store collection",
    )
    .await;
    for ix in ["nft", "sales", "trade_events"] {
        sqlx::query("INSERT INTO shop.chain_cursor(indexer,network,chain_id,start_block,last_block,last_block_hash,
            full_history,folded_block,folded_at,sale_input_version,sale_verified_through,sale_covered_rewinds)
            VALUES($1,'matic',137,1,$2,$3,true,$2,timezone('UTC',now()),1,$2,0)")
            .bind(ix).bind(block as i64).bind(chain.hash_of(block)).execute(&db.pool).await.unwrap();
    }
    sqlx::query("INSERT INTO shop.sale_event(network,block_number,log_index,block_time,kind,emitter,contract_address,token_id,item_id,buyer,tx_hash)
         VALUES('matic',$1,1,$2,'mint',$3,$3,1,0,$4,$5)").bind(block as i64).bind(time_of(block)).bind(CARL).bind(BOB).bind(&hash).execute(&db.pool).await.unwrap();
    sqlx::query("INSERT INTO shop.store_sale_line(block_number,bought_log,ordinal,block_time,tx_hash,contract_address,item_id,beneficiary,price,issue_log)
         VALUES($1,2,0,$2,$3,$4,0,$5,250,1)").bind(block as i64).bind(time_of(block)).bind(&hash).bind(CARL).bind(BOB).execute(&db.pool).await.unwrap();
    sqlx::query("INSERT INTO shop.nft_event(network,block_number,log_index,block_time,kind,emitter,contract_address,token_id,from_address,to_address,amount,tx_hash)
        VALUES('matic',$1,4,$2,'order_successful',$3,$4,9,$5,$6,75,$7)").bind(block as i64).bind(time_of(block)).bind(order_venue).bind(CARL).bind(DAVE).bind(BOB).bind(&hash).execute(&db.pool).await.unwrap();
    sqlx::query(
        "INSERT INTO shop.sale_fee_change(network,venue,field,block_number,log_index,value)
        VALUES('matic',$1,'fee_ppm',1,0,'0')",
    )
    .bind(store)
    .execute(&db.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO shop.nft_contract(network,contract_address,walked_from_block) VALUES($1,$2,$3)")
        .bind(net.db_name()).bind(CARL).bind(block as i64).execute(&db.pool).await.unwrap();
    let movement = |to, amount: u64, index| {
        log_at(
            mana,
            vec![
                nft_index::TOPIC_TRANSFER.into(),
                topic_addr(BOB),
                topic_addr(to),
            ],
            U256::from(amount).abi_encode(),
            block,
            index,
        )
    };
    let logs = [
        movement(ALICE, 250, 0),
        sales_index::tests::issue_log(CARL, BOB, U256::from(1), 0, store, block, 1),
        sales_index::tests::bought_log(&[(CARL, 0, 250, BOB)], &hash, block, 2),
        movement(DAVE, 75, 3),
        log_at(
            order_venue,
            vec![
                nft_index::TOPIC_ORDER_SUCCESSFUL.into(),
                topic_word(U256::from(9)),
                topic_addr(DAVE),
                topic_addr(BOB),
            ],
            (
                FixedBytes::<32>::repeat_byte(1),
                Address::from_str(CARL).unwrap(),
                U256::from(75),
            )
                .abi_encode_params(),
            block,
            4,
        ),
    ]
    .iter()
    .map(|l| {
        let mut v = log_json(l);
        v["transactionHash"] = json!(hash);
        v["blockHash"] = json!(chain.hash_of(block));
        v
    })
    .collect::<Vec<_>>();
    chain.fail_receipt_batch.store(true, Ordering::SeqCst);
    let publication = || {
        sqlx::query_as::<_, (uuid::Uuid, bool)>(
            "SELECT generation, published_at IS NOT NULL FROM shop.sale_publication WHERE network='matic'",
        ).fetch_one(&db.pool)
    };
    let mut versions = Vec::new();
    for status in [None, Some("0x0"), Some("0x1")] {
        if let Some(status) = status {
            chain.receipts.lock().insert(
                hash.clone(),
                json!({"status":status,"transactionHash":hash,
                "blockNumber":format!("0x{block:x}"),"blockHash":chain.hash_of(block),"logs":logs}),
            );
            sqlx::query("UPDATE shop.sale_execution SET receipt_attempted_at=NULL")
                .execute(&db.pool)
                .await
                .unwrap();
        }
        crate::market::sale_fold::pass(&db.pool, &rpc, net)
            .await
            .unwrap();
        let states: Vec<(bool, bool, bool)> = sqlx::query_as(
            "SELECT receipt_attempted_at IS NOT NULL,receipt_read,settled FROM shop.sale_execution
            JOIN shop.sale_payment USING(network,block_number,log_index) ORDER BY log_index",
        )
        .fetch_all(&db.pool)
        .await
        .unwrap();
        let ok = status == Some("0x1");
        assert_eq!(states, [(true, ok, ok); 2]);
        let (generation, published) = publication().await.unwrap();
        assert!(published);
        versions.push(generation);
    }
    let legs: Vec<(i32, String, String)> = sqlx::query_as(
        "SELECT log_index,recipient,amount::text FROM shop.sale_payout ORDER BY log_index",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap();
    assert_eq!(
        legs,
        [
            (2, ALICE.into(), "250".into()),
            (4, DAVE.into(), "75".into())
        ]
    );
    assert_eq!(
        versions[0], versions[1],
        "the failed receipt changed no sale"
    );
    assert_ne!(versions[1], versions[2], "corrected payments");

    // The creator RPC first succeeds after the receipt is already settled.
    chain
        .creators_at_hash
        .lock()
        .insert((CARL.into(), chain.hash_of(block)), ALICE.into());
    sqlx::query("UPDATE shop.sale_execution SET creator_attempted_at=NULL WHERE network='matic' AND kind='store'")
        .execute(&db.pool).await.unwrap();
    crate::market::sale_fold::pass(&db.pool, &rpc, net)
        .await
        .unwrap();
    let (creator, published) = publication().await.unwrap();
    assert!(published);
    assert_ne!(versions[2], creator, "corrected creator");
    let seller: String = sqlx::query_scalar(
        "SELECT seller FROM shop.sale_asset WHERE network='matic' AND log_index=2",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(seller, ALICE);

    // Keep the folded input fixed while the RPC head is outside the publication window.
    *chain.head.lock() = block + 100_000;
    crate::market::sale_fold::pass(&db.pool, &rpc, net)
        .await
        .unwrap();
    assert_eq!(publication().await.unwrap(), (creator, false));
    let caught_up = block + 99_995;
    sqlx::query("UPDATE shop.chain_cursor SET last_block=$1,folded_block=$1,sale_verified_through=$1,last_block_hash=$2 WHERE network='matic'")
        .bind(caught_up as i64).bind(chain.hash_of(caught_up)).execute(&db.pool).await.unwrap();
    crate::market::sale_fold::pass(&db.pool, &rpc, net)
        .await
        .unwrap();
    let (republished, live) = publication().await.unwrap();
    assert!(live);
    assert_ne!(republished, creator, "republication after a lapse");
    crate::market::sale_fold::pass(&db.pool, &rpc, net)
        .await
        .unwrap();
    assert_eq!(publication().await.unwrap(), (republished, true));
    db.drop().await;
}

#[tokio::test]
async fn sale_ids_survive_catalogue_discovery_and_reinclusion_at_different_log_positions() {
    use crate::market::{sale_fold, sale_history};
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let net = ChainNet::Ethereum;
    let block = nft_index::deployments::Deployments::mainnet(net).start + 20;
    let chain = FakeChain::new(block + 12, vec![], 1000, 100);
    chain.chain_id.store(1, Ordering::SeqCst);
    let url = serve(chain.clone()).await;
    let state = state_over(db.pool.clone(), &url, index_settings(100, 20), false);
    let rpc = Rpc::at(&state.http, &url);
    let hash = format!("0x{:064x}", 123);
    let venue = nft_index::deployments::Deployments::mainnet(net).markets[0].0;
    let kept = crate::land_authz::LAND_REGISTRY_MAINNET;
    sqlx::query("INSERT INTO shop.chain_cursor(indexer,network,chain_id,start_block,last_block,last_block_hash,
        full_history,folded_block,folded_at,sale_input_version,sale_verified_through,sale_covered_rewinds)
        SELECT ix,'ethereum',1,1,$1,$2,true,$1,timezone('UTC',now()),$3,$1,0 FROM unnest(ARRAY['nft','sales','trade_events']) ix")
        .bind(block as i64).bind(chain.hash_of(block)).bind(sale_history::VERSION).execute(&db.pool).await.unwrap();
    // The venue log exists even though neither of the first two contracts
    // is in the catalogue. Only the later LAND order is initially retained.
    sqlx::query("INSERT INTO shop.nft_event(network,block_number,log_index,block_time,kind,emitter,contract_address,token_id,from_address,to_address,amount,tx_hash)
        SELECT 'ethereum',$1,v.n,86400,'order_successful',$2,v.c,v.n,$3,$4,50,$5
        FROM (VALUES(4,$6::text),(9,$7::text)) v(n,c)")
        .bind(block as i64).bind(venue).bind(ALICE).bind(BOB).bind(&hash).bind(CARL).bind(kept).execute(&db.pool).await.unwrap();
    let mut traded = trade_events::tests::traded_log(
        block,
        2,
        trade_events::marketplaces(net)[0].0,
        BOB,
        ALICE,
        "0x01",
        1,
        false,
    );
    traded.transaction_hash = Some(hash.clone());
    let mut trade = trade_events::decode_log(&traded, 86400).unwrap().unwrap();
    trade.assets = Some(
        json!({"sent":[{"assetType":"3","contractAddress":DAVE,"value":"1","beneficiary":BOB,"extra":"0x"}],
        "received":[{"assetType":"1","contractAddress":listings::mana_token(1),"value":"12","beneficiary":ALICE,"extra":"0x"}],"uses":"1"}),
    );
    let mut conn = db.pool.acquire().await.unwrap();
    trade_events::insert_events(&mut conn, net, &[trade])
        .await
        .unwrap();
    drop(conn);
    let expected = format!("ethereum-{hash}-2-0");
    let read_id = || {
        sqlx::query_scalar::<_, String>(
            "SELECT public_id FROM shop.sale_asset WHERE contract_address=$1",
        )
        .bind(kept)
        .fetch_one(&db.pool)
    };
    sale_fold::pass(&db.pool, &rpc, net).await.unwrap();
    assert_eq!(read_id().await.unwrap(), expected);

    // Upgrade a version-one marker with an ID numbered only over retained
    // executions. Repair uses persisted venue rows on this unchanged tip.
    sqlx::query("UPDATE shop.sale_asset SET public_id=$1")
        .bind(format!("ethereum-{hash}-0-0"))
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE shop.sale_publication SET input_version=1")
        .execute(&db.pool)
        .await
        .unwrap();
    assert!(
        sale_fold::snapshot(&db.pool, &[net], chrono::Utc::now())
            .await
            .unwrap()
            .is_none()
    );
    sale_fold::pass(&db.pool, &rpc, net).await.unwrap();
    assert_eq!(read_id().await.unwrap(), expected);
    assert!(
        sale_fold::snapshot(&db.pool, &[net], chrono::Utc::now())
            .await
            .unwrap()
            .is_some()
    );

    sqlx::query("INSERT INTO shop.nft_contract(network,contract_address,walked_from_block,backfill_from_block,backfilled_to_block)
        VALUES('ethereum',$1,$2+1::bigint,$2,$2)").bind(CARL).bind(block as i64).execute(&db.pool).await.unwrap();
    sale_fold::pass(&db.pool, &rpc, net).await.unwrap();
    assert_eq!(read_id().await.unwrap(), expected);
    let added: String =
        sqlx::query_scalar("SELECT public_id FROM shop.sale_asset WHERE contract_address=$1")
            .bind(CARL)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(added, format!("ethereum-{hash}-1-0"));

    // With both catalogue orders retained, the old fills were 0 and 1.
    // Moving the first to 1 has to release the second row's old unique ID.
    sqlx::query("UPDATE shop.sale_asset SET public_id=$1 WHERE contract_address=$2")
        .bind(format!("ethereum-{hash}-0-0"))
        .bind(CARL)
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE shop.sale_asset SET public_id=$1 WHERE contract_address=$2")
        .bind(format!("ethereum-{hash}-1-0"))
        .bind(kept)
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE shop.sale_publication SET input_version=1")
        .execute(&db.pool)
        .await
        .unwrap();
    sale_fold::pass(&db.pool, &rpc, net).await.unwrap();
    assert_eq!(read_id().await.unwrap(), expected);

    // The same transaction is re-included one block later after 30 more logs.
    sqlx::query("UPDATE shop.nft_event SET block_number=block_number+1,log_index=log_index+30 WHERE tx_hash=$1").bind(&hash).execute(&db.pool).await.unwrap();
    sqlx::query("UPDATE shop.trade_event SET block_number=block_number+1,log_index=log_index+30 WHERE tx_hash=$1").bind(&hash).execute(&db.pool).await.unwrap();
    sqlx::query("UPDATE shop.chain_cursor SET last_block=$1,last_block_hash=$2,folded_block=$1,sale_verified_through=$1,
        sale_history_revision=sale_history_revision+1,sale_dirty_from=$3")
        .bind(block as i64+1).bind(chain.hash_of(block+1)).bind(block as i64).execute(&db.pool).await.unwrap();
    sale_fold::pass(&db.pool, &rpc, net).await.unwrap();
    assert_eq!(read_id().await.unwrap(), expected);
    let remaining: i64 =
        sqlx::query_scalar("SELECT count(*) FROM shop.sale_asset WHERE block_number=$1")
            .bind(block as i64 + 1)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(remaining, 2);
    db.drop().await;
}

/// A sales cursor walked when Ethereum's walk read only `BidAccepted` gets
/// the bid contract's earlier creations and cancellations after
/// publication, in bounded windows; the book refolds every bid in the last
/// window's transaction and reads complete only then. Sales accounting and
/// the forward folds go on meanwhile. A marker that no longer explains the
/// cursor reopens the repair, and a rewind keeps a completed one.
#[tokio::test]
async fn an_advanced_ethereum_sales_cursor_repairs_the_bid_lifecycle_after_publication() {
    use crate::market::ethereum_bid_history::{self, DEPLOYMENT};
    use crate::market::ethereum_sales::{ERC721_BID, EthereumSalesIndex};
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let ix = EthereumSalesIndex;
    let first = DEPLOYMENT as u64;
    let last = first + 6;
    let on_bid = |mut log: crate::chain_index::rpc::RpcLog| {
        log.address = ERC721_BID.into();
        log
    };
    let expires = 4_000_000_000;
    let history = vec![
        on_bid(sales_index::tests::bid_created_log(
            ALICE,
            U256::from(1),
            BOB,
            0x01,
            10,
            expires,
            first + 1,
            0,
        )),
        on_bid(sales_index::tests::bid_created_log(
            ALICE,
            U256::from(2),
            BOB,
            0x02,
            20,
            expires,
            first + 3,
            0,
        )),
        on_bid(sales_index::tests::bid_cancelled_log(
            ALICE,
            U256::from(2),
            BOB,
            0x02,
            first + 4,
            0,
        )),
        on_bid(sales_index::tests::bid_accepted_log(
            ALICE,
            U256::from(1),
            BOB,
            CARL,
            0x01,
            10,
            first + 5,
            0,
        )),
    ];
    let chain = FakeChain::new(last + 12, history, 2_000_000, 100);
    chain.chain_id.store(1, Ordering::SeqCst);
    let url = serve(chain.clone()).await;
    let wide = state_over(db.pool.clone(), &url, index_settings(100, 2_000_000), false);
    let book = || {
        sqlx::query_as::<_, (String, String, Option<String>, Option<String>)>(
            "SELECT token_id::text, status, seller, fingerprint FROM shop.nft_bid WHERE network = 'ethereum' ORDER BY token_id",
        )
        .fetch_all(&db.pool)
    };
    let complete = || async {
        let mut conn = db.pool.acquire().await.unwrap();
        ethereum_bid_history::complete_on(&mut conn).await.unwrap()
    };
    let marker = || {
        sqlx::query_as::<_, (i64, i64)>(
            "SELECT position, ceiling FROM shop.worker_progress WHERE worker = 'ethereum_bid_history' AND scope = 1",
        )
        .fetch_one(&db.pool)
    };
    // A walk that reads the lifecycle from the start owes no repair.
    assert!(publish(&wide, &url, &ix).await.published);
    let whole = vec![
        (
            "1".to_string(),
            "accepted".to_string(),
            Some(CARL.to_string()),
            Some("0x".to_string()),
        ),
        (
            "2".to_string(),
            "cancelled".to_string(),
            None,
            Some("0x".to_string()),
        ),
    ];
    assert_eq!(book().await.unwrap(), whole);
    assert!(complete().await);

    // The database an earlier binary walked: acceptances only, no marker,
    // no Ethereum bid book.
    for statement in [
        "DELETE FROM shop.worker_progress WHERE worker = 'ethereum_bid_history'",
        "DELETE FROM shop.sale_event WHERE network = 'ethereum' AND kind IN ('bid_created', 'bid_cancelled')",
        "DELETE FROM shop.nft_bid WHERE network = 'ethereum'",
    ] {
        sqlx::query(statement).execute(&db.pool).await.unwrap();
    }
    assert!(!complete().await);
    // A bid created after the upgrade: the forward walk and fold take it.
    chain
        .logs
        .lock()
        .push(log_json(&on_bid(sales_index::tests::bid_created_log(
            ALICE,
            U256::from(3),
            DAVE,
            0x03,
            30,
            expires,
            last + 2,
            0,
        ))));
    *chain.head.lock() = last + 2 + 12;
    let busy = state_over(db.pool.clone(), &url, index_settings(1, 2), false);
    assert!(pass(&busy, &url, &ix).await.published);
    assert_eq!(marker().await.unwrap(), (DEPLOYMENT - 1, last as i64));
    let forward = (
        "3".to_string(),
        "open".to_string(),
        None,
        Some("0x".to_string()),
    );
    assert_eq!(book().await.unwrap(), vec![forward.clone()]);
    assert!(!complete().await);
    // Two-block windows: the repaired creations stay out of the book until
    // the last window refolds it.
    let small = state_over(db.pool.clone(), &url, index_settings(20, 2), false);
    // A creation the repair cannot decode fails its window, as the forward
    // walk fails, and the marker holds before it: the history is never
    // called complete without that bid.
    let at = |block: u64| {
        let logs = chain.logs.lock();
        logs.iter()
            .position(|l| l["blockNumber"] == format!("0x{block:x}"))
            .unwrap()
    };
    let created = at(first + 3);
    let data = std::mem::replace(
        &mut chain.logs.lock()[created]["data"],
        serde_json::Value::String("0x01".into()),
    );
    assert!(pass(&small, &url, &ix).await.published);
    assert_eq!(marker().await.unwrap(), (first as i64 + 1, last as i64));
    assert!(pass(&small, &url, &ix).await.published);
    assert_eq!(marker().await.unwrap(), (first as i64 + 1, last as i64));
    assert_eq!(book().await.unwrap(), vec![forward.clone()]);
    assert!(!complete().await);
    chain.logs.lock()[created]["data"] = data;
    for position in [first + 3, first + 5, last] {
        assert!(pass(&small, &url, &ix).await.published);
        assert_eq!(marker().await.unwrap(), (position as i64, last as i64));
        if position < last {
            assert_eq!(book().await.unwrap(), vec![forward.clone()]);
            assert!(!complete().await);
        }
    }
    let mut repaired = whole.clone();
    repaired.push(forward);
    assert_eq!(book().await.unwrap(), repaired);
    assert!(complete().await);
    let reads = chain.get_logs.load(Ordering::SeqCst);
    assert!(pass(&small, &url, &ix).await.published);
    assert!(
        chain.get_logs.load(Ordering::SeqCst) <= reads + 1,
        "a complete repair reads nothing more"
    );

    // A reorg past the repaired range drops the forward bid; the repair
    // stays complete and the rebuilt book keeps the history.
    chain.fork(last + 1, 0xb1, vec![]);
    assert!(publish(&small, &url, &ix).await.published);
    assert_eq!(book().await.unwrap(), whole);
    assert!(complete().await);
    db.drop().await;
}

/// A forward writer queues behind the first repair page. It must acquire the
/// cursor while later pages are outstanding, including when a page rolled back.
#[tokio::test]
async fn forward_sales_commit_lands_between_resumable_bid_pages() {
    use crate::market::{ethereum_bid_history, ethereum_bid_refold, ethereum_sales};
    use std::time::Duration;

    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let pool = &db.pool;
    let ix = ethereum_sales::EthereumSalesIndex;
    let settings = index_settings(20, 2);
    let owner = chain_walk::test_owner(pool, &ix, &settings).await;
    let tip = ethereum_bid_history::DEPLOYMENT + 100;
    let hash = format!("0x{tip:064x}");
    sqlx::query("UPDATE shop.chain_cursor SET last_block=$1,folded_block=$1,fold_through=$1,last_block_hash=$2,folded_at=now() WHERE indexer='sales' AND network='ethereum'")
        .bind(tip).bind(&hash).execute(pool).await.unwrap();
    let mut setup = pool.begin().await.unwrap();
    ethereum_bid_history::record(&mut setup, (tip, Some(&hash)), (tip, Some(&hash)))
        .await
        .unwrap();
    let position: i64 = sqlx::query_scalar(
        "SELECT position FROM shop.worker_progress WHERE worker='ethereum_bid_history'",
    )
    .fetch_one(&mut *setup)
    .await
    .unwrap();
    let mut events = Vec::new();
    for (i, (token, bidder)) in [
        (1, BOB),
        (1, CARL),
        (1, DAVE),
        (2, BOB),
        (3, BOB),
        (4, BOB),
        (5, BOB),
    ]
    .into_iter()
    .enumerate()
    {
        let log = sales_index::tests::bid_created_log(
            ALICE,
            U256::from(token),
            bidder,
            i as u8 + 1,
            10,
            4_000_000_000,
            tip as u64 - 1,
            i as u64,
        );
        events.push(sales_index::decode_log(&log, 1000).unwrap().unwrap());
    }
    sales_index::insert_events(&mut setup, ChainNet::Ethereum, &events)
        .await
        .unwrap();
    assert!(
        ethereum_bid_refold::stage(&mut setup, position, tip, &hash)
            .await
            .unwrap()
    );
    setup.commit().await.unwrap();
    sqlx::raw_sql("UPDATE shop.ethereum_bid_refold SET page_size=4;
        CREATE TABLE hold_smaller_page ();
        INSERT INTO hold_smaller_page DEFAULT VALUES;
        CREATE SEQUENCE timed_out_bid_statement;
        CREATE FUNCTION hold_bid_page() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN
          IF NEW.pages=1 AND NEW.pages<>OLD.pages THEN
            IF NEW.page_size>2 THEN
              PERFORM pg_sleep(1.3);
              PERFORM nextval('timed_out_bid_statement');
              RETURN NEW;
            END IF;
            IF EXISTS (SELECT FROM hold_smaller_page) THEN
                RAISE EXCEPTION 'yield before the resized page' USING ERRCODE='55P03';
            END IF;
            PERFORM set_config('lock_timeout','0',true);
            PERFORM pg_advisory_xact_lock(2527);
          END IF;
          RETURN NEW;
        END $$;
        CREATE TRIGGER hold_page BEFORE UPDATE ON shop.ethereum_bid_refold FOR EACH ROW EXECUTE FUNCTION hold_bid_page()")
        .execute(pool).await.unwrap();
    // Pool contention consumes the first 1.2 s of each 2 s client deadline.
    // The oversized checkpoint statement can finish its 1.3 s sleep inside
    // PostgreSQL's later 1.8 s deadline. Its sequence survives rollback.
    let repair_pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    async fn delayed_pass(pool: &sqlx::PgPool, owner: &chain_walk::Owner) {
        let held = (pool.acquire().await.unwrap(), pool.acquire().await.unwrap());
        let release = async move {
            tokio::time::sleep(Duration::from_millis(1200)).await;
            drop(held);
        };
        let run = ethereum_bid_refold::run_with_budget(
            pool,
            owner,
            Duration::from_secs(8),
            Duration::from_secs(2),
        );
        let ((), result) = tokio::join!(release, run);
        result.unwrap();
    }
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            delayed_pass(&repair_pool, &owner).await;
            let state: (i64, i32, i64, bool) = sqlx::query_as(
                "SELECT pages,page_size,(SELECT count(*) FROM shop.nft_bid),
                        (SELECT is_called FROM timed_out_bid_statement) FROM shop.ethereum_bid_refold"
            ).fetch_one(pool).await.unwrap();
            assert_eq!((state.0, state.2), (0, 0));
            if state.1 == 2 {
                assert!(state.3, "the timed-out PostgreSQL statement finished before resize");
                break;
            }
        }
    }).await.expect("the aborted page retained the smaller size");
    sqlx::query("DELETE FROM hold_smaller_page")
        .execute(pool)
        .await
        .unwrap();
    let mut guard = pool.acquire().await.unwrap();
    let guard_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid() FROM pg_advisory_lock(2527)")
        .fetch_one(&mut *guard)
        .await
        .unwrap();
    async fn waiter(conn: &mut sqlx::PgConnection, holder: i32) -> i32 {
        tokio::time::timeout(Duration::from_secs(20),async {
            loop {
                let found:Option<i32>=sqlx::query_scalar("SELECT pid FROM pg_stat_activity WHERE datname=current_database() AND $1=ANY(pg_blocking_pids(pid)) LIMIT 1").bind(holder).fetch_optional(&mut *conn).await.unwrap();
                if let Some(pid)=found {return pid;}
                tokio::task::yield_now().await;
            }
        }).await.expect("a writer queued on the held lock")
    }
    let forward_done = std::sync::atomic::AtomicBool::new(false);
    let repair = async {
        while !forward_done.load(Ordering::SeqCst) {
            ethereum_bid_refold::run_with_budget(
                pool,
                &owner,
                Duration::from_secs(90),
                Duration::from_secs(30),
            )
            .await?;
            tokio::task::yield_now().await;
        }
        anyhow::Ok(())
    };
    let forward = async {
        let repair_pid = waiter(&mut guard, guard_pid).await;
        // The timed-out four-key write and its checkpoint rolled back together.
        let before:(i64,i32,i64)=sqlx::query_as("SELECT pages,page_size,(SELECT count(*) FROM shop.nft_bid) FROM shop.ethereum_bid_refold").fetch_one(&mut *guard).await.unwrap();
        assert_eq!(before, (0, 2, 0));
        let next = crate::chain_index::rpc::BlockHeader {
            number: tip as u64 + 1,
            hash: format!("0x{:064x}", tip + 1),
            timestamp: 1100,
        };
        let mut logs = vec![
            sales_index::tests::bid_accepted_log(
                ALICE,
                U256::from(1),
                CARL,
                ALICE,
                2,
                10,
                next.number,
                0,
            ),
            sales_index::tests::bid_cancelled_log(ALICE, U256::from(2), BOB, 4, next.number, 1),
            sales_index::tests::bid_created_log(
                ALICE,
                U256::from(9),
                BOB,
                9,
                10,
                4_000_000_000,
                next.number,
                2,
            ),
        ];
        for log in &mut logs {
            log.address = ethereum_sales::ERC721_BID.into();
        }
        let times = HashMap::from([(tip + 1, next.timestamp)]);
        let write =
            chain_walk::commit_window(pool, &ix, &owner, (tip, Some(&hash)), &next, &logs, &times);
        let release = async {
            waiter(&mut guard, repair_pid).await;
            sqlx::query("SELECT pg_advisory_unlock(2527)")
                .execute(&mut *guard)
                .await
                .unwrap();
        };
        let (result, ()) = tokio::join!(write, release);
        result.unwrap();
        forward_done.store(true, Ordering::SeqCst);
        let partial:(i64,i32,i64)=sqlx::query_as("SELECT pages,page_size,(SELECT count(*) FROM shop.nft_bid) FROM shop.ethereum_bid_refold").fetch_one(&mut *guard).await.unwrap();
        assert_eq!(partial, (1, 2, 2));
        assert!(!ethereum_bid_history::complete_on(&mut guard).await.unwrap());
    };
    tokio::try_join!(repair, async {
        forward.await;
        anyhow::Ok(())
    })
    .unwrap();
    drop(guard);

    // A rewind invalidates the partial key range atomically. Rolling the
    // transaction back preserves the checkpoint for the replacement owner.
    let mut rewind = pool.begin().await.unwrap();
    ethereum_bid_history::rewind(&mut rewind, tip - 1)
        .await
        .unwrap();
    let staged: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM shop.ethereum_bid_refold)")
        .fetch_one(&mut *rewind)
        .await
        .unwrap();
    assert!(!staged);
    rewind.rollback().await.unwrap();
    let successor = chain_walk::test_owner(pool, &ix, &settings).await;
    assert!(ethereum_bid_refold::run(pool, &owner).await.is_err());
    ix.fold(pool, Some(tip), tip + 1, &successor).await.unwrap();
    chain_walk::record_fold(pool, &successor, tip + 1)
        .await
        .unwrap();
    assert!(
        chain_walk::mark_folded(pool, &ix, &successor, tip + 1)
            .await
            .unwrap()
    );
    let mut conn = pool.acquire().await.unwrap();
    assert!(!ethereum_bid_history::complete_on(&mut conn).await.unwrap());
    // Keep the pool delay on the successor's completing pass as well.
    delayed_pass(&repair_pool, &successor).await;
    repair_pool.close().await;
    assert!(ethereum_bid_history::complete_on(&mut conn).await.unwrap());
    let book = sqlx::query_as::<_, (String, String, String)>(
        "SELECT token_id::text,bidder,status FROM shop.nft_bid ORDER BY token_id,bidder",
    )
    .fetch_all(&mut *conn)
    .await
    .unwrap();
    assert_eq!(book.len(), 8);
    assert_eq!(
        book.iter()
            .filter(|(token, _, status)| token == "1" && status == "invalidated")
            .count(),
        2
    );
    assert!(
        book.iter()
            .any(|(token, _, status)| token == "2" && status == "cancelled")
    );
    assert!(
        book.iter()
            .any(|(token, _, status)| token == "9" && status == "open")
    );
    assert_eq!(
        sales_index::fold(pool, None, &successor).await.unwrap(),
        0,
        "the reference full fold changes no key"
    );
    // A binary predating the private checkpoint can finish the whole fold
    // and publish the archive marker while leaving that one private row.
    assert!(
        ethereum_bid_refold::stage(&mut conn, position, tip, &hash)
            .await
            .unwrap()
    );
    let chain = FakeChain::new(tip as u64 + 20, vec![], 100, 8);
    let url = serve(chain).await;
    let st = state_over(pool.clone(), &url, settings, false);
    let source = chain_walk::RpcSource::new(Rpc::at(&st.http, &url));
    assert_eq!(
        ethereum_bid_history::step(pool, &source, &successor, 2, 20)
            .await
            .unwrap(),
        0
    );
    assert!(
        !sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM shop.ethereum_bid_refold)")
            .fetch_one(&mut *conn)
            .await
            .unwrap()
    );
    drop(conn);
    db.drop().await;
}

/// Whether `e`'s chain holds the database error `code`.
fn has_code(e: &anyhow::Error, code: &str) -> bool {
    e.chain().any(|c| {
        c.downcast_ref::<sqlx::Error>()
            .and_then(|e| e.as_database_error())
            .and_then(|d| d.code())
            .is_some_and(|got| got == code)
    })
}

/// The pass that records a late collection as covered while another writer
/// holds the network's watch fence fails at once (lock_not_available) and
/// rolls back: the publication is the one it found and still withholds. The
/// next pass, from the same publication, records it and publishes.
#[tokio::test]
async fn a_pass_recording_a_late_collection_retries_past_a_held_watch_fence() {
    use crate::market::{ethereum_sales, sale_fold};
    use chrono::Utc;
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let net = ChainNet::Ethereum;
    let block = nft_index::deployments::Deployments::mainnet(net).start + 60;
    let chain = FakeChain::new(block + 14, vec![], 1000, 10);
    chain.chain_id.store(1, Ordering::SeqCst);
    let url = serve(chain.clone()).await;
    let st = state_over(db.pool.clone(), &url, index_settings(100, 10), false);
    let rpc = Rpc::at(&st.http, &url);
    for name in ["nft", "sales", "trade_events"] {
        sqlx::query("INSERT INTO shop.chain_cursor(indexer,network,chain_id,start_block,last_block,last_block_hash,
              full_history,folded_block,folded_at,sale_input_version,sale_verified_through,sale_covered_rewinds)
            VALUES ($1,'ethereum',1,1,$2,$3,true,$2,timezone('UTC',now()),1,$2,0)")
            .bind(name).bind(block as i64).bind(chain.hash_of(block)).execute(&db.pool).await.unwrap();
    }
    let log = log_at(
        ethereum_sales::BURNING_NAME_CONTROLLER,
        vec![
            ethereum_sales::TOPIC_NAME_BOUGHT.into(),
            topic_addr(ALICE),
            topic_addr(BOB),
        ],
        (U256::from(1u8) << 190, "alice").abi_encode_params(),
        block,
        8,
    );
    let mut conn = db.pool.acquire().await.unwrap();
    ethereum_sales::EthereumSalesIndex
        .write(
            &mut conn,
            &[log],
            &HashMap::from([(block as i64, 1700000000)]),
        )
        .await
        .unwrap();
    drop(conn);
    sale_fold::pass(&db.pool, &rpc, net).await.unwrap();
    assert!(
        sale_fold::snapshot(&db.pool, &[net], Utc::now())
            .await
            .unwrap()
            .is_some()
    );
    // A late collection, its backfill complete: the publication withholds
    // until a pass covers it.
    sqlx::query("INSERT INTO shop.nft_contract(network,contract_address,walked_from_block,backfill_from_block,backfilled_to_block)
        VALUES('ethereum',$1,$2,$2::bigint-2,$2::bigint-1)").bind(BOB).bind(block as i64).execute(&db.pool).await.unwrap();
    assert!(
        sale_fold::snapshot(&db.pool, &[net], Utc::now())
            .await
            .unwrap()
            .is_none()
    );
    let marker = || async {
        sqlx::query_as::<_, (i64, i64, uuid::Uuid)>(
            "SELECT block_number, late_collections, generation FROM shop.sale_publication WHERE network = 'ethereum'",
        )
        .fetch_one(&db.pool)
        .await
        .unwrap()
    };
    let before = marker().await;
    assert_eq!(before.1, 0);
    let mut held = db.pool.begin().await.unwrap();
    sqlx::query("SELECT shop.take_nft_watch_fence('{ethereum}')")
        .execute(&mut *held)
        .await
        .unwrap();
    let err = sale_fold::pass(&db.pool, &rpc, net).await.unwrap_err();
    assert!(has_code(&err, "55P03"), "{err:#}");
    assert_eq!(marker().await, before, "the failed pass changed nothing");
    let covered: i64 = sqlx::query_scalar("SELECT count(*) FROM shop.sale_covered_collection")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(covered, 0);
    assert!(
        sale_fold::snapshot(&db.pool, &[net], Utc::now())
            .await
            .unwrap()
            .is_none()
    );
    held.commit().await.unwrap();
    sale_fold::pass(&db.pool, &rpc, net).await.unwrap();
    assert_eq!(marker().await.1, 1, "the retry covers the late collection");
    assert!(
        sale_fold::snapshot(&db.pool, &[net], Utc::now())
            .await
            .unwrap()
            .is_some()
    );
    db.drop().await;
}

/// The Issue repair writes the Polygon store lines of its window, an
/// unchecked one among them, and checks the issuers it probed. While another
/// writer holds the store-sale Issue fence, that window fails at once
/// (lock_not_available) and rolls back: no line, the same pending block. The
/// next repair, from the same block, writes and checks them, and the kept
/// issuers are their definition.
#[tokio::test]
async fn an_issue_repair_retries_past_a_held_store_fence() {
    use crate::market::sale_history;
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let s = sales_index::POLYGON.start_block();
    let b = s + 10_020;
    seed_collection(
        &db.pool,
        "matic",
        CARL,
        s,
        "factory-collection",
        "Factory collection",
    )
    .await;
    let tip = b + 15;
    let hash = format!("0x{:064x}", 318);
    let mut issue = sales_index::tests::issue_log(
        CARL,
        ALICE,
        v2_token(4, 1),
        4,
        sales_index::STORE_MATIC,
        b,
        0,
    );
    issue.transaction_hash = Some(hash.clone());
    let bought = sales_index::tests::bought_log(&[(CARL, 4, 25, ALICE)], &hash, b, 1);
    // A purchase of a listed issuer with no Issue in its transaction.
    let orphan = sales_index::tests::bought_log(&[(CARL, 5, 17, BOB)], &hash, b, 5);
    let chain = FakeChain::new(tip + 64, vec![issue, bought, orphan], 100_000, 100);
    chain.strip_timestamps.store(true, Ordering::SeqCst);
    let url = serve(chain.clone()).await;
    let mut settings = index_settings(100, 100_000);
    settings.sales_enabled = true;
    let st = state_over(db.pool.clone(), &url, settings.clone(), false);
    let anchor = chain.hash_of(tip);
    sqlx::query("INSERT INTO shop.chain_cursor(indexer,network,chain_id,start_block,last_block,last_block_hash,folded_block,folded_at,full_history)
        VALUES ('sales','matic',137,$1,$2,$3,$2,timezone('UTC',now()),true)")
        .bind(s as i64).bind(tip as i64).bind(&anchor).execute(&db.pool).await.unwrap();
    let source = chain_walk::RpcSource::new(Rpc::at(&st.http, &url));
    let repair = || async {
        let owner = chain_walk::test_owner(&db.pool, &sales_index::POLYGON, &settings).await;
        sale_history::repair(
            &db.pool,
            &source,
            &sales_index::POLYGON,
            &owner,
            Some((tip, &anchor)),
            150,
            &mut 100,
        )
        .await
    };
    let state = || async {
        let lines: i64 = sqlx::query_scalar("SELECT count(*) FROM shop.store_sale_line")
            .fetch_one(&db.pool)
            .await
            .unwrap();
        let pending = sale_history::pending(&db.pool, &sales_index::POLYGON)
            .await
            .unwrap();
        let (kept, defined): (String, String) = sqlx::query_as(
            "SELECT (SELECT coalesce(json_agg(json_build_array(contract_address, first_block) ORDER BY 1), '[]') \
                     FROM shop.store_sale_issue_owed)::text, \
                    (SELECT coalesce(json_agg(json_build_array(contract_address, first_block) ORDER BY 1), '[]') FROM ( \
                         SELECT l.contract_address, min(l.block_number) AS first_block FROM shop.store_sale_line l \
                         WHERE l.issue_log IS NULL AND NOT l.issue_checked AND EXISTS (SELECT FROM shop.collections c \
                             WHERE c.network = 'matic' AND c.chain_id = 137 AND c.contract_address = l.contract_address \
                               AND c.created_at <= l.block_time) \
                         GROUP BY 1) d)::text",
        )
        .fetch_one(&db.pool)
        .await
        .unwrap();
        assert_eq!(kept, defined, "the kept issuers are their definition");
        (lines, pending)
    };
    // The first window reaches no purchase.
    repair().await.unwrap();
    let before = state().await;
    assert_eq!(before, (0, Some((s + 10_000) as i64)));
    let mut held = db.pool.begin().await.unwrap();
    sqlx::query("SELECT shop.claim_store_sale_issue_fence()")
        .execute(&mut *held)
        .await
        .unwrap();
    let err = repair().await.unwrap_err();
    assert!(has_code(&err, "55P03"), "{err:#}");
    assert_eq!(state().await, before, "the failed window wrote nothing");
    held.commit().await.unwrap();
    repair().await.unwrap();
    assert_eq!(
        state().await,
        (2, None),
        "the retry writes and checks both lines"
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT issue_checked AND issue_log IS NULL FROM shop.store_sale_line WHERE bought_log = 5"
        )
        .fetch_one(&db.pool)
        .await
        .unwrap()
    );
    db.drop().await;
}

/// A sales pass spends its spare budget on the Issue repair. When the
/// repair's window meets a held store-sale Issue fence, the pass still
/// closes: the repair's requests count, no repair failure is counted, and
/// the pending block stays. The next pass repairs from that block.
#[test]
fn a_pass_repairing_issues_meets_a_held_store_fence_without_a_failure() {
    use crate::market::sale_history;
    let registry = dcl_metrics::Registry::new(&[sale_history::FAMILIES]).unwrap();
    let recorder = registry
        .builder(dcl_metrics::PrometheusBuilder::new())
        .unwrap()
        .build_recorder();
    let handle = recorder.handle();
    let counted = || {
        handle.render().lines().any(|l| {
            l.starts_with("catalyst_index_sales_repair_failures_total{") && !l.ends_with(" 0")
        })
    };
    dcl_metrics::with_local_recorder(&recorder, || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let Some(db) = ScratchDb::create().await else {
                    return;
                };
                let s = sales_index::POLYGON.start_block();
                let b = s + 10_020;
                seed_collection(&db.pool, "matic", CARL, s, "factory-collection", "Factory collection").await;
                let tip = b + 15;
                let hash = format!("0x{:064x}", 319);
                let mut issue = sales_index::tests::issue_log(CARL, ALICE, v2_token(4, 1), 4, sales_index::STORE_MATIC, b, 0);
                issue.transaction_hash = Some(hash.clone());
                let bought = sales_index::tests::bought_log(&[(CARL, 4, 25, ALICE)], &hash, b, 1);
                let orphan = sales_index::tests::bought_log(&[(CARL, 5, 17, BOB)], &hash, b, 5);
                let chain = FakeChain::new(tip + 64, vec![issue, bought, orphan], 100_000, 100);
                chain.strip_timestamps.store(true, Ordering::SeqCst);
                let url = serve(chain.clone()).await;
                let mut settings = index_settings(100, 100_000);
                settings.sales_enabled = true;
                let st = state_over(db.pool.clone(), &url, settings.clone(), false);
                sqlx::query("INSERT INTO shop.chain_cursor(indexer,network,chain_id,start_block,last_block,last_block_hash,folded_block,folded_at,full_history)
                    VALUES ('sales','matic',137,$1,$2,$3,$2,timezone('UTC',now()),true)")
                    .bind(s as i64).bind(tip as i64).bind(chain.hash_of(tip)).execute(&db.pool).await.unwrap();
                let lines = || async {
                    sqlx::query_scalar::<_, i64>("SELECT count(*) FROM shop.store_sale_line")
                        .fetch_one(&db.pool)
                        .await
                        .unwrap()
                };
                let mut held = db.pool.begin().await.unwrap();
                sqlx::query("SELECT shop.claim_store_sale_issue_fence()")
                    .execute(&mut *held)
                    .await
                    .unwrap();
                let out = try_pass(&st, &url, &POLYGON_SALES).await.unwrap();
                assert!(out.requests > 0, "{out:?}");
                assert_eq!(lines().await, 0, "the repair's window rolled back");
                let pending = sale_history::pending(&db.pool, &sales_index::POLYGON).await.unwrap();
                assert!(pending.is_some_and(|p| p <= b as i64), "{pending:?}");
                assert!(!counted(), "no repair failure counted");
                held.commit().await.unwrap();
                for _ in 0..4 {
                    if sale_history::pending(&db.pool, &sales_index::POLYGON).await.unwrap().is_none() {
                        break;
                    }
                    try_pass(&st, &url, &POLYGON_SALES).await.unwrap();
                }
                assert_eq!(sale_history::pending(&db.pool, &sales_index::POLYGON).await.unwrap(), None);
                assert_eq!(lines().await, 2, "the next passes repair both lines");
                assert!(!counted());
                db.drop().await;
            });
    });
}

/// What [`fold_many_receipts`] observed.
struct ManyReceipts {
    /// The most receipt requests the endpoint answered at once.
    peak: usize,
    /// Receipt requests sent as one call each.
    single_reads: usize,
    /// The requests open when each single read of the end witness arrived.
    open_at_witness: Vec<Vec<String>>,
    /// Requests in arrival order.
    calls: Vec<String>,
    /// The end witness's tag: the header at the window end.
    witness: String,
    /// `(block, log, receipt_read, settled)` of every payment.
    states: Vec<(i64, i32, bool, bool)>,
    /// `(log, recipient, amount)` of every payout.
    payouts: Vec<(i32, String, String)>,
    seller: Option<String>,
    /// The pass's error, if it failed.
    failed: Option<String>,
    /// `(backend pid, idle_in_transaction_session_timeout)` of the session
    /// that wrote the sales publication, read in the fold's transaction.
    fold_session: Vec<(i32, String)>,
    /// The same of every connection of the pool, all held at once after
    /// the pass.
    pool_sessions: Vec<(i32, String)>,
}

/// Orders in their own transactions, beside a store purchase and an order
/// that share one: five receipt batches at the fold's default size.
const MANY_ORDERS: u64 = 100;

/// One sales accounting pass over [`MANY_ORDERS`] orders, one store purchase
/// and one order in a shared transaction, every receipt held until two
/// overlap (or half a second has passed). With `fail_batches` the endpoint refuses
/// every receipt batch, so each receipt is read alone.
async fn fold_many_receipts(fail_batches: bool) -> Option<ManyReceipts> {
    let out = fold_many_receipts_stalled(fail_batches, None, ReceiptScenario::Normal).await?;
    assert_eq!(out.failed, None, "the sales accounting pass");
    Some(out)
}

/// Connections [`ScratchDb`]'s pool opens at most.
const SCRATCH_POOL_SIZE: usize = 4;

enum ReceiptScenario {
    Normal,
    Fork,
    Cancel,
    Defer,
}

/// [`fold_many_receipts`], the first receipt request answered only after
/// `stall` (real time) when given, and the pass's error kept.
async fn fold_many_receipts_stalled(
    fail_batches: bool,
    stall: Option<std::time::Duration>,
    scenario: ReceiptScenario,
) -> Option<ManyReceipts> {
    let db = ScratchDb::create().await?;
    // Record the session that writes the publication, inside the fold's
    // transaction: its idle bound is a setting no other session can read.
    sqlx::raw_sql(
        "CREATE TABLE public.fold_session(pid int, idle_bound text);
        CREATE FUNCTION public.record_fold_session() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN
            INSERT INTO public.fold_session
                VALUES (pg_backend_pid(), current_setting('idle_in_transaction_session_timeout'));
            RETURN NULL;
        END $$;
        CREATE TRIGGER record_fold_session AFTER INSERT OR UPDATE ON shop.sale_publication
            FOR EACH ROW EXECUTE FUNCTION public.record_fold_session();",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    let net = ChainNet::Matic;
    let (order_venue, deployed) = nft_index::deployments::Deployments::mainnet(net).markets[0];
    let block = deployed.max(sales_index::POLYGON.start_block()) + 100;
    let chain = FakeChain::new(block + 5, vec![], 1000, 100);
    let url = serve(chain.clone()).await;
    let st = state_over(db.pool.clone(), &url, index_settings(100, 100), false);
    let rpc = Rpc::at(&st.http, &url);
    let mana = listings::mana_token(137).unwrap();
    let store = sales_index::STORE_MATIC;
    seed_collection(
        &db.pool,
        "matic",
        CARL,
        block - 10,
        "store-collection",
        "Store collection",
    )
    .await;
    for ix in ["nft", "sales", "trade_events"] {
        sqlx::query("INSERT INTO shop.chain_cursor(indexer,network,chain_id,start_block,last_block,last_block_hash,
            full_history,folded_block,folded_at,sale_input_version,sale_verified_through,sale_covered_rewinds)
            VALUES($1,'matic',137,1,$2,$3,true,$2,timezone('UTC',now()),1,$2,0)")
            .bind(ix).bind(block as i64).bind(chain.hash_of(block)).execute(&db.pool).await.unwrap();
    }
    sqlx::query("INSERT INTO shop.sale_fee_change(network,venue,field,block_number,log_index,value) VALUES('matic',$1,'fee_ppm',1,0,'0')")
        .bind(store).execute(&db.pool).await.unwrap();
    sqlx::query("INSERT INTO shop.nft_contract(network,contract_address,walked_from_block) VALUES($1,$2,$3)")
        .bind(net.db_name()).bind(CARL).bind(block as i64).execute(&db.pool).await.unwrap();
    let movement = |to, amount: u64, index| {
        log_at(
            mana,
            vec![
                nft_index::TOPIC_TRANSFER.into(),
                topic_addr(BOB),
                topic_addr(to),
            ],
            U256::from(amount).abi_encode(),
            block,
            index,
        )
    };
    let order = |token: u64, index| {
        log_at(
            order_venue,
            vec![
                nft_index::TOPIC_ORDER_SUCCESSFUL.into(),
                topic_word(U256::from(token)),
                topic_addr(DAVE),
                topic_addr(BOB),
            ],
            (
                FixedBytes::<32>::repeat_byte(1),
                Address::from_str(CARL).unwrap(),
                U256::from(75),
            )
                .abi_encode_params(),
            block,
            index,
        )
    };
    let insert_order = |token: u64, index: u64, hash: String| {
        let pool = db.pool.clone();
        async move {
            sqlx::query("INSERT INTO shop.nft_event(network,block_number,log_index,block_time,kind,emitter,contract_address,token_id,from_address,to_address,amount,tx_hash)
                VALUES('matic',$1,$2,$3,'order_successful',$4,$5,$6,$7,$8,75,$9)")
                .bind(block as i64).bind(index as i32).bind(time_of(block)).bind(order_venue).bind(CARL)
                .bind(token as i64).bind(DAVE).bind(BOB).bind(hash).execute(&pool).await.unwrap();
        }
    };
    let receipt = |hash: &str, logs: Vec<crate::chain_index::rpc::RpcLog>| {
        let logs: Vec<Value> = logs
            .iter()
            .map(|l| {
                let mut v = log_json(l);
                v["transactionHash"] = json!(hash);
                v["blockHash"] = json!(chain.hash_of(block));
                v
            })
            .collect();
        chain.receipts.lock().insert(
            hash.to_owned(),
            json!({"status":"0x1","transactionHash":hash,
                "blockNumber":format!("0x{block:x}"),"blockHash":chain.hash_of(block),"logs":logs}),
        );
    };
    // A store purchase and an order in one transaction.
    let shared = format!("0x{:064x}", 82);
    sqlx::query("INSERT INTO shop.sale_event(network,block_number,log_index,block_time,kind,emitter,contract_address,token_id,item_id,buyer,tx_hash)
         VALUES('matic',$1,1,$2,'mint',$3,$3,1,0,$4,$5)").bind(block as i64).bind(time_of(block)).bind(CARL).bind(BOB).bind(&shared).execute(&db.pool).await.unwrap();
    sqlx::query("INSERT INTO shop.store_sale_line(block_number,bought_log,ordinal,block_time,tx_hash,contract_address,item_id,beneficiary,price,issue_log)
         VALUES($1,2,0,$2,$3,$4,0,$5,250,1)").bind(block as i64).bind(time_of(block)).bind(&shared).bind(CARL).bind(BOB).execute(&db.pool).await.unwrap();
    insert_order(9, 4, shared.clone()).await;
    receipt(
        &shared,
        vec![
            movement(ALICE, 250, 0),
            sales_index::tests::issue_log(CARL, BOB, U256::from(1), 0, store, block, 1),
            sales_index::tests::bought_log(&[(CARL, 0, 250, BOB)], &shared, block, 2),
            movement(DAVE, 75, 3),
            order(9, 4),
        ],
    );
    // Orders in their own transactions.
    for n in 0..MANY_ORDERS {
        let hash = format!("0x{:064x}", 1_000 + n);
        let index = 10 + 2 * n;
        insert_order(1_000 + n, index + 1, hash.clone()).await;
        receipt(
            &hash,
            vec![movement(DAVE, 75, index), order(1_000 + n, index + 1)],
        );
    }
    chain
        .creators_at_hash
        .lock()
        .insert((CARL.into(), chain.hash_of(block)), ALICE.into());
    chain
        .fail_receipt_batch
        .store(fail_batches, Ordering::SeqCst);
    *chain.hold_receipts.lock() = Some(std::time::Duration::from_millis(500));
    *chain.watch_header.lock() = Some(block);
    *chain.stall_receipt.lock() = stall;
    if matches!(scenario, ReceiptScenario::Fork) {
        *chain.fork_after.lock() = Some(ForkAfter {
            header: block,
            reads: 1,
            from: block,
            salt: 0x31,
            logs: Vec::new(),
            one_read: false,
        });
    }
    let failed = if matches!(scenario, ReceiptScenario::Cancel) {
        // Cancel after applying the receipts, while the closing witness is held.
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        *chain.gate_at.lock() = Some((block, gate.clone()));
        let waiting = async {
            while chain.probes_waiting.load(Ordering::SeqCst) == 0 {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        };
        tokio::select! {
            result = crate::market::sale_fold::pass(&db.pool, &rpc, net) => {
                panic!("fold ended before cancellation: {result:?}")
            }
            reached = tokio::time::timeout(std::time::Duration::from_secs(30), waiting) => {
                reached.expect("fold reached the closing witness");
            }
        }
        gate.add_permits(1);
        None
    } else if matches!(scenario, ReceiptScenario::Defer) {
        // An exhausted budget still admits batches. A rejected one leaves the
        // receipt unresolved for a later pass instead of trying each call.
        crate::market::sale_fold::pass_without_retry_budget(&db.pool, &rpc, net)
            .await
            .unwrap();
        assert!(chain.receipts_peak.load(Ordering::SeqCst) > 0);
        assert!(
            !chain
                .calls
                .lock()
                .iter()
                .any(|c| c == "eth_getTransactionReceipt")
        );
        let unread: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM shop.sale_execution WHERE NOT receipt_read AND receipt_attempted_at IS NOT NULL"
        ).fetch_one(&db.pool).await.unwrap();
        assert_eq!(unread, MANY_ORDERS as i64 + 2);
        chain.fail_receipt_batch.store(false, Ordering::SeqCst);
        // Make the receipts due, then process the backlog in 48-row pages.
        sqlx::query("UPDATE shop.sale_execution SET receipt_attempted_at=NULL")
            .execute(&db.pool)
            .await
            .unwrap();
        for _ in 0..3 {
            crate::market::sale_fold::pass(&db.pool, &rpc, net)
                .await
                .unwrap();
        }
        None
    } else {
        crate::market::sale_fold::pass(&db.pool, &rpc, net)
            .await
            .err()
            .map(|e| format!("{e:#}"))
    };
    let fold_session = sqlx::query_as("SELECT pid,idle_bound FROM public.fold_session")
        .fetch_all(&db.pool)
        .await
        .unwrap();
    let mut held = Vec::new();
    for _ in 0..SCRATCH_POOL_SIZE {
        held.push(db.pool.acquire().await.unwrap());
    }
    let mut pool_sessions = Vec::new();
    for conn in &mut held {
        pool_sessions.push(
            sqlx::query_as::<_, (i32, String)>(
                "SELECT pg_backend_pid(),current_setting('idle_in_transaction_session_timeout')",
            )
            .fetch_one(&mut **conn)
            .await
            .unwrap(),
        );
    }
    drop(held);
    let states = sqlx::query_as(
        "SELECT block_number,log_index,receipt_read,settled FROM shop.sale_execution
        JOIN shop.sale_payment USING(network,block_number,log_index) ORDER BY block_number,log_index",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap();
    let payouts = sqlx::query_as(
        "SELECT log_index,recipient,amount::text FROM shop.sale_payout ORDER BY log_index,ordinal",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap();
    // No row when the pass failed and rolled back.
    let seller = sqlx::query_scalar(
        "SELECT seller FROM shop.sale_asset WHERE network='matic' AND log_index=2",
    )
    .fetch_optional(&db.pool)
    .await
    .unwrap()
    .flatten();
    let calls = chain.calls.lock().clone();
    let observed = ManyReceipts {
        peak: chain.receipts_peak.load(Ordering::SeqCst),
        single_reads: calls
            .iter()
            .filter(|c| *c == "eth_getTransactionReceipt")
            .count(),
        open_at_witness: chain.open_at_header.lock().clone(),
        calls,
        witness: format!("header {block}"),
        states,
        payouts,
        seller,
        failed,
        fold_session,
        pool_sessions,
    };
    db.drop().await;
    Some(observed)
}

/// Every payment of [`fold_many_receipts`] read and settled, with its payouts.
fn assert_many_receipts_settled(out: &ManyReceipts) {
    assert_eq!(
        out.states.len(),
        MANY_ORDERS as usize + 2,
        "{:?}",
        out.states
    );
    assert!(
        out.states
            .iter()
            .all(|(_, _, read, settled)| *read && *settled),
        "{:?}",
        out.states
    );
    let mut expected = vec![
        (2, ALICE.to_owned(), "250".to_owned()),
        (4, DAVE.to_owned(), "75".to_owned()),
    ];
    expected.extend((0..MANY_ORDERS).map(|n| {
        (
            i32::try_from(11 + 2 * n).unwrap(),
            DAVE.to_owned(),
            "75".to_owned(),
        )
    }));
    assert_eq!(out.payouts, expected);
    assert_eq!(
        out.seller.as_deref(),
        Some(ALICE),
        "the creator read applied"
    );
}

/// The end witness is read only once every receipt, header and creator read
/// was answered: when it arrives no other request is open,
/// and every receipt and creator request came before it.
fn assert_witness_read_last(out: &ManyReceipts) {
    let open = out
        .open_at_witness
        .last()
        .expect("the end witness was read alone");
    assert!(open.is_empty(), "open at the end witness: {open:?}");
    let witness = out
        .calls
        .iter()
        .rposition(|c| *c == out.witness)
        .expect("the end witness among the calls");
    let reads = |c: &String| {
        c.contains("eth_getTransactionReceipt") || c.contains("call") || c.contains("logs at")
    };
    assert!(out.calls.iter().any(reads));
    assert!(
        out.calls[witness..]
            .iter()
            .all(|c| !reads(c) && !c.starts_with("batch [header")),
        "reads after the end witness: {:?}",
        &out.calls[witness..]
    );
}

/// The end witness can take long enough for the head to leave the publishable range.
#[tokio::test]
async fn sales_measure_publication_lag_after_the_end_witness() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let net = ChainNet::Matic;
    let block = nft_index::deployments::Deployments::mainnet(net).start + 100;
    let head = block + net.confirmations() + net.publish_lag();
    let chain = FakeChain::new(head, vec![], 1000, 100);
    let url = serve(chain.clone()).await;
    let st = state_over(db.pool.clone(), &url, index_settings(100, 100), false);
    let rpc = Rpc::at(&st.http, &url);
    for ix in ["nft", "sales", "trade_events"] {
        sqlx::query("INSERT INTO shop.chain_cursor(indexer,network,chain_id,start_block,last_block,last_block_hash,
            full_history,folded_block,folded_at,sale_input_version,sale_verified_through,sale_covered_rewinds)
            VALUES($1,'matic',137,1,$2,$3,true,$2,timezone('UTC',now()),1,$2,0)")
            .bind(ix).bind(block as i64).bind(chain.hash_of(block)).execute(&db.pool).await.unwrap();
    }
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    *chain.gate_at.lock() = Some((block, gate.clone()));
    let advance = async {
        while chain.probes_waiting.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        // Give any concurrent head request time to answer at the boundary.
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let early = chain.calls.lock().iter().any(|tag| tag == "head");
        *chain.head.lock() += 1;
        gate.add_permits(1);
        early
    };
    let (result, early) = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        tokio::join!(crate::market::sale_fold::pass(&db.pool, &rpc, net), advance)
    })
    .await
    .expect("end witness reached and released");
    result.unwrap();
    let published: bool = sqlx::query_scalar(
        "SELECT published_at IS NOT NULL FROM shop.sale_publication WHERE network='matic' AND block_number=$1",
    )
    .bind(block as i64)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    db.drop().await;
    assert!(!published, "a stale head renewed the publication");
    assert!(
        !early,
        "the head was sampled before validating the end witness"
    );
}

#[test]
fn standby_receipt_counter_exposes_zero_and_preserves_existing_deferrals() {
    use crate::market::sale_history::{DEFERRED_RECEIPTS, register_receipt_counter};

    let recorder = dcl_metrics::Registry::new(&[crate::market::SALES_METRICS])
        .unwrap()
        .build_recorder(dcl_metrics::PrometheusBuilder::new())
        .unwrap();
    dcl_metrics::with_local_recorder(&recorder, || {
        let metric = "catalyst_index_sales_deferred_receipts_total";
        register_receipt_counter(ChainNet::Matic);
        let scrape = recorder.handle().render();
        let expected = format!(r#"{metric}{{network="matic"}} 0"#);
        assert!(scrape.lines().any(|line| line == expected), "{scrape}");
        assert!(!scrape.contains(&format!(r#"{metric}{{network="ethereum"}}"#)));
        DEFERRED_RECEIPTS.handle(["matic"]).increment(3);
        register_receipt_counter(ChainNet::Matic);
        let scrape = recorder.handle().render();
        let expected = format!(r#"{metric}{{network="matic"}} 3"#);
        assert!(scrape.lines().any(|line| line == expected), "{scrape}");
    });
}

/// Run the pass on the recorder's thread and read each series from the
/// index worker's Prometheus exposition. Absent series count as zero.
fn measured_fold(
    fail_batches: bool,
    scenario: ReceiptScenario,
) -> Option<(ManyReceipts, u64, u64, u64)> {
    let recorder = dcl_metrics::Registry::new(&[crate::market::SALES_METRICS])
        .unwrap()
        .build_recorder(dcl_metrics::PrometheusBuilder::new())
        .unwrap();
    let out = dcl_metrics::with_local_recorder(&recorder, || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(fold_many_receipts_stalled(fail_batches, None, scenario))
    })?;
    let scrape = recorder.handle().render();
    let count = |series: &str| -> u64 {
        scrape
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(' ')?;
                (name == series).then(|| value.parse().unwrap())
            })
            .unwrap_or(0)
    };
    let transactions = |outcome: &str| {
        let metric = "catalyst_index_sales_transaction_seconds";
        let labels = format!(r#"network="matic",outcome="{outcome}""#);
        let total = count(&format!("{metric}_count{{{labels}}}"));
        assert_eq!(
            count(&format!(r#"{metric}_bucket{{{labels},le="+Inf"}}"#)),
            total,
            "the histogram must cover all {outcome} transactions"
        );
        total
    };
    Some((
        out,
        transactions("committed"),
        transactions("abandoned"),
        count(r#"catalyst_index_sales_deferred_receipts_total{network="matic"}"#),
    ))
}

#[test]
fn cancellation_at_the_sales_witness_records_one_abandoned_transaction() {
    let Some((out, committed, abandoned, deferred)) = measured_fold(false, ReceiptScenario::Cancel)
    else {
        return;
    };
    assert_eq!((committed, abandoned, deferred), (0, 1, 0));
    assert!(out.states.is_empty() && out.payouts.is_empty());
    assert!(out.fold_session.is_empty());
}

/// Every receipt shares the opening header. A fork after that read must
/// invalidate every write, even when every receipt matches the old hash.
#[test]
fn a_fork_after_the_sales_opening_header_rolls_back_the_fold() {
    let Some((out, committed, abandoned, deferred)) = measured_fold(false, ReceiptScenario::Fork)
    else {
        return;
    };
    assert_eq!((committed, abandoned, deferred), (0, 1, 0));
    assert!(
        out.failed
            .as_deref()
            .is_some_and(|e| e.contains("sales prefix changed during fold")),
        "{:?}",
        out.failed
    );
    assert!(out.states.is_empty() && out.payouts.is_empty());
    assert!(out.fold_session.is_empty());
    assert!(!out.calls.iter().any(|tag| tag == "head"));
}

/// The fold reads its receipt batches [`RPC_READS_IN_FLIGHT`] at a time and
/// applies them in order: never more receipt requests at once, and more than
/// one.
///
/// [`RPC_READS_IN_FLIGHT`]: crate::market::sale_fold::RPC_READS_IN_FLIGHT
#[tokio::test]
async fn sales_receipt_batches_overlap_within_the_bound_before_the_end_witness() {
    let Some(out) = fold_many_receipts(false).await else {
        return;
    };
    assert_eq!(out.single_reads, 0, "{:?}", out.calls);
    assert_eq!(
        out.calls
            .iter()
            .filter(|tag| tag.starts_with("batch [header"))
            .count(),
        1,
        "all batches share the verified opening header: {:?}",
        out.calls
    );
    assert_eq!(
        out.calls.iter().filter(|tag| **tag == out.witness).count(),
        1,
        "the end witness must still be read from the provider"
    );
    assert_eq!(
        out.peak,
        crate::market::sale_fold::RPC_READS_IN_FLIGHT,
        "receipt requests answered at once"
    );
    assert!(out.peak > 1);
    assert_witness_read_last(&out);
    assert_many_receipts_settled(&out);
}

#[test]
fn expired_sales_retry_budget_preserves_unread_receipts_for_recovery() {
    let Some((out, committed, abandoned, deferred)) = measured_fold(true, ReceiptScenario::Defer)
    else {
        return;
    };
    // One exhausted pass and three recovery passes. The shared receipt
    // contributes one deferral even though it covers two executions.
    assert_eq!((committed, abandoned, deferred), (4, 0, MANY_ORDERS + 1));
    assert_eq!(out.single_reads, 0);
    assert_many_receipts_settled(&out);
}

/// Refused batches still fall back to one call per receipt, read within the
/// same bound, and settle as the batches would have.
#[tokio::test]
async fn sales_receipts_of_refused_batches_are_read_alone_within_the_bound() {
    let Some(out) = fold_many_receipts(true).await else {
        return;
    };
    assert_eq!(
        out.single_reads,
        MANY_ORDERS as usize + 1,
        "{:?}",
        out.calls
    );
    assert!(
        out.peak <= 2,
        "receipt requests answered at once: {}",
        out.peak
    );
    assert_witness_read_last(&out);
    assert_many_receipts_settled(&out);
}

/// The fold's transaction bounds its own idle time at 5 minutes
/// (`sale_fold::FOLD_IDLE_TIMEOUT`) with `SET LOCAL`, and the
/// connection goes back to the pool with the pool's 30 s.
#[tokio::test]
async fn the_sales_fold_transaction_sets_its_own_idle_bound_and_leaks_none() {
    let Some(out) = fold_many_receipts(false).await else {
        return;
    };
    let [(pid, bound)] = &out.fold_session[..] else {
        panic!("one publication write: {:?}", out.fold_session);
    };
    assert_eq!(bound, "5min", "idle bound inside the fold's transaction");
    assert_eq!(out.pool_sessions.len(), SCRATCH_POOL_SIZE);
    assert!(
        out.pool_sessions.iter().any(|(p, _)| p == pid),
        "the fold's connection among the pool's: {:?}",
        out.pool_sessions
    );
    assert!(
        out.pool_sessions.iter().all(|(_, b)| b == "30s"),
        "idle bound of the pool's connections after the pass: {:?}",
        out.pool_sessions
    );
    assert_many_receipts_settled(&out);
}

/// A receipt read answered after 35 s, past the pool's 30 s idle bound, in
/// real time (the bound is the server's clock): the fold's session survives
/// it, and the pass settles every payment. Without the fold's own bound the
/// server ends the session and the pass fails.
#[tokio::test]
#[ignore = "slow: stalls one receipt read for 35 s of real time"]
async fn slow_a_receipt_read_past_the_pool_idle_bound_keeps_the_sales_fold_session() {
    let Some(out) = fold_many_receipts_stalled(
        false,
        Some(std::time::Duration::from_secs(35)),
        ReceiptScenario::Normal,
    )
    .await
    else {
        return;
    };
    assert_eq!(out.failed, None, "the sales accounting pass");
    assert_many_receipts_settled(&out);
}
